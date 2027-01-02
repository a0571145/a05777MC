//! Compact delta-encoded replay file format, atomic Gzip persistence, index management,
//! and lock-preserving retention pruning.

use a05777mc_plugin::{ReplayMatchKind, ReplayParticipantSeed};
use a05777mc_types::{BlockPos, ItemStack};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

/// Current on-disk replay archive format version.
pub const REPLAY_FORMAT_VERSION: u32 = 1;
/// Current on-disk replay index format version.
pub const REPLAY_INDEX_VERSION: u32 = 1;

/// Validates that a replay ID is safe to use as a filename component (no path traversal).
pub fn is_valid_replay_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Compact serializable representation of a Minecraft `ItemStack`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CompactItem {
    pub item_id: i16,
    pub count: i8,
    pub damage: i16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nbt_bytes: Option<Vec<u8>>,
}

impl CompactItem {
    pub fn from_item_stack(item: &ItemStack) -> Option<Self> {
        if item.is_empty() {
            return None;
        }
        Some(Self {
            item_id: item.item_id,
            count: item.count,
            damage: item.damage,
            nbt_bytes: item.nbt_bytes.clone(),
        })
    }

    pub fn to_item_stack(&self) -> ItemStack {
        let mut stack = ItemStack::new(self.item_id, self.count, self.damage);
        if let Some(ref nbt) = self.nbt_bytes {
            stack.nbt_bytes = Some(nbt.clone());
        }
        stack
    }
}

/// Single NPC equipment slot mutation (`0`=held, `1`=boots, `2`=leggings, `3`=chestplate, `4`=helmet).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EquipmentChange {
    pub slot: i16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<CompactItem>,
}

/// Delta update for one recorded participant on a specific tick.
/// Only changed fields are serialized.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlayerDelta {
    /// Index into [`ReplayHeader::participants`].
    pub idx: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pos: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rot: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_ground: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flags: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipment: Vec<EquipmentChange>,
}

/// Reversible block state mutation recorded at a tick.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BlockChangeRecord {
    pub pos: BlockPos,
    pub old_raw: u16,
    pub new_raw: u16,
}

/// Discrete combat/animation event emitted for a recorded participant.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", content = "v")]
pub enum EntityActionKind {
    /// Entity animation packet (`0` = SwingArm).
    Animation(u8),
    /// Entity status byte (`2` = Hurt, `3` = Death).
    Status(i8),
}

/// Discrete participant action recorded on a tick.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EntityActionEvent {
    pub idx: u16,
    pub kind: EntityActionKind,
}

/// Structured custom timeline marker (e.g., kill, bed_break, pearl, victory).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CustomTimelineEvent {
    pub tick: u32,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Uuid>,
    #[serde(default)]
    pub detail: String,
}

/// Sparse tick frame containing only deltas/events that occurred on `tick`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReplayFrame {
    pub tick: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub players: Vec<PlayerDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<BlockChangeRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<EntityActionEvent>,
}

impl ReplayFrame {
    pub fn is_empty(&self) -> bool {
        self.players.is_empty() && self.blocks.is_empty() && self.actions.is_empty()
    }
}

/// Header metadata stored inside both `.rplay.gz` and `index.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayHeader {
    pub replay_id: String,
    pub kind: ReplayMatchKind,
    pub mode: String,
    pub map_name: String,
    pub template_dir: String,
    pub recorded_at_unix: i64,
    pub recorded_at_iso: String,
    pub duration_ticks: u32,
    #[serde(default)]
    pub winner_summary: String,
    #[serde(default)]
    pub participants: Vec<ReplayParticipantSeed>,
    #[serde(default)]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_reason: Option<String>,
}

/// Complete replay archive persisted as gzip-compressed JSON (`<replay_id>.rplay.gz`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReplayFile {
    pub format_version: u32,
    pub header: ReplayHeader,
    #[serde(default)]
    pub frames: Vec<ReplayFrame>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_events: Vec<CustomTimelineEvent>,
}

/// Summary row stored in `<data_dir>/index.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayIndexEntry {
    pub replay_id: String,
    pub kind: ReplayMatchKind,
    pub mode: String,
    pub map_name: String,
    pub template_dir: String,
    pub recorded_at_unix: i64,
    pub recorded_at_iso: String,
    pub duration_ticks: u32,
    #[serde(default)]
    pub winner_summary: String,
    #[serde(default)]
    pub participants: Vec<ReplayParticipantSeed>,
    #[serde(default)]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_reason: Option<String>,
    #[serde(default)]
    pub file_size_bytes: u64,
}

