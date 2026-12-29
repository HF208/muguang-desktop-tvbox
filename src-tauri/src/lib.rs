//! 暮光 主逻辑。
//!
//! 启动顺序（顺序很关键，否则会出现"白屏"或"播放器无画面"）：
//! 1. 初始化日志 → 2. 探测 GPU → 3. 打开配置库 → 4. 创建运行时池
//! → 5. 构建窗口 → 6. 取窗口 HWND 交给播放器 → 7. 注册命令。

mod aggregate;
mod adfilter;
mod assets;
mod autoswitch;
mod builtin;
mod downloader;
mod cache;
mod commands;
mod commands_download;
mod commands_pan;
mod config;
mod danmaku;
mod douban_fallback;
mod douban_search;
mod discover;
mod doh;
mod error;
mod history;
mod live;
mod localmedia;
mod log;
mod model;
mod pandrive;
mod pan_cloud;
mod player;
mod proxy_url;
mod runtime;
mod screenshot;
mod state;
mod weather;
mod winsupport;

use std::sync::Arc;

use tauri::{Emitter, Manager};

use crate::config::ConfigStore;
use crate::log::Logger;
use crate::player::{gpu, MpvPlayer};
use crate::runtime::pool::RuntimePool;
use crate::state::AppState;

/// 应用入口。main.rs 只负责调用这里，保持薄壳。
pub fn run() {
    let logger = Logger::new();
    logger.info("boot", "暮光 正在启动");

    // ── 第 -1 步：把本进程放进「关闭即杀」的作业对象 ──
    //
    // 必须在拉起任何子进程（JVM / mpv / node / python）之前完成，
    // 否则先建出来的那些进程不会继承作业对象。
    //
    // 作用：主进程无论正常退出、崩溃还是被强杀，Windows 都会连带终止
    // 所有子进程。以前只靠「正常退出时记得杀」，一旦强杀就会留下一排
    // 300~600MB 的 java.exe，攒到 7 个（约 6.8GB）后内存被榨干，
    // 订阅加载开始 20 秒超时 —— 用户看到的就是「加载异常、很慢」。
    match winsupport::install_kill_on_close_job() {
        Ok(()) => logger.info("boot", "已启用子进程随主进程退出（作业对象）"),
        // 失败不致命：还有正常退出路径的 pool.shutdown_all() 兜底
        Err(e) => logger.warn("boot", &format!("启用作业对象失败（可忽略）：{e}")),
    }

    // ── 第 0 步：系统兼容性闸门（必须在一切之前）──
    //
    // 为什么放在最前面：WebView2 缺失时若继续建窗口，用户看到的是**白屏**或秒退，
    // 完全无法判断问题所在。必须先检测、先告知。
    // 这一步覆盖的目标机器包括 Win10 1809 LTSC 2019 / 1909 —— 它们不含 WebView2。
    let exe_root = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|x| x.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."));

    if let Err(reason) = ensure_webview2(&logger, &exe_root) {
        logger.error("boot", &reason);
        // 用原生 MessageBox（不依赖 WebView2）把原因讲清楚再退出。
        winsupport::show_fatal_dialog("暮光 无法启动", &reason);
        return;
    }

    // GPU 探测必须在建窗口前完成：mpv 参数依赖它，且探测失败要能降级。
    let gpu_profile = gpu::detect();
    logger.info(
        "boot",
        &format!(
            "显卡：{}（{}），推荐硬解 {}",
            gpu_profile.adapter,
            gpu_profile.vendor,
            gpu_profile.recommended.to_mpv()
        ),
    );

    // 数据目录：%LocalAppData%\MediaHub（per-user 安装，免 UAC，自更新不掉权限）
    let data_dir = dirs_data_dir();
    if let Err(e) = std::fs::create_dir_all(&data_dir) {
        eprintln!("无法创建数据目录 {}：{e}", data_dir.display());
    }
    logger.info("boot", &format!("数据目录：{}", data_dir.display()));
    // 日志同时落盘：出问题时用户可以直接把 app.log 发过来
    logger.set_file(data_dir.join("logs").join("app.log"));
    // 注册全局句柄：sidecar 读子进程 stderr 的路径拿不到 AppState，
    // 只能通过全局拿到 Logger。不注册的话，JVM/python/node 的报错
    // 在 GUI 版里会全部丢失（stderr 无处可去）。
    crate::log::set_global(&logger);

    let exe_root = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|x| x.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."));

    let paths = runtime::process::SidecarPaths::from_root(&exe_root);
    let mpv_path = player::mpv::locate_mpv(&exe_root);

    // 本地 HTTP 代理端口：骨架阶段固定，实际应由 Rust 起 axum 服务后回填。
    let proxy = "http://127.0.0.1:52311";

    let rt = tokio::runtime::Runtime::new().expect("创建 tokio 运行时失败");

    // 异步初始化（配置库 + 历史库 + 池）
    let (store, history, pool) = rt.block_on(async {
        let store = ConfigStore::open(data_dir.join("config"))
            .await
            .expect("打开配置库失败");
        // 挂日志：`reload_merged` 会把「合并后直播分组的规模与归属」写进 app.log。
        // 「切订阅后直播页没变」这类问题，没有这行就只能靠猜。
        //
        // 必须在 open() 之后再重建一次：open() 内部那次 reload 发生时
        // logger 还没挂上，日志会漏掉。
        store.attach_logger(logger.clone()).await;
        let _ = store.reload_merged().await;
        let history = crate::history::HistoryStore::open(&data_dir)
            .await
            .expect("打开历史库失败");
        let pool = RuntimePool::new(paths, proxy.to_string());
        // 内置豆瓣源优先注册：首页「发现」靠它，与订阅无关。
        // 必须在订阅站点之前注册，避免订阅里同 key 的站点把它顶掉
        // （内置 key 带 `__builtin_` 前缀，正常情况下不会撞）。
        let douban_ok = crate::builtin::ensure_registered(&pool, &exe_root).await;
        logger.info(
            "boot",
            if douban_ok {
                "内置豆瓣源已注册（不依赖订阅）"
            } else {
                "内置豆瓣源缺失：runtime/builtin/spider-douban.jar 未找到"
            },
        );
        // 把已有站点注册进池（惰性启动进程，不会在这里拉起 JVM）
        for s in store.merged().await.sites {
            pool.register(s).await;
        }
        (store, history, pool)
    });

    let http = Arc::new(
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .timeout(std::time::Duration::from_secs(30))
            .user_agent("Muguang/1.0")
            // 自动 DoH 域名解析：绕过本地 DNS 污染；失败自动回退系统 DNS
            .dns_resolver(Arc::new(crate::doh::DohResolver::new()))
            // TVBox 源站里大量站点用 IP 直连 + 自签名证书
            // （实测 `https://23.225.11.173:8443/...` 的海报就是这样，
            // curl 能取、WebView2 直接拦掉）。放开证书校验，
            // 否则这些源的海报/接口全部拿不到。
            .danger_accept_invalid_certs(true)
            .build()
            .expect("构造 HTTP client 失败"),
    );

    let player = MpvPlayer::new(mpv_path, gpu_profile);
    let app_state = AppState::new(
        logger.clone(),
        pool,
        store,
        history,
        player,
        http,
        exe_root.clone(),
    );

    // setup 闭包需要 'static 且会捕获 Arc，因此给它一份克隆，
    // 主线程后面还要用 app_state 做退出清理。
    let state_for_setup = app_state.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .manage(app_state.clone())
        .setup(move |app| {
            let handle = app.handle().clone();
            logger.attach(handle.clone());

            // 取主窗口 HWND 交给播放器（--wid 嵌入的前提）
            if let Some(win) = app.get_webview_window("main") {
                #[cfg(target_os = "windows")]
                {
                    if let Ok(hwnd) = win.hwnd() {
                        let raw = hwnd.0 as isize;
                        *state_for_setup.hwnd.write() = Some(raw);
                        logger.info("boot", &format!("主窗口 HWND = {raw}"));
                        let player = state_for_setup.player.clone();
                        tauri::async_runtime::spawn(async move {
                            player.set_parent(raw).await;
                            // 位置看门狗：mpv 内嵌后会被自己重铺成整窗，
                            // 盖住上下控制条，这里低频兜底纠正。
                            player.start_rect_watchdog();
                        });
                    } else {
                        logger.warn("boot", "无法获取主窗口 HWND，mpv 将无法嵌入");
                    }
                }
                // 顺序：先算几何并强制显示，再走 Tauri 的 show/unminimize。
                //
                // 为什么配置里是 visible:false：
                // Tauri 在 Windows 上把 `visible:false` 实现为「以 SW_SHOWMINIMIZED 创建」，
                // 因此窗口一出生就是 minimized 状态（IsIconic=TRUE、rect=(-32000,-32000)、
                // 237x39），此时任何 set_size/set_position 只改写「恢复后的位置」，
                // 用户仍然看不到窗口。
                // 反之若配 `visible:true`，窗口会抢在 WebView2 初始化完成前定位，
                // 同样会落在屏幕外。
                //
                // 结论：配置里用 visible:false 保证不闪白，然后在 setup 里用 Win32
                // SetWindowPlacement（同时清零 showCmd 与写入 rcNormalPosition）
                // 确定性地把窗口摆正并显示。
                apply_initial_geometry(&win, &logger, false);
                // ## 不再额外调 show()/unminimize()
                //
                // `apply_initial_geometry` 内部的 force_show_window
                // 已经用 SetWindowPlacement 把窗口设成 SW_SHOWNORMAL
                // 并摆在正确位置。这里再调 show()+unminimize() 会让
                // Windows 多做一次状态切换（最小化→正常），
                // 那正是启动时那一下闪烁。
                //
                // 现在窗口从出现的第一帧就是最终状态：正确尺寸、
                // 正确位置、已显示。启动过程没有任何中间态。
                let _ = win.set_focus();

                // 延迟兜底：WebView2 初始化期间会反复重放窗口创建参数（含 minimized）。
                // 实测：60/300/800ms 时窗口正常，1500ms 时被改回最小化（rect 变 -32000）。
                // 因此把纠正窗口拉长到 6.5 秒，覆盖 WebView2 + GPU 进程完整启动期。
                {
                    let win2 = win.clone();
                    let logger2 = logger.clone();
                    tauri::async_runtime::spawn(async move {
                        let delays: [u64; 10] =
                            [60, 300, 800, 1500, 2200, 3000, 3800, 4600, 5400, 6500];
                        for (idx, delay) in delays.into_iter().enumerate() {
                            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                            // ## 用户主动最小化后绝不能再抢回窗口
                            //
                            // 这套兜底本来只针对「WebView2 启动期把窗口改回最小化」，
                            // 但它把 IsIconic 一律当成异常强制 show —— 用户刚打开软件
                            // 就点最小化时，最多会被它弹回来 3 次（反馈「最小化还是弹回主界面」）。
                            // 前端首帧画完会调 ui_ready；一旦收到它，说明启动期已过，
                            // 此后任何最小化都是用户操作，这里直接停手。
                            if crate::state::UI_READY.load(std::sync::atomic::Ordering::SeqCst) {
                                logger2.info("boot", "前端已就绪，停止启动期窗口兜底（尊重用户最小化）");
                                break;
                            }
                            reapply_geometry(&win2, &logger2, idx + 1);
                        }
                        if !crate::state::UI_READY.load(std::sync::atomic::Ordering::SeqCst) {
                            logger2.info("boot", "窗口稳定期检查结束");
                        }
                    });
                }
            } else {
                logger.error("boot", "未找到 label=main 的窗口，界面不会显示");
            }

            logger.info("boot", "窗口已就绪");
            let _ = handle.emit("app://ready", serde_json::json!({"ok": true}));

            // ── 把已保存的网盘登录凭据重新落盘成 jar 期望的 cookie 文件 ──
            //
            // 铁律级依赖：`sun.json` 族源（木偶/快映 `csp_PanWebShare`、玩偶
            // `csp_Wogg`）的 `detailContent` 组装播放线路前会调
            // `filterCloudDiskLinks(url)`：jar 的 `merge.m.k.b()` 读
            // `<tmpdir>/tvbox-ext/TVBox/{quark_cookie.txt,uc_cookie.txt,baidu.txt}`，
            // 文件缺失 → 返回类型名（"quark"/"baidu"…）而不是 http 地址 →
            // `Pan.detailContentVodPlayFrom` 里 `startsWith("http")` 为假 → 线路被丢弃 →
            // 详情页返回 0 集（用户看到「网盘站点没有播放源和选集」）。
            //
            // 而 cookie 文件在 %TEMP% 里，Windows 磁盘清理/重启/杀软都会删；
            // prefs.json 里的登录凭据还在，但过去只有登录成功或手动点「重新同步」
            // 才写文件 —— 于是某个时刻之后所有网盘站都变成 0 集。
            // 启动时无条件从 prefs 重建一次（几毫秒，幂等），彻底断掉这个依赖链。
            {
                let cfg = state_for_setup.config.clone();
                let lg = logger.clone();
                tauri::async_runtime::spawn(async move {
                    let prefs = cfg.prefs().await;
                    let n = crate::pandrive::sync_missing_cookie_files(&prefs.pan_accounts);
                    if n > 0 {
                        lg.info(
                            "boot",
                            &format!("已从已保存账号补齐 {n} 个缺失的网盘 cookie 文件（已存在的保留由 jar 自行刷新）"),
                        );
                    }
                });
            }

            // ── 后台预热豆瓣源进程 ──
            //
            // 首页的发现页（豆瓣榜单）走 JVM 源，冷启动 2~10s。
            // 用户点进首页时如果才开始拉，就要盯着骨架屏等这么久。
            //
            // 这里在窗口显示**之后**异步预热一次（不阻塞启动线程）：
            // 等 1.2s 让 WebView 首帧先渲染完，再去拉起源进程。
            // 失败无所谓——用户真用到时会按正常路径重试。
            {
                // 共享 JVM 空闲回收：常驻的 JVM 是「装上以后很卡」的主因，
                // 必须有人负责把它们在闲置后关掉。
                crate::runtime::process::spawn_idle_reaper();

                /**
                 * ## 迁移旧版 `weather-city.txt` 里的手动城市
                 *
                 * 早期版本把用户填的城市存在 `data/weather-city.txt`，
                 * 后来天气改成「纯自动定位」时读文件的代码被删了，
                 * 但文件还留在磁盘上 —— 用户以为设置还在，其实完全没生效。
                 *
                 * 这里读出来换成坐标存进 prefs（新机制），并删掉旧文件。
                 * 只在用户还没手动设过城市时做，避免覆盖新设置。
                 */
                {
                    let cfg = state_for_setup.config.clone();
                    let http = state_for_setup.http.clone();
                    let legacy = data_dir.join("weather-city.txt");
                    let lg = logger.clone();
                    tauri::async_runtime::spawn(async move {
                        if !legacy.exists() {
                            return;
                        }
                        if cfg.prefs().await.weather_city.is_some() {
                            // 新设置优先，旧文件直接清掉
                            let _ = std::fs::remove_file(&legacy);
                            return;
                        }
                        match crate::weather::migrate_legacy_city_file(&http, &legacy).await {
                            Some(c) => {
                                match cfg.save_weather_city(Some(c.clone())).await {
                                    Ok(()) => lg.info(
                                        "weather",
                                        &format!("已迁移旧城市设置：{}", c.name),
                                    ),
                                    Err(e) => lg.warn(
                                        "weather",
                                        &format!("迁移旧城市设置失败：{e}"),
                                    ),
                                }
                            }
                            None => lg.warn(
                                "weather",
                                "旧城市文件存在但解析不到坐标，暂时保留",
                            ),
                        }
                    });
                }

                let pool = state_for_setup.pool.clone();
                let logger2 = logger.clone();
                let cfg = state_for_setup.config.clone();
                // 自动更新要完整 AppState（含 http / pool / exe_root），
                // 单独克隆一份 Arc 带进闭包
                let state_arc = state_for_setup.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                    // 自检：把合并视图的规模写进日志。
                    // 「搜索结果 0 个源」这类问题，看一眼这行就能区分
                    // 是配置没加载出来，还是作用域过滤错了。
                    let merged = cfg.merged().await;
                    let active = cfg.active_id().await;
                    let scoped = if active.is_empty() {
                        merged.sites.len()
                    } else {
                        merged.sites.iter().filter(|s| s.origin == active).count()
                    };
                    let searchable = merged.sites.iter().filter(|s| s.searchable).count();
                    logger2.info(
                        "boot",
                        &format!(
                            "自检：合并站点 {} 个（可搜 {}），当前订阅 {} 的站点 {} 个",
                            merged.sites.len(),
                            searchable,
                            if active.is_empty() { "未选择" } else { &active },
                            scoped
                        ),
                    );
                    // 预热内置豆瓣：首页「发现」第一次打开就不用等 JVM 冷启动。
                    // key 必须用内置常量——以前这里硬编码 "豆瓣"，
                    // 内置源换成 `__builtin_douban__` 之后就永远找不到，
                    // 日志里一直刷「豆瓣源预热跳过：找不到：未知源 豆瓣」，
                    // 首页首屏也就每次都要现场付冷启动成本。
                    match pool.acquire(crate::builtin::BUILTIN_DOUBAN_KEY).await {
                        Ok(_) => logger2.info("boot", "内置豆瓣源已预热"),
                        Err(e) => logger2.info("boot", &format!("内置豆瓣源预热跳过：{e}")),
                    }

                    // ## 随作者更新：先刷新到期的订阅
                    //
                    // 必须放在 JAR 补齐与站点预热**之前**：
                    // 订阅更新后 jar 地址可能变了（实测潇洒的豆瓣 jar
                    // 从 20261108 换到 20261211，旧地址直接 404），
                    // 先刷新才能拿到新的 jar 地址，后面补 jar 才有意义。
                    //
                    // 串行 + 间隔执行，不给源站添压力；失败只记日志，
                    // 不影响用户正常使用旧快照。
                    crate::commands::auto_update_due(&state_arc).await;

                    // ## 补齐缺失的 JAR
                    //
                    // 必须放在预热之前：JAR 是站点的执行引擎，没有它
                    // 后面那些 acquire 全部会失败（而且会连续失败触发熔断，
                    // 用户要等很久才能恢复）。这里先把引擎凑齐。
                    //
                    // 老用户升级上来时也会走这条：他们磁盘上的订阅没变，
                    // 但 JAR 可能因为之前「只在点重试时下载」而一直缺失。
                    crate::commands_download::ensure_jars_for_sub(&pool, &logger2).await;

                    // ★★ 2026-12-19：启动后台预转换 DEX→JAR（修「搜索不行」） ★★
                    //
                    // dex2jar 转换 1.7MB 的 dex 要 ~27 秒（实测 13:29:35→13:30:02）。
                    // 订阅在 10:43 自动更新后 jar 变成新的 dex jar（潇洒 109 站共用的
                    // 92a7c29d51ea6182），用户 13:29 搜索时才首次触发转换：
                    // 12 路并发互相竞态 → 缓存被毁；即使不竞态，40 秒搜索预算也被转换吃掉。
                    //
                    // 所以在窗口显示后、后台把已注册订阅里的 dex jar 提前转好。
                    // 只跑 dex2jar 子进程、不启动业务 JVM，几乎不占内存；转换本身由
                    // jarpipe 的全局锁串行化，不会并发抢 CPU。
                    {
                        let pool_pc = pool.clone();
                        let logger_pc = logger2.clone();
                        tauri::async_runtime::spawn(async move {
                            let paths = pool_pc.paths().clone();
                            let jvm_paths =
                                crate::runtime::jarpipe::JvmPaths::from_root(&paths.root);
                            let specs = pool_pc.all_specs().await;
                            let mut seen = std::collections::HashSet::new();
                            for spec in specs {
                                if spec.kind != crate::model::RuntimeKind::Jar
                                    || spec.jar.trim().is_empty()
                                {
                                    continue;
                                }
                                let url = spec.jar_url().to_string();
                                let Some(local) =
                                    crate::runtime::process::local_jar_path(&url, &paths)
                                else {
                                    continue;
                                };
                                if !local.exists() || !seen.insert(local.clone()) {
                                    continue;
                                }
                                let is_dex = crate::runtime::jarpipe::is_dex_jar(&local)
                                    .unwrap_or(false);
                                if !is_dex {
                                    continue;
                                }
                                let t0 = std::time::Instant::now();
                                logger_pc.info(
                                    "jar",
                                    &format!("后台预转换 {}", local.display()),
                                );
                                match crate::runtime::jarpipe::convert_dex_to_jar(
                                    &jvm_paths,
                                    &local,
                                    &logger_pc,
                                )
                                .await
                                {
                                    Ok(p) => logger_pc.info(
                                        "jar",
                                        &format!(
                                            "后台预转换完成（{:.1}s）：{}",
                                            t0.elapsed().as_secs_f64(),
                                            p.display()
                                        ),
                                    ),
                                    Err(e) => logger_pc.warn(
                                        "jar",
                                        &format!("后台预转换失败：{e}"),
                                    ),
                                }
                                // 让出：避免连续重活挤占前端渲染
                                tokio::time::sleep(std::time::Duration::from_millis(300))
                                    .await;
                            }
                        });
                    }

                    // ## 后台预热当前订阅的可搜站点
                    //
                    // 之前只 acquire 一个站点，那只拉起 JVM + 加载一个蜘蛛类。
                    // 但一次搜索要摸 84 个站点，其余 83 个的蜘蛛类没加载，
                    // 首轮搜索时 84 个源**各自现场付类加载成本**（每个几百 ms~数秒），
                    // 全挤在共享 JVM 的 24 路 WORKERS 里 → 大面积 pending、
                    // 40 秒预算烧光 → 命中 0~20 条。
                    //
                    // 现在启动后台把当前订阅里每个可搜站点都 acquire 一次：
                    // 对 JAR 源，acquire 的握手会 __warm__ 该站点的蜘蛛类
                    // （类加载 + new + init(ext) 放进实例池）。等用户第一次
                    // 搜索时，绝大多数类已在池里，只剩网络往返。
                    //
                    // ## 但并发必须收窄，否则启动就把机器拖死
                    //
                    // 实测事故：82 个可搜站点 × 并发 10，而 py/js/drpy 源
                    // **每个都要独立进程**（每个 100~500MB）。池上限又被
                    // 放宽到 48，最坏瞬间拉起几十个 node/java 进程 ——
                    // 桌面直接卡到无法操作，内存从 7.9GB 掉到不足 1GB。
                    //
                    // 现在改成：
                    // - 并发 3（只够让 JAR 源的类加载流水起来，不炸机器）
                    // - 站点之间留 400ms 间隔（让出 CPU 给前端渲染）
                    // - 只预热 JAR 源（它们共用 JVM，预热是纯赚；
                    //   py/js/drpy 每个进程只服务一个站点，预热收益小、
                    //   代价大，交给真正用到时按需启动）
                    let active_now = active.clone();
                    let mut warm_keys: Vec<String> = merged
                        .sites
                        .iter()
                        .filter(|s| s.searchable)
                        .filter(|s| s.kind == crate::model::RuntimeKind::Jar)
                        .filter(|s| active_now.is_empty() || s.origin == active_now)
                        // ## 不预热 Guard 加密壳
                        //
                        // 这类源（摸鱼儿/王二小/饭太硬/嗷呜）的核心是
                        // ARM `.so`，要靠 unidbg/dynarmic 模拟执行解密，
                        // 实测一次 `__warm__` 超过 30 秒。预热它们等于
                        // 白白占着 JVM 名额几分钟，用户搜索时反而抢不到。
                        //
                        // 让它们「首次真正用到时」再冷启动更合理。
                        .filter(|s| {
                            let p = std::path::Path::new(&s.jar);
                            !crate::runtime::runner::jar_has_guard_class(p)
                        })
                        .map(|s| s.key.clone())
                        .collect();

                    // ## 预热限量
                    //
                    // 原来会预热**当前订阅的全部 jar 站**（实测 89 个），
                    // 每个 `__warm__` 超时 30 秒，于是启动后几分钟里
                    // JVM 名额一直被预热占着，用户搜索抢不到。
                    //
                    // 现在：Guard 壳已在上面被排除，这里再限到 8 个，
                    // 并发 1。豆瓣/片单这类元数据源排最前（最常用）。
                    warm_keys.sort_by_key(|k| {
                        let l = k.to_ascii_lowercase();
                        if l.contains("douban") || l.contains("豆瓣") {
                            0
                        } else {
                            1
                        }
                    });
                    let mut warm_keys = warm_keys;
                    const WARM_LIMIT: usize = 8;
                    if warm_keys.len() > WARM_LIMIT {
                        warm_keys.truncate(WARM_LIMIT);
                    }
                    // ★★ 2026-12-19：启动后台预热**默认关闭** ★★
                    // 用户实测「打开就一直卡、卡得不能动」。根因是这里启动时
                    // 串行 acquire 8 个 JAR 站点，每个 __warm__ 最长 30 秒，
                    // 期间连续拉起 JVM（每个常驻 300~600MB），把内存和 CPU 吃满，
                    // WebView 主线程拿不到资源 → 整机卡顿。
                    // 预热本来只是「首搜快几秒」的顺手优化，代价却远大于收益；
                    // 真用到时按需启动即可。需要时可用环境变量显式打开。
                    let warm_enabled = std::env::var("MUGUANG_BOOT_WARM")
                        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                        .unwrap_or(false);
                    if warm_enabled && !warm_keys.is_empty() {
                        logger2.info(
                            "boot",
                            &format!("后台预热 {} 个 JAR 站点（并发 1，限量）", warm_keys.len()),
                        );
                        // 并发 1：预热是「顺手优化」，绝不能和用户的搜索抢
                        // JVM 名额（全局只有 4 个）。串行预热慢一点无所谓，
                        // 反正在后台跑。
                        let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
                        for key in warm_keys {
                            let sem = sem.clone();
                            let pool = pool.clone();
                            tauri::async_runtime::spawn(async move {
                                // 拿一个并发位再 acquire；失败无所谓（真用到时会重试）
                                let _permit = sem.acquire().await;
                                let _ = pool.acquire(&key).await;
                                // 让出 CPU：避免连续 acquire 把主线程挤到卡顿
                                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                            });
                        }
                    }
                });
            }

            // ── 系统托盘 ──
            // 关闭窗口只是隐藏，必须提供托盘入口让用户能重新打开与真正退出，
            // 否则用户会以为程序卡死（任务管理器里还有进程）。
            setup_tray(app, &handle).map_err(|e| {
                logger.error("boot", &format!("托盘初始化失败：{e}"));
                e
            })?;

            Ok(())
        })
        .on_window_event(|window, event| {
            match event {
                // 「关闭按钮」不退出程序，而是收到托盘：这是影音软件的惯例，
                // 用户关窗往往只是暂时不看，后台保留能让下次打开秒开（省去重启进程池与重连）。
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    let _ = window.hide();
                }
                // 窗口移动/缩放 → 通知前端重算 mpv 矩形。
                //
                // ## 为什么必须显式通知
                //
                // 前端原来只监听 `window.resize` 和 ResizeObserver，
                // 但**拖动窗口只改变屏幕位置、不改变尺寸**，两个监听都不触发。
                // 于是 mpv 子窗口停在旧的屏幕坐标上，画面和 WebView 错位，
                // 表现为「拖一下窗口，上面的标签和下面的控制条就没了」。
                //
                // `Moved` 在拖动过程中会连续触发（Windows 的 WM_MOVE），
                // 前端用 rAF 合并后再上报即可，不会造成 IPC 洪水。
                tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
                    use tauri::Emitter;
                    // ## 拖动期间**不再**在后端主动 reapply_rect
                    //
                    // 原来这里每个 WM_MOVE 都 spawn 一次 player.reapply_rect()，
                    // 而前端收到 window:geometry 后也会上报一次矩形 ——
                    // **两条链同时改 mpv 窗口位置**，且时序不确定：
                    // 后端的 rect 是上次前端上报的旧值，前端的 rect 是新值，
                    // 两者交替 SetWindowPos，mpv 就被反复重排 → 拖动时闪。
                    //
                    // 而且 mpv 是主窗口的**子窗口**，父窗口移动时 Windows 会
                    // 自动带着它走，根本不需要我们每个 WM_MOVE 都纠正一次。
                    //
                    // 现在只通知前端：前端用 rAF 合并后一次性上报，
                    // 单一来源、单一时序，不会打架。
                    let _ = window.emit("window:geometry", ());
                }
                // 窗口真正销毁（托盘菜单「退出」触发）时才回收子进程，
                // 避免 mpv / JVM 变僵尸进程。
                tauri::WindowEvent::Destroyed => {
                    let state = window.state::<Arc<AppState>>();
                    let player = state.player.clone();
                    let relay = state.relay.clone();
                    let pool = state.pool.clone();
                    tauri::async_runtime::block_on(async move {
                        player.shutdown().await;
                        relay.stop_all().await;
                        // ## JVM 也必须关
                        //
                        // 原来这里只关了 mpv 和转接服务。JVM 是独立子进程，
                        // 主进程一退出它并不会跟着走，于是每次开关应用都漏掉
                        // 一个 300~600 MB 的 java.exe。攒到 7 个（约 6.8 GB）时
                        // 内存被榨干，豆瓣类站点开始 20 秒超时，
                        // 用户看到的就是「订阅加载异常、很慢」。
                        let n = pool.shutdown_all().await;
                        if n > 0 {
                            eprintln!("[shutdown] 已回收 {n} 个运行时进程");
                        }
                    });
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::list_subscriptions,
            commands::add_subscription,
            commands::rename_subscription,
            commands::toggle_subscription,
            commands::set_sub_auto_update,
            commands::set_active_subscription,
            commands::active_subscription,
            commands::remove_subscription,
            commands::refresh_subscription,
            commands::snapshot,
            commands::ui_ready,
            commands::adfilter_get,
            commands::adfilter_set,
            commands::local_media_import,
            commands::local_media_scan,
            commands::local_playlist_list,
            commands::local_playlist_add,
            commands::local_playlist_remove,
            commands::local_playlist_clear,
            commands::pick_local_files,
            commands::pick_local_dir,
            commands::pick_live_file,
            commands::pick_local_source_files,
            commands::pick_local_source_dir,
            commands::import_local_sources,
            commands::list_local_sources,
            commands::remove_local_source,
            commands_download::download_start,
            commands_download::download_cancel,
            commands_download::download_dir,
            commands_download::download_open_dir,
            commands_download::download_list,
            commands_download::download_remove,
            commands_download::switch_candidates,
            commands_download::screenshot_capture,
            commands_download::screenshot_open_dir,
            // 网盘账号：一键登录 + Cookie 自动保存（UC / UC TV / 夸克 / 百度）
            commands_pan::pan_login,
            commands_pan::pan_status,
            commands_pan::pan_logout,
            commands_pan::pan_sync_files,
            commands_download::subs_jar_status,
            commands_download::subs_jar_fetch,
            commands::discover_feed,
        commands::weather_now,
        commands::weather_relocate,
        commands::weather_search_city,
        commands::weather_set_city,
            commands::weather_city,
            commands::fetch_image,
            commands::search,
            commands::site_home,
            commands::site_category,
            commands::detail,
            commands::play,
            commands::live_groups,
            commands::live_resolve,
            commands::list_live_sources,
            commands::add_live_source,
            commands::refresh_live_source,
            commands::refresh_all_live_sources,
            commands::rename_live_source,
            commands::toggle_live_source,
            commands::remove_live_source,
            commands::probe_sub_lives,
            commands::probe,
            commands::epg,
            commands::epg_now,
            commands::epg_load,
            commands::epg_status,
            commands::resolve_play_url,
            commands::resolve_by_api,
            commands::proxy_route,
            commands::official_stream,
            commands::asset_status,
            commands::asset_install_mpv,
            commands::history_recent,
            commands::history_get,
            commands::history_record,
            commands::history_remove,
            commands::history_clear,
            commands::search_aggregate,
            commands::set_multicast_interface,
            commands::list_interfaces,
            commands::player_open,
            commands::player_command,
            commands::player_state,
            commands::player_set_rect,
            commands::cursor_pos,
            commands::set_window_fullscreen,
            commands::get_window_fullscreen,
            commands::window_minimize,
            commands::player_hw_mode,
            commands::runtime_logs,
            commands::runtime_stats,
            commands::diag_report,
            commands::check_update,
            commands::open_external,
            commands::open_in_webview,
            commands::ping_site,
            commands::ui_log,
            commands::danmaku_search,
            commands::danmaku_fetch,
            commands::prepare_jar_sites,
            commands::jar_site_status,
        ])
        .run(tauri::generate_context!())
        .expect("暮光 启动失败");

    // run() 返回意味着应用退出，回收资源
    rt.block_on(async {
        app_state.player.shutdown().await;
        app_state.relay.stop_all().await;
        // 兜底：正常路径已在窗口销毁/托盘退出时关过，
        // 这里是最后一道保险，避免漏掉任何一个 JVM。
        app_state.pool.shutdown_all().await;
        // 猫爪 JS 插件是独立 Node 服务进程，不随站点实例一起释放，这里统一回收。
        crate::runtime::catpaw::manager().shutdown_all();
    });
}

