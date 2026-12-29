// 与 src-tauri/src/model.rs、docs/IPC-CONTRACT.md 三方一致的共享类型。
// 修改此文件必须同步修改 Rust 侧，否则会出现运行期字段缺失。

// 'cms' = 采集站（api 是 `api.php/provide/vod/` 这类 HTTP JSON 接口），
// 由 Rust 侧 runtime/cms.rs 进程内实现，不需要任何脚本运行时。
export type RuntimeKind = 'js' | 'py' | 'drpy' | 'jar' | 'builtin' | 'cms' | 'catpaw'
export type Health = 'unknown' | 'ok' | 'slow' | 'dead'
export type SubFormat = 'json' | 'md5' | 'html' | 'txt' | 'encrypted' | 'unknown'

/** 本地导入的 py / js 脚本源所属的 origin（与后端 LOCAL_SOURCE_ORIGIN 一致）。 */
export const LOCAL_SOURCE_ORIGIN = '__local__'

export interface Item {
  id: string
  name: string
  pic?: string
  remarks?: string
  year?: string
  /**
   * 源给的条目类型（TVBox 的 `vod_tag`）。
   *
   * 网盘类站点（夸克 / UC / 百度 / 123 云盘 …）列表里混着**文件夹**和**文件**，
   * 靠这个字段区分：`folder` 表示还能继续进目录，`file` 才是能播的影片。
   * 其它站点不返回该字段（undefined）。
   */
  tag?: string
}

export interface SearchPage {
  items: Item[]
  page: number
  hasNext: boolean
  elapsedMs: number
}

export interface Episode {
  name: string
  url: string
  /** 所属播放线路（TVBox 的 vod_play_from）；单线路时为空串 */
  source?: string
}

export interface Detail {
  id: string
  name: string
  pic?: string
  year?: string
  area?: string
  cate?: string
  remarks?: string
  content?: string
  director?: string
  actors?: string
  episodes: Episode[]
}

/** parse: 0=直链可播, 1=需嗅探, 2=需 WebView 解析 */
export interface PlayUrl {
  name: string
  url: string
  headers: Record<string, string>
  parse: number
  /**
   * 源声明的媒体类型（`video/x-flv` / `application/x-mpegURL` …）。
   *
   * 哔哩官源会给 `video/x-flv`，但地址后缀是 `.m4s` ——
   * 只按后缀分流会把它当原生直链丢给 `<video>`，结果解码失败。
   * 有声明就优先信声明。
   */
  contentType?: string
  /**
   * 该地址只是会员片的**试看片段**。
   *
   * 哔哩官方接口对未登录用户会返回 `is_preview: 1`：地址可播，但只有
   * 几十秒；而接口上报的时长仍是正片长度（实测：标称 29 分 26 秒，
   * 实际文件 3MB / 码率 14kbps）。UI 必须提示，否则用户看到的是
   * 「时长不对」「播一下就结束」。
   */
  preview?: boolean
  /**
   * 试看片的**真实**可播时长（秒）。
   *
   * 接口上报的时长是正片长度（如 29 分 26 秒），而试看片只有约
   * 1 分钟 —— 进度条按前者铺开、播到 1 分钟就结束，用户看到的
   * 就是「时长不对」。有值时前端用它兜住进度条。
   */
  realSecs?: number
  /**
   * 站点声明的播放器类型（`playerType`）。
   *
   * 哔哩/芒果这类官源要 `"2"`：它们的 `play()` 给的是站内播放页，
   * 网页解析接口对这两家全线失败，只能交给外置播放器打开。
   * 由后端从站点配置里带出来，避免前端再查一次快照。
   */
  playerType?: string
}

/** 发现页的一条影视条目（来自豆瓣源） */
export interface DiscoverItem {
  /** 源内 id，点开详情时原样回传 */
  id: string
  name: string
  pic: string
  /** 「评分：8.7」 */
  remarks: string
  /** 年份角标；空字符串表示取不到，前端不显示 */
  year: string
  /**
   * 海报图需要的额外请求头。
   *
   * 豆瓣图床要求带 Referer/UA，普通 <img> 发不出去，
   * 前端要用 fetch + blob 的方式取图（见 Discover.tsx 的 usePosterUrl）。
   */
  picHeaders: [string, string][]
  /** 宽幅横版剧照（hero 全屏背景用），取不到时为空字符串 */
  banner: string
  /** 剧照请求需要的额外请求头 */
  bannerHeaders: [string, string][]
}

