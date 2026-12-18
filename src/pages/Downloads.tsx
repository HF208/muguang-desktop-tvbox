// Downloads.tsx — 下载管理：进行中的任务 + 已下载文件
//
// ## 为什么需要独立页面
//
// 下载入口原来只藏在详情页的集数角标里（悬停才出现），
// 下完之后用户根本不知道文件在哪儿、也看不到进度。
// 这个页面把「正在下」和「已下好」都摆出来。
import { useCallback, useEffect, useState } from 'react'
import { Focusable } from '../components/Focusable'
import { TopBar } from '../components/TopBar'
import type { PushToast } from '../components/Toast'
import {
  downloadCancel,
  downloadList,
  downloadOpenDir,
  downloadRemove,
  onDownloadDone,
  onDownloadProgress,
  type DownloadedFile,
} from '../lib/ipc'
import { errText } from '../lib/types'
import './Vod.css'

interface DownloadsProps {
  onBack: () => void
  toast: PushToast
  /** 在本地视频页打开 */
  onPlayLocal: (path: string) => void
}

/** 进行中的任务 */
interface Task {
  taskId: string
  name: string
  percent: number
  downloaded: number
  total: number
  stage: string
  segDone: number
  segTotal: number
}

function fmtSize(n: number): string {
  if (!n) return '—'
  const u = ['B', 'KB', 'MB', 'GB', 'TB']
  let i = 0
  let v = n
  while (v >= 1024 && i < u.length - 1) {
    v /= 1024
    i++
  }
  return `${v.toFixed(v >= 100 || i === 0 ? 0 : 1)} ${u[i]}`
}

function ago(ms: number): string {
  if (!ms) return ''
  const diff = Date.now() - ms
  const m = Math.floor(diff / 60000)
  if (m < 1) return '刚刚'
  if (m < 60) return `${m} 分钟前`
  const h = Math.floor(m / 60)
  if (h < 24) return `${h} 小时前`
  const d = Math.floor(h / 24)
  return `${d} 天前`
}

