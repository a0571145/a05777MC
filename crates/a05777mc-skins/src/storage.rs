//! Persistent JSON storage (`data/skins_cache.json`) with coalesced background flushing
//! and atomic temporary-file replacement.

use crate::provider::SkinTexture;
use parking_lot::{Condvar, Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

static SKIN_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Maximum number of skin texture entries retained in RAM and `skins_cache.json`.
pub const MAX_CACHE_ENTRIES: usize = 10_000;

/// Maximum number of per-player skin override entries retained in RAM and `skins_cache.json`.
pub const MAX_OVERRIDE_ENTRIES: usize = MAX_CACHE_ENTRIES;

/// Minimum override capacity threshold above which LRU eviction drops a small batch below the cap
/// to amortize quickselect cost to O(1) per insert under sustained flood attacks.
const OVERRIDE_BATCH_MIN_CAP: usize = 64;

/// Maximum extra LRU override entries evicted per batch when capacity is exceeded.
const OVERRIDE_BATCH_MAX_DROP: usize = 256;

/// Coalescing interval for background `a05777mc-skins-io` disk flushes.
const FLUSH_COALESCE_INTERVAL: Duration = Duration::from_secs(5);

/// Default TTL (6 hours) used for expired-entry pruning until updated from `SkinsConfig`.
const DEFAULT_PRUNE_TTL_SECS: u64 = 21_600;

/// Single cached skin texture entry persisted in `data/skins_cache.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedSkinEntry {
    pub value: String,
    pub signature: String,
    pub fetched_at_unix: u64,
}

impl CachedSkinEntry {
    /// Returns `true` if this entry is still valid at `now_unix` under `ttl_secs`.
    pub fn is_valid_at(&self, now_unix: u64, ttl_secs: u64) -> bool {
        if ttl_secs == 0 || self.value.is_empty() || self.signature.is_empty() {
            return false;
        }
        now_unix.saturating_sub(self.fetched_at_unix) < ttl_secs
    }

    /// Converts this entry into a [`SkinTexture`].
    pub fn to_texture(&self) -> SkinTexture {
        SkinTexture {
            value: self.value.clone(),
            signature: self.signature.clone(),
        }
    }
}

/// On-disk JSON representation of `data/skins_cache.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkinStorageFile {
    /// Map of player UUID -> chosen skin username (from `/skin <name>` or `/skin set`).
    #[serde(default)]
    pub player_overrides: BTreeMap<Uuid, String>,
    /// Map of lowercase skin username -> cached signed texture + fetch timestamp.
    #[serde(default)]
    pub skin_cache: BTreeMap<String, CachedSkinEntry>,
}

struct OverrideEntry {
    skin_name: String,
    touched_seq: AtomicU64,
}

#[derive(Default)]
struct FlushControl {
    pending: bool,
    shutdown: bool,
}

struct SkinStorageInner {
    data_path: RwLock<PathBuf>,
    overrides: RwLock<HashMap<Uuid, OverrideEntry>>,
    override_seq: AtomicU64,
    max_override_entries: usize,
    cache: RwLock<HashMap<String, CachedSkinEntry>>,
    cache_ttl_secs: AtomicU64,
    save_lock: Mutex<()>,
    load_failed: AtomicBool,
    dirty: AtomicBool,
    write_version: AtomicU64,
    flushed_version: AtomicU64,
    worker_running: AtomicBool,
    flush_lock: Mutex<FlushControl>,
    flush_cv: Condvar,
}

impl SkinStorageInner {
    fn data_path(&self) -> PathBuf {
        self.data_path.read().clone()
    }

    fn next_override_seq(&self) -> u64 {
        self.override_seq.fetch_add(1, Ordering::Relaxed)
    }

    /// Computes the post-eviction target size when `overrides.len() > max_override_entries`.
    ///
    /// Small caps (`< 64`) evict strictly to `cap` (1-by-1 deterministic LRU), while larger caps
    /// evict a bounded batch below `cap` so `overrides.len()` never exceeds `cap` at any instant
    /// while amortizing eviction cost to O(1) per insert.
    fn override_evict_target(&self) -> usize {
        let cap = self.max_override_entries;
        let batch = if cap >= OVERRIDE_BATCH_MIN_CAP {
            (cap / 20).min(OVERRIDE_BATCH_MAX_DROP)
        } else {
            0
        };
        cap.saturating_sub(batch).max(1)
    }

