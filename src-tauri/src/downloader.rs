// downloader.rs — 片源下载到本地
//
// ## 支持什么
//
// 在线片源给出的地址只有两类，处理方式完全不同：
//
// | 类型 | 处理 |
// |---|---|
// | **直链 mp4/flv/ts** | 直接流式下载到文件 |
// | **HLS（m3u8）** | 解析播放列表 → 逐个下载分片 → 按顺序拼接 → 存成 .ts |
//
// m3u8 是绝大多数点播源的形态，所以第二种是重点。
//
// ## 为什么拼成 .ts 而不是转 mp4
//
// 转 mp4 需要 ffmpeg（几十 MB），便携版不该带。
// 而 **.ts 本身就是可播放的容器**，mpv/内置播放器都能直接放，
// 甚至能边下边看。所以保持 .ts 是零依赖且可用的选择。
//
// ## 断点与进度
//
// 下载是长任务（一部剧几百 MB），必须有进度回调。
// 这里用 channel 把进度推给调用方，由它 emit 给前端。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::error::{Error, Result};

/// 下载进度事件
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    /// 0~100；未知总大小时为 -1
    pub percent: f64,
    /// 已下载字节
    pub downloaded: u64,
    /// 总字节（未知为 0）
    pub total: u64,
    /// 当前阶段描述
    pub stage: String,
    /// 已下载分片 / 总分片（仅 HLS）
    pub segment_done: u32,
    pub segment_total: u32,
}

/// 用于取消下载
#[derive(Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// 判断地址是否为 HLS 播放列表
pub fn is_hls(url: &str) -> bool {
    let u = url.split('?').next().unwrap_or(url).to_lowercase();
    u.ends_with(".m3u8") || u.ends_with(".m3u")
}

/// 从片名生成安全的文件名（去掉 Windows 非法字符）
pub fn safe_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 32 => '_',
            c => c,
        })
        .collect();
    let t = cleaned.trim().trim_matches('.').to_string();
    if t.is_empty() {
        "video".to_string()
    } else {
        // 限制长度，避免路径过长
        t.chars().take(80).collect()
    }
}

/// 下载一个直链文件。
pub async fn download_direct(
    client: &reqwest::Client,
    url: &str,
    headers: &std::collections::HashMap<String, String>,
    dest: &Path,
    cancel: CancelToken,
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<u64> {
    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| Error::Net(format!("请求失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(Error::Net(format!("HTTP {}", resp.status())));
    }
    let total = resp.content_length().unwrap_or(0);

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::File::create(dest)?;
    let mut downloaded: u64 = 0;
    let mut stream = resp;
    // 边收边写，避免把整个文件读进内存
    while let Some(chunk) = stream
        .chunk()
        .await
        .map_err(|e| Error::Net(format!("读取数据失败：{e}")))?
    {
        if cancel.is_cancelled() {
            let _ = std::fs::remove_file(dest);
            return Err(Error::Internal("下载已取消".into()));
        }
        file.write_all(&chunk)?;
        downloaded += chunk.len() as u64;
        let percent = if total > 0 {
            (downloaded as f64 / total as f64) * 100.0
        } else {
            -1.0
        };
        on_progress(DownloadProgress {
            percent,
            downloaded,
            total,
            stage: "下载中".into(),
            segment_done: 0,
            segment_total: 0,
        });
    }
    file.flush()?;
    Ok(downloaded)
}

/// 解析 m3u8，取出所有分片的绝对地址。
///
/// 处理要点：
/// - 相对路径要基于 m3u8 自身地址补全
/// - `#EXT-X-STREAM-INF` 主播放列表要选一个码率（取第一个 media 行）
/// - 忽略注释与空行
pub fn parse_m3u8(content: &str, base_url: &str) -> std::result::Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut expect_next_uri = false;
    let mut is_master = false;

    // 先判断是不是「主列表」（含 STREAM-INF）
    if content.contains("#EXT-X-STREAM-INF") {
        is_master = true;
    }

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF") {
            let _ = rest;
            expect_next_uri = true;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        // 非注释行 = 一个地址
        let abs = if line.starts_with("http://") || line.starts_with("https://") {
            line.to_string()
        } else {
            join_url(base_url, line)
        };
        out.push(abs);
        if is_master {
            // 主列表只需第一个子播放列表（最大码率通常排第一）
            return Ok(out);
        }
        expect_next_uri = false;
    }
    let _ = expect_next_uri;
    Ok(out)
}

/// 把相对地址拼到 base 上
fn join_url(base: &str, rel: &str) -> String {
    if rel.starts_with("http://") || rel.starts_with("https://") {
        return rel.to_string();
    }
    // 取 base 的目录部分
    let base_no_query = base.split('?').next().unwrap_or(base);
    let dir = match base_no_query.rfind('/') {
        Some(i) => &base_no_query[..=i],
        None => base_no_query,
    };
    if rel.starts_with('/') {
        // 绝对路径：取 scheme + host
        if let Some(pos) = base_no_query.find("://") {
            let after = &base_no_query[pos + 3..];
            if let Some(slash) = after.find('/') {
                return format!("{}{}", &base_no_query[..pos + 3 + slash], rel);
            }
        }
    }
    format!("{dir}{rel}")
}

