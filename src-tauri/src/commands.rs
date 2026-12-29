//! Tauri 命令层：前端唯一可以调用的入口。
//!
//! 所有命令都必须：不 panic、返回结构化错误、对慢操作做超时。

use std::collections::HashMap;
use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, State};

use crate::config::store::Snapshot;
use crate::config::{decode_bytes, parse_json_sites, sniff_format, ParsedConfig};
use crate::error::{Error, Result};
use crate::live::playlist;
use crate::model::*;
use crate::state::AppState;

/// 订阅刷新时的硬超时。
/// ## 全局查询缓存（搜索 / 详情 / 播放地址）
///
/// 集中定义在这里而不是各函数内部，是为了**订阅刷新时能统一清空**。
/// 否则刷新订阅后旧结果仍在缓存里，用户看到的还是过期数据。
mod caches {
    use std::sync::OnceLock;
    use std::time::Duration;

    use crate::cache::TtlCache;
    use crate::model::{Detail, PlayUrl};

    pub fn search() -> &'static TtlCache<crate::commands::AggPage> {
        static C: OnceLock<TtlCache<crate::commands::AggPage>> = OnceLock::new();
        C.get_or_init(|| TtlCache::new(Duration::from_secs(60), 32))
    }

    pub fn detail() -> &'static TtlCache<Detail> {
        static C: OnceLock<TtlCache<Detail>> = OnceLock::new();
        C.get_or_init(|| TtlCache::new(Duration::from_secs(300), 128))
    }

    pub fn play() -> &'static TtlCache<Vec<PlayUrl>> {
        static C: OnceLock<TtlCache<Vec<PlayUrl>>> = OnceLock::new();
        C.get_or_init(|| TtlCache::new(Duration::from_secs(180), 256))
    }

    /// 清空全部缓存（订阅刷新 / 站点切换后调用）。
    pub fn clear_all() {
        search().clear();
        detail().clear();
        play().clear();
    }
}
const SUB_FETCH_TIMEOUT_SECS: u64 = 12;
/// 单次探测上限，避免前端一次请求过多。
const PROBE_BATCH_LIMIT: usize = 200;

// ───────────────────────── 基础信息 ─────────────────────────

#[tauri::command]
pub async fn app_info(state: State<'_, Arc<AppState>>) -> Result<AppInfo> {
    let gpu = state.player.gpu_profile().clone();
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    Ok(AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        os: format!("{os} {}", os_build()),
        arch: arch.to_string(),
        webview: webview_version(),
        gpu_vendor: format!("{} / {}", gpu.vendor, gpu.adapter),
        hw_decode: vec![gpu.recommended.to_mpv().to_string()],
    })
}

/// 从注册表两个原始值拼出 Windows 版本号（如 `10.0.22000.2538`）。
/// `cur` 来自 `CurrentBuildNumber`（REG_SZ，十进制），
/// `ubr` 来自 `UBR`（REG_DWORD，reg.exe 以 `0x…` 十六进制显示）。
/// 抽成纯函数便于单测，避免 `cmd /c ver` 的 GBK 输出乱码。
#[cfg(target_os = "windows")]
fn format_os_build(cur: &str, ubr: Option<&str>) -> Option<String> {
    let cur = cur.trim();
    if cur.is_empty() || !cur.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if let Some(hex) = ubr
        .map(str::trim)
        .and_then(|u| u.strip_prefix("0x").or_else(|| u.strip_prefix("0X")))
    {
        if let Ok(n) = u32::from_str_radix(hex, 16) {
            return Some(format!("10.0.{cur}.{n}"));
        }
    }
    Some(format!("10.0.{cur}"))
}

fn os_build() -> String {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // 读注册表拼出完整版本号（如 10.0.22000.2538）。不能用 `cmd /c ver`：
        // 中文 Windows 下它的输出是 GBK 编码，from_utf8_lossy 会把「版本」
        // 解成  乱码。注册表输出为 ASCII：CurrentBuildNumber 是 REG_SZ，
        // UBR 是 REG_DWORD（十六进制显示，十进制即修订号）。
        // creation_flags 必须加：否则每次调用都会闪一个控制台黑框。
        let key = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let reg = |name: &str| -> Option<String> {
            let o = std::process::Command::new("reg")
                .args(["query", key, "/v", name])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .ok()?;
            let s = String::from_utf8_lossy(&o.stdout).to_string();
            let line = s.lines().find(|l| l.trim_start().starts_with(name))?;
            line.split_whitespace().last().map(str::to_string)
        };
        if let Some(v) = format_os_build(reg("CurrentBuildNumber").as_deref().unwrap_or(""), reg("UBR").as_deref()) {
            return v;
        }
    }
    String::new()
}

fn webview_version() -> String {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(o) = std::process::Command::new("reg")
            .args([
                "query",
                r"HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
                "/v",
                "pv",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let s = String::from_utf8_lossy(&o.stdout).to_string();
            if let Some(idx) = s.find("REG_SZ") {
                return s[idx + "REG_SZ".len()..].trim().to_string();
            }
        }
    }
    "未知".into()
}

// ───────────────────────── 订阅 ─────────────────────────

#[tauri::command]
pub async fn list_subscriptions(state: State<'_, Arc<AppState>>) -> Result<Vec<Subscription>> {
    Ok(state.config.list().await)
}

#[tauri::command]
pub async fn add_subscription(
    state: State<'_, Arc<AppState>>,
    spec: String,
    name: Option<String>,
) -> Result<Subscription> {
    let sub = state.config.add(&spec, name.as_deref().unwrap_or("")).await?;
    state.logger.info(
        "config",
        &format!(
            "已添加订阅：{}{}",
            if sub.name.is_empty() {
                sub.id.clone()
            } else {
                format!("「{}」（spec={}）", sub.name, sub.id)
            },
            ""
        ),
    );
    Ok(sub)
}

/// 修改订阅名称。空字符串表示取消命名（UI 回退显示域名）。
#[tauri::command]
pub async fn rename_subscription(
    state: State<'_, Arc<AppState>>,
    id: String,
    name: String,
) -> Result<Subscription> {
    let sub = state.config.rename(&id, &name).await?;
    state
        .logger
        .info("config", &format!("订阅 {} 已重命名为「{}」", id, sub.name));
    Ok(sub)
}

/// 启用或停用一个订阅。
///
/// 停用后它的站点不再出现在点播/直播里，但配置与已抓取的快照都保留，
/// 重新启用不需要再联网抓一次。
#[tauri::command]
pub async fn toggle_subscription(
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
    id: String,
    enabled: bool,
) -> Result<Subscription> {
    let sub = state.config.set_enabled(&id, enabled).await?;
    state.logger.info(
        "config",
        &format!("订阅 {} 已{}", sub.name, if enabled { "启用" } else { "停用" }),
    );
    // 停用/启用都改变了当前订阅可见的站点集合：清理不在当前订阅里的旧运行时
    cleanup_runtimes_after_switch(&state, &app, &format!("toggle {id} enabled={enabled}")).await;
    Ok(sub)
}

/// 设置某个订阅是否随作者更新自动刷新。
#[tauri::command]
pub async fn set_sub_auto_update(
    state: State<'_, Arc<AppState>>,
    id: String,
    auto: bool,
    interval_ms: Option<i64>,
) -> Result<Subscription> {
    let sub = state.config.set_auto_update(&id, auto, interval_ms).await?;
    state.logger.info(
        "config",
        &format!(
            "订阅「{}」自动更新已{}（间隔 {} 小时）",
            sub.name,
            if auto { "开启" } else { "关闭" },
            sub.update_interval_ms / 3_600_000
        ),
    );
    Ok(sub)
}

/// 设置当前在用的订阅（点播页只展示它的内容）。
#[tauri::command]
pub async fn set_active_subscription(
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
    id: String,
) -> Result<()> {
    let before = state.config.active_id().await;
    state.config.set_active(&id).await?;
    state.logger.info("config", &format!("当前订阅已切换为 {id}"));

    // ## 切换后清理上一个订阅的源进程（2026-12-23）
    //
    // 用户反馈：反复切换订阅后再换别的订阅会出现竞态（拿不到进程槽位、
    // JVM 并发上限、或取流落到旧宿主上 9978 端口/session 对不上）。
    // 根因是旧订阅的 py/js/drpy 独占进程与共享 JVM 宿主在切换后仍驻留。
    if before != id {
        cleanup_runtimes_after_switch(&state, &app, &format!("{before} -> {id}")).await;
    }
    Ok(())
}


/// 当前订阅变化后的源进程清理（切换/停用/删除时共用）。
///
/// 见 `set_active_subscription` 的说明：保留当前订阅站点 + 内置源，
/// 其余独占进程 kill、旧共享 JVM 整只 kill、旧站点条目移出池，并清搜索缓存。
async fn cleanup_runtimes_after_switch(state: &Arc<AppState>, app: &AppHandle, why: &str) {
    let merged = state.config.merged().await;
    let act = state.config.active_id().await;
    let keep: Vec<crate::model::SourceSpec> = merged
        .sites
        .iter()
        // 本地 py/js 脚本源不属于任何订阅，但始终可用：切换订阅时不能被清掉
        .filter(|s| {
            s.origin == act || s.origin == crate::config::store::LOCAL_SOURCE_ORIGIN
        })
        .cloned()
        .collect();
    let keep_keys: Vec<String> = keep.iter().map(|s| s.key.clone()).collect();
    for s in keep {
        state.pool.register(s).await;
    }
    let exe_root = state.exe_root().unwrap_or_else(|| std::path::PathBuf::from("."));
    let _ = crate::builtin::ensure_registered(&state.pool, &exe_root).await;

    let (killed_procs, killed_hosts) = state.pool.kill_runtimes_except(&keep_keys).await;
    // 猫爪插件服务同样属于订阅运行时：切换/停用/删除订阅时先全部停掉，
    // 当前仍在用的订阅下次取站点时会按脚本 MD5 惰性拉起。
    let killed_catpaw = crate::runtime::catpaw::manager().shutdown_all();
    state.logger.info(
        "config",
        &format!(
            "订阅变更（{why}）后清理旧运行时：关闭独占进程 {killed_procs} 个、旧共享 JVM {killed_hosts} 个、猫爪插件服务 {killed_catpaw} 个（保留当前订阅 {act} 的 {} 个站点 + 内置源）",
            keep_keys.len()
        ),
    );
    caches::clear_all();
    let _ = app.emit("sub://runtime-cleaned", serde_json::json!({ "why": why }));
}

/// 读取当前在用的订阅 id（空串表示没有可用订阅）。
#[tauri::command]
pub async fn active_subscription(state: State<'_, Arc<AppState>>) -> Result<String> {
    Ok(state.config.active_id().await)
}

#[tauri::command]
pub async fn remove_subscription(
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
    id: String,
) -> Result<()> {
    state.config.remove(&id).await?;
    cleanup_runtimes_after_switch(&state, &app, &format!("remove {id}")).await;
    Ok(())
}

/// 提交快照前，把失效的豆瓣 jar 地址替换成本地已可用的那份。
///
/// ## 为什么必须在提交前做
///
/// 订阅作者可能把豆瓣 jar 指向一个已经 404 的图床地址（实测藤原的
/// `20261108` 就是）。如果原样写进快照，界面会一直显示
/// 「执行引擎缺失：N 个站点无法使用」，而实际上本地明明有可用的
/// 同类 jar（潇洒的 `20261211`）。
///
/// 在**提交前**替换，好处是：
/// - 合并视图、UI 状态、运行时执行全都用同一份可用地址，不会各说各话；
/// - 下次自动更新时如果作者修好了，`pick_available` 会优先认可
///   作者自己的地址（它已在缓存里），自动回到作者的版本。
///
/// 返回被替换的条数，供日志记录。
fn fixup_douban_jars(sites: &mut [crate::model::SourceSpec], exe_root: &std::path::Path) -> usize {
    let cache = exe_root.join("runtime").join("jars").join("cache");
    let mut n = 0usize;
    for s in sites.iter_mut() {
        if !s.api.eq_ignore_ascii_case("csp_Douban") || s.jar.trim().is_empty() {
            continue;
        }
        if let Some(good) = crate::douban_fallback::pick_available(&s.jar, &cache) {
            s.jar = good;
            n += 1;
        }
    }
    n
}

/// 统一解析订阅内容；对 `.js.md5` 猫爪 JS 源做两段式适配：
/// 取回哈希 → 下载去掉 `.md5` 后的 JS → 校验 MD5 → 启动插件 → 读 `/config`。
async fn parse_subscription_payload(
    state: &Arc<AppState>,
    spec: &str,
    origin: &str,
    name: &str,
    bytes: &[u8],
    declared_cs: Option<&str>,
) -> Result<(crate::config::ParsedConfig, crate::model::SubFormat, Vec<String>)> {
    if crate::runtime::catpaw::is_js_md5_url(spec) {
        let declared = String::from_utf8_lossy(bytes).trim().to_ascii_lowercase();
        if declared.len() != 32 || !declared.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Config(format!(
                "JS 源 MD5 文件格式不正确（期望 32 位十六进制哈希，实际：{}）",
                declared.chars().take(40).collect::<String>()
            )));
        }
        let js_url = crate::runtime::catpaw::js_url_from_md5(spec)
            .ok_or_else(|| Error::Config(format!("无法从订阅地址还原 JS 地址：{spec}")))?;
        let (js_bytes, _) = fetch_bytes(&state.http, &js_url)
            .await
            .map_err(|e| Error::Net(format!("下载猫爪 JS 源失败（{js_url}）：{e}")))?;
        let actual = crate::runtime::catpaw::md5_hex(&js_bytes);
        if actual != declared {
            return Err(Error::Config(format!(
                "猫爪 JS 源 MD5 校验失败：声明 {declared}，实际 {actual}"
            )));
        }
        let paths = state.pool.paths();
        crate::runtime::catpaw::install_plugin(&paths.work_dir, &actual, &js_bytes)?;
        let cfg = crate::runtime::catpaw::load_plugin_config(
            &actual,
            &paths.node_exe,
            &paths.work_dir,
            &state.http,
        )
        .await?;
        let parsed = crate::runtime::catpaw::parse_config(&cfg, &actual, origin);
        if parsed.sites.is_empty() {
            return Err(Error::Config(
                "猫爪 JS 源已启动，但 /config 没有返回任何站点".into(),
            ));
        }
        state.logger.info(
            "config",
            &format!(
                "猫爪 JS 源「{name}」就绪：{} 个站点，脚本 MD5 {}",
                parsed.sites.len(),
                actual
            ),
        );
        return Ok((parsed, crate::model::SubFormat::Json, Vec::new()));
    }
    crate::config::parse_bytes(bytes, spec, origin, declared_cs)
}

/// 刷新订阅：拉取 → 嗅探 → 解析 → A/B 提交（失败自动回滚）。
#[tauri::command]
pub async fn refresh_subscription(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<RefreshReport> {
    use crate::runtime::sidecar::now_ms;
    let t_all = crate::runtime::sidecar::now_ms();
    let subs = state.config.list().await;
    let sub = subs
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| Error::NotFound(format!("订阅 {id}")))?;

    // 1. 拉取（限制体积，防止超大文件打爆内存）
    let t_fetch = crate::runtime::sidecar::now_ms();
    let (bytes, content_type) = fetch_bytes(&state.http, &sub.spec).await?;
    let fetch_ms = crate::runtime::sidecar::now_ms() - t_fetch;
    state.logger.info(
        "config",
        &format!("订阅「{}」拉取完成：{} KB，{} ms", sub.name, bytes.len() / 1024, fetch_ms),
    );
    let declared_cs = content_type
        .as_deref()
        .and_then(|ct| ct.split("charset=").nth(1))
        .map(|s| s.trim().trim_matches('"').to_string());

    // 2~3. 统一解析入口：解包 → 解码 → 嗅探 → 分派
    //
    // 收敛到 config::parse_bytes 的原因：这条链路有四个易漏环节
    // （伪装图片解包 / GBK 解码 / m3u 与 txt 分派 / JSONC 注释），
    // 散落在命令层很容易漏掉一个，导致某类源静默失效。
    let (mut parsed, fmt, mut warnings) = parse_subscription_payload(
        state.inner(),
        &sub.spec,
        &sub.id,
        &sub.name,
        &bytes,
        declared_cs.as_deref(),
    )
    .await?;
    let fmt_str = format!("{fmt:?}").to_lowercase();

    // 3.5 展开 lives：配置里 url 指向 m3u 订阅时，需要二次拉取才有频道。
    //
    // 实测「饭太硬」的 lives 全是 {"url":"https://sub.ottiptv.cc/xxx.m3u"}，
    // 不拉取的话直播列表是空的，用户会以为源坏了。
    // 这里并发拉取（上限 4），单个失败只记警告不中断整体。
    if !parsed.pending_live.is_empty() {
        use futures::stream::{FuturesUnordered, StreamExt};
        let t_live = crate::runtime::sidecar::now_ms();
        let n_live = parsed.pending_live.len();
        let mut futs = FuturesUnordered::new();
        for src in parsed.pending_live.drain(..) {
            let http = state.http.clone();
            futs.push(async move {
                let mut req = http.get(&src.url);
                for (k, v) in &src.headers {
                    req = req.header(k.as_str(), v.as_str());
                }
                // ## 超时收紧：直播源是「附加内容」，不该拖死整次刷新
                //
                // 原来是 20s 连接 + 25s 读取，最坏一个源能拖 45 秒；
                // 而全是并发等待，整次刷新的耗时**等于最慢的那个源**。
                // 用户感知就是「订阅加载特别慢」。
                //
                // 直播源失败不影响点播可用性（点播源才是主体），
                // 所以给 8s / 12s：慢的就放弃，记一条警告继续。
                let res = tokio::time::timeout(std::time::Duration::from_secs(8), req.send()).await;
                match res {
                    Ok(Ok(resp)) if resp.status().is_success() => {
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(12),
                            resp.bytes(),
                        )
                        .await
                        {
                            Ok(Ok(b)) if b.len() <= 32 * 1024 * 1024 => {
                                let text = String::from_utf8_lossy(&b).to_string();
                                let p = if text.contains("#EXTM3U") || text.contains("#EXTINF") {
                                    playlist::parse_m3u(&text, &src.name)
                                } else {
                                    playlist::parse_txt(&text, &src.name)
                                };
                                let n: usize = p.groups.iter().map(|g| g.channels.len()).sum();
                                Ok::<(String, Vec<crate::model::LiveGroup>, usize), String>((
                                    src.name.clone(),
                                    p.groups,
                                    n,
                                ))
                            }
                            _ => Err(format!("{}: 读取超时或过大", src.name)),
                        }
                    }
                    Ok(Ok(resp)) => Err(format!("{}: HTTP {}", src.name, resp.status())),
                    Ok(Err(e)) => Err(format!("{}: {e}", src.name)),
                    Err(_) => Err(format!("{}: 连接超时", src.name)),
                }
            });
        }

        let mut expanded_sources = 0usize;
        let mut expanded_channels = 0usize;
        while let Some(r) = futs.next().await {
            match r {
                Ok((name, groups, n)) => {
                    expanded_sources += 1;
                    expanded_channels += n;
                    parsed.live_groups.extend(groups);
                    if n == 0 {
                        warnings.push(format!("直播源「{name}」拉取成功但未解析出频道"));
                    }
                }
                Err(msg) => warnings.push(format!("直播源拉取失败：{msg}")),
            }
        }
        if expanded_sources > 0 {
            state.logger.info(
                "config",
                &format!("已展开 {expanded_sources} 个直播源，共 {expanded_channels} 个频道"),
            );
        }
        state.logger.info(
            "config",
            &format!(
                "直播源展开：{n_live} 个源，耗时 {} ms（这是订阅刷新里最慢的一段，纯网络等待）",
                crate::runtime::sidecar::now_ms() - t_live
            ),
        );
    }

    let vod = parsed.sites.len() as u32;
    let live: u32 = parsed.live_groups.iter().map(|g| g.channels.len() as u32).sum();

    // 4. 可用性判定：必须至少有一个源，否则拒绝提交（A/B 回滚）
    let ok_to_apply = (vod + live) > 0;

    // 提交前校正豆瓣 jar：作者可能写了已失效的图床地址
    {
        let exe_root = state.exe_root().unwrap_or_else(|| std::path::PathBuf::from("."));
        let fixed = fixup_douban_jars(&mut parsed.sites, &exe_root);
        if fixed > 0 {
            state.logger.info(
                "config",
                &format!("已把 {fixed} 个豆瓣站点的失效 jar 换成本地可用的版本"),
            );
        }
    }

    let snapshot = Snapshot {
        revision: 0,
        fetched_at_ms: crate::runtime::sidecar::now_ms(),
        format: fmt_str,
        raw: String::new(), // 原文体积可能很大（含伪装图片），不必入库
        sites: parsed.sites.clone(),
        live_groups: parsed.live_groups.clone(),
        // 解析接口必须随快照一起存：播放时要靠它把播放页转成真实地址
        parses: parsed.parses.clone(),
    };

    let report = state
        .config
        .commit(&id, snapshot, ok_to_apply, warnings)
        .await?;

    // 5. 提交成功后把源注册进运行时池
    if !report.rolled_back {
        for s in parsed.sites {
            state.pool.register(s).await;
        }
        // ## 自动补齐这个订阅需要的 JAR
        //
        // 以前 JAR 只在用户点「重试下载」时才下载。结果是：新装用户
        // 加完订阅，界面一片「执行引擎缺失：N 个站点无法使用」，
        // 得自己一个个点重试 —— 而绝大多数地址其实是好的
        // （实测 11 个里 9 个能正常下）。这不是用户该操的心。
        //
        // 这里在后台补拉，不阻塞订阅刷新（JAR 有几 MB，串行等会让
        // 「添加订阅」慢到离谱）。失败的保持缺省，界面上仍有重试按钮。
        {
            let pool = state.pool.clone();
            let logger = state.logger.clone();
            tauri::async_runtime::spawn(async move {
                crate::commands_download::ensure_jars_for_sub(&pool, &logger).await;
            });
        }
        // ## 订阅内容变了 → 清空全部查询缓存
        //
        // 搜索/详情/播放缓存都是以「站点 + id」为键的，
        // 订阅更新后站点实现、片库、JAR 都可能变了，
        // 旧缓存继续生效会返回早已失效的结果（比如指向旧 JAR 的播放地址）。
        caches::clear_all();
        state.logger.info("config", "订阅已更新，查询缓存已清空");
        state.logger.info(
            "config",
            &format!(
                "订阅 {} 已更新：点播源 {} 个，直播 {} 个",
                id, report.vod, report.live
            ),
        );
        for w in &report.warnings {
            state.logger.warn("config", w);
        }
    } else {
        state
            .logger
            .error("config", &format!("订阅 {id} 解析失败，已回滚到上一版本"));
    }

    // 总耗时：用户能感知的「订阅加载慢」就是这里。
    state.logger.info(
        "config",
        &format!(
            "订阅「{}」刷新总耗时 {} ms（拉取 {fetch_ms} ms）",
            sub.name,
            crate::runtime::sidecar::now_ms() - t_all
        ),
    );

    Ok(report)
}

/// 后台自动更新：把到期的订阅逐个刷新一遍。
///
/// ## 为什么单独一个函数
///
/// 命令版 `refresh_subscription` 拿的是 `tauri::State`，只能在命令上下文里用。
/// 启动时的后台任务没有 `State`，但需要同样的刷新能力 ——
/// 所以这里接受 `&Arc<AppState>`，直接调内部实现。
///
/// ## 并发策略
///
/// **串行**刷新，不并发：几个订阅同时拉会把源站惹毛（实测部分源限流），
/// 而且刷新过程会重建合并视图，并发写索引没有收益只有风险。
///
/// 每个订阅之间留 1.5 秒间隔，进一步降低对源站的压力。
///
/// 返回成功刷新的个数。
pub async fn auto_update_due(state: &Arc<AppState>) -> usize {
    let due = state.config.due_for_update().await;
    if due.is_empty() {
        return 0;
    }
    state.logger.info(
        "config",
        &format!("自动更新：{} 个订阅已到更新时间", due.len()),
    );

    let mut ok = 0usize;
    for (id, name, _spec) in due {
        // 记录检查时刻：即使这次失败，也不会每次启动都重试同一个坏订阅
        let _ = state.config.note_auto_check(&id).await;

        match refresh_one(state, &id).await {
            Ok(report) => {
                ok += 1;
                state.logger.info(
                    "config",
                    &format!(
                        "自动更新「{name}」完成：点播 {} 个，直播 {} 个{}",
                        report.vod,
                        report.live,
                        if report.rolled_back { "（已回滚）" } else { "" }
                    ),
                );
            }
            Err(e) => {
                // 自动更新失败不打扰用户：源站临时抽风是常态，
                // 下次到点会再试。界面上仍能看到 last_error。
                state
                    .logger
                    .warn("config", &format!("自动更新「{name}」失败：{e}"));
            }
        }
        // 间隔：避免连续打同一个源站
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    }
    if ok > 0 {
        state.logger.info("config", &format!("自动更新结束：成功 {ok} 个"));
    }
    ok
}

