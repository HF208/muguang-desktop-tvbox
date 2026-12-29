// 前端与 Rust 主控之间的唯一通道。
//
// 关键设计：**非 Tauri 环境（纯浏览器 `pnpm dev`）自动降级为 mock**，
// 这样 UI 可以脱离 Rust 独立开发与视觉验收——本项目大量工作是界面，
// 这条降级路径能省掉大量"为了看一眼界面去编译 Rust"的时间。

import { invoke, convertFileSrc } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type {
  AppInfo,
  Detail,
  DiscoverSection,
  EpgProgram,
  GpuInfo,
  IpcError,
  Item,
  LiveGroup,
  LiveProbeReport,
  LiveSource,
  LiveSourceReport,
  LogLine,
  PlayUrl,
  PlayerState,
  ProbeResult,
  Rect,
  RefreshReport,
  SearchPage,
  Site,
  Snapshot,
  Subscription,
  Weather,
  WeatherCity,
} from './types'

/** 是否运行在 Tauri 壳内。 */
export const inTauri = (): boolean =>
  typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window

/** 统一调用入口：把 Rust 的结构化错误原样抛给调用方。 */
async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!inTauri()) {
    return mock<T>(cmd, args)
  }
  try {
    return await invoke<T>(cmd, args)
  } catch (e) {
    // Rust 侧 Error 会被序列化为 {code, message}
    if (typeof e === 'object' && e !== null && 'code' in e) {
      throw e as IpcError
    }
    throw { code: 'IPC', message: String(e) } satisfies IpcError
  }
}

function subscribe<T>(event: string, cb: (payload: T) => void): () => void {
  if (!inTauri()) return () => {}
  let un: UnlistenFn | undefined
  let disposed = false
  void listen<T>(event, (e) => cb(e.payload)).then((fn) => {
    if (disposed) fn()
    else un = fn
  })
  return () => {
    disposed = true
    un?.()
  }
}

// ───────────────────────── 基础信息 ─────────────────────────

export const appInfo = () => call<AppInfo>('app_info')

/**
 * 订阅窗口几何变化（移动/缩放）。
 *
 * 后端在 `WindowEvent::Moved | Resized` 时 emit `window:geometry`。
 *
 * ## 为什么需要
 * 拖动窗口只改变**屏幕位置**、不改变尺寸。前端只监听 `resize` 和
 * ResizeObserver 时完全收不到通知，mpv 子窗口就停在旧坐标上，
 * 画面和 WebView 错位 —— 表现为「拖一下窗口，上下控制条就没了」。
 *
 * 返回取消订阅函数。
 */
export const onWindowGeometry = (cb: () => void) => subscribe('window:geometry', cb)

/**
 * 真正把**窗口**设为全屏（Windows 的 F11 效果，铺满整个屏幕）。
 *
 * 只改 CSS 让播放区变大是不够的 —— 窗口本身没变，画面仍停在窗口内部。
 */
export const setWindowFullscreen = (on: boolean) =>
  call<void>('set_window_fullscreen', { on })

/**
 * 读取窗口**真实**的全屏状态。
 *
 * 前端的 `fullscreen` 状态是乐观副本，和真实窗口之间有几百 ms 的
 * 过渡期。退出播放时的分级判断（先退全屏 / 再回详情页）必须以这里
 * 的值为准，否则会出现「全屏下按返回直接跳详情页」。
 */
export const getWindowFullscreen = () => call<boolean>('get_window_fullscreen')

/**
 * 通知后端：前端首帧已经画好。
 * 后端收到后立即停止「启动期窗口兜底」——之后用户点最小化不会再被弹回来。
 */
export const uiReady = () => call<void>('ui_ready')

/** 标题栏「最小化」：走后端命令（多一条日志），失败时标题栏自行回退到窗口 API。 */
export const windowMinimize = () => call<void>('window_minimize')

// ───────────────────────── 订阅 ─────────────────────────

export const listSubscriptions = () => call<Subscription[]>('list_subscriptions')

export const addSubscription = (spec: string, name?: string) =>
  call<Subscription>('add_subscription', { spec, name: name ?? null })

/** 修改订阅名称（空串取消命名）。 */
export const renameSubscription = (id: string, name: string) =>
  call<Subscription>('rename_subscription', { id, name })

export const refreshSubscription = (id: string) =>
  call<RefreshReport>('refresh_subscription', { id })

/** 启用/停用订阅：停用只是不参与合并，配置和快照都保留。 */
export const toggleSubscription = (id: string, enabled: boolean) =>
  call<Subscription>('toggle_subscription', { id, enabled })

/** 设置当前在用的订阅：点播页只展示它的内容 */
export const setActiveSubscription = (id: string) =>
  call<void>('set_active_subscription', { id })

/**
 * 设置某个订阅是否随作者更新自动刷新。
 *
 * 订阅地址指向作者维护的配置，作者会不定期换站点和 jar 地址。
 * 开启后应用启动时会自动检查并跟进（默认开启，间隔 6 小时）。
 */
export const setSubAutoUpdate = (id: string, auto: boolean, intervalMs?: number) =>
  call<Subscription>('set_sub_auto_update', { id, auto, intervalMs })

/** 读取当前在用的订阅 id（空串表示没有） */
export const activeSubscription = () => call<string>('active_subscription')

export const removeSubscription = (id: string) =>
  call<void>('remove_subscription', { id })

// ───────────────────────── 配置视图 ─────────────────────────

export const snapshot = () => call<Snapshot>('snapshot')

/** 当前天气。取不到返回 null（天气只是点缀，不弹错） */
export const weatherNow = () => call<Weather | null>('weather_now')

/**
 * 重新定位并刷新天气。
 *
 * 后端会清缓存后重走「系统定位 → IP 兜底」。
 * 若用户已手动指定城市，则直接沿用该城市（不再自动定位）。
 */
export const weatherRelocate = () =>
  call<Weather | null>('weather_relocate')

/**
 * 搜索城市（设置页「手动指定城市」用）。
 *
 * ## 为什么需要
 *
 * 开代理 / VPN / TUN 后**系统定位和 IP 定位会同时失真**：实测用户在
 * 芜湖（31.35, 118.43），两者双双返回德国 Falkenstein（50.48, 12.36，
 * Hetzner 机房）。这种网络环境下任何自动定位都不可靠，只能让用户自己指定。
 */
export const weatherSearchCity = (keyword: string) =>
  call<WeatherCity[]>('weather_search_city', { keyword })

/**
 * 设置手动天气城市（`null` = 恢复自动定位）。
 *
 * 保存后立即清缓存重取，标题栏马上能看到变化。
 */
export const weatherSetCity = (city: WeatherCity | null) =>
  call<Weather | null>('weather_set_city', { city })

/** 发现页：豆瓣热门 / 实时电视剧 / 实时综艺 / 热门动画 */
export const discoverFeed = () => call<DiscoverSection[]>('discover_feed')

