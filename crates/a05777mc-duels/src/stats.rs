//! Internal rating calculation and atomic JSON statistics persistence for `a05777mc-duels`.

use crate::kit::DuelMode;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

const fn default_initial_rating() -> i32 {
    1000
}

/// Per-mode hidden internal rating and win/loss/streak counters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeStats {
    #[serde(default = "default_initial_rating")]
    pub elo: i32,
    #[serde(default)]
    pub wins: u32,
    #[serde(default)]
    pub losses: u32,
    #[serde(default)]
    pub streak: u32,
    #[serde(default)]
    pub best_streak: u32,
}

impl Default for ModeStats {
    fn default() -> Self {
        Self::new(default_initial_rating())
    }
}

impl ModeStats {
    pub const fn new(initial_elo: i32) -> Self {
        Self {
            elo: initial_elo,
            wins: 0,
            losses: 0,
            streak: 0,
            best_streak: 0,
        }
    }

    pub fn wlr(&self) -> f64 {
        if self.losses == 0 {
            f64::from(self.wins)
        } else {
            f64::from(self.wins) / f64::from(self.losses)
        }
    }
}

/// Full player duels record covering all 7 modes separately (`#[serde(default)]` backwards-compatible).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerDuelStats {
    pub uuid: Uuid,
    pub username: String,
    #[serde(default)]
    pub classic: ModeStats,
    #[serde(default)]
    pub nodebuff: ModeStats,
    #[serde(default)]
    pub builduhc: ModeStats,
    #[serde(default)]
    pub boxing: ModeStats,
    #[serde(default)]
    pub bow: ModeStats,
    #[serde(default)]
    pub op: ModeStats,
    #[serde(default)]
    pub combo: ModeStats,
}

impl PlayerDuelStats {
    pub fn new(uuid: Uuid, username: impl Into<String>, initial_elo: i32) -> Self {
        Self {
            uuid,
            username: username.into(),
            classic: ModeStats::new(initial_elo),
            nodebuff: ModeStats::new(initial_elo),
            builduhc: ModeStats::new(initial_elo),
            boxing: ModeStats::new(initial_elo),
            bow: ModeStats::new(initial_elo),
            op: ModeStats::new(initial_elo),
            combo: ModeStats::new(initial_elo),
        }
    }

    pub const fn for_mode(&self, mode: DuelMode) -> &ModeStats {
        match mode {
            DuelMode::Classic => &self.classic,
            DuelMode::NoDebuff => &self.nodebuff,
            DuelMode::BuildUHC => &self.builduhc,
            DuelMode::Boxing => &self.boxing,
            DuelMode::Bow => &self.bow,
            DuelMode::Op => &self.op,
            DuelMode::Combo => &self.combo,
        }
    }

    pub fn for_mode_mut(&mut self, mode: DuelMode) -> &mut ModeStats {
        match mode {
            DuelMode::Classic => &mut self.classic,
            DuelMode::NoDebuff => &mut self.nodebuff,
            DuelMode::BuildUHC => &mut self.builduhc,
            DuelMode::Boxing => &mut self.boxing,
            DuelMode::Bow => &mut self.bow,
            DuelMode::Op => &mut self.op,
            DuelMode::Combo => &mut self.combo,
        }
    }

    /// Total wins summed across all 7 Duels modes.
    pub fn total_wins(&self) -> u32 {
        DuelMode::ALL
            .iter()
            .map(|&m| self.for_mode(m).wins)
            .fold(0u32, u32::saturating_add)
    }

    /// Total losses summed across all 7 Duels modes.
    pub fn total_losses(&self) -> u32 {
        DuelMode::ALL
            .iter()
            .map(|&m| self.for_mode(m).losses)
            .fold(0u32, u32::saturating_add)
    }

    /// Highest active win streak across all 7 Duels modes.
    pub fn max_current_streak(&self) -> u32 {
        DuelMode::ALL
            .iter()
            .map(|&m| self.for_mode(m).streak)
            .max()
            .unwrap_or(0)
    }
}

/// Computed internal rating delta for a single participant after a duel concludes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EloDelta {
    pub uuid: Uuid,
    pub username: String,
    pub before: i32,
    pub after: i32,
    pub delta: i32,
    pub won: bool,
}

