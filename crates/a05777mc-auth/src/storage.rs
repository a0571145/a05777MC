//! Persistent JSON account storage (`data/auth.json`) with coalesced background flushing,
//! atomic temp-file replacement, Unix `0o600` permissions, and corrupt-file write protection.

use parking_lot::{Condvar, Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static AUTH_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Current on-disk JSON schema version for `data/auth.json`.
pub const STORAGE_SCHEMA_VERSION: u32 = 1;

/// Default maximum stored accounts before updates are configured from `AuthConfig`.
const DEFAULT_MAX_ACCOUNTS: usize = 100_000;

/// Short coalescing window for background `a05777mc-auth-io` disk flushes so registrations and
/// password changes reach disk promptly while batching concurrent bursts.
const FLUSH_COALESCE_INTERVAL: Duration = Duration::from_millis(500);

/// Retry interval when a background disk flush fails transiently while dirty state remains.
const FLUSH_RETRY_INTERVAL: Duration = Duration::from_secs(2);

/// Maximum bounded attempts when allocating unique `.tmp` or `.corrupt` file paths with
/// `create_new(true)`.
const MAX_UNIQUE_FILE_ATTEMPTS: usize = 16;

/// Use pretty-printed JSON up to this account count; switch to compact JSON above it for faster
/// serialization on large servers.
const PRETTY_JSON_ACCOUNT_THRESHOLD: usize = 2_000;

fn default_schema_version() -> u32 {
    STORAGE_SCHEMA_VERSION
}

/// Persisted account record stored in `data/auth.json`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthAccount {
    /// Exact-case registered Minecraft username.
    pub username: String,
    /// Encoded PBKDF2-HMAC-SHA256 password hash string.
    pub password_hash: String,
    /// IP address used when registering this account.
    pub registered_ip: String,
    /// Most recent IP address that successfully logged in.
    pub last_ip: String,
    /// UNIX timestamp (seconds) when the account was registered.
    pub registered_at_unix: u64,
    /// UNIX timestamp (seconds) of the most recent successful login (`0` if never logged in).
    pub last_login_at_unix: u64,
    /// UNIX timestamp (seconds) after which the saved same-IP session expires (`0` = none).
    #[serde(default)]
    pub session_expires_at_unix: u64,
    /// IP address bound to the active auto-login session, if any.
    #[serde(default)]
    pub session_ip: Option<String>,
}

impl fmt::Debug for AuthAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthAccount")
            .field("username", &self.username)
            .field("password_hash", &"<redacted>")
            .field("registered_ip", &self.registered_ip)
            .field("last_ip", &self.last_ip)
            .field("registered_at_unix", &self.registered_at_unix)
            .field("last_login_at_unix", &self.last_login_at_unix)
            .field("session_expires_at_unix", &self.session_expires_at_unix)
            .field("session_ip", &self.session_ip)
            .finish()
    }
}

/// On-disk JSON representation of `data/auth.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthStorageFile {
    #[serde(default = "default_schema_version")]
    pub version: u32,
    /// Map of lowercase username -> [`AuthAccount`].
    #[serde(default)]
    pub accounts: BTreeMap<String, AuthAccount>,
}

impl Default for AuthStorageFile {
    fn default() -> Self {
        Self {
            version: STORAGE_SCHEMA_VERSION,
            accounts: BTreeMap::new(),
        }
    }
}

/// Errors returned by [`AuthStorage::register_account`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegisterError {
    InvalidUsername,
    AlreadyExists { existing_username: String },
    IpLimitReached { limit: usize },
    CapacityReached { limit: usize },
    StorageLocked,
}

impl fmt::Display for RegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUsername => {
                write!(f, "username cannot be empty or whitespace")
            }
            Self::AlreadyExists { existing_username } => {
                write!(f, "account already exists as '{existing_username}'")
            }
            Self::IpLimitReached { limit } => {
                write!(f, "IP registration limit reached ({limit})")
            }
            Self::CapacityReached { limit } => {
                write!(f, "account storage capacity reached ({limit})")
            }
            Self::StorageLocked => {
                write!(f, "account storage is locked due to initial load failure")
            }
        }
    }
}

impl std::error::Error for RegisterError {}

#[derive(Default)]
struct FlushControl {
    pending: bool,
    shutdown: bool,
}

#[derive(Default)]
struct AccountsTable {
    accounts: HashMap<String, AuthAccount>,
    ip_counts: HashMap<String, usize>,
}

impl AccountsTable {
    fn clear(&mut self) {
        self.accounts.clear();
        self.ip_counts.clear();
    }

    fn increment_ip(&mut self, ip: &str) {
        if !ip.is_empty() {
            *self.ip_counts.entry(ip.to_string()).or_insert(0) += 1;
        }
    }

    fn decrement_ip(&mut self, ip: &str) {
        if ip.is_empty() {
            return;
        }
        if let Some(count) = self.ip_counts.get_mut(ip) {
            if *count <= 1 {
                self.ip_counts.remove(ip);
            } else {
                *count -= 1;
            }
        }
    }

    fn insert(&mut self, key: String, account: AuthAccount) {
        let new_ip = account.registered_ip.clone();
        if let Some(prev) = self.accounts.insert(key, account) {
            self.decrement_ip(&prev.registered_ip);
        }
        self.increment_ip(&new_ip);
    }

    fn remove(&mut self, key: &str) -> Option<AuthAccount> {
        let removed = self.accounts.remove(key)?;
        self.decrement_ip(&removed.registered_ip);
        Some(removed)
    }

    fn count_by_ip(&self, ip: &str) -> usize {
        if ip.is_empty() {
            return 0;
        }
        self.ip_counts.get(ip).copied().unwrap_or(0)
    }
}

struct AuthStorageInner {
    data_path: RwLock<PathBuf>,
    table: RwLock<AccountsTable>,
    max_accounts: AtomicUsize,
    save_lock: Mutex<()>,
    load_failed: AtomicBool,
    dirty: AtomicBool,
    write_version: AtomicU64,
    flushed_version: AtomicU64,
    worker_running: AtomicBool,
    flush_lock: Mutex<FlushControl>,
    flush_cv: Condvar,
}

impl AuthStorageInner {
    fn data_path(&self) -> PathBuf {
        self.data_path.read().clone()
    }

