// Detail.tsx — 详情页：封面 + 元信息 + 简介折叠 + 集数网格 + 线路选择。
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Focusable } from '../components/Focusable'
import { IconPlay, IconShare, IconStar, IconStarFilled } from '../components/Icons'
import { Poster } from '../components/Poster'
import { TopBar } from '../components/TopBar'
import type { PushToast } from '../components/Toast'
import {
  detail,
  downloadCancel,
  downloadOpenDir,
  downloadStart,
  historyGet,
  listSubscriptions,
  onDownloadDone,
  onDownloadProgress,
  play,
  snapshot,
  switchCandidates,
} from '../lib/ipc'
import { isFavorite, toggleFavorite } from '../lib/favorites'
import type { HistoryEntry } from '../lib/ipc'
import type { Detail, Item, PlayUrl } from '../lib/types'
import { errText, shortEpisodeLabel, shortRemarks } from '../lib/types'
import './Detail.css'

interface DetailProps {
  siteKey: string
  item: Item
  onBack: () => void
  onPlayed: (ctx: {
    siteKey: string; vodId: string; vodName: string; pic?: string
    /** 源站剧集**标识**（喂给 play() 才有直链）——历史记录存这个 */
    episodeName: string; episodeUrl: string
    /** 当前集所属线路名（vod_play_from）；网盘 JAR 源续播时当 play flag */
    episodeSource?: string
    /** 已解析好的可播直链（详情页为了确认可播已调过 play） */
    playUrl?: string
    /** 直链所需的请求头（网盘源代理必须带 Cookie/Referer/UA，否则 403） */
    playHeaders?: Record<string, string>
    /** 源声明的媒体类型 */
    playContentType?: string
    /** 当前线路的完整剧集（播放器内切上下集/选集用） */
    episodes?: Array<{ name: string; url: string; source?: string }>
    /** 当前集在 episodes 中的下标 */
    episodeIndex?: number
  }) => void
  /**
   * 跳到**另一个站点**的详情页。
   *
   * 保留给外部调用（搜索结果里点条目也走这个语义）；
   * 详情页自身不再渲染聚合列表，所以内部不用它。
   */
  onOpenDetail?: (siteKey: string, item: Item) => void
  /** 「在其他片源中搜索」：拿片名跳到搜索页（跨全部订阅） */
  onSearchOther?: (keyword: string) => void
  toast: PushToast
}

