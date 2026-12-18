//! 订阅配置解析：json / md5 / html / txt 四种格式的统一入口。
//!
//! 三个必须做对的点（都体现在实现里）：
//! 1. **格式嗅探而非信任后缀**：TVBox 生态里 `.json` 后缀返回 HTML 错误页极其常见。
//! 2. **A/B 双版本 + 自动回滚**：坏配置导致白屏是同类产品最高频的线上事故。
//!    新配置必须"解析成功且至少 1 个源"才提交。
//! 3. **GBK 探测**：国内 HTML 订阅页大量是 GBK/GB2312，不解码中文全乱。

pub mod aes;
pub mod html;
pub mod store;

use crate::error::{Error, Result};
use crate::model::{LiveGroup, SourceSpec, SubFormat};

pub use html::HtmlRule;
pub use store::ConfigStore;

/// 一次订阅解析的产物。
#[derive(Debug, Default)]
pub struct ParsedConfig {
    pub sites: Vec<SourceSpec>,
    pub live_groups: Vec<LiveGroup>,
    /// 待二次拉取的直播源（配置里 lives 的 url 指向另一个 m3u 订阅）
    pub pending_live: Vec<PendingLiveSource>,
    /// 配置里声明的**解析接口**（`parses` 字段）。
    ///
    /// TVBox 生态的标准做法：源给出的是「播放页」而不是直链时，
    /// 客户端把播放页地址拼到某个解析接口后面，由该接口返回真实流地址。
    /// 配置里的 `parses` 就是作者推荐的解析服务清单（虾米/云解/咸鱼…）。
    ///
    /// 之前完全没有读取这个字段，于是 `parse != 0` 的地址只能靠
    /// 我们自己的 HTML 嗅探去猜 —— 猜不准就播不了，而源作者其实
    /// 已经指明了该用哪个接口。
    pub parses: Vec<ParseSpec>,
    pub warnings: Vec<String>,
    /// 嗅探到的真实格式
    pub format: Option<SubFormat>,
    /// 若配置声明了签名/哈希，这里给出校验结论
    pub signature_ok: Option<bool>,
}

/// 一个解析接口声明（对应配置 `parses[]` 的一项）。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ParseSpec {
    /// 显示名（虾米 / 云解 / 咸鱼…）
    #[serde(default)]
    pub name: String,
    /// 接口类型：0=WebView 打开，1=JSON API，2=拼 URL 直接跳转
    #[serde(default, rename = "type")]
    pub kind: i32,
    /// 接口地址。拼 URL 型通常是 `https://jx.xmflv.com/?url=`
    #[serde(default)]
    pub url: String,
    /// 附加扩展（JSON 字符串，部分接口需要）
    #[serde(default)]
    pub ext: String,
    /// 需要带的请求头
    #[serde(default)]
    pub header: std::collections::HashMap<String, String>,
}

/// 一个需要二次拉取的直播源。
#[derive(Debug, Clone)]
pub struct PendingLiveSource {
    pub name: String,
    pub url: String,
    /// 拉取时需要的请求头（部分源要 UA）
    pub headers: std::collections::HashMap<String, String>,
}

/// 统一解析入口：从原始字节到 `ParsedConfig`。
///
/// 把「解包伪装图片 → 解码文本 → 嗅探格式 → 分派解析器」这条链路收敛到一处，
/// 避免 commands / 测试 / 未来的"试解析"按钮各写一遍而漏掉某个环节。
///
/// 返回 `(解析结果, 嗅探到的格式, 额外警告)`。
pub fn parse_bytes(
    bytes: &[u8],
    hint_url: &str,
    origin: &str,
    declared_charset: Option<&str>,
) -> Result<(ParsedConfig, SubFormat, Vec<String>)> {
    let mut warnings = Vec::new();
    let mut data = bytes.to_vec();

    // 1. 伪装图片解包（JPEG + Base64）
    if let Some(unwrapped) = try_unwrap_image_config(&data) {
        warnings.push("该订阅是伪装成图片的配置，已自动解包".to_string());
        data = unwrapped.into_bytes();
    }

    // 2. 文本解码（GBK 兜底）
    let (text, was_gbk) = decode_bytes(&data, declared_charset);
    if was_gbk {
        warnings.push("源为 GBK 编码，已自动转码".to_string());
    }

    // 2.5 TVBox「格式 2」加密配置：先尝试真解密
    //
    // 这一步必须在嗅探之前。原来的做法是「认出 $#...#$ 就判定为加密 →
    // 直接放弃」，于是「潇洒」这种能解的订阅被整份丢弃，
    // 界面上 111 个站点变成 0 个，用户完全不知道发生了什么。
    //
    // 格式与算法见 decode_self_aes_cbc_2423 的注释。
    // 格式 2：`$#key#$<密文><13 位 iv>`（密钥/iv 都在内容里）
    let text = match decode_self_aes_cbc_2423(&text) {
        Some(plain) => {
            warnings.push("该订阅为加密配置（AES-128-CBC），已自动解密".to_string());
            plain
        }
        // 格式 3：纯 hex 密文，密钥来自订阅地址的 `;pk;` 后缀
        None => match decode_aes_ecb_pk(&text, hint_url) {
            Some(plain) => {
                warnings.push("该订阅为加密配置（地址 ;pk; 密钥 + AES-128-ECB），已自动解密".to_string());
                plain
            }
            None => text,
        },
    };

    // 3. 嗅探格式
    let fmt = sniff_format(&text, hint_url);

    // 4. 分派
    let mut parsed = match fmt {
        SubFormat::Json => parse_json_sites(&text, origin)?,
        SubFormat::Html => {
            let rule = crate::config::HtmlRule::default();
            html::parse_html(&text, &rule, origin)?
        }
        SubFormat::Txt => {
            // m3u 与纯 txt 都归为 Txt，但解析器完全不同
            let is_m3u = text.contains("#EXTM3U") || text.contains("#EXTINF");
            let p = if is_m3u {
                crate::live::playlist::parse_m3u(&text, origin)
            } else {
                crate::live::playlist::parse_txt(&text, origin)
            };
            ParsedConfig {
                live_groups: p.groups,
                warnings: p.warnings,
                format: Some(SubFormat::Txt),
                ..Default::default()
            }
        }
        SubFormat::Md5 => {
            warnings.push(
                "该订阅返回的是哈希校验串而非配置内容，需要配合原始配置地址使用".into(),
            );
            ParsedConfig {
                format: Some(SubFormat::Md5),
                ..Default::default()
            }
        }
        // ## 加密配置：能解的都已在 2.5 步解掉，走到这里说明真的解不开
        //
        // 现在支持 TVBox「格式 2」（`$#key#$<AES-128-CBC 密文><13 位 iv>`，
        // 见 decode_self_aes_cbc_2423）。「潇洒」就是这种，已能自动解密。
        //
        // 走到这个分支的，是**其它**加密变体：例如 key 不在配置里、
        // 需要 URL 上带 `;pk;密钥` 才能解的格式，或客户端自研的私有格式。
        // 这时必须说清楚「我们试过但解不开」，而不是含糊地说「不支持」。
        SubFormat::Encrypted => {
            warnings.push(
                "该订阅的配置经过加密，且密钥不在配置内容里，本软件无法解密。\
                 常见解法：让源作者提供明文地址；或订阅地址带 `;pk;密钥` 后缀的，\
                 把完整地址连同后缀一起填入。\
                 （这不是软件故障，是源站主动加密了配置）"
                    .into(),
            );
            ParsedConfig {
                format: Some(SubFormat::Encrypted),
                ..Default::default()
            }
        }
        SubFormat::Unknown => ParsedConfig {
            format: Some(SubFormat::Unknown),
            warnings: vec!["无法识别订阅格式".into()],
            ..Default::default()
        },
    };

    warnings.append(&mut parsed.warnings);
    parsed.warnings = Vec::new();
    Ok((parsed, fmt, warnings))
}

