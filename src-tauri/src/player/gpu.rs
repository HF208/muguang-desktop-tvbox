//! GPU / 硬解能力探测。
//!
//! 为什么要自己探测而不是相信 mpv 的 auto：
//! - Intel HD 4000/500（Win10 老笔记本）对部分 HEVC 配置会失败，mpv 的 auto
//!   可能回退到软解，4K 直接卡死；提前知道型号就能直接给低码率提示。
//! - 虚拟机 / 远程桌面下 D3D11 不可用，必须强制软解。
//! - N 版 Windows 与 LTSC 缺 HEVC 系统解码器，但 mpv 自带 ffmpeg 解码器不受影响——
//!   这一条正是选 mpv 的核心原因。
//!
//! 实现方式：调用 `dxdiag` 或 WMI 太慢，直接枚举显示适配器注册表键（毫秒级）。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HwDecodeMode {
    /// 自动安全模式：失败自动回退软解（默认）
    AutoSafe,
    /// 强制 D3D11VA
    D3d11va,
    /// 强制 DXVA2（老卡兜底）
    Dxva2,
    /// 纯软解
    Software,
}

impl HwDecodeMode {
    pub fn to_mpv(self) -> &'static str {
        match self {
            HwDecodeMode::AutoSafe => "auto-safe",
            HwDecodeMode::D3d11va => "d3d11va",
            HwDecodeMode::Dxva2 => "dxva2",
            HwDecodeMode::Software => "no",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuProfile {
    /// 厂商：intel / nvidia / amd / microsoft(虚拟机) / unknown
    pub vendor: String,
    /// 适配器名（如 "Intel(R) UHD Graphics 630"）
    pub adapter: String,
    /// 是否检测到可用的 D3D11 设备
    pub d3d11: bool,
    /// 推荐硬解模式
    pub recommended: HwDecodeMode,
    /// 是否处于远程会话（远程桌面下 D3D11 常不可用）
    pub remote_session: bool,
    /// 用户可读的说明（用于"关于"页展示）
    pub note: String,
}

impl Default for GpuProfile {
    fn default() -> Self {
        GpuProfile {
            vendor: "unknown".into(),
            adapter: "未知显卡".into(),
            d3d11: false,
            recommended: HwDecodeMode::AutoSafe,
            remote_session: false,
            note: "未能探测到显卡信息，将使用自动模式".into(),
        }
    }
}

/// 探测当前机器的 GPU 与推荐硬解模式。
pub fn detect() -> GpuProfile {
    let adapters = read_display_adapters();
    let remote = is_remote_session();

    if adapters.is_empty() {
        let mut p = GpuProfile::default();
        p.remote_session = remote;
        if remote {
            p.recommended = HwDecodeMode::Software;
            p.note = "检测到远程桌面会话，已切换为软解以保证画面正常".into();
        }
        return p;
    }

    // 取第一个非 "Microsoft Basic" 的适配器。
    let chosen = adapters
        .iter()
        .find(|a| !a.to_ascii_lowercase().contains("basic render"))
        .cloned()
        .unwrap_or_else(|| adapters[0].clone());

    let lower = chosen.to_ascii_lowercase();
    let vendor = if lower.contains("nvidia") {
        "nvidia"
    } else if lower.contains("amd") || lower.contains("radeon") || lower.contains("ati ") {
        "amd"
    } else if lower.contains("intel") {
        "intel"
    } else if lower.contains("microsoft") || lower.contains("vmware") || lower.contains("virtualbox")
    {
        "microsoft"
    } else {
        "unknown"
    };

    // 老 Intel 核显识别：HD 4000/4400/4600/5000 属于 Ivy/Haswell/Broadwell，
    // 对 HEVC 支持残缺，直接给出提示。
    let old_intel = vendor == "intel"
        && ["hd graphics 4000", "hd graphics 4400", "hd graphics 4600", "hd graphics 5000", "hd graphics 500"]
            .iter()
            .any(|k| lower.contains(k));

    let (recommended, note) = if remote {
        (
            HwDecodeMode::Software,
            "检测到远程桌面/虚拟会话，D3D11 常不可用，已切换软解".to_string(),
        )
    } else if vendor == "microsoft" {
        (
            HwDecodeMode::Software,
            "检测到虚拟显卡，硬解不可用，已切换软解".to_string(),
        )
    } else if old_intel {
        (
            HwDecodeMode::Dxva2,
            "检测到较老的 Intel 核显，硬解能力有限；4K 内容可能卡顿".to_string(),
        )
    } else {
        (
            HwDecodeMode::D3d11va,
            format!("已启用 D3D11VA 硬解（{chosen}）"),
        )
    };

    GpuProfile {
        vendor: vendor.to_string(),
        adapter: chosen,
        d3d11: !remote && vendor != "microsoft",
        recommended,
        remote_session: remote,
        note,
    }
}

/// 读取显示适配器列表。
fn read_display_adapters() -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut out = Vec::new();
        // 注册表路径比 WMI 快一个数量级，且不需要 COM 初始化。
        // HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0000\DriverDesc
        // creation_flags 必须加：否则打开「播放器硬解」设置会闪控制台黑框。
        let base = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
        if let Ok(o) = std::process::Command::new("reg")
            .args(["query", &format!("HKLM\\{base}"), "/s", "/v", "DriverDesc"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            for line in String::from_utf8_lossy(&o.stdout).lines() {
                if let Some(idx) = line.find("REG_SZ") {
                    let v = line[idx + "REG_SZ".len()..].trim();
                    if !v.is_empty() {
                        out.push(v.to_string());
                    }
                }
            }
        }
        out.dedup();
        out
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// 是否处于远程桌面会话。
fn is_remote_session() -> bool {
    #[cfg(target_os = "windows")]
    {
        // GetSystemMetrics(SM_REMOTESESSION) == 1 表示远程会话。
        #[link(name = "user32")]
        extern "system" {
            fn GetSystemMetrics(index: i32) -> i32;
        }
        const SM_REMOTESESSION: i32 = 0x1000;
        unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// 构建 mpv 的硬件解码相关参数。
pub fn hwdec_args(profile: &GpuProfile, user_mode: Option<HwDecodeMode>) -> Vec<String> {
    let mode = user_mode.unwrap_or(profile.recommended);
    let mut args = vec![
        format!("--hwdec={}", mode.to_mpv()),
        // gpu-next + d3d11 在 Win10/11 上是当前最稳的组合
        "--vo=gpu-next".to_string(),
        "--gpu-api=d3d11".to_string(),
        // 硬解失败时不要黑屏，让 ffmpeg 软解接管
        "--hwdec-extra-frames=4".to_string(),
    ];
    if profile.remote_session {
        args.push("--vo=gpu".to_string());
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 推荐参数非空() {
        let p = GpuProfile::default();
        let a = hwdec_args(&p, None);
        assert!(a.iter().any(|x| x.starts_with("--hwdec=")));
        assert!(a.iter().any(|x| x == "--vo=gpu-next"));
    }

    #[test]
    fn 模式映射() {
        assert_eq!(HwDecodeMode::AutoSafe.to_mpv(), "auto-safe");
        assert_eq!(HwDecodeMode::Software.to_mpv(), "no");
    }
}
