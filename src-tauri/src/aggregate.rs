//! 多源聚合搜索。
//!
//! ## 为什么需要这个
//!
//! 单个源搜不到片是很常见的：片名翻译差异、源站抽风、源里就是没收这部。
//! 用户的期待是「输一个片名，谁有就出谁的」，而不是「先猜哪个站有再换源搜」。
//!
//! ## 设计要点
//!
//! 1. **全并发**：所有可搜源同时发起，而不是串行等待。
//!    串行 10 个源 × 3 秒超时 = 最坏 30 秒，用户早就走了。
//! 2. **独立超时**：单源超时不影响其它源，超时的源标记出来但不阻塞结果。
//! 3. **按结果数排序**：结果多的源通常匹配度更高，排在前面。
//! 4. **失败可解释**：每个源都返回自己的状态（成功/超时/无结果/出错），
//!    UI 才能告诉用户「3 个源超时了」而不是干等。
//! 5. **限流**：同时最多 `MAX_CONCURRENCY` 个源在查，避免拉起过多进程。
//!    （每个进程外源约 40–120MB，一次全拉会打爆内存）

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::stream::{FuturesUnordered, StreamExt};
use tokio::sync::Semaphore;

use crate::model::{Item, Site};
use crate::runtime::pool::RuntimePool;

/// 同时查询的源上限（外层并发）。
///
/// ## 必须与 JVM 全局上限相称
///
/// 内层 `PER_HOST_CONCURRENCY` 只限制**同一个 JVM 内**的并发，管不到
///「同时开几个 JVM」。而 JAR 源是「一份 jar 一个 JVM」，所以外层放多少
/// 并发，就可能拉起多少个 JVM。
///
/// 实测教训：原来是 48，搜一个词直接启动了 **95 个 JVM**
/// （每个 `-Xms` 实占内存），整机卡死。
///
/// 现在压到 12：配合 `process.rs` 的 `MAX_LIVE_JVM = 8` 硬闸门，
/// 最多 8 个 JVM 并存。搜索会比以前慢一些，但不会再卡死机器。
/// 并发从 12 提到 24：大型聚合订阅有 150+ 个源，配合 DoH 后多数源
/// 1~4 秒内返回，需要更高的并行度才能在全局预算内覆盖尽可能多的站点；
/// 与进程池 MAX_LIVE_PROCS_HARD=24 对齐，JVM 仍有 MAX_LIVE_JVM 硬闸门保护。
const MAX_CONCURRENCY: usize = 24;
/// 单源搜索超时。
///
/// 共享 JVM 内并发压到了 6（蜘蛛代码非线程安全，高并发会抛
/// ArrayStoreException），所以单个源排队时间变长。
/// 给 12 秒：既能让源算完，又不会让卡死的源长期占位。
const PER_SOURCE_TIMEOUT_MS: u64 = 20_000;
/// 整体搜索超时（兜底）。
///
/// 84 个源、共享 JVM 内并发 6、单源上限 12 秒：
/// 最坏情况 84/6 × 12 ≈ 168 秒，但绝大多数源 1~3 秒就回，
/// 实测 15 秒左右能跑完。给 40 秒兜底，兼顾慢源与用户耐心。
const GLOBAL_TIMEOUT_MS: u64 = 60_000;

/// 单个源的搜索结果。
#[derive(Debug, Clone)]
pub struct SourceResult {
    pub site_key: String,
    pub site_name: String,
    /// 命中的条目
    pub items: Vec<Item>,
    /// ok | timeout | empty | error
    pub status: &'static str,
    /// 错误说明（status != ok 时有值）
    pub message: Option<String>,
    pub elapsed_ms: u64,
}

/// 聚合搜索的完整结果。
#[derive(Debug, Clone)]
pub struct AggregatedResult {
    /// 按源分组的命中（只保留有结果的源，按结果数降序）
    pub groups: Vec<SourceResult>,
    /// 所有失败/空结果的源（供 UI 提示「3 个源未响应」）
    pub failed: Vec<SourceResult>,
    /// 总命中数
    pub total_items: usize,
    /// 参与搜索的源数
    pub scanned_sources: usize,
    /// 总耗时
    pub elapsed_ms: u64,
}

