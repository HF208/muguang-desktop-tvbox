//! 本地流代理：把「需要特殊请求头才能播」的地址转成本地 `http://127.0.0.1:<port>/s/<token>`。
//!
//! ## 为什么必须有它（这是「哔哩/芒果能搜到、能出集、点播放黑屏」的真凶）
//!
//! 内置播放内核是 WebView2 里的 `<video>`。HTML 规范里 **`<video src>` 无法
//! 自定义请求头** —— Referer / User-Agent / Cookie 都不受控：
//!
//! - `Referer` 由浏览器自动填写（这里是 `tauri://localhost/`），不可能
//!   改成 `https://www.bilibili.com`；
//! - `User-Agent` 是 WebView2 自己的；
//! - `Cookie` 完全没有通道。
//!
//! 而这两家官源给的直链**全都校验 Referer**：
//!
//! ```text
//! https://upos-szbyjkm8g1.bilivideo.com/upgcxcode/90/22/…/875212290_da1-1-30080.m4s?…
//! ```
//!
//! 源 `play()` 明明一起返回了
//! `header: { Referer: "https://www.bilibili.com", User-Agent: … }`，
//! 但前端拿到手后**没有任何办法把它送给 `<video>`**，
//! 结果 CDN 直接 403 → 画面全黑。
//!
//! mpv 内核不存在这个问题（`ipc.rs` 的 `loadfile` 会用
//! `referrer` / `http-header-fields` 设进去），所以症状表现为
//! 「切到 mpv 偶尔能播、内置永远黑屏」。
//!
//! ## 做法
//!
//! 在 Rust 里起一个只绑 `127.0.0.1` 的小 HTTP 服务：
//!
//! 1. 前端把「原始地址 + 请求头」登记进来，换回一个本地地址；
//! 2. `<video>` / hls.js / mpegts.js 只请求这个本地地址（无需任何头）；
//! 3. 代理在服务端**补上那些头**去请求真实 CDN，把响应流原样转发。
//!
//! 顺带解决 HLS 的另一个坑：m3u8 里的分片地址是相对的，只代理播放列表
//! 本身的话，分片仍会打到原始域名（同样 403）。所以这里会把播放列表
//! **改写**一遍 —— 分片、`EXT-X-KEY`、`EXT-X-MAP` 的 URI 全部换成代理地址。
//!
//! ## 安全
//!
//! - 只绑 `127.0.0.1`，不绑 `0.0.0.0`（避免 Windows 防火墙弹窗）；
//! - 路径带随机 token，别的本机进程猜不到，不会被当成开放代理；
//! - 只登记 http/https 地址（拒绝 `file:` 之类的本地文件读取）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use futures::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;

use crate::error::{Error, Result};

/// 单次请求头读取上限。正常浏览器请求 1~2KB，给 16KB 绰绰有余。
const MAX_HEAD: usize = 16 * 1024;
/// 认为「小到可以整段读下来判断是不是 m3u8」的体积上限。
const PLAYLIST_SNIFF_MAX: u64 = 8 * 1024 * 1024;
/// 路由表上限：超过就整体清掉重来（避免长时间播放把内存吃掉）。
const MAX_ROUTES: usize = 4096;

/// 一条代理路由：原始地址 + 请求时该补的头。
#[derive(Debug, Clone)]
struct Route {
    url: String,
    headers: HashMap<String, String>,
    /// 上游真实总字节数（惰性探测并缓存；0/None 表示没探到）。
    ///
    /// ── 为什么需要它 ──
    /// 源 JVM 的 `/proxy?do=pan` 网盘代理（百度原画 / 夸克无限）回
    /// `206 Partial Content` 时**不带 `Content-Range`，也不带
    /// `Content-Length`**。mpv / ffmpeg 的 libcurl 收到这种 206 会认为
    /// 「服务器支持 Range，但总长度未知」（`size=-1`）：
    ///   · 百度原画 MP4（moov 在文件尾）：FFmpeg 读不到末尾 moov，报
    ///     `moov atom not found` / `avformat_open_input() failed` → 无法播放；
    ///   · 夸克 MKV（Cues 索引在文件尾）：mpv 拖动时按 `seekable=1` 去
    ///     seek 到文件尾取索引，libcurl 因无 Content-Range 回
    ///     `unexpected reply with offset -1` → 拖动直接卡死或 EOF。
    /// 所以宿主代理在转发这种响应时，按客户端请求的区间补上真实的
    /// `Content-Range: bytes a-b/total` 与 `Content-Length`（total 通过
    /// 容器头里的 MP4 box / MKV EBML 长度算出，并缓存到本路由）。
    ///
    /// 带固定区间的 MPD/HLS 分片路由不需要探测（上游本身已有头）。
    total_size: Arc<tokio::sync::Mutex<Option<u64>>>,
    /// 固定字节区间 `(start, end)`（含两端）。
    ///
    /// ## 为什么需要（这是拖动卡顿的根治点）
    ///
    /// 我们把 SegmentBase 型 MPD 转成 HLS 时，每个分片用
    /// `#EXT-X-BYTERANGE:<len>@<off>` 声明区间。但实测 mpv 的 ffmpeg
    /// hls demuxer **只认 offset、不认 length**：
    ///
    /// ```text
    /// m3u8 声明   : 5631283@1381615739   （单片 5.4MB）
    /// 实际请求    : bytes=1749073920-2451721450  （跨 700MB）
    /// ```
    ///
    /// 一次拉几百 MB，拖动当然要等很久 —— 这就是「拖了不动」的真因。
    ///
    /// 所以给每个分片一个独立 token，并在路由里**钉死区间**：不管
    /// 客户端要多少，代理只回这一段。ffmpeg 拿到的就是精确一片，
    /// seek 立即生效。
    fixed_range: Option<(u64, u64)>,
}

/// 流代理。全局单例，挂在 `AppState` 上。
pub struct StreamProxy {
    http: Arc<reqwest::Client>,
    routes: Arc<RwLock<HashMap<String, Route>>>,
    /// 监听端口。首次 `route()` 时才绑定（不点播放就不占端口）。
    port: Arc<RwLock<Option<u16>>>,
    counter: AtomicU64,
}

impl StreamProxy {
    pub fn new(http: Arc<reqwest::Client>) -> Arc<Self> {
        // ★ 流代理**不能**继承全局 client 的 30 秒总超时。
        //
        // 全局 client（lib.rs）设了 `.timeout(30s)`：那是给「一次性请求」
        // （订阅拉取、接口调用、海报下载）用的。而这里要转发的是**整部片子**
        // ——网盘直链 4GB，按 2MB/s 也要半小时。沿用 30 秒总超时会在大约
        // 30 秒时把连接掐掉，表现为「看着好好的突然断流/卡死」，而且日志里
        // 只会看到一次 source 读失败，很难联想到超时。
        //
        // 这里单独建一个「无总超时、只保留连接超时」的 client：
        // - 连接超时 10 秒：真连不上要尽快失败，不能让播放器干等；
        // - 不做整体 timeout：流式响应本身会持续很久，由调用方按需断开。
        let stream_http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .user_agent("Muguang/1.0")
            // 与全局 client 保持一致：TVBox 源里大量自签名证书
            .danger_accept_invalid_certs(true)
            .build()
            .map(|c| Arc::new(c))
            .unwrap_or(http);

        Arc::new(StreamProxy {
            http: stream_http,
            routes: Arc::new(RwLock::new(HashMap::new())),
            port: Arc::new(RwLock::new(None)),
            counter: AtomicU64::new(1),
        })
    }

    /// 确保本地服务已启动，返回端口。
    pub async fn ensure_started(&self) -> Result<u16> {
        if let Some(p) = *self.port.read().await {
            return Ok(p);
        }
        let mut guard = self.port.write().await;
        // 双重检查：等锁期间可能已被别的调用启动
        if let Some(p) = *guard {
            return Ok(p);
        }

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| Error::Net(format!("启动流代理失败：{e}")))?;
        let port = listener
            .local_addr()
            .map_err(|e| Error::Net(e.to_string()))?
            .port();
        *guard = Some(port);
        drop(guard);

        let routes = self.routes.clone();
        let http = self.http.clone();
        let local_base = format!("http://127.0.0.1:{port}");

        tokio::spawn(async move {
            loop {
                let (stream, _peer) = match listener.accept().await {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("[WARN][proxy] accept 失败：{e}");
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        continue;
                    }
                };
                let routes = routes.clone();
                let http = http.clone();
                let local_base = local_base.clone();
                tokio::spawn(async move {
                    // 单个连接的任何错误都不该影响其它播放
                    let _ = serve_one(stream, routes, http, local_base).await;
                });
            }
        });

        eprintln!("[INFO][proxy] 流代理已启动：127.0.0.1:{port}");
        Ok(port)
    }

    /// 登记一条路由，返回本地播放地址。
    pub async fn route(&self, url: &str, headers: &HashMap<String, String>) -> Result<String> {
        let port = self.ensure_started().await?;
        let n = self.counter.fetch_add(1, Ordering::SeqCst) as usize;
        let token = put_route(&self.routes, url, headers, n).await;
        // ## 路径要带原扩展名
        //
        // 前端 `classifyMedia()` 是按**路径后缀**决定解码通道的：
        // `.m3u8` → hls.js、`.flv/.ts` → mpegts.js、其余 → 原生 `<video>`。
        //
        // 代理地址如果只有一个纯 token（`/s/a1b2c3`），扩展名信息就丢了，
        // 于是 m3u8 会被判成「原生直链」→ 直接 `v.src = url` →
        // Chromium 吞不下 HLS 播放列表 → 画面依旧黑屏。
        //
        // 把原后缀拼回路径尾，前端就能照常分流（服务端查表时剥掉它）。
        let ext = url_extension(url);
        Ok(format!("http://127.0.0.1:{port}/s/{token}{ext}"))
    }
}

