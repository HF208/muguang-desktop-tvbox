<a name="top"></a>

<div align="center">

<img src="docs/assets/banner.svg" alt="暮光桌面版 TVBox" width="100%" />

### 把手机端 TVBox 的订阅体系，搬进 Windows 客厅

<p>
面向大屏 / 客厅场景的 Windows 桌面影音聚合中心<br />
四类源执行器 · 双播放内核 · 10-foot UI · 网盘 · 直播 · 聚合搜索
</p>

[![Release](https://img.shields.io/github/v/release/HF208/muguang-desktop-tvbox?style=for-the-badge&label=release&color=4f8cff&labelColor=0f172a)](https://github.com/HF208/muguang-desktop-tvbox/releases) [![Platform](https://img.shields.io/badge/Windows-10%20%7C%2011-4f8cff?style=for-the-badge&labelColor=0f172a)](https://github.com/HF208/muguang-desktop-tvbox/releases) [![Tauri](https://img.shields.io/badge/Tauri-2-7c6cff?style=for-the-badge&labelColor=0f172a)](https://tauri.app) [![Rust](https://img.shields.io/badge/Rust-1.77.2%2B-7c6cff?style=for-the-badge&labelColor=0f172a)](https://www.rust-lang.org)

<br />

[**📥 下载安装**](#download) &nbsp;·&nbsp; [**✨ 核心亮点**](#highlights) &nbsp;·&nbsp; [**🖼️ 界面预览**](#preview) &nbsp;·&nbsp; [**☕ 赞赏支持**](#donate) &nbsp;·&nbsp; [**🆕 更新日志**](#updates) &nbsp;·&nbsp; [**🏗️ 技术架构**](#architecture) &nbsp;·&nbsp; [**🛠️ 开发指南**](#development)

</div>

---

<a name="download"></a>

## 📥 下载安装

<p align="center"><sub>Windows 10 / 11 · 免安装便携版 · 解压即用 · 所有运行时随包提供</sub></p>

<div align="center">

[![下载 v0.2.13](https://img.shields.io/badge/⬇_下载_v0.2.13-muguang--v0.2.13.7z-4f8cff?style=for-the-badge&labelColor=0f172a)](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.13/muguang-v0.2.13.7z) [![GitHub Releases](https://img.shields.io/badge/全部版本-GitHub_Releases-7c6cff?style=for-the-badge&logo=github&labelColor=0f172a)](https://github.com/HF208/muguang-desktop-tvbox/releases)

</div>

| 📦 当前版本 | 🗜️ 安装包体积 | 🔐 MD5 校验 |
|:---:|:---:|:---:|
| **v0.2.13（最新）** | **207.6 MB** | `604F66ADEB9AE903EBB91464B077F4F0` |

> [!TIP]
> **正式发布包是空壳离线版**：不含任何订阅、网盘账号、Cookie、观看历史、偏好设置、缓存或日志记录，首次启动会弹出免责声明；内置豆瓣源，零订阅也能看到首页推荐。
> `mpv`、JRE、Python、Node 等运行时全部随包提供，**解压即用，无需联网下载**。

### 🚀 三步开始使用

| ① 下载 | ② 解压 | ③ 启动 |
|:---:|:---:|:---:|
| 下载 `muguang-v0.2.13.7z`<br /><sub>Windows 需先安装 [7-Zip](https://www.7-zip.org/)</sub> | 右键 → **7-Zip** → 解压到任意目录 | 双击 **暮光.exe** 即可运行<br /><sub>便携版，无需安装</sub> |

> [!IMPORTANT]
> **解压后请保持目录结构完整**：`runtime/`、`sidecars/`、`dist/` 必须与 `暮光.exe` 同级，否则 JAR / Python / JS 源将无法启动。

```text
暮光/
├─ 暮光.exe
├─ runtime/      双播放内核 · JRE · Python · Node
├─ sidecars/     python-host · drpy-host · java-host · schema
└─ dist/         前端静态资源
```

<details>
<summary><b>📦 历史版本下载与 MD5 校验</b></summary>

<br />

| 版本 | 安装包 | 体积 | MD5 |
|:---:|:---|:---:|:---:|
| **v0.2.13（最新）** | [muguang-v0.2.13.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.13/muguang-v0.2.13.7z) | 207.6 MB | `604F66ADEB9AE903EBB91464B077F4F0` |
| v0.2.12 | [muguang-v0.2.12.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.12/muguang-v0.2.12.7z) | 207.6 MB | `AF785CD56ACA3039433EE8B1407A8C30` |
| v0.2.11 | [muguang-v0.2.11.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.11/muguang-v0.2.11.7z) | 207.6 MB | `A31C9D6984CFEF9007AE7ED35C1F5833` |
| v0.2.10 | [muguang-v0.2.10.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.10/muguang-v0.2.10.7z) | 207.6 MB | `EF583A0F3C45E4DF803FC42D50FCEC0E` |
| v0.2.9 | [muguang-v0.2.9.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.9/muguang-v0.2.9.7z) | 207.6 MB | `A494937E32F01C5E4E014BE5DAEEF4E0` |
| v0.2.8 | [muguang-v0.2.8.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.8/muguang-v0.2.8.7z) | 207.6 MB | `54123802F3CA340E90BE89CFC0B3C7B3` |
| v0.2.7 | [muguang-v0.2.7.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.7/muguang-v0.2.7.7z) | 207.6 MB | `73EC6BF64F7130E3615E75409E544920` |
| v0.2.6 | [muguang-v0.2.6.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.6/muguang-v0.2.6.7z) | 207.6 MB | `937040F7144B5F3D7939A221669EB6D9` |
| v0.2.5 | [muguang-v0.2.5.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.5/muguang-v0.2.5.7z) | 207.6 MB | `226F45E67521D21608F1E94E50A78E46` |
| v0.2.4 | [muguang-v0.2.4.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.4/muguang-v0.2.4.7z) | 207.6 MB | `F662EADA2173672F0DE5B83EA5CB66FE` |
| v0.2.3 | [muguang-v0.2.3.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.3/muguang-v0.2.3.7z) | 207.6 MB | `CEE664EB25FDC8ED3DDDCC6C60D1C456` |
| v0.2.2 | [muguang-v0.2.2.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.2/muguang-v0.2.2.7z) | 207.6 MB | `641DA1920464F32A575EAA3BBF541DD5` |
| v0.2.1 | [muguang-v0.2.1.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.1/muguang-v0.2.1.7z) | 207.6 MB | `5CAD3C916B8F4E5B46DDF4E44F30A930` |
| v0.2.0 | [muguang-v0.2.0.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.2.0/muguang-v0.2.0.7z) | 215.3 MB | `E59EED12ED3157C7942A29EE796B26E4` |
| v0.1.2 | [muguang-v0.1.2.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.1.2/muguang-v0.1.2.7z) | 208.6 MB | `110E6CD65326832B97AF176990ABF7D3` |
| v0.1.1 | [muguang-v0.1.1.7z](https://github.com/HF208/muguang-desktop-tvbox/releases/download/v0.1.1/muguang-v0.1.1.7z) | 162.5 MB | `4FDAA93A47CCACACE3FCEBED58C768C1` |

</details>

---

<a name="highlights"></a>

## ✨ 核心亮点

<p align="center"><sub>从源、播放、搜索到直播，把客厅里真正会用到的能力做完整。</sub></p>

<table>
<tr>
<td width="50%" valign="top">

### 🎬 双播放内核

**默认内置 · 解码失败 / 有声音无画面自动切 mpv**

内置 `<video>` 负责日常播放：点击暂停、拖动进度、全屏都是网页原生交互。遇到 H.265 / AV1 / 私有协议等内置放不了的格式，或有声音却始终没有画面时，自动保留当前进度切到 mpv；mpv 拖动进度条也会显示「正在缓冲…」提示。

</td>
<td width="50%" valign="top">

### 🧩 四类源执行器

**JS · Python · drpy · JAR**

沿用存量 TVBox 源生态，统一 NDJSON JSON-RPC 调度；每条请求独立超时，进程池隔离，异常自动退避重启。

</td>
</tr>
<tr>
<td width="50%" valign="top">

### 📺 10-foot UI

**几何四向焦点导航 · 遥控器友好**

影院深色界面 + 蓝紫 / 青蓝强调色，专为大屏与客厅设计；方向键、遥控器、鼠标都能顺畅操作，播放页控制条同样响应键盘焦点。

</td>
<td width="50%" valign="top">

### ☁️ 网盘直连与浏览

**夸克 / UC / 百度 · 文件夹浏览**

官方页面扫码登录，Cookie 自动落盘与自愈；网盘源支持逐层进入文件夹、返回上一级；CDN 直链透传 Range，选集、拖动更稳。

</td>
</tr>
<tr>
<td width="50%" valign="top">

### 📡 直播多协议

**组播中继 · 健康探测 · EPG**

支持订阅与本地 m3u / txt 源，频道按自然序排列；udp/rtp 转本地 HTTP，带健康探测、电子节目单与画质增强；直播源显示真实配置格式徽标。

</td>
<td width="50%" valign="top">

### 🔍 聚合搜索与自愈

**全并发 · 跨源去重 · 订阅 A/B 回滚**

单源独立超时、失败可解释，同名结果归一化去重；只搜索真正可播的视频源，各订阅的豆瓣 / 片单站点不会进入搜索结果。订阅只有在解析成功且至少 1 个可用源时才提交，否则静默回滚。

</td>
</tr>
</table>

<p align="center"><sub>还有弹幕与 ASS 字幕轨、播放历史与断点续播、下载管理、本地视频连播、主题与画质增强……</sub></p>

---

<a name="preview"></a>

## 🖼️ 界面预览

<div align="center">

<img src="docs/assets/preview.svg" alt="暮光桌面版 TVBox 界面风格示意" width="100%" />

<br />

<sub>影院深色主题 · 界面风格示意，实际界面以发布版本为准</sub>

</div>

---

<a name="donate"></a>

## ☕ 赞赏支持

<div align="center">

<img src="docs/assets/donate-card.svg" alt="赞赏支持 · 请暮光喝一杯咖啡" width="100%" />

</div>

> **如果暮光曾帮你少折腾一次、多陪家人看一部好片，欢迎请作者喝一杯咖啡。**
>
> 从订阅解析、内置播放器到直播、网盘与聚合搜索，暮光是一行行代码、一次次深夜调试打磨出来的小工具。它没有广告，也不卖会员——你的每一份赞赏，都会变成下一个版本里更稳的光。

| ⭐ 点一个 Star | 💬 提一条反馈 | ☕ 请作者喝杯咖啡 |
|:---:|:---:|:---:|
| 让更多需要它的人看见暮光 | 到 Issues 里说问题、提想法 | 支付宝扫一扫上方收款码 |
| 最轻也最有力的支持 | 每一条我都会认真看 | **赞赏随心 · 心意无价** |

> [!NOTE]
> **赞赏完全自愿**，不解锁任何功能，也不影响暮光继续免费、无广告地更新。不打赏，也一样可以愉快使用所有功能。
> 收款码不清晰时可直接查看[支付宝收款码原图](docs/assets/donate-alipay.jpg)。

<p align="center"><sub>感谢每一位使用暮光、提出问题、帮忙测试和默默支持的朋友。<br />愿每一次打开暮光，都有一部好片在等你。</sub></p>

---

<a name="updates"></a>

## 🆕 更新日志

<p align="center"><sub>加粗小标题是这一版最值得关注的改动，下方明细是具体修复与体验变化。</sub></p>

<details open>
<summary><b>v0.2.13</b> · 2026/12/29 · 最新发布 · 2 项修复与改进</summary>

<br />

### 1. 本地视频播放列表持久化保存

- 导入本地视频 / 文件夹后，文件路径保存到 `data/config/local_playlist.json`：进入播放页再返回、或重启应用后自动恢复上次的播放列表，不再需要重新导入。
- 只记录路径、不复制视频文件；列表按磁盘现状重建，已被移动或删除的文件自动跳过；「清空列表」会同步清除已保存的记录。

### 2. 订阅页分为「在线订阅」与「本地导入」两组

- 订阅页内容按来源分为两个可收起的分组：**在线订阅**（添加订阅表单 + 按配置格式分组的已添加列表 + 全部 / 点播 / 直播筛选）与 **本地导入**（本机 `.py` / `.js` 脚本的导入按钮与已导入脚本列表）。
- 顶部概览横幅统计口径同步为「在线订阅 / 本地导入」，分组标题可点击折叠 / 展开，折叠只改变显示、不影响当前订阅与已导入脚本。

</details>

<details>
<summary><b>v0.2.12</b> · 2026/12/29 · 3 项改进</summary>

<br />

### 1. 订阅页按配置格式分组：MD5 配置单独区分

- 订阅页「已添加」列表按配置格式分组展示：JSON 配置 / MD5 配置 / M3U 配置 / TXT 配置 / HTML 配置 / 其他配置，每组显示数量与说明；猫爪 `.js.md5` 订阅（内容解析后是 JSON 快照，但地址是 MD5 校验入口）此前被标成「JSON 配置」，现在正确标为「MD5 配置」并与 JSON 配置分开。
- 「切换站点」面板的在线订阅分组与格式徽标同步采用这套分类。

### 2. 直播源区分配置格式：M3U / TXT / HTML

- 订阅记录新增直播配置实际格式：刷新订阅时从解析出的直播分组识别 `m3u` / `txt` / `html` 并保存；旧配置启动时自动从当前快照回填，无需手动刷新。
- 订阅页的直播订阅与「切换站点」面板按真实配置格式显示 M3U 配置 / TXT 配置 / HTML 直播，不再把 M3U 与 TXT 合并成「TXT / M3U」；直播页源列表与直播源管理弹窗保留 M3U 配置 / TXT 配置 / HTML 直播徽标。

### 3. 订阅页界面改版

- 顶部新增概览横幅：展示订阅中心标题、订阅 / 点播源 / 直播源 / 本地脚本数量统计，以及当前使用中的订阅与站点数。
- 「添加订阅」与「本地脚本源」改为并排工具卡片：带图标、说明与支持格式图例（JSON / MD5 / M3U / TXT / HTML），输入框与导入按钮样式统一。
- 已添加订阅卡片重新设计：名称、使用中 / 点播 / 配置格式徽标、等宽字体地址、元信息胶囊，按配置格式着色的左侧色条与分组标题；右侧操作按钮改为规整网格并区分开启态与危险态；筛选胶囊、空态、骨架屏与浅色主题同步适配。

</details>

<details>
<summary><b>v0.2.11</b> · 2026/12/29 · 2 项修复与改进</summary>

<br />

### 1. 修复切换订阅后搜索不出结果 / 无法搜索

- 搜索页在搜索开始前记录当前订阅并写入结果缓存：搜索期间切换了当前订阅时，旧订阅的结果不再被错标成新订阅而一直命中旧缓存；旧作用域结果会被丢弃并按新订阅重新搜索。
- 聚合搜索会按本次作用域把源重新登记进运行池：搜索页选择非当前订阅或「全部订阅」时，不再全部返回「未知源」并在 1~3ms 内给出 0 条结果。

### 2. 修复切换订阅加载慢与 JAR 预热超时

- 切换订阅清理旧运行时改为非阻塞：不再等待正在预热（可长达 30 秒以上）的旧源释放锁，也不会逐个旧源等待 1.5 秒，切换订阅可立即完成并加载新订阅站点。
- JAR 源预热超时/失败不再导致整个源启动失败（原先把预热超时当成启动错误并计入熔断）；Guard / Amns 加密壳的预热预算由 30 秒放宽到 120 秒，与业务调用的 4 倍冷启动预算一致，减少反复超时重试。

</details>

<details>
<summary><b>v0.2.10</b> · 2026/12/29 · 3 项修复与改进</summary>

<br />

### 1. 修复播放器拖动进度条后键盘快进 / 快退不同步、原地打转

- 鼠标拖动进度条松手后再按 ← / →，快进快退改为从进度条当前显示位置继续 ±10 秒（按住 Shift 为 ±30 秒），不再以播放器尚未追上的旧回报位置累加，避免滑块先跳回原处再前进。
- 修复鼠标点击或拖动进度条后焦点留在进度条 `<input type="range">` 上、方向键被浏览器原生 range 按 1 毫秒步进吃掉的「原地打转」问题：进度条聚焦时仍由播放器接管方向键与空格并阻止原生步进，拖动结束后自动移走焦点。内置与 mpv 内核均验证通过。

### 2. 点播「添加订阅」名称输入框支持 Enter 提交

- 焦点在订阅名称输入框时按 Enter 即可触发「添加并刷新」，与订阅地址输入框、添加并刷新按钮行为一致。
- 订阅地址为空时只提示「请输入订阅地址」，添加进行中不会重复提交。

### 3. 片源海报封面恢复铺满显示

- 点播、搜索、历史、详情等海报封面恢复为 `object-fit: cover` 铺满裁切显示，填满卡片不再留深色底边。

</details>

<details>
<summary><b>v0.2.9</b> · 2026/12/29 · 7 项修复与改进</summary>

<br />

### 1. 修复内置播放器「有声音无画面」

- 新增画面输出看门狗：内置内核起播后若声音与进度正常推进、却始终没有视频帧输出（例如 H.265 / AV1 等 WebView2 无法解码的视频轨），自动保留当前进度切换到 mpv 内核继续播放。
- 画质增强滤镜从外层画面容器移到 `<video>` 元素本身，避免部分显卡驱动下因额外合成层导致视频画面丢失；正常的 H.264 / AAC 流不会误触发回退。

### 2. 完善 mpv 进度拖动缓冲提示

- mpv 内核拖动进度条或等待精确 seek 落位时，控制坞右侧按钮组前会显示带转圈图标的「正在缓冲…」提示，落位后自动消失。
- 提示位于 WebView 可见安全区内、mpv 原生画面窗口之上不可遮盖；只压缩中间弹性空白，不挤动两侧按钮。
- 保持原有键盘快进 / 快退（← →）与音量（↑ ↓）热键行为，快进时不弹出控制条功能名称提示。

### 3. 修复搜索「重搜」不生效与历史漏记

- 「重搜」现在会显式绕过并清除后端 60 秒搜索结果缓存，真正重新并发请求当前作用域的各站点，列表、耗时与失败源都会刷新为最新结果。
- 搜索结果页自带的搜索框提交新关键词时同步写入搜索历史；连续搜索短词与更长的全名等不同关键词会分别保留，最近搜索置顶，下拉框聚焦时自动刷新。

### 4. 自动域名解析与大型订阅源兼容修复

- Rust 主控、Python 宿主与 Node / drpy 宿主统一接入 DoH 自动域名解析（阿里 / 腾讯 DNS-over-HTTPS，失败回退系统 DNS）：绕过本地 DNS 污染与错误解析，自动获取源站真实可用地址，提升大型多站点订阅的分类、搜索、详情、封面与播放成功率。
- 识别并安全解包来源脚本返回的本机封面 / 播放代理地址（`127.0.0.1:9978/proxy?do=py|js&url=...`），修复封面全部空白以及部分源「详情正常但无法播放」。
- 聚合搜索上限从 128 提到 256，并发 12 → 24、单源超时 12s → 20s、全局 40s → 60s：150+ 站点的大型订阅不再被截断，更多慢源能在本轮返回结果。
- 后台 JAR 自动补齐只处理真正需要 Jar 的站点，不再为 Python / JS 站点反复下载 404 的共享 jar；全站片源海报封面改为完整显示（`contain`），不再裁切封面边缘。

### 5. 点播「切换站点」面板重做与配置分组

- 左栏改为「在线订阅 / 本地导入」两张可收起来源卡片；在线订阅按配置类型分为「JSON 配置」「MD5 配置」两组并显示点播 / 直播类型与配置徽标（含猫爪 `.js.md5` 订阅），选中项自动滚入可见区。
- 本地导入新增「添加文件」与「选择文件夹」入口，单击文件夹即可递归导入其中的 `.py` / `.js` / `.mjs` 脚本；脚本行只显示类型标与不含扩展名的脚本名。
- 右侧在线站点改为自适应多列卡片网格、本地真实分类改为紧凑网格，并补齐加载 / 失败 / 空态样式。
- 右侧列表按订阅 / 本地脚本自动记忆当前或上次站点 / 真实分类与滚动位置，重新打开面板或切换来源时自动定位并标记「当前 / 上次」。

### 6. 直播源增加配置格式标记

- 直播源管理弹窗与直播页左侧直播源列表显示真实识别的直播配置格式徽标（M3U 配置 / TXT 配置 / HTML 直播等），与点播的 JSON / MD5 配置区分。
- 后端刷新直播源时识别并持久化格式，旧配置按地址后缀兜底推断。

### 7. 点播顶栏来源标记统一

- 点播页顶栏与「切换站点」面板的来源分区统一：当前使用在线站点时显示「在线订阅」，选中本地导入的 `.py` / `.js` 脚本时显示「本地导入」；下方片源条仍显示具体站点 / 脚本名。

</details>

<details>
<summary><b>v0.2.8</b> · 2026/12/28 · 1 项交互改进</summary>

<br />

**1.「在线订阅 / 本地导入」分区支持点击标题收起 / 展开**

- **点播「切换站点」面板**：左栏「在线订阅」与「本地导入」标题均可点击折叠 / 展开，箭头随状态旋转、数量始终可见。收起「在线订阅」只隐藏订阅列表；收起「本地导入」只保留标题，展开后恢复「添加本地导入」、脚本列表与真实分类流程。
- **直播页左栏**：点击「在线订阅」或「本地导入」分区标题即可收起该分区的直播源与分组，再次点击展开；可与每个直播源自身的折叠配合使用，分组过滤时仍只显示有命中的分组。
- **直播源管理弹窗**：顶部「直播源」弹窗里的两组来源同样支持点击标题收起 / 展开，管理操作不变。
- **不影响当前内容**：折叠只改变左侧分区列表的显示状态，当前选中的订阅 / 本地脚本、右侧站点列表 / 真实分类，以及直播右栏当前选中的分组和频道内容都保持不变。

</details>

<details>
<summary><b>v0.2.7</b> · 2026/12/28 · 3 项新增与改进</summary>

<br />

**1. 点播「切换站点」区分在线订阅与本地导入，本地脚本右侧显示真实分类**

- **左侧来源分组**：面板左栏分为「在线订阅」与「本地导入」两组；在线订阅列表独立滚动，「本地导入」固定在左栏底部始终可见，并实时显示已导入的脚本数量。
- **面板内添加本地导入**：在「添加本地导入」可直接选择本机 `.py` / `.js` 文件（支持多选；旁边的「文件夹」按钮可导入整个目录中的脚本），导入后立即刷新并定位到新脚本，无需退出点播页。
- **左侧逐个列出脚本**：本地导入分组按脚本逐行显示 `.js` / `.py` 类型标和真实文件名，不再把本地脚本混在每个在线订阅的站点列表后面。
- **右侧显示真实分类**：点选左侧某个脚本后，右侧读取该脚本 `homeContent` 返回的真实分类并逐一列出；点击分类会直接加载该脚本并切到对应栏目，读取失败可重试。
- **切换不丢订阅**：选择本地脚本或进入它真实的分类时保留当前在线订阅不变；当前正在用本地脚本时，重新打开面板会自动定位到「本地导入」并选中该脚本。

**2. 站点真实分类支持左右滑动**

- **单行横向轨道**：一级分类与展开后的子分类都改为单行横向滚动；内容超出时显示左右箭头，到头自动置灰，内容不溢出时不显示箭头。
- **鼠标也能横滑**：鼠标滚轮 / 触控板在分类栏上直接转为横向滑动，到头后恢复页面纵向滚动；支持按住鼠标拖动分类栏，触摸屏可原生左右滑动。
- **键盘 / 遥控器兼容**：方向键移动焦点时仍会自动把当前分类滚到可见位置；分类分组规则、点击切换、父子分类展开 / 收起逻辑保持不变。

**3. 直播来源区分在线订阅与本地导入**

- **直播页左栏分区**：直播源列表按「在线订阅」和「本地导入」两组展示，并标出各分组源数量与空态；订阅自带直播源和在线直播源在「在线订阅」，本地导入的 m3u / txt 文件在「本地导入」。
- **直播源管理弹窗同步分组**：顶部「直播源」弹窗同样按两组列出，http(s) 等在线地址与本地路径 / `file://` 文件分开显示，管理操作、过滤、展开折叠与播放流程不变。

</details>

<details>
<summary><b>v0.2.6</b> · 2026/12/28 · 1 项修复与调整</summary>

<br />

**1. 聚合搜索不再接入各订阅的豆瓣站点**

- **所有作用域统一排除**：当前订阅、指定订阅与「全部订阅」在构造搜索候选时都会剔除豆瓣 / 片单元数据站点；即使在「全部订阅」下，各订阅自带的豆瓣站也不会进入搜索。
- **彻底出清**：被排除的站点不参与搜索请求、不占用并发与超时预算，也不会出现在结果分组或「未出结果的源」失败列表中；同时取消旧版把豆瓣站强制标成可搜的规则，并保留源作者原本的 `searchable` 设置。
- **自动换源同步过滤**：自动换源复用同一套搜索候选过滤，不会再把豆瓣元数据条目当成换源候选或挤占真正可播的候选名额。
- **保留首页发现**：内置豆瓣首页推荐与订阅元数据站点仍可用于点播页的发现 / 榜单导航；本次只禁止其接入搜索聚合。

</details>

<details>
<summary><b>v0.2.5</b> · 2026/12/28 · 1 项新增功能</summary>

<br />

**1. 直播播放页控制条新增「换台」面板**

- **仅直播可见**：控制条在直播播放时新增「换台」按钮（点播页面不显示该按钮，也不挂载换台面板，点播流程不受影响）。
- **频道面板**：支持「上一台 / 下一台」快速切换（首尾循环）、按直播分组筛选、搜索频道名或分组名、一键换台；当前频道高亮并标记「正在播放」，大分组仅渲染前 240 项并可用搜索缩小范围。
- **无缝换台**：通过 `liveResolve` 解析目标频道地址，清空上一台的时长/续播/拖动状态后复用当前内置或 mpv 内核播放；换台过程中有「正在换台…」状态与防重复请求保护，失败时给出明确提示。
- **记忆同步**：播放页内换台后同样更新上次观看频道，返回直播页会自动定位到新频道；面板搜索框/下拉框输入不会被播放器快捷键拦截。

</details>

<details>
<summary><b>v0.2.4</b> · 2026/12/28 · 2 项修复与调整</summary>

<br />

**1. 修复本地 py / js 脚本导入后无法使用**

- **Python 宿主**：本地加载分支补齐 `init(ext)` 初始化；把脚本所在目录加入 `sys.path`，支持同目录辅助模块导入；按形参名适配 `searchContent(key, quick, pg)`、`detailContent(ids)`（传入 ID 列表）、`playerContent(flag, id, vipFlags)`（线路名 + 剧集地址 + VIP 标记列表）等 TVBox 经典写法。
- **Node 宿主**：补齐 `searchContent / detailContent / playerContent / homeContent / categoryContent` 等 TVBox 方法别名，自动识别 CommonJS、ESM 与 FongMi 风格 `export default` 源；首页拆分在 `homeContent`（分类）+ `homeVideoContent`（视频）时自动合并；详情传 ID 数组、播放传线路名与剧集地址。
- **点播命令**：向 Python / JS 源传递真实线路名作为 `flag`、剧集地址作为 `id`，确保按线路取流的源能正确定位。
- 实测本地 py（模块级 / class Spider / 同目录依赖）与 js（CommonJS / ESM / FongMi 风格）站点均能完成首页、分类、搜索、详情、播放。

**2. 移除关于页外部社群入口**

删除关于页的外部社群卡片、复制按钮与提示文案，同时清理不再使用的相关图标和样式，页面只保留开源仓库与版本更新入口。

</details>

<details>
<summary><b>v0.2.3</b> · 2026/12/28 · 1 项新增适配</summary>

<br />

**1. 新增猫爪（Catpaw）JS 插件订阅支持（`.js.md5`）**

可直接把猫爪源的 `.js.md5` 地址作为订阅添加。软件会自动下载去掉 `.md5` 后的真正 JS 脚本并校验 MD5；校验通过后启动按脚本复用的共享 Node 插件服务，读取 `/config` 把返回的全部站点接入点播、分类、搜索、详情与播放。

- 同一个插件只保留一个本地服务进程（仅监听 `127.0.0.1`）；切换/删除订阅或退出应用时自动回收，再次使用时按需重启。
- 插件返回的本地封面/流代理地址若写成局域网 IP，运行时会统一重写为 `127.0.0.1`，避免封面加载失败。
- 兼容元数据类站点（如豆瓣推荐）与直连/网盘类站点；剧集标识按不透明字符串原样回传给插件的 `/play`。

</details>

<details>
<summary><b>v0.2.2</b> · 2026/12/28 · 2 项修复与调整</summary>

<br />

**1. 播放器默认内置，解码不成功自动切 mpv**

默认内核改回内置播放器（点击暂停、拖进度、全屏都是网页原生交互，最顺手）；遇到 WebView 放不了的格式（H.265 / AV1 / 私有协议等）时自动切到 mpv 并保留当前播放进度，无需手动找开关。自动回退只记「本片」偏好，不会改变全局默认；新版里没有主动选过 mpv 的用户一律回到内置默认值。

**2. 修复本地视频无法连播**

内置内核的「本集结束」标记只在首次挂载初始化一次，第一集播完后标记一直是「已结束」，之后每一集播完都不再触发自动下一集——表现为连播只跳一次就停住。现在每次换到新地址都重置该标记；同时 mpv 内核的「已自动跳集」记录也随换集归零，两台内核都能持续连播。

> [!NOTE]
> 已实测：用 3 个本地视频分别跑内置内核与 mpv 内核，均自动完成「第 1 集 → 第 2 集 → 第 3 集」两次连播，末集播完后正常停止。本版安装包仍为空壳包：不含任何订阅、网盘账号、观看历史与缓存。

</details>

<details>
<summary><b>v0.2.1</b> · 2026/12/25 · 9 项修复与新增</summary>

<br />

1. **网盘站点修复（重要）** — 订阅里的网盘站点（夸克 / UC / 百度 / 123 云盘…）此前点进去打不开、没有选集。根因是宿主把网盘源的 JSON 复合 id 按逗号拆成多段，现已按单条结构化 id 传递，详情与播放恢复正常。
2. **网盘文件夹浏览** — 列表区分文件夹与文件：点文件夹进入下一层，顶部有「返回上一级」；从播放页返回后仍停在原目录，不再把文件夹当成影片打开空详情页。
3. **网盘凭据自愈** — 启动时及每次调用网盘源前，把「网盘」面板已登录账号落成源需要的 cookie 文件（`%TEMP%\tvbox-ext\TVBox\`）；临时目录被清理后自动补齐。
4. **点播分类** — 只有子分类、没有父分类的站点不再被硬套父级，站点返回的分类原样平铺，每个都能直接点开。
5. **搜索** — 切换订阅后按新订阅重新搜索，迟到的旧订阅结果按请求序号丢弃。
6. **本地脚本源** — 支持导入本地 `.py` / `.js` / `.mjs` 脚本源，可选文件夹递归扫描或多选文件，随订阅切换保留。
7. **直播增强** — 支持选择本地直播源文件（m3u / m3u8 / txt）；频道自然序（`CCTV-2` 排在 `CCTV-10` 前，中文按拼音）；内置解码失败自动切 mpv。
8. **本地视频** — 修复中文路径无法播放（按 UTF-8 字节编码并保留盘符冒号）；内置 / mpv 切换时 `asset://` ↔ `file://` 双向归一化并从原进度接续。
9. **界面细节** — 分页按钮恢复手型光标；网盘文件夹卡片加「文件夹」标识；「检查更新」的更新要点改为带序号列表。

</details>

<details>
<summary><b>v0.2.0</b> · 2026/12/24 · 10 项修复与新增</summary>

<br />

1. **网盘免转存直连与独立网盘页** — 夸克 / UC 在宿主侧直换 CDN 直链并透传 Range；百度支持 fty 签名直连（被风控时如实提示，并建议同线路的「百度原画」）；新增「网盘」一级入口，支持官方页面扫码登录并自动恢复 Cookie。
2. **mpv 弹幕改为 ASS 字幕轨** — 整集生成标准 ASS（`\move` 从右往左、按轨道分行、同轨防追尾），由 libass 合成；字号 / 透明度 / 区域 / 速度实时联动。
3. **4K 渲染参数调优** — 去色带迭代 4→1、降采样改 `bilinear`、关闭 `linear-downscaling` 等；核显 4K 实测晚帧由 325 次降为 0，保留放大 lanczos 锐度。
4. **进度条拖动同步（双内核）** — mpv 进度推送改常驻循环、按字段变化广播，忽略 seek 过程中的 `time-pos=null`；内置补听 `seeking` / `seeked` / `emptied`，暂停中拖动也即时回传。
5. **下一集时长 / 位置串集修复** — 切集时清空上一集续播目标、拖动状态与旧时长；mpv 事件订阅遇到积压不再退出；旧文件迟到的 `end-file` 不再误标暂停。
6. **最小化修复** — 新增 `ui_ready` 握手，前端首帧就绪后停止启动期窗口纠正；最小化按钮走专用命令，不再被拉回。
7. **播放内核切换改版** — 控制条只保留解码芯片图标，点开浮层在内置与 mpv 之间选择，当前项高亮，切换后接续进度并记住本片选择；内置解码失败自动切 mpv。
8. **全局视觉升级** — 影院深色底色 + 蓝紫→青蓝强调渐变；侧边栏、标题栏、关于页、详情页与播放器样式重做；搜索按当前订阅作用域并记住手动选择。
9. **历史续播与网盘源适配** — 历史同时保存线路名与请求头，续播等文件真正 loaded 再定位，避免超时重复 seek 与回退丢进度。
10. **检查更新展示更新要点** — 关于页显示当前版本的更新内容（内置常量，离线 / 限流时也可见）；README 更新日志与下载区同步。

> 同期：Guard 壳与 JVM 运行时继续加固（DEX 常量池修复、共享 JVM 重启、TextUtils 桩补全等）；Rust 单元测试 229 项通过。

</details>

<details>
<summary><b>v0.1.2</b> · 2026/12/21 · 6 项修复</summary>

<br />

1. **点播播放地址兼容** — `playerContent.url` 数组展开为多条清晰度依次尝试；请求头 JSON 字符串正确解析；`format` 兼容 `contentType`。
2. **内置 JRE 补全字符集** — 补回 `jdk.charsets` / `jdk.localedata`，修复 gb2312 / Big5 站点搜索有结果但详情崩溃；重建 27 模块 JRE 随包分发。
3. **加固壳站点 ClassFormatError** — DEX→JAR 转换后新增常量池校验与自动修复，修复部分壳站点整站详情失败。
4. **关于页系统版本乱码** — 改读注册表 `CurrentBuildNumber` + `UBR`，输出纯 ASCII 的完整版本号。
5. **mpv 离线可用** — 补齐 Vulkan 等运行库并随包分发，修正失效下载地址，修复下载版切 mpv 无反应。
6. **内核记忆修复** — 只有真实操作（手动切换 / 解码失败自动回退）才记入本片偏好；恢复只改本页状态，不污染全局设置。

</details>

<details>
<summary><b>v0.1.1</b> · 2026/12/19 · 4 项更新</summary>

<br />

1. **修复桌面环境 mpv 定位问题** — 随包 `runtime/mpv/mpv.exe` 优先、系统 PATH 兜底，嵌入与独立窗口均可正常起播。
2. **新增多组加固壳点播订阅** — 补全 `TextUtils` 桩、dex2jar 类路径推导与壳运行时解密逻辑。
3. **直播源随订阅同步** — 切换订阅时同步重建直播分组，`live_groups` 按当前订阅 `origin` 过滤，并保留独立直播源。
4. **直播画质增强** — 直播与点播共用画质增强开关与记忆值；mpv 走 `--vf` 滤镜链，内置内核回退 CSS filter。

</details>

---

<a name="architecture"></a>

## 🏗️ 技术架构

<p align="center"><sub>React + Rust + 多语言执行器，前端、内核与源宿主各司其职。</sub></p>

```mermaid
flowchart LR
    A["React 18 + TypeScript<br/>10-foot UI · 四向焦点"] -->|Tauri IPC| B["Rust 主控<br/>命令调度 · 状态管理"]
    B --> C["进程池<br/>硬超时 · 熔断 · 退避"]
    C --> D["Python 宿主"]
    C --> E["Node 宿主<br/>drpy / JS"]
    C --> F["Java 宿主<br/>内置 JRE"]
    B --> P["双播放内核<br/>内置 video → 自动回退 mpv"]
    B --> L["直播中继<br/>udp/rtp → 本地 HTTP"]
    B --> S["聚合搜索 · 订阅 A/B<br/>历史 · 网盘直连"]
    classDef ui fill:#122347,stroke:#4f8cff,color:#e2e8f0,stroke-width:1px;
    classDef core fill:#261d4d,stroke:#8b5cf6,color:#ede9fe,stroke-width:1px;
    classDef host fill:#0c2b35,stroke:#22d3ee,color:#cffafe,stroke-width:1px;
    class A ui;
    class B,P,L,S core;
    class C,D,E,F host;
```

### 技术栈

| 层 | 选型 | 职责 |
|:---|:---|:---|
| 外壳 | Tauri 2 + WebView2 | 原生窗口、IPC、便携分发 |
| 内核 | Rust 1.77.2+ | 进程池、源调度、直播中继、存储 |
| 前端 | React 18.3 + TypeScript 5.6 strict + Vite 5.4 | 大屏界面与四向焦点导航 |
| 播放 | 内置 `<video>` / mpv v0.42.0 | 默认内置，解码失败自动回落 mpv |
| 源宿主 | Python · Node（drpy / JS）· Java（内置 JRE） | TVBox 源执行器 |

<details>
<summary><b>完整目录结构（点击展开）</b></summary>

<br />

```text
暮光桌面版 TVBox/
├─ src/                         前端（React 18 + TS strict + Vite）
│  ├─ lib/types.ts              ★ 与 Rust model.rs 逐项对应的类型
│  ├─ lib/ipc.ts                ★ 统一 IPC 通道 + 浏览器 mock 降级
│  ├─ hooks/useSpatialNav.ts    几何四向焦点导航引擎
│  ├─ components/               Focusable / Poster / Card / TopBar / SideNav / Toast / Icons
│  └─ pages/                    Home / Live / Vod / Detail / Player / Local / Downloads / Subs / Pan / Settings
├─ src-tauri/                   Rust 主控
│  └─ src/
│     ├─ model.rs               ★ 数据模型（改这里必须同步 types.ts）
│     ├─ runtime/               SourceRuntime trait + sidecar + 进程池
│     ├─ live/                  中继 / 播放列表 / 探测 / EPG
│     ├─ config/                订阅解析 + A/B 存储
│     ├─ player/                mpv 进程 + IPC + GPU 探测
│     ├─ commands.rs            全部 Tauri 命令
│     └─ commands_pan.rs        网盘登录 / 凭据 / 目录
├─ sidecars/
│  ├─ python-host/              Python 源宿主（TVBox 兼容层 pdfh / pdfa / req）
│  ├─ drpy-host/                Node 宿主（drpy + JS 双模式）
│  ├─ java-host/                JAR 源宿主
│  └─ schema/                   协议样例
├─ runtime/                     媒体运行时（发布包随附 mpv / JRE / Python / Node）与 JVM 桩
├─ docs/IPC-CONTRACT.md         ★ 三方共享的唯一通信契约
└─ scripts/                     构建、部署、校验与重建脚本
```

</details>

---

<a name="capabilities"></a>

## 📋 能力矩阵

<p align="center"><sub>按层拆分的已实现能力与 v0.2.13 实机验证记录。</sub></p>

<details open>
<summary><b>已实现能力 · 23 项</b></summary>

<br />

| 能力 | 状态 | 实现位置 |
|:---|:---:|:---|
| Tauri 2 壳 + 10-foot UI + 四向焦点导航 | ✅ | `src/`、`src/hooks/useSpatialNav.ts` |
| 四语言源执行器（NDJSON JSON-RPC） | ✅ | `src-tauri/src/runtime/`、`sidecars/` |
| 进程池：硬超时 / 熔断 / 退避重启 / 并发限流 | ✅ | `src-tauri/src/runtime/pool.rs` |
| **双播放内核**：默认内置，解码失败 / 有声音无画面自动切 mpv；mpv 拖动进度显示「正在缓冲…」；拖动进度条与键盘左右键累加同步 | ✅ | `src-tauri/src/player/`、`src/components/VideoEngine.tsx`、`src/pages/Player.tsx` |
| 播放器缺失自愈（按需安装，多源 + 重试） | ✅ | `src-tauri/src/assets.rs` |
| 播放地址解析（`parse=1`：直链 / JSON / Base64 / JS 四级） | ✅ | `src-tauri/src/player/resolve.rs` |
| GPU / 硬解能力探测 | ✅ | `src-tauri/src/player/gpu.rs` |
| 组播中继（udp/rtp → 本地 HTTP + token） | ✅ | `src-tauri/src/live/relay.rs` |
| 直播源解析（m3u / txt，跨分组去重 + fallback 链） | ✅ | `src-tauri/src/live/playlist.rs` |
| 频道健康探测（并发 8 路，只读 32KB） | ✅ | `src-tauri/src/live/probe.rs` |
| **EPG**（XMLTV 解析 + 时区归一 + 正在播 / 接下来） | ✅ | `src-tauri/src/live/epg.rs` |
| **播放历史与进度记忆**（断点续播 + 接着看） | ✅ | `src-tauri/src/history.rs` |
| **多源聚合搜索**（全并发，谁有出谁；排除各订阅豆瓣 / 片单站点） | ✅ | `src-tauri/src/aggregate.rs`、`src-tauri/src/commands.rs` |
| 订阅解析（json / md5 / html / txt + GBK + A/B 回滚） | ✅ | `src-tauri/src/config/` |
| **网盘直连与凭据自愈**（夸克 / UC / 百度） | ✅ | `src-tauri/src/pandrive.rs`、`pan_cloud.rs`、`commands_pan.rs` |
| **弹幕**：内置内核弹幕层 + mpv 整集 ASS 字幕轨 | ✅ | `src-tauri/src/danmaku.rs`、`src/lib/danmakuAss.ts` |
| **本地视频**：中文路径、文件夹连播、双内核切换 | ✅ | `src-tauri/src/localmedia.rs`、`src/pages/Player.tsx` |
| **直播播放页换台面板**（上一台/下一台、分组筛选、频道搜索、换台记忆） | ✅ | `src/components/LiveChannelPanel.tsx`、`src/pages/Player.tsx` |
| **来源分组与配置格式**（点播/直播区分在线订阅与本地导入且分区可收起；点播在线订阅按 JSON / MD5 配置分组，本地导入可单击选择文件夹递归导入脚本；直播源按 M3U / TXT 等真实格式标记；点播面板添加本地脚本并读取真实分类；分类与子分类箭头、滚轮、拖动横向滑动） | ✅ | `src/components/SourcePicker.tsx`、`src/components/HScroll.tsx`、`src/components/LiveFormatBadge.tsx`、`src/lib/liveFormat.ts`、`src/pages/Live.tsx`、`src/lib/liveSourceKind.ts` |
| **本地 py / js 脚本源**（导入文件/文件夹、变成独立站点、切换订阅保留） | ✅ | `src-tauri/src/config/store.rs`、`sidecars/python-host/`、`sidecars/drpy-host/` |
| **猫爪 Catpaw JS 插件源**（`.js.md5` → 共享 Node 服务 → `/config` + `/spider/...`） | ✅ | `src-tauri/src/runtime/catpaw.rs`、`catpaw_runner.cjs` |
| Win10 LTSC / 1909 兼容（WebView2 检测 + 安装 + 原生提示） | ✅ | `src-tauri/src/winsupport.rs` |
| 系统托盘（关闭即隐藏，左键唤起） | ✅ | `src-tauri/src/lib.rs` |

</details>

<details>
<summary><b>✅ 验证状态（v0.2.13）</b></summary>

<br />

| 验证项 | 结果 |
|:---|:---|
| Rust release 构建 / TypeScript 严格模式 / Vite 生产构建 | ✅ 全部通过 |
| 点播「切换站点」面板新版布局 | ✅ 实机：顶栏图标与上下文、两张来源卡片、在线订阅按 JSON 配置 / MD5 配置分组并显示类型与格式徽标、本地导入「添加文件 / 选择文件夹」入口、多列在线站点网格、紧凑真实分类网格、加载 / 空态与收起展开均正常 |
| 点播页顶栏来源标记统一 | ✅ 实机：选中本地导入的 .py / .js 脚本时顶栏显示「本地导入」，切回在线站点显示「在线订阅」；片源条仍显示具体站点 / 脚本名 |
| 内置播放器「有声音无画面」兜底 | ✅ 实机：正常 H.264 / AAC HLS 流有画面不误切；无视频帧的音频流 / 无法出画的视频轨会在约 4 秒后自动携带进度切换 mpv，并提示原因 |
| mpv 拖动进度条缓冲提示 | ✅ 实机：mpv 内核拖动进度条与等待精确 seek 落位期间控制坞显示带转圈的「正在缓冲…」，落位后自动消失，不挤动两侧控件 |
| 键盘快进 / 快退与控制条提示 | ✅ 实机：← → 快进 / 快退、↑ ↓ 音量热键正常；快进时不移动控制条焦点、不弹出功能名称提示；鼠标拖动后及进度条聚焦时方向键仍为 ±10 秒并继续正常播放（内置与 mpv 均验证） |
| 搜索「重搜」强制刷新 | ✅ 实机：搜索页点「重搜」会传 forceRefresh，后端日志显示「强制重搜：跳过缓存，重新聚合」并重新请求当前作用域站点，旧缓存同步失效 |
| 搜索历史记录 | ✅ 实机：首页搜索短词后在结果页改搜更长的全名，历史中两条分别保留且最近搜索在前；测试后已清理测试历史 |
| 自动域名解析与大型订阅源修复 | ✅ 实机：Cargo / TypeScript 检查通过；代表性订阅源经 DoH 自动解析与本机代理解包后首页、封面与搜索恢复 |
| 片源海报封面 | ✅ 实机：点播 / 搜索 / 历史 / 详情封面恢复 `object-fit: cover` 铺满裁切显示，填满卡片；自签名图床与本机代理解包封面均成功加载 |
| 添加订阅 Enter 提交 | ✅ 实机：焦点在订阅名称输入框或订阅地址输入框按 Enter 均触发添加处理（空地址提示「请输入订阅地址」）；Enter 提交已合并为统一入口 |
| 直播源配置格式标记 | ✅ 实机：直播源管理弹窗与直播页左侧来源列表显示 M3U 配置 / TXT 配置等真实格式徽标，与点播 JSON / MD5 配置区分；临时 M3U / TXT 直播源刷新后格式正确，旧配置按后缀兜底 |
| 本地导入单击选择文件夹 | ✅ 实机：面板内「选择文件夹」按钮一键调用目录选择框并递归导入其中的 .py / .js 脚本，重复导入跳过已有脚本 |
| 切换站点右侧列表自动记忆定位 | ✅ 实机：在线站点按订阅记忆并定位当前站点；本地脚本按脚本记忆并定位当前真实分类，手动滚动位置可恢复，「当前 / 上次」标记正确 |
| 在线订阅 / 本地导入分区收起展开 | ✅ 实机：点播面板、直播左栏与直播源弹窗均可用标题折叠 / 展开，箭头与数量状态正确；折叠不影响当前选中与右侧站点 / 真实分类 / 频道内容 |
| 点播「切换站点」来源分组与本地脚本真实分类 | ✅ 实机：左侧逐行显示 .js / .py 文件名与类型标；点击「添加本地导入」选择真实 .py 脚本后立即列出并读取真实分类；右侧点击分类直接进入对应栏目，在线订阅保持不变 |
| 点播真实分类横向滑动 | ✅ 实机：一级分类 / 子分类箭头点击、滚轮转换与按住拖动均生效，内容不溢出时隐藏箭头 |
| 直播左栏与直播源管理弹窗分组 | ✅ 实机：在线 / 本地源各归其组，数量与空态正确，展开 / 折叠与管理弹窗列表均正常 |
| 聚合搜索排除豆瓣 / 片单站点（当前订阅 / 指定订阅 / 全部订阅） | ✅ 目标过滤单元测试通过；实机搜索的目标数、结果与失败列表均无豆瓣站 |
| 直播播放页换台面板（上一台/下一台/分组/搜索/换台） | ✅ 实测通过，换台复用当前内核并记住频道 |
| 点播页面隔离 | ✅ 点播控制条无换台入口，换台面板不挂载、点播流程无改动 |
| 本地 py 脚本（模块级 / class Spider / 同目录辅助模块） | ✅ 首页、分类、搜索、详情、播放全链路通过 |
| 本地 js 脚本（CommonJS / ESM / FongMi 风格） | ✅ 首页、分类、搜索、详情、播放全链路通过 |
| 关于页外部社群痕迹 | ✅ 外部社群卡片、按钮、文案、图标与样式已全部删除 |
| 猫爪 `.js.md5` 订阅（潇洒 / 王二小） | ✅ 去 `.md5` 下载并校验 MD5，分别加载 65 / 97 个站点 |
| 猫爪站点全链路（首页 / 分类 / 搜索 / 详情 / 播放） | ✅ IPC 实测通过；订阅切换后插件服务按需自动重启 |
| 内置内核本地连播（3 个视频，2 次自动跳集） | ✅ 自动跳转至末集并在片尾正常停止 |
| mpv 内核本地连播（3 个视频，2 次自动跳集） | ✅ 自动跳转至末集并在片尾正常停止 |
| Python / Node / Java 源宿主全链路 | ✅ 实测通过 |
| 本地视频播放列表持久化 | ✅ 实机：导入本地视频后离开页面再返回 / 重启应用，播放列表自动恢复；清空后记录同步清除，文件被删除时条目自动跳过 |
| 订阅页来源分组 | ✅ 实机：订阅页分为「在线订阅」与「本地导入」两个可收起分组，组内内容与统计计数正确 |
| 订阅页界面改版 | ✅ 实机：概览横幅、添加订阅 / 本地脚本源并排工具卡、格式图例、JSON 配置 / MD5 配置分组标题、卡片格式色条与元信息胶囊、操作按钮网格、筛选胶囊与直播空态均正常显示 |
| 订阅配置格式分组 | ✅ 实机：订阅页按 JSON 配置 / MD5 配置 / M3U 配置 / TXT 配置 / HTML 配置 / 其他配置分组，猫爪 `.js.md5` 订阅正确标为「MD5 配置」并与 JSON 配置分开 |
| 直播配置格式区分 | ✅ 实机：订阅记录保存直播实际格式（m3u / txt / html），旧配置启动时自动从快照回填；M3U / TXT / HTML 直播显示独立徽标 |
| 搜索作用域跟随当前订阅 | ✅ 实机：切换当前订阅后搜索不再沿用旧订阅作用域；搜索期间切换当前订阅会丢弃旧结果并按新订阅重搜；选择非当前订阅 / 全部订阅可正常返回结果 |
| 切换订阅清理与 JAR 预热 | ✅ 实机：存在在途预热时切换订阅立即完成并加载新订阅；JAR 预热超时不再导致整源启动失败 |
| 空壳发布包 | ✅ 无订阅、Cookie、历史、偏好、缓存与日志 |

</details>

---

<a name="decisions"></a>

## 🎯 关键设计决策

<p align="center"><sub>为什么这样选型，而不是看起来更简单的方案。</sub></p>

<details>
<summary><b>1. 为什么是 Tauri 2 而不是 Electron</b></summary>

<br />

- **双内核播放**：内置 `<video>` 提供顺滑的原生网页交互；遇到 H.265 / HLS+TS / PGS 字幕等内置难解的格式，自动回退到 mpv。mpv 以原生子窗口嵌入，Electron 的 WebView 不透明且无法让位，只能叠无边框窗口，体验差且难维护。
- **加固**：Electron 的 `app.asar` 是明文打包，前端资源可一键提取；Tauri 把前端资源编进 exe，可自定义资产解码。
- **体积**：8–15 MB vs 90 MB+。

</details>

<details>
<summary><b>2. 为什么 JS 源也走 Node 而不是 rquickjs</b></summary>

<br />

TVBox 生态的 JS 源普遍依赖 cheerio / crypto-js / axios，QuickJS 沙箱跑不动，强行跑会表现为「源能加载但全部返回空」的隐蔽故障。Node 已是 drpy 的必需依赖，复用同一可执行文件（靠 `--mode js` 区分加载器）不增加分发体积，进程级隔离也比同进程沙箱更强。

</details>

<details>
<summary><b>3. 为什么超时后直接 kill 进程而不是优雅中断</b></summary>

<br />

Java / Python 源的死锁无法从外部可靠打断：`Thread.interrupt()` 对阻塞在 socket 读上的线程无效，`asyncio` 任务也可能卡在同步调用里。唯一可靠的恢复手段是杀进程重启；代价是冷启动（JVM 300–800ms），因此进程池限制并发实例数（默认 6）。

</details>

<details>
<summary><b>4. 为什么组播要自建中继</b></summary>

<br />

Windows 上 `IP_ADD_MEMBERSHIP` 绑错网卡就永远收不到包，且**不报错**。自建中继换来四个能力：显式绑网卡、注入 Referer / Cookie、3 秒无数据熔断、原始组播地址不外泄（本地 HTTP + token）。HTTP 端只绑 `127.0.0.1`，不触发防火墙弹窗。

</details>

<details>
<summary><b>5. 为什么订阅要 A/B 双版本</b></summary>

<br />

一次坏配置可能让整个 App 白屏。提交条件是「解析成功 **且** 至少 1 个可用源」，否则静默回滚到上一版（`snapshots/<id>/a.json` 与 `b.json` 互备）。

</details>

<details>
<summary><b>6. 哈希为什么不用 MD5</b></summary>

<br />

MD5 只能防下载损坏，**防不了投毒**——攻击者把配置和 MD5 一起换掉就绕过。要防篡改必须用 Ed25519 配置签名（公钥烧进 exe）；只做增量更新则 `ETag` / `Last-Modified` 足够。

</details>

<details>
<summary><b>7. 播放历史为什么按「站点 + vod_id」记录</b></summary>

<br />

同一部剧的播放地址会变（换线路、换 CDN），但 `vod_id` 稳定。前端每 10 秒最多上报一次，后端再叠加 5 秒落盘间隔；写入先写临时文件再重命名，损坏时直接重建；上限 500 条，按最后观看时间淘汰。

</details>

<details>
<summary><b>8. 聚合搜索为什么全并发、限制并发、还要去重</b></summary>

<br />

单源独立超时 8 秒、全局兜底 15 秒，总耗时约等于最慢的那个源；同时最多 5 个外部源并发，避免 40–120 MB/进程把内存打爆。每个源返回自己的状态（ok / timeout / empty / error），UI 能折叠显示「3 个源超时」。跨源同名结果归一化去掉标点与空格后去重，避免一屏重复卡片。聚合搜索只接入真正可播的视频源：各订阅的豆瓣 / 片单元数据站（含源自己声明可搜的）在所有订阅作用域下都会被排除，不发起请求、不进入结果与失败列表；内置豆瓣首页推荐仍独立提供发现内容。

</details>

---

<a name="runtime"></a>

## 🧱 构建形态与运行时

<p align="center"><sub>全量离线包与精简版的区别，以及随包附带的运行时资源。</sub></p>

| 形态 | 体积 | 播放器 | 适用场景 |
|:---|:---:|:---|:---|
| 精简版 `-Lite` | 约 53 MB | 首次播放自动下载（约 33 MB，多源 + 重试） | 联网分发、网盘分享 |
| 全量离线版 / 正式发布包 | 约 208 MB（7z） | 已内置 mpv、JRE、Python、Node | 内网、离线、优盘 |

正式 Releases 提供**全量空壳包**，解压即可离线使用；精简版主要面向二次分发。两者的差价几乎全是 `mpv.exe`（静态链接 ffmpeg）。

### 运行时资源

| 资源 | 路径 | 说明 |
|:---|:---|:---|
| mpv | `runtime/mpv/mpv.exe` | 全量发布包已内置；精简版首次播放自动下载 |
| 7zr | `runtime/tools/7zr.exe` | 精简版解压 mpv 归档用 |
| JRE | `runtime/jre/bin/java.exe` | 仅 JAR 源需要（jlink 裁剪） |
| Python | `runtime/python/python.exe` | 仅 Python 源需要 |
| Node | `runtime/node/node.exe` | 仅 JS / drpy 源需要 |

缺失的资源不会导致启动失败——对应源会返回明确的中文错误，播放器会提示「未安装」并给出自动 / 手动两条路。这是刻意的：**先让用户看到界面**。

<details>
<summary><b>自动安装 mpv 的机制（精简版）与自定义下载源</b></summary>

<br />

精简版首次点播放时，`assets.rs` 会按下载源列表逐源尝试、每源重试 2 次并推送 `asset://progress` 进度；下载后由 `runtime/tools/7zr.exe` 解压到 `runtime/mpv/` 并校验 `mpv.exe` 存在。

上游 GitHub 直链可能失效或被网络拦截，可把可用地址写入 `runtime/mpv-download-urls.txt`（每行一个，`#` 为注释），程序会优先使用：

```text
# 内网镜像
https://mirror.corp.local/muguang/mpv-x86_64.7z
# 共享盘（支持 UNC）
\\fileserver\share\mpv-x86_64.7z
# 本地路径
D:\packages\mpv-x86_64.7z
```

支持 `file://` URI、裸盘符路径与 UNC 共享路径，内网离线部署最省事。独立验证安装管线：

```powershell
powershell -File scripts\verify-mpv-install.ps1 -MakeFromExisting
# 或用你自己的包
powershell -File scripts\verify-mpv-install.ps1 -Source D:\path\mpv-x86_64.7z
```

</details>

---

<a name="development"></a>

## 🛠️ 开发指南

<p align="center"><sub>从环境自检到构建安装包的完整命令。</sub></p>

```powershell
# 0. 环境自检（推荐先跑一次，会告诉你缺什么、怎么补）
powershell -ExecutionPolicy Bypass -File scripts\check-env.ps1

# 1. 安装前端依赖
pnpm install

# 2. 开发模式（前端可单独在浏览器预览，IPC 自动降级 mock）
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
> 自动化脚本里 `tauri.conf.json` 的 `beforeBuildCommand` 故意留空。Tauri CLI 通过 shell 调 `pnpm`，在 pnpm 以 `.mjs` 形式安装的环境可能因 `pnpm` 不在 PATH 而失败；构建脚本会自行先跑 `vite build` 再调 `tauri build`。

---

<a name="requirements"></a>

## 🖥️ 系统要求

<p align="center"><sub>运行暮光所需的最低系统与运行时环境。</sub></p>

| 要求 | 说明 |
|:---|:---|
| **Windows** | 推荐 Windows 10 22H2 (19045)+ / Windows 11；含 Win10 1809 LTSC / 1909 兼容路径 |
| **WebView2 Runtime** | Win11 内置；Win10 由安装包自动下载安装 |
| **VC++ 运行时** | VC++ 2015–2022 x64（mpv / Python / JRE 依赖） |
| **不支持** | Windows 7 / Windows 8.1（WebView2 已停止支持） |

---

<a name="limits"></a>

## ⚠️ 已知限制

<p align="center"><sub>当前版本有意保留的边界与取舍。</sub></p>

> [!WARNING]
> 这些是当前版本的已知取舍，不是遗漏。

1. `parse = 2` 的播放地址（需 WebView 跑站点加密 JS）**不支持**，UI 会标注「需解析」；`parse = 1` 已支持（四级嗅探策略）。
2. HTML 订阅的正则引擎是极简实现（只识别 `(group)` 与 `.*`），复杂规则请用 `list` + `fields` 选择器。
3. 单份订阅 > 8 MB 会被拒绝，防止内存打爆。
4. 首页推荐与榜单来自内置豆瓣等公开上游，可能随网络环境或上游策略变化；可在设置中管理订阅与发现数据。
5. 精简版的 mpv 自动下载依赖外网可达；国内网络下直链与公共镜像可能失败，请用 `runtime/mpv-download-urls.txt` 指定内网源，或直接使用全量发布包。
6. `player_hw_mode` 的切换在**下次播放时**生效，不影响当前播放中的实例。

---

<a name="protocol"></a>

## 📄 协议与文档

<p align="center"><sub>前端、Rust 与各源宿主之间的唯一通信契约。</sub></p>

所有源执行器的通信契约见 [docs/IPC-CONTRACT.md](docs/IPC-CONTRACT.md)。

修改协议必须同时改三处：`docs/IPC-CONTRACT.md`、`src-tauri/src/model.rs`、`src/lib/types.ts`。

---

<br />

<div align="center">

**[⬆ 回到顶部](#top)** &nbsp;·&nbsp; [下载安装](#download) &nbsp;·&nbsp; [赞赏支持](#donate) &nbsp;·&nbsp; [更新日志](#updates)

<br />

<sub>为客厅大屏而做 · 暮光桌面版 TVBox</sub>

</div>
