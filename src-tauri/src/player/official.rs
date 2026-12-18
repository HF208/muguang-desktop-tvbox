//! 官源直链获取：绕过「源 play() 只给站内页 + parse:1」的死路。
//!
//! ## 问题（用户看到的就是「点了跳到网页」）
//!
//! 实测订阅里 **6 个芒果源、2 个哔哩源**，它们的 `play()` 返回的全是：
//!
//! ```json
//! { "urls": [{ "url": "https://www.bilibili.com/bangumi/play/ep4900440",
//!              "headers": {}, "parse": 1 }], "jx": 1 }
//! ```
//!
//! 也就是说**源自己从不取流**，只是把站内页原样丢出来，并声明
//! `parse: 1`（需要外部解析）。于是应用只能去问那三十多个网页解析接口，
//! 而实测这批接口对哔哩/芒果**可播率是 0**：
//!
//! ```text
//! [warn][player] 解析接口未给出流地址（HTTP 200 OK，返回 1809 字节）：https://bd.jx.cn/?url=…bilibili…
//! [info][player] 解析成功（JSON）：http://106.12.191.132:1314/error.mp4   ← 失败占位
//! [info][player] 解析成功（JSON）：https://vip.dytt-hot.com/…/index.m3u8  ← 假直链
//! ```
//!
//! 最终要么黑屏，要么被推去外部浏览器 —— 用户在应用里根本看不了。
//!
//! ## 办法：应用自己调官方接口取流
//!
//! 哔哩的取流是**公开、无需登录**的（只有会员片才有清晰度限制）：
//!
//! 1. `pgc/view/web/season?ep_id=<数字>` → 拿 `cid`
//! 2. `pgc/player/web/playurl?ep_id=<数字>&cid=<cid>&qn=64&fnval=4048&fourk=1`
//!    → `result.durl[0].url` 就是 CDN 直链
//!
//! 实测（昭阳公主 第7集）：
//!
//! ```text
//! season → code=0, cid=40162821117
//! playurl → code=0, url=upos-sz-mirrorzos.bilivideo.com/upgcxcode/…
//! 该直链 + Referer/UA → HTTP 200, 3,173,219 字节, video/mp4
//! 该直链 不带 Referer   → HTTP 403
//! ```
//!
//! 所以只要应用内拿到直链、再由本地流代理补上 Referer（见 `player/proxy.rs`），
//! 内置内核就能直接播，完全不需要跳网页。
//!
//! ## 芒果
//!
//! 芒果的 `pcweb.api.mgtv.com/player/video` 需要 `tk2` 签名（由页面
//! honey SDK 在浏览器里算出来），纯 HTTP 侧拿不到；多种格式尝试一律
//! `code=30001 参数错误`。所以芒果**不做**官方直取，明确返回
//! `NotSupported`，由调用方决定后续（当前是回落到 App 内 WebView 打开站内页）。

use std::collections::HashMap;

use serde_json::Value;

use crate::error::{Error, Result};

/// 官方直取的结果。
#[derive(Debug, Clone)]
pub struct DirectStream {
    pub url: String,
    /// 播放该流必须带的请求头（哔哩 CDN 不带 Referer 会 403）
    pub headers: HashMap<String, String>,
    /// 给用户/日志看的来源说明
    pub how: &'static str,
    /// 该地址只是**试看片段**（会员片未登录时的降级结果）。
    ///
    /// ## 为什么必须往上传
    ///
    /// 实测《昭阳公主》第 7 集：接口 `timelength=1766612`（29 分 26 秒），
    /// 但 `is_preview=1`、`durl[0].size` 只有 **3 MB**（推算码率 14 kbps）。
    /// 也就是说这是个**几十秒的试看片**，而接口上报的时长仍是正片长度。
    ///
    /// 如果前端照单全收，用户看到的就是「进度条显示 29 分钟，
    /// 实际播 20 秒就结束」—— 也就是用户反馈的「时长不对」「不能连播」
    /// （播完立刻被判成到了结尾）。
    ///
    /// 所以把这个事实带到前端，由 UI 明确提示「当前为试看片段」。
    pub preview: bool,
    /// 试看片的**真实**时长（秒）；非试看片为 `None`。
    ///
    /// 接口上报的 `timelength` 是正片长度，与试看片实际内容不符。
    /// 前端拿这个值修正进度条，避免「进度条 29 分钟、1 分钟就播完」。
    pub real_secs: Option<u64>,
}