export interface DiscoverSection {
  id: string
  title: string
  items: DiscoverItem[]
}

export interface Site {
  key: string
  name: string
  kind: RuntimeKind
  searchable: boolean
  quickSearch: boolean
  health: Health
  origin: string
  /** 该站点在所属订阅快照里的原始位置（后端写入，用于保序） */
  order: number
  /**
   * TVBox 的 `playerType`：该站点要求用哪种播放器。
   *
   * ## 为什么必须支持它
   *
   * B站、芒果这类官源的 `play()` 返回的不是直链，而是一个**需要特定
   * 运行环境**的播放页/流。TVBox 约定里：
   *   - 不填（undefined / "0"）→ 内置内核
   *   - "1"                   → 系统播放器
   *   - "2"                   → **外置 WebView 播放器**
   *
   * 风影给 `bl` / `bili` 两个哔哩站都标了 `playerType: "2"`，
   * 而暮光此前完全没实现这个字段，一律塞给内置内核 ——
   * 于是「哔哩能搜到、能出集，点播放就是黑屏/无地址」。
   *
   * 保留成字符串：源里既可能是数字 2 也可能是字符串 "2"。
   */
  playerType?: string
}

export interface LiveChannel {
  id: string
  name: string
  logo?: string
  groupId: string
  /** 多线路，天然构成 fallback 链 */
  urls: string[]
  health: Health
  epgId?: string
  latencyMs?: number
}

export interface LiveGroup {
  id: string
  name: string
  /** 该分组解析自哪种直播配置格式：`m3u` / `txt` / `html`（老快照可能为空） */
  format?: string
  /**
   * 该分组来自哪一份直播源（`lives[].name`，如「电视台直播③」）。
   *
   * 直播页左栏按「源 → 分组」两级展示，靠这个字段归并。
   * 老快照里没有这个字段，所以是可选的。
   */
  source?: string
  /**
   * 归属：订阅 id（`sub...`）或独立直播源 id（`live...`）。
   *
   * 直播页据此只显示「当前订阅」自带的分组 + 用户自己添加的独立源，
   * 与点播页的 `Site.origin` 规则保持一致。
   */
  origin?: string
  channels: LiveChannel[]
}

/**
 * 一份独立添加的直播源（`.m3u` / `.txt`）。
 *
 * 与影视订阅完全分离：它不产生站点，只产生直播分组。
 * 订阅里自带的 `lives` 常常是空的，而纯 IPTV 源又加不成订阅
 * （解析出 0 个站点会被 A/B 回滚拒掉），所以单独做了这个对象。
 */
export interface LiveSource {
  id: string
  /** http(s) 链接或本地文件路径 */
  spec: string
  /** 用户自定义名称，空表示用域名兜底 */
  name: string
  channelCount: number
  groupCount: number
  /** 后端刷新时识别到的直播配置格式：`m3u` / `txt`（旧配置可能为空） */
  format?: string
  fetchedAtMs: number
  enabled: boolean
  lastError?: string
}

export interface LiveSourceReport {
  sourceId: string
  channels: number
  groups: number
  warnings: string[]
}

/**
 * 一条直播源的探测结果。
 *
 * 影视订阅的 `lives` 里死链极多（实测「快播」27 条全 404、「藤原」11 条挂 5 条），
 * 平时刷新只是并发拉一遍、失败的记条警告就过去了，
 * 用户根本不知道哪条能用。探测把每条源的真实状态摊开。
 */
export interface LiveProbeItem {
  /** 源名（配置里的 lives[].name） */
  name: string
  url: string
  status: 'ok' | 'fail'
  channels: number
  groups: number
  /** m3u / txt */
  format: string
  elapsedMs: number
  /** 失败原因（成功时为空） */
  error?: string
}

export interface LiveProbeReport {
  subId: string
  total: number
  /** 其中能用多少条 */
  alive: number
  items: LiveProbeItem[]
  elapsedMs: number
}

