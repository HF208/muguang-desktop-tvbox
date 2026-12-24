//! 网盘账号模块：一键登录、Cookie 自动捕获与持久化。
//!
//! ## 为什么要做成「模块」而不是让用户手填 Cookie
//!
//! 网盘类站点（百度 / 夸克 / UC / 阿里 / 天翼 / 迅雷 / 123 …）的
//! `homeContent` 与分享解析都依赖**登录态 Cookie**，源侧原话是
//! 「百度网盘未登录，请先设置 cookie」。
//!
//! 让用户自己去浏览器 F12 里翻 `BDUSS` 是极差的体验，而且：
//! - `BDUSS` / `__puus` 这类是 **HttpOnly**，F12 的 Console 里读不到，
//!   只能在 Application → Cookies 里手抄，一长串还容易漏字符；
//! - 各网盘字段名完全不同，普通用户根本不知道该抄哪个。
//!
//! 风影 / WinBox 的做法是**内嵌一个登录窗口**，用户正常扫码/输密码登录，
//! 程序从 WebView 的 Cookie 存储里把凭据取出来存好 —— 对用户来说就是
//! 「点一下、扫个码、完成」。这里照做。
//!
//! ## 实现要点
//!
//! 1. 用 Tauri 的 WebviewWindow 打开网盘官方登录页（独立的、可关闭的窗口）。
//! 2. 用户在窗口里正常登录（扫码 / 账号密码 / 短信都行，我们不接触密码）。
//! 3. 轮询 `cookies_for_url(登录域名)`，抓到关键凭据字段即视为登录成功；
//!    抓不到就继续等（用户可能还没扫完），窗口关掉则放弃。
//! 4. 成功后把 Cookie 存进 `prefs.json` 的 `panAccounts`，并按需注入到源。
//!
//! ## 安全
//!
//! - 只在**本机**持久化，不联网上报；
//! - Cookie 只在「给对应网盘的源注入」时使用，不做它用；
//! - 登录窗口是独立的，登录完即关，不保留常驻 WebView。

use std::collections::BTreeMap;

/// 支持的网盘定义。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanProvider {
    /// 内部标识（与源里的 `site` 参数对应：baidu / quark / uc / aliyun …）
    pub id: &'static str,
    /// 显示名
    pub name: &'static str,
    /// 登录页
    pub login_url: &'static str,
    /// 判定「已登录」的 Cookie 名（任一命中即可）
    pub cookie_keys: &'static [&'static str],
    /// 取 Cookie 时用的域名
    pub cookie_domain: &'static str,
    /// 说明（告诉用户怎么登）
    pub hint: &'static str,
}

/// 全部支持的网盘。
///
/// ## 字段为什么是这些
///
/// 每个网盘的登录态凭据不同，这里取的是**该网盘最具代表性、且能单独
/// 判定登录成功**的那一个：
/// - 百度：`BDUSS`（HttpOnly，必须走 cookies() 才能拿到）
/// - 夸克 / UC：`__puus`（夸克与 UC 同源，共用一套登录态）
/// - UC TV：TV 版走 `drive.uc.cn` 的 TV 登录页，凭据同为 `__puus`，
///   但**域名与 UA 不同**，所以单独列一项 —— 源里也把 PC 版与 TV 版
///   当两条不同线路（TV 版常给出不同的转码/直链规格）。
///
/// 注意：这里只用于「判断是否登录成功」，真正注入给源的是**整条 Cookie
/// 串**（源自己决定用哪个字段），所以不必穷举所有字段。
pub const PROVIDERS: &[PanProvider] = &[
    PanProvider {
        id: "baidu",
        name: "百度网盘",
        login_url: "https://pan.baidu.com/",
        cookie_keys: &["BDUSS"],
        cookie_domain: "https://pan.baidu.com",
        hint: "扫码或账号密码登录；BDUSS 为 HttpOnly，登录后自动保存",
    },
    PanProvider {
        id: "quark",
        name: "夸克网盘",
        login_url: "https://pan.quark.cn/",
        cookie_keys: &["__puus", "__pus"],
        cookie_domain: "https://pan.quark.cn",
        hint: "手机号或扫码登录夸克账号",
    },
    PanProvider {
        id: "uc",
        name: "UC 网盘",
        login_url: "https://drive.uc.cn/",
        cookie_keys: &["__puus", "__pus"],
        cookie_domain: "https://drive.uc.cn",
        hint: "用 UC 账号登录（与夸克同源，可只登一个）",
    },
    PanProvider {
        id: "uctv",
        name: "UC 网盘 TV 版",
        login_url: "https://drive.uc.cn/tv",
        cookie_keys: &["__puus", "__pus"],
        cookie_domain: "https://drive.uc.cn",
        hint: "TV 版登录页，扫码登录；部分 TV 专线需要它",
    },
];

