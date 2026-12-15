//! Core gameplay constants, identifiers, states, and player abilities for Minecraft 1.8.9.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Minecraft 1.8.9 protocol version number.
pub const PROTOCOL_VERSION_1_8_9: i32 = 47;

/// Human-readable Minecraft 1.8.9 version string.
pub const MC_VERSION_1_8_9: &str = "1.8.9";

/// Unique entity identifier used across packets and world state.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct EntityId(pub i32);

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Player game mode.
#[repr(u8)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameMode {
    #[default]
    Survival = 0,
    Creative = 1,
    Adventure = 2,
    Spectator = 3,
}

impl GameMode {
    /// Converts a protocol gamemode byte (`0..=3`) into a [`GameMode`].
    pub const fn from_u8(val: u8) -> Option<Self> {
        match val {
            0 => Some(Self::Survival),
            1 => Some(Self::Creative),
            2 => Some(Self::Adventure),
            3 => Some(Self::Spectator),
            _ => None,
        }
    }

    /// Returns the protocol gamemode byte (`0..=3`).
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Parses a gamemode from its name, shorthand, or numeric string (case-insensitive).
    pub fn from_str_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "survival" | "s" | "0" => Some(Self::Survival),
            "creative" | "c" | "1" => Some(Self::Creative),
            "adventure" | "a" | "2" => Some(Self::Adventure),
            "spectator" | "sp" | "3" => Some(Self::Spectator),
            _ => None,
        }
    }
}

/// World difficulty level.
#[repr(u8)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Difficulty {
    Peaceful = 0,
    Easy = 1,
    #[default]
    Normal = 2,
    Hard = 3,
}

impl Difficulty {
    /// Converts a protocol difficulty byte (`0..=3`) into a [`Difficulty`].
    pub const fn from_u8(val: u8) -> Option<Self> {
        match val {
            0 => Some(Self::Peaceful),
            1 => Some(Self::Easy),
            2 => Some(Self::Normal),
            3 => Some(Self::Hard),
            _ => None,
        }
    }

    /// Returns the protocol difficulty byte (`0..=3`).
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Parses a difficulty from its name, shorthand, or numeric string (case-insensitive).
    pub fn from_str_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "peaceful" | "p" | "0" => Some(Self::Peaceful),
            "easy" | "e" | "1" => Some(Self::Easy),
            "normal" | "n" | "2" => Some(Self::Normal),
            "hard" | "h" | "3" => Some(Self::Hard),
            _ => None,
        }
    }
}

/// World dimension identifier.
#[repr(i8)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dimension {
    Nether = -1,
    #[default]
    Overworld = 0,
    End = 1,
}

impl Dimension {
    /// Converts a protocol dimension byte (`-1..=1`) into a [`Dimension`].
    pub const fn from_i8(val: i8) -> Option<Self> {
        match val {
            -1 => Some(Self::Nether),
            0 => Some(Self::Overworld),
            1 => Some(Self::End),
            _ => None,
        }
    }

    /// Returns the protocol dimension byte (`-1..=1`).
    pub const fn as_i8(self) -> i8 {
        self as i8
    }
}

/// Packed Minecraft 1.8.9 block state: `(block_id << 4) | (metadata & 0x0F)`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct BlockState(pub u16);

impl BlockState {
    /// Air block state (`id = 0, meta = 0`).
    pub const AIR: Self = Self(0);

    /// Packs a 12-bit block ID and 4-bit metadata into a [`BlockState`].
    pub const fn new(id: u16, meta: u8) -> Self {
        Self((id << 4) | ((meta as u16) & 0x0F))
    }

    /// Extracts the block ID (`state >> 4`).
    pub const fn block_id(self) -> u16 {
        self.0 >> 4
    }

    /// Extracts the 4-bit metadata (`state & 0x0F`).
    pub const fn metadata(self) -> u8 {
        (self.0 & 0x0F) as u8
    }

    /// Returns `true` if this block state represents air (`block_id == 0`).
    pub const fn is_air(self) -> bool {
        self.block_id() == 0
    }
}

/// Player movement/ability flags and speeds (Protocol 47 packet `0x39`).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlayerAbilities {
    pub invulnerable: bool,
    pub flying: bool,
    pub allow_flying: bool,
    pub creative_mode: bool,
    pub flying_speed: f32,
    pub walking_speed: f32,
}

