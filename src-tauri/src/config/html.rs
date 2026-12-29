//! HTML 订阅解析：用可下发规则（CSS 选择器）而不是硬编码站点。
//!
//! 为什么不用完整 HTML 解析器：TVBox 生态的订阅页大多是一张表格，
//! 用"按行切块 + 选择器提取"已经足够，且能容忍未闭合标签这类脏 HTML。
//!
//! 规则示例（JSON，可随订阅下发）：
//! ```json
//! {"type":"html","charset":"gbk","list":"table.channel tr",
//!  "fields":{"name":"td:nth-child(1)","url":"td:nth-child(2) a[href]","logo":"img[src]"}}
//! ```

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::model::{LiveChannel, LiveGroup, SubFormat};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HtmlRule {
    /// 列表项选择器（每匹配一个块视为一行）
    #[serde(default)]
    pub list: String,
    /// 字段映射：字段名 → 该行内的选择器
    #[serde(default)]
    pub fields: HashMap<String, String>,
    /// 声明编码，缺省自动探测
    #[serde(default)]
    pub charset: Option<String>,
    /// 若频道名与 URL 在同一文本节点内（形如 `CCTV1,http://a`），用该正则提取
    #[serde(default)]
    pub regex: Option<String>,
}

impl Default for HtmlRule {
    fn default() -> Self {
        HtmlRule {
            list: "tr".into(),
            fields: HashMap::new(),
            charset: None,
            regex: None,
        }
    }
}

