//! Commercial 4-Tier Hub Lobby (`bw_lobby` Main Hub + `bedwars_lobby` + `duels_lobby` +
//! `skywars_lobby`) & Lobby NPC Plugin (`a05777mc-lobby`).
//!
//! Works as both a statically linked Rust crate (`rlib`) and a dynamically loaded
//! `cdylib` (`.so`/`.dylib`/`.dll`) plugin via `declare_plugin!(LobbyPlugin)`.

pub mod commands;
pub mod config;
pub mod npc_skins;
pub mod state;

pub use commands::{
    BwLobbyCommand, DuelLobbyCommand, LobbyCommand, LobbyHubCommand, NpcCommand, SetLobbyCommand,
    SwLobbyCommand,
};
pub use config::{
    LobbyConfig, LobbyNpcConfig, LobbySpawnConfig, SubLobbyConfig, DEFAULT_SKYWARS_LOBBY_VOID_Y,
};
pub use state::{
    duels_mode_for_action, lobby_hotbar_duels_kit_editor_localized,
    lobby_hotbar_duels_selector_localized, lobby_hotbar_friends_localized,
    lobby_hotbar_game_selector, lobby_hotbar_game_selector_localized,
    lobby_hotbar_lobby_switcher_localized, lobby_hotbar_main_switcher_localized,
    lobby_hotbar_party_localized, lobby_hotbar_quick_play, lobby_hotbar_quick_play_localized,
    lobby_hotbar_replays_localized, lobby_hotbar_skywars_kits_localized,
    lobby_hotbar_skywars_selector_localized, lobby_hotbar_stats, lobby_hotbar_stats_localized,
    lobby_hotbar_visibility, lobby_hotbar_visibility_localized, lobby_switcher_action_for_slot,
    mode_for_join_action, mode_for_join_action_localized, selector_action_for_slot,
    skywars_mode_for_action, LobbyApiService, LobbyProfile, LobbyRuntime, SpawnedLobbyNpc,
    GAME_SELECTOR_ROWS, GAME_SELECTOR_WINDOW_ID, HOTBAR_SLOT_GAME_SELECTOR,
    HOTBAR_SLOT_LOBBY_SWITCHER, HOTBAR_SLOT_QUICK_PLAY, HOTBAR_SLOT_STATS, HOTBAR_SLOT_VISIBILITY,
    ITEM_ANVIL, ITEM_BED, ITEM_BOOK, ITEM_BOW, ITEM_CLOCK, ITEM_COMPASS, ITEM_DIAMOND_SWORD,
    ITEM_DYE, ITEM_EMERALD, ITEM_EYE_OF_ENDER, ITEM_FEATHER, ITEM_NETHER_STAR, ITEM_PAPER,
    LOBBY_NPC_MAX_REACH, LOBBY_SWITCHER_ROWS, LOBBY_SWITCHER_WINDOW_ID, NPC_CLICK_COOLDOWN,
    SLOT_DUELS_KIT_EDITOR, SLOT_DUELS_SELECTOR, SLOT_GAME_SELECTOR, SLOT_LOBBY_SWITCHER,
    SLOT_MAIN_FRIENDS, SLOT_MAIN_PARTY, SLOT_MAIN_SWITCHER, SLOT_QUICK_PLAY, SLOT_REPLAYS,
    SLOT_SKYWARS_KITS, SLOT_SKYWARS_SELECTOR, SLOT_STATS, SLOT_VISIBILITY,
    VISIBILITY_TOGGLE_COOLDOWN, WINDOW_ID_ANVIL, WINDOW_ID_CHEST, WINDOW_ID_CRAFTING_TABLE,
    WINDOW_ID_ENCHANTING_TABLE, WINDOW_ID_ENDER_CHEST,
};

