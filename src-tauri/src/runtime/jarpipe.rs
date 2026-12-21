//! JAR 源执行管线：DEX → JAR → SpiderRunner。
//!
//! ## 为什么需要这一整套
//!
//! TVBox 生态的 `spider.jar` **不是标准 Java JAR**，而是 **Android DEX 格式**：
//! 解压后只有一个 `classes.dex`（magic `dex\n035`，Android Gradle 构建），
//! 没有任何 `.class` 文件。JVM 的 `Class.forName` 根本读不了它。
//!
//! 实测确认（摸鱼儿/王二小/潇洒/嗷呜 共用同一个 spider.jar）：
//! ```text
//! META-INF/ANDROID.RSA
//! META-INF/MANIFEST.MF     Created-By: Android Gradle 8.0.2
//! classes.dex              4364 KB
//! ```
//!
//! ## 管线（四步，每步都是实测踩出来的）
//!
//! 1. **DEX → JAR**：用 dex2jar 把 `classes.dex` 翻译成 JVM 字节码
//! 2. **准备 classpath**：安卓 stub + Spider 基类 + SpiderRunner + 第三方库
//!    （bcprov / okhttp / gson / jsoup / sqlite）
//! 3. **PATH shim**：安卓源会 `Runtime.exec("chmod")`，Windows 上不存在这个命令，
//!    需要造一个返回 0 的 `chmod.cmd` 垫片，否则初始化直接抛 IOException
//! 4. **`-Xverify:none`**：dex2jar 产物有 stackmap 缺失问题
//!    （`VerifyError: Expecting a stackmap frame`），JDK 13+ 已弃用该参数但仍可用
//!
//! ## 关键取舍
//!
//! - **转换只做一次**：结果按内容哈希缓存到 `runtime/jars/cache/<hash>.jar`
//! - **dex2jar 很慢**：实测 1.6MB dex 需 17 秒，大 jar（11MB）要几分钟。
//!   因此转换必须在后台做，且要能对用户显示进度
//! - **复用 WinBox 的运行时资产**：`jvm/` 下 dex2jar + stubs + libs + 精简 JRE 共 85MB，
//!   这套东西自己从零搭需要处理大量 Android API 打桩，没必要重复造

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::error::{Error, Result};

/// `runtime/jvm/` 下的全部资产路径。
#[derive(Debug, Clone)]
pub struct JvmPaths {
    /// 精简 JRE 的 java.exe
    pub java: PathBuf,
    /// dex2jar 的一堆 jar（`d2j/`）
    pub d2j_dir: PathBuf,
    /// 安卓 stub + SpiderRunner（`stubs/`）
    pub stubs_dir: PathBuf,
    /// 第三方库（`libs/`）
    pub libs_dir: PathBuf,
    /// PATH 垫片（`shim/`，含 chmod.cmd 等）
    pub shim_dir: PathBuf,
    /// 转换缓存目录
    pub cache_dir: PathBuf,
}

impl JvmPaths {
    pub fn from_root(root: &Path) -> Self {
        let jvm = root.join("runtime").join("jvm");
        JvmPaths {
            java: jvm.join("jre").join("bin").join("java.exe"),
            d2j_dir: jvm.join("d2j"),
            stubs_dir: jvm.join("stubs"),
            libs_dir: jvm.join("libs"),
            shim_dir: root.join("runtime").join("shim"),
            cache_dir: root.join("runtime").join("jars").join("cache"),
        }
    }

    /// 检查管线是否可用的最小条件。
    pub fn is_ready(&self) -> bool {
        self.java.exists() && self.d2j_dir.exists() && self.stubs_dir.exists()
    }

    /// 缺失项描述（供 UI 提示）。
    pub fn missing(&self) -> Vec<String> {
        let mut v = Vec::new();
        if !self.java.exists() {
            v.push(format!("JRE: {}", self.java.display()));
        }
        if !self.d2j_dir.exists() {
            v.push(format!("dex2jar: {}", self.d2j_dir.display()));
        }
        if !self.stubs_dir.exists() {
            v.push(format!("Android stubs: {}", self.stubs_dir.display()));
        }
        if !self.libs_dir.exists() {
            v.push(format!("依赖库: {}", self.libs_dir.display()));
        }
        v
    }

