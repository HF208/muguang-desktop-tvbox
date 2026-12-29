//! 直播源解析：m3u/m3u8 与 txt 两种格式，以及同名频道合并 + 多线路归并。
//!
//! 现实世界的坑（都已在代码里处理）：
//! - `#EXTINF` 属性引号可选，`group-title="央视,卫视"` 里可能带逗号。
//! - 行尾可能有 `\r`，UTF-8 也可能带 BOM。
//! - txt 格式至少两种：`频道名,url` 与 `频道名|url1|url2`（多线路）。
//! - 同一频道在多分组里重复出现 → 合并 urls 形成 fallback 链，而不是产生重复卡片。

use crate::model::{Health, LiveChannel, LiveGroup};

#[derive(Debug, Default, Clone)]
pub struct ParsedPlaylist {
    pub groups: Vec<LiveGroup>,
    pub warnings: Vec<String>,
}

impl ParsedPlaylist {
    pub fn channel_count(&self) -> usize {
        self.groups.iter().map(|g| g.channels.len()).sum()
    }
}

/// 解析 m3u / m3u8 直播源列表。
pub fn parse_m3u(text: &str, origin: &str) -> ParsedPlaylist {
    let mut out = ParsedPlaylist::default();
    let text = text.trim_start_matches('\u{feff}');

    let mut builder: Vec<RawChannel> = Vec::new();
    let mut pending: Option<RawMeta> = None;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            pending = Some(parse_extinf(rest));
            continue;
        }
        if line.starts_with('#') {
            // #EXTM3U / #EXTVLCOPT / #KODIPROP 等，骨架阶段忽略（#EXTVLCOPT 的 http-user-agent 后续接入）
            continue;
        }
        // 这一行是 URL
        let (name, group, logo, epg_id, attrs) = match pending.take() {
            Some(m) => (m.name, m.group, m.logo, m.epg_id, m.attrs),
            None => (String::new(), String::new(), None, None, Vec::new()),
        };
        if line.starts_with("http") || line.contains("://") {
            builder.push(RawChannel {
                name: if name.is_empty() { url_basename(line) } else { name },
                group: if group.is_empty() { "未分组".into() } else { group },
                logo,
                epg_id,
                url: line.to_string(),
                attrs,
            });
        }
    }

    if builder.is_empty() {
        out.warnings.push("该 m3u 中未找到任何频道".into());
        return out;
    }

    out.groups = merge_channels(builder, origin);
    for g in &mut out.groups {
        g.format = "m3u".into();
    }
    out
}

/// 解析 txt 直播源。
///
/// 支持三种写法（国内 IPTV txt 源基本就这几种）：
/// - `CCTV1,http://a.m3u8`  —— 单线路
/// - `CCTV1|http://a.m3u8|http://b.m3u8`  —— eygns/DIYP 风格多线路
/// - `央视,#genre#`  —— **分组标记行**，其后所有频道都属于该分组
///
/// ## `#genre#` 为什么必须支持
///
/// 这是国内 txt 直播源**最标准的分组语法**（电视家/TVBox/DIYP 通用）。
/// 实测「藤原」的 `经典影片②` 用 `香港奇案实录,#genre#` / `侠女传奇,#genre#`
/// 标了几十个分组；原来整行被当成「名字=组名、url=#genre#」的坏行丢掉，
/// 于是作者精心分好的组全没了 —— 用户看到的自然只剩一个「未分组」。
pub fn parse_txt(text: &str, origin: &str) -> ParsedPlaylist {
    let mut out = ParsedPlaylist::default();
    let text = text.trim_start_matches('\u{feff}');
    let mut raw: Vec<RawChannel> = Vec::new();
    /// 当前所处的分组（由 `#genre#` 标记行决定）
    let mut cur_group = String::new();

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }

        // ── 分组标记行：`组名,#genre#` / `组名,#genre#,#genre#` ──
        //
        // 兼容大小写与全角逗号；组名允许为空（表示之后回到未分组）。
        if let Some(g) = parse_genre_marker(line) {
            cur_group = g;
            continue;
        }

        if line.starts_with('#') {
            continue;
        }

        // 先按 | 判断多线路
        if line.contains('|') {
            let mut parts = line.split('|').map(str::trim).filter(|s| !s.is_empty());
            let Some(name) = parts.next() else { continue };
            for url in parts {
                if url.contains("://") {
                    raw.push(RawChannel {
                        name: name.to_string(),
                        group: group_or_unset(&cur_group),
                        logo: None,
                        epg_id: None,
                        url: url.to_string(),
                        attrs: Vec::new(),
                    });
                }
            }
            continue;
        }
        // 再按半角/全角逗号拆分
        let split_at = line
            .find(',')
            .or_else(|| line.find('，'))
            .or_else(|| line.find('#'));
        let Some(idx) = split_at else { continue };
        let name = line[..idx].trim();
        // 注意：不能用 idx + name.len() 定位 —— name 被 trim 过，字节长度已变。
        // name 与分隔符都在 idx 之前/之，URL 一定从 idx 往后一个分隔符字符开始。
        let sep_len = line[idx..].chars().next().map(char::len_utf8).unwrap_or(1);
        let url = line[idx + sep_len..].trim();
        if name.is_empty() || !url.contains("://") {
            continue;
        }
        raw.push(RawChannel {
            name: name.to_string(),
            group: group_or_unset(&cur_group),
            logo: None,
            epg_id: None,
            url: url.to_string(),
            attrs: Vec::new(),
        });
    }

    if raw.is_empty() {
        out.warnings.push("该 txt 中未找到任何频道（需形如 `频道名,http://...`）".into());
        return out;
    }
    out.groups = merge_channels(raw, origin);
    for g in &mut out.groups {
        g.format = "txt".into();
    }
    out
}