/// 下载 HLS 并拼接成单个 .ts 文件。
pub async fn download_hls(
    client: &reqwest::Client,
    url: &str,
    headers: &std::collections::HashMap<String, String>,
    dest: &Path,
    cancel: CancelToken,
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<u64> {
    // 1. 拉取播放列表
    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let text = req
        .send()
        .await
        .map_err(|e| Error::Net(format!("拉取播放列表失败：{e}")))?
        .text()
        .await
        .map_err(|e| Error::Net(format!("读取播放列表失败：{e}")))?;

    let mut segs = parse_m3u8(&text, url).map_err(Error::Protocol)?;

    // 若拿到的是主列表（只有 1 条且不是 .ts），再拉一层
    if segs.len() == 1 && !segs[0].contains(".ts") && is_hls(&segs[0]) {
        let sub = &segs[0];
        let mut req2 = client.get(sub);
        for (k, v) in headers {
            req2 = req2.header(k.as_str(), v.as_str());
        }
        if let Ok(r2) = req2.send().await {
            if let Ok(t2) = r2.text().await {
                segs = parse_m3u8(&t2, sub).map_err(Error::Protocol)?;
            }
        }
    }

    if segs.is_empty() {
        return Err(Error::Protocol("播放列表里没有分片".into()));
    }

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::File::create(dest)?;
    let total_segs = segs.len() as u32;
    let mut written: u64 = 0;

    for (i, seg) in segs.iter().enumerate() {
        if cancel.is_cancelled() {
            drop(file);
            let _ = std::fs::remove_file(dest);
            return Err(Error::Internal("下载已取消".into()));
        }
        let mut req = client.get(seg);
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        match req.send().await {
            Ok(r) if r.status().is_success() => match r.bytes().await {
                Ok(b) => {
                    file.write_all(&b)?;
                    written += b.len() as u64;
                }
                Err(_) => continue, // 单片失败不中断整体
            },
            _ => continue,
        }
        // 进度按分片数算（HLS 没有准确总大小）
        on_progress(DownloadProgress {
            percent: ((i + 1) as f64 / total_segs as f64) * 100.0,
            downloaded: written,
            total: 0,
            stage: "下载分片".into(),
            segment_done: (i + 1) as u32,
            segment_total: total_segs,
        });
    }
    file.flush()?;
    Ok(written)
}

/// 下载入口：自动判断直链还是 HLS。
pub async fn download(
    client: &reqwest::Client,
    url: &str,
    headers: &std::collections::HashMap<String, String>,
    dir: &str,
    filename: &str,
    cancel: CancelToken,
    on_progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf> {
    let safe = safe_filename(filename);
    if is_hls(url) {
        let dest = Path::new(dir).join(format!("{safe}.ts"));
        download_hls(client, url, headers, &dest, cancel, on_progress).await?;
        Ok(dest)
    } else {
        // 直链：保留原扩展名，取不到就用 .mp4
        let ext = url
            .split('?')
            .next()
            .unwrap_or(url)
            .rsplit('.')
            .next()
            .filter(|e| e.len() <= 4 && e.chars().all(|c| c.is_ascii_alphanumeric()))
            .unwrap_or("mp4")
            .to_lowercase();
        let dest = Path::new(dir).join(format!("{safe}.{ext}"));
        download_direct(client, url, headers, &dest, cancel, on_progress).await?;
        Ok(dest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 识别hls地址() {
        assert!(is_hls("https://a.com/b/index.m3u8"));
        assert!(is_hls("https://a.com/b/index.m3u8?token=1"));
        assert!(!is_hls("https://a.com/b/c.mp4"));
    }

    #[test]
    fn 文件名去掉非法字符() {
        assert_eq!(safe_filename("a/b:c*d?"), "a_b_c_d_");
        assert_eq!(safe_filename(""), "video");
    }

    #[test]
    fn 解析分片列表() {
        let m3u = "#EXTM3U\n#EXTINF:10,\nseg1.ts\n#EXTINF:10,\nseg2.ts\n";
        let segs = parse_m3u8(m3u, "https://a.com/x/index.m3u8").unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0], "https://a.com/x/seg1.ts");
    }

    #[test]
    fn 相对路径补全() {
        let m3u = "#EXTM3U\n/abs/seg1.ts\n";
        let segs = parse_m3u8(m3u, "https://a.com/x/y/index.m3u8").unwrap();
        assert_eq!(segs[0], "https://a.com/abs/seg1.ts");
    }

    #[test]
    fn 主列表取第一个子列表() {
        let m3u = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2000000\nhigh/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=500000\nlow/index.m3u8\n";
        let segs = parse_m3u8(m3u, "https://a.com/v/master.m3u8").unwrap();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0], "https://a.com/v/high/index.m3u8");
    }
}
