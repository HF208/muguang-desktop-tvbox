// 暮光 的 JAR 源启动器：直接复用 SpiderRunner。
//
// ## 为什么要用 SpiderRunner 而不是自己实现反射调用
//
// 我们自己实现的 `SpiderHost` 在**类加载层面**是对的（stubs + libs 都挂上了，
// 3199 个类能找到），但调用层面跑不通：源返回的不是合法 JSON / JSONException。
// 而同一份 jar 用 SpiderRunner 直接调用 `homeContent` 是成功的：
// ```text
// {"id":"1","ok":true,"data":"{\"filters\":{},...}"}
// ```
//
// 差异在于 SpiderRunner 做了大量 Android 环境适配，包括：
// - `android.security.keystore.DesktopKeyStoreProvider.install()`
// - BouncyCastle provider 注册
// - `com.github.catvod.Proxy` 预启动并绑定 `-Dtvbox.proxy.port`
// - `System.setOut(System.err)`，避免蜘蛛自己的 println 污染结果管道
// - 实例池复用（同一「类名+ext」的 init 只做一次）
// - `initSafe` 失败降级
//
// 这些是长期踩坑的产物，没有理由重写。因此这里只做**协议适配**：
//
// ```text
// 暮光  → SpiderRunner
// {"id":1,"method":"search","params":{"key":"庆余年","page":1}}
//              ↓
// {"id":"1","className":"csp_Douban","method":"searchContent","args":["庆余年",false,"1"]}
// ```
//
// ## 协议映射表
//
// | 暮光 | SpiderRunner | args |
// |---|---|---|
// | `__init` | `init` | `[ext]` |
// | `home` | `homeContent` | `[true]` |
// | `category` | `categoryContent` | `[tid, page, false, filters]` |
// | `search` | `searchContent` | `[key, quick, page]` |
// | `detail` | `detailContent` | `[[ids]]` |
// | `play` | `playerContent` | `[flag, id]` |

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::error::{Error, Result};

/// 单个源 JVM 的堆上限（MB）。
///
/// ## 为什么必须显式限制
///
/// JVM 在没有 `-Xmx` 时按**物理内存的 1/4** 决定默认最大堆：
/// 16GB 机器就是每个 JVM 4GB。而进程池最多同时驻留 24 个，
/// 一开机预热就能拉起 7 个 —— 合计 2.7GB 常驻且不释放，
/// 8GB 机器直接开始换页，用户感受就是「装上以后很卡」。
///
/// ## 取值依据
///
/// 源站点的蜘蛛只做「抓网页 + 解析 JSON」，不处理大文件；
/// 实测单站点搜索的堆峰值在 100~200MB。
/// 所以：小机器给 320MB（够用且省），大机器最多给到 768MB（别放任）。
///
/// 可用环境变量 `MEDIAHUB_JVM_HEAP` 覆盖（单位 MB），
/// 便于排查「疑难源在大堆下才跑通」的个例。
fn jvm_heap_mb() -> u32 {
    if let Ok(v) = std::env::var("MEDIAHUB_JVM_HEAP") {
        if let Ok(n) = v.trim().parse::<u32>() {
            // 下限 128（再小 dex2jar 会 OOM），上限 4096（防止误设成天文数字）
            return n.clamp(128, 4096);
        }
    }

    // 按物理内存分档：越小的机器越要克制
    let total_mb = phys_mem_mb();
    match total_mb {
        0..=4095 => 320,   // 4GB 及以下：只能给一点点
        4096..=8191 => 448, // 8GB：主力档位
        _ => 640,          // 16GB+：宽裕但不放任
    }
}

/// 物理内存（MB）。取不到时返回 0，由调用方按最小档处理。
fn phys_mem_mb() -> u64 {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut st = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: st 已按 API 要求设置 dwLength，指向栈上有效内存
        if unsafe { GlobalMemoryStatusEx(&mut st) }.is_ok() {
            return st.ullTotalPhys / (1024 * 1024);
        }
        0
    }
    #[cfg(not(target_os = "windows"))]
    {
        0
    }
}

/// SpiderRunner 的启动配置。
pub struct RunnerConfig {
    pub java: PathBuf,
    pub classpath: String,
    pub jar: PathBuf,
    pub class_name: String,
    pub ext: String,
}

/// 从 `real/*.jar` 里抽出 `InitOrigin*` 类，打成 `stubs/initorigin-shim.jar`。
///
/// ## 为什么需要这一步
///
/// - `SpiderRunner` 用 `Class.forName("...InitOrigin")` 在**主 classpath** 上找它，
///   找不到 → `initSafe 失败` → 拿不到解密器 → 所有 `XxxGuard` 构造失败；
/// - `InitOrigin` 只存在于 `real/*.jar` 里（那是给壳用的 URLClassLoader 准备的），
///   主加载器看不见；
/// - 整包把 `real/*.jar` 塞进 classpath 又不合适：多份实现会互相覆盖，
///   上千个类也会拖慢每次 JVM 启动。
///
/// ## ★ 必须挑「字段最全」的那一份 ★
///
/// 不同 jar 里的同名 `InitOrigin` **不是一份代码**：
///
/// | 来源 | 大小 | 字段 |
/// |---|---|---|
/// | 订阅主 jar 缓存 | 22757B | a…z 全套，**含 `e`** |
/// | `wexshinidie.jar` | 7766B | 只留 N/Z/i，**没有 `e`** |
///
/// 后者是「壳侧精简版」，拿它填进 classpath 会让
/// `SpiderRunner` 反射读 `InitOrigin.e` 时抛
/// `NoSuchFieldException: e` —— 比原来的 `ClassNotFoundException`
/// 更隐蔽（看起来像类找对了其实找错了）。
///
/// 所以要按**字节数最大**来选（字段最全 = 实现最完整）。
///
/// 幂等：目标已存在且非空就直接返回。
/// 收集给定目录里所有 jar 的类，记录「同名类里最大那份的字节数」。
///
/// ## 为什么记大小而不是只记类名
///
/// `initorigin-shim.jar` 挂在 classpath 靠前的位置，同名的类它会赢。
/// 而同一个类的不同副本**大小和数据差别很大**，实测三个典型：
///
/// | 类 | 订阅主 jar | 缓存实现 jar | 谁该赢 |
/// |---|---|---|---|
/// | `Init`   | 2754B，**有** `getSpider(String)` | 1463B，无此方法 | 主 jar |
/// | `Proxy`  | 395B（空桩，无任何方法） | 14658B（完整实现） | shim |
///
/// - 一律让主 jar 赢 → `Proxy.getProxyUrlDo` 不存在 →
///   `NoSuchMethodError`，站点播不了；
/// - 一律让 shim 赢 → `Init.getSpider` 不存在 →
///   `NoSuchMethodError`，Guard 壳构造失败、站点全废。
///
/// 所以判据必须是**内容更全的那个赢**，而「字节数更大」是它可靠 proxy：
/// 桩类必然比真实实现小一个数量级。
fn collect_shadow_sizes(dirs: &[PathBuf]) -> std::collections::HashMap<String, u64> {
    let mut out: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x != "jar").unwrap_or(true) {
                continue;
            }
            let Ok(f) = std::fs::File::open(&p) else {
                continue;
            };
            let Ok(mut z) = zip::ZipArchive::new(f) else {
                continue;
            };
            for i in 0..z.len() {
                let Ok(entry) = z.by_index(i) else {
                    continue;
                };
                let n = entry.name().to_string();
                if !n.ends_with(".class") {
                    continue;
                }
                let sz = entry.size();
                let cur = out.entry(n).or_insert(0);
                if sz > *cur {
                    *cur = sz;
                }
            }
        }
    }
    out
}

