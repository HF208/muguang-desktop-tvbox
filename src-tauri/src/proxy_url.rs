//! 解析 TVBox 脚本返回的「来源本机代理」URL。
//!
//! Python / JS 脚本（尤其大型聚合订阅里的一批源）会把封面或播放地址写成
//! `http://127.0.0.1:9978/proxy?do=py&url=<原始地址>`（或 do=js），
//! 期待宿主的 JVM 代理端口替它取资源。但 Python/Node 侧车没有这个代理，
//! 真正可访问的是 `url=` 里的原始地址；宿主侧安全解包后再走自己的代理/下载。
//!
//! 只认 `/proxy` + `do=py|js` + 非空的 http(s) `url` 参数，其它本机地址
//! 一律返回 None，不扩大网络访问面。
pub fn unwrap_source_local_proxy(raw: &str) -> Option<String> {
    let u = url::Url::parse(raw.trim()).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    if host != "127.0.0.1" && host != "localhost" {
        return None;
    }
    if u.path() != "/proxy" {
        return None;
    }
    let mut kind = String::new();
    let mut target = String::new();
    for (k, v) in u.query_pairs() {
        match k.as_ref() {
            "do" => kind = v.into_owned(),
            "url" => target = v.into_owned(),
            _ => {}
        }
    }
    if kind != "py" && kind != "js" {
        return None;
    }
    let target = target.trim();
    if target.starts_with("http://") || target.starts_with("https://") {
        Some(target.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwrap_py_cover_proxy() {
        let u = "http://127.0.0.1:9978/proxy?do=py&url=https%3A%2F%2Flfwyxiwxwx.com%2Fa%2F1.jpg";
        assert_eq!(unwrap_source_local_proxy(u).as_deref(), Some("https://lfwyxiwxwx.com/a/1.jpg"));
    }

    #[test]
    fn do_not_unwrap_other_local_proxy() {
        assert!(unwrap_source_local_proxy("http://127.0.0.1:9978/proxy?do=pan&url=https%3A%2F%2Fx").is_none());
        assert!(unwrap_source_local_proxy("http://127.0.0.1:8080/secret?url=https%3A%2F%2Fx").is_none());
        assert!(unwrap_source_local_proxy("https://example.com/proxy?do=py&url=https%3A%2F%2Fx").is_none());
    }
}