impl ReplayIndexEntry {
    pub fn from_header(header: &ReplayHeader, file_size_bytes: u64) -> Self {
        Self {
            replay_id: header.replay_id.clone(),
            kind: header.kind,
            mode: header.mode.clone(),
            map_name: header.map_name.clone(),
            template_dir: header.template_dir.clone(),
            recorded_at_unix: header.recorded_at_unix,
            recorded_at_iso: header.recorded_at_iso.clone(),
            duration_ticks: header.duration_ticks,
            winner_summary: header.winner_summary.clone(),
            participants: header.participants.clone(),
            locked: header.locked,
            lock_reason: header.lock_reason.clone(),
            file_size_bytes,
        }
    }

    pub fn involves_uuid(&self, uuid: Uuid) -> bool {
        self.participants.iter().any(|p| p.uuid == uuid)
    }

    pub fn involves_username(&self, name: &str) -> bool {
        self.participants
            .iter()
            .any(|p| p.username.eq_ignore_ascii_case(name))
    }
}

/// On-disk index schema persisted at `<data_dir>/index.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ReplayIndex {
    #[serde(default = "default_index_version")]
    pub version: u32,
    /// Ordered newest-first.
    #[serde(default)]
    pub entries: Vec<ReplayIndexEntry>,
    #[serde(default)]
    pub latest_by_player: HashMap<Uuid, String>,
}

const fn default_index_version() -> u32 {
    REPLAY_INDEX_VERSION
}

/// Atomically writes a gzip-compressed [`ReplayFile`] to `path` via a unique `.tmp` + rename.
/// Returns the compressed file size in bytes.
pub fn save_replay_file(path: &Path, replay: &ReplayFile, seq: u64) -> anyhow::Result<u64> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let tmp_path = temp_path_for(path, seq);
    let write_res: anyhow::Result<u64> = (|| {
        let file = File::create(&tmp_path)?;
        let buf = BufWriter::new(file);
        let mut encoder = GzEncoder::new(buf, Compression::default());
        serde_json::to_writer(&mut encoder, replay)?;
        let mut inner = encoder.finish()?;
        inner.flush()?;
        let file = inner.into_inner()?;
        let size = file.metadata()?.len();
        drop(file);
        std::fs::rename(&tmp_path, path)?;
        Ok(size)
    })();
    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    write_res
}

/// Loads and decompresses a [`ReplayFile`] from `path`.
pub fn load_replay_file(path: &Path) -> anyhow::Result<ReplayFile> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let decoder = GzDecoder::new(reader);
    let replay: ReplayFile = serde_json::from_reader(decoder)?;
    if replay.format_version != REPLAY_FORMAT_VERSION {
        anyhow::bail!(
            "unsupported replay format_version {} (expected {})",
            replay.format_version,
            REPLAY_FORMAT_VERSION
        );
    }
    Ok(replay)
}

