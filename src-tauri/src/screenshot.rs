// screenshot.rs — 截取播放画面并保存为 PNG
//
// ## 为什么用 Win32 PrintWindow 而不是 HTML canvas
//
// 播放有两套内核：
// - **内置 `<video>`**：画面在 WebView 里，理论上 canvas.drawImage 能抓，
//   但跨源视频会让 canvas 被 taint（安全限制），导不出来。
// - **mpv**：画面是**原生子窗口**，压根不在 WebView 里，
//   任何前端手段都抓不到。
//
// 而 Win32 的 PrintWindow 是**从窗口层面**取像素，两套内核通吃：
// 内置画面是 WebView 的子窗口内容，mpv 是独立的子窗口，
// 抓主窗口就能同时覆盖。
//
// ## 为什么用 PW_RENDERFULLCONTENT
//
// 普通 PrintWindow 对硬件加速/DirectComposition 的内容会抓到黑屏。
// `PW_RENDERFULLCONTENT`（0x2）是 Windows 8.1+ 的标志，
// 能让 DWM 把合成后的内容渲染回来 —— mpv 走 GPU 渲染，必须用它。

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// 截一张图存到 `dir`，返回文件路径。
///
/// `hwnd` 是主窗口句柄；`crop` 是**相对窗口客户区**的裁剪矩形
/// （前端传入画面区的位置，避免把标题栏/控制条也截进去）。
#[cfg(target_os = "windows")]
pub fn capture_window(hwnd: isize, dir: &Path, crop: Option<Rect>) -> Result<PathBuf> {
    let img = grab(hwnd)?;
    let (w, h) = (img.width, img.height);

    // 按前端给的画面区裁剪（超界就夹紧，不报错）
    let r = crop.unwrap_or(Rect {
        x: 0,
        y: 0,
        w: w as i32,
        h: h as i32,
    });
    let x0 = r.x.max(0).min(w as i32) as u32;
    let y0 = r.y.max(0).min(h as i32) as u32;
    let cw = r.w.max(1).min((w as i32 - x0 as i32).max(1)) as u32;
    let ch = r.h.max(1).min((h as i32 - y0 as i32).max(1)) as u32;

    let cropped = if x0 == 0 && y0 == 0 && cw == w && ch == h {
        img
    } else {
        img.crop(x0, y0, cw, ch)
    };

    if cropped.width == 0 || cropped.height == 0 {
        return Err(Error::Internal("截图形状异常（宽或高为 0）".into()));
    }

    std::fs::create_dir_all(dir)?;
    let name = format!("screenshot-{}.png", stamp());
    let path = dir.join(name);
    cropped.save_png(&path)?;
    Ok(path)
}

/// 画面区裁剪矩形（客户区坐标）
#[derive(Debug, Clone, Copy, serde::Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 一块 BGRA 位图
struct Image {
    width: u32,
    height: u32,
    /// BGRA 像素，自上而下
    data: Vec<u8>,
}

impl Image {
    fn crop(self, x: u32, y: u32, w: u32, h: u32) -> Image {
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        let stride = (self.width * 4) as usize;
        for row in y..(y + h).min(self.height) {
            let start = row as usize * stride + (x * 4) as usize;
            let end = (start + (w * 4) as usize).min(self.data.len());
            if start < end {
                out.extend_from_slice(&self.data[start..end]);
            }
        }
        // 行数不足时用黑补齐，保证数据长度与声明尺寸一致
        let need = (w * h * 4) as usize;
        out.resize(need, 0);
        Image { width: w, height: h, data: out }
    }

    /// 存成 PNG。
    ///
    /// 手写 PNG 编码（zlib 用 miniz 风格的无压缩 deflate），
    /// 避免为了一张截图引入 image crate（它的依赖树很大）。
    fn save_png(&self, path: &Path) -> Result<()> {
        use std::io::Write;
        let mut f = std::fs::File::create(path)?;

        // PNG 签名
        f.write_all(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])?;

        // IHDR
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&self.width.to_be_bytes());
        ihdr.extend_from_slice(&self.height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8bit, RGBA, deflate, no filter, no interlace
        write_chunk(&mut f, b"IHDR", &ihdr)?;

        // IDAT：每行前加 filter byte 0，然后整体 deflate
        let stride = (self.width * 4) as usize;
        let mut raw = Vec::with_capacity((stride + 1) * self.height as usize);
        for row in 0..self.height as usize {
            raw.push(0u8); // filter: None
            let start = row * stride;
            let end = (start + stride).min(self.data.len());
            // BGRA → RGBA
            let mut px = self.data[start..end].to_vec();
            for c in px.chunks_mut(4) {
                if c.len() == 4 {
                    c.swap(0, 2);
            }
            }
            raw.extend_from_slice(&px);
            // 行不完整时补零
            let missing = stride - (end - start);
            raw.extend(std::iter::repeat(0u8).take(missing));
        }
        let comp = zlib_store(&raw);
        write_chunk(&mut f, b"IDAT", &comp)?;
        write_chunk(&mut f, b"IEND", &[])?;
        f.flush()?;
        Ok(())
    }
}