impl Default for PlayerAbilities {
    fn default() -> Self {
        Self {
            invulnerable: false,
            flying: false,
            allow_flying: false,
            creative_mode: false,
            flying_speed: 0.05,
            walking_speed: 0.1,
        }
    }
}

impl PlayerAbilities {
    /// Encodes boolean ability flags into the protocol bitmask byte.
    pub const fn flags_byte(&self) -> u8 {
        let mut flags = 0u8;
        if self.invulnerable {
            flags |= 0x01;
        }
        if self.flying {
            flags |= 0x02;
        }
        if self.allow_flying {
            flags |= 0x04;
        }
        if self.creative_mode {
            flags |= 0x08;
        }
        flags
    }

    /// Decodes [`PlayerAbilities`] from a protocol bitmask byte and speeds.
    pub const fn from_flags_byte(flags: u8, flying_speed: f32, walking_speed: f32) -> Self {
        Self {
            invulnerable: (flags & 0x01) != 0,
            flying: (flags & 0x02) != 0,
            allow_flying: (flags & 0x04) != 0,
            creative_mode: (flags & 0x08) != 0,
            flying_speed,
            walking_speed,
        }
    }

    /// Returns the default [`PlayerAbilities`] associated with a [`GameMode`].
    pub const fn from_gamemode(mode: GameMode) -> Self {
        match mode {
            GameMode::Survival | GameMode::Adventure => Self {
                invulnerable: false,
                flying: false,
                allow_flying: false,
                creative_mode: false,
                flying_speed: 0.05,
                walking_speed: 0.1,
            },
            GameMode::Creative => Self {
                invulnerable: true,
                flying: false,
                allow_flying: true,
                creative_mode: true,
                flying_speed: 0.05,
                walking_speed: 0.1,
            },
            GameMode::Spectator => Self {
                invulnerable: true,
                flying: true,
                allow_flying: true,
                creative_mode: false,
                flying_speed: 0.05,
                walking_speed: 0.1,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_state_packing() {
        let wool_red = BlockState::new(35, 14);
        assert_eq!(wool_red.block_id(), 35);
        assert_eq!(wool_red.metadata(), 14);
        assert_eq!(wool_red.0, (35 << 4) | 14);
        assert!(!wool_red.is_air());
        assert!(BlockState::AIR.is_air());
    }

    #[test]
    fn gamemode_and_abilities() {
        assert_eq!(GameMode::from_str_name("Creative"), Some(GameMode::Creative));
        assert_eq!(GameMode::from_str_name("sp"), Some(GameMode::Spectator));
        assert_eq!(GameMode::from_u8(2), Some(GameMode::Adventure));
        assert_eq!(GameMode::from_u8(9), None);

        let creative = PlayerAbilities::from_gamemode(GameMode::Creative);
        assert_eq!(creative.flags_byte(), 0x01 | 0x04 | 0x08);
        assert_eq!(
            PlayerAbilities::from_flags_byte(creative.flags_byte(), 0.05, 0.1),
            creative
        );
    }

    #[test]
    fn difficulty_and_dimension() {
        for i in 0..=3 {
            assert_eq!(Difficulty::from_u8(i).unwrap().as_u8(), i);
        }
        assert_eq!(Difficulty::from_u8(4), None);
        assert_eq!(Difficulty::from_str_name("peaceful"), Some(Difficulty::Peaceful));
        assert_eq!(Difficulty::from_str_name("Easy"), Some(Difficulty::Easy));
        assert_eq!(Difficulty::from_str_name(" NORMAL "), Some(Difficulty::Normal));
        assert_eq!(Difficulty::from_str_name("HARD"), Some(Difficulty::Hard));
        assert_eq!(Difficulty::from_str_name("p"), Some(Difficulty::Peaceful));
        assert_eq!(Difficulty::from_str_name("e"), Some(Difficulty::Easy));
        assert_eq!(Difficulty::from_str_name("n"), Some(Difficulty::Normal));
        assert_eq!(Difficulty::from_str_name("h"), Some(Difficulty::Hard));
        assert_eq!(Difficulty::from_str_name("0"), Some(Difficulty::Peaceful));
        assert_eq!(Difficulty::from_str_name("3"), Some(Difficulty::Hard));
        assert_eq!(Difficulty::from_str_name("4"), None);
        assert_eq!(Difficulty::from_str_name("insane"), None);

        for i in -1..=1 {
            assert_eq!(Dimension::from_i8(i).unwrap().as_i8(), i);
        }
        assert_eq!(Dimension::from_i8(2), None);
    }
}
