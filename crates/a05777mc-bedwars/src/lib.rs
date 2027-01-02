//! Commercial-grade Hypixel/BedWars1058-class BedWars plugin for a05777MC (`rlib` + `cdylib`).

pub mod arena;
pub mod commands;
pub mod manager;
pub mod npc_skins;
pub mod shop;
pub mod special_items;
pub mod stats;
pub mod upgrades;

pub use crate::shop::BEDWARS_SPECTATOR_TP_WINDOW_ID;

use crate::commands::BedwarsCommand;
use crate::manager::BedwarsManager;
use crate::stats::FileStatsStorage;
use parking_lot::Mutex;
use a05777mc_bedwars_api::{BedwarsApi, BedwarsGlobalConfig};
use a05777mc_plugin::{
    declare_plugin, BlockBreakEvent, BlockPlaceEvent, Cancellable, EventPriority,
    InventoryClickEvent, InventoryCloseEvent, PlayerChatEvent, PlayerDamageEvent, PlayerDeathEvent,
    PlayerDropItemEvent, PlayerInteractEntityEvent, PlayerInteractEvent, PlayerItemConsumeEvent,
    PlayerMoveEvent, PlayerPickupItemEvent, PlayerQuitEvent, PlayerRespawnEvent,
    PlayerWorldChangeEvent, Plugin, PluginContext, PluginMetadata, PLUGIN_API_VERSION,
};
use std::path::PathBuf;
use std::sync::Arc;

/// a05777MC Commercial BedWars Plugin (`id = "a05777mc-bedwars"`).
#[derive(Default)]
pub struct BedwarsPlugin {
    manager: Mutex<Option<Arc<BedwarsManager>>>,
    config_root: Mutex<Option<PathBuf>>,
}

impl BedwarsPlugin {
    /// Creates a new [`BedwarsPlugin`] using the working directory to locate `config/bedwars/`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a new [`BedwarsPlugin`] loading `config/bedwars/` relative to `config_root`.
    pub fn with_config_root(config_root: impl Into<PathBuf>) -> Self {
        Self {
            manager: Mutex::new(None),
            config_root: Mutex::new(Some(config_root.into())),
        }
    }

    /// Returns a handle to the active [`BedwarsManager`] once enabled.
    pub fn manager(&self) -> Option<Arc<BedwarsManager>> {
        self.manager.lock().clone()
    }
}

