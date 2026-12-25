// SourcePicker.tsx — 订阅 / 站点选择弹窗（左侧订阅、右侧站点）。
//
// ## 为什么需要它
//
// 源站会随时挂掉：实测「快播」订阅的首位站点（某 py 源），
// 它的 API 域名 `44ck.net` 已经彻底无法解析 —— 但脚本本身还能下载、
// `homeContent` 还能返回 8 个分类，只是分类里一条内容都没有。
//
// 自动降级的做法（挨个试直到有内容）在这个场景下很糟：
// - 慢：每个站点冷启动要 2~10s，试 5 个就是几十秒的空白等待
// - 不可控：用户不知道软件在试什么、为什么慢
//
// 所以改成**显式选择**：用户自己点开选择器，看到订阅和站点列表，
// 选哪个就用哪个。挂了就换一个，主动权在人手里。
//
// ## 数据
//
// 订阅来自 `listSubscriptions()`，站点来自 `snapshot()` 并按
// `Site.order`（订阅快照里的原始位置）排序 —— 这样呈现的顺序
// 和订阅作者排的一致。
import { useEffect, useMemo, useRef, useState } from 'react'
import { Focusable } from './Focusable'
import type { Health, Site, Subscription } from '../lib/types'
import './SourcePicker.css'

/**
 * 圆点的含义。之前界面上没有任何说明，用户只看到一排绿/黄圆点，
 * 完全猜不到是什么（会以为是「在线人数」「清晰度」之类）。
 *
 * 特别注意 `slow` 的文案：同一订阅的几十个站点共用**同一个 JVM**，
 * 谁先被点开，谁就替所有人付 4~5 秒冷启动并被判成 Slow，
 * 其余站点随后都是毫秒级。所以「启动较慢」说的是一次启动开销，
 * 不是「这个站点质量差」——用「偏慢」会让人误以为站点有问题。
 */
const HEALTH_TEXT: Record<Health, string> = {
  ok: '正常',
  slow: '启动较慢',
  unknown: '尚未测试',
  dead: '不可用',
}

const HEALTH_TIP: Record<Health, string> = {
  ok: '最近一次执行正常（4 秒内返回）',
  slow: '最近一次执行超过 4 秒。同一订阅的站点共用同一个 JVM，第一个被打开的站点要承担冷启动，因此会显示为偏慢；换一个站点再试通常就正常了',
  unknown: '本次运行还没用过这个站点',
  dead: '最近一次执行失败，连续失败会暂停自动重试',
}

interface SourcePickerProps {
  open: boolean
  subs: Subscription[]
  sites: Site[]
  /** 当前选中的订阅 id */
  activeSubId: string
  /** 当前正在用的站点 key */
  activeSiteKey: string
  onPick: (subId: string, siteKey: string) => void
  onClose: () => void
}

