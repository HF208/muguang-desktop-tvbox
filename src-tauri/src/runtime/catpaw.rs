//! 猫爪（catpaw / CatVodSpiderios）JS 插件运行时。
//!
//! ## 这类「订阅」和普通配置不一样
//!
//! 用户的订阅地址可能长这样：
//!
//! ```text
//! https://.../index.js.md5
//! ```
//!
//! 它返回的不是站点 JSON，而是真正的 JS 脚本（地址去掉 `.md5`）的 MD5。
//! JS 脚本是 CommonJS 模块，导出 `start({port}) / stop()`；启动后会在本机
//! 起一个 HTTP 服务：
//!
//! ```text
//! GET  /config                         → { video: { sites: [...] }, ... }
//! POST /spider/<key>/<type>/home       → { class, filters, list }
//! POST /spider/<key>/<type>/category   → { page, pagecount, list }
//! POST /spider/<key>/<type>/search     → { list }
//! POST /spider/<key>/<type>/detail     → { list: [ { vod_play_url, ... } ] }
//! POST /spider/<key>/<type>/play       → { parse, url, header, format }
//! ```
//!
//! 所以适配分两段：
//! 1. 刷新订阅时：下载 JS → 校验 MD5 → 保存到工作目录 → 启动插件 →
//!    拉取 `/config` → 把里面的每个站点变成 `RuntimeKind::Catpaw` 的 `SourceSpec`，
//!    `api` 写成 `catpaw://<脚本MD5>/spider/<key>/3`；
//! 2. 运行时：一个插件只启动一个共享 Node 服务进程；每个站点通过进程内
//!    reqwest 调本机 `/spider/...` 接口（不含 JVM、不占每站点进程槽位）。
//!
//! 一个订阅有 60~100 个站点，绝不能每个站点都拉一次插件进程；管理器按脚本
//! MD5 复用同一个本地服务，并在进程退出后下次使用时自动拉起。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::model::{Detail, Episode, Item, PlayUrl, RuntimeKind, SourceSpec};
use crate::runtime::{Capabilities, SourceRuntime};

const READY_PREFIX: &str = "@@CATPAW_READY@@";
const RUNNER_SOURCE: &str = include_str!("catpaw_runner.cjs");
const START_TIMEOUT_SECS: u64 = 75;
const REQ_TIMEOUT_SECS: u64 = 45;

// ───────────────────────── 地址 / MD5 工具 ─────────────────────────

/// 识别「JS 源 + MD5」订阅地址：路径以 `.js.md5` 结尾（忽略 query）。
pub fn is_js_md5_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or("");
    path.ends_with(".js.md5")
}

/// `.js.md5` → 实际 JS 地址（只去掉路径末尾的 `.md5`，保留 query / fragment）。
pub fn js_url_from_md5(url: &str) -> Option<String> {
    let u = url.trim();
    let qpos = u.find(['?', '#']).unwrap_or(u.len());
    let (base, suffix) = u.split_at(qpos);
    if !base.to_ascii_lowercase().ends_with(".js.md5") {
        return None;
    }
    Some(format!("{}{}", &base[..base.len() - 4], suffix))
}

/// 16 进制 MD5。项目没有引入 md5 crate，这里用标准 RFC 1321 实现。
pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6,
        10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];

    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;

    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            *word = u32::from_le_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let tmp = a
                .wrapping_add(f)
                .wrapping_add(K[i])
                .wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(tmp.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = String::with_capacity(32);
    for v in [a0, b0, c0, d0] {
        for byte in v.to_le_bytes() {
            out.push_str(&format!("{byte:02x}"));
        }
    }
    out
}

pub fn plugin_dir(work_dir: &Path, plugin_id: &str) -> PathBuf {
    work_dir.join("catpaw").join(plugin_id)
}

/// 把校验通过的插件脚本保存到工作目录（按 MD5 分目录，更新自然换新目录）。
pub fn install_plugin(work_dir: &Path, plugin_id: &str, js: &[u8]) -> Result<PathBuf> {
    if plugin_id.len() != 32 || !plugin_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::BadParams("猫爪插件 ID 非法".into()));
    }
    let dir = plugin_dir(work_dir, plugin_id);
    std::fs::create_dir_all(dir.join("cache"))?;
    let script = dir.join("index.cjs");
    let same = std::fs::read(&script).map(|old| old == js).unwrap_or(false);
    if !same {
        let tmp = dir.join("index.cjs.tmp");
        std::fs::write(&tmp, js)?;
        std::fs::rename(&tmp, &script)?;
    }
    Ok(script)
}

