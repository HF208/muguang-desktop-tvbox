// Icons.tsx — 内联 SVG 图标集：不引入图标库，全部用 currentColor 描边以跟随主题色。
import type { SVGProps } from 'react'

type IconProps = SVGProps<SVGSVGElement> & { size?: number }

function base({ size = 20, ...rest }: IconProps) {
  return {
    width: size,
    height: size,
    viewBox: '0 0 24 24',
    fill: 'none',
    stroke: 'currentColor',
    strokeWidth: 1.8,
    strokeLinecap: 'round' as const,
    strokeLinejoin: 'round' as const,
    'aria-hidden': true,
    ...rest,
  }
}

export const IconHome = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M3 10.5 12 3l9 7.5" />
    <path d="M5.5 9.5V20h13V9.5" />
    <path d="M9.5 20v-6h5v6" />
  </svg>
)

export const IconLive = (p: IconProps) => (
  <svg {...base(p)}>
    <rect x="2.5" y="7" width="19" height="13" rx="2.5" />
    <path d="m8 3 4 4 4-4" />
    <circle cx="12" cy="13.5" r="2.2" />
  </svg>
)

export const IconVod = (p: IconProps) => (
  <svg {...base(p)}>
    <rect x="2.5" y="5" width="19" height="14" rx="2.5" />
    <path d="M10 9.5v5l4.5-2.5z" />
  </svg>
)

export const IconSub = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M4 6.5h16" />
    <path d="M4 12h16" />
    <path d="M4 17.5h10" />
    <circle cx="18.5" cy="17.5" r="2" />
  </svg>
)

export const IconGear = (p: IconProps) => (
  <svg {...base(p)}>
    <circle cx="12" cy="12" r="3.2" />
    <path d="M12 2.8v2.4M12 18.8v2.4M4.6 4.6l1.7 1.7M17.7 17.7l1.7 1.7M2.8 12h2.4M18.8 12h2.4M4.6 19.4l1.7-1.7M17.7 6.3l1.7-1.7" />
  </svg>
)

export const IconSearch = (p: IconProps) => (
  <svg {...base(p)}>
    <circle cx="10.5" cy="10.5" r="6.5" />
    <path d="m15.5 15.5 4.5 4.5" />
  </svg>
)

export const IconPlay = (p: IconProps) => (
  <svg {...base(p)} fill="currentColor" stroke="none">
    <path d="M8 5.5v13l11-6.5z" />
  </svg>
)

export const IconPause = (p: IconProps) => (
  <svg {...base(p)} fill="currentColor" stroke="none">
    <rect x="7" y="5" width="3.6" height="14" rx="1.2" />
    <rect x="13.4" y="5" width="3.6" height="14" rx="1.2" />
  </svg>
)

export const IconBack = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M14.5 5 7.5 12l7 7" />
  </svg>
)

export const IconVolume = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M4 9.5h3L12 5.5v13L7 14.5H4z" />
    <path d="M16 9a4.5 4.5 0 0 1 0 6" />
  </svg>
)

export const IconMute = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M4 9.5h3L12 5.5v13L7 14.5H4z" />
    <path d="m16 9.5 4 5M20 9.5l-4 5" />
  </svg>
)

export const IconFullscreen = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5" />
  </svg>
)

export const IconRefresh = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M20 12a8 8 0 1 1-2.6-5.9" />
    <path d="M20 4v4.5h-4.5" />
  </svg>
)

export const IconPulse = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M2.5 12h4l2-5 3.5 10 2.5-5h7" />
  </svg>
)

export const IconTrash = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M4.5 7h15M9.5 7V4.5h5V7M6.5 7l.8 12.5h9.4L17.5 7" />
  </svg>
)

export const IconChevron = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="m9 5 7 7-7 7" />
  </svg>
)

