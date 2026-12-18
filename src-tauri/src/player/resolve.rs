//! 播放地址解析（对应 `PlayUrl.parse == 1` 的情况）。
//!
//! ## 问题背景
//!
//! TVBox 源返回的播放地址分三类：
//! - `parse = 0`：直链，直接交给 mpv
//! - `parse = 1`：**需要嗅探**——网址是一个视频页，真实地址藏在页面里
//! - `parse = 2`：需要 WebView 执行 JS 才能拿到（依赖站点的加密逻辑）
//!
//! `parse = 0` 已支持。这里实现 `parse = 1`：把网页抓下来，从 HTML/JS 里
//! 找出 m3u8 / mp4 直链。
//!
//! ## 实现策略（从简到繁，逐级尝试）
//!
//! 1. **直接匹配**：页面里出现 `xxx.m3u8` / `xxx.mp4` 字面量 → 直接用
//! 2. **JSON 内嵌**：`"url":"..."`、`"playUrl":"..."` 等常见字段
//! 3. **Base64 混淆**：把 `player_aaaa`、`url=` 后面的一串 base64 解出来
//! 4. **JS 变量**：`var url = "..."`、`const main = '...'`
//!
//! 这四级能覆盖绝大多数国内点播站的「解析页」。剩下的（需要跑 APlayer 的
//! 加密逻辑、需要 cookie 三次跳转）属于 `parse = 2`，本模块明确不做——
//! 与其写一个跑不准的模拟器，不如老实返回错误让用户换线路。

use std::collections::HashMap;

use crate::error::{Error, Result};

/// 解析结果。
#[derive(Debug, Clone)]
pub struct Resolved {
    /// 真实播放地址
    pub url: String,
    /// 解析时用到的策略名（便于排查）
    pub strategy: &'static str,
    /// 播放时应带的 header（从解析页继承 Referer，很多站校验这个）
    pub headers: HashMap<String, String>,
}