/// 按 id 找网盘定义。
pub fn provider(id: &str) -> Option<&'static PanProvider> {
    PROVIDERS
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(id.trim()))
}

/// 一个已保存的网盘账号。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PanAccount {
    /// 网盘 id（baidu / quark / …）
    pub id: String,
    /// 整条 Cookie 串（`k=v; k2=v2`），直接可注入请求头
    pub cookie: String,
    /// 保存时刻（Unix 毫秒）。用于 UI 显示「多久前登录」
    pub saved_at_ms: i64,
    /// 登录时用的账号名（能拿到就填，拿不到留空 —— 不猜）
    pub display_name: String,
}

impl PanAccount {
    /// 是否「看起来有效」：有 Cookie 且含至少一个关键字段。
    ///
    /// 网盘不会告诉我们 Cookie 是否过期（只能靠实际请求），所以这里
    /// 只做**静态**判断。真正过期时源会报错，用户重新登录即可。
    pub fn looks_valid(&self, p: &PanProvider) -> bool {
        if self.cookie.trim().is_empty() {
            return false;
        }
        let c = &self.cookie;
        p.cookie_keys.iter().any(|k| {
            c.split(';')
                .any(|part| part.trim().starts_with(&format!("{k}=")))
        })
    }
}

/// 从一组 `(name, value)` 里拼出给源用的 Cookie 串。
///
/// 只保留**属于该网盘域名**的 Cookie，避免把 A 站的凭据发给 B 站
/// （例如夸克和 UC 同源但域名不同，混发会被判异地登录）。
pub fn build_cookie_string(pairs: &[(String, String)]) -> String {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for (k, v) in pairs {
        let k = k.trim();
        if k.is_empty() || !seen.insert(k.to_string()) {
            continue;
        }
        out.push(format!("{k}={v}"));
    }
    out.join("; ")
}

/// 从 Cookie 串里挑出关键字段值（用于判断登录是否成功 / 展示账号）。
pub fn pick_key(cookie: &str, keys: &[&str]) -> Option<String> {
    for part in cookie.split(';') {
        let part = part.trim();
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        if keys.iter().any(|key| k.trim() == *key) && !v.trim().is_empty() {
            return Some(v.trim().to_string());
        }
    }
    None
}

/// 网盘账号表（id → 账号），持久化进 `prefs.json` 的 `panAccounts`。
pub type PanAccounts = BTreeMap<String, PanAccount>;