/// 选出真正允许进入聚合搜索的源。
///
/// 除源自身声明 `searchable`、未永久损坏外，**一律排除各订阅里的豆瓣 / 片单
/// 元数据源**：它们只提供榜单、评分与简介，不是可播片源，搜索结果页不接入。
/// `commands::search_aggregate` 在传入前已按同一判据剔除；这里再兜底，保证
/// 复用 `search_all` 的自动换源等入口也不会把豆瓣站当成搜索目标。
pub(crate) fn filter_search_targets(sites: Vec<Site>) -> Vec<Site> {
    sites
        .into_iter()
        .filter(|s| s.searchable)
        // 跳过已被判定为「永久损坏」的站点（StackOverflowError 类）。
        // 它们每次都会超时/报错，纯粹拖慢搜索。
        .filter(|s| !crate::adfilter::is_broken(&s.key))
        // 各订阅的豆瓣 / 片单站点：不出现在聚合搜索目标、结果与失败列表里。
        .filter(|s| !crate::douban_search::is_douban_meta(&s.key, &s.name))
        .collect()
}

/// 对所有可搜索的源并发执行搜索。
///
/// `quick` 传给源表示「只要快速结果」（部分源支持跳过详情页探测，能快数倍）。
///
/// `on_result`：**流式回调**。每有一个源返回就立刻调用一次，
/// 让界面边搜边显示。没有它的话，用户必须等最慢的源（最多 15 秒）
/// 才能看到任何结果 —— 那是「搜索太慢」的直接原因。
pub async fn search_all<F>(
    pool: Arc<RuntimePool>,
    sites: Vec<Site>,
    keyword: String,
    quick: bool,
    on_result: Option<F>,
) -> AggregatedResult
where
    F: Fn(&SourceResult) + Send + Sync,
{
    let started = Instant::now();

    // 只搜真正可播的源；各订阅的豆瓣 / 片单元数据源在此彻底排除。
    let mut targets: Vec<Site> = filter_search_targets(sites);

    /**
     * 按「预期出结果的速度」排序。
     *
     * 聚合搜索有整体超时，**谁先跑谁就有机会出结果**。冷启动一个 JVM
     * 要 2~5s，冷启动 Node/Python 也要 1~3s，而已经启动过的源（池里有
     * 实例）几乎秒回。所以把「可能秒回」的排前面，能在超时前拿到更多结果。
     *
     * 排序键（越小越先跑）：
     * 1. `health == ok`   —— 之前探测通过，池里大概已有实例
     * 2. `health == slow` —— 能用但慢
     * 3. 其它（unknown/dead）
     *
     * 同档内再让 `py`/`js` 优先于 `jar`：JAR 源要起完整 JVM，
     * 冷启动成本明显高于 Node/Python。
     */
    let kind_rank = |s: &Site| -> u8 {
        match s.kind {
            // CMS 采集站排最前：进程内 HTTP，几百毫秒就回，
            // 比任何要冷启动的运行时都快，让它先跑能显著提早出结果。
            // 猫爪站点同样走进程内 HTTP（插件服务常驻），同属最快档。
            crate::model::RuntimeKind::Cms | crate::model::RuntimeKind::Catpaw => 0,
            crate::model::RuntimeKind::Py | crate::model::RuntimeKind::Js => 1,
            crate::model::RuntimeKind::Drpy => 2,
            crate::model::RuntimeKind::Jar => 3,
            crate::model::RuntimeKind::Builtin => 4,
        }
    };
    let health_rank = |s: &Site| -> u8 {
        match s.health {
            crate::model::Health::Ok => 0,
            crate::model::Health::Slow => 1,
            crate::model::Health::Unknown => 2,
            crate::model::Health::Dead => 3,
        }
    };
    targets.sort_by(|a, b| {
        // 已知「慢且空」的源排最后（不阻塞正常源）
        crate::adfilter::is_slow(&a.key)
            .cmp(&crate::adfilter::is_slow(&b.key))
            .then_with(|| health_rank(a).cmp(&health_rank(b)))
            .then_with(|| kind_rank(a).cmp(&kind_rank(b)))
    });

    // ## JAR 源按 jar 交错排列（修「大部分网盘站点搜不到」）
    //
    // 排序把同一 jar 的站点排在一起，而「一份 jar 一个共享 JVM」、
    // 全局上限只有 6 —— 后面的 jar 整批抢不到名额，且顺序固定，
    // 重搜多少次结果都一样。交错派发让前 6 个名额覆盖 6 个不同 jar。
    //
    // 详见 `interleave_by_jar` 的文档（含实测日志与取舍说明）。
    {
        // `Site` 不带 jar 路径（那在 `SourceSpec` 里），先建 key → jar 映射
        let jar_of: std::collections::HashMap<String, String> = pool
            .all_specs()
            .await
            .into_iter()
            .filter(|s| matches!(s.kind, crate::model::RuntimeKind::Jar))
            .map(|s| (s.key.clone(), s.jar.clone()))
            .collect();
        targets = interleave_by_jar(targets, &jar_of);
    }

    let scanned = targets.len();

    // ## 源数上限
    //
    // 之前取 64，而潇洒一个订阅就有 84 个可搜站点 ——
    // 每次搜索固定丢掉 20 个源，用户感觉「站点太少」。
    //
    // 共享 JVM 内并发现在是 24（对齐 SpiderRunner 的线程池），
    // 84 个源约 3.5 轮、10 秒内可跑完，所以放宽到 128，
    // 单个订阅可以完整覆盖；跨全部订阅（514 个可搜）时才会截断。
    // 快播订阅现在有 155 个可搜站点，旧上限 128 会把尾部 27 个源直接
    // 截断、永远搜不到（「他们搜索功能坏了」的根因之一）。放宽到 256，
    // 单订阅 150+ 源可完整覆盖；全部订阅场景仍会按上限截断。
    const MAX_TARGETS: usize = 256;
    if targets.len() > MAX_TARGETS {
        targets.truncate(MAX_TARGETS);
    }

    if targets.is_empty() {
        return AggregatedResult {
            groups: Vec::new(),
            failed: Vec::new(),
            total_items: 0,
            scanned_sources: 0,
            elapsed_ms: 0,
        };
    }

    let sem = Arc::new(Semaphore::new(MAX_CONCURRENCY));
    let mut futs = FuturesUnordered::new();

    // 先留一份 (key, name) 快照：后面要用它算出哪些源「排队没轮到」。
    // 必须在 targets 被消费之前取。
    let all_targets: Vec<(String, String)> = targets
        .iter()
        .map(|s| (s.key.clone(), s.name.clone()))
        .collect();

    // 已经返回过结果的源（含流式超时后仍在途的不能重复补 pending）。
    let mut done_keys: std::collections::HashSet<String> = std::collections::HashSet::new();

    for site in targets {
        let pool = pool.clone();
        let sem = sem.clone();
        let kw = keyword.clone();
        futs.push(async move {
            let _permit = sem.acquire().await.ok();
            search_one(pool, site, kw, quick).await
        });
    }

    let mut collected: Vec<SourceResult> = Vec::new();
    let deadline = std::time::Duration::from_millis(GLOBAL_TIMEOUT_MS);

    loop {
        let remaining = deadline.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, futs.next()).await {
            Ok(Some(r)) => {
                done_keys.insert(r.site_key.clone());
                // 流式回调：每有一条结果就立刻交给调用方，
                // 让界面能边搜边显示，而不是等最慢的源（15 秒）才全部出现。
                if let Some(cb) = &on_result {
                    cb(&r);
                }
                collected.push(r);
            }
            Ok(None) => break, // 全部完成
            Err(_) => break,   // 全局超时
        }
    }

    // ## 把「排队没轮到」的源也记进结果
    //
    // 原来全局超时直接 break，剩下的源**连一条失败记录都没有** ——
    // 界面上表现为「0 个源、什么都没有」，用户完全不知道发生了什么，
    // 也分不清是源坏了还是根本没查。
    //
    // 84 个 JAR 源 × 冷启动 2~10s，12 路并发根本跑不完 25 秒预算，
    // 实测一半以上的源都落在这个盲区里。
    for (key, name) in all_targets {
        if done_keys.contains(&key) {
            continue;
        }
        collected.push(SourceResult {
            site_key: key,
            site_name: name,
            items: Vec::new(),
            status: "pending",
            message: Some("排队等待中，本轮未轮到（可缩小订阅范围或稍后重试）".into()),
            elapsed_ms: 0,
        });
    }

    // 分组：有结果的按数量降序在前，其余按耗时降序
    let mut groups: Vec<SourceResult> = collected
        .iter()
        .filter(|r| !r.items.is_empty())
        .cloned()
        .collect();
    groups.sort_by(|a, b| {
        b.items
            .len()
            .cmp(&a.items.len())
            .then(a.elapsed_ms.cmp(&b.elapsed_ms))
    });

    let mut failed: Vec<SourceResult> = collected
        .into_iter()
        .filter(|r| r.items.is_empty())
        .collect();
    failed.sort_by_key(|r| r.elapsed_ms);

    let total_items = groups.iter().map(|g| g.items.len()).sum();

    AggregatedResult {
        groups,
        failed,
        total_items,
        scanned_sources: scanned,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
}

