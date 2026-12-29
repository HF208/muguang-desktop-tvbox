//! 进程外运行时：py / drpy / jar 三种 sidecar 的统一实现。
//! 三者协议完全一致，差异只在「怎么把程序拉起来」。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::model::{Detail, Item, PlayUrl, RuntimeKind, SourceSpec};
use crate::runtime::sidecar::{now_ms, Sidecar, DEFAULT_TIMEOUT_MS, INIT_TIMEOUT_MS};
use crate::runtime::{Capabilities, SourceRuntime};

/// sidecar 可执行文件与脚本的位置。全部相对「可执行文件所在目录」解析，
/// 这样便携版和安装版都能工作。
#[derive(Debug, Clone)]
pub struct SidecarPaths {
    pub root: PathBuf,
    pub python_exe: PathBuf,
    pub python_host: PathBuf,
    pub node_exe: PathBuf,
    pub drpy_host: PathBuf,
    pub java_exe: PathBuf,
    pub java_host: PathBuf,
    pub work_dir: PathBuf,
}

impl SidecarPaths {
    /// 从一个基准目录（通常是 exe 所在目录）推导所有路径。
    /// 打包后布局：
    /// ```text
    /// 暮光.exe
    /// sidecars/python-host/main.py
    /// sidecars/drpy-host/index.mjs
    /// sidecars/java-host/mediahub-host.jar
    /// runtime/python/python.exe        (embeddable, 可选)
    /// runtime/jre/bin/java.exe         (jlink 裁出的 JRE, 可选)
    /// runtime/node/node.exe            (可选)
    /// ```
    pub fn from_root(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_path_buf();
        let runtime = root.join("runtime");
        let sidecars = root.join("sidecars");

        let pick = |bundled: PathBuf, fallback: PathBuf| -> PathBuf {
            if bundled.exists() {
                bundled
            } else {
                fallback
            }
        };

        SidecarPaths {
            python_exe: pick(runtime.join("python").join("python.exe"), PathBuf::from("python")),
            python_host: sidecars.join("python-host").join("main.py"),
            node_exe: pick(runtime.join("node").join("node.exe"), PathBuf::from("node")),
            drpy_host: sidecars.join("drpy-host").join("index.mjs"),
            java_exe: pick(runtime.join("jre").join("bin").join("java.exe"), PathBuf::from("java")),
            java_host: sidecars.join("java-host").join("mediahub-host.jar"),
            work_dir: runtime.join("work"),
            root,
        }
    }
}

/// 一个进程外源实例。
pub struct ProcessRuntime {
    spec: SourceSpec,
    sidecar: Arc<Sidecar>,
    caps: Capabilities,
    timeout_ms: u64,
    /// JAR 源专属：所属共享 JVM 的并发闸门。
    ///
    /// 每次业务调用都要先拿一个许可，避免几十个站点同时压同一个 JVM
    /// （实测会让源抛 StackOverflowError / 大面积超时）。
    host_gate: Option<Arc<tokio::sync::Semaphore>>,
    /// JAR 源专属：所属共享 JVM 的「最后使用时刻」。
    ///
    /// ## 为什么必须在这里刷新（对齐 WinBox）
    ///
    /// WinBox 的 `SpiderProcPool.dispatch()` 在**每次请求发出时**就写
    /// `proc.lastUsed = Date.now()`，收到响应再写一次。
    ///
    /// 我们原来只在 `shared_jar_host()`（= `pool.acquire` 时）`touch()`，
    /// 业务调用（home/detail/play）**从不刷新**。后果很严重：
    /// 池里缓存了 runtime 之后，`acquire` 走的是「已有实例可复用」快路径、
    /// 根本不再碰 `shared_jar_host`，于是 `last_used_ms` 停留在**创建时刻**，
    /// 60 秒后空闲回收照样把**正在使用**的 JVM 杀掉 ——
    /// 用户表现就是「刚搜完、点进详情就报『源进程已退出』」。
    host_last_used: Option<Arc<std::sync::atomic::AtomicI64>>,
    /// 该 JVM **实际绑定**的宿主代理端口（serve 信封里的 `pp`）。0 = 未知。
    ///
    /// ## 为什么必须记这个（WinBox 实证，直接决定网盘能不能播）
    ///
    /// 启动参数里写死 `-Dtvbox.proxy.port=9978`，但**只有第一个 JVM 能绑上**
    /// 9978；后起的 JVM 绑定失败会退化到随机临时端口（实测 45336 这种）。
    ///
    /// 而网盘源的 `playerContent` 返回的地址是**按配置拼的**：
    ///
    /// ```text
    /// http://127.0.0.1:9978/proxy?do=pan&site=quark&shareId=…&fileId=…
    /// ```
    ///
    /// 如果这次请求其实是由**第二个 JVM**（临时端口）处理的，这个 9978
    /// 就指向了**另一个 JVM** —— 里面根本没有这次分享的 `shareid`/`BDCLND`
    /// 会话状态，取流必然失败。表现就是「详情能打开，点播放没反应」。
    ///
    /// WinBox 的做法（2026-10-09）是：从信封读 `pp`，把播放地址里的端口
    /// **改写成这一只 JVM 的实际端口**，保证「谁服务的详情，就由谁供流」。
    /// 这里照做。
    proxy_port: Arc<std::sync::atomic::AtomicU32>,
    /// 这个实例是否**成功响应过至少一次**。
    ///
    /// ## 为什么需要
    ///
    /// 部分源的首次调用要付出一次性的重成本：嗷呜（`csp_*Amns` 系列）
    /// 的核心实现在加密包 `aowunnn.amns` 里，要先经 unidbg 模拟 ARM
    /// 完成 AES 解密才能拿到蜘蛛类 —— 实测冷启动 16~22 秒。
    ///
    /// 而 `DEFAULT_TIMEOUT_MS` 是 20 秒，恰好卡在这个区间：
    /// - 没成功过 → 首次就超时 → 记为一次「宿主机超时」；
    /// - 连超 3 次 → `restart_jar_host` 把整个 JVM 杀掉重建；
    /// - 重建后又得付一次 16~22 秒冷启动 → 再次超时……
    ///
    /// 于是形成死循环，用户看到的是「嗷呜怎么点都加载不出来」，
    /// 而它其实完全能用（只要给够第一次的时间）。
    ///
    /// 现在用这个标志把「冷启动慢」和「JVM 真坏了」区分开：
    /// 还没成功过时不计入熔断，并给足更长的首发预算。
    warmed: std::sync::atomic::AtomicBool,
    /// 该实例所属共享 JAR 宿主的 key（= 本地 jar 路径）。非 JAR 源为 None。
    /// 切换订阅时据此判断某个运行时是否属于旧订阅：旧订阅站点独占的 py/js
    /// 进程可直接杀，旧订阅用过的 JAR 宿主（键不在新订阅的 jar 集合里）也杀。
    jar_host_key: Option<String>,
    /// 这个 jar 是否带 Guard 加密壳（fish 壳）。
    ///
    /// ## 为什么要单独记
    ///
    /// Guard 壳的核心逻辑是 ARM `.so`，靠 unidbg/dynarmic **模拟执行**
    /// 解密，一次 `__warm__` 实测要 30 秒以上。普通源 20 秒预算对它们
    /// 刚够解密、来不及干活，于是「超时 → 判坏 → 重启 → 再解密 30 秒
    /// → 再超时」，实测同一个 jar 被启动了 **64 次**，整机被拖垮。
    ///
    /// 有这个标记就能给它们单独放宽预算（见 `invoke` 里的 `guard_mult`）。
    has_guard_shell: bool,
}

/// ## 共享 JAR 宿主（一个 jar 只起一个 JVM）
///
/// 同一个订阅里的 84 个 `csp_*` 站点**共用同一个 spider.jar**。
/// SpiderRunner 内部本来就按「类名 + ext」缓存蜘蛛实例，
/// 所以**一个 JVM 足以服务全部站点**。
///
/// 但原来的实现给每个站点各起一个 JVM：84 个站点 = 84 个 JVM，
/// 每个占 40~120MB、冷启动 2~10 秒。进程池只有 16 个槽位，
/// 于是 64 个源全部「未轮到」，搜索永远 0 条 ——
/// 用户反复看到「所有订阅都搜不到」，其实是被自己的架构拖死的。
///
/// 这里按 jar 路径缓存宿主：同 jar 的所有站点复用同一个 sidecar，
/// JVM 数量从「站点数」降到「jar 数」（潇洒 84 → 1）。
static JAR_HOSTS: std::sync::OnceLock<
    tokio::sync::Mutex<std::collections::HashMap<String, SharedHost>>,
> = std::sync::OnceLock::new();

/// 一个共享宿主 + 它的并发闸门。
pub struct SharedHost {
    pub sidecar: Arc<Sidecar>,
    /// 允许同时在飞的请求数。
    ///
    /// ## 为什么必须限流
    ///
    /// SpiderRunner 内部虽然有 WORKERS 线程池，但同一个 JVM 同时处理
    /// 几十个站点的搜索会把它压垮 —— 实测 84 个站点同时打进去时：
    /// - 6 个源抛 `StackOverflowError`
    /// - 5 个源 8 秒超时
    /// 而限流后（每次只放 6 个）这些错误消失。
    ///
    /// 每个 JVM 4 路：既不让 JVM 饱和，又能吃掉大部分并发。
    pub gate: Arc<tokio::sync::Semaphore>,
    /// 最后一次被使用的时刻（Unix 毫秒）。
    ///
    /// ## 为什么需要它
    ///
    /// 共享 JVM 是 `kill_on_drop = false` 的，**没有任何机制让它退出**：
    /// 一开机预热就拉起几个，之后一直常驻。
    /// 实测 7 个 JVM 合计 2.7GB 挂着不释放，用户反馈「装上以后很卡」。
    ///
    /// 记录使用时刻，配合 `sweep_idle_hosts()` 在空闲超时后关掉它们。
    pub last_used_ms: Arc<std::sync::atomic::AtomicI64>,
    /// 全局 JVM 并发上限的许可。
    ///
    /// ## 为什么把许可放在这里而不是 `shared_jar_host` 的局部变量
    ///
    /// `SharedHost` 是**缓存复用**的：同一个 jar 只启一次 JVM，之后所有
    /// 站点共享它。如果许可随函数返回就释放，那「上限」只在启动的那一
    /// 瞬间生效，多个 JVM 依然会同时存在。
    ///
    /// 所以许可跟着宿主走：宿主活着 = 占着名额；宿主被空闲回收
    /// （`sweep_idle_hosts` 里 `map.remove` 后 drop 掉 `SharedHost`）
    /// = 名额自动归还。
    /// 用 `OwnedSemaphorePermit` 就不用管手动 release。
    pub _jvm_permit: Option<Arc<tokio::sync::OwnedSemaphorePermit>>,
}

impl SharedHost {
    /// 标记这个宿主刚被用过。
    pub fn touch(&self) {
        self.last_used_ms
            .store(now_ms(), std::sync::atomic::Ordering::Relaxed);
    }
}

/// 每个共享 JVM 的并发上限。
///
/// ## 对齐 WinBox：用满 SpiderRunner 的线程池
///
/// SpiderRunner 内部是 `newFixedThreadPool(24)`。WinBox 的做法是
/// **一次性把几十个源的请求全丢进去**，让那 24 个线程自己排队处理 ——
/// 84 个源只需 84/24 ≈ 3.5 轮，实测 7~8 秒出结果。
///
/// 我之前把这里压到 6（误以为是它导致 ArrayStoreException），
/// 结果是 84/6 = 14 轮、28 秒 —— **白白慢了 4 倍**。
/// 而那个异常其实来自个别源自身的 bug（与并发无关，
/// 那几个源单独调用也照样报错）。
///
/// 现在用 24：与线程池 1:1，既不浪费也不超配。
const PER_HOST_CONCURRENCY: usize = 24;

fn jar_hosts() -> &'static tokio::sync::Mutex<std::collections::HashMap<String, SharedHost>> {
    JAR_HOSTS.get_or_init(|| tokio::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 正在播放的网盘流计数（>0 时禁止空闲回收 JVM）。
///
/// ## 为什么需要它
///
/// 网盘类源（`PanWebShare` / `PanWebShareHJ` / `AmsPan` 等）的
/// `playerContent` 返回的是**源 JVM 内部自建代理**的地址：
///
/// ```text
/// http://127.0.0.1:9978/proxy?do=pan&site=quark&shareId=…&fileId=…
/// ```
///
/// 播放期间播放器只跟这个 9978 端口打交道，**不会再有业务调用打到源**，
/// 于是共享 JVM 的 `last_used_ms` 不再刷新。而空闲回收阈值是 60 秒
/// （见 `IDLE_EVICT_MS`），一集剧动辄几十分钟 —— JVM 会在播放中途被回收，
/// 代理端口随之消失，表现为「看一会儿突然卡死/断流」。
///
/// 所以这里维护一个「有网盘流在播」的计数：>0 时 `sweep_idle_hosts`
/// 直接不做任何回收。流结束、或超过安全上限（`PIN_TIMEOUT_MS`，
/// 防止异常路径忘记释放导致 JVM 永远不回收）后自动归零。
static PAN_STREAM_PINS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// 单个网盘流占用的最长保护时间。
///
/// 超过它就强制不再计数 —— 否则一旦前端异常退出（崩溃、强杀、切页
/// 没走清理），计数永远不归零，JVM 再也不会被回收，又回到
/// 「装上以后很卡」的老问题。
const PIN_TIMEOUT_MS: i64 = 4 * 60 * 60 * 1000;

/// 记录最近一次「网盘流保活」的时刻，用于自愈式清零。
static PAN_PIN_LAST_MS: std::sync::atomic::AtomicI64 =
    std::sync::atomic::AtomicI64::new(0);

/// 开始一个网盘流播放：期间禁止空闲回收。
pub fn pin_pan_stream() {
    PAN_PIN_LAST_MS.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
    PAN_STREAM_PINS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// 结束一个网盘流播放。
pub fn unpin_pan_stream() {
    // 饱和减：前端可能重复释放，不能减成负数
    let _ = PAN_STREAM_PINS.fetch_update(
        std::sync::atomic::Ordering::Relaxed,
        std::sync::atomic::Ordering::Relaxed,
        |n| Some(n.saturating_sub(1)),
    );
    // ★ 故意**不**清时间戳：保护窗口是「最后一次网盘请求后 5 分钟」。
    //   若在这里清掉，播放器两个 Range 之间的空隙就会立刻解保护，
    //   空闲回收照样会把 JVM 收走。真正的解除靠 PAN_GRACE_MS 自然过期。
}

/// 网盘流「静默多久后视为已结束」。
///
/// ## 为什么不用「计数归零」判定
///
/// 播放器对一个大文件会发**大量短命的 Range 请求**（拖动、预读、
/// 分段）。用「有请求在飞」的计数判定，两个请求之间的空隙计数就是 0，
/// 而空闲回收每 20 秒扫一次 —— 恰好落在空隙里就会把 JVM 回收掉，
/// 下一次 Range 直接 500。实测这种「看几分钟断一次」最让人抓狂。
///
/// 改成时间窗：每次网盘请求刷新时间戳，**最后一次请求后 5 分钟内
/// 都不回收**。暂停、缓冲、拖动停顿都覆盖得住；真正不看了，
/// 5 分钟后自然回到空闲回收流程。
const PAN_GRACE_MS: i64 = 5 * 60 * 1000;

/// 当前是否有网盘流在播（时间窗判定，含超时自愈）。
fn pan_stream_pinned() -> bool {
    let last = PAN_PIN_LAST_MS.load(std::sync::atomic::Ordering::Relaxed);
    if last == 0 {
        return false;
    }
    let idle = now_ms() - last;
    if idle > PIN_TIMEOUT_MS {
        // 保护超时：强制清零，避免异常路径把 JVM 永久钉住
        PAN_STREAM_PINS.store(0, std::sync::atomic::Ordering::Relaxed);
        PAN_PIN_LAST_MS.store(0, std::sync::atomic::Ordering::Relaxed);
        return false;
    }
    // 计数只在诊断上有意义；保护窗口看时间戳
    idle <= PAN_GRACE_MS
}

/// 全局同时在跑的 JVM 数量上限。
///
/// ## 为什么必须有这个上限
///
/// JAR 源走「共享宿主」路径：**同一份 jar 的所有站点共用一个 JVM**，
/// 所以池里那套 py/js/drpy 的进程槽位（16 个）**管不到它们**。
/// 而聚合搜索会一次投几十个源进去，每个不同 jar 就是一个 JVM。
///
/// 实测：搜一个词启动了 **95 个 JVM**，整机卡死（可用内存只剩 0.5GB）。
///
/// ## 为什么是 6
///
/// 单个 JVM 实测常驻 300~600MB（`-Xmx640m` 上限，Guard 系解密后堆吃得更满）。
/// 6 个 ≈ 1.8~3.6GB，对 16GB 机器留足余量。
///
/// 不能更小：预热会占 1 个、搜索里的 jar 源（豆瓣/片单）也要名额，
/// 压到 2~3 会让「豆瓣和片单永远搜不到」。
/// 想放宽可以用环境变量 `MEDIAHUB_MAX_JVM` 调。
const MAX_LIVE_JVM_DEFAULT: usize = 6;

fn max_live_jvm() -> usize {
    std::env::var("MEDIAHUB_MAX_JVM")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(MAX_LIVE_JVM_DEFAULT)
}

/// 全局 JVM 闸门（启动新宿主前必须先拿到许可）。
fn jvm_gate() -> &'static Arc<tokio::sync::Semaphore> {
    static G: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    G.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(max_live_jvm())))
}

