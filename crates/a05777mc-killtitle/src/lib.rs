//! Persistent kill-rank title plugin (`KillTitlePlugin`), ported from `KillTitlePlugin.jar`
//! and usable both statically and as a `cdylib` (`.so`).

use dashmap::{DashMap, DashSet};
use parking_lot::{Condvar, Mutex, RwLock};
use a05777mc_bedwars_api::{
    ArenaState, BedwarsApi, BedwarsArenaResetEvent, BedwarsGameEndEvent, BedwarsGameStartEvent,
    BedwarsPlayerKillEvent, BedwarsReconnectEvent,
};
use a05777mc_plugin::{
    declare_plugin, Cancellable, EventPriority, PlayerChatEvent, PlayerDeathEvent, PlayerJoinEvent,
    PlayerQuitEvent, PlayerRespawnEvent, PlayerSnapshot, PlayerWorldChangeEvent, Plugin,
    PluginContext, PluginMetadata, ServerHandle, ServiceRegistry, TaskScheduler,
    PLUGIN_API_VERSION,
};
use a05777mc_types::{ChatColor, ChatComponent, ServerLanguage};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

static KT_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Default relative JSON persistence path used by [`KillTitlePlugin::default()`].
pub const DEFAULT_DATA_PATH: &str = "data/kill_titles.json";

/// Maximum number of persisted player kill records retained in memory and on disk.
/// Prevents unbounded RAM and `kill_titles.json` growth under offline-mode random-UUID floods.
pub const MAX_PERSISTED_KILL_ENTRIES: usize = 50_000;

/// Delay (in ticks) after [`BedwarsGameEndEvent`] before resyncing KillTitle tablist teams
/// (`120` ticks = 6s, AFTER BedWars' 5s Ending celebration completes).
pub const GAME_END_RESYNC_DELAY_TICKS: u64 = 120;

/// Periodic timer interval (in ticks) for background disk flushes when kill counts are dirty
/// (`100` ticks = 5s).
pub const DISK_FLUSH_INTERVAL_TICKS: u64 = 100;

/// Delay (in ticks) after [`PlayerJoinEvent`] before coalesced KillTitle tablist sync starts.
const JOIN_SYNC_DELAY_TICKS: u64 = 20;

/// Maximum number of queued joiners processed per tick during a coalesced join-wave drain.
/// Spreads large bursts (e.g. 200 concurrent logins) smoothly across multiple ticks while
/// completing normal batches (`<= 25` players) in a single tick at `t + 20`.
pub const JOIN_SYNC_BATCH_LIMIT: usize = 25;

/// Ordered kill-rank tiers matching `KillTitlePlugin.jar`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub enum KillTitleTier {
    Newbie = 0,
    Warrior = 1,
    Elite = 2,
    God = 3,
}

impl KillTitleTier {
    /// All 4 scoreboard team identifiers used by kill-title display, in priority order.
    pub const ALL_TEAMS: [&'static str; 4] = [
        "kt_01_god",
        "kt_02_elite",
        "kt_03_warrior",
        "kt_04_newbie",
    ];

    /// Resolves the tier corresponding to `kills` total kills.
    pub const fn from_kills(kills: u64) -> Self {
        if kills >= 2000 {
            Self::God
        } else if kills >= 500 {
            Self::Elite
        } else if kills >= 100 {
            Self::Warrior
        } else {
            Self::Newbie
        }
    }

    /// Legacy-formatted chat & tablist prefix for this tier.
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Newbie => "§7[新兵]",
            Self::Warrior => "§a[悍将]",
            Self::Elite => "§b[精锐]",
            Self::God => "§e§l[战神]",
        }
    }

    /// Language-aware legacy-formatted chat & tablist prefix for this tier.
    pub const fn localized_prefix(self, lang: ServerLanguage) -> &'static str {
        if lang.is_en() {
            match self {
                Self::Newbie => "§7[Recruit]",
                Self::Warrior => "§a[Fighter]",
                Self::Elite => "§b[Elite]",
                Self::God => "§e§l[Warlord]",
            }
        } else {
            self.prefix()
        }
    }

    /// Language-aware legacy-formatted tablist prefix with trailing space (zero allocation).
    pub const fn localized_tablist_prefix(self, lang: ServerLanguage) -> &'static str {
        if lang.is_en() {
            match self {
                Self::Newbie => "§7[Recruit] ",
                Self::Warrior => "§a[Fighter] ",
                Self::Elite => "§b[Elite] ",
                Self::God => "§e§l[Warlord] ",
            }
        } else {
            match self {
                Self::Newbie => "§7[新兵] ",
                Self::Warrior => "§a[悍将] ",
                Self::Elite => "§b[精锐] ",
                Self::God => "§e§l[战神] ",
            }
        }
    }

    /// Display name used in rank-up broadcasts.
    pub const fn display_name(self) -> &'static str {
        self.prefix()
    }

    /// Language-aware display name used in rank-up broadcasts.
    pub const fn localized_display_name(self, lang: ServerLanguage) -> &'static str {
        self.localized_prefix(lang)
    }

    /// Scoreboard team identifier (`kt_01_god..kt_04_newbie`) controlling tablist sort & prefix.
    pub const fn team_name(self) -> &'static str {
        match self {
            Self::Newbie => "kt_04_newbie",
            Self::Warrior => "kt_03_warrior",
            Self::Elite => "kt_02_elite",
            Self::God => "kt_01_god",
        }
    }

    /// Vanilla 1.8.9 scoreboard team color index (`0..=15`).
    pub const fn color_id(self) -> i8 {
        match self {
            Self::Newbie => 7,  // Gray
            Self::Warrior => 10, // Green
            Self::Elite => 11,   // Aqua
            Self::God => 14,     // Yellow
        }
    }

    /// Plain text tag name without `§` color codes (for duplicate prefix detection).
    const fn plain_tag(self) -> &'static str {
        match self {
            Self::Newbie => "[新兵]",
            Self::Warrior => "[悍将]",
            Self::Elite => "[精锐]",
            Self::God => "[战神]",
        }
    }

    /// English plain text tag name without `§` color codes (for duplicate prefix detection).
    const fn plain_tag_en(self) -> &'static str {
        match self {
            Self::Newbie => "[Recruit]",
            Self::Warrior => "[Fighter]",
            Self::Elite => "[Elite]",
            Self::God => "[Warlord]",
        }
    }
}

#[derive(Default)]
struct FlushControl {
    pending: bool,
    shutdown: bool,
}

/// Deduplicated FIFO queue of newly joined players awaiting coalesced, chunked KillTitle sync.
#[derive(Default)]
struct PendingJoinQueue {
    order: VecDeque<Uuid>,
    queued: HashSet<Uuid>,
}

impl PendingJoinQueue {
    fn push(&mut self, uuid: Uuid) {
        if self.queued.insert(uuid) {
            self.order.push_back(uuid);
            self.compact_if_needed();
        }
    }

    fn remove(&mut self, uuid: Uuid) {
        if self.queued.remove(&uuid) {
            self.compact_if_needed();
        }
    }

    fn contains(&self, uuid: Uuid) -> bool {
        self.queued.contains(&uuid)
    }

    fn is_empty(&self) -> bool {
        self.queued.is_empty()
    }

    fn queued_snapshot(&self) -> HashSet<Uuid> {
        self.queued.clone()
    }

    fn pop_batch(&mut self, limit: usize) -> Vec<Uuid> {
        let mut batch = Vec::with_capacity(limit.min(self.queued.len()));
        while batch.len() < limit {
            let Some(uuid) = self.order.pop_front() else {
                break;
            };
            if self.queued.remove(&uuid) {
                batch.push(uuid);
            }
        }
        if self.queued.is_empty() {
            self.order.clear();
        }
        batch
    }

    fn clear(&mut self) {
        self.order.clear();
        self.queued.clear();
    }

    fn compact_if_needed(&mut self) {
        if self.order.len() > self.queued.len().saturating_mul(2).saturating_add(64) {
            let mut seen = HashSet::with_capacity(self.queued.len());
            self.order
                .retain(|id| self.queued.contains(id) && seen.insert(*id));
        }
    }
}

/// Delay (in ticks) after [`BedwarsReconnectEvent`] before verifying whether the player
/// stayed outside an active BedWars match and needs their `kt_*` tablist team restored.
const RECONNECT_VERIFY_DELAY_TICKS: u64 = 5;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
struct PersistedKillEntry {
    kills: u64,
    touched_seq: u64,
}

/// Enforces bounded capacity (`<= max_entries`) on `persisted` using veteran- and
/// online-preserving LRU eviction in `O(N)` expected time via `select_nth_unstable_by_key`.
///
/// Lock order invariant: caller holds `persisted` write lock (or owns a local merged map) and
/// MUST NOT hold any `online_cache` shard guard (`update_lock` / `save_lock` -> `persisted`
/// -> `online_cache`).
fn prune_persisted_locked(
    persisted: &mut HashMap<Uuid, PersistedKillEntry>,
    online_cache: &DashMap<Uuid, u64>,
    max_entries: usize,
    protect_uuid: Option<Uuid>,
) {
    if persisted.len() <= max_entries {
        return;
    }

    let batch = if max_entries >= 64 {
        (max_entries / 20).min(256)
    } else {
        0
    };
    let target = max_entries.saturating_sub(batch);
    let to_evict = persisted.len().saturating_sub(target);
    if to_evict == 0 {
        return;
    }

    // Snapshot currently online UUIDs once so we avoid O(N) DashMap shard lookups while
    // constructing eviction keys.
    let online_uuids: HashSet<Uuid> = if online_cache.is_empty() {
        HashSet::new()
    } else {
        online_cache.iter().map(|entry| *entry.key()).collect()
    };

    let mut candidates: Vec<(Uuid, (bool, u64, u64))> = persisted
        .iter()
        .filter_map(|(&uuid, entry)| {
            if Some(uuid) == protect_uuid {
                return None;
            }
            Some((
                uuid,
                (
                    online_uuids.contains(&uuid),
                    entry.kills,
                    entry.touched_seq,
                ),
            ))
        })
        .collect();

    if candidates.is_empty() {
        return;
    }

    let evict_count = to_evict.min(candidates.len());
    if evict_count < candidates.len() {
        let _ = candidates.select_nth_unstable_by_key(evict_count, |&(_, key)| key);
    }
    for (uuid, _) in candidates.into_iter().take(evict_count) {
        persisted.remove(&uuid);
    }
}

/// Shared runtime and persistence state for [`KillTitlePlugin`].
///
/// Lock order invariant: `update_lock` / `save_lock` -> `persisted` -> `online_cache`
/// (strict leaf lock; never acquire `persisted`, `update_lock`, or `save_lock` while holding
/// an `online_cache` shard guard).
struct KillTitleState {
    data_path: PathBuf,
    max_persisted_entries: usize,
    touch_seq: AtomicU64,
    online_cache: DashMap<Uuid, u64>,
    persisted: RwLock<HashMap<Uuid, PersistedKillEntry>>,
    /// O(N) per-target state: the KillTitle tier currently broadcast to synced lobby viewers
    /// (absent when suppressed in an active BedWars match or not yet broadcast).
    broadcast_tier: DashMap<Uuid, KillTitleTier>,
    /// O(N) per-viewer state: online unsuppressed viewers who have received the global
    /// `broadcast_tier` snapshot.
    synced_viewers: DashSet<Uuid>,
    /// Coalesced FIFO queue of newly joined players awaiting chunked KillTitle tablist sync.
    pending_join_sync: Mutex<PendingJoinQueue>,
    /// Coalescing flag ensuring at most one join-sync drain task is scheduled at a time.
    join_sync_scheduled: AtomicBool,
    /// Coalescing flags preventing overlapping full-server resync storms on rapid multi-player
    /// world transitions or arena ends.
    pending_world_resync: AtomicBool,
    pending_game_end_resync: AtomicBool,
    update_lock: Mutex<()>,
    save_lock: Mutex<()>,
    /// Set when `load_from_disk` encounters a non-`NotFound` I/O read failure (or fails to back up a
    /// corrupt file); prevents `save_to_disk_locked` from clobbering an unreadable existing file.
    load_failed: AtomicBool,
    dirty: AtomicBool,
    write_version: AtomicU64,
    flushed_version: AtomicU64,
    worker_running: AtomicBool,
    flush_lock: Mutex<FlushControl>,
    flush_cv: Condvar,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl KillTitleState {
    #[cfg(test)]
    fn new(data_path: PathBuf) -> Self {
        Self::with_max_persisted_entries(data_path, MAX_PERSISTED_KILL_ENTRIES)
    }

    fn with_max_persisted_entries(data_path: PathBuf, max_persisted_entries: usize) -> Self {
        Self {
            data_path,
            max_persisted_entries: max_persisted_entries.max(1),
            touch_seq: AtomicU64::new(0),
            online_cache: DashMap::new(),
            persisted: RwLock::new(HashMap::new()),
            broadcast_tier: DashMap::new(),
            synced_viewers: DashSet::new(),
            pending_join_sync: Mutex::new(PendingJoinQueue::default()),
            join_sync_scheduled: AtomicBool::new(false),
            pending_world_resync: AtomicBool::new(false),
            pending_game_end_resync: AtomicBool::new(false),
            update_lock: Mutex::new(()),
            save_lock: Mutex::new(()),
            load_failed: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            write_version: AtomicU64::new(0),
            flushed_version: AtomicU64::new(0),
            worker_running: AtomicBool::new(false),
            flush_lock: Mutex::new(FlushControl::default()),
            flush_cv: Condvar::new(),
            worker: Mutex::new(None),
        }
    }

    fn next_touch_seq(&self) -> u64 {
        self.touch_seq.fetch_add(1, Ordering::Relaxed)
    }

    fn enqueue_pending_join(&self, uuid: Uuid) {
        self.pending_join_sync.lock().push(uuid);
    }

    fn remove_pending_join(&self, uuid: Uuid) {
        self.pending_join_sync.lock().remove(uuid);
    }

    fn is_pending_join(&self, uuid: Uuid) -> bool {
        self.pending_join_sync.lock().contains(uuid)
    }

    fn is_pending_join_empty(&self) -> bool {
        self.pending_join_sync.lock().is_empty()
    }

    fn pending_join_snapshot(&self) -> HashSet<Uuid> {
        self.pending_join_sync.lock().queued_snapshot()
    }

    fn clear_pending_joins(&self) {
        self.pending_join_sync.lock().clear();
    }

    fn is_load_failed(&self) -> bool {
        self.load_failed.load(Ordering::Acquire)
    }

    fn clear_applied_for_player(&self, uuid: Uuid) {
        self.synced_viewers.remove(&uuid);
        self.broadcast_tier.remove(&uuid);
    }

    fn mark_viewer_unsynced(&self, uuid: Uuid) {
        self.synced_viewers.remove(&uuid);
    }

    fn is_player_synced(&self, uuid: Uuid) -> bool {
        let tier = self.get_tier(uuid);
        self.synced_viewers.contains(&uuid)
            && self.broadcast_tier.get(&uuid).is_some_and(|t| *t == tier)
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
            || self.flushed_version.load(Ordering::Acquire)
                < self.write_version.load(Ordering::Acquire)
    }

    fn start_background_flusher(self: &Arc<Self>) {
        let mut guard = self.worker.lock();
        if guard.is_some() {
            return;
        }
        {
            let mut ctrl = self.flush_lock.lock();
            ctrl.shutdown = false;
            ctrl.pending = false;
        }
        let state = Arc::clone(self);
        match std::thread::Builder::new()
            .name("a05777mc-killtitle-io".to_string())
            .spawn(move || loop {
                let should_exit = {
                    let mut ctrl = state.flush_lock.lock();
                    while !ctrl.shutdown && !ctrl.pending {
                        state.flush_cv.wait(&mut ctrl);
                    }
                    let exit = ctrl.shutdown;
                    ctrl.pending = false;
                    exit
                };
                state.flush_if_dirty();
                if should_exit {
                    break;
                }
            }) {
            Ok(handle) => {
                self.worker_running.store(true, Ordering::Release);
                *guard = Some(handle);
            }
            Err(err) => {
                tracing::warn!(error = %err, "启动击杀称号后台磁盘刷新线程失败，将在定时/卸载时回退保存");
            }
        }
    }

    fn request_async_flush(&self) {
        if self.worker_running.load(Ordering::Acquire) {
            let mut ctrl = self.flush_lock.lock();
            ctrl.pending = true;
            self.flush_cv.notify_one();
        } else {
            self.flush_if_dirty();
        }
    }

    fn stop_background_flusher_and_flush(&self) {
        {
            let mut ctrl = self.flush_lock.lock();
            ctrl.shutdown = true;
            ctrl.pending = true;
            self.flush_cv.notify_one();
        }
        let handle = self.worker.lock().take();
        if let Some(h) = handle {
            let _ = h.join();
        }
        self.worker_running.store(false, Ordering::Release);
        self.flush_if_dirty();
    }

    fn backup_corrupt_file(&self) -> std::io::Result<PathBuf> {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let file_name = self
            .data_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("kill_titles.json");
        let mut backup_path = self
            .data_path
            .with_file_name(format!("{file_name}.corrupt.{ts}"));
        if backup_path.exists() {
            let seq = KT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            backup_path = self
                .data_path
                .with_file_name(format!("{file_name}.corrupt.{ts}.{seq}"));
        }
        std::fs::rename(&self.data_path, &backup_path)?;
        Ok(backup_path)
    }

    fn load_from_disk(&self) {
        match std::fs::read(&self.data_path) {
            Ok(raw_bytes) => {
                let parsed = std::str::from_utf8(&raw_bytes)
                    .map_err(|err| format!("无效 UTF-8 编码: {err}"))
                    .and_then(|raw| {
                        serde_json::from_str::<BTreeMap<Uuid, u64>>(raw)
                            .map_err(|err| format!("JSON 解析失败: {err}"))
                    });
                match parsed {
                    Ok(entries) => {
                        let parsed_len = entries.len();
                        let compacted = {
                            let mut map = self.persisted.write();
                            map.clear();
                            for (uuid, kills) in entries {
                                if kills > 0 {
                                    map.insert(
                                        uuid,
                                        PersistedKillEntry {
                                            kills,
                                            touched_seq: self.next_touch_seq(),
                                        },
                                    );
                                }
                            }
                            let loaded_len = map.len();
                            prune_persisted_locked(
                                &mut map,
                                &self.online_cache,
                                self.max_persisted_entries,
                                None,
                            );
                            if map.len() < loaded_len {
                                map.shrink_to(self.max_persisted_entries);
                                tracing::warn!(
                                    path = %self.data_path.display(),
                                    loaded = loaded_len,
                                    retained = map.len(),
                                    cap = self.max_persisted_entries,
                                    "kill_titles.json 条目数超过上限，已按在线与高击杀优先策略裁剪"
                                );
                            }
                            map.len() < parsed_len
                        };
                        self.load_failed.store(false, Ordering::Release);
                        if compacted {
                            self.write_version.fetch_add(1, Ordering::AcqRel);
                            self.dirty.store(true, Ordering::Release);
                        }
                    }
                    Err(parse_err) => {
                        self.persisted.write().clear();
                        match self.backup_corrupt_file() {
                            Ok(backup_path) => {
                                self.load_failed.store(false, Ordering::Release);
                                tracing::warn!(
                                    path = %self.data_path.display(),
                                    backup = %backup_path.display(),
                                    error = %parse_err,
                                    "解析 kill_titles.json 失败，已备份损坏文件并使用空战绩记录"
                                );
                            }
                            Err(backup_err) => {
                                self.load_failed.store(true, Ordering::Release);
                                tracing::error!(
                                    path = %self.data_path.display(),
                                    parse_error = %parse_err,
                                    backup_error = %backup_err,
                                    "kill_titles.json 已损坏且备份失败，已启用写入保护防止覆盖原文件"
                                );
                            }
                        }
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.persisted.write().clear();
                self.load_failed.store(false, Ordering::Release);
            }
            Err(err) => {
                self.load_failed.store(true, Ordering::Release);
                tracing::error!(
                    path = %self.data_path.display(),
                    error = %err,
                    "读取 kill_titles.json 发生 I/O 错误，已启用写入保护（拒绝覆盖现有数据文件）"
                );
            }
        }
    }

    fn flush_if_dirty(&self) -> bool {
        let _io_guard = self.save_lock.lock();
        if !self.dirty.swap(false, Ordering::AcqRel) {
            return false;
        }
        let target_ver = self.write_version.load(Ordering::Acquire);
        if !self.save_to_disk_locked() {
            self.dirty.store(true, Ordering::Release);
            return false;
        }
        self.flushed_version
            .fetch_max(target_ver, Ordering::Release);
        true
    }

    fn save_to_disk_locked(&self) -> bool {
        if self.is_load_failed() {
            tracing::error!(
                path = %self.data_path.display(),
                "拒绝写入 kill_titles.json：初始读取失败保护已激活，防止覆盖不可读数据文件"
            );
            return false;
        }

        let snapshot: BTreeMap<Uuid, u64> = {
            let mut merged = {
                let persisted = self.persisted.read();
                if persisted.len() <= self.max_persisted_entries {
                    persisted.clone()
                } else {
                    drop(persisted);
                    let mut persisted = self.persisted.write();
                    prune_persisted_locked(
                        &mut persisted,
                        &self.online_cache,
                        self.max_persisted_entries,
                        None,
                    );
                    persisted.clone()
                }
            };
            for entry in self.online_cache.iter() {
                let uuid = *entry.key();
                let kills = *entry.value();
                if kills > 0 {
                    merged
                        .entry(uuid)
                        .and_modify(|existing| existing.kills = existing.kills.max(kills))
                        .or_insert_with(|| PersistedKillEntry {
                            kills,
                            touched_seq: self.next_touch_seq(),
                        });
                } else {
                    merged.remove(&uuid);
                }
            }
            prune_persisted_locked(
                &mut merged,
                &self.online_cache,
                self.max_persisted_entries,
                None,
            );
            merged
                .into_iter()
                .filter(|(_, entry)| entry.kills > 0)
                .map(|(uuid, entry)| (uuid, entry.kills))
                .collect()
        };

        if let Some(parent) = self.data_path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(err) = std::fs::create_dir_all(parent) {
                    tracing::warn!(
                        path = %parent.display(),
                        error = %err,
                        "创建击杀称号数据目录失败"
                    );
                    return false;
                }
            }
        }

        match serde_json::to_string_pretty(&snapshot) {
            Ok(json) => {
                let seq = KT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
                let file_name = self
                    .data_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("kill_titles.json");
                let tmp_path = self
                    .data_path
                    .with_file_name(format!("{file_name}.tmp.{}.{seq}", std::process::id()));

                let write_and_rename = (|| -> std::io::Result<()> {
                    let mut file = std::fs::File::create(&tmp_path)?;
                    file.write_all(json.as_bytes())?;
                    file.sync_all()?;
                    drop(file);
                    std::fs::rename(&tmp_path, &self.data_path)?;
                    Ok(())
                })();

                if let Err(err) = write_and_rename {
                    let _ = std::fs::remove_file(&tmp_path);
                    tracing::warn!(
                        path = %self.data_path.display(),
                        error = %err,
                        "保存 kill_titles.json 失败"
                    );
                    return false;
                }

                #[cfg(unix)]
                {
                    let parent_dir = self
                        .data_path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("."));
                    if let Ok(dir) = std::fs::File::open(parent_dir) {
                        if let Err(err) = dir.sync_all() {
                            tracing::debug!(
                                path = %parent_dir.display(),
                                error = %err,
                                "同步 kill_titles.json 父目录元数据失败"
                            );
                        }
                    }
                }
                true
            }
            Err(err) => {
                tracing::warn!(error = %err, "序列化击杀称号数据失败");
                false
            }
        }
    }

