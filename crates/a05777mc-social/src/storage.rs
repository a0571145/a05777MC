//! Atomic JSON persistence for mutual friendships and last-known usernames (`data/social.json`).

use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

/// Outcome error when adding a mutual friendship.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum AddFriendError {
    SelfFriend,
    AlreadyFriends,
    SenderLimitReached,
    TargetLimitReached,
}

/// On-disk JSON schema for `data/social.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SocialDataFile {
    #[serde(default = "default_schema_version")]
    pub version: u32,
    #[serde(default)]
    pub usernames: HashMap<Uuid, String>,
    #[serde(default)]
    pub friends: HashMap<Uuid, BTreeSet<Uuid>>,
}

const fn default_schema_version() -> u32 {
    1
}

impl Default for SocialDataFile {
    fn default() -> Self {
        Self {
            version: default_schema_version(),
            usernames: HashMap::new(),
            friends: HashMap::new(),
        }
    }
}

impl SocialDataFile {
    /// Repairs symmetry (`a -> b` iff `b -> a`) and strips self-links or empty sets.
    fn normalize(&mut self) {
        let mut pairs: Vec<(Uuid, Uuid)> = Vec::new();
        for (&a, set) in &self.friends {
            for &b in set {
                if a != b {
                    pairs.push((a, b));
                }
            }
        }
        self.friends.clear();
        for (a, b) in pairs {
            self.friends.entry(a).or_default().insert(b);
            self.friends.entry(b).or_default().insert(a);
        }
        self.friends.retain(|_, set| !set.is_empty());
    }
}

/// Thread-safe persistent storage for mutual friendships and last-known usernames.
pub struct SocialStorage {
    path: RwLock<PathBuf>,
    data: RwLock<SocialDataFile>,
    save_lock: Mutex<()>,
    save_seq: AtomicU64,
}

impl SocialStorage {
    /// Creates a new [`SocialStorage`] bound to `path`.
    pub fn new(path: PathBuf) -> Self {
        Self {
            path: RwLock::new(path),
            data: RwLock::new(SocialDataFile::default()),
            save_lock: Mutex::new(()),
            save_seq: AtomicU64::new(0),
        }
    }

    /// Updates the backing file path.
    pub fn set_path(&self, path: PathBuf) {
        *self.path.write() = path;
    }

    /// Returns the active persistence file path.
    pub fn path(&self) -> PathBuf {
        self.path.read().clone()
    }

    /// Loads persisted friendships and usernames from disk if the file exists.
    pub fn load(&self) -> anyhow::Result<()> {
        let path = self.path();
        if !path.is_file() {
            return Ok(());
        }
        let raw = std::fs::read_to_string(&path)?;
        let mut parsed: SocialDataFile = serde_json::from_str(&raw)?;
        parsed.normalize();
        *self.data.write() = parsed;
        Ok(())
    }

    /// Atomically writes the current snapshot to disk via `<file>.tmp.<pid>.<seq>` + `rename`.
    pub fn save(&self) -> anyhow::Result<()> {
        let _save_guard = self.save_lock.lock();
        let path = self.path();
        let snapshot = self.data.read().clone();
        let seq = self.save_seq.fetch_add(1, Ordering::Relaxed);
        atomic_write_json(&path, &snapshot, seq)
    }

    /// Records or updates `uuid`'s last-known username.
    ///
    /// Returns `(changed, has_friends)` so callers can persist username updates when relevant.
    pub fn record_username(&self, uuid: Uuid, username: &str) -> (bool, bool) {
        if username.is_empty() {
            return (false, false);
        }
        let mut guard = self.data.write();
        let changed = match guard.usernames.get(&uuid) {
            Some(existing) if existing == username => false,
            _ => {
                guard.usernames.insert(uuid, username.to_string());
                true
            }
        };
        let has_friends = guard.friends.get(&uuid).is_some_and(|s| !s.is_empty());
        (changed, has_friends)
    }

