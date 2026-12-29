"""Python 宿主主循环：stdin/stdout NDJSON 协议、__init/__ping/__shutdown、search/detail/play 派发与超时看门狗。"""

# [mediahub-host] Python 源执行器入口
#
# 协议（docs/IPC-CONTRACT.md）：
#   stdin  每行一个 JSON 请求
#   stdout 每行一个 JSON 响应，**绝不允许非 JSON 内容**
#   stderr 所有日志，格式 [mediahub-host][LEVEL] message
#
# 三条硬性纪律：
#   1) 单行请求的任何异常都不能杀死进程 —— 每个请求整体 try/except。
#   2) 只有主线程写 stdout；工作线程只往 holder 里塞结果。
#      否则超时后被放弃的线程会在稍后往 stdout 里写下迟到的响应，把协议搅乱。
#   3) 超时用「工作线程 + join(timeout)」实现（signal 在 Windows/线程里不可靠），
#      到点回 TIMEOUT，放弃该线程，继续服务下一行。

from __future__ import annotations

import json
import logging
import os
import sys
import threading
import time
import traceback

HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)

import compat  # noqa: E402  - 需要先插入 sys.path
import spider_loader  # noqa: E402

try:
    import doh_resolver  # noqa: E402
    doh_resolver.install()
except Exception:
    # 解析补丁失败不能影响宿主启动；退回系统 DNS
    pass

VERSION = "1.0.0"
KIND = "py"
DEFAULT_TIMEOUT_MS = 8000

ERROR_CODES = (
    "NOT_INIT", "BAD_PARAMS", "SPIDER_THROW", "NOT_FOUND",
    "UNSUPPORTED", "TIMEOUT", "CANCELLED",
)

LOG = logging.getLogger("mediahub.host")


# --------------------------------------------------------------------------
# 日志：全部 stderr
# --------------------------------------------------------------------------

class StderrFormatter(logging.Formatter):
    def format(self, record: logging.LogRecord) -> str:
        level = record.levelname if record.levelname in ("DEBUG", "INFO", "WARN", "WARNING", "ERROR") else "INFO"
        if level == "WARNING":
            level = "WARN"
        return f"[mediahub-host][{level}] {record.getMessage()}"


def _setup_logging() -> None:
    handler = logging.StreamHandler(sys.stderr)
    handler.setFormatter(StderrFormatter())
    root = logging.getLogger()
    root.handlers[:] = [handler]
    root.setLevel(logging.DEBUG if os.environ.get("MEDIAHUB_DEBUG") else logging.INFO)


# --------------------------------------------------------------------------
# 协议错误
# --------------------------------------------------------------------------

class ProtocolError(Exception):
    def __init__(self, code: str, message: str, detail: str = ""):
        super().__init__(message)
        self.code = code if code in ERROR_CODES else "SPIDER_THROW"
        self.message = message
        self.detail = detail or ""


class Cancelled(Exception):
    """源或主控主动放弃该请求时使用，映射为 CANCELLED。"""


# --------------------------------------------------------------------------
# 结果归一化（与 Node / Java 宿主逐字一致）
# --------------------------------------------------------------------------

def _as_str(value) -> str:
    if value is None:
        return ""
    if isinstance(value, str):
        return value
    if isinstance(value, bool):
        return "1" if value else "0"
    if isinstance(value, (int, float)):
        return str(int(value)) if float(value).is_integer() else str(value)
    return str(value)


def _as_int(value, fallback: int = 0) -> int:
    try:
        if value is None or value == "":
            return fallback
        return int(float(str(value).strip()))
    except (TypeError, ValueError):
        return fallback


def _norm_item(raw) -> dict | None:
    if not isinstance(raw, dict):
        return None
    item = {
        "id": _as_str(raw.get("id") or raw.get("vod_id")),
        "name": _as_str(raw.get("name") or raw.get("vod_name")),
    }
    if not item["id"] or not item["name"]:
        return None
    for key, alt in (("pic", "vod_pic"), ("remarks", "vod_remarks"), ("year", "vod_year")):
        val = _as_str(raw.get(key) or raw.get(alt))
        if val:
            item[key] = val
    return item