    fn load_player_into_cache(&self, uuid: Uuid) -> u64 {
        let _guard = self.update_lock.lock();
        let persisted_val = {
            let mut persisted = self.persisted.write();
            if let Some(entry) = persisted.get_mut(&uuid) {
                entry.touched_seq = self.next_touch_seq();
                entry.kills
            } else {
                0
            }
        };
        *self.online_cache.entry(uuid).or_insert(persisted_val)
    }

    fn drop_player_from_cache(&self, uuid: Uuid) {
        let _guard = self.update_lock.lock();
        if let Some((_, kills)) = self.online_cache.remove(&uuid) {
            let mut persisted = self.persisted.write();
            if kills == 0 {
                persisted.remove(&uuid);
            } else {
                persisted.insert(
                    uuid,
                    PersistedKillEntry {
                        kills,
                        touched_seq: self.next_touch_seq(),
                    },
                );
                prune_persisted_locked(
                    &mut persisted,
                    &self.online_cache,
                    self.max_persisted_entries,
                    Some(uuid),
                );
            }
        }
    }

    fn get_kills(&self, uuid: Uuid) -> u64 {
        if let Some(entry) = self.online_cache.get(&uuid) {
            return *entry;
        }
        self.persisted
            .read()
            .get(&uuid)
            .map_or(0, |entry| entry.kills)
    }

    fn get_tier(&self, uuid: Uuid) -> KillTitleTier {
        KillTitleTier::from_kills(self.get_kills(uuid))
    }

    fn increment_kill(&self, uuid: Uuid) -> (u64, KillTitleTier, KillTitleTier) {
        let (new_kills, old_tier, new_tier) = {
            let _guard = self.update_lock.lock();
            let old_kills = self.get_kills(uuid);
            let old_tier = KillTitleTier::from_kills(old_kills);
            let new_kills = old_kills.saturating_add(1);
            let new_tier = KillTitleTier::from_kills(new_kills);

            if self.online_cache.contains_key(&uuid) {
                self.online_cache.insert(uuid, new_kills);
            }
            {
                let mut persisted = self.persisted.write();
                persisted.insert(
                    uuid,
                    PersistedKillEntry {
                        kills: new_kills,
                        touched_seq: self.next_touch_seq(),
                    },
                );
                prune_persisted_locked(
                    &mut persisted,
                    &self.online_cache,
                    self.max_persisted_entries,
                    Some(uuid),
                );
            }
            (new_kills, old_tier, new_tier)
        };
        // Mark dirty without blocking the main tick/event thread on synchronous disk I/O.
        // Milestone tier rank-ups promptly wake the background flusher while normal kills
        // coalesce onto the periodic background flush timer and `on_disable`.
        self.write_version.fetch_add(1, Ordering::AcqRel);
        self.dirty.store(true, Ordering::Release);
        if new_tier > old_tier {
            self.request_async_flush();
        }

        (new_kills, old_tier, new_tier)
    }
}

/// Persistent kill-count rank title plugin (`[新兵]`, `[悍将]`, `[精锐]`, `[战神]`).
pub struct KillTitlePlugin {
    state: Arc<KillTitleState>,
}

impl Drop for KillTitlePlugin {
    fn drop(&mut self) {
        self.state.stop_background_flusher_and_flush();
    }
}

impl Default for KillTitlePlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl KillTitlePlugin {
    /// Creates a [`KillTitlePlugin`] persisting to `data/kill_titles.json`.
    pub fn new() -> Self {
        Self::with_data_path(DEFAULT_DATA_PATH)
    }

    /// Creates a [`KillTitlePlugin`] persisting to a custom JSON path.
    pub fn with_data_path(path: impl Into<PathBuf>) -> Self {
        Self::with_max_persisted_entries(path, MAX_PERSISTED_KILL_ENTRIES)
    }

    /// Creates a [`KillTitlePlugin`] persisting to a custom JSON path with a custom maximum
    /// persisted player capacity (clamped to at least `1`).
    pub fn with_max_persisted_entries(
        path: impl Into<PathBuf>,
        max_persisted_entries: usize,
    ) -> Self {
        Self {
            state: Arc::new(KillTitleState::with_max_persisted_entries(
                path.into(),
                max_persisted_entries,
            )),
        }
    }

    /// Returns the path of the JSON file backing this plugin's kill counts.
    pub fn data_path(&self) -> &Path {
        &self.state.data_path
    }

    /// Returns the maximum number of persisted player kill records retained in memory and on disk.
    pub fn max_persisted_entries(&self) -> usize {
        self.state.max_persisted_entries
    }

    /// Returns the total recorded kills for `uuid`.
    pub fn get_kills(&self, uuid: Uuid) -> u64 {
        self.state.get_kills(uuid)
    }

    /// Returns the current [`KillTitleTier`] for `uuid`.
    pub fn get_tier(&self, uuid: Uuid) -> KillTitleTier {
        self.state.get_tier(uuid)
    }

    /// Returns `true` if there are kill-count updates waiting to be flushed to disk.
    pub fn is_dirty(&self) -> bool {
        self.state.is_dirty()
    }

    /// Deterministically flushes pending dirty kill counts to disk immediately.
    /// Returns `true` if a flush was written.
    pub fn flush_now(&self) -> bool {
        self.state.flush_if_dirty()
    }
}