    fn snapshot(&self) -> AuthStorageFile {
        let table = self.table.read();
        AuthStorageFile {
            version: STORAGE_SCHEMA_VERSION,
            accounts: table
                .accounts
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    }

    fn request_async_flush(&self) {
        if self.worker_running.load(Ordering::Acquire) {
            let mut ctrl = self.flush_lock.lock();
            ctrl.pending = true;
            self.flush_cv.notify_one();
        } else {
            self.flush_if_dirty();
        }
    }

    fn mark_dirty_and_schedule(&self) {
        self.write_version.fetch_add(1, Ordering::AcqRel);
        self.dirty.store(true, Ordering::Release);
        self.request_async_flush();
    }

    fn flush_if_dirty(&self) -> bool {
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

    fn save_to_disk_locked(&self) -> bool {
        if self.load_failed.load(Ordering::Acquire) {
            tracing::error!(
                path = %self.data_path().display(),
                "Refusing to write auth.json: initial load failure write-protection is active; repair or remove the corrupt file first"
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
                        "Failed to create auth data directory"
                    );
                    return false;
                }
            }
        }

        let snapshot = self.snapshot();
        let serialized = if snapshot.accounts.len() <= PRETTY_JSON_ACCOUNT_THRESHOLD {
            serde_json::to_vec_pretty(&snapshot)
        } else {
            serde_json::to_vec(&snapshot)
        };
        let json_bytes = match serialized {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!(error = %err, "Failed to serialize auth.json");
                return false;
            }
        };

        let (tmp_path, mut file) = match create_unique_temp_file(&path) {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "Failed to create temporary file for auth.json"
                );
                return false;
            }
        };

        let write_and_rename = (|| -> std::io::Result<()> {
            file.write_all(&json_bytes)?;
            file.sync_all()?;
            drop(file);
            rename_replacing(&tmp_path, &path)?;
            Ok(())
        })();

        if let Err(err) = write_and_rename {
            let _ = std::fs::remove_file(&tmp_path);
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "Failed to save auth.json"
            );
            return false;
        }

        sync_parent_dir(&path);
        true
    }
}

/// Thread-safe in-memory account database backed by atomic JSON persistence and a coalescing
/// `a05777mc-auth-io` background worker thread.
///
/// The background thread holds `Arc<AuthStorageInner>` rather than `Arc<AuthStorage>` so dropping
/// the outer handle cleanly runs [`Drop`], flushes any pending changes to disk, and joins the
/// worker thread with no reference cycle.
pub struct AuthStorage {
    inner: Arc<AuthStorageInner>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for AuthStorage {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl AuthStorage {
    /// Creates a new [`AuthStorage`] targeting `data_path`.
    pub fn new(data_path: PathBuf) -> Self {
        Self {
            inner: Arc::new(AuthStorageInner {
                data_path: RwLock::new(data_path),
                table: RwLock::new(AccountsTable::default()),
                max_accounts: AtomicUsize::new(DEFAULT_MAX_ACCOUNTS),
                save_lock: Mutex::new(()),
                load_failed: AtomicBool::new(false),
                dirty: AtomicBool::new(false),
                write_version: AtomicU64::new(0),
                flushed_version: AtomicU64::new(0),
                worker_running: AtomicBool::new(false),
                flush_lock: Mutex::new(FlushControl::default()),
                flush_cv: Condvar::new(),
            }),
            worker: Mutex::new(None),
        }
    }

    /// Updates the maximum number of accounts that may be registered.
    pub fn set_max_accounts(&self, max: usize) {
        self.inner.max_accounts.store(max, Ordering::Release);
    }

    /// Updates the persistence path (typically before [`Self::load_or_create_dir`]).
    pub fn set_data_path(&self, path: PathBuf) {
        *self.inner.data_path.write() = path;
    }

    /// Returns the currently configured persistence path.
    pub fn data_path(&self) -> PathBuf {
        self.inner.data_path()
    }

    /// Returns `true` if initial loading failed and write protection is active.
    pub fn is_load_failed(&self) -> bool {
        self.inner.load_failed.load(Ordering::Acquire)
    }

    /// Returns the number of registered accounts currently in memory.
    pub fn account_count(&self) -> usize {
        self.inner.table.read().accounts.len()
    }

    /// Returns a deterministic snapshot suitable for JSON serialization or inspection.
    pub fn snapshot(&self) -> AuthStorageFile {
        self.inner.snapshot()
    }

    /// Ensures the parent directory exists and loads `auth.json` if present.
    ///
    /// - Missing file: starts cleanly with zero accounts (`load_failed = false`).
    /// - Corrupt UTF-8 / invalid JSON / unsupported schema version / mismatched or duplicate
    ///   case-only account keys: preserves the original file, writes a `0o600` backup copy
    ///   (`auth.json.corrupt.<ts>`), and sets `load_failed = true` so existing user accounts are
    ///   never overwritten.
    /// - I/O read error: sets `load_failed = true` to prevent data loss.
    pub fn load_or_create_dir(&self) {
        let path = self.data_path();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(err) = std::fs::create_dir_all(parent) {
                    tracing::warn!(
                        path = %parent.display(),
                        error = %err,
                        "Failed to create auth data directory"
                    );
                }
            }
        }

        match std::fs::read(&path) {
            Ok(raw_bytes) => match parse_and_validate_storage_file(&raw_bytes) {
                Ok(loaded_table) => {
                    *self.inner.table.write() = loaded_table;
                    self.inner.load_failed.store(false, Ordering::Release);
                    self.inner.dirty.store(false, Ordering::Release);
                }
                Err(parse_err) => {
                    self.inner.table.write().clear();
                    self.inner.load_failed.store(true, Ordering::Release);
                    self.inner.dirty.store(false, Ordering::Release);
                    match backup_corrupt_file(&path, &raw_bytes) {
                        Ok(backup_path) => {
                            tracing::error!(
                                path = %path.display(),
                                backup = %backup_path.display(),
                                error = %parse_err,
                                "Failed to load auth.json; backed up corrupt file and enabled write protection to prevent overwriting existing accounts"
                            );
                        }
                        Err(backup_err) => {
                            tracing::error!(
                                path = %path.display(),
                                parse_error = %parse_err,
                                backup_error = %backup_err,
                                "auth.json is corrupt and backup failed; enabled write protection to prevent overwriting the original file"
                            );
                        }
                    }
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.inner.table.write().clear();
                self.inner.load_failed.store(false, Ordering::Release);
                self.inner.dirty.store(false, Ordering::Release);
            }
            Err(err) => {
                self.inner.table.write().clear();
                self.inner.load_failed.store(true, Ordering::Release);
                self.inner.dirty.store(false, Ordering::Release);
                tracing::error!(
                    path = %path.display(),
                    error = %err,
                    "I/O error reading auth.json; enabled write protection"
                );
            }
        }
    }

    /// Spawns the coalescing background `a05777mc-auth-io` flusher thread if not already running.
    pub fn start_worker(&self) {
        let mut guard = self.worker.lock();
        if guard.is_some() {
            return;
        }
        {
            let mut ctrl = self.inner.flush_lock.lock();
            ctrl.shutdown = false;
            ctrl.pending = self.inner.dirty.load(Ordering::Acquire);
        }
        let storage = Arc::clone(&self.inner);
        match std::thread::Builder::new()
            .name("a05777mc-auth-io".to_string())
            .spawn(move || {
                let mut last_flush: Option<Instant> = None;
                let mut retry_pending = false;
                loop {
                    let should_exit = {
                        let mut ctrl = storage.flush_lock.lock();
                        while !ctrl.shutdown && !ctrl.pending {
                            if retry_pending
                                && !storage.load_failed.load(Ordering::Acquire)
                                && storage.dirty.load(Ordering::Acquire)
                            {
                                let wait_res =
                                    storage.flush_cv.wait_for(&mut ctrl, FLUSH_RETRY_INTERVAL);
                                if wait_res.timed_out() {
                                    break;
                                }
                            } else {
                                storage.flush_cv.wait(&mut ctrl);
                            }
                        }
                        if !ctrl.shutdown && ctrl.pending {
                            let wait_dur = match last_flush {
                                Some(prev) => {
                                    FLUSH_COALESCE_INTERVAL.saturating_sub(prev.elapsed())
                                }
                                None => FLUSH_COALESCE_INTERVAL,
                            };
                            if !wait_dur.is_zero() {
                                let deadline = Instant::now() + wait_dur;
                                while !ctrl.shutdown {
                                    let now = Instant::now();
                                    if now >= deadline {
                                        break;
                                    }
                                    storage.flush_cv.wait_for(&mut ctrl, deadline - now);
                                }
                            }
                        }
                        let exit = ctrl.shutdown;
                        ctrl.pending = false;
                        exit
                    };
                    if storage.flush_if_dirty() {
                        last_flush = Some(Instant::now());
                        retry_pending = false;
                    } else {
                        retry_pending = !storage.load_failed.load(Ordering::Acquire)
                            && storage.dirty.load(Ordering::Acquire);
                    }
                    if should_exit {
                        break;
                    }
                }
            }) {
            Ok(handle) => {
                self.inner.worker_running.store(true, Ordering::Release);
                *guard = Some(handle);
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "Failed to spawn auth storage background flush thread; falling back to synchronous flushes"
                );
            }
        }
    }

