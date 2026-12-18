// TitleBar.tsx — 自绘窗口标题栏。
//
// ## 为什么不用系统原生标题栏
//
// 原生标题栏（`decorations: true`）在 Win10/11 上永远是白色/浅灰的
// DWM 非客户区，与本应用的深色影院风完全割裂：用户看到的就是深色界面上
// 顶着一根突兀的白色横条，且其中的文字是黑色，无法通过 CSS 改变。
//
// 因此改为 `decorations: false` + 自绘标题栏：整条与主题同色、图标与文字
// 使用 tokens.css 的色板，并可承载窗口控制按钮与拖拽区。
//
// ## 拖拽区
//
// Tauri 2 的 `data-tauri-drag-region` 属性会把该元素当作标题栏拖拽手柄。
// 注意它**不会**把事件从子元素冒泡上去，所以按钮必须放在拖拽元素**之外**
// 或显式排除，否则点按钮会变成拖窗口。
import { useEffect, useState } from 'react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { weatherNow } from '../lib/ipc'
import { onApp } from '../lib/appEvents'
import type { Weather } from '../lib/types'
// 桌面图标（= src-tauri/icons/256x256.png）：标题栏、关于页、任务栏同源
import logoSrc from '../assets/logo.png'
import './TitleBar.css'

/** 最小化：一条横线 */
function IconMin() {
  return (
    <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
      <path d="M3 8.5h10" stroke="currentColor" strokeWidth="1.2" fill="none" strokeLinecap="round" />
    </svg>
  )
}

/** 最大化 / 还原：随窗口状态切换 */
function IconMax({ restored }: { restored: boolean }) {
  return (
    <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
      {restored ? (
        <>
          <rect x="3.2" y="5.2" width="7.6" height="7.6" rx="1.2" stroke="currentColor" strokeWidth="1.2" fill="none" />
          <path d="M5.6 5.2V4.4c0-.66.54-1.2 1.2-1.2h4.8c.66 0 1.2.54 1.2 1.2v4.8c0 .66-.54 1.2-1.2 1.2H10.8" stroke="currentColor" strokeWidth="1.2" fill="none" strokeLinecap="round" />
        </>
      ) : (
        <rect x="3.6" y="3.6" width="8.8" height="8.8" rx="1.4" stroke="currentColor" strokeWidth="1.2" fill="none" />
      )}
    </svg>
  )
}

function IconClose() {
  return (
    <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
      <path d="M4.2 4.2l7.6 7.6M11.8 4.2l-7.6 7.6" stroke="currentColor" strokeWidth="1.2" fill="none" strokeLinecap="round" />
    </svg>
  )
}

/**
 * 天气图标：按后端给的 `icon` 标识画一份线性图标。
 *
 * 不用 emoji（☀️🌧️）是因为它们在不同 Windows 版本里字形差异很大，
 * 而且彩色 emoji 在这条深色栏上会显得脏。线性图标能跟随主题色。
 */
function WeatherIcon({ kind }: { kind: string }) {
  const common = {
    width: 14,
    height: 14,
    viewBox: '0 0 16 16',
    fill: 'none',
    stroke: 'currentColor',
    strokeWidth: 1.3,
    strokeLinecap: 'round' as const,
    'aria-hidden': true,
  }

  // 晴：太阳 + 光芒
  if (kind === 'clear') {
    return (
      <svg {...common}>
        <circle cx="8" cy="8" r="3.1" />
        <path d="M8 1.4v1.5M8 13.1v1.5M1.4 8h1.5M13.1 8h1.5M3.3 3.3l1.1 1.1M11.6 11.6l1.1 1.1M12.7 3.3l-1.1 1.1M4.4 11.6l-1.1 1.1" />
      </svg>
    )
  }

  // 晴间多云 / 多云：太阳半遮 + 云
  if (kind === 'partly') {
    return (
      <svg {...common}>
        <circle cx="5.6" cy="5.8" r="2.4" />
        <path d="M5.6 1.9v1M2.5 5.8h-1M3.3 3.5l-.7-.7" />
        <path d="M6.5 12.4h6a2.1 2.1 0 0 0 .2-4.2 3 3 0 0 0-5.7-.6 2.2 2.2 0 0 0-.5 4.8z" />
      </svg>
    )
  }

  // 雨 / 毛毛雨：云 + 落线
  if (kind === 'rain' || kind === 'drizzle') {
    return (
      <svg {...common}>
        <path d="M4.4 9.6h7.2a2.2 2.2 0 0 0 .2-4.4 3.1 3.1 0 0 0-5.9-.7 2.3 2.3 0 0 0-1.5 5.1z" />
        <path d="M5.6 11.6l-.7 1.6M8 11.6l-.7 1.6M10.4 11.6l-.7 1.6" />
      </svg>
    )
  }

  // 雪：云 + 两个雪点
  if (kind === 'snow') {
    return (
      <svg {...common}>
        <path d="M4.4 9.2h7.2a2.2 2.2 0 0 0 .2-4.4 3.1 3.1 0 0 0-5.9-.7 2.3 2.3 0 0 0-1.5 5.1z" />
        <circle cx="6" cy="12" r="0.75" fill="currentColor" stroke="none" />
        <circle cx="10" cy="12.6" r="0.75" fill="currentColor" stroke="none" />
      </svg>
    )
  }

  // 雷暴：云 + 闪电
  if (kind === 'storm') {
    return (
      <svg {...common}>
        <path d="M4.4 8.8h7.2a2.2 2.2 0 0 0 .2-4.4 3.1 3.1 0 0 0-5.9-.7 2.3 2.3 0 0 0-1.5 5.1z" />
        <path d="M8.6 10.2l-1.9 2.6h2l-.7 2" />
      </svg>
    )
  }

  // 雾：三条横线
  if (kind === 'fog') {
    return (
      <svg {...common}>
        <path d="M2.6 6h10.8M3.6 8.6h8.8M2.6 11.2h10.8" />
      </svg>
    )
  }

  // 阴 / 未知：一朵云
  return (
    <svg {...common}>
      <path d="M4.4 11h7.2a2.4 2.4 0 0 0 .2-4.7 3.3 3.3 0 0 0-6.3-.8A2.5 2.5 0 0 0 4.4 11z" />
    </svg>
  )
}