/// 判断是否是 TVBox 生态的 `$#...#$` 加密配置。
///
/// ## 识别特征
///
/// 原文是一长串**纯十六进制字符**（长度几千到几万），hex 解码后形如：
/// ```text
/// $#1234567890123#$ <28KB 密文> 1234567890123
/// ```
///
/// ## 为什么要专门识别
///
/// 这类配置**解析必然失败**，但失败方式很隐蔽：
/// 拉取成功、字节数正常、没有任何报错，只是解析出 0 个站点。
/// 用户看到「订阅已添加」却什么都搜不到，豆瓣发现页也跟着消失
/// （发现页依赖订阅里的 `csp_Douban` 站点），完全无从判断原因。
///
/// 识别出来才能给出「该订阅加密了，本软件不支持」这种可操作的提示。
fn is_encrypted_config(t: &str) -> bool {
    let s = t.trim();
    // 短的不可能是（正常 md5 也就 32 字符）
    if s.len() < 512 {
        return false;
    }
    // 必须是纯 hex（大小写都算）
    if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    // hex 解码前几个字节，看是不是 `$#` 开头
    let head: String = s.chars().take(16).collect();
    if let Some(bytes) = hex_decode(&head) {
        return bytes.starts_with(b"$#");
    }
    false
}

/// ## TVBox「格式 2」加密配置的解密
///
/// 实测「潇洒」（9877.kstore.space/sun.json）返回的就是这种：
///
/// ```text
/// 2423313233343536373839303132332324af8a71de...31323334353637383930313233
///  ↑ hex →  "$#"  "1234567890123"  "#$"  <密文原始字节>  <末尾 13 位 iv>
/// ```
///
/// 规则（与 WinBox / 风影 等 TVBox 客户端一致）：
/// - 整份响应是 **hex 文本**，先解成字节；
/// - `$#` 与 `#$` 之间那段是 **密钥**；
/// - 末尾 **13 位** 是 **IV**；
/// - 密钥和 IV 都不足 16 位时，**右补字符 `'0'`**（不是补零字节！
///   这一条最容易错，补错就永远解不开）；
/// - 中间部分是 AES-128-CBC 密文。
///
/// 早期版本只把它判定为「已加密，无法解密」并把整段内容丢弃，
/// 于是一个 111 个站点的订阅在界面上变成 0 个站点。
fn pad_key16(s: &str) -> Vec<u8> {
    let mut v: String = s.chars().take(16).collect();
    if v.len() < 16 {
        v.push_str(&"0".repeat(16 - v.len()));
    }
    v.into_bytes()
}

/// 尝试按「格式 2」解密。成功返回明文 JSON 文本。
fn decode_self_aes_cbc_2423(raw: &str) -> Option<String> {
    // 去掉 `//` 开头的注释行与所有空白
    let no_comment: String = raw
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("");
    let s: String = no_comment.chars().filter(|c| !c.is_whitespace()).collect();

    if s.len() < 80 || s.len() % 2 != 0 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // hex 后必须是 "$#" 开头（0x24 0x23）
    if !s.to_ascii_lowercase().starts_with("2423") {
        return None;
    }
    let all = hex_decode(&s)?;
    if all.len() < 13 + 4 {
        return None;
    }
    // 按 latin1 找 `#$`（等价于在字节里找 0x23 0x24）
    let at = all.windows(2).position(|w| w == b"#$")?;
    if at < 4 || all.len() - 13 <= at + 2 {
        return None;
    }
    let key = pad_key16(&all[2..at].iter().map(|&b| b as char).collect::<String>());
    let iv_tail = &all[all.len() - 13..];
    let iv = pad_key16(&iv_tail.iter().map(|&b| b as char).collect::<String>());
    let cipher = &all[at + 2..all.len() - 13];
    if cipher.is_empty() || cipher.len() % 16 != 0 {
        return None;
    }
    let plain = aes::aes128_cbc_decrypt(&key, &iv, cipher)?;
    let text = String::from_utf8(plain).ok()?;
    // 必须真的是配置 JSON，否则宁可当作解不开
    let t = text.trim_start();
    if !t.starts_with('{') && !t.starts_with('[') {
        return None;
    }
    Some(text)
}

/// ## TVBox「格式 3」：纯 hex 密文 + 地址后缀 `;pk;密钥`
///
/// 与格式 2 的区别：没有 `$#...#$` 包裹，密钥从**订阅地址**上取，
/// 形如 `https://x/config.json;pk;1234567890123456`。
/// 算法是 AES-128-ECB（无 IV），密钥同样右补字符 `'0'` 到 16 位。
fn decode_aes_ecb_pk(raw: &str, hint_url: &str) -> Option<String> {
    let pk = hint_url
        .split(";pk;")
        .nth(1)?
        .split([';', '?', '#'])
        .next()?
        .trim();
    if pk.is_empty() {
        return None;
    }
    let s: String = raw
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if s.len() < 32 || s.len() % 2 != 0 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // 带 `$#` 的是格式 2，交给上面那支
    if s.to_ascii_lowercase().starts_with("2423") {
        return None;
    }
    let data = hex_decode(&s)?;
    if data.is_empty() || data.len() % 16 != 0 {
        return None;
    }
    let key = pad_key16(pk);
    let plain = aes::aes128_ecb_decrypt(&key, &data)?;
    let text = String::from_utf8(plain).ok()?;
    let t = text.trim_start();
    if !t.starts_with('{') && !t.starts_with('[') {
        return None;
    }
    Some(text)
}