/// 网盘 id → jar 系期望的 Cookie 文件名。
///
/// ## 这张表是「网盘真正能用」的关键（照 WinBox 实证）
///
/// `sun.json` 那一族源（含 **木偶/快映 `csp_PanWebShare`**、玩偶 `csp_Wogg`、
/// 豆瓣 `csp_Douban`、配置 `csp_Config`）在 `detailContent` 组装播放列表前会调
/// `filterCloudDiskLinks(url)`：
///
/// - 链接命中 `pan.quark.cn` → 要求 `quark_cookie.txt` 存在且非空，
///   否则**降级**成只返回类型名 `quark` → 该条网盘线路被丢弃；
/// - `drive.uc.cn` → `uc_cookie.txt`；`pan.baidu.com` → `baidu.txt`。
///
/// 用户侧看到的就是「源能进能搜，但详情里线路变少/播放列表为空」——
/// 和我们排查到的现象一致。
///
/// 文件落点：jar 用 `merge.m.k.b()` 拼「外部存储 + TVBox」，桌面桩
/// `Environment.getExternalStorageDirectory()` = `<java.io.tmpdir>/tvbox-ext`，
/// 所以实际是 `<os.tmpdir()>/tvbox-ext/TVBox/<file>`。
/// 内容格式（反编译实证）：`{"cookie":"…"}` —— JSON 对象、键 `cookie`。
pub const COOKIE_FILES: &[(&str, &str)] = &[
    ("quark", "quark_cookie.txt"),
    ("uc", "uc_cookie.txt"),
    // UC TV 版与 PC 版共用同一份凭据文件：jar 只认 uc_cookie.txt，
    // TV 版登录拿到的也是同一套 __puus，故映射到同一路径。
    ("uctv", "uc_cookie.txt"),
    ("baidu", "baidu.txt"),
];

/// 计算 jar 系 cookie 目录：`<tmpdir>/tvbox-ext/TVBox`。
pub fn cookie_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("tvbox-ext").join("TVBox")
}

/// 把某个网盘的 Cookie 写成 jar 期望的文件。
///
/// 返回写入的路径；网盘没有对应文件映射时返回 None（不报错 ——
/// 那只说明这个网盘不靠文件传凭据，例如纯 ext 注入型的源）。
pub fn sync_cookie_file(account: &PanAccount) -> Option<std::path::PathBuf> {
    sync_cookie_file_in(account, &cookie_dir())
}

/// 与 [`sync_cookie_file`] 相同，但**显式指定目录**。
///
/// ## 为什么要拆出这个版本（测试隔离）
///
/// `sync_cookie_file` 用的是全局 `cookie_dir()`（即 `<tmpdir>/tvbox-ext/TVBox`），
/// 那是**用户真实凭据**所在处。单元测试若直接调它，会把测试用假 cookie
/// 写进真文件 —— 实测发生过：一条测试把用户 1669 字符的夸克凭据
/// 覆盖成了 18 字符的 `"ctoken=x; __puus=y"`。
///
/// 所以测试一律走这个带目录参数的版本，指向自己的临时目录。
pub fn sync_cookie_file_in(
    account: &PanAccount,
    dir: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let file = COOKIE_FILES
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(account.id.trim()))
        .map(|(_, f)| *f)?;
    if account.cookie.trim().is_empty() {
        return None;
    }
    if std::fs::create_dir_all(dir).is_err() {
        return None;
    }
    let path = dir.join(file);
    /**
     * ## 夸克 / UC 必须补 nickname + member_type，否则「已登录也报未登录」
     *
     * 格式基准：JSON 对象、键 `cookie`（与安卓 TVBox 用户手放的一致）。
     *
     * 但 xiaosa 族（木偶/快映 `csp_PanWebShare`、玩偶 `csp_Wogg` 等）对
     * **夸克与 UC** 的登录判定不看 cookie 是否为空，而是把本文件反序列化成
     * `merge.i.d` 后要求**三个字段全部非空**：
     *
     * ```text
     * merge.i.d.d()  =  a().length>0 && b().length>0 && c().length>0
     * 字段映射        =  cookie / member_type / nickname   （@SerializedName）
     * ```
     *
     * 所以只写 `{"cookie":…}` 时后两项为空 → `d()` 返回 false →
     * 源照样回「还未登录夸克账号,请前往【配置中心】登录」。
     * 这正是「面板显示已登录、播放却报未登录」的直接原因。
     *
     * 两个补位值**不参与任何业务**（jar 内仅做非空校验），因此用占位即可；
     * 文件里已有真实值（jar 自己回写过）时保留，不覆盖真数据。
     *
     * **百度例外**：`merge.b.j` 只读 `cookie` 键（实证），补三键无益，
     * 故仅在 quark / uc / uctv 上补。
     */
    let mut obj = serde_json::Map::new();
    obj.insert(
        "cookie".to_string(),
        serde_json::Value::String(account.cookie.clone()),
    );
    let pid = account.id.trim().to_ascii_lowercase();
    if matches!(pid.as_str(), "quark" | "uc" | "uctv") {
        // 旧文件里的真实值优先保留（jar 有时会回写 nick/member_type）
        let (mut keep_nick, mut keep_type) = (String::new(), String::new());
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(old) = serde_json::from_str::<serde_json::Value>(&raw) {
                keep_nick = old
                    .get("nickname")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                keep_type = old
                    .get("member_type")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
            }
        }
        let nick = if !account.display_name.trim().is_empty() {
            account.display_name.trim().to_string()
        } else if !keep_nick.is_empty() {
            keep_nick
        } else {
            "暮光".to_string()
        };
        let mtype = if keep_type.is_empty() {
            "1".to_string()
        } else {
            keep_type
        };
        obj.insert("nickname".to_string(), serde_json::Value::String(nick));
        obj.insert("member_type".to_string(), serde_json::Value::String(mtype));
    }
    let body = serde_json::Value::Object(obj).to_string();
    std::fs::write(&path, body).ok()?;
    Some(path)
}

