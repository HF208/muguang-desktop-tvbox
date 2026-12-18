# -*- coding: utf-8 -*-
"""mpv 也改成完全铺满（panscan=1.0），与内置内核行为一致。"""
p = r"D:\暮光\src-tauri\src\player\mpv.rs"
t = open(p, encoding="utf-8").read()

old = """        //
        // 用 0.35 的**温和裁切**：轻微放大填掉两侧/上下的大部分黑边，
        // 但只裁掉约 3% 的画面边缘（台标、水印这类），
        // 不会像 panscan=1.0 那样把人像头部或字幕切掉。
        //
        // user 想完全无黑边可把这里改成 1.0；想完全看全画面改成 0。
        push("--panscan=0.35");"""

new = """        //
        // 用户要求「普通窗口和全屏都要铺满」，所以用 1.0 = 完全裁切填满，
        // 和内置内核的 `object-fit: cover` 行为一致。
        //
        // 代价是画面边缘会被裁掉（1.0 会裁掉最多约 12%）。
        // 想完整看全画面可以按 mpv 的 `A` 键循环 panscan。
        push("--panscan=1.0");"""

assert old in t, "panscan block not found"
t = t.replace(old, new, 1)
open(p, "w", encoding="utf-8", newline="\n").write(t)
print("mpv panscan -> 1.0")