export const IconAlert = (p: IconProps) => (
  <svg {...base(p)}>
    <circle cx="12" cy="12" r="9" />
    <path d="M12 7.5v5.5M12 16.6v.1" />
  </svg>
)

/** 五角星：用于「豆瓣榜单」这类推荐区块的标题前缀 */
export const IconStar = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M12 3.6l2.6 5.3 5.8.8-4.2 4.1 1 5.8-5.2-2.7-5.2 2.7 1-5.8-4.2-4.1 5.8-.8z" />
  </svg>
)

/** 星标（实心）：详情页「已收藏」状态 */
export const IconStarFilled = (p: IconProps) => (
  <svg {...base(p)} fill="currentColor" stroke="currentColor">
    <path d="M12 3.6l2.6 5.3 5.8.8-4.2 4.1 1 5.8-5.2-2.7-5.2 2.7 1-5.8-4.2-4.1 5.8-.8z" />
  </svg>
)

/** 分享：三个圆点用线相连的标准分享图标 */
export const IconShare = (p: IconProps) => (
  <svg {...base(p)}>
    <circle cx="18" cy="5.5" r="2.6" />
    <circle cx="6" cy="12" r="2.6" />
    <circle cx="18" cy="18.5" r="2.6" />
    <path d="M8.3 10.7 15.7 6.8M8.3 13.3l7.4 3.9" />
  </svg>
)

/** 文件夹：本地视频入口 */
export const IconFolder = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M3 7.5a2 2 0 0 1 2-2h3.6l1.8 2.2H19a2 2 0 0 1 2 2v8.8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
  </svg>
)

/** 胶片：本地媒体文件 */
/** 网盘：一朵云（侧边栏「网盘」入口用）。 */
export const IconCloud = (p: IconProps) => (
  <svg
    {...base(p)}
    fill="none"
    stroke="currentColor"
    strokeWidth="1.7"
    strokeLinecap="round"
    strokeLinejoin="round"
  >
    <path d="M7 18h9.5a3.5 3.5 0 0 0 .3-6.99A5 5 0 0 0 7.2 9.4 3.8 3.8 0 0 0 7 18Z" />
  </svg>
)

export const IconFilm = (p: IconProps) => (
  <svg {...base(p)}>
    <rect x="3" y="4.5" width="18" height="15" rx="1.8" />
    <path d="M7.5 4.5v15M16.5 4.5v15" />
    <path d="M3 9.2h4.5M3 14.8h4.5M16.5 9.2H21M16.5 14.8H21" />
  </svg>
)

/**
 * 解码器：播放控制条上唯一的「解码内核」图标。
 *
 * 内置和 mpv 两个状态**共用**这一个图标 —— 状态只靠旁边的文字标签
 * （内置 / mpv）和按钮高亮区分，避免切换时图标跳动。
 * 造型是一枚带引脚的芯片，中性、不偏向任何一种内核。
 */
export const IconDecode = (p: IconProps) => (
  <svg {...base(p)}>
    <rect x="7" y="7" width="10" height="10" rx="1.6" />
    <path d="M10 2.8v2.4M14 2.8v2.4M10 18.8v2.4M14 18.8v2.4" />
    <path d="M2.8 10h2.4M2.8 14h2.4M18.8 10h2.4M18.8 14h2.4" />
  </svg>
)

/** 画面尺寸：四向箭头 + 四角外扩，表达「缩放/铺满」 */
export const IconScale = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M9 3H3v6M15 3h6v6M9 21H3v-6M15 21h6v-6" />
  </svg>
)

/** 相机：截屏 */
export const IconCamera = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M3 8.5a2 2 0 0 1 2-2h2.2l1.4-2h7.8l1.4 2H19a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
    <circle cx="12" cy="13" r="3.6" />
  </svg>
)
/** 下载：向下箭头 + 托盘 */
export const IconDownload = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M12 3v11" />
    <path d="M7.5 10.5 12 15l4.5-4.5" />
    <path d="M4 17.5v2A1.5 1.5 0 0 0 5.5 21h13a1.5 1.5 0 0 0 1.5-1.5v-2" />
  </svg>
)