export interface ProbeResult {
  id: string
  health: Health
  latencyMs?: number
}

export interface EpgProgram {
  startMs: number
  endMs: number
  title: string
  desc?: string
}

export interface Subscription {
  id: string
  spec: string
  /** 用户自定义名称，空表示未命名（UI 用域名兜底） */
  name: string
  fmt: SubFormat
  /**
   * 直播配置的实际格式：`m3u` / `txt` / `html`（来自刷新时解析出的直播分组）。
   * `fmt` 把 M3U 与 TXT 都归到 `txt`，要靠它区分直播配置格式；旧配置为空。
   */
  liveFormat?: string
  revision: number
  fetchedAtMs: number
  vodCount: number
  liveCount: number
  /** 是否启用。停用后不参与点播/直播/发现，但配置与快照保留 */
  enabled: boolean
  /**
   * 是否随作者更新自动刷新。
   *
   * 订阅地址指向作者维护的配置，作者会不定期换站点和 jar 地址
   * （旧 jar 失效是常态），开启后应用启动时会自动跟进。
   */
  autoUpdate: boolean
  /** 自动更新的最小间隔（毫秒），默认 6 小时 */
  updateIntervalMs: number
  /** 最近一次自动检查的时间（毫秒） */
  lastCheckMs: number
  lastError?: string
}

export interface RefreshReport {
  subId: string
  format: string
  vod: number
  live: number
  revision: number
  /** 为 true 表示新配置被拒绝、旧版本仍在生效 */
  rolledBack: boolean
  warnings: string[]
}

export interface PlayerState {
  open: boolean
  /** 新文件是否已真正 loaded（mpv file-loaded）；未加载时忽略 eof */
  fileLoaded?: boolean
  paused: boolean
  positionMs: number
  durationMs: number
  volume: number
  muted: boolean
  isLive: boolean
  title: string
  url: string
  /** 源视频真实分辨率（mpv 从 video-params 读；0 表示未知） */
  videoWidth?: number
  videoHeight?: number
  /**
   * 这一条流**已经播到末尾**（mpv `end-file` + `reason=eof`）。
   *
   * 自动连播靠它判断「mpv 这边播完了」。
   * 不能用「位置接近时长」推算：部分容器报的 duration 偏大，
   * 位置永远追不上，连播就永远不触发。
   *
   * 只有 `eof` 会置 true；`stop`/`quit`/`error` 都不是播完
   * （否则出错时会陷入疯狂跳集的死循环）。
   */
  eof?: boolean
}

export interface AppInfo {
  version: string
  os: string
  arch: string
  webview: string
  gpuVendor: string
  hwDecode: string[]
}

export interface GpuInfo {
  vendor: string
  adapter: string
  d3d11: boolean
  recommended: string
  remoteSession: boolean
  note: string
  modes: string[]
}

export interface LogLine {
  level: string
  scope: string
  message: string
}

export interface Rect {
  x: number
  y: number
  w: number
  h: number
}

export interface Snapshot {
  sites: Site[]
  liveGroups: LiveGroup[]
  /** 合并后的解析接口（播放页「解析」面板用） */
  parses?: ParseSpec[]
}

/**
 * 一个解析接口声明（订阅配置里的 `parses[]`）。
 *
 * TVBox 约定：`type` 0=WebView 打开、1=JSON API、2=拼 URL 跳转。
 * `url` 多数形如 `https://jx.xmflv.com/?url=`，把播放页地址拼在后面即可。
 */
export interface ParseSpec {
  name: string
  type: number
  url: string
  ext?: string
  header?: Record<string, string>
}

/** 统一错误形状，与 Rust error.rs 的 Serialize 实现对应。 */
export interface IpcError {
  code: string
  message: string
}

export function isIpcError(e: unknown): e is IpcError {
  return typeof e === 'object' && e !== null && 'code' in e && 'message' in e
}

