// Card.tsx — 点播卡片：大海报 + 片名，评分以红色角标压在左下角。
import { Focusable } from './Focusable'
import { Poster } from './Poster'
import { shortRemarks } from '../lib/types'
import './Card.css'

interface CardProps {
  id: string
  name: string
  pic?: string
  /** 源给的备注，常形如「评分：8.7」「更新至第12集」 */
  remarks?: string
  year?: string
  /**
   * 源给的条目类型（TVBox 的 `vod_tag`）。
   *
   * 网盘类站点（夸克 / UC / 百度 / 123 云盘 …）会返回 `folder` / `file`：
   * `folder` 的条目点了要**进目录**，不是开详情页 —— 详情页对文件夹只会返回 0 集。
   * 这里用它换个「文件夹」角标，让用户一眼看出该点进去。
   */
  tag?: string
  onOpen: () => void
}

/**
 * 从备注里抽出评分数字。
 *
 * ## 为什么不能「见数字就当评分」
 *
 * 源的备注格式高度不统一，实测同一批数据里同时存在：
 *   「评分：8.7」  ← 真评分
 *   「豆瓣8.7」    ← 真评分
 *   「更新至第12集」← 集数
 *   「1」「3」「4」 ← **线路数**（某源在 remarks 里放的就是这个）
 *
 * 原来的规则是「取第一个数字，落在 0~10 就当评分」，于是线路数 1/3/4
 * 被渲染成红底白字的「1 分」「3 分」，一整页海报角上全是这种假评分，
 * 既误导又难看。
 *
 * 现在的判据只有两条，任一满足才算评分：
 *   1. 备注里带评分语义的关键词（评分 / 豆瓣 / score）；
 *   2. 数字带小数部分（`8.7`）—— 线路数、集数都是整数。
 *
 * 代价：某些源直接给裸整数评分（如 `9`）时不再显示。
 * 那种情况下少显示一个角标，好过把线路数当成评分挂在每张海报上。
 */
function scoreOf(remarks?: string): string {
  if (!remarks) return ''
  const t = remarks.trim()
  const m = /(\d+(?:\.\d+)?)/.exec(t)
  if (!m) return ''
  const raw = m[1]
  const hasScoreKeyword = /评分|豆瓣|score/i.test(t)
  const hasFraction = raw.includes('.')
  // 裸整数既没有评分语义也没有小数位 —— 当作线路数/集数，不是评分
  if (!hasScoreKeyword && !hasFraction) return ''
  const n = Number(raw)
  // 0 分（新片未开分）不显示，避免一排 0.0
  return n > 0 && n <= 10 ? raw : ''
}

/**
 * 备注是否「本质上只是个评分」。
 *
 * ## 为什么要单独判断
 *
 * 备注 `评分：0` 会被 scoreOf 过滤成空串（0 分不显示），
 * 于是代码回退去渲染 `card__badge` —— 结果**左上角冒出一个「评分：0」**，
 * 而正常评分在左下角，两个位置各显示一种「评分」，看起来像错位。
 *
 * 所以这里先把「纯评分类备注」识别出来：这类备注若拿不到有效分数就
 * 什么都不显示，不再退化成角落里的原始文字。
 */
function isScoreRemark(remarks?: string): boolean {
  if (!remarks) return false
  return /评分|豆瓣|^\s*\d+(?:\.\d+)?\s*$/.test(remarks.trim())
}

export function Card({ id, name, pic, remarks, year, tag, onOpen }: CardProps) {
  /** 网盘源里的「文件夹」条目 */
  const isFolder = tag === 'folder'
  const score = scoreOf(remarks)
  // 纯评分类备注：有分就显示左下角角标，没分（如「评分：0」）就整块不显示
  const showBadge = !score && !isScoreRemark(remarks)
  /**
   * 角标只显示「更新到多少集」。
   *
   * 源给的备注常是一整段排播公告（优酷《疾风劲草》那条 70 多字），
   * 直接贴在卡片角上会溢出成好几行、把海报糊掉。
   * 统一走 shortRemarks 压成「12集全」「更新至第12集」这种短句。
   */
  const badge = shortRemarks(remarks)
  return (
    <Focusable
      id={id}
      group="grid"
      className={isFolder ? 'card card--folder' : 'card'}
      onActivate={onOpen}
      ariaLabel={isFolder ? `${name}（文件夹）` : name}
    >
      <div className="card__poster">
        <Poster src={pic} name={name} />
        {/* 文件夹：网盘源的文件夹没有自己的封面，源给的是一张通用图，
            光看海报分不清「能进」还是「能播」，这里补一个明确角标。 */}
        {isFolder ? (
          <span className="card__folder" aria-hidden="true">
            <span className="card__folder-icon">📁</span>
            <span className="card__folder-text">文件夹</span>
          </span>
        ) : null}
        {/* 评分：统一压在**左下角**红底白字，全站位置一致。
            带上「评分」两个字，避免用户把红底数字误认成集数/序号
            （之前只有「8.3」一个数字，含义并不自明）。 */}
        {!isFolder && score ? (
          <span className="card__score">
            <span className="card__score-label">评分</span>
            {score}
          </span>
        ) : null}
        {/* 非评分类备注（更新至xx集）放顶部，不和评分抢位置 */}
        {!isFolder && showBadge && badge ? <span className="card__badge">{badge}</span> : null}
      </div>
      <div className="card__meta">
        <span className="card__name u-ellipsis" title={name}>
          {name}
        </span>
        {year ? <span className="card__year u-dim">{year}</span> : null}
      </div>
    </Focusable>
  )
}
