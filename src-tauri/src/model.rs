//! 暮光 数据模型：与 `docs/IPC-CONTRACT.md`、`src/lib/types.ts` 三方逐字对应。
//! 修改此处必须同步修改 TS 类型，否则前端会在编译期或运行期失配。

use serde::{Deserialize, Serialize};

/// 源执行器类型。`Builtin` 用于内置直播/EPG 能力，无外部进程。
///
/// `Cms` 是**进程内**的采集站运行时：订阅里 `api` 写的是
/// `https://xxx/api.php/provide/vod/` 这类 HTTP 接口，不需要 JVM/Node/Python，
/// 由 `runtime::cms` 用 reqwest 直接对接。见该模块顶部说明。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeKind {
    Js,
    Py,
    Drpy,
    Jar,
    Builtin,
    Cms,
    /// 猫爪（catpaw / CatVodSpiderios）JS 插件站点：api 形如
    /// `catpaw://<脚本MD5>/spider/<key>/3`，由 runtime::catpaw 的共享本地服务执行。
    Catpaw,
}

impl RuntimeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RuntimeKind::Js => "js",
            RuntimeKind::Py => "py",
            RuntimeKind::Drpy => "drpy",
            RuntimeKind::Jar => "jar",
            RuntimeKind::Builtin => "builtin",
            RuntimeKind::Cms => "cms",
            RuntimeKind::Catpaw => "catpaw",
        }
    }

    /// sidecar 是否为独立子进程。
    ///
    /// **Js 也是进程外**：它复用 Node sidecar 跑（见 runtime/js.rs 的设计说明），
    /// 不是进程内 QuickJS。之前这里漏掉了 Js，导致所有 JS 源在
    /// `pool::acquire` 就被判「不支持外部进程」而永远起不来。
    ///
    /// 只有 Builtin / Cms 没有独立进程。
    pub fn is_process(self) -> bool {
        matches!(
            self,
            RuntimeKind::Py | RuntimeKind::Drpy | RuntimeKind::Jar | RuntimeKind::Js
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Health {
    Unknown,
    Ok,
    Slow,
    Dead,
}

impl Default for Health {
    fn default() -> Self {
        Health::Unknown
    }
}

/// 点播条目（搜索结果 / 列表项）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pic: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remarks: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<String>,
    /// 源给的条目类型标记（TVBox 的 `vod_tag`）。
    ///
    /// ## 为什么必须透到前端
    ///
    /// 网盘类站点（潇洒的「夸克网盘 / UC网盘 / 百度网盘 / 123云盘 …」）不是
    /// 影片目录，而是**文件夹浏览器**：列表里既有文件夹也有文件，
    /// 靠 `vod_tag` 区分（`folder` / `file`）。
    ///
    /// 以前这里把它丢了，于是文件夹被当成影片：点进去走详情接口，
    /// 详情返回 0 集 —— 用户看到的就是「网盘站点打不开 / 没有选集」。
    /// 透传之后前端才知道「这个条目该继续进目录，而不是开详情页」。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPage {
    pub items: Vec<Item>,
    pub page: u32,
    pub has_next: bool,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Episode {
    pub name: String,
    pub url: String,
    /// 所属播放线路名（TVBox 的 `vod_play_from`，如「师兄」「量子」「非凡」）。
    ///
    /// 一个片子通常有多个线路，每个线路各有完整的一套集数。
    /// 前端据此**按线路分组**显示：先让用户选线路，再看该线路的集数。
    /// 之前把所有线路平铺成一个长列表（330 集里混着「师兄1 · 第01集」
    /// 「大师兄 · 第02集」…），既难找集也分不清来源。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Detail {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pic: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remarks: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub director: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actors: Option<String>,
    #[serde(default)]
    pub episodes: Vec<Episode>,
}

/// 宽松解析 `url` 字段：接受字符串、数组、null，任何形态都不让整条记录失败。
///
/// ## 数组形态怎么取值
///
/// TVBox 的多清晰度约定是 `[名称1, 地址1, 名称2, 地址2, …]`。
/// 这里取**第一个地址**（奇数下标里第一个非空字符串）作为本条记录的地址，
/// 保证「至少能播」。完整的多清晰度展开由 `runtime::process::play`
/// 用 `play_variants` 完成 —— 它会把每一对拆成独立的一条地址。
///
/// 单元素数组 `["https://x/a.m3u8"]` 这种（有些源把裸地址包进数组）
/// 直接当成字符串地址处理。
fn de_url_lenient<'de, D>(d: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize as _;
    let v = serde_json::Value::deserialize(d)?;
    Ok(match v {
        serde_json::Value::String(s) => s,
        serde_json::Value::Array(arr) => {
            let strs: Vec<String> = arr
                .into_iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .filter(|s| !s.trim().is_empty())
                .collect();
            // 偶数个 → 视为 [名称, 地址, …]，取下标 1；否则取第一个
            let idx = if strs.len() >= 2 && strs.len() % 2 == 0 {
                1
            } else {
                0
            };
            strs.get(idx).cloned().unwrap_or_default()
        }
        _ => String::new(),
    })
}

/// 宽松解析 `header` 字段：对象、JSON 字符串、null 都吃，任何形态都不报错。
///
/// ## 为什么不能只认对象
///
/// 蜘蛛里 `header` 常常是**手拼的 JSON 字符串**（它们要直接塞进
/// HTTP 请求）。严格按 `HashMap` 解析会让整条 `PlayUrl` 失败并被丢弃，
/// 用户侧表现就是「详情能进、点播放 0 条地址」。
///
/// 值统一转成字符串：数字/布尔按字面量，对象/数组用 JSON 序列化 ——
/// 请求头最终都要变成 `key: value` 文本，这样最不容易丢信息。
fn de_headers_lenient<'de, D>(d: D) -> Result<std::collections::HashMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize as _;

    fn to_map(v: &serde_json::Value) -> std::collections::HashMap<String, String> {
        let mut out = std::collections::HashMap::new();
        if let Some(o) = v.as_object() {
            for (k, val) in o {
                let s = match val {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Null => continue,
                    other => other.to_string(),
                };
                if !k.trim().is_empty() {
                    out.insert(k.clone(), s);
                }
            }
        }
        out
    }

    let v = serde_json::Value::deserialize(d)?;
    match &v {
        serde_json::Value::Object(_) => Ok(to_map(&v)),
        // 字符串：先尝试当 JSON 对象解析；不是 JSON 就放弃（不报错）
        serde_json::Value::String(s) => {
            let t = s.trim();
            if t.starts_with('{') {
                if let Ok(inner) = serde_json::from_str::<serde_json::Value>(t) {
                    return Ok(to_map(&inner));
                }
            }
            Ok(Default::default())
        }
        _ => Ok(Default::default()),
    }
}

