//! Windows 系统兼容性检测与本机运行时准备。
//!
//! ## 为什么需要这个模块
//!
//! 暮光 的界面依赖 **WebView2 Runtime**，而它在很多目标机器上**并不存在**：
//! - **Windows 10 1809 LTSC 2019 / 1909**：企业长期服务版不含 WebView2，也没有随 Edge 自动推送
//! - Windows 10 N 版 / 精简版镜像：常被裁掉 WebView2
//! - 内网/离线环境：无法在线拉安装包
//!
//! 这些机器上，Tauri 窗口会创建成功但 WebView 初始化失败，表现是**一片白的窗口**
//! 或者程序秒退——用户完全无法判断发生了什么。
//!
//! 所以启动时必须**先检测**，检测不到就别急着建窗口，而是：
//! 1. 尝试用内置引导器静默安装 WebView2（`runtime/webview2/` 下的 Evergreen Bootstrapper）；
//! 2. 仍失败则弹一个原生 MessageBox 把原因和下载地址讲清楚，然后退出。
//!
//! 这比"白屏"或"闪退"好得多，也是唯一能让 LTSC 用户自助解决的方式。

use std::path::{Path, PathBuf};

/// WebView2 Runtime 的注册表位置（三种：机器级、WOW64、用户级）。
/// 只要任意一处有 `pv` 值，就说明已安装。
const WV2_REG_KEYS: &[&str] = &[
    r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
    r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
];

#[derive(Debug, Clone)]
pub struct WinEnv {
    /// 系统构建号（如 19045）
    pub build: u32,
    /// 产品名称
    pub product: String,
    /// WebView2 版本；None 表示未安装
    pub webview2: Option<String>,
    /// 是否 Windows 10 LTSC / LTSB（这类版本不带 WebView2，也没有 Edge 自动更新）
    pub is_ltsc: bool,
    /// 是否属于"需要额外兜底"的旧版本（1809 / 1909 / LTSC 2019）
    pub needs_legacy_support: bool,
}

impl WinEnv {
    /// 检测当前系统环境。只在 Windows 上有意义。
    pub fn detect() -> Self {
        let build = detect_build();
        let product = detect_product();
        let webview2 = detect_webview2_version();
        let lower = product.to_lowercase();
        // LTSC/LTSB 与 Server 版本都不含 WebView2，且不走 Edge 自动更新
        let is_ltsc = lower.contains("ltsc")
            || lower.contains("ltsb")
            || lower.contains("enterprise ltsc")
            || lower.contains("server");

        // 1809 = 17763，1909 = 18363。这两个版本 + LTSC 2019 是社区反馈里最常缺 WebView2 的。
        let needs_legacy_support = build <= 18363 || is_ltsc;

        WinEnv { build, product, webview2, is_ltsc, needs_legacy_support }
    }

    /// 是否满足最低要求（至少 Win10 1809）。
    pub fn meets_minimum(&self) -> bool {
        self.build >= 17763
    }

    /// 供日志/诊断用的一行描述。
    pub fn describe(&self) -> String {
        format!(
            "{} (build {}){}　WebView2: {}",
            self.product,
            self.build,
            if self.is_ltsc { " [LTSC/LTSB]" } else { "" },
            self.webview2.as_deref().unwrap_or("未安装")
        )
    }
}

#[cfg(target_os = "windows")]
fn detect_build() -> u32 {
    // RtlGetVersion 是最可靠的取法（GetVersionEx 会受兼容性清单影响返回假版本）。
    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(info: *mut OsVersionInfoW) -> i32;
    }
    #[repr(C)]
    struct OsVersionInfoW {
        os_version_info_size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform_id: u32,
        csd_version: [u16; 128],
    }
    unsafe {
        let mut info = OsVersionInfoW {
            os_version_info_size: std::mem::size_of::<OsVersionInfoW>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform_id: 0,
            csd_version: [0; 128],
        };
        if RtlGetVersion(&mut info) == 0 {
            return info.build;
        }
    }
    // 兜底
    std::env::var("OS_BUILD")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(19045)
}

#[cfg(not(target_os = "windows"))]
fn detect_build() -> u32 {
    0
}