def _call_home(fn):
    """调用 homeContent，按形参自适应。

    TVBox 的 `homeContent(filter)` 需要一个 bool 参数（是否要筛选条件），
    而 `home()` 常常无参。用 signature 判断，避免
    「Spider.homeContent() missing 1 required positional argument: 'filter'」。
    """
    import inspect

    try:
        sig = inspect.signature(fn)
        positional = [
            p
            for p in sig.parameters.values()
            if p.kind in (p.POSITIONAL_ONLY, p.POSITIONAL_OR_KEYWORD)
        ]
        if len(positional) == 0:
            return fn()
        # homeContent 的第 1 个参数是 filter(bool)
        return fn(False)
    except (TypeError, ValueError):
        return fn(False)


def _norm_items(raw_items) -> list:
    out = []
    for raw in raw_items or []:
        item = _norm_item(raw)
        if item:
            out.append(item)
    return out


def _norm_episodes(raw_eps) -> list:
    out = []
    for idx, raw in enumerate(raw_eps or [], start=1):
        if isinstance(raw, (list, tuple)) and len(raw) >= 2:
            name, url = _as_str(raw[0]), _as_str(raw[1])
            src = "" if len(raw) < 3 else _as_str(raw[2])
        elif isinstance(raw, dict):
            name = _as_str(raw.get("name"))
            url = _as_str(raw.get("url"))
            # 线路名：不同源用不同字段（source/group/from/play_from）
            src = ""
            for k in ("source", "group", "from", "play_from"):
                v = _as_str(raw.get(k))
                if v:
                    src = v
                    break
        else:
            continue
        if not url:
            continue
        item = {"name": name or f"第{idx}集", "url": url}
        # 有线路名才写这个字段：省得前端把空串当成一条「空线路」
        if src:
            item["source"] = src
        out.append(item)
    return out


def _norm_detail(raw) -> dict | None:
    """把源返回的详情归一化成宿主统一结构。

    ## 必须两种字段名都认

    TVBox 生态的 py 源统一用 **catvod 风格**：

    ```text
    vod_id, vod_name, vod_pic, vod_year, vod_area, vod_remarks,
    vod_content, vod_director, vod_actor, vod_play_from, vod_play_url
    ```

    而宿主内部用的是短名（`id`/`name`/`episodes`…）。之前只读短名，
    于是源明明返回了完整详情，`detail["name"]` 却是空，
    被判定为 None，前端只能看到「detail returned nothing for this id」。

    剧集来源也要兼容：
    - `vod_play_from` + `vod_play_url`（TVBox 标准，「线路$$$线路」「名$地址#名$地址」）
    - `episodes`（少数源直接给数组）
    """
    if not isinstance(raw, dict):
        return None

    def pick(short: str, long: str) -> str:
        v = _as_str(raw.get(short))
        if not v:
            v = _as_str(raw.get(long))
        return v

    name = pick("name", "vod_name")
    if not name:
        return None

    # 剧集：优先 episodes 数组，否则解析 vod_play_from/vod_play_url
    episodes = _norm_episodes(raw.get("episodes"))
    if not episodes:
        episodes = _parse_play_lines(
            _as_str(raw.get("vod_play_from")), _as_str(raw.get("vod_play_url"))
        )

    detail = {
        "id": pick("id", "vod_id"),
        "name": name,
        "episodes": episodes,
    }

    # 其余字段逐个映射（短名优先，回退 vod_*）
    pairs = [
        ("pic", "vod_pic"),
        ("year", "vod_year"),
        ("area", "vod_area"),
        ("cate", "vod_class"),
        ("remarks", "vod_remarks"),
        ("content", "vod_content"),
        ("director", "vod_director"),
        ("actors", "vod_actor"),
    ]
    for short, long in pairs:
        val = pick(short, long)
        if val:
            detail[short] = val
    return detail


