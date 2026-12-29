// liveFormat.ts — 直播源配置格式识别与文案。
//
// 点播订阅分 JSON / MD5 等配置；直播源则是另一套格式（M3U / TXT 等），
// 后端刷新时把实际识别到的格式写进 LiveSource / LiveGroup 的 format 字段。
// 老配置没有该字段时，按地址后缀兜底推断。
import type { LiveSource } from './types'

export type LiveFormatKind = 'm3u' | 'txt' | 'html' | 'json' | 'other' | 'unknown'

export function normalizeLiveFormat(raw?: string | null): LiveFormatKind {
  const s = (raw || '').trim().toLowerCase()
  if (!s) return 'unknown'
  if (s === 'm3u' || s === 'm3u8') return 'm3u'
  if (s === 'txt' || s === 'text') return 'txt'
  if (s === 'html' || s === 'htm') return 'html'
  if (s === 'json') return 'json'
  return 'other'
}

/** 老数据 / 未刷新时按地址后缀推断格式（去掉 query / hash）。 */
export function inferLiveFormatFromSpec(spec?: string | null): LiveFormatKind {
  const path = (spec || '').trim().split('#')[0].split('?')[0]
  if (/\.m3u8?$/i.test(path)) return 'm3u'
  if (/\.txt$/i.test(path)) return 'txt'
  if (/\.html?$/i.test(path)) return 'html'
  if (/\.json$/i.test(path)) return 'json'
  return 'unknown'
}

export function liveFormatOfSource(
  source: Pick<LiveSource, 'spec' | 'format'>,
): LiveFormatKind {
  const fromBackend = normalizeLiveFormat(source.format)
  return fromBackend === 'unknown' ? inferLiveFormatFromSpec(source.spec) : fromBackend
}

export function liveFormatLabel(format?: string | null): string {
  switch (normalizeLiveFormat(format)) {
    case 'm3u':
      return 'M3U 配置'
    case 'txt':
      return 'TXT 配置'
    case 'html':
      return 'HTML 直播'
    case 'json':
      return 'JSON 直播'
    case 'other':
      return '其他直播'
    default:
      return '待识别'
  }
}