use a05777mc_plugin::{
    declare_plugin, BlockBreakEvent, BlockPlaceEvent, CommandSender, EventPriority,
    InventoryClickEvent, InventoryCloseEvent, LobbyApi, PermissionProvider, PlayerDamageEvent,
    PlayerDropItemEvent, PlayerInteractEntityEvent, PlayerInteractEvent, PlayerJoinEvent,
    PlayerMoveEvent, PlayerQuitEvent, PlayerWorldChangeEvent, Plugin, PluginContext,
    PluginMetadata, ServerHandle, PLUGIN_API_VERSION,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

fn has_lobby_build_permission(
    server: &dyn ServerHandle,
    perms: &dyn PermissionProvider,
    uuid: uuid::Uuid,
) -> bool {
    let name = server.get_player(uuid).map(|p| p.username).unwrap_or_default();
    let sender = CommandSender::Player { uuid, name };
    perms.has_permission(&sender, "a05777mc.lobby.build")
}

/// Checks whether a right-clicked hotbar item matches a lobby hotbar item.
///
/// For builders (`a05777mc.lobby.build`), plain items (e.g., WorldEdit compass or decorative items)
/// are skipped unless their display name matches the exact lobby hotbar item.
fn matches_lobby_hotbar_item(
    item: &a05777mc_types::ItemStack,
    expected: &a05777mc_types::ItemStack,
    can_build: bool,
) -> bool {
    if item.item_id != expected.item_id {
        return false;
    }
    if !can_build {
        return true;
    }
    item.display_name() == expected.display_name()
}

/// Default relative path to the Main Hub & Sub-Lobbies configuration file.
pub const DEFAULT_LOBBY_CONFIG_PATH: &str = "config/lobby.toml";

/// 4-Tier Lobby plugin implementing Main Hub (`bw_lobby`), BedWars Exclusive Lobby
/// (`bedwars_lobby`), Duels Exclusive Lobby (`duels_lobby`), SkyWars Exclusive Lobby
/// (`skywars_lobby`), cross-DSO `LobbyApi`, per-lobby tailored hotbars/scoreboards/NPCs/holograms,
/// Game Selector (`window_id = 40`), Lobby Switcher (`window_id = 41`), multi-lobby protection,
/// void rescue, and `/lobby`, `/hub`, `/bwlobby`, `/duellobby`, `/swlobby`, `/npc`, `/setlobby`
/// commands.
pub struct LobbyPlugin {
    runtime: Arc<LobbyRuntime>,
    load_from_disk_on_enable: bool,
}

impl Default for LobbyPlugin {
    fn default() -> Self {
        let path = PathBuf::from(DEFAULT_LOBBY_CONFIG_PATH);
        let cfg = LobbyConfig::load_or_default(&path).unwrap_or_default();
        Self {
            runtime: Arc::new(LobbyRuntime::new(cfg, Some(path))),
            load_from_disk_on_enable: true,
        }
    }
}

impl LobbyPlugin {
    /// Creates a [`LobbyPlugin`] configured to load from `config_path`.
    pub fn with_config_path(config_path: PathBuf) -> Self {
        let cfg = LobbyConfig::load_or_default(&config_path).unwrap_or_default();
        Self {
            runtime: Arc::new(LobbyRuntime::new(cfg, Some(config_path))),
            load_from_disk_on_enable: true,
        }
    }

    /// Creates a [`LobbyPlugin`] using an explicit in-memory [`LobbyConfig`].
    pub fn with_config(config: LobbyConfig) -> Self {
        Self {
            runtime: Arc::new(LobbyRuntime::new(config, None)),
            load_from_disk_on_enable: false,
        }
    }

    /// Returns a handle to the live [`LobbyRuntime`].
    pub fn runtime(&self) -> Arc<LobbyRuntime> {
        Arc::clone(&self.runtime)
    }
}

impl Plugin for LobbyPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-lobby".to_string(),
            name: "Lobby".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "Four-tier hub and game lobbies (Main, BedWars, Duels, SkyWars) with interactive NPCs, holograms, switcher GUI, and protection"
                .to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        *self.runtime.language.write() = lang;
        if self.load_from_disk_on_enable {
            let path_opt = self.runtime.config_path.read().clone();
            if let Some(mut path) = path_opt {
                if lang.is_en()
                    && path == Path::new(DEFAULT_LOBBY_CONFIG_PATH)
                    && Path::new("config/lobby.en.toml").is_file()
                {
                    path = PathBuf::from("config/lobby.en.toml");
                    *self.runtime.config_path.write() = Some(path.clone());
                }
                match LobbyConfig::load_or_default_for_language(&path, lang) {
                    Ok(cfg) => *self.runtime.config.write() = cfg,
                    Err(err) => warn!("Failed to reload {:?}, using existing config: {err}", path),
                }
            }
        }

        // Load Main Lobby + all enabled sub-lobbies (read-only), set spawns & register lobby worlds.
        self.runtime
            .load_and_register_all_lobby_worlds(ctx.server.as_ref());

        // Register cross-DSO `LobbyApi` service.
        let lobby_api: Arc<dyn LobbyApi> = Arc::new(LobbyApiService::new(
            Arc::clone(&self.runtime),
            &ctx.services,
        ));
        ctx.services.register(lobby_api);

        // Spawn NPCs & holograms across all active lobbies.
        self.runtime
            .spawn_all_npcs(ctx.server.as_ref(), &ctx.services);

        // 1. PlayerJoinEvent -> teleport to Main Hub, equip tailored hotbar, Adventure + scoreboard
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            ctx.register_listener(EventPriority::Normal, move |ev: &mut PlayerJoinEvent| {
                rt.send_player_to_lobby_on_join(server.as_ref(), &services, ev.uuid);
            });
        }

        // 2. PlayerWorldChangeEvent -> clean GUIs/scoreboard/visibility on leave & apply tailored state on enter
        //    Registered at `EventPriority::High` so departure cleanups from Duels, BedWars, and Replay
        //    (`EventPriority::Low`) ALWAYS finish BEFORE Lobby equips the Lobby hotbar, Adventure mode,
        //    and Lobby sidebar scoreboard!
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            ctx.register_listener(EventPriority::High, move |ev: &mut PlayerWorldChangeEvent| {
                let from_kind = rt.lobby_kind_of(&ev.from_world);
                let to_kind = rt.lobby_kind_of(&ev.to_world);
                if from_kind.is_some() && ev.from_world != ev.to_world {
                    rt.close_open_lobby_guis(server.as_ref(), ev.uuid);
                    rt.last_scoreboard.remove(&ev.uuid);
                    if to_kind.is_none() {
                        server.clear_sidebar_scoreboard(ev.uuid);
                    }
                    rt.clear_visibility_pairs(server.as_ref(), ev.uuid);
                }
                if let Some(kind) = to_kind {
                    rt.pending_lobby_transfers.write().remove(&ev.uuid);
                    rt.apply_lobby_state_for_kind(server.as_ref(), &services, ev.uuid, kind);
                }
            });
        }

        // 3. PlayerQuitEvent -> clean up per-player transient UI & visibility state
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener(EventPriority::Monitor, move |ev: &mut PlayerQuitEvent| {
                rt.clear_visibility_pairs(server.as_ref(), ev.uuid);
                rt.hidden_players.write().remove(&ev.uuid);
                rt.visibility_cooldowns.write().remove(&ev.uuid);
                rt.clear_npc_click_cooldowns(ev.uuid);
                rt.open_selectors.write().remove(&ev.uuid);
                rt.selector_rendered_state.remove(&ev.uuid);
                rt.open_lobby_switchers.write().remove(&ev.uuid);
                rt.lobby_switcher_rendered_state.remove(&ev.uuid);
                rt.last_scoreboard.remove(&ev.uuid);
                rt.pending_lobby_transfers.write().remove(&ev.uuid);
            });
        }

        // 4. Multi-lobby block, PvP, and item-drop protection (build/drop bypassed via `a05777mc.lobby.build`)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let perms = Arc::clone(&ctx.permissions);
            ctx.register_listener(EventPriority::Normal, move |ev: &mut BlockBreakEvent| {
                let Some(world) = server.player_world(ev.uuid) else {
                    return;
                };
                {
                    let cfg = rt.config.read();
                    if !cfg.protect_blocks || !cfg.is_lobby_world(&world) {
                        return;
                    }
                }
                if !has_lobby_build_permission(server.as_ref(), perms.as_ref(), ev.uuid) {
                    ev.cancelled = true;
                }
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let perms = Arc::clone(&ctx.permissions);
            ctx.register_listener(EventPriority::Normal, move |ev: &mut BlockPlaceEvent| {
                let Some(world) = server.player_world(ev.uuid) else {
                    return;
                };
                {
                    let cfg = rt.config.read();
                    if !cfg.protect_blocks || !cfg.is_lobby_world(&world) {
                        return;
                    }
                }
                if !has_lobby_build_permission(server.as_ref(), perms.as_ref(), ev.uuid) {
                    ev.cancelled = true;
                }
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener(EventPriority::Normal, move |ev: &mut PlayerDamageEvent| {
                let Some(world) = server.player_world(ev.uuid) else {
                    return;
                };
                let cfg = rt.config.read();
                if cfg.disable_pvp && cfg.is_lobby_world(&world) {
                    ev.cancelled = true;
                }
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let perms = Arc::clone(&ctx.permissions);
            ctx.register_listener(EventPriority::Normal, move |ev: &mut PlayerDropItemEvent| {
                if ev.cancelled {
                    return;
                }
                let Some(world) = server.player_world(ev.uuid) else {
                    return;
                };
                if !rt.is_lobby_world(&world) {
                    return;
                }
                if !has_lobby_build_permission(server.as_ref(), perms.as_ref(), ev.uuid) {
                    ev.cancelled = true;
                }
            });
        }

        // 5. Per-lobby void rescue across ALL active lobby worlds
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener(EventPriority::Normal, move |ev: &mut PlayerMoveEvent| {
                if ev.cancelled {
                    return;
                }
                let Some(world) = server.player_world(ev.uuid) else {
                    return;
                };
                let spawn = {
                    let cfg = rt.config.read();
                    let Some((void_y, spawn)) = cfg.void_y_and_spawn_for_world(&world) else {
                        return;
                    };
                    if ev.to.y >= void_y || spawn.y < void_y {
                        return;
                    }
                    spawn
                };
                ev.cancelled = true;
                server.anticheat_exempt_ticks(ev.uuid, 40);
                let _ = server.teleport_player(ev.uuid, spawn);
                server.play_sound(ev.uuid, "random.orb", spawn, 1.0, 1.2);
                let _ = server.send_action_bar(
                    ev.uuid,
                    a05777mc_types::ChatComponent::from_legacy_str(server.language().tr(
                        "§e你掉出了大厅边界，已传送回出生点！",
                        "§eYou fell into the void and were teleported back to spawn!",
                    )),
                );
            });
        }

        // 6. Interactive NPC clicks across ALL active lobbies (reach-validated + per-(player, world:npc_id) cooldown)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            let bungee = ctx.bungee.clone();
            ctx.register_listener(
                EventPriority::Normal,
                move |ev: &mut PlayerInteractEntityEvent| {
                    if ev.cancelled {
                        return;
                    }
                    let Some(world) = server.player_world(ev.uuid) else {
                        return;
                    };
                    if !rt.is_lobby_world(&world) {
                        return;
                    }
                    if let Some((npc_id, action, npc_loc)) = rt.resolve_npc_click_target_in_world(
                        &world,
                        ev.target_entity_id,
                        ev.npc_id.as_deref(),
                    ) {
                        ev.cancelled = true;
                        let Some(player) = server.get_player(ev.uuid) else {
                            return;
                        };
                        if !LobbyRuntime::is_within_npc_reach(player.location, npc_loc) {
                            return;
                        }
                        let cooldown_key = format!("{world}:{npc_id}");
                        if !rt.try_acquire_npc_click_cooldown(ev.uuid, &cooldown_key) {
                            return;
                        }
                        rt.execute_action(server.as_ref(), &services, &bungee, ev.uuid, &action);
                    }
                },
            );
        }

        // 7. Per-lobby hotbar item right-clicks (slot-validated) & container/mutable-block protection
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            let perms = Arc::clone(&ctx.permissions);
            let bungee = ctx.bungee.clone();
            ctx.register_listener(EventPriority::Normal, move |ev: &mut PlayerInteractEvent| {
                if ev.cancelled || !ev.is_right_click {
                    return;
                }
                let Some(world) = server.player_world(ev.uuid) else {
                    return;
                };
                let (lobby_kind, protect_blocks) = {
                    let cfg = rt.config.read();
                    let Some(kind) = cfg.lobby_kind_of(&world) else {
                        return;
                    };
                    (kind, cfg.protect_blocks)
                };
                let can_build =
                    has_lobby_build_permission(server.as_ref(), perms.as_ref(), ev.uuid);
                let held_slot = server.get_player(ev.uuid).map(|p| p.held_slot);

                if let (Some(item), Some(slot)) = (&ev.item, held_slot) {
                    let lang = server.language();
                    match rt.effective_profile(lobby_kind) {
                        LobbyProfile::MainHub => {
                            if slot == HOTBAR_SLOT_GAME_SELECTOR
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_main_switcher_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.open_lobby_switcher(server.as_ref(), &services, ev.uuid);
                                return;
                            }
                            if slot == HOTBAR_SLOT_QUICK_PLAY
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_friends_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "open_friends",
                                );
                                return;
                            }
                            if slot == HOTBAR_SLOT_LOBBY_SWITCHER
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_party_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "open_party",
                                );
                                return;
                            }
                            if slot == HOTBAR_SLOT_STATS
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_replays_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "open_replays",
                                );
                                return;
                            }
                        }
                        LobbyProfile::BedWars => {
                            if slot == HOTBAR_SLOT_GAME_SELECTOR
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_game_selector_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.open_game_selector_with_services(
                                    server.as_ref(),
                                    &services,
                                    ev.uuid,
                                );
                                return;
                            }
                            if slot == HOTBAR_SLOT_QUICK_PLAY
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_quick_play_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "quick_join",
                                );
                                return;
                            }
                            if slot == HOTBAR_SLOT_LOBBY_SWITCHER
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_lobby_switcher_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.open_lobby_switcher(server.as_ref(), &services, ev.uuid);
                                return;
                            }
                            if slot == HOTBAR_SLOT_STATS
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_stats_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "stats",
                                );
                                return;
                            }
                        }
                        LobbyProfile::Duels => {
                            if slot == HOTBAR_SLOT_GAME_SELECTOR
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_duels_selector_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "duels_mode_selector",
                                );
                                return;
                            }
                            if slot == HOTBAR_SLOT_QUICK_PLAY
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_duels_kit_editor_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "duels_kit_editor",
                                );
                                return;
                            }
                            if slot == HOTBAR_SLOT_LOBBY_SWITCHER
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_lobby_switcher_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.open_lobby_switcher(server.as_ref(), &services, ev.uuid);
                                return;
                            }
                            if slot == HOTBAR_SLOT_STATS
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_replays_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "open_replays",
                                );
                                return;
                            }
                        }
                        LobbyProfile::SkyWars => {
                            if slot == HOTBAR_SLOT_GAME_SELECTOR
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_skywars_selector_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "skywars_selector",
                                );
                                return;
                            }
                            if slot == HOTBAR_SLOT_QUICK_PLAY
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_skywars_kits_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "skywars_kits",
                                );
                                return;
                            }
                            if slot == HOTBAR_SLOT_LOBBY_SWITCHER
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_lobby_switcher_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.open_lobby_switcher(server.as_ref(), &services, ev.uuid);
                                return;
                            }
                            if slot == HOTBAR_SLOT_STATS
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_replays_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "open_replays",
                                );
                                return;
                            }
                        }
                        LobbyProfile::LegacySingleBedWars => {
                            if slot == HOTBAR_SLOT_GAME_SELECTOR
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_game_selector_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.open_game_selector_with_services(
                                    server.as_ref(),
                                    &services,
                                    ev.uuid,
                                );
                                return;
                            }
                            if slot == HOTBAR_SLOT_QUICK_PLAY
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_quick_play_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "quick_join",
                                );
                                return;
                            }
                            if slot == HOTBAR_SLOT_STATS
                                && matches_lobby_hotbar_item(
                                    item,
                                    &lobby_hotbar_stats_localized(lang),
                                    can_build,
                                )
                            {
                                ev.cancelled = true;
                                rt.execute_action(
                                    server.as_ref(),
                                    &services,
                                    &bungee,
                                    ev.uuid,
                                    "stats",
                                );
                                return;
                            }
                        }
                    }

                    if slot == HOTBAR_SLOT_VISIBILITY
                        && item.item_id == ITEM_DYE
                        && matches!(item.damage, 8 | 10)
                        && matches_lobby_hotbar_item(
                            item,
                            &lobby_hotbar_visibility_localized(item.damage == 8, lang),
                            can_build,
                        )
                    {
                        ev.cancelled = true;
                        rt.try_toggle_visibility(server.as_ref(), ev.uuid);
                        return;
                    }
                }

                if !can_build {
                    if let Some(pos) = ev.clicked_block {
                        let block_id = server.get_block_in(&world, pos).block_id();
                        let is_container = matches!(block_id, 54 | 58 | 116 | 130 | 145 | 146);
                        let is_mutable_lobby_block = matches!(
                            block_id,
                            25 | 64 | 69 | 77 | 96 | 107 | 143 | 183..=187 | 193..=197
                        );
                        if is_container || (protect_blocks && is_mutable_lobby_block) {
                            ev.cancelled = true;
                        }
                    }
                }
            });
        }

        // 8. Chest GUI selectors (40 & 41) & player-inventory/container protection across all lobbies
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            let perms = Arc::clone(&ctx.permissions);
            let bungee = ctx.bungee.clone();
            ctx.register_listener(EventPriority::Normal, move |ev: &mut InventoryClickEvent| {
                if ev.cancelled {
                    return;
                }
                if ev.window_id == LOBBY_SWITCHER_WINDOW_ID {
                    // Always cancel all clicks on `window_id == 41`.
                    ev.cancelled = true;
                    if !rt.open_lobby_switchers.read().contains(&ev.uuid) {
                        return;
                    }
                    if !matches!(ev.mode, 0 | 1) || !matches!(ev.button, 0 | 1) {
                        return;
                    }
                    if let Some(act) = lobby_switcher_action_for_slot(ev.slot) {
                        rt.lobby_switcher_rendered_state.remove(&ev.uuid);
                        if rt.open_lobby_switchers.write().remove(&ev.uuid) {
                            server.close_window(ev.uuid, LOBBY_SWITCHER_WINDOW_ID);
                            rt.execute_action(server.as_ref(), &services, &bungee, ev.uuid, act);
                        }
                    }
                    return;
                }

                let in_lobby = server
                    .player_world(ev.uuid)
                    .is_some_and(|w| rt.is_lobby_world(&w));
                if !in_lobby {
                    return;
                }
                if ev.window_id == 0 {
                    if !has_lobby_build_permission(server.as_ref(), perms.as_ref(), ev.uuid) {
                        ev.cancelled = true;
                    }
                    return;
                }
                if matches!(
                    ev.window_id,
                    WINDOW_ID_CHEST
                        | WINDOW_ID_ENDER_CHEST
                        | WINDOW_ID_CRAFTING_TABLE
                        | WINDOW_ID_ENCHANTING_TABLE
                        | WINDOW_ID_ANVIL
                ) {
                    if !has_lobby_build_permission(server.as_ref(), perms.as_ref(), ev.uuid) {
                        ev.cancelled = true;
                    }
                    return;
                }
                if ev.window_id == GAME_SELECTOR_WINDOW_ID {
                    ev.cancelled = true;
                    if !rt.open_selectors.read().contains(&ev.uuid) {
                        return;
                    }
                    if !matches!(ev.mode, 0 | 1) || !matches!(ev.button, 0 | 1) {
                        return;
                    }
                    if let Some(act) = selector_action_for_slot(ev.slot) {
                        rt.selector_rendered_state.remove(&ev.uuid);
                        if rt.open_selectors.write().remove(&ev.uuid) {
                            server.close_window(ev.uuid, GAME_SELECTOR_WINDOW_ID);
                            rt.execute_action(server.as_ref(), &services, &bungee, ev.uuid, act);
                        }
                    }
                }
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            ctx.register_listener(EventPriority::Monitor, move |ev: &mut InventoryCloseEvent| {
                if ev.window_id == GAME_SELECTOR_WINDOW_ID {
                    rt.open_selectors.write().remove(&ev.uuid);
                    rt.selector_rendered_state.remove(&ev.uuid);
                } else if ev.window_id == LOBBY_SWITCHER_WINDOW_ID {
                    rt.open_lobby_switchers.write().remove(&ev.uuid);
                    rt.lobby_switcher_rendered_state.remove(&ev.uuid);
                }
            });
        }

        // 9. Scheduled tasks: NPC look tracking (5 ticks), hologram, scoreboard & GUI refresh (20 ticks)
        {
            let rt = Arc::clone(&self.runtime);
            ctx.schedule_timer(5, 5, move |server| {
                rt.update_npc_looks(server);
            });
        }
        {
            let rt = Arc::clone(&self.runtime);
            let services = Arc::clone(&ctx.services);
            ctx.schedule_timer(20, 20, move |server| {
                rt.refresh_holograms(server, &services);
                rt.refresh_all_scoreboards(server, &services);
                rt.refresh_open_selectors(server, &services);
                rt.refresh_open_lobby_switchers(server, &services);
            });
        }

        // 10. Commands (NEVER register `/l`!)
        ctx.register_command(Arc::new(LobbyCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        ctx.register_command(Arc::new(LobbyHubCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        ctx.register_command(Arc::new(BwLobbyCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        ctx.register_command(Arc::new(DuelLobbyCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        ctx.register_command(Arc::new(SwLobbyCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        ctx.register_command(Arc::new(NpcCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        ctx.register_command(Arc::new(SetLobbyCommand {
            runtime: Arc::clone(&self.runtime),
        }));

        let active_worlds: Vec<String> = self
            .runtime
            .config
            .read()
            .active_lobby_worlds()
            .into_iter()
            .map(|(_, w)| w)
            .collect();
        info!(
            "a05777mc-lobby enabled: worlds={:?}, npcs={}",
            active_worlds,
            self.runtime.active_npcs().len()
        );
        Ok(())
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let _ = ctx.services.remove::<Arc<dyn LobbyApi>>();
        self.runtime.despawn_all_npcs(ctx.server.as_ref());
        let open_sel: Vec<uuid::Uuid> = self.runtime.open_selectors.write().drain().collect();
        self.runtime.selector_rendered_state.clear();
        for uuid in open_sel {
            ctx.server.close_window(uuid, GAME_SELECTOR_WINDOW_ID);
        }
        let open_sw: Vec<uuid::Uuid> = self
            .runtime
            .open_lobby_switchers
            .write()
            .drain()
            .collect();
        self.runtime.lobby_switcher_rendered_state.clear();
        for uuid in open_sw {
            ctx.server.close_window(uuid, LOBBY_SWITCHER_WINDOW_ID);
        }
        self.runtime.last_scoreboard.clear();
        self.runtime.unhide_all_players(ctx.server.as_ref());
        self.runtime.visibility_cooldowns.write().clear();
        self.runtime.npc_click_cooldowns.write().clear();
        self.runtime.pending_lobby_transfers.write().clear();
        Ok(())
    }
}

declare_plugin!(LobbyPlugin);

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use a05777mc_bedwars_api::{
        ArenaConfig, ArenaId, ArenaSnapshot, BedwarsApi, BedwarsMode, BedwarsPlayerStats,
        CosmeticHook, CustomTrapHandler, LeaderboardEntry, LeaderboardMetric, PartyHook,
        PlaceholderProvider, ScoreboardProvider, ShopCategoryProvider, ShopItemDef,
        SpecialItemHandler, StatsStorageBackend, TeamColor, TeamUpgradeHandler,
    };
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::{
        write_utf, BungeeApi, CommandDispatchResult, DuelsApi, LobbyApi, LobbyKind, PartySnapshot,
        PermissionProvider, PlayerSnapshot, PluginManager, ReplayApi, ReplayMatchKind,
        ReplayParticipantSeed, ServerHandle, ServiceRegistry, SkywarsApi, SocialApi,
        BUNGEECORD_CHANNEL,
    };
    use a05777mc_types::{
        BlockPos, BlockState, Direction, EntityId, GameMode, ItemStack, Location, ServerLanguage,
    };
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    fn assert_no_forbidden_player_text(context: &str, text: &str) {
        let lower = text.to_ascii_lowercase();
        for term in ["elo", "mmr", "ranked", "matchmaking"] {
            assert!(
                !lower
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|word| word == term),
                "{context} must never expose forbidden term '{term}': {text:?}"
            );
        }
        assert!(
            !text.contains("匹配机制"),
            "{context} must never expose forbidden term '匹配机制': {text:?}"
        );
    }

    struct MockDuelsService {
        calls: Mutex<Vec<String>>,
        playing: std::sync::atomic::AtomicUsize,
        queued: std::sync::atomic::AtomicUsize,
        mode_counts: Mutex<std::collections::HashMap<String, (usize, usize)>>,
        wins_streak: Mutex<std::collections::HashMap<uuid::Uuid, (u32, u32)>>,
    }

    impl MockDuelsService {
        fn new() -> Self {
            use std::sync::atomic::AtomicUsize;
            let mut mode_counts = std::collections::HashMap::new();
            mode_counts.insert("classic".to_string(), (4, 1));
            mode_counts.insert("nodebuff".to_string(), (6, 2));
            mode_counts.insert("builduhc".to_string(), (2, 1));
            mode_counts.insert("boxing".to_string(), (8, 3));
            mode_counts.insert("bow".to_string(), (2, 0));
            mode_counts.insert("op".to_string(), (4, 1));
            mode_counts.insert("combo".to_string(), (2, 1));
            Self {
                calls: Mutex::new(Vec::new()),
                playing: AtomicUsize::new(28),
                queued: AtomicUsize::new(9),
                mode_counts: Mutex::new(mode_counts),
                wins_streak: Mutex::new(std::collections::HashMap::new()),
            }
        }
    }

    impl DuelsApi for MockDuelsService {
        fn is_in_duel_or_queue(&self, _uuid: uuid::Uuid) -> bool {
            false
        }
        fn is_in_active_duel(&self, _uuid: uuid::Uuid) -> bool {
            false
        }
        fn player_match_world(&self, _uuid: uuid::Uuid) -> Option<String> {
            None
        }
        fn live_counts(&self) -> (usize, usize) {
            use std::sync::atomic::Ordering;
            (
                self.playing.load(Ordering::Relaxed),
                self.queued.load(Ordering::Relaxed),
            )
        }
        fn mode_live_counts(&self, mode_key: &str) -> (usize, usize) {
            self.mode_counts
                .lock()
                .get(mode_key)
                .copied()
                .unwrap_or((0, 0))
        }
        fn open_mode_selector(&self, _server: &dyn ServerHandle, uuid: uuid::Uuid) -> bool {
            self.calls.lock().push(format!("open_mode_selector:{uuid}"));
            true
        }
        fn open_kit_editor(
            &self,
            _server: &dyn ServerHandle,
            uuid: uuid::Uuid,
            mode_key: Option<&str>,
        ) -> bool {
            self.calls
                .lock()
                .push(format!("open_kit_editor:{uuid}:{mode_key:?}"));
            true
        }
        fn enqueue_mode_default(
            &self,
            _server: &dyn ServerHandle,
            _services: &ServiceRegistry,
            uuid: uuid::Uuid,
            mode_key: &str,
        ) -> bool {
            self.calls
                .lock()
                .push(format!("enqueue_mode_default:{uuid}:{mode_key}"));
            true
        }
        fn start_party_duel(
            &self,
            _server: &dyn ServerHandle,
            _services: &ServiceRegistry,
            _leader: uuid::Uuid,
            _team_a: Vec<uuid::Uuid>,
            _team_b: Vec<uuid::Uuid>,
            _mode_key: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        fn player_wins_and_streak(&self, uuid: uuid::Uuid) -> (u32, u32) {
            self.wins_streak
                .lock()
                .get(&uuid)
                .copied()
                .unwrap_or((0, 0))
        }
    }

    struct MockSkywarsService {
        calls: Mutex<Vec<String>>,
        in_skywars: Mutex<std::collections::HashSet<uuid::Uuid>>,
        match_world: Mutex<std::collections::HashMap<uuid::Uuid, String>>,
        playing: std::sync::atomic::AtomicUsize,
        waiting: std::sync::atomic::AtomicUsize,
        mode_counts: Mutex<std::collections::HashMap<String, usize>>,
        wins_kills: Mutex<std::collections::HashMap<uuid::Uuid, (u32, u32)>>,
    }

    impl MockSkywarsService {
        fn new() -> Self {
            use std::sync::atomic::AtomicUsize;
            let mut mode_counts = std::collections::HashMap::new();
            mode_counts.insert("normal".to_string(), 9);
            mode_counts.insert("insane".to_string(), 5);
            Self {
                calls: Mutex::new(Vec::new()),
                in_skywars: Mutex::new(std::collections::HashSet::new()),
                match_world: Mutex::new(std::collections::HashMap::new()),
                playing: AtomicUsize::new(10),
                waiting: AtomicUsize::new(4),
                mode_counts: Mutex::new(mode_counts),
                wins_kills: Mutex::new(std::collections::HashMap::new()),
            }
        }
    }

    impl SkywarsApi for MockSkywarsService {
        fn is_in_skywars(&self, uuid: uuid::Uuid) -> bool {
            self.in_skywars.lock().contains(&uuid)
        }
        fn is_in_active_skywars(&self, uuid: uuid::Uuid) -> bool {
            self.in_skywars.lock().contains(&uuid)
        }
        fn player_match_world(&self, uuid: uuid::Uuid) -> Option<String> {
            self.match_world.lock().get(&uuid).cloned()
        }
        fn live_counts(&self) -> (usize, usize) {
            use std::sync::atomic::Ordering;
            (
                self.playing.load(Ordering::Relaxed),
                self.waiting.load(Ordering::Relaxed),
            )
        }
        fn mode_live_counts(&self, mode_key: &str) -> usize {
            self.mode_counts.lock().get(mode_key).copied().unwrap_or(0)
        }
        fn join_mode(
            &self,
            _server: &dyn ServerHandle,
            _services: &ServiceRegistry,
            uuid: uuid::Uuid,
            mode_key: &str,
        ) -> bool {
            self.calls
                .lock()
                .push(format!("sw_join_mode:{uuid}:{mode_key}"));
            true
        }
        fn open_mode_selector(&self, _server: &dyn ServerHandle, uuid: uuid::Uuid) -> bool {
            self.calls
                .lock()
                .push(format!("sw_open_mode_selector:{uuid}"));
            true
        }
        fn open_kit_selector(&self, _server: &dyn ServerHandle, uuid: uuid::Uuid) -> bool {
            self.calls
                .lock()
                .push(format!("sw_open_kit_selector:{uuid}"));
            true
        }
        fn open_perk_manager(&self, _server: &dyn ServerHandle, uuid: uuid::Uuid) -> bool {
            self.calls
                .lock()
                .push(format!("sw_open_perk_manager:{uuid}"));
            true
        }
        fn player_wins_and_kills(&self, uuid: uuid::Uuid) -> (u32, u32) {
            self.wins_kills
                .lock()
                .get(&uuid)
                .copied()
                .unwrap_or((0, 0))
        }
    }

    struct MockSocialService {
        calls: Mutex<Vec<String>>,
        online_friends: std::sync::atomic::AtomicUsize,
    }

    impl MockSocialService {
        fn new(online_friends: usize) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                online_friends: std::sync::atomic::AtomicUsize::new(online_friends),
            }
        }
    }

    impl SocialApi for MockSocialService {
        fn are_friends(&self, _a: uuid::Uuid, _b: uuid::Uuid) -> bool {
            false
        }
        fn friends_of(&self, _uuid: uuid::Uuid) -> Vec<uuid::Uuid> {
            Vec::new()
        }
        fn online_friends_count(&self, _server: &dyn ServerHandle, _uuid: uuid::Uuid) -> usize {
            self.online_friends
                .load(std::sync::atomic::Ordering::Relaxed)
        }
        fn party_of(&self, _uuid: uuid::Uuid) -> Option<PartySnapshot> {
            None
        }
        fn party_leader(&self, _uuid: uuid::Uuid) -> Option<uuid::Uuid> {
            None
        }
        fn party_members_or_self(&self, uuid: uuid::Uuid) -> Vec<uuid::Uuid> {
            vec![uuid]
        }
        fn open_friends_gui(&self, _server: &dyn ServerHandle, uuid: uuid::Uuid) -> bool {
            self.calls.lock().push(format!("open_friends_gui:{uuid}"));
            true
        }
        fn open_party_gui(&self, _server: &dyn ServerHandle, uuid: uuid::Uuid) -> bool {
            self.calls.lock().push(format!("open_party_gui:{uuid}"));
            true
        }
    }

    struct MockReplayService {
        calls: Mutex<Vec<String>>,
    }

    impl MockReplayService {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl ReplayApi for MockReplayService {
        fn start_recording(
            &self,
            _kind: ReplayMatchKind,
            _mode: &str,
            _arena_world: &str,
            _template_dir: &str,
            _map_name: &str,
            _participants: Vec<ReplayParticipantSeed>,
        ) -> Option<String> {
            None
        }
        fn record_block_change(
            &self,
            _arena_world: &str,
            _pos: BlockPos,
            _old_state: BlockState,
            _new_state: BlockState,
        ) {
        }
        fn record_custom_event(
            &self,
            _arena_world: &str,
            _kind: &str,
            _actor: Option<uuid::Uuid>,
            _target: Option<uuid::Uuid>,
            _detail: &str,
        ) {
        }
        fn finish_recording(&self, _arena_world: &str, _winner_summary: &str) -> Option<String> {
            None
        }
        fn abort_recording(&self, _arena_world: &str) {}
        fn lock_replay(&self, _replay_id: &str, _reason: &str) -> bool {
            false
        }
        fn active_replay_for_player(&self, _uuid: uuid::Uuid) -> Option<String> {
            None
        }
        fn latest_replay_for_player(&self, _uuid: uuid::Uuid) -> Option<String> {
            None
        }
        fn is_watching_replay(&self, _uuid: uuid::Uuid) -> bool {
            false
        }
        fn open_replay_browser(&self, _server: &dyn ServerHandle, uuid: uuid::Uuid) -> bool {
            self.calls
                .lock()
                .push(format!("open_replay_browser:{uuid}"));
            true
        }
    }

    struct MockBedwarsService {
        calls: Mutex<Vec<String>>,
        stats: Mutex<std::collections::HashMap<uuid::Uuid, BedwarsPlayerStats>>,
        solo_online: std::sync::atomic::AtomicUsize,
        doubles_online: std::sync::atomic::AtomicUsize,
        trios_online: std::sync::atomic::AtomicUsize,
        quads_online: std::sync::atomic::AtomicUsize,
        four_v_four_online: std::sync::atomic::AtomicUsize,
        rush_online: std::sync::atomic::AtomicUsize,
    }

    impl MockBedwarsService {
        fn new() -> Self {
            use std::sync::atomic::AtomicUsize;
            Self {
                calls: Mutex::new(Vec::new()),
                stats: Mutex::new(std::collections::HashMap::new()),
                solo_online: AtomicUsize::new(7),
                doubles_online: AtomicUsize::new(12),
                trios_online: AtomicUsize::new(6),
                quads_online: AtomicUsize::new(16),
                four_v_four_online: AtomicUsize::new(8),
                rush_online: AtomicUsize::new(4),
            }
        }
    }

    impl BedwarsApi for MockBedwarsService {
        fn join_arena(&self, player_uuid: uuid::Uuid, arena_id: &str) -> anyhow::Result<()> {
            self.calls
                .lock()
                .push(format!("join_arena:{player_uuid}:{arena_id}"));
            Ok(())
        }
        fn join_mode(&self, player_uuid: uuid::Uuid, mode: BedwarsMode) -> anyhow::Result<ArenaId> {
            self.calls
                .lock()
                .push(format!("join_mode:{player_uuid}:{}", mode.as_str()));
            Ok(format!("{}_arena", mode.as_str()))
        }
        fn quick_join(&self, player_uuid: uuid::Uuid) -> anyhow::Result<ArenaId> {
            self.calls.lock().push(format!("quick_join:{player_uuid}"));
            Ok("lighthouse".to_string())
        }
        fn leave_arena(&self, player_uuid: uuid::Uuid) -> anyhow::Result<()> {
            self.calls.lock().push(format!("leave_arena:{player_uuid}"));
            Ok(())
        }
        fn rejoin_arena(&self, _player_uuid: uuid::Uuid) -> anyhow::Result<ArenaId> {
            Ok("lighthouse".to_string())
        }
        fn spectate_arena(&self, _player_uuid: uuid::Uuid, _arena_id: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn force_start(&self, _arena_id: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn force_stop(&self, _arena_id: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn arenas(&self) -> Vec<ArenaSnapshot> {
            Vec::new()
        }
        fn get_arena(&self, _arena_id: &str) -> Option<ArenaSnapshot> {
            None
        }
        fn online_in_mode(&self, mode: BedwarsMode) -> usize {
            use std::sync::atomic::Ordering;
            match mode {
                BedwarsMode::Solo => self.solo_online.load(Ordering::Relaxed),
                BedwarsMode::Doubles => self.doubles_online.load(Ordering::Relaxed),
                BedwarsMode::Trios => self.trios_online.load(Ordering::Relaxed),
                BedwarsMode::Quads => self.quads_online.load(Ordering::Relaxed),
                BedwarsMode::Custom(ref name) if name == "4v4" => {
                    self.four_v_four_online.load(Ordering::Relaxed)
                }
                BedwarsMode::Custom(ref name) if name == "rush" => {
                    self.rush_online.load(Ordering::Relaxed)
                }
                _ => 0,
            }
        }
        fn total_playing(&self) -> usize {
            use std::sync::atomic::Ordering;
            self.solo_online.load(Ordering::Relaxed)
                + self.doubles_online.load(Ordering::Relaxed)
                + self.trios_online.load(Ordering::Relaxed)
                + self.quads_online.load(Ordering::Relaxed)
                + self.four_v_four_online.load(Ordering::Relaxed)
                + self.rush_online.load(Ordering::Relaxed)
        }
        fn player_arena(&self, _player_uuid: uuid::Uuid) -> Option<ArenaId> {
            Some("lighthouse".to_string())
        }
        fn player_team(&self, _player_uuid: uuid::Uuid) -> Option<TeamColor> {
            None
        }
        fn get_stats(&self, player_uuid: uuid::Uuid) -> Option<BedwarsPlayerStats> {
            self.stats.lock().get(&player_uuid).cloned()
        }
        fn top_leaderboard(
            &self,
            _metric: LeaderboardMetric,
            _limit: usize,
        ) -> Vec<LeaderboardEntry> {
            vec![LeaderboardEntry {
                rank: 1,
                uuid: uuid::Uuid::nil(),
                username: "Technoblade".to_string(),
                value: 1400,
                level: 250,
                prestige: "Gold".to_string(),
            }]
        }
        fn open_item_shop(&self, _player_uuid: uuid::Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn open_upgrades_shop(&self, _player_uuid: uuid::Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn open_quick_buy_editor(&self, player_uuid: uuid::Uuid) -> anyhow::Result<()> {
            self.calls.lock().push(format!("quick_buy:{player_uuid}"));
            Ok(())
        }
        fn register_shop_item(&self, _item: ShopItemDef) {}
        fn register_shop_category(&self, _provider: Arc<dyn ShopCategoryProvider>) {}
        fn register_team_upgrade(&self, _handler: Arc<dyn TeamUpgradeHandler>) {}
        fn register_trap_handler(&self, _handler: Arc<dyn CustomTrapHandler>) {}
        fn register_special_item_handler(&self, _handler: Arc<dyn SpecialItemHandler>) {}
        fn register_cosmetic_hook(&self, _hook: Arc<dyn CosmeticHook>) {}
        fn register_scoreboard_provider(&self, _provider: Arc<dyn ScoreboardProvider>) {}
        fn register_placeholder_provider(&self, _provider: Arc<dyn PlaceholderProvider>) {}
        fn set_party_hook(&self, _hook: Arc<dyn PartyHook>) {}
        fn set_stats_storage(&self, _backend: Arc<dyn StatsStorageBackend>) {}
        fn register_arena(&self, _config: ArenaConfig) -> anyhow::Result<()> {
            Ok(())
        }
        fn reload_arenas(&self) -> anyhow::Result<usize> {
            Ok(0)
        }
    }

    fn real_lobby_config_path() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("config/lobby.toml")
    }

    fn run_lobby_assertions(
        manager: &mut PluginManager,
        server: &Arc<MockServerHandle>,
        bw_service: &Arc<MockBedwarsService>,
    ) {
        // 1. All 27 NPCs & 98 hologram lines spawned across the 4 lobbies on enable:
        //    Main Hub: 3 gateway NPCs (12 lines)
        //    BedWars Lobby: 8 NPCs (5 join * 4 + 3 utility * 3 = 29 lines)
        //    Duels Lobby: 10 NPCs (7 mode * 4 + 3 utility * 3 = 37 lines)
        //    SkyWars Lobby: 6 NPCs (2 mode * 4 + 4 utility * 3 = 20 lines)
        let active_npcs = server.active_npcs();
        assert_eq!(active_npcs.len(), 27);
        assert_eq!(server.active_holograms().len(), 98);
        assert_eq!(
            server.registered_lobby_worlds(),
            vec![
                "bedwars_lobby".to_string(),
                "bw_lobby".to_string(),
                "duels_lobby".to_string(),
                "skywars_lobby".to_string()
            ]
        );
        let lobby_api = manager
            .services()
            .get::<Arc<dyn LobbyApi>>()
            .expect("LobbyApi must be registered in ServiceRegistry");
        assert_eq!(lobby_api.main_lobby_world(), "bw_lobby");
        assert_eq!(
            lobby_api.bedwars_lobby_world().as_deref(),
            Some("bedwars_lobby")
        );
        assert_eq!(lobby_api.duels_lobby_world().as_deref(), Some("duels_lobby"));
        assert_eq!(
            lobby_api.skywars_lobby_world().as_deref(),
            Some("skywars_lobby")
        );

        let alice = uuid::Uuid::new_v4();
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let mut snap = PlayerSnapshot::new(
            EntityId(1),
            alice,
            "Alice",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            addr,
        );
        snap.world = "world".to_string();
        server.add_player(snap);

        let mut alice_stats = BedwarsPlayerStats::new(alice, "Alice");
        alice_stats.level = 15;
        alice_stats.coins = 4200;
        alice_stats.wins = 12;
        alice_stats.final_kills = 48;
        alice_stats.beds_broken = 19;
        alice_stats.winstreak = 3;
        bw_service.stats.lock().insert(alice, alice_stats);

        // 2. PlayerJoinEvent -> transferred to Main Hub (`bw_lobby`), Adventure mode, Main Hub hotbar & scoreboard
        let mut join = PlayerJoinEvent {
            uuid: alice,
            username: "Alice".to_string(),
            join_message: None,
        };
        manager.events().fire(&mut join);
        assert_eq!(server.player_world(alice).as_deref(), Some("bw_lobby"));
        assert_eq!(server.gamemode_changes().last().unwrap().1, GameMode::Adventure);
        assert_eq!(
            server.get_player_slot(alice, SLOT_MAIN_SWITCHER).unwrap().item_id,
            ITEM_COMPASS
        );
        assert_eq!(
            server.get_player_slot(alice, SLOT_MAIN_FRIENDS).unwrap().item_id,
            ITEM_BOOK
        );
        assert_eq!(
            server.get_player_slot(alice, SLOT_MAIN_PARTY).unwrap().item_id,
            ITEM_PAPER
        );
        assert_eq!(
            server.get_player_slot(alice, SLOT_REPLAYS).unwrap().item_id,
            ITEM_CLOCK
        );
        assert_eq!(
            server.get_player_slot(alice, SLOT_VISIBILITY).unwrap().damage,
            10
        );
        let (main_sb_title, main_sb_lines) = server.sidebar_scoreboard(alice).unwrap();
        assert_eq!(main_sb_title, "§6§l主大厅");
        assert!(main_sb_lines.len() <= 15);
        assert_eq!(main_sb_lines.last().map(String::as_str), Some("§7by a05777"));

        // Click `goto_bedwars` gateway NPC in Main Hub -> transfers Alice to `bedwars_lobby`
        let (gw_bw_eid, gw_bw_spec) = active_npcs
            .iter()
            .find(|(_, s)| s.world == "bw_lobby" && s.id == "goto_bedwars")
            .expect("goto_bedwars NPC in bw_lobby");
        server
            .teleport_player(
                alice,
                Location::new(
                    gw_bw_spec.location.x,
                    gw_bw_spec.location.y,
                    gw_bw_spec.location.z + 2.0,
                    0.0,
                    0.0,
                    true,
                ),
            )
            .unwrap();
        let mut gw_click = PlayerInteractEntityEvent {
            uuid: alice,
            target_entity_id: *gw_bw_eid,
            is_attack: false,
            npc_id: Some("goto_bedwars".to_string()),
            cancelled: false,
        };
        manager.events().fire(&mut gw_click);
        assert!(gw_click.cancelled);
        assert_eq!(server.player_world(alice).as_deref(), Some("bedwars_lobby"));

        // BedWars Lobby hotbar (36 Compass, 37 Nether Star, 38 Eye of Ender, 40 Emerald, 44 Dye)
        let compass_item = server.get_player_slot(alice, SLOT_GAME_SELECTOR).unwrap();
        let quick_play_item = server.get_player_slot(alice, SLOT_QUICK_PLAY).unwrap();
        let switcher_item = server.get_player_slot(alice, SLOT_LOBBY_SWITCHER).unwrap();
        let stats_item = server.get_player_slot(alice, SLOT_STATS).unwrap();
        let vis_item = server.get_player_slot(alice, SLOT_VISIBILITY).unwrap();
        assert_eq!(compass_item.item_id, ITEM_COMPASS);
        assert_eq!(quick_play_item.item_id, ITEM_NETHER_STAR);
        assert_eq!(switcher_item.item_id, ITEM_EYE_OF_ENDER);
        assert_eq!(stats_item.item_id, ITEM_EMERALD);
        assert_eq!(vis_item.damage, 10);
        for (label, stack) in [
            ("game_selector", &compass_item),
            ("quick_play", &quick_play_item),
            ("lobby_switcher", &switcher_item),
            ("stats", &stats_item),
            ("visibility", &vis_item),
        ] {
            let name = stack
                .display_name()
                .unwrap_or_else(|| panic!("hotbar item {label} must have display.Name"));
            assert!(
                !name.is_empty() && name.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
                "hotbar item {label} must have Chinese display.Name, got: {name}"
            );
            assert!(
                !stack.lore().is_empty(),
                "hotbar item {label} must have non-empty display.Lore"
            );
            assert_eq!(stack.hide_flags(), Some(a05777mc_types::hide_flags::ALL));
        }
        assert!(vis_item.display_name().unwrap().contains("已显示"));

        assert_eq!(LobbyConfig::default().scoreboard_footer, "§etest.rustmc.dev");

        let (sb_title, sb_lines) = server.sidebar_scoreboard(alice).unwrap();
        assert_eq!(sb_title, "§e§l起床战争大厅");
        assert!(
            sb_lines.len() <= 15,
            "lobby scoreboard must fit within 15-line cap, got {} lines: {:?}",
            sb_lines.len(),
            sb_lines
        );
        assert!(sb_lines.iter().any(|l| l.contains("等级:") && l.contains("15★")));
        assert!(sb_lines.iter().any(|l| l.contains("硬币:") && l.contains("4200")));
        assert!(
            sb_lines.iter().any(|l| l == "§etest.rustmc.dev"),
            "lobby scoreboard must include §etest.rustmc.dev, got: {:?}",
            sb_lines
        );
        assert_eq!(
            sb_lines.last().map(String::as_str),
            Some("§7by a05777"),
            "lobby scoreboard last line must be §7by a05777, got: {:?}",
            sb_lines
        );

        let (tab_header, tab_footer) = server
            .tablist_header_footer(alice)
            .expect("lobby tablist header/footer must be set");
        let tab_header_plain = tab_header.to_plain_text();
        let tab_footer_plain = tab_footer.to_plain_text();
        assert!(
            tab_header_plain.contains("a05777MC"),
            "lobby tablist header must display a05777MC, got: {tab_header_plain:?}"
        );
        assert!(
            tab_footer_plain.contains("test.rustmc.dev"),
            "lobby tablist footer must display test.rustmc.dev, got: {tab_footer_plain:?}"
        );

        assert!(server
            .active_holograms()
            .values()
            .any(|line| line.contains("人正在游玩")));

        // 3. Click every BedWars Lobby NPC (first verify > 6.5 blocks is blocked)
        let bw_npcs: Vec<_> = active_npcs
            .iter()
            .filter(|(_, s)| s.world == "bedwars_lobby" && s.id != "goto_main")
            .collect();
        assert_eq!(bw_npcs.len(), 7);
        if let Some((far_eid, far_spec)) = bw_npcs.iter().find(|(_, s)| s.id == "bw_solo") {
            let mut far_interact = PlayerInteractEntityEvent {
                uuid: alice,
                target_entity_id: **far_eid,
                is_attack: false,
                npc_id: Some(far_spec.id.clone()),
                cancelled: false,
            };
            manager.events().fire(&mut far_interact);
            assert!(far_interact.cancelled, "out-of-reach NPC click must still be cancelled");
            assert!(
                bw_service.calls.lock().is_empty(),
                "out-of-reach (> 6.5 blocks) NPC click must NOT trigger action"
            );
        }

        for (eid, spec) in &bw_npcs {
            // Move Alice within reach (2 blocks away) of each NPC before clicking
            let near_loc = Location::new(
                spec.location.x,
                spec.location.y,
                spec.location.z + 2.0,
                0.0,
                0.0,
                true,
            );
            server.teleport_player(alice, near_loc).unwrap();

            let mut interact = PlayerInteractEntityEvent {
                uuid: alice,
                target_entity_id: **eid,
                is_attack: false,
                npc_id: Some(spec.id.clone()),
                cancelled: false,
            };
            manager.events().fire(&mut interact);
            assert!(interact.cancelled, "NPC click {} must be cancelled", spec.id);
        }
        {
            let calls = bw_service.calls.lock();
            assert!(calls.contains(&format!("join_mode:{alice}:solo")));
            assert!(calls.contains(&format!("join_mode:{alice}:doubles")));
            assert!(calls.contains(&format!("join_mode:{alice}:quads")));
            assert!(calls.contains(&format!("join_mode:{alice}:rush")));
            assert!(calls.contains(&format!("quick_join:{alice}")));
            assert!(calls.contains(&format!("quick_buy:{alice}")));
        }
        // Verify live hologram online count for Rush mode as well
        assert!(server
            .active_holograms()
            .values()
            .any(|line| line.contains("4 人正在游玩")));
        assert!(server
            .sent_messages()
            .iter()
            .any(|(_, c)| c.to_plain_text().contains("胜场排行榜 Top 5")));

        // 4. Game Selector Chest GUI open & click (Doubles + Trios + 4v4 + Rush slots)
        let mut compass_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_COMPASS, 1, 0)),
            clicked_block: None,
            face: Some(Direction::Up),
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut compass_click);
        assert!(compass_click.cancelled);
        let guis = server.opened_guis();
        assert_eq!(guis.len(), 1);
        assert_eq!(guis[0].window_id, GAME_SELECTOR_WINDOW_ID);
        assert_eq!(guis[0].rows, GAME_SELECTOR_ROWS);
        assert_eq!(guis[0].title.to_plain_text(), "起床战争 · 模式选择");
        assert_eq!(guis[0].title.color, Some(a05777mc_types::ChatColor::DarkGray));
        assert_eq!(guis[0].items.len(), 8);
        for (slot_idx, stack) in &guis[0].items {
            let name = stack
                .display_name()
                .unwrap_or_else(|| panic!("selector slot {slot_idx} must have display.Name"));
            assert!(
                !name.is_empty() && name.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
                "selector slot {slot_idx} must have Chinese display.Name, got: {name}"
            );
            assert!(
                !stack.lore().is_empty(),
                "selector slot {slot_idx} must have non-empty display.Lore"
            );
            assert_eq!(stack.hide_flags(), Some(a05777mc_types::hide_flags::ALL));
        }
        let quick_join_slot = guis[0]
            .items
            .iter()
            .find(|(s, _)| *s == 16)
            .map(|(_, item)| item)
            .expect("slot 16 quick join item must exist");
        assert_eq!(quick_join_slot.item_id, ITEM_EYE_OF_ENDER);
        assert!(
            quick_join_slot.lore().iter().any(|l| l.contains("53")),
            "expected total playing count 53 in slot 16 lore: {:?}",
            quick_join_slot.lore()
        );
        let rush_slot = guis[0]
            .items
            .iter()
            .find(|(s, _)| *s == 4)
            .map(|(_, item)| item)
            .expect("slot 4 rush item must exist");
        assert!(
            rush_slot.lore().iter().any(|l| l.contains("4 人正在游玩")),
            "expected live rush online count in slot 4 lore: {:?}",
            rush_slot.lore()
        );
        let trios_slot = guis[0]
            .items
            .iter()
            .find(|(s, _)| *s == 20)
            .map(|(_, item)| item)
            .expect("slot 20 trios item must exist");
        assert!(
            trios_slot.lore().iter().any(|l| l.contains("6 人正在游玩")),
            "expected live trios online count in slot 20 lore: {:?}",
            trios_slot.lore()
        );
        let v4_slot = guis[0]
            .items
            .iter()
            .find(|(s, _)| *s == 24)
            .map(|(_, item)| item)
            .expect("slot 24 4v4 item must exist");
        assert!(
            v4_slot.lore().iter().any(|l| l.contains("8 人正在游玩")),
            "expected live 4v4 online count in slot 24 lore: {:?}",
            v4_slot.lore()
        );

        for (idx, (slot, item_id, mode_str, expected_count)) in [
            (12, ITEM_BED, "doubles", 2usize),
            (4, ITEM_FEATHER, "rush", 2),
            (20, ITEM_BED, "trios", 1),
            (24, ITEM_BED, "4v4", 1),
        ]
        .into_iter()
        .enumerate()
        {
            if idx > 0 {
                // Re-open the Game Selector GUI legitimately before each subsequent click
                // (forged clicks on a closed window_id = 40 must be ignored).
                let mut reopen = PlayerInteractEvent {
                    uuid: alice,
                    item: Some(ItemStack::new(ITEM_COMPASS, 1, 0)),
                    clicked_block: None,
                    face: Some(Direction::Up),
                    is_right_click: true,
                    cancelled: false,
                };
                manager.events().fire(&mut reopen);
                assert!(reopen.cancelled);
            }
            let mut gui_click = InventoryClickEvent {
                uuid: alice,
                window_id: GAME_SELECTOR_WINDOW_ID,
                slot,
                button: 0,
                mode: 0,
                clicked_item: Some(ItemStack::new(item_id, 1, 0)),
                cancelled: false,
            };
            manager.events().fire(&mut gui_click);
            assert!(gui_click.cancelled);
            assert_eq!(
                bw_service
                    .calls
                    .lock()
                    .iter()
                    .filter(|c| *c == &format!("join_mode:{alice}:{mode_str}"))
                    .count(),
                expected_count,
                "expected {expected_count} join_mode call(s) for mode {mode_str}"
            );
        }
        assert_eq!(
            server.closed_windows(),
            vec![
                (alice, GAME_SELECTOR_WINDOW_ID),
                (alice, GAME_SELECTOR_WINDOW_ID),
                (alice, GAME_SELECTOR_WINDOW_ID),
                (alice, GAME_SELECTOR_WINDOW_ID),
            ]
        );

        // 5. Visibility dye toggle (requires hotbar slot 8, dye damage 8|10, 500ms cooldown, random.click sound)
        let mut alice_snap = server.get_player(alice).unwrap();
        alice_snap.held_slot = HOTBAR_SLOT_VISIBILITY;
        server.add_player(alice_snap);

        let sounds_before = server.sounds().len();
        let mut dye_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_DYE, 1, 10)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut dye_click);
        assert!(dye_click.cancelled);
        let hidden_dye = server.get_player_slot(alice, SLOT_VISIBILITY).unwrap();
        assert_eq!(hidden_dye.damage, 8);
        assert!(hidden_dye.display_name().unwrap().contains("已隐藏"));
        assert!(!hidden_dye.lore().is_empty());
        assert!(server.sounds()[sounds_before..]
            .iter()
            .any(|s| s.uuid == Some(alice) && s.sound == "random.click"));

        // Immediate rapid re-click within 500ms cooldown is cancelled but does NOT toggle back
        let sounds_after_first = server.sounds().len();
        let mut rapid_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(hidden_dye.clone()),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut rapid_click);
        assert!(rapid_click.cancelled);
        assert_eq!(server.get_player_slot(alice, SLOT_VISIBILITY).unwrap().damage, 8);
        assert_eq!(server.sounds().len(), sounds_after_first);

        // Wait past 500ms cooldown -> toggle visibility back on -> dye returns to damage 10 and "已显示"
        std::thread::sleep(VISIBILITY_TOGGLE_COOLDOWN + std::time::Duration::from_millis(20));
        let mut dye_click_back = PlayerInteractEvent {
            uuid: alice,
            item: Some(hidden_dye),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut dye_click_back);
        assert!(dye_click_back.cancelled);
        let visible_dye = server.get_player_slot(alice, SLOT_VISIBILITY).unwrap();
        assert_eq!(visible_dye.damage, 10);
        assert!(visible_dye.display_name().unwrap().contains("已显示"));
        assert!(server.sounds()[sounds_after_first..]
            .iter()
            .any(|s| s.uuid == Some(alice) && s.sound == "random.click"));

        // 6. Lobby protection & bypass + void rescue
        let mut brk = BlockBreakEvent {
            uuid: alice,
            pos: BlockPos::new(0, 64, 0),
            previous_state: BlockState::new(1, 0),
            cancelled: false,
        };
        manager.events().fire(&mut brk);
        assert!(brk.cancelled);

        let mut dmg = PlayerDamageEvent {
            uuid: alice,
            attacker: Some(uuid::Uuid::new_v4()),
            damage: 5.0,
            cause: a05777mc_plugin::DamageCause::Melee,
            cancelled: false,
        };
        manager.events().fire(&mut dmg);
        assert!(dmg.cancelled);

        // Grant build perm -> allowed
        manager.permissions().grant_permission(alice, "a05777mc.lobby.build");
        let mut brk_allowed = BlockBreakEvent {
            uuid: alice,
            pos: BlockPos::new(0, 64, 0),
            previous_state: BlockState::new(1, 0),
            cancelled: false,
        };
        manager.events().fire(&mut brk_allowed);
        assert!(!brk_allowed.cancelled);

        // Void rescue below void_y (40.0)
        let tp_before = server.teleports().len();
        let mut fall = PlayerMoveEvent {
            uuid: alice,
            from: Location::new(0.5, 41.0, 0.5, 0.0, 0.0, false),
            to: Location::new(0.5, 39.0, 0.5, 0.0, 0.0, false),
            cancelled: false,
        };
        manager.events().fire(&mut fall);
        assert_eq!(server.teleports().len(), tp_before + 1);

        // 7. Scheduler tick (look-at-player + hologram/scoreboard refresh)
        // Move Alice near bw_solo (-9.5, 66.0, -10.5)
        let mut alice_near = server.get_player(alice).unwrap();
        alice_near.location = Location::new(-6.0, 66.0, -7.0, 0.0, 0.0, true);
        server.add_player(alice_near);
        manager.scheduler().tick(5, server.as_ref());
        manager.scheduler().tick(20, server.as_ref());

        // 8. Commands: /lobby & /npc list & /npc tp
        let sender = CommandSender::Player {
            uuid: alice,
            name: "Alice".to_string(),
        };
        let perms = Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>;
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(server) as Arc<dyn ServerHandle>;
        let bungee = BungeeApi::new(Arc::clone(&server_dyn));
        let services = Arc::clone(manager.services());

        let res = manager.commands().dispatch_with_services(
            sender.clone(),
            "/lobby",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee.clone(),
            Arc::clone(&services),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        assert!(bw_service
            .calls
            .lock()
            .contains(&format!("leave_arena:{alice}")));

        // /npc list requires a05777mc.lobby.admin
        let denied = manager.commands().dispatch_with_services(
            sender.clone(),
            "/npc list",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee.clone(),
            Arc::clone(&services),
        );
        assert!(matches!(denied, CommandDispatchResult::NoPermission(_)));

        manager.permissions().grant_permission(alice, "a05777mc.lobby.admin");
        let npc_ok = manager.commands().dispatch_with_services(
            sender.clone(),
            "/npc tp bw_solo",
            Arc::clone(&server_dyn),
            Arc::clone(&perms),
            bungee,
            services,
        );
        assert_eq!(npc_ok, CommandDispatchResult::Executed);
    }

    #[test]
    fn static_lobby_plugin_with_real_config_and_bungee_action() {
        let data_dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let bw_service = Arc::new(MockBedwarsService::new());
        let bw_dyn: Arc<dyn BedwarsApi> = Arc::clone(&bw_service) as Arc<dyn BedwarsApi>;

        let mut manager = PluginManager::new();
        manager.services().register(bw_dyn);

        let plugin = LobbyPlugin::with_config_path(real_lobby_config_path());
        let rt = plugin.runtime();
        let meta = manager.register_static(Box::new(plugin)).unwrap();
        assert_eq!(meta.id, "a05777mc-lobby");

        manager
            .enable_all(data_dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();
        assert_eq!(server.active_holograms().len(), 98);

        run_lobby_assertions(&mut manager, &server, &bw_service);

        // Verify bungee:<server> action sends BungeeCord Connect payload
        let bob = uuid::Uuid::new_v4();
        let bungee = BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>);
        rt.execute_action(
            server.as_ref(),
            manager.services(),
            &bungee,
            bob,
            "bungee:survival",
        );
        let pms = server.plugin_messages();
        let mut expected = Vec::new();
        write_utf(&mut expected, "Connect").unwrap();
        write_utf(&mut expected, "survival").unwrap();
        assert!(pms
            .iter()
            .any(|m| m.uuid == bob && m.channel == BUNGEECORD_CHANNEL && m.data == expected));

        // Clean disable despawns all NPCs & holograms
        manager.disable_all();
        assert!(server.active_npcs().is_empty());
        assert!(server.active_holograms().is_empty());
    }

    #[test]
    fn lobby_works_gracefully_without_bedwars_api_and_setlobby_saves() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("lobby.toml");
        LobbyConfig::default().save(&cfg_path).unwrap();

        let server = Arc::new(MockServerHandle::new());
        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(LobbyPlugin::with_config_path(cfg_path.clone())))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let p = uuid::Uuid::new_v4();
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        server.add_player(PlayerSnapshot::new(
            EntityId(10),
            p,
            "NoBwPlayer",
            Location::new(12.5, 70.0, -4.5, 45.0, 0.0, true),
            addr,
        ));
        let mut join = PlayerJoinEvent {
            uuid: p,
            username: "NoBwPlayer".to_string(),
            join_message: None,
        };
        manager.events().fire(&mut join);
        assert!(server.sidebar_scoreboard(p).is_some());

        server
            .teleport_player(p, Location::new(12.5, 70.0, -4.5, 45.0, 0.0, true))
            .unwrap();
        manager.permissions().grant_permission(p, "a05777mc.lobby.admin");
        let res = manager.commands().dispatch_with_services(
            CommandSender::Player {
                uuid: p,
                name: "NoBwPlayer".to_string(),
            },
            "/setlobby",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        let saved = LobbyConfig::load_or_default(&cfg_path).unwrap();
        assert!((saved.spawn.x - 12.5).abs() < 1e-6);
        assert!((saved.spawn.y - 70.0).abs() < 1e-6);

        manager.disable_all();
    }

    fn find_lobby_cdylib() -> PathBuf {
        let lib_name = format!(
            "{}a05777mc_lobby.{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_EXTENSION
        );
        let locate = || -> Option<PathBuf> {
            let exe = std::env::current_exe().ok()?;
            for ancestor in exe.ancestors() {
                let candidate = ancestor.join(&lib_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let workspace_root = manifest_dir.parent()?.parent()?;
            for profile in ["debug", "release"] {
                let candidate = workspace_root.join("target").join(profile).join(&lib_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            None
        };

        if let Some(found) = locate() {
            return found;
        }

        let status = std::process::Command::new("cargo")
            .args(["build", "--lib", "-p", "a05777mc-lobby"])
            .status()
            .expect("failed to build a05777mc-lobby cdylib");
        assert!(status.success(), "cargo build --lib -p a05777mc-lobby failed");

        locate().unwrap_or_else(|| panic!("could not locate compiled {lib_name}"))
    }

    #[test]
    fn dynamic_cdylib_loading_and_execution() {
        let cdylib_path = find_lobby_cdylib();
        let data_dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let bw_service = Arc::new(MockBedwarsService::new());
        let bw_dyn: Arc<dyn BedwarsApi> = Arc::clone(&bw_service) as Arc<dyn BedwarsApi>;

        let mut manager = PluginManager::new();
        manager.services().register(bw_dyn);

        // Ensure CWD resolves config/lobby.toml cleanly during dynamic load
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let prev_cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&repo_root).unwrap();

        let meta = manager.load_dynamic_file(&cdylib_path).unwrap();
        assert_eq!(meta.id, "a05777mc-lobby");
        assert_eq!(meta.api_version, PLUGIN_API_VERSION);

        manager
            .enable_all(data_dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();
        std::env::set_current_dir(prev_cwd).unwrap();

        assert_eq!(server.active_holograms().len(), 98);
        run_lobby_assertions(&mut manager, &server, &bw_service);

        manager.disable_all();
        assert!(server.active_npcs().is_empty());
        assert!(server.active_holograms().is_empty());
    }

    #[test]
    fn lobby_fixes_void_cancel_quickbuy_passthrough_and_hub_override() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        server.load_world("bw_lobby", Path::new("maps/bw_lobby"), "empty").unwrap();
        let alice = uuid::Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(10),
            alice,
            "Alice",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        ));
        server.transfer_player_world(alice, "bw_lobby", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(LobbyPlugin::with_config(LobbyConfig::default())))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // LB-03: Void rescue cancels PlayerMoveEvent and exempts AC
        let mut mv = PlayerMoveEvent {
            uuid: alice,
            from: Location::new(0.5, 45.0, 0.5, 0.0, 0.0, true),
            to: Location::new(0.5, 10.0, 0.5, 0.0, 0.0, true),
            cancelled: false,
        };
        manager.events().fire(&mut mv);
        assert!(mv.cancelled);
        assert!(!server.anticheat_exemptions().is_empty());

        // LB-02: Window 3 (BedWars Quick Buy Editor) in lobby is NOT cancelled, window 0 IS cancelled
        let mut quick_buy_click = InventoryClickEvent {
            uuid: alice,
            window_id: 3,
            slot: 20,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        manager.events().fire(&mut quick_buy_click);
        assert!(!quick_buy_click.cancelled);

        let mut player_inv_click = InventoryClickEvent {
            uuid: alice,
            window_id: 0,
            slot: 36,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        manager.events().fire(&mut player_inv_click);
        assert!(player_inv_click.cancelled);

        // Lobby ender chest / world chest anti-smuggling protection (windows 50/51 & blocks 54/130/146)
        for win_id in [WINDOW_ID_CHEST, WINDOW_ID_ENDER_CHEST] {
            let mut container_click = InventoryClickEvent {
                uuid: alice,
                window_id: win_id,
                slot: 0,
                button: 0,
                mode: 0,
                clicked_item: None,
                cancelled: false,
            };
            manager.events().fire(&mut container_click);
            assert!(
                container_click.cancelled,
                "lobby must cancel container click for window_id={win_id}"
            );
        }
        for (idx, block_id) in [54_u16, 130, 146].into_iter().enumerate() {
            let pos = BlockPos::new(5 + idx as i32, 65, 5);
            server.set_block_in("bw_lobby", pos, BlockState::new(block_id, 0));
            let mut interact_chest = PlayerInteractEvent {
                uuid: alice,
                item: None,
                clicked_block: Some(pos),
                face: Some(Direction::Up),
                is_right_click: true,
                cancelled: false,
            };
            manager.events().fire(&mut interact_chest);
            assert!(
                interact_chest.cancelled,
                "lobby must block right-clicking container block {block_id}"
            );
        }

        // LB-01: `/hub` resolves to LobbyPlugin rather than throwing BungeeCord error
        let res = manager.commands().dispatch(
            CommandSender::Player {
                uuid: alice,
                name: "Alice".to_string(),
            },
            "/hub",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn a05777mc_plugin::PermissionProvider>,
            a05777mc_plugin::BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        assert!(server.plugin_messages().is_empty());
        assert!(server
            .sent_messages()
            .iter()
            .any(|(u, m)| *u == alice && m.to_plain_text().contains("主大厅")));

        manager.disable_all();
    }

    #[test]
    fn lobby_npc_reach_check_blocks_spoofed_far_clicks_and_allows_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let bw_service = Arc::new(MockBedwarsService::new());
        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_service) as Arc<dyn BedwarsApi>);
        manager
            .register_static(Box::new(LobbyPlugin::with_config(LobbyConfig::default())))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let (solo_eid, solo_spec) = server
            .active_npcs()
            .into_iter()
            .find(|(_, s)| s.id == "bw_solo")
            .expect("bw_solo NPC");
        let npc_loc = solo_spec.location;

        let player_id = uuid::Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(20),
            player_id,
            "ReachTester",
            Location::new(npc_loc.x + 6.51, npc_loc.y, npc_loc.z, 0.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        );
        snap.world = solo_spec.world.clone();
        server.add_player(snap);

        // Just outside 6.5 blocks -> cancelled, NO action dispatched
        let mut far = PlayerInteractEntityEvent {
            uuid: player_id,
            target_entity_id: solo_eid,
            is_attack: false,
            npc_id: Some("bw_solo".to_string()),
            cancelled: false,
        };
        manager.events().fire(&mut far);
        assert!(far.cancelled);
        assert!(bw_service.calls.lock().is_empty());

        // Exactly at 6.5 blocks boundary -> allowed
        server
            .teleport_player(
                player_id,
                Location::new(npc_loc.x + 6.5, npc_loc.y, npc_loc.z, 0.0, 0.0, true),
            )
            .unwrap();
        let mut boundary = PlayerInteractEntityEvent {
            uuid: player_id,
            target_entity_id: solo_eid,
            is_attack: false,
            npc_id: Some("bw_solo".to_string()),
            cancelled: false,
        };
        manager.events().fire(&mut boundary);
        assert!(boundary.cancelled);
        assert_eq!(
            bw_service.calls.lock().as_slice(),
            &[format!("join_mode:{player_id}:solo")]
        );

        manager.disable_all();
    }

    #[test]
    fn visibility_dye_requires_hotbar_slot_8_valid_damage_and_respects_500ms_cooldown() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let plugin = LobbyPlugin::with_config(LobbyConfig::default());
        let rt = plugin.runtime();

        let mut manager = PluginManager::new();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let builder = uuid::Uuid::new_v4();
        let other = uuid::Uuid::new_v4();
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);

        let mut s1 = PlayerSnapshot::new(
            EntityId(30),
            builder,
            "Builder",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            addr,
        );
        s1.world = "bw_lobby".to_string();
        s1.held_slot = 0;
        server.add_player(s1);

        let mut s2 = PlayerSnapshot::new(
            EntityId(31),
            other,
            "Other",
            Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true),
            addr,
        );
        s2.world = "bw_lobby".to_string();
        server.add_player(s2);

        // 1. Lime dye (damage 10) held in hotbar slot 0 (NOT slot 8) -> ignored, NOT cancelled
        let mut wrong_slot = PlayerInteractEvent {
            uuid: builder,
            item: Some(ItemStack::new(ITEM_DYE, 1, 10)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut wrong_slot);
        assert!(!wrong_slot.cancelled);
        assert!(!rt.is_player_hidden(builder));
        assert!(server.sounds().is_empty());

        // 2. Red dye (damage 1, not 8|10) held in hotbar slot 8 -> ignored, NOT cancelled
        let mut s1_slot8 = server.get_player(builder).unwrap();
        s1_slot8.held_slot = HOTBAR_SLOT_VISIBILITY;
        server.add_player(s1_slot8);

        let mut wrong_damage = PlayerInteractEvent {
            uuid: builder,
            item: Some(ItemStack::new(ITEM_DYE, 1, 1)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut wrong_damage);
        assert!(!wrong_damage.cancelled);
        assert!(!rt.is_player_hidden(builder));
        assert!(server.sounds().is_empty());

        // 3. Valid visibility dye (damage 10) on hotbar slot 8 -> toggles hidden + plays random.click
        let mut valid_toggle = PlayerInteractEvent {
            uuid: builder,
            item: Some(ItemStack::new(ITEM_DYE, 1, 10)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut valid_toggle);
        assert!(valid_toggle.cancelled);
        assert!(rt.is_player_hidden(builder));
        assert_eq!(server.sounds().len(), 1);
        assert_eq!(server.sounds()[0].sound, "random.click");

        // 4. Rapid spam within 500ms -> cancelled, does NOT toggle back, no extra sound
        let mut spam = PlayerInteractEvent {
            uuid: builder,
            item: Some(ItemStack::new(ITEM_DYE, 1, 8)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut spam);
        assert!(spam.cancelled);
        assert!(rt.is_player_hidden(builder));
        assert_eq!(server.sounds().len(), 1);

        // 5. PlayerQuitEvent clears cooldown tracking cleanly
        manager.events().fire(&mut PlayerQuitEvent {
            uuid: builder,
            username: "Builder".to_string(),
            quit_message: None,
        });
        assert!(!rt.visibility_cooldowns.read().contains_key(&builder));

        manager.disable_all();
    }

    #[test]
    fn lobby_command_avoids_double_teleport_after_bedwars_leave_arena() {
        struct TransferringLeaveBedwars {
            server: Arc<MockServerHandle>,
            in_arena: Mutex<std::collections::HashSet<uuid::Uuid>>,
            leave_calls: Mutex<usize>,
        }

        impl BedwarsApi for TransferringLeaveBedwars {
            fn join_arena(&self, _: uuid::Uuid, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn join_mode(&self, _: uuid::Uuid, _: BedwarsMode) -> anyhow::Result<ArenaId> {
                Ok("lighthouse".into())
            }
            fn quick_join(&self, _: uuid::Uuid) -> anyhow::Result<ArenaId> {
                Ok("lighthouse".into())
            }
            fn leave_arena(&self, player_uuid: uuid::Uuid) -> anyhow::Result<()> {
                *self.leave_calls.lock() += 1;
                self.in_arena.lock().remove(&player_uuid);
                let spawn = self
                    .server
                    .world_spawn_location("bw_lobby")
                    .unwrap_or_else(|| Location::new(0.5, 65.0, 0.5, 180.0, 0.0, true));
                self.server
                    .transfer_player_world(player_uuid, "bw_lobby", spawn);
                Ok(())
            }
            fn rejoin_arena(&self, _: uuid::Uuid) -> anyhow::Result<ArenaId> {
                Ok("lighthouse".into())
            }
            fn spectate_arena(&self, _: uuid::Uuid, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn force_start(&self, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn force_stop(&self, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn arenas(&self) -> Vec<ArenaSnapshot> {
                Vec::new()
            }
            fn get_arena(&self, _: &str) -> Option<ArenaSnapshot> {
                None
            }
            fn online_in_mode(&self, _: BedwarsMode) -> usize {
                0
            }
            fn total_playing(&self) -> usize {
                0
            }
            fn player_arena(&self, player_uuid: uuid::Uuid) -> Option<ArenaId> {
                self.in_arena
                    .lock()
                    .contains(&player_uuid)
                    .then(|| "lighthouse".to_string())
            }
            fn player_team(&self, _: uuid::Uuid) -> Option<TeamColor> {
                None
            }
            fn get_stats(&self, _: uuid::Uuid) -> Option<BedwarsPlayerStats> {
                None
            }
            fn top_leaderboard(&self, _: LeaderboardMetric, _: usize) -> Vec<LeaderboardEntry> {
                Vec::new()
            }
            fn open_item_shop(&self, _: uuid::Uuid) -> anyhow::Result<()> {
                Ok(())
            }
            fn open_upgrades_shop(&self, _: uuid::Uuid) -> anyhow::Result<()> {
                Ok(())
            }
            fn open_quick_buy_editor(&self, _: uuid::Uuid) -> anyhow::Result<()> {
                Ok(())
            }
            fn register_shop_item(&self, _: ShopItemDef) {}
            fn register_shop_category(&self, _: Arc<dyn ShopCategoryProvider>) {}
            fn register_team_upgrade(&self, _: Arc<dyn TeamUpgradeHandler>) {}
            fn register_trap_handler(&self, _: Arc<dyn CustomTrapHandler>) {}
            fn register_special_item_handler(&self, _: Arc<dyn SpecialItemHandler>) {}
            fn register_cosmetic_hook(&self, _: Arc<dyn CosmeticHook>) {}
            fn register_scoreboard_provider(&self, _: Arc<dyn ScoreboardProvider>) {}
            fn register_placeholder_provider(&self, _: Arc<dyn PlaceholderProvider>) {}
            fn set_party_hook(&self, _: Arc<dyn PartyHook>) {}
            fn set_stats_storage(&self, _: Arc<dyn StatsStorageBackend>) {}
            fn register_arena(&self, _: ArenaConfig) -> anyhow::Result<()> {
                Ok(())
            }
            fn reload_arenas(&self) -> anyhow::Result<usize> {
                Ok(0)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        server
            .load_world("arena_lighthouse", Path::new("maps/lighthouse"), "empty")
            .unwrap();

        let mut manager = PluginManager::new();
        server.attach_event_bus(Arc::clone(manager.events()));

        let bw = Arc::new(TransferringLeaveBedwars {
            server: Arc::clone(&server),
            in_arena: Mutex::new(std::collections::HashSet::new()),
            leave_calls: Mutex::new(0),
        });
        manager
            .services()
            .register(Arc::clone(&bw) as Arc<dyn BedwarsApi>);
        let single_cfg = LobbyConfig {
            bedwars_lobby: None,
            duels_lobby: None,
            skywars_lobby: None,
            ..Default::default()
        };
        manager
            .register_static(Box::new(LobbyPlugin::with_config(single_cfg)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let p = uuid::Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(40),
            p,
            "ArenaLeaver",
            Location::new(10.0, 70.0, 10.0, 0.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        );
        snap.world = "arena_lighthouse".to_string();
        server.add_player(snap);
        bw.in_arena.lock().insert(p);

        let sender = CommandSender::Player {
            uuid: p,
            name: "ArenaLeaver".to_string(),
        };
        let res = manager.commands().dispatch_with_services(
            sender.clone(),
            "/lobby",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        assert_eq!(*bw.leave_calls.lock(), 1);
        assert_eq!(server.player_world(p).as_deref(), Some("bw_lobby"));
        // Exactly ONE world transfer (from leave_arena) and ZERO redundant teleport_player calls!
        assert_eq!(server.world_transfers().len(), 1);
        assert!(
            server.teleports().is_empty(),
            "expected no redundant teleport_player after leave_arena moved player to bw_lobby, got {:?}",
            server.teleports()
        );
        // Lobby state was applied exactly once via PlayerWorldChangeEvent
        assert_eq!(server.gamemode_changes().len(), 1);
        assert_eq!(
            server.get_player_slot(p, SLOT_GAME_SELECTOR).map(|i| i.item_id),
            Some(ITEM_COMPASS)
        );

        // Running `/lobby` when ALREADY in bw_lobby DOES teleport back to hub spawn
        let res2 = manager.commands().dispatch_with_services(
            sender,
            "/lobby",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res2, CommandDispatchResult::Executed);
        assert_eq!(server.teleports().len(), 1);

        manager.disable_all();
    }

    #[test]
    fn game_selector_in_place_refresh_and_world_change_close_cleanup() {
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let bw_service = Arc::new(MockBedwarsService::new());
        let plugin = LobbyPlugin::with_config(LobbyConfig::default());
        let rt = plugin.runtime();

        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_service) as Arc<dyn BedwarsApi>);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let p = uuid::Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(50),
            p,
            "SelectorViewer",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        );
        snap.world = "bw_lobby".to_string();
        server.add_player(snap);

        // Open Game Selector GUI
        rt.open_game_selector_with_services(server.as_ref(), manager.services(), p);
        assert!(rt.open_selectors.read().contains(&p));
        assert_eq!(server.opened_guis().len(), 1);
        assert!(server.updated_guis().is_empty());

        // Change Trios & 4v4 online counts and tick 20 ticks -> in-place update_chest_gui without reopening
        bw_service.trios_online.store(19, Ordering::Relaxed);
        bw_service.four_v_four_online.store(14, Ordering::Relaxed);
        manager.scheduler().tick(20, server.as_ref());

        assert_eq!(
            server.opened_guis().len(),
            1,
            "in-place refresh must not send a second OpenWindow"
        );
        let updates = server.updated_guis();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].window_id, GAME_SELECTOR_WINDOW_ID);
        let trios_lore = updates[0]
            .items
            .iter()
            .find(|(s, _)| *s == 20)
            .unwrap()
            .1
            .lore();
        assert!(trios_lore.iter().any(|l| l.contains("19 人正在游玩")));
        let v4_lore = updates[0]
            .items
            .iter()
            .find(|(s, _)| *s == 24)
            .unwrap()
            .1
            .lore();
        assert!(v4_lore.iter().any(|l| l.contains("14 人正在游玩")));

        // Leaving lobby world while selector is open cleanly closes the window & clears tracking
        manager.events().fire(&mut PlayerWorldChangeEvent {
            uuid: p,
            from_world: "bw_lobby".to_string(),
            to_world: "arena_lighthouse".to_string(),
        });
        assert!(!rt.open_selectors.read().contains(&p));
        assert_eq!(server.closed_windows(), vec![(p, GAME_SELECTOR_WINDOW_ID)]);

        // Re-open in lobby and verify on_disable also closes any open selector cleanly
        rt.open_game_selector_with_services(server.as_ref(), manager.services(), p);
        assert!(rt.open_selectors.read().contains(&p));
        manager.disable_all();
        assert!(rt.open_selectors.read().is_empty());
        assert_eq!(
            server.closed_windows(),
            vec![(p, GAME_SELECTOR_WINDOW_ID), (p, GAME_SELECTOR_WINDOW_ID)]
        );
    }

    #[test]
    fn npc_tp_in_bedwars_arena_calls_leave_arena_and_exempts_anticheat() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        server
            .load_world("arena_lighthouse", Path::new("maps/lighthouse"), "empty")
            .unwrap();
        let bw_service = Arc::new(MockBedwarsService::new());

        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_service) as Arc<dyn BedwarsApi>);
        let plugin = LobbyPlugin::with_config(LobbyConfig::default());
        let rt = plugin.runtime();
        let meta = manager.register_static(Box::new(plugin)).unwrap();
        assert_eq!(meta.version, env!("CARGO_PKG_VERSION"));
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let admin = uuid::Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(60),
            admin,
            "AdminTp",
            Location::new(20.0, 72.0, 20.0, 0.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        );
        snap.world = "arena_lighthouse".to_string();
        server.add_player(snap);
        manager
            .permissions()
            .grant_permission(admin, "a05777mc.lobby.admin");

        let solo_loc = rt
            .active_npcs()
            .into_iter()
            .find(|n| n.id == "bw_solo")
            .expect("bw_solo NPC")
            .location;

        let res = manager.commands().dispatch_with_services(
            CommandSender::Player {
                uuid: admin,
                name: "AdminTp".to_string(),
            },
            "/npc tp bw_solo",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        assert!(
            bw_service
                .calls
                .lock()
                .contains(&format!("leave_arena:{admin}")),
            "/npc tp while inside a BedWars arena must call BedwarsApi::leave_arena first"
        );
        assert!(
            server.anticheat_exemptions().contains(&(admin, 40)),
            "/npc tp must grant 40-tick anticheat exemption before moving player"
        );
        assert_eq!(server.player_world(admin).as_deref(), Some("bedwars_lobby"));
        let final_loc = server.get_player(admin).unwrap().location;
        assert!((final_loc.x - solo_loc.x).abs() < 1e-6);
        assert!((final_loc.y - solo_loc.y).abs() < 1e-6);
        assert!((final_loc.z - solo_loc.z).abs() < 1e-6);

        manager.disable_all();
    }

    #[test]
    fn game_selector_rejects_forged_unopened_and_invalid_click_modes() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let bw_service = Arc::new(MockBedwarsService::new());
        let plugin = LobbyPlugin::with_config(LobbyConfig::default());
        let rt = plugin.runtime();

        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_service) as Arc<dyn BedwarsApi>);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let p = uuid::Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(61),
            p,
            "ClickTester",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        );
        snap.world = "bw_lobby".to_string();
        server.add_player(snap);

        // 1. Forged ClickWindow(window_id = 40) WITHOUT an open selector -> cancelled, NO action!
        let mut forged = InventoryClickEvent {
            uuid: p,
            window_id: GAME_SELECTOR_WINDOW_ID,
            slot: 10,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(ITEM_BED, 1, 14)),
            cancelled: false,
        };
        manager.events().fire(&mut forged);
        assert!(forged.cancelled);
        assert!(bw_service.calls.lock().is_empty());
        assert!(server.closed_windows().is_empty());

        // 2. Open selector -> drag (5), drop (4), middle-click (3), hotbar-swap (2), double-click (6),
        //    and invalid button (2) must all be cancelled WITHOUT triggering action or closing GUI.
        rt.open_game_selector_with_services(server.as_ref(), manager.services(), p);
        assert!(rt.open_selectors.read().contains(&p));

        for (mode, button) in [(2, 0), (3, 2), (4, 0), (4, 1), (5, 1), (6, 0), (0, 2), (1, 2)] {
            let mut bad_click = InventoryClickEvent {
                uuid: p,
                window_id: GAME_SELECTOR_WINDOW_ID,
                slot: 10,
                button,
                mode,
                clicked_item: Some(ItemStack::new(ITEM_BED, 1, 14)),
                cancelled: false,
            };
            manager.events().fire(&mut bad_click);
            assert!(
                bad_click.cancelled,
                "invalid click (mode={mode}, button={button}) must still be cancelled"
            );
            assert!(
                bw_service.calls.lock().is_empty(),
                "invalid click (mode={mode}, button={button}) must NOT trigger action"
            );
            assert!(
                rt.open_selectors.read().contains(&p),
                "invalid click (mode={mode}, button={button}) must keep selector open"
            );
        }
        assert!(server.closed_windows().is_empty());

        // 3. Legitimate normal left-click (mode=0, button=0) executes action and closes selector
        let mut valid_left = InventoryClickEvent {
            uuid: p,
            window_id: GAME_SELECTOR_WINDOW_ID,
            slot: 10,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(ITEM_BED, 1, 14)),
            cancelled: false,
        };
        manager.events().fire(&mut valid_left);
        assert!(valid_left.cancelled);
        assert!(!rt.open_selectors.read().contains(&p));
        assert_eq!(bw_service.calls.lock().as_slice(), &[format!("join_mode:{p}:solo")]);
        assert_eq!(server.closed_windows(), vec![(p, GAME_SELECTOR_WINDOW_ID)]);

        // 4. Replaying click immediately after close does NOT trigger a second action
        let mut replay = InventoryClickEvent {
            uuid: p,
            window_id: GAME_SELECTOR_WINDOW_ID,
            slot: 10,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(ITEM_BED, 1, 14)),
            cancelled: false,
        };
        manager.events().fire(&mut replay);
        assert!(replay.cancelled);
        assert_eq!(bw_service.calls.lock().len(), 1);

        // 5. Re-open selector -> shift-right-click (mode=1, button=1) executes action cleanly
        rt.open_game_selector_with_services(server.as_ref(), manager.services(), p);
        let mut valid_shift_right = InventoryClickEvent {
            uuid: p,
            window_id: GAME_SELECTOR_WINDOW_ID,
            slot: 12,
            button: 1,
            mode: 1,
            clicked_item: Some(ItemStack::new(ITEM_BED, 1, 3)),
            cancelled: false,
        };
        manager.events().fire(&mut valid_shift_right);
        assert!(valid_shift_right.cancelled);
        assert!(!rt.open_selectors.read().contains(&p));
        assert_eq!(
            bw_service.calls.lock().as_slice(),
            &[
                format!("join_mode:{p}:solo"),
                format!("join_mode:{p}:doubles")
            ]
        );

        // 6. Re-open -> InventoryCloseEvent -> subsequent click ignored
        rt.open_game_selector_with_services(server.as_ref(), manager.services(), p);
        manager.events().fire(&mut InventoryCloseEvent {
            uuid: p,
            window_id: GAME_SELECTOR_WINDOW_ID,
        });
        assert!(!rt.open_selectors.read().contains(&p));
        let mut after_close = InventoryClickEvent {
            uuid: p,
            window_id: GAME_SELECTOR_WINDOW_ID,
            slot: 14,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(ITEM_BED, 1, 4)),
            cancelled: false,
        };
        manager.events().fire(&mut after_close);
        assert!(after_close.cancelled);
        assert_eq!(bw_service.calls.lock().len(), 2);

        manager.disable_all();
    }

    #[test]
    fn concurrent_spawn_all_npcs_leaves_zero_leaked_npcs_or_holograms() {
        let server = Arc::new(MockServerHandle::new());
        let services = Arc::new(a05777mc_plugin::ServiceRegistry::new());
        services.register(Arc::new(MockBedwarsService::new()) as Arc<dyn BedwarsApi>);
        let rt = Arc::new(LobbyRuntime::new(LobbyConfig::default(), None));

        let thread_count = 8;
        let iterations = 25;
        let barrier = Arc::new(std::sync::Barrier::new(thread_count));

        let handles: Vec<_> = (0..thread_count)
            .map(|_| {
                let rt = Arc::clone(&rt);
                let server = Arc::clone(&server);
                let services = Arc::clone(&services);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    for _ in 0..iterations {
                        rt.spawn_all_npcs(server.as_ref(), services.as_ref());
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap();
        }

        let tracked = rt.active_npcs();
        let server_npcs = server.active_npcs();
        let server_holos = server.active_holograms();
        assert_eq!(tracked.len(), 27);
        assert_eq!(
            server_npcs.len(),
            27,
            "concurrent spawn_all_npcs leaked ghost NPCs: {server_npcs:?}"
        );
        assert_eq!(
            server_holos.len(),
            98,
            "concurrent spawn_all_npcs leaked ArmorStand holograms: count={}",
            server_holos.len()
        );
        for npc in &tracked {
            assert!(server_npcs.contains_key(&npc.entity_id));
            for hid in &npc.hologram_entity_ids {
                assert!(server_holos.contains_key(hid));
            }
        }

        rt.despawn_all_npcs(server.as_ref());
        assert!(server.active_npcs().is_empty());
        assert!(server.active_holograms().is_empty());

        // Also stress-test concurrent `/npc reload` command execution from multiple threads
        let reload_dir = tempfile::tempdir().unwrap();
        let reload_path = reload_dir.path().join("lobby.toml");
        LobbyConfig::default().save(&reload_path).unwrap();
        *rt.config_path.write() = Some(reload_path);

        let cmd = Arc::new(NpcCommand {
            runtime: Arc::clone(&rt),
        });
        let pm = PluginManager::new();
        let perms: Arc<dyn PermissionProvider> = Arc::clone(pm.permissions()) as Arc<dyn PermissionProvider>;
        let reload_barrier = Arc::new(std::sync::Barrier::new(4));
        let reload_handles: Vec<_> = (0..4)
            .map(|_| {
                let cmd = Arc::clone(&cmd);
                let server = Arc::clone(&server);
                let services = Arc::clone(&services);
                let perms = Arc::clone(&perms);
                let barrier = Arc::clone(&reload_barrier);
                std::thread::spawn(move || {
                    use a05777mc_plugin::CommandHandler;
                    barrier.wait();
                    for _ in 0..10 {
                        let srv_dyn: Arc<dyn ServerHandle> =
                            Arc::clone(&server) as Arc<dyn ServerHandle>;
                        let ctx = a05777mc_plugin::CommandContext {
                            sender: CommandSender::Console,
                            label: "npc".to_string(),
                            args: vec!["reload".to_string()],
                            bungee: BungeeApi::new(Arc::clone(&srv_dyn)),
                            server: srv_dyn,
                            permissions: Arc::clone(&perms),
                            services: Arc::clone(&services),
                        };
                        cmd.execute(&ctx).unwrap();
                    }
                })
            })
            .collect();
        for handle in reload_handles {
            handle.join().unwrap();
        }
        assert_eq!(server.active_npcs().len(), 27);
        assert_eq!(server.active_holograms().len(), 98);
        assert_eq!(rt.active_npcs().len(), 27);
    }

    #[test]
    fn on_disable_unhides_all_hidden_player_pairs() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let plugin = LobbyPlugin::with_config(LobbyConfig::default());
        let rt = plugin.runtime();

        let mut manager = PluginManager::new();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let alice = uuid::Uuid::new_v4();
        let bob = uuid::Uuid::new_v4();
        let charlie = uuid::Uuid::new_v4();

        for (eid, uuid, name) in [
            (EntityId(70), alice, "Alice"),
            (EntityId(71), bob, "Bob"),
            (EntityId(72), charlie, "Charlie"),
        ] {
            let mut snap =
                PlayerSnapshot::new(eid, uuid, name, Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true), addr);
            snap.world = "bw_lobby".to_string();
            server.add_player(snap);
        }

        assert_eq!(rt.try_toggle_visibility(server.as_ref(), alice), Some(true));
        assert_eq!(rt.try_toggle_visibility(server.as_ref(), bob), Some(true));

        assert!(server.is_player_hidden(alice, bob));
        assert!(server.is_player_hidden(alice, charlie));
        assert!(server.is_player_hidden(bob, alice));
        assert!(server.is_player_hidden(bob, charlie));

        manager.disable_all();

        assert!(rt.hidden_players.read().is_empty());
        for viewer in [alice, bob, charlie] {
            for target in [alice, bob, charlie] {
                assert!(
                    !server.is_player_hidden(viewer, target),
                    "pair ({viewer}, {target}) must be unhidden on plugin disable"
                );
            }
        }
    }

    #[test]
    fn setlobby_save_failure_does_not_mutate_memory_and_world_switch_aligns_world_dir() {
        // Part A: Save failure (parent path is a regular file -> deterministic failure even as root)
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("not_a_directory");
        std::fs::write(&blocker, b"blocker").unwrap();
        let broken_path = blocker.join("lobby.toml");

        let server = Arc::new(MockServerHandle::new());
        server
            .load_world("custom_hub", Path::new("maps/custom_hub"), "empty")
            .unwrap();
        let plugin = LobbyPlugin::with_config_path(broken_path);
        let rt = plugin.runtime();

        let mut manager = PluginManager::new();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let orig_cfg = rt.config.read().clone();
        let admin = uuid::Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(80),
            admin,
            "SetLobbyAdmin",
            Location::new(99.5, 80.0, -42.5, 90.0, 5.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        );
        snap.world = "custom_hub".to_string();
        server.add_player(snap);
        manager
            .permissions()
            .grant_permission(admin, "a05777mc.lobby.admin");

        let res = manager.commands().dispatch_with_services(
            CommandSender::Player {
                uuid: admin,
                name: "SetLobbyAdmin".to_string(),
            },
            "/setlobby",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert!(
            matches!(res, CommandDispatchResult::Error(_)),
            "expected /setlobby save failure to return Error, got {res:?}"
        );
        assert_eq!(
            *rt.config.read(),
            orig_cfg,
            "/setlobby save failure must NOT mutate in-memory LobbyConfig"
        );
        assert!(
            server
                .active_npcs()
                .values()
                .filter(|n| matches!(n.id.as_str(), "goto_bedwars" | "goto_duels" | "goto_skywars"))
                .all(|n| n.world == "bw_lobby"),
            "Main lobby NPCs must remain in original world after failed /setlobby"
        );

        // Part B: Valid path + switching to a different world clears mismatched world_dir & warns admin
        let valid_dir = tempfile::tempdir().unwrap();
        let valid_path = valid_dir.path().join("lobby.toml");
        LobbyConfig::default().save(&valid_path).unwrap();
        *rt.config_path.write() = Some(valid_path.clone());

        let res_ok = manager.commands().dispatch_with_services(
            CommandSender::Player {
                uuid: admin,
                name: "SetLobbyAdmin".to_string(),
            },
            "/setlobby",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res_ok, CommandDispatchResult::Executed);

        let committed = rt.config.read().clone();
        assert_eq!(committed.world_name, "custom_hub");
        assert!(
            committed.world_dir.is_empty(),
            "mismatched world_dir ('maps/bw_lobby') must be cleared when switching to 'custom_hub', got {:?}",
            committed.world_dir
        );
        assert!((committed.spawn.x - 99.5).abs() < 1e-6);

        let disk_cfg = LobbyConfig::load_or_default(&valid_path).unwrap();
        assert_eq!(disk_cfg, committed);

        // No stray temp files left behind by atomic save
        let entries: Vec<_> = std::fs::read_dir(valid_dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["lobby.toml".to_string()]);

        // Verify atomic save cleans up temp file when rename fails (target path is a directory)
        let dir_target = valid_dir.path().join("as_directory");
        std::fs::create_dir_all(&dir_target).unwrap();
        assert!(LobbyConfig::default().save(&dir_target).is_err());
        let remaining_entries: Vec<_> = std::fs::read_dir(valid_dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !remaining_entries.iter().any(|n| n.contains(".tmp.")),
            "failed atomic save leaked temporary file: {remaining_entries:?}"
        );

        assert!(
            server
                .sent_messages()
                .iter()
                .any(|(u, m)| *u == admin && m.to_plain_text().contains("world_dir")),
            "admin must be warned about world_dir mismatch when switching lobby world"
        );
        assert_eq!(server.active_npcs().len(), 27);
        assert_eq!(
            server
                .active_npcs()
                .values()
                .filter(|n| n.world == "custom_hub")
                .count(),
            3
        );
        assert_eq!(
            server
                .active_npcs()
                .values()
                .filter(|n| n.world == "bedwars_lobby")
                .count(),
            8
        );
        assert_eq!(
            server
                .active_npcs()
                .values()
                .filter(|n| n.world == "duels_lobby")
                .count(),
            10
        );
        assert_eq!(
            server
                .active_npcs()
                .values()
                .filter(|n| n.world == "skywars_lobby")
                .count(),
            6
        );

        manager.disable_all();
    }

    #[test]
    fn lobby_hotbar_slot_matching_and_builder_block_interaction_protection() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let bw_service = Arc::new(MockBedwarsService::new());
        let plugin = LobbyPlugin::with_config(LobbyConfig::single_lobby_for_language(
            ServerLanguage::Zh,
        ));
        let rt = plugin.runtime();

        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_service) as Arc<dyn BedwarsApi>);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let guest = uuid::Uuid::new_v4();
        let builder = uuid::Uuid::new_v4();

        let mut g_snap = PlayerSnapshot::new(
            EntityId(90),
            guest,
            "Guest",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            addr,
        );
        g_snap.world = "bw_lobby".to_string();
        g_snap.held_slot = 2; // wrong slot for all lobby hotbar items
        server.add_player(g_snap);

        let mut b_snap = PlayerSnapshot::new(
            EntityId(91),
            builder,
            "LobbyBuilder",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            addr,
        );
        b_snap.world = "bw_lobby".to_string();
        b_snap.held_slot = HOTBAR_SLOT_GAME_SELECTOR;
        server.add_player(b_snap);
        manager
            .permissions()
            .grant_permission(builder, "a05777mc.lobby.build");

        // 1. Non-builder holding compass/nether_star/emerald in wrong hotbar slot (2) -> ignored
        for item_id in [ITEM_COMPASS, ITEM_NETHER_STAR, ITEM_EMERALD] {
            let mut wrong_slot = PlayerInteractEvent {
                uuid: guest,
                item: Some(ItemStack::new(item_id, 1, 0)),
                clicked_block: None,
                face: None,
                is_right_click: true,
                cancelled: false,
            };
            manager.events().fire(&mut wrong_slot);
            assert!(
                !wrong_slot.cancelled,
                "item {item_id} in wrong hotbar slot must NOT trigger lobby action"
            );
        }
        assert!(server.opened_guis().is_empty());
        assert!(bw_service.calls.lock().is_empty());

        // 2. Non-builder holding each hotbar item in its expected slot -> triggers action
        let set_slot = |uuid: uuid::Uuid, slot: u8| {
            let mut s = server.get_player(uuid).unwrap();
            s.held_slot = slot;
            server.add_player(s);
        };
        set_slot(guest, HOTBAR_SLOT_GAME_SELECTOR);
        let mut ok_compass = PlayerInteractEvent {
            uuid: guest,
            item: Some(ItemStack::new(ITEM_COMPASS, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut ok_compass);
        assert!(ok_compass.cancelled);
        assert_eq!(server.opened_guis().len(), 1);

        set_slot(guest, HOTBAR_SLOT_QUICK_PLAY);
        let mut ok_star = PlayerInteractEvent {
            uuid: guest,
            item: Some(ItemStack::new(ITEM_NETHER_STAR, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut ok_star);
        assert!(ok_star.cancelled);
        assert!(bw_service
            .calls
            .lock()
            .contains(&format!("quick_join:{guest}")));

        set_slot(guest, HOTBAR_SLOT_STATS);
        let mut ok_emerald = PlayerInteractEvent {
            uuid: guest,
            item: Some(ItemStack::new(ITEM_EMERALD, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut ok_emerald);
        assert!(ok_emerald.cancelled);
        assert!(server
            .sent_messages()
            .iter()
            .any(|(u, m)| *u == guest && m.to_plain_text().contains("起床战争战绩")));

        // 3. Builder holding plain compass / star / emerald / dye (non-lobby items) -> skipped!
        for (slot, item) in [
            (HOTBAR_SLOT_GAME_SELECTOR, ItemStack::new(ITEM_COMPASS, 1, 0)),
            (HOTBAR_SLOT_QUICK_PLAY, ItemStack::new(ITEM_NETHER_STAR, 1, 0)),
            (HOTBAR_SLOT_STATS, ItemStack::new(ITEM_EMERALD, 1, 0)),
            (HOTBAR_SLOT_VISIBILITY, ItemStack::new(ITEM_DYE, 1, 10)),
        ] {
            set_slot(builder, slot);
            let mut plain_use = PlayerInteractEvent {
                uuid: builder,
                item: Some(item),
                clicked_block: None,
                face: None,
                is_right_click: true,
                cancelled: false,
            };
            manager.events().fire(&mut plain_use);
            assert!(
                !plain_use.cancelled,
                "builder using plain item on slot {slot} must NOT be hijacked"
            );
        }
        assert_eq!(server.opened_guis().len(), 1);

        // Builder right-clicking the exact lobby hotbar compass item DOES still open selector
        set_slot(builder, HOTBAR_SLOT_GAME_SELECTOR);
        let mut exact_compass = PlayerInteractEvent {
            uuid: builder,
            item: Some(lobby_hotbar_game_selector()),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut exact_compass);
        assert!(exact_compass.cancelled);
        assert_eq!(server.opened_guis().len(), 2);

        // 4. Container & mutable lobby block protection: non-builder blocked, builder bypassed
        let protected_blocks: &[u16] = &[
            54, 130, 146, // chests / ender chest / trapped chest
            64, 193, 194, 195, 196, 197, // doors
            96,  // trapdoor
            107, 183, 184, 185, 186, 187, // fence gates
            69,  // lever
            77, 143, // stone/wood buttons
            25,  // note block
        ];
        for (idx, &block_id) in protected_blocks.iter().enumerate() {
            let pos = BlockPos::new(10 + idx as i32, 65, 10);
            server.set_block_in("bw_lobby", pos, BlockState::new(block_id, 0));

            let mut guest_use = PlayerInteractEvent {
                uuid: guest,
                item: None,
                clicked_block: Some(pos),
                face: Some(Direction::Up),
                is_right_click: true,
                cancelled: false,
            };
            manager.events().fire(&mut guest_use);
            assert!(
                guest_use.cancelled,
                "non-builder right-clicking block {block_id} in lobby must be cancelled"
            );

            let mut builder_use = PlayerInteractEvent {
                uuid: builder,
                item: None,
                clicked_block: Some(pos),
                face: Some(Direction::Up),
                is_right_click: true,
                cancelled: false,
            };
            manager.events().fire(&mut builder_use);
            assert!(
                !builder_use.cancelled,
                "builder with a05777mc.lobby.build must bypass block {block_id} interaction protection"
            );
        }

        // Builder also bypasses container InventoryClickEvent (windows 50/51)
        for win_id in [WINDOW_ID_CHEST, WINDOW_ID_ENDER_CHEST] {
            let mut builder_chest_click = InventoryClickEvent {
                uuid: builder,
                window_id: win_id,
                slot: 0,
                button: 0,
                mode: 0,
                clicked_item: None,
                cancelled: false,
            };
            manager.events().fire(&mut builder_chest_click);
            assert!(!builder_chest_click.cancelled);
        }

        // Non-mutable block (stone = 1) is NOT cancelled for non-builder
        let stone_pos = BlockPos::new(50, 65, 50);
        server.set_block_in("bw_lobby", stone_pos, BlockState::new(1, 0));
        let mut stone_use = PlayerInteractEvent {
            uuid: guest,
            item: None,
            clicked_block: Some(stone_pos),
            face: Some(Direction::Up),
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut stone_use);
        assert!(!stone_use.cancelled);

        // When protect_blocks == false, mutable blocks (door/lever/noteblock) are allowed for non-builder
        rt.config.write().protect_blocks = false;
        let door_pos = BlockPos::new(13, 65, 10); // block_id 64 above
        let mut door_unprotected = PlayerInteractEvent {
            uuid: guest,
            item: None,
            clicked_block: Some(door_pos),
            face: Some(Direction::Up),
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut door_unprotected);
        assert!(!door_unprotected.cancelled);

        manager.disable_all();
    }

    #[test]
    fn npc_click_cooldown_rate_limits_rapid_duplicates_and_cleans_up_on_quit() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let bw_service = Arc::new(MockBedwarsService::new());
        let plugin = LobbyPlugin::with_config(LobbyConfig::default());
        let rt = plugin.runtime();

        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_service) as Arc<dyn BedwarsApi>);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let active = server.active_npcs();
        let (solo_eid, solo_spec) = active
            .iter()
            .find(|(_, s)| s.id == "bw_solo")
            .expect("bw_solo NPC");
        let (doubles_eid, doubles_spec) = active
            .iter()
            .find(|(_, s)| s.id == "bw_doubles")
            .expect("bw_doubles NPC");

        let p = uuid::Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(95),
            p,
            "Spammer",
            Location::new(
                solo_spec.location.x + 1.0,
                solo_spec.location.y,
                solo_spec.location.z,
                0.0,
                0.0,
                true,
            ),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        );
        snap.world = solo_spec.world.clone();
        server.add_player(snap);

        // 1. First legitimate click executes immediately
        let mut click1 = PlayerInteractEntityEvent {
            uuid: p,
            target_entity_id: *solo_eid,
            is_attack: false,
            npc_id: Some("bw_solo".to_string()),
            cancelled: false,
        };
        manager.events().fire(&mut click1);
        assert!(click1.cancelled);
        assert_eq!(bw_service.calls.lock().as_slice(), &[format!("join_mode:{p}:solo")]);

        // 2. Rapid duplicate click within 300ms (even with npc_id: None) is cancelled & suppressed
        let mut spam = PlayerInteractEntityEvent {
            uuid: p,
            target_entity_id: *solo_eid,
            is_attack: false,
            npc_id: None,
            cancelled: false,
        };
        manager.events().fire(&mut spam);
        assert!(spam.cancelled);
        assert_eq!(
            bw_service.calls.lock().len(),
            1,
            "rapid duplicate NPC click within cooldown must be suppressed"
        );

        // 3. Clicking a different NPC immediately is NOT blocked by solo's cooldown
        server
            .teleport_player(
                p,
                Location::new(
                    doubles_spec.location.x + 1.0,
                    doubles_spec.location.y,
                    doubles_spec.location.z,
                    0.0,
                    0.0,
                    true,
                ),
            )
            .unwrap();
        let mut other_npc = PlayerInteractEntityEvent {
            uuid: p,
            target_entity_id: *doubles_eid,
            is_attack: false,
            npc_id: Some("bw_doubles".to_string()),
            cancelled: false,
        };
        manager.events().fire(&mut other_npc);
        assert!(other_npc.cancelled);
        assert_eq!(
            bw_service.calls.lock().as_slice(),
            &[
                format!("join_mode:{p}:solo"),
                format!("join_mode:{p}:doubles")
            ]
        );

        // 4. Wait past NPC_CLICK_COOLDOWN (300ms) -> clicking bw_solo again succeeds
        std::thread::sleep(NPC_CLICK_COOLDOWN + std::time::Duration::from_millis(25));
        server
            .teleport_player(
                p,
                Location::new(
                    solo_spec.location.x + 1.0,
                    solo_spec.location.y,
                    solo_spec.location.z,
                    0.0,
                    0.0,
                    true,
                ),
            )
            .unwrap();
        let mut click_after = PlayerInteractEntityEvent {
            uuid: p,
            target_entity_id: *solo_eid,
            is_attack: false,
            npc_id: Some("bw_solo".to_string()),
            cancelled: false,
        };
        manager.events().fire(&mut click_after);
        assert!(click_after.cancelled);
        assert_eq!(bw_service.calls.lock().len(), 3);

        // 5. PlayerQuitEvent cleans up all NPC cooldown entries for that player
        assert!(rt
            .npc_click_cooldowns
            .read()
            .keys()
            .any(|(u, _)| *u == p));
        manager.events().fire(&mut PlayerQuitEvent {
            uuid: p,
            username: "Spammer".to_string(),
            quit_message: None,
        });
        assert!(
            !rt.npc_click_cooldowns
                .read()
                .keys()
                .any(|(u, _)| *u == p),
            "PlayerQuitEvent must clean up npc_click_cooldowns for disconnecting player"
        );

        manager.disable_all();
    }

    #[test]
    fn setlobby_world_switch_cleans_up_old_world_hidden_selectors_and_sidebars() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("lobby.toml");
        LobbyConfig::default().save(&cfg_path).unwrap();

        let server = Arc::new(MockServerHandle::new());
        server
            .load_world("new_hub", Path::new("maps/new_hub"), "empty")
            .unwrap();

        let plugin = LobbyPlugin::with_config_path(cfg_path);
        let rt = plugin.runtime();
        let mut manager = PluginManager::new();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let alice = uuid::Uuid::new_v4();
        let bob = uuid::Uuid::new_v4();
        let admin = uuid::Uuid::new_v4();

        for (idx, (uid, name)) in [(alice, "Alice"), (bob, "Bob")].into_iter().enumerate() {
            let mut snap = PlayerSnapshot::new(
                EntityId(idx as i32 + 1),
                uid,
                name,
                Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
                addr,
            );
            snap.world = "bw_lobby".to_string();
            server.add_player(snap);
            rt.apply_lobby_state(server.as_ref(), manager.services(), uid);
        }

        // Alice hides lobby players (hiding Bob) and opens Game Selector GUI in old lobby world
        assert!(rt.toggle_visibility(server.as_ref(), alice));
        assert!(rt.is_player_hidden(alice));
        assert!(server.is_player_hidden(alice, bob));
        rt.open_game_selector(server.as_ref(), alice);
        assert!(rt.open_selectors.read().contains(&alice));
        assert!(server.sidebar_scoreboard(alice).is_some());
        assert!(server.sidebar_scoreboard(bob).is_some());

        // Admin in `new_hub` runs `/setlobby` -> switches lobby world from `bw_lobby` to `new_hub`
        let mut admin_snap = PlayerSnapshot::new(
            EntityId(3),
            admin,
            "HubAdmin",
            Location::new(10.5, 70.0, 10.5, 0.0, 0.0, true),
            addr,
        );
        admin_snap.world = "new_hub".to_string();
        server.add_player(admin_snap);
        manager
            .permissions()
            .grant_permission(admin, "a05777mc.lobby.admin");

        server.clear_recorded();
        let res = manager.commands().dispatch_with_services(
            CommandSender::Player {
                uuid: admin,
                name: "HubAdmin".to_string(),
            },
            "/setlobby",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        assert_eq!(rt.world_name(), "new_hub");

        // Old-world players' open selectors, sidebars, and visibility state must all be cleaned up!
        assert!(!rt.open_selectors.read().contains(&alice));
        assert!(server
            .closed_windows()
            .contains(&(alice, GAME_SELECTOR_WINDOW_ID)));
        assert!(server.sidebar_scoreboard(alice).is_none());
        assert!(server.sidebar_scoreboard(bob).is_none());
        assert!(!rt.is_player_hidden(alice));
        assert!(!server.is_player_hidden(alice, bob));

        manager.disable_all();
    }

    #[test]
    fn english_mode_lobby_config_tablist_scoreboard_hotbar_and_selector_have_zero_cjk() {
        fn has_cjk(s: &str) -> bool {
            s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
        }

        // 1. Validate real workspace `config/lobby.en.toml` against `config/lobby.toml` across all 4 lobbies
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let zh_cfg = LobbyConfig::load_or_default(&repo_root.join("config/lobby.toml")).unwrap();
        let en_cfg = LobbyConfig::load_or_default(&repo_root.join("config/lobby.en.toml")).unwrap();

        assert_eq!(en_cfg.world_name, zh_cfg.world_name);
        assert_eq!(en_cfg.world_dir, zh_cfg.world_dir);
        assert_eq!(en_cfg.spawn, zh_cfg.spawn);
        assert_eq!(en_cfg.npcs.len(), 3, "Main Lobby must define 3 gateway NPCs");
        assert_eq!(en_cfg.npcs.len(), zh_cfg.npcs.len());
        assert_eq!(en_cfg.scoreboard_title, "§6§lMain Lobby");
        assert_eq!(en_cfg.scoreboard_footer, "§etest.rustmc.dev");
        assert!(!has_cjk(&en_cfg.scoreboard_title));
        assert!(!has_cjk(&en_cfg.scoreboard_footer));
        assert_no_forbidden_player_text("en main title", &en_cfg.scoreboard_title);

        let check_npc_pairs = |label: &str, en_list: &[LobbyNpcConfig], zh_list: &[LobbyNpcConfig]| {
            assert_eq!(en_list.len(), zh_list.len(), "{label} NPC count mismatch");
            for (en_npc, zh_npc) in en_list.iter().zip(zh_list.iter()) {
                assert_eq!(en_npc.id, zh_npc.id);
                assert_eq!(en_npc.action, zh_npc.action);
                assert_eq!(
                    (en_npc.x, en_npc.y, en_npc.z, en_npc.yaw, en_npc.pitch),
                    (zh_npc.x, zh_npc.y, zh_npc.z, zh_npc.yaw, zh_npc.pitch)
                );
                assert!(!has_cjk(&en_npc.name), "{label} NPC '{}' name has CJK: {}", en_npc.id, en_npc.name);
                assert_no_forbidden_player_text(&format!("{label} {} name", en_npc.id), &en_npc.name);
                for line in &en_npc.hologram_lines {
                    assert!(!has_cjk(line), "{label} NPC '{}' hologram has CJK: {line}", en_npc.id);
                    assert_no_forbidden_player_text(&format!("{label} {} holo", en_npc.id), line);
                }
            }
        };

        check_npc_pairs("main", &en_cfg.npcs, &zh_cfg.npcs);
        let en_bw = en_cfg.active_bedwars_lobby().expect("en bedwars_lobby");
        let zh_bw = zh_cfg.active_bedwars_lobby().expect("zh bedwars_lobby");
        assert_eq!(en_bw.scoreboard_title, "§e§lBedWars Lobby");
        assert!(!has_cjk(&en_bw.scoreboard_title));
        assert_eq!(en_bw.npcs.len(), 8);
        check_npc_pairs("bedwars", &en_bw.npcs, &zh_bw.npcs);

        let en_duels = en_cfg.active_duels_lobby().expect("en duels_lobby");
        let zh_duels = zh_cfg.active_duels_lobby().expect("zh duels_lobby");
        assert_eq!(en_duels.scoreboard_title, "§c§lDuels Lobby");
        assert!(!has_cjk(&en_duels.scoreboard_title));
        assert_eq!(en_duels.npcs.len(), 10);
        check_npc_pairs("duels", &en_duels.npcs, &zh_duels.npcs);

        let en_sw = en_cfg.active_skywars_lobby().expect("en skywars_lobby");
        let zh_sw = zh_cfg.active_skywars_lobby().expect("zh skywars_lobby");
        assert_eq!(en_sw.scoreboard_title, "§b§lSkyWars Lobby");
        assert!(!has_cjk(&en_sw.scoreboard_title));
        assert!((en_sw.void_y - DEFAULT_SKYWARS_LOBBY_VOID_Y).abs() < 1e-6);
        assert!((zh_sw.void_y - DEFAULT_SKYWARS_LOBBY_VOID_Y).abs() < 1e-6);
        assert_eq!(en_sw.npcs.len(), 6);
        check_npc_pairs("skywars", &en_sw.npcs, &zh_sw.npcs);

        // Verify raw config/lobby.en.toml itself contains ZERO CJK characters and zero forbidden terms.
        let en_raw = std::fs::read_to_string(repo_root.join("config/lobby.en.toml")).unwrap();
        assert!(!has_cjk(&en_raw), "config/lobby.en.toml must contain ZERO CJK characters");
        assert_no_forbidden_player_text("config/lobby.en.toml", &en_raw);

        // 2. Enable LobbyPlugin on an English MockServerHandle
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::with_language(ServerLanguage::En));
        let mut manager = PluginManager::new();
        server.attach_event_bus(Arc::clone(manager.events()));

        let plugin = LobbyPlugin::with_config(en_cfg);
        let rt = plugin.runtime();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let alice = uuid::Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(101),
            alice,
            "EnglishPlayer",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        );
        snap.world = "bw_lobby".to_string();
        server.add_player(snap);

        // 3. Verify English TabList, Scoreboard, Hotbar across ALL 4 lobbies (zero CJK & zero forbidden terms)
        for (kind, expected_world, expected_tab, expected_title, expected_labels, hotbar_slots) in [
            (
                LobbyKind::Main,
                "bw_lobby",
                "Main Lobby",
                "Main Lobby",
                vec!["Online Players:", "Online Friends:", "BedWars:", "Duels:", "SkyWars:"],
                vec![
                    SLOT_MAIN_SWITCHER,
                    SLOT_MAIN_FRIENDS,
                    SLOT_MAIN_PARTY,
                    SLOT_REPLAYS,
                    SLOT_VISIBILITY,
                ],
            ),
            (
                LobbyKind::BedWars,
                "bedwars_lobby",
                "BedWars Lobby",
                "BedWars Lobby",
                vec![
                    "Level:",
                    "Coins:",
                    "Wins:",
                    "Final Kills:",
                    "Beds Broken:",
                    "Online:",
                    "Playing:",
                ],
                vec![
                    SLOT_GAME_SELECTOR,
                    SLOT_QUICK_PLAY,
                    SLOT_LOBBY_SWITCHER,
                    SLOT_STATS,
                    SLOT_VISIBILITY,
                ],
            ),
            (
                LobbyKind::Duels,
                "duels_lobby",
                "Duels Lobby",
                "Duels Lobby",
                vec!["Wins:", "Streak:", "Playing:", "Queued:", "Online:"],
                vec![
                    SLOT_DUELS_SELECTOR,
                    SLOT_DUELS_KIT_EDITOR,
                    SLOT_LOBBY_SWITCHER,
                    SLOT_REPLAYS,
                    SLOT_VISIBILITY,
                ],
            ),
            (
                LobbyKind::SkyWars,
                "skywars_lobby",
                "SkyWars Lobby",
                "SkyWars Lobby",
                vec!["Lobby: §bSkyWars Lobby", "Wins:", "Kills:", "Playing:", "Waiting:", "Online:"],
                vec![
                    SLOT_SKYWARS_SELECTOR,
                    SLOT_SKYWARS_KITS,
                    SLOT_LOBBY_SWITCHER,
                    SLOT_REPLAYS,
                    SLOT_VISIBILITY,
                ],
            ),
        ] {
            assert!(rt.send_player_to_lobby_kind(server.as_ref(), manager.services(), alice, kind));
            assert_eq!(server.player_world(alice).as_deref(), Some(expected_world));

            let (tab_hdr, tab_ftr) = server
                .tablist_header_footer(alice)
                .expect("English lobby TabList header/footer must be sent");
            let hdr = tab_hdr.to_plain_text();
            let ftr = tab_ftr.to_plain_text();
            assert!(hdr.contains("a05777MC"), "TabList header missing brand: {hdr}");
            assert!(
                hdr.contains(expected_tab),
                "TabList header missing {expected_tab}: {hdr}"
            );
            assert!(!has_cjk(&hdr), "TabList header contains CJK: {hdr}");
            assert!(!has_cjk(&ftr), "TabList footer contains CJK: {ftr}");
            assert_no_forbidden_player_text("tablist header", &hdr);

            let (sb_title, sb_lines) = server
                .sidebar_scoreboard(alice)
                .expect("English lobby sidebar scoreboard must be set");
            assert!(
                sb_title.contains(expected_title),
                "sb_title missing {expected_title}: {sb_title}"
            );
            assert!(
                sb_lines.len() <= 15,
                "Lobby scoreboard exceeded 15 lines: {}",
                sb_lines.len()
            );
            assert_eq!(
                sb_lines.get(sb_lines.len() - 2).map(String::as_str),
                Some("§etest.rustmc.dev")
            );
            assert_eq!(sb_lines.last().map(String::as_str), Some("§7by a05777"));
            assert!(!has_cjk(&sb_title));
            assert_no_forbidden_player_text("sb title", &sb_title);
            for line in &sb_lines {
                assert!(!has_cjk(line), "English lobby scoreboard line has CJK: {line}");
                assert_no_forbidden_player_text("sb line", line);
            }
            let joined_sb = sb_lines.join("\n");
            for expected_label in expected_labels {
                assert!(
                    joined_sb.contains(expected_label),
                    "English {expected_world} scoreboard missing '{expected_label}':\n{joined_sb}"
                );
            }

            for slot in hotbar_slots {
                let item = server
                    .get_player_slot(alice, slot)
                    .unwrap_or_else(|| panic!("{expected_world} hotbar slot {slot} missing"));
                let name = item.display_name().unwrap_or_default();
                assert!(
                    !name.is_empty() && !has_cjk(&name),
                    "{expected_world} hotbar slot {slot} name has CJK: {name}"
                );
                assert_no_forbidden_player_text("hotbar name", &name);
                for l in item.lore() {
                    assert!(!has_cjk(&l), "{expected_world} hotbar slot {slot} lore has CJK: {l}");
                    assert_no_forbidden_player_text("hotbar lore", &l);
                }
            }
        }

        // Verify all 98 English hologram lines have zero CJK & zero forbidden terms
        assert_eq!(server.active_holograms().len(), 98);
        for line in server.active_holograms().values() {
            assert!(!has_cjk(line), "English hologram has CJK: {line}");
            assert_no_forbidden_player_text("en hologram", line);
        }

        server.clear_recorded();
        assert!(rt.toggle_visibility(server.as_ref(), alice));
        let vis_msgs: Vec<String> = server
            .sent_messages()
            .into_iter()
            .filter(|(u, _)| *u == alice)
            .map(|(_, m)| m.to_plain_text())
            .collect();
        assert!(vis_msgs.iter().any(|m| m.contains("hidden")), "vis_msgs: {vis_msgs:?}");
        assert!(vis_msgs.iter().all(|m| !has_cjk(m)));

        // Verify BOTH Game Selector (40) AND Lobby Switcher (41) in English
        server.clear_recorded();
        rt.open_game_selector(server.as_ref(), alice);
        rt.open_lobby_switcher(server.as_ref(), manager.services(), alice);
        let guis = server.opened_guis();
        assert_eq!(guis.len(), 2);
        for gui in &guis {
            let title = gui.title.to_plain_text();
            assert!(!has_cjk(&title), "GUI title has CJK: {title}");
            assert_no_forbidden_player_text("gui title", &title);
            for (_, item) in &gui.items {
                if let Some(name) = item.display_name() {
                    assert!(!has_cjk(&name), "GUI item name has CJK: {name}");
                    assert_no_forbidden_player_text("gui item name", &name);
                }
                for l in item.lore() {
                    assert!(!has_cjk(&l), "GUI item lore has CJK: {l}");
                    assert_no_forbidden_player_text("gui item lore", &l);
                }
            }
        }

        manager.disable_all();
    }

    #[test]
    fn npc_look_quantization_skips_unchanged_angles_and_scoreboard_cache_clears_on_quit() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let plugin = LobbyPlugin::with_config(LobbyConfig::default());
        let rt = plugin.runtime();
        let mut manager = PluginManager::new();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let npc_loc = rt.active_npcs()[0].location;
        let alice = uuid::Uuid::new_v4();
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let mut snap = PlayerSnapshot::new(
            EntityId(1),
            alice,
            "Alice",
            Location::new(npc_loc.x + 2.0, npc_loc.y, npc_loc.z + 2.0, 0.0, 0.0, true),
            addr,
        );
        snap.world = "bw_lobby".to_string();
        server.add_player(snap);

        // First look tick updates quantized byte angle; second tick with stationary player skips redundant work
        rt.update_npc_looks(server.as_ref());
        let after_first = rt.active_npcs()[0].clone();
        rt.update_npc_looks(server.as_ref());
        let after_second = rt.active_npcs()[0].clone();
        assert_eq!(after_first.last_yaw_byte, after_second.last_yaw_byte);
        assert_eq!(after_first.last_pitch_byte, after_second.last_pitch_byte);

        // Scoreboard diff cache populates on refresh and clears cleanly on PlayerQuitEvent
        rt.refresh_all_scoreboards(server.as_ref(), manager.services());
        assert!(rt.last_scoreboard.contains_key(&alice));
        manager.events().fire(&mut PlayerQuitEvent {
            uuid: alice,
            username: "Alice".to_string(),
            quit_message: None,
        });
        assert!(!rt.last_scoreboard.contains_key(&alice));

        manager.disable_all();
    }

    #[test]
    fn lobby_npcs_in_zh_and_en_configs_spawn_with_assigned_mojang_signed_skins() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();

        let expected_main: [(&str, &str); 3] = [
            ("goto_bedwars", "a05777"),
            ("goto_duels", "IKEv2"),
            ("goto_skywars", "Kulomi_"),
        ];
        let expected_bw: [(&str, &str); 8] = [
            ("bw_solo", "IKEv2"),
            ("bw_doubles", "Kulomi_"),
            ("bw_quads", "a057"),
            ("bw_quick_join", "IKEv2"),
            ("bw_stats", "Kulomi_"),
            ("bw_shop", "a057"),
            ("bw_rush", "a05777"),
            ("goto_main", "a05777"),
        ];
        let expected_duels: [(&str, &str); 10] = [
            ("duels_classic", "IKEv2"),
            ("duels_nodebuff", "a05777"),
            ("duels_builduhc", "a057"),
            ("duels_boxing", "Kulomi_"),
            ("duels_bow", "IKEv2"),
            ("duels_op", "a05777"),
            ("duels_combo", "a057"),
            ("duels_kit_editor", "Kulomi_"),
            ("duels_replays", "a057"),
            ("goto_main", "a05777"),
        ];
        let expected_skywars: [(&str, &str); 6] = [
            ("sw_normal", "IKEv2"),
            ("sw_insane", "a05777"),
            ("sw_kits", "a057"),
            ("sw_perks", "Kulomi_"),
            ("sw_replays", "IKEv2"),
            ("goto_main", "a05777"),
        ];

        // Verify zero duplicates among Main gateway trio and zero adjacent duplicates along all arcs.
        assert_ne!(expected_main[0].1, expected_main[1].1);
        assert_ne!(expected_main[0].1, expected_main[2].1);
        assert_ne!(expected_main[1].1, expected_main[2].1);
        for pair in expected_bw[..6].windows(2) {
            assert_ne!(
                pair[0].1, pair[1].1,
                "adjacent BW arc NPCs '{}' and '{}' must not share skin '{}'",
                pair[0].0, pair[1].0, pair[0].1
            );
        }
        for pair in expected_duels[..7].windows(2) {
            assert_ne!(
                pair[0].1, pair[1].1,
                "adjacent Duels arc NPCs '{}' and '{}' must not share skin '{}'",
                pair[0].0, pair[1].0, pair[0].1
            );
        }
        for pair in expected_skywars.windows(2) {
            assert_ne!(
                pair[0].1, pair[1].1,
                "adjacent SkyWars NPCs '{}' and '{}' must not share skin '{}'",
                pair[0].0, pair[1].0, pair[0].1
            );
        }

        let configs = [
            (
                "config/lobby.toml",
                LobbyConfig::load_or_default(&repo_root.join("config/lobby.toml")).unwrap(),
                ServerLanguage::Zh,
            ),
            (
                "config/lobby.en.toml",
                LobbyConfig::load_or_default(&repo_root.join("config/lobby.en.toml")).unwrap(),
                ServerLanguage::En,
            ),
            (
                "LobbyConfig::default()",
                LobbyConfig::default(),
                ServerLanguage::Zh,
            ),
            (
                "LobbyConfig::default_for_language(En)",
                LobbyConfig::default_for_language(ServerLanguage::En),
                ServerLanguage::En,
            ),
        ];

        for (label, cfg, lang) in configs {
            assert_eq!(cfg.npcs.len(), 3, "{label} Main Lobby must define 3 NPCs");
            for (npc, (exp_id, exp_skin)) in cfg.npcs.iter().zip(expected_main.iter()) {
                assert_eq!(npc.id, *exp_id, "{label} Main NPC id order mismatch");
                assert_eq!(npc.skin_name.as_deref(), Some(*exp_skin));
            }
            let bw_sub = cfg.active_bedwars_lobby().expect("bedwars_lobby active");
            assert_eq!(bw_sub.npcs.len(), 8, "{label} BW Lobby must define 8 NPCs");
            for (npc, (exp_id, exp_skin)) in bw_sub.npcs.iter().zip(expected_bw.iter()) {
                assert_eq!(npc.id, *exp_id, "{label} BW NPC id order mismatch");
                assert_eq!(npc.skin_name.as_deref(), Some(*exp_skin));
            }
            let duels_sub = cfg.active_duels_lobby().expect("duels_lobby active");
            assert_eq!(duels_sub.npcs.len(), 10, "{label} Duels Lobby must define 10 NPCs");
            for (npc, (exp_id, exp_skin)) in duels_sub.npcs.iter().zip(expected_duels.iter()) {
                assert_eq!(npc.id, *exp_id, "{label} Duels NPC id order mismatch");
                assert_eq!(npc.skin_name.as_deref(), Some(*exp_skin));
            }
            let sw_sub = cfg.active_skywars_lobby().expect("skywars_lobby active");
            assert_eq!(sw_sub.npcs.len(), 6, "{label} SkyWars Lobby must define 6 NPCs");
            for (npc, (exp_id, exp_skin)) in sw_sub.npcs.iter().zip(expected_skywars.iter()) {
                assert_eq!(npc.id, *exp_id, "{label} SkyWars NPC id order mismatch");
                assert_eq!(npc.skin_name.as_deref(), Some(*exp_skin));
            }

            let dir = tempfile::tempdir().unwrap();
            let roundtrip_path = dir.path().join("roundtrip_lobby.toml");
            cfg.save(&roundtrip_path).unwrap();
            let reloaded = LobbyConfig::load_or_default_for_language(&roundtrip_path, lang).unwrap();
            assert_eq!(reloaded, cfg, "{label} must round-trip cleanly through TOML");

            let server = Arc::new(MockServerHandle::with_language(lang));
            let mut manager = PluginManager::new();
            manager
                .register_static(Box::new(LobbyPlugin::with_config(reloaded)))
                .unwrap();
            manager
                .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
                .unwrap();

            let active = server.active_npcs();
            assert_eq!(active.len(), 27, "{label} must spawn 27 NPCs across 4 lobbies");
            for (world, list) in [
                ("bw_lobby", expected_main.as_slice()),
                ("bedwars_lobby", expected_bw.as_slice()),
                ("duels_lobby", expected_duels.as_slice()),
                ("skywars_lobby", expected_skywars.as_slice()),
            ] {
                for &(exp_id, exp_skin) in list {
                    let (exp_val, exp_sig) = npc_skins::lookup_builtin_npc_skin(exp_skin)
                        .unwrap_or_else(|| panic!("builtin skin '{exp_skin}' missing"));
                    let (_, spec) = active
                        .iter()
                        .find(|(_, s)| s.world == world && s.id == exp_id)
                        .unwrap_or_else(|| {
                            panic!("{label} missing spawned NPC '{exp_id}' in '{world}'")
                        });
                    assert_eq!(spec.skin_value.as_deref(), Some(exp_val));
                    assert_eq!(spec.skin_signature.as_deref(), Some(exp_sig));
                }
            }
            manager.disable_all();
        }
    }

    #[test]
    fn legacy_lobby_npc_config_resolves_default_skin_and_opt_out_or_override_works() {
        // 1. Legacy TOML without `skin_name` still spawns all 27 NPCs with default Mojang-signed skins
        let mut legacy_cfg = LobbyConfig::default();
        for npc in &mut legacy_cfg.npcs {
            npc.skin_name = None;
            npc.skin_value = None;
            npc.skin_signature = None;
        }
        if let Some(sub) = legacy_cfg.bedwars_lobby.as_mut() {
            for npc in &mut sub.npcs {
                npc.skin_name = None;
                npc.skin_value = None;
                npc.skin_signature = None;
            }
        }
        if let Some(sub) = legacy_cfg.duels_lobby.as_mut() {
            for npc in &mut sub.npcs {
                npc.skin_name = None;
                npc.skin_value = None;
                npc.skin_signature = None;
            }
        }
        if let Some(sub) = legacy_cfg.skywars_lobby.as_mut() {
            for npc in &mut sub.npcs {
                npc.skin_name = None;
                npc.skin_value = None;
                npc.skin_signature = None;
            }
        }
        let legacy_toml = toml::to_string_pretty(&legacy_cfg).unwrap();
        assert!(
            !legacy_toml.contains("skin_name"),
            "serialized legacy config should omit skin_name when None"
        );
        let parsed_legacy: LobbyConfig = toml::from_str(&legacy_toml).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(LobbyPlugin::with_config(parsed_legacy)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        assert_eq!(server.active_npcs().len(), 27);
        for (_, spec) in server.active_npcs() {
            let expected_name = npc_skins::default_skin_name_for_lobby_npc(&spec.id)
                .unwrap_or_else(|| panic!("missing default skin name for '{}'", spec.id));
            let (exp_val, exp_sig) = npc_skins::lookup_builtin_npc_skin(expected_name).unwrap();
            assert_eq!(spec.skin_value.as_deref(), Some(exp_val));
            assert_eq!(spec.skin_signature.as_deref(), Some(exp_sig));
        }
        manager.disable_all();

        // 2. Explicit `skin_name = "none"` / `"NONE"` / `""` opts out to (None, None)
        assert_eq!(
            npc_skins::resolve_lobby_npc_skin("bw_rush", Some("none"), None, None),
            (None, None)
        );
        assert_eq!(
            npc_skins::resolve_lobby_npc_skin("bw_solo", Some(" NONE "), None, None),
            (None, None)
        );
        assert_eq!(
            npc_skins::resolve_lobby_npc_skin("bw_doubles", Some("  "), None, None),
            (None, None)
        );

        // Verify opt-out end-to-end when spawning via LobbyPlugin
        let mut opt_out_cfg = LobbyConfig::default();
        opt_out_cfg.bedwars_lobby.as_mut().unwrap().npcs[0].skin_name = Some("none".to_string());
        let server2 = Arc::new(MockServerHandle::new());
        let mut manager2 = PluginManager::new();
        manager2
            .register_static(Box::new(LobbyPlugin::with_config(opt_out_cfg)))
            .unwrap();
        manager2
            .enable_all(dir.path(), Arc::clone(&server2) as Arc<dyn ServerHandle>)
            .unwrap();
        let (_, solo_spec) = server2
            .active_npcs()
            .into_iter()
            .find(|(_, s)| s.id == "bw_solo")
            .unwrap();
        assert_eq!(solo_spec.skin_value, None);
        assert_eq!(solo_spec.skin_signature, None);
        manager2.disable_all();

        // 3. Case-insensitive lookup and explicit skin_value override precedence
        assert_eq!(
            npc_skins::lookup_builtin_npc_skin("a05777"),
            Some(npc_skins::SKIN_A05777)
        );
        assert_eq!(
            npc_skins::lookup_builtin_npc_skin("A057"),
            Some(npc_skins::SKIN_A057)
        );
        assert_eq!(
            npc_skins::lookup_builtin_npc_skin("ikev2"),
            Some(npc_skins::SKIN_IKEV2)
        );
        assert_eq!(
            npc_skins::lookup_builtin_npc_skin("KULOMI_"),
            Some(npc_skins::SKIN_KULOMI)
        );
        assert_eq!(npc_skins::lookup_builtin_npc_skin("unknown_player"), None);
        assert_eq!(
            npc_skins::resolve_lobby_npc_skin(
                "bw_rush",
                Some("none"),
                Some("custom_val"),
                Some("custom_sig")
            ),
            (Some("custom_val".to_string()), Some("custom_sig".to_string()))
        );
        assert_eq!(
            npc_skins::resolve_lobby_npc_skin("bw_rush", Some("none"), Some("custom_val"), Some("  ")),
            (Some("custom_val".to_string()), None)
        );
    }

    #[test]
    fn four_tier_lobby_api_hotbars_scoreboards_switcher_gui_and_all_27_npcs() {
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("lobby.toml");
        LobbyConfig::default().save(&cfg_path).unwrap();

        let server = Arc::new(MockServerHandle::new());
        let bw_service = Arc::new(MockBedwarsService::new());
        let duels_service = Arc::new(MockDuelsService::new());
        let skywars_service = Arc::new(MockSkywarsService::new());
        let social_service = Arc::new(MockSocialService::new(4));
        let replay_service = Arc::new(MockReplayService::new());

        let mut manager = PluginManager::new();
        server.attach_event_bus(Arc::clone(manager.events()));
        manager
            .services()
            .register(Arc::clone(&bw_service) as Arc<dyn BedwarsApi>);
        manager
            .services()
            .register(Arc::clone(&duels_service) as Arc<dyn DuelsApi>);
        manager
            .services()
            .register(Arc::clone(&skywars_service) as Arc<dyn SkywarsApi>);
        manager
            .services()
            .register(Arc::clone(&social_service) as Arc<dyn SocialApi>);
        manager
            .services()
            .register(Arc::clone(&replay_service) as Arc<dyn ReplayApi>);

        let plugin = LobbyPlugin::with_config_path(cfg_path.clone());
        let rt = plugin.runtime();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // 1. All 4 worlds loaded & registered, LobbyApi registered, all 27 NPCs active
        assert_eq!(server.active_npcs().len(), 27);
        assert_eq!(server.active_holograms().len(), 98);
        assert_eq!(
            rt.config.read().all_lobby_world_names(),
            vec![
                "bw_lobby".to_string(),
                "bedwars_lobby".to_string(),
                "duels_lobby".to_string(),
                "skywars_lobby".to_string(),
            ]
        );
        assert_eq!(
            server.registered_lobby_worlds(),
            vec![
                "bedwars_lobby".to_string(),
                "bw_lobby".to_string(),
                "duels_lobby".to_string(),
                "skywars_lobby".to_string()
            ]
        );
        let lobby_api = manager
            .services()
            .get::<Arc<dyn LobbyApi>>()
            .expect("LobbyApi must be registered");
        assert_eq!(lobby_api.main_lobby_world(), "bw_lobby");
        assert_eq!(
            lobby_api.bedwars_lobby_world().as_deref(),
            Some("bedwars_lobby")
        );
        assert_eq!(lobby_api.duels_lobby_world().as_deref(), Some("duels_lobby"));
        assert_eq!(
            lobby_api.skywars_lobby_world().as_deref(),
            Some("skywars_lobby")
        );
        assert!(lobby_api.is_lobby_world("bw_lobby"));
        assert!(lobby_api.is_lobby_world("bedwars_lobby"));
        assert!(lobby_api.is_lobby_world("duels_lobby"));
        assert!(lobby_api.is_lobby_world("skywars_lobby"));
        assert!(!lobby_api.is_lobby_world("arena_1"));
        assert_eq!(lobby_api.lobby_kind_of("bw_lobby"), Some(LobbyKind::Main));
        assert_eq!(
            lobby_api.lobby_kind_of("bedwars_lobby"),
            Some(LobbyKind::BedWars)
        );
        assert_eq!(
            lobby_api.lobby_kind_of("duels_lobby"),
            Some(LobbyKind::Duels)
        );
        assert_eq!(
            lobby_api.lobby_kind_of("skywars_lobby"),
            Some(LobbyKind::SkyWars)
        );
        assert_eq!(rt.effective_profile(LobbyKind::SkyWars), LobbyProfile::SkyWars);

        let alice = uuid::Uuid::new_v4();
        duels_service.wins_streak.lock().insert(alice, (42, 7));
        skywars_service.wins_kills.lock().insert(alice, (25, 138));
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        server.add_player(PlayerSnapshot::new(
            EntityId(200),
            alice,
            "FourTierAlice",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            addr,
        ));

        let set_held = |slot: u8| {
            let mut s = server.get_player(alice).unwrap();
            s.held_slot = slot;
            server.add_player(s);
        };

        // 2. Join -> Main Hub (`bw_lobby`) hotbar, scoreboard, and Lobby Switcher (`window_id = 41`)
        manager.events().fire(&mut PlayerJoinEvent {
            uuid: alice,
            username: "FourTierAlice".to_string(),
            join_message: None,
        });
        assert_eq!(server.player_world(alice).as_deref(), Some("bw_lobby"));
        let (main_title, main_lines) = server.sidebar_scoreboard(alice).unwrap();
        assert_eq!(main_title, "§6§l主大厅");
        assert!(main_lines.iter().any(|l| l.contains("在线好友") && l.contains('4')));
        assert!(main_lines.iter().any(|l| l.contains("起床战争") && l.contains("53")));
        assert!(main_lines.iter().any(|l| l.contains("决斗竞技") && l.contains("28")));
        assert!(main_lines.iter().any(|l| l.contains("空岛战争") && l.contains("10")));
        for line in &main_lines {
            assert_no_forbidden_player_text("main sb", line);
        }

        // Main Hub hotbar right-clicks: Book -> Friends, Paper -> Party, Clock -> Replays, Compass -> Switcher (41)
        set_held(HOTBAR_SLOT_QUICK_PLAY);
        let mut book_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_BOOK, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut book_click);
        assert!(book_click.cancelled);
        assert!(social_service
            .calls
            .lock()
            .contains(&format!("open_friends_gui:{alice}")));

        set_held(HOTBAR_SLOT_LOBBY_SWITCHER);
        let mut paper_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_PAPER, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut paper_click);
        assert!(paper_click.cancelled);
        assert!(social_service
            .calls
            .lock()
            .contains(&format!("open_party_gui:{alice}")));

        set_held(HOTBAR_SLOT_STATS);
        let mut clock_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_CLOCK, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut clock_click);
        assert!(clock_click.cancelled);
        assert!(replay_service
            .calls
            .lock()
            .contains(&format!("open_replay_browser:{alice}")));

        // Forged click on window 41 BEFORE opening must STILL be cancelled and ignored
        let mut forged_sw = InventoryClickEvent {
            uuid: alice,
            window_id: LOBBY_SWITCHER_WINDOW_ID,
            slot: 14,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)),
            cancelled: false,
        };
        manager.events().fire(&mut forged_sw);
        assert!(forged_sw.cancelled);
        assert_eq!(server.player_world(alice).as_deref(), Some("bw_lobby"));

        // Open Lobby Switcher GUI (`window_id = 41`) via Main Hub compass
        set_held(HOTBAR_SLOT_GAME_SELECTOR);
        let mut main_compass = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_COMPASS, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut main_compass);
        assert!(main_compass.cancelled);
        let sw_gui = server
            .opened_guis()
            .into_iter()
            .find(|g| g.window_id == LOBBY_SWITCHER_WINDOW_ID)
            .expect("Lobby Switcher GUI (window_id=41) must open");
        assert_eq!(sw_gui.rows, LOBBY_SWITCHER_ROWS);
        assert_eq!(sw_gui.items.len(), 7);
        let sw_slots: Vec<(usize, i16)> = sw_gui
            .items
            .iter()
            .map(|(s, i)| (*s, i.item_id))
            .collect();
        assert_eq!(
            sw_slots,
            vec![
                (10, ITEM_NETHER_STAR),
                (12, ITEM_BED),
                (14, ITEM_DIAMOND_SWORD),
                (16, ITEM_FEATHER),
                (21, ITEM_BOOK),
                (22, ITEM_PAPER),
                (23, ITEM_CLOCK),
            ]
        );

        // Update live Duels & SkyWars counts and tick 20 ticks -> in-place refresh of window 41 + holograms
        duels_service.playing.store(34, Ordering::Relaxed);
        duels_service.queued.store(11, Ordering::Relaxed);
        duels_service
            .mode_counts
            .lock()
            .insert("classic".to_string(), (10, 4));
        skywars_service.playing.store(18, Ordering::Relaxed);
        skywars_service.waiting.store(6, Ordering::Relaxed);
        skywars_service
            .mode_counts
            .lock()
            .insert("normal".to_string(), 13);
        skywars_service
            .mode_counts
            .lock()
            .insert("insane".to_string(), 11);
        manager.scheduler().tick(20, server.as_ref());
        assert!(server
            .updated_guis()
            .iter()
            .any(|u| u.window_id == LOBBY_SWITCHER_WINDOW_ID));
        assert!(server
            .active_holograms()
            .values()
            .any(|l| l.contains("34 人对战中") && l.contains("11 人排队中")));
        assert!(server
            .active_holograms()
            .values()
            .any(|l| l.contains("10 人对战中") && l.contains("4 人排队中")));
        assert!(server
            .active_holograms()
            .values()
            .any(|l| l.contains("18 人游玩中") && l.contains("6 人等待中")));
        assert!(server
            .active_holograms()
            .values()
            .any(|l| l.contains("13 人正在游玩")));
        assert!(server
            .active_holograms()
            .values()
            .any(|l| l.contains("11 人正在游玩")));

        // Click slot 14 (Duels Lobby) in window 41 -> transfers to `duels_lobby`!
        let mut click_duels = InventoryClickEvent {
            uuid: alice,
            window_id: LOBBY_SWITCHER_WINDOW_ID,
            slot: 14,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)),
            cancelled: false,
        };
        manager.events().fire(&mut click_duels);
        assert!(click_duels.cancelled);
        assert_eq!(server.player_world(alice).as_deref(), Some("duels_lobby"));

        // 3. Duels Lobby hotbar, scoreboard (Wins & Streak, ZERO ELO), and ALL 10 Duels NPCs!
        assert_eq!(
            server.get_player_slot(alice, SLOT_DUELS_SELECTOR).unwrap().item_id,
            ITEM_DIAMOND_SWORD
        );
        assert_eq!(
            server.get_player_slot(alice, SLOT_DUELS_KIT_EDITOR).unwrap().item_id,
            ITEM_ANVIL
        );
        assert_eq!(
            server.get_player_slot(alice, SLOT_LOBBY_SWITCHER).unwrap().item_id,
            ITEM_EYE_OF_ENDER
        );
        assert_eq!(
            server.get_player_slot(alice, SLOT_REPLAYS).unwrap().item_id,
            ITEM_CLOCK
        );
        assert_eq!(
            server.get_player_slot(alice, SLOT_VISIBILITY).unwrap().item_id,
            ITEM_DYE
        );

        let (duels_title, duels_lines) = server.sidebar_scoreboard(alice).unwrap();
        assert_eq!(duels_title, "§c§l决斗竞技大厅");
        assert!(duels_lines.iter().any(|l| l.contains("胜场:") && l.contains("42")));
        assert!(duels_lines.iter().any(|l| l.contains("连胜:") && l.contains('7')));
        assert!(duels_lines.iter().any(|l| l.contains("对战中:") && l.contains("34")));
        assert!(duels_lines.iter().any(|l| l.contains("排队中:") && l.contains("11")));
        assert_eq!(duels_lines.last().map(String::as_str), Some("§7by a05777"));
        for line in &duels_lines {
            assert_no_forbidden_player_text("duels sb", line);
        }

        // Duels Lobby hotbar right-clicks: Diamond Sword -> mode selector, Anvil -> kit editor, Eye of Ender -> 41
        set_held(HOTBAR_SLOT_GAME_SELECTOR);
        let mut sword_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut sword_click);
        assert!(sword_click.cancelled);
        assert!(duels_service
            .calls
            .lock()
            .contains(&format!("open_mode_selector:{alice}")));

        set_held(HOTBAR_SLOT_QUICK_PLAY);
        let mut anvil_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_ANVIL, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut anvil_click);
        assert!(anvil_click.cancelled);
        assert!(duels_service
            .calls
            .lock()
            .contains(&format!("open_kit_editor:{alice}:None")));

        // Click all 9 non-navigation Duels NPCs (7 modes + kit editor + replays) in `duels_lobby`
        let duels_npcs: Vec<_> = server
            .active_npcs()
            .into_iter()
            .filter(|(_, s)| s.world == "duels_lobby")
            .collect();
        assert_eq!(duels_npcs.len(), 10);
        for (eid, spec) in &duels_npcs {
            if spec.id == "goto_main" {
                continue;
            }
            server
                .teleport_player(
                    alice,
                    Location::new(spec.location.x, spec.location.y, spec.location.z + 2.0, 0.0, 0.0, true),
                )
                .unwrap();
            let mut click = PlayerInteractEntityEvent {
                uuid: alice,
                target_entity_id: *eid,
                is_attack: false,
                npc_id: Some(spec.id.clone()),
                cancelled: false,
            };
            manager.events().fire(&mut click);
            assert!(click.cancelled, "Duels NPC {} click must be cancelled", spec.id);
        }
        {
            let dcalls = duels_service.calls.lock();
            for mode in ["classic", "nodebuff", "builduhc", "boxing", "bow", "op", "combo"] {
                assert!(
                    dcalls.contains(&format!("enqueue_mode_default:{alice}:{mode}")),
                    "missing enqueue_mode_default call for {mode}: {dcalls:?}"
                );
            }
        }
        assert_eq!(
            replay_service
                .calls
                .lock()
                .iter()
                .filter(|c| *c == &format!("open_replay_browser:{alice}"))
                .count(),
            2
        );

        // 4. Open Lobby Switcher (41) via Eye of Ender -> click slot 16 (SkyWars Lobby) -> `skywars_lobby`!
        set_held(HOTBAR_SLOT_LOBBY_SWITCHER);
        let mut eye_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_EYE_OF_ENDER, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut eye_click);
        assert!(eye_click.cancelled);
        let mut click_skywars = InventoryClickEvent {
            uuid: alice,
            window_id: LOBBY_SWITCHER_WINDOW_ID,
            slot: 16,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(ITEM_FEATHER, 1, 0)),
            cancelled: false,
        };
        manager.events().fire(&mut click_skywars);
        assert!(click_skywars.cancelled);
        assert_eq!(server.player_world(alice).as_deref(), Some("skywars_lobby"));

        // Verify SkyWars Lobby hotbar (36 Feather, 37 Bow, 38 Eye of Ender, 40 Clock, 43 FREE, 44 Dye)
        assert_eq!(
            server.get_player_slot(alice, SLOT_SKYWARS_SELECTOR).unwrap().item_id,
            ITEM_FEATHER
        );
        assert_eq!(
            server.get_player_slot(alice, SLOT_SKYWARS_KITS).unwrap().item_id,
            ITEM_BOW
        );
        assert_eq!(
            server.get_player_slot(alice, SLOT_LOBBY_SWITCHER).unwrap().item_id,
            ITEM_EYE_OF_ENDER
        );
        assert_eq!(
            server.get_player_slot(alice, SLOT_REPLAYS).unwrap().item_id,
            ITEM_CLOCK
        );
        assert!(
            server.get_player_slot(alice, 43).is_none(),
            "SkyWars Lobby hotbar slot 43 (hotbar 7) must remain free!"
        );
        assert_eq!(
            server.get_player_slot(alice, SLOT_VISIBILITY).unwrap().item_id,
            ITEM_DYE
        );

        // Verify SkyWars Lobby sidebar scoreboard & tablist header
        let (sw_title, sw_lines) = server.sidebar_scoreboard(alice).unwrap();
        assert_eq!(sw_title, "§b§l空岛战争大厅");
        assert!(sw_lines.len() <= 15);
        assert!(sw_lines.iter().any(|l| l.contains("空岛战争大厅")));
        assert!(sw_lines.iter().any(|l| l.contains("胜场:") && l.contains("25")));
        assert!(sw_lines.iter().any(|l| l.contains("击杀:") && l.contains("138")));
        assert!(sw_lines.iter().any(|l| l.contains("游玩中:") && l.contains("18")));
        assert!(sw_lines.iter().any(|l| l.contains("等待中:") && l.contains('6')));
        assert_eq!(sw_lines.last().map(String::as_str), Some("§7by a05777"));
        for line in &sw_lines {
            assert_no_forbidden_player_text("skywars sb", line);
        }
        let (sw_tab_hdr, _) = server.tablist_header_footer(alice).unwrap();
        assert!(sw_tab_hdr.to_plain_text().contains("空岛战争大厅"));

        // SkyWars Lobby hotbar right-clicks: Feather -> mode selector, Bow -> kit selector, Clock -> replays
        set_held(HOTBAR_SLOT_GAME_SELECTOR);
        let mut feather_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_FEATHER, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut feather_click);
        assert!(feather_click.cancelled);
        assert!(skywars_service
            .calls
            .lock()
            .contains(&format!("sw_open_mode_selector:{alice}")));

        set_held(HOTBAR_SLOT_QUICK_PLAY);
        let mut bow_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_BOW, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut bow_click);
        assert!(bow_click.cancelled);
        assert!(skywars_service
            .calls
            .lock()
            .contains(&format!("sw_open_kit_selector:{alice}")));

        set_held(HOTBAR_SLOT_STATS);
        let mut sw_clock_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_CLOCK, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut sw_clock_click);
        assert!(sw_clock_click.cancelled);

        // Click all 5 non-navigation SkyWars NPCs (`sw_normal`, `sw_insane`, `sw_kits`, `sw_perks`, `sw_replays`)
        let sw_npcs: Vec<_> = server
            .active_npcs()
            .into_iter()
            .filter(|(_, s)| s.world == "skywars_lobby")
            .collect();
        assert_eq!(sw_npcs.len(), 6);
        for (eid, spec) in &sw_npcs {
            if spec.id == "goto_main" {
                continue;
            }
            server
                .teleport_player(
                    alice,
                    Location::new(spec.location.x, spec.location.y, spec.location.z + 2.0, 0.0, 0.0, true),
                )
                .unwrap();
            let mut click = PlayerInteractEntityEvent {
                uuid: alice,
                target_entity_id: *eid,
                is_attack: false,
                npc_id: Some(spec.id.clone()),
                cancelled: false,
            };
            manager.events().fire(&mut click);
            assert!(click.cancelled, "SkyWars NPC {} click must be cancelled", spec.id);
        }
        {
            let swcalls = skywars_service.calls.lock();
            assert!(swcalls.contains(&format!("sw_join_mode:{alice}:normal")));
            assert!(swcalls.contains(&format!("sw_join_mode:{alice}:insane")));
            assert!(swcalls.contains(&format!("sw_open_kit_selector:{alice}")));
            assert!(swcalls.contains(&format!("sw_open_perk_manager:{alice}")));
        }
        assert_eq!(
            replay_service
                .calls
                .lock()
                .iter()
                .filter(|c| *c == &format!("open_replay_browser:{alice}"))
                .count(),
            4
        );

        // Click `goto_main` inside `skywars_lobby` -> returns to `bw_lobby`
        let (sw_goto_eid, sw_goto_spec) = sw_npcs
            .iter()
            .find(|(_, s)| s.id == "goto_main")
            .expect("skywars_lobby goto_main");
        server
            .teleport_player(
                alice,
                Location::new(
                    sw_goto_spec.location.x,
                    sw_goto_spec.location.y,
                    sw_goto_spec.location.z - 1.5,
                    0.0,
                    0.0,
                    true,
                ),
            )
            .unwrap();
        let mut sw_goto_main_click = PlayerInteractEntityEvent {
            uuid: alice,
            target_entity_id: *sw_goto_eid,
            is_attack: false,
            npc_id: Some("goto_main".to_string()),
            cancelled: false,
        };
        manager.events().fire(&mut sw_goto_main_click);
        assert!(sw_goto_main_click.cancelled);
        assert_eq!(server.player_world(alice).as_deref(), Some("bw_lobby"));

        // Click `goto_skywars` in Main Hub -> transfers cleanly back to `skywars_lobby`!
        let (gw_sw_eid, gw_sw_spec) = server
            .active_npcs()
            .into_iter()
            .find(|(_, s)| s.world == "bw_lobby" && s.id == "goto_skywars")
            .expect("goto_skywars NPC in bw_lobby");
        server
            .teleport_player(
                alice,
                Location::new(
                    gw_sw_spec.location.x,
                    gw_sw_spec.location.y,
                    gw_sw_spec.location.z + 2.0,
                    0.0,
                    0.0,
                    true,
                ),
            )
            .unwrap();
        let mut gw_sw_click = PlayerInteractEntityEvent {
            uuid: alice,
            target_entity_id: gw_sw_eid,
            is_attack: false,
            npc_id: Some("goto_skywars".to_string()),
            cancelled: false,
        };
        manager.events().fire(&mut gw_sw_click);
        assert!(gw_sw_click.cancelled);
        assert_eq!(server.player_world(alice).as_deref(), Some("skywars_lobby"));

        // Protection & drop protection & per-lobby void rescue across ALL 4 lobbies
        for (kind, expected_world, expected_spawn_z) in [
            (LobbyKind::Main, "bw_lobby", 0.5_f64),
            (LobbyKind::BedWars, "bedwars_lobby", 12.5_f64),
            (LobbyKind::Duels, "duels_lobby", 14.5_f64),
            (LobbyKind::SkyWars, "skywars_lobby", 12.5_f64),
        ] {
            assert!(lobby_api.send_to_lobby(server.as_ref(), alice, kind));
            assert_eq!(server.player_world(alice).as_deref(), Some(expected_world));

            let mut drop_ev = PlayerDropItemEvent {
                uuid: alice,
                slot: 36,
                item: ItemStack::new(ITEM_COMPASS, 1, 0),
                cancelled: false,
            };
            manager.events().fire(&mut drop_ev);
            assert!(drop_ev.cancelled, "item drop must be cancelled in {expected_world}");

            let mut brk_ev = BlockBreakEvent {
                uuid: alice,
                pos: BlockPos::new(0, 64, 0),
                previous_state: BlockState::new(1, 0),
                cancelled: false,
            };
            manager.events().fire(&mut brk_ev);
            assert!(brk_ev.cancelled, "block break must be cancelled in {expected_world}");

            let mut dmg_ev = PlayerDamageEvent {
                uuid: alice,
                attacker: None,
                damage: 4.0,
                cause: a05777mc_plugin::DamageCause::Fall,
                cancelled: false,
            };
            manager.events().fire(&mut dmg_ev);
            assert!(dmg_ev.cancelled, "damage must be cancelled in {expected_world}");

            let mut fall_ev = PlayerMoveEvent {
                uuid: alice,
                from: Location::new(0.5, 42.0, expected_spawn_z, 0.0, 0.0, false),
                to: Location::new(0.5, 35.0, expected_spawn_z, 0.0, 0.0, false),
                cancelled: false,
            };
            manager.events().fire(&mut fall_ev);
            assert!(fall_ev.cancelled, "void rescue must trigger in {expected_world}");
            let rescued_loc = server.get_player(alice).unwrap().location;
            assert!(
                (rescued_loc.z - expected_spawn_z).abs() < 1e-6,
                "{expected_world} void rescue must return to its own spawn z={expected_spawn_z}, got {}",
                rescued_loc.z
            );
        }

        // Click `goto_main` inside `duels_lobby` (verifying world-scoped NPC disambiguation) -> returns to `bw_lobby`
        assert!(lobby_api.send_to_lobby(server.as_ref(), alice, LobbyKind::Duels));
        let (duels_goto_eid, duels_goto_spec) = duels_npcs
            .iter()
            .find(|(_, s)| s.id == "goto_main")
            .expect("duels_lobby goto_main");
        server
            .teleport_player(
                alice,
                Location::new(
                    duels_goto_spec.location.x,
                    duels_goto_spec.location.y,
                    duels_goto_spec.location.z + 1.5,
                    0.0,
                    0.0,
                    true,
                ),
            )
            .unwrap();
        let mut goto_main_click = PlayerInteractEntityEvent {
            uuid: alice,
            target_entity_id: *duels_goto_eid,
            is_attack: false,
            npc_id: Some("goto_main".to_string()),
            cancelled: false,
        };
        manager.events().fire(&mut goto_main_click);
        assert!(goto_main_click.cancelled);
        assert_eq!(server.player_world(alice).as_deref(), Some("bw_lobby"));

        // `/setlobby` inside `duels_lobby` updates ONLY `duels_lobby.spawn` without clobbering `bw_lobby`
        assert!(lobby_api.send_to_lobby(server.as_ref(), alice, LobbyKind::Duels));
        server
            .teleport_player(alice, Location::new(3.5, 66.0, 10.5, 90.0, 0.0, true))
            .unwrap();
        manager
            .permissions()
            .grant_permission(alice, "a05777mc.lobby.admin");
        let res = manager.commands().dispatch_with_services(
            CommandSender::Player {
                uuid: alice,
                name: "FourTierAlice".to_string(),
            },
            "/setlobby",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        let reloaded = LobbyConfig::load_or_default(&cfg_path).unwrap();
        assert_eq!(reloaded.world_name, "bw_lobby");
        assert!((reloaded.duels_lobby.unwrap().spawn.x - 3.5).abs() < 1e-6);
        assert!((rt.spawn_location().x - 0.5).abs() < 1e-6);

        // `/setlobby` inside `skywars_lobby` updates ONLY `skywars_lobby.spawn`
        assert!(lobby_api.send_to_lobby(server.as_ref(), alice, LobbyKind::SkyWars));
        server
            .teleport_player(alice, Location::new(-2.5, 67.0, 9.5, 180.0, 0.0, true))
            .unwrap();
        let res_sw = manager.commands().dispatch_with_services(
            CommandSender::Player {
                uuid: alice,
                name: "FourTierAlice".to_string(),
            },
            "/setlobby",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res_sw, CommandDispatchResult::Executed);
        let reloaded_sw = LobbyConfig::load_or_default(&cfg_path).unwrap();
        assert!((reloaded_sw.skywars_lobby.unwrap().spawn.x - (-2.5)).abs() < 1e-6);
        assert!((rt.spawn_location().x - 0.5).abs() < 1e-6);

        // Verify tab-completion for `/lobby` and `/setlobby` includes `sw` and `skywars`
        let lobby_tab = manager.commands().tab_complete(
            CommandSender::Player {
                uuid: alice,
                name: "FourTierAlice".to_string(),
            },
            "/lobby s",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
        );
        assert_eq!(lobby_tab, vec!["sw".to_string(), "skywars".to_string()]);
        let setlobby_tab = manager.commands().tab_complete(
            CommandSender::Player {
                uuid: alice,
                name: "FourTierAlice".to_string(),
            },
            "/setlobby s",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
        );
        assert_eq!(setlobby_tab, vec!["sw".to_string(), "skywars".to_string()]);

        // Disable removes LobbyApi cleanly
        manager.disable_all();
        assert!(manager.services().get::<Arc<dyn LobbyApi>>().is_none());
    }

    #[test]
    fn single_lobby_backwards_compatibility_mode_with_none_sub_lobbies() {
        let dir = tempfile::tempdir().unwrap();
        // Legacy single-lobby TOML without `[bedwars_lobby]`, `[duels_lobby]`, or `[skywars_lobby]` sections
        let legacy_cfg = LobbyConfig::single_lobby_for_language(ServerLanguage::Zh);
        assert!(legacy_cfg.bedwars_lobby.is_none());
        assert!(legacy_cfg.duels_lobby.is_none());
        assert!(legacy_cfg.skywars_lobby.is_none());
        let raw_toml = toml::to_string_pretty(&legacy_cfg).unwrap();
        assert!(!raw_toml.contains("bedwars_lobby"));
        assert!(!raw_toml.contains("duels_lobby"));
        assert!(!raw_toml.contains("skywars_lobby"));
        let parsed: LobbyConfig = toml::from_str(&raw_toml).unwrap();
        assert!(parsed.bedwars_lobby.is_none());
        assert!(parsed.duels_lobby.is_none());
        assert!(parsed.skywars_lobby.is_none());

        let server = Arc::new(MockServerHandle::new());
        let bw_service = Arc::new(MockBedwarsService::new());
        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_service) as Arc<dyn BedwarsApi>);
        manager
            .register_static(Box::new(LobbyPlugin::with_config(parsed)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        assert_eq!(server.active_npcs().len(), 7);
        assert_eq!(server.active_holograms().len(), 26);
        assert_eq!(server.registered_lobby_worlds(), vec!["bw_lobby".to_string()]);

        let lobby_api = manager
            .services()
            .get::<Arc<dyn LobbyApi>>()
            .expect("LobbyApi registered in single-lobby mode");
        assert_eq!(lobby_api.main_lobby_world(), "bw_lobby");
        assert_eq!(lobby_api.bedwars_lobby_world(), None);
        assert_eq!(lobby_api.duels_lobby_world(), None);
        assert_eq!(lobby_api.skywars_lobby_world(), None);
        assert!(lobby_api.is_lobby_world("bw_lobby"));
        assert!(!lobby_api.is_lobby_world("bedwars_lobby"));
        assert!(!lobby_api.is_lobby_world("duels_lobby"));
        assert!(!lobby_api.is_lobby_world("skywars_lobby"));

        let bob = uuid::Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(201),
            bob,
            "LegacyBob",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        ));
        assert!(!lobby_api.send_to_lobby(server.as_ref(), bob, LobbyKind::BedWars));
        assert!(!lobby_api.send_to_lobby(server.as_ref(), bob, LobbyKind::Duels));
        assert!(!lobby_api.send_to_lobby(server.as_ref(), bob, LobbyKind::SkyWars));
        assert!(lobby_api.send_to_lobby_world(server.as_ref(), bob));
        assert_eq!(server.player_world(bob).as_deref(), Some("bw_lobby"));

        // Single-lobby mode equips classic 4-item BedWars hotbar (no Eye of Ender in slot 38)
        assert_eq!(
            server.get_player_slot(bob, SLOT_GAME_SELECTOR).unwrap().item_id,
            ITEM_COMPASS
        );
        assert_eq!(
            server.get_player_slot(bob, SLOT_QUICK_PLAY).unwrap().item_id,
            ITEM_NETHER_STAR
        );
        assert!(server.get_player_slot(bob, SLOT_LOBBY_SWITCHER).is_none());
        assert_eq!(
            server.get_player_slot(bob, SLOT_STATS).unwrap().item_id,
            ITEM_EMERALD
        );
        assert_eq!(
            server.get_player_slot(bob, SLOT_VISIBILITY).unwrap().item_id,
            ITEM_DYE
        );
        let (sb_title, sb_lines) = server.sidebar_scoreboard(bob).unwrap();
        assert_eq!(sb_title, "§e§l起床战争大厅");
        assert!(sb_lines.iter().any(|l| l.contains("等级:")));

        // Clicking compass opens BedWars Game Selector (window_id = 40)
        let mut compass = PlayerInteractEvent {
            uuid: bob,
            item: Some(ItemStack::new(ITEM_COMPASS, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        manager.events().fire(&mut compass);
        assert!(compass.cancelled);
        assert_eq!(server.opened_guis().last().unwrap().window_id, GAME_SELECTOR_WINDOW_ID);

        manager.disable_all();
    }

    #[test]
    fn harden_p0_5_lobby_high_priority_preserves_hotbar_and_scoreboard_after_low_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let mut manager = PluginManager::new();
        server.attach_event_bus(Arc::clone(manager.events()));
        server
            .load_world("duels_arena_1", Path::new("maps/duels_arena_1"), "flat")
            .unwrap();

        let cfg = LobbyConfig::default_for_language(ServerLanguage::En);
        let plugin = LobbyPlugin::with_config(cfg);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Register a `Low`-priority departure cleanup simulating Duels/BedWars/Replay wiping
        // inventory, scoreboard, flight, and invisibility when a player leaves their arena.
        let low_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let srv = Arc::clone(&server);
            let flag = Arc::clone(&low_ran);
            manager.events().register::<PlayerWorldChangeEvent, _>(
                "sim-minigame-cleanup",
                EventPriority::Low,
                move |ev| {
                    if ev.from_world == "duels_arena_1" && ev.to_world != "duels_arena_1" {
                        flag.store(true, std::sync::atomic::Ordering::SeqCst);
                        srv.clear_inventory(ev.uuid);
                        srv.clear_sidebar_scoreboard(ev.uuid);
                        srv.set_player_flight(ev.uuid, false, false);
                        srv.set_invisible(ev.uuid, false);
                        let _ = srv.set_gamemode(ev.uuid, GameMode::Adventure);
                    }
                },
            );
        }

        let alice = uuid::Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(501),
            alice,
            "PriorityAlice",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        );
        snap.world = "duels_arena_1".to_string();
        snap.gamemode = GameMode::Survival;
        snap.invisible = true;
        server.add_player(snap);
        server.set_player_flight(alice, true, true);
        server.set_player_slot(alice, 36, Some(ItemStack::new(276, 1, 0)));
        server.set_sidebar_scoreboard(alice, "DUELS", &["match".to_string()]);

        // Leaving `duels_arena_1` -> `bw_lobby` via `/hub` fires `PlayerWorldChangeEvent`.
        // `Low` cleanup runs BEFORE `LobbyPlugin`'s `High` listener, so Lobby hotbar + scoreboard survive!
        let res = manager.commands().dispatch_with_services(
            CommandSender::Player {
                uuid: alice,
                name: "PriorityAlice".to_string(),
            },
            "/hub",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        assert!(low_ran.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(server.player_world(alice).as_deref(), Some("bw_lobby"));
        assert_eq!(server.get_player(alice).unwrap().gamemode, GameMode::Adventure);
        assert_eq!(server.player_flight(alice), (false, false));
        assert!(!server.get_player(alice).unwrap().invisible);
        assert_eq!(
            server.get_player_slot(alice, SLOT_MAIN_SWITCHER).unwrap().item_id,
            ITEM_COMPASS,
            "Lobby High-priority listener must equip Main Hub Compass AFTER Low departure cleanup"
        );
        let (sb_title, _) = server
            .sidebar_scoreboard(alice)
            .expect("Lobby sidebar scoreboard must survive Low departure cleanup");
        let sb_upper = sb_title.to_ascii_uppercase();
        assert!(
            sb_upper.contains("MAIN LOBBY") || sb_upper.contains("MAIN HUB") || sb_upper.contains("LOBBY"),
            "unexpected lobby scoreboard title: {sb_title}"
        );

        manager.disable_all();
    }

    #[test]
    fn harden_p2_3_setlobby_rejects_replay_prefix_and_active_replay_viewer() {
        struct WatchingReplayApi {
            watchers: parking_lot::RwLock<std::collections::HashSet<uuid::Uuid>>,
        }
        impl ReplayApi for WatchingReplayApi {
            fn start_recording(
                &self,
                _: ReplayMatchKind,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: Vec<ReplayParticipantSeed>,
            ) -> Option<String> {
                None
            }
            fn record_block_change(&self, _: &str, _: BlockPos, _: BlockState, _: BlockState) {}
            fn record_custom_event(
                &self,
                _: &str,
                _: &str,
                _: Option<uuid::Uuid>,
                _: Option<uuid::Uuid>,
                _: &str,
            ) {
            }
            fn finish_recording(&self, _: &str, _: &str) -> Option<String> {
                None
            }
            fn abort_recording(&self, _: &str) {}
            fn lock_replay(&self, _: &str, _: &str) -> bool {
                false
            }
            fn active_replay_for_player(&self, _: uuid::Uuid) -> Option<String> {
                None
            }
            fn latest_replay_for_player(&self, _: uuid::Uuid) -> Option<String> {
                None
            }
            fn is_watching_replay(&self, uuid: uuid::Uuid) -> bool {
                self.watchers.read().contains(&uuid)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("lobby.toml");
        let cfg = LobbyConfig::default_for_language(ServerLanguage::En);
        cfg.save(&cfg_path).unwrap();

        let server = Arc::new(MockServerHandle::new());
        server.set_language(ServerLanguage::En);
        server
            .load_world("replay_match_42", Path::new("maps/replay_match_42"), "flat")
            .unwrap();
        server
            .load_world("custom_playback", Path::new("maps/custom_playback"), "flat")
            .unwrap();

        let replay_api = Arc::new(WatchingReplayApi {
            watchers: parking_lot::RwLock::new(std::collections::HashSet::new()),
        });
        let plugin = LobbyPlugin::with_config_path(cfg_path.clone());
        let rt = plugin.runtime();
        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&replay_api) as Arc<dyn ReplayApi>);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let admin = uuid::Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(502),
            admin,
            "ReplayAdmin",
            Location::new(12.5, 80.0, -4.5, 90.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        );
        snap.world = "replay_match_42".to_string();
        server.add_player(snap);
        manager
            .permissions()
            .grant_permission(admin, "a05777mc.lobby.admin");

        // 1) World name starting with `replay_` is rejected even when not marked watching in ReplayApi
        let res = manager.commands().dispatch_with_services(
            CommandSender::Player {
                uuid: admin,
                name: "ReplayAdmin".to_string(),
            },
            "/setlobby main",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        assert_eq!(rt.config.read().world_name, "bw_lobby");
        assert!(
            server
                .sent_messages()
                .iter()
                .any(|(u, m)| *u == admin && m.to_plain_text().contains("replay world")),
            "expected replay world rejection message"
        );

        // 2) Active ReplayApi watcher on a non-`replay_` world name is ALSO rejected!
        server.clear_recorded();
        server.transfer_player_world(
            admin,
            "custom_playback",
            Location::new(12.5, 80.0, -4.5, 90.0, 0.0, true),
        );
        replay_api.watchers.write().insert(admin);
        let res2 = manager.commands().dispatch_with_services(
            CommandSender::Player {
                uuid: admin,
                name: "ReplayAdmin".to_string(),
            },
            "/setlobby main",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res2, CommandDispatchResult::Executed);
        assert_eq!(rt.config.read().world_name, "bw_lobby");
        assert!(
            server
                .sent_messages()
                .iter()
                .any(|(u, m)| *u == admin && m.to_plain_text().contains("replay world")),
            "expected active replay viewer rejection message"
        );

        manager.disable_all();
    }

    #[test]
    fn three_tier_hub_and_duellobby_from_bedwars_avoid_double_world_transfer() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct EventDrivenBedwars {
            server: Arc<MockServerHandle>,
            in_arena: Arc<Mutex<std::collections::HashSet<uuid::Uuid>>>,
            leave_calls: Arc<AtomicUsize>,
        }

        impl BedwarsApi for EventDrivenBedwars {
            fn join_arena(&self, _: uuid::Uuid, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn join_mode(&self, _: uuid::Uuid, _: BedwarsMode) -> anyhow::Result<ArenaId> {
                Ok("sunspire".into())
            }
            fn quick_join(&self, _: uuid::Uuid) -> anyhow::Result<ArenaId> {
                Ok("sunspire".into())
            }
            fn leave_arena(&self, player_uuid: uuid::Uuid) -> anyhow::Result<()> {
                self.leave_calls.fetch_add(1, Ordering::SeqCst);
                self.in_arena.lock().remove(&player_uuid);
                let spawn = self
                    .server
                    .world_spawn_location("bedwars_lobby")
                    .unwrap_or_else(|| Location::new(0.5, 65.0, 12.5, 180.0, 0.0, true));
                self.server
                    .transfer_player_world(player_uuid, "bedwars_lobby", spawn);
                Ok(())
            }
            fn rejoin_arena(&self, _: uuid::Uuid) -> anyhow::Result<ArenaId> {
                Ok("sunspire".into())
            }
            fn spectate_arena(&self, _: uuid::Uuid, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn force_start(&self, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn force_stop(&self, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn arenas(&self) -> Vec<ArenaSnapshot> {
                Vec::new()
            }
            fn get_arena(&self, _: &str) -> Option<ArenaSnapshot> {
                None
            }
            fn online_in_mode(&self, _: BedwarsMode) -> usize {
                0
            }
            fn total_playing(&self) -> usize {
                0
            }
            fn player_arena(&self, player_uuid: uuid::Uuid) -> Option<ArenaId> {
                self.in_arena
                    .lock()
                    .contains(&player_uuid)
                    .then(|| "sunspire".to_string())
            }
            fn player_team(&self, _: uuid::Uuid) -> Option<TeamColor> {
                None
            }
            fn get_stats(&self, _: uuid::Uuid) -> Option<BedwarsPlayerStats> {
                None
            }
            fn top_leaderboard(&self, _: LeaderboardMetric, _: usize) -> Vec<LeaderboardEntry> {
                Vec::new()
            }
            fn open_item_shop(&self, _: uuid::Uuid) -> anyhow::Result<()> {
                Ok(())
            }
            fn open_upgrades_shop(&self, _: uuid::Uuid) -> anyhow::Result<()> {
                Ok(())
            }
            fn open_quick_buy_editor(&self, _: uuid::Uuid) -> anyhow::Result<()> {
                Ok(())
            }
            fn register_shop_item(&self, _: ShopItemDef) {}
            fn register_shop_category(&self, _: Arc<dyn ShopCategoryProvider>) {}
            fn register_team_upgrade(&self, _: Arc<dyn TeamUpgradeHandler>) {}
            fn register_trap_handler(&self, _: Arc<dyn CustomTrapHandler>) {}
            fn register_special_item_handler(&self, _: Arc<dyn SpecialItemHandler>) {}
            fn register_cosmetic_hook(&self, _: Arc<dyn CosmeticHook>) {}
            fn register_scoreboard_provider(&self, _: Arc<dyn ScoreboardProvider>) {}
            fn register_placeholder_provider(&self, _: Arc<dyn PlaceholderProvider>) {}
            fn set_party_hook(&self, _: Arc<dyn PartyHook>) {}
            fn set_stats_storage(&self, _: Arc<dyn StatsStorageBackend>) {}
            fn register_arena(&self, _: ArenaConfig) -> anyhow::Result<()> {
                Ok(())
            }
            fn reload_arenas(&self) -> anyhow::Result<usize> {
                Ok(0)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        server
            .load_world("arena_sunspire", Path::new("maps/arenas/sunspire"), "empty")
            .unwrap();

        let mut manager = PluginManager::new();
        server.attach_event_bus(Arc::clone(manager.events()));

        let in_arena = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let leave_calls = Arc::new(AtomicUsize::new(0));
        let world_change_cleanups = Arc::new(AtomicUsize::new(0));
        let bw = Arc::new(EventDrivenBedwars {
            server: Arc::clone(&server),
            in_arena: Arc::clone(&in_arena),
            leave_calls: Arc::clone(&leave_calls),
        });
        manager
            .services()
            .register(Arc::clone(&bw) as Arc<dyn BedwarsApi>);

        // Simulate BedwarsManager's `EventPriority::Low` world-change departure cleanup
        {
            let in_arena_ref = Arc::clone(&in_arena);
            let cleanups_ref = Arc::clone(&world_change_cleanups);
            let srv = Arc::clone(&server);
            manager.events().register::<PlayerWorldChangeEvent, _>(
                "sim-bw-low",
                EventPriority::Low,
                move |ev| {
                    if ev.from_world == "arena_sunspire"
                        && ev.to_world != "arena_sunspire"
                        && in_arena_ref.lock().remove(&ev.uuid)
                    {
                        cleanups_ref.fetch_add(1, Ordering::SeqCst);
                        srv.clear_inventory(ev.uuid);
                        srv.clear_sidebar_scoreboard(ev.uuid);
                    }
                },
            );
        }

        manager
            .register_static(Box::new(LobbyPlugin::with_config(LobbyConfig::default())))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let alice = uuid::Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(601),
            alice,
            "HubRunner",
            Location::new(0.5, 70.0, 0.5, 0.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        );
        snap.world = "arena_sunspire".to_string();
        snap.gamemode = GameMode::Survival;
        snap.invisible = true;
        server.add_player(snap);
        server.set_player_flight(alice, true, true);
        in_arena.lock().insert(alice);

        let sender = CommandSender::Player {
            uuid: alice,
            name: "HubRunner".to_string(),
        };

        // 1. `/hub` from inside BedWars transfers ONCE directly to `bw_lobby` (NO bedwars_lobby hop!)
        server.clear_recorded();
        let res = manager.commands().dispatch_with_services(
            sender.clone(),
            "/hub",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
        assert_eq!(server.player_world(alice).as_deref(), Some("bw_lobby"));
        assert_eq!(
            server.world_transfers().len(),
            1,
            "expected single direct transfer arena -> bw_lobby without bedwars_lobby hop"
        );
        assert_eq!(leave_calls.load(Ordering::SeqCst), 0);
        assert_eq!(world_change_cleanups.load(Ordering::SeqCst), 1);
        assert_eq!(bw.player_arena(alice), None);
        assert_eq!(server.get_player(alice).unwrap().gamemode, GameMode::Adventure);
        assert!(!server.get_player(alice).unwrap().invisible);
        assert_eq!(server.player_flight(alice), (false, false));
        assert_eq!(
            server.get_player_slot(alice, SLOT_MAIN_SWITCHER).map(|i| i.item_id),
            Some(ITEM_COMPASS)
        );

        // 2. `/duellobby` from inside BedWars transfers ONCE directly to `duels_lobby`!
        server.transfer_player_world(
            alice,
            "arena_sunspire",
            Location::new(0.5, 70.0, 0.5, 0.0, 0.0, true),
        );
        in_arena.lock().insert(alice);
        server.clear_recorded();
        let res2 = manager.commands().dispatch_with_services(
            sender.clone(),
            "/duellobby",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res2, CommandDispatchResult::Executed);
        assert_eq!(server.player_world(alice).as_deref(), Some("duels_lobby"));
        assert_eq!(
            server.world_transfers().len(),
            1,
            "expected single direct transfer arena -> duels_lobby without bedwars_lobby hop"
        );
        assert_eq!(leave_calls.load(Ordering::SeqCst), 0);
        assert_eq!(world_change_cleanups.load(Ordering::SeqCst), 2);
        assert_eq!(bw.player_arena(alice), None);
        assert_eq!(
            server.get_player_slot(alice, SLOT_MAIN_SWITCHER).map(|i| i.item_id),
            Some(ITEM_DIAMOND_SWORD)
        );

        // 3. `/bwlobby` from inside BedWars still uses `leave_arena` cleanly in 1 transfer!
        server.transfer_player_world(
            alice,
            "arena_sunspire",
            Location::new(0.5, 70.0, 0.5, 0.0, 0.0, true),
        );
        in_arena.lock().insert(alice);
        server.clear_recorded();
        let res3 = manager.commands().dispatch_with_services(
            sender.clone(),
            "/bwlobby",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res3, CommandDispatchResult::Executed);
        assert_eq!(server.player_world(alice).as_deref(), Some("bedwars_lobby"));
        assert_eq!(server.world_transfers().len(), 1);
        assert_eq!(leave_calls.load(Ordering::SeqCst), 1);

        // 4. `/swlobby` from inside BedWars transfers ONCE directly to `skywars_lobby`!
        server.transfer_player_world(
            alice,
            "arena_sunspire",
            Location::new(0.5, 70.0, 0.5, 0.0, 0.0, true),
        );
        in_arena.lock().insert(alice);
        server.clear_recorded();
        let res4 = manager.commands().dispatch_with_services(
            sender,
            "/swlobby",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(res4, CommandDispatchResult::Executed);
        assert_eq!(server.player_world(alice).as_deref(), Some("skywars_lobby"));
        assert_eq!(
            server.world_transfers().len(),
            1,
            "expected single direct transfer arena -> skywars_lobby without bedwars_lobby hop"
        );
        assert_eq!(leave_calls.load(Ordering::SeqCst), 1);
        assert_eq!(world_change_cleanups.load(Ordering::SeqCst), 3);
        assert_eq!(bw.player_arena(alice), None);
        assert_eq!(
            server.get_player_slot(alice, SLOT_SKYWARS_SELECTOR).map(|i| i.item_id),
            Some(ITEM_FEATHER)
        );

        manager.disable_all();
    }

    #[test]
    fn four_tier_skywars_arena_departure_commands_and_setlobby_guard() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        server
            .load_world("skywars_arena_1", Path::new("maps/skywars/shire"), "empty")
            .unwrap();

        let mut manager = PluginManager::new();
        server.attach_event_bus(Arc::clone(manager.events()));

        let sw_service = Arc::new(MockSkywarsService::new());
        manager
            .services()
            .register(Arc::clone(&sw_service) as Arc<dyn SkywarsApi>);

        // Simulate SkyWars's `EventPriority::Low` unmanaged world-change departure cleanup
        let sw_cleanups = Arc::new(AtomicUsize::new(0));
        {
            let sw_ref = Arc::clone(&sw_service);
            let cleanups_ref = Arc::clone(&sw_cleanups);
            let srv = Arc::clone(&server);
            manager.events().register::<PlayerWorldChangeEvent, _>(
                "sim-skywars-low",
                EventPriority::Low,
                move |ev| {
                    if ev.from_world == "skywars_arena_1"
                        && ev.to_world != "skywars_arena_1"
                        && sw_ref.in_skywars.lock().remove(&ev.uuid)
                    {
                        sw_ref.match_world.lock().remove(&ev.uuid);
                        cleanups_ref.fetch_add(1, Ordering::SeqCst);
                        srv.clear_inventory(ev.uuid);
                        srv.clear_sidebar_scoreboard(ev.uuid);
                    }
                },
            );
        }

        let plugin = LobbyPlugin::with_config(LobbyConfig::default());
        let rt = plugin.runtime();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let alice = uuid::Uuid::new_v4();
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let mut snap = PlayerSnapshot::new(
            EntityId(701),
            alice,
            "SkyRunner",
            Location::new(0.5, 72.0, 0.5, 0.0, 0.0, true),
            addr,
        );
        snap.world = "skywars_arena_1".to_string();
        snap.gamemode = GameMode::Survival;
        snap.invisible = true;
        server.add_player(snap);
        server.set_player_flight(alice, true, true);
        sw_service.in_skywars.lock().insert(alice);
        sw_service
            .match_world
            .lock()
            .insert(alice, "skywars_arena_1".to_string());
        manager
            .permissions()
            .grant_permission(alice, "a05777mc.lobby.admin");

        let sender = CommandSender::Player {
            uuid: alice,
            name: "SkyRunner".to_string(),
        };

        // 1. `/setlobby` inside a SkyWars arena world must be rejected!
        let set_res = manager.commands().dispatch_with_services(
            sender.clone(),
            "/setlobby sw",
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            Arc::clone(manager.services()),
        );
        assert_eq!(set_res, CommandDispatchResult::Executed);
        assert_eq!(rt.skywars_lobby_world().as_deref(), Some("skywars_lobby"));
        assert!(server
            .sent_messages()
            .iter()
            .any(|(u, m)| *u == alice && m.to_plain_text().contains("空岛战争地图世界")));

        // 2. `/hub`, `/bwlobby`, `/duellobby`, `/swlobby`, `/skywarslobby`, `/lobby sw` from
        //    inside a SkyWars arena each perform ONE direct transfer triggering Low cleanup before High equip!
        for (idx, (cmd, expected_world, expected_slot36)) in [
            ("/hub", "bw_lobby", ITEM_COMPASS),
            ("/bwlobby", "bedwars_lobby", ITEM_COMPASS),
            ("/duellobby", "duels_lobby", ITEM_DIAMOND_SWORD),
            ("/swlobby", "skywars_lobby", ITEM_FEATHER),
            ("/skywarslobby", "skywars_lobby", ITEM_FEATHER),
            ("/lobby sw", "skywars_lobby", ITEM_FEATHER),
        ]
        .into_iter()
        .enumerate()
        {
            server.transfer_player_world(
                alice,
                "skywars_arena_1",
                Location::new(0.5, 72.0, 0.5, 0.0, 0.0, true),
            );
            sw_service.in_skywars.lock().insert(alice);
            sw_service
                .match_world
                .lock()
                .insert(alice, "skywars_arena_1".to_string());
            server.set_player_flight(alice, true, true);
            server.set_invisible(alice, true);
            let _ = server.set_gamemode(alice, GameMode::Survival);
            server.clear_recorded();

            let res = manager.commands().dispatch_with_services(
                sender.clone(),
                cmd,
                Arc::clone(&server) as Arc<dyn ServerHandle>,
                Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
                BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
                Arc::clone(manager.services()),
            );
            assert_eq!(res, CommandDispatchResult::Executed, "cmd `{cmd}` failed");
            assert_eq!(server.player_world(alice).as_deref(), Some(expected_world));
            assert_eq!(
                server.world_transfers().len(),
                1,
                "cmd `{cmd}` must perform a single direct transfer"
            );
            assert_eq!(sw_cleanups.load(Ordering::SeqCst), idx + 1);
            assert!(!sw_service.is_in_skywars(alice));
            assert_eq!(server.get_player(alice).unwrap().gamemode, GameMode::Adventure);
            assert!(!server.get_player(alice).unwrap().invisible);
            assert_eq!(server.player_flight(alice), (false, false));
            assert_eq!(
                server.get_player_slot(alice, SLOT_GAME_SELECTOR).map(|i| i.item_id),
                Some(expected_slot36),
                "cmd `{cmd}` did not equip expected slot 36 item after Low cleanup"
            );
        }

        manager.disable_all();
    }

    #[test]
    fn skywars_perks_npc_copy_describes_match_unlock_and_toggle_in_zh_and_en() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();

        let zh_file = LobbyConfig::load_or_default(&repo_root.join("config/lobby.toml")).unwrap();
        let en_file =
            LobbyConfig::load_or_default(&repo_root.join("config/lobby.en.toml")).unwrap();
        let zh_default = LobbyConfig::default();
        let en_default = LobbyConfig::default_for_language(ServerLanguage::En);

        let find_sw_perks = |cfg: &LobbyConfig| {
            cfg.active_skywars_lobby()
                .expect("skywars_lobby active")
                .npcs
                .iter()
                .find(|npc| npc.id == "sw_perks")
                .expect("sw_perks NPC present")
                .clone()
        };

        let zh_npc = find_sw_perks(&zh_file);
        assert_eq!(zh_npc, find_sw_perks(&zh_default));
        assert_eq!(zh_npc.name, "§d§l天赋技能管理");
        assert!(zh_npc.name.chars().count() <= 16);
        assert!(!zh_npc.name.contains("升级"));
        assert_no_forbidden_player_text("zh sw_perks name", &zh_npc.name);
        assert_eq!(
            zh_npc.hologram_lines,
            vec![
                "§d§l空岛天赋技能".to_string(),
                "§7累计对局解锁 6 项经典天赋".to_string(),
                "§e▸ 点击查看进度与开关".to_string(),
            ]
        );
        for line in &zh_npc.hologram_lines {
            assert!(
                !line.contains("升级"),
                "ZH sw_perks hologram must not claim upgrade tiers: {line}"
            );
            assert_no_forbidden_player_text("zh sw_perks holo", line);
        }
        assert!(zh_npc.hologram_lines.iter().any(|l| l.contains("对局解锁")));
        assert!(zh_npc.hologram_lines.iter().any(|l| l.contains("开关")));

        let en_npc = find_sw_perks(&en_file);
        assert_eq!(en_npc, find_sw_perks(&en_default));
        assert_eq!(en_npc.name, "§d§lPerk Manager");
        assert!(en_npc.name.chars().count() <= 16);
        assert!(!en_npc.name.to_ascii_lowercase().contains("upgrade"));
        assert!(!en_npc
            .name
            .chars()
            .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)));
        assert_no_forbidden_player_text("en sw_perks name", &en_npc.name);
        assert_eq!(
            en_npc.hologram_lines,
            vec![
                "§d§lSKYWARS PERKS".to_string(),
                "§7Unlock 6 Perks by Playing".to_string(),
                "§e▸ Click to View & Toggle".to_string(),
            ]
        );
        for line in &en_npc.hologram_lines {
            assert!(
                !line.to_ascii_lowercase().contains("upgrade"),
                "EN sw_perks hologram must not claim upgrade tiers: {line}"
            );
            assert!(!line.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)));
            assert_no_forbidden_player_text("en sw_perks holo", line);
        }
        assert!(en_npc
            .hologram_lines
            .iter()
            .any(|l| l.to_ascii_lowercase().contains("unlock")));
        assert!(en_npc
            .hologram_lines
            .iter()
            .any(|l| l.to_ascii_lowercase().contains("toggle")));
    }

    #[test]
    fn skywars_void_y_sw_replays_yaw_and_main_hub_v_formation_match_all_configs() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();

        let configs = [
            (
                "config/lobby.toml",
                LobbyConfig::load_or_default(&repo_root.join("config/lobby.toml")).unwrap(),
            ),
            (
                "config/lobby.en.toml",
                LobbyConfig::load_or_default(&repo_root.join("config/lobby.en.toml")).unwrap(),
            ),
            ("LobbyConfig::default()", LobbyConfig::default()),
            (
                "LobbyConfig::default_for_language(En)",
                LobbyConfig::default_for_language(ServerLanguage::En),
            ),
        ];

        for (label, cfg) in &configs {
            // P1-1: skywars_lobby void_y = 60.5 (other lobbies remain 40.0)
            assert!((cfg.void_y - 40.0).abs() < 1e-6, "{label} main void_y");
            assert!(
                (cfg.active_bedwars_lobby().unwrap().void_y - 40.0).abs() < 1e-6,
                "{label} bedwars_lobby void_y"
            );
            assert!(
                (cfg.active_duels_lobby().unwrap().void_y - 40.0).abs() < 1e-6,
                "{label} duels_lobby void_y"
            );
            let sw = cfg.active_skywars_lobby().expect("skywars_lobby active");
            assert!(
                (sw.void_y - 60.5).abs() < 1e-6,
                "{label} skywars_lobby void_y must be 60.5, got {}",
                sw.void_y
            );

            // P2-5: sw_replays yaw = -70.0
            let sw_replays = sw
                .npcs
                .iter()
                .find(|n| n.id == "sw_replays")
                .expect("sw_replays NPC");
            assert!(
                (sw_replays.yaw - (-70.0)).abs() < 1e-6,
                "{label} sw_replays yaw must be -70.0, got {}",
                sw_replays.yaw
            );

            // P2-4: Main Hub bw_lobby V-formation hologram separation on ELEVATED_NPC_PEDESTALS
            let find_main = |id: &str| {
                cfg.npcs
                    .iter()
                    .find(|n| n.id == id)
                    .unwrap_or_else(|| panic!("{label} missing main NPC {id}"))
            };
            let goto_bw = find_main("goto_bedwars");
            assert_eq!(
                (goto_bw.x, goto_bw.y, goto_bw.z, goto_bw.yaw),
                (-5.5, 66.0, -12.5, -23.0),
                "{label} goto_bedwars placement mismatch"
            );
            let goto_duels = find_main("goto_duels");
            assert_eq!(
                (goto_duels.x, goto_duels.y, goto_duels.z, goto_duels.yaw),
                (6.5, 66.0, -12.5, 23.0),
                "{label} goto_duels placement mismatch"
            );
            let goto_sw = find_main("goto_skywars");
            assert_eq!(
                (goto_sw.x, goto_sw.y, goto_sw.z, goto_sw.yaw),
                (0.5, 65.0, -5.5, 0.0),
                "{label} goto_skywars placement mismatch"
            );
        }

        // Verify live void rescue threshold in skywars_lobby (60.5):
        // Y=61.0 does NOT trigger rescue; Y=60.0 DOES trigger rescue back to skywars_lobby spawn!
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let mut manager = PluginManager::new();
        server.attach_event_bus(Arc::clone(manager.events()));
        let plugin = LobbyPlugin::with_config(LobbyConfig::default());
        let rt = plugin.runtime();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let alice = uuid::Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(301),
            alice,
            "SkyVoidTester",
            Location::new(0.5, 65.0, 12.5, 180.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        ));
        assert!(rt.send_player_to_lobby_kind(
            server.as_ref(),
            manager.services(),
            alice,
            LobbyKind::SkyWars
        ));
        assert_eq!(server.player_world(alice).as_deref(), Some("skywars_lobby"));

        let mut safe_move = PlayerMoveEvent {
            uuid: alice,
            from: Location::new(0.5, 62.0, 12.5, 180.0, 0.0, false),
            to: Location::new(0.5, 61.0, 12.5, 180.0, 0.0, false),
            cancelled: false,
        };
        manager.events().fire(&mut safe_move);
        assert!(
            !safe_move.cancelled,
            "y=61.0 is above skywars_lobby void_y=60.5 and must not trigger rescue"
        );

        let mut void_move = PlayerMoveEvent {
            uuid: alice,
            from: Location::new(0.5, 61.0, 12.5, 180.0, 0.0, false),
            to: Location::new(0.5, 60.0, 12.5, 180.0, 0.0, false),
            cancelled: false,
        };
        manager.events().fire(&mut void_move);
        assert!(
            void_move.cancelled,
            "y=60.0 is below skywars_lobby void_y=60.5 and must trigger void rescue"
        );
        let rescued = server.get_player(alice).unwrap().location;
        assert!((rescued.y - 65.0).abs() < 1e-6);
        assert!((rescued.z - 12.5).abs() < 1e-6);

        manager.disable_all();
    }

    #[test]
    fn crafting_table_interact_and_window_clicks_are_blocked_for_non_builders_only() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let mut manager = PluginManager::new();
        let plugin = LobbyPlugin::with_config(LobbyConfig::default());
        let rt = plugin.runtime();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let guest = uuid::Uuid::new_v4();
        let builder = uuid::Uuid::new_v4();
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);

        for (eid, uuid, name) in [(801, guest, "CraftGuest"), (802, builder, "CraftBuilder")] {
            let mut snap = PlayerSnapshot::new(
                EntityId(eid),
                uuid,
                name,
                Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
                addr,
            );
            snap.world = "bw_lobby".to_string();
            server.add_player(snap);
        }
        manager
            .permissions()
            .grant_permission(builder, "a05777mc.lobby.build");

        let table_pos = BlockPos::new(4, 65, 4);
        let enchant_pos = BlockPos::new(5, 65, 4);
        let anvil_pos = BlockPos::new(6, 65, 4);
        server.set_block_in("bw_lobby", table_pos, BlockState::new(58, 0));
        server.set_block_in("bw_lobby", enchant_pos, BlockState::new(116, 0));
        server.set_block_in("bw_lobby", anvil_pos, BlockState::new(145, 0));
        assert_eq!(WINDOW_ID_ANVIL, 54);

        // Non-builder cannot interact with CRAFTING_TABLE (58) / ENCHANTING_TABLE (116) /
        // ANVIL (145) or click WINDOW_ID_CRAFTING_TABLE (52) / WINDOW_ID_ENCHANTING_TABLE (53) /
        // WINDOW_ID_ANVIL (54)
        for (label, pos, win_id) in [
            ("CRAFTING_TABLE (58)", table_pos, WINDOW_ID_CRAFTING_TABLE),
            (
                "ENCHANTING_TABLE (116)",
                enchant_pos,
                WINDOW_ID_ENCHANTING_TABLE,
            ),
            ("ANVIL (145)", anvil_pos, WINDOW_ID_ANVIL),
        ] {
            let mut guest_interact = PlayerInteractEvent {
                uuid: guest,
                item: None,
                clicked_block: Some(pos),
                face: Some(Direction::Up),
                is_right_click: true,
                cancelled: false,
            };
            manager.events().fire(&mut guest_interact);
            assert!(
                guest_interact.cancelled,
                "non-builder right-clicking {label} in lobby must be cancelled"
            );

            let mut guest_click = InventoryClickEvent {
                uuid: guest,
                window_id: win_id,
                slot: 1,
                button: 0,
                mode: 0,
                clicked_item: None,
                cancelled: false,
            };
            manager.events().fire(&mut guest_click);
            assert!(
                guest_click.cancelled,
                "non-builder clicking window_id={win_id} ({label}) in lobby must be cancelled"
            );

            // Even with protect_blocks = false, container guard still blocks non-builder use
            rt.config.write().protect_blocks = false;
            let mut guest_interact_unprotected = PlayerInteractEvent {
                uuid: guest,
                item: None,
                clicked_block: Some(pos),
                face: Some(Direction::Up),
                is_right_click: true,
                cancelled: false,
            };
            manager.events().fire(&mut guest_interact_unprotected);
            assert!(
                guest_interact_unprotected.cancelled,
                "{label} must remain blocked as a container even when protect_blocks=false"
            );
            rt.config.write().protect_blocks = true;

            // Builder with `a05777mc.lobby.build` can still interact and click the window
            let mut builder_interact = PlayerInteractEvent {
                uuid: builder,
                item: None,
                clicked_block: Some(pos),
                face: Some(Direction::Up),
                is_right_click: true,
                cancelled: false,
            };
            manager.events().fire(&mut builder_interact);
            assert!(
                !builder_interact.cancelled,
                "builder must be allowed to right-click {label} in lobby"
            );

            let mut builder_click = InventoryClickEvent {
                uuid: builder,
                window_id: win_id,
                slot: 1,
                button: 0,
                mode: 0,
                clicked_item: None,
                cancelled: false,
            };
            manager.events().fire(&mut builder_click);
            assert!(
                !builder_click.cancelled,
                "builder must be allowed to click window_id={win_id} ({label}) in lobby"
            );
        }

        manager.disable_all();
    }
}