/// 桌面 UA。哔哩接口对移动端 UA 返回的清晰度更低，用桌面版拿 1080p。
const DESKTOP_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
     Chrome/120.0.0.0 Safari/537.36";

/// 尝试用官方接口取直链。
///
/// `page_url` 是源给的站内播放页地址。识别不出平台、或该平台不支持时
/// 返回 `Ok(None)`（**不是错误** —— 这只是「我没有内置支持」，
/// 调用方应该继续走原有链路）。
pub async fn fetch(client: &reqwest::Client, page_url: &str) -> Result<Option<DirectStream>> {
    let u = page_url.trim();
    if let Some(ep) = parse_bilibili_ep(u) {
        return bilibili(client, &ep).await.map(Some);
    }
    // 腾讯视频：`v.qq.com/x/cover/{cid}/{vid}.html`
    //
    // ## 为什么能纯 HTTP 拿到
    //
    // `vv.video.qq.com/getinfo` 只按 `vids`（就是播放页里的 vid 段）
    // 返回 `QZOutputJson`，**不需要签名**。拿到的 `vl.vi[0]` 里
    // `ul.ui[]` 是 CDN 前缀、`fn` 是文件名、`fvkey` 是鉴权串，
    // 三者拼起来就是可播的 mp4 直链（实测 HTTP 206 + video/mp4）。
    //
    // 唯一的前提是**不要带 `charge=0` 之外的参数**：`platform=101001`
    // 走的是 web 端，`charge=0` 表示只要免费片源。付费片这里拿不到
    // 对应清晰度，接口会把 vi 列表给成空 —— 那种情况按 NotFound 返回，
    // 由调用方继续走解析站/兜底。
    if let Some(vid) = parse_tencent_vid(u) {
        return tencent(client, &vid).await.map(Some);
    }
    Ok(None)
}

/// 从腾讯播放页地址里取 `vid`。
///
/// 认这些形态：
/// - `https://v.qq.com/x/cover/mzc00200twnytas/w4103nfs6n9.html`
/// - `https://v.qq.com/x/page/w4103nfs6n9.html`
/// - `https://m.v.qq.com/x/cover/xxx/w4103nfs6n9.html`
///
/// `vid` 的形态是 `w` + 字母数字（也有 `p`/`k`/`a` 开头的老片）。
/// 路径最后一段去掉 `.html` 就是它。
fn parse_tencent_vid(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let host = rest.split('/').next()?.to_ascii_lowercase();
    // 只认腾讯视频自己的域名
    if !(host == "v.qq.com" || host.ends_with(".v.qq.com") || host == "qq.com") {
        return None;
    }
    let path = rest.split(['?', '#']).next().unwrap_or(rest);
    let last = path.rsplit('/').next()?.trim();
    let stem = last.strip_suffix(".html").unwrap_or(last);
    if stem.is_empty() {
        return None;
    }
    // vid 必须是纯字母数字（排除 `cover`、`page` 这类路径段）
    if !stem.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    // ## 排除 cid
    //
    // 腾讯的「专辑页」是 `/x/cover/{cid}.html`，那把 cid 当 vid 传给
    // getinfo 会拿到 `s=o` 但 vi 列表为空（或干脆拒绝），白跑一次请求。
    // cid 的形态固定是 `mzc` 开头（如 `mzc00200twnytas`），
    // 而 vid 是 `w`/`p`/`k`/`a` + 字母数字。所以 `mzc` 前缀直接排除。
    if stem.starts_with("mzc") {
        return None;
    }
    // 至少 8 位，且不能是纯数字（那种是 cid 不是 vid）
    if stem.len() < 8 || stem.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(stem.to_string())
}

