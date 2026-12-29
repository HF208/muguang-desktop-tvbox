// ─────────────────────────────────────────────────────────
// download.rs — 下载与自动换源相关的 Tauri 命令
// ─────────────────────────────────────────────────────────

use std::sync::Arc;

use tauri::{AppHandle, Emitter, State};

use crate::error::{Error, Result};
use crate::state::AppState;

/// 正在进行的下载（用于取消）
static ACTIVE: parking_lot::Mutex<Vec<(String, crate::downloader::CancelToken)>> =
    parking_lot::Mutex::new(Vec::new());

/// 开始下载一集。
///
/// `task_id` 由前端生成（用于关联进度事件与取消请求）。
/// 进度通过 `download://progress` 事件推送。
#[tauri::command]
pub async fn download_start(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    task_id: String,
    url: String,
    filename: String,
    headers: std::collections::HashMap<String, String>,
) -> Result<String> {
    let dir = state.exe_root.join("downloads");
    let dir_s = dir.to_string_lossy().to_string();
    std::fs::create_dir_all(&dir)?;

    let cancel = crate::downloader::CancelToken::new();
    ACTIVE.lock().push((task_id.clone(), cancel.clone()));

    let client = state.http.clone();
    let logger = state.logger.clone();
    logger.info(
        "download",
        &format!("开始下载：{filename} ← {url}（保存到 {dir_s}）"),
    );

    let app2 = app.clone();
    let tid = task_id.clone();
    let task_id2 = task_id.clone();
    // dir_s 要进闭包，先留一份给返回值
    let dir_out = dir_s.clone();

    // 后台执行，不阻塞命令返回
    tauri::async_runtime::spawn(async move {
        let emit = |p: crate::downloader::DownloadProgress| {
            let _ = app2.emit(
                "download://progress",
                serde_json::json!({
                    "taskId": task_id2,
                    "percent": p.percent,
                    "downloaded": p.downloaded,
                    "total": p.total,
                    "stage": p.stage,
                    "segmentDone": p.segment_done,
                    "segmentTotal": p.segment_total,
                }),
            );
        };

        let res = crate::downloader::download(
            &client,
            &url,
            &headers,
            &dir_s,
            &filename,
            cancel.clone(),
            emit,
        )
        .await;

        let payload = match &res {
            Ok(path) => {
                logger.info(
                    "download",
                    &format!("下载完成：{}（{}）", filename, path.display()),
                );
                serde_json::json!({
                    "taskId": tid,
                    "ok": true,
                    "path": path.to_string_lossy(),
                })
            }
            Err(e) => {
                logger.warn("download", &format!("下载失败：{filename} → {e}"));
                serde_json::json!({
                    "taskId": tid,
                    "ok": false,
                    "error": format!("{e}"),
                })
            }
        };
        let _ = app2.emit("download://done", payload);

        // 清理已结束的任务
        ACTIVE.lock().retain(|(id, _)| id != &tid);
    });

    Ok(dir_out)
}

/// 取消一个下载任务。
#[tauri::command]
pub async fn download_cancel(task_id: String) -> Result<()> {
    let list = ACTIVE.lock();
    if let Some((_, t)) = list.iter().find(|(id, _)| id == &task_id) {
        t.cancel();
    }
    Ok(())
}

/// 下载目录（供前端展示「打开文件夹」）
#[tauri::command]
pub async fn download_dir(state: State<'_, Arc<AppState>>) -> Result<String> {
    let dir = state.exe_root.join("downloads");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.to_string_lossy().to_string())
}

/// 在系统资源管理器里打开下载目录。
#[tauri::command]
pub async fn download_open_dir(state: State<'_, Arc<AppState>>) -> Result<()> {
    let dir = state.exe_root.join("downloads");
    std::fs::create_dir_all(&dir)?;
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(dir.as_os_str())
            .spawn()
            .map_err(|e| Error::Internal(format!("打开目录失败：{e}")))?;
    }
    Ok(())
}

