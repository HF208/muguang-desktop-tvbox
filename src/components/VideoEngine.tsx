// VideoEngine.tsx — 内置 <video> 播放内核（优先），失败时可回落到 mpv。
//
// ## 为什么要有这个
//
// 之前用 mpv 的 **原生子窗口** 嵌入（`--wid`），它永远画在 WebView2 之上。
// 由此派生出一连串没法干净解决的问题：
// - HTML 的进度条 / 返回按钮被 mpv 盖住，只能靠给 slot 留上下安全区
// - 点击、滚轮事件被 mpv 吃掉，得靠 WS_EX_TRANSPARENT 让窗口鼠标穿透
// - 拖动窗口时子窗口重定位导致画面闪烁
// - 视频比例和容器不匹配时 inevitably 留黑边
//
// 把播放交给 `<video>` 后，这些全部变成普通 Web 行为：
// 点击暂停、拖动进度、全屏、铺满，都是浏览器原生能力。
//
// ## 协议支持
//
// | 格式 | 处理方式 |
// |---|---|
// | `.mp4` / `.webm` / 直链 | 直接 `<video src>` |
// | `.m3u8` (HLS) | 原生支持（Safari/部分环境）→ 否则 hls.js |
// | `.ts` / `.flv` | mpegts.js |
//
// H.265 依赖系统解码器：Win10 LTSC 缺 HEVC 扩展时放不了，
// 这时 `onFallback` 会让上层切到 mpv。
import { useCallback, useEffect, useRef, useState } from 'react'
import { proxyRoute, uiLog } from '../lib/ipc'
import './VideoEngine.css'

/**
 * 把播放地址换成「本地代理地址」，让内核能带上 Referer/UA。
 *
 * ## 为什么必须有这一步（哔哩/芒果黑屏的真凶）
 *
 * `<video src>` 与 hls.js 的 `loadSource` 都**无法设置请求头**：
 *
 * - hls.js 的 `xhrSetup` 能设一部分头，但 `Referer` 和 `Cookie` 属于
 *   规范里的 forbidden header —— `setRequestHeader` 会被浏览器静默忽略；
 * - mpegts.js 的 `headers` 配置同样绕不过这个限制；
 * - 原生 `<video src>` 连设置入口都没有。
 *
 * 而哔哩的 CDN（`upos-*.bilivideo.com`）和芒果的 CDN 都**校验 Referer**，
 * 源 `play()` 也一起返回了 `headers: { Referer: "https://www.bilibili.com" }`。
 * 这些头在前端无处安放 → CDN 返回 403 → 用户看到黑屏。
 *
 * 所以交给后端：它在 `127.0.0.1` 起一个小代理，带着那些头去请求真实 CDN，
 * 再把数据流转回给内核。m3u8 里的分片/密钥地址也会被一并改写，
 * 否则分片仍会打到原始域名、仍然 403。
 *
 * 没有头就原样返回（后端也会直接短路），不给普通流多套一层转发。
 */