/// 刷新单个订阅的内部实现（命令与后台任务共用）。
async fn refresh_one(state: &Arc<AppState>, id: &str) -> Result<RefreshReport> {
    // 复用命令逻辑：把 State 里的 Arc 拿出来调同一个实现。
    // 为了不复制一大段代码，这里直接用 `state` 的字段走一遍关键流程 ——
    // 但真正的实现仍在 refresh_subscription 里，通过一个内部宏式的
    // 转发无法做到（State 不可构造），所以这里走「精简版」：
    // 拉取 → 解析 → 提交 → 注册站点。
    let subs = state.config.list().await;
    let sub = subs
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| Error::NotFound(format!("订阅 {id}")))?;

    let (bytes, content_type) = fetch_bytes(&state.http, &sub.spec).await?;
    let declared_cs = content_type
        .as_deref()
        .and_then(|ct| ct.split("charset=").nth(1))
        .map(|s| s.trim().to_string());

    let (mut parsed, fmt, warnings) = parse_subscription_payload(
        state,
        &sub.spec,
        &sub.id,
        &sub.name,
        &bytes,
        declared_cs.as_deref(),
    )
    .await?;

    let vod = parsed.sites.len() as u32;
    let live: u32 = parsed.live_groups.iter().map(|g| g.channels.len() as u32).sum();
    let ok_to_apply = (vod + live) > 0;

    // 提交前校正豆瓣 jar（自动更新路径同样需要）
    {
        let exe_root = state.exe_root().unwrap_or_else(|| std::path::PathBuf::from("."));
        let fixed = fixup_douban_jars(&mut parsed.sites, &exe_root);
        if fixed > 0 {
            state.logger.info(
                "config",
                &format!("自动更新：已把 {fixed} 个豆瓣站点的失效 jar 换成可用版本"),
            );
        }
    }

    let snapshot = Snapshot {
        revision: 0,
        fetched_at_ms: crate::runtime::sidecar::now_ms(),
        format: format!("{fmt:?}").to_lowercase(),
        raw: String::new(),
        sites: parsed.sites.clone(),
        live_groups: parsed.live_groups.clone(),
        parses: parsed.parses.clone(),
    };

    let report = state
        .config
        .commit(id, snapshot, ok_to_apply, warnings)
        .await?;

    if !report.rolled_back {
        for s in parsed.sites {
            state.pool.register(s).await;
        }
        caches::clear_all();
        // 新内容可能带来新的 jar 依赖，后台补齐
        let pool = state.pool.clone();
        let logger = state.logger.clone();
        tauri::async_runtime::spawn(async move {
            crate::commands_download::ensure_jars_for_sub(&pool, &logger).await;
        });
    }
    Ok(report)
}

async fn fetch_bytes(
    client: &reqwest::Client,
    spec: &str,
) -> Result<(Vec<u8>, Option<String>)> {
    // file:// 或本地路径
    if spec.starts_with("file://") {
        let p = spec.trim_start_matches("file://");
        let b = std::fs::read(p)?;
        return Ok((b, None));
    }
    if !spec.starts_with("http://") && !spec.starts_with("https://") {
        let b = std::fs::read(spec)?;
        return Ok((b, None));
    }

    // 【UA 阶梯】国内源普遍按 UA 做访问控制，且不同站要求不同：
    // - 潇洒（9877.kstore.space）：**只要小写 okhttp/*** 才放行，其它一律 403
    // - 嗷呜（英格里希嗷呜.top）：okhttp 拿到 PNG 伪装配置，浏览器 UA 才拿到 HTML 页面
    // 因此按顺序尝试，第一个拿到「像配置的内容」的就用。
    //
    // 顺序设计：okhttp 优先（TVBox 生态的通用约定），再退回浏览器 UA。
    const UA_LADDER: [&str; 3] = [
        "okhttp/3.12.0",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        "Muguang/1.0",
    ];

    let mut last_err = String::new();
    for (i, ua) in UA_LADDER.iter().enumerate() {
        let resp = match tokio::time::timeout(
            std::time::Duration::from_secs(SUB_FETCH_TIMEOUT_SECS),
            client.get(spec).header("User-Agent", *ua).send(),
        )
        .await
        {
            // ## 网络层失败：**不再换 UA 重试**
            //
            // UA 阶梯是为了对付「按 UA 做访问控制」的站点（返回 403/伪装图），
            // 那些情况**连接是通的**，换 UA 立刻见效。
            //
            // 而连接超时 / DNS 失败 / 拒绝连接属于**网络不可达**，
            // 换任何 UA 都一样，只会让用户多等两轮超时。
            // 实测最坏情况：3 个 UA × (20s 连接 + 20s 读取) = 120 秒，
            // 这就是「订阅加载特别慢」的主因。
            Err(_) => {
                return Err(Error::Net(format!(
                    "订阅地址连接超时（{}s），请检查网络或订阅链接",
                    SUB_FETCH_TIMEOUT_SECS
                )));
            }
            Ok(Err(e)) => {
                // 连接类错误同样不重试
                if e.is_timeout() || e.is_connect() {
                    return Err(Error::Net(format!("订阅地址无法访问：{e}")));
                }
                last_err = format!("{e}");
                continue;
            }
            Ok(Ok(r)) => r,
        };

        if !resp.status().is_success() {
            last_err = format!("HTTP {}", resp.status());
            continue;
        }

        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        let bytes = match tokio::time::timeout(
            std::time::Duration::from_secs(SUB_FETCH_TIMEOUT_SECS),
            resp.bytes(),
        )
        .await
        {
            // 读取超时同样是网络问题，换 UA 无意义
            Err(_) => {
                return Err(Error::Net(format!(
                    "订阅内容读取超时（{}s）",
                    SUB_FETCH_TIMEOUT_SECS
                )));
            }
            Ok(Err(e)) => {
                last_err = format!("{e}");
                continue;
            }
            Ok(Ok(b)) => b,
        };

        if bytes.len() > 16 * 1024 * 1024 {
            return Err(Error::Config("订阅内容超过 16MB，已拒绝".into()));
        }
        if bytes.is_empty() {
            last_err = "响应为空".to_string();
            continue;
        }

        return Ok((bytes.to_vec(), ct));
    }

    Err(Error::Net(format!("订阅拉取失败（已尝试多种 UA）：{last_err}")))
}

// ───────────────────────── 配置视图 ─────────────────────────

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot2 {
    pub sites: Vec<Site>,
    pub live_groups: Vec<LiveGroup>,
    /// 合并后的解析接口（播放页「解析」面板用）
    pub parses: Vec<crate::config::ParseSpec>,
}

/// 某个源的首页内容。点播页首次进入用它铺海报墙。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteHomePage {
    pub items: Vec<Item>,
    /// 该源支持的分类（`type_id` + `type_name`），可用于做分类切换
    pub categories: Vec<SiteCategory>,
    pub total: usize,
    pub elapsed_ms: u64,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteCategory {
    pub id: String,
    pub name: String,
}

/// 前端启动时一次性拿全量配置（站点 + 直播分组）。
/// 前端首帧就绪后调用：把主窗口真正显示出来。
///
/// ## 为什么需要这个命令
///
/// 启动时窗口先创建好位置但保持隐藏，等 React 把首屏画完（挂载完成 +
/// 一个 rAF，确保样式已应用）才调用这里显示。这样用户不会看到
/// 「空白窗口闪一下再出现内容」的过程。
///
/// 重复调用是安全的（窗口已显示时 show/focus 无副作用）。
#[tauri::command]
pub async fn ui_ready(window: tauri::Window, state: State<'_, Arc<AppState>>) -> Result<()> {
    crate::state::UI_READY.store(true, std::sync::atomic::Ordering::SeqCst);
    state.logger.info("boot", "前端首帧就绪，显示窗口");
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
    Ok(())
}

#[tauri::command]
pub async fn snapshot(state: State<'_, Arc<AppState>>) -> Result<Snapshot2> {
    let merged = state.config.merged().await;
    let health = state.pool.health_snapshot().await;

    let sites = merged
        .sites
        .iter()
        .map(|s| {
            s.to_site(
                health
                    .get(&s.key)
                    .copied()
                    .unwrap_or(crate::model::Health::Unknown),
            )
        })
        .collect();

    Ok(Snapshot2 {
        sites,
        live_groups: merged.live_groups,
        parses: merged.parses,
    })
}

// ───────────────────────── 点播 ─────────────────────────

#[tauri::command]
pub async fn search(
    state: State<'_, Arc<AppState>>,
    site_key: String,
    key: String,
    page: u32,
    quick: bool,
) -> Result<SearchPage> {
    let started = crate::runtime::sidecar::now_ms();
    let rt = state.pool.acquire(&site_key).await?;
    let items = rt.search(&key, page.max(1), quick).await;
    let elapsed = (crate::runtime::sidecar::now_ms() - started) as u64;
    state
        .pool
        .note_result(&site_key, elapsed, items.is_ok())
        .await;

    match items {
        Ok(items) => {
            let has_next = items.len() >= 20; // 经验阈值：TVBox 源首页一般 20~24 条
            Ok(SearchPage { items, page, has_next, elapsed_ms: elapsed })
        }
        Err(e) => {
            state.logger.warn("search", &format!("{site_key}: {e}"));
            Err(e)
        }
    }
}

/// 取某个源的首页内容（`homeContent`）。
///
/// ## 为什么点播页需要它
///
/// 很多 JAR 源的 `searchContent` 在**关键词为空**时直接返回空数组，
/// 而 `homeContent` 有几十条海报（实测 Duboku 81 条、DongPian 88 条）。
/// 之前点播页用空关键词调 search，结果永远是「没有内容」，
/// 用户以为整个点播功能坏了。
///
/// 返回解析好的条目列表，前端不需要关心源原始的 JSON 字段名。
#[tauri::command]
pub async fn site_home(
    state: State<'_, Arc<AppState>>,
    site_key: String,
) -> Result<SiteHomePage> {
    let started = crate::runtime::sidecar::now_ms();
    // 网盘类源：调用前确保 cookie 文件在位（%TEMP% 被清理后自动补齐）
    crate::commands_pan::ensure_pan_credentials(state.inner(), &site_key).await;
    let rt = state.pool.acquire(&site_key).await?;
    let raw = rt.home().await;
    let elapsed = (crate::runtime::sidecar::now_ms() - started) as u64;
    state
        .pool
        .note_result(&site_key, elapsed, raw.is_ok())
        .await;

    let raw = match raw {
        Ok(v) => v,
        Err(e) => {
            state.logger.warn("home", &format!("{site_key}: {e}"));
            return Err(e);
        }
    };

    // 源返回 {class:[...], list:[...], filters:{...}}
    // 用统一的 parse_vod_list：它同时兼容 catvod 与 vod_* 与 sidecar 归一化的字段
    let items = parse_vod_list(&raw);

    // ## 识别「源要求授权」的占位响应
    //
    // 部分「爱看」JAR 源内嵌了准入校验：未授权时它不报错，
    // 而是返回一条占位条目，内容大致是：
    //   {"hostAdmission":"pending",
    //    "list":[{"vod_id":"__host_pending__","vod_name":"爬虫组件加载中，请稍候"}]
    // 而且无论刷新多少次都停在 pending。
    //
    // 如果不识别它，界面就会把这条占位当成正常内容显示出来：
    // 没有海报（占位项没有 vod_pic 字段）、点了也没有详情。
    // 用户看到的就是「这个源的站点加载不出来 / 不出封面」。
    //
    // 这里明确报错，让界面显示「该源需要授权」，
    // 而不是伪装成「有内容但都是空的」。
    if raw.get("hostAdmission").is_some() {
        let pending = items.is_empty()
            || items
                .iter()
                .all(|it| it.id.contains("host_pending") || it.name.contains("加载中"));
        if pending {
            return Err(Error::Unsupported(
                "该源要求授权后才能使用（源返回「爬虫插件加载中」占位内容），请换用其他源".into(),
            ));
        }
    }

    // 分类（供后续做分类切换用）
    let categories: Vec<SiteCategory> = raw
        .get("class")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    Some(SiteCategory {
                        id: v.get("type_id")?.as_str()?.to_string(),
                        name: v.get("type_name")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let total = items.len();
    state
        .logger
        .info("home", &format!("{site_key}: {total} 条、{} 个分类", categories.len()));

    Ok(SiteHomePage {
        items,
        categories,
        total,
        elapsed_ms: elapsed,
    })
}

/// 取某个站点某个分类的首页（`categoryContent`）。
///
/// 点播页切分类用它。和 `site_home` 的关系：
/// `site_home` 给的是「最近更新」这种默认栏目，切到其它栏目走这里。
#[tauri::command]
pub async fn site_category(
    state: State<'_, Arc<AppState>>,
    site_key: String,
    tid: String,
    page: u32,
) -> Result<SearchPage> {
    let started = crate::runtime::sidecar::now_ms();
    // 网盘类源：调用前确保 cookie 文件在位（%TEMP% 被清理后自动补齐）
    crate::commands_pan::ensure_pan_credentials(state.inner(), &site_key).await;
    let rt = state.pool.acquire(&site_key).await?;
    let raw = rt.category(&tid, page.max(1), false, &Default::default()).await;
    let elapsed = (crate::runtime::sidecar::now_ms() - started) as u64;
    state
        .pool
        .note_result(&site_key, elapsed, raw.is_ok())
        .await;

    let raw = match raw {
        Ok(v) => v,
        Err(e) => {
            state
                .logger
                .warn("category", &format!("{site_key}/{tid}: {e}"));
            return Err(e);
        }
    };

    let items = parse_vod_list(&raw);
    let has_next = items.len() >= 18;
    Ok(SearchPage { items, page, has_next, elapsed_ms: elapsed })
}

/// 把源返回的 `{list:[{vod_id,vod_name,vod_pic,vod_remarks}]}` 解析成条目。
///
/// `homeContent` 与 `categoryContent` 的列表字段完全一致，抽出来共用。
/// 把源返回的 `{list:[...]}` 解析成条目。
///
/// ## 字段名有两种都要认
///
/// - **JAR 源**（SpiderRunner）原样吐 catvod 风格：`vod_id` / `vod_name` / `vod_pic` / `vod_remarks`
/// - **py / js 源**由 sidecar 已经归一化成驼峰：`id` / `name` / `pic` / `remarks`
///
/// 之前只认 `vod_*`，导致 py/js 源的分类型全部解析成 0 条 ——
/// 表现为「分类标签出来了，但点开是空的」，而直连 sidecar 明明拿到 20 条数据。
/// 这是统一版本的列表解析，与 `runtime::process::search` 复用。
///
/// 搜索结果必须走它：源返回的是 `vod_*` 字段，而 `Item` 用的是驼峰名，
/// 直接反序列化会全部失败并被静默丢弃（那就是「源有数据却搜不到」的原因）。
pub fn parse_vod_list_pub(raw: &serde_json::Value) -> Vec<Item> {
    parse_vod_list(raw)
}

fn parse_vod_list(raw: &serde_json::Value) -> Vec<Item> {
    // 有的源把列表包在 `list` 里，有的直接给 `items`
    let arr = raw
        .get("list")
        .or_else(|| raw.get("items"))
        .and_then(|x| x.as_array());

    let Some(arr) = arr else { return Vec::new() };

    let s = |v: &serde_json::Value, keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(x) = v.get(*k).and_then(|x| x.as_str()) {
                let t = x.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            }
        }
        None
    };

    arr.iter()
        .filter_map(|v| {
            let raw_id = s(v, &["id", "vod_id", "vodId"])?;
            let name = s(v, &["name", "vod_name", "vodName"])?;
            let remarks = s(v, &["remarks", "vod_remarks", "vodRemarks"]);
            // ## 去广告：跳过明显是广告的条目
            //
            // 广告条目常见两种形式：
            // - 片名直白：「加群看片」「商务合作」
            // - 片名正常但备注写「点击领福利」「扫码下载APP」
            // 两者都拦（见 adfilter::should_drop_item）。
            if crate::adfilter::should_drop_item(&name, remarks.as_deref()) {
                return None;
            }
            Some(Item {
                // 保留源给的原始 id：部分源**必须**用完整串才能取详情，
                // 所以 detail 失败时再回退到规范化形态（见 detail 命令）。
                id: raw_id,
                name,
                pic: s(v, &["pic", "vod_pic", "vodPic"]),
                remarks,
                year: s(v, &["year", "vod_year", "vodYear"]),
                // 网盘类源靠 `vod_tag` 区分「文件夹 / 文件」，必须透传，
                // 否则文件夹会被当成影片去取详情，详情 0 集 → 点进去是空的。
                tag: s(v, &["tag", "vod_tag", "vodTag"]),
            })
        })
        .collect()
}

/// 规范化源的 `vod_id`。
///
/// ## 为什么需要
///
/// 部分源（实测「爱看机器人」「小虎斑」）把 `vod_id` 塞成了一个**复合串**：
///
/// ```text
/// /play/626373$$$嫌疑人之不可撤销$$$https://...jpg@Headers={"User-Agent":"...","Referer":"..."}
/// ```
///
/// 即「路径前缀 `$$$` 片名 `$$$` 海报+请求头」。
/// 把这个串原样传给 `detailContent`，源内部解析失败，
/// 表现为详情页打不开、抛 `ArrayStoreException`。
///
/// 真正的 id 是 `/play/` 后面的数字串。这里统一剥掉：
/// - 取第一个 `$$$` 之前的部分
/// - 去掉 `/play/`、`/detail/` 这类路径前缀
///
/// 正常源（纯数字/字母 id）不受影响。
fn normalize_vod_id(raw: &str) -> String {
    let head = raw.split("$$$").next().unwrap_or(raw).trim();
    // 串里带了 @Headers=... 之类也一并切掉（极少数情况下没有 $$$）
    let head = head.split('@').next().unwrap_or(head).trim();
    // 去掉 /play/ /detail/ 这类前缀，只留实际标识
    for p in ["/play/", "/detail/", "/vod/"] {
        if let Some(rest) = head.strip_prefix(p) {
            // 前缀后可能还有 /，再切一次
            let rest = rest.trim_start_matches('/');
            return rest.to_string();
        }
    }
    head.to_string()
}

#[tauri::command]
pub async fn detail(
    state: State<'_, Arc<AppState>>,
    site_key: String,
    id: String,
) -> Result<Detail> {
    // ## 详情缓存：同一部片反复进出不再重拉
    //
    // 用户在详情页和播放页之间来回切换、从历史/收藏再次进入同一部片，
    // 都会重复请求同一个 (站点, id)。而 JAR 源的 detailContent 要走
    // JVM + 网络，单次 0.3~4 秒。
    //
    // 5 分钟 TTL 足够覆盖「看片途中回详情页」的节奏，
    // 又不会让用户看到过期的集数列表。
    let cache = caches::detail();

    let cache_key = format!("{site_key}\u{1}{id}");
    if let Some(hit) = cache.get(&cache_key) {
        return Ok((*hit).clone());
    }

    let started = crate::runtime::sidecar::now_ms();
    // 网盘类源：调用前确保 cookie 文件在位（%TEMP% 被清理后自动补齐）
    crate::commands_pan::ensure_pan_credentials(state.inner(), &site_key).await;
    let rt = state.pool.acquire(&site_key).await?;
    let res = rt.detail(&id).await;
    let elapsed = (crate::runtime::sidecar::now_ms() - started) as u64;
    state
        .pool
        .note_result(&site_key, elapsed, res.is_ok())
        .await;

    // ## 源内部瞬时异常 → 重试
    //
    // 实测（单 JVM + 单线程直接调 SpiderRunner）：
    //   同一个站点、同一个 id，连续 3 次 detailContent **全部成功**，
    // 但在应用里并发执行时会出现：
    //   java.lang.ArrayStoreException / NullPointerException ... iterator()
    // 这类异常来自**蜘蛛之间共享的静态工具类**（jar 里的
    // `com.github.catvod.spider.merge.*`）在多线程同时写它 ——
    // 蜘蛛代码不是线程安全的，而 jar 是预编译的、无法修改。
    //
    // 好消息是这类异常是**瞬时**的（不是数据坏了），
    // 等其它线程跑完、状态恢复后重试几乎必然成功。
    // 所以这里加一次「同 id 重试」，比让用户看到「详情加载失败」好得多。
    let res = match res {
        Ok(d) => Ok(d),
        Err(first_err) => {
            if is_transient_source_error(&first_err) {
                // 稍等让并发线程收尾，再重试（不阻塞太久）
                tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                let rt2 = state.pool.acquire(&site_key).await?;
                match rt2.detail(&id).await {
                    Ok(d) => {
                        state.logger.info(
                            "detail",
                            &format!("{site_key} / {id} 解析异常后重试成功（{} 集）", d.episodes.len()),
                        );
                        Ok(d)
                    }
                    Err(_) => Err(first_err),
                }
            } else {
                Err(first_err)
            }
        }
    };
    // ## 详情失败时用「规范化 id」重试一次
    //
    // 部分源的 `vod_id` 是复合串（`/play/626373$$$片名$$$海报@Headers=...`），
    // 直接用它请求会失败，但剥掉 `$$$` 之后的内容往往就能成功。
    //
    // 反过来也有源**必须**带完整串，所以这里不预先改，而是
    // 「先用原样、失败再试规范化后的」，两种形态都能覆盖。
    let res = match res {
        Ok(d) => Ok(d),
        Err(first_err) => {
            let alt = crate::commands::normalize_vod_id_pub(&id);
            if alt != id && !alt.is_empty() {
                state
                    .logger
                    .info(
                        "detail",
                        &format!("{site_key} / {id} 失败，改用规范化 id 重试：{alt}"),
                    );
                let rt2 = state.pool.acquire(&site_key).await?;
                match rt2.detail(&alt).await {
                    Ok(d) => Ok(d),
                    // 重试也失败：上报第一次的错误（更贴近源的真实原因）
                    Err(_) => Err(first_err),
                }
            } else {
                Err(first_err)
            }
        }
    };
    // 详情失败一律落日志：界面只会显示一句错误，
    // 排查时必须知道是哪个站点、哪个 id、什么异常。
    match &res {
        Ok(d) => state.logger.info(
            "detail",
            &format!(
                "{site_key} / {id} 详情 ok：{} 集（{}ms）",
                d.episodes.len(),
                elapsed
            ),
        ),
        Err(e) => state
            .logger
            .warn("detail", &format!("{site_key} / {id} 详情失败：{e}")),
    }
    // 只缓存成功的详情，且要求真的有集数：
    // 空详情多半是源临时抽风，缓存下来会让用户「重试也还是空」。
    if let Ok(d) = &res {
        if !d.episodes.is_empty() {
            cache.put(cache_key, d.clone());
        }
    }
    res
}

/// 与 detail 相同的 id 规范化（供 detail 重试使用）。
pub fn normalize_vod_id_pub(raw: &str) -> String {
    normalize_vod_id(raw)
}

