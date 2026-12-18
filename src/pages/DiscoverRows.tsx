// DiscoverRows.tsx — 首页下方的豆瓣分类海报区。
//
// ## 尺寸适配的做法
//
// 用 **flex + 百分比基准宽度**（`flex-basis: calc((100% - gap*(n-1)) / n)`），
// 而不是 `grid-template-columns: repeat(n, 1fr)`。
//
// 原因：各分类条目数不一样（电影榜 10 条、综合热门 20 条），
// grid 的 `1fr` 是按**本行实际条目数**分配的，于是「10 条」那行每张
// 都被拉得比「20 条」那行宽 —— 各分类海报大小不一致。
// flex 的百分比基准宽度与条目数无关，所有行的单张尺寸完全一致。
//
// 列数随窗口宽度变化：宽屏 6 列 → 中屏 5 列 → 窄屏 4 列，
// 配合 `min-width` 保证海报不会小到看不清。
import { useEffect, useState } from 'react'
import { Focusable } from '../components/Focusable'
import { fetchImage } from '../lib/ipc'
import type { DiscoverItem, DiscoverSection } from '../lib/types'
import './DiscoverRows.css'

/** pic URL → data URL。跨组件实例共享，避免重复下载。 */
const imgCache = new Map<string, string>()
const pending = new Map<string, Promise<string | null>>()

function loadPoster(item: DiscoverItem): Promise<string | null> {
  if (!item.pic) return Promise.resolve(null)
  const hit = imgCache.get(item.pic)
  if (hit) return Promise.resolve(hit)
  const inflight = pending.get(item.pic)
  if (inflight) return inflight

  const referer = item.picHeaders?.find(([k]) => k.toLowerCase() === 'referer')?.[1]
  const task = fetchImage(item.pic, referer)
    .then((data) => {
      if (data) imgCache.set(item.pic, data)
      return data || null
    })
    .catch(() => null)
    .finally(() => pending.delete(item.pic))
  pending.set(item.pic, task)
  return task
}

/** 一张竖版封面卡 */
function CoverCard({
  item,
  index,
  group,
  onOpen,
}: {
  item: DiscoverItem
  index: number
  group: string
  onOpen: () => void
}) {
  const [src, setSrc] = useState<string | null>(() => imgCache.get(item.pic) ?? null)

  useEffect(() => {
    let alive = true
    if (!src) {
      void loadPoster(item).then((u) => {
        if (alive) setSrc(u)
      })
    }
    return () => {
      alive = false
    }
  }, [item, src])

  // 「评分：8.7」→ 8.7。0 分（新片未开分）不显示。
  const score = /评分[:：]\s*([\d.]+)/.exec(item.remarks)?.[1] ?? ''
  const showScore = score !== '' && Number(score) > 0

  return (
    <Focusable
      id={`drow-${group}-${index}`}
      group={`drow-${group}`}
      className="drow__card"
      onActivate={onOpen}
      ariaLabel={item.name}
    >
      <div className="drow__poster">
        {src ? (
          <img src={src} alt="" className="drow__img" draggable={false} />
        ) : (
          <div className="drow__ph" aria-hidden="true">
            {item.name.slice(0, 1)}
          </div>
        )}
        {/* 年份：左上角红标；评分：左下角金字，两者上下错开不打架 */}
        {item.year ? <span className="drow__year">{item.year}</span> : null}
        {showScore ? <span className="drow__score">{score}</span> : null}
      </div>
      <span className="drow__name" title={item.name}>
        {item.name}
      </span>
    </Focusable>
  )
}

/** 一个分类的一行海报 */
function Row({
  section,
  onOpen,
}: {
  section: DiscoverSection
  onOpen: (item: DiscoverItem) => void
}) {
  return (
    <section className="drow__section">
      <div className="drow__head">
        <h2 className="drow__title">{section.title}</h2>
        {/* 条数不再显示：它是实现细节（这一批拉回来几条），
            对用户没有意义，还会和右侧「接下来」列表的角标视觉打架 */}
        <span className="drow__rule" aria-hidden="true" />
      </div>
      <div className="drow__track">
        {section.items.map((it, i) => (
          <CoverCard
            key={it.id}
            item={it}
            index={i}
            group={section.id}
            onOpen={() => onOpen(it)}
          />
        ))}
      </div>
    </section>
  )
}

export function DiscoverRows({
  sections,
  onOpen,
}: {
  sections: DiscoverSection[]
  onOpen: (item: DiscoverItem) => void
}) {
  if (sections.length === 0) return null
  return (
    <div className="drow">
      {sections.map((s) => (
        <Row key={s.id} section={s} onOpen={onOpen} />
      ))}
    </div>
  )
}
