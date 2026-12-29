//! 订阅存储：A/B 双版本 + 自动回滚 + 内容哈希。
//!
//! 为什么必须 A/B：一次坏配置能让整个 App 白屏，这是同类产品最高频的线上事故。
//! 提交条件：解析成功 **且** 至少 1 个可用源；否则静默回滚到上一版。
//!
//! 存储布局（位于 `%LocalAppData%\MediaHub\config\`）：
//! ```text
//! subs.json              订阅清单
//! snapshots/<subId>/a.json   当前版本
//! snapshots/<subId>/b.json   上一版本（回滚源）
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::error::{Error, Result};
use crate::model::{
    LiveGroup, LiveSource, LiveSourceReport, RefreshReport, SourceSpec, SubFormat, Subscription,
};

/// 读 JSON 文件并剥掉 UTF-8 BOM。
///
/// ## 为什么需要这个函数
///
/// Windows 上的编辑器/脚本很容易写出带 BOM 的文件（PowerShell 的
/// `Set-Content -Encoding UTF8` 就是典型）。`serde_json` 不认 BOM，
/// 会报 `expected value at line 1 column 1`。
///
/// 配置文件里最要紧的是 `subs.json`：一旦解析失败被静默吞掉，
/// 用户就会看到「订阅全没了」，而磁盘上明明还在。所以所有读 JSON
/// 的地方统一走这里，剥掉 BOM 再解析。
fn read_json_no_bom<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim_start_matches('\u{feff}');
    serde_json::from_str(text).ok()
}

/// 单个订阅的快照。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Snapshot {
    pub revision: u32,
    pub fetched_at_ms: i64,
    pub format: String,
    /// 原始内容（用于回滚后重新解析，避免二次下载）
    pub raw: String,
    pub sites: Vec<SourceSpec>,
    pub live_groups: Vec<LiveGroup>,
    /// 该订阅声明的解析接口（`parses`）。
    ///
    /// 存进快照是必须的：解析接口是**订阅级**配置，播放时要用它
    /// 把播放页地址转成真实流地址。不持久化的话，重启应用后
    /// `parse != 0` 的地址就又变成「播不了」。
    #[serde(default)]
    pub parses: Vec<crate::config::ParseSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SubsIndex {
    #[serde(default)]
    pub items: Vec<Subscription>,
    /// 当前在用的订阅 id（点播页只展示这一个订阅的内容）。
    ///
    /// 空字符串表示还没选过——此时回退到「第一个启用的订阅」，
    /// 保证首次使用也有内容可看。
    #[serde(default)]
    pub active: String,
}

/// 本地脚本源（用户从磁盘导入的 TVBox `.py` / `.js` 爬虫脚本）。
///
/// 不属于任何订阅：和「独立直播源」一样单独存一个文件
/// （`local_sources.json`），切换/删除订阅都不影响它们。
///
/// 每个脚本变成一个独立的点播站点（`SourceSpec.kind` 为 `py` / `js`，
/// `api` 直接是磁盘绝对路径 —— Python/Node 宿主都支持本地路径加载）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSource {
    /// 站点 key（合并视图里唯一，形如 `local_xxx`）
    pub key: String,
    /// 显示名（默认取文件名去扩展名）
    pub name: String,
    /// `py` 或 `js`
    pub kind: String,
    /// 脚本文件的绝对路径
    pub path: String,
    #[serde(default = "yes_local")]
    pub enabled: bool,
}

fn yes_local() -> bool {
    true
}

/// 本地源在合并站点列表里的 `origin` 标记：点播页站点列表/搜索作用域
/// 靠它识别「当前订阅之外、但始终可用的本地源」。
pub const LOCAL_SOURCE_ORIGIN: &str = "__local__";

pub struct ConfigStore {
    root: PathBuf,
    index: RwLock<SubsIndex>,
    /// 日志通道（可选）。
    ///
    /// `reload_merged` 需要把「合并后直播分组的规模与归属」写进 app.log ——
    /// 「切订阅后直播页没变」这类问题，没有这行日志就只能靠猜。
    /// 用 Option 是为了不打断测试里的构造（测试不关心日志）。
    logger: RwLock<Option<std::sync::Arc<crate::log::Logger>>>,
    /// 用户单独添加的直播源（`.m3u` / `.txt`）。
    ///
    /// 与影视订阅完全分离：它们不产生站点，只产生 `live_groups`。
    /// 单独存一个文件（`lives.json`），这样即使影视订阅全部删掉，
    /// 直播源也不会跟着消失。
    lives: RwLock<Vec<LiveSource>>,
    /// 用户从磁盘导入的本地 py / js 脚本源（`local_sources.json`）。
    local_sources: RwLock<Vec<LocalSource>>,
    /// 解析后的最新配置（内存缓存，UI 直接读）
    merged: RwLock<Merged>,
    /// 用户偏好（持久化到 `prefs.json`）。
    ///
    /// ## 为什么单独一个文件
    ///
    /// 这里的都是「用户自己的账号/口味」，跟订阅配置无关：
    /// 哔哩会员 Cookie、未来的其它站点凭据等。
    /// 订阅刷新（`reload_merged`）不该把它们冲掉，
    /// 订阅全部删除也该保留 —— 所以独立存，不塞进 `subs.json`。
    prefs: RwLock<Prefs>,
}

