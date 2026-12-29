// localmedia.rs — 本地视频：文件扫描 + 格式识别 + 播放地址转换
//
// ## 支持哪些格式
//
// 两条播放通道，能放的格式完全不同：
//
// | 通道 | 能力 |
// |---|---|
// | 内置 <video>（WebView2/Chromium） | mp4 / webm / mkv(部分) / mov(部分) / m4v / ogv |
// | mpv | 几乎全部容器与编码，包括 rmvb / avi / flv / wmv / ts / m2ts / iso |
//
// 所以策略是：**默认交给 mpv**（兼容性最好），只有明确是
// Chromium 原生支持的格式才推荐内置。用户在设置里可以强制指定。
//
// ## 为什么用 file:// 而不是读进内存
//
// 视频动辄几 GB，读进内存再喂给播放器不现实。WebView2 和 mpv
// 都能直接读 file:// 路径，零拷贝。

use std::path::{Path, PathBuf};

/// 一个本地媒体文件
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalMedia {
    /// 完整路径（file:// 形式在播放时再拼）
    pub path: String,
    /// 文件名（不含目录）
    pub name: String,
    /// 扩展名（小写，不含点）
    pub ext: String,
    /// 文件大小（字节）
    pub size: u64,
    /// 是否 Chromium 能原生播放（决定默认用哪个内核）
    pub native_playable: bool,
}

/// Chromium（WebView2）能原生解码的容器。
///
/// 注意：即使扩展名在这里，**编码**仍可能不支持
/// （如 mkv 里封 H.265 + DTS 音轨）。所以这只是「优先试内置」，
/// 放不出来时播放页会自动提示切 mpv。
const NATIVE_EXTS: &[&str] = &[
    "mp4", "m4v", "webm", "ogv", "ogg", "mov", "mp3", "m4a", "aac", "flac", "wav", "opus",
];

/// mpv 能播放的视频/音频扩展名（几乎涵盖所有常见格式）
const MPV_EXTS: &[&str] = &[
    // 常见视频容器
    "mp4", "m4v", "mkv", "webm", "avi", "mov", "flv", "f4v", "wmv", "asf", "rmvb", "rm", "3gp",
    "mpg", "mpeg", "m2v", "ts", "m2ts", "mts", "vob", "ogv", "ogm", "divx", "xvid", "mxf",
    // 光盘镜像 / 播放列表
    "iso", "m3u", "m3u8", "pls", "cue",
    // 音频
    "mp3", "m4a", "aac", "flac", "wav", "wma", "ape", "alac", "opus", "ogg", "ac3", "dts",
];

/// 是否为可导入的媒体文件（供文件对话框过滤用）
pub fn is_media_ext(ext: &str) -> bool {
    let e = ext.to_lowercase();
    MPV_EXTS.contains(&e.as_str())
}

/// 从路径列表构建媒体信息。非媒体文件会被跳过。
pub fn build_media_list(paths: Vec<String>) -> Vec<LocalMedia> {
    let mut out = Vec::new();
    for p in paths {
        let pb = PathBuf::from(&p);
        let ext = pb
            .extension()
            .map(|x| x.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !is_media_ext(&ext) {
            continue;
        }
        // 元数据读取失败（文件被删、权限不足）时给 0，不因此丢弃条目
        let size = std::fs::metadata(&pb).map(|m| m.len()).unwrap_or(0);
        let name = pb
            .file_name()
            .map(|x| x.to_string_lossy().to_string())
            .unwrap_or_else(|| p.clone());
        out.push(LocalMedia {
            path: p,
            name,
            ext: ext.clone(),
            size,
            native_playable: NATIVE_EXTS.contains(&ext.as_str()),
        });
    }
    // 按文件名自然排序，让「第1集/第2集/第10集」顺序正确
    out.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    out
}

/// 扫描一个目录（**不递归**，避免用户误选整个磁盘时卡死）
pub fn scan_dir(dir: &str) -> Vec<LocalMedia> {
    let p = Path::new(dir);
    let Ok(rd) = std::fs::read_dir(p) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for e in rd.flatten() {
        let path = e.path();
        if path.is_file() {
            if let Some(s) = path.to_str() {
                paths.push(s.to_string());
            }
        }
    }
    build_media_list(paths)
}

/// 把本地路径转成播放器可用的 URL。
///
/// Windows 路径形如 `D:\影片\a b.mkv`，直接塞进 URL 会有两个问题：
/// 1. 反斜杠不是合法 URL 字符 → 统一换成正斜杠
/// 2. 空格、中文、`#`、`?` 会被当作 URL 语法 → 必须百分号编码
///
/// 编码后形如 `file:///D:/%E5%BD%B1%E7%89%87/a%20b.mkv`，
/// WebView2 和 mpv 都能正确读取。
pub fn to_file_url(path: &str) -> String {
    let p = path.replace('\\', "/");
    let with_slash = if p.starts_with('/') {
        p
    } else {
        format!("/{p}")
    };
    let mut out = String::from("file://");
    for (i, byte) in with_slash.bytes().enumerate() {
        match byte {
            // RFC 3986 unreserved + 路径分隔符
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char)
            }
            // ## 盘符后的冒号必须保留
            //
            // `D:/x` 编码成 `file:///D%3A/x` 是**非法**的 file URL：
            // 解析器会把它当成一个名叫「D:」的普通目录段，而不是盘符，
            // 于是 `file:///D%3A/影片/a.mkv` 在 WebView 里加载失败。
            // RFC 8089 规定盘符冒号原样保留，所以这里只放行
            // 「紧跟单个字母之后的那个冒号」。
            b':' if i == 2 && with_slash.as_bytes().get(1).is_some_and(|b| b.is_ascii_alphabetic()) => {
                out.push(':')
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// 自然排序：数字段按数值比较，避免 "第10集" 排在 "第2集" 前面。
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut ia, mut ib) = (0usize, 0usize);
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    while ia < ab.len() && ib < bb.len() {
        if ab[ia].is_ascii_digit() && bb[ib].is_ascii_digit() {
            // 各取一段连续数字，按数值比
            let sa = ia;
            while ia < ab.len() && ab[ia].is_ascii_digit() {
                ia += 1;
            }
            let sb = ib;
            while ib < bb.len() && bb[ib].is_ascii_digit() {
                ib += 1;
            }
            let na: u64 = a[sa..ia].parse().unwrap_or(0);
            let nb: u64 = b[sb..ib].parse().unwrap_or(0);
            if na != nb {
                return na.cmp(&nb);
            }
        } else {
            let ca = ab[ia].to_ascii_lowercase();
            let cb = bb[ib].to_ascii_lowercase();
            if ca != cb {
                return ca.cmp(&cb);
            }
            ia += 1;
            ib += 1;
        }
    }
    ab.len().cmp(&bb.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 文件地址正确编码() {
        let u = to_file_url(r"D:\影片\a b.mkv");
        assert!(u.starts_with("file:///D:/"));
        assert!(u.contains("%20"), "空格应编码：{u}");
        assert!(!u.contains('\\'), "不应残留反斜杠：{u}");
    }

    #[test]
    fn 中文路径不丢失() {
        let u = to_file_url(r"D:\电影\测试.mp4");
        // 中文必须变成百分号编码而不是被丢弃
        assert!(u.contains('%'), "中文应被编码：{u}");
        assert!(u.ends_with(".mp4"));
    }

    #[test]
    fn 自然排序() {
        let mut v = vec!["第10集.mp4".to_string(), "第2集.mp4".to_string(), "第1集.mp4".to_string()];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v[0], "第1集.mp4");
        assert_eq!(v[1], "第2集.mp4");
        assert_eq!(v[2], "第10集.mp4");
    }

    #[test]
    fn 非媒体被过滤() {
        let out = build_media_list(vec!["a.txt".into(), "b.mp4".into(), "c.jpg".into()]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].ext, "mp4");
    }

    #[test]
    fn 识别原生可播() {
        let out = build_media_list(vec!["a.mp4".into(), "b.mkv".into(), "c.rmvb".into()]);
        let mp4 = out.iter().find(|x| x.ext == "mp4").unwrap();
        let mkv = out.iter().find(|x| x.ext == "mkv").unwrap();
        assert!(mp4.native_playable);
        // mkv 常含 H.265/DTS，内置放不了，走 mpv
        assert!(!mkv.native_playable);
    }
}

