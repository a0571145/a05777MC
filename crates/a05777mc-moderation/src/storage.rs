//! Persistent data models and atomic JSON storage (`data/moderation.json`) for `a05777mc-moderation`.

use a05777mc_plugin::{BanSnapshot, MuteSnapshot};
use a05777mc_types::parse_uuid_flexible;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

/// Active player mute record persisted in `data/moderation.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MuteRecord {
    pub uuid: Uuid,
    pub username: String,
    pub reason: String,
    pub issued_by: String,
    pub created_unix_secs: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_unix_secs: Option<i64>,
    /// `true` when created from an unseen offline username via `offline_uuid` and eligible for
    /// UUID rebinding if the player later logs in under an online-mode UUID with the same name.
    #[serde(default)]
    pub inferred_uuid: bool,
}

impl MuteRecord {
    /// Returns `true` if this mute has expired at `now_unix_secs`.
    pub fn is_expired(&self, now_unix_secs: i64) -> bool {
        self.expires_unix_secs
            .is_some_and(|exp| exp <= now_unix_secs)
    }

    /// Returns `true` if this mute matches `uuid` or `username` (case-insensitive).
    pub fn matches_identity(&self, uuid: Option<Uuid>, username: Option<&str>) -> bool {
        let uuid_match = uuid.is_some_and(|u| self.uuid == u);
        let name_match = username.is_some_and(|u| {
            !u.trim().is_empty()
                && !self.username.trim().is_empty()
                && self.username.eq_ignore_ascii_case(u)
        });
        uuid_match || name_match
    }

    /// Converts this record to a public cross-DSO [`MuteSnapshot`].
    pub fn to_snapshot(&self) -> MuteSnapshot {
        MuteSnapshot {
            uuid: self.uuid,
            reason: self.reason.clone(),
            expires_unix_secs: self.expires_unix_secs,
            issued_by: self.issued_by.clone(),
        }
    }
}

/// Active temporary ban record persisted in `data/moderation.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TempBanRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uuid: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    pub reason: String,
    pub issued_by: String,
    pub created_unix_secs: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_unix_secs: Option<i64>,
}

impl TempBanRecord {
    /// Returns `true` if this tempban has expired at `now_unix_secs`.
    pub fn is_expired(&self, now_unix_secs: i64) -> bool {
        self.expires_unix_secs
            .is_some_and(|exp| exp <= now_unix_secs)
    }

    /// Returns `true` if this tempban matches `uuid` or `username` (case-insensitive).
    pub fn matches_identity(&self, uuid: Option<Uuid>, username: Option<&str>) -> bool {
        let uuid_match = uuid.is_some() && self.uuid == uuid;
        let name_match = username.is_some_and(|u| {
            self.username
                .as_deref()
                .is_some_and(|stored| stored.eq_ignore_ascii_case(u))
        });
        uuid_match || name_match
    }

    /// Returns `true` if this tempban matches a CLI target string (UUID or case-insensitive username).
    pub fn matches_target(&self, target: &str) -> bool {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return false;
        }
        if let Ok(parsed_uuid) = parse_uuid_flexible(trimmed) {
            if self.uuid == Some(parsed_uuid) {
                return true;
            }
        }
        self.username
            .as_deref()
            .is_some_and(|u| u.eq_ignore_ascii_case(trimmed))
    }

    /// Human-readable display label (username if known, otherwise UUID string).
    pub fn display_target(&self) -> String {
        if let Some(ref name) = self.username {
            if !name.is_empty() {
                return name.clone();
            }
        }
        self.uuid
            .map(|u| u.to_string())
            .unwrap_or_else(|| "Unknown".to_string())
    }

    /// Converts this record to a public cross-DSO [`BanSnapshot`].
    pub fn to_snapshot(&self) -> BanSnapshot {
        BanSnapshot {
            uuid: self.uuid,
            username: self.username.clone(),
            reason: self.reason.clone(),
            expires_unix_secs: self.expires_unix_secs,
            issued_by: self.issued_by.clone(),
        }
    }
}

/// Kind of moderation action stored in punishment history.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PunishmentKind {
    Mute,
    Unmute,
    TempBan,
    UnTempBan,
}

