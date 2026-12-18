//! 发现页数据源：从 TVBox 的豆瓣源（`csp_Douban`）取真实榜单。
//!
//! ## 为什么要走 JAR 源而不是自己请求豆瓣
//!
//! 豆瓣官方接口有签名校验（`_sig`）和 UA/Referer 白名单，直连基本拿不到数据。
//! 配置里的 `csp_Douban` 已经把这些细节处理掉了，直接复用它最稳，
//! 而且数据与用户在 TVBox/其它客户端上看到的完全一致。
//!
//! 实测可用的 `type_id`（这个源的 `categoryContent` 支持面比 `filters` 声明的窄）：
//!
//! | type_id | 含义 | 实测 |
//! |---|---|---|
//! | `hot_gaia` | 豆瓣热门 | 20 条 |
//! | `tv_hot` | 实时电视剧 | 20 条 |
//! | `show_hot` | 实时综艺 | 20 条 |
//! | `anime_hot` | 热门动画 | 20 条 |
//! | `rank_list_movie` | 电影榜 | 10 条 |
//! | `rank_list_tv` | 剧集榜 | 10 条 |
//!
//! `movie_real_time_hotest` / `tv_domestic` / `movie_top250` 等虽然出现在
//! `filters` 里，但实际返回空数组，不要用。
//!
//! ## 年份问题
//!
//! 源的列表接口**不返回年份**（只有 `vod_name`/`vod_pic`/`vod_remarks`），
//! 但海报左上角的年份角标是设计的一部分。好在列表 id 是 `msearch:<豆瓣subject id>`，
//! 可以拿 subject id 去豆瓣 `rexxar` 接口查 `year`。
//!
//! 20 条并发约 2.5s，太慢，因此：
//! - 并发抓取（上限 12）
//! - 结果按 subject id 落盘缓存 **24 小时**，第二次进首页秒开
//! - 抓不到年份时返回空字符串，前端不显示角标（而不是显示错误年份）

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};

/// 一个发现页分组。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverSection {
    /// 稳定 id，前端用它做 key
    pub id: String,
    /// 展示标题，如「豆瓣实时电视剧」
    pub title: String,
    pub items: Vec<DiscoverItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverItem {
    /// 源内 id（`msearch:<douban subject id>`），点开时原样回传给 detail
    pub id: String,
    pub name: String,
    pub pic: String,
    /// 「评分：8.7」
    pub remarks: String,
    /// 年份角标，取不到时为空字符串
    pub year: String,
    /// 海报图请求需要的额外头（豆瓣图必须带 Referer/UA，否则 403）
    #[serde(default)]
    pub pic_headers: Vec<(String, String)>,
    /// 宽幅横版剧照（banner 用）。取不到时为空字符串
    #[serde(default)]
    pub banner: String,
    /// 剧照请求需要的额外头
    #[serde(default)]
    pub banner_headers: Vec<(String, String)>,
}

/// 发现页的固定分组定义。
///
/// 顺序即前端展示顺序，改这里就能改首页排版。
/// 覆盖用户要的「电视剧 + 电影 + 综艺 + 动漫 + 电影综合」五类：
/// - `hot_gaia`  是豆瓣的**综合**热门（电影/剧集/综艺混排）
/// - `tv_hot`    实时电视剧
/// - `rank_list_movie` 电影榜
/// - `show_hot`  实时综艺
/// - `anime_hot` 热门动漫
const SECTIONS: &[(&str, &str, &str)] = &[
    ("hot_gaia", "豆瓣综合热门", "hot"),
    ("tv_hot", "豆瓣实时电视剧", "tv"),
    ("rank_list_movie", "豆瓣电影榜", "movie"),
    ("show_hot", "豆瓣实时综艺", "show"),
    ("anime_hot", "豆瓣热门动漫", "anime"),
];

/// `msearch:36847425` → `36847425`
fn subject_id(vod_id: &str) -> Option<&str> {
    vod_id.strip_prefix("msearch:")
}

/// 豆瓣海报 URL 末尾带着 `@Referer=...@User-Agent=...`，
/// 前端 <img> 无法自定义请求头，所以要拆成「干净 URL + 头」两部分。
///
/// 例：
/// `https://img3.doubanio.com/view/photo/s_ratio_poster/public/p123.jpg@Referer=https://api.douban.com/@User-Agent=Mozilla/5.0 ...`
fn split_pic(raw: &str) -> (String, Vec<(String, String)>) {
    // 第一个 `@` 之后都是元信息，图片本体 URL 在它之前
    let Some(pos) = raw.find('@') else {
        return (raw.to_string(), Vec::new());
    };
    let url = raw[..pos].to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    for seg in raw[pos + 1..].split('@') {
        if let Some(v) = seg.strip_prefix("Referer=") {
            headers.push(("Referer".into(), v.trim().to_string()));
        } else if let Some(v) = seg.strip_prefix("User-Agent=") {
            headers.push(("User-Agent".into(), v.trim().to_string()));
        }
    }
    (url, headers)
}

