//! Social plugin (`a05777mc-social`) for a05777MC: Friends (`/friend`), Private Messages
//! (`/msg` & `/r`), Parties (`/party` & `/pc`), BedWars `PartyHook`, Duels Party Duels,
//! Lobby Follow Warp, Friends Chest GUI (`window_id = 70`), and Party Chest GUI (`window_id = 71`).
//!
//! Works as both a statically linked Rust crate (`rlib`) and a dynamically loaded `cdylib`
//! (`.so`/`.dylib`/`.dll`) plugin via `declare_plugin!(SocialPlugin)`.

pub mod command;
pub mod config;
pub mod gui;
pub mod i18n;
pub mod models;
pub mod runtime;
pub mod storage;

#[cfg(test)]
mod tests;

pub use command::{
    FriendCommand, MsgCommand, PartyChatCommand, PartyCommand, ReplyCommand, TellOverrideCommand,
};
pub use config::{
    SocialConfig, DEFAULT_CONFIG_EN_PATH, DEFAULT_CONFIG_PATH, DEFAULT_DATA_PATH,
};
pub use gui::{
    FRIENDS_ENTRIES_PER_PAGE, FRIENDS_GUI_ROWS, FRIENDS_GUI_WINDOW_ID, FRIENDS_REQUEST_ROW_START,
    FRIENDS_SLOT_CLOSE, FRIENDS_SLOT_NEXT_PAGE, FRIENDS_SLOT_OPEN_PARTY, FRIENDS_SLOT_PREV_PAGE,
    FRIENDS_SLOT_SUMMARY, PARTY_GUI_ROWS, PARTY_GUI_WINDOW_ID, PARTY_MEMBER_ROW_START,
    PARTY_SLOT_BANNER, PARTY_SLOT_CHAT_TOGGLE, PARTY_SLOT_DISBAND_OR_LEAVE, PARTY_SLOT_DUEL,
    PARTY_SLOT_LEAVE_AS_LEADER, PARTY_SLOT_OPEN_FRIENDS, PARTY_SLOT_WARP,
};
pub use models::{
    FriendRequest, FriendsGuiAction, OpenFriendsGui, OpenPartyGui, Party, PartyGuiAction,
    PartyInvite, PlayerActivityStatus,
};
pub use runtime::{SocialPartyHook, SocialRuntime};
pub use storage::{AddFriendError, SocialDataFile, SocialStorage};

