// Player.tsx — 播放页。
//
// 【关键架构说明】
// 视频画面不是由 WebView 渲染的，而是由 Rust 侧启动的 mpv 原生子窗口绘制。
// 本页的 <div id="mpv-slot"> 只是一个"占位矩形"：它的位置尺寸通过
// player_set_rect 同步给 Rust，由 Rust 用 Win32 SetWindowPos 把 mpv 子窗口
// 对齐到该矩形。因此：
//   - 该 div 必须保持纯黑、无内容、无背景图（任何内容都会被 mpv 窗口盖住）；
//   - 任何布局变化（窗口缩放、全屏、控制条出现/隐藏）都必须重新上报矩形；
//   - WebView 的层级永远在 mpv 之上，所以控制条是"叠"在画面上方的。
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Focusable } from '../components/Focusable'
import { VideoEngine } from '../components/VideoEngine'
import type { VideoEngineHandle } from '../components/VideoEngine'
import { DanmakuLayer } from '../components/DanmakuLayer'
import { EpisodePanel } from '../components/EpisodePanel'
import { LiveChannelPanel } from '../components/LiveChannelPanel'
import {
  IconBack,
  IconCamera,
  IconFullscreen,
  IconLive,
  IconMute,
  IconPause,
  IconPlay,
  IconVolume,
  // 播放器增强功能图标
  IconPrev,
  IconNext,
  IconReplay,
  IconList,
  IconDanmaku,
  IconDecode,
  IconSparkle,
  IconSkip,
  IconSwitch,
  IconParse,
} from '../components/Icons'
import type { PushToast } from '../components/Toast'
import {
  cursorPos,
  historyRecord,
  onPlayerProgress,
  onPlayerState,
  onWindowGeometry,
  setWindowFullscreen,
  getWindowFullscreen,
  playerCommand,
  playerOpen,
  playerSetRect,
  playerState as fetchPlayerState,
  screenshotCapture,
  danmakuSearch,
  danmakuFetch,
  snapshot,
  switchCandidates,
  detail,
  play,
  liveResolve,
  resolveByApi,
  resolvePlayUrl,
  officialStream,
  proxyRoute,
  uiLog,
  openExternal,
  openInWebview,
  localUrlForTarget,
} from '../lib/ipc'
import {
  getPlayerEngine,
  getWebFallbackAllowed,
  onPlayerEngineChange,
  setPlayerEngine,
} from '../lib/playerEngine'
import { setPlayerOwnsKeys } from '../lib/keyOwner'
import { buildDanmakuAss } from '../lib/danmakuAss'
import type { LiveChannel, LiveGroup, ParseSpec, PlayerState } from '../lib/types'
import { rememberLiveChannelId } from '../lib/liveMemory'
import { errText } from '../lib/types'
import './Player.css'
// 2026-12-23 播放器控制层视觉重设计（仅覆盖外观，不动高度预算）
import '../styles/player-redesign.css'

interface PlayerProps {
  onExit: () => void
  toast: PushToast
  /**
   * 全屏状态变化通知。
   *
   * 上层据此隐藏窗口标题栏 —— 全屏时那条 40px 的标题栏会白白占掉
   * 画面顶部（用户截图里框选的那条空白带），既浪费空间又容易误点。
   */
  onFullscreenChange?: (on: boolean) => void
  /** 播放上下文：用于记录观看进度。缺省则不记录。 */
  ctx?: {
    siteKey: string
    vodId: string
    vodName: string
    pic?: string
    episodeName: string
    episodeUrl: string
    /** 当前集所属线路名（TVBox 的 vod_play_from）；网盘 JAR 源取流时当 flag */
    episodeSource?: string
    /** 当前线路的完整剧集（上下集/选集面板用） */
    episodes?: Array<{ name: string; url: string; source?: string }>
    /** 当前集在 episodes 里的下标 */
    episodeIndex?: number
    /** 上次播放到的位置（毫秒）——历史续播用，起播时 seek 到这里 */
    positionMs?: number
    /**
     * 已解析好的可播直链（详情页点集时带进来，能立刻播）。
     *
     * 注意 `episodeUrl` 与它语义不同：
     * - `episodeUrl` = 源站剧集**标识**（如 `av_UqNwvXK…`），要喂给 play() 才有直链；
     * - `playUrl`    = 已经解析出来的 http(s) 直链，可直接送进内核。
     * 二者都存在时优先用 `playUrl`（省一次解析）。
     */
    playUrl?: string
    /** 直链请求头（网盘源代理需 Cookie/Referer/UA，否则代理 403） */
    playHeaders?: Record<string, string>
    /** 源声明的媒体类型 */
    playContentType?: string
    /** 直播标记：不显示进度条、不记录进度 */
    isLive?: boolean
    /** 直播流的真实地址（已解析，可能经过组播中继） */
    liveUrl?: string
    /** 直播台名 */
    liveTitle?: string
    /** 直播当前频道 id（换台面板高亮；点播不带） */
    liveChannelId?: string
    /** 直播可见分组（换台面板数据源；点播不带） */
    liveGroups?: LiveGroup[]
  }
}

/** 控制条空闲隐藏延时。 */
const IDLE_MS = 3000

/**
 * 判断是不是**本地文件地址**（本地文件夹连播用）。
 *
 * 两种形态都要认，因为内核不同：
 * - 内置 `<video>` → Tauri asset 协议（`http://asset.localhost/...`）
 * - mpv            → `file://`
 *
 * 这类地址是**磁盘上的真文件**，不需要也不该走「解析接口」那套
 * （`resolveToStream` 只认站内播放页/加密串，本地地址喂进去必失败）。
 * 换集/连播时据此直接播放，否则用户看到「点下一集就播不了」。
 */
const isLocalMediaUrl = (u: string): boolean => {
  const s = (u || '').trim()
  return (
    s.startsWith('file://') ||
    s.startsWith('asset://') ||
    /^https?:\/\/asset\.localhost\//i.test(s)
  )
}
/** 光标轮询间隔：约 8 次/秒，单个 Win32 调用，开销可忽略 */
const CURSOR_POLL_MS = 120

/**
 * 判断解析接口返回的地址「看起来像真流」。
 *
 * ## 为什么光有 `http` 开头不够
 *
 * 扫描 56 个解析接口时踩到的三个「成功」里，一个是
 * `http://106.12.191.132:1314/error.mp4` —— 名字就叫 error.mp4，
 * 是解析站失败时返回的占位视频。它的扩展名合法、HTTP 200、
 * 甚至能播（播出来是一段「解析失败」提示画面）。
 *
 * 如果只按「有没有 url」判断，这种占位视频会抢在真流前面被选中，
 * 用户点开看到的就是黑屏 + 一行英文报错。
 *
 * 所以必须按**文件名**排掉这批明显的失败占位：
 * error / fail / null / none / 空白 / 纯数字点号 之类。
 */
/**
 * 已知「站内播放页」的域名。
 *
 * ## 为什么需要「反向」判据
 *
 * 判断一个地址「是流还是网页」，早先的做法是看扩展名：
 *
 *   ```text
 *   /\.(m3u8|mp4|flv|ts)(\?|#|$)/
 *   ```
 *
 * 这个判据对哔哩官源是**必错**的。它的 `play()` 返回的是 bilivideo
 * CDN 直链，形如：
 *
 *   ```text
 *   https://upos-szbyjkm8g1.bilivideo.com/upgcxcode/90/22/…/875212290_da1-1-30080.m4s?…
 *   ```
 *
 * 后缀是 `.m4s`（fMP4 分片），不在上面那个白名单里 → 被判成「网页」→
 * 于是拿站内页 `bilibili.com/bangumi/play/ep693247` 去打了 **30 多个**
 * 网页解析接口，全部失败，最后从一个假接口那儿捞到个
 * `vip.dytt-hot.com/xxx/index.m3u8` 当结果 —— 画面当然是黑的。
 *
 * 日志能一条条对上：`play ok：1 条地址` 之后紧跟着几十条
 * `解析接口请求（type=0）：https://bd.jx.cn/?url=…bilibili…`。
 *
 * 所以判据反过来：**只有明确属于站内播放页的域名才算网页**，
 * 其余一律当直链。源既然写了 `parse: 0`，就该信它一次。
 */
const SITE_PAGE_HOSTS = [
  // 哔哩 / A 站
  'bilibili.com',
  'b23.tv',
  'acfun.cn',
  // 芒果
  'mgtv.com',
  'hitv.com',
  // 爱优腾
  'qq.com',
  'iqiyi.com',
  'youku.com',
  'tudou.com',
  // 其它常见官源
  'sohu.com',
  'le.com',
  'pptv.com',
  'miguvideo.com',
  'wasu.cn',
  '1905.com',
  'fun.tv',
] as const