export function SourcePicker({
  open,
  subs,
  sites,
  activeSubId,
  activeSiteKey,
  onPick,
  onClose,
}: SourcePickerProps) {
  // 弹窗内单独维护「左列选中的订阅」，确认后才真正切换点播页
  const [pickedSub, setPickedSub] = useState(activeSubId)
  const boxRef = useRef<HTMLDivElement | null>(null)

  // 每次打开都回到当前订阅
  useEffect(() => {
    if (open) setPickedSub(activeSubId)
  }, [open, activeSubId])

  // ESC 关闭 + 点遮罩关闭
  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        onClose()
      }
    }
    window.addEventListener('keydown', onKey, true)
    return () => window.removeEventListener('keydown', onKey, true)
  }, [open, onClose])

  /** 该订阅下的站点，按快照原始顺序 */
  const sitesOfSub = useMemo(() => {
    if (!pickedSub) return []
    return sites
      // 本地 py/js 脚本源（origin = '__local__'）不属于任何订阅，
      // 始终列在当前订阅站点后面（order 较大），方便随时选择
      .filter((s) => s.origin === pickedSub || s.origin === '__local__')
      .slice()
      .sort((a, b) => a.order - b.order)
  }, [sites, pickedSub])

  const pickedName = subs.find((s) => s.id === pickedSub)?.name || ''

  if (!open) return null

  return (
    <div
      className="picker"
      role="dialog"
      aria-modal="true"
      aria-label="选择片源"
      onMouseDown={(e) => {
        // 点遮罩（而不是弹窗内部）才关闭
        if (!boxRef.current?.contains(e.target as Node)) onClose()
      }}
    >
      <div className="picker__box" ref={boxRef}>
        <header className="picker__head">
          <h2 className="picker__title">选择片源</h2>
          <span className="picker__hint u-dim">
            {pickedName ? `${pickedName} · ${sitesOfSub.length} 个站点` : ''}
          </span>
          <button type="button" className="picker__close" onClick={onClose} aria-label="关闭">
            ✕
          </button>
        </header>

        <div className="picker__body">
          {/* ── 左列：订阅 ── */}
          <aside className="picker__col picker__col--subs">
            <div className="picker__col-head">订阅</div>
            <div className="picker__list">
              {subs.map((s) => (
                <button
                  key={s.id}
                  type="button"
                  className={[
                    'picker__item',
                    s.id === pickedSub ? 'is-on' : '',
                    s.enabled ? '' : 'is-off',
                  ]
                    .filter(Boolean)
                    .join(' ')}
                  onClick={() => setPickedSub(s.id)}
                  title={s.name}
                >
                  <span className="picker__item-name u-ellipsis">{s.name || '未命名'}</span>
                  {!s.enabled ? <span className="picker__tag">停用</span> : null}
                </button>
              ))}
            </div>
          </aside>

          {/* ── 右列：站点 ── */}
          <section className="picker__col picker__col--sites">
            <div className="picker__col-head">
              站点
              <span className="picker__col-hint u-dim">点击立即切换</span>
            </div>
            {/* 图例：不解释的话那排圆点等于没意义。
                放在列表上方而不是底部，因为站点多的时候列表要滚很久。 */}
            <div className="picker__legend" aria-label="状态说明">
              {(['ok', 'slow', 'unknown', 'dead'] as Health[]).map((h) => (
                <span key={h} className="picker__legend-item" title={HEALTH_TIP[h]}>
                  <span className={`picker__dot picker__dot--${h}`} aria-hidden="true" />
                  <span className="u-dim">{HEALTH_TEXT[h]}</span>
                </span>
              ))}
            </div>
            <div className="picker__list">
              {sitesOfSub.length === 0 ? (
                <div className="picker__empty u-dim">这个订阅下没有站点</div>
              ) : (
                sitesOfSub.map((s) => {
                  const isCurrent = s.key === activeSiteKey
                  // 跨订阅同名站点会被改名成 `布布#2`：把后缀标出来，
                  // 否则用户只看到两个「布布」却分不清哪个属于当前订阅
                  const dupSuffix = /#\d+$/.exec(s.key)?.[0] ?? ''
                  return (
                    <Focusable
                      key={s.key}
                      id={`picker-site-${s.key}`}
                      group="picker-sites"
                      className={['picker__site', isCurrent ? 'is-on' : '']
                        .filter(Boolean)
                        .join(' ')}
                      onActivate={() => onPick(pickedSub, s.key)}
                      ariaLabel={s.name}
                    >
                      <span
                        className={`picker__dot picker__dot--${s.health}`}
                        title={HEALTH_TIP[s.health]}
                        aria-label={HEALTH_TEXT[s.health]}
                      />
                      <span className="picker__item-name u-ellipsis">{s.name}</span>
                      {dupSuffix ? (
                        <span className="picker__dup u-dim" title="与其他订阅的站点同名，已自动区分">
                          {dupSuffix}
                        </span>
                      ) : null}
                      <span className="picker__kind u-dim">
                        {s.kind.toUpperCase()}
                      </span>
                      {isCurrent ? <span className="picker__tag">当前</span> : null}
                    </Focusable>
                  )
                })
              )}
            </div>
          </section>
        </div>
      </div>
    </div>
  )
}
