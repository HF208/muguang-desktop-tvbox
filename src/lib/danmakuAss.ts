// danmakuAss.ts — 把一集弹幕转成 ASS 字幕（给 mpv 的 libass 渲染）。
//
// ## 为什么用 ASS 字幕，不用 mpv 的 show-text
//
// mpv 是原生子窗口，WebView 的 HTML 弹幕层（DanmakuLayer）画不到它上面。
// 之前用 `show-text` 把「当前应显示的几条弹幕」拼成多行文字贴在左上角：
// 结果是上下堆叠的静态文字，不会左右飞、也不会按时间滚出去。
//
// 改成由前端生成一份标准 ASS 文件，后端 `sub-add` 成字幕轨交给 libass：
//   - 滚动弹幕用 `\move(x0,y,x1,y,0,dur)` 从右向左横穿画面；
//   - 每条弹幕按到达时间分配到「轨道」（lane），同轨不重叠、多轨并行；
//   - 顶部/底部固定弹幕用 `\pos` 居中停留 4 秒；
//   - 字幕时间轴就是播放时间轴：暂停自动冻结，拖动/续播自动对齐。
//
// 生成结果只包含 [Script Info] / [V4+ Styles] / [Events] 三个块，
// 纯文本、无外部依赖，方便单元测试直接断言。

import type { DanmakuItem } from './ipc'

export interface DanmakuAssOptions {
  /** 字号缩放（0.7 ~ 2） */
  scale: number
  /** 0.2 ~ 1 */
  opacity: number
  /** 显示区域占画面上部的比例（0.25 ~ 1） */
  areaRatio: number
  /** 滚动速度倍率（0.5 ~ 2） */
  speed: number
}

/** ASS 画布逻辑尺寸：与常见 16:9 视频一致，libass 会按窗口等比缩放。 */
export const ASS_W = 1920
export const ASS_H = 1080

/** 滚动弹幕横穿画面的基准时长（秒，speed=1 时），与 HTML 层 SCROLL_SEC 对齐。 */
const BASE_SCROLL_SEC = 9
/** 固定弹幕停留时长（毫秒） */
const FIXED_HOLD_MS = 4000
/** 同轨前后两条滚动弹幕之间的最小间距（毫秒折算），避免贴在一起。 */
const LANE_GAP_MS = 350
/** 轨道全满时允许把弹幕推迟的上限（毫秒）；超过就丢弃，宁缺毋滥。 */
const MAX_DELAY_MS = 2500

function clamp(v: number, lo: number, hi: number): number {
  if (!Number.isFinite(v)) return lo
  return Math.min(hi, Math.max(lo, v))
}

/** 毫秒 → ASS 时间 `h:mm:ss.cc` */
export function assTime(ms: number): string {
  const t = Math.max(0, Math.round(ms))
  const cs = Math.floor(t / 10) % 100
  const s = Math.floor(t / 1000) % 60
  const m = Math.floor(t / 60000) % 60
  const h = Math.floor(t / 3600000)
  return `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}.${String(cs).padStart(2, '0')}`
}

/**
 * 转义弹幕正文：ASS 的 `{...}` 是标签块、`\` 是转义符，
 * 直接出现会被 libass 当成命令吞掉甚至破坏整行；统一换成全角字符。
 */
export function escapeAssText(s: string): string {
  return s
    .replace(/\\/g, '＼')
    .replace(/\{/g, '｛')
    .replace(/\}/g, '｝')
    .replace(/[\r\n\t]+/g, ' ')
}

/** 把 0xRRGGBB 转成 ASS 的 `BBGGRR`（十六进制，大写）。 */
export function assColor(rgb: number): string {
  const n = Number.isFinite(rgb) ? Math.abs(Math.trunc(rgb)) & 0xffffff : 0xffffff
  const r = (n >> 16) & 0xff
  const g = (n >> 8) & 0xff
  const b = n & 0xff
  const hex = (x: number) => x.toString(16).toUpperCase().padStart(2, '0')
  return `${hex(b)}${hex(g)}${hex(r)}`
}

/**
 * 估算一行文字在给定字号下的像素宽度（用于计算飞出起点/终点与占轨时间）。
 * 中日韩全角字符约 1em，ASCII 约 0.55em。
 */
export function estimateTextWidth(text: string, fontSize: number): number {
  let units = 0
  for (const ch of text) {
    const c = ch.codePointAt(0) ?? 0
    units += c <= 0xff ? 0.55 : 1.0
  }
  return Math.max(fontSize, Math.ceil(units * fontSize))
}

/**
 * 生成整集弹幕的 ASS 文本。
 *
 * @param items 弹幕列表（按时间排序；内部会再排一次以防乱序）
 * @param opts  与 HTML 弹幕层一致的显示偏好
 */