/// 判断是否为「源内部瞬时异常」（并发共享静态状态导致，重试可恢复）。
///
/// 覆盖实测遇到的几类：
/// - `ArrayStoreException`：蜘蛛共享静态数组被并发写入
/// - `NullPointerException ... iterator()`：静态缓存被并发清空
/// - `JSONException`：共享 Gson 实例被并发使用
///
/// **不包括** `StackOverflowError` —— 那是源自身的无限递归，
/// 重试多少次都一样，重试只是浪费时间。
fn is_transient_source_error(e: &Error) -> bool {
    let msg = e.to_string();
    if msg.contains("StackOverflowError") {
        return false;
    }
    /**
     * ## 进程级瞬时失败也要重试（对齐 WinBox 的回退语义）
     *
     * WinBox 的 `PoolResult.ok=false` 只表示「进程/传输层失败」，调用方
     * **应当回退重试**（`reason: 'exit' | 'stdin' | 'spawn-error'`）。
     *
     * 我们原来只把「JVM 内部抛异常」当瞬时错误，而 `Error::ProcessGone`
     * （`源进程已退出` / `flush stdin 失败：管道正在被关闭`）直接失败返回。
     * 但这类错误恰恰是**最该重试**的：`pool.acquire` 发现实例不活会自动
     * 重建 JVM，重试一次几乎必然成功。
     *
     * 实测症状：「花卷 / 26370 详情失败：源进程已退出：flush stdin 失败：
     * 管道正在被关闭。 (os error 232)」—— JVM 刚被回收/崩溃，重建后
     * 详情完全正常（干净环境下连跑 3 次全 OK，2 条线路）。
     */
    if matches!(e, Error::ProcessGone(_)) {
        return true;
    }
    if msg.contains("进程已退出") || msg.contains("管道正在被关闭") || msg.contains("flush stdin")
    {
        return true;
    }
    msg.contains("源内部异常")
        && (msg.contains("ArrayStoreException")
            || msg.contains("NullPointerException")
            || msg.contains("JSONException")
            || msg.contains("ConcurrentModification"))
}

/// 源返回「站内播放页 + parse≠0」时，尝试用官方接口换成真直链。
///
/// ## 触发条件收得很紧
///
/// 只有这三条同时满足才会去请求官方接口：
///
/// 1. 该条地址 `parse != 0`（源自己说「我这不是直链」）；
/// 2. 地址是**站内播放页**（`bilibili.com/bangumi/play/epXXX` 这类）；
/// 3. 认得出是哪个平台、且该平台在内置支持列表里（当前只有哔哩）。
///
/// 任何一条不满足就原样返回 —— 这保证了「新增一条更好的路」不会
/// 改变其它源的行为（那些本来就正常返回直链的源完全不受影响）。
///
/// 换出来的直链会**连请求头一起**写进 `PlayUrl.headers`：
/// 哔哩 CDN 不带 Referer 直接 403（实测），少了这个头换了也白换。
async fn enrich_with_official(
    state: &Arc<AppState>,
    site_key: String,
    mut v: Vec<PlayUrl>,
) -> Vec<PlayUrl> {
    // 用户填的哔哩 Cookie（会员片取完整正片必需）。
    // 读一次就够：同一个 play 请求里不会中途变。
    let mut out = Vec::with_capacity(v.len());
    for mut u in v.drain(..) {
        // 已经是直链就不动它
        if u.parse == 0 {
            out.push(u);
            continue;
        }
        match crate::player::official::fetch(&state.http, &u.url).await {
            // ## 关键：**只有拿到完整正片才采纳**，试看片不覆盖
            //
            // 对齐 winbox 的默认策略：第三方解析站能给完整片（常常还是 4K），
            // 官方接口在未登录时只给试看片段。所以：
            //
            // - 官方给的是**完整正片** → 用它（质量稳、不依赖第三方站）；
            // - 官方给的只是**试看片段** → **保留原地址不覆盖**，让前端去跑
            //   解析接口拿完整片。否则就把「能看完整的路」堵死了：
            //   用户明明有能用的解析线路，却被迫看 1 分钟试看。
            //
            // 这也解释了用户说的「有解析地址不需要会员」—— 解析站给的是
            // 完整片，跟会不会员无关，关键是别用试看片把它顶掉。
            Ok(Some(s)) if !s.preview => {
                state.logger.info(
                    "play",
                    &format!(
                        "{site_key} 官方接口直取成功（{}）：{}",
                        s.how,
                        truncate(&s.url, 80)
                    ),
                );
                u.url = s.url;
                u.parse = 0;
                u.preview = false;
                u.real_secs = None;
                // 官方给的 Referer/UA 优先级高于源给的（源给的是空的）
                let hdr_count = s.headers.len();
                for (k, val) in s.headers {
                    u.headers.insert(k, val);
                }
                // 头是不是真的带上了，是「能不能出画面」的关键。
                // 找不到这条日志就说明源头（官方接口）没给头。
                state.logger.info(
                    "play",
                    &format!(
                        "{site_key} 官方直取附带 {hdr_count} 个请求头：{}",
                        u.headers.keys().cloned().collect::<Vec<_>>().join(",")
                    ),
                );
                out.push(u);
            }
            Ok(Some(s)) => {
                // 只拿到试看片段：**不覆盖**，让前端走解析接口。
                //
                // ## 为什么必须保留原地址
                //
                // 试看地址虽然能播，但它只有 1 分钟。如果在这里把它写成
                // `parse = 0` 的直链，前端会**直接播广告般的 1 分钟**
                // 而不再去问解析站 —— 用户明明有能用的完整线路，却被
                // 这个「技术上更稳但内容不全」的结果挡死。
                //
                // 所以：原样保留站内页地址（`parse` 仍为 1），前端会照旧
                // 走「解析接口」那一轮；全部失败后才退回官方试看片。
                // 这就是 winbox 的策略顺序（解析站优先、官方兜底）。
                state.logger.info(
                    "play",
                    &format!(
                        "{site_key} 官方接口只给出试看片段（{}），保留站内页让解析站先试",
                        s.real_secs
                            .map(|x| format!("{x}s"))
                            .unwrap_or_else(|| "?".into())
                    ),
                );
                // 不动 u：地址、parse、headers 全部保持原样，
                // 前端据此继续走解析接口那一轮。
                out.push(u);
            }
            Ok(None) => {
                // 认不出平台 / 该平台不支持内置换流：原样保留
                out.push(u);
            }
            Err(e) => {
                state.logger.warn(
                    "play",
                    &format!("{site_key} 官方接口直取失败（{}），保持原地址", truncate(&e.to_string(), 90)),
                );
                out.push(u);
            }
        }
    }
    out
}

#[tauri::command]
pub async fn play(
    state: State<'_, Arc<AppState>>,
    site_key: String,
    flag: String,
    line: Option<String>,
) -> Result<Vec<PlayUrl>> {
    // ## 播放地址缓存
    //
    // 播放地址是**有时效的**（很多源的直链带 token，几分钟后失效），
    // 但在几分钟内重复播放同一集是常态操作：
    //   · 播放失败 → 切线路换源 → 又切回来
    //   · 退出播放页又点进来
    //   · 换线路后又想切回原线路
    //
    // 3 分钟 TTL：覆盖上面这些来回操作，又不会用到已过期的 token。
    let cache = caches::play();

    let line_key = line.as_deref().unwrap_or("").trim().to_string();
    let cache_key = format!("{site_key}\u{1}{line_key}\u{1}{flag}");

    // ## 站点的 playerType 必须在**任何**返回路径上注入
    //
    // 早先这一句是 `if let Some(hit) = cache.get(..) { return hit }`，
    // 而 playerType 的注入写在函数**末尾** —— 于是缓存命中时直接返回，
    // playerType 永远是 None。
    //
    // 表现：某部片第一次播完（写入缓存），3 分钟内再点同一集，
    // 前端 `u.playerType` 是 undefined → 走不到「外置播放器」分支
    // → 又拿站内页去打几十个解析接口 → 黑屏。用户看到的是
    // 「同一个链接，刚才还能播，现在又不行了」这种飘忽的症状。
    //
    // 现在先把 playerType 查出来，两条返回路径都用同一个收尾函数。
    let site_player_type = state
        .config
        .merged()
        .await
        .sites
        .iter()
        .find(|s| s.key == site_key)
        .and_then(|s| s.player_type.clone());

    let with_player_type = |mut v: Vec<PlayUrl>| {
        if let Some(pt) = &site_player_type {
            for u in v.iter_mut() {
                if u.player_type.is_none() {
                    u.player_type = Some(pt.clone());
                }
            }
        }
        v
    };

    if let Some(hit) = cache.get(&cache_key) {
        return Ok(with_player_type((*hit).clone()));
    }

    let started = crate::runtime::sidecar::now_ms();
    // 网盘类源：调用前确保 cookie 文件在位（%TEMP% 被清理后自动补齐）
    crate::commands_pan::ensure_pan_credentials(state.inner(), &site_key).await;
    let rt = state.pool.acquire(&site_key).await?;
    // ## flag 同时是 id
    //
    // 前端调 `play(siteKey, flag)`，这个 flag 来自详情页的 `episode.url`，
    // 也就是**剧集真实地址**。而 TVBox 的 `playerContent(flag, id, vipFlags)`
    // 约定里 `id` 才是「要播什么」。
    //
    // 之前这里传的是 `None`，sidecar 收到 `id=""`，源返回
    // `{parse:1, url:""}` 被前端过滤掉（要求 parse==0）→ 弹「没有可用地址」，
    // 用户看到的就是「点了不出播放页」。
    // ## TVBox 的 `playerContent(flag, id)`：flag 是**线路名**，id 才是剧集标识
    //
    // 网盘 JAR 源（PanWebShare 系）的 `playerContent` 用第一个参数 flag 判断
    // 当前是哪条线路：`flag.contains("夸克")` / `"UC"` / `"百度"` …，
    // 第二个参数 id 才是要解析的那一集（如 `xxx__fs_id`）。
    // 之前这里把剧集标识同时当 flag 和 id 传，JAR 源在 flag 里认不出线路，
    // 直接返回空串 —— 日志表现就是「源返回 play：url=Null → 播放 ok：0 条地址」。
    // 前端现在会带上 line（来自 `vod_play_from` 的线路名）；缺失时保持旧行为，
    // 非 JAR 运行时（py/js/采集站）仍把剧集标识当 flag，不受影响。
    // TVBox 约定的 playerContent(flag, id) / play(flag, id) 里：
    //   flag = 线路名（vod_play_from），id = 本集地址/标识。
    // JAR 源一直按这个约定传；Python 与 JS（含本地导入的经典爬虫脚本）
    // 也需要线路名，否则 playerContent 里按 flag 选线路的逻辑失效，
    // 只认 flag 当地址的源还会直接取不到流。drpy 引擎仍沿用旧的
    // 「flag=剧集地址」约定。
    let use_line_flag = matches!(
        rt.spec().kind,
        RuntimeKind::Jar | RuntimeKind::Py | RuntimeKind::Js
    );
    let play_flag = jar_play_flag(line.as_deref(), &flag, use_line_flag);
    let res = rt.play(&play_flag, Some(&flag)).await;
    let elapsed = (crate::runtime::sidecar::now_ms() - started) as u64;
    state
        .pool
        .note_result(&site_key, elapsed, res.is_ok())
        .await;

    // 播放同样可能撞上「蜘蛛共享状态被打扰」的瞬时异常。
    // 这类错误重试一次基本能过（原理同 detail 命令）。
    //
    // ## 「0 条地址」也重试
    //
    // 源返回空地址有两种可能：这一集真的没有（换源才行），
    // 或源内部临时抽风（等一下重试就好）。
    // 用户分不清这两种，但重试一次成本极低（几百毫秒），
    // 能把后一种情况救回来，避免无谓地触发整轮自动换源。
    let res = match res {
        Ok(v) if !v.is_empty() => Ok(v),
        other => {
            let should_retry = match &other {
                // 走到这个分支的 Ok 一定是空列表（非空的在上面就返回了），
                // 按上面的理由重试一次。
                Ok(_) => true,
                Err(e) => is_transient_source_error(e),
            };
            if should_retry {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                let rt2 = state.pool.acquire(&site_key).await?;
                match rt2.play(&play_flag, Some(&flag)).await {
                    Ok(v) => Ok(v),
                    // 重试仍失败：保留第一次的结果（空或错误）
                    // 让上层按原有逻辑处理（触发自动换源）
                    Err(_) => other,
                }
            } else {
                other
            }
        }
    };
    // 播放失败要落日志：界面只显示「没有可用地址」，
    // 排查时需要知道是哪个站点、哪一集、什么原因。
    match &res {
        Ok(v) => state.logger.info(
            "play",
            &format!("{site_key} / {flag} 播放 ok：{} 条地址", v.len()),
        ),
        Err(e) => state
            .logger
            .warn("play", &format!("{site_key} / {flag} 播放失败：{e}")),
    }

    // ## 官源补救：源只给站内页时，应用自己调官方接口取流
    //
    // 实测订阅里 6 个芒果源 + 2 个哔哩源，`play()` 一律返回
    // `{url: 站内页, parse: 1, jx: 1}` —— **它们自己不取流**。
    // 往下走就是那三十多个网页解析接口，而实测对这两家可播率是 0，
    // 用户最后看到黑屏或被推去外部浏览器。
    //
    // 所以这里在**源返回之后、交给前端之前**补一手：
    // 认出哔哩的 ep 号就调官方接口换成 CDN 直链，连 Referer 一起返回。
    // 失败（芒果、或接口抽风）就保持原样，让上层继续原有链路 ——
    // 这只是新增一条更好的路，不改变原有行为。
    // ## 网盘「无限」线路 = 免转存直链云播（宿主侧升级）
    //
    // 用户口径（2026-12-22）：无限模式**不转存**，直接云播；原画模式才是转存。
    // jar 的「夸克无限 / UC无限」`playerContent` 返回的是它自己 JVM 里的本机代理
    // `http://127.0.0.1:9978/proxy?do=pan&type=2&site=quark&shareId=…&fileId=…&fileToken=…`
    // （夸克 `w.hh` → 官方 `file/download`，UC `B.ff` → 官方 `file/download`，都不调
    // `sharepage/save`）。这层 JVM 管道实测会 `Connection reset by peer` / `Read end dead`，
    // 长片拖动不稳。这里把它升级为宿主自己的直链/宿主 StreamProxy：
    //   · 夸克：用同一组 `pwd_id/fid/file_token` 直接向官方换 CDN `download_url`；
    //   · UC / 夸克接口临时失败：宿主 StreamProxy 以 jar 本机代理为上游（源仍是无限协议）；
    //   · 百度无限：免转存直链已被百度风控（errno=2/118），**明确报错**，绝不回退「原画（转存）」。
    let res = match res {
        Ok(v) => upgrade_pan_wuxian(&state, line.as_deref().unwrap_or(&play_flag), v).await,
        Err(e) => Err(e),
    };

    // 只缓存「有地址」的结果：空地址不能缓存住，
    // 否则用户重试时直接拿到缓存的空结果，永远没有第二次机会。
    if let Ok(v) = &res {
        if !v.is_empty() {
            cache.put(cache_key, v.clone());
        }
    }
    // ## 把站点的 playerType 带到每条地址上
    //
    // 哔哩、芒果这类官源要 `playerType: "2"`。放在后端注入是因为
    // Site 配置只在后端有；前端若再查一次快照会多一次 IPC，
    // 还可能碰上快照未加载完的时序问题。
    res.map(with_player_type)
}

/// 把网盘「无限（免转存直链云播）」线路的 jar 本机代理升级成宿主层可播地址。
///
/// 仅处理 `pan_cloud::is_local_pan_direct_proxy` 认定的 `type=2` 本机代理；
/// 其它地址（普通 CDN、m3u8、哔哩/芒果官方流、原画转存代理…）原样返回。
async fn upgrade_pan_wuxian(
    state: &Arc<AppState>,
    line: &str,
    v: Vec<crate::model::PlayUrl>,
) -> crate::error::Result<Vec<crate::model::PlayUrl>> {
    let mut out = Vec::with_capacity(v.len());
    for mut u in v {
        // ## UC 普画（TV 转码 HLS）经宿主 StreamProxy 转发
        //
        // jar 的「UC普画」返回 `https://video-play-*.drive.uc.cn/qv/…/media.m3u8`
        // 加 Cookie/Referer/UA 头。内置 hls.js 的 XHR 不允许设置 Cookie/UA 头，
        // 直接交给它会 403/鉴权失败；mpv 虽然能带，但 m3u8 里的分片也要同一组头。
        // 用宿主流代理统一转发清单与分片：上游带 jar 的 UA/Cookie/Referer，
        // 前端拿本地 `/s/…` 地址即可播放。仅限 UC CDN 的 m3u8，不影响其它源。
        let is_uc_hls = (line.contains("UC") || line.contains("uc"))
            && (u.url.contains(".drive.uc.cn/") || u.url.contains("video-play-"))
            && (u.url.contains(".m3u8") || u.url.contains("/qv/"));
        if is_uc_hls && !crate::pan_cloud::is_local_pan_direct_proxy(&u.url) {
            match state.stream_proxy.route(&u.url, &u.headers).await {
                Ok(local) => {
                    state.logger.info(
                        "play",
                        &format!(
                            "UC 普画（TV 转码 HLS）经宿主代理：{} → {}",
                            truncate(&u.url, 70),
                            truncate(&local, 60)
                        ),
                    );
                    u.url = local;
                    u.headers = std::collections::HashMap::new();
                    u.parse = 0;
                    u.preview = false;
                    u.real_secs = None;
                    out.push(u);
                    continue;
                }
                Err(e) => {
                    state.logger.warn(
                        "play",
                        &format!("UC 普画 HLS 登记宿主代理失败（{line}）：{e}"),
                    );
                }
            }
        }
        if !crate::pan_cloud::is_local_pan_direct_proxy(&u.url) {
            out.push(u);
            continue;
        }
        // 只有「无限」才走免转存直连；原画 / 其它模式保持源给的代理（转存）不动。
        if !crate::pan_cloud::is_wuxian_direct(line, &u.url) {
            out.push(u);
            continue;
        }
        let prefs = state.config.prefs().await;
        let account_cookie = crate::pandrive::pick_cookie_for_site(
            &prefs.pan_accounts,
            crate::pan_cloud::pan_site_of(line, &u.url).unwrap_or(""),
        );
        match crate::pan_cloud::upgrade_wuxian(
            &state.stream_proxy,
            line,
            &u.url,
            &u.headers,
            account_cookie.as_deref(),
        )
        .await
        {
            Ok(c) => {
                state.logger.info(
                    "play",
                    &format!(
                        "网盘无限直连云播：{} → {}（上游 {}）",
                        c.how,
                        truncate(&c.url, 60),
                        truncate(&c.upstream, 80)
                    ),
                );
                u.url = c.url;
                u.headers = c.headers;
                u.parse = 0;
                u.preview = false;
                u.real_secs = None;
                out.push(u);
            }
            Err(e) => {
                // 不把不可播的「无限」代理塞给播放器，也不用「原画（转存）」顶替：
                // 直接给出可读错误，让前端走换线路/换源，由用户自己选是否要转存。
                state.logger.warn(
                    "play",
                    &format!("网盘无限免转存直连不可用（{line}）：{e}"),
                );
                return Err(e);
            }
        }
    }
    Ok(out)
}

/// 选择传给 `SourceRuntime::play(flag, id)` 的第一个参数（TVBox 的 flag）。
///
/// JAR 网盘源要求 flag = 线路名；没有线路名（老数据 / 历史记录）时退回剧集
/// 标识本身，与非 JAR 运行时保持一致。`line` 为空白视同缺失。
fn jar_play_flag(line: Option<&str>, episode_id: &str, is_jar: bool) -> String {
    if is_jar {
        if let Some(l) = line.map(str::trim).filter(|s| !s.is_empty()) {
            return l.to_string();
        }
    }
    episode_id.to_string()
}

// ───────────────────────── 直播 ─────────────────────────

#[tauri::command]
pub async fn live_groups(state: State<'_, Arc<AppState>>) -> Result<Vec<LiveGroup>> {
    // ## 在这里就按「当前订阅」过滤，而不是只靠前端
    //
    // `merged.live_groups` 是**所有启用订阅**的并集（藤原那种自带
    // 15000+ 频道的订阅会全部进来）。原先只由前端按
    // `origin === activeSubId` 过滤，一旦前端拿到 active 与实际
    // 合并结果的时序错开（切订阅的瞬间很常见），就会看到
    // 「切到潇洒了，直播页还是藤原的频道」。
    //
    // 后端过滤是同一份真相源，前端那份过滤保留作兜底即可。
    //
    // 保留规则：
    //   · `origin` 等于当前订阅 id → 当前订阅自带的分组；
    //   · `origin` 是独立直播源 id → 用户自己加的，与订阅无关，始终保留；
    //   · `origin` 为空 → 老快照没这个字段，保守保留。
    let merged = state.config.merged().await;
    let active = state.config.active_id().await;
    let live_ids: std::collections::HashSet<String> = state
        .config
        .list_live_sources()
        .await
        .into_iter()
        .map(|s| s.id)
        .collect();
    Ok(merged
        .live_groups
        .into_iter()
        .filter(|g| {
            if g.origin.is_empty() {
                return true;
            }
            if live_ids.contains(&g.origin) {
                return true;
            }
            g.origin == active
        })
        .collect())
}

/// 批量探测频道健康度。
#[tauri::command]
pub async fn probe(
    state: State<'_, Arc<AppState>>,
    channel_ids: Vec<String>,
) -> Result<Vec<ProbeResult>> {
    let groups = state.config.merged().await.live_groups;
    let ids: std::collections::HashSet<&str> =
        channel_ids.iter().take(PROBE_BATCH_LIMIT).map(String::as_str).collect();

    let targets: Vec<LiveChannel> = groups
        .into_iter()
        .flat_map(|g| g.channels)
        .filter(|c| ids.contains(c.id.as_str()))
        .collect();

    if targets.is_empty() {
        return Ok(Vec::new());
    }

    let outcome = crate::live::probe_all(targets, state.http.clone()).await;
    state.logger.info(
        "live",
        &format!(
            "探测 {} 个频道，用时 {}ms",
            outcome.results.len(),
            outcome.elapsed_ms
        ),
    );
    Ok(outcome.results)
}

#[tauri::command]
pub async fn epg(state: State<'_, Arc<AppState>>, channel_id: String) -> Result<Vec<EpgProgram>> {
    Ok(state.epg.channel(&channel_id).await)
}