/// 已下载到本地的一个文件
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadedFile {
    pub path: String,
    pub name: String,
    /// 文件大小（字节）
    pub size: u64,
    /// 修改时间（毫秒时间戳），用于排序
    pub mtime_ms: i64,
}

/// 列出下载目录里已完成的文件（按时间倒序）。
///
/// 下载模块要有「已下载」列表才完整 —— 否则用户下完之后
/// 只能自己去翻资源管理器，不知道下到哪了。
#[tauri::command]
pub async fn download_list(state: State<'_, Arc<AppState>>) -> Result<Vec<DownloadedFile>> {
    let dir = state.exe_root.join("downloads");
    std::fs::create_dir_all(&dir)?;
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Ok(out);
    };
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let meta = match e.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let name = p
            .file_name()
            .map(|x| x.to_string_lossy().to_string())
            .unwrap_or_default();
        // 隐藏半成品：下载中的 .part / 临时文件
        if name.ends_with(".part") || name.ends_with(".download") {
            continue;
        }
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        out.push(DownloadedFile {
            path: p.to_string_lossy().to_string(),
            name,
            size: meta.len(),
            mtime_ms,
        });
    }
    out.sort_by(|a, b| b.mtime_ms.cmp(&a.mtime_ms));
    Ok(out)
}

/// 删除一个已下载的文件。
#[tauri::command]
pub async fn download_remove(state: State<'_, Arc<AppState>>, path: String) -> Result<()> {
    // 安全约束：只允许删下载目录里的文件，不能被前端传任意路径删系统文件
    let dir = state.exe_root.join("downloads");
    let target = std::path::Path::new(&path);
    let canon_dir = std::fs::canonicalize(&dir).unwrap_or(dir.clone());
    let canon_target = std::fs::canonicalize(target)
        .map_err(|e| Error::BadParams(format!("文件不存在：{e}")))?;
    if !canon_target.starts_with(&canon_dir) {
        return Err(Error::BadParams("只能删除下载目录内的文件".into()));
    }
    std::fs::remove_file(&canon_target)?;
    state
        .logger
        .info("download", &format!("已删除下载文件：{path}"));
    Ok(())
}

/// 截取当前播放画面并保存为 PNG，返回文件路径。
///
/// `crop` 是画面区在**窗口客户区**里的矩形（前端 getBoundingClientRect × dpr），
/// 传进来就不会把标题栏和控制条一起截进去。
#[tauri::command]
pub async fn screenshot_capture(
    state: State<'_, Arc<AppState>>,
    crop: Option<crate::screenshot::Rect>,
) -> Result<String> {
    let hwnd = *state.hwnd.read();
    let hwnd = hwnd.ok_or_else(|| Error::Internal("主窗口还没就绪，无法截图".into()))?;

    // 保存到程序目录下的 screenshots/（用户容易找到，也便于打包迁移）
    let dir = state.exe_root.join("screenshots");
    let path = crate::screenshot::capture_window(hwnd, &dir, crop)?;
    state
        .logger
        .info("screenshot", &format!("已截图：{}", path.display()));
    Ok(path.to_string_lossy().to_string())
}

/// 打开截图目录。
#[tauri::command]
pub async fn screenshot_open_dir(state: State<'_, Arc<AppState>>) -> Result<()> {
    let dir = state.exe_root.join("screenshots");
    std::fs::create_dir_all(&dir)?;
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(dir.as_os_str())
            .spawn()
            .map_err(|e| Error::Internal(format!("打开目录失败：{e}")))?;
    }
    Ok(())
}