def _parse_play_lines(play_from: str, play_url: str) -> list:
    """解析 TVBox 的 `vod_play_from` + `vod_play_url`。

    约定：
    ```text
    vod_play_from = "线路1$$$线路2"
    vod_play_url  = "第1集$url1#第2集$url2$$$第1集$url3#..."
    ```

    ## 线路名要作为独立字段，不能拼进集名

    早期实现是 `name = f"{src} · {nm}"`，把线路名拼进剧集名。
    后果是详情页拿到的是「师兄 · 第1集」「大师兄 · 第1集」这样一长串，
    前端无法据此分组，只能全部平铺 —— 用户看到的就是
    「播放源和选集混在一起」，几百集挤成一坨没法用。

    现在把线路名放进独立的 `source` 字段，让前端按线路分组显示。
    """
    if not play_url:
        return []
    sources = [s.strip() for s in play_from.split("$$$")] if play_from else []

    out = []
    for gi, group in enumerate(play_url.split("$$$")):
        src = sources[gi].strip() if gi < len(sources) else ""
        for ep in group.split("#"):
            ep = ep.strip()
            if not ep:
                continue
            if "$" in ep:
                nm, u = ep.split("$", 1)
                nm, u = nm.strip(), u.strip()
            else:
                nm, u = "", ep
            if not u:
                continue
            item = {"name": nm or f"第 {len(out) + 1} 集", "url": u}
            if src:
                item["source"] = src
            out.append(item)
    return out


def _norm_play_urls(raw_urls) -> list:
    out = []
    for idx, raw in enumerate(raw_urls or [], start=1):
        if not isinstance(raw, dict):
            continue
        url = _as_str(raw.get("url"))
        if not url:
            continue
        headers = {}
        raw_headers = raw.get("headers")
        if isinstance(raw_headers, dict):
            headers = {str(k): _as_str(v) for k, v in raw_headers.items()}
        parse = _as_int(raw.get("parse"), 0)
        if parse not in (0, 1, 2):
            parse = 0
        out.append({
            "name": _as_str(raw.get("name")) or f"线路{idx}",
            "url": url,
            "headers": headers,
            "parse": parse,
        })
    return out


# --------------------------------------------------------------------------
# 宿主
# --------------------------------------------------------------------------

