//! 频道健康探测。
//!
//! 目标：在用户点进列表前就知道哪些台是死的——"列表里全是死台"是同类产品最常见的体验问题。
//!
//! 策略：并发有限（默认 8 路），单路 4 秒硬超时，只读前 32KB 就断开，
//! 避免对源站造成压力，也避免拖慢整体耗时。

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::stream::{FuturesUnordered, StreamExt};
use tokio::sync::Semaphore;

use crate::model::{Health, LiveChannel, ProbeResult};

/// 探测并发上限。太高会被源站限流，太低则上千频道要几分钟。
const PROBE_CONCURRENCY: usize = 8;
const PROBE_TIMEOUT_MS: u64 = 4_000;
/// 读到多少字节即可认为"活着"。
const ALIVE_BYTES: usize = 32 * 1024;

pub struct ProbeOutcome {
    pub results: Vec<ProbeResult>,
    pub elapsed_ms: u64,
}

/// 批量探测。返回结果与输入顺序无关（按 id 匹配）。
pub async fn probe_all(
    channels: Vec<LiveChannel>,
    client: Arc<reqwest::Client>,
) -> ProbeOutcome {
    let started = Instant::now();
    let sem = Arc::new(Semaphore::new(PROBE_CONCURRENCY));
    let mut futs = FuturesUnordered::new();

    for ch in channels {
        let sem = sem.clone();
        let client = client.clone();
        futs.push(async move {
            let _permit = sem.acquire().await.ok();
            probe_one(&ch, client).await
        });
    }

    let mut results = Vec::new();
    while let Some(r) = futs.next().await {
        results.push(r);
    }

    ProbeOutcome {
        results,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
}

/// 探测单个频道：依次尝试各线路，第一条可用即返回。
async fn probe_one(ch: &LiveChannel, client: Arc<reqwest::Client>) -> ProbeResult {
    if ch.urls.is_empty() {
        return ProbeResult { id: ch.id.clone(), health: Health::Dead, latency_ms: None };
    }

    for url in &ch.urls {
        // 组播地址无法用 HTTP 探测，跳过（由 relay 的"无数据熔断"负责）。
        let kind = super::classify_url(url);
        if !kind.is_direct() {
            continue;
        }
        let started = Instant::now();
        match tokio::time::timeout(
            Duration::from_millis(PROBE_TIMEOUT_MS),
            try_read_head(&client, url),
        )
        .await
        {
            Ok(Ok(())) => {
                let ms = started.elapsed().as_millis() as u32;
                let health = if ms > 2_500 { Health::Slow } else { Health::Ok };
                return ProbeResult {
                    id: ch.id.clone(),
                    health,
                    latency_ms: Some(ms),
                };
            }
            _ => continue,
        }
    }

    ProbeResult { id: ch.id.clone(), health: Health::Dead, latency_ms: None }
}

/// 只读少量字节就断开。
async fn try_read_head(client: &reqwest::Client, url: &str) -> Result<(), ()> {
    use futures::StreamExt;

    let resp = client
        .get(url)
        .header("User-Agent", "mediahub-probe/1.0")
        .send()
        .await
        .map_err(|_| ())?;

    if !resp.status().is_success() && resp.status().as_u16() >= 400 {
        return Err(());
    }

    let mut got = 0usize;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else { return Err(()) };
        got += chunk.len();
        if got >= ALIVE_BYTES {
            return Ok(());
        }
    }
    // 流提前结束：如果拿到过数据也算活（有些台单次 push 很短）。
    if got > 0 {
        Ok(())
    } else {
        Err(())
    }
}

/// 把探测结果合并回频道列表（原地更新 health/latency）。
pub fn apply(results: &[ProbeResult], groups: &mut [crate::model::LiveGroup]) {
    use std::collections::HashMap;
    let map: HashMap<&str, &ProbeResult> =
        results.iter().map(|r| (r.id.as_str(), r)).collect();
    for g in groups.iter_mut() {
        for ch in g.channels.iter_mut() {
            if let Some(r) = map.get(ch.id.as_str()) {
                ch.health = r.health;
                ch.latency_ms = r.latency_ms;
            }
        }
    }
}

/// 构造探测用的共享 client（keep-alive、连接超时、不跟随无限重定向）。
pub fn build_client() -> Arc<reqwest::Client> {
    Arc::new(
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_millis(PROBE_TIMEOUT_MS))
            .redirect(reqwest::redirect::Policy::limited(3))
            .pool_max_idle_per_host(4)
            .build()
            .expect("构造 HTTP client 失败"),
    )
}
