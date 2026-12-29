// Search.tsx — 独立的搜索结果页（从点播页里拆出来）。
//
// ## 为什么单独成页
//
// 原来搜索结果塞在点播页里，跟「站点列表」共用一块区域，用户搜完之后
// 很难再切回原来的浏览状态，也看不出「哪个站点有这部片」。
//
// 现在是一个专门的双栏页：
//
// ```text
// ┌──────────────┬────────────────────────────────────────────┐
// │ 全部 (12)    │  片名1    片名2    片名3    片名4          │
// │ 站点A (6)    │  片名5    片名6                           │
// │ 站点B (3)    │                                            │
// │ 站点C (2)    │  ← 右栏只显示当前选中站点的结果            │
// │ 失败 (2)     │                                            │
// └──────────────┴────────────────────────────────────────────┘
// ```
//
// 左栏是站点清单（带命中数），右栏是该站点的片源网格。
// 「全部」把各站点结果合并去重后按来源标注展示。
import { useEffect, useMemo, useRef, useState } from 'react'
import { Focusable } from '../components/Focusable'
import { IconBack, IconSearch } from '../components/Icons'
import { Poster } from '../components/Poster'
import type { PushToast } from '../components/Toast'
import {
  activeSubscription,
  listSubscriptions,
  onSearchPartial,
  searchAggregate,
  type AggFailed,
  type AggGroup,
} from '../lib/ipc'
import type { Item, Subscription } from '../lib/types'
import { errText, shortRemarks } from '../lib/types'
import { pushSearchHistory } from '../lib/searchHistory'
import './Search.css'

interface SearchProps {
  /** 初始关键词（从首页搜索框带过来） */
  initialKeyword: string
  /** 从豆瓣等元数据页自动跳转过来时：默认搜全部订阅，而不是只搜当前订阅 */
  searchAll?: boolean
  onBack: () => void
  onOpenItem: (siteKey: string, item: Item) => void
  toast: PushToast
}

/** 左栏选中项：具体站点 key，或 'all' 表示全部 */
type Picked = 'all' | string

/**
 * ## 搜索页状态缓存（跨挂载保留）
 *
 * 路由是纯栈式的：进详情页时搜索页被卸载，返回时**重新挂载**。
 * 后果是用户选中了「师兄 • APP」看完详情点返回，左边又跳回「全部结果」，
 * 而且整个聚合搜索**又跑了一遍**（十几秒、几十个源）。
 *
 * 这里把关键状态存到模块级变量：返回时原样恢复，且**不再重复搜索**。
 * 只有用户主动改关键词/换订阅/点搜索时才重新聚合。
 */
interface SearchCache {
  keyword: string
  groups: AggGroup[]
  failed: AggFailed[]
  elapsed: number
  picked: Picked
  scopeSub: string
  subs: Subscription[]
  /**
   * 生成这份缓存时后端的「当前订阅」。
   *
   * 用户切了当前订阅之后不能再拿这份缓存显示：它的 scopeSub 还是旧订阅，
   * 站点/结果也全是旧订阅的。挂载时拿它和新的当前订阅比对，不一致就作废重搜。
   */
  activeAtCache: string
}
let CACHE: SearchCache | null = null

/**
 * 全局搜索代次：每次 run() 自增。
 *
 * 组件卸载后旧的进行中搜索不会立刻停止；如果期间用户切了订阅再回到搜索页，
 * 旧搜索完成时不能把它的结果写回 CACHE（会把新订阅刚搜到的缓存覆盖掉），
 * 也不能把新搜索已经写入的 CACHE 清成 null。只有代次仍然最新的搜索才允许写缓存。
 */
let RUN_EPOCH = 0

/**
 * 用户最近一次**手动**选择的搜索作用域（订阅 id；'' = 全部订阅）。
 *
 * ## 为什么需要它
 *
 * 搜索页每次挂载（新的关键词、退出再进）都会重新初始化作用域。之前新关键词
 * 一律回到「当前订阅」，而用户手动切到某个订阅/全部之后换个词又被打回默认 ——
 * 表现为「没记住当前订阅」。这里把选择存到模块级，同时记下当时的
 * 「当前订阅」快照：只要用户没在订阅页切换过当前订阅，就沿用手动选择；
 * 一旦当前订阅变了（用户切了订阅），以新的当前订阅为准。
 */
