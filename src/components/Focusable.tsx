// Focusable.tsx — 可聚焦容器：自动向焦点引擎注册，并输出统一的 data 属性与无障碍语义。
//
// 【三套输入统一到一处】
// 本项目要同时支持键盘（方向键+回车）、鼠标、遥控器。三类事件的语义都是「激活」，
// 因此全部收敛到内部的 fire()：
//   - 键盘：焦点引擎收到 Enter/Space → 调用 register 时传入的 onActivate
//   - 鼠标点击：DOM onClick → fire()
//   - 鼠标悬停：onMouseEnter → api.focus(id)，让焦点框跟着鼠标走
//
// 之前的历史 bug：这里只绑了 onClick，而调用方清一色只传 onActivate，
// 结果「鼠标点任何按钮都没反应」。现在 fire() 兼容两者，且都通过 ref 取最新值。
import { type CSSProperties, type ReactNode, useEffect, useRef } from 'react'
import { useSpatialNav } from '../hooks/useSpatialNav'

export interface FocusableProps {
  /** 全局唯一 id，同时用作焦点记忆的键 */
  id: string
  /** 分组：焦点丢失时优先回退到同组首个元素 */
  group?: string
  className?: string
  disabled?: boolean
  /** 激活回调（键盘回车 / 鼠标点击 / 遥控器确认都走这里） */
  onActivate?: () => void
  /** 兼容写法：仅传 onClick 时也能被键盘触发 */
  onClick?: () => void
  title?: string
  ariaLabel?: string
  style?: CSSProperties
  children?: ReactNode
}

export function Focusable({
  id,
  group = 'default',
  className,
  disabled = false,
  onActivate,
  onClick,
  title,
  ariaLabel,
  style,
  children,
}: FocusableProps) {
  const api = useSpatialNav()
  const ref = useRef<HTMLDivElement | null>(null)

  // 回调存进 ref：避免父组件每次渲染产生新函数导致重复注册或闭包过期。
  const activateRef = useRef(onActivate)
  activateRef.current = onActivate
  const clickRef = useRef(onClick)
  clickRef.current = onClick
  const disabledRef = useRef(disabled)
  disabledRef.current = disabled

  /** 统一的激活入口。 */
  const fire = () => {
    if (disabledRef.current) return
    if (activateRef.current) {
      activateRef.current()
      return
    }
    if (clickRef.current) {
      clickRef.current()
      return
    }
    ref.current?.click()
  }

  const fireRef = useRef(fire)
  fireRef.current = fire

  // 向焦点引擎注册（键盘/遥控器路径）
  useEffect(() => {
    const el = ref.current
    if (!el) return
    return api.register({
      id,
      group,
      element: el,
      disabled,
      onActivate: () => fireRef.current(),
    })
  }, [api, id, group, disabled])

  const classes = ['focusable', className].filter(Boolean).join(' ')

  return (
    <div
      ref={ref}
      role="button"
      tabIndex={-1}
      className={classes}
      data-focusable="true"
      data-focus-id={id}
      data-focus-group={group}
      aria-disabled={disabled || undefined}
      aria-label={ariaLabel}
      title={title}
      style={style}
      onClick={disabled ? undefined : () => fireRef.current()}
      // 鼠标移入即转移焦点：否则焦点框停在别处，用户会以为"点了没反应"
      onMouseEnter={() => {
        if (disabled) return
        api.focus(id)
      }}
    >
      {children}
    </div>
  )
}