    /// SpiderRunner 的运行期 classpath。
    ///
    /// 顺序有意义：stubs 放最前，保证 SpiderRunner 和 Spider 基类优先从这里加载，
    /// 而不是从 spider.jar 里那份（可能不完整的）副本加载。
    pub fn runner_classpath(&self) -> String {
        let mut parts: Vec<String> = vec![
            self.stubs_dir.to_string_lossy().to_string(),
            self.stubs_dir.join("stubs.jar").to_string_lossy().to_string(),
            self.stubs_dir
                .join("shell-shim.jar")
                .to_string_lossy()
                .to_string(),
        ];
        if let Ok(rd) = std::fs::read_dir(&self.libs_dir) {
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
        parts.join(";")
    }

    /// dex2jar 的 classpath。
    pub fn d2j_classpath(&self) -> String {
        let mut jars: Vec<PathBuf> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.d2j_dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().map(|x| x == "jar").unwrap_or(false) {
                    jars.push(p);
                }
            }
        }
        jars.sort();
        jars.iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join(";")
    }
}

/// 把 DEX 格式的 spider.jar 翻译成 JVM 可加载的 jar。
///
/// 返回转换后的 jar 路径。已缓存则直接返回。
///
/// **耗时**：实测 1.6MB dex 约 17 秒，11MB dex 可达数分钟。
/// 调用方应放到后台任务，不要阻塞 UI。
pub async fn convert_dex_to_jar(
    paths: &JvmPaths,
    src: &Path,
    logger: &crate::log::Logger,
) -> Result<PathBuf> {
    // ★★ 2026-12-19：转换必须串行化（修「搜索不行」） ★★
    //
    // 一次聚合搜索会并发 acquire 同一个 jar 的十几个站点，每个 ProcessRuntime::start
    // 都会发现「转换缓存不存在」→ 同时起多个 dex2jar 进程写同一个 `.part.jar`，
    // 完成后各自 rename/删除同一路径：最后留下 22 字节的空 zip，或把已转好的缓存删掉。
    // 实测 13:29 潇洒订阅搜索：12 路并发转换竞态后，109 个站点共用的
    // 92a7c29d51ea6182 缓存被破坏，只剩 `...part.jar`（22B 空 zip），
    // 之后所有 JVM 都无法加载类，搜索只剩豆瓣兜底 8 条。
    //
    // 全局异步锁串行化所有转换；拿到锁后函数内会重查缓存（另一个任务可能刚转完），
    // 所以排队者只需等待一次转换、随后直接命中缓存。
    static CONVERT_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> =
        std::sync::OnceLock::new();
    let _convert_guard = CONVERT_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;

    if !paths.is_ready() {
        return Err(Error::Spawn(format!(
            "JAR 源运行时不完整，缺少：\n  {}",
            paths.missing().join("\n  ")
        )));
    }
    if !src.exists() {
        return Err(Error::NotFound(format!("jar 不存在：{}", src.display())));
    }

    // 缓存键：源文件大小 + 修改时间（比读全文算哈希快，且足够区分）
    let meta = std::fs::metadata(src)?;
    let stamp = format!(
        "{}_{}",
        meta.len(),
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );
    std::fs::create_dir_all(&paths.cache_dir)?;
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "spider".into());
    let cached = paths.cache_dir.join(format!("{stem}-{stamp}.jar"));
    logger.info("jar", &format!("[诊断] 缓存键 = {}", cached.display()));
    if cached.exists() {
        // ## 缓存必须校验，不能"存在就用"
        //
        // 实测事故：转换过程被中断（进程被强杀 / 磁盘满 / 用户中途清理），
        // 会留下一个 **0 字节的 .jar**。原来这里只判断 `exists()`，
        // 于是空文件被当成有效产物反复复用 —— 下游 JVM 加载时
        // 每个站点都抛 `java.lang.ClassNotFoundException`，
        // 表现为「整个订阅 110 个站点全部无法搜索」，而日志里
        // 还会显示"复用已转换的 jar"，看不出任何异常。
        //
        // 现在只有**合法的、含 .class 的 zip** 才复用；否则删掉重转。
        let usable = jar_is_usable(&cached);
        logger.info(
            "jar",
            &format!("[诊断] 缓存存在，usable={usable}，大小={}", std::fs::metadata(&cached).map(|m| m.len()).unwrap_or(0)),
        );
        if usable {
            logger.info("jar", &format!("复用已转换的 jar：{}", cached.display()));
            return Ok(cached);
        }
        logger.warn(
            "jar",
            &format!("缓存的转换产物无效（空文件或不是合法 jar），重新转换：{}", cached.display()),
        );
        let _ = std::fs::remove_file(&cached);
    }

    // 检查是不是本来就是普通 jar（少数源直接给 class 文件）
    if !is_dex_jar(src)? {
        logger.info("jar", "该 jar 已是 JVM 格式，跳过转换");
        return Ok(src.to_path_buf());
    }

    logger.info("jar", &format!("开始 DEX→JAR 转换：{}", src.display()));
    let started = std::time::Instant::now();

    let out = paths.cache_dir.join(format!("{stem}-{stamp}.part.jar"));
    let _ = std::fs::remove_file(&out);

    // 堆大小按 dex 体积自适应：WinBox 的实测结论是
    // 「-Xmx256m 处理 1MB 级 dex 可以，11.3MB 必然 OOM」。
    // 这里按 dex 大小 × 80 倍给，下限 1G，上限 6G。
    let dex_mb = dex_size_mb(src).unwrap_or(4);
    let heap = (dex_mb as u64 * 80).clamp(1024, 6144);

    let mut cmd = tokio::process::Command::new(&paths.java);
    cmd.arg(format!("-Xmx{heap}m"))
        .arg("-cp")
        .arg(paths.d2j_classpath())
        .arg("com.googlecode.dex2jar.tools.Dex2jarCmd")
        .arg("-f")
        .arg("-o")
        .arg(&out)
        .arg(src)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // 不弹控制台
    }

    let result = tokio::time::timeout(std::time::Duration::from_secs(600), cmd.output()).await;

    let output = match result {
        Err(_) => {
            let _ = std::fs::remove_file(&out);
            return Err(Error::Timeout(600_000));
        }
        Ok(Err(e)) => {
            return Err(Error::Spawn(format!("启动 dex2jar 失败：{e}")));
        }
        Ok(Ok(o)) => o,
    };

    if !output.status.success() || !out.exists() {
        let err = String::from_utf8_lossy(&output.stderr);
        let _ = std::fs::remove_file(&out);
        return Err(Error::Internal(format!(
            "dex2jar 转换失败（退出码 {}）：\n{}",
            output.status.code().unwrap_or(-1),
            err.lines().take(5).collect::<Vec<_>>().join("\n")
        )));
    }

    // ★★ 关键：dex2jar 只翻译 `classes.dex`，会把原始 jar 里的 `assets/**` 全丢掉 ★★
    //
    // 加固壳（嗷呜 `AowuShinidie` 等）的运行链是：
    //   `assets/woshinidie.bin`（加密载荷）→ ARM `.so` 的 JNI_OnLoad 用
    //   `AAssetManager_open("assets/…")` 读出来解密成真实 dex → DexClassLoader → 蜘蛛实例
    //
    // 这些壳的 Java 侧类（`NativeAmns.getSpider`）**全是 native 方法**，没有 assets 就
    // 什么都解不出来。实测痕迹（`装入 assets 0 个` → `getSpider 返回 null` →
    // 下游首个 `init()` 抛 `NullPointerException: … this.<字段> is null`）。
    //
    // 所以转换产物必须把原始 jar 的非 dex / 非签名条目原样搬回来，否则原生桥
    // 即使跑起来也拿不到载荷 —— 整条链路断在第一步。
    // ★ 先修 dex2jar 偶尔产出的非法 class（见 repair_malformed_classes）。
    //   必须在 rename 之前对 `out` 做，之后才会被搬入缓存。
    let repaired_classes = repair_malformed_classes(&out)?;
    if repaired_classes > 0 {
        logger.info(
            "jar",
            &format!("修复 dex2jar 产物中 {repaired_classes} 个非法 class（常量池重复 tag 字节）"),
        );
    }
    let carried = copy_payload_entries(&out, src)?;
    if carried > 0 {
        logger.info(
            "jar",
            &format!("已保留原始 jar 的 {carried} 个载荷条目（assets 等，加固壳解密所需）"),
        );
    }

    std::fs::rename(&out, &cached)?;
    logger.info(
        "jar",
        &format!(
            "转换完成，用时 {:.1}s，产物 {} MB",
            started.elapsed().as_secs_f64(),
            std::fs::metadata(&cached).map(|m| m.len()).unwrap_or(0) / 1024 / 1024
        ),
    );
    Ok(cached)
}

