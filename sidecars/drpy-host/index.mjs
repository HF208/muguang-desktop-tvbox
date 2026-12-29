// [mediahub-host] drpy/Node 源执行器入口：stdin/stdout NDJSON 协议、方法派发、超时看门狗、__shutdown 优雅退出。

// 与 python-host / java-host 逐字一致的行为约定：
//   - stdout 每行一个 JSON 响应，绝无其他内容；所有日志走 stderr
//   - 单请求异常不杀进程（try/catch + uncaughtException + unhandledRejection 兜底）
//   - 每请求 timeoutMs 到点回 TIMEOUT 并放弃该 Promise，继续服务下一行

import './doh-bootstrap.cjs';
import readline from 'node:readline';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadSpider, invoke } from './loader.mjs';
import { log, setProxy, setDefaultTimeout } from './compat.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const VERSION = '1.0.0';
const KIND = 'drpy';
const DEFAULT_TIMEOUT_MS = 8000;

const ERROR_CODES = new Set([
  'NOT_INIT', 'BAD_PARAMS', 'SPIDER_THROW', 'NOT_FOUND',
  'UNSUPPORTED', 'TIMEOUT', 'CANCELLED',
]);

// ## console 重定向：脚本的任何 console.* 都不许写 stdout
//
// stdout 是 NDJSON 协议通道，多一行都会被 Rust 侧当成「非 JSON 行」丢弃并告警；
// 而 drpy2.min.js 及第三方规则脚本会直接 `console.log(...)`（打源码、
// 打 request URL、打解析过程），默认 Node 把 log/info/warn 写进 stdout，
// 把协议流搅乱。这里统一转到 stderr，协议流保持纯净。
function _writeStderr(parts) {
  try {
    process.stderr.write(`[js-console] ${parts.map((p) => _fmt(p)).join(' ')}\n`);
  } catch {
    /* stderr 写入失败不致命 */
  }
}
function _fmt(v) {
  if (typeof v === 'string') return v;
  if (v instanceof Error) return v?.stack || String(v);
  try {
    return JSON.stringify(v);
  } catch {
    return String(v);
  }
}
for (const m of ['log', 'info', 'warn', 'debug']) {
  console[m] = (...parts) => _writeStderr(parts);
}
console.error = (...parts) => _writeStderr(parts);

// ---------------------------------------------------------------------------
// stdout：唯一写协议的地方
// ---------------------------------------------------------------------------

function writeLine(payload) {
  try {
    process.stdout.write(`${JSON.stringify(payload)}\n`);
  } catch (err) {
    log('ERROR', `stdout write failed: ${err?.message || err}`);
  }
}

function ok(id, result) {
  writeLine({ id, ok: true, result });
}

function fail(id, code, message, detail) {
  const error = { code: ERROR_CODES.has(code) ? code : 'SPIDER_THROW', message: String(message ?? '') };
  if (detail) error.detail = String(detail);
  writeLine({ id: id ?? null, ok: false, error });
}

/**
 * 安全序列化：遇到循环引用/超长内容也不炸。
 *
 * `__raw` 调试通道要把源的原始返回发回来，源对象里可能有
 * 循环引用（`this` 指回父对象），直接 JSON.stringify 会抛错。
 */
function safeJson(v) {
  try {
    const s = JSON.stringify(v);
    if (s === undefined) return String(v);
    // 详情页可能带几百集，限制长度避免刷屏
    return s.length > 20000 ? `${s.slice(0, 20000)}…(truncated)` : s;
  } catch {
    const keys = v && typeof v === 'object' ? Object.keys(v) : [];
    return `[unserializable: ${keys.join(',')}]`;
  }
}

// ---------------------------------------------------------------------------
// 归一化（与 python/java 宿主同名同义）
// ---------------------------------------------------------------------------

function asStr(v) {
  if (v === null || v === undefined) return '';
  if (typeof v === 'string') return v;
  if (typeof v === 'boolean') return v ? '1' : '0';
  if (typeof v === 'number') return Number.isInteger(v) ? String(v) : String(v);
  return String(v);
}

