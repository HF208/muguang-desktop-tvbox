// Modal.tsx — 应用内模态框：统一外观 + 键盘操作 + 焦点管理。
//
// ## 为什么不用 window.prompt / window.confirm
//
// WebView2 里原生 prompt 会弹出一个写着 **`tauri.localhost` 显示** 的系统框：
// - 标题栏是浏览器/系统样式，和暮光的影院风完全不搭
// - 不跟随主题（深色/浅色、强调色全都不生效）
// - 不能多行、不能给提示、不能校验
// - 在某些输入法/缩放组合下位置会偏
//
// 所以全站改用这套自绘模态框：颜色全部走 tokens.css 的 CSS 变量，
// 六个主题皮肤自动适配；居中、可滚动、ESC 关闭、回车确认。
import { type ReactNode, useEffect, useRef } from 'react'
import './Modal.css'

interface ModalProps {
  open: boolean
  title: string
  /** 标题右侧的补充说明 */
  hint?: string
  /** 主体内容（表单/列表） */
  children: ReactNode
  /** 底部按钮 */
  actions: ReactNode
  onClose: () => void
  /** 点击遮罩是否关闭（表单类建议 false，避免误点丢输入） */
  closeOnBackdrop?: boolean
  /** 宽度档位 */
  size?: 'sm' | 'md' | 'lg'
}

export function Modal({
  open,
  title,
  hint,
  children,
  actions,
  onClose,
  closeOnBackdrop = false,
  size = 'md',
}: ModalProps) {
  const boxRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        onClose()
      }
    }
    // 捕获阶段：抢在全局导航层之前吃掉 ESC
    window.addEventListener('keydown', onKey, true)
    return () => window.removeEventListener('keydown', onKey, true)
  }, [open, onClose])

  // 打开时把焦点移进弹窗，避免方向键还在操作背后的列表
  useEffect(() => {
    if (!open) return
    const el = boxRef.current?.querySelector<HTMLElement>(
      'input, textarea, [data-focusable="true"]',
    )
    el?.focus()
  }, [open])

  if (!open) return null

  return (
    <div
      className="modal"
      role="dialog"
      aria-modal="true"
      aria-label={title}
      onMouseDown={(e) => {
        if (!closeOnBackdrop) return
        if (!boxRef.current?.contains(e.target as Node)) onClose()
      }}
    >
      <div className={`modal__box modal__box--${size}`} ref={boxRef}>
        <header className="modal__head">
          <h2 className="modal__title">{title}</h2>
          {hint ? <span className="modal__hint u-dim">{hint}</span> : null}
          <button type="button" className="modal__close" onClick={onClose} aria-label="关闭">
            ✕
          </button>
        </header>

        <div className="modal__body">{children}</div>

        <footer className="modal__foot">{actions}</footer>
      </div>
    </div>
  )
}

/** 单行/多行输入框（受控）。 */
export function ModalInput({
  value,
  onChange,
  placeholder,
  multiline = false,
  autoFocus = false,
  onEnter,
  ariaLabel,
}: {
  value: string
  onChange: (v: string) => void
  placeholder?: string
  multiline?: boolean
  autoFocus?: boolean
  onEnter?: () => void
  ariaLabel?: string
}) {
  const common = {
    value,
    placeholder,
    'aria-label': ariaLabel,
    onChange: (e: { target: { value: string } }) => onChange(e.target.value),
    onKeyDown: (e: React.KeyboardEvent) => {
      // 多行时 Enter 是换行，只有 Ctrl/Cmd+Enter 才提交
      if (e.key === 'Enter' && (!multiline || e.ctrlKey || e.metaKey)) {
        e.preventDefault()
        onEnter?.()
      }
    },
  }
  return multiline ? (
    <textarea className="modal__input modal__input--area" rows={3} autoFocus={autoFocus} {...common} />
  ) : (
    <input className="modal__input" type="text" autoFocus={autoFocus} {...common} />
  )
}