/**
 * 取豆瓣海报，返回可直接喂给 `<img src>` 的 data URL。
 *
 * 必须走后端：豆瓣图床有 Referer 防盗链且不返回 CORS 头，
 * WebView 里 `fetch()` 一定失败，`<img>` 又发不出自定义头。
 */
export const fetchImage = (url: string, referer?: string) =>
  call<string>('fetch_image', { url, referer: referer ?? null })

// ───────────────────────── 点播 ─────────────────────────

/** 源首页内容（homeContent）。点播页首次进入用它铺海报墙。 */
export const siteHome = (siteKey: string) =>
  call<SiteHomePage>('site_home', { siteKey })

/** 取某个站点的某个分类（categoryContent），返回该页条目 */
export const siteCategory = (siteKey: string, tid: string, page = 1) =>
  call<SearchPage>('site_category', { siteKey, tid, page })

export const search = (siteKey: string, key: string, page: number, quick: boolean) =>
  call<SearchPage>('search', { siteKey, key, page, quick })

export const detail = (siteKey: string, id: string) =>
  call<Detail>('detail', { siteKey, id })

/**
 * 取播放地址。
 *
 * `flag` 是剧集标识（详情里的 `episodes[].url`）；`line` 是该集所属的
 * **播放线路名**（`vod_play_from`）。网盘 JAR 源的 `playerContent(flag, id)`
 * 要求第一个参数是线路名（用它判断夸克/UC/百度），第二个参数才是剧集标识；
 * 不传 line 时后端退回旧行为（把剧集标识同时当 flag 与 id），仅兼容老数据。
 */
export const play = (siteKey: string, flag: string, line?: string) =>
  call<PlayUrl[]>('play', { siteKey, flag, line: line ?? null })

/**
 * 把「需要特殊请求头才能播」的地址登记到后端流代理，换回一个本地地址。
 *
 * ## 为什么需要它（哔哩/芒果黑屏的真凶）
 *
 * 内置内核是 WebView2 里的 `<video>`，而 **`<video src>` 无法设置请求头**：
 * Referer 由浏览器自动填、User-Agent 改不了、Cookie 没有通道。
 *
 * 哔哩/芒果的 CDN 直链**全部校验 Referer**，源 `play()` 也一起返回了
 * `headers: { Referer, 'User-Agent' }`，但前端拿到后无处可放 → 403 → 黑屏。
 *
 * 交给后端就好：它在 `127.0.0.1` 上起一个小代理，带那些头去请求真实 CDN，
 * 再把数据流回给 `<video>`。m3u8 里的分片/密钥地址也会被一并改写，
 * 否则分片仍会打到原始域名、仍然 403。
 *
 * `headers` 为空时后端直接返回原地址 —— 没有头就没有代理的意义，
 * 直连更快、也不占内存。
 */
export const proxyRoute = (url: string, headers?: Record<string, string>) =>
  call<string>('proxy_route', { url, headers: headers ?? {} })

// ───────────────────────── 网盘账号（UC / UC TV / 夸克 / 百度） ─────────────────────────

/** 一个网盘的登录状态 */
export interface PanStatus {
  id: string
  name: string
  hint: string
  loginUrl: string
  loggedIn: boolean
  /** 保存时刻（Unix 毫秒），未登录为 0 */
  savedAtMs: number
  /** Cookie 项数（给 UI 一个「有东西」的反馈，不暴露内容） */
  cookieLen: number
}

/**
 * 查询全部网盘登录状态。
 *
 * 只返回「状态」，**不返回 Cookie 内容** —— 凭据只在后端用，
 * 前端拿到也没用，反而会出现在 DOM/日志里。
 */
export const panStatus = () =>
  call<PanStatus[]>('pan_status')

/**
 * 一键登录：弹内嵌窗口，用户登完自动保存 Cookie。
 *
 * 这个调用会**挂到用户登完为止**（最长 5 分钟），所以超时给足。
 * 返回保存后的状态。
 */
export const panLogin = (id: string) =>
  call<PanStatus>('pan_login', { id })

/** 退出登录：删账号 + 删 cookie 文件 */
export const panLogout = (id: string) => call<void>('pan_logout', { id })

/** 重新把已保存的凭据写成 jar 期望的 cookie 文件 */
export const panSyncFiles = () => call<number>('pan_sync_files')

/**
 * 在**应用窗口内**打开站内播放页（芒果这类取不到直链的官源）。
 *
 * ## 和 openExternal 的区别
 *
 * `openExternal` 拉起系统浏览器，用户得在两个程序间来回切 ——
 * 用户明确要求「不能跳到网页播放」，所以那种做法不达标。
 *
 * 这个命令建一个内嵌 Webview 加载站内页，画面留在暮光里。
 *
 * ## 为什么芒果只能这样
 *
 * 芒果取流接口要 `tk2` 签名，而签名由页面里的 honey SDK 在浏览器
 * 环境下算出（依赖 navigator / localStorage / 设备指纹），纯 HTTP
 * 侧复现不了（实测一律 `code=30001 参数错误`）。给它一个真浏览器
 * 环境是最稳的解法。
 */
export const openInWebview = (url: string, title: string) =>
  call<void>('open_in_webview', { url, title })

/**
 * 强制取官方流（解析接口全挂时的兜底）。
 *
 * 播放顺序是「解析站优先、官方兜底」（winbox 的默认策略）：
 * 第三方解析站常能给出完整片甚至 4K，而官方接口在未登录时只给
 * 试看片段。所以正常路径根本不该用官方结果。
 *
 * 只有解析站和嗅探**全部失败**时才调这里 —— 那时能拿到试看片段
 * 也比黑屏强，界面会明确标注「会员片试看片段」。
 */
export const officialStream = (pageUrl: string) =>
  call<{
    url: string
    headers: Record<string, string>
    preview: boolean
    realSecs?: number
    how: string
  }>('official_stream', { pageUrl })

// ───────────────────────── 直播 ─────────────────────────

export const liveGroups = () => call<LiveGroup[]>('live_groups')

export const probe = (channelIds: string[]) => call<ProbeResult[]>('probe', { channelIds })

export const epg = (channelId: string) => call<EpgProgram[]>('epg', { channelId })

/** 当前节目 + 下一期，用于「正在播 / 接下来」展示。 */
export const epgNow = (channelId: string) =>
  call<{ current: EpgProgram | null; next: EpgProgram | null }>('epg_now', { channelId })

/** 加载一份 XMLTV EPG。多份累加，不互相覆盖。 */
export const epgLoad = (spec: string) =>
  call<{ channels: number; programs: number; elapsedMs: number; gbkConverted: boolean }>(
    'epg_load',
    { spec },
  )

export const epgStatus = () =>
  call<{ channels: number; loadedAtMs: number; empty: boolean }>('epg_status')

// ───────────────────────── 运行时资源 ─────────────────────────

export interface AssetStatus {
  mpvReady: boolean
  mpvPath: string
  mpvDir: string
  downloadUrl: string
  note: string
}

export interface DownloadProgress {
  stage: 'downloading' | 'extracting' | 'done' | 'failed'
  percent: number
  received: number
  total: number
  message: string
}

