//! 直播模块：协议收敛 + 组播中继 + 健康探测 + EPG。
//!
//! 核心设计：**mpv 永远只面对 HTTP / RTSP / RTMP 三种协议**。
//! 裸 UDP/RTP 组播由 `relay` 转成本地 HTTP，由此获得四个能力：
//! 多网卡显式绑定、header 注入、无数据熔断、组播地址不外泄。

pub mod epg;
pub mod probe;
pub mod playlist;
pub mod relay;

pub use epg::EpgStore;
pub use probe::probe_all;
pub use relay::RelayManager;

/// 把一个播放地址归一化成 mpv 可直接消费的 URL。
///
/// 处理三种情况：
/// 1. 已经是 http/rtsp/rtmp 等 → 原样返回。
/// 2. `udp://@239.x.x.x:port` / `rtp://@...` 裸组播 → 交由 relay 转换。
/// 3. 自定义 scheme（`p3p://` `mitv://` `proxy://` 等）→ 返回 Err，
///    由上层决定是走 WebView 解析还是丢弃。
pub fn classify_url(url: &str) -> UrlKind {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("udp://") || lower.starts_with("rtp://") || lower.starts_with("igmp://") {
        return UrlKind::Multicast;
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        // udpxy / msd_lite 形态：http://ip:port/udp/239.1.1.1:1234
        if lower.contains("/udp/") || lower.contains("/rtp/") {
            return UrlKind::HttpProxy;
        }
        return UrlKind::Http;
    }
    if lower.starts_with("rtsp://") {
        return UrlKind::Rtsp;
    }
    if lower.starts_with("rtmp://") || lower.starts_with("rtmps://") {
        return UrlKind::Rtmp;
    }
    if lower.starts_with("file://") {
        return UrlKind::File;
    }
    UrlKind::Custom
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlKind {
    Http,
    HttpProxy,
    Rtsp,
    Rtmp,
    Multicast,
    File,
    Custom,
}

impl UrlKind {
    /// 是否可以直接交给 mpv。
    pub fn is_direct(self) -> bool {
        matches!(
            self,
            UrlKind::Http | UrlKind::HttpProxy | UrlKind::Rtsp | UrlKind::Rtmp | UrlKind::File
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            UrlKind::Http => "HTTP",
            UrlKind::HttpProxy => "UDPXY",
            UrlKind::Rtsp => "RTSP",
            UrlKind::Rtmp => "RTMP",
            UrlKind::Multicast => "组播",
            UrlKind::File => "本地",
            UrlKind::Custom => "自定义",
        }
    }
}

/// 从 `udp://@239.1.1.1:1234` 之类的地址解析出 (组播IP, 端口)。
pub fn parse_multicast(url: &str) -> Option<(String, u16)> {
    let s = url.trim();
    let s = s
        .strip_prefix("udp://")
        .or_else(|| s.strip_prefix("rtp://"))
        .or_else(|| s.strip_prefix("igmp://"))
        .or_else(|| s.strip_prefix("UDP://"))
        .or_else(|| s.strip_prefix("RTP://"))?;
    let s = s.trim_start_matches('@');
    // 允许附带参数：udp://@239.1.1.1:1234?fifo_size=1000
    let s = s.split('?').next().unwrap_or(s);
    let (ip, port) = s.rsplit_once(':')?;
    let port: u16 = port.parse().ok()?;
    let ip = ip.trim_matches(|c| c == '[' || c == ']').to_string();
    if ip.is_empty() {
        return None;
    }
    Some((ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 识别各种地址类型() {
        assert_eq!(classify_url("http://a/b.m3u8"), UrlKind::Http);
        assert_eq!(classify_url("https://a/b.m3u8"), UrlKind::Http);
        assert_eq!(classify_url("http://192.168.1.1:4022/udp/239.1.1.1:1234"), UrlKind::HttpProxy);
        assert_eq!(classify_url("rtsp://a/b"), UrlKind::Rtsp);
        assert_eq!(classify_url("rtmp://a/b"), UrlKind::Rtmp);
        assert_eq!(classify_url("udp://@239.1.1.1:1234"), UrlKind::Multicast);
        assert_eq!(classify_url("rtp://@239.1.1.1:1234"), UrlKind::Multicast);
        assert_eq!(classify_url("p3p://abc"), UrlKind::Custom);
    }

    #[test]
    fn 解析组播地址() {
        assert_eq!(
            parse_multicast("udp://@239.1.1.1:1234"),
            Some(("239.1.1.1".to_string(), 1234))
        );
        assert_eq!(
            parse_multicast("rtp://239.1.1.1:5000?fifo_size=1000"),
            Some(("239.1.1.1".to_string(), 5000))
        );
        assert_eq!(parse_multicast("http://a/b"), None);
    }
}