/// 判断一个已转换的 jar 是否可以复用。
///
/// ## 为什么不能只看文件存在
///
/// 转换可能被中断（进程被杀、磁盘满、用户清理），留下 0 字节或半截文件。
/// 这类文件被复用后，JVM 里没有任何类可加载，所有站点统一报
/// `ClassNotFoundException` —— 症状是「全部站点都无法搜索」，
/// 而日志显示"复用已转换的 jar"，极难定位。
///
/// 判据：
/// 1. 体积下限 1 KB（正常产物都是 MB 级）
/// 2. 是合法 zip（魔数 `PK`）
/// 3. 至少含一个 `.class` 条目（dex2jar 的产物必然有）
fn jar_is_usable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    if meta.len() < 1024 {
        return false;
    }
    let Ok(file) = std::fs::File::open(p) else {
        return false;
    };
    let Ok(mut zip) = zip::ZipArchive::new(file) else {
        return false;
    };
    // 有任意一个 .class 就算有效
    for i in 0..zip.len() {
        if let Ok(e) = zip.by_index(i) {
            if e.name().ends_with(".class") {
                return true;
            }
        }
    }
    false
}

/// 修 dex2jar 偶尔写出的**非法 class 文件**（常量池里多了一个 tag 字节）。
///
/// ## 为什么需要
///
/// 实测（2026-12-21，`f16cff022b42adb4` 那个 604 个类的转换产物）：
/// `com/github/catvod/spider/merge/f/اۭ.class` 的常量池第 213 项本该是
/// 「UTF8: java/lang/InterruptedException」，字节却是
///
/// ```text
/// 01 01 00 1e "java/lang/InterruptedException"
/// ^^ tag=1 后面多了一个 0x01
/// ```
///
/// JVM 只好把这 256 字节整段当字符串吞下去，后续解析全部错位，最后报
/// `java.lang.ClassFormatError: Unknown constant tag 50`。xref 里
/// `XBPQ`（射我 / 港城影视 / 片库 等）会引用这个类 → 整站详情失败。
///
/// 重新转换一次结果完全相同（确定性 bug），所以只能在产物上修：
/// 若常量池解析失败，就对每个「tag=1 且紧跟的字节也是 0x01」的项尝试删掉
/// 那个重复字节，重新解析通过才算修好。只有真正损坏的类别才会走到这里。
fn try_repair_class(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 10 || &data[0..4] != b"\xca\xfe\xba\xbe" {
        return None;
    }
    if class_constant_pool_end(data).is_some() {
        return None; // 合法 class，不碰
    }

    // 收集损坏前能解析到的各个 UTF8 常量起点（tag == 1 的位置）
    let count = u16::from_be_bytes([data[8], data[9]]) as usize;
    let mut starts: Vec<usize> = Vec::new();
    let mut i = 10usize;
    let mut idx = 1usize;
    while idx < count && i < data.len() {
        let start = i;
        let tag = data[i];
        i += 1;
        match tag {
            1 => {
                starts.push(start);
                if i + 2 > data.len() {
                    break;
                }
                let len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
                i += 2 + len;
            }
            3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => i += 4,
            5 | 6 => {
                i += 8;
                idx += 1;
            }
            7 | 8 | 16 | 19 | 20 => i += 2,
            15 => i += 3,
            _ => break,
        }
        idx += 1;
    }

    // 候选：UTF8 项的 tag 后面紧跟着另一个 0x01（重复写了一次 tag）
    for s in starts {
        if data.get(s + 1) == Some(&1) {
            let mut fixed = Vec::with_capacity(data.len() - 1);
            fixed.extend_from_slice(&data[..s + 1]);
            fixed.extend_from_slice(&data[s + 2..]);
            if class_constant_pool_end(&fixed).is_some() {
                return Some(fixed);
            }
        }
    }
    None
}