fn ensure_runner(work_dir: &Path) -> Result<PathBuf> {
    let dir = work_dir.join("catpaw");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("runner.cjs");
    let same = std::fs::read_to_string(&path)
        .map(|s| s == RUNNER_SOURCE)
        .unwrap_or(false);
    if !same {
        let tmp = dir.join("runner.cjs.tmp");
        std::fs::write(&tmp, RUNNER_SOURCE)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(path)
}

/// 刷新订阅时：启动插件并 GET `/config`，拿到站点列表。
pub async fn load_plugin_config(
    plugin_id: &str,
    node_exe: &Path,
    work_dir: &Path,
    http: &reqwest::Client,
) -> Result<Value> {
    let port = manager().ensure(plugin_id, node_exe, work_dir).await?;
    let url = format!("http://127.0.0.1:{port}/config");
    let mut last_err = String::new();
    for attempt in 0..6 {
        match http
            .get(&url)
            .timeout(Duration::from_secs(20))
            .send()
            .await
        {
            Ok(resp) => {
                let status = resp.status();
                let bytes = resp.bytes().await.unwrap_or_default();
                if status.is_success() {
                    let text = String::from_utf8_lossy(&bytes);
                    match serde_json::from_str::<Value>(&text) {
                        Ok(v) => return Ok(v),
                        Err(e) => last_err = format!("返回非 JSON：{e}"),
                    }
                } else {
                    last_err = format!("HTTP {status}");
                }
            }
            Err(e) => last_err = e.to_string(),
        }
        if attempt < 5 {
            tokio::time::sleep(Duration::from_millis(250 * (attempt + 1) as u64)).await;
        }
    }
    Err(Error::Net(format!(
        "读取猫爪插件配置失败（{url}）：{last_err}"
    )))
}

/// 把 `/config` 的 `video.sites` 映射成普通 `SourceSpec`。
pub fn parse_config(v: &Value, plugin_id: &str, origin: &str) -> crate::config::ParsedConfig {
    let mut out = crate::config::ParsedConfig {
        format: Some(crate::model::SubFormat::Json),
        ..Default::default()
    };
    let sites = v
        .get("video")
        .and_then(|x| x.get("sites"))
        .and_then(|x| x.as_array())
        .or_else(|| v.get("sites").and_then(|x| x.as_array()));
    let Some(arr) = sites else {
        out.warnings.push("猫爪插件配置中没有 video.sites".into());
        return out;
    };
    for s in arr {
        let key = s
            .get("key")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let name = s
            .get("name")
            .and_then(|x| x.as_str())
            .unwrap_or(&key)
            .trim()
            .to_string();
        let raw_api = s
            .get("api")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if key.is_empty() || raw_api.is_empty() || name.is_empty() {
            continue;
        }
        if s.get("enable").map(|x| x == &Value::Bool(false)).unwrap_or(false) {
            continue;
        }
        let api_path = if raw_api.starts_with('/') {
            raw_api
        } else {
            format!("/{raw_api}")
        };
        let searchable = json_flag(s.get("searchable"), true);
        let quick = json_flag(s.get("quickSearch"), searchable);
        let ext = s
            .get("ext")
            .map(|x| match x {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default();
        let order = out.sites.len() as u32;
        out.sites.push(SourceSpec {
            key: key.clone(),
            name,
            kind: RuntimeKind::Catpaw,
            api: format!("catpaw://{plugin_id}{api_path}"),
            ext,
            env: None,
            jar: String::new(),
            searchable,
            quick_search: quick,
            origin: origin.to_owned(),
            order,
            player_type: None,
        });
    }
    out
}

fn json_flag(v: Option<&Value>, default: bool) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|x| x != 0).unwrap_or(default),
        Some(Value::String(s)) => !(s.trim() == "0" || s.eq_ignore_ascii_case("false")),
        _ => default,
    }
}

// ───────────────────────── 插件进程管理器 ─────────────────────────

