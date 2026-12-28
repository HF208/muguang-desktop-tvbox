// Settings.tsx — 设置页：站点体检、播放器硬解、组播网卡、运行日志、诊断报告、关于。
import { useEffect, useMemo, useRef, useState } from 'react'
import { Focusable } from '../components/Focusable'
import {
  IconCopy,
  IconDownload,
  IconExternal,
  IconGroup,
  IconPulse,
  IconRefresh,
} from '../components/Icons'
import { TopBar } from '../components/TopBar'
import type { PushToast } from '../components/Toast'
import {
  getPlayerEngine,
  setPlayerEngine,
} from '../lib/playerEngine'
import type { PlayerEngine } from '../lib/playerEngine'
import {
  appInfo,
  checkUpdate,
  diagReport,
  listInterfaces,
  onRuntimeLog,
  openExternal,
  pingSite,
  playerHwMode,
  runtimeLogs,
  runtimeStats,
  setMulticastInterface,
  snapshot,
  weatherNow,
  weatherRelocate,
  weatherSearchCity,
  weatherSetCity,
} from '../lib/ipc'
import type { ReleaseMirror } from '../lib/ipc'
import { adfilterGet, adfilterSet, screenshotOpenDir } from '../lib/ipc'
import type { AppInfo, GpuInfo, LogLine, Site, Weather, WeatherCity } from '../lib/types'
import { errText } from '../lib/types'
import { emitApp } from '../lib/appEvents'
import { THEMES, getTheme, setTheme } from '../lib/theme'
import type { ThemeId } from '../lib/theme'
import { FONTS, SIZES, getFont, getSize, setFont, setSize } from '../lib/fontPrefs'
/** 应用图标：复用打包用的 256×256 图标，避免为关于页再画一套 */
import logoSrc from '../assets/logo.png'
import type { FontId, SizeId } from '../lib/fontPrefs'
import './Settings.css'

interface SettingsProps {
  onBack: () => void
  toast: PushToast
}

type Section =
  | 'sites'
  | 'player'
  | 'live'
  | 'appearance'
  | 'weather'
  | 'logs'
  | 'adfilter'
  | 'screenshot'
  | 'about'

const SECTIONS: { key: Section; label: string }[] = [
  { key: 'sites', label: '站点体检' },
  { key: 'player', label: '播放器' },
  { key: 'live', label: '直播网络' },
  // 「界面天气」原来混在一起，现拆成两个独立模块：
  // 外观（主题/字体/字号）和天气（标题栏城市）。
  { key: 'appearance', label: '界面外观' },
  { key: 'weather', label: '天气' },
  { key: 'logs', label: '运行日志' },
  { key: 'adfilter', label: '去广告' },
  { key: 'screenshot', label: '截屏' },
  { key: 'about', label: '关于' },
]

export function SettingsPage({ onBack, toast }: SettingsProps) {
  const [sec, setSec] = useState<Section>('sites')
  const [scrolled, setScrolled] = useState(false)

  return (
    <div className="settings">
      <TopBar title="设置" showBack onBack={onBack} scrolled={scrolled} />
      <div
        className="settings__body"
        onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 8)}
      >
        <aside className="settings__tabs">
          {SECTIONS.map((s) => (
            <Focusable
              key={s.key}
              id={`set-tab-${s.key}`}
              group="tabs"
              className={['settings__tab', sec === s.key ? 'settings__tab--active' : '']
                .filter(Boolean)
                .join(' ')}
              onActivate={() => setSec(s.key)}
              ariaLabel={s.label}
            >
              {s.label}
            </Focusable>
          ))}
        </aside>

        <section className="settings__panel">
          {sec === 'sites' ? <SitesPanel toast={toast} /> : null}
          {sec === 'player' ? <PlayerPanel toast={toast} /> : null}
          {sec === 'live' ? <LivePanel toast={toast} /> : null}
          {sec === 'appearance' ? <AppearancePanel toast={toast} /> : null}
          {sec === 'weather' ? <WeatherPanel toast={toast} /> : null}
          {sec === 'logs' ? <LogsPanel toast={toast} /> : null}
          {sec === 'adfilter' ? <AdFilterPanel toast={toast} /> : null}
          {sec === 'screenshot' ? <ScreenshotPanel toast={toast} /> : null}
          {sec === 'about' ? <AboutPanel toast={toast} /> : null}
        </section>
      </div>
    </div>
  )
}

/* ───────────────────── 站点体检 ───────────────────── */

