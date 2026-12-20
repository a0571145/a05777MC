//! Commercial BedWars Main Hub Lobby & Main Lobby NPC Plugin (`a05777mc-lobby`).
//!
//! Works as both a statically linked Rust crate (`rlib`) and a dynamically loaded
//! `cdylib` (`.so`/`.dylib`/`.dll`) plugin via `declare_plugin!(LobbyPlugin)`.

pub mod commands;
pub mod config;
pub mod npc_skins;
pub mod state;

pub use commands::{LobbyCommand, LobbyHubCommand, NpcCommand, SetLobbyCommand};
pub use config::{LobbyConfig, LobbyNpcConfig, LobbySpawnConfig};
pub use state::{
    lobby_hotbar_game_selector, lobby_hotbar_game_selector_localized, lobby_hotbar_quick_play,
    lobby_hotbar_quick_play_localized, lobby_hotbar_stats, lobby_hotbar_stats_localized,
    lobby_hotbar_visibility, lobby_hotbar_visibility_localized, mode_for_join_action,
    mode_for_join_action_localized, selector_action_for_slot, LobbyRuntime, SpawnedLobbyNpc,
    GAME_SELECTOR_ROWS, GAME_SELECTOR_WINDOW_ID, HOTBAR_SLOT_GAME_SELECTOR,
    HOTBAR_SLOT_QUICK_PLAY, HOTBAR_SLOT_STATS, HOTBAR_SLOT_VISIBILITY, ITEM_BED, ITEM_COMPASS,
    ITEM_DYE, ITEM_EMERALD, ITEM_EYE_OF_ENDER, ITEM_FEATHER, ITEM_NETHER_STAR,
    LOBBY_NPC_MAX_REACH, NPC_CLICK_COOLDOWN, SLOT_GAME_SELECTOR, SLOT_QUICK_PLAY, SLOT_STATS,
    SLOT_VISIBILITY, VISIBILITY_TOGGLE_COOLDOWN, WINDOW_ID_CHEST, WINDOW_ID_ENDER_CHEST,
};

