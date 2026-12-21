//! Configuration model and username validation for `a05777mc-auth`.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

/// Default relative configuration path (`config/auth.toml`).
pub const DEFAULT_CONFIG_PATH: &str = "config/auth.toml";

/// Default relative persistent account database path (`data/auth.json`).
pub const DEFAULT_DATA_PATH: &str = "data/auth.json";

/// Administrative permission node for `/auth` management commands.
pub const PERM_AUTH_ADMIN: &str = "a05777mc.auth.admin";

fn default_true() -> bool {
    true
}

fn default_min_password_length() -> usize {
    6
}

fn default_max_password_length() -> usize {
    64
}

fn default_auth_timeout_seconds() -> u64 {
    60
}

fn default_reminder_interval_seconds() -> u64 {
    5
}

fn default_max_failed_attempts() -> u32 {
    5
}

fn default_lockout_seconds() -> u64 {
    300
}

fn default_max_accounts_per_ip() -> usize {
    3
}

fn default_session_timeout_seconds() -> u64 {
    600
}

fn default_allowed_unauth_commands() -> Vec<String> {
    vec![
        "login".to_string(),
        "l".to_string(),
        "register".to_string(),
        "reg".to_string(),
    ]
}

fn default_pbkdf2_iterations() -> u32 {
    120_000
}

fn default_max_stored_accounts() -> usize {
    100_000
}

/// Validates a Minecraft Java Edition username (`1..=16` ASCII `[A-Za-z0-9_]`), matching the
/// server's LoginStart validator.
pub fn is_valid_mc_username(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=16).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

/// Normalizes a command label by trimming whitespace, stripping leading `'/'`, and lowercasing.
fn normalize_command_label(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('/')
        .trim()
        .to_ascii_lowercase()
}

