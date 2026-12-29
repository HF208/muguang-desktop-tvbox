// Subs.tsx — 订阅管理页：添加、刷新、删除；显示格式嗅探结果、版本号、回滚状态。
import { useEffect, useMemo, useState } from 'react'
import { Focusable } from '../components/Focusable'
import {
  IconAlert,
  IconFolder,
  IconPulse,
  IconRefresh,
  IconSparkle,
  IconSub,
  IconTrash,
} from '../components/Icons'
import { Modal, ModalInput } from '../components/Modal'
import { TopBar } from '../components/TopBar'
import type { PushToast } from '../components/Toast'
import {
  addSubscription,
  listSubscriptions,
  refreshSubscription,
  removeSubscription,
  activeSubscription,
  renameSubscription,
  setActiveSubscription,
  toggleSubscription,
  setSubAutoUpdate,
} from '../lib/ipc'
import { subsJarStatus, subsJarFetch } from '../lib/ipc'
import type { JarStatus } from '../lib/ipc'
import type { Subscription } from '../lib/types'
import type { LiveProbeReport } from '../lib/types'
import { errText } from '../lib/types'
import {
  SUB_CONFIG_GROUPS,
  subConfigKind,
  subFormatLabel,
  subFormatTone,
} from '../lib/subFormat'
import { probeSubLives } from '../lib/ipc'
import { emitApp } from '../lib/appEvents'
import {
  importLocalSources,
  listLocalSources,
  pickLocalSourceDir,
  pickLocalSourceFiles,
  removeLocalSource,
  type LocalScriptSource,
} from '../lib/ipc'
import './Subs.css'

interface SubsProps {
  onBack: () => void
  /** 选好订阅后直接跳点播页 */
  onGotoVod: () => void
  toast: PushToast
}

/** 加密订阅的说明文案（订阅列表与详情里共用）。 */
const ENCRYPTED_HINT =
  '该订阅的配置经过加密（$#…#$ 格式），本软件只支持明文配置。' +
  '请联系订阅提供者索取明文地址，或换用其它订阅。'