/// 判断这个 jar 是否带 Guard 壳（即是否真的需要 `InitOrigin`）。
///
/// ## 为什么要判断
///
/// `initorigin-shim.jar` 里必须打包 `InitOrigin` 的完整依赖闭包
/// （1521 个类，其中 1324 个在 `com.github.catvod.spider.merge.*`）。
/// 而**内置豆瓣源的 jar 里也有一组同名但不同版本的 `merge.*`**
/// （实测重叠 224 个类）。两者同时出现在 classpath 上时，
/// 先出现的会赢 —— 结果就是首页豆瓣榜单直接坏掉。
///
/// 所以只有真正跑壳解密的源才挂这个 shim。
///
/// 判据：jar 里有没有 `com/github/catvod/spider/*Guard.class`。
/// 所有 Guard 系壳都会为每个站点生成一个 `XxxGuard` 空壳类，
/// 而普通源（豆瓣、drpy、py 等）不会有。
pub fn jar_has_guard_class(jar: &Path) -> bool {
    let Ok(f) = std::fs::File::open(jar) else {
        return false;
    };
    let Ok(mut z) = zip::ZipArchive::new(f) else {
        return false;
    };
    for i in 0..z.len() {
        let Ok(e) = z.by_index(i) else {
            continue;
        };
        let n = e.name();
        if n.starts_with("com/github/catvod/spider/") && n.ends_with("Guard.class") {
            return true;
        }
        // 嗷呜 Amns 壳（`*Amns.class` + `AowuShinidie.class`）：不走 `*Guard`
        // 命名，但同样是 ARM 模拟解密壳，冷启动实测 18~54 秒，必须享受同等
        // 放宽的超时预算（否则 20 秒默认预算下 home 必超时）。
        if n == "com/github/catvod/spider/AowuShinidie.class"
            || n == "com/github/catvod/spider/NativeAmns.class"
        {
            return true;
        }
    }
    false
}

/// 给「Guard 空壳 jar」挑出配对的 real jar。
///
/// ## 判据：实现类名命中数
///
/// 空壳 jar 里只有 `XxxGuard` 转发类，实现类 `Xxx` 在 real jar 里。
/// 把 Guard 后缀去掉就是实现类名，拿它去每个 real jar 里数命中：
///
/// ```text
/// 王二小 shell（110 个 Guard）
///   wexshinidie.jar   命中 102   ← 配对
///   hban.jar          命中   6
///   foni-spider.jar   命中   5
///   ftyshinidie.jar   命中   4
///
/// 饭太硬 shell（49 个 Guard）
///   ftyshinidie.jar   命中  36   ← 配对
///   foni-spider.jar   命中  27
///   hban.jar          命中   8
///   wexshinidie.jar   命中   3
/// ```
///
/// 差距非常明显（102 vs 6、36 vs 27），所以「命中最多」是可靠判据。
///
/// ## 什么时候返回 None
///
/// - **jar 自带 `merge.*`**：说明它本身就是完整实现（摸鱼儿那种），
///   再挂一个 real jar 反而会撞版本 → 不配对；
/// - 没有 Guard 类：普通源，不需要壳；
/// - 最高命中不到一半：没有可信的配对，宁可不挂（挂了必崩）。
fn pick_guard_real_jar(shell: &Path, real_dir: &Path) -> Option<PathBuf> {
    let f = std::fs::File::open(shell).ok()?;
    let mut z = zip::ZipArchive::new(f).ok()?;

    let mut impls: Vec<String> = Vec::new();
    let mut has_merge = false;
    for i in 0..z.len() {
        let Ok(e) = z.by_index(i) else {
            continue;
        };
        let n = e.name().to_string();
        if n.starts_with("com/github/catvod/spider/merge/") {
            has_merge = true;
        }
        if n.starts_with("com/github/catvod/spider/") && n.ends_with("Guard.class") {
            let base = n.rsplit('/').next().unwrap_or("").trim_end_matches(".class");
            if let Some(impl_name) = base.strip_suffix("Guard") {
                impls.push(format!("com/github/catvod/spider/{impl_name}.class"));
            }
        }
    }
    // 自带 merge 的是完整实现，不需要配对
    if has_merge || impls.is_empty() {
        return None;
    }

    let rd = std::fs::read_dir(real_dir).ok()?;
    let mut best: Option<(usize, PathBuf)> = None;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().map(|x| x != "jar").unwrap_or(true) {
            continue;
        }
        let Ok(f) = std::fs::File::open(&p) else {
            continue;
        };
        let Ok(mut z) = zip::ZipArchive::new(f) else {
            continue;
        };
        let names: std::collections::HashSet<String> = (0..z.len())
            .filter_map(|i| z.by_index(i).ok().map(|e| e.name().to_string()))
            .collect();
        let hit = impls.iter().filter(|x| names.contains(*x)).count();
        if best.as_ref().map(|(b, _)| hit > *b).unwrap_or(true) {
            best = Some((hit, p));
        }
    }
    let (hit, path) = best?;
    // 至少命中一半才可信
    if hit * 2 < impls.len() {
        return None;
    }
    Some(path)
}

