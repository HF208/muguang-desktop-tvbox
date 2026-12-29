// [mediahub-host] drpy 宿主 TVBox 兼容层：req/http(fetch) + pdfh/pdfa/pd(正则最小实现) + joinUrl/md5。

// 与 python-host/compat.py 保持**同名同签名**，这样同一份 TVBox 源在两种宿主里行为一致。
//
// 选择器策略：这里用正则做最小实现，覆盖 TVBox 高频用法，但明确不是完整 CSS 引擎。
// 生产环境若允许装依赖，应把 select() 换成 cheerio：
//     import * as cheerio from 'cheerio';
//     const $ = cheerio.load(html); $(selector) ...
// 但离线环境零依赖是硬约束，所以保持正则版，并在 README 标注该差异。

import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, unlinkSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const DOH_BOOTSTRAP = fileURLToPath(new URL('./doh-bootstrap.cjs', import.meta.url));

const DEFAULT_UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) MediaHub/1.0';

let proxyUrl = '';
let defaultTimeoutMs = 8000;

export function setProxy(url) {
  proxyUrl = String(url || '').trim();
}

export function setDefaultTimeout(ms) {
  const n = Number(ms);
  if (Number.isFinite(n) && n > 0) defaultTimeoutMs = n;
}

export function log(level, message) {
  // 日志只走 stderr；stdout 是协议通道
  process.stderr.write(`[mediahub-host][${level}] ${message}\n`);
}

// ---------------------------------------------------------------------------
// 网络
// ---------------------------------------------------------------------------

/**
 * TVBox 风格请求：req(url, {method, headers, body, timeout}) ->
 * {code, headers, content, json}
 * 失败抛错（由宿主映射成 SPIDER_THROW）。
 */
export async function req(url, opt = {}) {
  const method = String(opt.method || 'GET').toUpperCase();
  const headers = { ...(opt.headers || {}) };
  if (!Object.keys(headers).some((k) => k.toLowerCase() === 'user-agent')) {
    headers['User-Agent'] = DEFAULT_UA;
  }
  const timeoutMs = Number(opt.timeout || defaultTimeoutMs) || defaultTimeoutMs;

  // Node 的内置 fetch 不直接支持 per-request 代理；需要代理时用环境变量或
  // 主控侧注入的 proxy。这里记录但不强行改造，避免引入 undici 依赖。
  if (opt.proxy || proxyUrl) {
    log('DEBUG', `proxy ${opt.proxy || proxyUrl} requested; using global fetch dispatcher (best-effort)`);
  }

  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  const init = { method, headers, signal: controller.signal, redirect: 'follow' };
  if (opt.body !== undefined && opt.body !== null && method !== 'GET' && method !== 'HEAD') {
    init.body = typeof opt.body === 'string' ? opt.body : JSON.stringify(opt.body);
  }

  try {
    const resp = await fetch(url, init);
    const content = await resp.text();
    const outHeaders = {};
    resp.headers.forEach((v, k) => { outHeaders[k] = v; });
    let parsed = null;
    const trimmed = content.trimStart();
    if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
      try { parsed = JSON.parse(content); } catch { parsed = null; }
    }
    return { code: resp.status, headers: outHeaders, content, json: parsed, url };
  } catch (err) {
    const reason = err?.name === 'AbortError'
      ? `timeout after ${timeoutMs}ms`
      : (err?.message || String(err));
    throw new Error(`req failed: ${url}: ${reason}`);
  } finally {
    clearTimeout(timer);
  }
}

export async function http(url, opt = {}) {
  return req(url, opt);
}

// ---------------------------------------------------------------------------
// 同步请求（专供 drpy 引擎的 init 阶段）
// ---------------------------------------------------------------------------

/**
 * TVBox 风格**同步**请求，返回结构与 `req` 完全一致。
 *
 * ## 为什么必须有它
 *
 * drpy 引擎（`drpy2.min.js`）的 `init(ext)` 是**同步**代码：
 *
 *   ```js
 *   let js = request(ext, {method:"GET"});   // ← 同步调用
 *   if (js) { js = getOriginalJs(js); eval("(function(){" + js + "})()") }
 *   ```
 *
 * 而 `request()` 内部是 `let res = req(url, obj); return res.content || ""`。
 * 我们的 `req` 是 async，返回 Promise，`Promise.content` 永远是 undefined，
 * 于是 `html` 恒为空串 → 不执行 eval → **`rule` 保持空对象**。
 *
 * 后果是灾难性的且完全静默：
 * - `searchParse` 第一行 `if (!searchObj.searchUrl) return "{}"` → 搜索永远空
 * - `home` / `category` 同样拿不到规则 → 首页空白
 * 日志里只看到「search returned unsupported type: string」，看不出真正原因。
 *
 * ## 为什么用子进程
 *
 * Node 没有同步 fetch。唯一可靠的做法是起一个短命子进程发请求，
 * `execFileSync` 阻塞等待它的 stdout。开销约 0.3~3s，但**只发生在
 * init 一次**（规则脚本下载），之后所有业务请求仍走 async 的 `req`。
 *
 * ## 失败处理
 *
 * 任何异常都返回空 content 而不是抛错 —— 与引擎原本「拿不到就当空」
 * 的语义一致，避免 init 整个炸掉。
 */
