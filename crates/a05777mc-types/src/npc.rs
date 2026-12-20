//! Shared NPC and hologram specifications used across server, lobby, BedWars, and plugin APIs.

use crate::position::Location;
use serde::{Deserialize, Serialize};

fn default_true() -> bool {
    true
}

fn default_npc_scale() -> f32 {
    1.0
}

fn is_default_npc_scale(value: &f32) -> bool {
    (*value - 1.0).abs() <= 1e-4
}

/// Specification for a clickable/interactive fake-player NPC with optional skin and hologram lines.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NpcSpec {
    pub id: String,
    pub name: String,
    pub world: String,
    pub location: Location,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin_signature: Option<String>,
    #[serde(default)]
    pub hologram_lines: Vec<String>,
    #[serde(default = "default_true")]
    pub look_at_players: bool,
    /// Visual entity scale (`0.0625..=16.0`), applied via `minecraft:scale` on 1.20.5+ (`protocol >= 766`).
    #[serde(
        default = "default_npc_scale",
        skip_serializing_if = "is_default_npc_scale"
    )]
    pub scale: f32,
}

impl NpcSpec {
    /// Creates a new [`NpcSpec`] with `look_at_players` enabled and no skin/hologram overrides.
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        world: impl Into<String>,
        location: Location,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            world: world.into(),
            location,
            skin_value: None,
            skin_signature: None,
            hologram_lines: Vec::new(),
            look_at_players: true,
            scale: 1.0,
        }
    }
}

/// Specification for a multi-line floating hologram in a world.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HologramSpec {
    pub id: String,
    pub world: String,
    pub location: Location,
    #[serde(default)]
    pub lines: Vec<String>,
}

impl HologramSpec {
    /// Creates a new [`HologramSpec`].
    pub fn new(
        id: impl Into<String>,
        world: impl Into<String>,
        location: Location,
        lines: Vec<String>,
    ) -> Self {
        Self {
            id: id.into(),
            world: world.into(),
            location,
            lines,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npc_and_hologram_roundtrip() {
        let npc = NpcSpec::new(
            "bw_solo",
            "§e§lBedWars Solo",
            "lobby",
            Location::new(10.5, 64.0, -4.5, 180.0, 0.0, true),
        );
        let json = serde_json::to_string(&npc).unwrap();
        let parsed: NpcSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, npc);
        assert!(parsed.look_at_players);

        let holo = HologramSpec::new(
            "welcome",
            "lobby",
            Location::new(0.5, 66.0, 0.5, 0.0, 0.0, false),
            vec!["§bWelcome to a05777MC".to_string()],
        );
        let hjson = serde_json::to_string(&holo).unwrap();
        let hparsed: HologramSpec = serde_json::from_str(&hjson).unwrap();
        assert_eq!(hparsed, holo);
    }
}
