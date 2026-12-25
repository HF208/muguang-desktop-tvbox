//! 豆瓣元数据源的关键词搜索兜底（宿主侧）。
//!
//! ## 背景
//!
//! 各订阅里的豆瓣站点（王二小 `csp_NewDouBanGuard`、潇洒 `csp_Douban`、
//! 摸鱼儿 `csp_PianDan`、嗷呜 `csp_DoubanAmns` …）都只实现了
//! `homeContent` / `categoryContent`（榜单、分类），**没有实现按关键词搜索**：
//! 对它们调用 `searchContent` 要么反射找不到方法、要么返回空字符串。
//!
//! 虽然 `config/store.rs` 已把这些站点强制标成 `searchable = true`，
//! 但聚合搜索真正去调它们时拿不到任何条目 —— 用户看到的就是
//! 「王二小豆瓣出不来 / 搜索结果页没有豆瓣条目」。
//!
//! ## 做法
//!
//! 不再依赖源里的 `searchContent`，改用豆瓣公开的搜索接口
//! `https://m.douban.com/rexxar/api/v2/search/movie?q=<关键词>&start=0&count=20`
//! （实测稳定返回 `items[].target`：id / title / year / rating / cover_url），
//! 映射成标准条目 `{ id: "msearch:<douban_id>", name, pic, remarks, year }`。
//!
//! `msearch:` 前缀是应用内既定的「豆瓣元数据条目」标记：详情页点开这类条目
//! 会自动拿片名去其它站点搜索换源（见前端 Detail.tsx 的 isMetaSource 分支），
//! 与王二小/潇洒豆瓣首页返回的条目形态完全一致。
//!
//! 只对元数据源（key/name 含 douban/豆瓣/片单）生效；其它源仍走各自的运行时。

use std::sync::OnceLock;
use std::time::Duration;

use crate::model::Item;

/// 浏览器 UA。豆瓣接口对 UA 敏感，非浏览器 UA 会被拒。
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

/// 搜索接口（与内置豆瓣 / 王二小 NewDouBan 同源的 rexxar 接口，走 m 站入口）。
const SEARCH_API: &str = "https://m.douban.com/rexxar/api/v2/search/movie";

/// 该站点是否属于「豆瓣类元数据源」。
///
/// 与 `aggregate.rs` 里 `is_meta` 的判据保持一致：key 或显示名带
/// douban / 豆瓣 / 片单。实测覆盖：王二小 `Douban`/`Doubanaaaa`（显示名
/// 🐮【免费分享】🐮 不含关键词，但 key 是 Douban）、潇洒 `豆瓣`、
/// 摸鱼儿 `Douban`（🌕️┆片单┆精选）、嗷呜 `Douban`。
pub fn is_douban_meta(key: &str, name: &str) -> bool {
    let key = key.to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    key.contains("douban")
        || key.contains("豆瓣")
        || name.contains("douban")
        || name.contains("豆瓣")
        || name.contains("片单")
}

fn client() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(8))
            .connect_timeout(Duration::from_secs(4))
            .user_agent(BROWSER_UA)
            // 豆瓣部分图片/接口节点用非常规证书链，与 discover.rs 保持一致放宽校验
            .danger_accept_invalid_certs(true)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// 对关键词做 UTF-8 百分号编码（查询串用）。
fn encode_kw(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// 把 rexxar 搜索响应 JSON 解析成标准条目列表。
///
/// 抽成纯函数便于离线单测（不依赖网络）。
pub fn parse_search_json(v: &serde_json::Value) -> Vec<Item> {
    let arr = v.get("items").and_then(|x| x.as_array());
    let Some(arr) = arr else { return Vec::new() };
    let mut out = Vec::new();
    for it in arr {
        let Some(t) = it.get("target") else { continue };
        let id = t.get("id").and_then(|x| x.as_str()).unwrap_or("").trim();
        let title = t.get("title").and_then(|x| x.as_str()).unwrap_or("").trim();
        if id.is_empty() || title.is_empty() {
            continue;
        }
        // 封面：豆瓣图床校验 Referer，沿用 NewDouBan 的做法把请求头编码进 URL，
        // 由宿主 fetch_image 剥开并补 Referer（见 commands.rs）。
        let pic = t
            .get("cover_url")
            .and_then(|x| x.as_str())
            .filter(|s| s.starts_with("http"))
            .map(|s| {
                format!(
                    "{s}@Referer=https://movie.douban.com/@User-Agent={BROWSER_UA}"
                )
            });
        let year = t
            .get("year")
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string());
        let rating = t
            .get("rating")
            .and_then(|r| r.get("value"))
            .and_then(|x| x.as_f64())
            .unwrap_or(0.0);
        let remarks = if rating > 0.0 {
            Some(format!("评分：{rating:.1}"))
        } else {
            None
        };
        out.push(Item {
            id: format!("msearch:{id}"),
            name: title.to_string(),
            pic,
            remarks,
            year,
            tag: None,
        });
    }
    out
}