/// 年份缓存：`subject_id -> (year, 抓取时间ms)`
struct YearCache {
    path: PathBuf,
    map: HashMap<String, (String, i64)>,
}

// ─────────────────────── 宽幅剧照（banner） ───────────────────────

/// 一部影片的横版剧照。
///
/// 豆瓣列表接口只给竖版海报（`s_ratio_poster`，2:3），做不出横幅那种
/// 宽构图背景图。所以额外走 `photos` 接口取剧照：
/// `https://m.douban.com/rexxar/api/v2/{movie|tv}/{id}/photos`
///
/// 每条 `photos[]` 里 `image.large.url` 是 1600x1066 的横图，但**剧集的剧照
/// 常常是竖图**（实测 tv 拿到的是 1080x1620），所以必须按宽高比筛选。
///
/// 缓存：剧照 URL 也落盘缓存 24 小时，避免每次进首页都重新请求。
/// 缓存：subject_id -> (剧照 URL, 抓取时间ms)
///
/// ## 为什么 TTL 不能太长
///
/// 用户要求「大海报自动更新，保证都是新剧海报」。豆瓣榜单每天都在换新，
/// 但**榜单变了、影片没变**的情况也存在（同一批片子换个剧照）。
/// 这里给 6 小时 TTL：既避免每次进首页都打几十个 photos 请求，
/// 又能让新片在半天内自动进入轮播。
struct BannerCache {
    path: PathBuf,
    map: HashMap<String, (String, i64)>,
}

/// 剧照缓存有效期：6 小时。
const BANNER_TTL_MS: i64 = 6 * 60 * 60 * 1000;

impl BannerCache {
    fn load(path: PathBuf) -> Self {
        let map = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, (String, i64)>>(&s).ok())
            .unwrap_or_default();
        BannerCache { path, map }
    }

    /// 命中且未过期才返回。
    fn get(&self, id: &str, now: i64) -> Option<String> {
        let (u, t) = self.map.get(id)?;
        if now - t < BANNER_TTL_MS {
            Some(u.clone())
        } else {
            None
        }
    }

    fn put(&mut self, id: &str, url: String, now: i64) {
        self.map.insert(id.to_string(), (url, now));
    }

    fn save(&self) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string(&self.map) {
            let _ = std::fs::write(&self.path, s);
        }
    }
}

/// 宽高比下限。
///
/// banner 容器是 16:9（1.78:1），如果拿 1.2:1 的图去 `cover`，
/// 会左右留黑边或裁掉大块内容。实测豆瓣的「横图」有相当一部分是
/// 1.5:1 左右，取 1.6 能筛掉明显偏方的，同时保留足够多可用图。
const BANNER_MIN_RATIO: f64 = 1.6;

/// 取一部影片最适合做 banner 的剧照 URL。
///
/// 流程：先试 `movie` 端点（多数剧集在 movie 端点也有条目），
/// 不行再试 `tv`。每个端点扫一遍 photos，**挑宽高比最大的一张**——
/// 越宽越适合 16:9 横幅，裁切越少。
async fn fetch_banner(http: &reqwest::Client, subject: &str) -> Option<String> {
    for kind in ["movie", "tv"] {
        let url = format!("https://m.douban.com/rexxar/api/v2/{kind}/{subject}/photos");
        let r = http
            .get(&url)
            .header("User-Agent", BROWSER_UA)
            .header("Referer", "https://m.douban.com/")
            .timeout(std::time::Duration::from_secs(8))
            .send()
            .await
            .ok()?;
        if !r.status().is_success() {
            continue;
        }
        let v: Value = r.json().await.ok()?;
        let photos = v.get("photos").and_then(|x| x.as_array())?;

        // 扫完整个列表，挑宽高比最大的一张。
        // 不能「取第一张够宽的」：列表里第一张常常是竖图或近方图，
        // 拿去撑 16:9 横幅会左右留黑边（实测就是这样翻车的）。
        let mut best: Option<(f64, String)> = None;
        for p in photos {
            let Some(img) = p.get("image") else { continue };
            let Some(large) = img.get("large") else { continue };
            let w = large.get("width").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let h = large.get("height").and_then(|x| x.as_f64()).unwrap_or(0.0);
            if h <= 0.0 {
                continue;
            }
            let ratio = w / h;
            if ratio < BANNER_MIN_RATIO {
                continue;
            }
            let Some(u) = large.get("url").and_then(|x| x.as_str()) else { continue };
            if best.as_ref().map(|(r, _)| ratio > *r).unwrap_or(true) {
                best = Some((ratio, u.to_string()));
            }
        }
        if let Some((_, u)) = best {
            return Some(u);
        }
    }
    None
}

