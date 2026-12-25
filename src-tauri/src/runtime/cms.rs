//! CMS 采集站运行时：把 TVBox 生态里最常见的 `api.php/provide/vod/` 接口
//! 直接映射到 `SourceRuntime` 契约，**不需要 JVM / Node / Python**。
//!
//! ## 为什么需要这个模块
//!
//! 订阅里有一大批站点长这样：
//!
//! ```json
//! { "key": "乐播", "name": "乐播 | 采集", "type": 1,
//!   "api": "https://lbapi9.com/api.php/provide/vod/" }
//! ```
//!
//! 它的 `api` 是一段 HTTP 地址，不是 `csp_Xxx` 类名。原来的解析器把这类
//! 站点**整批丢弃**并记一条 warning（"api 不是类名而是一个地址"），
//! 于是用户看到的订阅「站点少了一大半」：快播 156 个站点里 134 个是这种，
//! 藤原 164 个里也有若干，饭太硬、王二小、摸鱼儿全都有。
//!
//! 但这类站根本不需要任何脚本运行时 —— 它就是一个标准化的 JSON HTTP 接口
//! （苹果 CMS / MacCMS 的 `provide/vod` 协议）：
//!
//! ```text
//! GET {api}?ac=list                          → {class:[{type_id,type_name}], ...}
//! GET {api}?ac=detail&t={tid}&pg={page}      → {list:[{vod_id,vod_name,vod_pic,...}]}
//! GET {api}?ac=detail&wd={keyword}&pg={page} → 同上
//! GET {api}?ac=detail&ids={id}               → {list:[一条详情，含 vod_play_url]}
//! ```
//!
//! 所以这里用进程内 reqwest 直接对接，映射成 `Item` / `Detail` / `PlayUrl`。
//! 好处很明显：**零冷启动**（JVM 要 2~5 秒，这里几百毫秒），
//! 不占进程槽位，也不会因为壳解密失败而整站报错。
//!
//! ## 与 TVBox 的差异
//!
//! `vod_play_url` / `vod_play_from` 用的是苹果 CMS 的老式分隔符：
//!
//! ```text
//! vod_play_from = "量子$$$非凡"
//! vod_play_url  = "第01集$http://a/1.m3u8#第02集$http://a/2.m3u8$$$第01集$http://b/1.m3u8"
//! ```
//!
//! 即 `$$$` 分线路、`#` 分集、`$` 分「集名 / 地址」。解析时要按这两个
//! 分隔符切开，并把线路名回填到 `Episode.source`，前端才能按线路分组。
//! 有些站用 `#` 之外的分隔符（`&`、`\n`），这里一并容错。

use std::collections::HashMap;
use std::time::Duration;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::model::{Detail, Episode, Item, PlayUrl, SourceSpec};
use crate::runtime::{Capabilities, SourceRuntime};

/// 判定一个 `api` 是不是 CMS 采集接口。
///
/// 判据刻意放得很宽：只要带 `http(s)://` 且路径里有 `api.php`
/// 或带 `provide/vod`，就当 CMS。实测各站变体很多：
///
/// ```text
/// https://lbapi9.com/api.php/provide/vod/
/// https://api.ddapi.cc/api.php/provide/vod/
/// https://api.xjzyapi.xyz/provide/vod
/// https://caiji.xxx.com/api.php/provide/vod/?ac=list
/// https://json.xingba222.com/api.php/provide/vod/?ac=list
/// ```
///
/// 注意**不能**把 `.py` / `.js` / `.jar` 结尾的脚本源误判进来，
/// 所以这里额外排除这几种扩展名。
pub fn is_cms_api(api: &str) -> bool {
    let a = api.trim();
    if a.is_empty() {
        return false;
    }
    let lower = a.to_ascii_lowercase();
    // 脚本源不是 CMS
    let base = lower.split(['?', '#']).next().unwrap_or(&lower);
    if base.ends_with(".py") || base.ends_with(".js") || base.ends_with(".mjs") || base.ends_with(".jar")
    {
        return false;
    }
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }
    lower.contains("api.php") || lower.contains("provide/vod") || lower.contains("/api.php/")
}

