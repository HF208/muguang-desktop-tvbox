// SourcePicker.tsx — 订阅 / 站点选择弹窗（左侧来源分组、右侧站点或分类）。
//
// ## 为什么需要它
//
// 源站会随时挂掉：实测「快播」订阅的首位站点（某 py 源），
// 它的 API 域名 `44ck.net` 已经彻底无法解析 —— 但脚本本身还能下载、
// `homeContent` 还能返回 8 个分类，只是分类里一条内容都没有。
//
// 自动降级的做法（挨个试直到有内容）在这个场景下很糟：
// - 慢：每个站点冷启动要 2~10s，试 5 个就是几十秒的空白等待
// - 不可控：用户不知道软件在试什么、为什么慢
//
// 所以改成**显式选择**：用户自己点开选择器，看到订阅和站点列表，
// 选哪个就用哪个。挂了就换一个，主动权在人手里。
//
// ## 在线订阅 / 本地导入
//
// 左列固定分成两组：
// - 在线订阅：只列各订阅自己的站点；
// - 本地导入：显示导入的 .py / .js 脚本，支持在面板内直接添加文件 /
//   文件夹，固定在底部不被长订阅列表挤走。
//
// 点左侧某个本地脚本时，右列不直接切换，而是先读取该脚本 `homeContent`
// 返回的**真实分类**；点分类才进入点播页并落在对应分类。
//
// ## 数据
//
// 订阅来自 `listSubscriptions()`，站点来自 `snapshot()` 并按
// `Site.order`（订阅快照里的原始位置）排序 —— 这样呈现的顺序
// 和订阅作者排的一致。
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Focusable } from './Focusable'
import { IconFolder, IconVod } from './Icons'
import type { PushToast } from './Toast'
import {
  importLocalSources,
  listLocalSources,
  pickLocalSourceDir,
  pickLocalSourceFiles,
  siteHome,
} from '../lib/ipc'
import type { LocalScriptSource, SiteCategory } from '../lib/ipc'
import type { Health, Site, Subscription } from '../lib/types'
import { LOCAL_SOURCE_ORIGIN, errText } from '../lib/types'
import {
  lastLocalScript,
  readLocalMemory,
  readSubMemory,
  rememberLocalCatPick,
  rememberLocalCatScroll,
  rememberLocalScript,
  rememberSubPick,
  rememberSubScroll,
} from '../lib/pickerMemory'
import './SourcePicker.css'

/**
 * 圆点的含义。之前界面上没有任何说明，用户只看到一排绿/黄圆点，
 * 完全猜不到是什么（会以为是「在线人数」「清晰度」之类）。
 *
 * 特别注意 `slow` 的文案：同一订阅的几十个站点共用**同一个 JVM**，
 * 谁先被点开，谁就替所有人付 4~5 秒冷启动并被判成 Slow，
 * 其余站点随后都是毫秒级。所以「启动较慢」说的是一次启动开销，
 * 不是「这个站点质量差」——用「偏慢」会让人误以为站点有问题。
 */
const HEALTH_TEXT: Record<Health, string> = {
  ok: '正常',
  slow: '启动较慢',
  unknown: '尚未测试',
  dead: '不可用',
}

const HEALTH_TIP: Record<Health, string> = {
  ok: '最近一次执行正常（4 秒内返回）',
  slow: '最近一次执行超过 4 秒。同一订阅的站点共用同一个 JVM，第一个被打开的站点要承担冷启动，因此会显示为偏慢；换一个站点再试通常就正常了',
  unknown: '本次运行还没用过这个站点',
  dead: '最近一次执行失败，连续失败会暂停自动重试',
}

interface SourcePickerProps {
  open: boolean
  subs: Subscription[]
  sites: Site[]
  /** 当前选中的订阅 id */
  activeSubId: string
  /** 当前正在用的站点 key */
  activeSiteKey: string
  /** 当前点播页所在分类 id（本地脚本处于当前站点时用来定位「当前」分类） */
  activeCategory?: string
  toast: PushToast
  /** 本地脚本导入后重新拉取 snapshot，返回最新站点数组供面板立即定位新脚本 */
  onRefreshSites: () => Promise<Site[]>
  /** categoryId 有值 = 用户点了本地脚本的真实分类，进入站点后直接切到该分类 */
  onPick: (subId: string, siteKey: string, categoryId?: string) => void
  onClose: () => void
}

interface LocalFileMeta {
  name: string
  path: string
}

/** 订阅格式徽标文案；配置类型会被归到 JSON / MD5 等分组。 */
const SUB_FMT_LABEL: Record<string, string> = {
  json: 'JSON 配置',
  html: 'HTML 网页',
  txt: 'TXT / M3U',
  md5: 'MD5 配置',
  encrypted: '已加密',
  unknown: '未识别',
}

type SubConfigKind = 'json' | 'md5' | 'other'