/// 当前节目 + 下一期。UI 用它显示「正在播 / 接下来」。
#[tauri::command]
pub async fn epg_now(
    state: State<'_, Arc<AppState>>,
    channel_id: String,
) -> Result<EpgNow> {
    let (cur, next) = state.epg.now_and_next(&channel_id).await;
    Ok(EpgNow { current: cur, next })
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EpgNow {
    pub current: Option<EpgProgram>,
    pub next: Option<EpgProgram>,
}

/// 加载一份 EPG（XMLTV）。
///
/// `spec` 支持 http(s) URL 与本地文件路径。多份 EPG 会累加而不互相覆盖——
/// 用户常同时加载「央视专用」与「地方台」两个源。
#[tauri::command]
pub async fn epg_load(
    state: State<'_, Arc<AppState>>,
    spec: String,
) -> Result<EpgLoadReport> {
    let started = crate::runtime::sidecar::now_ms();

    let bytes = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        fetch_bytes(&state.http, &spec),
    )
    .await
    .map_err(|_| Error::Timeout(30_000))??;

    let (text, was_gbk) = crate::config::decode_bytes(&bytes.0, None);
    let parsed = crate::live::epg::parse_xmltv(&text);

    if parsed.is_empty() {
        return Err(Error::Config(
            "该 EPG 中未找到任何节目（请确认是 XMLTV 格式，含 <programme> 节点）".into(),
        ));
    }

    let programs: usize = parsed.values().map(|v| v.len()).sum();
    let channels = state.epg.merge(parsed).await;

    state.logger.info(
        "epg",
        &format!("已加载 EPG：{channels} 个频道 / {programs} 条节目"),
    );

    Ok(EpgLoadReport {
        channels: channels as u32,
        programs: programs as u32,
        elapsed_ms: (crate::runtime::sidecar::now_ms() - started) as u64,
        gbk_converted: was_gbk,
    })
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EpgLoadReport {
    pub channels: u32,
    pub programs: u32,
    pub elapsed_ms: u64,
    /// 源是 GBK 编码、已自动转码
    pub gbk_converted: bool,
}

/// EPG 状态摘要（设置页展示）。
#[tauri::command]
pub async fn epg_status(state: State<'_, Arc<AppState>>) -> Result<serde_json::Value> {
    Ok(serde_json::json!({
        "channels": state.epg.channel_count().await,
        "loadedAtMs": state.epg.loaded_at().await,
        "empty": state.epg.is_empty().await,
    }))
}

/// 获取一个直播频道的可播放地址（组播自动走中继）。
#[tauri::command]
pub async fn live_resolve(
    state: State<'_, Arc<AppState>>,
    channel_id: String,
) -> Result<Vec<String>> {
    let groups = state.config.merged().await.live_groups;
    let ch = groups
        .into_iter()
        .flat_map(|g| g.channels)
        .find(|c| c.id == channel_id)
        .ok_or_else(|| Error::NotFound(format!("频道 {channel_id}")))?;

    let mut out = Vec::new();
    for url in &ch.urls {
        if crate::live::classify_url(url) == crate::live::UrlKind::Multicast {
            match state.relay.ensure(&ch.id, url).await {
                Ok(h) => out.push(h.url),
                Err(e) => {
                    state
                        .logger
                        .warn("live", &format!("频道 {} 组播中继失败：{e}", ch.name));
                }
            }
        } else {
            out.push(url.clone());
        }
    }

    if out.is_empty() {
        return Err(Error::NotFound(format!("频道 {} 没有可用线路", ch.name)));
    }
    Ok(out)
}

/// 设置组播接收网卡。
#[tauri::command]
pub async fn set_multicast_interface(
    state: State<'_, Arc<AppState>>,
    ip: Option<String>,
) -> Result<()> {
    let addr = match ip {
        Some(s) if !s.trim().is_empty() => Some(
            s.trim()
                .parse::<std::net::Ipv4Addr>()
                .map_err(|_| Error::BadParams(format!("网卡地址非法：{s}")))?,
        ),
        _ => None,
    };
    state.relay.set_interface(addr).await;
    Ok(())
}

// ───────────────────────── 直播源（独立 m3u / txt） ─────────────────────────

#[tauri::command]
pub async fn list_live_sources(state: State<'_, Arc<AppState>>) -> Result<Vec<LiveSource>> {
    Ok(state.config.list_live_sources().await)
}

/// 添加一个直播源并立刻拉取解析。
///
/// 与影视订阅的区别：这里**不要求**解析出站点，只要有频道就算成功。
/// 之前用户把 `.m3u` 当订阅加时，因为「0 个站点」被 A/B 回滚直接拒掉，
/// 于是「所有直播源都加不进来」。
#[tauri::command]
pub async fn add_live_source(
    state: State<'_, Arc<AppState>>,
    spec: String,
    name: Option<String>,
) -> Result<LiveSource> {
    let src = state
        .config
        .add_live_source(&spec, name.as_deref().unwrap_or(""))
        .await?;
    match refresh_one_live_source(&state, &src.id).await {
        Ok(_) => {}
        Err(e) => {
            // 拉取失败也要保留登记，让用户能在列表里看到并重试/删除，
            // 而不是「点了没反应」。
            state
                .config
                .record_live_source_error(&src.id, &e.to_string())
                .await
                .ok();
            return Err(e);
        }
    }
    Ok(state
        .config
        .list_live_sources()
        .await
        .into_iter()
        .find(|s| s.id == src.id)
        .unwrap_or(src))
}

#[tauri::command]
pub async fn refresh_live_source(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<LiveSourceReport> {
    refresh_one_live_source(&state, &id).await
}

/// 刷新全部启用的直播源。单个失败不影响其它。
#[tauri::command]
pub async fn refresh_all_live_sources(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<LiveSourceReport>> {
    let list = state.config.list_live_sources().await;
    let mut out = Vec::new();
    for s in list.into_iter().filter(|s| s.enabled) {
        match refresh_one_live_source(&state, &s.id).await {
            Ok(r) => out.push(r),
            Err(e) => {
                state
                    .config
                    .record_live_source_error(&s.id, &e.to_string())
                    .await
                    .ok();
                out.push(LiveSourceReport {
                    source_id: s.id.clone(),
                    channels: 0,
                    groups: 0,
                    warnings: vec![e.to_string()],
                });
            }
        }
    }
    Ok(out)
}

#[tauri::command]
pub async fn rename_live_source(
    state: State<'_, Arc<AppState>>,
    id: String,
    name: String,
) -> Result<LiveSource> {
    state.config.rename_live_source(&id, &name).await
}

#[tauri::command]
pub async fn toggle_live_source(
    state: State<'_, Arc<AppState>>,
    id: String,
    enabled: bool,
) -> Result<LiveSource> {
    state.config.set_live_source_enabled(&id, enabled).await
}

#[tauri::command]
pub async fn remove_live_source(state: State<'_, Arc<AppState>>, id: String) -> Result<()> {
    state.config.remove_live_source(&id).await
}

/// 拉取 + 解析 + 提交一份直播源。
async fn refresh_one_live_source(
    state: &State<'_, Arc<AppState>>,
    id: &str,
) -> Result<LiveSourceReport> {
    let src = state
        .config
        .list_live_sources()
        .await
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| Error::NotFound(format!("直播源 {id}")))?;

    let bytes = tokio::time::timeout(
        std::time::Duration::from_secs(SUB_FETCH_TIMEOUT_SECS),
        fetch_bytes(&state.http, &src.spec),
    )
    .await
    .map_err(|_| Error::Timeout(SUB_FETCH_TIMEOUT_SECS * 1000))??;

    let (text, was_gbk) = decode_bytes(&bytes.0, None);
    let mut warnings = Vec::new();
    if was_gbk {
        warnings.push("源为 GBK 编码，已自动转码".to_string());
    }

    // m3u 与 txt 必须分开：parse_txt 对 m3u 会解析出 0 个频道
    let is_m3u = text.contains("#EXTM3U") || text.contains("#EXTINF");
    let mut parsed = if is_m3u {
        playlist::parse_m3u(&text, &src.spec)
    } else {
        playlist::parse_txt(&text, &src.spec)
    };
    let live_format = if is_m3u { "m3u" } else { "txt" };
    warnings.append(&mut parsed.warnings);

    if parsed.channel_count() == 0 {
        let e = Error::Config(
            "该地址里没有解析到任何频道（需要 m3u/m3u8 或 `频道名,地址` 格式的 txt）".into(),
        );
        state
            .config
            .record_live_source_error(id, &e.to_string())
            .await
            .ok();
        return Err(e);
    }

    let report = state
        .config
        .commit_live_source(
            id,
            live_format,
            parsed.groups,
            LiveSourceReport {
                source_id: id.to_owned(),
                channels: 0,
                groups: 0,
                warnings,
            },
        )
        .await?;

    state.logger.info(
        "live",
        &format!(
            "直播源 {} 已更新：{} 个频道 / {} 个分组",
            if src.name.is_empty() { &src.spec } else { &src.name },
            report.channels,
            report.groups
        ),
    );
    Ok(report)
}

#[tauri::command]
pub async fn list_interfaces(_state: State<'_, Arc<AppState>>) -> Result<Vec<serde_json::Value>> {
    Ok(crate::live::relay::list_interfaces())
}

// ───────────────────────── 直播源探测（订阅自带 lives） ─────────────────────────

/// 探测某个订阅里自带的 `lives` 直播源，逐条报告可达性与频道数。
///
/// ## 为什么要单独做这个
///
/// 影视订阅的 `lives` 里死链极多（实测「快播」27 条全 404、「藤原」11 条挂 5 条）。
/// 平时刷新订阅只是并发拉一遍，失败的记条警告就过去了 ——
/// 用户看到的现象是「这个订阅明明有直播，为什么列表里没有」，
/// 却无从知道是哪条源坏了。
///
/// 探测把每条源的真实状态摊开：能不能拉、什么格式、多少个频道、多少分组、耗时。
///
/// ## 只读，不改任何配置
///
/// 探测结果**不写回快照**。用户看完成功的条目后，可以自己决定
/// 把整个订阅刷新一遍（会重新展开全部 lives），
/// 还是把某条源单独加进「直播源」（只留好用的那几条）。
#[tauri::command]
pub async fn probe_sub_lives(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<LiveProbeReport> {
    let started = crate::runtime::sidecar::now_ms();

    let sub = state
        .config
        .list()
        .await
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| Error::NotFound(format!("订阅 {id}")))?;

    // 重新拉一遍配置，取出其中的 lives。
    // 不读快照是因为快照里只存了解析后的 groups，没有原始 lives 列表。
    let bytes = tokio::time::timeout(
        std::time::Duration::from_secs(SUB_FETCH_TIMEOUT_SECS),
        fetch_bytes(&state.http, &sub.spec),
    )
    .await
    .map_err(|_| Error::Timeout(SUB_FETCH_TIMEOUT_SECS * 1000))??;

    let (parsed, _fmt, _warnings) =
        crate::config::parse_bytes(&bytes.0, &sub.spec, &sub.id, None)?;

    let pending = parsed.pending_live;
    if pending.is_empty() {
        return Ok(LiveProbeReport {
            sub_id: id,
            total: 0,
            alive: 0,
            items: Vec::new(),
            elapsed_ms: (crate::runtime::sidecar::now_ms() - started) as u64,
        });
    }

    // 并发探测：上限 6。单条超时 10s —— 探测是「看一眼」，不该拖太久。
    const PROBE_CONCURRENCY: usize = 6;
    const PROBE_ONE_TIMEOUT_SECS: u64 = 10;

    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(PROBE_CONCURRENCY));
    let mut futs = futures::stream::FuturesUnordered::new();

    for src in pending {
        let sem = sem.clone();
        let http = state.http.clone();
        futs.push(async move {
            let _permit = sem.acquire().await.ok();
            let t0 = crate::runtime::sidecar::now_ms();

            let mut req = http.get(&src.url);
            for (k, v) in &src.headers {
                req = req.header(k.as_str(), v.as_str());
            }

            let res = tokio::time::timeout(
                std::time::Duration::from_secs(PROBE_ONE_TIMEOUT_SECS),
                req.send(),
            )
            .await;

            let fail = |err: String| LiveProbeItem {
                name: src.name.clone(),
                url: src.url.clone(),
                status: "fail".into(),
                channels: 0,
                groups: 0,
                format: String::new(),
                elapsed_ms: (crate::runtime::sidecar::now_ms() - t0) as u64,
                error: Some(err),
            };

            let resp = match res {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => return fail(format!("{e}")),
                Err(_) => return fail(format!("连接超时（{PROBE_ONE_TIMEOUT_SECS}s）")),
            };

            if !resp.status().is_success() {
                return fail(format!("HTTP {}", resp.status()));
            }

            let body = match tokio::time::timeout(
                std::time::Duration::from_secs(PROBE_ONE_TIMEOUT_SECS),
                resp.bytes(),
            )
            .await
            {
                Ok(Ok(b)) => b,
                Ok(Err(e)) => return fail(format!("{e}")),
                Err(_) => return fail(format!("读取超时（{PROBE_ONE_TIMEOUT_SECS}s）")),
            };

            // 直播源动辄几 MB，超过 32MB 直接判异常（多半是错误页/无限流）
            if body.len() > 32 * 1024 * 1024 {
                return fail("内容超过 32MB，已放弃".into());
            }

            let (text, _gbk) = decode_bytes(&body, None);
            let is_m3u = text.contains("#EXTM3U") || text.contains("#EXTINF");
            let p = if is_m3u {
                playlist::parse_m3u(&text, &src.name)
            } else {
                playlist::parse_txt(&text, &src.name)
            };

            let channels: u32 = p.groups.iter().map(|g| g.channels.len() as u32).sum();
            if channels == 0 {
                return fail("拉到了内容，但解析不出任何频道".into());
            }

            LiveProbeItem {
                name: src.name.clone(),
                url: src.url.clone(),
                status: "ok".into(),
                channels,
                groups: p.groups.len() as u32,
                format: if is_m3u { "m3u".into() } else { "txt".into() },
                elapsed_ms: (crate::runtime::sidecar::now_ms() - t0) as u64,
                error: None,
            }
        });
    }

    use futures::stream::StreamExt;
    let mut items = Vec::new();
    while let Some(r) = futs.next().await {
        items.push(r);
    }

    // 活的排前面，同状态按频道数降序 —— 用户最关心「哪几条能用」
    items.sort_by(|a, b| {
        let ao = if a.status == "ok" { 0 } else { 1 };
        let bo = if b.status == "ok" { 0 } else { 1 };
        ao.cmp(&bo).then(b.channels.cmp(&a.channels))
    });

    let alive = items.iter().filter(|i| i.status == "ok").count() as u32;
    let total = items.len() as u32;

    state.logger.info(
        "live",
        &format!("探测订阅「{}」的直播源：{alive}/{total} 条可用", sub.name),
    );

    Ok(LiveProbeReport {
        sub_id: id,
        total,
        alive,
        items,
        elapsed_ms: (crate::runtime::sidecar::now_ms() - started) as u64,
    })
}

// ───────────────────────── 播放器 ─────────────────────────

/// 常驻推送 mpv 的播放进度到前端（`player://progress`，约 4 次/秒）。
///
/// 内置内核不需要（`<video>` 自带 timeupdate），但 mpv 是独立进程，
/// 它的 `time-pos`/`duration` 只有后端知道。没有这条推送，
/// mpv 下进度条不动、时长显示 00:00、拖动也和画面不同步。
fn spawn_player_progress(
    player: Arc<crate::player::MpvPlayer>,
    app: AppHandle,
) {
    // ## 单实例（2026-12-23）
    //
    // 之前每次 player_open 都 spawn 一条 250ms 的推送循环：换集/连播时
    // 几条循环并存，新旧快照交错发给前端（上一集的 eof/pos 残留），
    // 导致 mpv 内核连环自动跳集 + player_open 重叠「mpv 连接已断开」。
    // 这里保证全局只有一条进度推送循环：已在运行就直接返回。
    // 循环**常驻不退出**（空闲时只读状态、有变化才 emit），
    // 避免「旧循环刚因 !open 退出、新 open 的 spawn 被旧标志挡掉」的竞态
    // ——那会让新一集再也没有任何进度推送（时长/进度永远停住）。
    static PROGRESS_RUNNING: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering;
    if PROGRESS_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        // 上一轮广播出去的关键字段快照（签名）。
        // 只要其中任何一项变化就广播：
        //   · 播放中 position 每 250ms 都在变 → 照常约 4 次/秒；
        //   · 暂停静止时签名不变 → 不发 IPC，省流量；
        //   · 暂停中拖动进度条 → position 变了 → 立刻广播新位置，
        //     滑块不会弹回旧值（原来暂停 2 秒后推送就永久静默，拖动后
        //     前端永远收不到新位置 = 「进度条不随拖动同步」）；
        //   · 换集后 duration / file_loaded / paused 变化 → 立刻广播新时长。
        let mut last_sig: Option<(
            i64, i64, bool, bool, bool, i32, bool, i64, i64, usize,
        )> = None;
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let s = player.state().await;
            if !s.open {
                last_sig = None;
                continue;
            }
            let sig = (
                s.position_ms,
                s.duration_ms,
                s.paused,
                s.eof,
                s.file_loaded,
                s.volume,
                s.muted,
                s.video_width,
                s.video_height,
                s.title.len(),
            );
            if last_sig == Some(sig) {
                continue;
            }
            last_sig = Some(sig);
            let _ = app.emit("player://progress", &s);
        }
    });
}

#[tauri::command]
pub async fn player_open(
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
    req: PlayRequest,
) -> Result<PlayerState> {
    let mut headers = req.headers.clone();

    // 组播地址自动转本地中继
    if crate::live::classify_url(&req.url) == crate::live::UrlKind::Multicast {
        let key = format!("play:{}", req.title);
        let h = state.relay.ensure(&key, &req.url).await?;
        let st = state.player.open(&h.url, headers, true, &req.title).await?;
        spawn_player_progress(state.player.clone(), app.clone());
        return Ok(st);
    }

    if headers.is_empty() {
        // 兜底 UA，避免部分源站直接 403
        headers.insert(
            "User-Agent".into(),
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Muguang/1.0".into(),
        );
    }

    // 播放器缺失：先尝试自动安装，再播放。
    // 这正是「发布包不含 mpv」后必须走的一步——用户第一次点播放时才下载。
    if let Some(root) = state.exe_root() {
        let st = crate::assets::mpv_status(&root);
        if !st.mpv_ready {
            state
                .logger
                .warn("player", "播放器未安装，开始自动下载（约 33MB）");
            crate::assets::install_mpv(&root, state.logger.clone(), Some(app.clone())).await?;
            state.logger.info("player", "播放器安装完成，重新加载");
            state.player.reload_path(crate::player::mpv::locate_mpv(&root));
        }
    }

    let st = state
        .player
        .open(&req.url, headers, req.is_live, &req.title)
        .await?;

    // 起来进度推送（mpv 内核的进度条/时长全靠它）
    spawn_player_progress(state.player.clone(), app.clone());

    Ok(st)
}

/// 查询运行时资源状态（mpv 是否就绪）。
#[tauri::command]
pub async fn asset_status(state: State<'_, Arc<AppState>>) -> Result<crate::assets::AssetStatus> {
    let root = state
        .exe_root()
        .ok_or_else(|| Error::Internal("无法确定程序所在目录".into()))?;
    Ok(crate::assets::mpv_status(&root))
}

