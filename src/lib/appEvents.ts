// appEvents.ts — 前端内部的事件广播。
//
// ## 为什么不用 Tauri 的 emit
//
// Tauri 的 `emit` 是「前端 ↔ Rust」跨进程通道。有些通知纯粹是前端组件之间的事
// （比如「设置页改了天气城市」→「标题栏重新取一次天气」），走后端绕一圈
// 既慢又没必要。这里用浏览器自带的 CustomEvent 做同进程广播。
//
// ## 用法
//
// ```ts
// // 发送
// emitApp('weather:refresh')
//
// // 订阅（返回取消函数，务必在 useEffect 清理里调用）
// useEffect(() => onApp('weather:refresh', load), [])
// ```

/** 全站事件名 */
export type AppEvent =
  /** 天气城市被修改，标题栏应重新拉取 */
  | 'weather:refresh'
  /**
   * 当前订阅被切换（或订阅内容被重新解析）。
   *
   * 有些订阅（如藤原）**自带直播源**，所以切换订阅不只是换点播站点，
   * 直播页的分组也要跟着换。订阅页/点播页切换成功后广播这个事件，
   * 直播页收到就重新拉一次 `live_groups`。
   */
  | 'sub:changed'

const TARGET = typeof window !== 'undefined' ? window : null

/** 广播一个事件 */
export function emitApp(name: AppEvent, detail?: unknown): void {
  if (!TARGET) return
  TARGET.dispatchEvent(new CustomEvent(`mediahub:${name}`, { detail }))
}

/** 订阅一个事件，返回取消订阅函数 */
export function onApp(name: AppEvent, cb: (detail?: unknown) => void): () => void {
  if (!TARGET) return () => {}
  const handler = (e: Event) => cb((e as CustomEvent).detail)
  TARGET.addEventListener(`mediahub:${name}`, handler)
  return () => TARGET.removeEventListener(`mediahub:${name}`, handler)
}