/** 这个地址是不是「站内播放页」（网页），而不是可播流？ */
function isSitePageUrl(url: string): boolean {
  if (!/^https?:\/\//i.test(url)) return false
  let host = ''
  try {
    host = new URL(url).hostname.toLowerCase()
  } catch {
    return false
  }
  if (!host) return false
  return SITE_PAGE_HOSTS.some((h) => host === h || host.endsWith(`.${h}`))
}

/**
 * 解析结果是否来自**目标平台自己的 CDN**。
 *
 * ## 为什么必须校验（实测真事）
 *
 * 「夏夜4K」这个接口对芒果返回的是：
 *
 * ```text
 * https://pan.baidu.re/down.php/434ade....mp4
 * ```
 *
 * 它 `.mp4` 结尾、HTTP 200、甚至能下载 —— 但**不是芒果的片**，
 * 是网盘转存的第三方文件。`isPlausibleStream` 只看扩展名，
 * 于是把它当成可用结果返回，播放器打开后既不是目标影片、
 * 也无法拖动进度，用户看到的就是「播出来了但不是这部/黑屏」。
 *
 * 所以：官源的解析结果必须落在该平台自己的 CDN 域名上。
 * 不属于的一律丢弃 —— 宁可继续找，也不要播一个错的东西。
 */
function isPlatformCdn(url: string, pageUrl: string): boolean {
  let host = ''
  try {
    host = new URL(url).hostname.toLowerCase()
  } catch {
    return false
  }
  /**
   * ## MPD 例外：它由解析站自己托管
   *
   * 实测「牛马4K」返回的是：
   *
   * ```text
   * https://nm.4688888.xyz/cache/mpd/6b20ecfc43c0f.mpd
   * ```
   *
   * 这个域名是**解析站**，不是平台 CDN。但它只是一份**清单**，
   * 里面 `<BaseURL>` 指向的才是真正的 `bilivideo.com` 分片。
   * 如果这里把它当「非平台地址」拦掉，4K 就永远用不上 ——
   * 而它恰恰是最正规的那条路（清单 + 真 CDN 分片）。
   *
   * 所以 MPD 放行：它的内容会在流代理里被逐条校验/改写。
   */
  if (/\.mpd(?:$|\?|#)/i.test(url)) return true
  // 目标平台（按播放页域名判断）→ 允许的 CDN 域名
  const isBili = /bilibili\.com|b23\.tv/.test(pageUrl)
  const isMango = /mgtv\.com|hitv\.com/.test(pageUrl)
  if (isBili) {
    return /(?:^|\.)(?:bilivideo\.com|bilivideo\.cn|hdslb\.com|bilibili\.com)$/.test(host)
  }
  if (isMango) {
    return /(?:^|\.)(?:mgtv\.com|hitv\.com|titan\.mgtv\.com)$/.test(host)
  }
  /**
   * ## 其它平台：黑名单式拦截
   *
   * 腾讯/优酷/爱奇艺/搜狐这些平台的 CDN 域名实在太杂（v.qq.com、
   * 1video.taobao、cache.video.iqiyi、vali.cp31.ott.cibntv.net ...），
   * 没法像哔哩那样列白名单。
   *
   * 但**必须挡住网盘**：实测「夏夜4K」这类接口在自己的 IP 配额用完后，
   * 不再报错，而是返回一个 `pan.baidu.re/down.php/xxx.mp4` 之类的
   * 网盘转存地址 —— 格式上像视频直链，`isPlausibleStream` 也会放行，
   * 于是被当成真源播出去。实际打开是 SSL 握手失败（mpv 日志里的
   * `[e][curl] error: SSL connect error`），用户看到的就是「点开就退」。
   *
   * 所以这里用黑名单把这些明显不是平台 CDN 的域名剔掉。
   */
  const FAKE_STREAM_HOSTS = [
    "pan.baidu.re",
    "pan.baidu.com",
    "pan.quark.cn",
    "aliyundrive.com",
    "alipan.com",
    "115.com",
    "123pan.com",
    "caiyun.139.com",
    "cloud.189.cn",
  ]
  if (FAKE_STREAM_HOSTS.some((d) => host === d || host.endsWith("." + d))) {
    return false
  }
  return true
}

/**
 * 解析接口的「冷却表」：记录最近失败的接口与其恢复时间。
 *
 * ## 为什么需要
 *
 * 那几个能出 4K 的解析接口（`api.52xiaobai.cn` 等）都有**频率限制**：
 * 短时间内反复请求会返回 `HTTP 429 Too Many Requests`，之后一段时间
 * 全部失败。
 *
 * 实测教训：调试时密集点播十几次，把接口打到 429，之后连正常播放都
 * 不行了 —— 反而比不加「快车道」更糟。
 *
 * 所以失败后把该接口拉黑一段时间（429 拉黑久一点，其它短暂拉黑），
 * 期间不再请求它，让账号/ IP 的限流窗口过去。
 */
const parseCooldown = new Map<string, number>()

/** 该接口是否还在冷却期。 */
function isCooling(url: string): boolean {
  const until = parseCooldown.get(url)
  if (!until) return false
  if (Date.now() >= until) {
    parseCooldown.delete(url)
    return false
  }
  return true
}

/** 记一次失败，按错误类型决定冷却时长。 */
function markFailed(url: string, reason: string) {
  const r = reason.toLowerCase()
  // 429 限流要等更久；其它失败（超时/404）短暂冷却即可
  const ms = r.includes('429') || r.includes('too many') ? 10 * 60_000 : 60_000
  parseCooldown.set(url, Date.now() + ms)
}

function isPlausibleStream(url: string): boolean {
  if (!/^https?:\/\//i.test(url)) return false
  // 剥掉 query/fragment，只看路径最后一段
  const path = url.split(/[?#]/)[0]
  const last = (path.split('/').pop() || '').toLowerCase()
  /**
   * ## `.mpd` 必须认（这是 4K 官源的唯一格式）
   *
   * 实测「官源」订阅里那批 4K 解析接口（尘墨4K、牛马4K）对哔哩返回的是
   * **MPD（DASH）**，不是 m3u8：
   *
   * ```json
   * { "code": 200, "type": "mpd", "quality": "4K 超高清",
   *   "url": "https://nm.4688888.xyz/cache/mpd/6b20d3137de3e.mpd",
   *   "Referer": "https://www.bilibili.com/", "User-Agent": "…" }
   * ```
   *
   * 早先这里只认 `.m3u8|mp4|flv|ts`，于是**唯一能出 4K 的结果被整批丢掉**，
   * 用户看到的就是「解析成功却播不出来 / 只能用没登录的官方低清」。
   */
  if (!/\.(m3u8|mp4|flv|ts|mpd)$/.test(last)) return false
  const stem = last.replace(/\.(m3u8|mp4|flv|ts|mpd)$/, '')
  if (!stem) return false
  // 失败占位文件名（error.mp4 / fail.mp4 / 1.mp4 / null.mp4…）
  if (/^(error|err|fail|failed|none|null|nil|undefined|0|1|test|sample)$/.test(stem)) {
    return false
  }
  return true
}

/**
 * 探测一个流地址是否**真能取到内容**。
 *
 * ## 为什么「拿到了地址」不等于「能播」
 *
 * 解析接口会返回 200 + 合法 m3u8 文本，但那个 m3u8 指向的 CDN 链接
 * 可能已经过期或被风控。实测芒果：
 *
 *   · 尘墨4K  → 返回 `titan.mgtv.com/.../xxx.m3u8` → 实际请求 **403**
 *   · 解析2   → 返回 `vip.ffzy-online2.com/.../index.m3u8` → **200 + #EXTM3U**
 *   · 解析3   → 返回 `c1.rrcdnbf6.com/.../index.m3u8` → **200 + #EXTM3U**
 *
 * 只按「是不是 m3u8」排序，必然选中第一个（403 那个），
 * 于是芒果、哔哩永远播不出来。所以必须真去取一次。
 *
 * 判据：HTTP 2xx **且** 内容里有 `#EXTM3U`（或 mp4 是二进制大文件）。
 * 任何异常一律当不可用 —— 播放器拿不到的东西就是不能用。
 */
async function probeStream(url: string, headers?: Record<string, string>): Promise<boolean> {
  try {
    const ctl = new AbortController()
    /**
     * 探测超时：4 秒。
     *
     * ## 为什么从 6 秒缩短
     *
     * 探测是**并发 6 个**候选一起做的，最坏情况要等满超时才继续。
     * 实测芒果：解析出 5~6 个候选，其中几个是失效的盗版站（连接
     * 挂住不返回），6 秒 × 多轮会让界面停在「正在获取播放地址…」
     * 长达十几秒 —— 用户会以为卡死了。
     *
     * 4 秒对正常 CDN（通常 <1s 返回）绰绰有余，对挂住的站也能更快放弃。
     * 而且探测失败不会中断播放：排序已经把最可信的排前面，兜底照旧。
     */
    const timer = window.setTimeout(() => ctl.abort(), 4000)
    try {
      const resp = await fetch(url, { headers: headers ?? {}, signal: ctl.signal })
      if (!resp.ok) return false
      // 只读开头一小段，够判断是不是 m3u8 即可（有些 playlist 很大）
      const text = await resp.text()
      if (text.includes('#EXTM3U')) return true
      // ## DASH 清单也必须算「可用」
      //
      // 4K 官源解析接口（尘墨4K / 牛马4K）给出的是 MPD：
      //
      //   [info] 解析成功（JSON）：https://nm.4688888.xyz/cache/mpd/xxx.mpd
      //
      // 早先这里只认 `#EXTM3U`，MPD 是 XML 开头 → 被判「不可播」→
      // 候选全灭 → 用户看到「解析成功却播不出来」。
      // 实测同一个 MPD 是 3840×1640、与正片等长的完整 4K 流。
      if (text.includes('<MPD') || text.includes('urn:mpeg:dash')) return true
      // 非 m3u8（mp4/flv/ts）：状态码 2xx 且不是 HTML 错误页就认
      const head = text.slice(0, 200).trimStart().toLowerCase()
      return !head.startsWith('<!doctype') && !head.startsWith('<html')
    } finally {
      window.clearTimeout(timer)
    }
  } catch {
    return false
  }
}

/**
 * 串行队列：把 mpv 的「查状态 → player_open → 后续命令」整段排队执行。
 * 连续换集/重复触发时，后一次等前一次完成后才开始；前一次若已被取消，
 * 进入队列时由调用方自己的 `cancelled` 检查跳过，避免两个 open 打架。
 */
let mpvLaunchChain: Promise<void> = Promise.resolve()
function runSerialized(fn: () => Promise<void>): Promise<void> {
  const next = mpvLaunchChain.then(fn, fn)
  mpvLaunchChain = next.catch(() => {})
  return next
}

export function PlayerPage({ onExit, toast, ctx, onFullscreenChange }: PlayerProps) {
  const [state, setState] = useState<PlayerState | null>(null)
  /** 最新状态的 ref：进度上报走 ref，避免每次 state 变化都重建回调 */
  const stateRef = useRef<PlayerState | null>(null)
  const [uiVisible, setUiVisible] = useState(true)
  /**
   * 全屏状态。
   *
   * 为 true 时 slot 从「扣掉控制条的中间区」变成铺满整窗，
   * 画面因此最大化；控制条改为悬停才出现的浮层。
   */
  const [fullscreen, setFullscreen] = useState(false)
  /**
   * fullscreen 的 ref 副本。
   *
   * keydown 监听器是**闭包**：虽然 effect 依赖里写了 fullscreen，
   * 但事件派发到闭包时读到的仍可能是注册那一刻的旧值。
   * 实测表现 = 双击进全屏后按 ESC 直接退出播放页（没走「先退全屏」分支）。
   *
   * 键盘这类跨渲染的读取一律走 ref，保证拿到最新状态。
   */
  const fullscreenRef = useRef(false)
  /** 最近一次「进入全屏」的时刻，用于过渡期的判定兜底 */
  const fsEnterTsRef = useRef(0)
  /** 音量 ref：键盘连按、滚轮连续触发时读最新值（闭包会拿旧 state） */
  const volumeRef = useRef(100)
  /**
   * 进度/时长/直播标志的 ref 副本，专供键盘回调读取。
   *
   * ←→ 快进快退原来判断 `state && !state.isLive` —— `state` 是 **mpv**
   * 的状态，内置内核下恒为 null，所以内置播放时左右键永远无效。
   * 统一走 ref：内置读 veState、mpv 读 state，合成好后同步进来。
   */
  const posRef = useRef(0)
  const durRef = useRef(0)
  /**
   * 「播放器是否已打开」的引擎无关副本。
   *
   * mpv 用 state.open；内置内核没有 state，用 `veRef.current` 存在与否判断。
   * 历史上报必须读这个，否则内置内核下永远判定「未打开」→ 历史一条都记不上。
   */
  const openRef = useRef(false)
  const isLiveRef = useRef(false)
  /** 音量上限 ref：内置内核 100（video.volume ≤ 1.0），mpv 130 */
  const volMaxRef = useRef(100)
  /**
   * 单击暂停的延迟执行定时器（null = 没有待决的单击）。
   * 单击/双击仲裁用：单击延迟执行，双击一到就取消它，只切全屏。
   * 没有仲裁：连点暂停/播放时 click 每次都切暂停、
   * 双击事件又把全屏切走 —— 「全屏连点暂停播放被踢回普通窗口」。
   */
  const clickTimerRef = useRef<number | null>(null)
  /**
   * 进度条拖动中的本地值；null 表示没在拖。
   *
   * 拖动时滑块跟它走，不被播放状态覆盖 —— 否则 React 会用旧的 pos
   * 把滑块弹回去，用户感觉「拖不动」。
   */
  const [dragging, setDragging] = useState<number | null>(null)
  /**
   * 松手后「等待播放器追上」的目标位置。
   *
   * 松手瞬间播放器还没完成 seek，`pos` 仍是旧值。
   * 如果这时立刻让滑块受控于 `pos`，它会先弹回原处再跳到目标 —— 视觉上就是「不同步」。
   * 所以松手后继续显示目标值，等实际位置接近了再释放。
   */
  const [pendingSeek, setPendingSeek] = useState<number | null>(null)
  /** pendingSeek 的起点记录：{ target, at }，用于固定起算的兜底超时（不要每帧重置） */
  const pendingSeekMetaRef = useRef<{ target: number; at: number } | null>(null)
  /** 当前 UI 顶住的显示位置（渲染时同步），供键盘累加基准读取：
   *  拖动/键盘 seek 未落地前，进度条显示的是 pendingSeek 而不是 pos，
   *  键盘左右键必须从「显示位置」继续加减，否则拖完按方向键会跳回旧位置。 */
  const pendingSeekRef = useRef<number | null>(null)
  /**
   * 设置页切换内核时热更新。
   *
   * 用户可能在播放中改设置（很少但有可能），
   * 这里跟着切换，不用退出重进。
   */
  useEffect(() => {
    return onPlayerEngineChange((e) => setEngine(e))
  }, [])

  /**
   * 播放内核：'builtin' 用 WebView 的 <video>，'mpv' 用原生 mpv。
   *
   * 默认内置：它的交互（点击暂停、拖进度、全屏、铺满）全是 Web 原生行为，
   * 没有原生子窗口那一堆层级问题。遇到 WebView 放不了的格式
   * （典型是 H.265 缺系统解码器、私有协议）才回落到 mpv。
   */
  /**
   * 当前播放地址。
   *
   * 点播时随「切集」变化，所以必须是 state 而不是从 ctx 直接算 ——
   * ctx 是进页面时的那一份，切集后不会变。
   * 直播没有切集概念，恒为 ctx.liveUrl。
   */
  /**
   * ## 优先级：直链优先，别被 `episodeUrl` 的「像地址」骗到
   *
   * `episodeUrl` 是**源站剧集标识**，官源给的就是一个 http 网页地址，
   * 看起来非常像一个合法播放地址。原来这三个字段按
   * `liveUrl || playUrl || episodeUrl` 取值 —— 顺序本身没错，
   * 但官源 `playUrl` 也是网页（`play()` 返回 `parse:1`），
   * 两者等价，取谁都一样糟。
   *
   * 真正要修的是「网页不算直链」这件事（见下面 isDirectUrl），
   * 这里保持原顺序即可：直播地址 > 已解析地址 > 剧集标识。
   */
  const ctxPlayUrl = ctx?.liveUrl || ctx?.playUrl || ctx?.episodeUrl || ''
  /**
   * `ctxPlayUrl` 是否已经是可播直链。
   *
   * ## 为什么需要这个判断
   *
   * 从**详情页**进来时，`ctx.episodeUrl` 是详情页调过 `play()` 的直链，
   * 可以直接送进内核。
   *
   * 从**历史/继续观看**进来时，拿到的是当时存下的**源站剧集标识**
   * （例如懂片的 `av_UqNwvXK…`）—— 它是喂给 `play()` 的入参，
   * 不是地址。直接当播放地址用，内置内核只会报「无法解码」。
   *
   * 所以这里按「是不是已经能直接播的地址」判断，没解析过的先解析再播。
   *
   * ## 本地文件必须排除在外
   *
   * 本地视频（「本地」页 / 「下载」页）传进来的是 `file:///D:/影片/a.mkv`，
   * 它**本来就是直链**，只是协议不是 http。
   * 原来这里只认 http(s)，于是本地路径被判成「源站剧集标识」，
   * 播放页转而去后端 `play()` 解析 —— 源站当然找不到这个本地文件，
   * 用户看到的就是「找不到源」，本地视频完全放不了。
   *
   * 同理 `asset:`（Tauri 的本地资源协议）也要放过。
   */
  const liveFromCtx = ctx?.isLive === true
  /**
   * 已经是可直接播的直链：file:/asset: 本地文件，或**以流扩展名结尾**的 http(s)。
   *
   * ## 为什么不能只看 `^https?:`
   *
   * 这里原先是 `^(https?|file|asset):` —— 把「以 http 开头」当成了
   * 「是直链」。官源（腾讯/爱奇艺/优酷…）的剧集地址恰恰是 http 开头的
   * **网页**：
   *   https://v.qq.com/x/cover/mzc00200twnytas/o4103gpxnmo.html
   * 于是 `needResolve` 判成 false，解析链路整条被跳过，这个 HTML 页面
   * 直接进了 mpv —— mpv 打不开网页，`videoWidth` 永远是 0。
   *
   * 用户看到的：进度条 00:00/00:00、画面全黑、什么都不报错。
   * 而「解析面板」里明明有能用的接口，只是代码根本没走到那一步。
   *
   * 正确判据：http(s) 地址必须**看起来是媒体文件**才算直链；
   * 其余（.html/.php/无扩展名/源站标识）一律先解析。
   */
  const isDirectUrl = (() => {
    if (!ctxPlayUrl) return false
    // 本地文件一定是直链，和扩展名无关（.mkv/.avi 等太多，不值得列举）
    if (/^(file|asset):/i.test(ctxPlayUrl)) return true
    if (!/^https?:/i.test(ctxPlayUrl)) return false
    // ## 网络地址：只有「站内播放页」才需要解析
    //
    // 早先这里是「扩展名白名单」：命中 .m3u8/.mp4/… 才算直链。
    // 那个判据把哔哩的 `.m4s` CDN 直链判成了网页（见 SITE_PAGE_HOSTS
    // 上方的说明），于是每次播放都要白打几十个解析接口。
    //
    // 现在反过来了：域名属于哔哩/芒果/爱优腾这类「站内播放页」才解析，
    // 其余 http(s) 地址一律当可播直链直接交给播放内核。
    return !isSitePageUrl(ctxPlayUrl)
  })()
  const needResolve = !liveFromCtx && !!ctxPlayUrl && !isDirectUrl
  const [playUrl, setPlayUrl] = useState(needResolve ? '' : ctxPlayUrl)
  /** 直播当前台名。换台后更新，标题与 mpv 标题都读它（点播不使用）。 */
  const [liveTitle, setLiveTitle] = useState(() => ctx?.liveTitle || ctx?.vodName || '直播')
  /** 直播当前频道 id（换台面板高亮当前项用）。 */
  const [liveChannelId, setLiveChannelId] = useState(() =>
    ctx?.liveChannelId || (ctx?.isLive ? ctx?.vodId : '') || '',
  )
  /** 换台解析地址中（禁用面板按钮，避免重复切台）。 */
  const [liveSwitching, setLiveSwitching] = useState(false)
  /** 换台请求序号：连续点击时只接受最后一次结果。 */
  const liveSwitchSeqRef = useRef(0)
  /** 源站剧集标识 → 直链的解析中标记（驱动「正在解析」占位） */
  const [resolving, setResolving] = useState(needResolve)
  /**
   * 是否直播。
   *
   * 优先用 ctx 声明（直播页会把 isLive 一起传进来）；
   * 没传时退回 mpv 上报的 state.isLive。
   *
   * ## 为什么必须从 ctx 拿
   *
   * 内置内核下 `state` 恒为 null（那是 mpv 的状态），
   * 只看 state 的话内置播放直播时 isLive 永远是 false ——
   * 于是进度条出现、快进键生效，对一个没有时长的直播流毫无意义。
   */
  // 初始内核读用户偏好的设置（默认 builtin）
  const [engine, setEngine] = useState<'builtin' | 'mpv'>(() => getPlayerEngine())
  /** 切换全屏（同步维护 ref，避免闭包读到旧值） */
  const applyFullscreen = useCallback((on: boolean) => {
    fullscreenRef.current = on
    if (on) {
      // 记「刚进全屏」的时刻：窗口真正切到全屏有几百 ms 过渡，
      // 期间 is_fullscreen() 可能仍报 false。这段时间内按返回
      // 必须按「全屏」处理（先退全屏），绝不能直接跳详情页。
      fsEnterTsRef.current = Date.now()
    } else {
      // 任何退全屏路径（返回按钮/ESC/双击画面）都记时刻：
      // 窗口退出全屏有几百 ms 延迟，用户觉得「没反应」会再触发一次返回，
      // 那次必须被 exitPlayer 的 1.2s 护栏忽略，否则瞬间多退一级到详情页。
      exitGuardTsRef.current = Date.now()
    }
    setFullscreen(on)
  }, [])

  /**
   * 是否铺满画面。
   *
   * 16:9 视频放进非 16:9 的窗口，要么留黑边、要么裁边 —— 物理上不可兼得。
   *
   * ## 点播默认 false（contain 完整显示）
   *
   * 铺满必然裁掉画面边缘，上/下字幕、台标水印都会被切掉（实测普通宽窗口
   * 裁掉顶部一条，「上面字幕都遮住了」）。字幕可见性优先于零黑边。
   *
   * ## 直播默认 true（cover 铺满）
   *
   * 直播流大量是 4:3、2.35:1 或分辨率标错的比例，contain 下黑边非常夸张
   * （左右各一大条），用户看到的就是「电视台画面没有铺满」。
   * 直播没有字幕轨，裁掉的只是边缘一点画面，铺满的观感明显更好。
   *
   * 两种模式都还能按 `A` 手动切换。
   */
  const [fillMode, setFillMode] = useState(() => ctx?.isLive === true)
  /** fillMode 的 ref 副本：键盘闭包里要读最新值（A 键切换） */
  const fillRef = useRef(fillMode)

  // ───────────── 播放器增强功能（上下集 / 选集 / 片头片尾 / 弹幕 / 画质） ─────────────

  /**
   * 当前集的下标。上下集、片尾自动连播都靠它。
   *
   * 初值来自详情页传进来的 `episodeIndex`；切换集数时更新。
   * 用 state 而不是纯计算，是因为切集后 URL 会变、但 ctx 不会变，
   * 必须自己记住「现在播到第几集」。
   */
  const [epIdx, setEpIdx] = useState<number>(() =>
    typeof ctx?.episodeIndex === 'number' ? ctx.episodeIndex : -1,
  )
  /** 当前正在播的集（用于选集面板高亮与上下集判断） */
  /**
   * 剧集列表。
   *
   * ## 不能只信 ctx
   *
   * 只有从**详情页点集数**进来时 ctx 才带 `episodes`。
   * 从「继续观看」「历史」「收藏」「本地」这些入口进来时 ctx 里没有，
   * 于是上下集按钮直接消失（用户反馈的「上下集不见了」）。
   *
   * 所以这里做兜底：ctx 没给就自己拉一次详情，拿到当前线路的剧集。
   */
  const [fetchedEps, setFetchedEps] = useState<
    Array<{ name: string; url: string; source?: string }>
  >([])
  /** 兜底拉取剧集是否还在进行中（决定按钮是否显示为「加载中」） */
  const [epsLoading, setEpsLoading] = useState(false)
  const episodes = ctx?.episodes?.length ? ctx.episodes : fetchedEps
  const curEp = epIdx >= 0 && epIdx < episodes.length ? episodes[epIdx] : undefined

  /** 选集面板开关 */
  const [epPanelOpen, setEpPanelOpen] = useState(false)

  /**
   * 兜底：ctx 没带剧集时自己去拉一次详情。
   *
   * ## 修的是什么
   *
   * 从详情页点集数进来时 ctx 里有 `episodes`；但从「继续观看」/「历史」/
   * 「收藏」进来时没有。结果播放页的**上一集/下一集按钮和选集面板
   * 全部消失**（用户反馈的「上下集不见了」「选集面板不见了」）。
   *
   * 这里补一次 detail 请求，拿到线路分组后：
   * - 若 ctx 指定了这一集的地址，就定位到它所在线路的同一集下标
   * - 否则用第一条有剧集的线路，下标 0
   *
   * 只在「ctx 没有 episodes」时触发，正常路径不会多发请求。
   */
  useEffect(() => {
    if (!ctx?.siteKey || !ctx?.vodId) return
    if (ctx.episodes?.length) return
    if (ctx.isLive) return
    /**
     * 本地文件不走源详情：`siteKey === 'local'` 不是真源，
     * 调 `detail()` 必然失败（还会刷一条无意义的错误日志）。
     *
     * 本地连播的剧集由 App 通过 `ctx.episodes` 直接给出；
     * 从「下载页」单文件进来时没有剧集，这里就安静地不拉 ——
     * 上下集/选集按钮不出现，符合预期。
     */
    if (ctx.siteKey === 'local') return
    let alive = true
    setEpsLoading(true)
    void (async () => {
      try {
        const d = await detail(ctx.siteKey, ctx.vodId)
        if (!alive) return
        const eps = d.episodes ?? []
        if (eps.length === 0) return
        // 按 source 分组（多线路源的集名在组内才唯一）
        const map = new Map<string, typeof eps>()
        for (const ep of eps) {
          const k = ep.source?.trim() ?? ''
          if (!map.has(k)) map.set(k, [])
          map.get(k)!.push(ep)
        }
        // 优先找出「当前正在播的这一集」所在线路。
        //
        // ## 必须优先按**集名**匹配
        //
        // 历史记录里存的是 `episodeUrl` —— 那是**解析后**的播放地址，
        // 而详情里拿到的是**原始**剧集地址，两者根本不是一回事，
        // 按 url 匹配永远失败。集名（「第4集」）才是稳定的对照物。
        const targetName = ctx.episodeName
        const targetUrl = ctx.episodeUrl
        let chosen: typeof eps = []
        let idx = 0
        for (const list of map.values()) {
          let hit = -1
          if (targetName) hit = list.findIndex((e) => e.name === targetName)
          if (hit < 0 && targetUrl) hit = list.findIndex((e) => e.url === targetUrl)
          if (hit >= 0) {
            chosen = list
            idx = hit
            break
          }
        }
        if (chosen.length === 0) {
          // 没匹配上就取第一条线路
          chosen = Array.from(map.values())[0] ?? []
        }
        if (chosen.length === 0) return
        setFetchedEps(chosen.map((e) => ({ name: e.name, url: e.url, source: e.source })))
        // 只有 ctx 完全没给下标时才用它（避免覆盖用户实际点的集）
        if (typeof ctx.episodeIndex !== 'number') setEpIdx(idx)
      } catch {
        /* 拉不到就保持无上下集，不影响播放 */
      } finally {
        if (alive) setEpsLoading(false)
      }
    })()
    return () => {
      alive = false
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ctx?.siteKey, ctx?.vodId])

  /**
   * 片头/片尾（秒）。按「站点 + 片名」记忆，不按单集 ——
   * 同一部剧的片头长度基本一致，逐集设置会让用户烦死。
   */
  const skipKey = ctx && !ctx.isLive ? `mediahub.skip.${ctx.siteKey}.${ctx.vodId}` : ''
  const [introSec, setIntroSec] = useState(0)
  const [outroSec, setOutroSec] = useState(0)
  /** 本次播放是否已经跳过片头（每集重置，避免反复 seek 打架） */
  const introDoneRef = useRef(false)
  /** 本次播放是否已经跳过片尾 */
  const outroDoneRef = useRef(false)
  /**
   * 本次播放是否已经触发过「播完自动下一集」。
   *
   * 播放器在结尾附近会连着回调几次 timeupdate，不加这个标记会把
   * `nextEp()` 连发好几次（表现为一口气跳好几集）。换集时重置。
   */
  const endedRef = useRef(false)
  /**
   * 本集开始播放的时刻，用于识别「秒跳」异常。
   *
   * ## 为什么需要
   *
   * 连播以 `ended` 为准之后，一个新风险出现了：如果某集**加载失败**
   * 或地址是空文件，`<video>` 可能立刻派发 `ended`（时长 0、位置 0）。
   * 那样就会「播完 → 跳下一集 → 又是空文件 → 再跳」，
   * 十几秒把整部剧跳完，用户完全不知道发生了什么。
   *
   * 所以记录每集的开播时刻：短于 3 秒就判为异常，不再自动跳，
   * 而是明确提示用户（手动点「下一集」仍然可用）。
   */
  const epStartTsRef = useRef(0)
  /**
   * `nextEp` 的 ref 转发。
   *
   * `handleVeEnded`（内置内核的播完回调）声明在 `nextEp` **之前**，
   * 直接引用会撞上 TDZ（`Cannot access 'nextEp' before initialization`）。
   * 用 ref 转发即可让回调始终拿到最新实现，也避免把整个 Player 的
   * 函数依赖链搅成一团。
   */
  const nextEpRef = useRef<() => void>(() => {})

  /** 弹幕：总开关 + 当前集数据 */
  const [dmOn, setDmOn] = useState(false)
  const [dmItems, setDmItems] = useState<import('../lib/ipc').DanmakuItem[]>([])
  const [dmBusy, setDmBusy] = useState(false)
  /**
   * 弹幕显示调节（字号 / 透明度 / 显示区域）。
   *
   * 保存到 localStorage：这些是用户的观看偏好，不该每次进播放页重调。
   * 默认「稍小 + 半透明 + 上半屏」—— 满屏不透明的弹幕会把字幕完全盖住。
   */
  const [dmScale, setDmScale] = useState(() => readNumPref('mediahub.dm.scale', 1, 0.7, 2))
  const [dmOpacity, setDmOpacity] = useState(() =>
    readNumPref('mediahub.dm.opacity', 0.9, 0.2, 1),
  )
  const [dmArea, setDmArea] = useState(() =>
    readNumPref('mediahub.dm.area', 0.5, 0.25, 1),
  )
  /** 滚动快慢：1 = 默认（单条约 9 秒横穿屏幕），>1 更快 */
  const [dmSpeed, setDmSpeed] = useState(() => readNumPref('mediahub.dm.speed', 1, 0.5, 2))
  // 变化即落盘
  useEffect(() => {
    writeNumPref('mediahub.dm.scale', dmScale)
  }, [dmScale])
  useEffect(() => {
    writeNumPref('mediahub.dm.opacity', dmOpacity)
  }, [dmOpacity])
  useEffect(() => {
    writeNumPref('mediahub.dm.area', dmArea)
  }, [dmArea])
  useEffect(() => {
    writeNumPref('mediahub.dm.speed', dmSpeed)
  }, [dmSpeed])
  /** 弹幕候选（换集时用来重新匹配；也供「弹幕对不上」时手动选） */
  const [dmCands, setDmCands] = useState<import('../lib/ipc').DanmakuEpisodeRef[]>([])

  /**
   * 画质增强（臻彩）。
   *
   * ## 实现差异说明
   *
   * 真「画质增强」要靠渲染管线：mpv 侧用 `--vf` 滤镜链，
   * 内置 `<video>` 侧只有 CSS filter 可用。两者效果不同，
   * 但都比「什么都不做」更锐利、更通透。
   * 不做任何虚假承诺 —— 它就是个开关，开了画面会更锐。
   */
  const [qualityOn, setQualityOn] = useState(() => {
    try {
      return localStorage.getItem('mediahub.player.qualityOn.v1') === '1'
    } catch {
      return false
    }
  })

  /**
   * 画质增强的 ref 副本。
   *
   * 播放器启动的那个 effect 只在「换地址/换内核」时跑，不能把 `qualityOn`
   * 放进它的依赖（那样用户点开关就会重启一次 mpv）。所以用 ref 读当前值。
   */
  const qualityRef = useRef(qualityOn)
  qualityRef.current = qualityOn

  /** 保存臻彩增强开关 */
  const setQualityOnPersisted = useCallback((on: boolean) => {
    setQualityOn(on)
    try {
      localStorage.setItem('mediahub.player.qualityOn.v1', on ? '1' : '0')
    } catch {
      /* 忽略 */
    }
  }, [])

  /**
   * 当前打开的功能弹层。
   *
   * 用**单一枚举**而不是四个独立布尔：这些面板互斥（同时开两个会重叠），
   * 分开管理迟早出现「换源和解析同时显示」的错乱。
   */
  const [panel, setPanel] = useState<
    '' | 'skip' | 'switch' | 'parse' | 'danmaku' | 'engine' | 'channels'
  >('')

  /**
   * 悬停隐藏：鼠标离开浮层（功能面板 / 选集面板）600ms 后自动收起。
   * 移回浮层即取消。纯桌面鼠标交互，触屏不受影响（不触发 mouseleave 语义）。
   */
  const panelHideTimer = useRef<number | null>(null)
  const clearPanelHideTimer = useCallback(() => {
    if (panelHideTimer.current !== null) {
      window.clearTimeout(panelHideTimer.current)
      panelHideTimer.current = null
    }
  }, [])
  const schedulePanelHide = useCallback(() => {
    clearPanelHideTimer()
    panelHideTimer.current = window.setTimeout(() => {
      panelHideTimer.current = null
      setPanel('')
      setEpPanelOpen(false)
    }, 600)
  }, [clearPanelHideTimer])
  // 卸载时兜底清计时器
  useEffect(() => clearPanelHideTimer, [clearPanelHideTimer])
  // 卸载时作废仍在途的换台请求，避免返回后还回写状态。
  useEffect(
    () => () => {
      liveSwitchSeqRef.current += 1
    },
    [],
  )

  /**
   * 把 `ctx.episodeUrl` 解析成可播直链。
   *
   * ## 只有历史续播会走到这里
   *
   * 详情页进来时 `ctx.episodeUrl` 已经是直链（详情页调过 `play()`），
   * `needResolve` 为 false，不会多发请求。
   *
   * 历史里存的是**源站剧集标识**（`av_UqNwvXK…`）—— 它不能当地址用，
   * 必须现场 `play()` 换直链。这也是为什么历史记录要存标识而不是直链：
   * 直链带 CDN 签名会过期，标识不会，隔几天再点还能播。
   */
  useEffect(() => {
    if (!needResolve) return
    if (!ctx?.siteKey || !ctxPlayUrl) return
    let alive = true
    setResolving(true)
    void (async () => {
      try {
        // 走统一的解析链路：源 play() → 解析接口 → 嗅探
        // （官源的地址是网页，只有解析接口能转成可播流）
        const r = await resolveToStreamRef.current(ctxPlayUrl, {
          siteKey: ctx.siteKey,
          line: ctx.episodeSource,
        })
        // 这两条日志是「链路到底走到哪」的分水岭：
        //   · 没有「返回」→ resolveToStream 内部卡住（多半是某个 await 挂住）
        //   · 有「返回」但 alive=false → effect 已被清理，结果被丢弃
        void uiLog(`[首次解析] 返回 alive=${alive} 有结果=${!!r} how=${r?.how ?? '-'}`)
        if (!alive) return
        if (!r) {
          toast('这一集解析失败，试试「解析」面板换个接口', 'error')
          return
        }
        // ## external = 已在浏览器打开站内播放页，这里不能再去播它
        //
        // 早先 `external` 标志返回后**没人看**，调用方照样
        // `setPlayUrl(r.url)` —— 那个 url 是 `bilibili.com/bangumi/play/…`
        // 这样的 HTML 页面，塞给 `<video>` 只会立刻报「无法解码」，
        // 进而触发自动回退 mpv，用户看到「切 mpv 也黑屏」。
        //
        // 现在明确区分：已经在外部播了，页内就停在这里、给提示，
        // 不挂播放内核、不启动 mpv。
        if (r.external) {
          // `how` 里有真实落点：应用内 WebView / 系统浏览器
          toast(`站内播放页已在「${r.how}」打开`, 'info')
          return
        }
        void uiLog(`[首次解析] setPlayUrl：${r.url.slice(0, 60)}`)
        setPlayUrl(r.url)
        setStreamHeaders(r.headers)
        setStreamContentType(r.contentType ?? '')
        setStreamPreview(Boolean(r.preview))
        setStreamRealSecs(r.realSecs)
        void uiLog('[首次解析] 状态已写入')
      } catch (e) {
        void uiLog(`[首次解析] 异常：${errText(e)}`, 'error')
        if (alive) toast(errText(e), 'error')
      } finally {
        void uiLog(`[首次解析] finally alive=${alive} → setResolving(false)`)
        if (alive) setResolving(false)
      }
    })()
    return () => {
      void uiLog('[首次解析] effect cleanup（alive→false）')
      alive = false
    }
    // ctxPlayUrl / siteKey 在整页生命周期里不变，跑一次就够
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [needResolve])

  /** 换源候选列表（手动换源面板用） */
  const [switchCands, setSwitchCands] = useState<
    import('../lib/ipc').SwitchCandidate[]
  >([])
  const [switchBusy, setSwitchBusy] = useState(false)

  /**
   * `resolveToStream` 的 ref 转发。
   *
   * ## 为什么不直接把函数定义在上面
   *
   * `resolveToStream` 依赖 `parses` / `parseIdx` 等状态，而首次进页面的
   * 解析 effect 在它们声明之前（React hooks 的调用顺序不能改）。
   * 用 ref 转发，effect 里通过 `ref.current` 调用，避免循环依赖。
   */
  const resolveToStreamRef = useRef<
    (
      pageUrl: string,
      opts?: { siteKey?: string; preferredParse?: number; line?: string },
    ) => Promise<{
      url: string
      headers: Record<string, string>
      /** 源声明的媒体类型（哔哩写 video/x-flv，但地址后缀是 .m4s） */
      contentType?: string
      /** 该地址只是会员片试看片段 */
      preview?: boolean
      /** 试看片的真实可播秒数（修正「时长不对」） */
      realSecs?: number
      how: string
      /** 地址已在外部浏览器打开，内置播放器不要再尝试播它 */
      external?: boolean
    } | null>
  >(async () => null)

  /**
   * 解析线路。
   *
   * 直连 = 源给的地址本身就是可播流（`parse: 0`），这是绝大多数情况。
   * 当源给的是**网页地址**（`parse: 1/2`）时，需要走解析器把它转成
   * 真实流地址。这里保留用户手动指定解析方式的能力 ——
   * 有些源的自动判定不准，手动指定能救回来。
   */
  /**
   * 订阅声明的解析接口列表（从 snapshot 读）。
   *
   * 这才是「解析」该用的东西：源给出播放页地址时，把地址拼到
   * 这些接口后面由它返回真实流。之前面板里只有「自动/直连/网页」
   * 三个空壳选项，等于没有解析能力。
   */
  const [parses, setParses] = useState<ParseSpec[]>([])
  /** 当前选中的解析接口下标（-1 = 自动，不指定） */
  const [parseIdx, setParseIdx] = useState(-1)
  /**
   * 当前站点的 `playerType`（来自订阅配置）。
   *
   * ## 为什么播放页需要它
   *
   * 哔哩、芒果这类官源的 `play()` 返回的是**站内播放页**，
   * 而网页解析接口对这两家实测全部失败（32 个接口 alive 都是 0）。
   * 风影的做法是给它们标 `playerType: "2"`，直接交给浏览器打开播放页
   * 用站内播放器播 —— 这是唯一稳的路子。
   *
   * 订阅快照里带了这个字段，进页面时按 siteKey 查一次即可。
   */
  /**
   * 上一次解析成功的接口地址。
   *
   * 解析接口的可用率很低（实测某订阅 42 个里只有 2~3 个真能用，
   * 其余是 HTML 页/502/套餐到期）。记住成功的那个，下次直接用它，
   * 就不必每次都白等前面那些失败的超时。
   */
  const lastGoodParseRef = useRef<string>('')
  /**
   * 解析拿到的流地址所需请求头（原始 state）。
   *
   * 部分解析服务返回的 m3u8 校验 Referer/UA，不带就 403。
   * 原来这些头只在 play() 的返回值里，解析接口给的没有地方存，
   * 于是「解析成功但播不出画面」。
   */
  const [streamHeadersRaw, setStreamHeaders] = useState<Record<string, string>>(
    () => ctx?.playHeaders ?? {},
  )
  /**
   * 源声明的媒体类型。
   *
   * 哔哩源会写 `contentType: "video/x-flv"`，而它的地址后缀是 `.m4s`。
   * 只按后缀分流会把它当原生直链丢给 `<video>`，解码失败、黑屏。
   * 拿不到声明时为空串，播放内核会退回看后缀。
   */
  const [streamContentType, setStreamContentType] = useState<string>(
    () => ctx?.playContentType ?? '',
  )
  /**
   * 当前流只是会员片的试看片段。
   *
   * 哔哩官方接口给未登录用户 `is_preview: 1`：地址能播，但只有几十秒，
   * 而接口报的时长是正片长度。UI 必须提示，否则用户看到
   * 「进度条 29 分钟、20 秒就播完」，还会以为播放器坏了。
   */
  const [streamPreview, setStreamPreview] = useState(false)
  /**
   * 试看片的真实可播秒数（来自后端估算）。
   *
   * 用于修正进度条：B 站试看片接口上报的时长是正片长度（29 分钟），
   * 实际只有约 1 分钟。不改的话进度条铺满 29 分钟、播 1 分钟就到底，
   * 用户看到的就是「时长不对」。
   */
  const [streamRealSecs, setStreamRealSecs] = useState<number | undefined>(undefined)
  /**
   * 给 VideoEngine 的稳定引用版本。
   *
   * hls 的 effect 依赖这个对象；每次渲染都传新对象会让 hls 实例
   * 被销毁重建，表现为「画面出不来、进度永远 0」。
   */
  const streamHeaders = useMemo(() => streamHeadersRaw, [streamHeadersRaw])

  /** 内置内核的控制句柄 */
  const veRef = useRef<VideoEngineHandle | null>(null)
  /** 内置内核的当前状态（与 mpv 的 state 结构对齐） */
  const [veState, setVeState] = useState<{
    paused: boolean
    positionMs: number
    durationMs: number
    volume: number
    muted: boolean
    /** 源视频真实分辨率（0 = 还没拿到） */
    width: number
    height: number
  }>({
    paused: false,
    positionMs: 0,
    durationMs: 0,
    volume: 100,
    muted: false,
    width: 0,
    height: 0,
  })

  /**
   * 传给 VideoEngine 的回调**必须用 useCallback 固定引用**。
   *
   * 踩过的坑：原本是两个内联箭头函数，每次渲染都是新引用，
   * 而 VideoEngine 的挂载 effect 依赖里有 onFallback ——
   * 于是每次 `setVeState` 触发重渲染 → effect 重新执行 →
   * hls 实例被销毁重建 → 进度永远 0，画面永远出不来。
   *
   * 表现就是「内置播放器进不去」。
   */
  const handleVeState = useCallback(
    (s: typeof veState) => setVeState(s),
    [],
  )
  /**
   * mpv 内核：拉起 / 关闭原生播放器。
   *
   * ## 为什么必须有这一段
   *
   * 详情页把 `playerOpen` 删掉了（注释写「由播放页启动」），
   * 但播放页只实现了内置 `<video>` 分支 —— 切到 mpv 后**没有任何人**
   * 去启动 mpv 进程，页面就只剩黑底 + `00:00`（用户看到的
   * 「切换了 mpv 就一直这样」）。
   *
   * 这里补齐：进页面 / 换集 / 中途切到 mpv 都拉起；
   * 切回内置时把 mpv 关掉，否则它的独立窗口会一直浮在界面上。
   */
  const prevEngineRef = useRef<'builtin' | 'mpv' | null>(null)
  /** 从 mpv 切回内置时，待恢复的进度（毫秒）。0 表示不需要恢复。 */
  const resumeBuiltinRef = useRef(0)
  /** 内置播放失败后，切 mpv 时要恢复的进度 */
  const resumeAfterSwitchRef = useRef(0)
  /** 已尝试过自动回退，避免内置/mpv 之间来回切 */
  const fallbackTriedRef = useRef(false)
  /**
   * 本片内核是否是**用户明确选的**（手动切换 / 内置失败自动回退）。
   *
   * ## 为什么必须有这个开关（用户反馈「mpv 用不了，内置可以」）
   *
   * 原先的落盘 effect 无条件 `setItem(engineKey, engine)`，而它在首次挂载时
   * 就会跑一次 —— 于是「从没选过内核」的用户，也被按默认值 builtin 记成了
   * 「这部片要用 builtin」。之后他到设置里改成 mpv，再打开同一部片，
   * 恢复逻辑发现 saved=builtin ≠ global=mpv，就把全局偏好又写回 builtin，
   * 用户表现为「切了 mpv 也没用，一直是内置」。
   *
   * 记忆功能只该记**真实选择**，不能记默认值，所以用这个标志把关。
   */
  const engineExplicitRef = useRef(false)

  /**
   * ## 历史续播：进页面时要跳到的位置
   *
   * 之前历史只带了「哪部片哪一集」，**没带看到哪儿了** ——
   * 从「继续观看」点进去永远从 00:00 开始，用户得自己拖回去
   * （用户反馈的「历史续播不能自动记忆当前播放时长」）。
   *
   * 这里用 ref 而不是 state：位置只在**首次起播**时消费一次，
   * 不需要触发重渲染；消费后清零，避免每次 veState 更新都把人拖回去。
   */
  const pendingResumeRef = useRef(Math.max(0, ctx?.positionMs ?? 0))
  /** 当前 playUrl 的 ref（续播重试定时器里读最新值） */
  const playUrlRef = useRef(playUrl)
  playUrlRef.current = playUrl
  /** 正在执行的续播目标（毫秒；0=没有）。续播期间禁止把历史覆盖成更小进度 */
  const resumeApplyRef = useRef(0)
  /** mpv 续播：等待文件就绪后再 seek 的目标（毫秒；0=没有） */
  const mpvResumeRef = useRef(0)
  /** mpv 续播已尝试次数（驱动重试，最多 12 次 × 500ms） */
  const mpvResumeTriedRef = useRef(0)
  /**
   * 用户手动定位的次数（拖动进度条 / 方向键 / 重播）。
   *
   * 续播 seek 的重试/监控发现它变了就立即停手：用户已经把画面拖到
   * 自己想去的地方，旧的历史续播目标不能再和用户抢进度。
   */
  const userSeekSeqRef = useRef(0)
  /** mpv 当前实际打开成功的地址（可能与 playUrl 不同：走了宿主代理） */
  const mpvOpenedUrlRef = useRef('')
  /** 上一次已处理的 mpv eof 值：只消费 false→true 的边沿，不消费残留的 true */
  const lastMpvEofRef = useRef(false)
  /** 本页是否已经因 eof 自动换过集（一次播放最多自动跳一集，防止连环跳） */
  const eofJumpedRef = useRef(false)
  /** 上次因 eof 自动换集的时刻（两次至少间隔 8 秒） */
  const eofJumpedAtRef = useRef(0)
  /** 取走一次性续播位置（取后清零，保证只生效一次） */
  const takePendingResume = useCallback(() => {
    const v = pendingResumeRef.current
    pendingResumeRef.current = 0
    return v
  }, [])

  /**
   * 记住「这部片上次用的播放内核」。
   *
   * 用户在内置/mpv 之间切过之后，下次从历史记录续播应该直接用上次那个内核 ——
   * 不然想用 mpv 看 H.265 的人每次都得重新点一遍设置。
   *
   * 存在 localStorage（键按站点+片 id），不影响全局默认值：
   * 全局默认仍在设置里，这里只是「这部片的偏好」。
   */
  /**
   * 键名带 v2：旧版（v1）把「没选过时的默认值」也当成选择写进了记录，
   * 大量片子因此被固化成 builtin。若继续沿用同一个键，这些被污染的记录
   * 仍会把用户新设的全局 mpv 覆盖回 builtin —— 症状和用户报的一模一样。
   * 换命名空间让旧记录直接失效，并顺手删掉，不留垃圾。
   */
  const engineKey = ctx?.siteKey && ctx?.vodId ? `mediahub.engine.v2.${ctx.siteKey}.${ctx.vodId}` : ''
  const legacyEngineKey = ctx?.siteKey && ctx?.vodId ? `mediahub.engine.${ctx.siteKey}.${ctx.vodId}` : ''
  /** 本片是否已执行过「恢复记忆内核」，避免每次 engine 变化都回滚用户选择 */
  const engineRestoredRef = useRef(false)
  /**
   * 换片时重置「本片是否已明确选择 / 是否已恢复过」。
   *
   * 必须声明在落盘与恢复两个 effect **之前**：React 按声明顺序执行 effect，
   * 放在后面会来不及复位。用 lastKey 比对而不是只靠首挂载守卫，
   * 这样同一次挂载内切换影片（engineKey 变化）也能正确复位。
   */
  const engineKeySeenRef = useRef<string | null>(null)
  useEffect(() => {
    if (engineKeySeenRef.current === engineKey) return
    engineKeySeenRef.current = engineKey
    engineExplicitRef.current = false
    engineRestoredRef.current = false
  }, [engineKey])

  /** 只落盘「用户明确选过」的内核；默认值不写，否则会永久锁死这部片 */
  useEffect(() => {
    if (!engineKey || !engineExplicitRef.current) return
    try {
      localStorage.setItem(engineKey, engine)
    } catch {
      /* 忽略 */
    }
  }, [engineKey, engine])

  /**
   * 进页面：若这部片有记录的内核，切过去（只在首次挂载跑一次）。
   *
   * 这里**只改本页状态** `setEngine`，不调 `setPlayerEngine`：
   * 后者会写全局偏好键，等于让「某一部片的选择」反过来覆盖用户在设置里
   * 选的默认内核 —— 那正是「设置里选了 mpv，打开片子又变回内置」的成因。
   */
  useEffect(() => {
    if (engineRestoredRef.current || !engineKey) return
    engineRestoredRef.current = true
    try {
      // 清掉旧版污染的记录（只删本片这一条，不遍历、不误伤别的键）
      if (legacyEngineKey) localStorage.removeItem(legacyEngineKey)
      const saved = localStorage.getItem(engineKey)
      if (saved === 'builtin' || saved === 'mpv') {
        if (saved !== getPlayerEngine()) setEngine(saved)
        // 已有记录属于用户既往的明确选择，继续允许覆盖更新
        engineExplicitRef.current = true
      }
    } catch {
      /* 忽略 */
    }
  }, [engineKey, legacyEngineKey])

  useEffect(() => {
    const prev = prevEngineRef.current
    prevEngineRef.current = engine

    if (engine !== 'mpv') {
      if (prev === 'mpv') {
        // ## mpv → 内置：接住播放进度
        //
        // mpv 那边已经播到某个位置，切回内置时 `<video>` 是从 0 开始的 ——
        // 用户看到的是「一切内核就从头重播」。这里把当前进度记下来，
        // 等内置拿到时长后 seek 过去（见下面的 resumeBuiltinRef effect）。
        if (!liveFromCtx && posRef.current > 1500) {
          resumeBuiltinRef.current = posRef.current
        }
        void playerCommand({ action: 'stop' }).catch(() => {})
      }
      return
    }
    if (!playUrl) {
      // 没有地址就别去启动 mpv：否则会打开一个空播放器。
      // 但「还在解析地址」不是错误 —— 静默等待，等 playUrl 到账后本 effect
      // 会自动重跑并拉起 mpv（之前这里无条件弹 toast「无法切换到 mpv」，
      // 每次从历史/详情进页面都会误报，用户以为是 mpv 启动失败）。
      if (!resolving) toast('没有可播放的地址，无法切换到 mpv', 'error')
      return
    }
    // ## mpv 需要 file:// 而不是 asset://
    //
    // 本地视频进页面时 URL 是按「当时的内核」生成的：内置是
    // `http://asset.localhost/<百分号编码路径>`，mpv 是 `file:///...`。
    // 内置解码失败自动回退 mpv（或用户手动切 mpv）后，playUrl 还是 asset 协议 ——
    // mpv 不认 WebView 的 asset 协议，拿它 open 只会报错/黑屏。
    // 这里按目标内核重新归一化：本地地址一律转成 file:// 再交给 mpv；
    // 网络流（http/https/m3u8 直播源）原样返回，不受影响。
    const mpvTargetUrl = localUrlForTarget(playUrl, 'mpv')
    void uiLog(`[mpv] 启动播放：engine=${engine} url=${mpvTargetUrl.slice(0, 70)}`)

    let cancelled = false
    // ## 串行化 mpv 启动
    //
    // 实测 14:49：同一页里「换集」会连续触发两次本 effect（旧地址一次、新地址一次），
    // 两条异步链同时走到 player_open → 后端 ensure_started 里互相 shutdown →
    // 「mpv 连接已断开」。用一个模块级 Promise 链把所有 mpv 启动排队，
    // 且进链后若已被新一轮取代（cancelled）就直接放弃。
    void runSerialized(async () => {
      if (cancelled) return
      try {
        const cur = await fetchPlayerState()
        if (cancelled) return
        // 已经是这条地址（直播页会先自己 playerOpen 再进播放页）→ 不重启
        if (cur.open && cur.url === mpvTargetUrl) {
          mpvOpenedUrlRef.current = cur.url
          setState(cur)
          return
        }
        // ## 这里只允许两种「恢复进度」的来源，**绝不能用 posRef.current**
        //
        // 旧代码：`… : posRef.current > 1500 ? posRef.current : pendingResumeRef.current`。
        // posRef 永远保存「上一次上报的播放位置」。换下一集时它还是上一集
        // 片尾的位置（实测 1260.44s）→ 新一集 open 后立刻被 seek 到 1260s，
        // 然后续播重试每隔 500ms 再 seek 一次、连发 12 次（mpv 日志里 78s–84s
        // 连续 12 条 seek 1260.44），新一集一开始就是残的、进度条时长也对不上。
        //
        // 现在：
        //   · 内置失败自动回退 / 手动切到 mpv：用 resumeAfterSwitchRef；
        //   · 初次进入页面（从历史「继续观看」）：用 pendingResumeRef，且只消费一次；
        //   · 换集 / 换源 / 角色重开：两个 ref 都已在 gotoEpisode/applySwitch 里清零，
        //     resume 自然为 0 —— 新一集从头播。
        const switchingFromBuiltin = prev === 'builtin'
        let resume = 0
        if (!liveFromCtx) {
          if (resumeAfterSwitchRef.current > 0) {
            resume = resumeAfterSwitchRef.current
            resumeAfterSwitchRef.current = 0
          } else if (switchingFromBuiltin && posRef.current > 1500) {
            // 内置→mpv 切内核：接住内置内核当前的进度
            resume = posRef.current
          } else {
            resume = pendingResumeRef.current
            pendingResumeRef.current = 0
          }
          // 目标不能超过新片的时长（mpv 还没报时长时留到下面按 duration 夹紧）
          if (state?.durationMs && resume > state.durationMs - 1000) {
            resume = Math.max(0, state.durationMs - 2000)
          }
        }
        /**
         * ## isLive 必须照实传
         *
         * 原来这里硬编码 `isLive: false`：切到 mpv 时直播流被当成点播，
         * mpv 会去找时长、算进度、尝试 seek —— 对没有时长的直播流
         * 直接卡住，用户看到的就是「一切换内核台就不能播了」。
         *
         * 标题也要传台名（原来传的是 ctx.vodName，直播下它可能是空）。
         */
        const title = liveFromCtx ? liveTitle || ctx?.vodName || '直播' : ctx?.vodName ?? ''
        // ## 必须把头一起传下去
        //
        // 早先这里只传 url，`headers` 被丢掉了。而后端 `player_open`
        // 会把它转成 mpv 的 `referrer` / `user-agent` / `http-header-fields`
        // （见 player/ipc.rs 的 loadfile）—— 少了这一环，mpv 发出的请求
        // 也不带 Referer，哔哩/芒果的 CDN 照样 403。
        //
        // 内置内核走的是后端流代理（proxy_route），mpv 走的是这里，
        // 两条路都必须把源给的请求头带上。
        // mpv 直接用原始地址：MPD 的分片自带签名，player_open 会把
        // `streamHeaders` 转成 mpv 的 referrer / http-header-fields，
        // 让它自己补 Referer。
        //
        // 别再让 mpv 走本地代理 —— 试过把 MPD 转成 HLS 后再喂给 mpv，
        // ffmpeg 的 hls demuxer 会把「相同 URI + BYTERANGE」当连续流，
        // 结果大量 offset 错位、`Invalid NAL unit size`，画面直接不出。
        // ## mpv 也走宿主流代理
        //
        // 以前 mpv 拿的是原始地址 + 头，直连源内部代理（`/proxy?do=pan`）。
        // 但网盘 JVM 代理回的 206 不带 `Content-Range`/`Content-Length`：
        //   · 百度原画 MP4（moov 在文件尾）→ ffmpeg 报 `moov atom not found`；
        //   · 夸克 MKV 拖动 → 无文件总长，seek 到尾部取索引失败卡死。
        // 宿主流代理（proxyRoute）会补上真实的区间头 + 总长度（按容器头推算），
        // 所以 mpv 也要先把地址登记进去；已带源请求头时代理会自己补头。
        let mpvUrl = mpvTargetUrl
        let mpvHeaders = streamHeaders
        //
        // 只对「源内部本机代理」（形如 `http://127.0.0.1:<端口>/proxy?do=pan…`）
        // 套宿主代理。普通 CDN/HLS/MPD（如哔哩 MPD）仍然直连 + 原始请求头，
        // 不受影响（DASH 清单走代理会被转成 HLS，mpv 反而放不了）。
        if (
          streamHeaders &&
          Object.keys(streamHeaders).length > 0 &&
          /^http:\/\/(?:127\.0\.0\.1|localhost):\d+\/proxy\?/i.test(playUrl)
        ) {
          try {
            const local = await proxyRoute(playUrl, streamHeaders)
            if (local) {
              mpvUrl = local
              mpvHeaders = {}
              void uiLog(`[mpv] 经宿主代理：${local.slice(0, 60)}`)
            }
          } catch {
            /* 代理不可用时保留原始地址 + 头 */
          }
        }
        if (cancelled) return
        const st = await playerOpen({
          url: mpvUrl,
          headers: mpvHeaders,
          isLive: liveFromCtx,
          title,
        })
        if (cancelled) return
        void uiLog(`[mpv] player_open 成功 open=${st.open} url=${String(st.url ?? '').slice(0, 60)}`)
        mpvOpenedUrlRef.current = String(st.url ?? '')
        endedRef.current = false
        lastMpvEofRef.current = false
        setState(st)
        // 占位框刚挂载时 ResizeObserver 还没跑，先手动上报一次矩形，
        // 让 mpv 直接落在画面区里（否则会先盖住上下控制条再被纠正）。
        window.setTimeout(() => reportRect(), 60)
        // 同步「铺满」状态：mpv 的 --panscan=0 是启动参数，
        // 直播默认要铺满，所以启动后按当前 fillMode 补一次。
        if (fillRef.current) {
          void playerCommand({ action: 'fill', value: 1 }).catch(() => {})
        }
        // ## 按记忆值自动应用画质增强
        //
        // mpv 不读 CSS，只有内置内核的 `style={{filter}}` 会跟着 `qualityOn` 走。
        // 所以切到 mpv（或带着记忆值首次进 mpv）时必须显式下发一次 ——
        // 否则用户上次开的臻彩增强在新一集/直播里就"失效"了。
        //
        // 用 ref 读而不是把 `qualityOn` 放进依赖：后者会让用户每次
        // 点开关都把 mpv 重启一遍（这个 effect 的职责是开播放器）。
        if (qualityRef.current) {
          void playerCommand({ action: 'quality', value: 1 }).catch(() => {})
        }
        if (!liveFromCtx && resume > 1500) {
          // 不能在这里立刻 seek：loadfile 是异步的，此时 mpv 还没拿到时长，
          // seek 会被丢弃/报错（历史续播看起来完全没生效）。
          // 交给下面的「mpv 续播应用」effect：等 state.durationMs > 0 再定位。
          mpvResumeRef.current = resume
          mpvResumeTriedRef.current = 0
        } else {
          // 新一集从头播：确保上一集遗留的续播目标不会误触发
          mpvResumeRef.current = 0
          mpvResumeTriedRef.current = 0
        }
      } catch (e) {
        void uiLog(`[mpv] 启动失败：${errText(e)}`, 'error')
        if (!cancelled) toast(errText(e), 'error')
      }
    })
    return () => {
      cancelled = true
    }
    // resolving 也进依赖：解析占位期间不报错，地址到账后重跑本 effect 拉起 mpv
  }, [engine, playUrl, streamHeaders, ctx?.vodName, liveTitle, liveFromCtx, resolving, toast])

  /**
   * 内置内核：拿到时长后恢复播放位置。
   *
   * 两个来源，只消费一次：
   * 1. `resumeBuiltinRef` —— 从 mpv 切回内置时接住的进度；
   * 2. `pendingResumeRef` —— 从历史/继续观看进来时的续播位置。
   *
   * 消费后立即清零 —— 否则每次 veState 更新都会把用户拖回那个时间点。
   */
  useEffect(() => {
    if (engine !== 'builtin') return
    if (veState.durationMs <= 0) return
    const h = veRef.current
    if (!h) return
    const carried = resumeBuiltinRef.current
    // 切换内核带来的进度优先，其次才是历史续播
    const want = carried > 1500 ? carried : takePendingResume()
    if (want <= 1500) return
    if (carried > 1500) resumeBuiltinRef.current = 0
    // 已经接近目标位置（mpv 那边可能本来就接着播）就不用再 seek
    if (Math.abs(veState.positionMs - want) < 3000) return
    // ## 历史续播：不能只 seek 一次
    //
    // 实测（用户反馈「继续看变成重看」）：HLS 流刚拿到 duration 时 MediaSource
    // 还没把目标时间段的 buffer 灌进来，`video.currentTime = want` 会被浏览器
    // 夹回 0（或立刻被下一个分片加载重置）→ `timeupdate` 又报 positionMs:0 →
    // 历史记录被覆盖成 0 → 下次继续看只能从头。
    //
    // 这里改为「seek 后盯 6 秒」：只要位置还没追上目标就把当时位置记下来重下一个
    // `/s/<token>?start=` 再 seek 一次；任何时刻位置已接近目标即停止。
    // 用 ref 记录本次续播目标，避免 veState 每 250ms 一次更新时重复触发。
    // 目标夹到真实时长内，避免 currentTime 赋值被浏览器夹到末尾触发 ended。
    const safeWant = Math.max(0, Math.min(want, veState.durationMs - 1500))
    if (safeWant <= 1500) {
      resumeApplyRef.current = 0
      return
    }
    const seq = userSeekSeqRef.current
    resumeApplyRef.current = want
    // 先 seek 一次
    h.seek(safeWant)
    // 盯 6 秒：只要位置还没追上目标就再 seek（HLS 刚拿到 duration 时首次 seek 可能被
    // 浏览器夹回 0；每次 timeupdate 报 0 又会把历史覆盖成 0 → 下次只能重看）。
    let tries = 0
    const timer = window.setInterval(() => {
      tries += 1
      const cur = posRef.current
      // 用户已手动拖动/按键定位：停止续播重试，用户优先
      if (userSeekSeqRef.current !== seq) {
        window.clearInterval(timer)
        resumeApplyRef.current = 0
        return
      }
      if (Math.abs(cur - safeWant) < 2500 || tries > 20) {
        window.clearInterval(timer)
        resumeApplyRef.current = 0
        return
      }
      // 已经在目标之后继续播放（seek 生效，误差在容忍外）→ 不要往回拽
      if (cur > safeWant + 2500) {
        window.clearInterval(timer)
        resumeApplyRef.current = 0
        return
      }
      const hh = veRef.current
      if (hh) hh.seek(safeWant)
    }, 300)
    return () => window.clearInterval(timer)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [engine, veState.durationMs, takePendingResume])

  /**
   * mpv 内核：历史续播 / 切内核接续（**不是**换集续播）。
   *
   * 必须等 mpv 报出真实时长（`state.durationMs > 0`）且新文件已经 loaded
   * （`state.fileLoaded !== false`）再 seek。之前是在 player_open 返回后立刻
   * seek —— 那时 mpv 还没打开文件，命令被丢弃。
   *
   * ## 只发一次，绝不 12×500ms 盲发（2026-12-24 重写）
   *
   * 旧实现每 500ms 重发一次 `seek absolute`，最多 12 次：
   *   · mpv 在云端大文件上的精确 seek 本身要 1–3 秒；前一次还没落地，
   *     后一次同目标又来，mpv 只会把它当成 cascade 排队/重排（实测日志
   *     78s–84s 连续 12 条 seek 1260.44，每次 hr-seek 都把解码重来一遍）；
   *   · 换集时如果目标还是上一集的位置，新一集就被反复拖回去，
   *     前端位置迟迟不变 →「切换下一集时长不动」。
   *
   * 现在：发一次 → 只做被动监控（每 500ms 看一次 pos）：
   *   · 位置已接近目标 → 结束；
   *   · 用户手动拖动/方向键（userSeekSeqRef 变化）→ 立即停手，用户优先；
   *   · 超过 12 秒仍未到达 → 记录并放弃（不反复打断播放）；
   *   · 位置明显越过目标继续向前走（说明 seek 已生效、只是误差 >2.5s）→ 结束。
   */
  useEffect(() => {
    if (engine !== 'mpv') return
    if (mpvResumeRef.current <= 1500) return
    if (!state?.open) return
    if ((state.durationMs ?? 0) <= 0) return
    if (state.fileLoaded === false) return
    // 目标夹到真实时长内：超出片长会让 mpv 直接 EOF → 误触发连播
    const dur = state.durationMs
    const rawWant = mpvResumeRef.current
    const want = Math.max(0, Math.min(rawWant, dur - 2000))
    if (want <= 1500) {
      mpvResumeRef.current = 0
      resumeApplyRef.current = 0
      return
    }
    // 立即消费目标，避免 duration/pos 每次变化都重新触发 seek
    mpvResumeRef.current = 0
    const seq = userSeekSeqRef.current
    // 续播期间禁止上报小进度把历史覆盖成 0（与内置一致）
    resumeApplyRef.current = want
    void uiLog(`[mpv] 续播 seek 目标=${want}ms（文件已 loaded，时长=${dur}ms）`)
    // 发一次精确 seek；不走 cmd() —— cmd 会把返回的旧快照 setState 回前端
    void playerCommand({ action: 'seek', value: want }).catch(() => {})
    const started = Date.now()
    let lastPos = -1
    const timer = window.setInterval(() => {
      const cur = posRef.current
      if (userSeekSeqRef.current !== seq) {
        window.clearInterval(timer)
        resumeApplyRef.current = 0
        void uiLog(`[mpv] 续播中止：用户已手动定位（pos=${cur}ms）`)
        return
      }
      if (Math.abs(cur - want) < 2500) {
        window.clearInterval(timer)
        resumeApplyRef.current = 0
        void uiLog(`[mpv] 续播到达 pos=${cur}ms target=${want}ms`)
        return
      }
      // 已经越过目标在往前播 → seek 生效，误差容忍
      if (cur > want + 2500 && cur - lastPos >= 0 && lastPos >= 0) {
        window.clearInterval(timer)
        resumeApplyRef.current = 0
        void uiLog(`[mpv] 续播完成（略过目标）pos=${cur}ms target=${want}ms`)
        return
      }
      lastPos = cur
      if (Date.now() - started > 12_000) {
        window.clearInterval(timer)
        resumeApplyRef.current = 0
        void uiLog(`[mpv] 续播超时放弃 pos=${cur}ms target=${want}ms`, 'warn')
      }
    }, 500)
    return () => window.clearInterval(timer)
  }, [engine, state?.open, state?.durationMs, state?.fileLoaded])

  const handleVeFallback = useCallback(
    (reason: string) => {
      /**
       * 内置内核放不了 → **自动切到 mpv**（保留当前进度）。
       *
       * 早先的策略是「只提示、不自动切」，因为那时切内核会从头重播、
       * 还会莫名弹出一个原生窗口，体验很差。
       *
       * 现在这两个问题都解决了：
       * - 切 mpv 时会带上 `posRef.current` 继续播（不重播）
       * - 切换是用户点播触发的，属于预期内的「这片内置放不了」
       *
       * 而实际后果是：H.265 / 私有协议 / 某些 m3u8 加密流在内置里
       * 一律黑屏，用户必须自己去设置里找开关 —— 太绕。直接切过去，
       * 并用 toast 说明发生了什么。
       *
       * 防循环：mpv 也失败时不再来回切（`fallbackTriedRef`）。
       */
      if (fallbackTriedRef.current) {
        toast(`内置与 mpv 都无法播放：${reason}`, 'error')
        return
      }
      fallbackTriedRef.current = true
      toast(`内置解码不支持该格式，已切换到 mpv（${reason}）`, 'info')
      // 记住当前位置，mpv 启动后会 seek 回来
      if (!liveFromCtx) resumeAfterSwitchRef.current = posRef.current
      // 自动回退只记「本片」偏好，不改全局默认：
      // 全局默认必须保持内置，否则一部 H.265 片子会把之后所有片子都带成 mpv。
      // 本片经 engineExplicitRef 落盘 engineKey，下次打开同一部片仍直接用 mpv。
      engineExplicitRef.current = true
      setEngine('mpv')
    },
    [toast, liveFromCtx],
  )
  const handleVeReady = useCallback((h: VideoEngineHandle) => {
    veRef.current = h
    void uiLog('[引擎] ready（内置内核已就绪）')
  }, [])

  // 播放页挂载时验证一次前端日志通道是否可用。
  // 这条日志是排查其它「前端没反应」问题的前提：如果它都没出现，
  // 说明 ui_log 链路本身断了，别再从播放逻辑里找原因。
  useEffect(() => {
    void uiLog(
      `[播放页] 挂载 site=${ctx?.siteKey ?? '?'} ep=${ctx?.episodeName ?? '?'} needResolve=${needResolve}`,
    )
  }, [])

  /**
   * 内置内核播完这一集（`<video>` 的 `ended` 事件）。
   *
   * ## 为什么单独一个回调，而不是在「位置接近时长」里判
   *
   * 那条判据在所有站点上都不成立 —— 用户反馈正是「所有站点都不能连播」：
   *
   * - 直播 / 流式 m3u8：`duration` 是 `NaN`，上报 0，减法永远不成立
   * - 分段/试看片：报的时长偏大，位置永远追不上
   * - `timeupdate` 约 250ms 一次，判据窗口设窄会整个漏掉
   *
   * `ended` 是浏览器在播放真正到达末尾时必触发一次的语义事件，
   * 上面三种情况全都不受影响。
   *
   * `endedRef` 防重：`ended` 之后如果用户拖动进度条再回到末尾，
   * 不该又跳一集。
   */
  const handleVeEnded = useCallback(() => {
    if (liveFromCtx) return
    if (endedRef.current) return
    endedRef.current = true
    void uiLog(`[连播] 内置内核播完 ep=${epIdx + 1}/${episodes.length}`)
    // ## 秒跳保护
    //
    // 见 `epStartTsRef` 的说明：加载失败 / 空文件会立刻派发 `ended`，
    // 若照旧自动下一集，就会「跳一集 → 又是空文件 → 再跳」，
    // 十几秒把整部剧跳完。这里是唯一的刹车。
    if (epStartTsRef.current > 0 && Date.now() - epStartTsRef.current < 3000) {
      toast('这一集没取到有效内容，已暂停连播（可手动点下一集）', 'error')
      return
    }
    // 明确的反馈：连播是画面自己跳了，不说明的话用户会以为
    // 播放器出问题或者自己误触了什么。
    toast('本集播完，继续下一集', 'info')
    nextEpRef.current()
  }, [liveFromCtx, toast, epIdx, episodes.length])

  /**
   * 拖动值的 ref 副本。
   *
   * `setDragging` 是异步的：`onPointerDown` 里设了值，紧接着的
   * `onChange` 读到的 `dragging` 仍是旧值（null），于是走「立即 seek」分支，
   * 而 seek 在缓冲期会被丢掉 —— 这就是「拖了没反应」的直接原因。
   * 用 ref 同步读写，彻底避开这个竞态。
   */
  const draggingRef = useRef<number | null>(null)
  /** 拖动中待提交的目标位置 */
  const seekPendingRef = useRef<number | null>(null)
  /** 拖动中的节流定时器 */
  const seekTimerRef = useRef<number | null>(null)
  /**
   * 长按 ←/→ 的虚拟进度目标（累加值）。
   * posRef 要等播放器回报才更新（几百 ms 一次），长按连发若都以它为基准，
   * 几十次按键会反复跳到同一个点 ——「长按不能改变时长」。
   */
  const seekKeyTargetRef = useRef<number | null>(null)
  /** 最近一次 ←/→ 按键时间戳：超过阈值就重新以真实 pos 为累加基准 */
  const seekKeyTsRef = useRef(0)
  /** ←/→ 正被按住：pendingSeek 的显示释放在按住期间不能交还控制权 */
  const seekKeyHoldRef = useRef(false)
  /** 虚拟显示的节流时间戳：连发 30 次/秒，全量 setState 会渲染风暴 */
  const uiTsRef = useRef(0)
  /** 当前内核的 ref 副本（keydown 闭包里要读最新值决定中途发不发 seek） */
  const engineRef = useRef(engine)
  /** 最近一次「从全屏退回窗口」的时间戳：防止双击返回/连按 ESC 多退一级到详情页 */
  const exitGuardTsRef = useRef(0)
  const slotRef = useRef<HTMLDivElement | null>(null)
  /** 最后一次交互的时间戳，轮询据此判断是否该隐藏控制条 */
  const lastActive = useRef(Date.now())
  /** 暂停状态的 ref：轮询里要读最新值，避免闭包捕获旧 state */
  const pausedRef = useRef(false)
  const lastRect = useRef<string>('')
  /**
   * 是否有 HTML 弹层盖在画面上（功能面板 / 选集抽屉）。
   *
   * mpv 是原生子窗口、永远在 WebView 之上，弹层会被它挡住 ——
   * 所以面板打开期间要让 mpv 让位（缩到不可见），关掉再恢复。
   * 用 ref 是为了让 reportRect 这个 useCallback 读到最新值而不用重建。
   */
  const overlayRef = useRef(false)

  // 首次拉一次状态（页面可能由外部直接进入）
  useEffect(() => {
    void (async () => {
      try {
        setState(await fetchPlayerState())
      } catch {
        /* 播放器未就绪时忽略，事件会补上 */
      }
    })()
  }, [])

  // 订阅进度与状态
  useEffect(() => {
    const offA = onPlayerProgress((s) => setState(s))
    const offB = onPlayerState((s) => setState(s))
    return () => {
      offA()
      offB()
    }
  }, [])

  /**
   * 观看进度上报。
   *
   * 节流策略（与后端 history.rs 的双重节流配合）：
   * - 每 10 秒最多上报一次（后端还会再做 5 秒落盘节流）
   * - 离开页面、暂停、进度跳变 >30 秒时立即上报
   * 这样既不会因为 mpv 250ms 一次推送打爆 IPC，也不会丢进度。
   */
  const lastReport = useRef(0)
  const lastPos = useRef(0)

  const reportProgress = useCallback(
    (force = false) => {
      if (!ctx) return
      // ## 必须引擎无关
      //
      // 原来读 `stateRef.current`（那是 **mpv** 的状态）：
      // 内置内核下 state 恒为 null，于是这里第一句就 return ——
      // 用内置内核看片时**历史记录一条都不会写入**，
      // 详情页回来也就没有「接着看」、没有集数高亮。
      //
      // 改为读 posRef/durRef/openRef：它们由渲染时统一从当前内核取值，
      // 内置与 mpv 都对。
      const isLiveNow = liveFromCtx || isLiveRef.current
      if (!openRef.current || isLiveNow) return
      const now = Date.now()
      const curPos = posRef.current
      const curDur = durRef.current
      // 续播进行中（还没真正跳到目标位置）不要把 0/初始位置写进历史
      if (resumeApplyRef.current > 0 && Math.abs(curPos - resumeApplyRef.current) > 3000) return
      const jumped = Math.abs(curPos - lastPos.current) > 30_000
      if (!force && !jumped && now - lastReport.current < 10_000) return
      lastReport.current = now
      lastPos.current = curPos
      // ## 集名/集标识必须取「当前实际在播的那一集」
      //
      // ctx 是进页面时的路由参数，**换集后不会更新**。原来直接写
      // ctx.episodeName / ctx.episodeUrl，于是用户在播放页连看三集，
      // 历史里始终记着进来时那一集，进度却是第三集的时长 ——
      // 下次「继续观看」会跳到第一集的第 40 分钟，完全对不上。
      //
      // ## 但 `episodes[].url` 是**源站剧集标识**，不是可播地址
      //
      // 详情页传进来的 `ctx.episodeUrl` 是 `play()` **解析后**的直链；
      // 而 `episodes[].url` 是详情里的原始标识（如懂片的 `av_UqNwvXK…`）。
      // 直接把它存进历史，续播时会被当成播放地址送进内核 ——
      // 内置内核解不了，报「无法解码」（用户实测的故障）。
      //
      // 所以：**历史里存源站标识**（它不随 CDN 过期，能长期复现同一集），
      // 起播时再由播放页调 `play()` 换成人能播的直链。
      const nowEp = curEp
      void uiLog(`[历史] 记录进度 pos=${Math.round(curPos)}ms dur=${Math.round(curDur)}ms engine=${engineRef.current} open=${openRef.current}`)
      void historyRecord({
        siteKey: ctx.siteKey,
        vodId: ctx.vodId,
        vodName: ctx.vodName,
        pic: ctx.pic,
        episodeName: nowEp?.name ?? ctx.episodeName,
        // 有当前集就存它的源站标识；否则用 ctx 那份（详情页已解析过的直链）
        episodeUrl: nowEp?.url ?? ctx.episodeUrl,
        // 线路名一起记住：网盘 JAR 源续播时 play(flag, id) 的 flag 必须是它
        source: nowEp?.source ?? ctx.episodeSource,
        positionMs: curPos,
        durationMs: curDur,
        updatedAtMs: now,
        finished: curDur > 0 && curPos / curDur >= 0.95,
      }).catch(() => {
        /* 进度记录失败不影响播放 */
      })
    },
    [ctx, liveFromCtx, curEp],
  )

  /**
   * 进度事件里顺带触发上报。
   *
   * ## 依赖里必须有 veState
   *
   * 内置内核没有 mpv 的 `state`（恒为 null），原来只依赖 state 的
   * effect 永远不触发 → 历史记录一条都写不进去。
   * veState 在内置播放时每几百毫秒更新一次，正好可以驱动上报。
   */
  useEffect(() => {
    stateRef.current = state
    reportProgress()
  }, [state, veState, reportProgress])

  /**
   * 离开页面：保存进度 + **强制停掉播放器**。
   *
   * 兜底逻辑：不管用户是点返回、按 ESC、还是路由被别处重置，
   * 只要这个组件卸载，就必须停掉 mpv。
   *
   * 为什么必须有这一层：mpv 是原生子窗口，组件卸载不会让它消失。
   * 漏掉这一步就会出现「已经回到点播页，画面还浮在上面挡住界面」——
   * 而且用户没有任何入口再关掉它（播放页已经卸载了）。
   */
  // ## 卸载清理必须只跑一次（2026-12-24 修「进历史播放后 mpv 自己退出」）
  //
  // 原来这个 effect 依赖 reportProgress，而 reportProgress 依赖 [ctx, liveFromCtx, curEp]。
  // 从历史/继续观看进播放页时，兜底 detail 会异步补全剧集列表 → curEp 变化 →
  // reportProgress 换新身份 → 本 effect 的 cleanup 被**误当成卸载**执行 →
  // 给 mpv 发 stop 并把进程杀掉（实测进页约 2 秒后 mpv 退出，画面回到 00:00）。
  // 现在把 reportProgress 放进 ref，effect 依赖改为 []，只在真正卸载时清理。
  const reportProgressRef = useRef(reportProgress)
  reportProgressRef.current = reportProgress
  useEffect(() => {
    return () => {
      reportProgressRef.current(true)
      // fire-and-forget：卸载时不能 await，失败也无所谓（进程会随 app 退出）
      void playerCommand({ action: 'stop' }).catch(() => {})
    }
  }, [])
  /**
   * 上报画面区矩形。
   * 用 ResizeObserver + window resize 双重驱动：ResizeObserver 覆盖布局变化，
   * resize 覆盖窗口自身尺寸变化（含 DPI 改变时的重排）。
   * 只有矩形真的变了才上报，避免高频 IPC。
   */
  const reportRect = useCallback((force = false) => {
    const el = slotRef.current
    if (!el) return
    // ## mpv 内核 + 面板打开时，把 mpv 窗口缩到不可见
    //
    // mpv 是**原生子窗口**，始终画在 WebView2 之上。任何 HTML 弹层
    // （片头片尾/换源/解析/弹幕面板、选集抽屉）都会被它盖住 ——
    // 用户看到的就是「mpv 播放时面板弹不出来」。
    //
    // 唯一可靠的办法是让 mpv 让位：面板打开期间把它的矩形缩到 1×1
    // 并移到角落，视觉上等于隐藏；面板关闭后再恢复成完整矩形。
    // 用现成的 player_set_rect 通道即可，不需要新的原生接口。
    if (overlayRef.current) {
      const tiny = { x: 0, y: 0, w: 1, h: 1 }
      if (lastRect.current !== 'tiny') {
        lastRect.current = 'tiny'
        void playerSetRect(tiny).catch(() => {
          /* 播放器未启动时忽略 */
        })
      }
      return
    }
    const r = el.getBoundingClientRect()
    if (r.width < 2 || r.height < 2) return
    // devicePixelRatio 换算成物理像素：Win10 上 125%/150% 缩放下必须用物理像素，
    // 否则 mpv 子窗口会比占位区小一圈（这是最典型的"画面没铺满"原因）。
    const dpr = window.devicePixelRatio || 1
    const rect = {
      x: Math.round(r.left * dpr),
      y: Math.round(r.top * dpr),
      w: Math.round(r.width * dpr),
      h: Math.round(r.height * dpr),
    }
    const sig = `${rect.x},${rect.y},${rect.w},${rect.h}`
    // ## force 的含义（拖动窗口时必须用）
    //
    // `getBoundingClientRect()` 是相对**页面**的，拖动主窗口时它完全不变，
    // 于是签名一样、这里直接 return —— mpv 窗口收不到任何更新。
    // 而 mpv 是主窗口的**子窗口**，父窗口一移动，Windows 并不会自动
    // 把子窗口重新摆到正确位置；mpv 自己会重铺成整个客户区，
    // 结果就是「拖一下窗口，上方返回按钮和下方控制条全被盖掉」。
    //
    // 所以窗口移动事件里带 force=true，无条件重发一次同样的坐标，
    // 让 Rust 侧重新 SetWindowPos（顺带重新置顶）。
    if (!force && sig === lastRect.current) return
    lastRect.current = sig
    void playerSetRect(rect).catch(() => {
      /* 播放器未启动时忽略 */
    })
  }, [])

  useEffect(() => {
    reportRect()
    const el = slotRef.current
    if (!el) return
    const ro = new ResizeObserver(() => reportRect())
    ro.observe(el)
    // 包一层：addEventListener 会把 Event 对象当第一个参数传进来，
    // 而 reportRect 的第一个参数是 force 布尔 —— 直接传会变成 truthy，
    // 每次都强制上报（还会放大 IPC）。这里显式忽略事件参数。
    const onResize = () => reportRect()
    window.addEventListener('resize', onResize)
    // 全屏切换后布局会延后一帧才稳定，再补一次
    const t = window.setTimeout(() => reportRect(), 120)
    return () => {
      ro.disconnect()
      window.removeEventListener('resize', onResize)
      window.clearTimeout(t)
    }
    // 依赖 engine：内置 → mpv 切换时占位框才挂载，
    // 不重跑这个 effect 就永远没有 observer，矩形也永远不上报 ——
    // mpv 窗口会落在 Rust 的兜底矩形上（整个客户区），把上下控制条盖死。
  }, [reportRect, engine])

  /**
   * 弹层开关 → 让 mpv 窗口让位 / 恢复。
   *
   * mpv 是原生子窗口，永远在 WebView 之上，所以任何 HTML 弹层
   * （功能面板、选集抽屉）都会被它整块盖住 —— 用户反馈的
   * 「mpv 播放页面会出现面板弹窗无法显示」就是这个原因。
   *
   * 做法：面板打开时把 mpv 矩形缩到 1×1（视觉上等于隐藏），
   * 关闭时重新上报完整矩形还原。全程只用现成的 player_set_rect，
   * 不需要新的原生接口，也不需要暂停播放。
   */
  useEffect(() => {
    const open = panel !== '' || epPanelOpen
    if (overlayRef.current === open) return
    overlayRef.current = open
    // 打开：reportRect 会走「让位」分支缩到 1×1
    // 关闭：reportRect 会重新读取占位框的完整矩形
    reportRect(true)
  }, [panel, epPanelOpen, reportRect])

  // ───────────────────── 片头片尾：读取与记忆 ─────────────────────

  /** 进入页面/换片时读取记忆的片头片尾（按站点+片名存，不按单集） */
  useEffect(() => {
    if (!skipKey) return
    try {
      const raw = localStorage.getItem(skipKey)
      if (raw) {
        const v = JSON.parse(raw) as { intro?: number; outro?: number }
        setIntroSec(Number(v.intro) || 0)
        setOutroSec(Number(v.outro) || 0)
      } else {
        setIntroSec(0)
        setOutroSec(0)
      }
    } catch {
      setIntroSec(0)
      setOutroSec(0)
    }
  }, [skipKey])

  /**
   * 加载订阅声明的解析接口（解析面板 + 自动选路都用它）。
   *
   * 注：这里**不再**读站点的 `playerType`。那条字段原本用来「直接开
   * 外置播放器」，但会把整条解析链跳过（用户明明有能用的解析线路，
   * 却被塞进站内网页）。现在站内网页只作为整条链路最末尾的兜底。
   */
  useEffect(() => {
    void (async () => {
      try {
        const s = await snapshot()
        setParses(s.parses ?? [])
      } catch {
        /* 拿不到就空列表，面板会提示「没有解析接口」 */
      }
    })()
    // ctx.siteKey 变化（换源后重进播放页）要重新取
  }, [ctx?.siteKey])

  /** 保存片头片尾设置 */
  const saveSkip = useCallback(
    (intro: number, outro: number) => {
      if (!skipKey) return
      setIntroSec(intro)
      setOutroSec(outro)
      try {
        localStorage.setItem(skipKey, JSON.stringify({ intro, outro }))
      } catch {
        /* 存储失败不影响播放 */
      }
      toast(
        intro > 0 || outro > 0
          ? `已记住：片头 ${intro}s · 片尾 ${outro}s`
          : '已关闭片头片尾跳过',
        'ok',
      )
    },
    [skipKey, toast],
  )

  /**
   * 把「源站给的地址」解析成**真正可播的流地址**。
   *
   * ## 三条路，按可靠性排序
   *
   * 1. **解析接口**（订阅 `parses[]`）—— 官源必须走这条
   *
   *    官源给的 `https://v.qq.com/x/cover/xxx/yyy.html` 是**网页**。
   *    拼到解析服务后面由它转成 m3u8/mp4，这是 TVBox 生态的标准做法。
   *    源可以用 `jx` 指定用第几个接口，用户也可以在「解析」面板手动挑。
   *
   * 2. **源站 play()** —— 少数源自己会返回直链
   *
   *    注意返回的 `parse` 字段：0=直链，1/2=仍需解析。
   *    只看「有没有 url」就把网页当直链用，是官源播不了的根本原因。
   *
   * 3. **嗅探** —— 自己抓网页找流地址
   *
   *    `resolve_play_url` 从 HTML/JS 里挖 m3u8。对大站多数无效
   *    （需要登录/加密），但对付小站够用，作为最后兜底。
   *
   * @returns 可播地址；全都失败返回 null
   */
  const resolveToStream = useCallback(
    async (
      pageUrl: string,
      opts?: { siteKey?: string; preferredParse?: number; line?: string },
    ): Promise<{
      url: string
      headers: Record<string, string>
      /** 源声明的媒体类型（哔哩会写 video/x-flv，但后缀是 .m4s） */
      contentType?: string
      /** 该地址只是会员片试看片段 */
      preview?: boolean
      /** 试看片的真实可播秒数（修正「时长不对」） */
      realSecs?: number
      how: string
      external?: boolean
    } | null> => {
      const siteKey = opts?.siteKey ?? ctx?.siteKey ?? ''

      // 已经是可播流（不是站内播放页）就不用解析了
      if (/^https?:\/\//i.test(pageUrl) && !isSitePageUrl(pageUrl)) {
        return { url: pageUrl, headers: {}, how: '直链' }
      }

      // ── ① 先用源给的 play() 看它怎么说 ──
      let flag = pageUrl
      let jxHint: number | null = null
      let needParse = true
      /** 源 play() 给出的地址本身不是站内页时，先记下来当兜底候选 */
      let sourceDirect: {
        url: string
        headers: Record<string, string>
        contentType?: string
        preview?: boolean
        realSecs?: number
      } | null = null
      try {
        // `opts.line` 是当前集所属线路名（vod_play_from）：网盘 JAR 源要用它当
        // playerContent 的 flag 才能认出夸克/UC/百度线路；历史续播的 ctx 也带它。
        const urls = await play(siteKey, pageUrl, opts?.line)
        const u = urls.find((x) => x.url && /^https?:/i.test(x.url)) ?? urls[0]
        if (u) {
          flag = u.url
          needParse = u.parse !== 0
          // ## 源自己就给了可播地址 → 直接用，别再问解析接口
          //
          // 判据只有一条：`parse === 0` 且不是站内播放页域名。
          // 不再看扩展名 —— 哔哩给的是 `.m4s`、芒果有时给无扩展名的
          // 带签名地址，按扩展名判会全部漏掉。
          //
          // 这一步是「官源能不能播」的关键：拿到的 bilivideo 直链
          // 必须**带上源一起返回的 Referer/UA**，否则 CDN 直接 403。
          // 头就在 `u.headers` 里，一路透传到播放内核。
          if (!needParse && /^https?:\/\//i.test(u.url) && !isSitePageUrl(u.url)) {
            return {
              url: u.url,
              headers: u.headers ?? {},
              contentType: u.contentType,
              preview: u.preview,
              how: '源直链',
            }
          }
          // 需要解析但地址已经不是站内页（少数源返回相对路径/私有协议）
          // 也先记下，解析接口全挂时还能兜一手
          if (!isSitePageUrl(u.url)) {
            sourceDirect = {
              url: u.url,
              headers: u.headers ?? {},
              contentType: u.contentType,
              preview: u.preview,
            }
          }
          // ## 注意：这里**不要**直接打开站内页
          //
          // 曾经这里是「playerType=2 → 立刻在应用内 WebView 打开站内页」，
          // 结果把整条解析链跳过去了：用户明明有能用的解析线路
          // （能出完整片），却被直接塞进站内网页。
          //
          // 现在的顺序是 winbox 那套：**解析站优先、官方/网页兜底**。
          // 站内页的 WebView 兜底挪到整条链路最末尾（见 ⑥）。
        }
      } catch {
        // play() 失败不致命：还有解析接口和嗅探
      }

      // ── ② 解析接口（官源主路径）──
      //
      // 官源给出的永远是一个**网页地址**（`v.qq.com/x/cover/…/xxx.html`），
      // 必须拿它去问解析站才能换出真正的 m3u8。这里唯一要做对的事
      // 就是「别浪费时间去猜哪个接口能用」—— 见下面全量并发的说明。
      //
      // ## 不能只依赖 `parses` state
      //
      // `parses` 由一个 `useEffect` 异步加载，而那个 effect 声明在
      // 本函数所在组件树的**后面**。首次挂载时 effect 按声明顺序执行，
      // 解析请求先跑、`parses` 还是空数组 —— 于是 candidates 为空，
      // 一个接口都没试，直接判「解析失败」。
      //
      // 表现：进播放页只发了一次源 `play()`，日志里完全没有
      // 「解析接口请求」，然后一直黑屏。
      //
      // 所以这里**自己兜底拉一次快照**：state 有就用 state，空就现取。
      let allParses = parses
      if (allParses.length === 0) {
        try {
          const s = await snapshot()
          allParses = s.parses ?? []
        } catch {
          /* 拉不到就真的没有接口可用，后面的嗅探兜底会接手 */
        }
      }
      const usable = allParses.filter((p) => /^https?:\/\//i.test(p.url || ''))

      // ## `jx` 只能当「优先提示」，不能当「唯一候选」
      //
      // TVBox 的 `jx` 是 **1 起数**的 `parses` 下标。这个订阅的
      // `parses[0]` 是 `{type:3, url:"Web"}` —— 一条内部标识，不是
      // 真接口。我一开始写成「有 jx 就只用 parses[jx-1]」，结果
      // 官源每次播放都只拿 "Web" 去解析，必然失败，随后嗅探也失败，
      // 直接报「无法播放」——而真正能用的两个接口压根没被试到。
      //
      // 所以：手动指定才独占，jx 只负责排到队首。
      const isHint = (i: number) =>
        i >= 0 && i < allParses.length && /^https?:\/\//i.test(allParses[i]?.url || '')

      let candidates: { api: ParseSpec; idx: number }[] = []
      if (isHint(parseIdx)) {
        // 用户手动指定：只信它
        candidates = [{ api: allParses[parseIdx], idx: parseIdx }]
      } else {
        const order = new Map(usable.map((p, i) => [p.url, i]))
        const hintIdx = jxHint !== null && isHint(jxHint - 1) ? jxHint - 1 : -1
        const sorted = [...usable].sort((a, b) => {
          const rank = (p: ParseSpec) => {
            if (allParses.indexOf(p) === hintIdx) return -2
            if (p.url === lastGoodParseRef.current) return -1
            return order.get(p.url)!
          }
          return rank(a) - rank(b)
        })
        candidates = sorted.map((api) => ({ api, idx: allParses.indexOf(api) }))
      }

      // ## 先试上次成功的那个（省请求、也更快）
      //
      // 同一部剧反复看、换集、失败重试都很常见，只要上次那个接口还活着，
      // 单个请求 1 秒内就能出结果，没必要再惊动几十个第三方站。
      if (lastGoodParseRef.current) {
        const hit = candidates.find((c) => c.api.url === lastGoodParseRef.current)
        if (hit) {
          try {
            const r = await resolveByApi(flag, hit.api.url, hit.api.type ?? 0)
            if (r?.url && isPlausibleStream(r.url)) {
              return {
                url: r.url,
                headers: r.headers ?? {},
                how: `解析接口「${hit.api.name || `#${hit.idx + 1}`}」（沿用上次）`,
              }
            }
          } catch {
            /* 上次那个挂了，走全量并发 */
          }
          lastGoodParseRef.current = ''
        }
      }

      /**
       * ## 官源快车道：只问「确定能出 4K」的那几个接口
       *
       * 放在「全量并发」之前，因为芒果的令牌是**秒级**有效的：
       * 43 个接口全量跑完（最慢等 8 秒超时）时，先返回的 4K 地址
       * 令牌早就凉了 —— 这就是「解析成功却黑屏」的真正原因。
       *
       * 实测能出 4K 的就这三个域名，它们 1 秒内就返回：
       *   · api.52xiaobai.cn（小白/尘墨 4K）
       *   · nm.4688888.xyz （牛马 4K）
       *   · 183933.xyz      （夏夜 4K）
       *
       * 谁先给出可播地址就用谁，立刻返回；全失败才走下面的全量并发。
       */
      {
        // 顺序即优先级。实测可用性（2026-12-15）：
//   nm.4688888.xyz   牛马4K —— 稳定给出 4K MPD（3840×1640、含音频）
//   api.52xiaobai.cn 尘墨4K —— 有额度限制，用超后 403，靠冷却自动跳过
//   183933.xyz       夏夜4K —— 有每日 IP 配额，超限后返回
//                 `您的 IP 今日已被禁用` + 一个 pan.baidu.re 假地址
//                 （已被 isPlatformCdn 拦住，不会再误播）
const FAST_HOSTS = ['nm.4688888.xyz', 'api.52xiaobai.cn', '183933.xyz']

// ## 动态失效检测：某个接口连续失效 N 次后暂时跳过
//
// 不是靠冷却时间（冷却是固定的），而是根据实际返回结果动态调整。
// 每个接口维护一个「连续失效计数」，超过阈值就跳过，直到下次手动重置。
const FAST_FAILED_COUNT: Record<string, number> = {}
const FAST_FAILED_THRESHOLD = 3
        const hostOf = (u: string) => {
          try {
            return new URL(u).hostname.toLowerCase()
          } catch {
            return ''
          }
        }
        // 按 FAST_HOSTS 的优先级排序（不是订阅里的顺序）：
        // 能用的先问，被封的靠冷却跳过，避免在坏接口上白等。
        const fastRank = (u: string) => {
          const h = hostOf(u)
          const i = FAST_HOSTS.findIndex((x) => h === x || h.endsWith(`.${x}`))
          return i < 0 ? 999 : i
        }
        const fast = candidates
          .filter((c) => fastRank(c.api.url) < 999)
          .sort((a, b) => fastRank(a.api.url) - fastRank(b.api.url))
        if (fast.length > 0) {
          /**
           * ## 「谁先成功用谁」，不是「全都成功再挑」
           *
           * 早先写成 `Promise.race([Promise.all(...), 超时])`：
           * `Promise.all` 会等**全部**请求结束，所以最慢那个（8 秒超时）
           * 决定了整体耗时 —— `race` 的 3 秒上限形同虚设，
           * 令牌早就过期了。
           *
           * 改成手写竞速：任何一个先给出可用地址就立刻 resolve，
           * 其它请求继续跑但不再等它们。这才是「抢在令牌过期前起播」。
           */
          /**
           * ## 官源快车道：并发问那几个 4K 接口，任一成功即采用
           *
           * ## 为什么用 `Promise.allSettled` 而不是自己写竞速
           *
           * 自己写的 `Promise.race`/超时/待计数版本连踩三次坑：
           *   1. `Promise.all` 会等最慢的（8 秒超时），3 秒上限形同虚设；
           *   2. `pending` 归零就结案 → 快速失败的那两个把慢一步的成功
           *      结果挡在门外（实测牛马4K 1 秒后才回，正好被挡）；
           *   3. 手写 `settled` 标志与 `uiLog` 的异步落盘顺序混在一起，
           *      日志上看不出真实因果，排查极其痛苦。
           *
           * `allSettled` 语义最直白：**等全部结束，然后从成功的里面挑**
           * 最好的一个。三个接口并发，最慢那个（牛马4K）约 1~3 秒返回，
           * 这个等待完全可以接受 —— 而换来的确定性远大于省下的几百毫秒。
           *
           * 令牌是秒级的，但「1~3 秒」仍在有效期内（实测 5 秒内都能取到）。
           */
          // ## 过滤掉持续失效的接口
            const activeFast = fast.filter(({ api }) => {
              const count = FAST_FAILED_COUNT[api.name] || 0
              if (count >= FAST_FAILED_THRESHOLD) {
                void uiLog(`[快车道] ${api.name} 连续失效 ${count} 次，暂时跳过`, 'warn')
                return false
              }
              return true
            })
            const results = await Promise.allSettled(
              activeFast.map(async ({ api, idx }) => {
              if (isCooling(api.url)) {
                return { skip: true as const, api, idx }
              }
              const r = await resolveByApi(flag, api.url, api.type ?? 0)
              return { skip: false as const, api, idx, r }
            }),
          )

          // 从后往前收：`fast` 已按 FAST_HOSTS 优先级排好，先到先得
          let quick: {
            url: string
            headers: Record<string, string>
            api: ParseSpec
            idx: number
          } | null = null
          for (const [i, it] of results.entries()) {
            const { api } = fast[i]
            if (it.status === 'rejected') {
              // 必须用 errText：Tauri 拒绝的是普通对象，String(obj) 只会得到
              // `[object Object]`，把真实原因吞掉（排查时踩过）。
              void uiLog(`[快车道] ${api.name} 异常：${errText(it.reason).slice(0, 80)}`, 'warn')
              markFailed(api.url, String(it.reason))
              // 连续失效计数 +1
              FAST_FAILED_COUNT[api.name] = (FAST_FAILED_COUNT[api.name] || 0) + 1
              continue
            }
            const v = it.value
            if ('skip' in v && v.skip) {
              void uiLog(`[快车道] 跳过（冷却中）${api.name}`)
              continue
            }
            const r = 'r' in v ? v.r : null
            const okPlausible = !!r?.url && isPlausibleStream(r.url)
            const okPlat = !!r?.url && isPlatformCdn(r.url, flag)
            void uiLog(
              `[快车道] ${api.name} url=${(r?.url ?? '-').slice(0, 50)} 格式=${okPlausible} 平台=${okPlat}`,
            )
            if (r?.url && okPlausible && okPlat && !quick) {
              quick = { url: r.url, headers: r.headers ?? {}, api, idx: v.idx }
            } else if (!(r?.url && okPlausible && okPlat)) {
              markFailed(api.url, 'no-stream')
            }
          }

          if (quick) {
            lastGoodParseRef.current = quick.api.url
            void uiLog(
              `[快车道] 命中 ${quick.api.name} → ${quick.url.slice(0, 60)} 头=${Object.keys(quick.headers).length} 平台校验=${isPlatformCdn(quick.url, flag)} flag=${flag.slice(0, 50)}`,
            )
            return {
              url: quick.url,
              headers: quick.headers,
              how: `解析接口「${quick.api.name || '快车道'}」`,
            }
          }
          void uiLog(`[快车道] 未命中（${fast.length} 个候选都没给出可用的平台地址）`, 'warn')
        }
      }

      // ## 全量并发，谁先给出能用的流地址就用谁
      //
      // 这里踩过两次同一个坑，都源于「以为能用的是靠前的那几个」：
      //   第一次按 `type==1` 重排，把能用的沉到第 19/22 位；
      //   第二次「保持快照原顺序 + 只试前 32 个」，而能用的在 46/47 位 ——
      //   **永远轮不到**，用户看到的就是「所有接口都失败」。
      //
      // 实测这个订阅 56 个 HTTP 接口里只有 3 个会返回东西，顺序上毫无
      // 规律（作者的排序衡量的是网页播放体验，不是 API 可用性）。
      // 所以顺序压根不可信，只能**全部并发打一遍**：
      //   · 56 个是 56 个不同域名，每个站只收到 1 个请求，
      //     跟打开一个网页的资源量级一样，不存在「封 IP」
      //   · 失败的多是 4xx/5xx 或域名解析失败，立刻返回
      //   · 最坏情况也就是等满那个 8 秒超时，比逐批试快一个数量级
      //
      // 拿到第一个可用结果后不再立刻返回，而是再等 GRACE_MS：
      // 同一时刻往往有几个站一起返回，其中可能有质量更好的 m3u8。
      const GRACE_MS = 1200
      const pool = candidates

      const picked: { url: string; headers: Record<string, string>; api: ParseSpec; idx: number }[] =
        []
      await new Promise<void>((resolve) => {
        let pending = pool.length
        let graceTimer: number | undefined
        const finish = () => {
          if (graceTimer !== undefined) window.clearTimeout(graceTimer)
          resolve()
        }
        if (pending === 0) return finish()
        for (const { api, idx } of pool) {
          resolveByApi(flag, api.url, api.type ?? 0)
            .then((r) => {
              // 同快车道：只接受目标平台自己 CDN 上的地址，
              // 否则网盘转存的假片会抢在真源前面被选中。
              if (r?.url && isPlausibleStream(r.url) && isPlatformCdn(r.url, flag)) {
                picked.push({ url: r.url, headers: r.headers ?? {}, api, idx })
                if (graceTimer === undefined) {
                  graceTimer = window.setTimeout(finish, GRACE_MS)
                }
              }
            })
            .catch(() => {
              /* 单个接口失败无所谓，这是常态 */
            })
            .finally(() => {
              pending -= 1
              if (pending === 0) finish()
            })
        }
      })

      if (picked.length > 0) {
        // ## 光「拿到地址」不够，还要确认「这个地址真能取到内容」
        //
        // 踩过的坑（芒果、哔哩一直播不出来）：
        // 「尘墨4K」这个接口会**成功返回一个 m3u8**，但那个 m3u8 在
        // 芒果 CDN 上直接 403 —— 解析站给出的链接已失效或被风控。
        // 它是 m3u8，排序时排最前，于是播放器拿到一个必然失败的地址，
        // 表现就是「点了没反应 / 黑屏」。
        //
        // 同一轮里「解析2」「解析3」给的是**真正可播**的 m3u8
        // （实测 HTTP 200 + #EXTM3U）。所以正确做法是：
        // 对候选做一次可达性探测，谁真能取到内容就用谁。
        //
        // 探测有成本，只探前 PROBE_MAX 个；若全都不通，
        // 退回原始排序结果（总比什么都不给好）。
        /**
         * 候选排序：**4K 的 MPD 排最前**，其次 m3u8。
         *
         * 官源订阅里能出 4K 的就是那两个 mpd 接口（尘墨4K/牛马4K），
         * 实测给出 3840×1640、与正片等长的完整流 —— 这是画质最好的结果。
         *
         * 早先这里只把 m3u8 排前面，mpd 沉到后面，而下面只探测前 4 个，
         * 于是 4K 根本没被试到，白白用了低清或被判「全部失败」。
         */
        const rank = (u: string) => {
          if (/\.mpd(\?|#|$)/i.test(u)) return 0 // DASH/4K 优先
          if (/\.m3u8(\?|#|$)/i.test(u)) return 1
          return 2
        }
        /**
         * 排序规则（越靠前越优）：
         *
         * 1. **官方 CDN 域名 + 带请求头** → 最可信
         *    芒果的 `titan.mgtv.com`、哔哩的 `bilivideo.com` 属于这一类。
         *    它们带 Referer 头，是真·原生片源。
         * 2. MPD（4K DASH）
         * 3. m3u8
         * 4. 其它
         *
         * ## 为什么把「官方 CDN」提到最前
         *
         * 实测芒果：`titan.mgtv.com` 那条带 1 个请求头（Referer），是真源；
         * 而排名靠前的 `vip.dytt-tvs.com/…/index.m3u8` **一个头都没有** ——
         * 它是盗版转存站的地址，实测多数已失效（返回 96 字节非法内容）。
         * 早先按「是不是 m3u8」排，反而把这类坏地址排到了真源前面。
         */
        const isOfficialCdn = (u: string) =>
          /(?:^|\.)(?:bilivideo\.com|bilivideo\.cn|hdslb\.com|titan\.mgtv\.com|mgtv\.com|hitv\.com|qq\.com|iqiyi\.com|youku\.com)$/i.test(
            (() => {
              try {
                return new URL(u).hostname
              } catch {
                return ''
              }
            })(),
          )
        const rankOf = (c: { url: string; headers: Record<string, string> }) => {
          const hasHdr = Object.keys(c.headers ?? {}).length > 0
          if (isOfficialCdn(c.url) && hasHdr) return 0
          if (/\.mpd(\?|#|$)/i.test(c.url)) return 1
          if (/\.m3u8(\?|#|$)/i.test(c.url)) return 2
          return 3
        }
        picked.sort((a, b) => rankOf(a) - rankOf(b) || rank(a.url) - rank(b.url))

        // 探测名额给到 6：要覆盖住两个 4K + 几个 m3u8 兜底
        // ## 择优策略：先信排序，探测只用来「排掉坏掉的」
        //
        // 排序已经把「官方 CDN + 带请求头」排到最前（那是最可信的真源），
        // 所以**第一个候选直接可用**，不必等探测。
        //
        // 只有排第一的探测失败时才往下找 —— 探测本身是尽力而为：
        // 浏览器 fetch 跨域地址会受 CORS 限制，失败**不代表**地址不可播
        // （播放时走本地流代理，没有 CORS 问题）。所以探测只能用来
        // 「淘汰明显坏的」，不能用来否决。
        /**
         * ## 逐个试，直到有一个「探测能取到内容」
         *
         * 为什么不能直接信 `picked[0]`：解析站经常给出**已失效的缓存地址**
         * （实测芒果 `titan.mgtv.com/...67393FFC...` 永远是同一个旧链接，
         * 早就 403）。排序只保证「形式上最可信」，不代表还活着。
         *
         * 但也**不能**把探测失败当成不可播一票否决（CORS 会让浏览器
         * fetch 跨域失败）。所以策略是：
         *
         * 1. 从前往后逐个探，**第一个探测通过的直接用**；
         * 2. 如果连 `picked[0]` 都没通过，仍然返回它（直连/代理可能能播）；
         * 3. 但只要**后面有一个通过了**，就用那个 —— 明显更靠谱。
         *
         * 最多探 4 个、每个 4 秒上限，最坏 16 秒；实测多数第一个就过。
         */
        let best = picked[0]
        let alive = false
        /**
         * ## 令牌类 CDN 必须「解析完立刻起播」
         *
         * 实测芒果：`pcvideo*.titan.mgtv.com/…m3u8` 是**秒级令牌** ——
         * 解析出来立刻取能拿到 273 个分片 / 45.3 分钟完整 4K 清单，
         * 但只要多花几秒（探测、重试），同一地址就 403。
         *
         * 所以对这类域名**不做探测**，直接返回第一候选立刻起播。
         * 探测的代价（每个 4 秒）足以让令牌过期，反而把能播的搞成不能播。
         *
         * 哔哩/其它源没有这个问题（签名有效期长），仍走探测择优。
         */
        const isTokenCdn = /(?:^|\.)(?:titan\.mgtv\.com|hitv\.com|mgtv\.com)$/i.test(
          (() => {
            try {
              return new URL(picked[0].url).hostname.toLowerCase()
            } catch {
              return ''
            }
          })(),
        )
        if (!isTokenCdn) {
          for (const c of picked.slice(0, 4)) {
            if (await probeStream(c.url, c.headers)) {
              best = c
              alive = true
              break
            }
          }
        } else {
          // 令牌类：认为第一名可用，立刻返回（不再耗时探测）
          alive = true
        }
        /**
         * ## 探测全失败 → 重解析一轮
         *
         * 实测芒果：解析站对同一集返回的 `titan.mgtv.com/...` 地址
         * 是**带时效令牌**的缓存链接，几分钟后就 403。而解析站自己
         * 时不时会刷新出新的令牌 —— 同一集前后两次解析，地址可能
         * 一个失效一个可用。
         *
         * 所以探测全挂时再问一遍解析站（只重试一次，避免拖慢）：
         * 第二次往往能拿到新鲜令牌。仍失败就返回第一名硬试。
         */
        if (!alive) {
          const retry: { url: string; headers: Record<string, string>; api: ParseSpec; idx: number }[] = []
          await Promise.all(
            candidates.slice(0, 3).map(async ({ api, idx }) => {
              try {
                const r = await resolveByApi(flag, api.url, api.type ?? 0)
                if (r?.url && isPlausibleStream(r.url)) {
                  retry.push({ url: r.url, headers: r.headers ?? {}, api, idx })
                }
              } catch {
                /* 单个失败无所谓 */
              }
            }),
          )
          for (const c of retry.slice(0, 3)) {
            if (await probeStream(c.url, c.headers)) {
              best = c
              alive = true
              break
            }
          }
          if (retry.length > 0 && !alive) best = retry[0]
        }
        /*
         * 全都不通 → 别硬播坏地址，交给后面的兜底。
         *
         * 实测芒果：解析站返回的 `vip.dytt-tvs.com/…m3u8` 是盗版转存站
         * 的地址，探测**从来都失败**（内容只有 96 字节，不是合法 m3u8）。
         * 早先这里直接 return 它，播放器拿到的必然是个坏链接 ——
         * 表现是黑屏，而且把后面的兜底**挡死了**
         * （`resolveToStream` 已经返回非空，走不到官方接口/WebView）。
         *
         * 现在：探不通且不是官方 CDN 就不返回，让链路继续走到
         * 「官方接口 → 应用内 WebView」。那两条至少能出画面。
         */
        if (!alive) {
          const host = (() => {
            try {
              return new URL(best.url).hostname.toLowerCase()
            } catch {
              return ''
            }
          })()
          /*
           * 只有**哔哩**的 CDN 值得「探测失败也带回去硬试」。
           *
           * 原因：哔哩的 CDN 地址是「短时效签名」，但签名在几十分钟内
           * 有效，且浏览器 fetch 探测常因 CORS 假失败 —— 实际用本地
           * 流代理补 Referer 就能播（已验证）。
           *
           * 芒果（`titan.mgtv.com`）不一样：它的令牌是**一次性**的，
           * 探测失败 = 真失效，硬试必然黑屏。这种情况必须让链路继续
           * 往下走（官方接口 → 应用内 WebView），而不是死磕一个坏地址。
           */
          const biliCdn = /(?:^|\.)(?:bilivideo\.com|bilivideo\.cn|hdslb\.com)$/.test(host)
          if (!biliCdn) return null
        }
        lastGoodParseRef.current = best.api.url
        return {
          url: best.url,
          headers: best.headers,
          how: `解析接口「${best.api.name || `#${best.idx + 1}`}」`,
        }
      }

      // ── ③ 官方接口（哔哩专用，给的是**新鲜**直链）
      //
      // ## 为什么它必须排在嗅探之前
      //
      // 实测哔哩：嗅探能从播放页抠出 `upos-*.bilivideo.com/upgcxcode/...`
      // 这样的地址，看着像直链，但**签名经常已经过期** —— 直接 GET 返回
      // 403（流代理转发也是 403）。
      //
      // 而官方接口 `api.bilibili.com/pgc/player/web/playurl` 每次调用
      // 都会返回**当场签发**的地址，实测 200 / 3.1MB 稳定可播。
      //
      // 所以对哔哩，「官方」不是最后兜底，而是**仅次解析接口的优选**：
      // 解析站能出 4K 就用解析站（画质最好），出不来立刻走官方拿新鲜地址，
      // 别在过期的嗅探结果上耗时间（用户看到的就是黑屏不动）。
      //
      // 官方在未登录时只给试看片段，这种情况**不用**（保持 None），
      // 继续往下走嗅探/WebView，让用户还能看到完整的第三方线路。
      if (isSitePageUrl(flag)) {
        try {
          const o = await officialStream(flag)
          if (o?.url && !o.preview) {
            void uiLog(`[官方] 完整正片 ${o.url.slice(0, 60)}`)
            return {
              url: o.url,
              headers: o.headers ?? {},
              how: '官方接口',
            }
          }
          if (o?.preview) {
            void uiLog('[官方] 只有试看片段，继续找第三方线路', 'warn')
          }
        } catch (e) {
          void uiLog(`[官方] 取流失败：${errText(e).slice(0, 50)}`, 'warn')
        }
      }

      // ── ③ 嗅探兜底 ──
      //
      // ## 嗅探结果必须过两道校验
      //
      // 实测哔哩：嗅探会从播放页里挖出 `upos-*.bilivideo.com/upgcxcode/
      // 64/94/40131889464/40131889464_….m4s` —— 这是 **DASH 分片**，
      // 单独喂给播放器必然打不开（它缺 init segment / 缺音频轨）。
      //
      // 早先这里只看「有没有 url」，于是拿这个分片地址去播，
      // 表现是进度条永远 00:00、画面全黑、也没有任何错误提示 ——
      // 比「解析失败」更让人摸不着头脑。
      //
      // 现在：嗅探结果也必须通过 `isPlausibleStream` + `isPlatformCdn`，
      // 且**排除分片级地址**（`_数字.m4s` / `seg` / `frag` 这类）。
      try {
        const r = await resolvePlayUrl(flag, {})
        if (
          r?.url &&
          isPlausibleStream(r.url) &&
          isPlatformCdn(r.url, flag) &&
          !/_(?:\d+)\.m4s|(?:^|\/)seg-|(?:^|\/)frag-/i.test(r.url)
        ) {
          return { url: r.url, headers: r.headers ?? {}, how: `嗅探(${r.strategy})` }
        }
        void uiLog(`[嗅探] 结果不可用，跳过：${(r?.url ?? '(空)').slice(0, 60)}`, 'warn')
      } catch {
        /* 兜底也失败，交给调用方报错 */
      }

      // ── ④ 最后兜底：源 play() 给的地址（即便它标了需要解析）
      //
      // ## 为什么值得试
      //
      // `parse != 0` 只代表「源认为需要额外处理」，不代表地址本身不能用。
      // 实测有源把可播的带签名地址标成 `parse: 1`；而解析接口那一轮
      // 全军覆没的情况下，把它直接丢给播放内核反而能出画面
      // （内核拿到 403 就报错，代价只是几百毫秒）。
      //
      // 放在最后而不是前面：解析接口偶尔能给出更好的源（无水印、更高码率），
      // 有就用好的，没有才退回自己。
      if (sourceDirect && !isSitePageUrl(sourceDirect.url)) {
        /**
         * ## 这里也要过格式/平台校验
         *
         * 踩过的坑：源 `play()` 偶尔返回一个「看着像流」的地址
         * （实测有源给 `vip.dytt-tvs.com/...m3u8` 这类盗版转存站），
         * 它 `.m3u8` 结尾、能通过 `isPlausibleStream`，于是被原样返回。
         * 播放器打开后既不是目标影片也放不出来，**而且把后面的
         * 官方接口 / 应用内 WebView 两条真正的兜底全挡掉了**。
         *
         * 现在：跟解析接口一样的门槛 —— 必须是目标平台自己的 CDN
         * （或 MPD 清单）。不满足就往下走，让 ⑤/⑥ 接手。
         */
        const okFormat = isPlausibleStream(sourceDirect.url)
        const okPlatform = isPlatformCdn(sourceDirect.url, flag)
        if (okFormat && okPlatform) {
          return {
            url: sourceDirect.url,
            headers: sourceDirect.headers,
            contentType: sourceDirect.contentType,
            preview: sourceDirect.preview,
            how: '源地址兜底',
          }
        }
        void uiLog(
          `[源直链] 不可用，跳过：${sourceDirect.url.slice(0, 60)}（格式=${okFormat} 平台=${okPlatform}）`,
          'warn',
        )
      }

      // ── ⑤ 官方接口（解析站 + 嗅探全挂时的最后一条路）
      //
      // ## 为什么放在最后
      //
      // 这是 winbox 的默认策略：**解析站优先、官方兜底**。
      //
      // 原因很实际：第三方解析站给的往往是**完整片**（甚至 4K），
      // 而 B 站官方接口对未登录用户只给试看片段（约 1 分钟）。
      // 所以只要能解析成功，绝不该用官方结果去顶替 —— 那等于
      // 把「能看完整」的路堵死。
      //
      // 但解析站对哔哩的可播率确实很低（实测 8 个常用接口全无返回），
      // 全部失败时至少给用户一个能播的试看片段 + 明确提示，
      // 比黑屏或跳浏览器好得多。
      if (isSitePageUrl(flag)) {
        try {
          const o = await officialStream(flag)
          if (o?.url) {
            return {
              url: o.url,
              headers: o.headers ?? {},
              preview: Boolean(o.preview),
              realSecs: o.realSecs,
              how: o.preview ? '官方接口（试看）' : '官方接口',
            }
          }
        } catch {
          /* 官方也拿不到（芒果等）→ 交给调用方报错 */
        }
      }

      // ── ⑤-b 官方试看片段：保证「至少能动」
      //
      // ## 为什么这条要放在 WebView 之前
      //
      // 前面 ⑤ 用的是 `officialStream`，但后端在 `play` 阶段只在
      // 「拿到完整正片」时才采用官方结果 —— 只拿到试看片段时它会
      // 保留站内页交给解析站。所以走到这里，官方**可能**还能给出
      // 一段试看片。
      //
      // 解析站全挂时会话（实测四个 4K 接口同时被限流），用户面对的是
      // 一块黑屏。哪怕只有 1 分钟试看片，也是「点开能动、能看到画面」，
      // 配合界面上的「试看片段」提示，用户能明白发生了什么。
      //
      // 这比直接抛去站内网页轻得多：视频留在应用内、控制条是我们自己的。
      try {
        const o = await officialStream(flag)
        if (o?.url) {
          void uiLog(`[兜底] 官方试看片段 preview=${o.preview} realSecs=${o.realSecs ?? '?'}`)
          return {
            url: o.url,
            headers: o.headers ?? {},
            preview: Boolean(o.preview),
            realSecs: o.realSecs,
            how: o.preview ? '官方接口（试看片段）' : '官方接口',
          }
        }
      } catch {
        /* 拿不到就继续走 WebView */
      }

      // ── ⑥ 最后的兜底：应用内 WebView 打开站内页
      //
      // 走到这里说明：源没有直链、56 个解析接口全挂、嗅探失败、
      // 官方接口也拿不到（芒果要 tk2 签名，纯 HTTP 算不出来）。
      //
      // 这时给用户一个**应用内**的站内播放页 —— 画面仍留在暮光里，
      // 不是拉起系统浏览器。芒果的签名由它自己的播放器在 WebView 里
      // 完成，这是绕开签名限制的可行做法。
      //
      // 放在最末尾的原因：站内网页的交互和控制条都由对方决定，
      // 体验不如我们用直链播。只要有一条直链能走，就不该用这一条。
      // ── ⑥ 网页兜底（默认关闭）
      //
      // ## 为什么默认不走这条路
      //
      // 用户明确要求「必须内置和 mpv 内嵌播放」。而走站内网页时：
      //   · 画面在 WebView 里，mpv 内核用不上；
      //   · 进度条/上下集/选集/倍速全由对方页面决定，我们的控制条失效；
      //   · 直接观感就是「跳到外面去了」。
      //
      // 所以只有用户在设置里显式打开「网页兜底」时才走这里。
      // 否则如实报错（平台 + 原因），让用户换线路/换源，
      // 而不是用网页冒充「能播」。
      if (isSitePageUrl(flag)) {
        if (!getWebFallbackAllowed()) {
          void uiLog(
            '[兜底] 未开启网页兜底，不使用站内网页播放（换源或换解析线路）',
            'warn',
          )
          return null
        }
        try {
          void uiLog(`[兜底] 尝试应用内 WebView：${flag.slice(0, 60)}`)
          await openInWebview(flag, ctx?.vodName ?? '')
          void uiLog('[兜底] 应用内 WebView 已打开')
          return {
            url: flag,
            headers: {},
            how: '应用内播放页（兜底）',
            external: true,
          }
        } catch (e) {
          // 必须记下真实原因：这条 catch 以前是静默的，结果「为什么弹到
          // 系统浏览器」完全无从判断 —— 只能看到外部浏览器起来了。
          void uiLog(`[兜底] 应用内 WebView 失败：${errText(e)}`, 'error')
          /* 内嵌窗口都建不起来，最后一试系统浏览器 */
          try {
            void uiLog('[兜底] 退回系统浏览器')
            await openExternal(flag)
            return {
              url: flag,
              headers: {},
              how: '系统浏览器（兜底）',
              external: true,
            }
          } catch (e2) {
            void uiLog(`[兜底] 系统浏览器也失败：${errText(e2)}`, 'error')
          }
        }
      }

      return null
    },
    [ctx?.siteKey, parses, parseIdx],
  )

  // 让上面的首次进页面 effect 也能用到最新实现
  //
  // ## 必须在 render 阶段赋值，不能用 useEffect
  //
  // 那个解析 effect 声明在文件**前面**（第 ~555 行），而 React 严格按
  // 声明顺序执行 effect。原来这里是 `useEffect(() => { ref.current = fn })`，
  // 于是首次挂载时执行顺序变成：
  //   1. 解析 effect 先跑 → `ref.current` 还是初始占位 `async () => null`
  //   2. 才轮到本 effect 把真正的实现塞进去
  // 结果解析链路一次都没跑，直接返回 null，用户看到「这一集解析失败」。
  // 此前 `needResolve` 对官源恒为 false（被 isDirectUrl 误判），
  // 这条死路从没被走到，所以一直没暴露；修正直链判断后就必然撞上。
  //
  // 在 render 里直接赋值：render 一定早于任何 effect，能保证消费方
  // 拿到的是真实现。ref 是可变对象，这样写不影响渲染结果。
  resolveToStreamRef.current = resolveToStream

  /**
   * 换集 / 换源：把上一集遗留的全部播放状态清零（2026-12-24 修「切换下一集时长不动」）。
   *
   * 旧代码只清了 pendingResumeRef / resumeApplyRef，漏了：
   *   · mpvResumeRef：上一集的续播目标会带给下一集（实测新一集被 seek 到 1260s）；
   *   · resumeBuiltinRef / resumeAfterSwitchRef：切内核的接续位置误作用到新集；
   *   · pendingSeek / dragging / 快速 seek 定时器：上一集拖动中的滑块值会盖住新集进度条；
   *   · state / veState：旧集的 durationMs / positionMs 继续显示在控制条上。
   * 这里一并归零，显示立刻回到新集的 00:00 / 00:00，等引擎回报新时长。
   */
  const resetPlaybackForNewMedia = useCallback(() => {
    pendingResumeRef.current = 0
    resumeApplyRef.current = 0
    mpvResumeRef.current = 0
    mpvResumeTriedRef.current = 0
    resumeBuiltinRef.current = 0
    resumeAfterSwitchRef.current = 0
    // 换集 / 换源后允许新一轮「内置失败 → 自动切 mpv」的尝试：
    // 上一集的回退记录不能带到新的一集，否则新一集内置同样解码失败时
    // 会被误判成「已经试过回退」而只弹错误、不切 mpv。
    fallbackTriedRef.current = false
    // mpv 内核：上一集的「自动跳集」记录也归零，保证下一集播完能继续往后连播
    // （原来只清 endedRef，eofJumpedRef 残留会在 8 秒内压掉新一集的推进）。
    eofJumpedRef.current = false
    eofJumpedAtRef.current = 0
    userSeekSeqRef.current += 1
    if (seekTimerRef.current !== null) {
      window.clearTimeout(seekTimerRef.current)
      seekTimerRef.current = null
    }
    seekPendingRef.current = null
    draggingRef.current = null
    setDragging(null)
    setPendingSeek(null)
    seekKeyHoldRef.current = false
    seekKeyTargetRef.current = null
    setState((prev) =>
      prev ? { ...prev, positionMs: 0, durationMs: 0, videoWidth: 0, videoHeight: 0 } : prev,
    )
    setVeState((prev) => ({
      ...prev,
      positionMs: 0,
      durationMs: 0,
      paused: false,
      width: 0,
      height: 0,
    }))
  }, [])

  /** 换集时清掉上一条流特有的解析产物，避免串到新集（试看标记/请求头/类型） */
  const freshMediaProps = useCallback(() => {
    setStreamHeaders({})
    setStreamContentType('')
    setStreamPreview(false)
    setStreamRealSecs(undefined)
  }, [])

  /**
   * 直播换台：解析新频道地址 → 复用当前内核接着播。
   *
   * 只在直播播放上下文可用（liveFromCtx）；点播页面不会渲染换台入口，
   * 也不会走到这里。换台前清空旧流的时长/续播/拖动状态，新地址交给
   * 现有内置 / mpv 播放链路（playUrl 变化会自动重挂解码通道或重启 mpv）。
   */
  const switchLiveChannel = useCallback(
    async (ch: LiveChannel) => {
      if (!liveFromCtx || !ch) return
      if (ch.id === liveChannelId && playUrl) {
        setPanel('')
        return
      }
      const seq = liveSwitchSeqRef.current + 1
      liveSwitchSeqRef.current = seq
      setLiveSwitching(true)
      try {
        const urls = await liveResolve(ch.id)
        if (liveSwitchSeqRef.current !== seq) return
        if (urls.length === 0) throw new Error('该频道没有可用线路')
        const url = urls[0]
        void uiLog(
          `[直播换台] ${liveTitle || ctx?.liveTitle || '直播'} → ${ch.name} url=${url.slice(0, 80)}`,
        )
        // 新频道是全新媒体：清掉上一台的续播目标、旧时长、旧 headers 与回退记录
        resetPlaybackForNewMedia()
        freshMediaProps()
        setLiveChannelId(ch.id)
        setLiveTitle(ch.name)
        setPlayUrl(url)
        rememberLiveChannelId(ch.id)
        setPanel('')
        toast(`已换到「${ch.name}」`, 'info')
      } catch (e) {
        if (liveSwitchSeqRef.current === seq) {
          toast(`频道「${ch.name}」打不开：${errText(e)}`, 'error')
        }
      } finally {
        if (liveSwitchSeqRef.current === seq) setLiveSwitching(false)
      }
    },
    [
      liveFromCtx,
      liveChannelId,
      playUrl,
      liveTitle,
      ctx?.liveTitle,
      resetPlaybackForNewMedia,
      freshMediaProps,
      toast,
    ],
  )

  /**
   * 切到第 idx 集。
   *
   * ## `episodes[].url` 是源站标识，必须先解析
   *
   * 详情页把「当前线路的原始剧集列表」带进来，那是给人看的入参
   * （懂片的 `av_UqNwvXK…`），**不是播放地址**。
   * 原来直接 `setPlayUrl(ep.url)`，内置内核收到一串非 URL
   * 只会报「无法解码」—— 表现为「点下一集就播不了」。
   *
   * 现在先 `play()` 换直链再交给播放器。
   */
  const gotoEpisode = useCallback(
    (idx: number) => {
      if (idx < 0 || idx >= episodes.length) return
      const ep = episodes[idx]
      if (!ep) return
      // 重置「已跳过」标记：新的一集要重新判断片头片尾
      introDoneRef.current = false
      outroDoneRef.current = false
      // 必须一起重置「已触发播完」：否则第一集播完跳过来之后，
      // 这个标记还是 true，后面每一集播完都不会再自动下一集 ——
      // 表现为「只有第一次能连播，之后都不动了」。
      endedRef.current = false
      // 换集从头播：续播/拖动/旧时长残留全部由 resetPlaybackForNewMedia() 清掉
      resetPlaybackForNewMedia()
      setEpIdx(idx)
      setEpPanelOpen(false)
      // 已经是可播流（不是站内播放页）就不用再解析。
      // 判据与 isDirectUrl 保持一致：只看域名是不是官源站内页，
      // 不再用扩展名白名单（哔哩的 `.m4s` 会漏）。
      // ## 本地文件必须先判（本地文件夹连播）
      //
      // 本地地址是 `file://` / `http://asset.localhost/…`，
      // 前者不匹配 `^https?://`，后者会被当成"某个 http 地址"去问解析接口 ——
      // 两条路都会失败，表现为「连播到下一个视频就播不了」。
      if (isLocalMediaUrl(ep.url)) {
        // 换集是全新内容：清掉上一条流的 headers/预览标记等，避免串到新集
        freshMediaProps()
        setPlayUrl(ep.url)
        toast(`已切到「${ep.name}」`, 'info')
        return
      }
      if (/^https?:\/\//i.test(ep.url) && !isSitePageUrl(ep.url)) {
        freshMediaProps()
        setPlayUrl(ep.url)
        toast(`已切到「${ep.name}」`, 'info')
        return
      }
      setResolving(true)
      void (async () => {
        try {
          const r = await resolveToStream(ep.url, {
            siteKey: ctx?.siteKey,
            line: ep.source,
          })
          if (!r) {
            toast(`「${ep.name}」解析失败，试试「解析」面板换个接口`, 'error')
            return
          }
          // 同首次解析：external 表示已在浏览器打开，别再往内核里塞网页地址
          if (r.external) {
            toast(`「${ep.name}」站内播放页已在「${r.how}」打开`, 'info')
            return
          }
          setPlayUrl(r.url)
          // 把解析用的请求头存下来：部分流要 Referer/UA 才给播
          setStreamHeaders(r.headers)
          setStreamContentType(r.contentType ?? '')
          setStreamPreview(Boolean(r.preview))
          setStreamRealSecs(r.realSecs)
          // 换集拿到地址了：记下「哪一集 / 用什么方式 / 地址开头」。
          // 排查「连播跳到下一集但不出画面」时，这条日志能立刻区分
          // 「没拿到地址」和「拿到了但播放器没起播」。
          void uiLog(
            `[换集] ep=${idx} 地址=${r.url.slice(0, 70)} how=${r.how} 头=${Object.keys(r.headers ?? {}).length}`,
          )
          toast(`已切到「${ep.name}」（${r.how}）`, 'info')
        } catch (e) {
          toast(errText(e), 'error')
        } finally {
          setResolving(false)
        }
      })()
    },
    [episodes, toast, ctx?.siteKey],
  )

  /**
   * 打开手动换源面板：用当前片名去其他站点找同名资源。
   *
   * 换源的价值在于：某一集在 A 站点解析失败（源站挂了/地址过期），
   * 但同样的片子 B 站点有 —— 不用退出播放页重新搜一遍。
   */
  const openSwitchPanel = useCallback(async () => {
    setPanel('switch')
    setSwitchBusy(true)
    setSwitchCands([])
    try {
      const cands = await switchCandidates(
        ctx?.vodName || '',
        curEp?.name ?? ctx?.episodeName ?? '',
        ctx?.siteKey ?? '',
      )
      setSwitchCands(cands)
      if (cands.length === 0) toast('没有找到其他可用的片源', 'info')
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setSwitchBusy(false)
    }
  }, [ctx?.vodName, ctx?.siteKey, ctx?.episodeName, curEp?.name, toast])

  /**
   * 切换到另一个站点播放同一集。
   *
   * `SwitchCandidate` 只带「哪个站点的哪一集」，**不含播放地址** ——
   * 地址必须现场解析：detail 取剧集 url → play 取真实流地址。
   * 这两步都不能省，否则拿不到可播的地址。
   */
  const applySwitch = useCallback(
    (cand: import('../lib/ipc').SwitchCandidate) => {
      void (async () => {
        setSwitchBusy(true)
        try {
          const d = await detail(cand.siteKey, cand.vodId)
          const eps = d?.episodes ?? []
          if (eps.length === 0) {
            toast('这个片源没有可播剧集', 'error')
            return
          }
          // 优先找同名集，找不到就用第一集
          const ep = eps.find((e) => e.name === cand.episodeName) ?? eps[0]
          const urls = await play(cand.siteKey, ep.url, ep.source)
          const u = urls.find((x) => x.url)
          if (!u) {
            toast('这个片源拿不到播放地址', 'error')
            return
          }
          introDoneRef.current = false
          outroDoneRef.current = false
          // 换源等于换一集新内容，必须清掉「已播完」标记，
          // 否则换源后这一集播完不会自动继续。
          endedRef.current = false
          // 换源视为全新内容：清掉续播目标 / 拖动残留 / 旧时长，从头播
          resetPlaybackForNewMedia()
          freshMediaProps()
          setStreamHeaders(u.headers ?? {})
          setStreamContentType(u.contentType ?? '')
          setStreamPreview(Boolean(u.preview))
          setStreamRealSecs(u.realSecs)
          setPlayUrl(u.url)
          setPanel('')
          toast(`已切换到「${cand.siteName}」`, 'ok')
        } catch (e) {
          toast(errText(e), 'error')
        } finally {
          setSwitchBusy(false)
        }
      })()
    },
    [toast, resetPlaybackForNewMedia, freshMediaProps],
  )

  /** 下一集（片尾自动连播也调它） */
  const nextEp = useCallback(() => {
    // ## 下标兜底：没有 `epIdx` 也要能连播
    //
    // 从「继续观看」/历史进来时 `ctx.episodeIndex` 可能不存在，
    // `epIdx` 停在 -1，直到兜底 detail 请求回来才被设上。如果用户
    // 恰好在 detail 回来之前播完（短片、试看片），`epIdx + 1` 越界，
    // 连播就静默失败了 —— 用户看到的就是「这一集播完不动」。
    //
    // 所以 -1 时按 0 处理：至少能进第一集，而不是什么都不做。
    const from = epIdx < 0 ? -1 : epIdx
    void uiLog(`[连播] nextEp: from=${from} total=${episodes.length}`)
    if (from + 1 >= episodes.length) {
      // 已经是最后一集（或剧集还没加载出来）：给个明确提示，
      // 不要让用户对着静止画面猜发生了什么。
      if (episodes.length > 0) toast('已是最后一集', 'info')
      return
    }
    gotoEpisode(from + 1)
  }, [epIdx, episodes.length, gotoEpisode, toast])

  // 让上面的播完回调（声明在此之前的 `handleVeEnded`）拿到最新实现
  nextEpRef.current = nextEp

  /** 上一集 */
  const prevEp = useCallback(() => {
    if (epIdx <= 0) return
    gotoEpisode(epIdx - 1)
  }, [epIdx, gotoEpisode])

  /**
   * 重播：从头再放一遍当前这一集。
   *
   * 和「上一集」不同 —— 这里**不换集**，只是把进度拉回 0 并继续播放。
   * 两个内核分开处理：
   * - 内置：直接操作 <video> 句柄（seek + play）
   * - mpv：走命令通道（seek 0 → resume）
   *
   * 顺带清掉「片头已跳过」标记：重播时片头应该重新参与跳过判断，
   * 否则第二次看会直接跳过开头（用户会以为播放起点错了）。
   */
  const replay = useCallback(() => {
    introDoneRef.current = false
    // 重播要能再次自动连播：不清这个标记的话，重播这一集播完
    // 不会跳下一集（标记还停在「已播完」）。
    endedRef.current = false
    userSeekSeqRef.current += 1
    pendingSeekMetaRef.current = null
    setPendingSeek(null)
    if (engine === 'builtin') {
      const h = veRef.current
      if (!h) return
      h.seek(0)
      h.play()
      return
    }
    // mpv：直接用命令通道，避免依赖 `cmd`（它定义在更后面）。
    // seek 到 0 再 resume —— 只 seek 不够，暂停态下会停在第一帧不动。
    void playerCommand({ action: 'seek', value: 0 }).catch(() => {})
    void playerCommand({ action: 'resume' }).catch(() => {})
  }, [engine])

  /**
   * 监听窗口**移动**，重新上报 mpv 矩形。
   *
   * ## 为什么单靠 resize 不够
   *
   * 前端原本只监听 `window.resize` 和 ResizeObserver，
   * 但拖动窗口只改变**屏幕位置**、不改变尺寸，两个监听都不触发。
   * mpv 子窗口停在旧坐标上，画面和 WebView 错位，
   * 表现为「拖一下窗口，上面的标签和下面的控制条就没了」。
   *
   * 后端在 `WindowEvent::Moved | Resized` 时 emit `window:geometry`，
   * 这里收到就重报。用 rAF 合并：拖动时 Windows 会连续发 WM_MOVE，
   * 不合并会把 IPC 打爆。
   */
  useEffect(() => {
    let queued = false
    const schedule = () => {
      if (queued) return
      queued = true
      requestAnimationFrame(() => {
        queued = false
        // force：拖动窗口时页面内坐标不变，必须强推一次，
        // 否则 mpv 子窗口会停在旧位置/被重铺成整窗盖住控制条。
        reportRect(true)
      })
    }
    return onWindowGeometry(schedule)
  }, [reportRect])

  /**
   * 全屏切换后重报矩形。
   *
   * ResizeObserver 只在**尺寸**变化时触发，但全屏改变的是 slot 的
   * 位置（inset 从 96/128px 变成 0）—— 尺寸也变了，按理 RO 会抓到；
   * 不过 React 提交 DOM 到浏览器完成布局之间有一帧间隙，
   * 这里用双 rAF 确保布局稳定后再上报，覆盖 RO 时序不确定的情况。
   *
   * 不重报的话，mpv 窗口还停在旧矩形：全屏后画面仍是中间那块小黑框。
   */
  useEffect(() => {
    lastRect.current = ''
    const raf1 = requestAnimationFrame(() => {
      const raf2 = requestAnimationFrame(() => reportRect())
      // 无法取消第二个 rAF（已在本帧排队），用 ref 标记避免重复上报
      void raf2
    })
    return () => cancelAnimationFrame(raf1)
  }, [fullscreen, reportRect])

  // 控制条自动隐藏：只在播放中隐藏，暂停时保持显示
  /**
   * 控制条自动隐藏。
   *
   * `poke()` 刷新「最后交互时间」，由下面的轮询统一判断是否该隐藏。
   */
  /**
   * 「纯净模式」：手动锁定隐藏控制条，鼠标怎么动都不唤出。
   *
   * ## 为什么需要它
   *
   * 控制条自动隐藏只靠「3 秒无操作」。但**截图时用户必须动鼠标**
   * 去点截图工具（QQ/微信的截图快捷键也可能伴随光标移动），
   * 那一刻就被判定成交互 → 控制条冒出来 → 截到的是带控制条的图，
   * 而不是铺满的干净画面。
   *
   * 开启纯净模式后，鼠标移动不再唤出控制条，画面保持铺满，
   * 截图拿到的是纯片源画面。
   *
   * ## 怎么退出
   *
   * 按 `H` 键、或双击画面。退出后恢复正常行为。
   * （用「双击」而不是「单击」：单击已经绑定为暂停/播放，
   *  截图工具也可能占用左键。）
   */
  const [cleanMode, setCleanMode] = useState(false)
  const cleanRef = useRef(false)
  /** 上一轮轮询时鼠标左/右键是否按着（用于检测「按下」上升沿） */
  const btnDownRef = useRef(false)
  useEffect(() => {
    cleanRef.current = cleanMode
  }, [cleanMode])

  const poke = useCallback(() => {
    // 纯净模式下鼠标移动不唤出控制条（用户正在截图，别毁掉那张图）
    if (cleanRef.current) return
    lastActive.current = Date.now()
    setUiVisible(true)
  }, [])

  /**
   * 光标轮询 —— 让控制条在 mpv 盖住画面时也能正常隐藏/唤回。
   *
   * ## 为什么必须轮询
   *
   * mpv 是原生子窗口，盖在 WebView2 之上。鼠标落在画面区域内时，
   * 事件被 mpv 窗口接收，WebView 的 `mousemove` **完全不触发**。
   *
   * 所以「鼠标一动就显示、静止几秒隐藏」不能只靠 DOM 事件：
   * 控制条一旦隐藏，用户移动鼠标也唤不回来（事件到不了 WebView），
   * 返回按钮、进度条、退出全屏全部消失，只能强杀进程。
   *
   * 这里每 120ms 向后端要一次系统光标位置：
   * - 光标在窗口内且**位置变化了** → 视为交互，`poke()`
   * - 距离上次交互超过 IDLE_MS        → 隐藏控制条
   *
   * 120ms ≈ 8 次/秒，单个 Win32 调用，开销可以忽略。
   */
  useEffect(() => {
    let stopped = false
    let lastX = -1
    let lastY = -1
    let running = false

    const tick = async () => {
      if (stopped || running) return
      running = true
      try {
        const c = await cursorPos()
        if (stopped) return
        // ## mpv 子窗口里的点击检测（2026-12-23）
        //
        // mpv 盖在画面上时，鼠标点击由 mpv 自己处理（MBTN_LEFT cycle pause），
        // WebView 收不到 click/mousemove —— 于是「鼠标不动、直接点一下 mpv 画面」
        // 无法被前端识别为交互，控制条保持隐藏，用户就没法打开弹幕面板。
        // cursor_pos 现在带回 left_down/right_down（GetAsyncKeyState），
        // 这里做上升沿检测：一旦在窗口内按下左/右键 → 视为交互（poke）。
        // 注意：mpv 的点击暂停仍由 mpv 自己完成，这里只负责唤出控制条。
        const btnDown = Boolean(c.left_down || c.right_down)
        if (btnDown && !btnDownRef.current && c.inside) {
          lastActive.current = Date.now()
          if (!cleanRef.current) setUiVisible(true)
        }
        btnDownRef.current = btnDown
        // 纯净模式下**不因鼠标移动唤出控制条** —— 用户正要截图，
        // 任何自动唤出都会毁掉那张图。
        if (!cleanRef.current && c.inside && (c.x !== lastX || c.y !== lastY)) {
          lastX = c.x
          lastY = c.y
          lastActive.current = Date.now()
          setUiVisible(true)
        }
        // 超过空闲阈值就隐藏；暂停中保持显示（暂停时用户通常在找按钮）
        if (cleanRef.current) {
          // 纯净模式：一直隐藏，鼠标动、暂停都不显示
          setUiVisible(false)
        } else if (pausedRef.current) {
          setUiVisible(true)
        } else if (Date.now() - lastActive.current > IDLE_MS) {
          setUiVisible(false)
        }
      } catch {
        // 播放器未就绪 / 窗口不可用时忽略
      } finally {
        running = false
      }
    }

    const timer = window.setInterval(() => void tick(), CURSOR_POLL_MS)
    void tick()
    return () => {
      stopped = true
      window.clearInterval(timer)
    }
  }, [])

  // 进入/切换全屏时把控制条亮出来（用户刚操作过，需要看到当前状态）
  useEffect(() => {
    lastActive.current = Date.now()
    setUiVisible(true)
  }, [fullscreen])

  /**
   * 真正切换窗口全屏。
   *
   * 之前只改了 CSS 类让播放区 `<div>` 变大，窗口本身没动，
   * 所以用户看到的是「无法全屏整个电脑界面」—— 画面仍在窗口内部。
   *
   * 这里调 Rust 的 `set_fullscreen`，让窗口真正铺满屏幕（F11 效果）。
   * 离开播放页时恢复窗口模式，避免回到列表页还是全屏。
   */
  useEffect(() => {
    void setWindowFullscreen(fullscreen).catch(() => {})
    // 通知上层隐藏/恢复标题栏
    onFullscreenChange?.(fullscreen)
    return () => {
      void setWindowFullscreen(false).catch(() => {})
      onFullscreenChange?.(false)
    }
  }, [fullscreen, onFullscreenChange])

  /**
   * 截图：截取当前**画面区**（不含标题栏/控制条），存成 PNG。
   *
   * ## 为什么用后端 Win32 而不是 canvas
   *
   * mpv 内核的画面是原生子窗口，压根不在 WebView 里，前端抓不到；
   * 内置 `<video>` 虽然能用 canvas，但跨源视频会 taint 导致导不出。
   * 后端从**窗口层面**取像素，两套内核通吃。
   *
   * 裁剪矩形直接用 reportRect 那套算法（getBoundingClientRect × dpr），
   * 和 mpv 窗口的位置完全一致，所以截出来的就是画面本身。
   */
  const takeShot = useCallback(async () => {
    let crop: { x: number; y: number; w: number; h: number } | undefined
    const el = slotRef.current
    if (el) {
      const r = el.getBoundingClientRect()
      const dpr = window.devicePixelRatio || 1
      crop = {
        x: Math.round(r.left * dpr),
        y: Math.round(r.top * dpr),
        w: Math.round(r.width * dpr),
        h: Math.round(r.height * dpr),
      }
    }
    try {
      const path = await screenshotCapture(crop)
      const name = path.split(/[\\/]/).pop() ?? 'screenshot.png'
      try {
        localStorage.setItem('mediahub.screenshot.v1', name)
      } catch {
        /* 忽略 */
      }
      toast(`已截图：${name}`, 'ok')
    } catch (e) {
      toast(errText(e), 'error')
    }
  }, [toast])

  /**
   * 播放控制：按当前内核分流。
   *
   * 内置 `<video>` 走浏览器 API（同步、无 IPC、零延迟），
   * mpv 走 `player_command`。上层调用完全一致，
   * 所以 ProgressBar / 按钮不需要判断内核。
   */
  const cmd = useCallback(
    async (action: Parameters<typeof playerCommand>[0]['action'], value?: number) => {
      const ve = veRef.current
      if (engine === 'builtin' && ve) {
        switch (action) {
          case 'toggle':
            ve.toggle()
            break
          case 'pause':
            ve.pause()
            break
          case 'resume':
            ve.play()
            break
          case 'stop':
            ve.pause()
            break
          case 'seek':
            // 负值是「快速跳关键帧」的约定，内置内核不需要区分
            ve.seek(Math.abs(value ?? 0))
            break
          case 'volume':
            // 调音量顺带解静音：静音状态下 video.volume 可以改但没有声音，
            // 而滑块显示 `muted ? 0 : volume` 也纹丝不动 ——
            // 用户看到的就是「音量怎么拉都没反应」。
            if ((value ?? 100) > 0) ve.setMuted(false)
            ve.setVolume(value ?? 100)
            break
          case 'mute':
            ve.setMuted(!veState.muted)
            break
          case 'fullscreen':
            // 全屏统一由**窗口**全屏负责（见下面的 useEffect）。
            // 不要再调 `<video>.requestFullscreen()`：
            // 那会让浏览器进入自己的全屏模式，和 Tauri 的窗口全屏叠加，
            // 结果 ESC 退不出来（两个全屏状态各管各的），
            // 而且视频会被浏览器全屏层接管、尺寸失控。
            break
          case 'quality':
            // 内置内核的画质增强由 `player__stage` 的 CSS filter 实现
            // （见渲染部分的 style），不需要调用 video API ——
            // 状态更新后 React 会重渲染并应用滤镜，这里直接返回即可。
            break
          default:
            break
        }
        return null
      }

      try {
        const s = await playerCommand({ action, value })
        setState(s)
        return s
      } catch (e) {
        toast(errText(e), 'error')
        return null
      }
    },
    [toast, engine, fullscreen, veState.muted],
  )

  /**
   * 拖动中的「快速 seek」节流。
   *
   * ## 为什么需要
   *
   * 原来拖动时每个 `input` 事件都发一次 `player_command(seek)`。
   * mpv 的精确 seek 要解码到目标帧，长片上一次要 1~3s；
   * 用户拖一下会发出几十个请求，全部堆积在管道里，
   * 结果就是「拖了很慢、很卡、进度对不上」。
   *
   * 现在：
   * - 拖动中每 150ms 只发一次，且用**负值**告诉后端跳关键帧（快）
   * - 松手时发一次正值的精确 seek 定稿
   *
   * 落点以松手那次为准，所以时间显示是准的。
   */
  const scheduleFastSeek = useCallback(() => {
    if (seekTimerRef.current !== null) return
    seekTimerRef.current = window.setTimeout(() => {
      seekTimerRef.current = null
      const target = seekPendingRef.current
      if (target === null) return
      // 内置内核（HLS.js / <video>）拖动中不发 seek：每次 seek 都会重新缓冲，
      // 连发会「又卡又不动」且 position 与目标不同步；松手时由 finish 精确 seek 一次。
      if (engineRef.current === 'builtin') return
      // 负值 = 快速跳关键帧（后端按约定识别）
      void cmd('seek', -target).catch(() => {})
    }, 150)
  }, [cmd])

  /**
   * 退出播放的统一入口（返回按钮 / ESC / Backspace 共用）。
   *
   * **两级退出**：全屏时只退全屏、留在播放页继续看；
   * 窗口态才停播返回详情页。返回按钮原来直接 onExit()，
   * 全屏一点就跳回详情页，和 ESC 的两级行为不一致。
   */
  const exitPlayer = useCallback(() => {
    // ## 分级判断必须以**窗口真实状态**为准
    //
    // fullscreenRef 只是 UI 侧的乐观副本：双击画面时立刻置 true，
    // 但窗口进出全屏有几百 ms 过渡。只要副本和真实窗口错开一帧
    // （例如过渡中途被事件重置），「返回」就会跳过「先退全屏」这一级，
    // 直接停播回详情页 —— 这正是「双击进全屏，按返回直接跳详情页」。
    //
    // 所以这里每次都问一次 Rust 侧窗口的真实全屏状态；
    // 读不到（mock 环境/命令异常）才退回副本。
    void (async () => {
      let nativeOn = fullscreenRef.current
      try {
        nativeOn = await getWindowFullscreen()
      } catch {
        /* 退回 fullscreenRef */
      }
      if (nativeOn || fullscreenRef.current || Date.now() - fsEnterTsRef.current < 1200) {
        // 第一级：只退全屏，继续看片。
        // applyFullscreen(false) 会记退全屏时刻（见其实现），
        // 供下面的护栏忽略紧随其后的重复返回。
        applyFullscreen(false)
        return
      }
      // 刚退完全屏 1.2s 内的重复触发（双击返回按钮、连按 ESC）只当它是
      // 退全屏动作的连发，不再多退一级。连按会不断刷新护栏，
      // 停手 1.2s 后再按返回才是真的回详情页。
      if (Date.now() - exitGuardTsRef.current < 1200) {
        exitGuardTsRef.current = Date.now()
        return
      }
      // 第二级：停播并返回详情页
      void cmd('stop').then(() => onExit())
    })()
  }, [cmd, onExit])

  /**
   * 键盘监听**只注册一次**，内部一律读 ref。
   *
   * ## 踩过的坑（ESC 直接跳详情页）
   *
   * 这个 effect 原来依赖 `cmd` / `exitPlayer` / `fullscreen`，
   * 而这些又依赖 `fullscreen` —— 双击进全屏 → 依赖变化 → 清理并重新注册。
   *
   * window 上同一阶段（capture）的监听器按**注册顺序**执行，
   * 重新注册就等于把自己排到了全局导航层（useSpatialNav）**后面**：
   * 按 ESC 时导航层先跑 `onBack()` → 弹栈回详情页，
   * 播放页里的 stopImmediatePropagation 根本来不及。
   * 返回按钮是鼠标点击、不走键盘通道，所以只有 ESC 出问题。
   *
   * 现在注册一次常驻，回调走 ref，拿到的永远是最新版。
   */
  const cmdRef = useRef(cmd)
  cmdRef.current = cmd
  const pokeRef = useRef(poke)
  pokeRef.current = poke
  const exitPlayerRef = useRef(exitPlayer)
  exitPlayerRef.current = exitPlayer
  const scheduleFastSeekRef = useRef(scheduleFastSeek)
  scheduleFastSeekRef.current = scheduleFastSeek

  // 播放页挂载期间独享 ESC/Backspace，让导航层主动让路（见 lib/keyOwner.ts）
  useEffect(() => {
    setPlayerOwnsKeys(true)
    return () => setPlayerOwnsKeys(false)
  }, [])

  // 键盘：空格播放/暂停、←→ 快退快进、↑↓ 音量、Esc 退出、F 全屏
  useEffect(() => {
    /**
     * 吃掉按键：preventDefault + **stopImmediatePropagation**。
     *
     * `stopPropagation` 挡不住同一个节点（window）上的其它监听器 ——
     * 全局导航层（useSpatialNav）也挂在 window 上响应 ESC/方向键：
     * - ESC 退全屏时它顺手 onBack → 整个播放页被退掉（「ESC 不灵敏」）
     * - ←→ 快进时它顺手移动焦点 → seek 看起来没反应
     * stopImmediatePropagation 才能独占这些按键。
     *
     * 同时监听器用**捕获阶段**注册，保证先于导航层执行。
     */
    const eat = (ev: KeyboardEvent) => {
      ev.preventDefault()
      ev.stopImmediatePropagation()
    }
    const onKey = (ev: KeyboardEvent) => {
      pokeRef.current()
      // 面板里的搜索框 / 下拉框 / 设置输入框：让控件自己处理键盘（尤其是
      // 频道搜索要能输入字母和空格），不要被播放器快捷键（A/空格/方向键）拦截。
      //
      // 例外：进度条本身也是 <input type="range">。鼠标点/拖进度条后焦点会落在
      // 它上面；若把它当普通输入框放行，左右键会被原生 range 按 step=1ms 吃掉，
      // 进度条每次只挪 1 毫秒 —— 表现就是「键盘快进退不起作用、原地打转」。
      // 进度条是播放器自己的控件，方向键/空格必须仍由播放器处理并 preventDefault。
      const tgt = ev.target as HTMLElement | null
      const isSeekRange =
        !!tgt && tgt.tagName === 'INPUT' && tgt.classList.contains('player__range')
      if (
        tgt &&
        !isSeekRange &&
        (tgt.tagName === 'INPUT' ||
          tgt.tagName === 'TEXTAREA' ||
          tgt.tagName === 'SELECT' ||
          tgt.isContentEditable) &&
        ev.key !== 'Escape'
      ) {
        return
      }
      const step = ev.shiftKey ? 30 : 10
      switch (ev.key) {
        case ' ':
          eat(ev)
          void cmdRef.current('toggle')
          break
        // ESC / Backspace 两级退出：全屏 → 先退全屏；非全屏 → 退出播放页。
        //
        // ## 为什么必须自己处理
        //
        // 1. 全局导航层（useSpatialNav）也响应 ESC/Backspace 并调 onBack，
        //    但它只切路由、**不会停掉播放器**，也不会退窗口全屏 ——
        //    结果画面还浮在列表页上，全屏时更是直接跳回详情页。
        // 2. 全屏是 Tauri 的**窗口**全屏，浏览器不知道它的存在，
        //    所以按 ESC 不会自动退出，必须显式调 setWindowFullscreen(false)。
        //
        // 因此这里用 eat() 独占处理，避免全局处理器再触发一次返回。
        case 'Escape':
        case 'Backspace':
          eat(ev)
          exitPlayerRef.current()
          break
        case 'ArrowLeft':
        case 'ArrowRight': {
          // 统一状态源（posRef/durRef），不再依赖 mpv 的 state ——
          // 内置内核下 state 恒为 null，旧代码的 `state && ...` 让左右键永远无效。
          //
          // 只按「有没有真实时长」拦，不看 isLive：直播页里有一批源
          // 实际是点播内容（有限时长），它们应该能快进快退。
          // dur=0 才是真直播/未知时长，此时 seek 无意义。
          if (durRef.current <= 0) break
          eat(ev)
          const dir = ev.key === 'ArrowRight' ? 1 : -1
          // ## 长按累加 + 虚拟显示
          //
          // 连按窗口内（<1.2s）在**上一次目标**上继续加减；
          // 停手超时后重新以真实 pos 为基准（此时播放器早已回报完）。
          //
          // 显示先行：进度条/时间码跟着**虚拟目标**走（100ms 节流刷新），
          // 不等引擎回报 —— 长按时一直能看到时长在变化。
          //
          // 发包策略：
          // - mpv：中途 150ms 节流发负值快速 seek（跳关键帧，便宜），
          //   画面帧能跟上；
          // - 内置（HLS）：中途**不发 seek** —— 每次 seek 都会触发重新缓冲，
          //   连发就是「又卡又不动」的元凶；只在松键时一次定稿。
          const now = performance.now()
          // ## 累加基准：以「UI 当前显示位置」为准，而不是播放器回报的 pos。
          //
          // 拖动进度条松手 / 按过方向键后，精确 seek 尚未落地（mpv 1~3s），
          // 进度条显示的是 pendingSeek（顶住目标），而 posRef 仍是旧位置。
          // 若以 posRef 为基准，拖完 100s 立刻按 → 会从旧位置（如 50s）累加，
          // 进度条「跳回原处再往前」，与鼠标拖动不同步。
          // 显示位置优先级：拖动中 → pendingSeek（顶住）→ pos（正常播放）。
          const shown =
            draggingRef.current !== null
              ? draggingRef.current
              : pendingSeekRef.current !== null
                ? pendingSeekRef.current
                : posRef.current
          const base = (seekKeyTargetRef.current !== null && now - seekKeyTsRef.current < 1200)
            ? seekKeyTargetRef.current
            : shown
          const target = Math.max(0, Math.min(durRef.current, base + dir * step * 1000))
          seekKeyTargetRef.current = target
          seekKeyTsRef.current = now
          seekKeyHoldRef.current = true
          // 用户手动定位：让正在进行的续播重试停手，并重置 pendingSeek 的兜底计时
          userSeekSeqRef.current += 1
          pendingSeekMetaRef.current = { target, at: Date.now() }
          if (now - uiTsRef.current > 100) {
            uiTsRef.current = now
            setPendingSeek(target)
          }
          if (engineRef.current === 'mpv') {
            seekPendingRef.current = target
            scheduleFastSeekRef.current()
          }
          break
        }
        case 'ArrowUp':
          eat(ev)
          // 用统一的 volume（已按当前内核分流），不要读 state.volume ——
          // 那是 mpv 的状态，内置内核下它不会变。
          void cmdRef.current('volume', Math.min(volMaxRef.current, volumeRef.current + 5))
          break
        case 'ArrowDown':
          eat(ev)
          void cmdRef.current('volume', Math.max(0, volumeRef.current - 5))
          break
        // A：切换「铺满 / 完整」显示（沿用 mpv 的 panscan 习惯）
        case 'a':
        case 'A': {
          eat(ev)
          // 两个内核都要跟着切：
          // - 内置：fillMode → object-fit cover ⇄ contain（纯 CSS）
          // - mpv：panscan 1.0 ⇄ 0（运行期属性，不用重启进程）
          // 原来只改内置的 fillMode，mpv 内核下按 A 毫无反应。
          const next = !fillRef.current
          fillRef.current = next
          setFillMode(next)
          if (engineRef.current === 'mpv') {
            void cmdRef.current('fill', next ? 1 : 0).catch(() => {})
          }
          break
        }
        // S：截图（截当前画面区，存成 PNG，不含控制条）
        case 's':
        case 'S':
          eat(ev)
          void takeShot()
          break
        case 'f':
        case 'F':
          eat(ev)
          // 全屏是**纯布局**行为（改 slot 的 inset），不需要发 IPC
          applyFullscreen(!fullscreenRef.current)
          break
        // D：弹幕开/关（键盘直达，鼠标静止/控制条隐藏时也能开）
        case 'd':
        case 'D': {
          eat(ev)
          setDmOn((v) => {
            const next = !v
            toast(next ? '弹幕已开启' : '弹幕已关闭', 'info')
            return next
          })
          break
        }
        // H：纯净模式（截图用）。开启后控制条锁定隐藏，鼠标动也不唤出，
        // 这样 QQ/微信截图时拿到的是铺满的纯片源画面。
        case 'h':
        case 'H': {
          eat(ev)
          // 设置 → 截屏 里可以停用这个快捷键，停用后 H 不再生效
          let ssOn = true
          try {
            ssOn = localStorage.getItem('mediahub.screenshot.clean.v1') !== '0'
          } catch {
            /* 读不到就当启用 */
          }
          if (!ssOn) break
          setCleanMode((v) => {
            const next = !v
            if (next) {
              setUiVisible(false)
              toast('纯净模式：控制条已锁定隐藏，可直接截图。按 H 恢复', 'info')
            } else {
              lastActive.current = Date.now()
              setUiVisible(true)
              toast('已退出纯净模式', 'info')
            }
            return next
          })
          break
        }
        default:
          break
      }
    }
    // 松键定稿：把虚拟显示定格在累加目标，发一次**精确** seek 定稿。
    // 中途不 seek（见 onKey 的发包策略），所以这一次就是唯一定位请求。
    const onKeyUp = (ev: KeyboardEvent) => {
      if (ev.key !== 'ArrowLeft' && ev.key !== 'ArrowRight') return
      const target = seekKeyTargetRef.current
      seekKeyHoldRef.current = false
      if (target === null) return
      eat(ev)
      if (seekTimerRef.current !== null) {
        window.clearTimeout(seekTimerRef.current)
        seekTimerRef.current = null
      }
      seekPendingRef.current = target
      // 顶住显示直到真实进度追上（释放逻辑见 pendingSeek 的 effect）
      pendingSeekMetaRef.current = { target, at: Date.now() }
      setPendingSeek(target)
      void cmdRef.current('seek', target).catch(() => {})
    }
    window.addEventListener('keydown', onKey, true)
    window.addEventListener('keyup', onKeyUp, true)
    return () => {
      window.removeEventListener('keydown', onKey, true)
      window.removeEventListener('keyup', onKeyUp, true)
    }
  }, [])

  /**
   * 是否直播。
   *
   * 以 ctx 声明为准（直播页会传），state 只作兜底 ——
   * 内置内核下 state 恒为 null，只认它的话直播会被当成点播。
   */
  const isLive = liveFromCtx || (state?.isLive ?? false)
  /**
   * UI 统一状态源。
   *
   * 两个内核各自上报自己的状态，这里合成一份给界面用：
   * - 内置 `<video>` → veState
   * - mpv           → state
   * 这样进度条 / 时间 / 音量按钮不需要关心当前是哪个内核。
   */
  const paused = engine === 'builtin' ? veState.paused : (state?.paused ?? false)
  const pos = engine === 'builtin' ? veState.positionMs : (state?.positionMs ?? 0)
  const dur = engine === 'builtin' ? veState.durationMs : (state?.durationMs ?? 0)
  /**
   * 界面展示用的总时长。
   *
   * ## 为什么不能直接用 `dur`（这就是「时长不对」）
   *
   * 哔哩会员片的试看片段，接口上报的时长是**正片**长度
   * （实测 29 分 26 秒），而实际数据只有约 1 分钟。
   * 直接用 `dur` 铺进度条 → 播到 1 分钟就到底 → 看起来像播放器坏了。
   *
   * 后端按文件大小估了真实秒数（`streamRealSecs`），有值时取
   * 「播放器报的」与「估算的」中**较小**的那个 —— 两边都不会错得离谱。
   *
   * 正常片源该字段为空，行为完全不变。
   */
  const durForUi =
    streamPreview && streamRealSecs
      ? Math.min(dur > 0 ? dur : streamRealSecs * 1000, streamRealSecs * 1000)
      : dur

  /**
   * 记录「这一集真正开始播」的时刻，供秒跳保护使用。
   *
   * 判据：进度越过 1 秒（说明确实在播，而不只是加载）。
   * 每集只记第一次 —— 用户中途拖动进度条不该刷新它，
   * 否则播到结尾时会被误判成「刚开始播」而不连播。
   *
   * 换集（`epIdx` 变化）时归零重新计时。**不能**用
   * `pos === 0` 判断：一集播完后 pos 也会回到 0，那样会把
   * 「这一集播了很久」误清成「刚开始」，秒跳保护就失效了。
   */
  const lastEpForTsRef = useRef(epIdx)
  useEffect(() => {
    if (lastEpForTsRef.current !== epIdx) {
      lastEpForTsRef.current = epIdx
      epStartTsRef.current = 0
    }
    if (pos > 1000 && epStartTsRef.current === 0) {
      epStartTsRef.current = Date.now()
    }
  }, [pos, epIdx])

  const volume = engine === 'builtin' ? veState.volume : (state?.volume ?? 100)
  // 音量上限：内置内核 video.volume 最大 1.0（=100）；mpv 允许 130 增益
  const volMax = engine === 'builtin' ? 100 : 130
  // 每次渲染同步到 ref，供键盘/滚轮这类事件回调读取
  volumeRef.current = volume
  volMaxRef.current = volMax
  posRef.current = pos
  durRef.current = dur
  pendingSeekRef.current = pendingSeek
  // 引擎无关的「已打开」标志：内置看句柄、mpv 看 state
  openRef.current = engine === 'builtin' ? !!veRef.current : !!state?.open
  isLiveRef.current = isLive
  engineRef.current = engine
  fillRef.current = fillMode

  // ───────────────────── 片头片尾：自动跳过 ─────────────────────

  /**
   * 播放到片头结束时自动跳到片头末尾；到片尾时跳下一集。
   *
   * 判定要点：
   * - 只在**正常播放**时跳（暂停/拖动中不跳，否则会跟用户抢进度条）
   * - 每集只跳一次（introDoneRef），否则用户手动拖回片头会被立刻弹走
   * - 片尾跳完就自动下一集；已经是最后一集则只提示不动作
   */
  useEffect(() => {
    if (liveFromCtx || paused) return
    if (dur <= 0) return

    // 片头：位置越过片头长度且还没跳过 → 跳到片头末尾
    if (
      introSec > 0 &&
      !introDoneRef.current &&
      pos > introSec * 1000 &&
      pos < introSec * 1000 + 30_000
    ) {
      introDoneRef.current = true
      void cmd('seek', introSec * 1000)
      toast(`已跳过片头 ${introSec}s`, 'info')
      return
    }
    // 片尾：剩余时间不足片尾长度 → 跳下一集
    if (outroSec > 0 && !outroDoneRef.current && dur - pos <= outroSec * 1000 && dur - pos > 0) {
      outroDoneRef.current = true
      if (epIdx >= 0 && epIdx + 1 < episodes.length) {
        toast('已跳过片尾，播放下一集', 'info')
        nextEp()
      } else {
        toast('已到最后一集', 'info')
      }
    }

    // ## 播完连播：**不在这里做**
    //
    // 曾经在这里用 `dur - pos <= 1200` 推「播完了」，结果所有站点都不连播：
    //
    // - 直播 / 流式 m3u8 的 `duration` 是 NaN，`dur` 上报 0 → 减法永不成立
    // - 试看片 / VFR 时长报偏大 → 位置永远追不上
    // - `timeupdate` 约 250ms 一次，窗口设窄整个漏掉
    //
    // 现在改用两条内核各自的**语义化事件**：
    //   内置：`<video>` 的 `ended`  → handleVeEnded
    //   mpv ：`end-file` reason=eof → 下面那个 effect 监听 state.eof
    // 两者都比「按时间推」可靠。
  }, [pos, dur, paused, introSec, outroSec, liveFromCtx, cmd, epIdx, episodes.length, nextEp, toast])

  /**
   * mpv 内核播完 → 自动下一集。
   *
   * ## 信号来源
   *
   * `state.eof` 由后端从 mpv 的 `end-file` 事件同步过来，**只有
   * `reason == "eof"` 才为 true**。`stop`/`quit`/`error` 都不算 ——
   * 否则出错（网络断、解码失败）时会被当成「播完」，一头扎进
   * 「跳下一集 → 又失败 → 再跳」的死循环，几十秒就把整部剧跳完。
   *
   * 后端在 `open()` 和 `FileLoaded` 时都会把 `eof` 清掉，
   * 所以这里不必自己重置状态，只处理「变成 true」的那一刻。
   */
  useEffect(() => {
    if (engine !== 'mpv') return
    if (liveFromCtx) return
    // ## 只消费 false→true 的边沿（2026-12-23，修 mpv 连环跳集 / 竞态）
    //
    // 实测（16:53 日志）：换集时 state 里还残留着上一集的 eof=true，
    // 每次换集都会触发一次 nextEp → 1 秒内从第 10 集跳到第 20 集，
    // 并伴随多次 player_open 重叠 →「mpv 连接已断开」。
    // 现在：
    //   1. 记住上次处理的 eof；只有「上一轮是 false、这一轮是 true」才算新播完；
    //   2. 换集后 lastMpvEofRef 归 false、eofJumpedRef 归 false（但同一播放
    //      周期最多自动跳一集，且两次自动跳集至少间隔 8 秒）；
    //   3. 仍要求当前 state.url 就是本页实际打开的地址。
    const eof = !!state?.eof
    const prevEof = lastMpvEofRef.current
    lastMpvEofRef.current = eof
    if (!eof || prevEof) return
    if (endedRef.current) return
    // 后端 fileLoaded===false 表示新文件还没 loaded：此时的 eof 是旧文件收尾事件误报
    if (state?.fileLoaded === false) return
    const curUrl = String(state?.url ?? '')
    const opened = mpvOpenedUrlRef.current
    if (!curUrl || !opened || curUrl !== opened) return
    if (eofJumpedRef.current && Date.now() - eofJumpedAtRef.current < 8000) return
    eofJumpedRef.current = true
    eofJumpedAtRef.current = Date.now()
    endedRef.current = true
    toast('本集播完，继续下一集', 'info')
    nextEpRef.current()
  }, [engine, state?.eof, state?.url, playUrl, liveFromCtx, toast])

  // ───────────────────── 弹幕：加载与匹配 ─────────────────────

  /**
   * 按当前片名搜弹幕并拉取对应集的弹幕。
   *
   * 自动匹配只在「集名能对上」时采用，否则退到第一条候选 ——
   * 给纪录片配动画片弹幕比没有弹幕更糟，所以只做保守匹配。
   */
  const loadDanmaku = useCallback(
    async (episodeName: string) => {
      if (liveFromCtx) return
      const title = (ctx?.vodName || '').trim()
      if (!title) return
      setDmBusy(true)
      try {
        const cands = await danmakuSearch(title)
        if (cands.length === 0) {
          setDmCands([])
          setDmItems([])
          toast('没搜到这个片名的弹幕', 'info')
          return
        }
        const pick =
          cands.find((c) => {
            const a = c.episodeTitle.replace(/\s/g, '')
            const b = episodeName.replace(/\s/g, '')
            return a && b && (a.includes(b) || b.includes(a))
          }) ?? cands[0]
        const bundle = await danmakuFetch(pick.episodeId, pick.mirror)
        setDmItems(bundle.items)
        setDmCands(cands)
        if (bundle.items.length === 0) {
          toast('这一集还没有弹幕', 'info')
        } else {
          toast(`已加载 ${bundle.items.length} 条弹幕（${pick.animeTitle}）`, 'ok')
        }
      } catch (e) {
        toast(errText(e), 'error')
      } finally {
        setDmBusy(false)
      }
    },
    [ctx?.vodName, liveFromCtx, toast],
  )

  /** 打开弹幕开关时自动加载一次 */
  useEffect(() => {
    if (!dmOn || dmItems.length > 0) return
    void loadDanmaku(curEp?.name ?? ctx?.episodeName ?? '')
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dmOn])

  /** 换集后重新拉这一集的弹幕（弹幕是按集给的） */
  useEffect(() => {
    if (!dmOn || !curEp) return
    void loadDanmaku(curEp.name)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [epIdx])

  /**
   * 释放 pendingSeek。
   *
   * 松手后滑块先显示目标值，等实际播放位置追上（差 < 1.5s）
   * 或兜底超时才交还控制权。
   *
   * ## 兜底计时必须用固定起点（2026-12-24 修「进度条不随拖动同步」）
   *
   * 旧实现：effect 依赖 [pendingSeek, pos]，每次 pos 变化（mpv 250ms 一次、
   * 内置 timeupdate 也是）都重新 `setTimeout(…, 3000)`。
   *   · 播放中 pos 持续变化 → 定时器被无限续命，兜底永远不会触发；
   *   · 一旦引擎回报的位置到不了目标（seek 被丢/被夹/keyframe 落点偏差
   *     >1.5s），滑块就永久停在目标值，实际画面/时间早已不是那里 ——
   *     看起来就是「拖动后进度条不动、不跟播放同步」。
   * 现在：在 ref 里记下 pendingSeek 首次出现的时间，每轮只按剩余时间重排
   * 定时器；无论 pos 怎么变，到点一定释放。到点前若 pos 追上目标则立即释放。
   */
  useEffect(() => {
    if (pendingSeek === null) {
      pendingSeekMetaRef.current = null
      return
    }
    // ←/→ 还按着：虚拟目标仍在推进，显示不能交还给 pos
    if (seekKeyHoldRef.current) return
    // 鼠标还在拖：拖动期间滑块由 dragging 接管，此时不要释放
    // （否则 pos 的旧值会在松手后把滑块拽回去，表现为「拖完跳一下」）
    if (draggingRef.current !== null) return
    let meta = pendingSeekMetaRef.current
    if (!meta || meta.target !== pendingSeek) {
      meta = { target: pendingSeek, at: Date.now() }
      pendingSeekMetaRef.current = meta
    }
    // 位置已接近目标 → 立刻释放
    if (Math.abs(pos - pendingSeek) < 1500) {
      pendingSeekMetaRef.current = null
      setPendingSeek(null)
      return
    }
    // 兜底：从松手那一刻算起最多顶 5 秒（云端大文件 / HLS 大跳转重新缓冲
    // 可能 1.5–3s，给足余量；但到点必须交还真实位置，不能无限顶住）
    const left = Math.max(0, 5000 - (Date.now() - meta.at))
    const timer = window.setTimeout(() => {
      pendingSeekMetaRef.current = null
      setPendingSeek(null)
    }, left)
    return () => window.clearTimeout(timer)
  }, [pendingSeek, pos])


  /**
   * ## mpv 内核的弹幕：整集生成 ASS 字幕轨（libass 渲染，左右横向滚动）
   *
   * mpv 是 Windows 原生子窗口，永远盖在 WebView2 之上 —— HTML 的 DanmakuLayer
   * 在内置内核（<video> 在 WebView 里）能正常显示，但在 mpv 内核下被 mpv
   * 窗口整个盖住。旧做法是用 `show-text` 把当前 6 条贴在左上角，结果是上下
   * 堆叠的静态文字（用户反馈「弹幕要左右分发，不要上下分发」）。
   *
   * 现在改用标准 ASS 字幕：滚动弹幕 `\move` 从右往左横穿、按轨道分行；
   * 固定弹幕居中停留 4 秒。整集一次性生成（纯文本计算、毫秒级），只在
   * 换集/开关弹幕/调整弹幕设置时重发；时间轴就是播放时间轴，暂停/拖动自动同步。
   * 关闭弹幕、切回内置内核或离开播放页时发空串，让后端移除弹幕字幕轨。
   */
  const mpvDmSigRef = useRef('')
  useEffect(() => {
    if (engine !== 'mpv') return
    const clear = () => {
      if (mpvDmSigRef.current !== '') {
        mpvDmSigRef.current = ''
        void playerCommand({ action: 'mpvDanmaku', text: '' }).catch(() => {})
      }
    }
    if (!dmOn || liveFromCtx || dmItems.length === 0) {
      clear()
      return
    }
    // 签名：弹幕集（条数+首尾时间+首条文本）+ 显示偏好 + 当前地址
    // 相同就不重复下发（mpv 每次换集都会清掉旧字幕轨，地址变化必须重发）。
    const first = dmItems[0]
    const last = dmItems[dmItems.length - 1]
    const sig = [
      dmItems.length,
      first?.timeMs ?? 0,
      last?.timeMs ?? 0,
      first?.text ?? '',
      dmScale,
      dmOpacity,
      dmArea,
      dmSpeed,
      playUrl.slice(-24),
      // 新文件真正 loaded（false→true）后再重发一次：换集时 loadfile 会清掉旧字幕轨，
      // 若弹幕数据比 player_open 先到，这里保证字幕在文件就绪后补挂上。
      state?.fileLoaded === true ? 'L' : 'N',
    ].join('|')
    if (sig === mpvDmSigRef.current) return
    // ## 防抖：拖动面板滑杆时只在停手后重发一次
    //
    // 字号/透明度/区域/速度任一变化都会重建整份 ASS（上万条，约 2MB）。
    // 原来每次 onChange（拖动一格）都立刻下发：既卡，又让后端连续重挂字幕轨，
    // 并发时 mpv 还会因临时文件被下一轮清理而报错丢轨。
    // 这里等 200ms 静默后再发最终值；后端另有 danmaku_lock 串行化。
    const timer = window.setTimeout(() => {
      if (sig === mpvDmSigRef.current) return
      mpvDmSigRef.current = sig
      const ass = buildDanmakuAss(dmItems, {
        scale: dmScale,
        opacity: dmOpacity,
        areaRatio: dmArea,
        speed: dmSpeed,
      })
      void playerCommand({ action: 'mpvDanmaku', text: ass }).catch(() => {
        /* mpv 刚退出/正在换集时忽略；下一集/下次开启会重发 */
        mpvDmSigRef.current = ''
      })
    }, 200)
    return () => window.clearTimeout(timer)
  }, [engine, dmOn, dmItems, liveFromCtx, dmScale, dmOpacity, dmArea, dmSpeed, playUrl, state?.fileLoaded])

  // 离开播放页/切回内置时清掉 mpv 的弹幕字幕轨（上面的 effect cleanup 只管定时器）
  useEffect(() => {
    if (engine !== 'mpv') return
    return () => {
      mpvDmSigRef.current = ''
      // 离开/切内核即时清除；注意不要等防抖计时器（组件都已卸载）
      void playerCommand({ action: 'mpvDanmaku', text: '' }).catch(() => {})
    }
  }, [engine])

  // 静音状态也按内核分流：`state?.muted` 是 mpv 的，内置内核下恒 false。
  const muted = engine === 'builtin' ? veState.muted : (state?.muted ?? false)

  /**
   * 标题栏显示「片名 · 集数 · 分辨率」。
   *
   * 分辨率两个内核都能拿到，但来源不同：
   * - 内置：`<video>` 的 videoWidth/videoHeight（经 veState 上报）
   * - mpv：后端 observe `video-params` 属性推回来的 videoWidth/videoHeight
   *
   * 两者都是**源视频真实像素**，不是播放器窗口尺寸。
   * 拿不到（直播流/音频/首帧未解出）时不显示这一段，不放占位。
   */
  const vw = engine === 'builtin' ? veState.width : (state?.videoWidth ?? 0)
  const vh = engine === 'builtin' ? veState.height : (state?.videoHeight ?? 0)
  const resolution = vw > 0 && vh > 0 ? `${vw}×${vh}` : ''

  /**
   * 标题栏内容。
   *
   * ## 直播与点播的差别
   *
   * 点播：「片名 · 集数 · 分辨率」
   * 直播：「台名 · 分辨率」—— **没有集数**（直播哪来的集数）。
   *
   * 原来的实现只拼 vodName + episodeName，而直播页传进来的这两个
   * 都是空的（或只传了空串），于是标题栏只剩一个「1920×1080」，
   * 用户看到的正是「左上角只有分辨率，没有台的名字」。
   *
   * 所以这里显式区分：直播取 liveTitle（兜底 vodName），
   * 点播才拼集数。
   */
  const headTitle = isLive
    ? [liveTitle || ctx?.vodName || '直播', resolution]
        .map((x) => (x ?? '').trim())
        .filter(Boolean)
        .join(' · ')
    : [ctx?.vodName, curEp?.name ?? ctx?.episodeName, resolution]
        .map((x) => (x ?? '').trim())
        .filter(Boolean)
        // 片名 · 集数 · 分辨率：点号做间隔。
        // 之前这里是 join(' ')，三段挤在一起分不清谁是谁
        // （截图里看到的就是「疾风劲草 04 1920×808」）。
        // curEp 由 epIdx 实时计算：切集后及时更新；ctx.episodeName 只在
        // 首次进入时取值，切集不更新。
        .join(' · ')

  /**
   * 右上角时钟（HH:mm）。
   *
   * 只在需要时更新：每 20 秒对齐到下一个整分钟再刷新，
   * 而不是 setInterval 每秒触发——沉浸观影时没必要为一分钟动一次的内容
   * 付出每秒一次重渲染的代价。
   */
  const [clock, setClock] = useState(() => fmtClock(new Date()))
  useEffect(() => {
    let timer = 0
    const tick = () => {
      setClock(fmtClock(new Date()))
      // 对齐到下一分钟的前 0.5 秒，避免显示慢一秒
      const now = new Date()
      const delay = (60 - now.getSeconds()) * 1000 + 500 - now.getMilliseconds()
      timer = window.setTimeout(tick, delay)
    }
    const now = new Date()
    const first = (60 - now.getSeconds()) * 1000 + 500 - now.getMilliseconds()
    timer = window.setTimeout(tick, first)
    return () => window.clearTimeout(timer)
  }, [])

  // 控制条显示/隐藏会改变画面区大小（沉浸态），必须让 mpv 跟着重排。
    //
    // ## 为什么用 force + 双 rAF
    //
    // 1. `force = true`：绝不能被签名去重吞掉。沉浸态的 inset 变化
    //    虽然会改变 rect 数值，但 React 提交 DOM 与浏览器完成布局之间
    //    有一帧间隙，60ms 的单次 timeout 有可能读到**旧布局**，
    //    于是报上去的还是旧矩形 —— mpv 不缩回，控制条就被盖住
    //    （这正是之前「鼠标一动进度条一片黑」的原因）。
    //
    // 2. 双 rAF：保证在样式计算 + 布局都完成后再读尺寸。
    //
    // 3. 再补一个 260ms 的兜底：mpv 重排本身有延迟，
    //    极少数机器上第一次 SetWindowPos 会被系统合并掉。
    useEffect(() => {
      let t2 = 0
      const raf = requestAnimationFrame(() => {
        requestAnimationFrame(() => reportRect(true))
        t2 = window.setTimeout(() => reportRect(true), 260)
      })
      return () => {
        cancelAnimationFrame(raf)
        window.clearTimeout(t2)
      }
    }, [uiVisible, reportRect])

  // 卸载时清掉待决的单击暂停定时器
  useEffect(() => () => {
    if (clickTimerRef.current !== null) window.clearTimeout(clickTimerRef.current)
  }, [])

  // 光标随控制条一起隐藏（窗口模式的标题栏也一起藏）
  //
  // 播放区内的隐藏由 .player--no-cursor 负责；但窗口模式下最上方那条
  // 40px 标题栏属于窗口 chrome、不在 .player 里，CSS 选择器覆盖不到。
  // 所以直接给 <body> 挂类，整窗统一隐藏；鼠标一动 uiVisible 回 true，
  // 这个类随即被摘掉。
  useEffect(() => {
    document.body.classList.toggle('cursor-hidden', !uiVisible)
    return () => document.body.classList.remove('cursor-hidden')
  }, [uiVisible])

  return (
    <div
      className={[
        'player',
        fullscreen ? 'player--full' : '',
        uiVisible ? '' : 'player--no-cursor player--immersive',
      ]
        .filter(Boolean)
        .join(' ')}
      onMouseMove={poke}
      // 点击画面：单击暂停/播放，双击切换全屏 —— 两者**互斥仲裁**。
      //
      // 仲裁：单击延迟 200ms 执行；这期间第二击到来 → 取消单击动作，
      // 按「双击」只切全屏。连点（间隔 >200ms）时每击都只算单击，
      // 暂停/播放随便点，绝不误触全屏 ——
      // 修掉「全屏连点暂停/播放被踢回普通窗口」。
      //
      // 不用原生 onDoubleClick：它的 500ms 判定窗会把慢速连点也算成
      // 双击，仲裁窗口必须由自己控制。
      //
      // 画面区绝大多数时候是 mpv 的原生窗口，事件到不了这里
      // （那边由 input.conf 的 MBTN_LEFT 处理）。
      // 但全屏时上下安全区、以及 mpv 尚未挂载的瞬间，
      // 点击会落到 WebView 上 —— 补这条分支让行为一致。
      // 控制条上的点击不参与仲裁（closest 排除），按钮自己处理。
      onClick={(e) => {
        poke()
        const el = e.target as HTMLElement
        if (el.closest('.player__chrome')) return
        // ## 弹层内的点击也不能当「点画面」
        //
        // `.psheet`（功能面板）和 `.epp`（选集抽屉）都是 chrome 的**兄弟节点**，
        // 不在上面的 closest 排除范围内。于是点面板里任何一项
        // （选解析线路、点弹幕开关…）都会被当成点了画面，
        // 200ms 后执行 `cmd('toggle')` —— 用户看到的就是
        // 「一点面板功能，影片就暂停了」。
        if (el.closest('.psheet') || el.closest('.epp')) return
        if (clickTimerRef.current !== null) {
          // 200ms 内的第二击 = 双击：取消单击暂停，只切全屏
          window.clearTimeout(clickTimerRef.current)
          clickTimerRef.current = null
          applyFullscreen(!fullscreenRef.current)
          return
        }
        clickTimerRef.current = window.setTimeout(() => {
          clickTimerRef.current = null
          void cmd('toggle')
        }, 200)
      }}
      onTouchStart={poke}
      // 滚轮调音量。
      //
      // 画面区内的滚轮事件由 mpv 原生窗口接收（WebView 看不到），
      // 那里已经用 input.conf 绑定了；这里处理的是 WebView 能接到的部分
      // （上下控制条区域、画面之外的留白）。
      // 两个通道合起来，用户在任何位置滚轮都能调音量。
      onWheel={(e) => {
        // ## 弹层里的滚动要留给弹层自己
        //
        // 这个滚轮处理器挂在播放页根节点上，覆盖整页。弹层
        // （解析线路列表、选集）内容多时需要自己滚动，
        // 但事件冒泡到这里就被 preventDefault + 调音量吃掉了 ——
        // 用户看到的是「滚解析列表，音量却跟着变，列表还不滚」。
        const el = e.target
        // 目标是文本节点时没有 closest，先确认是元素
        if (el instanceof Element && (el.closest('.psheet') || el.closest('.epp'))) return
        e.preventDefault()
        // 向上滚=变大（deltaY < 0）
        const delta = e.deltaY < 0 ? 5 : -5
        void cmd('volume', Math.min(volMaxRef.current, Math.max(0, volumeRef.current + delta)))
      }}
    >
      {/*
        原生 mpv 画面将精确覆盖这个矩形：保持纯黑、无子内容。

        ## 为什么要有上下安全区
        mpv 是**原生子窗口**，永远画在 WebView2 之上 ——
        任何 HTML 元素（包括 z-index 极高的控制条）都不可能盖住它。
        如果把 slot 做成 inset:0，mpv 就会铺满整页，
        结果上方返回按钮和下方进度条全被遮住，用户甚至无法退出播放页。

        slot 的上下 inset 在 CSS 里按实测的控制条高度设定。
      */}
      {/*
        ## 双引擎画面区

        - `engine === 'builtin'`：<video> 直接渲染在 WebView 里。
          控件层天然叠在它上面，点击/拖动/全屏全部是普通 Web 行为，
          不存在原生窗口盖住 UI 的问题。
        - `engine === 'mpv'`：回落方案。<div id="mpv-slot"> 只是给
          原生 mpv 子窗口用的「占位矩形」，本身必须保持空、纯黑。
      */}
      {engine === 'builtin' ? (
        <div className="player__stage">
          {/* ## 解析中不要挂 VideoEngine
              历史续播拿到的是源站剧集标识，要先 play() 换直链。
              这段时间 playUrl 还是空串 —— 如果照旧挂上 <video src="">
              它会立刻报「无法解码」，误触发自动回退 mpv
              （用户看到的就是「续播就提示内置无法解码」）。
              所以解析期间只显示占位，拿到直链再挂。
              详情页进来时 needResolve=false，直接就是直链，不受影响。 */}
          {resolving && !playUrl ? (
            <div className="player__ve-hint u-dim">正在获取播放地址…</div>
          ) : (
            // 注意：走到这里才挂 VideoEngine。排查拖动/黑屏时若 effect 日志
            // 一直不出现，先看是不是 resolving 卡在 true —— 那界面其实
            // 一直停在「正在获取播放地址…」，根本没挂播放器。
            <VideoEngine
              // 内置内核只认 asset 协议加载本地文件：如果进入时是 mpv（file://）
              // 或其它原因拿到 file://，这里按目标内核归一化（网络流原样返回）。
              url={localUrlForTarget(playUrl, 'builtin')}
              isLive={isLive}
              headers={streamHeaders}
              contentType={streamContentType}
              onState={handleVeState}
              onFallback={handleVeFallback}
              onEnded={handleVeEnded}
              onReady={handleVeReady}
              // fillMode 打开时 cover（铺满但裁边），关闭时 contain（完整留黑边）。
              // 默认关闭：宁可有黑边也不切画面。
              className={fillMode ? 've__video--fill' : undefined}
              // 画质增强：内置内核只有 CSS filter 可用。滤镜直接加在 <video>
              // 本身而不是外层 .player__stage 容器上 —— 给父容器加 filter 会
              // 强制建立独立合成层，在某些 WebView2 / 显卡驱动组合下会让视频帧
              // 合成失败（只剩声音）；只作用于 video 元素更稳妥。
              style={
                qualityOn
                  ? { filter: 'saturate(1.18) contrast(1.08) brightness(1.03)' }
                  : undefined
              }
            />
          )}
          {/* ## 试看提示
              哔哩对未登录用户只给几十秒的试看片，但接口上报的时长
              仍是正片长度 —— 不提示的话用户看到的是「进度条 29 分钟、
              20 秒就播完」，会以为播放器坏了。
              这里把真实情况讲清楚，并说明会员片需要登录。 */}
          {streamPreview && !resolving ? (
            <div className="player__preview-tip" role="status">
              会员片试看片段 · 完整正片需在哔哩登录会员账号
            </div>
          ) : null}
        </div>
      ) : (
        <div
          ref={slotRef}
          id="mpv-slot"
          className={['player__slot', fullscreen ? 'player__slot--full' : '']
            .filter(Boolean)
            .join(' ')}
        />
      )}

      {/* 弹幕层：压在画面之上、控制条之下。
          必须在两个内核分支**之后**渲染，才能盖住画面；
          且 pointer-events 为 none（见 CSS），不会挡住播放器交互。 */}
      <DanmakuLayer
        items={dmItems}
        positionMs={pos}
        paused={paused}
        visible={dmOn && !liveFromCtx}
        scale={dmScale}
        opacity={dmOpacity}
        areaRatio={dmArea}
        speed={dmSpeed}
      />

      {/* 选集面板：从右侧滑出 */}
      <EpisodePanel
        open={epPanelOpen}
        episodes={episodes}
        current={curEp?.name ?? ctx?.episodeName}
        onPick={(i) => gotoEpisode(i)}
        onClose={() => setEpPanelOpen(false)}
        onMouseEnter={clearPanelHideTimer}
        onMouseLeave={schedulePanelHide}
      />

      {/* ── 功能弹层：片头片尾 / 换源 / 解析 / 弹幕 ──
          统一由一个 panel 状态控制，保证同一时刻只显示一个。
          悬停离开浮层 600ms 后自动收起（用户要求「悬停隐藏」）：
          鼠标移回浮层会取消计时，正常操作不受影响。 */}
      {panel !== '' ? (
        <div
          className="psheet"
          role="dialog"
          aria-modal="false"
          onMouseEnter={clearPanelHideTimer}
          onMouseLeave={schedulePanelHide}
        >
          <div
            className={[
              'psheet__box',
              panel === 'channels' ? 'psheet__box--channels' : '',
            ]
              .filter(Boolean)
              .join(' ')}
          >
            <header className="psheet__head">
              <span className="psheet__title">
                {panel === 'channels'
                  ? '换台'
                  : panel === 'skip'
                    ? '片头片尾'
                    : panel === 'switch'
                      ? '手动换源'
                      : panel === 'parse'
                        ? '解析线路'
                        : panel === 'engine'
                          ? '播放内核'
                          : '弹幕'}
              </span>
              <button
                type="button"
                className="psheet__close"
                onClick={() => setPanel('')}
                aria-label="关闭"
              >
                ✕
              </button>
            </header>

            <div className="psheet__body">
              {panel === 'channels' && liveFromCtx ? (
                <LiveChannelPanel
                  groups={ctx?.liveGroups ?? []}
                  currentId={liveChannelId}
                  busy={liveSwitching}
                  onPick={(ch) => void switchLiveChannel(ch)}
                />
              ) : null}

              {panel === 'skip' ? (
                <SkipSettings
                  intro={introSec}
                  outro={outroSec}
                  onSave={(a, b) => {
                    saveSkip(a, b)
                    setPanel('')
                  }}
                />
              ) : null}

              {panel === 'switch' ? (
                switchBusy ? (
                  <div className="psheet__hint u-dim">正在搜索其他片源…</div>
                ) : switchCands.length === 0 ? (
                  <div className="psheet__hint u-dim">没有找到其他可用片源</div>
                ) : (
                  <div className="psheet__list">
                    {switchCands.map((c, i) => (
                      <button
                        key={`${c.siteKey}-${i}`}
                        type="button"
                        className="psheet__item"
                        onClick={() => applySwitch(c)}
                      >
                        <span className="u-ellipsis">{c.siteName}</span>
                        <span className="psheet__meta u-dim">{c.episodeName}</span>
                      </button>
                    ))}
                  </div>
                )
              ) : null}

              {panel === 'parse' ? (
                <ParseSettings
                  parses={parses}
                  current={parseIdx}
                  onPick={(i) => {
                    setParseIdx(i)
                    setPanel('')
                    const name = i >= 0 ? parses[i]?.name || `解析 ${i + 1}` : '自动'
                    toast(`解析线路：${name}`, 'info')
                  }}
                />
              ) : null}

              {panel === 'engine' ? (
                <div className="psheet__form">
                  <p className="psheet__hint u-dim">
                    选择播放内核。默认内置（点击暂停、拖进度、全屏更顺），
                    解码失败时自动切 mpv；播放中切换会接着当前进度。
                  </p>
                  <button
                    type="button"
                    className={['psheet__opt', engine === 'mpv' ? 'is-on' : ''].join(' ')}
                    onClick={() => {
                      if (engine === 'mpv') {
                        setPanel('')
                        return
                      }
                      engineExplicitRef.current = true
                      setPlayerEngine('mpv')
                      setEngine('mpv')
                      setPanel('')
                      toast('已切换到 mpv 解码', 'info')
                    }}
                  >
                    <span className="psheet__opt-label">mpv</span>
                    <span className="psheet__opt-desc u-dim">
                      自带解码器 · H.265 / AV1 / 私有协议都能放
                    </span>
                  </button>
                  <button
                    type="button"
                    className={['psheet__opt', engine === 'builtin' ? 'is-on' : ''].join(' ')}
                    onClick={() => {
                      if (engine === 'builtin') {
                        setPanel('')
                        return
                      }
                      engineExplicitRef.current = true
                      setPlayerEngine('builtin')
                      setEngine('builtin')
                      setPanel('')
                      toast('已切换到内置解码', 'info')
                    }}
                  >
                    <span className="psheet__opt-label">内置</span>
                    <span className="psheet__opt-desc u-dim">
                      WebView 原生 &lt;video&gt; · 默认内核 · 交互最顺
                    </span>
                  </button>
                </div>
              ) : null}

              {panel === 'danmaku' ? (
                <div className="psheet__form">
                  {/* 开关放在面板最上面：一个按钮管全部弹幕设置，
                      控制条上就不用挤第二个按钮 */}
                  <button
                    type="button"
                    className={['dmset__toggle', dmOn ? 'is-on' : ''].join(' ')}
                    onClick={() => {
                      const next = !dmOn
                      setDmOn(next)
                      if (next) toast(dmBusy ? '正在加载弹幕…' : '弹幕已开启', 'info')
                      else toast('弹幕已关闭', 'info')
                    }}
                  >
                    <span>{dmOn ? '弹幕已开启' : '弹幕已关闭'}</span>
                    <span className="dmset__toggle-ind">{dmOn ? '点击关闭' : '点击开启'}</span>
                  </button>

                  {/* ── 显示调节 ──
                      弹幕最常见的抱怨是「太大/太亮/挡字幕」，所以三个
                      最常用的维度做成滑杆，边调边看效果。 */}
                  <div className="dmset">
                    <label className="dmset__row">
                      <span className="dmset__label">字号</span>
                      <input
                        className="dmset__range"
                        type="range"
                        min={0.7}
                        max={2}
                        step={0.1}
                        value={dmScale}
                        onChange={(e) => setDmScale(Number(e.target.value))}
                        onKeyDown={(e) => e.stopPropagation()}
                      />
                      <span className="dmset__val">{dmScale.toFixed(1)}x</span>
                    </label>
                    <label className="dmset__row">
                      <span className="dmset__label">透明度</span>
                      <input
                        className="dmset__range"
                        type="range"
                        min={0.2}
                        max={1}
                        step={0.05}
                        value={dmOpacity}
                        onChange={(e) => setDmOpacity(Number(e.target.value))}
                        onKeyDown={(e) => e.stopPropagation()}
                      />
                      <span className="dmset__val">{Math.round(dmOpacity * 100)}%</span>
                    </label>
                    <div className="dmset__row">
                      <span className="dmset__label">区域</span>
                      <div className="dmset__seg">
                        {[
                          { v: 0.25, t: '顶部' },
                          { v: 0.5, t: '上半' },
                          { v: 1, t: '全屏' },
                        ].map((o) => (
                          <button
                            key={o.v}
                            type="button"
                            className={['dmset__segbtn', dmArea === o.v ? 'is-on' : ''].join(' ')}
                            onClick={() => setDmArea(o.v)}
                          >
                            {o.t}
                          </button>
                        ))}
                      </div>
                    </div>
                    <label className="dmset__row">
                      <span className="dmset__label">速度</span>
                      <input
                        className="dmset__range"
                        type="range"
                        min={0.5}
                        max={2}
                        step={0.1}
                        value={dmSpeed}
                        onChange={(e) => setDmSpeed(Number(e.target.value))}
                        onKeyDown={(e) => e.stopPropagation()}
                      />
                      <span className="dmset__val">{dmSpeed.toFixed(1)}x</span>
                    </label>
                  </div>

                  {dmBusy ? (
                    <div className="psheet__hint u-dim">正在加载弹幕…</div>
                  ) : dmCands.length === 0 ? (
                    <div className="psheet__hint u-dim">没有搜到弹幕</div>
                  ) : (
                    <div className="psheet__list">
                      {dmCands.slice(0, 30).map((c) => (
                        <button
                          key={c.episodeId}
                          type="button"
                          className="psheet__item"
                          onClick={() => {
                            void (async () => {
                              try {
                                const b = await danmakuFetch(c.episodeId, c.mirror)
                                setDmItems(b.items)
                                setPanel('')
                                toast(`已切换弹幕源（${b.items.length} 条）`, 'ok')
                              } catch (e) {
                                toast(errText(e), 'error')
                              }
                            })()
                          }}
                        >
                          <span className="u-ellipsis">{c.animeTitle}</span>
                          <span className="psheet__meta u-dim">{c.episodeTitle}</span>
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              ) : null}
            </div>
          </div>
        </div>
      ) : null}

      <div
        className={[
          'player__chrome',
          uiVisible ? '' : 'player__chrome--hidden',
          isLive ? 'player__chrome--live' : '',
        ]
          .filter(Boolean)
          .join(' ')}
      >
        <div className="player__top">
          <Focusable
            id="player-back"
            group="chrome"
            className="player__icon-btn"
            // 两级退出：全屏先退全屏，窗口态才停播回详情页
            onActivate={exitPlayer}
            ariaLabel="返回"
          >
            <IconBack size={22} />
          </Focusable>
          {/*
            标题：片名 · 集数 · 分辨率。
            三段用不同字重区分层级，分辨率最轻（它是辅助信息）。
            数据来自 ctx（播放上下文）+ 内置内核的 videoWidth/Height。
          */}
          <span className="player__title u-ellipsis">
            {headTitle || state?.title || '正在播放'}
          </span>
          {isLive ? <span className="player__live-badge">LIVE</span> : null}
          {/*
            右上角当前时间。
            播放页是沉浸场景，用户很容易忘了时间；控制条已经有时长/进度，
            但那是「影片时间」而不是「现实时间」，两者容易混。
          */}
          <span className="player__clock" aria-label="当前时间">
            {clock}
          </span>
        </div>

        <div className="player__bottom">
          {/*
            ## 进度条：按「有没有真实时长」决定，而不是按 isLive

            原来这里是 `{!isLive ? <进度条/> : null}`，于是所有从直播页
            进来的源都拿不到进度条。但用户手上的直播源里有一批其实是
            **点播内容**（单个 mp4 / 有限时长的 m3u8），它们完全能拖 ——
            一刀切按 isLive 隐藏，用户就只能从头看到尾，很别扭。

            改成看 `durForUi`：真直播（流式 m3u8）时长是 NaN/0，
            进度条本来也没意义，此时不显示；有点播时长的直播源
            则照常显示并可拖动。
          */}
          {!isLive || durForUi > 0 ? (
            <div className="player__progress">
              <span className="player__time">{fmt(dragging ?? pendingSeek ?? pos)}</span>
              {/*
                进度条用「拖动时本地值、松手才 seek」的方式。

                ## 为什么不能直接受控于播放状态
                `value={pos}` 是受控的：拖动时 React 立刻用旧的 pos 把滑块
                拽回原位，用户感觉「拖不动」。而且 onChange 每移动一像素就发
                一次 seek，mpv 在缓冲期间会把后续请求丢掉 —— 两个原因叠加，
                表现就是「进度条完全没反应」。
              */}
              <input
                className="player__range"
                type="range"
                min={0}
                max={Math.max(1, durForUi)}
                step={1}
                style={
                  {
                    '--p': `${Math.max(0, Math.min(100, ((dragging !== null ? dragging : pendingSeek !== null ? pendingSeek : Math.min(pos, Math.max(1, durForUi))) / Math.max(1, durForUi)) * 100))}%`,
                  } as React.CSSProperties
                }
                value={
                  dragging !== null
                    ? dragging
                    : pendingSeek !== null
                      ? pendingSeek
                      : Math.min(pos, Math.max(1, durForUi))
                }
                onPointerDown={(e) => {
                  const el = e.currentTarget as HTMLInputElement
                  // 指针捕获：拖出控件外（快速甩到屏幕边缘）也能持续收到事件
                  try {
                    el.setPointerCapture(e.pointerId)
                  } catch {
                    /* 某些环境不支持 pointer capture，忽略 */
                  }
                  const v = Number(el.value)
                  draggingRef.current = v
                  setDragging(v)
                  seekPendingRef.current = v
                  // 新一轮拖动：作废上一轮 pendingSeek 的兜底计时；用户手动定位，
                  // 正在进行的续播重试立即让路（userSeekSeqRef）。
                  userSeekSeqRef.current += 1
                  pendingSeekMetaRef.current = null
                  setPendingSeek(null)
                  // 指针可能在进度条**外面**松开（快速拖到边缘再抬手），
                  // 那样 input 的 onPointerUp 不触发 → dragging 卡住、
                  // 滑块永远不再跟随播放进度。这里统一定稿。
                  const finish = () => {
                    const cur = draggingRef.current
                    draggingRef.current = null
                    // 取消拖动中尚未触发的快速 seek：否则松手后 150ms 它才发，
                    // 用负值（absolute+keyframes）把刚定稿的精确位置又改成关键帧位置。
                    if (seekTimerRef.current !== null) {
                      window.clearTimeout(seekTimerRef.current)
                      seekTimerRef.current = null
                    }
                    if (cur !== null) {
                      setPendingSeek(cur)
                      void cmd('seek', cur).catch(() => {})
                      seekPendingRef.current = null
                    }
                    setDragging(null)
                    // 拖动/点击结束后把焦点从进度条移走：原生 range 保焦时方向键会被
                    // 按 step=1ms 微调「原地打转」。onKey 已兜底放行播放器快捷键，
                    // 这里同时去掉焦点环，焦点回到播放器默认控制。
                    try {
                      el.blur()
                    } catch {
                      /* 忽略 */
                    }
                    window.removeEventListener('pointerup', finish, true)
                    window.removeEventListener('pointercancel', finish, true)
                    window.removeEventListener('lostpointercapture', finish, true)
                  }
                  window.addEventListener('pointerup', finish, true)
                  window.addEventListener('pointercancel', finish, true)
                }}
                onInput={(e) => {
                  const v = Number((e.currentTarget as HTMLInputElement).value)
                  if (draggingRef.current !== null) {
                    draggingRef.current = v
                    setDragging(v)
                    seekPendingRef.current = v
                    // 拖动中：节流发快速 seek（跳关键帧），落点不精确但跟得上
                    scheduleFastSeek()
                  }
                }}
                onChange={(e) => {
                  // 键盘（方向键）或直接点击也会走这里：没在拖动就精确 seek。
                  // 同时设置 pendingSeek 顶住显示，避免松手/按键瞬间滑块弹回旧值。
                  const v = Number(e.currentTarget.value)
                  if (draggingRef.current === null) {
                    userSeekSeqRef.current += 1
                    pendingSeekMetaRef.current = null
                    setPendingSeek(v)
                    void cmd('seek', v)
                  }
                }}
                onPointerUp={() => {
                  // 收尾统一由 onPointerDown 里注册的全局 finish 处理
                  // （鼠标可能在进度条外松开，这里不再重复实现一遍，
                  //   避免两处各自 setPendingSeek 造成状态打架）。
                }}
                aria-label="播放进度"
              />
              <span className="player__time">{fmt(durForUi)}</span>
            </div>
          ) : null}

          <div className="player__controls">
            {/* ## 上下集把播放键夹在中间
                顺序：上一集 → 播放/暂停 → 下一集。
                这样「切集」和「播放」在视觉上是一组，
                中间那个最常用的按钮落在最容易点到的位置，
                也符合电视端遥控器的通行排布（左右切集、中间确认）。 */}
            {!isLive && episodes.length > 1 ? (
              <Focusable
                id="player-prev-ep"
                group="chrome"
                className="player__icon-btn"
                disabled={epIdx <= 0}
                onActivate={() => prevEp()}
                ariaLabel="上一集"
                title="上一集"
              >
                <IconPrev size={20} />
              </Focusable>
            ) : null}

            <Focusable
              id="player-toggle"
              group="chrome"
              className="player__icon-btn player__icon-btn--lg"
              onActivate={() => void cmd('toggle')}
              ariaLabel={paused ? '播放' : '暂停'}
            >
              {paused ? <IconPlay size={24} /> : <IconPause size={24} />}
            </Focusable>

            {/* 直播专属：换台面板。点播不渲染此按钮，也不会打开 channels 面板。 */}
            {liveFromCtx ? (
              <Focusable
                id="player-live-channels"
                group="chrome"
                className={['player__icon-btn', panel === 'channels' ? 'is-on' : ''].join(' ')}
                onActivate={() => {
                  setEpPanelOpen(false)
                  setPanel((p) => (p === 'channels' ? '' : 'channels'))
                }}
                ariaLabel="换台"
                title="换台"
              >
                <IconLive size={20} />
              </Focusable>
            ) : null}

            {!isLive && episodes.length > 1 ? (
              <Focusable
                id="player-next-ep"
                group="chrome"
                className="player__icon-btn"
                disabled={epIdx < 0 || epIdx + 1 >= episodes.length}
                onActivate={() => nextEp()}
                ariaLabel="下一集"
                title="下一集"
              >
                <IconNext size={20} />
              </Focusable>
            ) : null}

            {/* 重播：从头再放当前这一集（不换集） */}
            {!isLive ? (
              <Focusable
                id="player-replay"
                group="chrome"
                className="player__icon-btn"
                onActivate={() => replay()}
                ariaLabel="重播"
                title="从头重播"
              >
                <IconReplay size={20} />
              </Focusable>
            ) : null}

            <Focusable
              id="player-mute"
              group="chrome"
              className="player__icon-btn"
              onActivate={() => void cmd('mute')}
              ariaLabel={muted ? '取消静音' : '静音'}
            >
              {muted || volume === 0 ? <IconMute size={20} /> : <IconVolume size={20} />}
            </Focusable>
            {/* 截图：截当前画面区存成 PNG（不含控制条） */}
            <Focusable
              id="player-shot"
              group="chrome"
              className="player__icon-btn"
              onActivate={() => void takeShot()}
              ariaLabel="截图"
            >
              <IconCamera size={20} />
            </Focusable>

            <input
              className="player__volume"
              type="range"
              min={0}
              // 上限随内核：内置 100（video.volume ≤ 1.0）、mpv 130。
              // 写死 130 时内置内核的实际值顶多到 100，滑块永远差一截拉不到头。
              max={volMax}
              style={
                {
                  '--p': `${Math.max(0, Math.min(100, ((muted ? 0 : volume) / Math.max(1, volMax)) * 100))}%`,
                } as React.CSSProperties
              }
              value={muted ? 0 : volume}
              onChange={(e) => void cmd('volume', Number(e.target.value))}
              aria-label="音量"
            />

            <div className="player__spacer" />

            {/* mpv 原生窗口在拖动进度条 / 精确 seek 等待落位期间没有自己的缓冲提示。
                控制坞位于 WebView 可见安全区（不会被 mpv 子窗口盖住）；
                放在右侧按钮组前，只压缩 spacer，不挤动控件位置。 */}
            {engine === 'mpv' && (dragging !== null || pendingSeek !== null) ? (
              <div className="player__buf-hint" role="status" aria-live="polite">
                <span className="player__buf-spin" aria-hidden="true" />
                <span>正在缓冲…</span>
              </div>
            ) : null}

            {/* ── 点播专属增强功能（直播时不显示） ── */}
            {!isLive ? (
              <>
                {/* 选集：集数多时用面板比「下一集」快得多。
                    兜底详情还在拉时（历史/收藏入口）也显示按钮，
                    只是标记为加载中，别让按钮闪没了又出现。 */}
                {episodes.length > 0 || epsLoading ? (
                  <Focusable
                    id="player-eplist"
                    group="chrome"
                    className={['player__icon-btn', epPanelOpen ? 'is-on' : ''].join(' ')}
                    onActivate={() => {
                      // 互斥：打开选集就关掉功能面板，避免两个浮层叠在一起
                      setPanel('')
                      setEpPanelOpen((v) => !v)
                    }}
                    ariaLabel={epsLoading && episodes.length === 0 ? '选集（加载中）' : '选集'}
                    title={epsLoading && episodes.length === 0 ? '选集（加载中…）' : '选集'}
                  >
                    <IconList size={20} />
                  </Focusable>
                ) : null}

                {/* 弹幕开关 */}
                <Focusable
                  id="player-danmaku"
                  group="chrome"
                  className={['player__icon-btn', dmOn ? 'is-on' : ''].join(' ')}
                  onActivate={() => { setEpPanelOpen(false); setPanel((p) => (p === 'danmaku' ? '' : 'danmaku')) }}
                  ariaLabel={`弹幕设置：${dmOn ? '已开启' : '已关闭'}`}
                  title={dmOn ? '弹幕设置（已开启）' : '弹幕设置（已关闭）'}
                >
                  <IconDanmaku size={20} />
                </Focusable>

                {/* 画质增强已移出本区块：直播也要有，见下方独立按钮 */}

                {/* 片头片尾 */}
                <Focusable
                  id="player-skip"
                  group="chrome"
                  className={[
                    'player__icon-btn',
                    introSec > 0 || outroSec > 0 ? 'is-on' : '',
                  ].join(' ')}
                  onActivate={() => { setEpPanelOpen(false); setPanel((p) => (p === 'skip' ? '' : 'skip')) }}
                  ariaLabel="片头片尾设置"
                  title={
                    introSec > 0 || outroSec > 0
                      ? `片头 ${introSec}s · 片尾 ${outroSec}s`
                      : '片头片尾跳过'
                  }
                >
                  <IconSkip size={20} />
                </Focusable>

                {/* 手动换源 */}
                <Focusable
                  id="player-switch-src"
                  group="chrome"
                  className="player__icon-btn"
                  onActivate={() => void openSwitchPanel()}
                  ariaLabel="手动换源"
                  title="手动换源"
                >
                  <IconSwitch size={20} />
                </Focusable>

                {/* 解析线路 */}
                <Focusable
                  id="player-parse"
                  group="chrome"
                  className="player__icon-btn"
                  onActivate={() => { setEpPanelOpen(false); setPanel((p) => (p === 'parse' ? '' : 'parse')) }}
                  ariaLabel="解析线路"
                  title="解析"
                >
                  <IconParse size={20} />
                </Focusable>
              </>
            ) : null}

            {/*
              画质增强（臻彩）。
              
              ## 为什么放在这里而不是点播专属区
              
              它原来被 `{!isLive ? …}` 包着，直播时**整个按钮都不渲染** ——
              用户切到直播频道就找不到臻彩增强了。
              但 mpv 的 `--vf` 滤镜链对直播流同样有效，内置内核的
              CSS filter 也一样，没有理由只给点播用。
              
              所以挪到内核切换按钮旁边，点播直播共用，
              状态存在 localStorage（`mediahub.player.qualityOn.v1`），
              换集、换源、重启应用都能记住。
            */}
            {/* 2026-12-23：臻彩/画质增强按钮只在「内置内核」显示；mpv 内核下隐藏它
                （mpv 的 vf 滤镜链实际效果不稳定，用户要求 mpv 下不要显示该按钮）。 */}
            {engine === 'builtin' ? (
              <Focusable
                id="player-quality"
                group="chrome"
                className={['player__icon-btn', qualityOn ? 'is-on' : ''].join(' ')}
                onActivate={() => {
                  const next = !qualityOn
                  setQualityOnPersisted(next)
                  // 内置内核走 CSS filter（mpv 下不显示此按钮，无需下发）。
                  if (engine === 'builtin') {
                    void cmd('quality', next ? 1 : 0)
                  }
                  // 2026-12-23：按用户要求取消臻彩/画质增强的切换提示（不再弹 toast，
                  // 也不再显示悬停 title「臻彩画质增强」）；开关状态仍通过按钮高亮体现。
                }}
                ariaLabel={`画质增强：${qualityOn ? '开' : '关'}`}
              >
                <IconSparkle size={20} />
              </Focusable>
            ) : null}

            {/* 播放内核切换：控制条只显示图标，点开后在浮层里选择 mpv / 内置 */}
            <Focusable
              id="player-engine"
              group="chrome"
              className={['player__icon-btn', engine === 'mpv' ? 'is-on' : ''].join(' ')}
              onActivate={() => {
                setEpPanelOpen(false)
                setPanel((p) => (p === 'engine' ? '' : 'engine'))
              }}
              ariaLabel={`播放内核：${engine === 'builtin' ? '内置' : 'mpv'}（点击切换）`}
              title={`播放内核：${engine === 'builtin' ? '内置' : 'mpv'}（点击切换）`}
            >
              <IconDecode size={20} />
            </Focusable>

            <Focusable
              id="player-fullscreen"
              group="chrome"
              className="player__icon-btn"
              onActivate={() => applyFullscreen(!fullscreenRef.current)}
              ariaLabel="全屏"
            >
              <IconFullscreen size={20} />
            </Focusable>
          </div>
        </div>
      </div>
    </div>
  )
}

function fmt(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '00:00'
  const total = Math.floor(ms / 1000)
  const h = Math.floor(total / 3600)
  const m = Math.floor((total % 3600) / 60)
  const s = total % 60
  const p = (n: number) => String(n).padStart(2, '0')
  return h > 0 ? `${h}:${p(m)}:${p(s)}` : `${p(m)}:${p(s)}`
}

/** 右上角时钟：HH:mm（24 小时制，与系统标题栏一致） */
function fmtClock(d: Date): string {
  const p = (n: number) => String(n).padStart(2, '0')
  return `${p(d.getHours())}:${p(d.getMinutes())}`
}

/** 读一个数值偏好（弹幕字号/透明度/区域都用它）。 */
function readNumPref(key: string, fallback: number, min: number, max: number): number {
  try {
    const raw = localStorage.getItem(key)
    if (!raw) return fallback
    const n = Number(raw)
    if (!Number.isFinite(n)) return fallback
    return Math.min(max, Math.max(min, n))
  } catch {
    return fallback
  }
}

/** 写一个数值偏好。失败静默（隐私模式 / 配额满都不影响观看）。 */
function writeNumPref(key: string, value: number): void {
  try {
    localStorage.setItem(key, String(value))
  } catch {
    /* 忽略 */
  }
}

/** 片头片尾设置：两个数字输入 + 保存。 */
function SkipSettings({
  intro,
  outro,
  onSave,
}: {
  intro: number
  outro: number
  onSave: (intro: number, outro: number) => void
}) {
  const [a, setA] = useState(String(intro || ''))
  const [b, setB] = useState(String(outro || ''))
  const num = (v: string) => {
    const n = Number.parseInt(v, 10)
    return Number.isFinite(n) && n > 0 && n < 3600 ? n : 0
  }
  return (
    <div className="psheet__form">
      <p className="psheet__hint u-dim">
        填秒数即可自动跳过。留空或填 0 表示不跳过。
        设置会记住，下次播放同一部片自动生效。
      </p>
      <label className="psheet__row">
        <span>片头</span>
        <input
          className="psheet__input"
          type="text"
          inputMode="numeric"
          placeholder="秒"
          value={a}
          onChange={(e) => setA(e.target.value.replace(/[^\d]/g, ''))}
          onKeyDown={(e) => e.stopPropagation()}
        />
        <span className="u-dim">秒</span>
      </label>
      <label className="psheet__row">
        <span>片尾</span>
        <input
          className="psheet__input"
          type="text"
          inputMode="numeric"
          placeholder="秒"
          value={b}
          onChange={(e) => setB(e.target.value.replace(/[^\d]/g, ''))}
          onKeyDown={(e) => e.stopPropagation()}
        />
        <span className="u-dim">秒</span>
      </label>
      <button
        type="button"
        className="btn btn--primary psheet__submit"
        onClick={() => onSave(num(a), num(b))}
      >
        保存
      </button>
    </div>
  )
}

/** 解析线路选择。 */
function ParseSettings({
  parses,
  current,
  onPick,
}: {
  parses: import('../lib/types').ParseSpec[]
  current: number
  onPick: (index: number) => void
}) {
  // type 语义（TVBox 约定）
  const typeLabel = (t: number) =>
    t === 0 ? '网页' : t === 1 ? '接口' : '直跳'
  return (
    <div className="psheet__form">
      <p className="psheet__hint u-dim">
        源给出的是播放页（而不是直链）时，需要经解析接口转成真实流地址。
        下面是本订阅作者提供的解析服务，共 {parses.length} 个。
      </p>

      {/* 自动：不指定接口，由播放器自己嗅探 */}
      <button
        type="button"
        className={['psheet__opt', current < 0 ? 'is-on' : ''].join(' ')}
        onClick={() => onPick(-1)}
      >
        <span className="psheet__opt-label">自动解析</span>
        <span className="psheet__opt-desc u-dim">
          不指定接口，由播放器自己从页面里嗅探真实地址
        </span>
      </button>

      {parses.length === 0 ? (
        <div className="psheet__hint u-dim">
          这个订阅没有提供解析接口。如果播放失败，可以试试换个片源。
        </div>
      ) : (
        parses.map((p, i) => (
          <button
            key={`${p.url}-${i}`}
            type="button"
            className={['psheet__opt', current === i ? 'is-on' : ''].join(' ')}
            onClick={() => onPick(i)}
            title={p.url}
          >
            <span className="psheet__opt-label">
              {p.name || `解析 ${i + 1}`}
              <span className="psheet__opt-tag u-dim">{typeLabel(p.type)}</span>
            </span>
            <span className="psheet__opt-desc u-dim u-ellipsis">{p.url}</span>
          </button>
        ))
      )}
    </div>
  )
}
