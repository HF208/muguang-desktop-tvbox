// Favorites.tsx — 收藏夹：展示本地收藏的影片，点开进详情页。
//
// 数据来自 localStorage（见 lib/favorites.ts），不需要后端，
// 所以进入即渲染，没有加载态。
import { useCallback, useEffect, useState } from 'react'
import { Card } from '../components/Card'
import { Focusable } from '../components/Focusable'
import { TopBar } from '../components/TopBar'
import { listFavorites, removeFavorite, type FavoriteEntry } from '../lib/favorites'
import type { Item } from '../lib/types'
import './Vod.css'

interface FavoritesProps {
  onBack: () => void
  onOpenItem: (siteKey: string, item: Item) => void
  onGotoVod: () => void
}

export function FavoritesPage({ onBack, onOpenItem, onGotoVod }: FavoritesProps) {
  const [items, setItems] = useState<FavoriteEntry[]>([])
  const [scrolled, setScrolled] = useState(false)

  const reload = useCallback(() => setItems(listFavorites()), [])

  useEffect(() => {
    reload()
  }, [reload])

  const toItem = (f: FavoriteEntry): Item => ({
    id: f.id,
    name: f.name,
    pic: f.pic,
    remarks: f.remarks,
  })

  return (
    <div className="vod">
      <TopBar title="收藏" showBack onBack={onBack} scrolled={scrolled} />

      <div
        className="vod__scroll"
        onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 8)}
      >
        <div className="vod__source-bar">
          <span className="vod__source-label">收藏</span>
          <span className="vod__source-name u-ellipsis">
            共 {items.length} 部
          </span>
          <Focusable
            id="fav-goto-vod"
            group="vod-source"
            className="vod__source-btn"
            onActivate={onGotoVod}
            ariaLabel="去点播页找片"
          >
            去点播
          </Focusable>
        </div>

        {items.length === 0 ? (
          <div className="state-block">
            <div className="state-block__title">还没有收藏任何影片</div>
            <div className="state-block__desc">
              在影片详情页点「收藏」即可加入这里。收藏保存在本机，换订阅也不会丢。
            </div>
            <div className="vod__empty-actions">
              <Focusable
                id="fav-empty-goto-vod"
                group="empty"
                className="btn btn--primary"
                onActivate={onGotoVod}
              >
                去点播找片
              </Focusable>
            </div>
          </div>
        ) : (
          <div className="vod__grid">
            {items.map((f, idx) => (
              <div className="vod__fav-cell" key={`${f.siteKey}-${f.id}`}>
                <Card
                  id={`fav-card-${idx}`}
                  name={f.name}
                  pic={f.pic}
                  remarks={f.remarks}
                  onOpen={() => onOpenItem(f.siteKey, toItem(f))}
                />
                <Focusable
                  id={`fav-remove-${idx}`}
                  group="fav-remove"
                  className="vod__fav-remove"
                  onActivate={() => {
                    removeFavorite(f.siteKey, f.id)
                    reload()
                  }}
                  ariaLabel={`取消收藏 ${f.name}`}
                >
                  取消收藏
                </Focusable>
              </div>
            ))}
          </div>
        )}

        <div className="vod__bottom-pad" />
      </div>
    </div>
  )
}
