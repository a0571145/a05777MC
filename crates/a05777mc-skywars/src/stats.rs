//! Atomic JSON statistics, kit selection, and perk toggle persistence (`data/skywars.json`)
//! with coalesced background flushing for `a05777mc-skywars`.

use crate::config::PerkUnlockGamesConfig;
use crate::kits::SkywarsKit;
use crate::perks::{default_enabled_perks, SkywarsPerk};
use parking_lot::{Condvar, Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Coalescing cooldown after a background disk flush so isolated clicks reach disk within
/// milliseconds while bursts coalesce cleanly off the 20 Hz tick thread.
const FLUSH_COALESCE_INTERVAL: Duration = Duration::from_millis(50);

/// Retry backoff if a background disk flush fails transiently while dirty state remains.
const FLUSH_RETRY_INTERVAL: Duration = Duration::from_millis(500);

/// Leaderboard sort metric for `/sw top [wins|kills]`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum LeaderboardMetric {
    #[default]
    Wins,
    Kills,
}

impl LeaderboardMetric {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "wins" | "win" | "w" | "胜场" => Some(Self::Wins),
            "kills" | "kill" | "k" | "击杀" => Some(Self::Kills),
            _ => None,
        }
    }
}

/// Result of attempting to toggle or explicitly enable/disable a SkyWars perk.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PerkToggleOutcome {
    /// Perk was successfully enabled (now ON).
    Enabled,
    /// Perk was successfully disabled (now OFF).
    Disabled,
    /// Perk is locked because `games_played < required_games`.
    Locked {
        games_played: u32,
        required_games: u32,
    },
}

impl PerkToggleOutcome {
    pub const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }

    pub const fn is_locked(self) -> bool {
        matches!(self, Self::Locked { .. })
    }
}

/// Persistent per-player SkyWars record stored in `data/skywars.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerSkywarsStats {
    pub uuid: Uuid,
    pub username: String,
    #[serde(default)]
    pub wins: u32,
    #[serde(default)]
    pub losses: u32,
    #[serde(default)]
    pub kills: u32,
    #[serde(default)]
    pub deaths: u32,
    #[serde(default)]
    pub games_played: u32,
    #[serde(default)]
    pub selected_kit: SkywarsKit,
    #[serde(default = "default_enabled_perks")]
    pub enabled_perks: BTreeSet<SkywarsPerk>,
}

impl PlayerSkywarsStats {
    pub fn new(uuid: Uuid, username: impl Into<String>) -> Self {
        Self {
            uuid,
            username: username.into(),
            wins: 0,
            losses: 0,
            kills: 0,
            deaths: 0,
            games_played: 0,
            selected_kit: SkywarsKit::Default,
            enabled_perks: default_enabled_perks(),
        }
    }

    /// Returns only perks that are BOTH unlocked (`games_played >= required_games(perk)`) AND
    /// manually enabled in `enabled_perks`.
    pub fn effective_enabled_perks(
        &self,
        unlock_cfg: &PerkUnlockGamesConfig,
    ) -> BTreeSet<SkywarsPerk> {
        self.enabled_perks
            .iter()
            .copied()
            .filter(|&perk| unlock_cfg.is_unlocked(perk, self.games_played))
            .collect()
    }

    pub fn wlr(&self) -> f64 {
        if self.losses == 0 {
            f64::from(self.wins)
        } else {
            f64::from(self.wins) / f64::from(self.losses)
        }
    }

    pub fn kdr(&self) -> f64 {
        if self.deaths == 0 {
            f64::from(self.kills)
        } else {
            f64::from(self.kills) / f64::from(self.deaths)
        }
    }
}

/// Leaderboard entry for `/sw top [wins|kills]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaderboardRow {
    pub rank: usize,
    pub uuid: Uuid,
    pub username: String,
    pub wins: u32,
    pub losses: u32,
    pub kills: u32,
    pub deaths: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SkywarsStatsFile {
    #[serde(default = "default_schema_version")]
    version: u32,
    #[serde(default)]
    players: HashMap<Uuid, PlayerSkywarsStats>,
}

/// Current persisted JSON schema version (`v2` tracks `games_played` natively).
const CURRENT_SCHEMA_VERSION: u32 = 2;

const fn default_schema_version() -> u32 {
    1
}

#[derive(Default)]
struct FlushControl {
    pending: bool,
    shutdown: bool,
}

