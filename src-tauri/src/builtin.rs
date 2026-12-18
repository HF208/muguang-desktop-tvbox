//! 内置豆瓣源：让首页「发现」不依赖任何订阅。
//!
//! ## 为什么需要这个模块
//!
//! 原来首页的豆瓣是「从当前订阅里挑一个 `csp_Douban` 站点」——
//! 只要用户没订阅、订阅过期、或者那条订阅恰好没带豆瓣，
//! 首页就整块空白，还会报「当前订阅里没有豆瓣源」。
//!
//! 但豆瓣榜单是**独立于订阅**的东西：它就是 `Douban.class` 这一个类，
//! 加上一个提供它的 jar。把它做成内置源之后：
//! - 一个订阅都没有，首页照样有豆瓣；
//! - 订阅里的豆瓣坏了/被删了，不影响首页；
//! - 用户换订阅，首页发现页的体验完全不变。
//!
//! ## jar 从哪来
//!
//! 打包时随 `runtime/builtin/spider-douban.jar` 一起分发（见 tauri.conf.json
//! 的 `resources`，整个 `runtime/` 目录都会进包）。启动时检查它存在且是
//! 合法 zip，然后按**本地绝对路径**注册成一个普通 JAR 站点。
//!
//! 走本地路径是刻意的：`local_jar_path()` 对非 `http(s)://` 的输入原样返回
//! （见 runtime/process.rs），所以本地 jar 不需要下载、不占缓存哈希位、
//! 也不会因为上游图床挂掉而失效——这正是「不受订阅影响」的关键。

use std::path::{Path, PathBuf};

use crate::model::{RuntimeKind, SourceSpec};

/// 内置豆瓣站点的 key。
///
/// 必须足够独特：`reload_merged()` 会给跨订阅重名的 key 加 `#2` 后缀，
/// 用一个不可能出现在订阅里的前缀就不会被撞掉。
pub const BUILTIN_DOUBAN_KEY: &str = "__builtin_douban__";

/// 内置 jar 相对 exe 目录的路径。
///
/// 打包时必须存在：`tauri.conf.json` 的 `resources` 把整个 `runtime/`
/// 目录映射进安装包，所以 `runtime/builtin/spider-douban.jar` 会跟着走。
pub const BUILTIN_DOUBAN_JAR: &str = "runtime/builtin/spider-douban.jar";

/// 内置豆瓣类的入口类名。
const DOUBAN_CLASS: &str = "csp_Douban";

/// 定位内置 jar。找不到返回 `None`（调用方应降级到订阅里的豆瓣）。
pub fn douban_jar_path(exe_root: &Path) -> Option<PathBuf> {
    let p = exe_root.join(BUILTIN_DOUBAN_JAR);
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

/// 内置 jar 缺失时的可读提示（写日志和报错时用，避免路径拼接重复）。
pub fn missing_jar_hint(exe_root: &Path) -> String {
    format!(
        "{BUILTIN_DOUBAN_JAR} 未找到（完整路径：{}）",
        exe_root.join(BUILTIN_DOUBAN_JAR).display()
    )
}

/// 构造内置豆瓣的站点描述。
///
/// 返回的 `SourceSpec` 可以直接喂给 `RuntimePool::register`：
/// - `kind = Jar`：明确走 JVM 宿主；
/// - `jar`   = 本地绝对路径（`jar_url()` 会原样返回，不再下载）；
/// - `api`   = `csp_Douban`，交给 SpiderRunner 去 `Class.forName`。
pub fn douban_site(exe_root: &Path) -> Option<SourceSpec> {
    let jar = douban_jar_path(exe_root)?;
    Some(SourceSpec {
        key: BUILTIN_DOUBAN_KEY.to_string(),
        name: "豆瓣".to_string(),
        kind: RuntimeKind::Jar,
        api: DOUBAN_CLASS.to_string(),
        ext: String::new(),
        jar: jar.to_string_lossy().to_string(),
        // ## 必须可搜
        //
        // 原来这里是 `false`，于是内置豆瓣**永远不进搜索结果页** ——
        // 用户无论切到哪个订阅，搜片都看不到豆瓣的条目，而这个源
        // 本身是做「按片名找豆瓣条目（含评分/简介/海报）」最稳的一个。
        //
        // `csp_Douban` 的 `searchContent` 是实现了的，翻成 true 即可。
        searchable: true,
        quick_search: true,
        origin: String::new(),
        order: 0,
        // 内置豆瓣只用来出榜单/详情，本身不播放，不需要外置播放器
        player_type: None,
        // 内置站点不需要用户凭据
        env: None,
    })
}

/// 把内置豆瓣注册进池（幂等：重复调用只会覆盖同一个 key）。
///
/// 返回是否注册成功。失败（jar 缺失）时返回 `false`，调用方继续走
/// 「从订阅里找豆瓣」的老路径，保证降级可用。
pub async fn ensure_registered(pool: &crate::runtime::pool::SharedPool, exe_root: &Path) -> bool {
    match douban_site(exe_root) {
        Some(spec) => {
            pool.register(spec).await;
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jar路径拼接正确() {
        let p = douban_jar_path(Path::new(r"D:\app"));
        // 目录不存在时应返回 None，而不是一个不存在的路径
        assert!(p.is_none());
    }

    #[test]
    fn 站点描述是jar类型() {
        let tmp = std::env::temp_dir().join("mediahub-builtin-test");
        let dir = tmp.join("runtime").join("builtin");
        std::fs::create_dir_all(&dir).ok();
        let jar = dir.join("spider-douban.jar");
        std::fs::write(&jar, b"PK\x03\x04").ok();

        let spec = douban_site(&tmp).expect("应能找到 jar");
        assert_eq!(spec.kind, RuntimeKind::Jar);
        assert_eq!(spec.api, "csp_Douban");
        assert_eq!(spec.key, BUILTIN_DOUBAN_KEY);
        // jar 是本地路径，jar_url() 必须原样返回（不剥 md5、不改写）
        assert_eq!(spec.jar_url(), spec.jar);
        assert!(spec.needs_jar());

        std::fs::remove_dir_all(&tmp).ok();
    }
}
