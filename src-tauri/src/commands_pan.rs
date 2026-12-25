//! 网盘登录命令：内嵌 WebView 登录 + Cookie 自动捕获。
//!
//! ## 为什么用 WebView 而不是纯 HTTP 扫码
//!
//! 纯 HTTP 扫码（WinBox 的 `qr/*.ts` 那套）要逐字节复刻各家的 CAS / passport
//! 协议，任一方改版就全废；而**网页登录**本身就是网盘官方维护的路径，
//! 用户扫码/输密码都在官方页面上完成，我们只负责：
//!
//! 1. 开一个窗口加载官方登录页；
//! 2. 等用户登完；
//! 3. 从 WebView 的 Cookie 存储里把凭据取出来（**能读 HttpOnly**，
//!    这是前端 JS 永远做不到的 —— 百度 `BDUSS` 正是 HttpOnly）。
//!
//! WinBox 自己的注释也写了这一点：「主进程的 session.cookies 能读到
//! HttpOnly Cookie，从根本上规避『扫后即过期』」。
//!
//! ## 会话齐全判定（照 WinBox 踩过的坑）
//!
//! 光有 auth cookie 不代表能调 API。实测百度：扫码后 `BDUSS`（passport 域）
//! 先下发，若立刻收工，pan 域的 `STOKEN` 还没落 → 拿到「半个会话」，
//! `api/list` 一律 `errno -6`。所以判定要等**关键字段集齐**，未齐再等一段。

use std::time::Duration;

use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

use crate::error::{Error, Result};
use crate::state::AppState;

/// 已登录但会话未齐时的额外等待上限。
const READY_WAIT_MS: u64 = 20_000;
/// 总等待上限（用户可能一直在扫码/输密码，给足时间但不无限等）。
const TOTAL_WAIT_MS: u64 = 5 * 60 * 1000;
/// 轮询间隔。
const POLL_MS: u64 = 800;

/// 各网盘「会话齐全」所必需的 Cookie 名。
///
/// 与 `pandrive::PROVIDERS[].cookie_keys`（判定「有没有登录」）不同：
/// 这里是判定「**能不能真正调 API**」。两者都满足才收工。
fn ready_cookie_names(id: &str) -> &'static [&'static str] {
    match id {
        // 百度必须同时有 BDUSS（身份）与 STOKEN（网盘会话），少一个就是半会话
        "baidu" => &["BDUSS", "STOKEN"],
        // 夸克 / UC：__pus 是设备标识、__puus 是登录态，两个都要
        "quark" | "uc" | "uctv" => &["__pus", "__puus"],
        _ => &[],
    }
}

