//! Pre-login lockdown state machine, brute-force failure tracker, and shared [`AuthState`].

use crate::api::AuthApi;
use crate::config::AuthConfig;
use crate::messages;
use crate::storage::AuthStorage;
use a05777mc_plugin::{EventBus, PlayerAuthSuccessEvent, ServerHandle};
use a05777mc_types::{ChatComponent, EntityId, GameMode, Location, Slot};
use dashmap::mapref::entry::Entry;
use dashmap::{DashMap, DashSet};
use parking_lot::{Condvar, Mutex, RwLock};
use std::collections::VecDeque;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Legacy Minecraft mob effect ID for Blindness (`15`), verified across 1.8.9–26.4.1 via
/// `LEGACY_MOB_EFFECT_IDS`.
pub const EFFECT_BLINDNESS: i8 = 15;

/// Per-player cooldown in seconds between `/logout` invocations to prevent anticheat exemption
/// abuse and inventory-packet flooding.
pub const LOGOUT_COOLDOWN_SECS: u64 = 15;

/// Positional movement tolerance in blocks; pure camera yaw/pitch rotations remain permitted.
pub(crate) const MOVE_DELTA_EPSILON: f64 = 1e-4;

/// Distance threshold in blocks above which a pure head-rotation packet triggers anchor re-sync
/// (handling same-world server teleports such as Lobby void rescue or `/tp`).
const TELEPORT_RESYNC_THRESHOLD: f64 = 0.5;

/// Maximum number of tracked failure keys (`pair:<canonical_ip>|<lower>` / `ip:<canonical_ip>`)
/// retained concurrently to prevent unbounded RAM growth under distributed brute-force attacks.
const MAX_FAILURE_ENTRIES: usize = 16_384;

/// Minimum interval between chat notices when a locked player spams blocked actions or commands.
const BLOCK_NOTICE_COOLDOWN: Duration = Duration::from_secs(2);

/// Movement anticheat exemption ticks applied on lockdown entry and refreshed every second.
const ANTICHEAT_EXEMPT_TICKS: u32 = 25;

/// Short post-unlock movement anticheat exemption grace window (0.5 seconds).
const POST_UNLOCK_EXEMPT_TICKS: u32 = 10;

/// Maximum standard player inventory slots (`0..45` in 1.8.9 player window).
const PLAYER_INVENTORY_SLOTS: usize = 45;

/// Number of striped per-UUID transition mutexes serializing lockdown/unlock/quit state changes.
const TRANSITION_STRIPES: usize = 64;

/// Consecutive offline timer ticks before sweeping orphaned `locked` / `authenticated` entries,
/// preventing races with an in-flight `PlayerQuitEvent`.
const OFFLINE_SWEEP_THRESHOLD: u8 = 3;

/// Canonicalizes an [`IpAddr`] so IPv4-mapped IPv6 addresses (such as `::ffff:127.0.0.1`) always
/// normalize to their IPv4 representation (`127.0.0.1`).
pub fn canonical_ip(ip: IpAddr) -> String {
    ip.to_canonical().to_string()
}

/// Trims and canonicalizes an IP string so equivalent representations (such as `::ffff:10.0.0.1`
/// and `10.0.0.1`) always map to the identical key.
fn normalize_ip_str(ip: &str) -> Option<String> {
    let trimmed = ip.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.parse::<IpAddr>() {
        Ok(addr) => Some(canonical_ip(addr)),
        Err(_) => Some(trimmed.to_string()),
    }
}

fn default_max_concurrent_hashes() -> usize {
    std::thread::available_parallelism()
        .map(|n| (n.get() / 2).max(1))
        .unwrap_or(2)
}

fn default_crypto_pool_size() -> usize {
    std::thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(1, 4))
        .unwrap_or(2)
}

type CryptoJob = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct CryptoPoolQueueState {
    queue: VecDeque<CryptoJob>,
    active_jobs: usize,
    shutdown: bool,
}

struct CryptoPoolInner {
    pool_size: usize,
    max_queue: usize,
    started: AtomicBool,
    state: Mutex<CryptoPoolQueueState>,
    work_cv: Condvar,
    idle_cv: Condvar,
}

/// Dedicated bounded OS thread pool executing PBKDF2 password hashing and verification off the
/// Tokio async runtime so concurrent logins never stall packet I/O or server ticks.
///
/// Worker threads hold `Arc<CryptoPoolInner>` rather than `Arc<CryptoWorkerPool>` so dropping the
/// outer handle cleanly signals shutdown and joins every worker with no reference cycle.
pub(crate) struct CryptoWorkerPool {
    inner: Arc<CryptoPoolInner>,
    handles: Mutex<Vec<JoinHandle<()>>>,
    sync_mode: AtomicBool,
}

impl Drop for CryptoWorkerPool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl CryptoWorkerPool {
    pub(crate) fn new() -> Self {
        Self::with_size(default_crypto_pool_size())
    }

    pub(crate) fn with_size(pool_size: usize) -> Self {
        let pool_size = pool_size.max(1);
        let max_queue = pool_size * 4;
        Self {
            inner: Arc::new(CryptoPoolInner {
                pool_size,
                max_queue,
                started: AtomicBool::new(false),
                state: Mutex::new(CryptoPoolQueueState::default()),
                work_cv: Condvar::new(),
                idle_cv: Condvar::new(),
            }),
            handles: Mutex::new(Vec::new()),
            sync_mode: AtomicBool::new(false),
        }
    }

    pub(crate) fn set_sync_mode(&self, sync: bool) {
        self.sync_mode.store(sync, Ordering::Release);
    }

    pub(crate) fn is_sync_mode(&self) -> bool {
        self.sync_mode.load(Ordering::Acquire)
    }

    /// Spawns the bounded `a05777mc-auth-crypto-{idx}` worker threads idempotently.
    pub(crate) fn start(&self) {
        let mut handles = self.handles.lock();
        if !handles.is_empty() {
            return;
        }
        {
            let mut state = self.inner.state.lock();
            state.shutdown = false;
        }

        let mut spawned = Vec::with_capacity(self.inner.pool_size);
        for idx in 0..self.inner.pool_size {
            let inner = Arc::clone(&self.inner);
            match std::thread::Builder::new()
                .name(format!("a05777mc-auth-crypto-{idx}"))
                .spawn(move || Self::worker_loop(inner))
            {
                Ok(handle) => spawned.push(handle),
                Err(err) => {
                    tracing::warn!(
                        worker_idx = idx,
                        error = %err,
                        "Failed to spawn auth crypto worker thread"
                    );
                }
            }
        }

        if spawned.is_empty() {
            tracing::warn!(
                "No auth crypto worker threads could be spawned; falling back to inline PBKDF2 execution"
            );
            self.inner.started.store(false, Ordering::Release);
            return;
        }

        *handles = spawned;
        self.inner.started.store(true, Ordering::Release);
    }

    fn worker_loop(inner: Arc<CryptoPoolInner>) {
        loop {
            let job = {
                let mut guard = inner.state.lock();
                loop {
                    if guard.shutdown {
                        guard.queue.clear();
                        if guard.active_jobs == 0 {
                            inner.idle_cv.notify_all();
                        }
                        return;
                    }
                    if let Some(job) = guard.queue.pop_front() {
                        guard.active_jobs += 1;
                        break job;
                    }
                    inner.work_cv.wait(&mut guard);
                }
            };

            if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)) {
                let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                    *s
                } else if let Some(s) = payload.downcast_ref::<String>() {
                    s.as_str()
                } else {
                    "non-string panic payload"
                };
                tracing::error!(panic = %msg, "Auth crypto worker task panicked");
            }

            let mut guard = inner.state.lock();
            guard.active_jobs = guard.active_jobs.saturating_sub(1);
            if guard.queue.is_empty() && guard.active_jobs == 0 {
                inner.idle_cv.notify_all();
            }
        }
    }

    /// Submits `job` to the worker pool if running asynchronously, or executes it inline when
    /// `sync_mode` is enabled or the pool has not been started yet. Returns `Err(())` immediately
    /// if the bounded queue is full or the pool is shutting down.
    pub(crate) fn try_submit<F>(&self, job: F) -> Result<(), ()>
    where
        F: FnOnce() + Send + 'static,
    {
        if self.sync_mode.load(Ordering::Acquire) {
            job();
            return Ok(());
        }

        let mut guard = self.inner.state.lock();
        if guard.shutdown {
            return Err(());
        }
        if !self.inner.started.load(Ordering::Acquire) {
            drop(guard);
            job();
            return Ok(());
        }
        if guard.queue.len() >= self.inner.max_queue {
            return Err(());
        }
        guard.queue.push_back(Box::new(job));
        self.inner.work_cv.notify_one();
        Ok(())
    }

    /// Signals all workers to stop, discards unstarted queued jobs, and joins all worker threads.
    pub(crate) fn shutdown(&self) {
        self.inner.started.store(false, Ordering::Release);
        {
            let mut guard = self.inner.state.lock();
            guard.shutdown = true;
            guard.queue.clear();
            self.inner.work_cv.notify_all();
        }
        let handles = {
            let mut guard = self.handles.lock();
            std::mem::take(&mut *guard)
        };
        for handle in handles {
            let _ = handle.join();
        }
        let _guard = self.inner.state.lock();
        self.inner.idle_cv.notify_all();
    }

    /// Blocks until the queue is empty and all in-flight worker jobs have finished.
    #[cfg(test)]
    pub(crate) fn wait_idle(&self) {
        let mut guard = self.inner.state.lock();
        while !guard.queue.is_empty() || guard.active_jobs > 0 {
            self.inner.idle_cv.wait(&mut guard);
        }
    }
}