/// 按 JVM 规范走一遍常量池，返回常量池之后的偏移；非法则返回 None。
fn class_constant_pool_end(data: &[u8]) -> Option<usize> {
    if data.len() < 10 || &data[0..4] != b"\xca\xfe\xba\xbe" {
        return None;
    }
    let count = u16::from_be_bytes([data[8], data[9]]) as usize;
    if count == 0 {
        return None;
    }
    let mut i = 10usize;
    let mut idx = 1usize;
    while idx < count {
        if i >= data.len() {
            return None;
        }
        let tag = data[i];
        i += 1;
        match tag {
            1 => {
                if i + 2 > data.len() {
                    return None;
                }
                let len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
                i += 2;
                if i + len > data.len() {
                    return None;
                }
                i += len;
            }
            3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => i += 4,
            5 | 6 => {
                i += 8;
                idx += 1; // long / double 占两个槽位
            }
            7 | 8 | 16 | 19 | 20 => i += 2,
            15 => i += 3,
            _ => return None,
        }
        if i > data.len() {
            return None;
        }
        idx += 1;
    }
    Some(i)
}

/// 扫描整个转换产物，修掉能修的非法 class，返回修复数量。
fn repair_malformed_classes(jar: &Path) -> Result<usize> {
    use std::io::{Read, Write};

    let file = std::fs::File::open(jar)?;
    let mut zin = zip::ZipArchive::new(file)
        .map_err(|e| Error::Internal(format!("打开转换产物失败：{e}")))?;
    let mut entries: Vec<(String, bool, Vec<u8>)> = Vec::with_capacity(zin.len());
    let mut repaired = 0usize;
    for i in 0..zin.len() {
        let mut f = match zin.by_index(i) {
            Ok(f) => f,
            Err(_) => continue,
        };
        let name = f.name().to_string();
        let is_dir = f.is_dir();
        let mut buf = Vec::new();
        if !is_dir {
            f.read_to_end(&mut buf)?;
            if name.ends_with(".class") {
                if let Some(fixed) = try_repair_class(&buf) {
                    buf = fixed;
                    repaired += 1;
                }
            }
        }
        entries.push((name, is_dir, buf));
    }
    if repaired == 0 {
        return Ok(0);
    }

    let tmp = jar.with_extension("repair.part");
    let _ = std::fs::remove_file(&tmp);
    {
        let out_file = std::fs::File::create(&tmp)?;
        let mut writer = zip::ZipWriter::new(out_file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, is_dir, buf) in &entries {
            if *is_dir {
                let _ = writer.add_directory(name.as_str(), opts);
            } else {
                writer
                    .start_file(name.as_str(), opts)
                    .map_err(|e| Error::Internal(format!("写修复后的 jar 失败：{e}")))?;
                writer.write_all(buf)?;
            }
        }
        writer
            .finish()
            .map_err(|e| Error::Internal(format!("收尾修复后的 jar 失败：{e}")))?;
    }
    std::fs::remove_file(jar)?;
    std::fs::rename(&tmp, jar)?;
    Ok(repaired)
}


