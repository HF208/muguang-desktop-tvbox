// Local.tsx — 本地视频：导入文件/目录，列表展示，点击播放
//
// ## 支持的格式
//
// 两条播放通道能力不同：
// - **内置 <video>**：mp4 / webm / mov / m4v 等 WebView2 原生支持的容器
// - **mpv**：几乎全部（rmvb / avi / flv / wmv / ts / iso / mkv 里的 H.265…）
//
// 列表里会标出每个文件「推荐用哪个内核」，播放时自动选择。
// 用户在设置里强制指定内核时以设置为准。
import { useEffect, useState } from 'react'
import { Focusable } from '../components/Focusable'
import { TopBar } from '../components/TopBar'
import type { PushToast } from '../components/Toast'
import {
  localPlaylistAdd,
  localPlaylistClear,
  localPlaylistList,
  pickLocalDir,
  pickLocalFiles,
  type LocalMedia,
} from '../lib/ipc'
import { errText } from '../lib/types'
import './Vod.css'

interface LocalProps {
  onBack: () => void
  toast: PushToast
  /**
   * 开始播放。
   *
   * 必须把**整个列表和当前下标**一起交给播放页，否则播完这一个
   * 就无处可去 —— 用户反馈的「文件夹里多个视频，看完一个就没有了」
   * 正是这里只传了单个文件导致的。播放页拿到列表后会自动连播，
   * 也能在选集面板里点任意一个。
   */
  onPlay: (m: LocalMedia, list: LocalMedia[], index: number) => void
}

/** 字节数 → 可读大小 */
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

export function LocalPage({ onBack, toast, onPlay }: LocalProps) {
  const [items, setItems] = useState<LocalMedia[]>([])
  const [busy, setBusy] = useState(false)
  const [scrolled, setScrolled] = useState(false)

  // 进入页面先恢复上次保存的本地视频列表：播放页返回或重启应用后不再丢失
  useEffect(() => {
    let alive = true
    void (async () => {
      try {
        const saved = await localPlaylistList()
        if (alive) setItems(saved)
      } catch {
        /* 读取失败按空列表处理，不阻塞页面 */
      }
    })()
    return () => {
      alive = false
    }
  }, [])

  const run = async (
    fn: () => Promise<LocalMedia[]>,
    emptyHint: string,
  ) => {
    setBusy(true)
    try {
      const list = await fn()
      if (list.length === 0) {
        toast(emptyHint, 'info')
        return
      }
      // 追加而不是替换：用户常分几次导入；同时落盘保存，返回 / 重启后自动恢复
      const merged = await localPlaylistAdd(list.map((x) => x.path))
      setItems(merged)
      toast(`已导入 ${list.length} 个文件`, 'ok')
    } catch (e) {
      toast(errText(e), 'error')
    } finally {
      setBusy(false)
    }
  }

  const onClear = async () => {
    try {
      await localPlaylistClear()
      setItems([])
      toast('已清空本地视频列表', 'info')
    } catch (e) {
      toast(errText(e), 'error')
    }
  }

  return (
    <div className="vod">
      <TopBar title="本地视频" showBack onBack={onBack} scrolled={scrolled} />

      <div
        className="vod__scroll"
        onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 8)}
      >
        <div className="vod__source-bar">
          <span className="vod__source-label">本地</span>
          <span className="vod__source-name u-ellipsis">
            {items.length > 0 ? `${items.length} 个文件 · 已保存` : '还没有导入'}
          </span>
          <Focusable
            id="local-pick-files"
            group="local"
            className="vod__source-btn"
            disabled={busy}
            onActivate={() =>
              void run(pickLocalFiles, '没有选中可播放的媒体文件')
            }
            ariaLabel="选择文件"
          >
            选择文件
          </Focusable>
          <Focusable
            id="local-pick-dir"
            group="local"
            className="vod__source-btn"
            disabled={busy}
            onActivate={() => void run(pickLocalDir, '这个目录里没有媒体文件')}
            ariaLabel="选择文件夹"
          >
            选择文件夹
          </Focusable>
          {items.length > 0 ? (
            <Focusable
              id="local-clear"
              group="local"
              className="vod__source-btn"
              onActivate={() => void onClear()}
              ariaLabel="清空列表"
            >
              清空列表
            </Focusable>
          ) : null}
        </div>

        {items.length === 0 ? (
          <div className="state-block">
            <div className="state-block__title">导入本地视频</div>
            <div className="state-block__desc">
              支持 <b>mp4 / mkv / avi / rmvb / rm / flv / wmv / mov / ts / m2ts /
              mpg / 3gp / iso</b> 等几乎所有常见格式，以及 mp3 / flac / aac 等音频。
              <br />
              也可以直接拖拽文件到窗口。
            </div>
            <div className="vod__empty-actions">
              <Focusable
                id="local-empty-files"
                group="empty"
                className="btn btn--primary"
                disabled={busy}
                onActivate={() =>
                  void run(pickLocalFiles, '没有选中可播放的媒体文件')
                }
              >
                选择文件
              </Focusable>
              <Focusable
                id="local-empty-dir"
                group="empty"
                className="btn btn--ghost"
                disabled={busy}
                onActivate={() => void run(pickLocalDir, '这个目录里没有媒体文件')}
              >
                选择文件夹
              </Focusable>
            </div>
          </div>
        ) : (
          <div className="local-list">
            {items.map((m, idx) => (
              <Focusable
                key={m.path}
                id={`local-item-${idx}`}
                group="local-list"
                className="local-item"
                onActivate={() => onPlay(m, items, idx)}
                ariaLabel={m.name}
                title={m.path}
              >
                <span className="local-item__icon">{m.ext.toUpperCase()}</span>
                <span className="local-item__name u-ellipsis">{m.name}</span>
                <span className="local-item__size u-dim">{fmtSize(m.size)}</span>
                <span
                  className={[
                    'local-item__tag',
                    m.nativePlayable ? 'is-native' : 'is-mpv',
                  ].join(' ')}
                >
                  {m.nativePlayable ? '内置' : 'mpv'}
                </span>
              </Focusable>
            ))}
          </div>
        )}

        <div className="vod__bottom-pad" />
      </div>
    </div>
  )
}

// 播放地址不再在这里拼：
// 内置 <video> 与 mpv 需要的协议不同（asset: vs file:），
// 由 App.tsx 按当前内核调 localUrlForEngine() 生成。