/// 播放地址。`parse`: 0=直链, 1=需嗅探, 2=需 WebView 解析。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayUrl {
    /// 线路名。**源经常不返回这个字段**（playerContent 的约定里它是可选的），
    /// 所以必须给 default，否则 `from_value` 整条失败被丢弃
    /// （实测所有站点 play 都返回「0 条地址」就是这么来的）。
    #[serde(default)]
    pub name: String,
    /// 播放地址。
    ///
    /// ## 为什么是「宽松反序列化」
    ///
    /// TVBox 的 `playerContent` 约定里，`url` **有两种形态**：
    ///
    /// 1. 字符串：`{"url":"https://x/a.m3u8","parse":0}`
    /// 2. 数组（多清晰度）：`{"url":["1080","https://x/a.m3u8"],"parse":0}`
    ///    偶数个元素，`[名称, 地址, 名称, 地址, …]` 交替。
    ///
    /// 这里原来是 `String`，遇到数组形态时 `from_value` **整条失败**，
    /// 结果被 `filter_map(…ok())` 静默丢弃 —— 界面显示「播放 ok：0 条地址」。
    ///
    /// 实测（2026-12-21）：
    /// - 瓜子影视 `{"url":["1080","https://vd.wmvbo.com/…/index.m3u8"]}`
    /// - 哔哩合集 `{"url":["清晰 480P","http://…&qn=32&type=mpd","流畅 360P","http://…&qn=16&type=mpd"]}`
    ///
    /// 两个站点都能搜到、能进详情、**唯独点播放没反应**，就是这条。
    /// 所以这里放宽成「字符串或数组都能吃」；真正的多清晰度展开在
    /// `runtime::process::play` 里做（那里能把数组拆成多条地址）。
    #[serde(default, deserialize_with = "de_url_lenient")]
    pub url: String,
    /// 请求头。TVBox 源用的键名是 **`header`（单数）**，
    /// 这里用 alias 同时认 `header` 和 `headers`。
    ///
    /// ## 为什么需要宽松反序列化
    ///
    /// 源的 `header` 实际有两种形态：
    ///
    /// 1. 对象：`{"header":{"User-Agent":"…","Referer":"…"}}`
    /// 2. **JSON 字符串**：`{"header":"{\"User-Agent\":\"Lavf/57.83.100\"}"}`
    ///
    /// 第 2 种在蜘蛛里很常见（它们本来就要把 header 塞进 HTTP 请求，
    /// 习惯直接拼成字符串）。而这里是 `HashMap`，遇到字符串就反序列化
    /// 失败 —— 和 `url` 数组那个 bug 一样，**整条 PlayUrl 被静默丢弃**，
    /// 界面显示「播放 ok：0 条地址」。
    ///
    /// 实测（2026-12-21）三个站点全部命中这个形态：
    /// - 木偶 `"header":"{\"Origin\":\"https://pan.baidu.com\",\"Cookie\":\"…\"}"`
    /// - 瓜子影视 `"header":"{\"User-Agent\":\"Lavf/57.83.100\",…}"`
    /// - 哔哩合集 `"header":"{\"cookie\":\"\",\"User-Agent\":\"…\"}"`
    #[serde(
        default,
        alias = "header",
        alias = "hheaders",
        deserialize_with = "de_headers_lenient"
    )]
    pub headers: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub parse: i32,
    /// 源声明的媒体类型（`video/x-flv` / `application/x-mpegURL` 等）。
    ///
    /// ## 为什么需要它
    ///
    /// 哔哩官源的 `play()` 会明确写 `result["contentType"] = "video/x-flv"`，
    /// 但它给的地址后缀是 `.m4s`（fMP4 分片命名），前端按后缀分流会判成
    /// 「原生直链」，于是 `<video src>` 直接吃 FLV → 解码失败 → 黑屏。
    ///
    /// 有了这个字段，前端可以优先信源的类型声明，再退回看后缀。
    #[serde(
        skip_serializing_if = "Option::is_none",
        rename = "contentType",
        alias = "format",
        default
    )]
    pub content_type: Option<String>,
    /// 站点声明的 `playerType`，由 `play` 命令按 siteKey 注入。
    ///
    /// 源自己的 `playerContent` 不返回这个字段，所以 default 掉；
    /// 命令层查站点配置补上，前端据此决定「要不要走外置播放器」。
    #[serde(
        skip_serializing_if = "Option::is_none",
        rename = "playerType",
        default
    )]
    pub player_type: Option<String>,
    /// 该地址是会员片的**试看片段**（拿不到完整正片）。
    ///
    /// 哔哩官方接口对未登录用户会给 `is_preview: 1` —— 地址能播，
    /// 但只有几十秒，而接口上报的 `timelength` 仍是正片长度。
    /// 前端据此提示用户，避免「进度条 29 分钟、20 秒就播完」的困惑。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preview: bool,
    /// 试看片的**真实**可播时长（秒）。
    ///
    /// 接口上报的时长是正片长度（如 29 分 26 秒），而试看片段只有
    /// 约 1 分钟 —— 进度条按前者铺开、播到 1 分钟就结束，用户看到
    /// 的就是「时长不对」。有值时前端用它兜住进度条。
    #[serde(
        skip_serializing_if = "Option::is_none",
        rename = "realSecs",
        default
    )]
    pub real_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Site {
    pub key: String,
    pub name: String,
    pub kind: RuntimeKind,
    pub searchable: bool,
    pub quick_search: bool,
    pub health: Health,
    pub origin: String,
    /// 该站点在**所属订阅快照里的原始位置**（从 0 起）。
    ///
    /// 合并视图按「全局首次出现」排，跨订阅有同名站点时会错位
    /// （实测「多多」「苹果」同时存在于潇洒/饭太硬/快播三个订阅，
    /// 结果它们抢占了快播订阅的前两位）。点播页要按订阅自己的顺序
    /// 取首站，所以必须带上这个原始序号。
    #[serde(default)]
    pub order: u32,
    /// TVBox 的 `playerType`：该站点要求用哪种播放器。
    ///
    /// 官源（B站、芒果等）的 `play()` 常常返回的不是直链，而是需要特定
    /// 运行环境的播放页。TVBox 约定：不填/0 = 内置内核，1 = 系统播放器，
    /// **2 = 外置 WebView 播放器**。
    ///
    /// 风影给 `bl`/`bili` 两个哔哩站都标了 `playerType: "2"`。
    /// 暮光此前完全没有这个字段，一律塞内置内核，于是哔哩「能搜到、
    /// 能出集，点播放黑屏」。保留成字符串，因为源里数字和字符串混用。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player_type: Option<String>,
}