/// 取（或启动）某个 jar 对应的共享 sidecar。
async fn shared_jar_host(
    jar_key: &str,
    program: &std::path::Path,
    args: &[String],
    extra_env: &[(&str, String)],
    timeout_ms: u64,
) -> Result<SharedHost> {
    // ## 先抢全局许可，**再**拿 map 锁
    //
    // 顺序很关键：如果像原来那样先 `jar_hosts().lock()` 再等信号量，
    // 那么拿不到许可的任务会**持着锁**干等（最长 `timeout_ms`），
    // 其他所有 jar 的请求全被堵在锁上 —— 既是死锁风险，也让
    // 「上限」形同虚设（排队者一旦拿到许可立刻建 JVM，加上原本的
    // 那批，实际存活数会明显超过上限）。
    //
    // 正确做法：
    //   1. 先看缓存里有没有活的宿主（**短锁**，立刻释放）；
    //   2. 没有才去等许可；
    //   3. 拿到许可后再拿锁，二次确认没人抢先建过。
    {
        let map = jar_hosts().lock().await;
        if let Some(h) = map.get(jar_key) {
            if h.sidecar.is_alive() {
                h.touch();
                return Ok(SharedHost {
                    sidecar: h.sidecar.clone(),
                    gate: h.gate.clone(),
                    last_used_ms: h.last_used_ms.clone(),
                    _jvm_permit: None,
                });
            }
        }
    }

    // ## 启动新 JVM 前先抢全局许可
    //
    // 许可要跟着宿主生命周期走（存进 `SharedHost`），不能只做局部变量：
    // 局部变量一返回就释放，上限只在启动那一瞬间生效。
    //
    // ★ 这里**不排队等待**：用户明确要求「不要靠增加搜索时间来换覆盖率」。
    //   排队会让整轮搜索拖到几十秒，而机器内存也扛不住几十个 JVM 同时起。
    //   真正的解法在 aggregate.rs —— 让每个 jar 的源**集中在一批**里发起，
    //   使被跳过的源在**同一轮内换个批次**就能拿到名额（见那里的注释）。
    let permit = match jvm_gate().clone().try_acquire_owned() {
        Ok(p) => p,
        Err(_) => {
            return Err(Error::Spawn(format!(
                "JVM 已达并发上限（{} 个），本轮跳过",
                max_live_jvm()
            )))
        }
    };

    let mut map = jar_hosts().lock().await;
    // 二次确认：等许可期间可能已有别的请求把宿主建好了
    if let Some(h) = map.get(jar_key) {
        if h.sidecar.is_alive() {
            h.touch();
            // permit 在这里被 drop，名额归还
            return Ok(SharedHost {
                sidecar: h.sidecar.clone(),
                gate: h.gate.clone(),
                last_used_ms: h.last_used_ms.clone(),
                _jvm_permit: None,
            });
        }
        map.remove(jar_key);
    }
    let sidecar = Sidecar::spawn_opts(
        format!("jar:{}", jar_key),
        program.to_string_lossy().as_ref(),
        args,
        extra_env,
        timeout_ms,
        // 共享宿主不被单个站点的 drop 牵连
        false,
    )
    .await?;
    let host = SharedHost {
        sidecar: sidecar.clone(),
        gate: Arc::new(tokio::sync::Semaphore::new(PER_HOST_CONCURRENCY)),
        last_used_ms: Arc::new(std::sync::atomic::AtomicI64::new(now_ms())),
        _jvm_permit: Some(Arc::new(permit)),
    };
    map.insert(
        jar_key.to_string(),
        SharedHost {
            sidecar,
            gate: host.gate.clone(),
            last_used_ms: host.last_used_ms.clone(),
            // **必须把许可也存进 map**，否则函数返回时 permit 被 drop、
            // 名额立刻归还，上限就形同虚设。
            _jvm_permit: host._jvm_permit.clone(),
        },
    );
    Ok(host)
}

/// 空闲多久后关掉共享 JVM。
///
/// ## 取值依据
///
/// - 太短（如 60s）：用户看完一集回到搜索，JVM 已退出，又要付
///   2~10 秒冷启动，体验倒退。
/// - 太长（如 30min）：低配机上几个 JVM 挂一小时，用户一直在忍卡顿。
///
/// 5 分钟是折中：一次连续使用（搜索 → 看详情 → 播放）通常在 5 分钟内，
/// 中间不会误杀；而闲置 5 分钟后释放，2.7GB 内存能还给系统。
// ★ 2026-12-19：5 分钟 → 60 秒是上一轮为「内存不释放」加的，但那一轮
// 漏了一个致命点：池里缓存的 runtime 走 acquire 快路径、不刷新使用时间，
// 于是**正在用的 JVM 也会在 60 秒后被回收**，用户点详情直接报
// 「源进程已退出：管道正在被关闭」。现在 `invoke` 每次业务调用都刷新
// `last_used_ms`，并且回收时保留最近使用的 KEEP_HOT 个热进程，
// 所以阈值可以放宽到 3 分钟：既能扛住「搜索 → 看详情 → 回来再搜」的
// 停顿，又不会让闲置 JVM 长期占内存。
const IDLE_EVICT_MS: i64 = 3 * 60 * 1000;

/// 关掉空闲超时的共享 JVM，返回关掉的数量。
///
/// ## 为什么必须有这个
///
/// 共享 JVM 是 `kill_on_drop = false` 启动的 —— 设计上是「不被单个站点
/// 的 drop 牵连」，但也意味着**没有任何路径会让它退出**。
/// 实测开机预热后 7 个 JVM 常驻 2.7GB，一直挂到程序关闭；
/// 8GB 机器直接进入换页，用户感受是「装上以后很卡」。
///
/// ## 为什么可以安全关
///
/// 判据是「空闲」：`last_used_ms` 超过阈值才动。
/// 正在被使用的宿主每发起一次请求都会 `touch()` 刷新，
/// 所以不会出现「正在搜索时 JVM 被杀」。
///
/// 关掉后下次用到会重新拉起（`shared_jar_host` 里已有
/// `is_alive()` 检查 + 重建逻辑）。
pub async fn sweep_idle_hosts() -> usize {
    // ★ 有网盘流在播时**一律不回收**：播放器只连源 JVM 的 9978 代理，
    //   不会再产生业务调用，last_used_ms 不会刷新。若照常按 60 秒空闲
    //   回收，JVM 会在播放中途消失 → 断流/卡死。见 PAN_STREAM_PINS 注释。
    if pan_stream_pinned() {
        return 0;
    }
    let now = now_ms();

    /**
     * ## 保留「热进程」：最近用过的 KEEP_HOT 个 JVM 永不回收
     *
     * 这是对齐 WinBox `SpiderProcPool.reclaim()` 的关键修正。
     *
     * WinBox 的回收条件是：
     *
     * ```js
     * procs.filter(p => ... && procs.length > 1 && now - p.lastUsed > IDLE_RECLAIM_MS)
     * // 保留组内最近使用的那一个（并行期的其它进程回收）
     * ```
     *
     * 即「**同 key 只保留 1 个热进程**，只回收并行期产生的冗余」。
     * 换句话说：唯一那个进程**永远不会因为空闲被杀**。
     *
     * 我们原来的实现没有任何保底，`last_used_ms` 一超时就把宿主全杀。
     * 而池里缓存了 runtime 之后 `acquire` 走「复用」快路径、不再刷新
     * 使用时间 —— 于是**正在使用的 JVM 也会在 60 秒后被回收**，
     * 用户表现就是「刚搜完、点进详情就报『源进程已退出：管道正在被关闭』」。
     *
     * 现在按「最近使用时间」排序，保留最新的 KEEP_HOT 个（覆盖用户
     * 常驻的当前订阅 + 刚点开的另一订阅），其余空闲超时的才回收。
     */
    const KEEP_HOT: usize = 2;

    // 先挑出候选（拿锁时间尽量短）：只取「空闲超时」的，并按最近使用时间降序
    let (victims, kept): (Vec<String>, Vec<String>) = {
        let map = jar_hosts().lock().await;
        let mut idle: Vec<(String, i64)> = map
            .iter()
            .filter(|(_, h)| {
                now - h.last_used_ms.load(std::sync::atomic::Ordering::Relaxed) > IDLE_EVICT_MS
            })
            .map(|(k, h)| {
                (
                    k.clone(),
                    h.last_used_ms.load(std::sync::atomic::Ordering::Relaxed),
                )
            })
            .collect();
        idle.sort_by(|a, b| b.1.cmp(&a.1)); // 最近用的在前
        let victims: Vec<String> = idle.iter().skip(KEEP_HOT).map(|(k, _)| k.clone()).collect();
        let kept: Vec<String> = idle.iter().take(KEEP_HOT).map(|(k, _)| k.clone()).collect();
        (victims, kept)
    };
    if !kept.is_empty() {
        eprintln!(
            "[pool] 空闲回收：保留 {} 个热 JVM，本轮回收 {} 个",
            kept.len(),
            victims.len()
        );
    }

    let mut n = 0usize;
    for key in victims {
        // 二次确认：真正删除前再检查一次是否刚好被用上
        let host = {
            let mut map = jar_hosts().lock().await;
            match map.get(&key) {
                Some(h)
                    if now - h.last_used_ms.load(std::sync::atomic::Ordering::Relaxed)
                        > IDLE_EVICT_MS =>
                {
                    map.remove(&key)
                }
                _ => None,
            }
        };
        if let Some(h) = host {
            h.sidecar.kill().await;
            n += 1;
        }
    }
    n
}

/// 启动后台空闲回收任务（在应用启动时调用一次）。
///
/// 每 60 秒扫一次。间隔取得比 `IDLE_EVICT_MS` 小两个数量级，
/// 保证超时后一分钟内就会被收回，不会一直挂着。
pub fn spawn_idle_reaper() {
    tauri::async_runtime::spawn(async move {
        loop {
            // ★ 2026-12-19：扫描间隔 60s → 20s，配合 60s 空闲阈值尽快回收 JVM，
            // 避免几个常驻 JVM 长期占着 1~2GB 内存让整机换页卡顿。
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            let n = sweep_idle_hosts().await;
            if n > 0 {
                // 只在真的回收了才打日志，避免每分钟刷屏
                eprintln!("[pool] 已回收 {n} 个空闲 JVM");
            }
        }
    });
}

/// 该 jar 是否已有活着的共享宿主。
pub async fn jar_host_alive(jar_key: &str) -> bool {
    let map = jar_hosts().lock().await;
    map.get(jar_key).map(|h| h.sidecar.is_alive()).unwrap_or(false)
}

/// 某个共享宿主的「健康度」统计：连续超时次数。
///
/// ## 为什么需要它
///
/// SpiderRunner 是有状态的 JVM。当一个源在内部卡住（死循环、
/// 无限重试、线程池被占），这个 JVM 会**持续变慢**，
/// 而且不会自愈。实测同一个关键词连搜 6 次，命中数
/// 304 → 181 → 145 → 49 → 122 → **2**，越来越差；
/// 用户看到的就是「搜索不稳定」。
///
/// 对策：统计连续超时，超过阈值就把整个 JVM 重启，
/// 让蜘蛛实例池和线程池回到干净状态。
static HOST_TIMEOUTS: std::sync::OnceLock<
    tokio::sync::Mutex<std::collections::HashMap<String, u32>>,
> = std::sync::OnceLock::new();

fn host_timeouts() -> &'static tokio::sync::Mutex<std::collections::HashMap<String, u32>> {
    HOST_TIMEOUTS.get_or_init(|| tokio::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 记一次超时；返回是否该重启宿主。
pub async fn note_host_timeout(jar_key: &str, limit: u32) -> bool {
    let mut m = host_timeouts().lock().await;
    let c = m.entry(jar_key.to_string()).or_insert(0);
    *c += 1;
    *c >= limit
}

/// 记一次成功（清零连续超时计数）。
pub async fn note_host_ok(jar_key: &str) {
    let mut m = host_timeouts().lock().await;
    m.remove(jar_key);
}

/// 重启某个 jar 的共享宿主：杀掉旧 JVM，下次调度时重建。
pub async fn restart_jar_host(jar_key: &str) {
    let mut map = jar_hosts().lock().await;
    if let Some(h) = map.remove(jar_key) {
        h.sidecar.kill().await;
    }
    host_timeouts().lock().await.remove(jar_key);
}

/// 搜索开始前的**主动清理**：把所有共享宿主的连续超时计数清零，
/// 并**检查线程池是否已被卡死的源占满**，坏了就重启。
///
/// ## 崩溃机制（实测）
///
/// SpiderRunner 的 `WORKERS` 是 `newFixedThreadPool(24)`。
/// 一个源在内部死循环时线程**永不归还**；攒够 24 个之后：
/// - 进程活着（`is_alive()` 为 true）
/// - `__ping__` 照常响应（由主线程处理，不进 WORKERS）
/// - **所有业务请求永远排队** → 整次搜索 0 条、耗时打满
///
/// 这就是「302 → 302 → 0」暴跌的机制。光靠「连续超时计数」
/// 抓不住它（计数会被清零），必须**主动探活**。
pub async fn health_check_hosts() {
    // 先把跨轮的超时计数清掉（避免上一轮的残留影响判断）
    host_timeouts().lock().await.clear();

    // 收集所有宿主，逐个 ping
    let hosts: Vec<(String, Arc<Sidecar>)> = {
        let map = jar_hosts().lock().await;
        map.iter()
            .map(|(k, h)| (k.clone(), h.sidecar.clone()))
            .collect()
    };

    for (key, sc) in hosts {
        // 3 秒内 ping 不回 = 线程池或主线程都堵了，直接重启
        if !sc.ping_quick(3_000).await {
            restart_jar_host(&key).await;
        }
    }
}

/// 是否有任何共享宿主（用于判断要不要做清理）。
pub async fn has_jar_hosts() -> bool {
    !jar_hosts().lock().await.is_empty()
}

/// 把站点的 jar 引用规范化成「实际会被加载的本地路径」。
///
/// ## 为什么进程池也需要它
///
/// 池要判断「这个站点能不能复用同 jar 的共享 JVM」，判据是 jar 的身份。
/// 但 `spec.jar` 在启动流程里会被改写成**本地路径**（URL → 缓存文件 →
/// dex 转 jar），而池拿到的是**原始 URL** —— 两边算出的 key 不一样，
/// 于是池永远认为「还没宿主」，每个站点都去占一个新槽位，
/// 84 个站点就把槽位打满，后 64 个全部「未轮到」。
///
/// 这里把规范化逻辑抽出来，保证池和启动流程用同一个身份。
pub fn normalized_jar_key(spec: &SourceSpec, paths: &SidecarPaths) -> String {
    if spec.kind != crate::model::RuntimeKind::Jar || spec.jar.is_empty() {
        return spec.jar.clone();
    }
    // 与 start_in_mode 相同的推导：URL → 本地缓存路径
    local_jar_path(&spec.jar_url().to_string(), paths)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| spec.jar.clone())
}