/// 浏览器 UA。多数采集站对非浏览器 UA 直接返回空列表。
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// 单次请求超时。采集站响应普遍在 1 秒内，15 秒足以覆盖慢站，
/// 又不至于让整轮聚合搜索被一个坏站拖死。
const REQ_TIMEOUT: Duration = Duration::from_secs(15);

/// CMS 采集站运行时。
pub struct CmsRuntime {
    spec: SourceSpec,
    http: reqwest::Client,
}

impl CmsRuntime {
    pub fn new(spec: SourceSpec) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(REQ_TIMEOUT)
            .connect_timeout(Duration::from_secs(10))
            .user_agent(UA)
            // 采集站经常给压缩响应，但 content-length 与实际不符，
            // 关掉自动解压会让部分站返回乱码。这里保持开启。
            .gzip(true)
            .build()
            .map_err(|e| Error::Net(format!("创建 HTTP 客户端失败：{e}")))?;
        Ok(CmsRuntime { spec, http })
    }

    /// 拼接口地址。
    ///
    /// 订阅里的 `api` 可能已经带了 `?ac=list` 之类的尾巴（实测
    /// `json.xingba222.com` 就是），也可能不带。这里统一处理：
    /// **剥掉旧的 query**，再按需要拼新的，避免出现 `?ac=detail&ac=list`
    /// 这种双 query 让站方解析错乱。
    fn endpoint(&self, params: &[(&str, String)]) -> String {
        let base = self.spec.api.trim();
        // 剥掉 `?` 之后的部分，只保留协议+主机+路径
        let base = base.split('?').next().unwrap_or(base).trim_end_matches('&');
        // 确保以 `/` 结尾（部分站对 `provide/vod` 和 `provide/vod/` 敏感）
        let base = if base.contains("provide/vod") && !base.ends_with('/') {
            format!("{base}/")
        } else {
            base.to_string()
        };
        let qs: Vec<String> = params
            .iter()
            .map(|(k, v)| format!("{}={}", k, urlencode(v)))
            .collect();
        if qs.is_empty() {
            base
        } else {
            format!("{base}?{}", qs.join("&"))
        }
    }

    async fn get_json(&self, url: &str) -> Result<Value> {
        let resp = self
            .http
            .get(url)
            .header("Referer", &self.spec.api)
            .send()
            .await
            .map_err(|e| Error::Net(format!("请求失败：{e}")))?;
        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| Error::Net(format!("读取响应失败：{e}")))?;
        if !status.is_success() {
            return Err(Error::Net(format!("HTTP {status}")));
        }
        // 采集站常见的两种「假成功」：
        //   1. 返回 HTML 错误页（域名过期、被墙）
        //   2. 返回空 body
        if bytes.is_empty() {
            return Err(Error::Remote("接口返回空响应".into()));
        }
        let text = crate::config::decode_bytes(&bytes, None).0;
        let t = text.trim_start();
        if t.starts_with('<') {
            return Err(Error::Remote("接口返回的是网页而不是 JSON（域名可能失效）".into()));
        }
        serde_json::from_str(&text)
            .map_err(|e| Error::Protocol(format!("JSON 解析失败：{e}；开头：{}", t.chars().take(80).collect::<String>())))
    }

    /// `ac=list`：拿分类列表 + 首页推荐。
    ///
    /// 采集站的 `ac=list` 返回：
    /// ```json
    /// { "class": [{"type_id": 1, "type_name": "电影"}, ...],
    ///   "list":  [{"vod_id": 123, "vod_name": "...", ...}] }
    /// ```
    /// `list` 有时带、有时不带，所以两个字段都按可选处理。
    async fn fetch_home(&self) -> Result<Value> {
        let url = self.endpoint(&[("ac", "list".into())]);
        self.get_json(&url).await
    }

    /// 分类内容 / 搜索。采集站的 `ac=detail` 是**唯一**能给播放地址的接口。
    async fn fetch_list(
        &self,
        keyword: Option<&str>,
        tid: Option<&str>,
        page: u32,
    ) -> Result<Value> {
        let mut params: Vec<(&str, String)> = vec![
            ("ac", "detail".into()),
            ("pg", page.max(1).to_string()),
        ];
        if let Some(wd) = keyword.filter(|s| !s.trim().is_empty()) {
            params.push(("wd", wd.trim().to_string()));
        } else if let Some(t) = tid.filter(|s| !s.trim().is_empty()) {
            params.push(("t", t.trim().to_string()));
        }
        let url = self.endpoint(&params);
        self.get_json(&url).await
    }

    /// 按 id 拿单条详情（含 `vod_play_url`）。
    async fn fetch_detail(&self, id: &str) -> Result<Value> {
        // 采集站的 id 可能是纯数字，也可能是 `123-1-2`（站内复合 id）。
        // `ids` 参数只认纯数字部分，所以取第一段。
        let pure = id.split('-').next().unwrap_or(id);
        let url = self.endpoint(&[("ac", "detail".into()), ("ids", pure.to_string())]);
        self.get_json(&url).await
    }
}

