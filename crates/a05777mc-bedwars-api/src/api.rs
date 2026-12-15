//! Primary service trait [`BedwarsApi`] registered by `a05777mc-bedwars` in
//! [`a05777mc_plugin::ServiceRegistry`].

use crate::extensions::{
    CosmeticHook, CustomTrapHandler, PartyHook, PlaceholderProvider, ScoreboardProvider,
    ShopCategoryProvider, ShopItemDef, SpecialItemHandler, StatsStorageBackend, TeamUpgradeHandler,
};
use crate::models::{ArenaConfig, ArenaId, ArenaState, BedwarsMode, ForgeRatesOverride, TeamColor};
use crate::stats::{ArenaSnapshot, BedwarsPlayerStats, LeaderboardEntry, LeaderboardMetric};
use a05777mc_types::{BlockPos, Location};
use std::sync::Arc;
use uuid::Uuid;

/// Commercial BedWars public service API exposed via `ServiceRegistry`.
pub trait BedwarsApi: Send + Sync {
    // ---- Arena Lifecycle & Matchmaking ----

    /// Joins `player_uuid` into the specific arena `arena_id`.
    fn join_arena(&self, player_uuid: Uuid, arena_id: &str) -> anyhow::Result<()>;

    /// Finds the best waiting/starting arena matching `mode` and joins `player_uuid`.
    fn join_mode(&self, player_uuid: Uuid, mode: BedwarsMode) -> anyhow::Result<ArenaId>;

    /// Joins the most populated active waiting/starting arena across all modes.
    fn quick_join(&self, player_uuid: Uuid) -> anyhow::Result<ArenaId>;

    /// Removes `player_uuid` from their current arena and returns them to the lobby.
    fn leave_arena(&self, player_uuid: Uuid) -> anyhow::Result<()>;

    /// Reconnects `player_uuid` to a running match within the reconnect grace window.
    fn rejoin_arena(&self, player_uuid: Uuid) -> anyhow::Result<ArenaId>;

    /// Transfers `player_uuid` into `arena_id` as a spectator.
    fn spectate_arena(&self, player_uuid: Uuid, arena_id: &str) -> anyhow::Result<()>;

    /// Forces an arena to start immediately regardless of minimum player count.
    fn force_start(&self, arena_id: &str) -> anyhow::Result<()>;

    /// Forces an active arena to end and reset.
    fn force_stop(&self, arena_id: &str) -> anyhow::Result<()>;

    // ---- Live Queries ----

    /// Returns snapshots of all configured arenas.
    fn arenas(&self) -> Vec<ArenaSnapshot>;

    /// Returns a snapshot of `arena_id`, if it exists.
    fn get_arena(&self, arena_id: &str) -> Option<ArenaSnapshot>;

    /// Counts total players currently in arenas of `mode`.
    fn online_in_mode(&self, mode: BedwarsMode) -> usize;

    /// Counts total players across all BedWars arenas.
    fn total_playing(&self) -> usize;

    /// Returns the arena ID `player_uuid` is currently playing or spectating in.
    fn player_arena(&self, player_uuid: Uuid) -> Option<ArenaId>;

    /// Returns the [`TeamColor`] assigned to `player_uuid` in their current arena.
    fn player_team(&self, player_uuid: Uuid) -> Option<TeamColor>;

    /// Loads or retrieves cached lifetime stats for `player_uuid`.
    fn get_stats(&self, player_uuid: Uuid) -> Option<BedwarsPlayerStats>;

    /// Returns top `limit` players sorted by `metric`.
    fn top_leaderboard(
        &self,
        metric: LeaderboardMetric,
        limit: usize,
    ) -> Vec<LeaderboardEntry>;

    // ---- Shop / GUI Openers ----

    /// Opens the BedWars Item Shop chest GUI for `player_uuid`.
    fn open_item_shop(&self, player_uuid: Uuid) -> anyhow::Result<()>;

    /// Opens the BedWars Team Upgrades & Traps chest GUI for `player_uuid`.
    fn open_upgrades_shop(&self, player_uuid: Uuid) -> anyhow::Result<()>;

    /// Opens the per-player Quick Buy slot editor GUI for `player_uuid`.
    fn open_quick_buy_editor(&self, player_uuid: Uuid) -> anyhow::Result<()>;

    // ---- Extension Registration Hooks ----

    /// Registers an additional shop item into an existing or custom category.
    fn register_shop_item(&self, item: ShopItemDef);

    /// Registers a dynamic custom shop category tab.
    fn register_shop_category(&self, provider: Arc<dyn ShopCategoryProvider>);

    /// Registers a custom team upgrade handler.
    fn register_team_upgrade(&self, handler: Arc<dyn TeamUpgradeHandler>);

    /// Registers a custom base trap handler.
    fn register_trap_handler(&self, handler: Arc<dyn CustomTrapHandler>);

    /// Registers a custom special tactical item handler.
    fn register_special_item_handler(&self, handler: Arc<dyn SpecialItemHandler>);

    /// Registers a cosmetic kill / bed-break / victory dance hook.
    fn register_cosmetic_hook(&self, hook: Arc<dyn CosmeticHook>);

    /// Registers a custom sidebar scoreboard provider overriding the built-in sidebar.
    fn register_scoreboard_provider(&self, provider: Arc<dyn ScoreboardProvider>);

    /// Registers a custom placeholder resolver.
    fn register_placeholder_provider(&self, provider: Arc<dyn PlaceholderProvider>);

    /// Installs an external party integration hook.
    fn set_party_hook(&self, hook: Arc<dyn PartyHook>);

    /// Installs an external persistent stats storage backend.
    fn set_stats_storage(&self, backend: Arc<dyn StatsStorageBackend>);

