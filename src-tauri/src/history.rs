//! 播放历史与进度记忆。
//!
//! ## 为什么这个功能必须有
//!
//! 用户看剧的真实行为是「分多次看完」，而不是一次刷完。没有进度记忆的话：
//! - 每次重新打开都要手动拖到上次位置
//! - 长剧集根本记不住看到第几集
//!
//! 这两件事直接影响留存，比很多"新功能"重要得多。
//!
//! ## 设计要点
//!
//! 1. **按「站点 + 剧集 id」记录**，而不是按播放 URL。
//!    因为同一个剧的播放地址会变（换线路、换 CDN），但 vod_id 稳定。
//! 2. **同时记录集**（第几集）和**集内秒数**，两者都要：用户可能换了集数，
//!    下次要能直接跳回"第 12 集 15:30"。
//! 3. **写入节流**：mpv 每秒推 4 次进度，不能每次都落盘。
//!    这里用「距上次落盘 > 5 秒或进度跳变 > 30 秒」才写。
//! 4. **上限控制**：最多保留 500 条，超出按最后观看时间淘汰。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::error::Result;

/// 最多保留多少条历史。
const MAX_ENTRIES: usize = 500;
/// 进度落盘的最小间隔（毫秒）。
const SAVE_INTERVAL_MS: i64 = 5_000;
/// 进度跳变超过这个值也必须落盘（用户拖了进度条）。
const SEEK_JUMP_MS: i64 = 30_000;

/// 一条观看记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    /// 站点 key（`site_czzy` 这类）
    pub site_key: String,
    /// 剧集 id（源内唯一）
    pub vod_id: String,
    /// 剧名（用于展示，源里改名了也无所谓）
    pub vod_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pic: Option<String>,
    /// 最后观看的集名（"第12集"）
    pub episode_name: String,
    /// 该集播放地址（用于续播时直接拉起）
    pub episode_url: String,
    /// 该集所属播放线路名（TVBox 的 `vod_play_from`）。
    ///
    /// 网盘 JAR 源的 `playerContent(flag, id)` 要求第一个参数是线路名；
    /// 历史续播时只有剧集标识不够，必须把线路名一起记下来才能重新取流。
    /// 旧历史文件没有这个字段，`default` 兼容为 None（续播时退化为原行为）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// 集内进度（毫秒）
    pub position_ms: i64,
    /// 总时长（毫秒）。0 表示无法获取（直播或源未返回）
    pub duration_ms: i64,
    /// 最后观看时间（epoch 毫秒）
    pub updated_at_ms: i64,
    /// 是否已看完（进度 > 95%）
    pub finished: bool,
}