impl Plugin for KillTitlePlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-killtitle".to_string(),
            name: "KillTitle".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "Automatic chat and tablist kill-milestone titles".to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        self.state.load_from_disk();
        self.state.start_background_flusher();

        // Populate cache for any players already online when dynamically loaded
        for p in ctx.server.online_players() {
            self.state.load_player_into_cache(p.uuid);
        }
        resync_unsynced_players(ctx.server.as_ref(), &ctx.services, &self.state);

        // 0. Periodic debounced background disk flush (never blocks the tick thread)
        {
            let state = Arc::clone(&self.state);
            ctx.schedule_timer(
                DISK_FLUSH_INTERVAL_TICKS,
                DISK_FLUSH_INTERVAL_TICKS,
                move |_srv| {
                    if state.is_dirty() {
                        state.request_async_flush();
                    }
                },
            );
        }

        // 1. PlayerJoinEvent: cache kills & enqueue into coalesced, chunked 20-tick sync queue
        {
            let state = Arc::clone(&self.state);
            let services = Arc::clone(&ctx.services);
            let scheduler = Arc::clone(&ctx.scheduler);
            let plugin_id = ctx.plugin_id.clone();

            ctx.register_listener::<PlayerJoinEvent, _>(EventPriority::Normal, move |ev| {
                let uuid = ev.uuid;
                state.load_player_into_cache(uuid);
                state.clear_applied_for_player(uuid);
                state.enqueue_pending_join(uuid);

                if state
                    .join_sync_scheduled
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    schedule_join_sync_drain(
                        JOIN_SYNC_DELAY_TICKS,
                        &scheduler,
                        &plugin_id,
                        &services,
                        &state,
                    );
                }
            });
        }

        // 2. PlayerWorldChangeEvent & PlayerRespawnEvent:
        //    immediate sync when returning to a lobby world + coalesced 20-tick follow-up sync
        {
            let state = Arc::clone(&self.state);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            let scheduler = Arc::clone(&ctx.scheduler);
            let plugin_id = ctx.plugin_id.clone();

            ctx.register_listener::<PlayerWorldChangeEvent, _>(EventPriority::Normal, move |ev| {
                let uuid = ev.uuid;
                if is_lobby_world(&ev.to_world) {
                    if is_lobby_world(&ev.from_world) && state.is_pending_join(uuid) {
                        // Initial login transfer between lobby worlds (e.g. default "world" ->
                        // "bw_lobby"): keep player in the coalesced join-sync queue so large
                        // join waves never bypass chunking.
                        return;
                    }
                    state.remove_pending_join(uuid);
                    state.mark_viewer_unsynced(uuid);
                    if !is_lobby_world(&ev.from_world) {
                        // Crossing from an arena/non-lobby world back to lobby: ensure immediate
                        // re-broadcast without emitting speculative removal packets.
                        state.broadcast_tier.remove(&uuid);
                    }
                    sync_player_and_viewers(uuid, server.as_ref(), &services, &state);
                } else {
                    // Leaving lobby for a waiting arena: preserve `broadcast_tier` so a subsequent
                    // `BedwarsGameStartEvent` removes the exact 1 known team cleanly.
                    state.mark_viewer_unsynced(uuid);
                }
                if !state.pending_world_resync.swap(true, Ordering::AcqRel) {
                    let state_task = Arc::clone(&state);
                    let services_task = Arc::clone(&services);
                    scheduler.run_later(&plugin_id, 20, move |srv| {
                        state_task.pending_world_resync.store(false, Ordering::Release);
                        resync_unsynced_players(srv, &services_task, &state_task);
                    });
                }
            });
        }

        {
            let state = Arc::clone(&self.state);
            let services = Arc::clone(&ctx.services);
            let scheduler = Arc::clone(&ctx.scheduler);
            let plugin_id = ctx.plugin_id.clone();

            ctx.register_listener::<PlayerRespawnEvent, _>(EventPriority::Normal, move |ev| {
                let uuid = ev.uuid;
                let state_task = Arc::clone(&state);
                let services_task = Arc::clone(&services);
                scheduler.run_later(&plugin_id, 20, move |srv| {
                    refresh_player_team(uuid, srv, &services_task, &state_task);
                });
            });
        }

        // 3. BedwarsGameStartEvent, BedwarsReconnectEvent, BedwarsGameEndEvent & BedwarsArenaResetEvent:
        //    suppress/clear kt_* during active BedWars matches (Playing/Ending/Restarting) and restore post-match
        {
            let state = Arc::clone(&self.state);
            let services = Arc::clone(&ctx.services);
            let server = Arc::clone(&ctx.server);

            ctx.register_listener::<BedwarsGameStartEvent, _>(EventPriority::Normal, move |ev| {
                let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() else {
                    return;
                };
                let online = server.online_players();
                let arena_players: Vec<_> = online
                    .iter()
                    .filter(|p| {
                        bw_api.player_arena(p.uuid).as_deref() == Some(ev.arena_id.as_str())
                    })
                    .collect();
                if arena_players.is_empty() {
                    return;
                }

                for target in &arena_players {
                    state.synced_viewers.remove(&target.uuid);
                    state.remove_pending_join(target.uuid);
                    if let Some((_, old_tier)) = state.broadcast_tier.remove(&target.uuid) {
                        let team = old_tier.team_name();
                        // Remove across ALL online viewers (including recently-unsynced viewers in
                        // other waiting rooms whose clients still carry `target` in `kt_*`).
                        // `remove_tablist_team_entry` is an O(1) no-op if not present on a viewer.
                        for viewer in &online {
                            server.remove_tablist_team_entry(viewer.uuid, team, &target.username);
                        }
                    }
                }
            });
        }
        {
            let state = Arc::clone(&self.state);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            let scheduler = Arc::clone(&ctx.scheduler);
            let plugin_id = ctx.plugin_id.clone();

            ctx.register_listener::<BedwarsReconnectEvent, _>(EventPriority::Monitor, move |ev| {
                if ev.is_cancelled() {
                    return;
                }
                let Some(reconnected) = server.get_player(ev.player_uuid) else {
                    return;
                };
                state.synced_viewers.remove(&ev.player_uuid);
                state.remove_pending_join(ev.player_uuid);
                let old_tier = state
                    .broadcast_tier
                    .remove(&ev.player_uuid)
                    .map(|(_, t)| t);
                let online = server.online_players();
                if let Some(tier) = old_tier {
                    let team = tier.team_name();
                    for viewer in &online {
                        server.remove_tablist_team_entry(viewer.uuid, team, &reconnected.username);
                    }
                }
                if let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() {
                    for other in &online {
                        if other.uuid != ev.player_uuid
                            && bw_api.player_arena(other.uuid).as_deref()
                                == Some(ev.arena_id.as_str())
                        {
                            if let Some(other_tier) =
                                state.broadcast_tier.get(&other.uuid).map(|r| *r)
                            {
                                server.remove_tablist_team_entry(
                                    ev.player_uuid,
                                    other_tier.team_name(),
                                    &other.username,
                                );
                            }
                        }
                    }
                }
                // Guard against post-event rejoin failure leaving the player in lobby without kt_* teams
                let player_uuid = ev.player_uuid;
                let state_task = Arc::clone(&state);
                let services_task = Arc::clone(&services);
                scheduler.run_later(&plugin_id, RECONNECT_VERIFY_DELAY_TICKS, move |srv| {
                    if !is_in_active_bedwars_match(player_uuid, &services_task) {
                        sync_player_and_viewers(player_uuid, srv, &services_task, &state_task);
                    }
                });
            });
        }
        {
            let state = Arc::clone(&self.state);
            let services = Arc::clone(&ctx.services);
            let scheduler = Arc::clone(&ctx.scheduler);
            let plugin_id = ctx.plugin_id.clone();

            ctx.register_listener::<BedwarsGameEndEvent, _>(EventPriority::Normal, move |_ev| {
                if !state.pending_game_end_resync.swap(true, Ordering::AcqRel) {
                    let state_task = Arc::clone(&state);
                    let services_task = Arc::clone(&services);
                    scheduler.run_later(&plugin_id, GAME_END_RESYNC_DELAY_TICKS, move |srv| {
                        state_task
                            .pending_game_end_resync
                            .store(false, Ordering::Release);
                        resync_unsynced_players(srv, &services_task, &state_task);
                    });
                }
            });
        }
        {
            let state = Arc::clone(&self.state);
            let services = Arc::clone(&ctx.services);
            let server = Arc::clone(&ctx.server);

            ctx.register_listener::<BedwarsArenaResetEvent, _>(EventPriority::Monitor, move |_ev| {
                resync_unsynced_players(server.as_ref(), &services, &state);
            });
        }

        // 4. PlayerQuitEvent: O(1) state cleanup & single-team removal across synced viewers
        {
            let state = Arc::clone(&self.state);
            let server = Arc::clone(&ctx.server);

            ctx.register_listener::<PlayerQuitEvent, _>(EventPriority::Normal, move |ev| {
                state.drop_player_from_cache(ev.uuid);
                state.remove_pending_join(ev.uuid);
                state.synced_viewers.remove(&ev.uuid);
                if let Some((_, old_tier)) = state.broadcast_tier.remove(&ev.uuid) {
                    let team = old_tier.team_name();
                    for viewer in server.online_players() {
                        if viewer.uuid != ev.uuid && state.synced_viewers.contains(&viewer.uuid) {
                            server.remove_tablist_team_entry(viewer.uuid, team, &ev.username);
                        }
                    }
                }
            });
        }

        // 5. PlayerChatEvent: prepend tier prefix if not cancelled & not already prefixed
        {
            let state = Arc::clone(&self.state);
            let server = Arc::clone(&ctx.server);

            ctx.register_listener::<PlayerChatEvent, _>(EventPriority::High, move |ev| {
                if ev.is_cancelled() {
                    return;
                }
                let tier = state.get_tier(ev.uuid);
                let prefix = tier.localized_prefix(server.language());
                match ev.formatted.take() {
                    Some(existing) => {
                        let plain = existing.to_plain_text();
                        if has_killtitle_prefix(&plain, &ev.username, &ev.message) {
                            ev.formatted = Some(existing);
                        } else {
                            // Attach both prefix and existing component to an unstyled root so
                            // tier color/bold formatting never bleeds into `existing`.
                            ev.formatted = Some(
                                ChatComponent::text("")
                                    .extra(ChatComponent::from_legacy_str(&format!("{prefix} ")))
                                    .extra(existing),
                            );
                        }
                    }
                    None => {
                        ev.formatted = Some(
                            ChatComponent::text("")
                                .extra(ChatComponent::from_legacy_str(&format!("{prefix} ")))
                                .extra(
                                    ChatComponent::text(format!("{}: ", ev.username))
                                        .color(ChatColor::White),
                                )
                                .extra(ChatComponent::text(&ev.message).color(ChatColor::Gray)),
                        );
                    }
                }
            });
        }

        // 6. BedwarsPlayerKillEvent: primary kill attribution inside BedWars arenas
        {
            let state = Arc::clone(&self.state);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);

            ctx.register_listener::<BedwarsPlayerKillEvent, _>(EventPriority::Monitor, move |ev| {
                let Some(killer_uuid) = ev.killer_uuid else {
                    return;
                };
                if killer_uuid == ev.victim_uuid {
                    return;
                }
                handle_recorded_kill(
                    killer_uuid,
                    ev.killer_name.as_deref(),
                    server.as_ref(),
                    &services,
                    &state,
                );
            });
        }

        // 7. PlayerDeathEvent: non-BedWars kill attribution (deduplicated against BedwarsApi)
        {
            let state = Arc::clone(&self.state);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);

            ctx.register_listener::<PlayerDeathEvent, _>(EventPriority::Monitor, move |ev| {
                let Some(killer_uuid) = ev.killer else {
                    return;
                };
                if killer_uuid == ev.uuid {
                    return;
                }
                if let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() {
                    if bw_api.player_arena(killer_uuid).is_some()
                        || bw_api.player_arena(ev.uuid).is_some()
                    {
                        return;
                    }
                }
                handle_recorded_kill(killer_uuid, None, server.as_ref(), &services, &state);
            });
        }

        Ok(())
    }

    fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        self.state.stop_background_flusher_and_flush();
        self.state.online_cache.clear();
        self.state.broadcast_tier.clear();
        self.state.synced_viewers.clear();
        self.state.clear_pending_joins();
        self.state
            .join_sync_scheduled
            .store(false, Ordering::Release);
        self.state
            .pending_world_resync
            .store(false, Ordering::Release);
        self.state
            .pending_game_end_resync
            .store(false, Ordering::Release);
        Ok(())
    }
}

fn handle_recorded_kill(
    killer_uuid: Uuid,
    fallback_name: Option<&str>,
    server: &dyn ServerHandle,
    services: &ServiceRegistry,
    state: &KillTitleState,
) {
    let (new_kills, old_tier, new_tier) = state.increment_kill(killer_uuid);
    if new_tier > old_tier {
        refresh_player_team(killer_uuid, server, services, state);
        let online = server.get_player(killer_uuid);
        let killer_name = online
            .as_ref()
            .map(|p| p.username.clone())
            .or_else(|| fallback_name.map(str::to_string))
            .unwrap_or_else(|| killer_uuid.to_string());
        let loc = online.as_ref().map(|p| p.location).unwrap_or_default();

        let lang = server.language();
        let rank_up_msg = if lang.is_en() {
            format!(
                "§6§l[RANK UP] §fCongratulations §e{killer_name} §fon reaching §a{new_kills} §fkills and unlocking {}§f!",
                new_tier.localized_display_name(lang)
            )
        } else {
            format!(
                "§6§l[升级] §f祝贺玩家 §e{killer_name} §f总击杀达到 §a{new_kills}§f，自动晋升为 {}§f！",
                new_tier.display_name()
            )
        };
        server.broadcast(ChatComponent::from_legacy_str(&rank_up_msg));
        server.play_sound(killer_uuid, "random.levelup", loc, 1.0, 1.0);
    }
}

fn has_killtitle_prefix(plain: &str, username: &str, message: &str) -> bool {
    let (header, stripped_message) = if !message.is_empty() {
        match plain.rfind(message) {
            Some(msg_idx) => (&plain[..msg_idx], true),
            None => (plain, false),
        }
    } else {
        (plain, false)
    };

    let prefix_region = if !username.is_empty() {
        let user_pos = if stripped_message {
            header.rfind(username)
        } else {
            header.find(username)
        };
        if let Some(idx) = user_pos {
            &header[..idx]
        } else if let Some((before_colon, _)) = header.split_once(": ") {
            before_colon
        } else {
            header.trim_start()
        }
    } else if let Some((before_colon, _)) = header.split_once(": ") {
        before_colon
    } else {
        header.trim_start()
    };

    [
        KillTitleTier::Newbie,
        KillTitleTier::Warrior,
        KillTitleTier::Elite,
        KillTitleTier::God,
    ]
    .iter()
    .any(|t| prefix_region.contains(t.plain_tag()) || prefix_region.contains(t.plain_tag_en()))
}

fn is_lobby_world(world: &str) -> bool {
    let lower = world.to_ascii_lowercase();
    lower == "bw_lobby" || lower.contains("lobby") || lower == "hub" || lower == "world"
}

fn is_in_active_bedwars_match(uuid: Uuid, services: &ServiceRegistry) -> bool {
    let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() else {
        return false;
    };
    let Some(arena_id) = bw_api.player_arena(uuid) else {
        return false;
    };
    bw_api.get_arena(&arena_id).is_some_and(|snap| {
        matches!(
            snap.state,
            ArenaState::Playing | ArenaState::Ending | ArenaState::Restarting
        )
    })
}

/// Builds the set of players currently inside an active BedWars match (`Playing`/`Ending`/`Restarting`),
/// hoisting the `BedwarsApi` lookup and deduplicating `get_arena` per unique arena ID.
fn collect_active_match_players(
    online: &[PlayerSnapshot],
    services: &ServiceRegistry,
) -> HashSet<Uuid> {
    let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() else {
        return HashSet::new();
    };
    let mut arena_active: HashMap<String, bool> = HashMap::new();
    let mut active = HashSet::new();
    for player in online {
        if let Some(arena_id) = bw_api.player_arena(player.uuid) {
            let is_active = if let Some(&cached) = arena_active.get(&arena_id) {
                cached
            } else {
                let val = bw_api.get_arena(&arena_id).is_some_and(|snap| {
                    matches!(
                        snap.state,
                        ArenaState::Playing | ArenaState::Ending | ArenaState::Restarting
                    )
                });
                arena_active.insert(arena_id, val);
                val
            };
            if is_active {
                active.insert(player.uuid);
            }
        }
    }
    active
}

fn send_team_update(
    viewer_uuid: Uuid,
    target_username: &str,
    old_tier: Option<KillTitleTier>,
    tier: KillTitleTier,
    prefix: &str,
    server: &dyn ServerHandle,
) {
    if let Some(old) = old_tier {
        if old != tier {
            server.remove_tablist_team_entry(viewer_uuid, old.team_name(), target_username);
        }
    }
    server.set_tablist_team(
        viewer_uuid,
        tier.team_name(),
        target_username,
        prefix,
        "",
        tier.color_id(),
    );
}

fn schedule_join_sync_drain(
    delay_ticks: u64,
    scheduler: &Arc<TaskScheduler>,
    plugin_id: &str,
    services: &Arc<ServiceRegistry>,
    state: &Arc<KillTitleState>,
) {
    let state_task = Arc::clone(state);
    let services_task = Arc::clone(services);
    let scheduler_task = Arc::clone(scheduler);
    let plugin_id_task = plugin_id.to_string();
    scheduler.run_later(plugin_id, delay_ticks, move |srv| {
        drain_pending_join_sync_batch(
            srv,
            &services_task,
            &state_task,
            &scheduler_task,
            &plugin_id_task,
        );
    });
}

fn drain_pending_join_sync_batch(
    server: &dyn ServerHandle,
    services: &Arc<ServiceRegistry>,
    state: &Arc<KillTitleState>,
    scheduler: &Arc<TaskScheduler>,
    plugin_id: &str,
) {
    let (batch, remaining_pending, has_more) = {
        let mut queue = state.pending_join_sync.lock();
        let batch = queue.pop_batch(JOIN_SYNC_BATCH_LIMIT);
        let has_more = !queue.is_empty();
        let remaining = if has_more {
            queue.queued_snapshot()
        } else {
            // Release scheduled flag while holding `queue` so concurrent enqueues never lose a wakeup.
            state.join_sync_scheduled.store(false, Ordering::Release);
            HashSet::new()
        };
        (batch, remaining, has_more)
    };

    if has_more {
        // Keep `join_sync_scheduled == true` and chain the next chunk for the very next tick.
        schedule_join_sync_drain(1, scheduler, plugin_id, services, state);
    } else if !state.is_pending_join_empty()
        && state
            .join_sync_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        // Defensive re-check after unlocking `queue` to guarantee zero lost wakeups.
        schedule_join_sync_drain(JOIN_SYNC_DELAY_TICKS, scheduler, plugin_id, services, state);
    }

    if !batch.is_empty() {
        sync_join_batch(&batch, &remaining_pending, server, services, state);
    }
}

fn sync_join_batch(
    batch: &[Uuid],
    remaining_pending: &HashSet<Uuid>,
    server: &dyn ServerHandle,
    services: &ServiceRegistry,
    state: &KillTitleState,
) {
    let pending: Vec<Uuid> = batch
        .iter()
        .copied()
        .filter(|&uuid| !state.is_player_synced(uuid))
        .collect();
    if pending.is_empty() {
        return;
    }

    // Snapshot online players and active BedWars match membership ONCE for the entire batch.
    let online = server.online_players();
    if online.is_empty() {
        return;
    }
    let active_match = collect_active_match_players(&online, services);

    let online_by_uuid: HashMap<Uuid, usize> = online
        .iter()
        .enumerate()
        .map(|(idx, p)| (p.uuid, idx))
        .collect();

    let mut batch_joiners: Vec<(&PlayerSnapshot, KillTitleTier, Option<KillTitleTier>, bool)> =
        Vec::with_capacity(pending.len());
    for uuid in pending {
        if active_match.contains(&uuid) {
            state.synced_viewers.remove(&uuid);
            continue;
        }
        let Some(&idx) = online_by_uuid.get(&uuid) else {
            continue;
        };
        let player = &online[idx];
        let tier = state.get_tier(uuid);
        let old_tier = state.broadcast_tier.insert(uuid, tier);
        let viewer_needs_sync = !state.synced_viewers.contains(&uuid);
        batch_joiners.push((player, tier, old_tier, viewer_needs_sync));
    }

    if batch_joiners.is_empty() {
        return;
    }

    let lang = server.language();

    // 1. Push each joiner whose tier changed/initialized to already-synced, unsuppressed viewers
    //    (disjoint from `viewer_needs_sync` joiners so we never duplicate work within the batch).
    let existing_synced_viewers: Vec<Uuid> = online
        .iter()
        .filter(|v| !active_match.contains(&v.uuid) && state.synced_viewers.contains(&v.uuid))
        .map(|v| v.uuid)
        .collect();

    if !existing_synced_viewers.is_empty() {
        for &(target, tier, old_tier, _) in &batch_joiners {
            if old_tier == Some(tier) {
                continue;
            }
            let prefix = tier.localized_tablist_prefix(lang);
            for &viewer_uuid in &existing_synced_viewers {
                send_team_update(
                    viewer_uuid,
                    &target.username,
                    old_tier,
                    tier,
                    prefix,
                    server,
                );
            }
        }
    }

    // 2. Sync every unsynced joiner in this batch with all non-suppressed online players
    //    (excluding still-queued future joiners not yet broadcast, since their own upcoming
    //    batch tick will push them to these newly-synced viewers with zero duplication).
    let viewers_to_sync: Vec<&PlayerSnapshot> = batch_joiners
        .iter()
        .filter(|&&(_, _, _, needs_sync)| needs_sync)
        .map(|&(p, ..)| p)
        .collect();

    if !viewers_to_sync.is_empty() {
        let targets: Vec<(&PlayerSnapshot, KillTitleTier)> = online
            .iter()
            .filter_map(|p| {
                if active_match.contains(&p.uuid) {
                    return None;
                }
                if let Some(bt) = state.broadcast_tier.get(&p.uuid) {
                    Some((p, *bt))
                } else if remaining_pending.contains(&p.uuid) {
                    None
                } else {
                    Some((p, state.get_tier(p.uuid)))
                }
            })
            .collect();

        for viewer in &viewers_to_sync {
            for &(target, tier) in &targets {
                server.set_tablist_team(
                    viewer.uuid,
                    tier.team_name(),
                    &target.username,
                    tier.localized_tablist_prefix(lang),
                    "",
                    tier.color_id(),
                );
            }
            state.synced_viewers.insert(viewer.uuid);
        }
    }
}