/// 写一个 PNG chunk（长度 + 类型 + 数据 + CRC）
fn write_chunk<W: std::io::Write>(w: &mut W, ty: &[u8; 4], data: &[u8]) -> Result<()> {
    use std::io::Write;
    w.write_all(&(data.len() as u32).to_be_bytes())?;
    w.write_all(ty)?;
    w.write_all(data)?;
    let mut crc_data = Vec::with_capacity(4 + data.len());
    crc_data.extend_from_slice(ty);
    crc_data.extend_from_slice(data);
    w.write_all(&crc32(&crc_data).to_be_bytes())?;
    Ok(())
}

/// CRC32（PNG 用的标准多项式）
fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for i in 0..256u32 {
        let mut c = i;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        table[i as usize] = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// 无压缩 zlib 流（deflate 的 stored 块）。
///
/// 只为了「不引依赖」：截图体积无所谓，能正确解码就行。
fn zlib_store(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 16);
    out.extend_from_slice(&[0x78, 0x01]); // zlib header（无压缩）
    let mut i = 0usize;
    while i < data.len() {
        let take = (data.len() - i).min(65535);
        let last = i + take >= data.len();
        out.push(if last { 1 } else { 0 }); // BFINAL + BTYPE=00
        let len = take as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(&data[i..i + take]);
        i += take;
    }
    // adler32
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

/// 抓取窗口像素（BGRA）
#[cfg(target_os = "windows")]
fn grab(hwnd: isize) -> Result<Image> {
    #[link(name = "user32")]
    extern "system" {
        fn GetClientRect(hwnd: isize, rc: *mut R) -> i32;
        fn GetDC(hwnd: isize) -> isize;
        fn ReleaseDC(hwnd: isize, dc: isize) -> i32;
        fn PrintWindow(hwnd: isize, hdc: isize, flags: u32) -> i32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(dc: isize) -> isize;
        fn CreateCompatibleBitmap(dc: isize, w: i32, h: i32) -> isize;
        fn SelectObject(dc: isize, obj: isize) -> isize;
        fn DeleteDC(dc: isize) -> i32;
        fn DeleteObject(obj: isize) -> i32;
        fn GetDIBits(
            dc: isize,
            bmp: isize,
            start: u32,
            lines: u32,
            bits: *mut u8,
            bi: *mut BITMAPINFO,
            usage: u32,
        ) -> i32;
    }

    #[repr(C)]
    struct R {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct BITMAPINFOHEADER {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_ppm: i32,
        bi_y_ppm: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }
    #[repr(C)]
    struct BITMAPINFO {
        header: BITMAPINFOHEADER,
        colors: [u32; 3],
    }

    const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;
    const DIB_RGB_COLORS: u32 = 0;

    unsafe {
        let mut rc = R { left: 0, top: 0, right: 0, bottom: 0 };
        if GetClientRect(hwnd, &mut rc) == 0 {
            return Err(Error::Internal("读取窗口尺寸失败".into()));
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w <= 0 || h <= 0 {
            return Err(Error::Internal(format!("窗口尺寸异常：{w}x{h}")));
        }

        let screen_dc = GetDC(hwnd);
        if screen_dc == 0 {
            return Err(Error::Internal("获取窗口 DC 失败".into()));
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmp = CreateCompatibleBitmap(screen_dc, w, h);
        let old = SelectObject(mem_dc, bmp);

        // 关键：PW_RENDERFULLCONTENT 才能抓到 GPU 合成的内容（mpv 必需）
        let ok = PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT);

        let mut img = Image { width: w as u32, height: h as u32, data: Vec::new() };
        if ok != 0 {
            let mut bi = BITMAPINFO {
                header: BITMAPINFOHEADER {
                    bi_size: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    bi_width: w,
                    // 负高度 = 自上而下的行序（和 PNG 一致，省一次翻转）
                    bi_height: -h,
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: 0, // BI_RGB
                    bi_size_image: 0,
                    bi_x_ppm: 0,
                    bi_y_ppm: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                colors: [0; 3],
            };
            let mut buf = vec![0u8; (w * h * 4) as usize];
            let lines = GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                buf.as_mut_ptr(),
                &mut bi,
                DIB_RGB_COLORS,
            );
            if lines > 0 {
                img.data = buf;
            }
        }

        SelectObject(mem_dc, old);
        DeleteObject(bmp);
        DeleteDC(mem_dc);
        ReleaseDC(hwnd, screen_dc);

        if img.data.is_empty() {
            return Err(Error::Internal(
                "截取画面失败（窗口可能被最小化或受保护）".into(),
            ));
        }
        Ok(img)
    }
}

/// 时间戳文件名：20261209-171530
fn stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // 本地时区偏移：东八区 +8h（不做完整时区库，够用）
    let local = now + 8 * 3600;
    let secs_of_day = local % 86400;
    let days = local / 86400;
    // 从 1970-01-01 起算日期
    let (y, m, d) = civil_from_days(days as i64);
    let hh = secs_of_day / 3600;
    let mm = (secs_of_day % 3600) / 60;
    let ss = secs_of_day % 60;
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}")
}

/// 天数 → (年,月,日)，Howard Hinnant 的算法
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(not(target_os = "windows"))]
pub fn capture_window(_hwnd: isize, _dir: &Path, _crop: Option<Rect>) -> Result<PathBuf> {
    Err(Error::Unsupported("当前平台暂不支持截图".into()))
}
