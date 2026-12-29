// App.tsx — 视图栈路由：不用 react-router，自己维护一个可回退的栈，
// 并负责三件事：坐标轴导航的 scopeKey 切换、播放器页面时的全屏布局、全局 Toast。
import { useCallback, useEffect, useMemo, useReducer, useState } from 'react'
import { NavProvider } from './components/NavProvider'
import { DisclaimerGate, hasAcceptedTerms } from './components/DisclaimerGate'
import { appInfo, uiReady } from './lib/ipc'
import { SideNav, type NavKey } from './components/SideNav'
import { TitleBar } from './components/TitleBar'
import { ToastLayer, type ToastItem, useToastQueue } from './components/Toast'
import { DetailPage } from './pages/Detail'
import { FavoritesPage } from './pages/Favorites'
import { HistoryPage } from './pages/History'
import { LocalPage } from './pages/Local'
import { localUrlForEngine } from './lib/ipc'
import { getPlayerEngine } from './lib/playerEngine'
import { DownloadsPage } from './pages/Downloads'
import { HomePage } from './pages/Home'
import { LivePage } from './pages/Live'
import { PlayerPage } from './pages/Player'
import { SearchPage } from './pages/Search'
import { PanPage } from './pages/Pan'
import { SettingsPage } from './pages/Settings'
import { SubsPage } from './pages/Subs'
import { VodPage } from './pages/Vod'
import type { Item, LiveGroup } from './lib/types'
import './App.css'

type Route =
  | { name: 'home' }
  | { name: 'live' }
  | { name: 'vod'; siteKey?: string }
  | { name: 'search'; keyword: string; scopeAll?: boolean }
  | { name: 'favorites' }
  | { name: 'history' }
  | { name: 'local' }
  | { name: 'downloads' }
  | { name: 'subs' }
  | { name: 'pan' }
  | { name: 'settings' }
  | { name: 'detail'; siteKey: string; item: Item }
  | {
      name: 'player'
      /**
       * 播放上下文。
       *
       * 点播：带上 siteKey/vodId 等，用于记录观看进度。
       * 直播：**必须**带上 `isLive` + `title` + `url` ——
       *   播放页不自己解析地址，它靠这里的 url 去启动播放器。
       *   之前直播页调 onPlayed() 不传 ctx，导致 playUrl 是空串：
       *   内置内核收到空地址、切到 mpv 又用空地址重开，
       *   表现就是「一切换内核直播就废」+「左上角只有分辨率没有台名」。
       */
      ctx?: {
        siteKey: string
        vodId: string
        vodName: string
        pic?: string
        episodeName: string
        episodeUrl: string
        /**
         * 当前集的完整剧集列表（播放器内切上下集/选集用）。
         *
         * 只在点播时提供。播放器不自己回查详情接口 —— 那样每换一集
         * 都要重新请求一次源站（慢且可能失败），而用户点进来时
         * 详情页手里已经有完整列表了，直接带过来即可。
         */
        episodes?: Array<{ name: string; url: string; source?: string }>
        /** 当前集在 episodes 里的下标 */
        episodeIndex?: number
        /** 当前集所属线路名（TVBox 的 vod_play_from）；续播/换集时当 play flag */
        episodeSource?: string
        /** 上次播放到的位置（毫秒）——历史续播用 */
        positionMs?: number
        /**
         * 已解析好的可播直链。
         *
         * 详情页点集时手里已经有直链了（它为了确认可播已经调过 play），
         * 直接带进来就能立刻播，不用播放页再解析一次。
         * 历史续播没有这个字段 —— 那时只有 `episodeUrl`（源站标识）。
         */
        playUrl?: string
        /** 直链请求头（网盘源代理需 Cookie/Referer/UA） */
        playHeaders?: Record<string, string>
        /** 源声明的媒体类型 */
        playContentType?: string
        /** 直播标记：进度条/快进不生效，标题显示台名 */
        isLive?: boolean
        /** 直播流的真实地址（已解析，可能经过组播中继） */
        liveUrl?: string
        /** 直播台名（标题栏与「正在播」用） */
        liveTitle?: string
        /** 直播当前频道 id（播放页换台面板高亮） */
        liveChannelId?: string
        /** 直播可见分组（仅直播播放使用；点播不带，换台面板绝不会出现） */
        liveGroups?: LiveGroup[]
      }
    }

interface StackState {
  stack: Route[]
}