struct ProcEntry {
    child: tokio::process::Child,
    port: u16,
}

pub struct CatpawManager {
    procs: Mutex<HashMap<String, ProcEntry>>,
    start_lock: tokio::sync::Mutex<()>,
}

static MANAGER: OnceLock<CatpawManager> = OnceLock::new();

pub fn manager() -> &'static CatpawManager {
    MANAGER.get_or_init(|| CatpawManager {
        procs: Mutex::new(HashMap::new()),
        start_lock: tokio::sync::Mutex::new(()),
    })
}

fn lock_procs(m: &Mutex<HashMap<String, ProcEntry>>) -> std::sync::MutexGuard<'_, HashMap<String, ProcEntry>> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl CatpawManager {
    /// 进程是否仍活着（顺带回收已退出子进程）。
    pub fn is_alive(&self, plugin_id: &str) -> bool {
        let mut map = lock_procs(&self.procs);
        if let Some(e) = map.get_mut(plugin_id) {
            match e.child.try_wait() {
                Ok(None) => return true,
                _ => {
                    map.remove(plugin_id);
                    return false;
                }
            }
        }
        false
    }

    pub fn port(&self, plugin_id: &str) -> Option<u16> {
        let map = lock_procs(&self.procs);
        map.get(plugin_id).map(|e| e.port)
    }

    /// 该回环端口是否是当前由本软件管理的猫爪插件服务。
    ///
    /// 供 `fetch_image` 的 SSRF 防护放行猫爪插件自己的封面代理（只放行登记在案的端口）。
    pub fn owns_port(&self, port: u16) -> bool {
        let map = lock_procs(&self.procs);
        map.values().any(|e| e.port == port)
    }

    /// 确保某插件的本地服务在跑，返回实际端口。
    pub async fn ensure(
        &self,
        plugin_id: &str,
        node_exe: &Path,
        work_dir: &Path,
    ) -> Result<u16> {
        if self.is_alive(plugin_id) {
            if let Some(p) = self.port(plugin_id) {
                return Ok(p);
            }
        }
        let _guard = self.start_lock.lock().await;
        if self.is_alive(plugin_id) {
            if let Some(p) = self.port(plugin_id) {
                return Ok(p);
            }
        }
        let dir = plugin_dir(work_dir, plugin_id);
        let script = dir.join("index.cjs");
        if !script.is_file() {
            return Err(Error::NotFound(format!(
                "猫爪插件脚本不存在：{}（请刷新订阅）",
                script.display()
            )));
        }
        std::fs::create_dir_all(dir.join("cache"))?;
        let runner = ensure_runner(work_dir)?;
        let port = pick_free_port()?;
        let log_path = dir.join("runner.log");
        let log_file = std::fs::File::create(&log_path)?;

        let mut cmd = tokio::process::Command::new(node_exe);
        cmd.arg(&runner).arg(&script).arg(port.to_string());
        cmd.current_dir(&dir);
        cmd.env("PORT", port.to_string());
        cmd.env("DEV_HTTP_PORT", port.to_string());
        cmd.env("HOST", "127.0.0.1");
        cmd.env("MINI_HOST", "127.0.0.1");
        cmd.env("CATVOD_DISABLE_AUTOSTART", "1");
        cmd.env("CATPAW_CACHE_DIR", dir.join("cache"));
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::from(log_file));
        cmd.kill_on_drop(false);
        #[cfg(target_os = "windows")]
        {
            // 0x08000000 = CREATE_NO_WINDOW：不要闪黑框
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| Error::Spawn(format!("启动猫爪插件 Node 失败：{e}")))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Spawn("猫爪插件 stdout 不可读".into()))?;
        let mut lines = tokio::io::BufReader::new(stdout).lines();
        use tokio::io::AsyncBufReadExt;

        let ready = tokio::time::timeout(Duration::from_secs(START_TIMEOUT_SECS), async {
            let mut tail: Vec<String> = Vec::new();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        if let Some(rest) = line.strip_prefix(READY_PREFIX) {
                            let v: Value = serde_json::from_str(rest.trim()).map_err(|e| {
                                Error::Protocol(format!("猫爪 ready 行解析失败：{e}"))
                            })?;
                            let p = v
                                .get("port")
                                .and_then(|x| x.as_u64())
                                .unwrap_or(0) as u16;
                            if p == 0 {
                                return Err(Error::Protocol("猫爪插件返回端口 0".into()));
                            }
                            return Ok(p);
                        }
                        if !line.trim().is_empty() {
                            tail.push(line);
                            if tail.len() > 24 {
                                tail.remove(0);
                            }
                        }
                    }
                    Ok(None) => {
                        let detail = std::fs::read_to_string(&log_path).unwrap_or_default();
                        let d = detail.trim();
                        let d: String = d.chars().rev().take(600).collect::<String>().chars().rev().collect();
                        return Err(Error::Spawn(format!(
                            "猫爪插件提前退出：{}{}",
                            tail.last().cloned().unwrap_or_default(),
                            if d.is_empty() { String::new() } else { format!("；日志：{d}") }
                        )));
                    }
                    Err(e) => return Err(Error::Spawn(format!("读取猫爪插件输出失败：{e}"))),
                }
            }
        })
        .await;

        match ready {
            Ok(Ok(actual_port)) => {
                // 继续排空 stdout，防止插件日志把管道写满。
                let log_append = log_path.clone();
                tokio::spawn(async move {
                    use tokio::io::AsyncWriteExt;
                    let mut f = tokio::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&log_append)
                        .await
                        .ok();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Some(file) = f.as_mut() {
                            let _ = file
                                .write_all(format!("[stdout] {line}\n").as_bytes())
                                .await;
                        }
                    }
                });
                let mut map = lock_procs(&self.procs);
                if let Some(mut old) = map.remove(plugin_id) {
                    let _ = old.child.start_kill();
                }
                map.insert(
                    plugin_id.to_string(),
                    ProcEntry {
                        child,
                        port: actual_port,
                    },
                );
                Ok(actual_port)
            }
            Ok(Err(e)) => {
                let _ = child.start_kill();
                Err(e)
            }
            Err(_) => {
                let _ = child.start_kill();
                Err(Error::Timeout(START_TIMEOUT_SECS * 1000))
            }
        }
    }

    pub fn shutdown_all(&self) -> usize {
        let mut map = lock_procs(&self.procs);
        let n = map.len();
        for (_, mut e) in map.drain() {
            let _ = e.child.start_kill();
        }
        n
    }
}

