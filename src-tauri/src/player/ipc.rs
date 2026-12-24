//! mpv JSON IPC 客户端（命名管道）。
//!
//! mpv 启动时加 `--input-ipc-server=\\.\pipe\mediahub-mpv`，我们通过该管道
//! 发送 JSON 命令并读取事件流。这是控制播放的核心通道。
//!
//! 关键点：
//! - **单连接双工**：mpv 的管道只允许一个实例，必须用 `tokio::io::split`
//!   把一条连接拆成读写两半，不能开两条连接（第二条会 open 失败）。
//! - 多路复用：所有命令共用一条管道，靠 `request_id` 匹配响应。
//! - 事件循环：`property-change` / `end-file` / `file-loaded` 驱动 UI 状态。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};
use tokio::sync::{broadcast, oneshot, Mutex};

use crate::error::{Error, Result};

type Pipe = tokio::net::windows::named_pipe::NamedPipeClient;

/// mpv 事件。UI 侧只关心这几种。
#[derive(Debug, Clone)]
pub enum MpvEvent {
    FileLoaded,
    EndFile { reason: String },
    Position(f64),
    Duration(f64),
    Paused(bool),
    Volume(f64),
    Mute(bool),
    /// 源视频分辨率（来自 mpv 的 `video-params` 属性）
    VideoSize { width: i64, height: i64 },
    /// 原始事件，便于排查
    Other(String),
}

pub struct MpvClient {
    pipe_name: String,
    writer: Mutex<WriteHalf<Pipe>>,
    pending: Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>>,
    events: broadcast::Sender<MpvEvent>,
    req_id: std::sync::atomic::AtomicI64,
    alive: Arc<AtomicBool>,
}

impl MpvClient {
    /// 连接已启动的 mpv 管道。会重试直到超时（mpv 启动到管道可用有几百毫秒延迟）。
    pub async fn connect(pipe_name: &str, timeout_ms: u64) -> Result<Arc<Self>> {
        let path = if pipe_name.starts_with(r"\\.\pipe\") {
            pipe_name.to_string()
        } else {
            format!(r"\\.\pipe\{pipe_name}")
        };

        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        let mut last_err = String::new();

        loop {
            match tokio::net::windows::named_pipe::ClientOptions::new().open(&path) {
                Ok(pipe) => {
                    let (reader, writer) = tokio::io::split(pipe);
                    let (events_tx, _) = broadcast::channel(256);
                    let pending: Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>> =
                        Arc::new(Mutex::new(HashMap::new()));
                    let alive = Arc::new(AtomicBool::new(true));

                    let client = Arc::new(MpvClient {
                        pipe_name: path.clone(),
                        writer: Mutex::new(writer),
                        pending: pending.clone(),
                        events: events_tx.clone(),
                        req_id: std::sync::atomic::AtomicI64::new(1),
                        alive: alive.clone(),
                    });

                    // 读循环：读半边独立跑，任何响应/事件都在这里分派。
                    {
                        let pending = pending.clone();
                        let events = events_tx.clone();
                        let alive = alive.clone();
                        spawn_reader(reader, pending, events, alive);
                    }

                    // 订阅关键属性变化，让 mpv 主动推送而不是我们轮询。
                    //
                    // `video-params` 给出**源视频的真实像素尺寸**（w/h），
                    // 标题栏的分辨率就靠它。注意它和 `width`/`height` 不同 ——
                    // 后者是**窗口**尺寸，会随我们嵌入的矩形变化，不是片源分辨率。
                    for prop in [
                        "time-pos",
                        "duration",
                        "pause",
                        "volume",
                        "mute",
                        "video-params",
                    ] {
                        let _ = client.command(&json!(["observe_property", 1, prop])).await;
                    }

                    return Ok(client);
                }
                Err(e) => {
                    last_err = e.to_string();
                    if std::time::Instant::now() >= deadline {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
        Err(Error::Player(format!(
            "连接 mpv 管道超时（{last_err}）；请确认 runtime/mpv/mpv.exe 存在"
        )))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<MpvEvent> {
        self.events.subscribe()
    }

    pub fn pipe(&self) -> &str {
        &self.pipe_name
    }

    pub fn is_connected(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// 发送一条 mpv 命令并等待其响应。
    pub async fn command(&self, cmd: &Value) -> Result<Value> {
        if !self.is_connected() {
            return Err(Error::Player("mpv 连接已断开".into()));
        }

        let id = self.req_id.fetch_add(1, Ordering::SeqCst);
        let payload = json!({ "command": cmd, "request_id": id });

        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);

        {
            let mut w = self.writer.lock().await;
            let line = format!("{payload}\n");
            if let Err(e) = w.write_all(line.as_bytes()).await {
                self.pending.lock().await.remove(&id);
                return Err(Error::Player(format!("写入 mpv 管道失败：{e}")));
            }
            if let Err(e) = w.flush().await {
                self.pending.lock().await.remove(&id);
                return Err(Error::Player(format!("flush mpv 管道失败：{e}")));
            }
        }

        match tokio::time::timeout(std::time::Duration::from_secs(5), rx).await {
            Ok(Ok(v)) => {
                // mpv 用 {"error":"xxx"} 表达命令失败
                if let Some(err) = v.get("__error").and_then(Value::as_str) {
                    return Err(Error::Player(format!("mpv 命令失败：{err}")));
                }
                Ok(v)
            }
            Ok(Err(_)) => Err(Error::Player("mpv 未响应命令".into())),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(Error::Player("mpv 命令超时".into()))
            }
        }
    }

    pub async fn set_property(&self, name: &str, value: Value) -> Result<()> {
        self.command(&json!(["set_property", name, value])).await?;
        Ok(())
    }

    /// 加载并播放一个地址。
    pub async fn loadfile(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
        is_live: bool,
    ) -> Result<()> {
        // 切换直播/点播时先 stop：mpv 复用同一个实例会把上一次的 demuxer 状态带过来，
        // 表现为"切台后黑屏但有声音"。
        let _ = self.command(&json!(["stop"])).await;

        // header 必须在 loadfile 之前设置，否则首帧请求不带 header 会被源站 403。
        let mut fields: Vec<String> = Vec::new();
        for (k, v) in headers {
            let lk = k.to_ascii_lowercase();
            match lk.as_str() {
                "referer" | "referrer" => {
                    let _ = self.set_property("referrer", json!(v)).await;
                }
                "user-agent" => {
                    let _ = self.set_property("user-agent", json!(v)).await;
                }
                _ => fields.push(format!("{k}: {v}")),
            }
        }
        // http-header-fields 是数组属性，必须一次性设置（多次 set_property 会互相覆盖）
        if !fields.is_empty() {
            let _ = self.set_property("http-header-fields", json!(fields)).await;
        }

        if is_live {
            // 直播：追最新、不起缓冲，换取切台速度
            let _ = self.set_property("cache", json!("no")).await;
            let _ = self.set_property("cache-pause", json!(false)).await;
        } else {
            let _ = self.set_property("cache", json!("auto")).await;
        }

        self.command(&json!(["loadfile", url, "replace"])).await?;
        Ok(())
    }
}

fn spawn_reader(
    reader: ReadHalf<Pipe>,
    pending: Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>>,
    events: broadcast::Sender<MpvEvent>,
    alive: Arc<AtomicBool>,
) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let Ok(v) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    handle_line(v, &pending, &events).await;
                }
                Ok(None) => break,
                Err(_) => break,
            }
        }
        alive.store(false, Ordering::SeqCst);
        // 断开后把所有等待中的命令失败掉，否则调用方会挂到超时。
        let mut map = pending.lock().await;
        for (_, tx) in map.drain() {
            let _ = tx.send(json!({ "__error": "disconnected" }));
        }
        eprintln!("[WARN][mpv] IPC 读循环结束，mpv 可能已退出");
    });
}