/// 取 URL 路径的媒体扩展名（含点），认不出来就返回空串。
fn url_extension(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let last = path.rsplit('/').next().unwrap_or("");
    match last.rsplit_once('.') {
        Some((_, e)) if !e.is_empty() && e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()) => {
            format!(".{}", e.to_ascii_lowercase())
        }
        _ => String::new(),
    }
}

/// 登记（或复用）一条路由，返回 token。
async fn put_route(
    routes: &Arc<RwLock<HashMap<String, Route>>>,
    url: &str,
    headers: &HashMap<String, String>,
    seq: usize,
) -> String {
    put_route_ranged(routes, url, headers, seq, None).await
}

async fn put_route_ranged(
    routes: &Arc<RwLock<HashMap<String, Route>>>,
    url: &str,
    headers: &HashMap<String, String>,
    seq: usize,
    fixed_range: Option<(u64, u64)>,
) -> String {
    // 同地址 + 同头 → 复用已有 token。播放列表反复刷新时
    // （一个长片单能刷几千次）不这样做会瞬间把路由表撑爆。
    {
        let r = routes.read().await;
        for (tok, v) in r.iter() {
            if v.url == url && v.headers == *headers {
                return tok.clone();
            }
        }
    }

    let mut r = routes.write().await;
    if r.len() >= MAX_ROUTES {
        // 简单粗暴但够用：播放中最需要的是最近登记的那几条，
        // 清空后 hls.js 会重取播放列表并重新登记。宁可偶发重取，
        // 也不要无界增长。
        r.clear();
        eprintln!("[INFO][proxy] 路由表已达上限，已重置");
    }
    let mut buf = String::with_capacity(64);
    buf.push_str(url);
    buf.push('\u{1}');
    buf.push_str(&seq.to_string());
    let token = format!("{:012x}{:04x}", fnv1a(buf.as_bytes()), seq & 0xffff);
    r.insert(
        token.clone(),
        Route {
            url: url.to_string(),
            headers: headers.clone(),
            total_size: Arc::new(tokio::sync::Mutex::new(None)),
            fixed_range,
        },
    );
    token
}

