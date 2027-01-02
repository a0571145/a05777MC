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
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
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

/// In-flight replay recording retained in memory until its compressed `.rplay.gz`
/// archive has been atomically renamed onto disk by the background writer worker.
struct PendingReplay {
    seq: u64,
    replay: Arc<ReplayFile>,
}

struct StorageState {
    index: ReplayIndex,
    pending_replays: HashMap<String, PendingReplay>,
}

enum StorageJob {
    SaveAndPrune {
        job_seq: u64,
        replay_id: String,
        replay: Option<Arc<ReplayFile>>,
        pruned_ids: Vec<String>,
        data_dir: PathBuf,
    },
    SaveIndex {
        data_dir: PathBuf,
        ack: Option<mpsc::Sender<anyhow::Result<()>>>,
    },
    Flush(mpsc::Sender<()>),
}

struct WriterWorker {
    tx: mpsc::Sender<StorageJob>,
    handle: Option<JoinHandle<()>>,
}

#[cfg(test)]
struct TestWriteGate {
    entered_tx: Mutex<Option<mpsc::Sender<()>>>,
    proceed_rx: Mutex<Option<mpsc::Receiver<()>>>,
}

struct ReplayStorageInner {
    data_dir: RwLock<PathBuf>,
    state: RwLock<StorageState>,
    save_lock: Mutex<()>,
    save_seq: AtomicU64,
    shutdown: AtomicBool,
    #[cfg(test)]
    worker_spawn_count: AtomicUsize,
    #[cfg(test)]
    test_write_gate: Mutex<Option<Arc<TestWriteGate>>>,
}

impl ReplayStorageInner {
    fn persist_index_locked(&self, data_dir: &Path) -> anyhow::Result<()> {
        let snapshot = self.state.read().index.clone();
        let seq = self.save_seq.fetch_add(1, Ordering::Relaxed);
        atomic_write_json(&data_dir.join("index.json"), &snapshot, seq)
    }

    #[cfg(test)]
    fn maybe_wait_on_test_gate(&self) {
        let gate = self.test_write_gate.lock().take();
        if let Some(gate) = gate {
            if let Some(tx) = gate.entered_tx.lock().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = gate.proceed_rx.lock().take() {
                let _ = rx.recv();
            }
        }
    }

    fn execute_job(&self, job: StorageJob) {
        match job {
            StorageJob::SaveAndPrune {
                job_seq,
                replay_id,
                replay,
                pruned_ids,
                data_dir,
            } => {
                #[cfg(test)]
                self.maybe_wait_on_test_gate();

                let _io_guard = self.save_lock.lock();

                if let Some(replay_arc) = replay {
                    let still_current = {
                        let st = self.state.read();
                        st.pending_replays
                            .get(&replay_id)
                            .is_some_and(|p| p.seq == job_seq)
                    };
                    if still_current {
                        let file_path = data_dir.join(format!("{replay_id}.rplay.gz"));
                        let seq_file = self.save_seq.fetch_add(1, Ordering::Relaxed);
                        match save_replay_file(&file_path, &replay_arc, seq_file) {
                            Ok(size_bytes) => {
                                let mut st = self.state.write();
                                let still_same_seq = st
                                    .pending_replays
                                    .get(&replay_id)
                                    .is_some_and(|p| p.seq == job_seq);
                                if still_same_seq {
                                    st.pending_replays.remove(&replay_id);
                                    if let Some(entry) = st
                                        .index
                                        .entries
                                        .iter_mut()
                                        .find(|e| e.replay_id == replay_id)
                                    {
                                        entry.file_size_bytes = size_bytes;
                                    }
                                }
                            }
                            Err(err) => {
                                tracing::warn!(
                                    replay_id = %replay_id,
                                    path = %file_path.display(),
                                    error = %err,
                                    "failed to write replay archive in background storage worker"
                                );
                                let mut st = self.state.write();
                                let still_same_seq = st
                                    .pending_replays
                                    .get(&replay_id)
                                    .is_some_and(|p| p.seq == job_seq);
                                if still_same_seq {
                                    st.pending_replays.remove(&replay_id);
                                    st.index.entries.retain(|e| e.replay_id != replay_id);
                                    reconcile_latest_map(&mut st.index);
                                }
                            }
                        }
                    }
                }

                // Remove pruned `.rplay.gz` files from disk (best-effort).
                for id in &pruned_ids {
                    let p = data_dir.join(format!("{id}.rplay.gz"));
                    if p.is_file() {
                        let _ = std::fs::remove_file(&p);
                    }
                }

                if let Err(err) = self.persist_index_locked(&data_dir) {
                    tracing::warn!(
                        path = %data_dir.join("index.json").display(),
                        error = %err,
                        "failed to persist replay index.json in background storage worker"
                    );
                }
            }
            StorageJob::SaveIndex { data_dir, ack } => {
                let _io_guard = self.save_lock.lock();
                let res = self.persist_index_locked(&data_dir);
                if let Some(tx) = ack {
                    let _ = tx.send(res);
                } else if let Err(err) = res {
                    tracing::warn!(
                        path = %data_dir.join("index.json").display(),
                        error = %err,
                        "failed to persist replay index.json"
                    );
                }
            }
            StorageJob::Flush(ack) => {
                let _ = ack.send(());
            }
        }
    }
}

