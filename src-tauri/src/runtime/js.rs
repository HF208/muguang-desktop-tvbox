//! JS 源运行时。
//!
//! 设计决策（重要）：**JS 源不引入 rquickjs，而是复用 Node sidecar**。
//! 理由：
//! 1. TVBox 生态的 JS 源普遍依赖 cheerio / crypto-js / axios 等 npm 能力，
//!    QuickJS 沙箱里跑不动，强行跑会导致"源能加载但全部返回空"的隐蔽故障。
//! 2. rquickjs 需要 bundling QuickJS 的 C 源码，在 Windows 上要额外装 clang，
//!    会让 `cargo build` 在干净机器上直接失败——与"一条命令出 exe"的目标冲突。
//! 3. Node 已经是 drpy 的必需依赖，复用同一个可执行文件不增加任何分发体积。
//!
//! 隔离性由进程边界提供（比同进程沙箱更强），代价是每源一个进程约 40MB 内存，
//! 因此上层 `pool` 需要限制并发实例数。

use serde_json::json;

use crate::error::Result;
use crate::model::{Detail, Item, PlayUrl, SourceSpec};
use crate::runtime::process::ProcessRuntime;
use crate::runtime::{Capabilities, SourceRuntime};

pub struct JsRuntime {
    inner: ProcessRuntime,
}

impl JsRuntime {
    /// `spec.api` 支持：本地 .js 路径、http(s) URL、内联脚本。
    pub async fn start(
        mut spec: SourceSpec,
        paths: &crate::runtime::process::SidecarPaths,
        proxy: &str,
        timeout_ms: u64,
    ) -> Result<Self> {
        // 标记为 js 模式，宿主据此走 CatVodSpider 兼容层而不是 drpy 加载器。
        spec.ext = format!("{}#mode=js", spec.ext);
        let inner = ProcessRuntime::start_in_mode(spec, paths, proxy, timeout_ms, "js").await?;
        Ok(JsRuntime { inner })
    }
}

#[async_trait::async_trait]
impl SourceRuntime for JsRuntime {
    fn spec(&self) -> &SourceSpec {
        self.inner.spec()
    }

    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn is_alive(&self) -> bool {
        self.inner.is_alive()
    }

    async fn search(&self, key: &str, page: u32, quick: bool) -> Result<Vec<Item>> {
        self.inner.search(key, page, quick).await
    }

    async fn detail(&self, id: &str) -> Result<Detail> {
        self.inner.detail(id).await
    }

    async fn play(&self, flag: &str, id: Option<&str>) -> Result<Vec<PlayUrl>> {
        self.inner.play(flag, id).await
    }

    async fn ping(&self) -> Result<u64> {
        self.inner.ping().await
    }

    /// 转发首页内容。
    ///
    /// JS/drpy 宿主同样实现了 `homeContent` 协议，这里必须显式转发，
    /// 否则会落到 trait 的默认实现，报「js 不支持外部进程」——
    /// 那个错误信息是默认实现拼的，看着像"没有实现 JS 运行时"，
    /// 实际只是少写了两个转发方法。
    async fn home(&self) -> Result<serde_json::Value> {
        self.inner.home().await
    }

    /// 转发分类列表。理由同 `home`。
    async fn category(
        &self,
        tid: &str,
        page: u32,
        filter: bool,
        extend: &std::collections::HashMap<String, String>,
    ) -> Result<serde_json::Value> {
        self.inner.category(tid, page, filter, extend).await
    }
}