fn transition_stripe_index(uuid: Uuid) -> usize {
    let b = uuid.as_bytes();
    let folded = u64::from_le_bytes([
        b[0] ^ b[8],
        b[1] ^ b[9],
        b[2] ^ b[10],
        b[3] ^ b[11],
        b[4] ^ b[12],
        b[5] ^ b[13],
        b[6] ^ b[14],
        b[7] ^ b[15],
    ]);
    (folded as usize) % TRANSITION_STRIPES
}

/// Shared concurrency limiter bounding simultaneous PBKDF2 operations globally and preventing any
/// single player UUID from stacking overlapping crypto computations.
pub(crate) struct CryptoLimiter {
    max_concurrent: usize,
    active_hashes: AtomicUsize,
    in_flight_crypto: DashSet<Uuid>,
}

impl CryptoLimiter {
    pub(crate) fn new(max_concurrent: usize) -> Self {
        Self {
            max_concurrent: max_concurrent.max(1),
            active_hashes: AtomicUsize::new(0),
            in_flight_crypto: DashSet::new(),
        }
    }

    pub(crate) fn try_acquire(
        self: &Arc<Self>,
        uuid: Option<Uuid>,
    ) -> Option<HashConcurrencyGuard> {
        if let Some(u) = uuid {
            if !self.in_flight_crypto.insert(u) {
                return None;
            }
        }

        loop {
            let cur = self.active_hashes.load(Ordering::Acquire);
            if cur >= self.max_concurrent {
                if let Some(u) = uuid {
                    self.in_flight_crypto.remove(&u);
                }
                return None;
            }
            if self
                .active_hashes
                .compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(HashConcurrencyGuard {
                    limiter: Arc::clone(self),
                    uuid,
                });
            }
        }
    }
}

/// RAII guard holding one global PBKDF2 concurrency slot and an optional per-UUID in-flight lock.
pub(crate) struct HashConcurrencyGuard {
    limiter: Arc<CryptoLimiter>,
    uuid: Option<Uuid>,
}

impl Drop for HashConcurrencyGuard {
    fn drop(&mut self) {
        self.limiter.active_hashes.fetch_sub(1, Ordering::AcqRel);
        if let Some(u) = self.uuid {
            self.limiter.in_flight_crypto.remove(&u);
        }
    }
}

/// RAII guard holding one in-flight registration reservation for an IP address so concurrent
/// `/register` bursts cannot exceed `max_accounts_per_ip` before hashing completes.
pub(crate) struct IpRegisterGuard {
    in_flight: Option<(Arc<DashMap<String, usize>>, String)>,
}

impl IpRegisterGuard {
    fn noop() -> Self {
        Self { in_flight: None }
    }
}

impl Drop for IpRegisterGuard {
    fn drop(&mut self) {
        if let Some((map, ip)) = self.in_flight.take() {
            if let Some(mut count) = map.get_mut(&ip) {
                *count = count.saturating_sub(1);
            }
            map.remove_if(&ip, |_, count| *count == 0);
        }
    }
}

/// Outcome of recording a failed authentication attempt in [`FailedTracker`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum FailureOutcome {
    /// `(IP, account)` pair and IP are not yet locked out; `remaining` attempts left before
    /// temporary lockout.
    Remaining { remaining: u32 },
    /// `(IP, account)` pair or IP is now temporarily locked out for `remaining_secs` seconds.
    LockedOut { remaining_secs: u64 },
}

#[derive(Clone, Debug)]
struct AttemptRecord {
    attempts: u32,
    window_start: Instant,
    locked_until: Option<Instant>,
}

/// Bounded concurrent brute-force failure tracker tracking strictly IP-scoped `(IP, account)`
/// pairs (`pair:<canonical_ip>|<lower>`) and per-IP cross-account spray totals
/// (`ip:<canonical_ip>`) independently, so an attacker on one IP can never lock a legitimate
/// player out of their account on another IP.
pub(crate) struct FailedTracker {
    records: DashMap<String, AttemptRecord>,
    /// Serializes eviction scans and caches the earliest active lockout expiration when the map is
    /// 100% saturated with active lockouts so flood traffic rejects in O(1) without rescanning.
    eviction_lock: Mutex<Option<Instant>>,
}

impl Default for FailedTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl FailedTracker {
    pub(crate) fn new() -> Self {
        Self {
            records: DashMap::new(),
            eviction_lock: Mutex::new(None),
        }
    }

    fn pair_key(ip: &str, username: &str) -> Option<String> {
        let norm_ip = normalize_ip_str(ip)?;
        let trimmed_user = username.trim();
        if trimmed_user.is_empty() {
            None
        } else {
            Some(format!(
                "pair:{norm_ip}|{}",
                trimmed_user.to_ascii_lowercase()
            ))
        }
    }

    fn ip_key(ip: &str) -> Option<String> {
        let norm_ip = normalize_ip_str(ip)?;
        Some(format!("ip:{norm_ip}"))
    }

    fn remaining_lockout_secs(until: Instant, now: Instant) -> Option<u64> {
        if now >= until {
            return None;
        }
        let dur = until.saturating_duration_since(now);
        let secs = dur.as_secs() + u64::from(dur.subsec_nanos() > 0);
        Some(secs.max(1))
    }

    fn check_key_lockout(&self, key: &str, now: Instant) -> Option<u64> {
        let locked_until = self.records.get(key).and_then(|rec| rec.locked_until)?;
        Self::remaining_lockout_secs(locked_until, now)
    }