export function buildDanmakuAss(items: DanmakuItem[], opts: DanmakuAssOptions): string {
  const scale = clamp(opts.scale, 0.5, 2.5)
  const opacity = clamp(opts.opacity, 0.15, 1)
  const areaRatio = clamp(opts.areaRatio, 0.25, 1)
  const speed = clamp(opts.speed, 0.5, 2)

  const fontSize = Math.round(44 * scale)
  const rowH = Math.round(fontSize * 1.32)
  // 顶部安全区：mpv 画面区上沿有一部分被应用标题栏压住（约 60px/1080），
  // 轨道从这里往下排，避免第一条弹幕和标题文字叠在一起。
  const topPad = Math.round(fontSize * 1.9)
  const alpha = Math.round((1 - opacity) * 255)
    .toString(16)
    .toUpperCase()
    .padStart(2, '0')

  // 轨道数按「显示区域高度 / 行高」排满：半屏约 8 条、全屏约 16 条。
  // 弹幕源一场剧有上万条（高峰每秒好几条），轨道太少会把整片上半屏糊成一团。
  const areaBottom = Math.round(ASS_H * areaRatio)
  const lanes = Math.max(2, Math.min(16, Math.floor((areaBottom - topPad) / rowH)))
  interface LaneState {
    start: number
    width: number
  }
  const laneState: (LaneState | null)[] = new Array(lanes).fill(null)
  let rr = 0

  // 固定弹幕单独占几行（顶部/底部分开算），避免同位置重叠。
  const fixedLanes = Math.max(1, Math.min(3, Math.floor(lanes / 2)))
  const topFixedFree: number[] = new Array(fixedLanes).fill(-1e12)
  const bottomFixedFree: number[] = new Array(fixedLanes).fill(-1e12)

  const scrollMs = Math.round((BASE_SCROLL_SEC / speed) * 1000)

  /**
   * 新弹幕能否在 `start` 时刻进入某条轨道？能则返回可行的最早时刻，否则返回 -1。
   *
   * 同轨两条滚动弹幕（前一条宽 w1、后一条宽 w2，横穿时长同为 T）不重叠的条件：
   *   1. 前一条必须已经**完全进入**画面（尾部越过右边缘）：dt ≥ T·w1/(W+w1)；
   *   2. 后一条不能追上前一条的尾巴：前一条离开左边缘时后一条的头还没出右边缘，
   *      即 dt ≥ T·w2/(W+w2)。
   * 两者取大再加一点间距。
   */
  const feasibleAt = (prev: LaneState | null, w2: number, start: number): number => {
    if (!prev) return start
    const enterPrev = (scrollMs * prev.width) / (ASS_W + prev.width)
    const catchUp = (scrollMs * w2) / (ASS_W + w2)
    const freeAt = prev.start + Math.max(enterPrev, catchUp) + LANE_GAP_MS
    return freeAt <= start ? start : freeAt
  }

  const sorted = items.slice().sort((a, b) => a.timeMs - b.timeMs)
  const events: string[] = []

  for (const d of sorted) {
    const raw = (d.text ?? '').trim()
    if (!raw) continue
    const text = escapeAssText(raw)
    const start = Math.max(0, d.timeMs || 0)
    const color = assColor(d.color)
    const fixed = d.mode === 4 || d.mode === 5

    if (fixed) {
      const pool = d.mode === 5 ? topFixedFree : bottomFixedFree
      let lane = -1
      for (let i = 0; i < fixedLanes; i++) {
        if (pool[i] <= start) {
          lane = i
          break
        }
      }
      if (lane < 0) lane = 0
      pool[lane] = start + FIXED_HOLD_MS + 200
      const y =
        d.mode === 5
          ? topPad + lane * rowH
          : areaBottom - 24 - lane * rowH
      const anchor = d.mode === 5 ? '\\an8' : '\\an2'
      const body = `{${anchor}\\pos(${ASS_W / 2},${Math.round(y)})\\c&H${color}&}${text}`
      events.push(
        `Dialogue: 1,${assTime(start)},${assTime(start + FIXED_HOLD_MS)},DM,,0,0,0,,${body}`,
      )
      continue
    }

    const width = estimateTextWidth(text, fontSize)
    // 滚动弹幕：轮询找一条现在就能进的轨道；都满就挑最早空出来的那条，
    // 推迟不超过 MAX_DELAY_MS 秒仍可显示；再久就丢弃（绝不叠字）。
    let lane = -1
    let bestWait = Number.POSITIVE_INFINITY
    let bestLane = -1
    for (let j = 0; j < lanes; j++) {
      const i = (rr + j) % lanes
      const at = feasibleAt(laneState[i], width, start)
      if (at <= start) {
        lane = i
        break
      }
      const wait = at - start
      if (wait < bestWait) {
        bestWait = wait
        bestLane = i
      }
    }
    let emitAt = start
    if (lane < 0) {
      if (bestWait > MAX_DELAY_MS) {
        continue
      }
      lane = bestLane
      emitAt = start + bestWait
    }
    rr = (lane + 1) % lanes
    laneState[lane] = { start: emitAt, width }

    const y = topPad + lane * rowH
    const x0 = ASS_W
    const x1 = -Math.ceil(width) - 8
    const body = `{\\an7\\move(${x0},${Math.round(y)},${x1},${Math.round(y)},0,${scrollMs})\\c&H${color}&}${text}`
    events.push(
      `Dialogue: 0,${assTime(emitAt)},${assTime(emitAt + scrollMs)},DM,,0,0,0,,${body}`,
    )
  }

  const header = [
    '[Script Info]',
    'ScriptType: v4.00+',
    `PlayResX: ${ASS_W}`,
    `PlayResY: ${ASS_H}`,
    'ScaledBorderAndShadow: yes',
    'WrapStyle: 2',
    'YCbCr Matrix: None',
    '',
    '[V4+ Styles]',
    'Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding',
    `Style: DM,Microsoft YaHei,${fontSize},&H${alpha}FFFFFF,&H${alpha}FFFFFF,&H80000000,&H80000000,-1,0,0,0,100,100,0,0,1,2.2,1.2,7,0,0,0,1`,
    '',
    '[Events]',
    'Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text',
  ]

  return [...header, ...events].join('\n') + '\n'
}
