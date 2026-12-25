<a name="top"></a>

<div align="center">

<img src="docs/assets/banner.svg" alt="暮光桌面版 TVBox" width="100%" />

<br />

# 暮光桌面版 TVBox

**把手机端 TVBox 的订阅体系，搬进 Windows 客厅**

Windows 10/11 桌面影音聚合中心 · Tauri 2 + Rust 内核 + WebView2 大屏 UI

<br />

[![Release](https://img.shields.io/github/v/release/HF208/muguang-desktop-tvbox?style=flat-square&label=release&color=4f8cff)](https://github.com/HF208/muguang-desktop-tvbox/releases)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-4f8cff?style=flat-square)](https://github.com/HF208/muguang-desktop-tvbox/releases)
[![Tauri](https://img.shields.io/badge/Tauri-2-7c6cff?style=flat-square)](https://tauri.app)
[![Rust](https://img.shields.io/badge/Rust-1.77.2%2B-7c6cff?style=flat-square)](https://www.rust-lang.org)

<br />

[**⬇ 下载**](#download) · [**✨ 特性**](#features) · [**🆕 更新**](#updates) · [**📋 能力**](#capabilities) · [**🏗 架构**](#architecture) · [**🎯 设计决策**](#decisions) · [**🛠 开发**](#development)

</div>

---

<div align="center">

### 一个面向大屏 / 客厅的 TVBox 桌面移植

把手机端 TVBox 的订阅体系与四类源执行器搬到 Windows，用原生 mpv 作为播放器、Tauri 作为外壳，适合大屏 / 客厅场景（10-foot UI + 四向焦点导航）。

</div>

---

<a name="download"></a>

## 📥 下载安装

> 本仓库不在线上存放二进制；安装包请到 [**Releases**](https://github.com/HF208/muguang-desktop-tvbox/releases) 下载。

<table>
<tr>
<th>版本</th>
<th>安装包</th>
<th>体积</th>
<th>MD5 校验</th>
</tr>
<tr>
<td><b>v0.2.1</b>（最新）</td>
<td><a href="https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.1/muguang-v0.2.1.7z">muguang-v0.2.1.7z</a></td>
<td><b>207.6 MB</b>（整卷）</td>
<td><code>5CAD3C916B8F4E5B46DDF4E44F30A930</code></td>
</tr>
<tr>
<td>v0.2.0（旧版）</td>
<td><a href="https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.0/muguang-v0.2.0.7z">muguang-v0.2.0.7z</a></td>
<td>215.3 MB（整卷）</td>
<td><code>E59EED12ED3157C7942A29EE796B26E4</code></td>
</tr>
<tr>
<td>v0.1.2（旧版）</td>
<td><a href="https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.1.2/muguang-v0.1.2.7z">muguang-v0.1.2.7z</a></td>
<td>208.6 MB（整卷）</td>
<td><code>110E6CD65326832B97AF176990ABF7D3</code></td>
</tr>
<tr>
<td>v0.1.1（旧版）</td>
<td><a href="https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.1.1/muguang-v0.1.1.7z">muguang-v0.1.1.7z</a></td>
<td>162.5 MB（整卷）</td>
<td><code>4FDAA93A47CCACACE3FCEBED58C768C1</code></td>
</tr>
</table>

<div align="center">

[![下载 v0.2.1](https://img.shields.io/badge/⬇_下载-muguang--v0.2.1.7z-4f8cff?style=for-the-badge)](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.1/muguang-v0.2.1.7z)

</div>

### 下载步骤

> Windows，需先安装 [7-Zip](https://www.7-zip.org/)。

```diff
+ 1. 下载 muguang-v0.2.1.7z
+ 2. 右键 → 7-Zip → 解压到任意目录
+ 3. 双击 暮光.exe 即可运行（便携版，无需安装）
```

> [!IMPORTANT]
> **解压后请保持目录结构完整**：`runtime/`、`sidecars/`、`dist/` 与 `暮光.exe` 同级，否则 JAR / Python / JS 源将无法启动。

```
暮光桌面版 TVBox/
├─ 暮光.exe
├─ runtime/      mpv · jre · python · node
├─ sidecars/     python-host · drpy-host · schema
└─ dist/         前端静态资源
```

> [!NOTE]
> **压缩包为空壳包**：不含任何订阅、观看历史与缓存，首次启动会弹出免责声明。内置豆瓣源，零订阅也能看到首页推荐。
> mpv 播放器与 JRE / Python / Node 运行时均已随包提供，**解压即可离线播放，无需联网下载**。

---

<a name="features"></a>

## ✨ 核心特性

<table>
<tr>
<td width="33%" valign="top">

### 🎬 四类源执行器

**JS · Python · drpy · JAR**

复用存量 TVBox 源，NDJSON JSON-RPC 协议，进程池隔离。

</td>
<td width="33%" valign="top">

### 📺 10-foot UI

**几何四向焦点导航**

大屏 / 客厅场景，遥控器友好；焦点移动由几何引擎计算。

</td>
<td width="33%" valign="top">

### 🎞️ mpv 嵌入播放

**`--wid` + SetWindowPos**

原生 mpv 子窗口嵌入；HEVC / HLS+TS / PGS 字幕不再受 WebView2 `<video>` 限制。

</td>
</tr>
<tr>
<td width="33%" valign="top">

### 📡 直播多协议

**组播中继 · 频道探测 · EPG**

udp/rtp → 本地 HTTP，频道健康探测，XMLTV 时区归一。

</td>
<td width="33%" valign="top">

### 🔍 多源聚合搜索

**全并发 · 谁有出谁**

单源独立超时，失败可解释，跨源同名去重。

</td>
<td width="33%" valign="top">

### 🛡️ 订阅自动回滚

**A/B 双版本**

解析成功且至少 1 个可用源才提交，否则静默回滚。

</td>
</tr>
</table>

---

<a name="updates"></a>

## 🆕 更新内容

<details open>
<summary><b>v0.2.1</b> · 2026/12/25 · 9 项修复与新增</summary>

<br />

**1. 网盘站点修复（重要）**

订阅里的网盘站点（夸克 / UC / 百度 / 123 云盘 …）以前点进去打不开、没有选集。根因是宿主把网盘源的 JSON 复合 id 按逗号拆成多段交给详情接口，源直接抛 `JSONException`；现已按单条结构化 id 传递，详情与播放恢复正常。

**2. 网盘站点支持进文件夹**

网盘源不是影片目录而是文件夹浏览器。列表现在区分「文件夹 / 文件」：点文件夹进入下一层，顶部有「返回上一级」；从播放页返回后仍停在原目录。文件夹不再被当成影片去打开空详情页。

**3. 网盘凭据自愈**

启动时、以及每次调用网盘源之前，都会把「网盘」面板里已登录的账号落成源需要的 cookie 文件（`%TEMP%\tvbox-ext\TVBox\`）。临时目录被系统清理后自动补齐，不再出现「明明登录了却提示未登录」。

**4. 点播分类：不强制造父分类**

只有子分类、没有父分类的站点不再被硬套「电影 / 动漫 / 其他」父级，站点返回的分类原样平铺，每个都能直接点开。

**5. 搜索：切换订阅后按新订阅重新搜索**

不再显示上一个订阅的结果，迟到的旧订阅结果会按请求序号丢弃。

**6. 订阅：支持导入本地 py / js 脚本源**

订阅页新增「本地脚本源」区块，可选文件夹递归扫描 `.py` / `.js` / `.mjs`，也可直接多选脚本文件；本地源随订阅切换保留。

**7. 直播：本地文件源与自然序**

直播源支持选择本地文件（m3u / m3u8 / txt）；频道按自然序排列（`CCTV-2` 排在 `CCTV-10` 前，中文按拼音）；内置内核解码失败自动切 mpv，覆盖本地视频 / 点播 / 直播。

**8. 本地视频：中文路径与内核切换**

修复中文路径本地视频无法播放（按 UTF-8 字节编码并保留盘符冒号）；mpv 与内置内核切换时本地路径双向归一化（`asset://` ↔ `file://`），切换后从原进度接着播。

**9. 界面细节**

分页「上一页 / 下一页 / 首页 / 跳转」按钮恢复手型光标；网盘文件夹卡片加「文件夹」标识；「检查更新」的更新要点改为带序号列表。

> 本版安装包仍为**空壳包**：不含任何订阅、网盘账号、观看历史与缓存。

</details>

<details>
<summary><b>v0.2.0</b> · 2026/12/24 · 10 项修复与新增</summary>

<br />

**1. 新增网盘「免转存直连云播」（夸克 / UC / 百度）与网盘账号独立页面**

**夸克 / UC**：宿主侧直接向官方 `file/download` 换取 CDN 直链并交宿主 `StreamProxy` 透传 Range（不再经源 JVM 里的本机代理管道，拖动/长时间播放更稳，也不依赖那只 JVM 一直活着）。**百度**：按 WinBox 同款 fty 签名法调用 `share/list` 取 `dlink` 直连播放（免转存，`baidu-fty-direct`）；签名接口被风控/未命中时如实提示失败，并明确建议改用同线路的「百度原画」（会先转存到你的网盘再播），不会偷偷冒充免转存。左侧导航新增一级入口「网盘」：支持百度 / 夸克 / UC / UC TV 一键登录（官方页面扫码，凭据自动保存），启动时自动把已保存的 Cookie 重新落盘，修复「重启或清理临时目录后网盘站点有详情但 0 集 / 播不了」。

**2. mpv 弹幕改为整集 ASS 字幕轨，横向滚动分轨不叠字**

原来用 `show-text` 把 6 条弹幕上下堆叠在左上角。现在按整集生成标准 ASS 字幕（`\move` 从右往左、按轨道分行避开标题栏、同轨防追尾），由 libass 直接合成在画面上，暂停/拖动与时间轴自动对齐。弹幕面板的字号 / 透明度 / 区域 / 速度全部实时联动；生成加 200ms 防抖，后端串行重挂载且只清理 120 秒前的临时字幕，修复拖动设置时字幕轨丢失。

**3. 修复 4K 片源片头一卡一卡（mpv 渲染参数调优）**

逐项消融实测后调轻渲染管线：去色带 `deband` 迭代 4→1、降采样改 `bilinear`、关闭 `linear-downscaling` 等（本机核显 4K 3840×1608 原先 22 秒 325 次晚帧丢帧 → 0 次），保留放大 lanczos 锐度。

**4. 修复进度条不随拖动同步（内置与 mpv 双内核）**

mpv 进度推送改为常驻循环、按字段变化广播（暂停中拖动也立刻回传新位置）；忽略 seek 过程中的 `time-pos=null`；前端拖动加指针捕获、松手取消防抖中的快速 seek，等待目标位置的兜底计时改为从松手起固定 5 秒；内置内核补听 `seeking`/`seeked`/`emptied`，拖动后立即回报新位置。

**5. 修复切换下一集后「时长不动」/ 位置串集**

切集时清空上一集遗留的续播目标、拖动状态和旧时长，新一集从头起播并正常刷新总时长；mpv 事件订阅遇到积压（Lagged）不再永久退出；续播只发一次并做被动监控（最长 12 秒），不再每 500ms 盲发最多 12 次；旧文件迟到的 `end-file` 不再把新一集误标成暂停。

**6. 修复最小化后被启动兜底逻辑拉回主界面**

新增 `ui_ready` 握手：前端首帧就绪后停止启动期窗口纠正循环；最小化按钮改走专用命令 `window_minimize`，用户主动最小化后窗口保持最小化。

**7. 播放内核切换改为「图标 + 浮层」**

控制条只显示一个解码芯片图标（mpv 时高亮），点开浮层在「mpv（默认）/ 内置」之间选择，当前项高亮，切换后接着当前进度继续并记住本片选择。

**8. 全局视觉升级与页面改版**

影院深色底色 + 蓝紫→青蓝强调渐变；侧边栏、标题栏（去掉冗余品牌字）、关于页改版；详情页「播放源 / 选集」不再挤在一起；搜索按「当前订阅」作用域且记住用户手动选择；新增播放器深色重设计样式。

**9. 历史续播与网盘源适配修复**

历史记录同时保存线路名（TVBox `vod_play_from`）与请求头，网盘 JAR 源续播 / 换集不再因缺 flag 或 Cookie 变 0 条地址；续播等文件真正 loaded 再定位，避免超时重复 seek；修复内置解码失败回退 mpv 时丢进度。

**10. 检查更新展示「本次更新内容」**

关于页「检查更新」在版本比对之外显示当前版本的更新要点（内置常量，离线/限流也可看）；README 更新日志与下载区同步到 v0.2.0。

> 同期改进：Rust 库单元测试 229 项通过（0 失败）；Guard 壳与 JVM 运行时继续加固（DEX 常量池修复、共享 JVM 重启、TextUtils 桩补全等）。

</details>

<details>
<summary><b>v0.1.2</b> · 2026/12/21 · 6 项修复</summary>

<br />

**1. 修复大量点播站点「能进详情页但点播放没反应」**

TVBox 源的 `playerContent` 里 `url` 常是 `[清晰度名, 地址, …]` 数组、`header` 常是 JSON 字符串，此前任一形态都会让整条播放地址被静默丢弃（日志表现「播放 ok：0 条地址」）。现在数组会展开成多条清晰度地址依次尝试，字符串头也能正确解析；实测瓜子影视、哔哩合集、木偶等站点详情页可正常列出集数并起播。`contentType` 同时兼容源侧的 `format` 写法。

**2. 修复内置 JRE 缺字符集模块导致整站详情失败**

jlink 裁剪时漏了 `jdk.charsets` / `jdk.localedata`，凡按 gb2312 / Big5 解码的站点（如柠檬）搜索有结果但详情必崩。已重建为 27 模块 JRE 并随包分发。

**3. 修复加固壳站点 `ClassFormatError` 无法进入**

dex2jar 对个别 dex 会固定写出非法 class（常量池里重复的 tag 字节），引用它的 XBPQ 系站点（如 🎀港城影视）整站详情失败。DEX→JAR 转换后新增常量池校验与自动修复，启动时日志可见修复计数。

**4. 修复「关于」页系统版本乱码**

原先用 `cmd /c ver` 取 Windows 版本，中文系统下其输出为 GBK，按 UTF-8 解码后「版本」二字显示乱码。改为直接读注册表（`CurrentBuildNumber` + `UBR`），输出纯 ASCII 的 `10.0.22000.2538` 式完整版本号。

**5. 修复下载版「切到 mpv 毫无反应」（内置能播、mpv 不能播）**

`vulkan-1.dll` 是 `mpv.exe` 的**静态导入**（实测 PE 导入表：47 个静态导入、0 个延迟导入），缺失时 Windows 加载器直接以 `0xc0000135` 终止进程，连 `--version` 都跑不起来。而 mpv 官方包不含该 DLL，原先靠联网补齐，其唯一 LunarG 直链（`1.3.296.0`）**已被下线（404）**——凡系统未装 Vulkan 运行时的机器必然失败。本机 `System32` 有该 DLL 故无法复现，这正是「开发者能播、用户不能播」的原因。现已把 mpv 完整内置进发布包（离线即用），并修正下载兜底链的失效地址。

**6. 修复「设置里切了 mpv，打开片子又变回内置」**

按片记忆内核的逻辑有两个缺陷：落盘时无条件写入，首次挂载就把**默认值** `builtin` 记成「本片用户的选择」；恢复时又用 `setPlayerEngine` 写**全局**偏好，让单部片的历史记录反向覆盖用户在设置里选的 mpv。现在只有真实操作（手动切换 / 内置解码失败自动回退）才会被记住，恢复只改本页状态、不再污染全局；记忆键升版并清理旧值，避免已被固化的旧记录继续覆盖新选择。

> 同期改进：新增 17 个回归测试（共 186 项通过）；`runtime/README.md` 记录 JRE 必须包含的模块清单与字符集事故说明。

</details>

<details>
<summary><b>v0.1.1</b> · 2026/12/19 · 4 项更新</summary>

<br />

**1. 修复用户桌面不能使用 mpv 播放问题**

播放器定位改为「随包 `runtime/mpv/mpv.exe` 优先、系统 PATH 兜底」，桌面上不再因工作目录不同而找不到 mpv；嵌入（`--wid`）与独立窗口两种模式均可在桌面环境正常起播。

**2. 新增嗷呜 / 王二小 / 饭太硬 / 摸鱼儿等点播订阅**

四类加固壳（`wexshinidie` / `ftyshinidie` / `FishGuard`）订阅均可用，配套修复了壳运行时根因：`TextUtils` 桩补全、dex2jar 类路径推导、空壳 `Proxy`/`Danmaku` 遮蔽解密实现（子优先加载）。

**3. 修复直播源不随点播订阅同步问题**

切换订阅时同步重建直播分组；`live_groups` 按当前订阅 `origin` 过滤，独立直播源与历史分组保留，不再出现「切了订阅直播页还是旧的」。

**4. 新增直播界面臻彩画质增强功能**

直播与点播共用同一套画质增强开关（记忆值），mpv 侧通过 `--vf` 滤镜链下发，内置内核回退 CSS filter；播放页与直播页均有独立入口。

> 同期修复：DEX→JAR 转换竞态（多站点并发转换会破坏缓存，导致整组站点无法搜索），改为全局串行 + 启动后台预转换；搜索慢源自动降权；豆瓣元数据源宿主侧搜索兜底。

</details>

---

<a name="architecture"></a>

## 🏗 技术架构

```mermaid
flowchart LR
    A["前端<br/>React 18 + TS"] -->|IPC| B["Rust 主控<br/>Tauri 2"]
    B --> C["进程池<br/>硬超时 / 熔断"]
    C --> D["Python 宿主"]
    C --> E["Node 宿主<br/>drpy / js"]
    C --> F["Java 宿主<br/>内置 JRE"]
    B --> G["mpv 嵌入<br/>--wid"]
    B --> H["直播中继<br/>udp/rtp → HTTP"]
```

### 技术栈

| 层 | 技术 |
|:---|:---|
| 外壳 | Tauri 2 |
| 内核 | Rust 1.77.2+ |
| 渲染 | WebView2 |
| 前端 | React 18.3 + TypeScript 5.6 strict |
| 构建 | Vite 5.4 |
| 播放器 | mpv v0.42.0 |

<details>
<summary><b>完整目录结构（点击展开）</b></summary>

<br />

```text
暮光桌面版 TVBox/
├─ src/                        前端（React 18 + TS strict + Vite）
│  ├─ lib/types.ts             ★ 与 Rust model.rs 逐字对应的类型
│  ├─ lib/ipc.ts               ★ 唯一 IPC 通道 + 浏览器 mock 降级
│  ├─ hooks/useSpatialNav.ts   几何四向焦点导航引擎
│  ├─ components/              Focusable / Poster / Card / TopBar / SideNav / Toast / Icons
│  └─ pages/                   Home / Live / Vod / Detail / Player / Subs / Settings
├─ src-tauri/                  Rust 主控
│  └─ src/
│     ├─ model.rs              ★ 数据模型（改这里必须同步 types.ts）
│     ├─ runtime/              SourceRuntime trait + sidecar + 进程池
│     ├─ live/                 中继 / 播放列表 / 探测 / EPG
│     ├─ config/               订阅解析 + A/B 存储
│     ├─ player/               mpv 进程 + IPC + GPU 探测
│     └─ commands.rs           全部 Tauri 命令
├─ sidecars/
│  ├─ python-host/             Python 源宿主（含 TVBox 兼容层 pdfh/pdfa/req）
│  ├─ drpy-host/               Node 宿主（drpy + js 双模式，复用同一可执行文件）
│  └─ schema/                  协议样例
├─ java-host/                  JAR 源宿主（反射加载 spider.jar）
├─ runtime/                    ★ 运行时资源（mpv / jre / python / node，需自行放置）
├─ docs/IPC-CONTRACT.md        ★ 三方共享的唯一通信契约
└─ scripts/build.ps1           构建 + 便携目录 + 桌面快捷方式
```

</details>

---

<a name="capabilities"></a>

## 📋 能力矩阵

<details open>
<summary><b>已实现（骨架可跑通）· 16 项</b></summary>

<br />

| 能力 | 状态 | 代码位置 |
|:---|:---:|:---|
| Tauri 2 壳 + 10-foot UI + 四向焦点导航 | ✅ | `src/`、`src/hooks/useSpatialNav.ts` |
| 四语言源执行器（NDJSON JSON-RPC） | ✅ | `src-tauri/src/runtime/`、`sidecars/`、`java-host/` |
| 进程池：硬超时 / 熔断 / 退避重启 / 并发限流 | ✅ | `src-tauri/src/runtime/pool.rs` |
| mpv 嵌入播放（`--wid` + SetWindowPos 矩形同步） | ✅ | `src-tauri/src/player/` |
| **播放器按需下载**（多源+重试，包体 174→53MB） | ✅ | `src-tauri/src/assets.rs` |
| **播放地址解析**（`parse=1`：直链/JSON/Base64/JS 四级） | ✅ | `src-tauri/src/player/resolve.rs` |
| GPU / 硬解能力探测 | ✅ | `src-tauri/src/player/gpu.rs` |
| 组播中继（udp/rtp → 本地 HTTP + token） | ✅ | `src-tauri/src/live/relay.rs` |
| 直播源解析（m3u / txt，跨分组去重 + fallback 链） | ✅ | `src-tauri/src/live/playlist.rs` |
| 频道健康探测（并发 8 路，只读 32KB） | ✅ | `src-tauri/src/live/probe.rs` |
| **EPG**（XMLTV 解析 + 时区归一 + 正在播/接下来） | ✅ | `src-tauri/src/live/epg.rs` |
| **播放历史与进度记忆**（断点续播 + 接着看） | ✅ | `src-tauri/src/history.rs` |
| **多源聚合搜索**（全并发，谁有出谁） | ✅ | `src-tauri/src/aggregate.rs` |
| 订阅解析（json / md5 / html / txt + GBK + A/B 回滚） | ✅ | `src-tauri/src/config/` |
| **Win10 1809 LTSC / 1909 兼容**（WebView2 检测+静默安装+原生提示） | ✅ | `src-tauri/src/winsupport.rs` |
| 系统托盘（关闭即隐藏，左键唤起） | ✅ | `src-tauri/src/lib.rs` |

</details>

### 验证状态

| 项 | 结果 |
|:---|:---|
| Rust 编译 | ✅ 0 错误（警告均为预留 API） |
| Rust 单元测试 | ✅ **43/43 通过** |
| 前端 TypeScript 严格模式 | ✅ 通过 |
| 前端 Vite 构建 | ✅ 200KB JS / 27.8KB CSS |
| Python 宿主全链路 | ✅ `__init → search → detail → play → __ping` 实测通过 |
| Node 宿主全链路 | ✅ 同上，与 Python 宿主输出逐字一致 |
| Java 宿主全链路 | ✅ 用内置 JRE 实测通过（含 TVBox 的 `$$$`/`#`/`$` 拆分） |
| mpv 可执行 | ✅ v0.42.0 |
| **mpv 按需安装管线** | ✅ 端到端验证通过（取包→解压→清理→运行 `--version`） |
| 窗口显示 | ✅ 1690×908 @(115,62)，启动 13 秒后仍稳定 |
| 界面渲染 | ✅ 截图 96KB / 1161 种颜色 |
| 精简包启动 | ✅ 52.8MB，不含 mpv，7zr 就位可自愈 |
| 环境自检脚本 | ✅ 实测可用 |

<details>
<summary><b>单测覆盖的边界情况</b></summary>

<br />

这些是测试真正锁住的行为，不是装饰：

- `#EXTINF` 的属性值里含逗号（`group-title="央视,高清"`）不会把频道名截断
- 同名频道跨分组时合并为一张卡 + 多条 fallback 线路（而非重复卡片）
- txt 源里 `频道名 , url` 前后带空格时 URL 不被算错偏移
- 返回 HTML 错误页时**不按后缀**误判为 JSON
- GBK / UTF-8 自动识别
- XMLTV 时区混用（`+0800` / 无时区 / `+0000`）归一为同一时刻
- `Type:3` / `Type:4` 的屏蔽站点被跳过
- 播放地址解析：`//host/x.m3u8` 补协议、`/live/x` 补 host、`example.com` 占位被过滤
- Base64 混淆（`player_aaaa=`）能解开并取出 url
- **`#EXTM3U` 源必须走 `parse_m3u` 而非 `parse_txt`**（曾因此 bug 导致 m3u 订阅解析出 0 个频道）
- mpv 目录存在但缺 `mpv.exe` 时提示「缺少」而非「未安装」
- 自定义下载源文件会被读取，注释与空行被忽略
- UNC 共享路径（`\\server\share`）被识别为本地来源
- 系统版本 1803 不满足最低要求、1809 满足

</details>

<details>
<summary><b>播放历史的设计取舍</b></summary>

<br />

**按「站点 + vod_id」记录，而不是按播放 URL。** 同一个剧的播放地址会变（换线路、换 CDN），但 `vod_id` 稳定；按 URL 记会导致「换条线路后进度就丢了」。

**双重节流。** 前端每 10 秒最多上报一次（进度跳变 >30 秒时立即上报），后端再叠加「5 秒落盘间隔」。这样 mpv 每 250ms 一次推送也不会把磁盘打爆，崩溃时最多丢 5 秒进度。

**写入原子性。** 先写 `history.json.tmp` 再 `rename`，掉电不会产生半截 JSON。文件损坏时**直接丢弃重建**而不是让程序启动失败——历史属于可牺牲数据。

**上限 500 条，按最后观看时间淘汰。** 不做上限的话，长期使用后文件会无限增长。

</details>

<details>
<summary><b>聚合搜索的设计取舍</b></summary>

<br />

**全并发，单源独立超时（8 秒），全局兜底 15 秒。** 串行 10 个源 × 3 秒 = 30 秒，用户早走了；并发后总耗时约等于最慢的那一个源。

**限流 5 个并发。** 每个进程外源占 40–120MB，一次全拉会打爆内存。

**失败可解释。** 每个源返回自己的状态（ok/timeout/empty/error），UI 折叠显示「3 个源超时」而不是让用户干等。

**跨源同名去重。** 归一化去掉标点与空格后比较（`庆余年 第二季` == `《庆余年》：第二季`）。不去重的话用户会看到 6 个一模一样的卡片，以为软件出 bug。

</details>

---

<a name="decisions"></a>

## 🎯 关键设计决策

<details>
<summary><b>1. 为什么是 Tauri 2 而不是 Electron</b></summary>

<br />

- **播放器**：内置播放器是唯一真正影响框架选型的项。HEVC / HLS+TS / PGS 字幕在 WebView2 的 `<video>` 里支持极差，必须用 mpv。mpv 作为原生子窗口嵌入，Electron 的 WebView 不透明且无法让位，只能「叠一个无边框窗口」，体验差且难维护。
- **加固**：Electron 的 `app.asar` 是明文打包，前端代码可一键提取；Tauri 把前端资源编进 exe，可自定义 asset 解码器加密。
- **体积**：8–15MB vs 90MB+。

</details>

<details>
<summary><b>2. 为什么 JS 源也走 Node 而不是 rquickjs</b></summary>

<br />

TVBox 生态的 JS 源普遍依赖 cheerio / crypto-js / axios，QuickJS 沙箱跑不动，强行跑会表现为「源能加载但全部返回空」的隐蔽故障。Node 已是 drpy 的必需依赖，复用同一可执行文件（靠 `--mode js` 区分加载器）不增加任何分发体积，且进程级隔离比同进程沙箱更强。

</details>

<details>
<summary><b>3. 为什么超时后直接 kill 进程而不是优雅中断</b></summary>

<br />

Java / Python 源的死锁无法从外部可靠打断。`Thread.interrupt()` 对阻塞在 socket 读上的线程无效，`asyncio` 任务也可能卡在同步调用里。唯一可靠的恢复手段是杀进程重启，代价是冷启动（JVM 300–800ms），因此进程池要限制并发实例数（默认 6）。

</details>

<details>
<summary><b>4. 为什么组播要自建中继</b></summary>

<br />

Windows 上 `IP_ADD_MEMBERSHIP` 绑错网卡就永远收不到包，且**不报错**——这是最隐蔽的故障。自建中继换来四个能力：显式绑网卡、注入 Referer/Cookie、3 秒无数据熔断、原始组播地址不外泄（本地 HTTP + token）。HTTP 端只绑 `127.0.0.1`，因此不触发防火墙弹窗。

</details>

<details>
<summary><b>5. 为什么订阅要 A/B 双版本</b></summary>

<br />

一次坏配置能让整个 App 白屏，是同类产品最高频的线上事故。提交条件是「解析成功 **且** 至少 1 个可用源」，否则静默回滚到上一版（`snapshots/<id>/a.json` 与 `b.json` 互备）。

</details>

<details>
<summary><b>6. 哈希为什么不用 MD5</b></summary>

<br />

MD5 只能防下载损坏，**防不了投毒**——攻击者把配置和 md5 一起换掉就绕过。要防篡改必须用 Ed25519 配置签名（公钥烧进 exe）；只做增量更新则 `ETag`/`Last-Modified` 足够。

</details>

---

<a name="packages"></a>

## 📦 两种包体

<div align="center">

| | 精简版（`-Lite`） | 全量版 |
|:---|:---:|:---:|
| **体积** | **52.8 MB** | 174.4 MB |
| **播放器** | 首次播放时自动下载（约 33MB，多源+重试） | 已内置 |
| **适用** | 联网分发、网盘分享 | 内网、离线、优盘 |

</div>

差价的 121.6 MB 几乎全是 `mpv.exe`（静态链接了 ffmpeg，单文件 117 MB）。精简版首次点播放时会自动下载并解压到 `runtime/mpv/`，之后不再联网。

---

<a name="runtime"></a>

## ⚙️ 运行时资源

| 资源 | 路径 | 必需性 |
|:---|:---|:---|
| mpv | `runtime/mpv/mpv.exe` | **精简版首次播放时自动下载**；全量版已内置 |
| 7zr | `runtime/tools/7zr.exe` | 精简版必需（解压 mpv 包用，588KB） |
| JRE | `runtime/jre/bin/java.exe` | 仅 JAR 源需要（jlink 裁剪，42.8MB） |
| Python | `runtime/python/python.exe` | 仅 Python 源需要 |
| Node | `runtime/node/node.exe` | 仅 JS / drpy 源需要 |

缺失的资源不会导致启动失败——对应的源在池里会返回明确的中文错误，播放器会提示「未安装」并给出自动/手动两条路。这是刻意的：**让用户第一眼看到界面**。

<details>
<summary><b>自动安装 mpv 的机制（精简版）</b></summary>

<br />

精简版首次点播放时，`assets.rs` 会：

1. 按下载源列表**逐源尝试**，每源重试 2 次，实时推送 `asset://progress` 进度
2. 下载/复制到 `runtime/.mpv-download/mpv.7z`
3. 用 `runtime/tools/7zr.exe` 解压（**不用 Rust 7z 库**——主流 crate 对 BCJ2 支持不完整，而 mpv 官方包恰好用了 BCJ2）
4. 清理 `manual.pdf` 等无关文件，校验 `mpv.exe` 存在

</details>

### 自定义下载源（重要）

上游 GitHub 直链会失效，也可能被网络拦截。把可用地址写进 `runtime/mpv-download-urls.txt`（每行一个，`#` 为注释），程序会**优先使用它**：

```text
# 内网镜像
https://mirror.corp.local/muguang/mpv-x86_64.7z
# 共享盘（支持 UNC）
\\fileserver\share\mpv-x86_64.7z
# 本地路径
D:\packages\mpv-x86_64.7z
```

支持三种本地来源：`file://` URI、裸盘符路径、UNC 共享路径——**内网离线部署**用它最省事。

<details>
<summary><b>独立验证 mpv 安装管线（不依赖 GUI）</b></summary>

<br />

```powershell
# 用现有 mpv 打包并验证整条管线
powershell -File scripts\verify-mpv-install.ps1 -MakeFromExisting

# 或用你自己的包
powershell -File scripts\verify-mpv-install.ps1 -Source D:\path\mpv-x86_64.7z
```

</details>

<details>
<summary><b>jlink 裁剪 JRE</b></summary>

<br />

```powershell
jlink --add-modules java.base,java.logging,java.net.http,java.naming,jdk.crypto.ec,java.sql,java.desktop `
      --strip-debug --compress=2 --no-header-files --no-man-pages `
      --output runtime\jre
```

产出 42.8MB。注意 JDK 17 的 `--compress` 只接受 `0|1|2`，`zip-6` 是 JDK 21 之后的语法，写错会直接失败。

</details>

---

<a name="development"></a>

## 🛠 开发

```powershell
# 0. 环境自检（推荐先跑一次，会告诉你缺什么、怎么补）
powershell -ExecutionPolicy Bypass -File scripts\check-env.ps1

# 1. 安装前端依赖
pnpm install

# 2. 开发模式（前端可单独在浏览器预览，ipc 自动降级 mock）
pnpm dev              # 仅前端，http://127.0.0.1:1420
pnpm tauri:dev        # 完整应用

# 3. 构建（两种分发形态，按场景选）
powershell -ExecutionPolicy Bypass -File scripts\build.ps1 -Lite
#    → dist-portable  约 53MB，不含播放器（首次播放时自动下载）
powershell -ExecutionPolicy Bypass -File scripts\build.ps1
#    → dist-portable  约 174MB，全量离线包（含 mpv）

# 4. 构建 NSIS 安装包
powershell -ExecutionPolicy Bypass -File scripts\build.ps1 -Bundle -Lite
```

> [!NOTE]
> 自动化脚本里 `tauri.conf.json` 的 `beforeBuildCommand` 故意留空。因为 Tauri CLI 通过 shell 调 `pnpm`，在 pnpm 以 `.mjs` 形式安装的环境（如本机）会因 `pnpm` 不在 PATH 而失败。构建脚本自行先跑 `vite build` 再调 `tauri build`。

---

<a name="requirements"></a>

## 🖥️ 系统要求

<div align="center">

| 要求 | 说明 |
|:---|:---|
| **Windows** | Windows 10 22H2 (19045) 及以上 / Windows 11 21H2+ |
| **WebView2 Runtime** | Win11 内置；Win10 由安装包自动下载安装 |
| **VC++ 运行时** | VC++ 2015–2022 x64 运行时（mpv / Python / JRE 都依赖） |
| **不支持** | Win7 / Win8.1（WebView2 已停止支持） |

</div>

---

<a name="limits"></a>

## ⚠️ 已知限制（骨架阶段）

> [!WARNING]
> 这些是当前阶段的已知取舍，不是遗漏。

1. `parse = 2` 的播放地址（需 WebView 跑站点加密 JS）**不支持**，UI 会标注「需解析」。`parse = 1` 已支持（四级嗅探策略）。
2. HTML 订阅的正则引擎是极简实现（只识别 `(group)` 与 `.*`），复杂规则请用 `list` + `fields` 选择器。
3. 单份订阅 > 8MB 会被拒绝，防止内存打爆。
4. 首页「发现的影片」是视觉占位数据，接入多源聚合后替换。
5. mpv 自动下载的**成功路径**依赖外网可达；国内网络下 GitHub 直链与公共镜像都可能失败，此时请用 `runtime/mpv-download-urls.txt` 指定内网源，或直接分发全量包。
6. `player_hw_mode` 的切换在**下次播放时**生效，不影响当前播放中的实例。

---

<a name="protocol"></a>

## 📄 协议

所有源执行器的通信契约见 [docs/IPC-CONTRACT.md](docs/IPC-CONTRACT.md)。

修改协议必须同时改三处：`docs/IPC-CONTRACT.md`、`src-tauri/src/model.rs`、`src/lib/types.ts`。

<br />

<div align="center">

**[⬆ 回到顶部](#top)**

<sub>为客厅大屏而做 · 暮光桌面版 TVBox</sub>

</div>
