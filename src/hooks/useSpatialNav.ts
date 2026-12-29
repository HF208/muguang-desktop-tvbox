// useSpatialNav.ts — 几何 4 向焦点导航引擎：可聚焦注册表 + 方向最近邻 + 焦点永不丢失 + 跨页焦点记忆
import { createContext, useContext, useEffect, useMemo, useRef } from 'react'
import { playerOwnsKeys } from '../lib/keyOwner'

export type NavDirection = 'up' | 'down' | 'left' | 'right'

/** 注册表中的一条可聚焦项 */
export interface FocusableNode {
  id: string
  group: string
  element: HTMLElement
  order: number
  disabled: boolean
  onActivate?: () => void
  /** 注册时所属的 scopeKey。跨页判断焦点是否「属于当前页」要用它 */
  scopeKey: string
}

export interface FocusableRegistration {
  id: string
  group?: string
  element: HTMLElement
  disabled?: boolean
  onActivate?: () => void
}

/** 页面可在“该方向没有邻居”时接管一次滚动，返回 true 表示已处理 */
export type EdgeHandler = (direction: NavDirection) => boolean

export interface SpatialNavApi {
  register: (reg: FocusableRegistration) => () => void
  focus: (id: string) => void
  focusFirst: (group?: string) => void
  move: (direction: NavDirection) => boolean
  activate: () => boolean
  currentId: () => string | null
  setEdgeHandler: (handler: EdgeHandler | null) => void
  setDirectionalLock: (locked: boolean) => void
  reconcile: () => void
}

export const SpatialNavContext = createContext<SpatialNavApi | null>(null)

export function useSpatialNav(): SpatialNavApi {
  const api = useContext(SpatialNavContext)
  if (!api) throw new Error('useSpatialNav 必须在 SpatialNavProvider 内部使用')
  return api
}

export interface SpatialNavOptions {
  /** 当前视图的稳定标识，用于焦点记忆（返回上一页时恢复焦点） */
  scopeKey: string
  /** Backspace / Escape 触发 */
  onBack: () => void
}

/* ------------------------------------------------------------------ */
/* 几何工具                                                            */
/* ------------------------------------------------------------------ */

/** 两段一维区间之间的空隙（重叠时为 0） */
function intervalGap(aStart: number, aEnd: number, bStart: number, bEnd: number): number {
  if (bStart >= aEnd) return bStart - aEnd
  if (bEnd <= aStart) return aStart - bEnd
  return 0
}

/**
 * 方向打分：主干距离 + 3 倍横向漂移惩罚，返回 null 表示该候选不在目标方向。
 * 用“边缘间距”而不是中心距，保证同排/同列的邻居优先于大对角跳跃。
 */
function directionalScore(cur: DOMRect, cand: DOMRect, direction: NavDirection): number | null {
  const curX = cur.left + cur.width / 2
  const curY = cur.top + cur.height / 2
  const candX = cand.left + cand.width / 2
  const candY = cand.top + cand.height / 2
  const EPS = 1

  let primary: number
  let drift: number
  let centerSkew: number

  switch (direction) {
    case 'left':
      if (candX > curX - EPS) return null
      primary = Math.max(0, cur.left - cand.right)
      drift = intervalGap(cur.top, cur.bottom, cand.top, cand.bottom)
      centerSkew = Math.abs(candY - curY)
      break
    case 'right':
      if (candX < curX + EPS) return null
      primary = Math.max(0, cand.left - cur.right)
      drift = intervalGap(cur.top, cur.bottom, cand.top, cand.bottom)
      centerSkew = Math.abs(candY - curY)
      break
    case 'up':
      if (candY > curY - EPS) return null
      primary = Math.max(0, cur.top - cand.bottom)
      drift = intervalGap(cur.left, cur.right, cand.left, cand.right)
      centerSkew = Math.abs(candX - curX)
      break
    case 'down':
    default:
      if (candY < curY + EPS) return null
      primary = Math.max(0, cand.top - cur.bottom)
      drift = intervalGap(cur.left, cur.right, cand.left, cand.right)
      centerSkew = Math.abs(candX - curX)
      break
  }

  return primary + drift * 3 + centerSkew * 0.02
}

const EDITABLE_TAGS = new Set(['INPUT', 'TEXTAREA', 'SELECT'])

function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false
  if (EDITABLE_TAGS.has(target.tagName)) return true
  if (target.isContentEditable) return true
  return target.closest('[data-nav-editable="true"]') !== null
}

