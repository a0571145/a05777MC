//! Moderation plugin (`a05777mc-moderation`) for a05777MC:
//! mutes, temporary bans, punishment history, interactive player report GUI (`window_id = 80`),
//! staff report management, and automatic `ReplayApi` match-replay locking.
//!
//! Works as both a statically linked Rust crate (`rlib`) and a dynamically loaded `cdylib`
//! (`.so`/`.dylib`/`.dll`) plugin via `declare_plugin!(ModerationPlugin)`.

pub mod command;
pub mod config;
pub mod duration;
pub mod gui;
pub mod i18n;
pub mod runtime;
pub mod storage;

pub use command::{
    HistoryCommand, MuteCommand, MuteListCommand, ReportCommand, ReportsCommand, TempBanCommand,
    TempBanListCommand, UnTempBanCommand, UnmuteCommand,
};
pub use config::{
    ModerationConfig, DEFAULT_CONFIG_EN_PATH, DEFAULT_CONFIG_PATH, DEFAULT_DATA_PATH, PERM_HISTORY,
    PERM_MUTE, PERM_SERVER_UNBAN, PERM_STAFF, PERM_TEMPBAN,
};
pub use duration::{
    format_duration_opt, format_duration_secs, format_remaining_duration, parse_duration,
    ParsedDuration, MAX_DURATION_SECS,
};
pub use gui::{
    build_report_gui_items, report_category_for_slot, PendingReportGui, ReportCategory,
    ITEM_BOOK, ITEM_FEATHER, ITEM_IRON_SWORD, ITEM_PAPER, ITEM_REDSTONE, ITEM_RED_BED,
    REPORT_GUI_ROWS, REPORT_GUI_WINDOW_ID, SLOT_BUG_ABUSE, SLOT_CHAT_ABUSE, SLOT_COMBAT_CHEAT,
    SLOT_CROSS_TEAMING, SLOT_MOVEMENT_CHEAT, SLOT_OTHER,
};
pub use runtime::{
    ModerationRuntime, RecentlySeenPlayer, ResolvedMuteTarget, ResolvedTempBanTarget,
};
pub use storage::{
    ModerationDataFile, ModerationStorage, MuteRecord, PlayerHistorySnapshot,
    PunishmentHistoryEntry, PunishmentKind, ReportOpError, ReportRecord, ReportStatus,
    TempBanRecord,
};