/// 手动触发播放器下载（设置页「安装播放器」按钮）。
#[tauri::command]
pub async fn asset_install_mpv(
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<crate::assets::AssetStatus> {
    let root = state
        .exe_root()
        .ok_or_else(|| Error::Internal("无法确定程序所在目录".into()))?;
    let st = crate::assets::install_mpv(&root, state.logger.clone(), Some(app)).await?;
    state.player.reload_path(crate::player::mpv::locate_mpv(&root));
    Ok(st)
}

/// 解析需要嗅探的播放地址（`PlayUrl.parse == 1`）。
///
/// 返回真实直链；解析不出来时返回 `UNSUPPORTED`，由 UI 提示「该线路需网页解析」。
#[tauri::command]
pub async fn resolve_play_url(
    state: State<'_, Arc<AppState>>,
    page_url: String,
    headers: std::collections::HashMap<String, String>,
) -> Result<ResolvedPlay> {
    let r = crate::player::resolve::resolve(&state.http, &page_url, &headers).await?;
    state.logger.info(
        "player",
        &format!("解析成功（{}）：{}", r.strategy, truncate(&r.url, 80)),
    );
    Ok(ResolvedPlay {
        url: r.url,
        strategy: r.strategy.to_string(),
        headers: r.headers,
    })
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedPlay {
    pub url: String,
    /// 用了哪一级策略（便于用户判断可靠性）
    pub strategy: String,
    pub headers: std::collections::HashMap<String, String>,
}

/// 强制取官方流（给前端在「解析接口全挂」时兜底用）。
///
/// ## 用途
///
/// 播放链路现在的顺序是 winbox 那套：
///
/// 1. 源 play() 给直链 → 直接用
/// 2. 解析接口（第三方，常能给完整片/4K）
/// 3. 嗅探
/// 4. **官方接口** ← 这里
///
/// 后端在 `play` 里**只在拿到完整正片时**才用官方结果覆盖原地址；
/// 只拿到试看片段时保留站内页，让前端去试解析站。
///
/// 但解析站全挂了怎么办？那时前端会走到这一步，明确地要一次官方流：
/// 能拿到完整正片最好，只有试看片段也比黑屏强 —— 界面上会标注
/// 「会员片试看片段」，用户知道发生了什么，而不是面对一块黑屏猜。
#[tauri::command]
pub async fn official_stream(
    state: State<'_, Arc<AppState>>,
    page_url: String,
) -> Result<serde_json::Value> {
    match crate::player::official::fetch(&state.http, &page_url).await {
        Ok(Some(s)) => {
            state.logger.info(
                "play",
                &format!(
                    "官方兜底取流成功（{}，{}）：{}",
                    s.how,
                    if s.preview { "试看" } else { "完整" },
                    truncate(&s.url, 70)
                ),
            );
            Ok(serde_json::json!({
                "url": s.url,
                "headers": s.headers,
                "preview": s.preview,
                "realSecs": s.real_secs,
                "how": s.how,
            }))
        }
        Ok(None) => Err(Error::NotFound(
            "该平台没有内置官方取流（仅哔哩支持）".into(),
        )),
        Err(e) => Err(e),
    }
}
/// 把「需要特殊请求头才能播」的地址登记到本地流代理，换回一个本地地址。
///
/// ## 为什么必须走后端
///
/// 内置内核是 WebView2 里的 `<video>`，而 **`<video src>` 无法设置请求头**：
/// Referer 由浏览器自动填、User-Agent 改不了、Cookie 没有通道。
///
/// 哔哩/芒果的 CDN 直链**全部校验 Referer**，源 `play()` 也贴心地一起
/// 返回了 `header: { Referer, User-Agent }` —— 但前端拿到手后**无处可放**，
/// 结果就是 CDN 403、画面全黑。
///
/// 所以把地址交给后端：后端起一个只绑 `127.0.0.1` 的代理，
/// 由它带着那些头去请求真实 CDN，再把数据流转回给 `<video>`。
///
/// `headers` 为空时直接返回原地址（不浪费一次转发：直播源、公开 m3u8
/// 这类本来就不需要头的流，走直连更快、也不占内存）。
#[tauri::command]
pub async fn proxy_route(
    state: State<'_, Arc<AppState>>,
    url: String,
    headers: Option<std::collections::HashMap<String, String>>,
) -> Result<String> {
    let u = url.trim();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return Err(Error::BadParams(format!(
            "流代理只接受 http/https 地址：{u}"
        )));
    }
    let hdrs = headers.unwrap_or_default();
    state.logger.info(
        "player",
        &format!("proxy_route 调用：{} 头 url={}", hdrs.len(), truncate(u, 60)),
    );
    // ## DASH 清单（`.mpd`）即使没头也必须代理
    //
    // MPD 用 SegmentBase + indexRange 单文件方案：
    //
    //   <SegmentBase indexRange="933-4380"><Initialization range="0-932"/></SegmentBase>
    //
    // 拖动进度 = 对同一个文件发一系列 **Range** 请求。实测：
    //
    //   | 请求                 | 结果            |
    //   |----------------------|-----------------|
    //   | 带 Referer 的 Range  | 206 + 正确字节   |
    //   | 不带 Referer 的 Range| **403**         |
    //
    // dash.js 直连时不会带 Referer，于是「能播、一拖就卡死」。
    // 走代理后：服务端补 Referer、Range 原样透传，且清单里的
    // <BaseURL> 会被改写成代理地址，保证每个分片请求同样带 Referer。
    let is_dash = u.to_ascii_lowercase().contains(".mpd");
    // 其它情况没有头就没有代理的意义：直连更快，也少一层转发
    if hdrs.is_empty() && !is_dash {
        return Ok(u.to_string());
    }
    let local = state.stream_proxy.route(u, &hdrs).await?;
    state.logger.info(
        "player",
        &format!(
            "流代理已登记（{} 个请求头）：{} → {}",
            hdrs.len(),
            truncate(u, 60),
            local
        ),
    );
    Ok(local)
}

/// 用订阅声明的**解析接口**把播放页地址转成真实流地址。
///
/// ## 为什么需要单独一个命令
///
/// 官源（腾讯/爱奇艺/优酷等「[官]」站点）给出的剧集地址是**网页**：
///
///   ```text
///   https://v.qq.com/x/cover/rjae621myqca41h/i0032qxbi2v.html
///   ```
///
/// 这不是可播流。TVBox 生态的通行做法是把它拼到**解析接口**后面：
///
///   ```text
///   https://jx.xmflv.com/?url=https://v.qq.com/x/cover/.../xxx.html
///   ```
///
/// 由解析服务返回真正的 m3u8/mp4。订阅配置里的 `parses[]` 就是这批接口
/// （官源订阅声明了 43 个）。
///
/// ## 三种解析接口类型（TVBox 约定）
///
/// | type | 形态 | 处理 |
/// |---|---|---|
/// | 0 | 拼 URL 跳转 | 拼好后**跟随重定向**，从最终地址/HTML 里取流 |
/// | 1 | JSON API | 请求后从 JSON 里找 `url` / `m3u8` 字段 |
/// | 2 | 同 0，但常返回 HTML 播放器页 | 同 0，再嗅探 |
///
/// 这里把三种都做掉：解析服务的行为不完全一致，硬套一种必然失败。
#[tauri::command]
pub async fn resolve_by_api(
    state: State<'_, Arc<AppState>>,
    page_url: String,
    api_url: String,
    api_type: u32,
    headers: Option<std::collections::HashMap<String, String>>,
) -> Result<ResolvedPlay> {
    let hdrs = headers.unwrap_or_default();

    // 拼地址：`?url=` / `&url=` / 已带参数等形态都要兼容
    //
    // ## `url=` 结尾是**前缀模板**，必须追加目标地址
    //
    // TVBox 订阅的 `parses[].url` 绝大多数写成前缀，例如：
    //   https://jx.yparse.com/index.php?url=
    //   https://api.52xiaobai.cn/api/parse.php?token=xxx&url=
    // 末尾那个 `=` 后面就是要拼进去的、URL 编码后的播放页地址。
    //
    // 所以只要看到 `url=` 或末尾 `=`，一律**追加**（原逻辑是对的）。
    // 曾经误以为是「双重拼接」而改成原样使用，结果所有解析请求都丢了
    // 目标地址，等于拿空参数去打接口 —— 全线解析失败，比原问题更糟。
    let target = if api_url.contains("url=") || api_url.ends_with('=') {
        format!("{api_url}{}", urlencode(&page_url))
    } else if api_url.contains('?') {
        format!("{api_url}&url={}", urlencode(&page_url))
    } else {
        format!("{api_url}?url={}", urlencode(&page_url))
    };

    state.logger.info(
        "player",
        &format!("解析接口请求（type={api_type}）：{}", truncate(&target, 100)),
    );

    // ── 请求解析接口 ──
    // 超时 8 秒：活着的解析接口通常 1~2 秒就返回，
    // 超过 8 秒的基本是死站。给太长只会让用户干等。
    let mut req = state.http.get(&target).timeout(std::time::Duration::from_secs(8));
    for (k, v) in &hdrs {
        req = req.header(k.as_str(), v.as_str());
    }
    // 部分解析站验 Referer，缺了直接 403
    req = req.header("Referer", "https://www.qq.com/");

    let resp = req
        .send()
        .await
        .map_err(|e| crate::error::Error::Net(format!("解析接口请求失败：{e}")))?;

    let final_url = resp.url().to_string();
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();

    // ── 从响应里找真实流地址 ──
    if let Some(url) = extract_stream_url(&body) {
        // ## 解析接口常一并给出请求头
        //
        // 腾讯 CDN 的 m3u8 校验 UA —— 用错 UA 会 403。
        // 解析站自己在 JSON 里带了 `User-Agent` 字段，必须一起透传，
        // 否则「解析成功但播不出画面」。
        let mut out_headers = std::collections::HashMap::new();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(body.trim()) {
            for k in ["User-Agent", "user-agent", "Referer", "referer", "Cookie", "cookie"] {
                if let Some(s) = v.get(k).and_then(|x| x.as_str()) {
                    if !s.trim().is_empty() {
                        // 统一成标准大小写，便于下游按名取
                        let key = if k.eq_ignore_ascii_case("user-agent") {
                            "User-Agent"
                        } else if k.eq_ignore_ascii_case("referer") {
                            "Referer"
                        } else {
                            "Cookie"
                        };
                        out_headers.insert(key.to_string(), s.trim().to_string());
                    }
                }
            }
            // ## 嵌套的 `header` / `headers` 对象也要读
            //
            // 解析站给的两种形态都常见：
            //
            // ```json
            // // 形态A（尘墨4K）：顶层扁平
            // { "url": "…mpd", "Referer": "https://www.bilibili.com/",
            //   "User-Agent": "…", "header": { "Referer": "…", "User-Agent": "…" } }
            //
            // // 形态B：只有嵌套
            // { "url": "…", "header": { "Referer": "…" } }
            // ```
            //
            // 早先只读顶层，形态B 的 Referer 全丢 —— 播到 CDN 直接 403，
            // 表现是「解析成功但黑屏」。嵌套里有值的键**覆盖**顶层
            // （解析站把它放在嵌套里通常意味着这是要求的值）。
            if let Some(obj) = v
                .get("header")
                .or_else(|| v.get("headers"))
                .or_else(|| v.get("Header"))
                .and_then(|x| x.as_object())
            {
                for (k, val) in obj {
                    let Some(s) = val.as_str() else { continue };
                    if s.trim().is_empty() {
                        continue;
                    }
                    let key = if k.eq_ignore_ascii_case("user-agent") {
                        "User-Agent"
                    } else if k.eq_ignore_ascii_case("referer") || k.eq_ignore_ascii_case("referrer") {
                        "Referer"
                    } else if k.eq_ignore_ascii_case("cookie") {
                        "Cookie"
                    } else {
                        continue; // 只关心这几个关键的，别把无关头也塞进去
                    };
                    out_headers.insert(key.to_string(), s.trim().to_string());
                }
            }
        }
        state.logger.info(
            "player",
            &format!(
                "解析成功（{}）：{}（附带 {} 个请求头）",
                extract_how(&body),
                truncate(&url, 80),
                out_headers.len()
            ),
        );
        return Ok(ResolvedPlay {
            url,
            strategy: format!("解析接口(type={api_type})"),
            headers: out_headers,
        });
    }

    // ── 没有直接的流地址：可能是重定向到了播放器页 ──
    //
    // 解析站的常见行为是 302 到一个带 `m3u8` 的地址，或返回一段
    // 引用播放器的 HTML。前者已经在 final_url 里体现。
    if is_stream_url(&final_url) {
        return Ok(ResolvedPlay {
            url: final_url.clone(),
            strategy: format!("解析接口重定向(type={api_type})"),
            headers: std::collections::HashMap::new(),
        });
    }

    // ## 不再在这里跑「嗅探」兜底
    //
    // 原来解析接口没给出流地址时，这里会再调一次 `resolve::resolve`
    // 去抓网页找 m3u8。后果很严重：
    //   · 每个失败的接口要多花 5~10 秒做一次注定失败的抓取
    //   · 前端是**逐个接口**试的，40 个接口 × 每轮多 8 秒 = 好几分钟
    //   · 用户看到的就是「点了播放，一直转圈，最后提示无法播放」
    //
    // 而且前端在一轮解析接口都试完之后，本来就有自己的嗅探兜底
    // （`resolvePlayUrl`），这里重复做一次没有任何收益。
    //
    // 所以：解析接口失败就**快速失败**，把超时控制交给调用方。
    state.logger.warn(
        "player",
        &format!(
            "解析接口未给出流地址（HTTP {status}，返回 {} 字节）：{}",
            body.len(),
            truncate(&target, 90)
        ),
    );
    Err(crate::error::Error::NotFound(format!(
        "该解析接口没有给出流地址（HTTP {status}）"
    )))
}

/// 判断一个地址是不是可播的流地址（按**路径**扩展名判断）。
///
/// ## 为什么不能整体 `contains(".m3u8")`
///
/// 踩过这个坑：解析接口自身的域名就带 `.m3u8`
/// （`https://jx.m3u8.tv/jiexi/?url=…`），整体 contains 判断会把它
/// 当成「已解析出的流地址」直接返回 —— 于是播放器拿到的还是
/// 解析页本身，表现就是「解析成功但永远播不出来」。
///
/// 正确做法：**剥掉 scheme+域名**，只在 path 上判断扩展名。
/// query 里也可能带 `.m3u8`（`?u=xxx.m3u8`），那种属于参数，
/// 同样不能当成 `s` 自身的扩展名。
fn is_stream_url(s: &str) -> bool {
    // 取 path：去掉 `scheme://host` 后到第一个 `?` / `#` 为止
    let after_scheme = s.split_once("://").map(|(_, rest)| rest).unwrap_or(s);
    let path = after_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(after_scheme);
    // path 的第一段是域名，最后一段才是文件名
    let Some(last) = path.rsplit('/').next() else {
        return false;
    };
    let low = last.to_ascii_lowercase();
    // `.mpd` 是 DASH 清单（4K 官源解析接口的标配输出），必须认。
    // 少了它，「尘墨4K」「牛马4K」这批唯一能出 4K 的结果会被整批丢弃。
    if ![".m3u8", ".mp4", ".flv", ".ts", ".mpd"]
        .iter()
        .any(|ext| low.ends_with(ext))
    {
        return false;
    }

    // ## 再排一次「这其实是解析页而不是流」
    //
    // 光看扩展名还不够。像
    //   `https://jx.m3u8.tv/jiexi/?url=…`（域名带 .m3u8）
    //   `https://abc.com/player.php?u=x.m3u8`
    // 这类地址的「最后一段」可能恰好以 .m3u8 结尾，但它们是**播放器页**。
    //
    // 判据：path 里出现 `jiexi` / `parse` / `.php` / `.html` 这类
    // 明显是服务端脚本的段落，就当成页面而不是流。
    let path_low = path.to_ascii_lowercase();
    let looks_like_page = ["jiexi", "parse", "index.php", ".html", ".htm", "player"]
        .iter()
        .any(|k| path_low.contains(k));
    !looks_like_page
}

/// 从解析接口的响应体里提取真实流地址。
///
/// 解析站返回的东西五花八门，这里按**出现频率从高到低**依次尝试：
///
/// 1. 纯文本就是一个地址（`https://…/index.m3u8`）
/// 2. JSON：`{"url":"…"}` / `{"data":{"url":"…"}}` / `{"m3u8":"…"}`
/// 3. HTML/JS 里的字符串字面量：`"url":"…m3u8"` / `var url = '…'`
///
/// 全都找不到就返回 None，由调用方决定兜底策略。
fn extract_stream_url(body: &str) -> Option<String> {
    let t = body.trim();
    // 1) 纯文本地址
    if (t.starts_with("http://") || t.starts_with("https://"))
        && !t.contains(char::is_whitespace)
        && is_stream_url(t)
    {
        return Some(t.to_string());
    }

    // 2) JSON 对象（含嵌套）
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(t) {
        if let Some(hit) = dig_stream(&v, 0) {
            return Some(hit);
        }
    }

    // 3) 文本里找带引号的流地址
    //
    // 只认引号包起来的，避免把 HTML 里的相对路径误判。
    for quote in ['"', '\''] {
        let mut rest = body;
        while let Some(i) = rest.find(quote) {
            let after = &rest[i + 1..];
            let Some(j) = after.find(quote) else { break };
            let cand = &after[..j];
            if (cand.starts_with("http://") || cand.starts_with("https://")) && is_stream_url(cand) {
                return Some(cand.replace("\\/", "/"));
            }
            rest = &after[j..];
        }
    }
    None
}

/// 在 JSON 里递归找流地址（键名不固定，所以白名单 + 全扫两轮）。
fn dig_stream(v: &serde_json::Value, depth: usize) -> Option<String> {
    if depth > 4 {
        return None;
    }
    if let Some(s) = v.as_str() {
        return if is_stream_url(s) {
            Some(s.replace("\\/", "/"))
        } else {
            None
        };
    }
    let obj = v.as_object()?;
    // 先试常见键名，命中率最高
    for k in ["url", "m3u8", "playUrl", "video", "src", "data"] {
        if let Some(x) = obj.get(k) {
            if let Some(hit) = dig_stream(x, depth + 1) {
                return Some(hit);
            }
        }
    }
    // 再全扫（解析站命名很随意）
    for (_, x) in obj {
        if let Some(hit) = dig_stream(x, depth + 1) {
            return Some(hit);
        }
    }
    None
}

/// 说明用了哪种提取方式（写日志用，便于判断解析站是否靠谱）。
fn extract_how(body: &str) -> &'static str {
    let t = body.trim();
    if t.starts_with('{') {
        "JSON"
    } else if t.starts_with("http") {
        "纯文本"
    } else {
        "HTML/JS"
    }
}

/// 最小 URL 编码：解析接口的 `?url=` 参数里是完整 URL，
/// 含有 `:/?&` 等字符，必须编码后拼接，否则接口会把参数截断。
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

// ───────────────────────── 观看历史与进度 ─────────────────────────

/// 最近观看列表（按时间倒序）。首页「继续观看」用它。
#[tauri::command]
pub async fn history_recent(
    state: State<'_, Arc<AppState>>,
    limit: usize,
) -> Result<Vec<crate::history::HistoryEntry>> {
    Ok(state.history.recent(limit.clamp(1, 100)).await)
}

/// 查询某个剧的观看进度（进详情页时调，用于高亮「接着看 第12集」）。
#[tauri::command]
pub async fn history_get(
    state: State<'_, Arc<AppState>>,
    site_key: String,
    vod_id: String,
) -> Result<Option<crate::history::HistoryEntry>> {
    Ok(state.history.get(&site_key, &vod_id).await)
}

/// 保存观看进度。播放器进度事件里周期性调用。
#[tauri::command]
pub async fn history_record(
    state: State<'_, Arc<AppState>>,
    entry: crate::history::HistoryEntry,
) -> Result<()> {
    state.history.record(entry).await;
    Ok(())
}

#[tauri::command]
pub async fn history_remove(
    state: State<'_, Arc<AppState>>,
    site_key: String,
    vod_id: String,
) -> Result<bool> {
    Ok(state.history.remove(&site_key, &vod_id).await)
}

#[tauri::command]
pub async fn history_clear(state: State<'_, Arc<AppState>>) -> Result<usize> {
    let n = state.history.clear().await;
    state.logger.info("history", &format!("已清空 {n} 条观看记录"));
    Ok(n)
}

// ───────────────────────── 多源聚合搜索 ─────────────────────────

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AggPage {
    pub groups: Vec<AggGroup>,
    pub failed: Vec<AggFailed>,
    pub total_items: usize,
    pub scanned_sources: usize,
    pub elapsed_ms: u64,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AggGroup {
    pub site_key: String,
    pub site_name: String,
    pub items: Vec<Item>,
    pub elapsed_ms: u64,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AggFailed {
    pub site_key: String,
    pub site_name: String,
    /// timeout | empty | error
    pub status: String,
    pub message: String,
}

/// 对所有可搜索源并发搜索。
///
/// 这是「输一个片名，谁有就出谁」的实现：全并发 + 单源硬超时。
/// 慢的源不阻塞其它源。
// ───────────────────────── 发现页 ─────────────────────────

/// 取一张远程图片，以 data URL 返回。
///
/// ## 为什么必须走后端
///
/// 三个原因叠在一起：
///
/// 1. **防盗链**：豆瓣图床要 `Referer`，而 `<img src>` 发不出自定义头
/// 2. **CORS**：图床不返回 CORS 头，WebView 的 `fetch()` 直接被拒
/// 3. **自签名证书**：TVBox 源站常用 `https://1.2.3.4:8443/...` 这类地址，
///    WebView2 会因证书不受信任而拒绝加载（实测某 py 源的 20 张海报
///    全因此显示空白，而 curl 取是 200 正常）
///
/// 所以统一在 Rust 侧取图、转 base64。返回的字符串直接喂 `<img src>`。
///
/// ## 安全
///
/// 只允许 http/https，且**拒绝内网地址**——这个命令若对任意主机开放，
/// 会变成 SSRF 跳板（可以探测用户内网的 http 服务）。
#[tauri::command]
pub async fn fetch_image(
    state: State<'_, Arc<AppState>>,
    url: String,
    referer: Option<String>,
) -> Result<String> {
    // ## 剥掉 URL 尾部内嵌的请求头（豆瓣源的特征）
    //
    // 很多 TVBox 源的 `vod_pic` 长这样：
    //   https://img3.doubanio.com/view/photo/s_ratio_poster/public/p123.jpg
    //     @Referer=https://api.douban.com/@User-Agent=Mozilla/5.0 (Windows ...)
    // 源作者用 `@` 把请求头编进 URL，指望宿主自己拆开 —— 但直接拿去
    // 发请求会变成**非法 URL**（后半段有空格等控制字符），
    // reqwest 直接报错，于是海报全部空白。
    //
    // 实测对比：
    //   带后缀 → 失败（URL 含控制字符）
    //   剥掉后 → HTTP 200、约 5KB 正常 JPEG
    //
    // 所以这里先按 `@` 切出干净 URL，并把内嵌的 Referer 解析出来备用。
    // 来源脚本把图片交给「本机 9978 代理」时，解包出真实图片地址再走本机
    // 的代理解析 / 证书放宽逻辑；只接受 do=py|js 的脚本封面代理。
    let mut url = crate::proxy_url::unwrap_source_local_proxy(&url).unwrap_or(url);
    let mut embedded_referer: Option<String> = None;
    if let Some(at) = url.find('@') {
        let tail = url[at + 1..].to_string();
        // 从尾部提取 Referer= 直到下一个 @ 或结束
        for seg in tail.split('@') {
            let seg = seg.trim();
            if let Some(v) = seg.strip_prefix("Referer=").or_else(|| seg.strip_prefix("referer=")) {
                if !v.trim().is_empty() {
                    embedded_referer = Some(v.trim().to_string());
                }
            }
        }
        url.truncate(at);
    }

    // 基本形态校验
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(Error::BadParams("只接受 http/https 图片地址".into()));
    }

    let authority = url
        .split("://")
        .nth(1)
        .and_then(|s| s.split('/').next())
        .unwrap_or("")
        .to_string();
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_string();
    let port = authority
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok());

    // 拒绝内网/回环地址（SSRF 防护）
    let is_private = host == "localhost"
        || host.starts_with("127.")
        || host.starts_with("10.")
        || host.starts_with("192.168.")
        || host.starts_with("169.254.")
        || (host.starts_with("172.")
            && host
                .split('.')
                .nth(1)
                .and_then(|x| x.parse::<u8>().ok())
                .map(|x| (16..32).contains(&x))
                .unwrap_or(false));
    // 猫爪插件自己的封面代理监听在 127.0.0.1:<插件实际端口>。只放行
    // 「当前确实由 CatpawManager 管理的端口」，其它回环/内网地址仍一律拒绝，
    // 既让猫爪封面能加载，也不把 fetch_image 变成任意 SSRF 跳板。
    let catpaw_local_proxy = matches!(host.as_str(), "127.0.0.1" | "localhost")
        && port
            .map(|p| crate::runtime::catpaw::manager().owns_port(p))
            .unwrap_or(false);
    if is_private && !catpaw_local_proxy {
        return Err(Error::BadParams(format!("不允许的图片域名：{host}")));
    }

    // ## Referer 要按图床域名推断，不能一律用豆瓣
    //
    // 踩过的坑：这里原来无条件缺省成 `https://api.douban.com/`。
    // 豆瓣图床确实认这个，但**其它图床多数做防盗链**，拿一个不相干的
    // 站点当 Referer 反而会被直接拒绝 —— 实测爱奇艺图床：
    //
    //   Referer: https://api.douban.com/   → 403 Forbidden
    //   Referer: https://www.iqiyi.com     → 200，15KB 正常 JPEG
    //
    // 用户看到的就是「爱奇艺没有海报」：搜索列表、详情页全是渐变占位图，
    // 而实际上源返回的 poster URL 完全有效。
    //
    // 所以按 host 推断同站 Referer；实在认不出来的（多为自建图床、
    // 不校验来源）干脆**不发 Referer**，这样绝大多数站都能过。
    let auto_referer = if host.contains("doubanio.com") || host.contains("douban.com") {
        Some("https://api.douban.com/".to_string())
    } else if host.contains("iqiyipic.com") || host.contains("iqiyi.com") {
        Some("https://www.iqiyi.com/".to_string())
    } else if host.contains("mgtv.com") || host.contains("hitv.com") {
        Some("https://www.mgtv.com/".to_string())
    } else if host.contains("youku.com") || host.contains("ykimg.com") {
        Some("https://www.youku.com/".to_string())
    } else if host.contains("qq.com") || host.contains("qpic.cn") || host.contains("gtimg.cn") {
        Some("https://v.qq.com/".to_string())
    } else if host.contains("hdslb.com") || host.contains("bilibili.com") {
        Some("https://www.bilibili.com/".to_string())
    } else {
        None
    };

    let mut req = state
        .http
        .get(&url)
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
        )
        .timeout(std::time::Duration::from_secs(12));

    // 优先级：调用方显式给的 > URL 尾部内嵌的 > 按域名推断的
    let chosen_referer = referer.or(embedded_referer).or(auto_referer);
    if let Some(rf) = chosen_referer {
        req = req.header("Referer", rf);
    }

    let r = req.send().await?;

    if !r.status().is_success() {
        return Err(Error::Internal(format!("图片返回 {}", r.status())));
    }
    let mime = r
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("image/jpeg")
        .to_string();
    let bytes = r.bytes().await?;
    // 海报通常 30~200KB，给 8MB 上限足够，同时挡住异常大响应
    if bytes.len() > 8 * 1024 * 1024 {
        return Err(Error::Internal("图片超过 8MB，已放弃".into()));
    }
    Ok(format!("data:{mime};base64,{}", base64_encode(&bytes)))
}

