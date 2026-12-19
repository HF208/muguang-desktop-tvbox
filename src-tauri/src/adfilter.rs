// adfilter.rs — 去广告：站点过滤 + 条目过滤 + 播放地址清洗
//
// ## 广告在这类软件里有哪几种形态
//
// 1. **假站点**：订阅里塞进来的纯广告站（名字像「福利」「加群」「推广」，
//    api 常是 `csp_Ad`/`csp_GG` 之类）。它们不提供内容，只在首页糊一堆图。
// 2. **假条目**：正常的站点里混进「广告位」条目——点进去没有剧集，
//    内容是「加群看片」「下载APP」。
// 3. **播放地址里的广告段**：m3u8 前几秒是贴片广告（源站插入），
//    或播放页里的跳转广告。
//
// 本模块只处理 **1 和 2**（可以静态判断、零副作用）。
// 第 3 种需要解析 m3u8 并重写播放列表，风险高（可能把正片也切掉），
// 后面单独做。
//
// ## 为什么用「规则 + 开关」而不是自动判断
//
// 「广告」没有可靠的技术定义。名字里带「广告」的站点可能真的有内容，
// 而广告站可能起个正常名字。所以：
// - 提供**保守的内置规则**（只匹配明显是广告的，宁漏不错杀）
// - 提供**用户自定义关键词**
// - 整个功能可一键关闭，且能查看「被过滤了什么」（可回溯）

use std::sync::atomic::{AtomicBool, Ordering};

/// 内置广告关键词（**保守**：只放明显不是片名的词）
///
/// 刻意不含「推荐」「福利」「精选」这类词 —— 它们在正常订阅里
/// 也常出现（如「推荐影片」），加了会误杀真站点。
const BUILTIN_KEYWORDS: &[&str] = &[
    "广告",
    "推广",
    "加群",
    "公告",
    "官网",
    "商务合作",
    "关注公众号",
    "扫码",
    "下载app",
    "下载APP",
    "点击进入",
];

static ENABLED: AtomicBool = AtomicBool::new(true);

/// 用户自定义关键词（启动时从配置载入）
static USER_KEYWORDS: parking_lot::RwLock<Vec<String>> = parking_lot::RwLock::new(Vec::new());

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn set_user_keywords(words: Vec<String>) {
    let mut w = USER_KEYWORDS.write();
    *w = words
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
}

pub fn user_keywords() -> Vec<String> {
    USER_KEYWORDS.read().clone()
}

/// 文本是否命中广告关键词。
///
/// 大小写不敏感；同时匹配内置词与用户词。
pub fn looks_like_ad(text: &str) -> bool {
    if !enabled() {
        return false;
    }
    let t = text.to_lowercase();
    for k in BUILTIN_KEYWORDS {
        if t.contains(&k.to_lowercase()) {
            return true;
        }
    }
    for k in USER_KEYWORDS.read().iter() {
        if t.contains(&k.to_lowercase()) {
            return true;
        }
    }
    false
}

/// 站点是否该被过滤掉。
///
/// **只看名字**，不看 key/api —— key 是源作者起的内部标识（如 `gg`、`ad`），
/// 拿它判断太容易误杀（`gg` 也可能是正常站的缩写）。
pub fn should_drop_site(name: &str) -> bool {
    looks_like_ad(name)
}

/// 条目是否该被过滤掉。
///
/// 同时看片名和备注：广告条目的 `vod_remarks` 常写「点击领福利」之类，
/// 而片名可能伪装成正常剧名。
pub fn should_drop_item(name: &str, remarks: Option<&str>) -> bool {
    if looks_like_ad(name) {
        return true;
    }
    if let Some(r) = remarks {
        if looks_like_ad(r) {
            return true;
        }
    }
    false
}

/// ## 坏站点黑名单（StackOverflowError 类）
///
/// 实测潇洒 84 个可搜站点里有 **10 个**在桌面 JVM 下必然抛
/// `java.lang.StackOverflowError`（搬运/爱盼/移动/即刻/双星/卡卡 等「4K」站，
/// 以及 觅盘/盘搜/酷乐/百酷/趣盘 等「搜索」站）。
///
/// 这是**源代码自身的无限递归**，不是我们调用错了：
/// 即使单线程单独调用、把栈加到 16MB 也照样溢出，重试毫无意义。
///
/// 影响：每次搜索这 10 个站点都会白等 12 秒超时，拖慢整轮搜索。
/// 所以这里记录一次「确认溢出」的站点，之后本轮会话内直接跳过。
static BROKEN_SITES: parking_lot::RwLock<Option<std::collections::HashSet<String>>> =
    parking_lot::RwLock::new(None);