/// 处理一个连接。浏览器对 `<video>` 会按 Range 分段取，所以这里
/// 一个连接只处理一个请求、回 `Connection: close`，让浏览器自己重连 ——
/// 比实现 keep-alive 状态机简单得多，而且完全不影响播放。
async fn serve_one(
    mut stream: TcpStream,
    routes: Arc<RwLock<HashMap<String, Route>>>,
    http: Arc<reqwest::Client>,
    local_base: String,
) -> Result<()> {
    // ── 读请求头 ──
    let mut buf: Vec<u8> = Vec::with_capacity(2048);
    loop {
        let mut tmp = [0u8; 1024];
        let n = match tokio::time::timeout(std::time::Duration::from_secs(8), stream.read(&mut tmp))
            .await
        {
            Ok(Ok(n)) => n,
            Ok(Err(e)) => return Err(Error::Io(e)),
            Err(_) => return Err(Error::Timeout(8_000)),
        };
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= MAX_HEAD {
            break;
        }
    }

    let head = String::from_utf8_lossy(&buf).to_string();
    let mut lines = head.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
    let path = parts.next().unwrap_or("/").to_string();

    // 诊断：把每个到达代理的请求记到 data/logs/proxy.log。
    // dash.js 拖动时应该连发一串 Range 请求；如果这个文件里没有记录，
    // 说明请求压根没到代理（问题在 dash.js 侧），而不是代理转发失败。
    {
        // 带上 Range 才看得出「是不是拖动/分段请求」。dash.js 的
        // SegmentBase 方案下，一次拖动会打出一串 `Range: bytes=a-b`。
        //
        // 注意：不能复用上面的 `lines` 迭代器 —— 它已经被 `next()`
        // 消耗过（请求行），再 `find` 会漏掉开头几行。这里重新切一遍。
        let rg = head
            .split("\r\n")
            .find(|l| l.to_ascii_lowercase().starts_with("range:"))
            .map(|l| l[6..].trim().to_string())
            .unwrap_or_default();
        proxy_trace(&format!("REQ {method} {path} range={rg}"));
    }

    // 交错的 "OPTIONS"（HLS 跨域预检）直接放行
    if method == "OPTIONS" {
        let _ = stream
            .write_all(
                b"HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: *\r\nAccess-Control-Allow-Methods: GET,HEAD,OPTIONS\r\nConnection: close\r\n\r\n",
            )
            .await;
        return Ok(());
    }

    // ── 子播放列表 `/sub/<token>.m3u8` ──
    //
    // master playlist 里音频/视频各自的子列表走这里。内容在生成
    // master 时就已算好（分片 token 全部登记过），这里直接回缓存。
    if let Some(restp) = path.strip_prefix("/sub/") {
        let tok = restp
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim_end_matches(".m3u8")
            .to_string();
        let body = {
            let g = SUB_PLAYLISTS.lock().await;
            g.get(&tok).map(|(_, c)| c.clone())
        };
        match body {
            Some(text) => {
                let b = text.into_bytes();
                let h = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
                    b.len()
                );
                let _ = stream.write_all(h.as_bytes()).await;
                let _ = stream.write_all(&b).await;
                let _ = stream.shutdown().await;
                return Ok(());
            }
            None => return write_error(&mut stream, "子播放列表不存在").await,
        }
    }

    // ── 取 token（路径形如 /s/<token>）──
    let token = path
        .trim_start_matches('/')
        .strip_prefix("s/")
        .unwrap_or("")
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_string();
    // 剥掉 `route()` 拼上的扩展名（`.m3u8` / `.ts` …），只留 token 本体
    let token = match token.rsplit_once('.') {
        Some((t, e)) if !t.is_empty() && e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()) => {
            t.to_string()
        }
        _ => token,
    };

    let route = if token.is_empty() {
        None
    } else {
        routes.read().await.get(&token).cloned()
    };
    let Some(route) = route else {
        // 浏览器偶尔会来探测 /favicon.ico 之类，直接 404 掉
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        return Ok(());
    };

    // ── Range 透传：拖动进度条全靠它 ──
    let mut range: Option<String> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("range") {
                range = Some(v.trim().to_string());
            }
        }
    }

    let mut req = http.request(
        if method == "HEAD" {
            reqwest::Method::HEAD
        } else {
            reqwest::Method::GET
        },
        &route.url,
    );
    for (k, v) in &route.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    /**
     * ## 固定区间只当「上限」，不能覆盖客户端要的起点
     *
     * 早先写成「无条件用 `bytes={a}-{b}`」，结果 mpv 请求
     * `bytes=933-` 时被改写成 `bytes=0-932`，回了 init 段的数据，
     * mpv 直接报：
     *
     * ```text
     * [e][curl] Server sent back unexpected reply with offset 0 (expected 933)
     * ```
     *
     * 正确语义：客户端要哪一段就给哪一段，但**不越过**这条路由被钉死
     * 的上限。这样既能阻止 ffmpeg「一次要 700MB」，又不会打乱它
     * 按 offset 取数据的顺序。
     */
    if let Some((lo, hi)) = route.fixed_range {
        let (want_lo, want_hi) = match &range {
            Some(r) => parse_range_start(r).unwrap_or((lo, hi)),
            None => (lo, hi),
        };
        let from = want_lo.max(lo);
        let to = want_hi.min(hi);
        if from > to {
            // 客户端要的区间完全在这条路由的范围之外。
            //
            // 注意**不能**回 502/416：mpv 会把它当成致命的流错误直接
            // 放弃整个播放（实测日志 `[e][curl] HTTP error 502`）。
            // 这里让步成「给本站范围」：多给一点数据无害（HTTP 允许
            // 服务端返回更大区间），而少给/报错会直接中断解码。
            req = req.header("Range", format!("bytes={lo}-{hi}"));
        } else {
            req = req.header("Range", format!("bytes={from}-{to}"));
        }
    } else if let Some(r) = &range {
        // 夸克 CDN：开放区间会被限速到 0.1MB/s。把 `bytes=N-` 封口成有界区间
        // （已知总长缓存就用它封到文件尾，否则封 64MiB）。
        let known_total = *route.total_size.lock().await;
        let bounded = bound_open_range(r, known_total);
        if &bounded != r {
            proxy_trace(&format!("  ^ 开放区间封口 {r} -> {bounded}（避开夸克开放式 Range 限速）"));
        }
        req = req.header("Range", bounded);
    }
    // `Accept: */*` 比浏览器的段请求头更不容易被 CDN 误判
    req = req.header("Accept", "*/*");

    /**
     * ## 网盘流：播放期间钉住源 JVM
     *
     * `route.url` 指向源 JVM 内部代理（`/proxy?do=pan` 等）时，
     * 播放器只会反复请求**我们**（宿主代理），源 JVM 那边再无业务调用。
     * 若不钉住，共享 JVM 会按 60 秒空闲被回收，`9978` 代理随之消失，
     * 播放中途直接断流。这里在转发前后成对 pin/unpin。
     *
     * 判据用 `do=pan` / `do=ali` / `do=uc` 等源代理特征 —— 普通 CDN 直链
     * 不需要（它们不依赖 JVM 存活）。
     */
    let is_pan_relay = {
        let u = route.url.to_ascii_lowercase();
        u.contains("/proxy?do=pan")
            || u.contains("/proxy?do=ali")
            || u.contains("/proxy?do=uc")
            || u.contains("/proxy?do=quark")
            || u.contains("/proxy?do=baidu")
            || u.contains("/proxy?do=drive")
    };
    /**
     * 用 RAII guard 保证成对释放。
     *
     * 这个函数在建立响应之后有 4 处提前 `return Ok(())`（整段读入后
     * 改写 m3u8/MPD、小体积嗅探等分支），逐一补 unpin 极易漏掉；
     * 一旦漏了，pin 计数永不归零，JVM 只能靠 4 小时超时自愈 ——
     * 「看了个网盘片，之后 JVM 再也不回收」正是这么来的。
     */
    struct PanPin(bool);
    impl Drop for PanPin {
        fn drop(&mut self) {
            if self.0 {
                crate::runtime::process::unpin_pan_stream();
            }
        }
    }
    if is_pan_relay {
        crate::runtime::process::pin_pan_stream();
    }
    let _pan_pin = PanPin(is_pan_relay);

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            return write_error(&mut stream, &format!("流代理取源失败：{e}")).await;
        }
    };

    let status = resp.status();
    proxy_trace(&format!(
        "  ^ source {} {}",
        status.as_u16(),
        resp.headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("-")
    ));
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut content_range = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let mut content_len = resp
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    // 上游 206 带完整 `Content-Range: bytes a-b/total` 时顺手把总长写进路由缓存：
    // 后续客户端发开放式 `bytes=offset-` 时，封口区间能直接封到文件尾（少一轮探测）。
    if let Some(cr) = content_range.as_deref() {
        if let Some(total) = parse_content_range_total(cr) {
            if let Ok(mut slot) = route.total_size.try_lock() {
                if slot.is_none() && total > 0 {
                    *slot = Some(total);
                }
            }
        }
    }
    // ── 网盘 JVM 代理的 206 缺 Content-Range / Content-Length ──
    //
    // 源里 `/proxy?do=pan` 返回的 206 只有 `Content-Type` 与
    // `Access-Control-Allow-Origin`，既没有 `Content-Range` 也没有
    // `Content-Length`。ffmpeg/libcurl 看到「206 但没区间头」会判成
    // size=-1：百度原画 MP4 读不到文件尾 moov → `moov atom not found`；
    // 夸克 MKV 拖动时按文件总长取尾部 Cues → 拿不到总长直接 EOF/卡死。
    // 这里在宿主代理层补出真实的区间头（总长按容器头推算并缓存）。
    if status.as_u16() == 206 && content_range.is_none() && route.fixed_range.is_none() {
        if let Some((lo, hi)) = range.as_deref().and_then(parse_range_start) {
            if let Some(total) = route_total_size(&http, &route).await {
                if total > 0 && lo < total {
                    let last = hi.min(total - 1);
                    let len = last - lo + 1;
                    content_range = Some(format!("bytes {lo}-{last}/{total}"));
                    if content_len.is_none() {
                        content_len = Some(len);
                    }
                    proxy_trace(&format!(
                        "  ^ 补齐区间头 Content-Range: bytes {lo}-{last}/{total}（上游缺区间/长度）"
                    ));
                }
            }
        }
    }

    let low = ctype.to_ascii_lowercase();
    let looks_hls = low.contains("mpegurl") || low.contains("m3u");
    // 有些 CDN 把 m3u8 标成 text/plain 或 application/octet-stream，
    // 体积小就整段读下来按 `#EXTM3U` 前缀识别。
    let small_enough = content_len.map(|l| l <= PLAYLIST_SNIFF_MAX).unwrap_or(true);

    // ## MPD 必须无条件走「读全量并转换」分支
    //
    // mpv 请求 MPD 时会带 `Range: bytes=0-`（它习惯性先探范围），
    // 于是 `content_range.is_some()` 为真，被下面那个 `small_enough &&
    // content_range.is_none()` 条件挡在门外 —— 结果 MPD 被当成普通大文件
    // 流式转发，原样交给 mpv 的 dash demuxer，seek 依旧卡死。
    //
    // 所以先单独判 MPD：不看 Range、不看体积，一律整段读下来做转换。
    let looks_mpd = route.url.to_ascii_lowercase().contains(".mpd")
        || ctype.to_ascii_lowercase().contains("dash+xml");
    if method == "GET" && (looks_hls || looks_mpd || (small_enough && content_range.is_none())) {
        let bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => return write_error(&mut stream, &format!("流代理读取失败：{e}")).await,
        };

        if is_playlist(&bytes) {
            let text = String::from_utf8_lossy(&bytes).to_string();
            let out = rewrite_playlist(&text, &route, &local_base, &routes).await;
            let body = out.into_bytes();
            let h = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(h.as_bytes()).await.map_err(Error::Io)?;
            stream.write_all(&body).await.map_err(Error::Io)?;
            let _ = stream.shutdown().await;
            return Ok(());
        }

        // ## DASH 清单：优先转成 m3u8，转化不了才原样改写
        //
        // 直接给 MPD 会让 mpv 的 ffmpeg dash demuxer 在 seek 后**不再发
        // 任何请求**（实测日志：seek 到 617 秒后零 DASH request，画面
        // 永远停住）。SegmentBase + indexRange 是「单文件 + 按字节区间
        // 读」，ffmpeg 对这一形态支持不完整。
        //
        // 转成 m3u8（#EXT-X-BYTERANGE 指向同一文件的不同区间）后，
        // 每个分片都是独立 URI，mpv 与 dash.js 的 seek 都正常。
        /**
         * ## DASH 清单：只把 <BaseURL> 换成代理地址，**不改格式**
         *
         * 之前试过把它转成 HLS（读 sidx、切 BYTERANGE），数据层确实
         * 精确了，但 ffmpeg 的 hls demuxer 会把「相同 URI + BYTERANGE」
         * 当连续流处理，与我们为了限带宽而钉死的区间直接冲突，最终
         * 大量 `unexpected reply with offset 0` / `Invalid NAL unit size`。
         *
         * 结论：SegmentBase + sidx 是 DASH 的标准主路径，ffmpeg 的
         * dash demuxer 本身支持良好，不该由我们改写格式。
         *
         * 这里只做**必须做**的一件事：把清单里的 `<BaseURL>`（指向
         * 真实 CDN 分片）也换成代理地址 —— 否则 dash.js / mpv 去取
         * 分片时会丢掉 Referer，哔哩的 CDN 直接 403。
         */
        if is_mpd(&bytes) {
            let text = String::from_utf8_lossy(&bytes).to_string();
            let out = rewrite_mpd(&text, &route, &local_base, &routes).await;
            let body = out.into_bytes();
            let h = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(h.as_bytes()).await.map_err(Error::Io)?;
            stream.write_all(&body).await.map_err(Error::Io)?;
            let _ = stream.shutdown().await;
            return Ok(());
        }

        // 不是播放列表：小文件整段回出去
        let mut ct = if ctype.is_empty() {
            "application/octet-stream".to_string()
        } else {
            ctype.clone()
        };
        // 哔哩/芒果的 `.m4s` 是 fMP4 分片，声明成 mp4 容器 <video> 才认。
        // 有些 CDN 返回 application/octet-stream，这里纠正一下。
        if ct.eq_ignore_ascii_case("application/octet-stream")
            && (route.url.contains(".m4s") || route.url.contains(".mp4"))
        {
            ct = "video/mp4".to_string();
        }
        let h = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
            status.as_u16(),
            status.canonical_reason().unwrap_or("OK"),
            ct,
            bytes.len()
        );
        stream.write_all(h.as_bytes()).await.map_err(Error::Io)?;
        stream.write_all(&bytes).await.map_err(Error::Io)?;
        let _ = stream.shutdown().await;
        return Ok(());
    }

    // ── 大文件 / Range 请求：流式转发 ──
    {
        let mut ct = if ctype.is_empty() {
            "application/octet-stream".to_string()
        } else {
            ctype.clone()
        };
        if ct.eq_ignore_ascii_case("application/octet-stream")
            && (route.url.contains(".m4s") || route.url.contains(".mp4"))
        {
            ct = "video/mp4".to_string();
        }
        let mut h = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nAccept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n",
            status.as_u16(),
            status.canonical_reason().unwrap_or("OK"),
            ct,
        );
        if let Some(cr) = &content_range {
            h.push_str(&format!("Content-Range: {cr}\r\n"));
        }
        if let Some(cl) = content_len {
            h.push_str(&format!("Content-Length: {cl}\r\n"));
        }
        h.push_str("\r\n");
        stream.write_all(h.as_bytes()).await.map_err(Error::Io)?;
    }

    let mut body = resp.bytes_stream();
    while let Some(chunk) = body.next().await {
        match chunk {
            Ok(c) => {
                if stream.write_all(&c).await.is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let _ = stream.shutdown().await;
    Ok(())
}

/// 惰性取这条路由上游文件的总字节数（只对缺 `Content-Range` 的 206 调用）。
async fn route_total_size(http: &Arc<reqwest::Client>, route: &Route) -> Option<u64> {
    let mut cached = route.total_size.lock().await;
    if let Some(total) = *cached {
        return Some(total);
    }
    // 探测失败不写缓存：下次请求再试一次（上游网盘偶发抽风时能自愈）
    let total = probe_container_total_size(http, &route.url, &route.headers).await?;
    *cached = Some(total);
    Some(total)
}

/// 向上游要文件开头一小段，按容器格式推算文件总字节数。
///
/// 目前认识两种网盘代理常见的容器：
/// - MP4：解析顶层 box（ftyp/moov/mdat/…）；`mdat` 长度与随后的 `moov`
///   长度相加即文件总长（百度原画就是 mdat + moov 的顺序）；
/// - MKV：解析 EBML Header 后的 Segment 元素长度（夸克直链的 MKV）。
async fn probe_container_total_size(
    http: &Arc<reqwest::Client>,
    url: &str,
    headers: &HashMap<String, String>,
) -> Option<u64> {
    let head = fetch_upstream_range(http, url, headers, 0, 65535).await?;
    let head = head.as_slice();
    if head.len() >= 4 && head[..4] == [0x1a, 0x45, 0xdf, 0xa3] {
        return parse_mkv_total(head);
    }
    if looks_like_mp4_head(head) {
        // 解析开头的 box，找到 mdat 结束偏移后，再取 mdat 之后的 box 头
        let mut off: u64 = 0;
        let mut buf: Vec<u8> = head.to_vec();
        let mut buf_off: u64 = 0;
        let mut mdat_end: Option<u64> = None;
        for _ in 0..16 {
            let rel = (off - buf_off) as usize;
            if rel + 8 > buf.len() {
                // 需要更多头部数据（极小的文件时可能整个都已读完）
                let more = fetch_upstream_range(http, url, headers, off, off + 65535).await?;
                if more.len() < 8 {
                    // 已经读到文件尾：若 mdat 是最后一个 box，它的结束位置就是总长
                    return mdat_end;
                }
                buf = more;
                buf_off = off;
            }
            let rel = (off - buf_off) as usize;
            let (size, typ) = parse_mp4_box_header(&buf[rel..])?;
            let payload_end = off.checked_add(mp4_box_total_size(size)?)?;
            if typ == *b"moov" && mdat_end.is_some() {
                // moov 在 mdat 之后（非 faststart，百度原画就是这种）：到此文件结束
                return Some(payload_end);
            }
            if typ == *b"mdat" {
                // mdat 很大，不能整段读；跳到它后面取下一个 box 头
                if payload_end == off {
                    return None;
                }
                off = payload_end;
                mdat_end = Some(payload_end);
                buf.clear();
                buf_off = off;
                continue;
            }
            off = payload_end;
        }
        return None;
    }
    None
}

/// 发一次上游 Range 请求并读回最多 `hi-lo+1` 字节。
async fn fetch_upstream_range(
    http: &Arc<reqwest::Client>,
    url: &str,
    headers: &HashMap<String, String>,
    lo: u64,
    hi: u64,
) -> Option<Vec<u8>> {
    let mut req = http
        .get(url)
        .header("Range", format!("bytes={lo}-{hi}"))
        .header("Accept", "*/*");
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.timeout(std::time::Duration::from_secs(30)).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let want = (hi.saturating_sub(lo).saturating_add(1)).min(65536) as usize;
    let mut out = Vec::with_capacity(want.min(4096));
    let mut stream = resp.bytes_stream();
    while out.len() < want {
        let chunk = stream.next().await?.ok()?;
        if chunk.is_empty() {
            break;
        }
        let take = (want - out.len()).min(chunk.len());
        out.extend_from_slice(&chunk[..take]);
    }
    Some(out)
}

/// 开头几个字节像不像 MP4：第 4~8 字节是已知的 box 类型。
fn looks_like_mp4_head(b: &[u8]) -> bool {
    if b.len() < 8 {
        return false;
    }
    let t = &b[4..8];
    t == b"ftyp"
        || t == b"styp"
        || t == b"moov"
        || t == b"mdat"
        || t == b"free"
        || t == b"wide"
        || t == b"skip"
}

/// 解析一个 MP4 box 头：返回 (size 字段值, 类型)。`size` 为 0/1 时按 ISO 规范解释。
fn parse_mp4_box_header(b: &[u8]) -> Option<(u64, [u8; 4])> {
    if b.len() < 8 {
        return None;
    }
    let size32 = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64;
    let typ = [b[4], b[5], b[6], b[7]];
    let size = if size32 == 1 {
        if b.len() < 16 {
            return None;
        }
        u64::from_be_bytes([b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]])
    } else {
        size32
    };
    Some((size, typ))
}

/// 把 box 的 size 字段换算为「整 box 占用字节数」；size=0 表示延伸到 EOF（未知）。
fn mp4_box_total_size(size: u64) -> Option<u64> {
    if size < 8 {
        return None;
    }
    Some(size)
}

/// 解析 EBML 元素头：返回 (ID, 数据长度, 头部字节数)。
fn ebml_element_id(b: &[u8], pos: usize) -> Option<(u32, usize)> {
    let first = *b.get(pos)?;
    let n = if first & 0x80 != 0 {
        1
    } else if first & 0x40 != 0 {
        2
    } else if first & 0x20 != 0 {
        3
    } else if first & 0x10 != 0 {
        4
    } else {
        return None;
    };
    if pos + n > b.len() || n > 4 {
        return None;
    }
    let mut v: u32 = 0;
    for &x in &b[pos..pos + n] {
        v = (v << 8) | x as u32;
    }
    Some((v, n))
}

/// 解析 EBML 数据长度 VINT：返回 (长度值, 宽度字节数, 是否未知长度)。
fn ebml_data_size(b: &[u8], pos: usize) -> Option<(u64, usize, bool)> {
    let first = *b.get(pos)?;
    let mut n = 0usize;
    let mut mask = 0x80u8;
    while n < 8 && (first & mask) == 0 {
        n += 1;
        mask >>= 1;
    }
    if n >= 8 || pos + n + 1 > b.len() {
        return None;
    }
    let width = n + 1;
    let mut v: u64 = (first & (mask.wrapping_sub(1))) as u64;
    for &x in &b[pos + 1..pos + width] {
        v = (v << 8) | x as u64;
    }
    // width ∈ 1..=8 → 7*width ∈ 7..=56，不会溢出 u64
    let all_ones = (1u64 << (7 * width)) - 1;
    Some((v, width, v == all_ones))
}

/// 从 MKV 开头若干字节里算出文件总长：
/// EBML Header 元素之后紧跟 Segment 元素，Segment 数据起点 + Segment 长度 = 文件尾。
pub(crate) fn parse_mkv_total(b: &[u8]) -> Option<u64> {
    // EBML Header: id 1A45DFA3
    let (id, id_len) = ebml_element_id(b, 0)?;
    if id != 0x1A45_DFA3 {
        return None;
    }
    let (hdr_len, hdr_width, hdr_unknown) = ebml_data_size(b, id_len)?;
    if hdr_unknown {
        return None;
    }
    let seg_pos = id_len.checked_add(hdr_width)?.checked_add(usize::try_from(hdr_len).ok()?)?;
    let (seg_id, seg_id_len) = ebml_element_id(b, seg_pos)?;
    if seg_id != 0x1853_8067 {
        return None;
    }
    let (seg_len, seg_width, seg_unknown) = ebml_data_size(b, seg_pos + seg_id_len)?;
    if seg_unknown {
        return None;
    }
    let seg_data_off = (seg_pos + seg_id_len + seg_width) as u64;
    seg_data_off.checked_add(seg_len)
}

async fn write_error(stream: &mut TcpStream, msg: &str) -> Result<()> {
    let body = msg.as_bytes();
    let h = format!(
        "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(h.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.shutdown().await;
    Ok(())
}

/// 是不是 m3u8 播放列表（容忍 BOM 与前置空行）。
fn is_playlist(b: &[u8]) -> bool {
    let head = &b[..b.len().min(64)];
    let s = String::from_utf8_lossy(head);
    s.trim_start_matches('\u{feff}').trim_start().starts_with("#EXTM3U")
}

/// 是不是 DASH 清单（`.mpd`）。
///
/// ## 为什么也要代理它
///
/// MPD 里的 `<BaseURL>` 指向真实的 CDN 分片，同样校验 Referer。
/// 只代理 MPD 本身的话，dash.js 拿到清单后去请求分片仍然 403 ——
/// 和 m3u8 是同一个坑。所以这里把 BaseURL 也改写成代理地址。
fn is_mpd(b: &[u8]) -> bool {
    let head = &b[..b.len().min(512)];
    let s = String::from_utf8_lossy(head);
    let s = s.trim_start_matches('\u{feff}').trim_start();
    s.starts_with("<?xml") && s.contains("<MPD") || s.starts_with("<MPD")
}

/// 把 SegmentBase 型 MPD 转成 m3u8。
///
/// ## 为什么必须转（这是 4K 拖动卡死的根治点）
///
/// 解析站给的 4K 清单是 **SegmentBase + indexRange** 形态：
///
/// ```xml
/// <SegmentBase indexRange="933-4380">
///   <Initialization range="0-932"/>
/// </SegmentBase>
/// <BaseURL>https://upos-….bilivideo.com/upgcxcode/…</BaseURL>
/// ```
///
/// 意思是「整段视频是**一个文件**，靠 HTTP Range 读各部分」。
///
/// mpv 的 ffmpeg dash demuxer 对这种形态支持不完整。实测 mpv 日志：
///
/// ```text
/// [0.388] dash: DASH request for url '…m4s'   ← 只有开头两条
/// [30.5]  seek to 617.863
/// [30.5]  cached range 0: 0.000000 <-> 44.960000
///         （之后再也没有任何 DASH request）
/// ```
///
/// 也就是：seek 之后**不再发新的 Range 请求**，画面就永远停在那里。
/// `--demuxer-max-bytes=512MiB` 也救不了 —— 缓存再大，没请求就是没数据。
///
/// 转成 m3u8 之后，每个分片都是独立 URL，mpv 对 HLS 的 seek 是成熟的
/// （按 `#EXT-X-BYTERANGE` 精确切段），拖动立刻生效。
///
/// ## 转换策略
///
/// 把整段按 `target_dur` 秒切成等长分片，每片用
/// `#EXT-X-BYTERANGE:<长度>@<偏移>` 指向同一文件的对应字节区间。
/// 偏移按「码率 × 时长」估算 —— 对 VBR 不精确，但配合 mpv 的
/// `#EXT-X-MAP` 与每段独立请求，足以稳定 seek。
fn mpd_to_hls(
    base: &str,
    init_range: Option<(u64, u64)>,
    segments: &[(u64, u64)],
    seg_tokens: &[String],
    init_token: &str,
    base_offset: Option<u64>,
) -> Option<String> {
    if segments.is_empty() || seg_tokens.len() != segments.len() {
        return None;
    }
    let mut max_dur = 0.0_f64;
    for (_, d) in segments {
        let sec = *d as f64 / 1000.0;
        if sec > max_dur {
            max_dur = sec;
        }
    }
    if max_dur <= 0.0 {
        return None;
    }

    let mut out = String::with_capacity(512 + segments.len() * 140);
    out.push_str("#EXTM3U\n");
    out.push_str("#EXT-X-VERSION:4\n");
    out.push_str("#EXT-X-INDEPENDENT-SEGMENTS\n");
    out.push_str(&format!(
        "#EXT-X-TARGETDURATION:{}\n",
        max_dur.ceil() as u64
    ));
    out.push_str("#EXT-X-MEDIA-SEQUENCE:0\n");
    out.push_str("#EXT-X-PLAYLIST-TYPE:VOD\n");
    if init_range.is_some() && !init_token.is_empty() {
        // init 段用**独立 token**，且不带 BYTERANGE：
        // 那条路由本身已经钉死了 [0, init_end]，再写 BYTERANGE 反而
        // 让 ffmpeg 去算偏移（它算不对）。
        out.push_str(&format!("#EXT-X-MAP:URI=\"{base}{init_token}.mp4\"\n"));
    }
    /**
     * ## 分片偏移必须从「sidx 之后」开始，不能是 0
     *
     * `#EXT-X-BYTERANGE` 用的是文件绝对偏移，而 sidx 里的大小是从
     * 媒体数据起点算的。实测该源布局：
     *
     * ```text
     *   init 段   : 0-932
     *   sidx 索引 : 933-4668
     *   媒体数据  : 4669 起
     * ```
     *
     * 从 0 开始会让每片前移 4669 字节，fMP4 的 moof/mdat 直接错位，
     * 表现为「数据下了、也都 206，但解不出画面」。
     */
    let mut cursor = match (init_range, base_offset) {
        (Some((init_off, _)), Some(idx_len)) => init_off + idx_len,
        (None, Some(idx_len)) => idx_len,
        _ => 0,
    };
    for (i, (size, dur_ms)) in segments.iter().enumerate() {
        let sec = *dur_ms as f64 / 1000.0;
        out.push_str(&format!("#EXTINF:{sec:.3},\n"));
        out.push_str(&format!("#EXT-X-BYTERANGE:{size}@{cursor}\n"));
        // ## 每片独立 URI（配合路由里钉死的字节区间）
        //
        // 这里试过两版，必须解释清楚为什么最终选这个：
        //
        //  A. 统一 URI + BYTERANGE：ffmpeg 只认 offset 不认 length，
        //     单片 5MB 却一次要 700MB+（实测），拖动必然卡。
        //  B. 统一 URI + 路由钉死区间：路由只有一条，钉死的就是同一段，
        //     结果所有分片都返回同一块数据，时间轴完全错乱。
        //  C. 每片独立 URI + 路由钉死区间 ← 现在这个
        //     每片 token 不同 → 各自钉死自己的 [start,end]，
        //     不管 ffmpeg 要多少都只拿到这一片，seek 精确。
        out.push_str(&format!("{base}{}.mp4", seg_tokens[i]));
        out.push('\n');
        cursor += size;
    }
    out.push_str("#EXT-X-ENDLIST\n");
    Some(out)
}

/// 从 sidx（Segment Index Box）里读出**真实的**每片大小与时长。
///
/// ## 为什么必须读 sidx，不能按码率估算
///
/// 这个 4K 源是 **VBR**，实测同一部片 308 个分片的大小从 1.28MB 到
/// 11.68MB 都有（相差 9 倍）。按「平均码率 × 5 秒」算出的偏移会在
/// 几分钟后严重漂移 —— 表现就是「拖到 15 分钟，请求发出去了、也 206，
/// 但那个偏移不是关键帧，解不出画面」。
///
/// 只有读 sidx 才是准的：它就是源站给的索引表。
///
/// 条目是 **12 字节**一组：`[ref_type(1)][ref_size(3)][duration(4)][sap(4)]`，
/// 其中 duration 的单位是 sidx 头里的 timescale。
fn parse_sidx(b: &[u8], timescale: u32) -> Vec<(u64, u64)> {
    // sidx box：先找 'sidx' 魔数
    let mut start = None;
    for i in 0..b.len().saturating_sub(4) {
        if &b[i..i + 4] == b"sidx" {
            start = Some(i);
            break;
        }
    }
    let Some(i) = start else {
        return Vec::new();
    };
    let ver = match b.get(i + 4) {
        Some(v) => *v,
        None => return Vec::new(),
    };
    // 'sidx'(4) + version(1) + flags(3) + reference_id(4) + timescale(4)
    let mut p = i + 4 + 1 + 3 + 4 + 4;
    // version 0: earliest(4) + first_offset(4)；version 1: 各 8 字节
    p += if ver == 0 { 8 } else { 16 };
    p += 2; // reserved
    if p + 2 > b.len() {
        return Vec::new();
    }
    let count = u16::from_be_bytes([b[p], b[p + 1]]) as usize;
    p += 2;

    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if p + 12 > b.len() {
            break;
        }
        // [ref_type(1)][ref_size(3)]
        let size = ((b[p + 1] as u64) << 16)
            | ((b[p + 2] as u64) << 8)
            | (b[p + 3] as u64);
        let dur = u32::from_be_bytes([b[p + 4], b[p + 5], b[p + 6], b[p + 7]]);
        if size == 0 || dur == 0 {
            break;
        }
        // 把 duration 换成毫秒，方便上层只按时间处理
        let ms = if timescale > 0 {
            (dur as u64 * 1000 / timescale as u64) as u64
        } else {
            0
        };
        out.push((size, ms.max(1)));
        p += 12;
    }
    out
}

/// 取 sidx 头里的 timescale（在魔数后 4+4 处）。
fn sidx_timescale(b: &[u8]) -> u32 {
    for i in 0..b.len().saturating_sub(4) {
        if &b[i..i + 4] == b"sidx" {
            // 跳过 'sidx'(4) + version(1) + flags(3) + ref_id(4)
            let q = i + 12;
            if q + 4 <= b.len() {
                return u32::from_be_bytes([b[q], b[q + 1], b[q + 2], b[q + 3]]);
            }
        }
    }
    0
}

/// 从 MPD 文本里抽出转 HLS 需要的几个数。
fn parse_mpd_basics(text: &str) -> (Option<(u64, u64)>, f64, u64) {
    // 时长：mediaPresentationDuration="PT1456S"（也兼容 PT24M16.5S 这类写法）
    let mut dur = 0.0_f64;
    if let Some(i) = text.find("mediaPresentationDuration=\"PT") {
        let rest = &text[i + "mediaPresentationDuration=\"PT".len()..];
        if let Some(j) = rest.find('"') {
            dur = parse_iso_duration(&rest[..j]);
        }
    }
    // init 段：<Initialization range="0-932"/>
    let mut init = None;
    if let Some(i) = text.find("<Initialization range=\"") {
        let rest = &text[i + "<Initialization range=\"".len()..];
        if let Some(j) = rest.find('"') {
            if let Some((a, b)) = rest[..j].split_once('-') {
                if let (Ok(a), Ok(b)) = (a.trim().parse::<u64>(), b.trim().parse::<u64>()) {
                    init = Some((a, b.saturating_sub(a) + 1));
                }
            }
        }
    }
    // 码率：bandwidth="12119604"
    let mut bw = 0u64;
    if let Some(i) = text.find("bandwidth=\"") {
        let rest = &text[i + "bandwidth=\"".len()..];
        if let Some(j) = rest.find('"') {
            bw = rest[..j].trim().parse().unwrap_or(0);
        }
    }
    (init, dur, bw)
}

/// 解析 ISO8601 时长片段（不含前导 PT），如 `1456S` / `24M16.5S`。
fn parse_iso_duration(s: &str) -> f64 {
    let mut total = 0.0;
    let mut num = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            num.push(ch);
        } else {
            let v: f64 = num.parse().unwrap_or(0.0);
            match ch {
                'H' => total += v * 3600.0,
                'M' => total += v * 60.0,
                'S' => total += v,
                _ => {}
            }
            num.clear();
        }
    }
    total
}

