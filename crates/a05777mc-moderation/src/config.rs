//! TOML configuration models and permission node constants for `a05777mc-moderation`.

use crate::duration::{parse_duration, ParsedDuration};
use a05777mc_types::ServerLanguage;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Default Chinese configuration file path.
pub const DEFAULT_CONFIG_PATH: &str = "config/moderation.toml";
/// Default English configuration file path.
pub const DEFAULT_CONFIG_EN_PATH: &str = "config/moderation.en.toml";
/// Default persistent moderation JSON data file path.
pub const DEFAULT_DATA_PATH: &str = "data/moderation.json";

/// Permission required for `/mute`, `/unmute`, and `/mutelist`.
pub const PERM_MUTE: &str = "a05777mc.moderation.mute";
/// Permission required for `/tempban`, `/untempban`, and `/tempbanlist`.
pub const PERM_TEMPBAN: &str = "a05777mc.moderation.tempban";
/// Permission required for `/history` (`checkpunish`, `punishments`).
pub const PERM_HISTORY: &str = "a05777mc.moderation.history";
/// Permission required for `/reports` and receiving live staff report alerts.
pub const PERM_STAFF: &str = "a05777mc.moderation.staff";
/// Core server `/unban` permission used when syncing `/unban` / `/pardon` commands.
pub const PERM_SERVER_UNBAN: &str = "a05777mc.command.unban";

/// Top-level configuration for `a05777mc-moderation`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModerationConfig {
    /// Master switch enabling or disabling the moderation plugin.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Optional default mute duration string when `/mute <player> [reason]` omits a duration
    /// (empty string or `"perm"` means permanent mute).
    #[serde(default)]
    pub default_mute_duration: String,
    /// Default mute reason when none is specified.
    #[serde(default = "default_mute_reason_zh")]
    pub default_mute_reason: String,
    /// Default tempban reason when none is specified.
    #[serde(default = "default_tempban_reason_zh")]
    pub default_tempban_reason: String,
    /// Anti-spam cooldown in seconds between player `/report` submissions (`0` disables cooldown).
    #[serde(default = "default_report_cooldown_secs")]
    pub report_cooldown_secs: u64,
    /// How long (in seconds) a recently disconnected player remains eligible as a `/report` target.
    #[serde(default = "default_recent_player_window_secs")]
    pub recent_player_window_secs: u64,
    /// Whether to mirror incoming player report alerts to the server console.
    #[serde(default = "default_true")]
    pub notify_console_on_report: bool,
    /// Whether to automatically lock the target player's active/latest match replay via `ReplayApi`.
    #[serde(default = "default_true")]
    pub auto_lock_replay_on_report: bool,
    /// Maximum number of punishment history entries retained in `data/moderation.json`.
    #[serde(default = "default_max_history_entries")]
    pub max_history_entries: usize,
    /// Maximum number of closed player reports retained in `data/moderation.json`.
    #[serde(default = "default_max_closed_reports")]
    pub max_closed_reports: usize,
}

const fn default_true() -> bool {
    true
}

fn default_mute_reason_zh() -> String {
    "违反聊天规范".to_string()
}

fn default_tempban_reason_zh() -> String {
    "违反服务器规定".to_string()
}

const fn default_report_cooldown_secs() -> u64 {
    60
}

const fn default_recent_player_window_secs() -> u64 {
    600
}

const fn default_max_history_entries() -> usize {
    2000
}

const fn default_max_closed_reports() -> usize {
    1000
}

impl Default for ModerationConfig {
    fn default() -> Self {
        Self::default_for_language(ServerLanguage::Zh)
    }
}

impl ModerationConfig {
    /// Builds default configuration localized for `lang`.
    pub fn default_for_language(lang: ServerLanguage) -> Self {
        Self {
            enabled: true,
            default_mute_duration: String::new(),
            default_mute_reason: lang.tr("违反聊天规范", "Violating chat rules").to_string(),
            default_tempban_reason: lang
                .tr("违反服务器规定", "Violating server rules")
                .to_string(),
            report_cooldown_secs: default_report_cooldown_secs(),
            recent_player_window_secs: default_recent_player_window_secs(),
            notify_console_on_report: true,
            auto_lock_replay_on_report: true,
            max_history_entries: default_max_history_entries(),
            max_closed_reports: default_max_closed_reports(),
        }
    }

    /// Loads TOML config from `path` if present, otherwise returns `default_for_language(lang)`.
    pub fn load_or_default(path: &Path, lang: ServerLanguage) -> anyhow::Result<Self> {
        if !path.is_file() {
            return Ok(Self::default_for_language(lang));
        }
        let raw = std::fs::read_to_string(path)?;
        let parsed: Self = toml::from_str(&raw)?;
        Ok(parsed.normalized(lang))
    }

    /// Clamps numeric settings to safe operating ranges and fills empty reason strings.
    pub fn normalized(mut self, lang: ServerLanguage) -> Self {
        self.report_cooldown_secs = self.report_cooldown_secs.min(86_400);
        self.recent_player_window_secs = self.recent_player_window_secs.clamp(30, 86_400);
        self.max_history_entries = self.max_history_entries.clamp(10, 100_000);
        self.max_closed_reports = self.max_closed_reports.clamp(10, 100_000);
        if self.default_mute_reason.trim().is_empty() {
            self.default_mute_reason = lang.tr("违反聊天规范", "Violating chat rules").to_string();
        }
        if self.default_tempban_reason.trim().is_empty() {
            self.default_tempban_reason = lang
                .tr("违反服务器规定", "Violating server rules")
                .to_string();
        }
        self
    }

    /// Resolves `default_mute_duration` into a [`ParsedDuration`], defaulting to [`ParsedDuration::Permanent`].
    pub fn default_mute_parsed_duration(&self) -> ParsedDuration {
        parse_duration(&self.default_mute_duration).unwrap_or(ParsedDuration::Permanent)
    }
}