/// 初始化系统托盘：图标 + 左键单击恢复窗口 + 右键菜单（打开主界面 / 播放暂停 / 退出）。
///
/// 这里的每一处失败都必须可降级：托盘建不起来时程序仍要能正常用，
/// 只是"关闭即隐藏"会让用户找不到窗口。因此失败时必须把 close 行为改回"真退出"，
/// 否则用户点 X 后窗口消失、托盘又没有图标，程序就变成幽灵进程了。
fn setup_tray(app: &tauri::App, handle: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let open_item = MenuItem::with_id(handle, "open", "打开主界面", true, None::<&str>)?;
    let pause_item = MenuItem::with_id(handle, "toggle", "播放 / 暂停", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(handle, "quit", "退出暮光", true, None::<&str>)?;
    let menu = Menu::with_items(handle, &[&open_item, &pause_item, &quit_item])?;

    let mut builder = TrayIconBuilder::with_id("main-tray")
        .tooltip("暮光影音聚合中心")
        .menu(&menu)
        // 左键点击不弹菜单，改为直接唤起窗口（Windows 用户习惯）
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main_window(app),
            "toggle" => {
                let state = app.state::<Arc<AppState>>();
                let player = state.player.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = player.command("toggle", None).await;
                });
            }
            "quit" => {
                // 真正退出：先回收子进程，再退出事件循环
                let state = app.state::<Arc<AppState>>();
                let player = state.player.clone();
                let relay = state.relay.clone();
                let pool = state.pool.clone();
                tauri::async_runtime::block_on(async move {
                    player.shutdown().await;
                    relay.stop_all().await;
                    // 同上：JVM 不会随主进程退出，必须显式关掉
                    pool.shutdown_all().await;
                });
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // 左键单击 / 双击都唤起窗口
            if let TrayIconEvent::Click { button, button_state, .. } = event {
                if button == MouseButton::Left && button_state == MouseButtonState::Up {
                    show_main_window(tray.app_handle());
                }
            }
        });

    // 用编译期嵌入的图标（与 exe / 快捷方式同一张），避免运行时找不到文件。
    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder.build(app)?;
    Ok(())
}