class Host:
    def __init__(self):
        self.spider: spider_loader.LoadedSpider | None = None
        self.initialised = False
        self.config: dict = {}
        self.work_dir = ""
        self._reload_busy = False
        self.timeout_ms = DEFAULT_TIMEOUT_MS
        self.started_at = time.time()
        self._out_lock = threading.Lock()
        self._stdout = sys.stdout.buffer

    # ---------- 输出 ----------
    def write_line(self, payload: dict) -> None:
        line = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
        data = line.encode("utf-8") + b"\n"
        with self._out_lock:
            try:
                self._stdout.write(data)
                self._stdout.flush()
            except Exception as exc:  # 管道断了就退出，别刷屏
                LOG.error("stdout write failed: %s", exc)

    def ok(self, req_id, result) -> None:
        self.write_line({"id": req_id, "ok": True, "result": result})

    def fail(self, req_id, code: str, message: str, detail: str = "") -> None:
        payload = {
            "id": req_id,
            "ok": False,
            "error": {
                "code": code if code in ERROR_CODES else "SPIDER_THROW",
                "message": message,
            },
        }
        if detail:
            payload["error"]["detail"] = detail
        self.write_line(payload)

    # ---------- 方法 ----------
    def handle(self, request) -> bool:
        """处理一行请求；返回 False 表示要退出进程。"""
        if not isinstance(request, dict):
            self.fail(None, "BAD_PARAMS", "request must be a JSON object", "")
            return True

        req_id = request.get("id")
        method = request.get("method")
        params = request.get("params")
        if not isinstance(params, dict):
            params = {}

        if method is None or not isinstance(method, str):
            if req_id is None:
                LOG.warning("dropping notification without method")
                return True
            self.fail(req_id, "BAD_PARAMS", "request.method must be a string", "")
            return True

        # 通知：没有 id，不响应
        if req_id is None:
            if method == "__shutdown":
                LOG.info("received __shutdown, exiting")
                return False
            LOG.warning("ignoring unsupported notification: %s", method)
            return True

        if method == "__shutdown":
            LOG.info("received __shutdown (with id), exiting without response")
            return False

        if method == "__init":
            return self._guarded(req_id, method, self._do_init, params, inline=True)
        if method == "__ping":
            self.ok(req_id, {"ts": int(time.time() * 1000), "uptimeMs": int((time.time() - self.started_at) * 1000)})
            return True
        # home / category 与 search 走同一条超时保护路径
        if method in ("search", "detail", "play", "home", "category"):
            self._with_timeout(req_id, method, params)
            return True

        self.fail(req_id, "UNSUPPORTED", f"unknown method: {method}", method)
        return True

    def _guarded(self, req_id, method, fn, params, inline=False):
        try:
            result = fn(params)
            if inline:
                self.ok(req_id, result)
            return True
        except ProtocolError as exc:
            self.fail(req_id, exc.code, exc.message, exc.detail)
        except BaseException as exc:  # noqa: BLE001 - 绝不让异常逃逸
            LOG.error("unhandled error in %s: %s\n%s", method, exc, traceback.format_exc())
            self.fail(req_id, "SPIDER_THROW", str(exc) or type(exc).__name__, type(exc).__name__)
        return True

    def _do_init(self, params) -> dict:
        config = params.get("config")
        if not isinstance(config, dict):
            raise ProtocolError("BAD_PARAMS", "params.config must be an object", "__init")

        self.timeout_ms = _as_int(params.get("timeoutMs"), DEFAULT_TIMEOUT_MS) or DEFAULT_TIMEOUT_MS
        if self.timeout_ms <= 0:
            self.timeout_ms = DEFAULT_TIMEOUT_MS
        work_dir = _as_str(params.get("workDir"))
        self.work_dir = work_dir
        proxy = _as_str(params.get("proxy"))

        compat.set_proxy(proxy)
        compat.set_default_timeout(max(1.0, self.timeout_ms / 1000.0))
        self.config = config
        self.started_at = time.time()

        api = _as_str(config.get("api"))
        LOG.info("__init key=%s type=%s api=%s timeoutMs=%s", config.get("key"), config.get("type"), api, self.timeout_ms)

        self.spider = spider_loader.load(config, work_dir=work_dir, base_dir=HERE)
        self.initialised = True
        capabilities = list(self.spider.capabilities) if self.spider else []
        if not capabilities:
            LOG.error("spider loaded with no capabilities, all methods will answer UNSUPPORTED")
        return {"kind": KIND, "version": VERSION, "capabilities": capabilities}

    # ---------- 超时执行 ----------
    def _with_timeout(self, req_id, method, params) -> None:
        holder: dict = {}

        def worker():
            try:
                holder["result"] = self._dispatch(method, params)
            except BaseException as exc:  # noqa: BLE001
                holder["error"] = exc

        thread = threading.Thread(target=worker, name=f"req-{method}", daemon=True)
        deadline_ms = self.timeout_ms
        started = time.time()
        thread.start()
        thread.join(deadline_ms / 1000.0)

        if thread.is_alive():
            # 放弃该线程：它可能永远卡在网络里，但绝不允许它再写 stdout
            LOG.error("%s exceeded %dms, abandoning worker", method, deadline_ms)
            self.fail(req_id, "TIMEOUT", f"request exceeded {deadline_ms}ms",
                      f"{method} worker abandoned after {int((time.time() - started) * 1000)}ms")
            return

        error = holder.get("error")
        if error is not None:
            if isinstance(error, ProtocolError):
                self.fail(req_id, error.code, error.message, error.detail)
            elif isinstance(error, Cancelled) or "cancel" in type(error).__name__.lower():
                self.fail(req_id, "CANCELLED", str(error) or "cancelled", method)
            else:
                LOG.error("%s failed: %s\n%s", method, error, "".join(traceback.format_exception_only(type(error), error)).strip())
                self.fail(req_id, "SPIDER_THROW", str(error) or type(error).__name__, type(error).__name__)
            return

        self.ok(req_id, holder["result"])

    # ---------- 业务派发 ----------
    def _require_spider(self, method: str, check_caps: bool = True):
        """取 spider 实例。

        `check_caps=False` 用于 home / category：这两个操作会用「尝试多个
        函数名」的策略（homeContent / home / homeVideoContent 等），
        源头声明的 capabilities 里往往不包含它们，直接用 capabilities
        拦截会把本来能用的源判死。这类操作靠 try 循环自己判断有没有实现。

        ## 空壳自动重载（2026-12-23，修「部分 py 源显示不稳定」）

        远程 py 源在 `__init` 时若下载失败（TLS 握手偶发被重置、超时），
        之前会永久得到一个 capabilities=[] 的空壳；之后所有 home/category/
        search/detail/play 都直接失败，直到整个进程被回收重建。
        现在：发现 spider 为空壳时，**当场用原 config 重新 load 一次**
        （spider_loader 内部有 4 次重试 + 宽松 SSL + 本地缓存兜底），
        成功就继续服务本请求并把新 capabilities 写日志。
        """
        if not self.initialised or self.spider is None:
            raise ProtocolError("NOT_INIT", "spider not initialised, send __init first", method)
        if not getattr(self.spider, "capabilities", None) and self.config:
            self._reload_spider()
        if check_caps and method not in self.spider.capabilities:
            raise ProtocolError("UNSUPPORTED", f"this source does not implement {method}", method)
        return self.spider

    def _reload_spider(self):
        """spider 为空壳时按原 config 重新加载（仅当上次加载失败过才尝试）。"""
        if getattr(self, "_reload_busy", False):
            return
        self._reload_busy = True
        try:
            LOG.warning("spider has no capabilities; reloading from config (key=%s)", self.config.get("key"))
            fresh = spider_loader.load(self.config, work_dir=self.work_dir, base_dir=HERE)
            if fresh and fresh.capabilities:
                self.spider = fresh
                LOG.info("spider reloaded ok: caps=%s", ",".join(fresh.capabilities))
            else:
                LOG.error("spider reload still has no capabilities")
        except Exception as exc:  # noqa: BLE001
            LOG.error("spider reload failed: %s: %s", type(exc).__name__, exc)
        finally:
            self._reload_busy = False

    def _dispatch(self, method: str, params: dict) -> dict:
        if method == "search":
            return self._search(params)
        if method == "detail":
            return self._detail(params)
        if method == "play":
            return self._play(params)
        # 首页内容与分类：很多 py 源的首页/分类才是内容入口，
        # 只支持 search 会导致「点播页一直空」。
        if method == "home":
            return self._home(params)
        if method == "category":
            return self._category(params)
        raise ProtocolError("UNSUPPORTED", f"unknown method: {method}", method)

    def _home(self, params: dict) -> dict:
        """首页内容（homeContent）。

        直接返回**源原始结构**（`{list:[...], class:[...]}`），
        不要包成 `{"home": ...}` —— Rust 侧的 `site_home` 是按
        `raw.get("list")` 解析的，多包一层会解析不到。

        py 源的写法差异很大：有的叫 homeContent、有的 home。
        按顺序尝试，取第一个有内容的。
        """
        spider = self._require_spider("home", check_caps=False)
        if "home" not in spider.funcs:
            return {"list": []}
        try:
            raw = _call_home(spider.funcs["home"])
        except Exception as exc:
            LOG.error("homeContent failed: %s: %s", type(exc).__name__, exc)
            return {"list": []}

        # ## 首页列表补全（2026-12-23，修「部分 py 源首页 0 条」）
        #
        # 很多 TVBox py 源的 homeContent 只返回 class 分类，
        # 首页视频列表由**另一个方法** `homeVideoContent` 提供（TVBox 标准约定）。
        # 之前宿主只调 homeContent → list 为空 → 点播页显示「0 条、8 个分类」。
        # 现在：homeContent 返回的 list 为空时，再尝试 homeVideoContent / homeVideos，
        # 把它的 list 并回结果。
        def _extract(raw_obj):
            if not raw_obj:
                return [], None
            if isinstance(raw_obj, list):
                return _norm_items(raw_obj), None
            if isinstance(raw_obj, dict):
                items = raw_obj.get("list")
                return (_norm_items(items) if isinstance(items, list) else []), raw_obj
            return [], None

        items, obj = _extract(raw)
        out = dict(obj) if isinstance(obj, dict) else {}
        if not items:
            for alt in ("homeVideoContent", "homeVideos"):
                fn = None
                # 类形态（class Spider(Spider)）必须从实例取方法；从 module
                # 取到的是未绑定的函数，调用时缺 self 会失败。
                for src in (getattr(spider, "instance", None), spider.module):
                    cand = getattr(src, alt, None) if src is not None else None
                    if callable(cand):
                        fn = cand
                        break
                if fn is None:
                    continue
                try:
                    alt_raw = _call_home(fn)
                except Exception as exc:  # noqa: BLE001
                    LOG.warning("%s failed: %s: %s", alt, type(exc).__name__, exc)
                    continue
                alt_items, _ = _extract(alt_raw)
                if alt_items:
                    items = alt_items
                    LOG.info("home: %s filled %d items", alt, len(items))
                    break
        out["list"] = items
        return out

    def _category(self, params: dict) -> dict:
        """分类内容（categoryContent）。

        TVBox 签名：`categoryContent(tid, pg, filter, extend)`。
        同样直接返回源原始结构（含 `list`）。
        """
        spider = self._require_spider("category", check_caps=False)
        tid = _as_str(params.get("tid"))
        page = _as_int(params.get("page"), 1)
        if page < 1:
            page = 1
        filt = bool(params.get("filter"))
        extend = params.get("extend")
        if not isinstance(extend, dict):
            extend = {}

        for name in ("categoryContent", "category"):
            try:
                raw = self.spider.call(
                    name, (tid, page, filt, extend), {"tid": tid, "page": page}
                )
            except Exception:
                continue
            if raw:
                if isinstance(raw, list):
                    return {"list": _norm_items(raw), "page": page}
                if isinstance(raw, dict):
                    items = raw.get("list")
                    if isinstance(items, list):
                        out = dict(raw)
                        out["list"] = _norm_items(items)
                        return out
                    return raw
        return {"list": [], "page": page}

    def _search(self, params: dict) -> dict:
        spider = self._require_spider("search")
        if "key" in params and not isinstance(params["key"], str):
            raise ProtocolError("BAD_PARAMS", "params.key must be a string", "search")
        key = _as_str(params.get("key"))
        page = _as_int(params.get("page"), 1)
        if page < 1:
            page = 1
        quick = bool(params.get("quick"))

        raw = spider.call("search", (key, page, quick), {"key": key, "page": page, "quick": quick, "wd": key})
        if isinstance(raw, list):
            raw_items, out_page, has_next = raw, page, False
        elif isinstance(raw, dict):
            raw_items = raw.get("items") or raw.get("list") or []
            out_page = _as_int(raw.get("page"), page) or page
            has_next = bool(raw.get("hasNext"))
        elif raw is None:
            raw_items, out_page, has_next = [], page, False
        else:
            raise ProtocolError("SPIDER_THROW", "search returned unsupported type", type(raw).__name__)

        return {"items": _norm_items(raw_items), "page": out_page, "hasNext": has_next}

    def _detail(self, params: dict) -> dict:
        spider = self._require_spider("detail")
        ident = _as_str(params.get("id"))
        if not ident:
            raise ProtocolError("BAD_PARAMS", "params.id is required", "detail")

        raw = spider.call("detail", (ident,), {"id": ident, "vid": ident})
        # 源可能返回 {list:[{...}]}、{detail:{...}} 或直接 {...}，逐个解包
        if isinstance(raw, dict):
            if isinstance(raw.get("detail"), dict):
                raw = raw["detail"]
            elif isinstance(raw.get("list"), list) and raw["list"]:
                raw = raw["list"][0]
        detail = _norm_detail(raw)
        if detail is None:
            raise ProtocolError("NOT_FOUND", "detail returned nothing for this id", ident)
        if not detail.get("id"):
            detail["id"] = ident
        return {"detail": detail}

    def _play(self, params: dict) -> dict:
        spider = self._require_spider("play")
        flag = _as_str(params.get("flag"))
        if not flag:
            raise ProtocolError("BAD_PARAMS", "params.flag is required", "play")
        ident = _as_str(params.get("id"))

        # TVBox 的签名是 `playerContent(flag, id, vipFlags)`，三个参数。
        # 之前只传两个，源里带 vipFlags 形参的直接 TypeError：
        # 「Spider.playerContent() missing 1 required positional argument: 'vipFlags'」。
        # vipFlags 传空列表（TTBox 里它是「VIP 解析标记」的可选列表）。
        raw = spider.call(
            "play",
            (flag, ident, []),
            {"flag": flag, "id": ident, "url": flag, "playUrl": flag},
        )

        # TVBox 的 playerContent 标准返回是**单个对象**：
        #   {"parse":0, "url":"...", "header":{...}, "jx":0}
        # 而宿主统一结构是 {"urls":[{name,url,headers,parse}]}。
        # 之前只认 raw["urls"]，于是标准格式的源永远「play returned no playable url」。
        if isinstance(raw, dict) and raw.get("url"):
            hdr = raw.get("header")
            headers = {str(k): _as_str(v) for k, v in hdr.items()} if isinstance(hdr, dict) else {}
            parse = _as_int(raw.get("parse"), 0)
            if parse not in (0, 1, 2):
                parse = 0
            url = _as_str(raw.get("url"))
            if url:
                return {
                    "urls": [
                        {
                            "name": _as_str(raw.get("name")) or "默认线路",
                            "url": url,
                            "headers": headers,
                            "parse": parse,
                        }
                    ]
                }

        if isinstance(raw, dict):
            raw_urls = raw.get("urls")
        elif isinstance(raw, list):
            raw_urls = raw
        else:
            raw_urls = None
        urls = _norm_play_urls(raw_urls)
        if not urls:
            raise ProtocolError("NOT_FOUND", "play returned no playable url", flag)
        return {"urls": urls}


def main() -> int:
    _setup_logging()
    host = Host()
    LOG.info("python host %s ready (pid=%s)", VERSION, os.getpid())
    stdin = sys.stdin.buffer
    while True:
        try:
            raw_line = stdin.readline()
        except KeyboardInterrupt:  # pragma: no cover
            LOG.info("interrupted, exiting")
            return 0
        except Exception as exc:  # noqa: BLE001
            LOG.error("stdin read failed: %s", exc)
            return 0
        if not raw_line:
            LOG.info("stdin closed, exiting")
            return 0

        text = raw_line.decode("utf-8-sig", "replace").strip()
        if not text:
            continue

        try:
            request = json.loads(text)
        except ValueError as exc:
            LOG.error("invalid JSON on stdin: %s", exc)
            host.fail(None, "BAD_PARAMS", "invalid JSON on stdin", str(exc)[:200])
            continue

        try:
            keep_running = host.handle(request)
        except BaseException as exc:  # noqa: BLE001 - 最后一道防线
            LOG.error("fatal-ish error while handling request: %s\n%s", exc, traceback.format_exc())
            keep_running = True
        if not keep_running:
            break
    return 0


if __name__ == "__main__":
    sys.exit(main())
