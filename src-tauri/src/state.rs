//! 应用状态：所有长生命周期组件集中在此，通过 `tauri::State` 注入命令。

use std::path::PathBuf;
use std::sync::Arc;

use crate::config::ConfigStore;
use crate::history::HistoryStore;
use crate::live::{EpgStore, RelayManager};
use crate::log::Logger;
use crate::player::MpvPlayer;
use crate::player::StreamProxy;
use crate::runtime::pool::SharedPool;

/// 前端首帧是否已经就绪（`ui_ready` 命令置 true）。
///
/// 启动期窗口兜底（reapply_geometry）只在这之前生效：
/// 之后用户点最小化就是用户意图，不能再被兜底逻辑 show 回来。
pub static UI_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct AppState {
    pub logger: Arc<Logger>,
    pub pool: SharedPool,
    pub config: Arc<ConfigStore>,
    pub relay: Arc<RelayManager>,
    /// 本地流代理：给 `<video>` 补 Referer/UA（内置内核唯一能带头的途径）
    pub stream_proxy: Arc<StreamProxy>,
    pub epg: Arc<EpgStore>,
    pub history: Arc<HistoryStore>,
    /// 天气缓存（30 分钟 TTL）
    pub weather: Arc<crate::weather::WeatherCache>,
    pub player: Arc<MpvPlayer>,
    pub http: Arc<reqwest::Client>,
    /// 主窗口句柄（嵌入 mpv 用）
    pub hwnd: parking_lot::RwLock<Option<isize>>,
    /// 可执行文件所在目录。sidecars / runtime 都相对它解析。
    pub exe_root: PathBuf,
    pub started_at_ms: i64,
}

impl AppState {
    pub fn new(
        logger: Arc<Logger>,
        pool: SharedPool,
        config: Arc<ConfigStore>,
        history: Arc<HistoryStore>,
        player: Arc<MpvPlayer>,
        http: Arc<reqwest::Client>,
        exe_root: PathBuf,
    ) -> Arc<Self> {
        Arc::new(AppState {
            logger,
            pool,
            config,
            relay: RelayManager::new(),
            stream_proxy: StreamProxy::new(http.clone()),
            epg: EpgStore::new(),
            history,
            // 天气：系统定位优先 → IP 兜底 → 默认坐标。
            // 用户手动指定的城市存在 prefs.json（`weatherCity`），
            // 由 commands 层读出来后传进来，这里不持有。
            weather: crate::weather::WeatherCache::new(),
            player,
            http,
            hwnd: parking_lot::RwLock::new(None),
            exe_root,
            started_at_ms: crate::runtime::sidecar::now_ms(),
        })
    }

    /// 程序所在目录（sidecars / runtime 的解析基准）。
    pub fn exe_root(&self) -> Option<PathBuf> {
        Some(self.exe_root.clone())
    }
}