impl RunnerConfig {
    /// 从 runtime 目录推导。
    pub fn from_root(root: &Path, jar: &Path, class_name: &str, ext: &str) -> Self {
        let jvm = root.join("runtime").join("jvm");
        let mut parts: Vec<String> = vec![
            jvm.join("stubs").to_string_lossy().to_string(),
            jvm.join("stubs").join("stubs.jar").to_string_lossy().to_string(),
            jvm.join("stubs").join("shell-shim.jar").to_string_lossy().to_string(),
        ];

        // ## Android API 桩：覆盖 stubs.jar 里的 native 方法
        //
        // stubs.jar 里有一些 android.* 类的方法声明为 native（如 TextUtils.isEmpty），
        // 但我们的 JVM 没有 native 实现，调用时会段错误。必须提供纯 Java 实现
        // 覆盖它们。shim jar 必须排在 stubs.jar 之前。
        let shim_path = jvm.join("stubs").join("android-shim.jar");
        if shim_path.exists() {
            parts.insert(0, shim_path.to_string_lossy().to_string());
        }
        if let Ok(rd) = std::fs::read_dir(jvm.join("libs")) {
            let mut jars: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().map(|x| x == "jar").unwrap_or(false))
                .collect();
            jars.sort();
            for j in jars {
                parts.push(j.to_string_lossy().to_string());
            }
        }

        // ## shell-shim/real/*.jar 里**只有 InitOrigin 需要的那个**进 classpath
        //
        // ### 为什么必须进
        //
        // `SpiderRunner` 是用 `Class.forName("com.github.catvod.spider.InitOrigin")`
        // 在主 classpath 上找它的（日志：`fish 壳 initSafe 失败: ClassNotFoundException`）。
        // 而 `InitOrigin` 只存在于 `real/*.jar` 里 —— 只通过
        // `tvbox.shellShimClasses` 暴露给壳自己的 URLClassLoader，
        // **主加载器看不到**，于是 initSafe 永远失败，
        // 壳拿不到解密器 → 所有 `XxxGuard` 的构造函数抛
        // `InvocationTargetException` → 站点全废。
        //
        // ### 为什么以前不敢加（以及为什么现在敢）
        //
        // 老注释说加进来会撞 `BaseSpiderGuard` 的 `NoSuchMethodError`。
        // 实测（王二小 jar 148 类 vs wexshinidie 1157 类）：
        //   · 重名类 **0 个**；
        //   · `BaseSpiderGuard` 只存在于主 jar，real jar 里没有；
        //   · ftyshinidie 只有 `DexNative.class` 一个重名。
        // 主 jar 是「壳」（全是 XxxGuard 空壳），real jar 才是「实现」，
        // 两者天然互补。所以这里加入是安全的。
        //
        // ### 只加 initorigin-shim.jar，且**只对该 jar 确实需要时才加**
        //
        // `InitOrigin` 的依赖闭包是 1521 个类，其中 1324 个在
        // `com.github.catvod.spider.merge.*`。而**内置豆瓣源的 jar 里也有
        // 一组同名但不同版本的 `merge.*`**（实测重叠 224 个类）。
        //
        // classpath 里先出现的赢，而这个 shim 是 push 到末尾之前的所有
        // 内置 jar 之后的……不对，它排在 `stubs` 与 `libs` 之后但仍然
        // 早于「跑起来时的 jar 自己」以外的很多位置，实测结果是它的
        // `merge.*` 把豆瓣的同名类顶掉了 → 首页豆瓣榜单直接坏掉。
        //
        // 所以这里必须**按需加载**：只有当本 jar 自己声明了
        // `XxxGuard`（也就是真的要用壳解密链）时才挂上这个 shim。
        // ## Guard 空壳 jar 必须配一个「配对的 real jar」
        //
        // 实测架构（对着真实 jar 逐个类数出来的）：
        //
        // | 订阅     | Guard 类 | merge 类 | 配对的 real jar |
        // |----------|---------|---------|-----------------|
        // | 王二小   |   110   |    0    | `wexshinidie.jar`（实现类命中 102/110）|
        // | 饭太硬   |    49   |    0    | `ftyshinidie.jar`（命中 36/49）|
        // | 摸鱼儿   |     0   |  1430   | **自己就是完整实现，不需要配对** |
        //
        // 「空壳」的证据：王二小/饭太硬的 jar 里只有 `XxxGuard` 转发类，
        // `merge.*` 一个都没有、`InitOrigin` 也没有。它们的
        // `BaseSpiderGuard.homeContent` 会去调 `com.github.catvod.spider.merge.q0.a.k(...)`，
        // 而这个类只存在于配对的 real jar 里 —— 缺了它就是：
        //
        //   `NoSuchMethodError: 'merge.y0.p merge.q0.a.k(String)'`
        //
        // 表现正是「豆瓣出不来 / 站点全部无法搜索」。
        //
        // ## 为什么 real jar 进 classpath 是安全的
        //
        // 旧注释曾警告「real jar 会撞 `BaseSpiderGuard` 导致 NoSuchMethodError」，
        // 实测**这个担心不成立**：
        //   · `wexshinidie.jar` 与王二小 shell **零类重叠**；
        //   · 四个 real jar 里**都没有** `BaseSpiderGuard`。
        // 真正会撞的是「主 jar 自己也带 merge」的情况（摸鱼儿那种），
        // 所以下面用「自带 merge 就不配对」把它排除掉。
        let real_dir = jvm.join("shell-shim").join("real");
        if let Some(real_jar) = pick_guard_real_jar(&jar, &real_dir) {
            crate::log::Logger::new().info(
                "runtime",
                &format!(
                    "Guard 空壳配对：{} + {}",
                    jar.file_name()
                        .map(|x| x.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    real_jar
                        .file_name()
                        .map(|x| x.to_string_lossy().to_string())
                        .unwrap_or_default()
                ),
            );
            parts.push(real_jar.to_string_lossy().to_string());
        }

        // ## 其余 shell-shim/real/*.jar 仍然不进 classpath
        //
        // 它们各自带一整套 `Xxx` 实现与 `merge.*`，多份同时可见会互相覆盖
        // （不同源作者编译的版本不同）。壳按需通过
        // `tvbox.shellShimClasses` 建独立 URLClassLoader 加载，
        // 那条路不受这里影响。
        // 主 jar 的 `XxxGuard` 就找不到它期望的父类方法。
        //
        // 更关键的是：**这会污染本来正常的订阅**（潇洒/摸鱼儿）。
        // 所以这里保持原样——real jar 只通过 `tvbox.shellShimClasses`
        // 机制按需暴露类清单，不参与 classpath。
        //
        // 至于 Guard 系订阅（王二小 107 个、饭太硬 47 个 Guard 类）
        // 为什么仍然不可用：它们需要的不只是 InitOrigin，还要
        //   · 配套的 fish 壳 .so（`findGuardSo` → tvbox.native.work/<jar>/so/）
        //   · 对 jar 字节码打补丁（Gson TypeToken 用法是旧版写法，
        //     在 gson-2.10.1 下抛 "Must only create direct subclasses of TypeToken"）
        // WinBox 是用 unidbg + `native/patched/*.jar.patched` 做的这套改写。
        // 属于另一个量级的工程，不在当前范围内。
        // ## native-bridge + unidbg 必须进 classpath（ARM 原生库支持）
        //
        // 部分订阅的 spider.jar 带 **ARM .so**（或运行时由 Java 下载 .so），
        // 它们的核心方法（`getSpider`/`getLoader`/`proxyInvoke`）是 native 的，
        // 在 AMD64 上直接 `System.load` 会抛：
        //   UnsatisfiedLinkError: Can't load this .dll (machine code=0x28)
        // → 整个订阅的站点在**类加载阶段**全部失败。
        //
        // SpiderRunner 本身已内置 native-bridge 集成：
        //   Class.forName("com.winbox.nativebridge.NativeBridgeMain") → 找到就用
        //   找不到就 `return`（静默按「无原生桥」运行）
        // 所以我们只要把这两个目录放进 classpath，它就会自动接管
        // `System.load`、改写字节码（产物在 tvbox.native.patch），
        // 用 unidbg/Unicorn 模拟执行 ARM 代码完成解密。
        //
        // `native-bridge/` 放桥实现（81KB），unidbg 依赖已随 libs/ 一起提供。
        for dir in ["native-bridge"] {
            let d = jvm.join(dir);
            if let Ok(rd) = std::fs::read_dir(&d) {
                let mut jars: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().map(|x| x == "jar").unwrap_or(false))
                    .collect();
                jars.sort();
                for j in jars {
                    parts.push(j.to_string_lossy().to_string());
                }
            }
        }

