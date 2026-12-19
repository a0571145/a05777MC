//! Anticheat check identifiers, violation payloads, and punishment actions.

use a05777mc_types::{Location, ServerLanguage};
use serde::{Deserialize, Serialize};
use std::fmt;
use uuid::Uuid;

/// All 14 commercial anticheat checks implemented in `a05777mc-anticheat`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum CheckType {
    Fly,
    Speed,
    NoFall,
    Phase,
    Timer,
    Step,
    Velocity,
    Reach,
    KillAura,
    AutoClicker,
    Scaffold,
    FastBreak,
    BedFucker,
    BadPackets,
}

impl CheckType {
    /// Total number of anticheat checks in [`CheckType::ALL`].
    pub const COUNT: usize = 14;

    /// Complete ordered list of all 14 checks.
    pub const ALL: [CheckType; Self::COUNT] = [
        Self::Fly,
        Self::Speed,
        Self::NoFall,
        Self::Phase,
        Self::Timer,
        Self::Step,
        Self::Velocity,
        Self::Reach,
        Self::KillAura,
        Self::AutoClicker,
        Self::Scaffold,
        Self::FastBreak,
        Self::BedFucker,
        Self::BadPackets,
    ];

    /// Dense zero-based index (`0..CheckType::COUNT`) matching [`CheckType::ALL`].
    pub const fn index(self) -> usize {
        match self {
            Self::Fly => 0,
            Self::Speed => 1,
            Self::NoFall => 2,
            Self::Phase => 3,
            Self::Timer => 4,
            Self::Step => 5,
            Self::Velocity => 6,
            Self::Reach => 7,
            Self::KillAura => 8,
            Self::AutoClicker => 9,
            Self::Scaffold => 10,
            Self::FastBreak => 11,
            Self::BedFucker => 12,
            Self::BadPackets => 13,
        }
    }

    /// Canonical lowercase configuration key matching `AnticheatConfig.checks`.
    pub const fn config_key(self) -> &'static str {
        match self {
            Self::Fly => "fly",
            Self::Speed => "speed",
            Self::NoFall => "nofall",
            Self::Phase => "phase",
            Self::Timer => "timer",
            Self::Step => "step",
            Self::Velocity => "velocity",
            Self::Reach => "reach",
            Self::KillAura => "killaura",
            Self::AutoClicker => "autoclicker",
            Self::Scaffold => "scaffold",
            Self::FastBreak => "fastbreak",
            Self::BedFucker => "bedfucker",
            Self::BadPackets => "badpackets",
        }
    }

    /// Human-readable English check name.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Fly => "Fly",
            Self::Speed => "Speed",
            Self::NoFall => "NoFall",
            Self::Phase => "Phase",
            Self::Timer => "Timer",
            Self::Step => "Step",
            Self::Velocity => "Velocity",
            Self::Reach => "Reach",
            Self::KillAura => "KillAura",
            Self::AutoClicker => "AutoClicker",
            Self::Scaffold => "Scaffold",
            Self::FastBreak => "FastBreak",
            Self::BedFucker => "BedFucker",
            Self::BadPackets => "BadPackets",
        }
    }

    /// Localized Chinese display name for staff alerts and admin commands.
    pub const fn display_name_zh(&self) -> &'static str {
        match self {
            Self::Fly => "飞行 (Fly)",
            Self::Speed => "加速 (Speed)",
            Self::NoFall => "无摔落伤害 (NoFall)",
            Self::Phase => "穿墙 (Phase)",
            Self::Timer => "变速 (Timer)",
            Self::Step => "跨步 (Step)",
            Self::Velocity => "反击退 (Velocity)",
            Self::Reach => "长臂攻击 (Reach)",
            Self::KillAura => "杀戮光环 (KillAura)",
            Self::AutoClicker => "连点器 (AutoClicker)",
            Self::Scaffold => "自动搭路 (Scaffold)",
            Self::FastBreak => "快速挖掘 (FastBreak)",
            Self::BedFucker => "隔墙挖床 (BedFucker)",
            Self::BadPackets => "异常发包 (BadPackets)",
        }
    }

    /// Returns the localized display name for `lang` (`Zh` or `En`).
    pub const fn localized_name(self, lang: ServerLanguage) -> &'static str {
        match lang {
            ServerLanguage::Zh => self.display_name_zh(),
            ServerLanguage::En => self.display_name(),
        }
    }

    /// Parses a check config key or name (case-insensitive) into a [`CheckType`].
    pub fn from_config_key(s: &str) -> Option<Self> {
        Self::from_name(s)
    }

    /// Parses a check name (case-insensitive) into a [`CheckType`].
    pub fn from_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "fly" => Some(Self::Fly),
            "speed" => Some(Self::Speed),
            "nofall" | "no_fall" => Some(Self::NoFall),
            "phase" => Some(Self::Phase),
            "timer" => Some(Self::Timer),
            "step" => Some(Self::Step),
            "velocity" | "antikb" => Some(Self::Velocity),
            "reach" => Some(Self::Reach),
            "killaura" | "kill_aura" => Some(Self::KillAura),
            "autoclicker" | "auto_clicker" => Some(Self::AutoClicker),
            "scaffold" => Some(Self::Scaffold),
            "fastbreak" | "fast_break" => Some(Self::FastBreak),
            "bedfucker" | "bed_fucker" => Some(Self::BedFucker),
            "badpackets" | "bad_packets" => Some(Self::BadPackets),
            _ => None,
        }
    }
}