use a05777mc_plugin::{
    declare_plugin, EventPriority, InventoryClickEvent, InventoryCloseEvent, PlayerChatEvent,
    PlayerJoinEvent, PlayerQuitEvent, PlayerWorldChangeEvent, Plugin, PluginContext,
    PluginMetadata, SocialApi, PLUGIN_API_VERSION,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tracing::{info, warn};

/// Friends, Private Messaging, and Party plugin (`id = "a05777mc-social"`).
pub struct SocialPlugin {
    runtime: Arc<SocialRuntime>,
    allow_data_dir_fallback: bool,
    load_from_disk_on_enable: bool,
}

impl Default for SocialPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl SocialPlugin {
    /// Creates a [`SocialPlugin`] targeting default paths (`config/social.toml` / `config/social.en.toml`
    /// and `data/social.json`) with dynamic `<data_dir>` fallback support for `cdylib` loading.
    pub fn new() -> Self {
        let storage = Arc::new(SocialStorage::new(PathBuf::from(DEFAULT_DATA_PATH)));
        Self {
            runtime: Arc::new(SocialRuntime::new(
                SocialConfig::default(),
                Some(PathBuf::from(DEFAULT_CONFIG_PATH)),
                storage,
            )),
            allow_data_dir_fallback: true,
            load_from_disk_on_enable: true,
        }
    }

    /// Creates a [`SocialPlugin`] bound to explicit `config_path` and `data_path`.
    pub fn with_paths(config_path: PathBuf, data_path: PathBuf) -> Self {
        let cfg = SocialConfig::load_or_default(&config_path).unwrap_or_default();
        let storage = Arc::new(SocialStorage::new(data_path));
        Self {
            runtime: Arc::new(SocialRuntime::new(cfg, Some(config_path), storage)),
            allow_data_dir_fallback: false,
            load_from_disk_on_enable: true,
        }
    }

    /// Creates a [`SocialPlugin`] with an explicit in-memory [`SocialConfig`] and `data_path`.
    pub fn with_config(config: SocialConfig, data_path: PathBuf) -> Self {
        let storage = Arc::new(SocialStorage::new(data_path));
        Self {
            runtime: Arc::new(SocialRuntime::new(config, None, storage)),
            allow_data_dir_fallback: false,
            load_from_disk_on_enable: false,
        }
    }

    /// Returns a handle to the live [`SocialRuntime`].
    pub fn runtime(&self) -> Arc<SocialRuntime> {
        Arc::clone(&self.runtime)
    }
}

impl Plugin for SocialPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-social".to_string(),
            name: "Social".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "Friends, private messaging, parties, lobby auto-follow, and BedWars/Duels party integration".to_string(),
            // Optional integrations (BedWars, Duels, Lobby, Auth, Moderation, Replay) resolve
            // dynamically through ServiceRegistry so standalone loading never fails.
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();

        if self.load_from_disk_on_enable {
            if self.allow_data_dir_fallback {
                let data_dir_cfg = ctx.data_dir.join("social.toml");
                let data_dir_data = ctx.data_dir.join("social.json");
                if data_dir_cfg.is_file() {
                    *self.runtime.config_path.write() = Some(data_dir_cfg.clone());
                    self.runtime.storage.set_path(data_dir_data);
                    match SocialConfig::load_or_default(&data_dir_cfg) {
                        Ok(cfg) => *self.runtime.config.write() = cfg,
                        Err(err) => warn!("Failed to load {:?}: {err}", data_dir_cfg),
                    }
                } else {
                    let chosen_path =
                        if lang.is_en() && Path::new(DEFAULT_CONFIG_EN_PATH).is_file() {
                            PathBuf::from(DEFAULT_CONFIG_EN_PATH)
                        } else {
                            PathBuf::from(DEFAULT_CONFIG_PATH)
                        };
                    *self.runtime.config_path.write() = Some(chosen_path.clone());
                    match SocialConfig::load_or_default(&chosen_path) {
                        Ok(cfg) => *self.runtime.config.write() = cfg,
                        Err(err) => warn!("Failed to load {:?}: {err}", chosen_path),
                    }
                }
            } else if let Some(path) = self.runtime.config_path.read().clone() {
                match SocialConfig::load_or_default(&path) {
                    Ok(cfg) => *self.runtime.config.write() = cfg,
                    Err(err) => warn!("Failed to load {:?}: {err}", path),
                }
            }
        }

        if let Err(err) = self.runtime.storage.load() {
            warn!(
                "Failed to load persisted social data from {:?}: {err}",
                self.runtime.storage.path()
            );
        }

        if !self.runtime.config.read().enabled {
            info!("a05777mc-social disabled via config");
            return Ok(());
        }

        // Attach live handles and register SocialApi + optional BedWars PartyHook
        self.runtime
            .attach_context(Arc::clone(&ctx.server), &ctx.services);
        let social_api: Arc<dyn SocialApi> = Arc::clone(&self.runtime) as Arc<dyn SocialApi>;
        ctx.services.register(social_api);
        let bw_hooked = self.runtime.try_install_bedwars_party_hook(&ctx.services);

        // 1. Player join & quit (friend notices, username tracking, party grace/cleanup)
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

        // 2. Party chat toggle interception on PlayerChatEvent
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            ctx.register_listener::<PlayerChatEvent, _>(EventPriority::Normal, move |ev| {
                rt.on_player_chat(server.as_ref(), &services, ev);
            });
        }

        // 3. Seamless lobby auto-follow when party leader moves between lobby worlds
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            ctx.register_listener::<PlayerWorldChangeEvent, _>(EventPriority::Monitor, move |ev| {
                rt.on_player_world_change(server.as_ref(), &services, ev);
            });
        }

        // 4. Friends GUI (window_id = 70) & Party GUI (window_id = 71) click/close safety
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
                rt.on_inventory_close(ev.uuid, ev.window_id);
            });
        }

        // 5. Periodic 1 Hz maintenance (expiry cleanup, offline party grace, deferred BedWars hook)
        {
            let rt = Arc::clone(&self.runtime);
            let services = Arc::clone(&ctx.services);
            ctx.schedule_timer(20, 20, move |server| {
                rt.tick_at(server, &services, Instant::now());
            });
        }

        // 6. Commands: /friend, /msg (+ /tell override if core /tell exists), /r, /party, /pc
        ctx.register_command(Arc::new(FriendCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        let core_has_tell = ctx
            .commands
            .list_commands()
            .iter()
            .any(|spec| spec.name == "tell");
        ctx.register_command(Arc::new(MsgCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        if core_has_tell {
            ctx.register_command(Arc::new(TellOverrideCommand {
                runtime: Arc::clone(&self.runtime),
            }));
        }
        ctx.register_command(Arc::new(ReplyCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        ctx.register_command(Arc::new(PartyCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        ctx.register_command(Arc::new(PartyChatCommand {
            runtime: Arc::clone(&self.runtime),
        }));

        info!(
            bedwars_party_hook = bw_hooked,
            "a05777mc-social enabled"
        );
        Ok(())
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        ctx.services.remove::<Arc<dyn SocialApi>>();
        self.runtime.detach_context();
        if let Err(err) = self.runtime.storage.save() {
            warn!("Failed to save social data during disable: {err}");
        }
        info!("a05777mc-social disabled");
        Ok(())
    }
}

declare_plugin!(SocialPlugin);
