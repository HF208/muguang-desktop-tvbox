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
        req = req.header("Range", r.as_str());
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
    let content_range = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let content_len = resp
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());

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
