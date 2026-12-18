// autoswitch.rs — 自动换源
//
// ## 要解决什么问题
//
// 一个片名在几十个站点都有，但**具体哪几个能播是不确定的**：
// 源站挂了、限流了、那条线路的 CDN 抽了、编码格式不兼容…
// 用户点开一个播不了，只能自己回搜索结果页换下一个 —— 很烦。
//
// ## 策略
//
// 换源的本质是「拿片名和集数，去别的站点找同一集」：
//
// 1. 首选：**同一片名 + 同名集数**（如都是「第 5 集」）
// 2. 退而求其次：同片名的任意可用集（季数/命名可能不同）
// 3. 每个候选站点依次试播，第一个能出可播地址的就用
//
// ## 为什么按「健康度 + 历史成功率」排序
//
// 几十个候选站点逐个试很慢（每个要 1~3 秒）。
// 优先试「上次成功过的、响应快的」站点，命中率最高、等待最短。

use serde::Serialize;

/// 一个换源候选
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchCandidate {
    pub site_key: String,
    pub site_name: String,
    /// 该站点里这部剧的 id
    pub vod_id: String,
    /// 匹配到的集数名
    pub episode_name: String,
}

/// 从剧集名里抽出「集数序号」，用于跨站点匹配同名集。
///
/// 各站点写法差异极大：「第05集」「第5集」「EP05」「05」「5」…
/// 统一提取第一个数字作为序号。
pub fn episode_index(name: &str) -> Option<u32> {
    let mut digits = String::new();
    for c in name.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else if !digits.is_empty() {
            break;
        }
    }
    digits.parse().ok()
}

/// 在候选剧集列表里找「和当前集最对应」的一集。
///
/// 1. 集数序号相同 → 最佳
/// 2. 集名完全相同 → 次佳
/// 3. 都没有 → None（让调用方决定是否用第一集）
pub fn match_episode<'a, T>(
    episodes: &'a [T],
    want_name: &str,
    name_of: impl Fn(&'a T) -> &'a str,
) -> Option<&'a T> {
    let want_idx = episode_index(want_name);
    // 第一轮：按序号匹配
    if let Some(wi) = want_idx {
        for e in episodes {
            if episode_index(name_of(e)) == Some(wi) {
                return Some(e);
            }
        }
    }
    // 第二轮：按名字完全匹配
    for e in episodes {
        if name_of(e) == want_name {
            return Some(e);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 提取集数() {
        assert_eq!(episode_index("第05集"), Some(5));
        assert_eq!(episode_index("第 12 集"), Some(12));
        assert_eq!(episode_index("EP08"), Some(8));
        assert_eq!(episode_index("08"), Some(8));
        assert_eq!(episode_index("预告"), None);
    }

    #[test]
    fn 按序号匹配集() {
        let eps = vec!["第1集", "第2集", "第10集"];
        let got = match_episode(&eps, "第10集", |s| s);
        assert_eq!(got, Some(&"第10集"));
    }

    #[test]
    fn 写法不同也能匹配() {
        let eps = vec!["EP01", "EP02", "EP05"];
        // 当前在别的站点叫「第05集」，这里是 EP05 —— 序号都是 5
        let got = match_episode(&eps, "第05集", |s| s);
        assert_eq!(got, Some(&"EP05"));
    }

    #[test]
    fn 无序号时退回名字() {
        let eps = vec!["预告", "花絮"];
        let got = match_episode(&eps, "花絮", |s| s);
        assert_eq!(got, Some(&"花絮"));
    }

    #[test]
    fn 找不到就返回none() {
        let eps = vec!["第1集", "第2集"];
        assert_eq!(match_episode(&eps, "第99集", |s| s), None);
    }
}