/// Immutable audit log entry for player punishment history (`/history`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PunishmentHistoryEntry {
    pub id: u64,
    pub kind: PunishmentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_uuid: Option<Uuid>,
    pub target_name: String,
    pub issued_by: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
    pub created_unix_secs: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_unix_secs: Option<i64>,
}

/// Lifecycle state of a player report.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportStatus {
    Open,
    Claimed,
    Closed,
}

impl ReportStatus {
    /// Returns `true` if the report is still unresolved (`Open` or `Claimed`).
    pub const fn is_open(self) -> bool {
        !matches!(self, Self::Closed)
    }
}

/// Persisted player report record with optional auto-locked replay ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportRecord {
    pub id: u64,
    pub reporter_uuid: Uuid,
    pub reporter_name: String,
    pub target_uuid: Uuid,
    pub target_name: String,
    pub reason: String,
    pub world: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_id: Option<String>,
    pub created_unix_secs: i64,
    pub status: ReportStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handled_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
}

/// Aggregated player history snapshot returned for `/history <player>`.
#[derive(Clone, Debug, Default)]
pub struct PlayerHistorySnapshot {
    pub display_name: String,
    pub uuid: Option<Uuid>,
    pub active_mute: Option<MuteRecord>,
    pub active_tempban: Option<TempBanRecord>,
    pub punishments: Vec<PunishmentHistoryEntry>,
    pub reports_received: Vec<ReportRecord>,
    pub reports_submitted: Vec<ReportRecord>,
}

/// On-disk JSON file schema for `data/moderation.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModerationDataFile {
    #[serde(default = "default_schema_version")]
    pub version: u32,
    #[serde(default = "default_next_id")]
    pub next_history_id: u64,
    #[serde(default = "default_next_id")]
    pub next_report_id: u64,
    #[serde(default)]
    pub mutes: HashMap<Uuid, MuteRecord>,
    #[serde(default)]
    pub tempbans: Vec<TempBanRecord>,
    #[serde(default)]
    pub history: Vec<PunishmentHistoryEntry>,
    #[serde(default)]
    pub reports: Vec<ReportRecord>,
    #[serde(default)]
    pub known_players: HashMap<Uuid, String>,
}

const fn default_schema_version() -> u32 {
    1
}

const fn default_next_id() -> u64 {
    1
}

impl Default for ModerationDataFile {
    fn default() -> Self {
        Self {
            version: default_schema_version(),
            next_history_id: default_next_id(),
            next_report_id: default_next_id(),
            mutes: HashMap::new(),
            tempbans: Vec::new(),
            history: Vec::new(),
            reports: Vec::new(),
            known_players: HashMap::new(),
        }
    }
}

/// Thread-safe persistent storage backing `a05777mc-moderation`.
pub struct ModerationStorage {
    path: RwLock<PathBuf>,
    data: RwLock<ModerationDataFile>,
    save_lock: Mutex<()>,
    save_seq: AtomicU64,
}

