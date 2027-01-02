//! TOML configuration models for `a05777mc-replay`.

use a05777mc_types::{Location, ServerLanguage};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Default Chinese configuration file path.
pub const DEFAULT_CONFIG_PATH: &str = "config/replay.toml";
/// Default English configuration file path.
pub const DEFAULT_CONFIG_EN_PATH: &str = "config/replay.en.toml";
/// Default persistent replay archive directory.
pub const DEFAULT_DATA_DIR: &str = "data/replays";

/// Spawn coordinates and orientation for fallback lobby return.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpawnPoint {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    #[serde(default)]
    pub yaw: f32,
    #[serde(default)]
    pub pitch: f32,
}

impl SpawnPoint {
    pub const fn new(x: f64, y: f64, z: f64, yaw: f32, pitch: f32) -> Self {
        Self {
            x,
            y,
            z,
            yaw,
            pitch,
        }
    }

    pub const fn to_location(&self) -> Location {
        Location::new(self.x, self.y, self.z, self.yaw, self.pitch, true)
    }
}

impl Default for SpawnPoint {
    fn default() -> Self {
        Self::new(0.5, 65.0, 0.5, 0.0, 0.0)
    }
}

/// Top-level configuration for `a05777mc-replay`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReplayConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub record_duels: bool,
    #[serde(default = "default_true")]
    pub record_bedwars: bool,
    #[serde(default = "default_true")]
    pub record_skywars: bool,
    #[serde(default = "default_max_record_ticks")]
    pub max_record_ticks: u32,
    #[serde(default = "default_max_unlocked_replays")]
    pub max_unlocked_replays: usize,
    #[serde(default = "default_max_age_days")]
    pub max_age_days: u64,
    #[serde(default = "default_position_epsilon")]
    pub position_epsilon: f64,
    #[serde(default = "default_rotation_epsilon")]
    pub rotation_epsilon: f32,
    #[serde(default = "default_playback_speed")]
    pub default_playback_speed: f32,
    #[serde(default = "default_scrub_ticks")]
    pub scrub_ticks: u32,
    #[serde(default = "default_max_concurrent_playbacks")]
    pub max_concurrent_playbacks: usize,
    #[serde(default = "default_actionbar_interval")]
    pub actionbar_update_interval_ticks: u64,
    #[serde(default = "default_scoreboard_footer")]
    pub scoreboard_footer: String,
    #[serde(default = "default_fallback_lobby_world")]
    pub fallback_lobby_world: String,
    #[serde(default)]
    pub fallback_lobby_spawn: SpawnPoint,
}

const fn default_true() -> bool {
    true
}
const fn default_max_record_ticks() -> u32 {
    24_000
}
const fn default_max_unlocked_replays() -> usize {
    100
}
const fn default_max_age_days() -> u64 {
    7
}
const fn default_position_epsilon() -> f64 {
    0.002
}
const fn default_rotation_epsilon() -> f32 {
    0.5
}
const fn default_playback_speed() -> f32 {
    1.0
}
const fn default_scrub_ticks() -> u32 {
    200
}
const fn default_max_concurrent_playbacks() -> usize {
    32
}
const fn default_actionbar_interval() -> u64 {
    5
}
fn default_scoreboard_footer() -> String {
    "§etest.rustmc.dev".to_string()
}
fn default_fallback_lobby_world() -> String {
    "bw_lobby".to_string()
}

impl Default for ReplayConfig {
    fn default() -> Self {
        Self::default_for_language(ServerLanguage::Zh)
    }
}

impl ReplayConfig {
    /// Builds the default configuration localized for `lang`.
    pub fn default_for_language(_lang: ServerLanguage) -> Self {
        Self {
            enabled: default_true(),
            record_duels: default_true(),
            record_bedwars: default_true(),
            record_skywars: default_true(),
            max_record_ticks: default_max_record_ticks(),
            max_unlocked_replays: default_max_unlocked_replays(),
            max_age_days: default_max_age_days(),
            position_epsilon: default_position_epsilon(),
            rotation_epsilon: default_rotation_epsilon(),
            default_playback_speed: default_playback_speed(),
            scrub_ticks: default_scrub_ticks(),
            max_concurrent_playbacks: default_max_concurrent_playbacks(),
            actionbar_update_interval_ticks: default_actionbar_interval(),
            scoreboard_footer: default_scoreboard_footer(),
            fallback_lobby_world: default_fallback_lobby_world(),
            fallback_lobby_spawn: SpawnPoint::default(),
        }
    }

    /// Loads TOML configuration from `path` if present, otherwise returns `default_for_language(lang)`.
    pub fn load_or_default(path: &Path, lang: ServerLanguage) -> anyhow::Result<Self> {
        if !path.is_file() {
            return Ok(Self::default_for_language(lang));
        }
        let raw = std::fs::read_to_string(path)?;
        let parsed: Self = toml::from_str(&raw)?;
        Ok(parsed.normalized())
    }

    /// Clamps numeric fields to safe operating bounds.
    pub fn normalized(mut self) -> Self {
        self.max_record_ticks = self.max_record_ticks.clamp(20, 72_000);
        self.max_unlocked_replays = self.max_unlocked_replays.clamp(1, 10_000);
        self.max_age_days = self.max_age_days.clamp(1, 3650);
        if !self.position_epsilon.is_finite() || self.position_epsilon < 0.0 {
            self.position_epsilon = default_position_epsilon();
        }
        if !self.rotation_epsilon.is_finite() || self.rotation_epsilon < 0.0 {
            self.rotation_epsilon = default_rotation_epsilon();
        }
        if !self.default_playback_speed.is_finite() || self.default_playback_speed <= 0.0 {
            self.default_playback_speed = default_playback_speed();
        }
        self.default_playback_speed = self.default_playback_speed.clamp(0.25, 4.0);
        self.scrub_ticks = self.scrub_ticks.clamp(20, 6000);
        self.max_concurrent_playbacks = self.max_concurrent_playbacks.clamp(1, 256);
        self.actionbar_update_interval_ticks = self.actionbar_update_interval_ticks.clamp(1, 40);
        if self.fallback_lobby_world.trim().is_empty() {
            self.fallback_lobby_world = default_fallback_lobby_world();
        }
        if self.scoreboard_footer.trim().is_empty() {
            self.scoreboard_footer = default_scoreboard_footer();
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_files_parse_cleanly() {
        let zh = include_str!("../../../config/replay.toml");
        let en = include_str!("../../../config/replay.en.toml");
        let parsed_zh: ReplayConfig = toml::from_str(zh).expect("replay.toml must parse");
        let parsed_en: ReplayConfig = toml::from_str(en).expect("replay.en.toml must parse");
        assert_eq!(parsed_zh.max_record_ticks, 24_000);
        assert_eq!(parsed_en.max_record_ticks, 24_000);
        assert_eq!(parsed_zh.max_unlocked_replays, 100);
        assert_eq!(parsed_en.max_age_days, 7);
        assert!(parsed_zh.record_skywars);
        assert!(parsed_en.record_skywars);
        assert!(ReplayConfig::default().record_skywars);
        assert_eq!(parsed_zh.fallback_lobby_world, "bw_lobby");
        assert_eq!(parsed_en.fallback_lobby_world, "bw_lobby");
        assert_eq!(ReplayConfig::default().fallback_lobby_world, "bw_lobby");
        assert!(!zh.to_ascii_lowercase().contains("elo"));
        assert!(!en.to_ascii_lowercase().contains("elo"));
        assert!(!zh.contains("匹配机制"));
        assert!(
            !en.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
            "config/replay.en.toml must contain zero CJK characters"
        );
    }
}