    /// Returns `Some(remaining_secs)` if either the `(ip, username)` pair or `ip` is currently
    /// locked out.
    pub(crate) fn check_lockout(&self, username: &str, ip: &str) -> Option<u64> {
        let now = Instant::now();
        let pair_rem = Self::pair_key(ip, username).and_then(|k| self.check_key_lockout(&k, now));
        let ip_rem = Self::ip_key(ip).and_then(|k| self.check_key_lockout(&k, now));
        match (pair_rem, ip_rem) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Reclaims expired and oldest unlocked failure records under `eviction_lock` so concurrent
    /// threads never stampede O(N log N) sorting, while NEVER evicting actively locked-out
    /// entries (`locked_until > now`). Returns `true` if capacity is available for a new record.
    fn ensure_capacity(&self, lockout_secs: u64) -> bool {
        if self.records.len() < MAX_FAILURE_ENTRIES {
            return true;
        }
        let mut saturated_until = self.eviction_lock.lock();
        if self.records.len() < MAX_FAILURE_ENTRIES {
            *saturated_until = None;
            return true;
        }
        let now = Instant::now();
        if saturated_until.is_some_and(|until| now < until) {
            return false;
        }

        self.purge_expired(lockout_secs);
        if self.records.len() < MAX_FAILURE_ENTRIES {
            *saturated_until = None;
            return true;
        }

        let now = Instant::now();
        let to_evict = (MAX_FAILURE_ENTRIES / 8).max(1);
        let mut evictable: Vec<(String, Instant)> = Vec::new();
        let mut earliest_lockout: Option<Instant> = None;
        for entry in self.records.iter() {
            if let Some(until) = entry.locked_until.filter(|u| *u > now) {
                earliest_lockout = Some(match earliest_lockout {
                    Some(prev) => prev.min(until),
                    None => until,
                });
            } else {
                evictable.push((entry.key().clone(), entry.window_start));
            }
        }

        if evictable.is_empty() {
            *saturated_until = earliest_lockout;
            return false;
        }

        evictable.sort_by_key(|(_, ts)| *ts);
        let mut removed = 0usize;
        for (key, _) in evictable.into_iter().take(to_evict) {
            if self
                .records
                .remove_if(&key, |_, rec| {
                    !rec.locked_until.is_some_and(|until| until > now)
                })
                .is_some()
            {
                removed += 1;
            }
        }
        if self.records.len() < MAX_FAILURE_ENTRIES {
            *saturated_until = None;
            return true;
        }

        // If map size is still at/above cap (e.g., burst overflow beyond `to_evict`), sweep any
        // remaining unlocked/expired entries while preserving all actively locked-out entries.
        if removed > 0 {
            self.records
                .retain(|_, rec| rec.locked_until.is_some_and(|until| until > now));
        }
        if self.records.len() < MAX_FAILURE_ENTRIES {
            *saturated_until = None;
            true
        } else {
            *saturated_until = earliest_lockout;
            false
        }
    }

    fn record_key_failure(
        &self,
        key: String,
        max_attempts: u32,
        lockout_secs: u64,
        now: Instant,
        allow_new_insert: bool,
    ) -> FailureOutcome {
        let max_attempts = max_attempts.max(1);
        let window = Duration::from_secs(lockout_secs.max(1));

        if !allow_new_insert && !self.records.contains_key(&key) {
            return FailureOutcome::Remaining {
                remaining: max_attempts.saturating_sub(1),
            };
        }

        let mut entry = self.records.entry(key).or_insert_with(|| AttemptRecord {
            attempts: 0,
            window_start: now,
            locked_until: None,
        });

        // If currently locked out, keep returning remaining time.
        if let Some(until) = entry.locked_until {
            if let Some(rem) = Self::remaining_lockout_secs(until, now) {
                return FailureOutcome::LockedOut {
                    remaining_secs: rem,
                };
            }
            // Prior lockout expired — reset window cleanly.
            entry.attempts = 0;
            entry.window_start = now;
            entry.locked_until = None;
        } else if now.saturating_duration_since(entry.window_start) >= window {
            // Prior non-lockout failure window expired — reset counter.
            entry.attempts = 0;
            entry.window_start = now;
        }

        entry.attempts = entry.attempts.saturating_add(1);
        if entry.attempts >= max_attempts {
            let until = now + window;
            entry.locked_until = Some(until);
            let rem = Self::remaining_lockout_secs(until, now).unwrap_or(lockout_secs.max(1));
            FailureOutcome::LockedOut {
                remaining_secs: rem,
            }
        } else {
            FailureOutcome::Remaining {
                remaining: max_attempts - entry.attempts,
            }
        }
    }

    /// Records a failed login attempt for the `(ip, username)` pair (locked at `max_attempts`)
    /// and `ip` (locked at `max_attempts * 3` to prevent cross-account password spraying while
    /// avoiding collateral lockouts on shared NAT/LAN IPs and never affecting any other IP).
    pub(crate) fn record_failure(
        &self,
        username: &str,
        ip: &str,
        max_attempts: u32,
        lockout_secs: u64,
    ) -> FailureOutcome {
        let max_attempts = max_attempts.max(1);
        let ip_max_attempts = max_attempts.saturating_mul(3).max(max_attempts);
        let lockout_secs = lockout_secs.max(1);

        let now = Instant::now();

        let allow_new_pair = self.ensure_capacity(lockout_secs);
        let pair_outcome = Self::pair_key(ip, username)
            .map(|k| self.record_key_failure(k, max_attempts, lockout_secs, now, allow_new_pair));
        let allow_new_ip = self.ensure_capacity(lockout_secs);
        let ip_outcome = Self::ip_key(ip)
            .map(|k| self.record_key_failure(k, ip_max_attempts, lockout_secs, now, allow_new_ip));

        match (pair_outcome, ip_outcome) {
            (
                Some(FailureOutcome::LockedOut { remaining_secs: a }),
                Some(FailureOutcome::LockedOut { remaining_secs: b }),
            ) => FailureOutcome::LockedOut {
                remaining_secs: a.max(b),
            },
            (Some(FailureOutcome::LockedOut { remaining_secs }), _)
            | (_, Some(FailureOutcome::LockedOut { remaining_secs })) => {
                FailureOutcome::LockedOut { remaining_secs }
            }
            (
                Some(FailureOutcome::Remaining { remaining: a }),
                Some(FailureOutcome::Remaining { remaining: b }),
            ) => FailureOutcome::Remaining { remaining: a.min(b) },
            (Some(FailureOutcome::Remaining { remaining }), None)
            | (None, Some(FailureOutcome::Remaining { remaining })) => {
                FailureOutcome::Remaining { remaining }
            }
            (None, None) => FailureOutcome::Remaining {
                remaining: max_attempts.saturating_sub(1),
            },
        }
    }

    /// Clears ONLY the `(ip, username)` pair failure/lockout entry (called on successful player
    /// authentication from `ip` so legitimate login on IP B never clears attacker IP A's lockout).
    pub(crate) fn clear_pair(&self, username: &str, ip: &str) {
        if let Some(key) = Self::pair_key(ip, username) {
            self.records.remove(&key);
        }
    }

    /// Clears all `pair:*|<lower_username>` failure/lockout entries across all IPs (used by
    /// admin `/auth` unblock paths and account deletion).
    pub(crate) fn clear_all_pairs_for_user(&self, username: &str) {
        let trimmed = username.trim();
        if trimmed.is_empty() {
            return;
        }
        let suffix = format!("|{}", trimmed.to_ascii_lowercase());
        self.records
            .retain(|key, _| !(key.starts_with("pair:") && key.ends_with(&suffix)));
    }

    /// Purges expired lockout entries and stale failure windows to keep memory bounded.
    pub(crate) fn purge_expired(&self, lockout_secs: u64) {
        let now = Instant::now();
        let window = Duration::from_secs(lockout_secs.max(1));
        self.records.retain(|_, rec| match rec.locked_until {
            Some(until) => until > now,
            None => now.saturating_duration_since(rec.window_start) < window,
        });
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.records.len()
    }
}

/// Runtime state for a player who has completed authentication on a specific connection.
#[derive(Clone, Debug)]
pub(crate) struct AuthenticatedSession {
    pub entity_id: EntityId,
    pub username: String,
    pub quit_observed: bool,
    pub offline_sweeps: u8,
}

/// Runtime state for a player currently awaiting registration or login.
#[derive(Clone, Debug)]
pub(crate) struct LockedPlayer {
    pub entity_id: EntityId,
    pub username: String,
    #[allow(dead_code)]
    pub ip: String,
    pub is_registered: bool,
    pub anchor: Location,
    pub kicking: bool,
    pub quit_observed: bool,
    pub offline_sweeps: u8,
    pub joined_at: Instant,
    pub last_reminder_at: Instant,
    pub tick_secs_elapsed: u64,
    pub reminder_tick_secs: u64,
    pub last_block_notice_at: Option<Instant>,
    pub last_command_notice_at: Option<Instant>,
    pub saved_inventory: Option<Vec<Slot>>,
    pub saved_gamemode: Option<GameMode>,
}

/// Shared runtime state backing `AuthPlugin`, event listeners, commands, scheduled tasks, and
/// [`AuthApi`].
pub(crate) struct AuthState {
    config_path: RwLock<Option<PathBuf>>,
    config: RwLock<AuthConfig>,
    pub(crate) storage: Arc<AuthStorage>,
    event_bus: RwLock<Option<Arc<EventBus>>>,
    locked: DashMap<Uuid, LockedPlayer>,
    authenticated: DashMap<Uuid, AuthenticatedSession>,
    pending_stale_quits: DashMap<Uuid, u32>,
    logout_cooldowns: DashMap<Uuid, Instant>,
    transition_locks: [Mutex<()>; TRANSITION_STRIPES],
    crypto_limiter: Arc<CryptoLimiter>,
    crypto_pool: CryptoWorkerPool,
    in_flight_ip_registrations: Arc<DashMap<String, usize>>,
    pub(crate) failures: FailedTracker,
}

impl AuthState {
    pub(crate) fn new(
        config_path: Option<PathBuf>,
        config: AuthConfig,
        storage: Arc<AuthStorage>,
    ) -> Self {
        Self {
            config_path: RwLock::new(config_path),
            config: RwLock::new(config),
            storage,
            event_bus: RwLock::new(None),
            locked: DashMap::new(),
            authenticated: DashMap::new(),
            pending_stale_quits: DashMap::new(),
            logout_cooldowns: DashMap::new(),
            transition_locks: std::array::from_fn(|_| Mutex::new(())),
            crypto_limiter: Arc::new(CryptoLimiter::new(default_max_concurrent_hashes())),
            crypto_pool: CryptoWorkerPool::new(),
            in_flight_ip_registrations: Arc::new(DashMap::new()),
            failures: FailedTracker::new(),
        }
    }

    fn lock_transition(&self, uuid: Uuid) -> parking_lot::MutexGuard<'_, ()> {
        self.transition_locks[transition_stripe_index(uuid)].lock()
    }

    pub(crate) fn config(&self) -> AuthConfig {
        self.config.read().clone()
    }

    pub(crate) fn set_config(&self, cfg: AuthConfig) {
        *self.config.write() = cfg;
    }

    pub(crate) fn config_path(&self) -> Option<PathBuf> {
        self.config_path.read().clone()
    }

    pub(crate) fn set_config_path(&self, path: Option<PathBuf>) {
        *self.config_path.write() = path;
    }

    pub(crate) fn set_event_bus(&self, event_bus: Option<Arc<EventBus>>) {
        *self.event_bus.write() = event_bus;
    }

    fn fire_auth_success(&self, uuid: Uuid, username: String, resumed_session: bool) {
        let bus = self.event_bus.read().clone();
        if let Some(events) = bus {
            let mut ev = PlayerAuthSuccessEvent {
                uuid,
                username,
                resumed_session,
            };
            events.fire(&mut ev);
        }
    }

    /// Toggles synchronous inline PBKDF2 execution (intended for deterministic unit tests).
    pub(crate) fn set_sync_crypto(&self, sync: bool) {
        self.crypto_pool.set_sync_mode(sync);
    }

    /// Starts the dedicated OS crypto worker pool unless synchronous test mode is active.
    pub(crate) fn start_crypto_pool(&self) {
        if !self.crypto_pool.is_sync_mode() {
            self.crypto_pool.start();
        }
    }

    /// Stops and joins all crypto worker threads cleanly.
    pub(crate) fn shutdown_crypto_pool(&self) {
        self.crypto_pool.shutdown();
    }

    /// Submits a PBKDF2 authentication job to the bounded OS crypto worker pool.
    pub(crate) fn submit_crypto_job<F>(&self, job: F) -> Result<(), ()>
    where
        F: FnOnce() + Send + 'static,
    {
        self.crypto_pool.try_submit(job)
    }

    /// Waits until all queued and active crypto worker jobs have completed.
    #[cfg(test)]
    pub(crate) fn wait_crypto_idle(&self) {
        self.crypto_pool.wait_idle();
    }

    /// Returns `true` if `uuid` currently has an in-progress authentication kick.
    pub fn is_kicking(&self, uuid: Uuid) -> bool {
        self.locked.get(&uuid).is_some_and(|lp| lp.kicking)
    }

