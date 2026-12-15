//! Third-party extension traits and descriptors for extending BedWars shops, upgrades,
//! traps, special items, storage backends, cosmetics, scoreboards, placeholders, and parties.

use crate::models::{Currency, TeamColor};
use crate::stats::{ArenaSnapshot, BedwarsPlayerStats, LeaderboardEntry, LeaderboardMetric};
use a05777mc_plugin::ServerHandle;
use a05777mc_types::{ItemStack, Location};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Declarative definition for a shop item (built-in or addon-registered).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShopItemDef {
    pub id: String,
    pub category_id: String,
    pub display_name: String,
    pub item: ItemStack,
    pub currency: Currency,
    pub cost: u8,
    pub slot: Option<usize>,
    pub lore: Vec<String>,
    pub team_colored: bool,
    pub permanent: bool,
}

/// Declarative definition for a shop category tab and its items.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShopCategoryDef {
    pub id: String,
    pub title: String,
    pub icon: ItemStack,
    pub slot: usize,
    pub items: Vec<ShopItemDef>,
}

/// Addon-provided dynamic shop category.
pub trait ShopCategoryProvider: Send + Sync {
    /// Builds the category descriptor and items for `player_uuid` on `team`.
    fn category(&self, player_uuid: Uuid, team: TeamColor) -> ShopCategoryDef;

    /// Handles a purchase of `item_id` from this category; returns `true` if handled.
    fn on_purchase(
        &self,
        arena_id: &str,
        player_uuid: Uuid,
        item_id: &str,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<bool>;
}

/// Declarative definition for a custom team upgrade.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomTeamUpgradeDef {
    pub id: String,
    pub display_name: String,
    pub icon: ItemStack,
    pub slot: usize,
    pub max_level: u8,
    pub costs: Vec<u8>,
    pub description: Vec<String>,
}

/// Addon-provided team upgrade handler.
pub trait TeamUpgradeHandler: Send + Sync {
    /// Returns the upgrade descriptor (cost tiers, slot, icon, max level).
    fn definition(&self) -> CustomTeamUpgradeDef;

    /// Applies `new_level` to `team` and its `team_players`.
    fn on_apply(
        &self,
        arena_id: &str,
        team: TeamColor,
        new_level: u8,
        team_players: &[Uuid],
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()>;
}

/// Addon-provided custom base trap handler.
pub trait CustomTrapHandler: Send + Sync {
    /// Unique trap identifier.
    fn id(&self) -> &str;

    /// Display name shown in the upgrades GUI and alerts.
    fn display_name(&self) -> &str;

    /// GUI icon item.
    fn icon(&self) -> ItemStack;

    /// Lore description lines.
    fn description(&self) -> Vec<String>;

    /// Executes trap effects when `intruder` enters `owning_team`'s base.
    fn on_trigger(
        &self,
        arena_id: &str,
        owning_team: TeamColor,
        intruder: Uuid,
        team_players: &[Uuid],
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()>;
}

/// Addon-provided handler for custom tactical/special items.
pub trait SpecialItemHandler: Send + Sync {
    /// Unique special item identifier.
    fn id(&self) -> &str;

    /// Returns `true` if clicking `item` should trigger this handler.
    fn matches_item(&self, item: &ItemStack) -> bool;

    /// Executes the item action; returns `true` if one item should be consumed from the player's hand.
    fn on_use(
        &self,
        arena_id: &str,
        player_uuid: Uuid,
        team: TeamColor,
        location: Location,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<bool>;
}

/// Pluggable persistence backend for player stats and leaderboards (JSON, SQLite, MySQL, etc.).
pub trait StatsStorageBackend: Send + Sync {
    /// Loads existing stats for `uuid` or creates a fresh default record for `(uuid, username)`.
    fn load_stats(&self, uuid: Uuid, username: &str) -> anyhow::Result<BedwarsPlayerStats>;

    /// Persists updated stats for a player.
    fn save_stats(&self, stats: &BedwarsPlayerStats) -> anyhow::Result<()>;

    /// Returns top `limit` leaderboard entries ranked descending by `metric`.
    fn top_leaderboard(
        &self,
        metric: LeaderboardMetric,
        limit: usize,
    ) -> anyhow::Result<Vec<LeaderboardEntry>>;
}

/// Hook for cosmetic effects (kill effects, bed-break animations, victory dances).
pub trait CosmeticHook: Send + Sync {
    /// Invoked when `killer` eliminates `victim` at `loc`.
    fn on_kill_effect(
        &self,
        arena_id: &str,
        killer: Uuid,
        victim: Uuid,
        loc: Location,
        is_final: bool,
        server: &dyn ServerHandle,
    );

    /// Invoked when `breaker` destroys `team`'s bed at `loc`.
    fn on_bed_break_effect(
        &self,
        arena_id: &str,
        breaker: Uuid,
        team: TeamColor,
        loc: Location,
        server: &dyn ServerHandle,
    );

    /// Invoked for `winners` after victory in `world`.
    fn on_victory_dance(
        &self,
        arena_id: &str,
        winners: &[Uuid],
        world: &str,
        server: &dyn ServerHandle,
    );
}

/// Custom sidebar scoreboard renderer for an active arena.
pub trait ScoreboardProvider: Send + Sync {
    /// Returns `(title, lines)` to display to `viewer_uuid`.
    fn build_sidebar(
        &self,
        snapshot: &ArenaSnapshot,
        viewer_uuid: Uuid,
        viewer_team: Option<TeamColor>,
        viewer_kills: u32,
        viewer_final_kills: u32,
        viewer_beds: u32,
    ) -> (String, Vec<String>);
}

/// Custom placeholder expansion provider (e.g., `"bw_level"`, `"bw_wins"`).
pub trait PlaceholderProvider: Send + Sync {
    /// Resolves `placeholder` for `player_uuid`, returning `None` if unhandled.
    fn resolve(&self, player_uuid: Uuid, placeholder: &str) -> Option<String>;
}

/// Integration hook for external party plugins to keep party members on the same team.
pub trait PartyHook: Send + Sync {
    /// Returns all online UUIDs in the party containing `leader_or_member`, if in a party.
    fn party_members(&self, leader_or_member: Uuid) -> Option<Vec<Uuid>>;

    /// Returns the party leader UUID for `member`, if in a party.
    fn party_leader(&self, member: Uuid) -> Option<Uuid>;
}
