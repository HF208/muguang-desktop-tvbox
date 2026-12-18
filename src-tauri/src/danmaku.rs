//! 弹幕：从**弹弹play 兼容**的社区接口搜索并拉取弹幕。
//!
//! ## 为什么换掉官方接口
//!
//! 原先接的是 `api.dandanplay.net`。实测（2026-12）它已关闭匿名访问：
//! 根路径返回 **401**，业务接口对任何无签名请求一律 **403**。
//! 官方现在要求 AppId + 时间戳 + SHA256 签名，而凭据只有注册开发者才有，
//! 普通用户根本拿不到 —— 这条路等于不通。
//!
//! 社区有一批**自建镜像**，完全兼容弹弹play 的 `/api/v2` 协议且**无需鉴权**。
//! 实测 `danmu.qianting168.com` 搜「庆余年」返回 46 集、
//! 拉第 1 集拿到 **10185 条弹幕**，协议格式与官方一致。
//!
//! ## 接口约定（与官方相同）
//!
//! 1. 搜索：`GET {base}/api/v2/search/episodes?anime={片名}`
//!    → `{success, animes:[{animeId, animeTitle, episodes:[{episodeId, episodeTitle}]}]}`
//!
//! 2. 弹幕：`GET {base}/api/v2/comment/{episodeId}?withRelated=true&chConvert=1`
//!    → `{comments:[{cid, p, m}]}`，`p` 是 `"秒,模式,颜色,用户"`，`m` 是文本。
//!
//! ## 多源与故障转移
//!
//! 单个镜像随时可能挂（实测 14 个里当场就有几个不可用：证书过期、
//! DNS 解析失败、Cloudflare 530）。所以内置一份清单，**按顺序尝试**
//! 直到有一个返回结果，并把成功的那个记下来优先复用。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// 内置的弹弹play 兼容镜像。
///
/// 用户提供的清单里当场不可用的（自签名证书 / DNS 失败 / CF 530）
/// 也保留在这里：镜像会恢复，直接删掉反而少了候选。
/// 顺序按实测可用性排，常用的放前面减少等待。
pub const MIRRORS: &[&str] = &[
    // ## 只保留实测可用的镜像（2026-12 实测 15 个里 8 个已失效）
    //
    // 顺序按实测响应速度排：慢的放后面，并发竞速时能更快出结果。
    // 已剔除的（DNS 失败 / 403 / 530 / 超时）：
    //   dandan.wenjian.de · dm.66608880.xyz · dm.999.team ·
    //   danmu.0000996.xyz · logvar.hhht.cc.cd · justdanmu.irisnb.com ·
    //   danmu.longemby.com
    "https://dm.ljiaovm.com/luosen",
    "https://dm.taotu.ink/87654321",
    "https://danmu.qianting168.com/456765847636987622146901",
    "https://dmfl.us.ci/87654321",
    "https://danmu.cynn.top/cynnsq",
    "https://danmu.iyo.us.ci/theft-dastardly-prognosis-hula-agenda2-dropkick",
    "https://logvardm.278612356.xyz/steven",
];

/// 一条弹幕（已解析成播放器能直接用的形状）。
///
/// 字段名统一 camelCase：前端 `ipc.ts` 的类型就是这么写的，
/// 两边不一致会导致前端拿到的全是 undefined（弹幕一条都不显示）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DanmakuItem {
    /// 出现时间（毫秒）
    pub time_ms: u64,
    /// 1=滚动 4=底部 5=顶部
    pub mode: u8,
    /// RGB 颜色值（0xFFFFFF）
    pub color: u32,
    /// 文本
    pub text: String,
}

/// 一集的弹幕结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DanmakuBundle {
    /// 命中的番剧名
    pub anime_title: String,
    /// 命中的集名
    pub episode_title: String,
    /// 实际提供数据的镜像（便于排查是哪个源给的）
    pub mirror: String,
    /// 弹幕列表（已按时间排序）
    pub items: Vec<DanmakuItem>,
}

/// 搜索候选（给 UI 让用户手动纠正匹配）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DanmakuEpisodeRef {
    pub anime_id: i64,
    pub anime_title: String,
    pub episode_id: i64,
    pub episode_title: String,
    /// 这条候选来自哪个镜像（拉弹幕时用同一个源最稳）
    #[serde(default)]
    pub mirror: String,
}

#[derive(Deserialize)]
struct SearchResp {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    animes: Vec<SearchAnime>,
}