/// 浏览器 UA。豆瓣对 UA 敏感，非浏览器 UA 会被判 403。
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

/// 并发为条目补横版剧照 URL。
async fn fill_banners(
    http: &reqwest::Client,
    cache: &mut BannerCache,
    items: &mut [DiscoverItem],
) -> usize {
    let now = crate::runtime::sidecar::now_ms();
    let mut todo: Vec<(usize, String)> = Vec::new();
    for (i, it) in items.iter_mut().enumerate() {
        let Some(sid) = subject_id(&it.id) else { continue };
        match cache.get(sid, now) {
            Some(u) => it.banner = u,
            None => todo.push((i, sid.to_string())),
        }
    }
    if todo.is_empty() {
        return 0;
    }

    let sem = Arc::new(tokio::sync::Semaphore::new(10));
    let mut set = tokio::task::JoinSet::new();
    for (idx, sid) in todo {
        let http = http.clone();
        let sem = sem.clone();
        set.spawn(async move {
            let _permit = sem.acquire_owned().await.ok()?;
            let u = fetch_banner(&http, &sid).await;
            Some((idx, sid, u))
        });
    }

    let mut got = 0;
    while let Some(joined) = set.join_next().await {
        let Ok(Some((idx, sid, url))) = joined else { continue };
        if let Some(u) = url {
            items[idx].banner = u.clone();
            items[idx].banner_headers = vec![
                ("Referer".into(), "https://movie.douban.com/".into()),
                ("User-Agent".into(), BROWSER_UA.into()),
            ];
            cache.put(&sid, u, now);
            got += 1;
        }
    }
    if got > 0 {
        cache.save();
    }
    got
}

/// 缓存有效期 2 小时。
///
/// 年份是**跟着影片走的**：一部新片第一次出现在榜单时，本地还没有它的年份，
/// 如果缓存 24 小时就意味着它要等一天才显示年份角标。缩短到 2 小时，
/// 新片能在一两次访问内补齐年份。
const YEAR_TTL_MS: i64 = 2 * 60 * 60 * 1000;

impl YearCache {
    fn load(path: PathBuf) -> Self {
        let map = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, (String, i64)>>(&s).ok())
            .unwrap_or_default();
        YearCache { path, map }
    }

    fn fresh(&self, id: &str, now: i64) -> Option<String> {
        let (y, t) = self.map.get(id)?;
        if now - t < YEAR_TTL_MS {
            Some(y.clone())
        } else {
            None
        }
    }

    fn put(&mut self, id: &str, year: String, now: i64) {
        self.map.insert(id.to_string(), (year, now));
    }

    fn save(&self) {
        // 缓存写失败不影响功能，只记一条调试信息
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string(&self.map) {
            let _ = std::fs::write(&self.path, s);
        }
    }
}

/// 抓一个豆瓣 subject 的年份。
///
/// 电影和剧集走不同端点，先试 `movie` 再试 `tv`——分不清类型时两边都问一次，
/// 404/400 都当作「这个端点没有」。
async fn fetch_year(http: &reqwest::Client, subject: &str) -> Option<String> {
    for kind in ["movie", "tv"] {
        let url = format!("https://m.douban.com/rexxar/api/v2/{kind}/{subject}");
        let r = http
            .get(&url)
            .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
                 AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
            .header("Referer", "https://m.douban.com/")
            .timeout(std::time::Duration::from_secs(8))
            .send()
            .await
            .ok()?;
        if !r.status().is_success() {
            continue;
        }
        let v: Value = r.json().await.ok()?;
        if let Some(y) = v.get("year").and_then(|x| x.as_str()) {
            if !y.is_empty() {
                return Some(y.to_string());
            }
        }
    }
    None
}

