// Vod.tsx — 点播页：只展示「当前订阅」的内容。
//
// ## 为什么这里没有订阅选择器
//
// 订阅切换放在**订阅页**：那里点一行就直接选中并跳到本页。
// 如果在点播页顶部再放一个选择器，会和「分类标签 + 海报墙」抢注意力，
// 而且「我在哪、我该用哪个源」会变成两个地方都要管。
// 本页只负责把当前订阅的内容铺好。
//
// ## 布局
//
// ```text
// ┌────────────────────────────────────────────────────────┐
// │ 摸鱼儿 · 111 个站点                        ← 当前订阅    │
// ├────────────────────────────────────────────────────────┤
// │ [最近更新] [电影] [电视剧] [综艺] [动漫] …  ← 站点分类  │
// ├────────────────────────────────────────────────────────┤
// │ ┌────┐ ┌────┐ ┌────┐ ┌────┐ ┌────┐ ┌────┐ …          │
// │ │海报│ │海报│ │海报│ │海报│ │海报│ │海报│            │
// │ └────┘ └────┘ └────┘ └────┘ └────┘ └────┘            │
// └────────────────────────────────────────────────────────┘
// ```
//
// ## 数据来源
//
// 关键教训：多数 JAR 源的 `searchContent` 传**空关键词**时直接返回空数组，
// 而 `homeContent` 有几十条海报（实测 Duboku 81 条、DongPian 88 条）。
// 所以首屏走 `siteHome`，切分类走 `siteCategory`。
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Card } from '../components/Card'
import { Focusable } from '../components/Focusable'
import { HScroll } from '../components/HScroll'
import { SourcePicker } from '../components/SourcePicker'
import { TopBar } from '../components/TopBar'
import type { PushToast } from '../components/Toast'
import {
  activeSubscription,
  listSubscriptions,
  setActiveSubscription,
  siteCategory,
  siteHome,
  snapshot,
} from '../lib/ipc'
import type { SiteCategory } from '../lib/ipc'
import type { Item, Site, Subscription } from '../lib/types'
import { LOCAL_SOURCE_ORIGIN, errText } from '../lib/types'
import { emitApp } from '../lib/appEvents'
import {
  groupCategories,
  groupHasCategory,
  hasChildCategories,
  type CategoryGroup,
} from '../lib/vodCategories'
import { useSpatialNav } from '../hooks/useSpatialNav'
import {
  lastSiteOf,
  pickRemembered,
  readPosition,
  rememberSite,
  savePosition,
  snapshotUsable,
} from '../lib/vodMemory'
import { rememberLocalCatPick, rememberLocalScript } from '../lib/pickerMemory'

/**
 * 「推荐」这个虚拟分类的 id。
 *
 * 它不对应任何 `categoryContent` 栏目，而是 `homeContent` 自己的 list。
 * 用不可能与源冲突的保留串，避免和真实 type_id 撞车。
 */
const HOME_CAT = '__home__'
import './Vod.css'

/** TVBox 源首页一般 20–24 条，用 18 做"是否还有下一页"的经验阈值。 */
const PAGE_FULL_HINT = 18

/**
 * 新进订阅时最多自动试几个站点。
 *
 * ## 为什么不是「一直试到能用」
 *
 * 每个卡死的站点都要等满后端预算（py 源最长 60 秒），
 * 一个 139 站点的订阅里前面几十个都挂了时，全试一遍要半小时。
 * 用户要的是「快点出内容」，不是「穷尽所有可能」。
 *
 * 取 8：正常情况下第 1~2 个就能中；连续 8 个都失败说明这个订阅
 * 整体不可用，此时提示用户换订阅比继续空转更有用。
 */
const AUTO_TRY_MAX = 8

interface VodProps {
  onBack: () => void
  onOpenItem: (siteKey: string, item: Item) => void
  toast: PushToast
}

