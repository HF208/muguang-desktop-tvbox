//! 网盘「无限」线路的宿主侧免转存直连云播。
//!
//! ## 用户口径（2026-12-22）
//!
//! - **无限模式** = 免转存直链云播：不把分享文件转存进用户自己的网盘，
//!   直接通过官方接口换取直链（或由源的本机代理原地取流）交给播放器；
//! - **原画模式** = 转存：源内部的 `sharepage/save`、`share/transfer` 会写入用户网盘，
//!   这是另一条线路，**不能拿来冒充「无限」**。
//!
//! ## jar 里两条路到底差在哪（已从字节码核对）
//!
//! `PanWebShare` 的夸克实现 `merge.b.w`：
//! - `hh()`（「无限」）：`POST /1/clouddrive/file/download?pr=ucpro&fr=pc`
//!   请求体 `{fids, fids_token, pwd_id, stoken, speedup_session}`；
//!   响应 `data[0].download_url` 是官方 CDN 直链。**全程不调 `sharepage/save`**。
//! - `h()`（「原画」）：`k()` → `sharepage/save` 先转存，再对自己的文件 `file/download`。
//!
//! UC 的 `merge.b.B.ff()`（「无限」）同理：`POST pc-api.uc.cn/.../file/download`
//! 带 `fids / fids_token / pwd_id / stoken / speedup_session`（响应 `download_url`），
//! 而 `a()` 是 `share/sharepage/save`。
//!
//! 百度 `merge.b.j`：`ll()`（「无限」）尝试签名 `share/list` 取 `dlink` + `mediainfo`，
//! `l()`（「原画」）调 `share/transfer` 转存。实测百度签名接口现报 `errno=2`、
//! 现代 `tplconfig + sharedownload` 流程报 `errno=118` 风控，所以百度「无限」目前拿不到
//! 免转存直链 —— 此时必须**如实报错/让用户换线路**，绝不能偷偷改走「原画（转存）」。
//!
//! ## 宿主为什么还要做一层
//!
//! jar 的 `playerContent("夸克无限#2")` 返回的不是 CDN 直链，而是它自己 JVM 里的
//! 本机代理 `http://127.0.0.1:9978/proxy?do=pan&type=2&site=quark&shareId=…&fileId=…&fileToken=…`。
//! 后续每一段 Range 都要经过 JVM 的 `merge.m.f` 管道（实测会 `Connection reset by peer`、
//! `Read end dead`，拖动/长时间播放都不稳），并且依赖那只 JVM 一直在跑。这里宿主自己做两件事：
//!
//! 1. 对夸克，直接复用 jar 给的本机代理地址里的 `shareId/fileId/fileToken` + 源给的 Cookie/UA，
//!    自己向官方 `file/download` 换出真正的 CDN `download_url`（同一套免转存接口，
//!    只是不再经过 JVM 管道），再把 CDN 地址交给宿主自己的 `StreamProxy`（它已能补
//!    `Content-Range`/总长与 Range 透传）；
//! 2. 对 UC（及夸克接口临时失败时），把 jar 本机代理地址原样交给宿主 `StreamProxy`
//!    作为上游——字节仍由源按「无限」协议免转存取得，但只经过宿主一层本地代理，
//!    不再走 JVM 的 PipedInputStream。
//!
//! 失败时：不转存、不回退到「原画」。返回可读的原因，由上层触发换线路/换源。

use std::collections::HashMap;
use std::time::Duration;

use crate::error::{Error, Result};

/// 线路名（或 jar 代理 `site=`）属于三家免转存候选之一时返回小写站名。
/// 百度也返回 `baidu`：只是为了让调用方给它**更明确的失败提示**，绝不意味着可以转存。
pub fn pan_site_of(line: &str, proxy_url: &str) -> Option<&'static str> {
    let s = format!("{line} {proxy_url}").to_ascii_lowercase();
    if s.contains("quark") || line.contains("夸克") {
        Some("quark")
    } else if s.contains("site=uc") || s.contains("pc-api.uc.cn") || line.contains("UC") || line.contains("uc无限") {
        Some("uc")
    } else if s.contains("baidu") || line.contains("百度") {
        Some("baidu")
    } else {
        None
    }
}

/// 是否是「无限（免转存直链云播）」类线路/代理。
pub fn is_wuxian_direct(line: &str, proxy_url: &str) -> bool {
    // 明确标了「原画」的一律不是无限（原画=转存）；其余看线路名或 jar 代理的 type=2。
    if line.contains("原画") && !line.contains("无限") {
        return false;
    }
    line.contains("无限") || proxy_url.contains("type=2")
}

/// 是否是 jar 本机 `/proxy?do=pan&type=2` 的网盘代理地址（只认回环地址）。
pub fn is_local_pan_direct_proxy(url: &str) -> bool {
    let u = url.trim();
    (u.starts_with("http://127.0.0.1:") || u.starts_with("http://localhost:"))
        && u.contains("/proxy?")
        && u.contains("do=pan")
        && u.contains("type=2")
}

/// 从 jar 的本机代理 URL 中取出查询参数（URL 解码后的值）。
fn query_param(url: &str, key: &str) -> Option<String> {
    let q = url.split_once('?')?.1;
    for pair in q.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k.eq_ignore_ascii_case(key) {
            return Some(percent_decode(v));
        }
    }
    None
}

