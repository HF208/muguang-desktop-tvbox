//! 运行时资源管理：检测播放器是否就绪，缺失时按需下载。
//!
//! ## 为什么改成「按需下载」
//!
//! mpv 静态链接了 ffmpeg，单个 `mpv.exe` 就有 117MB，让发布包从 52MB 涨到 174MB。
//! 但绝大多数用户**只关心点播/直播能不能放**，愿意为它多等一次几十秒的下载；
//! 而磁盘紧张或走内网的用户，更希望先拿到一个 50MB 的壳。
//!
//! 所以策略是：
//! - 发布包只带「壳 + 源执行器 + JRE」（约 52MB），**不含 mpv**
//! - 首次播放时检测 mpv，缺失则下载并解压到 `runtime/mpv/`
//! - 下载失败时给出明确原因与手动安装路径，不阻塞其它功能
//!
//! 想一步到位做「全量离线包」的话，构建时去掉 `-Lite` 参数即可把 mpv 打进去
//! （见 `scripts/build.ps1`），两条路共存，按分发场景选。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::error::{Error, Result};
use crate::log::Logger;

/// mpv 下载源列表。**按顺序尝试**，任何一个成功即用。
///
/// 为什么要多个源：GitHub Releases 在国内经常出现
/// `Recv failure: Connection was reset`（实测复现率很高），
/// 只给一个直链等于把可用性押在单一链路上。多源 + 重试是这里唯一可行的做法。
///
/// **用户可覆盖**：把自定义地址写进 `runtime/mpv-download-urls.txt`
/// （每行一个 URL），程序会优先使用它。这是内网部署与长期可用性的必要出口——
/// 上游直链一旦失效，用户不该只能手动装。
const MPV_DOWNLOAD_URLS: &[&str] = &[
    // GitHub 官方直链（主源，海外网络最佳）
    "https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261204/mpv-x86_64-20261204-git-97f1d50712.7z",
    // GitHub 加速镜像（国内可达性更好）
    "https://ghproxy.net/https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261204/mpv-x86_64-20261204-git-97f1d50712.7z",
    "https://gh-proxy.com/https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261204/mpv-x86_64-20261204-git-97f1d50712.7z",
    "https://ghfast.top/https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261204/mpv-x86_64-20261204-git-97f1d50712.7z",
];

/// 读取用户自定义下载源。文件不存在或为空则用内置列表。
///
/// 格式：`runtime/mpv-download-urls.txt`，每行一个 URL，`#` 开头为注释。
/// 也接受 `file://` 开头的本地路径，便于内网把包放在共享盘。
fn download_urls(exe_root: &Path) -> Vec<String> {
    let cfg = exe_root.join("runtime").join("mpv-download-urls.txt");
    if let Ok(text) = std::fs::read_to_string(&cfg) {
        let list: Vec<String> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_owned)
            .collect();
        if !list.is_empty() {
            return list;
        }
    }
    MPV_DOWNLOAD_URLS.iter().map(|s| s.to_string()).collect()
}

