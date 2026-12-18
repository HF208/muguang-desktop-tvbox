"""TVBox 兼容层：req/http 网络请求 + pdfh/pdfa/pd 选择器 + joinUrl/md5/base64Encode，全部基于标准库。"""

# [mediahub-host] TVBox 兼容层（Python 宿主）
#
# 目标：让存量 TVBox Python 源（习惯 flock/hiker 那套 pdfh/pdfa/pd/req 的代码）
# 在不改一行的前提下跑在 MediaHub 里。因此这里的签名必须与 TVBox 一致：
#
#   pd(html, rule)            -> str            去标签取纯文本
#   pdfh(html, rule)          -> str            取单条（属性 / Text / Html）
#   pdfa(html, rule)          -> list[str]      取多条，元素是**外部 HTML**
#   req(url, opt) / http(...) -> dict           {code, headers, content, json}
#   joinUrl(base, path) -> str
#   md5(text) -> str
#
# 选择器只实现 TVBox 实际高频用到的子集（tag / #id / .class / [attr] /
# [attr=v] / 后代空格 / '>' / 多组逗号，以及 "&&Text" 取属性后缀）。
# 生产环境要完整 CSS3 请换 lxml.cssselect / soupsieve，但这里保持零依赖。

from __future__ import annotations

import base64
import gzip
import hashlib
import json
import logging
import os
import re
import urllib.error
import urllib.parse
import urllib.request
import zlib
from html.parser import HTMLParser

LOG = logging.getLogger("mediahub.compat")

# 全进程生效的出口代理（由 __init.params.proxy 注入，形如 http://127.0.0.1:52311）
_PROXY = ""
_DEFAULT_TIMEOUT = 8.0
_DEFAULT_UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) MediaHub/1.0"


def set_proxy(url: str) -> None:
    """设置 req/http 的出口代理；传空串表示直连。"""
    global _PROXY
    _PROXY = (url or "").strip()


def set_default_timeout(seconds: float) -> None:
    global _DEFAULT_TIMEOUT
    try:
        if seconds and float(seconds) > 0:
            _DEFAULT_TIMEOUT = float(seconds)
    except (TypeError, ValueError):
        pass


# --------------------------------------------------------------------------
# 极简 DOM：html.parser -> 节点树
# --------------------------------------------------------------------------

_VOID = {
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link",
    "meta", "param", "source", "track", "wbr",
}


class Node:
    """DOM 节点；children 里混放 Node 与 str（文本节点）。"""

    __slots__ = ("tag", "attrs", "children", "parent")

    def __init__(self, tag: str, attrs: dict | None = None, parent: "Node | None" = None):
        self.tag = tag
        self.attrs = attrs or {}
        self.children = []
        self.parent = parent

    # --- 展示 ---
    def text(self) -> str:
        """递归取文本，空白折叠。"""
        out = []
        self._collect_text(out)
        return re.sub(r"\s+", " ", "".join(out)).strip()

    def _collect_text(self, out: list) -> None:
        for ch in self.children:
            if isinstance(ch, Node):
                if ch.tag in ("script", "style"):
                    continue
                ch._collect_text(out)
            else:
                out.append(ch)

    def inner_html(self) -> str:
        return "".join(c.outer_html() if isinstance(c, Node) else _escape_text(c) for c in self.children)

    def outer_html(self) -> str:
        if self.tag == "#document":
            return self.inner_html()
        attrs = "".join(
            f' {k}="{_escape_attr(v)}"' if v is not None else f" {k}"
            for k, v in self.attrs.items()
        )
        if self.tag in _VOID:
            return f"<{self.tag}{attrs}>"
        return f"<{self.tag}{attrs}>{self.inner_html()}</{self.tag}>"

    def descendants(self):
        for ch in self.children:
            if isinstance(ch, Node):
                yield ch
                yield from ch.descendants()

    def __repr__(self) -> str:  # pragma: no cover - 调试用
        return f"<Node {self.tag} {self.attrs}>"


def _escape_text(s: str) -> str:
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def _escape_attr(s: str) -> str:
    return _escape_text(str(s)).replace('"', "&quot;")