/// 极简 percent-decode（只用于 jar 自己拼的查询参数与 curl 片段）。
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 从 playerContent 的 `header`（可能是 JSON 字符串或对象）里取请求头，键统一小写查找。
pub fn header_value(headers: &serde_json::Value, name: &str) -> Option<String> {
    let obj = if let Some(s) = headers.as_str() {
        serde_json::from_str::<serde_json::Value>(s).unwrap_or(serde_json::Value::Null)
    } else {
        headers.clone()
    };
    let m = obj.as_object()?;
    for (k, v) in m {
        if k.eq_ignore_ascii_case(name) {
            if let Some(s) = v.as_str() {
                if !s.trim().is_empty() {
                    return Some(s.to_string());
                }
            }
        }
    }
    None
}

/// 夸克官方网盘 API 的默认 PC UA（与 jar 完全一致）。
pub const QUARK_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) quark-cloud-drive/2.5.20 Chrome/100.0.4896.160 Electron/18.3.5.4-b478491100 Safari/537.36 Channel/pckk_other_ch";

/// 夸克官方文件下载接口基地址。
const QUARK_BASE: &str = "https://drive-pc.quark.cn/1/clouddrive";

use std::sync::OnceLock;

fn client() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(25))
            .user_agent(QUARK_UA)
            // 源站证书经常是自签名/IP 直连（与全局 client 同策略）
            .danger_accept_invalid_certs(true)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// 拿到一个可用于播放的 URL + 请求头。
#[derive(Debug, Clone, serde::Serialize)]
pub struct CloudPlay {
    /// 给播放器的地址：宿主 StreamProxy 的本地 `/s/<token>`（或已无需头部的 CDN 直链）。
    pub url: String,
    /// 仍要带给 StreamProxy 的请求头（仅当 url 是远端 CDN 直链时非空）。
    pub headers: HashMap<String, String>,
    /// 策略：`quark-file-download` / `host-relay`。
    pub how: &'static str,
    /// 实际取流的 CDN 地址（诊断用，不含 Cookie）。
    pub upstream: String,
}

/// 把 jar 返回的 `/proxy?do=pan&type=2` 地址升级为宿主层可播地址。
///
/// * `state_http`：仅用于本机请求（StreamProxy 会用 `http://127.0.0.1:*` 地址做上游）。
/// * 返回值里的 `url` 直接交给前端即可；`headers` 一般已并入 StreamProxy，留空。
pub async fn upgrade_wuxian(
    proxy: &crate::player::proxy::StreamProxy,
    line: &str,
    jar_url: &str,
    jar_headers: &HashMap<String, String>,
    cookie_from_account: Option<&str>,
) -> Result<CloudPlay> {
    let site = pan_site_of(line, jar_url).ok_or_else(|| {
        Error::Unsupported(format!("线路「{line}」不是受支持的网盘无限（免转存）线路"))
    })?;

    // 百度「无限」：按 WinBox 的 fty 签名法直取 dlink（免转存）。
    // 分享 short+pwd 来自 jar 详情日志（sidecar 捕获到最近分享表），fs_id 来自本机代理 URL。
    if site == "baidu" {
        let fsid = query_param(jar_url, "fileId").unwrap_or_default();
        let cookie_b = jar_headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("Cookie"))
            .map(|(_, v)| v.clone())
            .or_else(|| cookie_from_account.map(|s| s.to_string()))
            .unwrap_or_default();
        if !cookie_b.trim().is_empty() {
            if let Some((dlink, mut headers)) = baidu_direct_link(&cookie_b, &fsid).await {
                // 宿主 StreamProxy 透传客户端 UA/Cookie/Referer，按需补 Range/总长。
                headers.entry("Referer".to_string()).or_insert_with(|| "https://pan.baidu.com/".to_string());
                let local = proxy.route(&dlink, &headers).await?;
                return Ok(CloudPlay {
                    url: local,
                    headers: HashMap::new(),
                    how: "baidu-fty-direct",
                    upstream: dlink,
                });
            }
        }
        return Err(Error::Unsupported(
            "百度「无限」免转存直连未取到（签名 share/list 未命中或风控）。可改用同线路的「百度原画」模式（会先转存到你的网盘再播）。".to_string(),
        ));
    }

    // 取 Cookie：jar header 里的 Cookie 最贴近本次分享会话；没有再退回账号里的。
    let cookie = jar_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("Cookie"))
        .map(|(_, v)| v.clone())
        .or_else(|| cookie_from_account.map(|s| s.to_string()))
        .unwrap_or_default();
    if cookie.trim().is_empty() {
        return Err(Error::Unsupported(format!(
            "「{line}」需要已登录的网盘账号 Cookie 才能换取免转存直链，请先到设置-网盘账号登录"
        )));
    }

    // 夸克：自己向官方 file/download 换真正的 CDN 直链。
    if site == "quark" {
        match quark_direct_from_proxy(jar_url, &cookie, jar_headers).await {
            Ok(up) => {
                // CDN 校验 Referer/UA/Cookie：交给宿主 StreamProxy 透传并补 Range/总长。
                let mut h = HashMap::new();
                h.insert("Referer".to_string(), "https://pan.quark.cn/".to_string());
                // 用 jar 实际下发的 UA（它会带 Channel 后缀），没有再用常量兜底。
                let ua = jar_headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("User-Agent"))
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| QUARK_UA.to_string());
                h.insert("User-Agent".to_string(), ua);
                // CDN 校验这组 Cookie（实测换成账号里旧的 __puus 会 412，必须是 jar 本次会话给的那份）。
                h.insert("Cookie".to_string(), cookie.clone());
                let local = proxy.route(&up, &h).await?;
                return Ok(CloudPlay {
                    url: local,
                    headers: HashMap::new(),
                    how: "quark-file-download",
                    upstream: up,
                });
            }
            Err(e) => {
                // 接口临时失败时退回宿主透传 jar 本机代理（仍是无限协议，不经转存）。
                if let Some(l) = crate::log::global() {
                    l.warn("pan", &format!("夸克无限官方 file/download 直链失败（{e}），改由宿主代理透传 jar 本机无限代理"));
                }
            }
        }
    }

    // UC：jar 本机 type=2 代理 → 自查 pc-api file/download 出直链（合并 Set-Cookie），失败再宿主透传。
    if site == "uc" && is_local_pan_direct_proxy(jar_url) {
        let pwd_id = query_param(jar_url, "shareId").unwrap_or_default();
        let fid = query_param(jar_url, "fileId").unwrap_or_default();
        let ftok = query_param(jar_url, "fileToken").unwrap_or_default();
        if !pwd_id.is_empty() && !fid.is_empty() {
            if let Some((dlink, headers)) = uc_direct_link(&cookie, &pwd_id, &fid, &ftok).await {
                let local = proxy.route(&dlink, &headers).await?;
                return Ok(CloudPlay { url: local, headers: HashMap::new(), how: "uc-file-download", upstream: dlink });
            }
        }
    }

    // UC：jar 有时直接把 `https://dl-uf-zb.pds.uc.cn/...` 直链塞在 playerContent.url 里
    // （不经本机代理）——这种地址不走 `is_local_pan_direct_proxy` 分支，由调用方原样交给播放器。
    // 走到这里说明是 jar 本机 `type=2` 代理（`ff` → 官方 `file/download`，不转存）。
    // 兜底：宿主 StreamProxy 以 jar 本机代理为上游（源已按无限协议取流；不转存）。
    // jar 地址需要按本 JVM 实际端口改写 —— 调用方已做过，这里直接用。
    let mut h = HashMap::new();
    for (k, v) in jar_headers {
        // StreamProxy 转发时会把头带给 jar 代理；jar 只认它自己的 Cookie/Referer/UA。
        if k.eq_ignore_ascii_case("Cookie")
            || k.eq_ignore_ascii_case("Referer")
            || k.eq_ignore_ascii_case("User-Agent")
            || k.eq_ignore_ascii_case("Origin")
        {
            h.insert(k.clone(), v.clone());
        }
    }
    let local = proxy.route(jar_url, &h).await?;
    Ok(CloudPlay {
        url: local,
        headers: HashMap::new(),
        how: "host-relay",
        upstream: jar_url.to_string(),
    })
}

