//! Atomic JSON persistence for server operator/permission state (`ops.json`)
//! and player bans (`banned-players.json`).
//!
//! All writes use write-to-sibling-temp + `flush()` + `sync_all()` + atomic rename
//! (plus parent-directory `fsync` on Unix) so crashes or power loss cannot leave
//! truncated JSON files behind. Corrupt files are preserved as
//! `<file>.corrupt.<unix_ms>` backups, while non-`NotFound` OS I/O errors surface
//! `load_failed = true` so callers can refuse to clobber unreadable state.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Default filename for persisted operators and per-player permissions.
pub const OPS_FILE_NAME: &str = "ops.json";

/// Default filename for persisted player bans.
pub const BANS_FILE_NAME: &str = "banned-players.json";

/// Default Minecraft operator permission level (`4` = full owner/server control).
pub const DEFAULT_OP_LEVEL: u8 = 4;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn default_op_level() -> u8 {
    DEFAULT_OP_LEVEL
}

/// Persisted operator entry stored inside `ops.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistedOpEntry {
    /// Operator player UUID.
    pub uuid: Uuid,
    /// Last known username for this operator, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Operator permission level (defaults to `4`).
    #[serde(default = "default_op_level")]
    pub level: u8,
}

/// Persisted operator list and explicit per-player permission grants (`ops.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistedPermissions {
    /// Server operators.
    #[serde(default)]
    pub ops: Vec<PersistedOpEntry>,
    /// Explicit per-player permission nodes keyed by player UUID.
    #[serde(default)]
    pub player_permissions: BTreeMap<Uuid, Vec<String>>,
}

/// Persisted player ban entry stored inside `banned-players.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistedBanEntry {
    /// Banned player UUID, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uuid: Option<Uuid>,
    /// Banned player username (typically normalized lowercase), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Human-readable ban reason shown to the disconnected player.
    pub reason: String,
    /// Origin of the ban (e.g., operator name, `"Console"`, or `"Anticheat"`).
    #[serde(default)]
    pub source: String,
    /// Unix timestamp in seconds when the ban was created.
    #[serde(default)]
    pub created_unix_secs: u64,
}

/// Result of loading a persisted JSON file.
///
/// When `load_failed` is `true`, an OS I/O error (other than `ErrorKind::NotFound`)
/// prevented reading or safely backing up the file; callers MUST refuse to
/// overwrite the target file to avoid clobbering existing data.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersistedLoadResult<T> {
    /// Loaded value, or `T::default()` when missing, empty, corrupt, or unreadable.
    pub data: T,
    /// `true` when reading (or backing up a corrupt file) failed due to an OS I/O error.
    pub load_failed: bool,
}

/// Returns `<data_dir>/ops.json`.
pub fn ops_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join(OPS_FILE_NAME)
}

/// Returns `<data_dir>/banned-players.json`.
pub fn bans_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join(BANS_FILE_NAME)
}

/// Returns the current Unix timestamp in whole seconds (or `0` if the system clock
/// precedes the Unix epoch).
pub fn unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn unix_timestamp_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

fn create_unique_temp_file(target_path: &Path) -> std::io::Result<(PathBuf, File)> {
    let base_name = target_path.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "target path must include a file name",
        )
    })?;
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut tmp_name = base_name.to_os_string();
        tmp_name.push(format!(".tmp.{pid}.{seq}"));
        let tmp_path = target_path.with_file_name(tmp_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        {
            Ok(file) => return Ok((tmp_path, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to allocate unique temporary file name",
    ))
}

fn replace_file(tmp_path: &Path, target_path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        match std::fs::rename(tmp_path, target_path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                std::fs::remove_file(target_path)?;
                std::fs::rename(tmp_path, target_path)
            }
            Err(err) => Err(err),
        }
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(tmp_path, target_path)
    }
}

#[cfg(unix)]
fn sync_parent_dir(path: &Path) {
    let parent_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if let Err(err) = File::open(parent_dir).and_then(|dir| dir.sync_all()) {
        tracing::debug!(
            path = %parent_dir.display(),
            error = %err,
            "failed to fsync parent directory"
        );
    }
}

/// Atomically serializes `value` as pretty JSON to `path`.
///
/// Creates any missing parent directories, writes to a unique sibling temporary
/// file `<filename>.tmp.<pid>.<seq>`, flushes and fsyncs the file, atomically
/// renames it over `path`, and fsyncs the parent directory on Unix. Any error
/// cleans up the temporary file before returning.
pub fn write_json_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }

    let payload = serde_json::to_vec_pretty(value)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;

    let (tmp_path, file) = create_unique_temp_file(path)?;

    let write_and_rename = (|| -> std::io::Result<()> {
        let mut file = file;
        file.write_all(&payload)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        replace_file(&tmp_path, path)
    })();

    if let Err(err) = write_and_rename {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    #[cfg(unix)]
    sync_parent_dir(path);

    Ok(())
}

