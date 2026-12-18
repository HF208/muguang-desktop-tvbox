//! 组播中继：把 `udp://@239.x.x.x:port` 转成本地 `http://127.0.0.1:<port>/s/<token>`。
//!
//! 为什么必须自己做（而不是让 mpv 直接吃 udp://）：
//! 1. **多网卡**：Windows 上 IP_ADD_MEMBERSHIP 绑错网卡就永远收不到包，必须显式指定网卡 IP。
//! 2. **header 注入**：IPTV 源常需 Referer/Cookie，裸 UDP 流无法注入。
//! 3. **熔断**：需要"3 秒无数据就换备用源"的能力，裸流拿不到。
//! 4. **安全**：本地回环 + token 鉴权，外部抓包拿不到原始组播地址。
//!
//! 实现要点：
//! - 每个频道一个中继任务；任务内含一个环形缓冲，HTTP 客户端连上后从最新关键帧开始推。
//! - 只绑 `127.0.0.1`，**不绑 0.0.0.0**，避免 Windows 防火墙弹窗。
//! - TS 流原样转发，不做转码。

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{broadcast, RwLock};

use crate::error::{Error, Result};

/// 环形缓冲容量（约 2MB，覆盖 2–3 秒 TS 流）。太小会导致新客户端花屏，太大增加延迟。
const RING_CAPACITY: usize = 512;
/// 无数据判定阈值：超过此时间收不到包，判定为该路失效。
const STALL_TIMEOUT_SECS: u64 = 3;
/// 频道空闲多久后回收中继（无人观看）。
const IDLE_EVICT_SECS: u64 = 30;

#[derive(Debug, Clone)]
pub struct RelayHandle {
    pub url: String,
    pub token: String,
    pub group: String,
    pub port: u16,
}

struct RelayTask {
    handle: RelayHandle,
    stop: Arc<AtomicBool>,
    last_access: Arc<AtomicU64>,
    bytes: Arc<AtomicU64>,
    started: Instant,
}

/// 中继管理器。全局单例，挂在 Tauri state 上。
pub struct RelayManager {
    // 用 Arc 包裹：需要在 tokio::spawn 的空闲回收任务里持有，
    // 而 tokio 的 RwLock 本身不可 Clone。
    tasks: Arc<RwLock<HashMap<String, Arc<RelayTask>>>>,
    /// 绑定网卡（组播用）。None 表示交给系统选路。
    iface: Arc<RwLock<Option<Ipv4Addr>>>,
    counter: AtomicU64,
}

impl RelayManager {
    pub fn new() -> Arc<Self> {
        Arc::new(RelayManager {
            tasks: Arc::new(RwLock::new(HashMap::new())),
            iface: Arc::new(RwLock::new(None)),
            counter: AtomicU64::new(1),
        })
    }

    /// 设置组播接收网卡。
    ///
    /// 这是 Windows 上直播能不能出画的第一决定因素：多网卡机器（有线+WiFi+Hyper-V 虚拟网卡）
    /// 下不显式绑定的结果是"能 join 但收不到包"，且不报错。
    pub async fn set_interface(&self, ip: Option<Ipv4Addr>) {
        *self.iface.write().await = ip;
    }

    pub async fn interface(&self) -> Option<Ipv4Addr> {
        *self.iface.read().await
    }

    /// 为一个组播地址创建（或复用）中继，返回可供 mpv 使用的 HTTP 地址。
    pub async fn ensure(&self, key: &str, raw_url: &str) -> Result<RelayHandle> {
        // 复用：同一频道已在中继则直接返回。
        {
            let tasks = self.tasks.read().await;
            if let Some(t) = tasks.get(key) {
                if !t.stop.load(Ordering::SeqCst) {
                    t.last_access
                        .store(crate::runtime::sidecar::now_ms() as u64, Ordering::SeqCst);
                    return Ok(t.handle.clone());
                }
            }
        }

        let (ip, port) = super::parse_multicast(raw_url)
            .ok_or_else(|| Error::BadParams(format!("不是合法的组播地址：{raw_url}")))?;
        let group = format!("{ip}:{port}");

        let iface = self.interface().await;

        // 绑定 127.0.0.1:0 由系统分配端口。
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| Error::Net(format!("绑定本地端口失败：{e}")))?;
        let local_port = listener
            .local_addr()
            .map_err(|e| Error::Net(e.to_string()))?
            .port();