impl ProcessRuntime {
    /// 拉起 sidecar 并完成 `__init` 握手。
    pub async fn start(
        spec: SourceSpec,
        paths: &SidecarPaths,
        proxy: &str,
        timeout_ms: u64,
    ) -> Result<Self> {
        let mode = spec.kind.as_str().to_owned();
        Self::start_in_mode(spec, paths, proxy, timeout_ms, &mode).await
    }

    /// 显式指定宿主模式。`mode` 会写进 `__init.config.mode`，
    /// 允许 Node 宿主同时承担 drpy 与 js 两种源的加载逻辑（复用同一可执行文件）。
    pub async fn start_in_mode(
        mut spec: SourceSpec,
        paths: &SidecarPaths,
        proxy: &str,
        timeout_ms: u64,
        mode: &str,
    ) -> Result<Self> {
        // ── JAR 源：先把 DEX 转成 JVM 能读的 jar ──
        //
        // spider.jar 实际是 Android DEX 格式（只有 classes.dex），
        // JVM 的 Class.forName 读不了。这里在启动 JVM 前完成转换。
        // 转换结果按「大小+时间戳」缓存，第二次起零成本。
        //
        // ★ shim 目录要带出这个分支，供后面启动 JVM 时注入 PATH ★
        let mut shim_dir: Option<PathBuf> = None;
        if spec.kind == crate::model::RuntimeKind::Jar && !spec.jar.is_empty() {
            let jvm_paths = crate::runtime::jarpipe::JvmPaths::from_root(&paths.root);
            let src = local_jar_path(&spec.jar_url().to_string(), paths);

            match src {
                Some(local) if local.exists() => {
                    // 准备 PATH 垫片（安卓源会 exec chmod）
                    //
                    // ★ 必须把返回目录注入子进程的 PATH ★
                    // 壳里的代码会 `Runtime.exec("chmod")`（安卓源普遍这么做，
                    // 用来给自己解压出来的 .so / Go 二进制加执行位）。Windows 上
                    // 没有 chmod，调用直接抛：
                    //   IOException: Cannot run program "chmod": CreateProcess error=2
                    // 嗷呜实测会连抛 3 次，每次都在关键初始化路径上，既拖慢加载，
                    // 也可能让后续步骤拿不到已就绪的二进制。垫片就是个返回 0 的
                    // .cmd，加上就好。
                    shim_dir = crate::runtime::jarpipe::ensure_shims(&jvm_paths.shim_dir).ok();
                    let need_convert = crate::runtime::jarpipe::is_dex_jar(&local).unwrap_or(false);
                    if need_convert {
                        match crate::runtime::jarpipe::convert_dex_to_jar(
                            &jvm_paths,
                            &local,
                            &crate::log::Logger::new(),
                        )
                        .await
                        {
                            Ok(converted) => {
                                spec.jar = converted.to_string_lossy().to_string();
                            }
                            Err(e) => {
                                return Err(Error::Internal(format!("JAR 源准备失败（{e}）")));
                            }
                        }
                    }
                    // 已是 JVM 格式：直接把本地路径交给 Java 宿主，
                    // 避免每次启动都走 URL → hash 的重算
                    else {
                        spec.jar = local.to_string_lossy().to_string();
                    }
                }
                _ => {
                    return Err(Error::NotFound(format!(
                        "JAR 尚未下载到本地：{}（查找路径 {:?}，root={:?}）。请先在设置页执行「准备 JAR 源」。",
                        spec.jar_url(),
                        src,
                        paths.root
                    )));
                }
            }
        }

        // work_dir 必须在 build_command 之前算好：JAR 源的 SpiderRunner
        // 需要它作为 tvbox.native.work / patch / spiderCacheDir
        //（缺了这几个 -D，fish 壳解密链起不来，所有 Guard 系源 init 必 NPE）
        let work_dir = paths.work_dir.join(sanitize_key(&spec.key));
        std::fs::create_dir_all(&work_dir)?;

        // ## 清掉过期的 Amns 解包目录（嗷呜 `csp_*Amns` 一族）
        //
        // 实测（2026-12-23）：`runtime/work/<站点>/1ac6…jar/` 里 12-17 留下的
        // 旧解包结果会让当前版本的 native-bridge `NativeAmns.getSpider` 永远
        // 返回 null → 所有 `*Amns` 站点 home 抛 NPE。把该 jar 子目录整个删掉、
        // 让 Runner 重新解包后，同一份 jar 立即恢复正常（首次约 54s，之后复用 3.5s）。
        // 只删「超过 20 小时没动过」的旧目录：新鲜解包的不动，避免每次启动都重解。
        if spec.kind == crate::model::RuntimeKind::Jar {
            if let Ok(rd) = std::fs::read_dir(&work_dir) {
                let stale_secs = 20 * 3600;
                for ent in rd.flatten() {
                    let name = ent.file_name().to_string_lossy().to_string();
                    // 嗷呜 Amns jar 的解包目录名形如 `1ac6f2937e2475f5-….jar`
                    // （已转成 JVM 格式的 jar 文件名）；普通 .dynamic.patched 之类不动。
                    // 同时清掉 12-17 留下的旧 `*.jar.dynamic.patched`（NativeAmns
                    // 的 native 补丁副本）：实测只删 `.jar` 目录后 Runner 仍会
                    // 复用这份旧补丁 → getSpider 依旧 null；两者一起删才会重新解包。
                    let is_jar_dir = name.ends_with(".jar");
                    let is_old_dyn = name.ends_with(".jar.dynamic.patched");
                    if !is_jar_dir && !is_old_dyn {
                        continue;
                    }
                    let path = ent.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let Ok(meta) = ent.metadata() else { continue };
                    let Ok(modified) = meta.modified() else { continue };
                    let age = std::time::SystemTime::now()
                        .duration_since(modified)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    if age > stale_secs {
                        let _ = std::fs::remove_dir_all(&path);
                    }
                }
            }
        }

        // ## 把壳的 ARM `.so` 解到 work_dir/so/
        //
        // 这一步是 Guard 系订阅（嗷呜 / 摸鱼儿 / 王二小 / 饭太硬）能否
        // 初始化的关键。它们的 jar 是「dex + 加密载荷 + ARM .so」结构：
        //   · 王二小  assets/wexguard_v7.so + wexguard_v8.so + wexshinidie.guard
        //   · 饭太硬  assets/ftyguard_v7.so + ftyguard_v8.so + ftyshinidie.guard
        //   · 嗷呜    assets/woshinidie.bin（运行时释放 .so）
        //   · 摸鱼儿  assets/FishGuard-v7.so + FishGuard-v8.so + FishGuard.md5
        //
        // 壳代码通过 `findGuardSo()` 找 `tvbox.native.work/<jar>/so/*.so`，
        // 找不到就返回 null → `InitOrigin.e` 永远为 null →
        // FishCrypto 解密链起不来 → `init()` 拿到 null 内部对象 →
        // `homeContent` 抛 `NullPointerException: this.oOo... is null`。
        //
        // 表现就是「这四个订阅的站点全部打不开」，而日志里只有一句
        // 看起来无害的「fish 壳 initSafe 失败（按无 fish 壳继续）」。
        //
        // 之前从没做过这个解压 —— `copy_payload_entries` 只是把 assets
        // 原样搬进转换后的 jar，jar **内部**的 .so 不等于磁盘上的 .so。
        if spec.kind == crate::model::RuntimeKind::Jar {
            if let Some(local) = local_jar_path(&spec.jar_url().to_string(), paths) {
                if let Err(e) = crate::runtime::jarpipe::extract_native_libs(&local, &work_dir) {
                    // 解压失败不该挡住启动：没有 .so 的普通 jar 本来就不需要这一步
                    crate::log::Logger::new().warn(
                        "runtime",
                        &format!("提取 JAR 原生库失败（{e}）：{}", spec.key),
                    );
                }
            }
        }

        let (program, args) = build_command(&spec, paths, mode, &work_dir)?;

        // ## 子进程环境：把 shim 目录塞进 PATH 最前面
        //
        // 只有 JAR 分支会设置 shim_dir，其它运行时（py/js/drpy）不需要。
        // 用 `prepend_env` 而不是 `env`：必须**保留**原有 PATH（java.exe 自身
        // 可能依赖系统 PATH 上的 DLL），只在最前面插一段。
        let mut extra_env: Vec<(&'static str, String)> = Vec::new();
        if let Some(ref shim) = shim_dir {
            let old = std::env::var("PATH").unwrap_or_default();
            // Windows 分隔符是 ';'。shim 放最前 → 优先命中 chmod.cmd
            let combined = if old.is_empty() {
                shim.to_string_lossy().to_string()
            } else {
                format!("{};{}", shim.to_string_lossy(), old)
            };
            extra_env.push(("PATH", combined));
        }

        let name = format!("{}({})", spec.kind.as_str(), spec.key);
        // ## JAR 源：复用「按 jar 共享」的宿主进程
        //
        // 同一订阅的几十个 csp_* 站点共用同一个 spider.jar，
        // SpiderRunner 按「类名+ext」缓存实例，所以一个 JVM 就够。
        // 这里不再每个站点起一个 JVM（那是 84 个进程、必然打爆进程池）。
        let host = if spec.kind == crate::model::RuntimeKind::Jar {
            Some(
                shared_jar_host(
                    &spec.jar.clone(),
                    &program,
                    &args,
                    &extra_env,
                    timeout_ms,
                )
                .await?,
            )
        } else {
            None
        };
        let host_gate = host.as_ref().map(|h| h.gate.clone());
        let host_last_used = host.as_ref().map(|h| h.last_used_ms.clone());
        let sidecar = match host {
            Some(h) => h.sidecar,
            None => {
                Sidecar::spawn(
                    name,
                    program.to_string_lossy().as_ref(),
                    &args,
                    &extra_env,
                    timeout_ms,
                )
                .await?
            }
        };

        // ── 握手 ──
        //
        // JAR 源用 SpiderRunner 协议：没有统一的 `__init`，最接近的是 `__warm__`
        // ——它会加载蜘蛛类、`new` 实例、跑 `init(ext)`，然后放进实例池，
        // 让用户第一次搜索/进源时不必再付类加载与 init 的代价。
        //
        // 其它运行时（py/js/drpy）仍走原来的 `__init`。
        // Guard / Amns 壳判定必须在预热之前完成：预热与首次业务调用的预算都要按它放宽。
        let has_guard_shell = spec.kind == crate::model::RuntimeKind::Jar
            && crate::runtime::runner::jar_has_guard_class(std::path::Path::new(&spec.jar));
        let resp: Value = if spec.kind == crate::model::RuntimeKind::Jar {
            let req = json!({
                "className": crate::runtime::runner::api_to_class(&spec.api),
                "method": "__warm__",
                "args": [spec.ext],
            });
            // Guard / Amns 壳一次预热实测 18~54 秒，固定 30 秒预算必然超时。
            // 预算与 invoke 的 guard_mult（4 倍）对齐；并且预热超时/失败不能再
            // `?` 掉整个 ProcessRuntime——注释本意是「预热失败继续启动，真正的
            // 错误留给首次业务调用暴露」。以前这里用 `?`，预热一超时整个源就
            // 启动失败并计入熔断，反复重试几十次，点播/搜索都被拖到几十秒。
            let warm_timeout = if has_guard_shell {
                INIT_TIMEOUT_MS.saturating_mul(4)
            } else {
                INIT_TIMEOUT_MS
            };
            let raw = match sidecar.call_flat("__warm__", req, warm_timeout).await {
                Ok(raw) => raw,
                Err(e) => {
                    eprintln!(
                        "[WARN] {} 预热未完成（继续启动，首次业务调用走冷启动预算）: {e}",
                        spec.key
                    );
                    Value::Null
                }
            };
            // 预热失败不应让整个源起不来：很多源的 init 会报错但功能仍可用，
            // 真正的错误留给首次业务调用暴露。
            match crate::runtime::runner::unwrap_envelope(&raw) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("[WARN] {} 预热未成功（继续启动）: {e}", spec.key);
                    Value::Null
                }
            }
        } else {
            let init = json!({
                "config": {
                    "key": spec.key,
                    "name": spec.name,
                    "type": spec.kind.as_str(),
                    "mode": mode,
                    "api": spec.api,
                    "ext": spec.ext,
                },
                "site": {
                    "key": spec.key,
                    "name": spec.name,
                    "origin": spec.origin,
                },
                "timeoutMs": timeout_ms,
                "workDir": work_dir.to_string_lossy(),
                "proxy": proxy,
            });
            sidecar
                .call_with_timeout("__init", init, INIT_TIMEOUT_MS)
                .await?
        };

