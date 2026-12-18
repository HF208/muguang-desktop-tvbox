# 暮光 内部协议契约 v1

本文件是 **Rust 主控 ↔ 各语言源执行器** 之间的唯一约定。任何 sidecar（py / drpy / jar）都必须实现它，
前端的类型定义（`src/lib/types.ts`）与 Rust 的 DTO（`src-tauri/src/model.rs`）必须与本文件逐字对应。

## 1. 传输层

- 传输：**子进程 stdio**（`stdin` 收、`stdout` 发），行分隔 JSON（NDJSON，`\n` 结尾，UTF-8，禁止 BOM）。
- 每个请求/响应必须是**单行**（内部换行需转义）。不得向 `stdout` 打印任何日志，
  日志一律写 `stderr`（Rust 侧按行收集进 `runtime://log` 事件）。
- 启动握手：主控先发 `__init`，sidecar 必须在其后 10s 内回 `__init` 响应，否则进程被判死并 kill。
- 单请求硬超时：默认 **8000ms**（可由 `__init.params.timeoutMs` 覆盖）。超时后主控 **直接 kill 进程**，
  不做优雅等待（Java/Python 源的死锁无法从外部可靠打断）。

## 2. 信封

请求：

```json
{"id":"7f3a-uuid","method":"search","params":{"key":"庆余年","page":1,"quick":false}}
```

成功响应：

```json
{"id":"7f3a-uuid","ok":true,"result":{"items":[],"page":1,"hasNext":false}}
```

失败响应：

```json
{"id":"7f3a-uuid","ok":false,"error":{"code":"SPIDER_THROW","message":"boom","detail":"at Foo.bar(Foo.java:12)"}}
```

通知（无 `id`，主控发给 sidecar，sidecar 不回应）：`{"method":"__shutdown"}`

### 错误码

| code | 含义 | 主控处置 |
|---|---|---|
| `NOT_INIT` | 未握手就调用 | 重发 `__init` |
| `BAD_PARAMS` | 参数缺失/类型错 | 记日志，不重启 |
| `SPIDER_THROW` | 源内部异常 | 记日志 + 该源降级 |
| `NOT_FOUND` | 空结果 | 返回空列表 |
| `UNSUPPORTED` | 该校验能力不支持（如不支持 `play`） | 隐藏对应按钮 |
| `TIMEOUT` | 源内部自判超时 | 同上，主控仍判死 |
| `CANCELLED` | 用户取消 | 静默丢弃 |

## 3. 方法

### 3.1 `__init`

params：

```json
{
  "config": {"key":"site_czzy","name":"厂长资源","type":"jar","api":"./spider.jar","ext":"http://host/?do=czzy"},
  "site":   {"key":"site_czzy","name":"厂长资源","origin":"sub:abc123"},
  "timeoutMs": 8000,
  "workDir": "C:\\Users\\x\\AppData\\Local\\MediaHub\\runtime\\site_czzy",
  "proxy": "http://127.0.0.1:52311"
}
```

result：`{"kind":"jar","version":"1.0.0","capabilities":["search","detail","play"]}`

### 3.2 `search`

params：`{"key":"<关键词>","page":1,"quick":false}`
result：`{"items":[Item],"page":1,"hasNext":true}`

### 3.3 `detail`

params：`{"id":"<Item.id>"}`
result：`{"detail":Detail}`

### 3.4 `play`

params：`{"flag":"<Episode.url>","id":"<可选，部分源需要>"}`
result：`{"urls":[PlayUrl]}`

### 3.5 `__ping`

params：`{}` → result：`{"ts":1733400000000,"uptimeMs":1234}`，主控 30s 一次探活。

## 4. 数据结构

### Item

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `id` | string | ✔ | 源内唯一，通常为详情页 URL 或 vod_id |
| `name` | string | ✔ | 标题 |
| `pic` | string? | | 封面，http(s) 绝对地址 |
| `remarks` | string? | | 备注（"更新至第12集"） |
| `year` | string? | | 年份 |

### Detail

| 字段 | 类型 | 必填 |
|---|---|---|
| `id` `name` | string | ✔ |
| `pic` `year` `area` `cate` `remarks` `content` `director` `actors` | string? | |
| `episodes` | `[{name,url}]` | ✔（可为空数组） |

### PlayUrl

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `name` | string | ✔ | 线路名 |
| `url` | string | ✔ | 直链或待解析地址 |
| `headers` | `{k:v}` | ✔（可为 `{}`） | 播放器必须带上 |
| `parse` | int | ✔ | `0`=直链可播，`1`=需嗅探，`2`=需 WebView 解析 |

## 5. 源描述（主控 → 主控，用于实例化 sidecar）

```json
{
  "key": "site_czzy",
  "name": "厂长资源",
  "type": "jar",
  "api": "./spider.jar",
  "ext": "http://host/?do=czzy",
  "searchable": true,
  "quickSearch": true,
  "origin": "sub:abc123"
}
```

`type` ∈ `js | py | drpy | jar | builtin`。

## 6. 兼容层要求（重要）

为了让存量 TVBox 源可用，sidecar 必须提供以下函数别名：

- 选择器：`pdfh`（单条）、`pdfa`（多条）、`pd`（去标签取文本）。**本质是 cheerio/CSS 选择器**：
  - `pdfh(html, "div.item&&Text")` → 取 `Text` 属性/文本
  - `pdfa(html, "ul li")` → 数组
- 请求：`req(url, opt)` / `http(url, opt)`，`opt` 含 `{method, headers, body, timeout}`；
  返回 `{code, headers, content}`。`content` 为字符串，`json` 另存解析结果。
- 工具：`joinUrl(base, path)`、`getQuery`、`md5(text)`、`base64Encode`。
- 主控统一注入 UA/Referer/Cookie：sidecar 的 `req` 必须能透传 `headers` 给主控代理（见 `__init.params.proxy`）。
