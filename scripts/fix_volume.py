# -*- coding: utf-8 -*-
"""修音量：内置内核缺 volumechange 监听，导致调音量后 UI 不更新。

## 问题链

1. `cmd('volume', v)` → `ve.setVolume(v)` → 直接改 `video.volume`
2. 但 VideoEngine **没有监听 `volumechange`**，所以 `onState` 不会被调用
3. `veState.volume` 保持旧值 → 音量滑块 value 不变（弹回原位）
4. 用户看到的就是「上下键和滚轮没起作用」

实际上音量嘴确实变了，只是界面不反映，而且连续按键时每次都基于旧值计算，
导致「按 10 次只涨一小格」的错觉。
"""
p = r"D:\暮光\src\components\VideoEngine.tsx"
t = open(p, encoding="utf-8").read()

# 1) 加 volumechange 监听
old = """    v.addEventListener('loadedmetadata', onMeta)
    v.addEventListener('error', onErr)"""
new = """    v.addEventListener('loadedmetadata', onMeta)
    v.addEventListener('error', onErr)
    // 音量/静音变化必须监听：否则 setVolume 改完 DOM 后
    // onState 不触发，上层 veState.volume 停留在旧值，
    // 音量滑块弹回原位、键盘连按也基于旧值累加 —— 表现为「调音量没反应」。
    v.addEventListener('volumechange', onTime)"""
assert old in t, "listener block not found"
t = t.replace(old, new, 1)

# 2) 清理时也要移除
old2 = """      v.removeEventListener('loadedmetadata', onMeta)
      v.removeEventListener('error', onErr)"""
new2 = """      v.removeEventListener('loadedmetadata', onMeta)
      v.removeEventListener('error', onErr)
      v.removeEventListener('volumechange', onTime)"""
assert old2 in t, "cleanup block not found"
t = t.replace(old2, new2, 1)

open(p, "w", encoding="utf-8", newline="\n").write(t)
print("added volumechange listener")
