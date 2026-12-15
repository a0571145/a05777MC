//! Configuration model and username validation for `a05777mc-skins`.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Default relative configuration path (`config/skins.toml`).
pub const DEFAULT_CONFIG_PATH: &str = "config/skins.toml";

/// Default relative persistent cache & override file path (`data/skins_cache.json`).
pub const DEFAULT_DATA_PATH: &str = "data/skins_cache.json";

/// Administrative permission node for `/skin set`, `/skin clear <player>`, `/skin reload`,
/// and cooldown bypass.
pub const PERM_SKINS_ADMIN: &str = "a05777mc.skins.admin";

fn default_true() -> bool {
    true
}

fn default_cache_ttl_secs() -> u64 {
    21_600
}

fn default_command_cooldown_secs() -> u64 {
    10
}

fn default_http_timeout_secs() -> u64 {
    5
}

/// Runtime configuration loaded from `config/skins.toml`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkinsConfig {
    /// Master switch for automatic skin restoration and `/skin` commands.
    #[serde(default = "default_true")]
    pub enabled: bool,

    /// Automatically fetch and apply matching Mojang skins for players joining without textures.
    #[serde(default = "default_true")]
    pub restore_on_join: bool,

    /// Whether to overwrite existing `"textures"` properties already present on join
    /// (for example from online-mode authentication or BungeeCord IP forwarding) when the player
    /// has no custom `/skin` override.
    #[serde(default)]
    pub overwrite_existing_textures: bool,

    /// Time-to-live (in seconds) for cached skin textures before re-fetching (default: 6 hours).
    #[serde(default = "default_cache_ttl_secs")]
    pub cache_ttl_secs: u64,

    /// Per-player cooldown (in seconds) for `/skin` commands (bypassed with `a05777mc.skins.admin`).
    #[serde(default = "default_command_cooldown_secs")]
    pub command_cooldown_secs: u64,

    /// HTTP connect/read/total timeout (in seconds, clamped to `1..=30`) for Mojang/fallback APIs.
    #[serde(default = "default_http_timeout_secs")]
    pub http_timeout_secs: u64,

    /// Whether to fall back to Ashcon API when Mojang returns HTTP 429 or encounters network errors.
    #[serde(default = "default_true")]
    pub fallback_api_enabled: bool,

    /// Optional fallback skin username used when a joining player's own username has no Mojang skin.
    #[serde(default)]
    pub default_skin: String,
}

impl Default for SkinsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            restore_on_join: true,
            overwrite_existing_textures: false,
            cache_ttl_secs: default_cache_ttl_secs(),
            command_cooldown_secs: default_command_cooldown_secs(),
            http_timeout_secs: default_http_timeout_secs(),
            fallback_api_enabled: true,
            default_skin: String::new(),
        }
    }
}

impl SkinsConfig {
    /// Parses a TOML configuration string and normalizes fields (trimming `default_skin` and
    /// clamping `http_timeout_secs` to `1..=30`).
    pub fn from_toml_str(s: &str) -> Result<Self, toml::de::Error> {
        let parsed: Self = toml::from_str(s)?;
        Ok(parsed.normalized())
    }

    /// Loads and parses a TOML configuration file from `path`, returning an error if reading or
    /// parsing fails.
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
                    "读取或解析 skins.toml 失败，已使用默认皮肤插件配置"
                );
                Self::default()
            }
        }
    }

    /// Returns the trimmed `default_skin` if it is a valid Minecraft username.
    pub fn valid_default_skin(&self) -> Option<&str> {
        let trimmed = self.default_skin.trim();
        if !trimmed.is_empty() && is_valid_mc_username(trimmed) {
            Some(trimmed)
        } else {
            None
        }
    }

    /// Returns the sanitized HTTP timeout in seconds (`1..=30`).
    pub fn effective_http_timeout_secs(&self) -> u64 {
        self.http_timeout_secs.clamp(1, 30)
    }

    pub(crate) fn normalized(mut self) -> Self {
        self.http_timeout_secs = self.http_timeout_secs.clamp(1, 30);
        self.default_skin = self.default_skin.trim().to_string();
        if !self.default_skin.is_empty() && !is_valid_mc_username(&self.default_skin) {
            tracing::warn!(
                default_skin = %self.default_skin,
                "skins.toml 中的 default_skin 不是有效的 Minecraft 用户名，已忽略"
            );
            self.default_skin.clear();
        }
        self
    }
}

/// Validates a Minecraft Java Edition username (`1..=16` ASCII `[A-Za-z0-9_]`).
pub fn is_valid_mc_username(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=16).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}
