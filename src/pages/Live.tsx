// Live.tsx — 直播页：左栏分组导航、右栏频道网格。
//
// ## 布局职责
//
// 左栏**只做分组导航**：过滤框 + 按直播源折叠的分组树。
// 不放播放器、不放直播源管理 —— 左栏要窄要静，才扫得快。
//
// 点频道 → 解析地址 → 跳独立播放页（PlayerPage）。直播源管理在顶部工具栏的弹窗里。
//
// 上千频道必须分页渲染，一次性铺 5000 个 DOM 会直接卡死低端机。
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Focusable } from '../components/Focusable'
import { Modal, ModalInput } from '../components/Modal'
import { LiveSourceDialog, sourceLabel } from '../components/LiveSourceDialog'
import { LiveFormatBadge } from '../components/LiveFormatBadge'
import { IconPulse, IconRefresh, IconSub } from '../components/Icons'
import { TopBar } from '../components/TopBar'
import type { PushToast } from '../components/Toast'
import {
  activeSubscription,
  addLiveSource,
  epgLoad,
  epgStatus,
  liveGroups,
  liveResolve,
  listLiveSources,
  pickLiveFile,
  probe,
  refreshLiveSource,
  removeLiveSource,
  renameLiveSource,
  toggleLiveSource,
  uiLog,
} from '../lib/ipc'
import type { Health, LiveChannel, LiveGroup, LiveSource } from '../lib/types'
import { errText } from '../lib/types'
import { onApp } from '../lib/appEvents'
import { sortChannelsByName } from '../lib/liveSort'
import { readLastLiveChannelId, rememberLiveChannelId } from '../lib/liveMemory'
import { isLocalLiveSource } from '../lib/liveSourceKind'
import { liveFormatOfSource, normalizeLiveFormat } from '../lib/liveFormat'
import './Live.css'

/** 每页频道数。60 个一页在 1080p 下一屏 5 行以上，翻页手感最好。 */
const PAGE_SIZE = 60
/** 单次体检的频道上限，避免一次探测几百个把源打挂。 */
const PROBE_LIMIT = 200
/** 分组树里最多渲染多少个分组（几千个分组一次铺会卡）。 */
const GROUP_RENDER_LIMIT = 200

interface LiveProps {
  onBack: () => void
  /**
   * 打开播放页。
   *
   * **必须把 ctx 传出去** —— 播放页不自己解析地址，靠 ctx.liveUrl 启动播放器。
   * 漏传会导致：内置黑屏、切 mpv 失败、标题没有台名。
   */
  onPlayed: (ctx: {
    siteKey: string
    vodId: string
    vodName: string
    episodeName: string
    episodeUrl: string
    isLive: boolean
    liveUrl: string
    liveTitle: string
    /** 当前频道 id（播放页换台面板高亮） */
    liveChannelId?: string
    /** 当前可见的直播分组（播放页换台面板使用，与直播页订阅过滤结果一致） */
    liveGroups?: LiveGroup[]
  }) => void
  toast: PushToast
}

