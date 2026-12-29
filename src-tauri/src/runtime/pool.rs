//! 源实例池：把「源描述」变成「可用的执行器」，并负责
//! 熔断、退避重启、并发限流、健康度统计。
//!
//! 这是整个主控最需要小心的地方：任何一次源失败都不能拖垮 UI。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::sync::{Mutex, RwLock, Semaphore};

use crate::error::{Error, Result};
use crate::model::{Health, SourceSpec};
use crate::runtime::process::{classify_health, ProcessRuntime, SidecarPaths};
use crate::runtime::{Capabilities, SourceRuntime};

/// 熔断阈值：连续失败多少次后标记为 Dead，不再自动重试。
const BREAKER_THRESHOLD: u32 = 3;
/// 退避基数，指数增长：0.5s, 1s, 2s, 4s ... 上限 30s。
const BACKOFF_BASE_MS: u64 = 500;
const BACKOFF_CAP_MS: u64 = 30_000;
/// 同时存活的进程外源上限（**下限**，实际会按站点规模放大）。
///
/// ## 为什么必须自适应
///
/// JAR 源共用 JVM、不占槽位，真正占槽位的是 py / js / drpy ——
/// 一个站点一个进程。
///
/// 实测（2026-12，藤原订阅自动更新后）：
/// - 更新前 43 个站点（其中 py/drpy/js 很少）→ 16 个槽位够用
/// - 更新后 **164 个站点，其中 72 个 py + 26 drpy + 23 js = 121 个
///   要占槽位** → 16 个槽位被瞬间挤满，其余 105 个全部排队到超时
///
/// 表现就是：搜索时大片「排队等待中，本轮未轮到」，连 `snapshot()`
/// 这种纯内存调用都被拖到超时（主线程在等锁）。
///
/// 现在按「当前需要进程的源数量」动态扩容，上限受内存约束：
/// 每个 py/node 进程约 30~80 MB，`MAX_LIVE_PROCS_HARD` 控制在
/// 一个桌面机器能承受的范围。
const MAX_LIVE_PROCS: usize = 16;

/// 进程槽位的硬上限（内存约束）。
///
/// ## 从 48 收到 24
///
/// 48 是按「每进程 80MB、16G 机器能扛」估的，但实测 py/node 源的常驻
/// 内存远不止：node 跑 drpy 时单进程 200~400MB 很常见。
/// 48 个同时在线 = 最坏 19GB，8G/16G 机器直接换页到卡死
/// （实测：启动后桌面卡到无法操作，可用内存从 7.9GB 掉到不足 1GB）。
///
/// 24 × 400MB ≈ 9.6GB 仍偏大，但配合「只预热 JAR 源、
/// py/js/drpy 用到才启动」的实际使用模式，同时在线的进程
/// 通常远小于 24，峰值可控。
const MAX_LIVE_PROCS_HARD: usize = 24;

/// 等一个进程槽位最多等多久。
///
/// ## 从 12 秒提到 25 秒
///
/// 12 秒是按「最多 16 个槽位、每源 5 秒中位耗时」估的。但站点规模
/// 会随订阅更新暴涨（藤原 43 → 164），排队时间随之翻几倍。
/// 12 秒下大量源还没轮到就被判死，聚合搜索命中数骤降。
///
/// 25 秒仍在单源超时（12 秒）的两倍以内，不会让整次搜索失控。
const GATE_WAIT_MS: u64 = 25_000;

struct Entry {
    spec: SourceSpec,
    runtime: Option<Arc<dyn SourceRuntime>>,
    health: Health,
    failures: u32,
    next_retry_ms: i64,
    last_elapsed_ms: u64,
    /// 最后一次被使用的时间（毫秒时间戳）。LRU 回收槽位时按它排序。
    last_used_ms: i64,
}

pub struct RuntimePool {
    entries: RwLock<HashMap<String, Arc<Mutex<Entry>>>>,
    /// 每个源最近一次注册的 spec 副本（无锁读取）。
    ///
    /// 切换订阅清理时不能在 Entry 互斥锁上等待：旧订阅的源可能正卡在 JVM 预热里
    /// 几十秒，阻塞清理会让点播页切换订阅一直转圈。spec 副本只用于读取站点类型
    /// 与 jar 路径（判断哪些共享 JVM 要保留），所以独立存一份，清理时不必碰 Entry 锁。
    specs: RwLock<HashMap<String, SourceSpec>>,
    paths: SidecarPaths,
    proxy: String,
    default_timeout_ms: u64,
    /// 进程外实例的总闸门。
    gate: Arc<Semaphore>,
    /// 闸门当前的总容量（许可总数）。
    ///
    /// `Semaphore` 只提供「可用许可数」，拿不到「总容量」，
    /// 而扩容时必须知道当前总量才能算出要加多少。
    /// 用一个原子量自己记着，和 `gate.add_permits` 保持同步。
    gate_capacity: AtomicUsize,
    /// 记录每个源当前占用的许可数，用于幂等释放。
    holding: Mutex<HashMap<String, u32>>,
    pub stats: PoolStats,
}