fn resync_unsynced_players(
    server: &dyn ServerHandle,
    services: &ServiceRegistry,
    state: &KillTitleState,
) {
    let online = server.online_players();
    if online.is_empty() {
        return;
    }

    let active_match = collect_active_match_players(&online, services);
    let pending_joins = state.pending_join_snapshot();
    let mut unsuppressed: Vec<(&PlayerSnapshot, KillTitleTier)> = Vec::with_capacity(online.len());
    let mut changed_targets: Vec<(usize, Option<KillTitleTier>)> = Vec::new();
    let mut unsynced_viewers: Vec<usize> = Vec::new();

    for player in &online {
        if active_match.contains(&player.uuid) {
            state.synced_viewers.remove(&player.uuid);
            continue;
        }
        // Leave newly joined players queued in `pending_join_sync` to the chunked join-wave
        // drain so concurrent world-resync timers cannot bypass `JOIN_SYNC_BATCH_LIMIT`.
        if pending_joins.contains(&player.uuid) {
            continue;
        }
        let tier = state.get_tier(player.uuid);
        let old_tier = state.broadcast_tier.get(&player.uuid).map(|r| *r);
        let idx = unsuppressed.len();
        unsuppressed.push((player, tier));
        if old_tier != Some(tier) {
            changed_targets.push((idx, old_tier));
        }
        if !state.synced_viewers.contains(&player.uuid) {
            unsynced_viewers.push(idx);
        }
    }

    if changed_targets.is_empty() && unsynced_viewers.is_empty() {
        return;
    }

    let lang = server.language();

    // 1. Update already-synced viewers with only the newly joined / returning / ranked-up targets.
    for &(target_idx, old_tier) in &changed_targets {
        let (target, tier) = unsuppressed[target_idx];
        let prefix = tier.localized_tablist_prefix(lang);
        for &(viewer, _) in &unsuppressed {
            if state.synced_viewers.contains(&viewer.uuid) {
                send_team_update(
                    viewer.uuid,
                    &target.username,
                    old_tier,
                    tier,
                    prefix,
                    server,
                );
            }
        }
        state.broadcast_tier.insert(target.uuid, tier);
    }

    // 2. Send the full unsuppressed snapshot to every viewer not yet in `synced_viewers`.
    if !unsynced_viewers.is_empty() {
        for &viewer_idx in &unsynced_viewers {
            let (viewer, _) = unsuppressed[viewer_idx];
            for &(target, tier) in &unsuppressed {
                server.set_tablist_team(
                    viewer.uuid,
                    tier.team_name(),
                    &target.username,
                    tier.localized_tablist_prefix(lang),
                    "",
                    tier.color_id(),
                );
            }
            state.synced_viewers.insert(viewer.uuid);
        }
    }
}

fn sync_player_and_viewers(
    uuid: Uuid,
    server: &dyn ServerHandle,
    services: &ServiceRegistry,
    state: &KillTitleState,
) {
    state.remove_pending_join(uuid);
    if is_in_active_bedwars_match(uuid, services) {
        state.synced_viewers.remove(&uuid);
        return;
    }
    let Some(target) = server.get_player(uuid) else {
        return;
    };
    let online = server.online_players();
    let active_match = collect_active_match_players(&online, services);
    if active_match.contains(&uuid) {
        state.synced_viewers.remove(&uuid);
        return;
    }

    let lang = server.language();
    let tier = state.get_tier(uuid);
    let prefix = tier.localized_tablist_prefix(lang);
    let old_tier = state.broadcast_tier.insert(uuid, tier);

    if old_tier != Some(tier) {
        for other in &online {
            if other.uuid == uuid || active_match.contains(&other.uuid) {
                continue;
            }
            if state.synced_viewers.contains(&other.uuid) {
                send_team_update(
                    other.uuid,
                    &target.username,
                    old_tier,
                    tier,
                    prefix,
                    server,
                );
            }
        }
    }

    if !state.synced_viewers.contains(&uuid) {
        let pending_joins = state.pending_join_snapshot();
        server.set_tablist_team(
            uuid,
            tier.team_name(),
            &target.username,
            prefix,
            "",
            tier.color_id(),
        );
        for other in &online {
            if other.uuid == uuid || active_match.contains(&other.uuid) {
                continue;
            }
            let other_tier = if let Some(bt) = state.broadcast_tier.get(&other.uuid) {
                *bt
            } else if pending_joins.contains(&other.uuid) {
                continue;
            } else {
                state.get_tier(other.uuid)
            };
            server.set_tablist_team(
                uuid,
                other_tier.team_name(),
                &other.username,
                other_tier.localized_tablist_prefix(lang),
                "",
                other_tier.color_id(),
            );
        }
        state.synced_viewers.insert(uuid);
    }
}

fn refresh_player_team(
    target_uuid: Uuid,
    server: &dyn ServerHandle,
    services: &ServiceRegistry,
    state: &KillTitleState,
) {
    let Some(target) = server.get_player(target_uuid) else {
        return;
    };
    if is_in_active_bedwars_match(target_uuid, services) {
        state.synced_viewers.remove(&target_uuid);
        return;
    }
    let tier = state.get_tier(target_uuid);
    let old_tier = state.broadcast_tier.get(&target_uuid).map(|r| *r);
    if old_tier == Some(tier) {
        return;
    }

    let online = server.online_players();
    let active_match = collect_active_match_players(&online, services);
    let prefix = tier.localized_tablist_prefix(server.language());

    for viewer in &online {
        if active_match.contains(&viewer.uuid) {
            continue;
        }
        send_team_update(
            viewer.uuid,
            &target.username,
            old_tier,
            tier,
            prefix,
            server,
        );
    }
    state.broadcast_tier.insert(target_uuid, tier);
}

#[cfg(test)]
fn refresh_player_team_for_viewer(
    target_uuid: Uuid,
    target_username: &str,
    viewer_uuid: Uuid,
    server: &dyn ServerHandle,
    services: &ServiceRegistry,
    state: &KillTitleState,
) {
    if is_in_active_bedwars_match(target_uuid, services)
        || is_in_active_bedwars_match(viewer_uuid, services)
    {
        return;
    }
    let tier = state.get_tier(target_uuid);
    let old_tier = state.broadcast_tier.get(&target_uuid).map(|r| *r);
    if state.synced_viewers.contains(&viewer_uuid) && old_tier == Some(tier) {
        return;
    }
    let prefix = format!("{} ", tier.prefix());
    send_team_update(viewer_uuid, target_username, old_tier, tier, &prefix, server);
}

