// NavProvider.tsx — 焦点导航的 Context 挂载点：每个视图一个 scopeKey，实现跨页焦点记忆。
import type { ReactNode } from 'react'
import { SpatialNavContext, useSpatialNavEngine } from '../hooks/useSpatialNav'

interface NavProviderProps {
  /** 视图稳定标识；返回上一页时引擎按它恢复焦点 */
  scopeKey: string
  onBack: () => void
  children: ReactNode
}

export function NavProvider({ scopeKey, onBack, children }: NavProviderProps) {
  const api = useSpatialNavEngine({ scopeKey, onBack })
  return <SpatialNavContext.Provider value={api}>{children}</SpatialNavContext.Provider>
}
