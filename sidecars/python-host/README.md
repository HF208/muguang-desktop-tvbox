# python-host — Python 源执行器

> [mediahub-host] MediaHub 的 Python sidecar：常驻进程，stdin/stdout 走 NDJSON 协议，按需动态加载 `.py` 源。

## 文件

| 文件 | 职责 |
|---|---|
| `main.py` | 主循环：逐行读 stdin、派发 `__init`/`__ping`/`__shutdown`/`search`/`detail`/`play`、超时看门狗 |
| `spider_loader.py` | 按 `config.api` 用 `importlib` 动态加载源，探测 `search/detail/play` 生成 capabilities |
| `compat.py` | TVBox 兼容层：`req/http`、`pdfh/pdfa/pd`、`joinUrl`、`getQuery`、`md5`、`base64*` |
| `spiders/demo_py.py` | 离线示例源（硬编码假数据 + 真实的 HTML 解析链路） |
| `requirements.txt` | 标准库即可运行；第三方仅列为注释 |

## 单独调试

不需要任何依赖，只要有 Python 3.10+：

```bash
# 1) 最简探活（不需要 __init）
echo '{"id":"1","method":"__ping"}' | python main.py
# {"id":"1","ok":true,"result":{"ts":1733400000000,"uptimeMs":3}}

# 2) 完整链路：握手 -> 搜索 -> 详情 -> 播放
printf '%s\n' \
 '{"id":"1","method":"__init","params":{"config":{"key":"demo","name":"Demo","type":"py","api":"./spiders/demo_py.py"},"timeoutMs":8000}}' \
 '{"id":"2","method":"search","params":{"key":"庆余年","page":1,"quick":false}}' \
 '{"id":"3","method":"detail","params":{"id":"https://example.invalid/detail/demo-1"}}' \
 '{"id":"4","method":"play","params":{"flag":"https://example.invalid/play/demo-1/1.m3u8"}}' \
 '{"method":"__shutdown"}' | python main.py
```

Windows PowerShell：

```powershell
@(
 '{"id":"1","method":"__init","params":{"config":{"api":"./spiders/demo_py.py"}}}',
 '{"id":"2","method":"search","params":{"key":"庆余年","page":1}}',
 '{"method":"__shutdown"}'
) -join "`n" | python main.py
```

开 `MEDIAHUB_DEBUG=1` 可把日志级别降到 DEBUG。

## 行为约定

- **stdout 只有 JSON**：日志全部 `[mediahub-host][LEVEL] message` 写到 stderr。
- **单请求异常不杀进程**：每个请求整体 `try/except`；源里 `raise` 映射为 `SPIDER_THROW`，
  `SystemExit`/`KeyboardInterrupt` 也不会穿透主循环。
- **超时**：工作线程 + `join(timeoutMs)`，到点回 `TIMEOUT` 并**放弃该线程**。
  被放弃的线程只往内存里写结果，永远不碰 stdout——它不是 daemon 之外的守护线程而是 daemon，
  所以管道关闭时不会阻塞进程退出。
- **找不到的源不算致命**：`__init` 永远返回 `ok:true`，加载失败时 `capabilities: []` 并在 stderr 写原因，
  后续方法一律回 `UNSUPPORTED`。

## 写一个源

把 `.py` 放到任意路径，`config.api` 指向它即可。导出以下任意组合，缺哪个就没有哪个能力：

```python
HEADERS = {"User-Agent": "Mozilla/5.0 ...", "Referer": "https://site/"}

def search(key, page=1, quick=False):
    # 可以 return {"items":[...], "page":page, "hasNext":bool}，也可以直接 return [...]
    return {"items": [{"id": "https://site/detail/1", "name": key, "pic": "", "remarks": "", "year": ""}],
            "page": page, "hasNext": False}

def detail(id):
    return {"detail": {"id": id, "name": "...", "episodes": [{"name": "第1集", "url": "https://...m3u8"}]}}

def play(flag, id=""):
    return {"urls": [{"name": "线路1", "url": flag, "headers": HEADERS, "parse": 0}]}
```

调用约定是**自适应**的：形参个数为 1 且名字像 `params/p/opt` 时，宿主会传整个 params dict；
否则按 `(key, page, quick)` / `(id)` / `(flag, id)` 位置传参。也支持 `class Spider:` 形式。

兼容层用法（与 TVBox 一致）：

```python
import compat

html  = compat.req(url, {"method": "GET", "headers": HEADERS})["content"]
cards = compat.pdfa(html, "div.item")            # -> ["<div class=item>...</div>", ...]
name  = compat.pdfh(cards[0], "a&&title")        # 取属性
text  = compat.pdfh(cards[0], "span.remarks&&Text")
plain = compat.pd(html, "div.content")           # 去标签取文本
```

选择器支持：`tag`、`#id`、`.cls`、`[attr]`、`[attr=v]`、空格后代、`>` 子代、逗号并集，
以及 `&&` 后缀（`Text` / `Html` / `OuterHtml` / 任意属性名）。这是 TVBox 高频子集的实现，
**不是**完整 CSS3；复杂选择器请用正则或在源里自行解析。

## 已知边界

- 被判定超时的线程仍会在后台跑完（Python 无法安全 `kill` 线程），只是它的结果被丢弃。
  如果源里有副作用（写文件），副作用仍会落地。
- 远程 `config.api`（`http(s)://`）会下载源码后 `exec`，等价于执行任意代码——这和 TVBox 加载远程源
  是同一类信任模型，主控侧应只在用户显式添加该源时启用。
