// main.tsx — 应用入口：挂载 React 根，全局样式只在这里导入一次。
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import App from './App'
import './styles/global.css'
// 2026-12-23 全局视觉升级层：必须放在所有组件 CSS 之后引入，才能稳定覆盖。
import './styles/redesign.css'
import { applyTheme, getTheme } from './lib/theme'
import { applyFontPrefs, getFont, getSize } from './lib/fontPrefs'

// 首帧之前就套用主题与字体，避免「先闪一下默认样式再变」。
// 这两行必须在 render 之前执行。
applyTheme(getTheme())
applyFontPrefs(getFont(), getSize())

const container = document.getElementById('root')
if (!container) {
  throw new Error('根节点 #root 不存在，请检查 index.html')
}

createRoot(container).render(
  <StrictMode>
    <App />
  </StrictMode>,
)
