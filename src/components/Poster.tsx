// Poster.tsx — 封面组件：走后端代理加载，失败时降级为确定性渐变占位。
//
// ## 为什么封面不从 <img src={url}> 直接加载
//
// TVBox 源站的海报有三种「浏览器加载不了、但服务端能取」的情况：
//
// 1. **自签名证书** — 源站常用 `https://1.2.3.4:8443/...`，
//    WebView2 因证书不受信任直接拒绝（实测某 py 源 20 张海报全空，
//    而 curl 取是 200 正常）
// 2. **防盗链** — 部分图床校验 Referer，`<img>` 发不出自定义头
// 3. **CORS** — 图床不返回 CORS 头，`fetch()` 被拦
//
// 所以统一交给 Rust 的 `fetch_image` 取（它忽略证书、可带头），
// 转成 data URL 再交给 `<img>`。
//
// ## 缓存
//
// 同一个 URL 在多处出现（详情页、历史列表、搜索页），
// 用模块级 Map 缓存 data URL，避免重复走 IPC。
import { useEffect, useState } from 'react'
import { fetchImage } from '../lib/ipc'
import './Poster.css'

/** URL -> data URL。跨组件实例共享。 */
const imgCache = new Map<string, string>()
/** 进行中的请求，避免并发重复拉同一张 */
const pending = new Map<string, Promise<string | null>>()

/** 用名称做哈希，保证同一部剧每次打开都是同一个颜色。 */
function hueOf(seed: string): number {
  let h = 0
  for (let i = 0; i < seed.length; i += 1) {
    h = (h * 31 + seed.charCodeAt(i)) % 360
  }
  return h
}

/** 已经是 data URL / blob 的直接用，不走代理 */
function isInline(u: string): boolean {
  return u.startsWith('data:') || u.startsWith('blob:')
}

async function loadCover(url: string): Promise<string | null> {
  if (!url) return null
  if (isInline(url)) return url
  const hit = imgCache.get(url)
  if (hit) return hit
  const inflight = pending.get(url)
  if (inflight) return inflight

  const task = fetchImage(url)
    .then((d) => {
      if (d) imgCache.set(url, d)
      return d || null
    })
    .catch(() => null)
    .finally(() => pending.delete(url))
  pending.set(url, task)
  return task
}

interface PosterProps {
  src?: string
  name: string
  /** 宽高比，默认 2:3 竖版海报 */
  ratio?: string
  className?: string
}

export function Poster({ src, name, ratio = '2 / 3', className }: PosterProps) {
  const [data, setData] = useState<string | null>(() =>
    src && isInline(src) ? src : null,
  )
  const [broken, setBroken] = useState(false)

  // src 变化：重置状态并重新拉取
  useEffect(() => {
    let alive = true
    setBroken(false)
    if (!src) {
      setData(null)
      return
    }
    if (isInline(src)) {
      setData(src)
      return
    }
    // 命中缓存立刻显示，避免闪烁
    const hit = imgCache.get(src)
    if (hit) {
      setData(hit)
      return
    }
    setData(null)
    void loadCover(src).then((d) => {
      if (!alive) return
      if (d) setData(d)
      else setBroken(true)
    })
    return () => {
      alive = false
    }
  }, [src])

  const hue = hueOf(name)
  const showImage = Boolean(data) && !broken

  return (
    <div
      className={['poster', className].filter(Boolean).join(' ')}
      style={{
        aspectRatio: ratio,
        background: showImage
          ? undefined
          : `linear-gradient(150deg, hsl(${hue} 32% 22%), hsl(${(hue + 48) % 360} 26% 12%))`,
      }}
    >
      {showImage ? (
        <img
          className="poster__img"
          src={data!}
          alt={name}
          draggable={false}
          onError={() => setBroken(true)}
        />
      ) : (
        <span className="poster__initial" aria-hidden="true">
          {name.trim().slice(0, 1) || '?'}
        </span>
      )}
    </div>
  )
}
