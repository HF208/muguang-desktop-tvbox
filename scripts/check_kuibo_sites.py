# -*- coding: utf-8 -*-
"""检查「快播」订阅里哪些站点还能出内容。

订阅地址：https://pan.szfx.top/down.php/721cd221b9d2ef10befff4e9a1eff6b8.json
逐个下载 py 脚本，看它内部的 baseUrl 是否可达 —— 这是判断源站死活的
最快方式（不用起 JVM/Python 宿主）。
"""
import gzip
import json
import re
import sys
import urllib.request

SUB = "https://pan.szfx.top/down.php/721cd221b9d2ef10befff4e9a1eff6b8.json"
UA = "okhttp/3.12.0"


def fetch(url, timeout=15):
    req = urllib.request.Request(url, headers={"User-Agent": UA, "Accept-Encoding": "gzip"})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        raw = r.read()
        enc = r.headers.get("Content-Encoding", "")
    if "gzip" in enc or raw[:2] == b"\x1f\x8b":
        try:
            raw = gzip.decompress(raw)
        except Exception:
            pass
    return raw.decode("utf-8", "replace")


def http_ok(url, timeout=8):
    try:
        req = urllib.request.Request(url, headers={"User-Agent": UA})
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.status
    except urllib.error.HTTPError as e:
        return e.code
    except Exception:
        return None


def main():
    try:
        data = json.loads(fetch(SUB, 25))
    except Exception as e:
        print("订阅拉取失败:", e)
        return
    sites = data.get("sites") or []
    print(f"订阅共 {len(sites)} 个站点\n")

    # 只看前 20 个，避免太慢
    checked = 0
    for st in sites:
        api = st.get("api") or ""
        if not api.lower().endswith(".py"):
            continue
        if checked >= 20:
            break
        checked += 1
        name = st.get("name") or st.get("key")
        try:
            src = fetch(api, 15)
        except Exception as e:
            print(f"{str(name)[:22]:24} 脚本下载失败: {str(e)[:40]}")
            continue
        # 找 baseUrl / SITE 常量
        m = re.search(r'baseUrl\s*=\s*["\']([^"\']+)["\']', src)
        host = m.group(1) if m else ""
        if not host:
            m2 = re.search(r'(https?://[a-zA-Z0-9.\-]+\.[a-z]{2,})', src)
            host = m2.group(1) if m2 else ""
        if not host:
            print(f"{str(name)[:22]:24} 未找到域名（脚本 {len(src)} 字符）")
            continue
        code = http_ok(host + "/")
        status = "可用" if code and code < 500 else f"HTTP {code}"
        print(f"{str(name)[:22]:24} {host:38} {status}")


if __name__ == "__main__":
    main()
