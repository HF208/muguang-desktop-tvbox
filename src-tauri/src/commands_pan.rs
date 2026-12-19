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
            break;
        }
        // 已登录但会话未齐：再等一段，超时就按现有 cookie 收工
        let at = *authed_at.get_or_insert_with(std::time::Instant::now);
        if at.elapsed().as_millis() as u64 > READY_WAIT_MS {
            state.logger.warn(
                "pan",
                &format!("{} 会话未完全就绪，按现有 Cookie 保存（可能需重新登录）", provider.name),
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
}