    fn prune_overrides_locked(
        overrides: &mut HashMap<Uuid, OverrideEntry>,
        target_len: usize,
    ) -> usize {
        let before = overrides.len();
        if before <= target_len {
            return 0;
        }
        if target_len == 0 {
            overrides.clear();
            return before;
        }
        let excess = before - target_len;
        let mut entries: Vec<(u64, Uuid)> = overrides
            .iter()
            .map(|(&uuid, entry)| (entry.touched_seq.load(Ordering::Relaxed), uuid))
            .collect();
        entries.select_nth_unstable_by_key(excess, |(seq, _)| *seq);
        for (_, uuid) in entries.into_iter().take(excess) {
            overrides.remove(&uuid);
        }
        before.saturating_sub(overrides.len())
    }

    fn prune_expired(&self) -> usize {
        let needs_override_prune = self.overrides.read().len() > self.max_override_entries;
        let overrides_removed = if needs_override_prune {
            let mut overrides = self.overrides.write();
            Self::prune_overrides_locked(&mut overrides, self.max_override_entries)
        } else {
            0
        };
        let ttl_secs = self.cache_ttl_secs.load(Ordering::Relaxed);
        let now = unix_now_secs();
        let cache_removed = {
            let mut cache = self.cache.write();
            Self::prune_cache_locked(&mut cache, now, ttl_secs)
        };
        overrides_removed + cache_removed
    }

    fn prune_cache_locked(
        cache: &mut HashMap<String, CachedSkinEntry>,
        now_unix: u64,
        ttl_secs: u64,
    ) -> usize {
        let before = cache.len();
        if ttl_secs > 0 {
            cache.retain(|_, entry| entry.is_valid_at(now_unix, ttl_secs));
        }
        if cache.len() > MAX_CACHE_ENTRIES {
            let excess = cache.len() - MAX_CACHE_ENTRIES;
            let mut entries: Vec<(u64, String)> = cache
                .iter()
                .map(|(k, v)| (v.fetched_at_unix, k.clone()))
                .collect();
            entries.select_nth_unstable_by_key(excess, |(ts, _)| *ts);
            for (_, key) in entries.into_iter().take(excess) {
                cache.remove(&key);
            }
        }
        before.saturating_sub(cache.len())
    }

    fn snapshot(&self) -> SkinStorageFile {
        let overrides = self.overrides.read();
        let cache = self.cache.read();
        SkinStorageFile {
            player_overrides: overrides
                .iter()
                .map(|(&u, entry)| (u, entry.skin_name.clone()))
                .collect(),
            skin_cache: cache
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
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

    fn mark_dirty_and_schedule(&self) {
        self.write_version.fetch_add(1, Ordering::AcqRel);
        self.dirty.store(true, Ordering::Release);
        self.request_async_flush();
    }

    fn save_to_disk_locked(&self) -> bool {
        if self.load_failed.load(Ordering::Acquire) {
            tracing::error!(
                path = %self.data_path().display(),
                "拒绝写入 skins_cache.json：初始读取失败保护已激活"
            );
            return false;
        }

        let path = self.data_path();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(err) = std::fs::create_dir_all(parent) {
                    tracing::warn!(
                        path = %parent.display(),
                        error = %err,
                        "创建皮肤缓存目录失败"
                    );
                    return false;
                }
            }
        }

        let _ = self.prune_expired();
        let snapshot = self.snapshot();
        let json = match serde_json::to_string_pretty(&snapshot) {
            Ok(j) => j,
            Err(err) => {
                tracing::warn!(error = %err, "序列化 skins_cache.json 失败");
                return false;
            }
        };

        let seq = SKIN_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("skins_cache.json");
        let tmp_path = path.with_file_name(format!("{file_name}.tmp.{}.{seq}", std::process::id()));

        let write_and_rename = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&tmp_path)?;
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp_path, &path)?;
            Ok(())
        })();

        if let Err(err) = write_and_rename {
            let _ = std::fs::remove_file(&tmp_path);
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "保存 skins_cache.json 失败"
            );
            return false;
        }

        #[cfg(unix)]
        {
            let parent_dir = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            if let Ok(dir) = std::fs::File::open(parent_dir) {
                let _ = dir.sync_all();
            }
        }
        true
    }
}

/// Thread-safe in-memory skin cache & override store backed by an async coalescing disk flusher.
///
/// The background `a05777mc-skins-io` thread holds `Arc<SkinStorageInner>` rather than
/// `Arc<SkinStorage>` so dropping the outer handle (or the last `Arc<SkinStorage>`) reliably
/// runs [`Drop`], flushes dirty entries to disk, and joins the worker thread without reference cycles.
pub struct SkinStorage {
    inner: Arc<SkinStorageInner>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for SkinStorage {
    fn drop(&mut self) {
        self.stop_and_flush();
    }
}

impl SkinStorage {
    /// Creates a new [`SkinStorage`] targeting `data_path` with [`MAX_OVERRIDE_ENTRIES`] capacity.
    pub fn new(data_path: PathBuf) -> Self {
        Self::with_max_override_entries(data_path, MAX_OVERRIDE_ENTRIES)
    }