/** 查询播放器是否就绪。发布包默认不含 mpv，首次播放时自动下载。 */
export const assetStatus = () => call<AssetStatus>('asset_status')

/** 手动安装播放器（设置页按钮），进度通过 onAssetProgress 推送。 */
export const assetInstallMpv = () => call<AssetStatus>('asset_install_mpv')

export const onAssetProgress = (cb: (p: DownloadProgress) => void) =>
  subscribe<DownloadProgress>('asset://progress', cb)

/** 解析需要嗅探的播放地址（PlayUrl.parse === 1）。 */
export const resolvePlayUrl = (pageUrl: string, headers: Record<string, string>) =>
  call<{ url: string; strategy: string; headers: Record<string, string> }>('resolve_play_url', {
    pageUrl,
    headers,
  })

/**
 * 用**订阅声明的解析接口**把播放页地址转成真实流地址。
 *
 * ## 这是官源能播的关键
 *
 * 官源（腾讯/爱奇艺/优酷…）给出的剧集地址是网页：
 *   `https://v.qq.com/x/cover/xxx/yyy.html`
 * 必须拼到解析服务后面才能拿到 m3u8/mp4：
 *   `https://jx.xmflv.com/?url=<上面的地址>`
 *
 * 与 `resolvePlayUrl`（纯嗅探）的区别：那个是自己抓网页找流地址，
 * 对需要登录/加密的大站基本无效；本接口是让**专业的解析服务**去处理。
 */
export const resolveByApi = (
  pageUrl: string,
  apiUrl: string,
  apiType: number,
  headers?: Record<string, string>,
) =>
  call<{ url: string; strategy: string; headers: Record<string, string> }>('resolve_by_api', {
    pageUrl,
    apiUrl,
    apiType,
    headers: headers ?? null,
  })

// ───────────────────────── 播放历史与进度 ─────────────────────────

export interface HistoryEntry {
  siteKey: string
  vodId: string
  vodName: string
  pic?: string
  episodeName: string
  episodeUrl: string
  /** 所属播放线路名（TVBox 的 vod_play_from）；老数据可能没有 */
  source?: string
  positionMs: number
  durationMs: number
  updatedAtMs: number
  finished: boolean
}

/** 最近观看（首页"继续观看"用）。 */
export const historyRecent = (limit = 20) => call<HistoryEntry[]>('history_recent', { limit })

/** 查某剧的进度（进详情页时高亮"接着看第12集"）。 */
export const historyGet = (siteKey: string, vodId: string) =>
  call<HistoryEntry | null>('history_get', { siteKey, vodId })

/** 保存进度。播放页周期调用。 */
export const historyRecord = (entry: HistoryEntry) => call<void>('history_record', { entry })

export const historyRemove = (siteKey: string, vodId: string) =>
  call<boolean>('history_remove', { siteKey, vodId })

export const historyClear = () => call<number>('history_clear')

// ───────────────────────── 多源聚合搜索 ─────────────────────────

export interface AggGroup {
  siteKey: string
  siteName: string
  items: Item[]
  elapsedMs: number
}

export interface AggFailed {
  siteKey: string
  siteName: string
  /** timeout | empty | error */
  status: string
  message: string
}

export interface SiteCategory {
  id: string
  name: string
}

export interface SiteHomePage {
  items: Item[]
  categories: SiteCategory[]
  total: number
  elapsedMs: number
}

export interface AggPage {
  groups: AggGroup[]
  failed: AggFailed[]
  totalItems: number
  scannedSources: number
  elapsedMs: number
}

/**
 * 对所有可搜索源并发搜索。慢源不阻塞快源。
 *
 * - `allSubs`：跨全部订阅（false 时只搜当前订阅）
 * - `subId`：只搜指定订阅（优先级最高，用于「一订阅对应一聚合」）
 */
export const searchAggregate = (
  keyword: string,
  quick = false,
  allSubs = false,
  subId?: string,
  queryId?: string,
  forceRefresh = false,
) =>
  call<AggPage>('search_aggregate', {
    keyword,
    quick,
    allSubs,
    subId: subId ?? null,
    queryId: queryId ?? '',
    forceRefresh,
  })

/**
 * 流式搜索结果：每个源一有结果就推送一次。
 *
 * 聚合搜索要摸几十上百个源，最慢的能到 15 秒。若等全部跑完再返回，
 * 用户要盯着骨架屏很久 —— 这正是「搜索太慢」的体感来源。
 * 订阅这个事件就能边搜边显示，快源先出现。
 */
export const onSearchPartial = (
  cb: (g: {
    /** 发起这次搜索时带上来的请求标识（用于丢弃已过期搜索的迟到推送） */
    queryId?: string
    siteKey: string
    siteName: string
    items: Item[]
    status: string
    message?: string
    elapsedMs: number
  }) => void,
) => subscribe('search://partial', cb)

// ───────────────────────── 下载与自动换源 ─────────────────────────

/** 开始下载一集；进度走 download://progress 事件 */
export const downloadStart = (
  taskId: string,
  url: string,
  filename: string,
  headers: Record<string, string> = {},
) => call<string>('download_start', { taskId, url, filename, headers })

export const downloadCancel = (taskId: string) =>
  call<void>('download_cancel', { taskId })

export const downloadDir = () => call<string>('download_dir')
export const downloadOpenDir = () => call<void>('download_open_dir')

/** 下载进度事件 */
export const onDownloadProgress = (
  cb: (e: {
    taskId: string
    percent: number
    downloaded: number
    total: number
    stage: string
    segmentDone: number
    segmentTotal: number
  }) => void,
) => subscribe('download://progress', cb)

/** 下载结束事件（成功或失败） */
export const onDownloadDone = (
  cb: (e: { taskId: string; ok: boolean; path?: string; error?: string }) => void,
) => subscribe('download://done', cb)

/** 已下载的文件 */
export interface DownloadedFile {
  path: string
  name: string
  size: number
  mtimeMs: number
}

/** 列出下载目录里已完成的文件 */
export const downloadList = () => call<DownloadedFile[]>('download_list')

/** 删除一个已下载文件 */
export const downloadRemove = (path: string) => call<void>('download_remove', { path })

// ───────────────────────── 截图 ─────────────────────────

/**
 * 截取当前播放画面。
 *
 * `crop` 传画面区在窗口客户区里的矩形（客户区 CSS 像素，不含缩放），
 * 这样截出来的图不含标题栏和控制条。
 */
export const screenshotCapture = (crop?: {
  x: number
  y: number
  w: number
  h: number
}) =>
  call<string>(
    'screenshot_capture',
    crop ? { crop } : {},
  )

export const screenshotOpenDir = () => call<void>('screenshot_open_dir')

// ───────────────────────── JAR 依赖检查 ─────────────────────────