impl ModerationStorage {
    /// Creates an empty [`ModerationStorage`] targeting `path`.
    pub fn new(path: PathBuf) -> Self {
        Self {
            path: RwLock::new(path),
            data: RwLock::new(ModerationDataFile::default()),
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

    /// Loads persisted moderation data from disk if the file exists.
    pub fn load(&self) -> anyhow::Result<()> {
        let path = self.path();
        if !path.is_file() {
            return Ok(());
        }
        let raw = std::fs::read_to_string(&path)?;
        let mut parsed: ModerationDataFile = serde_json::from_str(&raw)?;
        // Ensure monotonic next IDs even if hand-edited.
        let max_hist = parsed.history.iter().map(|h| h.id).max().unwrap_or(0);
        if parsed.next_history_id <= max_hist {
            parsed.next_history_id = max_hist.saturating_add(1);
        }
        let max_rep = parsed.reports.iter().map(|r| r.id).max().unwrap_or(0);
        if parsed.next_report_id <= max_rep {
            parsed.next_report_id = max_rep.saturating_add(1);
        }
        *self.data.write() = parsed;
        Ok(())
    }

    /// Atomically persists moderation data to disk via a serialized unique `.tmp.<pid>.<seq>` file
    /// and `rename`.
    pub fn save(&self) -> anyhow::Result<()> {
        let _save_guard = self.save_lock.lock();
        let path = self.path();
        let snapshot = self.data.read().clone();
        let seq = self.save_seq.fetch_add(1, Ordering::Relaxed);
        atomic_write_json(&path, &snapshot, seq)
    }

    /// Persists changes and logs any disk error without panicking.
    pub fn save_logged(&self) {
        if let Err(err) = self.save() {
            tracing::warn!(
                path = ?self.path(),
                "Failed to persist moderation data: {err}"
            );
        }
    }

    /// Records a player's UUID and username mapping and reconciles any inferred offline-username
    /// mute onto the player's actual UUID.
    pub fn record_known_player(&self, uuid: Uuid, username: &str) -> bool {
        if username.trim().is_empty() {
            return false;
        }
        let mut guard = self.data.write();
        let mut changed = false;
        match guard.known_players.get(&uuid) {
            Some(existing) if existing == username => {}
            _ => {
                guard.known_players.insert(uuid, username.to_string());
                changed = true;
            }
        }

        // If an inferred offline-UUID mute matches this username, rebind it to the real UUID.
        if !guard.mutes.contains_key(&uuid) {
            let inferred_key = guard
                .mutes
                .iter()
                .find(|(_, m)| m.inferred_uuid && m.username.eq_ignore_ascii_case(username))
                .map(|(k, _)| *k);
            if let Some(old_uuid) = inferred_key {
                if let Some(mut rec) = guard.mutes.remove(&old_uuid) {
                    rec.uuid = uuid;
                    rec.username = username.to_string();
                    rec.inferred_uuid = false;
                    guard.mutes.insert(uuid, rec);
                    changed = true;
                }
            }
        } else if let Some(rec) = guard.mutes.get_mut(&uuid) {
            if rec.username != username || rec.inferred_uuid {
                rec.username = username.to_string();
                rec.inferred_uuid = false;
                changed = true;
            }
        }

        changed
    }

    /// Finds a previously seen player `(uuid, username)` by username (case-insensitive).
    pub fn find_known_by_name(&self, name: &str) -> Option<(Uuid, String)> {
        let guard = self.data.read();
        if let Some((&uuid, uname)) = guard
            .known_players
            .iter()
            .find(|(_, u)| u.eq_ignore_ascii_case(name))
        {
            return Some((uuid, uname.clone()));
        }
        if let Some(m) = guard
            .mutes
            .values()
            .find(|m| !m.inferred_uuid && m.username.eq_ignore_ascii_case(name))
        {
            return Some((m.uuid, m.username.clone()));
        }
        if let Some(tb) = guard.tempbans.iter().find(|tb| {
            tb.uuid.is_some()
                && tb
                    .username
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(name))
        }) {
            if let (Some(u), Some(ref uname)) = (tb.uuid, &tb.username) {
                return Some((u, uname.clone()));
            }
        }
        for r in guard.reports.iter().rev() {
            if r.target_name.eq_ignore_ascii_case(name) {
                return Some((r.target_uuid, r.target_name.clone()));
            }
            if r.reporter_name.eq_ignore_ascii_case(name) {
                return Some((r.reporter_uuid, r.reporter_name.clone()));
            }
        }
        None
    }

    /// Finds the last known username for `uuid`, if recorded.
    pub fn find_known_name_by_uuid(&self, uuid: Uuid) -> Option<String> {
        let guard = self.data.read();
        if let Some(name) = guard.known_players.get(&uuid) {
            return Some(name.clone());
        }
        if let Some(m) = guard.mutes.get(&uuid) {
            return Some(m.username.clone());
        }
        if let Some(tb) = guard.tempbans.iter().find(|tb| tb.uuid == Some(uuid)) {
            if let Some(ref uname) = tb.username {
                return Some(uname.clone());
            }
        }
        for r in guard.reports.iter().rev() {
            if r.target_uuid == uuid {
                return Some(r.target_name.clone());
            }
            if r.reporter_uuid == uuid {
                return Some(r.reporter_name.clone());
            }
        }
        None
    }

    /// Returns all known player usernames (deduplicated, sorted) for tab completion.
    pub fn known_usernames(&self) -> Vec<String> {
        let guard = self.data.read();
        let mut names: Vec<String> = guard.known_players.values().cloned().collect();
        names.sort();
        names.dedup();
        names
    }

    // ---- Mutes ----

    /// Applies (or replaces) a player mute, records a punishment history entry, trims history to
    /// `max_history_entries`, and persists atomically.
    pub fn apply_mute(
        &self,
        record: MuteRecord,
        duration_secs: Option<u64>,
        max_history_entries: usize,
    ) {
        {
            let mut guard = self.data.write();
            if !record.inferred_uuid && !record.username.is_empty() {
                guard
                    .known_players
                    .insert(record.uuid, record.username.clone());
            }
            // Clear any existing mute under another UUID with the same case-insensitive username
            // (covering both inferred offline UUIDs and offline-mode case variants like `Steve`/`steve`).
            let stale_same_name: Vec<Uuid> = guard
                .mutes
                .iter()
                .filter(|(k, m)| {
                    **k != record.uuid
                        && !record.username.trim().is_empty()
                        && m.username.eq_ignore_ascii_case(&record.username)
                })
                .map(|(k, _)| *k)
                .collect();
            for k in stale_same_name {
                guard.mutes.remove(&k);
            }

            let entry = PunishmentHistoryEntry {
                id: alloc_history_id(&mut guard),
                kind: PunishmentKind::Mute,
                target_uuid: Some(record.uuid),
                target_name: record.username.clone(),
                issued_by: record.issued_by.clone(),
                reason: record.reason.clone(),
                duration_secs,
                created_unix_secs: record.created_unix_secs,
                expires_unix_secs: record.expires_unix_secs,
            };
            guard.mutes.insert(record.uuid, record);
            push_history_capped(&mut guard.history, entry, max_history_entries);
        }
        self.save_logged();
    }

    /// Returns the currently active mute matching `uuid` or `username` (case-insensitive,
    /// falling back to `known_players` when `username` is `None`), auto-pruning expired entries.
    pub fn active_mute_for_identity(
        &self,
        uuid: Uuid,
        username: Option<&str>,
        now_unix_secs: i64,
    ) -> Option<MuteRecord> {
        let mut needs_prune = false;
        {
            let guard = self.data.read();
            let resolved_name = username
                .filter(|u| !u.trim().is_empty())
                .or_else(|| guard.known_players.get(&uuid).map(String::as_str));

            if let Some(rec) = guard.mutes.get(&uuid) {
                if rec.is_expired(now_unix_secs) {
                    needs_prune = true;
                } else {
                    return Some(rec.clone());
                }
            }

            if let Some(name) = resolved_name {
                for rec in guard.mutes.values() {
                    if rec.matches_identity(None, Some(name)) {
                        if rec.is_expired(now_unix_secs) {
                            needs_prune = true;
                        } else {
                            return Some(rec.clone());
                        }
                    }
                }
            }
        }

        if !needs_prune {
            return None;
        }

        // Expired match encountered: prune expired mutes under write lock and persist.
        let (found, pruned) = {
            let mut guard = self.data.write();
            let before = guard.mutes.len();
            guard.mutes.retain(|_, m| !m.is_expired(now_unix_secs));
            let pruned = guard.mutes.len() != before;
            let resolved_name = username
                .filter(|u| !u.trim().is_empty())
                .map(str::to_string)
                .or_else(|| guard.known_players.get(&uuid).cloned());
            let found = guard.mutes.get(&uuid).cloned().or_else(|| {
                resolved_name.as_deref().and_then(|name| {
                    guard
                        .mutes
                        .values()
                        .find(|m| m.matches_identity(None, Some(name)))
                        .cloned()
                })
            });
            (found, pruned)
        };
        if pruned {
            self.save_logged();
        }
        found
    }

    /// Returns the currently active mute for `uuid` (or its known case-insensitive username) at
    /// `now_unix_secs`, auto-pruning if expired.
    pub fn active_mute(&self, uuid: Uuid, now_unix_secs: i64) -> Option<MuteRecord> {
        self.active_mute_for_identity(uuid, None, now_unix_secs)
    }

    /// Returns the currently active mute matching `uuid` or `username` (case-insensitive,
    /// matching offline-mode capitalization variants such as `Steve` vs `steve`), auto-pruning
    /// expired entries.
    pub fn active_mute_for_chat(
        &self,
        uuid: Uuid,
        username: &str,
        now_unix_secs: i64,
    ) -> Option<MuteRecord> {
        self.active_mute_for_identity(uuid, Some(username), now_unix_secs)
    }

    /// Removes an active mute matching `target` (UUID or case-insensitive username).
    /// Returns the removed [`MuteRecord`] if an active (non-expired) mute was removed.
    pub fn remove_mute_by_target(
        &self,
        target: &str,
        actor: &str,
        reason: &str,
        now_unix_secs: i64,
        max_history_entries: usize,
    ) -> Option<MuteRecord> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return None;
        }
        let parsed_uuid = parse_uuid_flexible(trimmed).ok();
        let mut pruned_any = false;
        let removed = {
            let mut guard = self.data.write();
            let before_len = guard.mutes.len();
            guard.mutes.retain(|_, m| !m.is_expired(now_unix_secs));
            if guard.mutes.len() != before_len {
                pruned_any = true;
            }

            let matched_key = if let Some(u) = parsed_uuid {
                guard.mutes.contains_key(&u).then_some(u)
            } else {
                guard
                    .mutes
                    .iter()
                    .find(|(_, m)| m.username.eq_ignore_ascii_case(trimmed))
                    .map(|(k, _)| *k)
            };

            if let Some(key) = matched_key {
                let rec = guard.mutes.remove(&key);
                if let Some(ref removed_rec) = rec {
                    let entry = PunishmentHistoryEntry {
                        id: alloc_history_id(&mut guard),
                        kind: PunishmentKind::Unmute,
                        target_uuid: Some(removed_rec.uuid),
                        target_name: removed_rec.username.clone(),
                        issued_by: actor.to_string(),
                        reason: reason.to_string(),
                        duration_secs: None,
                        created_unix_secs: now_unix_secs,
                        expires_unix_secs: None,
                    };
                    push_history_capped(&mut guard.history, entry, max_history_entries);
                }
                rec
            } else {
                None
            }
        };