        RunnerConfig {
            java: jvm.join("jre").join("bin").join("java.exe"),
            classpath: parts.join(";"),
            jar: jar.to_path_buf(),
            class_name: normalize_class(api_to_class(class_name)),
            ext: ext.to_string(),
        }
    }

    /// SpiderRunner 的命令行参数（`--serve` 常驻模式）。
    ///
    /// ## 四个 -D 属性缺一不可（WinBox 的实战经验）
    ///
    /// SpiderRunner 的 `setupEnv` 会读这几个 system property，
    /// 少一个就静默降级，而且**不报错**，症状极难定位：
    ///
    /// | 属性 | 作用 | 缺失后果 |
    /// |---|---|---|
    /// | `tvbox.proxy.port` | 内置代理端口 | 源里的图片/接口走代理时失败 |
    /// | `tvbox.native.work` | 壳 .so 的工作目录 | `findGuardSo()` 直接返回 null |
    /// | `tvbox.native.patch` | 方法改写产物目录 | 原生桥无法 patch ARM 调用 |
    /// | `tvbox.spiderCacheDir` | 沙箱数据根 | 蜘蛛清理缓存会误删真实目录 |
    ///
    /// 最要命的是 `tvbox.native.work` 缺失：`findGuardSo()` 返回 null 后，
    /// fish 壳的 `InitOrigin.e` 永远是 null，FishCrypto 解密链起不来，
    /// 于是所有 FishGuard 系源（摸鱼儿/饭太硬/王二小…）在 `init` 里
    /// 拿到 null 的内部对象，`homeContent` 抛
    /// `NullPointerException: this.oOo... is null`。
    ///
    /// 这正是「所有订阅站点都加载不出来」的根因 ——
    /// 之前只传了 proxy.port，其余三个全缺。
    pub fn serve_args(&self, work_dir: &Path) -> Vec<String> {
        let work = work_dir.to_string_lossy().to_string();
        let mut args = vec![
            // ## 堆上限：不设会把用户的机器拖垮
            //
            // 原来这里**没有任何 -Xmx**。JVM 在这种情况下按物理内存的 1/4
            // 决定默认最大堆 —— 16GB 机器就是每个 JVM 上限 4GB。
            // 而这类源是「同 jar 多站点共用一个 JVM」，池上限又有 24 个槽位，
            // 实测启动预热后就有 7 个 JVM 同时常驻、合计 2.7GB，
            // 且没有空闲回收 —— 用户反馈的「装上以后很卡」正是这个。
            //
            // 512m 的依据：站点蜘蛛只做「抓网页 + 解析」，不处理大文件；
            // 实测单站点搜索峰值堆占用在 100~200MB 区间。
            // 给 512m 既够用，又不会让 JVM 按机器大小无限放大。
            // 需要时可用环境变量 MEDIAHUB_JVM_HEAP 覆盖（排查疑难源时用）。
            // ## 单位 `m` 绝对不能省
            //
            // `-Xmx640` 会被 JVM 理解成 **640 字节**，直接报
            //   Error occurred during initialization of VM
            //   Too small maximum heap
            // 然后立即退出。表现是子进程「启动即死」，而 GUI 版
            // 看不到 stderr，日志里只剩一句「flush stdin 失败」。
            format!("-Xmx{}m", jvm_heap_mb()),
            // 启动时就占这么多，避免运行时反复扩堆（扩堆会带来卡顿）。
            //
            // ## 但绝不能给大
            //
            // 这个是**实占**（JVM 一启动就把这么多内存从系统里拿走）。
            // 原来取 `Xmx/4`（640/4 = 160m），单机上看很合理；可聚合搜索
            // 会同时拉起多个 JVM，实测一次搜索启动了 **95 个**，
            // 光 Xms 就是 95 × 160MB ≈ 15GB，机器直接卡死。
            //
            // 现在：全局 JVM 上限压到 8（见 `MAX_LIVE_JVM`），
            // Xms 也降到 64m —— 冷启动只占 64MB，跑起来再按需要扩。
            // 扩堆的那点卡顿远好过整机卡死。
            format!("-Xms{}m", (jvm_heap_mb() / 10).clamp(64, 128)),
            // 堆外直接内存也要设限：Netty/未释放的 ByteBuffer 会吃它，
            // 不限制时表现为「堆不大但整体内存一直涨」。
            "-XX:MaxDirectMemorySize=128m".to_string(),
            // 小程序用串行 GC 足够，G1 的并发线程在低配机上反而抢 CPU
            "-XX:+UseSerialGC".to_string(),
            // 注意：这里**绝不能**加 `-XX:+CMSClassUnloadingEnabled`。
            // 它是 CMS 专用的开关，与 UseSerialGC 同时出现会让 JVM
            // 直接拒绝启动（实测 exit=1，无任何输出），
            // 表现是「源进程已退出：flush stdin 失败」。
            // SerialGC 的类卸载本来就默认开启，不需要额外参数。
            // 必需：dex2jar 产物有 stackmap 缺失，不关校验会 VerifyError
            "-Xverify:none".to_string(),
            "-Djava.awt.headless=true".to_string(),
            // ## 放宽 TypeToken 捕获类型变量的校验
            //
            // 王二小这类订阅的 spider 实现里内嵌了一份**混淆过的 gson**
            // （`com.github.catvod.spider.merge.f1.a` 就是 `TypeToken` 的副本）。
            // 新版 gson 的构造器会做这个检查：
            //
            //   if (!"true".equals(System.getProperty("gson.allowCapturingTypeVariables")))
            //       checkTypeVariable(t);   // 抛 IllegalStateException
            //
            // 而这些源是「先 `new TypeToken<...>(){}`、再被壳替换实现类」的写法，
            // 走到的正是「捕获了类型变量」的分支，于是首屏直接炸：
            //
            //   IllegalStateException: Must only create direct subclasses of TypeToken
            //
            // 豆瓣（NewDouBan）、Wexconfig（PanConfig）都卡在这一句上。
            // 打开这个开关就跳过整段校验 —— 字节码里 `ifne 64` 直接跳到赋值，
            // 是官方留的正规逃逸口，不是 hack。
            "-Dgson.allowCapturingTypeVariables=true".to_string(),
            "-Dfile.encoding=UTF-8".to_string(),
            "-Dtvbox.proxy.port=9978".to_string(),
            // 壳 .so 工作目录：桥会把 jar 里的 ARM .so 提取到
            // <work>/<jar名>/so/，findGuardSo 从这里找
            format!("-Dtvbox.native.work={}", work),
            // 原生方法的改写产物目录（unidbg 桥需要）
            format!("-Dtvbox.native.patch={}", work),
            // ★★ 运行时 dex 载荷补丁的缓存根（缺它整条动态原生链是死代码）★★
            //
            // `NativeBridgeMain.patchRuntimeJar` 第一行就是
            //   `if (tvbox.d2j.cache 为空) return null;`
            // 返回 null 意味着「不生成改写目录」，于是壳在运行时解出的真实 dex
            // （嗷呜 `aowunnn.amns`、王二小 `wex`、饭太硬 `fty`）里的 native 方法
            // 和 `System.load(<解密出来的 .so>)` 全部原样执行 → 宿主 AMD64 上
            // `UnsatisfiedLinkError: machine code=0x28/0x34` → getSpider 返回 null
            // → 下游首个 init() 抛 NullPointerException。
            //
            // 之前只传了 native.work / native.patch，动态载荷层从未生效。
            format!("-Dtvbox.d2j.cache={}", work),
            // ★★ dex2jar 的三件套（缺任一，运行时 dex 转换直接返回 null）★★
            //
            // `dalvik.system.BaseDexClassLoader`（stubs.jar 里的桥接实现）在壳用
            // `new DexClassLoader(<解密出来的载荷>, …)` 时，要把那份**运行时的 dex**
            // 翻译成 JVM 能读的 jar —— 它会起一个子进程跑
            // `com.googlecode.dex2jar.tools.Dex2jarCmd`。而 `dexToJar` 开头就是：
            //
            //   java  = getProperty("tvbox.d2j.java")
            //   cp    = getProperty("tvbox.d2j.cp")
            //   cache = getProperty("tvbox.d2j.cache")
            //   if (java.isEmpty() || cp.isEmpty() || cache.isEmpty()) return null;
            //
            // 返回 null → URL 列表里只有那个含 `.dex` 的原始载荷 → JVM 的
            // `loadClass` 永远 null → `NativeAmns.getSpider(...)= null`。
            //
            // 这正是加固壳订阅（嗷呜/王二小/饭太硬）的最后一环断点。实测证据：
            // 壳已把载荷解出并写成 `awdatabase.db`（3.78MB，内含 classes.dex +
            // awenc-v7.so/v8.so），日志里 `getLoader` 也读到了全部字节，
            // 但随后 `CallObjectMethod(DexClassLoader.loadClass(...) => null)`。
            format!("-Dtvbox.d2j.java={}", self.java.to_string_lossy()),
            format!("-Dtvbox.d2j.cp={}", self.d2j_classpath()),
            // 蜘蛛缓存沙箱：防止源清理缓存时删到真实目录
            format!("-Dtvbox.spiderCacheDir={}", work),
            // ## 打开 ShellShim 的详细日志
            //
            // `DexNative` 用这个属性决定要不要把「候选类实例化失败」的
            // **真实异常堆栈**打出来。关着的时候只剩一句
            //   `候选 Xxx → java.lang.reflect.InvocationTargetException`
            // 而这层包装完全看不出内因（真正抛的可能是
            // UnsatisfiedLinkError / NoSuchMethodError / VerifyError…）。
            //
            // Guard 系订阅（嗷呜/摸鱼儿/王二小/饭太硬）卡在这一层，
            // 没有堆栈就只能靠猜，所以默认打开。
            // 需要安静时可设环境变量 MEDIAHUB_SHELLSHIM_QUIET=1 关掉。
            format!(
                "-Dtvbox.shellShim.debug={}",
                if std::env::var("MEDIAHUB_SHELLSHIM_QUIET").is_ok() {
                    "false"
                } else {
                    "true"
                }
            ),
        ];

        // ## Guard 壳的真实实现（`tvbox.shellShimClasses`）
        //
        // 这类源的 `XxxGuard` 只是**空壳**：构造函数里向 ShellShim 要
        // 一份 `Xxx` 的委托实例，拿不到就留 null，随后首次 init 必抛
        //   NullPointerException: ... Spider.init(...) because "this.field" is null
        // （shim 自己的日志写得很清楚：
        //   「getSpider(XxxGuard) 无真实实现可加载 → 返回 null」）
        //
        // 真实实现在 `runtime/jvm/shell-shim/real/*.jar` 里。
        // ★ 这个属性的语义是「jar 路径清单（分号分隔）」，**不是类名清单** ★
        //   契约来自反编译 `DexNative#buildLoader`：
        //     raw.split(";") → 逐段 new File(seg).toURI().toURL() → URLClassLoader
        //   传类名会拼出一个指向不存在文件的长 URL，real jar 一个都加载不到，
        //   于是 `ClassNotFoundException: Xxx` → 所有 Guard 壳站点全灭。
        //   详见 collect_shim_jars 的注释。
        if let Some(jars) = collect_shim_jars(&self.real_dir()) {
            args.push(format!("-Dtvbox.shellShimClasses={jars}"));
        }

        args.extend([
            "-cp".to_string(),
            self.classpath.clone(),
            "SpiderRunner".to_string(),
            "--serve".to_string(),
            self.jar.to_string_lossy().to_string(),
        ]);
        args
    }

    /// `runtime/jvm/d2j/` 的 classpath —— 供**运行时**运行 dex2jar 用。
    ///
    /// 与构建期 `jarpipe::d2j_classpath` 同源，但这里不能复用：
    /// 本结构体手里只有 `classpath`（一个已拼好的 `;` 串），
    /// 需要从其中的 `stubs` 位置反推 `runtime/jvm`，再拼 `d2j/` 下的 jar。
    ///
    /// 缺这个属性时 `BaseDexClassLoader.dexToJar` 直接返回 null，
    /// 加固壳解密出来的 dex 就永远挂不上类加载器（见 `serve_args` 注释）。
    fn d2j_classpath(&self) -> String {
        // classpath 首项现在是 `.../jvm/stubs/android-shim.jar`（见 `from_root`
        // 把 android-shim 插到最前），它的 `parent()` 是 `.../jvm/stubs`，
        // 直接 `jvm/stubs/d2j` 必不存在 —— 于是 `-Dtvbox.d2j.cp` 被设成空串，
        // 加固壳（嗷呜等）运行时 dex 解密链永远挂不上类加载器：
        //   `NativeAmns#getSpider 返回 null` → 首屏 init NPE。
        //
        // 这里不再依赖「第一项就是 jvm」的假设，而是沿每一项向上最多找 3 层，
        // 找那个真存在 `d2j/` 目录的 `runtime/jvm` 根（`stubs/android-shim.jar`
        // → `stubs` → `jvm` 两跳即到）。
        for part in self.classpath.split(';') {
            let mut cur = Path::new(part);
            for _ in 0..3 {
                let d2j = cur.join("d2j");
                let Ok(rd) = std::fs::read_dir(&d2j) else {
                    cur = match cur.parent() {
                        Some(p) => p,
                        None => break,
                    };
                    continue;
                };
                let mut jars: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().map(|x| x == "jar").unwrap_or(false))
                    .collect();
                jars.sort();
                return jars
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect::<Vec<_>>()
                    .join(";");
            }
        }
        String::new()
    }

    /// `runtime/jvm/shell-shim/real/` —— 真实实现 jar 所在目录。
    fn real_dir(&self) -> std::path::PathBuf {
        // classpath 里的 stubs 在 runtime/jvm 下，据此回推
        for part in self.classpath.split(';') {
            let p = Path::new(part);
            if let Some(jvm) = p.parent().and_then(|x| x.parent()) {
                let cand = jvm.join("shell-shim").join("real");
                if cand.exists() {
                    return cand;
                }
            }
        }
        std::path::PathBuf::from("shell-shim/real")
    }
}