/** 一个订阅的 JAR 依赖状态 */
export interface JarStatus {
  subName: string
  subId: string
  /** 原始地址（可能带 ;md5; 后缀） */
  url: string
  /** 缓存文件名（不含 .jar） */
  hash: string
  /** 本地是否就绪 */
  ready: boolean
  size: number
  /** 依赖它的站点数 */
  sites: number
  /**
   * JAR 里是否含 ARM native 库。
   * true 表示「JAR 已下载但含 ARM 代码，桌面 JVM 无法执行」，
   * 重试下载没有意义，需要 CPU 模拟器。
   */
  hasArmNative: boolean
}

/** 检查所有订阅的 JAR 是否就绪 */
export const subsJarStatus = () => call<JarStatus[]>('subs_jar_status')

/** 重新下载某个 JAR，返回字节数 */
export const subsJarFetch = (url: string) =>
  call<number>('subs_jar_fetch', { url })

export interface SwitchCandidate {
  siteKey: string
  siteName: string
  vodId: string
  episodeName: string
}

/** 找换源候选：用片名去其他站点搜 */
export const switchCandidates = (
  vodName: string,
  episodeName: string,
  excludeSite: string,
) => call<SwitchCandidate[]>('switch_candidates', { vodName, episodeName, excludeSite })

// ───────────────────────── 本地视频 ─────────────────────────

export interface LocalMedia {
  path: string
  name: string
  ext: string
  size: number
  /** WebView2 能原生播放（否则该走 mpv） */
  nativePlayable: boolean
}

/** 弹系统文件对话框（多选），返回识别出的媒体条目 */
export const pickLocalFiles = () => call<LocalMedia[]>('pick_local_files')

/** 弹系统文件对话框选择**直播源文件**（m3u / m3u8 / txt），返回选中的本地路径（取消返回空串） */
export const pickLiveFile = () => call<string>('pick_live_file')

// ───────────────────────── 本地 py / js 脚本源 ─────────────────────────

export interface LocalScriptSource {
  key: string
  name: string
  kind: 'py' | 'js'
  /** 脚本绝对路径 */
  path: string
  enabled: boolean
}

export interface LocalSourceImport {
  added: number
  skipped: number
  warnings: string[]
}

/** 弹系统文件对话框，多选本地 py/js 脚本（.py / .js / .mjs），返回路径列表 */
export const pickLocalSourceFiles = () => call<string[]>('pick_local_source_files')

/** 弹系统目录选择框，返回选中目录（取消返回空串） */
export const pickLocalSourceDir = () => call<string>('pick_local_source_dir')

/** 导入本地脚本源：可传文件路径或文件夹路径（文件夹会递归扫描 .py/.js） */
export const importLocalSources = (paths: string[]) =>
  call<LocalSourceImport>('import_local_sources', { paths })

/** 已导入的本地脚本源列表 */
export const listLocalSources = () => call<LocalScriptSource[]>('list_local_sources')

/** 删除一个本地脚本源（只移除登记，不删磁盘文件） */
export const removeLocalSource = (key: string) => call<void>('remove_local_source', { key })

/** 弹系统目录选择框，扫描其中的媒体文件（不递归） */
export const pickLocalDir = () => call<LocalMedia[]>('pick_local_dir')

/** 扫描指定目录 */
export const localMediaScan = (dir: string) =>
  call<LocalMedia[]>('local_media_scan', { dir })

/** 把路径列表转成媒体条目 */
export const localMediaImport = (paths: string[]) =>
  call<LocalMedia[]>('local_media_import', { paths })

/** 读取已保存的本地视频播放列表（文件已删除的条目自动跳过） */
export const localPlaylistList = () => call<LocalMedia[]>('local_playlist_list')

/** 追加导入的本地视频路径并持久化保存，返回更新后的完整列表 */
export const localPlaylistAdd = (paths: string[]) =>
  call<LocalMedia[]>('local_playlist_add', { paths })

/** 从保存的播放列表中移除一个文件（不删磁盘文件） */
export const localPlaylistRemove = (path: string) =>
  call<LocalMedia[]>('local_playlist_remove', { path })

/** 清空保存的本地视频播放列表（不删磁盘文件） */
export const localPlaylistClear = () => call<void>('local_playlist_clear')

/**
 * 本地路径 → 播放器可用的 file:// URL（百分号编码）。
 *
 * ## 为什么还需要 `localToAssetUrl`
 *
 * `file://` 能给 **mpv** 用（它是原生程序，直接读磁盘）。
 * 但 WebView2 里的 `<video src>` **不能**用 `file://`：
 * 页面本身是从 `http://tauri.localhost` 加载的，`file://` 属于不同源，
 * 浏览器会直接拒绝加载（控制台报 Not allowed to load local resource）。
 *
 * 内置内核必须用 Tauri 的 asset 协议（`convertFileSrc`）。
 * 所以调用方要按内核类型二选一 —— 见 `localUrlForEngine`。
 */
export const localToUrl = (path: string) => {
  const p = path.replace(/\\/g, '/')
  const withSlash = p.startsWith('/') ? p : `/${p}`
  // ## 必须按 UTF-8 字节编码，并保留盘符冒号
  //
  // 旧实现用 `c.charCodeAt(0)` 对 UTF-16 码元编码：中文「影」= U+5F71 →
  // `%5F71`（把两个字节当十六进制粘一起），不是合法的 UTF-8 百分号编码，
  // mpv 读到的是乱码路径；同时把 `D:` 的冒号也编码成了 `%3A` ——
  // `file:///D%3A/…` 不是合法 file URL（RFC 8089 要求盘符冒号原样）。
  // 结果就是「mpv 打不开中文路径的本地视频」。
  //
  // 这里与 Rust 侧 `localmedia::to_file_url` 保持同一规则：
  // 逐字节编码，仅保留 RFC 3986 unreserved + `/`，以及盘符后的 `:`。
  const bytes = new TextEncoder().encode(withSlash)
  let out = 'file://'
  for (let i = 0; i < bytes.length; i++) {
    const b = bytes[i]
    const isUnreserved =
      (b >= 0x41 && b <= 0x5a) || // A-Z
      (b >= 0x61 && b <= 0x7a) || // a-z
      (b >= 0x30 && b <= 0x39) || // 0-9
      b === 0x2d || // -
      b === 0x5f || // _
      b === 0x2e || // .
      b === 0x7e || // ~
      b === 0x2f // /
    if (isUnreserved) {
      out += String.fromCharCode(b)
    } else if (b === 0x3a && i === 2 && /[A-Za-z]/.test(String.fromCharCode(bytes[1]))) {
      // 盘符冒号：file:///D:/... 中第 3 个字节（下标 2）紧跟单个字母
      out += ':'
    } else {
      out += '%' + b.toString(16).toUpperCase().padStart(2, '0')
    }
  }
  return out
}

/**
 * 本地路径 → WebView2 可加载的 asset URL。
 *
 * ## 为什么需要它（本地视频「找不到源」的一半原因）
 *
 * 内置 <video> 跑在 WebView2 里，属于 `http://tauri.localhost` 源，
 * 加载 `file://` 会被同源策略拒绝。Tauri 提供 asset 协议把它们
 * 转成同源的 `http://asset.localhost/...`，这是官方推荐做法。
 *
 * 需要在 tauri.conf.json 里开启 `security.assetProtocol`
 * （已开启，scope 为 `**` —— 本地视频的路径用户自己选的，事先无法枚举）。
 */
