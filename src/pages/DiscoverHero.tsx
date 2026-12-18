// DiscoverHero.tsx — 首页全屏宽幅剧照 hero。
//
// ## 结构
//
// ```text
// ┌────────────────────────────────────────────────────────┐
// │  [综合热门]  伟大的长征                              │◀ 背景：宽幅剧照
// │  8.6 分 · 2026                                      │  （1600x1066）
// │  [查看详情] [换一部]                                 │
// │                                        接下来         │
// │                                        片名 A  ▣      │◀ 右侧竖排片单
// │                                        片名 B  ▣      │
// └────────────────────────────────────────────────────────┘
// ```
//
// ## 素材
//
// 豆瓣列表接口只给竖版海报（2:3），撑不起横幅。
// 因此后端额外走 `photos` 接口取**横版剧照**（1600x1066），
// 按宽高比 ≥1.2 筛选（剧集的剧照常常是竖图，必须筛）。
//
// ## 内容混合
//
// 电视剧 + 电影 + 综艺 + 动漫 + 综合热门，五类轮流取，
// 避免轮播里连着好几部同类型。
import { useEffect, useMemo, useRef, useState } from 'react'
import { Focusable } from '../components/Focusable'
import { IconChevron, IconPlay } from '../components/Icons'
import { discoverFeed, fetchImage } from '../lib/ipc'
import type { DiscoverItem, DiscoverSection } from '../lib/types'
import { errText } from '../lib/types'
import './DiscoverHero.css'

/** 每个分类取几条进轮播 */
const PER_KIND = 6
/** 主位停留时长 */
const HOLD_MS = 6500
/** 右侧「接下来」列表显示几条 */
const RAIL_N = 6
/** 自动重拉榜单的间隔：30 分钟 */
const REFRESH_MS = 30 * 60 * 1000

interface Slide extends DiscoverItem {
  /** 来源分类，用于角标文案 */
  kind: string
}

/**
 * 五路混合：交替取（综合1、剧1、影1、综1、动1、综合2…），
 * 这样连续切换时看到的都是不同类型。
 *
 * ## 必须跨分类去重
 *
 * 豆瓣各榜单**会重叠**：热播的片子常同时出现在「综合热门」和「电影榜/剧集榜」。
 * 后端 `parse_section` 只保证**单个分类内**不重复，合并之后仍会重复 ——
 * 于是轮播区（主位 + 右侧「接下来」）会出现同一部片连着好几条，
 * 用户看到的就是「片名重复」。
 *
 * 这里按 `id`（豆瓣 subject id）做跨分类去重，保留首次出现的那条
 * （即靠前分类给出的「身份」更权威）。
 */
function mixSections(sections: DiscoverSection[]): Slide[] {
  const pools = sections
    .filter((s) => s.items.length > 0)
    .map((s) => ({ title: s.title, items: s.items.slice(0, PER_KIND) }))
  const out: Slide[] = []
  const seen = new Set<string>()
  const maxLen = Math.max(0, ...pools.map((p) => p.items.length))
  for (let i = 0; i < maxLen; i++) {
    for (const p of pools) {
      const it = p.items[i]
      if (!it) continue
      // 同一部片只保留第一次出现的位置
      if (seen.has(it.id)) continue
      seen.add(it.id)
      out.push({ ...it, kind: p.title })
    }
  }
  return out
}

/** 「评分：8.7」→ 8.7，取不到返回 0 */
function scoreOf(remarks: string): number {
  const m = /([\d.]+)/.exec(remarks)
  return m ? Number(m[1]) : 0
}

/** banner 图缓存：URL → data URL */
const bannerCache = new Map<string, string>()
/** 片单小海报缓存（用竖版 pic，不是宽幅剧照） */
const thumbCache = new Map<string, string>()