function asInt(v, fallback = 0) {
  if (v === null || v === undefined || v === '') return fallback;
  const n = Number.parseInt(String(v).trim(), 10);
  return Number.isFinite(n) ? n : fallback;
}

/**
 * 把 drpy 常见形态「JSON 字符串」还原成对象。
 *
 * ## 为什么到处都要这一步
 *
 * drpy 引擎（`drpy2.min.js`）的 search / detail / play 在内部是用
 * `JSON.stringify` 拼结果的，返回给宿主时**常常已经是字符串**：
 *
 *   '{"page":1,"total":100,"list":[...]}'
 *
 * 宿主如果只判断 `typeof raw === 'object'`，就会把这些**完全正常的
 * 结果**当成「源没返回数据」，界面上表现为「搜索 0 条」「详情页打不开」。
 *
 * 实测官源「冉青 | 腾讯」：搜索能出 43 条，但点开详情一直失败，
 * 原因就是 detail 返回的是字符串而没被解析。
 *
 * 解析不出来就原样返回，交给调用方按「源报错」处理。
 */
function maybeParseJson(v) {
  if (typeof v !== 'string') return v;
  const t = v.trim();
  if (!t.startsWith('{') && !t.startsWith('[')) return v;
  try {
    return JSON.parse(t);
  } catch {
    return v;
  }
}

/**
 * 把源返回的东西压缩成一小段可读文本，用于错误信息。
 *
 * 之前 detail 失败只报「returned nothing」，既不知道是源真的没这条、
 * 还是宿主没解析出来，排查全靠猜。带上实际内容就能一眼分辨。
 */
function describeRaw(raw) {
  if (raw === null || raw === undefined) return '(null)';
  if (typeof raw === 'string') {
    return raw.length > 160 ? `${JSON.stringify(raw.slice(0, 160))}…` : JSON.stringify(raw);
  }
  if (typeof raw === 'object') {
    const keys = Object.keys(raw);
    const s = JSON.stringify(raw);
    return s.length > 160 ? `{${keys.join(',')}}…` : s;
  }
  return String(raw);
}

function normItem(raw) {
  if (!raw || typeof raw !== 'object') return null;
  const item = {
    id: asStr(raw.id ?? raw.vod_id),
    name: asStr(raw.name ?? raw.vod_name),
  };
  if (!item.id || !item.name) return null;
  for (const [key, alt] of [['pic', 'vod_pic'], ['remarks', 'vod_remarks'], ['year', 'vod_year']]) {
    const val = asStr(raw[key] ?? raw[alt]);
    if (val) item[key] = val;
  }
  return item;
}

function normItems(list) {
  return (Array.isArray(list) ? list : []).map(normItem).filter(Boolean);
}

function normEpisodes(list) {
  const out = [];
  (Array.isArray(list) ? list : []).forEach((raw, i) => {
    let name = '';
    let url = '';
    let src = '';
    if (Array.isArray(raw) && raw.length >= 2) {
      [name, url] = [asStr(raw[0]), asStr(raw[1])];
      if (raw.length >= 3) src = asStr(raw[2]);
    } else if (raw && typeof raw === 'object') {
      [name, url] = [asStr(raw.name), asStr(raw.url)];
      // 线路名：不同源用不同字段
      for (const k of ['source', 'group', 'from', 'play_from']) {
        const v = asStr(raw[k]);
        if (v) { src = v; break; }
      }
    }
    if (!url) return;
    const item = { name: name || `第${i + 1}集`, url };
    // 有线路名才写：省得前端把空串当成一条「空线路」
    if (src) item.source = src;
    out.push(item);
  });
  return out;
}

/**
 * 源详情 → 宿主标准结构。
 *
 * ## 必须兼容 TVBox 的 `vod_*` 字段名
 *
 * TVBox 生态（含所有 drpy 源）用的是 `vod_id` / `vod_name` / `vod_pic` /
 * `vod_play_from` / `vod_play_url` 这套命名，只有少数源直接用 `name`。
 *
 * 原来这里只读 `raw.name`，于是**字段齐全的详情被判定为「无数据」**：
 * 实测官源「冉青 | 腾讯」点开详情报
 * `detail 未返回有效数据（源返回：{vod_id,vod_url,vod_name,...}）`
 * —— 数据明明在，只是名字对不上。
 *
 * ## 播放列表要拆双段
 *
 * `vod_play_from` 是线路名（`$$$` 分隔），`vod_play_url` 是对应剧集
 * （`$$$` 分隔线路，`#` 分隔集，`$` 分隔「集名$地址」）。
 * 两段都解析出来，播放页才能显示正确的线路名和集名。
 */