    /// Stops the background flush thread and synchronously flushes any pending dirty state.
    pub fn shutdown(&self) {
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
        self.inner.flush_if_dirty();
    }

    /// Immediately flushes any pending dirty state to disk. Returns `true` if a write succeeded.
    pub fn flush_now(&self) -> bool {
        self.inner.flush_if_dirty()
    }

    /// Looks up an account by username (case-insensitive).
    pub fn get_account(&self, username: &str) -> Option<AuthAccount> {
        let key = normalize_key(username)?;
        self.inner.table.read().accounts.get(&key).cloned()
    }

    /// Returns `true` if `username` is registered (case-insensitive).
    pub fn is_registered(&self, username: &str) -> bool {
        let Some(key) = normalize_key(username) else {
            return false;
        };
        self.inner.table.read().accounts.contains_key(&key)
    }

    /// If an account exists with the same lowercase username but different exact capitalization,
    /// returns `Some(existing_exact_username)`.
    pub fn exact_case_conflict(&self, username: &str) -> Option<String> {
        let key = normalize_key(username)?;
        let table = self.inner.table.read();
        let existing = table.accounts.get(&key)?;
        if existing.username != username {
            Some(existing.username.clone())
        } else {
            None
        }
    }

    /// Counts registered accounts whose `registered_ip` matches `ip` in O(1) (`0` if `ip` is empty).
    pub fn count_accounts_by_ip(&self, ip: &str) -> usize {
        self.inner.table.read().count_by_ip(ip)
    }

    /// Atomically verifies write protection, duplicate registration, per-IP account cap, and global
    /// storage cap, then inserts the new account and schedules persistence.
    pub fn register_account(
        &self,
        username: &str,
        password_hash: String,
        ip: &str,
        max_per_ip: usize,
        session_ttl_secs: u64,
        now_unix: u64,
    ) -> Result<AuthAccount, RegisterError> {
        let trimmed = username.trim();
        let Some(key) = normalize_key(trimmed) else {
            return Err(RegisterError::InvalidUsername);
        };
        let account = {
            let mut table = self.inner.table.write();

            if self.inner.load_failed.load(Ordering::Acquire) {
                return Err(RegisterError::StorageLocked);
            }

            if let Some(existing) = table.accounts.get(&key) {
                return Err(RegisterError::AlreadyExists {
                    existing_username: existing.username.clone(),
                });
            }

            if max_per_ip > 0 && !ip.is_empty() && table.count_by_ip(ip) >= max_per_ip {
                return Err(RegisterError::IpLimitReached { limit: max_per_ip });
            }

            let max_accounts = self.inner.max_accounts.load(Ordering::Acquire);
            if table.accounts.len() >= max_accounts {
                return Err(RegisterError::CapacityReached {
                    limit: max_accounts,
                });
            }

            let (session_ip, session_expires_at_unix) = if session_ttl_secs > 0 && !ip.is_empty() {
                (
                    Some(ip.to_string()),
                    now_unix.saturating_add(session_ttl_secs),
                )
            } else {
                (None, 0)
            };

            let account = AuthAccount {
                username: trimmed.to_string(),
                password_hash,
                registered_ip: ip.to_string(),
                last_ip: ip.to_string(),
                registered_at_unix: now_unix,
                last_login_at_unix: if session_ttl_secs > 0 { now_unix } else { 0 },
                session_expires_at_unix,
                session_ip,
            };
            table.insert(key, account.clone());
            account
        };

        self.inner.mark_dirty_and_schedule();
        Ok(account)
    }