/// Runtime configuration loaded from `config/auth.toml`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthConfig {
    /// Master switch for the authentication plugin.
    #[serde(default = "default_true")]
    pub enabled: bool,

    /// Whether to require password authentication even when the server runs in online mode.
    #[serde(default)]
    pub require_in_online_mode: bool,

    /// Whether to require password authentication even when BungeeCord/Velocity proxy mode
    /// (`bungeecord.enabled = true`) is active.
    #[serde(default)]
    pub require_in_bungeecord_mode: bool,

    /// Minimum password length in Unicode scalar values (clamped to `4..=64`).
    #[serde(default = "default_min_password_length")]
    pub min_password_length: usize,

    /// Maximum password length in Unicode scalar values (clamped to `min_password_length..=120`).
    #[serde(default = "default_max_password_length")]
    pub max_password_length: usize,

    /// Reject passwords that equal the player's username (case-insensitively).
    #[serde(default = "default_true")]
    pub forbid_username_as_password: bool,

    /// Reject common weak passwords (such as `123456`, `password`, `qwerty`, etc.).
    #[serde(default = "default_true")]
    pub forbid_common_weak_passwords: bool,

    /// Seconds before an unauthenticated player is kicked for timing out (clamped to `10..=600`).
    #[serde(default = "default_auth_timeout_seconds")]
    pub auth_timeout_seconds: u64,

    /// Seconds between periodic login/register reminders (clamped to `2..=60`).
    #[serde(default = "default_reminder_interval_seconds")]
    pub reminder_interval_seconds: u64,

    /// Maximum consecutive failed password attempts before temporary lockout (clamped to `1..=50`).
    #[serde(default = "default_max_failed_attempts")]
    pub max_failed_attempts: u32,

    /// Duration of temporary brute-force lockout in seconds (clamped to `10..=86_400`).
    #[serde(default = "default_lockout_seconds")]
    pub lockout_seconds: u64,

    /// Maximum registered accounts allowed per IP address (`0` = unlimited, clamped to `0..=1000`).
    #[serde(default = "default_max_accounts_per_ip")]
    pub max_accounts_per_ip: usize,

    /// Allow same-IP automatic session resumption after reconnecting within the timeout window.
    #[serde(default = "default_true")]
    pub session_enabled: bool,

    /// Session timeout in seconds (`0` disables session persistence, clamped to `0..=86_400`).
    #[serde(default = "default_session_timeout_seconds")]
    pub session_timeout_seconds: u64,

    /// Reject joining players whose username differs only by letter case from a registered account.
    #[serde(default = "default_true")]
    pub enforce_exact_username_case: bool,

    /// Apply blindness effect while a player is awaiting authentication.
    #[serde(default = "default_true")]
    pub apply_blindness: bool,

    /// Hide player inventory contents from the client until authentication succeeds.
    #[serde(default = "default_true")]
    pub hide_inventory: bool,

    /// Protect unauthenticated players from taking or dealing damage.
    #[serde(default = "default_true")]
    pub protect_unauthenticated_damage: bool,

    /// Command labels allowed prior to authentication (normalized lowercase without leading `'/'`).
    #[serde(default = "default_allowed_unauth_commands")]
    pub allowed_unauth_commands: Vec<String>,

    /// PBKDF2-HMAC-SHA256 iteration count for newly hashed passwords (clamped to `10_000..=1_000_000`).
    #[serde(default = "default_pbkdf2_iterations")]
    pub pbkdf2_iterations: u32,

    /// Maximum total accounts retained in `data/auth.json` (clamped to `100..=1_000_000`).
    #[serde(default = "default_max_stored_accounts")]
    pub max_stored_accounts: usize,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            require_in_online_mode: false,
            require_in_bungeecord_mode: false,
            min_password_length: default_min_password_length(),
            max_password_length: default_max_password_length(),
            forbid_username_as_password: true,
            forbid_common_weak_passwords: true,
            auth_timeout_seconds: default_auth_timeout_seconds(),
            reminder_interval_seconds: default_reminder_interval_seconds(),
            max_failed_attempts: default_max_failed_attempts(),
            lockout_seconds: default_lockout_seconds(),
            max_accounts_per_ip: default_max_accounts_per_ip(),
            session_enabled: true,
            session_timeout_seconds: default_session_timeout_seconds(),
            enforce_exact_username_case: true,
            apply_blindness: true,
            hide_inventory: true,
            protect_unauthenticated_damage: true,
            allowed_unauth_commands: default_allowed_unauth_commands(),
            pbkdf2_iterations: default_pbkdf2_iterations(),
            max_stored_accounts: default_max_stored_accounts(),
        }
    }
}

impl AuthConfig {
    /// Clamps numeric fields to safe operating ranges and normalizes command lists.
    pub fn normalized(mut self) -> Self {
        self.min_password_length = self.min_password_length.clamp(4, 64);
        self.max_password_length = self
            .max_password_length
            .clamp(self.min_password_length, crate::crypto::MAX_PASSWORD_UTF16_UNITS);
        self.auth_timeout_seconds = self.auth_timeout_seconds.clamp(10, 600);
        self.reminder_interval_seconds = self.reminder_interval_seconds.clamp(2, 60);
        self.max_failed_attempts = self.max_failed_attempts.clamp(1, 50);
        self.lockout_seconds = self.lockout_seconds.clamp(10, 86_400);
        self.max_accounts_per_ip = self.max_accounts_per_ip.clamp(0, 1_000);
        self.session_timeout_seconds = self.session_timeout_seconds.clamp(0, 86_400);
        self.pbkdf2_iterations = self.pbkdf2_iterations.clamp(10_000, 1_000_000);
        self.max_stored_accounts = self.max_stored_accounts.clamp(100, 1_000_000);

        let mut seen = HashSet::new();
        let mut normalized_cmds = Vec::with_capacity(self.allowed_unauth_commands.len());
        for raw in self.allowed_unauth_commands {
            let cmd = normalize_command_label(&raw);
            if !cmd.is_empty() && seen.insert(cmd.clone()) {
                normalized_cmds.push(cmd);
            }
        }
        self.allowed_unauth_commands = normalized_cmds;

        self
    }