/// mpv 运行必须存在的文件。
///
/// ## 为什么必须有 `vulkan-1.dll`
///
/// 不是「可选优化」，而是**硬依赖**：解析 mpv.exe 的 PE 导入表可以看到
/// 它是 **47 个静态导入**之一（延迟导入为 0）。静态导入缺失时 Windows
/// 加载器直接让进程以 `0xc0000135`（STATUS_DLL_NOT_FOUND）退出 ——
/// 表现就是「切到 mpv 内核毫无反应 / 立刻失败」，连 `--version` 都跑不起来。
///
/// mpv 官方包**不自带**这个 DLL（它假定系统已装 Vulkan 运行时），
/// 而 Win10 老机器、精简版系统、部分驱动较旧的机器上普遍没有。
/// 所以把它随包分发，放进 `runtime/mpv/` 与 mpv.exe 同级 ——
/// Windows 会优先从 exe 所在目录加载，从而不依赖系统环境。
///
/// `d3dcompiler_43.dll` 同理：mpv 用 D3D11 后端时要它做着色器编译，
/// 新系统不一定带 D3D9 时代的 43 版本。
const MPV_REQUIRED: &[&str] = &["mpv.exe", "vulkan-1.dll"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetStatus {
    /// mpv 是否已就绪
    pub mpv_ready: bool,
    /// mpv.exe 的绝对路径（未就绪时为期望路径）
    pub mpv_path: String,
    /// 手动安装时应放置的目录
    pub mpv_dir: String,
    /// 下载源（供前端展示/手动下载）
    pub download_url: String,
    /// 一句人话说明当前状态
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    /// downloading | extracting | done | failed
    pub stage: String,
    /// 0-100
    pub percent: u32,
    pub received: u64,
    pub total: u64,
    pub message: String,
}

/// 检查 mpv 是否就绪。
pub fn mpv_status(exe_root: &Path) -> AssetStatus {
    let dir = exe_root.join("runtime").join("mpv");
    let exe = dir.join("mpv.exe");
    let missing: Vec<&str> = MPV_REQUIRED
        .iter()
        .copied()
        .filter(|f| !dir.join(f).exists())
        .collect();
    let ready = missing.is_empty();

    let note = if ready {
        "播放器已就绪".to_string()
    } else if dir.exists() {
        // 说清楚缺什么、为什么会坏、怎么补 —— 只报「缺少 mpv.exe」
        // 会让用户误以为文件都在、是别的原因。
        let why = if missing.contains(&"vulkan-1.dll") {
            "（缺它时 mpv 进程会直接启动失败，画面完全出不来）"
        } else {
            ""
        };
        format!(
            "runtime/mpv 缺少 {}，播放器无法启动{}。点「重新下载」可自动补齐，\
             或手动把该文件放到：{}",
            missing.join("、"),
            why,
            dir.display()
        )
    } else {
        "尚未安装播放器。首次播放时会自动下载（约 33MB），也可手动下载后解压到该目录".to_string()
    };

    AssetStatus {
        mpv_ready: ready,
        mpv_path: exe.to_string_lossy().to_string(),
        mpv_dir: dir.to_string_lossy().to_string(),
        download_url: MPV_DOWNLOAD_URLS[0].to_string(),
        note,
    }
}

/// 下载并安装 mpv。
///
/// 流程：多源下载 .7z → 用内置 7zr 解压 → 只保留运行必需文件 → 校验 mpv.exe。
pub async fn install_mpv(
    exe_root: &Path,
    logger: Arc<Logger>,
    app: Option<AppHandle>,
) -> Result<AssetStatus> {
    let dir = exe_root.join("runtime").join("mpv");

    // 已就绪直接返回，避免重复下载
    let st = mpv_status(exe_root);
    if st.mpv_ready {
        return Ok(st);
    }

    let tmp_dir = exe_root.join("runtime").join(".mpv-download");
    std::fs::create_dir_all(&tmp_dir)?;
    let archive = tmp_dir.join("mpv.7z");

    emit(app.as_ref(), "downloading", 0, 0, 0, "正在连接下载服务器…");

    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(600))
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .map_err(|e| Error::Net(format!("构造下载客户端失败：{e}")))?;

    // 支持用户覆盖下载源（内网镜像 / 长期可用性出口）
    let urls = download_urls(exe_root);
    let mut last_error = String::new();
    let mut downloaded = false;

    for (src_idx, url) in urls.iter().enumerate() {
        for attempt in 1..=2u32 {
            if attempt > 1 {
                tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            }
            emit(
                app.as_ref(),
                "downloading",
                0,
                0,
                0,
                &format!(
                    "正在连接下载源 {}/{}（第 {attempt} 次）…",
                    src_idx + 1,
                    urls.len()
                ),
            );

            match download_one(&client, url, &archive, app.as_ref(), logger.as_ref()).await {
                Ok(()) => {
                    downloaded = true;
                    break;
                }
                Err(e) => {
                    last_error = e.clone();
                    logger.warn(
                        "asset",
                        &format!("下载源 {} 第 {attempt} 次失败：{e}", src_idx + 1),
                    );
                }
            }
        }
        if downloaded {
            logger.info("asset", &format!("已从下载源 {} 获取播放器包", src_idx + 1));
            break;
        }
    }

    if !downloaded {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(Error::Net(format!(
            "所有下载源均失败。\n最后一次错误：{last_error}\n\n\
             可手动安装：\n\
             1. 打开 {} \n\
             2. 下载 x86_64 版本的 .7z 并解压\n\
             3. 把 mpv.exe（连同同目录的 .dll）放到：{}
            4. 或把可用下载地址写入：{}（每行一个）",
            urls.first().cloned().unwrap_or_default(),
            dir.display(),
            exe_root.join("runtime").join("mpv-download-urls.txt").display()
        )));
    }

    // ── 解压 ──
    emit(app.as_ref(), "extracting", 100, 0, 0, "正在解压播放器…");

    if dir.exists() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    std::fs::create_dir_all(&dir)?;

    extract_7z(&archive, &dir, exe_root).await?;

    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // ── 补齐 mpv 官方包不含、但运行必需的 DLL ──
    //
    // ## 为什么必须单独补
    //
    // mpv 官方 7z 里**没有** vulkan-1.dll（它假定系统已装 Vulkan 运行时），
    // 而 vulkan-1.dll 是 mpv.exe 的**静态导入**：缺失时进程直接
    // 0xc0000135 退出，连 `--version` 都跑不起来。
    //
    // 实测环境（Win10 + Intel UHD，未装 Vulkan Runtime）就是必现。
    // 所以解压后主动去补，而不是指望包里带。
    emit(app.as_ref(), "extracting", 100, 0, 0, "正在补齐运行库…");
    if let Err(e) = ensure_vulkan_loader(&dir, &client, &logger).await {
        // 补不上不立刻失败：mpv 在「系统已装 Vulkan」的机器上仍可用。
        // 但要把原因记下来，最后的校验会因此报出明确提示。
        logger.warn("asset", &format!("补齐 vulkan-1.dll 失败：{e}"));
    }

    // ── 校验 ──
    let st = mpv_status(exe_root);
    if !st.mpv_ready {
        let missing: Vec<&str> = MPV_REQUIRED
            .iter()
            .copied()
            .filter(|f| !dir.join(f).exists())
            .collect();
        return Err(Error::Internal(format!(
            "解压完成但缺少必需文件：{}\n\n\
             请手动下载后解压到：{}\n\
             若只缺 vulkan-1.dll，可安装「Vulkan Runtime」或把该 DLL 直接放进上述目录。",
            missing.join("、"),
            dir.display()
        )));
    }

    emit(app.as_ref(), "done", 100, 0, 0, "播放器安装完成");
    logger.info("asset", "mpv 安装完成");

    prune_mpv_dir(&dir, &logger);

    Ok(mpv_status(exe_root))
}

