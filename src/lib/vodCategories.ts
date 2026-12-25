// vodCategories.ts — 把站点返回的「真实分类」按名称归到父分类下（父子两级）。
//
// ## 为什么需要
//
// TVBox 站点 homeContent 的 `class` 是一张**扁平**列表：
//
//   电影、动作片、喜剧片、爱情片、科幻片、电视剧、国产剧、韩剧、综艺、大陆综艺、动漫、国产动漫…
//
// 点播页原来把这一整排原样铺出来：几十个标签横向滚动，大类和小类混在一起，
// 用户既看不出层级，也很难快速找到想看的细分类型。
//
// 现在按名称把同一类的细分类归到父分类下：
//   - 第一行只显示父分类：推荐、电影、电视剧、综艺、动漫、纪录片、短剧…
//   - 子分类默认隐藏；点父分类后，才在第二行展开该父分类下的子分类
//   - 点具体子分类才真正切换分类内容
//
// 全部依据站点真实返回的分类名，不臆造分类；无法归类的分类单独成组
// （以它自己的名字作父分类，直接点击即可）。

export interface SiteCategoryLike {
  id: string
  name: string
}

export interface CategoryGroup {
  /** 稳定的父分类 key（内部用，不显示） */
  key: string
  /** 父分类显示名（如「电影」「电视剧」） */
  label: string
  /** 该父分类下的子分类（保持源返回顺序） */
  children: SiteCategoryLike[]
}

/** 父分类的固定展示顺序 */
const PARENT_ORDER = ['电影', '电视剧', '综艺', '动漫', '纪录片', '短剧', '体育', '音乐', '其他']

/** 名称 → 父分类 的判定规则（按顺序匹配，先命中者胜）。 */
function parentOf(name: string): string {
  const n = (name || '').trim()
  if (!n) return '其他'

  // ── 短剧：优先判定（避免「短剧」被「剧」抢走）──
  if (n.includes('短剧') || n.includes('爽剧')) return '短剧'

  // ── 纪录片 ──
  if (n.includes('纪录') || n.includes('记录片')) return '纪录片'

  // ── 动漫 / 动画 ──
  if (n.includes('动漫') || n.includes('动画') || n.includes('国漫') || n.includes('番剧')) {
    return '动漫'
  }

  // ── 综艺 ──
  if (n.includes('综艺')) return '综艺'

  // ── 体育 / 音乐 ──
  if (n.includes('体育') || n.includes('篮球') || n.includes('足球') || n.includes('NBA') || n.includes('赛事')) {
    return '体育'
  }
  if (n.includes('音乐') || /^MV/i.test(n)) return '音乐'

  // ── 电影（含「动作片/喜剧片/…」这类细分类）──
  if (n.includes('电影')) return '电影'
  const movieGenre =
    /(动作|喜剧|爱情|科幻|恐怖|剧情|战争|灾难|悬疑|犯罪|奇幻|武侠|古装|歌舞|冒险|惊悚|家庭|历史|短片|同性|音乐|运动|西部|丧尸|伦理|邵氏|纪实)片/.test(
      n,
    )
  if (movieGenre) return '电影'
  if (n === '电影片' || n === '电影') return '电影'

  // ── 电视剧（含「国产剧/港剧/韩剧/欧美剧/连续剧/…」）──
  if (
    n.includes('电视剧') ||
    n.includes('连续剧') ||
    n.includes('剧集') ||
    n.includes('国产剧') ||
    n.includes('大陆剧') ||
    n.includes('内地剧') ||
    n.includes('港剧') ||
    n.includes('香港剧') ||
    n.includes('台湾剧') ||
    n.includes('台剧') ||
    n.includes('港台剧') ||
    n.includes('日剧') ||
    n.includes('日本剧') ||
    n.includes('韩剧') ||
    n.includes('韩国剧') ||
    n.includes('欧美剧') ||
    n.includes('美国剧') ||
    n.includes('英国剧') ||
    n.includes('泰国剧') ||
    n.includes('泰剧') ||
    n.includes('海外剧') ||
    n.includes('新马剧') ||
    n.includes('新加坡剧')
  ) {
    return '电视剧'
  }
  // 兜底：以「剧」结尾的也归到电视剧（如「偶像剧」「言情剧」）
  if (n.endsWith('剧') && n.length <= 6) return '电视剧'

  return '其他'
}

/**
 * 把站点返回的分类列表按名称分组为父 → 子两级。
 *
 * 说明：
 * - 子分类顺序保持源返回顺序；
 * - 同一父分类内若出现重名分类，保留全部（id 可能不同，由调用方用 id+name 做 key）；
 * - 无法归类的分类归入「其他」组（组名显示为「其他」）。
 */
export function groupCategories(cats: readonly SiteCategoryLike[]): CategoryGroup[] {
  const byParent = new Map<string, SiteCategoryLike[]>()
  for (const c of cats) {
    const p = parentOf(c.name)
    const list = byParent.get(p)
    if (list) list.push(c)
    else byParent.set(p, [c])
  }
  const groups: CategoryGroup[] = []
  for (const p of PARENT_ORDER) {
    const children = byParent.get(p)
    if (!children || children.length === 0) continue
    groups.push({
      // 每个父分类一个稳定 key
      key: `grp-${p}`,
      label: p === '其他' ? '其他' : p,
      children,
    })
  }
  return groups
}

/**
 * 判断某分类是否属于某个父分组（用于高亮当前分类所在的分组）。
 */
export function groupHasCategory(group: CategoryGroup, catId: string): boolean {
  return group.children.some((c) => c.id === catId)
}

/**
 * 某分组是否「只有一个子分类且名字和父分类相同」——即父分类本身就是源里的
 * 真实分类（如「纪录片」「短剧」常常直接就是一个分类），点击父分类可直达。
 */
export function directChildOf(group: CategoryGroup): SiteCategoryLike | null {
  if (group.children.length === 1) {
    const c = group.children[0]
    if (c.name.trim() === group.label.trim()) return c
  }
  return null
}
