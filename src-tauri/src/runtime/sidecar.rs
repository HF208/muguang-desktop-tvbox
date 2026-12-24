//! sidecar 进程的 NDJSON JSON-RPC 客户端。
//!
//! 设计要点（对应 docs/IPC-CONTRACT.md）：
//! - 每个 sidecar 一个常驻进程，stdin 写请求、stdout 读响应，行分隔 JSON。
//! - stdout 由独立 task 持续读取并分派到 `pending` 表；**绝不阻塞在单个请求上**。
//! - 每个请求有独立硬超时，超时后 `kill` 整个进程（Java/Python 死锁无法从外部优雅打断）。
//! - stderr 逐行进日志，便于排查源问题。
//! - Windows 下必须 `CREATE_NO_WINDOW`，否则每次拉起 sidecar 会闪黑框。

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex};
use tokio::time::{timeout, Duration};

use crate::error::{Error, Result};
use crate::model::LogLevel;

/// 单次请求的默认硬超时。
///
/// ## 为什么从 8s 提到 20s
///
/// 这是**底层管道调用**的超时，比聚合层的单源超时更靠内。
/// 原来 8 秒会先触发，把「源其实还在算」的请求判死：
///
/// 实测同一个关键词「谷雨」连续搜 10 次，命中数在 49～304 之间剧烈波动，
/// 而耗时恰好分成两组 —— 8 秒组命中 280+，45 秒组只命中 49~249。
/// 原因就是部分源被 8 秒截断，且它们在 JVM 里仍占着并发位。
///
/// 提到 20 秒：让真正慢但能出结果的源有机会完成。
/// 聚合层仍会在 45 秒整体兜底，不会无限等。
pub const DEFAULT_TIMEOUT_MS: u64 = 20_000;
/// 握手超时：比普通请求更宽松，因为要起解释器 / JVM。
pub const INIT_TIMEOUT_MS: u64 = 30_000;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 等待中的请求。
///
/// 第二个字段 `flat` 表示响应格式：
/// - `false`：暮光 通用协议 `{id, ok, result}` 或 `{id, ok:false, error:{...}}`
/// - `true`：SpiderRunner 的**原始信封** `{id, ok, data, pp}`，整包透传给上层的
///   `unwrap_envelope` 自己解。
///
/// 不区分就会踩这个坑：通用 `dispatch` 只找 `result`/`error`，
/// 而 SpiderRunner 把业务数据放在 `data`（字符串），于是 `result` 恒为 null，
/// 上层只能报「未知错误」，看着像源挂了，其实数据和 `ok:true` 都在信封里。
type Pending = Arc<Mutex<HashMap<String, (oneshot::Sender<Result<Value>>, bool)>>>;

/// 一个 sidecar 进程的句柄。
pub struct Sidecar {
    name: String,
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    pending: Pending,
    seq: AtomicU64,
    timeout_ms: AtomicU64,
    alive: AtomicBool,
    started_ms: AtomicI64,
    /// 是否为「共享宿主」（同一个 jar 被多个站点共用）。
    ///
    /// 共享宿主上**不能**执行「超时即 kill」和「drop 即 kill」这类
    /// 破坏性操作 —— 会连带杀掉其他所有站点。
    shared: bool,
}

impl Sidecar {
    /// 启动 sidecar。`program` 例如 `python.exe`、`node.exe`、`java.exe`；
    /// `args` 是传给程序的参数；`envc` 额外环境变量。
    pub async fn spawn(
        name: impl Into<String>,
        program: &str,
        args: &[String],
        extra_env: &[(&str, String)],
        timeout_ms: u64,
    ) -> Result<Arc<Sidecar>> {
        Self::spawn_opts(name, program, args, extra_env, timeout_ms, true).await
    }

