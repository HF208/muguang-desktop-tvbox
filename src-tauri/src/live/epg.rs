//! EPG（XMLTV）解析与时区归一。
//!
//! 关键坑：国内 XMLTV 源的 `<programme start="20261205120000 +0800">` 大量混用
//! 带时区偏移、无时区、以及错误的 UTC 标注。统一转成 epoch 毫秒再展示。

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::RwLock;

use crate::model::EpgProgram;

/// 单条节目（与 model::EpgProgram 同构，便于内部使用别名）。
pub type Program = EpgProgram;

#[derive(Default)]
pub struct EpgStore {
    /// channelId -> 节目表（按开始时间升序）
    data: RwLock<HashMap<String, Vec<EpgProgram>>>,
    /// 最近一次加载时间
    loaded_ms: RwLock<i64>,
}

impl EpgStore {
    pub fn new() -> Arc<Self> {
        Arc::new(EpgStore::default())
    }

    pub async fn set_channel(&self, channel_id: &str, mut programs: Vec<EpgProgram>) {
        programs.sort_by_key(|p| p.start_ms);
        self.data.write().await.insert(channel_id.to_owned(), programs);
        *self.loaded_ms.write().await = crate::runtime::sidecar::now_ms();
    }

    pub async fn channel(&self, channel_id: &str) -> Vec<EpgProgram> {
        self.data
            .read()
            .await
            .get(channel_id)
            .cloned()
            .unwrap_or_default()
    }

    /// 当前正在播出的节目（now 落在 [start, end) 内）。
    pub async fn current(&self, channel_id: &str) -> Option<EpgProgram> {
        let now = crate::runtime::sidecar::now_ms();
        self.data
            .read()
            .await
            .get(channel_id)?
            .iter()
            .find(|p| p.start_ms <= now && now < p.end_ms)
            .cloned()
    }

    pub async fn channels(&self) -> Vec<String> {
        self.data.read().await.keys().cloned().collect()
    }

    pub async fn is_empty(&self) -> bool {
        self.data.read().await.is_empty()
    }

    /// 批量写入（加载一份完整 XMLTV 后调用）。
    ///
    /// **保留已有数据**：不同 EPG 源覆盖的频道不同，逐份累加比整体替换更实用
    /// （用户可能同时加载「央视专用源」和「地方台源」）。
    pub async fn merge(&self, map: HashMap<String, Vec<EpgProgram>>) -> usize {
        let mut guard = self.data.write().await;
        let count = map.len();
        for (ch, mut progs) in map {
            progs.sort_by_key(|p| p.start_ms);
            guard.insert(ch, progs);
        }
        *self.loaded_ms.write().await = crate::runtime::sidecar::now_ms();
        count
    }

    /// 当前节目 + 下一期节目，供 UI 显示「正在播 / 接下来」。
    pub async fn now_and_next(&self, channel_id: &str) -> (Option<EpgProgram>, Option<EpgProgram>) {
        let now = crate::runtime::sidecar::now_ms();
        let guard = self.data.read().await;
        let Some(list) = guard.get(channel_id) else {
            return (None, None);
        };
        let cur = list
            .iter()
            .find(|p| p.start_ms <= now && now < p.end_ms)
            .cloned();
        // 下一期：开始时间晚于当前的第一个（没有当前则取未来最近的）
        let next = list
            .iter()
            .find(|p| p.start_ms > now)
            .cloned();
        (cur, next)
    }

    /// 已加载多少频道（诊断用）。
    pub async fn channel_count(&self) -> usize {
        self.data.read().await.len()
    }

    pub async fn loaded_at(&self) -> i64 {
        *self.loaded_ms.read().await
    }
}

/// 解析 XMLTV 文本。
///
/// 手写解析而不是引入 quick-xml：XMLTV 结构极其规整（`<programme>` + `<title>`），
/// 手写只需 ~100 行，且能容忍大量源里的非法字符（未转义 `&`、BOM、控制字符），
/// 反而比严格 XML 解析器更实用。
pub fn parse_xmltv(text: &str) -> HashMap<String, Vec<EpgProgram>> {
    let mut out: HashMap<String, Vec<EpgProgram>> = HashMap::new();
    let text = text.trim_start_matches('\u{feff}');

    // 按 <programme 切块，避免逐个字符扫描。
    let mut rest = text;
    while let Some(pos) = rest.find("<programme") {
        rest = &rest[pos + "<programme".len()..];
        let Some(tag_end) = rest.find('>') else { break };
        let attrs_raw = &rest[..tag_end];
        let body_and_rest = &rest[tag_end + 1..];

        // programme 可能是自闭合
        let (body, next) = if attrs_raw.trim_end().ends_with('/') {
            ("", body_and_rest)
        } else {
            match body_and_rest.find("</programme>") {
                Some(e) => (&body_and_rest[..e], &body_and_rest[e + "</programme>".len()..]),
                None => ("", body_and_rest),
            }
        };
        rest = next;

        let attrs = parse_attrs(attrs_raw);
        let get = |k: &str| {
            attrs
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(k))
                .map(|(_, v)| v.as_str())
        };
        let (Some(channel), Some(start)) = (get("channel"), get("start")) else {
            continue;
        };
        let Some(start_ms) = parse_xmltv_time(start) else { continue };
        let end_ms = get("stop")
            .and_then(parse_xmltv_time)
            .unwrap_or(start_ms + 3_600_000);

        let title = extract_tag(body, "title").unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let desc = extract_tag(body, "desc").filter(|s| !s.is_empty());

        out.entry(channel.to_owned()).or_default().push(EpgProgram {
            start_ms,
            end_ms,
            title,
            desc,
        });
    }

    for v in out.values_mut() {
        v.sort_by_key(|p| p.start_ms);
        // 去重：同一 channel 同一时段重复推送很常见。
        v.dedup_by(|a, b| a.start_ms == b.start_ms && a.title == b.title);
    }
    out
}

