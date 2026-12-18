# -*- coding: utf-8 -*-
"""修音量键：上下键/滚轮读的是 mpv 的 state，内置内核下应读统一的 volume。

## 问题

键盘上下键和滚轮都写成：
    cmd('volume', (state?.volume ?? 100) + 5)

`state` 是 **mpv** 的状态。内置内核下音量在 `veState.volume`，
`state` 可能是 null 或停留在 100 —— 于是：
- 每次按键都基于 100 计算 → 永远调到 105，看起来「没反应」
- 连续按键不会累加

修法：统一读已经合成好的 `volume`（它在下面已经按内核分好流了）。
"""
p = r"D:\暮光\src\pages\Player.tsx"
t = open(p, encoding="utf-8").read()

# 1) ArrowUp
old_up = """        case 'ArrowUp':
          ev.preventDefault()
          void cmd('volume', Math.min(130, (state?.volume ?? 100) + 5))
          break"""
new_up = """        case 'ArrowUp':
          ev.preventDefault()
          // 用统一的 volume（已按当前内核分流），不要读 state.volume ——
          // 那是 mpv 的状态，内置内核下它不会变。
          void cmd('volume', Math.min(130, volumeRef.current + 5))
          break"""
assert old_up in t, "arrowup not found"
t = t.replace(old_up, new_up, 1)

# 2) ArrowDown
old_dn = """        case 'ArrowDown':
          ev.preventDefault()
          void cmd('volume', Math.max(0, (state?.volume ?? 100) - 5))
          break"""
new_dn = """        case 'ArrowDown':
          ev.preventDefault()
          void cmd('volume', Math.max(0, volumeRef.current - 5))
          break"""
assert old_dn in t, "arrowdown not found"
t = t.replace(old_dn, new_dn, 1)

# 3) 滚轮
old_wh = """      onWheel={(e) => {
        e.preventDefault()
        // 向上滚=变大（deltaY < 0）
        const delta = e.deltaY < 0 ? 5 : -5
        void cmd('volume', Math.min(130, Math.max(0, (state?.volume ?? 100) + delta)))
      }}"""
new_wh = """      onWheel={(e) => {
        e.preventDefault()
        // 向上滚=变大（deltaY < 0）
        const delta = e.deltaY < 0 ? 5 : -5
        void cmd('volume', Math.min(130, Math.max(0, volumeRef.current + delta)))
      }}"""
assert old_wh in t, "wheel not found"
t = t.replace(old_wh, new_wh, 1)

# 4) 加 volumeRef：键盘/滚轮是高频操作，用 ref 读最新值避免闭包旧值
anchor = "  const fullscreenRef = useRef(false)"
assert anchor in t
t = t.replace(
    anchor,
    anchor + """
  /** 音量 ref：键盘连按、滚轮连续触发时读最新值（闭包会拿旧 state） */
  const volumeRef = useRef(100)""",
    1,
)

# 5) ref 跟随统一 volume 更新（插在 pos/dur/volume 声明之后）
anchor2 = "  const volume = engine === 'builtin' ? veState.volume : (state?.volume ?? 100)"
assert anchor2 in t
t = t.replace(
    anchor2,
    anchor2 + "\n  // 每次渲染同步到 ref，供键盘/滚轮这类事件回调读取\n  volumeRef.current = volume",
    1,
)

open(p, "w", encoding="utf-8", newline="\n").write(t)
print("volume keys now use unified volume via ref")
