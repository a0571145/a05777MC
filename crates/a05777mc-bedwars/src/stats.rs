//! Persistent JSON file statistics backend implementing [`StatsStorageBackend`]
//! with an async coalescing background disk flusher (zero main-thread `fsync` stalls),
//! untouched-record filtering, and activity-aware bounded LRU eviction.

use chrono::Utc;
use parking_lot::{Condvar, Mutex, RwLock};
use a05777mc_bedwars_api::{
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

/// Default maximum number of player statistics records retained in memory and on disk.
///
/// Prevents unbounded RAM and JSON file growth in offline mode while keeping active/veteran
/// players safely preserved via activity-aware LRU eviction.
pub const MAX_STATS_ENTRIES: usize = 50_000;

/// Leading-edge burst window to coalesce same-tick multi-player saves (e.g. end-of-match).
const BURST_COALESCE_WINDOW: Duration = Duration::from_millis(50);

/// Steady-state coalescing cadence between background JSON disk flushes (~5 seconds).
const FLUSH_COALESCE_INTERVAL: Duration = Duration::from_secs(5);

type EvictionPriorityKey = (bool, u64, u32, u64, i64);

/// Returns `true` iff `stats` is an untouched default level-1 player record with zero recorded
/// match activity, currency, XP, and Quick Buy customization.
pub fn is_untouched_stats(stats: &BedwarsPlayerStats) -> bool {
    stats.kills == 0
        && stats.final_kills == 0
        && stats.deaths == 0
        && stats.final_deaths == 0
        && stats.beds_broken == 0
        && stats.wins == 0
        && stats.losses == 0
        && stats.games_played == 0
        && stats.winstreak == 0
        && stats.best_winstreak == 0
        && stats.coins == 0
        && stats.xp == 0
        && stats.level <= 1
        && stats.quick_buy.is_empty()
        && !stats.quick_buy_customized
}

fn same_stats_semantics(a: &BedwarsPlayerStats, b: &BedwarsPlayerStats) -> bool {
    a.uuid == b.uuid
        && a.username == b.username
        && a.kills == b.kills
        && a.final_kills == b.final_kills
        && a.deaths == b.deaths
        && a.final_deaths == b.final_deaths
        && a.beds_broken == b.beds_broken
        && a.wins == b.wins
        && a.losses == b.losses
        && a.games_played == b.games_played
        && a.winstreak == b.winstreak
        && a.best_winstreak == b.best_winstreak
        && a.coins == b.coins
        && a.xp == b.xp
        && a.level == b.level
        && a.prestige == b.prestige
        && a.quick_buy == b.quick_buy
        && a.quick_buy_customized == b.quick_buy_customized
}

fn eviction_priority_key(stats: &BedwarsPlayerStats) -> EvictionPriorityKey {
    let has_real_match_activity = stats.games_played > 0
        || stats.wins > 0
        || stats.losses > 0
        || stats.kills > 0
        || stats.final_kills > 0
        || stats.beds_broken > 0
        || stats.deaths > 0
        || stats.final_deaths > 0;
    (
        has_real_match_activity,
        stats.games_played.min(100),
        stats.level,
        stats.xp,
        stats.updated_at.timestamp_millis(),
    )
}

#[derive(Default)]
struct FlushControl {
    pending: bool,
    shutdown: bool,
}

struct FileStatsInner {
    path: PathBuf,
    max_entries: usize,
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
    fn prune_cache_locked(
        cache: &mut HashMap<Uuid, BedwarsPlayerStats>,
        max_entries: usize,
        protect_uuid: Option<Uuid>,
    ) -> usize {
        let cap = max_entries.max(1);
        if cache.len() <= cap {
            return 0;
        }
        let batch = if cap >= 64 { (cap / 20).min(256) } else { 0 };
        let target = cap.saturating_sub(batch).max(1);
        let to_evict = cache.len().saturating_sub(target);
        if to_evict == 0 {
            return 0;
        }

        let mut candidates: Vec<(EvictionPriorityKey, Uuid)> = cache
            .iter()
            .filter(|(&uuid, _)| protect_uuid != Some(uuid))
            .map(|(&uuid, stats)| (eviction_priority_key(stats), uuid))
            .collect();
        if candidates.is_empty() {
            return 0;
        }

        let before = cache.len();
        if to_evict >= candidates.len() {
            for (_, uuid) in candidates {
                cache.remove(&uuid);
            }
        } else {
            let (to_remove, _, _) =
                candidates.select_nth_unstable_by_key(to_evict, |(key, _)| *key);
            for &mut (_, uuid) in to_remove {
                cache.remove(&uuid);
            }
        }
        before.saturating_sub(cache.len())
    }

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

        #[cfg(unix)]
        {
            let parent_dir = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            if let Ok(dir) = std::fs::File::open(parent_dir) {
                if let Err(err) = dir.sync_all() {
                    tracing::debug!(
                        path = %parent_dir.display(),
                        error = %err,
                        "failed to fsync BedWars stats parent directory"
                    );
                }
            }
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
/// `a05777mc-bedwars-stats-io` background writer thread.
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
    /// Opens (or initializes) a JSON stats store at `path` bounded to [`MAX_STATS_ENTRIES`]
    /// records and starts its background flusher.
    pub fn open(path: impl Into<PathBuf>) -> anyhow::Result<Self> {
        Self::open_with_max_entries(path, MAX_STATS_ENTRIES)
    }

    /// Opens (or initializes) a JSON stats store at `path` bounded to at most `max_entries`
    /// cached records (clamped to at least 1) and starts its background flusher.
    pub fn open_with_max_entries(
        path: impl Into<PathBuf>,
        max_entries: usize,
    ) -> anyhow::Result<Self> {
        let path = path.into();
        let max_entries = max_entries.max(1);
        let mut loaded_dirty = false;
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
                    Ok(list) => {
                        let mut map = HashMap::with_capacity(list.len().min(max_entries));
                        let mut filtered_untouched = 0usize;
                        for entry in list {
                            if is_untouched_stats(&entry) {
                                filtered_untouched += 1;
                                continue;
                            }
                            map.insert(entry.uuid, entry);
                        }
                        let pruned =
                            FileStatsInner::prune_cache_locked(&mut map, max_entries, None);
                        if pruned > 0 {
                            map.shrink_to_fit();
                        }
                        if filtered_untouched > 0 || pruned > 0 {
                            loaded_dirty = true;
                            tracing::info!(
                                path = %path.display(),
                                retained = map.len(),
                                filtered_untouched,
                                pruned,
                                max_entries,
                                "compacted BedWars stats store on load"
                            );
                        }
                        map
                    }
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
            max_entries,
            cache: RwLock::new(cache),
            io_lock: Mutex::new(()),
            dirty: AtomicBool::new(loaded_dirty),
            write_version: AtomicU64::new(u64::from(loaded_dirty)),
            flushed_version: AtomicU64::new(0),
            worker_running: AtomicBool::new(false),
            flush_lock: Mutex::new(FlushControl::default()),
            flush_cv: Condvar::new(),
        });

        let worker_inner = Arc::clone(&inner);
        let worker_handle = match std::thread::Builder::new()
            .name("a05777mc-bedwars-stats-io".to_string())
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
                    "failed to spawn a05777mc-bedwars-stats-io thread; will flush on shutdown/flush_now"
                );
                None
            }
        };

        if loaded_dirty {
            inner.request_async_flush();
        }

        Ok(Self {
            inner,
            worker: Mutex::new(worker_handle),
        })
    }

    /// Returns the number of cached non-untouched player stats records.
    pub fn len(&self) -> usize {
        self.inner.cache.read().len()
    }

    /// Returns `true` if no player stats records are currently cached.
    pub fn is_empty(&self) -> bool {
        self.inner.cache.read().is_empty()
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
        let mut changed = false;
        {
            let mut cache = self.inner.cache.write();
            if is_untouched_stats(stats) {
                if cache.remove(&stats.uuid).is_some() {
                    changed = true;
                }
            } else {
                let unchanged = cache
                    .get(&stats.uuid)
                    .is_some_and(|existing| same_stats_semantics(existing, stats));
                if !unchanged {
                    let mut entry = stats.clone();
                    entry.updated_at = Utc::now();
                    cache.insert(entry.uuid, entry);
                    FileStatsInner::prune_cache_locked(
                        &mut cache,
                        self.inner.max_entries,
                        Some(stats.uuid),
                    );
                    changed = true;
                }
            }
        }
        if changed {
            self.inner.write_version.fetch_add(1, Ordering::AcqRel);
            self.inner.dirty.store(true, Ordering::Release);
            self.inner.request_async_flush();
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use tempfile::tempdir;

    fn make_active_stats(
        uuid: Uuid,
        name: &str,
        games_played: u64,
        level: u32,
        xp: u64,
        updated_at: chrono::DateTime<Utc>,
    ) -> BedwarsPlayerStats {
        let mut stats = BedwarsPlayerStats::new(uuid, name);
        stats.games_played = games_played;
        stats.level = level;
        stats.xp = xp;
        stats.updated_at = updated_at;
        stats
    }

    fn make_quick_buy_only_bot(
        uuid: Uuid,
        name: &str,
        updated_at: chrono::DateTime<Utc>,
    ) -> BedwarsPlayerStats {
        let mut stats = BedwarsPlayerStats::new(uuid, name);
        stats.quick_buy_customized = true;
        stats.quick_buy.insert(19, "wool".to_string());
        stats.updated_at = updated_at;
        stats
    }

    #[test]
    fn untouched_stats_classifier_covers_all_fields() {
        let base = BedwarsPlayerStats::new(Uuid::new_v4(), "Fresh");
        assert!(is_untouched_stats(&base));

        let mut level_zero = base.clone();
        level_zero.level = 0;
        assert!(is_untouched_stats(&level_zero));

        let mut cases = Vec::new();
        macro_rules! push_mutated {
            ($field:ident, $val:expr) => {{
                let mut s = base.clone();
                s.$field = $val;
                cases.push((stringify!($field), s));
            }};
        }
        push_mutated!(kills, 1);
        push_mutated!(final_kills, 1);
        push_mutated!(deaths, 1);
        push_mutated!(final_deaths, 1);
        push_mutated!(beds_broken, 1);
        push_mutated!(wins, 1);
        push_mutated!(losses, 1);
        push_mutated!(games_played, 1);
        push_mutated!(winstreak, 1);
        push_mutated!(best_winstreak, 1);
        push_mutated!(coins, 1);
        push_mutated!(xp, 1);
        push_mutated!(level, 2);
        push_mutated!(quick_buy_customized, true);

        let mut with_qb = base.clone();
        with_qb.quick_buy.insert(19, "wool".to_string());
        cases.push(("quick_buy", with_qb));

        for (label, stats) in cases {
            assert!(
                !is_untouched_stats(&stats),
                "expected field `{label}` to mark record as touched"
            );
        }
    }

    #[test]
    fn untouched_records_are_not_stored_in_memory_or_written_to_disk() {
        let dir = tempdir().unwrap();
        let stats_path = dir.path().join("bedwars_stats.json");
        let storage = FileStatsStorage::open(&stats_path).unwrap();

        for i in 0..10 {
            let idle = BedwarsPlayerStats::new(Uuid::new_v4(), format!("IdleBot{i}"));
            storage.save_stats(&idle).unwrap();
        }

        assert!(storage.is_empty());
        assert!(!storage.inner.dirty.load(Ordering::Acquire));
        assert!(!storage.flush_now().unwrap());
        assert!(!stats_path.exists());

        // Saving a non-untouched record and then resetting it back to untouched removes it cleanly.
        let player_id = Uuid::new_v4();
        let mut active = BedwarsPlayerStats::new(player_id, "Resettable");
        active.kills = 4;
        storage.save_stats(&active).unwrap();
        assert_eq!(storage.len(), 1);
        storage.flush_now().unwrap();
        assert!(stats_path.exists());

        let reset = BedwarsPlayerStats::new(player_id, "Resettable");
        storage.save_stats(&reset).unwrap();
        assert!(storage.is_empty());
        storage.stop_and_flush();

        let reopened = FileStatsStorage::open(&stats_path).unwrap();
        assert!(reopened.is_empty());
        assert_eq!(
            reopened.load_stats(player_id, "Resettable").unwrap().kills,
            0
        );
    }

    #[test]
    fn nonzero_stats_persist_reload_and_skip_semantic_noop_saves() {
        let dir = tempdir().unwrap();
        let stats_path = dir.path().join("stats.json");
        let player_id = Uuid::new_v4();

        {
            let storage = FileStatsStorage::open(&stats_path).unwrap();
            let mut stats = BedwarsPlayerStats::new(player_id, "Alice");
            stats.kills = 7;
            stats.final_kills = 3;
            stats.beds_broken = 2;
            stats.wins = 1;
            stats.games_played = 2;
            stats.coins = 250;
            stats.add_xp(600);
            storage.save_stats(&stats).unwrap();
            assert_eq!(storage.len(), 1);
            storage.stop_and_flush();
        }

        let reopened = FileStatsStorage::open(&stats_path).unwrap();
        assert_eq!(reopened.len(), 1);
        let loaded = reopened.load_stats(player_id, "Alice").unwrap();
        assert_eq!(loaded.kills, 7);
        assert_eq!(loaded.final_kills, 3);
        assert_eq!(loaded.beds_broken, 2);
        assert_eq!(loaded.wins, 1);
        assert_eq!(loaded.games_played, 2);
        assert_eq!(loaded.coins, 250);
        assert_eq!(loaded.level, 2);
        assert_eq!(loaded.xp, 100);

        // Saving semantically identical stats (even with a different timestamp) is a no-op.
        let mut noop = loaded.clone();
        noop.updated_at = Utc::now() + TimeDelta::seconds(30);
        reopened.save_stats(&noop).unwrap();
        assert_eq!(reopened.inner.write_version.load(Ordering::Acquire), 0);
        assert!(!reopened.flush_now().unwrap());

        // Saving a loss/death change refreshes `updated_at` for accurate LRU recency.
        let stale_ts = Utc::now() - TimeDelta::days(14);
        {
            let mut cache = reopened.inner.cache.write();
            cache.get_mut(&player_id).unwrap().updated_at = stale_ts;
        }
        let mut after_death = reopened.load_stats(player_id, "Alice").unwrap();
        assert_eq!(after_death.updated_at, stale_ts);
        after_death.deaths += 1;
        reopened.save_stats(&after_death).unwrap();
        assert_eq!(reopened.inner.write_version.load(Ordering::Acquire), 1);
        let refreshed_ts = reopened
            .inner
            .cache
            .read()
            .get(&player_id)
            .unwrap()
            .updated_at;
        assert!(refreshed_ts > stale_ts);
    }

    #[test]
    fn open_filters_untouched_records_and_compacts_over_capacity_file() {
        let dir = tempdir().unwrap();
        let stats_path = dir.path().join("legacy_stats.json");
        let now = Utc::now();

        let mut seed = Vec::new();
        let mut veterans = Vec::new();
        for i in 0..4_u64 {
            let id = Uuid::new_v4();
            veterans.push(id);
            seed.push(make_active_stats(
                id,
                &format!("Vet{i}"),
                80,
                5,
                400,
                now - TimeDelta::days(30),
            ));
        }
        let mut mid_tier = Vec::new();
        for i in 0..4_u64 {
            let id = Uuid::new_v4();
            mid_tier.push(id);
            seed.push(make_active_stats(
                id,
                &format!("Mid{i}"),
                10,
                2,
                150,
                now - TimeDelta::days(10),
            ));
        }
        for i in 0..6_i64 {
            seed.push(make_active_stats(
                Uuid::new_v4(),
                &format!("OneGame{i}"),
                1,
                1,
                50,
                now - TimeDelta::hours(i + 1),
            ));
        }
        for i in 0..6_u64 {
            seed.push(make_quick_buy_only_bot(
                Uuid::new_v4(),
                &format!("QuickBuyBot{i}"),
                now,
            ));
        }
        for i in 0..5_u64 {
            seed.push(BedwarsPlayerStats::new(
                Uuid::new_v4(),
                format!("Untouched{i}"),
            ));
        }
        std::fs::write(&stats_path, serde_json::to_vec(&seed).unwrap()).unwrap();

        let storage = FileStatsStorage::open_with_max_entries(&stats_path, 8).unwrap();
        assert_eq!(storage.len(), 8);
        {
            let cache = storage.inner.cache.read();
            for id in veterans.iter().chain(mid_tier.iter()) {
                assert!(
                    cache.contains_key(id),
                    "expected veteran/mid-tier record {id} to survive compaction"
                );
            }
        }
        storage.stop_and_flush();

        let disk_records: Vec<BedwarsPlayerStats> =
            serde_json::from_str(&std::fs::read_to_string(&stats_path).unwrap()).unwrap();
        assert_eq!(disk_records.len(), 8);
        assert!(disk_records.iter().all(|r| !is_untouched_stats(r)));
    }

    #[test]
    fn capacity_cap_evicts_bots_and_oldest_low_activity_and_protects_latest_insert() {
        let dir = tempdir().unwrap();
        let stats_path = dir.path().join("capped_stats.json");
        let storage = FileStatsStorage::open_with_max_entries(&stats_path, 8).unwrap();
        let now = Utc::now();

        // Insert 4 veteran players (high games_played & XP), then backdate them heavily so
        // survival proves activity priority rather than timestamp luck.
        let mut veterans = Vec::new();
        for i in 0..4_u64 {
            let id = Uuid::new_v4();
            veterans.push(id);
            let s = make_active_stats(id, &format!("Veteran{i}"), 75, 4, 300, now);
            storage.save_stats(&s).unwrap();
        }

        // Insert 2 zero-game quick-buy bots and 2 old 1-game records to reach cap = 8.
        let mut initial_bots = Vec::new();
        for i in 0..2_u64 {
            let id = Uuid::new_v4();
            initial_bots.push(id);
            let s = make_quick_buy_only_bot(id, &format!("LobbyBot{i}"), now);
            storage.save_stats(&s).unwrap();
        }
        let mut oldest_one_game = Vec::new();
        for i in 0..2_u64 {
            let id = Uuid::new_v4();
            oldest_one_game.push(id);
            let s = make_active_stats(id, &format!("OldNewbie{i}"), 1, 1, 50, now);
            storage.save_stats(&s).unwrap();
        }
        assert_eq!(storage.len(), 8);

        {
            let mut cache = storage.inner.cache.write();
            for &id in &veterans {
                cache.get_mut(&id).unwrap().updated_at = now - TimeDelta::days(60);
            }
            for (idx, &id) in oldest_one_game.iter().enumerate() {
                cache.get_mut(&id).unwrap().updated_at = now - TimeDelta::days(30 - idx as i64 * 5);
            }
        }

        // Insert 12 additional records (total 20 saves): 4 zero-game bots followed by 8 newer
        // 1-game players. Capacity must never exceed 8 and each newly saved UUID must survive its
        // own save call even when it is a zero-game quick-buy bot.
        let mut extra_bots = Vec::new();
        for i in 0..4_u64 {
            let id = Uuid::new_v4();
            extra_bots.push(id);
            let bot = make_quick_buy_only_bot(id, &format!("BurstBot{i}"), now);
            storage.save_stats(&bot).unwrap();
            assert!(storage.len() <= 8);
            assert!(
                storage.inner.cache.read().contains_key(&id),
                "newly saved record must never be immediately evicted"
            );
        }

        let mut newer_one_game = Vec::new();
        for i in 0..8_i64 {
            let id = Uuid::new_v4();
            newer_one_game.push(id);
            let rec = make_active_stats(id, &format!("FreshPlayer{i}"), 1, 1, 50, now);
            storage.save_stats(&rec).unwrap();
            assert!(storage.len() <= 8);
            assert!(
                storage.inner.cache.read().contains_key(&id),
                "newly saved record must never be immediately evicted"
            );
            // Give each inserted 1-game record a strictly increasing timestamp so LRU order is exact.
            storage.inner.cache.write().get_mut(&id).unwrap().updated_at =
                now - TimeDelta::hours(20 - i);
        }

        assert_eq!(storage.len(), 8);
        {
            let cache = storage.inner.cache.read();
            for &id in &veterans {
                assert!(
                    cache.contains_key(&id),
                    "veteran player {id} must survive eviction"
                );
            }
            for &id in initial_bots.iter().chain(extra_bots.iter()) {
                assert!(
                    !cache.contains_key(&id),
                    "0-game quick-buy bot {id} must be evicted before active players"
                );
            }
            for &id in &oldest_one_game {
                assert!(
                    !cache.contains_key(&id),
                    "oldest 1-game player {id} must be evicted before newer 1-game players"
                );
            }
            for &id in &newer_one_game[4..] {
                assert!(
                    cache.contains_key(&id),
                    "most recent 1-game player {id} should remain in top-8 cap"
                );
            }
        }

        storage.stop_and_flush();
        let disk_records: Vec<BedwarsPlayerStats> =
            serde_json::from_str(&std::fs::read_to_string(&stats_path).unwrap()).unwrap();
        assert_eq!(disk_records.len(), 8);
        for &id in &veterans {
            assert!(disk_records.iter().any(|r| r.uuid == id));
        }
    }

    #[test]
    fn capacity_cap_edge_cases_min_one_and_batch_prune() {
        let dir = tempdir().unwrap();

        // Cap of 0 is clamped to 1 and never panics when evicting all non-protected entries.
        let min_path = dir.path().join("min_cap.json");
        let min_store = FileStatsStorage::open_with_max_entries(&min_path, 0).unwrap();
        for i in 0..5_u64 {
            let id = Uuid::new_v4();
            let s = make_active_stats(id, &format!("Solo{i}"), 1, 1, 10, Utc::now());
            min_store.save_stats(&s).unwrap();
            assert_eq!(min_store.len(), 1);
            assert!(min_store.inner.cache.read().contains_key(&id));
        }
        min_store.stop_and_flush();

        // Cap >= 64 uses amortized batch eviction (batch = (64/20).min(256) = 3 -> target = 61).
        let batch_path = dir.path().join("batch_cap.json");
        let batch_store = FileStatsStorage::open_with_max_entries(&batch_path, 64).unwrap();
        for i in 0..64_u64 {
            let id = Uuid::new_v4();
            let s = make_active_stats(id, &format!("P{i}"), i + 1, 1, 10, Utc::now());
            batch_store.save_stats(&s).unwrap();
        }
        assert_eq!(batch_store.len(), 64);

        let trigger_id = Uuid::new_v4();
        let trigger = make_quick_buy_only_bot(trigger_id, "TriggerBot", Utc::now());
        batch_store.save_stats(&trigger).unwrap();
        assert_eq!(batch_store.len(), 61);
        assert!(batch_store.inner.cache.read().contains_key(&trigger_id));
        batch_store.stop_and_flush();
    }

    #[test]
    fn drop_flushes_dirty_stats_and_has_zero_arc_cycle() {
        let dir = tempdir().unwrap();
        let path_stop = dir.path().join("stop_cycle.json");
        let player_a = Uuid::new_v4();

        let storage = FileStatsStorage::open(&path_stop).unwrap();
        let mut stats_a = BedwarsPlayerStats::new(player_a, "StopPlayer");
        stats_a.wins = 3;
        stats_a.games_played = 5;
        storage.save_stats(&stats_a).unwrap();

        storage.stop_and_flush();
        assert_eq!(
            Arc::strong_count(&storage.inner),
            1,
            "worker thread must exit and release its Arc<FileStatsInner> with zero Arc cycle"
        );
        drop(storage);

        let reloaded_a = FileStatsStorage::open(&path_stop).unwrap();
        assert_eq!(
            reloaded_a.load_stats(player_a, "StopPlayer").unwrap().wins,
            3
        );
        reloaded_a.stop_and_flush();

        // Implicit Drop (without calling flush_now or stop_and_flush) must also flush dirty stats.
        let path_drop = dir.path().join("drop_flush.json");
        let player_b = Uuid::new_v4();
        {
            let drop_storage = FileStatsStorage::open(&path_drop).unwrap();
            let mut stats_b = BedwarsPlayerStats::new(player_b, "DropPlayer");
            stats_b.kills = 12;
            stats_b.games_played = 4;
            drop_storage.save_stats(&stats_b).unwrap();
        }

        let reloaded_b = FileStatsStorage::open(&path_drop).unwrap();
        let loaded_b = reloaded_b.load_stats(player_b, "DropPlayer").unwrap();
        assert_eq!(loaded_b.kills, 12);
        assert_eq!(loaded_b.games_played, 4);
    }
}