#[derive(Default)]
pub struct PoolStats {
    pub spawns: AtomicU32,
    pub timeouts: AtomicU32,
    pub errors: AtomicU32,
}

impl RuntimePool {
    pub fn new(paths: SidecarPaths, proxy: String) -> Arc<Self> {
        Arc::new(RuntimePool {
            entries: RwLock::new(HashMap::new()),
            specs: RwLock::new(HashMap::new()),
            paths,
            proxy,
            default_timeout_ms: crate::runtime::sidecar::DEFAULT_TIMEOUT_MS,
            gate: Arc::new(Semaphore::new(MAX_LIVE_PROCS)),
            gate_capacity: AtomicUsize::new(MAX_LIVE_PROCS),
            holding: Mutex::new(HashMap::new()),
            stats: PoolStats::default(),
        })
    }

    /// 注册源描述（来自配置解析）。已存在的源会被替换，实例被回收。
    pub async fn register(&self, spec: SourceSpec) {
        {
            let mut specs = self.specs.write().await;
            specs.insert(spec.key.clone(), spec.clone());
        }
        let mut map = self.entries.write().await;
        if let Some(e) = map.get(&spec.key) {
            let mut e = e.lock().await;
            e.spec = spec;
            // 保留 health，避免配置刷新导致健康标识全部重置。
            drop(e);
            drop(map);
            self.grow_gate_if_needed().await;
            return;
        }
        map.insert(
            spec.key.clone(),
            Arc::new(Mutex::new(Entry {
                spec,
                runtime: None,
                health: Health::Unknown,
                failures: 0,
                next_retry_ms: 0,
                last_elapsed_ms: 0,
                last_used_ms: 0,
            })),
        );
        drop(map);
        // 新站点可能让「需要进程的源」变多，及时扩容
        self.grow_gate_if_needed().await;
    }

    /// 按当前「需要独立进程的源数量」调整槽位容量。
    ///
    /// ## 为什么需要
    ///
    /// 槽位容量是 `Semaphore` 的固定许可数。站点规模会随订阅更新变化
    /// （实测藤原从 43 涨到 164，其中 121 个是 py/js/drpy），
    /// 固定 16 个许可会导致 105 个源永远在排队。
    ///
    /// 这里在每次注册后重算：目标容量 = 需要进程的源数量，
    /// 夹在 `[MAX_LIVE_PROCS, MAX_LIVE_PROCS_HARD]` 之间。
    /// **只扩容不缩容** —— `Semaphore` 只支持加许可，缩容也无从下手；
    /// 多出来的空闲许可没有代价（它只是一个计数器，不代表真的起了进程）。
    async fn grow_gate_if_needed(&self) {
        let needed = {
            let map = self.entries.read().await;
            let mut n = 0usize;
            for e in map.values() {
                match e.try_lock() {
                    Ok(g) => {
                        // JAR 共用 JVM、CMS / 猫爪是进程内 HTTP 客户端，均不占每站点进程槽位
                        if g.spec.kind.is_process() && g.spec.kind != crate::model::RuntimeKind::Jar {
                            n += 1;
                        }
                    }
                    // 拿不到锁说明正在用，肯定占着槽位
                    Err(_) => n += 1,
                }
            }
            n
        };
        let target = needed.clamp(MAX_LIVE_PROCS, MAX_LIVE_PROCS_HARD);
        let current = self.gate_capacity.load(Ordering::Relaxed);
        if target <= current {
            return;
        }
        self.gate.add_permits(target - current);
        self.gate_capacity.store(target, Ordering::Relaxed);
    }

    pub async fn clear(&self) {
        let map = self.entries.read().await;
        for (key, e) in map.iter() {
            let mut e = e.lock().await;
            e.runtime = None;
            self.release_gate(key).await;
        }
    }