impl Plugin for BedwarsPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-bedwars".to_string(),
            name: "BedWars".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "Multi-arena BedWars engine with item shops, team upgrades, traps, special items, arena rollback, and stats"
                .to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let root = self
            .config_root
            .lock()
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));

        let global_path = root.join("config/bedwars/bedwars.toml");
        let global: BedwarsGlobalConfig = if global_path.is_file() {
            let raw = std::fs::read_to_string(&global_path)?;
            toml::from_str(&raw)?
        } else {
            BedwarsGlobalConfig::default()
        };

        let stats_path = {
            let p = PathBuf::from(&global.stats_file);
            if p.is_absolute() {
                p
            } else {
                ctx.data_dir.join(p)
            }
        };
        let storage = Arc::new(FileStatsStorage::open(stats_path)?);
        let manager = Arc::new(BedwarsManager::new(
            global,
            storage,
            Arc::clone(&ctx.events),
            Arc::clone(&ctx.server),
        ));
        manager.set_config_root(root);
        manager.set_services(Arc::clone(&ctx.services));
        let loaded_arenas = manager.load_from_disk()?;

        // Register `Arc<dyn BedwarsApi>` in the cross-`cdylib` ServiceRegistry
        let api_service: Arc<dyn BedwarsApi> = Arc::clone(&manager) as Arc<dyn BedwarsApi>;
        ctx.services.register_scoped(&ctx.plugin_id, api_service);

        // Register `/bw` command suite
        ctx.register_command(Arc::new(BedwarsCommand::new(Arc::clone(&manager))));

        // Event bindings
        let mgr_quit = Arc::clone(&manager);
        ctx.register_listener::<PlayerQuitEvent, _>(EventPriority::Normal, move |ev| {
            mgr_quit.on_player_quit(ev.uuid);
        });

        // Clean up unmanaged departures (e.g. external `/tp` out of a BedWars arena world) at
        // `EventPriority::Low` BEFORE `LobbyPlugin`'s `EventPriority::High` listener equips
        // the lobby hotbar/scoreboard/Adventure state.
        let mgr_world = Arc::clone(&manager);
        ctx.register_listener::<PlayerWorldChangeEvent, _>(EventPriority::Low, move |ev| {
            mgr_world.on_player_world_change(ev.uuid, &ev.from_world, &ev.to_world);
        });

        let mgr_move = Arc::clone(&manager);
        ctx.register_listener::<PlayerMoveEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled() && mgr_move.on_player_move(ev.uuid, ev.to) {
                ev.set_cancelled(true);
            }
        });

        let mgr_break = Arc::clone(&manager);
        ctx.register_listener::<BlockBreakEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled() && mgr_break.on_block_break(ev.uuid, ev.pos, ev.previous_state) {
                ev.set_cancelled(true);
            }
        });

        let mgr_place = Arc::clone(&manager);
        ctx.register_listener::<BlockPlaceEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled() && mgr_place.on_block_place(ev.uuid, ev.pos, ev.new_state) {
                ev.set_cancelled(true);
            }
        });

        let mgr_npc = Arc::clone(&manager);
        ctx.register_listener::<PlayerInteractEntityEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled() {
                let handled = if ev.is_attack {
                    mgr_npc.on_interact_entity_attack(ev.uuid, ev.target_entity_id)
                } else {
                    mgr_npc.on_interact_entity(ev.uuid, ev.target_entity_id)
                };
                if handled {
                    ev.set_cancelled(true);
                }
            }
        });

        let mgr_interact = Arc::clone(&manager);
        ctx.register_listener::<PlayerInteractEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled()
                && ev.is_right_click
                && mgr_interact.on_player_interact_with_block(
                    ev.uuid,
                    ev.item.as_ref(),
                    ev.clicked_block,
                    ev.face,
                )
            {
                ev.set_cancelled(true);
            }
        });

        let mgr_consume = Arc::clone(&manager);
        ctx.register_listener::<PlayerItemConsumeEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled() && mgr_consume.on_player_item_consume(ev.uuid, ev.slot, &ev.item)
            {
                ev.set_cancelled(true);
            }
        });

        let mgr_drop = Arc::clone(&manager);
        ctx.register_listener::<PlayerDropItemEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled() && mgr_drop.on_player_drop_item(ev.uuid, &ev.item) {
                ev.set_cancelled(true);
            }
        });

        let mgr_pickup_guard = Arc::clone(&manager);
        ctx.register_listener::<PlayerPickupItemEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled() && mgr_pickup_guard.should_cancel_player_pickup(ev.uuid, &ev.item)
            {
                ev.set_cancelled(true);
            }
        });

        let mgr_pickup_split = Arc::clone(&manager);
        ctx.register_listener::<PlayerPickupItemEvent, _>(EventPriority::Monitor, move |ev| {
            if !ev.is_cancelled() && !ev.item.is_empty() {
                mgr_pickup_split.on_player_pickup_item_commit(ev.uuid, ev.entity_id, &ev.item);
            }
        });

        let mgr_click = Arc::clone(&manager);
        ctx.register_listener::<InventoryClickEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled()
                && mgr_click.on_inventory_click_with_item(
                    ev.uuid,
                    ev.window_id,
                    ev.slot,
                    ev.button,
                    ev.mode,
                    ev.clicked_item.as_ref(),
                )
            {
                ev.set_cancelled(true);
            }
        });

        let mgr_close = Arc::clone(&manager);
        ctx.register_listener::<InventoryCloseEvent, _>(EventPriority::Normal, move |ev| {
            mgr_close.on_inventory_close(ev.uuid);
        });

        let mgr_dmg = Arc::clone(&manager);
        ctx.register_listener::<PlayerDamageEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled()
                && mgr_dmg.on_player_damage(ev.uuid, ev.attacker, &mut ev.damage, ev.cause)
            {
                ev.set_cancelled(true);
            }
        });

        let mgr_death = Arc::clone(&manager);
        ctx.register_listener::<PlayerDeathEvent, _>(EventPriority::Normal, move |ev| {
            if mgr_death.on_player_death(ev.uuid, ev.cause) {
                ev.death_message = None;
                ev.keep_inventory = true;
            }
        });

        let mgr_respawn = Arc::clone(&manager);
        ctx.register_listener::<PlayerRespawnEvent, _>(EventPriority::Normal, move |ev| {
            if let Some((world, loc)) = mgr_respawn.on_player_respawn(ev.uuid) {
                ev.respawn_world = world;
                ev.respawn_location = loc;
            }
        });

        let mgr_chat = Arc::clone(&manager);
        ctx.register_listener::<PlayerChatEvent, _>(EventPriority::Normal, move |ev| {
            if !ev.is_cancelled() && mgr_chat.on_player_chat(ev.uuid, &ev.message) {
                ev.set_cancelled(true);
            }
        });

        // 20 Hz scheduler ticker for arena countdowns, generators, fuses, bridge eggs, traps
        let mgr_tick = Arc::clone(&manager);
        ctx.schedule_timer(1, 1, move |_| {
            mgr_tick.tick();
        });

        *self.manager.lock() = Some(manager);
        tracing::info!(arenas = loaded_arenas, "a05777mc-bedwars enabled");
        Ok(())
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let mgr_opt = self.manager.lock().take();
        if let Some(mgr) = mgr_opt {
            mgr.shutdown_reset_all();
        }
        ctx.services.remove::<Arc<dyn BedwarsApi>>();
        tracing::info!("a05777mc-bedwars disabled");
        Ok(())
    }
}

declare_plugin!(BedwarsPlugin);