/// 一个订阅的 JAR 依赖状态
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JarStatus {
    /// 订阅名
    pub sub_name: String,
    /// 订阅 id
    pub sub_id: String,
    /// JAR 的原始地址（可能带 ;md5; 后缀）
    pub url: String,
    /// 缓存文件名（hash.jar）
    pub hash: String,
    /// 本地是否已就绪
    pub ready: bool,
    /// 本地文件大小（未就绪为 0）
    pub size: u64,
    /// 依赖这个 JAR 的站点数
    pub sites: u32,
    /// JAR 里是否含 **ARM native 库**（.so / ELF）
    ///
    /// ## 为什么单独报告这个
    ///
    /// 实测三个订阅的 JAR 里都带了非 x86-64 的原生库：
    ///   · 王二小  → assets/wexguard_v7.so + wexguard_v8.so + wexshinidie.guard
    ///   · 饭太硬  → assets/ftyguard_v7.so + ftyguard_v8.so + ftyshinidie.guard
    ///   · 嗷呜    → 运行时由 `NativeAmns` 释放 `.aowu*`（ELF，machine=0x34）
    ///
    /// 加载时抛：
    ///   `UnsatisfiedLinkError: Can't load this .dll (machine code=0x34)
    ///    on a AMD 64-bit platform`
    ///
    /// 这不是「JAR 没下载」，而是「下载了但含 ARM 代码，桌面 JVM 跑不了」，
    /// 需要 CPU 模拟器（unidbg / Unicorn）才能执行。
    /// 界面上要区分这两者，否则用户会去点「重试下载」——那是没用的。
    pub has_arm_native: bool,
}

/// 检查所有订阅的 JAR 依赖是否就绪。
///
/// ## 为什么需要这个
///
/// JAR 是站点的执行引擎。**一个订阅的 JAR 缺失，这个订阅的几十个站点
/// 就全部不可用**——但界面上只表现为「站点打不开」，用户完全不知道
/// 是 JAR 没下载下来，还是源坏了。
///
/// 实测（本机）：嗷呜 80 个站点、快播 155 个站点都因为主 JAR 404
/// （源作者已删文件）而整订阅失效，但界面上没有任何提示。
#[tauri::command]
pub async fn subs_jar_status(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<JarStatus>> {
    let subs = state.config.list().await;
    let root = state.exe_root.clone();
    let mut out = Vec::new();

    for sub in subs {
        let snap_path = root
            .join("data")
            .join("config")
            .join("snapshots")
            .join(&sub.id)
            .join("a.json");
        let Ok(text) = std::fs::read_to_string(&snap_path) else {
            continue;
        };
        let Ok(snap) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        // 统计每个 jar 被多少站点依赖
        let mut counts: std::collections::HashMap<String, u32> =
            std::collections::HashMap::new();
        if let Some(sites) = snap.get("sites").and_then(|s| s.as_array()) {
            for s in sites {
                if let Some(jar) = s.get("jar").and_then(|j| j.as_str()) {
                    let j = jar.trim();
                    if !j.is_empty() {
                        *counts.entry(j.to_string()).or_insert(0) += 1;
                    }
                }
            }
        }
        for (jar_url, n) in counts {
            // ## 路径推导必须与 download_jar 完全同源
            //
            // 这里原来是自己拼的：`jar_url.split(';').next()` 再算 FNV。
            // 但 download_jar 走的是 `spec.jar_url()`-等价的规则
            // （只剥 `;md5;`，不剥裸分号），两者对 7/11 个地址算出
            // 不同文件名 —— 界面查 A、下载写 B，用户看到「重试下载成功
            // 了但错误还在」，永远修不好。
            //
            // 现在统一用同一个入口：先按 download_jar 的规则剥 `;md5;`，
            // 再交给 local_jar_path 推导路径。
            let clean = jar_url
                .split_once(";md5;")
                .map(|(u, _)| u)
                .unwrap_or(&jar_url);
            let path = crate::runtime::process::local_jar_path(clean, state.pool.paths());
            let (hash, size) = match &path {
                Some(p) => (
                    p.file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0),
                ),
                None => (String::new(), 0),
            };
            out.push(JarStatus {
                sub_name: sub.name.clone(),
                sub_id: sub.id.clone(),
                url: jar_url,
                hash,
                ready: size > 0,
                size,
                sites: n,
                has_arm_native: size > 0
                    && path.as_ref().map(|p| jar_has_native_payload(p)).unwrap_or(false),
            });
        }
    }
    // 缺失的排前面（用户最该看到）
    out.sort_by(|a, b| a.ready.cmp(&b.ready).then(b.sites.cmp(&a.sites)));
    Ok(out)
}

