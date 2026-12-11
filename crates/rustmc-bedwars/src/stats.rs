//! Persistent JSON file statistics backend implementing [`StatsStorageBackend`]
//! with an async coalescing background disk flusher (zero main-thread `fsync` stalls).

use parking_lot::{Condvar, Mutex, RwLock};
use rustmc_bedwars_api::{
    BedwarsPlayerStats, LeaderboardEntry, LeaderboardMetric, StatsStorageBackend,
};
use std::collections::HashMap;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Leading-edge burst window to coalesce same-tick multi-player saves (e.g. end-of-match).
const BURST_COALESCE_WINDOW: Duration = Duration::from_millis(50);

/// Steady-state coalescing cadence between background JSON disk flushes (~5 seconds).
const FLUSH_COALESCE_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Default)]
struct FlushControl {
    pending: bool,
    shutdown: bool,
}

struct FileStatsInner {
    path: PathBuf,
    cache: RwLock<HashMap<Uuid, BedwarsPlayerStats>>,
    /// Serializes disk serialization + fsync + atomic rename independently of `cache` so
    /// concurrent `load_stats` / `top_leaderboard` / `find_by_name` readers never block on I/O.
    /// Lock order is strictly `io_lock` -> `cache`.
    io_lock: Mutex<()>,
    dirty: AtomicBool,
    write_version: AtomicU64,
    flushed_version: AtomicU64,
    worker_running: AtomicBool,
    flush_lock: Mutex<FlushControl>,
    flush_cv: Condvar,
}

impl FileStatsInner {
    fn flush_if_dirty(&self) -> anyhow::Result<bool> {
        let _io_guard = self.io_lock.lock();
        if !self.dirty.swap(false, Ordering::AcqRel) {
            return Ok(false);
        }
        let target_ver = self.write_version.load(Ordering::Acquire);
        let records: Vec<BedwarsPlayerStats> = {
            let cache = self.cache.read();
            let mut list: Vec<BedwarsPlayerStats> = cache.values().cloned().collect();
            list.sort_by_key(|r| r.uuid);
            list
        };
        if let Err(err) = Self::write_records_atomic(&self.path, &records) {
            self.dirty.store(true, Ordering::Release);
            return Err(err);
        }
        self.flushed_version
            .fetch_max(target_ver, Ordering::Release);
        Ok(true)
    }

    fn write_records_atomic(path: &Path, records: &[BedwarsPlayerStats]) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }

        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("stats.json");
        let tmp_path = path.with_file_name(format!("{file_name}.tmp.{}.{seq}", std::process::id()));
        let write_res = (|| -> anyhow::Result<()> {
            let mut file = std::fs::File::create(&tmp_path)?;
            {
                let mut writer = BufWriter::new(&mut file);
                serde_json::to_writer(&mut writer, records)?;
                writer.flush()?;
            }
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp_path, path)?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    }

    fn request_async_flush(&self) {
        if self.worker_running.load(Ordering::Acquire) {
            let mut ctrl = self.flush_lock.lock();
            ctrl.pending = true;
            self.flush_cv.notify_one();
        }
    }
}

/// Thread-safe JSON file storage for [`BedwarsPlayerStats`] backed by a single coalescing
/// `rustmc-bedwars-stats-io` background writer thread.
pub struct FileStatsStorage {
    inner: Arc<FileStatsInner>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for FileStatsStorage {
    fn drop(&mut self) {
        self.stop_and_flush();
    }
}

impl FileStatsStorage {
    /// Opens (or initializes) a JSON stats store at `path` and starts its background flusher.
    pub fn open(path: impl Into<PathBuf>) -> anyhow::Result<Self> {
        let path = path.into();
        let cache = if path.exists() {
            let raw = std::fs::read_to_string(&path)?;
            if raw.trim().is_empty() {
                tracing::warn!(
                    path = %path.display(),
                    "empty/0-byte BedWars stats JSON detected; initializing empty store"
                );
                HashMap::new()
            } else {
                match serde_json::from_str::<Vec<BedwarsPlayerStats>>(&raw) {
                    Ok(list) => list.into_iter().map(|s| (s.uuid, s)).collect(),
                    Err(err) => {
                        let ts = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_millis())
                            .unwrap_or(0);
                        let backup_name = format!(
                            "{}.corrupt.{ts}",
                            path.file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("stats.json")
                        );
                        let backup_path = path.with_file_name(backup_name);
                        let _ = std::fs::rename(&path, &backup_path);
                        tracing::error!(
                            path = %path.display(),
                            backup = %backup_path.display(),
                            error = %err,
                            "corrupt BedWars stats JSON detected; backed up corrupt file and initialized empty store"
                        );
                        HashMap::new()
                    }
                }
            }
        } else {
            HashMap::new()
        };

        let inner = Arc::new(FileStatsInner {
            path,
            cache: RwLock::new(cache),
            io_lock: Mutex::new(()),
            dirty: AtomicBool::new(false),
            write_version: AtomicU64::new(0),
            flushed_version: AtomicU64::new(0),
            worker_running: AtomicBool::new(false),
            flush_lock: Mutex::new(FlushControl::default()),
            flush_cv: Condvar::new(),
        });