/// ## 慢源（返回空且很耗时）
///
/// 实测潇洒订阅 81 个可搜 JAR 源里，`快映fox` 单次搜索 30~38 秒、`吉里动漫` 38 秒、
/// `赏月/巴士动漫` 21 秒、`茉莉` 11~14 秒，且**全部返回 0 条**。它们不报错
/// （所以进不了 BROKEN_SITES），却会长期占着外层并发位、把 JVM WORKERS 线程
/// 拖满，导致整轮搜索打满 40 秒全局超时、正常源（1~3 秒）反而大面积 pending。
///
/// 对策：记录「耗时 > 8 秒且结果为空」的源，**排序时放到最后**（不彻底拉黑 ——
/// 换个关键词也许有结果）。这样正常源先跑完，用户 2~5 秒就能看到绝大部分结果，
/// 慢源用剩余预算兜底，不再阻塞首屏。
static SLOW_EMPTY_SITES: parking_lot::RwLock<Option<std::collections::HashSet<String>>> =
    parking_lot::RwLock::new(None);

/// 记录一个「慢且空」的源（排序时靠后）。
pub fn mark_slow(site_key: &str) {
    let mut g = SLOW_EMPTY_SITES.write();
    if g.is_none() {
        *g = Some(std::collections::HashSet::new());
    }
    if let Some(s) = g.as_mut() {
        s.insert(site_key.to_string());
    }
}

/// 该源是否已知「慢且空」。
pub fn is_slow(site_key: &str) -> bool {
    SLOW_EMPTY_SITES
        .read()
        .as_ref()
        .map(|s| s.contains(site_key))
        .unwrap_or(false)
}

/// 记录一个确认坏掉的站点（下一轮搜索起跳过）。
pub fn mark_broken(site_key: &str) {
    let mut g = BROKEN_SITES.write();
    if g.is_none() {
        *g = Some(std::collections::HashSet::new());
    }
    if let Some(s) = g.as_mut() {
        s.insert(site_key.to_string());
    }
}

/// 该站点是否已被判定为坏（跳过它）。
pub fn is_broken(site_key: &str) -> bool {
    BROKEN_SITES
        .read()
        .as_ref()
        .map(|s| s.contains(site_key))
        .unwrap_or(false)
}

/// 当前已知坏站点数量（用于日志/体检展示）。
pub fn broken_count() -> usize {
    BROKEN_SITES.read().as_ref().map(|s| s.len()).unwrap_or(0)
}

pub fn broken_list() -> Vec<String> {
    BROKEN_SITES
        .read()
        .as_ref()
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default()
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 全局状态锁。
    ///
    /// ## 为什么必须加
    ///
    /// `enabled` / `USER_KEYWORDS` 都是**进程级全局变量**，而 cargo test
    /// 默认多线程并行跑。原来的「开关生效」测试里 `set_enabled(false)`
    /// 会让同一时刻在跑的「明显广告被识别」全部断言失败 ——
    /// 这是典型的测试互相污染，症状是**偶发**失败（取决于线程调度）。
    ///
    /// 所有会读写全局状态的测试都必须先拿这把锁。
    static GLOBAL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        // 前一个测试 panic 会毒化锁；这里直接忽略毒化继续，
        // 否则一个失败会连带后面所有测试都报毒化，掩盖真实原因。
        GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn 明显广告被识别() {
        let _g = lock();
        assert!(looks_like_ad("加群看片"));
        assert!(looks_like_ad("商务合作"));
        assert!(looks_like_ad("扫码下载APP"));
        assert!(looks_like_ad("公告"));
    }

    #[test]
    fn 正常片名不被误杀() {
        let _g = lock();
        // 这几个词里含「推广」「推荐」的近似，不能误判
        assert!(!looks_like_ad("庆余年"));
        assert!(!looks_like_ad("推荐影片"));
        assert!(!looks_like_ad("福利院的故事"));
        assert!(!looks_like_ad("我的幸福生活"));
    }

    #[test]
    fn 开关生效() {
        let _g = lock();
        set_enabled(false);
        assert!(!looks_like_ad("加群看片"));
        set_enabled(true);
        assert!(looks_like_ad("加群看片"));
    }

    #[test]
    fn 用户词生效() {
        let _g = lock();
        set_user_keywords(vec!["某站推广".into()]);
        assert!(looks_like_ad("这里有个某站推广"));
        set_user_keywords(vec![]);
    }
}