function normDetail(raw) {
  if (!raw || typeof raw !== 'object') return null;

  // 字段名兼容：优先 TVBox 的 vod_*，退回简短名
  const pick = (...keys) => {
    for (const k of keys) {
      const v = raw[k];
      if (v !== null && v !== undefined && v !== '') return asStr(v);
    }
    return '';
  };

  const name = pick('vod_name', 'name', 'title');
  // 名称是详情页的必备项；没有它就是真的没数据
  if (!name) return null;

  const detail = {
    id: pick('vod_id', 'id'),
    name,
    episodes: normEpisodes(raw.episodes),
  };

  for (const [key, alts] of [
    ['pic', ['vod_pic', 'pic', 'picUrl']],
    ['year', ['vod_year', 'year']],
    ['area', ['vod_area', 'area']],
    ['cate', ['type_name', 'vod_class', 'cate', 'type']],
    ['remarks', ['vod_remarks', 'remarks', 'note']],
    ['content', ['vod_content', 'content', 'desc', 'blurb']],
    ['director', ['vod_director', 'director']],
    ['actors', ['vod_actor', 'actors', 'actor']],
  ]) {
    const val = pick(...alts);
    if (val) detail[key] = val;
  }

  // 播放列表：raw.episodes 已存在就不覆盖
  if (!detail.episodes || !detail.episodes.length) {
    const froms = pick('vod_play_from', 'play_from');
    const urls = pick('vod_play_url', 'play_url');
    if (urls) {
      detail.episodes = parsePlayList(froms, urls);
    }
  }

  return detail;
}

/**
 * 解析 TVBox 的「线路 + 剧集」双段格式，输出**扁平**剧集数组。
 *
 * ```text
 * from: 线路A$$$线路B
 * url : 第1集$a.m3u8#第2集$b.m3u8$$$第1集$c.m3u8
 * ```
 *
 * ## 为什么输出扁平结构而不是按线路分组
 *
 * 宿主与 Rust 侧的契约是**扁平**的：
 *
 *   ```js
 *   episodes: [{ name, url, source }]
 *   ```
 *
 * `source` 承载线路名（`正片` / `预告` / `其他`），Rust 的
 * `parse_episode_array` 就是按 `source` / `group` / `from` 取线路名的
 * （见 process.rs 里「线路名必须保留」那段注释）。
 *
 * 一开始我返回的是嵌套结构 `[{name, episodes:[...]}]`，与契约不符，
 * Rust 侧解析不出集数 —— 详情页就表现为「有详情、但没有播放源和选集」。
 */
function parsePlayList(froms, urls) {
  const lines = String(urls).split('$$$');
  const names = String(froms || '')
    .split('$$$')
    .map((s) => s.trim());

  const out = [];
  lines.forEach((line, li) => {
    const source = names[li] || `线路${li + 1}`;
    String(line)
      .split('#')
      .forEach((seg) => {
        const t = seg.trim();
        if (!t) return;
        // 「集名$地址」；没有 `$` 时整段就是地址
        const i = t.indexOf('$');
        const epName = i >= 0 ? t.slice(0, i).trim() : '';
        const epUrl = i >= 0 ? t.slice(i + 1).trim() : t;
        if (!epUrl) return;
        out.push({
          name: epName || `第${out.length + 1}集`,
          url: epUrl,
          source,
        });
      });
  });
  return out;
}