        let worker_inner = Arc::clone(&inner);
        let worker_handle = match std::thread::Builder::new()
            .name("rustmc-bedwars-stats-io".to_string())
            .spawn(move || {
                let mut last_flush: Option<Instant> = None;
                loop {
                    let should_exit = {
                        let mut ctrl = worker_inner.flush_lock.lock();
                        while !ctrl.shutdown && !ctrl.pending {
                            worker_inner.flush_cv.wait(&mut ctrl);
                        }
                        if !ctrl.shutdown {
                            let wait_dur = match last_flush {
                                Some(prev) => {
                                    FLUSH_COALESCE_INTERVAL.saturating_sub(prev.elapsed())
                                }
                                None => BURST_COALESCE_WINDOW,
                            };
                            if !wait_dur.is_zero() {
                                let deadline = Instant::now() + wait_dur;
                                while !ctrl.shutdown {
                                    let now = Instant::now();
                                    if now >= deadline {
                                        break;
                                    }
                                    worker_inner.flush_cv.wait_for(&mut ctrl, deadline - now);
                                }
                            }
                        }
                        let exit = ctrl.shutdown;
                        ctrl.pending = false;
                        exit
                    };

                    match worker_inner.flush_if_dirty() {
                        Ok(true) => {
                            last_flush = Some(Instant::now());
                        }
                        Ok(false) => {}
                        Err(err) => {
                            tracing::warn!(
                                path = %worker_inner.path.display(),
                                error = %err,
                                "failed to flush BedWars stats JSON in background"
                            );
                        }
                    }

                    if should_exit {
                        break;
                    }
                }
            }) {
            Ok(handle) => {
                inner.worker_running.store(true, Ordering::Release);
                Some(handle)
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "failed to spawn rustmc-bedwars-stats-io thread; will flush on shutdown/flush_now"
                );
                None
            }
        };

        Ok(Self {
            inner,
            worker: Mutex::new(worker_handle),
        })
    }

    /// Synchronously flushes any dirty stats records to disk immediately.
    /// Returns `Ok(true)` if a file write occurred.
    pub fn flush_now(&self) -> anyhow::Result<bool> {
        self.inner.flush_if_dirty()
    }

    /// Stops the background flusher thread and guarantees all dirty stats are written to disk.
    pub fn stop_and_flush(&self) {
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
        self.inner.worker_running.store(false, Ordering::Release);
        if let Err(err) = self.inner.flush_if_dirty() {
            tracing::warn!(
                path = %self.inner.path.display(),
                error = %err,
                "failed to flush BedWars stats JSON on shutdown"
            );
        }
    }

    /// Looks up cached stats by player UUID or username without creating a new entry.
    pub fn find_by_name(&self, username: &str) -> Option<BedwarsPlayerStats> {
        self.inner
            .cache
            .read()
            .values()
            .find(|s| s.username.eq_ignore_ascii_case(username))
            .cloned()
    }
}

impl StatsStorageBackend for FileStatsStorage {
    fn load_stats(&self, uuid: Uuid, username: &str) -> anyhow::Result<BedwarsPlayerStats> {
        let cache = self.inner.cache.read();
        if let Some(existing) = cache.get(&uuid) {
            let mut copy = existing.clone();
            if !username.is_empty() && copy.username != username {
                copy.username = username.to_string();
            }
            return Ok(copy);
        }
        Ok(BedwarsPlayerStats::new(uuid, username))
    }

    fn save_stats(&self, stats: &BedwarsPlayerStats) -> anyhow::Result<()> {
        {
            let mut cache = self.inner.cache.write();
            if cache.get(&stats.uuid) == Some(stats) {
                return Ok(());
            }
            cache.insert(stats.uuid, stats.clone());
        }
        self.inner.write_version.fetch_add(1, Ordering::AcqRel);
        self.inner.dirty.store(true, Ordering::Release);
        self.inner.request_async_flush();
        Ok(())
    }

    fn top_leaderboard(
        &self,
        metric: LeaderboardMetric,
        limit: usize,
    ) -> anyhow::Result<Vec<LeaderboardEntry>> {
        let cache = self.inner.cache.read();
        let mut entries: Vec<(u64, &BedwarsPlayerStats)> = cache
            .values()
            .map(|s| {
                let value = match metric {
                    LeaderboardMetric::Wins => s.wins,
                    LeaderboardMetric::FinalKills => s.final_kills,
                    LeaderboardMetric::BedsBroken => s.beds_broken,
                    LeaderboardMetric::Kills => s.kills,
                    LeaderboardMetric::Level => u64::from(s.level),
                    LeaderboardMetric::Winstreak => s.winstreak,
                    LeaderboardMetric::Coins => s.coins,
                };
                (value, s)
            })
            .collect();

        entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.username.cmp(&b.1.username)));
        entries.truncate(limit);

        Ok(entries
            .into_iter()
            .enumerate()
            .map(|(idx, (value, s))| LeaderboardEntry {
                rank: idx + 1,
                uuid: s.uuid,
                username: s.username.clone(),
                value,
                level: s.level,
                prestige: s.prestige.clone(),
            })
            .collect())
    }
}
