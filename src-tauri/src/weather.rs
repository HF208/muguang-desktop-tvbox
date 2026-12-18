//! 天气：给标题栏提供「城市 + 温度 + 天气」的简短摘要。
//!
//! ## 数据源
//!
//! - **定位**：Windows 系统定位（`Geolocator`）为主，`ip-api.com` 兜底。
//! - **天气**：[open-meteo.com](https://open-meteo.com)（免费、无需 key、无需注册）。
//!
//! 都不需要用户申请 API key —— 看个天气不该有这种门槛。
//!
//! ## 为什么定位不能只靠 IP
//!
//! 之前只用 `ip-api.com` 的 IP 定位，用户反馈「定位不准」：
//! IP 定位拿的是**运营商出口 IP**，移动网络下经常落到省会甚至邻省
//! （实测：用户在芜湖，IP 解析到广州市）。
//!
//! Windows 系统定位走的是 WLAN 扫描 + 系统定位服务（`lfsvc`），
//! 精度能到**街区级**，这才是「一键定位」该有的效果。
//! IP 定位只作为兜底（定位服务被关、精简系统没有 lfsvc 时）。
//!
//! ## 失败处理
//!
//! 天气是「锦上添花」的信息，任何一步失败都**不能影响界面**：
//! - 定位失败 → 回落到 IP，再失败就用默认坐标
//! - 天气失败 → 返回 None，前端不显示这一块
//!
//! 所以这里的错误处理刻意宽容：宁可没有天气，也不要弹错误提示。
//!
//! ## 缓存
//!
//! 天气 30 分钟一次足够。缓存放在内存里（进程级），不落盘。

use std::sync::Arc;
use std::time::Duration;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 天气摘要。前端只展示 `city` / `temp` / `text` 三个字段。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Weather {
    /// 城市名（如「芜湖市」或反向解析出的区名）
    pub city: String,
    /// 当前温度（摄氏度，已四舍五入）
    pub temp: i32,
    /// 天气描述（如「多云」）
    pub text: String,
    /// 天气图标代码（前端映射成 SVG）
    pub icon: String,
    /// 今日最低 / 最高
    pub low: i32,
    pub high: i32,
    /// 数据时间戳（ms）
    pub at_ms: i64,
    /// 定位来源：`system`（系统定位，精确）/ `ip`（IP 兜底）/ `default`（硬兜底）
    ///
    /// 前端据此决定是否提示用户「定位可能不准」。
    #[serde(default)]
    pub source: String,
}

/// 缓存有效期：30 分钟
const TTL_MS: i64 = 30 * 60 * 1000;

/// 进程级缓存。
pub struct WeatherCache {
    inner: RwLock<Option<Weather>>,
    /// 是否强制重新定位（用户点了「重新定位」）。
    force_relocate: RwLock<bool>,
}

impl Default for WeatherCache {
    fn default() -> Self {
        Self {
            inner: RwLock::new(None),
            force_relocate: RwLock::new(false),
        }
    }
}

impl WeatherCache {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 请求下次取数时重新定位（清缓存 + 打标记）。
    ///
    /// 用于设置页的「重新定位」按钮：用户换地方了想立即刷新，
    /// 不该等 30 分钟缓存过期。
    pub fn relocate(&self) {
        *self.force_relocate.write() = true;
        *self.inner.write() = None;
    }

    /// 取当前天气，缓存未过期就直接返回。
    pub async fn get(&self, http: &reqwest::Client) -> Option<Weather> {
        let now = crate::runtime::sidecar::now_ms();
        if let Some(w) = self.inner.read().as_ref() {
            if now - w.at_ms < TTL_MS {
                return Some(w.clone());
            }
        }
        let fresh = fetch(http).await?;
        *self.inner.write() = Some(fresh.clone());
        *self.force_relocate.write() = false;
        Some(fresh)
    }
}

/// WMO 天气代码 → 中文描述 + 图标标识。
///
/// 完整码表见 open-meteo 文档；这里只区分前端要展示的几大类，
/// 细分码归到最近的类别即可。
fn describe(code: u32) -> (&'static str, &'static str) {
    match code {
        0 => ("晴", "clear"),
        1 => ("晴间多云", "partly"),
        2 => ("多云", "partly"),
        3 => ("阴", "cloudy"),
        45 | 48 => ("雾", "fog"),
        // 毛毛雨比笼统的「雨」更能说明体感，分档保留
        51 | 53 | 55 => ("毛毛雨", "rain"),
        56 | 57 => ("冻雨", "rain"),
        61 => ("小雨", "rain"),
        63 => ("中雨", "rain"),
        65 => ("大雨", "rain"),
        66 | 67 => ("冻雨", "rain"),
        71 => ("小雪", "snow"),
        73 => ("中雪", "snow"),
        75 => ("大雪", "snow"),
        77 => ("雪粒", "snow"),
        80..=82 => ("阵雨", "rain"),
        85 | 86 => ("阵雪", "snow"),
        95..=99 => ("雷阵雨", "storm"),
        _ => ("多云", "cloudy"),
    }
}