struct SkywarsStorageInner {
    path: RwLock<PathBuf>,
    data: RwLock<SkywarsStatsFile>,
    save_lock: Mutex<()>,
    save_seq: AtomicU64,
    disk_writes: AtomicU64,
    dirty: AtomicBool,
    worker_running: AtomicBool,
    flush_lock: Mutex<FlushControl>,
    flush_cv: Condvar,
}

impl SkywarsStorageInner {
    fn mark_dirty_and_notify(&self) {
        self.dirty.store(true, Ordering::Release);
        if self.worker_running.load(Ordering::Acquire) {
            let mut ctrl = self.flush_lock.lock();
            ctrl.pending = true;
            self.flush_cv.notify_one();
        } else if let Err(err) = self.flush_if_dirty() {
            tracing::warn!("Failed to persist SkyWars stats synchronously: {err}");
        }
    }

    /// Atomically writes the current snapshot if `dirty` is set.
    ///
    /// Serialized under `save_lock`, so calling this from `flush_sync` waits for any in-flight
    /// background write to complete before inspecting `dirty`.
    fn flush_if_dirty(&self) -> anyhow::Result<bool> {
        let _guard = self.save_lock.lock();
        if !self.dirty.swap(false, Ordering::AcqRel) {
            return Ok(false);
        }
        let path = self.path.read().clone();
        let snapshot = self.data.read().clone();
        let seq = self.save_seq.fetch_add(1, Ordering::Relaxed);
        match atomic_write_json(&path, &snapshot, seq) {
            Ok(()) => {
                self.disk_writes.fetch_add(1, Ordering::Relaxed);
                Ok(true)
            }
            Err(err) => {
                self.dirty.store(true, Ordering::Release);
                Err(err)
            }
        }
    }