///
/// 搬的是**载荷**：`assets/**`（加固壳的加密数据、随包 `.so`），以及其它非 `.dex`、
/// 非 `META-INF/` 的资源。跳过项及原因：
/// - `classes.dex` / `*.dex`：已由 dex2jar 翻译成 `.class`，再放进去没意义
/// - `META-INF/`：安卓签名（`ANDROID.RSA` 等），在 JVM 侧既无效又可能干扰
///
/// 保留**原始压缩方式**（`.so` 常是 store），避免破坏壳对条目大小的预期。
///
/// 返回搬入的条目数（0 表示无需搬运，此时不改写 `dst`）。
fn copy_payload_entries(dst: &Path, src: &Path) -> Result<usize> {
    use std::io::{Read, Write};

    let src_file = std::fs::File::open(src)?;
    let mut src_zip = zip::ZipArchive::new(src_file)
        .map_err(|e| Error::Internal(format!("读取原始 jar 失败：{e}")))?;

    // 先收集需要搬运的条目（名字 + 是否目录 + 内容）
    let mut carried: Vec<(String, bool, Vec<u8>)> = Vec::new();
    for i in 0..src_zip.len() {
        let mut f = match src_zip.by_index(i) {
            Ok(f) => f,
            Err(_) => continue,
        };
        let name = f.name().to_string();
        let is_dir = f.is_dir();
        if !is_dir {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".dex") || lower.starts_with("meta-inf/") {
                continue;
            }
        } else if !name.starts_with("assets/") {
            // 目录只搬 assets/ 下的，其余目录（com/ 等）由转换产物自己带
            continue;
        }
        let mut buf = Vec::new();
        if !is_dir {
            f.read_to_end(&mut buf)
                .map_err(|e| Error::Internal(format!("读取 jar 条目 {name} 失败：{e}")))?;
        }
        carried.push((name, is_dir, buf));
    }
    if carried.is_empty() {
        return Ok(0);
    }

    // 已存在于 dst 的条目不再覆盖（理论上转换产物不含 assets，这里做防御）
    let existing: std::collections::HashSet<String> = {
        let f = std::fs::File::open(dst)?;
        let mut z = zip::ZipArchive::new(f)
            .map_err(|e| Error::Internal(format!("读取转换产物失败：{e}")))?;
        (0..z.len())
            .filter_map(|i| z.by_index(i).ok().map(|x| x.name().to_string()))
            .collect()
    };

    let tmp = dst.with_extension("carry.part");
    let _ = std::fs::remove_file(&tmp);

    let mut n = 0usize;
    {
        let dst_file = std::fs::File::open(dst)?;
        let mut dst_zip = zip::ZipArchive::new(dst_file)
            .map_err(|e| Error::Internal(format!("打开转换产物失败：{e}")))?;
        let out_file = std::fs::File::create(&tmp)?;
        let mut writer = zip::ZipWriter::new(out_file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);

        for i in 0..dst_zip.len() {
            let mut f = match dst_zip.by_index(i) {
                Ok(f) => f,
                Err(_) => continue,
            };
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)?;
            let name = f.name().to_string();
            if f.is_dir() {
                let _ = writer.add_directory(name, opts);
            } else {
                writer
                    .start_file(name, opts)
                    .map_err(|e| Error::Internal(format!("写转换产物失败：{e}")))?;
                writer.write_all(&buf)?;
            }
        }

        for (name, is_dir, buf) in &carried {
            if existing.contains(name) {
                continue;
            }
            if *is_dir {
                let _ = writer.add_directory(name.as_str(), opts);
            } else {
                writer
                    .start_file(name.as_str(), opts)
                    .map_err(|e| Error::Internal(format!("写载荷条目失败：{e}")))?;
                writer.write_all(buf)?;
                n += 1;
            }
        }

        writer
            .finish()
            .map_err(|e| Error::Internal(format!("收尾转换产物失败：{e}")))?;
    }
    // `finish()` 已消费 writer 并释放底层句柄；
    // Windows 上必须确保没有任何句柄开着才能替换文件
    std::fs::remove_file(dst)?;
    std::fs::rename(&tmp, dst)?;
    Ok(n)
}

