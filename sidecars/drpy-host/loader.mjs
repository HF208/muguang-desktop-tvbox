// [mediahub-host] drpy 源加载器：本地路径 / http(s) 下载缓存 / 内联脚本文本，三种形态统一 import，并兼容 ESM 与 CJS 导出。

// 加载优先级：
//   1) 环境里若有 drpy-node（可选 peer），先用它包装 —— 失败则静默回退，绝不因此崩溃。
//   2) 内置加载器：把三种形态的材料都整理成一个**本地文件**，再 pathToFileURL + import()。
//      统一"落地成文件"的原因：内联脚本、远程源码、CJS 文件最终都要靠 Node 的模块加载器解析，
//      伪造 data: URL 无法解析相对 import，也没有 CJS 互操作。
//
// 安全提示：内联/远程源等价于执行任意代码，与 TVBox 加载远程 JS 源是同一类信任模型。

import { createHash } from 'node:crypto';
import { existsSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { log } from './compat.mjs';
import * as compatAll from './compat.mjs';

/** 本文件所在目录 —— 用来定位同目录的 `compat-shim.mjs`。 */
const HERE = path.dirname(fileURLToPath(import.meta.url));

/**
 * 把 drpy 生态依赖的全局函数挂到 `globalThis`。
 *
 * ## 为什么必须做
 *
 * drpy 脚本的写法是「宿主预置全局，脚本直接用」：
 * ```js
 * import { cheerio, 模板 } from "./drpy-core-lite.min.js";
 * let html = await req(url);           // ← req 不在任何 import 里
 * let name = pdfh(html, 'h1&&Text');   // ← pdfh 同理
 * ```
 * 在真机/标准 drpy-node 环境里这些都由宿主注入。我们只 import 了 `log`，
 * 于是脚本第一句 `req(...)` 或 `pdfh(...)` 就抛 ReferenceError，
 * 整个脚本「加载成功但零能力」—— 界面表现为站点 dead、点开空白。
 *
 * 幂等：重复调用只是覆盖同名函数，无副作用。
 */
function installDrpyGlobals() {
  const names = [
    'req', 'http', 'pdfh', 'pdfa', 'pd',
    'joinUrl', 'getQuery', 'md5', 'base64Encode', 'base64Decode',
  ];
  // 从 `compat` 对象取：`req`/`http` 只在对象里、没有具名导出，
  // 混着取能覆盖全部（具名导出与对象属性是同一批函数）。
  const src = compatAll.compat || {};
  for (const n of names) {
    const fn = src[n] || compatAll[n];
    if (typeof fn === 'function') {
      globalThis[n] = fn;
    }
  }
  // `compat` 对象本身也挂上：部分脚本会写 `compat.pdfh(...)`
  if (compatAll.compat) {
    globalThis.compat = compatAll.compat;
  }

  // ── 本地存储 `local` ──
  //
  // ## 签名必须是 `local.get(ns, key)` 三件套
  //
  // TVBox 注入的 `local` 是**带命名空间**的键值存储：
  //
  //   ```js
  //   local.set(RKEY, k, v)     // 存
  //   local.get(RKEY, k)        // 取
  //   local.delete(RKEY, k)     // 删
  //   ```
  //
  // `RKEY` 是规则级命名空间（`drpy_<站点名>`），`k` 才是键。
  //
  // 我第一版把签名写成 `get(k, 默认值)`，于是引擎的
  // `local.get(RKEY, "cookie")` 被理解成「取 RKEY，缺省返回 'cookie'」——
  // 结果把键名当成了值返回。后果很隐蔽：请求头里出现字面量
  // `Cookie: cookie`，接口虽然 200，但返回体里的列表是空的，
  // 界面表现为「搜索 0 条」。
  //
  // 用 Map + `ns\u0000key` 复合键实现，语义与 TVBox 一致。
  if (!globalThis.local) {
    const store = new Map();
    const ck = (ns, k) => `${String(ns ?? '')}\u0000${String(k ?? '')}`;
    globalThis.local = {
      get(ns, k) {
        const key = ck(ns, k);
        return store.has(key) ? store.get(key) : '';
      },
      set(ns, k, v) {
        store.set(ck(ns, k), v == null ? '' : String(v));
      },
      delete(ns, k) {
        store.delete(ck(ns, k));
      },
    };
  }
  // CryptoJS 不在这里挂：`compat-shim.mjs` 只能异步 import，
  // 而本函数是同步的。实际注入在 loadSpider 里（见那里的说明）。
}

/**
 * 把全局 `req` 换成**同步**实现，专用于 `init(ext)` 期间。
 *
 * ## 为什么必须切
 *
 * drpy 引擎的 `init` 是同步代码，内部 `request()` 直接写：
 *
 *   ```js
 *   let res = req(url, obj);
 *   let html = res.content || "";     // ← Promise.content === undefined
 *   ```
 *
 * 我们的 `req` 是 async，`res` 是 Promise，`res.content` 永远是
 * undefined，于是 `html` 恒为空串 → 规则脚本 `eval` 不执行 →
 * **`rule` 一直是 `{}`**。
 *
 * 症状极其隐蔽：`capabilities` 看起来是完整的（search/detail/play 都在），
 * 一调 search 就返回 `"{}"`（引擎里 `if (!searchObj.searchUrl) return "{}"`），
 * 上层只能看到「search returned unsupported type: string」。
 *
 * 换成 `reqSync`（子进程阻塞取数）后 `init` 才能真的把规则拿下来。
 * 业务请求（search/home/detail）仍在 async 上下文里跑，继续用快路径。
 */
function useSyncReq() {
  globalThis.req = compatAll.reqSync;
  globalThis.http = compatAll.reqSync;
  if (compatAll.compat) {
    compatAll.compat.req = compatAll.reqSync;
    compatAll.compat.http = compatAll.reqSync;
  }
}

/** 恢复异步版 `req`（init 结束后必须调用，否则所有请求变慢）。 */
function useAsyncReq() {
  const src = compatAll.compat || {};
  if (src.req) globalThis.req = src.req;
  if (src.http) globalThis.http = src.http;
  if (compatAll.compat) {
    // 还原：req/http 本来就是 async 的实现，从 compat 对象取回
    compatAll.compat.req = src.req;
    compatAll.compat.http = src.http;
  }
}

/**
 * 宿主能力 → 源侧可能使用的方法名（按优先级）。
 *
 * TVBox 生态有两套命名：
 *   · drpy / FongMi JS：search / detail / play / home / category
 *   · 经典 TVBox Python/JS 爬虫：searchContent / detailContent /
 *     playerContent / homeContent / categoryContent
 * 以前这里只认 `search/detail/play` 三个名字，且不认 *Content 别名，
 * 本机导入的经典 JS 爬虫因此全部被判成「exports none of search/detail/play」
 * → capabilities 为空 → 站点不可用。现在两套名字统一绑定到规范能力名。
 */
export const METHOD_ALIASES = {
  search: ['search', 'searchContent'],
  detail: ['detail', 'detailContent'],
  play: ['play', 'playerContent', 'player'],
  home: ['home', 'homeContent', 'homeVideoContent', 'homeVideos'],
  category: ['category', 'categoryContent'],
};
export const CAPABILITIES = Object.keys(METHOD_ALIASES);

/** 一次 __init 的产物。 */
export class LoadedSpider {
  constructor(api) {
    this.api = api || '';
    this.module = null;
    this.funcs = {};
    // 与 funcs 一一对应的 this 绑定，**不能**用 fn.bind() —— bind 后的函数
    // toString() 会退化成 "function () { [native code] }"，形参信息全丢，
    // 自适应调用就会误判成 0 参函数。所以这里保存接收者，调用时用 fn.call。
    this.receivers = {};
    this.capabilities = [];
  }
}

function isInlineScript(api) {
  const text = api.trimStart();
  return /^(function|var\s+rule|let\s+rule|const\s+rule|async\s+function|export\s)/.test(text)
    || text.includes('\n');
}

function safeName(api) {
  const digest = createHash('md5').update(api).digest('hex').slice(0, 10);
  return `spider-${digest}.mjs`;
}

function resolveLocal(api, workDir, baseDir) {
  const candidates = [];
  if (path.isAbsolute(api)) candidates.push(api);
  else {
    if (workDir) candidates.push(path.join(workDir, api));
    if (baseDir) candidates.push(path.join(baseDir, api));
    candidates.push(path.resolve(api));
  }
  for (const c of candidates) {
    try {
      if (existsSync(c)) return c;
    } catch { /* 忽略非法路径 */ }
  }
  return null;
}

/**
 * 下载主脚本，并递归补齐它的**相对依赖**。
 *
 * ## 为什么必须补依赖
 *
 * 实测官源订阅的 25 个 drpy 站点全部不可用，报错是：
 * ```
 * failed to import spider: Cannot find module
 *   '.mediahub-cache/drpy-core-lite.min.js'
 * ```
 *
 * `drpy2.min.js` 只是个**壳**，真正逻辑在 `drpy-core-lite.min.js` 里，
 * 源码里用相对路径 `import './drpy-core-lite.min.js'` 引用它。
 * 只下载主文件的话，import 时必然找不到模块，于是整个站点
 * 「加载成功但没有能力」—— 界面上表现为站点是 dead，点开空白。
 *
 * 现在的做法：下载主文件后，扫一遍里面的相对 import/export，
 * 逐个按原 URL 的**同目录**解析并下载，最多递归两层（依赖的依赖）。
 */
/**
 * 把可能含中文/空格的 URL 规范化成 fetch 能接受的形式。
 *
 * ## 为什么需要
 *
 * drpy 订阅的 `ext` 里大量直接写中文文件名：
 *   `https://ym.wya6.cn/xsa/js/腾讯视频.js`
 *   `https://17426.kstore.space/lib/暗黑4k奇迹.js`
 *
 * Node 的 `fetch`（undici）对**非 ASCII 的 path** 会抛
 * `TypeError`（实测），而浏览器和 Android 客户端会自动百分号编码。
 * 所以在下载前必须自己编码，否则这批站点全部加载失败。
 *
 * 只编码 path 与 query，**不动 scheme/host**：host 若是 IDN，
 * `new URL()` 会自己转 punycode，比手动处理可靠。
 */
function normalizeUrl(raw) {
  const s = String(raw ?? '').trim();
  if (!/^https?:\/\//i.test(s)) return s;

  // ## 代理形式的 URL 必须原样放过
  //
  // 踩过的坑（这一处让一半官源被判死）：
  // 订阅里大量规则脚本走的是**反代**，形如
  //   https://wget.la/https://raw.githubusercontent.com/…/drpy2.min.js
  //   https://gh-proxy.com/https://raw.githubusercontent.com/…/drpy2.min.js
  // 前半段是代理站，后半段才是真实地址。
  //
  // `new URL()` 只认第一个 `://`，会把后面那段当成普通 path，
  // 于是逐段编码时把 `https:` 变成 `https%3A`：
  //   https://wget.la/https%3A//raw.githubusercontent.com/…
  // 代理站看到这个**坏掉的目标地址**只能报错 ——
  // 我们看到的 `HTTP 403` / `HTTP 404` 就是这么来的。
  //
  // 实测受害站点：优酷弹幕、爱奇艺弹幕、歪（都是 IY-CPU 那套走反代的
  // 引擎地址）。表现是 capabilities 空集 → 界面报「该源不支持 search」。
  //
  // 这类 URL 里没有中文、不需要编码，直接用原串请求即可。
  const afterScheme = s.slice(s.indexOf('://') + 3);
  if (/https?:\/\//i.test(afterScheme)) return s;

  try {
    const u = new URL(s);
    // pathname 里已编码的 %XX 不要二次编码
    u.pathname = u.pathname
      .split('/')
      .map((seg) => {
        if (!seg) return seg;
        try {
          return encodeURIComponent(decodeURIComponent(seg));
        } catch {
          return encodeURIComponent(seg);
        }
      })
      .join('/');
    return u.href;
  } catch {
    // 构造失败（极少数畸形 URL）→ 退回整体 encodeURI
    try {
      return encodeURI(s);
    } catch {
      return s;
    }
  }
}

/**
 * 把 TVBox 安卓专有的 `assets://` 导入改写成指向本地 shim。
 *
 * ## 为什么必须改写
 *
 * 大量订阅（含官源）的 drpy 脚本开头是：
 *
 *   ```js
 *   import cheerio from "assets://js/lib/cheerio.min.js";
 *   import "assets://js/lib/crypto-js.js";
 *   ```
 *
 * `assets://` 是 **TVBox 安卓端**的「APK 内置资源」协议，Node 的 ESM
 * 加载器只认 file/data/node，遇到它直接抛：
 *
 *   Only URLs with a scheme in: file, data, and node are supported
 *   by the default ESM loader. Received protocol 'assets:'
 *
 * 后果是整份脚本**一个导出都没有** → `capabilities` 全空 →
 * 界面报「该源不支持 search 操作」，搜索永远 0 条。
 * 实测官源订阅 25 个 drpy 站点全部栽在这里。
 *
 * ## 为什么改写成同一个 shim
 *
 * 脚本真正调用的是全局 `pdfh/pdfa/req`（已由 installDrpyGlobals 注入），
 * 而 `cheerio` / `crypto-js` 只有少数分支用到。`compat-shim.mjs`
 * 提供了这两者的等价实现，重定向过去即可，不必真的下载一份 cheerio。
 *
 * 路径写**绝对 file:// URL**：脚本落在 runtime/work/<key>/ 下，
 * 相对路径会因工作目录不同而失效。
 */
function rewriteAssetsImports(source) {
  const shimUrl = pathToFileURL(path.join(HERE, 'compat-shim.mjs')).href;
  // 匹配 `from "assets://..."` / `import("assets://...")` 两种形态
  const re = /(["'])assets:\/\/[^"']*\1/g;
  let hits = 0;
  let out = String(source ?? '').replace(re, () => {
    hits += 1;
    return `"${shimUrl}"`;
  });
  if (hits > 0) {
    log('INFO', `rewrote ${hits} assets:// import(s) -> compat-shim.mjs`);
  }

  // ## 裸文件名补 `./`
  //
  // 部分 drpy 脚本（压缩产物尤其常见）写成：
  //   import { x } from "drpy-core-lite.min.js";
  // 少了 `./`。Node 会把它当 **npm 包名**去 node_modules 里找，报
  //   Cannot find package 'drpy-core-lite.min.js'
  // 而文件其实**就在同目录**（fetchRelativeDeps 已下好）。
  //
  // 安卓端的加载器是按「相对当前脚本目录」解析的，所以这里补上 `./`
  // 才能与安卓端行为一致。
  const bareRe = /((?:import|from)\s*)(["'])([A-Za-z0-9_\-.]+\.(?:js|mjs|cjs))\2/g;
  let fixed = 0;
  out = out.replace(bareRe, (all, lead, q, name) => {
    // 已经是相对/绝对/协议地址的不动
    if (/\//.test(name) || /^[a-zA-Z]+:/.test(name)) return all;
    fixed += 1;
    return `${lead}${q}./${name}${q}`;
  });
  if (fixed > 0) {
    log('INFO', `prefixed ${fixed} bare import(s) with ./ (was treated as npm package)`);
  }

  return out;
}

/**
 * 下载规则脚本/依赖时用的请求头。
 *
 * ## 为什么不能用 Node 默认请求头
 *
 * 裸 `fetch(url)` 会发 `User-Agent: node` 甚至不带 UA。drpy 规则站
 * 普遍挂了 WAF 或在 CDN 上做了 UA 过滤，看到非浏览器请求直接 403。
 *
 * 这个错误的**表象极具误导性**：脚本下不来 → capabilities 空集 →
 * 所有方法回 Unsupported → 界面显示「该源不支持 search 操作」。
 * 看上去像源脚本没实现搜索，实际是 HTTP 层就被拦了。
 *
 * 所以统一给浏览器头，外加**同站 Referer**（不少站校验来源域名）。
 */
function scriptFetchHeaders(url) {
  let referer = '';
  try {
    referer = new URL(url).origin + '/';
  } catch {
    /* 非标准 URL 就不带 Referer */
  }
  const h = {
    'User-Agent':
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 ' +
      '(KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36',
    Accept: '*/*',
    'Accept-Language': 'zh-CN,zh;q=0.9',
  };
  if (referer) h.Referer = referer;
  return h;
}

async function download(url, workDir) {
  const dir = workDir || path.join(process.cwd(), '.mediahub-cache');
  await mkdir(dir, { recursive: true });
  const target = path.join(dir, safeName(url));
  const hadCache = existsSync(target);
  try {
    // 命中缓存：远程源本身很少变化，缓存到 workDir 由主控决定何时清理
    if (hadCache) {
      log('DEBUG', `using cached spider ${target}`);
      // 命中缓存也要补一次改写：老版本落盘的文件里 assets:// 还没被替换，
      // 否则「清过缓存之前能用、之后又坏」这种问题很难复现。
      await rewriteFileInPlace(target);
      // 缓存命中也补一次依赖：早期版本只存了主文件，依赖可能缺失
      await fetchRelativeDeps(target, url, dir, 2);
      return target;
    }
  } catch { /* 忽略 */ }

  const fetchUrl = normalizeUrl(url);
  // ## 下载重试（2026-12-23 提高 js/drpy 加载成功率）
  //
  // 之前只 fetch 一次、15s 超时；一次网络抖动/超时就让整个源以空
  // capabilities 失败（界面：该源不支持 search）。现在最多尝试 4 次，
  // 每次 20s 超时，间隔递增（0.4/0.8/1.2s）。
  // 全部失败时：若磁盘上已有旧版本缓存（hadCache），退回旧缓存继续用，
  // 而不是直接报错 —— 总比整个源不可用强。
  let lastErr = null;
  for (let attempt = 0; attempt < 4; attempt += 1) {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 20000);
    try {
      // ## 必须带浏览器 UA 和 Referer
      //
      // 踩过的坑：这里原本是裸 `fetch(url)`，Node 默认发
      // `User-Agent: node`（或干脆没有）。这些规则站/图床大多挂了
      // WAF，看到非浏览器 UA 直接 403 —— 我们看到的错误就是
      // `failed to prepare spider source: HTTP 403`。
      //
      // 后果比「这个源坏了」严重得多：引擎脚本下不来 →
      // `capabilities` 空集 → **所有方法都回 Unsupported** →
      // 界面上报「该源不支持 search 操作」，看起来像源本身没实现搜索，
      // 实际只是文件没下载成功。
      //
      // 实测受害站点：茫（403）、优酷弹幕（403）、爱奇艺弹幕（403）。
      const resp = await fetch(fetchUrl, {
        signal: controller.signal,
        redirect: 'follow',
        headers: scriptFetchHeaders(fetchUrl),
      });
      if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
      const source = await resp.text();
      if (!source || source.trim().length < 20) throw new Error(`empty body (${source?.length || 0})`);
      // 落盘前先改写 assets://，保证后面 import 一定走得通
      await writeFile(target, rewriteAssetsImports(source), 'utf8');
      log('INFO', `downloaded spider ${url} -> ${target}${attempt > 0 ? ` (attempt ${attempt + 1}/4)` : ''}`);
      await fetchRelativeDeps(target, url, dir, 2);
      return target;
    } catch (e) {
      lastErr = e;
      log('WARN', `download spider attempt ${attempt + 1}/4 failed: ${e?.name || 'Error'}: ${e?.message || e}`);
    } finally {
      clearTimeout(timer);
    }
    await new Promise((r) => setTimeout(r, 400 * (attempt + 1)));
  }
  if (hadCache && existsSync(target)) {
    log('WARN', `download failed (${lastErr?.message || lastErr}); fallback to cached spider ${target}`);
    try {
      await rewriteFileInPlace(target);
      await fetchRelativeDeps(target, url, dir, 2);
    } catch { /* 忽略 */ }
    return target;
  }
  throw lastErr || new Error('download failed');
}
/**
 * 就地把某个已落盘脚本里的 `assets://` 改写掉（幂等）。
 *
 * 用于「缓存里还是旧版本」的场景：文件已存在时 `download` 直接返回，
 * 不会重新下载，也就不会经过改写。这里补一次。
 */
async function rewriteFileInPlace(filePath) {
  try {
    const src = await readFile(filePath, 'utf8');
    if (!src.includes('assets://')) return;
    await writeFile(filePath, rewriteAssetsImports(src), 'utf8');
  } catch (err) {
    log('DEBUG', `rewriteFileInPlace skipped ${filePath}: ${err?.message || err}`);
  }
}

/**
 * 扫描某个已落盘脚本里的**相对依赖**并下载到同目录。
 *
 * 只处理 `./xxx` / `../xxx` 形式的静态 import 与 `export ... from`，
 * 不碰 http(s) 绝对地址（那些 Node 会自己联网，或另有机制处理）。
 *
 * `depth` 限制递归层数：drpy 生态最多两层（壳 → core），
 * 无限递归可能被恶意脚本拖死。
 */
async function fetchRelativeDeps(filePath, baseUrl, dir, depth) {
  if (depth <= 0) return;
  let source = '';
  try {
    source = await readFile(filePath, 'utf8');
  } catch {
    return;
  }
  // ## 提取相对依赖：必须分三次扫，不能用一个合并正则
  //
  // drpy 脚本头部的依赖常见三种写法：
  //   import "./jsencrypt.js";            ← 纯副作用（无 from）
  //   import 模板 from "./模板.js";        ← 具名/默认导入
  //   import("./x.js");                   ← 动态导入
  //
  // 曾经用一个合并正则（`(?:import|export)[\s\S]{0,200}?from...|import\s+['"]...`），
  // 结果是**裸 import 被吞掉**：第一分支的 `[\s\S]{0,200}?` 会从
  // `import` 一路跨行吃到后面某个 `from`，把中间那几行裸 import
  // 一起消掉。实测 `./jsencrypt.js` / `./node-rsa.js` / `./pako.min.js`
  // 因此从未被下载，脚本 import 时报 Cannot find module，
  // 整份源加载失败 → 界面显示「该源不支持 search 操作」。
  //
  // 分三次 `matchAll` 各自独立扫描，互不干扰，才能全部拿到。
  //
  // 注意 `\s*` 而不是 `\s+`：drpy 脚本是**压缩过的单行代码**，
  // 实际写法是 `import"./jsencrypt.js";` —— 关键词和引号之间没有空格。
  // 要求至少一个空格会漏掉全部裸 import。
  //
  // 还要接受**没有 `./` 前缀的裸文件名**（`import"drpy-core-lite.min.js"`）：
  // 安卓端按脚本同目录解析，Node 则当成 npm 包名。这里按相对路径处理，
  // 与安卓端行为对齐。
  const rels = new Set();
  const isLocalFile = (s) =>
    !!s && !/^[a-zA-Z]+:/.test(s) && !s.startsWith('//') && !s.startsWith('/')
    && (/^\.\.?\//.test(s) || /^[A-Za-z0-9_\-.]+\.(js|mjs|cjs)$/.test(s));

  // 1) 裸 import（必须先扫，避免被下面跨行的 from 分支吃掉）
  for (const mm of source.matchAll(/import\s*["']([^"']+)["']/g)) {
    if (isLocalFile(mm[1])) rels.add(mm[1]);
  }
  // 2) 动态 import()
  for (const mm of source.matchAll(/import\s*\(\s*["']([^"']+)["']\s*\)/g)) {
    if (isLocalFile(mm[1])) rels.add(mm[1]);
  }
  // 3) `from './x'`（含 export ... from）
  for (const mm of source.matchAll(/(?:from)\s*["']([^"']+)["']/g)) {
    if (isLocalFile(mm[1])) rels.add(mm[1]);
  }

  const seen = new Set();
  for (const rel of rels) {
    if (!rel || seen.has(rel)) continue;
    seen.add(rel);
    const depName = path.basename(rel);
    const depPath = path.join(dir, depName);
    if (existsSync(depPath)) {
      await fetchRelativeDeps(depPath, rel, dir, depth - 1);
      continue;
    }
    // 依赖 URL = 主脚本 URL 的同目录 + 相对路径
    let depUrl;
    try {
      depUrl = new URL(rel, baseUrl).href;
    } catch {
      continue;
    }
    try {
      // ## 依赖下载重试（2026-12-23）
      //
      // 依赖（如 ./jsencrypt.js、./模板.js、drpy-core-lite.min.js）拿不到，
      // 主脚本 import 时就会 "Cannot find module" → 整源空 capabilities。
      // 之前每个依赖只试一次 15s；现在每个依赖最多 3 次 × 20s，间隔递增。
      let lastDepErr = null;
      for (let attempt = 0; attempt < 3; attempt += 1) {
        const controller = new AbortController();
        const timer = setTimeout(() => controller.abort(), 20000);
        try {
          const resp = await fetch(normalizeUrl(depUrl), {
            signal: controller.signal,
            redirect: 'follow',
            headers: scriptFetchHeaders(depUrl),
          });
          if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
          const depSrc = await resp.text();
          if (!depSrc || depSrc.trim().length < 10) throw new Error(`empty dep (${depSrc?.length || 0})`);
          await writeFile(depPath, depSrc, 'utf8');
          log('INFO', `downloaded dep ${depUrl} -> ${depPath}${attempt > 0 ? ` (attempt ${attempt + 1}/3)` : ''}`);
          await fetchRelativeDeps(depPath, depUrl, dir, depth - 1);
          return;
        } catch (e) {
          lastDepErr = e;
          log('WARN', `failed to fetch dep ${depUrl} (attempt ${attempt + 1}/3): ${e?.message || e}`);
        } finally {
          clearTimeout(timer);
        }
        await new Promise((r) => setTimeout(r, 400 * (attempt + 1)));
      }
      log('WARN', `giving up dep ${depUrl}: ${lastDepErr?.message || lastDepErr}`);
      return;
    } catch (e) {
      // 单个依赖失败不致命：主脚本可能只在某些分支用到它
      log('WARN', `failed to fetch dep ${depUrl}: ${e?.message || e}`);
    }
  }
}

/**
 * 内联脚本落盘时的扩展名选择。
 *
 * 为什么要分三种：Node 对 `.js` 的模块类型取决于**最近的 package.json**，
 * 而 MediaHub 自己的 package.json 是 "type":"module"——如果把一个 CJS 风格的
 * 内联脚本写成 .js，它会落在 ESM 作用域里，`module.exports` 直接 ReferenceError。
 * 所以按源码特征显式选 `.cjs` / `.mjs`，绕开 package.json 的影响。
 */
function inlineExtension(source) {
  const hasEsm = /^\s*(export\s|import\s)/m.test(source);
  const hasCjs = /module\.exports|exports\.\w+\s*=/.test(source);
  if (hasEsm && !hasCjs) return '.mjs';
  return '.cjs';
}

async function materializeInline(source, workDir) {
  const dir = workDir || path.join(process.cwd(), '.mediahub-cache');
  await mkdir(dir, { recursive: true });
  const target = path.join(dir, safeName(source).replace(/\.mjs$/, inlineExtension(source)));
  await writeFile(target, source, 'utf8');
  return target;
}

function wrapExports(mod) {
  const spider = new LoadedSpider();
  const candidates = [];
  const defaultExport = mod?.default;
  if (defaultExport && typeof defaultExport === 'object') candidates.push(defaultExport);
  if (defaultExport && typeof defaultExport === 'function') candidates.push(defaultExport);
  candidates.push(mod);

  for (const target of candidates) {
    for (const [cap, aliases] of Object.entries(METHOD_ALIASES)) {
      if (spider.funcs[cap]) continue;
      for (const name of aliases) {
        if (typeof target?.[name] === 'function') {
          // 保存接收者而非 bind，保证 toString() 仍能看到源码里的形参名
          spider.funcs[cap] = target[name];
          spider.receivers[cap] = target;
          break;
        }
      }
    }
  }
  spider.capabilities = CAPABILITIES.filter((c) => c in spider.funcs);
  return spider;
}

/** 日志里截短长 URL。 */
function trunc(s, n) {
  const t = String(s ?? '');
  return t.length > n ? `${t.slice(0, n)}…` : t;
}

/**
 * 探测某个 URL 是否还能取到内容（HEAD 不行就 GET，两秒级超时）。
 *
 * 只用来决定「要不要换替补」：保守判断 —— 任何异常都当不可达，
 * 因为正则规则站点对 HEAD 的支持普遍很差，宁可走 GET。
 */
async function probeUrl(url) {
  try {
    const ac = new AbortController();
    const timer = setTimeout(() => ac.abort(), 8000);
    try {
      const r = await fetch(url, { signal: ac.signal, headers: scriptFetchHeaders(url) });
      if (!r.ok) return false;
      // 有些站把 404 也回 200（软 404），用长度兜一下
      const text = await r.text();
      return text.trim().length > 20;
    } finally {
      clearTimeout(timer);
    }
  } catch {
    return false;
  }
}

/**
 * 已知可用的「规则 + 配套引擎」替补表。
 *
 * ## 每个平台要配**自己的**引擎
 *
 * drpy 是「引擎(api) + 规则(ext)」两层，两者是**一一配对**的。
 * 实测把优酷规则换到 vipmax 引擎上直接炸：
 *
 *   TypeError: Cannot redefine property: myValues
 *
 * 反之爱奇艺规则配 `nn.4688888.xyz` 的引擎也会 no caps。
 * 所以在同一进程里绝不能先后 import 两套引擎 —— 全局会被污染。
 *
 * 因此这张表按平台分别记录**实测可用**的 (规则, 引擎) 组合，
 * 并且替补判定放在 loadSpider 开头（下载引擎之前），
 * 保证一个进程只加载一套。
 */
const ALT_RULES = {
  爱奇艺: {
    ext: 'http://nn.4688888.xyz/js/%E7%88%B1%E5%A5%87%E8%89%BA.js',
    api: 'https://gitee.com/ce234/co/raw/master/vipmax/JS/drpy2.min.js',
  },
  优酷弹幕: {
    ext: 'http://nn.4688888.xyz/js/%E4%BC%98%E9%85%B7%E5%BC%B9%E5%B9%95.js',
    api: 'http://nn.4688888.xyz/js/drpy2.min.js',
  },
  芒果视频: {
    ext: 'http://nn.4688888.xyz/js/%E8%8A%92%E6%9E%9C%E8%A7%86%E9%A2%91.js',
    api: 'https://gitee.com/ce234/co/raw/master/vipmax/JS/drpy2.min.js',
  },
  腾讯视频: {
    ext: 'http://nn.4688888.xyz/js/%E8%85%BE%E8%AE%AF%E8%A7%86%E9%A2%91.js',
    api: 'https://gitee.com/ce234/co/raw/master/vipmax/JS/drpy2.min.js',
  },
  哔哩视频: {
    ext: 'http://nn.4688888.xyz/js/%E5%93%94%E5%93%A9%E8%A7%86%E9%A2%91.js',
    api: 'http://nn.4688888.xyz/js/drpy2.min.js',
  },
};

/**
 * 给一个失效的规则地址推测同平台替补。
 *
 * 返回 [{ ext, api }]，调用方逐个探测，取第一个能取到的。
 */
function suggestAlternativeExt(badExt, siteName) {
  const s = `${badExt ?? ''} ${siteName ?? ''}`;
  const out = [];
  const add = (p) => {
    const r = ALT_RULES[p];
    if (!r) return;
    if (r.ext === badExt) return; // 就是它自己，不重复
    out.push(r);
  };
  if (/爱奇艺|iqiyi/i.test(s)) add('爱奇艺');
  if (/优酷|youku/i.test(s)) add('优酷弹幕');
  if (/芒果|mgtv/i.test(s)) add('芒果视频');
  if (/腾讯/.test(s)) add('腾讯视频');
  if (/哔哩|bili/i.test(s)) add('哔哩视频');
  return out;
}

/** 可选：尝试用 drpy-node 包装；找不到就返回 null（不是错误）。 */
async function tryDrpyNode(filePath, ctx) {
  try {
    const drpy = await import('drpy-node');
    const factory = drpy?.createSpider || drpy?.loadSpider || drpy?.default?.createSpider;
    if (typeof factory !== 'function') {
      log('DEBUG', 'drpy-node present but no known factory export, falling back to builtin loader');
      return null;
    }
    const instance = await factory({ file: filePath, ext: ctx.ext, proxy: ctx.proxy, workDir: ctx.workDir });
    if (!instance || typeof instance !== 'object') return null;
    const spider = wrapExports({ default: instance });
    if (!spider.capabilities.length) return null;
    log('INFO', 'loaded spider through optional drpy-node wrapper');
    return spider;
  } catch (err) {
    if (err?.code === 'ERR_MODULE_NOT_FOUND' || /Cannot find package/.test(String(err?.message))) {
      log('DEBUG', 'optional drpy-node not installed, using builtin loader');
    } else {
      log('WARN', `drpy-node wrapper failed (${err?.message || err}), using builtin loader`);
    }
    return null;
  }
}

/**
 * 先直接 import；若因为模块体系不匹配而失败（.js 落在 ESM 作用域里却写了
 * `module.exports`），把源码复制成同目录下的 `.cjs` 再 import 一次。
 *
 * 这样既不需要改写源码（改写会改变行号、破坏 !!js 之类的语法），也不需要
 * 依赖 package.json 的 type 字段。
 */
async function importWithFallback(filePath) {
  try {
    return await import(pathToFileURL(filePath).href);
  } catch (err) {
    const message = String(err?.message || '');
    const looksLikeCjs = /module is not defined|exports is not defined|require is not defined/.test(message);
    const isModuleResolutionIssue = /Cannot use import statement outside a module|Unexpected token 'export'/.test(message);
    if (!looksLikeCjs && !isModuleResolutionIssue) throw err;

    const ext = path.extname(filePath).toLowerCase();
    const retryExt = looksLikeCjs ? '.cjs' : '.mjs';
    if (ext === retryExt) throw err;

    const source = await readFile(filePath, 'utf8');
    const dir = path.dirname(filePath);
    const retryPath = path.join(dir, `${path.basename(filePath, ext)}.retry${retryExt}`);
    await writeFile(retryPath, source, 'utf8');
    log('DEBUG', `retrying spider import as ${retryExt}: ${retryPath}`);
    return await import(pathToFileURL(retryPath).href);
  }
}

/**
 * 加载源。任何失败都只写 stderr 并返回空 capabilities，不抛出。
 * @param {object} config  __init.params.config
 * @param {object} ctx     {workDir, baseDir, ext, proxy}
 */
export async function loadSpider(config, ctx = {}) {
  let api = String(config?.api ?? '').trim();
  const spider = new LoadedSpider(api);
  const workDir = ctx.workDir || '';
  const baseDir = ctx.baseDir || '';

  if (!api) {
    log('ERROR', 'config.api is empty, no spider loaded');
    return spider;
  }

  // ## ext 失效时的同平台替补（必须在下载引擎**之前**决定）
  //
  // 订阅里的 `ext` 是第三方规则站上的单个文件，站长删改文件是常事。
  // 实测官源这一份里：
  //   · 白骘 | 爱奇艺 → `小艺.png` 已 404
  //   · 逆梦 | 优酷   → `优优.png` 已 404
  //   · 清欢 | 芒果   → 引擎域名 `ym.wya6.cn` DNS 都不解析了
  //
  // 界面上表现为「该源不支持 search 操作」或永远 0 条，用户完全看不出
  // 是规则文件没了。而同一订阅里往往还有同平台的规则是活的。
  //
  // ## 为什么不能等 init 之后再换引擎
  //
  // drpy 是「引擎 + 规则」两层，**换规则必须换配套引擎**（实测直接加载
  // 会 `Cannot redefine property: myValues` / `no caps`）。
  // 而在同一进程里先后 import 两套引擎会污染全局、互相打架。
  // 所以替补判定必须放在这里 —— 保证整个进程只加载**一套**引擎。
  let effectiveExt = String(ctx.ext ?? config?.ext ?? '').trim();
  if (effectiveExt && /^https?:\/\//i.test(effectiveExt)) {
    const reachable = await probeUrl(effectiveExt);
    if (!reachable) {
      const alts = suggestAlternativeExt(effectiveExt, `${config?.key ?? ''} ${config?.name ?? ''}`);
      let swapped = null;
      for (const a of alts) {
        if (await probeUrl(a.ext)) {
          swapped = a;
          break;
        }
      }
      if (swapped) {
        log(
          'WARN',
          `ext 不可达（${trunc(effectiveExt, 70)}），改用同平台替补：${trunc(swapped.ext, 70)}（配套引擎一并切换）`,
        );
        effectiveExt = swapped.ext;
        if (swapped.api && swapped.api !== api) api = swapped.api;
      } else {
        log('WARN', `ext 不可达且无可用替补（${trunc(effectiveExt, 70)}）`);
      }
    }
  }
  // 后续一律用修订后的 ext / api
  ctx = { ...ctx, ext: effectiveExt };
  config = { ...config, api };

  // 1) drpy-node 优先（可选依赖）
  const directLocal = resolveLocal(api, workDir, baseDir);
  if (directLocal) {
    const viaDrpy = await tryDrpyNode(directLocal, { ...ctx, workDir });
    if (viaDrpy) return viaDrpy;
  }

  // 2) 内置加载器：把材料整理成磁盘上的一个 ESM 文件
  let filePath = null;
  try {
    if (/^https?:\/\//i.test(api)) {
      filePath = await download(api, workDir);
    } else if (directLocal && !isInlineScript(api)) {
      filePath = directLocal;
    } else if (isInlineScript(api)) {
      filePath = await materializeInline(api, workDir);
    } else {
      log('ERROR', `spider not found: api='${api}' workDir='${workDir}' baseDir='${baseDir}'`);
      return spider;
    }
  } catch (err) {
    log('ERROR', `failed to prepare spider source: ${err?.message || err}`);
    return spider;
  }

  try {
    // ## 注入 drpy 全局函数
    //
    // drpy 脚本（`drpy2.min.js` 及其生态）**直接使用** `pdfh` / `pdfa` /
    // `pd` / `req` 这些函数，但**从不 import 它们** —— 在标准 drpy
    // 运行环境里，它们由宿主挂在 `globalThis` 上。
    // 我们的 `compat.mjs` 已经实现了这些函数，但之前只 import 了 `log`，
    // 从未注入全局。于是每个 drpy 脚本 import 后第一句
    //   `pdfh(...)` 就抛 `ReferenceError: pdfh is not defined`，
    // 表现为「加载成功但没有能力」→ 界面上站点是 dead、点开空白。
    //
    // 实测官源订阅 25 个 drpy 站点全部因此不可用。
    installDrpyGlobals();

    // ## CryptoJS 也要落到全局
    //
    // 见 installDrpyGlobals 里的说明。这里用动态 import 拿到 shim 的
    // CryptoJS 实现再挂到 globalThis —— `compat-shim.mjs` 是 ESM，
    // 只能异步取，而 `installDrpyGlobals` 是同步函数，所以放在这里做。
    //
    // 覆盖的源：脚本里直接写 `CryptoJS.MD5(...)` 却从不 import 的
    // （哔哩系「倾尽」「冷忆」，报错 `CryptoJS is not defined`）。
    if (!globalThis.CryptoJS) {
      try {
        const shim = await import(pathToFileURL(path.join(HERE, 'compat-shim.mjs')).href);
        if (shim?.CryptoJS) {
          globalThis.CryptoJS = shim.CryptoJS;
          globalThis.cryptojs = shim.CryptoJS;
        }
      } catch (e) {
        log('WARN', `CryptoJS 全局注入失败：${e?.message || e}`);
      }
    }

    const mod = await importWithFallback(filePath);
    Object.assign(spider, wrapExports(mod));
    spider.module = mod;

    // ## 必须调用 init(ext)
    //
    // drpy 是**双层架构**：
    //   - `api` 指向通用引擎（drpy2.min.js）
    //   - `ext` 指向**具体站点的规则脚本**
    //
    // 引擎里的 `init(ext)` 会下载 ext 指向的规则脚本、eval 出 `rule` 对象，
    // 之后 home/category/detail/search **全部依赖 rule**。
    //
    // 不调 init 的后果：`rule` 永远是空对象 `{}`，于是
    // `homeParse({})` 返回 `{list:[], class:[]}` —— 站点「能加载、
    // 能列出能力，但首页空白、搜索零结果」。实测官源 25 个 drpy
    // 站点就是这个症状。
    // ## `ext` 要同时接受 config 与 ctx 两处来源
    //
    // 踩过的坑：这里原本只读 `ctx.ext`，而宿主（`index.mjs` 的 `__init`）
    // 是从 **`config.ext`** 传进来的，`loadSpider(config, ctx)` 里
    // 并没有把 `config.ext` 合并进 `ctx`。
    //
    // 结果 `extVal` 恒为空串 → `init('')` 走不到下载分支 →
    // `rule` 保持 `{}`。而引擎对空 rule 是**静默容忍**的：
    // `searchParse` 里 `if (!searchObj.searchUrl) return "{}"`，
    // 上层只看到 0 条结果。实测所有 `json:` 类官源（爱奇艺等）
    // 全部因此失效，日志里只有 `ext=(empty)`。
    let extVal = String(ctx.ext ?? config?.ext ?? '').trim();
    // `init` 不在 CAPABILITIES 里（它不是内容接口），所以 wrapExports
    // 不会捕获它。直接从模块的 default 或命名导出上取。
    const tgt = (mod && typeof mod.default === 'object' && mod.default) || mod;
    const initFn = typeof tgt?.init === 'function' ? tgt.init : null;
    if (initFn) {
      try {
        // ★ 关键：init 内部是同步 req，必须临时切成同步实现 ★
        //
        // 否则 `request()` 拿到 Promise，`res.content` 恒 undefined，
        // 规则脚本 eval 不执行 → rule 空 → 搜索永远 0 条。
        useSyncReq();

        // ext 替补已在函数开头处理完（那里也换好了配套引擎），
        // 这里直接用修订后的值即可。
        await initFn.call(tgt, extVal);

        // 校验 rule 是否真的被填充：这是「加载成功但搜索为空」的分水岭
        //
        // 注意：`rule` 是引擎内部变量，通过 ES module 导出拿不到
        // （引擎用 `var rule` 声明，不 export）。所以这里只能尽力探测，
        // **探不到不代表出错** —— 实测官源「浮生 | 芒果」探测为 0，
        // 但 search/home 都能正常返回数据（规则走的是模块内部的闭包）。
        //
        // 因此这条只作为 DEBUG 参考，不下 ERROR 结论，避免误导排查。
        const ruleObj = (tgt && tgt.rule) || (mod && mod.rule) || spider?.rule;
        const ruleKeys = ruleObj && typeof ruleObj === 'object' ? Object.keys(ruleObj).length : 0;
        log(
          'DEBUG',
          `spider init done, rule 可见字段=${ruleKeys}, ext=${extVal ? extVal.slice(0, 60) : '(empty)'}`,
        );
      } catch (e) {
        // init 失败不致命：部分引擎不需要 ext（规则内嵌），
        // 继续尝试后续调用，让错误在具体方法上暴露得更准确。
        log('WARN', `spider init threw: ${e?.name || 'Error'}: ${e?.message || e}`);
      } finally {
        // ★ 不还原成异步版 ★
        //
        // 原来这里调 `useAsyncReq()`「还原快路径」，理由是业务请求在
        // async 上下文里跑。这个判断是错的 —— drpy 引擎的**所有**取数
        // 都经过同一个同步函数 `request()`：
        //
        //   ```js
        //   function request(url, obj, ocr_flag) {
        //     …
        //     let res = req(url, obj);
        //     let html = res.content || "";   // ← 同步取 .content
        //   ```
        //
        // 一旦 `req` 变回 async，`res` 是 Promise，`res.content` 恒
        // `undefined`，`html` 恒为空串。后果是：
        //   · search 发出请求后拿不到响应体 → 解析 0 条
        //   · 且**不报错**（空串是合法返回值），日志里只有一行 request:
        // 实测爱奇艺「奇珍异兽[官]」就是这样：接口 24 条数据、
        // 请求确实发出去了，界面永远是 0 条。
        //
        // 同步版 `reqSync` 用子进程阻塞取数，实测 2.6MB 响应 755ms 返回，
        // 完全可接受，所以业务阶段也保持同步。
      }
    } else if (extVal) {
      log('WARN', 'spider has no init(); ext will be ignored');
    }
  } catch (err) {
    log('ERROR', `failed to import spider ${filePath}: ${err?.name || 'Error'}: ${err?.message || err}`);
    return new LoadedSpider(api);
  }

  if (!spider.capabilities.length) {
    log('ERROR', `spider ${filePath} exports none of ${CAPABILITIES.join('/')}`);
  } else {
    log('INFO', `loaded spider ${filePath} caps=${spider.capabilities.join(',')}`);
  }
  return spider;
}

/**
 * 解析函数声明的顶层形参名。
 *
 * 为什么不能直接用 fn.length：**带默认值的形参不计入 length**。
 * 例如 `function search(key = '', page = 1)` 的 length 是 0，
 * 直接按 length 调用会变成 `search()`，参数全丢——这是极易踩的坑。
 */
function paramNames(fn) {
  const src = Function.prototype.toString.call(fn);
  const start = src.indexOf('(');
  if (start < 0) return [];
  let depth = 0;
  let end = -1;
  for (let i = start; i < src.length; i += 1) {
    const ch = src[i];
    if (ch === '(' || ch === '[' || ch === '{') depth += 1;
    else if (ch === ')' || ch === ']' || ch === '}') {
      depth -= 1;
      if (depth === 0) { end = i; break; }
    }
  }
  if (end < 0) return [];
  const inner = src.slice(start + 1, end).trim();
  if (!inner) return [];

  const parts = [];
  let buf = '';
  depth = 0;
  for (const ch of inner) {
    if (ch === '(' || ch === '[' || ch === '{') depth += 1;
    else if (ch === ')' || ch === ']' || ch === '}') depth -= 1;
    if (ch === ',' && depth === 0) { parts.push(buf); buf = ''; } else buf += ch;
  }
  parts.push(buf);

  return parts.map((raw) => {
    const cleaned = raw.trim().replace(/^\.\.\./, '');
    const name = cleaned.split('=')[0].trim();
    return /^[\w$]+$/.test(name) ? name : '';
  });
}

/**
 * 自适应调用：与 python 宿主同一套规则 —— 单形参且名字像 params/p/opt 时传整个 params，
 * 否则按**形参名**映射（`(key,page,quick)` 与引擎的 `(wd,quick,pg)` 顺序不同）。
 * 结果统一 await。
 *
 * ## 为什么必须按形参名而不是按位置
 *
 * drpy2 引擎里 `search` 的签名是 **`search(wd, quick, pg)`** ——
 * 注意 `quick` 在 `page` **前面**。而 TVBox 的通用调用约定是
 * `(key, page, quick)`。按位置传参的后果是：
 *
 *   · 第 2 个实参 `page`(=1) 落到引擎的 `quick` → 搜索被当成「快速搜索」
 *   · 第 3 个实参 `quick`(=true) 落到引擎的 `pg` → **页码变成 true**
 *
 * 这一步静默出错，后面全盘受影响：B站那类要拼签名 URL 的源会把
 * `page=true` 直接拼进 query 参与签名，服务端返回空结果；
 * 界面上表现为「源加载正常、请求也发出去了，就是 0 条」。
 *
 * 实测日志证据：`https://api.bilibili.com/x/web-interface/nav?keyword=…&page=true`。
 *
 * 所以这里优先按**形参名**做映射，认不出来才退回位置传参。
 */
export async function invoke(spider, method, args, paramsDict) {
  const fn = spider.funcs?.[method];
  if (typeof fn !== 'function') throw Object.assign(new Error('unsupported'), { code: 'UNSUPPORTED' });

  const self = spider.receivers?.[method];
  const call = (...a) => (self === undefined ? fn(...a) : fn.call(self, ...a));

  const names = paramNames(fn);
  const arity = names.length;
  const isRest = /\.\.\./.test(Function.prototype.toString.call(fn).slice(0, 200));
  let result;
  if (arity === 0 && !isRest) {
    result = call();
  } else if (arity === 1 && /^(params|p|opt|ctx|options)$/i.test(names[0])) {
    result = call(paramsDict);
  } else if (isRest) {
    result = call(...args);
  } else {
    // 按形参名取值；名字对不上时用位置兜底
    const byName = names.map((n, i) => {
      switch (n) {
        case 'key': case 'wd': case 'word': case 'keyword': case 'kw':
          return paramsDict.key ?? args[0];
        case 'page': case 'pg': case 'pageno': case 'p':
          return paramsDict.page ?? args[1];
        case 'quick': case 'f':
          return paramsDict.quick ?? args[2];
        case 'flag':
          return paramsDict.flag ?? args[0];
        case 'ids': {
          // TVBox 经典 detailContent(ids) 要的是 id 列表；
          // FongMi JS 的 detail(id) 形参名是 id（不走这里）。
          const base = paramsDict.id ?? paramsDict.vid ?? args[0] ?? '';
          return Array.isArray(base) ? base : [base];
        }
        case 'id': case 'vid':
          return paramsDict.id ?? paramsDict.flag ?? args[0];
        case 'vipflags': case 'vipFlags': case 'vip_flags':
          return args[2] ?? [];
        default:
          return args[i];
      }
    });
    result = call(...byName);
  }
  return await result;
}

const loader = { loadSpider, invoke, LoadedSpider, CAPABILITIES };
export default loader;