fn pick_free_port() -> Result<u16> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    let port = l.local_addr()?.port();
    drop(l);
    Ok(port)
}

// ───────────────────────── HTTP 运行时 ─────────────────────────

pub struct CatpawRuntime {
    spec: SourceSpec,
    plugin_id: String,
    api_path: String,
    base: String,
    port: u16,
    http: reqwest::Client,
}

fn parse_api(api: &str) -> Result<(String, String)> {
    let rest = api
        .trim()
        .strip_prefix("catpaw://")
        .ok_or_else(|| Error::BadParams(format!("不是猫爪站点地址：{api}")))?;
    let (id, path) = rest
        .split_once('/')
        .ok_or_else(|| Error::BadParams(format!("猫爪站点地址缺少路径：{api}")))?;
    if id.is_empty() || path.is_empty() {
        return Err(Error::BadParams(format!("猫爪站点地址不完整：{api}")));
    }
    Ok((id.to_string(), format!("/{}", path.trim_start_matches('/'))))
}

impl CatpawRuntime {
    pub async fn new(spec: SourceSpec, node_exe: &Path, work_dir: &Path) -> Result<Self> {
        let (plugin_id, api_path) = parse_api(&spec.api)?;
        let port = manager().ensure(&plugin_id, node_exe, work_dir).await?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(REQ_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(5))
            .no_proxy()
            .build()
            .map_err(|e| Error::Net(format!("创建猫爪 HTTP 客户端失败：{e}")))?;
        Ok(CatpawRuntime {
            spec,
            plugin_id,
            api_path: api_path.trim_end_matches('/').to_string(),
            base: format!("http://127.0.0.1:{port}"),
            port,
            http,
        })
    }