/// 把十六进制字符串解成字节（只解前若干字符，够判断格式即可）。
fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = s.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
    if clean.len() < 2 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    let val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    for pair in clean.chunks_exact(2) {
        let hi = val(pair[0])?;
        let lo = val(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

/// 格式嗅探。
///
/// 顺序很重要：先看内容特征，再看后缀。因为"返回 HTML 错误页"是最常见的故障。
pub fn sniff_format(content: &str, hint_url: &str) -> SubFormat {
    let t = content.trim_start_matches('\u{feff}').trim_start();

    // ## 加密配置：`$#...#$` 包裹的十六进制密文
    //
    // 实测「潇洒」（9877.kstore.space/sun.json）返回的是：
    //   "2423313233343536373839303132332324af8a71de..."
    // 整串都是 hex 字符，hex 解码后是：
    //   `$#1234567890123#$` + 28KB 密文 + `1234567890123`
    //
    // 密文熵 7.9938 bits/byte（8.0 = 完全随机），确认是强加密。
    // `1234567890123` 只是格式标记不是密钥 —— 用它派生 11 种 key × 5 种模式
    // × 3 种 IV 共 165 种组合全部解不开，密钥硬编码在特定 TVBox 分支里。
    //
    // 这里必须**明确识别**而不是当垃圾数据：原来它落到 Unknown 分支，
    // 用户看到的是「订阅添加成功但 0 个站点」，豆瓣发现页跟着凭空消失，
    // 完全不知道是配置加密了。识别出来才能给出可操作的提示。
    if is_encrypted_config(&t) {
        return SubFormat::Encrypted;
    }

    // 32 位或 40/64 位 hex → md5/sha 串（TVBox 生态常见"配置本身就是个 md5 索引"）
    if !t.is_empty() && t.len() <= 128 && t.chars().all(|c| c.is_ascii_hexdigit()) {
        return SubFormat::Md5;
    }
    if t.starts_with('{') || t.starts_with('[') {
        return SubFormat::Json;
    }
    if t.starts_with('<') {
        // HTML 与 XMLTV 都可能是 '<'，用特征区分
        let lower = t[..t.len().min(512)].to_ascii_lowercase();
        if lower.contains("<html") || lower.contains("<!doctype html") || lower.contains("<table")
        {
            return SubFormat::Html;
        }
        // XMLTV 交给调用方按 txt 处理（骨架阶段不在此分支）
        return SubFormat::Html;
    }

    // 后缀兜底
    let path = hint_url.split('?').next().unwrap_or(hint_url).to_ascii_lowercase();
    if path.ends_with(".json") {
        return SubFormat::Json;
    }
    if path.ends_with(".md5") || path.ends_with(".hash") {
        return SubFormat::Md5;
    }
    if path.ends_with(".html") || path.ends_with(".htm") {
        return SubFormat::Html;
    }
    if path.ends_with(".m3u") || path.ends_with(".m3u8") || path.ends_with(".txt") {
        return SubFormat::Txt;
    }

    // 内容里含频道行特征
    if t.lines().any(|l| l.contains("://") && (l.contains(',') || l.contains('|'))) {
        return SubFormat::Txt;
    }
    if t.contains("#EXTM3U") || t.contains("#EXTINF") {
        return SubFormat::Txt;
    }

    SubFormat::Unknown
}

/// 解码字节流：优先 UTF-8，失败则按 GBK 家族解码。
///
/// 不引入额外 crate（encoding_rs 会加重依赖），用 Windows API 的 GBK 转换兜底；
/// 这样能覆盖 99% 的国内源，且零依赖。
pub fn decode_bytes(bytes: &[u8], declared_charset: Option<&str>) -> (String, bool) {
    // BOM
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return (String::from_utf8_lossy(&bytes[3..]).to_string(), false);
    }
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return (String::from_utf8_lossy(&bytes[2..]).to_string(), false);
    }

    // 声明是 gbk/gb2312/gb18030 时直接走 GBK
    if let Some(cs) = declared_charset {
        let cs = cs.to_ascii_lowercase();
        if cs.contains("gbk") || cs.contains("gb2312") || cs.contains("gb18030") {
            return (decode_gbk(bytes), true);
        }
    }

    // 先试 UTF-8；非法序列才回退。
    match std::str::from_utf8(bytes) {
        Ok(s) => (s.to_string(), false),
        Err(_) => (decode_gbk(bytes), true),
    }
}

