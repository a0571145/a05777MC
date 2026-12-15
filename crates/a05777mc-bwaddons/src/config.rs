//! Configuration schema for `a05777mc-bwaddons` loaded from `config/bwaddons.toml`.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Default relative path to the addons TOML config file.
pub const DEFAULT_BWADDONS_CONFIG_PATH: &str = "config/bwaddons.toml";

/// Declarative configuration for the 2 BedWars special gameplay modules (Quick Deposit, Rush).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BwAddonsConfig {
    pub quick_deposit_enabled: bool,
    pub rush: Vec<String>,
    pub fast_bridge_max_blocks: usize,
    pub fast_bridge_period_ticks: u64,
}

impl Default for BwAddonsConfig {
    fn default() -> Self {
        Self {
            quick_deposit_enabled: true,
            rush: vec![
                "rush_sunspire".to_string(),
                "rush_clockwork".to_string(),
                "rush_amber".to_string(),
                "rush_oasis_4v4".to_string(),
            ],
            fast_bridge_max_blocks: 5,
            fast_bridge_period_ticks: 2,
        }
    }
}

impl BwAddonsConfig {
    /// Clamps numeric gameplay parameters to safe bounds.
    ///
    /// - `fast_bridge_period_ticks`: `>= 1`
    pub fn sanitized(mut self) -> Self {
        self.fast_bridge_period_ticks = self.fast_bridge_period_ticks.max(1);
        self
    }

    /// Parses and sanitizes a [`BwAddonsConfig`] from a TOML string.
    pub fn from_toml_str(raw: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str::<Self>(raw)?.sanitized())
    }

    /// Loads and sanitizes config from `path`, falling back to defaults if the file does not exist.
    pub fn load_or_default(path: &Path) -> anyhow::Result<Self> {
        if !path.is_file() {
            return Ok(Self::default().sanitized());
        }
        let raw = std::fs::read_to_string(path)?;
        Self::from_toml_str(&raw)
    }

    /// Returns `true` if `arena_id` has Rush mode enabled.
    pub fn is_rush(&self, arena_id: &str) -> bool {
        self.rush.iter().any(|id| id.eq_ignore_ascii_case(arena_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitized_clamps_fast_bridge_period_ticks() {
        let cfg = BwAddonsConfig {
            fast_bridge_period_ticks: 0,
            ..BwAddonsConfig::default()
        }
        .sanitized();
        assert_eq!(cfg.fast_bridge_period_ticks, 1);

        let valid = BwAddonsConfig {
            fast_bridge_period_ticks: 4,
            ..BwAddonsConfig::default()
        }
        .sanitized();
        assert_eq!(valid.fast_bridge_period_ticks, 4);
    }

    #[test]
    fn from_toml_str_sanitizes_and_parses_values() {
        let raw = r#"
            quick_deposit_enabled = false
            rush = ["rush_sunspire"]
            fast_bridge_max_blocks = 7
            fast_bridge_period_ticks = 0
        "#;
        let cfg = BwAddonsConfig::from_toml_str(raw).unwrap();
        assert!(!cfg.quick_deposit_enabled);
        assert!(cfg.is_rush("rush_sunspire"));
        assert!(!cfg.is_rush("rush_clockwork"));
        assert_eq!(cfg.fast_bridge_max_blocks, 7);
        assert_eq!(cfg.fast_bridge_period_ticks, 1);
    }
}