/// 夸克无限：用 jar 代理 URL 里的 `shareId / fileId / fileToken` 重新调官方免转存接口。
async fn quark_direct_from_proxy(
    jar_url: &str,
    cookie: &str,
    _jar_headers: &HashMap<String, String>,
) -> Result<String> {
    let pwd_id = query_param(jar_url, "shareId")
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| Error::BadParams("夸克代理地址缺少 shareId（pwd_id）".into()))?;
    let file_id = query_param(jar_url, "fileId")
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| Error::BadParams("夸克代理地址缺少 fileId（fid）".into()))?;
    let file_token = query_param(jar_url, "fileToken").unwrap_or_default();
    let c = client();
    let ua_hdr = |h: &mut HashMap<String, String>| {
        h.insert("User-Agent".to_string(), QUARK_UA.to_string());
        h.insert("Referer".to_string(), "https://pan.quark.cn/".to_string());
        h.insert("Origin".to_string(), "https://pan.quark.cn".to_string());
        h.insert("Accept".to_string(), "application/json, text/plain, */*".to_string());
        h.insert("Cookie".to_string(), cookie.to_string());
    };

    // 1) sharepage/token：拿 stoken（只读分享，不 save）。
    let mut h = HashMap::new();
    ua_hdr(&mut h);
    h.insert("Content-Type".to_string(), "application/json;charset=UTF-8".to_string());
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let token_url = format!("{QUARK_BASE}/share/sharepage/token?__t={ts}");
    let tr: serde_json::Value = c
        .post(&token_url)
        .headers(reqwest_headers(&h))
        .body(serde_json::json!({"pwd_id": pwd_id, "passcode": ""}).to_string())
        .send()
        .await
        .map_err(|e| Error::Net(format!("夸克分享 token 请求失败：{e}")))?
        .json()
        .await
        .map_err(|e| Error::Net(format!("夸克分享 token 响应解析失败：{e}")))?;
    let stoken = tr
        .get("data")
        .and_then(|d| d.get("stoken"))
        .and_then(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            Error::Net(format!(
                "夸克分享 token 未返回 stoken（code={:?} message={:?}）",
                tr.get("code"), tr.get("message")
            ))
        })?
        .to_string();

    // 1.5) share_fid_token 校验：jar 给 URL 里的 fileToken 可能已过期，且 file/download
    // 要求 fids_token 与**本次 stoken**绑定（实测用旧 token 会 403 41020「转存文件token
    // 校验异常」）。所以这里沿分享目录 BFS 找到该 fid 的最新 share_fid_token；
    // 仍是只读 detail，不调 save。
    let fresh_token = quark_resolve_share_fid_token(c, &pwd_id, &stoken, &file_id, &cookie)
        .await
        .unwrap_or(file_token);

    // 2) file/download：无限模式（fids/fids_token/pwd_id/stoken/speedup_session），**不调 save**。
    let mut h2 = HashMap::new();
    ua_hdr(&mut h2);
    h2.insert("Content-Type".to_string(), "application/json;charset=UTF-8".to_string());
    let body = serde_json::json!({
        "fids": [file_id],
        "fids_token": [fresh_token],
        "pwd_id": pwd_id,
        "stoken": stoken,
        "speedup_session": "",
    });
    let resp = c
        .post(format!("{QUARK_BASE}/file/download?pr=ucpro&fr=pc"))
        .headers(reqwest_headers(&h2))
        .body(body.to_string())
        .send()
        .await
        .map_err(|e| Error::Net(format!("夸克免转存直链接口请求失败：{e}")))?;
    let status = resp.status();
    let v: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| Error::Net(format!("夸克直链接口响应解析失败（HTTP {status}）：{e}")))?;
    let url = v
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .and_then(|it| it.get("download_url"))
        .and_then(|s| s.as_str())
        .filter(|s| s.starts_with("http"))
        .ok_or_else(|| {
            Error::Net(format!(
                "夸克免转存直链接口未返回 download_url（HTTP {status} code={:?} message={:?}）",
                v.get("code"), v.get("message")
            ))
        })?;
    Ok(url.to_string())
}