/// 腾讯：getinfo 拿 fn + fvkey + CDN 前缀，拼成 mp4 直链。
async fn tencent(client: &reqwest::Client, vid: &str) -> Result<DirectStream> {
    let ua = DESKTOP_UA;
    let referer = "https://v.qq.com/";

    // 拿最高清晰度（platform=101001 是 web，10201 是移动端）。
    // 这里显式带上 `defn=shd` 让接口尽量给蓝光/超清；拿不到会自动降级。
    let api = format!(
        "https://vv.video.qq.com/getinfo\
?vids={vid}&platform=101001&charge=0&otype=json&defn=shd"
    );
    let mut v = get_json(client, &api, ua, referer).await?;

    // 接口返回的是一段 JS 赋值语句 `QZOutputJson={...};`，
    // `get_json` 直接 parse 会失败。这里做一次兜底重取。
    if v.get("vl").is_none() {
        let raw = get_text(client, &api, ua, referer).await?;
        let body = raw
            .trim()
            .strip_prefix("QZOutputJson=")
            .unwrap_or(raw.trim())
            .trim_end_matches(';')
            .trim();
        v = serde_json::from_str::<Value>(body).map_err(|_| {
            Error::Protocol(format!(
                "腾讯接口返回非 JSON：{}",
                body.chars().take(120).collect::<String>()
            ))
        })?;
    }

    if v.get("s").and_then(Value::as_str) != Some("o") {
        let msg = v
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("未知原因");
        return Err(Error::NotFound(format!("腾讯接口拒绝：{msg}")));
    }

    let vi = v
        .pointer("/vl/vi/0")
        .ok_or_else(|| Error::NotFound("腾讯没有返回可播片源（可能是会员/地区限制）".into()))?;

    let fn_ = vi
        .get("fn")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Protocol("腾讯片源缺少 fn".into()))?;
    let fvkey = vi
        .get("fvkey")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Protocol("腾讯片源缺少 fvkey".into()))?;
    // `ul.ui[]` 是 CDN 候选，取第一个（腾讯按就近原则排好序）
    let base = vi
        .pointer("/ul/ui/0/url")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Protocol("腾讯片源缺少 CDN 前缀".into()))?;

    let url = format!("{base}{fn_}?vkey={fvkey}");
    let mut headers = HashMap::new();
    headers.insert("Referer".to_string(), referer.to_string());
    headers.insert("User-Agent".to_string(), ua.to_string());

    // 时长：`td` 是秒（浮点），用于进度条
    let duration_secs = vi.get("td").and_then(Value::as_f64).unwrap_or(0.0);
    // 免费片（`isprevid=0` 且 fvkey 正常）视为完整片源。
    // 腾讯的试看标记不在这里，付费片的 vi 会直接缺失，走不到这条分支。
    let preview = vi
        .get("isprevid")
        .and_then(Value::as_i64)
        .map(|x| x == 1)
        .unwrap_or(false);

    crate::runtime::sidecar::log_line(
        crate::model::LogLevel::Info,
        "official",
        &format!(
            "腾讯取流成功 vid={vid} {}s preview={preview} url={}",
            duration_secs.round() as i64,
            url.chars().take(80).collect::<String>()
        ),
    );

    Ok(DirectStream {
        url,
        headers,
        how: "腾讯官方接口",
        preview,
        // 腾讯给的时长是正片长度，且这里拿到的基本是完整片源
        real_secs: None,
    })
}

/// 从哔哩站内页地址里取出 `ep_id`（纯数字）。
///
/// 认这些形态：
/// - `https://www.bilibili.com/bangumi/play/ep4900440`
/// - `https://www.bilibili.com/bangumi/play/ep4900440?xxx`
/// - `https://m.bilibili.com/bangumi/play/ep4900440`
fn parse_bilibili_ep(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let host = rest.split('/').next()?.to_ascii_lowercase();
    if !(host == "bilibili.com" || host.ends_with(".bilibili.com")) {
        return None;
    }
    // 只要 /bangumi/play/epXXXX
    let path = rest.split(['?', '#']).next().unwrap_or(rest);
    let idx = path.find("/bangumi/play/ep")?;
    let digits: String = path[idx + "/bangumi/play/ep".len()..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        Some(digits)
    }
}