/// Leaderboard entry for `/duel top` (sorted strictly by wins/streaks, never hidden rating).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaderboardRow {
    pub rank: usize,
    pub uuid: Uuid,
    pub username: String,
    pub elo: i32,
    pub wins: u32,
    pub losses: u32,
    pub best_streak: u32,
}

/// On-disk JSON file schema for `data/duels.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DuelsStatsFile {
    #[serde(default = "default_schema_version")]
    pub version: u32,
    #[serde(default)]
    pub players: HashMap<Uuid, PlayerDuelStats>,
}

const fn default_schema_version() -> u32 {
    1
}

/// Standard Elo expected score and point delta (`K = 32`, minimum `+1` for a win).
pub fn compute_elo_delta(winner_avg_elo: f64, loser_avg_elo: f64, k_factor: f64) -> i32 {
    let expected_winner = 1.0 / (1.0 + 10.0_f64.powf((loser_avg_elo - winner_avg_elo) / 400.0));
    let raw = (k_factor * (1.0 - expected_winner)).round();
    raw.max(1.0) as i32
}

/// Thread-safe persistent storage for Duels match statistics.
pub struct DuelsStorage {
    path: RwLock<PathBuf>,
    data: RwLock<DuelsStatsFile>,
    save_lock: Mutex<()>,
    save_seq: AtomicU64,
}