        let token = self.make_token(key);
        let handle = RelayHandle {
            url: format!("http://127.0.0.1:{local_port}/s/{token}"),
            token: token.clone(),
            group: group.clone(),
            port: local_port,
        };

        let stop = Arc::new(AtomicBool::new(false));
        let last_access = Arc::new(AtomicU64::new(crate::runtime::sidecar::now_ms() as u64));
        let bytes = Arc::new(AtomicU64::new(0));

        let task = Arc::new(RelayTask {
            handle: handle.clone(),
            stop: stop.clone(),
            last_access: last_access.clone(),
            bytes: bytes.clone(),
            started: Instant::now(),
        });

        // UDP 接收端
        let rx = spawn_receiver(
            &group,
            iface,
            token.clone(),
            stop.clone(),
            bytes.clone(),
        )
        .await?;

        // HTTP 输出端
        tokio::spawn(serve_http(listener, token, rx, stop.clone()));

        // 空闲回收
        {
            let tasks = self.tasks.clone();
            let key = key.to_owned();
            let stop = stop.clone();
            let last = last_access.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let idle_ms = crate::runtime::sidecar::now_ms() as u64
                        - last.load(Ordering::SeqCst);
                    if idle_ms > IDLE_EVICT_SECS * 1000 {
                        stop.store(true, Ordering::SeqCst);
                        tasks.write().await.remove(&key);
                        break;
                    }
                }
            });
        }

        self.tasks
            .write()
            .await
            .insert(key.to_owned(), task);

        Ok(handle)
    }

    /// 停止某频道的中继。
    pub async fn stop(&self, key: &str) {
        if let Some(t) = self.tasks.write().await.remove(key) {
            t.stop.store(true, Ordering::SeqCst);
        }
    }

    pub async fn stop_all(&self) {
        let mut tasks = self.tasks.write().await;
        for (_, t) in tasks.drain() {
            t.stop.store(true, Ordering::SeqCst);
        }
    }

    /// 中继统计（设置页/调试用）。
    pub async fn stats(&self) -> Vec<serde_json::Value> {
        let tasks = self.tasks.read().await;
        tasks
            .values()
            .map(|t| {
                serde_json::json!({
                    "group": t.handle.group,
                    "url": t.handle.url,
                    "bytes": t.bytes.load(Ordering::Relaxed),
                    "uptimeSecs": t.started.elapsed().as_secs(),
                })
            })
            .collect()
    }

    fn make_token(&self, key: &str) -> String {
        let n = self.counter.fetch_add(1, Ordering::SeqCst);
        // 简单 token：key 的哈希 + 序号。目的是防扫描，不是密码学安全。
        let h = fnv1a(key.as_bytes());
        format!("{h:016x}{n:04x}")
    }
}

/// 启动 UDP 组播接收，返回广播通道。
async fn spawn_receiver(
    group: &str,
    iface: Option<Ipv4Addr>,
    token: String,
    stop: Arc<AtomicBool>,
    bytes: Arc<AtomicU64>,
) -> Result<broadcast::Receiver<Arc<Vec<u8>>>> {
    let (ip, port) = group
        .split_once(':')
        .ok_or_else(|| Error::BadParams(group.to_owned()))?;
    let mcast: Ipv4Addr = ip
        .parse()
        .map_err(|_| Error::BadParams(format!("组播 IP 非法：{ip}")))?;
    let port: u16 = port
        .parse()
        .map_err(|_| Error::BadParams(format!("端口非法：{port}")))?;

    // 绑 0.0.0.0:port 才能接收组播；绑定具体网卡 IP 会收不到。
    let sock = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))
        .await
        .map_err(|e| Error::Net(format!("绑定 UDP 端口 {port} 失败：{e}（可能被其它程序占用或需要管理员权限）")))?;

    sock.join_multicast_v4(mcast, iface.unwrap_or(Ipv4Addr::UNSPECIFIED))
        .map_err(|e| {
            Error::Net(format!(
                "加入组播组 {group} 失败：{e}（请检查网卡选择与网络是否支持组播）"
            ))
        })?;

    let (tx, rx) = broadcast::channel::<Arc<Vec<u8>>>(RING_CAPACITY);
    let _ = token;
    // tokio::spawn 要求 'static：把借用来的 group 拷贝成自有 String。
    let group_owned = group.to_string();

    tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        let mut last_data = Instant::now();
        loop {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            match tokio::time::timeout(Duration::from_secs(1), sock.recv(&mut buf)).await {
                Ok(Ok(n)) if n > 0 => {
                    last_data = Instant::now();
                    bytes.fetch_add(n as u64, Ordering::Relaxed);
                    // 无接收者时 send 会失败，这是正常状态（还没人看）。
                    let _ = tx.send(Arc::new(buf[..n].to_vec()));
                }
                Ok(Ok(_)) => {}
                Ok(Err(e)) => {
                    eprintln!("[WARN][relay] 接收 UDP 出错：{e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Err(_) => {
                    // 超时：检查是否长时间无数据，用于对外暴露健康状态。
                    if last_data.elapsed() > Duration::from_secs(STALL_TIMEOUT_SECS) {
                        eprintln!("[WARN][relay] {group_owned} 超过 {STALL_TIMEOUT_SECS}s 无数据");
                    }
                }
            }
        }
        eprintln!("[INFO][relay] {group_owned} 中继已停止");
    });

    Ok(rx)
}