/// 并发为一批条目补年份。
///
/// 并发上限 12：再高容易被豆瓣限流，实测 12 路 20 条约 2.5s。
async fn fill_years(
    http: &reqwest::Client,
    cache: &mut YearCache,
    items: &mut [DiscoverItem],
) -> usize {
    let now = crate::runtime::sidecar::now_ms();

    // 先吃缓存
    let mut todo: Vec<(usize, String)> = Vec::new();
    for (i, it) in items.iter_mut().enumerate() {
        let Some(sid) = subject_id(&it.id) else { continue };
        match cache.fresh(sid, now) {
            Some(y) => it.year = y,
            None => todo.push((i, sid.to_string())),
        }
    }
    if todo.is_empty() {
        return 0;
    }

    let sem = Arc::new(tokio::sync::Semaphore::new(12));
    let mut set = tokio::task::JoinSet::new();
    for (idx, sid) in todo {
        let http = http.clone();
        let sem = sem.clone();
        set.spawn(async move {
            let _permit = sem.acquire_owned().await.ok()?;
            let y = fetch_year(&http, &sid).await;
            Some((idx, sid, y))
        });
    }

    let mut got = 0;
    while let Some(joined) = set.join_next().await {
        let Ok(Some((idx, sid, year))) = joined else { continue };
        if let Some(y) = year {
            items[idx].year = y.clone();
            cache.put(&sid, y, now);
            got += 1;
        }
    }
    if got > 0 {
        cache.save();
    }
    got
}

/// 把 JAR 源 `categoryContent` 的原始 JSON 转成 `DiscoverSection`。
fn parse_section(raw: &Value, id: &str, title: &str) -> DiscoverSection {
    // 源返回 {page, list:[{vod_id, vod_name, vod_pic, vod_remarks}], ...}
    let list = raw
        .get("list")
        .or_else(|| raw.get("data").and_then(|d| d.get("list")))
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();

    let items = list
        .into_iter()
        .filter_map(|v| {
            let vod_id = v.get("vod_id").and_then(|x| x.as_str())?.to_string();
            let name = v.get("vod_name").and_then(|x| x.as_str())?.to_string();
            if name.is_empty() {
                return None;
            }
            let (pic, pic_headers) = split_pic(v.get("vod_pic").and_then(|x| x.as_str()).unwrap_or(""));
            let remarks = v
                .get("vod_remarks")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let year = v
                .get("vod_year")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            Some(DiscoverItem {
                id: vod_id,
                name,
                pic,
                remarks,
                year,
                pic_headers,
                banner: String::new(),
                banner_headers: Vec::new(),
            })
        })
        // ## 去重：同一部片（vod_id）只保留第一次出现的
        //
        // 源接口有时会返回重复条目（比如「综合热门」里同一部片占了好几个位置），
        // 前端直接照单全收就会看到重复海报。
        // 这里用 HashSet 按 vod_id 去重，O(n) 且保持原有顺序。
        .collect::<Vec<_>>()
        .into_iter()
        .fold(
            (std::collections::HashSet::new(), Vec::new()),
            |(mut seen, mut acc), item| {
                if seen.insert(item.id.clone()) {
                    acc.push(item);
                }
                (seen, acc)
            },
        )
        .1;

    DiscoverSection {
        id: id.to_string(),
        title: title.to_string(),
        items,
    }
}