function normPlayUrls(list, parseHint = null) {
  const out = [];
  (Array.isArray(list) ? list : []).forEach((raw, i) => {
    if (!raw || typeof raw !== 'object') return;
    const url = asStr(raw.url);
    if (!url) return;
    const headers = {};
    if (raw.headers && typeof raw.headers === 'object') {
      for (const [k, v] of Object.entries(raw.headers)) headers[k] = asStr(v);
    }
    // parse 优先用条目自己的；单对象形态下取外层给的
    let parse = asInt(raw.parse ?? parseHint, 0);
    if (![0, 1, 2].includes(parse)) parse = 0;
    out.push({ name: asStr(raw.name) || `线路${i + 1}`, url, headers, parse });
  });
  return out;
}

// ---------------------------------------------------------------------------
// 宿主
// ---------------------------------------------------------------------------

class Host {
  constructor() {
    this.spider = null;
    this.initialised = false;
    this.timeoutMs = DEFAULT_TIMEOUT_MS;
    this.startedAt = Date.now();
  }

  async init(params) {
    const config = params?.config;
    if (!config || typeof config !== 'object' || Array.isArray(config)) {
      throw Object.assign(new Error('params.config must be an object'), { code: 'BAD_PARAMS' });
    }
    this.timeoutMs = asInt(params.timeoutMs, DEFAULT_TIMEOUT_MS) || DEFAULT_TIMEOUT_MS;
    if (this.timeoutMs <= 0) this.timeoutMs = DEFAULT_TIMEOUT_MS;
    const workDir = asStr(params.workDir);
    const proxy = asStr(params.proxy);
    // ## 环境变量注入（winbox/TVBox 的通行做法）
    //
    // drpy 源的取流逻辑大量依赖**片段变量**，通过
    // `getItem(k, v)` → `local.get(RKEY, k)` 读取。最典型的是哔哩：
    //
    //   ```js
    //   const RULE_CK = "cookie";
    //   let cookie = getItem(RULE_CK, "");     // ← 读 local[RKEY].cookie
    //   obj.headers["Cookie"] = cookie;
    //   ```
    //
    // 也就是说：**只要在加载源之前把这些变量预置进 local 存储，
    // 源自己就会带着 Cookie 去取流** —— 这样拿到的是会员完整正片，
    // 而不是几十秒的试看片段。
    //
    // 我们自己去调官方接口做不到这件事（接口对匿名用户只给试看），
    // 所以必须让源带着身份去请求。这就是 winbox 的做法。
    //
    // `params.env` 形如 `{ "drpy_bili": { "cookie": "SESSDATA=…" } }`，
    // 外层键是 RKEY（`drpy_` + 源标题），内层是变量名到值的映射。
    const env = params.env && typeof params.env === 'object' && !Array.isArray(params.env)
      ? params.env
      : null;
    if (env && globalThis.local) {
      for (const [ns, vars] of Object.entries(env)) {
        if (!vars || typeof vars !== 'object') continue;
        for (const [k, v] of Object.entries(vars)) {
          if (v == null || v === '') continue;
          try {
            globalThis.local.set(ns, k, String(v));
          } catch {
            /* 单个变量写不进去不影响其它 */
          }
        }
        log('INFO', `__init 注入变量 ${ns}: ${Object.keys(vars).join(',')}`);
      }
    }

    setProxy(proxy);
    setDefaultTimeout(this.timeoutMs);
    this.startedAt = Date.now();

    log('INFO', `__init key=${asStr(config.key)} type=${asStr(config.type)} api=${asStr(config.api)} timeoutMs=${this.timeoutMs}`);
    this.spider = await loadSpider(config, { workDir, ext: asStr(config.ext), proxy, baseDir: HERE });
    this.initialised = true;
    const capabilities = [...(this.spider?.capabilities || [])];
    if (!capabilities.length) log('ERROR', 'spider loaded with no capabilities, all methods will answer UNSUPPORTED');
    return { kind: KIND, version: VERSION, capabilities };
  }