        if removed.is_some() || pruned_any {
            self.save_logged();
        }
        removed
    }

    /// Lists all active mutes (auto-pruning expired entries first), newest first.
    pub fn list_active_mutes(&self, now_unix_secs: i64) -> Vec<MuteRecord> {
        let (list, pruned) = {
            let mut guard = self.data.write();
            let before = guard.mutes.len();
            guard.mutes.retain(|_, m| !m.is_expired(now_unix_secs));
            let pruned = guard.mutes.len() != before;
            let mut list: Vec<MuteRecord> = guard.mutes.values().cloned().collect();
            list.sort_by(|a, b| {
                b.created_unix_secs
                    .cmp(&a.created_unix_secs)
                    .then_with(|| a.username.cmp(&b.username))
            });
            (list, pruned)
        };
        if pruned {
            self.save_logged();
        }
        list
    }

    // ---- TempBans ----

    /// Applies (or replaces) an active temporary ban, appends punishment history, and persists.
    pub fn apply_tempban(
        &self,
        record: TempBanRecord,
        duration_secs: Option<u64>,
        max_history_entries: usize,
    ) {
        {
            let mut guard = self.data.write();
            if let (Some(u), Some(ref name)) = (record.uuid, &record.username) {
                if !name.is_empty() {
                    guard.known_players.insert(u, name.clone());
                }
            }
            // Replace any existing tempban for the same identity.
            guard
                .tempbans
                .retain(|existing| !existing.matches_identity(record.uuid, record.username.as_deref()));

            let entry = PunishmentHistoryEntry {
                id: alloc_history_id(&mut guard),
                kind: PunishmentKind::TempBan,
                target_uuid: record.uuid,
                target_name: record.display_target(),
                issued_by: record.issued_by.clone(),
                reason: record.reason.clone(),
                duration_secs,
                created_unix_secs: record.created_unix_secs,
                expires_unix_secs: record.expires_unix_secs,
            };
            guard.tempbans.push(record);
            push_history_capped(&mut guard.history, entry, max_history_entries);
        }
        self.save_logged();
    }

    /// Returns the currently active tempban matching `uuid` or `username`, auto-pruning expired entries.
    pub fn active_tempban(
        &self,
        uuid: Option<Uuid>,
        username: Option<&str>,
        now_unix_secs: i64,
    ) -> Option<TempBanRecord> {
        let mut needs_prune = false;
        {
            let guard = self.data.read();
            for ban in &guard.tempbans {
                if ban.is_expired(now_unix_secs) {
                    needs_prune = true;
                    continue;
                }
                if ban.matches_identity(uuid, username) {
                    return Some(ban.clone());
                }
            }
        }
        if !needs_prune {
            return None;
        }

        let (found, pruned) = {
            let mut guard = self.data.write();
            let before = guard.tempbans.len();
            guard.tempbans.retain(|b| !b.is_expired(now_unix_secs));
            let pruned = guard.tempbans.len() != before;
            let found = guard
                .tempbans
                .iter()
                .find(|b| b.matches_identity(uuid, username))
                .cloned();
            (found, pruned)
        };
        if pruned {
            self.save_logged();
        }
        found
    }

    /// Removes active tempban(s) matching `target` (username or UUID string).
    /// Returns the first removed active [`TempBanRecord`] if any matched.
    pub fn remove_tempban_by_target(
        &self,
        target: &str,
        actor: &str,
        reason: &str,
        now_unix_secs: i64,
        max_history_entries: usize,
    ) -> Option<TempBanRecord> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut pruned_any = false;
        let removed = {
            let mut guard = self.data.write();
            let before = guard.tempbans.len();
            guard.tempbans.retain(|b| !b.is_expired(now_unix_secs));
            if guard.tempbans.len() != before {
                pruned_any = true;
            }

            let mut matched: Vec<TempBanRecord> = Vec::new();
            let mut remaining = Vec::with_capacity(guard.tempbans.len());
            for ban in guard.tempbans.drain(..) {
                if ban.matches_target(trimmed) {
                    matched.push(ban);
                } else {
                    remaining.push(ban);
                }
            }
            guard.tempbans = remaining;

            if let Some(first) = matched.into_iter().next() {
                let entry = PunishmentHistoryEntry {
                    id: alloc_history_id(&mut guard),
                    kind: PunishmentKind::UnTempBan,
                    target_uuid: first.uuid,
                    target_name: first.display_target(),
                    issued_by: actor.to_string(),
                    reason: reason.to_string(),
                    duration_secs: None,
                    created_unix_secs: now_unix_secs,
                    expires_unix_secs: None,
                };
                push_history_capped(&mut guard.history, entry, max_history_entries);
                Some(first)
            } else {
                None
            }
        };

        if removed.is_some() || pruned_any {
            self.save_logged();
        }
        removed
    }

    /// Lists all active tempbans (auto-pruning expired entries first), newest first.
    pub fn list_active_tempbans(&self, now_unix_secs: i64) -> Vec<TempBanRecord> {
        let (list, pruned) = {
            let mut guard = self.data.write();
            let before = guard.tempbans.len();
            guard.tempbans.retain(|b| !b.is_expired(now_unix_secs));
            let pruned = guard.tempbans.len() != before;
            let mut list = guard.tempbans.clone();
            list.sort_by_key(|a| std::cmp::Reverse(a.created_unix_secs));
            (list, pruned)
        };
        if pruned {
            self.save_logged();
        }
        list
    }

    /// Prunes all expired mutes and tempbans, persisting if anything was removed.
    pub fn prune_expired(&self, now_unix_secs: i64) -> usize {
        let removed_count = {
            let mut guard = self.data.write();
            let m_before = guard.mutes.len();
            guard.mutes.retain(|_, m| !m.is_expired(now_unix_secs));
            let m_removed = m_before - guard.mutes.len();

            let b_before = guard.tempbans.len();
            guard.tempbans.retain(|b| !b.is_expired(now_unix_secs));
            let b_removed = b_before - guard.tempbans.len();
            m_removed + b_removed
        };
        if removed_count > 0 {
            self.save_logged();
        }
        removed_count
    }

    // ---- Reports ----

    /// Allocates the next unique sequential report ID (persisted alongside the report upon insert).
    pub fn allocate_report_id(&self) -> u64 {
        let mut guard = self.data.write();
        let id = guard.next_report_id.max(1);
        guard.next_report_id = id.saturating_add(1);
        id
    }

    /// Inserts a newly constructed [`ReportRecord`] and persists atomically.
    pub fn insert_report(&self, report: ReportRecord, max_closed_reports: usize) {
        {
            let mut guard = self.data.write();
            if !report.reporter_name.is_empty() {
                guard
                    .known_players
                    .insert(report.reporter_uuid, report.reporter_name.clone());
            }
            if !report.target_name.is_empty() {
                guard
                    .known_players
                    .insert(report.target_uuid, report.target_name.clone());
            }
            if guard.next_report_id <= report.id {
                guard.next_report_id = report.id.saturating_add(1);
            }
            guard.reports.push(report);
            cap_closed_reports(&mut guard.reports, max_closed_reports);
        }
        self.save_logged();
    }

    /// Returns the number of currently unresolved (`Open` or `Claimed`) reports.
    pub fn open_reports_count(&self) -> usize {
        self.data
            .read()
            .reports
            .iter()
            .filter(|r| r.status.is_open())
            .count()
    }

    /// Returns a cloned [`ReportRecord`] by `id`, if found.
    pub fn get_report(&self, id: u64) -> Option<ReportRecord> {
        self.data
            .read()
            .reports
            .iter()
            .find(|r| r.id == id)
            .cloned()
    }

    /// Lists reports (newest first). If `open_only` is `true`, only includes `Open` and `Claimed`.
    pub fn list_reports(&self, open_only: bool) -> Vec<ReportRecord> {
        let guard = self.data.read();
        let mut out: Vec<ReportRecord> = guard
            .reports
            .iter()
            .filter(|r| !open_only || r.status.is_open())
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            b.created_unix_secs
                .cmp(&a.created_unix_secs)
                .then_with(|| b.id.cmp(&a.id))
        });
        out
    }

    /// Claims report `id` for `staff_name`.
    /// Returns `Ok(updated_record)` or `Err(already_closed_or_missing)`.
    pub fn claim_report(&self, id: u64, staff_name: &str) -> Result<ReportRecord, ReportOpError> {
        let updated = {
            let mut guard = self.data.write();
            let Some(report) = guard.reports.iter_mut().find(|r| r.id == id) else {
                return Err(ReportOpError::NotFound);
            };
            if report.status == ReportStatus::Closed {
                return Err(ReportOpError::AlreadyClosed);
            }
            report.status = ReportStatus::Claimed;
            report.handled_by = Some(staff_name.to_string());
            report.clone()
        };
        self.save_logged();
        Ok(updated)
    }

    /// Closes report `id` with optional `note`, trims closed reports to `max_closed_reports`,
    /// and persists atomically.
    pub fn close_report(
        &self,
        id: u64,
        staff_name: &str,
        note: Option<String>,
        max_closed_reports: usize,
    ) -> Result<ReportRecord, ReportOpError> {
        let updated = {
            let mut guard = self.data.write();
            let Some(report) = guard.reports.iter_mut().find(|r| r.id == id) else {
                return Err(ReportOpError::NotFound);
            };
            if report.status == ReportStatus::Closed {
                return Err(ReportOpError::AlreadyClosed);
            }
            report.status = ReportStatus::Closed;
            report.handled_by = Some(staff_name.to_string());
            report.resolution_note = note.filter(|s| !s.trim().is_empty());
            let cloned = report.clone();
            cap_closed_reports(&mut guard.reports, max_closed_reports);
            cloned
        };
        self.save_logged();
        Ok(updated)
    }

    // ---- History ----

    /// Collects the full active punishments, past punishment history, and received/submitted
    /// reports for a player identified by `target_uuid` and/or `target_name`.
    pub fn player_history(
        &self,
        target_uuid: Option<Uuid>,
        target_name: Option<&str>,
        now_unix_secs: i64,
    ) -> PlayerHistorySnapshot {
        // Ensure expired mutes/tempbans are pruned before building the snapshot.
        self.prune_expired(now_unix_secs);

        let guard = self.data.read();
        let resolved_uuid = target_uuid.or_else(|| {
            target_name.and_then(|name| {
                guard
                    .known_players
                    .iter()
                    .find(|(_, u)| u.eq_ignore_ascii_case(name))
                    .map(|(id, _)| *id)
            })
        });
        let resolved_name = resolved_uuid
            .and_then(|u| guard.known_players.get(&u).cloned())
            .or_else(|| target_name.map(str::to_string))
            .or_else(|| resolved_uuid.map(|u| u.to_string()))
            .unwrap_or_else(|| "Unknown".to_string());

        let name_cmp = target_name.or(Some(resolved_name.as_str()));

        let active_mute = resolved_uuid
            .and_then(|u| guard.mutes.get(&u).cloned())
            .or_else(|| {
                name_cmp.and_then(|n| {
                    guard
                        .mutes
                        .values()
                        .find(|m| m.username.eq_ignore_ascii_case(n))
                        .cloned()
                })
            })
            .filter(|m| !m.is_expired(now_unix_secs));

        let active_tempban = guard
            .tempbans
            .iter()
            .find(|b| !b.is_expired(now_unix_secs) && b.matches_identity(resolved_uuid, name_cmp))
            .cloned();

        let matches_player = |entry_uuid: Option<Uuid>, entry_name: &str| -> bool {
            (resolved_uuid.is_some() && entry_uuid == resolved_uuid)
                || name_cmp.is_some_and(|n| entry_name.eq_ignore_ascii_case(n))
        };

        let mut punishments: Vec<PunishmentHistoryEntry> = guard
            .history
            .iter()
            .filter(|h| matches_player(h.target_uuid, &h.target_name))
            .cloned()
            .collect();
        punishments.sort_by(|a, b| {
            b.created_unix_secs
                .cmp(&a.created_unix_secs)
                .then_with(|| b.id.cmp(&a.id))
        });

        let mut reports_received: Vec<ReportRecord> = guard
            .reports
            .iter()
            .filter(|r| matches_player(Some(r.target_uuid), &r.target_name))
            .cloned()
            .collect();
        reports_received.sort_by(|a, b| {
            b.created_unix_secs
                .cmp(&a.created_unix_secs)
                .then_with(|| b.id.cmp(&a.id))
        });

        let mut reports_submitted: Vec<ReportRecord> = guard
            .reports
            .iter()
            .filter(|r| matches_player(Some(r.reporter_uuid), &r.reporter_name))
            .cloned()
            .collect();
        reports_submitted.sort_by(|a, b| {
            b.created_unix_secs
                .cmp(&a.created_unix_secs)
                .then_with(|| b.id.cmp(&a.id))
        });

        PlayerHistorySnapshot {
            display_name: resolved_name,
            uuid: resolved_uuid,
            active_mute,
            active_tempban,
            punishments,
            reports_received,
            reports_submitted,
        }
    }

    /// Returns total persisted punishment history entry count.
    pub fn history_count(&self) -> usize {
        self.data.read().history.len()
    }

    /// Returns total persisted closed reports count.
    pub fn closed_reports_count(&self) -> usize {
        self.data
            .read()
            .reports
            .iter()
            .filter(|r| r.status == ReportStatus::Closed)
            .count()
    }
}

/// Error variants for report claim/close transitions.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ReportOpError {
    NotFound,
    AlreadyClosed,
}

fn alloc_history_id(data: &mut ModerationDataFile) -> u64 {
    let id = data.next_history_id.max(1);
    data.next_history_id = id.saturating_add(1);
    id
}

fn push_history_capped(
    history: &mut Vec<PunishmentHistoryEntry>,
    entry: PunishmentHistoryEntry,
    max_entries: usize,
) {
    history.push(entry);
    if max_entries > 0 && history.len() > max_entries {
        let excess = history.len() - max_entries;
        history.drain(..excess);
    }
}

fn cap_closed_reports(reports: &mut Vec<ReportRecord>, max_closed: usize) {
    let closed_count = reports
        .iter()
        .filter(|r| r.status == ReportStatus::Closed)
        .count();
    if closed_count <= max_closed {
        return;
    }
    let mut to_remove = closed_count - max_closed;
    reports.retain(|r| {
        if r.status == ReportStatus::Closed && to_remove > 0 {
            to_remove -= 1;
            false
        } else {
            true
        }
    });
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
            .unwrap_or("moderation.json"),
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