/// 在夸克分享目录树里按 `fid` 找到目标文件最新的 `share_fid_token`（只读 detail）。
///
/// 分享详情 `share/sharepage/detail?pdir_fid=<dir>` 列目录；根为 `"0"`。
/// 用一个显式队列按层向下（最多 8 层、400 个节点），避免大分享失控；
/// 找到即返回。失败返回 None 时调用方仍会用 jar 给的旧 token 试一次。
async fn quark_resolve_share_fid_token(
    c: &reqwest::Client,
    pwd_id: &str,
    stoken: &str,
    want_fid: &str,
    cookie: &str,
) -> Option<String> {
    use std::collections::VecDeque;
    let url = |pdir: &str| {
        let q = format!(
            "pr=ucpro&fr=pc&pwd_id={}&stoken={}&pdir_fid={}&force=0&_page=1&_size=100&_fetch_banner=1&_fetch_share=1&_fetch_total=1&_sort=file_type%3Aasc%2Cfile_name%3Aasc",
            pwd_id, stoken, pdir
        );
        format!("{QUARK_BASE}/share/sharepage/detail?{q}")
    };
    let fetch = |pdir: String| {
        let url = url(&pdir);
        let c = c.clone();
        let cookie = cookie.to_string();
        async move {
            let mut h = HashMap::new();
            h.insert("User-Agent".to_string(), QUARK_UA.to_string());
            h.insert("Referer".to_string(), "https://pan.quark.cn/".to_string());
            h.insert("Origin".to_string(), "https://pan.quark.cn".to_string());
            h.insert("Accept".to_string(), "application/json, text/plain, */*".to_string());
            h.insert("Cookie".to_string(), cookie);
            let r = c.get(&url).headers(reqwest_headers(&h)).send().await.ok()?;
            let v: serde_json::Value = r.json().await.ok()?;
            let list = v.get("data")?.get("list")?.as_array()?.clone();
            Some(list)
        }
    };
    let mut q: VecDeque<(String, usize)> = VecDeque::new();
    q.push_back(("0".to_string(), 0));
    let mut seen = 0usize;
    while let Some((pdir, depth)) = q.pop_front() {
        if seen > 400 || depth > 8 {
            break;
        }
        seen += 1;
        let Some(items) = fetch(pdir).await else { continue };
        for it in items {
            let fid = it.get("fid").and_then(|x| x.as_str()).unwrap_or("");
            let is_dir = it.get("dir").and_then(|x| x.as_bool()).unwrap_or(false);
            if fid == want_fid {
                if let Some(tok) = it.get("share_fid_token").and_then(|x| x.as_str()) {
                    if !tok.is_empty() {
                        return Some(tok.to_string());
                    }
                }
            }
            if is_dir && !fid.is_empty() {
                q.push_back((fid.to_string(), depth + 1));
            }
        }
    }
    None
}

fn reqwest_headers(h: &HashMap<String, String>) -> reqwest::header::HeaderMap {
    let mut m = reqwest::header::HeaderMap::new();
    for (k, v) in h {
        if let (Ok(name), Ok(val)) = (
            reqwest::header::HeaderName::from_bytes(k.as_bytes()),
            reqwest::header::HeaderValue::from_str(v),
        ) {
            m.insert(name, val);
        }
    }
    m
}


// ───────────────────────── 百度「无限」：WinBox 同款签名直连（免转存） ─────────────────────────
//
// 来源：WinBox `src/main/net/baiduTransfer.ts`（trySharedDirectLink / baiduShareRand）。
// 实测（2026-12-23，暮光百度账号 Cookie，快映《心诉》第1集 fs_id=768163037036629）：
//   · `userx` 取当前账号 uid（10 位数字）；
//   · `share/list` 带 WinBox 的 fty 签名（SHA1 链，设备/版本常量必须一致）→ errno=0 → dlink；
//   · 拉 dlink 必须用客户端 UA `netdisk;P2SP;3.0.0;windows;;;`（浏览器 UA → 403 31329），
//     Range 返回 206 `video/mp4 bytes 0-1023/1316914531`。
//
// 分享上下文（shareid/uk/sekey）不来自用户输入：jar 的 detailContent 会在 stderr 打出
// `SpiderLog: url:https://pan.baidu.com/s/<short>?pwd=<pwd>`，sidecar 的 stderr 循环把它
// 交给 `record_share_line` 记入最近分享表；播放时按 `fs_id` 逐个试签，精确命中才采用。

use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq)]
pub struct BaiduShareRef {
    pub short: String,
    pub pwd: String,
}

static RECENT_BAIDU_SHARES: Mutex<Vec<BaiduShareRef>> = Mutex::new(Vec::new());

/// 从任意 jar 日志行里提取百度分享链接 `pan.baidu.com/s/<short>` 与可选 `pwd=`。
pub fn parse_baidu_share_line(line: &str) -> Option<BaiduShareRef> {
    let idx = line.find("pan.baidu.com/s/")?;
    let rest = &line[idx + "pan.baidu.com/s/".len()..];
    let short: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if short.len() < 8 {
        return None;
    }
    let mut pwd = String::new();
    if let Some(q) = rest.find('?') {
        let after = &rest[q + 1..];
        let qs = after.split(|c: char| c == '&' || c == ' ' || c == '"' || c == '\'').next().unwrap_or("");
        for pair in qs.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k.eq_ignore_ascii_case("pwd") {
                    pwd = v.to_string();
                }
            }
        }
    }
    Some(BaiduShareRef { short, pwd })
}