/// 源描述，来自订阅配置；决定如何实例化 sidecar。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceSpec {
    pub key: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: RuntimeKind,
    /// 站点入口：`csp_Xxx`（对应 jar 里的类名）/ py 文件 / js 脚本 / drpy URL
    #[serde(default)]
    pub api: String,
    /// 扩展配置（很多源的鉴权参数放在这里）
    #[serde(default)]
    pub ext: String,
    /// 要注入给源脚本的环境变量（**由程序填入，不来自订阅**）。
    ///
    /// ## 为什么需要
    ///
    /// 哔哩会员番剧对匿名用户只给「试看片段」（`is_preview: 1`），
    /// 接口上报的时长却是正片长度 —— 这就是用户看到的「时长不对」。
    ///
    /// 靠我们调接口解决不了（匿名就是匿名），必须**让源自己带着
    /// Cookie 去取流**。drpy 源读这个的方式是固定的：
    ///
    ///   ```js
    ///   const RULE_CK = "cookie";
    ///   let cookie = getItem(RULE_CK, "");   // → local.get(RKEY, "cookie")
    ///   ```
    ///
    /// 所以把 `{ "drpy_bili": { "cookie": "SESSDATA=…" } }` 塞进
    /// 宿主的 `local` 存储，源就会自动带上 —— 这是 winbox/TVBox
    /// 生态的标准做法。
    ///
    /// 字段用 `skip_deserializing` + `skip_serializing`：既不该从
    /// 订阅 JSON 里被读进来（安全），也不该被序列化回前端。
    #[serde(skip)]
    pub env: Option<serde_json::Value>,
    /// 【关键】该站点实际执行的 JAR 路径。
    ///
    /// TVBox 生态里 `api: "csp_Douban"` 只是「类名」，真正的实现代码在配置顶层的
    /// `spider` 字段指向的 jar 里。少了这个，`csp_*` 站点就是空壳——没有任何
    /// 可执行的代码，必然报「不支持」。
    ///
    /// 值可能带 `;md5;xxx` 后缀（jar 的完整性校验），执行前需要剥掉。
    #[serde(default)]
    pub jar: String,
    #[serde(default = "default_true")]
    pub searchable: bool,
    #[serde(default)]
    pub quick_search: bool,
    #[serde(default)]
    pub origin: String,
    /// 在所属订阅快照里的原始位置（解析配置时写入，用于保序）
    #[serde(default)]
    pub order: u32,
    /// 见 `Site::player_type`。源里既可能写 `"2"` 也可能写 `2`。
    #[serde(rename = "playerType", default, deserialize_with = "de_opt_string")]
    pub player_type: Option<String>,
}

