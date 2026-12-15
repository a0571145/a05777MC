# BedWars Extension API (`a05777mc-bedwars-api`)

**English** | [简体中文](zh-CN/BEDWARS_API.md)

[`crates/a05777mc-bedwars-api`](../crates/a05777mc-bedwars-api/src/lib.rs) separates the BedWars public contract from the engine implementation. Addons depend only on `a05777mc-types`, `a05777mc-plugin`, and `a05777mc-bedwars-api` — never `a05777mc-bedwars` or `a05777mc-server` — keeping build times short for both static and dynamic plugins. For a complete in-repo example built on this crate, see [`a05777mc-bwaddons`](../crates/a05777mc-bwaddons/src/lib.rs) and [SPECIAL_PLUGINS.md](./SPECIAL_PLUGINS.md).

## 1. Obtaining `BedwarsApi`

During `on_enable`, `a05777mc-bedwars` registers `Arc<dyn BedwarsApi>` in `PluginContext::services` ([services.rs](../crates/a05777mc-plugin/src/services.rs)). External `.so` / `.dylib` / `.dll` plugins retrieve the same trait object through `ServiceRegistry`'s cross-library type lookup (see [PLUGIN_DEVELOPMENT.md](./PLUGIN_DEVELOPMENT.md#13-plugincontext-and-serviceregistry)).

### 1.1 Addon `Cargo.toml`

```toml
[package]
name = "my-bedwars-addon"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["rlib", "cdylib"]

[dependencies]
a05777mc-types = { path = "../crates/a05777mc-types" }
a05777mc-plugin = { path = "../crates/a05777mc-plugin" }
a05777mc-bedwars-api = { path = "../crates/a05777mc-bedwars-api" }
anyhow = "1"
```

### 1.2 Declaring Dependency and Fetching the Service

```rust
// Declare dependency on "a05777mc-bedwars" in PluginMetadata so it enables first:
dependencies: vec!["a05777mc-bedwars".to_string()],

// Fetch Arc<dyn BedwarsApi> inside on_enable(ctx):
let bw_api = ctx
    .services
    .get::<Arc<dyn BedwarsApi>>()
    .ok_or_else(|| anyhow::anyhow!("BedwarsApi service not registered"))?;
```

## 2. All 17 BedWars Events

Defined in [events.rs](../crates/a05777mc-bedwars-api/src/events.rs) and subscribed via `ctx.register_listener::<EventType, _>(priority, ...)`:

| Event Struct | `Cancellable` | Key Fields |
| :--- | :---: | :--- |
| `BedwarsPlayerJoinArenaEvent` | **Yes** | `arena_id`, `player_uuid`, `player_name`, `cancelled` |
| `BedwarsPlayerLeaveArenaEvent` | No | `arena_id`, `player_uuid`, `was_spectator` |
| `BedwarsArenaStateChangeEvent` | No | `arena_id`, `old_state: ArenaState`, `new_state: ArenaState` |
| `BedwarsGameStartEvent` | No | `arena_id`, `mode: BedwarsMode`, `teams: Vec<TeamColor>`, `player_count` |
| `BedwarsGameEndEvent` | No | `arena_id`, `winning_team: Option<TeamColor>`, `winners: Vec<Uuid>`, `duration_secs` |
| `BedwarsBedBreakEvent` | **Yes** | `arena_id`, `team: TeamColor`, `breaker_uuid`, `breaker_name`, `breaker_team: Option<TeamColor>`, `cancelled` |
| `BedwarsPlayerKillEvent` | No | `arena_id`, `victim_uuid`, `victim_name`, `victim_team`, `killer_uuid`, `killer_name`, `killer_team`, `cause: KillCause`, `is_final_kill: bool` |
| `BedwarsPlayerRespawnEvent` | No | `arena_id`, `player_uuid`, `team: TeamColor`, `spawn_location: Location` |
| `BedwarsTeamEliminatedEvent` | No | `arena_id`, `team: TeamColor`, `remaining_teams: Vec<TeamColor>` |
| `BedwarsShopPurchaseEvent` | **Yes** | `arena_id`, `player_uuid`, `item_id`, `display_name`, `currency: Currency`, `cost: u8`, `cancelled` |
| `BedwarsUpgradePurchaseEvent` | **Yes** | `arena_id`, `player_uuid`, `team: TeamColor`, `upgrade_id`, `new_level: u8`, `diamond_cost: u8`, `cancelled` |
| `BedwarsTrapTriggerEvent` | **Yes** | `arena_id`, `target_team: TeamColor`, `intruder_uuid`, `trap: TrapType`, `cancelled` |
| `BedwarsGeneratorSpawnEvent` | **Yes** | `arena_id`, `generator_type: GeneratorType`, `team: Option<TeamColor>`, `location`, `item: ItemStack`, `cancelled` |
| `BedwarsGeneratorUpgradeEvent` | No | `arena_id`, `generator_type: GeneratorType`, `new_tier: u8` |
| `BedwarsSpecialItemUseEvent` | **Yes** | `arena_id`, `player_uuid`, `kind: SpecialItemKind`, `location: Location`, `cancelled` |
| `BedwarsArenaResetEvent` | No | `arena_id`, `restored_blocks: usize` |
| `BedwarsReconnectEvent` | **Yes** | `arena_id`, `player_uuid`, `team: TeamColor`, `cancelled` |

