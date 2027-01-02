//! Solo SkyWars plugin (`a05777mc-skywars`) for a05777MC.
//!
//! Works as both a statically linked Rust crate (`rlib`) and a dynamically loaded
//! `cdylib` (`.so`/`.dylib`/`.dll`) plugin via `declare_plugin!(SkywarsPlugin)`.

pub mod command;
pub mod config;
pub mod gui;
pub mod i18n;
pub mod kits;
pub mod loot;
pub mod match_state;
pub mod pearl;
pub mod perks;
pub mod pool;
pub mod runtime;
pub mod spectator;
pub mod stats;

#[cfg(test)]
mod tests;

pub use command::{SkywarsCommand, PERMISSION_SKYWARS_ADMIN};
pub use config::{
    default_arenas_for_language, default_island_chests, default_spawns, ArenaBoundsConfig,
    PerkUnlockGamesConfig, SkywarsArenaTemplate, SkywarsConfig, SpawnPoint,
    DEFAULT_CONFIG_EN_PATH, DEFAULT_CONFIG_PATH, DEFAULT_DATA_PATH,
};
pub use gui::{
    kit_for_slot, perk_for_slot, selector_action_for_slot, SelectorAction, KIT_GUI_SLOTS,
    PERK_GUI_SLOTS, SKYWARS_KIT_ROWS, SKYWARS_KIT_WINDOW_ID, SKYWARS_PERK_ROWS,
    SKYWARS_PERK_WINDOW_ID, SKYWARS_SELECTOR_ROWS, SKYWARS_SELECTOR_WINDOW_ID, SLOT_KIT_CLOSE,
    SLOT_MODE_INSANE, SLOT_MODE_NORMAL, SLOT_OPEN_KITS, SLOT_OPEN_PERKS, SLOT_PERK_CLOSE,
    SLOT_PERK_INFO, SLOT_VIEW_STATS, SLOT_WATCH_REPLAYS,
};
pub use kits::{
    equip_kit, equip_waiting_hotbar, SkywarsKit, SkywarsMode, BLOCK_ANVIL, BLOCK_CHEST,
    BLOCK_COAL_ORE, BLOCK_DIAMOND_ORE, BLOCK_ENCHANTING_TABLE, BLOCK_GLASS, BLOCK_IRON_ORE,
    BLOCK_TNT, DYE_GRAY, DYE_LAPIS, HOTBAR_START, ITEM_DYE, ITEM_EXP_BOTTLE, MAIN_INV_START,
    SLOT_BOOTS, SLOT_CHESTPLATE, SLOT_HELMET, SLOT_LEGGINGS, WAITING_SLOT_KIT_BOW,
    WAITING_SLOT_LEAVE_BED, WAITING_SLOT_PERK_BLAZE, WINDOW_ID_ANVIL, WINDOW_ID_ENCHANTING_TABLE,
};
pub use loot::{
    fill_arena_chests, generate_island_loot_bundle, generate_mid_chest_loot, scatter_into_chest,
    RefillStage, SkywarsRng, CHEST_SLOTS,
};
pub use match_state::{
    build_cage_batch, cage_block_positions, clear_all_cages_batch, clear_cage_batch, MatchId,
    MatchPhase, PendingRespawnTarget, SkywarsMatch, SkywarsParticipant,
    CAGE_DROP_FALL_IMMUNITY_TICKS, DOOM_DAMAGE_AMOUNT, DOOM_DAMAGE_INTERVAL_TICKS,
    DOOM_SAFE_RADIUS, EARLY_ABANDON_MIN_ACTIVE_TICKS, KILL_CREDIT_WINDOW_TICKS,
};
pub use pearl::{
    ActiveSkywarsPearl, ActiveSkywarsTnt, PearlImpact, TntDetonation, OBJECT_TYPE_ENDER_PEARL,
    OBJECT_TYPE_PRIMED_TNT, TNT_FUSE_TICKS,
};
pub use perks::{
    apply_arrow_hit_perks, apply_kill_perks, default_enabled_perks, pearl_landing_damage_for,
    ArrowPerkTriggers, SkywarsPerk, ARROW_RECOVERY_CHANCE_PERCENT, BLAZING_ARROWS_CHANCE_PERCENT,
    BLAZING_ARROWS_FIRE_TICKS, DEFAULT_PEARL_LANDING_DAMAGE, KILL_PERK_DURATION_TICKS,
};
pub use pool::{ArenaPool, PooledArenaInstance};
pub use runtime::SkywarsRuntime;
pub use spectator::{
    equip_spectator_tools, SKYWARS_SPECTATOR_TP_ROWS, SKYWARS_SPECTATOR_TP_WINDOW_ID,
    SPECTATOR_TOOL_COMPASS_SLOT, SPECTATOR_TOOL_LEAVE_BED_SLOT, SPECTATOR_TOOL_PLAY_AGAIN_SLOT,
};
pub use stats::{
    LeaderboardMetric, LeaderboardRow, PerkToggleOutcome, PlayerSkywarsStats, SkywarsStorage,
};