    /// Dynamically registers a new arena configuration at runtime.
    fn register_arena(&self, config: ArenaConfig) -> anyhow::Result<()>;

    /// Reloads arena configurations from disk and returns the number loaded.
    fn reload_arenas(&self) -> anyhow::Result<usize>;

    // ---- Special-Mode & Addon Helpers (Step 1 Extensions) ----

    /// Registers a plugin-placed block in `arena_id` so players can break it and arena reset rolls it back.
    fn register_placed_block(&self, _arena_id: &str, _pos: BlockPos) -> bool {
        false
    }

    /// Registers a batch of plugin-placed blocks in `arena_id` under a single lock acquisition
    /// so players can break them and arena reset rolls them back.
    fn register_placed_blocks_batch(
        &self,
        arena_id: &str,
        positions: &[BlockPos],
    ) -> anyhow::Result<()> {
        for &pos in positions {
            let _ = self.register_placed_block(arena_id, pos);
        }
        Ok(())
    }

    /// Returns `(team_color, bed_foot, bed_head)` for every active team in `arena_id`.
    fn arena_team_beds(&self, _arena_id: &str) -> Vec<(TeamColor, BlockPos, BlockPos)> {
        Vec::new()
    }

    /// Overrides the per-team forge spawn intervals, amounts, and caps in `arena_id`.
    fn set_team_forge_rates(
        &self,
        _arena_id: &str,
        _team: TeamColor,
        _rates: ForgeRatesOverride,
    ) -> bool {
        false
    }

    /// Sets a team upgrade tier (e.g., `"iron_forge"`, `"sharpness"`, `"reinforced_armor"`) in `arena_id`.
    fn set_team_upgrade_level(
        &self,
        _arena_id: &str,
        _team: TeamColor,
        _upgrade_id: &str,
        _level: u8,
    ) -> bool {
        false
    }

    /// Registers a shop item scoped exclusively to the listed `arena_ids`.
    fn register_arena_shop_item(&self, _arena_ids: Vec<String>, _item: ShopItemDef) {}

    /// Returns the world name configured for `arena_id`, if registered.
    fn arena_world(&self, _arena_id: &str) -> Option<String> {
        None
    }

    /// Returns `(bounds_min, bounds_max)` for `arena_id`, if registered.
    fn arena_bounds(&self, _arena_id: &str) -> Option<(BlockPos, BlockPos)> {
        None
    }

    /// Returns `(team_color, spawn, forge)` for every team in `arena_id`.
    fn arena_team_spawns(&self, _arena_id: &str) -> Vec<(TeamColor, Location, Location)> {
        Vec::new()
    }

    /// Returns `true` if `player_uuid` is currently spectating a BedWars match.
    fn is_player_spectator(&self, _player_uuid: Uuid) -> bool {
        false
    }

    /// Returns `true` if `pos` in `arena_id` is currently tracked as a player-placed block.
    fn is_block_player_placed(&self, _arena_id: &str, _pos: BlockPos) -> bool {
        false
    }

    /// Records combat damage credit (`victim` last damaged by `attacker`) in `arena_id`,
    /// e.g. for addon-driven void or knockback kill attribution.
    fn record_combat_credit(&self, _arena_id: &str, _victim: Uuid, _attacker: Uuid) {}

    /// Returns `true` if `pos` in `arena_id` is inside a protected BedWars placement zone
    /// (out-of-bounds, spawn, forge, NPC, generator, or active bed).
    fn is_protected_placement(&self, _arena_id: &str, _pos: BlockPos) -> bool {
        false
    }

    /// Joins the most populated waiting/starting arena matching `prefix` (`id == prefix` or `id` starts with `prefix_`).
    fn join_by_prefix(&self, player_uuid: Uuid, prefix: &str) -> anyhow::Result<ArenaId> {
        let lower = prefix.trim().to_ascii_lowercase();
        let prefix_underscore = format!("{lower}_");
        let chosen = self
            .arenas()
            .into_iter()
            .filter(|snap| {
                matches!(snap.state, ArenaState::Waiting | ArenaState::Starting)
                    && snap.player_count < snap.max_players
                    && {
                        let id_lower = snap.id.to_ascii_lowercase();
                        id_lower == lower || id_lower.starts_with(&prefix_underscore)
                    }
            })
            .max_by_key(|snap| (snap.player_count, std::cmp::Reverse(snap.id.clone())))
            .map(|snap| snap.id)
            .ok_or_else(|| anyhow::anyhow!("未找到前缀为 '{prefix}' 的可用房间"))?;
        self.join_arena(player_uuid, &chosen)?;
        Ok(chosen)
    }
}

/// Globally unique 128-bit cross-DSO schema identifier for `dyn BedwarsApi`
/// (from which `Arc<dyn BedwarsApi>` derives its cross-DSO service schema ID).
pub const BEDWARS_API_SCHEMA_ID: u128 = 0x7b4c_9e2a_51d0_4f83_a619_3c8e_02f4_9b51;

// SAFETY: `a05777mc-plugin`'s `build.rs` hashes `a05777mc-bedwars-api/src` and `Cargo.toml`
// (along with `a05777mc-plugin`, `a05777mc-types`, and workspace `Cargo.lock`) into
// `PLUGIN_ABI_FINGERPRINT`, guaranteeing that any two DSOs matching `PLUGIN_ABI_FINGERPRINT`
// compiled the exact same `BedwarsApi` trait definition, vtable layout, and ABI.
// `Arc<dyn BedwarsApi>` automatically implements `CrossDsoService` via `a05777mc-plugin`'s
// blanket `Arc<T: CrossDsoService + ?Sized>` impl.
unsafe impl a05777mc_plugin::CrossDsoService for dyn BedwarsApi {
    const SCHEMA_ID: u128 = BEDWARS_API_SCHEMA_ID;
}