/// 用规则解析 HTML。
pub fn parse_html(content: &str, rule: &HtmlRule, origin: &str) -> Result<crate::config::ParsedConfig> {
    let mut out = crate::config::ParsedConfig {
        format: Some(SubFormat::Html),
        ..Default::default()
    };

    // 模式 A：正则直接抽 (名称, url) 对
    if let Some(pat) = &rule.regex {
        let pairs = extract_by_regex(content, pat);
        if pairs.is_empty() {
            out.warnings.push(format!("正则未匹配到任何频道：{pat}"));
        } else {
            out.live_groups = build_groups(pairs, origin);
            return Ok(out);
        }
    }

    // 模式 B：按 list 选择器切块，再逐字段提取
    let rows = split_blocks(content, &rule.list);
    if rows.is_empty() {
        // 完全没匹配到列表 → 退化为"全文正则兜底"，避免整页解析失败
        let fallback = extract_by_regex(content, r#"([^\s<>"]{2,30})\s*[,|]\s*(https?://[^\s<>"']+)"#);
        if fallback.is_empty() {
            return Err(Error::Config(
                "HTML 中没有匹配到频道（请检查规则中的 list 选择器）".into(),
            ));
        }
        out.warnings
            .push("list 选择器未命中，已用全文正则兜底提取".into());
        out.live_groups = build_groups(fallback, origin);
        return Ok(out);
    }

    let mut pairs: Vec<(String, String)> = Vec::new();
    for row in rows {
        let name = rule
            .fields
            .get("name")
            .and_then(|sel| select_text(&row, sel))
            .or_else(|| first_text(&row));
        let url = rule
            .fields
            .get("url")
            .and_then(|sel| select_attr(&row, sel))
            .or_else(|| first_url(&row));

        match (name, url) {
            (Some(n), Some(u)) => pairs.push((n, u)),
            _ => continue,
        }
    }

    if pairs.is_empty() {
        return Err(Error::Config("HTML 规则命中列表但未提取到有效频道".into()));
    }
    out.live_groups = build_groups(pairs, origin);
    Ok(out)
}

/// 简化版选择器：支持 `tag`、`.cls`、`#id`、`tag.cls`、`tag:nth-child(n)`，
/// 以及组合的最后一段（如 `td:nth-child(2) a` 取 `a` 的属性）。
fn split_blocks(html: &str, selector: &str) -> Vec<String> {
    let last = selector.split_whitespace().last().unwrap_or(selector);
    let tag = selector_tag(last);
    if tag.is_empty() {
        return Vec::new();
    }

    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut blocks = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find(&open) {
        // 确认标签名边界（避免 <tr 匹配到 <track）
        let after = &rest[pos + open.len()..];
        let next_char = after.chars().next();
        if !matches!(next_char, Some(c) if c.is_whitespace() || c == '>' || c == '/') {
            rest = after;
            continue;
        }
        let Some(end) = rest[pos..].find(&close) else { break };
        let block = &rest[pos..pos + end + close.len()];
        blocks.push(block.to_string());
        rest = &rest[pos + end + close.len()..];
    }
    blocks
}

fn selector_tag(sel: &str) -> String {
    let s = sel.trim_start_matches(['.', '#']);
    let end = s
        .find(|c: char| c == '.' || c == '#' || c == ':' || c == '[' || c == ' ')
        .unwrap_or(s.len());
    s[..end].to_string()
}

/// 在块中取出某选择器指向的文本。
fn select_text(block: &str, selector: &str) -> Option<String> {
    let last = selector.split_whitespace().last().unwrap_or(selector);
    if let Some(nth) = parse_nth_child(last) {
        // td:nth-child(n) → 取第 n 个 td
        let tag = selector_tag(last);
        let cells = split_blocks(block, &tag);
        let cell = cells.get(nth.checked_sub(1)?)?;
        return Some(strip_tags(cell)).filter(|s| !s.is_empty());
    }
    if last.starts_with('.') || last.starts_with('#') {
        // 类/id 选择器：用属性匹配做近似
        let attr_val = last.trim_start_matches(['.', '#']);
        if let Some(inner) = find_by_class_or_id(block, attr_val) {
            return Some(strip_tags(&inner)).filter(|s| !s.is_empty());
        }
        return None;
    }
    let tag = selector_tag(last);
    if tag.is_empty() {
        return None;
    }
    let cells = split_blocks(block, &tag);
    cells.first().map(|c| strip_tags(c)).filter(|s| !s.is_empty())
}

/// 在块中取出某选择器指向元素的属性值（优先 href/src）。
fn select_attr(block: &str, selector: &str) -> Option<String> {
    let last = selector.split_whitespace().last().unwrap_or(selector);
    let tag = selector_tag(last);
    let cells = split_blocks(block, &tag);
    let target = cells.first().map(|s| s.as_str()).unwrap_or(block);

    // 优先从 a[href] 取
    if let Some(href) = extract_attr(target, "href") {
        if href.contains("://") || href.starts_with('/') {
            return Some(href);
        }
    }
    if let Some(src) = extract_attr(target, "src") {
        if src.contains("://") || src.starts_with('/') {
            return Some(src);
        }
    }
    // 兜底：块内任意 URL
    first_url(block)
}

fn parse_nth_child(sel: &str) -> Option<usize> {
    let idx = sel.find(":nth-child(")?;
    let rest = &sel[idx + ":nth-child(".len()..];
    let end = rest.find(')')?;
    rest[..end].trim().parse().ok()
}

fn find_by_class_or_id(block: &str, needle: &str) -> Option<String> {
    // 在块内找含 class="needle" 或 id="needle" 的最内层元素
    for attr in ["class", "id"] {
        let pats = [format!("{attr}=\"{needle}\""), format!("{attr}='{needle}'")];
        for pat in pats {
            if let Some(pos) = block.find(&pat) {
                let tag_start = block[..pos].rfind('<')?;
                let tag_name = selector_tag(&block[tag_start + 1..]);
                let close = format!("</{tag_name}>");
                if let Some(end_rel) = block[pos..].find(&close) {
                    return Some(block[tag_start..pos + end_rel + close.len()].to_string());
                }
            }
        }
    }
    None
}

fn extract_attr(fragment: &str, attr: &str) -> Option<String> {
    let pats = [format!("{attr}=\""), format!("{attr}='")];
    for pat in pats {
        if let Some(pos) = fragment.find(&pat) {
            let quote = pat.chars().last()?;
            let start = pos + pat.len();
            if let Some(end) = fragment[start..].find(quote) {
                let v = &fragment[start..start + end];
                if !v.trim().is_empty() {
                    return Some(v.trim().to_string());
                }
            }
        }
    }
    None
}

fn first_text(block: &str) -> Option<String> {
    let t = strip_tags(block);
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

fn first_url(block: &str) -> Option<String> {
    let lower = block.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find("http") {
        let abs = search_from + rel;
        let tail = &block[abs..];
        let end = tail
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>')
            .unwrap_or(tail.len());
        let url = tail[..end].trim_end_matches([')', ',', ';']);
        if url.len() > 8 {
            return Some(url.to_string());
        }
        search_from = abs + 4;
    }
    None
}

/// 去标签并压缩空白 + 反转义。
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
    let out = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 正则抽取 (名称, url) 对。用极简正则实现（支持捕获组 + 常见字符类）。
fn extract_by_regex(content: &str, pattern: &str) -> Vec<(String, String)> {
    // 骨架阶段：仅支持形如 "(名字)xxx(https?://...)" 的常见模式。
    // 完整正则引擎接入时替换此函数即可（不影响调用方）。
    let mut out = Vec::new();
    if let Some(re) = compile_simple(pattern) {
        for cap in re.captures_iter(content) {
            if cap.len() >= 2 {
                let name = cap[0].trim().to_string();
                let url = cap[1].trim().to_string();
                if !name.is_empty() && url.contains("://") {
                    out.push((name, url));
                }
            }
        }
    }
    // 极简正则引擎无法覆盖复杂语法（字符类、量词、锚点等）时会编译成
    // 「永不匹配」的结构，此时必须退到通用提取器，否则整个订阅会被误判为失败。
    if out.is_empty() {
        return generic_extract(content);
    }
    out
}

/// 极简"名字 + url"提取器，覆盖面足够广。
fn generic_extract(content: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let text = strip_tags(content);
    for token in text.split([',', '|', '，']) {
        let t = token.trim();
        let _ = t;
    }
    // 按行处理更可靠
    for line in content.split(['\n', '\r', ';']) {
        let stripped = strip_tags(line);
        if let Some((name, url)) = split_name_url(&stripped) {
            out.push((name, url));
        }
        if let Some(url) = first_url(line) {
            if out.last().map(|(_, u)| u != &url).unwrap_or(true) {
                let n = stripped.split_whitespace().next().unwrap_or(&url).to_string();
                if !n.is_empty() && !n.starts_with("http") {
                    out.push((n, url));
                }
            }
        }
    }
    out
}

fn split_name_url(s: &str) -> Option<(String, String)> {
    let idx = s.find("http")?;
    let name = s[..idx]
        .trim()
        .trim_end_matches([',', '|', '，', ' ', '\t'])
        .to_string();
    let rest = &s[idx..];
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let url = rest[..end].to_string();
    if name.is_empty() || url.len() < 8 {
        return None;
    }
    Some((name, url))
}

struct SimpleRe {
    /// 捕获组模式：[(前缀, 是否捕获)]
    parts: Vec<Part>,
}

enum Part {
    Literal(String),
    /// 名称类：非空白非尖括号
    NameCatch,
    /// URL 类
    UrlCatch,
    /// 通配：任意字符（非贪婪）
    AnyStar,
}

impl SimpleRe {
    fn captures_iter<'a>(&'a self, content: &'a str) -> Vec<Vec<String>> {
        let mut out = Vec::new();
        let mut cursor = 0usize;
        while cursor < content.len() {
            match self.match_at(content, cursor) {
                Some((caps, next)) => {
                    out.push(caps);
                    cursor = if next > cursor { next } else { cursor + 1 };
                }
                None => {
                    cursor += 1;
                    while cursor < content.len() && !content.is_char_boundary(cursor) {
                        cursor += 1;
                    }
                }
            }
        }
        out
    }

    fn match_at(&self, content: &str, start: usize) -> Option<(Vec<String>, usize)> {
        let mut pos = start;
        let mut caps: Vec<String> = Vec::new();
        for part in &self.parts {
            match part {
                Part::Literal(lit) => {
                    let hay = &content[pos..];
                    let idx = hay.find(lit.as_str())?;
                    pos += idx + lit.len();
                }
                Part::AnyStar => {
                    // 非贪婪：跳到下一个字面量出现处
                    let key = next_literal(&self.parts, part);
                    match key {
                        Some(k) => {
                            let hay = &content[pos..];
                            let idx = hay.find(&k)?;
                            pos += idx;
                        }
                        None => pos = content.len(),
                    }
                }
                Part::NameCatch | Part::UrlCatch => {
                    let hay = &content[pos..];
                    // 先看后面紧跟的字面量：捕获内容必须止于它之前。
                    // 这解决了「名字里含 http 字样」与「URL 后面还有文字」两种边界。
                    let stop_at = next_literal(&self.parts, part);
                    let window = match stop_at {
                        Some(k) => match hay.find(&k) {
                            Some(i) => &hay[..i],
                            None => hay,
                        },
                        None => hay,
                    };
                    let end = window
                        .find(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"')
                        .unwrap_or(window.len());
                    if end == 0 {
                        return None;
                    }
                    caps.push(window[..end].to_string());
                    pos += end;
                }
            }
        }
        Some((caps, pos))
    }
}

fn next_literal<'a>(parts: &'a [Part], from: &Part) -> Option<&'a str> {
    let mut it = parts.iter();
    while let Some(p) = it.next() {
        if std::ptr::eq(p, from) {
            for n in it {
                if let Part::Literal(l) = n {
                    return Some(l);
                }
            }
            return None;
        }
    }
    None
}