    /// Checks whether `uuid` is within the per-player `/logout` cooldown window; if not, records
    /// the current timestamp and returns `None`. Otherwise returns `Some(remaining_secs)`.
    pub(crate) fn check_and_record_logout_cooldown(&self, uuid: Uuid) -> Option<u64> {
        let now = Instant::now();
        let cooldown = Duration::from_secs(LOGOUT_COOLDOWN_SECS);
        match self.logout_cooldowns.entry(uuid) {
            Entry::Occupied(mut occ) => {
                let elapsed = now.saturating_duration_since(*occ.get());
                if elapsed < cooldown {
                    let rem = cooldown.saturating_sub(elapsed);
                    let secs = rem.as_secs() + u64::from(rem.subsec_nanos() > 0);
                    return Some(secs.max(1));
                }
                *occ.get_mut() = now;
                None
            }
            Entry::Vacant(vac) => {
                vac.insert(now);
                None
            }
        }
    }

    #[cfg(test)]
    pub fn clear_logout_cooldowns(&self) {
        self.logout_cooldowns.clear();
    }

    fn purge_expired_logout_cooldowns(&self) {
        if self.logout_cooldowns.is_empty() {
            return;
        }
        let now = Instant::now();
        let cooldown = Duration::from_secs(LOGOUT_COOLDOWN_SECS);
        self.logout_cooldowns
            .retain(|_, ts| now.saturating_duration_since(*ts) < cooldown);
    }

    /// Acquires a bounded PBKDF2 concurrency slot (and per-UUID in-flight guard when `uuid` is
    /// `Some`). Returns `None` immediately when busy so callers can reject without queuing CPU work.
    pub(crate) fn try_acquire_crypto(&self, uuid: Option<Uuid>) -> Option<HashConcurrencyGuard> {
        self.crypto_limiter.try_acquire(uuid)
    }

    /// Atomically checks `storage.count_accounts_by_ip(ip) + in_flight_registrations(ip) < max_per_ip`
    /// and reserves one in-flight registration slot for `ip` until the returned RAII guard drops.
    pub(crate) fn try_reserve_ip_registration(
        &self,
        ip: &str,
        max_per_ip: usize,
    ) -> Option<IpRegisterGuard> {
        if max_per_ip == 0 || ip.is_empty() {
            return Some(IpRegisterGuard::noop());
        }

        let mut entry = self
            .in_flight_ip_registrations
            .entry(ip.to_string())
            .or_insert(0);
        let existing = self.storage.count_accounts_by_ip(ip);
        if existing.saturating_add(*entry) >= max_per_ip {
            let empty = *entry == 0;
            drop(entry);
            if empty {
                self.in_flight_ip_registrations
                    .remove_if(ip, |_, count| *count == 0);
            }
            return None;
        }
        *entry += 1;
        drop(entry);

        Some(IpRegisterGuard {
            in_flight: Some((Arc::clone(&self.in_flight_ip_registrations), ip.to_string())),
        })
    }

    /// Returns `true` if password authentication should be enforced for `server`.
    pub(crate) fn is_active(&self, server: &dyn ServerHandle) -> bool {
        let srv_cfg = server.config();
        self.config
            .read()
            .is_active_for_server(srv_cfg.network.online_mode, srv_cfg.bungeecord.enabled)
    }

    /// Returns `true` iff authentication is inactive OR `uuid` has an active authenticated session
    /// matching the currently connected player's live `entity_id` (and is not locked).
    pub(crate) fn is_authenticated_live(&self, uuid: Uuid, server: &dyn ServerHandle) -> bool {
        if !self.is_active(server) {
            return true;
        }
        if self.locked.contains_key(&uuid) {
            return false;
        }
        let Some(live) = server.get_player(uuid) else {
            return false;
        };
        self.authenticated.get(&uuid).is_some_and(|session| {
            !session.quit_observed
                && session.entity_id == live.entity_id
                && session.username.eq_ignore_ascii_case(&live.username)
        })
    }

    /// Fail-closed lockdown check: returns `true` if `uuid` is currently in `locked` OR if
    /// authentication is active on `server` and `uuid` is not live-authenticated for its current
    /// `entity_id`.
    pub(crate) fn is_restricted(&self, uuid: Uuid, server: &dyn ServerHandle) -> bool {
        self.locked.contains_key(&uuid)
            || (self.is_active(server) && !self.is_authenticated_live(uuid, server))
    }

    /// Records any superseded prior connection (`prev.entity_id != new_entity_id`) whose
    /// `PlayerQuitEvent` has not been observed yet so its delayed quit event will not touch the
    /// replacement connection. Must be called while holding `lock_transition(uuid)`.
    fn supersede_prior_connection(&self, uuid: Uuid, new_entity_id: EntityId) {
        let mut unobserved_prior = false;
        if let Some((_, prev_auth)) = self
            .authenticated
            .remove_if(&uuid, |_, session| session.entity_id != new_entity_id)
        {
            if !prev_auth.quit_observed {
                unobserved_prior = true;
            }
        }
        if let Some((_, prev_locked)) = self
            .locked
            .remove_if(&uuid, |_, lp| lp.entity_id != new_entity_id)
        {
            if !prev_locked.quit_observed {
                unobserved_prior = true;
            }
        }
        if unobserved_prior {
            *self.pending_stale_quits.entry(uuid).or_insert(0) += 1;
        }
    }

    /// Marks `uuid` as authenticated without entering lockdown (used for same-IP session resume
    /// with `fire_event = true`, and when authentication is inactive with `fire_event = false`).
    ///
    /// As defense-in-depth, if a matching `LockedPlayer` entry was somehow present for
    /// `entity_id`, its saved state is restored and Blindness/title/actionbar are cleared.
    pub(crate) fn mark_authenticated_without_lockdown(
        &self,
        uuid: Uuid,
        entity_id: EntityId,
        username: String,
        server: &dyn ServerHandle,
        fire_event: bool,
    ) {
        let event_username = username.clone();
        {
            let _guard = self.lock_transition(uuid);
            self.supersede_prior_connection(uuid, entity_id);
            let removed_locked = self
                .locked
                .remove_if(&uuid, |_, lp| lp.entity_id == entity_id)
                .map(|(_, lp)| lp);
            self.authenticated.insert(
                uuid,
                AuthenticatedSession {
                    entity_id,
                    username,
                    quit_observed: false,
                    offline_sweeps: 0,
                },
            );
            if let Some(locked) = removed_locked {
                restore_locked_state(uuid, entity_id, locked, server);
                if server
                    .get_player(uuid)
                    .is_some_and(|p| p.entity_id == entity_id)
                {
                    server.remove_potion_effect(uuid, EFFECT_BLINDNESS);
                    let _ = server.send_title(uuid, None, None, 0, 0, 0);
                    let _ = server.send_action_bar(uuid, ChatComponent::text(""));
                }
            }
        }

        if fire_event {
            self.fire_auth_success(uuid, event_username, true);
        }
    }

    /// Places `uuid` into pre-login lockdown idempotently, serialized per UUID so concurrent calls
    /// can never double-snapshot or wipe saved inventory/gamemode state.
    pub(crate) fn enter_lockdown(
        &self,
        uuid: Uuid,
        username: String,
        ip: String,
        server: &dyn ServerHandle,
    ) {
        let _guard = self.lock_transition(uuid);
        self.enter_lockdown_locked(uuid, username, ip, server);
    }

    fn enter_lockdown_locked(
        &self,
        uuid: Uuid,
        username: String,
        ip: String,
        server: &dyn ServerHandle,
    ) {
        let Some(live) = server.get_player(uuid) else {
            return;
        };
        let entity_id = live.entity_id;
        let cfg = self.config();
        let is_registered = self.storage.is_registered(&username);
        let now = Instant::now();

        self.supersede_prior_connection(uuid, entity_id);
        self.authenticated
            .remove_if(&uuid, |_, s| s.entity_id == entity_id);

        if let Some(mut existing) = self.locked.get_mut(&uuid) {
            if existing.entity_id == entity_id {
                if existing.kicking {
                    return;
                }
                existing.username = username;
                existing.ip = ip;
                existing.is_registered = is_registered;
                existing.offline_sweeps = 0;
                existing.last_reminder_at = now;
                existing.reminder_tick_secs = 0;
                drop(existing);

                server.close_window(uuid, 0);
                if cfg.apply_blindness {
                    server.add_potion_effect(
                        uuid,
                        EFFECT_BLINDNESS,
                        0,
                        blindness_duration_ticks(&cfg),
                    );
                }
                server.anticheat_movement_exempt_ticks(uuid, ANTICHEAT_EXEMPT_TICKS);
                send_initial_prompt(uuid, is_registered, cfg.auth_timeout_seconds, server);
                return;
            }
        }

        // Unconditionally close any open window BEFORE snapshotting inventory so cursor items
        // return to slots and open GUIs are dismissed even when `hide_inventory = false`.
        server.close_window(uuid, 0);
        let saved_inventory = if cfg.hide_inventory {
            let inv = server.get_player_inventory(uuid);
            server.clear_inventory(uuid);
            Some(inv)
        } else {
            None
        };

        let saved_gamemode = if matches!(live.gamemode, GameMode::Creative | GameMode::Spectator) {
            let _ = server.set_gamemode(uuid, GameMode::Adventure);
            Some(live.gamemode)
        } else {
            None
        };

        if cfg.apply_blindness {
            server.add_potion_effect(uuid, EFFECT_BLINDNESS, 0, blindness_duration_ticks(&cfg));
        }
        server.anticheat_movement_exempt_ticks(uuid, ANTICHEAT_EXEMPT_TICKS);

        self.locked.insert(
            uuid,
            LockedPlayer {
                entity_id,
                username,
                ip,
                is_registered,
                anchor: live.location,
                kicking: false,
                quit_observed: false,
                offline_sweeps: 0,
                joined_at: now,
                last_reminder_at: now,
                tick_secs_elapsed: 0,
                reminder_tick_secs: 0,
                last_block_notice_at: None,
                last_command_notice_at: None,
                saved_inventory,
                saved_gamemode,
            },
        );

        send_initial_prompt(uuid, is_registered, cfg.auth_timeout_seconds, server);
    }