/// 拉取整个发现页。
///
/// `site_key` 是要使用的豆瓣站点 key（默认 `豆瓣`）。找不到时返回空数组，
/// 前端展示「暂无数据」，而不是报错——首页不该因为一个源挂掉就打不开。
pub async fn fetch_discover(
    pool: crate::runtime::pool::SharedPool,
    http: Arc<reqwest::Client>,
    cache_path: PathBuf,
    site_key: &str,
) -> Result<Vec<DiscoverSection>> {
    let rt = pool.acquire(site_key).await?;

    // ## 五个分类并发拉，而不是排队
    //
    // 每个分类是一次完整的 JVM IPC 往返，串行执行时首页要等
    // 5 次往返叠加（实测每类几百 ms，加起来 2~4s）。
    // 它们彼此独立，并发拉完再按固定顺序装回去，
    // 首页首屏能快一半以上。
    let mut set = tokio::task::JoinSet::new();
    for (tid, title, sid) in SECTIONS {
        let rt = rt.clone();
        let tid = tid.to_string();
        let title = title.to_string();
        let sid = sid.to_string();
        set.spawn(async move {
            // 分类拉取是独立的：某个分类失败不影响其它分类
            let parsed = match rt.category(&tid, 1, false, &Default::default()).await {
                Ok(raw) => Some(parse_section(&raw, &sid, &title)),
                Err(e) => {
                    // 不中断：豆瓣某个榜偶尔会抽风
                    eprintln!("[discover] {title} 拉取失败：{e}");
                    None
                }
            };
            (sid, title, parsed)
        });
    }

    // 按 SECTIONS 的原始顺序装配，保证首页轮播/海报区的顺序稳定
    let mut by_sid: std::collections::HashMap<String, (String, Option<DiscoverSection>)> =
        std::collections::HashMap::new();
    while let Some(joined) = set.join_next().await {
        if let Ok((sid, title, parsed)) = joined {
            by_sid.insert(sid, (title, parsed));
        }
    }

    let mut sections: Vec<DiscoverSection> = Vec::new();
    for (_, _, sid) in SECTIONS {
        if let Some((_, Some(sec))) = by_sid.get(*sid) {
            if !sec.items.is_empty() {
                sections.push(sec.clone());
            }
        }
    }

    if sections.is_empty() {
        return Err(Error::NotFound(
            "豆瓣源没有返回任何内容，请在「订阅」里确认片源可用".into(),
        ));
    }

    // 年份补全：串行做（内部已并发），避免同时打 4×20 个请求被限流
    let mut cache = YearCache::load(cache_path.clone());
    for sec in &mut sections {
        let n = fill_years(&http, &mut cache, &mut sec.items).await;
        if n > 0 {
            eprintln!("[discover] {} 补到 {n} 条年份", sec.title);
        }
    }

    // 横版剧照：只有 hero 轮播需要，给前若干条补就够，不必全量拉
    // （每条要一次 photos 请求，全量 100 条太重）
    let banner_cache_path = cache_path
        .with_file_name("douban-banners.json");
    let mut bcache = BannerCache::load(banner_cache_path);
    // 只处理每个分组前 8 条 —— 轮播与右侧片单最多用到这么多
    for sec in &mut sections {
        let take = sec.items.len().min(8);
        let n = fill_banners(&http, &mut bcache, &mut sec.items[..take]).await;
        if n > 0 {
            eprintln!("[discover] {} 补到 {n} 条剧照", sec.title);
        }
    }

    Ok(sections)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 拆分海报url与请求头() {
        let raw = "https://img3.doubanio.com/view/photo/p1.jpg@Referer=https://api.douban.com/@User-Agent=Mozilla/5.0 Test";
        let (url, h) = split_pic(raw);
        assert_eq!(url, "https://img3.doubanio.com/view/photo/p1.jpg");
        assert_eq!(h[0].0, "Referer");
        assert_eq!(h[0].1, "https://api.douban.com/");
        assert_eq!(h[1].0, "User-Agent");
        assert!(h[1].1.starts_with("Mozilla/5.0"));
    }

    #[test]
    fn 无元信息时原样返回() {
        let (url, h) = split_pic("https://x.com/a.jpg");
        assert_eq!(url, "https://x.com/a.jpg");
        assert!(h.is_empty());
    }

    #[test]
    fn 提取subject_id() {
        assert_eq!(subject_id("msearch:36847425"), Some("36847425"));
        assert_eq!(subject_id("other:1"), None);
    }

    #[test]
    fn 解析分类返回() {
        let raw = serde_json::json!({
            "page": 1,
            "list": [
                {"vod_id": "msearch:1", "vod_name": "片A", "vod_pic": "https://i/p.jpg@Referer=https://api.douban.com/", "vod_remarks": "评分：8.7"},
                {"vod_id": "msearch:2", "vod_name": "", "vod_pic": "", "vod_remarks": ""}
            ]
        });
        let sec = parse_section(&raw, "hot", "豆瓣热门");
        // 空名字的条目被过滤
        assert_eq!(sec.items.len(), 1);
        assert_eq!(sec.items[0].name, "片A");
        assert_eq!(sec.items[0].pic, "https://i/p.jpg");
        assert_eq!(sec.items[0].remarks, "评分：8.7");
    }

    #[test]
    fn 年份缓存过期() {
        let dir = std::env::temp_dir().join("mediahub-test-yearcache");
        let mut c = YearCache::load(dir.join("y.json"));
        c.put("1", "2026".into(), 1000);
        // 有效期内命中
        assert_eq!(c.fresh("1", 1000 + 1000), Some("2026".into()));
        // 超过 24h 视为过期
        assert_eq!(c.fresh("1", 1000 + YEAR_TTL_MS + 1), None);
        // 未记录的返回 None
        assert_eq!(c.fresh("999", 1000), None);
    }
}