/**
 * 把「源站原始集名」压成适合按钮显示的精简标签。
 *
 * ## 为什么需要（用户反馈「播放源和选集挤到一起」）
 *
 * 网盘类源的集名往往是**整条文件名**，实测木偶 4K《两京十五日》：
 *
 * ```text
 * [L 两！井！10！五！日]S01E01.mp4[4.42GB]
 * [L 两！井！10！五！日]S01E02.mp4[4.66GB]
 * ```
 *
 * 几十个字符塞进一个集数按钮，既显示不全、又把整行挤成一团碎片。
 * 用户真正需要的是「第几集」，其余（清晰度标记、文件大小）是噪声。
 *
 * 提取顺序（命中即返回）：
 * 1. `S01E05` / `s1e5`      → `E05`
 * 2. `EP05` / `E05` / `第05集` / `05.` → `第5集`
 * 3. 纯集数名（`第 12 集`）  → `12`
 * 4. 都认不出：截断到合理长度（保留原貌，至少不撑破按钮）
 *
 * 注意：**只用于显示**，`episodes[].name` 原值仍用于历史匹配与去重，
 * 所以这里绝不能改数据本身。
 */
export function shortEpisodeLabel(name: string, index = -1): string {
  const raw = (name || '').trim()
  if (!raw) return index >= 0 ? `${index + 1}` : ''

  // 1) S01E05 → E05（带季/集的标准剧集编号，最可靠）
  const se = /S\s*(\d{1,2})\s*E\s*(\d{1,4})/i.exec(raw)
  if (se) return `E${se[2].padStart(2, '0')}`

  // 2) 第 12 集 / 第12集 → 12（纯数字更像集数选择器）
  const cn = /第\s*(\d{1,4})\s*集/.exec(raw)
  if (cn) return cn[1]

  // 3) EP05 / E05 / Episode 5 → E05
  const ep = /(?:EP?|Episode)\s*\.?\s*(\d{1,4})/i.exec(raw)
  if (ep) return `E${ep[1].padStart(2, '0')}`

  // 4) 已经是短名（≤6 字符）就原样用，不必折腾
  if (raw.length <= 6) return raw

  // 5) 兜底：去掉扩展名与方括号噪声后再看长度
  const cleaned = raw
    .replace(/\.[A-Za-z0-9]{2,5}$/, '') // 去扩展名
    .replace(/\[[^\]]*\]/g, '') // 去 [4.42GB] 这类标记
    .trim()
  if (cleaned && cleaned.length <= 12) return cleaned

  // 6) 长文件名但认不出集号：取「最后一个分隔符之后」的主体。
  //    `某电影.2024.1080p.BluRay` 这种，最后一段常是压制参数，
  //    所以取**第一段**更有辨识度（片名通常在最前）。
  const head = cleaned.split(/[.\/_\-|]+/).filter(Boolean)[0] ?? ''
  if (head && head.length <= 12) return head

  // 7) 实在认不出：截断。全名仍在 `title` 与 ariaLabel 里，不影响排查。
  return (head || cleaned || raw).slice(0, 12)
}

/** 把任意异常转成可展示的中文文案。 */
export function errText(e: unknown): string {
  if (isIpcError(e)) return e.message
  if (e instanceof Error) return e.message
  if (typeof e === 'string') return e
  /**
   * ## 为什么要兜到「对象里掏 message」
   *
   * Tauri 的 `invoke` 被后端 `Err(Error::Xxx)` 拒绝时，前端拿到的往往是
   * **普通对象**（`{ kind, message }` 之类），既不是 `Error` 实例，
   * 也不满足 `isIpcError`（不同版本的形状不一致）。
   *
   * 早先这里直接返回「未知错误」，于是所有排障日志里都是
   * `[快车道] 尘墨4K 异常：[object Object]` —— 明明后端给了具体原因，
   * 前端却把它吞成了 undefined 样子的字符串，反而更难查。
   *
   * 现在按「message → error → 序列化」逐级尝试，至少能看到真话。
   */
  if (e && typeof e === 'object') {
    const o = e as { message?: unknown; error?: unknown; kind?: unknown }
    if (typeof o.message === 'string' && o.message) return o.message
    if (typeof o.error === 'string' && o.error) return o.error
    try {
      const s = JSON.stringify(e)
      if (s && s !== '{}') return s.slice(0, 200)
    } catch {
      /* 循环引用等，忽略 */
    }
  }
  return '未知错误'
}