async fn handle_line(
    v: Value,
    pending: &Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>>,
    events: &broadcast::Sender<MpvEvent>,
) {
    // 响应（带 request_id）
    if let Some(id) = v.get("request_id").and_then(Value::as_i64) {
        if let Some(tx) = pending.lock().await.remove(&id) {
            let err = v.get("error").and_then(Value::as_str).unwrap_or("success");
            if err == "success" {
                let _ = tx.send(v.get("data").cloned().unwrap_or(Value::Null));
            } else {
                let _ = tx.send(json!({ "__error": err }));
            }
            return;
        }
    }

    // 事件
    let Some(ev) = v.get("event").and_then(Value::as_str) else {
        return;
    };
    let parsed = match ev {
        "file-loaded" => MpvEvent::FileLoaded,
        "end-file" => MpvEvent::EndFile {
            reason: v
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("eof")
                .to_string(),
        },
        "property-change" => {
            let name = v.get("name").and_then(Value::as_str).unwrap_or("");
            let data = v.get("data");
            match name {
                // ## `data: null` 不是 0，而是「此刻不可用」
                //
                // mpv 在 seek 进行中 / 文件切换瞬间会推 time-pos=null、duration=null。
                // 以前一律 `unwrap_or(0.0)` 当成 0 写进状态：拖动时位置被瞬间清成 0
                // → 进度条弹回；换集后 duration 被后到的 null 事件清成 0 → 时长不动。
                //   · time-pos=null（seek 正在找帧）→ 忽略，保留旧位置，seek 完成后新值覆盖；
                //   · duration=null（stop/loadfile 卸载旧文件时必然发一次）→ 传 NaN
                //     哨兵给 mpv.rs，由它按 file_loaded 决定是否清 0：open() 刚清过、
                //     新文件尚未 loaded 时把旧时长清 0，避免新一集起播前还显示上一集时长；
                //     新文件已 loaded 后的 null 不覆盖有效时长。
                "time-pos" => match data.and_then(Value::as_f64) {
                    Some(t) if t.is_finite() => MpvEvent::Position(t.max(0.0)),
                    _ => return,
                },
                "duration" => match data.and_then(Value::as_f64) {
                    Some(d) if d.is_finite() && d >= 0.0 => MpvEvent::Duration(d),
                    _ => MpvEvent::Duration(f64::NAN),
                },
                "pause" => match data.and_then(Value::as_bool) {
                    Some(b) => MpvEvent::Paused(b),
                    None => return,
                },
                "volume" => match data.and_then(Value::as_f64) {
                    Some(x) if x.is_finite() => MpvEvent::Volume(x),
                    _ => return,
                },
                "mute" => match data.and_then(Value::as_bool) {
                    Some(b) => MpvEvent::Mute(b),
                    None => return,
                },
                "video-params" => {
                    // mpv 在 metadata 为空（刚 loadfile、还没解码出首帧）时
                    // 会推 data=null，此时给 0×0，前端据此不显示分辨率。
                    let w = data
                        .and_then(|d| d.get("w"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let h = data
                        .and_then(|d| d.get("h"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    MpvEvent::VideoSize { width: w, height: h }
                }
                other => MpvEvent::Other(format!("property:{other}")),
            }
        }
        other => MpvEvent::Other(other.to_string()),
    };
    // 无人订阅时 send 会失败，属正常
    let _ = events.send(parsed);
}