class _TreeBuilder(HTMLParser):
    """容错建树：标签不闭合时向上回退，找不到匹配就直接忽略结束标签。"""

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.root = Node("#document")
        self.stack = [self.root]

    def _append(self, node: Node) -> None:
        node.parent = self.stack[-1]
        self.stack[-1].children.append(node)

    def handle_starttag(self, tag, attrs):
        node = Node(tag, {k: (v if v is not None else "") for k, v in attrs})
        self._append(node)
        if tag not in _VOID:
            self.stack.append(node)

    def handle_startendtag(self, tag, attrs):
        self._append(Node(tag, {k: (v if v is not None else "") for k, v in attrs}))

    def handle_endtag(self, tag):
        for idx in range(len(self.stack) - 1, 0, -1):
            if self.stack[idx].tag == tag:
                del self.stack[idx:]
                return
        # 孤立结束标签，忽略

    def handle_data(self, data):
        if data:
            self.stack[-1].children.append(data)


def parse_html(html) -> Node:
    if isinstance(html, Node):
        return html
    builder = _TreeBuilder()
    try:
        builder.feed(html or "")
        builder.close()
    except Exception as exc:  # 解析器本身不抛，这里只是兜底
        LOG.warning("html parse failed, using partial tree: %s", exc)
    return builder.root


# --------------------------------------------------------------------------
# 选择器子集
# --------------------------------------------------------------------------

_SIMPLE_RE = re.compile(r"([#.]?[\w\-]+|\*|\[[^\]]*\])")


def _split_groups(selector: str) -> list[str]:
    """按顶层逗号切分多组选择器（跳过 [] 内部的逗号）。"""
    groups, buf, depth = [], [], 0
    for ch in selector:
        if ch == "[":
            depth += 1
        elif ch == "]":
            depth = max(0, depth - 1)
        if ch == "," and depth == 0:
            groups.append("".join(buf))
            buf = []
        else:
            buf.append(ch)
    groups.append("".join(buf))
    return [g.strip() for g in groups if g.strip()]


def _parse_compound(part: str) -> dict:
    spec = {"tag": None, "id": None, "classes": [], "attrs": []}
    for token in _SIMPLE_RE.findall(part):
        if token == "*":
            continue
        if token.startswith("#"):
            spec["id"] = token[1:].lower()
        elif token.startswith("."):
            spec["classes"].append(token[1:].lower())
        elif token.startswith("["):
            body = token[1:-1]
            m = re.match(r"^([\w\-:]+)\s*(?:([~^$*|]?=)\s*['\"]?(.*?)['\"]?)?$", body)
            if not m:
                continue
            name, op, val = m.group(1), m.group(2), m.group(3)
            spec["attrs"].append((name.lower(), op, (val or "")))
        else:
            spec["tag"] = token.lower()
    return spec


def _match(node: Node, spec: dict) -> bool:
    if spec["tag"] and node.tag != spec["tag"]:
        return False
    if spec["id"] and (node.attrs.get("id") or "").lower() != spec["id"]:
        return False
    if spec["classes"]:
        cls = (node.attrs.get("class") or "").lower().split()
        if not all(c in cls for c in spec["classes"]):
            return False
    for name, op, val in spec["attrs"]:
        have = node.attrs.get(name)
        if have is None:
            return False
        if op is None:
            continue
        have_l = have.lower()
        val_l = val.lower()
        if op == "=" and have_l != val_l:
            return False
        if op == "~=" and val_l not in have_l.split():
            return False
        if op == "^=" and not have_l.startswith(val_l):
            return False
        if op == "$=" and not have_l.endswith(val_l):
            return False
        if op == "*=" and val_l not in have_l:
            return False
    return True


def _tokenize(selector: str) -> list[tuple[str, dict]]:
    normalized = selector.replace(">", " > ")
    parts = [p for p in normalized.split() if p]
    tokens: list[tuple[str, dict]] = []
    comb = " "
    for part in parts:
        if part == ">":
            comb = ">"
            continue
        tokens.append((comb, _parse_compound(part)))
        comb = " "
    return tokens


