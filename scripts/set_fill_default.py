# -*- coding: utf-8 -*-
"""画面始终铺满容器（普通窗口 + 全屏都用 cover）。

## 需求澄清

用户之前说「普通窗口画面显示不完整」+ 截图画红框标出四周黑边，
意思是**窗口区域没被画面占满**，不是画面被裁切。

所以正确做法是 `object-fit: cover`：等比放大到填满容器，
溢出部分裁掉。代价是画面边缘会被裁，但视觉上没有黑边。

同时提供 `A` 键在「铺满」和「完整」之间切换，
让用户自己在「无黑边」和「不裁画面」之间取舍。
"""

p = r"D:\暮光\src\pages\Player.tsx"
t = open(p, encoding="utf-8").read()

# 1) fillMode 默认改为 true（铺满）
old = """  /**
   * 是否铺满画面（裁切两侧填满，代价是丢掉画面边缘）。
   *
   * 这是「黑边」问题的正解：16:9 视频放进非 16:9 的窗口，
   * 要么留黑边（完整）、要么裁切（无黑边）—— 物理上不可能两者兼得。
   * 所以给用户一个开关，按 `A` 切换（沿用 mpv 的习惯）。
   * 默认 false = 完整显示，不切画面。
   */
  const [fillMode, setFillMode] = useState(false)"""

new = """  /**
   * 是否铺满画面。
   *
   * 16:9 视频放进非 16:9 的窗口，要么留黑边、要么裁边 —— 物理上不可兼得。
   * 用户明确要求「普通窗口和全屏都要铺满」，所以默认 **true**（cover 裁切填满）。
   * 想完整看全画面（带黑边）可按 `A` 切回 contain。
   */
  const [fillMode, setFillMode] = useState(true)"""

assert old in t, "fillMode block not found"
t = t.replace(old, new, 1)

open(p, "w", encoding="utf-8", newline="\n").write(t)
print("fillMode default -> true")