    async fn post(&self, endpoint: &str, body: Value) -> Result<Value> {
        let url = format!("{}{}/{}", self.base, self.api_path, endpoint);
        let resp = self
            .http
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| Error::Net(format!("猫爪插件服务连接失败：{e}")))?;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|e| Error::Net(e.to_string()))?;
        let text = String::from_utf8_lossy(&bytes).to_string();
        if !status.is_success() {
            let preview: String = text.chars().take(180).collect();
            return Err(Error::Remote(format!("猫爪源 HTTP {status}：{preview}")));
        }
        let mut v: Value = serde_json::from_str(text.trim()).map_err(|e| {
            Error::Protocol(format!(
                "猫爪源返回非 JSON：{e}；开头：{}",
                text.chars().take(120).collect::<String>()
            ))
        })?;
        if let Some(err) = v.get("error").and_then(|x| x.as_str()) {
            if !err.trim().is_empty() {
                return Err(Error::Remote(err.trim().to_string()));
            }
        }
        // 插件部分站点会把本地图片/流代理写成局域网 IP（如 192.168.x.x:<port>），
        // 而服务只监听 127.0.0.1。统一把「同一端口」的本机代理 URL 改回回环地址，
        // 否则封面图全部加载不出来（界面只剩字母占位卡）。
        normalize_local_proxy_urls(&mut v, self.port);
        Ok(v)
    }
}

/// 递归重写 JSON 字符串里指向本插件端口的本机代理地址 → `127.0.0.1`。
fn normalize_local_proxy_urls(v: &mut Value, port: u16) {
    match v {
        Value::String(s) => {
            let rewritten = rewrite_local_proxy_url(s, port);
            if rewritten != *s {
                *s = rewritten;
            }
        }
        Value::Array(arr) => {
            for item in arr {
                normalize_local_proxy_urls(item, port);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                normalize_local_proxy_urls(item, port);
            }
        }
        _ => {}
    }
}

fn rewrite_local_proxy_url(s: &str, port: u16) -> String {
    if !s.contains("http://") {
        return s.to_string();
    }
    let port_suffix = format!(":{port}");
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find("http://") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 7..];
        let end = after
            .find(|c: char| {
                matches!(c, '/' | '?' | '#' | '"' | '\'' | ')' | ',' | '\\') || c.is_whitespace()
            })
            .unwrap_or(after.len());
        let authority = &after[..end];
        if authority.ends_with(&port_suffix) {
            let host = &authority[..authority.len() - port_suffix.len()];
            let is_loopback = host.eq_ignore_ascii_case("127.0.0.1")
                || host.eq_ignore_ascii_case("localhost")
                || host.eq_ignore_ascii_case("[::1]");
            if is_loopback {
                out.push_str("http://");
                out.push_str(authority);
            } else {
                // 只重写主机名，保留可能存在的 userinfo（虽然插件不会生成）。
                if let Some((_, portpart)) = authority.rsplit_once(':') {
                    out.push_str("http://127.0.0.1:");
                    out.push_str(portpart);
                } else {
                    out.push_str("http://");
                    out.push_str(authority);
                }
            }
        } else {
            out.push_str("http://");
            out.push_str(authority);
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn sfield(o: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        match o.get(*k) {
            Some(Value::String(s)) if !s.trim().is_empty() => return Some(s.trim().to_string()),
            Some(Value::Number(n)) => return Some(n.to_string()),
            _ => {}
        }
    }
    None
}

fn map_items(v: &Value) -> Vec<Item> {
    let arr = v
        .get("list")
        .and_then(|x| x.as_array())
        .or_else(|| v.as_array())
        .cloned()
        .unwrap_or_default();
    arr.iter()
        .filter_map(|o| {
            let id = sfield(o, &["vod_id", "id"])?;
            let name = sfield(o, &["vod_name", "name"])?;
            if name.trim().is_empty() {
                return None;
            }
            let remarks = sfield(o, &["vod_remarks", "remarks"]);
            if crate::adfilter::should_drop_item(&name, remarks.as_deref()) {
                return None;
            }
            Some(Item {
                id,
                name,
                pic: sfield(o, &["vod_pic", "pic"]),
                year: sfield(o, &["vod_year", "year"]),
                remarks,
                tag: sfield(o, &["vod_tag", "tag"]),
            })
        })
        .collect()
}

