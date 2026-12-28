"""按 config.api 动态加载 Python spider 模块，并把 search/detail/play 归一化成统一调用面。"""

# [mediahub-host] Python spider 加载器
#
# 约定（源码侧只需满足其一）：
#   1) 模块级函数：def search(key, page, quick) / detail(id) / play(flag, id)
#      —— 只写一个 dict 形参的版本也支持：def search(params)
#   2) 类：class Spider: 同名方法（宿主会自动无参实例化）
#
# 导出缺失即视为不支持该能力：capabilities 里不含对应项，宿主回 UNSUPPORTED。

from __future__ import annotations

import hashlib
import importlib
import importlib.util
import inspect
import logging
import os
import sys
from typing import Any, Callable

LOG = logging.getLogger("mediahub.loader")

# home/category 也要暴露：点播页靠它们在首屏拿到海报墙与分类标签。
CAPABILITIES = ("search", "detail", "play", "home", "category")
_SINGLE_DICT_HINT = ("params", "p", "opt")


class LoadedSpider:
    """一次 __init 的产物：capabilities + 已绑定的可调用对象集合。"""

    def __init__(self, api: str = "", module: Any = None):
        self.api = api
        self.module = module
        self.instance: Any = None
        self.funcs: dict[str, Callable] = {}
        self.capabilities: list[str] = []

    def __repr__(self) -> str:  # pragma: no cover
        return f"<LoadedSpider api={self.api!r} caps={self.capabilities}>"

    # --- 统一调用面：把 (key,page,quick)/(id)/(flag,id) 适配到源的形参风格 ---
    def call(self, method: str, args: tuple, params: dict) -> Any:
        fn = self.funcs.get(method)
        if fn is None:
            raise KeyError(method)
        return _invoke(fn, args, params, method)


def _invoke(fn: Callable, args: tuple, params: dict, method: str = "") -> Any:
    """按形参名自适应调用 TVBox / catvod 两种风格的源方法。

    仅按位置传参是不够的：
      * Python TVBox 的 `searchContent(key, quick, pg)` 与宿主统一顺序
        `(key, page, quick)` 不同（中间两个参数是反的）；
      * `detailContent(ids)` 的 `ids` 标准是**列表**，而统一调用层只有单个 id；
      * `playerContent(flag, id, vipFlags)` 的 `flag` 是线路名、`id` 是剧集地址；
      * 少数源写成 `search(params)`，要传整个 params dict。
    这里按形参名映射，认不出的名字再退回位置传参。
    """
    try:
        sig = inspect.signature(fn)
        positional = [
            p for p in sig.parameters.values()
            if p.kind in (p.POSITIONAL_ONLY, p.POSITIONAL_OR_KEYWORD)
        ]
        has_varargs = any(p.kind == p.VAR_POSITIONAL for p in sig.parameters.values())
    except (TypeError, ValueError):
        return fn(*args)

    if has_varargs:
        return fn(*args)
    if not positional:
        return fn()
    if len(positional) == 1 and len(args) == 1:
        name = positional[0].name.lower()
        if name in ("params", "p", "opt", "ctx", "options"):
            return fn(params)

    mapped = []
    for i in range(min(len(positional), len(args))):
        n = positional[i].name.lower()
        if n in ("key", "wd", "word", "keyword", "kw"):
            val = params.get("key", args[0] if args else "")
        elif n in ("quick", "f", "is_quick"):
            val = params.get("quick", args[2] if len(args) > 2 else False)
        elif n in ("pg", "page", "pageno"):
            val = params.get("page", args[1] if len(args) > 1 else 1)
        elif n in ("tid", "type", "type_id", "typeid"):
            val = params.get("tid", args[0] if args else "")
        elif n in ("filter", "filt", "filters"):
            # 分类的 filter 是 bool；homeContent(filter) 无参时用 False。
            val = args[2] if len(args) > 2 else False
        elif n in ("extend", "ext", "filters_map"):
            val = args[3] if len(args) > 3 else {}
        elif n == "ids":
            base = params.get("id", params.get("vid", args[0] if args else ""))
            val = base if isinstance(base, (list, tuple)) else ([base] if base not in (None, "") else [])
        elif n in ("id", "vid"):
            val = params.get("id") or params.get("vid") or (args[0] if args else "")
        elif n in ("flag", "playflag", "play_flag", "line"):
            val = params.get("flag", args[0] if args else "")
        elif n in ("vipflags", "vip_flags", "viplist"):
            val = args[2] if len(args) > 2 else []
        else:
            val = args[i]
        mapped.append(val)
    return fn(*mapped)


def _module_name_for(path: str) -> str:
    digest = hashlib.md5(path.encode("utf-8")).hexdigest()[:10]
    stem = os.path.splitext(os.path.basename(path))[0]
    safe = "".join(ch if ch.isalnum() or ch == "_" else "_" for ch in stem) or "spider"
    return f"mediahub_spider_{safe}_{digest}"