export function TitleBar() {
  const [maximized, setMaximized] = useState(false)
  const [weather, setWeather] = useState<Weather | null>(null)

  /**
   * 天气：进来取一次，之后每 30 分钟刷新。
   *
   * 另外订阅 `weather:refresh`：用户在设置页改了城市后，
   * 标题栏必须立刻更新，否则要等下一次 30 分钟轮询才变。
   *
   * 失败时保持 null（不显示这一块），不打扰用户——
   * 天气只是标题栏上的点缀，断网时不该冒错误提示。
   */
  useEffect(() => {
    let alive = true
    const load = () => {
      void weatherNow()
        .then((w) => {
          if (alive) setWeather(w)
        })
        .catch(() => {
          /* 静默失败，保持不显示 */
        })
    }
    load()
    const off = onApp('weather:refresh', load)
    const t = window.setInterval(load, 30 * 60 * 1000)
    return () => {
      alive = false
      off()
      window.clearInterval(t)
    }
  }, [])

  useEffect(() => {
    const w = getCurrentWindow()
    let unlisten: (() => void) | undefined
    let alive = true

    // 初始状态：窗口可能是最大化启动的
    void w.isMaximized().then((v) => {
      if (alive) setMaximized(v)
    })

    // 监听尺寸变化而不是「最大化事件」：双击标题栏、Win+↑、拖到屏幕边缘
    // 都走系统逻辑，不一定触发 Tauri 的 maximized 事件，但一定会 resize。
    void w.onResized(() => {
      void w.isMaximized().then((v) => {
        if (alive) setMaximized(v)
      })
    }).then((fn) => {
      if (alive) unlisten = fn
      else fn()
    })

    return () => {
      alive = false
      unlisten?.()
    }
  }, [])

  const w = getCurrentWindow()

  return (
    <div className="titlebar">
      {/* 拖拽区 + 品牌区 */}
      <div className="titlebar__drag" data-tauri-drag-region>
        {/*
          品牌徽标：直接用**桌面快捷方式那个图标**（src/assets/logo.png，
          来自 src-tauri/icons/256x256.png）。

          原来这里是手绘的 SVG（圆圈 + 播放三角），和用户在桌面、
          任务栏上看到的程序图标不是同一个东西 —— 同一个应用出现两套标识，
          用户很难把「窗口」和「桌面图标」对应起来。换成真图标后全端一致。
        */}
        <span className="titlebar__logo" aria-hidden="true" data-tauri-drag-region>
          <img src={logoSrc} alt="" draggable={false} data-tauri-drag-region />
        </span>

        {/* 品牌名已按用户要求移除：图标本身就是标识，不必再写文字 */}

        <span className="titlebar__sep" aria-hidden="true" />

        <span className="titlebar__hint" data-tauri-drag-region>
          暮光影音
        </span>

        {/* 天气：城市 + 图标 + 温度。取不到数据时整块不渲染，不留空位 */}
        {weather ? (
          <>
            <span className="titlebar__sep" aria-hidden="true" />
            <span
              className="titlebar__weather"
              data-tauri-drag-region
              title={`${weather.city} ${weather.text}　今日 ${weather.low}° ~ ${weather.high}°`}
            >
              <WeatherIcon kind={weather.icon} />
              <span className="titlebar__weather-temp">{weather.temp}°</span>
              <span className="titlebar__weather-city u-ellipsis">{weather.city}</span>
            </span>
          </>
        ) : null}
      </div>

      {/* 窗口控制：不参与拖拽 */}
      <div className="titlebar__btns">
        <button
          type="button"
          className="titlebar__btn"
          title="最小化"
          aria-label="最小化"
          onClick={() => void w.minimize()}
        >
          <IconMin />
        </button>
        <button
          type="button"
          className="titlebar__btn"
          title={maximized ? '向下还原' : '最大化'}
          aria-label={maximized ? '向下还原' : '最大化'}
          onClick={() => void w.toggleMaximize()}
        >
          <IconMax restored={maximized} />
        </button>
        <button
          type="button"
          className="titlebar__btn titlebar__btn--close"
          title="关闭到托盘"
          aria-label="关闭到托盘"
          onClick={() => void w.close()}
        >
          <IconClose />
        </button>
      </div>
    </div>
  )
}