        // SpiderRunner 没有 capabilities 声明，按「全支持」处理
        let caps = if spec.kind == crate::model::RuntimeKind::Jar {
            Capabilities { search: true, detail: true, play: true }
        } else {
            parse_caps(&resp)
        };
        // 必须在 `spec` 被 move 进结构体之前算好。
        // 判据与 runner 里「要不要挂 initorigin-shim」保持一致：
        // jar 内是否含 `com/github/catvod/spider/*Guard.class`。
        let jar_host_key = if spec.kind == crate::model::RuntimeKind::Jar && !spec.jar.is_empty() {
            Some(spec.jar.clone())
        } else {
            None
        };
        Ok(ProcessRuntime {
            spec,
            sidecar,
            caps,
            timeout_ms,
            host_gate,
            host_last_used,
            jar_host_key,
            proxy_port: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            // 握手成功不代表「业务调用已经验证过」：冷启动的解密成本
            // 是在第一次 home/category 时才付的，所以这里从 false 开始。
            warmed: std::sync::atomic::AtomicBool::new(false),
            has_guard_shell,
        })
    }

    fn ensure(&self, cap: &str, enabled: bool) -> Result<()> {
        if enabled {
            Ok(())
        } else {
            Err(Error::Unsupported(cap.to_owned()))
        }
    }

    fn not_alive(&self) -> Error {
        Error::ProcessGone(format!("{} 进程已退出", self.spec.key))
    }

    /// 统一调用入口：JAR 源翻译成 SpiderRunner 的扁平协议，其它直通。
    ///
    /// SpiderRunner 要的是 `{id,className,method,args}`，
    /// 与我们通用协议的 `{id,method,params}` 不同，所以走 `call_flat`。
    async fn invoke(&self, method: &str, params: Value) -> Result<Value> {
        self.invoke_with_budget(method, params, None).await
    }

    /// 带额外超时预算的统一调用入口（`invoke` 的扩展）。
    ///
    /// `min_budget_ms` 是本次调用至少给多少毫秒预算：百度网盘线路的解析
    /// （尤其是备用「原画」线路）要走网络请求，实测单次可达 4~21 秒，
    /// 默认 20 秒预算在冷启动或网络稍慢时会把正常请求误判成超时。
    async fn invoke_with_budget(
        &self,
        method: &str,
        params: Value,
        min_budget_ms: Option<u64>,
    ) -> Result<Value> {
        // ★ 每次业务调用都刷新「共享宿主最后使用时刻」（对齐 WinBox 的
        //   `dispatch()` 时机）。不刷新的话，池里缓存的 runtime 走
        //   acquire 快路径、不再 touch，`last_used_ms` 会停在创建时刻，
        //   60 秒后空闲回收会把**正在使用**的 JVM 杀掉。
        if let Some(ts) = &self.host_last_used {
            ts.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
        }
        if self.spec.kind == crate::model::RuntimeKind::Jar {
            let mut p = params;
            // ext 要随每次调用一起传：SpiderRunner 用「类名+ext」当实例池键，
            // 且方法参数表的第一位就是 ext。
            if let Some(o) = p.as_object_mut() {
                o.insert("__ext".to_string(), json!(self.spec.ext));
            }
            let (sm, args) = crate::runtime::runner::map_call(method, &p)
                .ok_or_else(|| Error::Unsupported(format!("JAR 源不支持 {method}")))?;
            let req = json!({
                "className": crate::runtime::runner::api_to_class(&self.spec.api),
                "method": sm,
                "args": args,
            });
            // 先拿共享 JVM 的并发许可：几十个站点同时打进去会把它压垮
            // （实测出现 StackOverflowError 与大面积 8s 超时）。
            //
            // ## 排队时间不计入源自身的超时
            // ## 排队等许可的窗口要**短**
            //
            // 之前写成 `timeout_ms * 8`（20s × 8 = 160 秒）——
            // 等于让慢源把并发许可位长期占住，后面的源永远轮不到，
            // 整次搜索被拖到 45 秒全局超时还只出几条结果。
            //
            // 实测：同一关键词连搜，命中数 305 → 305 → **0**，
            // 耗时 9s → 9s → 45s。就是被慢源堵死的。
            //
            // 现在最多排 12 秒：等不到就放弃这个源（记为 timeout），
            // 把许可让给真正能出结果的源。宁可少一个源，
            // 也不能让整批被一个卡死的源拖垮。
            let _permit = match &self.host_gate {
                Some(g) => Some(
                    tokio::time::timeout(
                        std::time::Duration::from_millis(12_000),
                        g.clone().acquire_owned(),
                    )
                    .await
                    .map_err(|_| Error::Timeout(12_000))?
                    .map_err(|_| Error::Internal("共享宿主已关闭".into()))?,
                ),
                None => None,
            };
            // ## 请求原文落临时文件（诊断「手动能搜到、应用搜不到」）
            //
            // 唯一可靠的定位手段是看**应用实际发出的 args**。
            // 这里直接写文件，不依赖日志器（ProcessRuntime 拿不到 AppState）。
            // 排查结束后删掉即可。
            if method == "search" {
                use std::io::Write;
                let p = std::env::temp_dir().join("muguang-jar-search.log");
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
                    let _ = writeln!(
                        f,
                        "{} api={} args={}",
                        self.spec.key,
                        self.spec.api,
                        req.get("args").map(|v| v.to_string()).unwrap_or_default()
                    );
                }
            }
            // ## 冷启动给足预算
            //
            // 还没成功过的实例，第一次业务调用要付一次性成本
            // （嗷呜的 ARM 解密实测 16~22 秒），用 20 秒预算必然超时。
            // 给它 3 倍预算，且**超时不计入熔断** —— 否则
            // 「超时 → 重启 JVM → 又冷启动 → 又超时」会无限循环。
            let cold = !self.warmed.load(std::sync::atomic::Ordering::Relaxed);
            /**
             * ## Guard 壳（fish 加密壳）要给足时间
             *
             * 这类源的核心逻辑是 ARM `.so`，要靠 unidbg/dynarmic
             * **模拟执行**才能解密 —— 实测一次 `__warm__` 就要 30 秒以上、
             * `home` 也要 20 秒。而普通源的预算是 20 秒（冷启动 3 倍 = 60 秒），
             * 对它们刚够解密、来不及干活。
             *
             * 更糟的是下面那段「连续超时就 restart」的逻辑：一旦判成
             * 「JVM 坏了」就重启，重启后又要重新解密 30 秒再超时……
             * 实测形成了**同一 jar 启动 64 次**的死循环，整机被拖垮。
             *
             * 所以给 Guard 壳 4 倍预算（冷启动 80 秒）。
             */
            let guard_mult: u64 = if self.has_guard_shell { 4 } else { 1 };
            let budget = if cold {
                self.timeout_ms.saturating_mul(3).saturating_mul(guard_mult)
            } else {
                self.timeout_ms.saturating_mul(guard_mult)
            };
            let budget = match min_budget_ms {
                Some(m) => budget.max(m),
                None => budget,
            };
            let raw = match self.sidecar.call_flat(method, req.clone(), budget).await {
                Ok(r) => r,
                Err(e) => {
                    // 只有**已经准备好**的实例超时，才说明 JVM 真被拖坏了。
                    // 冷启动超时属于「时间不够」，重启只会让它更慢。
                    //
                    // ## Guard 壳一律不因超时重启
                    //
                    // 它们慢是因为 ARM 模拟解密本身就慢（一次 30 秒+），
                    // 不是 JVM 坏了。重启意味着**重新付一遍解密成本**，
                    // 然后照样超时 —— 实测把同一个 jar 启动到 64 次，
                    // 机器直接被拖死。宁可这次失败返回，让用户重试，
                    // 也不要陷入重启风暴。
                    let jar_key = self.spec.jar.clone();
                    /**
                     * ## 超时重启的两道保险（对齐 WinBox）
                     *
                     * WinBox 的教训原话：「单请求执行超时 **不再 kill 进程**
                     * —— 进程里可能还有 20+ 个其它源的在途请求，杀掉会把
                     * 它们一起判失败（用户侧表现为『一两个卡住的源把整轮
                     * 搜索拖垮』）」。
                     *
                     * 所以这里加两道保险：
                     * 1. 阈值 3 → **6 次**连续超时才怀疑 JVM 被拖坏；
                     * 2. 只有**当前没有其它在途请求**时才允许重启
                     *    （`available_permits` 只剩自己那一个许可）。
                     *    否则宁可这次失败返回，也不能连累同 JVM 上正在跑的
                     *    其它站点 —— 那才是「搜一批源、结果全崩」的成因。
                     */
                    let only_me = self
                        .host_gate
                        .as_ref()
                        .map(|g| g.available_permits() + 1 >= PER_HOST_CONCURRENCY)
                        .unwrap_or(true);
                    if !cold
                        && !self.has_guard_shell
                        && only_me
                        && matches!(e, Error::Timeout(_))
                        && crate::runtime::process::note_host_timeout(&jar_key, 6).await
                    {
                        crate::runtime::process::restart_jar_host(&jar_key).await;
                    }
                    return Err(e);
                }
            };
            if method == "search" {
                use std::io::Write;
                let p = std::env::temp_dir().join("muguang-jar-search.log");
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
                    let _ = writeln!(f, "  => {}", raw);
                }
            }
            // ★ 记下这只 JVM **实际**绑定的代理端口（信封 `pp`）。
            //   多 JVM 并存时 9978 只有第一个能绑上，其余退化随机端口；
            //   播放地址必须改写成本 JVM 的真实端口，否则会打到别的 JVM
            //   上（那里没有这次的网盘分享会话）。见 `proxy_port` 字段注释。
            if let Some(pp) = raw.get("pp").and_then(|x| x.as_u64()) {
                self.proxy_port
                    .store(pp as u32, std::sync::atomic::Ordering::Relaxed);
            }
            // 结果回填健康统计：
            // - 成功 → 标记已预热 + 清零连续超时
            // - 超时 → 计数，连续多次就判定 JVM 已被拖坏，下次重建
            //
            // 注意：冷启动（`cold`）阶段的超时不计数（见上），
            // 但**成功时一定要把 warmed 置位**，否则永远拿 3 倍预算。
            let jar_key = self.spec.jar.clone();
            match crate::runtime::runner::unwrap_envelope(&raw) {
                Ok(v) => {
                    // ## FishGuard 准入占位（摸鱼儿 PianDan 等）：
                    // 首次调用时 jar 的 `g2` 门控可能返回
                    //   {"hostAdmission":"pending","list":[{"vod_id":"__host_pending__",...}]}
                    // 实测 2~3 秒后后台握手完成，同一调用即返回正常数据。
                    // 这里就地等待重试（最多 4 次、每次 2 秒），不把占位丢给上层。
                    let is_admission_pending = |v: &Value| -> bool {
                        v.get("hostAdmission").is_some()
                            || v.get("list")
                                .and_then(|x| x.as_array())
                                .map(|a| {
                                    a.iter().all(|it| {
                                        it.get("vod_id")
                                            .and_then(|x| x.as_str())
                                            .map(|s| s.contains("host_pending"))
                                            .unwrap_or(false)
                                    }) && !a.is_empty()
                                })
                                .unwrap_or(false)
                    };
                    if is_admission_pending(&v) {
                        for _ in 0..4 {
                            tokio::time::sleep(std::time::Duration::from_millis(2000)).await;
                            let raw2 = match self.sidecar.call_flat(method, req.clone(), budget).await {
                                Ok(r) => r,
                                Err(_) => break,
                            };
                            match crate::runtime::runner::unwrap_envelope(&raw2) {
                                Ok(v2) if !is_admission_pending(&v2) => {
                                    self.warmed
                                        .store(true, std::sync::atomic::Ordering::Relaxed);
                                    crate::runtime::process::note_host_ok(&jar_key).await;
                                    return Ok(v2);
                                }
                                _ => continue,
                            }
                        }
                    }
                    self.warmed
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    crate::runtime::process::note_host_ok(&jar_key).await;
                    Ok(v)
                }
                Err(e) => {
                    let is_timeout = matches!(e, Error::Timeout(_));
                    // Guard 壳不因超时重启（理由见上面那段注释）
                    // 同样加「无其它在途请求」保险，避免连累同 JVM 的其它站点
                    let only_me = self
                        .host_gate
                        .as_ref()
                        .map(|g| g.available_permits() + 1 >= PER_HOST_CONCURRENCY)
                        .unwrap_or(true);
                    if !cold
                        && !self.has_guard_shell
                        && is_timeout
                        && only_me
                        && crate::runtime::process::note_host_timeout(&jar_key, 6).await
                    {
                        // 连续 6 次超时 = JVM 状态已坏（实测连搜 6 次
                        // 会从 304 条衰减到 2 条），重启回干净状态
                        crate::runtime::process::restart_jar_host(&jar_key).await;
                    }
                    Err(e)
                }
            }
        } else {
            self.sidecar.call(method, params).await
        }
    }

    /// 网盘 JAR 源取流的内部调用（带放大的超时预算）。
    async fn invoke_play_json(&self, params: Value, long_budget: bool) -> Result<Value> {
        let min = if long_budget { Some(60_000u64) } else { None };
        self.invoke_with_budget("play", params, min).await
    }

    /// 把 `playerContent` 的原始 JSON 归一化成 `Vec<PlayUrl>`（`play` 的后半段）。
    fn finish_play_result(&self, v: &Value) -> Result<Vec<PlayUrl>> {
        // 诊断：把源返回的原始结构写出来。
        //
        // 「所有站点无法播放」时，必须先看清源到底给了什么：
        //   · 正常直链 → `{url:"https://...m3u8", parse:0}`
        //   · 需要解析 → `{url:"https://v.qq.com/...", parse:1}`
        //   · 加密串   → `{url:"E1.Vuv...", parse:9}` 之类
        // 没有这条日志就只能看到「前端解析接口全失败」，无从判断
        // 是源给了加密串，还是解析接口不给力。
        crate::runtime::sidecar::log_line(
            crate::model::LogLevel::Info,
            "play",
            &format!(
                "源返回 play：parse={:?} ua={} url={}",
                v.get("parse"),
                v.get("header").map(|_| "有").unwrap_or("无"),
                v.get("url")
                    .and_then(|x| x.as_str())
                    .map(|s| s.chars().take(80).collect::<String>())
                    .unwrap_or_else(|| format!("{:?}", v).chars().take(80).collect())
            ),
        );
        // SpiderRunner 返回单条播放入口（url + parse + header），包成数组
        let mut out: Vec<PlayUrl> = play_variants(&v);
        if out.is_empty() {
            let arr = v
                .get("urls")
                .and_then(|x| x.as_array().cloned())
                .or_else(|| v.as_array().cloned())
                .unwrap_or_default();
            out = arr
                .into_iter()
                .filter_map(|x| serde_json::from_value::<PlayUrl>(x).ok())
                .collect();
        }
        /**
         * ## 地址为空时，把源自己说出口的原因原样抛出去
         *
         * 网盘类源（`PanWebShare` 系）在没登录时返回的是
         *   `{"url":"","msg":"还未登录夸克账号,请前往【配置中心】登录"}`
         * —— 它**已经明确告诉我们为什么播不了**。原先这里只看 `url`，
         * 于是日志与界面统统退化成「播放 ok：0 条地址」，用户既不知道
         * 是「这一集真没有」还是「要先登录」，也无从下手。
         *
         * 实测确认（2026-12-21）：夸克 / UC 线路要的是该源自己的第三方
         * OAuth token（`api.extscreen.com/quarkdrive/token`，需它的
         * client_id 与 `x-pan-token` 签名），只能由源内置的「配置中心」
         * 写入；注入夸克网页 cookie 到 `quark_cookie.txt` / `quark_token.txt`
         * 都不解锁（全新 JVM 复测）。百度线路则正常读取我们注入的 cookie。
         * 也就是说这类失败**不在宿主可修范围**，但提示必须如实传达 ——
         * 否则用户会一直以为是软件坏了。
         *
         * 只对「确实没有地址」且源给了人话的场景生效，正常出地址时零影响。
         */
        if out.is_empty() {
            if let Some(hint) = source_play_hint(&v) {
                return Err(Error::Unsupported(hint));
            }
        }
        // Python/JS 源常把播放地址包装成 `http://127.0.0.1:9978/proxy?do=py&url=...`
        // （或 do=js），但这两种侧车并没有实现 9978 代理；真正可播的是 url= 里的原始
        // 地址。安全解包后交给内置/宿主播放代理，避免「详情正常、点了播放没反应」。
        for u in out.iter_mut() {
            if let Some(real) = crate::proxy_url::unwrap_source_local_proxy(&u.url) {
                u.url = real;
            }
        }
        /**
         * ## 网盘源给出的本机代理地址缺关键参数时，别把坏地址交给播放器
         *
         * 木偶/快映等 `csp_PanWebShare` 源在**百度线路**上实测会返回
         *   `http://127.0.0.1:9978/proxy?do=pan&type=2&site=baidu&shareId=&fileId=…`
         * —— `shareId` 为空是源侧解析缺陷（jar 自身拿不到百度分享会话，
         * 代理只会回一段纯文本「播放链接为空」）。但 `PlayUrl` 仍是 parse=0、
         * 看起来是合法地址，于是前端把它交给 `<video>` → 格式不支持 → 黑屏，
         * 用户也不知道该换线路。
         *
         * 在宿主侧就把它拦下来，转成可行动提示：该线路暂不可用、请换用
         * 夸克/UC 线路或换站点。仅针对明确的 `site=baidu` 且 `shareId=` 为空
         * 的本机 pan 代理地址 —— 夸克/UC/直链一律不受影响。
         */
        if out.iter().any(|u| is_broken_baidu_pan_proxy(&u.url)) {
            return Err(Error::Unsupported(
                "百度「无限」免转存直链取不到（分享代理 shareId 为空，百度侧 errno=2/118 风控）。可改用同线路的「百度原画」模式（会先转存到你的网盘再播）。".to_string(),
            ));
        }
        /**
         * ## 把播放地址的代理端口改写成**本 JVM 的真实端口**
         *
         * 网盘源 `playerContent` 返回 `http://127.0.0.1:9978/proxy?do=pan…`，
         * 但这个 9978 是**按启动参数拼的**，不等于本 JVM 实际绑定的端口：
         * 多 JVM 并存时只有第一只能绑上 9978，其余退化随机端口。
         *
         * 不改写的后果：播放请求打到**另一个 JVM**，那里没有这次分享的
         * `shareid`/`BDCLND` 会话 → 取流失败。用户看到「详情能开、播放没反应」。
         *
         * 只有「地址确实是本机代理」时才改写，普通 CDN 直链一律不碰。
         */
        let pp = self.proxy_port.load(std::sync::atomic::Ordering::Relaxed);
        if pp != 0 {
            for u in out.iter_mut() {
                u.url = rewrite_local_proxy_port(&u.url, pp);
            }
        }
        Ok(out)
    }
}