    /// Creates a new [`SkinStorage`] targeting `data_path` with an explicit `max_override_entries`
    /// capacity cap (values `< 1` are clamped to `1`).
    pub fn with_max_override_entries(data_path: PathBuf, max_override_entries: usize) -> Self {
        Self {
            inner: Arc::new(SkinStorageInner {
                data_path: RwLock::new(data_path),
                overrides: RwLock::new(HashMap::new()),
                override_seq: AtomicU64::new(1),
                max_override_entries: max_override_entries.max(1),
                cache: RwLock::new(HashMap::new()),
                cache_ttl_secs: AtomicU64::new(DEFAULT_PRUNE_TTL_SECS),
                save_lock: Mutex::new(()),
                load_failed: AtomicBool::new(false),
                dirty: AtomicBool::new(false),
                write_version: AtomicU64::new(0),
                flushed_version: AtomicU64::new(0),
                worker_running: AtomicBool::new(false),
                flush_lock: Mutex::new(FlushControl::default()),
                flush_cv: Condvar::new(),
            }),
            worker: Mutex::new(None),
        }
    }

    /// Updates the TTL (in seconds) used when pruning expired entries from cache & disk snapshots.
    pub fn set_cache_ttl_secs(&self, ttl_secs: u64) {
        self.inner.cache_ttl_secs.store(ttl_secs, Ordering::Relaxed);
    }

    /// Updates the target file path (used before loading when resolving dynamic plugin data dirs).
    pub fn set_data_path(&self, path: PathBuf) {
        *self.inner.data_path.write() = path;
    }

    /// Returns the currently configured persistence path.
    pub fn data_path(&self) -> PathBuf {
        self.inner.data_path()
    }

    /// Returns the number of currently retained custom skin overrides.
    pub fn override_count(&self) -> usize {
        self.inner.overrides.read().len()
    }

    /// Returns the configured maximum number of retained custom skin overrides.
    pub fn max_override_entries(&self) -> usize {
        self.inner.max_override_entries
    }

    /// Returns the custom skin override bound to `uuid`, if any, refreshing its LRU recency
    /// without acquiring a write lock.
    pub fn get_override(&self, uuid: Uuid) -> Option<String> {
        let map = self.inner.overrides.read();
        let entry = map.get(&uuid)?;
        let seq = self.inner.next_override_seq();
        entry.touched_seq.fetch_max(seq, Ordering::Relaxed);
        Some(entry.skin_name.clone())
    }

    /// Persists a custom skin binding `uuid -> skin_name` and schedules an async flush.
    ///
    /// Enforces `max_override_entries` (default [`MAX_OVERRIDE_ENTRIES`]) via LRU eviction so
    /// in-memory and on-disk override counts remain strictly bounded.
    pub fn set_override(&self, uuid: Uuid, skin_name: String) {
        let trimmed = skin_name.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        {
            let mut map = self.inner.overrides.write();
            let seq = self.inner.next_override_seq();
            if let Some(existing) = map.get_mut(&uuid) {
                existing.touched_seq.fetch_max(seq, Ordering::Relaxed);
                if existing.skin_name == trimmed {
                    return;
                }
                existing.skin_name = trimmed;
            } else {
                map.insert(
                    uuid,
                    OverrideEntry {
                        skin_name: trimmed,
                        touched_seq: AtomicU64::new(seq),
                    },
                );
            }
            if map.len() > self.inner.max_override_entries {
                let target = self.inner.override_evict_target();
                SkinStorageInner::prune_overrides_locked(&mut map, target);
            }
        }
        self.inner.mark_dirty_and_schedule();
    }

    /// Removes any custom skin binding for `uuid`. Returns `true` if one existed.
    pub fn remove_override(&self, uuid: Uuid) -> bool {
        let removed = self.inner.overrides.write().remove(&uuid).is_some();
        if removed {
            self.inner.mark_dirty_and_schedule();
        }
        removed
    }

    /// Looks up a valid (non-expired) cached [`SkinTexture`] for `skin_name` (case-insensitive).
    pub fn get_valid_cached(&self, skin_name: &str, ttl_secs: u64) -> Option<SkinTexture> {
        let key = skin_name.trim().to_ascii_lowercase();
        if key.is_empty() {
            return None;
        }
        let now = unix_now_secs();
        let cache = self.inner.cache.read();
        cache
            .get(&key)
            .filter(|entry| entry.is_valid_at(now, ttl_secs))
            .map(CachedSkinEntry::to_texture)
    }

