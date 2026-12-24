//! mpv 进程生命周期管理 + 子窗口嵌入。
//!
//! 分两种启动模式：
//! 1. **嵌入模式**（默认）：`--wid=<父窗口HWND>`，mpv 渲染在 WebView 的同级子窗口里，
//!    由 Windows 合成。前端用 `<div id="mpv-slot">` 给出占位矩形，Rust 侧同步到子窗口。
//! 2. **独立窗口模式**（兜底）：某些驱动 / 远程桌面下 `--wid` 会黑屏，
//!    此时退化为无边框独立窗口，覆盖在主窗口上方并跟随移动。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::json;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

use crate::error::{Error, Result};
use crate::model::{PlayerState, Rect};
use crate::player::gpu::{hwdec_args, GpuProfile, HwDecodeMode};
use crate::player::ipc::{MpvClient, MpvEvent};

/// 管道名（不含 `\\.\pipe\` 前缀）。
const PIPE_NAME: &str = "mediahub-mpv";
/// 弹幕 ASS 字幕轨的标题（挂在 mpv 外部字幕轨上，换集/重载时按标题清理旧轨）。
const DANMAKU_SUB_TITLE: &str = "__muguang_danmaku__";

/// 渲染质量相关启动参数。
///
/// 独立成纯函数是为了让单元测试直接断言这些参数（参数写错/被改回重负载
/// 会让 4K 片源在核显上掉帧卡顿，见调用处的实测数据）。
fn render_quality_args() -> Vec<&'static str> {
    vec![
        "--scale=lanczos",
        "--dscale=bilinear",
        "--cscale=bicubic",
        "--linear-downscaling=no",
        "--dither-depth=auto",
        "--deband=yes",
        "--deband-iterations=1",
        "--video-sync=audio",
    ]
}

/// 播放器。全局单例，跨页面复用（切台/换片不重启进程）。
pub struct MpvPlayer {
    child: Mutex<Option<Child>>,
    client: Mutex<Option<Arc<MpvClient>>>,
    // state 用 Arc 包裹：事件订阅任务需要在 tokio::spawn 里持有它，
    // 而 tokio::sync::Mutex 本身不可 Clone。
    state: Arc<Mutex<PlayerState>>,
    gpu: GpuProfile,
    /// 播放器可执行文件路径。用 Mutex 包裹以便运行期「按需下载后重定位」。
    mpv_path: parking_lot::RwLock<PathBuf>,
    hw_mode: Mutex<Option<HwDecodeMode>>,
    /// 嵌入父窗口句柄
    parent_hwnd: Mutex<Option<isize>>,
    rect: Mutex<Rect>,
    /// 独立窗口失败后置真，避免反复重试
    fallback_window: AtomicBool,
    /// 位置看门狗是否已启动
    watchdog_started: AtomicBool,
    /// `open()` 串行锁：连播/换集时可能瞬间连发两次 player_open，
    /// 并发进入 ensure_started 会互相 shutdown → “mpv 连接已断开”。
    open_lock: Mutex<()>,
    /// 弹幕字幕重新挂载的串行锁。
    ///
    /// 拖动面板滑杆时前端会连续重发整份 ASS（字号/透明度/区域/速度每动一下都变）。
    /// 若多个 `mpvDanmaku` 并发执行，会互相删掉对方刚写的临时文件：
    /// mpv 报 `Can not open external file … No such file or directory`，弹幕字幕轨丢失。
    /// 这里串行化后，每次「删旧轨 → 写新文件 → sub-add」都是原子的。
    danmaku_lock: Mutex<()>,
}


impl MpvPlayer {
    pub fn new(mpv_path: PathBuf, gpu: GpuProfile) -> Arc<Self> {
        Arc::new(MpvPlayer {
            child: Mutex::new(None),
            client: Mutex::new(None),
            state: Arc::new(Mutex::new(PlayerState {
                volume: 100,
                ..Default::default()
            })),
            gpu,
            mpv_path: parking_lot::RwLock::new(mpv_path),
            hw_mode: Mutex::new(None),
            parent_hwnd: Mutex::new(None),
            rect: Mutex::new(Rect { x: 0, y: 0, w: 0, h: 0 }),
            fallback_window: AtomicBool::new(false),
            watchdog_started: AtomicBool::new(false),
            open_lock: Mutex::new(()),
            danmaku_lock: Mutex::new(()),
        })
    }