export function VodPage({ onBack, onOpenItem, toast }: VodProps) {
  const [sites, setSites] = useState<Site[]>([])
  const [subs, setSubs] = useState<Subscription[]>([])
  const [activeId, setActiveId] = useState('')
  const [siteKey, setSiteKeyState] = useState('')
  /**
   * 设置当前站点并同步 ref。
   *
   * ref 是给 switchCatFor 用的：探测阶段刚确定站点就要立刻拉分类，
   * 那时 state 还没刷新到新值，直接用 state 会拿到上一个站点。
   */
  const setSiteKey = (v: string) => {
    siteKeyRef.current = v
    setSiteKeyState(v)
  }

  /** 当前站点的分类（第一个通常是「最近更新」） */
  const [cats, setCats] = useState<SiteCategory[]>([])
  const [activeCat, setActiveCat] = useState('')
  /**
   * 当前展开的父分类分组 key（'' = 全部收起；子分类默认隐藏）。
   * 点父分类时展开/收起它的子分类；换站点时重置。
   */
  const [openGroup, setOpenGroup] = useState('')
  /**
   * 网盘站点（夸克 / UC / 百度 / 123 云盘 …）的目录栈。
   *
   * ## 为什么需要
   *
   * 这类站点不是影片目录，而是**文件夹浏览器**：列表里混着文件夹和文件，
   * 靠条目的 `tag === 'folder'` 区分。以前点文件夹也走详情页，
   * 而文件夹没有选集 → 用户看到的就是「网盘站点打不开 / 没有选集」。
   *
   * 现在点文件夹 = 切到该目录（`categoryContent` 用文件夹 id），
   * 栈里记下每一层，页面顶部给「返回上一级」。
   * 普通站点永远不会往栈里塞东西，行为不变。
   */
  const [dirStack, setDirStack] = useState<{ id: string; name: string }[]>([])

  const [items, setItems] = useState<Item[]>([])
  const [page, setPage] = useState(1)
  const [hasNext, setHasNext] = useState(false)
  /** 页码输入框的内容（跳转用；空表示不填） */
  const [jumpText, setJumpText] = useState('')
  const [loading, setLoading] = useState(false)
  const [loaded, setLoaded] = useState(false)

  /**
   * `loaded` 的 ref 镜像。
   *
   * catch 分支里要判断「当前是否已经成功加载过内容」，
   * 但那个分支拿到的 `loaded` 是闭包里的旧值（可能还是 false），
   * 用 ref 才能读到真实状态。
   */
  const loadedRef = useRef(false)
  loadedRef.current = loaded
  const [scrolled, setScrolled] = useState(false)
  /** 片源选择弹窗 */
  const [pickerOpen, setPickerOpen] = useState(false)

  /** 防止切换过快时旧请求覆盖新结果 */
  const reqSeq = useRef(0)

  /**
   * 滚动容器 ref。恢复浏览位置要直接设 scrollTop，必须拿到元素本身。
   */
  const scrollRef = useRef<HTMLDivElement | null>(null)

  /**
   * 待恢复的滚动位置。
   *
   * ## 为什么不能「恢复后立刻清空」
   *
   * 返回点播页时列表还是空的（要等 `siteCategory` 回来），容器高度不足，
   * 这时设 scrollTop 会被浏览器夹到 0。必须等**条目渲染出来**再设，
   * 所以先把目标值存在 ref 里，由下面的 effect 在 items 变化后消费。
   */
  const pendingScrollRef = useRef<number | null>(null)

  /**
   * 待精确定位的影片 id。
   *
   * 有道是「返回时焦点落在刚才点开那部片上」—— 而焦点引擎的
   * `memoryRef` 记的是 focus id，返回瞬间卡片还不在 DOM 里，
   * 恢复会失败并回退到第一张。所以这里自己记着目标 id，
   * 等它出现后再显式 `api.focus()`。
   */
  const pendingFocusRef = useRef<string | null>(null)

  /** 焦点引擎 API：返回时要显式把焦点落回刚才那部片 */
  const navApi = useSpatialNav()

  /**
   * 当前分类的 ref 镜像。
   *
   * 滚动记账走的是 200ms 防抖定时器，定时器触发时闭包里的 `activeCat`
   * 可能已经过期（用户刚好切了分类），必须读 ref 拿最新值。
   */
  const activeCatRef = useRef('')

  /**
   * 拉某个站点某个分类的第一页。
   *
   * 单独抽成可传 `siteKey` 的形式：`loadSub` 在探测阶段刚确定站点就要立刻
   * 拉一次分类内容，此时 `siteKey` 这个 state 还没更新到最新值，
   * 用 state 会拿到旧站点。用 ref 存当前站点即可绕开这个时序问题。
   */
  const siteKeyRef = useRef('')
  /**
   * 首页推荐列表的缓存。
   *
   * 「推荐」不是源返回的某个分类，而是 `homeContent` 自己那份 list。
   * 切到别的分类后要能切回来，所以必须留着。
   */
  const homeItemsRef = useRef<Item[]>([])
  /**
   * 该站点是否有**可展示的**首页推荐。
   *
   * 有些站点 homeContent 返回空（或只有「加载中」占位），那时不该
   * 给一个点进去是空白的「推荐」标签 —— 只保留源自己返回的分类。
   */
  const [hasHome, setHasHome] = useState(false)

  // activeCat 的 ref 镜像，给滚动防抖定时器用（见 onScrollList）
  activeCatRef.current = activeCat

  const switchCatFor = useCallback(
    async (
      sk: string,
      catId: string,
      targetPage = 1,
      /**
       * 是否从记忆里恢复滚动位置。
       *
       * 主动点分类/翻页时必须为 `false` —— 用户期待从新一屏的顶部开始看。
       * 只有「从详情页返回」的恢复流程才传 `true`。
       */
      restoreScroll = false,
    ) => {
      if (!sk || !catId) return
      // 「推荐」= homeContent 的列表，不需要请求
      if (catId === HOME_CAT && targetPage <= 1) {
        const seq = ++reqSeq.current
        const home = homeItemsRef.current
        setActiveCat(HOME_CAT)
        setPage(1)
        setHasNext(false)
        setItems(home)
        setLoaded(true)
        setLoading(false)
        void seq
        savePosition(sk, HOME_CAT, {
          cat: HOME_CAT,
          page: 1,
          items: home,
          hasNext: false,
        })
        if (restoreScroll) {
          pendingScrollRef.current = readPosition(sk, HOME_CAT)?.scroll ?? 0
        } else {
          pendingScrollRef.current = 0
        }
        return
      }
      const seq = ++reqSeq.current
      setLoading(true)
      setActiveCat(catId)
      setPage(targetPage)
      // 主动切换：先把目标位置定为顶部，恢复流程稍后覆盖
      pendingScrollRef.current = restoreScroll
        ? (readPosition(sk, catId)?.scroll ?? 0)
        : 0
      try {
        const res = await siteCategory(sk, catId, targetPage)
        if (seq !== reqSeq.current) return
        setItems(res.items)
        setHasNext(res.hasNext)
        setLoaded(true)
        // 记下这一屏（含列表快照），返回时可直接渲染再静默刷新
        savePosition(sk, catId, {
          cat: catId,
          page: targetPage,
          items: res.items,
          hasNext: res.hasNext,
        })
      } catch (e) {
        // 同 loadSite：过期的请求不覆盖数据，但必须收掉 loading，
        // 否则分类切换失败后骨架屏会一直转。
        if (seq === reqSeq.current) {
          // 分类拉取失败时保持原列表不动，只提示
          toast(errText(e), 'error')
        }
      } finally {
        // 无条件收 loading：骨架屏是全局状态位，任何路径都必须收掉。
        // 若真有更新的请求在跑，它自己会把 loading 重新置 true 并最终收尾，
        // 这里提前收一次不会造成「内容闪空白」——列表本身没被清空。
        setLoading(false)
      }
    },
    [toast],
  )

  // 拉配置：站点 + 订阅 + 当前订阅
  useEffect(() => {
    void (async () => {
      try {
        const [s, list, act] = await Promise.all([
          snapshot(),
          listSubscriptions(),
          activeSubscription(),
        ])
        setSites(s.sites)
        setSubs(list)
        setActiveId(act)
      } catch (e) {
        toast(errText(e), 'error')
      }
    })()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  /** 当前订阅 */
  const activeSub = useMemo(
    () => subs.find((s) => s.id === activeId),
    [subs, activeId],
  )

  /** 当前正在使用/正在加载的站点名，用于空状态提示 */
  const currentSite = useMemo(
    () => sites.find((s) => s.key === siteKey),
    [sites, siteKey],
  )
  const currentSiteName = currentSite?.name || ''
  /**
   * 顶栏标题跟随当前站点归属，并与「切换站点」面板的来源分区统一：
   * - 本地导入的 .py / .js 脚本 → 「本地导入」；
   * - 在线订阅的站点 → 「在线订阅」（不再显示具体订阅名「快播」等）。
   *
   * 本地脚本不属于任何在线订阅，选中它时 activeSub 仍是之前的在线订阅；
   * 所以必须先按当前站点的 origin 判断，不能直接取 activeSub.name。
   */
  const isLocalSite = currentSite?.origin === LOCAL_SOURCE_ORIGIN
  const pageTitle = isLocalSite
    ? '本地导入'
    : currentSite || activeSub
      ? '在线订阅'
      : '点播'

  /**
   * 当前订阅下的站点，**按订阅快照里的原始顺序**。
   *
   * 关键：不能直接用 `sites` 数组的相对顺序。合并视图是按
   * 「全局首次出现」排的，跨订阅存在同名站点时会错位 ——
   * 实测「多多」「苹果」同时存在于潇洒/饭太硬/快播三个订阅，
   * 结果快播订阅的前两位被它们抢占（真实首位是另一个站点）。
   *
   * `Site.order` 是后端记录的「在所属订阅快照里的位置」，
   * 用它排序才真正还原订阅作者排的顺序。
   */
  const subSiteKeys = useMemo(() => {
    if (!activeId) return []
    return sites
      // 本地导入的 py/js 脚本源（LOCAL_SOURCE_ORIGIN）不属于任何订阅，
      // 但始终出现在当前订阅的站点列表里（排在后面），切换订阅也能继续用。
      .filter((s) => s.origin === activeId || s.origin === LOCAL_SOURCE_ORIGIN)
      .slice()
      .sort((a, b) => a.order - b.order)
      .map((s) => s.key)
  }, [sites, activeId])

  /**
   * 本地 .py/.js 脚本当前所在的真实分类同步给「切换站点」面板记忆：
   * 用户即使在点播页内通过分类标签切换栏目，下次打开面板也会自动定位到它。
   */
  useEffect(() => {
    if (!siteKey || !activeCat || activeCat === HOME_CAT) return
    const s = sites.find((x) => x.key === siteKey)
    if (s?.origin !== LOCAL_SOURCE_ORIGIN) return
    rememberLocalCatPick(siteKey, activeCat)
    rememberLocalScript(siteKey)
  }, [siteKey, activeCat, sites])

  /**
   * 载入指定站点。
   *
   * **不再自动降级**：用户明确要求「用站点选择器自己选」。
   * 自动降级的问题在实测中很明显 —— 源站挂了的时候它会挨个试，
   * 每个冷启动 2~10s，用户面对几十秒空白且不知道软件在干什么。
   *
   * 现在由选择器决定用哪个站点，这里只负责「加载它」。
   */
  const loadSite = useCallback(
    /**
     * 载入某个站点。
     *
     * @returns 是否真的取到了内容。自动挑站点（见订阅切换的 effect）
     *          靠它决定「要不要再试下一个」。
     * @param opts.silent 自动重试时置真：失败不弹 toast（用户没主动点，
     *                    不该看到一串失败提示），但仍会退出 loading。
     */
    async (sk: string, opts: { silent?: boolean } = {}): Promise<boolean> => {
      if (!sk) return false
      const silent = opts.silent === true
      const seq = ++reqSeq.current
      setLoading(true)
      setLoaded(false)
      setItems([])
      setCats([])
      // 换站点：父分类展开状态重置（子分类默认隐藏）
      setOpenGroup('')
      // 换站点：网盘目录栈清空（回到该站点自己的根目录）
      setDirStack([])
      setHasHome(false)
      homeItemsRef.current = []
      setActiveCat('')
      setPage(1)
      setHasNext(false)

      /**
       * ## 返回时的状态还原
       *
       * 用户从详情页返回时，VodPage 是**重新挂载**的（见 App.tsx 的视图栈），
       * 所有 state 都归零。这里在发请求前先读一次记忆：
       *
       *   - 有新鲜列表快照 → **立刻**渲染出来，滚动位置马上就能对上，
       *     用户视觉上「返回即回到原处」，不用盯着骨架屏等一轮网络；
       *   - 请求回来后如果内容不同，再静默刷新（不闪空白）。
       *
       * 只对「上次在这个站点停留过的那个分类」还原，不还原到别的分类上。
       */
      const remembered = pickRemembered(sk)

      try {
        // ## 首屏超时要宽于后端
        //
        // 后端对「还没成功过的源」给 3×20=60 秒预算（见 process.rs 的 cold 分支），
        // 因为部分源的冷启动本身就要 16~22 秒（嗷呜的核心实现藏在加密包里，
        // 得先经 ARM 模拟解密）。这里若只等 12 秒，会在后端还在正常工作时
        // 提前判死，用户看到「加载失败」，再点一次才好 —— 典型的假故障。
        //
        // 取 65 秒：略大于后端的 60 秒，让后端自己先超时并给出准确原因。
        const pageData = await Promise.race([
          siteHome(sk),
          new Promise<never>((_, rej) =>
            setTimeout(
              () => rej(new Error('timeout')),
              // 手动点站点时给足 65 秒：单个源冷静启动本来就要十几秒，
              // 提前判死会让用户看到假故障。
              //
              // 但**自动轮换**时必须更短：它要串行试 8 个站点，
              // 每个都等 65 秒 = 近 9 分钟，用户早就以为软件卡死了。
              // 实测能用的源 20 秒内必有响应，所以自动轮换给 25 秒。
              silent ? 25_000 : 65_000,
            ),
          ),
        ])
        if (seq !== reqSeq.current) return false

        // 有些源会返回一条「加载中」这类占位文案，那不是真内容
        const real = pageData.items.filter((x) => !/加载中|请稍候/.test(x.name))

        setSiteKey(sk)
        setItems(real)
        // 存下推荐列表：切走再切回来要靠它
        homeItemsRef.current = real
        // 只有真有条目时才给「推荐」标签（空站点不显示，避免点进去空白）
        setHasHome(real.length > 0)
        setCats(pageData.categories)
        setLoaded(true)
        setLoading(false)

        // ## 默认落点
        //
        // - 有首页推荐（real 非空）→ 停在「推荐」，这是最丰富的一屏
        // - 没有 → 自动打开第一个**有内容**的分类
        //
        // 原来无条件切到第一个分类（潇洒豆瓣是「猜你喜欢」），而它依赖
        // 观看历史、新装时源返回 0 条 —— 结果一进点播页就是空白，
        // 明明 homeContent 有 20 条推荐。反过来，如果这个站点首页本来就是
        // 空的，光留一个「推荐」标签也不对，要退到真实分类。
        if (real.length > 0) {
          setActiveCat(HOME_CAT)
          setPage(1)
          setHasNext(false)
        } else {
          setActiveCat('')
          const first = pageData.categories.find((c) => c.id.trim() !== '')
          if (first) void switchCatFor(sk, first.id, 1)
        }

        /**
         * ## 用记忆覆盖默认落点
         *
         * 上面那套是「第一次进这个站点」的合理默认。但如果用户刚才就在
         * 某个分类的第 N 页，被点开详情打断，返回时必须回到那里 ——
         * 否则「默认落点」会把他踢回推荐页顶部，等于忘了自己看到哪。
         *
         * 优先级：
         *   1. 记忆里那个分类**仍然存在于本地分类列表**（源可能改了栏目）
         *   2. 它是「推荐」且首页确实有条目
         * 满足就把分类/页码/快照接上，并设好待恢复的滚动位置与焦点。
         */
        const canRestore =
          remembered &&
          (remembered.cat === HOME_CAT
            ? real.length > 0
            : pageData.categories.some(
                (c) => c.id === remembered.cat && c.id.trim() !== '',
              ) ||
              /**
               * 网盘站点的「目录」不是站点分类：`activeCat` 是源给的
               * JSON 串（`[{"folder":…}]`），永远不会出现在 `categories` 里。
               * 如果只按分类列表判断，用户从网盘目录里点开一个文件、
               * 看完返回时会被踢回站点根目录，得重新一层层翻进去。
               * 这里把「形如 JSON 的目录 id」也当作可恢复目标。
               */
              remembered.cat.trim().startsWith('['))

        if (canRestore && remembered) {
          const snap = remembered.items ?? []
          if (snap.length > 0 && snapshotUsable(remembered)) {
            // 有快照：直接铺上去，并在后台按真实页码刷新一次
            setActiveCat(remembered.cat)
            setPage(remembered.page)
            setHasNext(Boolean(remembered.hasNext))
            setItems(snap)
          }
          pendingScrollRef.current = remembered.scroll ?? 0
          pendingFocusRef.current = remembered.itemId
            ? `vod-card-${remembered.itemId}`
            : null
          // 有快照时也要校准：源的这一页可能已经变了（新剧上架）。
          // 用 switchCatFor 重拉一次，它会静默替换列表；
          // 滚动位置由 pendingScrollRef 兜住，不会跳到顶部。
          if (remembered.cat !== HOME_CAT) {
            void switchCatFor(sk, remembered.cat, remembered.page, true)
          }
        }
        // 走到这里说明站点确实返回了内容 —— 自动挑站点时据此停止重试
        return true
      } catch (e) {
        const t = errText(e)
        // ## 无论 seq 是否过期，都要收掉 loading
        //
        // 原来这里第一句就是 `if (seq !== reqSeq.current) return`，
        // 于是只要期间有别的请求递增过 reqSeq（切分类、切订阅、
        // 我新加的「返回恢复」也会调 switchCatFor），
        // 这次 catch 就直接 return —— `setLoading(false)` 永远不执行，
        // 界面停在骨架屏上**一直转圈**，看起来就是「点了没反应」。
        //
        // 过期的请求确实不该覆盖新请求的数据，但**状态兜底必须做**：
        // 骨架屏是全局 loading 位，没人收就会一直挂着。
        if (seq === reqSeq.current) {
          setSiteKey(sk)
          setLoaded(true)
          setLoading(false)
          // 自动挑站点（silent）时不弹提示：用户没主动点，一串失败提示
          // 只会让人以为软件坏了。全部试完仍失败时由外层统一提示一次。
          if (!silent) {
            if (!/超时|timeout/i.test(t)) toast(t, 'error')
            else {
              // 超时也要告诉用户，否则就是一片沉默的骨架屏。
              // 文案要说清「是源站慢，不是软件卡死」，并给出可行动作。
              toast(
                `「${sk}」加载超时（该源站响应过慢或已失效），可以点右上角换个站点`,
                'error',
              )
            }
          }
        } else if (!loadedRef.current) {
          // seq 过期且当前还没成功加载过任何内容 → 仍然要退出 loading，
          // 交给新请求去填数据（新请求成功时会自己 setLoading(false)）。
          setLoading(false)
          setLoaded(true)
        }
        return false
      }
    },
    [toast],
  )

  /**
   * 当前订阅变化时，载入一个**能用的**站点作为初始浏览位置。
   *
   * ## 为什么不能只试第一个
   *
   * 订阅作者的排序反映的是「他们自己站点的推荐顺序」，不代表可用性。
   * 实测快播前 8 个站点全是同一批 py 脚本源（都要 Python + ARM 模拟、
   * 冷启动十几秒甚至直接超时），而点播页原来**只加载第一个**：
   * 那个源一挂，用户看到的就是长时间空白 / 一直转圈，
   * 换个订阅也一样 —— 「这几个订阅无法使用」正是这么来的。
   *
   * 现在的策略：
   *   1. 优先用上次在这个订阅里停留过的站点（`lastSiteOf`）；
   *   2. 否则按订阅顺序试，**失败就自动试下一个**，最多试 `AUTO_TRY_MAX` 个；
   *   3. 全都失败才停在最后一个并给出提示。
   *
   * 这与「不自动降级」并不矛盾：那条规则的出发点是「别让用户对着
   * 几十秒空白不知道软件在干什么」。现在首屏有明确进度，
   * 且只在新进订阅时自动试，用户手动选定站点后绝不会被抢走。
   */
  useEffect(() => {
    if (subSiteKeys.length === 0) return
    let cancelled = false

    void (async () => {
      // 上次停留的站点优先 —— 换回同一个订阅应该接着看
      const rememberedSite = lastSiteOf(activeId)
      const ordered = rememberedSite && subSiteKeys.includes(rememberedSite)
        ? [rememberedSite, ...subSiteKeys.filter((k) => k !== rememberedSite)]
        : subSiteKeys

      const tried = ordered.slice(0, AUTO_TRY_MAX)
      for (let i = 0; i < tried.length; i += 1) {
        if (cancelled) return
        const sk = tried[i]
        const name =
          sites.find((s) => s.key === sk)?.name ?? sk
        if (i > 0) {
          // 让用户知道软件在换源重试，而不是对着空白猜
          toast(`「${name}」没响应，正在尝试下一个站点（${i + 1}/${tried.length}）`, 'info')
        }
        const ok = await loadSite(sk, { silent: i > 0 })
        if (cancelled) return
        if (ok) {
          rememberSite(activeId, sk)
          return
        }
      }
      // 全都失败：给出可行动作
      if (!cancelled) {
        toast(
          `这个订阅的 ${tried.length} 个站点都没能加载。可以在右上角手动选站点，或换一个订阅`,
          'error',
        )
      }
    })()

    return () => {
      cancelled = true
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeId, subSiteKeys.length, sites.length])

  /**
   * ## 消费待恢复的滚动位置
   *
   * 依赖 `items`：返回点播页时列表先是快照（或空），等它真正渲染出来、
   * 容器有了高度，这时设 `scrollTop` 才有效。只设一次（设完就清 ref），
   * 否则后续每次翻页/刷新都会被拽回原位。
   */
  useEffect(() => {
    const want = pendingScrollRef.current
    if (want === null) return
    const el = scrollRef.current
    if (!el) return
    // 容器还没撑开（内容高度不够）就等下一轮：items 变了会再进来
    if (want > 0 && el.scrollHeight <= el.clientHeight + 4) return
    pendingScrollRef.current = null
    el.scrollTop = want
    // 平滑滚动在这里反而糟糕：返回瞬间应该是「已经在那儿」，
    // 而不是从头滚一遍让用户看着晃。
  }, [items, activeCat, page])

  /**
   * ## 消费待恢复的焦点
   *
   * 目标卡片出现后再显式聚焦。焦点引擎自己的 `memoryRef` 在这个场景下
   * 不适用（它记的是 focus id，返回瞬间卡片还不在 DOM，会回退到第一张），
   * 所以这里等 DOM 就绪，用 `api.focus()` 精确落回刚才点开的那部片。
   */
  useEffect(() => {
    const want = pendingFocusRef.current
    if (!want) return
    if (!items.some((it) => `vod-card-${it.id}` === want)) return
    pendingFocusRef.current = null
    // 等一帧：让 Card 完成注册（Focusable 在 effect 里 register）
    const raf =
      typeof requestAnimationFrame === 'function'
        ? requestAnimationFrame(() => {
            try {
              navApi.focus(want)
            } catch {
              // 焦点引擎不可用（比如不在 NavProvider 内）时静默跳过
            }
          })
        : null
    return () => {
      if (raf !== null) cancelAnimationFrame(raf)
    }
  }, [items, navApi])

  /**
   * 滚动时记账（节流到「停止滚动 200ms 后写一次」）。
   *
   * 每帧写 sessionStorage 会明显卡顿（一屏几十张海报，滚一下几十次）。
   */
  const scrollTimerRef = useRef<number | null>(null)
  const onScrollList = useCallback(
    (e: React.UIEvent<HTMLDivElement>) => {
      const top = e.currentTarget.scrollTop
      setScrolled(top > 8)
      const sk = siteKeyRef.current
      const cat = activeCatRef.current
      if (!sk || !cat) return
      if (scrollTimerRef.current !== null) window.clearTimeout(scrollTimerRef.current)
      scrollTimerRef.current = window.setTimeout(() => {
        savePosition(sk, cat, { scroll: top })
      }, 200)
    },
    [],
  )

  /** 选择器选中某个订阅的某个站点：切换并重新加载 */
  const pickSource = useCallback(
    async (subId: string, sk: string, categoryId?: string) => {
      setPickerOpen(false)
      // 切换订阅要落盘，否则下次启动会回到旧订阅
      if (subId !== activeId) {
        try {
          await setActiveSubscription(subId)
          setActiveId(subId)
          // 有的订阅自带直播源，通知直播页重拉分组
          emitApp('sub:changed', { id: subId })
        } catch (e) {
          toast(errText(e), 'error')
          return
        }
      }
      const ok = await loadSite(sk)
      // 用户手选的站点要记住：回到同一订阅时优先用它，
      // 而不是从订阅第一个（很可能是失效的 py 源）重新试。
      rememberSite(subId, sk)
      // 从本地脚本的「真实分类」点进来：站点首页就绪后直接切到那个分类。
      if (ok && categoryId) {
        setOpenGroup('')
        setDirStack([])
        void switchCatFor(sk, categoryId, 1)
      }
    },
    [activeId, loadSite, switchCatFor, toast],
  )

  /**
   * 切分类：用 categoryContent 拉该栏目第一页。
   *
   * 失败就保持原列表不动，只提示——不要让用户点了分类后版面突然空掉。
   */
  const switchCat = useCallback(
    (catId: string, targetPage = 1) => {
      void switchCatFor(siteKeyRef.current, catId, targetPage)
    },
    [switchCatFor],
  )

  /**
   * 站点真实分类 → 一级标签（站点有真实父分类时，才把明确的细分类挂到它下面）。
   *
   * 站点返回的 `class` 是扁平列表，但粒度各不相同：
   *   - 有父分类的站点（电影/动作片/喜剧片、电视剧/国产剧/韩剧…）→ 父分类是一级标签，
   *     子分类默认隐藏，点父分类后展开；
   *   - 只有子分类、没有父分类的站点（各分类彼此平行，没有任何大类）
   *     → 不强制造父分类，站点返回的分类原样平铺成一级标签，每个都能直接点开。
   */
  const catGroups = useMemo(() => groupCategories(cats), [cats])
  /** 当前展开的一级标签对象（找不到则 null） */
  const openGroupObj = useMemo(
    () => catGroups.find((g) => g.key === openGroup) ?? null,
    [catGroups, openGroup],
  )
  /** 当前 activeCat 属于哪个一级标签（用于一级标签高亮） */
  const activeGroupKey = useMemo(() => {
    if (!activeCat || activeCat === HOME_CAT) return ''
    const g = catGroups.find((grp) => groupHasCategory(grp, activeCat))
    return g?.key ?? ''
  }, [catGroups, activeCat])

  /**
   * 点一级标签：
   * - 站点真实父分类（带子分类）：只展开/收起子分类行，点具体子分类才切换内容；
   * - 平铺的独立分类：直接切到它，并收起可能开着的其他子分类行。
   */
  const onGroupClick = useCallback(
    (g: CategoryGroup) => {
      if (hasChildCategories(g)) {
        setOpenGroup((prev) => (prev === g.key ? '' : g.key))
        return
      }
      // 没有子分类的平铺标签 = 站点真实分类，点击直接切过去
      setOpenGroup('')
      setDirStack([])
      if (g.parent.id.trim() !== '' && g.parent.id !== activeCat) {
        void switchCat(g.parent.id, 1)
      }
    },
    [activeCat, switchCat],
  )

  /** 点子分类：切换分类内容，并保持它所属父分组展开（高亮当前选中子分类） */
  const onChildClick = useCallback(
    (c: SiteCategory) => {
      if (c.id.trim() === '') return
      // 从分类标签进入 = 回到目录根，清空网盘目录栈
      setDirStack([])
      void switchCat(c.id, 1)
    },
    [switchCat],
  )

  /**
   * 网盘站点：点文件夹 → 进这一层目录。
   *
   * 站点的文件夹条目 id 就是下一层 `categoryContent` 的 tid，
   * 所以「进目录」等价于「切一个分类」，只是把层级记进 `dirStack`。
   */
  const openFolder = useCallback(
    (it: Item) => {
      setDirStack((prev) => [...prev, { id: it.id, name: it.name }])
      void switchCat(it.id, 1)
    },
    [switchCat],
  )

  /** 网盘站点：返回上一级目录（回到根时用第一个真实分类） */
  const goUpDir = useCallback(() => {
    setDirStack((prev) => {
      const next = prev.slice(0, -1)
      const target = next.length > 0 ? next[next.length - 1].id : cats[0]?.id ?? ''
      if (target.trim() !== '') void switchCat(target, 1)
      return next
    })
  }, [cats, switchCat])

  /**
   * 当前是否处在「网盘目录浏览」模式。
   *
   * 判据两条，任一成立即可：
   *  1. 目录栈非空（用户已进过文件夹）；
   *  2. 当前分类 id 是网盘源的 JSON 串（`[{"folder":…}]`）。
   *
   * 命中时不显示翻页栏：网盘源一次给一整层，`items >= 18` 只是巧合，
   * 翻页会请求到不存在的第 2 页，看起来像「点了没反应」。
   */
  const netdiskMode = dirStack.length > 0 || activeCat.trim().startsWith('[')

  /**
   * 跳到输入的页码。
   *
   * 只做最基本的校验（正整数），不猜上限 —— 源站到底有多少页
   * 客户端并不知道（`hasNext` 只能判断「后面还有没有」）。
   * 跳到超出范围的页时后端会返回空列表，页面显示空态，用户往回翻即可。
   *
   * 必须定义在 `switchCat` 之后：依赖它。
   */
  const doJump = useCallback(() => {
    const n = Number.parseInt(jumpText.trim(), 10)
    if (!Number.isFinite(n) || n < 1) {
      toast('请输入大于 0 的页码', 'error')
      return
    }
    if (activeCat === HOME_CAT) {
      toast('「推荐」分类没有分页，先选一个分类再跳转', 'info')
      return
    }
    if (n === page) {
      setJumpText('')
      return
    }
    setJumpText('')
    switchCat(activeCat, n)
  }, [jumpText, activeCat, page, switchCat, toast])

  return (
    <div className="vod">
      <TopBar
        title={pageTitle}
        showBack
        onBack={onBack}
        scrolled={scrolled}
      />

      <div
        className="vod__scroll"
        ref={scrollRef}
        onScroll={onScrollList}
      >
        {/* ── 当前片源 + 换源入口 ──
            这个条必须常驻：源站随时会挂，用户要能随时换，
            而不是只能等到空状态才出现入口。 */}
        {/* 片源条：只保留站点名和切换入口。
            「片源」这两个字是冗余标签 —— 这一行本身就一个站点名，
            旁边还有「切换站点」按钮，说不说「片源」用户都看得懂，
            去掉后版面更干净，也给海报腾出竖向空间。 */}
        <div className="vod__source-bar">
          <span className="vod__source-name u-ellipsis">
            {currentSiteName || '未选择'}
          </span>
          <Focusable
            id="vod-pick-source-bar"
            group="vod-source"
            className="vod__source-btn"
            onActivate={() => setPickerOpen(true)}
            ariaLabel="选择片源"
          >
            切换站点
          </Focusable>
        </div>

        {/*
          ── 站点分类 ──
          「推荐」= homeContent 那份首页列表（不属于任何 categoryContent 栏目）。
          只有该站点**确实有首页内容**时才显示这个标签；
          整栏在同为空时不渲染，不占版面。
        */}
        {hasHome || cats.length > 0 ? (
          <div className="vod__cats-wrap">
            {/* 第一行：推荐 + 站点分类（有真实父分类的站点显示父分类，子分类收在第二行；
                只有子分类的站点则把站点返回的分类原样平铺，不强制造父分类） */}
            <HScroll trackClassName="vod__cats" ariaLabel="站点分类">
              {hasHome ? (
                <Focusable
                  id="vod-cat-home"
                  group="vod-cats"
                  className={[
                    'vod__cat',
                    HOME_CAT === activeCat ? 'vod__cat--active' : '',
                  ]
                    .filter(Boolean)
                    .join(' ')}
                  onActivate={() => {
                    setOpenGroup('')
                    setDirStack([])
                    void switchCat(HOME_CAT, 1)
                  }}
                  ariaLabel="推荐"
                  title="站点首页推荐"
                >
                  推荐
                </Focusable>
              ) : null}
              {catGroups.map((g) => {
                const hasKids = hasChildCategories(g)
                const isOpen = openGroup === g.key
                const isActiveGroup = activeGroupKey === g.key
                const noId = g.parent.id.trim() === ''
                return (
                  <Focusable
                    key={g.key}
                    id={`vod-cat-grp-${g.key}`}
                    group="vod-cats"
                    className={[
                      'vod__cat',
                      hasKids ? 'vod__cat--parent' : '',
                      isActiveGroup ? 'vod__cat--active' : '',
                      hasKids && isOpen ? 'vod__cat--open' : '',
                      noId ? 'vod__cat--disabled' : '',
                    ]
                      .filter(Boolean)
                      .join(' ')}
                    disabled={noId}
                    onActivate={() => onGroupClick(g)}
                    ariaLabel={g.label}
                    title={
                      noId
                        ? `${g.label}（该源未提供分类 id，无法打开）`
                        : hasKids
                          ? `${g.label}：点开查看 ${g.children.length} 个子分类`
                          : g.label
                    }
                  >
                    {g.label}
                    {hasKids ? (
                      <span
                        className={`vod__cat-caret ${isOpen ? 'is-open' : ''}`}
                        aria-hidden="true"
                      >
                        ▾
                      </span>
                    ) : null}
                  </Focusable>
                )
              })}
            </HScroll>
            {/* 第二行：当前父分类的子分类（默认隐藏，点父分类才出现）。
                只有真实父分类才可能有子分类；平铺的站点不会渲染这一行。 */}
            {openGroupObj && hasChildCategories(openGroupObj) ? (
              <HScroll
                className="vod__subcats-scroll"
                trackClassName="vod__subcats"
                trackRole="group"
                ariaLabel={`${openGroupObj.label} 的子分类`}
              >
                {openGroupObj.children.map((c, idx) => {
                  // id 为空的分类点不动（源配置问题），置灰给出提示而不是静默无效
                  const noId = c.id.trim() === ''
                  return (
                    <Focusable
                      key={`${idx}-${c.id}-${c.name}`}
                      id={`vod-subcat-${openGroupObj.key}-${idx}`}
                      group="vod-subcats"
                      className={[
                        'vod__subcat',
                        c.id === activeCat ? 'vod__subcat--active' : '',
                        noId ? 'vod__cat--disabled' : '',
                      ]
                        .filter(Boolean)
                        .join(' ')}
                      disabled={noId}
                      onActivate={() => onChildClick(c)}
                      ariaLabel={c.name}
                      title={noId ? `${c.name}（该源未提供分类 id，无法打开）` : c.name}
                    >
                      {c.name}
                    </Focusable>
                  )
                })}
              </HScroll>
            ) : null}
          </div>
        ) : null}

        {loading ? (
          <div className="vod__grid">
            {Array.from({ length: 18 }, (_, i) => (
              <div key={i} className="skeleton vod__skeleton" />
            ))}
          </div>
        ) : items.length === 0 ? (
          <div className="state-block">
            <div className="state-block__title">
              {!loaded
                ? '正在加载…'
                : activeCat && activeCat !== HOME_CAT
                  ? `「${cats.find((c) => c.id === activeCat)?.name ?? '该分类'}」没有内容`
                  : '这个站点暂时没有内容'}
            </div>
            <div className="state-block__desc">
              {!loaded
                ? '正在读取该站点的首页与分类'
                : activeCat && activeCat !== HOME_CAT
                  ? // 说明这是**源侧**的正常结果，不是软件故障
                    '这个分类由源站自己返回，当前没有条目。部分分类（如「猜你喜欢」）依赖你的观看历史，刚装好时就是空的。可以点上面的「推荐」看首页内容，或换一个分类。'
                  : currentSiteName
                    ? `「${currentSiteName}」没有返回内容，可能是源站已失效。换一个站点试试。`
                    : '请选择一个片源站点。'}
            </div>
            {loaded ? (
              <div className="vod__empty-actions">
                {activeCat && activeCat !== HOME_CAT ? (
                  <Focusable
                    id="vod-back-home"
                    group="empty"
                    className="btn btn--primary"
                    onActivate={() => void switchCat(HOME_CAT, 1)}
                  >
                    看推荐
                  </Focusable>
                ) : null}
                <Focusable
                  id="vod-retry"
                  group="empty"
                  className="btn btn--ghost"
                  onActivate={() => void loadSite(siteKey)}
                >
                  重试
                </Focusable>
                <Focusable
                  id="vod-pick-source"
                  group="empty"
                  className="btn"
                  onActivate={() => setPickerOpen(true)}
                >
                  换片源
                </Focusable>
              </div>
            ) : null}
          </div>
        ) : (
          <>
            {/* ── 网盘目录条 ──
                只有网盘类站点（条目带 `tag`）才会出现。
                「返回上一级」是这类站点唯一的导航方式：
                没有它，进了文件夹就退不出来。 */}
            {netdiskMode ? (
              <div className="vod__dirbar">
                {/* 有目录栈时退回上一层；栈空但当前就在某个网盘目录里
                    （例如从播放页返回后组件重挂载）时，退回到站点根分类。 */}
                {dirStack.length > 0 || activeCat.trim().startsWith('[') ? (
                  <Focusable
                    id="vod-dir-up"
                    group="vod-dir"
                    className="vod__dirbtn"
                    onActivate={goUpDir}
                    ariaLabel="返回上一级目录"
                    title="返回上一级目录"
                  >
                    ← 上一级
                  </Focusable>
                ) : null}
                <span className="vod__dirpath u-ellipsis">
                  {dirStack.length > 0
                    ? ['网盘根目录', ...dirStack.map((d) => d.name)].join(' / ')
                    : '网盘目录'}
                </span>
              </div>
            ) : null}
            <div className="vod__grid">
              {items.map((it, idx) => (
                <Card
                  key={it.id}
                  id={`vod-card-${it.id}`}
                  name={it.name}
                  pic={it.pic}
                  remarks={it.remarks}
                  year={it.year}
                  tag={it.tag}
                  onOpen={() => {
                    // 网盘文件夹：进这一层目录，**不要**走详情页
                    // （文件夹没有选集，走详情只会得到 0 集空页）。
                    if (it.tag === 'folder') {
                      openFolder(it)
                      return
                    }
                    // 记下「用户最后点开的是哪一部」和当前滚动位置：
                    // 从详情返回时靠它们精确落回原处（见外层的恢复逻辑）。
                    const sk = siteKeyRef.current
                    const cat = activeCatRef.current
                    if (sk && cat) {
                      savePosition(sk, cat, {
                        itemId: it.id,
                        index: idx,
                        scroll: scrollRef.current?.scrollTop ?? 0,
                      })
                    }
                    onOpenItem(siteKey, it)
                  }}
                />
              ))}
            </div>

            {/* ## 推荐分类没有分页
                「推荐」就是站点首页 homeContent 返回的那一批，
                源站根本不提供 page 参数 —— 给它挂上一页/下一页/跳转
                全是假的：点了要么原地不动，要么报错。
                所以整个翻页栏只在真正的分类下渲染。 */}
            {activeCat !== HOME_CAT && !netdiskMode ? (
            <div className="vod__pager">
              {/* 首页 / 末页不是必须的，但看几十页的分类时
                  「一路点上一页回去」非常烦，直接给个回到第 1 页的入口。 */}
              <Focusable
                id="vod-first"
                group="pager"
                className="btn btn--ghost"
                disabled={page <= 1 || loading}
                onActivate={() => void switchCat(activeCat, 1)}
              >
                首页
              </Focusable>
              <Focusable
                id="vod-prev"
                group="pager"
                className="btn btn--ghost"
                disabled={page <= 1 || loading}
                onActivate={() => void switchCat(activeCat, page - 1)}
              >
                上一页
              </Focusable>
              <span className="vod__pager-info u-muted">第 {page} 页</span>
              {/* ## 直接跳页
                  源站一页通常 20~30 条，热门分类动辄几十上百页，
                  只能一页页翻的话想找第 40 页几乎不可能。

                  注意：**不能**因为当前在「推荐」分类就把它 disabled ——
                  那样用户看到的是一个灰掉、点不动的输入框，不知道为什么。
                  推荐分类确实没有分页，但那是点「跳转」时才该提示的事
                  （见 doJump），不该让控件直接失效。 */}
              <input
                className="vod__jump"
                type="text"
                inputMode="numeric"
                placeholder="页码"
                aria-label="跳转到第几页"
                value={jumpText}
                disabled={loading}
                onChange={(e) => setJumpText(e.target.value.replace(/[^\d]/g, ''))}
                onKeyDown={(e) => {
                  // 回车直接跳，不用再点按钮
                  if (e.key === 'Enter') {
                    e.preventDefault()
                    doJump()
                  }
                  // 输入框自己吃掉按键，否则方向键会被全局空间导航抢走
                  e.stopPropagation()
                }}
              />
              <Focusable
                id="vod-jump"
                group="pager"
                className="btn btn--ghost"
                disabled={loading || jumpText.trim() === ''}
                onActivate={() => doJump()}
              >
                跳转
              </Focusable>
              <Focusable
                id="vod-next"
                group="pager"
                className="btn btn--ghost"
                disabled={loading || (!hasNext && items.length < PAGE_FULL_HINT)}
                onActivate={() => void switchCat(activeCat, page + 1)}
              >
                下一页
              </Focusable>
            </div>
            ) : null}
          </>
        )}
        <div className="vod__bottom-pad" />
      </div>

      <SourcePicker
        open={pickerOpen}
        subs={subs}
        sites={sites}
        activeSubId={activeId}
        activeSiteKey={siteKey}
        activeCategory={activeCat}
        toast={toast}
        onRefreshSites={async () => {
          const s = await snapshot()
          setSites(s.sites)
          return s.sites
        }}
        onPick={(subId, sk, categoryId) => void pickSource(subId, sk, categoryId)}
        onClose={() => setPickerOpen(false)}
      />
    </div>
  )
}
