// LiveSourceDialog.tsx — 直播源管理弹窗：添加 / 刷新 / 启停 / 重命名 / 删除。
//
// ## 为什么要有这块
//
// 多数影视订阅根本不带直播，纯 IPTV 的 `.m3u` / `.txt` 又加不进订阅 ——
// 解析出 0 个站点会被 A/B 回滚当成坏配置拒掉。
// 结果就是：手上有一堆能用的直播源，软件里一个台都看不到。
//
// ## 为什么是弹窗而不是塞在左栏
//
// 左栏的职责是「分组导航」，要尽量窄、尽量静。
// 直播源管理是低频操作（加一次能用很久），常驻在那儿只会挤占分组列表。
import { useState } from 'react'
import { Focusable } from './Focusable'
import { IconAlert, IconPulse, IconRefresh, IconTrash } from './Icons'
import { Modal } from './Modal'
import { LiveFormatBadge } from './LiveFormatBadge'
import type { LiveSource } from '../lib/types'
import { isLocalLiveSource } from '../lib/liveSourceKind'
import { liveFormatOfSource } from '../lib/liveFormat'
import './LiveSourceDialog.css'

interface LiveSourceDialogProps {
  open: boolean
  sources: LiveSource[]
  /** 正在刷新的源 id（空串 = 没有在刷） */
  busyId: string
  onAdd: () => void
  onRefresh: (id: string) => void
  onToggle: (src: LiveSource) => void
  onRename: (src: LiveSource) => void
  onRemove: (src: LiveSource) => void
  onClose: () => void
}

/** 取主域名作为名称兜底（用户没命名时）。 */
export function sourceLabel(s: LiveSource): string {
  if (s.name.trim()) return s.name.trim()
  try {
    const u = new URL(s.spec)
    return u.host || s.spec
  } catch {
    const parts = s.spec.split(/[\\/]/).filter(Boolean)
    return parts[parts.length - 1] || s.spec
  }
}