declare_plugin!(KillTitlePlugin);

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_bedwars_api::{
        ArenaConfig, ArenaId, ArenaSnapshot, ArenaState, BedwarsMode, BedwarsPlayerStats,
        CosmeticHook, CustomTrapHandler, GamePhase, KillCause, LeaderboardEntry,
        LeaderboardMetric, PartyHook, PlaceholderProvider, ScoreboardProvider,
        ShopCategoryProvider, ShopItemDef, SpecialItemHandler, StatsStorageBackend, TeamColor,
        TeamUpgradeHandler,
    };
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::{DamageCause, PlayerSnapshot, PluginManager};
    use a05777mc_types::{BlockPos, BlockState, EntityId, GameMode, Location, ServerConfig};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::atomic::AtomicUsize;

    struct MockBedwarsApi {
        in_arena: RwLock<HashMap<Uuid, (ArenaId, ArenaState)>>,
        player_arena_calls: AtomicUsize,
    }

    impl MockBedwarsApi {
        fn new() -> Self {
            Self {
                in_arena: RwLock::new(HashMap::new()),
                player_arena_calls: AtomicUsize::new(0),
            }
        }

        fn set_player_arena(&self, uuid: Uuid, arena: &str, state: ArenaState) {
            self.in_arena
                .write()
                .insert(uuid, (arena.to_string(), state));
        }

        fn clear_player(&self, uuid: Uuid) {
            self.in_arena.write().remove(&uuid);
        }

        fn reset_call_count(&self) {
            self.player_arena_calls.store(0, Ordering::SeqCst);
        }

        fn player_arena_calls(&self) -> usize {
            self.player_arena_calls.load(Ordering::SeqCst)
        }
    }

    impl BedwarsApi for MockBedwarsApi {
        fn join_arena(&self, _: Uuid, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn join_mode(&self, _: Uuid, _: BedwarsMode) -> anyhow::Result<ArenaId> {
            Ok("a".into())
        }
        fn quick_join(&self, _: Uuid) -> anyhow::Result<ArenaId> {
            Ok("a".into())
        }
        fn leave_arena(&self, _: Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn rejoin_arena(&self, _: Uuid) -> anyhow::Result<ArenaId> {
            Ok("a".into())
        }
        fn spectate_arena(&self, _: Uuid, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn force_start(&self, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn force_stop(&self, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn arenas(&self) -> Vec<ArenaSnapshot> {
            Vec::new()
        }
        fn get_arena(&self, arena_id: &str) -> Option<ArenaSnapshot> {
            let state = self
                .in_arena
                .read()
                .values()
                .find(|(id, _)| id == arena_id)
                .map(|(_, st)| *st)?;
            Some(ArenaSnapshot {
                id: arena_id.to_string(),
                display_name: arena_id.to_string(),
                mode: BedwarsMode::Solo,
                state,
                phase: GamePhase::Initial,
                phase_remaining_secs: 0,
                countdown_secs: None,
                player_count: 1,
                max_players: 8,
                spectator_count: 0,
                teams: Vec::new(),
            })
        }
        fn online_in_mode(&self, _: BedwarsMode) -> usize {
            0
        }
        fn total_playing(&self) -> usize {
            0
        }
        fn player_arena(&self, player_uuid: Uuid) -> Option<ArenaId> {
            self.player_arena_calls.fetch_add(1, Ordering::SeqCst);
            self.in_arena
                .read()
                .get(&player_uuid)
                .map(|(id, _)| id.clone())
        }
        fn player_team(&self, _: Uuid) -> Option<TeamColor> {
            None
        }
        fn get_stats(&self, _: Uuid) -> Option<BedwarsPlayerStats> {
            None
        }
        fn top_leaderboard(&self, _: LeaderboardMetric, _: usize) -> Vec<LeaderboardEntry> {
            Vec::new()
        }
        fn open_item_shop(&self, _: Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn open_upgrades_shop(&self, _: Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn open_quick_buy_editor(&self, _: Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn register_shop_item(&self, _: ShopItemDef) {}
        fn register_shop_category(&self, _: Arc<dyn ShopCategoryProvider>) {}
        fn register_team_upgrade(&self, _: Arc<dyn TeamUpgradeHandler>) {}
        fn register_trap_handler(&self, _: Arc<dyn CustomTrapHandler>) {}
        fn register_special_item_handler(&self, _: Arc<dyn SpecialItemHandler>) {}
        fn register_cosmetic_hook(&self, _: Arc<dyn CosmeticHook>) {}
        fn register_scoreboard_provider(&self, _: Arc<dyn ScoreboardProvider>) {}
        fn register_placeholder_provider(&self, _: Arc<dyn PlaceholderProvider>) {}
        fn set_party_hook(&self, _: Arc<dyn PartyHook>) {}
        fn set_stats_storage(&self, _: Arc<dyn StatsStorageBackend>) {}
        fn register_arena(&self, _: ArenaConfig) -> anyhow::Result<()> {
            Ok(())
        }
        fn reload_arenas(&self) -> anyhow::Result<usize> {
            Ok(0)
        }
    }

    fn sock() -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565)
    }

    #[test]
    fn tier_thresholds() {
        assert_eq!(KillTitleTier::from_kills(0), KillTitleTier::Newbie);
        assert_eq!(KillTitleTier::from_kills(99), KillTitleTier::Newbie);
        assert_eq!(KillTitleTier::from_kills(100), KillTitleTier::Warrior);
        assert_eq!(KillTitleTier::from_kills(499), KillTitleTier::Warrior);
        assert_eq!(KillTitleTier::from_kills(500), KillTitleTier::Elite);
        assert_eq!(KillTitleTier::from_kills(1999), KillTitleTier::Elite);
        assert_eq!(KillTitleTier::from_kills(2000), KillTitleTier::God);

        assert_eq!(KillTitleTier::Newbie.team_name(), "kt_04_newbie");
        assert_eq!(KillTitleTier::Warrior.team_name(), "kt_03_warrior");
        assert_eq!(KillTitleTier::Elite.team_name(), "kt_02_elite");
        assert_eq!(KillTitleTier::God.team_name(), "kt_01_god");
    }

    #[test]
    fn elite_and_god_rankups() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("elite_god.json");
        let p_elite = Uuid::new_v4();
        let p_god = Uuid::new_v4();
        let victim = Uuid::new_v4();
        std::fs::write(
            &data_path,
            format!(r#"{{"{p_elite}": 499, "{p_god}": 1999}}"#),
        )
        .unwrap();

        let server = Arc::new(MockServerHandle::new());
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            p_elite,
            "Ace",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            p_god,
            "Legend",
            Location::default(),
            sock(),
        ));

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        manager.events().fire(&mut PlayerDeathEvent {
            uuid: victim,
            killer: Some(p_elite),
            cause: DamageCause::Melee,
            death_message: None,
            keep_inventory: false,
        });
        manager.events().fire(&mut PlayerDeathEvent {
            uuid: victim,
            killer: Some(p_god),
            cause: DamageCause::Projectile,
            death_message: None,
            keep_inventory: false,
        });

        let broadcasts = server.broadcasts();
        assert_eq!(broadcasts.len(), 2);
        assert!(broadcasts[0].to_plain_text().contains("[精锐]"));
        assert!(broadcasts[1].to_plain_text().contains("[战神]"));

        assert!(server
            .tablist_teams()
            .iter()
            .any(|(_, team, target, ..)| target == "Ace" && team == "kt_02_elite"));
        assert!(server
            .tablist_teams()
            .iter()
            .any(|(_, team, target, ..)| target == "Legend" && team == "kt_01_god"));

        manager.disable_all();
    }

    #[test]
    fn kills_dedup_rankup_chat_teams_and_json_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("kill_titles.json");

        let killer = Uuid::new_v4();
        let victim = Uuid::new_v4();
        let viewer = Uuid::new_v4();

        // Pre-seed 99 kills for killer so next kill ranks up to Warrior (100)
        std::fs::write(&data_path, format!(r#"{{"{killer}": 99}}"#)).unwrap();

        let server = Arc::new(MockServerHandle::new());
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            killer,
            "Killer",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            victim,
            "Victim",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(3),
            viewer,
            "Viewer",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());

        let mut manager = PluginManager::new();
        let bw_service: Arc<dyn BedwarsApi> = Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>;
        manager.services().register(bw_service);

        let plugin = KillTitlePlugin::with_data_path(&data_path);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Pre-existing online players were synced on enable; clear and verify Join's 20-tick delay
        assert!(!server.tablist_teams().is_empty());
        server.clear_recorded();

        // Join fires 20-tick delayed refresh
        manager.events().fire(&mut PlayerJoinEvent {
            uuid: killer,
            username: "Killer".to_string(),
            join_message: None,
        });
        assert!(server.tablist_teams().is_empty());
        manager.scheduler().tick(19, server.as_ref());
        assert!(server.tablist_teams().is_empty());
        manager.scheduler().tick(20, server.as_ref());
        assert!(server
            .tablist_teams()
            .iter()
            .any(|(_, team, target, ..)| target == "Killer" && team == "kt_04_newbie"));

        // Chat before rank-up -> [新兵]
        let mut chat1 = PlayerChatEvent {
            uuid: killer,
            username: "Killer".to_string(),
            message: "hi".to_string(),
            formatted: None,
            cancelled: false,
        };
        manager.events().fire(&mut chat1);
        assert_eq!(
            chat1.formatted.as_ref().unwrap().to_plain_text(),
            "[新兵] Killer: hi"
        );

        // Self-kill is ignored
        manager.events().fire(&mut PlayerDeathEvent {
            uuid: killer,
            killer: Some(killer),
            cause: DamageCause::Void,
            death_message: None,
            keep_inventory: false,
        });

        // BedWars kill deduplication: while inside BedWars Playing arena, PlayerDeathEvent is ignored
        // and only BedwarsPlayerKillEvent increments once!
        bw_mock.set_player_arena(killer, "lighthouse", ArenaState::Playing);
        server.clear_recorded();

        manager.events().fire(&mut PlayerDeathEvent {
            uuid: victim,
            killer: Some(killer),
            cause: DamageCause::Melee,
            death_message: None,
            keep_inventory: false,
        });
        manager.events().fire(&mut BedwarsPlayerKillEvent {
            arena_id: "lighthouse".to_string(),
            victim_uuid: victim,
            victim_name: "Victim".to_string(),
            victim_team: TeamColor::Blue,
            killer_uuid: Some(killer),
            killer_name: Some("Killer".to_string()),
            killer_team: Some(TeamColor::Red),
            cause: KillCause::Melee,
            is_final_kill: false,
        });

        // Total kills must be 100 (99 + 1, not 101!) -> Warrior rank-up broadcast + sound,
        // while kt_* tablist updates remain suppressed while inside an active Playing BedWars arena.
        assert_eq!(server.broadcasts().len(), 1);
        let upgrade_msg = server.broadcasts()[0].to_plain_text();
        assert!(upgrade_msg.contains("[升级]"));
        assert!(upgrade_msg.contains("100"));
        assert!(upgrade_msg.contains("[悍将]"));

        assert!(server
            .sounds()
            .iter()
            .any(|s| s.uuid == Some(killer) && s.sound == "random.levelup"));
        assert!(server.tablist_teams().is_empty());

        // Chat with pre-formatted prefix avoids double prefixing on repeated runs
        let mut chat2 = PlayerChatEvent {
            uuid: killer,
            username: "Killer".to_string(),
            message: "gg".to_string(),
            formatted: Some(ChatComponent::text("[红队] Killer: gg")),
            cancelled: false,
        };
        manager.events().fire(&mut chat2);
        assert_eq!(
            chat2.formatted.as_ref().unwrap().to_plain_text(),
            "[悍将] [红队] Killer: gg"
        );

        // Chat without pre-formatted component must treat legacy § codes inside message literally
        let mut chat_raw_legacy = PlayerChatEvent {
            uuid: killer,
            username: "Killer".to_string(),
            message: "§chello".to_string(),
            formatted: None,
            cancelled: false,
        };
        manager.events().fire(&mut chat_raw_legacy);
        let comp = chat_raw_legacy.formatted.as_ref().unwrap();
        assert_eq!(comp.to_plain_text(), "[悍将] Killer: §chello");
        assert_eq!(comp.extra.last().unwrap().color, Some(ChatColor::Gray));

        // BedwarsGameStartEvent cleans up kt_* team entries across viewers; Respawn/Ending keep them suppressed
        bw_mock.set_player_arena(killer, "lighthouse", ArenaState::Playing);
        server.clear_recorded();
        manager.events().fire(&mut BedwarsGameStartEvent {
            arena_id: "lighthouse".to_string(),
            mode: BedwarsMode::Solo,
            teams: vec![TeamColor::Red, TeamColor::Blue],
            player_count: 2,
        });
        assert!(server
            .tablist_team_removals()
            .iter()
            .any(|(v, team, target)| *v == viewer && team == "kt_04_newbie" && target == "Killer"));
        manager.events().fire(&mut PlayerRespawnEvent {
            uuid: killer,
            respawn_world: "arena_lighthouse".to_string(),
            respawn_location: Location::default(),
        });
        manager.scheduler().tick(40, server.as_ref());
        assert!(
            server.tablist_teams().is_empty(),
            "must not overwrite active BedWars Playing team"
        );

        bw_mock.set_player_arena(killer, "lighthouse", ArenaState::Ending);
        manager.events().fire(&mut BedwarsGameEndEvent {
            arena_id: "lighthouse".to_string(),
            winning_team: Some(TeamColor::Red),
            winners: vec![killer],
            duration_secs: 120,
        });
        // BedwarsGameEndEvent schedules resync after 120 ticks (6s, after 5s Ending phase),
        // so at +20 ticks (tick 60) it must NOT have fired yet.
        manager.scheduler().tick(60, server.as_ref());
        assert!(
            !server
                .tablist_teams()
                .iter()
                .any(|(_, _, target, ..)| target == "Killer"),
            "BedwarsGameEndEvent resync must wait 120 ticks (not 20 ticks)"
        );

        // Leaving arena + BedwarsArenaResetEvent/PlayerWorldChangeEvent restores kt_* tag and syncs lobby viewers
        bw_mock.clear_player(killer);
        bw_mock.clear_player(victim);
        manager.events().fire(&mut BedwarsArenaResetEvent {
            arena_id: "lighthouse".to_string(),
            restored_blocks: 0,
        });
        assert!(server
            .tablist_team_removals()
            .iter()
            .any(|(v, team, target)| *v == viewer && team == "kt_04_newbie" && target == "Killer"));
        assert!(server
            .tablist_teams()
            .iter()
            .any(|(v, team, target, ..)| *v == viewer && target == "Killer" && team == "kt_03_warrior"));

        server.clear_recorded();
        manager.events().fire(&mut PlayerWorldChangeEvent {
            uuid: killer,
            from_world: "arena_lighthouse".to_string(),
            to_world: "bw_lobby".to_string(),
        });
        // Returning to bw_lobby syncs KillTitle tablist IMMEDIATELY (0-tick delay)
        assert!(server
            .tablist_teams()
            .iter()
            .any(|(v, team, target, ..)| *v == killer && target == "Viewer" && team == "kt_04_newbie"));
        manager.scheduler().tick(80, server.as_ref());

        // Non-BedWars PlayerDeathEvent increments when not in any arena (100 -> 101)
        manager.events().fire(&mut PlayerDeathEvent {
            uuid: victim,
            killer: Some(killer),
            cause: DamageCause::Melee,
            death_message: None,
            keep_inventory: false,
        });

        // PlayerQuitEvent cleans up only Killer's known kt_* team across synced viewers (1 packet, not 4!)
        server.clear_recorded();
        manager.events().fire(&mut PlayerQuitEvent {
            uuid: killer,
            username: "Killer".to_string(),
            quit_message: None,
        });
        let quit_removals: Vec<_> = server
            .tablist_team_removals()
            .into_iter()
            .filter(|(v, _, target)| *v == viewer && target == "Killer")
            .collect();
        assert_eq!(quit_removals.len(), 1);
        assert_eq!(quit_removals[0].1, KillTitleTier::Warrior.team_name());

        manager.disable_all();

        // Reload fresh plugin from persisted JSON and verify 101 kills survived
        let reloaded = KillTitlePlugin::with_data_path(&data_path);
        reloaded.state.load_from_disk();
        assert_eq!(reloaded.get_kills(killer), 101);
        assert_eq!(reloaded.get_tier(killer), KillTitleTier::Warrior);
    }

    fn find_cdylib_path() -> PathBuf {
        let lib_name = format!(
            "{}a05777mc_killtitle.{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_EXTENSION
        );

        let locate = || -> Option<PathBuf> {
            let exe = std::env::current_exe().ok()?;
            for ancestor in exe.ancestors() {
                let candidate = ancestor.join(&lib_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let workspace_root = manifest_dir.parent()?.parent()?;
            for profile in ["debug", "release"] {
                let candidate = workspace_root.join("target").join(profile).join(&lib_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            None
        };

        if let Some(found) = locate() {
            return found;
        }

        let status = std::process::Command::new("cargo")
            .args(["build", "--lib", "-p", "a05777mc-killtitle"])
            .status()
            .expect("failed to build cdylib");
        assert!(status.success(), "cargo build --lib failed");

        locate().unwrap_or_else(|| panic!("could not locate compiled cdylib {lib_name}"))
    }

    #[test]
    fn dynamic_cdylib_loading_and_execution() {
        let cdylib_path = find_cdylib_path();
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let p = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            p,
            "Hero",
            Location::default(),
            sock(),
        ));

        let mut manager = PluginManager::new();
        let meta = manager.load_dynamic_file(&cdylib_path).unwrap();
        assert_eq!(meta.id, "a05777mc-killtitle");
        assert_eq!(meta.api_version, PLUGIN_API_VERSION);

        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let mut chat = PlayerChatEvent {
            uuid: p,
            username: "Hero".to_string(),
            message: "test".to_string(),
            formatted: None,
            cancelled: false,
        };
        manager.events().fire(&mut chat);
        assert_eq!(
            chat.formatted.as_ref().unwrap().to_plain_text(),
            "[新兵] Hero: test"
        );

        manager.disable_all();
        assert_eq!(manager.events().total_listeners(), 0);
    }

    #[test]
    fn audit_fixes_corrupt_backup_chat_prefix_and_viewer_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("kill_titles.json");
        std::fs::write(&data_path, "{corrupt json").unwrap();

        let server = Arc::new(MockServerHandle::new());
        let p1 = Uuid::new_v4();
        let viewer_in_match = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            p1,
            "LobbyPlayer",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            viewer_in_match,
            "MatchViewer",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());
        bw_mock.set_player_arena(viewer_in_match, "lighthouse", ArenaState::Playing);

        let mut manager = PluginManager::new();
        let bw_dyn: Arc<dyn BedwarsApi> = Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>;
        manager.services().register(bw_dyn);
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // KT-02: corrupt JSON backed up rather than silently wiped
        assert!(std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt.")));

        // KT-01: Active Playing match viewer must NOT receive kt_* updates for lobby player
        assert!(server
            .tablist_teams()
            .iter()
            .all(|(v, ..)| *v != viewer_in_match));

        // KT-03: message body containing "[战神]" still gets sender's [新兵] prefix; cancelled chat skipped
        let mut chat = PlayerChatEvent {
            uuid: p1,
            username: "LobbyPlayer".to_string(),
            message: "nice [战神]".to_string(),
            formatted: Some(ChatComponent::text("LobbyPlayer: nice [战神]")),
            cancelled: false,
        };
        manager.events().fire(&mut chat);
        assert!(chat
            .formatted
            .as_ref()
            .unwrap()
            .to_plain_text()
            .starts_with("[新兵] "));

        let mut cancelled_chat = PlayerChatEvent {
            uuid: p1,
            username: "LobbyPlayer".to_string(),
            message: "team secret".to_string(),
            formatted: None,
            cancelled: true,
        };
        manager.events().fire(&mut cancelled_chat);
        assert!(cancelled_chat.formatted.is_none());

        manager.disable_all();
    }

    #[test]
    fn active_match_states_suppress_killtitle_while_waiting_and_starting_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("states.json");
        let server = Arc::new(MockServerHandle::new());
        let p = Uuid::new_v4();
        let viewer = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            p,
            "WaitingHero",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            viewer,
            "Viewer",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());
        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        for non_active in [ArenaState::Waiting, ArenaState::Starting, ArenaState::Disabled] {
            let state = KillTitleState::new(data_path.clone());
            bw_mock.set_player_arena(p, "lighthouse", non_active);
            assert!(
                !is_in_active_bedwars_match(p, manager.services()),
                "state {non_active:?} must NOT suppress KillTitle"
            );
            server.clear_recorded();
            refresh_player_team(p, server.as_ref(), manager.services(), &state);
            assert!(
                server
                    .tablist_teams()
                    .iter()
                    .any(|(v, team, target, ..)| *v == viewer
                        && target == "WaitingHero"
                        && team == "kt_04_newbie"),
                "expected KillTitle tablist team in {non_active:?}"
            );
        }

        // Active match states (Playing, Ending celebration, Restarting) MUST suppress KillTitle
        // so BedWars bw_* team tags remain intact through the 5s victory celebration.
        let state = KillTitleState::new(data_path);
        for active in [ArenaState::Playing, ArenaState::Ending, ArenaState::Restarting] {
            bw_mock.set_player_arena(p, "lighthouse", active);
            assert!(
                is_in_active_bedwars_match(p, manager.services()),
                "state {active:?} MUST suppress KillTitle"
            );
            server.clear_recorded();
            refresh_player_team(p, server.as_ref(), manager.services(), &state);
            assert!(
                server.tablist_teams().is_empty(),
                "{active:?} must suppress KillTitle tablist teams"
            );
        }

        manager.disable_all();
    }

    #[test]
    fn game_end_resyncs_at_120_ticks_and_world_change_to_lobby_syncs_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("end_sync.json");
        let server = Arc::new(MockServerHandle::new());
        let p = Uuid::new_v4();
        let lobby_viewer = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            p,
            "Winner",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            lobby_viewer,
            "LobbyPeer",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());
        bw_mock.set_player_arena(p, "lighthouse", ArenaState::Ending);

        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        server.clear_recorded();
        manager.events().fire(&mut BedwarsGameEndEvent {
            arena_id: "lighthouse".to_string(),
            winning_team: Some(TeamColor::Red),
            winners: vec![p],
            duration_secs: 180,
        });

        // Must NOT fire before 120 ticks
        manager.scheduler().tick(119, server.as_ref());
        assert!(
            server.tablist_teams().is_empty(),
            "expected no BedwarsGameEndEvent resync before tick 120"
        );

        // After the 5s Ending celebration concludes, player leaves arena before tick 120;
        // at tick 120, resync fires and restores Winner's KillTitle tablist tag
        bw_mock.clear_player(p);
        manager.scheduler().tick(120, server.as_ref());
        assert!(server.tablist_teams().iter().any(|(v, team, target, ..)| {
            *v == lobby_viewer && target == "Winner" && team == "kt_04_newbie"
        }));

        // Also test immediate lobby return via PlayerWorldChangeEvent (0 ticks!)
        server.clear_recorded();
        manager.events().fire(&mut PlayerWorldChangeEvent {
            uuid: p,
            from_world: "arena_lighthouse".to_string(),
            to_world: "bw_lobby".to_string(),
        });
        assert!(
            server.tablist_teams().iter().any(|(v, team, target, ..)| {
                *v == lobby_viewer && target == "Winner" && team == "kt_04_newbie"
            }),
            "returning to bw_lobby must immediately assign Winner's kt_* team"
        );
        assert!(
            server.tablist_teams().iter().any(|(v, team, target, ..)| {
                *v == p && target == "LobbyPeer" && team == "kt_04_newbie"
            }),
            "returning to bw_lobby must immediately sync LobbyPeer's kt_* team for Winner"
        );

        manager.disable_all();
    }

    #[test]
    fn bedwars_reconnect_yields_kt_teams_and_respects_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("reconnect.json");
        let server = Arc::new(MockServerHandle::new());
        let rejoiner = Uuid::new_v4();
        let teammate = Uuid::new_v4();
        let lobby_peer = Uuid::new_v4();

        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            rejoiner,
            "Rejoiner",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            teammate,
            "Teammate",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(3),
            lobby_peer,
            "LobbyPeer",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());
        bw_mock.set_player_arena(teammate, "lighthouse", ArenaState::Playing);

        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Cancelled BedwarsReconnectEvent must NOT strip kt_* teams
        server.clear_recorded();
        manager.events().fire(&mut BedwarsReconnectEvent {
            arena_id: "lighthouse".to_string(),
            player_uuid: rejoiner,
            team: TeamColor::Red,
            cancelled: true,
        });
        assert!(server.tablist_team_removals().is_empty());

        // Uncancelled BedwarsReconnectEvent immediately yields Rejoiner's known kt_* team cleanly (1 packet, not 4!)
        manager.events().fire(&mut BedwarsReconnectEvent {
            arena_id: "lighthouse".to_string(),
            player_uuid: rejoiner,
            team: TeamColor::Red,
            cancelled: false,
        });
        let removals = server.tablist_team_removals();
        for expected_viewer in [rejoiner, teammate, lobby_peer] {
            let matching: Vec<_> = removals
                .iter()
                .filter(|(v, _, target)| *v == expected_viewer && target == "Rejoiner")
                .collect();
            assert_eq!(
                matching.len(),
                1,
                "expected exactly 1 known kt_* team removal for Rejoiner on viewer {expected_viewer}: {matching:?}"
            );
            assert_eq!(matching[0].1, KillTitleTier::Newbie.team_name());
        }
        assert_eq!(
            removals
                .iter()
                .filter(|(v, _, target)| *v == rejoiner && target == "Teammate")
                .count(),
            0,
            "Teammate was already suppressed in active Playing match and had no kt_* team to remove"
        );

        manager.disable_all();
    }

    #[test]
    fn async_debounced_disk_flush_coalesces_kills_and_flushes_on_timer_and_disable() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("debounced.json");
        let server = Arc::new(MockServerHandle::new());
        let killer = Uuid::new_v4();
        let victim = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            killer,
            "SpeedRunner",
            Location::default(),
            sock(),
        ));

        let mut manager = PluginManager::new();
        let plugin = KillTitlePlugin::with_data_path(&data_path);
        let state = Arc::clone(&plugin.state);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Record 5 normal kills -> marked dirty, NO synchronous disk write on the event thread
        for _ in 0..5 {
            manager.events().fire(&mut PlayerDeathEvent {
                uuid: victim,
                killer: Some(killer),
                cause: DamageCause::Melee,
                death_message: None,
                keep_inventory: false,
            });
        }
        assert_eq!(state.get_kills(killer), 5);
        assert!(state.is_dirty());
        assert!(
            !data_path.exists(),
            "normal kills must not block the event thread with synchronous std::fs::write"
        );

        // Periodic timer at DISK_FLUSH_INTERVAL_TICKS triggers background async flush
        manager
            .scheduler()
            .tick(DISK_FLUSH_INTERVAL_TICKS, server.as_ref());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while state.is_dirty() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!state.is_dirty(), "periodic background flush should clear dirty flag");
        let raw = std::fs::read_to_string(&data_path).expect("persisted JSON after timer flush");
        assert!(raw.contains(&killer.to_string()) && raw.contains(": 5"));

        // Additional kills before disable -> flushed cleanly on on_disable
        for _ in 0..3 {
            manager.events().fire(&mut PlayerDeathEvent {
                uuid: victim,
                killer: Some(killer),
                cause: DamageCause::Melee,
                death_message: None,
                keep_inventory: false,
            });
        }
        assert!(state.is_dirty());
        manager.disable_all();
        assert!(!state.is_dirty());

        let reloaded = KillTitlePlugin::with_data_path(&data_path);
        reloaded.state.load_from_disk();
        assert_eq!(reloaded.get_kills(killer), 8);
    }

    #[test]
    fn rankup_burst_wakes_background_flusher_and_flush_now_is_deterministic() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("burst_rankup.json");
        let server = Arc::new(MockServerHandle::new());
        let killer = Uuid::new_v4();
        let victim = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            killer,
            "BurstHero",
            Location::default(),
            sock(),
        ));

        let mut manager = PluginManager::new();
        let plugin = KillTitlePlugin::with_data_path(&data_path);
        let state = Arc::clone(&plugin.state);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Kills 1..99 coalesce in memory without touching disk
        for _ in 0..99 {
            manager.events().fire(&mut PlayerDeathEvent {
                uuid: victim,
                killer: Some(killer),
                cause: DamageCause::Melee,
                death_message: None,
                keep_inventory: false,
            });
        }
        assert!(state.is_dirty());
        assert!(!data_path.exists());

        // Kill 100 ranks up to Warrior and wakes the background writer immediately (off main thread)
        manager.events().fire(&mut PlayerDeathEvent {
            uuid: victim,
            killer: Some(killer),
            cause: DamageCause::Melee,
            death_message: None,
            keep_inventory: false,
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while state.is_dirty() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!state.is_dirty());
        let json_raw = std::fs::read_to_string(&data_path).expect("rankup flushed JSON");
        assert!(json_raw.contains(&killer.to_string()) && json_raw.contains("100"));

        // Deterministic flush_now helper on a standalone plugin instance
        let det_path = dir.path().join("deterministic.json");
        let det = KillTitlePlugin::with_data_path(&det_path);
        assert!(!det.is_dirty());
        assert!(!det.flush_now());
        det.state.increment_kill(killer);
        assert!(det.is_dirty());
        assert!(det.flush_now());
        assert!(!det.is_dirty());
        assert!(std::fs::read_to_string(&det_path).unwrap().contains(": 1"));

        manager.disable_all();
    }

    #[test]
    fn invalid_utf8_file_is_backed_up_before_starting_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("kill_titles.json");
        // Raw invalid UTF-8 bytes (e.g., power-loss corruption)
        let bad_bytes: &[u8] = &[0xFF, 0xFE, 0x00, 0x80, b'{', b'}'];
        std::fs::write(&data_path, bad_bytes).unwrap();

        let plugin = KillTitlePlugin::with_data_path(&data_path);
        plugin.state.load_from_disk();
        assert!(!plugin.state.is_load_failed());
        assert!(
            !data_path.exists(),
            "corrupt UTF-8 file should have been moved aside to a .corrupt.* backup"
        );

        let backup = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .find(|e| e.file_name().to_string_lossy().contains(".corrupt."))
            .expect("expected .corrupt.* backup for invalid UTF-8 file");
        assert_eq!(std::fs::read(backup.path()).unwrap(), bad_bytes);

        // Fresh saves proceed cleanly after backup
        let player = Uuid::new_v4();
        plugin.state.increment_kill(player);
        assert!(plugin.flush_now());
        let saved = std::fs::read_to_string(&data_path).unwrap();
        assert!(saved.contains(&player.to_string()) && saved.contains(": 1"));
    }

    #[test]
    fn unreadable_io_error_sets_load_failed_and_refuses_to_clobber_file() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("kill_titles.json");
        // Creating a directory at `data_path` triggers EISDIR (non-NotFound I/O error) even as root.
        std::fs::create_dir(&data_path).unwrap();

        let plugin = KillTitlePlugin::with_data_path(&data_path);
        plugin.state.load_from_disk();
        assert!(
            plugin.state.is_load_failed(),
            "non-NotFound I/O read failure must activate load_failed guard"
        );

        // Even if the path is now a regular file with valuable existing data, save_to_disk_locked
        // MUST refuse to overwrite it while `load_failed` is set!
        std::fs::remove_dir(&data_path).unwrap();
        let existing_uuid = Uuid::new_v4();
        let sentinel = format!(r#"{{"{existing_uuid}": 9999}}"#);
        std::fs::write(&data_path, &sentinel).unwrap();

        let new_player = Uuid::new_v4();
        plugin.state.increment_kill(new_player);
        assert!(
            !plugin.flush_now(),
            "flush_now must return false and refuse to clobber when load_failed is set"
        );
        assert!(
            plugin.is_dirty(),
            "dirty flag must remain set after refused write"
        );
        assert_eq!(
            std::fs::read_to_string(&data_path).unwrap(),
            sentinel,
            "existing file content must remain completely untouched"
        );
        // No leftover temp files created when write is refused
        assert!(
            !std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .any(|e| e.file_name().to_string_lossy().contains(".tmp.")),
            "refused write must not leave temp files behind"
        );
    }

    #[test]
    fn zero_kill_visitors_are_not_persisted_in_memory_or_disk() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("visitors.json");
        let visitor1 = Uuid::new_v4();
        let visitor2 = Uuid::new_v4();
        let killer = Uuid::new_v4();

        // Pre-seed a legacy file that also has a stale 0-kill entry
        let stale_zero = Uuid::new_v4();
        std::fs::write(
            &data_path,
            format!(r#"{{"{stale_zero}": 0, "{killer}": 2}}"#),
        )
        .unwrap();

        let plugin = KillTitlePlugin::with_data_path(&data_path);
        plugin.state.load_from_disk();
        assert!(
            plugin.state.dirty.load(Ordering::Acquire),
            "filtering stale zero-kill entries on load must mark state dirty for compaction"
        );
        assert!(!plugin.state.persisted.read().contains_key(&stale_zero));
        assert_eq!(plugin.get_kills(killer), 2);

        // Visitors join and quit with 0 kills -> evicted from online_cache AND NOT inserted into persisted
        plugin.state.load_player_into_cache(visitor1);
        plugin.state.load_player_into_cache(visitor2);
        plugin.state.drop_player_from_cache(visitor1);
        assert!(
            !plugin.state.persisted.read().contains_key(&visitor1),
            "0-kill visitor must not accumulate in persisted HashMap on quit"
        );

        // Even while visitor2 is still online with 0 kills, flushing to disk filters out 0-kill entries
        plugin.state.increment_kill(killer);
        assert!(plugin.flush_now());
        let on_disk: BTreeMap<Uuid, u64> =
            serde_json::from_str(&std::fs::read_to_string(&data_path).unwrap()).unwrap();
        assert_eq!(on_disk.len(), 1);
        assert_eq!(on_disk.get(&killer), Some(&3));
        assert!(!on_disk.contains_key(&visitor1));
        assert!(!on_disk.contains_key(&visitor2));
        assert!(!on_disk.contains_key(&stale_zero));
    }

    #[test]
    fn chat_prefix_isolates_tier_style_and_detects_non_leading_duplicate_tags() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("chat_style.json");
        let god = Uuid::new_v4();
        std::fs::write(&data_path, format!(r#"{{"{god}": 2500}}"#)).unwrap();

        let server = Arc::new(MockServerHandle::new());
        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // 1. Style bleed prevention: God tier (§e§l[战神]) MUST NOT make `existing` yellow/bold
        let mut chat = PlayerChatEvent {
            uuid: god,
            username: "Legend".to_string(),
            message: "hello".to_string(),
            formatted: Some(ChatComponent::text("[红队] Legend: hello")),
            cancelled: false,
        };
        manager.events().fire(&mut chat);
        let root = chat.formatted.as_ref().expect("formatted");
        assert_eq!(root.to_plain_text(), "[战神] [红队] Legend: hello");
        assert_eq!(root.text.as_deref(), Some(""));
        assert_eq!(
            root.color, None,
            "root wrapper must be unstyled so tier color never bleeds into existing component"
        );
        assert_eq!(
            root.bold, None,
            "root wrapper must not be bold so God bold never bleeds into existing component"
        );
        assert_eq!(root.extra.len(), 2);
        assert_eq!(root.extra[0].color, Some(ChatColor::Yellow));
        assert_eq!(root.extra[0].bold, Some(true));
        assert_eq!(root.extra[1].text.as_deref(), Some("[红队] Legend: hello"));
        assert_eq!(root.extra[1].color, None);
        assert_eq!(root.extra[1].bold, None);

        // 2. Non-leading duplicate detection: `[VIP] [新兵] Legend: hi` must NOT get another prefix
        let mut vip_dup = PlayerChatEvent {
            uuid: god,
            username: "Legend".to_string(),
            message: "hi".to_string(),
            formatted: Some(ChatComponent::text("[VIP] [新兵] Legend: hi")),
            cancelled: false,
        };
        manager.events().fire(&mut vip_dup);
        assert_eq!(
            vip_dup.formatted.as_ref().unwrap().to_plain_text(),
            "[VIP] [新兵] Legend: hi"
        );

        // 3. Username matching tag token: `[VIP] [战神] VIP: hi` still detects existing `[战神]`
        let mut tag_user = PlayerChatEvent {
            uuid: god,
            username: "VIP".to_string(),
            message: "hi".to_string(),
            formatted: Some(ChatComponent::text("[VIP] [战神] VIP: hi")),
            cancelled: false,
        };
        manager.events().fire(&mut tag_user);
        assert_eq!(
            tag_user.formatted.as_ref().unwrap().to_plain_text(),
            "[VIP] [战神] VIP: hi"
        );

        // 4. Tag appearing ONLY inside message body (even followed by username) MUST still get prefixed
        let mut body_tag = PlayerChatEvent {
            uuid: god,
            username: "Legend".to_string(),
            message: "nice [战神] Legend".to_string(),
            formatted: Some(ChatComponent::text("[红队] Legend: nice [战神] Legend")),
            cancelled: false,
        };
        manager.events().fire(&mut body_tag);
        assert_eq!(
            body_tag.formatted.as_ref().unwrap().to_plain_text(),
            "[战神] [红队] Legend: nice [战神] Legend"
        );

        manager.disable_all();
    }

    #[test]
    fn tablist_refresh_never_flickers_current_team_and_skips_unchanged_and_unrelated_peers() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("noflicker.json");
        let server = Arc::new(MockServerHandle::new());

        let lobby1 = Uuid::new_v4();
        let lobby2 = Uuid::new_v4();
        let arena_player = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            lobby1,
            "LobbyOne",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            lobby2,
            "LobbyTwo",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(3),
            arena_player,
            "ArenaHero",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());
        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);
        let plugin = KillTitlePlugin::with_data_path(&data_path);
        let state = Arc::clone(&plugin.state);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Initial enable sync must NEVER remove a player's OWN target team (`kt_04_newbie`)
        assert!(
            !server
                .tablist_team_removals()
                .iter()
                .any(|(_, team, _)| team == KillTitleTier::Newbie.team_name()),
            "must never remove-before-add on the player's current team"
        );

        // Unchanged refresh sends 0 packets (no flicker, no packet storm)
        server.clear_recorded();
        refresh_player_team(lobby1, server.as_ref(), manager.services(), &state);
        refresh_player_team_for_viewer(
            lobby2,
            "LobbyTwo",
            lobby1,
            server.as_ref(),
            manager.services(),
            &state,
        );
        assert!(server.tablist_teams().is_empty());
        assert!(server.tablist_team_removals().is_empty());

        // Rank-up from Newbie -> Warrior removes ONLY the previous team (`kt_04_newbie`),
        // never removing the target team (`kt_03_warrior`) before setting it
        for _ in 0..100 {
            state.increment_kill(lobby1);
        }
        server.clear_recorded();
        refresh_player_team(lobby1, server.as_ref(), manager.services(), &state);
        let removals = server.tablist_team_removals();
        assert_eq!(
            removals
                .iter()
                .filter(|(v, team, target)| {
                    *v == lobby2 && team == "kt_04_newbie" && target == "LobbyOne"
                })
                .count(),
            1,
            "tier transition should remove only the previous team for each viewer"
        );
        assert!(
            !removals
                .iter()
                .any(|(_, team, _)| team == KillTitleTier::Warrior.team_name()),
            "must never remove the newly assigned team before adding"
        );
        assert!(server.tablist_teams().iter().any(|(v, team, target, ..)| {
            *v == lobby2 && team == "kt_03_warrior" && target == "LobbyOne"
        }));

        // Arena player starts a match -> cleared; unrelated lobby peers stay synced
        bw_mock.set_player_arena(arena_player, "lighthouse", ArenaState::Playing);
        server.clear_recorded();
        manager.events().fire(&mut BedwarsGameStartEvent {
            arena_id: "lighthouse".to_string(),
            mode: BedwarsMode::Solo,
            teams: vec![TeamColor::Red],
            player_count: 1,
        });
        assert!(server
            .tablist_team_removals()
            .iter()
            .any(|(v, team, target)| *v == lobby1 && team == "kt_04_newbie" && target == "ArenaHero"));

        // Arena player finishes and leaves -> BedwarsArenaResetEvent syncs ONLY ArenaHero pairs,
        // NOT LobbyOne <-> LobbyTwo (preventing O(N^2) lobby packet storms!)
        bw_mock.clear_player(arena_player);
        server.clear_recorded();
        manager.events().fire(&mut BedwarsArenaResetEvent {
            arena_id: "lighthouse".to_string(),
            restored_blocks: 0,
        });
        let teams = server.tablist_teams();
        assert!(teams.iter().any(|(v, team, target, ..)| {
            *v == lobby1 && target == "ArenaHero" && team == "kt_04_newbie"
        }));
        assert!(teams.iter().any(|(v, team, target, ..)| {
            *v == arena_player && target == "LobbyOne" && team == "kt_03_warrior"
        }));
        assert!(teams.iter().any(|(v, team, target, ..)| {
            *v == arena_player && target == "LobbyTwo" && team == "kt_04_newbie"
        }));
        assert!(
            !teams.iter().any(|(v, _, target, ..)| {
                (*v == lobby1 || *v == lobby2) && (target == "LobbyOne" || target == "LobbyTwo")
            }),
            "unrelated synced lobby peers must not be resent on BedwarsArenaResetEvent: {teams:?}"
        );

        // Subsequent BedwarsGameEndEvent 120-tick resync after already synced -> 0 packets!
        server.clear_recorded();
        manager.events().fire(&mut BedwarsGameEndEvent {
            arena_id: "lighthouse".to_string(),
            winning_team: Some(TeamColor::Red),
            winners: vec![arena_player],
            duration_secs: 60,
        });
        manager
            .scheduler()
            .tick(GAME_END_RESYNC_DELAY_TICKS, server.as_ref());
        assert!(server.tablist_teams().is_empty());
        assert!(server.tablist_team_removals().is_empty());

        manager.disable_all();
    }

    #[test]
    fn bedwars_reconnect_restores_kt_team_if_player_remains_in_lobby() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("reconnect_fallback.json");
        let server = Arc::new(MockServerHandle::new());
        let rejoiner = Uuid::new_v4();
        let lobby_peer = Uuid::new_v4();

        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            rejoiner,
            "Rejoiner",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            lobby_peer,
            "LobbyPeer",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());
        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Fire uncancelled BedwarsReconnectEvent, but simulate commit_rejoin failing so player stays in lobby
        server.clear_recorded();
        manager.events().fire(&mut BedwarsReconnectEvent {
            arena_id: "lighthouse".to_string(),
            player_uuid: rejoiner,
            team: TeamColor::Red,
            cancelled: false,
        });
        assert!(!server.tablist_team_removals().is_empty());
        assert!(server.tablist_teams().is_empty());

        // After verification delay, because rejoiner is NOT in an active BedWars match, kt_* is restored
        manager
            .scheduler()
            .tick(RECONNECT_VERIFY_DELAY_TICKS, server.as_ref());
        assert!(
            server.tablist_teams().iter().any(|(v, team, target, ..)| {
                *v == lobby_peer && target == "Rejoiner" && team == "kt_04_newbie"
            }),
            "expected kt_* team restored when post-reconnect player remains in lobby"
        );

        // Now repeat with successful reconnect (player enters ArenaState::Playing) -> stays suppressed
        server.clear_recorded();
        bw_mock.set_player_arena(rejoiner, "lighthouse", ArenaState::Playing);
        manager.events().fire(&mut BedwarsReconnectEvent {
            arena_id: "lighthouse".to_string(),
            player_uuid: rejoiner,
            team: TeamColor::Red,
            cancelled: false,
        });
        manager
            .scheduler()
            .tick(RECONNECT_VERIFY_DELAY_TICKS * 2, server.as_ref());
        assert!(
            server.tablist_teams().is_empty(),
            "active reconnected player must keep BedWars teams without kt_* overwrite"
        );

        manager.disable_all();
    }

    #[test]
    fn game_start_removes_all_kt_teams_after_world_change_and_refresh_preserves_unsynced_state() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("kill_counts.json");

        let server = Arc::new(MockServerHandle::new());
        let mut manager = PluginManager::new();
        let bw_mock = Arc::new(MockBedwarsApi::new());
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);

        let plugin = KillTitlePlugin::with_data_path(data_path);
        let state = Arc::clone(&plugin.state);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let lobby_viewer = Uuid::new_v4();
        let fast_starter = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            lobby_viewer,
            "LobbyViewer",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            fast_starter,
            "FastStarter",
            Location::default(),
            sock(),
        ));

        // Give FastStarter Warrior tier and sync both players in lobby
        for _ in 0..100 {
            state.increment_kill(fast_starter);
        }
        resync_unsynced_players(server.as_ref(), manager.services(), &state);
        assert!(state.synced_viewers.contains(&fast_starter));

        // 1. FastStarter enters arena waiting world -> PlayerWorldChangeEvent marks viewer unsynced
        //    while preserving `broadcast_tier[fast_starter] == Warrior`
        bw_mock.set_player_arena(fast_starter, "rush_1", ArenaState::Waiting);
        manager.events().fire(&mut PlayerWorldChangeEvent {
            uuid: fast_starter,
            from_world: "bw_lobby".to_string(),
            to_world: "world_rush_1".to_string(),
        });
        assert!(!state.synced_viewers.contains(&fast_starter));

        // 2. Before delayed sync fires, BedwarsGameStartEvent fires immediately ->
        //    LobbyViewer receives exact 1-packet removal of FastStarter's known `kt_03_warrior` team!
        bw_mock.set_player_arena(fast_starter, "rush_1", ArenaState::Playing);
        server.clear_recorded();
        manager.events().fire(&mut BedwarsGameStartEvent {
            arena_id: "rush_1".to_string(),
            mode: BedwarsMode::Solo,
            teams: vec![TeamColor::Red, TeamColor::Blue],
            player_count: 2,
        });
        let removals: Vec<_> = server
            .tablist_team_removals()
            .into_iter()
            .filter(|(v, _, target)| *v == lobby_viewer && target == "FastStarter")
            .collect();
        assert_eq!(
            removals.len(),
            1,
            "BedwarsGameStartEvent must remove FastStarter's single known kt_* team without 4x amplification: {removals:?}"
        );
        assert_eq!(removals[0].1, KillTitleTier::Warrior.team_name());

        // 3. After returning to lobby, clear state for FastStarter (unsynced target) and
        //    call refresh_player_team -> MUST NOT falsely mark FastStarter as a synced viewer!
        bw_mock.clear_player(fast_starter);
        state.clear_applied_for_player(fast_starter);
        assert!(!state.synced_viewers.contains(&fast_starter));

        server.clear_recorded();
        refresh_player_team(fast_starter, server.as_ref(), manager.services(), &state);
        assert!(
            !state.synced_viewers.contains(&fast_starter),
            "refresh_player_team only syncs viewer->target and must NOT insert an unsynced target into synced_viewers"
        );

        // Next resync_unsynced_players MUST still sync target->other (FastStarter receiving LobbyViewer's team)
        server.clear_recorded();
        resync_unsynced_players(server.as_ref(), manager.services(), &state);
        assert!(
            server.tablist_teams().iter().any(|(v, _, target, ..)| {
                *v == fast_starter && target == "LobbyViewer"
            }),
            "unsynced FastStarter must receive LobbyViewer's kt_* team on subsequent resync_unsynced_players"
        );
        assert!(state.synced_viewers.contains(&fast_starter));

        manager.disable_all();
    }

    #[test]
    fn english_mode_rank_prefixes_tablist_and_rankup_broadcast_have_zero_cjk() {
        fn has_cjk(s: &str) -> bool {
            s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
        }

        assert_eq!(KillTitleTier::Newbie.localized_prefix(ServerLanguage::En), "§7[Recruit]");
        assert_eq!(KillTitleTier::Warrior.localized_prefix(ServerLanguage::En), "§a[Fighter]");
        assert_eq!(KillTitleTier::Elite.localized_prefix(ServerLanguage::En), "§b[Elite]");
        assert_eq!(KillTitleTier::God.localized_prefix(ServerLanguage::En), "§e§l[Warlord]");

        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("kt_en.json");
        let server = Arc::new(MockServerHandle::with_language(ServerLanguage::En));
        let mut manager = PluginManager::new();
        let plugin = KillTitlePlugin::with_data_path(data_path);
        let state = Arc::clone(&plugin.state);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let p = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            p,
            "EnglishKnight",
            Location::default(),
            sock(),
        ));
        manager.events().fire(&mut PlayerJoinEvent {
            uuid: p,
            username: "EnglishKnight".to_string(),
            join_message: None,
        });
        manager.scheduler().tick(20, server.as_ref());

        // TabList team prefix uses English [Recruit]
        assert!(server.tablist_teams().iter().any(|(_, team, target, prefix, _, _)| {
            team == "kt_04_newbie" && target == "EnglishKnight" && prefix.contains("[Recruit]")
        }));

        // Chat prefix uses English [Recruit]
        let mut chat = PlayerChatEvent {
            uuid: p,
            username: "EnglishKnight".to_string(),
            message: "gg".to_string(),
            formatted: None,
            cancelled: false,
        };
        manager.events().fire(&mut chat);
        let formatted_plain = chat.formatted.unwrap().to_plain_text();
        assert!(formatted_plain.contains("[Recruit]"), "chat: {formatted_plain}");
        assert!(!has_cjk(&formatted_plain), "chat has CJK: {formatted_plain}");

        // Push to 99 kills, then record 100th kill -> English [RANK UP] broadcast with [Fighter]
        for _ in 0..99 {
            state.increment_kill(p);
        }
        server.clear_recorded();
        handle_recorded_kill(p, Some("EnglishKnight"), server.as_ref(), manager.services(), &state);
        let broadcasts: Vec<String> = server
            .broadcasts()
            .into_iter()
            .map(|c| c.to_plain_text())
            .collect();
        assert!(
            broadcasts
                .iter()
                .any(|m| m.contains("[RANK UP]") && m.contains("[Fighter]") && m.contains("100")),
            "broadcasts: {broadcasts:?}"
        );
        assert!(broadcasts.iter().all(|m| !has_cjk(m)));

        manager.disable_all();
    }

    struct CountingServerHandle {
        inner: Arc<MockServerHandle>,
        online_players_calls: AtomicUsize,
    }

    impl CountingServerHandle {
        fn new(inner: Arc<MockServerHandle>) -> Self {
            Self {
                inner,
                online_players_calls: AtomicUsize::new(0),
            }
        }

        fn reset_counts(&self) {
            self.online_players_calls.store(0, Ordering::SeqCst);
        }

        fn online_players_calls(&self) -> usize {
            self.online_players_calls.load(Ordering::SeqCst)
        }
    }

    impl ServerHandle for CountingServerHandle {
        fn server_version(&self) -> &str {
            self.inner.server_version()
        }
        fn config(&self) -> ServerConfig {
            self.inner.config()
        }
        fn language(&self) -> ServerLanguage {
            self.inner.language()
        }
        fn online_players(&self) -> Vec<PlayerSnapshot> {
            self.online_players_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.online_players()
        }
        fn get_player(&self, uuid: Uuid) -> Option<PlayerSnapshot> {
            self.inner.get_player(uuid)
        }
        fn get_player_by_name(&self, name: &str) -> Option<PlayerSnapshot> {
            self.inner.get_player_by_name(name)
        }
        fn send_message(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
            self.inner.send_message(uuid, message)
        }
        fn send_action_bar(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
            self.inner.send_action_bar(uuid, message)
        }
        fn send_title(
            &self,
            uuid: Uuid,
            title: Option<ChatComponent>,
            subtitle: Option<ChatComponent>,
            fade_in: i32,
            stay: i32,
            fade_out: i32,
        ) -> anyhow::Result<()> {
            self.inner
                .send_title(uuid, title, subtitle, fade_in, stay, fade_out)
        }
        fn broadcast(&self, message: ChatComponent) {
            self.inner.broadcast(message);
        }
        fn kick_player(&self, uuid: Uuid, reason: ChatComponent) -> anyhow::Result<()> {
            self.inner.kick_player(uuid, reason)
        }
        fn teleport_player(&self, uuid: Uuid, location: Location) -> anyhow::Result<()> {
            self.inner.teleport_player(uuid, location)
        }
        fn set_gamemode(&self, uuid: Uuid, gamemode: GameMode) -> anyhow::Result<()> {
            self.inner.set_gamemode(uuid, gamemode)
        }
        fn send_plugin_message(
            &self,
            uuid: Uuid,
            channel: &str,
            data: &[u8],
        ) -> anyhow::Result<()> {
            self.inner.send_plugin_message(uuid, channel, data)
        }
        fn get_block(&self, pos: BlockPos) -> anyhow::Result<BlockState> {
            self.inner.get_block(pos)
        }
        fn set_block(&self, pos: BlockPos, state: BlockState) -> anyhow::Result<()> {
            self.inner.set_block(pos, state)
        }
        fn world_time(&self) -> i64 {
            self.inner.world_time()
        }
        fn set_world_time(&self, time: i64) {
            self.inner.set_world_time(time);
        }
        fn tps(&self) -> f64 {
            self.inner.tps()
        }
        fn save_world(&self) -> anyhow::Result<()> {
            self.inner.save_world()
        }
        fn request_shutdown(&self) {
            self.inner.request_shutdown();
        }
        fn loaded_plugins(&self) -> Vec<PluginMetadata> {
            self.inner.loaded_plugins()
        }
        fn send_console_message(&self, message: ChatComponent) {
            self.inner.send_console_message(message);
        }
        fn set_tablist_team(
            &self,
            viewer_uuid: Uuid,
            team_name: &str,
            entry_username: &str,
            prefix: &str,
            suffix: &str,
            color_id: i8,
        ) {
            self.inner.set_tablist_team(
                viewer_uuid,
                team_name,
                entry_username,
                prefix,
                suffix,
                color_id,
            );
        }
        fn remove_tablist_team_entry(
            &self,
            viewer_uuid: Uuid,
            team_name: &str,
            entry_username: &str,
        ) {
            self.inner
                .remove_tablist_team_entry(viewer_uuid, team_name, entry_username);
        }
    }

    #[test]
    fn bedwars_game_start_removes_kt_teams_even_for_recently_unsynced_waiting_room_viewers() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("game_start_unsynced_viewer.json");

        let server = Arc::new(MockServerHandle::new());
        let bw_mock = Arc::new(MockBedwarsApi::new());
        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);

        let plugin = KillTitlePlugin::with_data_path(&data_path);
        let state = Arc::clone(&plugin.state);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let arena_a_starter = Uuid::new_v4();
        let lobby_viewer = Uuid::new_v4();
        let other_waiting_viewer = Uuid::new_v4();

        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            arena_a_starter,
            "ArenaAStarter",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            lobby_viewer,
            "LobbyViewer",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(3),
            other_waiting_viewer,
            "ArenaBWaiter",
            Location::default(),
            sock(),
        ));

        for _ in 0..100 {
            state.increment_kill(arena_a_starter);
        }
        resync_unsynced_players(server.as_ref(), manager.services(), &state);
        assert!(state.synced_viewers.contains(&other_waiting_viewer));
        assert!(state.synced_viewers.contains(&lobby_viewer));

        // Viewer enters Arena B's waiting world -> PlayerWorldChangeEvent removes them from
        // `synced_viewers`, while their client STILL holds ArenaAStarter in `kt_03_warrior`.
        bw_mock.set_player_arena(other_waiting_viewer, "arena_b", ArenaState::Waiting);
        manager.events().fire(&mut PlayerWorldChangeEvent {
            uuid: other_waiting_viewer,
            from_world: "bw_lobby".to_string(),
            to_world: "world_arena_b".to_string(),
        });
        assert!(
            !state.synced_viewers.contains(&other_waiting_viewer),
            "waiting-room transition must mark viewer unsynced before delayed resync"
        );

        // Arena A starts immediately before delayed resync runs.
        bw_mock.set_player_arena(arena_a_starter, "arena_a", ArenaState::Playing);
        server.clear_recorded();
        manager.events().fire(&mut BedwarsGameStartEvent {
            arena_id: "arena_a".to_string(),
            mode: BedwarsMode::Solo,
            teams: vec![TeamColor::Red, TeamColor::Blue],
            player_count: 2,
        });

        let removals = server.tablist_team_removals();
        for expected_viewer in [other_waiting_viewer, lobby_viewer, arena_a_starter] {
            let matching: Vec<_> = removals
                .iter()
                .filter(|(v, _, target)| *v == expected_viewer && target == "ArenaAStarter")
                .collect();
            assert_eq!(
                matching.len(),
                1,
                "BedwarsGameStartEvent must remove ArenaAStarter's kt_* team for viewer {expected_viewer} (including recently-unsynced waiting-room viewers): {matching:?}"
            );
            assert_eq!(matching[0].1, KillTitleTier::Warrior.team_name());
        }

        // Delayed world resync at tick 20 re-syncs ArenaBWaiter for lobby peers, NOT active ArenaAStarter.
        server.clear_recorded();
        manager.scheduler().tick(20, server.as_ref());
        assert!(
            !server
                .tablist_teams()
                .iter()
                .any(|(v, _, target, ..)| *v == other_waiting_viewer && target == "ArenaAStarter"),
            "active Playing ArenaAStarter must remain suppressed on subsequent resync"
        );
        assert!(
            server
                .tablist_teams()
                .iter()
                .any(|(v, _, target, ..)| *v == other_waiting_viewer && target == "LobbyViewer"),
            "waiting-room viewer should still resync non-suppressed peers"
        );

        manager.disable_all();
    }

    #[test]
    fn coalesced_join_wave_batches_online_queries_and_chunks_large_bursts_across_ticks() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("join_wave_batch.json");

        let mock_server = Arc::new(MockServerHandle::new());
        let counting_server = Arc::new(CountingServerHandle::new(Arc::clone(&mock_server)));
        let bw_mock = Arc::new(MockBedwarsApi::new());

        let existing_lobby = Uuid::new_v4();
        mock_server.add_player(PlayerSnapshot::new(
            EntityId(1),
            existing_lobby,
            "ExistingElite",
            Location::default(),
            sock(),
        ));

        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);

        let plugin = KillTitlePlugin::with_data_path(&data_path);
        let state = Arc::clone(&plugin.state);
        for _ in 0..500 {
            state.increment_kill(existing_lobby);
        }
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(
                dir.path(),
                Arc::clone(&counting_server) as Arc<dyn ServerHandle>,
            )
            .unwrap();

        // --- Part 1: Concurrent small wave (10 joiners <= JOIN_SYNC_BATCH_LIMIT) ---
        mock_server.clear_recorded();
        counting_server.reset_counts();
        bw_mock.reset_call_count();
        let tasks_before_small = manager.scheduler().pending_count();

        let mut small_joiners = Vec::new();
        for i in 0..10 {
            let uuid = Uuid::new_v4();
            let name = format!("SmallJoin{i}");
            if i == 0 {
                for _ in 0..100 {
                    state.increment_kill(uuid);
                }
            }
            mock_server.add_player(PlayerSnapshot::new(
                EntityId(10 + i),
                uuid,
                name.clone(),
                Location::default(),
                sock(),
            ));
            manager.events().fire(&mut PlayerJoinEvent {
                uuid,
                username: name.clone(),
                join_message: None,
            });
            small_joiners.push((uuid, name));
        }

        // Coalescing must schedule only ONE drain task for all 10 joiners!
        assert_eq!(
            manager.scheduler().pending_count(),
            tasks_before_small + 1,
            "10 concurrent PlayerJoinEvents must coalesce into a single scheduled drain task"
        );

        // Nothing runs before tick 20
        manager.scheduler().tick(19, counting_server.as_ref());
        assert_eq!(counting_server.online_players_calls(), 0);
        assert!(mock_server.tablist_teams().is_empty());

        // At tick 20, all 10 joiners process in a SINGLE online_players() + BedwarsApi pass
        manager.scheduler().tick(20, counting_server.as_ref());
        assert_eq!(
            counting_server.online_players_calls(),
            1,
            "all 10 coalesced joiners must share exactly 1 server.online_players() snapshot"
        );
        assert_eq!(
            bw_mock.player_arena_calls(),
            11,
            "collect_active_match_players must run once for the 11 online players (not 10x11)"
        );
        assert!(state.is_pending_join_empty());
        assert!(!state.join_sync_scheduled.load(Ordering::Acquire));

        let teams_small = mock_server.tablist_teams();
        // Verify zero duplicate (viewer, target) updates and full coverage
        let mut seen_small = HashSet::new();
        for (viewer, _, target, ..) in &teams_small {
            assert!(
                seen_small.insert((*viewer, target.clone())),
                "duplicate tablist team emission for viewer={viewer} target={target}"
            );
        }
        // ExistingElite receives all 10 joiners, and each joiner receives all 11 online players.
        assert_eq!(seen_small.len(), 10 + 10 * 11);
        assert!(teams_small.iter().any(|(v, team, target, ..)| {
            *v == existing_lobby && target == "SmallJoin0" && team == "kt_03_warrior"
        }));
        assert!(teams_small.iter().any(|(v, team, target, ..)| {
            *v == small_joiners[9].0 && target == "ExistingElite" && team == "kt_02_elite"
        }));

        // --- Part 2: Large burst (60 joiners > JOIN_SYNC_BATCH_LIMIT = 25) ---
        mock_server.clear_recorded();
        counting_server.reset_counts();
        bw_mock.reset_call_count();

        let mut burst_joiners = Vec::new();
        for i in 0..60 {
            let uuid = Uuid::new_v4();
            let name = format!("Burst{i}");
            if i == 0 {
                for _ in 0..2000 {
                    state.increment_kill(uuid);
                }
            }
            mock_server.add_player(PlayerSnapshot::new(
                EntityId(100 + i),
                uuid,
                name.clone(),
                Location::default(),
                sock(),
            ));
            manager.events().fire(&mut PlayerJoinEvent {
                uuid,
                username: name.clone(),
                join_message: None,
            });
            burst_joiners.push((uuid, name));
        }

        // Burst59 quits before drain -> must be removed from pending_join_sync cleanly
        let (quitter_uuid, quitter_name) = burst_joiners.pop().unwrap();
        mock_server.remove_player(quitter_uuid);
        manager.events().fire(&mut PlayerQuitEvent {
            uuid: quitter_uuid,
            username: quitter_name.clone(),
            quit_message: None,
        });
        assert!(!state.is_pending_join(quitter_uuid));

        // Burst58 enters an active Playing BedWars match before drain -> must remain suppressed
        let (playing_uuid, playing_name) = burst_joiners.pop().unwrap();
        bw_mock.set_player_arena(playing_uuid, "lighthouse", ArenaState::Playing);

        // Initial login world transfer ("world" -> "bw_lobby") for a pending joiner AND a
        // concurrent `resync_unsynced_players` call must NOT bypass the chunked join-sync queue!
        manager.events().fire(&mut PlayerWorldChangeEvent {
            uuid: burst_joiners[0].0,
            from_world: "world".to_string(),
            to_world: "bw_lobby".to_string(),
        });
        assert!(state.is_pending_join(burst_joiners[0].0));
        assert!(mock_server.tablist_teams().is_empty());
        resync_unsynced_players(counting_server.as_ref(), manager.services(), &state);
        assert!(
            mock_server.tablist_teams().is_empty(),
            "resync_unsynced_players must leave queued joiners to the chunked join-wave drain"
        );
        counting_server.reset_counts();

        // 59 queued entries (58 unsuppressed + 1 active Playing) -> 3 chunks (25, 25, 9) at ticks 40, 41, 42
        manager.scheduler().tick(39, counting_server.as_ref());
        assert_eq!(counting_server.online_players_calls(), 0);
        assert!(mock_server.tablist_teams().is_empty());

        // Tick 40: Chunk 1 (25 joiners)
        manager.scheduler().tick(40, counting_server.as_ref());
        assert_eq!(counting_server.online_players_calls(), 1);
        assert_eq!(state.synced_viewers.len(), 11 + JOIN_SYNC_BATCH_LIMIT);
        assert!(state.join_sync_scheduled.load(Ordering::Acquire));

        // Tick 41: Chunk 2 (next 25 joiners)
        manager.scheduler().tick(41, counting_server.as_ref());
        assert_eq!(counting_server.online_players_calls(), 2);
        assert_eq!(state.synced_viewers.len(), 11 + JOIN_SYNC_BATCH_LIMIT * 2);
        assert!(state.join_sync_scheduled.load(Ordering::Acquire));

        // Tick 42: Chunk 3 (final 8 unsuppressed + 1 suppressed Playing joiner)
        manager.scheduler().tick(42, counting_server.as_ref());
        assert_eq!(
            counting_server.online_players_calls(),
            3,
            "60-player join burst must only call online_players() once per chunk (3 total, not 60)"
        );
        assert_eq!(state.synced_viewers.len(), 11 + 58);
        assert!(state.is_pending_join_empty());
        assert!(!state.join_sync_scheduled.load(Ordering::Acquire));
        assert!(!state.synced_viewers.contains(&playing_uuid));
        assert!(!state.broadcast_tier.contains_key(&playing_uuid));

        // Verify complete, duplicate-free sync across all 58 unsuppressed burst joiners + 11 existing players
        let teams_burst = mock_server.tablist_teams();
        let mut seen_burst: HashMap<(Uuid, String), String> = HashMap::new();
        for (viewer, team, target, ..) in &teams_burst {
            assert_ne!(
                *viewer, playing_uuid,
                "active BedWars match player must not receive kt_* updates"
            );
            assert_ne!(
                target, &playing_name,
                "active BedWars match player must not be broadcast to kt_* teams"
            );
            assert_ne!(
                target, &quitter_name,
                "player who quit before drain must not be broadcast"
            );
            let prev = seen_burst.insert((*viewer, target.clone()), team.clone());
            assert!(
                prev.is_none(),
                "duplicate tablist team emission across chunks for viewer={viewer} target={target}"
            );
        }

        // Every existing player received all 58 unsuppressed burst joiners; every unsuppressed burst
        // joiner received all 69 unsuppressed online players (11 existing + 58 burst).
        assert_eq!(seen_burst.len(), 11 * 58 + 58 * (11 + 58));
        assert_eq!(
            seen_burst.get(&(existing_lobby, "Burst0".to_string())).map(String::as_str),
            Some("kt_01_god")
        );
        assert_eq!(
            seen_burst
                .get(&(burst_joiners[57].0, "Burst0".to_string()))
                .map(String::as_str),
            Some("kt_01_god")
        );
        assert_eq!(
            seen_burst
                .get(&(burst_joiners[0].0, "Burst57".to_string()))
                .map(String::as_str),
            Some("kt_04_newbie")
        );

        // --- Part 3: Post-burst single joiner schedules cleanly (zero lost wakeups) ---
        mock_server.clear_recorded();
        counting_server.reset_counts();
        let late_joiner = Uuid::new_v4();
        mock_server.add_player(PlayerSnapshot::new(
            EntityId(999),
            late_joiner,
            "LateJoiner",
            Location::default(),
            sock(),
        ));
        manager.events().fire(&mut PlayerJoinEvent {
            uuid: late_joiner,
            username: "LateJoiner".to_string(),
            join_message: None,
        });
        manager.scheduler().tick(61, counting_server.as_ref());
        assert_eq!(counting_server.online_players_calls(), 0);
        manager.scheduler().tick(62, counting_server.as_ref());
        assert_eq!(counting_server.online_players_calls(), 1);
        assert!(state.synced_viewers.contains(&late_joiner));
        assert!(mock_server.tablist_teams().iter().any(|(v, team, target, ..)| {
            *v == existing_lobby && target == "LateJoiner" && team == "kt_04_newbie"
        }));

        manager.disable_all();
    }

    #[test]
    fn persisted_capacity_cap_bounds_memory_and_disk_under_bot_flood() {
        let dir = tempfile::tempdir().unwrap();

        // Default cap equals MAX_PERSISTED_KILL_ENTRIES and zero cap clamps safely to at least 1
        let default_cap = KillTitlePlugin::with_data_path(dir.path().join("default.json"));
        assert_eq!(default_cap.max_persisted_entries(), MAX_PERSISTED_KILL_ENTRIES);
        let clamped = KillTitlePlugin::with_max_persisted_entries(dir.path().join("clamped.json"), 0);
        assert_eq!(clamped.max_persisted_entries(), 1);

        // Part A: Small exact cap (cap = 8, batch = 0)
        let data_path = dir.path().join("cap_small.json");
        let plugin = KillTitlePlugin::with_max_persisted_entries(&data_path, 8);
        assert_eq!(plugin.max_persisted_entries(), 8);

        let bots: Vec<Uuid> = (0..40).map(|_| Uuid::new_v4()).collect();
        for &bot in &bots {
            plugin.state.increment_kill(bot);
            assert!(
                plugin.state.persisted.read().len() <= 8,
                "persisted entry count must never exceed cap during offline bot flood"
            );
        }

        assert_eq!(plugin.state.persisted.read().len(), 8);
        for &evicted in &bots[..32] {
            assert_eq!(
                plugin.get_kills(evicted),
                0,
                "oldest offline 1-kill bot must be evicted first"
            );
        }
        for &retained in &bots[32..] {
            assert_eq!(
                plugin.get_kills(retained),
                1,
                "most recent offline 1-kill bots should remain within capacity"
            );
        }

        assert!(plugin.flush_now());
        let on_disk: BTreeMap<Uuid, u64> =
            serde_json::from_str(&std::fs::read_to_string(&data_path).unwrap()).unwrap();
        assert_eq!(on_disk.len(), 8);
        for &retained in &bots[32..] {
            assert_eq!(on_disk.get(&retained), Some(&1));
        }

        // Part B: Amortized batch eviction (cap = 64 -> batch = 3, target = 61)
        let batch_path = dir.path().join("cap_batch.json");
        let batch_plugin = KillTitlePlugin::with_max_persisted_entries(&batch_path, 64);
        let batch_bots: Vec<Uuid> = (0..110).map(|_| Uuid::new_v4()).collect();

        for &bot in &batch_bots[..64] {
            batch_plugin.state.increment_kill(bot);
        }
        assert_eq!(batch_plugin.state.persisted.read().len(), 64);

        // 65th distinct insert triggers batch eviction down to target = 64 - 3 = 61
        batch_plugin.state.increment_kill(batch_bots[64]);
        assert_eq!(batch_plugin.state.persisted.read().len(), 61);
        assert_eq!(
            batch_plugin.get_kills(batch_bots[64]),
            1,
            "newly credited killer must be protected from immediate eviction"
        );
        for &evicted in &batch_bots[..4] {
            assert_eq!(batch_plugin.get_kills(evicted), 0);
        }

        // Next 3 inserts grow cleanly back to 64 without re-pruning
        for (idx, &bot) in batch_bots[65..68].iter().enumerate() {
            batch_plugin.state.increment_kill(bot);
            assert_eq!(batch_plugin.state.persisted.read().len(), 62 + idx);
        }

        // Remaining inserts stay strictly <= 64 in memory and on disk
        for &bot in &batch_bots[68..] {
            batch_plugin.state.increment_kill(bot);
            assert!(batch_plugin.state.persisted.read().len() <= 64);
        }
        assert!(batch_plugin.flush_now());
        let batch_on_disk: BTreeMap<Uuid, u64> =
            serde_json::from_str(&std::fs::read_to_string(&batch_path).unwrap()).unwrap();
        assert!(batch_on_disk.len() <= 64);
    }

    #[test]
    fn veteran_and_online_players_survive_eviction_ahead_of_offline_bots() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("veterans.json");
        let plugin = KillTitlePlugin::with_max_persisted_entries(&data_path, 8);

        let god = Uuid::new_v4();
        let elite = Uuid::new_v4();
        let warrior = Uuid::new_v4();
        let online_rookie = Uuid::new_v4();
        let quitter = Uuid::new_v4();

        // Seed offline veterans FIRST (oldest touched_seq)
        for _ in 0..2000 {
            plugin.state.increment_kill(god);
        }
        for _ in 0..500 {
            plugin.state.increment_kill(elite);
        }
        for _ in 0..100 {
            plugin.state.increment_kill(warrior);
        }

        // Currently online 1-kill player and currently online 2-kill player
        plugin.state.load_player_into_cache(online_rookie);
        plugin.state.increment_kill(online_rookie);

        plugin.state.load_player_into_cache(quitter);
        plugin.state.increment_kill(quitter);
        plugin.state.increment_kill(quitter);

        // Flood 25 distinct 1-kill bots (first 15 join/kill/quit, next 10 offline kills)
        let bots: Vec<Uuid> = (0..25).map(|_| Uuid::new_v4()).collect();
        for &bot in &bots[..15] {
            plugin.state.load_player_into_cache(bot);
            plugin.state.increment_kill(bot);
            plugin.state.drop_player_from_cache(bot);
            assert!(plugin.state.persisted.read().len() <= 8);
        }
        for &bot in &bots[15..] {
            plugin.state.increment_kill(bot);
            assert!(plugin.state.persisted.read().len() <= 8);
        }

        // All 3 offline veterans + both online players survive; only the 3 newest bots remain
        assert_eq!(plugin.state.persisted.read().len(), 8);
        assert_eq!(plugin.get_kills(god), 2000);
        assert_eq!(plugin.get_tier(god), KillTitleTier::God);
        assert_eq!(plugin.get_kills(elite), 500);
        assert_eq!(plugin.get_tier(elite), KillTitleTier::Elite);
        assert_eq!(plugin.get_kills(warrior), 100);
        assert_eq!(plugin.get_tier(warrior), KillTitleTier::Warrior);
        assert_eq!(plugin.get_kills(online_rookie), 1);
        assert!(plugin.state.persisted.read().contains_key(&online_rookie));
        assert_eq!(plugin.get_kills(quitter), 2);
        assert!(plugin.state.persisted.read().contains_key(&quitter));

        for &evicted in &bots[..22] {
            assert_eq!(plugin.get_kills(evicted), 0);
        }
        for &retained in &bots[22..] {
            assert_eq!(plugin.get_kills(retained), 1);
        }

        // Quitter disconnects (drops from online_cache -> persisted with protect_uuid), then 10
        // more offline 1-kill bots arrive: quitter (2 kills) and online_rookie (online, 1 kill)
        // both continue to survive ahead of offline 1-kill bots.
        plugin.state.drop_player_from_cache(quitter);
        let extra_bots: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
        for &bot in &extra_bots {
            plugin.state.increment_kill(bot);
            assert!(plugin.state.persisted.read().len() <= 8);
        }

        assert_eq!(plugin.get_kills(god), 2000);
        assert_eq!(plugin.get_kills(elite), 500);
        assert_eq!(plugin.get_kills(warrior), 100);
        assert_eq!(plugin.get_kills(quitter), 2);
        assert_eq!(plugin.get_kills(online_rookie), 1);
        assert!(plugin.state.persisted.read().contains_key(&online_rookie));

        // Verify LRU tie-breaking refresh on join/quit among the 3 surviving offline 1-kill bots:
        // extra_bots[7] (oldest), extra_bots[8] (middle), extra_bots[9] (newest).
        let refreshed = extra_bots[7];
        let oldest_untouched = extra_bots[8];
        let newest_bot = extra_bots[9];
        assert_eq!(plugin.state.load_player_into_cache(refreshed), 1);
        plugin.state.drop_player_from_cache(refreshed);

        let final_bot = Uuid::new_v4();
        plugin.state.increment_kill(final_bot);
        assert_eq!(
            plugin.get_kills(oldest_untouched),
            0,
            "oldest untouched offline 1-kill bot should be evicted after refreshed bot rejoined"
        );
        assert_eq!(plugin.get_kills(refreshed), 1);
        assert_eq!(plugin.get_kills(newest_bot), 1);
        assert_eq!(plugin.get_kills(final_bot), 1);

        // Flush to disk and reload: exact BTreeMap<Uuid, u64> JSON format and bounded entries
        assert!(plugin.flush_now());
        let on_disk: BTreeMap<Uuid, u64> =
            serde_json::from_str(&std::fs::read_to_string(&data_path).unwrap()).unwrap();
        assert_eq!(on_disk.len(), 8);
        assert_eq!(on_disk.get(&god), Some(&2000));
        assert_eq!(on_disk.get(&elite), Some(&500));
        assert_eq!(on_disk.get(&warrior), Some(&100));
        assert_eq!(on_disk.get(&quitter), Some(&2));
        assert_eq!(on_disk.get(&online_rookie), Some(&1));

        let reloaded = KillTitlePlugin::with_max_persisted_entries(&data_path, 8);
        reloaded.state.load_from_disk();
        assert_eq!(reloaded.get_kills(god), 2000);
        assert_eq!(reloaded.get_kills(elite), 500);
        assert_eq!(reloaded.get_kills(warrior), 100);
        assert_eq!(reloaded.get_kills(quitter), 2);
        assert_eq!(reloaded.get_kills(online_rookie), 1);
    }

    #[test]
    fn oversized_disk_json_is_bounded_on_load_and_save_enforces_cap() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("oversized.json");

        let god = Uuid::new_v4();
        let elite = Uuid::new_v4();
        let warrior = Uuid::new_v4();
        let mid1 = Uuid::new_v4();
        let mid2 = Uuid::new_v4();
        let bots: Vec<Uuid> = (0..45).map(|_| Uuid::new_v4()).collect();
        let zeros: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();

        let mut seed: BTreeMap<Uuid, u64> = BTreeMap::new();
        seed.insert(god, 2500);
        seed.insert(elite, 600);
        seed.insert(warrior, 150);
        seed.insert(mid1, 25);
        seed.insert(mid2, 10);
        for &bot in &bots {
            seed.insert(bot, 1);
        }
        for &zero in &zeros {
            seed.insert(zero, 0);
        }
        std::fs::write(&data_path, serde_json::to_string_pretty(&seed).unwrap()).unwrap();

        // Loading oversized JSON trims cleanly to cap while preserving highest-kill players
        // and marks state dirty so the compacted file flushes automatically.
        let plugin = KillTitlePlugin::with_max_persisted_entries(&data_path, 8);
        plugin.state.load_from_disk();
        assert!(!plugin.state.is_load_failed());
        assert!(
            plugin.state.dirty.load(Ordering::Acquire),
            "compacting oversized/zero-polluted kill_titles.json on load must mark state dirty"
        );
        assert!(plugin.is_dirty());
        assert_eq!(plugin.state.persisted.read().len(), 8);
        assert_eq!(plugin.get_kills(god), 2500);
        assert_eq!(plugin.get_kills(elite), 600);
        assert_eq!(plugin.get_kills(warrior), 150);
        assert_eq!(plugin.get_kills(mid1), 25);
        assert_eq!(plugin.get_kills(mid2), 10);
        for &zero in &zeros {
            assert!(!plugin.state.persisted.read().contains_key(&zero));
        }
        assert_eq!(
            bots.iter().filter(|&&b| plugin.get_kills(b) == 1).count(),
            3
        );

        // Defensive check: save_to_disk_locked also enforces the cap on both `persisted` and the
        // merged online_cache snapshot while protecting currently online players and veterans.
        {
            let mut persisted = plugin.state.persisted.write();
            for _ in 0..20 {
                persisted.insert(
                    Uuid::new_v4(),
                    PersistedKillEntry {
                        kills: 1,
                        touched_seq: plugin.state.next_touch_seq(),
                    },
                );
            }
        }
        assert_eq!(plugin.state.persisted.read().len(), 28);

        let online_player = Uuid::new_v4();
        plugin.state.online_cache.insert(online_player, 1);
        plugin.state.dirty.store(true, Ordering::Release);

        assert!(plugin.flush_now());
        assert_eq!(plugin.state.persisted.read().len(), 8);

        let on_disk: BTreeMap<Uuid, u64> =
            serde_json::from_str(&std::fs::read_to_string(&data_path).unwrap()).unwrap();
        assert_eq!(on_disk.len(), 8);
        assert_eq!(on_disk.get(&god), Some(&2500));
        assert_eq!(on_disk.get(&elite), Some(&600));
        assert_eq!(on_disk.get(&warrior), Some(&150));
        assert_eq!(on_disk.get(&mid1), Some(&25));
        assert_eq!(on_disk.get(&mid2), Some(&10));
        assert_eq!(on_disk.get(&online_player), Some(&1));

        // Reloading the already-compacted clean file must NOT mark state dirty.
        let clean = KillTitlePlugin::with_max_persisted_entries(&data_path, 8);
        clean.state.load_from_disk();
        assert!(!clean.state.dirty.load(Ordering::Acquire));
        assert!(!clean.is_dirty());
        assert!(!clean.flush_now());
    }
}