/// 同一关键词的短 TTL 缓存。
///
/// 一次聚合搜索里可能有 4~5 个豆瓣类站点（王二小 2 个 + 潇洒 + 摸鱼儿 + 嗷呜），
/// 它们的关键词相同、宿主兜底返回的也是同一份豆瓣结果。没有缓存就会对豆瓣
/// 接口连打 5 次；缓存 60 秒即可让同轮搜索只发一次请求，也顺带加速重搜。
static CACHE: OnceLock<parking_lot::Mutex<Option<(std::time::Instant, String, Vec<Item>)>>> =
    OnceLock::new();

/// 宿主侧豆瓣关键词搜索。网络失败一律返回空列表（不报错，不阻塞其它源）。
pub async fn search(keyword: &str) -> Vec<Item> {
    let kw = keyword.trim();
    if kw.is_empty() {
        return Vec::new();
    }
    let cache = CACHE.get_or_init(|| parking_lot::Mutex::new(None));
    if let Some((at, cached_kw, items)) = cache.lock().as_ref() {
        if at.elapsed() < Duration::from_secs(60) && cached_kw == kw {
            return items.clone();
        }
    }
    let url = format!("{SEARCH_API}?q={}&start=0&count=20", encode_kw(kw));
    let resp = match client()
        .get(&url)
        .header("Referer", "https://m.douban.com/")
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let items = match resp.json::<serde_json::Value>().await {
        Ok(v) => parse_search_json(&v),
        Err(_) => Vec::new(),
    };
    // 成功拿到（哪怕是空）也缓存 60 秒；网络失败/非 200 上面已提前返回，不缓存，
    // 这样下一次搜索还会重试而不是被一次抖动锁死 60 秒。
    *cache.lock() = Some((std::time::Instant::now(), kw.to_string(), items.clone()));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 识别豆瓣元数据源() {
        // 王二小豆瓣：显示名不含关键词，靠 key 命中
        assert!(is_douban_meta("Douban", "🐮【免费分享】🐮"));
        assert!(is_douban_meta("Doubanaaaa", "🐮【更新日期:20261218】🐮"));
        // 潇洒 / 摸鱼儿 / 嗷呜
        assert!(is_douban_meta("豆瓣", "豆瓣 • 首页"));
        assert!(is_douban_meta("Douban#2", "🌕️┆片单┆精选"));
        assert!(is_douban_meta("Douban", "Douban"));
        // 普通站点不受影响
        assert!(!is_douban_meta("花卷", "💓花卷┃4K💓"));
        assert!(!is_douban_meta("AiQwMkv", "💓七味┃4K💓"));
    }

    #[test]
    fn 解析豆瓣搜索响应() {
        let raw = serde_json::json!({
            "count": 20,
            "items": [
                {"layout": "subject", "target": {
                    "id": "25853071", "title": "庆余年 第一季", "year": "2019",
                    "rating": {"value": 7.9, "count": 1178696},
                    "cover_url": "https://qnmob3-sign.doubanio.com/view/photo/large/public/p2575362797.jpg?sa_cv=abc"
                }},
                {"layout": "subject", "target": {
                    "id": "34937650", "title": "庆余年 第二季", "year": "2024",
                    "rating": {"value": 0}, "cover_url": ""
                }},
                {"layout": "subject", "target": {"id": "", "title": "无 id 的脏条目"}}
            ]
        });
        let items = parse_search_json(&raw);
        assert_eq!(items.len(), 2, "空 id 的脏条目应被丢弃");
        assert_eq!(items[0].id, "msearch:25853071");
        assert_eq!(items[0].name, "庆余年 第一季");
        assert_eq!(items[0].year.as_deref(), Some("2019"));
        assert_eq!(items[0].remarks.as_deref(), Some("评分：7.9"));
        let pic = items[0].pic.as_deref().unwrap_or("");
        assert!(pic.starts_with("https://qnmob3-sign.doubanio.com/"));
        assert!(pic.contains("@Referer=https://movie.douban.com/"));
        // 评分为 0 时不显示「评分：0.0」；无封面时为 None
        assert_eq!(items[1].remarks, None);
        assert_eq!(items[1].pic, None);
        assert_eq!(items[1].id, "msearch:34937650");
    }

    #[test]
    fn 非预期结构返回空() {
        assert!(parse_search_json(&serde_json::json!({})).is_empty());
        assert!(parse_search_json(&serde_json::json!({"items": []})).is_empty());
        assert!(parse_search_json(&serde_json::json!({"items": [{"target": {}}]})).is_empty());
    }

    #[test]
    fn 关键词编码() {
        assert_eq!(encode_kw("庆余年"), "%E5%BA%86%E4%BD%99%E5%B9%B4");
        assert_eq!(encode_kw("a b"), "a+b");
    }
}