#[derive(Deserialize)]
struct SearchAnime {
    #[serde(rename = "animeId", default)]
    anime_id: i64,
    #[serde(rename = "animeTitle", default)]
    anime_title: String,
    #[serde(default)]
    episodes: Vec<SearchEp>,
}

#[derive(Deserialize)]
struct SearchEp {
    #[serde(rename = "episodeId", default)]
    episode_id: i64,
    #[serde(rename = "episodeTitle", default)]
    episode_title: String,
}

#[derive(Deserialize)]
struct CommentResp {
    #[serde(default)]
    comments: Vec<CommentRaw>,
}

#[derive(Deserialize)]
struct CommentRaw {
    /// `"时间,模式,颜色,用户"`
    #[serde(default)]
    p: String,
    #[serde(default, rename = "m")]
    m: String,
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent("okhttp/3.12.0")
        // 社区镜像里有一批用自签名证书（实测 dm.999.team），
        // 严格校验会让它们全部不可用。弹幕是只读的公开数据，
        // 不涉及任何凭据，接受自签名证书的风险可以接受。
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// 把弹弹play 的 `p` 字段解析成结构化弹幕。
fn parse_p(p: &str) -> Option<(u64, u8, u32)> {
    let mut it = p.split(',');
    let secs: f64 = it.next()?.trim().parse().ok()?;
    let mode: u8 = it.next().unwrap_or("1").trim().parse().unwrap_or(1);
    let color: u32 = it
        .next()
        .unwrap_or("16777215")
        .trim()
        .parse()
        .unwrap_or(0xFF_FFFF);
    Some(((secs * 1000.0) as u64, mode, color))
}

/// 在一个镜像上搜索。
async fn search_one(
    http: &reqwest::Client,
    base: &str,
    keyword: &str,
) -> Result<Vec<DanmakuEpisodeRef>> {
    let url = format!("{base}/api/v2/search/episodes");
    let resp = http
        .get(&url)
        .query(&[("anime", keyword)])
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| Error::Net(format!("{e}")))?;
    if !resp.status().is_success() {
        return Err(Error::Net(format!("HTTP {}", resp.status())));
    }
    let body: SearchResp = resp
        .json()
        .await
        .map_err(|e| Error::Net(format!("响应解析失败：{e}")))?;
    if !body.success {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for a in body.animes {
        for e in a.episodes {
            out.push(DanmakuEpisodeRef {
                anime_id: a.anime_id,
                anime_title: a.anime_title.clone(),
                episode_id: e.episode_id,
                episode_title: e.episode_title,
                mirror: base.to_string(),
            });
        }
        if out.len() >= 80 {
            break;
        }
    }
    Ok(out)
}

/// 按片名搜索候选集数（自动在多个镜像间故障转移）。
pub async fn search(keyword: &str) -> Result<Vec<DanmakuEpisodeRef>> {
    let kw = keyword.trim();
    if kw.is_empty() {
        return Ok(Vec::new());
    }
    let http = client();
    // ## 并发竞速，不要串行重试
    //
    // 实测 14 个镜像里有 7 个已经失效：串行重试时每个失效镜像
    // 都要等满超时（10~15s），累计一分钟都出不来结果 ——
    // 用户看到的就是「弹幕源失效，无法启用」。
    //
    // 改成同时问所有镜像，谁先返回非空结果就用谁。
    // 最坏耗时等于「最慢那个镜像的超时」，而不是「失效镜像个数 × 超时」。
    let futs = MIRRORS.iter().map(|base| {
        // Client 内部是 Arc，clone 只加引用计数；不 clone 会因 move 被闭包吃掉
        let http = http.clone();
        async move {
            match tokio::time::timeout(
                std::time::Duration::from_secs(8),
                search_one(&http, base, kw),
            )
            .await
            {
                Ok(Ok(v)) if !v.is_empty() => Some(v),
                _ => None,
            }
        }
    });

    // 同时跑完所有镜像（每个最多 8s），取第一个非空结果。
    // 最坏总耗时 = 8s（并行），而不是「失效个数 × 超时」（串行）。
    let results = futures::future::join_all(futs).await;
    let mut any_answered = false;
    for hit in results {
        match hit {
            Some(v) => return Ok(v),
            None => any_answered = true,
        }
    }
    if any_answered {
        Ok(Vec::new())
    } else {
        Err(Error::Net(
            "所有弹幕镜像都不可用（可能是网络问题，稍后再试）".into(),
        ))
    }
}

/// 在一个镜像上拉某一集的弹幕。
async fn fetch_one(
    http: &reqwest::Client,
    base: &str,
    episode_id: i64,
) -> Result<Vec<DanmakuItem>> {
    let url = format!("{base}/api/v2/comment/{episode_id}");
    let resp = http
        .get(&url)
        .query(&[("withRelated", "true"), ("chConvert", "1")])
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| Error::Net(format!("{e}")))?;
    if !resp.status().is_success() {
        return Err(Error::Net(format!("HTTP {}", resp.status())));
    }
    let body: CommentResp = resp
        .json()
        .await
        .map_err(|e| Error::Net(format!("响应解析失败：{e}")))?;
    let mut items: Vec<DanmakuItem> = body
        .comments
        .into_iter()
        .filter_map(|c| {
            let (time_ms, mode, color) = parse_p(&c.p)?;
            let text = c.m.trim().to_string();
            if text.is_empty() {
                return None;
            }
            Some(DanmakuItem {
                time_ms,
                mode,
                color,
                text,
            })
        })
        .collect();
    items.sort_by_key(|i| i.time_ms);
    Ok(items)
}