def _resolve_path(api: str, work_dir: str, base_dir: str) -> str | None:
    """把 config.api 解析成绝对路径；解析不到返回 None。"""
    candidates = []
    if os.path.isabs(api):
        candidates.append(api)
    else:
        if work_dir:
            candidates.append(os.path.join(work_dir, api))
        candidates.append(os.path.join(base_dir, api))
        candidates.append(os.path.abspath(api))
    for cand in candidates:
        resolved = os.path.abspath(cand)
        if os.path.isfile(resolved):
            return resolved
    return None


def _bind_functions(target: Any, spider: LoadedSpider) -> None:
    """把源的方法绑定成统一调用面。

    ## 名称映射是关键

    TVBox 生态的 py 源用的是 **catvod 风格的方法名**：

    | 宿主能力 | 源里的方法 |
    |---|---|
    | search   | `searchContent`（少数写 `search`） |
    | detail   | `detailContent` |
    | play     | `playerContent` |
    | home     | `homeContent` / `homeVideoContent` |
    | category | `categoryContent` |

    之前只按 `search`/`detail`/`play` 去找，而源里根本没有这三个名字
    （实测 35791 源导出的是 searchContent/detailContent/playerContent），
    于是 capabilities 永远为空、所有调用回 UNSUPPORTED。
    这是「源能下载、能 exec，但点了没内容」的真正原因。
    """
    # 能力 -> 候选方法名（按优先级）
    ALIASES = {
        "search": ("searchContent", "search"),
        "detail": ("detailContent", "detail"),
        "play": ("playerContent", "play", "player"),
        "home": ("homeContent", "home", "homeVideoContent"),
        "category": ("categoryContent", "category"),
    }

    for cap, names in ALIASES.items():
        for name in names:
            fn = getattr(target, name, None)
            if callable(fn):
                spider.funcs[cap] = fn
                break

    spider.capabilities = [cap for cap in CAPABILITIES if cap in spider.funcs]


def load(config: dict, work_dir: str = "", base_dir: str = "") -> LoadedSpider:
    """加载 spider；任何失败都只写 stderr 并返回空 capabilities，绝不抛出。"""
    # 必须先装 base 兼容层：几乎所有 TVBox py 源都写
    # `from base.spider import Spider`，不装模块会直接
    # ModuleNotFoundError，进而 capabilities 为空、全部方法 UNSUPPORTED。
    try:
        import base_shim

        base_shim.install()
    except Exception as exc:  # noqa: BLE001
        LOG.error("failed to install base shim: %s: %s", type(exc).__name__, exc)

    api = str((config or {}).get("api") or "").strip()
    spider = LoadedSpider(api=api)
    if not api:
        LOG.error("config.api is empty, no spider loaded")
        return spider

    if api.startswith(("http://", "https://")):
        # 远程 py 源：交给 python 宿主下载会更安全，但这里保持最小实现——
        # 只用 urllib 抓源码再 exec 到独立模块里。
        return _load_remote(api, spider, work_dir=work_dir)

    path = _resolve_path(api, work_dir, base_dir)
    if not path:
        LOG.error("spider not found: api=%r workDir=%r baseDir=%r", api, work_dir, base_dir)
        return spider

    name = _module_name_for(path)
    try:
        spec = importlib.util.spec_from_file_location(name, path)
        if spec is None or spec.loader is None:
            LOG.error("cannot build module spec for %s", path)
            return spider
        module = importlib.util.module_from_spec(spec)
        # 让源里 `import compat` / `from compat import *` 能解析到宿主目录
        # 以及源脚本旁边自己的辅助模块（本地导入时很常见）。
        script_dir = os.path.dirname(os.path.abspath(path))
        for p in (base_dir, script_dir):
            if p and p not in sys.path:
                sys.path.insert(0, p)
        sys.modules[name] = module
        spec.loader.exec_module(module)
    except BaseException as exc:  # noqa: BLE001 - 源可能 sys.exit / 抛任何东西
        LOG.error("failed to import spider %s: %s: %s", path, type(exc).__name__, exc)
        sys.modules.pop(name, None)
        return spider

    spider.module = module
    instance = None
    cls = getattr(module, "Spider", None)
    if inspect.isclass(cls):
        try:
            instance = _instantiate(cls, config)
        except BaseException as exc:  # noqa: BLE001
            LOG.error("failed to instantiate Spider class: %s: %s", type(exc).__name__, exc)
            instance = None

    if instance is not None:
        spider.instance = instance
        # ## 本地源也要调用 init(ext)
        #
        # 远程分支一直有这一步，本地分支却漏了。TVBox 的 py 源几乎都在
        # init() 里初始化域名/token/自检；不调用的话 `self.xxx` 全是缺省，
        # 首页/分类/搜索/详情要么空要么直接 AttributeError。
        ext = str((config or {}).get("ext") or "")
        init_fn = getattr(instance, "init", None)
        if callable(init_fn):
            try:
                init_fn(ext)
            except TypeError:
                try:
                    init_fn()
                except BaseException as exc:  # noqa: BLE001
                    LOG.warning("local spider init() failed: %s: %s", type(exc).__name__, exc)
            except BaseException as exc:  # noqa: BLE001
                LOG.warning("local spider init() failed: %s: %s", type(exc).__name__, exc)
        _bind_functions(instance, spider)
    if not spider.capabilities:
        _bind_functions(module, spider)
    if not spider.capabilities:
        LOG.error("spider %s exports none of search/detail/play", path)
    else:
        LOG.info("loaded spider %s caps=%s", path, ",".join(spider.capabilities))
    return spider