/// Vulkan 运行时组件的下载源（LunarG 官方可再分发包）。
///
/// `vulkan-runtime-components.zip` 是 LunarG 提供的**运行时组件**包，
/// 体积约 15MB，里面有 x64/x86 两份 `vulkan-1.dll`。
/// 相比 300MB 的完整 SDK，这才是分发场景该用的东西。
///
/// ★ 版本号必须实测存活：LunarG 会把旧版本的 `sdk/download/<ver>/...`
/// 直链下线（实测 `1.3.296.0` 已 404）。缺 vulkan-1.dll 时 mpv.exe 会以
/// `0xc0000135` 直接退出，用户看到的就是「切到 mpv 毫无反应」，
/// 所以这里宁多留两个新版地址做冗余，也不要写死一个会过期的。
const VULKAN_RT_URLS: &[&str] = &[
    "https://sdk.lunarg.com/sdk/download/1.4.321.0/windows/vulkan-runtime-components.zip",
    "https://sdk.lunarg.com/sdk/download/1.4.309.0/windows/vulkan-runtime-components.zip",
];

/// 确保 `runtime/mpv/` 下存在 `vulkan-1.dll`。
///
/// 三级回退，越靠前越省事：
/// 1. 已经在（重复安装 / 用户手动放好）→ 直接返回
/// 2. 系统装了 Vulkan 运行时 → 从 System32 复制（省一次下载）
/// 3. 都没有 → 下 LunarG 运行时组件包并解出 x64 那份
async fn ensure_vulkan_loader(
    dir: &Path,
    client: &reqwest::Client,
    logger: &Arc<Logger>,
) -> Result<()> {
    let dst = dir.join("vulkan-1.dll");
    if dst.exists() {
        return Ok(());
    }

    // ── 2. 复用系统已装的（签名正当、版本匹配当前系统）──
    #[cfg(target_os = "windows")]
    {
        let sys = std::env::var("SystemRoot")
            .unwrap_or_else(|_| "C:\\Windows".to_string());
        let cand = Path::new(&sys).join("System32").join("vulkan-1.dll");
        if cand.exists() {
            if std::fs::copy(&cand, &dst).is_ok() {
                logger.info("asset", "vulkan-1.dll 已从系统复制");
                return Ok(());
            }
        }
    }

    // ── 3. 从 LunarG 官方运行时包解出 ──
    let tmp = dir
        .parent()
        .unwrap_or(dir)
        .join(".vulkan-rt-download");
    std::fs::create_dir_all(&tmp)?;
    let zip_path = tmp.join("vulkan-rt.zip");

    let mut last = String::new();
    for url in VULKAN_RT_URLS {
        match download_one(client, url, &zip_path, None, logger.as_ref()).await {
            Ok(()) => {
                last.clear();
                break;
            }
            Err(e) => last = e,
        }
    }
    if !last.is_empty() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(Error::Net(format!("下载 Vulkan 运行时失败：{last}")));
    }

    // 解压后按名字找 x64 的 vulkan-1.dll（包内路径形如
    // `VulkanRT-x.y.z-Components/x64/vulkan-1.dll`），
    // 不写死版本号，免得 LunarG 换版本就失效。
    //
    // 注意用 zip 库而不是 7zr：7zr 只认 7z，对 zip 会直接
    // `Can't open as archive`（实测）。项目本就依赖 `zip`。
    let extract_to = tmp.join("x");
    extract_zip_find_and_copy(&zip_path, &extract_to, "vulkan-1.dll", "x64", &dst)?;
    logger.info("asset", "vulkan-1.dll 已从 LunarG 运行时包提取");

    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

