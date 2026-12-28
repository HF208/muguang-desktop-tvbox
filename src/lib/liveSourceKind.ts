// liveSourceKind.ts — 判断独立直播源属于在线链接还是本地导入文件。
//
// 直播源里既有 m3u / txt 的 http(s) 链接，也有用户从本机选的文件
// （`D:\iptv\live.m3u`、`file:///...`、UNC 共享路径）。直播页左栏与
// 「直播源」管理弹窗都据此把「在线订阅」和「本地导入」分开分组。
import type { LiveSource } from './types'

/**
 * 是否为本地导入的直播源。
 *
 * - `file://` → 本地；
 * - 其它带 `scheme://` 的地址（http/https/rtmp/rtsp/udp…）→ 在线；
 * - 没有 scheme 的路径（Windows 盘符、UNC、普通文件路径）→ 本地。
 */
export function isLocalLiveSource(source: Pick<LiveSource, 'spec'>): boolean {
  const spec = (source.spec || '').trim()
  if (!spec) return false
  if (/^file:\/\//i.test(spec)) return true
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(spec)) return false
  return true
}