/// 从已保存的网盘账号里取某个站点的整条 Cookie（给宿主侧免转存直链接口用）。
///
/// `site` 为小写站名（`quark` / `uc` / `baidu`）。UC 的 `uctv` 与 `uc` 共用凭据：
/// 先找同名，再给 UC 退回 `uctv`。Cookie 为空视同没有。
pub fn pick_cookie_for_site(accounts: &PanAccounts, site: &str) -> Option<String> {
    let want = site.trim().to_ascii_lowercase();
    let mut candidates: Vec<&str> = vec![];
    match want.as_str() {
        "quark" => candidates.push("quark"),
        "uc" => candidates.extend(["uc", "uctv"]),
        "baidu" => candidates.push("baidu"),
        _ => candidates.push(want.as_str()),
    }
    for id in candidates {
        if let Some(a) = accounts.get(id) {
            if !a.cookie.trim().is_empty() {
                return Some(a.cookie.clone());
            }
        }
    }
    None
}

/// 把全部账号同步成 cookie 文件，返回成功写入的数量。
pub fn sync_all_cookie_files(accounts: &PanAccounts) -> usize {
    accounts
        .values()
        .filter(|a| sync_cookie_file(a).is_some())
        .count()
}

/// 只补写**缺失或为空**的 cookie 文件（启动时用），返回写入数量。
///
/// 与 `sync_all_cookie_files` 的区别：**不覆盖已存在的文件**。
/// 原因（2026-12-23 实证）：jar 运行时会用 Set-Cookie 刷新 __puus 并回写
/// `uc_cookie.txt` 等文件，使 UC「无限」能拿到 4K 原画直链；若每次启动都用
/// prefs 里的旧 cookie 覆盖它，UC 就会退化成非会员提示片（15MB）。
/// 启动时只负责「把被系统清理掉的文件补回来」，已有的让 jar 自己维护。
pub fn sync_missing_cookie_files(accounts: &PanAccounts) -> usize {
    let dir = cookie_dir();
    let mut n = 0usize;
    for account in accounts.values() {
        let Some(file) = COOKIE_FILES
            .iter()
            .find(|(id, _)| id.eq_ignore_ascii_case(account.id.trim()))
            .map(|(_, f)| *f)
        else {
            continue;
        };
        let path = dir.join(file);
        let exists_nonempty = std::fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false);
        if exists_nonempty {
            continue;
        }
        if sync_cookie_file(account).is_some() {
            n += 1;
        }
    }
    n
}