/// 解析 `vod_play_url` / `vod_play_from`。
///
/// 和采集站不同：猫爪源给的是**不透明剧集标识**（例如 `gza:...`），
/// 不一定是 http 直链，播放时再原样 POST 给插件的 `/play`。所以这里绝不能
/// 按「必须以 http 开头」过滤，否则所有剧集都会被丢掉。
fn parse_episodes(url_field: &str, from_field: &str) -> Vec<Episode> {
    if url_field.trim().is_empty() {
        return Vec::new();
    }
    let froms: Vec<&str> = from_field.split("$$$").map(|s| s.trim()).collect();
    let lines: Vec<&str> = url_field.split("$$$").collect();
    let mut out: Vec<Episode> = Vec::new();
    for (li, line) in lines.iter().enumerate() {
        let source = froms
            .get(li)
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_default();
        let sep = if line.contains('#') {
            '#'
        } else if line.contains('\n') {
            '\n'
        } else if line.contains('&') && !line.contains("$http") {
            '&'
        } else {
            '#'
        };
        for seg in line.split(sep) {
            let seg = seg.trim();
            if seg.is_empty() {
                continue;
            }
            let (name, url) = match seg.split_once('$') {
                Some((n, u)) => (n.trim().to_string(), u.trim().to_string()),
                None => (seg.to_string(), seg.to_string()),
            };
            if url.is_empty() {
                continue;
            }
            let name = if name.is_empty() || name == url {
                format!("第{}集", out.len() + 1)
            } else {
                name
            };
            out.push(Episode {
                name,
                url,
                source: source.clone(),
            });
        }
    }
    out
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .trim()
        .to_string()
}