/** 外链：方框 + 右上箭头，表示「用浏览器打开」 */
export const IconExternal = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M14 3h7v7" />
    <path d="M21 3l-9 9" />
    <path d="M19 14v5.5A1.5 1.5 0 0 1 17.5 21h-12A1.5 1.5 0 0 1 4 19.5v-12A1.5 1.5 0 0 1 5.5 6H11" />
  </svg>
)

/** 群组：两个抽象人形，表示「交流群」 */
export const IconGroup = (p: IconProps) => (
  <svg {...base(p)}>
    <circle cx="9" cy="8" r="3.2" />
    <path d="M2.8 20c0-3.4 2.8-5.6 6.2-5.6s6.2 2.2 6.2 5.6" />
    <circle cx="17.2" cy="9.2" r="2.4" />
    <path d="M16.4 14.6c2.9.2 4.8 2.1 4.8 5.4" />
  </svg>
)

/** 复制：两张叠放的纸 */
export const IconCopy = (p: IconProps) => (
  <svg {...base(p)}>
    <rect x="9" y="9" width="11" height="11" rx="2" />
    <path d="M15 5.5A1.5 1.5 0 0 0 13.5 4h-8A1.5 1.5 0 0 0 4 5.5v8A1.5 1.5 0 0 0 5.5 15" />
  </svg>
)
// ───────── 播放器增强功能图标 ─────────

/** 上一集：双箭头向左 + 竖线 */
export const IconPrev = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M18 5v14" />
    <path d="M14 6.5 7 12l7 5.5z" />
  </svg>
)

/** 下一集：双箭头向右 + 竖线 */
export const IconNext = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M6 5v14" />
    <path d="M10 6.5 17 12l-7 5.5z" />
  </svg>
)

/** 重播：环形箭头（逆时针回到起点） */
export const IconReplay = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M3 12a9 9 0 1 0 3-6.7" />
    <path d="M3 4v5h5" />
  </svg>
)

/** 选集：列表 */
export const IconList = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M8 6h13" />
    <path d="M8 12h13" />
    <path d="M8 18h13" />
    <path d="M3 6h.01" />
    <path d="M3 12h.01" />
    <path d="M3 18h.01" />
  </svg>
)

/** 弹幕：对话框 + 三条横线 */
export const IconDanmaku = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M21 12a8 8 0 0 1-8 8H7l-4 3v-5.5A8 8 0 0 1 11 4h2a8 8 0 0 1 8 8z" />
    <path d="M8.5 10.5h7" />
    <path d="M8.5 14h4.5" />
  </svg>
)

/** 画质增强：四角星（与 WinBox 的臻彩图标同构） */
export const IconSparkle = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M12 3l1.9 5.6L19.5 10.5l-5.6 1.9L12 18l-1.9-5.6L4.5 10.5l5.6-1.9z" />
    <path d="M18.5 16.5l.7 2 2 .7-2 .7-.7 2-.7-2-2-.7 2-.7z" />
  </svg>
)

/** 片头片尾跳过：播放键 + 快进竖线 */
export const IconSkip = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M5 5.5 12 12l-7 6.5z" />
    <path d="M12 5.5 19 12l-7 6.5z" />
    <path d="M21 5v14" />
  </svg>
)

/** 手动换源：两个循环箭头 */
export const IconSwitch = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M4 9h11l-3-3" />
    <path d="M20 15H9l3 3" />
  </svg>
)

/** 解析：尖括号 + 斜线（代码/解析语义） */
export const IconParse = (p: IconProps) => (
  <svg {...base(p)}>
    <path d="M9 7 4 12l5 5" />
    <path d="M15 7l5 5-5 5" />
    <path d="M13 5l-2 14" />
  </svg>
)
