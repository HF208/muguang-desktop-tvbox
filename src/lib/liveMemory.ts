// liveMemory.ts — 直播上次观看频道的本地记忆（直播页与播放页换台共用）。

/** localStorage 键名沿用旧值，保证升级后仍能恢复上次频道。 */
export const LAST_LIVE_CHANNEL_KEY = 'mediahub.live.lastChannel.v1'

export function readLastLiveChannelId(): string {
  try {
    return localStorage.getItem(LAST_LIVE_CHANNEL_KEY) ?? ''
  } catch {
    return ''
  }
}

export function rememberLiveChannelId(id: string): void {
  if (!id) return
  try {
    localStorage.setItem(LAST_LIVE_CHANNEL_KEY, id)
  } catch {
    /* 隐私模式或配额满不影响播放 */
  }
}