/// sidecar stderr 每行调用：命中百度分享链接就记入最近表（去重、最多 32 条，最新在前）。
pub fn record_share_line(line: &str) {
    let Some(r) = parse_baidu_share_line(line) else { return };
    if let Ok(mut list) = RECENT_BAIDU_SHARES.lock() {
        list.retain(|x| !(x.short == r.short && x.pwd == r.pwd));
        list.insert(0, r);
        list.truncate(32);
    }
}

fn recent_baidu_shares() -> Vec<BaiduShareRef> {
    RECENT_BAIDU_SHARES.lock().map(|v| v.clone()).unwrap_or_default()
}

/// 纯 Rust SHA-1（不新增 crate 依赖；只用于百度分享签名）。
pub fn sha1_hex(input: &[u8]) -> String {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

/// WinBox `baiduShareRand`：fty 只读分享签名。
pub fn baidu_share_rand(bduss: &str, uid: &str, time: &str) -> String {
    let device = "73CED981D0F186D12BC18CAE1684FFD5|VSRCQTF6W";
    let s = format!(
        "{}{}ebrcUYiuxaZv2XGu7KIYKxUrqfnOfpDF{}{}11.30.2ae5821440fab5e1a61a025f014bd8972",
        sha1_hex(bduss.as_bytes()),
        uid,
        time,
        device
    );
    sha1_hex(s.as_bytes())
}

/// 从 `Cookie` 串取某项值（找不到空串）。
fn cookie_item(cookie: &str, name: &str) -> String {
    for part in cookie.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case(name) {
                return v.trim().to_string();
            }
        }
    }
    String::new()
}

/// 百度 dlink 拉流必须用的客户端 UA（浏览器 UA 会 403 31329）。
pub const BAIDU_DL_UA: &str = "netdisk;P2SP;3.0.0;windows;;;";

