// favorites.ts — 本地收藏夹。
//
// ## 为什么存在前端而不是后端
//
// 收藏是**纯用户偏好**：只是一串「我关注哪些片」的记录，
// 不参与源解析、不需要跨进程访问，也不该因为换订阅而丢。
// 放 localStorage 最简单：即时、离线可用、不增加 IPC。
// 注意它按**站点 + 片 id** 存，因为 id 只在所属站里唯一
// （豆瓣类站点全是 `msearch:xxx`，跨站会撞车）。
import type { Item } from './types'

const KEY = 'mediahub.favorites.v1'

export interface FavoriteEntry {
  /** 站点 key，同一个片在不同站是不同记录 */
  siteKey: string
  /** 站点内 id */
  id: string
  name: string
  pic?: string
  remarks?: string
  /** 收藏时间，列表按它倒序 */
  savedAt: number
}

/** 收藏条目的唯一标识 */
export const favKeyOf = (siteKey: string, id: string) => `${siteKey}\u0000${id}`

function readAll(): FavoriteEntry[] {
  try {
    const raw = localStorage.getItem(KEY)
    if (!raw) return []
    const v: unknown = JSON.parse(raw)
    if (!Array.isArray(v)) return []
    return v.filter(
      (x): x is FavoriteEntry =>
        !!x && typeof x === 'object' && typeof (x as FavoriteEntry).id === 'string',
    )
  } catch {
    // localStorage 不可用 / 数据损坏时按空处理，不影响正常浏览
    return []
  }
}

function writeAll(list: FavoriteEntry[]): void {
  try {
    localStorage.setItem(KEY, JSON.stringify(list))
  } catch {
    /* 隐私模式下可能不可写，静默忽略 */
  }
}

/** 列出全部收藏（最新在前）。 */
export const listFavorites = (): FavoriteEntry[] =>
  readAll().sort((a, b) => b.savedAt - a.savedAt)

/** 是否已收藏 */
export const isFavorite = (siteKey: string, id: string): boolean => {
  const k = favKeyOf(siteKey, id)
  return readAll().some((x) => favKeyOf(x.siteKey, x.id) === k)
}

/** 加入收藏；已存在则原样返回 false（不重复写入）。 */
export const addFavorite = (siteKey: string, item: Item): boolean => {
  const list = readAll()
  const k = favKeyOf(siteKey, item.id)
  if (list.some((x) => favKeyOf(x.siteKey, x.id) === k)) return false
  list.push({
    siteKey,
    id: item.id,
    name: item.name,
    pic: item.pic,
    remarks: item.remarks,
    savedAt: Date.now(),
  })
  writeAll(list)
  return true
}

/** 取消收藏，返回是否真的删掉了。 */
export const removeFavorite = (siteKey: string, id: string): boolean => {
  const list = readAll()
  const k = favKeyOf(siteKey, id)
  const next = list.filter((x) => favKeyOf(x.siteKey, x.id) !== k)
  if (next.length === list.length) return false
  writeAll(next)
  return true
}

/** 切换收藏，返回切换后的状态（true = 已收藏）。 */
export const toggleFavorite = (siteKey: string, item: Item): boolean => {
  if (isFavorite(siteKey, item.id)) {
    removeFavorite(siteKey, item.id)
    return false
  }
  addFavorite(siteKey, item)
  return true
}

/** 收藏数量（侧栏角标可用）。 */
export const favoriteCount = (): number => readAll().length