#[async_trait::async_trait]
impl SourceRuntime for ProcessRuntime {
    fn spec(&self) -> &SourceSpec {
        &self.spec
    }

    fn capabilities(&self) -> Capabilities {
        self.caps
    }

    fn is_alive(&self) -> bool {
        self.sidecar.is_alive()
    }

    fn jar_host_key(&self) -> Option<&str> {
        self.jar_host_key.as_deref()
    }

    async fn search(&self, key: &str, page: u32, quick: bool) -> Result<Vec<Item>> {
        self.ensure("search", self.caps.search)?;
        if !self.is_alive() {
            return Err(self.not_alive());
        }
        let v = self
            .invoke("search", json!({"key": key, "page": page, "quick": quick}))
            .await?;

        // ## 必须做字段归一化，不能直接 from_value::<Item>
        //
        // TVBox 源返回的列表项用的是 `vod_*` 系列字段：
        //   {"vod_id":"...","vod_name":"庆余年","vod_pic":"https://...","vod_remarks":"全46集"}
        // 而我们的 `Item` 要求 `{id,name,pic,remarks}`。
        //
        // 原来这里直接 `serde_json::from_value::<Item>(x)`，
        // 字段名对不上 → **每一条都反序列化失败 → 被 .ok() 静默丢弃**，
        // 最终返回空数组。这就是「源明明返回了大量真实数据、
        // 应用却一条都搜不到」的根因（实测响应里有完整海报与片名）。
        //
        // `parse_vod_list` 同时认 `vod_*` 与短名两种写法，统一走它。
        Ok(crate::commands::parse_vod_list_pub(&v))
    }

    async fn detail(&self, id: &str) -> Result<Detail> {
        self.ensure("detail", self.caps.detail)?;
        if !self.is_alive() {
            return Err(self.not_alive());
        }
        let v = self.invoke("detail", json!({"id": id})).await?;
        // SpiderRunner 返回 {list:[{...}]}，取第一个元素
        let node = v
            .get("list")
            .and_then(|x| x.as_array())
            .and_then(|a| a.first().cloned())
            .or_else(|| v.get("detail").cloned())
            .unwrap_or(v);

        let mut d = detail_from_vod(&node, id);
        // ## 解析不出名字时**不要**用 id 兜底
        //
        // 原来这里 `d.name = id`，本意是「别让详情页整页报错」，
        // 但后果很严重：豆瓣类源的 detailContent 返回空串，
        // 于是片名变成 `msearch:36449466` 这种原始 id ——
        // 详情页标题显示一串数字，更致命的是**聚合搜索拿它当关键词**，
        // 去别的源里搜 "msearch:36449466" 当然一条都搜不到，
        // 用户看到的就是「其他片源也没找到」。
        //
        // 留空更安全：前端会退回到列表里带过来的真实片名。
        if d.name.is_empty() {
            d.name = String::new();
        }
        Ok(d)
    }

    async fn play(&self, flag: &str, id: Option<&str>) -> Result<Vec<PlayUrl>> {
        self.ensure("play", self.caps.play)?;
        if !self.is_alive() {
            return Err(self.not_alive());
        }
        /**
         * ## 网盘源的 play 必须串行
         *
         * 实测（潇洒「木偶 • 4K」`csp_PanWebShare` 播《新聊斋》）：
         * 8 个并发 `playerContent` 里有 **4 个返回 `url=null`**，
         * 而同一批请求串行发就全部成功。
         *
         * 原因在源侧：网盘分享解析用**进程内的 session/cookie**（百度
         * `BDCLND` 提取码、夸克 `stoken`、UC 分享 token），多个分享
         * 并发解析会互相覆盖，源就返回 `{"errno":2,"show_msg":"啊哦，链接出错了"}`。
         *
         * 而应用在点播放时会**同时试多条线路/多集**（百度无限/夸克无限/
         * UC无限…），正好把这个坑踩满，表现为「点了没反应/解析失败」。
         *
         * 所以对网盘类站点把 play 串行化：全局一把锁（这些源本来就要走
         * 网络解析，串行不损失体验），并在返回空 url 时**重试一次** ——
         * 第一次失败往往只是撞上了前一个请求的残留状态。
         */
        let is_pan_source = {
            let api = self.spec.api.to_ascii_lowercase();
            let ext = self.spec.ext.to_ascii_lowercase();
            api.contains("panwebshare")
                || api.contains("panweb")
                || api.contains("aipan")
                || api.contains("kkpan")
                || api.contains("pan")
                || ext.contains("pan.quark")
                || ext.contains("pan.baidu")
                || ext.contains("drive.uc")
        };
        let is_jar = self.spec.kind == crate::model::RuntimeKind::Jar;

        /**
         * ## 「无限」= 免转存直链云播，「原画」= 转存 —— 两者不能互相冒充
         *
         * 用户明确口径（2026-12-22）：
         *   · 无限模式：不把分享文件转存到用户网盘，直接走官方接口/直链云播；
         *   · 原画模式：先转存到用户网盘再播（`sharepage/save` / `share/transfer`）。
         *
         * 所以这里**不再**把「百度无限#N」偷偷改名成「百度原画#N」重取：
         * 那等于把一次会写进用户网盘的转存伪装成「无限」，违背用户选择。
         * 无限线路拿不到免转存直链时，如实把源的原因抛给上层（换线路/换源），
         * 由用户自己决定是否改用「原画（转存）」。
         */
        let baidu_alt = if is_jar && is_pan_source {
            baidu_wuxian_alt_flag(flag)
        } else {
            None
        };

        // ## UC「无限」线路改用「普画（TV 转码流）」取流
        //
        // 实测（2026-12-23）：潇洒/多多「UC无限#6」走 PC 客户端免转存下载接口，
        // 非会员账号拿到的是一段 15.3MB 的「要开通会员才能播放」提示片
        // （dl-uf-sz.pds.uc.cn，mpv 读到的 Content-Range 只有 15340287 字节），
        // 根本不是正片（文件本体 947MB）。
        // 而同一份 jar 用 flag「UC普画#6」会返回 UC TV 端转码 HLS 流
        // （video-play-*.drive.uc.cn/.../media.m3u8，实测 238 个分片、总时长
        // 2349 秒 = 39 分钟正片，首个分片 200 video/MP2T 可正常解码）。
        // 所以对 UC 无限线路，宿主在调用 jar 时把 flag 从「无限」换成「普画」，
        // 并把结果里的 `url` 列表（['low', 'https://...m3u8']）取出真实地址。
        // 线路名仍保留「UC无限#N」，前端展示与历史记录不受影响。
        let uc_flag = if is_jar && is_pan_source {
            uc_puhua_flag(flag)
        } else {
            None
        };
        // 2026-12-23 回退：UC 无限线路仍原样交给 jar（UC 普画只有 480p，用户要 4K 原画）。
        // 通过「启动同步不覆盖 jar 刷新后的 cookie」+ 网盘面板重新登录 TV 版恢复 4K 直链。
        let _ = &uc_flag;
        let call_flag: &str = flag;

        let v = if is_pan_source {
            static PAN_PLAY_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> =
                std::sync::OnceLock::new();
            let lock = PAN_PLAY_LOCK.get_or_init(|| tokio::sync::Mutex::new(()));
            let _guard = lock.lock().await;
            // 百度线路要走网络解析，可能超过默认 20s 预算（实测原画线路
            // 单次 4~21s）。这时给 play 一个更宽的预算（最多 60s），
            // 并把参数传给 invoke_with_budget。
            let long_budget = is_jar; // 网盘 JAR 源统一放宽到 60s
            let mut attempt = match self
                .invoke_play_json(
                    json!({"flag": call_flag, "id": id.unwrap_or_default()}),
                    long_budget,
                )
                .await
            {
                Ok(v) => v,
                Err(first_err) => {
                    if let Some(alt) = &baidu_alt {
                        crate::runtime::sidecar::log_line(
                            crate::model::LogLevel::Warn,
                            "play",
                            &format!("线路「{flag}」取流失败（{first_err}），改用原画线路「{alt}」（会先转存到你的网盘）"),
                        );
                        if let Ok(alt_res) = self
                            .invoke_play_json(json!({"flag": alt, "id": id.unwrap_or_default()}), true)
                            .await
                        {
                            let alt_url = alt_res.get("url").and_then(|x| x.as_str()).unwrap_or("");
                            if !alt_url.is_empty() {
                                return self.finish_play_result(&alt_res);
                            }
                        }
                    }
                    return Err(first_err);
                }
            };
            if attempt.get("url").and_then(|x| x.as_str()).unwrap_or("").is_empty() {
                // 留一点时间让源内部 session 落定，再试一次
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                if let Ok(retry) = self
                    .invoke_play_json(
                        json!({"flag": call_flag, "id": id.unwrap_or_default()}),
                        long_budget,
                    )
                    .await
                {
                    if !retry.get("url").and_then(|x| x.as_str()).unwrap_or("").is_empty() {
                        attempt = retry;
                    }
                }
            }
            // 百度「无限」拿到缺 shareId 的坏代理（百度风控 errno=2/118，免转存直链取不到）
            // → 最后手段改走「原画」（会转存到用户网盘），日志明确记录。
            let attempt_url = attempt.get("url").and_then(|x| x.as_str()).unwrap_or("");
            if let Some(alt) = &baidu_alt {
                if is_broken_baidu_pan_proxy(attempt_url) {
                    // ① 先按 WinBox 的 fty 签名法做「免转存直连」（签名 share/list 取 dlink）。
                    //    分享 short+pwd 由 sidecar 从 jar 详情日志捕获；fs_id 在代理 URL 的 fileId；
                    //    Cookie 用 jar 随 play 返回的 header。
                    let fsid = attempt_url
                        .split("fileId=")
                        .nth(1)
                        .and_then(|r| r.split('&').next())
                        .unwrap_or("")
                        .to_string();
                    let cookie = crate::pan_cloud::header_value(
                        attempt.get("header").unwrap_or(&serde_json::Value::Null),
                        "Cookie",
                    )
                    .unwrap_or_default();
                    if !fsid.is_empty() && !cookie.is_empty() {
                        match crate::pan_cloud::baidu_direct_link(&cookie, &fsid).await {
                            Some((dlink, mut headers)) => {
                                headers.entry("Referer".to_string()).or_insert_with(|| "https://pan.baidu.com/".to_string());
                                let hdr_json: serde_json::Map<String, serde_json::Value> = headers
                                    .iter()
                                    .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
                                    .collect();
                                crate::runtime::sidecar::log_line(
                                    crate::model::LogLevel::Info,
                                    "play",
                                    &format!("百度无限免转存直连成功（fty 签名 share/list → dlink，fs_id={fsid}，客户端 UA Range 206 已校验）"),
                                );
                                attempt = json!({
                                    "url": dlink,
                                    "parse": 0,
                                    "header": serde_json::Value::Object(hdr_json),
                                });
                                let alt = None::<&String>;
                                let _ = alt;
                            }
                            None => {
                                crate::runtime::sidecar::log_line(
                                    crate::model::LogLevel::Warn,
                                    "play",
                                    "百度无限免转存直连未命中（分享上下文缺失或签名接口受限），改走原画线路（先转存再播）",
                                );
                            }
                        }
                    }
                }
            }
            // 若上面的免转存直连已成功，attempt 已不是坏代理，不再进入本分支。
            let attempt_url_after = attempt.get("url").and_then(|x| x.as_str()).unwrap_or("");
            if let Some(alt) = &baidu_alt {
                if is_broken_baidu_pan_proxy(attempt_url_after) {
                    crate::runtime::sidecar::log_line(
                        crate::model::LogLevel::Warn,
                        "play",
                        &format!("百度无限免转存直连取不到，改用原画线路「{alt}」（会先转存到你的网盘）"),
                    );
                    if let Ok(alt_res) = self
                        .invoke_play_json(json!({"flag": alt, "id": id.unwrap_or_default()}), true)
                        .await
                    {
                        let alt_url = alt_res.get("url").and_then(|x| x.as_str()).unwrap_or("");
                        if !alt_url.is_empty() && !is_broken_baidu_pan_proxy(alt_url) {
                            attempt = alt_res;
                        }
                    }
                }
            }
            attempt
        } else {
            self.invoke("play", json!({"flag": flag, "id": id.unwrap_or_default()}))
                .await?
        };
        self.finish_play_result(&v)
    }

    /// 分类列表。JAR 源翻译成 SpiderRunner 的 `categoryContent`，
    /// 其它运行时（py/js/drpy）沿用通用 `category` 方法名。
    ///
    /// 注意 SpiderRunner 的 `categoryContent` 第 3 个布尔参数（filter）
    /// 在它内部是**硬编码 true** 的，这里传的 `filter` 只能影响非 JAR 源。
    async fn category(
        &self,
        tid: &str,
        page: u32,
        filter: bool,
        extend: &std::collections::HashMap<String, String>,
    ) -> Result<Value> {
        if !self.is_alive() {
            return Err(self.not_alive());
        }
        let ext: Value = serde_json::to_value(extend).unwrap_or_else(|_| json!({}));
        self.invoke(
            "category",
            json!({"tid": tid, "page": page, "filter": filter, "extend": ext}),
        )
        .await
    }

    /// 首页内容（`homeContent`）。
    ///
    /// 这是「打开源就能看到什么」的标准接口。很多 JAR 源的 `searchContent`
    /// 在关键词为空时**直接返回空数组**，但 `homeContent` 有几十条海报——
    /// 实测 Duboku 81 条、DongPian 88 条。所以点播页首次进入必须走这里
    /// 而不是用空关键词去 search。
    ///
    /// 返回源原始 JSON（`{class:[...], list:[...], filters:{...}}`）。
    async fn home(&self) -> Result<Value> {
        if !self.is_alive() {
            return Err(self.not_alive());
        }
        self.invoke("home", json!({})).await
    }