/// 极简 urlencode：只转义会让 query 解析出错的字符。
///
/// 不引入 `urlencoding` crate —— 搜索关键词里主要是中文和空格，
/// 中文交给 reqwest 自己编码（它对 URL 里的非 ASCII 会正确处理），
/// 这里只需要处理 `&` `=` `#` `+` 这几个会破坏 query 结构的字符。
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("%26"),
            '=' => out.push_str("%3D"),
            '#' => out.push_str("%23"),
            '+' => out.push_str("%2B"),
            '%' => out.push_str("%25"),
            ' ' => out.push_str("%20"),
            _ => out.push(ch),
        }
    }
    out
}

/// 把采集站的 `list` 数组映射成 `Item`。
fn map_items(v: &Value) -> Vec<Item> {
    let arr = v
        .get("list")
        .and_then(|x| x.as_array())
        .or_else(|| v.as_array())
        .cloned()
        .unwrap_or_default();
    arr.iter()
        .filter_map(|o| {
            let id = sfield(o, &["vod_id", "id"])?;
            let name = sfield(o, &["vod_name", "name"])?;
            if name.trim().is_empty() {
                return None;
            }
            // 广告过滤：采集站里混进来的「加群」「推广」条目
            let remarks = sfield(o, &["vod_remarks", "remarks"]);
            if crate::adfilter::should_drop_item(&name, remarks.as_deref()) {
                return None;
            }
            Some(Item {
                id,
                name,
                pic: sfield(o, &["vod_pic", "pic"]).filter(|p| p.starts_with("http")),
                year: sfield(o, &["vod_year", "year"]),
                remarks,
                tag: None,
            })
        })
        .collect()
}

/// 按候选键名取字符串字段。采集站字段名各站略有差异，统一在这里容错。
fn sfield(o: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        match o.get(*k) {
            Some(Value::String(s)) if !s.trim().is_empty() => return Some(s.trim().to_string()),
            Some(Value::Number(n)) => return Some(n.to_string()),
            _ => {}
        }
    }
    None
}

/// 解析 `vod_play_url` + `vod_play_from` 成剧集列表。
///
/// 格式（苹果 CMS 传统）：
///
/// ```text
/// from: "量子$$$非凡"
/// url:  "第01集$http://a/1.m3u8#第02集$http://a/2.m3u8$$$第01集$http://b/1.m3u8"
/// ```
///
/// 三条约定要容错：
/// 1. `$$$` 分线路 —— 但有的站用 `$$$` 之外的分隔，甚至只给一条线；
/// 2. `#` 分集 —— 有的站用 `&` 或换行；
/// 3. `$` 分「集名 / 地址」—— 有的站只给地址不带集名。
fn parse_play_urls(url_field: &str, from_field: &str) -> Vec<Episode> {
    if url_field.trim().is_empty() {
        return Vec::new();
    }
    let froms: Vec<&str> = from_field.split("$$$").map(|s| s.trim()).collect();
    let lines: Vec<&str> = url_field.split("$$$").collect();
    let mut out: Vec<Episode> = Vec::new();

    for (li, line) in lines.iter().enumerate() {
        let source = froms
            .get(li)
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_default();
        // 集分隔符：优先 `#`，没有再试 `&` / 换行
        let sep = if line.contains('#') {
            '#'
        } else if line.contains('\n') {
            '\n'
        } else if line.contains('&') && !line.contains("$http") {
            '&'
        } else {
            '#'
        };
        for seg in line.split(sep) {
            let seg = seg.trim();
            if seg.is_empty() {
                continue;
            }
            // `集名$地址` 或 `集名$地址$...`（有的站第三段是别的元数据）
            let (name, url) = match seg.split_once('$') {
                Some((n, u)) => {
                    // 地址里本身可能带 `$`，只取第一段作为地址
                    let u = u.trim();
                    let u = if u.starts_with("http") {
                        // 地址后面的 $ 是多余字段，切掉
                        u.split('$').next().unwrap_or(u).trim().to_string()
                    } else {
                        u.to_string()
                    };
                    (n.trim().to_string(), u)
                }
                None => (seg.to_string(), seg.to_string()),
            };
            let url = url.trim().to_string();
            if !url.starts_with("http") {
                continue;
            }
            let name = if name.is_empty() || name == url {
                format!("第{}集", out.len() + 1)
            } else {
                name
            };
            out.push(Episode {
                name,
                url,
                source: source.clone(),
            });
        }
    }
    out
}