use a05777mc_bedwars_api::{BedwarsPlayerJoinArenaEvent, BedwarsReconnectEvent};
use a05777mc_plugin::{
    declare_plugin, BlockBreakEvent, BlockPlaceEvent, EventPriority, InventoryClickEvent,
    InventoryCloseEvent, PlayerChatEvent, PlayerCommandPreprocessEvent, PlayerDamageEvent,
    PlayerDeathEvent, PlayerDropItemEvent, PlayerInteractEntityEvent, PlayerInteractEvent,
    PlayerItemConsumeEvent, PlayerMoveEvent, PlayerPickupItemEvent, PlayerQuitEvent,
    PlayerRespawnEvent, PlayerShootBowEvent, PlayerWorldChangeEvent, Plugin, PluginContext,
    PluginMetadata, SkywarsApi, PLUGIN_API_VERSION,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

/// Built-in Solo SkyWars plugin for a05777MC.
pub struct SkywarsPlugin {
    runtime: Arc<SkywarsRuntime>,
    allow_data_dir_fallback: bool,
    load_from_disk_on_enable: bool,
}

impl Default for SkywarsPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl SkywarsPlugin {
    /// Creates a [`SkywarsPlugin`] targeting default paths (`config/skywars.toml` /
    /// `config/skywars.en.toml`, `data/skywars.json`) with `<data_dir>` fallback support.
    pub fn new() -> Self {
        let storage = Arc::new(SkywarsStorage::new(PathBuf::from(DEFAULT_DATA_PATH)));
        Self {
            runtime: Arc::new(SkywarsRuntime::new(
                SkywarsConfig::default(),
                Some(PathBuf::from(DEFAULT_CONFIG_PATH)),
                storage,
            )),
            allow_data_dir_fallback: true,
            load_from_disk_on_enable: true,
        }
    }

    /// Creates a [`SkywarsPlugin`] bound to explicit `config_path` and `data_path`.
    pub fn with_paths(config_path: PathBuf, data_path: PathBuf) -> Self {
        let cfg = SkywarsConfig::load_or_default(&config_path, a05777mc_types::ServerLanguage::Zh)
            .unwrap_or_default();
        let storage = Arc::new(SkywarsStorage::new(data_path));
        Self {
            runtime: Arc::new(SkywarsRuntime::new(cfg, Some(config_path), storage)),
            allow_data_dir_fallback: false,
            load_from_disk_on_enable: true,
        }
    }

    /// Creates a [`SkywarsPlugin`] with an explicit in-memory [`SkywarsConfig`] and `data_path`.
    pub fn with_config(config: SkywarsConfig, data_path: PathBuf) -> Self {
        let storage = Arc::new(SkywarsStorage::new(data_path));
        Self {
            runtime: Arc::new(SkywarsRuntime::new(config, None, storage)),
            allow_data_dir_fallback: false,
            load_from_disk_on_enable: false,
        }
    }

    /// Returns a handle to the live [`SkywarsRuntime`].
    pub fn runtime(&self) -> Arc<SkywarsRuntime> {
        Arc::clone(&self.runtime)
    }
}

fn extract_command_label(command_line: &str) -> &str {
    let trimmed = command_line.trim();
    let stripped = trimmed.strip_prefix('/').unwrap_or(trimmed).trim_start();
    stripped.split_whitespace().next().unwrap_or("")
}

impl Plugin for SkywarsPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-skywars".to_string(),
            name: "SkyWars".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "Solo SkyWars (Normal & Insane) with 8 free kits, 6 classic perks, tiered chest refills, glass cages, spectator tools, and replays".to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        self.runtime.set_language(lang);

        if self.load_from_disk_on_enable {
            if self.allow_data_dir_fallback {
                let data_dir_cfg = ctx.data_dir.join("skywars.toml");
                let data_dir_data = ctx.data_dir.join("skywars.json");
                if data_dir_cfg.is_file() {
                    *self.runtime.config_path.write() = Some(data_dir_cfg.clone());
                    self.runtime.storage.set_path(data_dir_data);
                    match SkywarsConfig::load_or_default(&data_dir_cfg, lang) {
                        Ok(cfg) => *self.runtime.config.write() = cfg,
                        Err(err) => warn!("Failed to load {:?}: {err}", data_dir_cfg),
                    }
                } else {
                    let chosen_path = if lang.is_en() && Path::new(DEFAULT_CONFIG_EN_PATH).is_file()
                    {
                        PathBuf::from(DEFAULT_CONFIG_EN_PATH)
                    } else {
                        PathBuf::from(DEFAULT_CONFIG_PATH)
                    };
                    *self.runtime.config_path.write() = Some(chosen_path.clone());
                    match SkywarsConfig::load_or_default(&chosen_path, lang) {
                        Ok(cfg) => *self.runtime.config.write() = cfg,
                        Err(err) => warn!("Failed to load {:?}: {err}", chosen_path),
                    }
                }
            } else if let Some(path) = self.runtime.config_path.read().clone() {
                match SkywarsConfig::load_or_default(&path, lang) {
                    Ok(cfg) => *self.runtime.config.write() = cfg,
                    Err(err) => warn!("Failed to load {:?}: {err}", path),
                }
            }
        }

        if let Err(err) = self.runtime.storage.load() {
            warn!(
                "Failed to load persisted skywars stats from {:?}: {err}",
                self.runtime.storage.path()
            );
        }

        if !self.runtime.config.read().enabled {
            info!("a05777mc-skywars disabled via config");
            return Ok(());
        }

        self.runtime.attach_services(Arc::clone(&ctx.services));

        // Register cross-DSO `Arc<dyn SkywarsApi>` in `ServiceRegistry`.
        let skywars_api: Arc<dyn SkywarsApi> = Arc::clone(&self.runtime) as Arc<dyn SkywarsApi>;
        ctx.services.register(skywars_api);

        let prewarmed = self.runtime.prewarm_arenas(ctx.server.as_ref());

        // 1. Disjoint SkyWars Chest GUIs (`90..=93`) + non-GUI inventory/container click lock
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            ctx.register_listener::<InventoryClickEvent, _>(EventPriority::Normal, move |ev| {
                match ev.window_id {
                    SKYWARS_SELECTOR_WINDOW_ID => {
                        rt.on_selector_click(server.as_ref(), &services, ev);
                    }
                    SKYWARS_KIT_WINDOW_ID => {
                        rt.on_kit_gui_click(server.as_ref(), &services, ev);
                    }
                    SKYWARS_PERK_WINDOW_ID => {
                        rt.on_perk_gui_click(server.as_ref(), &services, ev);
                    }
                    SKYWARS_SPECTATOR_TP_WINDOW_ID => {
                        rt.on_spectator_tp_click(server.as_ref(), &services, ev);
                    }
                    _ => rt.on_player_inventory_click(ev),
                }
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener::<InventoryCloseEvent, _>(EventPriority::Monitor, move |ev| {
                match ev.window_id {
                    SKYWARS_SELECTOR_WINDOW_ID => {
                        rt.open_selectors.write().remove(&ev.uuid);
                    }
                    SKYWARS_KIT_WINDOW_ID => {
                        rt.open_kit_guis.write().remove(&ev.uuid);
                    }
                    SKYWARS_PERK_WINDOW_ID => {
                        rt.open_perk_guis.write().remove(&ev.uuid);
                    }
                    SKYWARS_SPECTATOR_TP_WINDOW_ID => {
                        rt.open_spectator_tps.write().remove(&ev.uuid);
                    }
                    _ => {}
                }
            });
        }

        // 2. Block place/break (TNT priming, chest loot spill, ore auto-smelt, rollback tracking)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<BlockPlaceEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_block_place(server.as_ref(), ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<BlockBreakEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_block_break(server.as_ref(), ev);
            });
        }

        // 3. Interact (waiting cage tools, spectator tools, Ender Pearls) & entity protection
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerInteractEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_interact(server.as_ref(), ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener::<PlayerInteractEntityEvent, _>(
                EventPriority::Normal,
                move |ev| {
                    rt.on_player_interact_entity(ev);
                },
            );
        }

        // 4. Damage protection (waiting/countdown, cage-drop fall immunity) + kill credit & arrow perks
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener::<PlayerDamageEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_damage(ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerDamageEvent, _>(EventPriority::Monitor, move |ev| {
                rt.on_player_damage_monitor(server.as_ref(), ev);
            });
        }

        // 5. Movement (waiting cage containment, void elimination)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerMoveEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_move(server.as_ref(), ev);
            });
        }

        // 6. Death & respawn (land death drops + soft spectator transition)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerDeathEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_death(server.as_ref(), ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerRespawnEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_respawn(server.as_ref(), ev);
            });
        }

        // 7. Drop/pickup/bow/consume guards & spectator chat isolation
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerDropItemEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_drop_item(server.as_ref(), ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerPickupItemEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_pickup_item(server.as_ref(), ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener::<PlayerShootBowEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_shoot_bow(ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener::<PlayerItemConsumeEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_item_consume(ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerChatEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_spectator_chat(server.as_ref(), ev);
            });
        }

        // 8. Quit & unmanaged PlayerWorldChangeEvent cleanup (EventPriority::Low)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerQuitEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_quit(server.as_ref(), ev.uuid);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerWorldChangeEvent, _>(EventPriority::Low, move |ev| {
                rt.on_player_world_change(server.as_ref(), ev.uuid, &ev.from_world, &ev.to_world);
            });
        }

        // 9. Auth mutual exclusion: block `/logout` & `/unregister` while in SkyWars
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerCommandPreprocessEvent, _>(
                EventPriority::High,
                move |ev| {
                    if ev.cancelled {
                        return;
                    }
                    if rt.is_in_skywars(ev.uuid) {
                        let label = extract_command_label(&ev.command_line);
                        if label.eq_ignore_ascii_case("logout")
                            || label.eq_ignore_ascii_case("unregister")
                        {
                            ev.cancelled = true;
                            let _ = server
                                .send_message(ev.uuid, i18n::err_logout_blocked(server.language()));
                        }
                    }
                },
            );
        }

        // 10. BedWars mutual exclusion
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<BedwarsPlayerJoinArenaEvent, _>(
                EventPriority::High,
                move |ev| {
                    rt.on_bedwars_join_arena(server.as_ref(), ev.player_uuid, &mut ev.cancelled);
                },
            );
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<BedwarsReconnectEvent, _>(EventPriority::High, move |ev| {
                rt.on_bedwars_join_arena(server.as_ref(), ev.player_uuid, &mut ev.cancelled);
            });
        }

        // 11. 20 Hz match tick scheduler
        {
            let rt = Arc::clone(&self.runtime);
            ctx.schedule_timer(1, 1, move |server| {
                rt.tick(server);
            });
        }

        // 12. `/sw` command (alias `skywars`)
        ctx.register_command(Arc::new(SkywarsCommand {
            runtime: Arc::clone(&self.runtime),
        }));

        info!(
            arenas = self.runtime.config.read().arenas.len(),
            prewarmed,
            "a05777mc-skywars enabled (Solo Normal & Insane)"
        );
        Ok(())
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let _ = ctx.services.remove::<Arc<dyn SkywarsApi>>();
        self.runtime.shutdown_all(ctx.server.as_ref());
        self.runtime.storage.shutdown_and_flush();
        *self.runtime.services.write() = None;
        info!("a05777mc-skywars disabled");
        Ok(())
    }
}

declare_plugin!(SkywarsPlugin);