/// 把 MPD 里所有 `<BaseURL>…</BaseURL>` 换成代理地址。
///
/// 这样 dash.js 拿清单后请求的每个分片都会经过代理，由代理补上
/// Referer/UA —— 否则 4K 分片一样 403。
async fn rewrite_mpd(
    text: &str,
    route: &Route,
    local_base: &str,
    routes: &Arc<RwLock<HashMap<String, Route>>>,
) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let mut rest = text;
    let mut seq = 0usize;
    const OPEN: &str = "<BaseURL>";
    const CLOSE: &str = "</BaseURL>";
    while let Some(i) = rest.find(OPEN) {
        out.push_str(&rest[..i + OPEN.len()]);
        let after = &rest[i + OPEN.len()..];
        let Some(j) = after.find(CLOSE) else {
            out.push_str(after);
            return out;
        };
        let raw = after[..j].trim();
        // XML 里的 `&amp;` 要还原，否则代理拿到的 URL 带 `&amp;` 会 404
        let abs = resolve_uri(&route.url, &raw.replace("&amp;", "&"));
        let token = put_route(routes, &abs, &route.headers, seq).await;
        seq += 1;
        out.push_str(local_base);
        out.push_str("/s/");
        out.push_str(&token);
        out.push_str(".mp4");
        rest = &after[j..];
    }
    out.push_str(rest);
    out
}

