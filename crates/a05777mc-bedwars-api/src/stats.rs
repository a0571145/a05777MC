//! Live arena/team snapshots, player statistics, leveling, and leaderboards.

use crate::models::{
    extract_english_arena_name, ArenaId, ArenaState, BedwarsMode, GamePhase, TeamColor, TrapType,
};
use chrono::{DateTime, Utc};
use a05777mc_types::ServerLanguage;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Read-only live snapshot of a team within a running arena.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSnapshot {
    pub color: TeamColor,
    pub alive_players: Vec<Uuid>,
    pub total_players: Vec<Uuid>,
    pub bed_alive: bool,
    pub eliminated: bool,
    pub forge_level: u8,
    pub sharpness: u8,
    pub protection: u8,
    pub haste: u8,
    pub heal_pool: bool,
    pub dragon_buff: bool,
    pub trap_queue: Vec<TrapType>,
}

/// Read-only live snapshot of an arena and all its teams.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArenaSnapshot {
    pub id: ArenaId,
    pub display_name: String,
    pub mode: BedwarsMode,
    pub state: ArenaState,
    pub phase: GamePhase,
    pub phase_remaining_secs: u64,
    pub countdown_secs: Option<u64>,
    pub player_count: usize,
    pub max_players: usize,
    pub spectator_count: usize,
    pub teams: Vec<TeamSnapshot>,
}

impl ArenaSnapshot {
    /// Returns the arena's display name localized for `lang`.
    pub fn localized_display_name(&self, lang: ServerLanguage) -> String {
        match lang {
            ServerLanguage::Zh => self.display_name.clone(),
            ServerLanguage::En => extract_english_arena_name(&self.id, &self.display_name),
        }
    }
}

/// Persistent lifetime BedWars statistics and Quick Buy layout for a player.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BedwarsPlayerStats {
    pub uuid: Uuid,
    pub username: String,
    pub kills: u64,
    pub final_kills: u64,
    pub deaths: u64,
    pub final_deaths: u64,
    pub beds_broken: u64,
    pub wins: u64,
    pub losses: u64,
    pub games_played: u64,
    pub winstreak: u64,
    pub best_winstreak: u64,
    pub coins: u64,
    pub xp: u64,
    pub level: u32,
    pub prestige: String,
    pub quick_buy: BTreeMap<usize, String>,
    #[serde(default)]
    pub quick_buy_customized: bool,
    pub updated_at: DateTime<Utc>,
}

impl Default for BedwarsPlayerStats {
    fn default() -> Self {
        Self {
            uuid: Uuid::nil(),
            username: String::new(),
            kills: 0,
            final_kills: 0,
            deaths: 0,
            final_deaths: 0,
            beds_broken: 0,
            wins: 0,
            losses: 0,
            games_played: 0,
            winstreak: 0,
            best_winstreak: 0,
            coins: 0,
            xp: 0,
            level: 1,
            prestige: prestige_for_level(1).to_string(),
            quick_buy: BTreeMap::new(),
            quick_buy_customized: false,
            updated_at: Utc::now(),
        }
    }
}

impl BedwarsPlayerStats {
    /// Creates a new level-1 stats record for `(uuid, username)`.
    pub fn new(uuid: Uuid, username: impl Into<String>) -> Self {
        Self {
            uuid,
            username: username.into(),
            ..Default::default()
        }
    }

    /// XP required to advance from `level` to `level + 1`.
    pub fn xp_for_next_level(level: u32) -> u64 {
        let within_prestige = level % 100;
        match within_prestige {
            1 => 500,
            2 => 1000,
            3 => 2000,
            4 => 3500,
            _ => 5000,
        }
    }

    /// Adds `amount` XP and advances `level` and `prestige` whenever thresholds are crossed.
    /// Returns the number of levels gained.
    pub fn add_xp(&mut self, amount: u64) -> u32 {
        self.xp = self.xp.saturating_add(amount);
        let mut gained = 0;
        loop {
            let needed = Self::xp_for_next_level(self.level);
            if self.xp >= needed {
                self.xp -= needed;
                self.level = self.level.saturating_add(1);
                gained += 1;
            } else {
                break;
            }
        }
        self.prestige = prestige_for_level(self.level).to_string();
        self.updated_at = Utc::now();
        gained
    }

    /// Final Kill / Death Ratio.
    pub fn fkdr(&self) -> f64 {
        if self.final_deaths == 0 {
            self.final_kills as f64
        } else {
            self.final_kills as f64 / self.final_deaths as f64
        }
    }

    /// Win / Loss Ratio.
    pub fn wlr(&self) -> f64 {
        if self.losses == 0 {
            self.wins as f64
        } else {
            self.wins as f64 / self.losses as f64
        }
    }

    /// Returns the prestige tier name for this player's level in `lang`.
    pub fn localized_prestige(&self, lang: ServerLanguage) -> &'static str {
        prestige_for_level_localized(self.level, lang)
    }
}

/// Returns the prestige tier name for a given BedWars star level (Simplified Chinese).
pub fn prestige_for_level(level: u32) -> &'static str {
    prestige_for_level_localized(level, ServerLanguage::Zh)
}

/// Returns the localized prestige tier name for a given BedWars star level (`Zh` or `En`).
pub fn prestige_for_level_localized(level: u32, lang: ServerLanguage) -> &'static str {
    match lang {
        ServerLanguage::Zh => match level {
            0..=99 => "石阶",
            100..=199 => "铁阶",
            200..=299 => "金阶",
            300..=399 => "钻阶",
            400..=499 => "绿宝阶",
            500..=599 => "蓝宝阶",
            600..=699 => "红宝阶",
            700..=799 => "水晶阶",
            800..=899 => "蛋白石阶",
            900..=999 => "紫水晶阶",
            _ => "彩虹阶",
        },
        ServerLanguage::En => match level {
            0..=99 => "Stone",
            100..=199 => "Iron",
            200..=299 => "Gold",
            300..=399 => "Diamond",
            400..=499 => "Emerald",
            500..=599 => "Sapphire",
            600..=699 => "Ruby",
            700..=799 => "Crystal",
            800..=899 => "Opal",
            900..=999 => "Amethyst",
            _ => "Rainbow",
        },
    }
}

/// Metrics available for BedWars leaderboard ranking.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaderboardMetric {
    Wins,
    FinalKills,
    BedsBroken,
    Kills,
    Level,
    Winstreak,
    Coins,
}

/// Single ranked entry returned by leaderboard queries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaderboardEntry {
    pub rank: usize,
    pub uuid: Uuid,
    pub username: String,
    pub value: u64,
    pub level: u32,
    pub prestige: String,
}