fn temp_path_for(target: &Path, seq: u64) -> PathBuf {
    let pid = std::process::id();
    let mut name = target
        .file_name()
        .map(|os| os.to_string_lossy().into_owned())
        .unwrap_or_else(|| "replay".to_string());
    name.push_str(&format!(".tmp.{pid}.{seq}"));
    target.with_file_name(name)
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T, seq: u64) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let tmp_path = temp_path_for(path, seq);
    let res: anyhow::Result<()> = (|| {
        let bytes = serde_json::to_vec_pretty(value)?;
        let mut file = File::create(&tmp_path)?;
        file.write_all(&bytes)?;
        file.flush()?;
        drop(file);
        std::fs::rename(&tmp_path, path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    res
}

/// Thread-safe persistent storage manager for `<data_dir>/index.json` and `<data_dir>/<id>.rplay.gz`.
pub struct ReplayStorage {
    data_dir: RwLock<PathBuf>,
    index: RwLock<ReplayIndex>,
    save_lock: Mutex<()>,
    save_seq: AtomicU64,
}

impl ReplayStorage {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir: RwLock::new(data_dir),
            index: RwLock::new(ReplayIndex {
                version: REPLAY_INDEX_VERSION,
                entries: Vec::new(),
                latest_by_player: HashMap::new(),
            }),
            save_lock: Mutex::new(()),
            save_seq: AtomicU64::new(0),
        }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.data_dir.read().clone()
    }

    pub fn set_data_dir(&self, dir: PathBuf) {
        *self.data_dir.write() = dir;
    }

    pub fn index_path(&self) -> PathBuf {
        self.data_dir.read().join("index.json")
    }

    pub fn replay_file_path(&self, replay_id: &str) -> PathBuf {
        self.data_dir.read().join(format!("{replay_id}.rplay.gz"))
    }

    /// Loads `index.json` from disk if present.
    pub fn load_index(&self) -> anyhow::Result<()> {
        let path = self.index_path();
        if !path.is_file() {
            return Ok(());
        }
        let raw = std::fs::read_to_string(&path)?;
        let mut parsed: ReplayIndex = serde_json::from_str(&raw)?;
        if parsed.version == 0 {
            parsed.version = REPLAY_INDEX_VERSION;
        }
        reconcile_latest_map(&mut parsed);
        *self.index.write() = parsed;
        Ok(())
    }

    /// Atomically persists `index.json` to disk.
    pub fn save_index(&self) -> anyhow::Result<()> {
        let _guard = self.save_lock.lock();
        let path = self.index_path();
        let snapshot = self.index.read().clone();
        let seq = self.save_seq.fetch_add(1, Ordering::Relaxed);
        atomic_write_json(&path, &snapshot, seq)
    }

    /// Persists a finished [`ReplayFile`] atomically as `.rplay.gz`, updates `index.json`,
    /// runs retention pruning over unlocked entries only, and returns the list of pruned replay IDs.
    pub fn save_replay_and_prune(
        &self,
        replay: &ReplayFile,
        max_unlocked_replays: usize,
        max_age_days: u64,
        now_unix: i64,
    ) -> anyhow::Result<Vec<String>> {
        if !is_valid_replay_id(&replay.header.replay_id) {
            anyhow::bail!("invalid replay_id '{}'", replay.header.replay_id);
        }
        let _guard = self.save_lock.lock();
        let file_path = self.replay_file_path(&replay.header.replay_id);
        let seq_file = self.save_seq.fetch_add(1, Ordering::Relaxed);
        let size_bytes = save_replay_file(&file_path, replay, seq_file)?;

        let entry = ReplayIndexEntry::from_header(&replay.header, size_bytes);
        let pruned_ids: Vec<String>;
        let snapshot = {
            let mut idx = self.index.write();
            // Replace if same ID already exists, else prepend newest-first.
            idx.entries.retain(|e| e.replay_id != entry.replay_id);
            idx.entries.insert(0, entry.clone());
            // Keep sorted newest-first by recorded_at_unix (stable so later saves stay ahead on equal timestamp).
            idx.entries
                .sort_by_key(|a| std::cmp::Reverse(a.recorded_at_unix));
            for p in &entry.participants {
                idx.latest_by_player
                    .insert(p.uuid, entry.replay_id.clone());
            }
            pruned_ids = prune_index_entries(&mut idx, max_unlocked_replays, max_age_days, now_unix);
            reconcile_latest_map(&mut idx);
            idx.clone()
        };

        // Remove pruned `.rplay.gz` files from disk (best-effort).
        for id in &pruned_ids {
            let p = self.replay_file_path(id);
            if p.is_file() {
                let _ = std::fs::remove_file(&p);
            }
        }

        let seq_idx = self.save_seq.fetch_add(1, Ordering::Relaxed);
        atomic_write_json(&self.index_path(), &snapshot, seq_idx)?;
        Ok(pruned_ids)
    }

    /// Locks an already-saved replay in `index.json` atomically so retention pruning will never delete it.
    pub fn lock_saved_replay(&self, replay_id: &str, reason: &str) -> bool {
        if !is_valid_replay_id(replay_id) {
            return false;
        }
        let _guard = self.save_lock.lock();
        let updated_snapshot = {
            let mut idx = self.index.write();
            let Some(entry) = idx
                .entries
                .iter_mut()
                .find(|e| e.replay_id.eq_ignore_ascii_case(replay_id))
            else {
                return false;
            };
            entry.locked = true;
            let trimmed = reason.trim();
            if !trimmed.is_empty() {
                entry.lock_reason = Some(trimmed.to_string());
            } else if entry.lock_reason.is_none() {
                entry.lock_reason = Some("Locked".to_string());
            }
            idx.clone()
        };

        let seq = self.save_seq.fetch_add(1, Ordering::Relaxed);
        if let Err(err) = atomic_write_json(&self.index_path(), &updated_snapshot, seq) {
            tracing::warn!(replay_id = %replay_id, error = %err, "failed to persist index.json after locking replay");
        }
        true
    }

    /// Looks up a replay's index entry (case-insensitive on `replay_id`).
    pub fn get_entry(&self, replay_id: &str) -> Option<ReplayIndexEntry> {
        if !is_valid_replay_id(replay_id) {
            return None;
        }
        self.index
            .read()
            .entries
            .iter()
            .find(|e| e.replay_id.eq_ignore_ascii_case(replay_id))
            .cloned()
    }

    /// Returns the most recently saved replay ID involving `uuid`, if any.
    pub fn latest_for_player(&self, uuid: Uuid) -> Option<String> {
        self.index.read().latest_by_player.get(&uuid).cloned()
    }

    /// Lists replays visible to `uuid` (all replays if `include_all` is true, else only replays
    /// involving `uuid`), ordered newest-first.
    pub fn list_entries(&self, viewer: Option<Uuid>, include_all: bool) -> Vec<ReplayIndexEntry> {
        let idx = self.index.read();
        idx.entries
            .iter()
            .filter(|e| {
                include_all
                    || viewer.is_some_and(|u| e.involves_uuid(u))
            })
            .cloned()
            .collect()
    }

    /// Lists replays involving `username` (case-insensitive), ordered newest-first.
    pub fn list_for_username(&self, username: &str, limit: usize) -> Vec<ReplayIndexEntry> {
        let idx = self.index.read();
        idx.entries
            .iter()
            .filter(|e| e.involves_username(username))
            .take(limit)
            .cloned()
            .collect()
    }

    /// Returns total number of indexed replays.
    pub fn entry_count(&self) -> usize {
        self.index.read().entries.len()
    }

    /// Checks whether `replay_id` already exists in the index.
    pub fn contains_id(&self, replay_id: &str) -> bool {
        self.index
            .read()
            .entries
            .iter()
            .any(|e| e.replay_id.eq_ignore_ascii_case(replay_id))
    }

    /// Loads a [`ReplayFile`] from disk by ID (case-insensitive lookup via index) and merges
    /// the authoritative `locked` / `lock_reason` state from `index.json`.
    pub fn load_replay(&self, replay_id: &str) -> anyhow::Result<ReplayFile> {
        if !is_valid_replay_id(replay_id) {
            anyhow::bail!("invalid replay_id");
        }
        let entry = self.get_entry(replay_id);
        let canonical = entry
            .as_ref()
            .map(|e| e.replay_id.as_str())
            .unwrap_or(replay_id);
        let path = self.replay_file_path(canonical);
        let mut replay = load_replay_file(&path)?;
        if let Some(meta) = entry {
            replay.header.locked = meta.locked;
            replay.header.lock_reason = meta.lock_reason;
        }
        Ok(replay)
    }
}