use a05777mc_plugin::{
    declare_plugin, EventPriority, InventoryClickEvent, InventoryCloseEvent, ModerationApi,
    PlayerChatEvent, PlayerJoinEvent, PlayerPreLoginEvent, PlayerQuitEvent,
    PlayerWorldChangeEvent, Plugin, PluginContext, PluginMetadata, PLUGIN_API_VERSION,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

/// Periodic cleanup interval: every 60 seconds (`1200` ticks at 20 TPS).
const CLEANUP_TIMER_PERIOD_TICKS: u64 = 1200;

/// Full-featured moderation plugin (mute, tempban, history, player reports + replay auto-locking).
pub struct ModerationPlugin {
    runtime: Arc<ModerationRuntime>,
    allow_data_dir_fallback: bool,
    load_from_disk_on_enable: bool,
}

impl Default for ModerationPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl ModerationPlugin {
    /// Creates a [`ModerationPlugin`] targeting default paths (`config/moderation.toml` or
    /// `config/moderation.en.toml` and `data/moderation.json`) with dynamic `<data_dir>` fallback
    /// support for `cdylib` loading.
    pub fn new() -> Self {
        let storage = Arc::new(ModerationStorage::new(PathBuf::from(DEFAULT_DATA_PATH)));
        Self {
            runtime: Arc::new(ModerationRuntime::new(
                ModerationConfig::default(),
                Some(PathBuf::from(DEFAULT_CONFIG_PATH)),
                storage,
            )),
            allow_data_dir_fallback: true,
            load_from_disk_on_enable: true,
        }
    }

    /// Creates a [`ModerationPlugin`] bound to explicit `config_path` and `data_path`.
    pub fn with_paths(config_path: PathBuf, data_path: PathBuf) -> Self {
        let cfg = ModerationConfig::load_or_default(&config_path, a05777mc_types::ServerLanguage::Zh)
            .unwrap_or_default();
        let storage = Arc::new(ModerationStorage::new(data_path));
        Self {
            runtime: Arc::new(ModerationRuntime::new(cfg, Some(config_path), storage)),
            allow_data_dir_fallback: false,
            load_from_disk_on_enable: true,
        }
    }

    /// Creates a [`ModerationPlugin`] with an explicit in-memory [`ModerationConfig`] and `data_path`.
    pub fn with_config(config: ModerationConfig, data_path: PathBuf) -> Self {
        let storage = Arc::new(ModerationStorage::new(data_path));
        Self {
            runtime: Arc::new(ModerationRuntime::new(config, None, storage)),
            allow_data_dir_fallback: false,
            load_from_disk_on_enable: false,
        }
    }

    /// Returns a handle to the live [`ModerationRuntime`].
    pub fn runtime(&self) -> Arc<ModerationRuntime> {
        Arc::clone(&self.runtime)
    }
}

impl Plugin for ModerationPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-moderation".to_string(),
            name: "Moderation".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "Player moderation plugin providing mutes, temporary bans, punishment history, report GUI, and replay locking".to_string(),
            // Soft integrations with a05777mc-auth (`AuthApi`) and a05777mc-replay (`ReplayApi`)
            // resolve dynamically via `ServiceRegistry` so standalone loading always succeeds.
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();

        if self.load_from_disk_on_enable {
            if self.allow_data_dir_fallback {
                let data_dir_cfg = ctx.data_dir.join("moderation.toml");
                let data_dir_data = ctx.data_dir.join("moderation.json");
                if data_dir_cfg.is_file() {
                    *self.runtime.config_path.write() = Some(data_dir_cfg.clone());
                    self.runtime.storage.set_path(data_dir_data);
                    match ModerationConfig::load_or_default(&data_dir_cfg, lang) {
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
                    match ModerationConfig::load_or_default(&chosen_path, lang) {
                        Ok(cfg) => *self.runtime.config.write() = cfg,
                        Err(err) => warn!("Failed to load {:?}: {err}", chosen_path),
                    }
                    if data_dir_data.is_file() {
                        self.runtime.storage.set_path(data_dir_data);
                    }
                }
            } else if let Some(path) = self.runtime.config_path.read().clone() {
                match ModerationConfig::load_or_default(&path, lang) {
                    Ok(cfg) => *self.runtime.config.write() = cfg,
                    Err(err) => warn!("Failed to load {:?}: {err}", path),
                }
            }
        }

        if let Err(err) = self.runtime.storage.load() {
            warn!(
                "Failed to load persisted moderation data from {:?}: {err}",
                self.runtime.storage.path()
            );
        }

        if !self.runtime.config.read().enabled {
            info!("a05777mc-moderation disabled via config");
            return Ok(());
        }

        self.runtime.attach_context(
            Arc::clone(&ctx.server),
            Arc::clone(&ctx.services),
            Arc::clone(&ctx.permissions),
        );

        // Register cross-DSO `Arc<dyn ModerationApi>` service scoped to this plugin.
        ctx.services.register_scoped(
            &ctx.plugin_id,
            Arc::clone(&self.runtime) as Arc<dyn ModerationApi>,
        );

        // 1. Pre-login tempban enforcement (`EventPriority::Highest`)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerPreLoginEvent, _>(EventPriority::Highest, move |ev| {
                rt.on_player_pre_login(server.as_ref(), ev);
            });
        }

        // 2. Chat mute enforcement (`EventPriority::Low` — runs after Auth's `Lowest` and strictly
        //    before BedWars/Duels/Social `Normal` chat routers so muted players cannot bypass mutes)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerChatEvent, _>(EventPriority::Low, move |ev| {
                rt.on_player_chat(server.as_ref(), ev);
            });
        }

        // 3. Player lifecycle tracking (known players, recently seen, inferred mute rebinding, GUI cleanup)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerJoinEvent, _>(EventPriority::Monitor, move |ev| {
                rt.on_player_join(server.as_ref(), ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerQuitEvent, _>(EventPriority::Monitor, move |ev| {
                rt.on_player_quit(server.as_ref(), ev);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerWorldChangeEvent, _>(EventPriority::Monitor, move |ev| {
                rt.on_player_world_change(server.as_ref(), ev);
            });
        }

        // 4. Interactive Report Category Chest GUI (`window_id = 80`)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            let permissions = Arc::clone(&ctx.permissions);
            ctx.register_listener::<InventoryClickEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_report_gui_click(
                    server.as_ref(),
                    &services,
                    permissions.as_ref(),
                    ev,
                );
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener::<InventoryCloseEvent, _>(EventPriority::Monitor, move |ev| {
                rt.on_report_gui_close(ev.uuid, ev.window_id);
            });
        }

        // 5. Periodic pruning timer for expired punishments and stale cooldown/recent caches
        {
            let rt = Arc::clone(&self.runtime);
            ctx.schedule_timer(
                CLEANUP_TIMER_PERIOD_TICKS,
                CLEANUP_TIMER_PERIOD_TICKS,
                move |_server| {
                    rt.periodic_cleanup();
                },
            );
        }

        // 6. Register all 9 moderation commands
        command::register_all_commands(ctx, &self.runtime);

        let now = self.runtime.now_unix_secs();
        let active_mutes = self.runtime.storage.list_active_mutes(now).len();
        let active_tempbans = self.runtime.storage.list_active_tempbans(now).len();
        let open_reports = self.runtime.storage.open_reports_count();
        info!(
            active_mutes,
            active_tempbans,
            open_reports,
            "a05777mc-moderation enabled"
        );
        Ok(())
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        ctx.services.remove::<Arc<dyn ModerationApi>>();
        self.runtime.detach_context(ctx.server.as_ref());
        if let Err(err) = self.runtime.storage.save() {
            warn!("Failed to save moderation data during disable: {err}");
        }
        info!("a05777mc-moderation disabled");
        Ok(())
    }
}

declare_plugin!(ModerationPlugin);

#[cfg(test)]
mod tests;