/// 判断一个 jar 是 DEX 格式（只有 classes.dex）还是普通 JVM jar。
pub fn is_dex_jar(path: &Path) -> Result<bool> {
    let file = std::fs::File::open(path)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| Error::Internal(format!("读取 jar 失败：{e}")))?;

    let mut has_dex = false;
    let mut has_class = false;
    for i in 0..zip.len() {
        if let Ok(name) = zip.by_index(i).map(|f| f.name().to_string()) {
            if name == "classes.dex" {
                has_dex = true;
            } else if name.ends_with(".class") && !name.starts_with("META-INF") {
                has_class = true;
            }
        }
        if has_dex && has_class {
            break;
        }
    }
    // 有 dex 且没有 class → 纯 DEX，需要转换
    Ok(has_dex && !has_class)
}

/// 读 dex 的体积（MB），用于决定 dex2jar 的堆大小。
fn dex_size_mb(path: &Path) -> Option<u32> {
    let file = std::fs::File::open(path).ok()?;
    let mut zip = zip::ZipArchive::new(file).ok()?;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).ok()?;
        if f.name() == "classes.dex" {
            return Some((f.size() / 1024 / 1024).max(1) as u32);
        }
    }
    None
}

/// 内嵌的「exit 0」垫片可执行文件（zip 存档，内含 `shim.exe`）。
///
/// 由 `rustc` 编译的一个空 `main`（`std::process::exit(0)`），
/// release + `opt-level="z"` + `lto` + `strip` + `panic="abort"`，
/// 体积 103936 字节，zip 压缩后 54327 字节。
///
/// ## 为什么必须内嵌一个**真** exe
///
/// 安卓源（尤其带 Guard/fish 壳的）会 `Runtime.exec("chmod", ...)` 给
/// 自己解压出来的 `.so` 加执行位。Windows 没有 chmod，所以要造垫片。
///
/// 但**只造 `chmod.cmd` 是无效的**：
///   · `cmd.exe` 查命令时按 `PATHEXT` 自动补 `.cmd`，命令行里能用；
///   · Java 的 `Runtime.exec` 走 `CreateProcessW`，它**只自动补 `.exe`**，
///     完全不认 `PATHEXT`。
///
/// 实测对比（PATH 里都有 shim、里面只有 chmod.cmd）：
/// ```text
/// cmd /c chmod 755 x      → 成功
/// CreateProcess("chmod")  → error=2 系统找不到指定的文件
/// ```
/// 日志里反复出现的
/// `Cannot run program "chmod": CreateProcess error=2` 就是这条。
///
/// 手写最小 PE 也不行：缺数据目录/校验字段的 PE 会被加载器
/// 拒成「不是有效的 Win32 应用程序」(os error 193)。所以这里用
/// 真编译出来的 exe，稳定可靠。
const SHIM_EXE_ZIP: &[u8] = include_bytes!("shim_exit0.zip");