fn backup_corrupt_file(path: &Path) -> std::io::Result<PathBuf> {
    let base_name = path.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "corrupt file path must include a file name",
        )
    })?;
    let ts_ms = unix_timestamp_millis();
    let mut backup_path = {
        let mut name = base_name.to_os_string();
        name.push(format!(".corrupt.{ts_ms}"));
        path.with_file_name(name)
    };
    while backup_path.exists() {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut name = base_name.to_os_string();
        name.push(format!(".corrupt.{ts_ms}.{seq}"));
        backup_path = path.with_file_name(name);
    }
    std::fs::rename(path, &backup_path)?;
    #[cfg(unix)]
    sync_parent_dir(path);
    Ok(backup_path)
}

fn load_json_or_backup<T>(path: &Path) -> PersistedLoadResult<T>
where
    T: DeserializeOwned + Default,
{
    match std::fs::read(path) {
        Ok(raw_bytes) => {
            let parsed = match std::str::from_utf8(&raw_bytes) {
                Ok(raw) => {
                    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(raw).trim();
                    if trimmed.is_empty() {
                        return PersistedLoadResult {
                            data: T::default(),
                            load_failed: false,
                        };
                    }
                    serde_json::from_str::<T>(trimmed)
                        .map_err(|err| format!("JSON parse error: {err}"))
                }
                Err(err) => Err(format!("invalid UTF-8: {err}")),
            };

            match parsed {
                Ok(data) => PersistedLoadResult {
                    data,
                    load_failed: false,
                },
                Err(parse_err) => match backup_corrupt_file(path) {
                    Ok(backup_path) => {
                        tracing::error!(
                            path = %path.display(),
                            backup = %backup_path.display(),
                            error = %parse_err,
                            "failed to parse persisted JSON file; moved corrupt file to backup and initialized empty state"
                        );
                        PersistedLoadResult {
                            data: T::default(),
                            load_failed: false,
                        }
                    }
                    Err(backup_err) => {
                        tracing::error!(
                            path = %path.display(),
                            parse_error = %parse_err,
                            backup_error = %backup_err,
                            "failed to parse persisted JSON file and failed to back up corrupt file; write protection enabled"
                        );
                        PersistedLoadResult {
                            data: T::default(),
                            load_failed: true,
                        }
                    }
                },
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => PersistedLoadResult {
            data: T::default(),
            load_failed: false,
        },
        Err(err) => {
            tracing::error!(
                path = %path.display(),
                error = %err,
                "failed to read persisted JSON file; write protection enabled to avoid clobbering existing data"
            );
            PersistedLoadResult {
                data: T::default(),
                load_failed: true,
            }
        }
    }
}

/// Loads persisted operator and per-player permission state from `<data_dir>/ops.json`.
///
/// - Missing or empty/whitespace-only files return an empty [`PersistedPermissions`] with `load_failed == false`.
/// - Corrupt UTF-8 or JSON files are moved aside to `ops.json.corrupt.<unix_ms>` and return empty state with `load_failed == false`.
/// - Non-`NotFound` OS I/O errors return empty state with `load_failed == true`.
pub fn load_persisted_permissions(data_dir: &Path) -> PersistedLoadResult<PersistedPermissions> {
    let path = ops_file_path(data_dir);
    load_json_or_backup(&path)
}

/// Atomically writes operator and per-player permission state to `<data_dir>/ops.json`.
///
/// Sorts `ops` deterministically by `(uuid, name, level)` and sorts each player's
/// permission list lexicographically before writing.
pub fn save_persisted_permissions(
    data_dir: &Path,
    data: &PersistedPermissions,
) -> std::io::Result<()> {
    let mut normalized = data.clone();
    normalized.ops.sort_by(|a, b| {
        a.uuid
            .cmp(&b.uuid)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.level.cmp(&b.level))
    });
    for perms in normalized.player_permissions.values_mut() {
        perms.sort();
    }
    let path = ops_file_path(data_dir);
    write_json_atomic(&path, &normalized)
}

/// Loads persisted player bans from `<data_dir>/banned-players.json`.
///
/// - Missing or empty/whitespace-only files return an empty `Vec` with `load_failed == false`.
/// - Corrupt UTF-8 or JSON files are moved aside to `banned-players.json.corrupt.<unix_ms>` and return an empty `Vec` with `load_failed == false`.
/// - Non-`NotFound` OS I/O errors return an empty `Vec` with `load_failed == true`.
pub fn load_persisted_bans(data_dir: &Path) -> PersistedLoadResult<Vec<PersistedBanEntry>> {
    let path = bans_file_path(data_dir);
    load_json_or_backup(&path)
}

/// Atomically writes player bans to `<data_dir>/banned-players.json`.
///
/// Sorts entries deterministically by `(uuid, name, created_unix_secs, source, reason)`
/// before writing.
pub fn save_persisted_bans(data_dir: &Path, entries: &[PersistedBanEntry]) -> std::io::Result<()> {
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| {
        a.uuid
            .cmp(&b.uuid)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.created_unix_secs.cmp(&b.created_unix_secs))
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.reason.cmp(&b.reason))
    });
    let path = bans_file_path(data_dir);
    write_json_atomic(&path, &sorted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn ops_round_trip_and_deterministic_sorting() {
        let dir = tempdir().expect("create tempdir");
        let u1 = Uuid::from_u128(1);
        let u2 = Uuid::from_u128(2);
        let u3 = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").expect("valid uuid");

        let mut player_permissions = BTreeMap::new();
        player_permissions.insert(
            u2,
            vec![
                "a05777mc.command.tp".to_string(),
                "a05777mc.anticheat.bypass".to_string(),
                "a05777mc.command.gamemode".to_string(),
            ],
        );
        player_permissions.insert(u1, vec!["z.node".to_string(), "a.node".to_string()]);

        let input = PersistedPermissions {
            ops: vec![
                PersistedOpEntry {
                    uuid: u3,
                    name: None,
                    level: DEFAULT_OP_LEVEL,
                },
                PersistedOpEntry {
                    uuid: u1,
                    name: Some("Alice".to_string()),
                    level: 2,
                },
                PersistedOpEntry {
                    uuid: u2,
                    name: Some("Bob".to_string()),
                    level: 4,
                },
            ],
            player_permissions,
        };

        save_persisted_permissions(dir.path(), &input).expect("save ops.json");

        let raw = std::fs::read_to_string(ops_file_path(dir.path())).expect("read ops.json");
        assert!(
            raw.contains("550e8400-e29b-41d4-a716-446655440000"),
            "expected canonical hyphenated UUID in serialized JSON"
        );
        assert!(
            !raw.contains(": null"),
            "expected None name field to be omitted from JSON"
        );

        let loaded = load_persisted_permissions(dir.path());
        assert!(!loaded.load_failed);

        let expected_ops = vec![
            PersistedOpEntry {
                uuid: u1,
                name: Some("Alice".to_string()),
                level: 2,
            },
            PersistedOpEntry {
                uuid: u2,
                name: Some("Bob".to_string()),
                level: 4,
            },
            PersistedOpEntry {
                uuid: u3,
                name: None,
                level: 4,
            },
        ];
        assert_eq!(loaded.data.ops, expected_ops);
        assert_eq!(
            loaded.data.player_permissions.get(&u1),
            Some(&vec!["a.node".to_string(), "z.node".to_string()])
        );
        assert_eq!(
            loaded.data.player_permissions.get(&u2),
            Some(&vec![
                "a05777mc.anticheat.bypass".to_string(),
                "a05777mc.command.gamemode".to_string(),
                "a05777mc.command.tp".to_string(),
            ])
        );
    }

    #[test]
    fn ops_deserializes_default_level_and_omitted_optional_fields() {
        let dir = tempdir().expect("create tempdir");
        let uuid = Uuid::from_u128(42);
        let minimal_json = format!(r#"{{"ops": [{{"uuid": "{uuid}"}}]}}"#);
        std::fs::write(ops_file_path(dir.path()), minimal_json).expect("write minimal ops.json");

        let loaded = load_persisted_permissions(dir.path());
        assert!(!loaded.load_failed);
        assert_eq!(
            loaded.data.ops,
            vec![PersistedOpEntry {
                uuid,
                name: None,
                level: 4,
            }]
        );
        assert!(loaded.data.player_permissions.is_empty());
    }

    #[test]
    fn bans_round_trip_and_deterministic_sorting() {
        let dir = tempdir().expect("create tempdir");
        let u1 = Uuid::from_u128(10);
        let u2 = Uuid::from_u128(20);

        let entries = vec![
            PersistedBanEntry {
                uuid: Some(u2),
                name: Some("zoe".to_string()),
                reason: "KillAura".to_string(),
                source: "Anticheat".to_string(),
                created_unix_secs: 1_700_000_200,
            },
            PersistedBanEntry {
                uuid: None,
                name: Some("charlie".to_string()),
                reason: "Spam".to_string(),
                source: "Console".to_string(),
                created_unix_secs: 1_700_000_100,
            },
            PersistedBanEntry {
                uuid: Some(u1),
                name: None,
                reason: "Fly hack".to_string(),
                source: "Admin".to_string(),
                created_unix_secs: 1_700_000_300,
            },
            PersistedBanEntry {
                uuid: None,
                name: Some("alpha".to_string()),
                reason: "Griefing".to_string(),
                source: "Mod".to_string(),
                created_unix_secs: 1_700_000_050,
            },
        ];

        save_persisted_bans(dir.path(), &entries).expect("save banned-players.json");

        let raw =
            std::fs::read_to_string(bans_file_path(dir.path())).expect("read banned-players.json");
        assert!(
            !raw.contains(": null"),
            "expected None uuid/name fields to be omitted from JSON"
        );

        let loaded = load_persisted_bans(dir.path());
        assert!(!loaded.load_failed);
        assert_eq!(loaded.data.len(), 4);

        // None UUIDs sort before Some UUIDs, then by name; Some UUIDs sort by UUID.
        assert_eq!(loaded.data[0].uuid, None);
        assert_eq!(loaded.data[0].name.as_deref(), Some("alpha"));
        assert_eq!(loaded.data[0].reason, "Griefing");
        assert_eq!(loaded.data[0].source, "Mod");
        assert_eq!(loaded.data[0].created_unix_secs, 1_700_000_050);

        assert_eq!(loaded.data[1].uuid, None);
        assert_eq!(loaded.data[1].name.as_deref(), Some("charlie"));

        assert_eq!(loaded.data[2].uuid, Some(u1));
        assert_eq!(loaded.data[2].name, None);

        assert_eq!(loaded.data[3].uuid, Some(u2));
        assert_eq!(loaded.data[3].name.as_deref(), Some("zoe"));
    }

    #[test]
    fn bans_deserializes_omitted_optional_and_default_fields() {
        let dir = tempdir().expect("create tempdir");
        std::fs::write(
            bans_file_path(dir.path()),
            r#"[{"name": "legacy", "reason": "Old ban"}]"#,
        )
        .expect("write minimal banned-players.json");

        let loaded = load_persisted_bans(dir.path());
        assert!(!loaded.load_failed);
        assert_eq!(
            loaded.data,
            vec![PersistedBanEntry {
                uuid: None,
                name: Some("legacy".to_string()),
                reason: "Old ban".to_string(),
                source: String::new(),
                created_unix_secs: 0,
            }]
        );
    }

    #[test]
    fn missing_files_and_missing_data_dir_return_empty_without_load_failure() {
        let dir = tempdir().expect("create tempdir");
        let missing_dir = dir.path().join("does-not-exist-yet");

        let ops = load_persisted_permissions(&missing_dir);
        assert!(!ops.load_failed);
        assert_eq!(ops.data, PersistedPermissions::default());

        let bans = load_persisted_bans(&missing_dir);
        assert!(!bans.load_failed);
        assert!(bans.data.is_empty());

        // Saving into a missing directory creates it automatically.
        save_persisted_permissions(&missing_dir, &PersistedPermissions::default())
            .expect("create dir and save ops");
        assert!(ops_file_path(&missing_dir).is_file());
    }

    #[test]
    fn empty_and_whitespace_files_load_as_empty_without_corrupt_backup() {
        let dir = tempdir().expect("create tempdir");
        std::fs::write(ops_file_path(dir.path()), "").expect("write empty ops.json");
        std::fs::write(bans_file_path(dir.path()), "   \n\t  \r\n")
            .expect("write whitespace banned-players.json");

        let ops = load_persisted_permissions(dir.path());
        assert!(!ops.load_failed);
        assert_eq!(ops.data, PersistedPermissions::default());

        let bans = load_persisted_bans(dir.path());
        assert!(!bans.load_failed);
        assert!(bans.data.is_empty());

        let has_corrupt_backup = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt."));
        assert!(
            !has_corrupt_backup,
            "empty or whitespace files must not be treated as corrupt"
        );
    }

    #[test]
    fn corrupt_json_and_invalid_utf8_create_corrupt_backup_and_allow_fresh_save() {
        let dir = tempdir().expect("create tempdir");
        let corrupt_ops = "{corrupt json without closing brace";
        std::fs::write(ops_file_path(dir.path()), corrupt_ops).expect("write corrupt ops.json");

        let invalid_utf8: &[u8] = &[0xff, 0xfe, 0x00, 0x80];
        std::fs::write(bans_file_path(dir.path()), invalid_utf8)
            .expect("write invalid UTF-8 banned-players.json");

        let ops = load_persisted_permissions(dir.path());
        assert!(!ops.load_failed);
        assert_eq!(ops.data, PersistedPermissions::default());
        assert!(
            !ops_file_path(dir.path()).exists(),
            "corrupt ops.json should have been renamed to backup"
        );

        let bans = load_persisted_bans(dir.path());
        assert!(!bans.load_failed);
        assert!(bans.data.is_empty());
        assert!(
            !bans_file_path(dir.path()).exists(),
            "invalid UTF-8 banned-players.json should have been renamed to backup"
        );

        let entries: Vec<PathBuf> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|e| e.path())
            .collect();

        let ops_backup = entries
            .iter()
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("ops.json.corrupt."))
            })
            .expect("expected ops.json.corrupt.<ts> backup");
        assert_eq!(
            std::fs::read_to_string(ops_backup).expect("read ops backup"),
            corrupt_ops
        );

        let bans_backup = entries
            .iter()
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("banned-players.json.corrupt."))
            })
            .expect("expected banned-players.json.corrupt.<ts> backup");
        assert_eq!(
            std::fs::read(bans_backup).expect("read bans backup"),
            invalid_utf8
        );

        // Fresh saves work cleanly after backup.
        let fresh_op = PersistedOpEntry {
            uuid: Uuid::from_u128(99),
            name: Some("FreshAdmin".to_string()),
            level: 4,
        };
        save_persisted_permissions(
            dir.path(),
            &PersistedPermissions {
                ops: vec![fresh_op.clone()],
                player_permissions: BTreeMap::new(),
            },
        )
        .expect("fresh save ops.json");

        let reloaded = load_persisted_permissions(dir.path());
        assert!(!reloaded.load_failed);
        assert_eq!(reloaded.data.ops, vec![fresh_op]);
    }

    #[test]
    fn non_not_found_io_error_sets_load_failed_true() {
        let dir = tempdir().expect("create tempdir");
        // Creating a directory at the target file path produces a deterministic
        // non-NotFound OS I/O error on both Unix (EISDIR, even as root) and Windows.
        std::fs::create_dir_all(ops_file_path(dir.path())).expect("create ops dir");
        std::fs::create_dir_all(bans_file_path(dir.path())).expect("create bans dir");

        let ops = load_persisted_permissions(dir.path());
        assert!(ops.load_failed);
        assert_eq!(ops.data, PersistedPermissions::default());
        assert!(ops_file_path(dir.path()).is_dir());

        let bans = load_persisted_bans(dir.path());
        assert!(bans.load_failed);
        assert!(bans.data.is_empty());
        assert!(bans_file_path(dir.path()).is_dir());
    }

    #[test]
    fn atomic_overwrite_replaces_contents_and_leaves_no_tmp_files() {
        let dir = tempdir().expect("create tempdir");

        let large_bans: Vec<PersistedBanEntry> = (0u64..25)
            .map(|i| PersistedBanEntry {
                uuid: Some(Uuid::from_u128(u128::from(i + 1))),
                name: Some(format!("player_{i}")),
                reason: "Repeated anticheat violation with long explanation text".to_string(),
                source: "Anticheat".to_string(),
                created_unix_secs: 1_700_000_000 + i,
            })
            .collect();
        save_persisted_bans(dir.path(), &large_bans).expect("write initial large bans");

        let small_bans = vec![PersistedBanEntry {
            uuid: Some(Uuid::from_u128(777)),
            name: Some("solo".to_string()),
            reason: "Short".to_string(),
            source: "Console".to_string(),
            created_unix_secs: 1_700_001_000,
        }];
        save_persisted_bans(dir.path(), &small_bans).expect("overwrite with smaller bans");

        let loaded = load_persisted_bans(dir.path());
        assert!(!loaded.load_failed);
        assert_eq!(loaded.data, small_bans);

        let leftover_tmp: Vec<String> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".tmp."))
            .collect();
        assert!(
            leftover_tmp.is_empty(),
            "atomic write left temporary files behind: {leftover_tmp:?}"
        );
    }

    #[test]
    fn unix_timestamp_secs_is_nonzero() {
        assert!(unix_timestamp_secs() > 0);
    }
}