export function DownloadsPage({ onBack, toast, onPlayLocal }: DownloadsProps) {
  const [tasks, setTasks] = useState<Task[]>([])
  const [files, setFiles] = useState<DownloadedFile[]>([])
  const [scrolled, setScrolled] = useState(false)
  const [loading, setLoading] = useState(true)

  const refresh = useCallback(async () => {
    try {
      setFiles(await downloadList())
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setLoading(false)
    }
  }, [toast])

  useEffect(() => {
    void refresh()
  }, [refresh])

  // 订阅进度：任务出现在这里，完成后刷新列表
  useEffect(() => {
    const un1 = onDownloadProgress((e) => {
      setTasks((prev) => {
        const i = prev.findIndex((t) => t.taskId === e.taskId)
        const next: Task =
          i >= 0
            ? {
                ...prev[i],
                percent: e.percent,
                downloaded: e.downloaded,
                total: e.total,
                stage: e.stage,
                segDone: e.segmentDone,
                segTotal: e.segmentTotal,
              }
            : {
                taskId: e.taskId,
                name: '下载中…',
                percent: e.percent,
                downloaded: e.downloaded,
                total: e.total,
                stage: e.stage,
                segDone: e.segmentDone,
                segTotal: e.segmentTotal,
              }
        if (i >= 0) {
          const copy = [...prev]
          copy[i] = next
          return copy
        }
        return [...prev, next]
      })
    })
    const un2 = onDownloadDone((e) => {
      setTasks((prev) => prev.filter((t) => t.taskId !== e.taskId))
      if (e.ok) {
        toast('下载完成', 'ok')
        void refresh()
      } else {
        toast(`下载失败：${e.error ?? '未知原因'}`, 'error')
      }
    })
    return () => {
      un1()
      un2()
    }
  }, [toast, refresh])

  const remove = async (path: string, name: string) => {
    try {
      await downloadRemove(path)
      toast(`已删除「${name}」`, 'ok')
      void refresh()
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  return (
    <div className="vod">
      <TopBar title="下载" showBack onBack={onBack} scrolled={scrolled} />

      <div
        className="vod__scroll"
        onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 8)}
      >
        <div className="vod__source-bar">
          <span className="vod__source-label">本地文件</span>
          <span className="vod__source-name u-ellipsis">
            {files.length > 0 ? `${files.length} 个文件` : '还没有下载'}
          </span>
          <Focusable
            id="dl-open-dir"
            group="dl"
            className="vod__source-btn"
            onActivate={() => void downloadOpenDir().catch(() => toast('打开目录失败', 'error'))}
            ariaLabel="打开文件夹"
          >
            打开文件夹
          </Focusable>
          <Focusable
            id="dl-refresh"
            group="dl"
            className="vod__source-btn"
            onActivate={() => void refresh()}
            ariaLabel="刷新"
          >
            刷新
          </Focusable>
        </div>

        {/* 进行中的任务 */}
        {tasks.length > 0 ? (
          <section className="dl-tasks">
            <h2 className="dl-section-title">正在下载</h2>
            {tasks.map((t) => (
              <div className="dl-task" key={t.taskId}>
                <div className="dl-task__head">
                  <span className="dl-task__name u-ellipsis">{t.name}</span>
                  <span className="dl-task__pct">
                    {t.percent < 0 ? '…' : `${Math.round(t.percent)}%`}
                  </span>
                </div>
                <div className="dl-task__bar">
                  <span
                    className="dl-task__fill"
                    style={{ width: `${Math.max(0, Math.min(100, t.percent))}%` }}
                  />
                </div>
                <div className="dl-task__foot">
                  <span className="u-dim">
                    {t.segTotal > 0
                      ? `${t.segDone}/${t.segTotal} 分片 · ${fmtSize(t.downloaded)}`
                      : `${fmtSize(t.downloaded)}${t.total > 0 ? ` / ${fmtSize(t.total)}` : ''}`}
                  </span>
                  <button
                    type="button"
                    className="dl-task__cancel"
                    onClick={() => void downloadCancel(t.taskId)}
                  >
                    取消
                  </button>
                </div>
              </div>
            ))}
          </section>
        ) : null}

        {/* 已下载 */}
        <h2 className="dl-section-title" style={{ marginTop: 'var(--sp-4)' }}>
          已下载 {files.length > 0 ? `(${files.length})` : ''}
        </h2>

        {loading ? (
          <div className="state-block">
            <div className="state-block__desc">正在读取下载目录…</div>
          </div>
        ) : files.length === 0 ? (
          <div className="state-block">
            <div className="state-block__title">还没有下载任何片源</div>
            <div className="state-block__desc">
              在详情页把鼠标移到任意一集上，点右上角的 <b>↓</b> 即可下载到本地。
              文件会保存在程序目录下的 <b>downloads</b> 文件夹。
            </div>
            <div className="vod__empty-actions">
              <Focusable
                id="dl-empty-open"
                group="empty"
                className="btn btn--primary"
                onActivate={() =>
                  void downloadOpenDir().catch(() => toast('打开目录失败', 'error'))
                }
              >
                打开下载文件夹
              </Focusable>
            </div>
          </div>
        ) : (
          <div className="local-list">
            {files.map((f, idx) => (
              <div className="local-item" key={f.path}>
                <span className="local-item__icon">
                  {f.name.split('.').pop()?.toUpperCase().slice(0, 4) || 'FILE'}
                </span>
                <Focusable
                  id={`dl-file-${idx}`}
                  group="dl-list"
                  className="local-item__open"
                  onActivate={() => onPlayLocal(f.path)}
                  ariaLabel={`播放 ${f.name}`}
                  title={f.path}
                >
                  <span className="local-item__name u-ellipsis">{f.name}</span>
                </Focusable>
                <span className="local-item__size u-dim">{fmtSize(f.size)}</span>
                <span className="local-item__size u-dim">{ago(f.mtimeMs)}</span>
                <Focusable
                  id={`dl-del-${idx}`}
                  group="dl-list"
                  className="dl-del"
                  onActivate={() => void remove(f.path, f.name)}
                  ariaLabel={`删除 ${f.name}`}
                >
                  删除
                </Focusable>
              </div>
            ))}
          </div>
        )}

        <div className="vod__bottom-pad" />
      </div>
    </div>
  )
}
