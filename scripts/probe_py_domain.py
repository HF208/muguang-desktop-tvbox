# -*- coding: utf-8 -*-
"""探测某个 py 源的实际可用域名。

源内部逻辑：`{baseUrl}/api.php/provide/vod/?ac=videolist&t=7&pg=1`
返回 maccms JSON（含 list/total/pagecount）。

这里把候选域名逐个打成 /api.php/provide/vod/?ac=list ，
看谁能返回合法 JSON 且带 class 字段。
"""
import json
import sys
import urllib.request

UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36"

# 从之前观察到的域名 + 常见备选
CANDIDATES = [
    "https://cjp.ddsp3.work",
    "https://44ck.net",
    "https://www.44ck.net",
    "https://44ck.xyz",
    "https://ddsp3.work",
    "https://cjp.ddsp.work",
]


def probe(base):
    url = f"{base}/api.php/provide/vod/?ac=list"
    try:
        req = urllib.request.Request(
            url, headers={"User-Agent": UA, "Accept-Encoding": "gzip"}
        )
        with urllib.request.urlopen(req, timeout=10) as r:
            raw = r.read()
            enc = r.headers.get("Content-Encoding", "")
        if "gzip" in enc or raw[:2] == b"\x1f\x8b":
            import gzip

            raw = gzip.decompress(raw)
        txt = raw.decode("utf-8", "replace").strip()
        try:
            d = json.loads(txt)
        except Exception:
            return f"非JSON ({len(txt)}字符) 开头={txt[:40]!r}"
        if not isinstance(d, dict):
            return "JSON 但不是对象"
        cls = d.get("class")
        n = len(cls) if isinstance(cls, list) else 0
        return f"OK class={n} 个  total={d.get('total')}"
    except Exception as e:
        return f"失败: {type(e).__name__}: {str(e)[:70]}"


def main():
    for base in CANDIDATES:
        print(f"{base:32} -> {probe(base)}")


if __name__ == "__main__":
    main()