/// 收集 `shell-shim/real/*.jar` 的**绝对路径**，供 `tvbox.shellShimClasses` 使用。
///
/// ★★ 这里必须是**路径清单**，不是类名清单 ★★
///
/// 反编译 `com.github.catvod.spider.DexNative#buildLoader` 得到的真实契约：
///
/// ```java
/// String raw = System.getProperty("tvbox.shellShimClasses");
/// if (raw == null || raw.isBlank()) raw = System.getenv("TVBOX_SHELL_SHIM_CLASSES");
/// for (String seg : raw.split(";")) {          // ← 分号分隔
///     urls.add(new File(seg.trim()).toURI().toURL());   // ← 每段当文件路径
/// }
/// return new URLClassLoader(urls, parent);
/// ```
///
/// 也就是说它是给「守卫壳的真实实现 jar」建类加载器用的，
/// **每段是一条 jar 路径**。曾经这里传的是逗号分隔的类名清单
/// （`NewDouBan,PanConfig,…`），结果：
/// - 按 `;` 切不开 → 整个 353 个类名的长串被当成**一个文件路径**
/// - `new File(<超长串>)` 不报错，只是这个 URL 指向不存在的文件
/// - 于是 `real/*.jar` 一个都没进加载器 →
///   `ClassNotFoundException: NewDouBan` →
///   `getSpider(...) 无真实实现可加载` → 首个 `init()` 必 NPE
///
/// 症状就是王二小 100 个站点、饭太硬 45 个站点全部打不开（它们都是 Guard 壳）。
fn collect_shim_jars(real_dir: &Path) -> Option<String> {
    let rd = std::fs::read_dir(real_dir).ok()?;
    let mut jars: Vec<String> = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().map(|x| x != "jar").unwrap_or(true) {
            continue;
        }
        // ## 绝对路径，但**不能**用 canonicalize
        //
        // Windows 上 `canonicalize` 返回的是 `\\?\D:\...` 这种「扩展长度路径」。
        // 壳侧是用
        //     new File(seg.trim()).toURI().toURL()
        // 把每段转成 URL 的，而 `\\?\` 前缀在 URI 里不合法 ——
        // `new File("\\\\?\\D:\\...")` 不会报错，只是得到一个指向
        // 不存在文件的 URL，于是类加载器永远找不到类：
        //
        //   shimClasses=\\?\D:\...\wexshinidie.jar;...
        //   候选 com.github.catvod.spider.AiNewGuanYing
        //   → ClassNotFoundException（但这个类明明就在那个 jar 里！）
        //
        // 所以这里只做「相对 → 绝对」，绝不走 canonicalize。
        let abs = if path.is_absolute() {
            path.clone()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(&path))
                .unwrap_or(path.clone())
        };
        jars.push(abs.to_string_lossy().to_string());
    }
    jars.sort();
    jars.dedup();
    if jars.is_empty() {
        None
    } else {
        // 分号分隔 —— 与 buildLoader 的 split(";") 严格对应
        Some(jars.join(";"))
    }
}