/// 把极简正则字符串编译成结构。仅识别 `(group)` 与 `.*`，其余字符按字面量。
fn compile_simple(pattern: &str) -> Option<SimpleRe> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut parts = Vec::new();
    let mut lit = String::new();
    let mut i = 0usize;
    let mut group_idx = 0usize;

    while i < chars.len() {
        match chars[i] {
            '(' => {
                // 跳过分组内的字符类，粗略归类
                let mut j = i + 1;
                let mut depth = 1;
                while j < chars.len() && depth > 0 {
                    if chars[j] == '\\' {
                        j += 2;
                        continue;
                    }
                    if chars[j] == '(' {
                        depth += 1;
                    }
                    if chars[j] == ')' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    j += 1;
                }
                if j >= chars.len() {
                    return None;
                }
                if !lit.is_empty() {
                    parts.push(Part::Literal(std::mem::take(&mut lit)));
                }
                let inner: String = chars[i + 1..j].iter().collect();
                group_idx += 1;
                if inner.contains("http") {
                    parts.push(Part::UrlCatch);
                } else if group_idx == 1 {
                    parts.push(Part::NameCatch);
                } else {
                    parts.push(Part::NameCatch);
                }
                i = j + 1;
            }
            '.' if chars.get(i + 1) == Some(&'*') => {
                if !lit.is_empty() {
                    parts.push(Part::Literal(std::mem::take(&mut lit)));
                }
                parts.push(Part::AnyStar);
                i += 2;
            }
            '\\' if i + 1 < chars.len() => {
                lit.push(chars[i + 1]);
                i += 2;
            }
            c => {
                lit.push(c);
                i += 1;
            }
        }
    }
    if !lit.is_empty() {
        parts.push(Part::Literal(lit));
    }
    if parts.is_empty() {
        None
    } else {
        Some(SimpleRe { parts })
    }
}

