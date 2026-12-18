// DisclaimerGate.tsx — 首次运行免责声明。
//
// ## 为什么需要
//
// 暮光本身不提供任何影视内容：它只是把用户自己添加的订阅源
// （TVBox 生态的 JSON 配置 / m3u 直播源）解析出来，再交给播放器。
// 内容全部来自第三方源站，软件作者既不上传也不分发任何片源。
//
// 这句话必须**在用户第一次打开时就明确告知**，否则：
//   - 用户会以为片源是软件自带的，出了问题找作者
//   - 分发时容易被误认为侵权工具
//
// ## 为什么放在应用内而不是只放安装器里
//
// 安装器里的许可页只能覆盖「用安装器安装」这一条路径：
//   - 绿色版 / 直接拷 exe 运行 → 看不到
//   - 覆盖安装时用户直接点「下一步」→ 容易跳过
// 所以真正的同意记录放在应用里，且**每次版本号变化后重新弹一次**
// （用户升级后应当知道新版仍在同一套条款下）。
//
// ## 同意记录存在哪
//
// localStorage：跟着 WebView 的用户数据目录走。
// 安装版是 %LocalAppData%\com.mediahub.desktop，覆盖安装不会清掉，
// 所以老用户升级后**不会**被反复打扰 —— 除非版本号变了。
import { useEffect, useState } from 'react'
import { Focusable } from './Focusable'
import { IconAlert } from './Icons'
import './DisclaimerGate.css'

/** 当前条款版本。条款内容有实质变化时递增，会让所有用户重新确认一次。 */
const TERMS_VERSION = '1'

const KEY = `mediahub.terms.accepted.v${TERMS_VERSION}`

interface DisclaimerGateProps {
  /** 应用版本号，用于在弹窗里展示 */
  version: string
  /** 用户同意后回调（父组件据此继续初始化） */
  onAccept: () => void
}

export function DisclaimerGate({ version, onAccept }: DisclaimerGateProps) {
  const [need, setNeed] = useState<boolean | null>(null)

  useEffect(() => {
    try {
      setNeed(localStorage.getItem(KEY) !== '1')
    } catch {
      // 隐私模式 / 存储被禁：当作需要同意（宁可多弹一次，也不能漏掉告知）
      setNeed(true)
    }
  }, [])

  const accept = () => {
    try {
      localStorage.setItem(KEY, '1')
    } catch {
      /* 存不进去也放行：下次会再弹一次，不影响使用 */
    }
    setNeed(false)
    onAccept()
  }

  // null = 还在读 localStorage，不要闪一下
  if (need !== true) return null

  return (
    <div className="dsc" role="dialog" aria-modal="true" aria-label="免责声明">
      <div className="dsc__box">
        <div className="dsc__head">
          <span className="dsc__icon" aria-hidden="true">
            <IconAlert size={22} />
          </span>
          <div className="dsc__head-text">
            <h1 className="dsc__title">免责声明</h1>
            <p className="dsc__sub">使用前请阅读并同意以下条款</p>
          </div>
          <span className="dsc__ver">v{version}</span>
        </div>

        <div className="dsc__body">
          <section className="dsc__item">
            <h2 className="dsc__item-title">本软件不提供任何影视内容</h2>
            <p className="dsc__item-text">
              暮光是一个<strong>空壳播放器</strong>：它不含、不上传、不分发任何影片、
              剧集或直播频道。界面里看到的所有内容，全部来自你自己添加的第三方订阅源。
            </p>
          </section>

          <section className="dsc__item">
            <h2 className="dsc__item-title">内容来源与合法性由你自行负责</h2>
            <p className="dsc__item-text">
              订阅地址由你自行填写，其内容与合法性由该第三方站点负责。
              请仅添加你所在地区法律允许访问的来源，并遵守相应服务条款。
            </p>
          </section>

          <section className="dsc__item">
            <h2 className="dsc__item-title">按「现状」提供，不作任何担保</h2>
            <p className="dsc__item-text">
              软件按现状提供，不保证任何订阅源长期可用 —— 源站失效、接口变更、
              内容下架都属于正常情况，这些不在软件的控制范围内。
            </p>
          </section>

          <section className="dsc__item">
            <h2 className="dsc__item-title">本机数据说明</h2>
            <p className="dsc__item-text">
              你的订阅配置、播放历史、收藏与设置<strong>只保存在本机</strong>
              （安装版位于 <code>%LocalAppData%\MediaHub</code>），
              不会上传到任何服务器。覆盖安装或升级<strong>不会</strong>删除这些数据。
            </p>
          </section>
        </div>

        <div className="dsc__foot">
          <p className="dsc__agree-hint">
            点击下方按钮即表示你已阅读、理解并同意上述全部内容。
          </p>
          <Focusable
            id="dsc-accept"
            group="disclaimer"
            className="btn btn--primary dsc__btn"
            onActivate={accept}
            ariaLabel="我已阅读并同意"
          >
            我已阅读并同意
          </Focusable>
        </div>
      </div>
    </div>
  )
}

/** 是否已经同意过（供父组件判断要不要拦启动流程）。 */
export function hasAcceptedTerms(): boolean {
  try {
    return localStorage.getItem(KEY) === '1'
  } catch {
    return false
  }
}