    /// Records a successful login for `username`, updating `last_ip`, `last_login_at_unix`,
    /// optional upgraded `password_hash`, and session state, then schedules persistence.
    ///
    /// When `expected_password_hash` is `Some(expected)`, the update only succeeds if the stored
    /// `password_hash` still matches `expected` atomically under the write lock, preventing
    /// TOCTOU races if an account was modified or deleted during password verification.
    pub fn record_login(
        &self,
        username: &str,
        ip: &str,
        expected_password_hash: Option<&str>,
        new_password_hash: Option<String>,
        session_ttl_secs: u64,
        now_unix: u64,
    ) -> Option<AuthAccount> {
        if self.is_load_failed() {
            return None;
        }
        let key = normalize_key(username)?;
        let updated = {
            let mut table = self.inner.table.write();
            let account = table.accounts.get_mut(&key)?;
            if let Some(expected) = expected_password_hash {
                if account.password_hash != expected {
                    return None;
                }
            }
            account.last_ip = ip.to_string();
            account.last_login_at_unix = now_unix;
            if let Some(hash) = new_password_hash {
                account.password_hash = hash;
            }
            if session_ttl_secs > 0 && !ip.is_empty() {
                account.session_ip = Some(ip.to_string());
                account.session_expires_at_unix = now_unix.saturating_add(session_ttl_secs);
            } else {
                account.session_ip = None;
                account.session_expires_at_unix = 0;
            }
            account.clone()
        };
        self.inner.mark_dirty_and_schedule();
        Some(updated)
    }

    /// Returns `true` iff `username` has a saved session bound to `ip` that has not expired at
    /// `now_unix`.
    pub fn can_resume_session(&self, username: &str, ip: &str, now_unix: u64) -> bool {
        if ip.is_empty() {
            return false;
        }
        let Some(key) = normalize_key(username) else {
            return false;
        };
        let table = self.inner.table.read();
        table.accounts.get(&key).is_some_and(|acct| {
            acct.session_ip.as_deref() == Some(ip) && now_unix < acct.session_expires_at_unix
        })
    }

    /// Clears any active session for `username` and schedules persistence. Returns `true` if the
    /// account exists.
    pub fn clear_session(&self, username: &str) -> bool {
        if self.is_load_failed() {
            return false;
        }
        let Some(key) = normalize_key(username) else {
            return false;
        };
        let (found, changed) = {
            let mut table = self.inner.table.write();
            match table.accounts.get_mut(&key) {
                Some(account) => {
                    let changed =
                        account.session_ip.is_some() || account.session_expires_at_unix != 0;
                    account.session_ip = None;
                    account.session_expires_at_unix = 0;
                    (true, changed)
                }
                None => (false, false),
            }
        };
        if changed {
            self.inner.mark_dirty_and_schedule();
        }
        found
    }

    /// Replaces the password hash for `username`, optionally clearing its saved session, and
    /// schedules persistence. Returns `true` if the account exists.
    pub fn update_password(&self, username: &str, new_hash: String, clear_session: bool) -> bool {
        self.update_password_inner(username, None, new_hash, clear_session)
    }

    /// Atomically replaces the password hash for `username` only if the current stored hash still
    /// matches `expected_password_hash`, preventing TOCTOU races across concurrent admin resets.
    pub fn update_password_if_hash_matches(
        &self,
        username: &str,
        expected_password_hash: &str,
        new_hash: String,
        clear_session: bool,
    ) -> bool {
        self.update_password_inner(
            username,
            Some(expected_password_hash),
            new_hash,
            clear_session,
        )
    }

    fn update_password_inner(
        &self,
        username: &str,
        expected_password_hash: Option<&str>,
        new_hash: String,
        clear_session: bool,
    ) -> bool {
        if self.is_load_failed() {
            return false;
        }
        let Some(key) = normalize_key(username) else {
            return false;
        };
        let updated = {
            let mut table = self.inner.table.write();
            match table.accounts.get_mut(&key) {
                Some(account) => {
                    if let Some(expected) = expected_password_hash {
                        if account.password_hash != expected {
                            return false;
                        }
                    }
                    account.password_hash = new_hash;
                    if clear_session {
                        account.session_ip = None;
                        account.session_expires_at_unix = 0;
                    }
                    true
                }
                None => false,
            }
        };
        if updated {
            self.inner.mark_dirty_and_schedule();
        }
        updated
    }

    /// Removes the account for `username` and schedules persistence.
    pub fn unregister_account(&self, username: &str) -> Option<AuthAccount> {
        if self.is_load_failed() {
            return None;
        }
        let key = normalize_key(username)?;
        let removed = self.inner.table.write().remove(&key);
        if removed.is_some() {
            self.inner.mark_dirty_and_schedule();
        }
        removed
    }

    /// Atomically removes the account for `username` only if its stored password hash still
    /// matches `expected_password_hash`.
    pub fn unregister_account_if_hash_matches(
        &self,
        username: &str,
        expected_password_hash: &str,
    ) -> Option<AuthAccount> {
        if self.is_load_failed() {
            return None;
        }
        let key = normalize_key(username)?;
        let removed = {
            let mut table = self.inner.table.write();
            if table
                .accounts
                .get(&key)
                .is_none_or(|acct| acct.password_hash != expected_password_hash)
            {
                return None;
            }
            table.remove(&key)
        };
        if removed.is_some() {
            self.inner.mark_dirty_and_schedule();
        }
        removed
    }

    /// Returns the current UNIX timestamp in seconds.
    pub fn unix_now_secs() -> u64 {
        unix_now_secs()
    }
}

fn parse_and_validate_storage_file(raw_bytes: &[u8]) -> Result<AccountsTable, String> {
    let raw = std::str::from_utf8(raw_bytes).map_err(|err| format!("invalid UTF-8: {err}"))?;
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let file: AuthStorageFile =
        serde_json::from_str(stripped).map_err(|err| format!("JSON parse error: {err}"))?;

    if file.version == 0 || file.version > STORAGE_SCHEMA_VERSION {
        return Err(format!(
            "unsupported auth.json schema version {} (supported: 1..={STORAGE_SCHEMA_VERSION})",
            file.version
        ));
    }

    let mut loaded = AccountsTable::default();
    for (key, mut account) in file.accounts {
        let exact_name = account.username.trim().to_string();
        if exact_name.is_empty() || account.password_hash.trim().is_empty() {
            tracing::warn!(
                key = %key,
                "Skipping incomplete account entry with empty username or password hash in auth.json"
            );
            continue;
        }
        let lower = exact_name.to_ascii_lowercase();
        let key_lower = key.trim().to_ascii_lowercase();
        if key_lower != lower {
            return Err(format!(
                "mismatched account key '{key}' for username '{exact_name}'"
            ));
        }
        if loaded.accounts.contains_key(&lower) {
            return Err(format!(
                "duplicate case-insensitive account entry for '{lower}'"
            ));
        }
        if !crate::crypto::is_valid_hash_format(&account.password_hash) {
            tracing::warn!(
                username = %exact_name,
                "Loaded account with unrecognized password hash format"
            );
        }
        account.username = exact_name;
        loaded.insert(lower, account);
    }

    Ok(loaded)
}

