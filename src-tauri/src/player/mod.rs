//! 播放器模块：mpv 嵌入 + HWND/DPI 管理 + GPU 能力探测。
//!
//! 核心决策：**绝不用 WebView `<video>` 播视频**。
//! 原因：WebView2 对 HEVC / HLS+TS / PGS 字幕支持极差，且用户机器上
//! 缺少 Media Feature Pack 时连 H.264 都放不出。mpv 走 ffmpeg 自带解码器，不受系统影响。
//!
//! 嵌入方式：把 mpv 作为**独立子窗口**嵌入到 Tauri 主窗口内。
//! `--wid` 传父窗口 HWND，由 Windows 负责合成；Rust 侧负责在 WebView 上方的
//! **空区域**（前端用 `<div id="mpv-slot">` 占位并通过 setRect 同步坐标）定位子窗口。

pub mod gpu;
pub mod ipc;
pub mod mpv;
pub mod official;
pub mod proxy;
pub mod resolve;

pub use gpu::HwDecodeMode;
pub use mpv::MpvPlayer;
pub use proxy::StreamProxy;