/// 用一个已记录的百度分享（short + pwd）尝试为 `fsid` 取免转存直链。
/// 成功返回 `(dlink, 请求头)`；任何一步失败返回 None（调用方继续试其它分享或回退）。
async fn baidu_direct_for_share(share: &BaiduShareRef, cookie: &str, fsid: &str, uid: &str) -> Option<(String, HashMap<String, String>)> {
    let c = client();
    let bduss = cookie_item(cookie, "BDUSS");
    if bduss.is_empty() {
        return None;
    }
    let browser_ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.6478.61 Safari/537.36";
    // ## 匿名会话与登录会话必须分开
    //
    // 2026-12-23 实测：若 init/verify 直接带登录 cookie（旧的 BAIDUID 等），
    // verify 虽然返回 errno 0 + 新 BDCLND，但随后 GET /s/<short> 会 302 到
    // passport 登录页（拿不到 shareid/share_uk）→ 直连必失败。
    // 用**纯净匿名会话**（不带登录 cookie）跑 init → verify → 分享页，
    // 才能拿到 200 的分享页 HTML；之后签名 share/list 再用
    // 「登录 cookie + 匿名会话的 BDCLND」就返回 errno 0 与 dlink。
    let mut anon_cookie = String::new();
    // 1) init 页取 t（WinBox：t 必须真取）
    let surl = share.short.strip_prefix('1').unwrap_or(&share.short);
    let init_url = format!("https://pan.baidu.com/share/init?surl={surl}");
    let init_resp = c
        .get(&init_url)
        .header("User-Agent", browser_ua)
        .send()
        .await
        .ok()?;
    // 收集 init 下发的匿名会话 cookie（BAIDUID 等），缺了它 verify 可能不下发 BDCLND
    for sc in init_resp.headers().get_all("set-cookie").iter() {
        if let Ok(s) = sc.to_str() {
            if let Some((k, rest)) = s.split_once('=') {
                let val = rest.split(';').next().unwrap_or("");
                let key = k.trim();
                if !key.is_empty() && !val.is_empty()
                    && !anon_cookie.to_ascii_lowercase().contains(&format!("{}=", key.to_ascii_lowercase()))
                {
                    if !anon_cookie.is_empty() { anon_cookie.push_str("; "); }
                    anon_cookie.push_str(key);
                    anon_cookie.push('=');
                    anon_cookie.push_str(val);
                }
            }
        }
    }
    let init_html = init_resp.text().await.ok()?;
    // 收集匿名会话下发的 BAIDUID 等（若 verify 没给，也能沿用）
    // (reqwest cookie_store 未启用，这里手动处理)
    let t_match = extract_13digits_after(&init_html, "t").or_else(|| extract_13digits_after(&init_html, "timestamp"));
    let t_val = match t_match {
        Some(v) => v,
        None => {
            // 退化：兼容不带引号的 `t:1793180357805`
            let mut found = String::new();
            for part in init_html.split("t:").skip(1) {
                let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
                if digits.len() == 13 { found = digits; break; }
            }
            found
        }
    };
    // 2) verify 提交提取码 → Set-Cookie: BDCLND=<sekey>
    let verify_url = format!(
        "https://pan.baidu.com/share/verify?surl={surl}&t={t_val}&channel=chunlei&web=1&app_id=250528&bdstoken=null"
    );
    let vr = c
        .post(&verify_url)
        .header("User-Agent", browser_ua)
        // 必须带上 init 下发的匿名 cookie（BAIDUID 等），否则 verify 可能不下发 BDCLND
        .header("Cookie", anon_cookie.trim_start_matches("; ").trim_end_matches(';'))
        .header("Referer", &init_url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(format!("pwd={}&vcode=&vcode_str=", share.pwd))
        .send()
        .await
        .ok()?;
    let mut bdclnd_val = String::new();
    for sc in vr.headers().get_all("set-cookie").iter() {
        if let Ok(s) = sc.to_str() {
            if let Some((k, rest)) = s.split_once('=') {
                let val = rest.split(';').next().unwrap_or("").to_string();
                let key = k.trim();
                if key.eq_ignore_ascii_case("BDCLND") && !val.is_empty() {
                    bdclnd_val = val;
                } else if key.eq_ignore_ascii_case("BAIDUID") && !val.is_empty() {
                    if !anon_cookie.to_ascii_lowercase().contains("baiduid=") {
                        anon_cookie.push_str("; BAIDUID=");
                        anon_cookie.push_str(&val);
                    }
                }
            }
        }
    }
    if bdclnd_val.is_empty() {
        return None;
    }
    let vj: serde_json::Value = vr.json().await.ok()?;
    if vj.get("errno").and_then(|x| x.as_i64()) != Some(0) {
        return None;
    }
    // 3) 分享页 HTML（匿名会话）拿 shareid / share_uk
    let html = c
        .get(format!("https://pan.baidu.com/s/{}", share.short))
        .header("User-Agent", browser_ua)
        .header("Cookie", format!("{}; BDCLND={}", anon_cookie.trim_start_matches("; ").trim_end_matches(';'), bdclnd_val))
        .send()
        .await
        .ok()?
        .text()
        .await
        .ok()?;
    // 实测分享页里 shareid/share_uk 形如 `"shareid":"23367375993"` 或 `shareid:"23367375993"`（键可能不带引号）。
    let shareid = extract_digits_field(&html, "shareid")?;
    let share_uk = extract_digits_field(&html, "share_uk")?;
    let sekey = bdclnd_val.clone();
    if sekey.is_empty() {
        return None;
    }
    // 4) 登录会话 = 登录 cookie + 匿名会话拿到的 BDCLND
    let mut sess_cookie = format!("{}; BDCLND={sekey}", cookie.trim_end_matches(';'));
    // 5) 签名 share/list?fid= 取 dlink
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0).to_string();
    let rand = baidu_share_rand(&bduss, uid, &time);
    let url = format!(
        "https://pan.baidu.com/share/list?shareid={shareid}&uk={share_uk}&fid={fsid}&sekey={}&origin=dlna&devuid={}&clienttype=1&channel={}&version=11.30.2&time={time}&rand={rand}",
        urldecode(&sekey),
        "73CED981D0F186D12BC18CAE1684FFD5%7CVSRCQTF6W",
        "android_12_zhao_bd-netdisk_1024266h",
    );
    let list_v: serde_json::Value = c
        .get(&url)
        .header("User-Agent", "netdisk;12.24.6;WinBox;android-android;12;JSbridge4.4.0;jointBridge;1.1.0")
        .header("Cookie", &sess_cookie)
        .header("Referer", "https://pan.baidu.com/")
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    if list_v.get("errno").and_then(|x| x.as_i64()) != Some(0) {
        return None;
    }
    let item = list_v.get("list")?.as_array()?.iter().find(|it| {
        it.get("fs_id").and_then(|x| x.as_str()).map(|s| s == fsid).unwrap_or(false)
            && it.get("isdir").and_then(|x| x.as_i64()).unwrap_or(0) == 0
    })?;
    let dlink = item.get("dlink")?.as_str()?.to_string();
    if !dlink.starts_with("http") {
        return None;
    }
    // 6) 客户端 UA Range 校验：必须 206 且 Content-Range 是 bytes 0-0/total
    let probe = c
        .get(&dlink)
        .header("User-Agent", BAIDU_DL_UA)
        .header("Cookie", &sess_cookie)
        .header("Referer", "https://pan.baidu.com/")
        .header("Range", "bytes=0-0")
        .send()
        .await
        .ok()?;
    let ok = probe.status().as_u16() == 206
        && probe.headers().get("content-range").and_then(|v| v.to_str().ok()).map(|v| v.starts_with("bytes 0-0/")).unwrap_or(false);
    if !ok {
        return None;
    }
    let mut headers = HashMap::new();
    headers.insert("User-Agent".to_string(), BAIDU_DL_UA.to_string());
    headers.insert("Referer".to_string(), "https://pan.baidu.com/".to_string());
    headers.insert("Cookie".to_string(), sess_cookie);
    Some((dlink, headers))
}

fn extract_digits_field(s: &str, key: &str) -> Option<String> {
    // 先找带引号的 `"key":"digits"`，再找不带引号的 `key:"digits"` / `key:digits`
    for pat in [format!("\"{key}\""), key.to_string()] {
        let mut from = 0usize;
        while let Some(rel) = s[from..].find(&pat) {
            let start = from + rel + pat.len();
            let rest = &s[start..];
            let mut it = rest.chars().skip_while(|c| c.is_whitespace()).peekable();
            if it.peek() == Some(&':') || it.peek() == Some(&'=') {
                it.next();
                let digits: String = it.skip_while(|c| c.is_whitespace() || *c == '"').take_while(|c| c.is_ascii_digit()).collect();
                if !digits.is_empty() {
                    return Some(digits);
                }
            }
            from = start;
        }
    }
    None
}

fn extract_13digits_after(s: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let mut idx = s.find(&pat)?;
    let rest = &s[idx + pat.len()..];
    let mut it = rest.chars().skip_while(|c| *c != ':').skip(1).skip_while(|c| c.is_whitespace() || *c == '"');
    let digits: String = it.by_ref().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() == 13 { Some(digits) } else { None }
}