async function resolvePlayable(url: string, headers?: Record<string, string>): Promise<string> {
  if (!headers || Object.keys(headers).length === 0) return url

  /**
   * ## 源内部代理（`/proxy?do=pan` 等）必须**也**走宿主代理
   *
   * 网盘类源（`PanWebShare` / `PanWebShareHJ` / `AmsPan` 等）的
   * `playerContent` 返回的不是真实文件地址，而是**源自己在 JVM 里起的
   * HTTP 代理**：
   *
   * ```text
   * http://127.0.0.1:9978/proxy?do=pan&type=2&site=quark&shareId=…&fileId=…&fileToken=…
   * header = { "Cookie": "…", "Referer": "…", "User-Agent": "…" }
   * ```
   *
   * 那个 `9978` 端口**只在源 JVM 存活期间有效**，而且取流时源会校验
   * `header` 里的 Cookie/Referer —— 浏览器直接 `<video src>` 请求既发不出
   * 自定义 Cookie，也拿不到分片 Range 语义，表现就是「点播放没反应/黑屏」。
   *
   * 原来这里遇到 `127.0.0.1:` 一律原样返回（避免把普通本机地址多套一层）。
   * 但网盘代理恰恰**需要**宿主补头，所以改成：
   * - 带 headers 的本机地址 → 交给宿主代理（由后端补 Cookie/Referer/UA）；
   * - 不带 headers → 上面第一行已直接返回，行为不变。
   *
   * 注意排除宿主自己的代理端口，避免「代理套代理」自环。
   */
  if (url.startsWith('http://127.0.0.1:') || url.startsWith('http://localhost:')) {
    /**
     * 宿主自己的代理地址形如 `http://127.0.0.1:<宿主端口>/s/<token>`，
     * 判据用路径前缀 `/s/` 足够可靠（源内部代理走的是 `/proxy?do=…`），
     * 这样不必在前端维护「宿主端口」状态，也不会和源端口混淆。
     */
    const isOurProxy = /^http:\/\/(?:127\.0\.0\.1|localhost):\d+\/s\//.test(url)
    if (isOurProxy) return url
    return proxyRoute(url, headers).catch(() => url)
  }

  /**
   * ## 有些 CDN **加了 Referer 反而 403**
   *
   * 实测芒果 4K（`pcvideocmobile-v6.titan.mgtv.com/…m3u8`）：
   *
   * | 请求 | 结果 |
   * |---|---|
   * | 只带 UA | **200，263KB，合法 M3U8** |
   * | 加 `Referer: https://www.mgtv.com/` | **403** |
   *
   * 它用的是 `arange`/`pm` 这套令牌鉴权，Referer 属于「多余的坏头」。
   * 而哔哩的 `bilivideo.com` 恰好相反：**没有 Referer 就是 403**。
   *
   * 所以不能一刀切地给所有流补头 —— 必须按域名判断谁需要。
   * 判错的代价是「本来能播的被我们弄成 403」，比不补更糟。
   */
  const host = (() => {
    try {
      return new URL(url).hostname.toLowerCase()
    } catch {
      return ''
    }
  })()
  const needsReferer = /(?:^|\.)(?:bilivideo\.com|bilivideo\.cn|hdslb\.com)$/.test(host)
  if (!needsReferer) {
    /**
     * ## MPD（DASH 清单）**必须**走代理——这是拖动进度能用的前提
     *
     * 实测哔哩 4K 的 MPD（解析站托管，如 `nm.4688888.xyz/cache/mpd/xxx.mpd`）
     * 用的是 **SegmentBase + indexRange** 单文件方案：
     *
     * ```xml
     * <SegmentBase indexRange="933-4380">
     *   <Initialization range="0-932"/>
     * </SegmentBase>
     * ```
     *
     * 意思是「整个视频是一个文件，靠 HTTP Range 去读索引和片段」。
     * 于是**拖动进度条 = 发一系列 Range 请求**。直连时会出现：
     *
     *   · 没带 Referer → 源站 403，dash.js 拿不到数据一直重试；
     *   · 跨域 Range 请求被 CORS 拦 → 同上；
     *
     * 表现就是「能播，但一拖进度条就卡住不动」。
     *
     * 走本地代理后：Referer 由服务端补、Range 原样透传、同一源无 CORS 问题，
     * 拖动才正常。芒果那种「加了 Referer 反而 403」的于 MPD 不适用
     * （芒果走的是 m3u8，不是这条分支）。
     */
    const isDash = /\.mpd(?:$|\?|#)/i.test(url)
    if (!isDash) {
      // 芒果 / 爱优腾 / 其它 CDN 不要动它的请求头，原样直连最稳
      return url
    }
  }
  void uiLog(`[代理] 登记请求：${url.slice(0, 60)} 头=${Object.keys(headers).length}`)
  try {
    const local = await proxyRoute(url, headers)
    void uiLog(`[代理] 登记返回：${(local || '(空)').slice(0, 60)}`)
    return local || url
  } catch (e) {
    // 后端代理不可用（浏览器预览 / 老版本后端）时退回直连：
    // 画面可能因 403 出不来，但至少不是「完全不播」。
    void uiLog(`[代理] 登记失败，退回直连：${String(e).slice(0, 80)}`, 'warn')
    return url
  }
}

/** 播放地址的协议类型 */
export type MediaKind = 'hls' | 'flv' | 'dash' | 'native'

/** 判断该地址应该走哪个解码通道 */
export function classifyMedia(url: string): MediaKind {
  const u = url.split('?')[0].toLowerCase()
  if (u.endsWith('.m3u8')) return 'hls'
  // `.mpd` = DASH 清单。官源订阅里的 4K 解析接口（尘墨4K/牛马4K）
  // 对哔哩返回的就是这个格式，且是**完整 4K 正片**（实测 3840×1640、
  // 时长与正片一致）。没有这条分支，4K 结果会被判成普通直链 →
  // `<video src=mpd>` 完全放不了。
  if (u.endsWith('.mpd')) return 'dash'
  if (u.endsWith('.flv') || u.endsWith('.ts')) return 'flv'
  return 'native'
}

/**
 * 结合源声明的 `contentType` 判断解码通道。
 *
 * ## 为什么不能只看后缀
 *
 * 哔哩官源 `play()` 明确写了 `result["contentType"] = "video/x-flv"`，
 * 但地址是：
 *
 * ```text
 * https://upos-szbyjkm8g1.bilivideo.com/upgcxcode/90/22/…/875212290_da1-1-30080.m4s?…
 * ```
 *
 * 后缀 `.m4s` 不在任何白名单里 → 落到 `native` 分支 → `v.src = url`
 * → Chromium 拿 FLV 解码失败 → 黑屏。
 *
 * 源既然声明了类型，就该信它。声明缺失时再退回看后缀。
 */
function pickKind(url: string, contentType?: string): MediaKind {
  // ## 后缀优先（无歧义），说不清时才看源声明
  const u = url.split('?')[0].toLowerCase()
  if (u.endsWith('.m3u8')) return 'hls'
  if (u.endsWith('.mpd')) return 'dash'
  if (u.endsWith('.flv') || u.endsWith('.ts')) return 'flv'

  // ## 后缀说不清 → 信源声明的 contentType
  //
  // 哔哩官源实测就是这种情况：它给的是 `…_da1-1-30080.flv` 这类地址，
  // 但代理路径带上扩展名之后也可能被 CDN 重定向成无后缀形式，
  // 光看后缀会落到 `native`，把 FLV 直接喂给 `<video>` → 解码失败、黑屏。
  //
  // 源在 `play()` 里明确写了 `contentType: "video/x-flv"`，这是它对自己
  // 输出的描述，比 URL 后缀可信。
  const ct = (contentType ?? '').toLowerCase()
  if (ct.includes('mpegurl') || ct.includes('m3u8')) return 'hls'
  // MPD 的 MIME 是 `application/dash+xml`
  if (ct.includes('dash+xml') || ct.includes('mpd')) return 'dash'
  if (ct.includes('flv') || ct.includes('mp2t') || ct.includes('mpeg-ts')) return 'flv'

  return 'native'
}

export interface VideoEngineHandle {
  play: () => void
  pause: () => void
  toggle: () => void
  seek: (ms: number) => void
  setVolume: (v: number) => void
  setMuted: (m: boolean) => void
  requestFullscreen: () => void
  exitFullscreen: () => void
}

interface VideoEngineProps {
  url: string
  /** 是否直播（不显示进度条、不 seek） */
  isLive: boolean
  /**
   * 播放该流所需的额外请求头（Referer / User-Agent 等）。
   *
   * ## 为什么需要
   *
   * 解析接口返回的 m3u8 常常校验 Referer 和 UA —— 不带就直接 403。
   * 之前这些头没有传递通道，表现为「解析成功但画面全黑」。
   *
   * 内置 `<video>` 无法自定义请求头，所以对需要头的流要走
   * hls.js / fetch 取数据的方式（hls.js 支持 `xhrSetup`）。
   */
  headers?: Record<string, string>
  /**
   * 源声明的媒体类型（`video/x-flv`、`application/x-mpegURL` …）。
   *
   * 哔哩官源给的是 FLV 流，但地址后缀是 `.m4s` —— 只按后缀分流会
   * 把它丢给原生 `<video>`，解码失败、黑屏。声明优先于后缀。
   */
  contentType?: string
  /** 播放/暂停/进度变化回调，供上层同步 UI */
  onState: (s: {
    paused: boolean
    positionMs: number
    durationMs: number
    volume: number
    muted: boolean
    /** 视频原始分辨率（0 表示还没拿到元数据） */
    width: number
    height: number
  }) => void
  /** 内置内核放不了时通知上层回落 mpv */
  onFallback: (reason: string) => void
  /**
   * 这一集**真的播完了**（`<video>` 的 `ended` 事件）。
   *
   * ## 为什么不能靠「位置接近时长」判断
   *
   * 上层原来用 `dur - pos <= 1200` 来推「播完了」，这在三种情况下失灵：
   *
   * 1. **时长拿不到**：直播源、部分 m3u8、流式 mp4 的 `duration` 是
   *    `NaN`/`Infinity`，`dur` 上报 0，减法永远不成立；
   * 2. **时长报错**：试看片、VFR 文件会报一个偏大的值，位置永远追不上；
   * 3. **回调间隔**：`timeupdate` 约 250ms 一次，窗口设窄会整个漏掉。
   *
   * `ended` 是浏览器在播放真正到达末尾时**必定**触发一次的事件，
   * 不受上面任何一条影响。连播应该以它为准。
   */
  onEnded: () => void
  /** 暴露控制句柄 */
  onReady: (h: VideoEngineHandle) => void
  className?: string
  /** 应用到 <video> 上的内联样式（缩放 / 画面比例由播放页控制） */
  style?: React.CSSProperties
}

export function VideoEngine({
  url,
  isLive,
  headers,
  contentType,
  onState,
  onFallback,
  onEnded,
  onReady,
  className,
    style,
}: VideoEngineProps) {
  const videoRef = useRef<HTMLVideoElement | null>(null)
  const hlsRef = useRef<{ destroy: () => void } | null>(null)
  const flvRef = useRef<{ destroy: () => void } | null>(null)
  const [error, setError] = useState('')
  /**
   * 本个「媒体地址」是否已经上报过播完。
   *
   * ## 为什么必须是 ref，而且要在换源时归零（2026-12-25 修本地视频无法连播）
   *
   * 事件监听 effect 的依赖是 `[emit]`（稳定），所以它在整个播放页生命周期里
   * **只挂载一次**。原来这个标记是 effect 内的局部对象 `endedFired = { v: false }`：
   *   · 第 1 集播完 → 置 true → 正常跳第 2 集；
   *   · 第 2 集开始播 → `<video>` 还是同一个元素、监听 effect 没有重跑 →
   *     标记仍是 true → 播完时 `onNativeEnded` / `checkEnded` 直接 return；
   *   · 之后的每一集都不再回调 `onEnded` → 连播只跳一次就停住。
   *
   * 现在改成组件级 ref：挂载解码通道的 effect 每次拿到**新地址**都会重跑，
   * 在它开头把标记归零，保证每一集都能各自上报一次「播完」。
   */
  const endedFiredRef = useRef(false)
  /**
   * 内置内核「有声音无画面」兜底状态。
   *
   * 有些视频轨 WebView2 解不了（典型是 H.265 / AV1 / 10-bit H.264），
   * 但同一条流里的 AAC 音频却能正常解码。此时 `<video>` 不一定会派发
   * `error`：currentTime 照样推进、声音也正常，只是视频帧永远不输出。
   * 仅靠 onErr 的 error 事件不会触发回退 mpv，用户看到的就是黑屏有声。
   *
   * 这里用看门狗在真正起播后观察 4 秒：若播放进度确实在走，却始终
   * 没有视频尺寸 / 没有一帧被提交给合成器，就自动通知上层切 mpv。
   */
  const videoFrameSeenRef = useRef(false)
  const noPictureReportedRef = useRef(false)
  const noPictureTimerRef = useRef<number | null>(null)
  const rvfcHandleRef = useRef<number | null>(null)
  /**
   * 是否正在等待起播/缓冲。
   *
   * 低带宽源（实测 0.07MB/s）下一个分片要下 10–24 秒，
   * 这段时间画面纯黑。不给提示的话用户会以为「切集失败了」，
   * 于是反复点下一集 —— 每次点击都会把正在下载的分片打断重来，
   * 反而更慢。所以缓冲期明确显示出来。
   */
  const [buffering, setBuffering] = useState(false)
  /** 已缓冲的秒数，缓冲提示里显示，让用户看到确实在进展 */
  const [bufSec, setBufSec] = useState(0)

  /**
   * `onEnded` 的 ref 副本。
   *
   * ## 为什么不让 effect 直接依赖它（这是一个真实的血案）
   *
   * 挂载解码通道的那个 effect 一旦重跑，就会 `destroy()` 掉 hls/mpegts
   * 实例并清空 `<video>` 的 src —— 也就是**画面被强制重置**。
   *
   * 而上层的 `onEnded`（连播回调）依赖 `epIdx` / `episodes.length`
   * 这类会随换集变化的值，引用必然频繁变化。把它放进 effect 的依赖
   * 数组，等于「每次换集都把播放器重建一遍」，实测表现就是：
   * 播完不跳下一集，画面变成 `00:00 / 00:00` 停在那里。
   *
   * 用 ref 转一手：effect 只依赖真正影响「怎么解码」的东西
   * （url / headers / contentType），回调怎么变都不重建。
   */
  const onEndedRef = useRef(onEnded)
  onEndedRef.current = onEnded
  /**
   * `onFallback` 的 ref 副本，理由同 `onEndedRef`。
   *
   * 上层这个回调依赖 `toast`/`liveFromCtx`，平时稳定，但只要它变一次
   * 就会重建播放器、把画面重置。用 ref 隔离，effect 只关心解码要素。
   */
  const onFallbackRef = useRef(onFallback)
  onFallbackRef.current = onFallback

  /** 上报当前状态给上层 */
  const emit = useCallback(() => {
    const v = videoRef.current
    if (!v) return
    // `duration` 在换源瞬间 / 流式 HLS 里可能是 NaN/Infinity，一律归 0
    // （旧代码 Number.isFinite(NaN)=false → 0；保持）。另外夹掉微小负值。
    const durMs = Number.isFinite(v.duration) ? Math.max(0, Math.round(v.duration * 1000)) : 0
    const posMs = Number.isFinite(v.currentTime) ? Math.max(0, Math.round(v.currentTime * 1000)) : 0
    onState({
      paused: v.paused,
      positionMs: posMs,
      durationMs: durMs,
      volume: Math.round(v.volume * 100),
      muted: v.muted,
      // videoWidth/Height 是**源视频的真实像素尺寸**，
      // 不是播放器窗口大小 —— 标题栏要显示的正是前者
      width: v.videoWidth || 0,
      height: v.videoHeight || 0,
    })
  }, [onState])

  // 挂载对应的解码通道
  useEffect(() => {
    // 第一道岗：如果这条都不打，说明 effect 压根没跑
    // （url 没变 / 组件没渲染），问题在上游 setState 而不是解码。
    void uiLog(
      `[引擎] effect 触发 url=${(url || '(空)').slice(0, 55)} 有video元素=${!!videoRef.current}`,
    )
    const v = videoRef.current
    if (!v || !url) {
      void uiLog(`[引擎] effect 提前返回：video=${!!v} url=${!!url}`, 'warn')
      return
    }

    let disposed = false
    // 新地址 = 新的一集：允许这一集再次上报「播完」（连播靠它驱动下一集）。
    endedFiredRef.current = false
    // 新地址重新开始「是否出过画面」的检测；上一集的结果不能带到下一集
    videoFrameSeenRef.current = false
    noPictureReportedRef.current = false
    if (noPictureTimerRef.current !== null) {
      window.clearTimeout(noPictureTimerRef.current)
      noPictureTimerRef.current = null
    }
    if (rvfcHandleRef.current !== null) {
      try {
        ;(
          v as HTMLVideoElement & { cancelVideoFrameCallback?: (handle: number) => void }
        ).cancelVideoFrameCallback?.(rvfcHandleRef.current)
      } catch {
        /* 忽略 */
      }
      rvfcHandleRef.current = null
    }
    setError('')
    setBuffering(true)
    setBufSec(0)

    // 清理上一次的实例
    hlsRef.current?.destroy()
    hlsRef.current = null
    flvRef.current?.destroy()
    flvRef.current = null

    const setup = async () => {
      try {
        // ## 先换成「本地代理地址」
        //
        // 需要 Referer/UA 的流（哔哩、芒果、部分解析接口给的 m3u8）
        // 必须走后端代理，否则内核发出的请求不带那些头 → CDN 403 → 黑屏。
        // 详见 resolvePlayable 的注释。
        const playUrl = await resolvePlayable(url, headers)
        if (disposed) return
        const kind = pickKind(playUrl, contentType)
        // 记下「引擎实际要加载的地址和通道」。连播换集后若这条日志出现
        // 而画面不动，问题就在解码通道；若这条日志都没有，说明
        // url 根本没变 —— 那是上游 setState 的问题。
        void uiLog(
          `[引擎] 挂载 kind=${kind} 头=${Object.keys(headers ?? {}).length} url=${playUrl.slice(0, 70)}`,
        )

        /*
         * 诊断：把「最终拿到的地址 / 走的通道 / 有几个头」写进 DOM。
         *
         * 「解析成功却黑屏」这类问题必须先分清是哪一环：
         * 地址选错、通道选错、还是请求头没带上。
         * 这一步能一次给出答案，避免反复猜。
         * 排查完应移除（见文件末尾的清理说明）。
         */

        if (kind === 'hls') {
          /**
           * ## 不要用 canPlayType 判断原生 HLS
           *
           * WebView2（Chromium 内核）对 `application/vnd.apple.mpegurl`
           * 返回 **"maybe"**，但实际**完全放不了** HLS ——
           * 实测走原生分支后 `readyState` 一直是 0、`duration` 为 null，
           * 画面永远黑屏。
           *
           * 正确做法：只要 hls.js 说支持，就用 hls.js。
           * 它通过 MSE（Media Source Extensions）喂数据，这是 Chromium
           * 真正能解码 HLS 的途径。
           */
          const Hls = (await import('hls.js')).default
          if (disposed) return
          if (!Hls.isSupported()) {
            onFallbackRef.current('当前环境不支持 HLS（缺少 MSE）')
            return
          }
          /**
           * ## 缓冲策略要迁就「长分片」的源
           *
           * 实测源（Telegram CDN 转存的 m3u8）：
           * - 分片时长 10–16 秒（TARGETDURATION 18）
           * - 单个分片 1.0–2.3 MB，码率约 1.3 Mbps
           * - CDN 实测吞吐 3.6 Mbps（≈2.6 倍余量，带宽够）
           *
           * 也就是说：**不是带宽不够，而是等一个「长分片」下完才出画**。
           * 分片有 10–16 秒，hls.js 至少要拿到并解析完首个分片
           * 才有 `loadedmetadata`（时长/分辨率/首帧），这段时间纯黑。
           *
           * 默认配置在这个场景下的具体毛病：
           * 1. `maxBufferLength: 20` ≈ 1.3 个分片，勉强够起播但没有余量，
           *    起播后缓冲见底就频繁 waiting → 「卡顿」；
           * 2. `fragLoadingTimeOut` 默认 20s，而单分片在慢速时可能
           *    要 20s+ 才下完，会被判超时丢弃重下 → 「反复重试才出画」；
           * 3. 默认只串行下载，2.6 倍余量吃不满。
           *
           * 因此按「先稳定出画，再持续追帧」配置。
           */
          const hls = new Hls({
            // 起播门槛与追帧目标：留足 2 个分片的余量，
            // 让播放不会一下就把缓冲吃空（1 个分片时极易卡）。
            maxBufferLength: 30,
            maxMaxBufferLength: 90,
            // 首帧优先：允许在起播阶段就预取后续分片，缩短等待
            startFragPrefetch: true,
            // 一次多拉几个分片：带宽有余量（2.6x），并发能明显压缩等待
            maxBufferSize: 60 * 1000 * 1000,
            // worker 解析，避免主线程被 TS 拼接阻塞（卡顿的常见来源之一）
            enableWorker: true,
            lowLatencyMode: false,
            // 码率探测初值给足，别让 ABR 误判带宽不足而降质/卡住
            abrEwmaDefaultEstimate: 1_500_000,
            // 分片下载超时：慢速下单个长分片可能 20s+，给足余量
            fragLoadingTimeOut: 90_000,
            fragLoadingMaxRetry: 6,
            fragLoadingRetryDelay: 800,
            fragLoadingMaxRetryTimeout: 12_000,
            // 追帧更积极：宁可略超前缓冲，也不要在临界点反复 waiting
            maxStarvationDelay: 8,
            maxLoadingDelay: 12,
            // 清单/关卡也要容错
            manifestLoadingTimeOut: 20_000,
            manifestLoadingMaxRetry: 4,
            manifestLoadingRetryDelay: 600,
            levelLoadingTimeOut: 20_000,
            levelLoadingMaxRetry: 4,
            // ## 给 m3u8 / 分片请求带自定义头
            //
            // 解析接口给出的流常常校验 Referer/UA（不带就 403）。
            // hls.js 的所有请求都走 xhrSetup，在这里统一注入最省事。
            //
            // 注意：只合并调用方给的，不硬塞默认 UA —— 浏览器不允许
            // JS 改 User-Agent（属于 forbidden header），写了也会被忽略。
            xhrSetup: (xhr: XMLHttpRequest, _url: string) => {
              for (const [k, v] of Object.entries(headers ?? {})) {
                // `User-Agent` / `Cookie` 是浏览器禁止 JS 设置的头，
                // setRequestHeader 会抛错或静默忽略。这里预先跳过，
                // 免得一个头失败把整批设置中断。
                if (/^(user-agent|cookie)$/i.test(k)) continue;
                try {
                  xhr.setRequestHeader(k, v)
                } catch {
                  /* 个别头不被允许就跳过，不影响其余 */
                }
              }
            },
          })
          hls.loadSource(playUrl)
          hls.attachMedia(v)
          hls.on(
            Hls.Events.ERROR,
            (
              _e: unknown,
              data: { fatal?: boolean; type?: string; details?: string; reason?: string },
            ) => {
              if (data?.fatal) {
                const detail = `${data.type || '?'}/${data.details || '?'}`
                onFallbackRef.current(`HLS 失败：${detail}`)
              }
            },
          )
          hlsRef.current = hls
          return
        }

        // ## DASH（`.mpd`）：官源 4K 的唯一格式
        //
        // 实测「官源」订阅里能出 4K 的解析接口（尘墨4K / 牛马4K）对哔哩
        // 返回的都是 MPD：
        //
        // ```json
        // { "type": "mpd", "quality": "4K 超高清",
        //   "url": "https://nm.4688888.xyz/cache/mpd/xxx.mpd",
        //   "Referer": "https://www.bilibili.com/" }
        // ```
        //
        // 而 `<video src=xxx.mpd>` **完全放不了** —— 浏览器不认识 MPD
        // 这个容器描述格式，它只认具体的媒体流。必须用 dash.js 走 MSE
        // 把音视频两条轨拼起来（MPD 里 video 和 audio 是两个独立 m4s）。
        //
        // dash.js 体积不小（min 版约 830KB），所以**按需动态 import**：
        // 只有真的碰到 MPD 才加载，普通 m3u8/mp4 用户不付这个代价。
        if (kind === 'dash') {
          const mod = await import('dashjs')
          if (disposed) return
          const dashjs = (mod as unknown as { default?: unknown }).default ?? mod
          const MediaPlayer = (dashjs as {
            MediaPlayer: () => {
              initialize: (
                view: HTMLMediaElement,
                source: string,
                autoPlay: boolean,
              ) => void
              on: (ev: string, cb: (e: unknown) => void) => void
              reset: () => void
              destroy?: () => void
            }
          }).MediaPlayer
          if (!MediaPlayer) {
            void uiLog('[DASH] 模块里找不到 MediaPlayer 导出', 'error')
            onFallbackRef.current('DASH 播放器不可用')
            return
          }
          void uiLog('[DASH] MediaPlayer 已取得，开始初始化')
          const player = MediaPlayer()
          void uiLog('[DASH] player 创建完成')
          player.on('error', (e: unknown) => {
            const msg = (e as { error?: { message?: string } })?.error?.message || '未知错误'
            void uiLog(`[DASH] 错误：${msg}`, 'error')
            onFallbackRef.current(`DASH 失败：${msg}`.slice(0, 80))
          })
          /**
           * ## 为什么要监听这些事件
           *
           * 「拖进度条卡死」可能断在好几个环节，光看界面分不出来：
           *
           *   · `manifestLoaded` 没触发 → 连 MPD 都没取到（代理/地址问题）
           *   · `streamInitialized` 没触发 → 解析清单失败（Profile 不兼容）
           *   · `seeking`/`seeked` 成对但 `playing` 不来 → 数据没到（Range 403）
           *   · `playbackWaiting` 长时间不结束 → 缓冲/带宽问题
           *   · `fragmentLoadingCompleted` 有大量重试 → 分片请求失败
           *
           * 这些是 dash.js 的公开事件，比猜界面状态可靠得多。
           */
          for (const ev of [
            'manifestLoaded',
            'streamInitialized',
            'playbackPlaying',
            'playbackPaused',
            'playbackSeeking',
            'playbackSeeked',
            'playbackWaiting',
            'playbackStalled',
            'bufferStateChanged',
            'fragmentLoadingCompleted',
            'fragmentLoadingFailed',
            'canPlay',
            'playbackMetaDataLoaded',
          ]) {
            // 逐个包 try：某些事件名在特定版本里不存在时 `on` 会抛错，
            // 一旦抛在这个循环里，后面的 updateSettings / initialize
            // 就全都不会执行 —— 正是之前「只到 player 创建完成」的原因。
            try {
              player.on(ev, () => void uiLog(`[DASH] ${ev}`))
            } catch (e) {
              void uiLog(`[DASH] 注册事件 ${ev} 失败：${String(e).slice(0, 60)}`, 'warn')
            }
          }
          void uiLog('[DASH] 事件注册完毕')
          /**
           * ## dash.js 缓冲参数：**必须用 v5 的键名**
           *
           * 这里踩过一个很隐蔽的坑：项目装的是 dashjs **5.3.0**，
           * 而我一开始按 v4 的键名写（`maxBufferLength` /
           * `maxMaxBufferLength` / `stableBufferTime`）。
           *
           * v5 已经把这三个删了，改成 `bufferTimeDefault` /
           * `bufferTimeAtTopQuality` / `bufferToKeep` 这一套。传旧键名
           * 时 `updateSettings` 直接抛异常，而它就写在 `initialize`
           * **前面** —— 异常打断了初始化，于是 `manifestLoaded`
           * 永远不触发，表现为「地址挂上了但一个请求都不发、画面不动」。
           *
           * v5 的正确键（对照 `index.d.ts` 的 MediaPlayerSettingClass）：
           *
           * | 键 | 含义 |
           * |---|---|
           * | `bufferTimeAtTopQuality` | 最高画质时的目标缓冲（秒）|
           * | `bufferTimeAtTopQualityLongForm` | 长片（>threshold）时同上 |
           * | `bufferToKeep` | 回放时保留的缓冲 |
           * | `bufferTimeDefault` | 一般码率下的目标缓冲 |
           * | `initialBufferLevel` | 起播前先攒多少 |
           * | `longFormContentDurationThreshold` | 判定「长片」的时长门槛 |
           *
           * 实测片源 2103MB / 1456 秒 ≈ 11.6 Mbps，4K 下 12 秒缓冲只有
           * 约 17MB，拖动必然落空；给到 60 秒（约 87MB）才够。
           */
          try {
            const upd = (
              player as unknown as {
                updateSettings?: (o: unknown) => void
              }
            ).updateSettings
            void uiLog(`[DASH] updateSettings 存在=${typeof upd === 'function'}`)
            if (upd) {
              upd.call(player, {
                streaming: {
                  buffer: {
                    fastSwitchEnabled: true,
                    bufferTimeDefault: 60,
                    bufferTimeAtTopQuality: 60,
                    bufferTimeAtTopQualityLongForm: 90,
                    bufferToKeep: 20,
                    initialBufferLevel: 8,
                    longFormContentDurationThreshold: 600,
                    stallThreshold: 0.3,
                  },
                },
              })
            }
            void uiLog('[DASH] 缓冲设置已应用')
          } catch (e) {
            // 设置失败不能耽误播放：记一条再继续，绝不能让异常
            // 冒出去把后面的 initialize 挡掉（那正是之前的 bug）。
            void uiLog(`[DASH] 应用缓冲设置失败：${String(e).slice(0, 80)}`, 'warn')
          }
          void uiLog(`[DASH] 调用 initialize，源=${playUrl.slice(0, 70)}`)
          try {
            player.initialize(v, playUrl, true)
            void uiLog('[DASH] initialize 返回（未抛异常）')
          } catch (e) {
            void uiLog(`[DASH] initialize 抛异常：${String(e).slice(0, 120)}`, 'error')
            onFallbackRef.current(`DASH 初始化失败：${String(e).slice(0, 60)}`)
            return
          }
          // 与 hls 一样保存销毁句柄，换源时先清理
          hlsRef.current = { destroy: () => player.reset() }
          return
        }

        if (kind === 'flv') {
          const mpegts = (await import('mpegts.js')).default
          if (disposed) return
          if (!mpegts.isSupported()) {
            onFallbackRef.current('当前环境不支持 FLV/TS 解码')
            return
          }
          const player = mpegts.createPlayer(
            { type: kind === 'flv' ? 'flv' : 'mpegts', url: playUrl, isLive },
            {
              enableWorker: true,
              lazyLoad: false,
              stashInitialSize: 128,
              // 自定义头：代理地址不需要，但直连时（例如直播源要 Referer）
              // 这里是唯一的注入通道。
              headers: headers ?? {},
            },
          )
          player.attachMediaElement(v)
          player.load()
          player.on(mpegts.Events.ERROR, () => {
            onFallbackRef.current('FLV/TS 解析失败')
          })
          flvRef.current = player
          return
        }

        // 直链：交给浏览器
        v.src = playUrl
      } catch (e) {
        if (!disposed) onFallbackRef.current(String(e).slice(0, 80))
      }
    }

    void setup()

    return () => {
      disposed = true
      hlsRef.current?.destroy()
      hlsRef.current = null
      flvRef.current?.destroy()
      flvRef.current = null
      try {
        v.removeAttribute('src')
        v.load()
      } catch {
        /* 忽略 */
      }
    }
  }, [url, isLive, headers, contentType])

  // 把控制句柄交给上层
  useEffect(() => {
    const v = videoRef.current
    if (!v) return
    const handle: VideoEngineHandle = {
      play: () => void v.play().catch(() => {}),
      pause: () => v.pause(),
      toggle: () => {
        if (v.paused) void v.play().catch(() => {})
        else v.pause()
      },
      seek: (ms) => {
        if (!Number.isFinite(v.duration)) return
        v.currentTime = Math.max(0, Math.min(ms / 1000, v.duration))
      },
      setVolume: (vol) => {
        v.volume = Math.max(0, Math.min(1, vol / 100))
        v.muted = v.volume === 0
      },
      setMuted: (m) => {
        v.muted = m
      },
      requestFullscreen: () => {
        void v.requestFullscreen?.().catch(() => {})
      },
      exitFullscreen: () => {
        if (document.fullscreenElement) void document.exitFullscreen().catch(() => {})
      },
    }
    onReady(handle)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // 事件绑定：状态变化、错误
  useEffect(() => {
    const v = videoRef.current
    if (!v) return
    const rvfcVideo = v as HTMLVideoElement & {
      requestVideoFrameCallback?: (cb: () => void) => number
      cancelVideoFrameCallback?: (handle: number) => void
    }
    const hasRvfc = typeof rvfcVideo.requestVideoFrameCallback === 'function'

    /** 注册一次「首帧已提交给合成器」监听（Chromium 支持 rVFC）。 */
    const requestFrameProbe = () => {
      if (!hasRvfc || rvfcHandleRef.current !== null) return
      if (videoFrameSeenRef.current || noPictureReportedRef.current) return
      try {
        rvfcHandleRef.current = rvfcVideo.requestVideoFrameCallback!(() => {
          rvfcHandleRef.current = null
          videoFrameSeenRef.current = true
        })
      } catch {
        rvfcHandleRef.current = null
      }
    }

    /**
     * 起播后开始监测「声音在放但画面没出」。
     *
     * - 必须实际在播放（未暂停 / 未结束 / 无 error），且 4 秒内 currentTime
     *   至少前进 0.25 秒，排除起播慢和纯缓冲；
     * - 有视频尺寸 ≠ 一定有画面：若 Chromium 支持 rVFC，还要求至少提交过
     *   一帧；不支持 rVFC 时退回用 videoWidth/Height === 0 判断。
     * - 只上报一次，避免反复 toast；上层切到 mpv 后组件会卸载。
     */
    const armNoPictureWatchdog = () => {
      if (noPictureReportedRef.current || noPictureTimerRef.current !== null) return
      if (v.paused || v.ended || v.error) return
      const startPos = v.currentTime
      noPictureTimerRef.current = window.setTimeout(() => {
        noPictureTimerRef.current = null
        if (noPictureReportedRef.current || v.paused || v.ended || v.error) return
        const progressed = v.currentTime - startPos
        // 4 秒才走了不到 0.25 秒 = 在缓冲 / 卡住，不是「有声无画面」
        if (progressed < 0.25) return
        const w = v.videoWidth || 0
        const h = v.videoHeight || 0
        let decodedFrames = -1
        try {
          decodedFrames = v.getVideoPlaybackQuality().totalVideoFrames
        } catch {
          decodedFrames = -1
        }
        const noVideoTrack = w === 0 || h === 0
        const noPresentedFrame = hasRvfc && !videoFrameSeenRef.current
        if (noVideoTrack || noPresentedFrame) {
          noPictureReportedRef.current = true
          const detail =
            `分辨率 ${w}x${h}，已解码帧 ${decodedFrames >= 0 ? decodedFrames : '未知'}，` +
            `进度 +${progressed.toFixed(1)}s`
          void uiLog(`[引擎] 检测到有声无画面（${detail}），自动切换 mpv`, 'warn')
          onFallbackRef.current('只有声音没有画面（视频轨未能解码或画面未输出）')
        }
      }, 4000)
    }

    const onTime = () => emit()
    const onMeta = () => {
      emit()
      requestFrameProbe()
      // 自动开播（浏览器允许时）
      void v.play().catch(() => {})
    }
    const onErr = () => {
      const code = v.error?.code
      // 1=ABORTED 2=NETWORK 3=DECODE 4=SRC_NOT_SUPPORTED
      if (code === 3 || code === 4) {
        const msg = code === 4 ? '格式不受支持（可能是 H.265）' : '解码失败'
        setError(msg)
        onFallbackRef.current(msg)
      }
    }
    /**
     * 缓冲状态上报。
     *
     * `waiting` 在有画面之后也可能是「卡顿」（追不上），
     * 所以缓冲提示分两种文案：还没出过画 → 「正在缓冲」，
     * 出过画后再卡 → 「缓冲中」。
     */
    const onWaiting = () => {
      setBuffering(true)
      updateBuf()
    }
    const onPlaying = () => {
      setBuffering(false)
      emit()
      requestFrameProbe()
      armNoPictureWatchdog()
    }
    const updateBuf = () => {
      try {
        const b = v.buffered
        // 取包含当前播放位置的那一段缓冲末尾，减去当前位置 = 还能连续播多久
        let ahead = 0
        for (let i = 0; i < b.length; i++) {
          if (b.start(i) <= v.currentTime + 0.5 && b.end(i) >= v.currentTime) {
            ahead = b.end(i) - v.currentTime
            break
          }
        }
        if (ahead > 0 || b.length > 0) setBufSec(Math.max(0, Math.round(ahead)))
      } catch {
        /* buffered 不可读时忽略 */
      }
    }
    /**
     * 播完兜底检测。
     *
     * ## 为什么 `ended` 事件还不够
     *
     * 实测两条通道的行为不一样：
     *
     * | 通道 | 播完时是否派发 `ended` |
     * |---|---|
     * | 原生 `<video src=mp4>` | 会 |
     * | hls.js（MSE） | 会（它监听媒体元素的 ended，见其 MEDIA_ENDED 注释） |
     * | **mpegts.js（FLV/TS）** | **不会** —— 它整个包里没有任何 ended 处理 |
     *
     * 所以 FLV/TS 源播完时 `ended` 永远不触发，连播必然失效。
     * 这里在 `timeupdate` 里补一道判断：位置到达已知时长末尾、
     * 且确实在推进，就当作播完。
     *
     * 判据刻意保守（要求 `duration` 是有限正数 + 播放中 + 距末尾
     * 不到 1 秒），不会误判成「播完」去跳集。
     */
    const checkEnded = () => {
      if (endedFiredRef.current) return
      if (v.paused) return
      const d = v.duration
      if (!Number.isFinite(d) || d <= 0) return
      if (d - v.currentTime <= 1) {
        endedFiredRef.current = true
        onEndedRef.current()
      }
    }

    const onProg = () => {
      updateBuf()
      // 缓冲不足 2 秒就认为随时会卡，提前亮提示
      if (v.readyState < 3 && !v.paused) setBuffering(true)
    }

    /** 原生 `ended`：与兜底互斥，避免同一次播完触发两遍 */
    const onNativeEnded = () => {
      if (endedFiredRef.current) return
      endedFiredRef.current = true
      onEndedRef.current()
    }

    v.addEventListener('timeupdate', onTime)
    // 兜底检测挂在 timeupdate 上：mpegts.js（FLV/TS）不派发 ended，
    // 只能靠位置推到末尾来判定。见 checkEnded 的说明。
    v.addEventListener('timeupdate', checkEnded)
    v.addEventListener('durationchange', onTime)
    // ## 拖动进度条后必须立刻回报新位置（2026-12-24）
    //
    // 原来只监听 timeupdate（约 250ms 一次，且部分源/暂停态下不按时发），
    // `video.currentTime = target` 之后要等下一个 timeupdate 才 emit：
    // 前端 pendingSeek 等的就是 pos 追上目标，等不到就一直显示旧值/到时弹回。
    // seeking 时 currentTime 已经是目标值，seeked 是真正落点；两者都 emit。
    // emptied：换源/load() 清空旧媒体时立刻把旧时长/旧位置清零。
    v.addEventListener('seeking', onTime)
    v.addEventListener('seeked', onTime)
    v.addEventListener('emptied', onTime)
    v.addEventListener('play', onTime)
    v.addEventListener('pause', onTime)
    v.addEventListener('loadedmetadata', onMeta)
    // HLS/m3u8 的分辨率要等第一个分片解析完才知道，
    // 浏览器会在尺寸确定时抛 `resize`。不监听的话
    // 标题栏会一直停在「加载中」，或者显示 0x0。
    v.addEventListener('resize', onTime)
    v.addEventListener('error', onErr)
    // 音量/静音变化必须监听：否则 setVolume 改完 DOM 后
    // onState 不触发，上层 veState.volume 停留在旧值，
    // 音量滑块弹回原位、键盘连按也基于旧值累加 —— 表现为「调音量没反应」。
    v.addEventListener('volumechange', onTime)
    // 缓冲可见性：waiting/playing 成对，progress 里持续刷新剩余缓冲
    v.addEventListener('waiting', onWaiting)
    v.addEventListener('playing', onPlaying)
    v.addEventListener('canplay', onPlaying)
    v.addEventListener('progress', onProg)
    // 换源瞬间把缓冲提示亮起来，别让用户对着黑屏猜
    v.addEventListener('loadstart', onWaiting)
    // ## `ended`：播完的唯一可靠信号
    //
    // 上层靠这个做自动连播。它比「位置接近时长」可靠得多 ——
    // 后者在 duration 拿不到（直播/流式 m3u8）或报错（试看片）时
    // 永远不成立，这正是「所有站点都不能连播」的原因。
    v.addEventListener('ended', onNativeEnded)
    return () => {
    if (noPictureTimerRef.current !== null) {
      window.clearTimeout(noPictureTimerRef.current)
      noPictureTimerRef.current = null
    }
    if (rvfcHandleRef.current !== null) {
      try {
        rvfcVideo.cancelVideoFrameCallback?.(rvfcHandleRef.current)
      } catch {
        /* 忽略 */
      }
      rvfcHandleRef.current = null
    }
    v.removeEventListener('timeupdate', onTime)
    v.removeEventListener('timeupdate', checkEnded)
    v.removeEventListener('durationchange', onTime)
    v.removeEventListener('seeking', onTime)
    v.removeEventListener('seeked', onTime)
    v.removeEventListener('emptied', onTime)
      v.removeEventListener('play', onTime)
      v.removeEventListener('pause', onTime)
      v.removeEventListener('loadedmetadata', onMeta)
      v.removeEventListener('resize', onTime)
      v.removeEventListener('error', onErr)
      v.removeEventListener('volumechange', onTime)
      v.removeEventListener('waiting', onWaiting)
      v.removeEventListener('playing', onPlaying)
      v.removeEventListener('canplay', onPlaying)
      v.removeEventListener('progress', onProg)
      v.removeEventListener('loadstart', onWaiting)
      v.removeEventListener('ended', onNativeEnded)
    }
    // 依赖里**不放** `onEnded`：它用 ref 转发，见 onEndedRef 的说明。
    // 放进来会导致每次换集都重建播放器（画面被重置）。
  }, [emit])

  return (
    <>
      <video
        ref={videoRef}
        className={['ve__video', className].filter(Boolean).join(' ')}
          style={style}
        // 内联播放，iOS/部分 WebView 需要
        playsInline
        // 不显示浏览器自带控件：进度条/按钮由我们自己的 UI 绘制
        controls={false}
        // 点画面暂停由上层处理（这里不绑 click，避免和控件冲突）
      />
      {/* 缓冲提示：低带宽源首帧要等十几秒，必须有可见反馈，
          否则用户会反复点「下一集」打断正在下载的分片。 */}
      {buffering && !error ? (
        <div className="ve__buf" aria-live="polite">
          <span className="ve__buf-spin" aria-hidden="true" />
          <span className="ve__buf-text">
            {bufSec > 0 ? `缓冲中… 已就绪 ${bufSec}s` : '正在缓冲…'}
          </span>
        </div>
      ) : null}
      {error ? <div className="ve__err u-dim">{error}</div> : null}
    </>
  )
}