/// 把 m3u8 里所有指向媒体/密钥的 URI 换成代理地址。
///
/// 不做这一步的话：播放列表能拿到，但里面的分片地址仍是原始 CDN 域名，
/// `<video>` 取分片时依旧不带 Referer → 依旧 403 → 依旧黑屏。
async fn rewrite_playlist(
    text: &str,
    route: &Route,
    local_base: &str,
    routes: &Arc<RwLock<HashMap<String, Route>>>,
) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let mut seq = 0usize;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            out.push('\n');
            continue;
        }
        if t.starts_with('#') {
            // 带 URI="..." 属性的标签：EXT-X-KEY / EXT-X-MAP / EXT-X-MEDIA /
            // EXT-X-I-FRAME-STREAM-INF / EXT-X-PART / EXT-X-PRELOAD-HINT
            if t.contains("URI=\"") {
                out.push_str(&rewrite_uri_attrs(t, route, local_base, routes, &mut seq).await);
            } else {
                out.push_str(line);
            }
            out.push('\n');
            continue;
        }
        // 纯 URI 行（分片）
        let abs = resolve_uri(&route.url, t);
        let token = put_route(routes, &abs, &route.headers, seq).await;
        seq += 1;
        out.push_str(local_base);
        out.push_str("/s/");
        out.push_str(&token);
        out.push('\n');
    }
    out
}