impl HistoryEntry {
    /// 观看进度百分比（0–100）。时长未知时返回 0。
    pub fn percent(&self) -> u32 {
        if self.duration_ms <= 0 {
            return 0;
        }
        ((self.position_ms as f64 / self.duration_ms as f64) * 100.0).clamp(0.0, 100.0) as u32
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryFile {
    #[serde(default)]
    entries: Vec<HistoryEntry>,
}

pub struct HistoryStore {
    path: PathBuf,
    /// 内存索引：`site_key|vod_id` → entry
    data: RwLock<HashMap<String, HistoryEntry>>,
    /// 上次落盘时间，用于节流
    last_save_ms: parking_lot::Mutex<i64>,
}

impl HistoryStore {
    /// 打开（或创建）历史库。
    pub async fn open(root: impl AsRef<Path>) -> Result<Arc<Self>> {
        let dir = root.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("history.json");

        let mut map = HashMap::new();
        if let Ok(text) = std::fs::read_to_string(&path) {
            match serde_json::from_str::<HistoryFile>(&text) {
                Ok(f) => {
                    for e in f.entries {
                        map.insert(key_of(&e.site_key, &e.vod_id), e);
                    }
                }
                Err(e) => {
                    // 损坏的历史文件不该阻止启动——直接丢弃重建。
                    eprintln!("[WARN][history] 历史文件损坏，已忽略：{e}");
                }
            }
        }

        let store = Arc::new(HistoryStore {
            path,
            data: RwLock::new(map),
            last_save_ms: parking_lot::Mutex::new(0),
        });
        Ok(store)
    }

    /// 记录/更新一条观看进度。
    ///
    /// 节流逻辑：距上次落盘不足 5 秒 **且** 进度跳变不足 30 秒时，只更新内存不写盘。
    /// 这样既保证崩溃时最多丢 5 秒进度，又不会因为 mpv 每 250ms 推一次而疯狂 IO。
    pub async fn record(&self, entry: HistoryEntry) {
        let k = key_of(&entry.site_key, &entry.vod_id);
        let now = crate::runtime::sidecar::now_ms();

        // 先取旧进度，用于判断「用户是否拖了进度条」
        let prev_pos = {
            let guard = self.data.read().await;
            guard.get(&k).map(|e| e.position_ms)
        };

        let mut e = entry;
        e.updated_at_ms = now;
        e.finished = e.duration_ms > 0 && e.percent() >= 95;

        // 跳变判定必须在插入新值之前算，否则拿到的永远是新值本身
        let jumped = match prev_pos {
            Some(p) => (p - e.position_ms).abs() > SEEK_JUMP_MS,
            None => true, // 首次记录，值得落盘
        };

        {
            let mut guard = self.data.write().await;
            guard.insert(k, e.clone());
            // 超出上限：按最后观看时间淘汰最旧的
            if guard.len() > MAX_ENTRIES {
                let mut all: Vec<(String, i64)> = guard
                    .iter()
                    .map(|(k, v)| (k.clone(), v.updated_at_ms))
                    .collect();
                all.sort_by_key(|(_, t)| *t);
                let drop_n = guard.len() - MAX_ENTRIES;
                for (k, _) in all.into_iter().take(drop_n) {
                    guard.remove(&k);
                }
            }
        }

        // 节流：距上次落盘够久、或用户明显拖动、或刚看完，才写盘。
        // 这样崩溃时最多丢 5 秒进度，同时避免 mpv（250ms 一次推送）把磁盘打爆。
        let last = *self.last_save_ms.lock();
        let should_save = jumped || (now - last) >= SAVE_INTERVAL_MS || e.finished;

        if should_save {
            self.save().await;
            *self.last_save_ms.lock() = now;
        }
    }

    /// 读取某个剧的进度。
    pub async fn get(&self, site_key: &str, vod_id: &str) -> Option<HistoryEntry> {
        self.data
            .read()
            .await
            .get(&key_of(site_key, vod_id))
            .cloned()
    }

    /// 最近观看列表（按时间倒序）。
    pub async fn recent(&self, limit: usize) -> Vec<HistoryEntry> {
        let guard = self.data.read().await;
        let mut v: Vec<HistoryEntry> = guard.values().cloned().collect();
        v.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
        v.truncate(limit.min(MAX_ENTRIES));
        v
    }

    /// 删除一条记录。
    pub async fn remove(&self, site_key: &str, vod_id: &str) -> bool {
        let removed = self
            .data
            .write()
            .await
            .remove(&key_of(site_key, vod_id))
            .is_some();
        if removed {
            self.save().await;
        }
        removed
    }

    /// 清空全部历史。
    pub async fn clear(&self) -> usize {
        let mut guard = self.data.write().await;
        let n = guard.len();
        guard.clear();
        drop(guard);
        self.save().await;
        n
    }

    pub async fn count(&self) -> usize {
        self.data.read().await.len()
    }

    /// 落盘：先写临时文件再 rename，避免掉电导致半截 JSON。
    async fn save(&self) {
        let entries: Vec<HistoryEntry> = {
            let guard = self.data.read().await;
            let mut v: Vec<HistoryEntry> = guard.values().cloned().collect();
            v.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
            v
        };
        let file = HistoryFile { entries };
        let Ok(text) = serde_json::to_string(&file) else {
            return;
        };
        let tmp = self.path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
    }
}

fn key_of(site_key: &str, vod_id: &str) -> String {
    format!("{site_key}|{vod_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(name: &str, pos: i64, dur: i64) -> HistoryEntry {
        HistoryEntry {
            site_key: "site_a".into(),
            vod_id: format!("id_{name}"),
            vod_name: name.into(),
            pic: None,
            episode_name: "第1集".into(),
            episode_url: "http://x/1.m3u8".into(),
            source: None,
            position_ms: pos,
            duration_ms: dur,
            updated_at_ms: 0,
            finished: false,
        }
    }

    #[test]
    fn 旧历史缺少source字段仍可反序列化() {
        // 兼容已有 history.json：source 字段是后来新增的，旧数据没有它
        let old = serde_json::json!({
            "siteKey": "木偶",
            "vodId": "/index.php/vod/detail/id/9004.html",
            "vodName": "两京十五日",
            "episodeName": "第01集",
            "episodeUrl": "xxx__1",
            "positionMs": 1000,
            "durationMs": 0,
            "updatedAtMs": 1,
            "finished": false
        });
        let e: HistoryEntry = serde_json::from_value(old).expect("旧历史必须仍能读");
        assert!(e.source.is_none());
    }

    #[test]
    fn 历史记住线路名用于续播取流() {
        let mut e = mk("x", 1000, 0);
        e.source = Some("夸克无限#1".into());
        let s = serde_json::to_string(&e).unwrap();
        let back: HistoryEntry = serde_json::from_str(&s).unwrap();
        assert_eq!(back.source.as_deref(), Some("夸克无限#1"));
    }

    #[tokio::test]
    async fn 记录与读取() {
        let dir = std::env::temp_dir().join("mh-hist-a");
        let _ = std::fs::remove_dir_all(&dir);
        let s = HistoryStore::open(&dir).await.unwrap();

        s.record(mk("剧A", 60_000, 2_700_000)).await;
        let got = s.get("site_a", "id_剧A").await.expect("应能读到");
        assert_eq!(got.position_ms, 60_000);
        assert_eq!(got.percent(), 2); // 60000/2700000 ≈ 2%

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn 百分比与完成判定() {
        let mut e = mk("x", 2_600_000, 2_700_000);
        assert_eq!(e.percent(), 96);
        e.finished = e.percent() >= 95;
        assert!(e.finished, "96% 应判为看完");

        let e2 = mk("y", 1_000_000, 2_700_000);
        assert!(!e2.finished);
        assert_eq!(e2.percent(), 37);
    }

    #[tokio::test]
    async fn 时长未知时不做完成判定() {
        let e = mk("z", 100_000, 0);
        assert_eq!(e.percent(), 0, "时长未知应返回 0 而不是除零或 100");
    }

    #[tokio::test]
    async fn 最近列表按时间倒序() {
        let dir = std::env::temp_dir().join("mh-hist-b");
        let _ = std::fs::remove_dir_all(&dir);
        let s = HistoryStore::open(&dir).await.unwrap();

        s.record(mk("旧", 1000, 100_000)).await;
        tokio::time::sleep(std::time::Duration::from_millis(12)).await;
        s.record(mk("新", 2000, 100_000)).await;

        let r = s.recent(10).await;
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].vod_name, "新", "最新观看的应排第一");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn 删除与清空() {
        let dir = std::env::temp_dir().join("mh-hist-c");
        let _ = std::fs::remove_dir_all(&dir);
        let s = HistoryStore::open(&dir).await.unwrap();

        s.record(mk("a", 100, 1000)).await;
        s.record(mk("b", 100, 1000)).await;
        assert_eq!(s.count().await, 2);

        assert!(s.remove("site_a", "id_a").await);
        assert_eq!(s.count().await, 1);

        assert_eq!(s.clear().await, 1);
        assert_eq!(s.count().await, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn 持久化后能重新读出() {
        let dir = std::env::temp_dir().join("mh-hist-d");
        let _ = std::fs::remove_dir_all(&dir);
        {
            let s = HistoryStore::open(&dir).await.unwrap();
            s.record(mk("持久", 123_456, 999_999)).await;
            // 强制落盘
            s.save().await;
        }
        let s2 = HistoryStore::open(&dir).await.unwrap();
        let got = s2.get("site_a", "id_持久").await.expect("重启后应仍在");
        assert_eq!(got.position_ms, 123_456);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