#[async_trait::async_trait]
impl SourceRuntime for CmsRuntime {
    fn spec(&self) -> &SourceSpec {
        &self.spec
    }

    fn capabilities(&self) -> Capabilities {
        // 采集站三样都支持：搜索、详情、播放地址。
        // 分类（home/category）也支持，但不是 Capabilities 位里的一位。
        Capabilities {
            search: self.spec.searchable,
            detail: true,
            play: true,
        }
    }

    fn is_alive(&self) -> bool {
        // 进程内运行时没有子进程可死，恒为 true。
        // 真正的可用性由每次请求的结果体现（失败会走 pool 的熔断）。
        true
    }

    async fn search(&self, key: &str, page: u32, _quick: bool) -> Result<Vec<Item>> {
        let v = self.fetch_list(Some(key), None, page).await?;
        let items = map_items(&v);
        if items.is_empty() {
            // 采集站搜索无结果时返回 `{"list":[]}`，这是正常状态，
            // 不是错误 —— 返回空列表让聚合搜索记为 empty。
            return Ok(items);
        }
        Ok(items)
    }

    async fn detail(&self, id: &str) -> Result<Detail> {
        let v = self.fetch_detail(id).await?;
        let arr = v
            .get("list")
            .and_then(|x| x.as_array())
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("详情接口没有返回 list：{id}")))?;
        let o = arr
            .first()
            .ok_or_else(|| Error::NotFound(format!("详情接口 list 为空：{id}")))?;

        let play_url = sfield(o, &["vod_play_url"]).unwrap_or_default();
        let play_from = sfield(o, &["vod_play_from"]).unwrap_or_default();
        let episodes = parse_play_urls(&play_url, &play_from);

        Ok(Detail {
            id: sfield(o, &["vod_id"]).unwrap_or_else(|| id.to_string()),
            name: sfield(o, &["vod_name"]).unwrap_or_default(),
            pic: sfield(o, &["vod_pic"]).filter(|p| p.starts_with("http")),
            year: sfield(o, &["vod_year"]),
            area: sfield(o, &["vod_area"]),
            cate: sfield(o, &["vod_class", "type_name"]),
            remarks: sfield(o, &["vod_remarks"]),
            content: sfield(o, &["vod_content", "vod_blurb"])
                .map(|s| strip_tags(&s)),
            director: sfield(o, &["vod_director"]),
            actors: sfield(o, &["vod_actor"]),
            episodes,
        })
    }

    async fn play(&self, flag: &str, id: Option<&str>) -> Result<Vec<PlayUrl>> {
        // `flag` 就是剧集真实地址（前端从 `episode.url` 传上来）。
        // 采集站给的多是 m3u8 / mp4 直链，`parse = 0` 表示可直接播。
        //
        // `id` 在某些调用路径里是站内 id，此时要重新拉详情找地址。
        let url = if flag.trim().starts_with("http") {
            flag.trim().to_string()
        } else if let Some(i) = id.filter(|s| !s.trim().is_empty()) {
            // 没给直链 → 按 id 拉详情，在剧集里找同名/同序号的
            let d = self.detail(i).await?;
            d.episodes
                .iter()
                .find(|e| e.url == flag || e.name == flag)
                .map(|e| e.url.clone())
                .ok_or_else(|| {
                    Error::NotFound(format!("详情里找不到这一集：{flag}"))
                })?
        } else {
            return Err(Error::BadParams("缺少播放地址".into()));
        };

        // 处理常见的「需要解析」包装：
        // 采集站有时给的是解析页地址（`...?url=xxx.m3u8`），
        // 把内层地址抽出来当直链用。
        let (final_url, parse) = unwrap_parse_url(&url);

        Ok(vec![PlayUrl {
            name: String::new(),
            url: final_url,
            headers: HashMap::new(),
            parse,
            content_type: None,
            player_type: None,
            preview: false,
            real_secs: None,
        }])
    }

    async fn home(&self) -> Result<Value> {
        let v = self.fetch_home().await?;
        // 归一成 `{class:[...], list:[...]}`，与 JAR 源的 homeContent 同形，
        // 这样 `commands::site_home` 的 `parse_vod_list` 不用改。
        let mut classes: Vec<Value> = Vec::new();
        if let Some(arr) = v.get("class").and_then(|x| x.as_array()) {
            for c in arr {
                let id = sfield(c, &["type_id"]).unwrap_or_default();
                let name = sfield(c, &["type_name"]).unwrap_or_default();
                if id.is_empty() || name.is_empty() {
                    continue;
                }
                classes.push(serde_json::json!({ "type_id": id, "type_name": name }));
            }
        }
        let items = map_items(&v);
        let list: Vec<Value> = items
            .iter()
            .map(|it| {
                let mut o = serde_json::json!({
                    "vod_id": it.id,
                    "vod_name": it.name,
                });
                if let Some(p) = &it.pic {
                    o["vod_pic"] = Value::String(p.clone());
                }
                if let Some(r) = &it.remarks {
                    o["vod_remarks"] = Value::String(r.clone());
                }
                if let Some(y) = &it.year {
                    o["vod_year"] = Value::String(y.clone());
                }
                o
            })
            .collect();
        Ok(serde_json::json!({ "class": classes, "list": list }))
    }

    async fn category(
        &self,
        tid: &str,
        page: u32,
        _filter: bool,
        _extend: &HashMap<String, String>,
    ) -> Result<Value> {
        let v = self.fetch_list(None, Some(tid), page).await?;
        let items = map_items(&v);
        let list: Vec<Value> = items
            .iter()
            .map(|it| {
                let mut o = serde_json::json!({
                    "vod_id": it.id,
                    "vod_name": it.name,
                });
                if let Some(p) = &it.pic {
                    o["vod_pic"] = Value::String(p.clone());
                }
                if let Some(r) = &it.remarks {
                    o["vod_remarks"] = Value::String(r.clone());
                }
                if let Some(y) = &it.year {
                    o["vod_year"] = Value::String(y.clone());
                }
                o
            })
            .collect();
        // 采集站用 `pagecount` 表示总页数，`limit`/`total` 也可能出现。
        let pagecount = v
            .get("pagecount")
            .and_then(|x| x.as_i64())
            .or_else(|| v.get("total").and_then(|x| x.as_i64()))
            .unwrap_or(0);
        Ok(serde_json::json!({
            "list": list,
            "page": page,
            "pagecount": pagecount,
            "limit": v.get("limit").cloned().unwrap_or(Value::Null),
            "total": v.get("total").cloned().unwrap_or(Value::Null),
        }))
    }

    async fn ping(&self) -> Result<u64> {
        let started = std::time::Instant::now();
        // 用最轻的 `ac=list` 探活（不带详情，响应小）
        self.fetch_home().await?;
        Ok(started.elapsed().as_millis() as u64)
    }
}

