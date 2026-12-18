"""TVBox Python 源的 `base.spider` 兼容模块。

## 为什么必须有这个文件

TVBox 生态里几乎**每一个** Python 源都以这两行开头：

```python
from base.spider import Spider
from base.spider import Spider  # 有的还 import 其它名字
```

这是安卓端 TVBox 内置的基类，源站作者默认它一定存在。我们的宿主如果不提供，
加载时立刻 `ModuleNotFoundError: No module named 'base'`，
于是 capabilities 为空、所有方法都回 UNSUPPORTED —— 表现就是
「源加载成功但点了没内容」，而且日志里只看到一句晦涩的 exec 失败。

## 提供什么

- `Spider`：基类，给出 TVBox 里常见的属性与方法骨架（`getDependence`、
  `init`、`homeContent`、`categoryContent`、`detailContent`、`searchContent`、
  `playerContent` 等）。子类覆盖自己想实现的部分。
- `SpiderDebug`：调试辅助（TVBox 里用于日志）。
- 一些源会 import 的常量/工具名。

## 关键设计：方法默认返回什么

基类的默认实现**返回空结构而不是抛异常**。原因：
源的写法千差万别，有的类只实现 `homeContent`，有的只实现 `searchContent`。
如果基类严格抛出 `NotImplementedError`，加载器探测能力时就会把整个源判死。
返回空结构则让「有没有实现」变成「返回的是不是空」，由调用方判断。

## 与宿主的关系

宿主（`spider_loader.py`）会在 exec 源脚本前把本模块注册进 `sys.modules`，
所以 `from base.spider import Spider` 能直接命中，不需要真的建目录结构。
"""

import json
import sys
import types


class SpiderDebug:
    """TVBox 的调试辅助。

    源里常见用法是 `SpiderDebug.log(msg)` 或 `self.debug(...)`。
    这里统一打到 stderr，宿主会收进运行日志。
    """

    @staticmethod
    def log(*args, **kwargs):
        try:
            text = " ".join(str(a) for a in args)
            print(f"[spider-debug] {text}", file=sys.stderr)
        except Exception:  # noqa: BLE001
            pass

    @staticmethod
    def error(*args, **kwargs):
        SpiderDebug.log("[ERROR]", *args)


class Spider:
    """TVBox Python 源的基类。

    子类通常只覆盖少数几个方法。这里给全部方法一个**安全的默认实现**，
    返回空结构而不是抛异常，避免能力探测把源判死。
    """

    # ── 元信息 ──
    def getName(self):
        return self.__class__.__name__

    def getDependence(self):
        """声明依赖（TVBox 会据此提示装包）。默认无。"""
        return []

    def init(self, extend=""):
        """初始化。`extend` 是配置里的 ext 字符串。

        很多源会在这里解析 token、建域名等。基类只记住它。
        """
        self.extend = extend if extend is not None else ""
        return self

    def isVideoFormat(self, url):
        """判断 URL 是否像视频地址。基类给个宽松的默认值。"""
        if not url:
            return False
        low = str(url).lower()
        hints = (".m3u8", ".mp4", ".flv", ".mkv", ".ts", ".avi", ".m4v", ".mov")
        return any(h in low for h in hints)

    def manualVideoCheck(self):
        """是否需要人工校验视频。默认否。"""
        return False

    # ── 四个核心能力：默认返回空结构 ──
    def homeContent(self, filter=False):
        """首页内容。返回 dict，形如 {"class": [...], "list": [...]}。"""
        return {"class": [], "list": []}

    def homeVideoContent(self):
        """首页视频（部分源用它挂「最近更新」）。"""
        return {"list": []}

    def categoryContent(self, tid, pg, filter, extend):
        """分类内容。`extend` 是 dict。"""
        return {"list": [], "page": pg if pg else 1, "pagecount": 1}

    def detailContent(self, ids):
        """详情。`ids` 是 id 列表。"""
        return {"list": []}

    def searchContent(self, key, quick=False, pg="1"):
        """搜索。"""
        return {"list": [], "page": pg}

    def playerContent(self, flag, id, vipFlags=None):
        """播放地址。"""
        return {"parse": 0, "url": "", "header": {}}

    def liveContent(self, url):
        """直播内容（部分源支持）。"""
        return ""

    # ── 常见工具方法（源里有时直接 self.xxx 调用） ──
    def fetch(self, url, headers=None, timeout=10, **kwargs):
        """GET 文本。优先用 compat 层的实现，缺失时退回 urllib。"""
        try:
            from compat import http as _http  # type: ignore

            return _http(url, {"headers": headers or {}, "timeout": timeout})
        except Exception:  # noqa: BLE001
            import urllib.request

            req = urllib.request.Request(url, headers=headers or {})
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                return resp.read().decode("utf-8", "replace")

    def post(self, url, data=None, headers=None, timeout=10, **kwargs):
        """POST 文本。"""
        try:
            from compat import http as _http  # type: ignore

            return _http(
                url,
                {
                    "method": "POST",
                    "data": data,
                    "headers": headers or {},
                    "timeout": timeout,
                },
            )
        except Exception:  # noqa: BLE001
            import urllib.parse
            import urllib.request

            body = None
            if isinstance(data, dict):
                body = urllib.parse.urlencode(data).encode()
            elif isinstance(data, str):
                body = data.encode()
            req = urllib.request.Request(url, data=body, headers=headers or {})
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                return resp.read().decode("utf-8", "replace")

    def regStr(self, name, value):
        """TVBox 的配置注册（很多源在 init 里调用）。基类无操作。"""
        if not hasattr(self, "_reg"):
            self._reg = {}
        self._reg[name] = value
        return value

    def getCache(self, key, default=None):
        return getattr(self, "_cache", {}).get(key, default) if hasattr(self, "_cache") else default

    def setCache(self, key, value):
        if not hasattr(self, "_cache"):
            self._cache = {}
        self._cache[key] = value
        return value

    def json2str(self, obj):
        return json.dumps(obj, ensure_ascii=False)

    def str2json(self, text):
        return json.loads(text)


class SpiderApi(Spider):
    """部分源 import 的是 SpiderApi，行为等同 Spider。"""


def install():
    """把 `base` 与 `base.spider` 注册进 sys.modules。

    宿主在加载任意 py 源之前调用一次即可。重复调用是安全的。
    """
    if "base" not in sys.modules:
        pkg = types.ModuleType("base")
        pkg.__path__ = []  # 标记为包，让 `from base.xxx import` 可用
        sys.modules["base"] = pkg
    else:
        pkg = sys.modules["base"]

    mod = types.ModuleType("base.spider")
    mod.Spider = Spider
    mod.SpiderApi = SpiderApi
    mod.SpiderDebug = SpiderDebug
    sys.modules["base.spider"] = mod
    setattr(pkg, "spider", mod)

    # 少数源 import 的是 base.base / base.utils 这类旁支，一并占位
    for extra in ("base.base", "base.utils", "base.cache", "base.config"):
        if extra not in sys.modules:
            m = types.ModuleType(extra)
            m.Spider = Spider
            sys.modules[extra] = m
            setattr(pkg, extra.split(".")[-1], m)

    return mod
