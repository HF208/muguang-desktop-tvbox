// SideNav.tsx — 左侧竖排导航：10-foot UI 的主入口，可聚焦、可键盘导航。
//
// 支持手动折叠：只留图标，把空间让给内容区（海报墙在小窗口下尤其需要）。
// 折叠状态写 localStorage，重启后保持。
import { useEffect, useState } from 'react'
import { Focusable } from './Focusable'
import {
  IconChevron,
  IconCloud,
  IconDownload,
  IconFilm,
  IconGear,
  IconHome,
  IconLive,
  IconRefresh,
  IconStar,
  IconSub,
  IconVod,
} from './Icons'
import './SideNav.css'

export type NavKey =
  | 'home'
  | 'live'
  | 'vod'
  | 'local'
  | 'downloads'
  | 'favorites'
  | 'history'
  | 'subs'
  | 'pan'
  | 'settings'

interface SideNavProps {
  active: NavKey
  onSelect: (key: NavKey) => void
}

const ITEMS: { key: NavKey; label: string; Icon: typeof IconHome }[] = [
  { key: 'home', label: '首页', Icon: IconHome },
  { key: 'live', label: '直播', Icon: IconLive },
  { key: 'vod', label: '点播', Icon: IconVod },
  { key: 'local', label: '本地', Icon: IconFilm },
  { key: 'downloads', label: '下载', Icon: IconDownload },
  { key: 'favorites', label: '收藏', Icon: IconStar },
  { key: 'history', label: '历史', Icon: IconRefresh },
  { key: 'subs', label: '订阅', Icon: IconSub },
  { key: 'pan', label: '网盘', Icon: IconCloud },
  { key: 'settings', label: '设置', Icon: IconGear },
]

const COLLAPSED_KEY = 'mediahub.sidenav.collapsed.v1'

export function SideNav({ active, onSelect }: SideNavProps) {
  // 初始值先设为 false（展开），实际状态由 useEffect 从 localStorage 读取
  const [collapsed, setCollapsed] = useState<boolean>(false)

  useEffect(() => {
    try {
      const val = localStorage.getItem(COLLAPSED_KEY)
      setCollapsed(val === '1')
    } catch {
      setCollapsed(false)
    }
  }, [])

  useEffect(() => {
    try {
      localStorage.setItem(COLLAPSED_KEY, collapsed ? '1' : '0')
    } catch {
      /* 隐私模式下写不进去，不影响本次使用 */
    }
  }, [collapsed])

  const toggle = () => {
    setTimeout(() => setCollapsed((v) => !v), 0)
  }

  return (
    <nav
      className={`sidenav${collapsed ? ' sidenav--collapsed' : ''}`}
      aria-label="主导航"
    >
      {ITEMS.map(({ key, label, Icon }) => (
        <Focusable
          key={key}
          id={`nav-${key}`}
          group="nav"
          className={['sidenav__item', active === key ? 'sidenav__item--active' : '']
            .filter(Boolean)
            .join(' ')}
          onActivate={() => onSelect(key)}
          ariaLabel={label}
          title={collapsed ? label : undefined}
        >
          <Icon size={22} />
          <span>{label}</span>
        </Focusable>
      ))}

      {/* 折叠开关放在最下方，和导航项分开，避免误点。
          展开时箭头朝左（点击收起），收起时箭头朝右（点击展开）。 */}
      <button
        type="button"
        className="sidenav__toggle"
        onClick={toggle}
        aria-label={collapsed ? '展开导航' : '收起导航'}
        title={collapsed ? '展开导航' : '收起导航'}
      >
        <IconChevron
          size={18}
          style={{ transform: collapsed ? 'rotate(0deg)' : 'rotate(180deg)' }}
        />
        {!collapsed ? <span>收起</span> : null}
      </button>
    </nav>
  )
}