def _instantiate(cls: Any, config: dict | None = None) -> Any:
    """尽量无参实例化；退而支持 __init__(self, config) / __init__(self, ext) 风格。"""
    config = config or {}
    ext = str(config.get("ext") or "")
    for args in ((), (config,), (ext,), (ext, config)):
        try:
            return cls(*args)
        except TypeError as exc:
            last = exc
            if "required positional argument" not in str(exc):
                raise
    raise last  # pragma: no cover - 所有形态都失败时抛出最后一个 TypeError


def _decode_body(raw: bytes, encoding: str = "") -> str:
    """把 HTTP 响应体解成文本。

    ## 为什么必须处理压缩

    很多源站（尤其是把 .py 挂在 down.php 后面的那类）会对脚本做 gzip 压缩，
    而且**不看请求头**直接返回压缩体。`urllib` 不会自动解压，于是
    `raw.decode("utf-8", "replace")` 得到的是一堆乱码 ——
    再 `exec` 就语法错误，最终表现是「源加载成功但 capabilities 为空，
    所有方法都回 UNSUPPORTED」。

    这里按「魔数优先，其次 Content-Encoding」的顺序判断，两种都覆盖。
    """
    import gzip
    import zlib

    data = raw
    # 1) gzip 魔数 1f 8b
    if len(data) >= 2 and data[0] == 0x1F and data[1] == 0x8B:
        try:
            data = gzip.decompress(data)
        except Exception:  # noqa: BLE001
            pass
    # 2) zlib 魔数 78 01/9c/da
    elif len(data) >= 2 and data[0] == 0x78 and data[1] in (0x01, 0x9C, 0xDA):
        try:
            data = zlib.decompress(data)
        except Exception:  # noqa: BLE001
            pass
    # 3) 按响应头再兜一层（有些站压缩后魔数不标准）
    else:
        enc = (encoding or "").lower()
        if "gzip" in enc:
            try:
                data = gzip.decompress(data)
            except Exception:  # noqa: BLE001
                pass
        elif "deflate" in enc:
            try:
                data = zlib.decompress(data)
            except Exception:  # noqa: BLE001
                try:
                    data = zlib.decompress(data, -zlib.MAX_WBITS)
                except Exception:  # noqa: BLE001
                    pass

    # 去 BOM
    text = data.decode("utf-8", "replace")
    return text.lstrip("\ufeff")


