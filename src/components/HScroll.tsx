// HScroll.tsx — 单行横向滚动容器：箭头、鼠标滚轮/触控板、鼠标拖动都可用。
//
// 桌面 WebView 里 `overflow-x: auto` 虽然能滚，但滚动条通常被隐藏，
// 普通鼠标既不能横滑，竖直滚轮也只会滚页面。这里补上：
//   · 左右箭头（只在内容溢出时出现，到头置灰）；
//   · 滚轮在可滚动方向上转换成横向滚动，到头后仍交还页面纵向滚动；
//   · 鼠标/触控笔按住拖动（触摸屏走原生横滑）；
//   · 键盘/遥控器移动焦点时仍由全局 scrollIntoView 自动带入视野。
import {
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from 'react'
import { IconChevron } from './Icons'
import './HScroll.css'

interface HScrollProps {
  children: ReactNode
  className?: string
  trackClassName?: string
  /** 无障碍名称：轨道 role 与左右箭头 title 都会用到 */
  ariaLabel?: string
  /** 如 `group`：给轨道加语义角色；不传则只是普通滚动区域 */
  trackRole?: string
}

interface DragState {
  pointerId: number
  startX: number
  startLeft: number
  moved: boolean
}

export function HScroll({
  children,
  className,
  trackClassName,
  ariaLabel,
  trackRole,
}: HScrollProps) {
  const trackRef = useRef<HTMLDivElement | null>(null)
  const dragRef = useRef<DragState | null>(null)
  const suppressClickRef = useRef(false)
  const [canLeft, setCanLeft] = useState(false)
  const [canRight, setCanRight] = useState(false)

  const update = useCallback(() => {
    const el = trackRef.current
    if (!el) return
    const max = el.scrollWidth - el.clientWidth
    const overflow = max > 2
    const left = overflow && el.scrollLeft > 1
    const right = overflow && el.scrollLeft < max - 1
    setCanLeft((prev) => (prev === left ? prev : left))
    setCanRight((prev) => (prev === right ? prev : right))
  }, [])

  // 内容变化后下一帧再量（分类展开/收起、换站点都会改变子节点）
  useEffect(() => {
    const raf = requestAnimationFrame(update)
    return () => cancelAnimationFrame(raf)
  }, [children, update])

  // 容器尺寸变化（窗口缩放、字体档位切换）也要重新判断是否溢出
  useEffect(() => {
    const el = trackRef.current
    if (!el) return
    update()
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(update) : null
    ro?.observe(el)
    window.addEventListener('resize', update)
    return () => {
      ro?.disconnect()
      window.removeEventListener('resize', update)
    }
  }, [update])

  // 竖直滚轮在分类栏上转成横向滚动；已经在端点时放行，让页面继续上下滚。
  // 必须用原生非 passive 监听才能在转换成功时 preventDefault。
  useEffect(() => {
    const el = trackRef.current
    if (!el) return
    const onWheel = (e: WheelEvent) => {
      if (el.scrollWidth - el.clientWidth <= 2) return
      const raw =
        Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY
      if (!raw) return
      const unit =
        e.deltaMode === 1 ? 32 : e.deltaMode === 2 ? el.clientWidth : 1
      const before = el.scrollLeft
      const max = el.scrollWidth - el.clientWidth
      const next = Math.max(0, Math.min(max, before + raw * unit))
      if (next === before) return
      e.preventDefault()
      el.scrollLeft = next
      update()
    }
    el.addEventListener('wheel', onWheel, { passive: false })
    return () => el.removeEventListener('wheel', onWheel)
  }, [update])

  const nudge = (dir: -1 | 1) => {
    const el = trackRef.current
    if (!el) return
    const amount = Math.max(180, Math.round(el.clientWidth * 0.72))
    el.scrollBy({ left: dir * amount, behavior: 'smooth' })
  }

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    suppressClickRef.current = false
    // 触摸走浏览器原生横向平移，不做自定义拖动
    if (e.pointerType === 'touch' || e.button !== 0) return
    const el = trackRef.current
    if (!el || el.scrollWidth - el.clientWidth <= 2) return
    dragRef.current = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startLeft: el.scrollLeft,
      moved: false,
    }
  }

  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = dragRef.current
    const el = trackRef.current
    if (!d || !el || d.pointerId !== e.pointerId) return
    const dx = e.clientX - d.startX
    if (!d.moved && Math.abs(dx) < 6) return
    if (!d.moved) {
      d.moved = true
      el.classList.add('is-dragging')
      try {
        el.setPointerCapture(e.pointerId)
      } catch {
        /* 某些合成事件没有活动指针，忽略 */
      }
    }
    e.preventDefault()
    el.scrollLeft = d.startLeft - dx
  }

  const finishDrag = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = dragRef.current
    const el = trackRef.current
    if (!d || !el || d.pointerId !== e.pointerId) return
    dragRef.current = null
    el.classList.remove('is-dragging')
    try {
      if (el.hasPointerCapture(e.pointerId)) el.releasePointerCapture(e.pointerId)
    } catch {
      /* ignore */
    }
    if (d.moved) suppressClickRef.current = true
  }

  const hasOverflow = canLeft || canRight
  const trackClass = [
    'hscroll__track',
    trackClassName,
    dragRef.current?.moved ? 'is-dragging' : '',
  ]
    .filter(Boolean)
    .join(' ')

  return (
    <div
      className={['hscroll', className].filter(Boolean).join(' ')}
      onClickCapture={(e) => {
        if (!suppressClickRef.current) return
        suppressClickRef.current = false
        e.preventDefault()
        e.stopPropagation()
      }}
    >
      {hasOverflow ? (
        <button
          type="button"
          tabIndex={-1}
          className="hscroll__nav hscroll__nav--left"
          disabled={!canLeft}
          onClick={() => nudge(-1)}
          aria-label={ariaLabel ? `${ariaLabel}：向左滑动` : '向左滑动'}
          title={ariaLabel ? `${ariaLabel}：向左滑动` : '向左滑动'}
        >
          <IconChevron size={16} />
        </button>
      ) : null}
      <div
        ref={trackRef}
        className={trackClass}
        role={trackRole}
        aria-label={trackRole ? ariaLabel : undefined}
        onScroll={update}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={finishDrag}
        onPointerCancel={finishDrag}
        onPointerLeave={() => {
          // 未真正开始拖动就离开：清掉按下状态，避免悬空引用
          if (dragRef.current && !dragRef.current.moved) dragRef.current = null
        }}
        onDragStart={(e) => e.preventDefault()}
      >
        {children}
      </div>
      {hasOverflow ? (
        <button
          type="button"
          tabIndex={-1}
          className="hscroll__nav hscroll__nav--right"
          disabled={!canRight}
          onClick={() => nudge(1)}
          aria-label={ariaLabel ? `${ariaLabel}：向右滑动` : '向右滑动'}
          title={ariaLabel ? `${ariaLabel}：向右滑动` : '向右滑动'}
        >
          <IconChevron size={16} />
        </button>
      ) : null}
    </div>
  )
}
