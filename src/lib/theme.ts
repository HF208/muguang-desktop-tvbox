// theme.ts — 主题皮肤（含界面的圆角/密度风格）
//
// ## 为什么用 CSS 变量 + data-theme 属性
//
// 全站颜色都收敛在 tokens.css 的变量里，所以换主题不需要改
// 任何组件的样式，只要把 `data-theme` 挂到 <html> 上，
// themes.css 里对应的变量块就生效。切换是**瞬时**的，无闪烁。

/** 可选主题 */
export type ThemeId =
  | 'midnight'
  | 'dusk'
  | 'teal'
  | 'sakura'
  | 'daylight'
  | 'mono'

export interface ThemeMeta {
  id: ThemeId
  name: string
  /** 一句话描述，显示在设置页 */
  desc: string
  /** 预览用主色（设置页的小色块） */
  swatch: [string, string, string]
  /** 是否浅色调（用于提示文字/边框微调） */
  light?: boolean
}

export const THEMES: ThemeMeta[] = [
  {
    id: 'midnight',
    name: '暗夜蓝',
    desc: '沉静的深蓝黑，长时间观影不刺眼（默认）',
    swatch: ['#0b0d12', '#1a1f2b', '#4f8cff'],
  },
  {
    id: 'dusk',
    name: '暮光橙',
    desc: '黄昏暖调，琥珀色强调，氛围感最强',
    swatch: ['#100d0a', '#221c15', '#ff9b3d'],
  },
  {
    id: 'teal',
    name: '幽影青',
    desc: '冷青绿配近黑底，对比锐利',
    swatch: ['#06100f', '#122422', '#2ee6b0'],
  },
  {
    id: 'sakura',
    name: '樱雾粉',
    desc: '柔和粉紫，日系淡雅',
    swatch: ['#120e14', '#261c29', '#ff7eb6'],
  },
  {
    id: 'daylight',
    name: '冰川白',
    desc: '浅色高亮，适合白天或强光环境',
    swatch: ['#eef1f6', '#ffffff', '#2e6be6'],
    light: true,
  },
  {
    id: 'mono',
    name: '极简黑',
    desc: '纯黑配纯白，像放映厅里的银幕',
    swatch: ['#000000', '#171717', '#ffffff'],
  },
]

const KEY = 'mediahub.theme.v1'

/** 读取已保存的主题；未设置或非法时返回默认 */
export function getTheme(): ThemeId {
  try {
    const v = localStorage.getItem(KEY)
    if (v && THEMES.some((t) => t.id === v)) return v as ThemeId
  } catch {
    /* localStorage 不可用 */
  }
  return 'midnight'
}

/** 把主题应用到 <html> 上 */
export function applyTheme(id: ThemeId): void {
  document.documentElement.dataset.theme = id
  // color-scheme 影响原生滚动条/表单控件配色，跟着主题走
  const light = THEMES.find((t) => t.id === id)?.light
  document.documentElement.style.colorScheme = light ? 'light' : 'dark'
}

/** 保存并应用 */
export function setTheme(id: ThemeId): void {
  try {
    localStorage.setItem(KEY, id)
  } catch {
    /* 忽略写入失败，至少当次生效 */
  }
  applyTheme(id)
  window.dispatchEvent(new CustomEvent('mediahub:theme', { detail: id }))
}

/** 订阅主题变化（多窗口/多页同步用） */
export function onThemeChange(cb: (id: ThemeId) => void): () => void {
  const h = (ev: Event) => cb((ev as CustomEvent).detail as ThemeId)
  window.addEventListener('mediahub:theme', h)
  return () => window.removeEventListener('mediahub:theme', h)
}