    /// Updates a currently locked player's registration flag (e.g. after `/auth register`) and
    /// refreshes their prompt.
    pub(crate) fn update_locked_registered(
        &self,
        uuid: Uuid,
        is_registered: bool,
        server: &dyn ServerHandle,
    ) {
        let Some(mut entry) = self.locked.get_mut(&uuid) else {
            return;
        };
        if entry.kicking {
            return;
        }
        entry.is_registered = is_registered;
        entry.last_reminder_at = Instant::now();
        entry.reminder_tick_secs = 0;
        let elapsed_secs = entry
            .joined_at
            .elapsed()
            .as_secs()
            .max(entry.tick_secs_elapsed);
        drop(entry);

        let cfg = self.config();
        let remaining = cfg.auth_timeout_seconds.saturating_sub(elapsed_secs).max(1);
        send_initial_prompt(uuid, is_registered, remaining, server);
    }

    /// Releases `uuid` from lockdown if the player is still online (and matches `expected_entity_id`
    /// when provided), restores inventory/gamemode, clears blindness/title/actionbar, records them
    /// as live-authenticated, and fires [`PlayerAuthSuccessEvent`] outside the transition lock.
    /// Returns `true` iff the unlock succeeded for the live connection.
    pub(crate) fn unlock_player(
        &self,
        uuid: Uuid,
        expected_entity_id: Option<EntityId>,
        username: String,
        server: &dyn ServerHandle,
    ) -> bool {
        let unlocked_username = {
            let _guard = self.lock_transition(uuid);
            let Some(live) = server.get_player(uuid) else {
                return false;
            };
            if let Some(eid) = expected_entity_id {
                if live.entity_id != eid {
                    return false;
                }
            }
            if self
                .locked
                .get(&uuid)
                .is_some_and(|lp| lp.entity_id == live.entity_id && lp.kicking)
            {
                return false;
            }

            self.supersede_prior_connection(uuid, live.entity_id);
            let prev = self
                .locked
                .remove_if(&uuid, |_, lp| lp.entity_id == live.entity_id)
                .map(|(_, lp)| lp);

            let event_name = username.clone();
            self.authenticated.insert(
                uuid,
                AuthenticatedSession {
                    entity_id: live.entity_id,
                    username,
                    quit_observed: false,
                    offline_sweeps: 0,
                },
            );

            if let Some(locked) = prev {
                restore_locked_state(uuid, live.entity_id, locked, server);
                let _ = server.send_title(uuid, None, None, 0, 0, 0);
                let _ = server.send_action_bar(uuid, ChatComponent::text(""));
                server.anticheat_movement_exempt_ticks(uuid, POST_UNLOCK_EXEMPT_TICKS);
            }

            event_name
        };

        self.fire_auth_success(uuid, unlocked_username, false);
        true
    }

    /// Kicks a specific connection (`expected_entity_id`) for authentication failure/timeout.
    ///
    /// Restores saved inventory slots prior to kicking (and downgrades Creative/Spectator to
    /// Adventure before kicking, preventing in-flight `CreativeInventoryAction` during async
    /// disconnect) while keeping the player locked and unauthenticated until disconnect completes.
    pub(crate) fn kick_locked_player(
        &self,
        uuid: Uuid,
        expected_entity_id: EntityId,
        reason: ChatComponent,
        server: &dyn ServerHandle,
    ) {
        {
            let _guard = self.lock_transition(uuid);
            let Some(live) = server.get_player(uuid) else {
                self.locked
                    .remove_if(&uuid, |_, lp| lp.entity_id == expected_entity_id);
                self.authenticated
                    .remove_if(&uuid, |_, s| s.entity_id == expected_entity_id);
                return;
            };
            if live.entity_id != expected_entity_id {
                return;
            }

            // Revoke authentication immediately so fail-closed listeners block any in-flight packets.
            self.authenticated
                .remove_if(&uuid, |_, s| s.entity_id == expected_entity_id);

            // Downgrade Creative/Spectator to Adventure BEFORE kicking (e.g., wrong-password
            // lockout on /changepassword or /unregister for an authenticated Creative player) so
            // in-flight CreativeInventoryAction packets cannot mutate state during async disconnect.
            if matches!(live.gamemode, GameMode::Creative | GameMode::Spectator) {
                let _ = server.set_gamemode(uuid, GameMode::Adventure);
            }

            let saved_inventory = if let Some(mut entry) = self.locked.get_mut(&uuid) {
                if entry.entity_id == expected_entity_id {
                    entry.kicking = true;
                    entry.saved_inventory.take()
                } else {
                    None
                }
            } else {
                None
            };

            // Restore non-empty inventory slots for synchronous/downstream persistence snapshots
            // while keeping Adventure gamemode active (NEVER restore Creative/Spectator prior to kick).
            if let Some(inv) = saved_inventory {
                if server
                    .get_player(uuid)
                    .is_some_and(|p| p.entity_id == expected_entity_id)
                {
                    for (idx, slot) in inv.into_iter().enumerate().take(PLAYER_INVENTORY_SLOTS) {
                        if slot.is_some() {
                            let _ = server.set_player_slot(uuid, idx, slot);
                        }
                    }
                }
            }
        }

        // Invoke `kick_player` outside the transition lock to prevent re-entrancy deadlocks if a
        // server handle synchronously fires `PlayerQuitEvent`.
        let _ = server.kick_player(uuid, reason);

        // If the server removed the player synchronously (e.g., mock handle), clean up the
        // matching `entity_id` entry immediately; otherwise leave cleanup to `PlayerQuitEvent` so
        // any in-flight packets remain locked until disconnect finishes.
        if server.get_player(uuid).is_none() {
            let _guard = self.lock_transition(uuid);
            if server.get_player(uuid).is_none() {
                self.locked
                    .remove_if(&uuid, |_, lp| lp.entity_id == expected_entity_id);
                self.authenticated
                    .remove_if(&uuid, |_, s| s.entity_id == expected_entity_id);
            }
        }
    }

    /// Handles player disconnection safely across fast-reconnect races.
    ///
    /// Only removes and restores entries whose `entity_id` matches the live player (or when the
    /// player is already absent from `server`). If a newer connection with a different `entity_id`
    /// is live, its lockdown and inventory remain completely untouched.
    pub(crate) fn handle_quit(&self, uuid: Uuid, server: &dyn ServerHandle) {
        let _guard = self.lock_transition(uuid);
        let live = server.get_player(uuid);

        if live.is_some() {
            let mut consumed_stale_quit = false;
            if let Some(mut count) = self.pending_stale_quits.get_mut(&uuid) {
                if *count > 0 {
                    *count -= 1;
                    consumed_stale_quit = true;
                }
            }
            if consumed_stale_quit {
                self.pending_stale_quits.remove_if(&uuid, |_, c| *c == 0);
                return;
            }
        } else if let Some(mut count) = self.pending_stale_quits.get_mut(&uuid) {
            *count = count.saturating_sub(1);
            let is_zero = *count == 0;
            drop(count);
            if is_zero {
                self.pending_stale_quits.remove_if(&uuid, |_, c| *c == 0);
            }
        }

        let live_eid = live.as_ref().map(|p| p.entity_id);

        let removed_auth = self.authenticated.remove_if(&uuid, |_, session| {
            live_eid.is_none_or(|eid| eid == session.entity_id)
        });
        if removed_auth.is_none() {
            if let Some(mut session) = self.authenticated.get_mut(&uuid) {
                if live_eid.is_some_and(|eid| eid != session.entity_id) {
                    session.quit_observed = true;
                }
            }
        }

        let removed_locked = self.locked.remove_if(&uuid, |_, lp| {
            live_eid.is_none_or(|eid| eid == lp.entity_id)
        });
        match removed_locked {
            Some((_, locked)) => {
                if let Some(eid) = live_eid {
                    restore_locked_state(uuid, eid, locked, server);
                }
            }
            None => {
                if let Some(mut lp) = self.locked.get_mut(&uuid) {
                    if live_eid.is_some_and(|eid| eid != lp.entity_id) {
                        lp.quit_observed = true;
                    }
                }
            }
        }
    }

    /// Unlocks and restores all currently locked online players (used on plugin disable and when
    /// `/auth reload` disables authentication).
    pub(crate) fn unlock_all_locked(&self, server: &dyn ServerHandle) {
        let entries: Vec<(Uuid, EntityId, String)> = self
            .locked
            .iter()
            .map(|e| (*e.key(), e.value().entity_id, e.value().username.clone()))
            .collect();
        for (uuid, entity_id, username) in entries {
            let _ = self.unlock_player(uuid, Some(entity_id), username, server);
        }
    }