/// Removes expired and excess **unlocked** replays from `idx.entries` (NEVER deleting `locked == true`).
/// Returns the IDs of all removed replays.
fn prune_index_entries(
    idx: &mut ReplayIndex,
    max_unlocked_replays: usize,
    max_age_days: u64,
    now_unix: i64,
) -> Vec<String> {
    let mut pruned = Vec::new();
    let max_age_secs = i64::try_from(max_age_days.saturating_mul(86_400)).unwrap_or(i64::MAX);

    // 1. Prune unlocked entries older than max_age_days.
    let mut kept = Vec::with_capacity(idx.entries.len());
    for entry in idx.entries.drain(..) {
        let age = now_unix.saturating_sub(entry.recorded_at_unix);
        if !entry.locked && age > max_age_secs {
            pruned.push(entry.replay_id);
        } else {
            kept.push(entry);
        }
    }
    idx.entries = kept;

    // 2. While count of unlocked entries exceeds max_unlocked_replays, remove oldest unlocked entries.
    // `idx.entries` is sorted newest-first, so iterating from the end visits oldest entries first.
    let mut unlocked_count = idx.entries.iter().filter(|e| !e.locked).count();
    while unlocked_count > max_unlocked_replays {
        if let Some(pos) = idx.entries.iter().rposition(|e| !e.locked) {
            let removed = idx.entries.remove(pos);
            pruned.push(removed.replay_id);
            unlocked_count -= 1;
        } else {
            break;
        }
    }

    pruned
}