/// 从托盘唤起主窗口：unminimize + show + focus。
fn show_main_window(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

/// 系统兼容性闸门：确认 WebView2 可用，必要时尝试静默安装。
///
/// 返回值语义：
/// - `Ok(())`  → 可以继续启动
/// - `Err(文案)` → 必须中止，文案会直接显示在原生对话框里
///
/// 处理顺序（尽量让用户不用动手）：
/// 1. 系统版本低于 1809 → 直接拒绝（WebView2 已不支持）
/// 2. 已装 WebView2 → 通过
/// 3. 未装但有随包安装器 → 静默安装，成功则通过
/// 4. 未装且无安装器 → 返回详细指引文案（含在线/离线两条路）
fn ensure_webview2(logger: &Arc<Logger>, exe_root: &std::path::Path) -> Result<(), String> {
    let env = winsupport::WinEnv::detect();
    logger.info("boot", &format!("系统环境：{}", env.describe()));

    if !env.meets_minimum() {
        return Err(format!(
            "暮光 需要 Windows 10 1809（build 17763）或更高版本。\n\n\
             当前系统：{}（build {}）\n\n\
             WebView2 已不再支持更早的系统，暮光 无法运行。",
            env.product, env.build
        ));
    }

    if env.webview2.is_some() {
        if env.needs_legacy_support {
            logger.info(
                "boot",
                "检测到较旧系统（1809/1909/LTSC），WebView2 已存在，继续启动",
            );
        }
        return Ok(());
    }

    // 未安装：先尝试随包安装器
    logger.warn("boot", "未检测到 WebView2，尝试静默安装…");
    match winsupport::try_install_webview2(exe_root) {
        Ok(version) => {
            logger.info("boot", &format!("WebView2 静默安装成功：{version}"));
            Ok(())
        }
        Err(e) => {
            logger.error("boot", &format!("WebView2 自动安装失败：{e}"));
            Err(winsupport::webview2_missing_message(&env))
        }
    }
}

/// 读取窗口当前外框矩形（x, y, w, h），用于判断是否已接近目标位置。
#[cfg(target_os = "windows")]
fn current_window_rect(hwnd: isize) -> (i32, i32, i32, i32) {
    #[link(name = "user32")]
    extern "system" {
        fn GetWindowRect(hwnd: isize, rect: *mut R) -> i32;
    }
    #[repr(C)]
    struct R {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    unsafe {
        let mut r = R { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(hwnd, &mut r) == 0 {
            return (0, 0, 0, 0);
        }
        (r.left, r.top, r.right - r.left, r.bottom - r.top)
    }
}

/// 读取当前 HWND 的关键状态，用于日志诊断。
#[cfg(target_os = "windows")]
fn win32_window_state(hwnd: isize) -> String {
    #[link(name = "user32")]
    extern "system" {
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
        fn IsZoomed(hwnd: isize) -> i32;
        fn GetWindowRect(hwnd: isize, rect: *mut WinRect) -> i32;
        fn GetWindowPlacement(hwnd: isize, placement: *mut WindowPlacement) -> i32;
    }
    #[repr(C)]
    struct Point2 {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct WinRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct WindowPlacement {
        length: u32,
        flags: u32,
        show_cmd: u32,
        pt_min: Point2,
        pt_max: Point2,
        rc_normal: WinRect,
    }
    unsafe {
        let mut r = WinRect { left: 0, top: 0, right: 0, bottom: 0 };
        GetWindowRect(hwnd, &mut r);
        let mut wp = WindowPlacement {
            length: std::mem::size_of::<WindowPlacement>() as u32,
            flags: 0,
            show_cmd: 0,
            pt_min: Point2 { x: 0, y: 0 },
            pt_max: Point2 { x: 0, y: 0 },
            rc_normal: WinRect { left: 0, top: 0, right: 0, bottom: 0 },
        };
        GetWindowPlacement(hwnd, &mut wp);
        format!(
            "vis={} icon={} zoom={} showCmd={} rect=({},{}) {}x{}",
            IsWindowVisible(hwnd),
            IsIconic(hwnd),
            IsZoomed(hwnd),
            wp.show_cmd,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top
        )
    }
}

#[cfg(not(target_os = "windows"))]
fn current_window_rect(_hwnd: isize) -> (i32, i32, i32, i32) {
    (0, 0, 0, 0)
}

#[cfg(not(target_os = "windows"))]
fn win32_window_state(_hwnd: isize) -> String {
    String::from("n/a")
}

/// 按当前监视器的可用工作区计算初始位置与尺寸，然后应用。
///
/// 设计要点：
/// - 尺寸取「工作区的 88%」，并夹在配置的 minWidth/minHeight 与工作区之间，
///   这样在 1366x768 小屏笔记本上不会超出屏幕，在 4K 上也不会小得离谱。
/// - 位置用工作区左上角偏移 + 居中，避免任务栏遮挡。
/// - 所有失败都只记日志，不阻断启动（宁可窗口位置不理想，也要能启动）。
fn apply_initial_geometry(win: &tauri::WebviewWindow, logger: &Arc<Logger>, show: bool) {
    let scale = win.scale_factor().unwrap_or(1.0);
    let monitor = match win.current_monitor() {
        Ok(Some(m)) => m,
        _ => {
            logger.warn("boot", "无法获取当前监视器，使用默认尺寸");
            let _ = win.set_size(tauri::LogicalSize::new(1440.0, 860.0));
            let _ = win.center();
            return;
        }
    };

    // 物理像素 → 逻辑像素，避免高 DPI 下尺寸被放大到超出屏幕。
    let wa = monitor.work_area();
    let wa_x = wa.position.x as f64 / scale;
    let wa_y = wa.position.y as f64 / scale;
    let wa_w = wa.size.width as f64 / scale;
    let wa_h = wa.size.height as f64 / scale;

    // 目标 88%，但不小于最小尺寸，不大于工作区。
    // 注意留出边距：窗口带边框，SetWindowPos 设置的是「含边框」的外框尺寸，
    // 若直接用工作区尺寸会超出屏幕（实测 1920 宽的屏上出现 1936 宽的窗口）。
    const FRAME_MARGIN: f64 = 24.0;
    let max_w = (wa_w - FRAME_MARGIN).max(400.0);
    let max_h = (wa_h - FRAME_MARGIN).max(300.0);

    let mut w = (wa_w * 0.88).clamp(1100.0_f64.min(max_w), max_w);
    let mut h = (wa_h * 0.88).clamp(680.0_f64.min(max_h), max_h);
    // 保底：极端小屏（如 1024x600）下允许突破最小尺寸，否则窗口会超出屏幕。
    if wa_w < 1100.0 {
        w = max_w;
    }
    if wa_h < 680.0 {
        h = max_h;
    }

    let x = wa_x + (wa_w - w) / 2.0;
    let y = wa_y + (wa_h - h) / 2.0;

    // ## 位置已经接近目标 → 完全不搬动窗口
    //
    // 闪屏的直接来源就是这个跳变：窗口先按配置（center:true + 1690x908）
    // 出现在屏幕中间，随后我们再用 SetWindowPlacement 把它挪到
    // 「工作区 88% 居中」的目标矩形 —— 用户看到窗口**动了一下**。
    //
    // 配置尺寸现在已按目标值设定，两者差距通常只有几十像素，
    // 肉眼看不出居中偏差。所以差距在 60px 以内时直接跳过搬动：
    // 窗口从出现到稳定纹丝不动，闪屏消失。
    // 差距大（比如非 1080p 屏幕、多显示器）才真的去纠正位置。
    if let Ok(hwnd) = win.hwnd() {
        let raw = hwnd.0 as isize;
        // 注意返回值顺序是 (x, y, w, h)
        let (cx, cy, cw, ch) = current_window_rect(raw);
        let tw = (w * scale).round() as i32;
        let th = (h * scale).round() as i32;
        let tx = (x * scale).round() as i32;
        let ty = (y * scale).round() as i32;
        const TOL: i32 = 60;
        let close = (cw - tw).abs() <= TOL
            && (ch - th).abs() <= TOL
            && (cx - tx).abs() <= TOL
            && (cy - ty).abs() <= TOL;
        if close {
            logger.info(
                "boot",
                &format!(
                    "窗口位置已接近目标（当前 {cw}x{ch}@({cx},{cy})，目标 {tw}x{th}@({tx},{ty})），跳过搬动以避免闪屏"
                ),
            );
            return;
        }
    }

    if let Ok(hwnd) = win.hwnd() {
        let raw = hwnd.0 as isize;
        let before = win32_window_state(raw);
        force_show_window(
            raw,
            (w * scale).round() as i32,
            (h * scale).round() as i32,
            (x * scale).round() as i32,
            (y * scale).round() as i32,
            show,
        );
        let after = win32_window_state(raw);
        logger.info(
            "boot",
            &format!("Win32 窗口状态：{before} → {after}"),
        );
    } else {
        logger.warn("boot", "拿不到 HWND，无法执行 Win32 兜底");
    }

    logger.info(
        "boot",
        &format!(
            "窗口几何：{w:.0}x{h:.0} @ ({x:.0},{y:.0})  工作区 {wa_w:.0}x{wa_h:.0} 缩放 {scale:.2}"
        ),
    );
}

/// 用 Win32 兜底清除「最小化」状态并强制把窗口放到指定矩形。
///
/// 为什么需要这层兜底：Tauri 的 `unminimize()` 内部走 `ShowWindow(SW_RESTORE)`，
/// 但在窗口尚未完成首帧绘制时（WebView2 初始化中）该调用会被随后的 WM_SIZE 处理覆盖。
/// 更彻底的做法是 `SetWindowPlacement`——它同时改写 `showCmd` 与 `rcNormalPosition`，
/// 是唯一能确定性地把「最小化残留状态」清零的 API。
#[cfg(target_os = "windows")]
fn force_show_window(hwnd: isize, w: i32, h: i32, x: i32, y: i32, show: bool) {
    #[link(name = "user32")]
    extern "system" {
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
        fn IsZoomed(hwnd: isize) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn GetWindowPlacement(hwnd: isize, placement: *mut WindowPlacement) -> i32;
        fn SetWindowPlacement(hwnd: isize, placement: *const WindowPlacement) -> i32;
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct WinRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct WindowPlacement {
        length: u32,
        flags: u32,
        show_cmd: u32,
        pt_min: Point,
        pt_max: Point,
        rc_normal: WinRect,
    }

    const SW_SHOWNORMAL: i32 = 1;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_SHOWWINDOW: u32 = 0x0040;
    // SW_HIDE：只定位不显示（首帧就绪后才由外面 show）
    const SW_HIDE: i32 = 0;
    const SW_SHOWMINIMIZED: i32 = 2;
    const SW_SHOWNOACTIVATE: i32 = 4;

    unsafe {
        // 第一步：SetWindowPlacement 清零最小化/最大化状态，同时写入「恢复后的矩形」。
        // 这是解决"窗口永远停在 minimized"的关键——只调 ShowWindow 不够，
        // 因为 showCmd 字段仍残留 SW_SHOWMINIMIZED，下次任何 WM_SIZE 都会重新应用它。
        let mut wp = WindowPlacement {
            length: std::mem::size_of::<WindowPlacement>() as u32,
            flags: 0,
            // show=false 时**不改**显示状态：窗口已经是 visible:true 创建的，
            // 若这里写 SW_HIDE 会把刚出现的窗口又藏起来（实测 vis=1 → vis=0）。
            // 只沿用它当前的 show_cmd。
            show_cmd: if show { SW_SHOWNORMAL as u32 } else { SW_SHOWMINIMIZED as u32 },
            pt_min: Point { x: -32000, y: -32000 },
            pt_max: Point { x: -32000, y: -32000 },
            rc_normal: WinRect {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
        };
        if GetWindowPlacement(hwnd, &mut wp) == 0 {
            wp.length = std::mem::size_of::<WindowPlacement>() as u32;
        }
        if show {
            wp.show_cmd = SW_SHOWNORMAL as u32;
        }
        wp.rc_normal = WinRect {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        SetWindowPlacement(hwnd, &wp);

        // 第二步：ShowWindow 让它真正显示出来。
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_SHOWNORMAL);
        }
        if IsZoomed(hwnd) != 0 {
            ShowWindow(hwnd, SW_SHOWNORMAL);
        }

        // 第三步：SetWindowPos 精确落到目标矩形（SetWindowPlacement 有时会被 WM_DPICHANGED 微调）。
        SetWindowPos(
            hwnd,
            0,
            x,
            y,
            w,
            h,
            // 只有需要显示时才带 SHOWWINDOW 标志；
            // 否则会强制显示，与 visible:true 叠加造成二次闪烁
            SWP_NOZORDER | SWP_NOACTIVATE | if show { SWP_SHOWWINDOW } else { 0 },
        );
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(not(target_os = "windows"))]
fn force_show_window(_hwnd: isize, _w: i32, _h: i32, _x: i32, _y: i32, _show: bool) {}

/// 延迟兜底：WebView2 初始化完成后会重新套用窗口创建参数，
/// 把已经摆正的窗口改回「最小化 + 屏幕外」。这里在不同时间点重复强制纠正。
///
/// 只在窗口确实异常（最小化/屏幕外/尺寸过小）时才动手，
/// 避免用户已经手动拖动窗口后又被拉回原处。
fn reapply_geometry(win: &tauri::WebviewWindow, logger: &Arc<Logger>, attempt: usize) {
    #[cfg(target_os = "windows")]
    {
        let Ok(hwnd) = win.hwnd() else { return };
        let raw = hwnd.0 as isize;

        let st = win32_window_state(raw);
        logger.info("boot", &format!("兜底 #{attempt} 检查：{st}"));

        let bad = window_is_broken(raw);
        if !bad {
            return;
        }
        logger.warn("boot", &format!("兜底 #{attempt}：窗口状态异常，强制纠正"));

        let (w2, h2, x2, y2) = compute_target_geometry(win);
        force_show_window(raw, w2, h2, x2, y2, true);
        logger.info(
            "boot",
            &format!("兜底 #{attempt} 纠正后：{}", win32_window_state(raw)),
        );
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (win, logger, attempt);
    }
}

/// 判断窗口是否处于需要纠正的状态。
#[cfg(target_os = "windows")]
fn window_is_broken(hwnd: isize) -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn IsIconic(hwnd: isize) -> i32;
        fn GetWindowRect(hwnd: isize, rect: *mut WinRect) -> i32;
    }
    #[repr(C)]
    struct WinRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    unsafe {
        let mut r = WinRect { left: 0, top: 0, right: 0, bottom: 0 };
        GetWindowRect(hwnd, &mut r);
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        IsIconic(hwnd) != 0
            || r.left <= -30000
            || r.top <= -30000
            || w < 400
            || h < 300
    }
}

/// 计算目标几何（物理像素）。工作区留出边距，避免窗口超出屏幕。
fn compute_target_geometry(win: &tauri::WebviewWindow) -> (i32, i32, i32, i32) {
    let scale = win.scale_factor().unwrap_or(1.0);
    match win.current_monitor() {
        Ok(Some(m)) => {
            let wa = m.work_area();
            let wa_x = wa.position.x as f64 / scale;
            let wa_y = wa.position.y as f64 / scale;
            let wa_w = wa.size.width as f64 / scale;
            let wa_h = wa.size.height as f64 / scale;
            const MARGIN: f64 = 24.0;
            let max_w = (wa_w - MARGIN).max(400.0);
            let max_h = (wa_h - MARGIN).max(300.0);
            let cw = (wa_w * 0.88).clamp(1100.0_f64.min(max_w), max_w);
            let ch = (wa_h * 0.88).clamp(680.0_f64.min(max_h), max_h);
            (
                (cw * scale).round() as i32,
                (ch * scale).round() as i32,
                ((wa_x + (wa_w - cw) / 2.0) * scale).round() as i32,
                ((wa_y + (wa_h - ch) / 2.0) * scale).round() as i32,
            )
        }
        _ => (
            (1690.0 * scale) as i32,
            (908.0 * scale) as i32,
            (115.0 * scale) as i32,
            (62.0 * scale) as i32,
        ),
    }
}

fn dirs_data_dir() -> std::path::PathBuf {
    // 便携版优先：exe 同级有 portable.txt 就把数据放旁边
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("portable.txt").exists() {
                return dir.join("data");
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            return std::path::PathBuf::from(local).join("MediaHub");
        }
    }
    std::path::PathBuf::from("data")
}

// ───────────────────────── 测试辅助 ─────────────────────────
// 集成测试（tests/）只能访问 crate 的 pub 接口，但解析器在私有模块里。
// 这里提供薄转发，仅用于验证真实订阅样本，不含业务逻辑。

/// 用原始字节走完整解析链路（供集成测试使用）。
pub fn parse_bytes_for_test(
    bytes: &[u8],
    hint_url: &str,
    origin: &str,
) -> crate::error::Result<(crate::config::ParsedConfig, crate::model::SubFormat, Vec<String>)> {
    crate::config::parse_bytes(bytes, hint_url, origin, None)
}

/// 剥离 JSON 注释（供集成测试使用）。
pub fn strip_json_comments_for_test(s: &str) -> String {
    crate::config::strip_json_comments(s)
}