    /// Called once per second (every 20 ticks) by the scheduled timer to refresh anticheat
    /// exemptions, send periodic login/register reminders, enforce `auth_timeout_seconds`, and
    /// safely sweep expired cooldowns and persistently offline entries.
    pub(crate) fn tick_locked(&self, server: &dyn ServerHandle) {
        self.purge_expired_logout_cooldowns();

        let locked_snapshots: Vec<(Uuid, EntityId)> = self
            .locked
            .iter()
            .map(|e| (*e.key(), e.value().entity_id))
            .collect();

        if !locked_snapshots.is_empty() {
            let cfg = self.config();
            let now = Instant::now();
            let lang = server.language();

            for (uuid, expected_entity_id) in locked_snapshots {
                let Some(live) = server.get_player(uuid) else {
                    let should_remove = if let Some(mut entry) = self.locked.get_mut(&uuid) {
                        if entry.entity_id == expected_entity_id {
                            entry.offline_sweeps = entry.offline_sweeps.saturating_add(1);
                            entry.offline_sweeps >= OFFLINE_SWEEP_THRESHOLD
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if should_remove {
                        self.locked.remove_if(&uuid, |_, lp| {
                            lp.entity_id == expected_entity_id
                                && lp.offline_sweeps >= OFFLINE_SWEEP_THRESHOLD
                        });
                    }
                    continue;
                };
                if live.entity_id != expected_entity_id {
                    continue;
                }

                // Advance tick-based counters and snapshot timing data without holding the DashMap
                // shard guard across `ServerHandle` calls.
                let snapshot = {
                    let Some(mut entry) = self.locked.get_mut(&uuid) else {
                        continue;
                    };
                    if entry.entity_id != expected_entity_id || entry.kicking {
                        continue;
                    }
                    entry.offline_sweeps = 0;
                    entry.tick_secs_elapsed = entry.tick_secs_elapsed.saturating_add(1);
                    entry.reminder_tick_secs = entry.reminder_tick_secs.saturating_add(1);
                    (
                        entry.username.clone(),
                        entry.joined_at,
                        entry.last_reminder_at,
                        entry.tick_secs_elapsed,
                        entry.reminder_tick_secs,
                    )
                };

                server.anticheat_movement_exempt_ticks(uuid, ANTICHEAT_EXEMPT_TICKS);

                let (username, joined_at, last_reminder_at, tick_secs, reminder_ticks) = snapshot;
                let elapsed_secs = now
                    .saturating_duration_since(joined_at)
                    .as_secs()
                    .max(tick_secs);

                if elapsed_secs >= cfg.auth_timeout_seconds {
                    self.kick_locked_player(
                        uuid,
                        expected_entity_id,
                        messages::kick_auth_timeout(lang),
                        server,
                    );
                    continue;
                }

                let since_reminder_secs = now
                    .saturating_duration_since(last_reminder_at)
                    .as_secs()
                    .max(reminder_ticks);
                if since_reminder_secs >= cfg.reminder_interval_seconds {
                    let is_registered = self.storage.is_registered(&username);
                    let still_active = {
                        if let Some(mut entry) = self.locked.get_mut(&uuid) {
                            if entry.entity_id == expected_entity_id && !entry.kicking {
                                entry.last_reminder_at = now;
                                entry.reminder_tick_secs = 0;
                                entry.is_registered = is_registered;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    };
                    if !still_active {
                        continue;
                    }

                    let remaining_secs = cfg.auth_timeout_seconds.saturating_sub(elapsed_secs).max(1);
                    send_reminder_prompt(uuid, is_registered, remaining_secs, server);

                    if cfg.apply_blindness
                        && server
                            .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
                            .is_none()
                    {
                        server.add_potion_effect(
                            uuid,
                            EFFECT_BLINDNESS,
                            0,
                            blindness_duration_ticks(&cfg),
                        );
                    }
                }
            }
        }

        // Sweep orphaned `authenticated` entries that have been absent from `server` for at least
        // `OFFLINE_SWEEP_THRESHOLD` consecutive checks so dropped quit events never leak RAM.
        let auth_snapshots: Vec<(Uuid, EntityId, u8)> = self
            .authenticated
            .iter()
            .map(|e| (*e.key(), e.value().entity_id, e.value().offline_sweeps))
            .collect();
        for (uuid, expected_entity_id, prev_sweeps) in auth_snapshots {
            if server.get_player(uuid).is_some() {
                if prev_sweeps != 0 {
                    if let Some(mut session) = self.authenticated.get_mut(&uuid) {
                        if session.entity_id == expected_entity_id {
                            session.offline_sweeps = 0;
                        }
                    }
                }
            } else {
                let should_remove = if let Some(mut session) = self.authenticated.get_mut(&uuid) {
                    if session.entity_id == expected_entity_id {
                        session.offline_sweeps = session.offline_sweeps.saturating_add(1);
                        session.offline_sweeps >= OFFLINE_SWEEP_THRESHOLD
                    } else {
                        false
                    }
                } else {
                    false
                };
                if should_remove {
                    self.authenticated.remove_if(&uuid, |_, s| {
                        s.entity_id == expected_entity_id
                            && s.offline_sweeps >= OFFLINE_SWEEP_THRESHOLD
                    });
                }
            }
        }
    }

    /// Returns `true` if `to` has non-finite coordinates or exceeds [`MOVE_DELTA_EPSILON`] from
    /// the locked player's anchor location (preventing cumulative micro-step drift), while keeping
    /// pure camera rotations smooth and re-syncing the anchor after same-world server teleports.
    pub(crate) fn move_exceeds_anchor(&self, uuid: Uuid, from: &Location, to: &Location) -> bool {
        if !to.x.is_finite() || !to.y.is_finite() || !to.z.is_finite() {
            return true;
        }
        let pure_look = to.x == from.x && to.y == from.y && to.z == from.z;
        if let Some(entry) = self.locked.get(&uuid) {
            let anchor = entry.anchor;
            if pure_look {
                let needs_resync = (from.x - anchor.x).abs() > TELEPORT_RESYNC_THRESHOLD
                    || (from.y - anchor.y).abs() > TELEPORT_RESYNC_THRESHOLD
                    || (from.z - anchor.z).abs() > TELEPORT_RESYNC_THRESHOLD;
                drop(entry);
                if needs_resync {
                    if let Some(mut mutable) = self.locked.get_mut(&uuid) {
                        mutable.anchor = *from;
                    }
                }
                return false;
            }
            (to.x - anchor.x).abs() > MOVE_DELTA_EPSILON
                || (to.y - anchor.y).abs() > MOVE_DELTA_EPSILON
                || (to.z - anchor.z).abs() > MOVE_DELTA_EPSILON
        } else {
            !from.x.is_finite()
                || !from.y.is_finite()
                || !from.z.is_finite()
                || (!pure_look
                    && ((to.x - from.x).abs() > MOVE_DELTA_EPSILON
                        || (to.y - from.y).abs() > MOVE_DELTA_EPSILON
                        || (to.z - from.z).abs() > MOVE_DELTA_EPSILON))
        }
    }

    /// Updates locked anchor and re-applies Blindness on respawn while restricted.
    pub(crate) fn handle_respawn(
        &self,
        uuid: Uuid,
        respawn_location: Location,
        server: &dyn ServerHandle,
    ) {
        if !self.is_restricted(uuid, server) {
            return;
        }
        let _guard = self.lock_transition(uuid);
        if !self.is_restricted(uuid, server) {
            return;
        }
        let live_eid = server.get_player(uuid).map(|p| p.entity_id);
        if let Some(mut entry) = self.locked.get_mut(&uuid) {
            if live_eid.is_none_or(|eid| eid == entry.entity_id) {
                entry.anchor = respawn_location;
            }
        }
        let cfg = self.config();
        if cfg.apply_blindness {
            server.add_potion_effect(uuid, EFFECT_BLINDNESS, 0, blindness_duration_ticks(&cfg));
        }
        server.anticheat_movement_exempt_ticks(uuid, ANTICHEAT_EXEMPT_TICKS);
    }

    /// Re-enforces inventory hiding, gamemode downgrade, anchor update, Blindness, and anticheat
    /// exemption after a world change ONLY when `uuid` is already locked with a matching
    /// `entity_id`.
    ///
    /// Players not yet locked (such as during a join-time `world -> bw_lobby` transfer before
    /// `PlayerJoinEvent(Highest)` decides between Session Resume and lockdown) are left untouched.
    /// When already locked, `saved_inventory` and `saved_gamemode` are ALWAYS replaced from the
    /// new world's live state so items or Creative/Spectator modes never leak across worlds.
    pub(crate) fn handle_world_change(&self, uuid: Uuid, server: &dyn ServerHandle) {
        if !self.locked.contains_key(&uuid) {
            return;
        }
        let _guard = self.lock_transition(uuid);
        let Some(live) = server.get_player(uuid) else {
            return;
        };
        let is_locked_live = self
            .locked
            .get(&uuid)
            .is_some_and(|entry| entry.entity_id == live.entity_id && !entry.kicking);
        if !is_locked_live {
            return;
        }

        let cfg = self.config();
        server.close_window(uuid, 0);

        let new_inv = if cfg.hide_inventory {
            let inv = server.get_player_inventory(uuid);
            server.clear_inventory(uuid);
            Some(inv)
        } else {
            None
        };

        let new_gm = if matches!(live.gamemode, GameMode::Creative | GameMode::Spectator) {
            let _ = server.set_gamemode(uuid, GameMode::Adventure);
            Some(live.gamemode)
        } else {
            None
        };

        if let Some(mut entry) = self.locked.get_mut(&uuid) {
            if entry.entity_id == live.entity_id {
                entry.anchor = live.location;
                entry.saved_inventory = new_inv;
                entry.saved_gamemode = new_gm;
            }
        }

        if cfg.apply_blindness {
            server.add_potion_effect(uuid, EFFECT_BLINDNESS, 0, blindness_duration_ticks(&cfg));
        }
        server.anticheat_movement_exempt_ticks(uuid, ANTICHEAT_EXEMPT_TICKS);
    }

    /// Rate-limits chat notices for blocked actions (at most once per [`BLOCK_NOTICE_COOLDOWN`]).
    /// Returns `Some(is_registered)` if a notice should be sent now.
    pub(crate) fn should_send_block_notice(&self, uuid: Uuid) -> Option<bool> {
        let mut entry = self.locked.get_mut(&uuid)?;
        let now = Instant::now();
        if let Some(last) = entry.last_block_notice_at {
            if now.saturating_duration_since(last) < BLOCK_NOTICE_COOLDOWN {
                return None;
            }
        }
        entry.last_block_notice_at = Some(now);
        Some(entry.is_registered)
    }

    /// Rate-limits chat notices for blocked commands independently from action notices.
    pub(crate) fn should_send_command_block_notice(&self, uuid: Uuid) -> Option<bool> {
        let mut entry = self.locked.get_mut(&uuid)?;
        let now = Instant::now();
        if let Some(last) = entry.last_command_notice_at {
            if now.saturating_duration_since(last) < BLOCK_NOTICE_COOLDOWN {
                return None;
            }
        }
        entry.last_command_notice_at = Some(now);
        Some(entry.is_registered)
    }

    /// Purges expired brute-force failure entries and expired `/logout` cooldown entries.
    pub(crate) fn purge_expired(&self) {
        let lockout_secs = self.config.read().lockout_seconds;
        self.failures.purge_expired(lockout_secs);
        self.purge_expired_logout_cooldowns();
    }
}

impl AuthApi for AuthState {
    fn is_authenticated(&self, uuid: Uuid) -> bool {
        self.authenticated
            .get(&uuid)
            .is_some_and(|e| !e.quit_observed)
            && !self.locked.contains_key(&uuid)
    }

    fn is_locked(&self, uuid: Uuid) -> bool {
        self.locked.contains_key(&uuid)
    }

    fn is_registered(&self, username: &str) -> bool {
        self.storage.is_registered(username)
    }
}

fn blindness_duration_ticks(cfg: &AuthConfig) -> i32 {
    let secs = cfg.auth_timeout_seconds.saturating_add(30).min(3600);
    (secs * 20) as i32
}

fn restore_locked_state(
    uuid: Uuid,
    expected_entity_id: EntityId,
    locked: LockedPlayer,
    server: &dyn ServerHandle,
) {
    // GUARD: only restore live state if the exact same connection (`entity_id`) is still
    // registered in the server handle so we preserve inventories for downstream quit listeners
    // without touching a newly reconnected connection or creating stale mock entries.
    if server
        .get_player(uuid)
        .is_some_and(|p| p.entity_id == expected_entity_id)
    {
        if let Some(inv) = locked.saved_inventory {
            for (idx, slot) in inv.into_iter().enumerate().take(PLAYER_INVENTORY_SLOTS) {
                if slot.is_some() {
                    let _ = server.set_player_slot(uuid, idx, slot);
                }
            }
        }
        if let Some(gm) = locked.saved_gamemode {
            let _ = server.set_gamemode(uuid, gm);
        }
        server.remove_potion_effect(uuid, EFFECT_BLINDNESS);
    }
}

fn send_initial_prompt(
    uuid: Uuid,
    is_registered: bool,
    remaining_secs: u64,
    server: &dyn ServerHandle,
) {
    let lang = server.language();
    if is_registered {
        let _ = server.send_title(
            uuid,
            Some(messages::prompt_login_title(lang)),
            Some(messages::prompt_login_subtitle(lang)),
            5,
            80,
            10,
        );
        let _ = server.send_action_bar(uuid, messages::prompt_login_actionbar(lang, remaining_secs));
        let _ = server.send_message(uuid, messages::prompt_login_chat(lang));
    } else {
        let _ = server.send_title(
            uuid,
            Some(messages::prompt_register_title(lang)),
            Some(messages::prompt_register_subtitle(lang)),
            5,
            80,
            10,
        );
        let _ =
            server.send_action_bar(uuid, messages::prompt_register_actionbar(lang, remaining_secs));
        let _ = server.send_message(uuid, messages::prompt_register_chat(lang));
    }
}

fn send_reminder_prompt(
    uuid: Uuid,
    is_registered: bool,
    remaining_secs: u64,
    server: &dyn ServerHandle,
) {
    let lang = server.language();
    if is_registered {
        let _ = server.send_action_bar(uuid, messages::prompt_login_actionbar(lang, remaining_secs));
        let _ = server.send_message(uuid, messages::prompt_login_chat(lang));
    } else {
        let _ =
            server.send_action_bar(uuid, messages::prompt_register_actionbar(lang, remaining_secs));
        let _ = server.send_message(uuid, messages::prompt_register_chat(lang));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_tracker_locks_ip_account_pair_and_spraying_ip_independently() {
        let tracker = FailedTracker::new();

        // 3 failures on Alice from 10.0.0.1 -> locks ONLY pair:10.0.0.1|alice (and ::ffff:10.0.0.1).
        assert_eq!(
            tracker.record_failure("Alice", "10.0.0.1", 3, 60),
            FailureOutcome::Remaining { remaining: 2 }
        );
        assert_eq!(
            tracker.record_failure("alice", "10.0.0.1", 3, 60),
            FailureOutcome::Remaining { remaining: 1 }
        );
        assert!(matches!(
            tracker.record_failure("ALICE", "::ffff:10.0.0.1", 3, 60),
            FailureOutcome::LockedOut { remaining_secs } if remaining_secs > 0 && remaining_secs <= 60
        ));

        // Attacker IP (both IPv4 and IPv4-mapped IPv6) is locked for Alice.
        assert!(tracker.check_lockout("Alice", "10.0.0.1").is_some());
        assert!(tracker.check_lockout("alice", "::ffff:10.0.0.1").is_some());

        // Legitimate player on another IP (10.0.0.2) is NEVER locked out of Alice!
        assert!(tracker.check_lockout("Alice", "10.0.0.2").is_none());

        // Roommate Bob on same IP (10.0.0.1) is NOT collateral-locked after Alice's 3 failures.
        assert!(tracker.check_lockout("Bob", "10.0.0.1").is_none());

        // Legitimate login from 10.0.0.2 calling clear_pair("Alice", "10.0.0.2") MUST NOT clear
        // attacker 10.0.0.1's lockout!
        tracker.clear_pair("Alice", "10.0.0.2");
        assert!(tracker.check_lockout("Alice", "10.0.0.1").is_some());
        assert!(tracker.check_lockout("Alice", "::ffff:10.0.0.1").is_some());

        // Clearing the matching canonical pair unblocks 10.0.0.1 for Alice.
        tracker.clear_pair("Alice", "::ffff:10.0.0.1");
        assert!(tracker.check_lockout("Alice", "10.0.0.1").is_none());

        // Password spraying across accounts from 10.0.0.1 eventually hits IP limit (3 * 3 = 9).
        // 10.0.0.1 already has 3 recorded attempts; 6 more across distinct usernames locks the IP.
        for idx in 0..5 {
            let user = format!("SprayUser{idx}");
            assert!(matches!(
                tracker.record_failure(&user, "10.0.0.1", 3, 60),
                FailureOutcome::Remaining { .. }
            ));
        }
        assert!(matches!(
            tracker.record_failure("SprayUser5", "::ffff:10.0.0.1", 3, 60),
            FailureOutcome::LockedOut { remaining_secs } if remaining_secs > 0
        ));
        // Now even a fresh username from 10.0.0.1 (or ::ffff:10.0.0.1) is locked out by IP,
        // while 10.0.0.2 remains 100% unaffected.
        assert!(tracker.check_lockout("FreshUser", "10.0.0.1").is_some());
        assert!(tracker.check_lockout("FreshUser", "::ffff:10.0.0.1").is_some());
        assert!(tracker.check_lockout("FreshUser", "10.0.0.2").is_none());
        assert!(tracker.check_lockout("Alice", "10.0.0.2").is_none());
    }

    #[test]
    fn failed_tracker_clear_all_pairs_for_user_unblocks_matching_user_only() {
        let tracker = FailedTracker::new();

        for _ in 0..3 {
            let _ = tracker.record_failure("Alice", "10.0.0.1", 3, 60);
            let _ = tracker.record_failure("Alice", "10.0.0.3", 3, 60);
            let _ = tracker.record_failure("AliceTwo", "10.0.0.1", 3, 60);
        }
        assert!(tracker.check_lockout("Alice", "10.0.0.1").is_some());
        assert!(tracker.check_lockout("Alice", "10.0.0.3").is_some());
        assert!(tracker.check_lockout("AliceTwo", "10.0.0.1").is_some());

        // Admin unblock clears all pair:*|alice entries without touching AliceTwo or ip:* records.
        tracker.clear_all_pairs_for_user("Alice");
        assert!(tracker.check_lockout("Alice", "10.0.0.1").is_none());
        assert!(tracker.check_lockout("Alice", "10.0.0.3").is_none());
        assert!(tracker.check_lockout("AliceTwo", "10.0.0.1").is_some());
    }

    #[test]
    fn failed_tracker_remains_bounded_and_purges() {
        let tracker = FailedTracker::new();
        assert_eq!(tracker.len(), 0);
        let _ = tracker.record_failure("Steve", "127.0.0.1", 5, 300);
        assert_eq!(tracker.len(), 2);
        // Clearing a different IP leaves both entries intact.
        tracker.clear_pair("Steve", "10.0.0.99");
        assert_eq!(tracker.len(), 2);
        // Clearing via canonical IPv4-mapped IPv6 removes the pair entry, leaving ip:127.0.0.1.
        tracker.clear_pair("Steve", "::ffff:127.0.0.1");
        assert_eq!(tracker.len(), 1);
    }

    #[test]
    fn normalize_ip_str_canonicalizes_v4_v6_and_fallback() {
        assert_eq!(normalize_ip_str("  "), None);
        assert_eq!(
            normalize_ip_str(" ::ffff:10.0.0.1 "),
            Some("10.0.0.1".to_string())
        );
        assert_eq!(normalize_ip_str("10.0.0.1"), Some("10.0.0.1".to_string()));
        assert_eq!(
            normalize_ip_str("2001:DB8::1"),
            Some("2001:db8::1".to_string())
        );
        assert_eq!(
            normalize_ip_str(" custom-token "),
            Some("custom-token".to_string())
        );
    }

    #[test]
    fn canonical_ip_normalizes_ipv4_mapped_ipv6() {
        let mapped: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        let v4: IpAddr = "127.0.0.1".parse().unwrap();
        let v6: IpAddr = "2001:db8::1".parse().unwrap();
        assert_eq!(canonical_ip(mapped), "127.0.0.1");
        assert_eq!(canonical_ip(v4), "127.0.0.1");
        assert_eq!(canonical_ip(v6), "2001:db8::1");
    }

    #[test]
    fn crypto_limiter_enforces_per_uuid_and_global_caps_with_raii_cleanup() {
        let limiter = Arc::new(CryptoLimiter::new(2));
        let u1 = Uuid::new_v4();
        let u2 = Uuid::new_v4();
        let u3 = Uuid::new_v4();

        let g1 = limiter.try_acquire(Some(u1)).expect("slot 1 available");
        // Same UUID cannot stack overlapping PBKDF2 calls.
        assert!(limiter.try_acquire(Some(u1)).is_none());

        let g2 = limiter.try_acquire(Some(u2)).expect("slot 2 available");
        // Global cap (2) rejects a 3rd concurrent caller.
        assert!(limiter.try_acquire(Some(u3)).is_none());
        assert!(limiter.try_acquire(None).is_none());

        // Dropping g1 frees both u1's in-flight entry and a global slot.
        drop(g1);
        let g3 = limiter.try_acquire(Some(u3)).expect("slot freed");
        assert!(limiter.try_acquire(Some(u1)).is_none()); // global cap still 2
        drop(g2);
        let g1_again = limiter.try_acquire(Some(u1)).expect("u1 allowed again");
        drop(g3);
        drop(g1_again);
        assert_eq!(limiter.active_hashes.load(Ordering::Acquire), 0);
        assert!(limiter.in_flight_crypto.is_empty());
    }

    #[test]
    fn ip_register_reservation_blocks_concurrent_burst_past_cap() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(AuthStorage::new(dir.path().join("auth.json")));
        storage.load_or_create_dir();
        let state = AuthState::new(None, AuthConfig::default(), Arc::clone(&storage));

        // 1 existing account on 10.0.0.5, cap = 2 -> only 1 in-flight registration may reserve.
        storage
            .register_account("Existing1", "h".to_string(), "10.0.0.5", 2, 0, 100)
            .unwrap();

        let r1 = state
            .try_reserve_ip_registration("10.0.0.5", 2)
            .expect("second slot should reserve");
        assert!(
            state.try_reserve_ip_registration("10.0.0.5", 2).is_none(),
            "concurrent third registration from same IP must be rejected pre-hash"
        );
        // Distinct IP is unaffected.
        let r_other = state
            .try_reserve_ip_registration("10.0.0.6", 2)
            .expect("other IP should reserve");
        drop(r1);
        drop(r_other);
        assert!(state.in_flight_ip_registrations.is_empty());
    }

    #[test]
    fn failed_tracker_never_evicts_active_lockout_under_20k_entry_flood() {
        let tracker = FailedTracker::new();

        // 1. Lock out pair:198.51.100.1|targetaccount (max_attempts = 3, lockout = 300s).
        for _ in 0..3 {
            let _ = tracker.record_failure("TargetAccount", "198.51.100.1", 3, 300);
        }
        assert!(
            tracker
                .check_lockout("TargetAccount", "198.51.100.1")
                .is_some(),
            "TargetAccount pair must be locked out before flood"
        );
        assert!(
            tracker.check_lockout("TargetAccount", "9.9.9.9").is_none(),
            "other IP must not be affected by 198.51.100.1 pair lockout"
        );

        // 2. Lock out ip:198.51.100.2 via cross-account spray (3 * 3 = 9 failures).
        for idx in 0..9 {
            let user = format!("SprayTarget{idx}");
            let _ = tracker.record_failure(&user, "198.51.100.2", 3, 300);
        }
        assert!(
            tracker.check_lockout("AnyFreshUser", "198.51.100.2").is_some(),
            "spraying IP must be locked out before flood"
        );

        // Flood 20,000 distinct unlocked (IP, username) pairs -> only unlocked records may be evicted.
        for idx in 0..20_000usize {
            let user = format!("FloodUnlocked{idx}");
            let ip = format!(
                "10.{}.{}.{}",
                (idx >> 16) & 0xff,
                (idx >> 8) & 0xff,
                idx & 0xff
            );
            let _ = tracker.record_failure(&user, &ip, 5, 300);
        }
        assert!(
            tracker
                .check_lockout("TargetAccount", "198.51.100.1")
                .is_some(),
            "active pair lockout must survive 20,000 unlocked flood entries"
        );
        assert!(
            tracker
                .check_lockout("TargetAccount", "::ffff:198.51.100.1")
                .is_some(),
            "active canonical pair lockout must survive 20,000 unlocked flood entries"
        );
        assert!(
            tracker.check_lockout("AnyFreshUser", "198.51.100.2").is_some(),
            "active IP lockout must survive 20,000 unlocked flood entries"
        );
        assert!(
            tracker.len() <= MAX_FAILURE_ENTRIES,
            "tracker length {} must stay <= MAX_FAILURE_ENTRIES ({})",
            tracker.len(),
            MAX_FAILURE_ENTRIES
        );

        // Also verify saturation with active lockouts refuses new records instead of evicting
        // existing active `pair:` or `ip:` lockouts.
        for idx in 0..20_000usize {
            let user = format!("FloodLocked{idx}");
            let ip = format!(
                "100.{}.{}.{}",
                (idx >> 16) & 0xff,
                (idx >> 8) & 0xff,
                idx & 0xff
            );
            let _ = tracker.record_failure(&user, &ip, 1, 300);
        }
        assert!(
            tracker
                .check_lockout("TargetAccount", "198.51.100.1")
                .is_some(),
            "active pair lockout must survive 20,000 locked-out flood entries"
        );
        assert!(
            tracker.check_lockout("AnyFreshUser", "198.51.100.2").is_some(),
            "active IP lockout must survive 20,000 locked-out flood entries"
        );
        assert!(tracker.len() <= MAX_FAILURE_ENTRIES);
    }

    #[test]
    fn crypto_worker_pool_executes_off_thread_enforces_queue_cap_and_shuts_down() {
        let pool = CryptoWorkerPool::with_size(1); // pool_size = 1, max_queue = 4
        let caller_tid = std::thread::current().id();

        // Before start(): executes inline synchronously.
        let inline_tid = Arc::new(Mutex::new(None));
        let inline_tid_c = Arc::clone(&inline_tid);
        pool.try_submit(move || {
            *inline_tid_c.lock() = Some(std::thread::current().id());
        })
        .expect("inline submit before start must succeed");
        assert_eq!(*inline_tid.lock(), Some(caller_tid));

        // Start pool: executes off-thread on `a05777mc-auth-crypto-*`.
        pool.start();
        let worker_info = Arc::new(Mutex::new(None));
        let worker_info_c = Arc::clone(&worker_info);
        pool.try_submit(move || {
            let cur = std::thread::current();
            *worker_info_c.lock() = Some((cur.id(), cur.name().unwrap_or("").to_string()));
        })
        .expect("async submit must succeed");
        pool.wait_idle();
        let (worker_tid, worker_name) = worker_info.lock().take().expect("worker job ran");
        assert_ne!(worker_tid, caller_tid);
        assert!(
            worker_name.starts_with("a05777mc-auth-crypto-"),
            "unexpected worker thread name: {worker_name}"
        );

        // Block the single worker thread so we can deterministically fill the 4-slot queue.
        let started_pair = Arc::new((Mutex::new(false), Condvar::new()));
        let release_pair = Arc::new((Mutex::new(false), Condvar::new()));
        let sp = Arc::clone(&started_pair);
        let rp = Arc::clone(&release_pair);
        pool.try_submit(move || {
            {
                let mut started = sp.0.lock();
                *started = true;
                sp.1.notify_all();
            }
            let mut released = rp.0.lock();
            while !*released {
                rp.1.wait(&mut released);
            }
        })
        .expect("blocking job submitted");

        {
            let mut started = started_pair.0.lock();
            while !*started {
                started_pair.1.wait(&mut started);
            }
        }

        // Fill all 4 bounded queue slots; the 5th must be rejected with Err(()).
        let completed = Arc::new(AtomicUsize::new(0));
        for _ in 0..4 {
            let c = Arc::clone(&completed);
            assert!(pool
                .try_submit(move || {
                    c.fetch_add(1, Ordering::AcqRel);
                })
                .is_ok());
        }
        assert!(
            pool.try_submit(|| {}).is_err(),
            "submitting past bounded queue capacity must fail immediately with Err(())"
        );

        // Release blocker and wait for all 4 queued jobs to complete.
        {
            let mut released = release_pair.0.lock();
            *released = true;
            release_pair.1.notify_all();
        }
        pool.wait_idle();
        assert_eq!(completed.load(Ordering::Acquire), 4);

        pool.shutdown();
        assert!(
            pool.try_submit(|| {}).is_err(),
            "submitting after shutdown must be rejected"
        );
    }
}