/// 把 JAR 源按「所属 jar」交错排列，非 JAR 源原样排在前面。
///
/// ## 解决什么（用户反馈「网盘站点大部分搜不到」）
///
/// 日志里成批出现：
///
/// ```text
/// 源 🔍┃飞鱼┃盘搜 返回 error：源进程启动失败：
///                      JVM 已达并发上限（6 个），本轮跳过
/// ```
///
/// 机制：**一份 jar 一个共享 JVM**（见 `process.rs` 的 `shared_jar_host`），
/// 而 JVM 全局上限 6、外层并发 12 —— 同一批里必有源抢不到名额被跳过。
/// 若派发顺序把同一 jar 的十几个站点排在一起，它们会轮流占满那 6 个名额，
/// 排在后面的 jar **整批永远轮不到**；且顺序固定，重搜多少次都一样，
/// 用户感受就是「怎么搜都不出新站点」。
///
/// 交错后（A1 B1 C1 … A2 B2 C2 …），前 6 个名额覆盖 6 个**不同** jar，
/// 每个 jar 只需冷启动一次就能服务它的全部站点。
///
/// **不引入任何等待或额外超时**：只是改变派发顺序，
/// 总预算与原来完全一致。
fn interleave_by_jar(
    targets: Vec<Site>,
    jar_of: &std::collections::HashMap<String, String>,
) -> Vec<Site> {
    use std::collections::HashMap;

    let (jar_sites, others): (Vec<Site>, Vec<Site>) = targets
        .into_iter()
        .partition(|s| matches!(s.kind, crate::model::RuntimeKind::Jar));

    // 按 jar 归组，记录首次出现顺序（决定轮转次序）
    let mut order: Vec<String> = Vec::new();
    let mut buckets: HashMap<String, Vec<Site>> = HashMap::new();
    for s in jar_sites {
        // 拿不到 jar 路径的各自成组，避免它们互相挤占同一个名额
        let k = jar_of
            .get(&s.key)
            .cloned()
            .unwrap_or_else(|| format!("__solo__{}", s.key));
        if !buckets.contains_key(&k) {
            order.push(k.clone());
        }
        buckets.entry(k).or_default().push(s);
    }

    // 轮转取一，直到全部取空
    let mut interleaved: Vec<Site> = Vec::new();
    loop {
        let mut picked = false;
        for k in &order {
            if let Some(list) = buckets.get_mut(k) {
                if !list.is_empty() {
                    interleaved.push(list.remove(0));
                    picked = true;
                }
            }
        }
        if !picked {
            break;
        }
    }

    // 非 JAR 在前（快、且不占 JVM 名额），JAR 交错排后
    let mut out = others;
    out.extend(interleaved);
    out
}

