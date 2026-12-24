// Pan.tsx — 网盘账号页（侧边栏独立入口）。
//
// ## 为什么从「设置」里提出来
//
// 网盘账号不是「一次性配置」，而是**用订阅里的网盘站点时随时要用**的东西：
// 播不了、线路消失，第一件事就是来这里看一眼登录状态。
// 埋在设置的多级页签里，用户根本找不到（实测反馈「网盘面板不见了」）。
//
// 现在它是左侧导航的一级入口，和「订阅」「下载」同级。
import { useState } from 'react'
import { TopBar } from '../components/TopBar'
import type { PushToast } from '../components/Toast'
import { PanPanel } from './PanPanel'
// PanPanel 自己的样式在 Pan.css（全宽卡片网格）；这里只需要 Vod 的页面骨架（.vod/.vod__scroll/TopBar）。
import './Vod.css'
import './Pan.css'

interface PanProps {
  onBack: () => void
  toast: PushToast
}

export function PanPage({ onBack, toast }: PanProps) {
  const [scrolled, setScrolled] = useState(false)

  return (
    <div className="vod">
      <TopBar title="网盘" showBack onBack={onBack} scrolled={scrolled} />
      <div
        className="vod__scroll"
        onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 8)}
      >
        <div className="panpage">
          <PanPanel toast={toast} />
        </div>
      </div>
    </div>
  )
}