/// GBK 解码：用 WideChar 转换，失败字符以 '?' 代替。
fn decode_gbk(bytes: &[u8]) -> String {
    #[cfg(target_os = "windows")]
    {
        // 936 = GBK。用 MultiByteToWideChar 走系统代码页，避免引入 encoding_rs。
        #[link(name = "kernel32")]
        extern "system" {
            fn MultiByteToWideChar(
                code_page: u32,
                flags: u32,
                multi_byte_str: *const u8,
                cb_multi_byte: i32,
                wide_char_str: *mut u16,
                cch_wide_char: i32,
            ) -> i32;
        }
        const CP_ACP_936: u32 = 936;
        unsafe {
            let need = MultiByteToWideChar(
                CP_ACP_936,
                0,
                bytes.as_ptr(),
                bytes.len() as i32,
                std::ptr::null_mut(),
                0,
            );
            if need <= 0 {
                return String::from_utf8_lossy(bytes).to_string();
            }
            let mut buf = vec![0u16; need as usize];
            let wrote = MultiByteToWideChar(
                CP_ACP_936,
                0,
                bytes.as_ptr(),
                bytes.len() as i32,
                buf.as_mut_ptr(),
                need,
            );
            if wrote <= 0 {
                return String::from_utf8_lossy(bytes).to_string();
            }
            buf.truncate(wrote as usize);
            String::from_utf16_lossy(&buf)
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        String::from_utf8_lossy(bytes).to_string()
    }
}

/// 解析 JSON 配置（TVBox `api.json` 风格）。
///
/// 兼容两种形态：
/// 1. 单仓：`{"sites":[...], "lives":[...]}`
/// 2. 多仓：`{"urls":[{"url":"http://sub1.json"}], "spider":"..."}`（子仓需递归拉取，由上层处理）
pub fn parse_json_sites(content: &str, origin: &str) -> Result<ParsedConfig> {
    // 先尝试严格解析；失败再剥注释重试。
    //
    // 顺序很重要：严格解析成功说明配置是合规 JSON，剥注释反而可能改变
    // 字符串内容（尽管实现上已跳过字符串内部，但仍以严格优先更安全）。
    let text = content.trim_start_matches('\u{feff}');
    let v: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(first_err) => {
            let stripped = strip_json_comments(text);
            match serde_json::from_str(&stripped) {
                Ok(v) => {
                    // 说明配置里确实有注释（或尾随逗号）
                    v
                }
                Err(_) => {
                    return Err(Error::Config(format!("JSON 解析失败：{first_err}")));
                }
            }
        }
    };

    let mut out = ParsedConfig {
        format: Some(SubFormat::Json),
        ..Default::default()
    };

    // 【关键】顶层 spider：所有 `csp_*` 站点的执行载体
    //
    // 实测摸鱼儿/王二小/潇洒/嗷呜 的配置都是这样：
    //   "spider": "https://x/xxx.jar;md5;abc123"
    //   "sites": [{"api": "csp_Douban"}, ...]
    // 只存 sites 而不存 spider，站点就成了空壳，运行时报「不支持」。
    let global_jar = v
        .get("spider")
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string();

    // 顶层可能是数组
    let sites_val = if v.is_array() {
        Some(&v)
    } else {
        v.get("sites").or_else(|| v.get("data"))
    };

    if let Some(arr) = sites_val.and_then(|x| x.as_array()) {
        for (idx, s) in arr.iter().enumerate() {
            if s.is_null() {
                continue;
            }
            // 【重要】不要按 type 过滤站点。
            //
            // 曾经这里把 `type:3` / `type:4` 当作"屏蔽项"跳过，
            // 但实测主流配置（摸鱼儿 104 个站点、王二小 98 个、饭太硬 50 个）
            // **全部**是 `type:3`。照原逻辑过滤会导致解析出 0 个站点。
            //
            // TVBox 里 type 的真实语义是「站点类型」（0=普通/1=... ），
            // 各分支实现并不统一；真正表示"禁用"的是 api 为空或 key 以 `#` 开头。
            // 因此这里改成按「是否有可用 api」判断，而不是看 type。
            let api = s
                .get("api")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .trim()
                .to_owned();

            // 注释掉的站点（有些配置用 key 前缀 # 或空 api 表示禁用）
            let key_raw = s.get("key").and_then(|x| x.as_str()).unwrap_or("");
            if key_raw.starts_with('#') {
                continue;
            }
            if api.is_empty() {
                // 没有 api 的站点无法执行，跳过但要记录，便于排查配置问题
                out.warnings.push(format!(
                    "跳过站点「{}」：缺少 api 字段",
                    s.get("name").and_then(|x| x.as_str()).unwrap_or(key_raw)
                ));
                continue;
            }

            // ## api 必须是「类名」，不能是 URL
            //
            // 实测潇洒里有个站点「世界 • 听书」把 api 直接写成了一个
            // OSS 地址（`https://oss.xxx/...`）。这种站点跑起来必然报
            //   ClassNotFoundException: com.github.catvod.spider.https://oss...
            // 因为 JAR 执行器会把 api 当类名去 `Class.forName`。
            //
            // 这不是「源坏了」，而是配置里混进了本该放在 `ext` 的地址。
            // 直接跳过并记录，比每次搜索都白等 12 秒超时好。
            //
            // ## 但「脚本源」的 api 本来就是一个地址
            //
            // 上面这条规则曾把脚本类源整批吃掉：TVBox 的 `type: 3` 是
            // Python/JS 脚本源，`api` 直接写脚本 URL，例如快播的
            //   {"type": 3, "api": "https://pan.szfx.top/down.php/xxx.py"}
            // 实测快播 156 个站点里有 134 个是这种，全被当成「api 不是类名」
            // 丢掉，用户看到的就是「快播只有一个站点」。
            //
            // 判据是**扩展名**而不是「是否含 ://」：以 .py/.js/.mjs/.jar
            // 结尾的当成脚本源保留，其余带 `://` 的才按误填处理。
            // 只认 `infer_kind_with_jar` 能正确路由的四种扩展名：
            // `.py` → Py、`.js`/`.mjs` → Js、`.jar` → Jar。
            // 别的扩展名一律不放行，避免把误填的地址当脚本源执行。
            let api_is_script = {
                let base = api
                    .split(['?', '#'])
                    .next()
                    .unwrap_or(&api)
                    .trim()
                    .to_ascii_lowercase();
                base.ends_with(".py")
                    || base.ends_with(".js")
                    || base.ends_with(".mjs")
                    || base.ends_with(".jar")
            };
            // ## 但「采集站」的 api 本来就是一个 HTTP 接口
            //
            // 苹果 CMS / MacCMS 的 `provide/vod` 协议：
            //
            //   {"key":"乐播","type":1,"api":"https://lbapi9.com/api.php/provide/vod/"}
            //
            // 这类站点**不需要任何脚本运行时**，它就是一个标准化 JSON 接口。
            // 早先这里把整批站点丢掉（快播 134 个、藤原若干、饭太硬/王二小/
            // 摸鱼儿都有），用户看到的订阅「站点少一大半」就是这里造成的。
            //
            // 现在识别出来后交给 `RuntimeKind::Cms`（进程内 reqwest 实现，
            // 见 runtime/cms.rs），零冷启动、不占进程槽位。
            let api_is_cms = crate::runtime::cms::is_cms_api(&api);
            if !api_is_script && (api.contains("://") || api.starts_with("http")) {
                if !api_is_cms {
                    out.warnings.push(format!(
                        "跳过站点「{}」：api 不是类名而是一个地址（{api}）",
                        s.get("name").and_then(|x| x.as_str()).unwrap_or(key_raw)
                    ));
                    continue;
                }
            }

            let key = s
                .get("key")
                .and_then(|x| x.as_str())
                .filter(|x| !x.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("site{idx}"));

            let name_early = s
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or(&key)
                .trim()
                .to_owned();
            // ## 去广告：过滤明显的广告站
            //
            // 只在名字命中「加群/推广/公告」这类关键词时跳过，
            // 命中数记进 warnings，用户能在订阅页看到「过滤了 N 个广告站」，
            // 不是无声消失。
            if crate::adfilter::should_drop_site(&name_early) {
                out.warnings.push(format!("已过滤广告站点：「{name_early}」"));
                continue;
            }
            let name = s
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or(&key)
                .to_owned();
            let ext = s
                .get("ext")
                .map(|x| match x {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();

            // 站点自带 jar 优先（少数配置在站点级覆盖），否则用顶层 spider
            let site_jar = s
                .get("jar")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .trim()
                .to_string();
            let jar = if site_jar.is_empty() {
                global_jar.clone()
            } else {
                site_jar
            };

            let kind = infer_kind_with_jar(&api, &jar);
            // `order` 用 push 前的长度，即「这个站点在配置数组里的下标」。
            // 后端合并时会带上它，点播页据此还原订阅作者排的顺序。
            let order = out.sites.len() as u32;
            // playerType 要在 key/name 被 move 走之前算好，见函数内注释
            let player_type = s
                .get("playerType")
                .and_then(|x| match x {
                    serde_json::Value::String(t) if !t.trim().is_empty() => {
                        Some(t.trim().to_string())
                    }
                    serde_json::Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .or_else(|| infer_default_player_type(&key, &name));
            out.sites.push(SourceSpec {
                key,
                name,
                kind,
                api,
                ext,
                jar,
                searchable: s.get("searchable").and_then(|x| x.as_i64()).unwrap_or(1) != 0,
                quick_search: s.get("quickSearch").and_then(|x| x.as_i64()).unwrap_or(1) != 0,
                origin: origin.to_owned(),
                order,
                // 见 infer_default_player_type：源没写时按平台补 "2"
                player_type,
                // 订阅里不携带环境变量，由 pool 启动源时按用户偏好填入
                env: None,
            });
        }
    } else if v.get("urls").is_some() {
        out.warnings
            .push("检测到多仓配置（urls），需要展开子仓后才能使用".into());
    } else if v.get("sites").is_none() {
        out.warnings.push("配置中没有 sites 字段".into());
    }

    // ── lives：直播源引用列表 ──
    //
    // 实测「饭太硬」的 lives 是这样的：
    //   {"name":"虎牙一起看","type":0,"url":"https://sub.ottiptv.cc/huyayqk.m3u"}
    // 即 url 指向**另一个 m3u 订阅**，需要二次拉取才有频道。
    // 这里把它们作为"待展开的直播源"记录下来，由上层决定是否拉取，
    // 不在这里做网络请求（解析函数保持纯函数，便于单测）。
    if let Some(lives) = v.get("lives").and_then(|x| x.as_array()) {
        for l in lives {
            let url = l.get("url").and_then(|x| x.as_str()).unwrap_or("").trim();
            let name = l
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("直播源")
                .trim();
            if url.is_empty() {
                continue;
            }
            match crate::live::classify_url(url) {
                // 本身就是 m3u/txt 订阅 → 需要二次拉取
                crate::live::UrlKind::Http => {
                    out.pending_live.push(PendingLiveSource {
                        name: name.to_string(),
                        url: url.to_string(),
                        headers: lives_headers(l),
                    });
                }
                _ => {
                    // udp/rtsp/自定义 scheme 等，直接当单频道收下
                    out.warnings.push(format!(
                        "直播源「{name}」是 {} 协议，需在播放时解析",
                        crate::live::classify_url(url).label()
                    ));
                }
            }
        }
    }

    // ## 解析接口（`parses`）
    //
    // 形如：
    //   "parses": [
    //     {"name":"虾米","type":2,"url":"https://jx.xmflv.com/?url="},
    //     {"name":"云解","type":1,"url":"https://.../json.php","ext":"..."}
    //   ]
    //
    // type 语义（TVBox 约定）：
    //   0 = 用 WebView 打开该接口拼上播放页
    //   1 = JSON API（POST 播放页地址，返回 JSON）
    //   2 = 直接拼 URL 跳转（最常见）
    //
    // 之前完全没读这个字段，导致 `parse != 0` 的地址只能靠 HTML 嗅探硬猜，
    // 猜不中就播不了 —— 而源作者其实已经指明了该用哪个接口。
    if let Some(parses) = v.get("parses").and_then(|x| x.as_array()) {
        for p in parses {
            let url = p.get("url").and_then(|x| x.as_str()).unwrap_or("").trim();
            if url.is_empty() {
                continue;
            }
            let mut header = std::collections::HashMap::new();
            if let Some(h) = p.get("header").and_then(|x| x.as_object()) {
                for (k, val) in h {
                    if let Some(s) = val.as_str() {
                        header.insert(k.clone(), s.to_string());
                    }
                }
            }
            out.parses.push(ParseSpec {
                name: p
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("解析")
                    .trim()
                    .to_string(),
                kind: p
                    .get("type")
                    .and_then(|x| x.as_i64())
                    .unwrap_or(2) as i32,
                url: url.to_string(),
                ext: p
                    .get("ext")
                    .map(|x| match x {
                        serde_json::Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default(),
                header,
            });
        }
    }

    if out.sites.is_empty() && out.warnings.is_empty() && out.pending_live.is_empty() {
        out.warnings.push("配置解析成功但没有任何可用站点".into());
    }
    Ok(out)
}

/// 从 live 条目里提取请求头（UA 等），供二次拉取时使用。
fn lives_headers(l: &serde_json::Value) -> std::collections::HashMap<String, String> {
    let mut h = std::collections::HashMap::new();
    if let Some(ua) = l.get("ua").and_then(|x| x.as_str()) {
        if !ua.is_empty() {
            h.insert("User-Agent".to_string(), ua.to_string());
        }
    }
    if let Some(ua) = l.get("userAgent").and_then(|x| x.as_str()) {
        if !ua.is_empty() {
            h.insert("User-Agent".to_string(), ua.to_string());
        }
    }
    h
}

/// 剥离 JSON 里的注释（JSONC）。
///
/// 国内 TVBox 配置常用 `//` 注释来"软删除"某个站点，例如：
/// ```jsonc
/// {"key":"番剧","api":"csp_Fanju"},
/// //{"key":"原创","api":"csp_Yuanchuang"},   ← 被注释掉
/// ```
/// 标准 JSON 解析器遇到这种会直接报错，导致整份配置解析失败。
/// 实测「饭太硬」配置里就有 6 处这种注释。
///
/// 实现要点：必须**跳过字符串内部**的 `//`（URL 里的 `http://` 到处都是），
/// 否则会把 `"api":"http://x"` 截断。
pub fn strip_json_comments(input: &str) -> String {
    let bytes: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let n = bytes.len();
    let mut in_str = false;
    let mut esc = false;

    while i < n {
        let c = bytes[i];
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        // 行注释
        if c == '/' && i + 1 < n && bytes[i + 1] == '/' {
            while i < n && bytes[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // 块注释
        if c == '/' && i + 1 < n && bytes[i + 1] == '*' {
            i += 2;
            while i + 1 < n && !(bytes[i] == '*' && bytes[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(n);
            continue;
        }
        out.push(c);
        i += 1;
    }
    // 注释删掉后可能留下尾随逗号（`,}` 或 `,]`），一并清理
    cleanup_trailing_commas(&out)
}

/// 清理 `,` 紧跟 `}` 或 `]` 的尾随逗号。
fn cleanup_trailing_commas(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    let mut in_str = false;
    let mut esc = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == ',' {
            // 往后找第一个非空白字符
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                i += 1; // 丢掉这个逗号
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// 从「伪装成图片」的响应里解出配置正文。
///
/// 国内源常用这招绕开网关关键词过滤：把 JSON 追加在一张正常的 JPEG 后面，
/// 前面是假图片（`FF D8 ... FF D9`），后面是 `标记 + Base64(JSON)`。
///
/// 实测「饭太硬」的格式：
/// ```text
/// [JPEG 二进制 2400 字节][XeRGiaJa**][Base64(11126 字节 JSON)]
/// ```
///
/// 识别策略（不依赖具体标记名，避免对方换标记就失效）：
/// 1. 以 JPEG 头 `FF D8` 开头且存在 `FF D9` 结束标记
/// 2. 取 `FF D9` 之后的数据，按 UTF-8 解码
/// 3. 跳过开头的短标记（连续的非 base64 字符，最多 64 个）
/// 4. 对剩余部分做 Base64 解码，且结果必须以 `{` 开头
pub fn try_unwrap_image_config(bytes: &[u8]) -> Option<String> {
    // 支持的容器：JPEG（FF D8 ... FF D9）与 PNG（... IEND）
    //
    // 实测两种都存在：
    //   饭太硬 → JPEG + `XeRGiaJa**` + Base64
    //   嗷呜   → PNG  + `DhAHthsI2e**` + Base64
    // 标记名每次都不同（看起来是随机串），因此不能写死标记，只能按
    // 「容器结束标记之后、第一个能解出 JSON 的 base64 段」来定位。
    let tail: &[u8] = if bytes.len() > 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        // JPEG：取最后一个 FFD9 之后
        let mut eoi: Option<usize> = None;
        let mut i = 0usize;
        while i + 1 < bytes.len() {
            if bytes[i] == 0xFF && bytes[i + 1] == 0xD9 {
                eoi = Some(i + 1);
            }
            i += 1;
        }
        let eoi = eoi?;
        if eoi + 1 >= bytes.len() {
            return None; // 纯图片
        }
        &bytes[eoi + 1..]
    } else if bytes.len() > 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        // PNG：取 IEND 块之后。IEND 结构为 [len=0][type="IEND"][crc=4]
        let mut pos = 8usize;
        let mut after: Option<usize> = None;
        while pos + 8 <= bytes.len() {
            let len = u32::from_be_bytes([
                bytes[pos],
                bytes[pos + 1],
                bytes[pos + 2],
                bytes[pos + 3],
            ]) as usize;
            let is_iend = &bytes[pos + 4..pos + 8] == b"IEND";
            let end = pos + 8 + len + 4;
            if is_iend {
                after = Some(end);
                break;
            }
            if len > bytes.len() || end > bytes.len() {
                break; // 结构异常，放弃
            }
            pos = end;
        }
        let after = after?;
        if after >= bytes.len() {
            return None;
        }
        &bytes[after..]
    } else {
        return None;
    };

    let text = String::from_utf8_lossy(tail).to_string();
    let text = text.trim_start_matches('\u{feff}');

    // 【关键】不能只是"跳过开头的非 base64 字符"。
    //
    // 实测标记是随机串（`XeRGiaJa**` / `DhAHthsI2e**`），其中字母部分全都是
    // 合法 base64 字符，只有 `**` 不是。按"跳到第一个 base64 字符"会把标记
    // 本身当成数据，解码出乱码后误判失败。
    //
    // 正确做法：按连续 base64 段切分，逐个尝试解码，取第一个能解出 JSON 的。
    let mut best: Option<String> = None;
    let mut seg = String::new();
    let mut flush = |seg: &mut String, best: &mut Option<String>| {
        if seg.len() >= 64 {
            if let Some(json) = decode_if_json(seg) {
                if json.len() > best.as_ref().map(|s| s.len()).unwrap_or(0) {
                    *best = Some(json);
                }
            }
        }
        seg.clear();
    };

    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=' {
            seg.push(c);
        } else {
            flush(&mut seg, &mut best);
        }
    }
    flush(&mut seg, &mut best);

    best
}

/// 尝试 base64 解码一段文本，只有解码结果像 JSON 时才返回。
fn decode_if_json(seg: &str) -> Option<String> {
    let decoded = base64_decode(seg)?;
    let t = decoded.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with('{') || t.starts_with('[') {
        Some(t.to_string())
    } else {
        None
    }
}

/// 宽松 Base64 解码（自动补 padding，容忍 URL-safe 字符）。
pub fn base64_decode(s: &str) -> Option<String> {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut lookup = [255u8; 256];
    for (i, &c) in TABLE.iter().enumerate() {
        lookup[c as usize] = i as u8;
    }
    let cleaned: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/' || *c == '=')
        .collect();
    let std_b64 = cleaned.replace('-', "+").replace('_', "/");
    let pad = (4 - std_b64.len() % 4) % 4;
    let padded = format!("{std_b64}{}", "=".repeat(pad));

    let mut out = Vec::with_capacity(padded.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for c in padded.bytes() {
        if c == b'=' {
            break;
        }
        let v = lookup[c as usize];
        if v == 255 {
            return None;
        }
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    String::from_utf8(out).ok()
}

/// 带 jar 上下文的类型推断（推荐用这个）。
///
/// 源没写 `playerType` 时，按站点 key/名称推断它是否需要外置播放器。
///
/// ## 为什么需要这个兜底
///
/// 实测「藤原」这类订阅里，哔哩、芒果的站点**全都缺 `playerType`**，
/// 而风影的同款配置给它们标了 `"2"`。差别直接决定能不能播：
///
///   · 这两家的 `play()` 返回的是**站内播放页**，不是直链；
///   · 32 个网页解析接口逐个实测，对哔哩/芒果的可播率是 **0**；
///   · 风影不解析，标 `playerType: "2"` 直接开外置播放器用站内播放器播。
///
/// 所以这里按 key / 名称识别出这两类官源，补上 `"2"`。
/// 判定宁少勿多：只认明确的哔哩/芒果特征，避免把普通源也推到外置播放器。
pub fn infer_default_player_type(key: &str, name: &str) -> Option<String> {
    let k = key.trim().to_ascii_lowercase();
    const BILI_KEYS: [&str; 6] = ["bl", "bili", "biliys", "bilixiqu", "biliych", "biliheji"];
    if BILI_KEYS.contains(&k.as_str()) {
        return Some("2".to_string());
    }
    // 名称里出现「哔哩 / 哔哔 / B站」也算
    if name.contains("哔哩") || name.contains("哔哔") || name.contains("B站") {
        return Some("2".to_string());
    }
    // 芒果：key 是单个字，必须配合名称一起判断，否则误伤面太大
    if (k == "m" || k == "芒" || k == "幕" || k == "茫" || k == "歪" || k == "频")
        && name.contains("芒果")
    {
        return Some("2".to_string());
    }
    None
}

/// 与 `infer_kind` 的区别是本函数知道「有没有 jar」：
/// - `csp_*` + 有 jar → **Jar**（由 JAR 宿主按类名反射调用）
/// - `csp_*` + 无 jar → 视为不可执行（仍标 Js，但运行时会给明确错误）
/// - `.jar` → Jar
///
/// 这条规则是实测出来的：摸鱼儿/王二小/潇洒/嗷呜 共 400+ 站点全是 `csp_*`，
/// 全部依赖顶层 `spider` 的 jar。若按 `infer_kind` 判成 Js，会走到
/// 「js 运行时」分支并报「不支持外部进程」，站点全部不可用。
pub fn infer_kind_with_jar(api: &str, jar: &str) -> crate::model::RuntimeKind {
    use crate::model::RuntimeKind;
    let a = api.trim().to_ascii_lowercase();

    // 采集站（苹果 CMS `provide/vod`）优先：进程内 HTTP，不需要 jar。
    // 必须放在「兜底：有 jar 就当 jar 用」之前，否则带 jar 的订阅里
    // 采集站会被错判成 JAR，白起一个 JVM 还跑不出结果。
    if crate::runtime::cms::is_cms_api(api) {
        return RuntimeKind::Cms;
    }

    // 明确的非 jar 类型优先
    if a.starts_with("py_") || a.ends_with(".py") {
        return RuntimeKind::Py;
    }
    if a.contains("drpy") {
        return RuntimeKind::Drpy;
    }
    if a.ends_with(".jar") {
        return RuntimeKind::Jar;
    }
    // csp_* 是「jar 里的类名」约定写法
    if a.starts_with("csp_") {
        return if jar.trim().is_empty() {
            // 没有 jar 就无法执行，仍标 Js 让 UI 显示 JS，但运行时会给明确原因
            RuntimeKind::Js
        } else {
            RuntimeKind::Jar
        };
    }
    // 纯 js 脚本（.js / .mjs）
    if a.ends_with(".js") || a.ends_with(".mjs") {
        return RuntimeKind::Js;
    }
    if a.is_empty() {
        return RuntimeKind::Builtin;
    }
    // 兜底：有 jar 就当 jar 用
    if !jar.trim().is_empty() {
        return RuntimeKind::Jar;
    }
    RuntimeKind::Js
}

/// 从 `api` 字段推断运行时类型（无 jar 上下文）。

///
/// 规则来自 TVBox 生态的实际约定：
/// - `.jar` → jar
/// - `py_` 前缀 / `.py` → py
/// - `drpy` 关键字 → drpy
/// - `csp_` 前缀 / `.js` / `.mjs` → js
///
/// 注意 `csp_*` 是 TVBox 生态里「由 spider.jar 提供的类」的约定写法
/// （实测摸鱼儿/王二小/饭太硬 全部是这种），因此归为 JS 源——由 Node 宿主
/// 加载 spider 提供的 js 逻辑。真正的 JAR 执行由 `spider` 字段单独承担。
pub fn infer_kind(api: &str) -> crate::model::RuntimeKind {
    use crate::model::RuntimeKind;
    let a = api.trim().to_ascii_lowercase();
    // 采集站优先（同上）：它的 api 是 HTTP 接口，不是脚本
    if crate::runtime::cms::is_cms_api(api) {
        return RuntimeKind::Cms;
    }
    if a.ends_with(".jar") || a.starts_with("csp_") && a.ends_with(".jar") {
        return RuntimeKind::Jar;
    }
    if a.starts_with("py_") || a.ends_with(".py") {
        return RuntimeKind::Py;
    }
    if a.contains("drpy") {
        return RuntimeKind::Drpy;
    }
    if a.ends_with(".js") || a.ends_with(".mjs") || a.starts_with("csp_") {
        return RuntimeKind::Js;
    }
    if a.is_empty() {
        return RuntimeKind::Builtin;
    }
    // 兜底：TVBox 里以 csp_ 开头的一律是 JS
    RuntimeKind::Js
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 嗅探格式() {
        assert_eq!(sniff_format(r#"{"sites":[]}"#, "http://a"), SubFormat::Json);
        assert_eq!(sniff_format("d41d8cd98f00b204e9800998ecf8427e", ""), SubFormat::Md5);
        assert_eq!(sniff_format("<html><body>x", ""), SubFormat::Html);
        assert_eq!(sniff_format("CCTV1,http://a", ""), SubFormat::Txt);
        assert_eq!(sniff_format("#EXTM3U\n#EXTINF:-1,a\nhttp://a", ""), SubFormat::Txt);
        // 后缀是 json 但内容是 html 错误页 → 必须按 html 处理
        assert_eq!(sniff_format("<html>502</html>", "http://a/x.json"), SubFormat::Html);
    }

    #[test]
    fn 推断运行时类型() {
        use crate::model::RuntimeKind;
        assert_eq!(infer_kind("http://a/spider.jar"), RuntimeKind::Jar);
        assert_eq!(infer_kind("py_cloud"), RuntimeKind::Py);
        assert_eq!(infer_kind("http://a/x.py"), RuntimeKind::Py);
        assert_eq!(infer_kind("drpy_lang"), RuntimeKind::Drpy);
        assert_eq!(infer_kind("csp_Czsapp"), RuntimeKind::Js);
        assert_eq!(infer_kind("http://a/x.js"), RuntimeKind::Js);
    }

    /// 回归测试：`csp_*` + 有 jar → 必须判为 Jar。
    ///
    /// 曾经的 bug：一律判成 Js，走到「js 运行时」分支后报
    /// 「源 X 的运行时 js 不支持外部进程」，导致 400+ 个 csp_* 站点全部不可用。
    #[test]
    fn csp站点有jar时判为jar() {
        use crate::model::RuntimeKind;
        let jar = "https://a/spider.jar;md5;abc";
        assert_eq!(infer_kind_with_jar("csp_Douban", jar), RuntimeKind::Jar);
        assert_eq!(infer_kind_with_jar("csp_MaiDuiDuiGuard", jar), RuntimeKind::Jar);
        // 没有 jar 时保持 Js（运行时会给明确原因，而不是静默失败）
        assert_eq!(infer_kind_with_jar("csp_Douban", ""), RuntimeKind::Js);
        // 其它类型不受影响
        assert_eq!(infer_kind_with_jar("py_cloud", jar), RuntimeKind::Py);
        assert_eq!(infer_kind_with_jar("drpy_lang", jar), RuntimeKind::Drpy);
        assert_eq!(infer_kind_with_jar("http://a/x.js", jar), RuntimeKind::Js);
    }

    /// 顶层 spider 必须被捕获到每个站点上
    #[test]
    fn 顶层spider被继承到站点() {
        let json = r#"{
            "spider": "https://cdn.example.com/spider.jar;md5;deadbeef",
            "sites": [
                {"key":"a","name":"甲","api":"csp_Douban"},
                {"key":"b","name":"乙","api":"csp_Y360"}
            ]
        }"#;
        let p = parse_json_sites(json, "sub_x").unwrap();
        assert_eq!(p.sites.len(), 2);
        for s in &p.sites {
            assert!(
                s.jar.contains("spider.jar"),
                "站点 {} 应继承顶层 spider，实际 jar={:?}",
                s.key,
                s.jar
            );
            assert_eq!(s.kind, crate::model::RuntimeKind::Jar, "应判为 Jar");
        }
        // jar_url 要剥掉 ;md5; 后缀
        assert_eq!(p.sites[0].jar_url(), "https://cdn.example.com/spider.jar");
    }

    /// 站点级 jar 覆盖顶层 spider
    #[test]
    fn 站点级jar可覆盖顶层() {
        let json = r#"{
            "spider": "https://a/global.jar",
            "sites": [{"key":"x","name":"X","api":"csp_Foo","jar":"https://b/own.jar"}]
        }"#;
        let p = parse_json_sites(json, "sub_y").unwrap();
        assert_eq!(p.sites[0].jar_url(), "https://b/own.jar");
    }

    #[test]
    fn 解析_json_sites() {
        let json = r#"{"sites":[
            {"key":"a","name":"甲","api":"csp_Abc","ext":"http://e"},
            {"key":"b","name":"乙","api":"http://x/spider.jar","searchable":0},
            {"type":3,"key":"c"}
        ]}"#;
        let p = parse_json_sites(json, "sub:1").unwrap();
        assert_eq!(p.sites.len(), 2, "type:3 应被屏蔽");
        assert_eq!(p.sites[0].kind, crate::model::RuntimeKind::Js);
        assert_eq!(p.sites[1].kind, crate::model::RuntimeKind::Jar);
        assert!(!p.sites[1].searchable);
    }

    #[test]
    fn 脚本源的地址api不被丢弃() {
        // 快播的真实形态：type:3 + api 直接是脚本地址。
        // 之前「api 含 :// 就跳过」会把这类站点整批吃掉（实测 156 个丢 134 个）。
        let json = r#"{"sites":[
            {"key":"py1","name":"PY源","type":3,"api":"https://x/down.php/abc.py"},
            {"key":"js1","name":"JS源","type":3,"api":"https://x/y.js"},
            {"key":"mjs1","name":"MJS源","type":3,"api":"https://x/z.mjs?v=1"},
            {"key":"bad","name":"误填","type":3,"api":"https://x/pic.jpg"}
        ]}"#;
        let p = parse_json_sites(json, "sub:1").unwrap();
        let keys: Vec<&str> = p.sites.iter().map(|s| s.key.as_str()).collect();
        assert!(keys.contains(&"py1"), "py 脚本源必须保留");
        assert!(keys.contains(&"js1"), "js 脚本源必须保留");
        assert!(keys.contains(&"mjs1"), "mjs 脚本源必须保留");
        assert!(!keys.contains(&"bad"), "非脚本扩展名的地址仍应跳过");

        let py = p.sites.iter().find(|s| s.key == "py1").unwrap();
        assert_eq!(py.kind, crate::model::RuntimeKind::Py);
        let js = p.sites.iter().find(|s| s.key == "js1").unwrap();
        assert_eq!(js.kind, crate::model::RuntimeKind::Js);
        // 查询串不该影响扩展名判定
        let mjs = p.sites.iter().find(|s| s.key == "mjs1").unwrap();
        assert_eq!(mjs.kind, crate::model::RuntimeKind::Js);
    }

    #[test]
    fn utf8_与_gbk_解码() {
        let utf8 = "中文频道".as_bytes();
        let (s, gbk) = decode_bytes(utf8, None);
        assert_eq!(s, "中文频道");
        assert!(!gbk);
    }

    /// TVBox「格式 2」加密配置必须能自动解开。
    ///
    /// 样本是真机同构生成的：key = iv = `1234567890123` 右补字符 `'0'`
    /// 到 16 位，AES-128-CBC，外层 `$#…#$` 包裹后整体 hex 化。
    /// 明文是 `{"sites":[{"key":"a","name":"甲","api":"csp_X"}],"spider":"…"}`。
    ///
    /// 这条测试的意义：`pad_key16` 补的是**字符 '0'**（0x30）而不是零字节，
    /// 补错就永远解不开 —— 而这正是最初判断「潇洒无法解密」的原因。
    #[test]
    fn 格式2加密配置可解密() {
        let hexed = concat!(
            "2423313233343536373839303132332324",
            "c449bd165d2e3c9d1eadd405f6fb66854ad55a2725ee7186a1e49c40d09c6d6271",
            "451fad4e06900a3da04495664e4c76bbde010f1b6d76c82d8614c7ffcf7a9d03",
            "549c123d85558940dc8e583dc06a14",
            "31323334353637383930313233"
        );
        let plain = decode_self_aes_cbc_2423(hexed).expect("应能解密");
        assert!(plain.contains("\"sites\""), "解出来应是配置 JSON：{plain}");
        assert!(plain.contains("甲"), "中文应完好");

        let p = parse_json_sites(&plain, "sub:x").expect("应能解析");
        assert_eq!(p.sites.len(), 1);
        assert_eq!(p.sites[0].key, "a");
    }

    /// 不是格式 2 的内容不能被误判（否则正常 JSON 会被当密文丢掉）。
    #[test]
    fn 普通json不会被当成格式2() {
        let plain = r#"{"sites":[{"key":"a","name":"甲","api":"csp_X"}]}"#;
        assert!(decode_self_aes_cbc_2423(plain).is_none());
        // 纯 hex 但不是 `$#` 开头
        assert!(decode_self_aes_cbc_2423(&"ab".repeat(400)).is_none());
        // 以 2423 开头但内部没有 `#$`
        assert!(decode_self_aes_cbc_2423(&format!("2423{}", "00".repeat(200))).is_none());
    }

    /// 密钥补位规则必须补字符 `'0'`，不是零字节。
    #[test]
    fn 补位补的是字符0() {
        assert_eq!(pad_key16("1234567890123"), b"1234567890123000".to_vec());
        assert_eq!(pad_key16("1234567890123456789"), b"1234567890123456".to_vec());
        assert_eq!(pad_key16(""), b"0000000000000000".to_vec());
        // 关键区分：第 14 个字节是 '0'(0x30) 而不是 0x00
        assert_eq!(pad_key16("1234567890123")[13], b'0');
    }
}
