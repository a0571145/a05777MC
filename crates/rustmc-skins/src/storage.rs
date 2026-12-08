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
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

static SKIN_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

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

#[derive(Default)]
struct FlushControl {
    pending: bool,
    shutdown: bool,
}

/// Thread-safe in-memory skin cache & override store backed by an async coalescing disk flusher.
pub struct SkinStorage {
    data_path: RwLock<PathBuf>,
    overrides: RwLock<HashMap<Uuid, String>>,
    cache: RwLock<HashMap<String, CachedSkinEntry>>,
    save_lock: Mutex<()>,
    load_failed: AtomicBool,
    dirty: AtomicBool,
    write_version: AtomicU64,
    flushed_version: AtomicU64,
    worker_running: AtomicBool,
    flush_lock: Mutex<FlushControl>,
    flush_cv: Condvar,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl SkinStorage {
    /// Creates a new [`SkinStorage`] targeting `data_path`.
    pub fn new(data_path: PathBuf) -> Self {
        Self {
            data_path: RwLock::new(data_path),
            overrides: RwLock::new(HashMap::new()),
            cache: RwLock::new(HashMap::new()),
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

    /// Updates the target file path (used before loading when resolving dynamic plugin data dirs).
    pub fn set_data_path(&self, path: PathBuf) {
        *self.data_path.write() = path;
    }

    /// Returns the currently configured persistence path.
    pub fn data_path(&self) -> PathBuf {
        self.data_path.read().clone()
    }

    /// Returns the custom skin override bound to `uuid`, if any.
    pub fn get_override(&self, uuid: Uuid) -> Option<String> {
        self.overrides.read().get(&uuid).cloned()
    }

    /// Persists a custom skin binding `uuid -> skin_name` and schedules an async flush.
    pub fn set_override(&self, uuid: Uuid, skin_name: String) {
        let trimmed = skin_name.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        {
            let mut map = self.overrides.write();
            if map.get(&uuid).is_some_and(|existing| existing == &trimmed) {
                return;
            }
            map.insert(uuid, trimmed);
        }
        self.mark_dirty_and_schedule();
    }

    /// Removes any custom skin binding for `uuid`. Returns `true` if one existed.
    pub fn remove_override(&self, uuid: Uuid) -> bool {
        let removed = self.overrides.write().remove(&uuid).is_some();
        if removed {
            self.mark_dirty_and_schedule();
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
        let cache = self.cache.read();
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
        self.cache.write().insert(
            key,
            CachedSkinEntry {
                value: texture.value,
                signature: texture.signature,
                fetched_at_unix,
            },
        );
        self.mark_dirty_and_schedule();
    }

    /// Returns all currently cached skin names (lowercase, sorted).
    pub fn cached_skin_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.cache.read().keys().cloned().collect();
        names.sort();
        names
    }

    /// Returns a deterministic snapshot suitable for JSON serialization or test assertions.
    pub fn snapshot(&self) -> SkinStorageFile {
        let overrides = self.overrides.read();
        let cache = self.cache.read();
        SkinStorageFile {
            player_overrides: overrides
                .iter()
                .map(|(&u, name)| (u, name.clone()))
                .collect(),
            skin_cache: cache
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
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
                        {
                            let mut ov = self.overrides.write();
                            ov.clear();
                            for (u, name) in file.player_overrides {
                                let trimmed = name.trim().to_string();
                                if !trimmed.is_empty() {
                                    ov.insert(u, trimmed);
                                }
                            }
                        }
                        {
                            let mut cache = self.cache.write();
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
                        }
                        self.load_failed.store(false, Ordering::Release);
                    }
                    Err(parse_err) => {
                        self.overrides.write().clear();
                        self.cache.write().clear();
                        match backup_corrupt_file(&path) {
                            Ok(backup_path) => {
                                self.load_failed.store(false, Ordering::Release);
                                tracing::warn!(
                                    path = %path.display(),
                                    backup = %backup_path.display(),
                                    error = %parse_err,
                                    "解析 skins_cache.json 失败，已备份损坏文件并使用空皮肤缓存"
                                );
                            }
                            Err(backup_err) => {
                                self.load_failed.store(true, Ordering::Release);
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
                self.overrides.write().clear();
                self.cache.write().clear();
                self.load_failed.store(false, Ordering::Release);
            }
            Err(err) => {
                self.load_failed.store(true, Ordering::Release);
                tracing::error!(
                    path = %path.display(),
                    error = %err,
                    "读取 skins_cache.json 发生 I/O 错误，已启用写入保护"
                );
            }
        }
    }

    /// Spawns the single coalescing background flush thread if not already running.
    pub fn start_background_flusher(self: &Arc<Self>) {
        let mut guard = self.worker.lock();
        if guard.is_some() {
            return;
        }
        {
            let mut ctrl = self.flush_lock.lock();
            ctrl.shutdown = false;
            ctrl.pending = false;
        }
        let storage = Arc::clone(self);
        match std::thread::Builder::new()
            .name("rustmc-skins-io".to_string())
            .spawn(move || loop {
                let should_exit = {
                    let mut ctrl = storage.flush_lock.lock();
                    while !ctrl.shutdown && !ctrl.pending {
                        storage.flush_cv.wait(&mut ctrl);
                    }
                    let exit = ctrl.shutdown;
                    ctrl.pending = false;
                    exit
                };
                storage.flush_if_dirty();
                if should_exit {
                    break;
                }
            }) {
            Ok(handle) => {
                self.worker_running.store(true, Ordering::Release);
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
        if self.worker_running.load(Ordering::Acquire) {
            let mut ctrl = self.flush_lock.lock();
            ctrl.pending = true;
            self.flush_cv.notify_one();
        } else {
            self.flush_if_dirty();
        }
    }

    /// Cleanly stops the background flush thread and guarantees any dirty state is flushed to disk.
    pub fn stop_and_flush(&self) {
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

    /// Flushes dirty state atomically to disk. Returns `true` if a write succeeded.
    pub fn flush_if_dirty(&self) -> bool {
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