    async fn ping(&self) -> Result<u64> {
        if !self.is_alive() {
            return Err(self.not_alive());
        }
        let v: Value = self.sidecar.call("__ping", json!({})).await?;
        Ok(v.get("uptimeMs").and_then(Value::as_i64).unwrap_or(0) as u64)
    }

    /// 关掉 sidecar 进程。LRU 淘汰源时调用它归还进程槽位。
    async fn shutdown(&self) {
        self.sidecar.kill().await;
    }
}

impl ProcessRuntime {
    /// 该实例所属共享 JAR 宿主的 key（本地 jar 路径）。非 JAR 源为 None。
    pub fn jar_host_key(&self) -> Option<&str> {
        self.jar_host_key.as_deref()
    }
}

/// 切换订阅时用：**杀掉所有共享 JVM 宿主**，只保留 `keep` 里的 jar key
/// （新订阅站点用到的 jar + 内置豆瓣的 jar）。
///
/// 之前切订阅只换了配置与 `merged`，旧订阅的 JVM（每个 300MB~1.8GB、
/// 内部还挂着旧订阅几十个站点的 Spider 实例/线程池/9978 代理）全部留着，
/// 反复切换后同时驻留多个 JVM，新订阅的请求会落到旧宿主或者争抢全局许可，
/// 表现为「切换多了再换订阅就出竞态/超时/取流失败」。这里直接把旧宿主清掉。
///
/// 返回被杀掉的宿主数量。
pub async fn kill_jar_hosts_except(keep: &[String]) -> usize {
    let victims: Vec<(String, Arc<Sidecar>)> = {
        let mut map = jar_hosts().lock().await;
        let keys: Vec<String> = map
            .keys()
            .filter(|k| !keep.iter().any(|x| x == *k))
            .cloned()
            .collect();
        keys.into_iter()
            .filter_map(|k| map.remove(&k).map(|h| (k, h.sidecar)))
            .collect()
    };
    let mut n = 0usize;
    for (k, sidecar) in victims {
        sidecar.kill().await;
        host_timeouts().lock().await.remove(&k);
        n += 1;
    }
    n
}

/// 杀掉全部共享 JVM 宿主（不保留任何 key）。用于调试/退出前兜底。
pub async fn kill_all_jar_hosts() -> usize {
    kill_jar_hosts_except(&[]).await
}

/// 切换订阅清理后的统一日志（eprintln 落 stderr；app.log 由调用方另外记录更详细的一行）。
pub fn log_switch_cleanup(killed_procs: usize, killed_hosts: usize, removed_sites: usize) {
    if killed_procs > 0 || killed_hosts > 0 || removed_sites > 0 {
        eprintln!(
            "[pool] 切换订阅清理：关闭独占进程 {killed_procs} 个、旧共享 JVM {killed_hosts} 个、移除旧站点条目 {removed_sites} 个"
        );
    }
}

/// 一个字符串看起来是不是「播放地址」。
///
/// 只用来区分 TVBox 多清晰度数组里「名称」与「地址」两种元素，
/// 判据宽松即可（真正的合法性由播放器判断）。
fn looks_like_url(s: &str) -> bool {
    let s = s.trim();
    [
        "http://", "https://", "rtmp", "rtsp", "ftp://", "magnet:", "ed2k:", "thunder:", "p2p:",
        "m3u8", "file:",
    ]
    .iter()
    .any(|p| s.starts_with(p))
}

/// 源在播不出时给出的「人话原因」。
///
/// TVBox 约定里 `playerContent` 失败时常带 `msg` / `errMsg`，
/// 网盘源尤其明确（`还未登录夸克账号,请前往【配置中心】登录`、
/// `GO代理未启用，请去【配置中心】下载或切换模式`）。
/// 这些是**用户能照做**的提示，比「0 条地址」有用得多。
///
/// 只认这几类可行动关键词：其余 `msg`（如泛泛的「解析失败」）
/// 不值得打断原有的换源链路，仍按空地址处理。
fn source_play_hint(v: &serde_json::Value) -> Option<String> {
    let pick = |k: &str| -> Option<String> {
        v.get(k)
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let msg = pick("msg").or_else(|| pick("errMsg")).or_else(|| pick("error"))?;
    const ACTIONABLE: &[&str] = &[
        "还未登录",
        "未登录",
        "请先登录",
        "请登录",
        "配置中心",
        "cookie",
        "Cookie",
        "token",
        "Token",
        "代理未启用",
        "请前往",
        "需要会员",
        "无权限",
    ];
    if !ACTIONABLE.iter().any(|k| msg.contains(k)) {
        return None;
    }
    // 控制长度：源的 msg 偶尔会带上一大段 HTML。
    let clipped: String = msg.chars().take(160).collect();
    Some(format!("站点提示：{clipped}"))
}

/// 把 `playerContent` 的返回拆成若干条播放地址。
///
/// ## 为什么需要这个函数（用户反馈「能进详情，但播放解析不出」）
///
/// TVBox 约定里 `url` 有两种形态，我们原来只认字符串：
///
/// ```text
/// {"url":"https://x/a.m3u8"}                         // 单地址
/// {"url":["1080","https://x/a.m3u8"]}                // 多清晰度
/// {"url":["清晰 480P","http://…","流畅 360P","http://…"]}
/// ```
///
/// 数组形态在 `serde_json::from_value::<PlayUrl>` 处直接失败，
/// 被 `filter_map(…ok())` 静默丢掉 → 界面「播放 ok：0 条地址」。
///
/// 实测两个典型（2026-12-21）：
/// - **瓜子影视**：详情正常、26 集齐全，点播放永远 0 条
/// - **哔哩合集**：同上，且带两档清晰度
///
/// 这里把数组展开成多条地址，前端会按顺序依次尝试，
/// 既解决「0 条」，也顺带让多清晰度可选。
fn play_variants(v: &serde_json::Value) -> Vec<PlayUrl> {
    // ── 形态一：url 是数组 ──
    if let Some(arr) = v.get("url").and_then(|x| x.as_array()) {
        let strs: Vec<&str> = arr
            .iter()
            .filter_map(|x| x.as_str())
            .map(|s| s.trim())
            .collect();
        // 全部元素都是字符串，且偶数个，才可能是 [名称, 地址] 交替
        let all_str = strs.len() == arr.len() && !strs.is_empty();
        let pairs = all_str
            && strs.len() >= 2
            && strs.len() % 2 == 0
            // 奇数下标是地址、偶数下标不是地址 → 判定为「名称, 地址」对
            && strs.iter().step_by(2).all(|s| !looks_like_url(s))
            && strs.iter().skip(1).step_by(2).all(|s| looks_like_url(s));

        let mut out = Vec::new();
        if pairs {
            for c in strs.chunks(2) {
                let (nm, u) = (c[0], c[1]);
                if u.is_empty() {
                    continue;
                }
                let mut obj = v.clone();
                if let Some(o) = obj.as_object_mut() {
                    o.insert("url".to_string(), serde_json::json!(u));
                    // 源没给线路名时才用清晰度名，避免盖掉源自己的命名
                    let has_name = o
                        .get("name")
                        .and_then(|x| x.as_str())
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false);
                    if !has_name && !nm.is_empty() {
                        o.insert("name".to_string(), serde_json::json!(nm));
                    }
                }
                if let Ok(p) = serde_json::from_value::<PlayUrl>(obj) {
                    if !p.url.is_empty() {
                        out.push(p);
                    }
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
        // 不是「名称, 地址」对（例如源把多个裸地址包进数组）：每个地址各成一条
        for s in strs {
            if s.is_empty() || !looks_like_url(s) {
                continue;
            }
            let mut obj = v.clone();
            if let Some(o) = obj.as_object_mut() {
                o.insert("url".to_string(), serde_json::json!(s));
            }
            if let Ok(p) = serde_json::from_value::<PlayUrl>(obj) {
                out.push(p);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }

    // ── 形态二：url 是字符串（绝大多数源） ──
    if v.get("url").is_some() {
        if let Ok(p) = serde_json::from_value::<PlayUrl>(v.clone()) {
            if !p.url.is_empty() {
                return vec![p];
            }
        }
    }
    Vec::new()
}

/// 把本机代理地址的端口改写成指定端口。
///
/// ## 只处理「源内部代理」这一类
///
/// 判据收得很紧：`http://127.0.0.1:<port>/proxy...`。
/// 其它本机地址（转接服务、用户自建服务、前端自己的 `/s/<token>`）
/// 一律原样返回 —— 乱改端口会把本来能播的地址弄坏。
///
/// 返回改写后的地址；不匹配时返回原地址的拷贝。
fn rewrite_local_proxy_port(url: &str, port: u32) -> String {
    for host in ["http://127.0.0.1:", "http://localhost:"] {
        let Some(rest) = url.strip_prefix(host) else {
            continue;
        };
        let Some((p, tail)) = rest.split_once('/') else {
            continue;
        };
        // 端口必须是数字，否则不是本机代理地址
        if p.parse::<u32>().is_err() {
            continue;
        }
        // 只改源内部代理路径（`/proxy?do=pan` 等）
        if !tail.starts_with("proxy") {
            return url.to_string();
        }
        return format!("{host}{port}/{tail}");
    }
    url.to_string()
}

/// 判断一个播放地址是不是「缺 shareId 的百度网盘 type=2 本机代理地址」。
///
/// 实测 `csp_PanWebShare` 系站点（木偶/快映/虎斑/花卷/多多）的百度线路普遍如此：
/// 源侧返回的 `url` 形如
/// `http://127.0.0.1:9978/proxy?do=pan&type=2&site=baidu&shareId=&fileId=…`，
/// `shareId` 为空 —— 代理实际只会回纯文本「播放链接为空」，`<video>` 只会
/// 报格式不支持。夸克/UC 代理带非空 shareId，不能误伤。
///
/// 必须同时是 `type=2`：同一 jar 对「百度原画」线路拼的是**不带 type=2**
/// 的 Java 本地代理（实测能直接吐出 MP4/MKV 字节），它不是坏地址，
/// 不能在这里被拦下来。
fn is_broken_baidu_pan_proxy(url: &str) -> bool {
    let u = url.trim();
    let Some(rest) = u
        .strip_prefix("http://127.0.0.1:")
        .or_else(|| u.strip_prefix("http://localhost:"))
    else {
        return false;
    };
    let Some((port, tail)) = rest.split_once('/') else {
        return false;
    };
    if port.parse::<u32>().is_err() || !tail.starts_with("proxy?") {
        return false;
    }
    let query = tail.split('?').nth(1).unwrap_or("");
    let mut is_pan = false;
    let mut is_baidu = false;
    let mut is_type2 = false;
    let mut has_share_id = false;
    let mut share_id_empty = false;
    for part in query.split('&') {
        match part.split_once('=') {
            Some(("do", "pan")) => is_pan = true,
            Some(("site", v)) if v.eq_ignore_ascii_case("baidu") => is_baidu = true,
            Some(("type", "2")) => is_type2 = true,
            Some(("shareId", v)) => {
                has_share_id = true;
                share_id_empty = v.trim().is_empty();
            }
            _ => {}
        }
    }
    is_pan && is_baidu && is_type2 && has_share_id && share_id_empty
}

/// 百度「无限」线路的备用 flag：同一线路改叫「原画」再取一次。
///
/// 口径说明：无限=免转存直链云播，原画=转存。百度分享的免转存直链接口
/// （签名 share/list / tplconfig+sharedownload）实测被风控（errno=2 / 118），
/// 宿主机拿不到直链；为了让百度线路仍能播，最后手段是改走「原画」——
/// 这会先转存到用户网盘。日志里会明确写出这一步，绝不静默。
/// UC「无限」线路 → 同序号的「普画」线路（UC TV 端转码 HLS）。
///
/// flag 形如 `UC无限#6`（`#N` 是源内线路序号，必须保留原样透传给 jar）。
/// 非 UC 或已经是「普画/原画」的线路返回 None。
pub(crate) fn uc_puhua_flag(flag: &str) -> Option<String> {
    let f = flag.trim();
    if !f.to_ascii_uppercase().contains("UC") || !f.contains("无限") {
        return None;
    }
    let alt = f.replace("无限", "普画");
    if alt == f {
        None
    } else {
        Some(alt)
    }
}

/// 百度「无限」线路的备用 flag：同一线路改叫「原画」再取一次。
pub(crate) fn baidu_wuxian_alt_flag(flag: &str) -> Option<String> {
    let f = flag.trim();
    if !f.contains("百度") || !f.contains("无限") {
        return None;
    }
    let alt = f.replace("无限", "原画");
    if alt == f {
        None
    } else {
        Some(alt)
    }
}

#[cfg(test)]
mod port_rewrite_tests {
    use super::rewrite_local_proxy_port;
    use super::is_broken_baidu_pan_proxy;
    use super::baidu_wuxian_alt_flag;

    // ── play_variants：TVBox 的 url 两种形态 ──
    use super::play_variants;
    use super::source_play_hint;

    // ── source_play_hint：网盘源「要先登录」这类提示必须传达给用户 ──

    #[test]
    fn 网盘未登录提示被提取_闪电实测() {
        // 闪电 • 4K（csp_PanWebShare）夸克线路的真实返回：
        // url 为空但 msg 已经说清原因，原先被丢成「0 条地址」
        let v = serde_json::json!({
            "msg": "还未登录夸克账号,请前往【配置中心】登录",
            "errMsg": "还未登录夸克账号,请前往【配置中心】登录",
            "parse": 0,
            "url": "",
            "jx": 0
        });
        let h = source_play_hint(&v).expect("应提取出提示");
        assert!(h.contains("还未登录夸克账号"), "要原样带上源的话：{h}");
        assert!(h.contains("配置中心"), "要包含可行动的指引：{h}");
    }

    #[test]
    fn 泛泛失败语不拦换源链路() {
        // 「解析失败」这类没有可行动信息，不该打断原有的自动换源，
        // 仍按空地址处理
        let v = serde_json::json!({"msg": "解析失败", "url": ""});
        assert!(source_play_hint(&v).is_none());
    }

    #[test]
    fn msg缺失或为空不提提示() {
        assert!(source_play_hint(&serde_json::json!({"url": ""})).is_none());
        assert!(source_play_hint(&serde_json::json!({"url": "", "msg": "  "})).is_none());
        // errMsg 兜底（部分源只填这个字段）
        let v = serde_json::json!({"errMsg": "GO代理未启用，请去【配置中心】下载或切换模式"});
        assert!(source_play_hint(&v).is_some());
    }

    #[test]
    fn 超长提示被截断() {
        // 源偶尔把整页 HTML 塞进 msg，不能原样喷到界面上
        let v = serde_json::json!({"msg": format!("请前往【配置中心】登录{}", "x".repeat(600))});
        let h = source_play_hint(&v).expect("应提取");
        assert!(h.chars().count() <= 180, "长度应受控，实际 {}", h.chars().count());
    }

    #[test]
    fn url_字符串形态() {
        let v = serde_json::json!({"url":"https://x/a.m3u8","parse":0});
        let out = play_variants(&v);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].url, "https://x/a.m3u8");
    }

    #[test]
    fn url_数组_名称地址对_瓜子影视实测() {
        // 瓜子影视 playerContent 的真实返回：详情正常但播放一直 0 条
        let v = serde_json::json!({
            "parse": 0,
            "url": ["1080", "https://vd.wmvbo.com/x/index.m3u8"]
        });
        let out = play_variants(&v);
        assert_eq!(out.len(), 1, "必须解析出地址，否则界面显示 0 条");
        assert_eq!(out[0].url, "https://vd.wmvbo.com/x/index.m3u8");
        assert_eq!(out[0].name, "1080", "清晰度名要保留，便于用户选择");
    }

    #[test]
    fn url_数组_多清晰度_哔哩合集实测() {
        let v = serde_json::json!({
            "parse": 0,
            "url": [
                "清晰 480P", "http://127.0.0.1:9978/proxy?do=bili&qn=32",
                "流畅 360P", "http://127.0.0.1:9978/proxy?do=bili&qn=16"
            ]
        });
        let out = play_variants(&v);
        assert_eq!(out.len(), 2, "两档清晰度各成一条");
        assert_eq!(out[0].name, "清晰 480P");
        assert_eq!(out[1].name, "流畅 360P");
        assert!(out[0].url.contains("qn=32"));
    }

    #[test]
    fn url_数组_裸地址不该被当成名称地址对() {
        // 两个都是地址 → 不能把第一个当地址名、丢掉第二个
        let v = serde_json::json!({"url":["https://a/1.m3u8","https://b/2.m3u8"]});
        let out = play_variants(&v);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].url, "https://a/1.m3u8");
        assert_eq!(out[1].url, "https://b/2.m3u8");
    }

    #[test]
    fn url_数组_单元素() {
        let v = serde_json::json!({"url":["https://x/a.m3u8"]});
        let out = play_variants(&v);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].url, "https://x/a.m3u8");
    }

    #[test]
    fn url_缺失或空返回空() {
        assert!(play_variants(&serde_json::json!({"url":null})).is_empty());
        assert!(play_variants(&serde_json::json!({"url":""})).is_empty());
        assert!(play_variants(&serde_json::json!({})).is_empty());
        assert!(play_variants(&serde_json::json!({"url":[]})).is_empty());
    }

    #[test]
    fn url_数组_反序列化不再整体失败() {
        // 回归防线：model 层必须吃下数组，否则 PlayUrl 会被整条丢弃
        let p: crate::model::PlayUrl =
            serde_json::from_value(serde_json::json!({"url":["720","https://x/a.m3u8"]}))
                .expect("数组形态不应导致反序列化失败");
        assert_eq!(p.url, "https://x/a.m3u8");
    }

    #[test]
    fn header_是JSON字符串也要能解析() {
        // 回归防线（2026-12-21 实测三站同形）：header 是字符串而非对象。
        // 严格 HashMap 解析会失败 → 整条 PlayUrl 被丢 → 「播放 0 条地址」。
        let p: crate::model::PlayUrl = serde_json::from_value(serde_json::json!({
            "url": "https://x/a.m3u8",
            "header": "{\"User-Agent\":\"Lavf/57.83.100\",\"Referer\":\"http://a.com/\"}"
        }))
        .expect("header 字符串形态不应导致反序列化失败");
        assert_eq!(p.url, "https://x/a.m3u8");
        assert_eq!(
            p.headers.get("User-Agent").map(String::as_str),
            Some("Lavf/57.83.100")
        );
        assert_eq!(
            p.headers.get("Referer").map(String::as_str),
            Some("http://a.com/")
        );
    }

    #[test]
    fn header_对象形态照旧可用() {
        let p: crate::model::PlayUrl = serde_json::from_value(serde_json::json!({
            "url": "https://x/a.m3u8",
            "header": {"Referer": "https://b.com/"}
        }))
        .unwrap();
        assert_eq!(p.headers.get("Referer").map(String::as_str), Some("https://b.com/"));
    }

    #[test]
    fn header_非JSON字符串不报错() {
        let p: crate::model::PlayUrl =
            serde_json::from_value(serde_json::json!({"url":"https://x/a","header":"not-json"}))
                .unwrap();
        assert!(p.headers.is_empty());
    }

    #[test]
    fn 瓜子影视真实返回可解析出地址() {
        // 用户反馈「能进详情页，可是播放源无法解析」的原样返回
        let v = serde_json::json!({
            "header": "{\"User-Agent\":\"Lavf/57.83.100\",\"Referer\":\"http://WJiZxLXA2.com/\"}",
            "danmaku": "http://127.0.0.1:9978/proxy?do=danmu&vodName=两京十五日&vodIndex=01",
            "parse": 0,
            "url": ["1080", "https://vd.wmvbo.com/x/1920_1080/aac/h264/hls/decrypt/index.m3u8"],
            "playUrl": ""
        });
        let out = play_variants(&v);
        assert_eq!(out.len(), 1, "数组 + header字符串 双重陷阱下必须仍能出地址");
        assert!(out[0].url.ends_with("index.m3u8"));
        assert_eq!(out[0].name, "1080");
        assert!(!out[0].headers.is_empty(), "请求头不能丢，否则 CDN 会 403");
    }

    #[test]
    fn 木偶真实返回可解析出地址() {
        let v = serde_json::json!({
            "format": "application/octet-stream",
            "header": "{\"Origin\":\"https://pan.baidu.com\",\"Cookie\":\"newlogin=1; BAIDUID=xx\"}",
            "parse": 0,
            "url": "http://127.0.0.1:9978/proxy?do=pan&type=2&site=baidu&shareId=&fileId=109041165058344&fileToken="
        });
        let out = play_variants(&v);
        assert_eq!(out.len(), 1);
        assert!(out[0].url.contains("do=pan"));
        assert_eq!(
            out[0].headers.get("Cookie").map(|s| s.starts_with("newlogin")),
            Some(true)
        );
        // format → contentType 也要认下来（源用 format 表达媒体类型）
        assert_eq!(
            out[0].content_type.as_deref(),
            Some("application/octet-stream")
        );
    }

    #[test]
    fn 改写网盘代理端口() {
        let u = "http://127.0.0.1:9978/proxy?do=pan&site=quark&shareId=abc";
        assert_eq!(
            rewrite_local_proxy_port(u, 45336),
            "http://127.0.0.1:45336/proxy?do=pan&site=quark&shareId=abc"
        );
    }

    #[test]
    fn 普通_cdn_直链不动() {
        let u = "https://cdn.example.com/a/b.m3u8";
        assert_eq!(rewrite_local_proxy_port(u, 45336), u);
    }

    #[test]
    fn 其它本机服务不动() {
        // 转接服务 / 前端自己的流代理路径，不能乱改
        let a = "http://127.0.0.1:19000/s/abc123.m3u8";
        assert_eq!(rewrite_local_proxy_port(a, 45336), a);
        let b = "http://127.0.0.1:9000/relay/udp";
        assert_eq!(rewrite_local_proxy_port(b, 45336), b);
    }

    #[test]
    fn 端口未变时等价() {
        let u = "http://127.0.0.1:9978/proxy?do=pan&x=1";
        assert_eq!(rewrite_local_proxy_port(u, 9978), u);
    }

    #[test]
    fn 缺shareId的百度网盘代理被识别() {
        // 木偶/快映/虎斑实测原样地址：shareId 为空 → 代理只会回纯文本
        let u = "http://127.0.0.1:9978/proxy?do=pan&type=2&site=baidu&shareId=&fileId=109041165058344&fileToken=";
        assert!(is_broken_baidu_pan_proxy(u));
        let rewritten = rewrite_local_proxy_port(u, 45336);
        assert!(is_broken_baidu_pan_proxy(&rewritten), "端口改写成随机口后仍要识别");
    }

    #[test]
    fn 百度原画备用线路的代理不判坏() {
        // 备用 flag「百度原画#1」返回的代理不带 type=2（Java 本地代理直出字节），
        // 虽然 shareId 同样为空但能正常取流，不能判成坏地址
        let alt = "http://127.0.0.1:9978/proxy?do=pan&site=baidu&shareId=&fileId=109041165058344&fileToken=";
        assert!(!is_broken_baidu_pan_proxy(alt));
    }

    #[test]
    fn 带shareId的百度代理与夸克uc代理不误伤() {
        assert!(!is_broken_baidu_pan_proxy(
            "http://127.0.0.1:9978/proxy?do=pan&type=2&site=baidu&shareId=174aVRXCGtSa91cdENRIgQg&fileId=1"
        ));
        // 夸克线路 shareId 非空
        assert!(!is_broken_baidu_pan_proxy(
            "http://127.0.0.1:9978/proxy?do=pan&type=2&site=quark&shareId=6af940c65e43&fileId=1"
        ));
        // 夸克线路即使 shareId 为空也不是百度线路，不应套用百度提示
        assert!(!is_broken_baidu_pan_proxy(
            "http://127.0.0.1:9978/proxy?do=pan&type=2&site=quark&shareId=&fileId=1"
        ));
        // 普通 CDN 直链不碰
        assert!(!is_broken_baidu_pan_proxy("https://cdn.example.com/a.m3u8"));
    }

    #[test]
    fn 单线路也保留线路名_木偶百度与闪电夸克实测() {
        let v = serde_json::json!({
            "vod_name": "两京十五日",
            "vod_play_from": "百度无限#1",
            "vod_play_url": "[L 两！井！10！五！日]S01E01.mp4[4.42GB]$[L 两！井！10！五！日]S01E01.mp4[4.42GB]__109041165058344"
        });
        let eps = super::parse_play_lines(&v);
        assert_eq!(eps.len(), 1);
        assert_eq!(eps[0].source, "百度无限#1", "单线路也必须保留线路名供 play(flag) 使用");
        assert_eq!(eps[0].url, "[L 两！井！10！五！日]S01E01.mp4[4.42GB]__109041165058344");

        let v2 = serde_json::json!({
            "vod_name": "两京十五日",
            "vod_play_from": "夸克无限#1",
            "vod_play_url": "E01$__128a539cfc6c46259077537829b105fe+dd+z"
        });
        let eps2 = super::parse_play_lines(&v2);
        assert_eq!(eps2[0].source, "夸克无限#1");
    }
}