## 3. `BedwarsApi` Method Reference

Full trait definition in [api.rs](../crates/a05777mc-bedwars-api/src/api.rs).

### 3.1 Matchmaking & Arena Control

| Method | Purpose |
| :--- | :--- |
| `join_arena(player_uuid, arena_id)` | Join an arena by exact ID. |
| `join_mode(player_uuid, mode)` | Match into the best waiting arena for `Solo`, `Doubles`, `Trios`, `Quads`, or `Custom` (`"4v4"`, `"rush"`). |
| `join_by_prefix(player_uuid, prefix)` | Join the fullest waiting/starting arena matching `prefix` or `<prefix>_*`. |
| `quick_join(player_uuid)` | Join the fullest waiting/starting arena across all modes. |
| `leave_arena(player_uuid)` | Leave the current arena and return to the lobby. |
| `rejoin_arena(player_uuid)` | Rejoin an active match within the reconnect grace window. |
| `spectate_arena(player_uuid, arena_id)` | Enter an arena as a spectator. |
| `force_start(arena_id)` / `force_stop(arena_id)` | Start immediately regardless of `min_players`, or force-stop and roll back. |

### 3.2 Queries, Stats, GUIs & Reload

| Method | Purpose |
| :--- | :--- |
| `arenas()` / `get_arena(arena_id)` | Return snapshots of all arenas or one arena. |
| `online_in_mode(mode)` / `total_playing()` | Count active players in one mode or across all BedWars arenas. |
| `player_arena(uuid)` / `player_team(uuid)` | Look up a player's current arena ID and team color. |
| `get_stats(uuid)` | Read `BedwarsPlayerStats` (`kills`, `final_kills`, `beds_broken`, `wins`, `winstreak`, `coins`, `xp`, `level`, `prestige`, `quick_buy`, etc.). |
| `top_leaderboard(metric, limit)` | Top players by `Wins`, `FinalKills`, `BedsBroken`, `Kills`, `Level`, `Winstreak`, or `Coins`. |
| `open_item_shop` / `open_upgrades_shop` / `open_quick_buy_editor` | Open BedWars GUIs programmatically for a player. |
| `register_arena(config)` / `reload_arenas()` | Register an arena at runtime or reload arena configs from disk. |

### 3.3 Extension Hooks (10)

All 10 registration methods on `BedwarsApi`:

- `register_shop_item(ShopItemDef)`
- `register_shop_category(Arc<dyn ShopCategoryProvider>)`
- `register_team_upgrade(Arc<dyn TeamUpgradeHandler>)`
- `register_trap_handler(Arc<dyn CustomTrapHandler>)`
- `register_special_item_handler(Arc<dyn SpecialItemHandler>)`
- `register_cosmetic_hook(Arc<dyn CosmeticHook>)`
- `register_scoreboard_provider(Arc<dyn ScoreboardProvider>)`
- `register_placeholder_provider(Arc<dyn PlaceholderProvider>)`
- `set_party_hook(Arc<dyn PartyHook>)`
- `set_stats_storage(Arc<dyn StatsStorageBackend>)`

### 3.4 Custom Mode & Per-Arena Helpers

These helpers support custom variants like Rush Mode (`a05777mc-bwaddons`) and ship with default trait implementations so custom `BedwarsApi` mocks do not break:

| Method | Purpose |
| :--- | :--- |
| `register_placed_block(arena_id, pos)` | Register a plugin-placed block in `ArenaBlockTracker` so players can break it and post-match rollback clears it. |
| `arena_team_beds(arena_id)` | Return `(TeamColor, bed_foot, bed_head)` for all active teams in the arena. |
| `set_team_forge_rates(arena_id, team, rates)` | Override iron/gold/emerald spawn intervals (ticks), amounts, and caps via `ForgeRatesOverride`. |
| `set_team_upgrade_level(arena_id, team, upgrade_id, level)` | Set a team upgrade level directly (for example, `"iron_forge"` to `4`). |
| `register_arena_shop_item(arena_ids, item)` | Inject a shop item into specific arenas without altering standard matches. |

## 4. Extension Traits & Structs

Defined in [extensions.rs](../crates/a05777mc-bedwars-api/src/extensions.rs) and [models.rs](../crates/a05777mc-bedwars-api/src/models.rs):

| Trait / Struct | Purpose | Key Methods / Fields |
| :--- | :--- | :--- |
| `ForgeRatesOverride` | Override one team's forge rates and caps | `iron_ticks`, `iron_amount`, `iron_cap`, `gold_ticks`, `gold_amount`, `gold_cap`, `emerald_ticks`, `emerald_amount`, `emerald_cap` |
| `ShopItemDef` | Add an item to an existing or custom tab | `id`, `category_id`, `display_name`, `item`, `currency`, `cost`, `slot`, `lore`, `team_colored`, `permanent` |
| `ShopCategoryProvider` | Dynamic custom shop tab and purchase logic | `category(player_uuid, team)`, `on_purchase(arena_id, player_uuid, item_id, server)` |
| `TeamUpgradeHandler` | Custom diamond team upgrade | `definition()`, `on_apply(arena_id, team, new_level, team_players, server)` |
| `CustomTrapHandler` | Custom base intrusion trap | `id`, `display_name`, `icon`, `description`, `on_trigger` |
| `SpecialItemHandler` | Custom tactical item behavior | `id`, `matches_item`, `on_use` |
| `StatsStorageBackend` | Swap stats persistence (SQLite/MySQL/Redis) | `load_stats`, `save_stats`, `top_leaderboard` |
| `CosmeticHook` | Kill effects, bed-break effects, victory dances | `on_kill_effect`, `on_bed_break_effect`, `on_victory_dance` |
| `ScoreboardProvider` | Replace the default in-game sidebar | `build_sidebar(snapshot, viewer_uuid, viewer_team, kills, final_kills, beds)` |
| `PlaceholderProvider` | Resolve custom placeholder keys | `resolve(player_uuid, placeholder)` |
| `PartyHook` | Integrate external party plugin | `party_members`, `party_leader` |

## 5. Complete Third-Party Addon Example

This standalone plugin adds a shop item, a custom base trap, bed-break/victory cosmetics, and a `BedwarsBedBreakEvent` listener:

```rust
use a05777mc_bedwars_api::{
    BedwarsApi, BedwarsBedBreakEvent, CosmeticHook, Currency, CustomTrapHandler, ShopItemDef,
    TeamColor,
};
use a05777mc_plugin::{
    declare_plugin, Cancellable, EventPriority, Plugin, PluginContext, PluginMetadata,
    ServerHandle, PLUGIN_API_VERSION,
};
use a05777mc_types::{ChatColor, ChatComponent, ItemStack, Location};
use std::sync::Arc;
use uuid::Uuid;

/// 1. Custom trap: slows intruders for 8 seconds and alerts defenders
struct FrostTrap;

impl CustomTrapHandler for FrostTrap {
    fn id(&self) -> &str {
        "frost_trap"
    }

    fn display_name(&self) -> &str {
        "§bFrost Trap"
    }

    fn icon(&self) -> ItemStack {
        ItemStack::new(79, 1, 0) // Ice block
    }

    fn description(&self) -> Vec<String> {
        vec!["§7Applies Slowness II for 8 seconds when triggered.".to_string()]
    }

    fn on_trigger(
        &self,
        _arena_id: &str,
        owning_team: TeamColor,
        intruder: Uuid,
        team_players: &[Uuid],
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        // Slowness (ID 2), level II (amplifier = 1), 160 ticks (8s)
        server.add_potion_effect(intruder, 2, 1, 160);
        let alert = ChatComponent::text(format!(
            "§b[Frost Trap] Triggered at {} base!",
            owning_team.display_name()
        ));
        for &mate in team_players {
            let _ = server.send_message(mate, alert.clone());
        }
        Ok(())
    }
}

/// 2. Custom cosmetics: bed-break particles and victory firework sounds
struct LightningCosmetics;

impl CosmeticHook for LightningCosmetics {
    fn on_kill_effect(
        &self,
        _arena_id: &str,
        _killer: Uuid,
        _victim: Uuid,
        _loc: Location,
        _is_final: bool,
        _server: &dyn ServerHandle,
    ) {
    }

    fn on_bed_break_effect(
        &self,
        _arena_id: &str,
        breaker: Uuid,
        _team: TeamColor,
        loc: Location,
        server: &dyn ServerHandle,
    ) {
        if let Some(world) = server.player_world(breaker) {
            server.spawn_particle(&world, 1, loc, (0.5, 0.5, 0.5), 0.1, 25);
        }
    }

    fn on_victory_dance(
        &self,
        _arena_id: &str,
        winners: &[Uuid],
        world: &str,
        server: &dyn ServerHandle,
    ) {
        for &winner in winners {
            if let Some(snap) = server.get_player(winner) {
                server.play_sound_world(world, "fireworks.launch", snap.location, 1.0, 1.0);
            }
        }
    }
}

/// 3. Main addon plugin
#[derive(Default)]
pub struct MyBedwarsAddon;

impl Plugin for MyBedwarsAddon {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "my-bedwars-addon".to_string(),
            name: "My BedWars Addon".to_string(),
            version: "0.1.0".to_string(),
            authors: vec!["Addon Author".to_string()],
            description: "Custom BedWars item, trap, bed-break listener & cosmetics".to_string(),
            dependencies: vec!["a05777mc-bedwars".to_string()],
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let bw_api = ctx
            .services
            .get::<Arc<dyn BedwarsApi>>()
            .ok_or_else(|| anyhow::anyhow!("BedwarsApi service not found"))?;

        bw_api.register_shop_item(ShopItemDef {
            id: "addon_golden_apple_pack".to_string(),
            category_id: "utility".to_string(),
            display_name: "§6Addon Golden Apple x2".to_string(),
            item: ItemStack::new(322, 2, 0),
            currency: Currency::Gold,
            cost: 5,
            slot: Some(25),
            lore: vec!["§7Two golden apples at a discount.".to_string()],
            team_colored: false,
            permanent: false,
        });

        bw_api.register_trap_handler(Arc::new(FrostTrap));
        bw_api.register_cosmetic_hook(Arc::new(LightningCosmetics));

        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<BedwarsBedBreakEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled() {
                let msg = ChatComponent::text(format!(
                    "[Addon] {} broke {}'s bed!",
                    ev.breaker_name,
                    ev.team.display_name()
                ))
                .color(ChatColor::Gold);
                let _ = server.send_message(ev.breaker_uuid, msg);
            }
        });

        Ok(())
    }
}

declare_plugin!(MyBedwarsAddon);
```