/// 标准 base64 编码（带 `=` 填充）。
///
/// 只为图片内联写这一份：引入 base64 crate 换一个函数不值得。
fn base64_encode(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// 当前天气（标题栏展示用）。
///
/// 取不到就返回 `null` 而不是报错：天气只是点缀，
/// 弹个错误框反而打扰用户。前端拿到 null 就不显示这一块。
#[tauri::command]
pub async fn weather_now(
    state: State<'_, Arc<AppState>>,
) -> Result<Option<crate::weather::Weather>> {
    // 用户在设置页手动指定过城市时，**跳过自动定位**：
    // 开代理后系统定位与 IP 定位会同时指到代理出口（实测双双落到
    // 德国 Falkenstein），再去猜一次只会把正确值覆盖成错值。
    let manual = state.config.prefs().await.weather_city;
    Ok(state.weather.get(&state.http, manual.as_ref()).await)
}

/// 设置天气城市（空串表示恢复 IP 自动定位）。
///
/// IP 定位在代理/VPN/运营商出口场景下经常指到错误城市，
/// 所以必须让用户能手动纠正。
/// 导入本地媒体：接收文件路径列表，返回媒体条目。
///
/// 路径由前端文件选择对话框给出（见 `pick_local_files`）。
/// 非媒体扩展名会被静默跳过，不会污染播放列表。
#[tauri::command]
pub async fn local_media_import(
    state: State<'_, Arc<AppState>>,
    paths: Vec<String>,
) -> Result<Vec<crate::localmedia::LocalMedia>> {
    let input = paths.len();
    let list = crate::localmedia::build_media_list(paths);
    state.logger.info(
        "local",
        &format!("导入本地媒体：提供 {input} 个路径，识别到 {} 个媒体文件", list.len()),
    );
    Ok(list)
}

/// 扫描一个目录里的媒体文件（不递归）。
#[tauri::command]
pub async fn local_media_scan(dir: String) -> Result<Vec<crate::localmedia::LocalMedia>> {
    Ok(crate::localmedia::scan_dir(&dir))
}

// ───────────────────────── 本地视频播放列表（持久化） ─────────────────────────
//
// 以前本地视频列表只在前端组件 state 里：进入播放页 / 返回 / 重新进入页面后
// 组件卸载，列表清空，用户每次都要重新选文件。现在把导入过的路径保存到
// data/config/local_playlist.json，进入页面时自动恢复。

/// 读取已保存的本地视频播放列表（按磁盘现状重建条目，已删除的文件自动跳过）。
#[tauri::command]
pub async fn local_playlist_list(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<crate::localmedia::LocalMedia>> {
    let p = crate::localmedia::playlist_path(state.config.root());
    let paths = crate::localmedia::load_playlist(&p);
    Ok(crate::localmedia::resolve_saved(&paths))
}

/// 把新导入的本地视频路径追加进播放列表并落盘，返回更新后的完整列表。
#[tauri::command]
pub async fn local_playlist_add(
    state: State<'_, Arc<AppState>>,
    paths: Vec<String>,
) -> Result<Vec<crate::localmedia::LocalMedia>> {
    let p = crate::localmedia::playlist_path(state.config.root());
    let mut saved = crate::localmedia::load_playlist(&p);
    let before = saved.len();
    for x in paths {
        let x = x.trim().to_string();
        if !x.is_empty() && !saved.iter().any(|y| y == &x) {
            // 只接受真实存在的媒体文件，避免把无效路径写进列表
            if std::path::Path::new(&x).is_file() {
                saved.push(x);
            }
        }
    }
    crate::localmedia::save_playlist(&p, &saved)
        .map_err(|e| Error::Internal(format!("保存本地视频播放列表失败：{e}")))?;
    if saved.len() != before {
        state.logger.info(
            "local",
            &format!("本地视频播放列表：新增 {} 个，共 {} 个", saved.len() - before, saved.len()),
        );
    }
    Ok(crate::localmedia::resolve_saved(&saved))
}

/// 从已保存的本地视频播放列表中移除一个文件（不删磁盘文件）。
#[tauri::command]
pub async fn local_playlist_remove(
    state: State<'_, Arc<AppState>>,
    path: String,
) -> Result<Vec<crate::localmedia::LocalMedia>> {
    let p = crate::localmedia::playlist_path(state.config.root());
    let mut saved = crate::localmedia::load_playlist(&p);
    saved.retain(|x| x != &path);
    crate::localmedia::save_playlist(&p, &saved)
        .map_err(|e| Error::Internal(format!("保存本地视频播放列表失败：{e}")))?;
    Ok(crate::localmedia::resolve_saved(&saved))
}

/// 清空本地视频播放列表（只清记录，不删除磁盘上的视频文件）。
#[tauri::command]
pub async fn local_playlist_clear(state: State<'_, Arc<AppState>>) -> Result<()> {
    let p = crate::localmedia::playlist_path(state.config.root());
    crate::localmedia::save_playlist(&p, &[])
        .map_err(|e| Error::Internal(format!("清空本地视频播放列表失败：{e}")))?;
    state.logger.info("local", "已清空本地视频播放列表");
    Ok(())
}

/// 弹系统文件对话框选择媒体文件，直接返回解析好的条目。
///
/// 用 Windows 原生 `GetOpenFileNameW` 而不是引入 tauri-plugin-dialog：
/// 只为选文件加一个插件（连带的一堆依赖）不值得。
/// 而这里的需求非常小 —— 多选、按扩展名过滤、返回路径。
#[tauri::command]
pub async fn pick_local_files() -> Result<Vec<crate::localmedia::LocalMedia>> {
    #[cfg(target_os = "windows")]
    {
        let paths = windows_pick_files()?;
        Ok(crate::localmedia::build_media_list(paths))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(Error::Unsupported("当前平台暂不支持文件选择".into()))
    }
}

/// 弹系统文件对话框选择**直播源文件**（m3u / m3u8 / txt），返回选中的本地路径。
///
/// 与 `pick_local_files` 的区别：
/// - 只做单选（一次加一份源，多选反而搞不清该用哪个名字）；
/// - 过滤器只突出直播源格式，但也允许「所有文件」—— 有些源扩展名很奇怪；
/// - 返回**原始路径**而不是解析后的媒体条目，调用方直接作为直播源的 spec 提交，
///   后端 `fetch_bytes` 天生支持本地路径（见其 `!starts_with("http")` 分支）。
#[tauri::command]
pub async fn pick_live_file() -> Result<String> {
    #[cfg(target_os = "windows")]
    {
        windows_pick_live_file()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(Error::Unsupported("当前平台暂不支持文件选择".into()))
    }
}

/// 用 Win32 `GetOpenFileNameW` 单选直播源文件，返回完整路径（取消返回空串）。
#[cfg(target_os = "windows")]
fn windows_pick_live_file() -> Result<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    #[repr(C)]
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: isize,
        h_instance: isize,
        lpstr_filter: *const u16,
        lpstr_custom_filter: *const u16,
        n_max_cust_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *const u16,
        n_max_file_title: u32,
        lpstr_initial_dir: *const u16,
        lpstr_title: *const u16,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: *const u16,
        lpstr_cust_data: *const u16,
        lpfn_hook: isize,
        lp_template_name: *const u16,
        pv_reserved: *mut u8,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
    }

    let to_wide = |s: &str| -> Vec<u16> { OsString::from(s).encode_wide().chain(Some(0)).collect() };

    // 第一项直播源常用扩展名，第二项兜底所有文件
    let filter: Vec<u16> = to_wide(
        "直播源文件\0*.m3u;*.m3u8;*.txt\0M3U 播放列表\0*.m3u;*.m3u8\0纯文本频道列表\0*.txt\0所有文件\0*.*\0",
    );

    let mut buf = vec![0u16; 4096];
    // 标题必须先绑定到局部变量，保证在调用期间存活
    let title_wide = to_wide("选择直播源文件");
    let mut ofn = OpenFileNameW {
        l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        hwnd_owner: 0,
        h_instance: 0,
        lpstr_filter: filter.as_ptr(),
        lpstr_custom_filter: std::ptr::null(),
        n_max_cust_filter: 0,
        n_filter_index: 1,
        lpstr_file: buf.as_mut_ptr(),
        n_max_file: buf.len() as u32,
        lpstr_file_title: std::ptr::null(),
        n_max_file_title: 0,
        lpstr_initial_dir: std::ptr::null(),
        lpstr_title: title_wide.as_ptr(),
        // OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_EXPLORER（单选，不带 ALLOWMULTISELECT）
        flags: 0x0000_1000 | 0x0000_0800 | 0x0008_0000,
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: std::ptr::null(),
        lpstr_cust_data: std::ptr::null(),
        lpfn_hook: 0,
        lp_template_name: std::ptr::null(),
        pv_reserved: std::ptr::null_mut(),
        dw_reserved: 0,
        flags_ex: 0,
    };

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return Ok(String::new()); // 用户取消
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
    if len == 0 {
        return Ok(String::new());
    }
    Ok(OsString::from_wide(&buf[..len])
        .to_string_lossy()
        .to_string())
}

/// 弹系统对话框选择**目录**，扫描其中的媒体文件。
#[tauri::command]
pub async fn pick_local_dir() -> Result<Vec<crate::localmedia::LocalMedia>> {
    #[cfg(target_os = "windows")]
    {
        let dir = windows_pick_dir()?;
        Ok(crate::localmedia::scan_dir(&dir))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(Error::Unsupported("当前平台暂不支持目录选择".into()))
    }
}

// ───────────────────── 本地 py / js 脚本源（用户导入的爬虫脚本） ─────────────────────

/// 弹系统文件对话框多选本地 py / js 脚本文件（`.py` / `.js` / `.mjs`），返回路径列表。
#[tauri::command]
pub async fn pick_local_source_files() -> Result<Vec<String>> {
    #[cfg(target_os = "windows")]
    {
        windows_pick_source_files()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(Error::Unsupported("当前平台暂不支持文件选择".into()))
    }
}

/// 弹系统目录选择框，返回选中的目录（取消返回空串）。
#[tauri::command]
pub async fn pick_local_source_dir() -> Result<String> {
    #[cfg(target_os = "windows")]
    {
        windows_pick_dir()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(Error::Unsupported("当前平台暂不支持目录选择".into()))
    }
}

/// 本地源导入结果（前端提示用）。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSourceImport {
    pub added: u32,
    pub skipped: u32,
    pub warnings: Vec<String>,
}

/// 导入本地 py / js 脚本：传文件路径或文件夹路径都行。
/// - 文件：扩展名必须是 `.py` / `.js` / `.mjs`
/// - 文件夹：递归扫描其中所有 `.py` / `.js` / `.mjs`（跳过 __pycache__、node_modules 等目录）
///
/// 每个脚本都会成为一个独立点播站点（来源标记 `__local__`），并立即注册进运行池。
#[tauri::command]
pub async fn import_local_sources(
    state: State<'_, Arc<AppState>>,
    paths: Vec<String>,
) -> Result<LocalSourceImport> {
    fn is_script(p: &std::path::Path) -> bool {
        p.extension()
            .and_then(|s| s.to_str())
            .map(|s| matches!(s.to_ascii_lowercase().as_str(), "py" | "js" | "mjs"))
            .unwrap_or(false)
    }
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>, depth: u32) {
        if depth > 6 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_lowercase();
            if p.is_dir() {
                // 明显不是源脚本容器的目录跳过
                if matches!(name.as_str(), "__pycache__" | ".git" | "node_modules" | ".venv" | "venv") {
                    continue;
                }
                walk(&p, out, depth + 1);
            } else if p.is_file() && is_script(&p) {
                out.push(p);
            }
        }
    }

    let mut files: Vec<std::path::PathBuf> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    for raw in &paths {
        let p = std::path::PathBuf::from(raw.trim());
        if raw.trim().is_empty() {
            continue;
        }
        if p.is_dir() {
            let before = files.len();
            walk(&p, &mut files, 0);
            if files.len() == before {
                warnings.push(format!("文件夹里没有找到 .py / .js 脚本：{}", p.display()));
            }
        } else if p.is_file() {
            if is_script(&p) {
                files.push(p);
            } else {
                warnings.push(format!(
                    "跳过不支持的文件：{}（只支持 .py / .js）",
                    p.file_name().and_then(|s| s.to_str()).unwrap_or(raw)
                ));
            }
        } else {
            warnings.push(format!("路径不存在：{}", p.display()));
        }
    }

    let mut added = 0u32;
    let mut skipped = 0u32;
    // 导入前已知的路径（用于区分新增 vs 重复）
    let before_paths: std::collections::HashSet<String> = state
        .config
        .list_local_sources()
        .await
        .into_iter()
        .map(|s| s.path.to_ascii_lowercase())
        .collect();
    for f in &files {
        let s = f.to_string_lossy().to_string();
        match state.config.add_local_source_file(&s).await {
            Ok(src) => {
                if before_paths.contains(&src.path.to_ascii_lowercase()) {
                    skipped += 1;
                } else {
                    added += 1;
                }
            }
            Err(e) => warnings.push(format!("{}：{e}", f.display())),
        }
    }

    // 把本地源注册进运行池（与合并站点保持一致）
    let merged = state.config.merged().await;
    for s in merged
        .sites
        .iter()
        .filter(|s| s.origin == crate::config::store::LOCAL_SOURCE_ORIGIN)
    {
        state.pool.register(s.clone()).await;
    }
    if added > 0 || skipped > 0 {
        let _ = state.logger.info(
            "config",
            &format!("本地脚本源导入：新增 {added} 个，已存在 {skipped} 个，扫描 {count} 个文件", count = files.len()),
        );
    }
    Ok(LocalSourceImport { added, skipped, warnings })
}

/// 列出已导入的本地 py / js 脚本源。
#[tauri::command]
pub async fn list_local_sources(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<crate::config::store::LocalSource>> {
    Ok(state.config.list_local_sources().await)
}

/// 删除一个本地脚本源（只移除登记，不动磁盘上的脚本文件）。
#[tauri::command]
pub async fn remove_local_source(
    state: State<'_, Arc<AppState>>,
    key: String,
) -> Result<()> {
    state.config.remove_local_source(&key).await?;
    // 清理已不在本地源列表里的旧池条目（保留订阅站点与内置源）
    let locals: std::collections::HashSet<String> = state
        .config
        .list_local_sources()
        .await
        .into_iter()
        .map(|s| s.key)
        .collect();
    let merged = state.config.merged().await;
    let active = state.config.active_id().await;
    let keep_keys: Vec<String> = merged
        .sites
        .iter()
        .filter(|s| {
            s.origin == active
                || s.origin == crate::config::store::LOCAL_SOURCE_ORIGIN
                    && locals.iter().any(|k| k == &s.key || s.key.starts_with(&format!("{k}_")))
        })
        .map(|s| s.key.clone())
        .collect();
    let _ = state.pool.kill_runtimes_except(&keep_keys).await;
    Ok(())
}

/// 用 Win32 `GetOpenFileNameW` 多选 py/js 脚本文件，返回完整路径列表（取消返回空）。
#[cfg(target_os = "windows")]
fn windows_pick_source_files() -> Result<Vec<String>> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    #[repr(C)]
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: isize,
        h_instance: isize,
        lpstr_filter: *const u16,
        lpstr_custom_filter: *const u16,
        n_max_cust_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *const u16,
        n_max_file_title: u32,
        lpstr_initial_dir: *const u16,
        lpstr_title: *const u16,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: *const u16,
        lpstr_cust_data: *const u16,
        lpfn_hook: isize,
        lp_template_name: *const u16,
        pv_reserved: *mut u8,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
    }

    let to_wide = |s: &str| -> Vec<u16> { OsString::from(s).encode_wide().chain(Some(0)).collect() };

    let filter: Vec<u16> = to_wide(
        "脚本源文件\0*.py;*.js;*.mjs\0Python 脚本 (*.py)\0*.py\0JavaScript 脚本 (*.js;*.mjs)\0*.js;*.mjs\0所有文件\0*.*\0",
    );
    let mut buf = vec![0u16; 65536];
    let title_wide = to_wide("选择本地脚本源（可多选）");
    let mut ofn = OpenFileNameW {
        l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        hwnd_owner: 0,
        h_instance: 0,
        lpstr_filter: filter.as_ptr(),
        lpstr_custom_filter: std::ptr::null(),
        n_max_cust_filter: 0,
        n_filter_index: 1,
        lpstr_file: buf.as_mut_ptr(),
        n_max_file: buf.len() as u32,
        lpstr_file_title: std::ptr::null(),
        n_max_file_title: 0,
        lpstr_initial_dir: std::ptr::null(),
        lpstr_title: title_wide.as_ptr(),
        // OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_ALLOWMULTISELECT | OFN_EXPLORER
        flags: 0x0000_1000 | 0x0000_0800 | 0x0000_0200 | 0x0008_0000,
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: std::ptr::null(),
        lpstr_cust_data: std::ptr::null(),
        lpfn_hook: 0,
        lp_template_name: std::ptr::null(),
        pv_reserved: std::ptr::null_mut(),
        dw_reserved: 0,
        flags_ex: 0,
    };
    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return Ok(Vec::new());
    }
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0usize;
    for i in 0..buf.len() {
        if buf[i] == 0 {
            if i == start {
                break;
            }
            let seg = OsString::from_wide(&buf[start..i]);
            parts.push(seg.to_string_lossy().to_string());
            start = i + 1;
        }
    }
    if parts.is_empty() {
        return Ok(Vec::new());
    }
    if parts.len() == 1 {
        return Ok(parts);
    }
    let dir = parts[0].clone();
    Ok(parts[1..].iter().map(|f| format!("{dir}\\{f}")).collect())
}

/// 用 Win32 `GetOpenFileNameW` 多选文件。
#[cfg(target_os = "windows")]
fn windows_pick_files() -> Result<Vec<String>> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    #[repr(C)]
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: isize,
        h_instance: isize,
        lpstr_filter: *const u16,
        lpstr_custom_filter: *const u16,
        n_max_cust_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *const u16,
        n_max_file_title: u32,
        lpstr_initial_dir: *const u16,
        lpstr_title: *const u16,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: *const u16,
        lpstr_cust_data: *const u16,
        lpfn_hook: isize,
        lp_template_name: *const u16,
        pv_reserved: *mut u8,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
    }

    let to_wide = |s: &str| -> Vec<u16> { OsString::from(s).encode_wide().chain(Some(0)).collect() };

    // 过滤器格式：成对出现，最后双 null 结束
    let filter: Vec<u16> = to_wide(
        "媒体文件\0*.mp4;*.mkv;*.avi;*.rmvb;*.rm;*.flv;*.f4v;*.wmv;*.asf;*.mov;*.m4v;*.webm;*.ts;*.m2ts;*.mpg;*.mpeg;*.3gp;*.vob;*.iso;*.mp3;*.flac;*.aac;*.m4a;*.wav;*.ogg;*.opus;*.wma;*.ape;*.m3u;*.m3u8\0所有文件\0*.*\0",
    );

    // 文件名缓冲：多选时返回「目录\0文件1\0文件2\0\0」
    let mut buf = vec![0u16; 65536];
    let mut ofn = OpenFileNameW {
        l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        hwnd_owner: 0,
        h_instance: 0,
        lpstr_filter: filter.as_ptr(),
        lpstr_custom_filter: std::ptr::null(),
        n_max_cust_filter: 0,
        n_filter_index: 1,
        lpstr_file: buf.as_mut_ptr(),
        n_max_file: buf.len() as u32,
        lpstr_file_title: std::ptr::null(),
        n_max_file_title: 0,
        lpstr_initial_dir: std::ptr::null(),
        lpstr_title: std::ptr::null(),
        // OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_ALLOWMULTISELECT | OFN_EXPLORER
        flags: 0x0000_1000 | 0x0000_0800 | 0x0000_0200 | 0x0008_0000,
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: std::ptr::null(),
        lpstr_cust_data: std::ptr::null(),
        lpfn_hook: 0,
        lp_template_name: std::ptr::null(),
        pv_reserved: std::ptr::null_mut(),
        dw_reserved: 0,
        flags_ex: 0,
    };

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        // 用户取消（或对话框被关闭）—— 不是错误，返回空列表
        return Ok(Vec::new());
    }

    // 解析多选结果
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0usize;
    for i in 0..buf.len() {
        if buf[i] == 0 {
            if i == start {
                break; // 遇 null 结束
            }
            let seg = OsString::from_wide(&buf[start..i]);
            parts.push(seg.to_string_lossy().to_string());
            start = i + 1;
        }
    }

    if parts.is_empty() {
        return Ok(Vec::new());
    }
    // 只有一个 = 单选，直接返回完整路径
    if parts.len() == 1 {
        return Ok(parts);
    }
    // 多选：第一段是目录，后面是文件名
    let dir = parts[0].clone();
    Ok(parts[1..]
        .iter()
        .map(|f| format!("{dir}\\{f}"))
        .collect())
}