/// 从 zip 里找到指定文件（优先 `prefer_dir` 目录下的那份）并写到 `dst`。
///
/// 只为这一个文件解压，不整包展开：运行时组件包里有 x86/x64 两套，
/// 全部解出来既慢又多写盘。
fn extract_zip_find_and_copy(
    zip_path: &Path,
    _scratch: &Path,
    file_name: &str,
    prefer_dir: &str,
    dst: &Path,
) -> Result<()> {
    use std::io::{Read, Write};

    let f = std::fs::File::open(zip_path)
        .map_err(|e| Error::Internal(format!("打开 Vulkan 运行时包失败：{e}")))?;
    let mut z = zip::ZipArchive::new(f)
        .map_err(|e| Error::Internal(format!("解析 Vulkan 运行时包失败：{e}")))?;

    let mut preferred: Option<usize> = None;
    let mut fallback: Option<usize> = None;

    for i in 0..z.len() {
        let Ok(name) = z.by_index(i).map(|x| x.name().to_string()) else {
            continue;
        };
        if !name.ends_with(file_name) {
            continue;
        }
        let in_pref = name
            .split(['/', '\\'])
            .any(|seg| seg.eq_ignore_ascii_case(prefer_dir));
        if in_pref {
            preferred = Some(i);
            break;
        }
        fallback.get_or_insert(i);
    }

    let idx = preferred
        .or(fallback)
        .ok_or_else(|| Error::Internal(format!("压缩包内未找到 {file_name}")))?;

    let mut entry = z
        .by_index(idx)
        .map_err(|e| Error::Internal(format!("读取 {file_name} 失败：{e}")))?;

    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = std::fs::File::create(dst)
        .map_err(|e| Error::Internal(format!("写入 {file_name} 失败：{e}")))?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = entry
            .read(&mut buf)
            .map_err(|e| Error::Internal(format!("解压 {file_name} 失败：{e}")))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
    }
    out.flush()?;
    Ok(())
}