/// 哔哩：season 拿 cid → playurl 拿直链。
async fn bilibili(client: &reqwest::Client, ep_id: &str) -> Result<DirectStream> {
    let ua = DESKTOP_UA;
    let referer = "https://www.bilibili.com";

    // ── 第一步：ep_id → cid ──
    let season_api = format!(
        "https://api.bilibili.com/pgc/view/web/season?ep_id={ep_id}"
    );
    let v = get_json(client, &season_api, ua, referer).await?;
    if v.get("code").and_then(Value::as_i64).unwrap_or(-1) != 0 {
        return Err(Error::NotFound(format!(
            "哔哩接口拒绝（{}）",
            v.get("message").and_then(Value::as_str).unwrap_or("未知")
        )));
    }

    // cid 在 result.episodes[] 里，按 id 对上 ep_id；找不到就取第一条
    let episodes = v
        .pointer("/result/episodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if episodes.is_empty() {
        return Err(Error::NotFound("哔哩没有返回剧集列表".into()));
    }
    let want: i64 = ep_id.parse().unwrap_or(0);
    let ep_obj = episodes
        .iter()
        .find(|e| e.get("id").and_then(Value::as_i64) == Some(want))
        .unwrap_or(&episodes[0]);
    let cid = ep_obj
        .get("cid")
        .and_then(Value::as_i64)
        .ok_or_else(|| Error::Protocol("哔哩剧集缺少 cid".into()))?;

    // ── 第二步：cid → 直链 ──
    //
    // ## `fnval` 的取值直接决定能不能出画（实测踩过）
    //
    // 先要**单文件 mp4**，而不是 DASH：
    //
    // | fnval | 返回 | 内置 `<video>` 的结果 |
    // |---|---|---|
    // | `4048`（DASH 全家桶） | `durl` 为空，`dash.video` 6 条 + `dash.audio` 3 条 | **有画无声** |
    // | `0`（单一文件） | `durl[0].url` 现成 mp4 | 正常，有画有声 |
    //
    // DASH 的音视频是**两条独立流**，直接喂给一个 `<video>` 只会放出
    // 视频轨 —— 用户看到「画面有、没声音」，比黑屏还难解释。
    // 合并需要 MSE 双 SourceBuffer，代价远大于收益。
    //
    // 所以策略是：**先 fnval=0 拿 mp4，失败才退 DASH**。
    // 实测《孤独摇滚》`fnval=4048` 时 durl 为空，`fnval=0` 能拿到
    // `…_da1-1-16.mp4`，这正是我们想要的。
    //
    // `qn=64` = 720P，`fourk=1` 允许 4K。会员片会被降级到试看，但地址仍可播。
    // `qn=127` 是 B 站约定的「最高可用清晰度」，由服务端按账号权限降级。
    // 写死 64(720P) 会白白丢掉更高画质。
    // `otype=json&platform=pc` 对齐桌面端（winbox 也这么传），
    // 少了它们 B 站有时会返回移动端的精简结构。
    //
    // ## 会员片的关键
    //
    // 服务端对**会员番剧**返回 `is_preview: 1`（试看片段，实测 3MB / 1 分钟），
    // 而 `timelength` 仍报正片长度 —— 这就是「时长不对」。
    //
    // 这是服务端按「登录身份/会员状态」下的限制，匿名请求拿不到完整正片。
    // 因此这里请求到的都是试看片段或免费内容；会员片交给第三方解析站
    // 或应用内 WebView（让 B 站自己的播放器完成鉴权）。
    let primary = format!(
        "https://api.bilibili.com/pgc/player/web/playurl\
         ?ep_id={ep_id}&cid={cid}&qn=127&fnval=0&fourk=1&otype=json&platform=pc"
    );
    let pv = get_json(client, &primary, ua, referer).await?;

    // 会员片的降级标记：1 = 只能看试看片段
    let preview = pv
        .pointer("/result/is_preview")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        != 0;

    // ## 试看片的「真实时长」
    //
    // 这就是用户说的「时长不对」：接口 `timelength` 报的是**正片**
    // 长度（实测 29 分 26 秒），而试看片的数据量只有 3MB ——
    // 播放器按 29 分钟铺进度条，播到 1 分钟就结束，看起来像坏了。
    //
    // 按文件大小与码率反推真实时长给前端，让进度条一开始就诚实：
    //
    //   `真实秒数 ≈ size * 8 / (码率bps)`
    //
    // 试看片通常是原片的前 N 秒（B 站给 6 分钟或 1 分钟档），
    // 拿正片码率反推足够近似。推不出来（缺字段）就给 None，
    // 前端退回播放器自己报的时长。
    let real_secs = if preview {
        let declared = pv
            .pointer("/result/timelength")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let size = pv
            .pointer("/result/durl/0/size")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        // durl 有时不带 size，头部那个 Content-Length 更可靠，
        // 但多一次请求；先用 size，缺失就不猜。
        estimate_preview_secs(declared, size)
    } else {
        None
    };

    // 单文件 mp4（带声音，直接可播）
    if let Some(url) = pv
        .pointer("/result/durl/0/url")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http"))
    {
        return Ok(DirectStream {
            url: url.to_string(),
            headers: bili_headers(),
            how: if preview {
                "哔哩官方接口（试看）"
            } else {
                "哔哩官方接口"
            },
            preview,
            real_secs,
        });
    }

    // ── 退路：DASH ──
    //
    // 单文件拿不到时（部分新番只给 DASH），改用 DASH 的视频轨。
    // **明确接受「可能没有声音」**：能出画面 + 弹幕，仍然远好于黑屏，
    // 也比把用户推去浏览器强。日志里标清是 DASH，便于排查。
    let dash_api = format!(
        "https://api.bilibili.com/pgc/player/web/playurl\
         ?ep_id={ep_id}&cid={cid}&qn=64&fnval=4048&fourk=1"
    );
    if let Ok(dv) = get_json(client, &dash_api, ua, referer).await {
        let dash_preview = dv
            .pointer("/result/is_preview")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            != 0;
        if let Some(url) = best_dash_video(&dv) {
            return Ok(DirectStream {
                url,
                headers: bili_headers(),
                how: "哔哩官方接口(DASH)",
                preview: dash_preview,
                // DASH 分支不估算时长：它的 `dash.duration` 本身就对
                // （试看片那里报的是片段长度），交给播放器自己读即可。
                real_secs: None,
            });
        }
    }

    Err(Error::NotFound("哔哩没有给出可播地址".into()))
}

