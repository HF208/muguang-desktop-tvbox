// fontPrefs.ts — 字体方案与字号档位
//
// 与 theme.ts 同构：只改 <html> 上的 data 属性 + localStorage，
// 具体样式全在 styles/fonts.css 里。

/** 字体方案 */
export type FontId = 'yahei' | 'modern' | 'mono' | 'serif' | 'bold'

/** 字号档位 */
export type SizeId = 's' | 'm' | 'l' | 'xl'

export interface FontMeta {
  id: FontId
  name: string
  desc: string
}

export const FONTS: FontMeta[] = [
  { id: 'yahei', name: '微软雅黑', desc: '最通用的中文界面字体，清晰端正（默认）' },
  { id: 'modern', name: '现代细体', desc: '字重更轻、字形更圆润，接近苹方风格' },
  { id: 'mono', name: '等宽极客', desc: '全站等宽字体，看日志、看代码最舒服' },
  { id: 'serif', name: '书卷衬线', desc: '标题用宋体，正文仍是雅黑，带影评质感' },
  { id: 'bold', name: '黑体醒目', desc: '字重更实，远处（电视/投影）看得清' },
]

export interface SizeMeta {
  id: SizeId
  name: string
  desc: string
}

export const SIZES: SizeMeta[] = [
  { id: 's', name: '小', desc: '信息密度高，能多看几行' },
  { id: 'm', name: '中', desc: '默认，1080p 下约 18px' },
  { id: 'l', name: '大', desc: '看得更轻松，列表变短' },
  { id: 'xl', name: '特大', desc: '视力不佳或超大屏使用' },
]

const FONT_KEY = 'mediahub.font.v1'
const SIZE_KEY = 'mediahub.size.v1'

function read<T extends string>(key: string, valid: readonly T[], fallback: T): T {
  try {
    const v = localStorage.getItem(key)
    if (v && (valid as readonly string[]).includes(v)) return v as T
  } catch {
    /* localStorage 不可用 */
  }
  return fallback
}

export const getFont = (): FontId =>
  read(
    FONT_KEY,
    FONTS.map((f) => f.id),
    'yahei',
  )

export const getSize = (): SizeId =>
  read(
    SIZE_KEY,
    SIZES.map((s) => s.id),
    'm',
  )

/** 把字体/字号写到 <html>（首帧前调用，避免闪烁） */
export function applyFontPrefs(font: FontId, size: SizeId): void {
  document.documentElement.dataset.font = font
  document.documentElement.dataset.size = size
}

export function setFont(id: FontId): void {
  try {
    localStorage.setItem(FONT_KEY, id)
  } catch {
    /* 忽略 */
  }
  applyFontPrefs(id, getSize())
  window.dispatchEvent(new CustomEvent('mediahub:font', { detail: id }))
}

export function setSize(id: SizeId): void {
  try {
    localStorage.setItem(SIZE_KEY, id)
  } catch {
    /* 忽略 */
  }
  applyFontPrefs(getFont(), id)
  window.dispatchEvent(new CustomEvent('mediahub:size', { detail: id }))
}
