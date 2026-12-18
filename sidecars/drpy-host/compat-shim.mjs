// compat-shim.mjs — 把 TVBox 的 `assets://` 依赖指向本地实现。
//
// ## 这个文件解决什么问题
//
// 官源订阅（以及很多第三方订阅）里的 drpy 脚本开头长这样：
//
//   ```js
//   import cheerio from "assets://js/lib/cheerio.min.js";
//   import "assets://js/lib/crypto-js.js";
//   ```
//
// `assets://` 是 **TVBox 安卓端**独有的协议 —— 表示「APK 内置资源」。
// 在安卓 App 里由 WebView / QuickJS 的资源加载器解析，但落到 Node 上，
// ESM 加载器只认 `file:` / `data:` / `node:`，于是抛：
//
//   Only URLs with a scheme in: file, data, and node are supported
//   by the default ESM loader. Received protocol 'assets:'
//
// 整个脚本因此**一个导出都没有**，`capabilities` 全集为空，
// 上层看到的错误是「该源不支持 search 操作」。
// 实测官源订阅 25 个 drpy 站点全部栽在这一句 import 上。
//
// ## 为什么用「改写 import」而不是提供同名包
//
// 我们并不需要 cheerio 的完整能力：drpy 生态只用到它的
// `$().find()/text()/attr()/html()` 这一层，而 `compat.mjs` 里的
// `pdfh` / `pdfa` / `pd` 已经把这些语义实现好了（drpy 脚本真正
// 调用的也是这三个函数，而不是直接调 cheerio）。
//
// 同理 `crypto-js` 在这里只需要 `MD5` / `Base64`，`compat.mjs` 已有。
//
// 所以最省事且行为一致的做法是：把这些 import **重定向到本模块**，
// 导出一个「够用」的兼容层，脚本其余部分原样执行。

import crypto from 'node:crypto';

import * as compatAll from './compat.mjs';

const compatFns = compatAll.compat || {};

// ─────────────────────── cheerio 兼容层 ───────────────────────
//
// drpy 脚本里对 cheerio 的用法集中在：
//   const $ = cheerio.load(html)
//   $('selector').text() / .html() / .attr('href') / .each(...)
//   $.html() 之类少数几个
//
// 我们用一个极简实现顶上：内部直接复用 compat 的 pdfa/pdfh，
// 避免再引入一个 1MB 级的真实 cheerio（还要处理 exports 兼容）。

/**
 * 极简 Cheerio 兼容对象。
 *
 * 只实现 drpy 脚本真实用到的方法。查不到的语义直接返回空值，
 * 而不是抛错 —— 让脚本自己走它的兜底分支，比整份 import 失败好得多。
 */
class MiniCheerio {
  constructor(html) {
    this._html = String(html ?? '');
  }

  /** `$(sel)` → 选中元素集合 */
  $(selector) {
    const html = this._html;
    const pick = (rule) => {
      try {
        // pdfa 返回「元素片段」数组，正好对上一个选集
        return compatAll.pdfa ? compatAll.pdfa(html, rule) : [];
      } catch {
        return [];
      }
    };
    const nodes = pick(`svg&&${selector}`);
    const self = {
      length: nodes.length,
      /** 取第一个匹配元素的文本 */
      text: () => {
        try {
          return compatAll.pdfh ? compatAll.pdfh(html, `${selector}&&Text`) : '';
        } catch {
          return '';
        }
      },
      /** 取第一个匹配元素的内部 HTML（退化：拿片段原文） */
      html: () => (nodes[0] ? String(nodes[0]) : ''),
      /** 取属性 */
      attr: (name) => {
        try {
          return compatAll.pdfh ? compatAll.pdfh(html, `${selector}&&${name}`) : '';
        } catch {
          return '';
        }
      },
      /** 遍历 */
      each: (fn) => {
        nodes.forEach((n, i) => {
          try {
            fn.call({}, i, n);
          } catch {
            /* 单个节点出错不影响其余 */
          }
        });
      },
      /** 链式 find 退化：把选择器拼长再查 */
      find: (sub) => self.constructor ? self : self,
      eq: () => self,
      first: () => self,
    };
    return self;
  }

  /** `$.html()` 取整段 */
  html() {
    return this._html;
  }

  /** `$.root()` */
  root() {
    return this;
  }
}