  /**
   * 取 spider 实例。
   *
   * checkCaps=false 用于 home / category：这两个操作会用「尝试多个函数名」
   * 的策略（homeContent / home / homeVideoContent），源头声明的 capabilities
   * 里常不包含它们，直接用 capabilities 拦截会把本来能用的源判死。
   */
  requireSpider(method, checkCaps = true) {
    if (!this.initialised || !this.spider) {
      throw Object.assign(new Error('spider not initialised, send __init first'), { code: 'NOT_INIT' });
    }
    if (checkCaps && !this.spider.capabilities.includes(method)) {
      // ## 报错要带上「实际有哪些能力」
      //
      // 只说「不支持 search」无法区分两种情况：
      //   a) 脚本根本没加载成功（capabilities 空集）
      //   b) 加载了，但这个源确实没实现 search
      // 两者处置完全不同（a 要修加载，b 是源本身如此）。
      // 把实际能力列出来，一眼就能分辨。
      const have = this.spider.capabilities.length
        ? this.spider.capabilities.join(',')
        : '(空 —— 脚本未加载成功)';
      throw Object.assign(
        new Error(`该源不支持 ${method}（该源实际提供：${have}）`),
        { code: 'UNSUPPORTED' },
      );
    }
    return this.spider;
  }

  /**
   * 直接调源方法并返回**原始**结果（不经过任何字段映射）。
   *
   * 仅供 `__raw` 调试通道使用，用于排查「播放源/选集缺失」这类
   * 需要看到源真实字段的问题。
   */
  async invokeRaw(name, args) {
    const spider = this.requireSpider(name, false);
    return invoke(spider, name, args, {});
  }

  async search(params) {
    const spider = this.requireSpider('search');
    if ('key' in params && typeof params.key !== 'string') {
      throw Object.assign(new Error('params.key must be a string'), { code: 'BAD_PARAMS' });
    }
    const key = asStr(params.key);
    let page = asInt(params.page, 1);
    if (page < 1) page = 1;
    const quick = Boolean(params.quick);

    const raw0 = await invoke(spider, 'search', [key, page, quick], { key, page, quick, wd: key });

    // drpy 引擎常把结果序列化成 JSON 字符串返回（详见 maybeParseJson 注释）。
    // 不还原就会把**成功的搜索结果**误判成「源返回了字符串」→ 界面 0 条。
    const raw = maybeParseJson(raw0);

    let rawItems;
    let outPage = page;
    let hasNext = false;
    if (Array.isArray(raw)) {
      rawItems = raw;
    } else if (raw && typeof raw === 'object') {
      rawItems = raw.items ?? raw.list ?? [];
      outPage = asInt(raw.page, page) || page;
      // drpy 用 pagecount/total 表达翻页，hasNext 优先看 pagecount
      const pageCount = asInt(raw.pagecount ?? raw.pageCount, 0);
      hasNext = pageCount ? outPage < pageCount : Boolean(raw.hasNext);
    } else if (raw === null || raw === undefined) {
      rawItems = [];
    } else if (typeof raw === 'string') {
      // 走到这里说明字符串解析不出结构化结果 —— 是引擎自己报的错
      // （"{}" = 规则没加载好 / 搜索链接为空；或「系统安全验证」之类）
      const shown = raw.length > 200 ? `${raw.slice(0, 200)}…` : raw;
      throw Object.assign(
        new Error(`源返回了字符串而非结果列表：${shown || '(空字符串)'}`),
        { code: 'SOURCE_RETURNED_STRING', raw },
      );
    } else {
      throw new Error(`search returned unsupported type: ${typeof raw}`);
    }
    return { items: normItems(rawItems), page: outPage, hasNext };
  }

  async detail(params) {
    const spider = this.requireSpider('detail');
    const id = asStr(params.id);
    if (!id) throw Object.assign(new Error('params.id is required'), { code: 'BAD_PARAMS' });

    let raw = await invoke(spider, 'detail', [id], { id, vid: id });
    // drpy 引擎常把结果序列化成 JSON 字符串返回，先尝试还原（见 search 里的说明）
    raw = maybeParseJson(raw);
    if (raw && typeof raw === 'object' && raw.detail && typeof raw.detail === 'object') raw = raw.detail;
    if (raw && typeof raw === 'object' && Array.isArray(raw.list) && raw.list.length) raw = raw.list[0];
    const detail = normDetail(raw);
    if (!detail) {
      // 把源实际返回的内容带上，否则只看到「nothing」完全没法判断
      // 是「源真的没这条」还是「解析器没认出来」。
      const shown = describeRaw(raw);
      throw Object.assign(
        new Error(`detail 未返回有效数据（源返回：${shown}）`),
        { code: 'NOT_FOUND', detail: id },
      );
    }
    if (!detail.id) detail.id = id;
    return { detail };
  }