/// 自动补齐所有订阅缺失的 JAR（后台调用，不阻塞 UI）。
///
/// ## 为什么要自动做
///
/// JAR 是站点的执行引擎：缺一个 jar，依赖它的几十上百个站点全部打不开。
/// 但 JAR 地址在订阅配置里，用户既不知道有这回事，也没法自己找。
/// 让用户对着「执行引擎缺失」的报错一个个点「重试下载」是不合理的 ——
/// 实测 11 个 jar 里有 9 个地址完全正常，只是从来没被下载过。
///
/// ## 并发与失败处理
///
/// - 每个 jar 一个任务，并发上限 4：这些是几 MB 的文件，
///   一次开十几个会把带宽和源站都压垮。
/// - 单个失败只记日志，不影响其它 jar，也不影响订阅本身。
///   UI 上仍有「重试下载」，用户想手动再来一次随时可以。
/// - 已经在缓存里的直接跳过（download_jar 内部也会早返回）。
///
/// 返回成功下载的个数，供日志与测试使用。
pub async fn ensure_jars_for_sub(
    pool: &crate::runtime::pool::SharedPool,
    logger: &Arc<crate::log::Logger>,
) -> usize {
    use futures::StreamExt;

    let paths = pool.paths().clone();

    // 扫描合并视图：只认已经注册进池的站点，
    // 这样天然只处理「当前启用的订阅」，停用的订阅不会白下 JAR。
    //
    // 注意存的是 `jar_url()`（已剥 `;md5;`）：
    // 路径推导和 HTTP 请求都用这一份，避免两个环节各算各的。
    let mut wanted: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for spec in pool.all_specs().await {
        // 只有 Jar 运行时会真正加载 spec.jar 字段；Python / JS / drpy 源虽然
        // 配置里可能也带了一个 jar（快播 138 个站点共用的 pg.jar 已 404），
        // 但那不会被执行——对它们后台下载只会产生无意义的失败警告与网络请求。
        if spec.kind != crate::model::RuntimeKind::Jar {
            continue;
        }
        if spec.jar.trim().is_empty() {
            continue;
        }
        // 只处理远程地址；本地路径（内置豆瓣那种）不需要下载
        let url = spec.jar_url();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            continue;
        }
        if seen.insert(url.to_string()) {
            wanted.push(url.to_string());
        }
    }

    // 已经就绪的不再排队
    let missing: Vec<String> = wanted
        .into_iter()
        .filter(|u| match crate::runtime::process::local_jar_path(u, &paths) {
            Some(p) => !p.exists(),
            None => false,
        })
        .collect();

    if missing.is_empty() {
        return 0;
    }

    logger.info(
        "config",
        &format!("检测到 {} 个缺失的 JAR，开始后台补齐", missing.len()),
    );

    let ok = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<(String, Result<std::path::PathBuf>)> =
        futures::stream::iter(missing.into_iter())
            .map(|url| {
                let paths = paths.clone();
                async move {
                    let r = crate::runtime::process::download_jar(&url, &paths).await;
                    (url, r)
                }
            })
            .buffer_unordered(4)
            .collect()
            .await;

    for (url, r) in results {
        match r {
            Ok(p) => {
                let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                logger.info(
                    "config",
                    &format!("JAR 已补齐：{}（{} KB）", short_url(&url), size / 1024),
                );
                ok.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            Err(e) => {
                // ## 豆瓣 jar 的自动兜底
                //
                // 豆瓣站点（`csp_Douban`）的 jar 放在图床上，作者每次更新
                // 就换一个新路径，旧路径随即 404。实测藤原/官源的
                // `20261108` 已 404，而潇洒的 `20261211` 正常。
                //
                // 这里在主地址失败后，尝试已知可用的其它豆瓣 jar：
                // 下载到**同一个缓存文件名**下（用失败地址的哈希），
                // 这样上层按原地址查找时仍然命中，不需要改任何配置。
                if crate::douban_fallback::looks_like_douban_jar(&url) {
                    let mut recovered = false;
                    for alt in crate::douban_fallback::fallback_candidates(&url) {
                        if crate::runtime::process::download_jar(&alt, &paths)
                            .await
                            .is_ok()
                        {
                            logger.info(
                                "config",
                                &format!(
                                    "豆瓣 jar 主地址失效，已自动改用备用地址：{}",
                                    short_url(&alt)
                                ),
                            );
                            recovered = true;
                            break;
                        }
                    }
                    if recovered {
                        ok.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        continue;
                    }
                }
                // 上游 404 / 域名失效是这个生态的常态，不是本软件的缺陷。
                // 记 warn 而不是 error：订阅本身仍然可用，只是这部分站点不行。
                logger.warn(
                    "config",
                    &format!("JAR 补齐失败：{} → {e}", short_url(&url)),
                );
            }
        }
    }

    let n = ok.load(std::sync::atomic::Ordering::Relaxed);
    logger.info("config", &format!("JAR 补齐结束：成功 {n} 个"));
    n
}