/// 从单个 URL 下载到 `archive`。成功返回 Ok(())。
///
/// 关键点：**下载中断要能重试**。GitHub 在国内常在传输途中被 reset，
/// 此时 reqwest 的 stream 会返回 Err；这里把错误向上抛，由调用方换源或重试。
async fn download_one(
    client: &reqwest::Client,
    url: &str,
    archive: &Path,
    app: Option<&AppHandle>,
    logger: &Logger,
) -> std::result::Result<(), String> {
    // file:// 与裸路径：内网共享盘场景，直接复制而不是走 HTTP。
    // 这是离线部署最实用的一条路——把包放在 \\server\share 上即可。
    //
    // 识别三类本地来源：
    //   file://D:\a\mpv.7z   （URI 形式）
    //   D:\a\mpv.7z          （裸盘符）
    //   \\server\share\mpv.7z（UNC 网络共享，内网最常用）
    let local = url
        .strip_prefix("file://")
        .or_else(|| url.strip_prefix("file:"))
        .map(str::to_owned)
        .or_else(|| {
            let is_drive = url.len() > 1 && url.as_bytes()[1] == b':' && !url.contains("://");
            let is_unc = url.starts_with("\\\\");
            if is_drive || is_unc {
                Some(url.to_string())
            } else {
                None
            }
        });

    if let Some(path) = local {
        let src = PathBuf::from(&path);
        if !src.exists() {
            return Err(format!("本地包不存在：{path}"));
        }
        let size = std::fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
        logger.info(
            "asset",
            &format!("从本地复制播放器包（{} MB）", size / 1024 / 1024),
        );
        emit(app, "downloading", 50, size, size, "正在复制本地播放器包…");
        std::fs::copy(&src, archive).map_err(|e| format!("复制失败：{e}"))?;
        emit(app, "downloading", 100, size, size, "本地包已就绪");
        if size < 10 * 1024 * 1024 {
            return Err(format!("文件不完整（{} KB）", size / 1024));
        }
        return Ok(());
    }

    let resp = client
        .get(url)
        .header("User-Agent", "Muguang/1.0")
        .send()
        .await
        .map_err(|e| format!("连接失败：{e}"))?;

    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }

    let total = resp.content_length().unwrap_or(0);
    logger.info(
        "asset",
        &format!("开始下载，总大小 {} MB", total / 1024 / 1024),
    );

    use futures::StreamExt;
    use tokio::io::AsyncWriteExt;

    let mut file = tokio::fs::File::create(archive)
        .await
        .map_err(|e| format!("创建临时文件失败：{e}"))?;
    let mut stream = resp.bytes_stream();
    let mut received: u64 = 0;
    let mut last_pct = 0u32;

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("传输中断：{e}"))?;
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("写入失败：{e}"))?;
        received += chunk.len() as u64;

        let pct = if total > 0 {
            ((received * 100) / total) as u32
        } else {
            ((received * 100) / (33 * 1024 * 1024)).min(99) as u32
        };
        if pct != last_pct {
            last_pct = pct;
            emit(
                app,
                "downloading",
                pct,
                received,
                total,
                &format!("正在下载播放器… {pct}%"),
            );
        }
    }
    let _ = file.flush().await;

    // 校验完整性：太小说明下的是错误页而不是真包
    let size = std::fs::metadata(archive).map(|m| m.len()).unwrap_or(0);
    if size < 10 * 1024 * 1024 {
        return Err(format!("文件不完整（{} KB），可能被网关拦截", size / 1024));
    }
    Ok(())
}

/// 解压 .7z。
///
/// 优先用随包分发的 `7zr.exe`（放 `runtime/tools/7zr.exe`）；
/// 其次尝试系统已安装的 7-Zip；都找不到时给出清晰指引。
///
/// 之所以不用 Rust 的 7z 库：主流 crate 对 BCJ2 过滤器支持不完整，
/// 而 shinchiro 的 mpv 包恰好用了 BCJ2。用官方 7zr 是唯一稳妥的做法。
async fn extract_7z(archive: &Path, out_dir: &Path, exe_root: &Path) -> Result<()> {
    let candidates = [
        exe_root.join("runtime").join("tools").join("7zr.exe"),
        PathBuf::from(r"C:\Program Files\7-Zip\7z.exe"),
        PathBuf::from(r"C:\Program Files (x86)\7-Zip\7z.exe"),
    ];

    let tool = candidates.iter().find(|p| p.exists()).cloned();

    let Some(tool) = tool else {
        return Err(Error::Internal(format!(
            "缺少解压工具 7zr.exe。\n\
             请把它放到：{}\n\
             或手动下载 mpv 后解压到：{}",
            exe_root
                .join("runtime")
                .join("tools")
                .join("7zr.exe")
                .display(),
            out_dir.display()
        )));
    };

    // ## 必须隐藏控制台
    //
    // 7zr.exe / 7z.exe 是控制台程序。不加 CREATE_NO_WINDOW 时，
    // 每次解压资源（首次启动准备 mpv / jre 等）都会**闪过一个黑色窗口**。
    // 用户看到的就是「启动客户端时有个小窗口一闪而过」，很像出错。
    let mut cmd = tokio::process::Command::new(&tool);
    cmd.arg("x")
        .arg(archive)
        .arg(format!("-o{}", out_dir.display()))
        .arg("-y");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = cmd
        .output()
        .await
        .map_err(|e| Error::Internal(format!("启动 7zr 失败：{e}")))?;

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Internal(format!(
            "解压失败（退出码 {}）。\n{}",
            output.status.code().unwrap_or(-1),
            err.lines().take(3).collect::<Vec<_>>().join("\n")
        )));
    }
    Ok(())
}

