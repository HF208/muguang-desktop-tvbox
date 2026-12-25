// vodCategories.ts — 把站点返回的「真实分类」整理成父子两级。
//
// ## 为什么不再「按名字强制归类」
//
// TVBox 站点 homeContent 的 `class` 是一张扁平列表，但不同站点给的粒度并不一样：
//
//   A. 有的站点给的是「父分类 + 子分类」：
//        电影、动作片、喜剧片、电视剧、国产剧、韩剧、综艺、大陆综艺、动漫、国产动漫…
//      这里的「电影 / 电视剧 / 综艺 / 动漫」本身就是站点真实分类（有 type_id、能点开），
//      后面那些才是挂在它们下面的细分类型。
//
//   B. 有的站点只给子分类，根本没有父分类。比如某站点只返回：
//        一类、二类、三类、四类、五类、六类、动漫剧情、七类
//      它没有「动漫」这个分类；「动漫剧情」只是名字里带「动漫」二字的独立栏目。
//      这类站点如果按名字硬套一个「动漫」父分类，就会出现点不动的假父级，
//      真正的分类反而被塞进「其他」里藏起来。
//
// ## 现在的规则
//
// 1. 只有站点的分类列表里**真实存在**父分类条目（如「电影」）时，才把它当作父分类；
// 2. 父分类下只收真正以「细分类命名」出现的子分类（动作片 / 国产剧 / 大陆综艺 / 国产动漫…）；
// 3. 没有真实父分类的站点：站点返回哪些分类就原样平铺哪些分类，一个不少、一个不改名；
// 4. 不存在的「其他」分组不再生成 —— 无法归入任何真实父分类的条目本身就是一级标签。
//
// 每个一级标签都对应站点真实返回的一条分类（以它自己的 id 切分类），绝不臆造。

export interface SiteCategoryLike {
  id: string
  name: string
}

export interface CategoryGroup {
  /** 稳定且唯一的标签 key（内部用，不显示） */
  key: string
  /** 一级标签显示名：始终是站点真实分类的原名，不翻译、不改名 */
  label: string
  /**
   * 这一行对应的站点真实分类。
   * - 有子分类时：它是站点自己给出的父分类（点击切到父分类并展开子分类）；
   * - 没有子分类时：它就是一个普通的独立分类（点击直接切过去）。
   */
  parent: SiteCategoryLike
  /** 挂在该父分类下的子分类（保持源返回顺序）；平铺的独立分类为空数组 */
  children: SiteCategoryLike[]
}

/** 允许作为父分类的「家族」：family 内部用，name 是父分类真实名字的别名（首个优先）。 */
const PARENT_FAMILIES: ReadonlyArray<{ family: string; names: readonly string[] }> = [
  // 「电影」是电影类父级；「最新电影」「豆瓣电影Top250」这类独立栏目不算。
  { family: 'movie', names: ['电影'] },
  // 不同站点对电视剧父级的叫法：电视剧 / 连续剧 / 剧集。
  { family: 'drama', names: ['电视剧', '连续剧', '剧集'] },
  { family: 'variety', names: ['综艺'] },
  // 番剧是动漫父级的常见别名（如站点只写「番剧」而下面有「国产动漫」等）。
  { family: 'anime', names: ['动漫', '番剧'] },
]

/**
 * 电影细分类：动作片 / 喜剧片 / 科幻片 / 剧情片…
 * 必须整名匹配「xx片」，避免把「微电影」「系列电影」「纪录片」这类独立栏目错当成子分类。
 */
const MOVIE_GENRE_RE =
  /^(动作|喜剧|爱情|科幻|恐怖|剧情|战争|灾难|悬疑|犯罪|奇幻|武侠|古装|歌舞|冒险|惊悚|家庭|历史|短片|同性|伦理|邵氏|纪实|音乐|运动|西部|丧尸)片$/

/**
 * 电视剧细分类：地区 + 剧（国产剧 / 港剧 / 韩剧 / 欧美剧 / 日本剧…）。
 * 必须整名匹配，不能写成「以剧结尾」——「漫剧」「短剧」「热播剧」都是独立分类。
 */
const DRAMA_REGION_RE =
  /^(国产|大陆|内地|香港|港|台湾|台|港台|日本|日|韩国|韩|日韩|欧美|美国|美|英国|英|泰国|泰|海外|新马|新加坡|俄罗斯|法国|德国|印度|西班牙|土耳其|墨西哥|其他|其它)(剧|电视剧)$/