fn group_or_unset(g: &str) -> String {
    if g.trim().is_empty() {
        "未分组".to_string()
    } else {
        g.trim().to_string()
    }
}

/// 识别 `组名,#genre#` 这种分组标记行。
///
/// 返回 `Some(组名)` 表示这是一行分组声明。组名可以为空串（`,#genre#`），
/// 表示之后的频道回到「未分组」。
fn parse_genre_marker(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    if !lower.contains("#genre#") {
        return None;
    }
    // 取第一个逗号之前的部分作为组名；`,#genre#` 时组名为空
    let idx = line.find([',', '，'])?;
    let name = line[..idx].trim();
    // 组名后面除了 #genre# 标记不该再有 url 之类的东西
    let rest = line[idx..].to_ascii_lowercase();
    if !rest.contains("#genre#") {
        return None;
    }
    Some(name.to_string())
}

struct RawMeta {
    name: String,
    group: String,
    logo: Option<String>,
    epg_id: Option<String>,
    attrs: Vec<(String, String)>,
}

/// 解析 `#EXTINF:` 之后的部分：`-1 tvg-id="x" tvg-logo="y" group-title="z",频道名`
///
/// **关键坑**：属性值里可以含逗号（`group-title="央视,高清"`），
/// 因此不能用 `split_once(',')` —— 必须找「引号外」的第一个逗号作为属性与频道名的分界。
fn parse_extinf(rest: &str) -> RawMeta {
    let sep = find_unquoted_comma(rest);
    let (attr_part, name) = match sep {
        Some(i) => (&rest[..i], rest[i + 1..].trim().to_string()),
        None => (rest, String::new()),
    };
    let attrs = parse_attrs(attr_part);
    let get = |k: &str| {
        attrs
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.clone())
    };
    RawMeta {
        name,
        group: get("group-title").unwrap_or_default(),
        logo: get("tvg-logo").filter(|s| !s.is_empty()),
        epg_id: get("tvg-id").filter(|s| !s.is_empty()),
        attrs,
    }
}

/// 找到「不被双引号/单引号包裹」的第一个逗号，返回其字节下标。
fn find_unquoted_comma(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, ch) in s.char_indices() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                ',' => return Some(i),
                _ => {}
            },
        }
    }
    None
}