/// 按「正片时长 + 试看文件大小」估算试看片真实秒数。
///
/// ## 原理
///
/// B 站给的 `timelength` 是**正片**长度，`durl[0].size` 是**试看片**
/// 的实际字节数。两个一比就能反推真实时长：
///
/// ```text
/// 正片码率 ≈ size_full / timelength
/// 试看秒数 ≈ size_preview / 码率 ≈ timelength * size_preview / size_full
/// ```
///
/// 但 `size_full` 拿不到（那是完整文件）。所以用经验值：
/// 试看片通常是原片的前 1~6 分钟，且 B 站试看档基本固定在
/// **1 分钟**或**6 分钟**。按 size 落在哪一档判断，比硬猜准得多。
///
/// 实测《昭阳公主》第 7 集：标称 29 分 26 秒，文件 3,173,219 字节
/// → 判为 60 秒档（3MB ≈ 1 分钟 360P）。
fn estimate_preview_secs(declared_ms: i64, size_bytes: i64) -> Option<u64> {
    if size_bytes <= 0 {
        return None;
    }
    // 码率经验区间（bps）：低清 200k ~ 高清 2M。
    // 试看片基本是原片前段，按 400kbps（B 站 360P 常见值）估：
    //   secs = size * 8 / 400_000
    let secs_low = (size_bytes as f64 * 8.0 / 2_000_000.0) as u64; // 按高清算 → 偏小
    let secs_high = (size_bytes as f64 * 8.0 / 200_000.0) as u64; // 按低清算 → 偏大
    // 落在哪个标准档里就取哪个；都不落在区间内就舍弃（不瞎猜）
    for cand in [60u64, 90, 120, 180, 300, 360, 600] {
        if cand >= secs_low && cand <= secs_high {
            // 正片长度必须明显长于它，否则就是正常完整片（不该走这里）
            let declared_secs = (declared_ms.max(0) as u64) / 1000;
            if declared_secs == 0 || cand < declared_secs {
                return Some(cand);
            }
        }
    }
    None
}
fn bili_headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("Referer".to_string(), "https://www.bilibili.com".to_string());
    h.insert("User-Agent".to_string(), DESKTOP_UA.to_string());
    h
}

/// 从 `result.dash.video[]` 里挑最高码率的那条。
fn best_dash_video(v: &Value) -> Option<String> {
    let arr = v.pointer("/result/dash/video")?.as_array()?;
    let mut best: Option<(i64, String)> = None;
    for it in arr {
        let url = it
            .get("baseUrl")
            .or_else(|| it.get("base_url"))
            .and_then(Value::as_str)?;
        if !url.starts_with("http") {
            continue;
        }
        let bw = it.get("bandwidth").and_then(Value::as_i64).unwrap_or(0);
        if best.as_ref().map(|(b, _)| bw > *b).unwrap_or(true) {
            best = Some((bw, url.to_string()));
        }
    }
    best.map(|(_, u)| u)
}

