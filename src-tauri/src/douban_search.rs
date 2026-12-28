//! 豆瓣元数据源识别。
//!
//! 各订阅里的豆瓣 / 片单站点（`csp_Douban` / `csp_DoubanAmns` /
//! `csp_NewDouBanGuard` / `csp_PianDan` 以及猫爪的 `douban` 插件站点）只提供
//! 首页与分类榜单，不是可播片源。聚合搜索与自动换源统一用这里的判据把它们
//! 排除：搜索结果页不再接入任何订阅的豆瓣站。内置豆瓣首页推荐由 `discover`
//! 的独立内置源提供，不受影响。

/// 该站点是否属于「豆瓣类元数据源」。
///
/// 判据：key 或显示名带 douban / 豆瓣 / 片单。实测覆盖：王二小
/// `Douban` / `Doubanaaaa`（显示名不含关键词，但 key 命中）、潇洒 `豆瓣` 与
/// `nodejs_douban_hot`、摸鱼儿 `Douban`（🌕️┆片单┆精选）、嗷呜 `Douban`、
/// 肥猫 `豆瓣预告`、饭太硬 `片单` 等。
pub fn is_douban_meta(key: &str, name: &str) -> bool {
    let key = key.to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    key.contains("douban")
        || key.contains("豆瓣")
        || name.contains("douban")
        || name.contains("豆瓣")
        || name.contains("片单")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 识别豆瓣元数据源() {
        // 王二小豆瓣：显示名不含关键词，靠 key 命中
        assert!(is_douban_meta("Douban", "🐮【免费分享】🐮"));
        assert!(is_douban_meta("Doubanaaaa", "🐮【更新日期:20261218】🐮"));
        // 潇洒 / 摸鱼儿 / 嗷呜 / 猫爪插件站
        assert!(is_douban_meta("豆瓣", "豆瓣 • 首页"));
        assert!(is_douban_meta("Douban#2", "🌕️┆片单┆精选"));
        assert!(is_douban_meta("Douban", "Douban"));
        assert!(is_douban_meta("nodejs_douban_hot", "🔥潇洒·推荐"));
        assert!(is_douban_meta("nodejs_douban", "豆瓣|首页"));
        // 仅显示名命中
        assert!(is_douban_meta("推荐榜单", "豆瓣精选"));
        assert!(is_douban_meta("精选站", "片单合集"));
        // 普通站点不受影响
        assert!(!is_douban_meta("花卷", "💓花卷┃4K💓"));
        assert!(!is_douban_meta("AiQwMkv", "💓七味┃4K💓"));
    }
}
