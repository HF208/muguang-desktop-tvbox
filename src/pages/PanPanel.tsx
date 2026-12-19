// Settings 内的「网盘账号」面板。
//
// ## 为什么需要这个模块
//
// 网盘类站点（木偶/快映 `csp_PanWebShare`、玩偶 `csp_Wogg` 等）的
// 详情页会按网盘线路分流，而**没有登录凭据时那条线路直接消失** ——
// 用户看到的就是「源能搜到、点进去没线路/播不了」。
//
// 让用户自己去浏览器 F12 抄 `BDUSS` 不现实：
// - 它是 HttpOnly，Console 里读不到，只能在 Application→Cookies 里手抄；
// - 各网盘字段名完全不同，还得拼成一整条 `k=v; k=v` 串。
//
// 所以这里做成「一键登录」：点一下弹官方登录页 → 用户扫码/输密码 →
// 后端从 WebView 抓 Cookie 并落盘。全程不接触用户密码。
import { useCallback, useEffect, useState } from 'react'
import { Focusable } from '../components/Focusable'
import type { PushToast } from '../components/Toast'
import { panLogin, panLogout, panStatus, panSyncFiles } from '../lib/ipc'
import type { PanStatus } from '../lib/ipc'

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

export function PanPanel({ toast }: Props) {
  const [list, setList] = useState<PanStatus[]>([])
  const [loading, setLoading] = useState(true)
  const [busyId, setBusyId] = useState('')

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
    try {
      const n = await panSyncFiles()
      toast(n > 0 ? `已重新写入 ${n} 个网盘凭据文件` : '没有可同步的凭据', n > 0 ? 'ok' : 'error')
    } catch (e) {
      toast(e instanceof Error ? e.message : String(e), 'error')
    }
  }

  if (loading) {
    return <div className="panpanel__loading">正在读取网盘账号…</div>
  }

  return (
    <div className="panpanel">
      <header className="panpanel__head">
        <h3>网盘</h3>
        <p className="panpanel__desc">
          登录后自动保存凭据，网盘类站点的线路才会出现并可播放。
          密码只填在官方页面里，本程序不接触。
        </p>
      </header>

      <ul className="panpanel__list">
        {list.map((p) => (
          <li
            key={p.id}
            className={['panpanel__item', p.loggedIn ? 'is-on' : ''].filter(Boolean).join(' ')}
          >
            <div className="panpanel__meta">
              <div className="panpanel__name">
                {p.name}
                {p.loggedIn ? (
                  <span className="panpanel__badge">已登录</span>
                ) : (
                  <span className="panpanel__badge panpanel__badge--off">未登录</span>
                )}
              </div>
              <div className="panpanel__hint">
                {p.loggedIn
                  ? `${p.cookieLen} 项凭据 · ${ago(p.savedAtMs)}登录`
                  : p.hint}
              </div>
            </div>
            <div className="panpanel__actions">
              {p.loggedIn ? (
                <>
                  <Focusable
                    id={`pan-relogin-${p.id}`}
                    group={`pan-${p.id}`}
                    className="panpanel__btn"
                    onActivate={() => void doLogin(p)}
                    ariaLabel={`重新登录${p.name}`}
                  >
                    {busyId === p.id ? '登录中…' : '重新登录'}
                  </Focusable>
                  <Focusable
                    id={`pan-logout-${p.id}`}
                    group={`pan-${p.id}`}
                    className="panpanel__btn panpanel__btn--ghost"
                    onActivate={() => void doLogout(p)}
                    ariaLabel={`退出${p.name}`}
                  >
                    退出
                  </Focusable>
                </>
              ) : (
                <Focusable
                  id={`pan-login-${p.id}`}
                  group={`pan-${p.id}`}
                  className="panpanel__btn panpanel__btn--primary"
                  onActivate={() => void doLogin(p)}
                  ariaLabel={`登录${p.name}`}
                >
                  {busyId === p.id ? '等待登录…' : '一键登录'}
                </Focusable>
              )}
            </div>
          </li>
        ))}
      </ul>

      <footer className="panpanel__foot">
        <Focusable
          id="pan-sync"
          group="pan-foot"
          className="panpanel__btn panpanel__btn--ghost"
          onActivate={() => void doSync()}
          ariaLabel="重新写入凭据文件"
        >
          重新写入凭据文件
        </Focusable>
        <span className="panpanel__note">
          凭据只保存在本机，不上传。清除临时目录后点这里可恢复。
        </span>
      </footer>
    </div>
  )
}