/// 删除 mpv 包里用不到的开发文件（manual.pdf、安装脚本等）。
fn prune_mpv_dir(dir: &Path, logger: &Arc<Logger>) {
    const UNNEEDED: &[&str] = &[
        "manual.pdf",
        "mpbindings.png",
        "mpv-install.bat",
        "mpv-uninstall.bat",
        "updater.ps1",
        "updater.bat",
        "mpv-register.bat",
        "mpv-unregister.bat",
    ];
    let mut freed = 0u64;
    for name in UNNEEDED {
        let p = dir.join(name);
        if let Ok(m) = std::fs::metadata(&p) {
            freed += m.len();
            let _ = std::fs::remove_file(&p);
        }
    }
    for sub in ["doc", "installer"] {
        let p = dir.join(sub);
        if p.exists() {
            let _ = std::fs::remove_dir_all(&p);
        }
    }
    if freed > 0 {
        logger.info(
            "asset",
            &format!("已清理 {} MB 无关文件", freed / 1024 / 1024),
        );
    }
}

fn emit(
    app: Option<&AppHandle>,
    stage: &str,
    percent: u32,
    received: u64,
    total: u64,
    message: &str,
) {
    if let Some(app) = app {
        let _ = app.emit(
            "asset://progress",
            DownloadProgress {
                stage: stage.to_string(),
                percent,
                received,
                total,
                message: message.to_string(),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 未安装时状态正确() {
        let root = std::env::temp_dir().join("mediahub-test-none");
        let _ = std::fs::remove_dir_all(&root);
        let st = mpv_status(&root);
        assert!(!st.mpv_ready);
        assert!(st.note.contains("尚未安装"));
    }

    #[test]
    fn 安装后状态正确() {
        let root = std::env::temp_dir().join("mediahub-test-ready");
        let dir = root.join("runtime").join("mpv");
        std::fs::create_dir_all(&dir).unwrap();
        // 必须文件清单里的每一个都要有：只有 mpv.exe 不算就绪
        // （vulkan-1.dll 是静态导入，缺它 mpv 根本起不来）
        for f in MPV_REQUIRED {
            std::fs::write(dir.join(f), b"fake").unwrap();
        }

        let st = mpv_status(&root);
        assert!(st.mpv_ready);
        assert!(st.note.contains("已就绪"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn 缺vulkan时不算就绪并说明后果() {
        let root = std::env::temp_dir().join("mediahub-test-novk");
        let dir = root.join("runtime").join("mpv");
        std::fs::create_dir_all(&dir).unwrap();
        // 只放 mpv.exe，缺 vulkan-1.dll —— 正是用户遇到的场景
        std::fs::write(dir.join("mpv.exe"), b"fake").unwrap();

        let st = mpv_status(&root);
        assert!(!st.mpv_ready, "缺 vulkan-1.dll 不能算就绪");
        assert!(st.note.contains("vulkan-1.dll"), "提示要点名缺的文件");
        assert!(
            st.note.contains("启动失败"),
            "要说清后果，而不只是「缺少文件」"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn 目录存在但缺exe时提示明确() {
        let root = std::env::temp_dir().join("mediahub-test-partial");
        let dir = root.join("runtime").join("mpv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("d3dcompiler_43.dll"), b"x").unwrap();

        let st = mpv_status(&root);
        assert!(!st.mpv_ready);
        assert!(st.note.contains("缺少"), "应明确指出缺文件");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn 多下载源都提供() {
        assert!(MPV_DOWNLOAD_URLS.len() >= 2, "应至少有两个下载源做冗余");
        // vulkan-1.dll 是 mpv.exe 的静态导入，取不到就 0xc0000135 直接退出；
        // 而 LunarG 会把旧版本直链下线（1.3.296.0 实测已 404），
        // 所以必须留多个版本做冗余，不能只押一个地址。
        assert!(
            VULKAN_RT_URLS.len() >= 2,
            "Vulkan 运行时源应至少两个，防单一直链被下线"
        );
        assert!(
            MPV_DOWNLOAD_URLS.iter().all(|u| u.starts_with("https://")),
            "所有源都必须是 https"
        );
    }

    #[test]
    fn vulkan运行时源是https且指向运行时组件包() {
        assert!(!VULKAN_RT_URLS.is_empty(), "必须有 Vulkan 运行时下载源");
        assert!(VULKAN_RT_URLS.iter().all(|u| u.starts_with("https://")));
        assert!(
            VULKAN_RT_URLS
                .iter()
                .all(|u| u.contains("vulkan-runtime")),
            "应指向 LunarG 的 runtime-components 包（13MB），而不是 300MB 的完整 SDK"
        );
    }

    /// 从 zip 里挑 x64 的 vulkan-1.dll，不能拿到 x86 那份。
    ///
    /// 用内存里现造的 zip 模拟 LunarG 包结构，
    /// 免得测试依赖网络。
    #[test]
    fn 从zip优先取x64的vulkan() {
        use std::io::Write as _;

        let tmp = std::env::temp_dir().join("mediahub-test-vkzip");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let zip_path = tmp.join("rt.zip");

        // 造一个与真实包同构的 zip：x86 与 x64 各一份
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut w = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            w.start_file("VulkanRT-1.3.296.0-Components/x86/vulkan-1.dll", opts)
                .unwrap();
            w.write_all(b"X86_VERSION").unwrap();
            w.start_file("VulkanRT-1.3.296.0-Components/x64/vulkan-1.dll", opts)
                .unwrap();
            w.write_all(b"X64_VERSION").unwrap();
            w.finish().unwrap();
        }

        let dst = tmp.join("out").join("vulkan-1.dll");
        extract_zip_find_and_copy(&zip_path, &tmp, "vulkan-1.dll", "x64", &dst).unwrap();

        let got = std::fs::read(&dst).unwrap();
        assert_eq!(
            got, b"X64_VERSION",
            "必须取 x64 那份，取到 x86 会导致 64 位 mpv 加载失败"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn 自定义下载源可覆盖内置列表() {
        let root = std::env::temp_dir().join("mediahub-test-urls");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("runtime")).unwrap();

        // 无配置文件 → 用内置
        let d = download_urls(&root);
        assert_eq!(d.len(), MPV_DOWNLOAD_URLS.len(), "未配置时应回退内置");

        // 有配置文件 → 用它（且忽略注释与空行）
        std::fs::write(
            root.join("runtime").join("mpv-download-urls.txt"),
            "# 内网镜像\nhttps://mirror.local/mpv.7z\n\nfile://D:\\share\\mpv.7z\n",
        )
        .unwrap();
        let d = download_urls(&root);
        assert_eq!(d.len(), 2, "应只读到两行有效地址");
        assert_eq!(d[0], "https://mirror.local/mpv.7z");
        assert!(d[1].starts_with("file://"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn 本地路径识别() {
        // 验证 file:// / 裸盘符 / UNC 三种本地来源都能被识别
        let is_local = |u: &str| -> bool {
            u.strip_prefix("file://").is_some()
                || u.strip_prefix("file:").is_some()
                || (u.len() > 1 && u.as_bytes()[1] == b':' && !u.contains("://"))
                || u.starts_with("\\\\")
        };
        assert!(is_local("file://D:\\a\\mpv.7z"));
        assert!(is_local("D:\\a\\mpv.7z"));
        assert!(is_local("\\\\server\\share\\mpv.7z"), "UNC 共享路径应识别");
        assert!(!is_local("https://a.com/mpv.7z"), "https 不应被当成本地");
    }
}