function prefersReducedMotion(): boolean {
  return typeof window.matchMedia === 'function' && window.matchMedia('(prefers-reduced-motion: reduce)').matches
}

function directionFromEvent(ev: KeyboardEvent): NavDirection | null {
  switch (ev.key) {
    case 'ArrowUp':
      return 'up'
    case 'ArrowDown':
      return 'down'
    case 'ArrowLeft':
      return 'left'
    case 'ArrowRight':
      return 'right'
    case 'Tab':
      return ev.shiftKey ? 'left' : 'right'
    default:
      break
  }
  if (ev.ctrlKey || ev.metaKey || ev.altKey) return null
  switch (ev.code) {
    case 'KeyW':
      return 'up'
    case 'KeyS':
      return 'down'
    case 'KeyA':
      return 'left'
    case 'KeyD':
      return 'right'
    default:
      return null
  }
}

/* ------------------------------------------------------------------ */
/* 引擎                                                                */
/* ------------------------------------------------------------------ */

const FOCUS_CLASS = 'is-focused'
let domIdSeed = 0
const domIds = new WeakMap<HTMLElement, string>()

function domFallbackId(el: HTMLElement): string {
  const declared = el.dataset['focusId']
  if (declared) return declared
  let id = domIds.get(el)
  if (!id) {
    domIdSeed += 1
    id = `dom-focus-${domIdSeed}`
    domIds.set(el, id)
  }
  return id
}