/// 把 JAR 里的 ARM 原生库解压到 `<work_dir>/so/`。
///
/// ## 为什么必须做
///
/// Guard 系订阅（嗷呜 / 摸鱼儿 / 王二小 / 饭太硬）的 jar 是
/// 「dex + 加密载荷 + ARM `.so`」结构。壳代码用 `findGuardSo()`
/// 去 `tvbox.native.work/<jar>/so/` 找 `.so`：
///
/// ```text
/// 找到   → InitOrigin.e = 解密器 → FishCrypto 链正常 → init() 成功
/// 找不到 → InitOrigin.e = null  → homeContent 抛 NPE → 站点全废
/// ```
///
/// 实测这四个订阅的 `runtime/work/<站点>/` 下**一个 so 目录都没有**，
/// 所以它们的所有站点都打不开。日志里唯一线索是那句外观无害的
/// 「fish 壳 initSafe 失败（按无 fish 壳继续）」。
///
/// ## 解压规则
///
/// jar 里的路径不统一，实测见过这些形态：
/// - `assets/wexguard_v7.so`（王二小 / 饭太硬 / 摸鱼儿）
/// - `assets/FishGuard-v8.so`
/// - `lib/arm64-v8a/libxxx.so`
/// - `lib/armeabi-v7a/libxxx.so`
///
/// 统一**平铺**到 `<work_dir>/so/` 下（壳按文件名找，不按子目录），
/// 同时保留原相对路径层级（有些壳会按 `assets/xxx.so` 再找一遍）。
/// 两条路都铺一份，代价只是几十 KB 的重复。
///
/// 返回解压出的文件数（0 表示这个 jar 没有原生库，属正常情况）。
pub fn extract_native_libs(jar: &Path, work_dir: &Path) -> Result<usize> {
    use std::io::Read;

    let so_dir = work_dir.join("so");
    // 已经解过就不重复做（每次启动都解一遍会拖慢冷启动）
    if let Ok(rd) = std::fs::read_dir(&so_dir) {
        if rd.flatten().any(|e| {
            e.path()
                .extension()
                .map(|x| x.eq_ignore_ascii_case("so"))
                .unwrap_or(false)
        }) {
            return Ok(0);
        }
    }

    let f = std::fs::File::open(jar)
        .map_err(|e| Error::Internal(format!("打开 jar 失败（{}）：{e}", jar.display())))?;
    let mut z = zip::ZipArchive::new(f)
        .map_err(|e| Error::Internal(format!("读取 jar 失败（{}）：{e}", jar.display())))?;

    // 先全读出来再统一落盘：zip 的读取是独占的，边读边写更啰嗦
    let mut payloads: Vec<(String, Vec<u8>)> = Vec::new();
    for i in 0..z.len() {
        let mut entry = match z.by_index(i) {
            Ok(x) => x,
            Err(_) => continue,
        };
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        let lower = name.to_ascii_lowercase();
        if !lower.ends_with(".so") {
            continue;
        }
        let mut buf = Vec::with_capacity(entry.size() as usize);
        if entry.read_to_end(&mut buf).is_err() {
            continue;
        }
        payloads.push((name, buf));
    }
    if payloads.is_empty() {
        return Ok(0);
    }

    std::fs::create_dir_all(&so_dir)?;
    let mut n = 0usize;
    for (name, buf) in payloads {
        // 平铺：只取文件名
        let base = name.rsplit('/').next().unwrap_or(&name).to_string();
        if base.is_empty() {
            continue;
        }
        let flat = so_dir.join(&base);
        if std::fs::write(&flat, &buf).is_ok() {
            n += 1;
        }
        // 再按原相对路径铺一份（`assets/<x>.so` 这种壳会按原路径找）
        let nested = so_dir.join(&name);
        if nested != flat {
            if let Some(parent) = nested.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&nested, &buf);
        }
    }
    Ok(n)
}