/// 用户偏好。字段全部带 `default`，缺失时按空处理，不做版本迁移。
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Prefs {
    // ## 网盘账号（UC / UC TV / 夸克 / 百度）
    //
    // 用户点「一键登录」后，程序开内嵌窗口让用户正常登录，再从 WebView
    // 的 Cookie 存储里取出登录态（含 HttpOnly 的 BDUSS），存到这里。
    //
    // 为什么放 prefs 而不是 subs：网盘账号是**用户自己的凭据**，
    // 与订阅无关 —— 订阅刷新/删除都不该把它冲掉。
    //
    // 键是网盘 id（baidu / quark / uc / uctv），值是 `crate::pandrive::PanAccount`。
    #[serde(default)]
    pub pan_accounts: crate::pandrive::PanAccounts,

    /// 用户手动指定的天气城市。
    ///
    /// ## 为什么需要手动指定
    ///
    /// 开代理 / VPN / TUN 之后**系统定位和 IP 定位会同时失真**：
    /// 实测用户在芜湖（`31.35, 118.43`），开了代理后两者**双双**
    /// 返回德国 Falkenstein（`50.48, 12.36`，Hetzner 机房）。
    /// 错误结果还会被 30 分钟缓存吃住，标题栏一直显示德国天气。
    ///
    /// `None` = 自动定位（默认行为，保持不变）。
    #[serde(default)]
    pub weather_city: Option<crate::weather::WeatherCity>,
}

#[derive(Debug, Default, Clone)]
pub struct Merged {
    pub sites: Vec<SourceSpec>,
    pub live_groups: Vec<LiveGroup>,
    /// 合并后的解析接口（来自各订阅快照的 parses，已去重）。
    ///
    /// 播放页需要它把「播放页地址」转成真实流地址。
    #[allow(dead_code)]
    pub parses: Vec<crate::config::ParseSpec>,
}