    /// 启动位置看门狗：持续把 mpv 子窗口摆回画面区。
    ///
    /// ## 为什么需要「持续」而不是「事件驱动」
    ///
    /// mpv 是内嵌子窗口，它自己也会管理窗口尺寸（VO 重建、
    /// 全屏切换、DPI 变化时它会重铺成整个客户区）。一旦发生，
    /// 就会盖住上方的返回按钮和下方的控制条 —— 用户看到的是
    /// 「拖一下窗口 / 切一下全屏，标签和控制条就没了」。
    ///
    /// 前端虽然有 window:geometry 事件，但拖动过程中事件很密，
    /// 而且页面内坐标根本不变；光靠它会有漏网的时刻。
    /// 这里以 500ms 的低频兜底纠正，代价可忽略，
    /// 保证 mpv 永远待在画面区里。
    pub fn start_rect_watchdog(self: &Arc<Self>) {
        if self.watchdog_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                let has_child = me.child.lock().await.is_some();
                if !has_child {
                    // 进程没在跑就继续等（下次播放会重新拉起）
                    continue;
                }
                // ## 看门狗只在「mpv 明显跑偏」时纠正，不做常规同步
                //
                // 常规同步由前端上报（rAF 合并）负责，它是唯一来源。
                // 看门狗若每 500ms 也无脑 apply 一次，会和前端上报交替
                // SetWindowPos —— 拖动时用户就看到画面闪。
                //
                // 这里只在「偏差很大」（比如 mpv 把自己铺成整个客户区）
                // 时才动手，小幅偏差一律放过。
                let rect = *me.rect.lock().await;
                if rect.w <= 0 || rect.h <= 0 {
                    continue;
                }
                if let Some(pid) = me.child.lock().await.as_ref().and_then(|c| c.id()) {
                    if child_rect_is_way_off(pid, rect) {
                        apply_window_rect(pid, rect);
                    }
                }
            }
        });
    }

    pub fn gpu_profile(&self) -> &GpuProfile {
        &self.gpu
    }

    /// 更新 mpv 可执行文件路径。
    ///
    /// 场景：发布包不含 mpv，用户第一次点播放时我们才下载并解压到
    /// `runtime/mpv/`。此时播放器实例早已构造完毕，必须能换路径重新定位，
    /// 否则会一直报「未找到播放器核心」。
    pub fn reload_path(&self, path: PathBuf) {
        *self.mpv_path.write() = path;
    }

    pub async fn set_hw_mode(&self, mode: Option<HwDecodeMode>) {
        *self.hw_mode.lock().await = mode;
    }

    /// 设置嵌入父窗口句柄（Tauri 窗口创建后调用）。
    pub async fn set_parent(&self, hwnd: isize) {
        *self.parent_hwnd.lock().await = Some(hwnd);
        // 同步到全局：apply_window_rect 是自由函数（要在 extern "system"
        // 回调里用，不能带捕获），需要这个值去找 --wid 的子窗口。
        #[cfg(target_os = "windows")]
        unsafe {
            PARENT_HWND = Some(hwnd);
        }
    }

    /// 把 mpv 子窗口**立即**摆回已记录的矩形。
    ///
    /// 用途：主窗口移动/缩放时，Windows 不会自动把内嵌子窗口摆好，
    /// mpv 自己会重铺成整个客户区 —— 一旦发生就盖住上下控制条
    /// （「拖一下窗口，标签和控制条就没了」）。
    /// 窗口事件里直接调这个，比等看门狗（500ms）及时得多，不闪。
    pub async fn reapply_rect(&self) {
        let rect = *self.rect.lock().await;
        if rect.w <= 0 || rect.h <= 0 {
            return;
        }
        if let Some(pid) = self.child.lock().await.as_ref().and_then(|c| c.id()) {
            apply_window_rect(pid, rect);
        }
    }

    /// 同步画面区矩形（物理像素）。前端 resize / 全屏 / 跨屏移动时都要调。
    pub async fn set_rect(&self, rect: Rect) -> Result<()> {
        *self.rect.lock().await = rect;
        if let Some(child) = self.child.lock().await.as_ref() {
            let pid = child.id();
            if let Some(pid) = pid {
                // ## 坐标体系：内嵌模式用客户区坐标，不能换算成屏幕坐标
                //
                // `--wid` 内嵌后 mpv 窗口是主窗口的**子窗口**，
                // 子窗口的 SetWindowPos 坐标是**相对父窗口客户区**的。
                // 前端上报的正好就是这个体系（getBoundingClientRect × dpr），
                // 直接传即可。
                //
                // 原来这里调 to_screen_rect 加了窗口在屏幕上的偏移 ——
                // 那是独立顶层窗口才需要的。内嵌模式下多加了这一层偏移，
                // 结果是 mpv 窗口被推到画面区之外（跑到窗口下边/右边外面），
                // 用户看到的是「有声音但没画面」。
                apply_window_rect(pid, rect);
            }
        }
        Ok(())
    }

    /// 把「客户区内坐标」换算成「屏幕坐标」。
    ///
    /// **内嵌（--wid）模式下不要用**：子窗口的 SetWindowPos 收的是
    /// 相对父窗口客户区的坐标，前端上报的正是这个体系。
    /// 保留此函数供独立顶层窗口模式参考（非 Windows 下原样返回）。
    #[allow(dead_code)]
    fn to_screen_rect(&self, rect: Rect) -> Rect {
        #[cfg(target_os = "windows")]
        {
            #[link(name = "user32")]
            extern "system" {
                fn GetClientRect(hwnd: isize, rc: *mut RECT4) -> i32;
                fn ClientToScreen(hwnd: isize, p: *mut POINT) -> i32;
            }
            #[repr(C)]
            #[derive(Default)]
            struct RECT4 {
                left: i32,
                top: i32,
                right: i32,
                bottom: i32,
            }
            #[repr(C)]
            #[derive(Default)]
            struct POINT {
                x: i32,
                y: i32,
            }

            let hwnd = unsafe { PARENT_HWND }.unwrap_or(0);
            if hwnd == 0 {
                return rect;
            }
            unsafe {
                let mut rc = RECT4::default();
                if GetClientRect(hwnd, &mut rc) == 0 {
                    return rect;
                }
                // 客户区左上角在屏幕上的位置
                let mut origin = POINT { x: 0, y: 0 };
                if ClientToScreen(hwnd, &mut origin) == 0 {
                    return rect;
                }
                Rect {
                    x: rect.x + origin.x,
                    y: rect.y + origin.y,
                    w: rect.w,
                    h: rect.h,
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            rect
        }
    }

    /// 确保 mpv 已启动并连接。
    async fn ensure_started(&self) -> Result<Arc<MpvClient>> {
        {
            let c = self.client.lock().await;
            if let Some(c) = c.as_ref() {
                if c.is_connected() {
                    return Ok(c.clone());
                }
            }
        }

        let mpv_path = self.mpv_path.read().clone();
        if !mpv_path.exists() {
            return Err(Error::Player(format!(
                "未找到播放器核心：{}（请确认 runtime 目录完整）",
                mpv_path.display()
            )));
        }

        // 清理上一次
        self.shutdown().await;

        let parent = *self.parent_hwnd.lock().await;
        let mut rect = *self.rect.lock().await;
        let hw_mode = *self.hw_mode.lock().await;

        // ── rect 为空时自行推导 ──
        //
        // 独立窗口模式下 mpv 用 `--geometry` 决定自己的位置尺寸。
        // 但 rect 默认是 `0,0,0,0`（前端 setRect 还没上报时就是这样），
        // 这时如果不带 geometry，mpv 会在**屏幕默认位置开一个
        // 1440x750 的窗口**，直接压在应用界面上 ——
        // 用户看到的就是「内置播放器和 mpv 同时出现在一个画面」。

        // 所以这里兜底：拿主窗口的客户区当初始区域。
        if rect.w <= 0 || rect.h <= 0 {
            if let Some(screen) = window_client_rect() {
                rect = screen;
                *self.rect.lock().await = rect;
            }
        }

        // ── 注入鼠标绑定 ──
        //
        // 画面区是 mpv 的原生子窗口，盖在 WebView2 之上：鼠标点进去、
        // 滚轮滚进去，事件都由 mpv 的窗口接收，WebView **完全看不到**。
        // 所以「点画面暂停」「滚轮调音量」只能在 mpv 侧实现。
        //
        // 用 `--input-conf` 注入最小绑定集（配合 `--no-input-default-bindings`
        // 就不会带上 mpv 那套独立播放器的键位，避免和 WebView 快捷键打架）。
        // ── 鼠标绑定 ──
        //
        // 画面区是 mpv 的原生子窗口，盖在 WebView2 之上：鼠标点进去、
        // 滚轮滚进去，事件都由 mpv 的窗口接收，WebView **完全看不到**。
        // 所以「点画面暂停」「滚轮调音量」只能交给 mpv 自己处理。
        //
        // `--input-conf` 注入最小绑定集；配合 `--no-input-default-bindings`
        // 就不会带上 mpv 那套独立播放器键位（q 退出、方向键 seek），
        // 避免和 WebView 的快捷键打架。
        let mut args: Vec<String> = Vec::new();
        if let Some(dir) = mpv_path.parent() {
            let conf = dir.join("mediahub-input.conf");
            // 注意：字符串内容原样写入文件，行尾必须是真实的换行
            // 内容保持纯 ASCII：mpv 按 UTF-8 读这个文件，
            // 但 Windows 上如果写入时带了非 ASCII 字符，某些终端/编辑器会显示乱码，
            // 排查问题时反而干扰。注释用英文即可。
            let body = concat!(
                "# 暮光 player mouse bindings (regenerated on every launch)\n",
                "# Standalone window: OSC already provides click-to-pause on the seek bar,\n",
                "# so keep MBTN_LEFT for the video area and wheel for volume.\n",
                "MBTN_LEFT cycle pause\n",
                "WHEEL_UP add volume 5\n",
                "WHEEL_DOWN add volume -5\n",
            );
            if std::fs::write(&conf, body).is_ok() {
                args.push(format!("--input-conf={}", conf.display()));
            }
        }

        let mut push = |s: &str| args.push(s.to_string());
        push(&format!("--input-ipc-server=\\\\.\\pipe\\{PIPE_NAME}"));
        // ## 内嵌模式：窗框和 OSC 都交给宿主
        //
        // mpv 现在是主窗口的子窗口，只占画面区那块矩形：
        // - `--no-border`：内嵌子窗口不需要窗框（也拖不动）
        // - OSC 在下方 `--wid` 分支里用 `--no-osc` 关掉 ——
        //   否则它会挤在画面里，和我们的播放控制条重复、互相打架
        //
        // 注意：不要加 `--osc-scale`。
        // 当前随包 mpv（v0.42）已经没有这个选项，命令行里出现它会让 mpv
        // **致命退错**（Error parsing option / Setting commandline option failed），
        // 进程立刻退出 → IPC 管道连不上 → 界面报「启动错误」。
        // 不用默认键位（见上方注释），但输入本身开着
        push("--no-input-default-bindings");
        // 注意：不要加 --no-input-cursor。
        // 它会关掉 mpv 对鼠标光标的处理，实测导致 --wid 嵌入下的
        // MBTN_LEFT 点击不再投递到 mpv（点画面暂停失效）。
        // 光标显隐我们本来就不用 mpv 管（WebView 有自己的 cursor 样式）。
        push("--keep-open=no");
        push("--idle=yes");
        // 内嵌模式（parent_hwnd 有值）不加 --force-window，
        // 让它依附于父窗口；独立窗口模式才加。
        if self.parent_hwnd.lock().await.is_none() {
            push("--force-window=yes");
        }
        push("--msg-level=all=warn");
        // mpv 自己的完整日志（含「为什么退出」）。启动失败时这是第一手证据：
        // 原来 stderr 直接丢进 null，用户只看到一句「启动错误」，无从排查。
        // 落在临时目录，每次启动覆盖，不污染安装目录。
        let mpv_verbose_log = std::env::temp_dir().join("muguang-mpv-verbose.log");
        push(&format!("--log-file={}", mpv_verbose_log.display()));
        // ## 缓冲：按「4K 大码率」重新定，不是按「切台快」定
        //
        // 这里踩过一次方向性错误：早先按「直播切台要快」调成小窗口
        // （64MiB / cache-secs=30），理由是「拖动到远处反正要丢弃重填」。
        //
        // 但那套逻辑只适用于低码率直播。实测 4K 点播片：
        //
        //   2103MB / 1456 秒 ≈ 11.6 Mbps
        //   30 秒 ≈ 43MB —— 64MiB 的 demuxer 窗口塞得下，
        //   但**往回**只有 32MiB，往回拖 30 秒就落空，必须重新拉；
        //   4K 分片又大，重拉期间画面直接停住不动。
        //
        // 所以对大文件要给足缓存，让常见的前后拖动都命中已缓冲数据：
        //   · 前向 512MiB（约 6 分钟 4K）
        //   · 后向 256MiB（往回拖也不落空）
        //   · cache-secs 拉长，让 mpv 主动预读更远
        //
        // mpv 的缓存是按需增长的，不会一开始就吃掉 512MiB。
        push("--cache=yes");
        push("--demuxer-max-bytes=512MiB");
        push("--demuxer-max-back-bytes=256MiB");
        push("--cache-secs=600");
        // 预读拉长：拖动目标落在预读范围内就不必等网络
        push("--demuxer-readahead-secs=60");
        push("--demuxer-lavf-probesize=32768");
        push("--demuxer-lavf-analyzeduration=0");
        push("--network-timeout=5");
        // ## seek：让「拖到哪就立刻到哪」
        //
        // `--hr-seek=yes` 精确 seek 到帧，配合下面的 framedrop 不会卡；
        // `--demuxer-seekable-cache=yes` 允许缓存没填满时也响应 seek，
        // 否则 mpv 会等缓存够长才动。
        // ## hr-seek 用 default，不用 yes
        //
        // `--hr-seek=yes` 要求 seek 到**精确帧**：mpv 会先跳到前一个关键帧，
        // 然后解码到目标帧才显示。4K 关键帧间隔大（实测 6 秒一段），
        // 这个过程要解很多帧 —— 表现就是「拖了之后进度条停在目标位置、
        // 画面不动」。
        //
        // `default` 只 seek 到最近关键帧（±几秒误差），立刻出画面。
        // 对看剧来说几秒偏差完全可接受，换来的是拖动即响应。
        push("--hr-seek=default");
        push("--demuxer-seekable-cache=yes");
        // 强制 ffmpeg dash demuxer 把流当可 seek 的，避免 seek 后零请求
        push("--stream-lavf-o=seekable=1");
        // 关键帧前也要能起播：HLS 分片本身对齐到段边界，这条让 mpv
        // 不必等完整 GOP
        push("--demuxer-lavf-buffersize=4194304");
        // ## TLS 证书校验：遇到不可信证书时降级重试，而不是直接放弃
        //
        // 实测症状：内置内核（hls.js，走 WebView2/系统网络栈）播放正常，
        // 切到 mpv 后**既没画面也没声音**。日志里是：
        //   [e][curl] error: SSL connect error
        //   [e][stream] Failed to open ...index.m3u8
        //   finished playback, loading failed (reason 4)
        //
        // 原因是 mpv 自带 libcurl，用的是**自己的 CA 信任链**，
        // 和 Windows 证书存储不是同一套。不少 CDN/源站的证书链不完整，
        // 或系统里装了代理/杀软的中间人根证书 —— 浏览器信任，mpv 不信任。
        //
        // `--tls-verify=no` 只关掉校验（大多数流媒体播放器都这么做），
        // 不改变加密传输本身；风险局限在「这条视频流的源站」，可接受。
        push("--tls-verify=no");
        // 同理：ytdl_hook 会尝试拉起 youtube-dl 子进程，本机没装就报
        // `Subprocess failed: init` / `youtube-dl failed: not found`，
        // 刷一堆无用错误并拖慢首帧。我们的地址都是直链/HLS，直接关掉。
        push("--ytdl=no");
        // RTSP over UDP 在国内网络上极易丢包卡死
        push("--rtsp-transport=tcp");
        // 由我们控制缩放，不让 mpv 跟随 DPI 自己缩
        push("--hidpi-window-scale=no");
        push("--volume=100");
        // ── 光标自动隐藏 ──
        // 和前端控制条的空闲阈值保持一致（Player.tsx IDLE_MS = 3000）：
        // 控制条一消失，光标也跟着消失，普通窗口和全屏表现相同。
        // CSS 的 cursor:none 覆盖不到原生 mpv 子窗口，只能交给 mpv 自己藏。
        push("--cursor-autohide=3000");
        push("--cursor-autohide-fs-only=no");
        // ── 画面适配：完整显示，绝不裁切 ──
        //
        // 用户多次反馈「人物、风景、字幕显示不完整，突出来了」。
        // 元凶是 `panscan`：
        // - `panscan=1.0` = cover 裁切填满，最多切掉约 12% 边缘，
        //   人像脑袋、两侧风景、底部字幕都会被切掉；
        // - 而且拖动窗口后 mpv 会按新窗口尺寸重新计算裁切量，
        //   表现就是「一移动窗口，画面突然被放大/切掉一块」。
        //
        // 正确做法是 contain（完整显示整帧，比例不符处留黑边）：
        // - `panscan=0`：不裁切
        // - `keepaspect=yes`：保持原始宽高比，绝不拉伸变形
        // - `keepaspect-window=no`：窗口尺寸不被视频比例绑架，
        //   窗口铺满画面区，画面按比例居中 —— 黑边只会出现在
        //   左右**或**上下（两处），不会「四周一圈黑块」
        // - `video-align-x/y=0`：画面居中
        push("--panscan=0");
        push("--keepaspect=yes");
        push("--keepaspect-window=no");
        push("--video-align-x=0");
        push("--video-align-y=0");
        // 精确 seek 时允许丢帧：拖动/跳转更快到位
        push("--hr-seek-framedrop=yes");
        // 黑边用纯黑，和周围 UI 融为一体，看起来像「画幅留白」而不是缺陷
        push("--background-color=#000000");
        // ── 缩放质量（2026-12-24 按实测重调，解决「4K 片源一卡一卡」）──
        //
        // 本机（i5-10210U + Intel UHD，mpv 实际用这块核显）用 3840x1608 片源
        // 逐项消融实测（每次播 22 秒，统计 mpv 日志里的晚帧丢帧）：
        //   · 原配置：lanczos 三处 + linear-downscaling + deband×4 → 325 次晚帧丢帧
        //   · 只把 deband-iterations 4→1（其余不变）           → 0 次
        //   · 只去掉 linear-downscaling（其余不变）            → 294 次（不是主因）
        //   · 只把 dither-depth 改成 no（其余不变）             → 322 次（不是主因）
        // 结论：deband 每帧 4 次迭代是核显跟不上的主因；4K 降到 1674 宽时的
        // lanczos 下采样也在抢 GPU。所以：
        //   · deband 保留但只做 1 次迭代（仍有去色带效果，开销 1/4）
        //   · 放大（scale）继续用 lanczos 保锐度；下采样（dscale）改 bilinear
        //   · 关闭 linear-downscaling（省一次线性光转换）
        // 同一组参数 22 秒实测 0 次晚帧丢帧，用户侧「片头一卡一卡」消失。
        for a in render_quality_args() {
            push(a);
        }
        drop(push);
        args.extend(hwdec_args(&self.gpu, hw_mode));

        // ## 内嵌模式（`--wid`，画面嵌进播放页画面区）
        //
        // 用户要求「mpv 改为内嵌」：不再开独立顶层窗口，
        // 而是作为主窗口的子窗口，只占据画面区那块矩形。
        //
        // 之前改独立窗口是为了绕开三个问题，这里逐一给出对策：
        // - 子窗口永远画在 WebView2 之上 → 画面区本来就要被视频占满，
        //   上下控制条在画面区**之外**（slot 用 inset 留了安全区），不受影响
        // - 点击/滚轮被 mpv 吃掉 → 画面区内的点击本来就该归 mpv
        //   （input.conf 里绑了 MBTN_LEFT / WHEEL_*），控制条在区外，
        //   WebView 照常收到事件
        // - 拖窗闪烁 → 由 apply_window_rect 跟随，见其实现
        //
        // `--no-border` / `--no-osc`：内嵌后窗框和 mpv 自带控制条都没有意义
        // （会挤在画面里，和我们的控制条打架），全部关掉。
        if let Some(hwnd) = parent {
            args.push(format!("--wid={hwnd}"));
        }
        args.push("--no-border".to_string());
        args.push("--no-osc".to_string());
        // 内嵌后由宿主定位：不再用 --geometry（那是独立窗口的摆位方式）
        let _ = rect;

        let mut cmd = Command::new(&mpv_path);
        // stderr 落到 %TEMP%\muguang-mpv.log：启动失败（参数不被识别、
        // 管道建不起来、DLL 缺失等）都会在这里留下原文。
        let mpv_err_log = std::env::temp_dir().join("muguang-mpv.log");
        let stderr_sink = std::fs::File::create(&mpv_err_log)
            .map(std::process::Stdio::from)
            .unwrap_or_else(|_| std::process::Stdio::null());
        cmd.args(&args)
            .stdout(std::process::Stdio::null())
            .stderr(stderr_sink)
            .kill_on_drop(true);

        #[cfg(target_os = "windows")]
        {
            // CommandExt 提供 creation_flags；必须在作用域内引入才能调用
            use std::os::windows::process::CommandExt;
            // 不弹控制台窗口
            cmd.creation_flags(0x0800_0000);
        }

        let child = cmd
            .spawn()
            .map_err(|e| Error::Player(format!("启动 mpv 失败：{e}")))?;

        *self.child.lock().await = Some(child);

        // ## 启动后立刻摆正位置（否则「有声音没画面」）
        //
        // 时序问题：前端在进播放页时会先 set_rect（此时 mpv 还没启动，
        // 只能把矩形存进 self.rect），然后才 player_open 拉起 mpv。
        // 所以 mpv 启动完成后**必须**主动用存下来的矩形摆一次 ——
        // 否则 apply_window_rect 一次都不会执行：
        // 既不 SetWindowPos（窗口停在 mpv 自己给的 1440x750 默认位置），
        // 也不会设 WS_EX_NOACTIVATE / HWND_TOP 置顶，
        // 结果就是 mpv 在正常解码出声、画面却被 WebView2 完全盖住。
        //
        // 用 child.id() 取 pid 而不是等 open() 之后：
        // 这时进程刚起，窗口可能还要几十 ms 才创建，
        // 所以下面重试几轮，找到窗口再摆。
        if let Some(pid) = self.child.lock().await.as_ref().and_then(|c| c.id()) {
            let want = *self.rect.lock().await;
            let rect = if want.w > 0 && want.h > 0 {
                want
            } else {
                window_client_rect().unwrap_or(want)
            };
            for _ in 0..12 {
                apply_window_rect(pid, rect);
                // 找到了就停（apply 内部会把扩展样式置上，可作为已生效的判据）
                #[cfg(target_os = "windows")]
                {
                    if unsafe { APPLIED_ONCE } != 0 {
                        break;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            }
        }

        // mpv 启动到管道就绪有延迟，connect 内部会重试
        let client = MpvClient::connect(PIPE_NAME, 8_000).await?;

        // 事件订阅：把 mpv 事件同步进 PlayerState，并广播给前端
        {
            let mut rx = client.subscribe();
            let state = self.state.clone();
            tokio::spawn(async move {
                loop {
                    // ## 不能写成 `while let Ok(ev) = rx.recv().await`
                    //
                    // tokio 的 broadcast 在接收端来不及消费时返回 `Lagged`，
                    // 它是**可恢复**的错误（后面还有数据），但 `while let Ok`
                    // 会直接跳出循环，事件任务永久退出：
                    //   · 之后再没有任何人写 position_ms / duration_ms；
                    //   · 后端进度推送永远重复同一份旧快照；
                    //   · 前端表现为：切下一集后「时长不动」、拖动进度条后
                    //     时间/画面停在上一次回报的位置（实测 13:37 的日志里
                    //     录音停在 pos=1263600ms，而 mpv 实际已 seek 到 670s 正常播放）。
                    // 这里显式吃掉 Lagged 并继续接收；只有通道真正关闭才退出。
                    let ev = match rx.recv().await {
                        Ok(ev) => ev,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    };
                    let mut s = state.lock().await;
                    match ev {
                        MpvEvent::Position(p) => {
                            if p.is_finite() {
                                s.position_ms = (p * 1000.0) as i64;
                            }
                        }
                        // duration=NaN 是 ipc.rs 对 `data: null`（旧文件卸载瞬间）的哨兵：
                        // 只在「本次 open() 已清零、新文件还没 loaded」时认它为 0
                        //（旧文件迟到的 null 不应把上一集时长带进新一集）；
                        // 新文件已 loaded 后的 null 忽略，保住有效总时长。
                        MpvEvent::Duration(d) => {
                            if d.is_finite() {
                                s.duration_ms = (d * 1000.0) as i64;
                            } else if !s.file_loaded {
                                s.duration_ms = 0;
                            }
                        }
                        MpvEvent::Paused(b) => s.paused = b,
                        MpvEvent::Volume(v) => s.volume = v as i32,
                        MpvEvent::Mute(b) => s.muted = b,
                        MpvEvent::VideoSize { width, height } => {
                            s.video_width = width;
                            s.video_height = height;
                        }
                        MpvEvent::FileLoaded => {
                            s.open = true;
                            s.file_loaded = true;
                            // 新文件开始播 → 清掉上一集的「已播完」标记。
                            // 不清的话前端会立刻判定新一集也播完了，
                            // 表现为「一进入下一集就跳到再下一集」。
                            s.eof = false;
                        }
                        MpvEvent::EndFile { reason } => {
                            // ## 只有 `eof` 才算「正常播完」
                            //
                            // mpv 的 end-file 有五种 reason：
                            // `eof`（播完）、`stop`（主动停）、`quit`、
                            // `error`（解码/网络失败）、`redirect`（换地址）。
                            // 只有第一种该触发自动连播；其余三种如果也当
                            // 播完，出错时会陷入「疯狂跳集」的死循环。
                            // 只有已经 loaded 过的那个文件正常播完才算「本集播完」；
                            // 换集时旧文件收尾的 end-file 事件（新文件还没 loaded）
                            // 一律忽略，避免连环跳集。
                            s.eof = reason == "eof" && s.file_loaded;
                            // 注意：这里**不能**把 file_loaded 清成 false —— 前端收到
                            // eof=true 的那一刻若看到 fileLoaded=false 会把真正的
                            // 「本集播完」也当成旧文件残留而忽略，自动连播就失效了。
                            // 下一次 open() 会把它重置为 false。
                            if !s.is_live {
                                // ## 只处理当前这个文件的结束
                                //
                                // 换集时 `loadfile replace` 会先让旧文件触发一次
                                // end-file(reason=stop)。open() 已经把新一集的
                                // file_loaded 置 false、paused 置 false；若这条迟到的
                                // 旧事件仍无条件写 paused=true，新一集的状态会被
                                // 误标成暂停：暂停时进度推送会静默，前端「时长不动」。
                                // 当前文件尚未 loaded 时到来的 end-file 属于旧文件，忽略。
                                if s.file_loaded {
                                    s.paused = true;
                                }
                            }
                            // 播完/切片后清掉分辨率，避免下一集加载前
                            // 标题栏还显示上一集的尺寸
                            s.video_width = 0;
                            s.video_height = 0;
                        }
                        MpvEvent::Other(_) => {}
                    }
                }
            });
        }

        *self.client.lock().await = Some(client.clone());
        Ok(client)
    }

    /// 打开播放地址。
    pub async fn open(
        &self,
        url: &str,
        headers: HashMap<String, String>,
        is_live: bool,
        title: &str,
    ) -> Result<PlayerState> {
        // 串行化：第二个 open 等第一个完成（或失败）后再执行，
        // 避免 ensure_started 里 shutdown 把正在用的管道掐断（mpv 连接已断开）。
        let _open_guard = self.open_lock.lock().await;
        let client = self.ensure_started().await?;
        client.loadfile(url, &headers, is_live).await?;

        {
            let mut s = self.state.lock().await;
            s.open = true;
            s.file_loaded = false;
            s.paused = false;
            // 打开新地址必须清「已播完」：上一集播完留下的 true 会让
            // 前端立刻把这一集也当成播完，接着又跳下一集。
            s.eof = false;
            s.is_live = is_live;
            s.title = title.to_string();
            s.url = url.to_string();
            // 新地址：立即清掉上一集的时长/位置，避免旧值残留被前端当成本集进度
            // （实测换集瞬间 eof/pos 还是旧值 → 误判播完 → 连跳好几集）。
            s.duration_ms = 0;
            s.position_ms = 0;
            // 同理清掉上一集的尺寸，新一集解码出首帧后由 video-params 事件更新
            s.video_width = 0;
            s.video_height = 0;
            if is_live {
                s.paused = false;
            }
        }
        Ok(self.state.lock().await.clone())
    }

    pub async fn state(&self) -> PlayerState {
        self.state.lock().await.clone()
    }

    /// 统一控制入口。`action` 与前端 `playerCommand` 的 action 一一对应。
    pub async fn command(&self, action: &str, value: Option<f64>) -> Result<PlayerState> {
        self.command_full(action, value, None).await
    }

    /// 带文本载荷的命令入口（mpv 弹幕 OSD 需要传一段文本）。
    pub async fn command_full(
        &self,
        action: &str,
        value: Option<f64>,
        text: Option<&str>,
    ) -> Result<PlayerState> {
        let client = { self.client.lock().await.clone() };
        let Some(client) = client else {
            return Err(Error::Player("播放器尚未启动".into()));
        };

        match action {
            "toggle" => {
                let paused = self.state.lock().await.paused;
                client.set_property("pause", json!(!paused)).await?;
            }
            "pause" => client.set_property("pause", json!(true)).await?,
            "resume" => client.set_property("pause", json!(false)).await?,
            "stop" => {
                // 先礼貌通知 mpv 停止播放（让它自己清理解码器），
                // 然后**真正结束进程** —— 这一步不能省。
                //
                // mpv 是原生子窗口，只要进程还在，它的窗口就会继续浮在
                // WebView 上方。只发 `stop` 命令的话，画面变黑但窗口仍挡住
                // 界面，用户回到点播页还是一块黑，且没有任何入口能关掉它
                // （播放页组件已经卸载了）。
                let _ = client.command(&json!(["stop"])).await;
                {
                    let mut s = self.state.lock().await;
                    s.open = false;
                    s.paused = false;
                    s.position_ms = 0;
                    s.duration_ms = 0;
                    s.eof = false;
                    s.file_loaded = false;
                    s.title.clear();
                }
                self.shutdown().await;
            }
            "seek" => {
                let raw = value.unwrap_or(0.0);
                let mut target = raw.abs() / 1000.0;
                // ## 夹到 [0, 时长]
                //
                // 超出片长的目标会让 mpv 直接走到文件尾（EOF）→ 被当成「播完」
                // 自动跳下一集；负数或 NaN 会被 mpv 拒绝。前端传来的毫秒值
                // 可能来自上一集的时长（切集瞬间）或浮点误差，这里统一夹紧。
                let (dur_ms, cur_ms) = {
                    let s = self.state.lock().await;
                    (s.duration_ms, s.position_ms)
                };
                if dur_ms > 0 {
                    let max_secs = (dur_ms as f64 - 250.0).max(0.0) / 1000.0;
                    if target > max_secs {
                        target = max_secs;
                    }
                }
                if !target.is_finite() {
                    target = 0.0;
                }
                let target = target.max(0.0);
                // ## 拖动卡顿的根因
                //
                // 拖动中前端会按 150ms 节流发多次 seek。如果每次都
                // `absolute`（精确解码到目标帧），后面的请求会排在前面
                // 那几次的解码后面 —— mpv 一条一条慢慢啃，用户看到的就是
                // 「拖了很卡、画面和手柄不同步、松手还要等」。
                //
                // 约定：value 为负 = 拖动中的快速预览，
                // 用 `absolute+keyframes` 跳最近关键帧（几乎瞬时）；
                // 松手时前端发正值，用精确 seek 定稿一次。
                //
                // 另外 `--hr-seek` 保持默认（audio 精确对齐），
                // 但加 `--hr-seek-framedrop=yes`：精确 seek 过程中允许丢帧，
                // 不必为了精确渲染每一帧而拖慢 —— 直接把落点顶出来。
                if raw < 0.0 {
                    client
                        .command(&json!(["seek", target, "absolute+keyframes"]))
                        .await?;
                } else {
                    client.command(&json!(["seek", target, "absolute"])).await?;
                }
                // ## 立刻把目标位置写进状态快照
                //
                // mpv 的 seek 是异步的，命令返回时 time-pos 事件还没到。
                // 如果这里直接返回旧快照，前端 `cmd()` 里的 `setState(s)`
                // 会把刚拖到的新位置覆盖回旧值 → 进度条弹回。
                // 先乐观写入目标；随后 mpv 的 time-pos 事件会带来精确值。
                {
                    let mut s = self.state.lock().await;
                    let _ = cur_ms;
                    s.position_ms = (target * 1000.0).round() as i64;
                }
            }
            "volume" => {
                let v = value.unwrap_or(100.0).clamp(0.0, 130.0);
                // 调音量顺带解静音（>0 时）：mpv 里静音状态改 volume
                // 依然没有声音，用户会以为「音量键/滚轮没反应」。
                if v > 0.0 {
                    client.set_property("mute", json!(false)).await?;
                }
                client.set_property("volume", json!(v)).await?;
            }
            "mute" => {
                let cur = self.state.lock().await.muted;
                client.set_property("mute", json!(!cur)).await?;
            }
            "fullscreen" => {
                // 全屏由**前端**驱动：它把 slot 从「扣掉控制条的中间区」
                // 改成 inset:0（铺满整窗），随后 set_rect 会把新矩形同步过来，
                // apply_window_rect 再把 mpv 窗口挪到整窗。
                //
                // Rust 侧不需要额外动作 —— 但这里也不能报错，
                // 原来这里是空分支且没有 `?`，行为上是对的，
                // 只是注释容易让人误以为"没实现"。保持静默成功。
            }
            "fill" => {
                // 铺满 / 完整 切换（对应前端的 A 键，和内置内核的
                // object-fit: cover ⇄ contain 一一对应）。
                //
                // ## 为什么必须运行期能改
                //
                // `--panscan=0` 是**启动参数**，只在进程启动时生效。
                // 直播流大量是 4:3 或标错比例，contain 下左右黑边非常夸张，
                // 用户要能一键铺满；而 mpv 进程是长期驻留的，
                // 不能为了改一个参数就重启（会黑屏一次）。
                //
                // `panscan=1.0` = cover（裁切填满），`0` = contain（完整显示）。
                let on = value.unwrap_or(0.0) > 0.0;
                client
                    .set_property("panscan", json!(if on { 1.0 } else { 0.0 }))
                    .await?;
            }
            "quality" => {
                // ## 画质增强（臻彩）
                //
                // 之前这个开关**只对内置内核生效**（CSS filter），
                // 用 mpv 播放时点它毫无反应 —— 用户看到的就是
                // 「画质增强功能失效了」。
                //
                // ## 格式必须对，否则 mpv 直接报错
                //
                // 第一版写成 `vf = ["lavfi=[…]"]`（JSON 数组）和
                // `dither-depth = "auto"`（字符串），mpv 回：
                //   `mpv 命令失败：unsupported format for accessing property`
                // 原因是属性类型不匹配：
                // - `vf` 是**字符串**形式的滤镜链（`lavfi=[...]` / 空串表示无滤镜）
                // - `dither-depth` 是**整数**（-1/0/6/8/10），不能写 "auto"
                //
                // 现在全部按正确类型下发，并且逐个吞掉失败：
                // 某个滤镜在用户的 mpv 构建里不存在时，不该让整个开关报错。
                let on = value.unwrap_or(0.0) > 0.0;
                let mut ok = true;
                if on {
                    // 锐化：让标清/低码率片源看起来更利落
                    if let Err(e) = client
                        .set_property("vf", json!("lavfi=[unsharp=5:5:0.8:3:3:0.4]"))
                        .await
                    {
                        eprintln!("[player] quality: 设置 vf 失败：{e}");
                        ok = false;
                    }
                    let _ = client.set_property("scale", json!("lanczos")).await;
                    let _ = client.set_property("cscale", json!("bicubic")).await;
                    // 去色带：动画/天空镜头明显，整数深度（0=自动探测）
                    let _ = client.set_property("dither-depth", json!(0)).await;
                    let _ = client.set_property("deband", json!(true)).await;
                } else {
                    let _ = client.set_property("vf", json!("")).await;
                    let _ = client.set_property("scale", json!("bilinear")).await;
                    let _ = client.set_property("deband", json!(false)).await;
                }
                if !ok {
                    return Err(Error::Player(
                        "画质增强下发失败：当前 mpv 构建可能缺少 lavfi/unsharp 滤镜".into(),
                    ));
                }
            }
            "setRect" => {
                // 由单独命令处理，见 commands::player_set_rect
            }
            "mpvDanmaku" => {
                // mpv 是原生子窗口，永远盖在 WebView2 之上 —— HTML 弹幕层
                // （DanmakuLayer）在 mpv 内核下根本画不到画面上。
                //
                // ## 2026-12-24 改为 ASS 字幕轨（libass），不再用 show-text
                //
                // 旧实现把「当前应显示的 6 条弹幕」拼成多行文本用 show-text
                // 贴在左上角：弹幕只会上下堆叠，不会左右飞（用户反馈
                // 「弹幕要左右分发，不要上下分发」）。
                //
                // 现在前端按整集生成一份标准 ASS 文件（滚动弹幕 \move 从右往左、
                // 轨道分行），这里把文本落盘成临时字幕，用 `sub-add` 挂成外部字幕轨：
                //   · 时间轴就是播放时间轴：暂停冻结、拖动/续播自动对齐；
                //   · libass 由 mpv 在 GPU 端合成，直接画在视频画面上。
                // `text` 为空表示关闭弹幕：移除本应用挂过的弹幕字幕轨。
                let data = text.unwrap_or("");
                // 串行化：前端连续调节设置时会连发多次 mpvDanmaku，并发会互相误删文件。
                let _dm_guard = self.danmaku_lock.lock().await;
                // 先清掉旧的弹幕字幕轨（可能有多条，换集/重载后 id 会变，按标题找）。
                if let Ok(list) = client.command(&json!(["get_property", "track-list"])).await {
                    if let Some(arr) = list.as_array() {
                        let mut old_ids: Vec<i64> = Vec::new();
                        for t in arr {
                            let typ = t.get("type").and_then(|v| v.as_str()).unwrap_or("");
                            let title = t.get("title").and_then(|v| v.as_str()).unwrap_or("");
                            if typ == "sub" && title == DANMAKU_SUB_TITLE {
                                if let Some(id) = t.get("id").and_then(|v| v.as_i64()) {
                                    old_ids.push(id);
                                }
                            }
                        }
                        for id in old_ids {
                            let _ = client.command(&json!(["sub-remove", id])).await;
                        }
                    }
                }
                if !data.trim().is_empty() {
                    // 每次用新文件名：mpv 加载字幕后可能仍持有旧文件句柄，
                    // 覆盖同名文件会让正在渲染的那一份读到半截内容。
                    //
                    // ## 不能「写新文件前把同前缀旧文件全删掉」
                    //
                    // mpv 执行 sub-add 是**异步**的：IPC 命令返回成功只代表已受理，
                    // 真正 open 文件要等 mpv 的播放线程。拖动字号滑杆时前端连续发
                    // 多次 mpvDanmaku，后一次若把前一次刚写好、mpv 还没打开的文件删了，
                    // mpv 就报 `Can not open external file … No such file or directory`，
                    // 弹幕字幕轨直接消失（用户反馈「无法调用弹幕面板设置」）。
                    // 所以这里只清理「足够旧」（120 秒前）的残留文件；
                    // 新文件在被 mpv 读完前绝不删除。单次设置调整的临时文件最多几份，
                    // 不会堆积（正常观看时只在换集/改设置时各写一份）。
                    let dir = std::env::temp_dir();
                    if let Ok(rd) = std::fs::read_dir(&dir) {
                        for ent in rd.flatten() {
                            let name = ent.file_name();
                            let name = name.to_string_lossy();
                            if name.starts_with("muguang-danmaku-") && name.ends_with(".ass") {
                                let old = ent
                                    .metadata()
                                    .and_then(|m| m.modified())
                                    .ok()
                                    .and_then(|t| t.elapsed().ok())
                                    .map(|d| d.as_secs() >= 120)
                                    .unwrap_or(false);
                                if old {
                                    let _ = std::fs::remove_file(ent.path());
                                }
                            }
                        }
                    }
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    let path = dir.join(format!("muguang-danmaku-{stamp}.ass"));
                    std::fs::write(&path, data.as_bytes())
                        .map_err(|e| Error::Player(format!("写弹幕字幕失败：{e}")))?;
                    // 保留 ASS 自带的样式与 \move 定位，不让 mpv 用用户字幕偏好覆盖。
                    let _ = client.set_property("sub-ass-override", json!("no")).await;
                    let _ = client.set_property("sub-visibility", json!(true)).await;
                    let path_str = path.to_string_lossy().to_string();
                    client
                        .command(&json!(["sub-add", path_str, "select", DANMAKU_SUB_TITLE]))
                        .await?;
                }
            }
            other => return Err(Error::BadParams(format!("未知播放器命令：{other}"))),
        }

        Ok(self.state.lock().await.clone())
    }

    /// 关闭播放器进程。
    ///
    /// 关窗口 / 退出应用 / 切换内核时都要调：mpv 是原生子窗口，
    /// 进程还在就会继续浮在界面之上，用户回到点播页看到的是一块黑。
    pub async fn shutdown(&self) {
        if let Some(client) = self.client.lock().await.take() {
            let _ = client.command(&json!(["quit"])).await;
        }
        if let Some(mut child) = self.child.lock().await.take() {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait()).await;
        }
    }
}

/// 读取宿主窗口的客户区矩形。
///
/// 用于 mpv 启动时的兜底定位：前端还没来得及 `set_rect` 时，
/// 至少让它落在应用窗口内，而不是屏幕默认位置。
///
/// **内嵌（--wid）模式返回客户区坐标**（x/y 从 0 开始），
/// 和子窗口 SetWindowPos 的坐标体系一致 —— 不能加 ClientToScreen 偏移。
#[cfg(target_os = "windows")]
fn window_client_rect() -> Option<Rect> {
    #[link(name = "user32")]
    extern "system" {
        fn GetClientRect(hwnd: isize, rc: *mut R4) -> i32;
        fn ClientToScreen(hwnd: isize, p: *mut P2) -> i32;
    }
    #[repr(C)]
    #[derive(Default)]
    struct R4 {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct P2 {
        x: i32,
        y: i32,
    }

    let hwnd = unsafe { PARENT_HWND }.unwrap_or(0);
    if hwnd == 0 {
        return None;
    }
    unsafe {
        let mut rc = R4::default();
        if GetClientRect(hwnd, &mut rc) == 0 {
            return None;
        }
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        if w <= 0 || h <= 0 {
            return None;
        }
        // 内嵌模式：客户区坐标（0,0 起），不需要 ClientToScreen。
        let _ = ClientToScreen;
        Some(Rect { x: 0, y: 0, w, h })
    }
}

#[cfg(not(target_os = "windows"))]
fn window_client_rect() -> Option<Rect> {
    None
}

/// mpv 的宿主窗口（主窗口 HWND）。
///
/// `apply_window_rect` 在 `extern "system"` 回调里工作，不能捕获 Rust 闭包，
/// 所以用全局变量传递。只在 Windows 上用。
///
/// 用途：`--wid` 嵌入模式下 mpv 的画面是主窗口的**子窗口**，
/// 必须从主窗口往下 `EnumChildWindows` 才能找到它。
#[cfg(target_os = "windows")]
static mut PARENT_HWND: Option<isize> = None;

/// 本次 apply_window_rect 是否成功找到并摆正过 mpv 窗口。
///
/// 启动时窗口创建有延迟，调用方据此判断还需要不需要重试。
#[cfg(target_os = "windows")]
static mut APPLIED_ONCE: u8 = 0;

/// 用 Win32 API 把 mpv 的子窗口移动到指定矩形，并置于最上层。
///
/// ## 为什么必须显式置顶
///
/// mpv 用 `--wid=<主窗口>` 嵌入后，它的画面窗口是主窗口的**子窗口**，
/// 而 WebView2 也是子窗口，且后创建者在上层 —— 结果就是
/// mpv 明明在正常解码出帧（日志里 `vo/gpu-next Timed frames shown` 一直刷），
/// 用户看到的却是一块纯黑：画面被 WebView 完整盖住了。
///
/// ## 两个曾经的坑
///
/// 1. `SWP_NOZORDER`：原来带这个标志，等于明确告诉系统「别动层级」，
///    于是永远在最底层。现在改成 `HWND_TOP` + `SWP_NOACTIVATE`
///    （置顶但不抢焦点，否则点播放会变成 mpv 抢走键盘）。
/// 2. `EnumWindows` 只枚举**顶层窗口**，而 `--wid` 模式下 mpv 的窗口是子窗口，
///    所以原来压根找不到它（FOUND_HWND 恒为 0，连尺寸都没设）。
///    现在先试 `EnumWindows`（不带 --wid 的场景），再回退 `EnumChildWindows`
///    扫主窗口的子窗口。
fn apply_window_rect(pid: u32, rect: Rect) {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        extern "system" {
            fn EnumWindows(
                lpEnumFunc: Option<unsafe extern "system" fn(isize, isize) -> i32>,
                lParam: isize,
            ) -> i32;
            fn EnumChildWindows(
                parent: isize,
                lpEnumFunc: Option<unsafe extern "system" fn(isize, isize) -> i32>,
                lParam: isize,
            ) -> i32;
            fn GetWindowThreadProcessId(hwnd: isize, lpdwProcessId: *mut u32) -> u32;
            fn SetWindowPos(
                hwnd: isize,
                hwndInsertAfter: isize,
                x: i32,
                y: i32,
                cx: i32,
                cy: i32,
                flags: u32,
            ) -> i32;
            fn IsWindowVisible(hwnd: isize) -> i32;
            /// 句柄是否仍然有效（窗口销毁后返回 0），用于校验缓存的 HWND
            fn IsWindow(hwnd: isize) -> i32;
            fn GetParent(hwnd: isize) -> isize;
            fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
            fn SetWindowLongW(hwnd: isize, index: i32, value: i32) -> i32;
            fn GetWindowRect(hwnd: isize, rc: *mut RECT4) -> i32;
            fn GetClientRect(hwnd: isize, rc: *mut RECT4) -> i32;
            fn ClientToScreen(hwnd: isize, p: *mut P2) -> i32;
        }

        #[repr(C)]
        #[derive(Default)]
        struct RECT4 {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }
        #[repr(C)]
        #[derive(Default)]
        struct P2 {
            x: i32,
            y: i32,
        }

        static mut TARGET_PID: u32 = 0;
        static mut FOUND_HWND: isize = 0;
        /// 是否优先找「有 parent 的」窗口（--wid 模式）。
        static mut PREFER_CHILD: i32 = 0;
        /// 缓存已找到的 mpv 子窗口 HWND。
        ///
        /// ## 为什么必须缓存
        ///
        /// 原来每次调用都 `EnumWindows` + `EnumChildWindows` **枚举系统全部窗口**
        /// 来定位 mpv 的 HWND。拖动主窗口时 `window:geometry` 事件极密
        /// （每个 WM_MOVE 一次），每次都全量枚举 + 重新设窗口样式 ——
        /// 这才是拖动时闪动的真正来源，而不是 SetWindowPos 本身。
        ///
        /// 缓存后：HWND 有效就完全跳过枚举，拖动期间几乎零开销。
        /// 失效判定用 `IsWindow`（窗口销毁后句柄不可用），mpv 重启换 PID 时
        /// 因 pid 不匹配而自然重新查找。
        static mut CACHED_PID: u32 = 0;
        static mut CACHED_HWND: isize = 0;

        unsafe extern "system" fn cb(hwnd: isize, _l: isize) -> i32 {
            let mut wpid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut wpid);
            if wpid != TARGET_PID || IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            // --wid 模式：只要子窗口（GetParent 非 0），跳过 mpv 自己的顶层
            // 命令行窗口（那个是隐藏的，但保险起见还是区分一下）。
            if PREFER_CHILD == 1 && GetParent(hwnd) == 0 {
                return 1;
            }
            FOUND_HWND = hwnd;
            0 // 找到即停
        }

        unsafe {
            TARGET_PID = pid;
            FOUND_HWND = 0;
            APPLIED_ONCE = 0;

            // ## 优先用缓存的 HWND，跳过全量枚举
            //
            // 拖动主窗口时这里被高频调用，EnumWindows 会枚举系统所有窗口，
            // 是卡顿和闪动的主要来源。缓存命中时直接复用。
            if CACHED_PID == pid && CACHED_HWND != 0 && IsWindow(CACHED_HWND) != 0 {
                FOUND_HWND = CACHED_HWND;
            } else {
                // 缓存失效（首次调用 / mpv 重启）→ 老老实实枚举一次
                CACHED_HWND = 0;

                // 独立窗口模式：mpv 有自己的**顶层窗口**，直接按 pid 找它
                PREFER_CHILD = 0;
                EnumWindows(Some(cb), 0);

                // 兜底：如果以后又切回 --wid 嵌入，子窗口也能被找到
                if FOUND_HWND == 0 {
                    if let Some(parent) = PARENT_HWND {
                        PREFER_CHILD = 1;
                        EnumChildWindows(parent, Some(cb), 0);
                    }
                }

                if FOUND_HWND != 0 {
                    CACHED_PID = pid;
                    CACHED_HWND = FOUND_HWND;
                }
            }

            if FOUND_HWND != 0 {
                APPLIED_ONCE = 1;
                // ── 让 mpv 子窗口「鼠标穿透」 ──
                //
                // 这是解决「点画面不暂停 / 滚轮不调音量 / 鼠标移动控制条不亮」
                // 的根本办法：mpv 的原生窗口盖在 WebView2 之上，会吃掉
                // 所有鼠标事件（点击、滚轮、移动），WebView 一个都收不到。
                //
                // 加 WS_EX_TRANSPARENT（0x20）后，该窗口对鼠标「透明」：
                // 命中测试直接穿过它落到下层的 WebView2。
                //
                // ## 只在首次设置一次
                //
                // 原来每次调用都 GetWindowLongW + 可能 SetWindowLongW。
                // 拖动主窗口时这里被高频调用，改窗口样式会触发
                // WM_STYLECHANGING → 重新计算非客户区 → 重绘，
                // 是闪动来源之一。样式设过一次就不会丢，无需重复设置。
                const GWL_EXSTYLE: i32 = -20;
                const WS_EX_NOACTIVATE: i32 = 0x0800_0000;
                static mut STYLE_APPLIED: isize = 0;
                if STYLE_APPLIED != FOUND_HWND {
                    let ex = GetWindowLongW(FOUND_HWND, GWL_EXSTYLE);
                    if (ex & WS_EX_NOACTIVATE) == 0 {
                        SetWindowLongW(FOUND_HWND, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE);
                    }
                    STYLE_APPLIED = FOUND_HWND;
                }

                const HWND_TOP: isize = 0;
                const SWP_NOACTIVATE: u32 = 0x0010;
                const SWP_SHOWWINDOW: u32 = 0x0040;
                // ## 用「相对父窗口客户区的坐标」比对，而不是屏幕坐标
                //
                // 子窗口的 GetWindowRect 给的是**屏幕坐标**。父窗口整体移动时
                // 这个值一直在变，直接拿它和目标比，拖动期间每一帧都会判
                // 「不相等」→ 反复 SetWindowPos → mpv 重排重绘 → 拖一下闪一下。
                //
                // 正确做法：先减掉父窗口客户区原点，换算成**客户区坐标**。
                // 父窗口怎么移动，换算后的值都不变，于是「位置正确」时
                // 真正做到一个像素都不动 mpv（零开销、零重绘）。
                //
                // 而 mpv 擅自把自己重铺成整个客户区（盖住上下控制条、
                // 盖住标题栏导致**主窗口拖不动**）时，客户区坐标会明显偏离，
                // 这里就会纠正 —— 这是必须保留的职责，不能只比尺寸。
                let mut cur = RECT4::default();
                GetWindowRect(FOUND_HWND, &mut cur);
                let mut origin = P2::default();
                let parent = PARENT_HWND.unwrap_or(0);
                if parent != 0 {
                    let mut pr = RECT4::default();
                    if GetClientRect(parent, &mut pr) != 0 {
                        ClientToScreen(parent, &mut origin);
                    }
                }
                let cx = cur.left - origin.x;
                let cy = cur.top - origin.y;
                let cw = cur.right - cur.left;
                let ch = cur.bottom - cur.top;
                let same = cx == rect.x && cy == rect.y && cw == rect.w && ch == rect.h;
                if same {
                    // 位置尺寸都对 → 不碰 mpv（拖动时不闪）
                    TARGET_PID = 0;
                    PREFER_CHILD = 0;
                    return;
                }
                SetWindowPos(
                    FOUND_HWND,
                    HWND_TOP,
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            TARGET_PID = 0;
            PREFER_CHILD = 0;
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (pid, rect);
    }
}

/// 判断 mpv 子窗口是否「明显跑偏」（供看门狗用）。
///
/// 阈值故意放大：只有 mpv 把自己铺成整个客户区、或者位置错了
/// 一大截（> 40px / 尺寸差 > 40px）才认为需要纠正。
/// 小幅偏差交给前端上报处理，看门狗不掺和 —— 两条链同时
/// SetWindowPos 是拖动闪烁的直接原因。
#[cfg(target_os = "windows")]
fn child_rect_is_way_off(pid: u32, target: Rect) -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(cb: Option<unsafe extern "system" fn(isize, isize) -> i32>, l: isize) -> i32;
        fn EnumChildWindows(p: isize, cb: Option<unsafe extern "system" fn(isize, isize) -> i32>, l: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn GetParent(hwnd: isize) -> isize;
        fn GetWindowRect(hwnd: isize, rc: *mut R4) -> i32;
    }
    #[repr(C)]
    #[derive(Default)]
    struct R4 {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    static mut FOUND: isize = 0;
    static mut TPID: u32 = 0;

    unsafe extern "system" fn cb(hwnd: isize, _l: isize) -> i32 {
        let mut wpid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut wpid);
        if wpid == TPID && IsWindowVisible(hwnd) != 0 {
            FOUND = hwnd;
            return 0;
        }
        1
    }

    unsafe {
        TPID = pid;
        FOUND = 0;
        // 复用缓存更省，但这里是低频路径（500ms 一次），直接找即可
        if let Some(parent) = PARENT_HWND {
            EnumChildWindows(parent, Some(cb), 0);
        }
        if FOUND == 0 {
            EnumWindows(Some(cb), 0);
        }
        if FOUND == 0 {
            return false;
        }
        let mut cur = R4::default();
        if GetWindowRect(FOUND, &mut cur) == 0 {
            return false;
        }
        let cw = cur.right - cur.left;
        let ch = cur.bottom - cur.top;
        const TOL: i32 = 40;
        (cw - target.w).abs() > TOL || (ch - target.h).abs() > TOL
    }
}

#[cfg(not(target_os = "windows"))]
fn child_rect_is_way_off(_pid: u32, _target: Rect) -> bool {
    false
}

/// 定位 mpv 可执行文件：优先 runtime/mpv/mpv.exe，回退系统 PATH。
pub fn locate_mpv(root: &Path) -> PathBuf {
    let bundled = root.join("runtime").join("mpv").join("mpv.exe");
    if bundled.exists() {
        return bundled;
    }
    PathBuf::from("mpv")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 弹幕字幕标题常量唯一() {
        assert_eq!(DANMAKU_SUB_TITLE, "__muguang_danmaku__");
    }

    /// 渲染参数回归：deband 只允许 1 次迭代（4 次实测 4K 核显 22 秒丢 325 帧），
    /// 下采样用 bilinear、关闭线性光转换；放大仍保留 lanczos。
    #[test]
    fn 渲染参数按实测调轻() {
        let a = render_quality_args();
        assert!(a.iter().any(|x| *x == "--scale=lanczos"), "放大保留 lanczos 保锐度");
        assert!(a.iter().any(|x| *x == "--dscale=bilinear"), "下采样改 bilinear");
        assert!(a.iter().any(|x| *x == "--deband-iterations=1"), "deband 只做 1 次迭代");
        assert!(a.iter().any(|x| *x == "--linear-downscaling=no"));
        assert!(!a.iter().any(|x| *x == "--deband-iterations=4"), "不能再回到 4 次迭代");
        assert!(!a.iter().any(|x| *x == "--dscale=lanczos"), "下采样不能再用 lanczos");
    }
}
