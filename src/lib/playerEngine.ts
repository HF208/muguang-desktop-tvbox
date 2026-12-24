// playerEngine.ts — 播放内核偏好（内置 <video> / mpv）。
//
// ## 两套内核的差异
//
// | | 内置 <video>+hls.js | mpv |
// |---|---|---|
// | 交互 | 点击暂停/拖动/全屏都是 Web 原生，最顺 | 独立窗口，靠 mpv 自己的 OSC |
// | 解码 | 受 WebView2 限制：H.265 要系统 HEVC 扩展 | 自带解码器，H.265/AV1 都能放 |
// | 私有协议 | 不支持 | 支持 |
//
// 2026-12-23：默认内核改为 mpv（按用户要求「播放器直接默认 mpv」）。
// mpv 自带解码器，H.265/AV1 都能放，不再依赖系统 HEVC 扩展。

/** 可选内核 */
export type PlayerEngine = 'builtin' | 'mpv'

const KEY = 'mediahub.player.engine.v1'

/** 读取偏好；未设置时默认 mpv（2026-12-23 起） */
export function getPlayerEngine(): PlayerEngine {
  try {
    const v = localStorage.getItem(KEY)
    if (v === 'mpv' || v === 'builtin') return v
  } catch {
    /* localStorage 不可用时忽略 */
  }
  return 'mpv'
}

/** 保存偏好 */
export function setPlayerEngine(e: PlayerEngine): void {
  try {
    localStorage.setItem(KEY, e)
  } catch {
    /* 忽略 */
  }
  // 广播出去：正在播放的页面可以据此热切换
  window.dispatchEvent(new CustomEvent('mediahub:player-engine', { detail: e }))
}

/** 订阅偏好变化 */
export function onPlayerEngineChange(cb: (e: PlayerEngine) => void): () => void {
  const h = (ev: Event) => cb((ev as CustomEvent).detail as PlayerEngine)
  window.addEventListener('mediahub:player-engine', h)
  return () => window.removeEventListener('mediahub:player-engine', h)
}

/**
 * ## 「网页兜底播放」开关（默认关闭）
 *
 * 官源（芒果/腾讯/优酷/爱奇艺/哔哩）给的 `play()` 结果常常是**站内播放页**
 * 而不是直链。所有解析接口都失败时，历史行为是最后打开应用内 WebView
 * 让站内播放器自己播 —— 那样虽然「能看到画面」，但：
 *
 *   · 控制条、进度、字幕全由对方决定，我们的上下集/选集/倍速全部失效；
 *   · 画面在 WebView 里，mpv 内核完全用不上；
 *   · 用户体验上就是「跳到外面去了」。
 *
 * 用户明确要求「必须内置和 mpv 内嵌播放」，所以这里默认 **关闭** 网页兜底：
 * 拿不到直链就如实报错（说清是哪个平台、什么原因），让用户换源或换解析线路，
 * 而不是悄悄把播放页打开。
 *
 * 需要网页兜底的场景（芒果会员片拿不到签名直链）可以在设置里打开。
 */
const WEB_FALLBACK_KEY = 'mediahub.player.webFallback.v1'

/** 是否允许「打不开直链就退到站内网页」。默认 false。 */
export function getWebFallbackAllowed(): boolean {
  try {
    return localStorage.getItem(WEB_FALLBACK_KEY) === '1'
  } catch {
    return false
  }
}

/** 保存「网页兜底」开关。 */
export function setWebFallbackAllowed(on: boolean): void {
  try {
    localStorage.setItem(WEB_FALLBACK_KEY, on ? '1' : '0')
  } catch {
    /* 忽略 */
  }
  window.dispatchEvent(new CustomEvent('mediahub:web-fallback', { detail: on }))
}