/// 搜索单个源，永不返回 Err（错误都折叠成 status）。
async fn search_one(
    pool: Arc<RuntimePool>,
    site: Site,
    keyword: String,
    quick: bool,
) -> SourceResult {
    let started = Instant::now();

    let rt = match pool.acquire(&site.key).await {
        Ok(rt) => rt,
        Err(e) => {
            // 同样：JAR 缺失/损坏是永久错误，拉黑避免每轮搜索重复报错刷屏。
            let msg = format!("{e}");
            if msg.contains("JAR 尚未下载到本地") || msg.contains("JAR 文件不存在") {
                crate::adfilter::mark_broken(&site.key);
            }
            return SourceResult {
                site_key: site.key,
                site_name: site.name,
                items: Vec::new(),
                status: "error",
                message: Some(msg),
                elapsed_ms: started.elapsed().as_millis() as u64,
            }
        }
    };

    let res = tokio::time::timeout(
        Duration::from_millis(PER_SOURCE_TIMEOUT_MS),
        rt.search(&keyword, 1, quick),
    )
    .await;

    let elapsed = started.elapsed().as_millis() as u64;
    let ok = matches!(&res, Ok(Ok(_)));
    pool.note_result(&site.key, elapsed, ok).await;

    match res {
        Ok(Ok(items)) => {
            let status = if items.is_empty() { "empty" } else { "ok" };
            // ★ 2026-12-19：慢且空 → 记入慢源集合，后续搜索排到最后。
            // 实测这些源（快映fox 30s+、吉里 38s、赏月/巴士 21s、茉莉 11s+）
            // 返回 0 条却长期占并发位，是「搜索 40 秒还不出结果」的主因。
            // 阈值取 8 秒：正常源 1~3 秒，留足余量不误伤。
            if items.is_empty() && elapsed > 8_000 {
                crate::adfilter::mark_slow(&site.key);
            }
            SourceResult {
                site_key: site.key,
                site_name: site.name,
                items,
                status,
                message: None,
                elapsed_ms: elapsed,
            }
        }
        Ok(Err(e)) => {
            // ## 永久性错误 → 拉黑，之后不再浪费超时
            //
            // `StackOverflowError` 是源自身的无限递归（单线程调用、
            // 加到 16MB 栈都照样溢出），重试永远失败。每次搜索给它
            // 12 秒纯粹是浪费 —— 实测潇洒 84 个源里有 10 个是这种，
            // 一轮搜索因此白白多花一两秒。
            //
            // 记进黑名单后，本会话后续搜索直接跳过它们。
            let msg = format!("{e}");
            // ★ 2026-12-19：把「JAR 尚未下载到本地 / 文件不存在」也拉黑。
            // 这类源（如藤原订阅里 35 个共享一个已 404 的 jar）每次搜索都会
            // 立刻报错并刷屏，白占 target 名额与日志，且永远不会自愈
            // （jar 要用户重新下载/换订阅才可能有）。拉黑后本会话直接跳过。
            if msg.contains("StackOverflowError")
                || msg.contains("JAR 尚未下载到本地")
                || msg.contains("JAR 文件不存在")
            {
                crate::adfilter::mark_broken(&site.key);
            }
            SourceResult {
                site_key: site.key,
                site_name: site.name,
                items: Vec::new(),
                status: "error",
                message: Some(msg),
                elapsed_ms: elapsed,
            }
        }
        Err(_) => SourceResult {
            site_key: site.key,
            site_name: site.name,
            items: Vec::new(),
            status: "timeout",
            message: Some(format!("超过 {} 秒未响应", PER_SOURCE_TIMEOUT_MS / 1000)),
            elapsed_ms: elapsed,
        },
    }
}