export const localToAssetUrl = (path: string) => convertFileSrc(path)

/**
 * 按内核类型选本地地址。
 *
 * - `builtin`（内置 <video>）→ asset URL，WebView2 才能加载
 * - `mpv` → file:// URL，原生播放器直接读盘
 *
 * 传错的那个内核会「打不开文件」，所以这个分支必须按引擎区分，
 * 不能用一个 URL 通吃两种内核。
 */
export const localUrlForEngine = (path: string, engine: 'builtin' | 'mpv') =>
  engine === 'mpv' ? localToUrl(path) : localToAssetUrl(path)

/**
 * 本地文件 URL → 磁盘路径（反解 `convertFileSrc` / `localToUrl` 的结果）。
 *
 * 两种形态都要认：
 * - asset 协议：`http(s)://asset.localhost/<encodeURIComponent(完整路径)>`
 *   （Tauri 在 Windows 上的 `convertFileSrc` 输出，整条路径被整体百分号编码，
 *   例如 `C:\a\b.mp4` → `C%3A%5Ca%5Cb.mp4`；解码后直接还原出盘符与反斜杠）
 * - file 协议：`file:///D:/%E5%BD%B1%E7%89%87/a%20b.mkv`（逐段编码）
 *
 * 不是本地地址时返回 `null`（http(s) 网络流、直播流等原样交给对应内核）。
 */
