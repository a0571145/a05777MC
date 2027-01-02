//! 7-Mode 1v1/2v2 Duels plugin (`a05777mc-duels`) for a05777MC.
//!
//! Works as both a statically linked Rust crate (`rlib`) and a dynamically loaded
//! `cdylib` (`.so`/`.dylib`/`.dll`) plugin via `declare_plugin!(DuelsPlugin)`.

pub mod command;
pub mod config;
pub mod gui;
pub mod i18n;
pub mod kit;
pub mod kit_editor;
pub mod match_state;
pub mod npc;
pub mod npc_skins;
pub mod pearl;
pub mod pool;
pub mod runtime;
pub mod spectator;
pub mod stats;

pub use command::DuelCommand;
pub use config::{
    ArenaBoundsConfig, ArenaTemplateConfig, DuelsConfig, LobbyNpcConfig, SpawnPoint,
    DEFAULT_CONFIG_EN_PATH, DEFAULT_CONFIG_PATH, DEFAULT_DATA_PATH, DEFAULT_KITS_PATH,
};
pub use gui::{
    selector_action_for_slot, SelectorAction, DUELS_SELECTOR_ROWS, DUELS_SELECTOR_WINDOW_ID,
    SLOT_BOTTOM_CENTER, SLOT_BOW_1V1, SLOT_BOW_2V2, SLOT_BOXING_1V1, SLOT_BOXING_2V2,
    SLOT_BUILDUHC_1V1, SLOT_BUILDUHC_2V2, SLOT_CLASSIC_1V1, SLOT_CLASSIC_2V2, SLOT_COMBO_1V1,
    SLOT_COMBO_2V2, SLOT_KIT_EDITOR, SLOT_NODEBUFF_1V1, SLOT_NODEBUFF_2V2, SLOT_OP_1V1,
    SLOT_OP_2V2, SLOT_WATCH_REPLAYS,
};
pub use kit::{
    build_bow_kit, build_boxing_kit, build_builduhc_kit, build_classic_kit, build_combo_kit,
    build_golden_head, build_mode_kit, build_nodebuff_kit, build_op_kit,
    count_remaining_splash_heals, identity_layout, is_golden_head, is_queue_leave_item,
    is_valid_layout_bijection, prepare_player_for_duel, prepare_player_for_duel_with_layout,
    queue_leave_bed_item, reset_combat_modifiers, DuelMode, DuelTeam, QueueKey, TeamSize,
    BLOCK_COBBLESTONE, BLOCK_FIRE, BLOCK_LAVA_FLOWING, BLOCK_LAVA_STILL, BLOCK_OAK_PLANKS,
    BLOCK_OBSIDIAN, BLOCK_WATER_FLOWING, BLOCK_WATER_STILL, CLASSIC_FLINT_AND_STEEL_DAMAGE,
    CUSTOMIZABLE_SLOT_COUNT, HOTBAR_START, MAIN_INV_START, POTION_FIRE_RESISTANCE,
    POTION_SPLASH_HEALING_II, POTION_STRENGTH_II, POTION_SWIFTNESS_II, QUEUE_LEAVE_HOTBAR_SLOT,
    QUEUE_LEAVE_WINDOW_SLOT, SLOT_BOOTS, SLOT_CHESTPLATE, SLOT_HELMET, SLOT_LEGGINGS,
};
pub use kit_editor::{
    kit_picker_mode_for_slot, KitEditorSession, KitLayoutStorage, DUELS_KIT_EDITOR_ROWS,
    DUELS_KIT_EDITOR_WINDOW_ID, DUELS_KIT_PICKER_ROWS, DUELS_KIT_PICKER_WINDOW_ID,
    KIT_EDITOR_SLOT_CANCEL, KIT_EDITOR_SLOT_RESET, KIT_EDITOR_SLOT_SAVE,
};
pub use match_state::{DuelMatch, MatchId, MatchParticipant, MatchPhase, PendingChallenge};
pub use pearl::{ActiveDuelPearl, PearlImpact, OBJECT_TYPE_ENDER_PEARL, PEARL_LANDING_DAMAGE};
pub use pool::{ArenaPool, PooledArenaInstance};
pub use runtime::{DuelsRuntime, SpawnedDuelsNpc};
pub use spectator::{
    equip_spectator_tools, DUELS_SPECTATOR_TP_ROWS, DUELS_SPECTATOR_TP_WINDOW_ID,
    SPECTATOR_TOOL_COMPASS_SLOT, SPECTATOR_TOOL_LEAVE_BED_SLOT,
};
pub use stats::{
    compute_elo_delta, DuelsStorage, EloDelta, LeaderboardRow, ModeStats, PlayerDuelStats,
};

