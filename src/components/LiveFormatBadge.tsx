import { liveFormatLabel, normalizeLiveFormat } from '../lib/liveFormat'
import './LiveFormatBadge.css'

interface LiveFormatBadgeProps {
  format?: string
  className?: string
}

/** 直播源配置格式徽标：M3U 配置 / TXT 配置 / HTML 直播 / 待识别。 */
export function LiveFormatBadge({ format, className }: LiveFormatBadgeProps) {
  const kind = normalizeLiveFormat(format)
  const label = liveFormatLabel(kind)
  return (
    <span
      className={['livefmt', `livefmt--${kind}`, className].filter(Boolean).join(' ')}
      title={
        kind === 'unknown'
          ? '尚未识别直播源格式，刷新直播源后显示'
          : `直播源配置格式：${label}`
      }
    >
      {label}
    </span>
  )
}
