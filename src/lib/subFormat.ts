// subFormat.ts — 订阅配置格式的统一分类与文案。
//
// 订阅的配置格式不止「JSON / MD5」：
// - 点播订阅：JSON 配置、MD5 配置（猫爪 `.js.md5`，后端解析后的快照是 JSON，
//   但订阅地址本身是 MD5 校验入口）、HTML 订阅页等；
// - 直播订阅：M3U 配置、TXT 配置、HTML 直播。
//
// 后端 `SubFormat` 把 M3U 与 TXT 都归到 `txt`，真正的直播格式记在
// `liveFormat`（m3u / txt / html）里；老配置为空时按订阅地址后缀兜底。
import type { Subscription } from './types'
import { inferLiveFormatFromSpec, normalizeLiveFormat } from './liveFormat'

/** 配置类型：JSON / MD5 / M3U / TXT / HTML / 其他。 */
export type SubConfigKind = 'json' | 'md5' | 'm3u' | 'txt' | 'html' | 'other'

/** 订阅页与「切换站点」面板共用的分组顺序与文案。 */
export const SUB_CONFIG_GROUPS: ReadonlyArray<{
  kind: SubConfigKind
  label: string
  hint: string
}> = [
  { kind: 'json', label: 'JSON 配置', hint: '标准订阅' },
  { kind: 'md5', label: 'MD5 配置', hint: '猫爪 .js.md5' },
  { kind: 'm3u', label: 'M3U 配置', hint: '直播 M3U' },
  { kind: 'txt', label: 'TXT 配置', hint: '直播 TXT' },
  { kind: 'html', label: 'HTML 配置', hint: 'HTML 订阅页 / 直播' },
  { kind: 'other', label: '其他配置', hint: '加密 / 待识别' },
]

/** 猫爪 `.js.md5` 订阅地址：内容校验入口是 MD5 文件。 */
export function isMd5Spec(spec: string): boolean {
  return /\.(?:js\.)?md5(?:[?#]|$)/i.test(spec.trim())
}

/** 直播订阅：配置解析后只有直播频道、没有点播站点。 */
function isLiveOnly(s: Subscription): boolean {
  return s.liveCount > 0 && s.vodCount === 0
}

/**
 * 订阅的配置类型。
 *
 * - `fmt === 'md5'` 或订阅地址是 `.md5` / `.js.md5` → MD5 配置；
 * - `fmt === 'json'` → JSON 配置（含带直播频道的 JSON 配置）；
 * - `fmt === 'txt'`（M3U 与 TXT 都被嗅探成 txt）→ 用 `liveFormat` 区分
 *   M3U 配置 / TXT 配置 / HTML 直播，缺失时按地址后缀兜底；
 * - `fmt === 'html'` → HTML 配置；
 * - 其余（加密 / 未识别等）→ 其他配置。
 */
export function subConfigKind(s: Subscription): SubConfigKind {
  const spec = s.spec.trim()
  if (s.fmt === 'md5' || isMd5Spec(spec)) return 'md5'
  if (s.fmt === 'json') return 'json'
  if (s.fmt === 'html') return 'html'
  if (s.fmt === 'txt') {
    const fromBackend = normalizeLiveFormat(s.liveFormat)
    if (fromBackend === 'm3u' || fromBackend === 'txt' || fromBackend === 'html') {
      return fromBackend
    }
    const fromSpec = inferLiveFormatFromSpec(spec)
    if (fromSpec === 'm3u' || fromSpec === 'txt' || fromSpec === 'html') return fromSpec
    return 'txt'
  }
  // 还没刷新过的直播订阅（fmt 仍是 unknown）：按地址后缀兜底识别
  const fromSpec = inferLiveFormatFromSpec(spec)
  if (fromSpec === 'm3u' || fromSpec === 'txt' || fromSpec === 'html') {
    if (s.vodCount === 0 && s.liveCount === 0) return fromSpec
  }
  return 'other'
}

/** 订阅配置格式徽标文案。 */
export function subFormatLabel(s: Subscription): string {
  switch (subConfigKind(s)) {
    case 'json':
      return 'JSON 配置'
    case 'md5':
      return 'MD5 配置'
    case 'm3u':
      return 'M3U 配置'
    case 'txt':
      return 'TXT 配置'
    case 'html':
      return isLiveOnly(s) ? 'HTML 直播' : 'HTML 订阅页'
    default:
      switch (s.fmt) {
        case 'txt':
          return 'TXT / M3U'
        case 'html':
          return 'HTML 订阅页'
        case 'encrypted':
          return '已加密'
        case 'unknown':
          return '未识别'
        default:
          return s.fmt
      }
  }
}

/** 徽标配色 class 后缀：other 组沿用原 fmt（encrypted / unknown）以便保留警示色。 */
export function subFormatTone(s: Subscription): string {
  const kind = subConfigKind(s)
  return kind === 'other' ? s.fmt : kind
}
