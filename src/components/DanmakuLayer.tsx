// DanmakuLayer.tsx — 弹幕覆盖层。
//
// ## 实现方式
//
// 不用 canvas，用绝对定位的 DOM 元素 + CSS 动画：
// - 弹幕量不大（一集几百到几千条），DOM 足够
// - CSS 动画由合成器线程跑，不占主线程，不会影响视频解码
// - 用 canvas 反而要自己写渲染循环，且弹幕文字无法被选中/无障碍读取
//
// ## 轨道分配
//
// 滚动弹幕按「轨道」分行，每条占用一条轨道直到离开屏幕。
// 轨道数按容器高度算（每条约 2.2rem 高）。
// 关键：**轨道分配必须按时间顺序**，否则后发的弹幕会插到先发的上面，
// 视觉上就是「弹幕互相重叠」。
import { useEffect, useMemo, useRef, useState } from 'react'
import type { DanmakuItem } from '../lib/ipc'
import './DanmakuLayer.css'

interface DanmakuLayerProps {
  /** 全部弹幕（已按时间排序） */
  items: DanmakuItem[]
  /** 当前播放位置（毫秒） */
  positionMs: number
  /** 是否暂停：暂停时弹幕也冻结 */
  paused: boolean
  /** 是否可见 */
  visible: boolean
  /** 字号缩放（0.7 ~ 2） */
  scale?: number
  /** 不透明度（0.2 ~ 1）：太亮的弹幕会盖住字幕 */
  opacity?: number
  /** 显示区域：只占画面上部的比例（0.25/0.5/1） */
  areaRatio?: number
  /** 滚动速度倍率（0.5 慢 ~ 2 快，1 为默认） */
  speed?: number
}

/** 一条正在飞的弹幕 */
interface Flying {
  key: string
  text: string
  color: string
  mode: number
  /** 轨道（滚动弹幕用） */
  lane: number
  /** 动画时长（秒） */
  duration: number
}

/** 弹幕在屏幕上存活的时间窗口（毫秒）。超出就不渲染了。 */
const WINDOW_MS = 12_000
/** 滚动弹幕从右到左的时长（秒） */
const SCROLL_SEC = 9

export function DanmakuLayer({
  items,
  positionMs,
  paused,
  visible,
  scale = 1,
  opacity = 0.92,
  areaRatio = 0.5,
  speed = 1,
}: DanmakuLayerProps) {
  /**
   * 轨道数按「显示区域」折算。
   *
   * 一条轨道约 2.2rem 高，8 条就是满屏（约 17.6rem+）。
   * 只显示上半屏时给 4~5 条，避免弹幕越过中线糊住字幕。
   */
  const lanes = Math.max(2, Math.round(8 * Math.min(1, Math.max(0.25, areaRatio))))
  /**
   * 单条弹幕横穿屏幕所需的秒数。
   *
   * 速度倍率越大 → 秒数越短 → 弹幕跑得越快。
   * 下限 0.25 防止除零/负数把动画时长算成 0（会瞬间消失）。
   */
  const scrollSec = SCROLL_SEC / Math.max(0.25, speed)

  const [flying, setFlying] = useState<Flying[]>([])
  const lastPosRef = useRef(0)
  const emittedRef = useRef<Set<string>>(new Set())
  const laneFreeRef = useRef<Map<number, number>>(new Map())

  // 时间窗口内该出现的弹幕
  const active = useMemo(() => {
    if (!visible || items.length === 0) return []
    const lo = positionMs - WINDOW_MS
    const hi = positionMs + 400
    return items.filter((d) => d.timeMs >= lo && d.timeMs <= hi)
  }, [items, positionMs, visible])

  useEffect(() => {
    if (!visible) {
      setFlying([])
      emittedRef.current.clear()
      return
    }
    // 用户大幅拖动进度条：清空重来，避免「拖动后弹幕一次性炸开」
    if (Math.abs(positionMs - lastPosRef.current) > 3000) {
      setFlying([])
      emittedRef.current.clear()
      laneFreeRef.current.clear()
    }
    lastPosRef.current = positionMs
    if (paused) return

    const next: Flying[] = []
    for (const d of active) {
      const key = `${d.timeMs}-${d.text}-${d.mode}`
      if (emittedRef.current.has(key)) continue
      // 只发射「刚刚到达」的，避免回放窗口内所有历史弹幕
      if (d.timeMs > positionMs + 250) continue
      if (d.timeMs < positionMs - 1500) {
        emittedRef.current.add(key)
        continue
      }
      emittedRef.current.add(key)

      let lane = 0
      if (d.mode === 1) {
        // 滚动弹幕：找一条「已经空出来」的轨道
        const now = positionMs
        for (let i = 0; i < lanes; i++) {
          const freeAt = laneFreeRef.current.get(i) ?? 0
          if (freeAt <= now) {
            lane = i
            laneFreeRef.current.set(i, now + scrollSec * 1000)
            break
          }
          lane = i
        }
      }
      next.push({
        key,
        text: d.text,
        color: `#${d.color.toString(16).padStart(6, '0')}`,
        mode: d.mode,
        lane,
        duration: scrollSec,
      })
    }
    if (next.length > 0) {
      setFlying((prev) => {
        // 上限：极端情况下（比如一次性涌入几百条）会卡顿
        const merged = [...prev, ...next]
        return merged.length > 120 ? merged.slice(-120) : merged
      })
    }
  }, [active, positionMs, paused, visible, scrollSec])

  // 定期清理已经飞完的（避免 DOM 无限增长）
  useEffect(() => {
    if (!visible) return
    const t = window.setInterval(() => {
      setFlying((prev) => (prev.length > 60 ? prev.slice(-60) : prev))
    }, 4000)
    return () => window.clearInterval(t)
  }, [visible])

  if (!visible) return null

  return (
    <div
      className="dml"
      aria-hidden="true"
      style={{
        ['--dml-scale' as string]: String(scale),
        ['--dml-opacity' as string]: String(opacity),
        // 只占画面上部：超出部分裁掉，弹幕不会越过中线糊住字幕
        height: `${Math.round(areaRatio * 100)}%`,
      }}
    >
      {flying.map((f) => {
        if (f.mode === 4 || f.mode === 5) {
          // 底部 / 顶部固定弹幕
          return (
            <div
              key={f.key}
              className={`dml__item dml__item--fixed dml__item--${f.mode === 4 ? 'bottom' : 'top'}`}
              style={{ color: f.color }}
            >
              {f.text}
            </div>
          )
        }
        return (
          <div
            key={f.key}
            className="dml__item dml__item--scroll"
            style={{
              color: f.color,
              top: `calc(${f.lane} * 2.2rem + 0.5rem)`,
              animationDuration: `${f.duration}s`,
            }}
          >
            {f.text}
          </div>
        )
      })}
    </div>
  )
}