impl SourceSpec {
    /// 剥掉 `;md5;...` 后的实际 jar 地址。
    pub fn jar_url(&self) -> &str {
        match self.jar.split_once(";md5;") {
            Some((u, _)) => u,
            None => self.jar.as_str(),
        }
    }

    /// 该站点是否依赖 JAR 执行（`csp_*` 形式）。
    pub fn needs_jar(&self) -> bool {
        self.api.starts_with("csp_") || self.api.ends_with(".jar")
    }
}

pub(crate) fn default_true() -> bool {
    true
}

/// 把 `playerType` 这类"数字或字符串混用"的字段统一读成 `Option<String>`。
///
/// TVBox 源里同一个字段可能写成 `"playerType": "2"`、`"playerType": 2`，
/// 甚至 `"playerType": ""`。直接按 `Option<String>` 反序列化，遇到数字
/// 会整条站点解析失败 —— 一个字段写错就丢一个站，代价太大。
fn de_opt_string<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(match v {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Some(serde_json::Value::Number(n)) => Some(n.to_string()),
        Some(serde_json::Value::Bool(b)) => Some(if b { "1".into() } else { "0".into() }),
        // 数组/对象这种怪异写法一律当"未声明"，不要让整条站点失败
        Some(_) => None,
    })
}

impl SourceSpec {
    pub fn to_site(&self, health: Health) -> Site {
        Site {
            key: self.key.clone(),
            name: self.name.clone(),
            kind: self.kind,
            searchable: self.searchable,
            quick_search: self.quick_search,
            health,
            origin: self.origin.clone(),
            order: self.order,
            player_type: self.player_type.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveChannel {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    pub group_id: String,
    /// 多线路，天然构成 fallback 链
    pub urls: Vec<String>,
    pub health: Health,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epg_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveGroup {
    pub id: String,
    pub name: String,
    /// 该分组来自哪一份直播源（`lives[].name`，如「电视台直播③」）。
    ///
    /// 直播页左栏按「源 → 分组」两级展示，靠这个字段归并。
    /// 老快照里没有这个字段，`default` 保证反序列化不失败（显示为「订阅自带」）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// 这份分组解析自哪种直播配置格式：`m3u` / `txt` / `html`。
    ///
    /// 老快照没有该字段，反序列化默认为空；前端在为空时会按地址后缀兜底。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// 归属：订阅 id（`sub...`）或独立直播源 id（`live...`）。
    ///
    /// ## 为什么需要它
    ///
    /// 点播页只展示**当前订阅**的站点（前端按 `Site.origin === activeId` 过滤），
    /// 但直播原来是把所有启用订阅的分组无条件合并 —— 于是切到不带直播源的
    /// 订阅（如「潇洒」）后，直播页仍然显示上一个订阅（藤原）的 15000+ 个频道。
    /// 用户反馈的「切换订阅后直播源没变」正是这个。
    ///
    /// 有了归属字段，直播页可以和点播页用同一套规则过滤：
    /// 只看当前订阅自带的分组 + 用户自己添加的独立直播源。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub origin: String,
    pub channels: Vec<LiveChannel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    pub id: String,
    pub health: Health,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpgProgram {
    pub start_ms: i64,
    pub end_ms: i64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubFormat {
    Json,
    Md5,
    Html,
    Txt,
    /// 加密配置（`$#...#$` 包裹的密文）。
    ///
    /// 单独一类而不是归到 Unknown：用户需要知道「这不是软件坏了，
    /// 是这个订阅把配置加密了」，否则只会看到「添加成功但 0 个站点」。
    Encrypted,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    pub id: String,
    pub spec: String,
    /// 用户自定义名称（如「摸鱼儿」）。空表示未命名，UI 显示域名。
    #[serde(default)]
    pub name: String,
    pub fmt: SubFormat,
    /// 直播配置的实际格式（`m3u` / `txt` / `html`），由刷新时解析出的直播分组识别。
    ///
    /// `SubFormat::Txt` 同时覆盖 M3U 与 TXT 两种直播配置，只看 `fmt` 无法区分；
    /// 订阅页与「切换站点」面板的直播配置格式徽标需要这个字段来区分
    /// 「M3U 配置 / TXT 配置 / HTML 直播」。旧配置没有该字段时为空，前端按地址兜底。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub live_format: String,
    pub revision: u32,
    pub fetched_at_ms: i64,
    pub vod_count: u32,
    pub live_count: u32,
    /// 是否启用。停用的订阅仍保留在列表里（不丢配置），
    /// 但它的站点/频道不参与点播、直播与首页发现。
    ///
    /// `serde(default = "default_true")` 保证老配置（没有这个字段）读进来时
    /// 默认是启用状态，不会因为升级就全部变灰。
    #[serde(default = "crate::model::default_true")]
    pub enabled: bool,
    /// 是否随作者更新自动刷新。
    ///
    /// ## 为什么需要
    ///
    /// 订阅地址指向的是**作者维护的配置文件**，作者会不定期更新里面的
    /// 站点列表、spider jar 地址（旧 jar 失效是常态 —— 实测潇洒的
    /// 豆瓣 jar 从 20261108 换到 20261211，旧地址直接 404）。
    ///
    /// 用户手动点「刷新」当然也行，但没人会天天记得点。默认开启自动更新，
    /// 让订阅内容始终跟上作者的最新版本。
    ///
    /// `serde(default = "default_true")`：老配置读进来默认开启。
    #[serde(default = "crate::model::default_true")]
    pub auto_update: bool,
    /// 自动更新的最小间隔（毫秒）。默认 6 小时。
    ///
    /// 太频繁会给源站添麻烦（部分源会限流甚至封 IP），
    /// 太少又跟不上作者更新。6 小时是两者之间的平衡点。
    #[serde(default = "default_update_interval")]
    pub update_interval_ms: i64,
    /// 最近一次**自动**检查的时间（毫秒）。与 `fetched_at_ms` 分开：
    /// 后者是「成功刷新」的时间，前者包含「检查了但内容没变」。
    #[serde(default)]
    pub last_check_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// 默认自动更新间隔：6 小时。
pub fn default_update_interval() -> i64 {
    6 * 60 * 60 * 1000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshReport {
    pub sub_id: String,
    pub format: String,
    pub vod: u32,
    pub live: u32,
    pub revision: u32,
    pub rolled_back: bool,
    pub warnings: Vec<String>,
}

/// 播放器状态。进度条与 UI 控制条由它驱动。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayerState {
    pub open: bool,
    pub paused: bool,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub volume: i32,
    pub muted: bool,
    pub is_live: bool,
    pub title: String,
    pub url: String,
    /// 源视频真实像素尺寸（0×0 = 还没解码出首帧，或当前是音频/直播流）
    #[serde(default)]
    pub video_width: i64,
    #[serde(default)]
    pub video_height: i64,
    /// 这一条流**已经播到末尾**（mpv 的 `end-file` + `reason=eof`）。
    ///
    /// ## 为什么需要独立字段
    ///
    /// 前端做自动连播必须知道「真的播完了」。用「位置接近时长」推算
    /// 在内置内核上已经证明不可靠（直播/流式 m3u8 的 duration 可能是
    /// NaN）；mpv 侧同理 —— 某些容器报的 duration 偏大，位置永远追不上。
    ///
    /// mpv 的 `end-file` 事件带 `reason`，只有 `eof` 才是「正常播完」，
    /// `stop`/`quit`/`error` 都不是。所以这里专记这一个信号。
    ///
    /// 每次 `open()` 都要清零，否则上一集的「已播完」会立刻把下一集也跳过。
    #[serde(default)]
    pub eof: bool,
    /// 新文件是否已经真正 loaded（mpv `file-loaded` 事件）。
    /// `open()` 置 false，`FileLoaded` 置 true；`EndFile` 只有在它为 true 时
    /// 才会把 `eof` 置 true —— 否则换集时旧文件收尾的 end-file(eof) 会把
    /// 新一集误标成「已播完」，前端连环自动跳集（实测 1 秒跳 10 集）。
    #[serde(default)]
    pub file_loaded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub webview: String,
    pub gpu_vendor: String,
    pub hw_decode: Vec<String>,
}

/// 播放器打开请求。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayRequest {
    pub url: String,
    #[serde(default)]
    pub headers: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub is_live: bool,
    #[serde(default)]
    pub title: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerCommand {
    pub action: String,
    #[serde(default)]
    pub value: Option<f64>,
    /// 文本载荷（mpv 弹幕 OSD 等需要字符串参数的命令用）
    #[serde(default)]
    pub text: Option<String>,
}

/// 屏幕矩形（物理像素），用于把 mpv 子窗口对齐到 WebView 的占位区。
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        }
    }
}

// ───────────────────────── 直播源探测（订阅自带 lives） ─────────────────────────

/// 一条直播源的探测结果。
///
/// ## 为什么需要「探测」而不只是「刷新时顺带拉」
///
/// 影视订阅的 `lives` 里混着大量死链（上游删了、域名挂了、返回 404）。
/// 实测「快播」27 个 lives 全部 404，「藤原」11 个里 5 个打不开。
/// 刷新订阅时只是并发拉一遍、失败的记条警告就过去了，
/// 用户根本不知道哪条能用、哪条该删。
///
/// 探测把这层信息摊开：每条源的**可达性、格式、频道数、分组数、耗时**，
/// 让用户能直接看到「这 27 条里只有 3 条活着」。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveProbeItem {
    /// 源名（配置里的 `lives[].name`）
    pub name: String,
    pub url: String,
    /// ok / fail
    pub status: String,
    /// 频道数（失败时为 0）
    #[serde(default)]
    pub channels: u32,
    /// 分组数
    #[serde(default)]
    pub groups: u32,
    /// 嗅探到的格式：m3u / txt
    #[serde(default)]
    pub format: String,
    /// 拉取 + 解析耗时（毫秒）
    #[serde(default)]
    pub elapsed_ms: u64,
    /// 失败原因（成功时为空）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 一次探测的汇总。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveProbeReport {
    pub sub_id: String,
    /// 一共探测了多少条
    pub total: u32,
    /// 其中能用多少条
    pub alive: u32,
    /// 明细
    pub items: Vec<LiveProbeItem>,
    /// 总耗时
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogLine {
    pub level: String,
    pub scope: String,
    pub message: String,
}

// ───────────────────────── 直播源（外部 m3u / txt 订阅） ─────────────────────────

/// 一份用户添加的直播源。
///
/// ## 为什么需要它
///
/// 订阅配置里自带的 `lives` 经常是空的（多数影视订阅根本不带直播），
/// 而只带直播的 `.m3u` / `.txt` 源（IPTV 源）又没法当影视订阅加进来 ——
/// 之前解析出来 0 个站点就被 A/B 回滚拒掉了，用户完全没有入口看这些台。
///
/// 这里把直播源做成**独立的一等对象**：单独添加、单独刷新、单独删除，
/// 解析出的分组并入 `live_groups`，因此顶部的「直播源」筛选器里能看到它们。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LiveSource {
    pub id: String,
    /// http(s) 链接或本地文件路径
    pub spec: String,
    /// 用户自定义名称，空表示用域名兜底
    #[serde(default)]
    pub name: String,
    /// 频道总数
    #[serde(default)]
    pub channel_count: u32,
    /// 分组数
    #[serde(default)]
    pub group_count: u32,
    /// 识别到的直播配置格式：`m3u` / `txt`（旧配置没有该字段时为空）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// 上次成功刷新时间（epoch ms）
    #[serde(default)]
    pub fetched_at_ms: i64,
    /// 是否启用。停用后不参与合并，但快照保留
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

fn yes() -> bool {
    true
}

/// 一次直播源刷新的结果。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LiveSourceReport {
    pub source_id: String,
    pub channels: u32,
    pub groups: u32,
    /// 解析警告（例如部分行格式不对）
    #[serde(default)]
    pub warnings: Vec<String>,
}

// ───────────────────────── 直播播放页（中间大播放区） ─────────────────────────

/// 直播页的「当前播放」状态，由前端持有、后端只做路由。
///
/// 不在后端存状态：直播页切换频道极频繁（一次点击就要换台），
/// 把状态留在前端可以做到「点一下立刻换」，不用等一个 IPC 往返。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LiveNow {
    pub channel_id: String,
    pub channel_name: String,
    /// 当前可播地址（组播已转成本地中继）
    pub url: String,
    /// 第几条线路（0 起）。换线时前端 +1
    #[serde(default)]
    pub line: u32,
    /// 该频道共有几条线路
    #[serde(default)]
    pub lines: u32,
}

/// 直播台标 / 频道列表里的「正在播」信息（EPG 未加载时为空）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LiveNowNext {
    pub current: Option<EpgProgram>,
    pub next: Option<EpgProgram>,
}