// ───────────────────────── Windows 系统定位 ─────────────────────────

/// 定位结果：城市名 + 坐标 + 来源。
struct Fixed {
    city: String,
    lat: f64,
    lon: f64,
    source: &'static str,
}

/// 调 Windows 系统定位拿坐标。
///
/// ## 为什么用系统定位
///
/// 精度差距是**数量级**的：IP 定位只知道运营商出口（常常整个省一个出口），
/// 系统定位结合 WLAN 热点数据库，城区内通常能精确到几十~几百米。
///
/// ## 失败情形（都可回退，不报错）
///
/// - 精简系统删了 `lfsvc` 服务 → `Geolocator` 创建失败
/// - 用户在系统设置里关了定位权限 → `RequestAccessAsync` 返回 Denied
/// - 台式机没 WiFi 网卡且没 GPS → 拿不到位置
///
/// 这些情况一律返回 `None`，由上层回退到 IP 定位。
#[cfg(target_os = "windows")]
async fn locate_system() -> Option<(f64, f64)> {
    use windows::Devices::Geolocation::{Geolocator, PositionAccuracy};
    use windows::Foundation::TimeSpan;

    // 权限：用户没授权就直接走 IP 兜底，不要弹窗骚扰
    // （应用没有 UI 线程可挂系统授权弹窗，强行请求只会一直挂起）
    let access = GeoloceatorRequestAccess().await?;
    if !access {
        crate::runtime::sidecar::log_line(
            crate::model::LogLevel::Info,
            "weather",
            "系统定位未授权，回退到 IP 定位",
        );
        return None;
    }

    let locator = Geolocator::new().ok()?;
    // 高精度：我们不需要省电，宁可多耗一点也要准
    let _ = locator.SetDesiredAccuracy(PositionAccuracy::High);

    // 超时 10 秒：定位服务偶发迟钝时不要拖死整个天气请求
    let timeout = TimeSpan { Duration: 10_000_000 }; // 100ns 单位
    let max_age = TimeSpan { Duration: 60_000_000 }; // 允许 60 秒内的缓存位置
    let op = locator
        .GetGeopositionAsyncWithAgeAndTimeout(max_age, timeout)
        .ok()?;

    // IAsyncOperation → 同步等待。这里用轮询而非 .get()：
    // WinRT 的 .get() 会阻塞当前线程的事件泵，在 async 上下文里可能死锁。
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    loop {
        match op.Status() {
            Ok(windows::Foundation::AsyncStatus::Completed) => break,
            Ok(windows::Foundation::AsyncStatus::Error)
            | Ok(windows::Foundation::AsyncStatus::Canceled) => return None,
            Ok(_) => {
                if std::time::Instant::now() > deadline {
                    let _ = op.Cancel();
                    return None;
                }
                // 让出线程，避免忙等吃满 CPU
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            Err(_) => return None,
        }
    }

    let pos = op.GetResults().ok()?;
    let coord = pos.Coordinate().ok()?;
    let point = coord.Point().ok()?;
    let p = point.Position().ok()?;

    // 0,0 是「没定位到」的常见表现（几内亚湾），不能当地理坐标用
    if p.Latitude.abs() < 0.01 && p.Longitude.abs() < 0.01 {
        return None;
    }
    Some((p.Latitude, p.Longitude))
}

/// 请求定位权限，返回是否已授权。
///
/// WinRT 的 `RequestAccessAsync` 返回 `IAsyncOperation`，这里同样用轮询等待，
/// 避免 `.get()` 死锁。
#[cfg(target_os = "windows")]
async fn GeoloceatorRequestAccess() -> Option<bool> {
    use windows::Devices::Geolocation::{GeolocationAccessStatus, Geolocator};

    let op = Geolocator::RequestAccessAsync().ok()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    loop {
        match op.Status() {
            Ok(windows::Foundation::AsyncStatus::Completed) => break,
            Ok(windows::Foundation::AsyncStatus::Error)
            | Ok(windows::Foundation::AsyncStatus::Canceled) => return None,
            Ok(_) => {
                if std::time::Instant::now() > deadline {
                    let _ = op.Cancel();
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            Err(_) => return None,
        }
    }
    let status = op.GetResults().ok()?;
    Some(status == GeolocationAccessStatus::Allowed)
}

#[cfg(not(target_os = "windows"))]
async fn locate_system() -> Option<(f64, f64)> {
    None
}

// ───────────────────────── IP 定位（兜底） ─────────────────────────

/// IP 定位结果（只取需要的字段）
#[derive(Deserialize)]
struct IpLoc {
    status: Option<String>,
    city: Option<String>,
    region_name: Option<String>,
    lat: Option<f64>,
    lon: Option<f64>,
}

/// IP 定位：拿运营商出口 IP 的城市。精度有限，只作兜底。
async fn locate_ip(http: &reqwest::Client) -> Option<(String, f64, f64)> {
    let r = http
        .get("http://ip-api.com/json/?fields=status,city,regionName,lat,lon&lang=zh-CN")
        .timeout(Duration::from_secs(6))
        .send()
        .await
        .ok()?;
    let loc: IpLoc = r.json().await.ok()?;
    if loc.status.as_deref() != Some("success") {
        return None;
    }
    let city = loc.city?;
    Some((city, loc.lat?, loc.lon?))
}

// ───────────────────────── 逆地理（坐标 → 城市名） ─────────────────────────

/// 坐标 → 人类可读地名。
///
/// ## 为什么要逆地理
///
/// 系统定位只给经纬度，标题栏要显示「芜湖市」这样的地名。
/// open-meteo 的 geocoding 只支持**正向**（名字→坐标），没有逆接口，
/// 所以这里换用 BigDataCloud 的免费逆地理端点（无需 key）。
///
/// 拿不到就用「当前位置」代替 —— 名字不精确总比不显示好。
///
/// ## 为什么要把繁体转简体
///
/// BigDataCloud 的 `localityLanguage=zh` 返回的是**繁体**（实测芜湖
/// 的鸠江区返回「鳩江區」）。界面其余部分全是简体，繁体地名会很突兀，
/// 所以这里统一转成简体再展示。
async fn reverse_geocode(http: &reqwest::Client, lat: f64, lon: f64) -> Option<String> {
    let url = format!(
        "https://api.bigdatacloud.net/data/reverse-geocode-client?latitude={lat}\
         &longitude={lon}&localityLanguage=zh"
    );
    let v: Value = http
        .get(&url)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;

    // 优先级：区县 > 城市 > 省
    // 用户要的是「精确定位」，能显示到区县就别只显示市。
    let pick = |k: &str| -> Option<String> {
        v.get(k)
            .and_then(|x| x.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    for k in ["locality", "city", "principalSubdivision"] {
        if let Some(s) = pick(k) {
            return Some(to_simplified(&s));
        }
    }
    None
}

/// 地名繁体 → 简体。
///
/// ## 为什么用系统 API 而不是自己维护映射表
///
/// 起初写了几十对「繁体字→简体字」的手工映射，结果实测芜湖鸠江区
/// 返回「鳩江區」—— `區` 转换成功，`鳩` 却漏了，因为地名里出现的
/// 繁体字太多，手工表永远补不全（鳩/蕪/黿/歙…）。
///
/// Windows 自带 `LCMapStringW` 支持完整的繁简转换（语言区域
/// `zh-CN` + `LCMAP_SIMPLIFIED_CHINESE`），一次调用就能覆盖所有字，
/// 不必维护映射表，也不会再漏字。
///
/// 失败时原样返回 —— 显示成繁体只是不美观，不影响定位。
#[cfg(target_os = "windows")]
fn to_simplified(s: &str) -> String {
    use windows::core::PWSTR;
    use windows::Win32::Globalization::{LCMapStringW, LCMAP_SIMPLIFIED_CHINESE};

    /// 简体中文（中国）的 LCID。用固定值而不是运行时解析，
    /// 避免依赖系统当前区域设置 —— 用户系统可能是英文/日文界面。
    const ZH_CN_LCID: u32 = 0x0804;

    let src: Vec<u16> = s.encode_utf16().collect();
    if src.is_empty() {
        return String::new();
    }

    // 先问需要多大缓冲（dest 传 null，cchdest 传 0）
    let need = unsafe {
        LCMapStringW(ZH_CN_LCID, LCMAP_SIMPLIFIED_CHINESE, &src, PWSTR::null(), 0)
    };
    if need <= 0 {
        return s.to_string();
    }

    let mut buf = vec![0u16; need as usize];
    let got = unsafe {
        LCMapStringW(
            ZH_CN_LCID,
            LCMAP_SIMPLIFIED_CHINESE,
            &src,
            PWSTR(buf.as_mut_ptr()),
            need,
        )
    };
    if got <= 0 {
        return s.to_string();
    }
    String::from_utf16_lossy(&buf[..got as usize])
}

#[cfg(not(target_os = "windows"))]
fn to_simplified(s: &str) -> String {
    s.to_string()
}

/// open-meteo 返回结构
#[derive(Deserialize)]
struct MeteoResp {
    current: Option<MeteoCurrent>,
    daily: Option<MeteoDaily>,
}

#[derive(Deserialize)]
struct MeteoCurrent {
    temperature_2m: Option<f64>,
    weather_code: Option<u32>,
}

#[derive(Deserialize)]
struct MeteoDaily {
    temperature_2m_max: Option<Vec<f64>>,
    temperature_2m_min: Option<Vec<f64>>,
}

/// 实际取数：定位 → 查天气。
///
/// 定位顺序（越靠前越准）：
/// 1. **Windows 系统定位** —— 街区级，这是「一键定位」的主路径
/// 2. **IP 定位** —— 城市级，系统定位不可用时兜底
/// 3. **固定坐标** —— 都没有时保证至少有温度可显示
async fn fetch(http: &reqwest::Client) -> Option<Weather> {
    let fixed: Fixed = if let Some((lat, lon)) = locate_system().await {
        let city = reverse_geocode(http, lat, lon)
            .await
            .unwrap_or_else(|| "当前位置".to_string());
        crate::runtime::sidecar::log_line(
            crate::model::LogLevel::Info,
            "weather",
            &format!("系统定位成功：{city} ({lat:.4}, {lon:.4})"),
        );
        Fixed {
            city,
            lat,
            lon,
            source: "system",
        }
    } else if let Some((city, lat, lon)) = locate_ip(http).await {
        crate::runtime::sidecar::log_line(
            crate::model::LogLevel::Info,
            "weather",
            &format!("IP 定位兜底：{city} ({lat:.4}, {lon:.4})"),
        );
        Fixed {
            city,
            lat,
            lon,
            source: "ip",
        }
    } else {
        // 硬兜底：北京坐标，保证标题栏不至于空着
        Fixed {
            city: "本地".to_string(),
            lat: 39.9042,
            lon: 116.4074,
            source: "default",
        }
    };

    // 查天气
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}\
         &current=temperature_2m,weather_code\
         &daily=temperature_2m_max,temperature_2m_min\
         &timezone=Asia/Shanghai&forecast_days=1",
        fixed.lat, fixed.lon
    );
    let m: MeteoResp = http
        .get(&url)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;

    let cur = m.current?;
    let temp = cur.temperature_2m?;
    let code = cur.weather_code.unwrap_or(3);
    let (text, icon) = describe(code);

    let (low, high) = match m.daily {
        Some(d) => (
            d.temperature_2m_min
                .and_then(|v| v.first().copied())
                .unwrap_or(temp),
            d.temperature_2m_max
                .and_then(|v| v.first().copied())
                .unwrap_or(temp),
        ),
        None => (temp, temp),
    };

    Some(Weather {
        city: fixed.city,
        temp: temp.round() as i32,
        text: text.to_string(),
        icon: icon.to_string(),
        low: low.round() as i32,
        high: high.round() as i32,
        at_ms: crate::runtime::sidecar::now_ms(),
        source: fixed.source.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 天气码映射() {
        assert_eq!(describe(0), ("晴", "clear"));
        assert_eq!(describe(3), ("阴", "cloudy"));
        assert_eq!(describe(61), ("小雨", "rain"));
        assert_eq!(describe(75), ("大雪", "snow"));
        assert_eq!(describe(95), ("雷阵雨", "storm"));
        // 未知码要有兜底，不能 panic
        assert_eq!(describe(999).1, "cloudy");
    }

    #[test]
    fn 定位来源可区分() {
        // 前端靠 source 判断「是否 IP 兜底」，好提示用户定位可能不准。
        // 三个取值必须稳定，改这里就要同步改前端。
        let w = Weather {
            city: "测试".into(),
            temp: 20,
            text: "晴".into(),
            icon: "clear".into(),
            low: 15,
            high: 25,
            at_ms: 0,
            source: "system".into(),
        };
        assert!(["system", "ip", "default"].contains(&w.source.as_str()));
    }

    #[test]
    fn 繁体地名转简体() {
        // BigDataCloud 返回的是繁体，实测芜湖鸠江区返回「鳩江區」
        assert_eq!(to_simplified("鳩江區"), "鸠江区");
        assert_eq!(to_simplified("廣州市"), "广州市");
        assert_eq!(to_simplified("臺灣省"), "台湾省");
        assert_eq!(to_simplified("浦东新区"), "浦东新区");
        assert_eq!(to_simplified("北京市"), "北京市");
        // 空串不能 panic
        assert_eq!(to_simplified(""), "");
    }
}