use a05777mc_plugin::{
    declare_plugin, BlockBreakEvent, BlockPlaceEvent, CommandSender, EventPriority,
    InventoryClickEvent, InventoryCloseEvent, PermissionProvider, PlayerDamageEvent,
    PlayerInteractEntityEvent, PlayerInteractEvent, PlayerJoinEvent, PlayerMoveEvent,
    PlayerQuitEvent, PlayerWorldChangeEvent, Plugin, PluginContext, PluginMetadata, ServerHandle,
    PLUGIN_API_VERSION,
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

/// Default relative path to the BedWars Main Hub Lobby configuration file.
pub const DEFAULT_LOBBY_CONFIG_PATH: &str = "config/lobby.toml";

/// BedWars Main Hub Lobby plugin implementing spawn/hotbar management, interactive NPCs,
/// live-updating holograms, Game Selector Chest GUI, lobby protection, void rescue,
/// sidebar scoreboard, and `/lobby`, `/npc`, `/setlobby` commands.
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
            name: "a05777MC 起床战争主大厅".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "商业级起床战争主大厅：交互式 NPC、实时全息悬浮字、模式选择菜单与保护机制"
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

        let (world_name, world_dir) = {
            let cfg = self.runtime.config.read();
            (cfg.world_name.clone(), cfg.world_dir.clone())
        };

        if !world_dir.trim().is_empty() {
            if let Err(err) = ctx
                .server
                .load_world_readonly(&world_name, Path::new(&world_dir), "empty")
            {
                warn!("Could not load lobby world '{world_name}' from '{world_dir}': {err}");
            }
        } else if !ctx.server.world_names().iter().any(|w| w == &world_name) {
            warn!(
                "Lobby world '{world_name}' is not loaded and `world_dir` is empty; configure `world_dir` in lobby.toml to auto-load it"
            );
        }
        ctx.server
            .set_world_spawn_location(&world_name, self.runtime.spawn_location());

        self.runtime
            .spawn_all_npcs(ctx.server.as_ref(), &ctx.services);

        // 1. PlayerJoinEvent -> teleport to hub, equip hotbar, set Adventure + scoreboard
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            ctx.register_listener(EventPriority::Normal, move |ev: &mut PlayerJoinEvent| {
                rt.send_player_to_lobby_on_join(server.as_ref(), &services, ev.uuid);
            });
        }

        // 2. PlayerWorldChangeEvent -> clean selector/scoreboard/visibility on leave & apply lobby state on enter
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            ctx.register_listener(EventPriority::Normal, move |ev: &mut PlayerWorldChangeEvent| {
                let lobby_world = rt.world_name();
                if ev.from_world == lobby_world && ev.to_world != lobby_world {
                    rt.selector_rendered_state.remove(&ev.uuid);
                    if rt.open_selectors.write().remove(&ev.uuid) {
                        server.close_window(ev.uuid, GAME_SELECTOR_WINDOW_ID);
                    }
                    rt.last_scoreboard.remove(&ev.uuid);
                    server.clear_sidebar_scoreboard(ev.uuid);
                    rt.clear_visibility_pairs(server.as_ref(), ev.uuid);
                }
                if ev.to_world == lobby_world {
                    rt.pending_lobby_transfers.write().remove(&ev.uuid);
                    rt.apply_lobby_state(server.as_ref(), &services, ev.uuid);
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
                rt.last_scoreboard.remove(&ev.uuid);
                rt.pending_lobby_transfers.write().remove(&ev.uuid);
            });
        }

        // 4. Lobby block & PvP protection (bypassed via `a05777mc.lobby.build`)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let perms = Arc::clone(&ctx.permissions);
            ctx.register_listener(EventPriority::Normal, move |ev: &mut BlockBreakEvent| {
                let cfg = rt.config.read();
                if !cfg.protect_blocks {
                    return;
                }
                if server.player_world(ev.uuid).as_deref() != Some(&cfg.world_name) {
                    return;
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
                let cfg = rt.config.read();
                if !cfg.protect_blocks {
                    return;
                }
                if server.player_world(ev.uuid).as_deref() != Some(&cfg.world_name) {
                    return;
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
                let cfg = rt.config.read();
                if !cfg.disable_pvp {
                    return;
                }
                if server.player_world(ev.uuid).as_deref() == Some(&cfg.world_name) {
                    ev.cancelled = true;
                }
            });
        }

        // 5. Void rescue in lobby world
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener(EventPriority::Normal, move |ev: &mut PlayerMoveEvent| {
                if ev.cancelled {
                    return;
                }
                let spawn = {
                    let cfg = rt.config.read();
                    if ev.to.y >= cfg.void_y {
                        return;
                    }
                    let spawn = cfg.spawn.to_location();
                    if spawn.y < cfg.void_y
                        || server.player_world(ev.uuid).as_deref() != Some(cfg.world_name.as_str())
                    {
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
                        "§e你掉出了主大厅边界，已传送回出生点！",
                        "§eYou fell into the void and were teleported back to spawn!",
                    )),
                );
            });
        }

        // 6. Interactive NPC clicks (reach-validated + per-(player, npc_id) cooldown)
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
                    if server.player_world(ev.uuid).as_deref() != Some(&rt.world_name()) {
                        return;
                    }
                    if let Some((npc_id, action, npc_loc, npc_scale)) =
                        rt.resolve_npc_click_target(ev.target_entity_id, ev.npc_id.as_deref())
                    {
                        ev.cancelled = true;
                        let Some(player) = server.get_player(ev.uuid) else {
                            return;
                        };
                        if !LobbyRuntime::is_within_npc_reach(player.location, npc_loc, npc_scale) {
                            return;
                        }
                        if !rt.try_acquire_npc_click_cooldown(ev.uuid, &npc_id) {
                            return;
                        }
                        rt.execute_action(server.as_ref(), &services, &bungee, ev.uuid, &action);
                    }
                },
            );
        }

        // 7. Hotbar item right-clicks (slot-validated) & lobby container/mutable-block protection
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
                let (lobby_world, protect_blocks) = {
                    let cfg = rt.config.read();
                    (cfg.world_name.clone(), cfg.protect_blocks)
                };
                if server.player_world(ev.uuid).as_deref() != Some(lobby_world.as_str()) {
                    return;
                }
                let can_build =
                    has_lobby_build_permission(server.as_ref(), perms.as_ref(), ev.uuid);
                let held_slot = server.get_player(ev.uuid).map(|p| p.held_slot);

                if let (Some(item), Some(slot)) = (&ev.item, held_slot) {
                    let lang = server.language();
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
                        rt.execute_action(server.as_ref(), &services, &bungee, ev.uuid, "stats");
                        return;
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
                        let block_id = server.get_block_in(&lobby_world, pos).block_id();
                        let is_container = matches!(block_id, 54 | 130 | 146);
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

        // 8. Chest GUI selector & player-inventory/container protection (allow external GUIs like BedWars Quick Buy)
        {
            let rt = Arc::clone(&self.runtime);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            let perms = Arc::clone(&ctx.permissions);
            let bungee = ctx.bungee.clone();
            ctx.register_listener(EventPriority::Normal, move |ev: &mut InventoryClickEvent| {
                if ev.cancelled || server.player_world(ev.uuid).as_deref() != Some(&rt.world_name())
                {
                    return;
                }
                if ev.window_id == 0 {
                    if !has_lobby_build_permission(server.as_ref(), perms.as_ref(), ev.uuid) {
                        ev.cancelled = true;
                    }
                    return;
                }
                if ev.window_id == WINDOW_ID_CHEST || ev.window_id == WINDOW_ID_ENDER_CHEST {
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
                }
            });
        }

        // 9. Scheduled tasks: NPC look tracking (5 ticks), hologram & scoreboard refresh (20 ticks)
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
            });
        }

        // 10. Commands
        ctx.register_command(Arc::new(LobbyCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        ctx.register_command(Arc::new(LobbyHubCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        ctx.register_command(Arc::new(NpcCommand {
            runtime: Arc::clone(&self.runtime),
        }));
        ctx.register_command(Arc::new(SetLobbyCommand {
            runtime: Arc::clone(&self.runtime),
        }));

        info!(
            "a05777mc-lobby enabled: world='{}', npcs={}",
            world_name,
            self.runtime.active_npcs().len()
        );
        Ok(())
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        self.runtime.despawn_all_npcs(ctx.server.as_ref());
        let open: Vec<uuid::Uuid> = self.runtime.open_selectors.write().drain().collect();
        self.runtime.selector_rendered_state.clear();
        self.runtime.last_scoreboard.clear();
        for uuid in open {
            ctx.server.close_window(uuid, GAME_SELECTOR_WINDOW_ID);
        }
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
        write_utf, BungeeApi, CommandDispatchResult, PermissionProvider, PlayerSnapshot,
        PluginManager, ServerHandle, BUNGEECORD_CHANNEL,
    };
    use a05777mc_types::{BlockPos, BlockState, Direction, EntityId, GameMode, ItemStack, Location};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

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
        // 1. All 8 Main Lobby NPCs & Holograms spawned on enable
        // (5 join NPCs * 4 lines + 2 utility * 3 + 8x founder statue * 0 = 26)
        let active_npcs = server.active_npcs();
        assert_eq!(active_npcs.len(), 8);
        assert_eq!(server.active_holograms().len(), 26);

        let (_, statue_spec) = active_npcs
            .iter()
            .find(|(_, s)| s.id == "bw_founder_statue")
            .expect("bw_founder_statue NPC must be spawned");
        assert!(
            (statue_spec.scale - 8.0).abs() <= 1e-4,
            "bw_founder_statue must have scale 8.0, got {}",
            statue_spec.scale
        );
        assert_eq!(
            statue_spec.skin_value.as_deref(),
            Some(npc_skins::SKIN_A05777_VALUE)
        );
        assert_eq!(
            statue_spec.skin_signature.as_deref(),
            Some(npc_skins::SKIN_A05777_SIGNATURE)
        );
        assert!(
            statue_spec.hologram_lines.is_empty(),
            "bw_founder_statue must have empty hologram_lines"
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

        // 2. PlayerJoinEvent -> transferred to bw_lobby, Adventure mode, hotbar equipped, scoreboard set
        let mut join = PlayerJoinEvent {
            uuid: alice,
            username: "Alice".to_string(),
            join_message: None,
        };
        manager.events().fire(&mut join);
        assert_eq!(server.player_world(alice).as_deref(), Some("bw_lobby"));
        assert_eq!(server.gamemode_changes().last().unwrap().1, GameMode::Adventure);
        let compass_item = server.get_player_slot(alice, SLOT_GAME_SELECTOR).unwrap();
        let quick_play_item = server.get_player_slot(alice, SLOT_QUICK_PLAY).unwrap();
        let stats_item = server.get_player_slot(alice, SLOT_STATS).unwrap();
        let vis_item = server.get_player_slot(alice, SLOT_VISIBILITY).unwrap();
        assert_eq!(compass_item.item_id, ITEM_COMPASS);
        assert_eq!(quick_play_item.item_id, ITEM_NETHER_STAR);
        assert_eq!(stats_item.item_id, ITEM_EMERALD);
        assert_eq!(vis_item.damage, 10);
        for (label, stack) in [
            ("game_selector", &compass_item),
            ("quick_play", &quick_play_item),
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

        // 3. Click every one of the 8 Main Lobby NPCs (first verify > 6.5 blocks is blocked)
        if let Some((far_eid, far_spec)) = active_npcs.iter().find(|(_, s)| s.id == "bw_solo") {
            let mut far_interact = PlayerInteractEntityEvent {
                uuid: alice,
                target_entity_id: *far_eid,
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

        for (eid, spec) in &active_npcs {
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
                target_entity_id: *eid,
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
        let sent_msgs = server.sent_messages();
        assert!(sent_msgs
            .iter()
            .any(|(_, c)| c.to_plain_text().contains("胜场排行榜 Top 5")));
        assert!(
            sent_msgs
                .iter()
                .any(|(u, c)| *u == alice && c.to_plain_text().contains("欢迎来到 a05777MC 起床战争大厅")),
            "clicking bw_founder_statue must emit friendly welcome message: {sent_msgs:?}"
        );
        assert!(
            !sent_msgs.iter().any(|(_, c)| {
                let text = c.to_plain_text();
                text.contains("Unknown lobby NPC action") || text.contains("未知的大厅 NPC 动作")
            }),
            "clicking lobby NPCs must never produce an unknown action error: {sent_msgs:?}"
        );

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
        assert_eq!(server.active_holograms().len(), 26);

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

        assert_eq!(server.active_holograms().len(), 26);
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
        snap.world = "bw_lobby".to_string();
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
        manager
            .register_static(Box::new(LobbyPlugin::with_config(LobbyConfig::default())))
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
        assert_eq!(server.player_world(admin).as_deref(), Some("bw_lobby"));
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
        assert_eq!(tracked.len(), 8);
        assert_eq!(
            server_npcs.len(),
            8,
            "concurrent spawn_all_npcs leaked ghost NPCs: {server_npcs:?}"
        );
        assert_eq!(
            server_holos.len(),
            26,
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
        assert_eq!(server.active_npcs().len(), 8);
        assert_eq!(server.active_holograms().len(), 26);
        assert_eq!(rt.active_npcs().len(), 8);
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
            server.active_npcs().values().all(|n| n.world == "bw_lobby"),
            "NPCs must remain in original world after failed /setlobby"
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
        assert_eq!(server.active_npcs().len(), 8);
        assert!(server
            .active_npcs()
            .values()
            .all(|n| n.world == "custom_hub"));

        manager.disable_all();
    }

    #[test]
    fn lobby_hotbar_slot_matching_and_builder_block_interaction_protection() {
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
        snap.world = "bw_lobby".to_string();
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

        // 1. Validate real workspace `config/lobby.en.toml` against `config/lobby.toml`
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
        assert_eq!(en_cfg.npcs.len(), 8, "config/lobby.en.toml must define all 8 NPCs");
        assert_eq!(en_cfg.npcs.len(), zh_cfg.npcs.len());
        assert_eq!(en_cfg.scoreboard_title, "§e§lBED WARS LOBBY");
        assert_eq!(en_cfg.scoreboard_footer, "§etest.rustmc.dev");
        assert!(!has_cjk(&en_cfg.scoreboard_title));
        assert!(!has_cjk(&en_cfg.scoreboard_footer));

        for (en_npc, zh_npc) in en_cfg.npcs.iter().zip(zh_cfg.npcs.iter()) {
            assert_eq!(en_npc.id, zh_npc.id);
            assert_eq!(en_npc.action, zh_npc.action);
            assert_eq!(en_npc.scale, zh_npc.scale);
            assert_eq!(
                (en_npc.x, en_npc.y, en_npc.z, en_npc.yaw, en_npc.pitch),
                (zh_npc.x, zh_npc.y, zh_npc.z, zh_npc.yaw, zh_npc.pitch)
            );
            assert!(!has_cjk(&en_npc.name), "NPC '{}' name has CJK: {}", en_npc.id, en_npc.name);
            for line in &en_npc.hologram_lines {
                assert!(!has_cjk(line), "NPC '{}' hologram has CJK: {line}", en_npc.id);
            }
        }

        // 2. Enable LobbyPlugin on an English MockServerHandle
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::with_language(a05777mc_types::ServerLanguage::En));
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
        rt.apply_lobby_state(server.as_ref(), manager.services(), alice);

        // 3. Verify English TabList
        let (tab_hdr, tab_ftr) = server
            .tablist_header_footer(alice)
            .expect("English lobby TabList header/footer must be sent");
        let hdr = tab_hdr.to_plain_text();
        let ftr = tab_ftr.to_plain_text();
        assert!(hdr.contains("a05777MC"), "TabList header missing brand: {hdr}");
        assert!(hdr.contains("BedWars Lobby"), "TabList header missing BedWars Lobby: {hdr}");
        assert!(!has_cjk(&hdr), "TabList header contains CJK: {hdr}");
        assert!(!has_cjk(&ftr), "TabList footer contains CJK: {ftr}");

        // 4. Verify English Scoreboard (<= 15 lines, footer + credit, zero CJK)
        let (sb_title, sb_lines) = server
            .sidebar_scoreboard(alice)
            .expect("English lobby sidebar scoreboard must be set");
        assert!(sb_title.contains("BED WARS LOBBY"), "sb_title: {sb_title}");
        assert!(sb_lines.len() <= 15, "Lobby scoreboard exceeded 15 lines: {}", sb_lines.len());
        assert_eq!(sb_lines.get(sb_lines.len() - 2).map(String::as_str), Some("§etest.rustmc.dev"));
        assert_eq!(sb_lines.last().map(String::as_str), Some("§7by a05777"));
        assert!(!has_cjk(&sb_title));
        for line in &sb_lines {
            assert!(!has_cjk(line), "English lobby scoreboard line has CJK: {line}");
        }
        let joined_sb = sb_lines.join("\n");
        for expected_label in ["Level:", "Wins:", "Kills:", "Final Kills:", "Beds Broken:", "Online:", "Playing:"] {
            assert!(
                joined_sb.contains(expected_label),
                "English lobby scoreboard missing '{expected_label}':\n{joined_sb}"
            );
        }

        // 5. Verify English hotbar items & visibility toggle & Game Selector GUI
        for slot in [SLOT_GAME_SELECTOR, SLOT_QUICK_PLAY, SLOT_STATS, SLOT_VISIBILITY] {
            let item = server.get_player_slot(alice, slot).expect("hotbar item present");
            let name = item.display_name().unwrap_or_default();
            assert!(!name.is_empty() && !has_cjk(&name), "hotbar slot {slot} name has CJK: {name}");
            for l in item.lore() {
                assert!(!has_cjk(&l), "hotbar slot {slot} lore has CJK: {l}");
            }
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

        server.clear_recorded();
        rt.open_game_selector(server.as_ref(), alice);
        let guis = server.opened_guis();
        let gui = guis.last().expect("Game Selector GUI opened");
        let title = gui.title.to_plain_text();
        assert!(title.contains("BedWars"), "selector title: {title}");
        assert!(!has_cjk(&title), "selector title has CJK: {title}");
        for (_, item) in &gui.items {
            if let Some(name) = item.display_name() {
                assert!(!has_cjk(&name), "selector item name has CJK: {name}");
            }
            for l in item.lore() {
                assert!(!has_cjk(&l), "selector item lore has CJK: {l}");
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

        let expected: [(&str, &str, f32); 8] = [
            ("bw_solo", "IKEv2", 1.0),
            ("bw_doubles", "Kulomi_", 1.0),
            ("bw_quads", "a057", 1.0),
            ("bw_quick_join", "IKEv2", 1.0),
            ("bw_stats", "Kulomi_", 1.0),
            ("bw_shop", "a057", 1.0),
            ("bw_rush", "a05777", 1.0),
            ("bw_founder_statue", "a05777", 8.0),
        ];

        // Verify zero adjacent duplicates along the 6-NPC showcase arc.
        let arc = &expected[..6];
        for pair in arc.windows(2) {
            assert_ne!(
                pair[0].1, pair[1].1,
                "adjacent arc NPCs '{}' and '{}' must not share skin '{}'",
                pair[0].0, pair[1].0, pair[0].1
            );
        }

        let configs = [
            (
                "config/lobby.toml",
                LobbyConfig::load_or_default(&repo_root.join("config/lobby.toml")).unwrap(),
                a05777mc_types::ServerLanguage::Zh,
            ),
            (
                "config/lobby.en.toml",
                LobbyConfig::load_or_default(&repo_root.join("config/lobby.en.toml")).unwrap(),
                a05777mc_types::ServerLanguage::En,
            ),
            (
                "LobbyConfig::default()",
                LobbyConfig::default(),
                a05777mc_types::ServerLanguage::Zh,
            ),
            (
                "LobbyConfig::default_for_language(En)",
                LobbyConfig::default_for_language(a05777mc_types::ServerLanguage::En),
                a05777mc_types::ServerLanguage::En,
            ),
        ];

        for (label, cfg, lang) in configs {
            assert_eq!(cfg.npcs.len(), 8, "{label} must define all 8 NPCs");
            for (npc, (exp_id, exp_skin, exp_scale)) in cfg.npcs.iter().zip(expected.iter()) {
                assert_eq!(npc.id, *exp_id, "{label} NPC id order mismatch");
                assert_eq!(
                    npc.skin_name.as_deref(),
                    Some(*exp_skin),
                    "{label} NPC '{}' must have skin_name = '{}'",
                    npc.id,
                    exp_skin
                );
                assert!(
                    (npc.scale - *exp_scale).abs() <= 1e-4,
                    "{label} NPC '{}' must have scale = {exp_scale}, got {}",
                    npc.id,
                    npc.scale
                );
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
            assert_eq!(active.len(), 8, "{label} must spawn 8 NPCs");
            assert_eq!(
                server.active_holograms().len(),
                26,
                "{label} must keep exact 26 hologram ArmorStands"
            );
            for (exp_id, exp_skin, exp_scale) in expected {
                let (exp_val, exp_sig) = npc_skins::lookup_builtin_npc_skin(exp_skin)
                    .unwrap_or_else(|| panic!("builtin skin '{exp_skin}' missing"));
                let (_, spec) = active
                    .iter()
                    .find(|(_, s)| s.id == exp_id)
                    .unwrap_or_else(|| panic!("{label} missing spawned NPC '{exp_id}'"));
                assert_eq!(
                    spec.skin_value.as_deref(),
                    Some(exp_val),
                    "{label} NPC '{exp_id}' skin_value mismatch for '{exp_skin}'"
                );
                assert_eq!(
                    spec.skin_signature.as_deref(),
                    Some(exp_sig),
                    "{label} NPC '{exp_id}' skin_signature mismatch for '{exp_skin}'"
                );
                assert!(
                    (spec.scale - exp_scale).abs() <= 1e-4,
                    "{label} NPC '{exp_id}' scale mismatch: expected {exp_scale}, got {}",
                    spec.scale
                );
                if exp_id == "bw_founder_statue" {
                    assert!(
                        spec.hologram_lines.is_empty(),
                        "{label} bw_founder_statue must spawn with empty hologram_lines"
                    );
                }
            }
            manager.disable_all();
        }
    }

    #[test]
    fn legacy_lobby_npc_config_resolves_default_skin_and_opt_out_or_override_works() {
        // 1. Legacy TOML without `skin_name` still spawns all 8 NPCs with default Mojang-signed skins
        let mut legacy_cfg = LobbyConfig::default();
        for npc in &mut legacy_cfg.npcs {
            npc.skin_name = None;
            npc.skin_value = None;
            npc.skin_signature = None;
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
        opt_out_cfg.npcs[0].skin_name = Some("none".to_string());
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
    fn founder_statue_scale_reach_look_tracking_and_bilingual_actions() {
        // 1. TOML serialization omits default scale=1.0 and preserves scale=8.0
        let serialized = toml::to_string_pretty(&LobbyConfig::default()).unwrap();
        assert_eq!(
            serialized.matches("scale = ").count(),
            1,
            "only bw_founder_statue (scale = 8.0) should serialize scale field"
        );
        assert!(serialized.contains("scale = 8.0"));

        // 2. Chinese server: extended reach, look-at tracking from scaled eye height, welcome & noop actions
        let dir = tempfile::tempdir().unwrap();
        let server_zh = Arc::new(MockServerHandle::with_language(
            a05777mc_types::ServerLanguage::Zh,
        ));
        let plugin_zh = LobbyPlugin::with_config(LobbyConfig::default());
        let rt_zh = plugin_zh.runtime();
        let mut manager_zh = PluginManager::new();
        manager_zh.register_static(Box::new(plugin_zh)).unwrap();
        manager_zh
            .enable_all(dir.path(), Arc::clone(&server_zh) as Arc<dyn ServerHandle>)
            .unwrap();

        assert_eq!(server_zh.active_npcs().len(), 8);
        assert_eq!(server_zh.active_holograms().len(), 26);

        let (statue_eid, statue_spec) = server_zh
            .active_npcs()
            .into_iter()
            .find(|(_, s)| s.id == "bw_founder_statue")
            .expect("bw_founder_statue must exist");
        assert!((statue_spec.scale - 8.0).abs() <= 1e-4);
        assert_eq!(
            statue_spec.skin_value.as_deref(),
            Some(npc_skins::SKIN_A05777_VALUE)
        );
        assert_eq!(
            statue_spec.skin_signature.as_deref(),
            Some(npc_skins::SKIN_A05777_SIGNATURE)
        );
        assert!(statue_spec.hologram_lines.is_empty());
        assert_eq!(statue_spec.location, Location::new(0.5, 68.0, 66.5, 180.0, 0.0, true));

        let alice = uuid::Uuid::new_v4();
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);

        // Place Alice 18.0 blocks away (outside 6.5 + 7.0 * 1.5 = 17.0 reach) -> click blocked
        let mut snap = PlayerSnapshot::new(
            EntityId(200),
            alice,
            "StatueVisitor",
            Location::new(0.5, 68.0, 48.5, 0.0, 0.0, true),
            addr,
        );
        snap.world = "bw_lobby".to_string();
        server_zh.add_player(snap);

        let mut too_far = PlayerInteractEntityEvent {
            uuid: alice,
            target_entity_id: statue_eid,
            is_attack: false,
            npc_id: Some("bw_founder_statue".to_string()),
            cancelled: false,
        };
        manager_zh.events().fire(&mut too_far);
        assert!(too_far.cancelled);
        assert!(
            server_zh.sent_messages().is_empty(),
            "click beyond scaled reach (17.0 blocks) must NOT trigger statue action"
        );

        // Move Alice to 14.0 blocks away (past 6.5 base reach, within 17.0 scaled reach) -> welcome message!
        server_zh
            .teleport_player(alice, Location::new(0.5, 68.0, 52.5, 0.0, 0.0, true))
            .unwrap();
        let mut courtyard_click = PlayerInteractEntityEvent {
            uuid: alice,
            target_entity_id: statue_eid,
            is_attack: false,
            npc_id: Some("bw_founder_statue".to_string()),
            cancelled: false,
        };
        manager_zh.events().fire(&mut courtyard_click);
        assert!(courtyard_click.cancelled);
        let zh_msgs: Vec<String> = server_zh
            .sent_messages()
            .into_iter()
            .filter(|(u, _)| *u == alice)
            .map(|(_, m)| m.to_plain_text())
            .collect();
        assert_eq!(
            zh_msgs,
            vec!["✦ a05777 — 欢迎来到 a05777MC 起床战争大厅！".to_string()]
        );

        // Verify "" and "none" are clean no-ops and "monument" emits the welcome message
        server_zh.clear_recorded();
        let bungee_zh = BungeeApi::new(Arc::clone(&server_zh) as Arc<dyn ServerHandle>);
        rt_zh.execute_action(server_zh.as_ref(), manager_zh.services(), &bungee_zh, alice, "");
        rt_zh.execute_action(server_zh.as_ref(), manager_zh.services(), &bungee_zh, alice, "none");
        assert!(
            server_zh.sent_messages().is_empty(),
            "empty/none actions must be silent no-ops"
        );
        rt_zh.execute_action(server_zh.as_ref(), manager_zh.services(), &bungee_zh, alice, "monument");
        assert_eq!(
            server_zh.sent_messages().len(),
            1,
            "monument alias must emit friendly welcome message"
        );

        // Verify 8x statue look-at tracks player at 25 blocks away (within 30-block expanded radius)
        // and gazes downward from scaled eye height (68.0 + 1.62 * 8.0 = 80.96 -> player eye 66.62)
        server_zh
            .teleport_player(alice, Location::new(0.5, 65.0, 41.5, 0.0, 0.0, true))
            .unwrap();
        rt_zh.update_npc_looks(server_zh.as_ref());
        let updated_statue = server_zh.active_npcs()[&statue_eid].clone();
        assert!(
            updated_statue.location.pitch > 25.0 && updated_statue.location.pitch < 35.0,
            "8x statue gazing down at bridge player 25 blocks away should have ~30° downward pitch, got {}",
            updated_statue.location.pitch
        );
        assert!(
            (updated_statue.location.yaw.abs() - 180.0).abs() < 1.0,
            "8x statue should face north (~±180°) toward player at z=41.5, got {}",
            updated_statue.location.yaw
        );

        manager_zh.disable_all();

        // 3. English server: clicking bw_founder_statue emits zero-CJK English welcome message
        let server_en = Arc::new(MockServerHandle::with_language(
            a05777mc_types::ServerLanguage::En,
        ));
        let plugin_en = LobbyPlugin::with_config(LobbyConfig::default_for_language(
            a05777mc_types::ServerLanguage::En,
        ));
        let mut manager_en = PluginManager::new();
        manager_en.register_static(Box::new(plugin_en)).unwrap();
        manager_en
            .enable_all(dir.path(), Arc::clone(&server_en) as Arc<dyn ServerHandle>)
            .unwrap();

        let (en_statue_eid, _) = server_en
            .active_npcs()
            .into_iter()
            .find(|(_, s)| s.id == "bw_founder_statue")
            .expect("English bw_founder_statue must exist");
        let bob = uuid::Uuid::new_v4();
        let mut bob_snap = PlayerSnapshot::new(
            EntityId(201),
            bob,
            "EnglishVisitor",
            Location::new(0.5, 68.0, 56.5, 0.0, 0.0, true),
            addr,
        );
        bob_snap.world = "bw_lobby".to_string();
        server_en.add_player(bob_snap);

        let mut en_click = PlayerInteractEntityEvent {
            uuid: bob,
            target_entity_id: en_statue_eid,
            is_attack: false,
            npc_id: Some("bw_founder_statue".to_string()),
            cancelled: false,
        };
        manager_en.events().fire(&mut en_click);
        assert!(en_click.cancelled);
        let en_msgs: Vec<String> = server_en
            .sent_messages()
            .into_iter()
            .filter(|(u, _)| *u == bob)
            .map(|(_, m)| m.to_plain_text())
            .collect();
        assert_eq!(
            en_msgs,
            vec!["✦ a05777 — Welcome to the a05777MC BedWars Lobby!".to_string()]
        );
        assert!(en_msgs
            .iter()
            .all(|m| !m.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))));

        manager_en.disable_all();
    }
}