    fn save_unconditional(&self) -> anyhow::Result<()> {
        let _guard = self.save_lock.lock();
        self.dirty.store(false, Ordering::Release);
        let path = self.path.read().clone();
        let snapshot = self.data.read().clone();
        let seq = self.save_seq.fetch_add(1, Ordering::Relaxed);
        match atomic_write_json(&path, &snapshot, seq) {
            Ok(()) => {
                self.disk_writes.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(err) => {
                self.dirty.store(true, Ordering::Release);
                Err(err)
            }
        }
    }
}

/// Thread-safe persistent storage for SkyWars player stats, selected kits, and perk toggles.
///
/// Mutations update the in-memory table immediately and coalesce atomic disk writes onto a
/// dedicated `a05777mc-skywars-io` background worker thread so the 20 Hz tick thread never blocks
/// on filesystem I/O. Dropping [`SkywarsStorage`] or calling [`Self::flush_sync`] guarantees all
/// prior mutations are durably written to disk.
pub struct SkywarsStorage {
    inner: Arc<SkywarsStorageInner>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for SkywarsStorage {
    fn drop(&mut self) {
        self.shutdown_worker();
    }
}

impl SkywarsStorage {
    pub fn new(path: PathBuf) -> Self {
        let inner = Arc::new(SkywarsStorageInner {
            path: RwLock::new(path),
            data: RwLock::new(SkywarsStatsFile {
                version: CURRENT_SCHEMA_VERSION,
                players: HashMap::new(),
            }),
            save_lock: Mutex::new(()),
            save_seq: AtomicU64::new(0),
            disk_writes: AtomicU64::new(0),
            dirty: AtomicBool::new(false),
            worker_running: AtomicBool::new(false),
            flush_lock: Mutex::new(FlushControl::default()),
            flush_cv: Condvar::new(),
        });

        let bg = Arc::clone(&inner);
        let worker = match std::thread::Builder::new()
            .name("a05777mc-skywars-io".to_string())
            .spawn(move || {
                let mut last_flush: Option<Instant> = None;
                let mut retry_pending = false;
                loop {
                    let should_exit = {
                        let mut ctrl = bg.flush_lock.lock();
                        while !ctrl.shutdown && !ctrl.pending {
                            if retry_pending && bg.dirty.load(Ordering::Acquire) {
                                let wait_res =
                                    bg.flush_cv.wait_for(&mut ctrl, FLUSH_RETRY_INTERVAL);
                                if wait_res.timed_out() {
                                    break;
                                }
                            } else {
                                bg.flush_cv.wait(&mut ctrl);
                            }
                        }
                        if !ctrl.shutdown && ctrl.pending {
                            if let Some(prev) = last_flush {
                                let wait_dur =
                                    FLUSH_COALESCE_INTERVAL.saturating_sub(prev.elapsed());
                                if !wait_dur.is_zero() {
                                    let deadline = Instant::now() + wait_dur;
                                    while !ctrl.shutdown {
                                        let now = Instant::now();
                                        if now >= deadline {
                                            break;
                                        }
                                        bg.flush_cv.wait_for(&mut ctrl, deadline - now);
                                    }
                                }
                            }
                        }
                        let exit = ctrl.shutdown;
                        ctrl.pending = false;
                        exit
                    };

                    match bg.flush_if_dirty() {
                        Ok(true) => {
                            last_flush = Some(Instant::now());
                            retry_pending = false;
                        }
                        Ok(false) => {
                            retry_pending = false;
                        }
                        Err(err) => {
                            tracing::warn!(
                                "Failed to persist SkyWars stats in background worker: {err}"
                            );
                            retry_pending = bg.dirty.load(Ordering::Acquire);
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
                    "Failed to spawn SkyWars background persistence thread; falling back to synchronous saves: {err}"
                );
                None
            }
        };

        Self {
            inner,
            worker: Mutex::new(worker),
        }
    }

    fn shutdown_worker(&self) {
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
        if let Err(err) = self.inner.flush_if_dirty() {
            tracing::warn!("Failed final SkyWars stats flush on shutdown: {err}");
        }
    }

    /// Stops and joins the background persistence worker thread and synchronously flushes any
    /// pending dirty state to disk. Safe to call multiple times; any subsequent mutations persist
    /// synchronously.
    pub fn shutdown_and_flush(&self) {
        self.shutdown_worker();
    }

    pub fn set_path(&self, path: PathBuf) {
        *self.inner.path.write() = path;
    }

    pub fn path(&self) -> PathBuf {
        self.inner.path.read().clone()
    }

    /// Loads persisted records from disk if the file exists.
    ///
    /// Legacy `v1` JSON records (written before `games_played` existed) are migrated once in
    /// memory: if `games_played == 0 && (wins > 0 || losses > 0)`, `games_played` is seeded from
    /// `wins.saturating_add(losses)` and the schema version is promoted to `v2`.
    pub fn load(&self) -> anyhow::Result<()> {
        let path = self.path();
        if !path.is_file() {
            return Ok(());
        }
        let raw = std::fs::read_to_string(&path)?;
        let mut parsed: SkywarsStatsFile = serde_json::from_str(&raw)?;
        if parsed.version < CURRENT_SCHEMA_VERSION {
            for stats in parsed.players.values_mut() {
                if stats.games_played == 0 && (stats.wins > 0 || stats.losses > 0) {
                    stats.games_played = stats.wins.saturating_add(stats.losses);
                }
            }
            parsed.version = CURRENT_SCHEMA_VERSION;
        }
        *self.inner.data.write() = parsed;
        self.inner.dirty.store(false, Ordering::Release);
        Ok(())
    }

    /// Unconditionally persists all player records synchronously to disk via `.tmp.<pid>.<seq>` +
    /// `rename`.
    pub fn save(&self) -> anyhow::Result<()> {
        self.inner.save_unconditional()
    }

    /// Synchronously flushes any pending dirty mutations to disk and waits for any in-progress
    /// background write to finish so callers see durable JSON immediately.
    pub fn flush_sync(&self) -> anyhow::Result<()> {
        self.inner.flush_if_dirty().map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn disk_write_count(&self) -> u64 {
        self.inner.disk_writes.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn is_dirty(&self) -> bool {
        self.inner.dirty.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn is_worker_alive(&self) -> bool {
        self.worker.lock().is_some()
    }

    /// Returns a snapshot of `uuid`'s record, synthesizing defaults if never seen before.
    pub fn get_or_default(&self, uuid: Uuid, username_hint: &str) -> PlayerSkywarsStats {
        let guard = self.inner.data.read();
        if let Some(existing) = guard.players.get(&uuid) {
            let mut copy = existing.clone();
            if !username_hint.is_empty() {
                copy.username = username_hint.to_string();
            }
            copy
        } else {
            PlayerSkywarsStats::new(uuid, username_hint)
        }
    }

    /// Looks up a persisted player record by username (case-insensitive).
    pub fn find_by_username(&self, name: &str) -> Option<PlayerSkywarsStats> {
        self.inner
            .data
            .read()
            .players
            .values()
            .find(|p| p.username.eq_ignore_ascii_case(name))
            .cloned()
    }

    /// Returns `(wins, kills)` for `uuid`.
    pub fn wins_and_kills(&self, uuid: Uuid) -> (u32, u32) {
        self.inner
            .data
            .read()
            .players
            .get(&uuid)
            .map_or((0, 0), |p| (p.wins, p.kills))
    }

    /// Returns `uuid`'s currently selected [`SkywarsKit`] (defaults to [`SkywarsKit::Default`]).
    pub fn selected_kit(&self, uuid: Uuid) -> SkywarsKit {
        self.inner
            .data
            .read()
            .players
            .get(&uuid)
            .map_or(SkywarsKit::Default, |p| p.selected_kit)
    }

    /// Updates `uuid`'s selected [`SkywarsKit`] and schedules async persistence.
    ///
    /// Skips dirtying and disk I/O completely when the kit (and username) is unchanged.
    pub fn set_selected_kit(&self, uuid: Uuid, username: &str, kit: SkywarsKit) {
        let changed = {
            let mut guard = self.inner.data.write();
            if let Some(entry) = guard.players.get_mut(&uuid) {
                let name_changed = !username.is_empty() && entry.username != username;
                let kit_changed = entry.selected_kit != kit;
                if !kit_changed && !name_changed {
                    false
                } else {
                    if name_changed {
                        entry.username = username.to_string();
                    }
                    entry.selected_kit = kit;
                    true
                }
            } else if kit == SkywarsKit::Default {
                false
            } else {
                let mut entry = PlayerSkywarsStats::new(uuid, username);
                entry.selected_kit = kit;
                guard.players.insert(uuid, entry);
                true
            }
        };
        if changed {
            self.inner.mark_dirty_and_notify();
        }
    }

    /// Returns completed SkyWars match count (`games_played`) for `uuid`.
    pub fn games_played(&self, uuid: Uuid) -> u32 {
        self.inner
            .data
            .read()
            .players
            .get(&uuid)
            .map_or(0, |p| p.games_played)
    }

    /// Returns `true` if `uuid` has unlocked `perk` under `unlock_cfg`.
    pub fn is_perk_unlocked(
        &self,
        uuid: Uuid,
        perk: SkywarsPerk,
        unlock_cfg: &PerkUnlockGamesConfig,
    ) -> bool {
        unlock_cfg.is_unlocked(perk, self.games_played(uuid))
    }

    /// Returns all perks currently unlocked for `uuid` under `unlock_cfg`.
    pub fn unlocked_perks(
        &self,
        uuid: Uuid,
        unlock_cfg: &PerkUnlockGamesConfig,
    ) -> BTreeSet<SkywarsPerk> {
        let played = self.games_played(uuid);
        SkywarsPerk::PROGRESSION_ORDER
            .into_iter()
            .filter(|&perk| unlock_cfg.is_unlocked(perk, played))
            .collect()
    }

    /// Returns a snapshot of `uuid`'s raw persisted `enabled_perks` set (empty by default).
    ///
    /// Combat, projectile, pearl, GUI, and stats callers MUST use [`Self::effective_enabled_perks`]
    /// so locked perks can never trigger or display as active.
    pub fn enabled_perks(&self, uuid: Uuid) -> BTreeSet<SkywarsPerk> {
        self.inner
            .data
            .read()
            .players
            .get(&uuid)
            .map_or_else(default_enabled_perks, |p| p.enabled_perks.clone())
    }

    /// Returns ONLY perks that are BOTH unlocked (`games_played >= unlock_cfg.required_games(perk)`)
    /// AND manually enabled in `enabled_perks`.
    pub fn effective_enabled_perks(
        &self,
        uuid: Uuid,
        unlock_cfg: &PerkUnlockGamesConfig,
    ) -> BTreeSet<SkywarsPerk> {
        self.inner
            .data
            .read()
            .players
            .get(&uuid)
            .map_or_else(BTreeSet::new, |p| p.effective_enabled_perks(unlock_cfg))
    }

    /// Toggles `perk` for `uuid` after verifying unlock status under `unlock_cfg`.
    ///
    /// If `perk` is locked, returns [`PerkToggleOutcome::Locked`] without modifying `enabled_perks`
    /// or dirtying storage.
    pub fn toggle_perk(
        &self,
        uuid: Uuid,
        username: &str,
        perk: SkywarsPerk,
        unlock_cfg: &PerkUnlockGamesConfig,
    ) -> PerkToggleOutcome {
        let required_games = unlock_cfg.required_games(perk);
        let outcome = {
            let mut guard = self.inner.data.write();
            let games_played = guard.players.get(&uuid).map_or(0, |p| p.games_played);
            if games_played < required_games {
                return PerkToggleOutcome::Locked {
                    games_played,
                    required_games,
                };
            }
            let entry = guard
                .players
                .entry(uuid)
                .or_insert_with(|| PlayerSkywarsStats::new(uuid, username));
            if !username.is_empty() {
                entry.username = username.to_string();
            }
            if entry.enabled_perks.contains(&perk) {
                entry.enabled_perks.remove(&perk);
                PerkToggleOutcome::Disabled
            } else {
                entry.enabled_perks.insert(perk);
                PerkToggleOutcome::Enabled
            }
        };
        self.inner.mark_dirty_and_notify();
        outcome
    }

    /// Explicitly sets `perk` enabled/disabled for `uuid` after verifying unlock status under
    /// `unlock_cfg`.
    ///
    /// If `perk` is locked, returns [`PerkToggleOutcome::Locked`] without modifying `enabled_perks`
    /// or dirtying storage.
    pub fn set_perk_enabled(
        &self,
        uuid: Uuid,
        username: &str,
        perk: SkywarsPerk,
        enabled: bool,
        unlock_cfg: &PerkUnlockGamesConfig,
    ) -> PerkToggleOutcome {
        let required_games = unlock_cfg.required_games(perk);
        let (changed, outcome) = {
            let mut guard = self.inner.data.write();
            let games_played = guard.players.get(&uuid).map_or(0, |p| p.games_played);
            if games_played < required_games {
                return PerkToggleOutcome::Locked {
                    games_played,
                    required_games,
                };
            }
            let target_outcome = if enabled {
                PerkToggleOutcome::Enabled
            } else {
                PerkToggleOutcome::Disabled
            };
            let changed = if let Some(entry) = guard.players.get_mut(&uuid) {
                let was_enabled = entry.enabled_perks.contains(&perk);
                let name_changed = !username.is_empty() && entry.username != username;
                if was_enabled == enabled && !name_changed {
                    false
                } else {
                    if name_changed {
                        entry.username = username.to_string();
                    }
                    if enabled {
                        entry.enabled_perks.insert(perk);
                    } else {
                        entry.enabled_perks.remove(&perk);
                    }
                    true
                }
            } else if !enabled {
                false
            } else {
                let mut entry = PlayerSkywarsStats::new(uuid, username);
                entry.enabled_perks.insert(perk);
                guard.players.insert(uuid, entry);
                true
            };
            (changed, target_outcome)
        };
        if changed {
            self.inner.mark_dirty_and_notify();
        }
        outcome
    }

    /// Increments `kills` for `killer` (if present), `deaths` + `losses` for `victim`, and (when
    /// `count_game_played` is `true`) increments `victim`'s `games_played` by 1.
    ///
    /// Returns any [`SkywarsPerk`]s newly unlocked for `victim` (`prev < req && new >= req`).
    /// Newly unlocked perks stay OFF by default until the player enables them manually.
    pub fn record_elimination(
        &self,
        victim: (Uuid, &str),
        killer: Option<(Uuid, &str)>,
        count_game_played: bool,
        unlock_cfg: &PerkUnlockGamesConfig,
    ) -> Vec<SkywarsPerk> {
        let newly_unlocked = {
            let mut guard = self.inner.data.write();
            let v_entry = guard
                .players
                .entry(victim.0)
                .or_insert_with(|| PlayerSkywarsStats::new(victim.0, victim.1));
            if !victim.1.is_empty() {
                v_entry.username = victim.1.to_string();
            }
            v_entry.deaths = v_entry.deaths.saturating_add(1);
            v_entry.losses = v_entry.losses.saturating_add(1);
            let unlocked = if count_game_played {
                let prev = v_entry.games_played;
                v_entry.games_played = v_entry.games_played.saturating_add(1);
                let newly = unlock_cfg.newly_unlocked(prev, v_entry.games_played);
                for &perk in &newly {
                    v_entry.enabled_perks.remove(&perk);
                }
                newly
            } else {
                Vec::new()
            };

            if let Some((kuuid, kname)) = killer {
                if kuuid != victim.0 {
                    let k_entry = guard
                        .players
                        .entry(kuuid)
                        .or_insert_with(|| PlayerSkywarsStats::new(kuuid, kname));
                    if !kname.is_empty() {
                        k_entry.username = kname.to_string();
                    }
                    k_entry.kills = k_entry.kills.saturating_add(1);
                }
            }
            unlocked
        };
        self.inner.mark_dirty_and_notify();
        newly_unlocked
    }

    /// Increments `wins` and `games_played` for `winner`, scheduling async persistence.
    ///
    /// Returns any [`SkywarsPerk`]s newly unlocked for `winner` (`prev < req && new >= req`).
    /// Newly unlocked perks stay OFF by default until the player enables them manually.
    pub fn record_win(
        &self,
        winner: Uuid,
        username: &str,
        unlock_cfg: &PerkUnlockGamesConfig,
    ) -> Vec<SkywarsPerk> {
        let newly_unlocked = {
            let mut guard = self.inner.data.write();
            let entry = guard
                .players
                .entry(winner)
                .or_insert_with(|| PlayerSkywarsStats::new(winner, username));
            if !username.is_empty() {
                entry.username = username.to_string();
            }
            let prev = entry.games_played;
            entry.wins = entry.wins.saturating_add(1);
            entry.games_played = entry.games_played.saturating_add(1);
            let newly = unlock_cfg.newly_unlocked(prev, entry.games_played);
            for &perk in &newly {
                entry.enabled_perks.remove(&perk);
            }
            newly
        };
        self.inner.mark_dirty_and_notify();
        newly_unlocked
    }

    /// Increments `games_played` for `player` upon finishing a draw / time-limit timeout without
    /// altering `wins` or `losses`, scheduling async persistence.
    ///
    /// Returns any [`SkywarsPerk`]s newly unlocked for `player` (`prev < req && new >= req`).
    /// Newly unlocked perks stay OFF by default until the player enables them manually.
    pub fn record_draw(
        &self,
        player: Uuid,
        username: &str,
        unlock_cfg: &PerkUnlockGamesConfig,
    ) -> Vec<SkywarsPerk> {
        let newly_unlocked = {
            let mut guard = self.inner.data.write();
            let entry = guard
                .players
                .entry(player)
                .or_insert_with(|| PlayerSkywarsStats::new(player, username));
            if !username.is_empty() {
                entry.username = username.to_string();
            }
            let prev = entry.games_played;
            entry.games_played = entry.games_played.saturating_add(1);
            let newly = unlock_cfg.newly_unlocked(prev, entry.games_played);
            for &perk in &newly {
                entry.enabled_perks.remove(&perk);
            }
            newly
        };
        self.inner.mark_dirty_and_notify();
        newly_unlocked
    }

    /// Returns Top `limit` players sorted by `metric` (wins or kills).
    pub fn top_leaderboard(&self, metric: LeaderboardMetric, limit: usize) -> Vec<LeaderboardRow> {
        let guard = self.inner.data.read();
        let mut entries: Vec<&PlayerSkywarsStats> = guard
            .players
            .values()
            .filter(|p| p.wins > 0 || p.losses > 0 || p.kills > 0 || p.deaths > 0)
            .collect();
        entries.sort_by(|a, b| match metric {
            LeaderboardMetric::Wins => b
                .wins
                .cmp(&a.wins)
                .then_with(|| b.kills.cmp(&a.kills))
                .then_with(|| a.losses.cmp(&b.losses))
                .then_with(|| a.username.cmp(&b.username)),
            LeaderboardMetric::Kills => b
                .kills
                .cmp(&a.kills)
                .then_with(|| b.wins.cmp(&a.wins))
                .then_with(|| a.deaths.cmp(&b.deaths))
                .then_with(|| a.username.cmp(&b.username)),
        });
        entries
            .into_iter()
            .take(limit)
            .enumerate()
            .map(|(idx, p)| LeaderboardRow {
                rank: idx + 1,
                uuid: p.uuid,
                username: p.username.clone(),
                wins: p.wins,
                losses: p.losses,
                kills: p.kills,
                deaths: p.deaths,
            })
            .collect()
    }
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T, seq: u64) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let tmp_name = format!(
        "{}.tmp.{}.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("skywars.json"),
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