/**
 * 判断一个分类名是否是「明确的细分类」；返回它所属的家族，否则 null。
 *
 * 只认命名上明确属于某类的细分类，宁可少归类也不乱归类：
 * 认不出来的分类会作为独立一级标签平铺展示，不会消失。
 */
function familyOfChild(name: string): string | null {
  const n = (name || '').trim()
  if (!n) return null
  // 父分类的别名本身（电影/电视剧/连续剧/剧集/综艺/动漫/番剧…）只能当一级标签，
  // 不能再被当成某个父分类的子分类（防止同名栏目被吞进 children）。
  if (PARENT_FAMILIES.some((f) => f.names.includes(n))) return null
  if (MOVIE_GENRE_RE.test(n)) return 'movie'
  if (DRAMA_REGION_RE.test(n)) return 'drama'
  // 大陆综艺 / 港台综艺 / 日韩综艺…（「综艺」本身上面已排除）
  if (n.includes('综艺')) return 'variety'
  // 国产动漫 / 日韩动漫 / 欧美动漫 / 香港动漫…（或独立的「动画片」栏目）。
  // 只认「[地区]动漫」这种整名，避免把「动漫剧情」这类独立栏目吞掉。
  if (/^(国产|大陆|内地|港台|香港|台湾|日本|日韩|韩国|欧美|美国|海外|其他|其它)?(动漫|动画片)$/.test(n)) {
    return 'anime'
  }
  return null
}

/**
 * 把站点返回的分类列表整理为可渲染的一级标签。
 *
 * - 有真实父分类的家族：父分类成为一级标签（带 children），其细分类收进 children；
 * - 其余分类：各自成为一个独立一级标签（children 为空），顺序与源返回一致；
 * - 父分类必须有非空 id 才具备分组资格；否则它和它的细分类都按平铺处理；
 * - 子分类顺序、分类原名、重名条目全部保留（调用方用带下标的 key 区分）。
 */
export function groupCategories(cats: readonly SiteCategoryLike[]): CategoryGroup[] {
  // 1) 找出站点里真实存在、且有可用 id 的父分类（每个家族只选一个）。
  const anchorIndex = new Map<string, number>()
  for (const { family, names } of PARENT_FAMILIES) {
    for (const wanted of names) {
      const idx = cats.findIndex(
        (c) => (c.name || '').trim() === wanted && (c.id || '').trim() !== '',
      )
      if (idx >= 0) {
        anchorIndex.set(family, idx)
        break
      }
    }
  }

  // 2) 先为每个真实父分类建好分组对象，保证子分类无论排在父分类前还是后都能挂上。
  const groupsByIndex = new Map<number, CategoryGroup>()
  const groupByFamily = new Map<string, CategoryGroup>()
  for (const [family, idx] of anchorIndex) {
    const parent = cats[idx]
    const group: CategoryGroup = {
      key: `cat-${idx}-${parent.id || parent.name}`,
      label: parent.name.trim() || parent.name,
      parent,
      children: [],
    }
    groupsByIndex.set(idx, group)
    groupByFamily.set(family, group)
  }

  // 3) 按源返回顺序遍历：父分类占一个一级位置；可归属的细分类只进 children；
  //    其余全部作为独立一级标签，原样保留。
  const result: CategoryGroup[] = []
  cats.forEach((c, idx) => {
    const ownGroup = groupsByIndex.get(idx)
    if (ownGroup) {
      result.push(ownGroup)
      return
    }
    const family = familyOfChild(c.name)
    const target = family ? groupByFamily.get(family) : undefined
    if (target) {
      target.children.push(c)
      return
    }
    result.push({
      key: `cat-${idx}-${c.id || c.name}`,
      label: c.name.trim() || c.name,
      parent: c,
      children: [],
    })
  })
  return result
}

/**
 * 当前分类是否属于某个一级标签（父分类本身或它的任意子分类）。
 * 用于一级标签的高亮。
 */
export function groupHasCategory(group: CategoryGroup, catId: string): boolean {
  if (!catId) return false
  return group.parent.id === catId || group.children.some((c) => c.id === catId)
}

/** 某分组是否带子分类（点击一级标签时除了切分类，还要展开/收起子分类行）。 */
export function hasChildCategories(group: CategoryGroup): boolean {
  return group.children.length > 0
}
