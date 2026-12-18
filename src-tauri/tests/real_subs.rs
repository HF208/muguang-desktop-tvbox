//! 用真实订阅文件验证解析器。
//!
//! 这些文件来自用户实际提供的源，覆盖了国内 TVBox 生态里最难缠的几种格式：
//! - 标准 JSON（摸鱼儿 / 王二小）
//! - **伪装成 JPEG 的 Base64 配置 + JSONC 注释**（饭太硬）
//! - 纯 JS 渲染的 HTML（嗷呜，前端资源已 404，属源本身失效）
//!
//! 测试会在文件存在时执行；文件不存在则跳过（避免 CI 环境缺样本就失败）。
//! 样本放在 `src-tauri/testdata/subs/`，与代码一起版本管理。

use std::path::PathBuf;

fn sample(name: &str) -> Option<Vec<u8>> {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("testdata");
    p.push("subs");
    p.push(format!("{name}.txt"));
    std::fs::read(p).ok()
}

/// 摸鱼儿：标准 JSON，104 个站点，全部 type=3
#[test]
fn 摸鱼儿_标准json() {
    let Some(bytes) = sample("摸鱼儿") else {
        eprintln!("跳过：缺少样本");
        return;
    };
    let (parsed, fmt, warnings) =
        mediahub_lib::parse_bytes_for_test(&bytes, "https://6800.kstore.vip/fish.json", "sub_moyuer")
            .expect("应解析成功");

    println!("格式={fmt:?} 站点={} 警告={warnings:?}", parsed.sites.len());

    // 关键回归：type=3 不应被当作屏蔽项
    assert!(
        parsed.sites.len() >= 90,
        "应解析出 90+ 个站点（实际 {}）；若为 0 说明 type=3 过滤逻辑回归了",
        parsed.sites.len()
    );
    // 全部是 csp_ 前缀的 JS 源
    assert!(
        parsed.sites.iter().any(|s| s.api.starts_with("csp_")),
        "应包含 csp_ 前缀的源"
    );
    // 有可搜索的源
    assert!(
        parsed.sites.iter().filter(|s| s.searchable).count() > 50,
        "应有 50+ 个可搜索源"
    );
}

/// 王二小：标准 JSON，98 个站点
#[test]
fn 王二小_标准json() {
    let Some(bytes) = sample("王二小") else {
        eprintln!("跳过：缺少样本");
        return;
    };
    let (parsed, _fmt, _w) = mediahub_lib::parse_bytes_for_test(
        &bytes,
        "https://9280.kstore.vip/newwex.json",
        "sub_wexiao",
    )
    .expect("应解析成功");

    println!("王二小 站点={}", parsed.sites.len());
    assert!(parsed.sites.len() >= 80, "应解析出 80+ 个站点");
    assert!(
        parsed.sites.iter().filter(|s| s.searchable).count() > 50,
        "应有 50+ 个可搜索源"
    );
}

/// 饭太硬：JPEG + Base64 + JSONC 注释 —— 最复杂的一种
#[test]
fn 饭太硬_伪装图片加注释() {
    let Some(bytes) = sample("饭太硬") else {
        eprintln!("跳过：缺少样本");
        return;
    };

    // 前置确认：确实是 JPEG
    assert_eq!(bytes[0], 0xFF, "样本应以 JPEG magic 开头");
    assert_eq!(bytes[1], 0xD8, "样本应是 JPEG");

    let (parsed, _fmt, warnings) =
        mediahub_lib::parse_bytes_for_test(&bytes, "http://www.饭太硬.net/tv", "sub_fantaiying")
            .expect("伪装图片应能解包并解析");

    println!(
        "饭太硬 站点={} 待拉直播源={} 警告={warnings:?}",
        parsed.sites.len(),
        parsed.pending_live.len()
    );

    assert!(
        warnings.iter().any(|w| w.contains("伪装成图片")),
        "应给出「伪装成图片」的警告，便于用户理解：{warnings:?}"
    );
    assert!(
        parsed.sites.len() >= 40,
        "应解析出 40+ 个站点（实际 {}）",
        parsed.sites.len()
    );
    // 该源的 5 个直播源 url 都指向外部 m3u，应被识别为「待二次拉取」
    // （实际拉取需要联网，不在单测里做）
    assert!(
        parsed.pending_live.len() >= 3,
        "应识别出 3+ 个待拉取的直播源（实际 {}）",
        parsed.pending_live.len()
    );
    assert!(
        parsed.pending_live.iter().all(|s| s.url.starts_with("http")),
        "待拉取源地址应是 http(s)"
    );
}

/// 空字节 / 垃圾数据不应 panic，只应返回错误或空结果
#[test]
fn 异常输入不崩溃() {
    for (name, data) in [
        ("空", vec![]),
        ("乱码", b"\x00\x01\x02\x03".to_vec()),
        ("残缺jpeg", vec![0xFF, 0xD8, 0x00]),
        ("空json", b"{}".to_vec()),
    ] {
        let r = mediahub_lib::parse_bytes_for_test(&data, "http://x/y", "sub_x");
        println!("{name}: {:?}", r.as_ref().map(|(p, f, _)| (p.sites.len(), *f)));
        // 不应 panic；返回 Ok(空) 或 Err 都可接受
    }
}

/// 注释剥离不能破坏 URL 里的 `//`
#[test]
fn 注释剥离不影响url() {
    let src = r#"{"sites":[{"key":"a","api":"csp_X","ext":"http://a.com//b"}]}"#;
    let stripped = mediahub_lib::strip_json_comments_for_test(src);
    assert!(
        stripped.contains("http://a.com//b"),
        "字符串内的 // 不应被当作注释删除：\n{stripped}"
    );
}

/// 尾随逗号清理
#[test]
fn 尾随逗号可清理() {
    let src = r#"{"a":1,"b":[1,2,],"c":3,}"#;
    let stripped = mediahub_lib::strip_json_comments_for_test(src);
    let v: serde_json::Value = serde_json::from_str(&stripped).expect("清理后应是合法 JSON");
    assert_eq!(v["a"], 1);
}
