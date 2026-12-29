// cache.rs — 进程内 TTL 缓存
//
// ## 为什么需要
//
// 聚合搜索一次要摸几十上百个源，耗时 10~40 秒。
// 但用户的真实操作模式是**反复搜同一个词**：
//   · 搜「庆余年」→ 点进详情 → 返回 → 又搜一次「庆余年」
//   · 在搜索页切换站点筛选，每次都重新聚合
//   · 详情页来回进出，每次都重拉同一部片
//
// 这些重复请求完全可以复用上次结果。缓存命中时是**毫秒级**，
// 用户体验从「等十几秒」变成「瞬间出结果」。
//
// ## 为什么不落盘
//
// 落盘要处理序列化、版本迁移、磁盘清理，而搜索结果的时效性很短
// （源站内容随时变）。进程内缓存生命周期与程序一致，简单且够用。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 一个带过期时间的缓存表。
///
/// 值是 `Arc<T>`，命中时克隆 Arc（不复制数据本体），
/// 对几百条搜索结果来说开销可忽略。
pub struct TtlCache<T> {
    inner: parking_lot::Mutex<HashMap<String, (Instant, Arc<T>)>>,
    ttl: Duration,
    /// 容量上限，防止长期运行无限增长
    cap: usize,
}

impl<T> TtlCache<T> {
    pub fn new(ttl: Duration, cap: usize) -> Self {
        Self {
            inner: parking_lot::Mutex::new(HashMap::new()),
            ttl,
            cap,
        }
    }

    /// 取缓存（过期自动清理）
    pub fn get(&self, key: &str) -> Option<Arc<T>> {
        let mut m = self.inner.lock();
        match m.get(key) {
            Some((at, v)) => {
                if at.elapsed() < self.ttl {
                    Some(v.clone())
                } else {
                    m.remove(key);
                    None
                }
            }
            None => None,
        }
    }

    pub fn put(&self, key: String, value: T) {
        let mut m = self.inner.lock();
        // 超容量时清掉已过期的；仍然超就整体清空（比 LRU 简单，够用）
        if m.len() >= self.cap {
            let ttl = self.ttl;
            m.retain(|_, (at, _)| at.elapsed() < ttl);
            if m.len() >= self.cap {
                m.clear();
            }
        }
        m.insert(key, (Instant::now(), Arc::new(value)));
    }

    /// 主动失效（比如订阅刷新后，旧结果全都不可信了）
    pub fn clear(&self) {
        self.inner.lock().clear();
    }

    /// 删除单条缓存（例如用户点「重搜」要求刷新同一关键词时）
    pub fn remove(&self, key: &str) {
        self.inner.lock().remove(key);
    }

    pub fn len(&self) -> usize {
        self.inner.lock().len()
    }
}