/// 剥掉 HTML 标签（采集站的 `vod_content` 常带 `<p>` 和 `&nbsp;`）。
fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .trim()
        .to_string()
}

/// 从「解析包装地址」里抽出真实直链。
///
/// 采集站有时不给直链，而给一个需要二次解析的地址：
///
/// ```text
/// https://jx.xxx.com/?url=https://cdn.xxx.com/a.m3u8
/// https://jx.xxx.com/jx.php?url=https%3A%2F%2Fcdn.xxx.com%2Fa.m3u8
/// ```
///
/// 这种地址直接喂播放器会打开解析站的网页（黑屏）。
/// 如果内层是明确的媒体地址，就抽出来当直链（`parse = 0`）；
/// 否则保留原地址并标 `parse = 1`（需要嗅探/解析）。
fn unwrap_parse_url(url: &str) -> (String, i32) {
    // 已经是媒体地址 → 直链
    if is_media_url(url) {
        return (url.to_string(), 0);
    }
    // 尝试从 query 里找 `url=` 参数
    if let Some(q) = url.split('?').nth(1) {
        for pair in q.split('&') {
            let mut kv = pair.splitn(2, '=');
            let k = kv.next().unwrap_or("");
            let v = kv.next().unwrap_or("");
            if k.eq_ignore_ascii_case("url") && !v.is_empty() {
                let inner = percent_decode(v);
                if is_media_url(&inner) {
                    return (inner, 0);
                }
            }
        }
    }
    // 认不出来 → 交给上层去嗅探/WebView 解析
    (url.to_string(), 1)
}

