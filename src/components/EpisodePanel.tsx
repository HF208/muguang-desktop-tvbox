// EpisodePanel.tsx — 播放页的选集面板。
//
// ## 为什么要单独一个面板
//
// 详情页的选集是「按线路分组 + 全部平铺」，适合浏览；但播放中用户
// 想要的只是「跳到第 N 集」，需要的是**当前线路内的紧凑网格**，
// 并且要一眼看到「正在播哪一集」。
//
// ## 交互
//
// - 面板从右侧滑出，覆盖画面但不卸载播放器（mpv 是原生窗口，
//   卸载/重挂代价很高，必须保持挂载）
// - 当前集高亮，点其他集直接切换
// - 支持键盘：ESC 关闭，方向键移动焦点（走全局空间导航）
import { useEffect, useMemo, useRef, useState } from 'react'
import { Focusable } from './Focusable'
import './EpisodePanel.css'

export interface EpisodeRef {
  name: string
  url: string
}

interface EpisodePanelProps {
  open: boolean
  /** 当前线路的全部剧集 */
  episodes: EpisodeRef[]
  /** 正在播放的集名 */
  current?: string
  onPick: (index: number) => void
  onClose: () => void
  /** 悬停隐藏：鼠标进入浮层时取消关闭计时 */
  onMouseEnter?: () => void
  /** 悬停隐藏：鼠标完全离开浮层时启动关闭计时 */
  onMouseLeave?: () => void
}

/**
 * 集名的**显示用**精简版（2026-12-23 修「选集内容挤在一块」）。
 *
 * 网盘源的集名是文件名原样：`[【Y】ún]01~4K.mp4[1.01GB]`，
 * 直接塞进网格会占三四行、逐字换行，整个面板糊成一团。
 * 这里去掉首尾方括号前缀（源名/文件大小）与扩展名，只留主体
 * （如 `01~4K`），完整名字仍放在 title / aria-label 里。
 */
function epLabel(name: string): string {
  let s = (name || '').trim()
  // 去掉开头的 [前缀]
  s = s.replace(/^\[[^\]]*\]\s*/, '')
  // 去掉结尾的 [大小]，可能有多段
  s = s.replace(/(\s*\[[^\]]*\])+\s*$/, '')
  // 去掉常见媒体扩展名
  s = s.replace(/\.(mp4|mkv|avi|mov|flv|ts|m2ts|webm|wmv|rmvb)$/i, '')
  s = s.trim()
  return s || (name || '').trim()
}

export function EpisodePanel({
  open,
  episodes,
  current,
  onPick,
  onClose,
  onMouseEnter,
  onMouseLeave,
}: EpisodePanelProps) {
  const [filter, setFilter] = useState('')
  const listRef = useRef<HTMLDivElement | null>(null)

  // ESC 关闭。用捕获阶段，避免被全局空间导航先吃掉。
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

  // 打开时把当前集滚到可视区：几百集时如果不定位，用户每次都要自己找
  useEffect(() => {
    if (!open) return
    const t = window.setTimeout(() => {
      const el = listRef.current?.querySelector('.epp__item--on')
      el?.scrollIntoView({ block: 'center', behavior: 'auto' })
    }, 60)
    return () => window.clearTimeout(t)
  }, [open, current])

  const shown = useMemo(() => {
    const kw = filter.trim().toLowerCase()
    const idx = episodes.map((e, i) => ({ ...e, index: i }))
    if (!kw) return idx
    return idx.filter((e) => e.name.toLowerCase().includes(kw))
  }, [episodes, filter])

  if (!open) return null

  return (
    // 外层只负责「占据控制条上方的一条带 + 点空白处收起」，
    // 视觉全部交给内层的胶囊盒子，与功能面板保持同一套语言。
    <div
      className="epp"
      onMouseEnter={onMouseEnter}
      onMouseLeave={onMouseLeave}
      onMouseDown={(e) => {
        // 点胶囊外面的空白才关闭；点盒子里不关
        if (e.target === e.currentTarget) onClose()
      }}
    >
      <aside className="epp__box" role="dialog" aria-modal="false" aria-label="选集">
        <header className="epp__head">
          <span className="epp__title">选集</span>
          <span className="epp__count u-dim">{episodes.length} 集</span>
          <button type="button" className="epp__close" onClick={onClose} aria-label="关闭选集">
            ✕
          </button>
        </header>

        {/* 集数多时（实测有 330 集的源），搜索比滚动快得多 */}
        {episodes.length > 30 ? (
          <input
            className="epp__filter"
            type="text"
            placeholder="搜索集数…"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            onKeyDown={(e) => e.stopPropagation()}
          />
        ) : null}

        <div className="epp__list" ref={listRef}>
          {shown.length === 0 ? (
            <div className="epp__empty u-dim">没有匹配的集数</div>
          ) : (
            shown.map((ep) => {
              const on = ep.name === current
              return (
                <Focusable
                  key={`${ep.url}-${ep.index}`}
                  id={`epp-${ep.index}`}
                  group="episode-panel"
                  className={['epp__item', on ? 'epp__item--on' : ''].filter(Boolean).join(' ')}
                  onActivate={() => onPick(ep.index)}
                  ariaLabel={ep.name}
                  title={ep.name}
                >
                  {epLabel(ep.name)}
                </Focusable>
              )
            })
          )}
        </div>
      </aside>
    </div>
  )
}