/// 从 Cookie 列表里筛出属于目标域名的键值对。
///
/// ## 必须按域名筛
///
/// WebView 的 Cookie 存储是**全局**的：用户可能同时登录了百度和夸克，
/// 全量导出会把 A 站凭据发给 B 站 —— 既招异地登录风控，也可能直接失效。
fn collect_domain_cookies(
    cookies: &[tauri::webview::Cookie<'static>],
    domain_hint: &str,
) -> Vec<(String, String)> {
    let hint = domain_hint
        .split("://")
        .nth(1)
        .unwrap_or(domain_hint)
        .trim_end_matches('/')
        .to_ascii_lowercase();
    // 取主域末两段（pan.baidu.com → baidu.com），兼容 cookie 挂在父域的情况
    let base = {
        let parts: Vec<&str> = hint.split('.').collect();
        if parts.len() >= 2 {
            parts[parts.len() - 2..].join(".")
        } else {
            hint.clone()
        }
    };
    cookies
        .iter()
        .filter(|c| {
            let d = c.domain().unwrap_or("").trim_start_matches('.').to_ascii_lowercase();
            if d.is_empty() {
                return false;
            }
            d == hint || d == base || hint.ends_with(&format!(".{d}")) || d.ends_with(&base)
        })
        .map(|c| (c.name().to_string(), c.value().to_string()))
        .collect()
}

/// 一键登录某个网盘：开窗口 → 等登录 → 抓 Cookie → 存盘。
///
/// 前端调 `pan_login({ id })` 后会一直挂着，直到用户登完（或超时/关窗）。
#[tauri::command]
pub async fn pan_login(
    app: tauri::AppHandle,
    state: tauri::State<'_, std::sync::Arc<AppState>>,
    id: String,
) -> Result<crate::pandrive::PanStatus> {
    let Some(provider) = crate::pandrive::provider(&id) else {
        return Err(Error::BadParams(format!("不支持的网盘：{id}")));
    };

    let label = format!("pan-login-{}", provider.id);
    // 已有同名窗口先关掉（用户重复点「登录」）
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.close();
    }

    state.logger.info(
        "pan",
        &format!("打开网盘登录窗口：{}（{}）", provider.name, provider.login_url),
    );

    let url = provider
        .login_url
        .parse()
        .map_err(|e| Error::BadParams(format!("登录地址非法：{e}")))?;

    let win = WebviewWindowBuilder::new(&app, &label, WebviewUrl::External(url))
        .title(format!("登录 {} · 登录后会自动保存", provider.name))
        .inner_size(520.0, 720.0)
        .resizable(true)
        .center()
        .build()
        .map_err(|e| Error::Internal(format!("无法打开登录窗口：{e}")))?;

    let started = std::time::Instant::now();
    let mut authed_at: Option<std::time::Instant> = None;
    let mut last_cookies: Vec<(String, String)> = Vec::new();
    /**
     * ## 会话是否「齐全」过
     *
     * 网盘登录是**渐进**的：页面一打开就带着 `__pus`（设备标识）这类
     * cookie，但真正的登录态 `__puus` 要等扫码/输 password 成功才出现。
     *
     * 原来的判据只看「命中任一 auth cookie」，于是用户刚打开窗口、
     * 还没登录，20 秒后就被判定「会话未完全就绪」，然后**拿这份半截
     * cookie 覆盖掉原本完好的凭据** ——
     * 实测：夸克 2030 字符（含 `__pus __puus`）被覆盖成 1098 字符
     * （只剩 `__pus`），本来能用的登录态直接没了。
     *
     * 所以这里单独记「是否真的齐过」，只有齐过才允许落盘覆盖。
     */
    let mut ever_ready = false;

    loop {
        tokio::time::sleep(Duration::from_millis(POLL_MS)).await;

        // 用户把窗口关了 → 放弃（但不报错，返回当前状态即可）
        if app.get_webview_window(&label).is_none() {
            state
                .logger
                .info("pan", &format!("用户关闭了 {} 登录窗口", provider.name));
            break;
        }

        if started.elapsed().as_millis() as u64 > TOTAL_WAIT_MS {
            state
                .logger
                .warn("pan", &format!("{} 登录等待超时", provider.name));
            break;
        }

        let Ok(cookies) = win.cookies() else { continue };
        let pairs = collect_domain_cookies(&cookies, provider.cookie_domain);
        if pairs.is_empty() {
            continue;
        }

        // 第一层：命中任一 auth cookie → 登录成功
        let cookie_str = crate::pandrive::build_cookie_string(&pairs);
        let has_auth = provider
            .cookie_keys
            .iter()
            .any(|k| crate::pandrive::pick_key(&cookie_str, &[k]).is_some());
        if !has_auth {
            continue;
        }
        last_cookies = pairs.clone();

        // 第二层：会话是否齐全（BDUSS + STOKEN / __pus + __puus）
        let ready = {
            let need = ready_cookie_names(provider.id);
            need.is_empty()
                || need
                    .iter()
                    .all(|k| crate::pandrive::pick_key(&cookie_str, &[k]).is_some())
        };
        if ready {
            ever_ready = true;
            break;
        }
        // 摸到 auth cookie 但会话未齐：再多等一段（可能正在扫码/输密码）。
        // 超时后**不再**拿半截 cookie 覆盖旧凭据，见下面 ever_ready 分支。
        let at = *authed_at.get_or_insert_with(std::time::Instant::now);
        if at.elapsed().as_millis() as u64 > READY_WAIT_MS {
            state.logger.warn(
                "pan",
                &format!(
                    "{} 会话未完全就绪（用户可能还没登完），本次不覆盖已有凭据",
                    provider.name
                ),
            );
            break;
        }
    }

    let _ = win.close();

    // 没抓到有效凭据：返回未登录状态，让前端提示「未完成登录」
    if last_cookies.is_empty() {
        return Ok(crate::pandrive::PanStatus {
            id: provider.id,
            name: provider.name,
            hint: provider.hint,
            login_url: provider.login_url,
            logged_in: false,
            saved_at_ms: 0,
            cookie_len: 0,
        });
    }

    /**
     * ## 会话没齐过时，绝不覆盖已有凭据
     *
     * 走到这里说明抓到了 cookie，但可能只是**未登录状态的半截 cookie**
     * （见上面 `ever_ready` 的注释）。如果用户本来已经登录过、
     * 只是点了「重新登录」又中途关窗，原来的好凭据会被这份半成品顶掉。
     *
     * 正确做法：保留旧凭据，如实告诉前端「这次没拿到完整会话」。
     * 用户重新点一次并真的登完，`ever_ready` 才会为真，那时才落盘。
     */
    if !ever_ready {
        let old = state
            .config
            .prefs()
            .await
            .pan_accounts
            .get(provider.id)
            .cloned();
        if let Some(old) = old {
            if old.looks_valid(provider) {
                let n = old.cookie.matches(';').count() + 1;
                state.logger.warn(
                    "pan",
                    &format!(
                        "{} 本次未取得完整会话，保留原有凭据（{n} 项 cookie）",
                        provider.name
                    ),
                );
                return Ok(crate::pandrive::PanStatus {
                    id: provider.id,
                    name: provider.name,
                    hint: provider.hint,
                    login_url: provider.login_url,
                    logged_in: true,
                    saved_at_ms: old.saved_at_ms,
                    cookie_len: n,
                });
            }
        }
    }

    let cookie_str = crate::pandrive::build_cookie_string(&last_cookies);
    // 昵称：能拿到就填（百度有 BAIDUID 头像信息但需额外接口，这里留空不猜）
    let account = crate::pandrive::PanAccount {
        id: provider.id.to_string(),
        cookie: cookie_str,
        saved_at_ms: crate::runtime::sidecar::now_ms(),
        display_name: String::new(),
    };

    let written = state.config.save_pan_account(account.clone()).await?;
    state.logger.info(
        "pan",
        &format!(
            "{} 登录凭据已保存（{} 项 cookie{})",
            provider.name,
            last_cookies.len(),
            written
                .as_ref()
                .map(|p| format!("，已写入 {}", p.display()))
                .unwrap_or_default()
        ),
    );

    Ok(crate::pandrive::PanStatus {
        id: provider.id,
        name: provider.name,
        hint: provider.hint,
        login_url: provider.login_url,
        logged_in: account.looks_valid(provider),
        saved_at_ms: account.saved_at_ms,
        cookie_len: last_cookies.len(),
    })
}

