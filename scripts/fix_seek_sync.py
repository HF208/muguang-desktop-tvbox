# -*- coding: utf-8 -*-
"""修进度条拖动「不同步」：松手后不要立刻回到旧 pos。

## 问题

松手时 `setDragging(null)` 让滑块立即受控于 `pos`，
但 `pos` 此刻还是**旧值**（播放器还没完成 seek，position 没刷新），
于是滑块先弹回原处、几百毫秒后才跳到目标位置 —— 用户看到的就是「拖完会跳一下」。

## 修法

松手后进入「等待确认」状态：仍显示本地目标值，
直到实际位置接近目标（或超时 1.5s）才释放控制权。
"""

p = r"D:\暮光\src\pages\Player.tsx"
t = open(p, encoding="utf-8").read()

# 1) 加 pendingSeek 状态
old = "  const [dragging, setDragging] = useState<number | null>(null)"
new = """  const [dragging, setDragging] = useState<number | null>(null)
  /**
   * 松手后「等待播放器追上」的目标位置。
   *
   * 松手瞬间播放器还没完成 seek，`pos` 仍是旧值。
   * 如果这时立刻让滑块受控于 `pos`，它会先弹回原处再跳到目标 —— 视觉上就是「不同步」。
   * 所以松手后继续显示目标值，等实际位置接近了再释放。
   */
  const [pendingSeek, setPendingSeek] = useState<number | null>(null)"""
assert old in t, "dragging state not found"
t = t.replace(old, new, 1)

# 2) 滑块 value：dragging > pendingSeek > pos
old2 = "                value={dragging !== null ? dragging : Math.min(pos, Math.max(1, dur))}"
new2 = """                value={
                  dragging !== null
                    ? dragging
                    : pendingSeek !== null
                      ? pendingSeek
                      : Math.min(pos, Math.max(1, dur))
                }"""
assert old2 in t, "value expr not found"
t = t.replace(old2, new2, 1)

# 3) 松手：设置 pendingSeek 而不是直接清空
old3 = """                onPointerUp={(e) => {
                  const v = Number((e.target as HTMLInputElement).value)
                  draggingRef.current = null
                  setDragging(null)"""
new3 = """                onPointerUp={(e) => {
                  const v = Number((e.target as HTMLInputElement).value)
                  draggingRef.current = null
                  // 不要立刻 setDragging(null)：先挂 pendingSeek 顶住显示，
                  // 等 pos 追上目标再释放（见下面的 effect）
                  setPendingSeek(v)
                  setDragging(null)"""
assert old3 in t, "pointerup not found"
t = t.replace(old3, new3, 1)

open(p, "w", encoding="utf-8", newline="\n").write(t)
print("added pendingSeek")