/// 解析 `20261205120000 +0800` / `20261205120000` 为 epoch 毫秒。
fn parse_xmltv_time(s: &str) -> Option<i64> {
    let s = s.trim();
    let (dt_part, tz_part) = match s.split_once(' ') {
        Some((a, b)) => (a, Some(b.trim())),
        None => (s, None),
    };
    if dt_part.len() < 14 {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        dt_part.get(r).and_then(|x| x.parse::<i64>().ok())
    };
    let year = num(0..4)?;
    let mon = num(4..6)?;
    let day = num(6..8)?;
    let hh = num(8..10)?;
    let mm = num(10..12)?;
    let ss = num(12..14)?;

    // 计算 Unix 秒（不引入 chrono）。
    let days = days_from_civil(year, mon, day);
    let mut secs = days * 86_400 + hh * 3600 + mm * 60 + ss;

    // 时区偏移：+0800 表示本地时间是 UTC+8，需减掉才得到 UTC。
    if let Some(tz) = tz_part {
        if let Some(offset) = parse_tz(tz) {
            secs -= offset;
        }
    } else {
        // 无时区：国内源默认按 UTC+8 处理。
        secs -= 8 * 3600;
    }

    Some(secs * 1000)
}

/// `+0800` / `-0500` → 秒偏移。
fn parse_tz(tz: &str) -> Option<i64> {
    let tz = tz.trim();
    let sign = match tz.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let digits: String = tz.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 4 {
        return None;
    }
    let h: i64 = digits[0..2].parse().ok()?;
    let m: i64 = digits[2..4].parse().ok()?;
    Some(sign * (h * 3600 + m * 60))
}

/// Howard Hinnant 的 days_from_civil 算法（免依赖实现日期 → 天数）。
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 取 `<tag ...>内容</tag>` 的内容并反转义。
fn extract_tag(body: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let start = body.find(&open)?;
    let after = &body[start..];
    let gt = after.find('>')?;
    let inner_start = gt + 1;
    // 自闭合
    if after[..gt].trim_end().ends_with('/') {
        return None;
    }
    let close = format!("</{tag}>");
    let end = after.find(&close)?;
    if end < inner_start {
        return None;
    }
    let raw = &after[inner_start..end];
    Some(unescape(raw.trim()))
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn parse_attrs(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let ks = i;
        while i < chars.len() && chars[i] != '=' && !chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() || chars[i] != '=' {
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            continue;
        }
        let key: String = chars[ks..i].iter().collect();
        i += 1;
        let value = if i < chars.len() && (chars[i] == '"' || chars[i] == '\'') {
            let q = chars[i];
            i += 1;
            let vs = i;
            while i < chars.len() && chars[i] != q {
                i += 1;
            }
            let v: String = chars[vs..i.min(chars.len())].iter().collect();
            i += 1;
            v
        } else {
            let vs = i;
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            chars[vs..i].iter().collect()
        };
        if !key.is_empty() {
            out.push((key, value));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析_xmltv_时间() {
        // 2026-12-05 12:00:00 +0800 == 04:00:00 UTC
        let ms = parse_xmltv_time("20261205120000 +0800").unwrap();
        let utc_ms = parse_xmltv_time("20261205040000 +0000").unwrap();
        assert_eq!(ms, utc_ms);
    }

    #[test]
    fn 无时区默认按东八区() {
        let a = parse_xmltv_time("20261205120000").unwrap();
        let b = parse_xmltv_time("20261205040000 +0000").unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn 解析节目单() {
        let xml = r#"<?xml version="1.0"?><tv>
<channel id="cctv1"><display-name>CCTV1</display-name></channel>
<programme start="20261205120000 +0800" stop="20261205130000 +0800" channel="cctv1">
  <title lang="zh">新闻30分</title><desc>午间新闻</desc>
</programme>
<programme start="20261205130000 +0800" stop="20261205140000 +0800" channel="cctv1">
  <title>今日说法</title>
</programme>
</tv>"#;
        let m = parse_xmltv(xml);
        let list = m.get("cctv1").expect("应解析出 cctv1");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].title, "新闻30分");
        assert_eq!(list[0].desc.as_deref(), Some("午间新闻"));
        assert_eq!(list[1].title, "今日说法");
    }
}