/// 改写一行里**所有** `URI="..."` 属性（EXT-X-MAP 与 EXT-X-KEY 可能同时出现多个标签）。
async fn rewrite_uri_attrs(
    line: &str,
    route: &Route,
    local_base: &str,
    routes: &Arc<RwLock<HashMap<String, Route>>>,
    seq: &mut usize,
) -> String {
    let mut out = String::with_capacity(line.len() * 2);
    let mut rest = line;
    while let Some(pos) = rest.find("URI=\"") {
        out.push_str(&rest[..pos + 5]);
        let after = &rest[pos + 5..];
        let Some(end) = after.find('"') else {
            // 引号不闭合：原样保留，别把整个播放列表搞坏
            out.push_str(after);
            return out;
        };
        let uri = &after[..end];
        let abs = resolve_uri(&route.url, uri);
        let token = put_route(routes, &abs, &route.headers, *seq).await;
        *seq += 1;
        out.push_str(local_base);
        out.push_str("/s/");
        out.push_str(&token);
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// 把 m3u8 里的相对 URI 解析成绝对地址。
fn resolve_uri(base: &str, uri: &str) -> String {
    if uri.starts_with("http://") || uri.starts_with("https://") {
        return uri.to_string();
    }
    // 协议相对
    if let Some(rest) = uri.strip_prefix("//") {
        let scheme = if base.starts_with("https://") {
            "https:"
        } else {
            "http:"
        };
        return format!("{scheme}//{rest}");
    }

    // base 的 `scheme://host` 前缀
    let scheme_end = base.find("://").map(|i| i + 3).unwrap_or(0);
    let after_scheme = &base[scheme_end..];
    let host_end = after_scheme.find('/').unwrap_or(after_scheme.len());
    let origin = format!("{}{}", &base[..scheme_end], &after_scheme[..host_end]);

    if uri.starts_with('/') {
        return format!("{origin}{uri}");
    }
    // 相对：取 base 的目录部分（最后一个 / 之前）
    match base.rfind('/') {
        Some(i) if i >= scheme_end + host_end => format!("{}{uri}", &base[..=i]),
        _ => format!("{origin}/{uri}"),
    }
}

fn fnv1a(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::resolve_uri;
    use std::collections::HashMap;
    use std::sync::Arc;

    #[test]
    fn resolve_absolute_kept() {
        assert_eq!(
            resolve_uri("https://a.com/x/y.m3u8", "https://b.com/z.ts"),
            "https://b.com/z.ts"
        );
    }

    #[test]
    fn resolve_root_relative() {
        assert_eq!(
            resolve_uri("https://a.com/x/y.m3u8", "/z.ts"),
            "https://a.com/z.ts"
        );
    }

    #[test]
    fn resolve_sibling() {
        assert_eq!(
            resolve_uri("https://a.com/x/y.m3u8", "z1.ts"),
            "https://a.com/x/z1.ts"
        );
    }

    #[test]
    fn resolve_protocol_relative() {
        assert_eq!(
            resolve_uri("https://a.com/x/y.m3u8", "//cdn.b.com/z.ts"),
            "https://cdn.b.com/z.ts"
        );
    }

    #[test]
    fn resolve_with_port() {
        assert_eq!(
            resolve_uri("http://127.0.0.1:8080/a/b.m3u8", "c.ts"),
            "http://127.0.0.1:8080/a/c.ts"
        );
    }

    /// 夸克《心诉》MKV 头实测字节（前 56 字节）：Segment 长 0x763c9bfd=1983683581，
    /// 位于偏移 52，总长 = 1983683633。
    #[test]
    fn mkv_total_from_real_quark_header() {
        let hex = "1a45dfa3a34286810142f7810142f2810442f381084282886d6174726f736b6142878104428581021853806701000000763c9bfd114d9b74";
        let mut b = Vec::new();
        for i in (0..hex.len()).step_by(2) {
            b.push(u8::from_str_radix(&hex[i..i + 2], 16).unwrap());
        }
        assert_eq!(super::parse_mkv_total(&b), Some(1_983_683_633));
    }

    #[test]
    fn mkv_unknown_segment_length_returns_none() {
        // EBML header + Segment，长度字段写成全 1（未知长度流）
        let mut b = vec![0x1a, 0x45, 0xdf, 0xa3, 0x80];
        b.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
        assert_eq!(super::parse_mkv_total(&b), None);
    }

    #[test]
    fn mp4_box_header_handles_extended_size() {
        // size=1 → 真实 64 位大小在 8..16
        let mut b = vec![0, 0, 0, 1, b'm', b'd', b'a', b't'];
        b.extend_from_slice(&1_314_585_995u64.to_be_bytes());
        let (size, typ) = super::parse_mp4_box_header(&b).unwrap();
        assert_eq!(typ, *b"mdat");
        assert_eq!(size, 1_314_585_995);
    }

    #[test]
    fn mp4_box_header_handles_regular_size() {
        // 百度原画实测 moov box 头：size=2328500=0x002387B4
        let mut b = vec![0x00, 0x23, 0x87, 0xB4, b'm', b'o', b'o', b'v'];
        b.extend_from_slice(&[0u8; 8]);
        let (size, typ) = super::parse_mp4_box_header(&b).unwrap();
        assert_eq!(typ, *b"moov");
        assert_eq!(size, 2_328_500);
        assert_eq!(super::mp4_box_total_size(size), Some(2_328_500));
    }

    #[test]
    fn mp4_head_detects_ftyp_but_not_arbitrary_binary() {
        assert!(super::looks_like_mp4_head(b"\x00\x00\x00\x18ftypisom"));
        assert!(!super::looks_like_mp4_head(b"hello world"));
        assert!(!super::looks_like_mp4_head(b"\x1a\x45\xdf\xa3\x01\x02\x03\x04"));
    }

    // ── 真实链路：宿主 StreamProxy 面对「206 但无 Content-Range」的上游 ──
    //
    // 用一个本地 TCP 假源模拟 JVM 网盘代理：只回 206 + body，不带任何区间长度头。
    // 然后走完整的 StreamProxy::route → HTTP 请求到宿主代理，验证：
    //   1. 宿主回给播放器的响应带上了正确的 Content-Range/Content-Length；
    //   2. 总长度来自容器头（MKV / MP4）且被缓存（假源只收到一次范围探测）；
    //   3. 原来就带 Content-Range 的上游不被改写。
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    async fn fake_upstream(body: Vec<u8>, with_range_headers: bool) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits2 = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else { break };
                let body = body.clone();
                let hits: Arc<std::sync::atomic::AtomicUsize> = hits2.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = tokio::io::AsyncReadExt::read(&mut s, &mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).to_string();
                    let range = head
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                        .and_then(|l| l.split_once(':'))
                        .map(|(_, v)| v.trim().to_string())
                        .unwrap_or_default();
                    // 只对数据请求计数（不计探测头本身以外的 GET 都计）
                    hits.fetch_add(1, AtomicOrdering::SeqCst);
                    let (lo, hi) = if let Some(r) = range.strip_prefix("bytes=") {
                        let (a, b) = r.split_once('-').unwrap_or(("0", ""));
                        let lo: usize = a.trim().parse().unwrap_or(0);
                        let hi: usize = if b.trim().is_empty() {
                            body.len().saturating_sub(1)
                        } else {
                            b.trim().parse::<usize>().unwrap_or(usize::MAX).min(body.len().saturating_sub(1))
                        };
                        (lo.min(body.len()), hi)
                    } else {
                        (0, body.len().saturating_sub(1))
                    };
                    let slice = if lo <= hi && lo < body.len() { &body[lo..=hi] } else { &[][..] };
                    let mut h = if with_range_headers {
                        format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nContent-Range: bytes {lo}-{hi}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len(),
                            slice.len()
                        )
                    } else {
                        // 模拟 JVM 网盘代理：没有 Content-Range / Content-Length
                        "HTTP/1.1 206 Partial Content\r\nContent-Type: application/oct-stream\r\nConnection: close\r\n\r\n".to_string()
                    };
                    let _ = tokio::io::AsyncWriteExt::write_all(&mut s, h.as_bytes()).await;
                    let _ = tokio::io::AsyncWriteExt::write_all(&mut s, slice).await;
                    let _ = tokio::io::AsyncWriteExt::shutdown(&mut s).await;
                });
            }
        });
        (format!("http://127.0.0.1:{port}/proxy?do=pan&site=mock"), hits)
    }

    async fn host_get(local: &str, range: Option<&str>) -> String {
        let addr = local.split("://").nth(1).unwrap().split('/').next().unwrap();
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let path = format!("/{}", local.split("://").nth(1).unwrap().split_once('/').unwrap().1);
        let mut req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
        if let Some(r) = range {
            req.push_str(&format!("Range: {r}\r\n"));
        }
        req.push_str("\r\n");
        tokio::io::AsyncWriteExt::write_all(&mut s, req.as_bytes()).await.unwrap();
        let mut out: Vec<u8> = Vec::new();
        let _ = tokio::io::AsyncReadExt::read_to_end(&mut s, &mut out).await.unwrap();
        String::from_utf8_lossy(&out).to_string()
    }

    #[tokio::test]
    async fn host_proxy_synthesizes_content_range_for_mkv_without_headers() {
        // 构造一个「带真实 MKV EBML 头」体：头 52 字节 + Segment，声明总长 T
        let mut body = Vec::new();
        let hex = "1a45dfa3a34286810142f7810142f2810442f381084282886d6174726f736b61428781044285810218538067";
        for i in (0..hex.len()).step_by(2) {
            body.push(u8::from_str_radix(&hex[i..i + 2], 16).unwrap());
        }
        // 让 Segment 长度表示「从偏移 52 到 52+T-1」，总长 T=100000
        let total: u64 = 100_000;
        let seg_len = total - 52;
        body.extend_from_slice(&(seg_len | 0x0100_0000_0000_0000).to_be_bytes()); // 8 字节 VINT
        body.resize(total as usize, 0x5a);
        let (url, _hits) = fake_upstream(body, false).await;
        let http = Arc::new(reqwest::Client::builder().build().unwrap());
        let proxy = super::StreamProxy::new(http);
        let local = proxy.route(&url, &HashMap::new()).await.unwrap();
        // 播放起始：bytes=0-
        let r0 = host_get(&local, Some("bytes=0-")).await;
        let head = r0.split("\r\n\r\n").next().unwrap();
        assert!(head.contains("206"), "应透传 206：{head}");
        assert!(head.contains("Content-Range: bytes 0-99999/100000"), "缺区间头：{head}");
        assert!(head.contains("Content-Length: 100000"), "缺长度：{head}");
        // 拖动到中段：bytes=50000-50099
        let r1 = host_get(&local, Some("bytes=50000-50099")).await;
        let head1 = r1.split("\r\n\r\n").next().unwrap();
        assert!(head1.contains("Content-Range: bytes 50000-50099/100000"), "{head1}");
        assert!(head1.contains("Content-Length: 100"), "{head1}");
        // 无限结尾：bytes=90000-
        let r2 = host_get(&local, Some("bytes=90000-")).await;
        let head2 = r2.split("\r\n\r\n").next().unwrap();
        assert!(head2.contains("Content-Range: bytes 90000-99999/100000"), "{head2}");
        assert!(head2.contains("Content-Length: 10000"), "{head2}");
    }

    #[tokio::test]
    async fn host_proxy_synthesizes_total_for_mp4_moov_at_end() {
        // 构造 mdat 在前的 MP4：ftyp(24) + free(8) + mdat(大) + moov(小)，总长 T
        let total: usize = 300_000;
        let mdat_start = 32usize;
        let mdat_size = 200_000u32;
        let moov_start = mdat_start + mdat_size as usize;
        let moov_size = (total - moov_start) as u32;
        let mut body = vec![0u8; total];
        body[..8].copy_from_slice(&[0, 0, 0, 0x18, b'f', b't', b'y', b'p']);
        body[8..12].copy_from_slice(b"isom");
        body[24..28].copy_from_slice(&[0, 0, 0, 8]);
        body[28..32].copy_from_slice(b"free");
        body[mdat_start..mdat_start + 4].copy_from_slice(&mdat_size.to_be_bytes());
        body[mdat_start + 4..mdat_start + 8].copy_from_slice(b"mdat");
        body[moov_start..moov_start + 4].copy_from_slice(&moov_size.to_be_bytes());
        body[moov_start + 4..moov_start + 8].copy_from_slice(b"moov");
        let (url, _hits) = fake_upstream(body, false).await;
        let http = Arc::new(reqwest::Client::builder().build().unwrap());
        let proxy = super::StreamProxy::new(http);
        let local = proxy.route(&url, &HashMap::new()).await.unwrap();
        let r = host_get(&local, Some("bytes=0-")).await;
        let head = r.split("\r\n\r\n").next().unwrap();
        assert!(head.contains(&format!("Content-Range: bytes 0-{}/{total}", total - 1)), "缺区间头：{head}");
        assert!(head.contains(&format!("Content-Length: {total}")), "缺长度：{head}");
    }

    #[tokio::test]
    async fn host_proxy_keeps_upstream_content_range_when_present() {
        // 上游已经给出真实 Content-Range/Content-Length 时原样透传，不重新探测
        let body = vec![0xab; 4096];
        let (url, hits) = fake_upstream(body, true).await;
        let http = Arc::new(reqwest::Client::builder().build().unwrap());
        let proxy = super::StreamProxy::new(http);
        let local = proxy.route(&url, &HashMap::new()).await.unwrap();
        let r = host_get(&local, Some("bytes=1000-1999")).await;
        let head = r.split("\r\n\r\n").next().unwrap();
        assert!(head.contains("Content-Range: bytes 1000-1999/4096"), "{head}");
        assert!(head.contains("Content-Length: 1000"), "{head}");
        // 只应有一次上游请求（没有多余的容器探测）
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);
    }
}