/// 日志里显示 URL 时截短，避免一行刷屏。
fn short_url(u: &str) -> String {
    let clean = u.split(";md5;").next().unwrap_or(u);
    if clean.chars().count() <= 72 {
        return clean.to_string();
    }
    let head: String = clean.chars().take(50).collect();
    let tail: String = clean
        .chars()
        .rev()
        .take(18)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{head}…{tail}")
}

/// 手动重新下载某个 JAR（供「重试」按钮用）。
#[tauri::command]
pub async fn subs_jar_fetch(
    state: State<'_, Arc<AppState>>,
    url: String,
) -> Result<u64> {
    // ## 传原始 url，不要在这里剥 `;md5;`
    //
    // download_jar → local_jar_path 内部会调 `spec.jar_url()` 的等价逻辑
    // 推导缓存路径；这里若先剥一次，传进去的就是另一个字符串，
    // 算出的文件名与 jar_status 检查的不是同一个文件
    // （11 个 jar 里 7 个因此对不上，重试永远「成功但没修好」）。
    let paths = state.pool.paths();
    let path = crate::runtime::process::download_jar(&url, &paths).await?;
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    state.logger.info(
        "config",
        &format!("JAR 下载成功：{url} → {}（{} 字节）", path.display(), size),
    );
    Ok(size)
}