/// 去重：同一部片在多个源都出现时，跨源合并成一个条目（保留各源入口）。
///
/// 判据用「归一化的剧名」：去掉空格、全角标点、季集后缀再比较。
/// 这不如人工判断准，但比不去重好得多——用户搜"庆余年"看到 6 个一模一样的卡片
/// 会以为软件出 bug 了。
pub fn dedupe_by_name(items: &[&Item]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for it in items {
        let n = normalize_name(&it.name);
        if seen.insert(n) {
            out.push(it.name.clone());
        }
    }
    out
}

/// 归一化剧名用于去重比较。
fn normalize_name(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        if ch.is_whitespace() || "·・-—_()（）[]【】《》:：,，.。、!！?？'\"".contains(ch) {
            continue;
        }
        out.push(ch.to_lowercase().next().unwrap_or(ch));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str) -> Item {
        Item {
            id: format!("id_{name}"),
            name: name.to_string(),
            pic: None,
            remarks: None,
            year: None,
            tag: None,
        }
    }

    #[test]
    fn 归一化去掉标点与空格() {
        assert_eq!(normalize_name("庆余年 第二季"), "庆余年第二季");
        assert_eq!(normalize_name("《庆余年》：第二季"), "庆余年第二季");
        assert_eq!(normalize_name("The  Office"), "theoffice");
        // 全角与半角标点都去掉
        assert_eq!(normalize_name("三体（2023）"), "三体2023");
    }

    #[test]
    fn 同名去重() {
        let a = item("庆余年 第二季");
        let b = item("《庆余年》：第二季");
        let c = item("繁花");
        let names = dedupe_by_name(&[&a, &b, &c]);
        assert_eq!(names.len(), 2, "两个变体应合并为一个");
        assert_eq!(names[0], "庆余年 第二季", "保留首次出现的写法");
        assert_eq!(names[1], "繁花");
    }

    #[test]
    fn 不同剧名不去重() {
        let a = item("三体");
        let b = item("繁花");
        assert_eq!(dedupe_by_name(&[&a, &b]).len(), 2);
    }

    // ── interleave_by_jar：修「网盘站点大部分搜不到」的核心调度 ──

    fn site(key: &str, kind: crate::model::RuntimeKind) -> Site {
        Site {
            key: key.to_string(),
            name: key.to_string(),
            kind,
            searchable: true,
            quick_search: false,
            health: crate::model::Health::Unknown,
            origin: String::new(),
            order: 0,
            player_type: None,
        }
    }

    #[test]
    fn jar源按jar交错_不让同一jar占满名额() {
        use crate::model::RuntimeKind;
        // 模拟真实情形：jarA 有 5 个站、jarB 有 2 个、jarC 有 1 个，
        // 且原顺序是「A 的全部 → B 的全部 → C」（这正是按 kind 排序的结果）。
        let mut t = Vec::new();
        for i in 0..5 {
            t.push(site(&format!("a{i}"), RuntimeKind::Jar));
        }
        for i in 0..2 {
            t.push(site(&format!("b{i}"), RuntimeKind::Jar));
        }
        t.push(site("c0", RuntimeKind::Jar));

        let mut jar_of = std::collections::HashMap::new();
        for i in 0..5 {
            jar_of.insert(format!("a{i}"), "jarA".to_string());
        }
        for i in 0..2 {
            jar_of.insert(format!("b{i}"), "jarB".to_string());
        }
        jar_of.insert("c0".to_string(), "jarC".to_string());

        let out = interleave_by_jar(t, &jar_of);
        let keys: Vec<&str> = out.iter().map(|s| s.key.as_str()).collect();

        // 前 3 个必须来自 3 个**不同** jar —— 这样 6 个 JVM 名额能覆盖更多 jar
        assert_eq!(&keys[..3], &["a0", "b0", "c0"], "前三个应是不同 jar：{keys:?}");
        // 整体不丢站
        assert_eq!(keys.len(), 8);
        // 轮转顺序：第二轮 a1 b1，之后只剩 a
        assert_eq!(&keys[3..5], &["a1", "b1"], "第二轮应继续轮转：{keys:?}");
    }

    #[test]
    fn 非jar源排在jar之前且顺序不变() {
        use crate::model::RuntimeKind;
        let t = vec![
            site("j1", RuntimeKind::Jar),
            site("p1", RuntimeKind::Py),
            site("j2", RuntimeKind::Jar),
            site("d1", RuntimeKind::Drpy),
        ];
        let mut jar_of = std::collections::HashMap::new();
        jar_of.insert("j1".into(), "J".into());
        jar_of.insert("j2".into(), "J".into());
        let out = interleave_by_jar(t, &jar_of);
        let keys: Vec<&str> = out.iter().map(|s| s.key.as_str()).collect();
        // py/drpy 保持原相对顺序且在前（它们不占 JVM 名额）
        assert_eq!(&keys[..2], &["p1", "d1"], "非 JAR 在前且保序：{keys:?}");
    }

    #[test]
    fn 结果按命中数排序() {
        // 直接验证排序逻辑（不依赖网络）
        let mut groups = vec![
            SourceResult {
                site_key: "a".into(),
                site_name: "A".into(),
                items: vec![item("x")],
                status: "ok",
                message: None,
                elapsed_ms: 100,
            },
            SourceResult {
                site_key: "b".into(),
                site_name: "B".into(),
                items: vec![item("x"), item("y"), item("z")],
                status: "ok",
                message: None,
                elapsed_ms: 900,
            },
        ];
        groups.sort_by(|a, b| {
            b.items
                .len()
                .cmp(&a.items.len())
                .then(a.elapsed_ms.cmp(&b.elapsed_ms))
        });
        assert_eq!(groups[0].site_key, "b", "命中多的源应排前面");
    }

    #[test]
    fn 聚合搜索目标排除各订阅豆瓣与片单站点() {
        use crate::model::RuntimeKind;
        let mut metas = vec![
            site("Douban", RuntimeKind::Jar),
            site("Doubanaaaa", RuntimeKind::Jar),
            site("豆瓣", RuntimeKind::Jar),
            site("nodejs_douban_hot", RuntimeKind::Catpaw),
            site("nodejs_douban", RuntimeKind::Catpaw),
            site("豆瓣预告", RuntimeKind::Jar),
        ];
        // 显示名含关键词但 key 不含（片单 / 带豆瓣字样的显示名）
        metas[0].name = "🐮【免费分享】🐮".into();
        metas[1].name = "🐮【更新日期】🐮".into();
        metas[2].name = "潇洒 • 首页".into();
        metas[3].name = "🔥潇洒·推荐".into();
        metas[4].name = "豆瓣|首页".into();
        metas[5].name = "豆瓣预告".into();
        // key 不含关键词、仅显示名命中的豆瓣 / 片单站点
        metas.push({
            let mut s = site("推荐榜单", RuntimeKind::Cms);
            s.name = "豆瓣精选".into();
            s
        });
        metas.push({
            let mut s = site("精选站", RuntimeKind::Cms);
            s.name = "片单合集".into();
            s
        });
        // 即使源自己声明可搜、甚至不是 jar，也必须排除
        for s in metas.iter_mut() {
            s.searchable = true;
        }
        let mut danpin = site("Douban#2", RuntimeKind::Jar);
        danpin.name = "🌕️┆片单┆精选".into();
        danpin.searchable = true;
        metas.push(danpin);

        let mut normal = site("花卷", RuntimeKind::Cms);
        normal.name = "💓花卷┃4K💓".into();
        normal.searchable = true;
        let mut not_searchable = site("未声明可搜", RuntimeKind::Cms);
        not_searchable.name = "普通站点".into();
        not_searchable.searchable = false;

        let mut input = metas.clone();
        input.push(normal);
        input.push(not_searchable);
        let kept = filter_search_targets(input);
        let keys: Vec<&str> = kept.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, vec!["花卷"], "只保留真正可搜的非豆瓣站点");
        assert!(kept
            .iter()
            .all(|s| !crate::douban_search::is_douban_meta(&s.key, &s.name)));
    }
}