type Action = { type: 'push'; route: Route } | { type: 'pop' } | { type: 'reset'; route: Route }

function reducer(state: StackState, action: Action): StackState {
  switch (action.type) {
    case 'push':
      // 避免重复压入同名视图（例如连按两次同一部片）
      if (state.stack.length > 0 && sameTop(state.stack[state.stack.length - 1], action.route)) {
        return state
      }
      return { stack: [...state.stack, action.route] }
    case 'pop':
      if (state.stack.length <= 1) return state
      return { stack: state.stack.slice(0, -1) }
    case 'reset':
      return { stack: [action.route] }
    default:
      return state
  }
}

function sameTop(a: Route, b: Route): boolean {
  if (a.name !== b.name) return false
  if (a.name === 'detail' && b.name === 'detail') {
    return a.siteKey === b.siteKey && a.item.id === b.item.id
  }
  /**
   * ## 搜索页必须比关键词
   *
   * 用户报「进入搜索结果页后再次搜索，站点/结果不刷新，一直停在
   * 刚搜索的那一次」。根因就在这里：原先只比 `name`，只要还是
   * `search` 就认定「同一个页面」，于是新关键词的 `push` **不会**
   * 让 `SearchPage` 重新挂载 —— 而它的首搜只在挂载时跑一次
   * （`useEffect(..., [])`），结果自然不动。
   *
   * 比上关键词后，换词就等于换页面，组件重建 → 重新聚合。
   */
  if (a.name === 'search' && b.name === 'search') {
    return a.keyword.trim() === b.keyword.trim()
  }
  return true
}

const NAV_OF: Record<string, NavKey | null> = {
  home: 'home',
  live: 'live',
  vod: 'vod',
  favorites: 'favorites',
  history: 'history',
  local: 'local',
  downloads: 'downloads',
  subs: 'subs',
  pan: 'pan',
  settings: 'settings',
  search: null,
  detail: null,
  player: null,
}