fn normalize_key(username: &str) -> Option<String> {
    let trimmed = username.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_ascii_lowercase())
    }
}

#[cfg(unix)]
fn create_secure_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

#[cfg(not(unix))]
fn create_secure_file(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

fn create_unique_temp_file(path: &Path) -> std::io::Result<(PathBuf, std::fs::File)> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("auth.json");
    let pid = std::process::id();
    let mut last_err = None;
    for _ in 0..MAX_UNIQUE_FILE_ATTEMPTS {
        let seq = AUTH_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = path.with_file_name(format!("{file_name}.tmp.{pid}.{seq}"));
        match create_secure_file(&tmp_path) {
            Ok(file) => return Ok((tmp_path, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = Some(err);
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "exhausted unique temp file attempts",
        )
    }))
}

fn rename_replacing(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        for attempt in 0..4 {
            match std::fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(err)
                    if err.kind() == std::io::ErrorKind::PermissionDenied && attempt < 3 =>
                {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(err) => return Err(err),
            }
        }
        unreachable!("loop returns on final attempt")
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(from, to)
    }
}

fn sync_parent_dir(path: &Path) {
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
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn backup_corrupt_file(path: &Path, raw_bytes: &[u8]) -> std::io::Result<PathBuf> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("auth.json");

    let mut last_err = None;
    let mut created = None;
    for attempt in 0..MAX_UNIQUE_FILE_ATTEMPTS {
        let backup = if attempt == 0 {
            path.with_file_name(format!("{file_name}.corrupt.{ts}"))
        } else {
            let seq = AUTH_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            path.with_file_name(format!("{file_name}.corrupt.{ts}.{seq}"))
        };
        match create_secure_file(&backup) {
            Ok(file) => {
                created = Some((backup, file));
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = Some(err);
            }
            Err(err) => return Err(err),
        }
    }

    let (backup, mut file) = created.ok_or_else(|| {
        last_err.unwrap_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "exhausted unique corrupt backup file attempts",
            )
        })
    })?;

    if let Err(err) = (|| -> std::io::Result<()> {
        file.write_all(raw_bytes)?;
        file.sync_all()?;
        Ok(())
    })() {
        drop(file);
        let _ = std::fs::remove_file(&backup);
        return Err(err);
    }

    drop(file);
    sync_parent_dir(&backup);
    Ok(backup)
}