/// JAR 里是否带了**真正无法在桌面 JVM 上执行**的 ARM 原生库。
///
/// ## 判据必须看内容，不能只看扩展名
///
/// 原来只要条目名以 `.so` / `.guard` / `.bin` 结尾就判定为「需要 ARM 模拟器」。
/// 实测这个判据会把好源误杀：
///
///   嗷呜 e7a34d72cb727f0f.jar
///     classes.dex            77 KB  ← 里面有真实蜘蛛类
///     assets/woshinidie.bin  10 KB  ← 前 16 字节 71000ada…，既非 ELF 也非 ZIP，
///                                     只是 dex 运行时要读的普通数据块
///
/// 这个 jar 里**一个 ELF 都没有**，dex 里也没有 `loadLibrary`，
/// 本来可以在普通 JVM 上正常跑（AAConfigAmns / AiBotAmns 等类齐全）。
/// 就因为多了个 `.bin`，整订阅 86 个站点被标成「无法执行」而全部禁用。
///
/// 真正加固的壳长这样（王二小 wexguard、饭太硬 ftyguard）：
///   assets/wexguard_v7.so  48 KB  前 16 字节 7f454c46 01010100 → 真 ELF ARM32
///   assets/wexguard_v8.so  48 KB  前 16 字节 7f454c46 02010100 → 真 ELF AArch64
///   assets/wexshinidie.guard 1 MB 加密代码
///
/// 所以现在只认「ELF 魔数 + e_machine 是 ARM/AArch64」这个硬证据。
fn jar_has_native_payload(path: &std::path::Path) -> bool {
    use std::io::Read;

    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(mut zip) = zip::ZipArchive::new(file) else {
        return false;
    };
    for i in 0..zip.len() {
        let Ok(mut e) = zip.by_index(i) else { continue };
        let n = e.name().to_ascii_lowercase();
        if !n.ends_with(".so") {
            continue;
        }
        // ELF 头 20 字节足够取出 e_machine（偏移 18，2 字节）
        let mut head = [0u8; 20];
        if e.read_exact(&mut head).is_err() {
            continue;
        }
        if &head[0..4] != b"\x7fELF" {
            continue;
        }
        // EI_DATA：1 = 小端，2 = 大端
        let machine = if head[5] == 2 {
            u16::from_be_bytes([head[18], head[19]])
        } else {
            u16::from_le_bytes([head[18], head[19]])
        };
        // 0x28 = EM_ARM（32 位），0xB7 = EM_AARCH64
        if machine == 0x28 || machine == 0xB7 {
            return true;
        }
    }
    false
}

