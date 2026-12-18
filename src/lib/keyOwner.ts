// keyOwner.ts — 键盘归属标记：播放页挂载期间，ESC/Backspace 归播放页独占
//
// ## 为什么需要
//
// 播放页（PlayerPage）和全局导航层（useSpatialNav）都监听 window 的 keydown，
// 且都用**捕获阶段**。同一个 target、同一个阶段的监听器按**注册顺序**执行。
//
// 正常情况：React 挂载时子组件 effect 先执行，播放页注册在前，能先吃掉按键。
// 但只要播放页的 effect 因依赖变化重跑（全屏状态一变就会），它就会先移除再
// 重新添加 —— 这一下就排到了导航层后面，于是 ESC 先被导航层当成
// 「返回上一页」处理，直接弹栈回详情页（画面还全屏着）。
//
// 光靠 stopImmediatePropagation 挡不住「先跑的那个」。
// 所以用这个标记让导航层主动让路，与监听器顺序无关。
let ownerActive = false

/** 播放页挂载/卸载时置位 */
export const setPlayerOwnsKeys = (on: boolean): void => {
  ownerActive = on
}

/** 导航层在消费 ESC/Backspace 前询问：这个按键是否归播放页 */
export const playerOwnsKeys = (): boolean => ownerActive