def select(html, selector: str) -> list[Node]:
    """返回所有匹配节点；selector 支持 tag/#id/.class/[attr]/空格/'>'/逗号。"""
    if not selector:
        return []
    root = parse_html(html)
    found: list[Node] = []
    for group in _split_groups(selector):
        tokens = _tokenize(group)
        if not tokens:
            continue
        comb, first = tokens[0]
        # 首段：在整个文档中搜索（忽略起始组合符）
        current = [n for n in root.descendants() if _match(n, first)]
        for comb, spec in tokens[1:]:
            nxt = []
            for node in current:
                if comb == ">":
                    candidates = [c for c in node.children if isinstance(c, Node)]
                else:
                    candidates = list(node.descendants())
                nxt.extend(c for c in candidates if _match(c, spec))
            current = nxt
            if not current:
                break
        for node in current:
            if node not in found:
                found.append(node)
    return found


def _split_rule(rule: str) -> tuple[str, str]:
    """'div.item&&Text' -> ('div.item', 'Text')；无 && 时默认取 Text。"""
    rule = (rule or "").strip()
    if "&&" in rule:
        sel, op = rule.rsplit("&&", 1)
        return sel.strip(), (op.strip() or "Text")
    return rule, "Text"


def _index_of(selector: str) -> tuple[str, int | None]:
    """支持 TVBox 常见的 'div.list,2' 尾随序号写法。"""
    m = re.match(r"^(.*),\s*(\d+)$", selector)
    if m:
        return m.group(1).strip(), int(m.group(2))
    return selector, None


def pdfa(html, rule: str) -> list:
    """多条：返回匹配节点的外部 HTML 列表（TVBox 语义，便于二次 pdfh/pdfa）。"""
    selector, _ = _split_rule(rule)
    selector, idx = _index_of(selector)
    nodes = select(html, selector)
    if idx is not None:
        nodes = nodes[idx:]
    return [n.outer_html() for n in nodes]


def pdfh(html, rule: str) -> str:
    """单条：'selector&&Text' / 'selector&&Html' / 'selector&&href'。"""
    selector, op = _split_rule(rule)
    selector, idx = _index_of(selector)
    nodes = select(html, selector)
    if not nodes:
        return ""
    node = nodes[0] if idx is None else (nodes[idx] if idx < len(nodes) else nodes[-1])
    if op.lower() == "text":
        return node.text()
    if op.lower() == "html":
        return node.inner_html()
    if op.lower() == "outerhtml":
        return node.outer_html()
    val = node.attrs.get(op)
    if val is None:
        val = node.attrs.get(op.lower())
    return val or ""


def pd(html, rule: str | None = None) -> str:
    """去标签取文本；rule 为空时把整段 HTML 当纯文本处理。"""
    if isinstance(html, str) and (not rule or not rule.strip()):
        return re.sub(r"<[^>]+>", "", re.sub(r"(?is)<(script|style)[^>]*>.*?</\1>", "", html)).strip()
    nodes = select(html, (rule or "").split("&&")[0].strip())
    return "\n".join(n.text() for n in nodes if n.text()).strip()


# --------------------------------------------------------------------------
# 网络：urllib 实现，签名与 TVBox 的 req/http 对齐
# --------------------------------------------------------------------------

def _charset_of(headers) -> str:
    ctype = ""
    for k, v in (headers or {}).items():
        if k.lower() == "content-type":
            ctype = v or ""
            break
    m = re.search(r"charset=([\w\-]+)", ctype, re.I)
    return m.group(1) if m else "utf-8"


def _decode_body(raw: bytes, headers) -> str:
    enc = (headers or {}).get("content-encoding", "") or (headers or {}).get("Content-Encoding", "")
    try:
        if "gzip" in enc.lower():
            raw = gzip.decompress(raw)
        elif "deflate" in enc.lower():
            raw = zlib.decompress(raw)
    except Exception:
        pass
    try:
        return raw.decode(_charset_of(headers), "replace")
    except (LookupError, UnicodeDecodeError):
        return raw.decode("utf-8", "replace")


def _opener():
    handlers = []
    if _PROXY:
        handlers.append(urllib.request.ProxyHandler({"http": _PROXY, "https": _PROXY}))
    return urllib.request.build_opener(*handlers)


