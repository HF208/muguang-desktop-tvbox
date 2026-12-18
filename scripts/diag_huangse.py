# -*- coding: utf-8 -*-
"""诊断「黄色仓库」源的分类接口为什么返回 0 条。"""
import gzip
import re
import sys
import urllib.request

sys.path.insert(0, r"D:\暮光\dist-lite\sidecars\python-host")
from spider_loader import _decode_body  # noqa: E402

API = "https://pan.szfx.top/down.php/420af5b5b0700c6b644d06416682bbbe.py"


def fetch_source():
    req = urllib.request.Request(
        API, headers={"User-Agent": "okhttp/3.12.0", "Accept-Encoding": "gzip"}
    )
    with urllib.request.urlopen(req, timeout=25) as r:
        raw = r.read()
        enc = r.headers.get("Content-Encoding", "")
    return _decode_body(raw, enc)


def main():
    src = fetch_source()
    lines = src.splitlines()
    print(f"脚本 {len(src)} 字符, {len(lines)} 行\n")

    # 1) _api 方法体
    for i, ln in enumerate(lines):
        if "def _api" in ln:
            print(f"=== _api 定义 @L{i+1} ===")
            for j in range(i, min(i + 32, len(lines))):
                print(f"{j+1:4}: {lines[j][:120]}")
            break

    # 2) 所有 URL 常量
    print("\n=== 代码里的域名/常量 ===")
    pat = re.compile(r"(SITE|HOST|BASE|DOMAIN|API_HOST|HOSTS|url)\s*=\s*['\"]http", re.I)
    for i, ln in enumerate(lines, 1):
        if pat.search(ln):
            print(f"L{i}: {ln.strip()[:120]}")


if __name__ == "__main__":
    main()
