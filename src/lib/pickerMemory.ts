// pickerMemory.ts — 点播「切换站点」面板右侧列表的自动记忆定位。
//
// ## 为什么需要它
//
// 右侧两类列表都很长：
//   · 在线订阅站点：热门订阅有 150+ 个站点，当前用的/上次选的往往在很下面；
//   · 本地 .py/.js 脚本真实分类：常见 50+ 项，上次进入的栏目可能在底部。
//
// 面板关闭后组件子树被卸载，右侧列表再次打开总是回到顶部，用户每次都得
// 重新滚很久。这里用 localStorage 按视图（订阅 / 本地脚本）分别记住：
//   · 右侧列表的滚动位置 `scrollTop`；
//   · 最近一次选定 / 进入的目标（在线站点 key 或真实分类 id）；
//   · 两个动作的时间戳：用来区分「选完就没再动」和「选完后又在面板里
//     手动滚到别处浏览」，打开时前者定位到目标、后者还原手动滚动位置。
//
// 读写都兜住 localStorage 不可用/配额异常，记忆失败绝不影响面板本身。

/** 单个右侧视图的记忆。 */
export interface PickerViewMemory {
  /** 右侧列表上次的 scrollTop */
  scrollTop: number
  /** 最近选定的在线站点 key，或本地脚本最近进入的真实分类 id */
  lastPick: string
  /** 选定目标的时间戳（毫秒） */
  pickAt: number
  /** 最近一次手动滚动右侧列表的时间戳（毫秒） */
  scrollAt: number
}

const PREFIX = 'muguang.picker.v1.'
const SUB_PREFIX = `${PREFIX}sub.`
const LOCAL_PREFIX = `${PREFIX}local.`
const LAST_LOCAL_KEY = `${PREFIX}lastLocal`

function store(): Storage | null {
  try {
    return window.localStorage
  } catch {
    return null
  }
}

function emptyMemory(): PickerViewMemory {
  return { scrollTop: 0, lastPick: '', pickAt: 0, scrollAt: 0 }
}

function readRecord(storageKey: string): PickerViewMemory {
  const s = store()
  if (!s) return emptyMemory()
  try {
    const raw = s.getItem(storageKey)
    if (!raw) return emptyMemory()
    const v = JSON.parse(raw) as Partial<PickerViewMemory> | null
    if (!v || typeof v !== 'object') return emptyMemory()
    const num = (x: unknown): number =>
      typeof x === 'number' && Number.isFinite(x) && x >= 0 ? x : 0
    return {
      scrollTop: num(v.scrollTop),
      lastPick: typeof v.lastPick === 'string' ? v.lastPick : '',
      pickAt: num(v.pickAt),
      scrollAt: num(v.scrollAt),
    }
  } catch {
    return emptyMemory()
  }
}

function writeRecord(storageKey: string, patch: Partial<PickerViewMemory>): void {
  const s = store()
  if (!s) return
  try {
    const prev = readRecord(storageKey)
    const next: PickerViewMemory = {
      scrollTop: patch.scrollTop ?? prev.scrollTop,
      lastPick: patch.lastPick ?? prev.lastPick,
      pickAt: patch.pickAt ?? prev.pickAt,
      scrollAt: patch.scrollAt ?? prev.scrollAt,
    }
    s.setItem(storageKey, JSON.stringify(next))
  } catch {
    /* 配额满 / 隐私模式：忽略，不影响选择 */
  }
}

function clampScroll(v: number): number {
  return Number.isFinite(v) && v > 0 ? Math.round(v) : 0
}

/** 某个在线订阅的右侧站点列表记忆。 */
export function readSubMemory(subId: string): PickerViewMemory {
  if (!subId) return emptyMemory()
  return readRecord(`${SUB_PREFIX}${subId}`)
}

/** 记住某个在线订阅右侧列表当前滚动位置（手动滚动时调用）。 */
export function rememberSubScroll(subId: string, scrollTop: number): void {
  if (!subId) return
  writeRecord(`${SUB_PREFIX}${subId}`, {
    scrollTop: clampScroll(scrollTop),
    scrollAt: Date.now(),
  })
}

/** 记住某个在线订阅最近选定的站点 key。 */
export function rememberSubPick(subId: string, siteKey: string): void {
  if (!subId || !siteKey) return
  writeRecord(`${SUB_PREFIX}${subId}`, { lastPick: siteKey, pickAt: Date.now() })
}

/** 某个本地 .py/.js 脚本右侧真实分类列表的记忆。 */
export function readLocalMemory(siteKey: string): PickerViewMemory {
  if (!siteKey) return emptyMemory()
  return readRecord(`${LOCAL_PREFIX}${siteKey}`)
}

/** 记住某个本地脚本右侧分类列表当前滚动位置（手动滚动时调用）。 */
export function rememberLocalCatScroll(siteKey: string, scrollTop: number): void {
  if (!siteKey) return
  writeRecord(`${LOCAL_PREFIX}${siteKey}`, {
    scrollTop: clampScroll(scrollTop),
    scrollAt: Date.now(),
  })
}

/** 记住某个本地脚本最近进入的真实分类 id。 */
export function rememberLocalCatPick(siteKey: string, catId: string): void {
  if (!siteKey || !catId) return
  writeRecord(`${LOCAL_PREFIX}${siteKey}`, { lastPick: catId, pickAt: Date.now() })
}

/** 记住最近选中的本地脚本 key（下次打开面板自动定位到它）。 */
export function rememberLocalScript(siteKey: string): void {
  if (!siteKey) return
  const s = store()
  if (!s) return
  try {
    s.setItem(LAST_LOCAL_KEY, siteKey)
  } catch {
    /* 忽略 */
  }
}

/** 上次选中的本地脚本 key；没有记录返回空串。 */
export function lastLocalScript(): string {
  const s = store()
  if (!s) return ''
  try {
    return s.getItem(LAST_LOCAL_KEY) || ''
  } catch {
    return ''
  }
}