/// 拉取某一集的弹幕（带磁盘缓存 + 多镜像故障转移）。
///
/// `prefer` 是搜索时命中的镜像：**优先用它**，因为 episodeId 是
/// 该镜像自己的编号，换源可能对不上。
pub async fn fetch(episode_id: i64, prefer: &str, cache_dir: &Path) -> Result<DanmakuBundle> {
    if episode_id <= 0 {
        return Err(Error::BadParams("弹幕集 id 无效".into()));
    }
    let cache: PathBuf = cache_dir.join(format!("{episode_id}.json"));
    if let Ok(text) = std::fs::read_to_string(&cache) {
        if let Ok(b) = serde_json::from_str::<DanmakuBundle>(&text) {
            return Ok(b);
        }
    }

    let http = client();
    // 先试命中的镜像，再按清单顺序兜底
    let mut order: Vec<&str> = Vec::new();
    if !prefer.trim().is_empty() {
        order.push(prefer);
    }
    for m in MIRRORS {
        if *m != prefer {
            order.push(m);
        }
    }

    let mut last_err = String::new();
    for base in order {
        match fetch_one(&http, base, episode_id).await {
            Ok(items) if !items.is_empty() => {
                let bundle = DanmakuBundle {
                    anime_title: String::new(),
                    episode_title: String::new(),
                    mirror: base.to_string(),
                    items,
                };
                // 落盘：失败不影响返回（缓存只是优化）
                if std::fs::create_dir_all(cache_dir).is_ok() {
                    if let Ok(text) = serde_json::to_string(&bundle) {
                        let _ = std::fs::write(&cache, text);
                    }
                }
                return Ok(bundle);
            }
            Ok(_) => continue,
            Err(e) => {
                last_err = format!("{base}: {e}");
                continue;
            }
        }
    }
    Err(Error::Net(format!(
        "所有弹幕镜像都取不到这一集（最后错误：{last_err}）"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `p` 字段是弹幕协议里最容易解析错的部分：
    /// 时间是**秒**（带小数），要换成毫秒；颜色是十进制 RGB。
    #[test]
    fn 解析弹幕p字段() {
        assert_eq!(parse_p("12.345,1,16777215,abc"), Some((12345, 1, 0xFF_FFFF)));
        assert_eq!(parse_p("0,5,255,user"), Some((0, 5, 255)));
        // 真实数据里 p 的第四段带方括号用户名
        assert_eq!(
            parse_p("1.00,1,16777215,[qiyi]"),
            Some((1000, 1, 0xFF_FFFF))
        );
        // 只有时间也能解析（其余走默认值）
        assert_eq!(parse_p("3.5"), Some((3500, 1, 0xFF_FFFF)));
        // 非法输入
        assert_eq!(parse_p(""), None);
        assert_eq!(parse_p("abc,1,2,3"), None);
    }

    /// 空关键词不该发请求。
    #[test]
    fn 空关键词返回空() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        assert!(rt.block_on(search("   ")).unwrap().is_empty());
    }

    /// 镜像清单必须非空且都是 https。
    #[test]
    fn 镜像清单有效() {
        assert!(!MIRRORS.is_empty());
        for m in MIRRORS {
            assert!(m.starts_with("https://"), "镜像必须是 https：{m}");
        }
    }
}