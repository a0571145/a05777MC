//! Match replay recording and live NPC playback plugin (`a05777mc-replay`) for a05777MC.
//!
//! Works as both a statically linked Rust crate (`rlib`) and a dynamically loaded
//! `cdylib` (`.so`/`.dylib`/`.dll`) plugin via `declare_plugin!(ReplayPlugin)`.

pub mod command;
pub mod config;
pub mod format;
pub mod gui;
pub mod i18n;
pub mod playback;
pub mod recorder;
pub mod runtime;

pub use command::ReplayCommand;
pub use config::{
    ReplayConfig, SpawnPoint, DEFAULT_CONFIG_EN_PATH, DEFAULT_CONFIG_PATH, DEFAULT_DATA_DIR,
};
pub use format::{
    is_valid_replay_id, load_replay_file, save_replay_file, BlockChangeRecord, CompactItem,
    CustomTimelineEvent, EntityActionEvent, EntityActionKind, EquipmentChange, PlayerDelta,
    ReplayFile, ReplayFrame, ReplayHeader, ReplayIndex, ReplayIndexEntry, ReplayStorage,
    REPLAY_FORMAT_VERSION, REPLAY_INDEX_VERSION,
};
pub use gui::{
    OpenBrowserState, REPLAY_BROWSER_PAGE_SIZE, REPLAY_BROWSER_ROWS, REPLAY_BROWSER_WINDOW_ID,
    SLOT_CLOSE, SLOT_EMPTY_NOTICE, SLOT_NEXT_PAGE, SLOT_PAGE_INFO, SLOT_PREV_PAGE,
};
pub use playback::{
    PlaybackControl, PlaybackManager, PlaybackNpc, PlaybackSession, HOTBAR_SLOT_EXIT,
    HOTBAR_SLOT_FASTER, HOTBAR_SLOT_FORWARD, HOTBAR_SLOT_PAUSE, HOTBAR_SLOT_REWIND,
    HOTBAR_SLOT_SLOWER, HOTBAR_SLOT_TELEPORT, ITEM_ARROW, ITEM_BED, ITEM_BLAZE_POWDER,
    ITEM_COMPASS, ITEM_EMERALD, ITEM_GLOWSTONE_DUST, ITEM_REDSTONE_BLOCK, ITEM_SUGAR,
    PLAYBACK_SPEEDS,
};
pub use recorder::{ActiveRecording, RecorderManager};
pub use runtime::{ReplayRuntime, PERM_ADMIN, PERM_MODERATION_STAFF, PERM_STAFF};

use a05777mc_plugin::{
    declare_plugin, BlockBreakEvent, BlockPlaceEvent, EventPriority, InventoryClickEvent,
    InventoryCloseEvent, PlayerCommandPreprocessEvent, PlayerDamageEvent, PlayerDeathEvent,
    PlayerDropItemEvent, PlayerInteractEntityEvent, PlayerInteractEvent, PlayerPickupItemEvent,
    PlayerQuitEvent, PlayerShootBowEvent, PlayerWorldChangeEvent, Plugin, PluginContext,
    PluginMetadata, ReplayApi, PLUGIN_API_VERSION,
};
use a05777mc_types::ServerLanguage;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

/// 20 Hz Duels, BedWars, and SkyWars Match Recorder and Live NPC Playback plugin for a05777MC.
pub struct ReplayPlugin {
    runtime: Arc<ReplayRuntime>,
    allow_data_dir_fallback: bool,
    load_from_disk_on_enable: bool,
}

impl Default for ReplayPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplayPlugin {
    /// Creates a [`ReplayPlugin`] targeting default paths (`config/replay.toml` /
    /// `config/replay.en.toml` and `data/replays`) with `<data_dir>` fallback for `cdylib` loading.
    pub fn new() -> Self {
        let storage = Arc::new(ReplayStorage::new(PathBuf::from(DEFAULT_DATA_DIR)));
        Self {
            runtime: Arc::new(ReplayRuntime::new(
                ReplayConfig::default(),
                Some(PathBuf::from(DEFAULT_CONFIG_PATH)),
                storage,
            )),
            allow_data_dir_fallback: true,
            load_from_disk_on_enable: true,
        }
    }

