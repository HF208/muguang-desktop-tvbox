# -*- coding: utf-8 -*-
"""把 pendingSeek 的释放 effect 移到 pos 声明之后。"""
p = r"D:\暮光\src\pages\Player.tsx"
t = open(p, encoding="utf-8").read()

# 1) 摘掉刚才插入的块
block = """  /**
   * 释放 pendingSeek。
   *
   * 松手后滑块先显示目标值，等实际播放位置追上（差 < 1.5s）
   * 或超时 1.5s（seek 失败/源不支持精确 seek）才交还控制权。
   *
   * 没有这段：松手瞬间 pos 还是旧值，滑块会先弹回、再跳到目标，
   * 用户看到的就是「拖动不同步」。
   */
  useEffect(() => {
    if (pendingSeek === null) return
    // 位置已接近目标 → 立刻释放
    if (Math.abs(pos - pendingSeek) < 1500) {
      setPendingSeek(null)
      return
    }
    // 兜底：最多顶 1.5 秒，避免卡住不动
    const timer = window.setTimeout(() => setPendingSeek(null), 1500)
    return () => window.clearTimeout(timer)
  }, [pendingSeek, pos])

"""
assert block in t, "block not found"
t = t.replace(block, "", 1)

# 2) 插到 pos/dur/volume 声明之后
anchor = """  const volume = engine === 'builtin' ? veState.volume : (state?.volume ?? 100)"""
assert anchor in t, "volume decl not found"
t = t.replace(anchor, anchor + "\n\n" + block, 1)

open(p, "w", encoding="utf-8", newline="\n").write(t)
print("moved effect after pos decl")