/// 清洗简介里的 HTML。
///
/// 很多源的 `vod_content` 带 HTML 标签与实体
/// （实测「剧圈 • APP」返回 `<p>&nbsp;1994年，春江市...</p>`），
/// 直接塞进 React 文本节点会把标签原样显示出来，用户看到一坨 `<p>&nbsp;`。
///
/// 这里做最保守的处理：去掉标签、还原常见实体、压缩空白。
/// 不做完整 HTML 解析 —— 简介本来就是纯文本用途，
/// 保留富文本反而要在前端引入 dangerouslySetInnerHTML（XSS 风险）。
fn clean_html_text(raw: String) -> String {
    let mut s = raw;
    // 换行类标签转成空格（避免整段挤成一坨）
    for tag in ["</p>", "<br/>", "<br>", "</div>", "</li>"] {
        s = s.replace(tag, " ");
    }
    // 去掉其余所有标签
    while let Some(lt) = s.find('<') {
        match s[lt..].find('>') {
            Some(gt) => s.replace_range(lt..lt + gt + 1, ""),
            None => break, // 残缺标签，停止
        }
    }
    // 常见实体
    for (e, c) in [
        ("&nbsp;", " "),
        ("&amp;", "&"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&lt;", "<"),
        ("&gt;", ">"),
    ] {
        s = s.replace(e, c);
    }
    // 压缩连续空白
    let mut out = String::with_capacity(s.len());
    let mut last_space = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    out.trim().to_string()
}


/// 把源返回的详情对象归一化成 `Detail`。
///
/// ## 为什么必须归一化
///
/// TVBox 源的详情标准字段是 `vod_*` 系列：
///
/// ```text
/// vod_id, vod_name, vod_pic, vod_year, vod_area, vod_remarks,
/// vod_content, vod_director, vod_actor, vod_play_from, vod_play_url
/// ```
///
/// 而本项目内部的 `Detail` 用的是短名（`name`/`pic`/`episodes`…）。
/// 之前直接把源 JSON 丢给 `serde_json::from_value::<Detail>`，于是：
///
/// - `missing field id` —— 源确实不回 `vod_id`
/// - 就算补上 id，`name`/`pic` 也全空，详情页一片空白
///
/// 所以这里逐个字段做映射，并处理 `vod_play_from`+`vod_play_url`
/// 这对「线路名 + 剧集列表」的拆分（TVBox 的固定约定）。
fn detail_from_vod(v: &serde_json::Value, fallback_id: &str) -> Detail {
    let s = |k: &str| -> Option<String> {
        v.get(k)
            .and_then(|x| x.as_str())
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
    };

    // 短名优先（某些源用短名），再回退 TVBox 标准名
    let pick = |short: &str, long: &str| -> Option<String> { s(short).or_else(|| s(long)) };

    let id = pick("id", "vod_id").unwrap_or_else(|| fallback_id.to_string());
    let name = pick("name", "vod_name").unwrap_or_default();

    Detail {
        id,
        name,
        pic: pick("pic", "vod_pic"),
        year: pick("year", "vod_year"),
        area: pick("area", "vod_area"),
        cate: pick("cate", "vod_class").or_else(|| s("type_name")),
        remarks: pick("remarks", "vod_remarks"),
        content: pick("content", "vod_content")
            .or_else(|| pick("desc", "vod_blurb"))
            .map(clean_html_text),
        director: pick("director", "vod_director"),
        actors: pick("actors", "vod_actor"),
        // 剧集有两种来源：
        // - py/js sidecar 已经归一化成 `episodes: [{name,url}]`
        // - JAR 源原样给 `vod_play_from` + `vod_play_url`
        episodes: parse_episode_array(v).unwrap_or_else(|| parse_play_lines(v)),
    }
}

/// 解析已经归一化好的 `episodes` 数组。
///
/// sidecar（py/js）会把剧集整理成 `[{name,url}]`，字段可能是
/// `name/url` 或 `title/url`。返回 None 表示没有这个字段，
/// 交给 `parse_play_lines` 走 TVBox 的 `vod_play_url` 格式。
fn parse_episode_array(v: &serde_json::Value) -> Option<Vec<crate::model::Episode>> {
    let arr = v.get("episodes")?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for it in arr {
        let url = it
            .get("url")
            .and_then(|x| x.as_str())
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())?;
        let name = it
            .get("name")
            .or_else(|| it.get("title"))
            .and_then(|x| x.as_str())
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .unwrap_or_else(|| format!("第 {} 集", out.len() + 1));
        // ## 线路名必须保留
        //
        // sidecar 只要给了 `source` / `group`，就说明这是多线路源
        // （同一个片子在几个站点各有一套集数）。丢掉它，详情页就拿不到
        // 线路信息，只能把所有集数平铺成一坨 —— 用户看到的就是
        // 「播放源和选集混在一起」，几百集根本没法用。
        let source = it
            .get("source")
            .or_else(|| it.get("group"))
            .or_else(|| it.get("from"))
            .and_then(|x| x.as_str())
            .map(|x| x.trim().to_string())
            .unwrap_or_default();
        out.push(crate::model::Episode { name, url, source });
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 解析 `vod_play_from` + `vod_play_url` 成剧集列表。
///
/// TVBox 的约定：
///
/// ```text
/// vod_play_from = "师兄$$$大师兄$$$量子"
/// vod_play_url  = "第1集$url1#第2集$url2$$$第1集$url3#...$$$..."
/// ```
///
/// `$$$` 分隔线路、`#` 分隔剧集、`$` 分隔「剧集名与地址」。
///
/// ## 保留线路信息，而不是把名字拼进集名
///
/// 原来把所有线路平铺，并给每集加「线路名 · 」前缀 ——
/// 结果 330 集挤在一个网格里，用户既难找第几集，也分不清哪些集属于同一线路。
///
/// 现在把线路名放进 `Episode.source`，由前端**按线路分组**：
/// 先选线路（= 播放源），再看该线路完整的集数。
fn parse_play_lines(v: &serde_json::Value) -> Vec<crate::model::Episode> {
    let from = v
        .get("vod_play_from")
        .or_else(|| v.get("playFrom"))
        .and_then(|x| x.as_str())
        .unwrap_or("");
    let url = v
        .get("vod_play_url")
        .or_else(|| v.get("playUrl"))
        .and_then(|x| x.as_str())
        .unwrap_or("");
    if url.is_empty() {
        return Vec::new();
    }

    let sources: Vec<&str> = from.split("$$$").collect();
    /**
     * ## `multi` 不能只看 `vod_play_from`
     *
     * 实测有源给了**多个 `$$$` 分组**（= 多条线路、每套完整集数），
     * 但 `vod_play_from` 是空的或只有一个空串。原来 `multi` 只判
     * `sources.len() > 1`，于是：
     *   · 所有集的 `source` 被填成空串；
     *   · 前端 `playLines` 按 `source` 分组 → 只得到 1 组；
     *   · 详情页「播放源」整行不显示，几百集平铺成一坨。
     *
     * 用户侧原话就是「没区分播放源和选集，挤在一起」。
     *
     * 所以判据改成「from 有多段 **或** url 有多段」，任一成立即视为多线路。
     */
    let url_groups = url.split("$$$").count();
    let multi = sources.len() > 1 || url_groups > 1;
    // 剧名：不少源的 `vod_play_url` 里，每集的「名字」就是**片名本身**
    // （实测「多喜一家人」的 15 集全叫「多喜一家人」），
    // 直接显示会出现一屏同样的按钮，根本分不清第几集。
    let vod_name = v
        .get("vod_name")
        .or_else(|| v.get("name"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let mut out = Vec::new();

    for (si, group) in url.split("$$$").enumerate() {
        let mut source_name = sources.get(si).copied().unwrap_or("").trim().to_string();
        // 线路名缺失但确实有多条线路时，给一个可区分的兜底名，
        // 否则前端拿到的全是空串，分组又塌回一组。
        if source_name.is_empty() && multi {
            source_name = format!("线路 {}", si + 1);
        }
        // 每条线路内部各自从 1 开始编号（不同线路集数独立）
        let mut ep_no = 0usize;
        for ep in group.split('#') {
            let ep = ep.trim();
            if ep.is_empty() {
                continue;
            }
            let (nm, u) = match ep.split_once('$') {
                Some((n, u)) => (n.trim(), u.trim()),
                None => ("", ep),
            };
            if u.is_empty() {
                continue;
            }
            ep_no += 1;
            // ## 集名判定
            //
            // 1. 空 → 「第 N 集」
            // 2. 和片名一样（源偷懒）→ 也是「第 N 集」，否则一屏同名片按钮
            // 3. 其它 → 用源给的名字（如「第01集」「预告」）
            let same_as_title = !nm.is_empty() && !vod_name.is_empty() && nm == vod_name;
            let label = if nm.is_empty() || same_as_title {
                format!("第 {ep_no} 集")
            } else {
                nm.to_string()
            };
            /**
             * ## 线路名**永远**保留（不再“单线路时清空”）
             *
             * 网盘 JAR 源的 `playerContent(flag, id)` 用第一个参数 flag
             * 判断线路（夸克/UC/百度），而它必须是 `vod_play_from` 给出的
             * 线路名。原先这里“单线路且源没给名字时留空”，结果像木偶
             * 《两京十五日》明细只有百度线、或闪电只有夸克线时，前端拿不到
             * 线路名 → 取流时把剧集标识错当 flag → 源返回空串 → 0 条地址。
             *
             * 前端分组渲染用 playLines（按 source 聚合），单线路时仍只得到
             * 一组，不会多显示分组头。
             */
            out.push(crate::model::Episode {
                name: label,
                url: u.to_string(),
                source: source_name.clone(),
            });
        }
    }
    out
}

impl Drop for ProcessRuntime {
    fn drop(&mut self) {
        // ## 共享宿主绝不在这里关闭
        //
        // JAR 源的 sidecar 是**按 jar 共享**的：一个 JVM 服务几十个站点。
        // 这个 Drop 一旦跑，就会先 __shutdown 再 kill ——
        // 等于把其他所有站点共用的 JVM 杀掉。
        //
        // 后果实测：进点播页加载一个站点（它的实例随后被 drop），
        // 共享 JVM 立刻消失，之后**所有站点都加载不出来**，
        // 搜索也全部失败，日志里连 [home] 都没有。
        //
        // 共享宿主的生命周期由 JAR_HOSTS 表管理，随进程结束而结束。
        if self.host_gate.is_some() {
            return;
        }
        // 非共享（py/js/drpy，一站一进程）：保持原来的优雅退出，
        // 避免 Java 侧线程池被强杀留下僵尸。
        let sc = self.sidecar.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = sc.notify("__shutdown").await;
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                sc.kill().await;
            });
        }
    }
}

/// 从 `ext` 字段里提取 `libs=<路径>`。
///
/// TVBox 的 `ext` 本身是给源用的自由文本（常是 JSON 或逗号串），
/// 因此这里只做「按逗号/&/; 切分后找以 libs= 开头的片段」，不破坏原有 ext。
fn extract_libs(ext: &str) -> Option<String> {
    if ext.is_empty() {
        return None;
    }
    for part in ext.split([',', '&', ';', '\n']) {
        let p = part.trim();
        if let Some(rest) = p.strip_prefix("libs=") {
            let v = rest.trim().trim_matches('"');
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// 把 jar 的 URL 映射到本地缓存文件路径。
///
/// 约定：`runtime/jars/<hash>.jar`，hash 取 URL 的 FNV，保证同一地址稳定命中。
/// 若不是 http(s)（本来就是本地路径），直接返回该路径。
/// 由 jar 地址推出本地缓存文件路径（权威实现）。
///
/// ## 为什么必须公开
///
/// 这是「一个 jar 落在磁盘上叫什么名」的**唯一**真相来源。
/// `download_jar` 用它决定写哪，`subs_jar_status` 用它决定查哪。
/// 之前状态查询自己拼了一套 `split(';')` 的算法，与这里的
/// `spec.jar_url()`（只剥 `;md5;`）不一致 —— 11 个 jar 里 7 个
/// 算出的文件名不同，于是「重试下载成功了，界面还说没就绪」。
///
/// 规则：
/// - 空串 → None
/// - 非 http(s) 开头 → 当成已经在本地的路径，原样返回
/// - http(s) → `runtime/jars/cache/<fnv16(url)>.jar`
pub fn local_jar_path(url: &str, paths: &SidecarPaths) -> Option<PathBuf> {
    if url.is_empty() {
        return None;
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Some(PathBuf::from(url));
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in url.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    Some(
        paths
            .root
            .join("runtime")
            .join("jars")
            // 必须与 JvmPaths::cache_dir 保持一致（jars/cache/），
            // 否则下载到 cache/ 却去 jars/ 找，永远命中不了。
            .join("cache")
            .join(format!("{h:016x}.jar")),
    )
}

/// 按 URL 下载 jar 到本地（供「准备 JAR 源」用）。
pub async fn download_jar(url: &str, paths: &SidecarPaths) -> Result<PathBuf> {
    // ## 缓存路径用完整 url，HTTP 请求用剥掉 `;md5;` 的 url
    //
    // 这两件事必须分开算，否则下载必然失败：
    // - `local_jar_path(url)` 的入参是 `spec.jar_url()` 的结果，
    //   也就是「剥过 ;md5; 的地址」。用完整 url 算哈希会得到另一个文件名，
    //   和 status 查询、和启动时的查找路径都对不上。
    // - 真正发 HTTP 请求时，`;md5;xxx` 是 TVBox 的校验后缀，
    //   不属于 URL。带上去请求会 404（服务端把整串当成文件名）。
    //
    // 实测：快照里 11 个 jar 有 7 个带 `;md5;`，原来既不剥也没统一，
    // 于是「重试下载」永远失败或「成功了但界面还说缺」。
    let clean = url.split_once(";md5;").map(|(u, _)| u).unwrap_or(url);
    let dst = local_jar_path(clean, paths)
        .ok_or_else(|| Error::BadParams("jar 地址为空".into()))?;
    if dst.exists() {
        return Ok(dst);
    }
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir)?;
    }

    // 注意：这类 jar 的 URL 常伪装成 .png，必须带 okhttp UA 才放行
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(180))
        .redirect(reqwest::redirect::Policy::limited(8))
        .build()
        .map_err(|e| Error::Net(e.to_string()))?;

    let resp = client
        .get(clean)
        .header("User-Agent", "okhttp/3.12.0")
        .send()
        .await
        .map_err(|e| Error::Net(format!("下载 jar 失败：{e}")))?;

    if !resp.status().is_success() {
        return Err(Error::Net(format!("下载 jar 返回 HTTP {}", resp.status())));
    }

    let bytes = resp
        .bytes()
        .await
        .map_err(|e| Error::Net(format!("读取 jar 失败：{e}")))?;

    // 必须是 ZIP/JAR（magic 50 4B）
    if bytes.len() < 4 || bytes[0] != 0x50 || bytes[1] != 0x4B {
        return Err(Error::Net(
            "下载到的不是 jar 包（magic 不是 PK），可能被网关拦截或地址已失效".into(),
        ));
    }

    std::fs::write(&dst, &bytes)?;
    Ok(dst)
}

/// 按时长给 health 分级：>4s 视为 Slow，连不上视为 Dead。
pub fn classify_health(elapsed_ms: u64, ok: bool) -> crate::model::Health {
    use crate::model::Health;
    if !ok {
        Health::Dead
    } else if elapsed_ms > 4_000 {
        Health::Slow
    } else {
        Health::Ok
    }
}

fn build_command(
    spec: &SourceSpec,
    paths: &SidecarPaths,
    _mode: &str,
    work_dir: &Path,
) -> Result<(PathBuf, Vec<String>)> {
    let s = |p: &Path| p.to_string_lossy().to_string();
    let args = match spec.kind {
        // js 源与 drpy 共用 Node 宿主，靠 --mode 区分加载器。
        RuntimeKind::Js => {
            if !paths.drpy_host.exists() {
                return Err(Error::Spawn(format!("缺少 Node 宿主：{}", s(&paths.drpy_host))));
            }
            (
                paths.node_exe.clone(),
                vec![s(&paths.drpy_host), "--mode".into(), "js".into()],
            )
        }
        RuntimeKind::Py => {
            if !paths.python_host.exists() {
                return Err(Error::Spawn(format!("缺少 Python 宿主：{}", s(&paths.python_host))));
            }
            (paths.python_exe.clone(), vec![s(&paths.python_host)])
        }
        RuntimeKind::Drpy => {
            if !paths.drpy_host.exists() {
                return Err(Error::Spawn(format!("缺少 drpy 宿主：{}", s(&paths.drpy_host))));
            }
            (paths.node_exe.clone(), vec![s(&paths.drpy_host)])
        }
        RuntimeKind::Jar => {
            // 【重要】直接复用 SpiderRunner，而不是走我们自己的 mediahub-host.jar。
            //
            // 实测对比：同一份 spider.jar，
            // - 自研宿主：类能加载（3199 个），但调用返回非 JSON / JSONException
            // - SpiderRunner：`{"ok":true,"data":"{...真实的豆瓣榜单...}"}`
            //
            // 差异在 Android 环境适配（DesktopKeyStoreProvider、BouncyCastle、
            // HostProxy 预启动、System.out 重定向防污染、实例池）。这些是长期
            // 踩坑的产物，重写没有意义，因此这里只做协议适配。
            let jar_local = PathBuf::from(spec.jar_url());
            let cfg = crate::runtime::runner::RunnerConfig::from_root(
                &paths.root,
                &jar_local,
                &spec.api,
                &spec.ext,
            );
            if !cfg.java.exists() {
                return Err(Error::Spawn(format!(
                    "缺少 JRE：{}（JAR 源需要 runtime/jvm/jre）",
                    cfg.java.display()
                )));
            }
            if !jar_local.exists() {
                return Err(Error::NotFound(format!(
                    "JAR 文件不存在：{}",
                    jar_local.display()
                )));
            }
            let serve_args = cfg.serve_args(work_dir);
            // 把前几个参数（堆设置）打进日志。
            // 「Too small maximum heap」这类问题只有看到真实参数才能定位，
            // 而子进程的 stderr 在 GUI 版里原本是丢掉的。
            crate::runtime::sidecar::log_line(
                crate::model::LogLevel::Info,
                "jvm",
                &format!("启动参数（前 6 项）：{:?}", &serve_args[..serve_args.len().min(6)]),
            );
            (cfg.java.clone(), serve_args)
        }
        // Builtin / Cms / Catpaw 不应走到这里（上层已用 is_process() / 专门分支拦掉）。
        RuntimeKind::Builtin | RuntimeKind::Cms | RuntimeKind::Catpaw => {
            return Err(Error::Unsupported(format!(
                "{} 不是进程外运行时",
                spec.kind.as_str()
            )))
        }
    };
    Ok(args)
}

fn parse_caps(resp: &Value) -> Capabilities {
    let has = |m: &str| {
        resp.get("capabilities")
            .and_then(Value::as_array)
            .map(|a| a.iter().any(|x| x.as_str() == Some(m)))
            .unwrap_or(false)
    };
    if resp.get("capabilities").is_none() {
        return Capabilities::default();
    }
    Capabilities { search: has("search"), detail: has("detail"), play: has("play") }
}

/// 源 key 可能含中文或非法路径字符，落盘前统一净化。
fn sanitize_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for ch in key.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push_str("site");
    }
    out
}

