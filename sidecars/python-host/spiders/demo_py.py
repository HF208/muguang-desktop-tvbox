"""示例 Python 源：完全离线，但代码结构按真源写（_http_get 透传 headers + html.parser 解析）。"""

# [mediahub-host] 示例源 demo_py
#
# 这个文件既是**可离线跑的演示**，也是写源时的模板：
#   - _http_get  ：真源里抓 HTML 的地方（urllib + 透传 headers），离线模式下不联网
#   - _parse_list：真源里用 compat.pdfa/pdfh 解析列表页的地方（这里解析一段内嵌 HTML）
#   - search / detail / play：三个能力，签名与 TVBox 习惯一致
#
# 离线保证：只有 _OFFLINE 为 False 时才会真的发请求；默认 True 用硬编码假数据。
# 但即便如此，_parse_list 依然会真的解析 HTML，所以选择器链路也被覆盖到。

import sys

try:  # 源可能被宿主以 `import compat` 方式导入，也可能被单独调试
    import compat
except ImportError:  # pragma: no cover - 单独 python demo_py.py 调试时
    compat = None

_OFFLINE = True
_BASE = "https://example.invalid"

_CATALOG = [
    {
        "id": f"{_BASE}/detail/demo-1",
        "name": "庆余年 第一季",
        "pic": f"{_BASE}/poster/demo-1.jpg",
        "remarks": "全 46 集",
        "year": "2019",
        "area": "中国大陆",
        "cate": "剧情/古装",
        "content": "少年范闲身世成谜，自幼由范建抚养长大……",
        "director": "孙皓",
        "actors": "张若昀,李沁,陈道明",
        "episodes": [
            {"name": "第 1 集", "url": f"{_BASE}/play/demo-1/1.m3u8"},
            {"name": "第 2 集", "url": f"{_BASE}/play/demo-1/2.m3u8"},
        ],
    },
    {
        "id": f"{_BASE}/detail/demo-2",
        "name": "庆余年 第二季",
        "pic": f"{_BASE}/poster/demo-2.jpg",
        "remarks": "更新至第 36 集",
        "year": "2024",
        "area": "中国大陆",
        "cate": "剧情/古装",
        "content": "范闲回到南庆京都，风波再起……",
        "director": "孙皓",
        "actors": "张若昀,李沁,陈道明",
        "episodes": [
            {"name": "第 1 集", "url": f"{_BASE}/play/demo-2/1.m3u8"},
            {"name": "第 2 集", "url": f"{_BASE}/play/demo-2/2.m3u8"},
        ],
    },
]

# 真源里这段 HTML 来自 _http_get；离线时内嵌，保证解析代码真的被执行
_LIST_HTML = """
<div class="list">
  <div class="item" data-id="demo-1">
    <a href="/detail/demo-1" title="庆余年 第一季"><img src="/poster/demo-1.jpg" alt="庆余年 第一季"></a>
    <span class="remarks">全 46 集</span><span class="year">2019</span>
  </div>
  <div class="item" data-id="demo-2">
    <a href="/detail/demo-2" title="庆余年 第二季"><img src="/poster/demo-2.jpg" alt="庆余年 第二季"></a>
    <span class="remarks">更新至第 36 集</span><span class="year">2024</span>
  </div>
</div>
"""

_HEADERS = {
    "User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) MediaHub/1.0",
    "Referer": _BASE + "/",
    "Accept": "text/html,application/xhtml+xml",
}


def _log(msg):
    # 源绝不能写 stdout —— 协议通道。统一走 stderr。
    print(f"[mediahub-host][DEBUG] demo_py: {msg}", file=sys.stderr)


def _http_get(url, headers=None, timeout=8):
    """真源的抓取函数：urllib + 透传 headers。离线模式下直接返回内嵌 HTML。"""
    merged = dict(_HEADERS)
    merged.update(headers or {})
    if _OFFLINE:
        _log(f"offline mode, skip GET {url}")
        return _LIST_HTML
    if compat is None:
        raise RuntimeError("compat layer unavailable")
    resp = compat.req(url, {"method": "GET", "headers": merged, "timeout": timeout * 1000})
    if resp.get("code") and int(resp["code"]) >= 400:
        raise RuntimeError(f"HTTP {resp['code']} for {url}")
    return resp.get("content") or ""


def _parse_list(html):
    """真源的列表解析：用 compat.pdfa/pdfh 走 CSS 选择器子集。"""
    if compat is None:
        return []
    items = []
    for card in compat.pdfa(html, "div.item"):
        href = compat.pdfh(card, "a&&href")
        rid = compat.joinUrl(_BASE, href) if href else compat.pdfh(card, "div.item&&data-id")
        name = compat.pdfh(card, "a&&title") or compat.pdfh(card, "img&&alt")
        pic = compat.pdfh(card, "img&&src")
        remarks = compat.pdfh(card, "span.remarks&&Text")
        year = compat.pdfh(card, "span.year&&Text")
        if not rid or not name:
            continue
        items.append({
            "id": rid,
            "name": name,
            "pic": compat.joinUrl(_BASE, pic) if pic else "",
            "remarks": remarks,
            "year": year,
        })
    return items


def _find(ident):
    for row in _CATALOG:
        if row["id"] == ident or row["id"].endswith("/" + ident):
            return row
    return None


# --------------------------------------------------------------------------
# 三个能力
# --------------------------------------------------------------------------

def search(key, page=1, quick=False):
    """搜索。key 为空 + quick=True 时按 TVBox 习惯返回首页推荐。

    预留两个测试钩子（真源里不会有）：
      key == "__boom__" -> 抛异常，验证 SPIDER_THROW
      key == "__slow__" -> 睡 30s，验证宿主 8s 超时看门狗
    """
    if key == "__boom__":
        raise RuntimeError("simulated upstream failure")
    if key == "__slow__":
        import time
        time.sleep(30)
        return {"items": [], "page": page, "hasNext": False}
    if page > 1:
        return {"items": [], "page": page, "hasNext": False}

    rows = _parse_list(_http_get(f"{_BASE}/search?wd={key}&page={page}"))
    if not rows:  # 解析链路没产出时退回目录（真源里不会这样，这里保证离线可用）
        rows = [{k: v for k, v in row.items() if k in ("id", "name", "pic", "remarks", "year")}
                for row in _CATALOG]

    if key and key != "":
        rows = [r for r in rows if key in r["name"]] or rows
    return {"items": rows, "page": page, "hasNext": False}


def detail(vid=None, id=None):
    ident = id or vid or ""
    ident = ident.split("&&")[0]
    row = _find(ident)
    if row is None:
        return {"detail": None}
    return {
        "detail": {
            "id": row["id"],
            "name": row["name"],
            "pic": row["pic"],
            "year": row["year"],
            "area": row["area"],
            "cate": row["cate"],
            "remarks": row["remarks"],
            "content": row["content"],
            "director": row["director"],
            "actors": row["actors"],
            "episodes": list(row["episodes"]),
        }
    }


def play(flag, id=None):
    if not flag:
        return {"urls": []}
    headers = {
        "Referer": _BASE + "/",
        "User-Agent": _HEADERS["User-Agent"],
    }
    return {
        "urls": [{
            "name": "线路 1",
            "url": flag,
            "headers": headers,
            "parse": 0,
        }]
    }


if __name__ == "__main__":  # pragma: no cover - 手工调试
    import json
    print(json.dumps(search("庆余年", 1, False), ensure_ascii=False, indent=2))