fn urldecode(s: &str) -> String {
    percent_decode(s)
}

/// 取当前账号 uid（userx 接口，WinBox 同款）。
async fn baidu_account_uid(cookie: &str) -> Option<String> {
    let url = "https://mbd.baidu.com/userx/v1/info/get?appname=baiduboxapp&fields=%5B%22bg_image%22,%22member%22,%22uid%22,%22avatar%22,%22avatar_member%22%5D&lang=zh-cn";
    let v: serde_json::Value = client()
        .get(url)
        .header("User-Agent", "netdisk;12.24.6;WinBox;android-android;12;JSbridge4.4.0;jointBridge;1.1.0")
        .header("Cookie", cookie)
        .header("Referer", "https://pan.baidu.com/")
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let uid = v.get("data")?.get("fields")?.get("uid")?.as_str().unwrap_or("").to_string();
    if uid.chars().all(|c| c.is_ascii_digit()) && !uid.is_empty() { Some(uid) } else { None }
}

/// UC「无限」：pc-api.uc.cn file/download 带 pwd_id/stoken+fids_token 直接取直链（WinBox ucTransfer 同款），
/// 并合并响应 Set-Cookie（UC CDN 会把播放会话绑在 download 返回的新 __puus 上）。
async fn uc_direct_link(cookie: &str, pwd_id: &str, fid: &str, ftok: &str) -> Option<(String, HashMap<String, String>)> {
    let c = client();
    let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.6478.61 Safari/537.36";
    let base = "https://pc-api.uc.cn/1/clouddrive";
    // 1) stoken
    let tr: serde_json::Value = c
        .post(format!("{base}/share/sharepage/token?pr=UCBrowser&fr=pc"))
        .header("User-Agent", ua)
        .header("Referer", "https://drive.uc.cn/")
        .header("Origin", "https://drive.uc.cn")
        .header("Content-Type", "application/json")
        .header("Cookie", cookie)
        .body(serde_json::json!({"pwd_id": pwd_id, "passcode": ""}).to_string())
        .send().await.ok()?.json().await.ok()?;
    let stoken = tr.get("data")?.get("stoken")?.as_str()?.to_string();
    if stoken.is_empty() { return None; }
    // ftok 可能过期：用只读 detail BFS 刷新（按 fid）
    let fresh = {
        let mut found: Option<String> = None;
        let mut q: std::collections::VecDeque<(String, usize)> = std::collections::VecDeque::new();
        q.push_back(("0".to_string(), 0));
        let mut seen = 0usize;
        while let Some((pdir, depth)) = q.pop_front() {
            if seen > 200 || depth > 8 { break; }
            seen += 1;
            let u = format!("{base}/share/sharepage/detail?pr=UCBrowser&fr=pc&pwd_id={pwd_id}&stoken={stoken}&pdir_fid={pdir}&force=0&_page=1&_size=100&_fetch_total=1");
            let Ok(r) = c.get(&u).header("User-Agent", ua).header("Referer", "https://drive.uc.cn/").header("Origin", "https://drive.uc.cn").header("Cookie", cookie).send().await else { continue };
            let Ok(v) = r.json::<serde_json::Value>().await else { continue };
            let Some(list) = v.get("data").and_then(|d| d.get("list")).and_then(|l| l.as_array()) else { continue };
            for it in list {
                let f = it.get("fid").and_then(|x| x.as_str()).unwrap_or("");
                if f == fid {
                    if let Some(tk) = it.get("share_fid_token").and_then(|x| x.as_str()) { if !tk.is_empty() { found = Some(tk.to_string()); } }
                }
                if it.get("dir").and_then(|x| x.as_bool()).unwrap_or(false) && !f.is_empty() { q.push_back((f.to_string(), depth + 1)); }
            }
            if found.is_some() { break; }
        }
        found
    };
    let token_use = fresh.unwrap_or_else(|| ftok.to_string());
    // 2) file/download（pwd_id/stoken + fids_token；WinBox：fid_token_list 是转存后 vlastní盘，分享直连用 fids_token）
    let resp = c
        .post(format!("{base}/file/download?pr=UCBrowser&fr=pc"))
        .header("User-Agent", ua)
        .header("Referer", "https://drive.uc.cn/")
        .header("Origin", "https://drive.uc.cn")
        .header("Content-Type", "application/json")
        .header("Cookie", cookie)
        .body(serde_json::json!({"fids":[fid],"fids_token":[token_use],"pwd_id":pwd_id,"stoken":stoken}).to_string())
        .send().await.ok()?;
    let mut merged_cookie = cookie.to_string();
    for sc in resp.headers().get_all("set-cookie").iter() {
        if let Ok(sv) = sc.to_str() {
            if let Some((k, rest)) = sv.split_once('=') {
                let v = rest.split(';').next().unwrap_or("");
                let key = k.trim();
                if !key.is_empty() && !v.is_empty() && key.eq_ignore_ascii_case("__puus") {
                    // replace existing __puus if present, else append
                    let mut parts: Vec<String> = merged_cookie.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                    parts.retain(|p| !p.to_ascii_lowercase().starts_with("__puus="));
                    parts.push(format!("{key}={v}"));
                    merged_cookie = parts.join("; ");
                }
            }
        }
    }
    let v: serde_json::Value = resp.json().await.ok()?;
    let dlink = v.get("data")?.as_array()?.first()?.get("download_url")?.as_str()?.to_string();
    if !dlink.starts_with("http") { return None; }
    let mut headers = HashMap::new();
    headers.insert("User-Agent".to_string(), ua.to_string());
    headers.insert("Referer".to_string(), "https://drive.uc.cn/".to_string());
    headers.insert("Cookie".to_string(), merged_cookie);
    Some((dlink, headers))
}