/// 解析 key="value" / key=value 形式的属性。引号内允许逗号与空格。
fn parse_attrs(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    while i < bytes.len() {
        // 跳过分隔符
        while i < bytes.len() && (bytes[i].is_whitespace() || bytes[i] == ',') {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != '=' && !bytes[i].is_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != '=' {
            // 跳过这一段的剩余部分
            while i < bytes.len() && !bytes[i].is_whitespace() {
                i += 1;
            }
            continue;
        }
        let key: String = bytes[key_start..i].iter().collect();
        i += 1; // 跳过 '='
        let value = if i < bytes.len() && bytes[i] == '"' {
            i += 1;
            let vstart = i;
            while i < bytes.len() && bytes[i] != '"' {
                i += 1;
            }
            let v: String = bytes[vstart..i.min(bytes.len())].iter().collect();
            i += 1; // 跳过收尾引号
            v
        } else {
            let vstart = i;
            while i < bytes.len() && !bytes[i].is_whitespace() && bytes[i] != ',' {
                i += 1;
            }
            bytes[vstart..i].iter().collect()
        };
        if !key.is_empty() {
            out.push((key, value));
        }
    }
    out
}

struct RawChannel {
    name: String,
    group: String,
    logo: Option<String>,
    epg_id: Option<String>,
    url: String,
    attrs: Vec<(String, String)>,
}

/// 归并频道并构造分组。
///
/// 归并策略（两级）：
/// 1. **同一分组内同名** → 合并 URL 成 fallback 链（同一路源的多个镜像）。
/// 2. **不同分组内同名** → 只保留首次出现的分组，把 URL 追加进该频道。
///
/// 第 2 条是刻意的：IPTV 源里同一个频道常被重复列进「央视」「高清」「备用」等多个分组，
/// 若按分组各自保留，用户会看到同一频道出现 3 次，且各自只有 1 条线路——
/// 合并成 1 张卡 + 3 条 fallback 线路，才是正确的观看体验。
fn merge_channels(raw: Vec<RawChannel>, origin: &str) -> Vec<LiveGroup> {
    use std::collections::BTreeMap;

    // ## 分组名从哪来（三级优先）
    //
    // 1. **源文件自己给了 group-title** → 用它（最准，是作者的意图）。
    // 2. **源名是个正经名字** → 用它。订阅配置里的 `lives[].name` 就是这种，
    //    例如「藤原」的 11 份源分别叫 `经典影片①`、`电视台直播③` ——
    //    这是作者已经分好的类，比任何算法都准。
    // 3. **源名是 URL / 路径**（用户自己加的直播源）→ 按台名自动归类。
    let named_origin = source_display_name(origin);

    // ## 源名当分组名只适合「小源」
    //
    // 实测「电视台直播②」这一份源就有 6828 个频道。把 6828 个台塞进
    // 一个叫「电视台直播②」的分组里，和原来的「未分组 15158」一样没法用 ——
    // 用户还是得在几千条里翻。
    //
    // 所以：源名只在**该源频道数不多**时当分组名（几十上百个台，
    // 一份源一个分类正合适）；频道多的源改走按台名自动归类，
    // 拆成央视/卫视/电影/… 十几个可点的分类。
    const NAMED_ORIGIN_MAX: usize = 400;
    let origin_group = if named_origin.is_some() && raw.len() <= NAMED_ORIGIN_MAX {
        named_origin.clone()
    } else {
        None
    };

    // 分组顺序按首次出现记录，保证 UI 上分组顺序与源文件一致
    let mut group_order: Vec<String> = Vec::new();
    // 分组名 -> (频道名 -> (logo, epg, urls))
    let mut by_group: BTreeMap<String, BTreeMap<String, (Option<String>, Option<String>, Vec<String>)>> =
        BTreeMap::new();
    // 频道名 -> 归属分组名（跨分组去重）
    let mut home: BTreeMap<String, String> = BTreeMap::new();

    for c in raw {
        let raw_group = if c.group.trim().is_empty() || c.group.trim() == "未分组" {
            // 第 2 / 3 级：小源用源名，否则按台名归类
            match &origin_group {
                Some(n) => n.clone(),
                None => auto_group(&c.name).to_string(),
            }
        } else {
            c.group.clone()
        };
        let dest_group = match home.get(&c.name) {
            Some(g) => g.clone(),
            None => {
                home.insert(c.name.clone(), raw_group.clone());
                if !group_order.contains(&raw_group) {
                    group_order.push(raw_group.clone());
                }
                raw_group
            }
        };

        let g = by_group.entry(dest_group).or_default();
        let e = g.entry(c.name.clone()).or_insert((None, None, Vec::new()));
        if e.0.is_none() {
            e.0 = c.logo;
        }
        if e.1.is_none() {
            e.1 = c.epg_id;
        }
        if !e.2.contains(&c.url) {
            e.2.push(c.url);
        }
        let _ = &c.attrs;
    }

    // ## 分组 id 必须带来源前缀
    //
    // 一个订阅的 `lives` 常指向好几份 txt 源，它们的默认分组都叫「未分组」，
    // 算出来的 slug 完全一样。而 `reload_merged` 是按 id 合并分组的，
    // 于是 7 份源的 15158 个频道被压成**一个**分组 —— 这正是
    // 「未分组 15158」这个诡异数字的来源。
    //
    // 带上 origin 后每份源各自成组，同名也不会互相吞掉。
    let origin_slug = slug(if origin.trim().is_empty() { "live" } else { origin });

    group_order
        .into_iter()
        .filter_map(|group_name| {
            let channels = by_group.remove(&group_name)?;
            let name_slug = slug(&group_name);
            // 分组名恰好等于源名时（一份源一个分组）不加前缀，避免 `aaa-aaa` 这种丑 id
            let gid = if name_slug == origin_slug {
                name_slug
            } else {
                format!("{origin_slug}-{name_slug}")
            };
            let list = channels
                .into_iter()
                .map(|(name, (logo, epg, urls))| LiveChannel {
                    // id 用频道名而非分组名：跨分组合并后分组可能变，但频道身份不变，
                    // 这样健康度缓存、EPG 绑定、播放历史都不会因分组调整而失配。
                    id: format!("ch:{}", slug(&name)),
                    name,
                    logo,
                    group_id: gid.clone(),
                    urls,
                    health: Health::Unknown,
                    epg_id: epg,
                    latency_ms: None,
                })
                .collect();
            Some(LiveGroup {
                id: gid,
                name: group_name,
                // 记住这份分组的来源名，直播页左栏据此做「源 → 分组」两级展示。
                // 源名不是正经名字（用户自己加的链接）时留空，前端归到「订阅自带」。
                source: named_origin.clone().unwrap_or_default(),
                // 具体是 m3u 还是 txt 由 parse_m3u / parse_txt 在返回前统一写入。
                format: String::new(),
                // 解析阶段还不知道归属是哪个订阅/独立源，
                // 由 `reload_merged` 落快照时回填。
                origin: String::new(),
                channels: list,
            })
        })
        .collect()
}

/// 判断 `origin` 是不是一个可以直接当分组名用的「正经名字」。
///
/// 订阅配置里的 `lives[].name` 是作者起的名字（`经典影片①`、`电视台直播③`），
/// 拿它当分组名最贴合作者意图；而用户自己加的直播源传进来的是 URL 或文件路径，
/// 那种不能当分组名（会显示成一条长链接），要退回按台名自动归类。
fn source_display_name(origin: &str) -> Option<String> {
    let s = origin.trim();
    if s.is_empty() {
        return None;
    }
    // URL / 本地路径 → 不是名字
    if s.contains("://")
        || s.contains('\\')
        || s.contains('/')
        || s.starts_with("file:")
        || s.to_ascii_lowercase().ends_with(".txt")
        || s.to_ascii_lowercase().ends_with(".m3u")
        || s.to_ascii_lowercase().ends_with(".m3u8")
    {
        return None;
    }
    // 纯 ASCII 且像域名/文件名（含点且无空格）→ 也不是名字
    if s.is_ascii() && s.contains('.') && !s.contains(' ') {
        return None;
    }
    Some(s.to_string())
}

/// 把中英文名转成稳定的 ASCII 标识。
/// 中文无法转写时用 FNV 哈希兜底，保证同一名称在同一机器上 id 稳定。
fn slug(s: &str) -> String {
    let mut ascii = String::new();
    let mut has_non_ascii = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            ascii.push(ch.to_ascii_lowercase());
        } else if ch.is_ascii_whitespace() || ch == '-' || ch == '_' {
            if !ascii.ends_with('-') {
                ascii.push('-');
            }
        } else {
            has_non_ascii = true;
        }
    }
    let ascii = ascii.trim_matches('-').to_string();
    if has_non_ascii {
        let h = fnv1a64(s);
        if ascii.is_empty() {
            format!("c{h:016x}")
        } else {
            format!("{ascii}-{h:08x}")
        }
    } else if ascii.is_empty() {
        "unknown".into()
    } else {
        ascii
    }
}

fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// 频道名前缀 → 归类。用于「源没给 group-title」时自动分组。
///
/// ## 为什么必须有这一层
///
/// 实测「藤原」订阅的 `lives` 指向 7 个纯 txt 直播源，**全都没有 group-title**，
/// 于是 15158 个频道全部落进同一个「未分组」。左栏只有一个 `未分组 15158`，
/// 用户根本没法在里面找到某个台 —— 这就是「直播源分组」要解决的核心问题。
///
/// ## 只按名字分，不发任何请求
///
/// 名字里就带着台标 / 类型（`CCTV-5 体育`、`湖南卫视`、`白云桥(大陆恐怖片)`），
/// 足够把源切成十来个可点的分类。
///
/// 剩下归类不了的（这类源里常见的是各种编号点播条目）统一进「其他」，
/// 靠左栏的过滤框定位 —— 上万个条目靠翻分类是翻不完的。
///
/// ## 顺序很重要
///
/// 先判「央视」：否则 `CCTV-5 体育` 会被体育规则抢走。
/// 电影标记 `(大陆恐怖片)` 排在台名之前：这类条目名字里也常带「电影」二字。
fn auto_group(name: &str) -> &'static str {
    let n = name.to_ascii_uppercase();
    let has = |k: &str| n.contains(&k.to_ascii_uppercase());

    // ① 带 `(国家类型片)` 后缀的条目：这类源里占近四成，直接归「电影」
    if looks_like_film(name) {
        return "电影";
    }

    // ② 央视
    if has("CCTV") || name.contains("中央") || has("CGTN") || name.contains("央视") {
        return "央视";
    }
    // ③ 卫视
    if name.contains("卫视") {
        return "卫视";
    }
    // ④ 港澳台 / 海外：按台名品牌识别
    const OVERSEAS: [&str; 54] = [
        "香港", "澳门", "台湾", "翡翠", "明珠", "凤凰", "TVB", "澳视", "港台", "民视",
        "爱尔达", "华视", "台视", "中视", "东森", "三立", "TVBS", "Astro", "HOY", "HUB",
        "EYE", "JET", "KIX", "ELTA", "CCM", "CNA", "AXN", "Animax", "Disney", "BBC",
        "HISTORY", "国家地理", "動物星球", "LoveNature", "NHK", "KBS", "MBC", "SBS", "tvn",
        "埋堆", "RTHK", "RHK", "MYTV", "Mytv", "VIU", "Viu", "SPOTV", "ROCK", "Nick",
        "POPC", "Now华", "Now爆", "Now Sports", "DaAi",
    ];
    if OVERSEAS.iter().any(|k| has(k) || name.contains(k)) {
        return "海外港澳台";
    }
    // ⑤ 影视 / 剧集
    if [
        "电影", "影视", "剧场", "影院", "影迷", "佳片", "HBO", "星影", "邵氏", "港剧",
        "韩剧", "美剧", "日剧", "泰剧", "追剧", "戏剧", "戏曲",
    ]
    .iter()
    .any(|k| has(k) || name.contains(k))
    {
        return "影视剧集";
    }
    // ⑥ 体育
    if [
        "体育", "足球", "篮球", "赛事", "竞技", "NBA", "英超", "网球", "台球", "高尔夫",
        "赛马", "围棋", "搏击", "拳击",
    ]
    .iter()
    .any(|k| has(k) || name.contains(k))
    {
        return "体育";
    }
    // ⑦ 少儿
    if ["少儿", "卡通", "动画", "动漫", "亲子", "幼教", "Kids", "Baby"]
        .iter()
        .any(|k| has(k) || name.contains(k))
    {
        return "少儿";
    }
    // ⑧ 音乐（含「MC 喊麦」这类点歌频道，数量很大）
    if [
        "音乐", "歌曲", "合集", "演唱会", "KTV", "MV", "喊麦", "DJ", "MC",
    ]
    .iter()
    .any(|k| has(k) || name.contains(k))
    {
        return "音乐";
    }
    // ⑨ 新闻 / 财经
    if ["新闻", "财经", "资讯", "经济", "CBN"].iter().any(|k| has(k) || name.contains(k)) {
        return "新闻财经";
    }
    // ⑩ 纪录 / 科教
    if ["纪录", "纪实", "科教", "探索", "地理", "发现"].iter().any(|k| name.contains(k)) {
        return "纪录科教";
    }
    // ⑪ 地方台：省市名 + 台/频道
    const PLACES: [&str; 40] = [
        "北京", "上海", "天津", "重庆", "湖南", "浙江", "江苏", "广东", "深圳", "广州",
        "山东", "河南", "河北", "湖北", "四川", "成都", "辽宁", "沈阳", "吉林", "黑龙江",
        "安徽", "福建", "厦门", "江西", "山西", "陕西", "西安", "甘肃", "宁夏", "青海",
        "新疆", "西藏", "云南", "贵州", "广西", "海南", "内蒙古", "延边", "苏州", "青岛",
    ];
    if PLACES.iter().any(|p| name.contains(p)) {
        return "地方台";
    }
    if name.contains("频道") || name.ends_with('台') {
        return "地方台";
    }
    if ["综合", "娱乐", "文艺", "生活", "公共"].iter().any(|k| name.contains(k)) {
        return "地方台";
    }
    "其他"
}