/// 确保 PATH 垫片存在（安卓源会 exec `chmod`，Windows 没有这个命令）。
///
/// 返回垫片目录，调用方需把它加到子进程的 PATH 最前面。
///
/// ## 每个名字同时生成 `.exe` 和 `.cmd`
///
/// - `.exe`：给 `CreateProcess`（Java `Runtime.exec`）用 —— **这才是关键的那个**；
/// - `.cmd`：给 shell 里手敲 / `cmd /c` 用，顺手保留。
///
/// 以前只生成 `.cmd`，于是 `Runtime.exec("chmod")` 一直失败，带壳源
/// 初始化时每次都要白抛一趟 IOException，还可能让后续步骤拿不到
/// 已就绪的 native 库。
pub fn ensure_shims(shim_dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(shim_dir)?;
    // 解压内嵌的 exit-0 垫片（zip 存档；项目已有 zip 依赖，不引入新库）
    let exe_bytes: Vec<u8> = {
        let cur = std::io::Cursor::new(SHIM_EXE_ZIP);
        let mut ar = zip::ZipArchive::new(cur)
            .map_err(|e| Error::Internal(format!("打开 chmod 垫片存档失败：{e}")))?;
        let mut f = ar
            .by_name("shim.exe")
            .map_err(|e| Error::Internal(format!("chmod 垫片存档里缺少 shim.exe：{e}")))?;
        let mut out = Vec::with_capacity(f.size() as usize);
        std::io::Read::read_to_end(&mut f, &mut out)
            .map_err(|e| Error::Internal(format!("解压 chmod 垫片失败：{e}")))?;
        out
    };
    // 这些命令在 Android 上用于改权限/跑 shell，Windows 上没有对应语义，
    // 直接返回成功即可（不返回成功的话源初始化会抛 IOException 而整个失败）
    for name in ["chmod", "chown", "sh", "busybox", "toybox"] {
        // 真 exe：CreateProcess 只认 .exe
        let exe = shim_dir.join(format!("{name}.exe"));
        // 大小不符就重写：升级后垫片可能换了版本，旧文件不能继续用
        let need_write = match std::fs::metadata(&exe) {
            Ok(m) => m.len() != exe_bytes.len() as u64,
            Err(_) => true,
        };
        if need_write {
            std::fs::write(&exe, &exe_bytes)?;
        }
        // cmd 垫片：给 shell 用，保留
        let cmd = shim_dir.join(format!("{name}.cmd"));
        if !cmd.exists() {
            std::fs::write(&cmd, "@echo off\r\nexit /b 0\r\n")?;
        }
    }
    Ok(shim_dir.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一个只有常量池的最小 class 文件（魔数 + 版本 + cp + 空的尾部标记）。
    fn fake_class(cp_entries: &[Vec<u8>]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(b"\xca\xfe\xba\xbe");
        b.extend_from_slice(&[0, 0]); // minor
        b.extend_from_slice(&[0, 50]); // major = Java 6
        b.extend_from_slice(&((cp_entries.len() + 1) as u16).to_be_bytes());
        for e in cp_entries {
            b.extend_from_slice(e);
        }
        b.extend_from_slice(&[0, 0, 0, 0]); // access_flags ... 占位，解析器不管
        b
    }

    fn utf8_entry(s: &str) -> Vec<u8> {
        let mut e = vec![1u8];
        e.extend_from_slice(&(s.len() as u16).to_be_bytes());
        e.extend_from_slice(s.as_bytes());
        e
    }

    #[test]
    fn 非法class_重复的tag字节能被修复() {
        // 复现实测形态：tag=1 后面多写了一个 0x01，再是长度与字符串
        let mut bad = utf8_entry("java/lang/InterruptedException");
        bad.insert(1, 1); // 在 tag 后插入重复的 0x01
        let data = fake_class(&[utf8_entry("A"), bad, utf8_entry("B")]);
        assert!(
            class_constant_pool_end(&data).is_none(),
            "原样的损坏 class 必须解析失败"
        );
        let fixed = try_repair_class(&data).expect("应能修好重复 tag 字节");
        assert!(class_constant_pool_end(&fixed).is_some());
        assert_eq!(fixed.len(), data.len() - 1);
        // 正常 class 不该被改
        assert!(try_repair_class(&fake_class(&[utf8_entry("ok")])).is_none());
    }

    #[test]
    fn 路径推导正确() {
        let root = PathBuf::from(r"D:\app");
        let p = JvmPaths::from_root(&root);
        assert!(p.java.to_string_lossy().contains("jre"));
        assert!(p.d2j_dir.to_string_lossy().contains("d2j"));
        assert!(p.runner_classpath().contains("stubs"));
    }

    #[test]
    fn 不完整路径能列出缺失项() {
        let p = JvmPaths::from_root(&PathBuf::from(r"Z:\nonexistent"));
        assert!(!p.is_ready());
        assert!(!p.missing().is_empty());
    }

    #[test]
    fn 垫片可创建() {
        let dir = std::env::temp_dir().join("mh-shim-test");
        let _ = std::fs::remove_dir_all(&dir);
        let out = ensure_shims(&dir).unwrap();
        assert!(out.join("chmod.cmd").exists());
        let content = std::fs::read_to_string(out.join("chmod.cmd")).unwrap();
        assert!(content.contains("exit /b 0"), "垫片必须返回成功");
        // ## 关键：必须有真 exe
        //
        // Java 的 `Runtime.exec("chmod")` 走 CreateProcessW，它只自动补
        // `.exe`、不认 PATHEXT —— 只有 .cmd 时永远找不到（error=2）。
        let exe = out.join("chmod.exe");
        assert!(exe.exists(), "必须生成 chmod.exe，否则 Runtime.exec 找不到");
        let bytes = std::fs::read(&exe).unwrap();
        assert_eq!(&bytes[0..2], b"MZ", "必须是合法 PE 文件");
        assert!(bytes.len() > 0x200);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 生成的 exe 必须真的能被 CreateProcess 找到并成功退出。
    ///
    /// 这条测试是「壳初始化抛 chmod IOException」的直接守卫：
    /// 只断言文件存在是不够的 —— 以前只写 .cmd 时文件也在，
    /// 但 `Runtime.exec` 照样找不到。
    #[cfg(windows)]
    #[test]
    fn 垫片exe能被进程启动() {
        let dir = std::env::temp_dir().join("mh-shim-exec-test");
        let _ = std::fs::remove_dir_all(&dir);
        let out = ensure_shims(&dir).unwrap();
        let exe = out.join("chmod.exe");
        // 直接执行：CreateProcess 路径，不经过 shell
        let st = std::process::Command::new(&exe)
            .args(["755", "/tmp/x"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        match st {
            Ok(s) => assert_eq!(s.code(), Some(0), "垫片 exe 必须返回退出码 0"),
            Err(e) => panic!("垫片 exe 无法启动：{e}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
