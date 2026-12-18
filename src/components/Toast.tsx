// Toast.tsx — 轻量提示：错误/成功/信息三类，自动消失，不用第三方库。
import { useCallback, useEffect, useRef, useState } from 'react'

export interface ToastItem {
  id: number
  text: string
  kind: 'info' | 'ok' | 'error'
}

export type PushToast = (text: string, kind?: ToastItem['kind']) => void

/** 队列管理：最多同时显示 3 条，超出丢弃最旧的。 */
export function useToastQueue(): [ToastItem[], PushToast] {
  const [items, setItems] = useState<ToastItem[]>([])
  const seed = useRef(0)

  const push = useCallback<PushToast>((text, kind = 'info') => {
    seed.current += 1
    const item: ToastItem = { id: seed.current, text, kind }
    setItems((prev) => [...prev.slice(-2), item])
  }, [])

  return [items, push]
}

export function ToastLayer({ items }: { items: ToastItem[] }) {
  return (
    <div className="toast-layer" aria-live="polite">
      {items.map((t) => (
        <Toast key={t.id} item={t} />
      ))}
    </div>
  )
}

function Toast({ item }: { item: ToastItem }) {
  const [visible, setVisible] = useState(true)

  useEffect(() => {
    const t = window.setTimeout(() => setVisible(false), item.kind === 'error' ? 5200 : 3000)
    return () => window.clearTimeout(t)
  }, [item.kind])

  if (!visible) return null

  const cls =
    item.kind === 'error' ? 'toast toast--error' : item.kind === 'ok' ? 'toast toast--ok' : 'toast'

  return <div className={cls}>{item.text}</div>
}