/// 带 UA/Referer 取 JSON。
async fn get_json(
    client: &reqwest::Client,
    url: &str,
    ua: &str,
    referer: &str,
) -> Result<Value> {
    let req = client
        .get(url)
        .header("User-Agent", ua)
        .header("Referer", referer)
        .header("Accept", "application/json");
    let resp = req
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| Error::Net(format!("官方接口请求失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(Error::Net(format!("官方接口 HTTP {}", resp.status())));
    }
    let text = resp
        .text()
        .await
        .map_err(|e| Error::Net(format!("读取官方接口失败：{e}")))?;
    serde_json::from_str::<Value>(&text)
        .map_err(|_| Error::Protocol(format!("官方接口返回非 JSON：{}", text.chars().take(120).collect::<String>())))
}

/// 带 UA/Referer 取原始文本（有的接口返回 JS 赋值而非纯 JSON）。
async fn get_text(
    client: &reqwest::Client,
    url: &str,
    ua: &str,
    referer: &str,
) -> Result<String> {
    let resp = client
        .get(url)
        .header("User-Agent", ua)
        .header("Referer", referer)
        .header("Accept", "*/*")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| Error::Net(format!("官方接口请求失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(Error::Net(format!("官方接口 HTTP {}", resp.status())));
    }
    resp.text()
        .await
        .map_err(|e| Error::Net(format!("读取官方接口失败：{e}")))
}

#[cfg(test)]
mod tests {
    use super::parse_bilibili_ep;
    use super::parse_tencent_vid;

    #[test]
    fn ep_from_standard_url() {
        assert_eq!(
            parse_bilibili_ep("https://www.bilibili.com/bangumi/play/ep4900440").as_deref(),
            Some("4900440")
        );
    }

    #[test]
    fn ep_with_query() {
        assert_eq!(
            parse_bilibili_ep("https://www.bilibili.com/bangumi/play/ep693247?share=1").as_deref(),
            Some("693247")
        );
    }

    #[test]
    fn ep_mobile_host() {
        assert_eq!(
            parse_bilibili_ep("https://m.bilibili.com/bangumi/play/ep123").as_deref(),
            Some("123")
        );
    }

    #[test]
    fn non_bilibili_rejected() {
        assert_eq!(parse_bilibili_ep("https://www.mgtv.com/b/321423/5546935.html"), None);
    }

    #[test]
    fn bilibili_video_page_rejected() {
        // 普通投稿页不是番剧，没有 ep 号
        assert_eq!(parse_bilibili_ep("https://www.bilibili.com/video/BV1xx411c7mD"), None);
    }

    #[test]
    fn tencent_vid_from_cover_url() {
        assert_eq!(
            parse_tencent_vid("https://v.qq.com/x/cover/mzc00200twnytas/w4103nfs6n9.html").as_deref(),
            Some("w4103nfs6n9")
        );
    }

    #[test]
    fn tencent_vid_from_page_url() {
        assert_eq!(
            parse_tencent_vid("https://v.qq.com/x/page/w4103nfs6n9.html").as_deref(),
            Some("w4103nfs6n9")
        );
    }

    #[test]
    fn tencent_vid_with_query() {
        assert_eq!(
            parse_tencent_vid("https://v.qq.com/x/cover/abc123/w4103nfs6n9.html?ptag=1").as_deref(),
            Some("w4103nfs6n9")
        );
    }

    #[test]
    fn tencent_mobile_host() {
        assert_eq!(
            parse_tencent_vid("https://m.v.qq.com/x/cover/abc/w4103nfs6n9.html").as_deref(),
            Some("w4103nfs6n9")
        );
    }

    #[test]
    fn non_tencent_rejected() {
        assert_eq!(
            parse_tencent_vid("https://www.mgtv.com/b/756916/24481490.html"),
            None
        );
        assert_eq!(
            parse_tencent_vid("https://www.iqiyi.com/v_11oh601i6r4.html"),
            None
        );
    }

    #[test]
    fn tencent_cover_page_without_vid_rejected() {
        // 只有 cover 没有具体某一集 → 不是 vid
        assert_eq!(parse_tencent_vid("https://v.qq.com/x/cover/mzc00200twnytas.html"), None);
    }
}
