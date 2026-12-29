'use strict';
// DoH 自动域名解析预加载（Node/drpy 源宿主 + reqSync 子进程）。
//
// 快播等订阅里的源站经常遭到本地 DNS 污染：系统 getaddrinfo 返回错误 IP
// 或直接失败，而 DoH 可拿到真实地址。这里只包 dns.lookup / dns.promises.lookup：
// 公开域名先查阿里 / 腾讯 DoH（真实 IP 仍由原 host 完成 TLS/SNI），缓存 5 分钟；
// 失败自动回退原系统解析，不处理 localhost / IP 字面量 / DoH 服务自身。

const dns = require('node:dns');
const https = require('node:https');
const net = require('node:net');
const { URL } = require('node:url');

const rawOrigLookup = dns.lookup;
const origLookup = rawOrigLookup.bind(dns);
const origPromisesLookup = dns.promises.lookup.bind(dns.promises);

const DOH = ['https://dns.alidns.com/resolve', 'https://doh.pub/dns-query'];
const BYPASS = new Set([
  'dns.alidns.com',
  'doh.pub',
  'dns.google',
  'cloudflare-dns.com',
  'dns.adguard.com',
  'resolver2.dns.watch',
  'dns.quad9.net',
]);
const TTL_MS = 5 * 60 * 1000;
const NEG_TTL_MS = 12 * 1000;
const cache = new Map(); // host -> {expires, ips}
const inflight = new Map(); // host -> Promise<string[]>

function queryOne(endpoint, host, timeoutMs) {
  return new Promise((resolve) => {
    let done = false;
    const finish = (v) => {
      if (done) return;
      done = true;
      resolve(v);
    };
    let u;
    try {
      u = new URL(endpoint);
      u.searchParams.set('name', host);
      u.searchParams.set('type', 'A');
    } catch {
      finish([]);
      return;
    }
    let req;
    try {
      req = https.get(
        u,
        {
          headers: { accept: 'application/dns-json', 'user-agent': 'Muguang-DoH/1.0' },
          timeout: timeoutMs,
        },
        (res) => {
          let body = '';
          res.setEncoding('utf8');
          res.on('data', (c) => {
            if (body.length < 65536) body += c;
          });
          res.on('end', () => {
            if (res.statusCode !== 200) return finish([]);
            try {
              const j = JSON.parse(body);
              const ips = [];
              for (const a of j.Answer || []) {
                if (a && a.type === 1 && typeof a.data === 'string' && net.isIP(a.data) === 4 && !ips.includes(a.data)) {
                  ips.push(a.data);
                }
              }
              finish(ips);
            } catch {
              finish([]);
            }
          });
        },
      );
    } catch {
      finish([]);
      return;
    }
    req.on('timeout', () => {
      try { req.destroy(); } catch {}
      finish([]);
    });
    req.on('error', () => finish([]));
  });
}

async function queryDoh(host) {
  for (const ep of DOH) {
    const ips = await queryOne(ep, host, 2400);
    if (ips.length) return ips;
  }
  return [];
}

function resolveDoh(host) {
  const now = Date.now();
  const ent = cache.get(host);
  if (ent && ent.expires > now) return Promise.resolve(ent.ips);
  const pending = inflight.get(host);
  if (pending) return pending;
  const p = queryDoh(host)
    .then((ips) => {
      cache.set(host, { expires: Date.now() + (ips.length ? TTL_MS : NEG_TTL_MS), ips });
      return ips;
    })
    .catch(() => [])
    .finally(() => inflight.delete(host));
  inflight.set(host, p);
  return p;
}

function shouldSkip(host) {
  const key = String(host || '').toLowerCase().replace(/\.$/, '');
  if (!key || key === 'localhost' || key.endsWith('.localhost') || key.endsWith('.local')) return true;
  if (BYPASS.has(key) || net.isIP(key) !== 0) return true;
  return false;
}

function patchedLookup(hostname, options, callback) {
  if (typeof options === 'function') {
    callback = options;
    options = {};
  } else if (typeof options === 'number') {
    options = { family: options };
  }
  const opts = options && typeof options === 'object' ? options : {};
  let host = '';
  try { host = Buffer.isBuffer(hostname) ? hostname.toString('utf8') : String(hostname || ''); } catch {}
  const cb = typeof callback === 'function' ? callback : () => {};
  if (shouldSkip(host) || Number(opts.family) === 6) {
    return origLookup(hostname, opts, cb);
  }
  const key = host.toLowerCase().replace(/\.$/, '');
  resolveDoh(key)
    .then((ips) => {
      if (!ips.length) return origLookup(hostname, opts, cb);
      if (opts.all) cb(null, ips.map((address) => ({ address, family: 4 })));
      else cb(null, ips[0], 4);
    })
    .catch(() => origLookup(hostname, opts, cb));
}

try {
  for (const sym of Object.getOwnPropertySymbols(rawOrigLookup)) {
    patchedLookup[sym] = rawOrigLookup[sym];
  }
} catch {}

async function patchedPromisesLookup(hostname, options = {}) {
  const opts = options && typeof options === 'object' ? options : {};
  let host = '';
  try { host = Buffer.isBuffer(hostname) ? hostname.toString('utf8') : String(hostname || ''); } catch {}
  if (shouldSkip(host) || Number(opts.family) === 6) return origPromisesLookup(hostname, opts);
  const key = host.toLowerCase().replace(/\.$/, '');
  try {
    const ips = await resolveDoh(key);
    if (!ips.length) return origPromisesLookup(hostname, opts);
    return opts.all ? ips.map((address) => ({ address, family: 4 })) : { address: ips[0], family: 4 };
  } catch {
    return origPromisesLookup(hostname, opts);
  }
}

dns.lookup = patchedLookup;
dns.promises.lookup = patchedPromisesLookup;