    /// Inserts or refreshes a cached skin entry with the current UNIX timestamp and schedules flush.
    pub fn put_cached(&self, skin_name: &str, texture: SkinTexture) {
        self.put_cached_with_timestamp(skin_name, texture, unix_now_secs());
    }

    /// Inserts a cached skin entry with an explicit `fetched_at_unix` timestamp (useful in tests).
    pub fn put_cached_with_timestamp(
        &self,
        skin_name: &str,
        texture: SkinTexture,
        fetched_at_unix: u64,
    ) {
        let key = skin_name.trim().to_ascii_lowercase();
        if key.is_empty() || texture.value.is_empty() || texture.signature.is_empty() {
            return;
        }
        {
            let mut cache = self.inner.cache.write();
            cache.insert(
                key,
                CachedSkinEntry {
                    value: texture.value,
                    signature: texture.signature,
                    fetched_at_unix,
                },
            );
            if cache.len() > MAX_CACHE_ENTRIES {
                let ttl_secs = self.inner.cache_ttl_secs.load(Ordering::Relaxed);
                SkinStorageInner::prune_cache_locked(&mut cache, unix_now_secs(), ttl_secs);
            }
        }
        self.inner.mark_dirty_and_schedule();
    }

    /// Prunes expired cache entries and enforces [`MAX_CACHE_ENTRIES`] and `max_override_entries`
    /// (default [`MAX_OVERRIDE_ENTRIES`]). Returns total entries removed.
    pub fn prune_expired(&self) -> usize {
        self.inner.prune_expired()
    }

    /// Returns all currently cached skin names (lowercase, sorted).
    pub fn cached_skin_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.inner.cache.read().keys().cloned().collect();
        names.sort();
        names
    }

    /// Returns a deterministic snapshot suitable for JSON serialization or test assertions.
    pub fn snapshot(&self) -> SkinStorageFile {
        self.inner.snapshot()
    }