  async play(params) {
    const spider = this.requireSpider('play');
    const flag = asStr(params.flag);
    if (!flag) throw Object.assign(new Error('params.flag is required'), { code: 'BAD_PARAMS' });
    const id = asStr(params.id);

    let raw = await invoke(spider, 'play', [flag, id, []], { flag, id, vipFlags: [], url: flag, playUrl: flag });
    raw = maybeParseJson(raw);

    // ## 三种返回形态都要认
    //
    // 1) `[{url, name, parse, headers}]`  —— 部分源直接把线路列成数组
    // 2) `{urls: [...]}`                —— 宿主约定形态
    // 3) `{parse, url, jx, danmaku}`    —— **TVBox 标准单对象**（官源就是这个）
    //
    // 第 3 种是最常见的一种，之前完全没处理：官源的 `play` 返回
    //   {parse:1, url:"https://v.qq.com/x/cover/…/xxx.html", jx:{...}}
    // 宿主只找 `raw.urls`，拿到 undefined → 判定「没有可用地址」→
    // 用户点集直接弹「拿不到播放地址」。
    let list = null;
    let jx = null;
    let parseHint = null;
    if (Array.isArray(raw)) {
      list = raw;
    } else if (raw && typeof raw === 'object') {
      if (Array.isArray(raw.urls)) {
        list = raw.urls;
      } else if (raw.url) {
        // TVBox 单对象：本身就是一条播放地址
        list = [raw];
        // `parse`：0=直链、1=需嗅探网页、2=需 WebView 解析
        parseHint = asInt(raw.parse, 0);
        // `jx`：解析接口指示。三种取值
        //   · 数字 N      → 用订阅 `parses[N]`（1 起数，TVBox 习惯）
        //   · 字符串     → 直接用这个地址当解析服务
        //   · 0 / 空     → 不需要解析
        //
        // 官源（腾讯视频[官]）的 lazy 规则给的是
        //   {parse: 0, url: "https://v.qq.com/x/cover/…", jx: 1}
        // 注意 **parse 是 0**：在 TVBox 里 0 表示「地址本身有效」，
        // 但 `jx: 1` 同时存在时，真正语义是「用第 1 个解析接口播这个网页」。
        // 只看 parse 会把它当直链直接交给播放器 → 打不开。
        jx = raw.jx ?? null;
      }
    }

    const urls = normPlayUrls(list, parseHint);

    // ## jx 存在时把地址标成「需解析」
    //
    // 播放页看到 `parse != 0` 才会走解析接口（控制条上的「解析」面板）。
    // 官源的 url 是**网页地址**，必须经解析服务转成 m3u8/mp4 才能播。
    // 这里不改 url 本身（那是拼解析接口用的入参），只把标记打上。
    if (jx !== null && jx !== 0 && jx !== '' && jx !== false) {
      for (const u of urls) {
        if (u.parse === 0) u.parse = 1;
      }
    }

    if (!urls.length) {
      throw Object.assign(
        new Error(`play 未返回可播放地址（源返回：${describeRaw(raw)}）`),
        { code: 'NOT_FOUND', detail: flag },
      );
    }
    // jx 一起带回去：前端要靠它挑选/拼解析接口
    return { urls, jx };
  }