/// 查询全部网盘登录状态。
#[tauri::command]
pub async fn pan_status(
    state: tauri::State<'_, std::sync::Arc<AppState>>,
) -> Result<Vec<crate::pandrive::PanStatus>> {
    let prefs = state.config.prefs().await;
    Ok(crate::pandrive::statuses(&prefs.pan_accounts))
}

/// 退出登录（删账号 + 删 cookie 文件）。
#[tauri::command]
pub async fn pan_logout(
    state: tauri::State<'_, std::sync::Arc<AppState>>,
    id: String,
) -> Result<()> {
    state.config.remove_pan_account(&id).await?;
    state.logger.info("pan", &format!("已退出网盘登录：{id}"));
    Ok(())
}

/// 手动重新同步 cookie 文件（例如用户手动清过临时目录）。
#[tauri::command]
pub async fn pan_sync_files(
    state: tauri::State<'_, std::sync::Arc<AppState>>,
) -> Result<usize> {
    let prefs = state.config.prefs().await;
    let n = crate::pandrive::sync_all_cookie_files(&prefs.pan_accounts);
    state
        .logger
        .info("pan", &format!("已重新同步 {n} 个网盘 cookie 文件"));
    Ok(n)
}

/// 调用网盘类源之前的「凭据就绪」自检。
///
/// ## 为什么不能只在启动时同步一次
///
/// 网盘源判断「是否已登录」的方式是**读文件**：
/// `<tmpdir>/tvbox-ext/TVBox/{quark_cookie.txt,uc_cookie.txt,baidu.txt}`。
/// 这几个文件在 `%TEMP%` 下 —— Windows 磁盘清理、重启、第三方清理工具
/// 都可能把它们删掉，而真正的登录凭据还在 `prefs.json` 里。
/// 文件一没，源就返回「还未登录夸克账号，请前往【配置中心】登录」，
/// 用户侧看到的就是「网盘站点没有内容 / 没有选集」。
///
/// 启动时已经补过一次（见 `lib.rs`），但用户可能一直开着程序：
/// 中途文件被清掉后，只有重新登录或手动点「重新同步」才会恢复。
/// 所以这里在**每次真正调用网盘源之前**再检查一遍（最多 3 次 stat，
/// 命中即返回，几微秒），把「凭据在 prefs 里就一定可用」这条保证做实。
///
/// 非网盘站点直接 return，不引入任何额外开销。
pub async fn ensure_pan_credentials(state: &std::sync::Arc<AppState>, site_key: &str) {
    let merged = state.config.merged().await;
    let Some(spec) = merged.sites.iter().find(|s| s.key == site_key) else {
        return;
    };
    let api = spec.api.to_ascii_lowercase();
    // 覆盖 csp_PanQuark / csp_PanUC / csp_PanBaidu / csp_Pan123 / csp_PanWebShare /
    // csp_PanMarket / csp_MyPanGuard / csp_MDrive … 以及自定义的全限定类名。
    let is_pan = api.contains("pan") || api.contains("drive");
    if !is_pan {
        return;
    }
    let prefs = state.config.prefs().await;
    let n = crate::pandrive::sync_missing_cookie_files(&prefs.pan_accounts);
    if n > 0 {
        state.logger.info(
            "pan",
            &format!("调用网盘源「{site_key}」前补齐 {n} 个 cookie 文件（%TEMP% 被清理后自动恢复）"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 按域名筛选只留本网盘凭据() {
        // 构造两个域的 cookie，确认不会串
        let mk = |domain: &str, name: &str, value: &str| {
            tauri::webview::Cookie::build((name.to_string(), value.to_string()))
                .domain(domain.to_string())
                .path("/".to_string())
                .build()
        };
        let cookies = vec![
            mk("pan.baidu.com", "BDUSS", "baidu-token"),
            mk("pan.quark.cn", "__puus", "quark-token"),
        ];
        let baidu = collect_domain_cookies(&cookies, "https://pan.baidu.com");
        assert_eq!(baidu.len(), 1);
        assert_eq!(baidu[0].0, "BDUSS");

        let quark = collect_domain_cookies(&cookies, "https://pan.quark.cn");
        assert_eq!(quark.len(), 1);
        assert_eq!(quark[0].0, "__puus");
    }

    #[test]
    fn 父域_cookie_也能被收进来() {
        let c = tauri::webview::Cookie::build(("BDUSS".to_string(), "v".to_string()))
            .domain("baidu.com".to_string())
            .path("/".to_string())
            .build();
        let got = collect_domain_cookies(&[c], "https://pan.baidu.com");
        assert_eq!(got.len(), 1, "挂在父域的 cookie 也必须收");
    }

    #[test]
    fn 会话齐全判据覆盖四个网盘() {
        assert_eq!(ready_cookie_names("baidu"), &["BDUSS", "STOKEN"]);
        assert_eq!(ready_cookie_names("quark"), &["__pus", "__puus"]);
        assert_eq!(ready_cookie_names("uc"), &["__pus", "__puus"]);
        assert_eq!(ready_cookie_names("uctv"), &["__pus", "__puus"]);
    }

    /// 回归：只有「设备标识」而没有「登录态」的 cookie 必须判为未就绪。
    ///
    /// 实测事故（2026-12-21）：用户点「重新登录」但没登完就超时，
    /// 夸克凭据从 2030 字符（`__pus` + `__puus`）被覆盖成 1098 字符
    /// （只剩 `__pus`），本来能用的登录态直接丢失。
    /// 这条测试锁住「半截 cookie 不算就绪」这个判据。
    #[test]
    fn 只有设备标识不算会话就绪() {
        let half = "__pus=abc; b-user-id=xyz";
        let need = ready_cookie_names("quark");
        let ready = need
            .iter()
            .all(|k| crate::pandrive::pick_key(half, &[k]).is_some());
        assert!(!ready, "缺 __puus 时不得判为就绪，否则会覆盖已有凭据");

        let full = "__pus=abc; __puus=def; b-user-id=xyz";
        let ready2 = need
            .iter()
            .all(|k| crate::pandrive::pick_key(full, &[k]).is_some());
        assert!(ready2, "两项都在才算就绪");
    }

    /// 百度同理：只有 BDUSS 缺 STOKEN 时是半会话，不能覆盖旧凭据。
    #[test]
    fn 百度缺stoken不算会话就绪() {
        let need = ready_cookie_names("baidu");
        let half = "newlogin=1; BDUSS=xx";
        assert!(
            !need
                .iter()
                .all(|k| crate::pandrive::pick_key(half, &[k]).is_some()),
            "缺 STOKEN 时不得判为就绪"
        );
        let full = "newlogin=1; BDUSS=xx; STOKEN=yy";
        assert!(need
            .iter()
            .all(|k| crate::pandrive::pick_key(full, &[k]).is_some()));
    }

    /// 保护逻辑的边界：只有「旧凭据有效」时才保留旧凭据。
    ///
    /// 否则用户遇到的是「旧凭据已失效、新登录又抓不全」的场景 ——
    /// 那种情况必须把新抓到的 cookie 写进去，不能拿一个坏的旧值
    /// 永远挡在前面（那样用户无论怎么登都恢复不了）。
    #[test]
    fn 旧凭据无效时允许写入新的() {
        let provider = crate::pandrive::provider("quark").expect("夸克必须存在");
        // 已失效的旧凭据：两项关键 cookie 都没有
        let stale = crate::pandrive::PanAccount {
            id: "quark".into(),
            cookie: "ctoken=abc; b-user-id=xyz".into(),
            saved_at_ms: 1,
            display_name: String::new(),
        };
        assert!(
            !stale.looks_valid(provider),
            "没有 __pus/__puus 的旧凭据应判为无效，从而允许被新值覆盖"
        );

        // 对比：有效旧凭据必须被保护
        let good = crate::pandrive::PanAccount {
            id: "quark".into(),
            cookie: "__pus=a; __puus=b".into(),
            saved_at_ms: 2,
            display_name: String::new(),
        };
        assert!(good.looks_valid(provider), "完整凭据应判为有效并受保护");
    }
}
