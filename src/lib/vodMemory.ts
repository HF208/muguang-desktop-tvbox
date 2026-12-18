// vodMemory.ts — 点播页「浏览位置」记忆。
//
// ## 要解决的问题
//
// 用户在某个站点的某个分类里翻到第 20 页，点开一部片的详情，看完返回，
// 期望**还在原来那一批海报里、焦点还落在刚才那部片上**。
//
// 但 `App.tsx` 的路由是「视图栈」：
//
// ```tsx
// {top.name === 'vod' ? <VodPage …/> : null}
// {top.name === 'detail' ? <DetailPage …/> : null}
// ```
//
// 进详情页时 `top.name` 变成 `detail`，VodPage **整个被卸载**，
// 所有 state（站点/分类/页码/列表/滚动位置）全部丢失。返回时重新挂载，
// 于是：① 回到订阅的第一个站点 ② 回到第一个分类 ③ 滚到顶部。
//
// 已有的焦点记忆（`useSpatialNav` 的 `memoryRef`）只能记「焦点 id」，
// 它救不了这个场景：返回时列表还没加载完，那张卡片根本不在 DOM 里，
// 恢复焦点时找不到元素，只能落到第一个可聚焦项（也就是顶部）。
//
// ## 方案
//
// 把「浏览位置」按 **站点 + 分类** 为键记下来，包含：
//   - `cat`    当前分类 id（`__home__` 表示「推荐」）
//   - `page`   当前页码
//   - `scroll` 滚动容器的 scrollTop
//   - `itemId` 最后点开的那部片的 id（用来精确定位焦点）
//
// 存在 `sessionStorage` 而不是 `localStorage`：
// 这是「本次会话内的浏览连续性」，不是长期偏好。重启应用后回到第一页
// 是合理的，也能避免用户忘了自己上次停在第 40 页、下次进来一片空白。
//
// 另外 `itemId` 单独记一份「最近点开的片」，这样即使分类没变、
// 只是从详情返回，也能精准落回那一部。
import type { Item } from './types'

/** 「推荐」分类的伪 id，与 Vod.tsx 的 HOME_CAT 保持一致。 */
const HOME_CAT = '__home__'

const KEY_PREFIX = 'muguang.vod.memory.'

/** 单个站点+分类下的浏览位置。 */
export interface VodPosition {
  /** 分类 id（`__home__` = 推荐） */
  cat: string
  /** 页码（推荐分类恒为 1） */
  page: number
  /** 滚动容器 scrollTop */
  scroll: number
  /** 最后点开的那部片 id —— 恢复时优先把焦点落在它上面 */
  itemId?: string
  /** 最后点开那部片的列表下标。itemId 找不到时用它兜底定位 */
  index?: number
  /** 该分类的列表快照（用于返回时先渲染出内容再静默刷新） */
  items?: Item[]
  /** 是否还有下一页（快照恢复时一起还原） */
  hasNext?: boolean
  /** 记录时间，用于过期判断 */
  at: number
}

/** 快照最多存多少条，避免 sessionStorage 被塞爆。 */
const MAX_ITEMS = 60
/** 一个分类下最多缓存多少条目（源站一页通常 20~30） */
const MAX_SNAPSHOT = 120
/** 快照多久后算过期（毫秒）。过期只是不再信任列表内容，位置仍然可用。 */
const SNAPSHOT_TTL = 30 * 60_000

function keyOf(siteKey: string, cat: string): string {
  return `${KEY_PREFIX}${siteKey}::${cat}`
}

function store(): Storage | null {
  try {
    // sessionStorage 在极少数环境（隐私模式）会抛异常，统一兜住
    return window.sessionStorage
  } catch {
    return null
  }
}

/** 读某个站点+分类的浏览位置。 */
export function readPosition(siteKey: string, cat: string): VodPosition | null {
  const s = store()
  if (!s || !siteKey) return null
  try {
    const raw = s.getItem(keyOf(siteKey, cat))
    if (!raw) return null
    const v = JSON.parse(raw) as VodPosition
    if (!v || typeof v !== 'object') return null
    if (typeof v.page !== 'number' || typeof v.scroll !== 'number') return null
    return v
  } catch {
    return null
  }
}

/**
 * 写浏览位置。
 *
 * `patch` 会和已有记录合并 —— 调用方通常只知道自己关心的那几项
 * （滚动的只管 scroll，点卡片的只管 itemId），不该要求它写全字段。
 */
