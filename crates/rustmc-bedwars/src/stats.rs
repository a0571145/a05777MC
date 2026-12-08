//! Persistent JSON file statistics backend implementing [`StatsStorageBackend`].

use parking_lot::{Mutex, RwLock};
use rustmc_bedwars_api::{
    BedwarsPlayerStats, LeaderboardEntry, LeaderboardMetric, StatsStorageBackend,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Thread-safe JSON file storage for [`BedwarsPlayerStats`].
pub struct FileStatsStorage {
    path: PathBuf,
    cache: RwLock<HashMap<Uuid, BedwarsPlayerStats>>,
    /// Serializes disk serialization + fsync + atomic rename independently of `cache` so
    /// concurrent `load_stats` / `top_leaderboard` / `find_by_name` readers never block on I/O.
    /// Lock order is strictly `io_lock` -> `cache`.
    io_lock: Mutex<()>,
}

impl FileStatsStorage {
    /// Opens (or initializes) a JSON stats store at `path`.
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
        Ok(Self {
            path,
            cache: RwLock::new(cache),
            io_lock: Mutex::new(()),
        })
    }

    fn flush_serialized(path: &Path, serialized: &str) -> anyhow::Result<()> {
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
        let write_res = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut file = std::fs::File::create(&tmp_path)?;
            file.write_all(serialized.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&tmp_path, path)?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        Ok(())
    }

    /// Looks up cached stats by player UUID or username without creating a new entry.
    pub fn find_by_name(&self, username: &str) -> Option<BedwarsPlayerStats> {
        self.cache
            .read()
            .values()
            .find(|s| s.username.eq_ignore_ascii_case(username))
            .cloned()
    }
}

impl StatsStorageBackend for FileStatsStorage {
    fn load_stats(&self, uuid: Uuid, username: &str) -> anyhow::Result<BedwarsPlayerStats> {
        let cache = self.cache.read();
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
        let _io_guard = self.io_lock.lock();
        let serialized = {
            let cache = self.cache.read();
            if cache.get(&stats.uuid) == Some(stats) {
                return Ok(());
            }
            let mut records: Vec<&BedwarsPlayerStats> = cache
                .iter()
                .filter(|(&uid, _)| uid != stats.uuid)
                .map(|(_, v)| v)
                .collect();
            records.push(stats);
            records.sort_by_key(|r| r.uuid);
            serde_json::to_string_pretty(&records)?
        };
        Self::flush_serialized(&self.path, &serialized)?;
        self.cache.write().insert(stats.uuid, stats.clone());
        Ok(())
    }

    fn top_leaderboard(
        &self,
        metric: LeaderboardMetric,
        limit: usize,
    ) -> anyhow::Result<Vec<LeaderboardEntry>> {
        let cache = self.cache.read();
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