export function reqSync(url, opt = {}) {
  const method = String(opt.method || 'GET').toUpperCase();
  const headers = { ...(opt.headers || {}) };
  if (!Object.keys(headers).some((k) => k.toLowerCase() === 'user-agent')) {
    headers['User-Agent'] = DEFAULT_UA;
  }
  const timeoutMs = Number(opt.timeout || opt.timeoutMs || defaultTimeoutMs) || defaultTimeoutMs;

  // 子进程脚本：用内置 fetch 取数据，把结果**写临时文件**再回读。
  //
  // ## 为什么不用 stdout 传内容
  //
  // 原来子进程把 `{code, headers, content}` 整体 JSON.stringify 后
  // `process.stdout.write` 出去，父进程用 `execFileSync` 的返回值收。
  //
  // 小响应没问题，但爱奇艺搜索接口一次返回 **2.6 MB** ——
  // 这种量级下 Windows 的管道/命令行缓冲会成为瓶颈：父进程
  // `execFileSync` 迟迟拿不到完整输出，最终超时被判「请求失败」，
  // 表现为 `getHtml` 返回空 → 搜索 0 条。
  // 而同样的 URL 在 Node 里直接 fetch 是 652ms 就返回的（已实测）。
  //
  // 改成「子进程写文件、父进程读文件」：内容不经过管道，
  // 只剩一个短小的元信息 JSON（状态码 + 头），彻底避开这个瓶颈。
  const tmpFile = path.join(
    os.tmpdir(),
    `mediahub-req-${process.pid}-${Date.now()}-${Math.floor(Math.random() * 1e6)}.txt`,
  );
  const worker = `
    const [url, method, headersJson, body, timeoutMs, outFile] = process.argv.slice(1);
    const fs = require("node:fs");
    const headers = JSON.parse(headersJson || "{}");
    const ac = new AbortController();
    const timer = setTimeout(() => ac.abort(), Number(timeoutMs) || 8000);
    const init = { method, headers, signal: ac.signal, redirect: "follow" };
    if (body) init.body = body;
    fetch(url, init)
      .then(async (r) => {
        const content = await r.text();
        try { fs.writeFileSync(outFile, content, "utf8"); } catch (e) {
          process.stdout.write(JSON.stringify({ error: "write failed: " + e.message }));
          return;
        }
        const hs = {};
        r.headers.forEach((v, k) => { hs[k] = v; });
        process.stdout.write(JSON.stringify({ code: r.status, headers: hs, file: outFile }));
      })
      .then(() => clearTimeout(timer))
      .catch((e) => { clearTimeout(timer); process.stdout.write(JSON.stringify({ error: String(e && e.message || e) })); });
  `;

  let body = '';
  if (opt.body !== undefined && opt.body !== null && method !== 'GET' && method !== 'HEAD') {
    body = typeof opt.body === 'string' ? opt.body : JSON.stringify(opt.body);
  }

  // execFileSync 的 timeout 要比内部 fetch 略长，让 fetch 自己先超时，
  // 这样还能拿到 fetch 的报错文本，而不是被 execFileSync 直接杀掉。
  const hardTimeout = timeoutMs + 3000;

  try {
    const out = execFileSync(
      process.execPath,
      ['--require', DOH_BOOTSTRAP, '-e', worker, String(url), method, JSON.stringify(headers), body, String(timeoutMs), tmpFile],
      { encoding: 'utf8', timeout: hardTimeout, maxBuffer: 32 * 1024 * 1024 },
    );
    const r = JSON.parse(out);
    if (r.error) {
      log('WARN', `reqSync failed: ${url}: ${r.error}`);
      return { code: 0, headers: {}, content: '', json: null, url };
    }
    // 响应体从临时文件读（不走管道，大响应也稳）
    let content = '';
    try {
      if (r.file && existsSync(r.file)) content = readFileSync(r.file, 'utf8');
    } catch (e) {
      log('WARN', `reqSync 读取临时文件失败: ${e?.message || e}`);
    }
    let parsed = null;
    const trimmed = String(content || '').trimStart();
    if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
      try { parsed = JSON.parse(content); } catch { parsed = null; }
    }
    return { code: r.code, headers: r.headers || {}, content, json: parsed, url };
  } catch (err) {
    log('WARN', `reqSync threw: ${url}: ${err?.message || err}`);
    return { code: 0, headers: {}, content: '', json: null, url };
  } finally {
    // 必须清理，否则大响应会在临时目录里堆积
    try {
      if (existsSync(tmpFile)) unlinkSync(tmpFile);
    } catch {
      /* 清理失败不影响结果 */
    }
  }
}