pub fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_MS
}

#[cfg(test)]
mod path_tests {
    use super::*;
    #[test]
    fn fnv与python一致() {
        // 用 Python 算出的已知值校验（见交付说明）
        let url = "https://aly2.tuchuangyun.top/autoupload/g1b6f/20261129/5kPQ/0X0/11291910.png";
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in url.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
        assert_eq!(format!("{h:016x}"), "f534eb5f962b6d4d", "FNV 必须与 Python 一致");
    }
    #[test]
    fn 百度无限线路生成原画备用flag() {
        assert_eq!(baidu_wuxian_alt_flag("百度无限#1").as_deref(), Some("百度原画#1"));
        assert!(baidu_wuxian_alt_flag("夸克无限#1").is_none());
        assert!(baidu_wuxian_alt_flag("UC无限#2").is_none());
        assert!(baidu_wuxian_alt_flag("百度原画#1").is_none());
        assert!(baidu_wuxian_alt_flag("").is_none());
    }


}

#[cfg(test)]
mod uc_puhua_tests {
    use super::uc_puhua_flag;

    #[test]
    fn uc无限映射到同序号普画() {
        assert_eq!(uc_puhua_flag("UC无限#6"), Some("UC普画#6".to_string()));
        assert_eq!(uc_puhua_flag("uc无限#2"), Some("uc普画#2".to_string()));
        assert_eq!(uc_puhua_flag("UC原画#6"), None);
        assert_eq!(uc_puhua_flag("UC普画#6"), None);
        assert_eq!(uc_puhua_flag("夸克无限#3"), None);
        assert_eq!(uc_puhua_flag("百度无限#1"), None);
        assert_eq!(uc_puhua_flag(""), None);
    }
}
