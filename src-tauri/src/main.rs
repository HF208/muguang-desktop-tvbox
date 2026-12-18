// 暮光 入口（极薄壳）。
//
// Tauri 2 的标准布局是：所有逻辑放在 lib.rs 的 `run()` 里，main.rs 只调用它。
// 这样做的好处是同一份代码既能编译成桌面程序，也能被测试/移动端复用。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    mediahub_lib::run();
}