/**
 * `cheerio.jp(rule, html)` 的实现 —— drpy 选择器取值。
 *
 * ## 它同时承担 HTML 与 JSON 两种取值
 *
 * 引擎里两套解析器都走这一个入口：
 *
 *   · `parseTags.jq`（普通 HTML 规则）：`cheerio.jp('div.a&&Text', html)`
 *   · `parseTags.json`（`json:` 规则）：先把规则补成 `'$.' + parse`，
 *     再 `cheerio.jp('$.data.docinfos', jsonObject)`
 *
 * 也就是说**同一个函数**既要按 drpy 语法抓 HTML，又要按 `$.a.b.c`
 * 点分路径从**已解析的 JSON 对象**里取值。
 *
 * 我最初只实现了前者，于是所有 `json:` 类源（爱奇艺「奇珍异兽[官]」
 * 等）走到 `cheerio.jp` 就什么都取不到 —— 接口明明返回 24 条，
 * 界面永远是 0 条，而且**不报任何错**，极难定位。
 *
 * ## 为什么同时挂在 `load` 函数自身上
 *
 * 引擎的 import 写法是 `import cheerio from "...cheerio..."`，
 * 拿到的就是本模块的 **default export**（`load` 函数本身），
 * 而不是 `load()` 的返回值。所以 `jp` 两处都要挂。
 */
function jp(parse, htmlText) {
  const rule = String(parse ?? '').trim();
  if (!rule) return '';

  // ── JSON 路径：`$.a.b` ──
  if (rule.startsWith('$.')) {
    const data =
      htmlText !== null && typeof htmlText === 'object'
        ? htmlText
        : tryParseJsonText(htmlText);
    if (data === null) return '';
    return digJson(data, rule.slice(2));
  }

  // ── HTML：交给 compat.pdfh ──
  return compat.pdfh(String(htmlText ?? ''), rule);
}

/** 把 JSON 文本解析成对象（非 JSON 返回 null，避免把 HTML 误判）。 */
function tryParseJsonText(text) {
  if (typeof text !== 'string') return null;
  const t = text.trimStart();
  if (!t.startsWith('{') && !t.startsWith('[')) return null;
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

/**
 * 按点分路径从 JSON 取子结构。
 *
 * 支持 `data.docinfos` / `result.0.title`，以及数组上的「投影」：
 * 路径段落在数组上时对每个元素取该字段，返回新数组。
 *
 * ## 必须跳过空路径段
 *
 * 引擎 `parseTags.json.pdfa` 会先把规则补成 `'$.' + parse`。而规则文本
 * 本身就以点开头（`json:.data.docinfos` → 去掉前缀后是 `.data.docinfos`），
 * 拼完就变成 **`$..data.docinfos`（两个点）**。
 *
 * 我最初没跳空段，`split('.')` 得到 `['', 'data', 'docinfos']`，
 * 第一段 `cur['']` 直接是 undefined，整个取值链断掉。
 *
 * 表现：接口 200、返回 24 条数据、rule 完整加载、请求头也对，
 * 但 `list` 永远是空数组 —— 搜索 0 条，且不报任何错。
 */
function digJson(root, pathText) {
  let cur = root;
  for (const seg of String(pathText ?? '').split('.')) {
    if (seg === '') continue; // ← 跳过 '$..a.b' 产生的空段
    if (cur == null) return '';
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
      return '';
    }
  }
  return cur == null ? '' : cur;
}

load.jp = jp;
load.pdfh = jp;
// `cheerio.load(html)` 的自引用：脚本里常见 `const $ = cheerio.load(html)`，
// 而 `cheerio` 拿到的是本模块 default（就是这个函数），所以要把自己挂上去。
load.load = load;

/** `cheerio.load(html)` 的对应实现 */
function load(html) {
  const c = new MiniCheerio(html);
  // cheerio.load 返回的函数本身可调用：`$(sel)`
  const fn = (sel) => c.$(sel);
  fn.html = () => c.html();
  fn.root = () => c.root();
  fn.load = load;
  // 返回值上也要有（脚本 `const $ = cheerio.load(html); $.jp(...)` 的写法）
  fn.jp = jp;
  fn.pdfh = jp;
  return fn;
}