export function DetailPage({
  siteKey,
  item,
  onBack,
  onPlayed,
  onSearchOther,
  toast,
}: DetailProps) {
  const [data, setData] = useState<Detail | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')
  const [expanded, setExpanded] = useState(false)
  const [picking, setPicking] = useState<{
    ep: string
    urls: PlayUrl[]
    epUrl?: string
    lineName?: string
  } | null>(null)
  const [busy, setBusy] = useState(false)
  const [scrolled, setScrolled] = useState(false)
  /** 上次看到哪：用于「接着看」提示与集数高亮 */
  const [hist, setHist] = useState<HistoryEntry | null>(null)
  /** 是否已收藏（进页面时读一次） */
  const [favorited, setFavorited] = useState(false)
  /** 上次已发起过详情请求的「站点+id」，用于避免重复拉取 */
  const detailReqRef = useRef('')
  /** 自动换源时的提示文案（空串表示不显示） */
  const [switchHint, setSwitchHint] = useState('')
  /**
   * 下载任务表：key 是集名，value 是进度。
   *
   * 用集名当 key 而不是 url：url 可能很长且带 token，
   * 而集名在界面上是稳定的（同一集不会换名字）。
   */
  const [downloads, setDownloads] = useState<
    Record<string, { taskId: string; percent: number }>
  >({})
  /** 当前站点显示名：详情页要告诉用户「这片来自哪个源」 */
  const [currentSiteName, setCurrentSiteName] = useState('')
  /**
   * 当前站点所属的**订阅名**（潇洒 / 藤原 / 官源…）。
   *
   * 站点名只说明「是哪个站」（懂片帝、布布），但同一个站名可能在多个
   * 订阅里各有一份、内容还不一样。用户要判断「这片是从哪个订阅来的」，
   * 必须看到订阅名 —— 换源时也能一眼分清该去哪个订阅找。
   */
  const [currentSubName, setCurrentSubName] = useState('')

  // 进页面就查一次收藏状态 + 站点名（都很便宜，失败不影响浏览）
  useEffect(() => {
    setFavorited(isFavorite(siteKey, item.id))
  }, [siteKey, item.id])

  useEffect(() => {
    let alive = true
    void (async () => {
      try {
        // 站点名来自 snapshot，订阅名来自订阅列表：
        // 站点的 `origin` 就是订阅 id，据此反查订阅名。
        const [s, subs] = await Promise.all([snapshot(), listSubscriptions()])
        if (!alive) return
        const hit = s.sites.find((x) => x.key === siteKey)
        if (hit) {
          setCurrentSiteName(hit.name)
          const sub = subs.find((x) => x.id === hit.origin)
          if (sub) setCurrentSubName(sub.name || '')
        }
      } catch {
        /* 拿不到就留空，详情页会退回显示 siteKey */
      }
    })()
    return () => {
      alive = false
    }
  }, [siteKey])

  useEffect(() => {
    let alive = true
    // ## 同一部片只请求一次
    //
    // 日志里发现同一部片被连续请求三次（234ms / 259ms / 628ms），
    // 加剧了共享 JVM 的排队压力。用 ref 记住上次请求过的（站点+id），
    // 相同就跳过 —— 防住 React 重复挂载 / 路由重复 push 造成的重复拉取。
    const reqKey = `${siteKey}\u0000${item.id}`
    if (detailReqRef.current === reqKey) return
    detailReqRef.current = reqKey

    void (async () => {
      setLoading(true)
      setError('')
      let detailName = ''
      try {
        const d = await detail(siteKey, item.id)
        if (alive) setData(d)
        detailName = (d?.name || '').trim()
        // 历史查询失败不影响详情展示
        try {
          const h = await historyGet(siteKey, item.id)
          if (alive) setHist(h)
        } catch {
          if (alive) setHist(null)
        }
      } catch (e) {
        if (alive) setError(errText(e))
      } finally {
        if (alive) setLoading(false)
      }
      // ## 豆瓣类条目自动跳去搜索（与 WinBox 行为一致）
      //
      // 豆瓣站点（`csp_Douban`，id 形如 `msearch:123`）**天生只给榜单元数据**：
      // 海报、评分、简介都有，但 `episodes` 恒为空 —— 它没有任何可播地址。
      // 实测「潇洒」的豆瓣站首页 20 条、详情 0 集，就是这个原因。
      //
      // 用户点这类条目的真实意图是「我要看这部片」，所以正确动作是
      // 拿片名去全部订阅里搜一遍，从真正有片源的站点里挑。
      // WinBox 能播潇洒的豆瓣榜单，靠的也是这个跳转。
      //
      // 只对**明确是元数据源**的条目跳（id 带 `msearch:` 前缀）：
      // 普通站点偶尔返回空 episodes（网络抖动）时绝不能跳，
      // 否则会变成「详情 → 搜索 → 详情 → …」的循环。
      const pickName = (v: string | undefined) => (v ?? '').trim()
      const isIdLike = (v: string) =>
        /^msearch:/i.test(v) || /^\d+$/.test(v) || v === item.id
      const candidates = [pickName(detailName), pickName(item.name)].filter(
        (v) => v && !isIdLike(v),
      )
      const name = candidates[0] ?? ''
      const isMetaSource = /^msearch:/i.test(item.id)
      /**
       * ## 元数据源一律直接跳搜索
       *
       * `msearch:` 前缀是「豆瓣/片单类元数据源」的固定标记 ——
       * 这类站点**天生只有榜单元数据**（海报/评分/简介），
       * 不存在可播地址。之前尝试用「有没有集数」来判断，实测两个坑：
       *
       * 1. `csp_Douban` 返回 0 集 → 能跳；
       * 2. `csp_PianDan`（摸鱼儿的 🌕️┆片单┆精选）返回 **1 个占位集**
       *    → 判成「有集数」→ 不跳 → 用户点了条目**什么都不发生**。
       *    日志证据：`Douban#2 / msearch:云初令 详情 ok：1 集`
       *
       * 既然 `msearch:` 这个前缀本身就意味着「这是元数据，播不了」，
       * 就不该再猜集数，直接跳。
       */
      if (alive && isMetaSource && name && onSearchOther) {
        onSearchOther(name)
      }
    })()
    return () => {
      alive = false
    }
  }, [siteKey, item.id, onSearchOther])

  /**
   * `lineName` 是该集所属线路名（`vod_play_from`）：网盘 JAR 源要靠它判断
   * 夸克/UC/百度，必须和剧集标识一起传给 `play(siteKey, flag, line)`。
   */
  const openEpisode = async (epUrl: string, epName: string, lineName?: string) => {
    if (busy) return
    setBusy(true)
    try {
      const urls = await play(siteKey, epUrl, lineName)
      /**
       * 只要求「有 url」，不再强制 parse===0。
       *
       * `parse` 的语义：0=直链可播，1=需嗅探，2=需 WebView 解析。
       * 但大量源把**真正的 m3u8 直链**也标成 parse:1（实测「黄色仓库」
       * 就是这样，url 本身是合法可播的 m3u8）。
       * 之前 `u.parse === 0` 会把这类全过滤掉 → 只弹选择框但不播，
       * 用户看到的就是「点了不出播放页」。
       *
       * 所以这里先按「有 url 就算可用」处理，把 parse 仅当作提示。
       */
      const playable = urls.filter((u) => u.url && u.url.startsWith('http'))
      if (playable.length === 0) {
        if (urls.length > 0) {
          setPicking({ ep: epName, urls })
          return
        }
        // ## 拿不到地址 → 逐级兜底
        //
        // 1. 本站其他线路（成本最低：只需一次 play 调用）
        // 2. 跨站换源（成本高：要重新聚合搜索 + 拉详情）
        // 3. 都没有才报错
        //
        // 用户真正想要的是「把这一集放出来」，而不是知道哪个源坏了。
        if (await tryOtherLines(epName)) return
        const ok = await autoSwitch(epName)
        if (!ok) toast('这一集在多个站点都拿不到地址', 'error')
        return
      }
      if (playable.length === 1) {
        await startPlay(playable[0], epName, epUrl, lineName)
      } else {
        setPicking({ ep: epName, urls: playable, epUrl, lineName })
      }
    } catch (e) {
      // 播放地址获取本身抛错（源内部异常、超时）也走兜底
      if (await tryOtherLines(epName)) return
      const ok = await autoSwitch(epName)
      if (!ok) toast(errText(e), 'error')
    } finally {
      setBusy(false)
    }
  }

  /**
   * 下载一集到本地。
   *
   * 流程：先 play 拿到真实可播地址 → 交给后端下载。
   * 不能直接下 `ep.url` —— 那通常是一个**跳转页**而不是媒体文件。
   */
  const startDownload = async (epUrl: string, epName: string, lineName?: string) => {
    if (downloads[epName]) return
    setBusy(true)
    try {
      const urls = await play(siteKey, epUrl, lineName)
      const first = urls.find((u) => u.url && u.url.startsWith('http'))
      if (!first) {
        toast('这一集拿不到下载地址', 'error')
        return
      }
      const taskId = `${siteKey}-${Date.now()}`
      // 文件名带上片名和集名，方便在 downloads 目录里认出来
      const filename = `${title || 'video'} ${epName}`
      setDownloads((p) => ({ ...p, [epName]: { taskId, percent: 0 } }))
      await downloadStart(taskId, first.url, filename, first.headers ?? {})
      toast(`开始下载「${epName}」`, 'ok')
    } catch (e) {
      setDownloads((p) => {
        const n = { ...p }
        delete n[epName]
        return n
      })
      toast(errText(e), 'error')
    } finally {
      setBusy(false)
    }
  }

  /** 订阅下载进度事件 */
  useEffect(() => {
    const un1 = onDownloadProgress((e) => {
      setDownloads((p) => {
        const next: typeof p = {}
        for (const [k, v] of Object.entries(p)) {
          if (v.taskId === e.taskId) next[k] = { ...v, percent: e.percent }
          else next[k] = v
        }
        return next
      })
    })
    const un2 = onDownloadDone((e) => {
      if (e.ok) {
        toast('下载完成，文件在 downloads 目录', 'ok')
        // 进度置为 100 表示完成（角标显示 ✓）
        setDownloads((p) => {
          const next: typeof p = {}
          for (const [k, v] of Object.entries(p)) {
            if (v.taskId === e.taskId) next[k] = { ...v, percent: 100 }
            else next[k] = v
          }
          return next
        })
      } else {
        toast(`下载失败：${e.error ?? '未知原因'}`, 'error')
        setDownloads((p) => {
          const next: typeof p = {}
          for (const [k, v] of Object.entries(p)) {
            if (v.taskId !== e.taskId) next[k] = v
          }
          return next
        })
      }
    })
    return () => {
      un1()
      un2()
    }
  }, [toast])

  /**
   * 同一站点的**其他线路**里找同一集重试。
   *
   * ## 为什么这个优先于「自动换源」
   *
   * 很多源给多条线路（如「百度无限#1 / 夸克无限#2 / 量子」），每条线路
   * 各有一套完整剧集。单条线路挂掉（CDN 抽风、该线路限流）非常常见，
   * 而**换线路的成本极低**：同一部片、已加载好的详情、只多一次 play 调用。
   *
   * 自动换源则要重新聚合搜索 + 拉详情（十几秒），而且找到的站点
   * 未必比当前站点的其他线路更靠谱。
   *
   * 所以顺序是：当前线路 → 本站其他线路 → 跨站换源。
   *
   * 返回 true 表示已在其他线路找到可播地址并开始播放。
   */
  const tryOtherLines = async (epName: string): Promise<boolean> => {
    // 只有一条线路就没得换
    if (playLines.length <= 1) return false
    // 集数序号：不同线路的集名写法可能不同（「第05集」vs「EP05」），
    // 按序号匹配才稳
    const num = /(\d+)/.exec(epName)?.[1]
    const curIdx = lineIdx

    for (let i = 0; i < playLines.length; i++) {
      if (i === curIdx) continue
      const line = playLines[i]
      // 优先按序号找同一集；找不到就跳过这条线路
      // （不拿「第一集」凑数，否则用户想看第 5 集却播了第 1 集）
      const want = num
        ? line.list.find((e) => new RegExp(`(\\d+)`).exec(e.name)?.[1] === num)
        : line.list.find((e) => e.name === epName)
      if (!want) continue
      try {
        const urls = await play(siteKey, want.url, line.name)
        const first = urls.find((u) => u.url && u.url.startsWith('http'))
        if (!first) continue
        // 切到这条线路（界面上的选中态也要跟着变，否则用户看到的
        // 是「还在原线路」但实际播的是另一条）
        setLineIdx(i)
        toast(`原线路无地址，已切到「${line.name || `线路 ${i + 1}`}」`, 'ok')
        await startPlay(first, want.name, want.url, line.name)
        return true
      } catch {
        continue
      }
    }
    return false
  }

  /**
   * 自动换源：拿片名去其他站点找同一集，找到就跳过去播。
   *
   * 返回 true 表示已找到可用片源（后续动作由新页面接管）。
   */
  const autoSwitch = async (epName: string): Promise<boolean> => {
    if (!title) return false
    setSwitchHint('正在其他站点寻找这一集…')
    try {
      const cands = await switchCandidates(title, epName, siteKey)
      if (cands.length === 0) {
        setSwitchHint('')
        return false
      }
      // 逐个候选试详情 + 取播放地址，第一个成功的就用
      for (const c of cands) {
        try {
          const d = await detail(c.siteKey, c.vodId)
          const eps = d?.episodes ?? []
          if (eps.length === 0) continue
          // 找同名/同序号的集
          const want = eps.find((e) => e.name === epName) ?? eps[0]
          const urls = await play(c.siteKey, want.url, want.source)
          const first = urls.find((u) => u.url && u.url.startsWith('http'))
          if (!first) continue
          setSwitchHint('')
          toast(`已切到「${c.siteName}」播放`, 'ok')
          await startPlay(first, want.name, want.url, want.source)
          return true
        } catch {
          continue
        }
      }
      setSwitchHint('')
      return false
    } catch {
      setSwitchHint('')
      return false
    }
  }

  /**
   * 进入播放页。
   *
   * ## 为什么这里**不再**调用 playerOpen
   *
   * 原来这里先 `await playerOpen(...)` 启动 mpv，然后才 `onPlayed`
   * 切到播放页 —— 而播放页现在优先用内置 `<video>`。
   * 结果就是**两个播放器同时在跑**：mpv 的独立窗口浮在界面上，
   * 底下还叠着内置画面，用户看到「内置和 mpv 同时出现在一个画面」。
   *
   * 现在职责分离：
   * - 这里只负责把地址和上下文传给播放页
   * - 由播放页决定用内置内核还是回落 mpv（只在需要时启动 mpv）
   */
  const startPlay = async (
    u: PlayUrl,
    epName: string,
    epFlag?: string,
    lineName?: string,
  ) => {
    try {
      setPicking(null)
      // 把当前线路的完整剧集列表一起带进播放页：
      // 播放器要靠它做「上一集/下一集」和「选集面板」。
      // 不这么做的话，每换一集都得回源站重新拉一次详情（慢且易失败）。
      const list = (activeLine?.list ?? []).map((e) => ({
        name: e.name,
        url: e.url,
        source: e.source,
      }))
      const idx = list.findIndex((e) => e.name === epName)
      // `epFlag` 是这一集在源站里的**剧集标识**（`episodes[].url`），
      // 和解析后的直链 `u.url` 是两回事。历史记录要存标识：
      // 直链带 CDN 签名会过期，标识不会。播放页拿到标识会自己
      // 再调一次 play() 换直链（见 Player 的解析 effect）。
      const flag = epFlag ?? list.find((e) => e.name === epName)?.url
      onPlayed({
        siteKey,
        vodId: data?.id ?? item.id,
        vodName: data?.name ?? item.name,
        pic: data?.pic ?? item.pic,
        episodeName: epName,
        // 先给直链让这一集立刻能播；标识另存一份供历史使用
        episodeUrl: flag ?? u.url,
        // 线路名：网盘 JAR 源续播/换集时要靠它当 flag
        episodeSource: lineName ?? activeLine?.name ?? '',
        playUrl: u.url,
        // 网盘/官源直链往往要带 Cookie/Referer/UA：详情页已经拿到了，必须一并
        // 带进播放页，否则播放页以为“已是直链”跳过 play()，头就丢了 → 403。
        playHeaders: u.headers ?? {},
        playContentType: u.contentType,
        episodes: list.length > 0 ? list : undefined,
        episodeIndex: idx >= 0 ? idx : undefined,
      })
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  /**
   * 展示用片名。
   *
   * ## 为什么不能直接 `data?.name ?? item.name`
   *
   * 1. `??` 只在 null/undefined 时回退，**空字符串也会被采用** ——
   *    源解析不出名字时返回 ""，标题就变空白。
   * 2. 豆瓣类源的 id 形如 `msearch:36449466`，一旦被当成片名，
   *    标题就是那串数字，聚合搜索也会拿它当关键词（永远搜不到）。
   *
   * 所以这里按优先级取第一个「像片名」的值。
   */
  const looksLikeId = (v: string) =>
    /^msearch:/i.test(v) || /^\d+$/.test(v) || v === item.id

  const title = useMemo(() => {
    const candidates = [data?.name, item.name].map((x) => (x ?? '').trim())
    const good = candidates.find((x) => x && !looksLikeId(x))
    // 全都像 id 时退而求其次，至少显示点东西
    return good || candidates.find((x) => x) || ''
  }, [data?.name, item.name])
  /**
   * 选集按**播放线路**分组。
   *
   * ## 为什么必须分组
   *
   * TVBox 源的 `vod_play_from` 会给出多条线路（师兄/大师兄/量子…），
   * 每条第线路都有完整的一套集数。原来全部平铺成一个列表，
   * 330 集挤在一起，用户既找不到「第 12 集」，也分不清哪几集是同一条线路。
   *
   * 现在先列线路（= 播放源），用户选定一条后只看它的集数 ——
   * 这也是所有电视端播放器的通行做法。
   */
  const playLines = useMemo(() => {
    const eps = data?.episodes ?? []
    const map = new Map<string, typeof eps>()
    for (const ep of eps) {
      const key = ep.source && ep.source.trim() ? ep.source.trim() : ''
      if (!map.has(key)) map.set(key, [])
      map.get(key)!.push(ep)
    }
    return Array.from(map.entries()).map(([name, list]) => ({ name, list }))
  }, [data?.episodes])

  /** 当前选中的线路（空串表示第一条） */
  const [lineIdx, setLineIdx] = useState(0)
  const activeLine = playLines[lineIdx] ?? playLines[0]

  /**
   * 记住「这部片上次用的是哪条线路」。
   *
   * ## 为什么需要
   *
   * 用户选了「青山蓝光」、点开某一集看完、返回详情页 —— 结果线路又跳回
   * 第一条（默认「PO蓝光」），选集高亮也没有。用户想接着看必须重新找
   * 一遍线路和集数，非常烦。
   *
   * ## 存什么
   *
   * 存**线路名**而不是下标：线路顺序会随源更新变化，下标会错位。
   */
  const lineKey = `mediahub.line.${siteKey}.${item.id}`

  /** 用户点线路：更新并落盘 */
  const pickLine = useCallback(
    (i: number) => {
      setLineIdx(i)
      const name = playLines[i]?.name ?? ''
      try {
        if (name) localStorage.setItem(lineKey, name)
        else localStorage.removeItem(lineKey)
      } catch {
        /* 存储失败不影响使用 */
      }
    },
    [playLines, lineKey],
  )

  /**
   * 进入页面 / 剧集加载完后恢复线路。
   *
   * ## 必须只跑一次
   *
   * `playLines` 是 useMemo 产出的**新数组**，剧集任何变化都会换引用。
   * 如果拿它当依赖，用户手动点线路后 effect 会重跑并把 lineIdx 覆盖回去 ——
   * 表现就是「选了青山蓝光，过一会儿又跳回第一条」，播出来的集数也对不上。
   *
   * 所以用一个 ref 记住「已经恢复过」，之后不再干预用户的选择。
   */
  const lineRestoredRef = useRef(false)
  useEffect(() => {
    if (lineRestoredRef.current) return
    if (playLines.length === 0) return
    lineRestoredRef.current = true
    // 单线路无需恢复
    if (playLines.length === 1) {
      setLineIdx(0)
      return
    }
    let saved = ''
    try {
      saved = localStorage.getItem(lineKey) ?? ''
    } catch {
      saved = ''
    }
    if (saved) {
      const hit = playLines.findIndex((l) => l.name === saved)
      if (hit >= 0) {
        setLineIdx(hit)
        return
      }
    }
    // 退而求其次：按历史记录里的集名反查线路
    const lastEp = hist?.episodeName
    if (lastEp) {
      const hit = playLines.findIndex((l) => l.list.some((e) => e.name === lastEp))
      if (hit >= 0) setLineIdx(hit)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [playLines, hist?.episodeName, lineKey])

  const longContent = (data?.content ?? '').length > 120

  /**
   * 信息区字段拆成两类，配合「铺满两侧」的饱满布局：
   * - 短字段（年份/地区/类型/站点）→ 横向胶囊流，一行占满宽度
   * - 长字段（导演/演员）→ 各占整行，值可换行
   *
   * 之前统一塞进 4.5rem+1fr 的竖排窄表，右侧大片空间浪费，
   * 用户反馈「单薄」。胶囊流把短信息横向铺开，密度和饱满度都上来。
   */
  const shortChips: Array<{ label: string; value: string }> = []
  const longRows: Array<{ label: string; value: string }> = []
  if (data?.year) shortChips.push({ label: '年份', value: data.year })
  if (data?.area) shortChips.push({ label: '地区', value: data.area })
  if (data?.cate) shortChips.push({ label: '类型', value: data.cate })
  // 播放源：当前用的是哪个订阅站点（用户需要知道片源来自哪）
  // 订阅名放在站点名前面：先说明「来自哪个订阅」，再说「哪个站」。
  // 同一个站名可能在多个订阅里各有一份、内容还不一样，
  // 光看站名分不清是哪份配置。
  if (currentSubName) shortChips.push({ label: '订阅', value: currentSubName })
  shortChips.push({ label: '站点', value: currentSiteName || item.name || '未知' })
  if (data?.director) longRows.push({ label: '导演', value: data.director })
  if (data?.actors) longRows.push({ label: '演员', value: data.actors })
  // 「选集 共 N 集」不再放进信息表：下方已有独立的「选集 (N)」标题，
  // 两处都写集数属于重复信息，且 286 集与 26 集并列会让用户困惑
  // （前者是所有线路的总和，后者是当前线路的集数）。

  return (
    <div className="detail">
      <TopBar title={title} showBack onBack={onBack} scrolled={scrolled} />

      <div
        className="detail__scroll"
        onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 8)}
      >
        {loading ? (
          <div className="detail__head">
            <div className="skeleton detail__poster-skeleton" />
            <div className="detail__info">
              <div className="skeleton detail__line" style={{ width: '40%', height: '2rem' }} />
              <div className="skeleton detail__line" style={{ width: '25%' }} />
              <div className="skeleton detail__line" style={{ width: '70%' }} />
              <div className="skeleton detail__line" style={{ width: '62%' }} />
            </div>
          </div>
        ) : error ? (
          <div className="state-block state-block--error">
            <div className="state-block__title">详情加载失败</div>
            <div className="state-block__desc">{error}</div>
            <Focusable
              id="detail-retry"
              group="empty"
              className="btn btn--primary"
              onActivate={() => {
                setError('')
                setLoading(true)
                void (async () => {
                  try {
                    const d = await detail(siteKey, item.id)
                    setData(d)
                  } catch (e) {
                    setError(errText(e))
                  } finally {
                    setLoading(false)
                  }
                })()
              }}
            >
              重试
            </Focusable>
          </div>
        ) : (
          <>
            <div className="detail__head">
              <div className="detail__poster">
                <Poster src={data?.pic ?? item.pic} name={title} />
              </div>
              <div className="detail__info">
                <h1 className="detail__title">{title}</h1>
                {data?.remarks ? (
                  <div className="detail__remarks">
                    {/* 只显示「更新到多少集」。
                        源给的备注常是一整段排播公告（如优酷《疾风劲草》：
                        「[点映结局] 12集全（优酷VIP会员12月7日至12月11日…
                        SVIP每个更新日提前多看1集…）」），铺满三行还挤掉
                        后面的元数据。用户真正要看的只有集数进度。 */}
                    <span className="detail__tag" title={data.remarks}>
                      {shortRemarks(data.remarks)}
                    </span>
                  </div>
                ) : null}
                {/*
                  元数据区：短字段横向胶囊流（占满宽度）+ 长字段整行。
                  缺字段整项不渲染，不出现空标签。
                */}
                <div className="detail__metachips">
                  {shortChips.map((c) => (
                    <span className="detail__metachip" key={c.label}>
                      <b>{c.label}</b>
                      <span>{c.value}</span>
                    </span>
                  ))}
                </div>
                {longRows.length > 0 ? (
                  <dl className="detail__metarows">
                    {longRows.map((row) => (
                      <div className="detail__metarow" key={row.label}>
                        <dt>{row.label}</dt>
                        <dd>{row.value}</dd>
                      </div>
                    ))}
                  </dl>
                ) : null}
                {/*
                  兜底入口：无论当前源有没有可播地址，都允许用户
                  一键拿片名去**其他订阅**里搜。
                  豆瓣类站点（只给元数据）天然走这里；
                  普通站点片源失效时也能用它换源。
                */}
                <div className="detail__actions">
                  <Focusable
                    id="detail-search-other"
                    group="head"
                    className="btn btn--ghost detail__resume-btn"
                    onActivate={() => {
                      // 直接进搜索结果页：那里有跨订阅的完整结果、
                      // 按站点分组、还能继续翻页。
                      if (!title) {
                        toast('这个片源没有提供片名，无法搜索', 'error')
                        return
                      }
                      onSearchOther?.(title)
                    }}
                    ariaLabel="在其他片源中搜索"
                  >
                    在其他片源中搜索
                  </Focusable>

                  {/*
                    收藏：按「站点 + 片 id」存本地收藏夹。
                    id 只在所属站内唯一（豆瓣类站点都是 msearch:xxx），
                    所以必须带上 siteKey，否则跨站会互相覆盖。
                  */}
                  <Focusable
                    id="detail-fav"
                    group="head"
                    className={[
                      'btn',
                      'detail__resume-btn',
                      favorited ? 'btn--primary' : 'btn--ghost',
                    ]
                      .filter(Boolean)
                      .join(' ')}
                    onActivate={() => {
                      const on = toggleFavorite(siteKey, {
                        id: item.id,
                        name: title || item.name,
                        pic: data?.pic ?? item.pic,
                        remarks: data?.remarks ?? item.remarks,
                      })
                      setFavorited(on)
                      toast(on ? '已加入收藏' : '已取消收藏', 'info')
                    }}
                    ariaLabel={favorited ? '取消收藏' : '收藏'}
                  >
                    {favorited ? <IconStarFilled size={16} /> : <IconStar size={16} />}
                    {favorited ? '已收藏' : '收藏'}
                  </Focusable>

                  {/*
                    分享：把片名与来源复制到剪贴板。
                    桌面端没有系统分享面板，复制文本是最实用的形态 ——
                    用户能直接粘给朋友。
                  */}
                  <Focusable
                    id="detail-share"
                    group="head"
                    className="btn btn--ghost detail__resume-btn"
                    onActivate={() => {
                      const parts = [title || item.name]
                      if (data?.year) parts.push(`(${data.year})`)
                      const line = parts.filter(Boolean).join(' ')
                      const text = `${line}\n来自暮光 · 片源：${currentSiteName || siteKey}`
                      void (async () => {
                        try {
                          await navigator.clipboard.writeText(text)
                          toast('已复制影片信息', 'info')
                        } catch {
                          // 剪贴板被拒（无权限/非安全上下文）时退回到旧接口
                          try {
                            const ta = document.createElement('textarea')
                            ta.value = text
                            ta.style.position = 'fixed'
                            ta.style.opacity = '0'
                            document.body.appendChild(ta)
                            ta.select()
                            document.execCommand('copy')
                            document.body.removeChild(ta)
                            toast('已复制影片信息', 'info')
                          } catch {
                            toast('复制失败，请手动记录片名', 'error')
                          }
                        }
                      })()
                    }}
                    ariaLabel="分享"
                  >
                    <IconShare size={16} />
                    分享
                  </Focusable>
                </div>
                {/*
                  影片简介：加标题，和上面的信息表分开。
                  源没返回简介时也给一句说明，避免整块消失让用户以为漏渲染。
                */}
                <div className="detail__desc">
                  <h2 className="detail__desc-title">影片简介</h2>
                  {data?.content ? (
                    <>
                      <p className={expanded || !longContent ? '' : 'u-clamp-4'}>
                        {data.content}
                      </p>
                      {longContent ? (
                        <button
                          type="button"
                          className="detail__expand"
                          onClick={() => setExpanded((v) => !v)}
                        >
                          {expanded ? '收起' : '展开全部'}
                        </button>
                      ) : null}
                    </>
                  ) : (
                    <p className="u-muted">该片源没有提供简介。</p>
                  )}
                </div>
              </div>
            </div>

            <section className="detail__eps">
              {/*
                ## 布局：播放源（一行） → 选集(N) → 集数网格
                
                这是电视端/播放器通行排法，也是用户明确要的形态：
                  播放源  [线路A][线路B][预告][花絮]
                  选集(15)
                  [1][2][3]...[15]
                
                线路标签本身不显示集数角标（那是干扰），
                总集数放「选集(N)」标题里 —— 用户看的是「这部片有几集」，
                而不是「每条线路各几集」。
              */}
              {/*
                播放源一行：**只要有一条线路就显示**。

                原来写成 `playLines.length > 1`，单线路时整行都不渲染 ——
                于是「选集」标题直接贴在简介下面，两块糊在一起
                （用户反馈「播放源和选集挤到一起」，木偶 4K 就是单线路）。
                单线路也显示，用户能明确看到「当前在哪个源」，
                区块之间的视觉分隔也稳定。
              */}
              {playLines.length > 0 ? (
                <div className="detail__lines">
                  <span className="detail__lines-label">播放源</span>
                  <div className="detail__lines-list">
                    {playLines.map((ln, i) => (
                      <Focusable
                        key={`${ln.name}-${i}`}
                        id={`detail-playline-${i}`}
                        group="playlines"
                        className={[
                          'detail__line-chip',
                          i === lineIdx ? 'is-on' : '',
                        ]
                          .filter(Boolean)
                          .join(' ')}
                        onActivate={() => pickLine(i)}
                        ariaLabel={ln.name || `线路 ${i + 1}`}
                        title={ln.name}
                      >
                        {ln.name || `线路 ${i + 1}`}
                      </Focusable>
                    ))}
                  </div>
                </div>
              ) : null}

              <div className="detail__eps-head">
                <h2 className="detail__eps-title">
                  选集
                  {activeLine ? ` (${activeLine.list.length})` : ''}
                </h2>
                {busy ? <span className="u-dim">　正在解析…</span> : null}
                {switchHint ? (
                  <span className="detail__switch-hint">{switchHint}</span>
                ) : null}
              </div>

              {/* 接着看：有历史时置顶，避免用户在几十集里找"上次那集" */}
              {hist && !hist.finished ? (
                <div className="detail__resume">
                  <div className="detail__resume-info">
                    <span className="detail__resume-label">继续观看</span>
                    <span className="detail__resume-ep">
                      {hist.episodeName}
                      {hist.durationMs > 0
                        ? ` · 已看 ${Math.round((hist.positionMs / hist.durationMs) * 100)}%`
                        : ''}
                    </span>
                  </div>
                  <Focusable
                    id="detail-resume"
                    group="resume"
                    className="btn btn--primary detail__resume-btn"
                    disabled={busy}
                    onActivate={() => {
                      const ep = (data?.episodes ?? []).find(
                        (e) => e.name === hist.episodeName,
                      )
                      void openEpisode(
                        ep?.url ?? hist.episodeUrl,
                        hist.episodeName,
                        ep?.source ?? hist.source,
                      )
                    }}
                  >
                    <IconPlay size={16} />
                    接着看
                  </Focusable>
                  <Focusable
                    id="detail-resume-forget"
                    group="resume"
                    className="btn btn--ghost detail__resume-btn"
                    onActivate={() => setHist(null)}
                  >
                    从头看
                  </Focusable>
                </div>
              ) : null}

              {(data?.episodes ?? []).length === 0 ? (
                /*
                 * 这个站点没给播放列表。
                 *
                 * **不要**在这里自动跳走 —— 那会造成死循环
                 * （详情 → 跳搜索 → 再点 → 再跳）。
                 * 只给出清楚的原因和手动入口，让用户自己决定。
                 */
                <div className="state-block">
                  <div className="state-block__title">这个站点没有提供播放地址</div>
                  <div className="state-block__desc">
                    站点「{currentSiteName || siteKey}」只返回了影片信息
                    （海报/简介/演员），没有剧集列表。可以换其他站点，
                    或用片名去全部订阅里搜一遍。
                  </div>
                  <div className="vod__empty-actions">
                    <Focusable
                      id="detail-goto-search"
                      group="empty"
                      className="btn btn--primary"
                      onActivate={() => {
                        if (title) onSearchOther?.(title)
                      }}
                    >
                      用片名搜索其他片源
                    </Focusable>
                    <Focusable
                      id="detail-back-from-empty"
                      group="empty"
                      className="btn btn--ghost"
                      onActivate={onBack}
                    >
                      返回
                    </Focusable>
                  </div>
                </div>
              ) : (
                <div className="detail__ep-grid">
                  {(activeLine?.list ?? []).map((ep, idx) => {
                    // 高亮上次看的那一集
                    const isLast = hist?.episodeName === ep.name
                    const dl = downloads[ep.name]
                    return (
                      <div className="detail__ep-wrap" key={`${ep.url}-${idx}`}>
                        <Focusable
                          id={`detail-ep-${idx}`}
                          group="eps"
                          className={[
                            'detail__ep',
                            isLast ? 'detail__ep--last' : '',
                            dl ? 'detail__ep--downloading' : '',
                          ]
                            .filter(Boolean)
                            .join(' ')}
                          disabled={busy}
                          onActivate={() => void openEpisode(ep.url, ep.name, ep.source)}
                          ariaLabel={ep.name}
                        >
                          {/*
                            集名为「第 N 集」时只显示 N：
                            一屏几十个「第 12 集」的大按钮太占地方，
                            纯数字更像播放器的集数选择器。
                            其它名字（预告/花絮/第01集）原样显示。

                            ★ 必须包一层 `.detail__ep-label`：
                              `.detail__ep` 是 flex 容器，`text-overflow: ellipsis`
                              对它里面的裸文本**不生效** —— 集名超长时既不省略，
                              还会被硬挤成一排碎片（实测木偶 4K《两京十五日》
                              的集名是 `[L 两！井！10！五！日]S01E01.mp4[4.42GB]`，
                              界面上就成了 `五！日]S01EC` 这种互相粘连的残片）。
                          */}
                          {/*
                            显示用「精简集号」：网盘源的集名是整条文件名
                            （`[L 两！井！10！五！日]S01E01.mp4[4.42GB]`），
                            原样塞进按钮会显示不全、还把整行挤成一团。
                            `title` 保留全名，悬停可看完整信息。
                          */}
                          <span className="detail__ep-label" title={ep.name}>
                            {shortEpisodeLabel(ep.name, idx)}
                          </span>
                        </Focusable>
                        {/*
                          下载角标：悬停才显示，不干扰选集。
                          下载中显示百分比，完成后变成 ✓，可点击打开目录。
                        */}
                        {dl ? (
                          <button
                            type="button"
                            className="detail__ep-dl is-active"
                            onClick={() => {
                              if (dl.percent >= 100) void downloadOpenDir()
                              else void downloadCancel(dl.taskId)
                            }}
                            title={dl.percent >= 100 ? '下载完成，点击打开文件夹' : '点击取消下载'}
                          >
                            {dl.percent >= 100
                              ? '✓'
                              : dl.percent < 0
                                ? '…'
                                : `${Math.round(dl.percent)}`}
                          </button>
                        ) : (
                          <button
                            type="button"
                            className="detail__ep-dl"
                            onClick={() => void startDownload(ep.url, ep.name, ep.source)}
                            title="下载这一集到本地"
                          >
                            ↓
                          </button>
                        )}
                      </div>
                    )
                  })}
                </div>
              )}
            </section>
          </>
        )}
        <div className="detail__bottom-pad" />
      </div>

      {picking ? (
        <div className="detail__modal" role="dialog" aria-modal="true">
          <div className="detail__modal-panel">
            <h3 className="detail__modal-title">选择线路 · {picking.ep}</h3>
            <div className="detail__modal-list">
              {picking.urls.map((u, i) => (
                <Focusable
                  key={`${u.url}-${i}`}
                  id={`detail-line-${i}`}
                  group="lines"
                  className="detail__line-item"
                  onActivate={() => void startPlay(u, picking.ep, picking.epUrl, picking.lineName)}
                >
                  <IconPlay size={16} />
                  <span className="u-ellipsis">{u.name || `线路 ${i + 1}`}</span>
                  {u.parse !== 0 ? <span className="u-dim detail__line-flag">需解析</span> : null}
                </Focusable>
              ))}
            </div>
            <div className="detail__modal-foot">
              <Focusable
                id="detail-line-cancel"
                group="lines"
                className="btn btn--ghost"
                onActivate={() => setPicking(null)}
              >
                取消
              </Focusable>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  )
}