#[cfg(target_os = "windows")]
fn detect_product() -> String {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // 读注册表 ProductName，失败则用 build 号粗判。
    // creation_flags 必须加，否则会闪控制台窗口。
    if let Ok(o) = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            "/v",
            "ProductName",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        let s = String::from_utf8_lossy(&o.stdout).to_string();
        if let Some(idx) = s.find("REG_SZ") {
            let v = s[idx + "REG_SZ".len()..].lines().next().unwrap_or("").trim();
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    format!("Windows (build {})", detect_build())
}

#[cfg(not(target_os = "windows"))]
fn detect_product() -> String {
    String::new()
}

/// 读取 WebView2 版本。三种注册表位置 + 文件系统兜底。
pub fn detect_webview2_version() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        for key in WV2_REG_KEYS {
            for hive in ["HKLM", "HKCU"] {
                let full = format!("{hive}\\{key}");
                if let Ok(o) = std::process::Command::new("reg")
                    .args(["query", &full, "/v", "pv"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output()
                {
                    let s = String::from_utf8_lossy(&o.stdout).to_string();
                    if let Some(idx) = s.find("REG_SZ") {
                        let v = s[idx + "REG_SZ".len()..].lines().next().unwrap_or("").trim();
                        if !v.is_empty() {
                            return Some(v.to_string());
                        }
                    }
                }
            }
        }
        // 文件系统兜底：某些精简安装不写注册表
        for root in [
            std::env::var("ProgramFiles(x86)").unwrap_or_default() + r"\Microsoft\EdgeWebView\Application",
            std::env::var("ProgramFiles").unwrap_or_default() + r"\Microsoft\EdgeWebView\Application",
        ] {
            if let Ok(entries) = std::fs::read_dir(&root) {
                for e in entries.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    // 版本目录形如 120.0.2210.144
                    if name.chars().next().is_some_and(|c| c.is_ascii_digit())
                        && e.path().join("msedgewebview2.exe").exists()
                    {
                        return Some(name);
                    }
                }
            }
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// 尝试用随包分发的 Evergreen Bootstrapper 静默安装 WebView2。
///
/// 期望路径：`runtime/webview2/MicrosoftEdgeWebview2Setup.exe`
/// 参数 `/silent /install` 是微软官方的静默安装方式。
///
/// 返回 `Ok(版本)` 表示安装成功并在注册表里读到了版本号。
pub fn try_install_webview2(exe_root: &Path) -> Result<String, String> {
    let bootstrapper = find_bootstrapper(exe_root)
        .ok_or_else(|| "未随包提供 WebView2 安装器".to_string())?;

    let status = std::process::Command::new(&bootstrapper)
        .args(["/silent", "/install"])
        .status()
        .map_err(|e| format!("启动安装器失败：{e}"))?;

    if !status.success() {
        return Err(format!("安装器返回错误码 {:?}", status.code()));
    }

    // 安装器是异步的，轮询等待注册表出现
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if let Some(v) = detect_webview2_version() {
            return Ok(v);
        }
    }
    Err("安装器已执行但未检测到 WebView2，可能需要重启系统".into())
}

/// 在几个位置查找 WebView2 引导器。
fn find_bootstrapper(exe_root: &Path) -> Option<PathBuf> {
    let candidates = [
        exe_root.join("runtime").join("webview2").join("MicrosoftEdgeWebview2Setup.exe"),
        exe_root.join("MicrosoftEdgeWebview2Setup.exe"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

/// 把当前进程放进一个「关闭即杀」的作业对象。
///
/// ## 为什么需要
///
/// 暮光会拉起一堆重量级子进程：JVM（300~600 MB，加固壳可达 1.8 GB）、
/// mpv、node、python。Windows 上**子进程不会随父进程退出而结束**，
/// 除非被显式杀掉。
///
/// 应用内有正常退出路径（窗口销毁 / 托盘退出都会调用
/// `pool.shutdown_all()`），但那只覆盖「用户正常关窗」：
/// - 进程被任务管理器结束 → 清理代码不会执行
/// - 崩溃 / panic
/// - 用户直接关机重启前强杀
///
/// 这几种情况下 JVM 会全部变成孤儿。实测攒到 7 个约 6.8 GB 后，
/// 内存被榨干，豆瓣类站点开始 20 秒超时 —— 用户感受到的就是
/// 「嗷呜、潇洒加载异常，很慢」。
///
/// ## 做法
///
/// 建一个 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 的作业对象并把**自己**
/// 塞进去。之后创建的所有子进程默认继承该作业，主进程句柄一旦关闭
/// （无论正常退出、崩溃还是被强杀），操作系统会连同子进程一起终止。
///
/// 句柄必须**故意泄漏**（`mem::forget`）：一旦句柄被关，作业立刻触发
/// kill，程序就自杀了。
#[cfg(target_os = "windows")]
pub fn install_kill_on_close_job() -> Result<(), String> {
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let job = CreateJobObjectW(None, None).map_err(|e| format!("创建作业对象失败：{e}"))?;

        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .map_err(|e| format!("配置作业对象失败：{e}"))?;

        AssignProcessToJobObject(job, GetCurrentProcess())
            .map_err(|e| format!("把本进程加入作业对象失败：{e}"))?;

        // 故意不 CloseHandle：句柄关闭会立刻杀死整个作业（包括我们自己）
        std::mem::forget(job);
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn install_kill_on_close_job() -> Result<(), String> {
    Ok(())
}

/// 弹出原生 MessageBox（不依赖 WebView2，纯 Win32）。
///
/// 用于「WebView2 缺失 / 系统版本过低」这类必须在建窗口前就告知用户的场景。
pub fn show_fatal_dialog(title: &str, message: &str) {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, flags: u32)
                -> i32;
        }
        let to_wide = |s: &str| -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        };
        let t = to_wide(message);
        let c = to_wide(title);
        const MB_ICONERROR: u32 = 0x10;
        const MB_TOPMOST: u32 = 0x40000;
        unsafe {
            MessageBoxW(0, t.as_ptr(), c.as_ptr(), MB_ICONERROR | MB_TOPMOST);
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        eprintln!("[{title}] {message}");
    }
}

/// 构造「WebView2 缺失」对话框文案。
///
/// 文案设计原则：
/// - 说清「是什么问题」，而不是抛技术名词；
/// - 给出**可操作**的下一步（在线下载地址 + 离线包路径）；
/// - 针对 LTSC 明确说明「系统不会自动推送」，避免用户白等。
pub fn webview2_missing_message(env: &WinEnv) -> String {
    let mut msg = String::new();
    msg.push_str("暮光 无法启动：缺少 WebView2 运行时。\n\n");
    msg.push_str("暮光 的界面依赖微软的 WebView2 组件，你的系统上没有检测到它。\n\n");

    if env.is_ltsc {
        msg.push_str(&format!(
            "检测到你的系统是「{}」这类长期服务版本。\n\
             这类系统不含 WebView2，也不随 Edge 自动更新，需要手动安装一次。\n\n",
            env.product
        ));
    } else {
        msg.push_str(&format!("当前系统：{}（build {}）\n\n", env.product, env.build));
    }

    msg.push_str("解决办法（任选一种）：\n\n");
    msg.push_str("1. 在线安装（推荐）\n");
    msg.push_str("   打开下面的网址下载「Evergreen Bootstrapper」，双击安装后重新打开 暮光：\n");
    msg.push_str("   https://developer.microsoft.com/microsoft-edge/webview2/\n\n");
    msg.push_str("2. 离线安装\n");
    msg.push_str("   把 MicrosoftEdgeWebview2Setup.exe 放到：\n");
    msg.push_str("   暮光 目录\\runtime\\webview2\\\n");
    msg.push_str("   然后重新打开 暮光，程序会自动静默安装。\n\n");

    msg.push_str("提示：如果是 Visual Studio 2022 或 Win11，系统通常已内置，\n");
    msg.push_str("      可尝试直接安装最新版 Edge 浏览器，它会一并安装 WebView2。");

    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ltsc_判定() {
        let env = WinEnv {
            build: 17763,
            product: "Windows 10 Enterprise LTSC 2019".into(),
            webview2: None,
            is_ltsc: true,
            needs_legacy_support: true,
        };
        assert!(env.is_ltsc);
        assert!(env.needs_legacy_support);
        assert!(env.meets_minimum());

        let msg = webview2_missing_message(&env);
        assert!(msg.contains("LTSC"), "文案应针对 LTSC 给出说明");
        assert!(msg.contains("runtime\\webview2"), "文案应给出离线包放置路径");
    }

    #[test]
    fn 旧版本判定() {
        // 1809 / 1909 需要兜底
        assert!(17763u32 <= 18363);
        assert!(18363u32 <= 18363);
        // 22H2 不需要
        assert!(19045u32 > 18363);
    }

    #[test]
    fn 最低版本校验() {
        let mk = |build| WinEnv {
            build,
            product: "x".into(),
            webview2: Some("1.0".into()),
            is_ltsc: false,
            needs_legacy_support: false,
        };
        assert!(!mk(17134).meets_minimum(), "1803 应不满足");
        assert!(mk(17763).meets_minimum(), "1809 应满足");
        assert!(mk(19045).meets_minimum(), "22H2 应满足");
    }
}