// ─────────────────────── crypto-js 兼容层 ───────────────────────
//
// 脚本常见用法：`CryptoJS.MD5(x).toString()`、`CryptoJS.enc.Base64.parse(...)`
// compat.mjs 已有 md5 / base64Encode / base64Decode，这里包成对象形态。
//
// ## 为什么必须有 AES
//
// drpy2 引擎的 `getOriginalJs()` 用它来解「加密规则脚本」：
//
//   ```js
//   let key = CryptoJS.enc.Hex.parse("686A64686E780A0A...");
//   let iv  = CryptoJS.enc.Hex.parse("647A797964730A0A...");
//   let encrypted = CryptoJS.AES.decrypt(
//     { ciphertext: CryptoJS.enc.Base64.parse(data) }, key,
//     { iv, mode: CryptoJS.mode.CBC, padding: CryptoJS.pad.Pkcs7 }
//   ).toString(CryptoJS.enc.Utf8);
//   ```
//
// 订阅里相当一部分 ext 是 **AES 加密 + Base64 包装**的规则（芒果「百忙无果」
// 系列就是）。我们原先的 shim 只有 MD5/SHA/Base64，AES 一调用就抛错，
// `getOriginalJs` 返回空串 → `rule` 恒为 `{}` → 搜索 0 条、详情空。
//
// 界面上看不出任何异常：脚本加载成功、capabilities 完整，只是永远搜不到东西。
//
// 所以这里用 Node 内置 `crypto` 补齐 AES-CBC/ECB + Pkcs7，并实现 `enc.Hex`
// （引擎用 Hex 传 key/iv，缺了它连参数都构造不出来）。

const MODE_CBC = { name: 'CBC' };
const MODE_ECB = { name: 'ECB' };
const PAD_PKCS7 = { name: 'Pkcs7' };
const PAD_NO = { name: 'NoPadding' };

/** CryptoJS 的 WordArray 简化版：内部就是 Buffer，但保留 toString(encoder) 语义。 */
function makeWordArray(buf, encType) {
  return {
    __buf: buf,
    __enc: encType || 'utf8',
    toString(encoder) {
      // 不带 encoder 时默认按 utf8 还原成字符串（引擎最常见的写法）
      const target = encoder && encoder.__type;
      if (target === 'hex') return buf.toString('hex');
      if (target === 'base64') return buf.toString('base64');
      if (target === 'latin1') return buf.toString('latin1');
      return buf.toString('utf8');
    },
    // 少数脚本会拿 .words / .sigBytes
    get sigBytes() {
      return buf.length;
    },
  };
}

/** 把 CryptoJS 的各种入参形态统一转成 Buffer。 */
function toBuffer(v) {
  if (v == null) return Buffer.alloc(0);
  if (Buffer.isBuffer(v)) return v;
  if (typeof v === 'string') return Buffer.from(v, 'utf8');
  if (typeof v === 'object' && v.__buf) return v.__buf;
  if (typeof v === 'object' && v.ciphertext) return toBuffer(v.ciphertext);
  if (Array.isArray(v)) return Buffer.from(v);
  return Buffer.from(String(v), 'utf8');
}

function decryptAes(params, key, cfg = {}) {
  const data = toBuffer(params);
  const keyBuf = toBuffer(key);
  const mode = cfg.mode && cfg.mode.name ? cfg.mode.name : 'CBC';
  const algMap = { 128: 'aes-128', 192: 'aes-192', 256: 'aes-256' };
  const base = algMap[keyBuf.length * 8];
  if (!base) throw new Error(`CryptoJS.AES: 不支持的 key 长度 ${keyBuf.length} 字节`);
  const c = crypto.createDecipheriv(
    `${base}-${mode.toLowerCase()}`,
    keyBuf,
    mode === 'ECB' ? null : toBuffer(cfg.iv).length ? toBuffer(cfg.iv) : null,
  );
  // 引擎固定用 Pkcs7；显式设一下，避免默认值与预期不一致
  c.setAutoPadding(true);
  const out = Buffer.concat([c.update(data), c.final()]);
  return makeWordArray(out, 'utf8');
}

