// liveSort.ts — 直播频道列表的自然排序。
//
// ## 为什么要专门排一次
//
// 频道在前端到达之前，后端是按分组内 `BTreeMap<String, 频道>` 的键序
// （Unicode 码位）保存并输出的：
//   CCTV-1, CCTV-10, CCTV-11, CCTV-13, CCTV-2, CCTV-3 …
// 对用户来说这是「乱序」—— 明明应该是 1、2、3…10、11、13。
// 另外中文频道按码位排也不是拼音顺序（安/北/东/广/湖/浙）。
//
// ## 排序规则（与产品要求一致）
//
// 1. **数字段按数值大小**比较：CCTV-2 排在 CCTV-10 前面；
// 2. **中文按拼音**（zh-Hans-CN collation）：「安徽 → 北京 → 东方 → 广东 → 湖南 → 浙江」；
// 3. 字母/数字与中文混排时沿用 ICU 拼音排序的稳定次序（数字/字母开头的频道名
//    如「4K超清」「CCTV-1」排在汉字频道之前），同名前缀的用完整名继续比，
//    直到分出先后；完全同名保持原相对顺序（Array.prototype.sort 是稳定的）。
//
// 实现直接用运行时内建的 `Intl.Collator`（WebView2/Chromium 自带 ICU，
// 支持 zh 拼音 collation 与 numeric 数字段比较，无需引入额外依赖或词典）。

/** 频道名排序器：中文拼音 + 数字按数值（CCTV-2 < CCTV-10）。 */
const channelCollator = new Intl.Collator('zh-Hans-CN', {
  numeric: true,
  // base 让大小写/全半角不参与主序（cctv-1 与 CCTV-1 视为同名），
  // 但完整比较仍按 ICU 的拼音主序排出先后。
  sensitivity: 'base',
})

/**
 * 比较两个频道名（自然序：数字按数值、中文按拼音）。
 *
 * 返回负数表示 a 在前，正数表示 b 在前，0 表示同名。
 */
export function naturalCompareChannelName(a: string, b: string): number {
  return channelCollator.compare(a ?? '', b ?? '')
}

/**
 * 返回按自然序排好的频道数组副本（不改动原数组）。
 *
 * 用于直播页右栏「分组内频道网格」的展示顺序；数据本身（id/urls）
 * 保持后端原样，排序只影响展示。
 */
export function sortChannelsByName<T extends { name: string }>(channels: readonly T[]): T[] {
  return channels
    .slice()
    .sort((a, b) => naturalCompareChannelName(a.name, b.name))
}