fn build_groups(pairs: Vec<(String, String)>, origin: &str) -> Vec<LiveGroup> {
    use crate::model::Health;
    // 同名合并为多线路
    let mut map: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    for (name, url) in pairs {
        let n = name.trim();
        if n.is_empty() || n.starts_with("http") {
            continue;
        }
        map.entry(n.to_string()).or_default().push(url);
    }

    let gid = "html".to_string();
    let channels = map
        .into_iter()
        .map(|(name, urls)| LiveChannel {
            id: format!("{gid}:{}", simple_slug(&name)),
            name,
            logo: None,
            group_id: gid.clone(),
            urls,
            health: Health::Unknown,
            epg_id: None,
            latency_ms: None,
        })
        .collect();

    let _ = origin;
    vec![LiveGroup {
        id: gid,
        name: "HTML订阅".into(),
        source: String::new(),
        format: "html".into(),
        // 归属留空：这里只是解析阶段产出的分组，
        // 真正落到快照时由 `reload_merged` 按订阅 id 回填。
        origin: String::new(),
        channels,
    }]
}

fn simple_slug(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("h{h:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 按表格提取频道() {
        let html = r#"<html><body>
        <table class="channel">
          <tr><td>CCTV-1</td><td><a href="http://a/1.m3u8">播放</a></td></tr>
          <tr><td>CCTV-2</td><td><a href="http://a/2.m3u8">播放</a></td></tr>
          <tr><td>湖南卫视</td><td><a href="http://a/hn.m3u8">播放</a></td></tr>
        </table></body></html>"#;
        let rule = HtmlRule {
            list: "tr".into(),
            fields: [
                ("name".to_string(), "td:nth-child(1)".to_string()),
                ("url".to_string(), "a[href]".to_string()),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let p = parse_html(html, &rule, "test").unwrap();
        assert_eq!(p.live_groups[0].channels.len(), 3);
        assert_eq!(p.live_groups[0].channels[0].name, "CCTV-1");
        assert_eq!(p.live_groups[0].channels[0].urls[0], "http://a/1.m3u8");
    }

    #[test]
    fn 纯文本行也能兜底提取() {
        let html = "<div>频道A,http://x/a.m3u8 频道B,http://x/b.m3u8</div>";
        let rule = HtmlRule::default();
        let p = parse_html(html, &rule, "test").unwrap();
        assert!(!p.live_groups.is_empty());
    }
}