export function useSpatialNavEngine(options: SpatialNavOptions): SpatialNavApi {
  const optionsRef = useRef(options)
  optionsRef.current = options

  const registryRef = useRef(new Map<string, FocusableNode>())
  const orderRef = useRef(0)
  const focusedRef = useRef<string | null>(null)
  /** scopeKey -> 离开时停留的焦点 id */
  const memoryRef = useRef(new Map<string, string>())
  const scopeRef = useRef(options.scopeKey)
  const edgeRef = useRef<EdgeHandler | null>(null)
  const lockedRef = useRef(false)
  const rafRef = useRef<number | null>(null)

  const api = useMemo<SpatialNavApi>(() => {
    const scrollIntoViewNearest = (el: HTMLElement): void => {
      try {
        el.scrollIntoView({
          block: 'nearest',
          inline: 'nearest',
          behavior: prefersReducedMotion() ? 'auto' : 'smooth',
        })
      } catch {
        /* 某些 WebView 不支持 options 形式，忽略即可 */
      }
    }

    const applyFocus = (id: string): void => {
      const nodes = registryRef.current
      const previousId = focusedRef.current
      if (previousId && previousId !== id) {
        const previous = nodes.get(previousId)
        if (previous) {
          previous.element.classList.remove(FOCUS_CLASS)
          previous.element.removeAttribute('data-focused')
        }
      }
      const node = nodes.get(id)
      if (!node) return
      focusedRef.current = id
      node.element.classList.add(FOCUS_CLASS)
      node.element.setAttribute('data-focused', 'true')
      memoryRef.current.set(scopeRef.current, id)
      try {
        node.element.focus({ preventScroll: true })
      } catch {
        /* 非可聚焦元素忽略 */
      }
      scrollIntoViewNearest(node.element)
    }

    const sortedNodes = (): FocusableNode[] =>
      Array.from(registryRef.current.values()).sort((a, b) => a.order - b.order)

    const firstSelectable = (group?: string): FocusableNode | undefined => {
      const list = sortedNodes().filter((node) => !node.disabled && node.element.isConnected)
      if (group === undefined) return list[0]
      return list.find((node) => node.group === group)
    }

    const reconcile = (): void => {
      // ## 用户正在输入时绝不抢焦点
      //
      // 踩过的坑：首页大海报轮播每 HOLD_MS 换一次主位，而「查看详情」
      // 按钮的焦点 id 是 `hero-play-${cur.id}` —— 带片子 id，轮播一变
      // id 就变，于是 Focusable 注销旧 id、注册新 id。注销时会
      // `scheduleReconcile()`，reconcile 发现 focusedRef 为空就
      // 自动 `applyFocus(fallback)`，把焦点抢到海报按钮上。
      //
      // 用户正在搜索框里打字，字打到一半焦点被抢走，后续按键全部丢失
      // —— 表现就是「首页大海报轮播会打断搜索输入」。
      //
      // 所以：只要当前真正的 DOM 焦点在可编辑元素里，就直接跳过
      // 这次 reconcile。输入框自己管焦点，不需要我们插手。
      if (isEditableTarget(document.activeElement)) return

      const currentId = focusedRef.current
      const current = currentId ? registryRef.current.get(currentId) : undefined
      // 关键：焦点只在「当前 scope 内」才算有效。
      // 跨页时 focusedRef 里还留着上一页的元素（它仍然 isConnected，
      // 只是属于另一个 scope），如果这里直接 return，焦点框就会停在
      // 上一页的选项上 —— 用户看到「选中首页却高亮设置」正是这个原因。
      const inSameScope = current?.scopeKey === scopeRef.current
      if (current && inSameScope && current.element.isConnected && !current.disabled) return
      focusedRef.current = null
      const savedId = memoryRef.current.get(scopeRef.current)
      const saved = savedId ? registryRef.current.get(savedId) : undefined
      if (saved && !saved.disabled && saved.element.isConnected) {
        applyFocus(saved.id)
        return
      }
      const fallback =
        (saved ? firstSelectable(saved.group) : undefined) ??
        (current ? firstSelectable(current.group) : undefined) ??
        firstSelectable()
      if (fallback) applyFocus(fallback.id)
    }

    const scheduleReconcile = (): void => {
      if (typeof requestAnimationFrame !== 'function') {
        reconcile()
        return
      }
      if (rafRef.current !== null) return
      rafRef.current = requestAnimationFrame(() => {
        rafRef.current = null
        reconcile()
      })
    }

    /** 注册表 + 直接带 [data-focusable] 但未注册的 DOM 元素，二者合并为候选集 */
    const candidatePool = (): { node: FocusableNode; rect: DOMRect }[] => {
      const pool: { node: FocusableNode; rect: DOMRect }[] = []
      const seen = new Set<HTMLElement>()
      const nodes = sortedNodes()
      for (const node of nodes) {
        if (node.disabled || !node.element.isConnected) continue
        const rect = node.element.getBoundingClientRect()
        if (rect.width < 1 || rect.height < 1) continue
        seen.add(node.element)
        pool.push({ node, rect })
      }
      const domNodes = document.querySelectorAll<HTMLElement>('[data-focusable]')
      let extraOrder = 1_000_000
      domNodes.forEach((el) => {
        if (seen.has(el)) return
        if (el.closest('[aria-hidden="true"]') !== null) return
        const rect = el.getBoundingClientRect()
        if (rect.width < 1 || rect.height < 1) return
        extraOrder += 1
        pool.push({
          node: {
            id: domFallbackId(el),
            group: el.dataset['focusGroup'] ?? 'default',
            element: el,
            order: extraOrder,
            disabled: false,
            // 这是「直接在 DOM 上带 data-focusable、但没走注册」的元素，
            // 归属当前 scope 即可（它一定是当前页渲染出来的）。
            scopeKey: scopeRef.current,
          },
          rect,
        })
      })
      return pool
    }

    const api: SpatialNavApi = {
      register: (reg) => {
        const element = reg.element
        const existing = registryRef.current.get(reg.id)
        const order = existing ? existing.order : (orderRef.current += 1)
        registryRef.current.set(reg.id, {
          id: reg.id,
          group: reg.group ?? 'default',
          element,
          order,
          disabled: reg.disabled === true,
          onActivate: reg.onActivate,
          scopeKey: scopeRef.current,
        })
        if (focusedRef.current === null) scheduleReconcile()
        return () => {
          const node = registryRef.current.get(reg.id)
          if (node && node.element === element) registryRef.current.delete(reg.id)
          if (focusedRef.current === reg.id) {
            focusedRef.current = null
            element.classList.remove(FOCUS_CLASS)
            element.removeAttribute('data-focused')
          }
          scheduleReconcile()
        }
      },

      focus: (id) => {
        if (!registryRef.current.has(id)) return
        applyFocus(id)
      },

      focusFirst: (group) => {
        const target = firstSelectable(group)
        if (target) applyFocus(target.id)
      },

      move: (direction) => {
        if (lockedRef.current) return false
        const currentId = focusedRef.current
        const current = currentId ? registryRef.current.get(currentId) : undefined
        if (!current || !current.element.isConnected) {
          reconcile()
          if (focusedRef.current === null) return false
        }
        const activeNode = registryRef.current.get(focusedRef.current ?? '')
        if (!activeNode) return false
        const curRect = activeNode.element.getBoundingClientRect()

        let bestId: string | null = null
        let bestScore = Number.POSITIVE_INFINITY
        for (const candidate of candidatePool()) {
          if (candidate.node.id === activeNode.id) continue
          const score = directionalScore(curRect, candidate.rect, direction)
          if (score === null || score >= bestScore) continue
          bestScore = score
          bestId = candidate.node.id
        }

        if (bestId) {
          if (registryRef.current.has(bestId)) applyFocus(bestId)
          else {
            // DOM 兜底候选：只移动视觉焦点，不写入注册表
            const candidateEl = document.querySelector<HTMLElement>(`[data-focus-id="${bestId}"]`)
            if (candidateEl) {
              activeNode.element.classList.remove(FOCUS_CLASS)
              candidateEl.classList.add(FOCUS_CLASS)
              candidateEl.focus({ preventScroll: true })
              scrollIntoViewNearest(candidateEl)
            }
          }
          return true
        }

        // 该方向没有邻居：交由页面接管（虚拟滚动翻行），否则原地保持焦点
        const handler = edgeRef.current
        if (handler && handler(direction)) return true
        return false
      },

      activate: () => {
        const currentId = focusedRef.current
        const current = currentId ? registryRef.current.get(currentId) : undefined
        if (!current || current.disabled) return false
        if (current.onActivate) {
          current.onActivate()
          return true
        }
        current.element.click()
        return true
      },

      currentId: () => focusedRef.current,

      setEdgeHandler: (handler) => {
        edgeRef.current = handler
      },

      setDirectionalLock: (locked) => {
        lockedRef.current = locked
      },

      reconcile: () => {
        scheduleReconcile()
      },
    }

    return api
  }, [])

  // scope 变化（换页）：先记录新 scope，再在下一帧恢复到该 scope 的记忆焦点 / 首个可聚焦项
  useEffect(() => {
    const prev = scopeRef.current
    scopeRef.current = options.scopeKey
    // 换页时把当前焦点记到**离开的那个 scope** 上，否则它会被记到新 scope 里
    if (prev !== options.scopeKey && focusedRef.current) {
      memoryRef.current.set(prev, focusedRef.current)
    }
    api.reconcile()
  }, [api, options.scopeKey])

  // 全局按键
  useEffect(() => {
    const onKeyDown = (ev: KeyboardEvent): void => {
      if (ev.defaultPrevented) return
      const isEscape = ev.key === 'Escape'
      const isBackspace = ev.key === 'Backspace'

      if (isEscape || isBackspace) {
        // 播放页挂载时，ESC/Backspace 归它处理（两级退出：先退全屏，
        // 再回详情页）。这里必须让路 —— window 上同阶段监听器按注册顺序
        // 执行，播放页的 effect 一旦重跑就会排到本层后面，
        // 那时 stopImmediatePropagation 救不了场，只能由本层主动放弃。
        if (playerOwnsKeys()) return
        if (isBackspace && isEditableTarget(ev.target)) return
        ev.preventDefault()
        optionsRef.current.onBack()
        return
      }

      if (isEditableTarget(ev.target)) return

      const direction = directionFromEvent(ev)
      if (direction) {
        // 播放页挂载期间方向键归播放器快捷键所有：←→ 快退/快进、↑↓ 音量。
        // 不能再让焦点在控制条按钮间跟着移动——那会同时触发控制条功能高亮 /
        // 名称提示，用户按 ←→ 想快进时却被跳动的焦点和提示字样干扰。
        // 选集抽屉（.epp）与功能浮层（.psheet）里仍允许方向键做焦点导航。
        if (playerOwnsKeys()) {
          const inPlayerPanel =
            ev.target instanceof Element && !!ev.target.closest('.epp, .psheet')
          if (!inPlayerPanel) return
        }
        ev.preventDefault()
        api.move(direction)
        return
      }

      if (ev.key === 'Enter' || ev.key === ' ' || ev.code === 'Space' || ev.code === 'NumpadEnter') {
        ev.preventDefault()
        api.activate()
      }
    }

    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [api])

  useEffect(
    () => () => {
      if (rafRef.current !== null && typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(rafRef.current)
        rafRef.current = null
      }
    },
    [],
  )

  return api
}