    /// Returns the last-known username of `uuid`, if recorded.
    pub fn username_of(&self, uuid: Uuid) -> Option<String> {
        self.data.read().usernames.get(&uuid).cloned()
    }

    /// Looks up `(uuid, canonical_username)` matching `name` case-insensitively.
    pub fn find_by_username(&self, name: &str) -> Option<(Uuid, String)> {
        let guard = self.data.read();
        guard
            .usernames
            .iter()
            .find(|(_, u)| u.eq_ignore_ascii_case(name))
            .map(|(&id, u)| (id, u.clone()))
    }

    /// Returns `true` if `a` and `b` are mutual friends.
    pub fn are_friends(&self, a: Uuid, b: Uuid) -> bool {
        if a == b {
            return false;
        }
        self.data
            .read()
            .friends
            .get(&a)
            .is_some_and(|set| set.contains(&b))
    }

    /// Returns all friend UUIDs of `uuid`.
    pub fn friends_of(&self, uuid: Uuid) -> Vec<Uuid> {
        self.data
            .read()
            .friends
            .get(&uuid)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Returns the number of mutual friends of `uuid`.
    pub fn friend_count(&self, uuid: Uuid) -> usize {
        self.data
            .read()
            .friends
            .get(&uuid)
            .map_or(0, BTreeSet::len)
    }

    /// Adds a mutual friendship between `a` and `b`, enforcing `max_friends` on both players,
    /// and persists atomically to disk.
    pub fn add_friendship(
        &self,
        a: Uuid,
        a_name: &str,
        b: Uuid,
        b_name: &str,
        max_friends: usize,
    ) -> Result<(), AddFriendError> {
        if a == b {
            return Err(AddFriendError::SelfFriend);
        }

        {
            let mut guard = self.data.write();
            if guard.friends.get(&a).is_some_and(|set| set.contains(&b)) {
                return Err(AddFriendError::AlreadyFriends);
            }
            if guard.friends.get(&a).map_or(0, BTreeSet::len) >= max_friends {
                return Err(AddFriendError::SenderLimitReached);
            }
            if guard.friends.get(&b).map_or(0, BTreeSet::len) >= max_friends {
                return Err(AddFriendError::TargetLimitReached);
            }
            if !a_name.is_empty() {
                guard.usernames.insert(a, a_name.to_string());
            }
            if !b_name.is_empty() {
                guard.usernames.insert(b, b_name.to_string());
            }
            guard.friends.entry(a).or_default().insert(b);
            guard.friends.entry(b).or_default().insert(a);
        }

        if let Err(err) = self.save() {
            tracing::warn!("Failed to persist social data to {:?}: {err}", self.path());
        }
        Ok(())
    }

    /// Removes a mutual friendship between `a` and `b`, persisting atomically if removed.
    pub fn remove_friendship(&self, a: Uuid, b: Uuid) -> bool {
        let removed = {
            let mut guard = self.data.write();
            let mut did_remove = false;
            if let Some(set) = guard.friends.get_mut(&a) {
                did_remove |= set.remove(&b);
                if set.is_empty() {
                    guard.friends.remove(&a);
                }
            }
            if let Some(set) = guard.friends.get_mut(&b) {
                did_remove |= set.remove(&a);
                if set.is_empty() {
                    guard.friends.remove(&b);
                }
            }
            did_remove
        };

        if removed {
            if let Err(err) = self.save() {
                tracing::warn!("Failed to persist social data to {:?}: {err}", self.path());
            }
        }
        removed
    }

    /// Searches `uuid`'s current friends for one whose last-known username matches `name`
    /// case-insensitively.
    pub fn find_friend_by_name(&self, uuid: Uuid, name: &str) -> Option<(Uuid, String)> {
        let guard = self.data.read();
        let set = guard.friends.get(&uuid)?;
        for &friend_id in set {
            if let Some(stored) = guard.usernames.get(&friend_id) {
                if stored.eq_ignore_ascii_case(name) {
                    return Some((friend_id, stored.clone()));
                }
            }
        }
        None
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
            .unwrap_or("social.json"),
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