/// `csp_Douban` → `com.github.catvod.spider.Douban`
///
/// 少数配置直接写全限定类名（含 `.`），那种原样返回。
pub fn api_to_class(api: &str) -> String {
    let api = api.trim();
    if api.contains('.') && !api.starts_with("csp_") {
        return api.to_string();
    }
    let base = api
        .strip_prefix("csp_")
        .or_else(|| api.strip_prefix("js_"))
        .or_else(|| api.strip_prefix("py_"))
        .unwrap_or(api);
    if base.is_empty() {
        return String::new();
    }
    format!("com.github.catvod.spider.{base}")
}

/// 补全类名：没有包名的补上默认包。
fn normalize_class(c: String) -> String {
    if c.is_empty() || c.contains('.') {
        c
    } else {
        format!("com.github.catvod.spider.{c}")
    }
}

/// 暮光 的方法名 → SpiderRunner 的 (method, args)。
///
/// ## 必须遵守 SpiderRunner 的三条硬性约定
///
/// 读 `SpiderRunner.serve` / `dispatchMethod` 得到的事实（照抄自 WinBox 实现）：
///
/// 1. **`args[0]` 永远是 ext**。`dispatchMethod` 第一行就是
///    `r = Arrays.copyOfRange(rest, 1, rest.length)`，把 `args[0]` 丢掉再当方法参数用。
///    同时 `SpiderPool` 用 `类名 + ext` 当池键，ext 变化必须换实例。
///
/// 2. **所有元素必须能 `getAsString()`**。宿主侧逐个调用
///    `arr.get(i).getAsString()`，传 Bool/Array/Object 会抛异常变成 bad request。
///    所以即使语义上是 bool / 列表，也要序列化成字符串传。
///
/// 3. **`quick` 和 filter 由 SpiderRunner 硬编码**：
///    `searchContent(wd, false, page)`、`categoryContent(tid, page, true, extend)`。
///    我们这边的 `quick` 请求参数无法透传，这是上游限制，不是遗漏。
///
/// 返回 `None` 表示该方法在 jar 协议里没有对应实现。
pub fn map_call(method: &str, params: &Value) -> Option<(String, Vec<String>)> {
    let s = |k: &str| -> String {
        params
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let page = || -> String {
        params
            .get("page")
            .and_then(|v| v.as_i64())
            .unwrap_or(1)
            .to_string()
    };
    /// 布尔参数 → "true"/"false" 字符串。
    ///
    /// SpiderRunner 的 args 全部按 `getAsString()` 读取，
    /// 传真正的布尔值会被转成空串，所以必须显式序列化。
    let b = |k: &str| -> String {
        params
            .get(k)
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            .to_string()
    };
    // ext 由调用方注入到 params.__ext
    let ext = s("__ext");

    match method {
        // 实例池键包含 ext；warm 会顺带完成 init(ext)，是推荐的预热方式
        "__warm" => Some(("__warm__".into(), vec![ext])),
        // 分类内容：tid, page, extend("k=v&k=v")
        "category" => {
            let mut kv: Vec<String> = Vec::new();
            if let Some(obj) = params.get("extend").and_then(|v| v.as_object()) {
                for (k, v) in obj {
                    let val = v.as_str().map(|x| x.to_string()).unwrap_or_else(|| v.to_string());
                    kv.push(format!("{k}={val}"));
                }
            }
            Some((
                "categoryContent".into(),
                vec![ext, s("tid"), page(), kv.join("&")],
            ))
        }
        // 搜索：args[0]=ext, [1]=关键词, [2]=page
        //
        // ## 参数顺序以 SpiderRunner 源码为准（它自己读 r[i]）
        //
        // `dispatchMethod` 先丢掉 args[0]（ext）得到 r，然后：
        //   searchContent → 关键词 = r[0]，page = r[1]，quick **硬编码 false**
        //   categoryContent → tid = r[0]，page = r[1]，extend = r[2]
        //
        // 所以这里**不能**在中间插一个 quick —— 多传一个会把 page 挤到
        // 错误位置，部分源会因此解析异常或返回空列表，
        // 症状就是「某个订阅下的站点搜什么都搜不到」。
        // quick 由 SpiderRunner 内部固定为 false，我们无法透传（上游限制）。
        "search" => Some(("searchContent".into(), vec![ext, s("key"), page()])),
        // 详情：单个 id（多个用逗号分隔）
        "detail" => Some(("detailContent".into(), vec![ext, s("id")])),
        // 播放：flag, id, vips(逗号分隔)
        "play" => Some((
            "playerContent".into(),
            vec![ext, s("flag"), s("id"), s("vipFlags")],
        )),
        // 首页
        "home" => Some(("homeContent".into(), vec![ext])),
        _ => None,
    }
}

/// 把 SpiderRunner 的返回信封拆成业务数据。
///
/// SpiderRunner 回 `{"id":"x","ok":true,"data":"<json字符串>","pp":port}`，
/// 其中 `data` 是**字符串**形式的 JSON，需要再解析一次。
pub fn unwrap_envelope(v: &Value) -> Result<Value> {
    let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
    if !ok {
        let msg = v
            .get("data")
            .and_then(|x| x.as_str())
            .unwrap_or("未知错误")
            .to_string();
        return Err(Error::Internal(format!("源内部异常：{msg}")));
    }
    let data = v.get("data").cloned().unwrap_or(Value::Null);
    // data 可能已经是对象，也可能是 JSON 字符串
    match data {
        Value::String(s) => {
            if s.trim().is_empty() {
                return Ok(Value::Null);
            }
            serde_json::from_str(&s)
                .map_err(|e| Error::Internal(format!("源返回的不是合法 JSON：{e}")))
        }
        other => Ok(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api转类名() {
        assert_eq!(api_to_class("csp_Douban"), "com.github.catvod.spider.Douban");
        assert_eq!(
            api_to_class("csp_MaiDuiDuiGuard"),
            "com.github.catvod.spider.MaiDuiDuiGuard"
        );
        // 已带包名时原样返回
        assert_eq!(
            api_to_class("com.github.catvod.spider.Foo"),
            "com.github.catvod.spider.Foo"
        );
    }

    #[test]
    fn 方法映射() {
        // ★ 断言 args[0] 永远是 ext —— SpiderRunner 的 dispatchMethod 会丢掉它
        let (m, a) = map_call(
            "search",
            &json!({"key":"测试","page":2,"quick":true,"__ext":"tok"}),
        )
        .unwrap();
        assert_eq!(m, "searchContent");
        assert_eq!(a[0], "tok", "args[0] 必须是 ext");
        assert_eq!(a[1], "测试");
        assert_eq!(a[2], "2");

        let (m, a) = map_call("detail", &json!({"id":"abc","__ext":""})).unwrap();
        assert_eq!(m, "detailContent");
        assert_eq!(a, vec!["", "abc"]);

        let (m, a) = map_call("play", &json!({"flag":"线路1","id":"x","__ext":""})).unwrap();
        assert_eq!(m, "playerContent");
        assert_eq!(a[1], "线路1");

        // category 的 extend 要被拍平成 k=v&k=v 字符串
        let (m, a) = map_call(
            "category",
            &json!({"tid":"t1","page":3,"extend":{"area":"大陆","year":"2024"},"__ext":""}),
        )
        .unwrap();
        assert_eq!(m, "categoryContent");
        assert_eq!(a[1], "t1");
        assert_eq!(a[2], "3");
        assert!(a[3].contains("area=大陆"));

        assert!(map_call("unknown_method", &json!({})).is_none());
    }

    /// args 里不能出现非字符串元素，否则宿主 `getAsString()` 抛异常。
    #[test]
    fn args全是字符串() {
        for m in ["home", "search", "detail", "play", "category", "__warm"] {
            let (_, a) = map_call(m, &json!({"extend":{"a":"b"},"__ext":"e"})).unwrap();
            assert!(a.iter().all(|s| s.chars().count() < 10_000), "{m} args 过长");
        }
    }

    #[test]
    fn 信封解包() {
        // 成功：data 是 JSON 字符串
        let v = json!({"id":"1","ok":true,"data":"{\"list\":[1,2]}","pp":45336});
        let out = unwrap_envelope(&v).unwrap();
        assert_eq!(out["list"][0], 1);

        // 成功但 data 已是对象
        let v = json!({"id":"1","ok":true,"data":{"a":1}});
        assert_eq!(unwrap_envelope(&v).unwrap()["a"], 1);

        // 失败：应给出源内部错误
        let v = json!({"id":"1","ok":false,"data":"boom"});
        assert!(unwrap_envelope(&v).is_err());
    }

    /// JVM 参数里不能同时出现互斥的 GC 开关。
    ///
    /// ## 这条测试挡的是什么
    ///
    /// 曾经为了「顺手优化」加了 `-XX:+CMSClassUnloadingEnabled`，
    /// 而同一组参数里已有 `-XX:+UseSerialGC`。
    /// 这两个是互斥的：JVM 直接拒绝启动（exit=1，无任何输出），
    /// 日志里只留一句「源进程已退出：flush stdin 失败」，
    /// 完全看不出是参数冲突 —— 排查成本极高。
    ///
    /// 所以在这里硬性断言：只要出现 CMS 的开关，就必须没有 SerialGC，反之亦然。
    #[test]
    fn jvm参数不能混用互斥GC开关() {
        let cfg = RunnerConfig {
            java: PathBuf::from("java"),
            classpath: "x".into(),
            jar: PathBuf::from("a.jar"),
            class_name: "C".into(),
            ext: String::new(),
        };
        let args = cfg.serve_args(Path::new("C:/tmp/work"));
        let has_cms_param = args
            .iter()
            .any(|a| a.contains("CMSClassUnloading") || a.contains("UseConcMarkSweep"));
        let has_serial = args.iter().any(|a| a.contains("UseSerialGC"));
        assert!(
            !(has_cms_param && has_serial),
            "CMS 与 SerialGC 互斥，同时出现会让 JVM 启动失败：{args:?}"
        );
    }

    /// 堆上限必须落在合理区间，且 Xms 不大于 Xmx。
    #[test]
    fn 堆参数合理() {
        let cfg = RunnerConfig {
            java: PathBuf::from("java"),
            classpath: "x".into(),
            jar: PathBuf::from("a.jar"),
            class_name: "C".into(),
            ext: String::new(),
        };
        let args = cfg.serve_args(Path::new("C:/tmp/work"));

        let num = |flag: &str| -> Option<u32> {
            args.iter()
                .find_map(|a| a.strip_prefix(flag))
                .and_then(|v| v.trim_end_matches('m').parse::<u32>().ok())
        };

        let xmx = num("-Xmx").expect("必须有 -Xmx，否则小机器会被拖垮");
        assert!(
            (128..=4096).contains(&xmx),
            "-Xmx 超出合理区间：{xmx}"
        );

        // ## 单位不能省：这是踩过的坑
        //
        // `-Xmx640` 会被 JVM 当成 640 **字节**，启动时直接
        // `Too small maximum heap` 退出。曾因此让所有 JAR 源全部失效，
        // 而 GUI 版拿不到 stderr，症状只是「源进程已退出」。
        for flag in ["-Xmx", "-Xms"] {
            let raw = args
                .iter()
                .find(|a| a.starts_with(flag))
                .unwrap_or_else(|| panic!("缺少 {flag}"));
            assert!(
                raw.ends_with('m') || raw.ends_with('g'),
                "{flag} 必须带单位（m/g），否则被当作字节数：{raw}"
            );
        }

        if let Some(xms) = num("-Xms") {
            assert!(xms <= xmx, "-Xms({xms}) 不能大于 -Xmx({xmx})");
        }
    }
}