/**
 * 订阅的配置类型：点播订阅按 JSON 配置 / MD5 配置分成两组。
 *
 * 猫爪 `.js.md5` 订阅的地址本身是一个 MD5 校验文件（先校验再加载 JS 插件），
 * 内容解析后的快照仍是 JSON，后端因此把 fmt 记成 json；这里按订阅地址识别，
 * 把它归入 MD5 配置。普通的 md5 校验串（fmt === 'md5'）同样归入 MD5。
 */
function subConfigKind(s: Subscription): SubConfigKind {
  const spec = s.spec.trim()
  if (s.fmt === 'md5' || /\.(?:js\.)?md5(?:[?#]|$)/i.test(spec)) return 'md5'
  if (s.fmt === 'json') return 'json'
  return 'other'
}

function subFormatLabel(s: Subscription): string {
  if (subConfigKind(s) === 'md5') return 'MD5 配置'
  return SUB_FMT_LABEL[s.fmt] ?? s.fmt
}

/** 订阅类型：点播 / 直播 / 点播+直播（与「订阅」页 kindOf 保持一致）。 */
function subKindOf(s: Subscription): 'vod' | 'live' | 'mixed' {
  const vod = s.vodCount > 0
  const live = s.liveCount > 0
  if (live && !vod) return 'live'
  if (vod && live) return 'mixed'
  return 'vod'
}

const SUB_KIND_LABEL: Record<string, string> = {
  vod: '点播',
  live: '直播',
  mixed: '点播+直播',
}

/** 稳定空数组：本地分类未就绪时避免每次渲染生成新引用 */
const NO_CATS: SiteCategory[] = []

export function SourcePicker({
  open,
  subs,
  sites,
  activeSubId,
  activeSiteKey,
  activeCategory,
  toast,
  onRefreshSites,
  onPick,
  onClose,
}: SourcePickerProps) {
  // 左列选中的来源分组：在线订阅 id，或本地导入（LOCAL_SOURCE_ORIGIN）
  const [pickedGroup, setPickedGroup] = useState(activeSubId)
  // 本地导入模式下，当前在左列选中的具体 .py / .js 脚本
  const [selectedLocalKey, setSelectedLocalKey] = useState('')
  const [localMeta, setLocalMeta] = useState<Record<string, LocalFileMeta>>({})
  const [localBusy, setLocalBusy] = useState(false)
  /** 左列两个来源分区是否展开（默认展开，点击分区标题可收起/展开） */
  const [onlineOpen, setOnlineOpen] = useState(true)
  const [localOpen, setLocalOpen] = useState(true)
  /** 在线订阅列表容器：打开面板时把当前选中的订阅滚入可见区 */
  const onlineListRef = useRef<HTMLDivElement | null>(null)

  // 当前选中本地脚本的真实分类
  const [localCats, setLocalCats] = useState<SiteCategory[]>([])
  /** localCats 属于哪个脚本 key：切换脚本的首帧不会把上一个脚本的分类当成新脚本的 */
  const [catsKey, setCatsKey] = useState('')
  const [catLoading, setCatLoading] = useState(false)
  const [catError, setCatError] = useState('')
  const [catReload, setCatReload] = useState(0)
  const catCacheRef = useRef<Map<string, SiteCategory[]>>(new Map())

  const boxRef = useRef<HTMLDivElement | null>(null)
  /** 右侧列表滚动容器（在线站点 / 本地真实分类共用同一个 DOM 节点） */
  const rightListRef = useRef<HTMLDivElement | null>(null)
  /** 当前右侧视图 key（同步给 onScroll，避免视图切换瞬间把旧位置记到新视图） */
  const rightViewKeyRef = useRef('')
  /** 已定位完成的视图 key（只有定位完成后才允许 onScroll 写入记忆） */
  const positionedViewRef = useRef('')
  /** 已定位完成的数据签名（同一视图+同样数据不重复自动滚动） */
  const positionedSigRef = useRef('')
  /** 自动定位产生的 scrollTop；用于区分程序滚动与用户手动滚动 */
  const programmaticTopRef = useRef<number | null>(null)

  const isLocal = pickedGroup === LOCAL_SOURCE_ORIGIN
  /** 本地导入的 py / js 脚本源（独立于在线订阅） */
  const localSites = useMemo(
    () =>
      sites
        .filter((s) => s.origin === LOCAL_SOURCE_ORIGIN)
        .slice()
        .sort((a, b) => a.order - b.order),
    [sites],
  )
  /** 在线订阅只显示该订阅自己的站点；本地脚本不再混进每个订阅 */
  const onlineSites = useMemo(() => {
    if (!pickedGroup || isLocal) return []
    return sites
      .filter((s) => s.origin === pickedGroup)
      .slice()
      .sort((a, b) => a.order - b.order)
  }, [sites, pickedGroup, isLocal])
  const selectedLocalSite = useMemo(
    () => localSites.find((s) => s.key === selectedLocalKey) ?? null,
    [localSites, selectedLocalKey],
  )

  /** 读取本地脚本的真实文件名（保留 .py / .js / .mjs 扩展名） */
  const refreshLocalMeta = useCallback(async () => {
    try {
      const list: LocalScriptSource[] = await listLocalSources()
      const map: Record<string, LocalFileMeta> = {}
      for (const x of list) {
        const base = x.path.split(/[\\/]/).filter(Boolean).pop() || x.name
        map[x.key] = { name: base, path: x.path }
      }
      setLocalMeta(map)
    } catch {
      /* 拿不到路径不影响选择，界面会退回 name + kind 拼扩展名 */
    }
  }, [])

  // 每次打开时刷新本地脚本文件名映射
  useEffect(() => {
    if (open) void refreshLocalMeta()
  }, [open, refreshLocalMeta])

  // 每次打开：
  // - 当前站点是本地脚本 → 定位到「本地导入」并选中它；
  // - 否则回到当前在线订阅，同时保留 / 默认选中第一个本地脚本（切到本地组即可看分类）。
  useEffect(() => {
    if (!open) return
    const current = sites.find((s) => s.key === activeSiteKey)
    if (current?.origin === LOCAL_SOURCE_ORIGIN) {
      setPickedGroup(LOCAL_SOURCE_ORIGIN)
      setSelectedLocalKey(current.key)
      rememberLocalScript(current.key)
      return
    }
    setPickedGroup(activeSubId)
    const lastLocal = lastLocalScript()
    setSelectedLocalKey((prev) => {
      if (localSites.some((s) => s.key === prev)) return prev
      if (lastLocal && localSites.some((s) => s.key === lastLocal)) return lastLocal
      return localSites[0]?.key ?? ''
    })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, activeSubId, activeSiteKey])

  // 本地脚本列表变化（导入 / 删除）后保证选中项仍然有效
  useEffect(() => {
    if (!open) return
    if (localSites.length === 0) {
      if (selectedLocalKey) setSelectedLocalKey('')
      return
    }
    if (!localSites.some((s) => s.key === selectedLocalKey)) {
      setSelectedLocalKey(localSites[0].key)
    }
  }, [open, localSites, selectedLocalKey])

  // 打开面板 / 切换在线订阅时，保证当前订阅（尤其是排在后面的 MD5 配置）可见
  useEffect(() => {
    if (!open || !onlineOpen || isLocal) return
    const wrap = onlineListRef.current
    if (!wrap) return
    const node = wrap.querySelector<HTMLElement>('.picker__item.is-on')
    if (!node) return
    const cr = wrap.getBoundingClientRect()
    const nr = node.getBoundingClientRect()
    const pad = 6
    if (nr.top < cr.top + pad) {
      wrap.scrollTop -= cr.top + pad - nr.top
    } else if (nr.bottom > cr.bottom - pad) {
      wrap.scrollTop += nr.bottom + pad - cr.bottom
    }
  }, [open, onlineOpen, isLocal, pickedGroup, subs])

  // 选中本地脚本时读取它 homeContent 返回的真实分类（带会话内缓存）
  useEffect(() => {
    if (!open || !isLocal || !selectedLocalKey) {
      setCatLoading(false)
      setCatError('')
      setLocalCats([])
      setCatsKey('')
      return
    }
    const key = selectedLocalKey
    const cached = catCacheRef.current.get(key)
    if (cached) {
      setLocalCats(cached)
      setCatsKey(key)
      setCatError('')
      setCatLoading(false)
      return
    }
    let alive = true
    setCatLoading(true)
    setCatError('')
    setLocalCats([])
    setCatsKey('')
    void siteHome(key)
      .then((page) => {
        const cats = (page.categories ?? []).filter(
          (c) => c && typeof c.id === 'string' && typeof c.name === 'string',
        )
        catCacheRef.current.set(key, cats)
        if (!alive) return
        setLocalCats(cats)
        setCatsKey(key)
        setCatLoading(false)
      })
      .catch((e) => {
        if (!alive) return
        setLocalCats([])
        setCatsKey(key)
        setCatError(errText(e))
        setCatLoading(false)
      })
    return () => {
      alive = false
    }
  }, [open, isLocal, selectedLocalKey, catReload])

  // ESC 关闭 + 点遮罩关闭
  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        onClose()
      }
    }
    window.addEventListener('keydown', onKey, true)
    return () => window.removeEventListener('keydown', onKey, true)
  }, [open, onClose])

  /**
   * 本地脚本显示名：只显示脚本名，**不带 .py / .js 后缀** ——
   * 文件类型已经由左侧的 `.py` / `.js` 类型标表达，再拼后缀会重复。
   * 优先去掉真实文件名（或 name）尾部的脚本扩展名；.mjs 统一归为 .js 类。
   */
  const localFileName = (s: Site): string => {
    const meta = localMeta[s.key]
    const raw = (meta?.name || s.name || '').trim()
    const base = raw.replace(/\.(py|js|mjs)$/i, '').trim()
    return base || raw || '未命名脚本'
  }

  /** 导入本地脚本：paths 可以是文件路径（多选）或单个文件夹路径 */
  const doImportLocal = async (paths: string[]) => {
    if (!paths.length || localBusy) return
    setLocalBusy(true)
    try {
      const r = await importLocalSources(paths)
      const bits: string[] = []
      if (r.added > 0) bits.push(`新增 ${r.added} 个脚本源`)
      if (r.skipped > 0) bits.push(`${r.skipped} 个已存在`)
      toast(
        bits.length ? `本地源导入完成：${bits.join('，')}` : '没有导入新的本地源',
        r.added > 0 ? 'ok' : 'info',
      )
      if (r.warnings.length > 0) {
        toast(r.warnings.slice(0, 2).join('；'), 'error')
      }
      const previousKeys = new Set(localSites.map((s) => s.key))
      const nextSites = await onRefreshSites()
      await refreshLocalMeta()
      const freshLocal = nextSites
        .filter((s) => s.origin === LOCAL_SOURCE_ORIGIN)
        .slice()
        .sort((a, b) => a.order - b.order)
      // 优先选中刚导入的新脚本；若全部已存在则停在第一个本地脚本
      const chosen = freshLocal.find((s) => !previousKeys.has(s.key)) ?? freshLocal[0]
      if (chosen) {
        setPickedGroup(LOCAL_SOURCE_ORIGIN)
        setSelectedLocalKey(chosen.key)
        rememberLocalScript(chosen.key)
      }
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setLocalBusy(false)
    }
  }

  const addLocalFiles = async () => {
    if (localBusy) return
    try {
      const files = await pickLocalSourceFiles()
      if (files.length > 0) await doImportLocal(files)
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  const addLocalDir = async () => {
    if (localBusy) return
    try {
      const dir = await pickLocalSourceDir()
      if (dir) await doImportLocal([dir])
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  const retryCats = () => {
    if (!selectedLocalKey) return
    catCacheRef.current.delete(selectedLocalKey)
    setCatReload((n) => n + 1)
  }

  // ───────────────────────── 右侧列表自动记忆定位 ─────────────────────────
  const rightViewKey = isLocal
    ? selectedLocalKey
      ? `local:${selectedLocalKey}`
      : ''
    : pickedGroup
      ? `sub:${pickedGroup}`
      : ''
  // 同步给 onScroll：视图切换瞬间旧 DOM 的 scrollTop 不能记到新视图头上
  rightViewKeyRef.current = rightViewKey

  /** 本地脚本分类是否已属于当前选中脚本且不在加载中（拒绝上一个脚本的残留列表） */
  const catsForCurrent =
    isLocal && selectedLocalKey !== '' && catsKey === selectedLocalKey && !catLoading
  const currentCats = catsForCurrent ? localCats : NO_CATS

  const subMem = !isLocal && pickedGroup ? readSubMemory(pickedGroup) : null
  const localMem = isLocal && selectedLocalKey ? readLocalMemory(selectedLocalKey) : null

  const activeSiteInList = onlineSites.some((s) => s.key === activeSiteKey)
  const rememberedSiteKey =
    subMem?.lastPick && onlineSites.some((s) => s.key === subMem.lastPick) ? subMem.lastPick : ''
  /** 在线站点定位目标：当前站点优先，其次该订阅上次选定的站点 */
  const onlineAnchorKey = activeSiteInList ? activeSiteKey : rememberedSiteKey

  const activeCatValue = activeCategory ?? ''
  const activeCatInList =
    isLocal &&
    selectedLocalKey !== '' &&
    selectedLocalKey === activeSiteKey &&
    activeCatValue !== '' &&
    currentCats.some((c) => c.id === activeCatValue)
  const rememberedCatId =
    localMem?.lastPick && currentCats.some((c) => c.id === localMem.lastPick)
      ? localMem.lastPick
      : ''
  /** 本地分类定位目标：当前正在看的分类优先，其次该脚本上次进入的分类 */
  const localAnchorCatId = activeCatInList ? activeCatValue : rememberedCatId

  /**
   * 右侧列表自动定位：打开面板或切换来源 / 脚本、列表数据就绪时执行一次。
   *
   * - 选完目标没再手动滚动过 → 定位到当前/上次目标（不可见时滚到可见区中部）；
   * - 选完后又在面板里手动滚到别处 → 还原最后的手动滚动位置；
   * - 目标来自面板外（点播页自动挑站点/切分类）→ 以当前目标为准。
   */
  useEffect(() => {
    if (!open) {
      positionedViewRef.current = ''
      positionedSigRef.current = ''
      programmaticTopRef.current = null
      return
    }
    if (!rightViewKey) return
    if (isLocal && !catsForCurrent) return
    const anchor = isLocal ? localAnchorCatId : onlineAnchorKey
    const sig = `${rightViewKey}|${isLocal ? currentCats.length : onlineSites.length}|${anchor}`
    if (positionedSigRef.current === sig) return
    // 定位完成前禁止 onScroll 写入，避免把旧视图位置记到新视图
    positionedViewRef.current = ''
    const raf = requestAnimationFrame(() => {
      const container = rightListRef.current
      if (!container) return
      const max = Math.max(0, container.scrollHeight - container.clientHeight)
      const clampTop = (v: number) => Math.max(0, Math.min(max, Math.round(v)))
      const setTop = (v: number) => {
        const nv = clampTop(v)
        programmaticTopRef.current = nv
        container.scrollTop = nv
        // 值没变时浏览器不派发 scroll 事件，兜底清掉程序滚动标记
        window.setTimeout(() => {
          if (programmaticTopRef.current === nv) programmaticTopRef.current = null
        }, 250)
      }
      const visibleInList = (node: HTMLElement) => {
        const c = container.getBoundingClientRect()
        const n = node.getBoundingClientRect()
        return n.top >= c.top - 1 && n.bottom <= c.bottom + 1
      }
      const centerInList = (node: HTMLElement) => {
        const c = container.getBoundingClientRect()
        const n = node.getBoundingClientRect()
        const desired =
          container.scrollTop + (n.top - c.top) - (container.clientHeight - n.height) / 2
        setTop(desired)
      }
      const mem = isLocal ? readLocalMemory(selectedLocalKey) : readSubMemory(pickedGroup)
      let anchorNode: HTMLElement | null = null
      if (isLocal) {
        const idx = localAnchorCatId
          ? currentCats.findIndex((c) => c.id === localAnchorCatId)
          : -1
        const nodes = container.querySelectorAll<HTMLElement>('.picker__cat')
        anchorNode = idx >= 0 ? nodes[idx] ?? null : null
      } else {
        const idx = onlineAnchorKey
          ? onlineSites.findIndex((s) => s.key === onlineAnchorKey)
          : -1
        const nodes = container.querySelectorAll<HTMLElement>('.picker__site')
        anchorNode = idx >= 0 ? nodes[idx] ?? null : null
      }
      const saved = clampTop(mem.scrollTop)
      // 用户上次选完目标后又在面板里手动滚过 → 还原最后的手动滚动位置
      const scrolledAfterPick = mem.scrollAt > mem.pickAt
      // 当前目标来自面板外变化（自动挑站点 / 点播页切分类）或首次定位 → 以当前目标为准
      const activeAnchorIsCurrent = isLocal ? activeCatInList : activeSiteInList
      const anchorIsNew =
        !!anchorNode && anchor !== mem.lastPick && (mem.lastPick !== '' || activeAnchorIsCurrent)
      const forceAnchor = !!anchorNode && (!scrolledAfterPick || anchorIsNew)
      setTop(saved)
      if (forceAnchor && anchorNode) {
        if (!visibleInList(anchorNode)) centerInList(anchorNode)
      }
      // 把自动定位到的目标记回记忆：之后用户若手动滚动，就以手动位置为准
      if (anchorIsNew) {
        if (isLocal) rememberLocalCatPick(selectedLocalKey, anchor)
        else rememberSubPick(pickedGroup, anchor)
      }
      positionedViewRef.current = rightViewKey
      positionedSigRef.current = sig
    })
    return () => cancelAnimationFrame(raf)
  }, [
    open,
    rightViewKey,
    isLocal,
    pickedGroup,
    selectedLocalKey,
    onlineSites,
    currentCats,
    onlineAnchorKey,
    localAnchorCatId,
    catsForCurrent,
  ])

  /** 右侧列表手动滚动：只在定位完成后按当前视图保存位置 */
  const onRightScroll = () => {
    const el = rightListRef.current
    if (!el || !open) return
    const top = el.scrollTop
    if (programmaticTopRef.current !== null) {
      if (Math.abs(programmaticTopRef.current - top) <= 1) {
        // 这次滚动是自动定位产生的，不当作手动滚动记忆
        programmaticTopRef.current = null
        return
      }
      // 用户自己滚到了别处：清掉程序滚动标记，正常保存
      programmaticTopRef.current = null
    }
    const key = rightViewKeyRef.current
    if (!key || positionedViewRef.current !== key) return
    if (key.startsWith('sub:')) rememberSubScroll(key.slice(4), top)
    else if (key.startsWith('local:')) rememberLocalCatScroll(key.slice(6), top)
  }

  const pickedName = subs.find((s) => s.id === pickedGroup)?.name || ''
  /** 在线订阅按配置类型分组：JSON 配置 / MD5 配置 / 其他配置（仅保留非空分组） */
  const subGroups = useMemo(() => {
    const groups: {
      kind: SubConfigKind
      label: string
      hint: string
      items: Subscription[]
    }[] = [
      { kind: 'json', label: 'JSON 配置', hint: '标准订阅', items: [] },
      { kind: 'md5', label: 'MD5 配置', hint: '猫爪 .js.md5', items: [] },
      { kind: 'other', label: '其他配置', hint: 'HTML / TXT 等', items: [] },
    ]
    for (const s of subs) {
      const g = groups.find((x) => x.kind === subConfigKind(s))
      if (g) g.items.push(s)
    }
    return groups.filter((g) => g.items.length > 0)
  }, [subs])
  const selectedLocalName = selectedLocalSite ? localFileName(selectedLocalSite) : ''
  /** 本地脚本的真实文件全名（顶栏上下文、tooltip 用，保留扩展名方便区分同名脚本） */
  const selectedLocalFile = selectedLocalSite
    ? localMeta[selectedLocalSite.key]?.name || `${selectedLocalName}.${selectedLocalSite.kind === 'py' ? 'py' : 'js'}`
    : ''
  const groupHint = isLocal
    ? selectedLocalFile
      ? `本地导入 · ${selectedLocalFile}`
      : `本地导入 · ${localSites.length} 个脚本`
    : `${pickedName || '在线订阅'} · ${onlineSites.length} 个站点`

  if (!open) return null

  return (
    <div
      className="picker"
      role="dialog"
      aria-modal="true"
      aria-label="选择片源"
      onMouseDown={(e) => {
        // 点遮罩（而不是弹窗内部）才关闭
        if (!boxRef.current?.contains(e.target as Node)) onClose()
      }}
    >
      <div className="picker__box" ref={boxRef}>
        <header className="picker__head">
          <span className="picker__title-icon" aria-hidden="true">
            <IconVod size={18} />
          </span>
          <div className="picker__head-text">
            <h2 className="picker__title">选择片源</h2>
            <span className="picker__hint u-dim u-ellipsis">{groupHint}</span>
          </div>
          <button type="button" className="picker__close" onClick={onClose} aria-label="关闭">
            ✕
          </button>
        </header>

        <div className="picker__body">
          {/* ── 左列：来源分组（在线订阅 / 本地导入） ── */}
          <aside
            className={[
              'picker__col',
              'picker__col--subs',
              onlineOpen ? '' : 'is-online-collapsed',
            ]
              .filter(Boolean)
              .join(' ')}
          >
            <div
              className={[
                'picker__group',
                'picker__source-card',
                'picker__source-card--online',
                onlineOpen ? '' : 'is-collapsed',
              ]
                .filter(Boolean)
                .join(' ')}
              role="group"
              aria-label="在线订阅"
            >
                <button
                  type="button"
                  className="picker__group-title picker__group-toggle picker__source-head"
                  onClick={() => setOnlineOpen((v) => !v)}
                  aria-expanded={onlineOpen}
                  aria-controls="picker-online-list"
                  title={onlineOpen ? '收起在线订阅' : '展开在线订阅'}
                >
                  <span
                    className="picker__group-dot picker__group-dot--online"
                    aria-hidden="true"
                  />
                  <span className="picker__source-label">在线订阅</span>
                  <span className="picker__group-count">{subs.length}</span>
                  <span
                    className={`picker__toggle-caret ${onlineOpen ? 'is-open' : ''}`}
                    aria-hidden="true"
                  >
                    ▾
                  </span>
                </button>
                {onlineOpen ? (
                  <div
                    className="picker__group-body picker__group-body--grouped"
                    id="picker-online-list"
                    ref={onlineListRef}
                  >
                    {subs.length === 0 ? (
                      <div className="picker__group-empty u-dim">暂无在线订阅</div>
                    ) : (
                      subGroups.map((g) => (
                        <div
                          key={g.kind}
                          className={`picker__subgroup picker__subgroup--${g.kind}`}
                          role="group"
                          aria-label={`${g.label}订阅`}
                        >
                          <div className="picker__subgroup-head">
                            <span
                              className={`picker__subgroup-mark picker__subgroup-mark--${g.kind}`}
                              aria-hidden="true"
                            />
                            <span className="picker__subgroup-title">{g.label}</span>
                            <span className="picker__subgroup-count">{g.items.length}</span>
                            <span className="picker__subgroup-hint u-dim">{g.hint}</span>
                          </div>
                          <div className="picker__subgroup-list">
                            {g.items.map((s) => (
                              <button
                                key={s.id}
                                type="button"
                                className={[
                                  'picker__item',
                                  s.id === pickedGroup ? 'is-on' : '',
                                  s.enabled ? '' : 'is-off',
                                ]
                                  .filter(Boolean)
                                  .join(' ')}
                                onClick={() => setPickedGroup(s.id)}
                                title={s.name}
                              >
                                <span
                                  className={`picker__sub-kind picker__sub-kind--${subKindOf(s)}`}
                                  title={
                                    subKindOf(s) === 'live'
                                      ? '只提供直播频道，不参与点播搜索'
                                      : subKindOf(s) === 'mixed'
                                        ? '既有点播站点也带直播频道'
                                        : '提供点播站点'
                                  }
                                >
                                  {SUB_KIND_LABEL[subKindOf(s)]}
                                </span>
                                <span className="picker__item-name u-ellipsis">
                                  {s.name || '未命名'}
                                </span>
                                <span
                                  className={`picker__sub-fmt picker__sub-fmt--${
                                    subConfigKind(s) === 'md5' ? 'md5' : s.fmt
                                  }`}
                                >
                                  {subFormatLabel(s)}
                                </span>
                                {!s.enabled ? (
                                  <span className="picker__tag">停用</span>
                                ) : null}
                              </button>
                            ))}
                          </div>
                        </div>
                      ))
                    )}
                  </div>
                ) : null}
            </div>
            {/* 本地导入固定在左列底部：在线订阅再多也只滚上面的列表，
                「本地导入」始终一眼可见、随时可点。 */}
            <div
              className={[
                'picker__local-dock',
                'picker__source-card',
                'picker__source-card--local',
                'picker__group--local',
                localOpen ? '' : 'is-collapsed',
              ]
                .filter(Boolean)
                .join(' ')}
              role="group"
              aria-label="本地导入"
            >
              <button
                type="button"
                className={[
                  'picker__group-pick',
                  'picker__group-toggle',
                  'picker__source-head',
                  isLocal ? 'is-on' : '',
                ]
                  .filter(Boolean)
                  .join(' ')}
                onClick={() => setLocalOpen((v) => !v)}
                title={localOpen ? '收起本地导入' : '展开本地导入'}
                aria-expanded={localOpen}
                aria-controls="picker-local-body"
              >
                <span
                  className="picker__group-dot picker__group-dot--local"
                  aria-hidden="true"
                />
                <span className="picker__item-name">本地导入</span>
                <span className="picker__group-count">{localSites.length}</span>
                <span
                  className={`picker__toggle-caret ${localOpen ? 'is-open' : ''}`}
                  aria-hidden="true"
                >
                  ▾
                </span>
              </button>

              {localOpen ? (
                <div className="picker__local-body" id="picker-local-body">
                  <div className="picker__local-actions">
                    <button
                      type="button"
                      className="picker__add-local"
                      disabled={localBusy}
                      onClick={() => void addLocalFiles()}
                      title="选择本机的 .py / .js 脚本导入（可多选）"
                    >
                      {localBusy ? '正在导入…' : '＋ 添加文件'}
                    </button>
                    <button
                      type="button"
                      className="picker__add-dir"
                      disabled={localBusy}
                      onClick={() => void addLocalDir()}
                      title="单击选择文件夹，递归导入其中的 .py / .js / .mjs 脚本"
                      aria-label="选择文件夹并导入脚本"
                    >
                      <IconFolder size={14} />
                      <span>选择文件夹</span>
                    </button>
                  </div>

                  {localSites.length === 0 ? (
                    <div className="picker__local-empty u-dim">
                      还没有本地脚本，点击上方「添加文件」或「选择文件夹」
                    </div>
                  ) : (
                    <div
                      className="picker__local-list"
                      role="group"
                      aria-label="本地导入脚本"
                    >
                      {localSites.map((s) => {
                        const on = isLocal && selectedLocalKey === s.key
                        const isCurrent = s.key === activeSiteKey
                        const isPy = s.kind === 'py'
                        return (
                          <button
                            key={s.key}
                            type="button"
                            className={[
                              'picker__local-item',
                              on ? 'is-on' : '',
                              isCurrent ? 'is-current' : '',
                            ]
                              .filter(Boolean)
                              .join(' ')}
                            onClick={() => {
                              setPickedGroup(LOCAL_SOURCE_ORIGIN)
                              setSelectedLocalKey(s.key)
                              rememberLocalScript(s.key)
                            }}
                            title={localMeta[s.key]?.path || localFileName(s)}
                            aria-pressed={on}
                          >
                            <span
                              className={`picker__ext picker__ext--${isPy ? 'py' : 'js'}`}
                            >
                              {isPy ? '.py' : '.js'}
                            </span>
                            <span className="picker__item-name u-ellipsis">
                              {localFileName(s)}
                            </span>
                            {isCurrent ? (
                              <span className="picker__tag">当前</span>
                            ) : null}
                          </button>
                        )
                      })}
                    </div>
                  )}
                </div>
              ) : null}
            </div>
          </aside>

          {/* ── 右列：在线订阅站点 / 本地脚本的真实分类 ── */}
          <section className="picker__col picker__col--sites">
            <div className="picker__col-head">
              <div className="picker__col-heading">
                <span className="picker__col-title u-ellipsis">
                  {isLocal
                    ? selectedLocalName
                      ? `${selectedLocalName} · 真实分类`
                      : '本地导入 · 真实分类'
                    : `${pickedName || '在线订阅'} · 在线站点`}
                </span>
                <span className="picker__col-badge">
                  {isLocal
                    ? catError
                      ? '读取失败'
                      : catsForCurrent
                        ? `${currentCats.length} 项`
                        : '读取中'
                    : `${onlineSites.length} 项`}
                </span>
              </div>
              <span className="picker__col-hint u-dim">
                {isLocal ? (selectedLocalSite ? '点击分类直接进入' : '在左侧选择脚本') : '点击立即切换'}
              </span>
            </div>
            {/* 图例只解释在线站点的健康度圆点；本地分类没有圆点，不显示 */}
            {!isLocal ? (
              <div className="picker__legend" aria-label="状态说明">
                {(['ok', 'slow', 'unknown', 'dead'] as Health[]).map((h) => (
                  <span key={h} className="picker__legend-item" title={HEALTH_TIP[h]}>
                    <span
                      className={`picker__dot picker__dot--${h}`}
                      aria-hidden="true"
                    />
                    <span className="u-dim">{HEALTH_TEXT[h]}</span>
                  </span>
                ))}
              </div>
            ) : null}
            <div
              className={[
                'picker__list',
                isLocal ? 'picker__list--cats' : 'picker__list--sites',
              ]
                .filter(Boolean)
                .join(' ')}
              ref={rightListRef}
              onScroll={onRightScroll}
            >
              {isLocal ? (
                localSites.length === 0 ? (
                  <div className="picker__empty u-dim">
                    还没有本地导入的脚本，点击左侧「添加文件」或「选择文件夹」导入 .py / .js 脚本
                  </div>
                ) : !selectedLocalSite ? (
                  <div className="picker__empty u-dim">
                    请在左侧选择一个 .py / .js 脚本
                  </div>
                ) : !catsForCurrent ? (
                  <div className="picker__cats-state">
                    <span className="picker__spinner" aria-hidden="true" />
                    <span>
                      正在读取「{selectedLocalName}」的真实分类…
                    </span>
                  </div>
                ) : catError ? (
                  <div className="picker__cats-state picker__cats-state--err">
                    <div className="picker__cats-err-title">
                      「{selectedLocalName}」的真实分类读取失败
                    </div>
                    <div className="picker__cats-err-detail u-dim">{catError}</div>
                    <button
                      type="button"
                      className="btn btn--ghost picker__retry"
                      onClick={retryCats}
                    >
                      重试
                    </button>
                  </div>
                ) : currentCats.length === 0 ? (
                  <div className="picker__empty u-dim">
                    「{selectedLocalName}」没有返回分类
                  </div>
                ) : (
                  <div className="picker__cats" role="group" aria-label="真实分类">
                    {currentCats.map((c, idx) => {
                      const noId = c.id.trim() === ''
                      const isCurrentCat =
                        selectedLocalKey === activeSiteKey &&
                        activeCatValue !== '' &&
                        c.id === activeCatValue
                      const isLastCat = !isCurrentCat && c.id === localAnchorCatId
                      return (
                        <Focusable
                          key={`${selectedLocalKey}-${idx}-${c.id}`}
                          id={`picker-local-cat-${selectedLocalKey}-${idx}`}
                          group="picker-local-cats"
                          className={[
                            'picker__cat',
                            noId ? 'is-disabled' : '',
                            isCurrentCat ? 'is-current' : '',
                            isLastCat ? 'is-last' : '',
                          ]
                            .filter(Boolean)
                            .join(' ')}
                          disabled={noId}
                          onActivate={() => {
                            if (!noId) {
                              rememberLocalCatPick(selectedLocalKey, c.id)
                              onPick(activeSubId, selectedLocalKey, c.id)
                            }
                          }}
                          ariaLabel={c.name}
                          title={
                            noId
                              ? `${c.name}（该源未提供分类 id，无法打开）`
                              : c.name
                          }
                        >
                          <span className="picker__cat-name u-ellipsis">{c.name}</span>
                          {isCurrentCat ? (
                            <span className="picker__cat-tag">当前</span>
                          ) : isLastCat ? (
                            <span className="picker__cat-tag picker__cat-tag--last">上次</span>
                          ) : null}
                          <span className="picker__cat-go" aria-hidden="true">
                            ›
                          </span>
                        </Focusable>
                      )
                    })}
                  </div>
                )
              ) : onlineSites.length === 0 ? (
                <div className="picker__empty u-dim">这个在线订阅下没有站点</div>
              ) : (
                <div
                  className="picker__sites-grid"
                  role="group"
                  aria-label="在线订阅站点"
                >
                {onlineSites.map((s) => {
                  const isCurrent = s.key === activeSiteKey
                  const isLast = !isCurrent && s.key === onlineAnchorKey
                  // 跨订阅同名站点会被改名成 `布布#2`：把后缀标出来，
                  // 否则用户只看到两个「布布」却分不清哪个属于当前订阅
                  const dupSuffix = /#\d+$/.exec(s.key)?.[0] ?? ''
                  return (
                    <Focusable
                      key={s.key}
                      id={`picker-site-${s.key}`}
                      group="picker-sites"
                      className={[
                        'picker__site',
                        isCurrent ? 'is-on' : '',
                        isLast ? 'is-last' : '',
                      ]
                        .filter(Boolean)
                        .join(' ')}
                      onActivate={() => {
                        rememberSubPick(pickedGroup, s.key)
                        onPick(pickedGroup, s.key)
                      }}
                      ariaLabel={s.name}
                    >
                      <span
                        className={`picker__dot picker__dot--${s.health}`}
                        title={HEALTH_TIP[s.health]}
                        aria-label={HEALTH_TEXT[s.health]}
                      />
                      <span className="picker__item-name u-ellipsis">{s.name}</span>
                      {dupSuffix ? (
                        <span
                          className="picker__dup u-dim"
                          title="与其他订阅的站点同名，已自动区分"
                        >
                          {dupSuffix}
                        </span>
                      ) : null}
                      <span className="picker__kind u-dim">
                        {s.kind.toUpperCase()}
                      </span>
                      {isCurrent ? (
                        <span className="picker__tag">当前</span>
                      ) : isLast ? (
                        <span className="picker__tag picker__tag--last">上次</span>
                      ) : null}
                    </Focusable>
                  )
                })}
                </div>
              )}
            </div>
          </section>
        </div>
      </div>
    </div>
  )
}