/// 把一次代理请求追加到 `data/logs/proxy.log`。
///
/// 排查「拖进度条卡住」时，#{method} #{path} 的到达记录是关键证据：
///   · 有 MPD 请求、没有分片 Range 请求 → dash.js 侧没发（或失败太早）
///   · 有分片请求但都 4xx            → 代理补的 Referer/头不对
///   · 都有且 206                    → 代理没问题，卡在解码/播放器
fn proxy_trace(line: &str) {
    use std::io::Write;
    // 只写文件，不惊动主日志：代理请求量大，混进 app.log 会淹没别的信息
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("data").join("logs")))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("proxy.log");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(mut f) => {
            let _ = writeln!(f, "{ts} {line}");
        }
        Err(e) => {
            // 写不进文件也要留痕：否则「proxy.log 不存在」到底是因为
            // 没有请求、还是因为目录不可写，就完全分不清了。
            eprintln!("[proxy_trace] 写入 {} 失败：{e}；内容：{line}", path.display());
        }
    }
}

/// 用 `Range: bytes=0-0` 探一次源文件的真实总大小。
///
/// MPD 的带宽字段是「平均码率」，VBR 素材按它算出的分片偏移会漂移；
/// 拿到 `Content-Range: bytes 0-0/2205529137` 里的总数就能校准。
async fn sniff_total_size(
    http: &Arc<reqwest::Client>,
    url: &str,
    headers: &HashMap<String, String>,
) -> Option<u64> {
    let mut req = http.get(url).header("Range", "bytes=0-0");
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    let cr = resp.headers().get("content-range")?.to_str().ok()?;
    // 形如 "bytes 0-0/2205529137"
    cr.rsplit('/').next()?.trim().parse().ok()
}

