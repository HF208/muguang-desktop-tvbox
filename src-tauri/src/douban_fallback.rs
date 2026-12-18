//! 豆瓣源 jar 的自动兜底。
//!
//! ## 问题
//!
//! 多个订阅（潇洒 / 藤原 / 官源）都带一个 `csp_Douban` 站点，它的 `jar`
//! 指向作者放在图床上的 spider 包，形如：
//!
//! ```text
//! https://aly2.tuchuangyun.top/autoupload/g1b6f/20261108/ViRi/0X0/11081105.png;md5;...
//! ```
//!
//! 作者每次更新会**换一个新路径**，旧路径随即 404。实测：
//! - `20261108/ViRi/.../11081105.png` → **404**（藤原、官源在用，已失效）
//! - `20261211/zsK1/.../12111105.png` → **200**（潇洒在用，正常）
//!
//! 于是同样的豆瓣站点，有的订阅能用、有的不能用 —— 而豆瓣是首页发现
//! 和「用片名搜索」的重要入口，失效影响很大。
//!
//! ## 做法
//!
//! 维护一份「已知可用的豆瓣 jar 地址」清单。当某个订阅的豆瓣 jar
//! 下载失败（404）时，依次尝试清单里的其它地址，第一个成功的就顶上。
//!
//! 这是**兜底**而不是硬编码：订阅作者自己修好之后，正常的 jar 会
//! 优先命中缓存，不会走到这里。

/// 已知可用的豆瓣 spider jar 地址（按新旧排序，新的在前）。
///
/// 这些地址来自各订阅的实测结果。图床路径带日期，所以清单会随
/// 作者更新而过时 —— 过时的地址只会多一次 404 重试，不会造成错误，
/// 因此保留旧地址作为候选是安全的。
pub const KNOWN_DOUBAN_JARS: &[&str] = &[
    // 潇洒 20261211（实测 200，1.78 MB）
    "https://aly2.tuchuangyun.top/autoupload/g1b6f/20261211/zsK1/0X0/12111105.png",
    // 藤原/官源 20261108（实测 404，保留作为候选：作者可能恢复）
    "https://aly2.tuchuangyun.top/autoupload/g1b6f/20261108/ViRi/0X0/11081105.png",
];

/// 判断某个 jar 地址是不是「豆瓣站点用的那种图床 jar」。
///
/// 判据宽松：只要是 tuchuangyun 图床或文件名像 spider 包即可。
/// 宁可比实际需要的宽一点 —— 多认几个不影响正确性，
/// 少认则会让兜底失效。
pub fn looks_like_douban_jar(url: &str) -> bool {
    let u = url.split(";md5;").next().unwrap_or(url).to_ascii_lowercase();
    u.contains("tuchuangyun")
        || u.contains("11081105")
        || u.contains("12111105")
        || u.contains("/spider")
}

/// 为一个失效的豆瓣 jar 找可用的替代地址。
///
/// 返回候选列表（**不含** `failed` 自身），调用方按顺序尝试下载。
pub fn fallback_candidates(failed: &str) -> Vec<String> {
    let clean = failed.split(";md5;").next().unwrap_or(failed);
    KNOWN_DOUBAN_JARS
        .iter()
        .filter(|c| **c != clean)
        .map(|c| (*c).to_string())
        .collect()
}

/// 本地缓存里**已就绪**的豆瓣 jar 地址。
///
/// ## 为什么需要
///
/// 光靠「下载失败后重试」不够：藤原的订阅配置里写的就是那个 404 地址，
/// 每次刷新都会把它写回快照，于是界面永远显示「JAR 下载失败」。
///
/// 真正可靠的做法是：**在提交快照之前**就把站点里的失效 jar 地址
/// 换成一个本地已经验证可用（缓存里存在且是合法 zip）的豆瓣 jar。
/// 这样无论作者配置写的是什么，实际执行的永远是能用的那份。
///
/// 返回 `(原地址, 可用地址)` 供调用方替换；找不到可用的返回 `None`。
pub fn pick_available(
    preferred: &str,
    cache_dir: &std::path::Path,
) -> Option<String> {
    let clean = preferred.split(";md5;").next().unwrap_or(preferred);

    // 先看首选地址自己是否已经缓存好（作者更新后这是常态，不打扰它）
    if jar_cached(clean, cache_dir) {
        return None;
    }
    // 再在已知可用清单里找第一个本地已有缓存的
    for cand in KNOWN_DOUBAN_JARS {
        if *cand == clean {
            continue;
        }
        if jar_cached(cand, cache_dir) {
            return Some((*cand).to_string());
        }
    }
    // 本地一个都没有 → 交给下载流程处理（它会按清单依次尝试）
    None
}

/// 判断某个 jar 地址是否已在缓存里，且是合法的 zip/jar。
fn jar_cached(url: &str, cache_dir: &std::path::Path) -> bool {
    let p = match crate::runtime::process::local_jar_path(url, &dummy_paths(cache_dir)) {
        Some(p) => p,
        None => return false,
    };
    let Ok(meta) = std::fs::metadata(&p) else {
        return false;
    };
    if meta.len() < 4 {
        return false;
    }
    // 校验 zip 魔数：缓存里可能有下载失败留下的空文件
    let Ok(mut f) = std::fs::File::open(&p) else {
        return false;
    };
    use std::io::Read;
    let mut head = [0u8; 2];
    if f.read_exact(&mut head).is_err() {
        return false;
    }
    &head == b"PK"
}

/// 构造一个只带 cache 根的 SidecarPaths，供路径推导用。
///
/// `local_jar_path` 只用到 `root`（拼 `runtime/jars/cache`），
/// 其余字段在这里不会被读取，给空路径即可。
fn dummy_paths(cache_dir: &std::path::Path) -> crate::runtime::process::SidecarPaths {
    // cache_dir 形如 `<root>/runtime/jars/cache`，往上退三级拿到 root
    let root = cache_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| cache_dir.to_path_buf());
    crate::runtime::process::SidecarPaths::from_root(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 识别豆瓣图床jar() {
        assert!(looks_like_douban_jar(
            "https://aly2.tuchuangyun.top/autoupload/g1b6f/20261211/zsK1/0X0/12111105.png;md5;abc"
        ));
        assert!(looks_like_douban_jar(
            "https://aly2.tuchuangyun.top/autoupload/g1b6f/20261108/ViRi/0X0/11081105.png"
        ));
        // 其它源的 jar 不该被误判
        assert!(!looks_like_douban_jar(
            "https://cnb.cool/ms511/PG/-/git/raw/main/pg.jar"
        ));
        assert!(!looks_like_douban_jar(
            "https://pan.szfx.top/down.php/a81c03da.jar"
        ));
    }

    /// 兜底候选必须排除传入的那个地址本身，否则会重复尝试同一个 404。
    #[test]
    fn 兜底候选排除自身() {
        let failed = KNOWN_DOUBAN_JARS[1];
        let cands = fallback_candidates(failed);
        assert!(!cands.is_empty());
        assert!(!cands.iter().any(|c| c == failed));
        // 清单里其它的都应该出现
        for k in KNOWN_DOUBAN_JARS {
            if *k != failed {
                assert!(cands.iter().any(|c| c == k));
            }
        }
    }

    /// 带 `;md5;` 后缀的地址也要能正确排除自身。
    #[test]
    fn 带md5后缀也能排除() {
        let failed = format!("{};md5;deadbeef", KNOWN_DOUBAN_JARS[0]);
        let cands = fallback_candidates(&failed);
        assert!(!cands.iter().any(|c| c == KNOWN_DOUBAN_JARS[0]));
    }
}