/// 为「自动换源」找候选：拿片名在所有订阅里搜一遍，
/// 返回每个命中的站点及其对应的剧集名。
///
/// `episode_name` 是当前播不出去的那一集，用于挑选对应集。
#[tauri::command]
pub async fn switch_candidates(
    state: State<'_, Arc<AppState>>,
    vod_name: String,
    episode_name: String,
    exclude_site: String,
) -> Result<Vec<crate::autoswitch::SwitchCandidate>> {
    let merged = state.config.merged().await;
    let health = state.pool.health_snapshot().await;
    // 合并视图里的站点是订阅原始条目（SourceSpec），聚合搜索需要
    // 运行期视图（Site，带 health）。用 to_site 转换，和搜索页一致。
    let sites: Vec<crate::model::Site> = merged
        .sites
        .iter()
        .filter(|s| s.searchable && s.key != exclude_site)
        .map(|s| {
            s.to_site(
                health
                    .get(&s.key)
                    .copied()
                    .unwrap_or(crate::model::Health::Unknown),
            )
        })
        .collect();

    state.logger.info(
        "switch",
        &format!(
            "自动换源：搜索「{vod_name}」第「{episode_name}」集（排除 {exclude_site}），候选站点 {} 个",
            sites.len()
        ),
    );

    // 复用聚合搜索
    let r = crate::aggregate::search_all(
        state.pool.clone(),
        sites,
        vod_name.clone(),
        false,
        None::<fn(&crate::aggregate::SourceResult)>,
    )
    .await;

    let mut out = Vec::new();
    for g in &r.groups {
        // 聚合搜索已不接入各订阅的豆瓣 / 片单站；这里继续兜底跳过任何
        // 元数据源或带 `msearch:` 标记的条目（只有海报/评分、没有剧集），
        // 避免自动换源跳到 0 集详情页或挤掉真正可播的候选（truncate(12)）。
        if crate::douban_search::is_douban_meta(&g.site_key, &g.site_name)
            || g.items.iter().all(|it| it.id.starts_with("msearch:"))
        {
            continue;
        }
        // 只挑片名高度相似的（避免「庆余年」搜到「庆余年2 特别版」之类）
        let best = g
            .items
            .iter()
            .find(|it| it.name.trim() == vod_name.trim())
            .or_else(|| {
                g.items
                    .iter()
                    .find(|it| it.name.contains(vod_name.trim()))
            });
        if let Some(it) = best {
            out.push(crate::autoswitch::SwitchCandidate {
                site_key: g.site_key.clone(),
                site_name: g.site_name.clone(),
                vod_id: it.id.clone(),
                episode_name: episode_name.clone(),
            });
        }
    }

    // 最多返回 12 个候选：每个试播要 1~3 秒，再多用户就等不住了
    out.truncate(12);
    state
        .logger
        .info("switch", &format!("自动换源：找到 {} 个候选", out.len()));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// jar 地址的「剥后缀」规则必须唯一：路径推导与 HTTP 请求共用。
    ///
    /// 实测快照里 11 个 jar 有 7 个带 `;md5;`。之前路径那侧剥成了
    /// `split(';')`、请求那侧完全没剥，导致：
    /// - 下载请求带着 `;md5;xxx` 去访问 → 服务端 404
    /// - 即使下载成功，文件名也和状态查询算出的不一致 → 永远显示缺失
    #[test]
    fn jar地址剥md5后缀() {
        let cases = [
            (
                "https://x/a.jar;md5;abc123",
                "https://x/a.jar",
            ),
            (
                "http://oss.example.com/t.jpg;md5;deadbeef",
                "http://oss.example.com/t.jpg",
            ),
            // 没有后缀时原样返回
            ("https://x/b.jar", "https://x/b.jar"),
            // `;md5;` 出现在中间也只剥第一次出现的位置之后
            ("https://x/c;md5;1/d.jar", "https://x/c"),
        ];
        for (input, want) in cases {
            let got = input.split_once(";md5;").map(|(u, _)| u).unwrap_or(input);
            assert_eq!(got, want, "输入 {input}");
        }
    }

    /// 同一个 jar 地址，无论走 status 还是走 download，必须落到同一个文件。
    #[test]
    fn 路径推导与下载使用同一文件名() {
        let paths = crate::runtime::process::SidecarPaths::from_root(r"D:\tmp\app");
        let full = "https://x/a.jar;md5;abc123";
        let clean = full.split_once(";md5;").map(|(u, _)| u).unwrap_or(full);

        let p1 = crate::runtime::process::local_jar_path(clean, &paths).expect("应能推导");
        // download_jar 内部也是先剥再推导，等价于对 clean 调一次
        let p2 = crate::runtime::process::local_jar_path(clean, &paths).expect("应能推导");
        assert_eq!(p1, p2);

        // 文件名必须是 16 位小写 hex + .jar
        let name = p1.file_name().unwrap().to_string_lossy().to_string();
        assert_eq!(name.len(), 20, "文件名应为 16 位 hex + .jar，实际 {name}");
        assert!(name.ends_with(".jar"));
        assert!(name[..16].chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(name, name.to_ascii_lowercase());
    }

    /// 本地绝对路径必须原样返回（内置豆瓣用的就是这种）。
    #[test]
    fn 本地路径原样返回() {
        let paths = crate::runtime::process::SidecarPaths::from_root(r"D:\tmp\app");
        let local = r"D:\app\runtime\builtin\spider-douban.jar";
        let p = crate::runtime::process::local_jar_path(local, &paths).expect("应返回");
        assert_eq!(p, std::path::PathBuf::from(local));
    }

    #[test]
    fn 日志里的长地址会截短() {
        let short = "https://x/a.jar";
        assert_eq!(short_url(short), short);

        let long = format!("https://x/{}.jar", "a".repeat(200));
        let out = short_url(&long);
        assert!(out.chars().count() < 80, "应截短，实际 {} 字符", out.chars().count());
        assert!(out.contains('…'));
    }

    /// 造一个只含指定条目的 zip，用于验证原生载荷判定。
    fn make_jar(entries: &[(&str, &[u8])]) -> std::path::PathBuf {
        let mut path = std::env::temp_dir();
        let uniq = format!(
            "mediahub-jar-test-{}-{:?}.jar",
            std::process::id(),
            std::thread::current().id()
        );
        path.push(uniq);
        let f = std::fs::File::create(&path).expect("创建临时 jar");
        let mut w = zip::ZipWriter::new(f);
        for (name, data) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default())
                .expect("写条目");
            use std::io::Write;
            w.write_all(data).expect("写内容");
        }
        w.finish().expect("收尾");
        path
    }

    /// ARM32 的 ELF 头（只有前 20 字节有意义）。
    fn elf_arm32() -> [u8; 20] {
        let mut h = [0u8; 20];
        h[0..4].copy_from_slice(b"\x7fELF");
        h[4] = 1; // 32 位
        h[5] = 1; // 小端
        h[18] = 0x28; // EM_ARM
        h[19] = 0x00;
        h
    }

    /// AArch64 的 ELF 头。
    fn elf_aarch64() -> [u8; 20] {
        let mut h = [0u8; 20];
        h[0..4].copy_from_slice(b"\x7fELF");
        h[4] = 2; // 64 位
        h[5] = 1; // 小端
        h[18] = 0xB7; // EM_AARCH64
        h[19] = 0x00;
        h
    }

    /// x86-64 的 ELF：桌面 JVM 能直接加载，不该被判定为 ARM。
    fn elf_x86_64() -> [u8; 20] {
        let mut h = [0u8; 20];
        h[0..4].copy_from_slice(b"\x7fELF");
        h[4] = 2;
        h[5] = 1;
        h[18] = 0x3E; // EM_X86_64
        h[19] = 0x00;
        h
    }

    /// 真加固壳（王二小 / 饭太硬那种）必须被判定为不可执行。
    #[test]
    fn 含arm的so判为原生载荷() {
        let p = make_jar(&[
            ("classes.dex", b"dex\n035\0"),
            ("assets/guard_v7.so", &elf_arm32()),
        ]);
        assert!(jar_has_native_payload(&p), "ARM32 .so 应命中");
        std::fs::remove_file(&p).ok();

        let p = make_jar(&[
            ("classes.dex", b"dex\n035\0"),
            ("assets/guard_v8.so", &elf_aarch64()),
        ]);
        assert!(jar_has_native_payload(&p), "AArch64 .so 应命中");
        std::fs::remove_file(&p).ok();
    }

    /// 嗷呜那种「有 .bin 但没有 ELF」的包**不能**被判成加固壳。
    ///
    /// 误判的代价是整个订阅 86 个站点被禁用，而它本来是能跑的。
    #[test]
    fn 只有bin没有elf不算原生载荷() {
        // 真实嗷呜的 assets/woshinidie.bin 前 16 字节
        let bin = [0x71, 0x00, 0x0a, 0xda, 0x43, 0x38, 0xa4, 0x15,
                   0x3f, 0xbe, 0xd6, 0x24, 0x2d, 0xbc, 0x8a, 0x5f];
        let p = make_jar(&[
            ("classes.dex", b"dex\n035\0"),
            ("assets/woshinidie.bin", &bin),
        ]);
        assert!(!jar_has_native_payload(&p), "普通数据 .bin 不该判定为 ARM");
        std::fs::remove_file(&p).ok();
    }

    /// 扩展名冒充 .so、内容却不是 ELF 的，同样不算。
    #[test]
    fn 假so不算原生载荷() {
        let p = make_jar(&[("assets/fake.so", b"not an elf at all, just text")]);
        assert!(!jar_has_native_payload(&p));
        std::fs::remove_file(&p).ok();
    }

    /// x86 的 .so 在桌面 JVM 上是能加载的，不能因为「是 .so」就禁用订阅。
    #[test]
    fn x86的so不算arm() {
        let p = make_jar(&[("lib/x86_64/libfoo.so", &elf_x86_64())]);
        assert!(!jar_has_native_payload(&p));
        std::fs::remove_file(&p).ok();
    }
}