// ---------------------------------------------------------------------------
// 选择器（正则最小实现）
// ---------------------------------------------------------------------------

const VOID_TAGS = new Set(['area', 'base', 'br', 'col', 'embed', 'hr', 'img', 'input',
  'link', 'meta', 'param', 'source', 'track', 'wbr']);

function splitRule(rule) {
  const text = String(rule || '').trim();
  const at = text.lastIndexOf('&&');
  if (at >= 0) return [text.slice(0, at).trim(), text.slice(at + 2).trim() || 'Text'];
  return [text, 'Text'];
}

function stripIndex(selector) {
  const m = selector.match(/^(.*),\s*(\d+)$/);
  return m ? [m[1].trim(), Number(m[2])] : [selector, null];
}

function escapeRe(s) {
  return String(s).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/** 单个复合选择器 -> 匹配开标签的正则片段（不含标签名时的兜底）。 */
function compoundToRegExp(part) {
  const tagMatch = part.match(/^([a-zA-Z][\w-]*|\*)?/);
  const tag = tagMatch && tagMatch[1] && tagMatch[1] !== '*' ? tagMatch[1].toLowerCase() : null;
  const classes = [...part.matchAll(/\.([\w-]+)/g)].map((m) => m[1].toLowerCase());
  const idMatch = part.match(/#([\w-]+)/);
  const attrs = [...part.matchAll(/\[([\w:-]+)(?:[~^$*|]?=\s*['"]?([^\]'"\s]*)['"]?)?\]/g)]
    .map((m) => ({ name: m[1].toLowerCase(), value: m[2] }));

  // 用一段宽松的正则先找出候选开标签，再由 matcher 精确过滤
  const idPart = idMatch ? `(?=[^>]*\\bid\\s*=\\s*["']?${escapeRe(idMatch[1])}["'\\s>])` : '';
  const tagPart = tag ? `<${tag}\\b` : '<[a-zA-Z][\\w:-]*\\b';
  return { re: new RegExp(`${tagPart}${idPart}[^>]*>`, 'gi'), tag, classes, id: idMatch ? idMatch[1].toLowerCase() : null, attrs };
}

function parseAttrs(tagText) {
  const attrs = {};
  const body = tagText.replace(/^<[a-zA-Z][\w:-]*/, '').replace(/\/?>$/, '');
  const re = /([\w:-]+)\s*=\s*("([^"]*)"|'([^']*)'|([^\s"'>]+))|([\w:-]+)/g;
  let m;
  while ((m = re.exec(body)) !== null) {
    if (m[1]) attrs[m[1].toLowerCase()] = m[3] ?? m[4] ?? m[5] ?? '';
    else if (m[6]) attrs[m[6].toLowerCase()] = '';
  }
  return attrs;
}

function tagMatches(tagText, spec) {
  const attrs = parseAttrs(tagText);
  if (spec.id && (attrs.id || '').toLowerCase() !== spec.id) return false;
  if (spec.classes.length) {
    const cls = (attrs.class || '').toLowerCase().split(/\s+/).filter(Boolean);
    if (!spec.classes.every((c) => cls.includes(c))) return false;
  }
  for (const { name, value } of spec.attrs) {
    const have = attrs[name];
    if (have === undefined) return false;
    if (value && String(have).toLowerCase() !== String(value).toLowerCase()) return false;
  }
  return true;
}

/** 从 start 处的开标签找到配对的闭标签，返回该元素的外部 HTML。 */
function extractElement(html, startIdx) {
  const openMatch = /^<([a-zA-Z][\w:-]*)\b[^>]*?(\/?)>/.exec(html.slice(startIdx));
  if (!openMatch) return { html: '', end: startIdx };
  const tag = openMatch[1].toLowerCase();
  const selfClosing = openMatch[2] === '/';
  const openEnd = startIdx + openMatch[0].length;
  if (selfClosing || VOID_TAGS.has(tag)) return { html: html.slice(startIdx, openEnd), end: openEnd };

  const re = new RegExp(`<(/?)${escapeRe(tag)}\\b[^>]*>`, 'gi');
  re.lastIndex = openEnd;
  let depth = 1;
  let m;
  while ((m = re.exec(html)) !== null) {
    if (m[1] === '/') {
      depth -= 1;
      if (depth === 0) return { html: html.slice(startIdx, m.index + m[0].length), end: m.index + m[0].length };
    } else if (!/\/>$/.test(m[0])) {
      depth += 1;
    }
  }
  return { html: html.slice(startIdx), end: html.length };
}

/**
 * pdfa：返回匹配元素的外部 HTML 数组（TVBox 语义）。
 * 支持 'tag'、'.cls'、'#id'、'[attr]'、'tag.cls[attr=v]'，以及空格后代（末段生效）。
 */
/** 尝试把文本解析成 JSON（只认对象/数组，避免把普通 HTML 误判）。 */
function tryJson(text) {
  // ## 已是对象就直接用
  //
  // drpy2 引擎的 `searchParse` 对 `json:` 规则会先调 `dealJson(html)`
  // 把响应体转成**对象**，再 `list.forEach(it => _pdfh(it, p1))` ——
  // 也就是说 `pdfh`/`pdfa` 收到的 `html` 参数可能是**已解析的对象**，
  // 而不是字符串。原来只处理字符串，于是 `.albumDocInfo.albumTitle`
  // 这类路径一个都取不到，搜索结果全空。
  if (text !== null && typeof text === 'object') return text;
  const t = String(text ?? '').trimStart();
  if (!t.startsWith('{') && !t.startsWith('[')) return null;
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

/**
 * 按点分路径从 JSON 取值。
 *
 * ## path 里的 `.albumDocInfo.albumTitle` 要能连续下钻
 *
 * 引擎 `parseTags.json.pdfh(it, parse)` 会把单条 item（已解析的对象）
 * 和 `.albumDocInfo.albumTitle` 一起传进 `cheerio.jp`。
 * 这里必须能吃「对象 + 多级路径」的组合，否则一个字段都取不到。
 */
export function digJsonDeep(root, pathText) {
  let cur = root;
  for (const seg of String(pathText ?? '').replace(/^\./, '').split('.')) {
    if (seg === '') continue;
    if (cur == null) return undefined;
    if (Array.isArray(cur)) {
      const i = Number(seg);
      if (Number.isInteger(i)) {
        cur = cur[i];
      } else {
        const mapped = cur.map((x) => (x == null ? undefined : x[seg]));
        cur = mapped.some((x) => x !== undefined) ? mapped : undefined;
      }
    } else if (typeof cur === 'object') {
      cur = cur[seg];
    } else {
      return undefined;
    }
  }
  return cur;
}

export function pdfa(html, rule) {
  const [rawRule] = splitRule(rule);
  const [selector, fromIndex] = stripIndex(rawRule);
  if (html === null || html === undefined || html === '' || !selector) return [];

  // ## 先试 JSON 路径
  //
  // drpy 的 `pdfa` 同时承担「从 JSON 取数组」的职责（`json:` 前缀的规则
  // 会把响应体整份丢进来，再用 `.data.docinfos` 这样的点分路径取值）。
  //
  // 我们原来只做 HTML 标签扫描，于是这种规则**一条都取不到**：
  // 实测爱奇艺源接口明明返回 24 条（`docinfos` 有 24 个元素），
  // 传给 pdfa 后返回空数组，搜索结果为 0。界面上完全看不出原因。
  const asJson = tryJson(html);
  if (asJson !== null) {
    const hit = digJsonDeep(asJson, selector);
    if (Array.isArray(hit)) {
      return fromIndex === null ? hit : hit.slice(fromIndex);
    }
    if (hit !== undefined && hit !== null && typeof hit === 'object') {
      return [hit];
    }
    // 命中标量或未命中：JSON 场景下不该再退回 HTML 扫描
    return [];
  }

  const parts = selector.trim().split(/\s+/).filter(Boolean);
  const last = parts[parts.length - 1];
  const spec = compoundToRegExp(last);

  const out = [];
  let m;
  spec.re.lastIndex = 0;
  while ((m = spec.re.exec(html)) !== null) {
    if (!tagMatches(m[0], spec)) continue;
    const { html: element, end } = extractElement(html, m.index);
    if (!element) continue;
    out.push(element);
    spec.re.lastIndex = Math.max(spec.re.lastIndex, end);
  }
  return fromIndex === null ? out : out.slice(fromIndex);
}

function innerOf(element) {
  const m = /^<([a-zA-Z][\w:-]*)\b[^>]*>([\s\S]*)<\/\1\s*>$/.exec(element);
  return m ? m[2] : element;
}

function decodeEntities(s) {
  return String(s)
    .replace(/&lt;/g, '<').replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"').replace(/&#39;/g, "'")
    .replace(/&nbsp;/g, ' ')
    .replace(/&amp;/g, '&');
}

function textOf(element) {
  return decodeEntities(innerOf(element).replace(/<[^>]+>/g, ' ')).replace(/\s+/g, ' ').trim();
}

/** pdfh：单条，'selector&&Text' / '&&Html' / '&&href' 等。 */
export function pdfh(html, rule) {
  const [selectorRaw, op] = splitRule(rule);
  const [selector, idx] = stripIndex(selectorRaw);
  if (html === null || html === undefined || html === '' || !selector) return '';

  // ## JSON 取值优先
  //
  // `json:` 规则里 `pdfh` 拿到的是**整份 JSON 文本 + 点分路径**，
  // 例如 `.albumDocInfo.albumTitle`。原来这里直接当 HTML 找标签，
  // 结果永远是空串 —— 标题/封面/ID 全空，一条有效结果都组不出来。
  const asJson = tryJson(html);
  if (asJson !== null) {
    const hit = digJsonDeep(asJson, selector);
    const pick = (v) => (v == null ? '' : typeof v === 'object' ? JSON.stringify(v) : String(v));
    if (Array.isArray(hit)) {
      if (hit.length === 0) return '';
      const one = idx === null ? hit[0] : (hit[idx] ?? hit[hit.length - 1]);
      return pick(one);
    }
    return pick(hit);
  }

  // '#id' 直接命中
  const idOnly = /^#([\w-]+)$/.exec(selector);
  let element = '';
  if (idOnly) {
    const re = new RegExp(`<[a-zA-Z][\\w:-]*\\b[^>]*\\bid\\s*=\\s*["']?${escapeRe(idOnly[1])}["'\\s>][^>]*>`, 'i');
    const m = re.exec(html);
    if (m) element = extractElement(html, m.index).html;
  } else {
    const nodes = pdfa(html, selector);
    if (!nodes.length) return '';
    element = idx === null ? nodes[0] : (nodes[idx] ?? nodes[nodes.length - 1]);
  }
  if (!element) return '';

  const lower = op.toLowerCase();
  if (lower === 'text') return textOf(element);
  if (lower === 'html') return innerOf(element);
  if (lower === 'outerhtml') return element;

  const m = new RegExp(`^<[a-zA-Z][\\w:-]*`).exec(element);
  const attrs = m ? parseAttrs(element.slice(0, element.indexOf('>') + 1)) : {};
  const val = attrs[lower] ?? attrs[op.toLowerCase()];
  return val === undefined ? '' : decodeEntities(val);
}

/** pd：去标签取纯文本；rule 为空时整段 HTML 当文本处理。 */
export function pd(html, rule) {
  const text = String(html || '');
  const sel = rule ? String(rule).split('&&')[0].trim() : '';
  if (!sel) {
    return decodeEntities(text.replace(/<(script|style)[^>]*>[\s\S]*?<\/\1>/gi, '').replace(/<[^>]+>/g, ' '))
      .replace(/\s+/g, ' ').trim();
  }
  return pdfa(text, sel).map(textOf).filter(Boolean).join('\n');
}

// ---------------------------------------------------------------------------
// 工具
// ---------------------------------------------------------------------------

export function joinUrl(base, path) {
  if (!path) return base || '';
  if (!base) return path;
  if (/^(?:[a-z][a-z0-9+.-]*:)?\/\//i.test(path) || path.startsWith('data:')) return path;
  try {
    return new URL(path, base).toString();
  } catch {
    return path;
  }
}

export function getQuery(url, key) {
  let params;
  try {
    params = new URL(url).searchParams;
  } catch {
    return key ? '' : {};
  }
  if (!key) {
    const out = {};
    for (const [k, v] of params) out[k] = v;
    return out;
  }
  return params.get(key) ?? '';
}

export function md5(text) {
  return createHash('md5').update(typeof text === 'string' ? text : String(text ?? ''), 'utf8').digest('hex');
}

export function base64Encode(text) {
  return Buffer.from(String(text ?? ''), 'utf8').toString('base64');
}

export function base64Decode(text) {
  return Buffer.from(String(text ?? ''), 'base64').toString('utf8');
}

export const compat = {
  req, http, reqSync, pdfh, pdfa, pd, joinUrl, getQuery, md5, base64Encode, base64Decode,
  setProxy, setDefaultTimeout,
};

export default compat;