    /// Creates a [`ReplayPlugin`] bound to explicit `config_path` and `data_dir`.
    pub fn with_paths(config_path: PathBuf, data_dir: PathBuf) -> Self {
        let cfg = ReplayConfig::load_or_default(&config_path, ServerLanguage::Zh)
            .unwrap_or_default();
        let storage = Arc::new(ReplayStorage::new(data_dir));
        Self {
            runtime: Arc::new(ReplayRuntime::new(cfg, Some(config_path), storage)),
            allow_data_dir_fallback: false,
            load_from_disk_on_enable: true,
        }
    }

    /// Creates a [`ReplayPlugin`] with an explicit in-memory [`ReplayConfig`] and `data_dir`.
    pub fn with_config(config: ReplayConfig, data_dir: PathBuf) -> Self {
        let storage = Arc::new(ReplayStorage::new(data_dir));
        Self {
            runtime: Arc::new(ReplayRuntime::new(config.normalized(), None, storage)),
            allow_data_dir_fallback: false,
            load_from_disk_on_enable: false,
        }
    }

    /// Returns a handle to the live [`ReplayRuntime`].
    pub fn runtime(&self) -> Arc<ReplayRuntime> {
        Arc::clone(&self.runtime)
    }
}

impl Plugin for ReplayPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-replay".to_string(),
            name: "Replay".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description:
                "20 Hz Duels, BedWars, and SkyWars match recorder with Gzip delta storage, report locking, and live NPC playback"
                    .to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        self.runtime.set_language(lang);

        if self.load_from_disk_on_enable {
            if self.allow_data_dir_fallback {
                let data_dir_cfg = ctx.data_dir.join("replay.toml");
                let data_dir_replays = ctx.data_dir.join("replays");
                if data_dir_cfg.is_file() {
                    *self.runtime.config_path.write() = Some(data_dir_cfg.clone());
                    self.runtime.storage.set_data_dir(data_dir_replays);
                    match ReplayConfig::load_or_default(&data_dir_cfg, lang) {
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
                    match ReplayConfig::load_or_default(&chosen_path, lang) {
                        Ok(cfg) => *self.runtime.config.write() = cfg,
                        Err(err) => warn!("Failed to load {:?}: {err}", chosen_path),
                    }
                }
            } else if let Some(path) = self.runtime.config_path.read().clone() {
                match ReplayConfig::load_or_default(&path, lang) {
                    Ok(cfg) => *self.runtime.config.write() = cfg,
                    Err(err) => warn!("Failed to load {:?}: {err}", path),
                }
            }
        }

        if let Err(err) = self.runtime.storage.load_index() {
            warn!(
                "Failed to load replay index from {:?}: {err}",
                self.runtime.storage.index_path()
            );
        }

        if !self.runtime.config.read().enabled {
            info!("a05777mc-replay disabled via config");
            return Ok(());
        }

        // Pre-warm the dedicated FIFO background replay writer thread so match-ending saves
        // on the 20 Hz tick thread never pay thread-spawn latency.
        self.runtime.storage.ensure_worker_started();

        *self.runtime.services.write() = Some(Arc::clone(&ctx.services));
        *self.runtime.permissions.write() = Some(Arc::clone(&ctx.permissions));

        // Register cross-DSO `Arc<dyn ReplayApi>` service.
        let api: Arc<dyn ReplayApi> = self.runtime.clone();
        ctx.services.register(api);

        // 1. Recorder Monitor listeners (hurt, death, arm swing) + playback damage/entity protection.
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener::<PlayerDamageEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_damage_normal(ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerDamageEvent, _>(EventPriority::Monitor, move |ev| {
                rt.on_player_damage_monitor(server.as_ref(), ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            // Run at `Low` so `EntityStatus(3)` death actions are recorded BEFORE game plugins
            // (e.g. Duels at `Normal`) synchronously finalize and flush the recording on match-ending kills.
            ctx.register_listener::<PlayerDeathEvent, _>(EventPriority::Low, move |ev| {
                rt.on_player_death_monitor(server.as_ref(), ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            ctx.register_listener::<PlayerInteractEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_interact_normal(server.as_ref(), &services, ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerInteractEvent, _>(EventPriority::Monitor, move |ev| {
                rt.on_player_interact_monitor(server.as_ref(), ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener::<PlayerInteractEntityEvent, _>(
                EventPriority::Normal,
                move |ev| {
                    rt.on_player_interact_entity_normal(ev);
                },
            );
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerInteractEntityEvent, _>(
                EventPriority::Monitor,
                move |ev| {
                    rt.on_player_interact_entity_monitor(server.as_ref(), ev);
                },
            );
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerShootBowEvent, _>(EventPriority::Monitor, move |ev| {
                rt.on_player_shoot_bow_monitor(server.as_ref(), ev);
            });
        }

        // 2. Replay world protections (blocks, drops, pickups) & Browser GUI (`window_id = 85`).
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<BlockBreakEvent, _>(EventPriority::High, move |ev| {
                rt.on_block_break(server.as_ref(), ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<BlockPlaceEvent, _>(EventPriority::High, move |ev| {
                rt.on_block_place(server.as_ref(), ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener::<PlayerDropItemEvent, _>(EventPriority::High, move |ev| {
                rt.on_player_drop_item(ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener::<PlayerPickupItemEvent, _>(EventPriority::High, move |ev| {
                rt.on_player_pickup_item(ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            ctx.register_listener::<InventoryClickEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_inventory_click(server.as_ref(), &services, ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener::<InventoryCloseEvent, _>(EventPriority::Monitor, move |ev| {
                rt.on_inventory_close(ev);
            });
        }

        // 3. Session cleanup on quit or external world transfer.
        //    `EventPriority::Low` ensures replay teardown ALWAYS runs strictly BEFORE
        //    `LobbyPlugin`'s `High` enter-lobby setup when leaving via `/hub` or `/lobby`.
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

        // 3b. Auth mutual exclusion: block `/logout` & `/unregister` while watching a replay.
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerCommandPreprocessEvent, _>(
                EventPriority::High,
                move |ev| {
                    if ev.cancelled {
                        return;
                    }
                    if rt.playback.is_watching(ev.uuid) {
                        let label = extract_command_label(&ev.command_line);
                        let base = label.rsplit(':').next().unwrap_or(label);
                        if base.eq_ignore_ascii_case("logout")
                            || base.eq_ignore_ascii_case("unregister")
                        {
                            ev.cancelled = true;
                            let _ = server
                                .send_message(ev.uuid, i18n::err_logout_blocked(server.language()));
                        }
                    }
                },
            );
        }

        // 4. 20 Hz unified recorder + live NPC playback ticker.
        {
            let rt = Arc::clone(&self.runtime);
            ctx.schedule_timer(1, 1, move |server| {
                rt.tick(server);
            });
        }

        // 5. `/replay` command (aliases `["replays", "rp"]`).
        ctx.register_command(Arc::new(ReplayCommand {
            runtime: Arc::clone(&self.runtime),
        }));

        info!(
            indexed_replays = self.runtime.storage.entry_count(),
            data_dir = ?self.runtime.storage.data_dir(),
            "a05777mc-replay enabled"
        );
        Ok(())
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        ctx.services.remove::<Arc<dyn ReplayApi>>();
        self.runtime.shutdown_all(ctx.server.as_ref());
        *self.runtime.services.write() = None;
        *self.runtime.permissions.write() = None;
        info!("a05777mc-replay disabled");
        Ok(())
    }
}

fn extract_command_label(command_line: &str) -> &str {
    let trimmed = command_line.trim();
    let stripped = trimmed.strip_prefix('/').unwrap_or(trimmed).trim_start();
    stripped.split_whitespace().next().unwrap_or("")
}

declare_plugin!(ReplayPlugin);