export function LivePage({ onBack, onPlayed, toast }: LiveProps) {
  const [groups, setGroups] = useState<LiveGroup[]>([])
  const [sources, setSources] = useState<LiveSource[]>([])
  const [loading, setLoading] = useState(true)
  const [groupId, setGroupId] = useState('__all__')
  const [page, setPage] = useState(0)
  const [probing, setProbing] = useState(false)
  const [scrolled, setScrolled] = useState(false)
  const [epgCount, setEpgCount] = useState(0)
  const [epgLoading, setEpgLoading] = useState(false)
  /** 分组过滤词 */
  const [groupFilter, setGroupFilter] = useState('')
  /** 正在刷新的直播源 id */
  const [busySource, setBusySource] = useState('')
  /** 折叠起来的直播源（其下分组不显示）。默认全部折叠 —— 源一多，展开的列表长到没法看。 */
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set())
  /** 收起的一级来源分区（在线订阅 / 本地导入）；默认展开，点击分区标题切换 */
  const [collapsedSections, setCollapsedSections] = useState<Set<string>>(() => new Set())
  /**
   * 「折叠状态是否已经种子化」。
   *
   * 数据就绪后把所有源折叠一次，之后用户手动展开/折叠的结果必须保留。
   * 声明在这里（而不是第一次用到的地方）是因为「订阅切换后重拉」
   * 那个 effect 要重置它 —— 在它声明之前引用会命中 TDZ，运行时直接抛错。
   */
  const seededRef = useRef(false)
  /**
   * 当前在用的订阅 id。
   *
   * ## 为什么要在这里管订阅
   *
   * 订阅可以自带直播源（藤原就是典型，带 106 个分组 / 15000+ 频道）。
   * 后端返回的 `live_groups` 是所有启用订阅**合并**后的结果，
   * 若不过滤，切到「潇洒」这种不带直播源的订阅后，
   * 直播页仍然显示藤原的全部频道 —— 用户会以为切换没生效。
   *
   * 规则与点播页一致：只显示**当前订阅**自带的分组；
   * 另外用户自己添加的独立直播源不受订阅影响，始终显示。
   */
  const [activeSubId, setActiveSubId] = useState('')
  /** 直播源管理弹窗 */
  const [sourceDlg, setSourceDlg] = useState(false)
  /** 正在拉取地址的频道 id（防止连点） */
  const [opening, setOpening] = useState('')
  /**
   * 台标图片加载失败的频道 id。
   *
   * 失败后才退回首字 + 台名。不能在没加载完时就画首字 ——
   * 那个字是绝对定位、z-index 在图片之下的，图片里只要有透明区域
   * 就会透出来，看起来就像「台标后面糊着一个大字」。
   */
  const [brokenLogos, setBrokenLogos] = useState<Set<string>>(() => new Set())

  /**
   * 上次看的频道 id。
   *
   * 用途：再次进直播页时自动定位到那个台所在的**分组**并把它选中，
   * 右栏直接停在该台那一页 —— 直播用户基本只固定看几个台，
   * 每次都从「全部频道 第 1 页」重新翻是最烦的。
   *
   * 存在 localStorage：重启软件也要记得。
   */
  const [lastChannelId, setLastChannelId] = useState<string>(() => readLastLiveChannelId())
  /** 是否已经做过「自动定位」（只做一次，避免用户手动切换后被拽回去） */
  const restoredRef = useRef(false)

  const rememberChannel = useCallback((ch: LiveChannel) => {
    setLastChannelId(ch.id)
    rememberLiveChannelId(ch.id)
  }, [])

  /**
   * 通用输入/确认模态框。
   *
   * 用它替掉 `window.prompt` / `window.confirm` —— WebView2 的原生弹框
   * 标题是 `tauri.localhost`，样式完全不跟主题，和影院风界面割裂。
   */
  const [dlg, setDlg] = useState<{
    kind: 'addSource' | 'rename' | 'remove' | 'epg' | null
    source?: LiveSource
  }>({ kind: null })
  const [dlgSpec, setDlgSpec] = useState('')
  const [dlgName, setDlgName] = useState('')
  const [dlgError, setDlgError] = useState('')
  const [dlgBusy, setDlgBusy] = useState(false)

  /** 打开模态框时重置输入与错误 */
  const openDlg = (kind: NonNullable<typeof dlg.kind>, source?: LiveSource) => {
    setDlgSpec('')
    setDlgName(source?.name ?? '')
    setDlgError('')
    setDlgBusy(false)
    setDlg({ kind, source })
  }
  const closeDlg = () => {
    setDlg({ kind: null })
    setDlgError('')
    setDlgBusy(false)
  }

  const healthRef = useRef<Map<string, Health>>(new Map())
  const [, forceTick] = useState(0)

  // ───────────────────────── 数据加载 ─────────────────────────

  const load = useCallback(async () => {
    setLoading(true)
    try {
      const [g, s, act] = await Promise.all([
        liveGroups(),
        listLiveSources(),
        activeSubscription(),
      ])
      // 排查「切订阅后直播不更新」用：把真实拿到的规模写进日志。
      // 这三个值一对比就能定位是哪一段没同步：
      //   groups 少 → 后端 merged 没重建；
      //   act 不对 → 前端拿错了 active 订阅；
      //   origin 全不匹配 → 过滤条件有问题。
      {
        const origins = new Set(g.map((x) => x.origin || ''))
        void uiLog(
          `[直播] 拉取完成：分组 ${g.length} 个、订阅源 ${s.length} 个、active=${act || '(空)'}；` +
            `分组 origin=${[...origins].slice(0, 4).join('|') || '(空)'}`,
        )
      }
      // ## 频道按自然序排好再进 state（数字按数值、中文按拼音）
      //
      // 后端分组内的频道是按 `BTreeMap` 键序（Unicode 码位）输出的，
      // 直接展示会是 CCTV-1、CCTV-10、CCTV-11、CCTV-13、CCTV-2 … 这种「乱序」。
      // 在数据入口处统一排一次，右栏频道网格、自动定位到上次看的台
      // （按通道下标算页码）等所有下游都拿到同一份顺序。
      setGroups(
        g.map((grp) => ({
          ...grp,
          channels: sortChannelsByName(grp.channels),
        })),
      )
      setSources(s)
      setActiveSubId(act)
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setLoading(false)
    }
  }, [toast])

  /**
   * 按当前订阅过滤后的直播分组。
   *
   * - `origin` 是订阅 id → 只有等于当前订阅才保留
   * - `origin` 是独立直播源 id（出现在 `sources` 里）→ 始终保留，
   *   因为「自己加的源」与订阅无关，切订阅不该让它消失
   * - `origin` 为空（老快照没这个字段）→ 保守保留，
   *   宁可多显示也不要让老用户的直播凭空消失
   */
  const visibleGroups = useMemo(() => {
    const srcIds = new Set(sources.map((s) => s.id))
    const out = groups.filter((g) => {
      const o = g.origin || ''
      if (!o) return true
      if (srcIds.has(o)) return true // 独立直播源
      return o === activeSubId
    })
    return out
  }, [groups, sources, activeSubId])

  /**
   * 过滤结果的诊断日志（只在规模变化时打，避免每次渲染都刷屏）。
   *
   * 配合 `load()` 里那行「拉取完成」，两个数字一对比就能分清：
   *   · load 的分组数就小 → 后端 merged 没重建（配置层问题）；
   *   · load 大、可见数小 → 过滤条件把分组滤掉了（origin/active 不匹配）。
   */
  const lastFilterSigRef = useRef('')
  useEffect(() => {
    if (loading || groups.length === 0) return
    const sig = `${groups.length}/${visibleGroups.length}/${activeSubId}`
    if (sig === lastFilterSigRef.current) return
    lastFilterSigRef.current = sig
    void uiLog(
      `[直播] 过滤：拉取 ${groups.length} 个 → 可见 ${visibleGroups.length} 个` +
        `（activeSubId=${activeSubId || '(空)'}）`,
    )
  }, [loading, groups.length, visibleGroups.length, activeSubId])

  useEffect(() => {
    void load()
    // 顺带查一下 EPG 是否已加载过（多份累加，重启后仍在内存里）
    void epgStatus()
      .then((s) => setEpgCount(s.channels))
      .catch(() => undefined)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [load])

  /**
   * 订阅切换后立刻重新拉直播分组。
   *
   * ## 为什么直播页要关心「订阅」
   *
   * 有些订阅**自带直播源**（藤原就是典型），它的直播分组存在订阅快照里，
   * 由后端 `reload_merged()` 并进 `merged.live_groups`。
   *
   * 原来直播页只在挂载时 `load()` 一次，于是：
   * 切到自带直播源的订阅 → 进直播页 → 看到的还是上一个订阅的分组，
   * 必须退出重进（或重启）才刷新。
   *
   * 现在订阅切换成功后广播 `sub:changed`，这里收到就重拉。
   * 同时把折叠状态种子重置：新订阅的分组结构完全不同，
   * 沿用旧的展开/折叠结果会导致「点开的是上一份源的分组」。
   */
  useEffect(() => {
    return onApp('sub:changed', () => {
      seededRef.current = false
      setGroupId('__all__')
      setPage(0)
      void load()
    })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [load])

  // ───────────────────────── 分组树 ─────────────────────────

  /**
   * 每个分组归属哪一份直播源。
   *
   * 优先级：
   * 1. 后端写入的 `g.source`（订阅作者给这份直播源起的名字，如「电视台直播③」）
   * 2. 独立直播源的 id 前缀（用户自己加的 m3u，后端会加 `liveXXXX:` 前缀）
   * 3. 都没有 → 「订阅自带」
   */
  const ownerOf = useCallback(
    (g: LiveGroup): string => {
      if (g.source) return `src:${g.source}`
      for (const s of sources) {
        if (g.id.startsWith(`${s.id}:`)) return s.id
      }
      return '__sub__'
    },
    [sources],
  )

  /**
   * 数据就绪后把**所有**直播源折叠起来。
   *
   * 默认展开的话，一份源有十几个分组、几份源就是几十行，
   * 左栏要滚很久才能看到第二个源 —— 用户要的是「先看有哪些源，再点开哪个」。
   *
   * 只做一次（`seededRef`，声明在组件顶部）：之后用户手动展开/折叠的结果必须保留。
   * 例外：上次看的台所在的那个源保持展开，方便直接看到它在哪个组。
   */
  useEffect(() => {
    if (seededRef.current || loading) return
    if (visibleGroups.length === 0 && sources.length === 0) return
    seededRef.current = true

    const keepOpen = new Set<string>()
    if (lastChannelId) {
      const owner = visibleGroups.find((g) => g.channels.some((c) => c.id === lastChannelId))
      if (owner) keepOpen.add(ownerOf(owner))
    }
    const all = new Set<string>()
    for (const g of visibleGroups) {
      const b = ownerOf(g)
      if (!keepOpen.has(b)) all.add(b)
    }
    setCollapsed(all)
  }, [loading, visibleGroups, sources, lastChannelId, ownerOf])

  const tree = useMemo(() => {
    const kw = groupFilter.trim().toLowerCase()
    const buckets = new Map<
      string,
      {
        label: string
        groups: LiveGroup[]
        section: 'online' | 'local'
        /** 直播配置格式：独立源来自 LiveSource.format，订阅自带源来自 LiveGroup.format */
        format: string
      }
    >()

    for (const s of sources) {
      buckets.set(s.id, {
        label: sourceLabel(s),
        groups: [],
        section: isLocalLiveSource(s) ? 'local' : 'online',
        format: liveFormatOfSource(s),
      })
    }
    const localSourceIds = new Set(
      sources.filter((s) => isLocalLiveSource(s)).map((s) => s.id),
    )

    for (const g of visibleGroups) {
      const owner = ownerOf(g)
      if (!buckets.has(owner)) {
        buckets.set(owner, {
          label: owner.startsWith('src:') ? owner.slice(4) : '订阅自带',
          groups: [],
          // 订阅自带的分组归「在线订阅」；极端情况下独立本地源的
          // 分组没落到源 id 上时，按 origin 再兜底认一次本地归属。
          section: localSourceIds.has(g.origin || '') ? 'local' : 'online',
          format: '',
        })
      }
      const b = buckets.get(owner)!
      if (!b.format) {
        const gf = normalizeLiveFormat(g.format)
        if (gf !== 'unknown') b.format = gf
      }
      if (kw) {
        const hit =
          g.name.toLowerCase().includes(kw) ||
          g.channels.some((c) => c.name.toLowerCase().includes(kw))
        if (!hit) continue
      }
      b.groups.push(g)
    }

    // 用户自己加的源在前，订阅自带排最后
    const entries = Array.from(buckets.entries()).filter(([, b]) => b.groups.length > 0)
    entries.sort((a, b) => {
      const aSub = a[0] === '__sub__' ? 1 : 0
      const bSub = b[0] === '__sub__' ? 1 : 0
      return aSub - bSub
    })

    return entries.map(([id, b]) => ({
      id,
      label: b.label,
      format: b.format,
      groups: b.groups,
      section: b.section,
      channels: b.groups.reduce((n, g) => n + g.channels.length, 0),
    }))
  }, [visibleGroups, sources, groupFilter, ownerOf])

  /** 左栏一级分组：在线订阅（含订阅自带与在线直播源）/ 本地导入（本地 m3u、txt 文件） */
  const treeSections = useMemo(
    () => [
      {
        key: 'online' as const,
        label: '在线订阅',
        empty: '暂无在线直播源',
        entries: tree.filter((b) => b.section === 'online'),
      },
      {
        key: 'local' as const,
        label: '本地导入',
        empty: '暂无本地导入直播源',
        entries: tree.filter((b) => b.section === 'local'),
      },
    ],
    [tree],
  )

  const active = useMemo(() => visibleGroups.find((g) => g.id === groupId), [visibleGroups, groupId])

  /**
   * 自动定位到上次看的频道。
   *
   * 做三件事：
   * 1. 选中该台所在的分组（右栏只剩这个组的频道）
   * 2. 展开该组所属的直播源（否则选中的组藏在折叠项里看不见）
   * 3. 算出该台在组内的页码，直接翻到那一页
   *
   * 只在首次加载完成时做一次：用户之后手动切分组，不能被拽回去。
   */
  useEffect(() => {
    if (restoredRef.current) return
    if (loading || visibleGroups.length === 0 || !lastChannelId) return
    restoredRef.current = true

    const owner = visibleGroups.find((g) => g.channels.some((c) => c.id === lastChannelId))
    if (!owner) return

    setGroupId(owner.id)
    // 展开它所属的直播源
    const bucket = ownerOf(owner)
    setCollapsed((prev) => {
      if (!prev.has(bucket)) return prev
      const next = new Set(prev)
      next.delete(bucket)
      return next
    })
    // 翻到该台所在页。先立标志，免得下面的「切组回第 1 页」把它冲掉。
    const idx = owner.channels.findIndex((c) => c.id === lastChannelId)
    if (idx >= 0) {
      skipPageResetRef.current = true
      setPage(Math.floor(idx / PAGE_SIZE))
    }
  }, [loading, visibleGroups, lastChannelId, ownerOf])

  /**
   * 当前右栏要显示的频道。
   *
   * 有过滤词时**直接按频道名筛**，而不只是筛分组 —— 一个「其他」分组里
   * 有几千条，用户搜「CCTV5」却被扔进一个几百条的组里逐条看，等于没搜。
   */
  const allChannels = useMemo(() => {
    const kw = groupFilter.trim().toLowerCase()
    if (kw) {
      const out: LiveChannel[] = []
      const seen = new Set<string>()
      for (const g of visibleGroups) {
        const groupHit = g.name.toLowerCase().includes(kw)
        for (const c of g.channels) {
          if (!groupHit && !c.name.toLowerCase().includes(kw)) continue
          if (seen.has(c.id)) continue
          seen.add(c.id)
          out.push(c)
        }
      }
      return out
    }
    if (groupId === '__all__') {
      const out: LiveChannel[] = []
      for (const g of visibleGroups) out.push(...g.channels)
      return out
    }
    return active?.channels ?? []
  }, [groupId, visibleGroups, active, groupFilter])

  const pageCount = Math.max(1, Math.ceil(allChannels.length / PAGE_SIZE))
  const pageChannels = useMemo(
    () => allChannels.slice(page * PAGE_SIZE, page * PAGE_SIZE + PAGE_SIZE),
    [allChannels, page],
  )

  /**
   * 切换分组 / 过滤词时回到第一页。
   *
   * ## 但「自动定位」那一次必须放过
   *
   * 自动定位会同时 `setGroupId(目标组)` 和 `setPage(目标页)`。
   * 而下面这个 effect 依赖 groupId，会在同一批渲染后把 page 重置成 0 ——
   * 刚算好的页码被冲掉，用户还是停在第 1 页。
   *
   * `skipPageResetRef` 就是给那一次用的：定位完成后清掉标志，
   * 之后再手动切分组就恢复正常重置行为。
   */
  const skipPageResetRef = useRef(false)
  useEffect(() => {
    if (skipPageResetRef.current) {
      skipPageResetRef.current = false
      return
    }
    setPage(0)
  }, [groupId, groupFilter])

  const filterActive = groupFilter.trim().length > 0

  // ───────────────────────── 健康度 ─────────────────────────

  const setHealth = (id: string, h: Health) => {
    healthRef.current.set(id, h)
  }
  const healthOf = (c: LiveChannel): Health => healthRef.current.get(c.id) ?? c.health

  const doProbe = async () => {
    if (allChannels.length === 0) return
    const ids = allChannels.slice(0, PROBE_LIMIT).map((c) => c.id)
    setProbing(true)
    try {
      const res = await probe(ids)
      for (const r of res) setHealth(r.id, r.health)
      forceTick((n) => n + 1)
      const alive = res.filter((r) => r.health === 'ok' || r.health === 'slow').length
      toast(`体检完成：${alive}/${res.length} 个频道可用`, alive > 0 ? 'ok' : 'error')
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setProbing(false)
    }
  }

  // ───────────────────────── 播放 ─────────────────────────

  /**
   * 点频道 → 解析地址 → 打开播放页。
   *
   * ## 这里**只解析地址，不启动播放器**
   *
   * 播放器由播放页负责启动（它知道当前用的是内置还是 mpv 内核）。
   * 原来这里先调了一次 `playerOpen`，于是：
   *   - 内置内核：mpv 也被拉起 → 两份声音 + mpv 原生窗口盖住界面
   *   - mpv 内核：播放页发现「已经在播这条地址」就跳过，看似正常
   * 一个多余的调用，在内置内核下就是致命问题。
   *
   * ## 多线路 fallback
   *
   * 这里只取第一条能解析出来的地址（`liveResolve` 已经把组播转成中继）。
   * 真正的「这条线路打不开」由播放页的内核报错，用户返回再选别的台即可。
   * 想自动试遍所有线路就得在这里启动播放器，那又回到上面的双播问题 ——
   * 所以把多线路尝试留在**解析层**：liveResolve 返回的就是可用线路列表。
   */
  const playChannel = useCallback(
    async (ch: LiveChannel) => {
      if (opening) return
      setOpening(ch.id)
      try {
        const urls = await liveResolve(ch.id)
        if (urls.length === 0) throw new Error('该频道没有可用线路')
        const url = urls[0]
        setHealth(ch.id, 'ok')
        rememberChannel(ch)
        onPlayed({
          siteKey: 'live',
          vodId: ch.id,
          vodName: ch.name,
          episodeName: '',
          episodeUrl: url,
          isLive: true,
          liveUrl: url,
          liveTitle: ch.name,
          liveChannelId: ch.id,
          liveGroups: visibleGroups,
        })
      } catch (e) {
        setHealth(ch.id, 'dead')
        forceTick((n) => n + 1)
        toast(`频道「${ch.name}」打不开：${errText(e)}`, 'error')
      } finally {
        setOpening('')
      }
    },
    [opening, onPlayed, toast, rememberChannel, visibleGroups],
  )

  // ───────────────────────── EPG ─────────────────────────

  /** 提交 EPG 地址（由模态框调用）。 */
  const submitEpg = async (spec: string) => {
    const s = spec.trim()
    if (!s) {
      setDlgError('请填写 EPG 地址')
      return
    }
    setDlgBusy(true)
    setDlgError('')
    try {
      const r = await epgLoad(s)
      setEpgCount((n) => n + r.channels)
      toast(
        `EPG 已加载：${r.channels} 个频道 / ${r.programs} 条节目` +
          (r.gbkConverted ? '（GBK 已转码）' : ''),
        'ok',
      )
      setDlg({ kind: null })
    } catch (e) {
      setDlgError(errText(e))
    } finally {
      setDlgBusy(false)
      setEpgLoading(false)
    }
  }

  // ───────────────────────── 直播源管理 ─────────────────────────

  /** 提交「添加直播源」（由模态框调用）。 */
  const submitAddSource = async () => {
    const spec = dlgSpec.trim()
    if (!spec) {
      setDlgError('请填写直播源地址')
      return
    }
    setDlgBusy(true)
    setDlgError('')
    setBusySource('__new__')
    try {
      const src = await addLiveSource(spec, dlgName.trim())
      toast(`已添加：${src.channelCount} 个频道 / ${src.groupCount} 个分组`, 'ok')
      setDlg({ kind: null })
      await load()
    } catch (e) {
      setDlgError(errText(e))
      await load()
    } finally {
      setDlgBusy(false)
      setBusySource('')
    }
  }

  /** 打开系统文件对话框选一个本地直播源文件，并把路径填进「地址」框。 */
  const [pickingLocal, setPickingLocal] = useState(false)
  const pickLocalSource = async () => {
    if (pickingLocal) return
    setPickingLocal(true)
    setDlgError('')
    try {
      const path = await pickLiveFile()
      if (path) {
        setDlgSpec(path)
        // 名称留空，用户想自定义再填（否则用文件名兜底）
      }
    } catch (e) {
      setDlgError(errText(e))
    } finally {
      setPickingLocal(false)
    }
  }

  /** 提交「重命名直播源」。 */
  const submitRename = async () => {
    const id = dlg.source?.id
    if (!id) return
    setDlgBusy(true)
    setDlgError('')
    try {
      await renameLiveSource(id, dlgName.trim())
      toast('已重命名', 'ok')
      setDlg({ kind: null })
      await load()
    } catch (e) {
      setDlgError(errText(e))
    } finally {
      setDlgBusy(false)
    }
  }

  const doRefreshSource = async (id: string) => {
    setBusySource(id)
    try {
      const r = await refreshLiveSource(id)
      toast(
        `已刷新：${r.channels} 个频道 / ${r.groups} 个分组` +
          (r.warnings.length ? `（${r.warnings.join('；')}）` : ''),
        'ok',
      )
      await load()
    } catch (e) {
      toast(errText(e), 'error')
      await load()
    } finally {
      setBusySource('')
    }
  }

  const doToggleSource = async (src: LiveSource) => {
    try {
      await toggleLiveSource(src.id, !src.enabled)
      await load()
      toast(src.enabled ? '已停用该直播源' : '已启用该直播源', 'info')
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  /** 确认后删除（由模态框调用）。 */
  const submitRemoveSource = async () => {
    const src = dlg.source
    if (!src) return
    setDlgBusy(true)
    setDlgError('')
    try {
      await removeLiveSource(src.id)
      toast('已删除', 'ok')
      setDlg({ kind: null })
      await load()
    } catch (e) {
      setDlgError(errText(e))
    } finally {
      setDlgBusy(false)
    }
  }

  // ───────────────────────── 渲染 ─────────────────────────

  const toggleCollapse = (id: string) => {
    setCollapsed((prev) => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  const toggleSection = (id: string) => {
    setCollapsedSections((prev) => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  const renderGroupRow = (g: LiveGroup) => (
    <Focusable
      key={g.id}
      id={`live-group-${g.id}`}
      group="groups"
      className={[
        'live__group',
        'live__group--indent',
        g.id === groupId ? 'live__group--active' : '',
      ]
        .filter(Boolean)
        .join(' ')}
      onActivate={() => setGroupId(g.id)}
      ariaLabel={g.name}
      title={g.name}
    >
      <span className="live__group-name u-ellipsis">{g.name}</span>
      <span className="live__group-count u-dim">{g.channels.length}</span>
    </Focusable>
  )

  return (
    <div className="live">
      <TopBar
        title="直播"
        showBack
        onBack={onBack}
        scrolled={scrolled}
        right={
          <div className="live__tools">
            <Focusable
              id="live-sources"
              group="toolbar"
              className="btn btn--ghost live__tool"
              onActivate={() => setSourceDlg(true)}
              title="添加 / 刷新 / 删除直播源"
            >
              <IconSub size={16} />
              直播源{sources.length > 0 ? ` ${sources.length}` : ''}
            </Focusable>
            <Focusable
              id="live-epg"
              group="toolbar"
              className="btn btn--ghost live__tool"
              disabled={epgLoading}
              onActivate={() => openDlg('epg')}
              title={
                epgCount > 0
                  ? `已加载 ${epgCount} 个频道的节目单，可继续叠加`
                  : '加载 XMLTV 节目单，显示「正在播」'
              }
            >
              {epgLoading ? '加载中…' : epgCount > 0 ? `节目单 ${epgCount}` : '加载节目单'}
            </Focusable>
            <Focusable
              id="live-probe"
              group="toolbar"
              className="btn btn--ghost live__tool"
              disabled={probing || allChannels.length === 0}
              onActivate={() => void doProbe()}
            >
              <IconPulse size={18} />
              {probing ? '体检中…' : '一键体检'}
            </Focusable>
          </div>
        }
      />

      <div className="live__body">
        {/* ───────── 左栏：只有分组 ───────── */}
        <aside className="live__side">
          <input
            className="live__filter"
            type="search"
            value={groupFilter}
            placeholder="过滤分组 / 频道…"
            onChange={(e) => setGroupFilter(e.target.value)}
            aria-label="过滤分组"
          />

          <div className="live__groups">
            <Focusable
              id="live-group-all"
              group="groups"
              className={[
                'live__group',
                'live__group--all',
                groupId === '__all__' ? 'live__group--active' : '',
              ]
                .filter(Boolean)
                .join(' ')}
              onActivate={() => setGroupId('__all__')}
              ariaLabel="全部频道"
            >
              <span className="live__group-name">全部频道</span>
              <span className="live__group-count u-dim">{visibleGroups.length} 组</span>
            </Focusable>

            {loading ? (
              <div className="live__groups-skeleton">
                {Array.from({ length: 8 }, (_, i) => (
                  <div key={i} className="skeleton live__group-skeleton" />
                ))}
              </div>
            ) : tree.length === 0 ? (
              <div className="live__groups-empty u-dim">
                {filterActive ? (
                  '没有匹配的分组'
                ) : (
                  <>
                    还没有直播源。
                    <br />
                    点顶部「直播源」按钮添加。
                  </>
                )}
              </div>
            ) : (
              treeSections.map((section) => {
                // 过滤时只显示有命中的分组，避免空标题占满左栏；
                // 未过滤时两组都显示，本地导入为空也给明确提示。
                if (filterActive && section.entries.length === 0) return null
                const sectionCollapsed = collapsedSections.has(section.key)
                return (
                  <section
                    key={section.key}
                    className={`live__source-section live__source-section--${section.key}`}
                    aria-label={section.label}
                  >
                    <button
                      type="button"
                      className="live__section-head"
                      onClick={() => toggleSection(section.key)}
                      aria-expanded={!sectionCollapsed}
                      aria-controls={`live-section-${section.key}`}
                      title={
                        sectionCollapsed
                          ? `展开${section.label}`
                          : `收起${section.label}`
                      }
                    >
                      <span
                        className={`live__caret ${sectionCollapsed ? '' : 'is-open'}`}
                        aria-hidden="true"
                      >
                        ▸
                      </span>
                      <span className="live__section-title">{section.label}</span>
                      <span className="live__section-count u-dim">
                        {section.entries.length} 个源
                      </span>
                    </button>
                    {!sectionCollapsed ? (
                      <div
                        className="live__section-body"
                        id={`live-section-${section.key}`}
                      >
                        {section.entries.length === 0 ? (
                          <div className="live__section-empty u-dim">
                            {section.empty}
                          </div>
                        ) : (
                          section.entries.map((bucket) => {
                            const isCollapsed = collapsed.has(bucket.id)
                            const shown = bucket.groups.slice(0, GROUP_RENDER_LIMIT)
                            return (
                              <div className="live__bucket" key={bucket.id}>
                                <button
                                  type="button"
                                  className="live__bucket-head"
                                  onClick={() => toggleCollapse(bucket.id)}
                                  aria-expanded={!isCollapsed}
                                  title={bucket.label}
                                >
                                  <span
                                    className={`live__caret ${isCollapsed ? '' : 'is-open'}`}
                                    aria-hidden="true"
                                  >
                                    ▸
                                  </span>
                                  <span className="live__bucket-name u-ellipsis">
                                    {bucket.label}
                                  </span>
                                  <LiveFormatBadge
                                    format={bucket.format}
                                    className="live__bucket-fmt"
                                  />
                                  <span className="live__group-count u-dim">
                                    {bucket.channels}
                                  </span>
                                </button>
                                {!isCollapsed ? (
                                  <>
                                    {shown.map((g) => renderGroupRow(g))}
                                    {bucket.groups.length > shown.length ? (
                                      <div className="live__bucket-more u-dim">
                                        还有 {bucket.groups.length - shown.length}{' '}
                                        个分组，用上面的过滤框缩小范围
                                      </div>
                                    ) : null}
                                  </>
                                ) : null}
                              </div>
                            )
                          })
                        )}
                      </div>
                    ) : null}
                  </section>
                )
              })
            )}
          </div>
        </aside>

        {/* ───────── 右栏：频道网格 ───────── */}
        <section
          className="live__channels"
          onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 8)}
        >
          {loading ? (
            <div className="live__grid">
              {Array.from({ length: 18 }, (_, i) => (
                <div key={i} className="skeleton live__ch-skeleton" />
              ))}
            </div>
          ) : allChannels.length === 0 ? (
            <div className="state-block">
              <div className="state-block__title">
                {filterActive ? '没有匹配的频道' : '还没有直播源'}
              </div>
              <div className="state-block__desc">
                {filterActive
                  ? '换个关键词，或清空左上角的过滤框。'
                  : '点顶部「直播源」按钮，添加一个 m3u / txt 地址即可开始收看。'}
              </div>
            </div>
          ) : (
            <>
              <div className="live__grid">
                {pageChannels.map((c) => (
                  <Focusable
                    key={c.id}
                    id={`live-ch-${c.id}`}
                    group="channels"
                    className={['live__ch', opening === c.id ? 'live__ch--busy' : '']
                      .filter(Boolean)
                      .join(' ')}
                    disabled={opening !== ''}
                    onActivate={() => void playChannel(c)}
                    ariaLabel={c.name}
                    title={c.name}
                  >
                    <div className="live__ch-logo">
                      {c.logo && !brokenLogos.has(c.id) ? (
                        <img
                          src={c.logo}
                          alt=""
                          loading="lazy"
                          onError={() =>
                            setBrokenLogos((prev) => {
                              const next = new Set(prev)
                              next.add(c.id)
                              return next
                            })
                          }
                        />
                      ) : (
                        // 没有台标、或台标加载失败：才画首字。
                        // 有台标时不画，避免透明区域把字透出来。
                        <span className="live__ch-initial">{c.name.slice(0, 1)}</span>
                      )}
                      {opening === c.id ? (
                        <span className="live__ch-badge" aria-hidden="true">
                          连接中…
                        </span>
                      ) : null}
                    </div>
                    {/* 台名只在「看不到台标」时补位：
                        有台标的卡片保持纯图标，避免台标下方再挂一行重复文字；
                        没台标的卡片（如历年春晚这类数据源）只有首字无法辨认，
                        必须留着台名。 */}
                    {c.logo && !brokenLogos.has(c.id) ? null : (
                      <span className="live__ch-name u-ellipsis">{c.name}</span>
                    )}
                    <span
                      className={`live__dot live__dot--${healthOf(c)}`}
                      title={healthLabel(healthOf(c))}
                    />
                  </Focusable>
                ))}
              </div>

              {pageCount > 1 ? (
                <div className="live__pager">
                  <Focusable
                    id="live-prev"
                    group="pager"
                    className="btn btn--ghost"
                    disabled={page === 0}
                    onActivate={() => setPage((p) => Math.max(0, p - 1))}
                  >
                    上一页
                  </Focusable>
                  <span className="live__pager-info u-muted">
                    {page + 1} / {pageCount}　·　共 {allChannels.length} 个频道
                    {filterActive ? '（已过滤）' : ''}
                  </span>
                  <Focusable
                    id="live-next"
                    group="pager"
                    className="btn btn--ghost"
                    disabled={page >= pageCount - 1}
                    onActivate={() => setPage((p) => Math.min(pageCount - 1, p + 1))}
                  >
                    下一页
                  </Focusable>
                  <Focusable
                    id="live-reload"
                    group="pager"
                    className="btn"
                    onActivate={() => void load()}
                  >
                    <IconRefresh size={16} />
                    重载
                  </Focusable>
                </div>
              ) : null}
            </>
          )}
        </section>
      </div>

      <LiveSourceDialog
        open={sourceDlg}
        sources={sources}
        busyId={busySource}
        onAdd={() => openDlg('addSource')}
        onRefresh={(id) => void doRefreshSource(id)}
        onToggle={(s) => void doToggleSource(s)}
        onRename={(s) => openDlg('rename', s)}
        onRemove={(s) => openDlg('remove', s)}
        onClose={() => setSourceDlg(false)}
      />

      {/* ── 添加直播源 ── */}
      <Modal
        open={dlg.kind === 'addSource'}
        title="添加直播源"
        hint="m3u / m3u8 / txt"
        size="md"
        onClose={closeDlg}
        actions={
          <>
            <button type="button" className="btn btn--ghost" onClick={closeDlg}>
              取消
            </button>
            <button
              type="button"
              className="btn btn--primary"
              disabled={dlgBusy}
              onClick={() => void submitAddSource()}
            >
              {dlgBusy ? '添加中…' : '添加并拉取'}
            </button>
          </>
        }
      >
        <div className="modal__desc">
          填一个直播源地址，添加后会立刻拉取解析：
          <ul>
            <li>支持 http(s) 链接，也可以点下面「选择本地文件…」挑本机的 <code>.m3u / .m3u8 / .txt</code></li>
            <li>txt 每行 <code>频道名,http://...</code></li>
            <li>多线路写 <code>频道名|url1|url2</code></li>
            <li>分组标记 <code>组名,#genre#</code>，其后的频道都属于该组</li>
          </ul>
        </div>
        <div className="modal__field">
          <div className="modal__label-row">
            <label className="modal__label" htmlFor="live-spec">
              地址
            </label>
            <button
              type="button"
              className="btn btn--ghost btn--sm"
              onClick={() => void pickLocalSource()}
              disabled={pickingLocal || dlgBusy}
              title="从本机选一个 m3u / m3u8 / txt 直播源文件"
            >
              {pickingLocal ? '打开文件对话框…' : '选择本地文件…'}
            </button>
          </div>
          <ModalInput
            value={dlgSpec}
            onChange={setDlgSpec}
            placeholder="https://example.com/live.m3u  或  D:\iptv\live.m3u"
            autoFocus
            onEnter={() => void submitAddSource()}
            ariaLabel="直播源地址"
          />
        </div>
        <div className="modal__field">
          <label className="modal__label" htmlFor="live-name">
            名称（可留空，用域名代替）
          </label>
          <ModalInput
            value={dlgName}
            onChange={setDlgName}
            placeholder="例如：央视 + 卫视"
            onEnter={() => void submitAddSource()}
            ariaLabel="直播源名称"
          />
        </div>
        {dlgError ? <div className="modal__error">{dlgError}</div> : null}
      </Modal>

      {/* ── 重命名 ── */}
      <Modal
        open={dlg.kind === 'rename'}
        title="重命名直播源"
        hint={dlg.source ? sourceLabel(dlg.source) : ''}
        size="sm"
        onClose={closeDlg}
        actions={
          <>
            <button type="button" className="btn btn--ghost" onClick={closeDlg}>
              取消
            </button>
            <button
              type="button"
              className="btn btn--primary"
              disabled={dlgBusy}
              onClick={() => void submitRename()}
            >
              保存
            </button>
          </>
        }
      >
        <div className="modal__field">
          <label className="modal__label">新名称</label>
          <ModalInput
            value={dlgName}
            onChange={setDlgName}
            placeholder="留空则用域名代替"
            autoFocus
            onEnter={() => void submitRename()}
            ariaLabel="新名称"
          />
        </div>
        {dlgError ? <div className="modal__error">{dlgError}</div> : null}
      </Modal>

      {/* ── 删除确认 ── */}
      <Modal
        open={dlg.kind === 'remove'}
        title="删除直播源"
        size="sm"
        onClose={closeDlg}
        actions={
          <>
            <button type="button" className="btn btn--ghost" onClick={closeDlg}>
              取消
            </button>
            <button
              type="button"
              className="btn btn--danger"
              disabled={dlgBusy}
              onClick={() => void submitRemoveSource()}
            >
              {dlgBusy ? '删除中…' : '删除'}
            </button>
          </>
        }
      >
        <div className="modal__desc">
          确定删除「{dlg.source ? sourceLabel(dlg.source) : ''}」？
          <br />
          只会移除它带来的 {dlg.source?.channelCount ?? 0} 个频道，其它直播源不受影响。
        </div>
        {dlgError ? <div className="modal__error">{dlgError}</div> : null}
      </Modal>

      {/* ── 加载 EPG ── */}
      <Modal
        open={dlg.kind === 'epg'}
        title="加载节目单"
        hint="XMLTV"
        size="md"
        onClose={closeDlg}
        actions={
          <>
            <button type="button" className="btn btn--ghost" onClick={closeDlg}>
              取消
            </button>
            <button
              type="button"
              className="btn btn--primary"
              disabled={dlgBusy}
              onClick={() => void submitEpg(dlgSpec)}
            >
              {dlgBusy ? '加载中…' : '加载'}
            </button>
          </>
        }
      >
        <div className="modal__desc">
          填 EPG（XMLTV）地址，加载后频道卡上会显示「正在播」。
          多份 EPG 会累加，不会互相覆盖。
        </div>
        <div className="modal__field">
          <label className="modal__label">地址</label>
          <ModalInput
            value={dlgSpec}
            onChange={setDlgSpec}
            placeholder="https://example.com/epg.xml  或  D:\epg\cctv.xml"
            autoFocus
            onEnter={() => void submitEpg(dlgSpec)}
            ariaLabel="EPG 地址"
          />
        </div>
        {dlgError ? <div className="modal__error">{dlgError}</div> : null}
      </Modal>
    </div>
  )
}

function healthLabel(h: Health): string {
  switch (h) {
    case 'ok':
      return '可用'
    case 'slow':
      return '较慢'
    case 'dead':
      return '不可用'
    default:
      return '未检测'
  }
}