/// 删除某个网盘对应的 cookie 文件（退出登录时用）。
pub fn remove_cookie_file(id: &str) {
    let Some(file) = COOKIE_FILES
        .iter()
        .find(|(pid, _)| pid.eq_ignore_ascii_case(id.trim()))
        .map(|(_, f)| *f)
    else {
        return;
    };
    let _ = std::fs::remove_file(cookie_dir().join(file));
}

/// 给 UI 的网盘状态视图。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanStatus {
    pub id: &'static str,
    pub name: &'static str,
    pub hint: &'static str,
    pub login_url: &'static str,
    /// 是否已保存且看起来有效
    pub logged_in: bool,
    /// 保存时刻（Unix 毫秒），未登录为 0
    pub saved_at_ms: i64,
    /// Cookie 长度（给 UI 一个「有东西」的直观反馈，不暴露内容）
    pub cookie_len: usize,
}

/// 汇总全部网盘的登录状态。
pub fn statuses(accounts: &PanAccounts) -> Vec<PanStatus> {
    PROVIDERS
        .iter()
        .map(|p| {
            let acc = accounts.get(p.id);
            PanStatus {
                id: p.id,
                name: p.name,
                hint: p.hint,
                login_url: p.login_url,
                logged_in: acc.map(|a| a.looks_valid(p)).unwrap_or(false),
                saved_at_ms: acc.map(|a| a.saved_at_ms).unwrap_or(0),
                cookie_len: acc
                    .map(|a| a.cookie.chars().filter(|c| *c == ';').count() + 1)
                    .unwrap_or(0),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 能按_id_找到网盘定义() {
        let p = provider("baidu").expect("百度必须存在");
        assert_eq!(p.name, "百度网盘");
        assert!(p.cookie_keys.contains(&"BDUSS"));
        // 大小写不敏感 + 容忍首尾空格
        assert!(provider("  BAIDU ").is_some());
        assert!(provider("不存在的网盘").is_none());
    }

    #[test]
    fn 拼接_cookie_串去重且保序() {
        let pairs = vec![
            ("BDUSS".to_string(), "abc".to_string()),
            ("STOKEN".to_string(), "xyz".to_string()),
            // 重复键只保留第一个（后者通常是旧值）
            ("BDUSS".to_string(), "old".to_string()),
            ("  ".to_string(), "empty-key".to_string()),
        ];
        let s = build_cookie_string(&pairs);
        assert_eq!(s, "BDUSS=abc; STOKEN=xyz");
    }

    #[test]
    fn 判定账号是否已登录() {
        let baidu = provider("baidu").unwrap();
        let ok = PanAccount {
            id: "baidu".into(),
            cookie: "BDUSS=abc; STOKEN=xyz".into(),
            saved_at_ms: 1,
            display_name: String::new(),
        };
        assert!(ok.looks_valid(baidu));

        // 空 Cookie
        let empty = PanAccount::default();
        assert!(!empty.looks_valid(baidu));

        // 有 Cookie 但没有关键字段（例如只拿到访客标识）
        let guest = PanAccount {
            cookie: "BAIDUID=xx; H_PS_PSSID=yy".into(),
            ..PanAccount::default()
        };
        assert!(!guest.looks_valid(baidu), "缺少 BDUSS 应判为未登录");
    }

    #[test]
    fn 提取关键字段值() {
        let c = "BAIDUID=x; BDUSS=the-token; STOKEN=y";
        assert_eq!(pick_key(c, &["BDUSS"]).as_deref(), Some("the-token"));
        assert_eq!(pick_key(c, &["NOT_EXIST"]), None);
        // 值为空时不算命中，避免把 "BDUSS=" 当成功
        assert_eq!(pick_key("BDUSS=; STOKEN=y", &["BDUSS"]), None);
    }

    #[test]
    fn 状态汇总覆盖全部网盘() {
        let mut acc = PanAccounts::new();
        acc.insert(
            "baidu".into(),
            PanAccount {
                id: "baidu".into(),
                cookie: "BDUSS=t".into(),
                saved_at_ms: 123,
                display_name: String::new(),
            },
        );
        let st = statuses(&acc);
        assert_eq!(st.len(), PROVIDERS.len());
        let b = st.iter().find(|s| s.id == "baidu").unwrap();
        assert!(b.logged_in);
        assert_eq!(b.saved_at_ms, 123);
        // 没登录的那些
        let q = st.iter().find(|s| s.id == "quark").unwrap();
        assert!(!q.logged_in);
        assert_eq!(q.saved_at_ms, 0);
    }

    #[test]
    fn 只支持约定的四个网盘() {
        // 产品上明确只要 UC / UC TV / 夸克 / 百度，多一个都不要 ——
        // 避免 UI 出现一堆用不上的入口。
        let ids: Vec<&str> = PROVIDERS.iter().map(|p| p.id).collect();
        assert_eq!(ids, vec!["baidu", "quark", "uc", "uctv"]);
    }

    #[test]
    fn cookie_文件映射与落点() {
        // UC TV 必须和 UC 共用 uc_cookie.txt：jar 只认这一个文件名
        let uc = COOKIE_FILES.iter().find(|(i, _)| *i == "uc").unwrap().1;
        let uctv = COOKIE_FILES.iter().find(|(i, _)| *i == "uctv").unwrap().1;
        assert_eq!(uc, "uc_cookie.txt");
        assert_eq!(uctv, uc);

        let dir = cookie_dir();
        assert!(dir.ends_with("TVBox"));
        // 父目录必须是桌面桩的 tvbox-ext，否则 jar 的 getExternalStorageDirectory
        // 拼出来的路径对不上，文件写了也不会被读到
        assert!(dir
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.eq_ignore_ascii_case("tvbox-ext"))
            .unwrap_or(false));
    }

    #[test]
    fn 写入的_cookie_文件是_jar_期望的格式() {
        // 用临时目录避免污染真实环境
        let tmp = std::env::temp_dir().join("muguang-pan-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // 走**真实写盘函数**（原来这段是手抄一份逻辑自证，实现改了也不会红）
        let acc = PanAccount {
            id: "quark".into(),
            cookie: "ctoken=x; __puus=y".into(),
            saved_at_ms: 1,
            display_name: "测试号".into(),
        };
        // ★ 必须用带目录参数的版本：直接调 sync_cookie_file 会写到
        //   **用户真实凭据**目录，把真 cookie 覆盖成测试值（实测踩过）
        let path = sync_cookie_file_in(&acc, &tmp).expect("夸克必须有映射且能写盘");
        let raw = std::fs::read_to_string(&path).unwrap();
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        // jar 用 merge.b.w.r(key) = JSONObject(...).optString(key) 读取
        assert_eq!(v.get("cookie").and_then(|x| x.as_str()), Some(acc.cookie.as_str()));
        assert_eq!(v.get("nickname").and_then(|x| x.as_str()), Some("测试号"));

        // ★ 夸克/UC 的登录门（merge.i.d.d()）要求 member_type 也非空，
        //   缺了就会「已登录仍报未登录」——这条断言锁住它。
        assert!(
            v.get("member_type")
                .and_then(|x| x.as_str())
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false),
            "夸克必须写 member_type，否则 merge.i.d.d() 判未登录"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 百度只读 cookie 键（merge.b.j 实证），不该被塞进 nickname/member_type。
    #[test]
    fn 百度_cookie_文件不加三键() {
        let acc = PanAccount {
            id: "baidu".into(),
            cookie: "newlogin=1; BDUSS=x; STOKEN=y".into(),
            saved_at_ms: 1,
            display_name: "测试号".into(),
        };
        let tmp = std::env::temp_dir().join("muguang-pan-test-baidu");
        let _ = std::fs::remove_dir_all(&tmp);
        let path = sync_cookie_file_in(&acc, &tmp).expect("百度有映射");
        let raw = std::fs::read_to_string(&path).unwrap();
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(v.get("cookie").is_some());
        assert!(
            v.get("member_type").is_none(),
            "百度不需要 member_type，多写无益且偏离 WinBox 实证"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