def req(url: str, opt: dict | None = None) -> dict:
    """发一个 HTTP 请求，返回 {code, headers, content, json, url}。

    opt 支持 {method, headers, body, timeout, proxy, redirect}，与 TVBox 一致。
    失败抛 RuntimeError（由 spider / 宿主映射成 SPIDER_THROW）。
    """
    opt = dict(opt or {})
    method = str(opt.get("method") or "GET").upper()
    headers = {str(k): str(v) for k, v in (opt.get("headers") or {}).items()}
    if not any(k.lower() == "user-agent" for k in headers):
        headers["User-Agent"] = _DEFAULT_UA
    body = opt.get("body", opt.get("data"))
    if isinstance(body, str):
        body = body.encode("utf-8")
    elif isinstance(body, dict):
        body = urllib.parse.urlencode(body).encode("utf-8")
    timeout = opt.get("timeout")
    try:
        timeout = float(timeout) / 1000.0 if timeout and float(timeout) > 60 else float(timeout or _DEFAULT_TIMEOUT)
    except (TypeError, ValueError):
        timeout = _DEFAULT_TIMEOUT

    proxy = (opt.get("proxy") or "").strip()
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({"http": proxy, "https": proxy})) if proxy else _opener()

    request = urllib.request.Request(url, data=body, headers=headers, method=method)
    try:
        resp = opener.open(request, timeout=timeout)
    except urllib.error.HTTPError as exc:  # 4xx/5xx 也把响应体交给源自己判断
        resp = exc
    except Exception as exc:
        raise RuntimeError(f"req failed: {url}: {exc}") from exc

    try:
        raw = resp.read()
        code = getattr(resp, "status", None) or getattr(resp, "code", 0)
        rheaders = dict(getattr(resp, "headers", {}) or {})
    finally:
        try:
            resp.close()
        except Exception:
            pass

    content = _decode_body(raw, rheaders)
    parsed = None
    stripped = content.lstrip()
    if stripped[:1] in ("{", "["):
        try:
            parsed = json.loads(content)
        except ValueError:
            parsed = None
    return {"code": int(code or 0), "headers": rheaders, "content": content, "json": parsed, "url": url}


def http(url: str, opt: dict | None = None) -> dict:
    """req 的别名，兼容只认 http 的旧源。"""
    return req(url, opt)


# --------------------------------------------------------------------------
# 工具函数
# --------------------------------------------------------------------------

def joinUrl(base: str, path: str) -> str:
    """TVBox joinUrl：把相对 path 拼到 base 上。"""
    if not path:
        return base or ""
    if not base:
        return path
    if re.match(r"^(?:[a-z][a-z0-9+.\-]*:)?//", path, re.I) or path.startswith("data:"):
        return path
    if path.startswith("/"):
        parts = urllib.parse.urlsplit(base)
        return urllib.parse.urlunsplit((parts.scheme, parts.netloc, path, "", ""))
    b = base if base.endswith("/") else base.rsplit("/", 1)[0] + "/"
    return urllib.parse.urljoin(b, path)


def getQuery(url: str, key: str | None = None):
    """取 query 参数；不带 key 时返回全部字典。"""
    q = urllib.parse.parse_qs(urllib.parse.urlsplit(url).query)
    flat = {k: v[0] if v else "" for k, v in q.items()}
    return flat if key is None else flat.get(key, "")


def md5(text) -> str:
    data = text.encode("utf-8") if isinstance(text, str) else bytes(text or b"")
    return hashlib.md5(data).hexdigest()


def base64Encode(text) -> str:
    data = text.encode("utf-8") if isinstance(text, str) else bytes(text or b"")
    return base64.b64encode(data).decode("ascii")


def base64Decode(text) -> str:
    data = text.encode("utf-8") if isinstance(text, str) else bytes(text or b"")
    return base64.b64decode(data + b"===").decode("utf-8", "replace")


__all__ = [
    "req", "http", "pdfa", "pdfh", "pd", "select", "parse_html", "Node",
    "joinUrl", "getQuery", "md5", "base64Encode", "base64Decode",
    "set_proxy", "set_default_timeout",
]