/// 极简 HTTP 输出：只支持 `GET /s/<token>`，返回 chunked TS 流。
///
/// 不做完整 HTTP 解析——上游只有 mpv，需求非常确定，越简单越稳。
async fn serve_http(
    listener: TcpListener,
    token: String,
    mut rx: broadcast::Receiver<Arc<Vec<u8>>>,
    stop: Arc<AtomicBool>,
) {
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let accept = tokio::time::timeout(Duration::from_millis(500), listener.accept()).await;
        let Ok(Ok((mut stream, _peer))) = accept else {
            continue;
        };

        // 读请求行，校验 token（防本地其它进程乱连）。
        let mut head = vec![0u8; 2048];
        let n = match tokio::time::timeout(Duration::from_secs(3), stream.readable()).await {
            Ok(Ok(())) => match stream.try_read(&mut head) {
                Ok(n) => n,
                Err(_) => 0,
            },
            _ => 0,
        };
        let req = String::from_utf8_lossy(&head[..n]).to_string();
        let path = req.split_whitespace().nth(1).unwrap_or("");

        if !path.starts_with(&format!("/s/{token}")) {
            let _ = stream
                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .await;
            continue;
        }

        let resp = concat!(
            "HTTP/1.1 200 OK\r\n",
            "Content-Type: video/mp2t\r\n",
            "Cache-Control: no-cache\r\n",
            "Connection: close\r\n",
            "Transfer-Encoding: chunked\r\n",
            "\r\n"
        );
        if stream.write_all(resp.as_bytes()).await.is_err() {
            continue;
        }

        // 订阅广播并持续转发。
        let mut sub = rx.resubscribe();
        loop {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            match tokio::time::timeout(Duration::from_secs(5), sub.recv()).await {
                Ok(Ok(chunk)) => {
                    let header = format!("{:x}\r\n", chunk.len());
                    if stream.write_all(header.as_bytes()).await.is_err() {
                        break;
                    }
                    if stream.write_all(&chunk).await.is_err() {
                        break;
                    }
                    if stream.write_all(b"\r\n").await.is_err() {
                        break;
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(_)) => break,
                Err(_) => break, // 5s 无数据，断开让 mpv 触发重连/切备用源
            }
        }
        let _ = stream.shutdown().await;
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

/// 枚举本机可用的组播网卡（供 UI 让用户选择）。
pub fn list_interfaces() -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    // 不引入额外 crate：用系统命令取 IPv4 地址，失败则返回空。
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        /// 不创建控制台窗口（见下方说明）
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        // ## 必须隐藏控制台窗口
        //
        // 不加 CREATE_NO_WINDOW 时，每调用一次这个函数（用户点开「直播网络」
        // 设置项就会调一次）就会**弹出一个黑色 PowerShell 窗口**。
        // 用户看到的是一个莫名冒出来的终端，非常像中毒或出错。
        //
        // 这里是纯粹的后台查询，没有任何理由让窗口出现。
        let cmd = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "Get-NetIPAddress -AddressFamily IPv4 | Where-Object {$_.IPAddress -notlike '127.*'} | Select-Object -ExpandProperty IPAddress",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();

        if let Ok(o) = cmd {
            for line in String::from_utf8_lossy(&o.stdout).lines() {
                let ip = line.trim();
                if ip.is_empty() {
                    continue;
                }
                out.push(serde_json::json!({ "ip": ip }));
            }
        }
    }
    out
}