export function localPathFromUrl(url: string): string | null {
  const u = (url || '').trim()
  if (!u) return null
  const asset = /^(?:https?:)?\/\/asset\.localhost\/(.*)$/i.exec(u)
  if (asset) {
    try {
      return decodeURIComponent(asset[1])
    } catch {
      return null
    }
  }
  if (u.startsWith('asset://localhost/')) {
    try {
      return decodeURIComponent(u.slice('asset://localhost/'.length))
    } catch {
      return null
    }
  }
  if (/^file:\/\//i.test(u)) {
    // file:///D:/a/b.mp4 → D:/a/b.mp4；file://server/share/a → \\server\share\a
    let body = u.replace(/^file:\/\//i, '')
    // 局域网共享（UNC）：没有盘符，形如 server/share/a
    if (!/^\/?[A-Za-z]:[\\/]/.test(body)) {
      try {
        body = decodeURIComponent(body)
      } catch {
        /* 解码失败就用原样 */
      }
      return '\\\\' + body.replace(/^\/+/, '').replace(/\//g, '\\')
    }
    // 本地盘符：去掉盘符前多余的前导斜杠
    body = body.replace(/^\/+/, '')
    try {
      body = decodeURIComponent(body)
    } catch {
      /* 解码失败就用原样 */
    }
    return body.replace(/\//g, '\\')
  }
  return null
}

/**
 * 本地地址按目标内核归一化：内置必须用 asset 协议，mpv 必须用 file://。
 *
 * 进入播放页时本地剧集的 URL 是按「当时的内核」生成的（见 App.tsx 的
 * `localUrlForEngine(path, getPlayerEngine())`）。一旦内核在页面内发生切换
 * （手动切换 / 内置解码失败自动回退 mpv），原来的 URL 协议就不对了：
 * - 内置失败自动切 mpv：手上还是 `http://asset.localhost/...` → mpv 打不开；
 * - mpv 切回内置：手上还是 `file://` → WebView2 同源策略拒绝加载。
 * 这里统一按目标内核重新生成，非本地地址原样返回。
 */
export function localUrlForTarget(url: string, engine: 'builtin' | 'mpv'): string {
  const path = localPathFromUrl(url)
  if (path == null) return url
  return localUrlForEngine(path, engine)
}

// ───────────────────────── 去广告 ─────────────────────────

export interface AdFilterSettings {
  enabled: boolean
  /** 用户自定义的广告关键词 */
  keywords: string[]
}

export const adfilterGet = () => call<AdFilterSettings>('adfilter_get')

export const adfilterSet = (enabled: boolean, keywords: string[]) =>
  call<void>('adfilter_set', { enabled, keywords })

export const liveResolve = (channelId: string) =>
  call<string[]>('live_resolve', { channelId })

// ───────────────────────── 直播源（独立 m3u / txt） ─────────────────────────

export const listLiveSources = () => call<LiveSource[]>('list_live_sources')

/**
 * 添加一个直播源并立刻拉取解析。
 *
 * 与影视订阅不同：这里只要有频道就算成功，不要求解析出站点 ——
 * 纯 IPTV 源本来就没有站点。
 */
export const addLiveSource = (spec: string, name?: string) =>
  call<LiveSource>('add_live_source', { spec, name: name ?? null })

export const refreshLiveSource = (id: string) =>
  call<LiveSourceReport>('refresh_live_source', { id })

export const refreshAllLiveSources = () =>
  call<LiveSourceReport[]>('refresh_all_live_sources')

export const renameLiveSource = (id: string, name: string) =>
  call<LiveSource>('rename_live_source', { id, name })

export const toggleLiveSource = (id: string, enabled: boolean) =>
  call<LiveSource>('toggle_live_source', { id, enabled })

export const removeLiveSource = (id: string) => call<void>('remove_live_source', { id })

/**
 * 探测某个订阅里自带的 `lives` 直播源。
 *
 * 只读操作：不写回快照、不改任何配置。
 * 返回每条源的可达性、格式、频道数、分组数与耗时。
 */
export const probeSubLives = (id: string) =>
  call<LiveProbeReport>('probe_sub_lives', { id })

export const setMulticastInterface = (ip: string | null) =>
  call<void>('set_multicast_interface', { ip })

// ───────────────────────── 弹幕 ─────────────────────────

/** 一条弹幕。时间单位毫秒，mode 1=滚动 4=底部 5=顶部。 */
export interface DanmakuItem {
  timeMs: number
  mode: number
  color: number
  text: string
}

/** 一集的弹幕包 */
export interface DanmakuBundle {
  animeTitle: string
  episodeTitle: string
  /** 实际提供数据的镜像 */
  mirror?: string
  items: DanmakuItem[]
}

/** 弹幕候选集数（供用户手动纠正匹配） */
export interface DanmakuEpisodeRef {
  animeId: number
  animeTitle: string
  episodeId: number
  episodeTitle: string
  /** 这条候选来自哪个镜像（拉弹幕时用同一个源最稳） */
  mirror?: string
}

/** 按片名搜索弹幕候选 */
export const danmakuSearch = (keyword: string) =>
  call<DanmakuEpisodeRef[]>('danmaku_search', { keyword })

/** 拉取某一集的弹幕 */
export const danmakuFetch = (episodeId: number, mirror?: string) =>
  call<DanmakuBundle>('danmaku_fetch', { episodeId, mirror })

export const listInterfaces = () =>
  call<{ ip: string }[]>('list_interfaces')

// ───────────────────────── 播放器 ─────────────────────────

export const playerOpen = (req: {
  url: string
  headers?: Record<string, string>
  isLive: boolean
  title: string
}) =>
  call<PlayerState>('player_open', {
    req: { url: req.url, headers: req.headers ?? {}, isLive: req.isLive, title: req.title },
  })

export const playerCommand = (cmd: {
  action:
    | 'toggle'
    | 'pause'
    | 'resume'
    | 'stop'
    | 'seek'
    | 'volume'
    | 'mute'
    | 'setRect'
    | 'fullscreen'
    /** 铺满 / 完整 切换（value > 0 = 铺满）。对应内置内核的 cover ⇄ contain。 */
    | 'fill'
    /**
     * 画质增强（臻彩）：value > 0 = 开启。
     *
     * 内置内核走 CSS filter，mpv 走滤镜链（lanczos + unsharp + deband）。
     * 两个内核都必须响应，否则用户在 mpv 下点开关毫无反应。
     */
    | 'quality'
    /** mpv 内核：把当前应显示的弹幕文本交给 mpv 原生 OSD 渲染 */
    | 'mpvDanmaku'

  value?: number
  /** 文本载荷（mpv 弹幕 OSD 用） */
  text?: string
}) => call<PlayerState>('player_command', { cmd })

export const playerState = () => call<PlayerState>('player_state')

export const playerSetRect = (rect: Rect) => call<void>('player_set_rect', { rect })

/**
 * 读系统光标位置（屏幕坐标 + 是否在窗口内）。
 *
 * ## 用途
 * mpv 是原生子窗口，盖在 WebView 之上。鼠标在画面区域内移动时，
 * 事件被 mpv 接收，浏览器的 `mousemove` 不触发 ——
 * 「鼠标一动就显示控制条、静止隐藏」这个交互完全做不出来。
 *
 * 播放页在播放期间用约 120ms 的间隔轮询这个命令来感知光标，
 * 光标在窗口内就当作「有交互」。
 *
 * 返回 { x, y, inside }。调用失败时上层忽略即可（非关键路径）。
 */
export interface CursorInfo {
  x: number
  y: number
  inside: boolean
  /** 鼠标左键当前是否按下（mpv 子窗口盖住画面时，前端据此感知点击） */
  left_down: boolean
  /** 鼠标右键当前是否按下 */
  right_down: boolean
}

export const cursorPos = () => call<CursorInfo>('cursor_pos')

export const playerHwMode = (mode?: string) =>
  call<GpuInfo>('player_hw_mode', { mode: mode ?? null })

// ───────────────────────── 诊断 ─────────────────────────

export const runtimeLogs = (limit = 200) => call<LogLine[]>('runtime_logs', { limit })

/**
 * 前端写一条日志到应用日志文件（`app.log`，scope = `ui`）。
 *
 * ## 为什么需要
 *
 * 播放链路的很多关键决策在**前端**：选了哪个解析接口、拿到的地址、
 * 为什么跳过某个候选、连播有没有触发……这些原本只在浏览器 console，
 * 而打包后的应用没有 devtools —— 出问题时只能靠猜。
 *
 * 排查「播不出来」「连播不动」时，把关键节点写进日志文件是唯一
 * 可靠的取证方式。不传 `level` 时按 info 记录。
 */
export const uiLog = (message: string, level?: 'info' | 'warn' | 'error') =>
  call<void>('ui_log', { message, level: level ?? 'info' }).catch((e) => {
    // 日志失败绝不能影响播放，但也不能完全静默：
    // 调试「日志通道本身坏掉」时，console 里要能看到原因。
    // eslint-disable-next-line no-console
    console.warn('[uiLog] 写入失败：', e)
  })

export const runtimeStats = () => call<Record<string, unknown>>('runtime_stats')

export const diagReport = () => call<string>('diag_report')

// ───────────────────────── 关于 / 检查更新 ─────────────────────────

/** 单个发布入口（一个网盘）。 */
export interface ReleaseMirror {
  name: string
  url: string
  /** 说明（如「最新版本都在这里发布」），空串表示没有 */
  note: string
}

/** 一条更新要点：小标题 + 下方具体说明 */
export interface UpdateNoteSection {
  title: string
  details: string[]
}

/** 检查更新结果（GitHub Releases）。 */
export interface UpdateInfo {
  current: string
  /** 主推发布页（有新版本时为最新 Release 链接，否则为 Releases 列表） */
  page: string
  /** 发布入口（GitHub Releases / 仓库） */
  mirrors: ReleaseMirror[]
  hasUpdate: boolean
  /** GitHub 最新 Release 的 tag（查询失败为空串） */
  latest: string
  /** 当前版本的更新要点（关于页「检查更新」时展示） */
  notes?: UpdateNoteSection[]
}

export const checkUpdate = () => call<UpdateInfo>('check_update')

/**
 * 用系统默认浏览器打开一个 http(s) 链接。
 *
 * 后端只放行 http/https —— 这个命令不能当任意命令执行入口用。
 */
export const openExternal = (url: string) => call<void>('open_external', { url })

export const pingSite = (siteKey: string) => call<number>('ping_site', { siteKey })

// ───────────────────────── 事件 ─────────────────────────

/** 播放进度/状态推送（约 4 次/秒）。 */
export const onPlayerProgress = (cb: (s: PlayerState) => void) =>
  subscribe<PlayerState>('player://progress', cb)

export const onPlayerState = (cb: (s: PlayerState) => void) =>
  subscribe<PlayerState>('player://state', cb)

export const onRuntimeLog = (cb: (line: LogLine) => void) =>
  subscribe<LogLine>('runtime://log', cb)

export const onAppReady = (cb: () => void) => subscribe<unknown>('app://ready', () => cb())

// ───────────────────────── 浏览器 mock ─────────────────────────
// 目的：让 UI 能在没有 Rust 的情况下独立跑通视觉与交互。
// 数据是假的但形状完全真实；任何 UI 逻辑 bug 都能在浏览器里先暴露。

const MOCK_SITES: Site[] = [
  { key: 'czzy', name: '厂长资源', kind: 'jar', searchable: true, quickSearch: true, health: 'ok', origin: 'sub:demo', order: 0 },
  { key: 'drpy_lang', name: '量子资源', kind: 'drpy', searchable: true, quickSearch: false, health: 'slow', origin: 'sub:demo', order: 0 },
  { key: 'py_cloud', name: '云端影视', kind: 'py', searchable: true, quickSearch: true, health: 'unknown', origin: 'sub:demo', order: 0 },
  { key: 'csp_js', name: '极速线路', kind: 'js', searchable: false, quickSearch: false, health: 'dead', origin: 'sub:demo', order: 0 },
]

const MOCK_GROUPS: LiveGroup[] = [
  {
    id: 'cctv',
    name: '央视',
    channels: [
      { id: 'cctv:cctv1', name: 'CCTV-1 综合', groupId: 'cctv', urls: ['http://a/1.m3u8'], health: 'ok', epgId: 'cctv1', latencyMs: 320 },
      { id: 'cctv:cctv2', name: 'CCTV-2 财经', groupId: 'cctv', urls: ['http://a/2.m3u8'], health: 'ok', latencyMs: 410 },
      { id: 'cctv:cctv5', name: 'CCTV-5 体育', groupId: 'cctv', urls: ['http://a/5.m3u8'], health: 'slow', latencyMs: 2800 },
      { id: 'cctv:cctv6', name: 'CCTV-6 电影', groupId: 'cctv', urls: ['http://a/6.m3u8'], health: 'dead' },
      { id: 'cctv:cctv13', name: 'CCTV-13 新闻', groupId: 'cctv', urls: ['http://a/13.m3u8'], health: 'ok', latencyMs: 260 },
    ],
  },
  {
    id: 'satellite',
    name: '卫视',
    channels: Array.from({ length: 40 }, (_, i) => ({
      id: `satellite:sat${i}`,
      name: `卫视-${i + 1}`,
      groupId: 'satellite',
      urls: [`http://b/${i}.m3u8`],
      health: (i % 7 === 0 ? 'dead' : i % 5 === 0 ? 'slow' : 'ok') as Site['health'],
      latencyMs: 200 + i * 30,
    })),
  },
  {
    id: 'local',
    name: '地方台',
    channels: Array.from({ length: 120 }, (_, i) => ({
      id: `local:loc${i}`,
      name: `地方频道-${i + 1}`,
      groupId: 'local',
      urls: [`http://c/${i}.m3u8`],
      health: 'unknown' as const,
    })),
  },
]

const MOCK_ITEMS = (kw: string): Item[] =>
  Array.from({ length: 18 }, (_, i) => ({
    id: `id${i}`,
    name: kw ? `${kw} 第${i + 1}季` : `示例影片 ${i + 1}`,
    remarks: i % 3 === 0 ? '更新至第 12 集' : i % 3 === 1 ? 'HD 高清' : '完结',
    year: String(2020 + (i % 6)),
  }))

function mockResult<T>(x: T): Promise<T> {
  return new Promise((r) => setTimeout(() => r(x), 120))
}

async function mock<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  switch (cmd) {
    case 'app_info':
      return mockResult<unknown>({
        version: '0.2.9-mock',
        os: 'windows (浏览器预览)',
        arch: 'x86_64',
        webview: 'mock',
        gpuVendor: 'mock / 未探测',
        hwDecode: ['auto-safe'],
      }) as Promise<T>
    case 'snapshot':
      return mockResult<unknown>({ sites: MOCK_SITES, liveGroups: MOCK_GROUPS }) as Promise<T>
    case 'live_groups':
      return mockResult<unknown>(MOCK_GROUPS) as Promise<T>
    case 'list_subscriptions':
      return mockResult<unknown>([
        { id: 'sub1', spec: 'http://example.com/api.json', fmt: 'json', revision: 3, fetchedAtMs: Date.now() - 3600_000, vodCount: 24, liveCount: 180 },
        { id: 'sub2', spec: 'http://example.com/live.html', fmt: 'html', revision: 1, fetchedAtMs: Date.now() - 86_400_000, vodCount: 0, liveCount: 42, lastError: '上次抓取超时' },
      ]) as Promise<T>
    case 'add_subscription':
      return mockResult<unknown>({ id: 'subnew', spec: String(args?.spec ?? ''), fmt: 'unknown', revision: 0, fetchedAtMs: 0, vodCount: 0, liveCount: 0 }) as Promise<T>
    case 'refresh_subscription':
      return mockResult<unknown>({ subId: String(args?.id), format: 'json', vod: 24, live: 180, revision: 4, rolledBack: false, warnings: [] }) as Promise<T>
    case 'search': {
      const key = String(args?.key ?? '')
      const page = Number(args?.page ?? 1)
      return mockResult<unknown>({ items: MOCK_ITEMS(key), page, hasNext: page < 3, elapsedMs: 240 }) as Promise<T>
    }
    case 'detail': {
      const id = String(args?.id ?? '')
      return mockResult<unknown>({
        id,
        name: `示例影片（${id}）`,
        year: '2024',
        area: '中国大陆',
        cate: '剧情 / 悬疑',
        remarks: '更新至第 12 集',
        director: '示例导演',
        actors: '演员甲, 演员乙, 演员丙',
        content:
          '这是一段示例简介，用于验证详情页的文字排版、行高与折叠交互。真实内容来自源站，长度可能从一行到上千字不等，因此这里特意写得比较长以检查溢出与折行表现。',
        episodes: Array.from({ length: 24 }, (_, i) => ({ name: `第${i + 1}集`, url: `ep${i + 1}` })),
      }) as Promise<T>
    }
    case 'play':
      return mockResult<unknown>([
        { name: '线路一', url: 'http://example.com/a.m3u8', headers: {}, parse: 0 },
        { name: '线路二', url: 'http://example.com/b.m3u8', headers: { Referer: 'http://example.com' }, parse: 0 },
        { name: '线路三（需解析）', url: 'http://example.com/c', headers: {}, parse: 2 },
      ]) as Promise<T>
    case 'proxy_route':
      // 浏览器预览没有后端代理，原样返回地址即可
      return mockResult<unknown>(String(args?.url ?? '')) as Promise<T>
    case 'pan_status':
      // 浏览器预览没有内嵌登录窗口，返回四个网盘的「未登录」占位
      return mockResult<unknown>([
        { id: 'baidu', name: '百度网盘', hint: '网页登录后自动保存（需桌面版）', loginUrl: 'https://pan.baidu.com/', loggedIn: false, savedAtMs: 0, cookieLen: 0 },
        { id: 'quark', name: '夸克网盘', hint: '网页登录后自动保存（需桌面版）', loginUrl: 'https://pan.quark.cn/', loggedIn: false, savedAtMs: 0, cookieLen: 0 },
        { id: 'uc', name: 'UC 网盘', hint: '网页登录后自动保存（需桌面版）', loginUrl: 'https://drive.uc.cn/', loggedIn: false, savedAtMs: 0, cookieLen: 0 },
        { id: 'uctv', name: 'UC 网盘 TV 版', hint: '网页登录后自动保存（需桌面版）', loginUrl: 'https://drive.uc.cn/tv', loggedIn: false, savedAtMs: 0, cookieLen: 0 },
      ]) as Promise<T>
    case 'pan_login':
      throw new Error('网盘登录需要桌面版（浏览器预览没有内嵌登录窗口）')
    case 'pan_logout':
    case 'pan_sync_files':
      return mockResult<unknown>(undefined) as Promise<T>
    case 'open_in_webview':
      // 浏览器预览就是 WebView 本身，直接开新标签页等效
      window.open(String(args?.url ?? ''), '_blank')
      return mockResult<unknown>(undefined) as Promise<T>
    case 'ui_log':
      return mockResult<unknown>(undefined) as Promise<T>
    case 'official_stream':
      return mockResult<unknown>({
        url: 'http://example.com/official.m3u8',
        headers: {},
        preview: false,
        how: '哔哩官方接口（mock）',
      }) as Promise<T>
    case 'probe': {
      const ids = (args?.channelIds as string[]) ?? []
      return mockResult<unknown>(
        ids.map((id) => ({
          id,
          health: (Math.random() > 0.75 ? 'dead' : Math.random() > 0.5 ? 'slow' : 'ok') as Site['health'],
          latencyMs: Math.round(200 + Math.random() * 2500),
        })),
      ) as Promise<T>
    }
    case 'epg':
      return mockResult<unknown>([]) as Promise<T>
    case 'live_resolve':
      return mockResult<unknown>(['http://example.com/live.m3u8']) as Promise<T>
    case 'list_live_sources':
      return mockResult<unknown>([
        {
          id: 'live1',
          spec: 'http://example.com/iptv.m3u',
          name: '示例直播源',
          channelCount: 186,
          groupCount: 6,
          format: 'm3u',
          fetchedAtMs: Date.now() - 600_000,
          enabled: true,
        },
      ]) as Promise<T>
    case 'add_live_source':
      return mockResult<unknown>({
        id: 'livenew',
        spec: String(args?.spec ?? ''),
        name: String(args?.name ?? ''),
        channelCount: 120,
        groupCount: 4,
        format: 'txt',
        fetchedAtMs: Date.now(),
        enabled: true,
      }) as Promise<T>
    case 'refresh_live_source':
      return mockResult<unknown>({
        sourceId: String(args?.id ?? ''),
        channels: 186,
        groups: 6,
        warnings: [],
      }) as Promise<T>
    case 'refresh_all_live_sources':
      return mockResult<unknown>([
        { sourceId: 'live1', channels: 186, groups: 6, warnings: [] },
      ]) as Promise<T>
    case 'rename_live_source':
    case 'toggle_live_source':
      return mockResult<unknown>({
        id: String(args?.id ?? ''),
        spec: 'http://example.com/iptv.m3u',
        name: String(args?.name ?? '示例直播源'),
        channelCount: 186,
        groupCount: 6,
        format: 'm3u',
        fetchedAtMs: Date.now(),
        enabled: args?.enabled === undefined ? true : Boolean(args.enabled),
      }) as Promise<T>
    case 'remove_live_source':
      return mockResult<unknown>(undefined) as Promise<T>
    case 'list_interfaces':
      return mockResult<unknown>([{ ip: '192.168.1.10' }, { ip: '10.0.0.5' }]) as Promise<T>
    case 'player_open':
    case 'player_command': {
      const prev = mockPlayer
      if (cmd === 'player_open') {
        mockPlayer = {
          open: true, paused: false, positionMs: 0, durationMs: 2_700_000,
          volume: 100, muted: false, isLive: false,
          title: String((args?.req as { title?: string })?.title ?? '示例影片'),
          url: String((args?.req as { url?: string })?.url ?? ''),
        }
      } else {
        const c = args?.cmd as { action: string; value?: number }
        mockPlayer = applyMockCommand(prev, c)
      }
      return mockResult<unknown>({ ...mockPlayer }) as Promise<T>
    }
    case 'player_state':
      return mockResult<unknown>({ ...mockPlayer }) as Promise<T>
    case 'player_set_rect':
      return mockResult<unknown>(undefined) as Promise<T>
    case 'ui_ready':
    case 'window_minimize':
      return mockResult<unknown>(undefined) as Promise<T>
    case 'player_hw_mode':
      return mockResult<unknown>({
        vendor: 'mock', adapter: '浏览器预览', d3d11: false,
        recommended: 'auto-safe', remoteSession: false,
        note: '浏览器环境无法探测显卡', modes: ['auto-safe', 'd3d11va', 'dxva2', 'software'],
      }) as Promise<T>
    case 'runtime_logs':
      return mockResult<unknown>([
        { level: 'info', scope: 'boot', message: '暮光正在启动（mock）' },
        { level: 'warn', scope: 'live', message: '频道 CCTV-6 电影 探测超时' },
        { level: 'error', scope: 'config', message: '订阅 sub2 解析失败，已回滚到上一版本' },
      ]) as Promise<T>
    case 'runtime_stats':
      return mockResult<unknown>({ pool: [], relay: [], uptimeMs: 123456, spawns: 3, errors: 1 }) as Promise<T>
    case 'diag_report':
      return mockResult<unknown>('暮光 0.2.9-mock\n（浏览器预览环境，无真实诊断数据）') as Promise<T>
    case 'check_update':
      return mockResult<unknown>({
        current: '0.2.9-mock',
        page: 'https://github.com/HF208/muguang-desktop-tvbox/releases',
        mirrors: [{ name: 'GitHub Releases', url: 'https://github.com/HF208/muguang-desktop-tvbox/releases', note: '最新版本都在这里发布' }],
        hasUpdate: false,
        latest: '',
        notes: [
          {
            title: '浏览器预览环境（mock）',
            details: ['更新内容以 README 与真实安装包为准'],
          },
        ],
      }) as Promise<T>
    case 'ping_site':
      return mockResult<unknown>(123) as Promise<T>
    case 'remove_subscription':
    case 'set_multicast_interface':
      return mockResult<unknown>(undefined) as Promise<T>
    case 'weather_now':
    case 'weather_relocate':
      return mockResult<unknown>({
        city: '芜湖 · 安徽',
        temp: 22,
        text: '多云',
        icon: 'cloudy',
        low: 16,
        high: 25,
        atMs: Date.now(),
        source: 'manual',
      }) as Promise<T>
    case 'weather_search_city':
      return mockResult<unknown>([
        { name: '芜湖 · 安徽 · 中国', lat: 31.3524, lon: 118.4331 },
        { name: '芜湖县 · 安徽 · 中国', lat: 31.1, lon: 118.5 },
      ]) as Promise<T>
    case 'weather_set_city':
      return mockResult<unknown>({
        city: '芜湖 · 安徽',
        temp: 22,
        text: '多云',
        icon: 'cloudy',
        low: 16,
        high: 25,
        atMs: Date.now(),
        source: 'manual',
      }) as Promise<T>
    default:
      throw { code: 'MOCK_MISSING', message: `mock 未实现命令：${cmd}` } satisfies IpcError
  }
}

let mockPlayer: PlayerState = {
  open: false, paused: false, positionMs: 0, durationMs: 0,
  volume: 100, muted: false, isLive: false, title: '', url: '',
}

function applyMockCommand(s: PlayerState, c: { action: string; value?: number }): PlayerState {
  const n = { ...s }
  switch (c.action) {
    case 'toggle':
    case 'pause':
      n.paused = c.action === 'pause' ? true : !s.paused
      break
    case 'resume':
      n.paused = false
      break
    case 'stop':
      n.open = false
      n.paused = false
      n.positionMs = 0
      break
    case 'seek':
      n.positionMs = Math.max(0, Math.min(c.value ?? 0, s.durationMs))
      break
    case 'volume':
      n.volume = Math.max(0, Math.min(130, Math.round(c.value ?? 100)))
      break
    case 'mute':
      n.muted = !s.muted
      break
    default:
      break
  }
  return n
}