// ───────────────────────── 播放列表持久化 ─────────────────────────
//
// 原来「本地视频」的列表只存在前端组件 state 里：进入播放页或返回其他页面时
// 组件卸载，列表随之清空；下次进来又要重新选文件。这里把用户导入过的路径
// 持久化到 data/config/local_playlist.json（只存路径，不复制文件），
// 每次进入页面时重新解析成 LocalMedia（文件大小、是否可内置播放等以磁盘为准）。

/// 播放列表文件路径（位于 config 目录下，与订阅配置同级）。
pub fn playlist_path(config_root: &Path) -> PathBuf {
    config_root.join("local_playlist.json")
}

/// 读取保存的本地视频路径列表（去重、去空白；文件缺失或损坏时按空处理）。
pub fn load_playlist(path: &Path) -> Vec<String> {
    let Ok(s) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let s = s.trim_start_matches('\u{feff}');
    match serde_json::from_str::<Vec<String>>(s) {
        Ok(v) => {
            let mut out: Vec<String> = Vec::new();
            for x in v {
                let x = x.trim().to_string();
                if !x.is_empty() && !out.contains(&x) {
                    out.push(x);
                }
            }
            out
        }
        Err(e) => {
            eprintln!("[local] local_playlist.json 解析失败：{e}");
            Vec::new()
        }
    }
}

/// 原子写入播放列表（先写临时文件再 rename）。
pub fn save_playlist(path: &Path, paths: &[String]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_vec_pretty(paths).unwrap_or_else(|_| b"[]".to_vec());
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)
}

/// 把保存的路径解析成可播放条目：仍存在且扩展名合法的文件保留，已删除的跳过。
pub fn resolve_saved(paths: &[String]) -> Vec<LocalMedia> {
    let existing: Vec<String> = paths
        .iter()
        .filter(|p| Path::new(p.as_str()).is_file())
        .cloned()
        .collect();
    build_media_list(existing)
}

#[cfg(test)]
mod playlist_tests {
    use super::*;

    #[test]
    fn 播放列表读写去重并跳过已删除文件() {
        let dir = std::env::temp_dir().join(format!("muguang-localpl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.mp4");
        let b = dir.join("b.mkv");
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"y").unwrap();
        let pl = playlist_path(&dir);
        assert!(load_playlist(&pl).is_empty(), "首次没有播放列表文件");
        let paths = vec![
            a.to_string_lossy().to_string(),
            b.to_string_lossy().to_string(),
            a.to_string_lossy().to_string(), // 重复应被去掉
            "  ".to_string(),
        ];
        save_playlist(&pl, &paths).unwrap();
        let loaded = load_playlist(&pl);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0], a.to_string_lossy());
        let resolved = resolve_saved(&loaded);
        assert_eq!(resolved.len(), 2);
        // 删除一个文件后，解析结果跳过它
        std::fs::remove_file(&b).unwrap();
        let resolved2 = resolve_saved(&loaded);
        assert_eq!(resolved2.len(), 1);
        assert_eq!(resolved2[0].name, "a.mp4");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
