// searchHistory.ts — 搜索关键词的本地记忆。
//
// 为什么不用后端 `history`：那个模块存的是「播放进度」（siteKey + vodId +
// 时长 + 位置），结构和语义都不一样。搜索词只需要一个有序字符串列表，
// 用 localStorage 最直接，也不需要跨进程通信。
//
// 规则：
// - 最多保留 MAX 条，重复词上浮到最前（最近用过的在最上面）
// - 空词/纯空白不记
// - 读取时做一次清洗，避免历史遗留的脏数据（空白项、超长项）影响联想
const STORAGE_KEY = 'mediahub.search.history.v1'
const MAX = 12
/** 单个词最长保留长度，过长的多半是误粘贴 */
const MAX_LEN = 60

function safeRead(): string[] {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (!raw) return []
    const arr = JSON.parse(raw)
    if (!Array.isArray(arr)) return []
    return arr
      .filter((x): x is string => typeof x === 'string')
      .map((x) => x.trim())
      .filter((x) => x.length > 0 && x.length <= MAX_LEN)
      .slice(0, MAX)
  } catch {
    // 存储损坏时静默降级，不要让搜索框打不开
    return []
  }
}

function safeWrite(list: string[]) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(list))
  } catch {
    // 配额满/隐私模式：记忆功能失效但不影响搜索本身
  }
}

/** 读取全部历史（最近的在前） */
export function getSearchHistory(): string[] {
  return safeRead()
}

/** 记一条搜索词：去重并置顶 */
export function pushSearchHistory(word: string) {
  const w = word.trim()
  if (!w || w.length > MAX_LEN) return
  const list = safeRead().filter((x) => x !== w)
  list.unshift(w)
  safeWrite(list.slice(0, MAX))
}

/** 删一条 */
export function removeSearchHistory(word: string) {
  safeWrite(safeRead().filter((x) => x !== word))
}

/** 清空 */
export function clearSearchHistory() {
  try {
    localStorage.removeItem(STORAGE_KEY)
  } catch {
    /* 忽略 */
  }
}
