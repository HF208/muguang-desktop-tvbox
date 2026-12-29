//! DoH（DNS over HTTPS）自动域名解析。
//!
//! ## 为什么需要
//!
//! 大型聚合订阅里大量源站域名会被运营商 / 本地 DNS 污染或拦截：
//! 同一个域名用系统 DNS 解析会得到错误 IP 或直接失败，而经 DoH 查询可以
//! 得到真实地址（实测 fanclq.xyz、igjada.jingwoo.cc、slapibf.com 等）。
//!
//! 这里实现 reqwest 的自定义 `Resolve`：对公开域名先查阿里 / 腾讯 DoH，
//! 失败时再回退系统解析；IP 直连、localhost 不经过 DoH。结果带 TTL 缓存，
//! 不拖慢同一域名的重复请求。CMS / 订阅 / 图片代理 / 播放代理都复用主
//! HTTP client，因此自动获得该能力。
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

#[derive(Clone)]
struct CacheEntry {
    ips: Vec<IpAddr>,
    expires: Instant,
}

#[derive(serde::Deserialize)]
struct DohResp {
    #[serde(default, rename = "Answer")]
    answer: Vec<DohItem>,
}

#[derive(serde::Deserialize)]
struct DohItem {
    #[serde(rename = "type")]
    kind: u16,
    #[serde(default)]
    data: String,
    #[serde(default, rename = "TTL")]
    ttl: u64,
}

#[derive(Clone)]
pub struct DohResolver {
    client: reqwest::Client,
    cache: Arc<Mutex<HashMap<String, CacheEntry>>>,
}

impl Default for DohResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl DohResolver {
    pub fn new() -> Self {
        // 内层 client 用系统 DNS 解析 DoH 服务自身；不能复用注入 DoH 的外层
        // client，否则查询 DoH 域名时会无限递归。
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_millis(2000))
            .timeout(Duration::from_millis(2800))
            .user_agent("Muguang-DoH/1.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    async fn query(&self, host: &str) -> Option<(Vec<IpAddr>, Duration)> {
        const ENDPOINTS: &[(&str, &str)] = &[
            ("https://dns.alidns.com/resolve", "application/dns-json"),
            ("https://doh.pub/dns-query", "application/dns-json"),
        ];
        for (endpoint, accept) in ENDPOINTS {
            let resp = match self
                .client
                .get(*endpoint)
                .query(&[("name", host), ("type", "A")])
                .header("accept", *accept)
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => r,
                _ => continue,
            };
            let body: DohResp = match resp.json().await {
                Ok(v) => v,
                Err(_) => continue,
            };
            let mut ips: Vec<IpAddr> = Vec::new();
            let mut min_ttl = 300u64;
            for item in body.answer.iter().filter(|x| x.kind == 1) {
                if let Ok(ip) = item.data.parse::<IpAddr>() {
                    if !ips.contains(&ip) {
                        ips.push(ip);
                    }
                    if item.ttl > 0 {
                        min_ttl = min_ttl.min(item.ttl);
                    }
                }
            }
            if !ips.is_empty() {
                let secs = min_ttl.clamp(30, 600);
                return Some((ips, Duration::from_secs(secs)));
            }
        }
        None
    }
}

impl Resolve for DohResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_ascii_lowercase();
        // 必须克隆成 owned 值，否则 async move 会捕获 &self，无法满足 'static
        let client: DohResolver = (*self).clone();
        Box::pin(async move {
            // IP 字面量与 localhost 不走 DoH
            if host.parse::<IpAddr>().is_ok()
                || host == "localhost"
                || host.ends_with(".localhost")
                || host.is_empty()
            {
                let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                    .await
                    .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                    .collect();
                return Ok(Box::new(addrs.into_iter()) as Addrs);
            }
            if let Some(entry) = client.cache.lock().get(&host).cloned() {
                if Instant::now() < entry.expires {
                    return Ok(Box::new(
                        entry.ips.into_iter().map(|ip| SocketAddr::new(ip, 0)),
                    ) as Addrs);
                }
            }
            if let Some((ips, ttl)) = client.query(&host).await {
                client.cache.lock().insert(
                    host.clone(),
                    CacheEntry {
                        ips: ips.clone(),
                        expires: Instant::now() + ttl,
                    },
                );
                return Ok(Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0))) as Addrs);
            }
            // DoH 都不可用时回退系统 DNS，不阻断正常站点的访问
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}