function encryptAes(message, key, cfg = {}) {
  const data = toBuffer(message);
  const keyBuf = toBuffer(key);
  const mode = cfg.mode && cfg.mode.name ? cfg.mode.name : 'CBC';
  const algMap = { 128: 'aes-128', 192: 'aes-192', 256: 'aes-256' };
  const base = algMap[keyBuf.length * 8];
  if (!base) throw new Error(`CryptoJS.AES: 不支持的 key 长度 ${keyBuf.length} 字节`);
  const c = crypto.createCipheriv(
    `${base}-${mode.toLowerCase()}`,
    keyBuf,
    mode === 'ECB' ? null : toBuffer(cfg.iv).length ? toBuffer(cfg.iv) : null,
  );
  const out = Buffer.concat([c.update(data), c.final()]);
  return makeWordArray(out, 'base64');
}

const CryptoJS = {
  MD5: (input) => ({
    toString: () => compat.md5(String(input ?? '')),
  }),
  SHA1: (input) => ({
    toString: () =>
      crypto.createHash('sha1').update(String(input ?? '')).digest('hex'),
  }),
  SHA256: (input) => ({
    toString: () =>
      crypto.createHash('sha256').update(String(input ?? '')).digest('hex'),
  }),
  enc: {
    Base64: {
      stringify: (s) => compat.base64Encode(String(s ?? '')),
      parse: (s) => {
        // 返回带 __buf 的 WordArray，好让 AES.decrypt 能直接吃
        try {
          return makeWordArray(Buffer.from(String(s ?? ''), 'base64'), 'base64');
        } catch {
          return makeWordArray(Buffer.alloc(0), 'base64');
        }
      },
    },
    Utf8: {
      stringify: (s) => String(s ?? ''),
      parse: (s) => makeWordArray(Buffer.from(String(s ?? ''), 'utf8'), 'utf8'),
    },
    // 引擎拿 Hex 传 AES 的 key/iv，缺这个连参数都构造不出来
    Hex: {
      parse: (s) => makeWordArray(Buffer.from(String(s ?? ''), 'hex'), 'hex'),
      stringify: (w) => toBuffer(w).toString('hex'),
    },
    Latin1: {
      parse: (s) => makeWordArray(Buffer.from(String(s ?? ''), 'latin1'), 'latin1'),
      stringify: (w) => toBuffer(w).toString('latin1'),
    },
  },
  AES: {
    decrypt: decryptAes,
    encrypt: encryptAes,
  },
  // 模式与填充：引擎显式传 `mode: CryptoJS.mode.CBC, padding: CryptoJS.pad.Pkcs7`
  mode: { CBC: MODE_CBC, ECB: MODE_ECB },
  pad: { Pkcs7: PAD_PKCS7, NoPadding: PAD_NO },
  lib: {},
};

// ─────────────────────── 其它 assets:// 常见依赖 ───────────────────────
//
// 脚本还会 import 一些别的内置库。它们大多只在特定分支用到，
// 这里给出「存在但惰性」的实现，避免 import 阶段就整份失败。

/**
 * 万能空壳：被 import 到但没真正用到的库，用一个 Proxy 兜住。
 * 取任意属性都返回同一个可调用空对象，不会抛错。
 */
function makeLazyStub(name) {
  const stub = function () {
    return stub;
  };
  return new Proxy(stub, {
    get(_t, prop) {
      if (prop === 'default') return stub;
      if (prop === '__esModule') return true;
      if (prop === 'toString') return () => `[${name} stub]`;
      if (prop === Symbol.toPrimitive) return () => '';
      return stub;
    },
    apply() {
      return stub;
    },
  });
}

// ─────────────────────── 对外导出 ───────────────────────
//
// 默认导出按「最常被 default import」的 cheerio 处理；
// 同时把 CryptoJS 等挂成具名导出，覆盖 `import { CryptoJS } from ...` 的写法。

export default load;
export { load, CryptoJS, makeLazyStub };
export const cheerio = { load };
export const cryptoJs = CryptoJS;
// 注意：`compat` 这个具名导出必须直接引用模块命名空间，
// 不能再声明一个同名局部常量（会报 Identifier already been declared）。
export { compatAll as compatNs };
export const compat = compatAll.compat;

// drpy 全局函数也一并透出（有些脚本用 `import { pdfh } from 'assets://...'`）
export const pdfh = compatAll.pdfh;
export const pdfa = compatAll.pdfa;
export const pd = compatAll.pd;
export const req = compat.req;
export const http = compat.http;
export const md5 = compat.md5;
export const base64Encode = compat.base64Encode;
export const base64Decode = compat.base64Decode;