    /// Loads `player_overrides` and `skin_cache` from disk (backing up corrupt files safely).
    pub fn load_from_disk(&self) {
        let path = self.data_path();
        match std::fs::read(&path) {
            Ok(raw_bytes) => {
                let parsed = std::str::from_utf8(&raw_bytes)
                    .map_err(|err| format!("无效 UTF-8 编码: {err}"))
                    .and_then(|raw| {
                        serde_json::from_str::<SkinStorageFile>(raw)
                            .map_err(|err| format!("JSON 解析失败: {err}"))
                    });
                match parsed {
                    Ok(file) => {
                        let raw_overrides_len = file.player_overrides.len();
                        let pruned_overrides = {
                            let mut ov = self.inner.overrides.write();
                            ov.clear();
                            for (u, name) in file.player_overrides {
                                let trimmed = name.trim().to_string();
                                if !trimmed.is_empty() {
                                    let seq = self.inner.next_override_seq();
                                    ov.insert(
                                        u,
                                        OverrideEntry {
                                            skin_name: trimmed,
                                            touched_seq: AtomicU64::new(seq),
                                        },
                                    );
                                }
                            }
                            if ov.len() > self.inner.max_override_entries {
                                SkinStorageInner::prune_overrides_locked(
                                    &mut ov,
                                    self.inner.max_override_entries,
                                );
                            }
                            ov.len() < raw_overrides_len
                        };
                        let raw_cache_len = file.skin_cache.len();
                        let pruned_cache = {
                            let mut cache = self.inner.cache.write();
                            cache.clear();
                            for (key, entry) in file.skin_cache {
                                let lower = key.trim().to_ascii_lowercase();
                                if !lower.is_empty()
                                    && !entry.value.is_empty()
                                    && !entry.signature.is_empty()
                                {
                                    cache.insert(lower, entry);
                                }
                            }
                            if !cache.is_empty() {
                                let ttl_secs = self.inner.cache_ttl_secs.load(Ordering::Relaxed);
                                SkinStorageInner::prune_cache_locked(
                                    &mut cache,
                                    unix_now_secs(),
                                    ttl_secs,
                                );
                            }
                            cache.len() < raw_cache_len
                        };
                        self.inner.load_failed.store(false, Ordering::Release);
                        if pruned_overrides || pruned_cache {
                            self.inner.write_version.fetch_add(1, Ordering::AcqRel);
                            self.inner.dirty.store(true, Ordering::Release);
                        }
                    }
                    Err(parse_err) => {
                        self.inner.overrides.write().clear();
                        self.inner.cache.write().clear();
                        match backup_corrupt_file(&path) {
                            Ok(backup_path) => {
                                self.inner.load_failed.store(false, Ordering::Release);
                                tracing::warn!(
                                    path = %path.display(),
                                    backup = %backup_path.display(),
                                    error = %parse_err,
                                    "解析 skins_cache.json 失败，已备份损坏文件并使用空皮肤缓存"
                                );
                            }
                            Err(backup_err) => {
                                self.inner.load_failed.store(true, Ordering::Release);
                                tracing::error!(
                                    path = %path.display(),
                                    parse_error = %parse_err,
                                    backup_error = %backup_err,
                                    "skins_cache.json 已损坏且备份失败，已启用写入保护防止覆盖原文件"
                                );
                            }
                        }
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.inner.overrides.write().clear();
                self.inner.cache.write().clear();
                self.inner.load_failed.store(false, Ordering::Release);
            }
            Err(err) => {
                self.inner.load_failed.store(true, Ordering::Release);
                tracing::error!(
                    path = %path.display(),
                    error = %err,
                    "读取 skins_cache.json 发生 I/O 错误，已启用写入保护"
                );
            }
        }
    }

    /// Spawns the single coalescing background flush thread if not already running.
    pub fn start_background_flusher(&self) {
        let mut guard = self.worker.lock();
        if guard.is_some() {
            return;
        }
        {
            let mut ctrl = self.inner.flush_lock.lock();
            ctrl.shutdown = false;
            ctrl.pending = self.inner.dirty.load(Ordering::Acquire);
        }
        let storage = Arc::clone(&self.inner);
        match std::thread::Builder::new()
            .name("a05777mc-skins-io".to_string())
            .spawn(move || {
                let mut last_flush: Option<Instant> = None;
                loop {
                    let should_exit = {
                        let mut ctrl = storage.flush_lock.lock();
                        while !ctrl.shutdown && !ctrl.pending {
                            storage.flush_cv.wait(&mut ctrl);
                        }
                        if !ctrl.shutdown {
                            let wait_dur = match last_flush {
                                Some(prev) => {
                                    FLUSH_COALESCE_INTERVAL.saturating_sub(prev.elapsed())
                                }
                                None => FLUSH_COALESCE_INTERVAL,
                            };
                            if !wait_dur.is_zero() {
                                let deadline = Instant::now() + wait_dur;
                                while !ctrl.shutdown {
                                    let now = Instant::now();
                                    if now >= deadline {
                                        break;
                                    }
                                    storage.flush_cv.wait_for(&mut ctrl, deadline - now);
                                }
                            }
                        }
                        let exit = ctrl.shutdown;
                        ctrl.pending = false;
                        exit
                    };
                    if storage.flush_if_dirty() {
                        last_flush = Some(Instant::now());
                    }
                    if should_exit {
                        break;
                    }
                }
            }) {
            Ok(handle) => {
                self.inner.worker_running.store(true, Ordering::Release);
                *guard = Some(handle);
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "启动皮肤缓存后台刷新线程失败，将在修改/卸载时同步落盘"
                );
            }
        }
    }

    /// Signals the background flusher (or flushes synchronously if worker is not running).
    pub fn request_async_flush(&self) {
        self.inner.request_async_flush();
    }

    /// Cleanly stops the background flush thread and guarantees any dirty state is flushed to disk.
    pub fn stop_and_flush(&self) {
        self.inner.worker_running.store(false, Ordering::Release);
        {
            let mut ctrl = self.inner.flush_lock.lock();
            ctrl.shutdown = true;
            ctrl.pending = true;
            self.inner.flush_cv.notify_one();
        }
        let handle = self.worker.lock().take();
        if let Some(h) = handle {
            let _ = h.join();
        }
        self.inner.flush_if_dirty();
    }

    /// Deterministically flushes pending dirty state to disk immediately.
    pub fn flush_now(&self) -> bool {
        self.inner.flush_if_dirty()
    }

    /// Flushes dirty state atomically to disk. Returns `true` if a write succeeded.
    pub fn flush_if_dirty(&self) -> bool {
        self.inner.flush_if_dirty()
    }
}

fn backup_corrupt_file(path: &Path) -> std::io::Result<PathBuf> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("skins_cache.json");
    let mut backup = path.with_file_name(format!("{file_name}.corrupt.{ts}"));
    if backup.exists() {
        let seq = SKIN_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        backup = path.with_file_name(format!("{file_name}.corrupt.{ts}.{seq}"));
    }
    std::fs::rename(path, &backup)?;
    Ok(backup)
}

