//! 源执行器的统一抽象。js / py / drpy / jar 四种运行时都实现本 trait，
//! 上层（命令层、搜索聚合）完全不感知具体语言。
//!
//! 模块职责：
//! - `sidecar`：NDJSON JSON-RPC 客户端（进程生命周期、超时、stdout 分派）
//! - `process`：进程外运行时（py / drpy / jar）的 `SourceRuntime` 实现
//! - `js`：JS 源运行时（复用 Node sidecar）
//! - `pool`：实例池，负责熔断、退避重启、并发限流

pub mod jarpipe;
pub mod runner;
pub mod js;
pub mod cms;
pub mod catpaw;
pub mod pool;
pub mod process;
pub mod sidecar;

use crate::error::Result;
use crate::model::{Detail, PlayUrl, SourceSpec};

/// 能力位：由 `__init` 握手返回，决定 UI 上哪些按钮可见。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub search: bool,
    pub detail: bool,
    pub play: bool,
}

impl Default for Capabilities {
    fn default() -> Self {
        Capabilities { search: true, detail: true, play: true }
    }
}

impl Capabilities {
    /// 是否没有任何业务能力（py/js 源脚本下载/加载失败时的空壳特征）。
    pub fn is_empty(&self) -> bool {
        !self.search && !self.detail && !self.play
    }
}

/// 一个已就绪的源执行器实例。
///
/// 生命周期：`RuntimePool::acquire` → 多次 `search/detail/play` → 进程池回收。
/// 实现方必须保证：单个请求失败不会让实例永久不可用
/// （除进程已死，此时 `is_alive` 返回 false，由池负责重建）。
#[async_trait::async_trait]
pub trait SourceRuntime: Send + Sync {
    fn spec(&self) -> &SourceSpec;

    fn capabilities(&self) -> Capabilities;

    /// 进程是否存活。进程内运行时恒为 true，除非内部被判死。
    fn is_alive(&self) -> bool;

    async fn search(&self, key: &str, page: u32, quick: bool) -> Result<Vec<crate::model::Item>>;

    async fn detail(&self, id: &str) -> Result<Detail>;

    async fn play(&self, flag: &str, id: Option<&str>) -> Result<Vec<PlayUrl>>;

    /// 分类列表（发现页用）。
    ///
    /// 默认实现返回「不支持」，只有真正实现了分类能力的运行时才覆盖它——
    /// 这样新增能力不会逼着每个 Runtime 都改一遍。
    ///
    /// 返回的是源原始的 `categoryContent` JSON（`{list:[...]}`），
    /// 由调用方（`discover` 模块）按自己的需要解析，避免在 trait 里
    /// 过度建模某个具体源的字段。
    async fn category(
        &self,
        _tid: &str,
        _page: u32,
        _filter: bool,
        _extend: &std::collections::HashMap<String, String>,
    ) -> Result<serde_json::Value> {
        Err(crate::error::Error::Unsupported("category".to_owned()))
    }

    /// 首页内容（`homeContent`）。点播页首次进入用它拿列表。
    ///
    /// 默认不支持：只有 JAR 源（SpiderRunner）实现了这个协议。
    async fn home(&self) -> Result<serde_json::Value> {
        Err(crate::error::Error::Unsupported("home".to_owned()))
    }

    /// 探活。失败通常意味着源已死，上层可据此把 health 标为 Dead 并重建实例。
    async fn ping(&self) -> Result<u64>;

    /// 该实例所属共享 JAR 宿主的 key（= 本地 jar 路径）；非 JAR 运行时返回 None。
    /// 切换订阅时用于判断哪些共享 JVM 属于旧订阅、需要整只杀掉。
    fn jar_host_key(&self) -> Option<&str> {
        None
    }

    /// 主动关闭底层进程（LRU 淘汰时用）。
    ///
    /// 默认空实现：`Builtin` 这类进程内运行时本来就没有进程要关。
    /// 真正持有 sidecar 的 `ProcessRuntime` 会覆盖它。
    async fn shutdown(&self) {}
}