use a05777mc_bedwars_api::{BedwarsPlayerJoinArenaEvent, BedwarsReconnectEvent};
use a05777mc_plugin::{
    declare_plugin, BlockBreakEvent, BlockPlaceEvent, DuelsApi, EventPriority, InventoryClickEvent,
    InventoryCloseEvent, PlayerChatEvent, PlayerCommandPreprocessEvent, PlayerDamageEvent,
    PlayerDeathEvent, PlayerDropItemEvent, PlayerInteractEntityEvent, PlayerInteractEvent,
    PlayerItemConsumeEvent, PlayerMoveEvent, PlayerPickupItemEvent, PlayerQuitEvent,
    PlayerRespawnEvent, PlayerShootBowEvent, PlayerWorldChangeEvent, Plugin, PluginContext,
    PluginMetadata, PLUGIN_API_VERSION,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

/// 7-Mode 1v1/2v2 PvP Duels plugin for a05777MC.
pub struct DuelsPlugin {
    runtime: Arc<DuelsRuntime>,
    allow_data_dir_fallback: bool,
    load_from_disk_on_enable: bool,
}

impl Default for DuelsPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl DuelsPlugin {
    /// Creates a [`DuelsPlugin`] targeting default paths (`config/duels.toml`, `data/duels.json`,
    /// `data/duels_kits.json`) with dynamic `<data_dir>` fallback support for `cdylib` loading.
    pub fn new() -> Self {
        let storage = Arc::new(DuelsStorage::new(PathBuf::from(DEFAULT_DATA_PATH)));
        let kit_storage = Arc::new(KitLayoutStorage::new(PathBuf::from(DEFAULT_KITS_PATH)));
        Self {
            runtime: Arc::new(DuelsRuntime::with_kit_storage(
                DuelsConfig::default(),
                Some(PathBuf::from(DEFAULT_CONFIG_PATH)),
                storage,
                kit_storage,
            )),
            allow_data_dir_fallback: true,
            load_from_disk_on_enable: true,
        }
    }

    /// Creates a [`DuelsPlugin`] bound to explicit `config_path` and `data_path`.
    pub fn with_paths(config_path: PathBuf, data_path: PathBuf) -> Self {
        let cfg = DuelsConfig::load_or_default(&config_path, a05777mc_types::ServerLanguage::Zh)
            .unwrap_or_default();
        let storage = Arc::new(DuelsStorage::new(data_path));
        Self {
            runtime: Arc::new(DuelsRuntime::new(cfg, Some(config_path), storage)),
            allow_data_dir_fallback: false,
            load_from_disk_on_enable: true,
        }
    }

    /// Creates a [`DuelsPlugin`] with an explicit in-memory [`DuelsConfig`] and `data_path`.
    pub fn with_config(config: DuelsConfig, data_path: PathBuf) -> Self {
        let storage = Arc::new(DuelsStorage::new(data_path));
        Self {
            runtime: Arc::new(DuelsRuntime::new(config, None, storage)),
            allow_data_dir_fallback: false,
            load_from_disk_on_enable: false,
        }
    }

    /// Returns a handle to the live [`DuelsRuntime`].
    pub fn runtime(&self) -> Arc<DuelsRuntime> {
        Arc::clone(&self.runtime)
    }
}

fn extract_command_label(command_line: &str) -> &str {
    let trimmed = command_line.trim();
    let stripped = trimmed.strip_prefix('/').unwrap_or(trimmed).trim_start();
    stripped.split_whitespace().next().unwrap_or("")
}

impl Plugin for DuelsPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-duels".to_string(),
            name: "Duels".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "7-mode 1v1/2v2 PvP Duels plugin with custom kit editor, pooled arenas, party duels, and match replays".to_string(),
            // Soft integrations with BedWars, Lobby, Social, Replay, Auth, and Skins resolve
            // dynamically via ServiceRegistry/EventBus so standalone loading never fails.
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        self.runtime.set_language(lang);

        if self.load_from_disk_on_enable {
            if self.allow_data_dir_fallback {
                let data_dir_cfg = ctx.data_dir.join("duels.toml");
                let data_dir_data = ctx.data_dir.join("duels.json");
                let data_dir_kits = ctx.data_dir.join("duels_kits.json");
                if data_dir_cfg.is_file() {
                    *self.runtime.config_path.write() = Some(data_dir_cfg.clone());
                    self.runtime.storage.set_path(data_dir_data);
                    self.runtime.kit_storage.set_path(data_dir_kits);
                    match DuelsConfig::load_or_default(&data_dir_cfg, lang) {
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
                    match DuelsConfig::load_or_default(&chosen_path, lang) {
                        Ok(cfg) => *self.runtime.config.write() = cfg,
                        Err(err) => warn!("Failed to load {:?}: {err}", chosen_path),
                    }
                }
            } else if let Some(path) = self.runtime.config_path.read().clone() {
                match DuelsConfig::load_or_default(&path, lang) {
                    Ok(cfg) => *self.runtime.config.write() = cfg,
                    Err(err) => warn!("Failed to load {:?}: {err}", path),
                }
            }
        }

        if let Err(err) = self.runtime.storage.load() {
            warn!(
                "Failed to load persisted duels stats from {:?}: {err}",
                self.runtime.storage.path()
            );
        }
        if let Err(err) = self.runtime.kit_storage.load() {
            warn!(
                "Failed to load persisted duels kit layouts from {:?}: {err}",
                self.runtime.kit_storage.path()
            );
        }

        if !self.runtime.config.read().enabled {
            info!("a05777mc-duels disabled via config");
            return Ok(());
        }

        self.runtime.attach_services(Arc::clone(&ctx.services));

        // Register cross-DSO `Arc<dyn DuelsApi>` in `ServiceRegistry`.
        let duels_api: Arc<dyn DuelsApi> = Arc::clone(&self.runtime) as Arc<dyn DuelsApi>;
        ctx.services.register(duels_api);

        let prewarmed = self.runtime.prewarm_arenas(ctx.server.as_ref());
        self.runtime.spawn_lobby_npc(ctx.server.as_ref());

        // 1. Lobby NPC clicks & Adventure-mode spectator entity-interaction protection
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            ctx.register_listener::<PlayerInteractEntityEvent, _>(
                EventPriority::Normal,
                move |ev| {
                    rt.on_player_interact_entity(server.as_ref(), &services, ev);
                },
            );
        }

        // 2. Duels Chest GUIs (`60` Selector, `61` Kit Picker, `62` Kit Editor, `63` Spectator TP)
        //    and player inventory lock (`window_id == 0`) for Duels spectators
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            ctx.register_listener::<InventoryClickEvent, _>(EventPriority::Normal, move |ev| {
                match ev.window_id {
                    0 => {
                        rt.on_player_inventory_click(server.as_ref(), ev);
                    }
                    DUELS_SELECTOR_WINDOW_ID => {
                        rt.on_selector_click(server.as_ref(), &services, ev);
                    }
                    DUELS_KIT_PICKER_WINDOW_ID => {
                        rt.on_kit_picker_click(server.as_ref(), &services, ev);
                    }
                    DUELS_KIT_EDITOR_WINDOW_ID => {
                        rt.on_kit_editor_click(server.as_ref(), &services, ev);
                    }
                    DUELS_SPECTATOR_TP_WINDOW_ID => {
                        rt.on_spectator_tp_click(server.as_ref(), &services, ev);
                    }
                    _ => {}
                }
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener::<InventoryCloseEvent, _>(EventPriority::Monitor, move |ev| {
                match ev.window_id {
                    DUELS_SELECTOR_WINDOW_ID => {
                        rt.open_selectors.write().remove(&ev.uuid);
                    }
                    DUELS_KIT_PICKER_WINDOW_ID => {
                        rt.open_kit_pickers.write().remove(&ev.uuid);
                    }
                    DUELS_KIT_EDITOR_WINDOW_ID => {
                        rt.open_kit_editors.write().remove(&ev.uuid);
                    }
                    DUELS_SPECTATOR_TP_WINDOW_ID => {
                        rt.open_spectator_tps.write().remove(&ev.uuid);
                    }
                    _ => {}
                }
            });
        }

        // 3. Block place & break rules (Classic fire, BuildUHC building/liquids, arena protection)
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

        // 4a. Right-click Leave-Queue Red Bed in hotbar slot 7 (window slot 43):
        //     strictly AFTER AuthPlugin (Lowest) and strictly BEFORE LobbyPlugin (Normal)
        //     so right-clicking a lobby block while holding slot 7 cancels queue cleanly!
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerInteractEvent, _>(EventPriority::Low, move |ev| {
                rt.on_player_interact_queue_leave(server.as_ref(), ev);
            });
        }

        // 4b. Right-click item handling (Spectator tools, BuildUHC Golden Head, Pearls, Countdown guard)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerInteractEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_interact(server.as_ref(), ev);
            });
        }

        // 5. Combat protection, Bow melee cancellation, Boxing hit race, & Bow HP indicators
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

        // 6. Countdown freeze & void elimination
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerMoveEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_move(server.as_ref(), ev);
            });
        }

        // 7. Death & respawn routing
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

        // 8. Item drops, item pickups, bow shots, consumption guards, and spectator chat isolation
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

        // 9. Quit & unexpected world change cleanup/forfeit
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
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            ctx.register_listener::<PlayerWorldChangeEvent, _>(EventPriority::Monitor, move |ev| {
                rt.on_player_world_change_monitor(
                    server.as_ref(),
                    &services,
                    ev.uuid,
                    &ev.from_world,
                    &ev.to_world,
                );
            });
        }

        // 10. Auth mutual exclusion: block `/logout` & `/unregister` during any duel phase
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerCommandPreprocessEvent, _>(
                EventPriority::High,
                move |ev| {
                    if ev.cancelled {
                        return;
                    }
                    if rt.is_in_duel_or_spectating(ev.uuid) {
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

        // 11. BedWars mutual exclusion: cancel join/reconnect if in active duel; auto-dequeue if queued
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

        // 12. Schedulers: 20 Hz match tick + 5-tick NPC head tracking
        {
            let rt = Arc::clone(&self.runtime);
            ctx.schedule_timer(1, 1, move |server| {
                rt.tick(server);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            ctx.schedule_timer(5, 5, move |server| {
                rt.update_npc_look(server);
            });
        }

        // 13. `/duel` command
        ctx.register_command(Arc::new(DuelCommand {
            runtime: Arc::clone(&self.runtime),
        }));

        info!(
            arenas = self.runtime.config.read().arenas.len(),
            prewarmed,
            "a05777mc-duels enabled (7 PvP modes)"
        );
        Ok(())
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let _ = ctx.services.remove::<Arc<dyn DuelsApi>>();
        self.runtime.shutdown_all(ctx.server.as_ref());
        if let Err(err) = self.runtime.storage.save() {
            warn!("Failed to save duels stats during disable: {err}");
        }
        if let Err(err) = self.runtime.kit_storage.save() {
            warn!("Failed to save duels kit layouts during disable: {err}");
        }
        info!("a05777mc-duels disabled");
        Ok(())
    }
}

declare_plugin!(DuelsPlugin);