    /// 带选项的启动。
    ///
    /// `kill_on_drop = false` 用于**共享宿主**：同一个 jar 的几十个站点
    /// 共用一个 JVM，它的生命周期由共享表管理 ——
    /// 如果还开 kill_on_drop，任何一个 `ProcessRuntime` 被 drop
    /// （LRU 淘汰、切入内置内核、播放结束…）都会把整个 JVM 杀掉，
    /// 其他站点随之全部失效。
    pub async fn spawn_opts(
        name: impl Into<String>,
        program: &str,
        args: &[String],
        extra_env: &[(&str, String)],
        timeout_ms: u64,
        kill_on_drop: bool,
    ) -> Result<Arc<Sidecar>> {
        let name = name.into();
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(kill_on_drop);

        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        // Python 必须 UTF-8，否则中文标题在 Win10 上会因 cp936 直接抛 UnicodeEncodeError。
        cmd.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");

        #[cfg(target_os = "windows")]
        {
            // CommandExt 提供 creation_flags；必须在作用域内引入才能调用
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| Error::Spawn(format!("{name}: {program} ({e})")))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Spawn(format!("{name}: stdin 不可用")))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Spawn(format!("{name}: stdout 不可用")))?;
        let stderr = child.stderr.take();

        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));

        let sidecar = Arc::new(Sidecar {
            name: name.clone(),
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            pending: pending.clone(),
            seq: AtomicU64::new(1),
            timeout_ms: AtomicU64::new(timeout_ms),
            alive: AtomicBool::new(true),
            started_ms: AtomicI64::new(now_ms()),
            // kill_on_drop = false 的即为共享宿主（见 spawn_opts 的注释）
            shared: !kill_on_drop,
        });

        // stdout 读取循环：所有响应统一在此分派。
        {
            let pending = pending.clone();
            let alive = alive.clone();
            let name = name.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                loop {
                    match lines.next_line().await {
                        Ok(Some(line)) => {
                            let line = line.trim();
                            if line.is_empty() {
                                continue;
                            }
                            match serde_json::from_str::<Value>(line) {
                                Ok(v) => dispatch(&pending, v).await,
                                Err(e) => {
                                    // 污染 stdout 是最常见的故障，明确报出来而不是静默丢弃。
                                    log_line(LogLevel::Warn, &name, &format!(
                                        "stdout 出现非 JSON 行（{e}）：{}",
                                        truncate(line, 200)
                                    ));
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            log_line(LogLevel::Error, &name, &format!("读取 stdout 失败：{e}"));
                            break;
                        }
                    }
                }
                alive.store(false, Ordering::SeqCst);
                fail_all(&pending, Error::ProcessGone(format!("{name} 的 stdout 已关闭"))).await;
                log_line(LogLevel::Warn, &name, "进程已退出");
            });
        }

        // stderr 循环：源日志，一律转成 runtime log。
        if let Some(stderr) = stderr {
            let name = name.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let lv = if line.contains("[ERROR]") {
                        LogLevel::Error
                    } else if line.contains("[WARN]") {
                        LogLevel::Warn
                    } else {
                        LogLevel::Debug
                    };
                    // 百度分享上下文捕获：jar 解析详情时会打出 `url:https://pan.baidu.com/s/<short>?pwd=<pwd>`，
                    // 宿主的「百度无限」免转存直连（签名 share/list 取 dlink）需要 short+pwd。
                    crate::pan_cloud::record_share_line(&line);
                    log_line(lv, &name, &truncate(&line, 500));
                }
            });
        }

        Ok(sidecar)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// 探测内部线程池是否还能响应。
    ///
    /// ## 为什么需要「深度」探活
    ///
    /// `is_alive()` 只说明**进程还在**，不能说明它还能干活。
    /// SpiderRunner 的 `WORKERS` 是固定 24 线程池，一个源在内部
    /// 死循环时线程**永不归还**；攒满 24 个后进程活着但一条结果都出不来。
    ///
    /// `__ping__`（注意是两个下划线）由主线程直接处理、**不进 WORKERS**，
    /// 所以「ping 能回但业务全超时」= 线程池已卡死。
    ///
    /// ## 曾经的严重 bug（勿再犯）
    ///
    /// 第一版这里发的是 `__ping`（单下划线），SpiderRunner 只认
    /// `__ping__`，于是**每次 ping 都失败** → 健康检查把**健康**的 JVM
    /// 全部杀掉 → 下次搜索冷启动导致首次搜索全超时、播放中 JVM
    /// 消失导致「站点无法播放」。
    ///
    /// 现在严格按 SpiderRunner 的协议发扁平包：`{className, method, args}`。
    pub async fn ping_quick(&self, timeout_ms: u64) -> bool {
        if !self.is_alive() {
            return false;
        }
        // __ping__ 不需要 className，但扁平协议里字段要齐全
        let req = json!({
            "className": "",
            "method": "__ping__",
            "args": [],
        });
        matches!(
            self.call_flat("__ping__", req, timeout_ms).await,
            Ok(_)
        )
    }

    pub fn uptime_ms(&self) -> i64 {
        now_ms() - self.started_ms.load(Ordering::SeqCst)
    }

    /// 覆盖超时（`__init` 里由调用方按源配置调整）。
    pub fn set_timeout_ms(&self, ms: u64) {
        self.timeout_ms.store(ms.clamp(1_000, 120_000), Ordering::SeqCst);
    }

    fn next_id(&self) -> String {
        format!("{}-{}", self.name, self.seq.fetch_add(1, Ordering::SeqCst))
    }

    /// 发请求并等待响应。超时或进程死亡时不重试——由上层决定是否重建实例。
    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.call_with_timeout(method, params, self.timeout_ms.load(Ordering::SeqCst))
            .await
    }

    pub async fn call_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value> {
        let body = json!({ "method": method, "params": params });
        self.send_line(method, body, timeout_ms, false).await
    }

    /// 发送**扁平**结构的一行 JSON，额外字段直接并入顶层。
    ///
    /// 通用协议是 `{id, method, params}`，但 SpiderRunner 要的是
    /// `{id, className, method, args}`（无 `params` 包装），
    /// 因此需要这条直通道，否则 JVM 侧取 `className` 会拿到 null。
    pub async fn call_flat(
        &self,
        label: &str,
        extra: Value,
        timeout_ms: u64,
    ) -> Result<Value> {
        self.send_line(label, extra, timeout_ms, true).await
    }

    /// 统一出口：拼 `id`、注册回调、写入 stdin、等待响应。
    ///
    /// `body` 是不含 `id` 的顶层字段，这里补上 `id` 后整行发送。
    async fn send_line(&self, label: &str, body: Value, timeout_ms: u64, flat: bool) -> Result<Value> {
        if !self.is_alive() {
            return Err(Error::ProcessGone(self.name.clone()));
        }

        let id = self.next_id();
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id.clone(), (tx, flat));

        let mut obj = body;
        if let Some(o) = obj.as_object_mut() {
            o.insert("id".to_string(), json!(id));
        }
        let line = obj.to_string();
        {
            let mut stdin = self.stdin.lock().await;
            // 写完立刻 flush：stdin 是管道，不 flush 会让 sidecar 永远等不到请求。
            if let Err(e) = stdin.write_all(format!("{line}\n").as_bytes()).await {
                self.pending.lock().await.remove(&id);
                self.alive.store(false, Ordering::SeqCst);
                return Err(Error::ProcessGone(format!("写入 stdin 失败：{e}")));
            }
            if let Err(e) = stdin.flush().await {
                self.pending.lock().await.remove(&id);
                self.alive.store(false, Ordering::SeqCst);
                return Err(Error::ProcessGone(format!("flush stdin 失败：{e}")));
            }
        }

        match timeout(Duration::from_millis(timeout_ms), rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => {
                self.pending.lock().await.remove(&id);
                Err(Error::ProcessGone(self.name.clone()))
            }
            Err(_) => {
                self.pending.lock().await.remove(&id);
                log_line(
                    LogLevel::Warn,
                    &self.name,
                    &format!("{label} 超过 {timeout_ms}ms"),
                );
                // ## 超时不能一律 kill —— 共享宿主会被整个杀掉
                //
                // 单源独占进程时，「超时即 kill」是对的：挂死的连接不可恢复。
                //
                // 但 JAR 源现在**按 jar 共享一个 JVM**（几十个站点共用）。
                // 这里如果 kill，第一个超时的站点就会把整个 JVM 杀掉，
                // 其余所有站点立刻报「源进程已退出」——
                // 实测一次搜索里 37 个源就是这么整片失效的。
                //
                // 所以：共享宿主只让本次请求超时失败，不动进程；
                // 独占进程仍保持 kill（那是安全的）。
                if !self.shared {
                    self.kill().await;
                }
                Err(Error::Timeout(timeout_ms))
            }
        }
    }

    /// 发请求并把 `result` 反序列化成具体类型。
    pub async fn call_as<T: DeserializeOwned>(&self, method: &str, params: Value) -> Result<T> {
        let v = self.call(method, params).await?;
        serde_json::from_value(v).map_err(|e| Error::Protocol(format!("{method} 响应结构不符：{e}")))
    }

    /// 发通知（无 id、不等响应）。
    pub async fn notify(&self, method: &str) -> Result<()> {
        if !self.is_alive() {
            return Ok(());
        }
        let line = json!({"method": method}).to_string();
        let mut stdin = self.stdin.lock().await;
        let _ = stdin.write_all(format!("{line}\n").as_bytes()).await;
        let _ = stdin.flush().await;
        Ok(())
    }

    /// 强制终止。
    pub async fn kill(&self) {
        self.alive.store(false, Ordering::SeqCst);
        fail_all(&self.pending, Error::ProcessGone(self.name.clone())).await;
        let mut child = self.child.lock().await;
        let _ = child.start_kill();
        // 给 2s 让 OS 回收，然后交给 kill_on_drop 兜底。
        let _ = timeout(Duration::from_secs(2), child.wait()).await;
    }
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        // Child 上开了 kill_on_drop，这里不额外操作；仅标记状态。
        self.alive.store(false, Ordering::SeqCst);
    }
}

