// PanPanel.tsx — 网盘账号面板（左侧边栏「网盘」独立页面的内容区）。
//
// ## 它解决什么
//
// 订阅里的「网盘站点」（木偶 / 快映 / 虎斑 / 多多…）能不能出线路、能不能播，
// 取决于这里每个网盘是否已登录：登录成功后凭据自动保存并写入 jar 期望的
// cookie 文件；没登录时对应线路会被源直接丢掉。
//
// ## 为什么不自己采集账号密码
//
// 各网盘 Cookie 是 HttpOnly，用户抄不出来；所以这里做成「一键登录」：
// 点一下弹官方登录页 → 用户扫码/输密码 → 后端从 WebView 抓 Cookie 落盘。
// 密码只填在官方页面里，本程序完全接触不到。
import { useCallback, useEffect, useState } from 'react'
import { Focusable } from '../components/Focusable'
import type { PushToast } from '../components/Toast'
import { panLogin, panLogout, panStatus, panSyncFiles } from '../lib/ipc'
import type { PanStatus } from '../lib/ipc'
import './Pan.css'

interface Props {
  toast: PushToast
}

/** 把「多久前」变成人话，避免界面出现一串毫秒。 */
function ago(ms: number): string {
  if (!ms) return ''
  const diff = Date.now() - ms
  if (diff < 60_000) return '刚刚'
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)} 分钟前`
  if (diff < 86_400_000) return `${Math.floor(diff / 3_600_000)} 小时前`
  return `${Math.floor(diff / 86_400_000)} 天前`
}

/** 每个网盘的品牌标识（徽标字符 + 色调类名）。 */
const BRAND: Record<string, { mark: string; tone: string; role: string }> = {
  baidu: { mark: '百', tone: 'baidu', role: '百度网盘' },
  quark: { mark: '夸', tone: 'quark', role: '夸克网盘' },
  uc: { mark: 'UC', tone: 'uc', role: 'UC 网盘 · PC' },
  uctv: { mark: 'TV', tone: 'uctv', role: 'UC 网盘 · TV 版' },
}

export function PanPanel({ toast }: Props) {
  const [list, setList] = useState<PanStatus[]>([])
  const [loading, setLoading] = useState(true)
  const [busyId, setBusyId] = useState('')
  const [syncing, setSyncing] = useState(false)

  const load = useCallback(async () => {
    try {
      setList(await panStatus())
    } catch (e) {
      toast(e instanceof Error ? e.message : String(e), 'error')
    } finally {
      setLoading(false)
    }
  }, [toast])

  useEffect(() => {
    void load()
  }, [load])

  const doLogin = async (p: PanStatus) => {
    if (busyId) return
    setBusyId(p.id)
    try {
      // 这个调用会一直挂着，直到用户登完或关窗（最长 5 分钟）
      toast(`请在弹出的窗口里登录${p.name}`, 'info')
      const st = await panLogin(p.id)
      if (st.loggedIn) {
        toast(`${p.name} 登录成功，凭据已保存`, 'ok')
      } else {
        toast(`${p.name} 未完成登录`, 'error')
      }
      await load()
    } catch (e) {
      toast(e instanceof Error ? e.message : String(e), 'error')
    } finally {
      setBusyId('')
    }
  }

  const doLogout = async (p: PanStatus) => {
    if (busyId) return
    setBusyId(p.id)
    try {
      await panLogout(p.id)
      toast(`已退出${p.name}`, 'info')
      await load()
    } catch (e) {
      toast(e instanceof Error ? e.message : String(e), 'error')
    } finally {
      setBusyId('')
    }
  }

  const doSync = async () => {
    if (syncing) return
    setSyncing(true)
    try {
      const n = await panSyncFiles()
      toast(
        n > 0 ? `已重新写入 ${n} 个网盘凭据文件` : '没有可同步的凭据',
        n > 0 ? 'ok' : 'error',
      )
    } catch (e) {
      toast(e instanceof Error ? e.message : String(e), 'error')
    } finally {
      setSyncing(false)
    }
  }

  const onCount = list.filter((p) => p.loggedIn).length
  const total = list.length

  if (loading) {
    return (
      <div className="panpage">
        <div className="pan-hero">
          <div className="pan-hero__main">
            <h2 className="pan-hero__title">网盘账号</h2>
            <p className="pan-hero__desc">正在读取账号状态…</p>
          </div>
        </div>
        <div className="pan-grid">
          {[0, 1, 2, 3].map((i) => (
            <div className="pan-card pan-card--skel" key={i}>
              <span className="pan-card__badge pan-card__badge--skel" />
              <span className="pan-card__skel-line" />
              <span className="pan-card__skel-line pan-card__skel-line--short" />
            </div>
          ))}
        </div>
      </div>
    )
  }

  return (
    <div className="panpage">
      {/* 顶部概览：标题 + 一句话说明 + 已登录计数 */}
      <header className="pan-hero">
        <div className="pan-hero__main">
          <h2 className="pan-hero__title">网盘账号</h2>
          <p className="pan-hero__desc">
            订阅里的网盘站点（木偶 · 快映 · 虎斑 · 多多…）要靠这里的登录凭据才能解析线路与播放。
            扫码或输密码都在各网盘官方页面里完成，密码不经过本程序。
          </p>
        </div>
        <div className="pan-hero__stat" aria-label={`已登录 ${onCount} / ${total}`}>
          <span className="pan-hero__stat-num">
            {onCount}
            <small>/{total}</small>
          </span>
          <span className="pan-hero__stat-label">已登录</span>
        </div>
      </header>

      {/* 四张账号卡：自适应铺满整行 */}
      <ul className="pan-grid">
        {list.map((p) => {
          const b = BRAND[p.id] ?? { mark: p.name.slice(0, 1), tone: 'uc', role: p.name }
          const busy = busyId === p.id
          return (
            <li
              key={p.id}
              className={[
                'pan-card',
                `pan-card--${b.tone}`,
                p.loggedIn ? 'is-on' : 'is-off',
                busy ? 'is-busy' : '',
              ]
                .filter(Boolean)
                .join(' ')}
            >
              <div className="pan-card__top">
                <span className="pan-card__badge" aria-hidden="true">
                  {b.mark}
                </span>
                <div className="pan-card__titles">
                  <div className="pan-card__name">
                    <span className="pan-card__name-text">{p.name}</span>
                    <span className={`pan-card__state ${p.loggedIn ? 'is-on' : 'is-off'}`}>
                      <i aria-hidden="true" />
                      {p.loggedIn ? '已登录' : '未登录'}
                    </span>
                  </div>
                  <div className="pan-card__role">{b.role}</div>
                </div>
              </div>

              <div className="pan-card__body">
                {p.loggedIn ? (
                  <div className="pan-card__facts">
                    <div className="pan-card__fact">
                      <span className="pan-card__fact-k">凭据</span>
                      <span className="pan-card__fact-v">{p.cookieLen} 项</span>
                    </div>
                    <div className="pan-card__fact">
                      <span className="pan-card__fact-k">登录于</span>
                      <span className="pan-card__fact-v">{ago(p.savedAtMs)}</span>
                    </div>
                  </div>
                ) : (
                  <p className="pan-card__hint">{p.hint}</p>
                )}
                {p.id === 'uctv' ? (
                  <p className="pan-card__tip">
                    播 UC 线路时优先用它：TV 版会话能拿到更完整的清晰度/转码流。
                  </p>
                ) : null}
              </div>

              <div className="pan-card__actions">
                {p.loggedIn ? (
                  <>
                    <Focusable
                      id={`pan-relogin-${p.id}`}
                      group={`pan-${p.id}`}
                      className="pan-btn pan-btn--soft"
                      onActivate={() => void doLogin(p)}
                      ariaLabel={`重新登录${p.name}`}
                    >
                      {busy ? '登录中…' : '重新登录'}
                    </Focusable>
                    <Focusable
                      id={`pan-logout-${p.id}`}
                      group={`pan-${p.id}`}
                      className="pan-btn pan-btn--ghost"
                      onActivate={() => void doLogout(p)}
                      ariaLabel={`退出${p.name}`}
                    >
                      退出登录
                    </Focusable>
                  </>
                ) : (
                  <Focusable
                    id={`pan-login-${p.id}`}
                    group={`pan-${p.id}`}
                    className="pan-btn pan-btn--primary"
                    onActivate={() => void doLogin(p)}
                    ariaLabel={`登录${p.name}`}
                  >
                    {busy ? '等待登录…' : '一键登录'}
                  </Focusable>
                )}
              </div>
            </li>
          )
        })}
      </ul>

      {/* 底部维护条 */}
      <footer className="pan-foot">
        <div className="pan-foot__text">
          <strong>凭据只保存在本机</strong>，不上传云端。系统清理临时目录后若网盘线路消失，点右侧按钮即可重新写回。
        </div>
        <Focusable
          id="pan-sync"
          group="pan-foot"
          className="pan-btn pan-btn--ghost"
          onActivate={() => void doSync()}
          ariaLabel="重新写入凭据文件"
        >
          {syncing ? '正在写入…' : '重新写入凭据文件'}
        </Focusable>
      </footer>
    </div>
  )
}