def _load_remote(api: str, spider: LoadedSpider, work_dir: str = "") -> LoadedSpider:
    """远程 py 源：下载源码到内存模块。

    ## 为什么必须重试 + 本地缓存 + 宽松 SSL（2026-12-23 修「部分 py 源显示不稳定」）

    之前的实现是「一次 urlopen，15s 超时，SSL 严格校验；失败只打一行日志、
    返回空 capabilities」。实测这条链路很脆弱：
      - 源站（如 pan.szfx.top）偶发 TLS 握手被重置（`_ssl.c:993: The handshake
        operation was aborted`）或超时；
      - 一次失败后本进程的 spider 永久是空壳（capabilities=[]），
        之后 home/category/search/detail/play 全回 UNSUPPORTED 或空列表，
        用户看到的就是「该源时好时坏、首页 0 条、分类 0 条」。
    现在：
      1. 最多尝试 4 次（间隔 0.4/0.8/1.2s），每次 20s 超时；
      2. 首次用系统默认 SSL；握手类错误自动改用不校验证书的 context 再试
         （源站证书链在部分网络下不完整；源脚本本身是公开代码，无凭据风险）；
      3. 下载成功的源码写到 work_dir 的缓存文件（`_remote_spider_<md5>.py`），
         后续网络全挂时回退到上次成功版本 —— 保证「至少不是空壳」。
    """
    import hashlib
    import time
    import urllib.request
    from urllib.parse import quote

    # ## URL 必须先 ASCII 化
    #
    # `urllib` 对含中文的 URL（如 `.../236/世界听书.py`）会抛
    #   UnicodeEncodeError: 'ascii' codec can't encode characters ...
    # 因为 http.client 要求请求行只能是 ASCII。把非 ASCII 字符百分号转义即可；
    # 已编码的 `%xx` 与 URL 分隔符要保留（safe 里含 `%`），避免二次转义。
    req_url = quote(api, safe=":/?#[]@!$&'()*+,;=%")
    cache_path = ""
    if work_dir:
        try:
            os.makedirs(work_dir, exist_ok=True)
            digest = hashlib.md5(api.encode("utf-8")).hexdigest()[:12]
            cache_path = os.path.join(work_dir, f"_remote_spider_{digest}.py")
        except Exception:  # noqa: BLE001
            cache_path = ""

    source = ""
    last_err = ""
    # 构建 SSL context 列表：默认校验 → 不校验（握手失败时的回退）
    contexts = []
    try:
        import ssl

        contexts.append(("strict", ssl.create_default_context()))
        try:
            contexts.append(("relaxed", ssl._create_unverified_context()))
        except Exception:  # noqa: BLE001
            pass
    except Exception:  # noqa: BLE001
        contexts = [("default", None)]

    for attempt in range(4):
        ctx_name, ctx = contexts[min(attempt, len(contexts) - 1)]
        try:
            req = urllib.request.Request(
                req_url,
                headers={
                    # 源站的常见 UA 白名单要求
                    "User-Agent": "okhttp/3.12.0",
                    "Accept-Encoding": "gzip, deflate",
                    "Connection": "close",
                },
            )
            kwargs = {"timeout": 20}
            if ctx is not None:
                kwargs["context"] = ctx
            with urllib.request.urlopen(req, **kwargs) as resp:
                raw = resp.read()
                enc = resp.headers.get("Content-Encoding", "")
            decoded = _decode_body(raw, enc)
            if decoded and len(decoded.strip()) > 20:
                source = decoded
                # 写本地缓存，供网络全挂时兜底
                if cache_path:
                    try:
                        with open(cache_path, "w", encoding="utf-8") as fh:
                            fh.write(decoded)
                    except Exception:  # noqa: BLE001
                        pass
                break
            last_err = f"empty body ({len(raw)} bytes)"
        except Exception as exc:  # noqa: BLE001
            last_err = f"{type(exc).__name__}: {exc}"
            LOG.warning("remote spider download attempt %d/4 failed (%s): %s", attempt + 1, ctx_name, last_err)
        time.sleep(0.4 * (attempt + 1))

    if not source:
        # 网络全挂：回退到上次成功下载的缓存源码
        if cache_path and os.path.isfile(cache_path):
            try:
                with open(cache_path, encoding="utf-8") as fh:
                    source = fh.read()
                LOG.warning("remote spider download failed (%s); fallback to cached source %s", last_err, cache_path)
            except Exception:  # noqa: BLE001
                source = ""
        if not source:
            LOG.error("failed to download spider %s: %s", api, last_err)
            return spider

    name = _module_name_for(api)
    module = type(sys)(name)
    module.__dict__["__file__"] = api
    sys.modules[name] = module
    try:
        exec(compile(source, api, "exec"), module.__dict__)  # noqa: S102 - 这是设计上的能力
    except BaseException as exc:  # noqa: BLE001
        LOG.error("failed to exec remote spider %s: %s: %s", api, type(exc).__name__, exc)
        sys.modules.pop(name, None)
        return spider

    spider.module = module

    # 关键：TVBox 的 py 源几乎都是 `class Spider(Spider):` 的**方法**形态，
    # 而不是模块级函数。远程路径原来只扫模块级函数，于是永远
    # 「exports none of search/detail/play」→ capabilities 为空 → 全部 UNSUPPORTED。
    # 这里补上与本地路径相同的「实例化类再绑定」逻辑。
    instance = None
    candidate = getattr(module, "Spider", None)
    if candidate is None:
        # 有些源把类名写成别的；扫一遍子类
        import inspect as _inspect

        for _, obj in vars(module).items():
            if _inspect.isclass(obj) and obj.__module__ == module.__name__:
                candidate = obj
                break
    if candidate is not None:
        try:
            instance = candidate()
            try:
                init_fn = getattr(instance, "init", None)
                if callable(init_fn):
                    init_fn("")
            except Exception:  # noqa: BLE001
                pass
        except Exception as exc:  # noqa: BLE001
            LOG.error("failed to instantiate remote Spider class: %s: %s", type(exc).__name__, exc)
            instance = None

    if instance is not None:
        spider.instance = instance
        _bind_functions(instance, spider)
    if not spider.capabilities:
        _bind_functions(module, spider)
    if not spider.capabilities:
        LOG.error("remote spider %s exports none of search/detail/play", api)
    return spider