/// 是否像媒体直链（按扩展名判断）。
fn is_media_url(u: &str) -> bool {
    let path = u.split(['?', '#']).next().unwrap_or(u).to_ascii_lowercase();
    [".m3u8", ".mp4", ".flv", ".ts", ".mkv", ".mov"]
        .iter()
        .any(|ext| path.ends_with(ext))
}

/// 极简百分号解码（只处理 `%XX`）。
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hi = (b[i + 1] as char).to_digit(16);
            let lo = (b[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 识别cms接口() {
        assert!(is_cms_api("https://lbapi9.com/api.php/provide/vod/"));
        assert!(is_cms_api("https://api.xjzyapi.xyz/provide/vod"));
        assert!(is_cms_api(
            "https://json.xingba222.com/api.php/provide/vod/?ac=list"
        ));
        // 脚本源不能误判
        assert!(!is_cms_api("https://pan.szfx.top/down.php/xxx.py"));
        assert!(!is_cms_api("https://a.com/x.js"));
        // 类名不是
        assert!(!is_cms_api("csp_Douban"));
        assert!(!is_cms_api(""));
    }

    #[test]
    fn 解析多线路播放地址() {
        let from = "量子$$$非凡";
        let url = "第01集$http://a/1.m3u8#第02集$http://a/2.m3u8$$$第01集$http://b/1.m3u8";
        let eps = parse_play_urls(url, from);
        assert_eq!(eps.len(), 3);
        assert_eq!(eps[0].name, "第01集");
        assert_eq!(eps[0].url, "http://a/1.m3u8");
        assert_eq!(eps[0].source, "量子");
        assert_eq!(eps[2].source, "非凡");
        assert_eq!(eps[2].url, "http://b/1.m3u8");
    }

    #[test]
    fn 解析无集名的播放地址() {
        // 只给地址、不带集名
        let eps = parse_play_urls("http://a/1.m3u8#http://a/2.m3u8", "");
        assert_eq!(eps.len(), 2);
        assert_eq!(eps[0].name, "第1集");
        assert_eq!(eps[1].url, "http://a/2.m3u8");
    }

    #[test]
    fn 抽取解析包装里的直链() {
        let (u, p) = unwrap_parse_url("https://jx.xx.com/?url=https://cdn.xx.com/a.m3u8");
        assert_eq!(u, "https://cdn.xx.com/a.m3u8");
        assert_eq!(p, 0);

        // 编码过的
        let (u2, p2) = unwrap_parse_url(
            "https://jx.xx.com/jx.php?url=https%3A%2F%2Fcdn.xx.com%2Fa.m3u8",
        );
        assert_eq!(u2, "https://cdn.xx.com/a.m3u8");
        assert_eq!(p2, 0);

        // 认不出来的保留原样，标需要解析
        let (u3, p3) = unwrap_parse_url("https://jx.xx.com/play/abc");
        assert_eq!(u3, "https://jx.xx.com/play/abc");
        assert_eq!(p3, 1);
    }

    #[test]
    fn 剥掉html标签() {
        assert_eq!(
            strip_tags("<p>简介&nbsp;内容</p>"),
            "简介 内容"
        );
    }
}