impl DuelsStorage {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path: RwLock::new(path),
            data: RwLock::new(DuelsStatsFile {
                version: 1,
                players: HashMap::new(),
            }),
            save_lock: Mutex::new(()),
            save_seq: AtomicU64::new(0),
        }
    }

    pub fn set_path(&self, path: PathBuf) {
        *self.path.write() = path;
    }

    pub fn path(&self) -> PathBuf {
        self.path.read().clone()
    }

    /// Loads persisted stats from disk if the file exists.
    pub fn load(&self) -> anyhow::Result<()> {
        let path = self.path();
        if !path.is_file() {
            return Ok(());
        }
        let raw = std::fs::read_to_string(&path)?;
        let parsed: DuelsStatsFile = serde_json::from_str(&raw)?;
        *self.data.write() = parsed;
        Ok(())
    }

    /// Atomically persists stats to disk via a serialized unique `.tmp.<pid>.<seq>` file + `rename`.
    pub fn save(&self) -> anyhow::Result<()> {
        let _save_guard = self.save_lock.lock();
        let path = self.path();
        let snapshot = self.data.read().clone();
        let seq = self.save_seq.fetch_add(1, Ordering::Relaxed);
        atomic_write_json(&path, &snapshot, seq)
    }

    /// Returns a snapshot of `uuid`'s stats (synthesizing defaults if not yet recorded).
    pub fn get_or_default(
        &self,
        uuid: Uuid,
        username_hint: &str,
        initial_elo: i32,
    ) -> PlayerDuelStats {
        let guard = self.data.read();
        if let Some(existing) = guard.players.get(&uuid) {
            let mut copy = existing.clone();
            if !username_hint.is_empty() {
                copy.username = username_hint.to_string();
            }
            copy
        } else {
            PlayerDuelStats::new(uuid, username_hint, initial_elo)
        }
    }

    /// Returns `(total_wins, max_current_streak)` across all modes for `uuid`.
    pub fn wins_and_streak(&self, uuid: Uuid) -> (u32, u32) {
        self.data
            .read()
            .players
            .get(&uuid)
            .map_or((0, 0), |p| (p.total_wins(), p.max_current_streak()))
    }

    /// Looks up a player record by username (case-insensitive).
    pub fn find_by_username(&self, name: &str) -> Option<PlayerDuelStats> {
        let guard = self.data.read();
        guard
            .players
            .values()
            .find(|p| p.username.eq_ignore_ascii_case(name))
            .cloned()
    }

    /// Returns the player's hidden internal rating for `mode`.
    pub fn elo_for(&self, uuid: Uuid, mode: DuelMode, initial_elo: i32) -> i32 {
        self.data
            .read()
            .players
            .get(&uuid)
            .map_or(initial_elo, |p| p.for_mode(mode).elo)
    }

    /// Records a completed non-draw match, updates wins/losses/streaks & hidden internal rating,
    /// persists atomically, and returns per-player deltas.
    pub fn record_match(
        &self,
        mode: DuelMode,
        winners: &[(Uuid, String)],
        losers: &[(Uuid, String)],
        k_factor: f64,
        initial_elo: i32,
        elo_floor: i32,
    ) -> Vec<EloDelta> {
        if winners.is_empty() || losers.is_empty() {
            return Vec::new();
        }

        let deltas = {
            let mut guard = self.data.write();
            for (uuid, name) in winners.iter().chain(losers.iter()) {
                let entry = guard
                    .players
                    .entry(*uuid)
                    .or_insert_with(|| PlayerDuelStats::new(*uuid, name.clone(), initial_elo));
                if !name.is_empty() {
                    entry.username = name.clone();
                }
            }

            let winner_avg = winners
                .iter()
                .map(|(u, _)| f64::from(guard.players[u].for_mode(mode).elo))
                .sum::<f64>()
                / (winners.len() as f64);
            let loser_avg = losers
                .iter()
                .map(|(u, _)| f64::from(guard.players[u].for_mode(mode).elo))
                .sum::<f64>()
                / (losers.len() as f64);

            let points = compute_elo_delta(winner_avg, loser_avg, k_factor);
            let mut out = Vec::with_capacity(winners.len() + losers.len());

            for (uuid, name) in winners {
                let stats = guard.players.get_mut(uuid).expect("inserted above");
                let ms = stats.for_mode_mut(mode);
                let before = ms.elo;
                ms.elo = before.saturating_add(points);
                ms.wins = ms.wins.saturating_add(1);
                ms.streak = ms.streak.saturating_add(1);
                if ms.streak > ms.best_streak {
                    ms.best_streak = ms.streak;
                }
                out.push(EloDelta {
                    uuid: *uuid,
                    username: name.clone(),
                    before,
                    after: ms.elo,
                    delta: ms.elo - before,
                    won: true,
                });
            }

            for (uuid, name) in losers {
                let stats = guard.players.get_mut(uuid).expect("inserted above");
                let ms = stats.for_mode_mut(mode);
                let before = ms.elo;
                ms.elo = (before - points).max(elo_floor);
                ms.losses = ms.losses.saturating_add(1);
                ms.streak = 0;
                out.push(EloDelta {
                    uuid: *uuid,
                    username: name.clone(),
                    before,
                    after: ms.elo,
                    delta: ms.elo - before,
                    won: false,
                });
            }

            out
        };

        if let Err(err) = self.save() {
            tracing::warn!("Failed to persist duels stats to {:?}: {err}", self.path());
        }
        deltas
    }

    /// Returns Top `limit` players for `mode` sorted by wins desc, best_streak desc, losses asc,
    /// then username asc.
    pub fn top_leaderboard(&self, mode: DuelMode, limit: usize) -> Vec<LeaderboardRow> {
        let guard = self.data.read();
        let mut entries: Vec<&PlayerDuelStats> = guard
            .players
            .values()
            .filter(|p| {
                let m = p.for_mode(mode);
                m.wins > 0 || m.losses > 0
            })
            .collect();
        entries.sort_by(|a, b| {
            let ma = a.for_mode(mode);
            let mb = b.for_mode(mode);
            mb.wins
                .cmp(&ma.wins)
                .then_with(|| mb.best_streak.cmp(&ma.best_streak))
                .then_with(|| ma.losses.cmp(&mb.losses))
                .then_with(|| a.username.cmp(&b.username))
        });
        entries
            .into_iter()
            .take(limit)
            .enumerate()
            .map(|(idx, p)| {
                let m = p.for_mode(mode);
                LeaderboardRow {
                    rank: idx + 1,
                    uuid: p.uuid,
                    username: p.username.clone(),
                    elo: m.elo,
                    wins: m.wins,
                    losses: m.losses,
                    best_streak: m.best_streak,
                }
            })
            .collect()
    }
}

pub(crate) fn atomic_write_json<T: Serialize>(
    path: &Path,
    value: &T,
    seq: u64,
) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let tmp_name = format!(
        "{}.tmp.{}.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("duels.json"),
        std::process::id(),
        seq
    );
    let tmp_path = path.with_file_name(tmp_name);
    let payload = serde_json::to_string_pretty(value)?;
    if let Err(err) =
        std::fs::write(&tmp_path, payload).and_then(|()| std::fs::rename(&tmp_path, path))
    {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}