let SAVED_SCOPE: { subId: string; activeAtSave: string } | null = null

export function SearchPage({ initialKeyword, onBack, onOpenItem, toast }: SearchProps) {
  const cached = CACHE
  /** 命中缓存且关键词一致 → 恢复现场，不重新搜索 */
  const hit = !!cached && cached.keyword === initialKeyword.trim()

  const [keyword, setKeyword] = useState(hit ? cached.keyword : initialKeyword)
  const [input, setInput] = useState(initialKeyword)
  const [loading, setLoading] = useState(false)
  const [groups, setGroups] = useState<AggGroup[]>(hit ? cached.groups : [])
  const [failed, setFailed] = useState<AggFailed[]>(hit ? cached.failed : [])
  const [elapsed, setElapsed] = useState(hit ? cached.elapsed : 0)
  // 恢复之前选中的站点，而不是一律回到「全部结果」
  const [picked, setPicked] = useState<Picked>(hit ? cached.picked : 'all')

  /**
   * ## 一订阅对应一聚合
   *
   * 每个订阅是**独立的站点集合**（各自的 spider.jar、各自的站点列表）。
   * 把它们混在一起搜，结果来源会很杂：点开发现是另一个订阅的站，
   * 而且一部分站点还是坏的（授权/加密），拖慢整体。
   *
   * 所以这里给一个订阅选择器：
   * - 选中某个订阅 → 只在该订阅的站点里聚合（`subId`）
   * - 选中「全部订阅」→ 跨全部订阅聚合
   *
   * 默认用**当前订阅**（点播页正在用的那个），最贴近用户此刻的浏览范围；
   * 搜不到时再切「全部订阅」。
   */
  const [subs, setSubs] = useState<Subscription[]>(hit ? cached.subs : [])
  /** '' = 全部订阅；其它 = 订阅 id */
  const [scopeSub, setScopeSub] = useState(hit ? cached.scopeSub : '')
  /** subs 的 ref 镜像：run() 写缓存时要用最新列表（state 在异步闭包里可能是旧值） */
  const subsRef = useRef<Subscription[]>([])
  /**
   * 每次 run() 自增的序号 + 本次搜索的请求标识。
   *
   * 快速点击订阅作用域（或重搜）时可能有两次聚合同时在跑：
   * - 旧请求迟到的 `search://partial` 推送会混进新请求的结果 → 用 queryId 丢弃；
   * - 旧请求的最终返回值也不能覆盖新请求 → 用 seq 丢弃。
   */
  const runSeqRef = useRef(0)
  const activeQueryIdRef = useRef('')
  /** 组件是否仍挂载：卸载后的旧搜索完成时只丢弃/清缓存，不再 setState 或自动重搜 */
  const mountedRef = useRef(true)

  /** 本次搜索已收到的流式结果数（用于判断是否已有内容可显示） */
  const partialCount = useRef(0)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  // ## 流式订阅：边搜边显示
  //
  // 后端每有一个源返回就 emit `search://partial`。
  // 这里把它并入 groups，用户 1~3 秒就能看到第一批结果，
  // 不必等最慢的源。
  //
  // ⚠️ 只有**收到实际条目**时才撤掉骨架屏。
  // 之前写成「收到任意一条推送就 setLoading(false)」，
  // 而源大量返回 empty（无结果）时，第一条 empty 一到
  // 界面就变成「0 个源」的空页面 —— 用户看到的就是
  // 「卡住不动、什么都没有」，其实后面还在继续搜。
  useEffect(() => {
    return onSearchPartial((g) => {
      // 只接受「当前这次搜索」的流式推送：别的订阅/旧关键词迟到的推送一律丢弃，
      // 否则切了订阅作用域后旧订阅的条目还会冒出来混进列表。
      if ((g.queryId ?? '') !== activeQueryIdRef.current) return
      partialCount.current += 1
      if (g.items.length > 0) {
        // 真的有内容了 → 撤掉骨架屏，让用户先看到
        setLoading(false)
        setGroups((prev) => {
          // 同一站点重复推送时以最新为准
          const next = prev.filter((x) => x.siteKey !== g.siteKey)
          next.push({
            siteKey: g.siteKey,
            siteName: g.siteName,
            items: g.items,
            elapsedMs: g.elapsedMs,
          })
          // 结果多的排前面，和最终排序保持一致
          next.sort((a, b) => b.items.length - a.items.length)
          return next
        })
      } else {
        // 兼容旧版后端的 `merged` 状态（曾被并入另一组豆瓣结果）。
        // 新版聚合已不接入豆瓣站；它不是失败，仍从「未出结果的源」里过滤。
        if (g.status === 'merged') return
        setFailed((prev) => {
          if (prev.some((x) => x.siteKey === g.siteKey)) return prev
          return [
            ...prev,
            {
              siteKey: g.siteKey,
              siteName: g.siteName,
              status: g.status,
              message: g.message ?? '',
            },
          ]
        })
      }
    })
  }, [])

  const run = async (kw: string, scope = scopeSub, forceRefresh = false) => {
    const k = kw.trim()
    if (!k) return
    // 搜索页自己的搜索框不经过 TopBar，这里必须一并写入搜索历史，
    // 否则从首页搜「武田」后在结果页改搜「武田怜香」时不会记录第二个词。
    pushSearchHistory(k)
    const seq = ++runSeqRef.current
    const epoch = ++RUN_EPOCH
    const queryId = `q${seq}-${Date.now()}`
    activeQueryIdRef.current = queryId
    setLoading(true)
    setKeyword(k)
    // 新一次搜索回到「全部」（左栏站点视图）
    setPicked('all')
    // 先清空上一次的结果，避免新旧混在一起
    setGroups([])
    setFailed([])
    setElapsed(0)
    // 流式：每有一个源返回就并入列表，快源先显示
    partialCount.current = 0
    try {
      // 在搜索开始「之前」记下当前订阅。不能在搜索返回后再取：搜索期间用户切了
      // 订阅的话，返回时读到的是新订阅，会把旧订阅的结果缓存错标成新订阅的，
      // 下次进搜索页命中缓存直接返回，一直用旧作用域搜已被清理的源（全部「未知源」）。
      let activeAtStart = ''
      try {
        activeAtStart = await activeSubscription()
      } catch {
        /* 取不到不缓存 activeAtCache，下次进页面视为过期重搜 */
      }
      if (epoch !== RUN_EPOCH || seq !== runSeqRef.current) return
      // scope 非空 → 只搜该订阅；空 → 跨全部订阅；forceRefresh 绕过后端 TTL 缓存
      const r = await searchAggregate(k, false, !scope, scope || undefined, queryId, forceRefresh)
      // 这次搜索已经被更新的搜索取代（用户很快又点了别的订阅）→ 直接丢掉旧结果
      if (epoch !== RUN_EPOCH || seq !== runSeqRef.current) return
      // 搜索期间当前订阅被切换：旧作用域的请求已经在清理中被杀/失效，结果不可信。
      // 丢弃本次结果；页面还挂着（同一订阅未变）就按新订阅重新搜，否则留给下次挂载重新初始化。
      let activeNow = activeAtStart
      try {
        activeNow = await activeSubscription()
      } catch {
        /* 取不到按未变化处理 */
      }
      if (epoch !== RUN_EPOCH || seq !== runSeqRef.current) return
      if (activeNow && activeAtStart && activeNow !== activeAtStart && scope === activeAtStart) {
        if (epoch === RUN_EPOCH && seq === runSeqRef.current) {
          CACHE = null
          setGroups([])
          setFailed([])
          setElapsed(0)
          setPicked('all')
          SAVED_SCOPE = null
          if (mountedRef.current) {
            setScopeSub(activeNow)
            void run(k, activeNow, true)
          }
        }
        return
      }
      setGroups(r.groups)
      // 兼容旧版后端返回的 `merged`；新版聚合已不接入豆瓣站
      setFailed(r.failed.filter((f) => f.status !== 'merged'))
      setElapsed(r.elapsedMs)
      if (epoch !== RUN_EPOCH || seq !== runSeqRef.current) return
      // 写回缓存：从详情页返回时原样恢复，不再重搜
      CACHE = {
        keyword: k,
        groups: r.groups,
        // 缓存里也过滤，否则从详情页返回时又把 merged 显示出来
        failed: r.failed.filter((f) => f.status !== 'merged'),
        elapsed: r.elapsedMs,
        picked: 'all',
        scopeSub: scope,
        subs: CACHE?.subs?.length ? CACHE.subs : subsRef.current,
        activeAtCache: activeAtStart,
      }
    } catch (e) {
      if (epoch !== RUN_EPOCH || seq !== runSeqRef.current) return
      toast(errText(e), 'error')
      setGroups([])
      setFailed([])
    } finally {
      if (epoch === RUN_EPOCH && seq === runSeqRef.current) setLoading(false)
    }
  }

  /** 把当前「选中的站点 / 订阅」写回缓存（用户切换时调用） */
  const rememberPick = (p: Picked) => {
    if (CACHE) CACHE.picked = p
  }

  // ## 启动流程：先取作用域，再搜
  //
  // 之前是「立刻用全部订阅搜一次」+「另一个 effect 设默认订阅」并行，
  // 结果**首次搜索一定是全订阅范围**：用户看到的是别的订阅的站点
  // （例如选了潇洒，结果却来自快播的源），极易误判成「作用域没生效」。
  //
  // 现在合并成一个流程：先读出当前订阅，把默认作用域设成它，
  // 再用这个作用域发起首次搜索。
  useEffect(() => {
    let alive = true
    void (async () => {
      const kw = initialKeyword.trim()
      let scope = ''
      let act = ''
      try {
        const [list, activeNow] = await Promise.all([listSubscriptions(), activeSubscription()])
        if (!alive) return
        act = activeNow
        // 列表过滤掉被停用的，但作用域判断仍按后端「当前订阅」的 id 来。
        const usable = list.filter((s) => s.enabled !== false)
        subsRef.current = usable
        setSubs(usable)
        /**
         * ## 缓存只在「当前订阅没变」时才能直接用
         *
         * 用户反馈：切到下一个订阅再搜索，页面还停在上一个订阅的结果里，
         * 不会重新搜新订阅的站点。
         *
         * 根因：命中缓存时这里直接 return，而缓存里的 scopeSub / groups
         * 属于**切订阅之前**的当前订阅。切订阅后 SearchPage 是重新挂载的，
         * keyword 一样 → hit 为真 → 旧结果原样端出来，聚合一次都没再发。
         * 甚至点「重搜」也还是拿旧 scopeSub 去搜（日志实证：当前订阅已切成
         * 嗷呜后仍在用潇洒的站点搜索，全报「未知源」）。
         *
         * 所以：当前订阅与缓存记录的不一致 → 作废缓存，按新的当前订阅重搜。
         */
        if (hit && cached && cached.activeAtCache === act) return
        if (hit) {
          CACHE = null
          // 先把旧订阅的结果清掉，避免重搜期间页面上还挂着上一个订阅的条目
          setGroups([])
          setFailed([])
          setElapsed(0)
          setPicked('all')
        }
        // ## 作用域：永远跟随「当前订阅」
        //
        // 2026-12-23 用户反馈：搜索结果页没按当前订阅走、也没记住当前订阅。
        // 根因是这里曾经让 `searchAll`（豆瓣元数据页「搜索其他来源」跳转）
        // 把作用域强制成「全部订阅」—— 用户明明选了订阅，结果却拉了 825 个站
        // 的聚合（日志实证：作用域 全部 → 0 条，当前订阅 → 49 条）。
        // 现在一律以「当前订阅」为准；豆瓣详情页跳转也传 `scopeAll`，这里忽略它。
        //
        // 若用户此前在搜索页**手动**选过作用域，且期间没有切换过当前订阅，
        // 则沿用手动选择（记住当前订阅/选择）。
        const remembered =
          SAVED_SCOPE && SAVED_SCOPE.activeAtSave === act ? SAVED_SCOPE.subId : null
        if (remembered !== null) {
          scope = remembered
          setScopeSub(remembered)
        } else if (act) {
          scope = act
          setScopeSub(act)
        } else {
          scope = ''
          setScopeSub('')
        }
      } catch {
        /* 拿不到订阅列表就退回「全部订阅」 */
      }
      if (alive && kw) void run(kw, scope)
    })()
    return () => {
      alive = false
    }
    // 只跑首次，后续由用户主动触发
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  const totalItems = useMemo(
    () => groups.reduce((n, g) => n + g.items.length, 0),
    [groups],
  )

  /** 当前选中站点（'all' 时为 null） */
  const active = useMemo(
    () => (picked === 'all' ? null : groups.find((g) => g.siteKey === picked) ?? null),
    [picked, groups],
  )

  /**
   * 右栏要展示的条目。
   *
   * 「全部」模式下把各站点结果合并，并用 `siteKey|id` 去重——
   * 不同站点的同名片是不同的可播资源，必须保留来源，所以去重键带上 siteKey。
   */
  const shown = useMemo(() => {
    if (active) {
      return active.items.map((it) => ({ siteKey: active.siteKey, siteName: active.siteName, it, alt: 0 as number | undefined }))
    }
    const out: { siteKey: string; siteName: string; it: Item; alt?: number }[] = []
    const seen = new Set<string>()
    /**
     * ## 跨站点按片名去重
     *
     * 「全部结果」模式下，同一部片往往在好几个站点都有收录
     * （实测「庆余年」在 6+ 个站点出现）。原来只按 `siteKey|id` 去重，
     * 于是屏幕上出现 6 张一模一样的海报，用户要逐张点开才知道区别。
     *
     * 现在按**标准化片名**折叠：同名只保留第一个（结果已按条数排序，
     * 第一个来自结果最多的站点，通常最靠谱），其余作为备选来源记录
     * 在 `alt` 里。点进去仍走第一个来源，但用户想看别的来源时
     * 可以在左栏切站点。
     *
     * 注意：**不同站点的同名条目是不同的可播资源**，不能真的丢掉，
     * 所以只在「全部」视图里折叠展示，切到单站点时仍是完整列表。
     */
    const byName = new Map<string, number>()
    for (const g of groups) {
      for (const it of g.items) {
        const idKey = `${g.siteKey}|${it.id}`
        if (seen.has(idKey)) continue
        seen.add(idKey)
        // 片名标准化：去掉常见后缀差异（季数/年份/标点空格），
        // 避免「庆余年」和「庆余年 第二季」被误合并成一条
        const nameKey = it.name.trim().toLowerCase().replace(/[\s·・:：\-—_]+/g, '')
        if (byName.has(nameKey)) {
          const idx = byName.get(nameKey)!
          out[idx].alt = (out[idx].alt ?? 0) + 1
          continue
        }
        byName.set(nameKey, out.length)
        out.push({ siteKey: g.siteKey, siteName: g.siteName, it })
      }
    }
    return out
  }, [active, groups])

  return (
    <div className="srch">
      {/* 顶部：返回 + 自己的搜索框（这个页面必须能改词重搜） */}
      <div className="srch__bar">
        <Focusable
          id="srch-back"
          group="srch-bar"
          className="srch__back"
          onActivate={onBack}
          ariaLabel="返回"
        >
          <IconBack size={20} />
        </Focusable>

        <div className="srch__box">
          <IconSearch size={17} />
          <input
            className="srch__input"
            value={input}
            placeholder="搜索影片、剧集…"
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault()
                void run(input)
              }
            }}
            autoFocus
            aria-label="搜索"
          />
        </div>

        <Focusable
          id="srch-go"
          group="srch-bar"
          className="btn btn--primary srch__go"
          disabled={loading || !input.trim()}
          onActivate={() => void run(input)}
        >
          {loading ? '搜索中…' : '搜索'}
        </Focusable>

        {/*
          ## 重新搜索（强制刷新）

          用户反馈「再次搜索时不出新站点，一直停在刚搜的那一页」。
          除了路由去重那个 bug（已在 App.tsx 修），还需要一个**显式**
          的重搜入口：源站恢复、订阅刚更新、或上一次大量源超时，
          用户都希望能主动再跑一遍，而不是被迫改个词再改回来。

          和「搜索」按钮的区别只在于**不一定换词**：同词重搜，
          缓存直接作废并重新聚合。
        */}
        <Focusable
          id="srch-refresh"
          group="srch-bar"
          className="btn btn--ghost srch__go"
          disabled={loading || !keyword.trim()}
          onActivate={() => {
            const k = (input.trim() || keyword).trim()
            if (!k) return
            CACHE = null // 缓存作废，确保真的重新聚合
            // 只清前端 CACHE 不够：后端 search_aggregate 还有 60 秒 TTL 缓存，
            // 必须显式传 forceRefresh 才会真正重新请求各站点。
            void run(k, scopeSub, true)
          }}
          ariaLabel="重新搜索"
          title="丢弃缓存，重新聚合一次（源恢复/订阅更新后用）"
        >
          重搜
        </Focusable>
      </div>

      <div className="srch__body">
        {/* ── 左栏：站点清单 ── */}
        <aside className="srch__side">
          <div className="srch__side-head">
            <span className="srch__side-title">来源</span>
            <span className="srch__side-meta u-dim">
              {scopeSub ? '单订阅' : '全部订阅'} · {groups.length} 个源 · {elapsed}ms
            </span>
          </div>

          {/*
            ## 订阅作用域：一订阅对应一聚合
            每个订阅有自己独立的站点集合（各自的 jar、各自的站点）。
            选中某个订阅就只在它的站点里搜，结果来源干净、也快得多；
            选「全部订阅」才跨订阅合并。
          */}
          {subs.length > 0 ? (
            <div className="srch__scope">
              <div className="srch__scope-head u-dim">
                订阅
                <span className="srch__scope-current">
                  {scopeSub
                    ? `仅搜：${subs.find((s) => s.id === scopeSub)?.name || scopeSub}`
                    : '跨全部订阅'}
                </span>
              </div>
              <div className="srch__scope-list">
                {/* 「全部订阅」放最前：范围最大、也最容易被找错 */}
                <button
                  type="button"
                  className={`srch__scope-item ${scopeSub === '' ? 'is-on' : ''}`}
                  onClick={() => {
                    setScopeSub('')
                    void activeSubscription()
                      .then((act) => {
                        SAVED_SCOPE = { subId: '', activeAtSave: act || '' }
                      })
                      .catch(() => {
                        SAVED_SCOPE = { subId: '', activeAtSave: '' }
                      })
                    if (keyword.trim()) void run(keyword, '')
                  }}
                >
                  <span className="u-ellipsis">全部订阅</span>
                </button>
                {subs.map((s) => {
                  const on = scopeSub === s.id
                  return (
                    <button
                      key={s.id}
                      type="button"
                      className={`srch__scope-item ${on ? 'is-on' : ''}`}
                      title={s.name || s.spec}
                      onClick={() => {
                        setScopeSub(s.id)
                        void activeSubscription()
                          .then((act) => {
                            SAVED_SCOPE = { subId: s.id, activeAtSave: act || '' }
                          })
                          .catch(() => {
                            SAVED_SCOPE = { subId: s.id, activeAtSave: '' }
                          })
                        if (keyword.trim()) void run(keyword, s.id)
                      }}
                    >
                      <span className="u-ellipsis">{s.name || '未命名订阅'}</span>
                    </button>
                  )
                })}
              </div>
            </div>
          ) : null}

          <div className="srch__side-list">
            {/* 全部：合并视图 */}
            <button
              type="button"
              className={`srch__site ${picked === 'all' ? 'is-on' : ''}`}
              onClick={() => { setPicked('all'); rememberPick('all') }}
            >
              <span className="srch__site-name u-ellipsis">全部结果</span>
              <span className="srch__site-num">{totalItems}</span>
            </button>

            {groups.map((g) => (
              <button
                key={g.siteKey}
                type="button"
                className={`srch__site ${picked === g.siteKey ? 'is-on' : ''}`}
                onClick={() => { setPicked(g.siteKey); rememberPick(g.siteKey) }}
                title={g.siteName}
              >
                <span className="srch__site-name u-ellipsis">{g.siteName}</span>
                <span className="srch__site-num">{g.items.length}</span>
              </button>
            ))}

            {/* 失败源：折叠展示，让用户知道「不是没搜到，是源挂了」 */}
            {failed.length > 0 ? (
              <details className="srch__failed">
                <summary>
                  <span>未返回结果</span>
                  <span className="srch__site-num">{failed.length}</span>
                </summary>
                {failed.map((f) => (
                  <div key={f.siteKey} className="srch__failed-item" title={f.message}>
                    <span className="u-ellipsis">{f.siteName}</span>
                    <span
                      className={[
                        'srch__failed-tag',
                        f.status === 'pending' ? 'is-pending' : 'u-dim',
                      ]
                        .filter(Boolean)
                        .join(' ')}
                    >
                      {f.status === 'pending'
                        ? '未轮到'
                        : f.status === 'empty'
                          ? '无结果'
                          : f.status === 'timeout'
                            ? '超时'
                            : '出错'}
                    </span>
                  </div>
                ))}
                {/* 解释一下「未轮到」：这是时间预算用完，不是源坏了 */}
                {failed.some((f) => f.status === 'pending') ? (
                  <div className="srch__failed-note u-dim">
                    标「未轮到」的源是因为本轮时间预算用尽，还没开始查。
                    缩小订阅范围（只选一个订阅）可以大幅提高覆盖率。
                  </div>
                ) : null}
              </details>
            ) : null}
          </div>
        </aside>

        {/* ── 右栏：片源网格 ── */}
        <main className="srch__main">
          {loading ? (
            <>
              {/*
                ## 为什么要有明确提示
                
                JAR 源第一次搜索要为每个站点冷启动 JVM（2~10 秒一个），
                即使并发也要十几到几十秒。之前只显示骨架屏，
                用户看到「0 个源 · 0ms」会以为搜索挂了、站点点不动。
                这里把「正在做什么、为什么慢」直接写清楚。
              */}
              <div className="srch__hint">
                <span className="srch__hint-title">正在聚合搜索「{keyword}」…</span>
                <span className="srch__hint-desc u-dim">
                  {scopeSub
                    ? '只搜当前选中的订阅。'
                    : '跨全部订阅搜索，范围更大也更慢。'}
                  首次搜索需要为每个源启动播放内核（每个约 2–10 秒），
                  通常 10–30 秒出结果；已启动过的源之后会秒回。
                </span>
              </div>
              <div className="srch__grid">
                {Array.from({ length: 12 }, (_, i) => (
                  <div key={i} className="skeleton srch__sk" />
                ))}
              </div>
            </>
          ) : shown.length === 0 ? (
            <div className="srch__empty">
              <div className="state-block__title">
                {keyword ? `没有找到「${keyword}」` : '输入关键词开始搜索'}
              </div>
              <div className="state-block__desc">
                {keyword
                  ? `已在 ${scopeSub ? '当前订阅' : '全部订阅'}的 ${groups.length + failed.length} 个源里查找。可以换一个片名，或切换到别的订阅再试。`
                  : '会在所选订阅里并发查找。'}
              </div>
            </div>
          ) : (
            <>
              <div className="srch__main-head">
                <span className="srch__main-title">
                  {active ? active.siteName : '全部结果'}
                </span>
                <span className="u-dim srch__main-count">{shown.length} 条</span>
              </div>
              <div className="srch__grid">
                {shown.map(({ siteKey, siteName, it, alt }) => (
                  <Focusable
                    key={`${siteKey}|${it.id}`}
                    id={`srch-${siteKey}-${it.id}`}
                    group="srch-grid"
                    className="srch__card"
                    onActivate={() => onOpenItem(siteKey, it)}
                    ariaLabel={it.name}
                  >
                    <div className="srch__poster">
                      <Poster src={it.pic} name={it.name} ratio="2 / 3" />
                      {/* 全部模式下标注来源，否则用户不知道该片来自哪个源 */}
                      {!active ? <span className="srch__badge">{siteName}</span> : null}
                      {/* 同名片在其他站点也有时，标出数量：
                          用户知道「不止这一家有」，想换源可以切左栏站点 */}
                      {!active && alt ? (
                        <span className="srch__alt" title={`另有 ${alt} 个站点也有这部片`}>
                          +{alt}
                        </span>
                      ) : null}
                    </div>
                    <span className="srch__name u-ellipsis" title={it.name}>
                      {it.name}
                    </span>
                    {it.remarks ? (
                      /* 只显示「更新到多少集」：源给的备注常是一整段
                         排播公告，塞在卡片下方会被 u-ellipsis 截成半句，
                         用户看到的是「[点映结局] 12集全（优酷VIP会员12月…」
                         这种断头话。压缩成「12集全」后语义完整。 */
                      <span className="srch__remark u-dim u-ellipsis" title={it.remarks}>
                        {shortRemarks(it.remarks)}
                      </span>
                    ) : null}
                  </Focusable>
                ))}
              </div>
            </>
          )}
        </main>
      </div>
    </div>
  )
}