/// 从 MPD 里取 `<SegmentBase indexRange="933-4668">` 的 (起点, 长度)。
fn parse_index_range(text: &str) -> Option<(u64, u64)> {
    let i = text.find("indexRange=\"")?;
    let rest = &text[i + "indexRange=\"".len()..];
    let j = rest.find('"')?;
    let (a, b) = rest[..j].split_once('-')?;
    let a: u64 = a.trim().parse().ok()?;
    let b: u64 = b.trim().parse().ok()?;
    Some((a, b.saturating_sub(a) + 1))
}

/// 把 sidx 那一段字节取回来。
async fn fetch_sidx(
    http: &Arc<reqwest::Client>,
    url: &str,
    headers: &HashMap<String, String>,
    off: u64,
    len: u64,
) -> Option<Vec<u8>> {
    let mut req = http
        .get(url)
        .header("Range", format!("bytes={off}-{}", off + len - 1));
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.bytes().await.ok().map(|b| b.to_vec())
}

/// MPD 里一条 Representation（= 一条轨道：视频或音频）。
pub struct MpRep {
    pub kind: RepKind,
    pub base: String,
    pub init: Option<(u64, u64)>,
    pub index_range: Option<(u64, u64)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RepKind {
    Video,
    Audio,
    Other,
}

/// 按 `<AdaptationSet>` 逐个解析出轨道。
///
/// ## 为什么必须区分轨道
///
/// B 站 4K 的 MPD 里 video 和 audio 是**两个独立文件**（两个 m4s）。
/// 早先只取第一个 BaseURL → 只有画面、没有声音。必须两轨都转出来，
/// 再用 master playlist 的 `#EXT-X-MEDIA:TYPE=AUDIO` 把音轨关联上。
pub fn parse_mpd_representations(text: &str) -> Vec<MpRep> {
    let mut out = Vec::new();
    // 按 AdaptationSet 切开，每段内部取一条 Representation
    let mut rest = text;
    while let Some(i) = rest.find("<AdaptationSet") {
        let after = &rest[i..];
        let end = after.find("</AdaptationSet>").unwrap_or(after.len());
        let block = &after[..end];
        let mime = attr(block, "mimeType").unwrap_or_default();
        let kind = if mime.contains("video") {
            RepKind::Video
        } else if mime.contains("audio") {
            RepKind::Audio
        } else {
            RepKind::Other
        };
        if let Some(base) = between(block, "<BaseURL>", "</BaseURL>") {
            let base = base.trim().replace("&amp;", "&");
            if !base.is_empty() {
                out.push(MpRep {
                    kind,
                    base,
                    init: parse_attr_range(block, "<Initialization range=\""),
                    index_range: parse_index_range(block),
                });
            }
        }
        rest = &after[end..];
        if rest.is_empty() {
            break;
        }
    }
    out
}

fn attr(block: &str, name: &str) -> Option<String> {
    let pat = format!("{name}=\"");
    let i = block.find(&pat)?;
    let rest = &block[i + pat.len()..];
    let j = rest.find('"')?;
    Some(rest[..j].to_string())
}

fn between<'a>(block: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let i = block.find(open)?;
    let rest = &block[i + open.len()..];
    let j = rest.find(close)?;
    Some(&rest[..j])
}

fn parse_attr_range(block: &str, open: &str) -> Option<(u64, u64)> {
    let v = between(block, open, "\"")?;
    let (a, b) = v.split_once('-')?;
    let a: u64 = a.trim().parse().ok()?;
    let b: u64 = b.trim().parse().ok()?;
    Some((a, b.saturating_sub(a) + 1))
}

/// 子播放列表缓存：token → (名字, 内容)。
///
/// master playlist 里给的是 `/sub/<token>.m3u8`，请求到达时从这里取内容。
/// 内容在生成时已经算好（分片 token 都登记过了），所以这里只读不写。
pub static SUB_PLAYLISTS: once_cell_lite::Lazy =
    once_cell_lite::Lazy::new();

/// 极简的「懒初始化 Mutex<HashMap>」，避免为一个静态表引入额外依赖。
pub mod once_cell_lite {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    use tokio::sync::Mutex;

    pub struct Lazy {
        cell: OnceLock<Mutex<HashMap<String, (String, String)>>>,
    }

    impl Lazy {
        pub const fn new() -> Self {
            Self {
                cell: OnceLock::new(),
            }
        }

        pub async fn lock(&self) -> tokio::sync::MutexGuard<'_, HashMap<String, (String, String)>> {
            self.cell
                .get_or_init(|| Mutex::new(HashMap::new()))
                .lock()
                .await
        }
    }
}

/// 夸克 CDN `drive.quark.cn` 对**开放式 Range**（`bytes=0-` / `bytes=N-`）限速到
/// ~0.1 MB/s（实测 2026-12-22 晚：同一 URL 开放区间 0.09–0.10 MB/s，改成
/// `bytes=0-41943039` 这类封口区间立刻 2–6 MB/s）。Chromium `<video>` 与
/// mpv/libcurl 起播/拖动时发的都是开放区间，所以宿主代理在转发前把它**封口**
/// 成 `[lo, lo+CHUNK-1]`（CHUNK=64 MiB；已知总长时再封到文件尾），客户端仍收到
/// `206 Content-Range: bytes lo-末/总长`，可继续按需再发下一段。
const OPEN_RANGE_CHUNK: u64 = 64 * 1024 * 1024;

/// 把客户端给的 `Range` 改写成有界区间：保留起点，把缺失的终点封成
/// `lo + OPEN_RANGE_CHUNK - 1`（已知总长 total 时封到 total-1）。
/// 仅对「open-ended」区间（`bytes=N-`）生效；已带终点或格式不认识的原样返回。
fn bound_open_range(range: &str, total: Option<u64>) -> String {
    let r = range.trim();
    let (lo, hi) = match parse_range_start(r) {
        Some(v) => v,
        None => return r.to_string(),
    };
    if hi != u64::MAX {
        return r.to_string();
    }
    let mut last = lo.saturating_add(OPEN_RANGE_CHUNK - 1);
    if let Some(t) = total {
        if t > 0 {
            last = last.min(t.saturating_sub(1));
            if last < lo {
                // 客户端起点已越过已知总长：维持合法区间，交给上游按越界处理。
                last = lo;
            }
        }
    }
    format!("bytes={lo}-{last}")
}

/// 从 `bytes=123-456` 里取出 (123, 456)；没写尾就取一个很大的上界。
fn parse_range_start(v: &str) -> Option<(u64, u64)> {
    let v = v.trim();
    let v = v.strip_prefix("bytes=")?;
    let (a, b) = v.split_once('-')?;
    let lo: u64 = a.trim().parse().ok()?;
    let hi = if b.trim().is_empty() {
        u64::MAX
    } else {
        b.trim().parse().ok()?
    };
    Some((lo, hi))
}

/// 从 `bytes 0-1023/1983683665` 取总长；`*` 或格式不对返回 None。
fn parse_content_range_total(cr: &str) -> Option<u64> {
    let (_, tail) = cr.trim().split_once('/')?;
    let t = tail.trim();
    if t.is_empty() || t == "*" {
        return None;
    }
    t.parse::<u64>().ok()
}

#[cfg(test)]
mod open_range_tests {
    use super::bound_open_range;
    use super::parse_content_range_total;
    use super::OPEN_RANGE_CHUNK;

    #[test]
    fn 开放区间封口成有界_避免夸克开放区间限速() {
        assert_eq!(bound_open_range("bytes=0-", None), format!("bytes=0-{}", OPEN_RANGE_CHUNK - 1));
        assert_eq!(bound_open_range("bytes=100000000-", None), format!("bytes=100000000-{}", 100000000 + OPEN_RANGE_CHUNK - 1));
        // 已知总长时封到文件尾，不多要
        assert_eq!(bound_open_range("bytes=0-", Some(1000)), "bytes=0-999");
        assert_eq!(bound_open_range("bytes=1000-", Some(1000)), "bytes=1000-1000");
    }

    #[test]
    fn 已封口区间和非_range原样返回() {
        assert_eq!(bound_open_range("bytes=0-1023", None), "bytes=0-1023");
        assert_eq!(bound_open_range("bytes=0-1023", Some(100)), "bytes=0-1023");
        assert_eq!(bound_open_range("", None), "");
        assert_eq!(bound_open_range("garbage", None), "garbage");
    }

    #[test]
    fn 解析_content_range总长() {
        assert_eq!(parse_content_range_total("bytes 0-1023/1983683665"), Some(1983683665));
        assert_eq!(parse_content_range_total("bytes 0-1/*"), None);
        assert_eq!(parse_content_range_total("nope"), None);
    }
}