/// 判断是不是「片名 + (国家类型片)」这种点播条目。
///
/// 形如 `白云桥(大陆恐怖片)`、`在地球染血2(美国科幻片)`。
/// 括号里是「国家 + 类型 + 片」三段，是这类源非常稳定的特征。
///
/// **注意**：全角 `（）` 是 3 字节、半角 `()` 是 1 字节，所以不能写
/// `name[open + 1..close]` —— 那会在全角括号上切到非字符边界直接 panic。
/// 这里用 `chars()` 定位括号字符的下标，再统一按字符处理。
fn looks_like_film(name: &str) -> bool {
    let chars: Vec<char> = name.chars().collect();
    let Some(open) = chars.iter().rposition(|c| *c == '(' || *c == '（') else {
        return false;
    };
    let Some(close_rel) = chars[open..].iter().position(|c| *c == ')' || *c == '）') else {
        return false;
    };
    let close = open + close_rel;
    // 括号内至少要有「国家+类型片」这么长，`()` / `(1)` 这种不算
    if close <= open + 2 {
        return false;
    }
    let inner: String = chars[open + 1..close].iter().collect();
    inner.ends_with('片') && inner.chars().count() <= 20
}

fn url_basename(url: &str) -> String {
    url.rsplit('/')
        .next()
        .unwrap_or(url)
        .split('?')
        .next()
        .unwrap_or(url)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析带属性的_m3u() {
        let text = "#EXTM3U\n\
                    #EXTINF:-1 tvg-id=\"cctv1\" tvg-logo=\"http://x/1.png\" group-title=\"央视,高清\",CCTV-1 综合\n\
                    http://a/1.m3u8\n\
                    #EXTINF:-1 group-title=\"央视\",CCTV-1 综合\n\
                    http://b/1.m3u8\n";
        let p = parse_m3u(text, "test");
        assert_eq!(p.channel_count(), 1, "同名频道应被合并");
        assert!(p.groups.iter().all(|g| g.format == "m3u"), "m3u 解析结果应带 m3u 格式标记");
        let ch = &p.groups[0].channels[0];
        assert_eq!(ch.name, "CCTV-1 综合");
        assert_eq!(ch.urls.len(), 2, "应合并为 fallback 链");
        assert_eq!(ch.epg_id.as_deref(), Some("cctv1"));
        assert_eq!(ch.logo.as_deref(), Some("http://x/1.png"));
    }

    #[test]
    fn 解析_txt_多线路() {
        let text = "CCTV1|http://a|http://b\n湖南卫视,http://c\n";
        let p = parse_txt(text, "test");
        assert_eq!(p.channel_count(), 2);
        assert!(p.groups.iter().all(|g| g.format == "txt"), "txt 解析结果应带 txt 格式标记");
        let cctv = &p.groups[0].channels[0];
        assert_eq!(cctv.urls.len(), 2);
    }

    #[test]
    fn 属性解析容错() {
        let a = parse_attrs("tvg-name=\"A,B\" group-title=\"央视\"");
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].1, "A,B");
    }

    /// 回归测试：m3u 与 txt 必须能被区分。
    ///
    /// 曾经的真实 bug：订阅解析一律调 parse_txt，导致 `.m3u` 直播源解析出 0 个频道。
    /// 这里锁住"嗅探后能正确分派"的行为。
    #[test]
    fn m3u与txt可区分() {
        let m3u = "#EXTM3U\n#EXTINF:-1 group-title=\"央视\",CCTV-1\nhttp://a/1.m3u8\n";
        // 判据与 commands.rs 中的分派一致
        assert!(m3u.contains("#EXTM3U") || m3u.contains("#EXTINF"));

        // m3u 用 parse_m3u 才解析得出来
        let p = parse_m3u(m3u, "t");
        assert_eq!(p.channel_count(), 1, "m3u 应解析出 1 个频道");

        // 而 parse_txt 对 m3u 会得到 0 个 —— 这正是当初 bug 的表现
        let wrong = parse_txt(m3u, "t");
        assert_eq!(wrong.channel_count(), 0, "parse_txt 不应能解析 m3u（反证分派必要）");

        // 纯 txt 则相反
        let txt = "CCTV1,http://a/1.m3u8\n";
        assert!(!(txt.contains("#EXTM3U") || txt.contains("#EXTINF")));
        assert_eq!(parse_txt(txt, "t").channel_count(), 1);
    }

    /// 用户自己加的直播源（origin 是 URL）没有分组信息时，必须按台名自动归类。
    ///
    /// 这是「未分组 15158」的修复之一：这种情况源名不是名字而是链接，
    /// 不能拿来当分组名，只能按台名分类。
    #[test]
    fn 无分组时按台名自动归类() {
        let txt = "\
CCTV-1 综合,http://a/1.m3u8
CCTV-5 体育,http://a/5.m3u8
湖南卫视,http://a/hn.m3u8
湖南经视,http://a/hnjs.m3u8
凤凰中文,http://a/fh.m3u8
CHC动作电影,http://a/chc.m3u8
金鹰卡通,http://a/jy.m3u8
音乐现场,http://a/yy.m3u8
白云桥(大陆恐怖片),http://a/byq.m3u8
";
        // origin 是链接 → 走自动归类
        let p = parse_txt(txt, "https://example.com/live.txt");
        let names: Vec<&str> = p.groups.iter().map(|g| g.name.as_str()).collect();
        assert!(names.contains(&"央视"), "CCTV 应归到央视，实际：{names:?}");
        assert!(names.contains(&"卫视"), "湖南卫视 应归到卫视，实际：{names:?}");
        assert!(names.contains(&"地方台"), "湖南经视 应归到地方台，实际：{names:?}");
        assert!(names.contains(&"海外港澳台"), "凤凰 应归到海外港澳台，实际：{names:?}");
        assert!(names.contains(&"影视剧集"), "CHC 电影 应归到影视剧集，实际：{names:?}");
        assert!(names.contains(&"少儿"), "卡通 应归到少儿，实际：{names:?}");
        assert!(names.contains(&"音乐"), "音乐 应归到音乐，实际：{names:?}");
        assert!(names.contains(&"电影"), "点播条目应归到电影，实际：{names:?}");
        // 关键：不能再出现「未分组」
        assert!(!names.contains(&"未分组"), "不应残留未分组：{names:?}");
        // 频道总数不变（只分组，不丢台）
        assert_eq!(p.channel_count(), 9);
    }

    /// `#genre#` 分组标记行必须被识别成「分组声明」，而不是一条坏频道行。
    ///
    /// 这是国内 txt 直播源最标准的分组语法。原来整行被丢掉，
    /// 作者分好的组全消失 —— 用户看到的就是「未分组」。
    #[test]
    fn 识别_genre_分组标记() {
        let txt = "\
央视,#genre#
CCTV-1,http://a/1.m3u8
CCTV-2,http://a/2.m3u8
卫视,#genre#
湖南卫视,http://a/3.m3u8
,
游离频道,http://a/4.m3u8
";
        let p = parse_txt(txt, "电视台直播①");
        let names: Vec<&str> = p.groups.iter().map(|g| g.name.as_str()).collect();
        assert!(names.contains(&"央视"), "应有央视分组，实际：{names:?}");
        assert!(names.contains(&"卫视"), "应有卫视分组，实际：{names:?}");
        assert_eq!(p.channel_count(), 4, "分组标记行不应被当成频道");
        // 央视组里必须是那两个台
        let cctv = p.groups.iter().find(|g| g.name == "央视").unwrap();
        assert_eq!(cctv.channels.len(), 2);
        assert_eq!(cctv.channels[0].name, "CCTV-1");
    }

    /// 分组标记要容忍大小写与全角逗号。
    #[test]
    fn genre_标记容错() {
        assert_eq!(parse_genre_marker("央视,#genre#").as_deref(), Some("央视"));
        assert_eq!(parse_genre_marker("央视，#GENRE#").as_deref(), Some("央视"));
        assert_eq!(parse_genre_marker(",#genre#").as_deref(), Some(""));
        assert_eq!(parse_genre_marker("CCTV-1,http://a"), None);
        assert_eq!(parse_genre_marker("#EXTM3U"), None);
    }

    ///
    /// 实测「藤原」的 11 份源分别叫 `经典影片①` / `电视台直播③`，
    /// 这些名字比任何自动分类都准，不能用算法盖掉。
    #[test]
    fn 源名优先当分组名() {
        let txt = "CCTV-1,http://a/1.m3u8\n某电影,http://a/2.m3u8\n";
        let p = parse_txt(txt, "经典影片①");
        assert_eq!(p.groups.len(), 1, "一份源没有内部分组时只应产生 1 个分组");
        assert_eq!(p.groups[0].name, "经典影片①", "分组名应为源名");
        assert_eq!(p.channel_count(), 2);

        // 但源自己给了 group-title 时，仍以源里的分组为准
        let m3u = "#EXTM3U\n#EXTINF:-1 group-title=\"央视\",CCTV-1\nhttp://a/1.m3u8\n";
        let p2 = parse_m3u(m3u, "电视台直播③");
        assert_eq!(p2.groups[0].name, "央视", "源内 group-title 优先级最高");
    }

    /// 频道数很多的源不能把源名当唯一分组 —— 那等于没分组。
    ///
    /// 实测「电视台直播②」有 6828 个频道。若整份源只出一个
    /// 「电视台直播②」分组，用户还是得在几千条里翻，和原来的
    /// 「未分组 15158」是同一个病。
    #[test]
    fn 大源按台名细分而不是只出一个源名分组() {
        // 造 500 个频道（超过阈值 400），全是 CCTV，源名是「电视台直播②」
        let mut txt = String::new();
        for i in 0..500 {
            txt.push_str(&format!("CCTV-{i} 综合,http://a/{i}.m3u8\n"));
        }
        let p = parse_txt(&txt, "电视台直播②");
        assert_eq!(p.channel_count(), 500);
        assert_eq!(p.groups.len(), 1, "全是 CCTV 时确实只会归到一个分组");
        assert_eq!(p.groups[0].name, "央视", "大源必须按台名归类，不能叫源名");

        // 换成混合内容：应该拆成多个分类
        let mut mixed = String::new();
        for i in 0..200 {
            mixed.push_str(&format!("CCTV-{i},http://a/c{i}.m3u8\n"));
            mixed.push_str(&format!("湖南卫视{i},http://a/h{i}.m3u8\n"));
            mixed.push_str(&format!("某电影{i}(美国恐怖片),http://a/m{i}.m3u8\n"));
        }
        let p2 = parse_txt(&mixed, "电视台直播②");
        assert_eq!(p2.channel_count(), 600);
        let names: Vec<&str> = p2.groups.iter().map(|g| g.name.as_str()).collect();
        assert!(names.contains(&"央视"), "实际：{names:?}");
        assert!(names.contains(&"卫视"), "实际：{names:?}");
        assert!(names.contains(&"电影"), "实际：{names:?}");
        assert!(p2.groups.len() >= 3, "大源应拆成多个分类，实际：{names:?}");
    }

    /// 小源的源名仍然要当分组名（作者已经分好类了）。
    #[test]
    fn 小源仍用源名当分组() {
        let mut txt = String::new();
        for i in 0..50 {
            txt.push_str(&format!("频道{i},http://a/{i}.m3u8\n"));
        }
        let p = parse_txt(&txt, "经典影片③");
        assert_eq!(p.groups.len(), 1);
        assert_eq!(p.groups[0].name, "经典影片③");
        assert_eq!(p.channel_count(), 50);
    }

    /// 源名是 URL / 路径时不能当分组名（会显示成一条长链接）。
    #[test]
    fn 链接形态的源名不当作名字() {
        assert!(source_display_name("https://a.com/live.txt").is_none());
        assert!(source_display_name(r"D:\iptv\live.m3u").is_none());
        assert!(source_display_name("example.com/live").is_none());
        assert!(source_display_name("").is_none());
        assert!(source_display_name("   ").is_none());
        assert_eq!(source_display_name("电视台直播③").as_deref(), Some("电视台直播③"));
        assert_eq!(source_display_name("经典影片①").as_deref(), Some("经典影片①"));
    }

    /// 用**真实**抓下来的直播源原文跑一遍，打印分组结果。
    ///
    /// 这不是断言测试（数据依赖网络，不能进 CI），而是人工核查用的：
    /// `cargo test --lib 真实直播源分组核查 -- --ignored --nocapture`
    /// 目录不存在时直接跳过。
    #[test]
    #[ignore]
    fn 真实直播源分组核查() {
        let dir = std::path::Path::new(r"D:\暮光\_t\live_raw");
        if !dir.exists() {
            eprintln!("跳过：{} 不存在", dir.display());
            return;
        }
        let names: std::collections::HashMap<usize, String> = {
            let txt = std::fs::read_to_string(dir.join("lives.json")).unwrap_or_default();
            let v: serde_json::Value = serde_json::from_str(&txt).unwrap_or_default();
            let mut m = std::collections::HashMap::new();
            if let Some(arr) = v.as_array() {
                for (i, item) in arr.iter().enumerate() {
                    m.insert(
                        i,
                        item.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    );
                }
            }
            m
        };

        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                matches!(p.extension().and_then(|s| s.to_str()), Some("txt") | Some("m3u"))
            })
            .collect();
        files.sort();

        let mut grand = 0usize;
        let mut group_total = 0usize;
        for f in &files {
            let stem = f.file_name().unwrap().to_string_lossy().to_string();
            let idx: usize = stem.split('.').next().unwrap_or("0").parse().unwrap_or(0);
            let origin = names.get(&idx).cloned().unwrap_or_default();
            let text = std::fs::read_to_string(f).unwrap_or_default();
            let text = text.trim_start_matches('\u{feff}');

            let p = if text.contains("#EXTM3U") || text.contains("#EXTINF") {
                parse_m3u(text, &origin)
            } else {
                parse_txt(text, &origin)
            };

            println!("\n=== {stem}  origin={origin:?} ===");
            for g in &p.groups {
                println!("   {:<26} {:>6} 个频道   id={}", g.name, g.channels.len(), g.id);
                grand += g.channels.len();
                group_total += 1;
            }
            if !p.warnings.is_empty() {
                println!("   warnings: {:?}", p.warnings);
            }
        }
        println!("\n合计 {grand} 个频道 / {group_total} 个分组");
    }

    /// 用抓好的原文重建「藤原」订阅快照里的 live_groups（人工运维用，默认忽略）。
    ///
    /// 为什么要有这个：分组逻辑改了之后，**旧快照里存的是旧的解析结果**，
    /// 不重新刷新订阅的话用户看到的还是「未分组 15158」。
    /// 这个用例用真实解析器重算一遍并写回，等价于用户在订阅页点一次「刷新」。
    ///
    /// `cargo test --lib 重建藤原快照 -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn 重建藤原快照() {
        let dir = std::path::Path::new(r"D:\暮光\_t\live_raw");
        let snap_path = std::path::Path::new(
            r"D:\暮光\dist-lite\data\config\snapshots\subb55aa6524a3626d4\a.json",
        );
        if !dir.exists() || !snap_path.exists() {
            eprintln!("跳过：输入文件不存在");
            return;
        }

        let lives: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("lives.json")).unwrap_or_default())
                .unwrap_or_default();
        let names: Vec<String> = lives
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|x| x.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default();

        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                matches!(p.extension().and_then(|s| s.to_str()), Some("txt") | Some("m3u"))
            })
            .collect();
        files.sort();

        let mut all_groups: Vec<crate::model::LiveGroup> = Vec::new();
        for f in &files {
            let stem = f.file_name().unwrap().to_string_lossy().to_string();
            let idx: usize = stem.split('.').next().unwrap_or("0").parse().unwrap_or(0);
            let origin = names.get(idx).cloned().unwrap_or_default();
            let text = std::fs::read_to_string(f).unwrap_or_default();
            let text = text.trim_start_matches('\u{feff}');
            let p = if text.contains("#EXTM3U") || text.contains("#EXTINF") {
                parse_m3u(text, &origin)
            } else {
                parse_txt(text, &origin)
            };
            println!("{stem} origin={origin:?} -> {} 组", p.groups.len());
            all_groups.extend(p.groups);
        }

        let raw = std::fs::read_to_string(snap_path).unwrap();
        let mut snap: serde_json::Value = serde_json::from_str(&raw).unwrap();

        // 备份（只备一次，避免反复覆盖掉最初的原始数据）
        let bak = snap_path.with_extension("json.bak-livegroup");
        if !bak.exists() {
            std::fs::write(&bak, &raw).unwrap();
            println!("已备份到 {}", bak.display());
        }

        let before = snap
            .get("live_groups")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        snap["live_groups"] = serde_json::to_value(&all_groups).unwrap();
        let rev = snap.get("revision").and_then(|v| v.as_u64()).unwrap_or(0);
        snap["revision"] = serde_json::json!(rev + 1);
        snap["fetched_at_ms"] =
            serde_json::json!(crate::runtime::sidecar::now_ms());

        std::fs::write(snap_path, serde_json::to_string_pretty(&snap).unwrap()).unwrap();
        let ch: usize = all_groups.iter().map(|g| g.channels.len()).sum();
        println!(
            "快照已更新：{} 组 -> {} 组，共 {} 个频道（revision {} -> {}）",
            before,
            all_groups.len(),
            ch,
            rev,
            rev + 1
        );
    }

    /// 「片名(国家类型片)」这种点播条目要能识别出来。
    ///
    /// 这类源里近四成是这种条目，识别不出来的话它们会和真正的电视台混在
    /// 同一个「其他」里，把台全淹掉。
    #[test]
    fn 识别点播条目() {
        assert!(looks_like_film("白云桥(大陆恐怖片)"));
        assert!(looks_like_film("在地球染血2(美国科幻片)"));
        assert!(looks_like_film("鬼水怪谈2005（美国恐怖片）"));
        // 真正的频道名不能被误判
        assert!(!looks_like_film("CCTV-6 电影"));
        assert!(!looks_like_film("潇湘电影"));
        assert!(!looks_like_film("")); 
        assert!(!looks_like_film("湖南卫视"));
    }

    /// 不同直播源的默认分组不能算出同一个 id，否则会被合并成一个巨型分组。
    #[test]
    fn 不同来源的分组_id_不冲突() {
        // 用 URL 形态的 origin 逼出自动归类路径
        let txt = "CCTV-1,http://a/1.m3u8\n";
        let p1 = parse_txt(txt, "https://a.com/x.txt");
        let p2 = parse_txt(txt, "https://b.com/y.txt");
        assert_eq!(p1.groups.len(), 1);
        assert_eq!(p2.groups.len(), 1);
        assert_ne!(
            p1.groups[0].id, p2.groups[0].id,
            "两个源的同名分组必须拿到不同 id，否则 reload_merged 会把它们并成一个"
        );
        // 但频道 id 必须一致：频道身份与来源无关，EPG/健康度缓存靠它对齐
        assert_eq!(p1.groups[0].channels[0].id, p2.groups[0].channels[0].id);
    }
}
