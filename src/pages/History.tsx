// History.tsx — 观看历史：按最近观看时间倒序列出，支持继续播放 / 删除 / 清空。
//
// 数据来自后端 `history_recent`（播放页每几秒上报一次进度），
// 所以这里显示的是**真实进度**：看到第几集、看了多少百分比。
import { useCallback, useEffect, useState } from 'react'
import { Focusable } from '../components/Focusable'
import { Poster } from '../components/Poster'
import { TopBar } from '../components/TopBar'
import type { PushToast } from '../components/Toast'
import { historyClear, historyRecent, historyRemove, type HistoryEntry } from '../lib/ipc'
import { errText } from '../lib/types'
import './Vod.css'

interface HistoryProps {
  onBack: () => void
  toast: PushToast
  /** 继续观看：进播放页（带上下文才能继续记录进度） */
  onResume: (e: HistoryEntry) => void
  /** 点标题进详情页 */
  onOpenDetail: (siteKey: string, id: string, name: string, pic?: string) => void
}

/** 毫秒 → 「12:34」/「1:02:03」 */
function fmt(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '00:00'
  const total = Math.floor(ms / 1000)
  const h = Math.floor(total / 3600)
  const m = Math.floor((total % 3600) / 60)
  const s = total % 60
  const p = (n: number) => String(n).padStart(2, '0')
  return h > 0 ? `${h}:${p(m)}:${p(s)}` : `${p(m)}:${p(s)}`
}

/** 相对时间：刚刚 / 5 分钟前 / 3 小时前 / 2 天前 */
function ago(ms: number): string {
  if (!ms) return ''
  const d = Date.now() - ms
  if (d < 60_000) return '刚刚'
  if (d < 3_600_000) return `${Math.floor(d / 60_000)} 分钟前`
  if (d < 86_400_000) return `${Math.floor(d / 3_600_000)} 小时前`
  return `${Math.floor(d / 86_400_000)} 天前`
}

export function HistoryPage({ onBack, toast, onResume, onOpenDetail }: HistoryProps) {
  const [items, setItems] = useState<HistoryEntry[]>([])
  const [loading, setLoading] = useState(true)
  const [scrolled, setScrolled] = useState(false)

  const reload = useCallback(async () => {
    try {
      const list = await historyRecent(200)
      setItems(list)
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setLoading(false)
    }
  }, [toast])

  useEffect(() => {
    void reload()
  }, [reload])

  return (
    <div className="vod">
      <TopBar title="历史" showBack onBack={onBack} scrolled={scrolled} />

      <div
        className="vod__scroll"
        onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 8)}
      >
        <div className="vod__source-bar">
          <span className="vod__source-label">历史</span>
          <span className="vod__source-name u-ellipsis">共 {items.length} 条</span>
          {items.length > 0 ? (
            <Focusable
              id="history-clear"
              group="vod-source"
              className="vod__source-btn"
              onActivate={() => {
                void (async () => {
                  try {
                    const n = await historyClear()
                    toast(`已清空 ${n} 条历史`, 'info')
                    await reload()
                  } catch (e) {
                    toast(errText(e), 'error')
                  }
                })()
              }}
              ariaLabel="清空历史"
            >
              清空
            </Focusable>
          ) : null}
        </div>

        {loading ? (
          <div className="history-grid">
            {Array.from({ length: 6 }, (_, i) => (
              <div key={i} className="skeleton history-cell-skeleton" />
            ))}
          </div>
        ) : items.length === 0 ? (
          <div className="state-block">
            <div className="state-block__title">还没有观看记录</div>
            <div className="state-block__desc">
              播放过的影片会自动出现在这里，并记住看到第几集、看了多少。
            </div>
          </div>
        ) : (
          <div className="history-grid">
            {items.map((e, idx) => {
              const pct =
                e.durationMs > 0
                  ? Math.min(100, Math.round((e.positionMs / e.durationMs) * 100))
                  : 0
              return (
                <div className="history-cell" key={`${e.siteKey}-${e.vodId}`}>
                  <button
                    type="button"
                    className="history-cell__poster"
                    onClick={() =>
                      onOpenDetail(e.siteKey, e.vodId, e.vodName, e.pic)
                    }
                    aria-label={`打开 ${e.vodName} 详情`}
                  >
                    <Poster src={e.pic} name={e.vodName} ratio="2 / 3" />
                    {/* 进度条：一眼看出看了多少 */}
                    {pct > 0 ? (
                      <span className="history-cell__bar">
                        <span className="history-cell__bar-fill" style={{ width: `${pct}%` }} />
                      </span>
                    ) : null}
                  </button>
                  <div className="history-cell__meta">
                    <div className="history-cell__name u-ellipsis" title={e.vodName}>
                      {e.vodName}
                    </div>
                    <div className="history-cell__sub u-muted u-ellipsis">
                      {e.finished ? '已看完' : e.episodeName}
                      {e.durationMs > 0
                        ? ` · ${fmt(e.positionMs)} / ${fmt(e.durationMs)}`
                        : ''}
                    </div>
                    <div className="history-cell__time u-dim">{ago(e.updatedAtMs)}</div>
                  </div>
                  <div className="history-cell__actions">
                    <Focusable
                      id={`history-resume-${idx}`}
                      group="history"
                      className="btn btn--primary history-cell__btn"
                      onActivate={() => onResume(e)}
                      ariaLabel={`继续播放 ${e.vodName}`}
                    >
                      {e.finished ? '重看' : '继续看'}
                    </Focusable>
                    <Focusable
                      id={`history-remove-${idx}`}
                      group="history"
                      className="btn btn--ghost history-cell__btn"
                      onActivate={() => {
                        void (async () => {
                          try {
                            await historyRemove(e.siteKey, e.vodId)
                            setItems((prev) =>
                              prev.filter(
                                (x) => !(x.siteKey === e.siteKey && x.vodId === e.vodId),
                              ),
                            )
                          } catch (err) {
                            toast(errText(err), 'error')
                          }
                        })()
                      }}
                      ariaLabel={`删除 ${e.vodName} 的记录`}
                    >
                      删除
                    </Focusable>
                  </div>
                </div>
              )
            })}
          </div>
        )}

        <div className="vod__bottom-pad" />
      </div>
    </div>
  )
}