export function LiveSourceDialog({
  open,
  sources,
  busyId,
  onAdd,
  onRefresh,
  onToggle,
  onRename,
  onRemove,
  onClose,
}: LiveSourceDialogProps) {
  const total = sources.reduce((n, s) => n + s.channelCount, 0)
  /** 收起的分区（在线订阅 / 本地导入）；默认展开，点击标题切换 */
  const [collapsedGroups, setCollapsedGroups] = useState<Set<string>>(() => new Set())
  const toggleGroup = (key: string) => {
    setCollapsedGroups((prev) => {
      const next = new Set(prev)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  }
  const onlineSources = sources.filter((s) => !isLocalLiveSource(s))
  const localSources = sources.filter((s) => isLocalLiveSource(s))
  const groups = [
    {
      key: 'online',
      label: '在线订阅',
      items: onlineSources,
      empty: '暂无在线直播源',
    },
    {
      key: 'local',
      label: '本地导入',
      items: localSources,
      empty: '暂无本地导入的直播源文件',
    },
  ]

  const renderSource = (s: LiveSource) => {
    const busy = busyId === s.id
    const liveFormat = liveFormatOfSource(s)
    return (
      <div
        key={s.id}
        className={['lsd__item', s.enabled ? '' : 'lsd__item--off']
          .filter(Boolean)
          .join(' ')}
      >
        <div className="lsd__row">
          <button
            type="button"
            className={['lsd__dot', s.enabled ? 'lsd__dot--on' : 'lsd__dot--off'].join(
              ' ',
            )}
            onClick={() => onToggle(s)}
            title={s.enabled ? '点击停用' : '点击启用'}
            aria-label={s.enabled ? '停用' : '启用'}
          />
          <span className="lsd__name u-ellipsis" title={s.name || s.spec}>
            {sourceLabel(s)}
          </span>
          <LiveFormatBadge format={liveFormat} className="lsd__fmt" />
          <span className="lsd__count u-dim">{s.channelCount} 台</span>
        </div>

        <div className="lsd__spec u-dim u-ellipsis" title={s.spec}>
          {s.spec}
        </div>

        {s.lastError ? (
          <div className="lsd__err" title={s.lastError}>
            <IconAlert size={13} />
            <span className="u-ellipsis">{s.lastError}</span>
          </div>
        ) : null}

        <div className="lsd__actions">
          <Focusable
            id={`lsd-refresh-${s.id}`}
            group="live-source-dlg"
            className="lsd__act"
            disabled={busy}
            onActivate={() => onRefresh(s.id)}
            ariaLabel="刷新"
          >
            {busy ? <IconPulse size={15} /> : <IconRefresh size={15} />}
            {busy ? '刷新中…' : '刷新'}
          </Focusable>
          <Focusable
            id={`lsd-rename-${s.id}`}
            group="live-source-dlg"
            className="lsd__act"
            onActivate={() => onRename(s)}
            ariaLabel="重命名"
          >
            重命名
          </Focusable>
          <Focusable
            id={`lsd-remove-${s.id}`}
            group="live-source-dlg"
            className="lsd__act lsd__act--danger"
            onActivate={() => onRemove(s)}
            ariaLabel="删除"
          >
            <IconTrash size={15} />
            删除
          </Focusable>
          <span className="lsd__spacer" />
          <span className="lsd__ago u-dim">
            {s.fetchedAtMs > 0 ? fmtAgo(s.fetchedAtMs) : '未拉取'}
          </span>
        </div>
      </div>
    )
  }

  return (
    <Modal
      open={open}
      title="直播源"
      hint={sources.length > 0 ? `${sources.length} 个源 · ${total} 个频道` : '还没有添加'}
      size="lg"
      onClose={onClose}
      actions={
        <>
          <button type="button" className="btn btn--primary lsd__add" onClick={onAdd}>
            ＋ 添加直播源
          </button>
          <button type="button" className="btn btn--ghost" onClick={onClose}>
            关闭
          </button>
        </>
      }
    >
      {sources.length === 0 ? (
        <div className="modal__desc">
          还没有添加直播源。点下面「添加直播源」填一个 m3u / txt 地址即可：
          <ul>
            <li>支持 http(s) 链接，或本地路径 <code>D:\iptv\live.m3u</code></li>
            <li>txt 每行 <code>频道名,http://...</code></li>
            <li>多线路写 <code>频道名|url1|url2</code></li>
            <li>分组标记 <code>组名,#genre#</code>，其后的频道都属于该组</li>
          </ul>
        </div>
      ) : (
        <div className="lsd__groups">
          {groups.map((g) => {
            const gCollapsed = collapsedGroups.has(g.key)
            return (
              <section
                key={g.key}
                className={`lsd__group lsd__group--${g.key}`}
                aria-label={g.label}
              >
                <button
                  type="button"
                  className="lsd__group-head"
                  onClick={() => toggleGroup(g.key)}
                  aria-expanded={!gCollapsed}
                  aria-controls={`lsd-group-${g.key}`}
                  title={gCollapsed ? `展开${g.label}` : `收起${g.label}`}
                >
                  <span
                    className={`lsd__group-caret ${gCollapsed ? '' : 'is-open'}`}
                    aria-hidden="true"
                  >
                    ▸
                  </span>
                  <span className="lsd__group-title">{g.label}</span>
                  <span className="lsd__group-count u-dim">
                    {g.items.length} 个源
                  </span>
                </button>
                {!gCollapsed ? (
                  <div className="lsd__group-body" id={`lsd-group-${g.key}`}>
                    {g.items.length === 0 ? (
                      <div className="lsd__group-empty u-dim">{g.empty}</div>
                    ) : (
                      <div className="lsd__list">{g.items.map(renderSource)}</div>
                    )}
                  </div>
                ) : null}
              </section>
            )
          })}
        </div>
      )}
    </Modal>
  )
}

function fmtAgo(ms: number): string {
  const d = Date.now() - ms
  if (d < 60_000) return '刚刚'
  if (d < 3_600_000) return `${Math.floor(d / 60_000)} 分钟前`
  if (d < 86_400_000) return `${Math.floor(d / 3_600_000)} 小时前`
  return `${Math.floor(d / 86_400_000)} 天前`
}