/// 用 Win32 `SHBrowseForFolderW` 选目录。
#[cfg(target_os = "windows")]
fn windows_pick_dir() -> Result<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    #[repr(C)]
    struct BrowseInfoW {
        hwnd_owner: isize,
        pidl_root: *const u8,
        psz_display_name: *mut u16,
        lpsz_title: *const u16,
        ul_flags: u32,
        lpfn: isize,
        l_param: isize,
        i_image: i32,
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHBrowseForFolderW(bi: *mut BrowseInfoW) -> *mut u8;
        fn SHGetPathFromIDListW(pidl: *const u8, psz_path: *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    extern "system" {
        fn CoTaskMemFree(p: *mut u8);
    }

    let mut display = vec![0u16; 1024];
    let mut bi = BrowseInfoW {
        hwnd_owner: 0,
        pidl_root: std::ptr::null(),
        psz_display_name: display.as_mut_ptr(),
        lpsz_title: std::ptr::null(),
        // BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE
        ul_flags: 0x0001 | 0x0040,
        lpfn: 0,
        l_param: 0,
        i_image: 0,
    };

    unsafe {
        let pidl = SHBrowseForFolderW(&mut bi);
        if pidl.is_null() {
            return Ok(String::new()); // 用户取消
        }
        let mut path = vec![0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, path.as_mut_ptr());
        CoTaskMemFree(pidl);
        if ok == 0 {
            return Ok(String::new());
        }
        let len = path.iter().position(|&c| c == 0).unwrap_or(0);
        Ok(OsString::from_wide(&path[..len])
            .to_string_lossy()
            .to_string())
    }
}

/// 重新定位并刷新天气（设置页「重新定位」按钮）。
///
/// ## 为什么是「重新定位」而不是「设置城市」
///
/// 原来这里是 `weather_set_city(city)`，要求用户手打城市名。
/// 但用户真正想要的是「自动搞清楚我在哪」—— 手打城市既麻烦，
/// 又只能精确到市，解决不了「我在芜湖却显示广州」的困扰。
///
/// 现在主路径是 **Windows 系统定位**（街区级），这个命令负责
/// 清掉缓存强制重新定位一次。
#[tauri::command]
pub async fn weather_relocate(
    state: State<'_, Arc<AppState>>,
) -> Result<Option<crate::weather::Weather>> {
    state.weather.relocate();
    state.logger.info("weather", "手动触发重新定位");
    let manual = state.config.prefs().await.weather_city;
    Ok(state.weather.get(&state.http, manual.as_ref()).await)
}

/// 搜索城市（设置页「手动指定城市」用）。
///
/// 返回带省份/国家的候选列表，让用户挑选同名城市。
/// 网络不通时返回空数组而不是报错 —— 用户可以继续用自动定位。
#[tauri::command]
pub async fn weather_search_city(
    state: State<'_, Arc<AppState>>,
    keyword: String,
) -> Result<Vec<crate::weather::WeatherCity>> {
    Ok(crate::weather::search_city(&state.http, &keyword).await)
}

/// 设置手动天气城市（`city` 为 `null` 表示恢复自动定位）。
///
/// 保存后立刻清缓存并重新取一次天气，标题栏马上能看到变化。
#[tauri::command]
pub async fn weather_set_city(
    state: State<'_, Arc<AppState>>,
    city: Option<crate::weather::WeatherCity>,
) -> Result<Option<crate::weather::Weather>> {
    state.config.save_weather_city(city.clone()).await?;
    state.weather.relocate();
    match &city {
        Some(c) => state
            .logger
            .info("weather", &format!("手动指定城市：{}", c.name)),
        None => state
            .logger
            .info("weather", "已恢复自动定位（清除手动城市）"),
    }
    Ok(state.weather.get(&state.http, city.as_ref()).await)
}

/// 读取去广告设置。
#[tauri::command]
pub async fn adfilter_get(state: State<'_, Arc<AppState>>) -> Result<serde_json::Value> {
    let _ = &state;
    Ok(serde_json::json!({
        "enabled": crate::adfilter::enabled(),
        "keywords": crate::adfilter::user_keywords(),
    }))
}

/// 写去广告设置（开关 + 自定义关键词）。
///
/// 改完不立即重建合并视图 —— 站点级过滤发生在**订阅解析时**，
/// 下一次刷新订阅才生效。条目级过滤（搜索/列表）是实时的。
#[tauri::command]
pub async fn adfilter_set(
    state: State<'_, Arc<AppState>>,
    enabled: bool,
    keywords: Vec<String>,
) -> Result<()> {
    crate::adfilter::set_enabled(enabled);
    crate::adfilter::set_user_keywords(keywords.clone());
    state.logger.info(
        "adfilter",
        &format!(
            "去广告：{}，自定义关键词 {} 个",
            if enabled { "开启" } else { "关闭" },
            keywords.len()
        ),
    );
    Ok(())
}

/// 读取当前设置的城市（已废弃，保留以兼容旧前端缓存；现在恒返回空串）。
///
/// 天气改为纯自动定位后不再有「手动城市」的概念。
/// 保留这个命令是为了避免旧版本前端调用时报 Command not found。
#[tauri::command]
pub async fn weather_city(state: State<'_, Arc<AppState>>) -> Result<String> {
    let _ = &state;
    Ok(String::new())
}

#[tauri::command]
pub async fn discover_feed(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<crate::discover::DiscoverSection>> {
    // ## 内存缓存：首页最常打开的页面
    //
    // 发现页全走豆瓣 JVM 源（冷启动 2~10 秒 + 5 个分组的网络请求），
    // 每次进入都重拉的话，用户永远在等骨架屏。
    //
    // 而豆瓣榜单的更新频率是**天级**（每周新片榜、实时热门榜也才小时级）。
    // 缓存 10 分钟完全够用，且能让重复进入首页变成秒级。
    static CACHE: parking_lot::Mutex<Option<(std::time::Instant, Vec<crate::discover::DiscoverSection>)>> =
        parking_lot::Mutex::new(None);
    const TTL: std::time::Duration = std::time::Duration::from_secs(600);

    if let Some((at, data)) = CACHE.lock().as_ref() {
        if at.elapsed() < TTL {
            state.logger.info(
                "discover",
                &format!(
                    "发现页命中缓存（{} 秒前），直接返回 {} 个分区",
                    at.elapsed().as_secs(),
                    data.len()
                ),
            );
            return Ok(data.clone());
        }
    }

    // ## 豆瓣走内置源，与订阅彻底解耦
    //
    // 这里原来是从 `merged.sites` 里挑一个 `csp_Douban` 站点：
    //   find(|s| s.api == "csp_Douban").or_else(|| find(|s| s.key == "豆瓣"))
    // 找不到就 `Error::NotFound("当前订阅里没有豆瓣源")`。
    //
    // 后果就是用户看到的：没有订阅 → 首页空白；那条带豆瓣的订阅（藤原）
    // 一旦删掉或刷新失败 → 首页空白。但豆瓣榜单本身跟订阅毫无关系。
    //
    // 现在优先用内置 jar 注册出来的独立站点；只有在内置 jar 缺失
    // （比如用户手工删了 runtime/builtin/）时，才回退到订阅里找。
    let exe_root = state.exe_root().unwrap_or_else(|| std::path::PathBuf::from("."));

    let site: crate::model::SourceSpec =
        if crate::builtin::ensure_registered(&state.pool, &exe_root).await {
            match crate::builtin::douban_site(&exe_root) {
                Some(s) => {
                    state
                        .logger
                        .info("discover", "使用内置豆瓣源（不依赖订阅）");
                    s
                }
                None => return Err(Error::NotFound("内置豆瓣源初始化失败".into())),
            }
        } else {
            // 降级：内置 jar 不存在，退回订阅里的豆瓣
            let merged = state.config.merged().await;
            let found = merged
                .sites
                .iter()
                .find(|s| s.api.eq_ignore_ascii_case("csp_Douban"))
                .or_else(|| merged.sites.iter().find(|s| s.key == "豆瓣"))
                .cloned()
                .ok_or_else(|| {
                    Error::NotFound(format!(
                        "首页豆瓣不可用：{}，且当前订阅里也没有豆瓣源",
                        crate::builtin::missing_jar_hint(&exe_root)
                    ))
                })?;
            state.logger.info(
                "discover",
                &format!("内置豆瓣缺失，改用订阅源：{} / {}", found.name, found.key),
            );
            found
        };

    let cache_path = state
        .exe_root()
        .map(|r| r.join("data").join("cache").join("douban-years.json"))
        .unwrap_or_else(|| std::path::PathBuf::from("douban-years.json"));

    state.logger.info("discover", &format!("使用豆瓣源：{} / {}", site.name, site.key));

    let sections = crate::discover::fetch_discover(
        state.pool.clone(),
        state.http.clone(),
        cache_path,
        &site.key,
    )
    .await?;

    let total: usize = sections.iter().map(|s| s.items.len()).sum();
    state
        .logger
        .info("discover", &format!("发现页：{} 个分组、{} 条", sections.len(), total));

    // 写入缓存（只在有内容时写，避免把一次失败的空结果缓存 10 分钟）
    if !sections.is_empty() {
        *CACHE.lock() = Some((std::time::Instant::now(), sections.clone()));
    }
    Ok(sections)
}

/// 聚合搜索（**只限当前订阅下的站点**）。
///
/// ## 为什么要限定到当前订阅
///
/// 全局合并后有 400+ 个站点（实测 424），全量并发搜索有两个问题：
/// - 慢：即使单源 5s 超时，40 个并发也要几十秒
/// - 乱：用户点进「快播」看的片，搜索结果里却混进「摸鱼儿」「王二小」
///   的条目，来源和当前浏览的库对不上
///
/// 所以先取 `active_id`（订阅页选中的那个），只把它的站点交给聚合器。
/// 若当前没有可用订阅（空配置），回退到全量，保证搜索功能不会因此失效。
#[tauri::command]
pub async fn search_aggregate(
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
    keyword: String,
    quick: bool,
    // 是否对**全部订阅**搜索（而不是只搜当前订阅）。
    //
    // 详情页的豆瓣回退必须传 true：豆瓣类站点只是元数据源，
    // 想看片就得去别的订阅里找真正能播的源。只搜当前订阅时
    // 往往一个结果都没有，用户看到的就是「搜不到」。
    all_subs: Option<bool>,
    // 指定只搜**某一个订阅**（传订阅 id）。优先级最高：
    // 搜索页做「一订阅对应一聚合」时用它 —— 用户选了哪个订阅，
    // 就只在那个订阅的站点里聚合，结果不会和别的订阅混在一起。
    sub_id: Option<String>,
    // 本次搜索的客户端请求标识，原样带回每一条 `search://partial` 推送。
    // 用户在搜索页快速切换订阅作用域时，旧请求仍在后台跑，它迟到的流式结果
    // 会混进新作用域的结果列表里（表现为「切了订阅还显示旧订阅的条目」）。
    // 前端按这个 id 丢弃不属于当前这次搜索的推送；旧客户端不传时为空串，行为不变。
    query_id: Option<String>,
    // 用户点「重搜」时传 true：跳过下面的 60 秒结果缓存，强制重新请求各站点。
    force_refresh: Option<bool>,
) -> Result<AggPage> {
    if keyword.trim().is_empty() {
        return Err(Error::BadParams("搜索词不能为空".into()));
    }

    // ## 搜索结果缓存（同一关键词短时间内不重搜）
    //
    // 实测用户的真实操作模式是反复搜同一个词：
    //   搜「庆余年」→ 点进详情 → 返回 → 又搜一次
    //   在搜索页切换站点筛选时也会重新触发聚合
    // 而一次聚合要摸几十上百个源、耗时 10~40 秒。
    //
    // 缓存命中时**秒出**，体验从「等十几秒」变成「瞬间出结果」。
    // 60 秒 TTL：足够覆盖上面的来回操作，又不会让用户拿到太旧的数据
    // （源站内容更新很慢，缓存太久反而误导）。
    let search_cache = caches::search();

    let cache_key = format!(
        "{}|{}|{}|{}",
        keyword.trim(),
        if quick { 1 } else { 0 },
        all_subs.unwrap_or(false),
        sub_id.clone().unwrap_or_default()
    );
    let force_refresh = force_refresh.unwrap_or(false);
    if force_refresh {
        // 同时删掉旧条目：若这次强制刷新结果为 0 条，旧缓存也不能留在后面
        // 被下一次普通搜索命中（否则看似重搜了，下一次又回到旧结果）。
        search_cache.remove(&cache_key);
        state.logger.info(
            "search",
            &format!("「{}」强制重搜：跳过缓存，重新聚合", keyword.trim()),
        );
    } else if let Some(hit) = search_cache.get(&cache_key) {
        state.logger.info(
            "search",
            &format!("「{}」命中缓存，直接返回（{} 条）", keyword.trim(), hit.total_items),
        );
        return Ok((*hit).clone());
    }

    let merged = state.config.merged().await;
    let active = state.config.active_id().await;

    let want_all = all_subs.unwrap_or(false);

    // ## 作用域优先级：指定订阅 > 全部 > 当前订阅
    let scope_label: String;
    let scoped: Vec<_> = if let Some(sid) = sub_id.filter(|s| !s.trim().is_empty()) {
        scope_label = sid.clone();
        // 本地 py/js 脚本源不属于任何订阅，但搜某个订阅时也应一并包含（始终可用）
        merged
            .sites
            .iter()
            .filter(|s| {
                s.origin == sid || s.origin == crate::config::store::LOCAL_SOURCE_ORIGIN
            })
            .collect()
    } else if want_all || active.is_empty() {
        scope_label = "全部".to_string();
        merged.sites.iter().collect()
    } else {
        scope_label = active.clone();
        merged
            .sites
            .iter()
            .filter(|s| {
                s.origin == active || s.origin == crate::config::store::LOCAL_SOURCE_ORIGIN
            })
            .collect()
    };

    // 当前订阅里一个站点都没有时，退到全量（宁可范围大，也不要搜不出东西）
    let scoped = if scoped.is_empty() {
        merged.sites.iter().collect::<Vec<_>>()
    } else {
        scoped
    };

    // ## 搜索作用域里的源必须在运行池里登记
    //
    // 切换当前订阅时 cleanup 只保留「当前订阅 + 本地导入 + 内置源」的池条目，
    // 其他订阅的条目会被移除。而搜索页允许把作用域切到任意订阅或「全部订阅」，
    // 不重新登记的话这些源 acquire 时直接报「未知源」，整轮 1~3ms 就返回 0 条。
    // 这里按本次实际要搜的作用域把源补登记回池（只建条目，真正执行时才按需起进程）。
    let mut sites: Vec<crate::model::Site> = Vec::with_capacity(scoped.len());
    for spec in scoped.iter() {
        state.pool.register((*spec).clone()).await;
        sites.push(spec.to_site(crate::model::Health::Unknown));
    }
    // 各订阅的豆瓣 / 片单站点是元数据导航源，不是可播片源：无论当前订阅、
    // 指定订阅还是全部订阅，都不允许进入搜索候选（aggregate 内部还会再兜底）。
    let before_meta_filter = sites.len();
    sites.retain(|s| !crate::douban_search::is_douban_meta(&s.key, &s.name));
    let skipped_meta = before_meta_filter - sites.len();
    // 诊断：作用域里到底有多少站点、其中多少标了可搜
    // （「搜索结果 0 条」时这条日志能立刻区分是作用域空了还是被过滤了）
    let searchable_cnt = sites.iter().filter(|s| s.searchable).count();
    state.logger.info(
        "search",
        &format!(
            "作用域 {scope_label}：合并站点 {} 个（排除豆瓣/片单元数据站点 {} 个），其中可用 {} 个",
            before_meta_filter,
            skipped_meta,
            searchable_cnt
        ),
    );

    // ## 搜索时**不做**健康检查、不重启 JVM
    //
    // 曾试过「ping 不回就重启 JVM」，结果形成死循环：
    //   ping 偶发超时（GC/stdin 锁竞争）→ 杀掉**健康**的 JVM
    //   → 下轮搜索 84 个源全部冷启动 → 大面积超时
    //   → 又触发重启 → 再杀…
    // 实测日志里连续出现「判定共享 JVM 卡死，重启」，java 进程最终为 0。
    // 用户看到的就是「搜索完全不出结果」。
    //
    // 结论：JVM 生命周期只交给池和守护表管理，搜索路径绝不主动杀进程。

    // ## 流式推送：每个源一有结果就 emit 给前端
    //
    // 没有这一步时，用户必须等**最慢的那个**（单源上限 15 秒）
    // 才能看到第一条结果 —— 这就是「搜索太慢」的根源。
    // 现在快的（通常 1~3 秒）先到先显示，慢源后续补齐。
    let app_handle = app.clone();
    let query_id = query_id.unwrap_or_default();
    let on_result = move |r: &crate::aggregate::SourceResult| {
        let payload = serde_json::json!({
            "queryId": query_id,
            "siteKey": r.site_key,
            "siteName": r.site_name,
            "items": r.items,
            "status": r.status,
            "message": r.message,
            "elapsedMs": r.elapsed_ms,
        });
        let _ = app_handle.emit("search://partial", &payload);
    };

    let r = crate::aggregate::search_all(
        state.pool.clone(),
        sites,
        keyword.clone(),
        quick,
        Some(on_result),
    )
    .await;
    state.logger.info(
        "search",
        &format!(
            "聚合搜索「{keyword}」：{} 个源（作用域 {scope_label}）、命中 {} 条、{}ms",
            r.scanned_sources, r.total_items, r.elapsed_ms
        ),
    );

    // ## 逐源诊断日志
    //
    // 界面只会显示「出现超时/无结果」的结果，看不到原因。
    // 这里把每个源的状态和错误摘要写进日志文件，
    // 排查「整订阅搜不到」时能直接看到是哪个源、报什么错。
    // 只记失败项，避免刷屏。
    for f in r.failed.iter().take(60) {
        match &f.message {
            Some(m) => state.logger.info(
                "search",
                &format!("源 {} 返回 {}：{m}", f.site_name, f.status),
            ),
            None => state
                .logger
                .info("search", &format!("源 {} 返回 {}", f.site_name, f.status)),
        }
    }

    // ## 搜索结束后同样**不重启** JVM（理由见上方搜索前的注释）
    //
    // 「多数源超时」很多时候只是网络抖动或该关机了，
    // 不是 JVM 病了。自动重启的代价（下轮全部冷启动）远大于收益。

    let page = AggPage {
        groups: r
            .groups
            .into_iter()
            .map(|g| AggGroup {
                site_key: g.site_key,
                site_name: g.site_name,
                items: g.items,
                elapsed_ms: g.elapsed_ms,
            })
            .collect(),
        failed: r
            .failed
            .into_iter()
            .map(|f| AggFailed {
                site_key: f.site_key,
                site_name: f.site_name,
                status: f.status.to_string(),
                message: f.message.unwrap_or_default(),
            })
            .collect(),
        total_items: r.total_items,
        scanned_sources: r.scanned_sources,
        elapsed_ms: r.elapsed_ms,
    };
    // 只缓存「有结果」的搜索：零结果的搜索多半是网络抖动/源临时失效，
    // 缓存下来会让用户重试时也拿不到结果，反而更糟。
    if page.total_items > 0 {
        search_cache.put(cache_key, page.clone());
    }
    Ok(page)
}

#[tauri::command]
pub async fn player_command(
    state: State<'_, Arc<AppState>>,
    cmd: PlayerCommand,
) -> Result<PlayerState> {
    state.player.command_full(&cmd.action, cmd.value, cmd.text.as_deref()).await
}

#[tauri::command]
pub async fn player_state(state: State<'_, Arc<AppState>>) -> Result<PlayerState> {
    Ok(state.player.state().await)
}

/// 同步画面区矩形（前端 `<div id="mpv-slot">` 的位置尺寸）。
#[tauri::command]
pub async fn player_set_rect(state: State<'_, Arc<AppState>>, rect: Rect) -> Result<()> {
    state.player.set_rect(rect).await
}

/// 读系统光标位置，并判断它是否落在窗口客户区内。
///
/// ## 为什么需要它
///
/// mpv 是**原生子窗口**，盖在 WebView2 之上。鼠标移到画面区域内时，
/// 事件被 mpv 窗口接收，WebView 的 `mousemove` 完全不触发。
///
/// 于是「鼠标一动就显示控制条、静止几秒隐藏」这个交互做不出来 ——
/// 控制条隐藏后用户移动鼠标也唤不回来，只能强杀进程。
///
/// 这个命令让前端在播放期间用低频轮询（约 100ms）感知光标位置：
/// 光标在窗口内就当作「有交互」，据此显示/隐藏控制条。
///
/// 返回 `(x, y, inside)`：屏幕坐标 + 是否在客户区内。
#[tauri::command]
pub async fn cursor_pos(window: tauri::Window) -> Result<CursorInfo> {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        #[derive(Default)]
        struct Point {
            x: i32,
            y: i32,
        }
        #[link(name = "user32")]
        extern "system" {
            fn GetCursorPos(p: *mut Point) -> i32;
            fn GetClientRect(hwnd: isize, rc: *mut Rect16) -> i32;
            fn ClientToScreen(hwnd: isize, p: *mut Point) -> i32;
            fn GetAsyncKeyState(vk: i32) -> i16;
        }
        #[repr(C)]
        #[derive(Default)]
        struct Rect16 {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }

        let mut p = Point::default();
        let ok = unsafe { GetCursorPos(&mut p) };
        if ok == 0 {
            return Ok(CursorInfo {
                x: 0,
                y: 0,
                inside: false,
                left_down: false,
                right_down: false,
            });
        }

        // 用窗口客户区的屏幕矩形判断是否在窗口内
        let hwnd = window
            .hwnd()
            .map(|h| h.0 as isize)
            .unwrap_or(0);
        let mut inside = false;
        if hwnd != 0 {
            let mut rc = Rect16::default();
            if unsafe { GetClientRect(hwnd, &mut rc) } != 0 {
                let mut tl = Point { x: rc.left, y: rc.top };
                let mut br = Point { x: rc.right, y: rc.bottom };
                unsafe {
                    ClientToScreen(hwnd, &mut tl);
                    ClientToScreen(hwnd, &mut br);
                }
                inside = p.x >= tl.x && p.x < br.x && p.y >= tl.y && p.y < br.y;
            }
        }
        // 鼠标左右键是否按下（mpv 原生子窗口盖住画面时，点击被 mpv 吃掉、
        // WebView 收不到任何鼠标事件；前端靠轮询这两个键位感知「用户点了画面」，
        // 用来唤回控制条）。GetAsyncKeyState 最高位为 1 表示当前按下。
        // VK_LBUTTON = 0x01，VK_RBUTTON = 0x02。
        let left_down = (unsafe { GetAsyncKeyState(0x01) } as u16 & 0x8000) != 0;
        let right_down = (unsafe { GetAsyncKeyState(0x02) } as u16 & 0x8000) != 0;
        return Ok(CursorInfo {
            x: p.x,
            y: p.y,
            inside,
            left_down,
            right_down,
        });
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = &window;
        Ok(CursorInfo {
            x: 0,
            y: 0,
            inside: false,
            left_down: false,
            right_down: false,
        })
    }
}

/// 切换窗口全屏（真正铺满整个屏幕）。
///
/// ## 为什么必须调窗口 API
///
/// 前端原来只切了一个 CSS 类，让播放区 `<div>` 变大 —— 但窗口本身
/// 还是原来那么大，所以「全屏」之后画面仍然停在窗口内部，
/// 用户看到的就是「无法全屏整个电脑界面」。
///
/// 真正全屏必须让 Tauri 把**窗口**设为全屏（Windows 的 F11 效果）。
#[tauri::command]
pub async fn set_window_fullscreen(window: tauri::Window, on: bool) -> Result<()> {
    window
        .set_fullscreen(on)
        .map_err(|e| Error::Internal(format!("切换全屏失败：{e}")))
}

/// 最小化主窗口（标题栏「最小化」按钮专用）。
///
/// 和前端直接调 Tauri window API 相比，这里多记一条日志，
/// 便于排查「点了最小化又弹回来」时到底是用户操作还是启动兜底。
#[tauri::command]
pub async fn window_minimize(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
) -> Result<()> {
    state.logger.info("boot", "用户最小化主窗口");
    window
        .minimize()
        .map_err(|e| Error::Internal(format!("最小化失败：{e}")))
}

/// 查询窗口**当前真实**的全屏状态。
///
/// ## 为什么必须问窗口，而不是信前端的状态
///
/// 前端那份 `fullscreen` 是「乐观副本」：双击画面时立刻置 true，
/// 但窗口进出全屏有几百 ms 的过渡，期间脚本/事件都可能让它不同步。
/// 一旦副本是 false 而窗口其实还全屏着，「返回」就会跳过
/// 「先退全屏」那一级，直接停播回详情页 —— 用户看到的就是
/// 「双击进全屏，按返回直接跳详情页」。
#[tauri::command]
pub async fn get_window_fullscreen(window: tauri::Window) -> Result<bool> {
    window
        .is_fullscreen()
        .map_err(|e| Error::Internal(format!("读取全屏状态失败：{e}")))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorInfo {
    pub x: i32,
    pub y: i32,
    pub inside: bool,
    /// 鼠标左键当前是否按下（mpv 子窗口盖住画面时，前端据此感知点击）
    pub left_down: bool,
    /// 鼠标右键当前是否按下
    pub right_down: bool,
}

#[tauri::command]
pub async fn player_hw_mode(
    state: State<'_, Arc<AppState>>,
    mode: Option<String>,
) -> Result<GpuInfo> {
    use crate::player::HwDecodeMode;
    let parsed = match mode.as_deref() {
        Some("d3d11va") => Some(HwDecodeMode::D3d11va),
        Some("dxva2") => Some(HwDecodeMode::Dxva2),
        Some("software") => Some(HwDecodeMode::Software),
        Some("auto-safe") => Some(HwDecodeMode::AutoSafe),
        _ => None,
    };
    state.player.set_hw_mode(parsed).await;
    let g = state.player.gpu_profile().clone();
    Ok(GpuInfo {
        vendor: g.vendor,
        adapter: g.adapter,
        d3d11: g.d3d11,
        recommended: g.recommended.to_mpv().to_string(),
        remote_session: g.remote_session,
        note: g.note,
        modes: vec![
            "auto-safe".into(),
            "d3d11va".into(),
            "dxva2".into(),
            "software".into(),
        ],
    })
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuInfo {
    pub vendor: String,
    pub adapter: String,
    pub d3d11: bool,
    pub recommended: String,
    pub remote_session: bool,
    pub note: String,
    pub modes: Vec<String>,
}

// ───────────────────────── 诊断 ─────────────────────────

#[tauri::command]
pub async fn runtime_logs(state: State<'_, Arc<AppState>>, limit: usize) -> Result<Vec<LogLine>> {
    let mut v = state.logger.recent();
    let n = limit.clamp(1, 500);
    if v.len() > n {
        v = v.split_off(v.len() - n);
    }
    Ok(v)
}

#[tauri::command]
pub async fn runtime_stats(state: State<'_, Arc<AppState>>) -> Result<serde_json::Value> {
    let pool = crate::runtime::pool::describe_pool(&state.pool).await;
    let relay = state.relay.stats().await;
    Ok(serde_json::json!({
        "pool": pool,
        "relay": relay,
        "uptimeMs": crate::runtime::sidecar::now_ms() - state.started_at_ms,
        "spawns": state.pool.stats.spawns.load(std::sync::atomic::Ordering::Relaxed),
        "errors": state.pool.stats.errors.load(std::sync::atomic::Ordering::Relaxed),
    }))
}

// ───────────────────────── 关于 / 检查更新 ─────────────────────────

/// 软件发布入口（GitHub 仓库 / Releases）。
///
/// 2026-12-23 起「检查更新」指向 GitHub 仓库 <https://github.com/HF208/muguang-desktop-tvbox>，
/// 不再列网盘下载入口。`check_update` 会先查 GitHub Releases API 的最新 tag 与当前版本比较，
/// 网络不可达时退回只给仓库/Releases 两个静态入口，不会报错。
pub struct ReleaseMirror {
    /// 展示名
    pub name: &'static str,
    /// 链接
    pub url: &'static str,
    /// 说明（前端提示用）
    pub note: &'static str,
}

/// GitHub 仓库主页。
pub const RELEASE_REPO: &str = "https://github.com/HF208/muguang-desktop-tvbox";
/// GitHub Releases 列表页。
pub const RELEASE_PAGE: &str = "https://github.com/HF208/muguang-desktop-tvbox/releases";
/// GitHub 最新 Release API。
const RELEASE_LATEST_API: &str =
    "https://api.github.com/repos/HF208/muguang-desktop-tvbox/releases/latest";

/// 静态发布入口，顺序即展示顺序（第一个为主推）。
pub const RELEASE_MIRRORS: &[ReleaseMirror] = &[
    ReleaseMirror {
        name: "GitHub Releases",
        url: RELEASE_PAGE,
        note: "最新版本都在这里发布",
    },
    ReleaseMirror {
        name: "GitHub 仓库",
        url: RELEASE_REPO,
        note: "源码与更新日志",
    },
];

/// 在**应用窗口内**打开一个站内播放页（芒果这类取不到直链的官源）。
///
/// ## 为什么不是 `open_external`
///
/// 用户明确要求「不能跳到网页播放，要跟腾讯、优酷、爱奇艺一样」——
/// 也就是画面要留在暮光里。`open_external` 是拉起系统浏览器，
/// 用户得在两个程序之间来回切，这不算「在暮光里看」。
///
/// ## 为什么芒果只能走 WebView
///
/// 芒果的取流接口 `pcweb.api.mgtv.com/player/video` 需要 `tk2` 签名，
/// 而 `tk2` 由页面里的 honey SDK 在**浏览器环境**中算出（依赖
/// `navigator`、`localStorage`、设备指纹）。纯 HTTP 侧复现不了：
/// 实测多种格式一律 `code=30001 参数错误`，页面 SSR 里也查不到
/// `tk2` / 视频地址（只有版本号）。
///
/// 所以最靠谱的做法是**给它一个真正的浏览器环境** —— 建一个内嵌
/// Webview 加载站内播放页，让芒果自己的播放器完成签名和取流。
/// 画面依旧在暮光窗口里，用户感知就是一个普通播放窗口。
///
/// 这个窗口是独立的（不是覆盖在播放页上），因为站内播放页有自己的
/// 全屏/控制条，塞进播放页的画中画区域会打架。关掉窗口即返回暮光。
#[tauri::command]
pub async fn open_in_webview(
    app: AppHandle,
    url: String,
    title: String,
) -> Result<()> {
    let u = url.trim();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return Err(Error::BadParams(format!(
            "只允许在应用内打开 http/https 页面：{u}"
        )));
    }
    let parsed = url::Url::parse(u)
        .map_err(|e| Error::BadParams(format!("地址非法：{e}")))?;

    // label 固定：同一时刻只保留一个站内播放窗口，
    // 重复点播时直接复用（否则用户连点会开出一串窗口）。
    let label = "site-player";
    if let Some(w) = app.get_webview_window(label) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        // 已在播同一个页面就不重新加载（重新加载会打断站内播放进度）
        if w.url().map(|cur| cur.as_str() == u).unwrap_or(false) {
            return Ok(());
        }
        w.navigate(parsed)
            .map_err(|e| Error::Internal(format!("切换播放页失败：{e}")))?;
        return Ok(());
    }

    let builder = tauri::WebviewWindowBuilder::new(
        &app,
        label,
        tauri::WebviewUrl::External(parsed.clone()),
    )
    .title(if title.trim().is_empty() { "暮光 · 站内播放" } else { &title })
    .inner_size(1280.0, 760.0)
    .min_inner_size(720.0, 480.0)
    .center()
    // ## 必须拦掉 `target=_blank` / `window.open`
    //
    // 芒果、腾讯这类播放页里塞满了广告和「打开APP」按钮，它们普遍用
    // `window.open` 或 `<a target="_blank">`。Tauri 的默认行为是**把
    // 新窗口请求交给系统浏览器** —— 于是用户点一下播放，浏览器就弹出来，
    // 应用内那个 WebView 反而被晾在一边。
    //
    // 表现正是「应用内 WebView 已打开，但浏览器也弹出来了」。
    // 这里一律 Deny：站内页自己的播放逻辑不需要新窗口，广告也不该
    // 跑到桌面上去。
    .on_new_window(|_url, _features| {
        tauri::webview::NewWindowResponse::Deny
    })
    // ## 再拦一层：主框架跳转到站外域
    //
    // `on_new_window` 只覆盖 `window.open` / `target=_blank`。
    // 实测芒果播放页还有第二种弹浏览器的方式：主框架直接
    // `location.href = 广告域`（或点广告后整页跳走）。那种跳转走
    // `on_navigation`，默认同样是交给系统浏览器打开。
    //
    // 策略：留在视频站自己的域内就放行（登录跳转、清晰度切换这类
    // 正常导航要用），跳到其它域一律拦下。
    .on_navigation(move |url| {
        let host = url.host_str().unwrap_or("").to_ascii_lowercase();
        // 允许站内页及其同域子域（mgtv.com / bilibili.com 等）
        let allowed = SITE_ALLOW.iter().any(|d| {
            host == *d || host.ends_with(&format!(".{d}"))
        });
        if !allowed {
            // 记录一笔，方便排查「为什么某个页面打不开」
            eprintln!("[webview] 拦截站外导航：{url}");
        }
        allowed
    });

    builder
        .build()
        .map_err(|e| Error::Internal(format!("创建播放窗口失败：{e}")))?;
    Ok(())
}

/// 站内播放页允许停留的域名。
///
/// 只放行这些（含子域），其它一律拦下 —— 目的是不让站内页把用户
/// 甩到系统浏览器里去。加新平台时在这里补一条即可。
const SITE_ALLOW: &[&str] = &[
    "mgtv.com",
    "hitv.com",
    "hunantv.com",
    "bilibili.com",
    "b23.tv",
    "qq.com",
    "iqiyi.com",
    "youku.com",
    "miguvideo.com",
    "wasu.cn",
    "le.com",
    "sohu.com",
    "pptv.com",
    "acfun.cn",
];

/// 用系统默认浏览器打开一个 http(s) 链接。
///
/// ## 为什么自己写而不引 tauri-plugin-shell 的前端包
///
/// 后端已经注册了 `tauri_plugin_shell`，但前端没装对应的 npm 包。
/// 为了一个「打开链接」去加一层 JS 依赖不划算，这里直接用系统命令：
/// Windows 走 `cmd /c start`，macOS 走 `open`，Linux 走 `xdg-open`。
///
/// ## 安全约束
///
/// **只允许 http/https**。不校验的话这个命令就是一个任意命令执行入口
/// （`start calc.exe` 之类）。调用方全部来自代码常量，但校验必须留在
/// 这一层 —— 前端传什么进来都要挡住。
#[tauri::command]
pub async fn open_external(url: String) -> Result<()> {
    let u = url.trim();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return Err(Error::BadParams(format!(
            "只允许打开 http/https 链接：{u}"
        )));
    }

    #[cfg(target_os = "windows")]
    {
        // 用 `cmd /c start "" "<url>"`：
        // 第一个空引号是 start 的窗口标题参数，缺了它带空格的 URL 会被截断。
        // CREATE_NO_WINDOW 避免闪一个黑框。
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/c", "start", "", u])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| Error::Internal(format!("打开浏览器失败：{e}")))?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(u)
            .spawn()
            .map_err(|e| Error::Internal(format!("打开浏览器失败：{e}")))?;
        return Ok(());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(u)
            .spawn()
            .map_err(|e| Error::Internal(format!("打开浏览器失败：{e}")))?;
        return Ok(());
    }
}