export function savePosition(
  siteKey: string,
  cat: string,
  patch: Partial<VodPosition>,
): void {
  const s = store()
  if (!s || !siteKey || !cat) return
  try {
    const prev = readPosition(siteKey, cat)
    const next: VodPosition = {
      cat,
      page: patch.page ?? prev?.page ?? 1,
      scroll: patch.scroll ?? prev?.scroll ?? 0,
      itemId: patch.itemId ?? prev?.itemId,
      index: patch.index ?? prev?.index,
      items: patch.items ?? prev?.items,
      hasNext: patch.hasNext ?? prev?.hasNext,
      at: Date.now(),
    }
    // 列表快照截断，防止单条记录过大（源站偶有几百条的分类）
    if (next.items && next.items.length > MAX_SNAPSHOT) {
      next.items = next.items.slice(0, MAX_SNAPSHOT)
    }
    s.setItem(keyOf(siteKey, cat), JSON.stringify(next))
    pruneIfNeeded(s)
  } catch {
    // 配额满（QuotaExceededError）时静默放弃：位置记忆是增强项，
    // 不该因为存不下就影响浏览本身。
  }
}

/** 该分类的快照是否还新鲜（可作为首屏内容直接渲染）。 */
export function snapshotUsable(p: VodPosition | null): boolean {
  if (!p || !p.items || p.items.length === 0) return false
  return Date.now() - (p.at || 0) < SNAPSHOT_TTL
}

/** 条目数超限时，按记录时间淘汰最旧的。 */
function pruneIfNeeded(s: Storage): void {
  const keys: { k: string; at: number }[] = []
  for (let i = 0; i < s.length; i += 1) {
    const k = s.key(i)
    if (!k || !k.startsWith(KEY_PREFIX)) continue
    let at = 0
    try {
      const v = JSON.parse(s.getItem(k) || '{}') as VodPosition
      at = typeof v.at === 'number' ? v.at : 0
    } catch {
      at = 0
    }
    keys.push({ k, at })
  }
  if (keys.length <= MAX_ITEMS) return
  keys.sort((a, b) => a.at - b.at)
  for (const { k } of keys.slice(0, keys.length - MAX_ITEMS)) {
    s.removeItem(k)
  }
}

/** 清掉某个站点的全部记忆（换站点时可选调用）。 */
export function clearSite(siteKey: string): void {
  const s = store()
  if (!s || !siteKey) return
  const prefix = `${KEY_PREFIX}${siteKey}::`
  const doomed: string[] = []
  for (let i = 0; i < s.length; i += 1) {
    const k = s.key(i)
    if (k && k.startsWith(prefix)) doomed.push(k)
  }
  for (const k of doomed) s.removeItem(k)
}

export { HOME_CAT }

/** 该站点下所有分类的记忆摘要（给「挑最近一条」用）。 */
export function listPositions(siteKey: string): VodPosition[] {
  const s = store()
  if (!s || !siteKey) return []
  const prefix = `${KEY_PREFIX}${siteKey}::`
  const out: VodPosition[] = []
  for (let i = 0; i < s.length; i += 1) {
    const k = s.key(i)
    if (!k || !k.startsWith(prefix)) continue
    try {
      const v = JSON.parse(s.getItem(k) || 'null') as VodPosition | null
      if (v && typeof v.page === 'number') out.push(v)
    } catch {
      // 坏记录直接忽略
    }
  }
  return out
}

/**
 * 找出该站点**最近访问**的那一条位置记录。
 *
 * 返回站点时应该回到用户离开时的那一屏，而不是「第一个分类」。
 * 同时只接受快照仍新鲜的记录 —— 过期快照里的条目可能已经下架，
 * 拿它当首屏内容会点到失效链接。
 */
export function pickRemembered(siteKey: string): VodPosition | null {
  const all = listPositions(siteKey).filter(
    (p) => snapshotUsable(p) && p.cat,
  )
  if (all.length === 0) return null
  all.sort((a, b) => (b.at || 0) - (a.at || 0))
  return all[0]
}

/**
 * 记住「某个订阅上次用的是哪个站点」。
 *
 * ## 为什么需要
 *
 * 订阅里站点的可用性会变（域名过期、接口限流）。如果每次都从订阅的
 * 第一个站点开始试，用户上次好不容易挑到的那个能用的站点，这次又得
 * 重新找一遍。记下来之后，回到同一订阅就直接用它。
 */
const SITE_KEY_PREFIX = 'muguang.vod.site.'

export function rememberSite(subId: string, siteKey: string): void {
  const s = store()
  if (!s || !subId || !siteKey) return
  try {
    s.setItem(`${SITE_KEY_PREFIX}${subId}`, siteKey)
  } catch {
    // 存不下就算了，不影响浏览
  }
}

/** 取该订阅上次使用的站点；没有记录返回空串。 */
export function lastSiteOf(subId: string): string {
  const s = store()
  if (!s || !subId) return ''
  try {
    return s.getItem(`${SITE_KEY_PREFIX}${subId}`) || ''
  } catch {
    return ''
  }
}
