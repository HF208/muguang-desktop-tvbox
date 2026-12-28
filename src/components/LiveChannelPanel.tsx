// LiveChannelPanel.tsx — 直播播放页控制条「换台」面板。
//
// 只给直播播放使用（由 Player 在 liveFromCtx 为真时渲染），点播不会挂载。
// 数据来自直播页传入的当前可见分组（与订阅过滤后的直播页一致），支持：
//   · 上一台 / 下一台 快速切换（全部频道顺序，首尾循环）
//   · 按分组筛选
//   · 搜索频道名 / 分组名
//   · 点击任意频道换台，当前频道高亮
import { useCallback, useMemo, useState } from 'react'
import { IconLive, IconNext, IconPrev, IconSearch } from './Icons'
import type { LiveChannel, LiveGroup } from '../lib/types'
import './LiveChannelPanel.css'

/** 面板单次最多渲染多少项；上千频道的分组靠搜索/分组筛选，避免一次性铺满 DOM。 */
const MAX_VISIBLE = 240

interface LiveChannelEntry {
  ch: LiveChannel
  groupName: string
}

interface Props {
  groups: LiveGroup[]
  currentId: string
  busy: boolean
  onPick: (ch: LiveChannel) => void
}

export function LiveChannelPanel({ groups, currentId, busy, onPick }: Props) {
  const allChannels = useMemo<LiveChannelEntry[]>(() => {
    const seen = new Set<string>()
    const out: LiveChannelEntry[] = []
    for (const g of groups) {
      for (const c of g.channels) {
        if (seen.has(c.id)) continue
        seen.add(c.id)
        out.push({ ch: c, groupName: g.name })
      }
    }
    return out
  }, [groups])

  const currentIndex = useMemo(
    () => allChannels.findIndex((x) => x.ch.id === currentId),
    [allChannels, currentId],
  )
  const current = currentIndex >= 0 ? allChannels[currentIndex] : null

  const [groupId, setGroupId] = useState<string>(() => current?.ch.groupId ?? '__all__')
  const [query, setQuery] = useState('')
  const [broken, setBroken] = useState<Set<string>>(() => new Set())

  const kw = query.trim().toLowerCase()
  const filtered = useMemo(() => {
    let arr = allChannels
    if (groupId !== '__all__') arr = arr.filter((x) => x.ch.groupId === groupId)
    if (kw) {
      arr = arr.filter(
        (x) =>
          x.ch.name.toLowerCase().includes(kw) || x.groupName.toLowerCase().includes(kw),
      )
    }
    return arr
  }, [allChannels, groupId, kw])

  const visible = filtered.slice(0, MAX_VISIBLE)
  const groupName =
    groupId === '__all__'
      ? '全部分组'
      : groups.find((g) => g.id === groupId)?.name ?? '当前分组'

  const zap = useCallback(
    (delta: -1 | 1) => {
      if (busy || allChannels.length === 0) return
      const len = allChannels.length
      const base = currentIndex >= 0 ? currentIndex : delta > 0 ? -1 : 0
      const idx = (base + delta + len) % len
      onPick(allChannels[idx].ch)
    },
    [allChannels, busy, currentIndex, onPick],
  )

  const groupOptions = useMemo(() => groups.filter((g) => g.channels.length > 0), [groups])

  return (
    <div className="lch">
      <div className="lch__bar">
        <div className="lch__zap">
          <button
            type="button"
            className="lch__zap-btn"
            disabled={busy || allChannels.length <= 1}
            onClick={() => zap(-1)}
            title="上一台（首尾循环）"
          >
            <IconPrev size={14} />
            上一台
          </button>
          <span className="lch__pos" aria-live="polite">
            {busy
              ? '正在换台…'
              : allChannels.length === 0
                ? '暂无频道'
                : currentIndex >= 0
                  ? `${currentIndex + 1} / ${allChannels.length}`
                  : `共 ${allChannels.length} 个频道`}
          </span>
          <button
            type="button"
            className="lch__zap-btn"
            disabled={busy || allChannels.length <= 1}
            onClick={() => zap(1)}
            title="下一台（首尾循环）"
          >
            下一台
            <IconNext size={14} />
          </button>
        </div>

        <div className="lch__filters">
          <label className="lch__search">
            <IconSearch size={15} />
            <input
              type="text"
              value={query}
              onChange={(e) => {
                const v = e.target.value
                // 第一次输入搜索词时把分组放宽到全部，避免只搜当前分组而漏台；
                // 之后用户仍可手动选回某个分组做二次筛选。
                if (v.trim() && !query.trim()) setGroupId('__all__')
                setQuery(v)
              }}
              placeholder="搜索频道或分组…"
              aria-label="搜索频道"
            />
            {query ? (
              <button
                type="button"
                className="lch__clear"
                onClick={() => setQuery('')}
                aria-label="清空搜索"
                title="清空搜索"
              >
                ✕
              </button>
            ) : null}
          </label>
          <select
            className="lch__group"
            value={groupId}
            onChange={(e) => setGroupId(e.target.value)}
            aria-label="按分组筛选频道"
            title="按分组筛选频道"
          >
            <option value="__all__">全部分组 · {allChannels.length}</option>
            {groupOptions.map((g) => (
              <option key={g.id} value={g.id}>
                {g.name} · {g.channels.length}
              </option>
            ))}
          </select>
        </div>

        <div className="lch__summary u-dim">
          {kw ? `搜索「${query.trim()}」 · ${filtered.length} 个频道` : `${groupName} · ${filtered.length} 个频道`}
        </div>
      </div>

      {allChannels.length === 0 ? (
        <div className="lch__hint">当前直播源没有可切换的频道</div>
      ) : filtered.length === 0 ? (
        <div className="lch__hint">没有匹配的频道，换个关键词或分组试试。</div>
      ) : (
        <>
          <div className="lch__grid" role="listbox" aria-label="频道列表">
            {visible.map(({ ch, groupName: gn }) => {
              const isCurrent = ch.id === currentId
              const showImg = Boolean(ch.logo) && !broken.has(ch.id)
              return (
                <button
                  key={ch.id}
                  type="button"
                  role="option"
                  aria-selected={isCurrent}
                  aria-current={isCurrent ? 'true' : undefined}
                  className={['lch__item', isCurrent ? 'is-current' : ''].join(' ')}
                  disabled={busy}
                  onClick={() => onPick(ch)}
                  title={`${ch.name} · ${gn}`}
                >
                  <span className="lch__logo" aria-hidden="true">
                    {showImg ? (
                      <img
                        src={ch.logo}
                        alt=""
                        loading="lazy"
                        draggable={false}
                        onError={() =>
                          setBroken((prev) => {
                            const next = new Set(prev)
                            next.add(ch.id)
                            return next
                          })
                        }
                      />
                    ) : (
                      ch.name.slice(0, 1) || <IconLive size={15} />
                    )}
                  </span>
                  <span className="lch__info">
                    <span className="lch__name">{ch.name}</span>
                    <span className="lch__sub">{gn}</span>
                  </span>
                  {isCurrent ? <span className="lch__now">正在播放</span> : null}
                </button>
              )
            })}
          </div>
          {filtered.length > MAX_VISIBLE ? (
            <div className="lch__more u-dim">
              共 {filtered.length} 个频道，仅显示前 {MAX_VISIBLE} 个；请用搜索或分组缩小范围。
            </div>
          ) : null}
        </>
      )}
    </div>
  )
}