/// 检查更新结果。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    /// 当前版本
    pub current: String,
    /// 主推发布页地址（列表第一个，兼容旧前端）
    pub page: String,
    /// 全部发布入口（网盘列表）
    pub mirrors: Vec<ReleaseMirrorDto>,
    /// 是否有更新（GitHub Releases 最新 tag 比当前版本新）。
    pub has_update: bool,
    /// GitHub 最新 Release 的 tag（查询失败为空串）。
    pub latest: String,
    /// 当前版本（或最新已发布版本）的更新要点，关于页「检查更新」时展示。
    /// 每项由小标题 + 具体说明组成，前端按「小标题 + 明细」分层渲染。
    pub notes: Vec<ReleaseNoteSection>,
}

/// 更新要点：加粗小标题 + 下方具体说明
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseNoteSection {
    pub title: String,
    pub details: Vec<String>,
}

/// 当前版本的更新要点（与 README 「更新内容」同步维护；发新版时在这里追加）。
///
/// 只在编译期常量里，不走网络：GitHub 被限流/离线时也能看到「这版改了什么」。
pub const RELEASE_NOTES: &[(&str, &[&str])] = &[
    (
        "本地视频播放列表持久化保存",
        &[
            "导入本地视频 / 文件夹后，播放列表保存到 data/config/local_playlist.json：进入播放页再返回、或重启应用后自动恢复上次的播放列表，不再需要重新导入",
            "只记录文件路径、不复制视频文件；按磁盘现状重建条目，已被移动或删除的文件自动跳过；「清空列表」同步清除已保存的记录",
        ],
    ),
    (
        "订阅页分为「在线订阅」与「本地导入」两组",
        &[
            "订阅页按来源分为两个可收起的分组：在线订阅包含添加订阅表单、按配置格式分组的已添加列表与全部 / 点播 / 直播筛选；本地导入包含本机 .py / .js 脚本的导入按钮与已导入脚本列表",
            "顶部概览横幅统计口径同步为「在线订阅 / 本地导入」，点击分组标题可折叠 / 展开，折叠只改变显示，不影响当前订阅与已导入脚本",
        ],
    ),
];

/// 发布入口的序列化形态。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseMirrorDto {
    pub name: String,
    pub url: String,
    pub note: String,
}

/// 检查更新：返回当前版本与全部发布入口。
///
/// 设计上**不猜测**有没有新版本（网盘查不到），前端文案是
/// 「当前 v0.1.0，去网盘看看有没有新版」。
#[tauri::command]
pub async fn check_update() -> Result<UpdateInfo> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let mut mirrors: Vec<ReleaseMirrorDto> = RELEASE_MIRRORS
        .iter()
        .map(|m| ReleaseMirrorDto {
            name: m.name.to_string(),
            url: m.url.to_string(),
            note: m.note.to_string(),
        })
        .collect();
    // 查询 GitHub Releases 最新 tag（失败容忍：网络不通/限流时仍返回静态入口，不报错）
    let (latest, latest_url, has_update) = match fetch_latest_release().await {
        Some((tag, url)) => {
            let has = release_is_newer(&current, &tag);
            if has {
                // 有新版本时把「直达最新 Release」放第一位，并把它写进 page
                mirrors.insert(
                    0,
                    ReleaseMirrorDto {
                        name: format!("GitHub Releases（最新 {tag}）"),
                        url: url.clone(),
                        note: "发现新版本，点击打开下载页".to_string(),
                    },
                );
            }
            (tag, url, has)
        }
        None => (String::new(), RELEASE_PAGE.to_string(), false),
    };
    Ok(UpdateInfo {
        current,
        page: latest_url,
        mirrors,
        has_update,
        latest,
        notes: RELEASE_NOTES
            .iter()
            .map(|(title, details)| ReleaseNoteSection {
                title: title.to_string(),
                details: details.iter().map(|s| s.to_string()).collect(),
            })
            .collect(),
    })
}

/// 拉 GitHub Releases 最新版本：返回 `(tag, html_url)`；任何失败返回 None。
async fn fetch_latest_release() -> Option<(String, String)> {
    static C: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let c = C.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(4))
            .timeout(std::time::Duration::from_secs(6))
            .user_agent("Muguang-Updater")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    });
    let v: serde_json::Value = c
        .get(RELEASE_LATEST_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let tag = v.get("tag_name")?.as_str()?.trim().to_string();
    let url = v
        .get("html_url")
        .and_then(|x| x.as_str())
        .filter(|s| s.starts_with("https://github.com/"))
        .map(|s| s.to_string())
        .unwrap_or_else(|| RELEASE_PAGE.to_string());
    if tag.is_empty() { None } else { Some((tag, url)) }
}

/// 比较语义化版本号：`latest` 比 `current` 新时返回 true。
/// 容错：去掉前缀 v；缺失段按 0；只有数字段参与比较；无法解析返回 false（不谎报有更新）。
fn release_is_newer(current: &str, latest: &str) -> bool {
    fn parts(s: &str) -> Vec<u64> {
        s.trim()
            .trim_start_matches(['v', 'V'])
            .split(|c: char| !c.is_ascii_digit())
            .filter(|x| !x.is_empty())
            .filter_map(|x| x.parse::<u64>().ok())
            .collect()
    }
    let (a, b) = (parts(current), parts(latest));
    if b.is_empty() || a.is_empty() {
        return false;
    }
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if y != x {
            return y > x;
        }
    }
    false
}

/// 生成一份可粘贴的完整环境报告（用于用户反馈问题）。
#[tauri::command]
pub async fn diag_report(state: State<'_, Arc<AppState>>) -> Result<String> {
    let gpu = state.player.gpu_profile();
    let stats = crate::runtime::pool::describe_pool(&state.pool).await;
    let merged = state.config.merged().await;

    Ok(format!(
        "暮光 {}\nOS: {} {}\nArch: {}\nWebView2: {}\nGPU: {} / {} (d3d11={}, remote={})\n建议硬解: {}\n点播源: {} 个\n直播分组: {} 个 / 频道 {} 个\n运行时池: {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        os_build(),
        std::env::consts::ARCH,
        webview_version(),
        gpu.vendor,
        gpu.adapter,
        gpu.d3d11,
        gpu.remote_session,
        gpu.recommended.to_mpv(),
        merged.sites.len(),
        merged.live_groups.len(),
        merged.live_groups.iter().map(|g| g.channels.len()).sum::<usize>(),
        serde_json::to_string_pretty(&stats).unwrap_or_default(),
    ))
}

/// 让前端可以主动触发一次源探活（首页「体检」按钮）。
#[tauri::command]
pub async fn ping_site(state: State<'_, Arc<AppState>>, site_key: String) -> Result<u64> {
    state.pool.ping(&site_key).await
}

/// 前端写一条日志到应用日志文件。
///
/// ## 为什么需要这个通道
///
/// 播放链路的很多关键决策发生在**前端**：选了哪个解析接口、拿到的
/// 地址是什么、为什么跳过了某个候选、连播有没有触发……
///
/// 这些信息原本只在浏览器 console 里，而打包后的应用没有 devtools，
/// 用户反馈「播不出来」时我们手里一片空白，只能靠猜 —— 修连播和
/// 官源取流时反复踩这个坑。
///
/// 有了这个命令，前端可以把关键节点写进 `app.log`，排查时直接看文件。
/// `scope` 固定为 `ui`，和源日志（`drpy` / `jar`）、播放日志（`player`）
/// 区分开，方便过滤。
#[tauri::command]
pub async fn ui_log(
    state: State<'_, Arc<AppState>>,
    message: String,
    level: Option<String>,
) -> Result<String> {
    let lv = match level.as_deref() {
        Some("warn") => crate::model::LogLevel::Warn,
        Some("error") => crate::model::LogLevel::Error,
        _ => crate::model::LogLevel::Info,
    };
    state.logger.log(lv, "ui", &truncate(&message, 400));
    // 返回一个短确认串而不是 `()`：Tauri 2 对 `()` 的序列化在个别
    // 版本上会走空 body，前端 promise 有时拿不到 resolve —— 这个
    // 「日志写了但前端以为失败」的坑没必要留。
    Ok("ok".to_string())
}

// ───────────────────────── 弹幕 ─────────────────────────

/// 按片名搜索弹幕候选集数。
///
/// 返回结果供 UI 让用户挑「是哪一集」——自动匹配只在片名+集数
/// 都能对上时才可信，对不上时必须让用户手动选，否则会出现
/// 「给纪录片配了动画片的弹幕」这种离谱错配。
#[tauri::command]
pub async fn danmaku_search(keyword: String) -> Result<Vec<crate::danmaku::DanmakuEpisodeRef>> {
    crate::danmaku::search(&keyword).await
}

/// 拉取某一集的弹幕。
///
/// `mirror` 是搜索时命中的镜像：episodeId 是该镜像自己的编号，
/// 换源可能对不上，所以优先回同一个源拉取。
#[tauri::command]
pub async fn danmaku_fetch(
    state: State<'_, Arc<AppState>>,
    episode_id: i64,
    mirror: Option<String>,
) -> Result<crate::danmaku::DanmakuBundle> {
    let dir = state
        .exe_root()
        .map(|r| r.join("data").join("danmaku"))
        .unwrap_or_else(|| std::path::PathBuf::from("danmaku"));
    crate::danmaku::fetch(episode_id, mirror.as_deref().unwrap_or(""), &dir).await
}

// ───────────────────────── JAR 源准备 ─────────────────────────

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JarPrepReport {
    /// 是否已就绪（下载 + 转换都完成）
    pub ready: bool,
    /// 原始 jar 地址
    pub jar_path: String,
    /// 是否做过 DEX→JAR 转换
    pub converted: bool,
    /// 涉及的站点数
    pub sites: u32,
    /// 耗时
    pub elapsed_ms: u64,
    /// 缺失的运行时组件（为空表示完整）
    pub missing: Vec<String>,
}

/// 准备 JAR 源：下载 spider.jar 并做 DEX → JAR。
///
/// 这是所有 `csp_*` 站点的前提。整个过程较慢（实测下载 + 转换 20~60 秒），
/// 前端应显示进度而不是让用户干等。
#[tauri::command]
pub async fn prepare_jar_sites(
    state: State<'_, Arc<AppState>>,
) -> Result<JarPrepReport> {
    let started = crate::runtime::sidecar::now_ms();
    let root = state
        .exe_root()
        .ok_or_else(|| Error::Internal("无法确定程序所在目录".into()))?;

    let paths = crate::runtime::process::SidecarPaths::from_root(&root);
    let jvm = crate::runtime::jarpipe::JvmPaths::from_root(&root);

    // 1. 运行时完整性检查
    let missing = jvm.missing();
    if !missing.is_empty() {
        return Ok(JarPrepReport {
            ready: false,
            jar_path: String::new(),
            converted: false,
            sites: 0,
            elapsed_ms: 0,
            missing,
        });
    }
    // 准备 chmod 等 PATH 依赖
    let _ = crate::runtime::jarpipe::ensure_shims(&jvm.shim_dir);

    // 2. 找出所有需要 jar 的站点，取它们的 jar 地址（通常全站共用一个）
    let merged = state.config.merged().await;
    let jar_needing: Vec<_> = merged
        .sites
        .iter()
        .filter(|s| s.kind == crate::model::RuntimeKind::Jar && !s.jar.is_empty())
        .collect();

    if jar_needing.is_empty() {
        return Ok(JarPrepReport {
            ready: true,
            jar_path: String::new(),
            converted: false,
            sites: 0,
            elapsed_ms: (crate::runtime::sidecar::now_ms() - started) as u64,
            missing: vec![],
        });
    }

    let site_count = jar_needing.len() as u32;

    // 不同订阅可能用**不同** spider.jar 地址（实测摸鱼儿/王二小各用一个），
    // 必须去重后逐个准备，否则只有一个订阅的站点能用。
    let mut urls: Vec<String> = Vec::new();
    for s in &jar_needing {
        let u = s.jar_url().to_string();
        if !u.is_empty() && !urls.contains(&u) {
            urls.push(u);
        }
    }

    state.logger.info(
        "jar",
        &format!(
            "准备 JAR 源：{site_count} 个站点，涉及 {} 个不同的 spider.jar",
            urls.len()
        ),
    );

    let mut prepared = 0usize;
    let mut last_converted = false;
    let mut last_path = String::new();
    let mut errors: Vec<String> = Vec::new();

    for (idx, jar_url) in urls.iter().enumerate() {
        state.logger.info(
            "jar",
            &format!("[{}/{}] 处理 {}", idx + 1, urls.len(), &jar_url[..jar_url.len().min(70)]),
        );
        match crate::runtime::process::download_jar(jar_url, &paths).await {
            Ok(local) => {
                match crate::runtime::jarpipe::convert_dex_to_jar(
                    &jvm,
                    &local,
                    state.logger.as_ref(),
                )
                .await
                {
                    Ok(conv) => {
                        let conv_changed = conv != local;
                        if conv_changed {
                            last_converted = true;
                        }
                        last_path = conv.to_string_lossy().to_string();
                        // 把转换结果缓存到 jar 的源站位置，供运行时按 URL 命中
                        if conv_changed {
                            let _ = std::fs::copy(&conv, &local);
                        }
                        prepared += 1;
                    }
                    Err(e) => errors.push(format!("{}: {e}", &jar_url[..jar_url.len().min(50)])),
                }
            }
            Err(e) => errors.push(format!("{}: {e}", &jar_url[..jar_url.len().min(50)])),
        }
    }

    let elapsed = (crate::runtime::sidecar::now_ms() - started) as u64;
    if prepared > 0 {
        state.logger.info(
            "jar",
            &format!("JAR 源就绪：{prepared}/{}，用时 {elapsed}ms", urls.len()),
        );
    }
    for e in &errors {
        state.logger.warn("jar", e);
    }

    Ok(JarPrepReport {
        ready: !errors.is_empty() && prepared == 0,
        jar_path: last_path,
        converted: last_converted,
        sites: site_count,
        elapsed_ms: elapsed,
        missing: errors,
    })
}

/// 查询 JAR 源运行时的就绪状态（不触发任何下载）。
#[tauri::command]
pub async fn jar_site_status(
    state: State<'_, Arc<AppState>>,
) -> Result<serde_json::Value> {
    let root = state
        .exe_root()
        .ok_or_else(|| Error::Internal("无法确定程序所在目录".into()))?;
    let jvm = crate::runtime::jarpipe::JvmPaths::from_root(&root);

    let merged = state.config.merged().await;
    let jar_sites = merged
        .sites
        .iter()
        .filter(|s| s.kind == crate::model::RuntimeKind::Jar)
        .count();

    Ok(serde_json::json!({
        "runtimeReady": jvm.is_ready(),
        "missing": jvm.missing(),
        "jarSites": jar_sites,
        "cacheCount": std::fs::read_dir(&jvm.cache_dir).map(|d| d.count()).unwrap_or(0),
    }))
}



#[cfg(test)]
mod parse_api_tests {
    use super::*;

    /// 播放 flag 选择：网盘 JAR 源必须把**线路名**当 flag、剧集标识当 id。
    ///
    /// 实测故障：木偶/闪电的 `playerContent(flag, id)` 用 flag 里的「夸克/UC/百度」
    /// 判断线路；宿主曾把剧集标识同时当 flag 和 id 传 → 源返回空串 → 0 条地址。
    #[test]
    fn jar源有线路名时用线路名当flag() {
        let ep = "[L 两！井！10！五！日]S01E01.mp4[4.42GB]__109041165058344";
        assert_eq!(
            jar_play_flag(Some("夸克无限#1"), ep, true),
            "夸克无限#1",
            "JAR 源必须收到线路名"
        );
        // 前后空白清理掉
        assert_eq!(jar_play_flag(Some(" 百度无限#1 "), ep, true), "百度无限#1");
    }

    #[test]
    fn 无线路名时退回剧集标识() {
        let ep = "第01集$abc";
        assert_eq!(jar_play_flag(None, ep, true), ep);
        assert_eq!(jar_play_flag(Some("   "), ep, true), ep);
    }

    #[test]
    fn 非jar源保持旧行为把剧集标识当flag() {
        // py/js/采集站：flag 就是剧集地址；即使带了 line 也不改
        assert_eq!(
            jar_play_flag(Some("夸克无限#1"), "https://x/a.m3u8", false),
            "https://x/a.m3u8"
        );
    }

    /// 流地址判定：必须只看 path，不能被域名/查询串骗到
    #[test]
    fn 域名里的m3u8不算流地址() {
        // 解析接口自身的域名就带 .m3u8 —— 整体 contains 会误判，
        // 导致「解析成功」返回的其实是解析页本身，永远播不出来
        assert!(!is_stream_url("https://jx.m3u8.tv/jiexi/?url=https%3A%2F%2Fv.qq.com"));
        assert!(!is_stream_url("https://jx.m3u8.tv/jiexi/"));
    }

    /// 真正的流地址要认
    #[test]
    fn 真实的流地址能识别() {
        assert!(is_stream_url(
            "https://apd-vlive.apdcdn.tc.qq.com/a/b/c.f322157009.ts.m3u8?ver=4"
        ));
        assert!(is_stream_url("https://x.com/video/index.m3u8"));
        assert!(is_stream_url("http://x.com/a/b.mp4"));
        assert!(is_stream_url("https://x.com/a.flv"));
    }

    /// 查询串里带 m3u8 的不算（那是参数，不是自身扩展名）
    #[test]
    fn 查询串里的m3u8不算() {
        assert!(!is_stream_url("https://abc.com/player.php?u=x.m3u8"));
        assert!(!is_stream_url("https://abc.com/index.html?url=y.m3u8"));
    }

    /// 从 JSON 响应里提取流地址
    #[test]
    fn 从JSON提取流地址() {
        // 尘墨4K 的真实返回形态
        let body = r#"{"code":200,"msg":"解析成功","url":"https://apd.tc.qq.com/a/b/c.ts.m3u8?ver=4","type":"m3u8"}"#;
        let got = extract_stream_url(body).expect("应能提取");
        assert!(got.contains(".m3u8"), "提取结果应是 m3u8：{got}");

        // 嵌套形态
        let body2 = r#"{"data":{"playUrl":"https://x.com/a/index.m3u8"}}"#;
        assert!(extract_stream_url(body2).is_some());
    }

    /// 解析失败的响应不应被误判成成功
    #[test]
    fn 失败响应不提流地址() {
        assert!(extract_stream_url(r#"{"code":402,"msg":"套餐已到期"}"#).is_none());
        assert!(extract_stream_url(r#"{"code":404,"msg":"无需处理"}"#).is_none());
        // HTML 播放器页，没有任何引号包裹的流地址
        assert!(extract_stream_url("<html><body>请稍候…</body></html>").is_none());
    }
}

#[cfg(all(test, target_os = "windows"))]
mod os_build_tests {
    use super::format_os_build;

    /// 正常组合：UBR 十六进制 0x9ea = 2538，与 cmd /c ver 显示一致
    #[test]
    fn 注册表值拼出完整版本号() {
        assert_eq!(format_os_build("22000", Some("0x9ea")).as_deref(), Some("10.0.22000.2538"));
        assert_eq!(format_os_build("19045", Some("0x0CE5")).as_deref(), Some("10.0.19045.3301"));
    }

    /// UBR 缺失 / 异常时退化为三段号，不输出乱码或空串
    #[test]
    fn ubr缺失退化为三段号() {
        assert_eq!(format_os_build("22000", None).as_deref(), Some("10.0.22000"));
        assert_eq!(format_os_build("22000", Some("")).as_deref(), Some("10.0.22000"));
        assert_eq!(format_os_build("22000", Some("REG_DWORD")).as_deref(), Some("10.0.22000"));
    }

    /// build 号本身无效时整体放弃（返回 None 走空串兜底）
    #[test]
    fn 非法build号返回空() {
        assert_eq!(format_os_build("", Some("0x9ea")), None);
        assert_eq!(format_os_build("22O00", Some("0x9ea")), None);
    }

    /// 真实环境冒烟：本机注册表应能拼出 10.0.xxxxx(.yyyy)
    #[test]
    fn 本机读取版本号非空() {
        let v = super::os_build();
        assert!(v.starts_with("10.0."), "本机应读到 10.0.x，实际：{v:?}");
        assert!(v.chars().all(|c| c.is_ascii_digit() || c == '.'), "不应含非 ASCII 乱码：{v}");
    }
}