impl ConfigStore {
    pub async fn open(root: impl AsRef<Path>) -> Result<Arc<Self>> {
        let root = root.as_ref().to_path_buf();
        std::fs::create_dir_all(&root)?;
        std::fs::create_dir_all(root.join("snapshots"))?;

        let mut index = match std::fs::read_to_string(root.join("subs.json")) {
            Ok(s) => {
                // ## 必须剥掉 UTF-8 BOM
                //
                // Windows 上很多编辑器/脚本（PowerShell 的 `Set-Content -Encoding UTF8`
                // 就是一例）写文件时会带 BOM（EF BB BF）。`serde_json` 不认 BOM，
                // 直接报 `expected value at line 1 column 1`。
                //
                // 而这个错误一旦被 `unwrap_or_default()` 吞掉，表现就是
                // **用户所有订阅凭空消失**——配置明明还在磁盘上，
                // 界面却显示 0 个，日志里也没有任何线索。
                //
                // 所以这里主动剥 BOM，让手工改过的配置也能正常读。
                let s = s.trim_start_matches('\u{feff}');
                match serde_json::from_str::<SubsIndex>(s) {
                    Ok(v) => v,
                    Err(e) => {
                        // 解析失败绝不能静默：把原因写出来并留一份原文件，
                        // 方便事后排查或手工恢复。
                        eprintln!("[config] subs.json 解析失败：{e}");
                        let _ = std::fs::copy(root.join("subs.json"), root.join("subs.json.broken"));
                        SubsIndex::default()
                    }
                }
            }
            Err(e) => {
                eprintln!("[config] 读取 subs.json 失败：{e}");
                SubsIndex::default()
            }
        };

        // ## 老配置回填直播格式（live_format）
        //
        // 订阅的 `fmt` 只能区分 json / txt / html —— M3U 与 TXT 直播源都会被
        // sniff_format 归到 txt。真正的直播格式（m3u / txt / html）记在每个
        // 快照的 live_groups[].format 里；老 subs.json 没有 live_format 字段，
        // 启动时从当前快照回填一次，订阅页就能立即区分「M3U 配置 / TXT 配置」。
        for s in index.items.iter_mut() {
            if !s.live_format.is_empty() {
                continue;
            }
            let p = root.join("snapshots").join(&s.id).join("a.json");
            if let Some(snap) = read_json_no_bom::<Snapshot>(&p) {
                if let Some(fmt) = snap
                    .live_groups
                    .iter()
                    .map(|g| g.format.trim())
                    .find(|f| !f.is_empty())
                {
                    s.live_format = fmt.to_string();
                }
            }
        }

        let lives = match std::fs::read_to_string(root.join("lives.json")) {
            // 同 subs.json：剥 BOM 再解析，失败要留痕（不再静默吞掉）
            Ok(s) => {
                let s = s.trim_start_matches('\u{feff}');
                match serde_json::from_str::<Vec<LiveSource>>(s) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("[config] lives.json 解析失败：{e}");
                        Vec::new()
                    }
                }
            }
            Err(_) => Vec::new(),
        };

        // 本地 py/js 脚本源（用户导入的磁盘脚本）。缺失/损坏都按空处理。
        let local_sources: Vec<LocalSource> = read_json_no_bom(&root.join("local_sources.json"))
            .unwrap_or_default();

        // 用户偏好（哔哩 Cookie 等）。读不出来就用默认值 —— 偏好丢失
        // 不该挡住启动，用户重新填一次即可。
        let prefs = match std::fs::read_to_string(root.join("prefs.json")) {
            Ok(s) => {
                let s = s.trim_start_matches('\u{feff}');
                match serde_json::from_str::<Prefs>(s) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("[config] prefs.json 解析失败：{e}");
                        Prefs::default()
                    }
                }
            }
            Err(_) => Prefs::default(),
        };

        let store = Arc::new(ConfigStore {
            root,
            index: RwLock::new(index),
            logger: RwLock::new(None),
            lives: RwLock::new(lives),
            local_sources: RwLock::new(local_sources),
            merged: RwLock::new(Merged::default()),
            prefs: RwLock::new(prefs),
        });
        store.reload_merged().await?;
        Ok(store)
    }

    /// 挂上日志通道（启动时由 `lib.rs` 调用）。
    ///
    /// `open()` 发生在 logger 创建之前，所以单独开这个后置注入方法。
    pub async fn attach_logger(&self, logger: std::sync::Arc<crate::log::Logger>) {
        *self.logger.write().await = Some(logger);
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub async fn list(&self) -> Vec<Subscription> {
        self.index.read().await.items.clone()
    }

    pub async fn merged(&self) -> Merged {
        self.merged.read().await.clone()
    }

    /// 读用户偏好（拷贝一份）。
    pub async fn prefs(&self) -> Prefs {
        self.prefs.read().await.clone()
    }

    /// 保存一个网盘账号（登录成功后调用），并立即同步成 jar 期望的 cookie 文件。
    ///
    /// 返回写入的 cookie 文件路径（没有文件映射时为 None）。
    ///
    /// ## 为什么「保存账号」和「写 cookie 文件」必须绑在一起
    ///
    /// 只存进 prefs.json 是不够的：`sun.json` 那族源（木偶/快映
    /// `csp_PanWebShare`、玩偶 `csp_Wogg`）在 `detailContent` 里靠读
    /// `<tmpdir>/tvbox-ext/TVBox/*.txt` 决定要不要保留网盘线路，
    /// 读不到就直接把该线路丢掉。所以每次保存都要同步落盘，
    /// 否则用户会看到「明明登录了，线路还是没了」。
    pub async fn save_pan_account(
        &self,
        account: crate::pandrive::PanAccount,
    ) -> Result<Option<std::path::PathBuf>> {
        let path = crate::pandrive::sync_cookie_file(&account);
        {
            let mut p = self.prefs.write().await;
            p.pan_accounts.insert(account.id.clone(), account);
        }
        self.persist_prefs().await?;
        Ok(path)
    }

    /// 删除一个网盘账号（退出登录），同时删掉对应的 cookie 文件。
    pub async fn remove_pan_account(&self, id: &str) -> Result<()> {
        {
            let mut p = self.prefs.write().await;
            p.pan_accounts.remove(id);
        }
        crate::pandrive::remove_cookie_file(id);
        self.persist_prefs().await?;
        Ok(())
    }

    /// 设置手动天气城市（`None` = 恢复自动定位）。
    pub async fn save_weather_city(
        &self,
        city: Option<crate::weather::WeatherCity>,
    ) -> Result<()> {
        {
            let mut p = self.prefs.write().await;
            p.weather_city = city;
        }
        self.persist_prefs().await?;
        Ok(())
    }

    /// 把 prefs 写回 `prefs.json`（原子写：先写临时文件再 rename）。
    async fn persist_prefs(&self) -> Result<()> {
        let snapshot = self.prefs.read().await.clone();
        let path = self.root.join("prefs.json");
        let tmp = self.root.join("prefs.json.tmp");
        let body = serde_json::to_vec_pretty(&snapshot)
            .map_err(|e| Error::Config(format!("序列化 prefs 失败：{e}")))?;
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// 新增订阅（仅登记，解析由上层触发）。
    ///
    /// `name` 为用户自定义名称，可为空——空时 UI 用域名兜底显示。
    pub async fn add(&self, spec: &str, name: &str) -> Result<Subscription> {
        let spec = spec.trim();
        if spec.is_empty() {
            return Err(Error::BadParams("订阅地址不能为空".into()));
        }
        let mut idx = self.index.write().await;
        if idx.items.iter().any(|s| s.spec == spec) {
            return Err(Error::BadParams("该订阅已存在".into()));
        }
        let id = format!("sub{:x}", hash64(spec.as_bytes()));
        let sub = Subscription {
            id: id.clone(),
            spec: spec.to_string(),
            name: name.trim().to_string(),
            fmt: SubFormat::Unknown,
            live_format: String::new(),
            revision: 0,
            fetched_at_ms: 0,
            vod_count: 0,
            live_count: 0,
            enabled: true,
            // 新订阅默认跟随作者更新
            auto_update: true,
            update_interval_ms: crate::model::default_update_interval(),
            last_check_ms: 0,
            last_error: None,
        };
        idx.items.push(sub.clone());
        self.persist_index(&idx).await?;
        Ok(sub)
    }

    /// 设置某个订阅的自动更新开关与间隔。
    pub async fn set_auto_update(
        &self,
        id: &str,
        auto: bool,
        interval_ms: Option<i64>,
    ) -> Result<Subscription> {
        let mut idx = self.index.write().await;
        let Some(s) = idx.items.iter_mut().find(|s| s.id == id) else {
            return Err(Error::NotFound(format!("订阅 {id}")));
        };
        s.auto_update = auto;
        if let Some(v) = interval_ms {
            // 下限 5 分钟：再短就是给源站添乱（部分源会限流甚至封 IP）
            s.update_interval_ms = v.clamp(5 * 60 * 1000, 7 * 24 * 60 * 60 * 1000);
        }
        let out = s.clone();
        self.persist_index(&idx).await?;
        Ok(out)
    }

    /// 列出「已到更新时机」的订阅。
    ///
    /// 判定：开启自动更新 + 已启用 + 距上次检查超过间隔。
    /// 从未检查过的（`last_check_ms == 0`）也算到期 —— 新加的订阅
    /// 应该在启动后尽快拉一次。
    ///
    /// 返回 `(id, name, spec)`，供上层直接拿去刷新。
    pub async fn due_for_update(&self) -> Vec<(String, String, String)> {
        let idx = self.index.read().await;
        let now = crate::runtime::sidecar::now_ms();
        idx.items
            .iter()
            .filter(|s| s.auto_update && s.enabled)
            .filter(|s| {
                let last = if s.last_check_ms > 0 {
                    s.last_check_ms
                } else {
                    s.fetched_at_ms
                };
                if last <= 0 {
                    // 从没拉过 → 到期
                    return true;
                }
                now - last >= s.update_interval_ms
            })
            .map(|s| (s.id.clone(), s.name.clone(), s.spec.clone()))
            .collect()
    }

    /// 记录一次自动检查（无论内容是否变化）。
    pub async fn note_auto_check(&self, id: &str) -> Result<()> {
        let mut idx = self.index.write().await;
        if let Some(s) = idx.items.iter_mut().find(|s| s.id == id) {
            s.last_check_ms = crate::runtime::sidecar::now_ms();
        }
        self.persist_index(&idx).await
    }

    /// 修改订阅名称（空字符串表示取消命名）。
    pub async fn rename(&self, id: &str, name: &str) -> Result<Subscription> {
        let mut idx = self.index.write().await;
        let Some(s) = idx.items.iter_mut().find(|s| s.id == id) else {
            return Err(Error::NotFound(format!("订阅 {id}")));
        };
        s.name = name.trim().to_string();
        let out = s.clone();
        self.persist_index(&idx).await?;
        Ok(out)
    }

    /// 启用 / 停用一个订阅。
    ///
    /// 停用只是让它不参与合并，快照与配置都留在磁盘上，随时可以重新启用，
    /// 不需要重新抓取。切换后必须重建合并视图，否则点播/直播还看得见它的站点。
    pub async fn set_enabled(&self, id: &str, enabled: bool) -> Result<Subscription> {
        let mut idx = self.index.write().await;
        let Some(s) = idx.items.iter_mut().find(|s| s.id == id) else {
            return Err(Error::NotFound(format!("订阅 {id}")));
        };
        s.enabled = enabled;
        let out = s.clone();
        // 停用的恰好是当前在用的订阅时，把 active 清空，
        // 让点播页自动落到下一个可用订阅上（否则会一片空白）。
        if !enabled && idx.active == id {
            idx.active.clear();
        }
        self.persist_index(&idx).await?;
        drop(idx);
        self.reload_merged().await?;
        Ok(out)
    }

    /// 设置「当前在用」的订阅。点播页只展示它的内容。
    ///
    /// ## 必须重建 merged
    ///
    /// 订阅不只是「站点列表」——有些订阅（如藤原）**自带直播源**。
    /// 原来这里只改 `idx.active` 就返回，`merged` 里还是上一个订阅的
    /// `sites` 与 `live_groups`，于是：
    /// - 点播页仍显示旧订阅的站点
    /// - 直播页仍显示旧订阅的直播分组（用户反馈的
    ///   「切换订阅后直播源没跟着变」）
    ///
    /// 两者都要等下一次别的操作（重新解析订阅、重启）才刷新。
    /// 切换本身就是「换一套内容」，必须在同一调用里重建。
    pub async fn set_active(&self, id: &str) -> Result<()> {
        let mut idx = self.index.write().await;
        if !idx.items.iter().any(|s| s.id == id) {
            return Err(Error::NotFound(format!("订阅 {id}")));
        }
        // 已经是当前订阅：无需重建（避免每次点同一个都全量重算）
        if idx.active == id {
            return Ok(());
        }
        idx.active = id.to_string();
        self.persist_index(&idx).await?;
        drop(idx);
        // 重建站点 / 直播分组 / 解析规则，让切订阅立即可见
        self.reload_merged().await?;
        Ok(())
    }

    /// 读取当前在用订阅的 id。
    ///
    /// 若 `active` 为空（首次使用 / 那个订阅被删了），回退到第一个启用的订阅，
    /// 保证调用方永远拿到一个可用值（可能仍是空串，表示没有任何订阅）。
    pub async fn active_id(&self) -> String {
        let idx = self.index.read().await;
        if !idx.active.is_empty() && idx.items.iter().any(|s| s.id == idx.active && s.enabled) {
            return idx.active.clone();
        }
        idx.items
            .iter()
            .find(|s| s.enabled)
            .map(|s| s.id.clone())
            .unwrap_or_default()
    }

    pub async fn remove(&self, id: &str) -> Result<()> {
        let mut idx = self.index.write().await;
        let before = idx.items.len();
        idx.items.retain(|s| s.id != id);
        if idx.items.len() == before {
            return Err(Error::NotFound(format!("订阅 {id}")));
        }
        self.persist_index(&idx).await?;
        drop(idx);
        let dir = self.root.join("snapshots").join(id);
        let _ = std::fs::remove_dir_all(dir);
        self.reload_merged().await?;
        Ok(())
    }

    /// 提交一个新版本。**这是 A/B 回滚的唯一入口。**
    ///
    /// 返回 `RefreshReport`，其中 `rolled_back = true` 表示新配置被拒绝、旧版本仍在生效。
    pub async fn commit(
        &self,
        sub_id: &str,
        snapshot: Snapshot,
        ok_to_apply: bool,
        warnings: Vec<String>,
    ) -> Result<RefreshReport> {
        let dir = self.root.join("snapshots").join(sub_id);
        std::fs::create_dir_all(&dir)?;

        let cur = dir.join("a.json");
        let prev = dir.join("b.json");

        if !ok_to_apply {
            // 回滚：保留磁盘上原有的 a.json（上一版可用的快照）。
            let revision = read_revision(&cur).unwrap_or(0);
            let (vod, live) = count_snapshot(&cur);
            let mut idx = self.index.write().await;
            if let Some(s) = idx.items.iter_mut().find(|s| s.id == sub_id) {
                s.revision = revision;
                // ## 回滚也必须记下格式
                //
                // 加密订阅解析出 0 个站点 → `ok_to_apply == false` → 走的就是
                // 这个分支。原来这里只写 last_error 不写 fmt，于是：
                // - 订阅页永远显示「未识别」而不是「已加密」；
                // - 用户只看到一串报错，猜不到是加密导致的。
                //
                // 计数用快照实际值而非写死 0：回滚意味着上一版还在，
                // 报 0 会让用户误以为源全丢了。
                s.fmt = parse_fmt(&snapshot.format);
                s.vod_count = vod;
                s.live_count = live;
                s.last_error = Some(warnings.join("；"));
            }
            self.persist_index(&idx).await?;
            return Ok(RefreshReport {
                sub_id: sub_id.to_owned(),
                format: snapshot.format.clone(),
                vod,
                live,
                revision,
                rolled_back: true,
                warnings,
            });
        }

        // 轮转：a → b，新内容 → a
        if cur.exists() {
            let _ = std::fs::copy(&cur, &prev);
        }
        let reved = Snapshot {
            revision: read_revision(&cur).unwrap_or(0) + 1,
            ..snapshot
        };
        write_snapshot(&cur, &reved)?;

        let vod = reved.sites.len() as u32;
        let live: u32 = reved.live_groups.iter().map(|g| g.channels.len() as u32).sum();

        let mut idx = self.index.write().await;
        if let Some(s) = idx.items.iter_mut().find(|s| s.id == sub_id) {
            s.revision = reved.revision;
            s.fetched_at_ms = reved.fetched_at_ms;
            s.fmt = parse_fmt(&reved.format);
            // 直播配置的实际格式（m3u / txt / html）：SubFormat::Txt 同时覆盖
            // M3U 与 TXT，这里从解析出的直播分组里取真实格式，供界面区分徽标。
            s.live_format = reved
                .live_groups
                .iter()
                .map(|g| g.format.trim())
                .find(|f| !f.is_empty())
                .unwrap_or("")
                .to_string();
            s.vod_count = vod;
            s.live_count = live;
            s.last_error = if warnings.is_empty() {
                None
            } else {
                Some(warnings.join("；"))
            };
        }
        self.persist_index(&idx).await?;
        drop(idx);

        self.reload_merged().await?;

        Ok(RefreshReport {
            sub_id: sub_id.to_owned(),
            format: reved.format,
            vod,
            live,
            revision: reved.revision,
            rolled_back: false,
            warnings,
        })
    }

    /// 读取某订阅的当前快照（回滚与调试用）。
    pub async fn snapshot(&self, sub_id: &str) -> Option<Snapshot> {
        let p = self.root.join("snapshots").join(sub_id).join("a.json");
        read_json_no_bom(&p)
    }

    /// 从磁盘重建合并视图（启动时与每次提交后调用）。
    pub async fn reload_merged(&self) -> Result<()> {
        let idx = self.index.read().await.clone();

        // ## 站点顺序必须跟订阅里的原始顺序一致
        //
        // 这里原来用 `BTreeMap<String, SourceSpec>`，它会按 key 的**字母序**
        // 重排，于是订阅里精心排好的「第一个站点/推荐位」全被打乱，
        // 点播页拿到的「第一个站点」变成字母最小的那个（往往是网盘或工具类）。
        //
        // 现在改成：
        // - `pos: HashMap<String, usize>` 做 key 去重 —— 后加载的同名站点
        //   覆盖先前的内容，但**位置保持不变**，顺序因此是稳定的
        // ## 跨订阅同名 key 必须保留，不能互相覆盖
        //
        // 实测：571 个站点里有 18 个 key 被多个订阅重复使用，
        // 而且**同一个 key 指向的是完全不同的实现**，例如
        //   Douban → 摸鱼儿 csp_PianDan / 王二小 csp_NewDouBanGuard / 嗷呜 csp_DoubanAmns
        //   push_agent → 五个订阅各有一套
        //
        // 原来「同名覆盖、位置不变」的策略会把前面的站点整个吃掉：
        // 用户看到的现象正是「摸鱼的第一个站点缺失」，以及
        // 「这几个订阅无法使用」（被覆盖后指向了别的订阅的 jar）。
        //
        // 现在按 key 判重时带上**订阅归属**：
        // - 同订阅内重复 → 仍然覆盖（那是配置里自己写重了，属正常去重）
        // - 跨订阅重复 → 保留两份，后者的 key 加订阅后缀保证唯一，
        //   显示名（name）完全不动，用户看到的还是原来的站名。
        let mut seen_in_sub: HashMap<String, usize> = HashMap::new();
        let mut used_keys: HashMap<String, usize> = HashMap::new();
        let mut sites_vec: Vec<SourceSpec> = Vec::new();
        let mut live_map: std::collections::HashMap<String, LiveGroup> =
            std::collections::HashMap::new();
        let mut live_order: Vec<String> = Vec::new();
        // 解析接口按 url 去重：多个订阅常常引用同一批解析服务
        let mut parses_vec: Vec<crate::config::ParseSpec> = Vec::new();
        let mut parse_seen: std::collections::HashSet<String> = std::collections::HashSet::new();

        for (sub_idx, sub) in idx.items.iter().enumerate() {
            // 停用的订阅直接跳过：配置与快照都保留在磁盘上，
            // 只是不参与合并，相当于「关掉但不删除」。
            if !sub.enabled {
                continue;
            }
            let p = self.root.join("snapshots").join(&sub.id).join("a.json");
            let Some(snap) = read_json_no_bom::<Snapshot>(&p) else { continue };

            // 每个订阅内部各自从零开始统计
            seen_in_sub.clear();

            // 收集该订阅声明的解析接口（按 url 去重，多个订阅常有重复的）
            for ps in snap.parses.iter() {
                if !parse_seen.insert(ps.url.clone()) {
                    continue;
                }
                parses_vec.push(ps.clone());
            }

            for (snap_pos, mut s) in snap.sites.into_iter().enumerate() {
                // 保留健康度的语义：新配置一律 Unknown，由池重新探测。
                s.origin = sub.id.clone();
                s.order = snap_pos as u32;

                // ## 为老快照补算 playerType
                //
                // 快照是**持久缓存**，字段结构升级后不会自动重算。
                // 现存快照里的站点全是升级前写下的，`player_type` 一律缺失，
                // 于是哔哩/芒果永远走不到外置播放器那条路（用户看不到任何变化）。
                //
                // 这里在读快照时按同样规则补一次：源显式写了就尊重源，
                // 没写就按 key/名称推断。推断是纯函数、成本可忽略，
                // 每次重建 merged 都跑一遍也不慢。
                if s.player_type.is_none() {
                    s.player_type = crate::config::infer_default_player_type(&s.key, &s.name);
                }

                // 不再把豆瓣类站点强制标成可搜：源作者写的 `searchable: false`
                // 表示「榜单/主页导航源，不参与搜索」，保留原意。搜索聚合在
                // commands::search_aggregate 与 aggregate::filter_search_targets
                // 还会按 key/name 一律排除豆瓣/片单站点（含源自己声明可搜的）。

                // 本订阅内已有同名站点：覆盖内容（配置里写重了）
                if let Some(&i) = seen_in_sub.get(&s.key) {
                    sites_vec[i] = s;
                    continue;
                }

                // 该 key 已被别的订阅占用 → 改名保证唯一
                if used_keys.contains_key(&s.key) {
                    let mut n = 2;
                    let unique = loop {
                        let cand = format!("{}#{}", s.key, n);
                        if !used_keys.contains_key(&cand) {
                            break cand;
                        }
                        n += 1;
                    };
                    s.key = unique;
                }

                seen_in_sub.insert(s.key.clone(), sites_vec.len());
                used_keys.insert(s.key.clone(), sub_idx);
                sites_vec.push(s);
            }
            for g in snap.live_groups {
                let entry = live_map.entry(g.id.clone()).or_insert_with(|| {
                    live_order.push(g.id.clone());
                    LiveGroup {
                        id: g.id.clone(),
                        name: g.name.clone(),
                        source: g.source.clone(),
                        format: g.format.clone(),
                        // 记录归属订阅：直播页据此只显示「当前订阅」的分组
                        origin: sub.id.clone(),
                        channels: Vec::new(),
                    }
                });
                entry.channels.extend(g.channels);
            }
        }

        let mut final_groups: Vec<LiveGroup> = live_order
            .into_iter()
            .filter_map(|id| live_map.remove(&id))
            .collect();

        // ## 本地 py / js 脚本源并入点播站点
        //
        // 来源是 `local_sources.json`（用户在订阅页导入的 .py / .js 文件）。
        // 它们不属于任何订阅，但点播页要一直能选到：`origin` 统一记成
        // LOCAL_SOURCE_ORIGIN，前端在「当前订阅站点」之外额外并入这些站点。
        // 合并键与订阅站点冲突时（同名 key）给本地源让位：跳过重名的订阅
        // 以外的做法不直观，这里直接给本地 key 加后缀保证唯一。
        {
            let locals = self.local_sources.read().await.clone();
            let mut used: std::collections::HashSet<String> =
                sites_vec.iter().map(|s| s.key.clone()).collect();
            for (i, l) in locals.iter().enumerate() {
                if !l.enabled || l.path.trim().is_empty() {
                    continue;
                }
                let mut key = l.key.clone();
                let mut n = 2usize;
                while used.contains(&key) {
                    key = format!("{}_{n}", l.key);
                    n += 1;
                }
                used.insert(key.clone());
                let kind = if l.kind.eq_ignore_ascii_case("py") {
                    crate::model::RuntimeKind::Py
                } else {
                    crate::model::RuntimeKind::Js
                };
                sites_vec.push(SourceSpec {
                    key,
                    name: if l.name.trim().is_empty() {
                        l.path.clone()
                    } else {
                        l.name.clone()
                    },
                    kind,
                    api: l.path.clone(),
                    ext: String::new(),
                    env: None,
                    jar: String::new(),
                    searchable: true,
                    quick_search: false,
                    origin: LOCAL_SOURCE_ORIGIN.to_string(),
                    order: (500_000 + i) as u32,
                    player_type: None,
                });
            }
        }

        // ## 独立直播源并入
        //
        // 直播源的频道 id 必须带上源前缀，否则「十份 IPTV 源里都有 CCTV-1」
        // 时，合并视图会出现 10 张同名卡、且它们的 id 完全一样 ——
        // 点任何一个都会落到最后一份，用户看到的是「点了没反应」。
        //
        // 分组名保持原样（那是用户筛选的依据），只有内部 id 加前缀。
        let sources = self.lives.read().await.clone();
        for src in sources.iter().filter(|s| s.enabled) {
            let path = self.lives_snapshot_path(&src.id);
            let Some(snap) = read_json_no_bom::<LiveSourceSnapshot>(&path) else { continue };

            for mut g in snap.groups {
                let gid = format!("{}:{}", src.id, g.id);
                for ch in g.channels.iter_mut() {
                    ch.group_id = gid.clone();
                    ch.id = format!("ch:{}:{}", src.id, ch.id.trim_start_matches("ch:"));
                }
                g.id = gid;
                // 独立直播源不属于任何订阅，但直播页要一直显示它，
                // 所以 origin 记成源 id（前端据此区分「订阅自带」与「自己加的」）
                g.origin = src.id.clone();
                final_groups.push(g);
            }
        }

        // 自检：把直播分组的规模与归属写进日志。
        //
        // 「切订阅后直播页没变」这类问题，看这行就能分清是
        // 「后端合并时就没有」还是「前端过滤掉了」——
        // 前者 origin 不会出现目标订阅 id，后者会出现但界面不显示。
        {
            let mut by_origin: std::collections::HashMap<&str, usize> =
                std::collections::HashMap::new();
            for g in final_groups.iter() {
                *by_origin.entry(g.origin.as_str()).or_insert(0) += 1;
            }
            let total_ch: usize = final_groups.iter().map(|g| g.channels.len()).sum();
            let mut brief: Vec<String> = by_origin
                .iter()
                .map(|(k, v)| format!("{}={}", if k.is_empty() { "(空)" } else { k }, v))
                .collect();
            brief.sort();
            let msg = format!(
                "合并直播分组 {} 个 / {} 个频道；origin 分布：{}",
                final_groups.len(),
                total_ch,
                brief.join(", ")
            );
            if let Some(lg) = self.logger.read().await.as_ref() {
                lg.info("config", &msg);
            } else {
                eprintln!("[config] {msg}");
            }
        }

        *self.merged.write().await = Merged {
            // 直接用已经按「订阅原始顺序」排好的 vec
            sites: sites_vec,
            live_groups: final_groups,
            parses: parses_vec,
        };
        Ok(())
    }

    async fn persist_index(&self, idx: &SubsIndex) -> Result<()> {
        let text = serde_json::to_string_pretty(idx)?;
        let path = self.root.join("subs.json");
        // 先写临时文件再 rename：避免掉电导致索引损坏。
        let tmp = self.root.join("subs.json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    // ───────────────────── 直播源（独立于影视订阅） ─────────────────────

    pub async fn list_live_sources(&self) -> Vec<LiveSource> {
        self.lives.read().await.clone()
    }

    // ───────────────────── 本地 py / js 脚本源 ─────────────────────

    pub async fn list_local_sources(&self) -> Vec<LocalSource> {
        self.local_sources.read().await.clone()
    }

    async fn persist_local_sources(&self, list: &[LocalSource]) -> Result<()> {
        let text = serde_json::to_string_pretty(list)?;
        let path = self.root.join("local_sources.json");
        let tmp = self.root.join("local_sources.json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// 导入一个本地脚本文件（`.py` / `.js` / `.mjs`），返回新建的条目。
    ///
    /// 同一路径重复导入时直接复用已有条目（幂等），不同文件同名时
    /// key 自动加 `_2`、`_3`… 后缀保证唯一。
    pub async fn add_local_source_file(&self, path: &str) -> Result<LocalSource> {
        let p = std::path::Path::new(path);
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let kind = match ext.as_str() {
            "py" => "py",
            "js" | "mjs" => "js",
            _ => {
                return Err(Error::BadParams(format!(
                    "不支持的文件类型：{}（只支持 .py / .js）",
                    p.file_name().and_then(|s| s.to_str()).unwrap_or(path)
                )))
            }
        };
        if !p.is_file() {
            return Err(Error::NotFound(format!("脚本文件不存在：{path}")));
        }
        let abs = std::fs::canonicalize(p)
            .map(|x| x.to_string_lossy().to_string())
            // canonicalize 在 Windows 上会加 \\?\ 前缀，转回普通路径
            .map(|s| s.strip_prefix(r"\\?\").unwrap_or(&s).to_string())
            .unwrap_or_else(|_| path.trim().to_string());
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("local")
            .trim()
            .to_string();
        let mut list = self.local_sources.write().await;
        if let Some(existing) = list
            .iter()
            .find(|s| s.path.eq_ignore_ascii_case(&abs))
            .cloned()
        {
            return Ok(existing);
        }
        let base_key: String = format!(
            "local_{}",
            stem.chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect::<String>()
        );
        let mut key = base_key.clone();
        let mut n = 2usize;
        while list.iter().any(|s| s.key == key) {
            key = format!("{base_key}_{n}");
            n += 1;
        }
        let src = LocalSource {
            key,
            name: stem,
            kind: kind.to_string(),
            path: abs,
            enabled: true,
        };
        list.push(src.clone());
        let out = src.clone();
        self.persist_local_sources(&list).await?;
        drop(list);
        self.reload_merged().await?;
        Ok(out)
    }

    pub async fn remove_local_source(&self, key: &str) -> Result<()> {
        let mut list = self.local_sources.write().await;
        let before = list.len();
        list.retain(|s| s.key != key);
        if list.len() == before {
            return Err(Error::NotFound(format!("本地源 {key}")));
        }
        self.persist_local_sources(&list).await?;
        drop(list);
        self.reload_merged().await?;
        Ok(())
    }

    /// 登记一个直播源（仅登记，解析由上层触发）。
    ///
    /// 同一 spec 不允许重复添加 —— 重复的直播源会让合并视图里
    /// 每个频道出现两遍。
    pub async fn add_live_source(&self, spec: &str, name: &str) -> Result<LiveSource> {
        let spec = spec.trim();
        if spec.is_empty() {
            return Err(Error::BadParams("直播源地址不能为空".into()));
        }
        let mut list = self.lives.write().await;
        if list.iter().any(|s| s.spec == spec) {
            return Err(Error::BadParams("该直播源已存在".into()));
        }
        let src = LiveSource {
            id: format!("live{:x}", hash64(spec.as_bytes())),
            spec: spec.to_string(),
            name: name.trim().to_string(),
            channel_count: 0,
            group_count: 0,
            format: String::new(),
            fetched_at_ms: 0,
            enabled: true,
            last_error: None,
        };
        list.push(src.clone());
        self.persist_lives(&list).await?;
        drop(list);
        self.reload_merged().await?;
        Ok(src)
    }

    pub async fn rename_live_source(&self, id: &str, name: &str) -> Result<LiveSource> {
        let mut list = self.lives.write().await;
        let Some(s) = list.iter_mut().find(|s| s.id == id) else {
            return Err(Error::NotFound(format!("直播源 {id}")));
        };
        s.name = name.trim().to_string();
        let out = s.clone();
        self.persist_lives(&list).await?;
        Ok(out)
    }

    pub async fn set_live_source_enabled(&self, id: &str, enabled: bool) -> Result<LiveSource> {
        let mut list = self.lives.write().await;
        let Some(s) = list.iter_mut().find(|s| s.id == id) else {
            return Err(Error::NotFound(format!("直播源 {id}")));
        };
        s.enabled = enabled;
        let out = s.clone();
        self.persist_lives(&list).await?;
        drop(list);
        self.reload_merged().await?;
        Ok(out)
    }

    pub async fn remove_live_source(&self, id: &str) -> Result<()> {
        let mut list = self.lives.write().await;
        let before = list.len();
        list.retain(|s| s.id != id);
        if list.len() == before {
            return Err(Error::NotFound(format!("直播源 {id}")));
        }
        self.persist_lives(&list).await?;
        drop(list);
        let _ = std::fs::remove_file(self.lives_snapshot_path(id));
        self.reload_merged().await?;
        Ok(())
    }

    /// 提交一份直播源快照（解析成功后调用）。
    pub async fn commit_live_source(
        &self,
        id: &str,
        format: &str,
        groups: Vec<LiveGroup>,
        report: LiveSourceReport,
    ) -> Result<LiveSourceReport> {
        let channels: u32 = groups.iter().map(|g| g.channels.len() as u32).sum();
        let gcount = groups.len() as u32;

        let snap = LiveSourceSnapshot {
            fetched_at_ms: crate::runtime::sidecar::now_ms(),
            groups: groups.clone(),
        };
        let path = self.lives_snapshot_path(id);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(&snap)?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;

        let mut list = self.lives.write().await;
        if let Some(s) = list.iter_mut().find(|s| s.id == id) {
            s.channel_count = channels;
            s.group_count = gcount;
            if !format.is_empty() {
                s.format = format.to_string();
            }
            s.fetched_at_ms = snap.fetched_at_ms;
            s.last_error = if report.warnings.is_empty() {
                None
            } else {
                Some(report.warnings.join("；"))
            };
        }
        self.persist_lives(&list).await?;
        drop(list);
        self.reload_merged().await?;

        Ok(LiveSourceReport {
            source_id: id.to_owned(),
            channels,
            groups: gcount,
            warnings: report.warnings,
        })
    }

    /// 记录一次直播源拉取失败（保留上一次成功的快照，不清空频道）。
    pub async fn record_live_source_error(&self, id: &str, err: &str) -> Result<()> {
        let mut list = self.lives.write().await;
        if let Some(s) = list.iter_mut().find(|s| s.id == id) {
            s.last_error = Some(err.to_string());
        }
        self.persist_lives(&list).await
    }

    fn lives_snapshot_path(&self, id: &str) -> PathBuf {
        self.root.join("lives").join(format!("{id}.json"))
    }

    async fn persist_lives(&self, list: &[LiveSource]) -> Result<()> {
        let text = serde_json::to_string_pretty(list)?;
        let path = self.root.join("lives.json");
        let tmp = self.root.join("lives.json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

/// 单个直播源的快照（只存解析后的分组，原始文本不存 —— 直播源动辄几 MB）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LiveSourceSnapshot {
    #[serde(default)]
    pub fetched_at_ms: i64,
    #[serde(default)]
    pub groups: Vec<LiveGroup>,
}

fn write_snapshot(path: &Path, snap: &Snapshot) -> Result<()> {
    let text = serde_json::to_string_pretty(snap)?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn read_revision(path: &Path) -> Option<u32> {
    let v: serde_json::Value = read_json_no_bom(path)?;
    v.get("revision").and_then(|x| x.as_u64()).map(|x| x as u32)
}

fn count_snapshot(path: &Path) -> (u32, u32) {
    let Some(snap) = read_json_no_bom::<Snapshot>(path) else { return (0, 0) };
    let vod = snap.sites.len() as u32;
    let live = snap.live_groups.iter().map(|g| g.channels.len() as u32).sum();
    (vod, live)
}

fn parse_fmt(s: &str) -> SubFormat {
    match s {
        "json" => SubFormat::Json,
        "md5" => SubFormat::Md5,
        "html" => SubFormat::Html,
        "txt" => SubFormat::Txt,
        "encrypted" => SubFormat::Encrypted,
        _ => SubFormat::Unknown,
    }
}

fn hash64(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for x in b {
        h ^= *x as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod live_format_tests {
    use super::*;
    use crate::model::{Health, LiveChannel, LiveGroup};

    fn one_channel_group(format: &str, origin: &str) -> LiveGroup {
        LiveGroup {
            id: "g1".to_string(),
            name: "央视".to_string(),
            source: String::new(),
            format: format.to_string(),
            origin: origin.to_string(),
            channels: vec![LiveChannel {
                id: "c1".to_string(),
                name: "CCTV-1".to_string(),
                logo: None,
                group_id: "g1".to_string(),
                urls: vec!["http://a/1.m3u8".to_string()],
                health: Health::Unknown,
                epg_id: None,
                latency_ms: None,
            }],
        }
    }

    #[tokio::test]
    async fn 提交直播快照记录实际格式且旧配置从快照回填() {
        let root = std::env::temp_dir().join(format!("muguang-livefmt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = ConfigStore::open(&root).await.unwrap();
        let sub = store.add("http://example.test/live", "直播测试").await.unwrap();
        let snap = Snapshot {
            format: "txt".to_string(),
            live_groups: vec![one_channel_group("m3u", &sub.id)],
            ..Default::default()
        };
        let rep = store.commit(&sub.id, snap, true, vec![]).await.unwrap();
        assert!(!rep.rolled_back);
        let got = store.list().await.into_iter().find(|s| s.id == sub.id).unwrap();
        assert_eq!(got.fmt, SubFormat::Txt);
        assert_eq!(got.live_format, "m3u", "M3U 直播应与 TXT 区分（fmt 仍是 txt）");

        let snap2 = Snapshot {
            format: "txt".to_string(),
            live_groups: vec![one_channel_group("txt", &sub.id)],
            ..Default::default()
        };
        store.commit(&sub.id, snap2, true, vec![]).await.unwrap();
        let got2 = store.list().await.into_iter().find(|s| s.id == sub.id).unwrap();
        assert_eq!(got2.live_format, "txt");
        drop(store);

        // 模拟旧配置：把 subs.json 里的 liveFormat 删掉，重新打开应从快照回填
        let idx_path = root.join("subs.json");
        let mut v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&idx_path).unwrap()).unwrap();
        for it in v["items"].as_array_mut().unwrap() {
            it.as_object_mut().unwrap().remove("liveFormat");
        }
        std::fs::write(&idx_path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
        let store2 = ConfigStore::open(&root).await.unwrap();
        let got3 = store2.list().await.into_iter().find(|s| s.id == sub.id).unwrap();
        assert_eq!(got3.live_format, "txt", "旧配置应从当前快照回填直播格式");
        let _ = std::fs::remove_dir_all(&root);
    }
}
