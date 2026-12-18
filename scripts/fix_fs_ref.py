# -*- coding: utf-8 -*-
"""把 fullscreen 的读取改成 ref，修 ESC 闭包读到旧值的问题。"""
p = r"D:\暮光\src\pages\Player.tsx"
t = open(p, encoding="utf-8").read()

# 1) 加 fullscreenRef
old = "  const [fullscreen, setFullscreen] = useState(false)"
new = """  const [fullscreen, setFullscreen] = useState(false)
  /**
   * fullscreen 的 ref 副本。
   *
   * keydown 监听器是**闭包**：虽然 effect 依赖里写了 fullscreen，
   * 但事件派发到闭包时读到的仍可能是注册那一刻的旧值。
   * 实测表现 = 双击进全屏后按 ESC 直接退出播放页（没走「先退全屏」分支）。
   *
   * 键盘这类跨渲染的读取一律走 ref，保证拿到最新状态。
   */
  const fullscreenRef = useRef(false)"""
assert old in t, "fullscreen state not found"
t = t.replace(old, new, 1)

# 2) 加 applyFullscreen（放在 fillMode 之前）
anchor = """  /**
   * 是否铺满画面（裁切两侧填满，代价是丢掉画面边缘）。"""
assert anchor in t, "fillMode anchor not found"
t = t.replace(
    anchor,
    """  /** 切换全屏（同步维护 ref，避免闭包读到旧值） */
  const applyFullscreen = useCallback((on: boolean) => {
    fullscreenRef.current = on
    setFullscreen(on)
  }, [])

""" + anchor,
    1,
)

# 3) ESC 分支改用 ref
old3 = """          if (fullscreen) {
            // 第一下 ESC：只退全屏，继续看片
            setFullscreen(false)
          } else {"""
new3 = """          if (fullscreenRef.current) {
            // 第一下 ESC：只退全屏，继续看片
            applyFullscreen(false)
          } else {"""
assert old3 in t, "esc branch not found"
t = t.replace(old3, new3, 1)

# 4) 其余 setFullscreen((v) => !v) 全部改用 ref
t = t.replace("setFullscreen((v) => !v)", "applyFullscreen(!fullscreenRef.current)")

open(p, "w", encoding="utf-8", newline="\n").write(t)
print("done")
print("剩余直接调用 setFullscreen 的行:")
for i, ln in enumerate(t.splitlines(), 1):
    if "setFullscreen" in ln:
        print(f"  L{i}: {ln.strip()[:90]}")