  /**
   * 首页内容（homeContent）。
   *
   * 直接返回源原始结构（含 `list`），不要包一层 —— Rust 侧
   * `site_home` 按 `raw.get("list")` 解析。
   *
   * drpy 源的入口函数名不统一，按顺序尝试取第一个有内容的。
   */
  async home() {
    const spider = this.requireSpider('home', false);
    let out = null;
    try {
      const raw = await invoke(spider, 'home', [], {});
      if (Array.isArray(raw)) out = { list: normItems(raw) };
      else if (raw && typeof raw === 'object') out = { ...raw, list: Array.isArray(raw.list) ? normItems(raw.list) : [] };
    } catch (err) {
      log('WARN', `home 调用失败：${err?.message || err}`);
    }
    if (out && out.list.length) return out;

    // 经典 TVBox JS 源常把「分类」放在 homeContent、把「首页视频」放在
    // homeVideoContent/homeVod。规范绑定只会选到其中一个，这里补一次合并，
    // 与 Python 宿主行为对齐（否则界面只有分类、首页空）。
    const targets = [spider.module?.default, spider.module].filter(Boolean);
    for (const name of ['homeVideoContent', 'homeVideos', 'homeVod']) {
      let fn = null;
      let recv = null;
      for (const t of targets) {
        if (typeof t?.[name] === 'function') {
          fn = t[name];
          recv = t;
          break;
        }
      }
      if (!fn || spider.funcs.home === fn) continue;
      try {
        const raw = await invoke({ funcs: { [name]: fn }, receivers: { [name]: recv } }, name, [], {});
        const list = Array.isArray(raw) ? raw : Array.isArray(raw?.list) ? raw.list : [];
        if (list.length) {
          out = { ...(out && typeof out === 'object' ? out : {}), list: normItems(list) };
          log('INFO', `home: ${name} filled ${list.length} items`);
          return out;
        }
      } catch (err) {
        log('DEBUG', `${name} failed: ${err?.message || err}`);
      }
    }
    return out || { list: [] };
  }

  /**
   * 分类内容（categoryContent）。
   * 签名：`categoryContent(tid, pg, filter, extend)`。
   */
  async category(params) {
    const spider = this.requireSpider('category', false);
    const tid = asStr(params.tid);
    const page = asInt(params.page, 1) || 1;
    const filter = !!params.filter;
    const extend = params.extend && typeof params.extend === 'object' ? params.extend : {};

    for (const name of ['categoryContent', 'category']) {
      let raw;
      try {
        raw = await invoke(spider, name, [tid, page, filter, extend], { tid, page });
      } catch {
        continue;
      }
      if (!raw) continue;
      if (Array.isArray(raw)) return { list: normItems(raw), page };
      if (typeof raw === 'object') {
        if (Array.isArray(raw.list)) {
          return { ...raw, list: normItems(raw.list) };
        }
        return raw;
      }
    }
    return { list: [], page };
  }

  /** 统一出口：负责把异步异常映射成协议错误，并施加超时。 */
  async handle(req) {
    if (!req || typeof req !== 'object' || Array.isArray(req)) {
      fail(null, 'BAD_PARAMS', 'request must be a JSON object', '');
      return true;
    }
    const { id, method } = req;
    const params = req.params && typeof req.params === 'object' && !Array.isArray(req.params) ? req.params : {};

    if (typeof method !== 'string' || !method) {
      if (id === undefined || id === null) {
        log('WARN', 'dropping notification without method');
        return true;
      }
      fail(id, 'BAD_PARAMS', 'request.method must be a string', '');
      return true;
    }

    // 通知（无 id）：不写响应
    if (id === undefined || id === null) {
      if (method === '__shutdown') {
        log('INFO', 'received __shutdown, exiting');
        return false;
      }
      log('WARN', `ignoring unsupported notification: ${method}`);
      return true;
    }

    if (method === '__shutdown') {
      log('INFO', 'received __shutdown (with id), exiting without response');
      return false;
    }

    if (method === '__ping') {
      ok(id, { ts: Date.now(), uptimeMs: Date.now() - this.startedAt });
      return true;
    }

    if (method === '__init') {
      try {
        ok(id, await this.init(params));
      } catch (err) {
        fail(id, err?.code || 'SPIDER_THROW', err?.message || String(err), err?.code === 'BAD_PARAMS' ? '__init' : (err?.name || 'Error'));
      }
      return true;
    }

    // ## 调试用：拿源**未经加工**的返回
    //
    // 排查「详情页没播放源 / 没选集」这类问题时，必须先看到源到底返回了
    // 哪些字段（`vod_play_url` 有没有、是什么格式）。经过 normDetail
    // 之后就看不到了，只能靠猜。
    //
    // `params.method` 指定要调的源方法，`params.args` 传参数。
    // 只在本地调试时用，不影响正常协议。
    if (method === '__raw') {
      try {
        const m = String(params.method || 'detail');
        const args = Array.isArray(params.args) ? params.args : [];
        const raw = await this.withTimeout(this.invokeRaw(m, args), m, id);
        ok(id, { raw: typeof raw === 'string' ? raw : safeJson(raw) });
      } catch (err) {
        fail(id, err?.code || 'SPIDER_THROW', err?.message || String(err), err?.name || 'Error');
      }
      return true;
    }

    // home / category：py 与 drpy 源的首页和分类才是内容入口，
    // 只放行 search 会让点播页一直空。
    if (!['search', 'detail', 'play', 'home', 'category'].includes(method)) {
      fail(id, 'UNSUPPORTED', `unknown method: ${method}`, method);
      return true;
    }

    const work = this[method](params);
    try {
      ok(id, await this.withTimeout(work, method, id));
    } catch (err) {
      if (err?.code === 'TIMEOUT') {
        fail(id, 'TIMEOUT', err.message, `${method} worker abandoned`);
      } else if (ERROR_CODES.has(err?.code)) {
        fail(id, err.code, err.message, err.detail || method);
      } else if (/cancel/i.test(err?.name || '') || /cancel/i.test(err?.message || '')) {
        fail(id, 'CANCELLED', err?.message || 'cancelled', method);
      } else {
        log('ERROR', `${method} failed: ${err?.stack || err?.message || err}`);
        fail(id, 'SPIDER_THROW', err?.message || String(err), err?.name || 'Error');
      }
    }
    return true;
  }