/// Returns the current UNIX timestamp in seconds.
pub fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_save_reload_and_drop_flush_without_arc_cycle() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("nested").join("auth.json");

        let storage = Arc::new(AuthStorage::new(data_path.clone()));
        storage.load_or_create_dir();
        assert!(!storage.is_load_failed());
        assert_eq!(storage.account_count(), 0);
        storage.start_worker();

        // Worker holds Arc<AuthStorageInner>, never Arc<AuthStorage>, preventing cycles.
        assert_eq!(Arc::strong_count(&storage), 1);
        assert_eq!(Arc::strong_count(&storage.inner), 2);
        let weak_outer = Arc::downgrade(&storage);
        let weak_inner = Arc::downgrade(&storage.inner);

        let acct = storage
            .register_account(
                "Steve",
                "$pbkdf2-sha256$i=1000$salt$hash".to_string(),
                "127.0.0.1",
                3,
                600,
                1_700_000_000,
            )
            .unwrap();
        assert_eq!(acct.username, "Steve");
        assert_eq!(acct.session_ip.as_deref(), Some("127.0.0.1"));
        assert_eq!(acct.session_expires_at_unix, 1_700_000_600);
        assert_eq!(storage.account_count(), 1);
        assert!(storage.is_registered("steve"));

        // Drop without manually calling shutdown(); Drop must flush and join promptly.
        let started = Instant::now();
        drop(storage);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(weak_outer.upgrade().is_none());
        assert!(weak_inner.upgrade().is_none());

        // Reload in a fresh instance and verify all persisted fields match.
        let reloaded = AuthStorage::new(data_path.clone());
        reloaded.load_or_create_dir();
        assert!(!reloaded.is_load_failed());
        assert_eq!(reloaded.account_count(), 1);
        let fetched = reloaded.get_account("STEVE").expect("account must reload");
        assert_eq!(fetched, acct);
    }

    #[test]
    fn background_worker_auto_flushes_coalesced_writes_and_set_data_path_works() {
        let dir = tempfile::tempdir().unwrap();
        let initial_path = dir.path().join("initial.json");
        let switched_path = dir.path().join("switched.json");

        let storage = AuthStorage::new(initial_path);
        storage.set_data_path(switched_path.clone());
        assert_eq!(storage.data_path(), switched_path);
        storage.load_or_create_dir();
        storage.start_worker();

        storage
            .register_account("AutoFlushUser", "hash1".to_string(), "127.0.0.1", 3, 600, 100)
            .unwrap();
        storage
            .record_login("AutoFlushUser", "127.0.0.2", None, None, 600, 200)
            .unwrap();

        // Wait up to 2s for the 500ms coalescing worker to flush automatically without flush_now().
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !switched_path.is_file() {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            switched_path.is_file(),
            "background worker should coalesce and flush within 2s"
        );

        let raw = std::fs::read_to_string(&switched_path).unwrap();
        let persisted: AuthStorageFile = serde_json::from_str(&raw).unwrap();
        assert_eq!(persisted.version, STORAGE_SCHEMA_VERSION);
        assert_eq!(
            persisted.accounts["autoflushuser"].last_ip,
            "127.0.0.2"
        );
        storage.shutdown();
    }

    #[test]
    fn corrupt_json_creates_backup_and_enforces_write_protection() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("auth.json");
        let corrupt_payload = "{ not valid json !!!";
        std::fs::write(&data_path, corrupt_payload).unwrap();

        let storage = AuthStorage::new(data_path.clone());
        storage.load_or_create_dir();
        assert!(storage.is_load_failed());
        assert_eq!(storage.account_count(), 0);

        // Corrupt backup file must exist with exact original bytes.
        let backups: Vec<PathBuf> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("auth.json.corrupt."))
            })
            .collect();
        assert_eq!(backups.len(), 1, "expected exactly one corrupt backup file");
        assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), corrupt_payload);

        // Registration and disk flushes must be refused to protect the original file.
        let err = storage
            .register_account("Alice", "hash".to_string(), "10.0.0.1", 3, 600, 100)
            .unwrap_err();
        assert_eq!(err, RegisterError::StorageLocked);

        storage.inner.dirty.store(true, Ordering::Release);
        assert!(!storage.flush_now());
        assert_eq!(
            std::fs::read_to_string(&data_path).unwrap(),
            corrupt_payload,
            "original corrupt auth.json must not be overwritten"
        );
    }

    #[test]
    fn exact_case_conflict_and_duplicate_registration_detection() {
        let dir = tempfile::tempdir().unwrap();
        let storage = AuthStorage::new(dir.path().join("auth.json"));
        storage.load_or_create_dir();

        storage
            .register_account("Steve", "h1".to_string(), "1.2.3.4", 3, 0, 1000)
            .unwrap();

        assert_eq!(storage.exact_case_conflict("Steve"), None);
        assert_eq!(
            storage.exact_case_conflict("steve"),
            Some("Steve".to_string())
        );
        assert_eq!(
            storage.exact_case_conflict("STEVE"),
            Some("Steve".to_string())
        );
        assert_eq!(storage.exact_case_conflict("Alex"), None);

        let dup = storage
            .register_account("steve", "h2".to_string(), "5.6.7.8", 3, 0, 1001)
            .unwrap_err();
        assert_eq!(
            dup,
            RegisterError::AlreadyExists {
                existing_username: "Steve".to_string()
            }
        );
    }

    #[test]
    fn ip_registration_limit_and_global_capacity_cap() {
        let dir = tempfile::tempdir().unwrap();
        let storage = AuthStorage::new(dir.path().join("auth.json"));
        storage.load_or_create_dir();

        // Limit = 2 per IP.
        storage
            .register_account("Acc1", "h".to_string(), "192.168.1.10", 2, 0, 100)
            .unwrap();
        storage
            .register_account("Acc2", "h".to_string(), "192.168.1.10", 2, 0, 101)
            .unwrap();
        assert_eq!(storage.count_accounts_by_ip("192.168.1.10"), 2);

        assert_eq!(
            storage.register_account("Acc3", "h".to_string(), "192.168.1.10", 2, 0, 102),
            Err(RegisterError::IpLimitReached { limit: 2 })
        );

        // max_per_ip = 0 means unlimited.
        storage
            .register_account("Acc3", "h".to_string(), "192.168.1.10", 0, 0, 103)
            .unwrap();
        assert_eq!(storage.count_accounts_by_ip("192.168.1.10"), 3);

        // Global account capacity enforcement.
        storage.set_max_accounts(3);
        assert_eq!(
            storage.register_account("Acc4", "h".to_string(), "192.168.1.99", 0, 0, 104),
            Err(RegisterError::CapacityReached { limit: 3 })
        );
    }

    #[test]
    fn session_resume_expiry_ip_mismatch_password_update_and_unregister() {
        let dir = tempfile::tempdir().unwrap();
        let storage = AuthStorage::new(dir.path().join("auth.json"));
        storage.load_or_create_dir();

        storage
            .register_account("Alex", "hash_v1".to_string(), "10.0.0.5", 3, 600, 1_000)
            .unwrap();

        // Valid within TTL and matching IP.
        assert!(storage.can_resume_session("Alex", "10.0.0.5", 1_000));
        assert!(storage.can_resume_session("alex", "10.0.0.5", 1_599));
        // Expired at boundary.
        assert!(!storage.can_resume_session("Alex", "10.0.0.5", 1_600));
        // Wrong IP.
        assert!(!storage.can_resume_session("Alex", "10.0.0.6", 1_200));

        // Login refreshes IP, timestamp, optional rehash, and session expiry.
        let logged = storage
            .record_login(
                "Alex",
                "10.0.0.9",
                Some("hash_v1"),
                Some("hash_v2".to_string()),
                300,
                2_000,
            )
            .unwrap();
        assert_eq!(logged.password_hash, "hash_v2");
        assert_eq!(logged.last_ip, "10.0.0.9");
        assert_eq!(logged.last_login_at_unix, 2_000);
        assert!(storage.can_resume_session("Alex", "10.0.0.9", 2_299));
        assert!(!storage.can_resume_session("Alex", "10.0.0.5", 2_050));

        // Logout invalidates session.
        assert!(storage.clear_session("Alex"));
        assert!(!storage.can_resume_session("Alex", "10.0.0.9", 2_050));
        assert!(!storage.clear_session("UnknownUser"));

        // Password update with session clearing.
        storage
            .record_login("Alex", "10.0.0.9", Some("hash_v2"), None, 300, 3_000)
            .unwrap();
        assert!(storage.can_resume_session("Alex", "10.0.0.9", 3_100));
        assert!(storage.update_password("Alex", "hash_v3".to_string(), true));
        assert_eq!(
            storage.get_account("Alex").unwrap().password_hash,
            "hash_v3"
        );
        assert!(!storage.can_resume_session("Alex", "10.0.0.9", 3_100));

        // Unregister removes the account completely.
        let removed = storage.unregister_account("ALEX").unwrap();
        assert_eq!(removed.username, "Alex");
        assert!(!storage.is_registered("Alex"));
        assert_eq!(storage.account_count(), 0);
        assert_eq!(storage.unregister_account("Alex"), None);
    }

    #[cfg(unix)]
    #[test]
    fn unix_auth_json_and_corrupt_backup_have_0600_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("auth.json");
        let storage = AuthStorage::new(data_path.clone());
        storage.load_or_create_dir();
        storage
            .register_account("SecureUser", "hash".to_string(), "127.0.0.1", 3, 600, 500)
            .unwrap();
        storage.flush_now();

        let mode = std::fs::metadata(&data_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "auth.json must have mode 0600, got {mode:o}");

        // Also check corrupt backup file gets 0o600 permissions.
        let corrupt_path = dir.path().join("corrupt_auth.json");
        std::fs::write(&corrupt_path, "corrupted").unwrap();
        let bad_storage = AuthStorage::new(corrupt_path);
        bad_storage.load_or_create_dir();
        let backup = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("corrupt_auth.json.corrupt."))
            })
            .expect("corrupt backup must be created");
        let backup_mode = std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            backup_mode, 0o600,
            "corrupt backup must have mode 0600, got {backup_mode:o}"
        );
    }

    #[test]
    fn loads_utf8_bom_auth_json_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("auth.json");
        let json = serde_json::to_string_pretty(&AuthStorageFile {
            version: STORAGE_SCHEMA_VERSION,
            accounts: BTreeMap::from([(
                "bomuser".to_string(),
                AuthAccount {
                    username: "BomUser".to_string(),
                    password_hash: "$pbkdf2-sha256$i=1000$salt$hash".to_string(),
                    registered_ip: "127.0.0.1".to_string(),
                    last_ip: "127.0.0.1".to_string(),
                    registered_at_unix: 100,
                    last_login_at_unix: 100,
                    session_expires_at_unix: 0,
                    session_ip: None,
                },
            )]),
        })
        .unwrap();
        let mut with_bom = Vec::from(b"\xEF\xBB\xBF".as_slice());
        with_bom.extend_from_slice(json.as_bytes());
        std::fs::write(&data_path, with_bom).unwrap();

        let storage = AuthStorage::new(data_path);
        storage.load_or_create_dir();
        assert!(!storage.is_load_failed());
        assert_eq!(storage.account_count(), 1);
        assert_eq!(
            storage.get_account("bomuser").unwrap().username,
            "BomUser"
        );
    }

    #[test]
    fn record_login_toctou_rejects_mismatched_expected_hash_and_empty_username() {
        let dir = tempfile::tempdir().unwrap();
        let storage = AuthStorage::new(dir.path().join("auth.json"));
        storage.load_or_create_dir();

        // Empty / whitespace usernames rejected cleanly.
        assert_eq!(
            storage.register_account("   ", "h".to_string(), "127.0.0.1", 3, 600, 100),
            Err(RegisterError::InvalidUsername)
        );
        assert_eq!(
            storage.register_account("", "h".to_string(), "127.0.0.1", 3, 600, 100),
            Err(RegisterError::InvalidUsername)
        );

        storage
            .register_account("RaceUser", "hash_old".to_string(), "10.0.0.1", 3, 0, 100)
            .unwrap();

        // Concurrent admin password reset happens during login PBKDF2 verification.
        assert!(storage.update_password("RaceUser", "hash_new".to_string(), true));

        // Login with stale expected_password_hash fails without overwriting hash_new or creating session.
        assert!(storage
            .record_login(
                "RaceUser",
                "10.0.0.2",
                Some("hash_old"),
                Some("hash_rehashed_old".to_string()),
                600,
                200,
            )
            .is_none());
        let acct = storage.get_account("RaceUser").unwrap();
        assert_eq!(acct.password_hash, "hash_new");
        assert_eq!(acct.last_ip, "10.0.0.1");
        assert!(acct.session_ip.is_none());

        // Concurrent account deletion also causes record_login to fail cleanly.
        assert!(storage.unregister_account("RaceUser").is_some());
        assert!(storage
            .record_login("RaceUser", "10.0.0.2", Some("hash_new"), None, 600, 300)
            .is_none());
    }

    #[test]
    fn unsupported_schema_version_triggers_load_failed_and_backup() {
        for bad_version in [0u32, 999u32] {
            let dir = tempfile::tempdir().unwrap();
            let data_path = dir.path().join("auth.json");
            let payload = format!(r#"{{"version":{bad_version},"accounts":{{}}}}"#);
            std::fs::write(&data_path, &payload).unwrap();

            let storage = AuthStorage::new(data_path.clone());
            storage.load_or_create_dir();
            assert!(
                storage.is_load_failed(),
                "schema version {bad_version} must trigger load_failed"
            );
            assert_eq!(storage.account_count(), 0);
            assert_eq!(
                storage.register_account("Alice", "h".to_string(), "1.1.1.1", 3, 600, 100),
                Err(RegisterError::StorageLocked)
            );

            let backups: Vec<PathBuf> = std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("auth.json.corrupt."))
                })
                .collect();
            assert_eq!(backups.len(), 1);
            assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), payload);
        }
    }

    #[test]
    fn key_mismatch_and_case_only_duplicates_trigger_load_failed_and_backup() {
        let valid_hash = crate::crypto::hash_password_with_iterations("StrongPass9!", 1_000).unwrap();

        // Case 1: Map key does not match account.username (case-insensitively).
        {
            let dir = tempfile::tempdir().unwrap();
            let data_path = dir.path().join("auth.json");
            let payload = serde_json::to_string_pretty(&AuthStorageFile {
                version: STORAGE_SCHEMA_VERSION,
                accounts: BTreeMap::from([(
                    "alice".to_string(),
                    AuthAccount {
                        username: "Bob".to_string(),
                        password_hash: valid_hash.clone(),
                        registered_ip: "10.0.0.1".to_string(),
                        last_ip: "10.0.0.1".to_string(),
                        registered_at_unix: 100,
                        last_login_at_unix: 100,
                        session_expires_at_unix: 0,
                        session_ip: None,
                    },
                )]),
            })
            .unwrap();
            std::fs::write(&data_path, &payload).unwrap();

            let storage = AuthStorage::new(data_path.clone());
            storage.load_or_create_dir();
            assert!(storage.is_load_failed());
            assert_eq!(storage.account_count(), 0);
            assert!(std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("auth.json.corrupt."))));
        }

        // Case 2: Case-only duplicate keys ("Steve" and "steve") must NOT silently overwrite.
        {
            let dir = tempfile::tempdir().unwrap();
            let data_path = dir.path().join("auth.json");
            let payload = serde_json::to_string_pretty(&AuthStorageFile {
                version: STORAGE_SCHEMA_VERSION,
                accounts: BTreeMap::from([
                    (
                        "Steve".to_string(),
                        AuthAccount {
                            username: "Steve".to_string(),
                            password_hash: valid_hash.clone(),
                            registered_ip: "10.0.0.1".to_string(),
                            last_ip: "10.0.0.1".to_string(),
                            registered_at_unix: 100,
                            last_login_at_unix: 100,
                            session_expires_at_unix: 0,
                            session_ip: None,
                        },
                    ),
                    (
                        "steve".to_string(),
                        AuthAccount {
                            username: "steve".to_string(),
                            password_hash: valid_hash,
                            registered_ip: "10.0.0.2".to_string(),
                            last_ip: "10.0.0.2".to_string(),
                            registered_at_unix: 200,
                            last_login_at_unix: 200,
                            session_expires_at_unix: 0,
                            session_ip: None,
                        },
                    ),
                ]),
            })
            .unwrap();
            std::fs::write(&data_path, &payload).unwrap();

            let storage = AuthStorage::new(data_path.clone());
            storage.load_or_create_dir();
            assert!(storage.is_load_failed());
            assert_eq!(storage.account_count(), 0);
            assert!(std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("auth.json.corrupt."))));
        }
    }

    #[test]
    fn ip_counts_index_tracks_register_unregister_and_reload_accurately() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("auth.json");
        let storage = AuthStorage::new(data_path.clone());
        storage.load_or_create_dir();

        assert_eq!(storage.count_accounts_by_ip(""), 0);
        assert_eq!(storage.count_accounts_by_ip("10.1.2.3"), 0);

        storage
            .register_account("UserA", "h1".to_string(), "10.1.2.3", 3, 600, 100)
            .unwrap();
        storage
            .register_account("UserB", "h2".to_string(), "10.1.2.3", 3, 600, 101)
            .unwrap();
        storage
            .register_account("UserC", "h3".to_string(), "10.9.9.9", 3, 600, 102)
            .unwrap();
        storage
            .register_account("NoIpUser", "h4".to_string(), "", 3, 0, 103)
            .unwrap();

        assert_eq!(storage.count_accounts_by_ip("10.1.2.3"), 2);
        assert_eq!(storage.count_accounts_by_ip("10.9.9.9"), 1);
        assert_eq!(storage.count_accounts_by_ip(""), 0);

        // Unregister via direct remove decrements index cleanly.
        assert!(storage.unregister_account("UserA").is_some());
        assert_eq!(storage.count_accounts_by_ip("10.1.2.3"), 1);

        // Unregister via conditional hash match decrements index cleanly (and removes zero entry).
        assert!(storage
            .unregister_account_if_hash_matches("UserB", "wrong")
            .is_none());
        assert_eq!(storage.count_accounts_by_ip("10.1.2.3"), 1);
        assert!(storage
            .unregister_account_if_hash_matches("UserB", "h2")
            .is_some());
        assert_eq!(storage.count_accounts_by_ip("10.1.2.3"), 0);

        // Flush and reload into a fresh AuthStorage: IP index must be rebuilt accurately.
        storage.flush_now();
        let reloaded = AuthStorage::new(data_path);
        reloaded.load_or_create_dir();
        assert!(!reloaded.is_load_failed());
        assert_eq!(reloaded.count_accounts_by_ip("10.1.2.3"), 0);
        assert_eq!(reloaded.count_accounts_by_ip("10.9.9.9"), 1);
        assert_eq!(reloaded.count_accounts_by_ip(""), 0);
    }

    #[test]
    fn auth_account_debug_redacts_password_hash() {
        let secret_hash = "$pbkdf2-sha256$i=120000$SUPERSECRETSALT1234567$SUPERSECRETKEYVALUE123456789012345678901234";
        let acct = AuthAccount {
            username: "Steve".to_string(),
            password_hash: secret_hash.to_string(),
            registered_ip: "127.0.0.1".to_string(),
            last_ip: "127.0.0.1".to_string(),
            registered_at_unix: 100,
            last_login_at_unix: 200,
            session_expires_at_unix: 0,
            session_ip: None,
        };
        let formatted = format!("{acct:?}");
        assert!(formatted.contains("Steve"));
        assert!(formatted.contains("<redacted>"));
        assert!(!formatted.contains("SUPERSECRETSALT"));
        assert!(!formatted.contains("SUPERSECRETKEYVALUE"));
    }

    #[test]
    fn register_account_sets_last_login_zero_when_session_ttl_zero() {
        let dir = tempfile::tempdir().unwrap();
        let storage = AuthStorage::new(dir.path().join("auth.json"));
        storage.load_or_create_dir();

        let admin_created = storage
            .register_account("AdminCreated", "h1".to_string(), "console", 0, 0, 1_700_000_000)
            .unwrap();
        assert_eq!(admin_created.registered_at_unix, 1_700_000_000);
        assert_eq!(admin_created.last_login_at_unix, 0);

        let self_created = storage
            .register_account("SelfCreated", "h2".to_string(), "10.0.0.5", 3, 600, 1_700_000_100)
            .unwrap();
        assert_eq!(self_created.registered_at_unix, 1_700_000_100);
        assert_eq!(self_created.last_login_at_unix, 1_700_000_100);

        let after_login = storage
            .record_login("AdminCreated", "10.0.0.9", Some("h1"), None, 600, 1_700_000_500)
            .unwrap();
        assert_eq!(after_login.last_login_at_unix, 1_700_000_500);
    }

    #[test]
    fn switches_to_compact_json_above_pretty_threshold() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("auth.json");
        let storage = AuthStorage::new(data_path.clone());
        storage.load_or_create_dir();

        // Single account -> pretty JSON (multi-line).
        storage
            .register_account("SingleUser", "h".to_string(), "10.0.0.1", 0, 600, 100)
            .unwrap();
        storage.flush_now();
        let small_raw = std::fs::read_to_string(&data_path).unwrap();
        assert!(small_raw.contains('\n'), "small auth.json should be pretty-printed");

        // Populate > PRETTY_JSON_ACCOUNT_THRESHOLD accounts directly and flush -> compact JSON.
        {
            let mut table = storage.inner.table.write();
            for i in 0..=PRETTY_JSON_ACCOUNT_THRESHOLD {
                let name = format!("Bulk{i}");
                let key = name.to_ascii_lowercase();
                table.insert(
                    key,
                    AuthAccount {
                        username: name,
                        password_hash: "h".to_string(),
                        registered_ip: "10.0.0.2".to_string(),
                        last_ip: "10.0.0.2".to_string(),
                        registered_at_unix: 100,
                        last_login_at_unix: 100,
                        session_expires_at_unix: 0,
                        session_ip: None,
                    },
                );
            }
        }
        storage.inner.dirty.store(true, Ordering::Release);
        assert!(storage.flush_now());
        let large_raw = std::fs::read_to_string(&data_path).unwrap();
        assert!(
            !large_raw.contains('\n'),
            "large auth.json (> {PRETTY_JSON_ACCOUNT_THRESHOLD} accounts) should be compact JSON"
        );

        let reloaded = AuthStorage::new(data_path);
        reloaded.load_or_create_dir();
        assert!(!reloaded.is_load_failed());
        assert_eq!(reloaded.account_count(), PRETTY_JSON_ACCOUNT_THRESHOLD + 2);
        assert_eq!(
            reloaded.count_accounts_by_ip("10.0.0.2"),
            PRETTY_JSON_ACCOUNT_THRESHOLD + 1
        );
    }
}