    /// Parses a TOML configuration string and returns a normalized [`AuthConfig`].
    pub fn from_toml_str(s: &str) -> Result<Self, toml::de::Error> {
        let parsed: Self = toml::from_str(s)?;
        Ok(parsed.normalized())
    }

    /// Loads and parses a TOML configuration file from `path`, returning an error on failure.
    pub fn load_from_file(path: &Path) -> anyhow::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        let cfg = Self::from_toml_str(&raw)?;
        Ok(cfg)
    }

    /// Loads configuration from `path`, falling back to [`Self::default()`] if the file does not
    /// exist or fails to parse.
    pub fn load_or_default(path: &Path) -> Self {
        if !path.is_file() {
            return Self::default();
        }
        match Self::load_from_file(path) {
            Ok(cfg) => cfg,
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "Failed to read/parse auth.toml; falling back to default auth config"
                );
                Self::default()
            }
        }
    }

    /// Returns `true` if `cmd_label` (with or without leading `'/'`, case-insensitive) is permitted
    /// prior to authentication.
    pub fn is_command_allowed_unauth(&self, cmd_label: &str) -> bool {
        let label = normalize_command_label(cmd_label);
        if label.is_empty() {
            return false;
        }
        self.allowed_unauth_commands.iter().any(|allowed| {
            let norm = normalize_command_label(allowed);
            !norm.is_empty() && norm == label
        })
    }

    /// Returns `true` if authentication should be enforced for the server's network/proxy mode.
    ///
    /// Automatically skips enforcement when `bungeecord_enabled` is `true` (unless
    /// `require_in_bungeecord_mode` is set) or when `online_mode` is `true` (unless
    /// `require_in_online_mode` is set).
    pub fn is_active_for_server(&self, online_mode: bool, bungeecord_enabled: bool) -> bool {
        if !self.enabled {
            return false;
        }
        if bungeecord_enabled && !self.require_in_bungeecord_mode {
            return false;
        }
        if online_mode && !self.require_in_online_mode {
            return false;
        }
        true
    }

    /// Returns the effective session TTL in seconds (`0` when sessions are disabled).
    pub fn effective_session_ttl_secs(&self) -> u64 {
        if self.session_enabled {
            self.session_timeout_seconds
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn default_config_values_and_idempotent_normalization() {
        let cfg = AuthConfig::default();
        assert!(cfg.enabled);
        assert!(!cfg.require_in_online_mode);
        assert!(!cfg.require_in_bungeecord_mode);
        assert_eq!(cfg.min_password_length, 6);
        assert_eq!(cfg.max_password_length, 64);
        assert!(cfg.forbid_username_as_password);
        assert!(cfg.forbid_common_weak_passwords);
        assert_eq!(cfg.auth_timeout_seconds, 60);
        assert_eq!(cfg.reminder_interval_seconds, 5);
        assert_eq!(cfg.max_failed_attempts, 5);
        assert_eq!(cfg.lockout_seconds, 300);
        assert_eq!(cfg.max_accounts_per_ip, 3);
        assert!(cfg.session_enabled);
        assert_eq!(cfg.session_timeout_seconds, 600);
        assert!(cfg.enforce_exact_username_case);
        assert!(cfg.apply_blindness);
        assert!(cfg.hide_inventory);
        assert!(cfg.protect_unauthenticated_damage);
        assert_eq!(
            cfg.allowed_unauth_commands,
            vec!["login", "l", "register", "reg"]
        );
        assert_eq!(cfg.pbkdf2_iterations, 120_000);
        assert_eq!(cfg.max_stored_accounts, 100_000);
        assert_eq!(cfg.clone().normalized(), cfg);
        assert_eq!(cfg.effective_session_ttl_secs(), 600);
    }

    #[test]
    fn clamping_out_of_bounds_values() {
        let low = AuthConfig {
            min_password_length: 1,
            max_password_length: 2,
            auth_timeout_seconds: 1,
            reminder_interval_seconds: 0,
            max_failed_attempts: 0,
            lockout_seconds: 1,
            max_accounts_per_ip: 0,
            session_timeout_seconds: 0,
            pbkdf2_iterations: 100,
            max_stored_accounts: 5,
            ..AuthConfig::default()
        }
        .normalized();

        assert_eq!(low.min_password_length, 4);
        assert_eq!(low.max_password_length, 4);
        assert_eq!(low.auth_timeout_seconds, 10);
        assert_eq!(low.reminder_interval_seconds, 2);
        assert_eq!(low.max_failed_attempts, 1);
        assert_eq!(low.lockout_seconds, 10);
        assert_eq!(low.max_accounts_per_ip, 0);
        assert_eq!(low.session_timeout_seconds, 0);
        assert_eq!(low.pbkdf2_iterations, 10_000);
        assert_eq!(low.max_stored_accounts, 100);

        let high = AuthConfig {
            min_password_length: 200,
            max_password_length: 500,
            auth_timeout_seconds: 9_999,
            reminder_interval_seconds: 999,
            max_failed_attempts: 999,
            lockout_seconds: 999_999,
            max_accounts_per_ip: 9_999,
            session_timeout_seconds: 999_999,
            pbkdf2_iterations: 50_000_000,
            max_stored_accounts: 50_000_000,
            ..AuthConfig::default()
        }
        .normalized();

        assert_eq!(high.min_password_length, 64);
        assert_eq!(high.max_password_length, 120);
        assert_eq!(high.auth_timeout_seconds, 600);
        assert_eq!(high.reminder_interval_seconds, 60);
        assert_eq!(high.max_failed_attempts, 50);
        assert_eq!(high.lockout_seconds, 86_400);
        assert_eq!(high.max_accounts_per_ip, 1_000);
        assert_eq!(high.session_timeout_seconds, 86_400);
        assert_eq!(high.pbkdf2_iterations, 1_000_000);
        assert_eq!(high.max_stored_accounts, 1_000_000);

        // max_password_length below min_password_length is clamped up to min_password_length.
        let inverted = AuthConfig {
            min_password_length: 20,
            max_password_length: 10,
            ..AuthConfig::default()
        }
        .normalized();
        assert_eq!(inverted.min_password_length, 20);
        assert_eq!(inverted.max_password_length, 20);
    }

    #[test]
    fn partial_toml_uses_defaults() {
        assert_eq!(AuthConfig::from_toml_str("").unwrap(), AuthConfig::default());

        let cfg = AuthConfig::from_toml_str("auth_timeout_seconds = 120\n").unwrap();
        assert_eq!(cfg.auth_timeout_seconds, 120);
        assert!(cfg.enabled);
        assert!(!cfg.require_in_online_mode);
        assert!(!cfg.require_in_bungeecord_mode);
        assert_eq!(cfg.min_password_length, 6);
        assert_eq!(cfg.pbkdf2_iterations, 120_000);
        assert_eq!(
            cfg.allowed_unauth_commands,
            vec!["login", "l", "register", "reg"]
        );
    }

    #[test]
    fn allowed_unauth_commands_normalization_and_matching() {
        let cfg = AuthConfig {
            allowed_unauth_commands: vec![
                " /Login ".to_string(),
                "L".to_string(),
                "///register".to_string(),
                "login".to_string(),
                "  ".to_string(),
                "/".to_string(),
            ],
            ..AuthConfig::default()
        }
        .normalized();

        assert_eq!(cfg.allowed_unauth_commands, vec!["login", "l", "register"]);
        assert!(cfg.is_command_allowed_unauth("login"));
        assert!(cfg.is_command_allowed_unauth("/LOGIN"));
        assert!(cfg.is_command_allowed_unauth(" /Register "));
        assert!(cfg.is_command_allowed_unauth("l"));
        assert!(!cfg.is_command_allowed_unauth("reg"));
        assert!(!cfg.is_command_allowed_unauth("/op"));
        assert!(!cfg.is_command_allowed_unauth(""));
        assert!(!cfg.is_command_allowed_unauth("///"));
    }

    #[test]
    fn is_active_for_server_matrix() {
        // Explicit spot checks for common deployment modes.
        let default_cfg = AuthConfig::default();
        assert!(default_cfg.is_active_for_server(false, false)); // Standalone offline: active
        assert!(!default_cfg.is_active_for_server(true, false)); // Standalone online: auto-skip
        assert!(!default_cfg.is_active_for_server(false, true)); // BungeeCord proxy: auto-skip
        assert!(!default_cfg.is_active_for_server(true, true)); // Online + BungeeCord: auto-skip

        // Exhaustive 2x2x2x2x2 matrix covering enabled, online_mode/require_in_online_mode,
        // and bungeecord_enabled/require_in_bungeecord_mode.
        for enabled in [false, true] {
            for require_in_online_mode in [false, true] {
                for require_in_bungeecord_mode in [false, true] {
                    let cfg = AuthConfig {
                        enabled,
                        require_in_online_mode,
                        require_in_bungeecord_mode,
                        ..AuthConfig::default()
                    };
                    for online_mode in [false, true] {
                        for bungeecord_enabled in [false, true] {
                            let expected = enabled
                                && (!online_mode || require_in_online_mode)
                                && (!bungeecord_enabled || require_in_bungeecord_mode);
                            assert_eq!(
                                cfg.is_active_for_server(online_mode, bungeecord_enabled),
                                expected,
                                "mismatch for enabled={enabled}, require_in_online_mode={require_in_online_mode}, require_in_bungeecord_mode={require_in_bungeecord_mode}, online_mode={online_mode}, bungeecord_enabled={bungeecord_enabled}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn is_valid_mc_username_validation() {
        assert!(is_valid_mc_username("X")); // 1 char
        assert!(is_valid_mc_username("_")); // 1 underscore
        assert!(is_valid_mc_username("ab")); // 2 chars
        assert!(is_valid_mc_username("Bob"));
        assert!(is_valid_mc_username("Steve_123"));
        assert!(is_valid_mc_username("a234567890123456")); // 16 chars
        assert!(!is_valid_mc_username(""));
        assert!(!is_valid_mc_username("a2345678901234567")); // 17 chars
        assert!(!is_valid_mc_username("Bad Name"));
        assert!(!is_valid_mc_username("Bad-Name"));
        assert!(!is_valid_mc_username("玩家名"));
    }

    #[test]
    fn load_or_default_handles_missing_valid_and_corrupt_files() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.toml");
        assert_eq!(AuthConfig::load_or_default(&missing), AuthConfig::default());

        let valid = dir.path().join("valid.toml");
        std::fs::write(&valid, "max_accounts_per_ip = 5\nsession_enabled = false\n").unwrap();
        let loaded = AuthConfig::load_from_file(&valid).unwrap();
        assert_eq!(loaded.max_accounts_per_ip, 5);
        assert!(!loaded.session_enabled);
        assert_eq!(loaded.effective_session_ttl_secs(), 0);

        let corrupt = dir.path().join("corrupt.toml");
        std::fs::write(&corrupt, "not valid toml === [[[").unwrap();
        assert!(AuthConfig::load_from_file(&corrupt).is_err());
        assert_eq!(AuthConfig::load_or_default(&corrupt), AuthConfig::default());
    }

    #[test]
    fn repo_default_auth_toml_matches_default_config() {
        let repo_toml = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join(DEFAULT_CONFIG_PATH);
        let parsed = AuthConfig::load_from_file(&repo_toml)
            .expect("config/auth.toml must exist and parse cleanly");
        assert_eq!(parsed, AuthConfig::default());
    }
}