/// Returns the current UNIX timestamp in seconds.
pub fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_arc_skin_storage_flushes_dirty_entries_and_joins_worker_without_cycle() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("drop_flush_cache.json");
        let player_uuid = Uuid::new_v4();

        let storage = Arc::new(SkinStorage::new(data_path.clone()));
        storage.start_background_flusher();

        // Outer Arc must have strong count == 1 (the background thread holds Arc<SkinStorageInner>,
        // never Arc<SkinStorage>, so no strong reference cycle exists).
        assert_eq!(Arc::strong_count(&storage), 1);
        assert_eq!(Arc::strong_count(&storage.inner), 2);
        let weak_outer = Arc::downgrade(&storage);
        let weak_inner = Arc::downgrade(&storage.inner);

        storage.set_override(player_uuid, "Notch".to_string());
        storage.put_cached(
            "Notch",
            SkinTexture {
                value: "DROP_TEST_VAL".to_string(),
                signature: "DROP_TEST_SIG".to_string(),
            },
        );
        assert!(
            !data_path.exists(),
            "dirty writes should still be waiting inside the 5s coalescing window prior to drop"
        );

        // Drop the Arc<SkinStorage> WITHOUT calling `stop_and_flush()` manually.
        let started = Instant::now();
        drop(storage);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "Drop must wake the coalescing flusher and join the thread promptly"
        );
        assert!(
            weak_outer.upgrade().is_none(),
            "outer Arc<SkinStorage> must be deallocated cleanly"
        );
        assert!(
            weak_inner.upgrade().is_none(),
            "background a05777mc-skins-io thread must have exited and dropped its Arc<SkinStorageInner>"
        );

        // Verify all pending dirty entries were atomically flushed to disk on drop.
        let raw = std::fs::read_to_string(&data_path)
            .expect("dropping SkinStorage must flush dirty writes to skins_cache.json");
        let persisted: SkinStorageFile = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            persisted.player_overrides.get(&player_uuid).map(String::as_str),
            Some("Notch")
        );
        let cached = persisted
            .skin_cache
            .get("notch")
            .expect("cached skin entry must be flushed on drop");
        assert_eq!(cached.value, "DROP_TEST_VAL");
        assert_eq!(cached.signature, "DROP_TEST_SIG");
    }

    #[test]
    fn override_cap_evicts_lru_keeps_get_override_touched_and_caps_disk_json() {
        let dir = tempfile::tempdir().unwrap();
        let default_storage = SkinStorage::new(dir.path().join("default_cap.json"));
        assert_eq!(default_storage.max_override_entries(), MAX_OVERRIDE_ENTRIES);
        assert_eq!(default_storage.max_override_entries(), MAX_CACHE_ENTRIES);

        let data_path = dir.path().join("override_lru_cap.json");
        let storage = SkinStorage::with_max_override_entries(data_path.clone(), 8);
        assert_eq!(storage.max_override_entries(), 8);
        storage.start_background_flusher();

        let uuids: Vec<Uuid> = (0..12).map(|_| Uuid::new_v4()).collect();
        for (i, &uuid) in uuids[..8].iter().enumerate() {
            storage.set_override(uuid, format!("Skin{i}"));
        }
        assert_eq!(storage.override_count(), 8);

        // Refresh recency of uuids[0] and uuids[1] via read-only get_override(),
        // and refresh uuids[2] via an idempotent set_override() with the same value.
        assert_eq!(storage.get_override(uuids[0]).as_deref(), Some("Skin0"));
        assert_eq!(storage.get_override(uuids[1]).as_deref(), Some("Skin1"));
        storage.set_override(uuids[2], "Skin2".to_string());

        // Insert 4 more unique players; override_count() must never exceed cap = 8.
        for (offset, &uuid) in uuids[8..].iter().enumerate() {
            let idx = offset + 8;
            storage.set_override(uuid, format!("Skin{idx}"));
            assert!(
                storage.override_count() <= 8,
                "override_count must never exceed cap"
            );
        }
        assert_eq!(storage.override_count(), 8);

        // Least-recently-used entries (uuids[3..7]) must have been evicted.
        for &evicted in &uuids[3..7] {
            assert_eq!(storage.get_override(evicted), None);
        }
        // Recently touched (0, 1, 2), surviving (7), and newly inserted (8..12) must remain.
        for kept_idx in [0usize, 1, 2, 7, 8, 9, 10, 11] {
            assert_eq!(
                storage.get_override(uuids[kept_idx]),
                Some(format!("Skin{kept_idx}"))
            );
        }

        let snap = storage.snapshot();
        assert_eq!(snap.player_overrides.len(), 8);

        storage.stop_and_flush();
        let raw = std::fs::read_to_string(&data_path).unwrap();
        let persisted: SkinStorageFile = serde_json::from_str(&raw).unwrap();
        assert_eq!(persisted.player_overrides.len(), 8);
        for &evicted in &uuids[3..7] {
            assert!(!persisted.player_overrides.contains_key(&evicted));
        }
        for kept_idx in [0usize, 1, 2, 7, 8, 9, 10, 11] {
            let expected = format!("Skin{kept_idx}");
            assert_eq!(
                persisted
                    .player_overrides
                    .get(&uuids[kept_idx])
                    .map(String::as_str),
                Some(expected.as_str())
            );
        }
    }

    #[test]
    fn override_batch_eviction_hysteresis_bounds_flood_attacks() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("override_batch_cap.json");
        let cap = 100usize;
        let storage = SkinStorage::with_max_override_entries(data_path.clone(), cap);
        storage.start_background_flusher();

        let uuids: Vec<Uuid> = (0..601).map(|_| Uuid::new_v4()).collect();
        for (i, &uuid) in uuids[..cap].iter().enumerate() {
            storage.set_override(uuid, format!("Player{i}"));
        }
        assert_eq!(storage.override_count(), cap);

        // Touch the oldest entry via get_override so it becomes the most-recently-used.
        assert_eq!(storage.get_override(uuids[0]).as_deref(), Some("Player0"));

        // Inserting the (cap + 1)-th entry triggers batch eviction down to cap - (cap / 20) = 95.
        storage.set_override(uuids[cap], format!("Player{cap}"));
        assert_eq!(storage.override_count(), 95);
        assert_eq!(storage.get_override(uuids[0]).as_deref(), Some("Player0"));
        assert_eq!(
            storage.get_override(uuids[cap]).as_deref(),
            Some("Player100")
        );
        assert_eq!(storage.get_override(uuids[7]).as_deref(), Some("Player7"));
        for &evicted in &uuids[1..7] {
            assert_eq!(storage.get_override(evicted), None);
        }

        // Simulate a sustained offline-mode flood of 500 additional unique UUIDs.
        for (offset, &uuid) in uuids[(cap + 1)..].iter().enumerate() {
            let idx = cap + 1 + offset;
            storage.set_override(uuid, format!("Flood{idx}"));
            assert!(
                storage.override_count() <= cap,
                "override_count must stay strictly <= cap under flood"
            );
        }

        storage.stop_and_flush();
        let raw = std::fs::read_to_string(&data_path).unwrap();
        let persisted: SkinStorageFile = serde_json::from_str(&raw).unwrap();
        assert!(persisted.player_overrides.len() <= cap);
        assert_eq!(persisted.player_overrides.len(), storage.override_count());
    }

    #[test]
    fn loading_oversized_override_json_caps_memory_and_persisted_file() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("oversized_overrides.json");

        let mut oversized = SkinStorageFile::default();
        for i in 0..25 {
            oversized
                .player_overrides
                .insert(Uuid::new_v4(), format!("LegacySkin{i}"));
        }
        oversized.skin_cache.insert(
            "notch".to_string(),
            CachedSkinEntry {
                value: "NOTCH_V".to_string(),
                signature: "NOTCH_S".to_string(),
                fetched_at_unix: unix_now_secs(),
            },
        );
        std::fs::write(&data_path, serde_json::to_string_pretty(&oversized).unwrap()).unwrap();

        let storage = SkinStorage::with_max_override_entries(data_path.clone(), 10);
        storage.load_from_disk();
        assert_eq!(storage.override_count(), 10);
        assert_eq!(storage.snapshot().player_overrides.len(), 10);
        assert_eq!(storage.cached_skin_names(), vec!["notch".to_string()]);

        // Excess entries pruned on load must mark storage dirty so flushing rewrites the capped JSON.
        assert!(storage.flush_now());
        let reloaded: SkinStorageFile =
            serde_json::from_str(&std::fs::read_to_string(&data_path).unwrap()).unwrap();
        assert_eq!(reloaded.player_overrides.len(), 10);
        assert!(reloaded.skin_cache.contains_key("notch"));

        // Verify prune_expired() also enforces max_override_entries directly if ever exceeded.
        {
            let mut ov = storage.inner.overrides.write();
            for i in 0..5 {
                let seq = storage.inner.next_override_seq();
                ov.insert(
                    Uuid::new_v4(),
                    OverrideEntry {
                        skin_name: format!("Extra{i}"),
                        touched_seq: AtomicU64::new(seq),
                    },
                );
            }
        }
        assert_eq!(storage.override_count(), 15);
        assert_eq!(storage.prune_expired(), 5);
        assert_eq!(storage.override_count(), 10);

        // Verify zero cap clamps safely to 1 without panicking.
        let min_path = dir.path().join("min_cap.json");
        let min_storage = SkinStorage::with_max_override_entries(min_path, 0);
        assert_eq!(min_storage.max_override_entries(), 1);
        let u1 = Uuid::new_v4();
        let u2 = Uuid::new_v4();
        min_storage.set_override(u1, "First".to_string());
        min_storage.set_override(u2, "Second".to_string());
        assert_eq!(min_storage.override_count(), 1);
        assert_eq!(min_storage.get_override(u1), None);
        assert_eq!(min_storage.get_override(u2).as_deref(), Some("Second"));
    }

    #[test]
    fn loading_expired_or_oversized_skin_cache_marks_dirty_for_compaction() {
        let dir = tempfile::tempdir().unwrap();
        let now = unix_now_secs();

        // 1. Expired skin_cache entries pruned on load must mark dirty and compact on flush.
        let expired_path = dir.path().join("expired_cache.json");
        let mut expired_file = SkinStorageFile::default();
        expired_file.skin_cache.insert(
            "stale1".to_string(),
            CachedSkinEntry {
                value: "V1".to_string(),
                signature: "S1".to_string(),
                fetched_at_unix: now.saturating_sub(3_600),
            },
        );
        expired_file.skin_cache.insert(
            "stale2".to_string(),
            CachedSkinEntry {
                value: "V2".to_string(),
                signature: "S2".to_string(),
                fetched_at_unix: now.saturating_sub(7_200),
            },
        );
        expired_file.skin_cache.insert(
            "fresh".to_string(),
            CachedSkinEntry {
                value: "VF".to_string(),
                signature: "SF".to_string(),
                fetched_at_unix: now,
            },
        );
        std::fs::write(
            &expired_path,
            serde_json::to_string_pretty(&expired_file).unwrap(),
        )
        .unwrap();

        let storage = SkinStorage::new(expired_path.clone());
        storage.set_cache_ttl_secs(60);
        storage.load_from_disk();
        assert_eq!(storage.cached_skin_names(), vec!["fresh".to_string()]);
        assert!(
            storage.inner.dirty.load(Ordering::Acquire),
            "pruning expired skin_cache entries on load must mark storage dirty"
        );
        assert_eq!(storage.inner.write_version.load(Ordering::Acquire), 1);
        assert!(storage.flush_now());
        assert!(!storage.inner.dirty.load(Ordering::Acquire));

        let compacted: SkinStorageFile =
            serde_json::from_str(&std::fs::read_to_string(&expired_path).unwrap()).unwrap();
        assert_eq!(compacted.skin_cache.len(), 1);
        assert!(compacted.skin_cache.contains_key("fresh"));

        // Reloading the compacted clean file must NOT mark storage dirty.
        let clean = SkinStorage::new(expired_path);
        clean.set_cache_ttl_secs(60);
        clean.load_from_disk();
        assert!(!clean.inner.dirty.load(Ordering::Acquire));
        assert!(!clean.flush_now());

        // 2. Over-capacity skin_cache entries pruned on load must mark dirty and compact on flush.
        let over_path = dir.path().join("oversized_cache.json");
        let mut over_file = SkinStorageFile::default();
        for i in 0..5 {
            over_file.skin_cache.insert(
                format!("old_{i}"),
                CachedSkinEntry {
                    value: "OV".to_string(),
                    signature: "OS".to_string(),
                    fetched_at_unix: now.saturating_sub(500),
                },
            );
        }
        for i in 0..MAX_CACHE_ENTRIES {
            over_file.skin_cache.insert(
                format!("fresh_{i}"),
                CachedSkinEntry {
                    value: "FV".to_string(),
                    signature: "FS".to_string(),
                    fetched_at_unix: now,
                },
            );
        }
        std::fs::write(&over_path, serde_json::to_string(&over_file).unwrap()).unwrap();

        let over = SkinStorage::new(over_path.clone());
        over.load_from_disk();
        assert_eq!(over.cached_skin_names().len(), MAX_CACHE_ENTRIES);
        assert!(
            over.inner.dirty.load(Ordering::Acquire),
            "pruning over-capacity skin_cache entries on load must mark storage dirty"
        );
        assert_eq!(over.inner.write_version.load(Ordering::Acquire), 1);
        assert!(over.flush_now());

        let reloaded_over: SkinStorageFile =
            serde_json::from_str(&std::fs::read_to_string(&over_path).unwrap()).unwrap();
        assert_eq!(reloaded_over.skin_cache.len(), MAX_CACHE_ENTRIES);
        for i in 0..5 {
            assert!(!reloaded_over.skin_cache.contains_key(&format!("old_{i}")));
        }
        assert!(reloaded_over.skin_cache.contains_key("fresh_0"));
    }
}