export function SubsPage({ onBack, onGotoVod, toast }: SubsProps) {
  const [subs, setSubs] = useState<Subscription[]>([])
  /** 各订阅的 JAR 依赖状态（缺失的 JAR 会让整个订阅的站点都打不开） */
  const [jarStatus, setJarStatus] = useState<JarStatus[]>([])
  const [loading, setLoading] = useState(true)
  const [spec, setSpec] = useState('')
  const [subName, setSubName] = useState('')
  const [busyId, setBusyId] = useState<string | null>(null)
  const [adding, setAdding] = useState(false)
  const [scrolled, setScrolled] = useState(false)
  /** 当前在用的订阅 id：点播页只展示它的内容 */
  const [activeId, setActiveId] = useState('')
  /** 重命名弹窗（替代 window.prompt：原生弹框不跟主题） */
  const [renameDlg, setRenameDlg] = useState<{ id: string; name: string } | null>(null)
  const [renameValue, setRenameValue] = useState('')
  /**
   * 分类筛选：全部 / 点播 / 直播。
   *
   * ## 为什么要分
   *
   * 用户手上同时有影视订阅（摸鱼儿、王二小…）和纯直播源（iptv.m3u）。
   * 平铺在一个列表里时，两类东西的操作诉求完全不同：
   *   - 点播订阅：关心「站点数、能不能搜到片、哪个在用」
   *   - 直播源：关心「频道数、分组数、台能不能拉起来」
   * 混在一起看，既找不到想找的那个，也读不懂每行右侧那些数字是什么意思。
   */
  const [kindFilter, setKindFilter] = useState<'all' | 'vod' | 'live'>('all')
  /** 订阅页两大分组（在线订阅 / 本地导入）的展开状态，默认都展开 */
  const [onlineOpen, setOnlineOpen] = useState(true)
  const [localOpen, setLocalOpen] = useState(true)
  /**
   * 直播源探测状态。
   *
   * `probingId` 是正在探测的订阅 id（空串 = 没在探测）；
   * `probeResult` 是探测报告，展示在弹窗里。
   */
  const [probingId, setProbingId] = useState('')
  const [probeResult, setProbeResult] = useState<LiveProbeReport | null>(null)
  /** 已导入的本地 py / js 脚本源（独立于订阅的本地站点） */
  const [localSources, setLocalSources] = useState<LocalScriptSource[]>([])
  /** 本地源导入中（避免重复点击） */
  const [localBusy, setLocalBusy] = useState(false)

  const load = async () => {
    setLoading(true)
    try {
      const [list, act] = await Promise.all([listSubscriptions(), activeSubscription()])
      setSubs(list)
      setActiveId(act)
      // JAR 依赖检查：缺失的 JAR 会让整个订阅的站点都打不开。
      // 失败不影响主流程（只是少一个诊断提示）。
      try {
        setJarStatus(await subsJarStatus())
      } catch {
        /* 忽略 */
      }
      try {
        setLocalSources(await listLocalSources())
      } catch {
        /* 忽略：本地源列表失败不影响订阅管理 */
      }
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    void load()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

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
        // 最多提示前两条，避免刷屏
        toast(r.warnings.slice(0, 2).join('；'), 'error')
      }
      setLocalSources(await listLocalSources())
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setLocalBusy(false)
    }
  }

  const onPickLocalFiles = async () => {
    if (localBusy) return
    try {
      const files = await pickLocalSourceFiles()
      if (files.length > 0) await doImportLocal(files)
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  const onPickLocalDir = async () => {
    if (localBusy) return
    try {
      const dir = await pickLocalSourceDir()
      if (dir) await doImportLocal([dir])
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  const onRemoveLocal = async (key: string, name: string) => {
    try {
      await removeLocalSource(key)
      setLocalSources(await listLocalSources())
      toast(`已移除本地源「${name}」（磁盘上的脚本文件保留）`, 'ok')
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  /**
   * 判定一个订阅属于哪一类。
   *
   * 依据是它实际解析出来的内容，而不是地址后缀 ——
   * TVBox 生态里 `.json` 返回 HTML 错误页、`.txt` 其实是 m3u 的情况很常见，
   * 按后缀猜必然猜错。
   *
   * - 只有频道、没有站点 → 直播源
   * - 只有站点、没有频道 → 点播订阅
   * - 两者都有 → 混合（绝大多数影视订阅都属于这类：站点为主，偶尔带 lives）
   * - 还没刷新过（都是 0）→ 归到点播，让用户能看到并点刷新
   */
  const kindOf = (s: Subscription): 'vod' | 'live' | 'mixed' => {
    const vod = s.vodCount > 0
    const live = s.liveCount > 0
    if (live && !vod) return 'live'
    if (vod && live) return 'mixed'
    return 'vod'
  }

  /** 按当前筛选条件过滤后的列表 */
  const visibleSubs = subs.filter((s) => {
    if (kindFilter === 'all') return true
    const k = kindOf(s)
    if (kindFilter === 'vod') return k === 'vod' || k === 'mixed'
    return k === 'live' || k === 'mixed'
  })

  const counts = {
    all: subs.length,
    vod: subs.filter((s) => kindOf(s) !== 'live').length,
    live: subs.filter((s) => kindOf(s) !== 'vod').length,
  }

  /**
   * 已添加列表按配置格式分组：JSON 配置 / MD5 配置 / M3U 配置 / TXT 配置 /
   * HTML 配置 / 其他配置（只保留非空分组）。
   *
   * - 猫爪 `.js.md5` 订阅（解析后的快照是 JSON，但地址是 MD5 校验入口）归入
   *   「MD5 配置」，与 JSON 配置分开；
   * - 直播订阅按后端识别出的真实直播格式（liveFormat）区分 M3U / TXT / HTML。
   */
  const configGroups = useMemo(
    () =>
      SUB_CONFIG_GROUPS.map((g) => ({
        ...g,
        items: visibleSubs.filter((s) => subConfigKind(s) === g.kind),
      })).filter((g) => g.items.length > 0),
    [visibleSubs],
  )

  const onAdd = async () => {
    const s = spec.trim()
    if (!s) {
      toast('请输入订阅地址', 'error')
      return
    }
    setAdding(true)
    try {
      const created = await addSubscription(s, subName)
      setSpec('')
      setSubName('')
      await load()
      toast(`已添加订阅，正在刷新…`, 'ok')
      // 添加后立即刷新一次，用户不用再点
      setBusyId(created.id)
      try {
        const rep = await refreshSubscription(created.id)
        await load()
        if (rep.rolledBack) {
          toast('解析失败，未生效（已保留原配置）', 'error')
        } else {
          toast(`解析成功：点播 ${rep.vod} 个，直播 ${rep.live} 个`, 'ok')
        }
      } catch (e) {
        toast(errText(e), 'error')
      } finally {
        setBusyId(null)
      }
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setAdding(false)
    }
  }

  const onRefresh = async (id: string) => {
    setBusyId(id)
    try {
      const rep = await refreshSubscription(id)
      await load()
      // 重新解析会重建直播分组（自带直播源的订阅尤其明显），通知直播页重拉
      if (!rep.rolledBack) emitApp('sub:changed', { id })
      if (rep.rolledBack) {
        toast(
          `订阅解析失败，已回滚到第 ${rep.revision} 版${rep.warnings.length ? `（${rep.warnings[0]}）` : ''}`,
          'error',
        )
      } else {
        toast(`已更新到第 ${rep.revision} 版：点播 ${rep.vod}，直播 ${rep.live}`, 'ok')
      }
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setBusyId(null)
    }
  }

  const onRemove = async (id: string) => {
    setBusyId(id)
    try {
      await removeSubscription(id)
      await load()
      // 删掉的订阅可能自带直播源，直播页需要重拉
      emitApp('sub:changed', { id })
      toast('已删除订阅', 'ok')
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setBusyId(null)
    }
  }

  /** 重命名：走应用内弹窗，样式跟主题走。 */
  const onRename = (id: string, cur: string) => {
    setRenameValue(cur)
    setRenameDlg({ id, name: cur })
  }

  const submitRename = async () => {
    if (!renameDlg) return
    const next = renameValue.trim()
    try {
      await renameSubscription(renameDlg.id, next)
      setRenameDlg(null)
      await load()
      toast(next ? `已重命名为「${next}」` : '已取消命名', 'ok')
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  /**
   * 探测某订阅自带的直播源。
   *
   * 影视订阅的 `lives` 里混着大量死链（上游删了、域名挂了、返回 404）。
   * 刷新订阅时只是并发拉一遍、失败的记条警告就过去了，
   * 用户看到的是「这个订阅明明有直播，为什么列表里没有」，却无从知道哪条坏了。
   */
  const onProbeLives = async (id: string, name: string) => {
    setProbingId(id)
    setProbeResult(null)
    try {
      const r = await probeSubLives(id)
      setProbeResult(r)
      if (r.total === 0) {
        toast(`「${name}」的配置里没有自带直播源`, 'info')
      } else {
        toast(
          `探测完成：${r.alive}/${r.total} 条可用` + (r.alive === 0 ? '（全是死链）' : ''),
          r.alive > 0 ? 'ok' : 'error',
        )
      }
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setProbingId('')
    }
  }

  /**
   * 切换「随作者更新」。
   *
   * 订阅地址指向作者维护的配置，作者会不定期换站点和 spider jar 地址。
   * 开启后应用启动时会自动检查（默认 6 小时一次），
   * 用户不必记得手动点刷新。
   */
  const onToggleAutoUpdate = async (id: string, auto: boolean, name: string) => {
    setBusyId(id)
    try {
      await setSubAutoUpdate(id, !auto)
      await load()
      toast(
        !auto
          ? `已开启「${name}」的自动更新`
          : `已关闭「${name}」的自动更新`,
        'ok',
      )
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setBusyId(null)
    }
  }

  /**
   * 切换启用状态。
   *
   * 停用不是删除：配置和已抓取的快照都留在磁盘上，只是不参与点播/直播，
   * 重新启用不需要再联网抓取。
   */
  const onToggle = async (id: string, enabled: boolean, name: string) => {
    setBusyId(id)
    try {
      await toggleSubscription(id, !enabled)
      await load()
      toast(
        !enabled ? `已启用「${name}」` : `已停用「${name}」，其站点暂时不可用`,
        'ok',
      )
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setBusyId(null)
    }
  }

  /**
   * 复制订阅地址。
   *
   * 优先用 Clipboard API；它在非安全上下文（某些 WebView 配置）会抛错，
   * 这时退化到 textarea + execCommand 的老办法，保证功能可用。
   */
  const onCopy = async (spec: string) => {
    try {
      await navigator.clipboard.writeText(spec)
      toast('订阅地址已复制', 'ok')
      return
    } catch {
      /* 继续尝试兜底方案 */
    }
    try {
      const ta = document.createElement('textarea')
      ta.value = spec
      ta.style.position = 'fixed'
      ta.style.opacity = '0'
      document.body.appendChild(ta)
      ta.select()
      const ok = document.execCommand('copy')
      document.body.removeChild(ta)
      toast(ok ? '订阅地址已复制' : '复制失败，请手动选中', ok ? 'ok' : 'error')
    } catch {
      toast('复制失败，请手动选中地址', 'error')
    }
  }

  /**
   * 选中某个订阅并直接进入点播页。
   *
   * 这是「切换订阅」的主入口：用户在这里点一行，点播页立刻换成那个订阅的内容。
   * 之所以放在订阅页而不是点播页顶部做选择器，是因为点播页一旦有选择器，
   * 就会和「海报墙 + 分类」争夺注意力；而订阅页本身就是管理入口，语义更自然。
   */
  const onUse = async (id: string, name: string) => {
    if (busyId) return
    setBusyId(id)
    try {
      await setActiveSubscription(id)
      setActiveId(id)
      // 有些订阅自带直播源（藤原就是），直播页也要跟着换
      emitApp('sub:changed', { id })
      toast(`已切换到「${name || '该订阅'}」`, 'ok')
      onGotoVod()
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setBusyId(null)
    }
  }

  const activeSub = subs.find((s) => s.id === activeId) || null

  return (
    <div className="subs">
      <TopBar title="订阅" showBack onBack={onBack} scrolled={scrolled} />

      <div
        className="subs__scroll"
        onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 8)}
      >
        {/* ── 顶部概览横幅 ── */}
        <section className="subs__hero">
          <span className="subs__hero-orb subs__hero-orb--a" aria-hidden="true" />
          <span className="subs__hero-orb subs__hero-orb--b" aria-hidden="true" />
          <div className="subs__hero-main">
            <span className="subs__hero-eyebrow">
              <IconSub size={15} />
              订阅中心
            </span>
            <h1 className="subs__hero-title">订阅与本地脚本源</h1>
            <p className="subs__hero-sub">
              「在线订阅」按配置格式自动分组（JSON / MD5 / M3U / TXT / HTML），点击卡片即可切换为当前点播源；「本地导入」的 .py / .js 脚本作为独立站点，切换订阅不会丢失。
            </p>
            <div className="subs__hero-stats">
              <span className="subs__stat">
                <b>{counts.all}</b>
                <i>在线订阅</i>
              </span>
              <span className="subs__stat">
                <b>{counts.vod}</b>
                <i>点播源</i>
              </span>
              <span className="subs__stat">
                <b>{counts.live}</b>
                <i>直播源</i>
              </span>
              <span className="subs__stat">
                <b>{localSources.length}</b>
                <i>本地导入</i>
              </span>
            </div>
          </div>
          <div className="subs__hero-side">
            <span className="subs__hero-active-label">当前使用中</span>
            {activeSub ? (
              <>
                <span
                  className="subs__hero-active-name u-ellipsis"
                  title={activeSub.name || activeSub.spec}
                >
                  {activeSub.name || domainOf(activeSub.spec)}
                </span>
                <span className="subs__hero-active-meta">
                  {[
                    kindOf(activeSub) !== 'live' && activeSub.vodCount > 0
                      ? `点播 ${activeSub.vodCount}`
                      : '',
                    kindOf(activeSub) !== 'vod' && activeSub.liveCount > 0
                      ? `直播 ${activeSub.liveCount}`
                      : '',
                  ]
                    .filter(Boolean)
                    .join(' · ')}
                </span>
              </>
            ) : (
              <span className="subs__hero-active-name u-dim">未选择订阅</span>
            )}
          </div>
        </section>

        <div className="subs__groups">
          {/* ── 分组一：在线订阅（添加订阅 + 已添加列表，按配置格式分组） ── */}
          <section className="subs__group subs__group--online" aria-label="在线订阅">
            <button
              type="button"
              className="subs__group-head"
              onClick={() => setOnlineOpen((v) => !v)}
              aria-expanded={onlineOpen}
              aria-controls="subs-online-body"
              title={onlineOpen ? '收起在线订阅' : '展开在线订阅'}
            >
              <span className="subs__group-dot subs__group-dot--online" aria-hidden="true" />
              <span className="subs__group-title">在线订阅</span>
              <span className="subs__group-count">{counts.all}</span>
              <span className="subs__group-hint u-dim">
                添加订阅 · 按配置格式分组 · 点击卡片切换为当前点播源
              </span>
              <span
                className={`subs__group-caret ${onlineOpen ? 'is-open' : ''}`}
                aria-hidden="true"
              >
                ▾
              </span>
            </button>
            {onlineOpen ? (
              <div className="subs__group-body" id="subs-online-body">
          <section className="subs__add">
            <div className="subs__card-head">
              <span className="subs__card-icon subs__card-icon--add" aria-hidden="true">
                <IconSparkle size={18} />
              </span>
              <div className="subs__card-titles">
                <h2 className="subs__section-title">添加订阅</h2>
                <p className="subs__card-desc">
                  粘贴地址后按 Enter 或点击按钮即可添加并刷新。格式自动嗅探，不依赖文件后缀——返回
                  HTML 错误页的情况非常常见。
                </p>
              </div>
            </div>
            <div className="subs__add-row">
              <input
                className="input subs__name"
                value={subName}
                placeholder="名称（可选）"
                onChange={(e) => setSubName(e.target.value)}
                onKeyDown={(e) => {
                  // 与地址输入框一致：焦点在名称框按 Enter 也直接添加并刷新
                  if (e.key === 'Enter') {
                    e.preventDefault()
                    void onAdd()
                  }
                }}
                aria-label="订阅名称"
              />
              <input
                className="input subs__input"
                value={spec}
                placeholder="https://example.com/api.json　或　D:\configs\live.txt"
                onChange={(e) => setSpec(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault()
                    void onAdd()
                  }
                }}
                aria-label="订阅地址"
              />
              <Focusable
                id="subs-add-btn"
                group="add"
                className="subs__add-btn btn btn--primary"
                disabled={adding}
                onActivate={() => void onAdd()}
              >
                {adding ? '添加中…' : '添加并刷新'}
              </Focusable>
            </div>
            <div className="subs__fmt-legend" aria-label="支持的配置格式">
              <span className="subs__fmt-legend-label">支持格式</span>
              <span className="subs__fmt-pill subs__fmt-pill--json">JSON 配置</span>
              <span className="subs__fmt-pill subs__fmt-pill--md5">MD5 配置</span>
              <span className="subs__fmt-pill subs__fmt-pill--m3u">M3U 配置</span>
              <span className="subs__fmt-pill subs__fmt-pill--txt">TXT 配置</span>
              <span className="subs__fmt-pill subs__fmt-pill--html">HTML 直播</span>
            </div>
          </section>
        <section className="subs__list-wrap">
          <div className="subs__list-head">
            <h2 className="subs__section-title">
              已添加
              <span className="subs__count-pill">{counts.all}</span>
            </h2>
            <div className="subs__filters" role="group" aria-label="按类型筛选订阅">
              {(
                [
                  ['all', '全部', counts.all],
                  ['vod', '点播', counts.vod],
                  ['live', '直播', counts.live],
                ] as const
              ).map(([k, label, n]) => (
                <button
                  key={k}
                  type="button"
                  className={[
                    'subs__filter',
                    kindFilter === k ? 'subs__filter--on' : '',
                  ]
                    .filter(Boolean)
                    .join(' ')}
                  onClick={() => setKindFilter(k)}
                  aria-pressed={kindFilter === k}
                >
                  {label}
                  <span className="subs__filter-n">{n}</span>
                </button>
              ))}
            </div>
            <Focusable
              id="subs-reload"
              group="toolbar"
              className="btn btn--ghost subs__mini subs__reload"
              onActivate={() => void load()}
            >
              <IconRefresh size={16} />
              重新载入
            </Focusable>
          </div>

          {loading ? (
            <div className="subs__fmt-groups">
              {Array.from({ length: 3 }, (_, i) => (
                <div key={i} className="skeleton subs__skeleton" />
              ))}
            </div>
          ) : subs.length === 0 ? (
            <div className="subs__empty-card state-block">
              <span className="subs__empty-icon" aria-hidden="true">
                <IconSub size={26} />
              </span>
              <div className="state-block__title">还没有订阅</div>
              <div className="state-block__desc">
                在上方输入一个订阅地址开始即可。首次添加会自动解析并展开其中的站点与频道。
              </div>
            </div>
          ) : visibleSubs.length === 0 ? (
            <div className="subs__empty-card state-block">
              <span className="subs__empty-icon" aria-hidden="true">
                <IconSub size={26} />
              </span>
              <div className="state-block__title">
                {kindFilter === 'live' ? '还没有直播源' : '还没有点播订阅'}
              </div>
              <div className="state-block__desc">
                {kindFilter === 'live'
                  ? '在上方添加一个 m3u / txt 直播源地址即可。'
                  : '在上方添加一个影视订阅（JSON 配置）即可。'}
              </div>
            </div>
          ) : (
            <div className="subs__fmt-groups">
              {configGroups.map((group) => (
                <div
                  key={group.kind}
                  className={`subs__fmt-group subs__fmt-group--${group.kind}`}
                  role="group"
                  aria-label={`${group.label}订阅`}
                >
                  <div className="subs__fmt-group-head">
                    <span
                      className={`subs__fmt-group-mark subs__fmt-group-mark--${group.kind}`}
                      aria-hidden="true"
                    />
                    <span className="subs__fmt-group-title">{group.label}</span>
                    <span className="subs__fmt-group-count">{group.items.length}</span>
                    <span className="subs__fmt-group-hint u-dim">{group.hint}</span>
                  </div>
                  <div className="subs__list">
                    {group.items.map((s) => {
                      const isActive = s.id === activeId
                      const kind = kindOf(s)
                      const fmtKind = subConfigKind(s)
                      return (
                        <div
                          key={s.id}
                          className={[
                            'subs__item',
                            `subs__item--${fmtKind}`,
                            s.enabled ? '' : 'subs__item--off',
                            isActive ? 'subs__item--active' : '',
                          ]
                            .filter(Boolean)
                            .join(' ')}
                        >
                          {/* 整行主体点击 = 选中该订阅并进点播页 */}
                          <div
                            className="subs__item-main"
                            role="button"
                            tabIndex={0}
                            onClick={() => void onUse(s.id, s.name)}
                            onKeyDown={(e) => {
                              if (e.key === 'Enter' || e.key === ' ') {
                                e.preventDefault()
                                void onUse(s.id, s.name)
                              }
                            }}
                            title="点击使用这个订阅"
                          >
                            <div className="subs__item-top">
                              {/* 名称优先；未命名时回退域名，保证列表永远可辨认 */}
                              <span className="subs__name u-ellipsis" title={s.name || s.spec}>
                                {s.name || domainOf(s.spec)}
                              </span>
                              {/* 当前在用的订阅打上醒目标记 */}
                              {isActive ? <span className="subs__using">使用中</span> : null}
                              {/* 类型徽章：一眼分清这是点播订阅还是直播源 */}
                              <span
                                className={`subs__kind subs__kind--${kind}`}
                                title={
                                  kind === 'live'
                                    ? '只提供直播频道，不参与点播搜索'
                                    : kind === 'mixed'
                                      ? '既有点播站点也带直播频道'
                                      : '提供点播站点'
                                }
                              >
                                {kind === 'live' ? '直播' : kind === 'mixed' ? '点播+直播' : '点播'}
                              </span>
                              <span className={`subs__fmt subs__fmt--${subFormatTone(s)}`}>
                                {subFormatLabel(s)}
                              </span>
                              {/* 加密订阅：给个可点的说明，别让用户以为是格式错误 */}
                              {s.fmt === 'encrypted' ? (
                                <span className="subs__enc" title={ENCRYPTED_HINT}>
                                  无法解密
                                </span>
                              ) : null}
                            </div>
                            <div className="subs__item-spec" title={s.spec}>
                              <span className="subs__spec u-ellipsis">{s.spec}</span>
                            </div>
                            <div className="subs__item-meta">
                              <span className="subs__meta-chip">第 {s.revision} 版</span>
                              {s.fetchedAtMs > 0 ? (
                                <span className="subs__meta-chip">
                                  更新于 {fmtTime(s.fetchedAtMs)}
                                </span>
                              ) : null}
                              {/* 按类型只显示相关的那几个数字：
                                  直播源显示「点播 0」没有意义，反之亦然 */}
                              {kind !== 'live' && s.vodCount > 0 ? (
                                <span className="subs__meta-chip subs__meta-chip--vod">
                                  点播 {s.vodCount}
                                </span>
                              ) : null}
                              {kind !== 'vod' && s.liveCount > 0 ? (
                                <span className="subs__meta-chip subs__meta-chip--live">
                                  直播 {s.liveCount}
                                </span>
                              ) : null}
                            </div>
                            {(() => {
                              // ## JAR 依赖问题 → 整个订阅的站点都打不开
                              //
                              // 两种情况必须区分清楚，否则用户会去点「重试下载」而那是没用的：
                              //  1. JAR 没下载下来（源站地址失效）→ 重试有意义
                              //  2. JAR 下载了但含 ARM native 库 → 桌面 JVM 跑不了，
                              //     重试下载无意义，需要 CPU 模拟器
                              const all = jarStatus.filter((j) => j.subId === s.id)
                              const missing = all.filter((j) => !j.ready)
                              const armBlocked = all.filter((j) => j.ready && j.hasArmNative)
                              if (missing.length === 0 && armBlocked.length === 0) return null

                              if (missing.length > 0) {
                                const totalSites = missing.reduce((n, j) => n + j.sites, 0)
                                return (
                                  <div className="subs__err">
                                    <IconAlert size={14} />
                                    <span>
                                      执行引擎缺失：{totalSites} 个站点无法使用（JAR 下载失败）
                                    </span>
                                    <button
                                      type="button"
                                      className="subs__jar-retry"
                                      onClick={(ev) => {
                                        ev.stopPropagation()
                                        void (async () => {
                                          try {
                                            const n = await subsJarFetch(missing[0].url)
                                            toast(`JAR 下载成功（${Math.round(n / 1024)} KB）`, 'ok')
                                            void load()
                                          } catch (e) {
                                            toast(`下载失败：${errText(e)}`, 'error')
                                          }
                                        })()
                                      }}
                                    >
                                      重试下载
                                    </button>
                                  </div>
                                )
                              }

                              const armSites = armBlocked.reduce((n, j) => n + j.sites, 0)
                              return (
                                <div className="subs__err subs__err--info">
                                  <IconAlert size={14} />
                                  <span title="该订阅的 JAR 含 ARM 原生库，桌面 JVM 无法执行，需要 CPU 模拟器">
                                    {armSites} 个站点暂不可用：JAR 含 ARM 原生库，桌面环境无法执行
                                  </span>
                                </div>
                              )
                            })()}
                            {s.lastError ? (
                              <div className="subs__err">
                                <IconAlert size={14} />
                                <span className="u-ellipsis" title={s.lastError}>
                                  {s.lastError}
                                </span>
                              </div>
                            ) : null}
                          </div>
                          <div className="subs__item-actions">
                            {/* 随作者更新：开启后启动时自动跟进作者的最新配置。
                                高亮表示已开启，用户一眼能看出哪些订阅在自动更新。 */}
                            <Focusable
                              id={`subs-auto-${s.id}`}
                              group={`item-${s.id}`}
                              className={`subs__act ${s.autoUpdate ? 'subs__act--on' : ''} btn btn--ghost`}
                              disabled={busyId === s.id}
                              onActivate={() =>
                                void onToggleAutoUpdate(
                                  s.id,
                                  s.autoUpdate,
                                  s.name || domainOf(s.spec),
                                )
                              }
                              ariaLabel={s.autoUpdate ? '关闭自动更新' : '开启自动更新'}
                              title={
                                s.autoUpdate
                                  ? `自动更新已开启（每 ${Math.round((s.updateIntervalMs || 21600000) / 3600000)} 小时检查一次）`
                                  : '开启后随作者更新自动刷新'
                              }
                            >
                              {s.autoUpdate ? '自动 ✓' : '自动'}
                            </Focusable>
                            {/* 切换：停用的订阅整行变暗，一眼能看出它不参与使用 */}
                            <Focusable
                              id={`subs-toggle-${s.id}`}
                              group={`item-${s.id}`}
                              className={`subs__act ${s.enabled ? '' : 'subs__act--on'} btn btn--ghost`}
                              disabled={busyId === s.id}
                              onActivate={() => void onToggle(s.id, s.enabled, s.name || domainOf(s.spec))}
                            >
                              {s.enabled ? '停用' : '启用'}
                            </Focusable>
                            <Focusable
                              id={`subs-copy-${s.id}`}
                              group={`item-${s.id}`}
                              className="subs__act btn btn--ghost"
                              onActivate={() => void onCopy(s.spec)}
                            >
                              复制
                            </Focusable>
                            <Focusable
                              id={`subs-rename-${s.id}`}
                              group={`item-${s.id}`}
                              className="subs__act btn btn--ghost"
                              onActivate={() => onRename(s.id, s.name)}
                            >
                              重命名
                            </Focusable>
                            <Focusable
                              id={`subs-refresh-${s.id}`}
                              group={`item-${s.id}`}
                              className="subs__act btn btn--ghost"
                              disabled={busyId === s.id}
                              onActivate={() => void onRefresh(s.id)}
                            >
                              <IconRefresh size={15} />
                              {busyId === s.id ? '刷新中…' : '刷新'}
                            </Focusable>
                            {/* 只有可能带直播的订阅才显示探测按钮：纯点播订阅点它没意义 */}
                            {kind !== 'vod' ? (
                              <Focusable
                                id={`subs-probe-${s.id}`}
                                group={`item-${s.id}`}
                                className="subs__act btn btn--ghost"
                                disabled={probingId === s.id}
                                onActivate={() => void onProbeLives(s.id, s.name || domainOf(s.spec))}
                                title="探测这个订阅自带的直播源，看哪几条能用"
                              >
                                <IconPulse size={15} />
                                {probingId === s.id ? '探测中…' : '探测直播'}
                              </Focusable>
                            ) : null}
                            <Focusable
                              id={`subs-del-${s.id}`}
                              group={`item-${s.id}`}
                              className="subs__act subs__act--danger btn btn--danger"
                              disabled={busyId === s.id}
                              onActivate={() => void onRemove(s.id)}
                            >
                              <IconTrash size={15} />
                              删除
                            </Focusable>
                          </div>
                        </div>
                      )
                    })}
                  </div>
                </div>
              ))}
            </div>
          )}
        </section>
              </div>
            ) : null}
          </section>

          {/* ── 分组二：本地导入（本机 .py / .js 脚本源） ── */}
          <section className="subs__group subs__group--local" aria-label="本地导入">
            <button
              type="button"
              className="subs__group-head"
              onClick={() => setLocalOpen((v) => !v)}
              aria-expanded={localOpen}
              aria-controls="subs-local-body"
              title={localOpen ? '收起本地导入' : '展开本地导入'}
            >
              <span className="subs__group-dot subs__group-dot--local" aria-hidden="true" />
              <span className="subs__group-title">本地导入</span>
              <span className="subs__group-count">{localSources.length}</span>
              <span className="subs__group-hint u-dim">
                本机 .py / .js 脚本源 · 导入后作为独立站点 · 切换订阅不丢失
              </span>
              <span
                className={`subs__group-caret ${localOpen ? 'is-open' : ''}`}
                aria-hidden="true"
              >
                ▾
              </span>
            </button>
            {localOpen ? (
              <div className="subs__group-body" id="subs-local-body">
          <section className="subs__local-src">
            <div className="subs__card-head">
              <span className="subs__card-icon subs__card-icon--local" aria-hidden="true">
                <IconFolder size={18} />
              </span>
              <div className="subs__card-titles">
                <h2 className="subs__section-title">
                  本地脚本源
                  {localSources.length > 0 ? (
                    <span className="subs__count-pill">{localSources.length}</span>
                  ) : null}
                </h2>
                <p className="subs__card-desc">
                  导入本机 TVBox 爬虫脚本（Python / JavaScript）。导入后会出现在「点播 → 切换站点」的站点列表里，像订阅站点一样浏览、搜索与播放；切换订阅不会丢掉。
                </p>
              </div>
            </div>
            <div className="subs__local-actions">
              <Focusable
                id="subs-local-dir"
                group="local-src"
                className="btn btn--ghost subs__mini"
                disabled={localBusy}
                onActivate={() => void onPickLocalDir()}
                ariaLabel="导入脚本文件夹"
              >
                <IconFolder size={16} />
                {localBusy ? '导入中…' : '选择文件夹导入'}
              </Focusable>
              <Focusable
                id="subs-local-files"
                group="local-src"
                className="btn btn--ghost subs__mini"
                disabled={localBusy}
                onActivate={() => void onPickLocalFiles()}
                ariaLabel="导入单个或多个脚本文件"
              >
                <IconFolder size={16} />
                {localBusy ? '导入中…' : '选择脚本文件（可多选）'}
              </Focusable>
              <span className="subs__hint u-dim">支持 .py / .js / .mjs</span>
            </div>
            {localSources.length > 0 ? (
              <div className="subs__local-list">
                {localSources.map((s) => (
                  <div key={s.key} className="subs__local-item">
                    <span className={`subs__local-kind subs__local-kind--${s.kind}`}>
                      {s.kind === 'py' ? 'PY' : 'JS'}
                    </span>
                    <div className="subs__local-info">
                      <span className="subs__local-name u-ellipsis" title={s.name}>
                        {s.name}
                      </span>
                      <span className="subs__local-path u-dim u-ellipsis" title={s.path}>
                        {s.path}
                      </span>
                    </div>
                    <Focusable
                      id={`subs-local-remove-${s.key}`}
                      group="local-src"
                      className="subs__act subs__act--danger btn btn--sm"
                      onActivate={() => void onRemoveLocal(s.key, s.name)}
                      ariaLabel={`移除 ${s.name}`}
                    >
                      <IconTrash size={14} />
                      移除
                    </Focusable>
                  </div>
                ))}
              </div>
            ) : (
              <div className="subs__local-empty">
                <span className="subs__local-empty-dot" aria-hidden="true" />
                还没有导入本地脚本源
              </div>
            )}
          </section>
              </div>
            ) : null}
          </section>
        </div>

        <div className="subs__bottom-pad" />
      </div>

      {/* 重命名弹窗：替掉 window.prompt（原生弹框标题是 tauri.localhost，不跟主题） */}
      <Modal
        open={renameDlg !== null}
        title="重命名订阅"
        hint={renameDlg?.name || ''}
        size="sm"
        onClose={() => setRenameDlg(null)}
        actions={
          <>
            <button type="button" className="btn btn--ghost" onClick={() => setRenameDlg(null)}>
              取消
            </button>
            <button type="button" className="btn btn--primary" onClick={() => void submitRename()}>
              保存
            </button>
          </>
        }
      >
        <div className="modal__field">
          <label className="modal__label">订阅名称</label>
          <ModalInput
            value={renameValue}
            onChange={setRenameValue}
            placeholder="留空则取消命名"
            autoFocus
            onEnter={() => void submitRename()}
            ariaLabel="订阅名称"
          />
        </div>
      </Modal>

      {/* 直播源探测结果：逐条列出可达性、格式、频道数 */}
      <Modal
        open={probeResult !== null}
        title="直播源探测"
        hint={
          probeResult
            ? `${probeResult.alive}/${probeResult.total} 条可用 · ${(
                probeResult.elapsedMs / 1000
              ).toFixed(1)}s`
            : ''
        }
        size="lg"
        onClose={() => setProbeResult(null)}
        actions={
          <button type="button" className="btn btn--ghost" onClick={() => setProbeResult(null)}>
            关闭
          </button>
        }
      >
        {probeResult && probeResult.total === 0 ? (
          <div className="modal__desc">
            这个订阅的配置里没有自带直播源（`lives` 字段为空）。
            <br />
            想要直播的话，去「直播」页 → 顶部「直播源」按钮单独添加 m3u / txt。
          </div>
        ) : probeResult ? (
          <div className="subs__probe-list">
            {probeResult.items.map((it, i) => (
              <div
                key={`${it.name}-${i}`}
                className={[
                  'subs__probe-item',
                  it.status === 'ok' ? 'subs__probe-item--ok' : 'subs__probe-item--fail',
                ].join(' ')}
              >
                <div className="subs__probe-row">
                  <span
                    className={[
                      'subs__probe-dot',
                      it.status === 'ok' ? 'subs__probe-dot--ok' : 'subs__probe-dot--fail',
                    ].join(' ')}
                    aria-hidden="true"
                  />
                  <span className="subs__probe-name u-ellipsis" title={it.name}>
                    {it.name}
                  </span>
                  {it.status === 'ok' ? (
                    <>
                      <span className="subs__probe-tag subs__probe-tag--ok">
                        {it.channels} 台
                      </span>
                      <span className="subs__probe-meta u-dim">
                        {it.groups} 组 · {it.format} · {it.elapsedMs}ms
                      </span>
                    </>
                  ) : (
                    <span className="subs__probe-err u-ellipsis" title={it.error}>
                      {it.error || '失败'}
                    </span>
                  )}
                </div>
                <div className="subs__probe-url u-dim u-ellipsis" title={it.url}>
                  {it.url}
                </div>
              </div>
            ))}
          </div>
        ) : null}
      </Modal>
    </div>
  )
}

/** 从 URL 取域名用于展示兜底。 */
function domainOf(url: string): string {
  try {
    return new URL(url).host
  } catch {
    return url.replace(/^https?:\/\//, '').split('/')[0] || url
  }
}

function fmtTime(ms: number): string {
  const d = new Date(ms)
  const p = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`
}