function SitesPanel({ toast }: { toast: PushToast }) {
  const [sites, setSites] = useState<Site[]>([])
  const [busy, setBusy] = useState<string | null>(null)
  const [loading, setLoading] = useState(true)

  const load = async () => {
    setLoading(true)
    try {
      const s = await snapshot()
      setSites(s.sites)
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

  const ping = async (key: string) => {
    setBusy(key)
    try {
      const ms = await pingSite(key)
      toast(`探测成功（${ms}ms）`, 'ok')
      await load()
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setBusy(null)
    }
  }

  return (
    <>
      <PanelHead
        title="站点体检"
        desc="逐个探活源执行器。首次探测会拉起对应进程（JVM 冷启动约 300–800ms），之后复用。"
        action={
          <Focusable id="set-sites-reload" group="panel" className="btn btn--ghost" onActivate={() => void load()}>
            <IconRefresh size={16} />
            刷新列表
          </Focusable>
        }
      />
      {loading ? (
        <div className="settings__rows">
          {Array.from({ length: 4 }, (_, i) => (
            <div key={i} className="skeleton settings__row-skeleton" />
          ))}
        </div>
      ) : sites.length === 0 ? (
        <div className="state-block">
          <div className="state-block__title">没有站点</div>
          <div className="state-block__desc">先到「订阅」添加一个片源配置。</div>
        </div>
      ) : (
        <div className="settings__rows">
          {sites.map((s) => (
            <div key={s.key} className="settings__row">
              <span className={`settings__dot settings__dot--${s.health}`} />
              <span className="settings__row-name u-ellipsis">{s.name}</span>
              <span className="settings__row-kind u-dim">{s.kind.toUpperCase()}</span>
              <span className="settings__row-health u-muted">{healthText(s.health)}</span>
              <Focusable
                id={`set-ping-${s.key}`}
                group="panel"
                className="btn btn--ghost settings__mini"
                disabled={busy === s.key}
                onActivate={() => void ping(s.key)}
              >
                <IconPulse size={15} />
                {busy === s.key ? '探测中…' : '探测'}
              </Focusable>
            </div>
          ))}
        </div>
      )}
    </>
  )
}

/* ───────────────────── 播放器 ───────────────────── */

function PlayerPanel({ toast }: { toast: PushToast }) {
  const [gpu, setGpu] = useState<GpuInfo | null>(null)
  const [mode, setMode] = useState('auto-safe')
  /** 当前播放内核偏好（内置 / mpv） */
  const [engine, setEngine] = useState<PlayerEngine>(() => getPlayerEngine())

  /** 切换内核并落盘 */
  const pickEngine = (e: PlayerEngine) => {
    setEngine(e)
    setPlayerEngine(e)
    toast(e === 'builtin' ? '已切换到内置播放器' : '已切换到 mpv', 'info')
  }

  // 「拿不到直链时」的网页兜底开关已移除：拿不到直链一律如实报错，
  // 不再偷偷打开站内网页（那样上下集/选集/进度条全由对方页面决定）。

  useEffect(() => {
    void (async () => {
      try {
        const g = await playerHwMode()
        setGpu(g)
        setMode(g.recommended)
      } catch (e) {
        toast(errText(e), 'error')
      }
      try {
        } catch {
        /* 账号查询失败不影响其它设置 */
      }
    })()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  /** 切换硬解模式（下次播放生效）。 */
  const apply = async (m: string) => {
    try {
      const g = await playerHwMode(m)
      setGpu(g)
      setMode(m)
      toast(`已切换解码模式为 ${modeLabel(m)}（下次播放生效）`, 'ok')
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  return (
    <>
      <PanelHead
        title="播放器"
        desc="选择用哪套内核播放。默认使用内置内核（交互最顺，点击暂停、拖动进度、全屏都是网页原生行为）；遇到内置放不了的格式（H.265 / AV1 / 私有协议）会自动切换到 mpv。"
      />

      {/* ── 播放内核切换 ── */}
      <div className="settings__card">
        <div className="settings__card-title">播放内核</div>
        <div className="settings__engine">
          <button
            type="button"
            className={[
              'settings__engine-opt',
              engine === 'builtin' ? 'is-on' : '',
            ]
              .filter(Boolean)
              .join(' ')}
            onClick={() => pickEngine('builtin')}
          >
            <span className="settings__engine-name">内置播放器（默认）</span>
            <span className="settings__engine-desc">
              网页原生 &lt;video&gt; + hls.js。交互流畅，全屏/拖动/点画面暂停都正常。
              解码失败（如 H.265 缺系统 HEVC 扩展、私有协议）会自动切到 mpv。
            </span>
          </button>
          <button
            type="button"
            className={['settings__engine-opt', engine === 'mpv' ? 'is-on' : '']
              .filter(Boolean)
              .join(' ')}
            onClick={() => pickEngine('mpv')}
          >
            <span className="settings__engine-name">mpv</span>
            <span className="settings__engine-desc">
              独立窗口播放，自带解码器，H.265 / AV1 / 私有协议都能放。
              内置解码失败时会自动切到这里；也可手动设成默认内核。
              缺点：是另一个窗口，交互不如内置顺手。
            </span>
          </button>
        </div>
        <p className="settings__note u-dim" style={{ marginBottom: 0 }}>
          切换后下次打开播放页生效。默认内置，遇到放不了的格式会自动提示并回落到 mpv（保留当前进度）。
        </p>
      </div>

      {/* 「拿不到直链时」与「播放器核心」两张卡片已移除 */}

      <div className="settings__card">
        <div className="settings__card-title">显卡探测结果</div>
        {gpu ? (
          <dl className="settings__dl">
            <div>
              <dt>厂商</dt>
              <dd>{gpu.vendor}</dd>
            </div>
            <div>
              <dt>适配器</dt>
              <dd className="u-ellipsis">{gpu.adapter}</dd>
            </div>
            <div>
              <dt>D3D11 可用</dt>
              <dd>{gpu.d3d11 ? '是' : '否'}</dd>
            </div>
            <div>
              <dt>远程会话</dt>
              <dd>{gpu.remoteSession ? '是（已自动降级软解）' : '否'}</dd>
            </div>
            <div>
              <dt>建议模式</dt>
              <dd>{modeLabel(gpu.recommended)}</dd>
            </div>
          </dl>
        ) : (
          <div className="skeleton settings__line-skeleton" />
        )}
        {gpu?.note ? <p className="settings__note u-muted">{gpu.note}</p> : null}
      </div>

      <div className="settings__card">
        <div className="settings__card-title">硬件解码</div>
        <div className="settings__chips">
          {(gpu?.modes ?? ['auto-safe', 'd3d11va', 'dxva2', 'software']).map((m) => (
            <Focusable
              key={m}
              id={`set-hw-${m}`}
              group="hwmodes"
              className={['settings__chip', mode === m ? 'settings__chip--active' : '']
                .filter(Boolean)
                .join(' ')}
              onActivate={() => void apply(m)}
            >
              {modeLabel(m)}
            </Focusable>
          ))}
        </div>
        <p className="settings__note u-muted">
          「自动（安全）」在硬解失败时会自动回退到软解，是推荐设置。只有排查画面异常时才需要手动指定。
        </p>
      </div>

      <div className="settings__card">
        <div className="settings__card-title">缓冲与切台</div>
        <p className="settings__note u-muted">
          直播固定使用「不缓冲 + 32KB 探测」以换取最快切台；点播使用自适应缓冲。
          这两项在骨架版本为内置策略，暂不开放配置。
        </p>
      </div>
    </>
  )
}

/* ───────────────────── 直播网络 ───────────────────── */

function LivePanel({ toast }: { toast: PushToast }) {
  const [ifaces, setIfaces] = useState<string[]>([])
  const [chosen, setChosen] = useState<string>('')

  useEffect(() => {
    void (async () => {
      try {
        const list = await listInterfaces()
        setIfaces(list.map((x) => x.ip))
      } catch (e) {
        toast(errText(e), 'error')
      }
    })()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  const apply = async (ip: string | null) => {
    try {
      await setMulticastInterface(ip)
      setChosen(ip ?? '')
      toast(ip ? `已指定组播网卡 ${ip}` : '已恢复自动选择网卡', 'ok')
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  return (
    <>
      <PanelHead
        title="直播网络"
        desc="裸组播（udp:// / rtp://）需要显式指定接收网卡。多网卡机器（有线 + WiFi + 虚拟网卡）下不指定会导致「能连上但收不到数据」，且不报错。"
      />
      <div className="settings__card">
        <div className="settings__card-title">组播接收网卡</div>
        <div className="settings__chips">
          <Focusable
            id="set-iface-auto"
            group="ifaces"
            className={['settings__chip', chosen === '' ? 'settings__chip--active' : '']
              .filter(Boolean)
              .join(' ')}
            onActivate={() => void apply(null)}
          >
            自动选择
          </Focusable>
          {ifaces.map((ip) => (
            <Focusable
              key={ip}
              id={`set-iface-${ip}`}
              group="ifaces"
              className={['settings__chip', chosen === ip ? 'settings__chip--active' : '']
                .filter(Boolean)
                .join(' ')}
              onActivate={() => void apply(ip)}
            >
              {ip}
            </Focusable>
          ))}
        </div>
        {ifaces.length === 0 ? (
          <p className="settings__note u-muted">未检测到可用网卡地址。</p>
        ) : null}
      </div>

      <div className="settings__card">
        <div className="settings__card-title">组播中继</div>
        <p className="settings__note u-muted">
          组播地址会被转换成本地 <code>http://127.0.0.1:端口/s/token</code> 再交给播放器。
          这样做换来四个能力：显式绑定网卡、注入 Referer/Cookie、3 秒无数据熔断、原始地址不外泄。
          HTTP 服务只绑回环地址，因此不会触发 Windows 防火墙弹窗。
        </p>
      </div>
    </>
  )
}

/* ───────────────────── 日志 ───────────────────── */

function LogsPanel({ toast }: { toast: PushToast }) {
  const [logs, setLogs] = useState<LogLine[]>([])
  const [stats, setStats] = useState<string>('')
  const boxRef = useRef<HTMLDivElement | null>(null)
  const [autoScroll, setAutoScroll] = useState(true)

  useEffect(() => {
    void (async () => {
      try {
        setLogs(await runtimeLogs(200))
        setStats(JSON.stringify(await runtimeStats(), null, 2))
      } catch (e) {
        toast(errText(e), 'error')
      }
    })()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  useEffect(() => {
    const off = onRuntimeLog((line) => {
      setLogs((prev) => [...prev.slice(-299), line])
    })
    return off
  }, [])

  useEffect(() => {
    if (!autoScroll) return
    const el = boxRef.current
    if (el) el.scrollTop = el.scrollHeight
  }, [logs, autoScroll])

  const copy = async () => {
    const text = logs.map((l) => `[${l.level}][${l.scope}] ${l.message}`).join('\n')
    try {
      await navigator.clipboard.writeText(text)
      toast('日志已复制到剪贴板', 'ok')
    } catch {
      toast('复制失败，请手动选择文本', 'error')
    }
  }

  return (
    <>
      <PanelHead
        title="运行日志"
        desc="源执行器的 stderr 与主控日志都会汇总到这里。排查「源打不开」时先看这里。"
        action={
          <div className="settings__head-actions">
            <Focusable
              id="set-log-toggle"
              group="panel"
              className="btn btn--ghost settings__mini"
              onActivate={() => setAutoScroll((v) => !v)}
            >
              {autoScroll ? '停止跟随' : '跟随最新'}
            </Focusable>
            <Focusable
              id="set-log-copy"
              group="panel"
              className="btn btn--ghost settings__mini"
              onActivate={() => void copy()}
            >
              复制
            </Focusable>
          </div>
        }
      />
      <div className="settings__logs" ref={boxRef}>
        {logs.length === 0 ? (
          <div className="u-dim">暂无日志</div>
        ) : (
          logs.map((l, i) => (
            <div key={`${i}-${l.message.slice(0, 12)}`} className={`settings__log settings__log--${l.level}`}>
              <span className="settings__log-scope">[{l.scope}]</span>
              <span className="settings__log-msg">{l.message}</span>
            </div>
          ))
        )}
      </div>
      {stats ? (
        <details className="settings__details">
          <summary>运行时统计</summary>
          <pre className="settings__pre">{stats}</pre>
        </details>
      ) : null}
    </>
  )
}

/* ───────────────────── 关于 ───────────────────── */

/** 官方 QQ 群。 */
const QQ_GROUP = '1125288690'
function AboutPanel({ toast }: { toast: PushToast }) {
  const [info, setInfo] = useState<AppInfo | null>(null)
  const [report, setReport] = useState('')
  const [checking, setChecking] = useState(false)
  /**
   * 「检查更新」的结果浮层（GitHub Releases）。
   * null = 尚未检查/已收起。
   */
  const [update, setUpdate] = useState<{
    current: string
    latest: string
    hasUpdate: boolean
    mirrors: ReleaseMirror[]
    notes: string[]
  } | null>(null)

  useEffect(() => {
    void (async () => {
      try {
        setInfo(await appInfo())
      } catch (e) {
        toast(errText(e), 'error')
      }
    })()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  const genReport = async () => {
    try {
      const r = await diagReport()
      setReport(r)
      await navigator.clipboard.writeText(r).catch(() => undefined)
      toast('诊断报告已生成并尝试复制到剪贴板', 'ok')
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  /**
   * 检查更新（GitHub Releases）。
   *
   * 后端会查 GitHub 最新 Release 的 tag 并与当前版本比较，返回是否
   * 有新版本、最新版本号与链接（网络不可达时仍返回仓库/Releases 入口）。
   * 浮层已展开时再点一次 = 收起（避免用户以为点了没反应）。
   */
  const doCheck = async () => {
    if (update) {
      setUpdate(null)
      return
    }
    setChecking(true)
    try {
      const r = await checkUpdate()
      const list = r.mirrors?.length
        ? r.mirrors
        : [{ name: 'GitHub Releases', url: r.page, note: '' }]
      setUpdate({
        current: r.current,
        latest: r.latest ?? '',
        hasUpdate: !!r.hasUpdate,
        mirrors: list,
        notes: r.notes ?? [],
      })
      if (r.hasUpdate) {
        toast(`发现新版本 ${r.latest}（当前 v${r.current}）`, 'info')
      } else {
        toast(
          r.latest ? `已是最新版本 v${r.current}（GitHub 最新 ${r.latest}）` : `当前 v${r.current}，GitHub 未能连通，可打开发布页查看`,
          'ok',
        )
      }
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setChecking(false)
    }
  }

  const copyQQ = async () => {
    try {
      await navigator.clipboard.writeText(QQ_GROUP)
      toast(`已复制 QQ 群号 ${QQ_GROUP}`, 'ok')
    } catch {
      toast(`QQ 群号：${QQ_GROUP}`, 'info')
    }
  }

  return (
    <>
      {/* 页面标题只保留「关于」两个字；品牌名/副标题交给下面的 Hero，
          避免「关于」和「暮光」上下重复。 */}
      <PanelHead title="关于" desc="" />

      {/* ── Hero：版本 + 检查更新（关于页的第一眼重点） ── */}
      <section className="about__hero">
        <div className="about__brand">
          <img className="about__mark" src={logoSrc} alt="暮光" />
          <div className="about__brand-text">
            <h3 className="about__name">暮光</h3>
            <p className="about__ver">
              <span className="about__ver-tag">v{info?.version ?? '…'}</span>
              <span className="u-dim">桌面影音聚合中心：多语言源执行器 + 内置播放器</span>
            </p>
          </div>
        </div>
        <div className="about__hero-actions">
          <Focusable
            id="set-check-update"
            group="panel"
            className="btn btn--primary about__cta"
            disabled={checking}
            onActivate={() => void doCheck()}
          >
            <IconRefresh size={17} />
            {checking ? '正在查询…' : '检查更新'}
          </Focusable>
        </div>
      </section>

      {/*
        更新结果浮层（GitHub Releases）。
        点「检查更新」→ 后端查 GitHub 最新 Release → 这里显示版本对比与入口。
      */}
      {update ? (
        <section className="about__mirrors" role="dialog" aria-label="检查更新结果">
          <header className="about__mirrors-head">
            <div>
              <h4>{update.hasUpdate ? `发现新版本 ${update.latest}` : 'GitHub 更新检查'}</h4>
              <p className="u-dim">
                当前 v{update.current}
                {update.latest
                  ? update.hasUpdate
                    ? ` → 最新 ${update.latest}，点击下方入口前往下载`
                    : `，GitHub 最新发布 ${update.latest}，已是最新`
                  : '，未能查询到 GitHub 最新版本（网络不可达或被限流），可直接打开发布页查看'}
              </p>
            </div>
            <Focusable
              id="set-mirrors-close"
              group="panel"
              className="btn btn--ghost about__mirrors-close"
              onActivate={() => setUpdate(null)}
              ariaLabel="关闭"
              title="关闭"
            >
              ✕
            </Focusable>
          </header>
          {update.notes.length > 0 ? (
            <div className="about__notes" aria-label="本次更新内容">
              <div className="about__notes-title">本次更新内容（v{update.hasUpdate && update.latest ? update.latest.replace(/^v/i, '') : update.current}）</div>
              <ul className="about__notes-list">
                {update.notes.map((n, i) => (
                  <li key={i}>
                    {/* 序号自己渲染：源数据只放正文，编号随条目数变化，不会和正文里的「1.」打架 */}
                    <span className="about__notes-no">{i + 1}.</span>
                    <span>{n}</span>
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
          <div className="about__mirrors-list">
            {update.mirrors.map((m, i) => (
              <Focusable
                key={`${m.url}-${i}`}
                id={`set-mirror-${i}`}
                group="panel"
                className="about__mirror"
                onActivate={() => {
                  void openExternal(m.url).catch((e) => toast(errText(e), 'error'))
                }}
                ariaLabel={`打开${m.name}`}
                title={m.url}
              >
                <span className="about__mirror-name">
                  {m.name}
                  {i === 0 ? <span className="about__mirror-tag">{update.hasUpdate ? '有新版本' : '推荐'}</span> : null}
                </span>
                <span className="about__mirror-note u-dim">
                  {m.note || '浏览器打开后查看最新版本'}
                </span>
                <IconExternal size={15} />
              </Focusable>
            ))}
          </div>
        </section>
      ) : null}

      {/* ── 双列：软件合集 / QQ 群 ── */}
      <div className="about__grid">
        <section className="about__tile">
          <div className="about__tile-head">
            <span className="about__tile-icon">
              <IconDownload size={18} />
            </span>
            <div className="about__tile-title">
              <h4>GitHub 仓库</h4>
              <p className="u-dim">源码 / Releases / 更新日志</p>
            </div>
          </div>
          <p className="about__tile-desc">
            项目托管在 GitHub：HF208/muguang-desktop-tvbox。新版本发布在 Releases，点「检查更新」会自动比对最新版本号。
          </p>
          <div className="about__tile-foot">
            <Focusable
              id="set-release-page"
              group="panel"
              className="btn btn--ghost about__tile-btn"
              onActivate={() => void doCheck()}
            >
              <IconExternal size={15} />
              检查更新
            </Focusable>
            <Focusable
              id="set-github-repo"
              group="panel"
              className="btn btn--ghost about__tile-btn"
              onActivate={() => {
                void openExternal('https://github.com/HF208/muguang-desktop-tvbox').catch((e) =>
                  toast(errText(e), 'error'),
                )
              }}
            >
              <IconExternal size={15} />
              打开仓库
            </Focusable>
          </div>
        </section>

        <section className="about__tile">
          <div className="about__tile-head">
            <span className="about__tile-icon">
              <IconGroup size={18} />
            </span>
            <div className="about__tile-title">
              <h4>官方 QQ 群</h4>
              <p className="u-dim">反馈 / 通知 / 交流</p>
            </div>
          </div>
          <p className="about__tile-desc">
            问题反馈、新版本通知、订阅与源的经验交流都在这里。
          </p>
          <div className="about__tile-foot">
            <span className="about__qq" title="点击复制">
              {QQ_GROUP}
            </span>
            <Focusable
              id="set-copy-qq"
              group="panel"
              className="btn btn--ghost about__tile-btn"
              onActivate={() => void copyQQ()}
            >
              <IconCopy size={15} />
              复制
            </Focusable>
          </div>
        </section>
      </div>

      {/* ── 环境信息 ── */}
      <div className="settings__card">
        <div className="settings__card-title">环境信息</div>
        {info ? (
          <dl className="settings__dl">
            <div>
              <dt>版本</dt>
              <dd>{info.version}</dd>
            </div>
            <div>
              <dt>系统</dt>
              <dd>{info.os}</dd>
            </div>
            <div>
              <dt>架构</dt>
              <dd>{info.arch}</dd>
            </div>
            <div>
              <dt>WebView2</dt>
              <dd>{info.webview}</dd>
            </div>
            <div>
              <dt>显卡</dt>
              <dd>{info.gpuVendor}</dd>
            </div>
            <div>
              <dt>硬解</dt>
              <dd>{info.hwDecode.join('、') || '自动'}</dd>
            </div>
          </dl>
        ) : (
          <div className="skeleton settings__line-skeleton" />
        )}
      </div>

      <div className="settings__card">
        <div className="settings__card-title">诊断报告</div>
        <p className="settings__note u-muted">
          生成一份包含系统、显卡、源与运行时状态的文本报告，反馈问题时附上它最有帮助。
        </p>
        <div className="settings__actions">
          <Focusable
            id="set-diag"
            group="panel"
            className="btn btn--ghost"
            onActivate={() => void genReport()}
          >
            生成诊断报告
          </Focusable>
        </div>
        {report ? <pre className="settings__pre">{report}</pre> : null}
      </div>
    </>
  )
}

/* ───────────────────── 小组件 ───────────────────── */

function PanelHead({
  title,
  desc,
  action,
}: {
  title: string
  desc: string
  action?: React.ReactNode
}) {
  return (
    <div className="settings__head">
      <div>
        <h2 className="settings__panel-title">{title}</h2>
        {desc ? <p className="settings__panel-desc u-muted">{desc}</p> : null}
      </div>
      {action}
    </div>
  )
}

/* ───────────────────── 界面外观（主题 / 字体 / 字号）───────────────────── */

function AppearancePanel({ toast }: { toast: PushToast }) {
  /** 当前主题（切换后立即反映到选中态） */
  const [theme, setThemeState] = useState<ThemeId>(() => getTheme())
  /** 当前字体与字号 */
  const [fontId, setFontId] = useState<FontId>(() => getFont())
  const [sizeId, setSizeId] = useState<SizeId>(() => getSize())

  return (
    <>
      {/* ── 主题皮肤 ── */}
      <PanelHead
        title="主题皮肤"
        desc="切换后立即生效，选择会记住。播放页始终保持黑底，不受主题影响。"
      />

      <div className="settings__card">
        <div className="theme-grid">
          {THEMES.map((t) => {
            const on = theme === t.id
            return (
              <Focusable
                key={t.id}
                id={`theme-${t.id}`}
                group="themes"
                className={['theme-item', on ? 'is-on' : ''].filter(Boolean).join(' ')}
                onActivate={() => {
                  setTheme(t.id)
                  setThemeState(t.id)
                  toast(`已切换到「${t.name}」`, 'ok')
                }}
                ariaLabel={t.name}
              >
                <span className="theme-item__preview">
                  <span style={{ background: t.swatch[0] }} />
                  <span style={{ background: t.swatch[1] }} />
                  <span style={{ background: t.swatch[2] }} />
                </span>
                <span className="theme-item__name">
                  {t.name}
                  {on ? <span className="theme-item__check">✓</span> : null}
                </span>
                <span className="theme-item__desc u-dim">{t.desc}</span>
              </Focusable>
            )
          })}
        </div>
      </div>

      {/* ── 字体方案 ── */}
      <PanelHead
        title="字体与字号"
        desc="字体只用系统自带字体（不额外占空间）。字号会等比缩放整个界面，改完立刻生效。"
      />

      <div className="settings__card">
        <div className="settings__card-title">字体</div>
        <div className="font-grid">
          {FONTS.map((f) => {
            const on = fontId === f.id
            return (
              <Focusable
                key={f.id}
                id={`font-${f.id}`}
                group="fonts"
                className={['font-item', on ? 'is-on' : ''].filter(Boolean).join(' ')}
                onActivate={() => {
                  setFont(f.id)
                  setFontId(f.id)
                  toast(`字体已切换为「${f.name}」`, 'ok')
                }}
                ariaLabel={f.name}
              >
                <span className="font-item__name">
                  {f.name}
                  {on ? <span className="theme-item__check">✓</span> : null}
                </span>
                <span className="font-item__desc u-dim">{f.desc}</span>
              </Focusable>
            )
          })}
        </div>

        <div className="settings__card-title" style={{ marginTop: 'var(--sp-4)' }}>
          字号
        </div>
        <div className="size-row">
          {SIZES.map((s) => {
            const on = sizeId === s.id
            return (
              <Focusable
                key={s.id}
                id={`size-${s.id}`}
                group="sizes"
                className={['size-btn', on ? 'is-on' : ''].filter(Boolean).join(' ')}
                onActivate={() => {
                  setSize(s.id)
                  setSizeId(s.id)
                }}
                ariaLabel={s.name}
                title={s.desc}
              >
                {s.name}
              </Focusable>
            )
          })}
          <span className="size-hint u-dim">
            {SIZES.find((x) => x.id === sizeId)?.desc ?? ''}
          </span>
        </div>
      </div>
    </>
  )
}

/* ───────────────────── 标题栏天气 ───────────────────── */

function WeatherPanel({ toast }: { toast: PushToast }) {
  const [cur, setCur] = useState<Weather | null>(null)
  const [saving, setSaving] = useState(false)
  /** 手动指定城市的搜索关键词 */
  const [kw, setKw] = useState('')
  /** 搜索到的候选城市 */
  const [cands, setCands] = useState<WeatherCity[]>([])
  const [searching, setSearching] = useState(false)
  /** 当前是否处于「手动指定」模式（后端 source === 'manual' 即说明已生效） */
  const manual = cur?.source === 'manual'

  /**
   * 自动定位是否落在了国外（很可能是代理出口）。
   *
   * ## 为什么要提示
   *
   * 用户开了代理 / TUN 后，系统定位与 IP 定位会**同时**落到代理出口，
   * 实测从芜湖（31.35, 118.43）跳到德国 Falkenstein（50.48, 12.36，
   * Hetzner 机房）。用户看到「天气定位异常」但不知道原因。
   *
   * 判据用中国大致经纬度范围（东经 73~135、北纬 18~54）——
   * 落到范围外就提示「可能受代理影响，可手动指定城市」。
   * 这只是**提示**，不改变任何行为（境外用户也会看到，忽略即可）。
   */
  const foreignGuess = useMemo(() => {
    if (!cur || manual) return false
    const { lat, lon } = cur
    if (typeof lat !== 'number' || typeof lon !== 'number') return false
    const inChina = lon >= 73 && lon <= 135 && lat >= 18 && lat <= 54
    return !inChina
  }, [cur, manual])

  useEffect(() => {
    void weatherNow()
      .then(setCur)
      .catch(() => {})
  }, [])

  /** 搜索城市：输入「芜湖」→ 列出候选（含省份，方便区分同名城市） */
  const doSearch = async () => {
    const k = kw.trim()
    if (!k) {
      toast('请输入城市名', 'error')
      return
    }
    setSearching(true)
    try {
      const list = await weatherSearchCity(k)
      setCands(list)
      if (list.length === 0) toast(`没找到「${k}」，换个写法试试（如「芜湖」）`, 'error')
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setSearching(false)
    }
  }

  /** 选定某个城市：存 prefs + 立刻重取天气 */
  const pickCity = async (c: WeatherCity) => {
    setSaving(true)
    try {
      const w = await weatherSetCity(c)
      setCur(w)
      setCands([])
      setKw('')
      emitApp('weather:refresh')
      toast(`已设为「${c.name}」${w ? `　${w.text} ${w.temp}°` : ''}`, 'ok')
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setSaving(false)
    }
  }

  /** 恢复自动定位 */
  const clearCity = async () => {
    setSaving(true)
    try {
      const w = await weatherSetCity(null)
      setCur(w)
      emitApp('weather:refresh')
      toast(w ? `已恢复自动定位：「${w.city}」` : '已恢复自动定位', 'ok')
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setSaving(false)
    }
  }

  /**
   * 重新定位。
   *
   * 后端会清掉缓存并重新走「系统定位 → IP 兜底」，
   * 成功与否都通过返回值体现（拿不到时返回 null）。
   */
  const relocate = async () => {
    setSaving(true)
    try {
      const w = await weatherRelocate()
      setCur(w)
      // 通知标题栏立刻重新取天气：它自己只在挂载和 30 分钟间隔时拉取
      emitApp('weather:refresh')

      if (w) {
        const how =
          w.source === 'manual'
            ? '手动指定'
            : w.source === 'system'
              ? '系统定位'
              : w.source === 'ip'
                ? 'IP 定位'
                : '默认位置'
        toast(`已定位到「${w.city}」　${w.text} ${w.temp}°（${how}）`, 'ok')
      } else {
        toast('定位失败：请检查系统「设置 → 隐私 → 位置」是否已允许', 'error')
      }
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setSaving(false)
    }
  }

  return (
    <>
      <PanelHead
        title="天气"
        desc="优先自动定位（系统定位 → IP 兜底）。开了代理或定位不准时，可在下方手动指定城市。"
      />

      <div className="settings__card">
        <div className="settings__card-title">当前天气</div>
        {cur ? (
          <dl className="settings__dl">
            <dt>城市</dt>
            <dd>{cur.city}</dd>
            <dt>天气</dt>
            <dd>
              {cur.text}　{cur.temp}°
            </dd>
            <dt>今日温度</dt>
            <dd>
              {cur.low}° ~ {cur.high}°
            </dd>
            <dt>定位方式</dt>
            <dd>
              {cur.source === 'manual' ? (
                <b>手动指定（最可靠）</b>
              ) : cur.source === 'system' ? (
                <b>系统定位（精确）</b>
              ) : cur.source === 'ip' ? (
                <b>IP 定位（可能不准）</b>
              ) : (
                <b>默认位置（定位未成功）</b>
              )}
            </dd>
          </dl>
        ) : (
          <p className="settings__note u-muted">暂时取不到天气数据（网络不通或接口不可用）</p>
        )}
      </div>

      {/*
        ## 手动指定城市

        开代理 / VPN / TUN 之后**系统定位和 IP 定位会同时失真**：
        实测用户在芜湖（31.35, 118.43），两者双双返回德国 Falkenstein
        （50.48, 12.36，Hetzner 机房所在地）。这种网络环境下任何自动定位
        都不可靠，只能让用户自己指定。

        城市名 → 坐标用 open-meteo 的正向地理编码（免费、支持中文）。
      */}
      <div className="settings__card">
        <div className="settings__card-title">手动指定城市</div>
        <p className="settings__note u-muted" style={{ marginTop: 0 }}>
          开了代理 / VPN 时，系统定位和 IP 定位都会指到代理出口所在城市
          （常见是海外机房）。遇到这种情况在这里手动填城市，比自动定位可靠。
        </p>

        {foreignGuess ? (
          <p
            className="settings__note"
            style={{
              marginTop: '0.5rem',
              padding: '0.5rem 0.75rem',
              borderRadius: 'var(--r-sm)',
              background: 'var(--warn-soft, rgba(255,180,60,0.12))',
              color: 'var(--warn, #f0a020)',
            }}
          >
            ⚠ 当前定位落在国外（{cur?.city}），很可能是代理出口导致的。
            请在下方搜索并选定你所在的城市。
          </p>
        ) : null}

        <div className="adf-input-row" style={{ marginTop: '0.75rem' }}>
          <input
            className="input"
            value={kw}
            placeholder="输入城市名，如：芜湖"
            onChange={(e) => setKw(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void doSearch()
            }}
            aria-label="城市名"
          />
          <Focusable
            id="set-weather-search"
            group="weather-city"
            className="btn btn--primary"
            disabled={searching}
            onActivate={() => void doSearch()}
          >
            {searching ? '搜索中…' : '搜索'}
          </Focusable>
        </div>

        {cands.length > 0 ? (
          <div className="settings__chips" style={{ marginTop: '0.75rem' }}>
            {cands.map((c, i) => (
              <Focusable
                key={`${c.name}-${i}`}
                id={`set-weather-cand-${i}`}
                group="weather-cand"
                className="settings__chip"
                disabled={saving}
                onActivate={() => void pickCity(c)}
                ariaLabel={c.name}
              >
                {c.name}
              </Focusable>
            ))}
          </div>
        ) : null}

        {manual ? (
          <div className="settings__chips" style={{ marginTop: '0.75rem' }}>
            <Focusable
              id="set-weather-auto"
              group="weather-city"
              className="btn"
              disabled={saving}
              onActivate={() => void clearCity()}
            >
              恢复自动定位
            </Focusable>
          </div>
        ) : null}
      </div>

      <div className="settings__card">
        <div className="settings__card-title">精确定位</div>
        <p className="settings__note u-muted" style={{ marginTop: 0 }}>
          使用 Windows 系统定位（结合 WLAN 热点），精度可达街区级。
          系统定位不可用时自动回退到 IP 定位（精度只到城市，且取的是网络出口，
          开代理或在移动网络下常会指到别的城市）。
        </p>

        <div className="settings__chips" style={{ marginTop: '0.75rem' }}>
          <Focusable
            id="set-weather-relocate"
            group="weather-city"
            className="btn btn--primary"
            disabled={saving}
            onActivate={() => void relocate()}
          >
            {saving ? '定位中…' : '重新定位'}
          </Focusable>
        </div>

        {manual ? (
          <p className="settings__note u-muted" style={{ marginTop: '0.75rem' }}>
            当前已手动指定城市，自动定位不会生效。点「恢复自动定位」可切回。
          </p>
        ) : null}
      </div>
    </>
  )
}

/* ───────────────────── 去广告 ───────────────────── */

function AdFilterPanel({ toast }: { toast: PushToast }) {
  const [on, setOn] = useState(true)
  const [keywords, setKeywords] = useState<string[]>([])
  const [draft, setDraft] = useState('')
  const [loaded, setLoaded] = useState(false)

  useEffect(() => {
    void (async () => {
      try {
        const s = await adfilterGet()
        setOn(s.enabled)
        setKeywords(s.keywords)
      } catch {
        /* 读不到就用默认值 */
      } finally {
        setLoaded(true)
      }
    })()
  }, [])

  /** 保存（开关与关键词一起提交） */
  const save = async (nextOn: boolean, nextWords: string[]) => {
    try {
      await adfilterSet(nextOn, nextWords)
      setOn(nextOn)
      setKeywords(nextWords)
      toast('去广告设置已保存', 'ok')
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  const addWord = () => {
    const w = draft.trim()
    if (!w) return
    if (keywords.includes(w)) {
      toast('这个关键词已经在列表里了', 'error')
      return
    }
    void save(on, [...keywords, w])
    setDraft('')
  }

  return (
    <>
      <PanelHead
        title="去广告"
        desc="过滤订阅里塞进来的广告站、伪装成影片的广告条目。默认开启，可随时关掉。"
      />

      <div className="settings__card">
        <div className="settings__card-title">总开关</div>
        <div className="adf-row">
          <Focusable
            id="adf-toggle"
            group="adf"
            className={['adf-switch', on ? 'is-on' : ''].filter(Boolean).join(' ')}
            disabled={!loaded}
            onActivate={() => void save(!on, keywords)}
            ariaLabel={on ? '关闭去广告' : '开启去广告'}
          >
            <span className="adf-switch__knob" />
            <span className="adf-switch__label">{on ? '已开启' : '已关闭'}</span>
          </Focusable>
          <span className="adf-hint u-dim">
            关闭后所有条目原样显示（适合排查「某部片找不到」的情况）
          </span>
        </div>
      </div>

      <div className="settings__card">
        <div className="settings__card-title">内置规则（不可删除）</div>
        <p className="u-muted" style={{ fontSize: '0.85rem', marginBottom: 'var(--sp-3)' }}>
          只匹配明显是广告的词，避免误杀正常影片。内置：
          <b>广告 / 推广 / 加群 / 公告 / 官网 / 商务合作 / 关注公众号 / 扫码 / 下载app / 点击进入</b>
        </p>
        <div className="adf-tags">
          {['广告', '推广', '加群', '公告', '官网', '商务合作', '关注公众号', '扫码'].map((w) => (
            <span className="adf-tag adf-tag--builtin" key={w}>
              {w}
            </span>
          ))}
        </div>
      </div>

      <div className="settings__card">
        <div className="settings__card-title">自定义关键词</div>
        <p className="u-muted" style={{ fontSize: '0.85rem', marginBottom: 'var(--sp-3)' }}>
          遇到没被过滤掉的广告，把它的名字或备注里特有的词加进来。
        </p>

        <div className="adf-input-row">
          <input
            className="input"
            value={draft}
            placeholder="例如：某站推广、加微信"
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault()
                addWord()
              }
            }}
            aria-label="新增广告关键词"
          />
          <Focusable
            id="adf-add"
            group="adf"
            className="btn btn--primary"
            disabled={!draft.trim()}
            onActivate={addWord}
          >
            添加
          </Focusable>
        </div>

        {keywords.length === 0 ? (
          <p className="u-dim" style={{ fontSize: '0.85rem', marginTop: 'var(--sp-3)' }}>
            还没有自定义关键词
          </p>
        ) : (
          <div className="adf-tags" style={{ marginTop: 'var(--sp-3)' }}>
            {keywords.map((w) => (
              <span className="adf-tag" key={w}>
                {w}
                <Focusable
                  id={`adf-del-${w}`}
                  group="adf"
                  className="adf-tag__x"
                  onActivate={() => void save(on, keywords.filter((x) => x !== w))}
                  ariaLabel={`删除关键词 ${w}`}
                >
                  ✕
                </Focusable>
              </span>
            ))}
          </div>
        )}
      </div>

      <PanelHead title="说明" desc="" />
      <div className="settings__card">
        <ul className="adf-notes">
          <li>
            <b>广告站</b>：订阅解析时跳过（下次刷新订阅生效）
          </li>
          <li>
            <b>广告条目</b>：搜索/列表里即时过滤，点不到
          </li>
          <li>
            <b>贴片广告</b>（m3u8 里插播的前几秒视频）：暂不处理 —— 需要重写播放列表，
            有误切正片的风险
          </li>
        </ul>
      </div>
    </>
  )
}

/* ───────────────────── 截屏 ───────────────────── */

function ScreenshotPanel({ toast }: { toast: PushToast }) {
  /**
   * 截屏保存目录。
   *
   * 用系统图片目录下的「暮光截图」：用户截完图第一反应是去
   * 「图片」里找，放程序目录下反而不好找。
   * 存在 localStorage 是因为这只是个前端偏好，不涉及后端行为。
   */
  const KEY = 'mediahub.screenshotDir.v1'
  const [dir, setDir] = useState('')
  const [cleanOn, setCleanOn] = useState(true)
  const [saved, setSaved] = useState('')

  useEffect(() => {
    try {
      setDir(localStorage.getItem(KEY) ?? '')
      setSaved(localStorage.getItem('mediahub.screenshot.v1') ?? '')
    } catch {
      /* 忽略 */
    }
  }, [])

  return (
    <>
      <PanelHead
        title="截屏"
        desc="截取正在播放的画面（不含控制条），保存为 PNG 图片。"
      />

      <div className="settings__card">
        <div className="settings__card-title">保存位置</div>
        <p className="u-muted" style={{ fontSize: '0.85rem', marginBottom: 'var(--sp-3)' }}>
          截图保存在程序目录下的 <b>screenshots</b> 文件夹，文件名是时间戳。
        </p>
        <div className="adf-input-row">
          <Focusable
            id="ss-open-dir"
            group="ss"
            className="btn btn--primary"
            onActivate={() => {
              void screenshotOpenDir().catch(() => toast('打开目录失败', 'error'))
            }}
          >
            打开截图文件夹
          </Focusable>
        </div>
        {saved ? (
          <p className="u-dim" style={{ fontSize: '0.82rem', marginTop: 'var(--sp-2)' }}>
            上次保存：{saved}
          </p>
        ) : null}
      </div>

      <div className="settings__card">
        <div className="settings__card-title">怎么截图</div>
        <ol className="ss-steps">
          <li>
            播放时按 <kbd>S</kbd> —— 立即截取当前画面区，存成 PNG。
            <b>两套内核都支持</b>（内置视频和 mpv 原生画面都能截），
            且自动裁掉标题栏与控制条。
          </li>
          <li>
            想用 <b>QQ / 微信</b> 等外部工具截图时，先按 <kbd>H</kbd> 进入
            <b>纯净模式</b>：控制条和光标立即隐藏，鼠标怎么动都不会再冒出来。
          </li>
          <li>
            截完再按一次 <kbd>H</kbd> 退出纯净模式。
          </li>
        </ol>
        <p className="ss-note u-muted">
          普通窗口和全屏都生效。纯净模式下暂停也不会亮控制条，
          所以暂停后截图同样是干净画面。
        </p>
      </div>

      <div className="settings__card">
        <div className="settings__card-title">纯净模式</div>
        <div className="adf-row">
          <Focusable
            id="ss-clean-toggle"
            group="ss"
            className={['adf-switch', cleanOn ? 'is-on' : ''].filter(Boolean).join(' ')}
            onActivate={() => {
              const next = !cleanOn
              setCleanOn(next)
              try {
                localStorage.setItem('mediahub.screenshot.clean.v1', next ? '1' : '0')
              } catch {
                /* 忽略 */
              }
              toast(next ? '已启用纯净模式快捷键' : '已停用', 'info')
            }}
            ariaLabel={cleanOn ? '停用纯净模式' : '启用纯净模式'}
          >
            <span className="adf-switch__knob" />
            <span className="adf-switch__label">{cleanOn ? '已启用' : '已停用'}</span>
          </Focusable>
          <span className="adf-hint u-dim">
            停用后按 <kbd>H</kbd> 不再隐藏控制条
          </span>
        </div>
      </div>

      <div className="settings__card">
        <div className="settings__card-title">保存目录</div>
        <p className="u-muted" style={{ fontSize: '0.85rem', marginBottom: 'var(--sp-3)' }}>
          建议用系统「图片」目录下的「暮光截图」文件夹，截完直接在资源管理器里能找到。
        </p>
        <div className="adf-input-row">
          <input
            className="input"
            value={dir}
            placeholder="留空则使用「图片\暮光截图」"
            onChange={(e) => setDir(e.target.value)}
            aria-label="截屏保存目录"
          />
          <Focusable
            id="ss-save-dir"
            group="ss"
            className="btn btn--primary"
            onActivate={() => {
              try {
                localStorage.setItem(KEY, dir.trim())
                toast('保存目录已更新', 'ok')
              } catch {
                toast('保存失败', 'error')
              }
            }}
          >
            保存
          </Focusable>
        </div>
        {saved ? (
          <p className="u-dim" style={{ fontSize: '0.82rem', marginTop: 'var(--sp-2)' }}>
            上次保存：{saved}
          </p>
        ) : null}
      </div>

      <PanelHead title="快捷键" desc="" />
      <div className="settings__card">
        <dl className="settings__dl">
          <dt>H</dt>
          <dd>进入 / 退出纯净模式（截图用）</dd>
          <dt>F</dt>
          <dd>切换全屏</dd>
          <dt>A</dt>
          <dd>切换铺满 / 完整显示</dd>
          <dt>空格</dt>
          <dd>播放 / 暂停</dd>
        </dl>
      </div>
    </>
  )
}

function healthText(h: Site['health']): string {
  switch (h) {
    case 'ok':
      return '正常'
    case 'slow':
      return '较慢'
    case 'dead':
      return '异常'
    default:
      return '未探测'
  }
}

function modeLabel(m: string): string {
  switch (m) {
    case 'auto-safe':
      return '自动（安全）'
    case 'd3d11va':
      return 'D3D11VA'
    case 'dxva2':
      return 'DXVA2'
    case 'software':
      return '纯软解'
    default:
      return m
  }
}
