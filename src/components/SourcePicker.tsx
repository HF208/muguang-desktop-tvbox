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

export function SourcePicker({
  open,
  subs,
  sites,
  activeSubId,
  activeSiteKey,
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

  // 当前选中本地脚本的真实分类
  const [localCats, setLocalCats] = useState<SiteCategory[]>([])
  const [catLoading, setCatLoading] = useState(false)
  const [catError, setCatError] = useState('')
  const [catReload, setCatReload] = useState(0)
  const catCacheRef = useRef<Map<string, SiteCategory[]>>(new Map())

  const boxRef = useRef<HTMLDivElement | null>(null)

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
      return
    }
    setPickedGroup(activeSubId)
    setSelectedLocalKey((prev) => {
      if (localSites.some((s) => s.key === prev)) return prev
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

  // 选中本地脚本时读取它 homeContent 返回的真实分类（带会话内缓存）
  useEffect(() => {
    if (!open || !isLocal || !selectedLocalKey) {
      setCatLoading(false)
      setCatError('')
      setLocalCats([])
      return
    }
    const key = selectedLocalKey
    const cached = catCacheRef.current.get(key)
    if (cached) {
      setLocalCats(cached)
      setCatError('')
      setCatLoading(false)
      return
    }
    let alive = true
    setCatLoading(true)
    setCatError('')
    setLocalCats([])
    void siteHome(key)
      .then((page) => {
        const cats = (page.categories ?? []).filter(
          (c) => c && typeof c.id === 'string' && typeof c.name === 'string',
        )
        catCacheRef.current.set(key, cats)
        if (!alive) return
        setLocalCats(cats)
        setCatLoading(false)
      })
      .catch((e) => {
        if (!alive) return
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

  /** 本地脚本显示名：优先真实文件名，其次 name + kind 拼扩展名 */
  const localFileName = (s: Site): string => {
    const meta = localMeta[s.key]
    if (meta?.name) return meta.name
    const ext = s.kind === 'py' ? '.py' : s.kind === 'js' ? '.js' : ''
    if (!ext || s.name.toLowerCase().endsWith(ext)) return s.name
    return `${s.name}${ext}`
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

  const pickedName = subs.find((s) => s.id === pickedGroup)?.name || ''
  const selectedLocalName = selectedLocalSite ? localFileName(selectedLocalSite) : ''
  const groupHint = isLocal
    ? selectedLocalName
      ? `本地导入 · ${selectedLocalName}`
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
          <h2 className="picker__title">选择片源</h2>
          <span className="picker__hint u-dim u-ellipsis">{groupHint}</span>
          <button type="button" className="picker__close" onClick={onClose} aria-label="关闭">
            ✕
          </button>
        </header>

        <div className="picker__body">
          {/* ── 左列：来源分组（在线订阅 / 本地导入） ── */}
          <aside className="picker__col picker__col--subs">
            <div className="picker__col-head">
              <span>来源</span>
              <span className="picker__col-hint u-dim">在线订阅 / 本地导入</span>
            </div>
            <div className="picker__list">
              <div className="picker__group" role="group" aria-label="在线订阅">
                <button
                  type="button"
                  className="picker__group-title picker__group-toggle"
                  onClick={() => setOnlineOpen((v) => !v)}
                  aria-expanded={onlineOpen}
                  aria-controls="picker-online-list"
                  title={onlineOpen ? '收起在线订阅' : '展开在线订阅'}
                >
                  <span
                    className="picker__group-dot picker__group-dot--online"
                    aria-hidden="true"
                  />
                  <span>在线订阅</span>
                  <span className="picker__group-count">{subs.length}</span>
                  <span
                    className={`picker__toggle-caret ${onlineOpen ? 'is-open' : ''}`}
                    aria-hidden="true"
                  >
                    ▾
                  </span>
                </button>
                {onlineOpen ? (
                  <div className="picker__group-body" id="picker-online-list">
                    {subs.length === 0 ? (
                      <div className="picker__group-empty u-dim">暂无在线订阅</div>
                    ) : (
                      subs.map((s) => (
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
                          <span className="picker__item-name u-ellipsis">
                            {s.name || '未命名'}
                          </span>
                          {!s.enabled ? (
                            <span className="picker__tag">停用</span>
                          ) : null}
                        </button>
                      ))
                    )}
                  </div>
                ) : null}
              </div>
            </div>
            {/* 本地导入固定在左列底部：在线订阅再多也只滚上面的列表，
                「本地导入」始终一眼可见、随时可点。 */}
            <div
              className="picker__local-dock picker__group--local"
              role="group"
              aria-label="本地导入"
            >
              <button
                type="button"
                className={[
                  'picker__group-pick',
                  'picker__group-toggle',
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
                      {localBusy ? '正在导入…' : '＋ 添加本地导入'}
                    </button>
                    <button
                      type="button"
                      className="picker__add-dir"
                      disabled={localBusy}
                      onClick={() => void addLocalDir()}
                      title="选择一个文件夹，自动导入其中的 .py / .js 脚本"
                    >
                      文件夹
                    </button>
                  </div>

                  {localSites.length === 0 ? (
                    <div className="picker__local-empty u-dim">
                      尚未导入本地脚本，支持 .py / .js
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
              <span className="picker__col-title u-ellipsis">
                {isLocal
                  ? selectedLocalName
                    ? `${selectedLocalName} · 真实分类`
                    : '本地导入 · 真实分类'
                  : '在线订阅站点'}
              </span>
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
              className={['picker__list', isLocal ? 'picker__list--cats' : '']
                .filter(Boolean)
                .join(' ')}
            >
              {isLocal ? (
                localSites.length === 0 ? (
                  <div className="picker__empty u-dim">
                    还没有本地导入的脚本，点击左侧「添加本地导入」选择 .py / .js 文件
                  </div>
                ) : !selectedLocalSite ? (
                  <div className="picker__empty u-dim">
                    请在左侧选择一个 .py / .js 脚本
                  </div>
                ) : catLoading ? (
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
                ) : localCats.length === 0 ? (
                  <div className="picker__empty u-dim">
                    「{selectedLocalName}」没有返回分类
                  </div>
                ) : (
                  <div className="picker__cats" role="group" aria-label="真实分类">
                    {localCats.map((c, idx) => {
                      const noId = c.id.trim() === ''
                      return (
                        <Focusable
                          key={`${selectedLocalKey}-${idx}-${c.id}`}
                          id={`picker-local-cat-${selectedLocalKey}-${idx}`}
                          group="picker-local-cats"
                          className={['picker__cat', noId ? 'is-disabled' : '']
                            .filter(Boolean)
                            .join(' ')}
                          disabled={noId}
                          onActivate={() => {
                            if (!noId) onPick(activeSubId, selectedLocalKey, c.id)
                          }}
                          ariaLabel={c.name}
                          title={
                            noId
                              ? `${c.name}（该源未提供分类 id，无法打开）`
                              : c.name
                          }
                        >
                          <span className="picker__cat-name u-ellipsis">{c.name}</span>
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
                onlineSites.map((s) => {
                  const isCurrent = s.key === activeSiteKey
                  // 跨订阅同名站点会被改名成 `布布#2`：把后缀标出来，
                  // 否则用户只看到两个「布布」却分不清哪个属于当前订阅
                  const dupSuffix = /#\d+$/.exec(s.key)?.[0] ?? ''
                  return (
                    <Focusable
                      key={s.key}
                      id={`picker-site-${s.key}`}
                      group="picker-sites"
                      className={['picker__site', isCurrent ? 'is-on' : '']
                        .filter(Boolean)
                        .join(' ')}
                      onActivate={() => onPick(pickedGroup, s.key)}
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
                      {isCurrent ? <span className="picker__tag">当前</span> : null}
                    </Focusable>
                  )
                })
              )}
            </div>
          </section>
        </div>
      </div>
    </div>
  )
}