  /** Promise.race 版看门狗：超时后原 Promise 仍在后台跑，但结果被丢弃。 */
  withTimeout(promise, method, id) {
    let timer = null;
    const timeout = new Promise((_, reject) => {
      timer = setTimeout(() => {
        const err = new Error(`request exceeded ${this.timeoutMs}ms`);
        err.code = 'TIMEOUT';
        log('ERROR', `${method} (id=${id}) exceeded ${this.timeoutMs}ms, abandoning worker`);
        reject(err);
      }, this.timeoutMs);
    });
    // 避免被放弃的 promise 触发 unhandledRejection
    promise.catch(() => {});
    return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
  }
}

// ---------------------------------------------------------------------------
// 主循环
// ---------------------------------------------------------------------------

function main() {
  const host = new Host();
  // 串行化：一条请求处理完再处理下一条，保证响应顺序与请求顺序一致（超时除外）
  let chain = Promise.resolve();
  let closing = false;

  process.on('uncaughtException', (err) => {
    log('ERROR', `uncaughtException (host stays alive): ${err?.stack || err}`);
  });
  process.on('unhandledRejection', (reason) => {
    log('ERROR', `unhandledRejection (host stays alive): ${reason?.stack || reason}`);
  });

  const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });

  rl.on('line', (line) => {
    const text = line.replace(/^\uFEFF/, '').trim();
    if (!text) return;

    let request;
    let parseError = null;
    try {
      request = JSON.parse(text);
    } catch (err) {
      parseError = err;
    }

    // 一律入队，保证响应顺序与请求顺序一致（含解析失败的那一行）
    chain = chain.then(async () => {
      if (closing) return;
      if (parseError) {
        log('ERROR', `invalid JSON on stdin: ${parseError.message}`);
        fail(null, 'BAD_PARAMS', 'invalid JSON on stdin', String(parseError.message).slice(0, 200));
        return;
      }
      try {
        const keepRunning = await host.handle(request);
        if (!keepRunning) {
          closing = true;
          rl.close();
          process.exitCode = 0;
        }
      } catch (err) {
        // 最后一道防线
        log('ERROR', `fatal-ish error while handling request: ${err?.stack || err}`);
      }
    });
  });

  rl.on('close', () => {
    // 等队列清空再退出，避免丢失最后一条响应
    chain.then(() => {
      log('INFO', 'stdin closed, exiting');
      process.exit(0);
    }, () => process.exit(0));
  });

  log('INFO', `drpy host ${VERSION} ready (pid=${process.pid}) node=${process.version}`);
}

main();