/// Ensures `idx.latest_by_player` only points to existing entries and fills in any missing players.
fn reconcile_latest_map(idx: &mut ReplayIndex) {
    let existing: std::collections::HashSet<&str> = idx
        .entries
        .iter()
        .map(|e| e.replay_id.as_str())
        .collect();
    idx.latest_by_player
        .retain(|_, id| existing.contains(id.as_str()));

    // `entries` is ordered newest-first, so the first occurrence of each player is their latest replay.
    for entry in &idx.entries {
        for p in &entry.participants {
            idx.latest_by_player
                .entry(p.uuid)
                .or_insert_with(|| entry.replay_id.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample_replay(id: &str, ts: i64, locked: bool, player: Uuid) -> ReplayFile {
        ReplayFile {
            format_version: REPLAY_FORMAT_VERSION,
            header: ReplayHeader {
                replay_id: id.to_string(),
                kind: ReplayMatchKind::Duels,
                mode: "classic_1v1".to_string(),
                map_name: "Colosseum".to_string(),
                template_dir: "maps/duels/colosseum".to_string(),
                recorded_at_unix: ts,
                recorded_at_iso: "2027-01-01 10:00:00".to_string(),
                duration_ticks: 40,
                winner_summary: "Alice".to_string(),
                participants: vec![ReplayParticipantSeed {
                    uuid: player,
                    username: "Alice".to_string(),
                    team: None,
                    skin_value: Some("skinval".to_string()),
                    skin_signature: Some("skinsig".to_string()),
                }],
                locked,
                lock_reason: locked.then(|| "Report #1".to_string()),
            },
            frames: vec![ReplayFrame {
                tick: 0,
                players: vec![PlayerDelta {
                    idx: 0,
                    pos: Some([1.0, 65.0, 2.0]),
                    rot: Some([90.0, 0.0]),
                    on_ground: Some(true),
                    flags: Some(0),
                    equipment: vec![EquipmentChange {
                        slot: 0,
                        item: CompactItem::from_item_stack(&ItemStack::new(276, 1, 0)),
                    }],
                }],
                blocks: vec![BlockChangeRecord {
                    pos: BlockPos::new(1, 65, 2),
                    old_raw: 0,
                    new_raw: 51 << 4,
                }],
                actions: vec![EntityActionEvent {
                    idx: 0,
                    kind: EntityActionKind::Animation(0),
                }],
            }],
            custom_events: vec![CustomTimelineEvent {
                tick: 20,
                kind: "kill".to_string(),
                actor: Some(player),
                target: None,
                detail: "diamond_sword".to_string(),
            }],
        }
    }

    #[test]
    fn gzip_save_load_round_trip_and_id_validation() {
        let dir = TempDir::new().unwrap();
        let alice = Uuid::new_v4();
        let replay = sample_replay("D-20270101-0001-A1B", 1_800_000_000, false, alice);
        let path = dir.path().join("D-20270101-0001-A1B.rplay.gz");

        let size = save_replay_file(&path, &replay, 1).unwrap();
        assert!(size > 0);
        assert!(path.is_file());

        let loaded = load_replay_file(&path).unwrap();
        assert_eq!(loaded, replay);

        assert!(is_valid_replay_id("D-20270101-0001-A1B"));
        assert!(!is_valid_replay_id("../etc/passwd"));
        assert!(!is_valid_replay_id(""));
        assert!(!is_valid_replay_id("foo/bar"));
    }

    #[test]
    fn retention_pruning_never_deletes_locked_replays() {
        let dir = TempDir::new().unwrap();
        let storage = ReplayStorage::new(dir.path().to_path_buf());
        let alice = Uuid::new_v4();
        let now = 1_800_000_000;

        // Save 1 very old locked replay (30 days old) + 3 unlocked replays; max_unlocked = 2, max_age = 7 days.
        let old_locked = sample_replay("D-OLD-LOCKED", now - 30 * 86_400, true, alice);
        storage
            .save_replay_and_prune(&old_locked, 2, 7, now)
            .unwrap();

        let old_unlocked = sample_replay("D-OLD-UNLOCKED", now - 10 * 86_400, false, alice);
        let pruned_age = storage
            .save_replay_and_prune(&old_unlocked, 2, 7, now)
            .unwrap();
        assert_eq!(pruned_age, vec!["D-OLD-UNLOCKED".to_string()]);
        assert!(!storage.replay_file_path("D-OLD-UNLOCKED").exists());

        for i in 1..=3 {
            let r = sample_replay(&format!("D-NEW-{i}"), now - 100 + i * 10, false, alice);
            storage.save_replay_and_prune(&r, 2, 7, now).unwrap();
        }

        // Old locked replay MUST survive both age and count pruning!
        assert!(storage.get_entry("D-OLD-LOCKED").is_some());
        assert!(storage.replay_file_path("D-OLD-LOCKED").is_file());
        // Oldest of the 3 recent unlocked replays (D-NEW-1) must be pruned, keeping D-NEW-2 and D-NEW-3.
        assert!(storage.get_entry("D-NEW-1").is_none());
        assert!(!storage.replay_file_path("D-NEW-1").exists());
        assert!(storage.get_entry("D-NEW-2").is_some());
        assert!(storage.get_entry("D-NEW-3").is_some());
        assert_eq!(storage.latest_for_player(alice).as_deref(), Some("D-NEW-3"));
    }
}