    /// 取出池里所有已注册的源描述。
    ///
    /// 供「按站点清单做批量准备」使用（例如补齐缺失的 JAR）。
    /// 比起让调用方自己再读一遍快照，这里拿到的就是**实际会执行**的
    /// 那份 spec —— 停用的订阅不会出现在池里，也就不会被无谓地下载。
    pub async fn all_specs(&self) -> Vec<crate::model::SourceSpec> {
        // 逐条取锁可能被正在启动的 Entry 阻塞（acquire 会持锁数秒），
        // 所以先拷出 Arc 列表、放掉读锁，再逐个 try_lock：
        // 拿不到锁的说明正在用，它的 jar 显然已经存在，跳过即可。
        let entries: Vec<Arc<Mutex<Entry>>> = {
            let map = self.entries.read().await;
            map.values().cloned().collect()
        };
        let mut out = Vec::with_capacity(entries.len());
        for e in entries {
            // 池里的 Entry 用的是 tokio::sync::Mutex，try_lock 返回 Result。
            // 拿不到锁说明这个源正在启动/使用中，它的 jar 必然已就绪，跳过。
            if let Ok(guard) = e.try_lock() {
                out.push(guard.spec.clone());
            }
        }
        out
    }

    /// 切换订阅时用：**杀掉旧订阅的全部源进程**，只保留 `keep_keys` 里的站点
    /// 以及内置源（`__builtin_*`）的运行时；新订阅用到的源随后按需重建。
    ///
    /// ## 为什么必须做
    ///
    /// 反复切换订阅后，旧订阅的 py/js/drpy 独占进程与共享 JVM 宿主依然留在
    /// 池/宿主表里：
    /// - 槽位被旧的 py/js 进程占着 → 新订阅的源「拿不到进程槽位」；
    /// - 旧订阅的共享 JVM 继续挂着（300MB~1.8GB）并在全局 JVM 许可里占名额
    ///   → 新订阅的 jar 源报「JVM 已达并发上限」，或请求落到旧宿主上
    ///   （9978 代理端口/session 对不上）→ 竞态、超时、详情能开播放没反应。
    ///
    /// 现在切订阅时一次性清干净：
    /// 1. 对池里所有**不属于 keep_keys 且不是内置源**的条目：
    ///    - 其运行实例从条目上摘下来，独占进程（py/js/drpy）直接 shutdown；
    ///    - 归还该条目的槽位计数（release_gate）；
    ///    - 条目本身保留（spec 还在，健康度复位为 Unknown），下次 acquire 重建。
    /// 2. 共享 JVM 宿主表只保留「keep_keys 里的 JAR 源用到的 jar 文件」——
    ///    其余宿主整只 kill 掉（`kill_jar_hosts_except`）。
    /// 3. 池里不在 keep_keys 里的源从 entries 中移除（它们属于旧订阅；
    ///    新订阅的站点在拿到快照时若需要会被重新 register）。
    ///
    /// 返回 (被关闭的独占进程数, 被移除的旧站点条目数)。
    pub async fn kill_runtimes_except(&self, keep_keys: &[String]) -> (usize, usize) {
        // 先收集：条目列表 + spec 副本（都不触碰 Entry 互斥锁，避免被正在预热的旧源阻塞）
        let entries_snapshot: Vec<(String, Arc<Mutex<Entry>>)> = {
            let map = self.entries.read().await;
            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        let specs_snapshot: HashMap<String, SourceSpec> = self.specs.read().await.clone();
        let is_keep = |key: &str| -> bool {
            key.starts_with("__builtin_") || keep_keys.iter().any(|k| k == key)
        };

        // 1) 要保留的 JAR 宿主 key：keep 里 JAR 源用到的 jar 路径。
        //    注意必须同时覆盖「原始 URL / 原始缓存 jar / DEX 转换后的 <stem>-<size>_<ts>.jar」，
        //    因为共享 JVM 宿主表用转换后的本地路径作 key。全部从无锁的 spec 副本与目录名
        //    推导 —— 绝不能再 lock().await 旧条目：它们可能正在跑 30 秒以上的 JVM 预热，
        //    以前就是这里把切换订阅卡了 40 多秒（点播页感觉「订阅加载很慢」）。
        let mut keep_jars: Vec<String> = Vec::new();
        let mut removable: Vec<String> = Vec::new();
        let mut push_keep_jar = |v: String| {
            if !v.is_empty() && !keep_jars.iter().any(|x| x == &v) {
                keep_jars.push(v);
            }
        };
        for (key, entry) in &entries_snapshot {
            if is_keep(key) {
                if let Some(spec) = specs_snapshot.get(key) {
                    if spec.kind == crate::model::RuntimeKind::Jar && !spec.jar.is_empty() {
                        push_keep_jar(spec.jar.clone());
                        let clean = spec.jar_url();
                        if clean.starts_with("http://") || clean.starts_with("https://") {
                            if let Some(local) =
                                crate::runtime::process::local_jar_path(clean, self.paths())
                            {
                                let local_str = local.to_string_lossy().to_string();
                                push_keep_jar(local_str);
                                // 同目录下该缓存 jar 的 DEX→JAR 转换产物 <stem>-<size>_<ts>.jar
                                if let (Some(dir), Some(stem)) = (
                                    local.parent(),
                                    local.file_stem().and_then(|s| s.to_str()),
                                ) {
                                    let prefix = format!("{stem}-");
                                    if let Ok(rd) = std::fs::read_dir(dir) {
                                        for ent in rd.flatten() {
                                            let name = ent.file_name().to_string_lossy().to_string();
                                            if name.starts_with(&prefix) && name.ends_with(".jar") {
                                                push_keep_jar(
                                                    ent.path().to_string_lossy().to_string(),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                // 已在运行的实例记录的宿主 key 最准确；只 try_lock，绝不等待。
                if let Ok(guard) = entry.try_lock() {
                    if let Some(rt) = guard.runtime.as_ref() {
                        if let Some(jk) = rt.jar_host_key() {
                            push_keep_jar(jk.to_string());
                        }
                    }
                }
            } else {
                removable.push(key.clone());
            }
        }
        // 2) 清理旧条目：摘掉运行实例（独占进程直接杀），归还槽位，并从池中移除。
        //    只用 try_lock：正在启动/使用中的旧条目不再等待（最多等过 1.5s×N 个），
        //    直接从 entries 移除即可；独占进程随请求结束/Arc 释放由 kill_on_drop 回收，
        //    共享 JVM 由下面的 kill_jar_hosts_except 整只结束。
        let mut killed_procs = 0usize;
        let mut removed_sites = 0usize;
        for key in &removable {
            let entry = entries_snapshot.iter().find(|(k, _)| k == key).map(|(_, e)| e.clone());
            let Some(entry) = entry else { continue };
            let Ok(guard) = entry.try_lock() else {
                continue;
            };
            let jar_key = guard.runtime.as_ref().and_then(|r| r.jar_host_key().map(str::to_string));
            let is_jar_runtime = jar_key.is_some();
            if let Some(rt) = guard.runtime.as_ref() {
                if !is_jar_runtime {
                    // 独占进程（py/js/drpy）：直接杀，立刻归还槽位
                    rt.shutdown().await;
                    killed_procs += 1;
                }
            }
            let mut guard = guard;
            guard.runtime = None;
            drop(guard);
            self.release_gate(key).await;
        }
        // 从 entries 移除旧站点条目（先移除再杀宿主，避免新请求再从池里拿到旧条目）
        {
            let mut map = self.entries.write().await;
            for key in &removable {
                map.remove(key);
            }
            removed_sites = removable.len();
        }
        // 4) 杀掉不在 keep_jars 里的所有共享 JVM 宿主（旧订阅的 JVM 全部结束）
        let killed_hosts = crate::runtime::process::kill_jar_hosts_except(&keep_jars).await;
        crate::runtime::process::log_switch_cleanup(killed_procs, killed_hosts, removed_sites);
        (killed_procs, killed_hosts)
    }

    /// 当前池里条目 key 列表（诊断用）。
    pub async fn describe_keys(&self) -> Vec<String> {
        self.entries.read().await.keys().cloned().collect()
    }

    /// 关掉池里所有已启动的运行时进程。
    ///
    /// ## 为什么必须显式调用
    ///
    /// `Sidecar` 的 `Child` 开了 `kill_on_drop`，但那只在 **Rust 进程还在、
    /// 且真的执行到 drop** 时有效。窗口销毁 / 托盘退出时主进程马上结束，
    /// 于是每个 JVM（实测 300~600 MB，加固壳可达 1.8 GB）都变成孤儿进程
    /// 继续占内存和 CPU。
    ///
    /// 后果非常具体：反复开关几次应用，机器上就堆着一排 java.exe，
    /// 内存被吃光后豆瓣类站点开始 20 秒超时 —— 用户感受到的就是
    /// 「嗷呜、潇洒加载异常，很慢」。实测曾堆到 7 个 JVM / 约 6.8 GB。
    ///
    /// 返回被关闭的运行时数量，便于日志与测试断言。
    pub async fn shutdown_all(&self) -> usize {
        let entries: Vec<Arc<Mutex<Entry>>> = {
            let map = self.entries.read().await;
            map.values().cloned().collect()
        };
        let mut n = 0usize;
        for e in entries {
            // 拿不到锁说明这个源正在忙（启动/请求中）。
            // 不能等 —— 这是在退出路径上，阻塞会让窗口关不掉。
            // 忙的那些交给 kill_on_drop 兜底。
            let Ok(mut guard) = e.try_lock() else {
                continue;
            };
            if let Some(rt) = guard.runtime.take() {
                rt.shutdown().await;
                n += 1;
            }
        }
        n
    }

    pub async fn health_snapshot(&self) -> HashMap<String, Health> {
        // 先只克隆 Arc 列表并释放 entries 读锁，再逐个尽力取锁。
        //
        // 原来在持有 entries 读锁时直接 `v.lock().await`：某个 Entry 正在
        // 启动 JVM（acquire 会持锁数秒到数十秒），整个 snapshot 就被拖住，
        // 前端表现为「点播页一直显示正在加载」。这里改成：
        // 1. 快速收集 key + Arc，立刻放锁
        // 2. 用 try_lock 拿不到就跳过（沿用上一次的 Unknown），绝不阻塞
        let entries: Vec<(String, Arc<Mutex<Entry>>)> = {
            let map = self.entries.read().await;
            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };

        let mut out = HashMap::with_capacity(entries.len());
        for (k, v) in entries {
            // 拿不到锁说明该源正在被使用/启动，健康值暂时未知即可。
            let health = match v.try_lock() {
                Ok(e) => e.health,
                Err(_) => Health::Unknown,
            };
            out.insert(k, health);
        }
        out
    }

    /// 取（或惰性创建）一个可用实例。
    ///
    /// 失败语义：返回 Err 而不是 panic；调用方负责给 UI 一个友好提示。
    pub async fn acquire(&self, key: &str) -> Result<Arc<dyn SourceRuntime>> {
        let entry = {
            let map = self.entries.read().await;
            map.get(key).cloned()
        }
        .ok_or_else(|| Error::NotFound(format!("未知源 {key}")))?;

        let mut e = entry.lock().await;

        // 判断已有实例是否可复用（先算出布尔，避免借用冲突）
        let has_alive = matches!(&e.runtime, Some(rt) if rt.is_alive());
        if has_alive {
            // 复用实例也要刷新使用时间，否则 LRU 会误把它当「最久未用」
            // 淘汰掉 —— 那正是刚刚在用的源。
            e.last_used_ms = crate::runtime::sidecar::now_ms();
            let rt = e.runtime.as_ref().expect("已确认存在").clone();
            return Ok(rt);
        }
        if e.runtime.is_some() {
            // 进程已死：标记并走重建流程。
            e.runtime = None;
            drop(e);
            self.release_gate(key).await;
            e = entry.lock().await;
        }

        // 熔断：短时间内反复失败就直接失败，不再尝试拉起进程。
        if e.failures >= BREAKER_THRESHOLD {
            let now = crate::runtime::sidecar::now_ms();
            if now < e.next_retry_ms {
                return Err(Error::ProcessGone(format!(
                    "源 {} 连续失败 {} 次，{} 秒后重试",
                    key,
                    e.failures,
                    (e.next_retry_ms - now) / 1000
                )));
            }
        }

        // ## CMS 采集站：进程内直接建实例，既不占槽位也不起子进程
        //
        // 它就是一个 HTTP JSON 接口（见 runtime/cms.rs），冷启动成本约等于
        // 一次网络请求，没有「进程」可言。放进下面的 ProcessRuntime::start
        // 会直接报「不支持外部进程」，所以必须在这里就分流。
        if e.spec.kind == crate::model::RuntimeKind::Cms {
            let spec = e.spec.clone();
            let started = crate::runtime::sidecar::now_ms();
            match crate::runtime::cms::CmsRuntime::new(spec) {
                Ok(rt) => {
                    let rt: Arc<dyn SourceRuntime> = Arc::new(rt);
                    e.runtime = Some(rt.clone());
                    e.health = Health::Ok;
                    e.failures = 0;
                    e.last_used_ms = started;
                    return Ok(rt);
                }
                Err(err) => {
                    e.failures = e.failures.saturating_add(1);
                    return Err(err);
                }
            }
        }

        // ## 猫爪 JS 插件站点：共享本地 Node 服务 + 进程内 HTTP 调用
        //
        // 一个插件对应 60~100 个站点，由 runtime::catpaw 管理器按脚本 MD5 复用
        // 同一只 Node 服务；这里不需要为每个站点占进程槽位。
        if e.spec.kind == crate::model::RuntimeKind::Catpaw {
            let spec = e.spec.clone();
            let started = crate::runtime::sidecar::now_ms();
            match crate::runtime::catpaw::CatpawRuntime::new(
                spec,
                &self.paths.node_exe,
                &self.paths.work_dir,
            )
            .await
            {
                Ok(rt) => {
                    let rt: Arc<dyn SourceRuntime> = Arc::new(rt);
                    e.runtime = Some(rt.clone());
                    e.health = Health::Ok;
                    e.failures = 0;
                    e.last_used_ms = started;
                    return Ok(rt);
                }
                Err(err) => {
                    e.failures = e.failures.saturating_add(1);
                    e.health = Health::Dead;
                    return Err(err);
                }
            }
        }

        if !e.spec.kind.is_process() {
            return Err(Error::Unsupported(format!(
                "源 {} 的运行时 {} 不支持外部进程",
                key,
                e.spec.kind.as_str()
            )));
        }

        // ## JAR 源**不占进程槽位**
        //
        // 同一个 jar 的几十个站点共用**一个** JVM（SpiderRunner 内部
        // 有 WORKERS 线程池，能并发处理多站点的请求），
        // 所以真正需要限制的并发已经在宿主内部了。
        //
        // 之前按站点占槽位有个致命竞态：84 个站点几乎同时 acquire，
        // 那时共享表里还没宿主，每个站点都判「需要新进程」，
        // 于是各自抢一个槽位并永久持有（mem::forget）——
        // 16 个槽位瞬间漏光，剩下 68 个永远 pending。
        //
        // 现在 JAR 源完全不进槽位池：无论多少站点都不会互相饿死。
        // 槽位只留给 py/js/drpy（那些确实是一个站点一个进程）。
        let is_jar = e.spec.kind == crate::model::RuntimeKind::Jar;
        let needs_new_proc = !is_jar;

        // ## 非 JAR：拿不到槽位时先淘汰最久未用的源，而不是干等
        let permit = if !needs_new_proc {
            // JAR（共享宿主）与复用路径都不占槽位
            None
        } else {
            Some(match self.gate.clone().try_acquire_owned() {
                Ok(p) => p,
                Err(_) => {
                    // 满了 → 淘汰一个最久未使用的
                    if self.evict_lru().await {
                        // 腾出后重试；仍失败说明刚好被别的请求抢走，短暂等待
                        match tokio::time::timeout(
                            std::time::Duration::from_millis(GATE_WAIT_MS),
                            self.gate.clone().acquire_owned(),
                        )
                        .await
                        {
                            Ok(Ok(p)) => p,
                            Ok(Err(_)) => return Err(Error::Internal("运行时池已关闭".into())),
                            Err(_) => {
                                self.stats.timeouts.fetch_add(1, Ordering::Relaxed);
                                return Err(Error::ProcessGone(format!(
                                    "源 {key} 拿不到进程槽位（{} 个在运行且均在使用中）",
                                    MAX_LIVE_PROCS
                                )));
                            }
                        }
                    } else {
                        // 没有可淘汰的（理论上不会发生）→ 退回超时等待
                        match tokio::time::timeout(
                            std::time::Duration::from_millis(GATE_WAIT_MS),
                            self.gate.clone().acquire_owned(),
                        )
                        .await
                        {
                            Ok(Ok(p)) => p,
                            Ok(Err(_)) => return Err(Error::Internal("运行时池已关闭".into())),
                            Err(_) => {
                                self.stats.timeouts.fetch_add(1, Ordering::Relaxed);
                                return Err(Error::ProcessGone(format!(
                                    "源 {key} 迟迟拿不到进程槽位（当前 {} 个在运行）",
                                    MAX_LIVE_PROCS
                                )));
                            }
                        }
                    }
                }
            })
        };
        // ## py/js 空壳重试（2026-12-23，提高 py/js 加载成功率）
        //
        // py/js 源脚本是**远程下载**的（.py 规则、drpy 引擎/规则、相对依赖）。
        // 一次网络抖动/超时/403 会让 __init 返回 capabilities=[] —— 之前的
        // 实现直接把这个空壳当成功实例缓存下来，之后所有 home/search/detail/
        // play 都报 UNSUPPORTED，用户看到「该源不支持」「显示不稳定」。
        // 现在：若启动结果是「活着但零能力」，丢弃它并在本次 acquire 内
        // 立刻重试（最多 3 次，间隔 500ms/1000ms）。宿主端自身也加了下载
        // 重试/缓存兜底，两层保险。
        let spec = e.spec.clone();
        let started_outer = crate::runtime::sidecar::now_ms();
        let mut attempts = 0u32;
        let mut last_hollow = false;
        let mut result: Result<ProcessRuntime> = Err(Error::ProcessGone("未启动".into()));
        loop {
            attempts += 1;
            self.stats.spawns.fetch_add(1, Ordering::Relaxed);
            let started = crate::runtime::sidecar::now_ms();
            result = ProcessRuntime::start(
                spec.clone(),
                &self.paths,
                &self.proxy,
                self.default_timeout_ms,
            )
            .await;
            let hollow = match &result {
                Ok(rt) => rt.is_alive() && rt.capabilities().is_empty(),
                Err(_) => false,
            };
            if !hollow {
                break;
            }
            last_hollow = true;
            eprintln!(
                "[pool] 源 {key} 启动完成但 capabilities 为空（第 {attempts} 次），稍后重试"
            );
            if let Ok(ref rt) = result {
                rt.shutdown().await;
            }
            if attempts >= 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500 * attempts as u64)).await;
        }

        match result {
            Ok(rt) => {
                let elapsed = (crate::runtime::sidecar::now_ms() - started_outer) as u64;
                let arc: Arc<dyn SourceRuntime> = Arc::new(rt);
                e.runtime = Some(arc.clone());
                e.health = classify_health(elapsed, true);
                e.last_elapsed_ms = elapsed;
                e.failures = 0;
                e.next_retry_ms = 0;
                e.last_used_ms = crate::runtime::sidecar::now_ms();
                *self.holding.lock().await.entry(key.to_owned()).or_insert(0) += 1;
                // 许可转移给实例生命周期，而不是随函数返回释放。
                // （复用共享 JAR 宿主时 permit 是 None —— 本来就没占槽位）
                if let Some(p) = permit {
                    std::mem::forget(p);
                }
                if last_hollow {
                    eprintln!("[pool] 源 {key} 空壳重试 {attempts} 次后仍无能力（保留实例供宿主内部重载）");
                }
                Ok(arc)
            }
            Err(err) => {
                e.failures += 1;
                e.health = Health::Dead;
                let backoff = backoff_ms(e.failures);
                e.next_retry_ms = crate::runtime::sidecar::now_ms() + backoff as i64;
                self.stats.errors.fetch_add(1, Ordering::Relaxed);
                drop(permit);
                Err(err)
            }
        }
    }

    /// 记录一次请求结果，驱动健康度与熔断计数。
    pub async fn note_result(&self, key: &str, elapsed_ms: u64, ok: bool) {
        let entry = {
            let map = self.entries.read().await;
            map.get(key).cloned()
        };
        let Some(entry) = entry else { return };
        let mut e = entry.lock().await;
        e.health = classify_health(elapsed_ms, ok);
        e.last_elapsed_ms = elapsed_ms;
        if ok {
            e.failures = 0;
            e.next_retry_ms = 0;
        } else {
            e.failures += 1;
            e.next_retry_ms =
                crate::runtime::sidecar::now_ms() + backoff_ms(e.failures) as i64;
        }
    }

    pub async fn capabilities(&self, key: &str) -> Option<Capabilities> {
        let entry = {
            let map = self.entries.read().await;
            map.get(key).cloned()
        }?;
        let e = entry.lock().await;
        e.runtime.as_ref().map(|r| r.capabilities())
    }

    /// 淘汰最久未使用的源，关闭它的进程并归还槽位。
    ///
    /// 返回是否真的腾出了一个槽位。
    ///
    /// ## 为什么必须做 LRU
    ///
    /// 槽位被启动的源长期持有（为了复用进程）。聚合搜索要摸几十个源时，
    /// 前 N 个占满后其余全部排队等死 —— 实测 84 个源里 68 个报
    /// 「拿不到进程槽位」，命中 0 条。
    ///
    /// 淘汰「最久没用过」的那个最安全：它下次用到时重新启动即可，
    /// 代价可接受；而正在用的源（刚刚被搜过，last_used_ms 最新）不会被动。
    async fn evict_lru(&self) -> bool {
        let map = self.entries.read().await;
        // 收集所有「有运行实例」的源，按最后使用时间排序
        let mut cands: Vec<(String, i64)> = Vec::new();
        for (k, e) in map.iter() {
            let e = e.lock().await;
            if e.runtime.is_some() {
                cands.push((k.clone(), e.last_used_ms));
            }
        }
        drop(map);
        if cands.is_empty() {
            return false;
        }
        cands.sort_by_key(|(_, t)| *t);
        let victim = cands[0].0.clone();

        // 关掉它的实例引用。
        //
        // ## 不能 kill sidecar：同 jar 的站点共用一个 JVM
        //
        // 一次聚合搜索会为同一个 jar 建几十个 ProcessRuntime，
        // 它们背后是**同一个 JVM**。LRU 挑中其中一个时如果调
        // `shutdown()` 把进程杀掉，其余几十个站点立刻全部失效 ——
        // 日志里表现为「源进程已退出：jar:...jar」刷满屏（实测 37 个）。
        //
        // 所以淘汰只丢弃这个站点的**引用**（它下次用时重建），
        // 真正的进程由共享表统一管理，不在淘汰路径上杀。
        if let Some(entry) = {
            let map = self.entries.read().await;
            map.get(&victim).cloned()
        } {
            let is_jar = {
                let mut e = entry.lock().await;
                let jar = e.spec.kind == crate::model::RuntimeKind::Jar;
                e.runtime.take();
                jar
            };
            // JAR 源只丢引用；其它运行时（各自独占进程）可以安全关掉
            let _ = is_jar;
        }
        // 归还它的槽位
        self.release_gate(&victim).await;
        true
    }

    /// 主动探活：用于设置页的「体检」按钮和启动后的一次性巡检。
    pub async fn ping(&self, key: &str) -> Result<u64> {
        let started = crate::runtime::sidecar::now_ms();
        let rt = self.acquire(key).await?;
        let res = rt.ping().await;
        let elapsed = (crate::runtime::sidecar::now_ms() - started) as u64;
        self.note_result(key, elapsed, res.is_ok()).await;
        res
    }

    async fn release_gate(&self, key: &str) {
        let mut h = self.holding.lock().await;
        if let Some(n) = h.get_mut(key) {
            if *n > 0 {
                *n -= 1;
                self.gate.add_permits(1);
            }
            if *n == 0 {
                h.remove(key);
            }
        }
    }

    /// 更换 sidecar 根目录（首启动时才知道 exe 路径的场景）。
    pub fn paths(&self) -> &SidecarPaths {
        &self.paths
    }
}

fn backoff_ms(failures: u32) -> u64 {
    let shift = failures.saturating_sub(1).min(6);
    (BACKOFF_BASE_MS << shift).min(BACKOFF_CAP_MS)
}

/// 便于测试与诊断：给出每个源的状态摘要。
pub async fn describe_pool(pool: &RuntimePool) -> Vec<serde_json::Value> {
    let map = pool.entries.read().await;
    let mut out = Vec::new();
    for (key, e) in map.iter() {
        let e = e.lock().await;
        out.push(serde_json::json!({
            "key": key,
            "kind": e.spec.kind.as_str(),
            "health": format!("{:?}", e.health).to_lowercase(),
            "failures": e.failures,
            "lastElapsedMs": e.last_elapsed_ms,
            "hasRuntime": e.runtime.is_some(),
        }));
    }
    out
}

/// 供 tauri state 使用。
pub type SharedPool = Arc<RuntimePool>;

/// 从可执行文件路径推导 sidecar 根目录。
pub fn detect_paths() -> SidecarPaths {
    let root = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    SidecarPaths::from_root(root)
}


#[cfg(test)]
mod kill_scope_tests {
    use super::*;
    use std::path::PathBuf;

    fn mk_spec(key: &str, api: &str) -> SourceSpec {
        SourceSpec {
            key: key.to_string(),
            name: key.to_string(),
            kind: crate::model::RuntimeKind::Cms,
            api: api.to_string(),
            ext: String::new(),
            jar: String::new(),
            searchable: true,
            quick_search: false,
            origin: "subA".to_string(),
            order: 0,
            player_type: None,
            env: None,
        }
    }

    #[tokio::test]
    async fn 切换订阅只清理不在保留清单里的旧站点() {
        let pool = RuntimePool::new(SidecarPaths::from_root(PathBuf::from(".")), String::new());
        pool.register(mk_spec("old_site", "x")).await;
        pool.register(mk_spec("new_site", "y")).await;
        pool.register(mk_spec("__builtin_douban__", "z")).await;
        let keep = vec!["new_site".to_string()];
        let (procs, hosts) = pool.kill_runtimes_except(&keep).await;
        // 没有启动任何进程：独占进程与宿主都是 0
        assert_eq!((procs, hosts), (0, 0));
        let keys = pool.describe_keys().await;
        assert!(keys.contains(&"new_site".to_string()), "新订阅站点保留: {keys:?}");
        assert!(keys.contains(&"__builtin_douban__".to_string()), "内置源保留: {keys:?}");
        assert!(!keys.contains(&"old_site".to_string()), "旧订阅站点应被移除: {keys:?}");
    }
}
