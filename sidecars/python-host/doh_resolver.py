"""DoH 自动域名解析补丁（Python 源宿主）。

很多 TVBox Python 源直接访问站点域名，但本机 DNS 可能被污染 / 劫持，
表现是 getaddrinfo failed、连接超时或拿到假的「首页快照」。这里在宿主
启动时把 socket.getaddrinfo 包一层：公开域名先走阿里 / 腾讯 DoH，拿到
真实 IPv4 后仍按原 host 做 TLS/SNI 连接；DoH 不可用时原样回退系统解析。
只装一次，不影响 localhost / IP 字面量与 DoH 服务自身。
"""
from __future__ import annotations

import ipaddress
import json
import socket
import threading
import time
import urllib.parse
import urllib.request

_ORIG = None
_LOCK = threading.Lock()
_CACHE = {}       # host -> (expires_at, [ip...])
_INFLIGHT = {}    # host -> threading.Event

_DOH = (
    "https://dns.alidns.com/resolve?name={host}&type=A",
    "https://doh.pub/dns-query?name={host}&type=A",
)
_BYPASS = {
    "dns.alidns.com",
    "doh.pub",
    "dns.google",
    "cloudflare-dns.com",
    "dns.adguard.com",
    "resolver2.dns.watch",
    "dns.quad9.net",
}
_CACHE_TTL = 300.0
_NEG_TTL = 12.0


def _is_ip(host: str) -> bool:
    try:
        ipaddress.ip_address(host)
        return True
    except Exception:
        return False


def _query_doh(host: str):
    q = urllib.parse.quote(host, safe="")
    for tpl in _DOH:
        try:
            req = urllib.request.Request(
                tpl.format(host=q),
                headers={
                    "accept": "application/dns-json",
                    "user-agent": "Muguang-DoH/1.0",
                },
            )
            with urllib.request.urlopen(req, timeout=2.2) as r:
                if getattr(r, "status", 200) != 200:
                    continue
                data = json.loads(r.read().decode("utf-8", "replace"))
            ips = []
            for item in data.get("Answer") or []:
                if item.get("type") == 1 and item.get("data"):
                    ip = str(item["data"]).strip()
                    if _is_ip(ip) and ip not in ips:
                        ips.append(ip)
            if ips:
                return ips
        except Exception:
            continue
    return []


def _resolve(host: str):
    now = time.time()
    with _LOCK:
        ent = _CACHE.get(host)
        if ent and ent[0] > now:
            return ent[1]
        ev = _INFLIGHT.get(host)
        if ev is None:
            ev = threading.Event()
            _INFLIGHT[host] = ev
            leader = True
        else:
            leader = False
    if not leader:
        ev.wait(3.5)
        with _LOCK:
            ent = _CACHE.get(host)
            return ent[1] if ent and ent[0] > time.time() else []
    try:
        ips = _query_doh(host)
        with _LOCK:
            _CACHE[host] = (time.time() + (_CACHE_TTL if ips else _NEG_TTL), ips)
        return ips
    finally:
        with _LOCK:
            if _INFLIGHT.get(host) is ev:
                _INFLIGHT.pop(host, None)
        ev.set()


def _patched_getaddrinfo(host, port, family=0, type=0, proto=0, flags=0):
    orig = _ORIG or socket.getaddrinfo
    try:
        h = host.decode("idna") if isinstance(host, (bytes, bytearray)) else host
    except Exception:
        h = host
    if isinstance(h, str) and h:
        key = h.lower().rstrip(".")
        if (
            key not in _BYPASS
            and key != "localhost"
            and not key.endswith(".localhost")
            and not key.endswith(".local")
            and not _is_ip(key)
        ):
            try:
                ips = _resolve(key)
            except Exception:
                ips = []
            if ips:
                try:
                    return orig(ips[0], port, family, type, proto, flags)
                except Exception:
                    pass
    return orig(host, port, family, type, proto, flags)


def install() -> None:
    """安装 DoH 解析补丁（幂等；DoH 失败自动回退原 getaddrinfo）。"""
    global _ORIG
    if _ORIG is not None:
        return
    _ORIG = socket.getaddrinfo
    socket.getaddrinfo = _patched_getaddrinfo