export default function App() {
  const [state, dispatch] = useReducer(reducer, { stack: [{ name: 'home' }] })
  const [toasts, pushToast] = useToastQueue()
  /**
   * 免责声明是否已同意。
   *
   * 初始 null = 还没读过 localStorage，此时**不渲染主界面**，
   * 避免「先闪一下首页、再被弹窗盖住」的观感。
   */
  const [termsOk, setTermsOk] = useState<boolean | null>(null)
  const [ver, setVer] = useState('0.2.12')

  useEffect(() => {
    setTermsOk(hasAcceptedTerms())
    // 首屏画完后告诉后端「UI 已就绪」：启动期窗口兜底立即停手，
    // 否则用户刚打开就点最小化会被兜底逻辑反复 show 回来。
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        void uiReady().catch(() => undefined)
      })
    })
    // 版本号从后端取（弹窗里要显示），失败就用打包版本兜底
    void appInfo()
      .then((i) => setVer(i.version))
      .catch(() => undefined)
  }, [])

  const top = state.stack[state.stack.length - 1]
  const back = useCallback(() => dispatch({ type: 'pop' }), [])
  const push = useCallback((route: Route) => dispatch({ type: 'push', route }), [])

  // 每个 route 一个稳定的 scopeKey：焦点记忆靠它恢复。
  const scopeKey = useMemo(() => {
    if (top.name === 'detail') return `detail:${top.siteKey}:${top.item.id}`
    if (top.name === 'vod') return `vod:${top.siteKey ?? 'all'}`
    return top.name
  }, [top])

  const isPlayer = top.name === 'player'

  const goNav = useCallback(
    (key: NavKey) => {
      if (key === 'home') dispatch({ type: 'reset', route: { name: 'home' } })
      else if (key === 'live') dispatch({ type: 'reset', route: { name: 'live' } })
      else if (key === 'vod') dispatch({ type: 'reset', route: { name: 'vod' } })
      else if (key === 'favorites') dispatch({ type: 'reset', route: { name: 'favorites' } })
      else if (key === 'history') dispatch({ type: 'reset', route: { name: 'history' } })
      else if (key === 'local') dispatch({ type: 'reset', route: { name: 'local' } })
      else if (key === 'downloads') dispatch({ type: 'reset', route: { name: 'downloads' } })
      else if (key === 'subs') dispatch({ type: 'reset', route: { name: 'subs' } })
      else if (key === 'pan') dispatch({ type: 'reset', route: { name: 'pan' } })
      else dispatch({ type: 'reset', route: { name: 'settings' } })
    },
    [],
  )

  /**
   * 播放页是否处于全屏。
   *
   * 全屏时连窗口标题栏一起隐藏：那条 40px 的条会占掉画面顶部，
   * 而且它属于「窗口 chrome」，全屏观影时不该出现。
   */
  const [playerFullscreen, setPlayerFullscreen] = useState(false)

  /**
   * 免责声明闸门：未同意前不渲染任何主界面。
   *
   * 放在播放页判断之前 —— 启动时不可能直接进播放页，
   * 但顺序上先拦一道更稳妥。
   *
   * `termsOk === null`（还没读完 localStorage）时也返回 null：
   * 宁可多一帧空白，也不要让首页先闪出来再被盖住。
   */
  if (termsOk !== true) {
    // ## 免责声明必须在 NavProvider 内部渲染
    //
    // DisclaimerGate 里的按钮是 `Focusable`，而 Focusable 会
    // `useSpatialNav()` —— 那个 hook 在没有 SpatialNavContext 时会
    // 直接 throw（"useSpatialNav 必须在 SpatialNavProvider 内部使用"）。
    //
    // 原来这里裸渲染 DisclaimerGate，于是**首次启动必然黑屏**：
    // 抛错发生在 App 的 render 阶段，整个 React 树挂不上去，
    // #root 保持空，用户看到的是一片黑，连免责声明都看不到。
    // （老用户之前同意过、localStorage 有记录，所以碰不到这条路径。）
    return (
      <NavProvider scopeKey="disclaimer" onBack={() => undefined}>
        <DisclaimerGate version={ver} onAccept={() => setTermsOk(true)} />
        <ToastLayer items={toasts} />
      </NavProvider>
    )
  }

  // 播放页不显示导航与顶栏。
  // 标题栏例外——窗口是无边框的，没有它就没法拖动/关闭。
  if (isPlayer) {
    return (
      <NavProvider scopeKey="player" onBack={back}>
        {/* 全屏时不渲染标题栏：否则画面顶部会留下一条空白带 */}
        {playerFullscreen ? null : <TitleBar />}
        <div
          className={[
            'app-shell app-shell--player',
            playerFullscreen ? 'app-shell--player-full' : '',
          ]
            .filter(Boolean)
            .join(' ')}
        >
          <PlayerPage
            onExit={back}
            toast={pushToast}
            ctx={top.ctx}
            onFullscreenChange={setPlayerFullscreen}
          />
        </div>
        <ToastLayer items={toasts} />
      </NavProvider>
    )
  }

  const activeNav = NAV_OF[top.name] ?? null

  return (
    <NavProvider scopeKey={scopeKey} onBack={back}>
      <TitleBar />
      <div className="app">
        <SideNav active={activeNav ?? 'home'} onSelect={goNav} />
        <main className="app__main">
          {top.name === 'home' ? (
            <HomePage
              onOpenItem={(siteKey, item) => push({ name: 'detail', siteKey, item })}
              onGoto={(r) => goNav(r)}
              onSearch={(kw) => push({ name: 'search', keyword: kw })}
              toast={pushToast}
            />
          ) : null}

          {top.name === 'live' ? (
            <LivePage
              onBack={back}
              onPlayed={(ctx) => push({ name: 'player', ctx })}
              toast={pushToast}
            />
          ) : null}

          {top.name === 'vod' ? (
            <VodPage
              onBack={back}
              onOpenItem={(siteKey, item) => push({ name: 'detail', siteKey, item })}
              toast={pushToast}
            />
          ) : null}

          {top.name === 'favorites' ? (
            <FavoritesPage
              onBack={back}
              onOpenItem={(siteKey, item) => push({ name: 'detail', siteKey, item })}
              onGotoVod={() => goNav('vod')}
            />
          ) : null}

          {top.name === 'history' ? (
            <HistoryPage
              onBack={back}
              toast={pushToast}
              onResume={(e) =>
                // ## 历史记录直接续播
                //
                // 不回详情页再选一次 —— 用户要的是「点一下就接着看」。
                //
                // 播放页自己会补两件事（见 Player 的剧集兜底 effect）：
                // 1. ctx 没带剧集列表时拉一次 detail，按**集名**定位到
                //    上次那集所在线路，从而恢复上下集与选集面板；
                // 2. 把这一步选中的线路作为「当前播放源」，
                //    等价于记住了上次用的线路。
                push({
                  name: 'player',
                  ctx: {
                    siteKey: e.siteKey,
                    vodId: e.vodId,
                    vodName: e.vodName,
                    pic: e.pic,
                    episodeName: e.episodeName,
                    episodeUrl: e.episodeUrl,
                    episodeSource: e.source,
                    // 上次看到哪儿了：播放页会在这里起播，而不是从 00:00
                    positionMs: e.positionMs,
                  },
                })
              }
              onOpenDetail={(siteKey, id, name, pic) =>
                push({ name: 'detail', siteKey, item: { id, name, pic } })
              }
            />
          ) : null}

          {top.name === 'local' ? (
            <LocalPage
              onBack={back}
              toast={pushToast}
              onPlay={(m, list, index) => {
                /**
                 * ## 本地文件夹连播
                 *
                 * 把整个列表作为 `episodes` 交给播放页：
                 * 它已经有成熟的连播机制（`handleVeEnded` → `nextEp`、
                 * 上下集按钮、选集面板），本地文件复用同一套即可。
                 *
                 * 之前只传单个文件，播放页的 `episodes` 为空，
                 * 播完只能停住 —— 这就是「看完一个就没有了」。
                 *
                 * 每个 episode 的 `url` 直接给**可播地址**（不是磁盘路径），
                 * 并按当前内核选协议；播放页对本地地址会走直通分支，
                 * 不会去调解析接口。
                 */
                const engine = getPlayerEngine()
                push({
                  name: 'player',
                  ctx: {
                    // 本地文件用固定 siteKey，方便与网络源区分（历史记录也共用）
                    siteKey: 'local',
                    vodId: m.path,
                    // 用文件夹名做剧名更贴切（「看到第几个」更有意义）；
                    // 取不到就退回文件名。
                    vodName: list.length > 1 ? '本地文件夹' : m.name,
                    episodeName: m.name,
                    // 按当前内核给对的地址：内置 <video> 必须用 asset 协议
                    // （file:// 会被 WebView2 的同源策略拒绝），mpv 用 file://
                    episodeUrl: localUrlForEngine(m.path, engine),
                    episodes: list.map((x) => ({
                      name: x.name,
                      url: localUrlForEngine(x.path, engine),
                    })),
                    episodeIndex: index,
                  },
                })
              }}
            />
          ) : null}

          {top.name === 'downloads' ? (
            <DownloadsPage
              onBack={back}
              toast={pushToast}
              onPlayLocal={(path) =>
                push({
                  name: 'player',
                  ctx: {
                    siteKey: 'local',
                    vodId: path,
                    vodName: path.split(/[\\/]/).pop() ?? '本地视频',
                    episodeName: '',
                    // 同上：按内核选协议，否则内置内核打不开本地文件
                    episodeUrl: localUrlForEngine(path, getPlayerEngine()),
                  },
                })
              }
            />
          ) : null}

          {top.name === 'pan' ? (
            <PanPage onBack={back} toast={pushToast} />
          ) : null}

          {top.name === 'subs' ? (
            <SubsPage onBack={back} onGotoVod={() => goNav('vod')} toast={pushToast} />
          ) : null}

          {/* 搜索结果独立成页：左栏站点、右栏片源。
              不放侧边导航，因为它是从首页搜索进入的临时态。 */}
          {top.name === 'search' ? (
            <SearchPage
              initialKeyword={top.keyword}
              searchAll={top.scopeAll === true}
              onBack={back}
              onOpenItem={(siteKey, item) => push({ name: 'detail', siteKey, item })}
              toast={pushToast}
            />
          ) : null}

          {top.name === 'settings' ? <SettingsPage onBack={back} toast={pushToast} /> : null}

          {top.name === 'detail' ? (
            <DetailPage
              siteKey={top.siteKey}
              item={top.item}
              onBack={back}
              onPlayed={(ctx) => push({ name: 'player', ctx })}
              onOpenDetail={(sk, it) => push({ name: 'detail', siteKey: sk, item: it })}
              // 2026-12-23：搜索结果页必须跟随「当前订阅」，不再强制跨全部订阅
              onSearchOther={(kw) => push({ name: 'search', keyword: kw })}
              toast={pushToast}
            />
          ) : null}
        </main>
      </div>
      <ToastLayer items={toasts} />
    </NavProvider>
  )
}

export type { ToastItem }
