// TopBar.tsx — 顶栏：返回/标题、搜索框（带联想与历史）、右侧日期时钟。
//
// ## 搜索框的联想与记忆
//
// 这个搜索框是**全站唯一**的（点播页、直播页都不再各挂一个，避免用户
// 不知道该用哪个）。因此它承担三件事：
//
// 1. **实时联想**：输入时从两个来源合并候选
//    - 历史词（本地记忆，最近的在前，优先展示）
//    - 片名库（首页豆瓣榜单拿到的片名，用 `suggestions` 传入）
// 2. **历史记录**：聚焦时立刻展示最近搜过的词，方便一键复搜
// 3. **键盘操作**：↑↓ 选择、Enter 确认、Esc 收起，全程不用鼠标
//
// 选中联想项的行为是「用这个词去搜」，而不是「跳到某个具体条目」——
// 搜索词才是用户此刻的意图；想看某部片直接点海报更直接。
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { IconBack, IconSearch } from './Icons'
import {
  clearSearchHistory,
  getSearchHistory,
  pushSearchHistory,
  removeSearchHistory,
} from '../lib/searchHistory'
import './TopBar.css'

interface TopBarProps {
  title: string
  /** 是否显示返回按钮（非首页时为 true） */
  showBack?: boolean
  onBack?: () => void
  onSearch?: (key: string) => void
  /** 滚动后启用毛玻璃 */
  scrolled?: boolean
  right?: React.ReactNode
  /** 片名联想库（如首页拿到的豆瓣榜单片名） */
  suggestions?: string[]
}

function clockText(): string {
  const d = new Date()
  const p = (n: number) => String(n).padStart(2, '0')
  return `${p(d.getHours())}:${p(d.getMinutes())}`
}

const WEEK = ['周日', '周一', '周二', '周三', '周四', '周五', '周六']

/** `2026年12月5日 · 周六` */
function dateText(): string {
  const d = new Date()
  return `${d.getFullYear()}年${d.getMonth() + 1}月${d.getDate()}日 · ${WEEK[d.getDay()]}`
}

/** 联想候选上限，太多会盖住半个屏幕 */
const MAX_SUGGEST = 8