#[async_trait::async_trait]
impl SourceRuntime for CatpawRuntime {
    fn spec(&self) -> &SourceSpec {
        &self.spec
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            search: self.spec.searchable,
            detail: true,
            play: true,
        }
    }

    fn is_alive(&self) -> bool {
        manager().is_alive(&self.plugin_id)
    }

    async fn search(&self, key: &str, page: u32, _quick: bool) -> Result<Vec<Item>> {
        let v = self
            .post("search", json!({ "wd": key, "page": page.max(1) }))
            .await?;
        Ok(map_items(&v))
    }

    async fn detail(&self, id: &str) -> Result<Detail> {
        let v = self.post("detail", json!({ "id": id })).await?;
        let list = v.get("list").and_then(|x| x.as_array());
        let o = list
            .and_then(|a| a.first())
            .or_else(|| {
                if v.get("vod_id").is_some() || v.get("vod_name").is_some() {
                    Some(&v)
                } else {
                    None
                }
            })
            .ok_or_else(|| {
                Error::NotFound(
                    sfield(&v, &["msg"]).unwrap_or_else(|| format!("猫爪源详情为空：{id}")),
                )
            })?;
        let episodes = parse_episodes(
            &sfield(o, &["vod_play_url"]).unwrap_or_default(),
            &sfield(o, &["vod_play_from"]).unwrap_or_default(),
        );
        Ok(Detail {
            id: sfield(o, &["vod_id"]).unwrap_or_else(|| id.to_string()),
            name: sfield(o, &["vod_name"]).unwrap_or_default(),
            pic: sfield(o, &["vod_pic"]),
            year: sfield(o, &["vod_year"]),
            area: sfield(o, &["vod_area"]),
            cate: sfield(o, &["vod_class", "type_name"]),
            remarks: sfield(o, &["vod_remarks"]),
            content: sfield(o, &["vod_content", "vod_blurb"]).map(|s| strip_tags(&s)),
            director: sfield(o, &["vod_director"]),
            actors: sfield(o, &["vod_actor"]),
            episodes,
        })
    }

    async fn play(&self, flag: &str, id: Option<&str>) -> Result<Vec<PlayUrl>> {
        let target = id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(flag.trim());
        if target.is_empty() {
            return Err(Error::BadParams("缺少剧集标识".into()));
        }
        let v = self.post("play", json!({ "id": target })).await?;
        let url = sfield(&v, &["url"]).unwrap_or_default();
        if url.is_empty() {
            return Err(Error::Remote(
                sfield(&v, &["msg", "message"]).unwrap_or_else(|| "猫爪源未返回播放地址".into()),
            ));
        }
        let mut headers = HashMap::new();
        if let Some(h) = v.get("header").and_then(|x| x.as_object()) {
            for (k, val) in h {
                match val {
                    Value::String(s) => {
                        headers.insert(k.clone(), s.clone());
                    }
                    Value::Number(n) => {
                        headers.insert(k.clone(), n.to_string());
                    }
                    _ => {}
                }
            }
        }
        let parse = v
            .get("parse")
            .and_then(|x| x.as_i64())
            .or_else(|| v.get("parse").and_then(|x| x.as_str()).and_then(|s| s.parse().ok()))
            .unwrap_or(0) as i32;
        let content_type = sfield(&v, &["format"]);
        Ok(vec![PlayUrl {
            name: String::new(),
            url,
            headers,
            parse,
            content_type,
            player_type: None,
            preview: false,
            real_secs: None,
        }])
    }

    async fn home(&self) -> Result<Value> {
        self.post("home", json!({})).await
    }

    async fn category(
        &self,
        tid: &str,
        page: u32,
        _filter: bool,
        _extend: &HashMap<String, String>,
    ) -> Result<Value> {
        self.post(
            "category",
            json!({ "id": tid, "page": page.max(1), "filters": {} }),
        )
        .await
    }

    async fn ping(&self) -> Result<u64> {
        let t = Instant::now();
        self.post("home", json!({})).await?;
        Ok(t.elapsed().as_millis() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_标准向量() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"The quick brown fox jumps over the lazy dog"),
            "9e107d9d372bb6826bd81d3542a419d6"
        );
    }

    #[test]
    fn js_md5_地址识别与还原() {
        assert!(is_js_md5_url(
            "https://gh-proxy.org/https://raw.githubusercontent.com/xiaosag/hmtv/main/index.js.md5"
        ));
        assert!(is_js_md5_url("https://9280.kstore.vip/cat/index.js.md5?x=1"));
        assert!(!is_js_md5_url("https://a/config.json"));
        assert_eq!(
            js_url_from_md5("https://9280.kstore.vip/cat/index.js.md5").unwrap(),
            "https://9280.kstore.vip/cat/index.js"
        );
    }

    #[test]
    fn 解析猫爪配置站点() {
        let v: Value = serde_json::from_str(
            r#"{"video":{"sites":[
              {"key":"nodejs_a","name":"站点甲","type":3,"api":"/spider/a/3","searchable":1,"quickSearch":0},
              {"key":"nodejs_b","name":"站点乙","type":3,"api":"/spider/b/3","searchable":0,"enable":false}
            ]}}"#,
        )
        .unwrap();
        let p = parse_config(&v, "0123456789abcdef0123456789abcdef", "sub_x");
        assert_eq!(p.sites.len(), 1);
        assert_eq!(p.sites[0].kind, RuntimeKind::Catpaw);
        assert_eq!(
            p.sites[0].api,
            "catpaw://0123456789abcdef0123456789abcdef/spider/a/3"
        );
        assert!(p.sites[0].searchable);
        assert!(!p.sites[0].quick_search);
    }

    #[test]
    fn 猫爪剧集标识不要求http() {
        let eps = parse_episodes("01$gza:abc$gza:def#02$gza:xyz", "线路A");
        assert_eq!(eps.len(), 2);
        assert_eq!(eps[0].name, "01");
        assert_eq!(eps[0].url, "gza:abc$gza:def");
        assert_eq!(eps[1].url, "gza:xyz");
        assert_eq!(eps[0].source, "线路A");
    }

    #[test]
    fn 本机代理地址改回回环() {
        let mut v = json!({
            "vod_pic": "http://192.168.110.108:26462/img?u=https%3A%2F%2Fimg.example%2Fa.jpg",
            "keep": "http://192.168.110.108:12345/other",
            "nested": ["http://10.0.0.2:26462/proxy", "http://127.0.0.1:26462/img"]
        });
        normalize_local_proxy_urls(&mut v, 26462);
        assert_eq!(
            v["vod_pic"],
            "http://127.0.0.1:26462/img?u=https%3A%2F%2Fimg.example%2Fa.jpg"
        );
        assert_eq!(v["keep"], "http://192.168.110.108:12345/other");
        assert_eq!(v["nested"][0], "http://127.0.0.1:26462/proxy");
        assert_eq!(v["nested"][1], "http://127.0.0.1:26462/img");
    }
}