/**
 * 把源站的长篇更新说明压缩成一句「更新到多少集」。
 *
 * ## 为什么需要
 *
 * 官源的 `remarks` 经常是一整段排播公告，直接铺在详情页上会把
 * 版面撑爆。实测优酷「漫妮」的《疾风劲草》：
 *
 *   「[点映结局] 12集全（优酷VIP会员12月7日至12月11日、12月15日至
 *     12月17日每天更新1集。SVIP每个更新日提前多看1集。12月11日
 *     收官礼直通大结局）」
 *
 * 用户真正想知道的只有「一共多少集 / 更新到第几集」，括号里那串
 * 排播细节属于营销文案，占三行、还挤掉了后面的元数据。
 *
 * ## 提取顺序（先精确后兜底）
 *
 *   1. `12集全` / `全12集`     → 「12集全」
 *   2. `更新至第12集` / `更新到12集` → 「更新至第12集」
 *   3. `第12集`                → 「更新至第12集」
 *   4. 只有零散 `N集`          → 「共N集」
 *
 * 一条都匹配不上就**原样返回**：宁可显示原文，也不能把有效信息吃掉。
 *
 * 注意：纯评分备注（`评分：8.7`）不归这里管，由 Card 单独处理。
 */
export function shortRemarks(remarks?: string): string {
  const raw = (remarks ?? '').trim()
  if (!raw) return ''

  // ① 完结标记：「12集全」「全12集」「12集完结」「12集全集」
  //
  // 注意**不能**先用长度做短路（我最初写了 `length <= 12 就原样返回`，
  // 结果「更新至46集」「全24集」「12集完结」这些短句全被漏掉，
  // 该规范化的没规范化）。长度不是判断依据，形态才是。
  const full = /(\d{1,4})\s*集\s*(?:全|完结|全集)|全\s*(\d{1,4})\s*集/.exec(raw)
  if (full) {
    const n = full[1] ?? full[2]
    if (n) return `${n}集全`
  }

  // ② 更新进度：「更新至第12集」「更新到12集」「更新至 第8期」
  //    （源里空格、缺「第」的写法都很常见，统一补成「更新至第N集」）
  const upd = /更新(?:至|到)?\s*第?\s*(\d{1,4})\s*([集期话])/.exec(raw)
  if (upd) return `更新至第${upd[1]}${upd[2]}`

  // ③ 单独一个「第12集」（源常直接把它当备注）
  const nth = /第\s*(\d{1,4})\s*([集期话])/.exec(raw)
  if (nth) return `更新至第${nth[1]}${nth[2]}`

  // ④ 兜底：任意「N集」，当作总集数
  const anyEp = /(\d{1,4})\s*([集期话])/.exec(raw)
  if (anyEp) return `共${anyEp[1]}${anyEp[2]}`

  // 一条都没命中（典型是纯评分「评分：8.7」）：原样返回，
  // 绝不能把有效信息吃掉。
  return raw
}

/** 标题栏天气摘要（后端 weather_now 返回） */
export interface Weather {
  city: string
  temp: number
  /** 中文描述，如「多云」 */
  text: string
  /** 图标标识：clear / partly / cloudy / rain / snow / storm / fog / drizzle */
  icon: string
  low: number
  high: number
  atMs: number
  /**
   * 定位来源，用于提示精度：
   * - `system`  系统定位（街区级，准确）
   * - `ip`      IP 兜底（城市级，可能指错城市）
   * - `default` 定位失败后的固定坐标
   * - `manual`  用户手动指定的城市（最可靠）
   */
  source?: 'system' | 'ip' | 'default' | 'manual'
  /** 实际使用的纬度（用于判断定位是否落在可疑区域，如代理出口） */
  lat?: number
  /** 实际使用的经度 */
  lon?: number
}

/**
 * 手动指定的天气城市。
 *
 * 开代理 / VPN 后系统定位与 IP 定位会**同时**指到代理出口
 * （实测用户在芜湖，两者双双返回德国 Falkenstein），
 * 所以必须让用户能自己指定城市。
 */
export interface WeatherCity {
  /** 显示名，如「芜湖 · 安徽 · 中国」 */
  name: string
  lat: number
  lon: number
}