impl fmt::Display for CheckType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name_zh())
    }
}

/// Generic player-facing kick message emitted by the anticheat.
///
/// Intentionally omits the specific check name, violation level (VL), and technical detail
/// so cheat developers cannot probe individual detection rules. Detailed diagnostics remain
/// in server console logs and staff `/ac alerts`.
#[inline]
pub const fn generic_kick_message(lang: ServerLanguage) -> &'static str {
    match lang {
        ServerLanguage::Zh => "§c你已被踢出服务器。\n§7原因：§f疑似作弊",
        ServerLanguage::En => {
            "§cYou have been kicked from this server.\n§7Reason: §fSuspected cheating"
        }
    }
}

/// Generic player-facing ban disconnect message emitted by the anticheat.
///
/// Intentionally omits the specific check name, violation level (VL), and technical detail.
#[inline]
pub const fn generic_ban_message(lang: ServerLanguage) -> &'static str {
    match lang {
        ServerLanguage::Zh => "§c你已被永久封禁。\n§7原因：§f疑似作弊",
        ServerLanguage::En => {
            "§cYou have been permanently banned from this server.\n§7Reason: §fSuspected cheating"
        }
    }
}

/// Generic ban reason stored in `banned-players.json` and displayed in `/banlist` or on
/// reconnect for anticheat-issued bans (strictly omits check name, VL, and technical detail).
#[inline]
pub const fn generic_ban_reason(lang: ServerLanguage) -> &'static str {
    match lang {
        ServerLanguage::Zh => "疑似作弊",
        ServerLanguage::En => "Suspected cheating",
    }
}

/// Enforcement action produced when a check triggers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ViolationAction {
    None,
    Alert,
    Cancel,
    Setback(Location),
    Kick(String),
    Ban(String),
}

/// Detailed violation record emitted by [`crate::AnticheatEngine`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CheckViolation {
    pub player_uuid: Uuid,
    pub player_name: String,
    pub check: CheckType,
    pub vl: f64,
    pub added_vl: f64,
    pub max_vl: f64,
    pub detail: String,
    pub action: ViolationAction,
    pub cancelled: bool,
    pub setback_to: Option<Location>,
}

impl CheckViolation {
    /// Formats a standardized staff alert line in Simplified Chinese (default).
    pub fn format_staff_alert(&self) -> String {
        self.format_staff_alert_localized(ServerLanguage::Zh)
    }

    /// Formats a standardized staff alert line for the given [`ServerLanguage`].
    pub fn format_staff_alert_localized(&self, lang: ServerLanguage) -> String {
        match lang {
            ServerLanguage::Zh => format!(
                "§c§l[反作弊] §f{} §7触发 §e{} §7(VL: {:.1}/{:.1}) §8- {}",
                self.player_name,
                self.check.display_name_zh(),
                self.vl,
                self.max_vl,
                self.detail
            ),
            ServerLanguage::En => format!(
                "§c§l[AntiCheat] §f{} §7failed §e{} §7(VL: {:.1}/{:.1}) §8- {}",
                self.player_name,
                self.check.display_name(),
                self.vl,
                self.max_vl,
                self.detail
            ),
        }
    }
}

/// Minecraft 1.8.9–26.4+ `PlayerDigging` (`0x07`) status constants.
pub mod dig_status {
    pub const START: u8 = 0;
    pub const CANCEL: u8 = 1;
    pub const FINISH: u8 = 2;
    pub const DROP_STACK: u8 = 3;
    pub const DROP_ITEM: u8 = 4;
    pub const RELEASE_USE_ITEM: u8 = 5;
    pub const SWAP_ITEM_WITH_OFFHAND: u8 = 6;
    /// MC 1.21.11+ (protocol `>= 774`) spear stab action.
    pub const STAB: u8 = 7;
}