/// Thread-safe persistent storage manager for `<data_dir>/index.json` and `<data_dir>/<id>.rplay.gz`
/// backed by a dedicated single-threaded FIFO background writer worker (`a05777mc-replay-io`).
///
/// The background worker holds `Arc<ReplayStorageInner>` rather than `Arc<ReplayStorage>` so
/// dropping the outer handle (or the last `Arc<ReplayStorage>`) reliably runs [`Drop`], drains
/// all queued replay writes and prunes to disk, and joins the worker thread with no reference cycles.
pub struct ReplayStorage {
    inner: Arc<ReplayStorageInner>,
    worker: Mutex<Option<WriterWorker>>,
}

impl Drop for ReplayStorage {
    fn drop(&mut self) {
        self.shutdown_and_flush();
    }
}

impl ReplayStorage {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            inner: Arc::new(ReplayStorageInner {
                data_dir: RwLock::new(data_dir),
                state: RwLock::new(StorageState {
                    index: ReplayIndex {
                        version: REPLAY_INDEX_VERSION,
                        entries: Vec::new(),
                        latest_by_player: HashMap::new(),
                    },
                    pending_replays: HashMap::new(),
                }),
                save_lock: Mutex::new(()),
                save_seq: AtomicU64::new(0),
                shutdown: AtomicBool::new(false),
                #[cfg(test)]
                worker_spawn_count: AtomicUsize::new(0),
                #[cfg(test)]
                test_write_gate: Mutex::new(None),
            }),
            worker: Mutex::new(None),
        }
    }

    fn spawn_worker(inner: Arc<ReplayStorageInner>) -> Option<WriterWorker> {
        if inner.shutdown.load(Ordering::Acquire) {
            return None;
        }
        #[cfg(test)]
        let inner_for_count = Arc::clone(&inner);
        let (tx, rx) = mpsc::channel::<StorageJob>();
        match std::thread::Builder::new()
            .name("a05777mc-replay-io".to_string())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    inner.execute_job(job);
                }
            }) {
            Ok(handle) => {
                #[cfg(test)]
                inner_for_count
                    .worker_spawn_count
                    .fetch_add(1, Ordering::Relaxed);
                Some(WriterWorker {
                    tx,
                    handle: Some(handle),
                })
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "failed to spawn a05777mc-replay-io background writer thread; falling back to synchronous writes"
                );
                None
            }
        }
    }

    /// Pre-spawns the dedicated FIFO background writer thread (`a05777mc-replay-io`) so
    /// match-ending saves on the 20 Hz tick thread incur zero thread-spawn overhead.
    ///
    /// Does nothing once [`Self::shutdown_and_flush`] has been invoked.
    pub fn ensure_worker_started(&self) {
        if self.inner.shutdown.load(Ordering::Acquire) {
            return;
        }
        let mut guard = self.worker.lock();
        if self.inner.shutdown.load(Ordering::Acquire) || guard.is_some() {
            return;
        }
        *guard = Self::spawn_worker(Arc::clone(&self.inner));
    }

    /// Enqueues a [`StorageJob`] onto the dedicated background writer worker, spawning it on
    /// demand if needed. Once [`Self::shutdown_and_flush`] has been invoked, no worker thread is
    /// spawned and `job` is executed synchronously instead.
    fn enqueue_job(&self, job: StorageJob) {
        if self.inner.shutdown.load(Ordering::Acquire) {
            self.inner.execute_job(job);
            return;
        }

        let unsent = {
            let mut guard = self.worker.lock();
            if self.inner.shutdown.load(Ordering::Acquire) {
                Some(job)
            } else {
                if guard.is_none() {
                    *guard = Self::spawn_worker(Arc::clone(&self.inner));
                }
                if let Some(w) = guard.as_ref() {
                    match w.tx.send(job) {
                        Ok(()) => None,
                        Err(mpsc::SendError(failed_job)) => {
                            if self.inner.shutdown.load(Ordering::Acquire) {
                                *guard = None;
                                Some(failed_job)
                            } else {
                                *guard = Self::spawn_worker(Arc::clone(&self.inner));
                                if let Some(w2) = guard.as_ref() {
                                    w2.tx.send(failed_job).err().map(|e| e.0)
                                } else {
                                    Some(failed_job)
                                }
                            }
                        }
                    }
                } else {
                    Some(job)
                }
            }
        };

        if let Some(fallback_job) = unsent {
            self.inner.execute_job(fallback_job);
        }
    }

    /// Blocks until all previously queued `.rplay.gz` writes, pruned file deletions, and
    /// `index.json` updates have completed on disk. Keeps the background worker alive.
    pub fn flush_sync(&self) {
        let ack_rx = {
            let guard = self.worker.lock();
            guard.as_ref().and_then(|w| {
                let (ack_tx, ack_rx) = mpsc::channel();
                w.tx.send(StorageJob::Flush(ack_tx)).ok().map(|()| ack_rx)
            })
        };
        if let Some(rx) = ack_rx {
            let _ = rx.recv();
        }
    }

    /// Drains all queued background writes to disk and joins the `a05777mc-replay-io` worker
    /// thread cleanly. Idempotent and safe for `cdylib` plugin unload and [`Drop`].
    ///
    /// Once invoked, no subsequent call will respawn `a05777mc-replay-io`; any late saves
    /// execute synchronously instead.
    pub fn shutdown_and_flush(&self) {
        self.inner.shutdown.store(true, Ordering::Release);
        let worker = self.worker.lock().take();
        if let Some(mut w) = worker {
            drop(w.tx);
            if let Some(handle) = w.handle.take() {
                let _ = handle.join();
            }
        }
    }

    /// Returns the number of finished replays currently queued/in-flight awaiting disk persistence.
    pub fn pending_write_count(&self) -> usize {
        self.inner.state.read().pending_replays.len()
    }

    pub fn data_dir(&self) -> PathBuf {
        self.inner.data_dir.read().clone()
    }

    pub fn set_data_dir(&self, dir: PathBuf) {
        self.flush_sync();
        *self.inner.data_dir.write() = dir;
    }

    pub fn index_path(&self) -> PathBuf {
        self.inner.data_dir.read().join("index.json")
    }

    pub fn replay_file_path(&self, replay_id: &str) -> PathBuf {
        self.inner
            .data_dir
            .read()
            .join(format!("{replay_id}.rplay.gz"))
    }

    /// Loads `index.json` from disk if present.
    pub fn load_index(&self) -> anyhow::Result<()> {
        self.flush_sync();
        let _io_guard = self.inner.save_lock.lock();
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
        self.inner.state.write().index = parsed;
        Ok(())
    }

    /// Atomically persists `index.json` to disk, ordered strictly behind any in-flight
    /// background replay writes.
    pub fn save_index(&self) -> anyhow::Result<()> {
        let data_dir = self.data_dir();
        let ack_rx = {
            let mut guard = self.worker.lock();
            if let Some(w) = guard.as_ref() {
                let (ack_tx, ack_rx) = mpsc::channel();
                match w.tx.send(StorageJob::SaveIndex {
                    data_dir: data_dir.clone(),
                    ack: Some(ack_tx),
                }) {
                    Ok(()) => Some(ack_rx),
                    Err(_) => {
                        *guard = None;
                        None
                    }
                }
            } else {
                None
            }
        };
        if let Some(rx) = ack_rx {
            if let Ok(res) = rx.recv() {
                return res;
            }
        }
        let _io_guard = self.inner.save_lock.lock();
        self.inner.persist_index_locked(&data_dir)
    }

    /// Registers a finished [`ReplayFile`] immediately in the in-memory index and retention-prunes
    /// unlocked entries, then offloads Gzip compression, `.rplay.gz` atomic persistence, pruned
    /// file removal, and `index.json` rewrite onto the dedicated FIFO background writer worker.
    ///
    /// Returns the list of pruned replay IDs immediately without blocking the caller thread.
    pub fn save_replay_and_prune(
        &self,
        replay: &ReplayFile,
        max_unlocked_replays: usize,
        max_age_days: u64,
        now_unix: i64,
    ) -> anyhow::Result<Vec<String>> {
        self.save_replay_and_prune_owned(
            replay.clone(),
            max_unlocked_replays,
            max_age_days,
            now_unix,
        )
    }

    /// Owned-value variant of [`Self::save_replay_and_prune`] that avoids cloning `replay` on
    /// the 20 Hz tick thread when finalizing an active match recording.
    pub fn save_replay_and_prune_owned(
        &self,
        replay: ReplayFile,
        max_unlocked_replays: usize,
        max_age_days: u64,
        now_unix: i64,
    ) -> anyhow::Result<Vec<String>> {
        if !is_valid_replay_id(&replay.header.replay_id) {
            anyhow::bail!("invalid replay_id '{}'", replay.header.replay_id);
        }
        let data_dir = self.data_dir();
        let replay_id = replay.header.replay_id.clone();
        let job_seq = self.inner.save_seq.fetch_add(1, Ordering::Relaxed);
        let entry = ReplayIndexEntry::from_header(&replay.header, 0);
        let replay_arc = Arc::new(replay);

        let (pruned_ids, write_replay) = {
            let mut st = self.inner.state.write();
            // Replace if same ID already exists, else prepend newest-first.
            st.index.entries.retain(|e| e.replay_id != entry.replay_id);
            st.index.entries.insert(0, entry.clone());
            // Keep sorted newest-first by recorded_at_unix (stable so later saves stay ahead on equal timestamp).
            st.index
                .entries
                .sort_by_key(|a| std::cmp::Reverse(a.recorded_at_unix));
            for p in &entry.participants {
                st.index
                    .latest_by_player
                    .insert(p.uuid, entry.replay_id.clone());
            }
            let pruned = prune_index_entries(
                &mut st.index,
                max_unlocked_replays,
                max_age_days,
                now_unix,
            );
            reconcile_latest_map(&mut st.index);

            for id in &pruned {
                st.pending_replays.remove(id);
            }

            let immediately_pruned = pruned.iter().any(|id| id == &replay_id);
            let write_replay = if immediately_pruned {
                None
            } else {
                st.pending_replays.insert(
                    replay_id.clone(),
                    PendingReplay {
                        seq: job_seq,
                        replay: Arc::clone(&replay_arc),
                    },
                );
                Some(replay_arc)
            };
            (pruned, write_replay)
        };

        let job = StorageJob::SaveAndPrune {
            job_seq,
            replay_id,
            replay: write_replay,
            pruned_ids: pruned_ids.clone(),
            data_dir,
        };

        self.enqueue_job(job);

        Ok(pruned_ids)
    }

    /// Locks a saved (or in-flight) replay immediately in memory so retention pruning will never
    /// delete it, then drains pending background writes and persists `index.json` atomically.
    pub fn lock_saved_replay(&self, replay_id: &str, reason: &str) -> bool {
        if !is_valid_replay_id(replay_id) {
            return false;
        }
        {
            let mut st = self.inner.state.write();
            let Some(entry) = st
                .index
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
        }

        if let Err(err) = self.save_index() {
            tracing::warn!(
                replay_id = %replay_id,
                error = %err,
                "failed to persist index.json after locking replay"
            );
        }
        true
    }

    /// Looks up a replay's index entry (case-insensitive on `replay_id`).
    pub fn get_entry(&self, replay_id: &str) -> Option<ReplayIndexEntry> {
        if !is_valid_replay_id(replay_id) {
            return None;
        }
        self.inner
            .state
            .read()
            .index
            .entries
            .iter()
            .find(|e| e.replay_id.eq_ignore_ascii_case(replay_id))
            .cloned()
    }

    /// Returns the most recently saved replay ID involving `uuid`, if any.
    pub fn latest_for_player(&self, uuid: Uuid) -> Option<String> {
        self.inner
            .state
            .read()
            .index
            .latest_by_player
            .get(&uuid)
            .cloned()
    }

    /// Lists replays visible to `uuid` (all replays if `include_all` is true, else only replays
    /// involving `uuid`), ordered newest-first.
    pub fn list_entries(&self, viewer: Option<Uuid>, include_all: bool) -> Vec<ReplayIndexEntry> {
        let st = self.inner.state.read();
        st.index
            .entries
            .iter()
            .filter(|e| include_all || viewer.is_some_and(|u| e.involves_uuid(u)))
            .cloned()
            .collect()
    }

    /// Lists replays involving `username` (case-insensitive), ordered newest-first.
    pub fn list_for_username(&self, username: &str, limit: usize) -> Vec<ReplayIndexEntry> {
        let st = self.inner.state.read();
        st.index
            .entries
            .iter()
            .filter(|e| e.involves_username(username))
            .take(limit)
            .cloned()
            .collect()
    }

    /// Returns total number of indexed replays.
    pub fn entry_count(&self) -> usize {
        self.inner.state.read().index.entries.len()
    }

    /// Checks whether `replay_id` already exists in the index.
    pub fn contains_id(&self, replay_id: &str) -> bool {
        self.inner
            .state
            .read()
            .index
            .entries
            .iter()
            .any(|e| e.replay_id.eq_ignore_ascii_case(replay_id))
    }

    /// Loads a [`ReplayFile`] by ID (case-insensitive lookup via index) and merges
    /// the authoritative `locked` / `lock_reason` state from `index.json`.
    ///
    /// Serves directly from the in-memory write buffer if the `.rplay.gz` archive is still
    /// in-flight in the background writer queue, avoiding any stall or race.
    pub fn load_replay(&self, replay_id: &str) -> anyhow::Result<ReplayFile> {
        if !is_valid_replay_id(replay_id) {
            anyhow::bail!("invalid replay_id");
        }
        let (entry, pending_arc) = {
            let st = self.inner.state.read();
            let entry = st
                .index
                .entries
                .iter()
                .find(|e| e.replay_id.eq_ignore_ascii_case(replay_id))
                .cloned();
            let canonical = entry
                .as_ref()
                .map(|e| e.replay_id.as_str())
                .unwrap_or(replay_id);
            let pending = st
                .pending_replays
                .get(canonical)
                .map(|p| Arc::clone(&p.replay));
            (entry, pending)
        };

        let mut replay = if let Some(arc) = pending_arc {
            (*arc).clone()
        } else {
            let canonical = entry
                .as_ref()
                .map(|e| e.replay_id.as_str())
                .unwrap_or(replay_id);
            let path = self.replay_file_path(canonical);
            load_replay_file(&path)?
        };
        if let Some(meta) = entry {
            replay.header.locked = meta.locked;
            replay.header.lock_reason = meta.lock_reason;
        }
        Ok(replay)
    }

    #[cfg(test)]
    fn install_write_gate(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (proceed_tx, proceed_rx) = mpsc::channel();
        *self.inner.test_write_gate.lock() = Some(Arc::new(TestWriteGate {
            entered_tx: Mutex::new(Some(entered_tx)),
            proceed_rx: Mutex::new(Some(proceed_rx)),
        }));
        (entered_rx, proceed_tx)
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
        storage.flush_sync();
        assert!(!storage.replay_file_path("D-OLD-UNLOCKED").exists());

        for i in 1..=3 {
            let r = sample_replay(&format!("D-NEW-{i}"), now - 100 + i * 10, false, alice);
            storage.save_replay_and_prune(&r, 2, 7, now).unwrap();
        }
        storage.flush_sync();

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

    #[test]
    fn async_background_save_is_nonblocking_visible_inflight_and_persists_on_flush_and_drop() {
        let dir = TempDir::new().unwrap();
        let storage = Arc::new(ReplayStorage::new(dir.path().to_path_buf()));
        let alice = Uuid::new_v4();
        let now = 1_800_000_000;

        // Install a deterministic gate so the background worker pauses before writing `.rplay.gz`.
        let (entered_rx, proceed_tx) = storage.install_write_gate();
        let r1 = sample_replay("D-ASYNC-1", now, false, alice);

        // `save_replay_and_prune` MUST return immediately even while the worker is blocked!
        let pruned = storage.save_replay_and_prune(&r1, 10, 7, now).unwrap();
        assert!(pruned.is_empty());

        // Confirm the worker has actually picked up the job and is paused before disk I/O.
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("background writer worker must start processing job");
        assert!(
            !storage.replay_file_path("D-ASYNC-1").exists(),
            "replay file must not exist on disk while worker is paused"
        );
        assert_eq!(storage.pending_write_count(), 1);

        // While the write is STILL in-flight, index metadata AND full ReplayFile are immediately readable!
        assert!(storage.get_entry("D-ASYNC-1").is_some());
        let listed = storage.list_entries(Some(alice), false);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].replay_id, "D-ASYNC-1");
        assert_eq!(
            storage.latest_for_player(alice).as_deref(),
            Some("D-ASYNC-1")
        );
        let inflight_loaded = storage
            .load_replay("d-async-1")
            .expect("in-flight replay must be immediately readable via load_replay");
        assert_eq!(inflight_loaded, r1);

        // Spawn a concurrent `lock_saved_replay` (as `/report` does on a command thread),
        // release the worker gate, and verify locking drains & persists atomically on disk!
        let lock_storage = Arc::clone(&storage);
        let lock_handle = std::thread::spawn(move || {
            lock_storage.lock_saved_replay("D-ASYNC-1", "Report #42")
        });
        proceed_tx.send(()).unwrap();
        assert!(lock_handle.join().unwrap());

        assert_eq!(storage.pending_write_count(), 0);
        let gz_path = storage.replay_file_path("D-ASYNC-1");
        assert!(gz_path.is_file());
        let entry = storage.get_entry("D-ASYNC-1").unwrap();
        assert!(entry.locked);
        assert_eq!(entry.lock_reason.as_deref(), Some("Report #42"));
        assert!(entry.file_size_bytes > 0);

        // Reload from disk into a fresh ReplayStorage to prove full durability.
        let fresh = ReplayStorage::new(dir.path().to_path_buf());
        fresh.load_index().unwrap();
        let disk_entry = fresh.get_entry("D-ASYNC-1").unwrap();
        assert!(disk_entry.locked);
        assert_eq!(disk_entry.lock_reason.as_deref(), Some("Report #42"));
        assert!(disk_entry.file_size_bytes > 0);
        let disk_replay = fresh.load_replay("D-ASYNC-1").unwrap();
        assert!(disk_replay.header.locked);
        assert_eq!(disk_replay.frames, r1.frames);

        // Verify Drop cleanly drains queued writes without explicit `flush_sync()`.
        let drop_dir = TempDir::new().unwrap();
        let r2 = sample_replay("D-DROP-1", now + 5, false, alice);
        {
            let scoped = ReplayStorage::new(drop_dir.path().to_path_buf());
            scoped.save_replay_and_prune(&r2, 10, 7, now + 5).unwrap();
        }
        let dropped_gz = drop_dir.path().join("D-DROP-1.rplay.gz");
        assert!(
            dropped_gz.is_file(),
            "Drop must flush queued replay writes to disk"
        );
        assert_eq!(load_replay_file(&dropped_gz).unwrap(), r2);
        let reloaded = ReplayStorage::new(drop_dir.path().to_path_buf());
        reloaded.load_index().unwrap();
        assert!(reloaded.get_entry("D-DROP-1").is_some());
    }

    #[test]
    fn save_after_shutdown_and_flush_runs_synchronously_without_respawning_worker() {
        let dir = TempDir::new().unwrap();
        let storage = ReplayStorage::new(dir.path().to_path_buf());
        let alice = Uuid::new_v4();
        let now = 1_800_000_000;

        // 1. Start the background worker, enqueue a replay, and shut down cleanly.
        storage.ensure_worker_started();
        assert!(storage.worker.lock().is_some());
        assert_eq!(storage.inner.worker_spawn_count.load(Ordering::Relaxed), 1);

        let r1 = sample_replay("D-PRE-SHUTDOWN", now, false, alice);
        storage.save_replay_and_prune(&r1, 10, 7, now).unwrap();
        storage.shutdown_and_flush();

        assert!(storage.inner.shutdown.load(Ordering::Acquire));
        assert!(storage.worker.lock().is_none());
        assert_eq!(storage.pending_write_count(), 0);
        assert!(storage.replay_file_path("D-PRE-SHUTDOWN").is_file());

        // 2. `ensure_worker_started()` after shutdown must NOT respawn `a05777mc-replay-io`.
        storage.ensure_worker_started();
        assert!(storage.worker.lock().is_none());
        assert_eq!(storage.inner.worker_spawn_count.load(Ordering::Relaxed), 1);

        // 3. `save_replay_and_prune` after shutdown executes synchronously with zero respawn.
        let r2 = sample_replay("D-POST-SHUTDOWN-1", now + 10, false, alice);
        let pruned_2 = storage.save_replay_and_prune(&r2, 10, 7, now + 10).unwrap();
        assert!(pruned_2.is_empty());
        assert!(
            storage.worker.lock().is_none(),
            "save after shutdown_and_flush must not respawn the background worker"
        );
        assert_eq!(
            storage.inner.worker_spawn_count.load(Ordering::Relaxed),
            1,
            "worker thread spawn count must not increase after shutdown"
        );
        // Persisted synchronously on disk immediately (no `flush_sync()` required).
        assert_eq!(storage.pending_write_count(), 0);
        let gz2 = storage.replay_file_path("D-POST-SHUTDOWN-1");
        assert!(gz2.is_file());
        assert!(storage.get_entry("D-POST-SHUTDOWN-1").unwrap().file_size_bytes > 0);
        assert_eq!(load_replay_file(&gz2).unwrap(), r2);

        // 4. `save_replay_and_prune_owned` after shutdown also saves & prunes synchronously.
        let r3 = sample_replay("D-POST-SHUTDOWN-2", now + 20, false, alice);
        let pruned_3 = storage
            .save_replay_and_prune_owned(r3.clone(), 2, 7, now + 20)
            .unwrap();
        assert_eq!(pruned_3, vec!["D-PRE-SHUTDOWN".to_string()]);
        assert!(storage.worker.lock().is_none());
        assert_eq!(storage.inner.worker_spawn_count.load(Ordering::Relaxed), 1);
        assert_eq!(storage.pending_write_count(), 0);
        assert!(!storage.replay_file_path("D-PRE-SHUTDOWN").exists());
        let gz3 = storage.replay_file_path("D-POST-SHUTDOWN-2");
        assert!(gz3.is_file());
        assert_eq!(load_replay_file(&gz3).unwrap(), r3);

        // Confirm `index.json` on disk reflects the synchronous post-shutdown mutations.
        let reloaded = ReplayStorage::new(dir.path().to_path_buf());
        reloaded.load_index().unwrap();
        assert!(reloaded.get_entry("D-PRE-SHUTDOWN").is_none());
        assert!(reloaded.get_entry("D-POST-SHUTDOWN-1").is_some());
        assert!(reloaded.get_entry("D-POST-SHUTDOWN-2").is_some());

        // 5. Shutting down before any worker was ever started still prevents spawning later.
        let fresh_dir = TempDir::new().unwrap();
        let never_started = ReplayStorage::new(fresh_dir.path().to_path_buf());
        never_started.shutdown_and_flush();
        never_started.ensure_worker_started();
        let r4 = sample_replay("D-NEVER-SPAWNED", now + 30, false, alice);
        never_started
            .save_replay_and_prune(&r4, 10, 7, now + 30)
            .unwrap();
        assert!(never_started.worker.lock().is_none());
        assert_eq!(
            never_started.inner.worker_spawn_count.load(Ordering::Relaxed),
            0
        );
        assert_eq!(never_started.pending_write_count(), 0);
        let gz4 = never_started.replay_file_path("D-NEVER-SPAWNED");
        assert!(gz4.is_file());
        assert_eq!(load_replay_file(&gz4).unwrap(), r4);
    }
}
