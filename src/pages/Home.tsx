// Home.tsx — 首页：继续观看 + 推荐点播 + 直播入口，是用户打开应用的第一屏。
import { useCallback, useEffect, useMemo, useState } from 'react'
import { TopBar } from '../components/TopBar'
import { DiscoverHero } from './DiscoverHero'
import { DiscoverRows } from './DiscoverRows'
import type { PushToast } from '../components/Toast'
import type { DiscoverItem, DiscoverSection, Item } from '../lib/types'
import './Home.css'

interface HomeProps {
  onOpenItem: (siteKey: string, item: Item) => void
  onGoto: (key: 'live' | 'vod' | 'subs' | 'settings') => void
  /** 搜索：跳到独立的搜索结果页 */
  onSearch: (keyword: string) => void
  toast: PushToast
}

export function HomePage({ onSearch, toast }: HomeProps) {
  const [loading, setLoading] = useState(true)
  const [scrolled, setScrolled] = useState(false)
  // 豆瓣榜单数据：hero 拉取后回传，下面的分类海报区复用
  const [discSections, setDiscSections] = useState<DiscoverSection[]>([])
  /**
   * 点击豆瓣海报 → 用片名进聚合搜索结果页。
   *
   * ## 为什么不直接进详情页
   *
   * 豆瓣条目的 id 是 `msearch:<douban subject id>`，这是**豆瓣自己的元数据 id**，
   * 任何点播源都不认识它，`detail` 拿回来是空的（实测确认）。
   * 用户点海报的真实意图是「我要看这部片」，所以正确动作是：
   * 拿片名去所有源里搜一遍，让用户从真实可播的资源里挑。
   */
  const openDiscover = useCallback(
    (it: DiscoverItem) => {
      const name = it.name.trim()
      if (!name) return
      onSearch(name)
    },
    [onSearch],
  )

  /**
   * 首页不再拉订阅快照。
   *
   * 原来这里 `await snapshot()` 只为判断「有没有订阅」，
   * 据此在「还没有任何片源」空态和发现页之间二选一。
   * 豆瓣改成内置源之后，首页内容与订阅完全无关，
   * 这份快照没有一个字段还会被用到 —— 留着只是多一次 IPC 往返
   * （启动时最不该浪费的地方）和一次 loading 闪烁。
   *
   * `snapshot()` 仍然被「点播」页使用，那里才是它该待的地方。
   */
  useEffect(() => {
    // 发现页由 DiscoverHero 自己拉取并回传，这里只负责收起骨架屏
    setLoading(false)
  }, [])

  /**
   * 搜索联想库：豆瓣榜单里的片名去重后的列表。
   *
   * 直接用已加载的榜单，不需要额外请求——用户打开首页就已经有近 90 个片名了，
   * 这些正是最可能被搜的词。去重是因为同一部片可能同时出现在「综合热门」
   * 和「电影榜」里。
   */
  const suggestTitles = useMemo(() => {
    const seen = new Set<string>()
    const out: string[] = []
    for (const sec of discSections) {
      for (const it of sec.items) {
        const n = it.name.trim()
        if (!n || seen.has(n)) continue
        seen.add(n)
        out.push(n)
      }
    }
    return out
  }, [discSections])

  // ## 首页不因「没有订阅」而变空
  //
  // 原来这里是 `!loading && sites.length === 0 && liveCount === 0`，
  // 命中就把整个发现页（豆瓣轮播 + 分类海报）换成「还没有任何片源」。
  // 但豆瓣是内置源，跟订阅无关 —— 零订阅时它照样能出内容，
  // 却被这道闸门挡住，用户看到的就是「首页的豆瓣没有了」。
  //
  // 现在发现页无条件渲染：豆瓣有内容就展示内容，
  // 不再额外插「还没有添加订阅」之类的提示条 —— 那是引导信息，
  // 不属于「今天有什么可看」，挂在首屏顶部只会挤掉轮播。
  // 需要加订阅的用户，左侧导航的「订阅」一直在那儿。

  return (
    <div className="home">
      <TopBar
        title=""
        scrolled={scrolled}
        // 用已加载的豆瓣榜单片名做联想库：这些是用户最可能想搜的片子
        suggestions={suggestTitles}
        onSearch={(k) => {
          // 搜索不再是「切到点播页顺便搜一下」，而是进独立的搜索结果页
          onSearch(k)
        }}
      />

      <div
        className="home__scroll"
        onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 8)}
      >
        {loading ? <HomeSkeleton /> : null}

        {!loading ? (
          <>
            {/* 首页只有这一块：全屏宽幅剧照轮播。
                内容混合豆瓣的「综合热门 + 实时电视剧 + 电影榜 + 实时综艺 + 热门动漫」，
                每 6.5s 换一部，点图或「查看详情」进详情页。

                原来的「点播源」「直播频道」「继续观看」「累计统计」全部移除——
                它们是配置与历史信息，不回答「今天有什么可看」；
                直播走左侧导航，继续观看在「点播」页里也有。 */}
            <DiscoverHero onOpen={openDiscover} toast={toast} onLoaded={setDiscSections} />

            {/* 分类海报区：复用 hero 拉到的同一份数据，不重复请求 */}
            <DiscoverRows sections={discSections} onOpen={openDiscover} />
          </>
        ) : null}

        <div className="home__bottom-pad" />
      </div>
    </div>
  )
}


function HomeSkeleton() {
  return (
    <div className="home__skeleton">
      <div className="skeleton home__skeleton-hero" />
      <div className="home__row">
        {Array.from({ length: 6 }, (_, i) => (
          <div key={i} className="skeleton home__skeleton-tile" />
        ))}
      </div>
      <div className="home__grid">
        {Array.from({ length: 8 }, (_, i) => (
          <div key={i} className="skeleton home__skeleton-card" />
        ))}
      </div>
    </div>
  )
}