/// 百度无限免转存直连：遍历最近从 jar 日志捕获的分享，按 fs_id 精确命中。
/// 成功返回 `(dlink, headers)`；失败返回 None（调用方决定是否回退原画转存）。
pub async fn baidu_direct_link(cookie: &str, fsid: &str) -> Option<(String, HashMap<String, String>)> {
    if fsid.is_empty() || !fsid.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let shares = recent_baidu_shares();
    if shares.is_empty() {
        return None;
    }
    let uid = baidu_account_uid(cookie).await?;
    for sh in shares {
        if let Some(hit) = baidu_direct_for_share(&sh, cookie, fsid, &uid).await {
            if let Some(l) = crate::log::global() {
                l.info("pan", &format!("百度无限免转存直连：签名 share/list 命中 fs_id={fsid}，已通过客户端 UA Range 206 校验"));
            }
            return Some(hit);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 识别三家无限代理() {
        assert_eq!(pan_site_of("夸克无限#2", "http://127.0.0.1:9978/proxy?do=pan&type=2&site=quark"), Some("quark"));
        assert_eq!(pan_site_of("UC无限#3", "http://127.0.0.1:9978/proxy?do=pan&type=2&site=uc"), Some("uc"));
        assert_eq!(pan_site_of("百度无限#1", "http://127.0.0.1:9978/proxy?do=pan&type=2&site=baidu"), Some("baidu"));
        assert_eq!(pan_site_of("百度原画#1", "http://127.0.0.1:9978/proxy?do=pan&site=baidu"), Some("baidu"));
        assert_eq!(pan_site_of("腾讯视频", "https://v.qq.com/x"), None);
        assert!(is_wuxian_direct("夸克无限#2", "http://127.0.0.1:9978/proxy?do=pan&type=2&site=quark"));
        assert!(!is_wuxian_direct("百度原画#1", "http://127.0.0.1:9978/proxy?do=pan&site=baidu"));
    }

    #[test]
    fn 只认回环的本机网盘代理() {
        assert!(is_local_pan_direct_proxy("http://127.0.0.1:9978/proxy?do=pan&type=2&site=quark&shareId=x&fileId=y&fileToken=z"));
        assert!(is_local_pan_direct_proxy("http://localhost:5321/proxy?do=pan&type=2&site=uc"));
        assert!(!is_local_pan_direct_proxy("http://127.0.0.1:9978/proxy?do=pan&site=quark")); // 不是 type=2（原画/转存路径）
        assert!(!is_local_pan_direct_proxy("https://video-play-c-zb.drive.quark.cn/x"));
        assert!(!is_local_pan_direct_proxy("http://127.0.0.1:9978/proxy?do=danmu&x=1"));
    }

    #[test]
    fn 解析代理参数() {
        let u = "http://127.0.0.1:9978/proxy?do=pan&type=2&site=quark&shareId=d58f1fa4599e&fileId=68112ff443de4812a379d28f0da54c8d&fileToken=tok%2Babc";
        assert_eq!(query_param(u, "shareId").as_deref(), Some("d58f1fa4599e"));
        assert_eq!(query_param(u, "fileId").as_deref(), Some("68112ff443de4812a379d28f0da54c8d"));
        assert_eq!(query_param(u, "fileToken").as_deref(), Some("tok+abc"));
        assert_eq!(query_param(u, "none").is_none(), true);
    }

    #[test]
    fn 头部取值大小写不敏感() {
        let h = serde_json::json!({"Cookie": "a=b", "User-Agent": "ua"});
        assert_eq!(header_value(&h, "cookie").as_deref(), Some("a=b"));
        assert_eq!(header_value(&h, "USER-AGENT").as_deref(), Some("ua"));
        assert_eq!(header_value(&serde_json::json!("{\"Referer\":\"https://pan.quark.cn/\"}"), "referer").as_deref(), Some("https://pan.quark.cn/"));
    }

    #[test]
    fn sha1_标准向量() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(sha1_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
    }

    #[test]
    fn 捕获百度分享日志行() {
        let l = "1797936862 [debug][jar:x.jar] [android.Log.D] SpiderLog: url:https://pan.baidu.com/s/1AxLbftJdXo5COWrkNgQrSg?pwd=8888";
        let r = parse_baidu_share_line(l).unwrap();
        assert_eq!(r.short, "1AxLbftJdXo5COWrkNgQrSg");
        assert_eq!(r.pwd, "8888");
        assert!(parse_baidu_share_line("no link here").is_none());
        let r2 = parse_baidu_share_line("url:https://pan.baidu.com/s/1abcdefghijk").unwrap();
        assert_eq!(r2.pwd, "");
    }

    #[test]
    fn 百度签名与WinBox一致() {
        // 与 WinBox baiduShareRand 相同公式（固定输入仅验证确定性/长度/不混淆 MD5）
        let r = baidu_share_rand("BDUSS_TEST", "2487879031", "1797986345000");
        assert_eq!(r.len(), 40);
        assert!(r.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(r, baidu_share_rand("BDUSS_TEST", "2487879031", "1797986345000"));
        assert_eq!(r, "f1b33f2cbc0e95cd0cf548addea88f3d9c2efd24", "必须与 WinBox/Python hashlib 同值");
        assert_ne!(r, baidu_share_rand("BDUSS_TEST", "2487879031", "1797986345001"));
    }

    #[test]
    fn 百度dlink客户端UA常量() {
        assert_eq!(BAIDU_DL_UA, "netdisk;P2SP;3.0.0;windows;;;");
    }

}
