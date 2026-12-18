// [mediahub-host] 示例 drpy 源：完全离线，导出 search/detail/play 三个 async 函数。

// 结构与 python-host/spiders/demo_py.py 对齐：同样走一遍 compat 的选择器解析链路，
// 这样 demo 不只验证协议，也验证 pdfa/pdfh 的实现是否正确。

import { pdfa, pdfh, joinUrl } from '../compat.mjs';

const BASE = 'https://example.invalid';
const HEADERS = {
  'User-Agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) MediaHub/1.0',
  Referer: `${BASE}/`,
};

const CATALOG = [
  {
    id: `${BASE}/detail/demo-1`,
    name: '庆余年 第一季',
    pic: `${BASE}/poster/demo-1.jpg`,
    remarks: '全 46 集',
    year: '2019',
    area: '中国大陆',
    cate: '剧情/古装',
    content: '少年范闲身世成谜，自幼由范建抚养长大……',
    director: '孙皓',
    actors: '张若昀,李沁,陈道明',
    episodes: [
      { name: '第 1 集', url: `${BASE}/play/demo-1/1.m3u8` },
      { name: '第 2 集', url: `${BASE}/play/demo-1/2.m3u8` },
    ],
  },
  {
    id: `${BASE}/detail/demo-2`,
    name: '庆余年 第二季',
    pic: `${BASE}/poster/demo-2.jpg`,
    remarks: '更新至第 36 集',
    year: '2024',
    area: '中国大陆',
    cate: '剧情/古装',
    content: '范闲回到南庆京都，风波再起……',
    director: '孙皓',
    actors: '张若昀,李沁,陈道明',
    episodes: [
      { name: '第 1 集', url: `${BASE}/play/demo-2/1.m3u8` },
      { name: '第 2 集', url: `${BASE}/play/demo-2/2.m3u8` },
    ],
  },
];

// 真源里这段来自 req()；离线时内嵌，但解析代码仍会被真实执行
const LIST_HTML = `
<div class="list">
  <div class="item" data-id="demo-1">
    <a href="/detail/demo-1" title="庆余年 第一季"><img src="/poster/demo-1.jpg" alt="庆余年 第一季"></a>
    <span class="remarks">全 46 集</span><span class="year">2019</span>
  </div>
  <div class="item" data-id="demo-2">
    <a href="/detail/demo-2" title="庆余年 第二季"><img src="/poster/demo-2.jpg" alt="庆余年 第二季"></a>
    <span class="remarks">更新至第 36 集</span><span class="year">2024</span>
  </div>
</div>`;

function logDebug(msg) {
  // 源也不能写 stdout
  process.stderr.write(`[mediahub-host][DEBUG] demo_drpy: ${msg}\n`);
}

/** 真源的抓取函数（离线时短路）。 */
async function httpGet(url) {
  logDebug(`offline mode, skip GET ${url}`);
  return LIST_HTML;
}

function parseList(html) {
  const items = [];
  for (const card of pdfa(html, 'div.item')) {
    const href = pdfh(card, 'a&&href');
    const id = href ? joinUrl(BASE, href) : pdfh(card, 'div.item&&data-id');
    const name = pdfh(card, 'a&&title') || pdfh(card, 'img&&alt');
    if (!id || !name) continue;
    const pic = pdfh(card, 'img&&src');
    items.push({
      id,
      name,
      pic: pic ? joinUrl(BASE, pic) : '',
      remarks: pdfh(card, 'span.remarks&&Text'),
      year: pdfh(card, 'span.year&&Text'),
    });
  }
  return items;
}

function find(ident) {
  const key = String(ident || '').split('&&')[0];
  return CATALOG.find((row) => row.id === key || row.id.endsWith(`/${key}`)) || null;
}

// ---------------------------------------------------------------------------
// 三个能力
// ---------------------------------------------------------------------------

export async function search(key = '', page = 1, quick = false) {
  if (key === '__boom__') throw new Error('simulated upstream failure');
  if (key === '__slow__') {
    await new Promise((resolve) => setTimeout(resolve, 30000));
    return { items: [], page, hasNext: false };
  }
  if (page > 1) return { items: [], page, hasNext: false };

  const html = await httpGet(`${BASE}/search?wd=${encodeURIComponent(key)}&page=${page}`);
  let items = parseList(html);
  if (!items.length) {
    items = CATALOG.map(({ id, name, pic, remarks, year }) => ({ id, name, pic, remarks, year }));
  }
  return { items, page, hasNext: false };
}

export async function detail(id) {
  const row = find(id);
  if (!row) return { detail: null };
  return {
    detail: {
      id: row.id,
      name: row.name,
      pic: row.pic,
      year: row.year,
      area: row.area,
      cate: row.cate,
      remarks: row.remarks,
      content: row.content,
      director: row.director,
      actors: row.actors,
      episodes: row.episodes.map((ep) => ({ ...ep })),
    },
  };
}

export async function play(flag, id = '') {
  if (!flag) return { urls: [] };
  return {
    urls: [{ name: '线路 1', url: flag, headers: { ...HEADERS }, parse: 0 }],
  };
}

export default { search, detail, play };