async function loadBanner(item: DiscoverItem): Promise<string | null> {
  if (!item.banner) return null
  const hit = bannerCache.get(item.banner)
  if (hit) return hit
  try {
    const referer = item.bannerHeaders?.find(([k]) => k.toLowerCase() === 'referer')?.[1]
    const data = await fetchImage(item.banner, referer)
    if (data) bannerCache.set(item.banner, data)
    return data || null
  } catch {
    return null
  }
}

/**
 * 片单缩略图：用**竖版海报**（`pic`）而不是宽幅剧照。
 *
 * 片单里是 2:3 的小海报位，塞一张 2.4:1 的剧照进去会被裁得只剩中间一条，
 * 完全看不出是什么片。竖版海报才是这个比例的正确素材。
 */
async function loadThumb(item: DiscoverItem): Promise<string | null> {
  if (!item.pic) return null
  const hit = thumbCache.get(item.pic)
  if (hit) return hit
  try {
    const referer = item.picHeaders?.find(([k]) => k.toLowerCase() === 'referer')?.[1]
    const data = await fetchImage(item.pic, referer)
    if (data) thumbCache.set(item.pic, data)
    return data || null
  } catch {
    return null
  }
}

export function DiscoverHero({
  onOpen,
  toast,
  onLoaded,
}: {
  onOpen: (item: DiscoverItem) => void
  toast: (msg: string, kind?: 'info' | 'error') => void
  /** 数据到手后交给外层，下面的分类海报区复用同一份数据 */
  onLoaded?: (sections: DiscoverSection[]) => void
}) {
  const [sections, setSections] = useState<DiscoverSection[]>([])
  const [loading, setLoading] = useState(true)
  const [err, setErr] = useState('')
  const alive = useRef(true)

  const slides = useMemo(() => mixSections(sections), [sections])
  const [idx, setIdx] = useState(0)
  const [paused, setPaused] = useState(false)
  /** 宽幅剧照（hero 背景） */
  const [imgs, setImgs] = useState<Record<string, string>>({})
  /** 竖版海报（右侧片单缩略图） */
  const [thumbs, setThumbs] = useState<Record<string, string>>({})

  // 拉取豆瓣榜单
  const load = async (silent = false) => {
    if (!silent) setLoading(true)
    setErr('')
    try {
      const s = await discoverFeed()
      if (alive.current) {
        setSections(s)
        onLoaded?.(s)
      }
      // 落本地缓存：下次启动时先用它立即渲染，消除首页等待
      try {
        localStorage.setItem(
          'mediahub.discover.v1',
          JSON.stringify({ at: Date.now(), data: s }),
        )
      } catch {
        /* 配额满/隐私模式忽略 */
      }
    } catch (e) {
      const t = errText(e)
      if (alive.current) setErr(t)
      toast(t, 'error')
    } finally {
      if (alive.current) setLoading(false)
    }
  }

  useEffect(() => {
    alive.current = true

    // ## 先用本地缓存立即渲染，再后台刷新
    //
    // 豆瓣榜单要走 JVM 源，首次冷启动可能 2~10 秒。
    // 若一直等它，用户每次进首页都盯着骨架屏。
    //
    // 这里先读上次缓存（有效期 12 小时）直接显示内容，
    // 同时照常发起真实请求，回来后静默替换 —— 用户看到的是「秒开」。
    try {
      const raw = localStorage.getItem('mediahub.discover.v1')
      if (raw) {
        const o = JSON.parse(raw) as { at: number; data: DiscoverSection[] }
        const fresh = Date.now() - o.at < 12 * 3600 * 1000
        if (fresh && Array.isArray(o.data) && o.data.length > 0) {
          setSections(o.data)
          onLoaded?.(o.data)
          setLoading(false)
        }
      }
    } catch {
      /* 缓存损坏就忽略，走正常加载 */
    }

    void load(true)
    return () => {
      alive.current = false
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  /**
   * 定期重拉榜单，让新片自动进入轮播。
   *
   * 后端的剧照/年份缓存是 6h / 2h 过期，这里每 30 分钟拉一次：
   * - 榜单内容本身每次都是实时的（后端不缓存榜单），所以新片一进榜就能被看到
   * - 30 分钟的间隔足以让剧照缓存自然过期并重新抓取
   * - 静默刷新：不打断当前轮播，失败也只在下次重试
   */
  useEffect(() => {
    const t = window.setInterval(() => {
      void load(true)
    }, REFRESH_MS)
    return () => window.clearInterval(t)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  /**
   * 预取图片：有限并发（5 路）批量下载。
   *
   * 每条同时取两张：
   * - `banner` 宽幅剧照 → hero 背景
   * - `pic`   竖版海报 → 右侧片单缩略图
   *
   * 之前是串行的，31 条要一个接一个下，首屏要等十几秒。
   * 并发 5 路把等待压到 1/5，也不至于把豆瓣打太狠。
   */
  useEffect(() => {
    alive.current = true
    const CONCURRENCY = 5
    void (async () => {
      const queue = slides.slice()
      const worker = async () => {
        for (;;) {
          const s = queue.shift()
          if (!s) return
          if (!alive.current) return
          // 剧照和海报并行取，互不阻塞
          const [bg, thumb] = await Promise.all([loadBanner(s), loadThumb(s)])
          if (!alive.current) return
          if (bg) setImgs((p) => (p[s.id] === bg ? p : { ...p, [s.id]: bg }))
          if (thumb) setThumbs((p) => (p[s.id] === thumb ? p : { ...p, [s.id]: thumb }))
        }
      }
      await Promise.all(Array.from({ length: CONCURRENCY }, () => worker()))
    })()
    return () => {
      alive.current = false
    }
  }, [slides])

  // 主位轮换
  useEffect(() => {
    if (paused || slides.length <= 1) return
    const t = window.setTimeout(() => {
      setIdx((i) => (i + 1) % slides.length)
    }, HOLD_MS)
    return () => window.clearTimeout(t)
  }, [idx, paused, slides.length])

  if (loading) {
    return (
      <section className="hero3 hero3--skeleton">
        <div className="hero3__body">
          <div className="hero3__text">
            <div className="skeleton hero3__sk-line hero3__sk-line--sm" />
            <div className="skeleton hero3__sk-line hero3__sk-line--lg" />
            <div className="skeleton hero3__sk-line hero3__sk-line--md" />
          </div>
        </div>
      </section>
    )
  }

  if (err) {
    return (
      <section className="hero3 hero3--error">
        <div className="hero3__body">
          <div className="hero3__text">
            <span className="hero3__kind">发现页</span>
            <h1 className="hero3__name">暂时拿不到豆瓣内容</h1>
            <div className="hero3__meta">{err}</div>
            <div className="hero3__actions">
              <Focusable
                id="hero-retry"
                group="hero3"
                className="btn btn--primary"
                onActivate={() => void load()}
              >
                重试
              </Focusable>
            </div>
          </div>
        </div>
      </section>
    )
  }

  if (slides.length === 0) {
    return (
      <section className="hero3 hero3--error">
        <div className="hero3__body">
          <div className="hero3__text">
            <span className="hero3__kind">发现页</span>
            <h1 className="hero3__name">暂无内容</h1>
            <div className="hero3__meta">请在「订阅」里确认豆瓣源可用</div>
          </div>
        </div>
      </section>
    )
  }

  const cur = slides[Math.min(idx, slides.length - 1)]
  const bg = imgs[cur.id]
  const score = scoreOf(cur.remarks)

  // 右侧「接下来」：当前项之后的若干条，循环取
  const rail = Array.from({ length: Math.min(RAIL_N, slides.length - 1) }, (_, k) => {
    const j = (idx + k + 1) % slides.length
    return { slide: slides[j], index: j }
  })

  return (
    <section
      className="hero3"
      onMouseEnter={() => setPaused(true)}
      onMouseLeave={() => setPaused(false)}
    >
      {/* 背景：宽幅剧照完整显示（contain），底层用同图模糊版填满空隙 */}
      <div className="hero3__bg">
        {bg ? (
          <>
            <img key={`b-${cur.id}`} src={bg} alt="" className="hero3__bg-blur" draggable={false} />
            <img key={cur.id} src={bg} alt="" className="hero3__bg-img" draggable={false} />
          </>
        ) : null}
        <div className="hero3__veil" />
      </div>

      {/* 整张图可点：透明点击层铺满，点任意位置都进搜索结果页。
          它压在背景之上、文案之下（z-index 见 CSS），
          不影响按钮，但让「点这张图能搜」变成自然直觉。 */}
      <button
        type="button"
        className="hero3__hit"
        onClick={() => onOpen(cur)}
        aria-label={`搜索 ${cur.name}`}
        title={`搜索「${cur.name}」`}
      />

      <div className="hero3__body">
        {/* 文案 */}
        <div className="hero3__text">
          <span className="hero3__kind">{cur.kind}</span>
          <h1 className="hero3__name" title={cur.name}>
            {cur.name}
          </h1>
          <div className="hero3__meta">
            {score > 0 ? (
              <span className="hero3__score">
                <b>{score.toFixed(1)}</b> 分
              </span>
            ) : (
              <span className="hero3__score hero3__score--na">暂无评分</span>
            )}
            {cur.year ? <span className="hero3__dot">·</span> : null}
            {cur.year ? <span>{cur.year}</span> : null}
          </div>

          <div className="hero3__actions">
            {/* ## id 不能带片子 id
                `
                原来写的是 `hero-play-${cur.id}`，轮播一换主位 id 就变，
                Focusable 因此「注销旧 id + 注册新 id」。注销会触发
                scheduleReconcile()，reconcile 见到焦点为空就自动把焦点
                移到首个可聚焦元素上 —— 用户正在搜索框打字时，
                焦点被抢走，后续按键全部丢失（「轮播打断搜索输入」）。
                
                这里的按钮语义是「播放当前这部」，位置固定，所以 id 也
                应该是固定的。换片后按钮仍是同一个焦点目标，不重注册、
                不触发 reconcile。 */}
            <Focusable
              id="hero-play"
              group="hero3"
              className="btn btn--primary"
              onActivate={() => onOpen(cur)}
            >
              <IconPlay size={17} />
              查看详情
            </Focusable>
            <Focusable
              id="hero-next"
              group="hero3"
              className="btn btn--ghost"
              onActivate={() => setIdx((i) => (i + 1) % slides.length)}
            >
              换一部
              <IconChevron size={15} />
            </Focusable>
          </div>
        </div>

        {/* 右侧竖排片单 */}
        <div className="hero3__rail">
          <span className="hero3__rail-title">接下来</span>
          {rail.map(({ slide, index }) => {
            const s = scoreOf(slide.remarks)
            return (
              <button
                key={slide.id}
                type="button"
                className="hero3__rail-item"
                onClick={() => setIdx(index)}
                title={slide.name}
              >
                <span className="hero3__rail-thumb">
                  {thumbs[slide.id] ? (
                    <img src={thumbs[slide.id]} alt="" draggable={false} />
                  ) : (
                    <span>{slide.name.slice(0, 1)}</span>
                  )}
                </span>
                <span className="hero3__rail-info">
                  <span className="hero3__rail-name u-ellipsis">{slide.name}</span>
                  <span className="hero3__rail-meta">
                    {slide.kind.replace(/^豆瓣/, '')}
                    {s > 0 ? ` · ${s.toFixed(1)}` : ''}
                    {slide.year ? ` · ${slide.year}` : ''}
                  </span>
                </span>
              </button>
            )
          })}
        </div>
      </div>

      {/* 进度点 */}
      <div className="hero3__dots" role="tablist" aria-label="轮播">
        {slides.map((s, i) => (
          <button
            key={s.id}
            type="button"
            role="tab"
            aria-selected={i === idx}
            aria-label={s.name}
            className={`hero3__dot ${i === idx ? 'is-on' : ''}`}
            onClick={() => setIdx(i)}
          />
        ))}
      </div>
    </section>
  )
}