/// 解析一个播放页，拿到真实地址。
///
/// `page_url` 是源给出的那个「播放页」地址；`headers` 是从源继承的请求头
/// （至少带 UA/Referer，否则很多站直接返回 403）。
pub async fn resolve(
    client: &reqwest::Client,
    page_url: &str,
    headers: &HashMap<String, String>,
) -> Result<Resolved> {
    let mut req = client.get(page_url);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    // 解析页通常是网页，要求 HTML
    if !headers.keys().any(|k| k.eq_ignore_ascii_case("accept")) {
        req = req.header("Accept", "text/html,application/xhtml+xml,*/*");
    }

    let resp = tokio::time::timeout(std::time::Duration::from_secs(12), req.send())
        .await
        .map_err(|_| Error::Timeout(12_000))?
        .map_err(|e| Error::Net(format!("打开播放页失败：{e}")))?;

    if !resp.status().is_success() {
        return Err(Error::Net(format!("播放页返回 HTTP {}", resp.status())));
    }

    // 体积上限：解析页一般几十 KB，超过 2MB 基本是错误页或视频本体
    let body = tokio::time::timeout(std::time::Duration::from_secs(15), resp.text())
        .await
        .map_err(|_| Error::Timeout(15_000))?
        .map_err(|e| Error::Net(format!("读取播放页失败：{e}")))?;

    if body.len() > 4 * 1024 * 1024 {
        return Err(Error::Internal("播放页内容异常（超过 4MB）".into()));
    }

    // 继承 Referer：很多站的 m3u8 会校验来源页
    let mut out_headers = HashMap::new();
    out_headers.insert("Referer".to_string(), page_url.to_string());
    if let Some(ua) = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
        .map(|(_, v)| v.clone())
    {
        out_headers.insert("User-Agent".to_string(), ua);
    }

    let strategies: [(&'static str, fn(&str) -> Option<String>); 4] = [
        ("直接匹配 m3u8/mp4", find_direct_media),
        ("JSON 字段", find_json_field),
        ("Base64 混淆", find_base64_payload),
        ("JS 变量", find_js_variable),
    ];

    for (name, f) in strategies {
        if let Some(url) = f(&body) {
            // 归一化：补全协议相对地址
            let url = normalize(&url, page_url);
            if url.starts_with("http://") || url.starts_with("https://") {
                return Ok(Resolved { url, strategy: name, headers: out_headers });
            }
        }
    }

    Err(Error::Unsupported(
        "无法从播放页解析出视频地址（该源可能需要 WebView 执行解析）".into(),
    ))
}

/// 策略 1：直接找 `.m3u8` / `.mp4` / `.flv` 字面量。
fn find_direct_media(body: &str) -> Option<String> {
    const EXTS: [&str; 4] = [".m3u8", ".mp4", ".flv", ".mkv"];
    // 先找带 http 前缀的
    for ext in EXTS {
        let mut from = 0usize;
        while let Some(rel) = body[from..].find(ext) {
            let end = from + rel + ext.len();
            // 往前回溯到 http
            let head = &body[..end];
            if let Some(hpos) = head.rfind("http") {
                let candidate = &body[hpos..end];
                // 过滤掉明显的 JS/CSS 文件与注释
                if is_plausible_media(candidate) {
                    return Some(candidate.to_string());
                }
            }
            from = end;
        }
    }
    None
}

/// 策略 2：找 `"url":"..."` / `"playUrl":"..."` 等 JSON 字段。
fn find_json_field(body: &str) -> Option<String> {
    const KEYS: [&str; 6] = ["playUrl", "play_url", "videoUrl", "url", "m3u8", "src"];
    for key in KEYS {
        // 兼容 "key":"value" 与 "key": "value"
        for pat in [format!("\"{key}\":\""), format!("\"{key}\": \"")] {
            if let Some(pos) = body.find(&pat) {
                let start = pos + pat.len();
                // 值是 DFS 加密时通常为空串或 "null"，此时跳过
                let rest = &body[start..];
                let end = rest.find('"').unwrap_or(0);
                if end > 8 {
                    let v = &rest[..end];
                    if v.contains("://") || v.starts_with("http") {
                        return Some(v.replace("\\/", "/"));
                    }
                }
            }
        }
    }
    None
}

/// 策略 3：解 Base64 混淆（`player_aaaa={"url":"xxx"}` 这类）。
fn find_base64_payload(body: &str) -> Option<String> {
    // 常见的混淆变量名
    const MARKERS: [&str; 4] = ["player_aaaa=", "player_data=", "vod_data=", "player_bbbb="];
    for m in MARKERS {
        let Some(pos) = body.find(m) else { continue };
        let rest = &body[pos + m.len()..];
        // 取到分号或换行为止
        let end = rest
            .find(|c: char| c == ';' || c == '\n' || c == '<')
            .unwrap_or(rest.len().min(4096));
        let raw = rest[..end].trim().trim_matches(|c: char| c == '"' || c == '\'');

        if let Some(decoded) = try_base64_decode(raw) {
            // 解出来通常是 JSON，里面有 url 字段
            if let Some(u) = find_json_field(&decoded) {
                return Some(u);
            }
            if let Some(u) = find_direct_media(&decoded) {
                return Some(u);
            }
        }
    }
    None
}

/// 策略 4：找 `var url = "..."` 这类 JS 赋值。
fn find_js_variable(body: &str) -> Option<String> {
    const NAMES: [&str; 6] = ["url", "main", "src", "video", "playUrl", "m3u8"];
    for name in NAMES {
        for tmpl in [
            format!("var {name} = \""),
            format!("var {name}=\""),
            format!("let {name} = \""),
            format!("const {name} = \""),
            format!("{name} = \""),
            format!("{name}=\""),
            format!("{name} = '"),
            format!("{name}='"),
        ] {
            if let Some(pos) = body.find(&tmpl) {
                let start = pos + tmpl.len();
                let quote = tmpl.chars().last().unwrap_or('"');
                let rest = &body[start..];
                let end = rest.find(quote).unwrap_or(0);
                if end > 8 {
                    let v = &rest[..end];
                    if v.contains("://") && is_plausible_media(v) {
                        return Some(v.replace("\\/", "/"));
                    }
                }
            }
        }
    }
    None
}

/// 过滤掉明显不是媒体流的 URL（如 `xxx.m3u8.js`、注释里的示例地址）。
fn is_plausible_media(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    // 排除明显的静态资源
    if lower.contains(".js") || lower.contains(".css") || lower.contains(".html") {
        return false;
    }
    // 排除出现在注释或字符串里的占位地址
    if lower.contains("example.com") || lower.contains("your-domain") {
        return false;
    }
    // 至少要有一个媒体扩展名
    [".m3u8", ".mp4", ".flv", ".mkv"]
        .iter()
        .any(|e| lower.contains(e))
}

/// 把 `//host/path` 这类协议相对地址补全，或用页面地址做相对解析。
fn normalize(url: &str, page_url: &str) -> String {
    let u = url.trim().trim_matches(|c: char| c == '"' || c == '\'');
    if u.starts_with("//") {
        // 跟页面同协议
        let scheme = if page_url.starts_with("https") { "https:" } else { "http:" };
        return format!("{scheme}{u}");
    }
    if u.starts_with('/') {
        // 绝对路径，补上 host
        if let Some(idx) = page_url.find("://") {
            let rest = &page_url[idx + 3..];
            let host_end = rest.find('/').unwrap_or(rest.len());
            return format!("{}://{}{}", &page_url[..idx], &rest[..host_end], u);
        }
    }
    u.to_string()
}

/// 宽松的 Base64 解码（容忍 URL-safe 字符与缺失 padding）。
fn try_base64_decode(s: &str) -> Option<String> {
    let cleaned: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/' || *c == '=' || *c == '-' || *c == '_')
        .collect();
    if cleaned.len() < 16 {
        return None;
    }
    // URL-safe → 标准
    let std_b64: String = cleaned.replace('-', "+").replace('_', "/");
    // 补 padding
    let pad = (4 - std_b64.len() % 4) % 4;
    let padded = format!("{std_b64}{}", "=".repeat(pad));

    base64_decode(&padded)
}

fn base64_decode(s: &str) -> Option<String> {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut lookup = [255u8; 256];
    for (i, &c) in TABLE.iter().enumerate() {
        lookup[c as usize] = i as u8;
    }

    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;

    for c in s.bytes() {
        if c == b'=' {
            break;
        }
        let v = lookup[c as usize];
        if v == 255 {
            return None;
        }
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }

    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 直接匹配_m3u8() {
        let html = r#"<script>var player={"url":"https://cdn.example.org/live/abc.m3u8?k=1"}</script>"#;
        let u = find_direct_media(html);
        assert!(u.is_some(), "应找到 m3u8");
        assert!(u.unwrap().contains(".m3u8"));
    }

    #[test]
    fn 过滤静态资源() {
        // 只有 .js 不该被当成媒体
        assert!(!is_plausible_media("https://a.com/app.js"));
        assert!(!is_plausible_media("https://a.com/example.com.m3u8"));
        assert!(is_plausible_media("https://a.com/v.m3u8"));
    }

    #[test]
    fn json字段抽取() {
        let html = r#"{"playUrl":"https:\/\/cdn.x.com\/a\/index.m3u8"}"#;
        let u = find_json_field(html).expect("应解析出字段");
        assert_eq!(u, "https://cdn.x.com/a/index.m3u8", "应反转义斜杠");
    }

    #[test]
    fn js变量抽取() {
        let html = r#"<script>var main = "https://v.x.com/hls/play.m3u8";</script>"#;
        let u = find_js_variable(html).expect("应解析 JS 变量");
        assert!(u.contains(".m3u8"));
    }

    #[test]
    fn base64解码() {
        // base64("hello world") = aGVsbG8gd29ybGQ=
        let d = try_base64_decode("aGVsbG8gd29ybGQ=").unwrap();
        assert_eq!(d, "hello world");
    }

    #[test]
    fn base64混淆抽取() {
        // {"url":"https://a.com/x.m3u8"} 的 base64
        let raw = r#"{"url":"https://a.com/x.m3u8"}"#;
        // 手工生成 base64（避免引入依赖，用已知值）
        let b64 = encode_b64(raw.as_bytes());
        let html = format!(r#"<script>var player_aaaa={b64};</script>"#);
        let u = find_base64_payload(&html);
        assert!(u.is_some(), "应解开 base64 混淆");
        assert!(u.unwrap().contains(".m3u8"));
    }

    #[test]
    fn 地址归一化() {
        assert_eq!(
            normalize("//cdn.a.com/x.m3u8", "https://a.com/page"),
            "https://cdn.a.com/x.m3u8"
        );
        assert_eq!(
            normalize("/live/x.m3u8", "http://a.com:8080/page/1"),
            "http://a.com:8080/live/x.m3u8"
        );
        assert_eq!(normalize("https://a.com/x", "https://b.com"), "https://a.com/x");
    }

    // 测试辅助：最小 base64 编码
    fn encode_b64(data: &[u8]) -> String {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
            out.push(T[(n >> 18) as usize & 63] as char);
            out.push(T[(n >> 12) as usize & 63] as char);
            if chunk.len() > 1 {
                out.push(T[(n >> 6) as usize & 63] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(T[n as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
        out
    }
}