export function TopBar({
  title,
  showBack,
  onBack,
  onSearch,
  scrolled,
  right,
  suggestions = [],
}: TopBarProps) {
  const [key, setKey] = useState('')
  const [now, setNow] = useState(clockText)
  const [today, setToday] = useState(dateText)

  /** 下拉是否展开 */
  const [open, setOpen] = useState(false)
  /** 键盘高亮的下标，-1 表示没有选中项 */
  const [active, setActive] = useState(-1)
  /** 本地历史（聚焦时刷新，保证显示最新） */
  const [history, setHistory] = useState<string[]>(() => getSearchHistory())

  const boxRef = useRef<HTMLDivElement | null>(null)
  const inputRef = useRef<HTMLInputElement | null>(null)

  useEffect(() => {
    const tick = () => {
      setNow(clockText())
      setToday(dateText())
    }
    // 30s 一次：分钟级显示够用，同时保证跨日（含 0 点）能在半分钟内更新
    const t = window.setInterval(tick, 30_000)
    return () => window.clearInterval(t)
  }, [])

  /** 点击外部收起下拉 */
  useEffect(() => {
    if (!open) return
    const onDoc = (e: MouseEvent) => {
      if (!boxRef.current?.contains(e.target as Node)) setOpen(false)
    }
    document.addEventListener('mousedown', onDoc)
    return () => document.removeEventListener('mousedown', onDoc)
  }, [open])

  /**
   * 合并候选：
   * 输入为空 → 只给历史；
   * 有输入 → 历史里包含该词的 + 片名库里包含该词的，历史优先、去重。
   */
  const items = useMemo(() => {
    const q = key.trim().toLowerCase()
    const out: string[] = []
    const seen = new Set<string>()

    const push = (w: string) => {
      const t = w.trim()
      if (!t) return
      const k = t.toLowerCase()
      if (seen.has(k)) return
      seen.add(k)
      out.push(t)
    }

    if (!q) {
      history.slice(0, MAX_SUGGEST).forEach(push)
      return out
    }

    // 1) 历史优先：用户搜过的词是最强信号
    for (const h of history) {
      if (h.toLowerCase().includes(q)) push(h)
      if (out.length >= MAX_SUGGEST) return out
    }
    // 2) 再用片名库补齐
    for (const s of suggestions) {
      if (s.toLowerCase().includes(q)) push(s)
      if (out.length >= MAX_SUGGEST) return out
    }
    return out
  }, [key, history, suggestions])

  const doSearch = useCallback(
    (word: string) => {
      const w = word.trim()
      if (!w) return
      pushSearchHistory(w)
      setHistory(getSearchHistory())
      setKey(w)
      setOpen(false)
      setActive(-1)
      onSearch?.(w)
      // 搜完把焦点还给输入框，方便连续改词
      inputRef.current?.blur()
    },
    [onSearch],
  )

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'ArrowDown') {
      e.preventDefault()
      if (!open) {
        setOpen(true)
        return
      }
      setActive((i) => (items.length === 0 ? -1 : (i + 1) % items.length))
      return
    }
    if (e.key === 'ArrowUp') {
      e.preventDefault()
      if (!open) return
      setActive((i) => (items.length === 0 ? -1 : (i - 1 + items.length) % items.length))
      return
    }
    if (e.key === 'Escape') {
      // Esc 先收下拉，再交还给全局（全局用它返回上一页）
      if (open) {
        e.preventDefault()
        e.stopPropagation()
        setOpen(false)
        setActive(-1)
      }
      return
    }
    if (e.key === 'Enter') {
      e.preventDefault()
      // 有高亮项就搜高亮项，否则搜当前输入
      const picked = active >= 0 ? items[active] : key
      if (picked) doSearch(picked)
    }
  }

  return (
    <header className={['topbar', scrolled ? 'topbar--solid' : ''].filter(Boolean).join(' ')}>
      {/* 左侧：返回 + 标题 + 搜索框 */}
      <div className="topbar__left">
        {showBack ? (
          <button
            type="button"
            className="topbar__back"
            onClick={onBack}
            aria-label="返回"
            title="返回 (Esc)"
          >
            <IconBack size={22} />
          </button>
        ) : null}
        {title ? <span className="topbar__title u-ellipsis">{title}</span> : null}

        {onSearch ? (
          <div className="topbar__search" ref={boxRef}>
            <IconSearch size={18} />
            <input
              ref={inputRef}
              className="topbar__input"
              value={key}
              placeholder="搜索影片、剧集…"
              onChange={(e) => {
                setKey(e.target.value)
                setOpen(true)
                setActive(-1)
              }}
              onFocus={() => {
                // 聚焦即刷新历史：别的地方可能刚加过词
                setHistory(getSearchHistory())
                setOpen(true)
              }}
              onKeyDown={onKeyDown}
              aria-label="搜索"
              autoComplete="off"
            />

            {/* 下拉：历史 + 联想 */}
            {open && items.length > 0 ? (
              <div className="topbar__panel" role="listbox">
                {!key.trim() ? (
                  <div className="topbar__panel-head">
                    <span>搜索历史</span>
                    <button
                      type="button"
                      className="topbar__panel-clear"
                      // 阻止 mousedown 抢走输入框焦点
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => {
                        clearSearchHistory()
                        setHistory([])
                      }}
                    >
                      清空
                    </button>
                  </div>
                ) : null}

                {items.map((w, i) => {
                  const isHist = history.includes(w)
                  return (
                    <div
                      key={w}
                      role="option"
                      aria-selected={i === active}
                      className={`topbar__item ${i === active ? 'is-active' : ''}`}
                      // mousedown 比 click 早，阻止它才能保住输入框焦点
                      onMouseDown={(e) => e.preventDefault()}
                      onMouseEnter={() => setActive(i)}
                      onClick={() => doSearch(w)}
                    >
                      <span className="topbar__item-icon" aria-hidden="true">
                        {isHist ? '⏱' : '🔍'}
                      </span>
                      <span className="topbar__item-text u-ellipsis">{w}</span>
                      {isHist ? (
                        <button
                          type="button"
                          className="topbar__item-del"
                          title="删除这条记录"
                          aria-label={`删除 ${w}`}
                          onMouseDown={(e) => e.preventDefault()}
                          onClick={(e) => {
                            e.stopPropagation()
                            removeSearchHistory(w)
                            const next = getSearchHistory()
                            setHistory(next)
                            if (next.length === 0 && !key.trim()) setOpen(false)
                          }}
                        >
                          ×
                        </button>
                      ) : null}
                    </div>
                  )
                })}
              </div>
            ) : null}
          </div>
        ) : null}
      </div>

      <div className="topbar__right">
        {right}
        {/* 日期·星期 在左、时间在右：时间视觉更重，靠右收边更稳 */}
        <div className="topbar__datetime">
          <span className="topbar__date u-dim">{today}</span>
          <span className="topbar__clock">{now}</span>
        </div>
      </div>
    </header>
  )
}