async fn dispatch(pending: &Pending, v: Value) {
    let Some(id) = v.get("id").and_then(Value::as_str).map(str::to_owned) else {
        return;
    };
    let entry = pending.lock().await.remove(&id);
    let Some((tx, flat)) = entry else {
        return;
    };
    // SpiderRunner 信封整包透传，交给上层 unwrap_envelope 处理
    if flat {
        let _ = tx.send(Ok(v));
        return;
    }
    let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let out = if ok {
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    } else {
        let err = v.get("error");
        let code = err
            .and_then(|e| e.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("SPIDER_THROW");
        let msg = err
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("未知错误");
        let detail = err
            .and_then(|e| e.get("detail"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        Err(map_error(code, msg, &detail))
    };
    let _ = tx.send(out);
}

fn map_error(code: &str, msg: &str, detail: &str) -> Error {
    let text = if detail.is_empty() {
        msg.to_owned()
    } else {
        format!("{msg} — {detail}")
    };
    match code {
        "BAD_PARAMS" => Error::BadParams(text),
        "UNSUPPORTED" => Error::Unsupported(text),
        "NOT_FOUND" => Error::NotFound(text),
        "TIMEOUT" => Error::Timeout(0),
        "NOT_INIT" => Error::Protocol(text),
        _ => Error::Remote(text),
    }
}

async fn fail_all(pending: &Pending, err: Error) {
    let mut map = pending.lock().await;
    for (_, (tx, _)) in map.drain() {
        let e = match &err {
            Error::ProcessGone(m) => Error::ProcessGone(m.clone()),
            other => Error::Internal(other.to_string()),
        };
        let _ = tx.send(Err(e));
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        let head: String = s.chars().take(n).collect();
        format!("{head}…")
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 统一日志出口：子进程（JVM / python / node）的 stderr 都走这里。
///
/// ## 必须优先写进主 Logger
///
/// 原来这里只有 `eprintln!`。发布版是 GUI 程序（`CREATE_NO_WINDOW`），
/// 没有控制台，**stderr 直接进垃圾桶** —— 于是子进程崩溃时
/// 日志里连一行 java 报错都留不下，只剩一句
/// 「源进程已退出：flush stdin 失败」，根本没法定位。
///
/// 现在先尝试全局 Logger（会落盘 + 推前端「运行日志」），
/// 只有在 Logger 尚未注册时才退回 eprintln。
pub fn log_line(level: LogLevel, scope: &str, message: &str) {
    match crate::log::global() {
        Some(lg) => lg.log(level, scope, message),
        None => eprintln!("[{level:?}][{scope}] {message}"),
    }
}
