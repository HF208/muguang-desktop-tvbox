//! 日志：把 Rust 侧与 sidecar 的日志同时写 stderr 和前端事件流。
//! 前端设置页用它显示"运行日志"，便于用户自助排查源问题。

use std::sync::Arc;

use tauri::{AppHandle, Emitter};

use crate::model::{LogLevel, LogLine};

/// 全局日志器。持有 AppHandle 以便向前端 emit。
#[derive(Clone)]
pub struct Logger {
    app: Arc<parking_lot::RwLock<Option<AppHandle>>>,
    /// 环形缓冲，保留最近 500 条，前端打开设置页时可回填。
    recent: Arc<parking_lot::RwLock<Vec<LogLine>>>,
    /// 日志文件路径（`<data>/logs/app.log`）。设置后每条日志同时落盘。
    ///
    /// ## 为什么需要落盘
    ///
    /// 只在内存 + 前端事件里转的日志，一旦出现「搜索返回 0 个源」
    /// 这类后端侧异常，前端只能看到结果、拿不到原因，
    /// 用户也没法把现场发出来。落盘后可以直接翻文件定位。
    file: Arc<parking_lot::RwLock<Option<std::path::PathBuf>>>,
}

/// 全局 Logger 句柄，供**拿不到 AppState 的深层模块**使用。
///
/// ## 为什么需要它
///
/// `runtime/sidecar.rs` 里读子进程 stderr 的地方只有 `eprintln!`，
/// 而发布版是 GUI 程序（`CREATE_NO_WINDOW`），stderr 被系统丢弃。
/// 结果是 **JVM / python / node 子进程的所有报错都看不到** ——
/// 排查「源进程已退出」时日志里连一行 java 错误都没有，只能靠猜。
///
/// 这里放一个全局弱引用，`sidecar::log_line` 会先尝试用它落盘，
/// 拿不到就直接 eprintln（开发场景仍然可见）。
static GLOBAL: parking_lot::RwLock<Option<std::sync::Weak<Logger>>> =
    parking_lot::RwLock::new(None);

/// 注册全局 Logger（在应用启动时调用一次）。
pub fn set_global(logger: &Arc<Logger>) {
    *GLOBAL.write() = Some(Arc::downgrade(logger));
}

/// 取全局 Logger（未注册时返回 None）。
pub fn global() -> Option<Arc<Logger>> {
    GLOBAL.read().as_ref().and_then(|w| w.upgrade())
}

impl Logger {
    pub fn new() -> Arc<Self> {
        Arc::new(Logger {
            app: Arc::new(parking_lot::RwLock::new(None)),
            recent: Arc::new(parking_lot::RwLock::new(Vec::new())),
            file: Arc::new(parking_lot::RwLock::new(None)),
        })
    }

    /// 指定日志文件（父目录会自动创建）。写入失败不影响主流程。
    pub fn set_file(&self, path: std::path::PathBuf) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        *self.file.write() = Some(path);
    }

    pub fn attach(&self, app: AppHandle) {
        *self.app.write() = Some(app);
    }

    pub fn log(&self, level: LogLevel, scope: &str, message: &str) {
        let line = LogLine {
            level: level.as_str().to_string(),
            scope: scope.to_string(),
            message: message.to_string(),
        };

        // stderr（开发时可见）
        eprintln!("[{}][{}] {}", line.level, line.scope, line.message);

        {
            let mut r = self.recent.write();
            r.push(line.clone());
            if r.len() > 500 {
                let overflow = r.len() - 500;
                r.drain(0..overflow);
            }
        }

        if let Some(app) = self.app.read().as_ref() {
            let _ = app.emit("runtime://log", &line);
        }

        // 落盘：追加一行（不 flush 到 fsync，交给操作系统缓冲，
        // 避免每次日志都同步磁盘影响播放流畅度）
        //
        // ## 必须串行写
        //
        // 聚合搜索是几十个源并发执行的，日志也从多个线程同时写。
        // 不加锁时 `writeln!` 的两段（内容 + 换行）会互相穿插，
        // 实测出现过 `searchinfo] ][聚合搜索...` 这种错行，
        // 排查时反而更难读。用一把全局锁保证整行原子写入。
        if let Some(path) = self.file.read().as_ref() {
            use std::io::Write;
            static FILE_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
            let _guard = FILE_LOCK.lock();
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let _ = writeln!(f, "{ts} [{}][{}] {}", line.level, line.scope, line.message);
            }
        }
    }

    pub fn info(&self, scope: &str, msg: &str) {
        self.log(LogLevel::Info, scope, msg);
    }
    pub fn warn(&self, scope: &str, msg: &str) {
        self.log(LogLevel::Warn, scope, msg);
    }
    pub fn error(&self, scope: &str, msg: &str) {
        self.log(LogLevel::Error, scope, msg);
    }

    pub fn recent(&self) -> Vec<LogLine> {
        self.recent.read().clone()
    }
}
