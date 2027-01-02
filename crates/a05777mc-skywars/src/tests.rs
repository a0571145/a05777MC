//! Comprehensive unit & integration test suite for `a05777mc-skywars`.

use crate::*;
use a05777mc_bedwars_api::{
    ArenaConfig, ArenaId, ArenaSnapshot, BedwarsApi, BedwarsMode, BedwarsPlayerJoinArenaEvent,
    BedwarsPlayerStats, CosmeticHook, CustomTrapHandler, LeaderboardEntry, PartyHook,
    PlaceholderProvider, ScoreboardProvider, ShopCategoryProvider, ShopItemDef, SpecialItemHandler,
    StatsStorageBackend, TeamColor, TeamUpgradeHandler,
};
use a05777mc_plugin::testing::MockServerHandle;
use a05777mc_plugin::{
    AuthApi, BlockBreakEvent, BlockPlaceEvent, BungeeApi, CommandContext, CommandHandler,
    CommandRegistry, CommandSender, DamageCause, DefaultPermissionManager, DuelsApi, EventBus,
    InventoryClickEvent, LobbyApi, LobbyKind, PartySnapshot, PermissionProvider, PlayerChatEvent,
    PlayerCommandPreprocessEvent, PlayerDamageEvent, PlayerDeathEvent, PlayerDropItemEvent,
    PlayerInteractEvent, PlayerMoveEvent, PlayerQuitEvent, PlayerRespawnEvent, PlayerSnapshot,
    PlayerWorldChangeEvent, Plugin, PluginContext, PluginMetadata, ReplayApi, ReplayMatchKind,
    ReplayParticipantSeed, ServerHandle, ServiceRegistry, SkywarsApi, SocialApi, TaskScheduler,
};
use a05777mc_types::{
    BlockPos, BlockState, ChatComponent, Direction, EntityId, GameMode, ItemStack, Location,
    ServerConfig, ServerLanguage, Slot,
};
use a05777mc_world::skywars_maps::{skywars_map_metadata, SKYWARS_MAP_IDS};
use parking_lot::Mutex;
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::Path;
use std::sync::Arc;
use tempfile::TempDir;
use uuid::Uuid;

// ---- Mock Cross-DSO Services ----

struct MockAuth {
    authed: Mutex<HashSet<Uuid>>,
}
impl MockAuth {
    fn new(authed: impl IntoIterator<Item = Uuid>) -> Self {
        Self {
            authed: Mutex::new(authed.into_iter().collect()),
        }
    }
}
impl AuthApi for MockAuth {
    fn is_authenticated(&self, uuid: Uuid) -> bool {
        self.authed.lock().contains(&uuid)
    }
    fn is_locked(&self, uuid: Uuid) -> bool {
        !self.is_authenticated(uuid)
    }
    fn is_registered(&self, _username: &str) -> bool {
        true
    }
}

struct MockLobby {
    sent: Mutex<Vec<(Uuid, LobbyKind)>>,
}
impl MockLobby {
    fn new() -> Self {
        Self {
            sent: Mutex::new(Vec::new()),
        }
    }
}
impl LobbyApi for MockLobby {
    fn main_lobby_world(&self) -> String {
        "bw_lobby".to_string()
    }
    fn bedwars_lobby_world(&self) -> Option<String> {
        Some("bedwars_lobby".to_string())
    }
    fn duels_lobby_world(&self) -> Option<String> {
        Some("duels_lobby".to_string())
    }
    fn skywars_lobby_world(&self) -> Option<String> {
        Some("skywars_lobby".to_string())
    }
    fn is_lobby_world(&self, world: &str) -> bool {
        self.lobby_kind_of(world).is_some()
    }
    fn lobby_kind_of(&self, world: &str) -> Option<LobbyKind> {
        match world {
            "bw_lobby" => Some(LobbyKind::Main),
            "bedwars_lobby" => Some(LobbyKind::BedWars),
            "duels_lobby" => Some(LobbyKind::Duels),
            "skywars_lobby" => Some(LobbyKind::SkyWars),
            _ => None,
        }
    }
    fn send_to_lobby(&self, server: &dyn ServerHandle, uuid: Uuid, kind: LobbyKind) -> bool {
        self.sent.lock().push((uuid, kind));
        let dest = match kind {
            LobbyKind::SkyWars => "skywars_lobby",
            LobbyKind::Duels => "duels_lobby",
            LobbyKind::BedWars => "bedwars_lobby",
            LobbyKind::Main => "bw_lobby",
        };
        server.transfer_player_world(uuid, dest, Location::new(0.5, 65.0, 0.5, 180.0, 0.0, true));
        true
    }
}

type StartedRecording = (ReplayMatchKind, String, String, String, usize);
type RecordedCustomEvent = (String, String, Option<Uuid>, Option<Uuid>, String);
type HookFn = Box<dyn Fn(&str) + Send>;

#[derive(Default)]
struct MockReplay {
    started: Mutex<Vec<StartedRecording>>,
    blocks: Mutex<Vec<(String, BlockPos, BlockState, BlockState)>>,
    custom_events: Mutex<Vec<RecordedCustomEvent>>,
    finished: Mutex<Vec<(String, String)>>,
    aborted: Mutex<Vec<String>>,
    on_abort: Mutex<Option<HookFn>>,
    watching: Mutex<HashSet<Uuid>>,
}
impl ReplayApi for MockReplay {
    fn start_recording(
        &self,
        kind: ReplayMatchKind,
        mode: &str,
        arena_world: &str,
        _template_dir: &str,
        map_name: &str,
        participants: Vec<ReplayParticipantSeed>,
    ) -> Option<String> {
        self.started.lock().push((
            kind,
            mode.to_string(),
            arena_world.to_string(),
            map_name.to_string(),
            participants.len(),
        ));
        Some(format!("rec:{arena_world}"))
    }
    fn record_block_change(
        &self,
        arena_world: &str,
        pos: BlockPos,
        old_state: BlockState,
        new_state: BlockState,
    ) {
        self.blocks
            .lock()
            .push((arena_world.to_string(), pos, old_state, new_state));
    }
    fn record_custom_event(
        &self,
        arena_world: &str,
        kind: &str,
        actor: Option<Uuid>,
        target: Option<Uuid>,
        detail: &str,
    ) {
        self.custom_events.lock().push((
            arena_world.to_string(),
            kind.to_string(),
            actor,
            target,
            detail.to_string(),
        ));
    }
    fn finish_recording(&self, arena_world: &str, winner_summary: &str) -> Option<String> {
        self.finished
            .lock()
            .push((arena_world.to_string(), winner_summary.to_string()));
        Some(format!("rec:{arena_world}"))
    }
    fn abort_recording(&self, arena_world: &str) {
        self.aborted.lock().push(arena_world.to_string());
        if let Some(cb) = self.on_abort.lock().as_ref() {
            cb(arena_world);
        }
    }
    fn lock_replay(&self, _replay_id: &str, _reason: &str) -> bool {
        true
    }
    fn active_replay_for_player(&self, _uuid: Uuid) -> Option<String> {
        None
    }
    fn latest_replay_for_player(&self, _uuid: Uuid) -> Option<String> {
        None
    }
    fn is_watching_replay(&self, uuid: Uuid) -> bool {
        self.watching.lock().contains(&uuid)
    }
}

struct MockDuels {
    busy: Mutex<HashSet<Uuid>>,
}
impl DuelsApi for MockDuels {
    fn is_in_duel_or_queue(&self, uuid: Uuid) -> bool {
        self.busy.lock().contains(&uuid)
    }
    fn is_in_active_duel(&self, uuid: Uuid) -> bool {
        self.busy.lock().contains(&uuid)
    }
    fn player_match_world(&self, _uuid: Uuid) -> Option<String> {
        None
    }
    fn live_counts(&self) -> (usize, usize) {
        (0, 0)
    }
    fn mode_live_counts(&self, _mode_key: &str) -> (usize, usize) {
        (0, 0)
    }
    fn open_mode_selector(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
        false
    }
    fn open_kit_editor(&self, _server: &dyn ServerHandle, _uuid: Uuid, _mode: Option<&str>) -> bool {
        false
    }
    fn enqueue_mode_default(
        &self,
        _server: &dyn ServerHandle,
        _services: &ServiceRegistry,
        _uuid: Uuid,
        _mode: &str,
    ) -> bool {
        false
    }
    fn start_party_duel(
        &self,
        _server: &dyn ServerHandle,
        _services: &ServiceRegistry,
        _leader: Uuid,
        _a: Vec<Uuid>,
        _b: Vec<Uuid>,
        _mode: &str,
    ) -> Result<(), String> {
        Err("mock".into())
    }
    fn player_wins_and_streak(&self, _uuid: Uuid) -> (u32, u32) {
        (0, 0)
    }
}

struct MockBedwars {
    in_arena: Mutex<HashSet<Uuid>>,
}
impl BedwarsApi for MockBedwars {
    fn join_arena(&self, _p: Uuid, _id: &str) -> anyhow::Result<()> { Ok(()) }
    fn join_mode(&self, _p: Uuid, _m: BedwarsMode) -> anyhow::Result<ArenaId> { Ok("a".into()) }
    fn quick_join(&self, _p: Uuid) -> anyhow::Result<ArenaId> { Ok("a".into()) }
    fn leave_arena(&self, _p: Uuid) -> anyhow::Result<()> { Ok(()) }
    fn rejoin_arena(&self, _p: Uuid) -> anyhow::Result<ArenaId> { Ok("a".into()) }
    fn spectate_arena(&self, _p: Uuid, _id: &str) -> anyhow::Result<()> { Ok(()) }
    fn force_start(&self, _id: &str) -> anyhow::Result<()> { Ok(()) }
    fn force_stop(&self, _id: &str) -> anyhow::Result<()> { Ok(()) }
    fn arenas(&self) -> Vec<ArenaSnapshot> { Vec::new() }
    fn get_arena(&self, _id: &str) -> Option<ArenaSnapshot> { None }
    fn online_in_mode(&self, _m: BedwarsMode) -> usize { 0 }
    fn total_playing(&self) -> usize { 0 }
    fn player_arena(&self, uuid: Uuid) -> Option<ArenaId> {
        self.in_arena.lock().contains(&uuid).then(|| "bw_1".into())
    }
    fn player_team(&self, _p: Uuid) -> Option<TeamColor> { None }
    fn get_stats(&self, _p: Uuid) -> Option<BedwarsPlayerStats> { None }
    fn top_leaderboard(&self, _m: a05777mc_bedwars_api::LeaderboardMetric, _l: usize) -> Vec<LeaderboardEntry> { Vec::new() }
    fn open_item_shop(&self, _p: Uuid) -> anyhow::Result<()> { Ok(()) }
    fn open_upgrades_shop(&self, _p: Uuid) -> anyhow::Result<()> { Ok(()) }
    fn open_quick_buy_editor(&self, _p: Uuid) -> anyhow::Result<()> { Ok(()) }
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
    fn register_arena(&self, _config: ArenaConfig) -> anyhow::Result<()> { Ok(()) }
    fn reload_arenas(&self) -> anyhow::Result<usize> { Ok(0) }
}

struct MockSocial {
    parties: Mutex<Vec<PartySnapshot>>,
}
impl MockSocial {
    fn with_party(leader: Uuid, members: Vec<Uuid>) -> Self {
        Self {
            parties: Mutex::new(vec![PartySnapshot {
                id: 1,
                leader,
                members,
            }]),
        }
    }
}
impl SocialApi for MockSocial {
    fn are_friends(&self, _a: Uuid, _b: Uuid) -> bool {
        false
    }
    fn friends_of(&self, _uuid: Uuid) -> Vec<Uuid> {
        Vec::new()
    }
    fn online_friends_count(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> usize {
        0
    }
    fn party_of(&self, uuid: Uuid) -> Option<PartySnapshot> {
        self.parties
            .lock()
            .iter()
            .find(|p| p.members.contains(&uuid))
            .cloned()
    }
    fn party_leader(&self, uuid: Uuid) -> Option<Uuid> {
        self.party_of(uuid).map(|p| p.leader)
    }
    fn party_members_or_self(&self, uuid: Uuid) -> Vec<Uuid> {
        self.party_of(uuid)
            .map(|p| p.members)
            .unwrap_or_else(|| vec![uuid])
    }
}

/// Thin delegating [`ServerHandle`] wrapper used by regression tests to simulate
/// `transfer_player_world` failures, mid-loop player disconnects, race hooks, and exact
/// call-order checks.
struct InterceptServer {
    inner: Arc<MockServerHandle>,
    fail_transfers: Mutex<HashSet<Uuid>>,
    drop_player_on_get_call: Mutex<Option<(Uuid, usize)>>,
    call_log: Mutex<Vec<String>>,
    on_event_hook: Mutex<Option<HookFn>>,
    simulate_cursor_return_on_close: Mutex<bool>,
}

impl InterceptServer {
    fn new(inner: Arc<MockServerHandle>) -> Self {
        Self {
            inner,
            fail_transfers: Mutex::new(HashSet::new()),
            drop_player_on_get_call: Mutex::new(None),
            call_log: Mutex::new(Vec::new()),
            on_event_hook: Mutex::new(None),
            simulate_cursor_return_on_close: Mutex::new(false),
        }
    }

    fn enable_cursor_return_on_close(&self) {
        *self.simulate_cursor_return_on_close.lock() = true;
    }

    fn set_hook<F: Fn(&str) + Send + 'static>(&self, f: F) {
        *self.on_event_hook.lock() = Some(Box::new(f));
    }

    fn fire_hook(&self, tag: &str) {
        let cb = self.on_event_hook.lock().take();
        if let Some(f) = cb {
            f(tag);
            // Put hook back unless replaced during callback
            let mut slot = self.on_event_hook.lock();
            if slot.is_none() {
                *slot = Some(f);
            }
        }
    }

    fn fail_transfer_for(&self, uuid: Uuid) {
        self.fail_transfers.lock().insert(uuid);
    }

    fn drop_player_after_n_gets(&self, uuid: Uuid, remaining_hits: usize) {
        *self.drop_player_on_get_call.lock() = Some((uuid, remaining_hits));
    }

    fn take_call_log(&self) -> Vec<String> {
        std::mem::take(&mut *self.call_log.lock())
    }
}

impl ServerHandle for InterceptServer {
    fn server_version(&self) -> &str {
        self.inner.server_version()
    }
    fn config(&self) -> ServerConfig {
        self.inner.config()
    }
    fn online_players(&self) -> Vec<PlayerSnapshot> {
        self.inner.online_players()
    }
    fn get_player(&self, uuid: Uuid) -> Option<PlayerSnapshot> {
        let mut drop_guard = self.drop_player_on_get_call.lock();
        if let Some((target, remaining)) = drop_guard.as_mut() {
            if *target == uuid {
                if *remaining == 0 {
                    *drop_guard = None;
                    drop(drop_guard);
                    self.inner.remove_player(uuid);
                    return None;
                }
                *remaining -= 1;
            }
        }
        drop(drop_guard);
        self.inner.get_player(uuid)
    }
    fn get_player_by_name(&self, name: &str) -> Option<PlayerSnapshot> {
        self.inner.get_player_by_name(name)
    }
    fn send_message(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
        self.inner.send_message(uuid, message)
    }
    fn send_action_bar(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
        self.inner.send_action_bar(uuid, message)
    }
    fn send_title(
        &self,
        uuid: Uuid,
        title: Option<ChatComponent>,
        subtitle: Option<ChatComponent>,
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    ) -> anyhow::Result<()> {
        self.inner
            .send_title(uuid, title, subtitle, fade_in, stay, fade_out)
    }
    fn broadcast(&self, message: ChatComponent) {
        self.inner.broadcast(message);
    }
    fn kick_player(&self, uuid: Uuid, reason: ChatComponent) -> anyhow::Result<()> {
        self.inner.kick_player(uuid, reason)
    }
    fn teleport_player(&self, uuid: Uuid, location: Location) -> anyhow::Result<()> {
        self.inner.teleport_player(uuid, location)
    }
    fn set_gamemode(&self, uuid: Uuid, gamemode: GameMode) -> anyhow::Result<()> {
        self.inner.set_gamemode(uuid, gamemode)
    }
    fn send_plugin_message(&self, uuid: Uuid, channel: &str, data: &[u8]) -> anyhow::Result<()> {
        self.inner.send_plugin_message(uuid, channel, data)
    }
    fn get_block(&self, pos: BlockPos) -> anyhow::Result<BlockState> {
        self.inner.get_block(pos)
    }
    fn set_block(&self, pos: BlockPos, state: BlockState) -> anyhow::Result<()> {
        self.inner.set_block(pos, state)
    }
    fn world_time(&self) -> i64 {
        self.inner.world_time()
    }
    fn set_world_time(&self, time: i64) {
        self.inner.set_world_time(time);
    }
    fn tps(&self) -> f64 {
        self.inner.tps()
    }
    fn save_world(&self) -> anyhow::Result<()> {
        self.inner.save_world()
    }
    fn request_shutdown(&self) {
        self.inner.request_shutdown();
    }
    fn loaded_plugins(&self) -> Vec<PluginMetadata> {
        self.inner.loaded_plugins()
    }
    fn send_console_message(&self, message: ChatComponent) {
        self.inner.send_console_message(message);
    }
    fn world_names(&self) -> Vec<String> {
        self.inner.world_names()
    }
    fn player_world(&self, uuid: Uuid) -> Option<String> {
        self.inner.player_world(uuid)
    }
    fn load_world(&self, name: &str, dir: &Path, generator: &str) -> anyhow::Result<()> {
        self.inner.load_world(name, dir, generator)
    }
    fn load_world_readonly(&self, name: &str, dir: &Path, generator: &str) -> anyhow::Result<()> {
        self.inner.load_world_readonly(name, dir, generator)
    }
    fn unload_world(&self, name: &str) -> bool {
        self.inner.unload_world(name)
    }
    fn transfer_player_world(&self, uuid: Uuid, world: &str, location: Location) -> bool {
        let tag = format!("transfer_player_world:{uuid}:{world}");
        self.call_log.lock().push(tag.clone());
        self.fire_hook(&tag);
        if self.fail_transfers.lock().contains(&uuid) {
            return false;
        }
        self.inner.transfer_player_world(uuid, world, location)
    }
    fn get_block_in(&self, world: &str, pos: BlockPos) -> BlockState {
        self.inner.get_block_in(world, pos)
    }
    fn set_block_in(&self, world: &str, pos: BlockPos, state: BlockState) -> bool {
        self.inner.set_block_in(world, pos, state)
    }
    fn set_blocks_batch(&self, world: &str, blocks: &[(BlockPos, BlockState)]) -> usize {
        let tag = format!("set_blocks_batch:{world}:{}", blocks.len());
        self.call_log.lock().push(tag.clone());
        self.fire_hook(&tag);
        self.inner.set_blocks_batch(world, blocks)
    }
    fn set_player_slot(&self, uuid: Uuid, slot: usize, item: Slot) -> bool {
        self.inner.set_player_slot(uuid, slot, item)
    }
    fn get_player_slot(&self, uuid: Uuid, slot: usize) -> Slot {
        self.inner.get_player_slot(uuid, slot)
    }
    fn get_player_inventory(&self, uuid: Uuid) -> Vec<Slot> {
        self.inner.get_player_inventory(uuid)
    }
    fn consume_one_from_slot_if(
        &self,
        uuid: Uuid,
        slot: usize,
        expected_item_id: i16,
        expected_damage: Option<i16>,
    ) -> Option<ItemStack> {
        self.inner
            .consume_one_from_slot_if(uuid, slot, expected_item_id, expected_damage)
    }
    fn clear_inventory(&self, uuid: Uuid) {
        self.call_log.lock().push(format!("clear_inventory:{uuid}"));
        if *self.simulate_cursor_return_on_close.lock() {
            // Preserve any cursor item across `clear_inventory` so the test exercises the exact
            // worst-case path where `close_window` executes `return_cursor_item` into slot 9
            // (requiring the first `clear_inventory` to prevent overflow drop AND the second
            // `clear_inventory` to wipe slot 9 afterward).
            let cursor = self.inner.get_player_cursor_item(uuid);
            self.inner.clear_inventory(uuid);
            if cursor.is_some() {
                self.inner.set_player_cursor_item(uuid, cursor);
            }
        } else {
            self.inner.clear_inventory(uuid);
        }
    }
    fn give_item(&self, uuid: Uuid, item: ItemStack) -> bool {
        self.inner.give_item(uuid, item)
    }
    fn get_player_cursor_item(&self, uuid: Uuid) -> Option<ItemStack> {
        self.inner.get_player_cursor_item(uuid)
    }
    fn set_held_slot(&self, uuid: Uuid, slot: u8) {
        self.inner.set_held_slot(uuid, slot);
    }
    fn close_window(&self, uuid: Uuid, window_id: u8) {
        self.call_log
            .lock()
            .push(format!("close_window:{uuid}:{window_id}"));
        if *self.simulate_cursor_return_on_close.lock() {
            if let Some(cursor) = self.inner.get_player_cursor_item(uuid) {
                self.inner.set_player_cursor_item(uuid, None);
                if !cursor.is_empty() {
                    let inv = self.inner.get_player_inventory(uuid);
                    let empty_slot = (9..45).find(|&idx| inv.get(idx).and_then(|s| s.as_ref()).is_none());
                    if let Some(slot_idx) = empty_slot {
                        self.inner.set_player_slot(uuid, slot_idx, Some(cursor));
                    } else if let Some(snap) = self.inner.get_player(uuid) {
                        self.inner.spawn_dropped_item(&snap.world, snap.location, cursor);
                    }
                }
            }
        }
        self.inner.close_window(uuid, window_id);
    }
    fn set_health(&self, uuid: Uuid, health: f32, food: i32) {
        self.inner.set_health(uuid, health, food);
    }
    fn set_food_saturation(&self, uuid: Uuid, saturation: f32) {
        self.inner.set_food_saturation(uuid, saturation);
    }
    fn set_hunger_drain(&self, uuid: Uuid, enabled: bool) {
        self.inner.set_hunger_drain(uuid, enabled);
    }
    fn set_player_flight(&self, uuid: Uuid, allow: bool, flying: bool) {
        self.inner.set_player_flight(uuid, allow, flying);
    }
    fn set_invisible(&self, uuid: Uuid, invisible: bool) {
        self.inner.set_invisible(uuid, invisible);
    }
    fn set_player_hidden(&self, viewer: Uuid, target: Uuid, hidden: bool) -> bool {
        self.inner.set_player_hidden(viewer, target, hidden)
    }
    fn set_fire_ticks(&self, uuid: Uuid, ticks: i32) {
        self.inner.set_fire_ticks(uuid, ticks);
    }
    fn clear_potion_effects(&self, uuid: Uuid) {
        self.inner.clear_potion_effects(uuid);
    }
    fn set_experience(&self, uuid: Uuid, bar: f32, level: i32, total: i32) {
        self.inner.set_experience(uuid, bar, level, total);
    }
    fn add_experience(&self, uuid: Uuid, points: i32) {
        self.inner.add_experience(uuid, points);
    }
    fn play_sound(&self, uuid: Uuid, sound: &str, location: Location, volume: f32, pitch: f32) {
        self.inner.play_sound(uuid, sound, location, volume, pitch);
    }
    fn set_sidebar_scoreboard(&self, uuid: Uuid, title: &str, lines: &[String]) {
        self.inner.set_sidebar_scoreboard(uuid, title, lines);
    }
    fn clear_sidebar_scoreboard(&self, uuid: Uuid) {
        self.inner.clear_sidebar_scoreboard(uuid);
    }
    fn clear_world_containers(&self, world: &str) {
        let tag = format!("clear_world_containers:{world}");
        self.call_log.lock().push(tag.clone());
        self.fire_hook(&tag);
        self.inner.clear_world_containers(world);
    }
    fn set_world_chest_contents(&self, world: &str, pos: BlockPos, items: Vec<Slot>) {
        self.inner.set_world_chest_contents(world, pos, items);
    }
    fn take_world_chest_contents(&self, world: &str, pos: BlockPos) -> Vec<Slot> {
        self.inner.take_world_chest_contents(world, pos)
    }
    fn spawn_dropped_item(&self, world: &str, location: Location, item: ItemStack) -> EntityId {
        self.inner.spawn_dropped_item(world, location, item)
    }
    fn despawn_dropped_items_in_world(&self, world: &str) {
        let tag = format!("despawn_dropped_items_in_world:{world}");
        self.call_log.lock().push(tag.clone());
        self.fire_hook(&tag);
        self.inner.despawn_dropped_items_in_world(world);
    }
    fn despawn_world_arrows(&self, world: &str) {
        let tag = format!("despawn_world_arrows:{world}");
        self.call_log.lock().push(tag.clone());
        self.fire_hook(&tag);
        self.inner.despawn_world_arrows(world);
    }
    fn spawn_object(
        &self,
        world: &str,
        kind: i8,
        location: Location,
        velocity: (f64, f64, f64),
        data: i32,
    ) -> EntityId {
        let id = self
            .inner
            .spawn_object(world, kind, location, velocity, data);
        let tag = format!("spawn_object:{world}:{kind}:{}", id.0);
        self.call_log.lock().push(tag.clone());
        self.fire_hook(&tag);
        id
    }
    fn despawn_entity(&self, world: &str, entity_id: EntityId) {
        let tag = format!("despawn_entity:{world}:{}", entity_id.0);
        self.call_log.lock().push(tag.clone());
        self.fire_hook(&tag);
        self.inner.despawn_entity(world, entity_id);
    }
    fn anticheat_exempt_ticks(&self, uuid: Uuid, ticks: u32) {
        self.inner.anticheat_exempt_ticks(uuid, ticks);
    }
    fn anticheat_movement_exempt_ticks(&self, uuid: Uuid, ticks: u32) {
        self.call_log
            .lock()
            .push(format!("ac_movement_exempt:{uuid}:{ticks}"));
        self.inner.anticheat_movement_exempt_ticks(uuid, ticks);
    }
}

// ---- Test Harness ----

struct Harness {
    _dir: TempDir,
    server: Arc<MockServerHandle>,
    events: Arc<EventBus>,
    _commands: Arc<CommandRegistry>,
    scheduler: Arc<TaskScheduler>,
    permissions: Arc<DefaultPermissionManager>,
    services: Arc<ServiceRegistry>,
    plugin: SkywarsPlugin,
    runtime: Arc<SkywarsRuntime>,
    tick: std::sync::atomic::AtomicU64,
}

impl Harness {
    fn new(lang: ServerLanguage) -> Self {
        let dir = TempDir::new().expect("tempdir");
        let server = Arc::new(MockServerHandle::with_language(lang));
        let events = Arc::new(EventBus::new());
        server.attach_event_bus(Arc::clone(&events));
        let _ = server.load_world("skywars_lobby", dir.path(), "empty");
        let _ = server.load_world("bw_lobby", dir.path(), "empty");

        let commands = Arc::new(CommandRegistry::new());
        let scheduler = Arc::new(TaskScheduler::new());
        let permissions = Arc::new(DefaultPermissionManager::new());
        let services = Arc::new(ServiceRegistry::new());

        let mut cfg = SkywarsConfig::default_for_language(lang);
        cfg.warm_instances_per_map = 0; // allocate lazily in mock tests
        let plugin = SkywarsPlugin::with_config(cfg, dir.path().join("skywars.json"));
        let runtime = plugin.runtime();

        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
        let ctx = PluginContext {
            plugin_id: plugin.metadata().id,
            data_dir: dir.path().to_path_buf(),
            server: Arc::clone(&server_dyn),
            events: Arc::clone(&events),
            commands: Arc::clone(&commands),
            scheduler: Arc::clone(&scheduler),
            permissions: Arc::clone(&permissions) as Arc<dyn PermissionProvider>,
            bungee: BungeeApi::new(Arc::clone(&server_dyn)),
            services: Arc::clone(&services),
        };
        plugin.on_enable(&ctx).expect("enable SkywarsPlugin");

        Self {
            _dir: dir,
            server,
            events,
            _commands: commands,
            scheduler,
            permissions,
            services,
            plugin,
            runtime,
            tick: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn add_player(&self, name: &str, entity_id: i32) -> Uuid {
        let uuid = Uuid::new_v4();
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
        let mut snap = PlayerSnapshot::new(
            EntityId(entity_id),
            uuid,
            name,
            Location::new(0.5, 65.0, 0.5, 180.0, 0.0, true),
            addr,
        );
        snap.world = "skywars_lobby".to_string();
        self.server.add_player(snap);
        uuid
    }

    fn tick_n(&self, n: usize) {
        for _ in 0..n {
            let t = self.tick.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            self.scheduler.tick(t, self.server.as_ref());
        }
    }

    fn run_cmd(&self, sender: CommandSender, args: &[&str]) {
        let cmd = SkywarsCommand {
            runtime: Arc::clone(&self.runtime),
        };
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&self.server) as Arc<dyn ServerHandle>;
        let ctx = CommandContext {
            sender,
            label: "sw".to_string(),
            args: args.iter().map(|s| (*s).to_string()).collect(),
            server: Arc::clone(&server_dyn),
            bungee: BungeeApi::new(server_dyn),
            permissions: Arc::clone(&self.permissions) as Arc<dyn PermissionProvider>,
            services: Arc::clone(&self.services),
        };
        cmd.execute(&ctx).expect("command execution");
    }

    fn drops_in_world(&self, world: &str) -> Vec<a05777mc_plugin::testing::RecordedDrop> {
        self.server
            .active_drops()
            .into_values()
            .filter(|d| d.world == world)
            .collect()
    }

    fn messages_for(&self, uuid: Uuid) -> Vec<String> {
        self.server
            .sent_messages()
            .into_iter()
            .filter_map(|(u, m)| (u == uuid).then(|| m.to_plain_text()))
            .collect()
    }

    fn seed_arena_chests(&self, world: &str, tpl: &SkywarsArenaTemplate) {
        let chest_state = BlockState::new(BLOCK_CHEST, 2);
        let mut edits = Vec::new();
        for pos in tpl.island_chest_positions() {
            edits.push((pos, chest_state));
        }
        for pos in tpl.mid_chest_positions() {
            edits.push((pos, chest_state));
        }
        self.server.set_blocks_batch(world, &edits);
    }
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x3000..=0x303F
                | 0x3400..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xF900..=0xFAFF
                | 0xFF00..=0xFFEF
        )
    })
}

fn assert_no_forbidden_terms(text: &str, context: &str) {
    let lower = text.to_ascii_lowercase();
    // Construct forbidden tokens via concat so static greps don't false-positive on test code.
    let forbidden_ascii = [
        concat!("e", "l", "o"),
        concat!("match", "making"),
        concat!("m", "m", "r"),
        concat!("ran", "ked"),
    ];
    let forbidden_zh = [
        concat!("匹", "配"),
        concat!("段", "位"),
        concat!("排", "位"),
    ];
    for term in forbidden_ascii {
        // Avoid false-matching substrings like "below"/"reload" for the 3-letter token.
        if term.len() == 3 {
            for word in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
                assert_ne!(word, term, "forbidden token '{term}' found in {context}: {text}");
            }
        } else {
            assert!(
                !lower.contains(term),
                "forbidden token '{term}' found in {context}: {text}"
            );
        }
    }
    for term in forbidden_zh {
        assert!(
            !text.contains(term),
            "forbidden token '{term}' found in {context}: {text}"
        );
    }
}

// ================================================================================================
// 1. Metadata, Config Exact Coordinates, Disjoint Window IDs, Bilingual / Zero-CJK / Red-Line Tests
// ================================================================================================

#[test]
fn canonical_plugin_metadata_and_disjoint_window_ids() {
    let plugin = SkywarsPlugin::new();
    let meta = plugin.metadata();
    assert_eq!(meta.id, "a05777mc-skywars");
    assert_eq!(meta.name, "SkyWars");
    assert_eq!(
        meta.description,
        "Solo SkyWars (Normal & Insane) with 8 free kits, 6 classic perks, tiered chest refills, glass cages, spectator tools, and replays"
    );

    assert_eq!(SKYWARS_SELECTOR_WINDOW_ID, 90);
    assert_eq!(SKYWARS_KIT_WINDOW_ID, 91);
    assert_eq!(SKYWARS_PERK_WINDOW_ID, 92);
    assert_eq!(SKYWARS_SPECTATOR_TP_WINDOW_ID, 93);
}

#[test]
fn toml_configs_and_defaults_match_world_skywars_maps_metadata_100_percent() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");
    let zh_path = repo_root.join(DEFAULT_CONFIG_PATH);
    let en_path = repo_root.join(DEFAULT_CONFIG_EN_PATH);

    let zh_raw = std::fs::read_to_string(&zh_path).expect("read config/skywars.toml");
    let en_raw = std::fs::read_to_string(&en_path).expect("read config/skywars.en.toml");
    assert!(
        !contains_cjk(&en_raw),
        "config/skywars.en.toml must contain ZERO CJK characters"
    );
    assert_no_forbidden_terms(&zh_raw, "config/skywars.toml");
    assert_no_forbidden_terms(&en_raw, "config/skywars.en.toml");

    assert!(
        zh_raw.contains("[perk_unlock_games]"),
        "config/skywars.toml must explicitly declare [perk_unlock_games]"
    );
    assert!(
        en_raw.contains("[perk_unlock_games]"),
        "config/skywars.en.toml must explicitly declare [perk_unlock_games]"
    );

    let zh_cfg = SkywarsConfig::load_or_default(&zh_path, ServerLanguage::Zh).expect("parse zh");
    let en_cfg = SkywarsConfig::load_or_default(&en_path, ServerLanguage::En).expect("parse en");
    let zh_def = SkywarsConfig::default_for_language(ServerLanguage::Zh);
    let en_def = SkywarsConfig::default_for_language(ServerLanguage::En);

    assert_eq!(zh_cfg, zh_def);
    assert_eq!(en_cfg, en_def);

    for cfg in [&zh_cfg, &en_cfg, &SkywarsConfig::default()] {
        assert_eq!(cfg.perk_unlock_games.required_games(SkywarsPerk::Nourishment), 3);
        assert_eq!(cfg.perk_unlock_games.required_games(SkywarsPerk::ArrowRecovery), 5);
        assert_eq!(cfg.perk_unlock_games.required_games(SkywarsPerk::Juggernaut), 10);
        assert_eq!(cfg.perk_unlock_games.required_games(SkywarsPerk::BlazingArrows), 20);
        assert_eq!(cfg.perk_unlock_games.required_games(SkywarsPerk::EnderMastery), 30);
        assert_eq!(cfg.perk_unlock_games.required_games(SkywarsPerk::Bulldozer), 50);
    }

    for cfg in [&zh_cfg, &en_cfg] {
        assert_eq!(cfg.min_players, 2);
        assert_eq!(cfg.max_players, 12);
        assert_eq!(cfg.countdown_seconds, 10);
        assert_eq!(cfg.fast_countdown_seconds, 5);
        assert_eq!(cfg.refill_1_seconds, 180);
        assert_eq!(cfg.refill_2_seconds, 300);
        assert_eq!(cfg.doom_seconds, 420);
        assert_eq!(cfg.max_match_seconds, 600);
        assert_eq!(cfg.ending_seconds, 6);
        assert_eq!(cfg.arenas.len(), 4);

        for (idx, map_id) in SKYWARS_MAP_IDS.iter().enumerate() {
            let expected = skywars_map_metadata(map_id).expect("world map metadata");
            let tpl = &cfg.arenas[idx];
            assert_eq!(tpl.slug, expected.id);
            assert_eq!(tpl.template_dir, expected.world_dir);
            assert_eq!(tpl.void_y, expected.void_y);
            assert_eq!(tpl.min_build_y, expected.min_build_y);
            assert_eq!(tpl.max_build_y, expected.max_build_y);
            assert_eq!(tpl.spawns.len(), 12);
            for (i, &(ex, ey, ez, eyaw)) in expected.spawns.iter().enumerate() {
                let sp = &tpl.spawns[i];
                assert!((sp.x - ex).abs() < 1e-6, "{map_id} spawn[{i}].x mismatch");
                assert!((sp.y - ey).abs() < 1e-6, "{map_id} spawn[{i}].y mismatch");
                assert!((sp.z - ez).abs() < 1e-6, "{map_id} spawn[{i}].z mismatch");
                assert!((sp.yaw - eyaw).abs() < 0.05, "{map_id} spawn[{i}].yaw mismatch");
            }
            assert_eq!(tpl.island_chest_positions(), expected.island_chests);
            assert_eq!(tpl.mid_chest_positions(), expected.mid_chests);
            assert_eq!(
                (
                    tpl.spectator_spawn.x,
                    tpl.spectator_spawn.y,
                    tpl.spectator_spawn.z,
                    tpl.spectator_spawn.yaw,
                    tpl.spectator_spawn.pitch
                ),
                expected.spectator_spawn
            );
        }
    }
}

#[test]
fn bilingual_zero_cjk_in_en_and_zero_forbidden_terms_everywhere() {
    let en = ServerLanguage::En;
    let zh = ServerLanguage::Zh;

    let unlock_cfg = PerkUnlockGamesConfig::default();
    let sample_stats = PlayerSkywarsStats::new(Uuid::new_v4(), "Alice");

    // Collect all EN strings across kits, perks, modes, i18n, commands, and GUIs
    let mut en_samples = vec![
        i18n::format_help_message(en).to_plain_text(),
        i18n::err_auth_locked(en).to_plain_text(),
        i18n::err_logout_blocked(en).to_plain_text(),
        i18n::err_in_bedwars(en).to_plain_text(),
        i18n::err_in_duels(en).to_plain_text(),
        i18n::err_watching_replay(en).to_plain_text(),
        i18n::err_unknown_perk(en).to_plain_text(),
        i18n::err_perk_locked(en, SkywarsPerk::Bulldozer, 12, 50).to_plain_text(),
        i18n::info_perk_toggled(en, SkywarsPerk::Nourishment, true).to_plain_text(),
        i18n::info_perk_toggled(en, SkywarsPerk::Nourishment, false).to_plain_text(),
        i18n::info_perk_unlocked(en, SkywarsPerk::Juggernaut, 10).to_plain_text(),
        i18n::format_kill_feed(en, "Bob", Some("Alice"), DamageCause::Void).to_plain_text(),
        i18n::format_post_match_summary(en, SkywarsMode::SoloInsane, "Aether Spire", Some("Alice"), &[("Alice".into(), 3)]).to_plain_text(),
        i18n::format_stats_message(en, &sample_stats, &unlock_cfg).to_plain_text(),
        i18n::format_top_message(en, LeaderboardMetric::Wins, &[]).to_plain_text(),
    ];
    for mode in SkywarsMode::ALL {
        en_samples.push(mode.display_name(en).to_string());
        en_samples.push(mode.short_label(en).to_string());
    }
    for kit in SkywarsKit::ALL {
        en_samples.push(kit.display_name(en).to_string());
        en_samples.extend(kit.description_lines(en));
    }
    for perk in SkywarsPerk::ALL {
        en_samples.push(perk.display_name(en).to_string());
        en_samples.push(perk.description(en).to_string());
    }

    let h_en = Harness::new(en);
    let p_en = h_en.add_player("EnglishTester", 1);
    // Give 10 games so GUI 92 exercises all 3 states (Locked + Unlocked-OFF + Unlocked-ON)!
    for _ in 0..10 {
        h_en.runtime.storage.record_win(p_en, "EnglishTester", &unlock_cfg);
    }
    assert_eq!(
        h_en.runtime.storage.set_perk_enabled(
            p_en,
            "EnglishTester",
            SkywarsPerk::Nourishment,
            true,
            &unlock_cfg
        ),
        PerkToggleOutcome::Enabled
    );
    let cmd_spec = SkywarsCommand {
        runtime: Arc::clone(&h_en.runtime),
    }
    .spec();
    en_samples.push(cmd_spec.description);

    assert!(h_en.runtime.open_mode_selector_gui(h_en.server.as_ref(), p_en));
    assert!(h_en.runtime.open_kit_selector_gui(h_en.server.as_ref(), p_en));
    assert!(h_en.runtime.open_perk_manager_gui(h_en.server.as_ref(), p_en));
    for gui in h_en.server.opened_guis() {
        en_samples.push(gui.title.to_plain_text());
        for (_, item) in gui.items {
            if let Some(n) = item.display_name() {
                en_samples.push(n);
            }
            en_samples.extend(item.lore());
        }
    }

    for sample in &en_samples {
        assert!(!contains_cjk(sample), "CJK leaked into EN string: {sample}");
        assert!(!sample.contains('\u{1F512}'), "Non-BMP lock emoji forbidden in 1.8.9: {sample}");
        assert_no_forbidden_terms(sample, "EN output");
    }

    // Check ZH strings for zero forbidden terms and zero non-BMP lock emoji as well
    let mut zh_samples = vec![
        i18n::format_help_message(zh).to_plain_text(),
        i18n::err_unknown_perk(zh).to_plain_text(),
        i18n::err_perk_locked(zh, SkywarsPerk::Bulldozer, 12, 50).to_plain_text(),
        i18n::info_perk_toggled(zh, SkywarsPerk::Nourishment, true).to_plain_text(),
        i18n::info_perk_toggled(zh, SkywarsPerk::Nourishment, false).to_plain_text(),
        i18n::info_perk_unlocked(zh, SkywarsPerk::Juggernaut, 10).to_plain_text(),
        i18n::format_stats_message(zh, &sample_stats, &unlock_cfg).to_plain_text(),
        i18n::format_top_message(zh, LeaderboardMetric::Kills, &[]).to_plain_text(),
    ];
    let h_zh = Harness::new(zh);
    let p_zh = h_zh.add_player("ZhTester", 1);
    for _ in 0..10 {
        h_zh.runtime.storage.record_win(p_zh, "ZhTester", &unlock_cfg);
    }
    let _ = h_zh.runtime.storage.set_perk_enabled(
        p_zh,
        "ZhTester",
        SkywarsPerk::Nourishment,
        true,
        &unlock_cfg,
    );
    assert!(h_zh.runtime.open_mode_selector_gui(h_zh.server.as_ref(), p_zh));
    assert!(h_zh.runtime.open_perk_manager_gui(h_zh.server.as_ref(), p_zh));
    for gui in h_zh.server.opened_guis() {
        zh_samples.push(gui.title.to_plain_text());
        for (_, item) in gui.items {
            if let Some(n) = item.display_name() {
                zh_samples.push(n);
            }
            zh_samples.extend(item.lore());
        }
    }
    for sample in &zh_samples {
        assert!(!sample.contains('\u{1F512}'), "Non-BMP lock emoji forbidden in 1.8.9: {sample}");
        assert_no_forbidden_terms(sample, "ZH output");
    }
}

// ================================================================================================
// 2. All 8 Kits & 6 Perks Verification
// ================================================================================================

#[test]
fn all_eight_classic_kits_equip_exact_expected_items_and_enchants() {
    let mock = MockServerHandle::new();
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
    let u = Uuid::new_v4();
    mock.add_player(PlayerSnapshot::new(EntityId(1), u, "KitTester", Location::default(), addr));

    // Default: Stone Sword + Stone Pickaxe + Stone Axe + 16 Oak Planks
    equip_kit(&mock, u, SkywarsKit::Default);
    assert_eq!(mock.get_player_slot(u, HOTBAR_START).unwrap().item_id, 272);
    assert_eq!(mock.get_player_slot(u, HOTBAR_START + 1).unwrap().item_id, 274);
    assert_eq!(mock.get_player_slot(u, HOTBAR_START + 2).unwrap().item_id, 275);
    let planks = mock.get_player_slot(u, HOTBAR_START + 3).unwrap();
    assert_eq!((planks.item_id, planks.count), (5, 16));

    // Knight: Gold Sword Sharp II + Gold Helmet Prot I
    equip_kit(&mock, u, SkywarsKit::Knight);
    let sword = mock.get_player_slot(u, HOTBAR_START).unwrap();
    assert_eq!(sword.item_id, 283);
    assert_eq!(sword.enchants(), vec![(16, 2)]);
    let helm = mock.get_player_slot(u, SLOT_HELMET).unwrap();
    assert_eq!(helm.item_id, 314);
    assert_eq!(helm.enchants(), vec![(0, 1)]);

    // Armorer: Gold Chestplate + Leggings + Boots
    equip_kit(&mock, u, SkywarsKit::Armorer);
    assert_eq!(mock.get_player_slot(u, SLOT_CHESTPLATE).unwrap().item_id, 315);
    assert_eq!(mock.get_player_slot(u, SLOT_LEGGINGS).unwrap().item_id, 316);
    assert_eq!(mock.get_player_slot(u, SLOT_BOOTS).unwrap().item_id, 317);

    // Scout: Stone Sword + 3x Speed II Potion (8226)
    equip_kit(&mock, u, SkywarsKit::Scout);
    assert_eq!(mock.get_player_slot(u, HOTBAR_START).unwrap().item_id, 272);
    for i in 1..=3 {
        let p = mock.get_player_slot(u, HOTBAR_START + i).unwrap();
        assert_eq!((p.item_id, p.damage), (373, 8226));
    }

    // Ecologist: Iron Axe Eff I + 16 Oak Logs
    equip_kit(&mock, u, SkywarsKit::Ecologist);
    let axe = mock.get_player_slot(u, HOTBAR_START).unwrap();
    assert_eq!(axe.item_id, 258);
    assert_eq!(axe.enchants(), vec![(32, 1)]);
    let logs = mock.get_player_slot(u, HOTBAR_START + 1).unwrap();
    assert_eq!((logs.item_id, logs.count), (17, 16));

    // Archer: Bow + 16 Arrows
    equip_kit(&mock, u, SkywarsKit::Archer);
    assert_eq!(mock.get_player_slot(u, HOTBAR_START).unwrap().item_id, 261);
    let arrows = mock.get_player_slot(u, HOTBAR_START + 1).unwrap();
    assert_eq!((arrows.item_id, arrows.count), (262, 16));

    // Pyro: Flint & Steel + Lava Bucket + Fire Resistance (8259) + Iron Chestplate
    equip_kit(&mock, u, SkywarsKit::Pyro);
    assert_eq!(mock.get_player_slot(u, SLOT_CHESTPLATE).unwrap().item_id, 307);
    assert_eq!(mock.get_player_slot(u, HOTBAR_START).unwrap().item_id, 259);
    assert_eq!(mock.get_player_slot(u, HOTBAR_START + 1).unwrap().item_id, 327);
    let fr = mock.get_player_slot(u, HOTBAR_START + 2).unwrap();
    assert_eq!((fr.item_id, fr.damage), (373, 8259));

    // Farmer: Iron Leggings Proj Prot II + 64 Eggs (4x16) + 1 Golden Apple
    equip_kit(&mock, u, SkywarsKit::Farmer);
    let legs = mock.get_player_slot(u, SLOT_LEGGINGS).unwrap();
    assert_eq!(legs.item_id, 308);
    assert_eq!(legs.enchants(), vec![(4, 2)]);
    let inv = mock.get_player_inventory(u);
    let total_eggs: i32 = inv
        .iter()
        .flatten()
        .filter(|i| i.item_id == 344)
        .map(|i| i32::from(i.count))
        .sum();
    assert_eq!(total_eggs, 64);
    let gapple = mock.get_player_slot(u, HOTBAR_START + 1).unwrap();
    assert_eq!((gapple.item_id, gapple.count, gapple.damage), (322, 1, 0));
}

#[test]
fn all_six_classic_perks_behavior_and_toggle_persistence() {
    let dir = TempDir::new().unwrap();
    let storage = SkywarsStorage::new(dir.path().join("skywars.json"));
    let unlock_cfg = PerkUnlockGamesConfig::default();
    let mock = MockServerHandle::new();
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
    let killer = Uuid::new_v4();
    let victim = Uuid::new_v4();
    mock.add_player(PlayerSnapshot::new(EntityId(1), killer, "Killer", Location::default(), addr));
    mock.add_player(PlayerSnapshot::new(EntityId(2), victim, "Victim", Location::default(), addr));

    // Fresh player starts with 0 enabled perks and all 6 locked
    assert!(storage.effective_enabled_perks(killer, &unlock_cfg).is_empty());
    assert_eq!(
        pearl_landing_damage_for(&storage.effective_enabled_perks(killer, &unlock_cfg)),
        5.0
    );

    // Complete 50 matches to unlock all 6 perks — newly unlocked perks remain OFF by default!
    for _ in 0..50 {
        storage.record_win(killer, "Killer", &unlock_cfg);
    }
    assert_eq!(storage.unlocked_perks(killer, &unlock_cfg).len(), 6);
    assert!(storage.effective_enabled_perks(killer, &unlock_cfg).is_empty());

    // Manually enable all 6 unlocked perks
    for perk in SkywarsPerk::ALL {
        assert_eq!(
            storage.toggle_perk(killer, "Killer", perk, &unlock_cfg),
            PerkToggleOutcome::Enabled
        );
    }
    let enabled = storage.effective_enabled_perks(killer, &unlock_cfg);
    assert_eq!(enabled.len(), 6);
    assert_eq!(pearl_landing_damage_for(&enabled), 0.0);

    // Lower killer's food to test Nourishment
    mock.set_health(killer, 14.0, 6);
    apply_kill_perks(&mock, killer, &enabled);
    assert_eq!(mock.get_player_potion_effect(killer, 5), Some((0, 100))); // Bulldozer: Strength I 5s
    assert_eq!(mock.get_player_potion_effect(killer, 10), Some((0, 100))); // Juggernaut: Regen I 5s
    assert_eq!(mock.get_player(killer).unwrap().food, 20); // Nourishment: full hunger!
    assert_eq!(mock.food_saturation(killer), Some(20.0));

    // ArrowRecovery (25% -> roll < 25) and BlazingArrows (15% -> roll < 15)
    let hit = apply_arrow_hit_perks(&mock, killer, victim, &enabled, 10, 5);
    assert!(hit.recovered_arrow);
    assert!(hit.ignited_target);
    assert_eq!(mock.get_fire_ticks(victim), 80);
    let arrows: i32 = mock
        .get_player_inventory(killer)
        .iter()
        .flatten()
        .filter(|i| i.item_id == 262)
        .map(|i| i32::from(i.count))
        .sum();
    assert_eq!(arrows, 1);

    let miss = apply_arrow_hit_perks(&mock, killer, victim, &enabled, 25, 15);
    assert!(!miss.recovered_arrow);
    assert!(!miss.ignited_target);

    // Toggle EnderMastery OFF -> pearl damage becomes 5.0 and persists to disk
    assert_eq!(
        storage.toggle_perk(killer, "Killer", SkywarsPerk::EnderMastery, &unlock_cfg),
        PerkToggleOutcome::Disabled
    );
    storage.flush_sync().unwrap();
    let reloaded = SkywarsStorage::new(dir.path().join("skywars.json"));
    reloaded.load().unwrap();
    assert_eq!(
        pearl_landing_damage_for(&reloaded.effective_enabled_perks(killer, &unlock_cfg)),
        5.0
    );
    assert_eq!(reloaded.effective_enabled_perks(killer, &unlock_cfg).len(), 5);
}

// ================================================================================================
// 3. Glass Cages, Waiting Hotbar, Countdown, Fast Start, Shatter at GO!, Chests & Refills
// ================================================================================================

#[test]
fn glass_cages_build_shatter_at_go_and_full_chest_refill_and_chest_break_spill() {
    let h = Harness::new(ServerLanguage::Zh);
    let replay = Arc::new(MockReplay::default());
    h.services
        .register(Arc::clone(&replay) as Arc<dyn ReplayApi>);

    let p1 = h.add_player("Alice", 1);
    let p2 = h.add_player("Bob", 2);

    // Select Knight kit for Alice via Kit GUI (91)
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    let world = h.runtime.player_match_world(p1).expect("assigned arena world");
    assert!(world.starts_with("skywars_"));

    // Verify Alice's 3x4x3 glass cage (34 glass blocks) around spawn 0 + waiting hotbar
    let tpl = h.runtime.config.read().arenas[0].clone();
    let cage0 = cage_block_positions(&tpl.spawns[0]);
    assert_eq!(cage0.len(), 34);
    for pos in &cage0 {
        assert_eq!(h.server.get_block_in(&world, *pos).block_id(), BLOCK_GLASS);
    }
    assert_eq!(h.server.get_player(p1).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(h.server.get_player_slot(p1, WAITING_SLOT_KIT_BOW).unwrap().item_id, 261);
    assert_eq!(h.server.get_player_slot(p1, WAITING_SLOT_PERK_BLAZE).unwrap().item_id, 377);
    assert_eq!(h.server.get_player_slot(p1, WAITING_SLOT_LEAVE_BED).unwrap().item_id, 355);

    // Right-click Kit Bow (slot 0) in Waiting cage -> opens window_id 91 & pick Knight (slot 12)
    let mut interact_kit = PlayerInteractEvent {
        uuid: p1,
        item: h.server.get_player_slot(p1, WAITING_SLOT_KIT_BOW),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut interact_kit);
    assert!(interact_kit.cancelled);
    assert!(h.server.opened_guis().iter().any(|g| g.window_id == SKYWARS_KIT_WINDOW_ID));

    let mut click_knight = InventoryClickEvent {
        uuid: p1,
        window_id: SKYWARS_KIT_WINDOW_ID,
        slot: 12, // Knight
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut click_knight);
    assert!(click_knight.cancelled);
    assert_eq!(h.runtime.storage.selected_kit(p1), SkywarsKit::Knight);

    // Damage, block break, block place, and drops MUST be blocked in Waiting/Countdown!
    let mut wait_dmg = PlayerDamageEvent {
        uuid: p1,
        attacker: None,
        damage: 4.0,
        cause: DamageCause::Fall,
        cancelled: false,
    };
    h.events.fire(&mut wait_dmg);
    assert!(wait_dmg.cancelled);

    let mut wait_drop = PlayerDropItemEvent {
        uuid: p1,
        slot: 36,
        item: ItemStack::new(261, 1, 0),
        cancelled: false,
    };
    h.events.fire(&mut wait_drop);
    assert!(wait_drop.cancelled);

    // Seed actual CHEST blocks in the mock world so Refill 1 / Refill 2 intact checks see them
    h.seed_arena_chests(&world, &tpl);

    // Bob joins -> starts 10s countdown (200 ticks)
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    assert_eq!(h.runtime.live_counts(), (0, 2));
    assert_eq!(h.runtime.mode_live_counts("normal"), 2);

    // Advance 200 ticks -> GO!
    h.tick_n(200);
    assert_eq!(h.runtime.live_counts(), (2, 0));

    // All 12 glass cages atomically cleared to AIR!
    for sp in &tpl.spawns {
        for pos in cage_block_positions(sp) {
            assert_eq!(h.server.get_block_in(&world, pos), BlockState::AIR);
        }
    }

    // Both in Survival, Alice equipped Knight kit, ReplayApi started with SkyWars!
    assert_eq!(h.server.get_player(p1).unwrap().gamemode, GameMode::Survival);
    assert_eq!(h.server.get_player_slot(p1, HOTBAR_START).unwrap().item_id, 283); // Gold Sword Sharp II
    assert_eq!(replay.started.lock().len(), 1);
    assert_eq!(replay.started.lock()[0].0, ReplayMatchKind::SkyWars);

    // Cage-drop fall immunity for 60 ticks!
    let mut drop_fall = PlayerDamageEvent {
        uuid: p1,
        attacker: None,
        damage: 6.0,
        cause: DamageCause::Fall,
        cancelled: false,
    };
    h.events.fire(&mut drop_fall);
    assert!(drop_fall.cancelled, "cage-drop fall damage must be cancelled during first 60 ticks");

    // All 36 island chests & 6 mid chests filled!
    let island_chests = tpl.island_chest_positions();
    let mid_chests = tpl.mid_chest_positions();
    assert_eq!(island_chests.len(), 36);
    assert_eq!(mid_chests.len(), 6);
    for pos in island_chests.iter().chain(mid_chests.iter()) {
        let non_empty = h
            .server
            .world_chest_contents(&world, *pos)
            .into_iter()
            .flatten()
            .count();
        assert!(non_empty > 0, "chest at {pos:?} must be populated at GO!");
    }

    // Break island chest 0 -> spills all its items as dropped items AND clears the chest!
    let broken_chest = island_chests[0];
    let expected_items: usize = h
        .server
        .world_chest_contents(&world, broken_chest)
        .into_iter()
        .flatten()
        .count();
    let mut break_ev = BlockBreakEvent {
        uuid: p1,
        pos: broken_chest,
        previous_state: BlockState::new(BLOCK_CHEST, 2),
        cancelled: false,
    };
    h.events.fire(&mut break_ev);
    assert!(!break_ev.cancelled);
    h.server.set_block_in(&world, broken_chest, BlockState::AIR);
    assert!(h.drops_in_world(&world).len() >= expected_items);
    assert!(
        h.server
            .world_chest_contents(&world, broken_chest)
            .iter()
            .all(Option::is_none)
    );

    // Ore Auto-Smelt: breaking Iron Ore (15), Diamond Ore (56), Coal Ore (16) with Iron Pickaxe drops ingots/gems!
    h.server
        .set_player_slot(p1, HOTBAR_START, Some(ItemStack::new(257, 1, 0)));
    h.server.set_held_slot(p1, 0);
    for (ore_id, expected_drop) in [(BLOCK_IRON_ORE, 265), (BLOCK_DIAMOND_ORE, 264), (BLOCK_COAL_ORE, 263)] {
        let ore_pos = BlockPos::new(36, 63, 0);
        let mut ore_ev = BlockBreakEvent {
            uuid: p1,
            pos: ore_pos,
            previous_state: BlockState::new(ore_id, 0),
            cancelled: false,
        };
        h.events.fire(&mut ore_ev);
        assert!(!ore_ev.cancelled);
        assert!(
            h.drops_in_world(&world)
                .iter()
                .any(|d| d.item.item_id == expected_drop),
            "ore {ore_id} must auto-smelt to item {expected_drop}"
        );
    }

    // Clear an intact island chest, advance to Refill 1 (180s = 3600 ticks) -> intact chest refills, broken chest stays empty!
    let intact_chest = island_chests[1];
    h.server.set_world_chest_contents(&world, intact_chest, vec![None; 27]);
    h.tick_n(3600);
    assert!(
        h.server
            .world_chest_contents(&world, intact_chest)
            .iter()
            .any(Option::is_some),
        "Refill 1 must refill intact chests"
    );
    assert!(
        h.server
            .world_chest_contents(&world, broken_chest)
            .iter()
            .all(Option::is_none),
        "Refill 1 must skip broken chest blocks"
    );
    assert!(replay.custom_events.lock().iter().any(|e| e.1 == "refill_1"));

    // Clear intact island chest again, advance 2400 more ticks to Refill 2 (300s = 6000 ticks) -> upgraded to Mid-tier loot!
    h.server.set_world_chest_contents(&world, intact_chest, vec![None; 27]);
    h.tick_n(2400);
    let r2_items: Vec<ItemStack> = h
        .server
        .world_chest_contents(&world, intact_chest)
        .into_iter()
        .flatten()
        .collect();
    assert!(
        r2_items.iter().any(|i| i.item_id == 368), // Ender Pearl guaranteed on Refill 2 Mid-tier!
        "Refill 2 must upgrade island chests to Mid-tier loot"
    );
    assert!(replay.custom_events.lock().iter().any(|e| e.1 == "refill_2"));
}

#[test]
fn normal_and_insane_island_bundles_guarantee_essential_gear() {
    for mode in SkywarsMode::ALL {
        let mut rng = SkywarsRng::new(42);
        for _ in 0..20 {
            let chests = generate_island_loot_bundle(mode, RefillStage::Initial, &mut rng);
            let all_items: Vec<ItemStack> = chests
                .into_iter()
                .flat_map(|c| c.into_iter().flatten())
                .collect();
            assert!(
                all_items.iter().any(|i| matches!(i.item_id, 272 | 267 | 276)),
                "{mode:?} island bundle missing sword"
            );
            assert!(
                all_items.iter().any(|i| matches!(i.item_id, 4 | 5) && i.count >= 16),
                "{mode:?} island bundle missing building blocks"
            );
            assert!(
                all_items.iter().any(|i| matches!(i.item_id, 332 | 344)),
                "{mode:?} island bundle missing snowballs/eggs"
            );
            assert!(
                all_items.iter().any(|i| i.item_id == 261),
                "{mode:?} island bundle missing bow"
            );
            assert!(
                all_items.iter().any(|i| i.item_id == 262),
                "{mode:?} island bundle missing arrows"
            );
        }
    }
}

// ================================================================================================
// 4. Snowball/Egg Void-Kill Attribution, Land Death Drops, Ender Pearl & Doom
// ================================================================================================

#[test]
fn snowball_void_kill_attribution_land_death_drops_and_ender_pearl_mastery() {
    let h = Harness::new(ServerLanguage::En);
    let replay = Arc::new(MockReplay::default());
    h.services
        .register(Arc::clone(&replay) as Arc<dyn ReplayApi>);

    let alice = h.add_player("Alice", 1);
    let bob = h.add_player("Bob", 2);
    let carol = h.add_player("Carol", 3);

    // Unlock and manually enable Alice's combat & pearl perks (Bulldozer, Juggernaut, EnderMastery)
    let unlock_cfg = h.runtime.config.read().perk_unlock_games.clone();
    for _ in 0..50 {
        h.runtime.storage.record_draw(alice, "Alice", &unlock_cfg);
    }
    for perk in [
        SkywarsPerk::Bulldozer,
        SkywarsPerk::Juggernaut,
        SkywarsPerk::EnderMastery,
    ] {
        assert_eq!(
            h.runtime
                .storage
                .set_perk_enabled(alice, "Alice", perk, true, &unlock_cfg),
            PerkToggleOutcome::Enabled
        );
    }

    assert!(h.runtime.join_skywars_mode(h.server.as_ref(), &h.services, alice, SkywarsMode::SoloInsane));
    assert!(h.runtime.join_skywars_mode(h.server.as_ref(), &h.services, bob, SkywarsMode::SoloInsane));
    assert!(h.runtime.join_skywars_mode(h.server.as_ref(), &h.services, carol, SkywarsMode::SoloInsane));
    let world = h.runtime.player_match_world(alice).unwrap();

    // Force start via admin command
    h.permissions.add_op(alice);
    h.run_cmd(
        CommandSender::Player {
            uuid: alice,
            name: "Alice".into(),
        },
        &["forcestart"],
    );
    assert_eq!(h.runtime.live_counts(), (3, 0));

    // 1. Snowball/Egg hit (0.0 damage, DamageCause::Projectile) by Alice -> Bob falls into void -> Alice gets kill & Bulldozer/Juggernaut!
    let mut sb_hit = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 0.0,
        cause: DamageCause::Projectile,
        cancelled: false,
    };
    h.events.fire(&mut sb_hit);
    assert!(!sb_hit.cancelled);

    let mut void_move = PlayerMoveEvent {
        uuid: bob,
        from: Location::new(31.5, 40.0, 18.5, 0.0, 0.0, false),
        to: Location::new(31.5, 31.0, 18.5, 0.0, 0.0, false),
        cancelled: false,
    };
    h.events.fire(&mut void_move);

    assert_eq!(h.runtime.player_wins_and_kills(alice), (0, 1));
    assert_eq!(h.server.get_player_potion_effect(alice, 5), Some((0, 100))); // Bulldozer
    assert_eq!(h.server.get_player_potion_effect(alice, 10), Some((0, 100))); // Juggernaut
    assert!(h.runtime.is_skywars_spectator(bob));
    assert_eq!(h.server.player_flight(bob), (true, true));
    assert!(h.server.get_player(bob).unwrap().invisible);
    assert!(h.server.is_player_hidden(alice, bob));

    // 2. Ender Pearl landing: with EnderMastery ON -> 0 damage; with EnderMastery OFF -> 5.0 damage!
    h.server.set_block_in(&world, BlockPos::new(0, 65, 0), BlockState::new(1, 0));
    h.server.set_block_in(&world, BlockPos::new(0, 65, 1), BlockState::new(1, 0));
    h.server.set_block_in(&world, BlockPos::new(0, 65, 2), BlockState::new(1, 0));
    let _ = h.server.teleport_player(alice, Location::new(0.5, 66.0, 0.5, 0.0, 45.0, true));
    h.server.set_player_slot(alice, HOTBAR_START, Some(ItemStack::new(368, 2, 0)));
    h.server.set_held_slot(alice, 0);
    h.server.set_health(alice, 20.0, 20);

    let mut throw_pearl = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 2, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut throw_pearl);
    h.tick_n(10);
    assert!(
        (h.server.get_player(alice).unwrap().health - 20.0).abs() < 1e-4,
        "EnderMastery must negate Ender Pearl landing damage"
    );

    // Disable EnderMastery and throw second pearl -> deals 5.0 damage!
    assert_eq!(
        h.runtime.storage.set_perk_enabled(
            alice,
            "Alice",
            SkywarsPerk::EnderMastery,
            false,
            &unlock_cfg
        ),
        PerkToggleOutcome::Disabled
    );
    let _ = h.server.teleport_player(alice, Location::new(0.5, 66.0, 0.5, 0.0, 45.0, true));
    let mut throw_pearl2 = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 1, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut throw_pearl2);
    h.tick_n(10);
    assert!(
        h.server
            .damages()
            .iter()
            .any(|d| d.uuid == alice && (d.amount - 5.0).abs() < 1e-4),
        "Without EnderMastery, Ender Pearl landing must deal 5.0 damage"
    );

    // 3. Land death (!is_void) drops victim's inventory & armor items and awards victory to Alice!
    h.server
        .set_player_slot(carol, SLOT_CHESTPLATE, Some(ItemStack::new(311, 1, 0)));
    h.server
        .set_player_slot(carol, HOTBAR_START, Some(ItemStack::new(276, 1, 0)));
    let mut land_death = PlayerDeathEvent {
        uuid: carol,
        killer: Some(alice),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.events.fire(&mut land_death);
    assert!(land_death.keep_inventory);
    let drops = h.drops_in_world(&world);
    assert!(drops.iter().any(|d| d.item.item_id == 311));
    assert!(drops.iter().any(|d| d.item.item_id == 276));

    // Respawn routes Carol into spectator spawn inside arena during Ending!
    let mut respawn = PlayerRespawnEvent {
        uuid: carol,
        respawn_world: "world".into(),
        respawn_location: Location::default(),
    };
    h.events.fire(&mut respawn);
    assert_eq!(respawn.respawn_world, world);

    // Alice won with 2 kills! Replay finished!
    assert_eq!(h.runtime.player_wins_and_kills(alice), (1, 2));
    assert_eq!(replay.finished.lock().len(), 1);
}

#[test]
fn doom_sudden_death_damages_players_outside_radius_18() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("Outer", 1);
    let p2 = h.add_player("Inner", 2);
    assert!(h.runtime.join_skywars_mode(h.server.as_ref(), &h.services, p1, SkywarsMode::SoloNormal));
    assert!(h.runtime.join_skywars_mode(h.server.as_ref(), &h.services, p2, SkywarsMode::SoloNormal));
    h.tick_n(200); // GO!

    // Move p1 outside r > 18, p2 inside r <= 18
    let _ = h.server.teleport_player(p1, Location::new(35.0, 66.0, 0.5, 0.0, 0.0, true));
    let _ = h.server.teleport_player(p2, Location::new(5.0, 66.0, 0.5, 0.0, 0.0, true));

    // Advance 420s = 8400 ticks to trigger Doom!
    h.tick_n(8400);
    assert!(
        h.server
            .damages()
            .iter()
            .any(|d| d.uuid == p1 && (d.amount - DOOM_DAMAGE_AMOUNT).abs() < 1e-4),
        "Player outside r > 18 must take Doom damage"
    );
    assert!(
        !h.server.damages().iter().any(|d| d.uuid == p2),
        "Player inside Mid (r <= 18) must be safe from Doom damage"
    );
}

// ================================================================================================
// 5. Soft Spectator Tools (93 Teleporter, Play Again Paper, Leave Bed) & Full Cleanup
// ================================================================================================

#[test]
fn spectator_tools_teleporter_play_again_leave_and_unmanaged_world_change_cleanup() {
    let h = Harness::new(ServerLanguage::Zh);
    let lobby = Arc::new(MockLobby::new());
    h.services
        .register(Arc::clone(&lobby) as Arc<dyn LobbyApi>);

    let p1 = h.add_player("Fighter1", 1);
    let p2 = h.add_player("Fighter2", 2);
    let spec = h.add_player("Viewer", 3);

    assert!(h.runtime.join_skywars_mode(h.server.as_ref(), &h.services, p1, SkywarsMode::SoloNormal));
    assert!(h.runtime.join_skywars_mode(h.server.as_ref(), &h.services, p2, SkywarsMode::SoloNormal));
    h.tick_n(200); // GO!
    let arena_world = h.runtime.player_match_world(p1).unwrap();

    // External spectator joins via `/sw spectate Fighter1`
    assert!(h.runtime.spectate_player(h.server.as_ref(), &h.services, spec, "Fighter1"));
    assert!(h.runtime.is_skywars_spectator(spec));
    assert_eq!(h.server.player_flight(spec), (true, true));
    assert!(h.server.get_player(spec).unwrap().invisible);
    assert!(h.server.is_player_hidden(p1, spec));
    assert!(h.server.is_player_hidden(p2, spec));
    assert_eq!(h.server.get_player_slot(spec, SPECTATOR_TOOL_COMPASS_SLOT).unwrap().item_id, 345);
    assert_eq!(h.server.get_player_slot(spec, SPECTATOR_TOOL_PLAY_AGAIN_SLOT).unwrap().item_id, 339);
    assert_eq!(h.server.get_player_slot(spec, SPECTATOR_TOOL_LEAVE_BED_SLOT).unwrap().item_id, 355);

    // 1. Right-click Compass -> opens window_id 93 Teleporter GUI -> click slot 0 teleports to Fighter1!
    let _ = h.server.teleport_player(p1, Location::new(10.5, 67.0, -5.5, 0.0, 0.0, true));
    let mut compass_ev = PlayerInteractEvent {
        uuid: spec,
        item: h.server.get_player_slot(spec, SPECTATOR_TOOL_COMPASS_SLOT),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut compass_ev);
    assert!(
        h.server
            .opened_guis()
            .iter()
            .any(|g| g.uuid == spec && g.window_id == SKYWARS_SPECTATOR_TP_WINDOW_ID)
    );
    let mut tp_click = InventoryClickEvent {
        uuid: spec,
        window_id: SKYWARS_SPECTATOR_TP_WINDOW_ID,
        slot: 0,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut tp_click);
    assert!((h.server.get_player(spec).unwrap().location.x - 10.5).abs() < 1e-4);

    // Spectator chat is isolated and cancelled from global chat
    let mut chat_ev = PlayerChatEvent {
        uuid: spec,
        username: "Viewer".into(),
        message: "gg".into(),
        formatted: None,
        cancelled: false,
    };
    h.events.fire(&mut chat_ev);
    assert!(chat_ev.cancelled);

    // 2. Right-click Play Again Paper (slot 43) -> leaves current match & joins a fresh SoloNormal cage!
    h.server.set_held_slot(spec, 7);
    let mut play_again = PlayerInteractEvent {
        uuid: spec,
        item: h.server.get_player_slot(spec, SPECTATOR_TOOL_PLAY_AGAIN_SLOT),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut play_again);
    assert!(!h.runtime.is_skywars_spectator(spec));
    assert!(h.runtime.is_in_waiting_cage(spec));
    assert_eq!(h.server.player_flight(spec), (false, false));
    assert!(!h.server.get_player(spec).unwrap().invisible);
    assert!(!h.server.is_player_hidden(p1, spec));
    assert_ne!(h.runtime.player_match_world(spec).as_deref(), Some(arena_world.as_str()));

    // 3. Right-click Leave Red Bed (slot 44) -> returns to LobbyKind::SkyWars!
    h.server.set_held_slot(spec, 8);
    let mut leave_bed = PlayerInteractEvent {
        uuid: spec,
        item: h.server.get_player_slot(spec, SPECTATOR_TOOL_LEAVE_BED_SLOT),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut leave_bed);
    assert!(!h.runtime.is_in_skywars(spec));
    assert_eq!(*lobby.sent.lock(), vec![(spec, LobbyKind::SkyWars)]);

    // 4. Re-spectate and trigger unmanaged PlayerWorldChangeEvent -> full visibility & flight cleanup!
    assert!(h.runtime.spectate_player(h.server.as_ref(), &h.services, spec, "Fighter1"));
    assert!(h.server.is_player_hidden(p1, spec));
    assert_eq!(h.server.player_flight(spec), (true, true));
    let mut wc = PlayerWorldChangeEvent {
        uuid: spec,
        from_world: arena_world,
        to_world: "bw_lobby".into(),
    };
    h.events.fire(&mut wc);
    assert!(!h.runtime.is_in_skywars(spec));
    assert_eq!(h.server.player_flight(spec), (false, false));
    assert!(!h.server.get_player(spec).unwrap().invisible);
    assert!(!h.server.is_player_hidden(p1, spec));
}

// ================================================================================================
// 6. Cross-DSO SkywarsApi + Auth / BedWars / Duels / Replay Mutual Exclusion & /logout Block
// ================================================================================================

#[test]
fn skywars_api_and_cross_plugin_mutual_exclusion() {
    let h = Harness::new(ServerLanguage::En);
    let p_authed = h.add_player("Authed", 1);
    let p_locked = h.add_player("Locked", 2);
    let p_bw = h.add_player("BwPlayer", 3);
    let p_duels = h.add_player("DuelsPlayer", 4);
    let p_replay = h.add_player("ReplayViewer", 5);

    h.services.register(Arc::new(MockAuth::new([p_authed, p_bw, p_duels, p_replay])) as Arc<dyn AuthApi>);
    h.services.register(Arc::new(MockBedwars {
        in_arena: Mutex::new([p_bw].into_iter().collect()),
    }) as Arc<dyn BedwarsApi>);
    h.services.register(Arc::new(MockDuels {
        busy: Mutex::new([p_duels].into_iter().collect()),
    }) as Arc<dyn DuelsApi>);
    let replay = Arc::new(MockReplay::default());
    replay.watching.lock().insert(p_replay);
    h.services.register(Arc::clone(&replay) as Arc<dyn ReplayApi>);

    let api = h
        .services
        .get::<Arc<dyn SkywarsApi>>()
        .expect("SkywarsApi must be registered");

    // All 4 conflicting states MUST be rejected cleanly!
    assert!(!api.join_mode(h.server.as_ref(), &h.services, p_locked, "normal"));
    assert!(!api.join_mode(h.server.as_ref(), &h.services, p_bw, "normal"));
    assert!(!api.join_mode(h.server.as_ref(), &h.services, p_duels, "normal"));
    assert!(!api.join_mode(h.server.as_ref(), &h.services, p_replay, "normal"));
    assert!(!api.open_mode_selector(h.server.as_ref(), p_locked));
    assert!(!api.open_kit_selector(h.server.as_ref(), p_bw));
    assert!(!api.open_perk_manager(h.server.as_ref(), p_duels));

    // Authenticated clean player joins via SkywarsApi
    assert!(api.join_mode(h.server.as_ref(), &h.services, p_authed, "insane"));
    assert!(api.is_in_skywars(p_authed));
    assert!(api.is_in_active_skywars(p_authed));
    assert_eq!(api.mode_live_counts("insane"), 1);

    // `/logout` and `/unregister` blocked during SkyWars!
    for cmd_line in ["/logout", "/unregister"] {
        let mut ev = PlayerCommandPreprocessEvent {
            uuid: p_authed,
            username: "Authed".into(),
            command_line: cmd_line.into(),
            cancelled: false,
        };
        h.events.fire(&mut ev);
        assert!(ev.cancelled, "{cmd_line} must be blocked in SkyWars");
    }

    // BedWars join event blocked while in SkyWars!
    let mut bw_join = BedwarsPlayerJoinArenaEvent {
        player_uuid: p_authed,
        player_name: "Authed".into(),
        arena_id: "bw_1".into(),
        cancelled: false,
    };
    h.events.fire(&mut bw_join);
    assert!(bw_join.cancelled);
}

#[test]
fn fast_countdown_at_eight_players_and_forcestop_rollback() {
    let h = Harness::new(ServerLanguage::En);
    let mut players = Vec::new();
    for i in 1..=8 {
        players.push(h.add_player(&format!("P{i}"), i));
    }
    for &u in &players[..7] {
        assert!(h.runtime.join_skywars_mode(h.server.as_ref(), &h.services, u, SkywarsMode::SoloNormal));
    }
    // 8th player triggers fast countdown (5s = 100 ticks)!
    assert!(h.runtime.join_skywars_mode(h.server.as_ref(), &h.services, players[7], SkywarsMode::SoloNormal));
    let world = h.runtime.player_match_world(players[0]).unwrap();

    // After 100 ticks (5s, NOT 10s), match is Active!
    h.tick_n(100);
    assert_eq!(h.runtime.live_counts(), (8, 0));

    // Place a block inside arena, then run `/sw forcestop` -> rolls back block & releases pool!
    let placed_pos = BlockPos::new(10, 70, 10);
    let mut place_ev = BlockPlaceEvent {
        uuid: players[0],
        pos: placed_pos,
        placed_against: BlockPos::new(10, 69, 10),
        new_state: BlockState::new(4, 0),
        cancelled: false,
    };
    h.events.fire(&mut place_ev);
    assert!(!place_ev.cancelled);
    h.server.set_block_in(&world, placed_pos, BlockState::new(4, 0));

    h.run_cmd(CommandSender::Console, &["forcestop"]);
    assert_eq!(h.runtime.live_counts(), (0, 0));
    assert_eq!(h.server.get_block_in(&world, placed_pos), BlockState::AIR);
    assert!(!h.runtime.is_pool_world_in_use(&world));
}

#[test]
fn sw_commands_gui_90_92_tnt_prime_and_stats_persistence() {
    let h = Harness::new(ServerLanguage::Zh);
    let alice = h.add_player("Alice", 1);
    let bob = h.add_player("Bob", 2);

    let sender_alice = CommandSender::Player {
        uuid: alice,
        name: "Alice".into(),
    };
    let sender_bob = CommandSender::Player {
        uuid: bob,
        name: "Bob".into(),
    };

    // `/sw` opens Mode Selector GUI (90); clicking slot 11 joins SoloNormal!
    h.run_cmd(sender_alice.clone(), &[]);
    assert!(
        h.server
            .opened_guis()
            .iter()
            .any(|g| g.uuid == alice && g.window_id == SKYWARS_SELECTOR_WINDOW_ID)
    );
    let mut click_normal = InventoryClickEvent {
        uuid: alice,
        window_id: SKYWARS_SELECTOR_WINDOW_ID,
        slot: SLOT_MODE_NORMAL as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut click_normal);
    assert!(click_normal.cancelled);
    assert!(h.runtime.is_in_waiting_cage(alice));

    // `/sw kit pyro` directly selects Pyro kit; `/sw perks` opens Perk GUI (92).
    // At 0 games, clicking slot 10 (Nourishment, req 3) is blocked; after 3 draws, toggling ON succeeds!
    h.run_cmd(sender_alice.clone(), &["kit", "pyro"]);
    assert_eq!(h.runtime.storage.selected_kit(alice), SkywarsKit::Pyro);

    let unlock_cfg = h.runtime.config.read().perk_unlock_games.clone();
    h.run_cmd(sender_alice.clone(), &["perks"]);
    assert!(
        h.server
            .opened_guis()
            .iter()
            .any(|g| g.uuid == alice && g.window_id == SKYWARS_PERK_WINDOW_ID)
    );
    let mut toggle_nourishment_locked = InventoryClickEvent {
        uuid: alice,
        window_id: SKYWARS_PERK_WINDOW_ID,
        slot: 10, // Nourishment (3 games)
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut toggle_nourishment_locked);
    assert!(
        !h.runtime
            .storage
            .effective_enabled_perks(alice, &unlock_cfg)
            .contains(&SkywarsPerk::Nourishment)
    );

    // Unlock Nourishment (3 games) and click slot 10 -> toggles ON!
    for _ in 0..3 {
        h.runtime.storage.record_draw(alice, "Alice", &unlock_cfg);
    }
    let mut toggle_nourishment = InventoryClickEvent {
        uuid: alice,
        window_id: SKYWARS_PERK_WINDOW_ID,
        slot: 10, // Nourishment
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut toggle_nourishment);
    assert!(
        h.runtime
            .storage
            .effective_enabled_perks(alice, &unlock_cfg)
            .contains(&SkywarsPerk::Nourishment)
    );

    // `/sw play normal` for Bob -> both in countdown -> `/sw forcestart` (denied for non-OP, works for OP!)
    h.run_cmd(sender_bob.clone(), &["play", "normal"]);
    h.run_cmd(sender_bob.clone(), &["forcestart"]);
    assert_eq!(h.runtime.live_counts(), (0, 2), "non-OP forcestart must be denied");
    h.permissions.grant_permission(alice, PERMISSION_SKYWARS_ADMIN);
    h.run_cmd(sender_alice.clone(), &["forcestart"]);
    assert_eq!(h.runtime.live_counts(), (2, 0));
    let world = h.runtime.player_match_world(alice).unwrap();

    // Auto-primed TNT placement damages nearby enemy Bob and attributes explosion!
    h.server.set_block_in(&world, BlockPos::new(0, 65, 0), BlockState::new(1, 0));
    let _ = h.server.teleport_player(bob, Location::new(1.5, 66.0, 0.5, 0.0, 0.0, true));
    h.server.set_player_slot(alice, HOTBAR_START, Some(ItemStack::new(46, 1, 0)));
    h.server.set_held_slot(alice, 0);
    let mut tnt_place = BlockPlaceEvent {
        uuid: alice,
        pos: BlockPos::new(0, 66, 0),
        placed_against: BlockPos::new(0, 65, 0),
        new_state: BlockState::new(BLOCK_TNT, 0),
        cancelled: false,
    };
    h.events.fire(&mut tnt_place);
    assert!(tnt_place.cancelled, "TNT placement must cancel static block and spawn primed TNT");
    assert!(h.server.get_player_slot(alice, HOTBAR_START).is_none());
    h.tick_n(TNT_FUSE_TICKS as usize);
    assert!(
        h.server
            .damages()
            .iter()
            .any(|d| d.uuid == bob && d.attacker == Some(alice) && d.cause == DamageCause::Explosion),
        "Detonated TNT must deal explosion damage credited to Alice"
    );

    // `/sw stats`, `/sw top wins`, `/sw top kills`, `/sw help`, `/sw leave`
    h.run_cmd(sender_alice.clone(), &["stats"]);
    h.run_cmd(sender_alice.clone(), &["top", "wins"]);
    h.run_cmd(sender_alice.clone(), &["top", "kills"]);
    h.run_cmd(sender_alice.clone(), &["help"]);
    h.run_cmd(sender_bob.clone(), &["leave"]);
    assert!(!h.runtime.is_in_skywars(bob));
    assert_eq!(h.runtime.player_wins_and_kills(alice), (1, 1));
    assert_eq!(h.runtime.storage.top_leaderboard(LeaderboardMetric::Wins, 10)[0].uuid, alice);
    assert_eq!(h.runtime.storage.top_leaderboard(LeaderboardMetric::Kills, 10)[0].uuid, alice);
}

#[test]
fn arrow_hit_perks_integration_and_clean_plugin_disable() {
    let h = Harness::new(ServerLanguage::En);
    let archer = h.add_player("Archer", 1);
    let target = h.add_player("Target", 2);

    // Unlock (20 games) and manually enable ArrowRecovery + BlazingArrows for Archer
    let unlock_cfg = h.runtime.config.read().perk_unlock_games.clone();
    for _ in 0..20 {
        h.runtime.storage.record_draw(archer, "Archer", &unlock_cfg);
    }
    assert_eq!(
        h.runtime.storage.set_perk_enabled(
            archer,
            "Archer",
            SkywarsPerk::ArrowRecovery,
            true,
            &unlock_cfg
        ),
        PerkToggleOutcome::Enabled
    );
    assert_eq!(
        h.runtime.storage.set_perk_enabled(
            archer,
            "Archer",
            SkywarsPerk::BlazingArrows,
            true,
            &unlock_cfg
        ),
        PerkToggleOutcome::Enabled
    );

    assert!(h.runtime.join_skywars_mode(h.server.as_ref(), &h.services, archer, SkywarsMode::SoloNormal));
    assert!(h.runtime.join_skywars_mode(h.server.as_ref(), &h.services, target, SkywarsMode::SoloNormal));
    h.tick_n(200); // GO!
    h.server.clear_inventory(archer);

    // Fire 60 arrow hits (`DamageCause::Projectile`, `damage = 4.0`) to deterministically exercise
    // ArrowRecovery (25%) & BlazingArrows (15%) in live damage monitor.
    let mut ever_ignited = false;
    for _ in 0..60 {
        h.server.set_fire_ticks(target, 0);
        let mut arrow_ev = PlayerDamageEvent {
            uuid: target,
            attacker: Some(archer),
            damage: 4.0,
            cause: DamageCause::Projectile,
            cancelled: false,
        };
        h.events.fire(&mut arrow_ev);
        if h.server.get_fire_ticks(target) >= BLAZING_ARROWS_FIRE_TICKS {
            ever_ignited = true;
        }
    }
    let recovered_arrows: i32 = h
        .server
        .get_player_inventory(archer)
        .iter()
        .flatten()
        .filter(|i| i.item_id == 262)
        .map(|i| i32::from(i.count))
        .sum();
    assert!(recovered_arrows > 0, "ArrowRecovery (25%) must recover arrows across 60 hits");
    assert!(ever_ignited, "BlazingArrows (15%) must ignite target across 60 hits");

    // Disable plugin -> removes SkywarsApi, returns all players, rolls back arena cleanly.
    let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&h.server) as Arc<dyn ServerHandle>;
    let ctx = PluginContext {
        plugin_id: h.plugin.metadata().id,
        data_dir: h._dir.path().to_path_buf(),
        server: Arc::clone(&server_dyn),
        events: Arc::clone(&h.events),
        commands: Arc::clone(&h._commands),
        scheduler: Arc::clone(&h.scheduler),
        permissions: Arc::clone(&h.permissions) as Arc<dyn PermissionProvider>,
        bungee: BungeeApi::new(server_dyn),
        services: Arc::clone(&h.services),
    };
    h.plugin.on_disable(&ctx).expect("clean disable");
    assert!(h.services.get::<Arc<dyn SkywarsApi>>().is_none());
    assert!(!h.runtime.is_in_skywars(archer));
    assert!(!h.runtime.is_in_skywars(target));
}

// ================================================================================================
// 7. Adversarial Audit Regression Tests (P0-1, P0-2, P1-1, P1-2, P1-3, P2-1, P2-2, P2-3)
// ================================================================================================

#[test]
fn p0_1_unmanaged_world_change_leave_and_quit_leak_zero_spectator_state() {
    let h = Harness::new(ServerLanguage::En);
    let lobby = Arc::new(MockLobby::new());
    h.services
        .register(Arc::clone(&lobby) as Arc<dyn LobbyApi>);

    let p1 = h.add_player("FighterA", 1);
    let p2 = h.add_player("FighterB", 2);
    let p3 = h.add_player("FighterC", 3);
    let p4 = h.add_player("FighterD", 4);

    for &p in &[p1, p2, p3, p4] {
        assert!(h.runtime.join_skywars_mode(
            h.server.as_ref(),
            &h.services,
            p,
            SkywarsMode::SoloNormal
        ));
    }
    h.tick_n(200); // GO!
    assert_eq!(h.runtime.live_counts(), (4, 0));
    let arena_world = h.runtime.player_match_world(p1).unwrap();
    let spec_spawn = h.runtime.config.read().arenas[0]
        .spectator_spawn
        .to_location();

    // 1. Unmanaged world change (`p1` moved externally to `bw_lobby` while alive in Active match):
    //    MUST NOT leak flight, invisibility, spectator hotbar, hidden pairs, or "YOU DIED!" title!
    h.server.clear_recorded();
    assert!(h.server.transfer_player_world(
        p1,
        "bw_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    ));
    assert!(!h.runtime.is_in_skywars(p1));
    assert_eq!(h.server.player_flight(p1), (false, false));
    assert!(!h.server.get_player(p1).unwrap().invisible);
    assert!(!h.server.is_player_hidden(p2, p1));
    assert!(!h.server.is_player_hidden(p3, p1));
    assert!(!h.server.is_player_hidden(p4, p1));
    assert!(h.server.get_player_slot(p1, SPECTATOR_TOOL_COMPASS_SLOT).is_none());
    assert!(h.server.get_player_slot(p1, SPECTATOR_TOOL_PLAY_AGAIN_SLOT).is_none());
    assert!(h.server.get_player_slot(p1, SPECTATOR_TOOL_LEAVE_BED_SLOT).is_none());
    assert!(
        !h.server.sent_titles().iter().any(|t| t.uuid == p1),
        "unmanaged world change must not flash spectator death title"
    );

    // 2. `/sw leave` while alive in Active match (`p2`):
    //    MUST NOT flash "YOU DIED!" title, MUST NOT teleport to spectator_spawn, and MUST NOT
    //    leak flight/invis/hidden pairs!
    h.server.clear_recorded();
    h.runtime.handle_leave(h.server.as_ref(), p2);
    assert!(!h.runtime.is_in_skywars(p2));
    assert_eq!(h.server.player_world(p2).as_deref(), Some("skywars_lobby"));
    assert_eq!(h.server.player_flight(p2), (false, false));
    assert!(!h.server.get_player(p2).unwrap().invisible);
    assert!(!h.server.is_player_hidden(p3, p2));
    assert!(!h.server.is_player_hidden(p4, p2));
    assert!(h.server.get_player_slot(p2, SPECTATOR_TOOL_COMPASS_SLOT).is_none());
    assert!(
        !h.server.sent_titles().iter().any(|t| {
            t.uuid == p2
                && t.title
                    .as_ref()
                    .is_some_and(|c| c.to_plain_text().contains("YOU DIED"))
        }),
        "/sw leave must not flash YOU DIED spectator title"
    );
    assert!(
        !h.server.teleports().iter().any(|(u, loc)| {
            *u == p2
                && (loc.x - spec_spawn.x).abs() < 1e-3
                && (loc.y - spec_spawn.y).abs() < 1e-3
                && (loc.z - spec_spawn.z).abs() < 1e-3
        }),
        "/sw leave must not teleport to spectator_spawn before returning to lobby"
    );

    // 3. Disconnect (`PlayerQuitEvent`) while alive in Active match (`p3`):
    //    MUST NOT create hidden pairs on remaining fighter `p4` or re-enable flight/invis!
    h.server.clear_recorded();
    let mut quit_ev = PlayerQuitEvent {
        uuid: p3,
        username: "FighterC".into(),
        quit_message: None,
    };
    h.events.fire(&mut quit_ev);
    assert!(!h.runtime.is_in_skywars(p3));
    assert_eq!(h.server.player_flight(p3), (false, false));
    assert!(!h.server.get_player(p3).unwrap().invisible);
    assert!(!h.server.is_player_hidden(p4, p3));
    assert_eq!(h.server.player_world(p4).as_deref(), Some(arena_world.as_str()));
}

#[test]
fn p0_2_failed_join_returns_detached_spectators_and_interact_blocks_untracked_arena_players() {
    let h = Harness::new(ServerLanguage::En);
    let lobby = Arc::new(MockLobby::new());
    h.services
        .register(Arc::clone(&lobby) as Arc<dyn LobbyApi>);

    // Constrain pool to 1 single arena total so a second arena allocation is guaranteed to fail!
    {
        let mut cfg = h.runtime.config.write();
        cfg.arenas.truncate(1);
        cfg.max_instances_per_map = 1;
    }

    let p1 = h.add_player("Alive1", 1);
    let p2 = h.add_player("Alive2", 2);
    let p3 = h.add_player("DeadSpec", 3);
    let intruder = h.add_player("Intruder", 4);

    for &p in &[p1, p2, p3] {
        assert!(h.runtime.join_skywars_mode(
            h.server.as_ref(),
            &h.services,
            p,
            SkywarsMode::SoloNormal
        ));
    }
    h.tick_n(200); // GO!
    let arena_world = h.runtime.player_match_world(p1).unwrap();

    // Eliminate `p3` into soft spectator mode inside the live arena
    let mut void_ev = PlayerMoveEvent {
        uuid: p3,
        from: Location::new(0.5, 40.0, 0.5, 0.0, 0.0, false),
        to: Location::new(0.5, 30.0, 0.5, 0.0, 0.0, false),
        cancelled: false,
    };
    h.events.fire(&mut void_ev);
    assert!(h.runtime.is_skywars_spectator(p3));
    assert_eq!(h.server.player_world(p3).as_deref(), Some(arena_world.as_str()));

    // Part A: Party `[p3 (spectator), p1 (still alive!)]` tries to join -> MUST validate ALL members
    // BEFORE detaching `p3` so `p3` remains a clean spectator (never detached & stranded)!
    h.services
        .register(Arc::new(MockSocial::with_party(p3, vec![p3, p1])) as Arc<dyn SocialApi>);
    assert!(!h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p3,
        SkywarsMode::SoloNormal
    ));
    assert!(
        h.runtime.is_skywars_spectator(p3),
        "p3 must remain a tracked spectator when party validation rejects another member"
    );
    assert_eq!(h.server.player_world(p3).as_deref(), Some(arena_world.as_str()));

    // Part B: Solo `p3` (now without party) calls `join_skywars_mode` when pool is exhausted ->
    // `p3` is detached, pool acquire fails, and `p3` MUST be returned cleanly to `skywars_lobby`!
    h.services.remove::<Arc<dyn SocialApi>>();
    assert!(!h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p3,
        SkywarsMode::SoloNormal
    ));
    assert!(!h.runtime.is_in_skywars(p3));
    assert_eq!(
        h.server.player_world(p3).as_deref(),
        Some("skywars_lobby"),
        "detached spectator must be returned to lobby on failed join, never stranded in live arena"
    );
    assert_eq!(h.server.player_flight(p3), (false, false));
    assert!(!h.server.get_player(p3).unwrap().invisible);

    // Part C: Untracked player standing inside the live SkyWars arena world MUST be blocked from
    // opening arena chests via `on_player_interact`!
    let tpl = h.runtime.config.read().arenas[0].clone();
    let chest_pos = tpl.island_chest_positions()[0];
    h.server
        .set_block_in(&arena_world, chest_pos, BlockState::new(BLOCK_CHEST, 2));
    assert!(h.server.transfer_player_world(
        intruder,
        &arena_world,
        Location::new(0.5, 66.0, 0.5, 0.0, 0.0, true)
    ));
    assert!(!h.runtime.is_in_skywars(intruder));
    let mut chest_interact = PlayerInteractEvent {
        uuid: intruder,
        item: None,
        clicked_block: Some(chest_pos),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut chest_interact);
    assert!(
        chest_interact.cancelled,
        "untracked player inside SkyWars arena world must be blocked from interacting/opening chests"
    );
}

#[test]
fn p1_1_right_clicking_chest_with_ender_pearl_opens_chest_unless_sneaking() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("Pearler", 1);
    let p2 = h.add_player("Target", 2);
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloInsane
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloInsane
    ));
    h.tick_n(200); // GO!
    let world = h.runtime.player_match_world(p1).unwrap();

    // Place normal chest (54), ender chest (130), trapped chest (146), and stone (1)
    let normal_chest = BlockPos::new(5, 66, 5);
    let ender_chest = BlockPos::new(6, 66, 5);
    let trapped_chest = BlockPos::new(7, 66, 5);
    let stone_block = BlockPos::new(8, 66, 5);
    h.server
        .set_block_in(&world, normal_chest, BlockState::new(BLOCK_CHEST, 2));
    h.server
        .set_block_in(&world, ender_chest, BlockState::new(130, 2));
    h.server
        .set_block_in(&world, trapped_chest, BlockState::new(146, 2));
    h.server
        .set_block_in(&world, stone_block, BlockState::new(1, 0));

    h.server
        .set_player_slot(p1, HOTBAR_START, Some(ItemStack::new(368, 4, 0)));
    h.server.set_held_slot(p1, 0);

    // 1. Not sneaking + right-clicking normal/ender/trapped chest -> opens chest cleanly, pearl untouched!
    for pos in [normal_chest, ender_chest, trapped_chest] {
        let mut ev = PlayerInteractEvent {
            uuid: p1,
            item: Some(ItemStack::new(368, 4, 0)),
            clicked_block: Some(pos),
            face: Some(Direction::Up),
            is_right_click: true,
            cancelled: false,
        };
        h.events.fire(&mut ev);
        assert!(
            !ev.cancelled,
            "right-clicking container at {pos:?} while holding Ender Pearl must NOT be cancelled"
        );
    }
    assert_eq!(
        h.server.get_player_slot(p1, HOTBAR_START).unwrap().count,
        4,
        "Ender Pearl count must stay unchanged when opening chests"
    );

    // 2. Sneaking + right-clicking chest -> DOES throw the pearl!
    h.server.set_player_sneaking(p1, true);
    let mut sneak_ev = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(368, 4, 0)),
        clicked_block: Some(normal_chest),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut sneak_ev);
    assert!(sneak_ev.cancelled, "sneak + right-click chest must throw pearl");
    assert_eq!(h.server.get_player_slot(p1, HOTBAR_START).unwrap().count, 3);

    // 3. Not sneaking + right-clicking non-container block (stone) -> DOES throw the pearl!
    h.server.set_player_sneaking(p1, false);
    let mut stone_ev = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(368, 3, 0)),
        clicked_block: Some(stone_block),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut stone_ev);
    assert!(stone_ev.cancelled, "right-clicking stone with pearl must throw pearl");
    assert_eq!(h.server.get_player_slot(p1, HOTBAR_START).unwrap().count, 2);
}

#[test]
fn p1_2_spawn_cap_mid_loop_rollback_and_transfer_failure_leave_zero_ghosts() {
    // Part A: Template spawn cap (`2`) smaller than `cfg.max_players` (`12`) -> oversized party
    // rejected cleanly with zero partial mutations and zero leaked pool worlds!
    let h = Harness::new(ServerLanguage::En);
    {
        let mut cfg = h.runtime.config.write();
        cfg.arenas.truncate(1);
        cfg.arenas[0].spawns.truncate(2);
    }
    let p1 = h.add_player("Cap1", 1);
    let p2 = h.add_player("Cap2", 2);
    let p3 = h.add_player("Cap3", 3);
    let p4 = h.add_player("Cap4", 4);

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    let world1 = h.runtime.player_match_world(p1).unwrap();
    assert_eq!(h.runtime.live_counts(), (0, 1));

    // Party of 3 (`[p2, p3, p4]`) exceeds template's 2 spawns -> must NOT partially join `world1`
    // and must NOT leak a newly acquired arena!
    h.services
        .register(Arc::new(MockSocial::with_party(p2, vec![p2, p3, p4])) as Arc<dyn SocialApi>);
    assert!(!h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    assert_eq!(h.runtime.live_counts(), (0, 1));
    assert!(!h.runtime.is_in_skywars(p2));
    assert!(!h.runtime.is_in_skywars(p3));
    assert!(!h.runtime.is_in_skywars(p4));
    assert_eq!(h.runtime.player_match_world(p1).as_deref(), Some(world1.as_str()));
    for w in h.runtime.pool_world_names() {
        if w != world1 {
            assert!(
                !h.runtime.is_pool_world_in_use(&w),
                "oversized party rejection must release newly acquired arena {w}"
            );
        }
    }

    // Part B: Mid-loop player disconnect inside `join_skywars_mode` -> atomic rollback of entire batch!
    let h_mid = Harness::new(ServerLanguage::En);
    let m1 = h_mid.add_player("Mid1", 10);
    let m2 = h_mid.add_player("Mid2", 11);
    h_mid
        .services
        .register(Arc::new(MockSocial::with_party(m1, vec![m1, m2])) as Arc<dyn SocialApi>);
    let intercept_mid = InterceptServer::new(Arc::clone(&h_mid.server));
    // `m2` is queried:
    //  0: online check in party resolution
    //  1: snap fetch in party resolution
    //  2: pre-check under `state.lock()`
    //  3: per-member check inside allocation loop -> return None to trigger mid-loop abort!
    intercept_mid.drop_player_after_n_gets(m2, 3);
    assert!(!h_mid.runtime.join_skywars_mode(
        &intercept_mid,
        &h_mid.services,
        m1,
        SkywarsMode::SoloNormal
    ));
    assert!(
        h_mid.server.get_player(m2).is_none(),
        "mid-loop disconnect must have actually triggered inside the allocation loop"
    );
    assert!(
        !h_mid.runtime.pool_world_names().is_empty(),
        "pool arena must have been acquired before mid-loop abort and cleanly released"
    );
    assert!(!h_mid.runtime.is_in_skywars(m1), "m1 must be atomically rolled back");
    assert!(!h_mid.runtime.is_in_skywars(m2), "m2 must not be left as ghost");
    assert_eq!(h_mid.runtime.live_counts(), (0, 0));
    for w in h_mid.runtime.pool_world_names() {
        assert!(!h_mid.runtime.is_pool_world_in_use(&w));
    }

    // Part C: `transfer_player_world` returns `false` on a brand-new arena -> removes offline
    // participant, clears cage, finalizes empty arena, and releases pool world!
    let h_tf = Harness::new(ServerLanguage::En);
    let solo = h_tf.add_player("GhostSolo", 20);
    let intercept_tf = InterceptServer::new(Arc::clone(&h_tf.server));
    intercept_tf.fail_transfer_for(solo);
    assert!(!h_tf.runtime.join_skywars_mode(
        &intercept_tf,
        &h_tf.services,
        solo,
        SkywarsMode::SoloNormal
    ));
    assert!(!h_tf.runtime.is_in_skywars(solo));
    assert_eq!(h_tf.runtime.live_counts(), (0, 0));
    for w in h_tf.runtime.pool_world_names() {
        assert!(
            !h_tf.runtime.is_pool_world_in_use(&w),
            "empty arena after failed transfer must be released"
        );
    }

    // Part D: `transfer_player_world` returns `false` for 2nd player joining a 1-player Waiting
    // match -> removes ghost, clears their cage blocks, and aborts countdown back to Waiting!
    let stay = h_tf.add_player("StayPlayer", 21);
    let flaky = h_tf.add_player("FlakyPlayer", 22);
    assert!(h_tf.runtime.join_skywars_mode(
        h_tf.server.as_ref(),
        &h_tf.services,
        stay,
        SkywarsMode::SoloNormal
    ));
    let w_stay = h_tf.runtime.player_match_world(stay).unwrap();
    let tpl = h_tf.runtime.config.read().arenas[0].clone();

    intercept_tf.fail_transfer_for(flaky);
    assert!(!h_tf.runtime.join_skywars_mode(
        &intercept_tf,
        &h_tf.services,
        flaky,
        SkywarsMode::SoloNormal
    ));
    assert!(!h_tf.runtime.is_in_skywars(flaky));
    assert_eq!(h_tf.runtime.live_counts(), (0, 1));
    // Flaky player's spawn slot (slot 1) glass cage must be cleared back to AIR!
    for pos in cage_block_positions(&tpl.spawns[1]) {
        assert_eq!(
            h_tf.server.get_block_in(&w_stay, pos),
            BlockState::AIR,
            "failed-transfer player's cage block at {pos:?} must be cleared"
        );
    }
    // Countdown must have aborted back to Waiting (250 ticks later still waiting, not started!)
    h_tf.tick_n(250);
    assert_eq!(h_tf.runtime.live_counts(), (0, 1));
}

#[test]
fn p1_3_party_play_again_succeeds_with_two_eliminated_spectators() {
    let h = Harness::new(ServerLanguage::En);
    let leader = h.add_player("PartyLeader", 1);
    let mate = h.add_player("PartyMate", 2);
    let rival1 = h.add_player("Rival1", 3);
    let rival2 = h.add_player("Rival2", 4);

    h.services
        .register(Arc::new(MockSocial::with_party(leader, vec![leader, mate])) as Arc<dyn SocialApi>);

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        leader,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        rival1,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        rival2,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(200); // GO!
    let old_world = h.runtime.player_match_world(leader).unwrap();

    // Eliminate both `leader` and `mate` into soft spectator mode while `rival1` & `rival2` keep fighting!
    for &u in &[leader, mate] {
        let mut void_ev = PlayerMoveEvent {
            uuid: u,
            from: Location::new(0.5, 40.0, 0.5, 0.0, 0.0, false),
            to: Location::new(0.5, 30.0, 0.5, 0.0, 0.0, false),
            cancelled: false,
        };
        h.events.fire(&mut void_ev);
    }

    // Verify mutual-exclusion invariants for eliminated spectators:
    // - `is_in_skywars` stays TRUE (protects BedWars/Duels/Replay/Auth `/logout`)
    // - `is_skywars_spectator` is TRUE
    // - `is_in_active_skywars` is FALSE (unblocks Party Play Again & `/sw join`!)
    for &u in &[leader, mate] {
        assert!(h.runtime.is_in_skywars(u));
        assert!(h.runtime.is_skywars_spectator(u));
        assert!(!h.runtime.is_in_active_skywars(u));
    }

    // Leader right-clicks Play Again Paper (slot 43) -> BOTH eliminated party spectators cleanly
    // transition together into a brand-new Waiting arena!
    h.server.set_held_slot(leader, 7);
    let mut play_again = PlayerInteractEvent {
        uuid: leader,
        item: h.server.get_player_slot(leader, SPECTATOR_TOOL_PLAY_AGAIN_SLOT),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut play_again);

    let new_leader_world = h.runtime.player_match_world(leader).expect("leader in new match");
    let new_mate_world = h.runtime.player_match_world(mate).expect("mate in new match");
    assert_ne!(new_leader_world, old_world);
    assert_eq!(new_leader_world, new_mate_world);
    assert!(h.runtime.is_in_waiting_cage(leader));
    assert!(h.runtime.is_in_waiting_cage(mate));
    assert!(!h.runtime.is_skywars_spectator(leader));
    assert!(!h.runtime.is_skywars_spectator(mate));
    assert_eq!(h.server.player_flight(leader), (false, false));
    assert_eq!(h.server.player_flight(mate), (false, false));
}

#[test]
fn p2_1_afterlife_projectile_and_tnt_land_while_dead_melee_and_external_spectator_blocked() {
    let h = Harness::new(ServerLanguage::En);
    let shooter = h.add_player("DeadArcher", 1);
    let victim = h.add_player("SurvivorA", 2);
    let survivor_b = h.add_player("SurvivorB", 3);
    let ext_spec = h.add_player("ExtSpec", 4);

    for &p in &[shooter, victim, survivor_b] {
        assert!(h.runtime.join_skywars_mode(
            h.server.as_ref(),
            &h.services,
            p,
            SkywarsMode::SoloNormal
        ));
    }
    h.tick_n(200); // GO!
    assert!(h.runtime.spectate_player(
        h.server.as_ref(),
        &h.services,
        ext_spec,
        "SurvivorA"
    ));

    // Eliminate `shooter` into soft spectator mode
    let mut void_ev = PlayerMoveEvent {
        uuid: shooter,
        from: Location::new(0.5, 40.0, 0.5, 0.0, 0.0, false),
        to: Location::new(0.5, 30.0, 0.5, 0.0, 0.0, false),
        cancelled: false,
    };
    h.events.fire(&mut void_ev);
    assert!(h.runtime.is_skywars_spectator(shooter));

    // 1. Afterlife Arrow (`Projectile`) from eliminated `shooter` MUST land (not cancelled) AND
    //    MUST NOT inject recovered arrows into dead shooter's spectator inventory!
    let mut afterlife_arrow = PlayerDamageEvent {
        uuid: victim,
        attacker: Some(shooter),
        damage: 4.0,
        cause: DamageCause::Projectile,
        cancelled: false,
    };
    h.events.fire(&mut afterlife_arrow);
    assert!(
        !afterlife_arrow.cancelled,
        "in-flight arrow from eliminated participant must land cleanly"
    );
    let shooter_arrows: i32 = h
        .server
        .get_player_inventory(shooter)
        .iter()
        .flatten()
        .filter(|i| i.item_id == 262)
        .map(|i| i32::from(i.count))
        .sum();
    assert_eq!(shooter_arrows, 0, "dead shooter must never receive ArrowRecovery items");

    // 2. Afterlife Primed TNT (`Explosion`) from eliminated `shooter` MUST land!
    let mut afterlife_tnt = PlayerDamageEvent {
        uuid: victim,
        attacker: Some(shooter),
        damage: 6.0,
        cause: DamageCause::Explosion,
        cancelled: false,
    };
    h.events.fire(&mut afterlife_tnt);
    assert!(
        !afterlife_tnt.cancelled,
        "primed TNT explosion from eliminated participant must land cleanly"
    );

    // 3. Melee hit from eliminated `shooter` MUST stay blocked!
    let mut dead_melee = PlayerDamageEvent {
        uuid: victim,
        attacker: Some(shooter),
        damage: 3.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    h.events.fire(&mut dead_melee);
    assert!(dead_melee.cancelled, "melee hit from dead participant must remain blocked");

    // 4. Projectile & Melee from external spectator MUST stay blocked!
    let mut spec_proj = PlayerDamageEvent {
        uuid: victim,
        attacker: Some(ext_spec),
        damage: 4.0,
        cause: DamageCause::Projectile,
        cancelled: false,
    };
    h.events.fire(&mut spec_proj);
    assert!(spec_proj.cancelled, "external spectator projectile must remain blocked");

    // 5. Victim knocked into void after afterlife projectile still credits `shooter`!
    let mut victim_void = PlayerMoveEvent {
        uuid: victim,
        from: Location::new(0.5, 40.0, 0.5, 0.0, 0.0, false),
        to: Location::new(0.5, 30.0, 0.5, 0.0, 0.0, false),
        cancelled: false,
    };
    h.events.fire(&mut victim_void);
    assert_eq!(h.runtime.player_wins_and_kills(shooter), (0, 1));
}

#[test]
fn p2_2_departed_play_again_player_does_not_receive_old_match_kill_feed() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("EarlyDead", 1);
    let p2 = h.add_player("KillerInOld", 2);
    let p3 = h.add_player("VictimInOld", 3);

    for &p in &[p1, p2, p3] {
        assert!(h.runtime.join_skywars_mode(
            h.server.as_ref(),
            &h.services,
            p,
            SkywarsMode::SoloNormal
        ));
    }
    h.tick_n(200); // GO!
    let old_world = h.runtime.player_match_world(p1).unwrap();

    // Eliminate `p1`, then `p1` clicks Play Again to join a fresh arena!
    let mut p1_void = PlayerMoveEvent {
        uuid: p1,
        from: Location::new(0.5, 40.0, 0.5, 0.0, 0.0, false),
        to: Location::new(0.5, 30.0, 0.5, 0.0, 0.0, false),
        cancelled: false,
    };
    h.events.fire(&mut p1_void);
    h.runtime.handle_play_again(h.server.as_ref(), p1);
    assert_ne!(
        h.runtime.player_match_world(p1).as_deref(),
        Some(old_world.as_str())
    );

    // Clear recorded messages, then `p2` kills `p3` in the OLD match!
    h.server.clear_recorded();
    let mut kill_ev = PlayerDeathEvent {
        uuid: p3,
        killer: Some(p2),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.events.fire(&mut kill_ev);

    // `p2` and `p3` (still in `old_world`) receive the kill feed, while departed `p1` MUST NOT!
    assert!(
        h.server
            .sent_messages()
            .iter()
            .any(|(u, m)| *u == p2 && m.to_plain_text().contains("VictimInOld")),
        "remaining player in old arena must receive kill feed"
    );
    assert!(
        !h.server
            .sent_messages()
            .iter()
            .any(|(u, m)| *u == p1 && m.to_plain_text().contains("VictimInOld")),
        "departed / Play-Again player must NOT receive old match kill feed"
    );
}

#[test]
fn p2_3_cage_shatter_ac_exemption_order_and_land_death_spectator_title_and_cursor_drop() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("Slayer", 1);
    let p2 = h.add_player("LandVictim", 2);
    let p3 = h.add_player("ThirdPlayer", 3);

    for &p in &[p1, p2, p3] {
        assert!(h.runtime.join_skywars_mode(
            h.server.as_ref(),
            &h.services,
            p,
            SkywarsMode::SoloNormal
        ));
    }
    let world = h.runtime.player_match_world(p1).unwrap();

    // Part 1: Verify `anticheat_movement_exempt_ticks(uuid, 40)` runs BEFORE `set_blocks_batch`
    // cage shatter in `launch_match_go`!
    let intercept = InterceptServer::new(Arc::clone(&h.server));
    h.runtime
        .force_start(&intercept, None, Some(&world))
        .expect("force start via intercept server");
    let log = intercept.take_call_log();
    let shatter_idx = log
        .iter()
        .position(|entry| entry.starts_with(&format!("set_blocks_batch:{world}:")))
        .expect("cage shatter set_blocks_batch must be recorded");
    for &p in &[p1, p2, p3] {
        let exempt_entry = format!("ac_movement_exempt:{p}:40");
        let exempt_idx = log
            .iter()
            .position(|entry| entry == &exempt_entry)
            .unwrap_or_else(|| panic!("missing {exempt_entry} in {log:?}"));
        assert!(
            exempt_idx < shatter_idx,
            "anticheat_movement_exempt_ticks for {p} ({exempt_idx}) MUST precede cage shatter ({shatter_idx})"
        );
    }

    // Part 2: Land death drops cursor item as well as armor/inventory, and `on_player_respawn`
    // sends the "YOU DIED! / Now spectating" title matching void deaths!
    h.server
        .set_player_cursor_item(p2, Some(ItemStack::new(264, 3, 0))); // 3 Diamonds on cursor!
    h.server
        .set_player_slot(p2, HOTBAR_START, Some(ItemStack::new(267, 1, 0)));
    let mut death_ev = PlayerDeathEvent {
        uuid: p2,
        killer: Some(p1),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.events.fire(&mut death_ev);
    let drops = h.drops_in_world(&world);
    assert!(
        drops
            .iter()
            .any(|d| d.item.item_id == 264 && d.item.count == 3),
        "land death must drop player's cursor item"
    );
    assert!(
        drops.iter().any(|d| d.item.item_id == 267),
        "land death must drop player's hotbar item"
    );

    h.server.clear_recorded();
    let mut respawn_ev = PlayerRespawnEvent {
        uuid: p2,
        respawn_world: "world".into(),
        respawn_location: Location::default(),
    };
    h.events.fire(&mut respawn_ev);
    assert_eq!(respawn_ev.respawn_world, world);
    assert!(
        h.server.sent_titles().iter().any(|t| {
            t.uuid == p2
                && t.title
                    .as_ref()
                    .is_some_and(|c| c.to_plain_text().contains("YOU DIED"))
                && t.subtitle
                    .as_ref()
                    .is_some_and(|c| c.to_plain_text().contains("Play Again"))
        }),
        "land death respawn must send YOU DIED / Now spectating title matching void deaths"
    );
}


// ================================================================================================
// 8. Deep Concurrency, State-Isolation, Async-IO, Balance & Edge-Case Audit Regression Tests
// ================================================================================================

#[test]
fn deep_p0_1_finalize_match_releases_pool_only_after_all_cleanup_completes() {
    let h = Harness::new(ServerLanguage::En);
    {
        let mut cfg = h.runtime.config.write();
        cfg.arenas.truncate(1);
        cfg.max_instances_per_map = 1;
    }
    let replay = Arc::new(MockReplay::default());
    h.services
        .register(Arc::clone(&replay) as Arc<dyn ReplayApi>);
    let lobby = Arc::new(MockLobby::new());
    h.services
        .register(Arc::clone(&lobby) as Arc<dyn LobbyApi>);

    let p1 = h.add_player("FinA", 1);
    let p2 = h.add_player("FinB", 2);
    let late = h.add_player("LateJoiner", 3);

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(200); // GO!
    let world = h.runtime.player_match_world(p1).unwrap();
    let mid = h.runtime.state.lock().world_match[&world];

    // Place a block so rollback `set_blocks_batch` definitely executes during `finalize_match`.
    let mod_pos = BlockPos::new(5, 70, 5);
    let mut place_ev = BlockPlaceEvent {
        uuid: p1,
        pos: mod_pos,
        placed_against: BlockPos::new(5, 69, 5),
        new_state: BlockState::new(4, 0),
        cancelled: false,
    };
    h.events.fire(&mut place_ev);
    assert!(!place_ev.cancelled);
    h.server.set_block_in(&world, mod_pos, BlockState::new(4, 0));

    let observed_in_use = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
    let mid_rollback_join_ok = Arc::new(std::sync::atomic::AtomicBool::new(true));

    // Verify pool is STILL in_use during `replay.abort_recording`.
    {
        let obs = Arc::clone(&observed_in_use);
        let rt = Arc::clone(&h.runtime);
        let w_expected = world.clone();
        *replay.on_abort.lock() = Some(Box::new(move |w| {
            if w == w_expected {
                obs.lock()
                    .push(("abort_recording".to_string(), rt.is_pool_world_in_use(w)));
            }
        }));
    }

    let intercept = InterceptServer::new(Arc::clone(&h.server));
    {
        let obs = Arc::clone(&observed_in_use);
        let rt = Arc::clone(&h.runtime);
        let srv_inner = Arc::clone(&h.server);
        let services = Arc::clone(&h.services);
        let w_expected = world.clone();
        let join_flag = Arc::clone(&mid_rollback_join_ok);
        intercept.set_hook(move |tag| {
            if tag.starts_with("transfer_player_world:") && tag.ends_with(":skywars_lobby") {
                obs.lock().push((
                    "return_player_to_lobby".to_string(),
                    rt.is_pool_world_in_use(&w_expected),
                ));
            } else if tag.starts_with(&format!("set_blocks_batch:{w_expected}:")) {
                obs.lock().push((
                    "set_blocks_batch".to_string(),
                    rt.is_pool_world_in_use(&w_expected),
                ));
                // Concurrent joiner MUST NOT be able to acquire the arena while rollback is running!
                let joined = rt.join_skywars_mode(
                    srv_inner.as_ref(),
                    &services,
                    late,
                    SkywarsMode::SoloNormal,
                );
                join_flag.store(joined, std::sync::atomic::Ordering::SeqCst);
            } else if tag == format!("clear_world_containers:{w_expected}") {
                obs.lock().push((
                    "clear_world_containers".to_string(),
                    rt.is_pool_world_in_use(&w_expected),
                ));
            } else if tag == format!("despawn_dropped_items_in_world:{w_expected}") {
                obs.lock().push((
                    "despawn_dropped_items_in_world".to_string(),
                    rt.is_pool_world_in_use(&w_expected),
                ));
            } else if tag == format!("despawn_world_arrows:{w_expected}") {
                obs.lock().push((
                    "despawn_world_arrows".to_string(),
                    rt.is_pool_world_in_use(&w_expected),
                ));
            }
        });
    }

    h.runtime.finalize_match(&intercept, mid);

    let checks = observed_in_use.lock().clone();
    for expected_step in [
        "abort_recording",
        "return_player_to_lobby",
        "set_blocks_batch",
        "clear_world_containers",
        "despawn_dropped_items_in_world",
        "despawn_world_arrows",
    ] {
        let matched: Vec<bool> = checks
            .iter()
            .filter(|(step, _)| step == expected_step)
            .map(|(_, in_use)| *in_use)
            .collect();
        assert!(
            !matched.is_empty(),
            "finalize_match must execute cleanup step '{expected_step}': {checks:?}"
        );
        assert!(
            matched.iter().all(|&v| v),
            "pool world MUST remain in_use during '{expected_step}': {checks:?}"
        );
    }
    assert!(
        !mid_rollback_join_ok.load(std::sync::atomic::Ordering::SeqCst),
        "concurrent join_skywars_mode MUST be rejected while arena rollback is in progress"
    );

    // Strictly AFTER finalize_match returns, the pool world is released and clean for reuse!
    assert!(!h.runtime.is_pool_world_in_use(&world));
    assert_eq!(h.server.get_block_in(&world, mod_pos), BlockState::AIR);
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        late,
        SkywarsMode::SoloNormal
    ));
    assert_eq!(
        h.runtime.player_match_world(late).as_deref(),
        Some(world.as_str())
    );
}

#[test]
fn deep_p0_2_launch_match_go_guards_departed_players_and_finalized_replay() {
    // Part A: 2-player match where p1 leaves mid-`launch_match_go` (during `clear_world_containers`),
    // ending the match before equip & replay start -> p1 stays in lobby Adventure (no kit),
    // and `replay.start_recording` is NEVER invoked on an already-ended match!
    let h = Harness::new(ServerLanguage::En);
    let replay = Arc::new(MockReplay::default());
    h.services
        .register(Arc::clone(&replay) as Arc<dyn ReplayApi>);

    let p1 = h.add_player("DepartA", 1);
    let p2 = h.add_player("StayB", 2);
    h.runtime
        .storage
        .set_selected_kit(p1, "DepartA", SkywarsKit::Knight);

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    let world = h.runtime.player_match_world(p1).unwrap();

    let intercept = InterceptServer::new(Arc::clone(&h.server));
    {
        let srv_inner = Arc::clone(&h.server);
        let w_expected = world.clone();
        intercept.set_hook(move |tag| {
            if tag == format!("clear_world_containers:{w_expected}") {
                // Move p1 to lobby externally (triggers `on_player_world_change` -> eliminates p1
                // -> concludes match as Ending and sets `m.replay_finalized = true`!).
                let _ = srv_inner.transfer_player_world(
                    p1,
                    "skywars_lobby",
                    Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
                );
            }
        });
    }

    h.runtime
        .force_start(&intercept, None, Some(&world))
        .expect("force start");

    assert_eq!(
        h.server.player_world(p1).as_deref(),
        Some("skywars_lobby"),
        "departed p1 must remain in skywars_lobby"
    );
    assert_eq!(
        h.server.get_player(p1).unwrap().gamemode,
        GameMode::Adventure,
        "departed p1 must NOT be switched to Survival in lobby"
    );
    assert!(
        h.server.get_player_slot(p1, HOTBAR_START).is_none(),
        "departed p1 must NOT be equipped with SkyWars kit in lobby"
    );
    assert!(
        replay.started.lock().is_empty(),
        "ReplayApi::start_recording must be skipped if match already ended/finalized before step 5"
    );

    // Part B: 3-player match where p1 departs mid-`launch_match_go`, leaving p2 & p3 Active ->
    // p1 gets NO Survival/kit in lobby, while p2 & p3 get Survival, kits, and Replay starts!
    let h3 = Harness::new(ServerLanguage::En);
    let replay3 = Arc::new(MockReplay::default());
    h3.services
        .register(Arc::clone(&replay3) as Arc<dyn ReplayApi>);

    let a = h3.add_player("DepartThree", 10);
    let b = h3.add_player("ActiveB", 11);
    let c = h3.add_player("ActiveC", 12);
    for &u in &[a, b, c] {
        assert!(h3.runtime.join_skywars_mode(
            h3.server.as_ref(),
            &h3.services,
            u,
            SkywarsMode::SoloNormal
        ));
    }
    let world3 = h3.runtime.player_match_world(a).unwrap();

    let intercept3 = InterceptServer::new(Arc::clone(&h3.server));
    {
        let srv_inner = Arc::clone(&h3.server);
        let w_expected = world3.clone();
        intercept3.set_hook(move |tag| {
            if tag == format!("clear_world_containers:{w_expected}") {
                let _ = srv_inner.transfer_player_world(
                    a,
                    "skywars_lobby",
                    Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
                );
            }
        });
    }
    h3.runtime
        .force_start(&intercept3, None, Some(&world3))
        .expect("force start 3p");

    assert_eq!(h3.server.get_player(a).unwrap().gamemode, GameMode::Adventure);
    assert!(h3.server.get_player_slot(a, HOTBAR_START).is_none());
    assert_eq!(h3.server.get_player(b).unwrap().gamemode, GameMode::Survival);
    assert_eq!(h3.server.get_player(c).unwrap().gamemode, GameMode::Survival);
    assert!(h3.server.get_player_slot(b, HOTBAR_START).is_some());
    assert!(h3.server.get_player_slot(c, HOTBAR_START).is_some());
    assert_eq!(replay3.started.lock().len(), 1);
}

#[test]
fn deep_p0_2_join_in_flight_defers_countdown_and_survives_concurrent_forcestart() {
    // Part A: `Countdown -> 0` defers while `joining_in_flight > 0` and launches cleanly once
    // transfer completes (`joining_in_flight == 0`).
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("CdA", 1);
    let p2 = h.add_player("CdB", 2);
    let p3 = h.add_player("CdLate", 3);

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    let world = h.runtime.player_match_world(p1).unwrap();
    let mid = h.runtime.state.lock().world_match[&world];

    // Advance countdown to 1 tick remaining!
    h.tick_n(199);
    assert_eq!(h.runtime.live_counts(), (0, 2));

    let saw_deferred = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let intercept = InterceptServer::new(Arc::clone(&h.server));
    {
        let rt = Arc::clone(&h.runtime);
        let srv_inner = Arc::clone(&h.server);
        let flag = Arc::clone(&saw_deferred);
        let w_expected = world.clone();
        intercept.set_hook(move |tag| {
            if tag == format!("transfer_player_world:{p3}:{w_expected}") {
                // Simulate 20 Hz tick hitting `Countdown -> 0` while p3 is mid-transfer!
                assert!(rt.state.lock().matches[&mid].joining_in_flight > 0);
                rt.tick(srv_inner.as_ref());
                let still_cd = matches!(
                    rt.state.lock().matches[&mid].phase,
                    MatchPhase::Countdown { ticks_remaining: 1 }
                );
                flag.store(still_cd, std::sync::atomic::Ordering::SeqCst);
            }
        });
    }

    assert!(h.runtime.join_skywars_mode(
        &intercept,
        &h.services,
        p3,
        SkywarsMode::SoloNormal
    ));
    assert!(
        saw_deferred.load(std::sync::atomic::Ordering::SeqCst),
        "Countdown -> 0 must defer while joining_in_flight > 0"
    );
    assert_eq!(
        h.runtime.state.lock().matches[&mid].joining_in_flight, 0,
        "joining_in_flight must return to 0 after join completes"
    );

    // Next tick launches ALL 3 players cleanly!
    h.tick_n(1);
    assert_eq!(h.runtime.live_counts(), (3, 0));
    for &u in &[p1, p2, p3] {
        assert_eq!(h.server.get_player(u).unwrap().gamemode, GameMode::Survival);
    }

    // Part B: `/sw forcestart` fires while p3 is mid-transfer inside `join_skywars_mode` ->
    // p3's cage MUST be cleared (NOT rebuilt!) and p3 MUST end up in Survival with kit!
    let h2 = Harness::new(ServerLanguage::En);
    let f1 = h2.add_player("ForceA", 10);
    let f2 = h2.add_player("ForceB", 11);
    let f3 = h2.add_player("ForceJoiner", 12);
    h2.runtime
        .storage
        .set_selected_kit(f3, "ForceJoiner", SkywarsKit::Knight);

    assert!(h2.runtime.join_skywars_mode(
        h2.server.as_ref(),
        &h2.services,
        f1,
        SkywarsMode::SoloNormal
    ));
    assert!(h2.runtime.join_skywars_mode(
        h2.server.as_ref(),
        &h2.services,
        f2,
        SkywarsMode::SoloNormal
    ));
    let w2 = h2.runtime.player_match_world(f1).unwrap();
    let mid2 = h2.runtime.state.lock().world_match[&w2];
    let tpl2 = h2.runtime.config.read().arenas[0].clone();

    let intercept2 = InterceptServer::new(Arc::clone(&h2.server));
    {
        let rt = Arc::clone(&h2.runtime);
        let srv_inner = Arc::clone(&h2.server);
        let w_expected = w2.clone();
        intercept2.set_hook(move |tag| {
            if tag == format!("transfer_player_world:{f3}:{w_expected}") {
                // Admin runs `/sw forcestart` RIGHT as f3 is mid-transfer!
                rt.force_start(srv_inner.as_ref(), None, Some(&w_expected))
                    .expect("concurrent forcestart");
            }
        });
    }

    assert!(h2.runtime.join_skywars_mode(
        &intercept2,
        &h2.services,
        f3,
        SkywarsMode::SoloNormal
    ));
    assert_eq!(h2.runtime.state.lock().matches[&mid2].joining_in_flight, 0);
    assert_eq!(h2.runtime.live_counts(), (3, 0));
    assert_eq!(
        h2.server.get_player(f3).unwrap().gamemode,
        GameMode::Survival,
        "mid-transfer joiner raced by /sw forcestart must end up in Survival, not Adventure"
    );
    assert_eq!(
        h2.server.get_player_slot(f3, HOTBAR_START).unwrap().item_id,
        283,
        "mid-transfer joiner raced by /sw forcestart must receive their chosen Knight kit"
    );
    for pos in cage_block_positions(&tpl2.spawns[2]) {
        assert_eq!(
            h2.server.get_block_in(&w2, pos),
            BlockState::AIR,
            "mid-transfer joiner raced by /sw forcestart must NOT remain trapped in glass cage at {pos:?}"
        );
    }

    // Part C: Transfer failure MUST still decrement `joining_in_flight` back to 0!
    let h3 = Harness::new(ServerLanguage::En);
    let t1 = h3.add_player("TfA", 20);
    let t2 = h3.add_player("TfB", 21);
    let t3 = h3.add_player("TfFail", 22);
    assert!(h3.runtime.join_skywars_mode(
        h3.server.as_ref(),
        &h3.services,
        t1,
        SkywarsMode::SoloNormal
    ));
    assert!(h3.runtime.join_skywars_mode(
        h3.server.as_ref(),
        &h3.services,
        t2,
        SkywarsMode::SoloNormal
    ));
    let w3 = h3.runtime.player_match_world(t1).unwrap();
    let mid3 = h3.runtime.state.lock().world_match[&w3];
    let intercept3 = InterceptServer::new(Arc::clone(&h3.server));
    intercept3.fail_transfer_for(t3);
    assert!(!h3.runtime.join_skywars_mode(
        &intercept3,
        &h3.services,
        t3,
        SkywarsMode::SoloNormal
    ));
    assert_eq!(
        h3.runtime.state.lock().matches[&mid3].joining_in_flight, 0,
        "failed transfer must still decrement joining_in_flight back to 0"
    );
    h3.tick_n(200);
    assert_eq!(h3.runtime.live_counts(), (2, 0));
}

#[test]
fn deep_p1_2_close_window_before_clear_inventory_and_block_non_gui_container_clicks() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("ChestA", 1);
    let p2 = h.add_player("ChestB", 2);
    let p3 = h.add_player("ChestC", 3);
    let ext_spec = h.add_player("ChestSpec", 4);
    let lobby_player = h.add_player("LobbyGuy", 5);

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));

    // 1. Waiting cage: ALL non-SkyWars-GUI windows (0, 50, 51, 52) MUST be cancelled!
    for wid in [0u8, 50, 51, 52] {
        let mut click = InventoryClickEvent {
            uuid: p1,
            window_id: wid,
            slot: 0,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.events.fire(&mut click);
        assert!(
            click.cancelled,
            "Waiting player click on non-GUI window_id {wid} must be cancelled"
        );
    }

    // Lobby player outside SkyWars: clicking window_id 0 or Lobby Switcher (41) MUST NOT be cancelled!
    for wid in [0u8, 41] {
        let mut click = InventoryClickEvent {
            uuid: lobby_player,
            window_id: wid,
            slot: 0,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.events.fire(&mut click);
        assert!(
            !click.cancelled,
            "Lobby player outside SkyWars must not have window_id {wid} cancelled"
        );
    }

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p3,
        SkywarsMode::SoloNormal
    ));
    let world = h.runtime.player_match_world(p1).unwrap();

    // 2. Verify `launch_match_go` calls `close_window(uuid, 0)` BEFORE `clear_inventory(uuid)`!
    let intercept = InterceptServer::new(Arc::clone(&h.server));
    h.runtime
        .force_start(&intercept, None, Some(&world))
        .expect("force start");
    let go_log = intercept.take_call_log();
    for &u in &[p1, p2, p3] {
        let close_idx = go_log
            .iter()
            .position(|e| e == &format!("close_window:{u}:0"))
            .unwrap_or_else(|| panic!("missing close_window:{u}:0 in launch_match_go: {go_log:?}"));
        let clear_idx = go_log
            .iter()
            .position(|e| e == &format!("clear_inventory:{u}"))
            .unwrap_or_else(|| {
                panic!("missing clear_inventory:{u} in launch_match_go: {go_log:?}")
            });
        assert!(
            close_idx < clear_idx,
            "launch_match_go must call close_window(0) before clear_inventory for {u}: {go_log:?}"
        );
    }

    // 3. Active alive player: window_id 0, 50 (world chest), 51 (ender chest), 52 (crafting table)
    //    MUST all be allowed!
    for wid in [0u8, 50, 51, 52] {
        let mut click = InventoryClickEvent {
            uuid: p1,
            window_id: wid,
            slot: 0,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.events.fire(&mut click);
        assert!(
            !click.cancelled,
            "Active alive player must be allowed to click window_id {wid}"
        );
    }

    // 4. Non-death `eliminate_player` path (void fall) calls `close_window(0)` BEFORE `clear_inventory`!
    h.runtime
        .eliminate_player(&intercept, p3, None, DamageCause::Void, false, true);
    let elim_log = intercept.take_call_log();
    let e_close = elim_log
        .iter()
        .position(|e| e == &format!("close_window:{p3}:0"))
        .expect("eliminate_player must call close_window(0)");
    let e_clear = elim_log
        .iter()
        .position(|e| e == &format!("clear_inventory:{p3}"))
        .expect("eliminate_player must call clear_inventory via equip_spectator_tools");
    assert!(e_close < e_clear);

    // Eliminated spectator & external spectator: ALL non-GUI windows (0, 50, 51, 52) MUST be cancelled!
    assert!(h.runtime.spectate_player(
        h.server.as_ref(),
        &h.services,
        ext_spec,
        "ChestA"
    ));
    for &spec in &[p3, ext_spec] {
        for wid in [0u8, 50, 51, 52] {
            let mut click = InventoryClickEvent {
                uuid: spec,
                window_id: wid,
                slot: 0,
                button: 0,
                mode: 0,
                clicked_item: None,
                cancelled: false,
            };
            h.events.fire(&mut click);
            assert!(
                click.cancelled,
                "Spectator click on non-GUI window_id {wid} must be cancelled"
            );
        }
    }

    // 5. Ending match (even for alive winner p1!): ALL non-GUI windows (0, 50, 51, 52) MUST be cancelled!
    h.runtime.eliminate_player(
        h.server.as_ref(),
        p2,
        Some(p1),
        DamageCause::Void,
        false,
        true,
    );
    for wid in [0u8, 50, 51, 52] {
        let mut click = InventoryClickEvent {
            uuid: p1,
            window_id: wid,
            slot: 0,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.events.fire(&mut click);
        assert!(
            click.cancelled,
            "Ending match player click on window_id {wid} must be cancelled"
        );
    }

    // 6. `reset_player_state` (via `return_player_to_lobby`) calls `close_window(0)` BEFORE `clear_inventory`!
    h.runtime.return_player_to_lobby(&intercept, p1);
    let reset_log = intercept.take_call_log();
    let r_close = reset_log
        .iter()
        .position(|e| e == &format!("close_window:{p1}:0"))
        .expect("reset_player_state must call close_window(0)");
    let r_clear = reset_log
        .iter()
        .position(|e| e == &format!("clear_inventory:{p1}"))
        .expect("reset_player_state must call clear_inventory");
    assert!(r_close < r_clear);
}

#[test]
fn deep_p1_3_tnt_match_id_validation_and_orphaned_entity_cleanup() {
    let h = Harness::new(ServerLanguage::En);
    {
        let mut cfg = h.runtime.config.write();
        cfg.arenas.truncate(1);
        cfg.max_instances_per_map = 1;
    }

    let p1 = h.add_player("TntA", 1);
    let p2 = h.add_player("TntB", 2);
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(200); // GO!
    let world = h.runtime.player_match_world(p1).unwrap();
    let old_mid = h.runtime.state.lock().world_match[&world];

    // Part A: If match ends/finalizes while `spawn_skywars_tnt` is in-flight during `on_block_place`,
    // the spawned TNT entity MUST be despawned immediately instead of leaking orphaned!
    h.server
        .set_player_slot(p1, HOTBAR_START, Some(ItemStack::new(46, 1, 0)));
    h.server.set_held_slot(p1, 0);

    let intercept = InterceptServer::new(Arc::clone(&h.server));
    {
        let rt = Arc::clone(&h.runtime);
        let srv_inner = Arc::clone(&h.server);
        let w_expected = world.clone();
        intercept.set_hook(move |tag| {
            if tag.starts_with(&format!("spawn_object:{w_expected}:{OBJECT_TYPE_PRIMED_TNT}:")) {
                // Match gets force-stopped between `spawn_skywars_tnt` and re-locking state!
                let _ = rt.force_stop(srv_inner.as_ref(), None, Some(&w_expected));
            }
        });
    }
    let mut place_tnt = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 66, 0),
        placed_against: BlockPos::new(0, 65, 0),
        new_state: BlockState::new(BLOCK_TNT, 0),
        cancelled: false,
    };
    h.runtime.on_block_place(&intercept, &mut place_tnt);
    assert!(place_tnt.cancelled);
    let log = intercept.take_call_log();
    assert!(
        log.iter()
            .any(|e| e.starts_with(&format!("despawn_entity:{world}:"))),
        "orphaned primed TNT entity must be immediately despawned when match ended mid-spawn: {log:?}"
    );
    assert!(
        h.server.active_objects().is_empty(),
        "no orphaned TNT entity may remain active in MockServerHandle"
    );

    // Part B: Start a brand-new match in the SAME recycled arena world (`new_mid != old_mid`).
    // Applying a stale `TntDetonation` carrying `old_mid` MUST be completely ignored!
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(200); // GO!
    assert_eq!(
        h.runtime.player_match_world(p1).as_deref(),
        Some(world.as_str())
    );
    let new_mid = h.runtime.state.lock().world_match[&world];
    assert_ne!(new_mid, old_mid);

    let target_block = BlockPos::new(0, 66, 0);
    h.server
        .set_block_in(&world, target_block, BlockState::new(4, 0));
    let _ = h.server.teleport_player(p2, Location::new(1.0, 66.0, 0.5, 0.0, 0.0, true));
    h.server.clear_recorded();

    h.runtime.apply_tnt_detonation(
        h.server.as_ref(),
        TntDetonation {
            match_id: old_mid,
            owner: p1,
            world: world.clone(),
            pos: Location::new(0.5, 66.5, 0.5, 0.0, 0.0, false),
        },
    );
    assert_eq!(
        h.server.get_block_in(&world, target_block),
        BlockState::new(4, 0),
        "stale TntDetonation from old match_id must NOT destroy blocks in recycled arena"
    );
    assert!(
        h.server.damages().is_empty(),
        "stale TntDetonation from old match_id must NOT damage players in recycled arena"
    );
}

#[test]
fn deep_p1_4_pearl_impact_validates_match_id_and_player_world() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("PearlOwner", 1);
    let p2 = h.add_player("PearlOpp", 2);
    // EnderMastery is locked & disabled by default, so any erroneously applied impact deals 5.0 damage.
    assert!(
        !h.runtime
            .storage
            .effective_enabled_perks(p1, &h.runtime.config.read().perk_unlock_games)
            .contains(&SkywarsPerk::EnderMastery)
    );

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloInsane
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloInsane
    ));
    h.tick_n(200); // GO!
    let world = h.runtime.player_match_world(p1).unwrap();
    let mid = h.runtime.state.lock().world_match[&world];
    let start_loc = Location::new(10.5, 66.0, 10.5, 0.0, 0.0, true);
    let landing_loc = Location::new(0.5, 67.0, 0.5, 0.0, 0.0, false);
    let _ = h.server.teleport_player(p1, start_loc);

    // 1. Stale `match_id` (`mid + 999`) MUST NOT teleport or damage `p1`!
    h.server.clear_recorded();
    h.runtime.apply_pearl_impact(
        h.server.as_ref(),
        PearlImpact {
            match_id: mid + 999,
            owner: p1,
            world: world.clone(),
            landing: landing_loc,
        },
    );
    assert!(h.server.teleports().is_empty());
    assert!(h.server.damages().is_empty());

    // 2. Matching `match_id` while `server.player_world(p1)` is NOT `impact.world` ->
    //    MUST NOT teleport or damage `p1`!
    //    Simulate player in another world without detaching match entry (e.g. mid-transfer race):
    let mut moved = h.server.get_player(p1).unwrap();
    moved.world = "skywars_lobby".to_string();
    h.server.add_player(moved);
    h.server.clear_recorded();

    h.runtime.apply_pearl_impact(
        h.server.as_ref(),
        PearlImpact {
            match_id: mid,
            owner: p1,
            world: world.clone(),
            landing: landing_loc,
        },
    );
    assert!(
        h.server.teleports().is_empty(),
        "pearl impact must not teleport player who is no longer in impact.world"
    );
    assert!(
        h.server.damages().is_empty(),
        "pearl impact must not damage player who is no longer in impact.world"
    );
}

#[test]
fn deep_p1_5_async_coalesced_storage_flush_sync_noop_kit_and_drop_durability() {
    let dir = TempDir::new().unwrap();
    let json_path = dir.path().join("skywars.json");
    let u = Uuid::new_v4();

    {
        let storage = SkywarsStorage::new(json_path.clone());

        // 1. No-op `set_selected_kit` to Default for unseen player -> does NOT dirty or write disk!
        storage.set_selected_kit(u, "Alice", SkywarsKit::Default);
        assert!(!storage.is_dirty());
        storage.flush_sync().unwrap();
        assert_eq!(storage.disk_write_count(), 0);
        assert!(!json_path.exists());

        // 2. Changing kit to Knight -> persists on `flush_sync()`!
        storage.set_selected_kit(u, "Alice", SkywarsKit::Knight);
        storage.flush_sync().unwrap();
        let writes_after_knight = storage.disk_write_count();
        assert_eq!(writes_after_knight, 1);

        // 3. Repeated identical `set_selected_kit(..., Knight)` calls -> ZERO dirtying & ZERO writes!
        for _ in 0..25 {
            storage.set_selected_kit(u, "Alice", SkywarsKit::Knight);
        }
        assert!(!storage.is_dirty());
        storage.flush_sync().unwrap();
        assert_eq!(
            storage.disk_write_count(),
            writes_after_knight,
            "no-op set_selected_kit must not dirty or trigger disk writes"
        );

        // 4. Rapid burst of 100 mutations coalesces into far fewer disk writes while preserving
        //    100% exact final state after `flush_sync()`!
        let unlock_cfg = PerkUnlockGamesConfig::default();
        for _ in 0..100 {
            storage.record_win(u, "Alice", &unlock_cfg);
        }
        storage.flush_sync().unwrap();
        let writes_after_burst = storage.disk_write_count();
        assert!(
            writes_after_burst <= 10,
            "100 burst mutations must coalesce into <= 10 disk writes, got {writes_after_burst}"
        );

        // 5. Mutate once more and rely purely on `Drop` (NO `flush_sync`, NO sleep!) to flush!
        storage.set_selected_kit(u, "Alice", SkywarsKit::Pyro);
        storage.record_elimination((Uuid::new_v4(), "Bob"), Some((u, "Alice")), true, &unlock_cfg);
    }

    // Reload cleanly from disk with zero sleeps!
    let reloaded = SkywarsStorage::new(json_path);
    reloaded.load().unwrap();
    let stats = reloaded.get_or_default(u, "Alice");
    assert_eq!(stats.wins, 100);
    assert_eq!(stats.games_played, 100);
    assert_eq!(stats.kills, 1);
    assert_eq!(stats.selected_kit, SkywarsKit::Pyro);

    // 6. Verify `SkywarsPlugin::on_disable` calls `flush_sync()` so persisted JSON is durable
    //    immediately on disable even while `Arc<SkywarsRuntime>` is still alive!
    let h = Harness::new(ServerLanguage::En);
    let p_dis = h.add_player("DisableFlush", 1);
    h.runtime
        .storage
        .set_selected_kit(p_dis, "DisableFlush", SkywarsKit::Scout);
    let unlock_cfg = h.runtime.config.read().perk_unlock_games.clone();
    h.runtime.storage.record_win(p_dis, "DisableFlush", &unlock_cfg);
    let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&h.server) as Arc<dyn ServerHandle>;
    let ctx = PluginContext {
        plugin_id: h.plugin.metadata().id,
        data_dir: h._dir.path().to_path_buf(),
        server: Arc::clone(&server_dyn),
        events: Arc::clone(&h.events),
        commands: Arc::clone(&h._commands),
        scheduler: Arc::clone(&h.scheduler),
        permissions: Arc::clone(&h.permissions) as Arc<dyn PermissionProvider>,
        bungee: BungeeApi::new(server_dyn),
        services: Arc::clone(&h.services),
    };
    h.plugin.on_disable(&ctx).expect("disable flushes storage");
    let reloaded_dis = SkywarsStorage::new(h.runtime.storage.path());
    reloaded_dis.load().unwrap();
    assert_eq!(reloaded_dis.selected_kit(p_dis), SkywarsKit::Scout);
    assert_eq!(reloaded_dis.wins_and_kills(p_dis), (1, 0));
}

#[test]
fn deep_p1_solo_normal_island_bundle_guarantees_at_least_36_bridge_blocks() {
    for stage in [RefillStage::Initial, RefillStage::Refill1] {
        let mut rng = SkywarsRng::new(0x5EED_1234_ABCD_EF01 ^ (stage as u64));
        for trial in 0..500 {
            let chests = generate_island_loot_bundle(SkywarsMode::SoloNormal, stage, &mut rng);
            let block_stacks: Vec<i32> = chests
                .into_iter()
                .flat_map(|c| c.into_iter().flatten())
                .filter(|it| matches!(it.item_id, 4 | 5)) // Cobblestone or Oak Planks
                .map(|it| i32::from(it.count))
                .collect();
            let total_blocks: i32 = block_stacks.iter().sum();
            assert!(
                block_stacks.len() >= 2,
                "Solo Normal {stage:?} trial {trial} must include both primary & guaranteed secondary block stacks: {block_stacks:?}"
            );
            assert!(
                total_blocks >= 36,
                "Solo Normal {stage:?} trial {trial} must guarantee >= 36 bridge blocks, got {total_blocks} ({block_stacks:?})"
            );
        }
    }
}

#[test]
fn deep_p2_1_pearl_landing_slab_chest_fallback_and_none_when_encased() {
    let mock = MockServerHandle::new();
    let dir = TempDir::new().unwrap();
    let _ = mock.load_world("sw_pearl", dir.path(), "empty");
    let bounds = ArenaBoundsConfig::default();

    // Fill a 7x7x7 solid stone cube around the raw landing area `(0, 66, 0)` so raw/last_air/prev
    // and the 5x5 local search all fail and fall back to `fallback_owner`.
    let stone = BlockState::new(1, 0);
    for x in -4..=4 {
        for y in 62..=72 {
            for z in -4..=4 {
                mock.set_block_in("sw_pearl", BlockPos::new(x, y, z), stone);
            }
        }
    }

    // Place a chest (54) / slab (44) / carpet (171) under the owner at `(20, 66, 20)` with AIR above!
    for (block_id, owner_y) in [(54u16, 66.875), (44, 66.5), (171, 66.0625)] {
        mock.set_block_in("sw_pearl", BlockPos::new(20, 66, 20), BlockState::new(block_id, 0));
        let resolved = crate::pearl::resolve_safe_pearl_landing(
            "sw_pearl",
            &bounds,
            (0.5, 66.0, 0.5),
            (0.5, 66.0, 0.5),
            (0.5, 66.0, 0.5),
            Some((20.5, owner_y, 20.5)),
            &mock,
        );
        let (lx, ly, lz) = resolved.unwrap_or_else(|| {
            panic!("owner standing on partial block {block_id} (y={owner_y}) must resolve via oy.ceil()")
        });
        assert!((lx - 20.5).abs() < 1e-6);
        assert!((ly - 67.0).abs() < 1e-6);
        assert!((lz - 20.5).abs() < 1e-6);
        assert!(crate::pearl::is_player_aabb_clear("sw_pearl", lx, ly, lz, &mock));
    }

    // Encase the owner position `(20, 66..=69, 20)` in solid stone too -> MUST return `None`
    // (cancel teleport cleanly instead of suffocating the player inside solid blocks!).
    for y in 66..=69 {
        mock.set_block_in("sw_pearl", BlockPos::new(20, y, 20), stone);
    }
    let encased = crate::pearl::resolve_safe_pearl_landing(
        "sw_pearl",
        &bounds,
        (0.5, 66.0, 0.5),
        (0.5, 66.0, 0.5),
        (0.5, 66.0, 0.5),
        Some((20.5, 66.5, 20.5)),
        &mock,
    );
    assert!(
        encased.is_none(),
        "completely encased landing + owner must return None instead of teleporting into solid rock: {encased:?}"
    );

    // Verify `tick_match_pearls` despawns the pearl and emits ZERO impacts when resolution returns `None`.
    let owner = Uuid::new_v4();
    let eid = mock.spawn_object(
        "sw_pearl",
        OBJECT_TYPE_ENDER_PEARL,
        Location::new(0.5, 66.5, 0.5, 0.0, 0.0, false),
        (0.0, 0.0, 0.5),
        1,
    );
    let mut pearls = vec![ActiveSkywarsPearl {
        entity_id: eid,
        owner,
        pos: Location::new(0.5, 66.5, 0.5, 0.0, 0.0, false),
        vx: 0.0,
        vy: 0.0,
        vz: 0.5,
        ticks_remaining: 40,
    }];
    let impacts = crate::pearl::tick_match_pearls(
        1,
        "sw_pearl",
        &bounds,
        &mut pearls,
        &[(owner, Location::new(20.5, 66.5, 20.5, 0.0, 0.0, true))],
        &mock,
    );
    assert!(impacts.is_empty(), "unsafe landing must cancel pearl teleport");
    assert!(pearls.is_empty());
    assert!(mock.active_objects().is_empty());
}

#[test]
fn deep_p2_2_finalize_match_does_not_wipe_pending_respawn_for_players_in_newer_match() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("Mover", 1);
    let p2 = h.add_player("OldAliveA", 2);
    let p3 = h.add_player("OldAliveB", 3);
    let p4 = h.add_player("NewMatchOpp", 4);
    let p5 = h.add_player("NewMatchThird", 5);

    // Match 1 with p1, p2, p3
    for &u in &[p1, p2, p3] {
        assert!(h.runtime.join_skywars_mode(
            h.server.as_ref(),
            &h.services,
            u,
            SkywarsMode::SoloNormal
        ));
    }
    h.tick_n(200); // Match 1 GO!
    let world1 = h.runtime.player_match_world(p1).unwrap();
    let mid1 = h.runtime.state.lock().world_match[&world1];

    // p1 dies in Match 1, then clicks Play Again into Match 2 with p4 & p5!
    h.runtime.eliminate_player(
        h.server.as_ref(),
        p1,
        Some(p2),
        DamageCause::Void,
        false,
        true,
    );
    h.runtime.handle_play_again(h.server.as_ref(), p1);
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p4,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p5,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(200); // Match 2 GO!
    let world2 = h.runtime.player_match_world(p1).unwrap();
    assert_ne!(world1, world2);

    // p1 dies by melee in Match 2 -> inserts `pending_respawn[p1] = MatchSpectator { world: world2 }`!
    let mut death2 = PlayerDeathEvent {
        uuid: p1,
        killer: Some(p4),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.events.fire(&mut death2);
    assert!(h.runtime.state.lock().pending_respawn.contains_key(&p1));

    // Match 1 now finalizes! Even though p1 is still listed in Match 1's historical `participants`,
    // `finalize_match(mid1)` MUST NOT remove p1's `pending_respawn` for Match 2!
    h.runtime.finalize_match(h.server.as_ref(), mid1);
    assert!(
        h.runtime.state.lock().pending_respawn.contains_key(&p1),
        "finalize_match(old) must NOT wipe pending_respawn belonging to a player's newer match"
    );
    assert_eq!(
        h.server.player_world(p1).as_deref(),
        Some(world2.as_str()),
        "finalize_match(old) must NOT pull player out of their newer match"
    );

    let mut respawn = PlayerRespawnEvent {
        uuid: p1,
        respawn_world: "world".into(),
        respawn_location: Location::default(),
    };
    h.events.fire(&mut respawn);
    assert_eq!(respawn.respawn_world, world2);
}

#[test]
fn deep_p2_3_non_active_and_spectator_deaths_never_drop_tools() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("NoDropA", 1);
    let p2 = h.add_player("NoDropB", 2);
    let p3 = h.add_player("NoDropC", 3);
    let ext_spec = h.add_player("NoDropExtSpec", 4);

    // 1. Waiting cage death -> MUST NOT drop Waiting Kit Bow / Blaze / Bed or cursor!
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    let world = h.runtime.player_match_world(p1).unwrap();
    h.server
        .set_player_cursor_item(p1, Some(ItemStack::new(261, 1, 0)));
    let mut wait_death = PlayerDeathEvent {
        uuid: p1,
        killer: None,
        cause: DamageCause::Custom,
        death_message: Some(ChatComponent::from_legacy_str("died")),
        keep_inventory: false,
    };
    h.events.fire(&mut wait_death);
    assert!(wait_death.keep_inventory);
    assert!(wait_death.death_message.is_none());
    assert!(
        h.drops_in_world(&world).is_empty(),
        "Waiting player death must never drop waiting hotbar tools"
    );

    // Start match with p1, p2, p3
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p3,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(200); // GO!

    // Eliminate p3 into soft spectator & add external spectator `ext_spec`
    h.runtime.eliminate_player(
        h.server.as_ref(),
        p3,
        None,
        DamageCause::Void,
        false,
        true,
    );
    assert!(h.runtime.spectate_player(
        h.server.as_ref(),
        &h.services,
        ext_spec,
        "NoDropA"
    ));

    // 2. Eliminated spectator & external spectator deaths -> MUST NOT drop Compass / Paper / Bed!
    for &spec in &[p3, ext_spec] {
        let mut spec_death = PlayerDeathEvent {
            uuid: spec,
            killer: None,
            cause: DamageCause::Custom,
            death_message: Some(ChatComponent::from_legacy_str("died")),
            keep_inventory: false,
        };
        h.events.fire(&mut spec_death);
        assert!(spec_death.keep_inventory);
        assert!(spec_death.death_message.is_none());
    }
    assert!(
        h.drops_in_world(&world).is_empty(),
        "Spectator deaths must never drop spectator compass/paper/bed"
    );

    // 3. Transition match to Ending (p2 dies in void -> p1 wins). Winner death during Ending
    //    MUST NOT drop items!
    h.runtime.eliminate_player(
        h.server.as_ref(),
        p2,
        Some(p1),
        DamageCause::Void,
        false,
        true,
    );
    h.server
        .set_player_slot(p1, HOTBAR_START, Some(ItemStack::new(276, 1, 0)));
    let mut ending_death = PlayerDeathEvent {
        uuid: p1,
        killer: None,
        cause: DamageCause::Custom,
        death_message: Some(ChatComponent::from_legacy_str("died")),
        keep_inventory: false,
    };
    h.events.fire(&mut ending_death);
    assert!(ending_death.keep_inventory);
    assert!(
        h.drops_in_world(&world).is_empty(),
        "Ending-phase death must never drop items"
    );
}

#[test]
fn deep_p2_ore_auto_smelt_enforces_vanilla_pickaxe_tiers() {
    let h = Harness::new(ServerLanguage::En);
    let miner = h.add_player("Miner", 1);
    let opp = h.add_player("MinerOpp", 2);

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        miner,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        opp,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(200); // GO!
    let world = h.runtime.player_match_world(miner).unwrap();
    h.server.set_held_slot(miner, 0);

    struct OreTierCase {
        ore_block: u16,
        expected_drop: i16,
        insufficient_tools: &'static [Option<i16>],
        sufficient_tools: &'static [i16],
    }

    let cases: &[OreTierCase] = &[
        // Coal Ore (16): any pickaxe (Wood 270, Gold 285, Stone 274, Iron 257, Diamond 278)
        OreTierCase {
            ore_block: BLOCK_COAL_ORE,
            expected_drop: 263,
            insufficient_tools: &[None, Some(272)], // bare hand, stone sword
            sufficient_tools: &[270, 285, 274, 257, 278],
        },
        // Iron Ore (15): Stone+ pickaxe (274, 257, 278)
        OreTierCase {
            ore_block: BLOCK_IRON_ORE,
            expected_drop: 265,
            insufficient_tools: &[None, Some(270), Some(285)],
            sufficient_tools: &[274, 257, 278],
        },
        // Gold Ore (14): Iron+ pickaxe (257, 278)
        OreTierCase {
            ore_block: crate::kits::BLOCK_GOLD_ORE,
            expected_drop: 266,
            insufficient_tools: &[None, Some(270), Some(285), Some(274)],
            sufficient_tools: &[257, 278],
        },
        // Diamond Ore (56): Iron+ pickaxe (257, 278)
        OreTierCase {
            ore_block: BLOCK_DIAMOND_ORE,
            expected_drop: 264,
            insufficient_tools: &[None, Some(270), Some(285), Some(274)],
            sufficient_tools: &[257, 278],
        },
    ];

    let ore_pos = BlockPos::new(36, 63, 0);
    for case in cases {
        let OreTierCase {
            ore_block,
            expected_drop,
            insufficient_tools,
            sufficient_tools,
        } = *case;
        for &tool in insufficient_tools {
            h.server.despawn_dropped_items_in_world(&world);
            h.server
                .set_player_slot(miner, HOTBAR_START, tool.map(|id| ItemStack::new(id, 1, 0)));
            let mut ev = BlockBreakEvent {
                uuid: miner,
                pos: ore_pos,
                previous_state: BlockState::new(ore_block, 0),
                cancelled: false,
            };
            h.events.fire(&mut ev);
            assert!(!ev.cancelled);
            assert!(
                h.drops_in_world(&world).is_empty(),
                "ore {ore_block} broken with insufficient tool {tool:?} must drop nothing"
            );
        }

        for &tool_id in sufficient_tools {
            h.server.despawn_dropped_items_in_world(&world);
            h.server
                .set_player_slot(miner, HOTBAR_START, Some(ItemStack::new(tool_id, 1, 0)));
            let mut ev = BlockBreakEvent {
                uuid: miner,
                pos: ore_pos,
                previous_state: BlockState::new(ore_block, 0),
                cancelled: false,
            };
            h.events.fire(&mut ev);
            assert!(!ev.cancelled);
            let drops = h.drops_in_world(&world);
            assert!(
                drops.iter().any(|d| d.item.item_id == expected_drop),
                "ore {ore_block} broken with sufficient pickaxe {tool_id} must auto-smelt to {expected_drop}"
            );
        }
    }
}

#[test]
fn reaudit_p0_2_land_death_cursor_drops_once_and_void_death_cursor_drops_zero() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("LandVictim", 1);
    let p2 = h.add_player("VoidVictim", 2);
    let p3 = h.add_player("Survivor", 3);

    for &u in &[p1, p2, p3] {
        assert!(h.runtime.join_skywars_mode(
            h.server.as_ref(),
            &h.services,
            u,
            SkywarsMode::SoloNormal
        ));
    }
    h.tick_n(200); // GO!
    let world = h.runtime.player_match_world(p1).unwrap();

    let intercept = InterceptServer::new(Arc::clone(&h.server));
    intercept.enable_cursor_return_on_close();

    // 1. Land death with ALL 36 inventory slots (9..45) + 4 armor slots (5..9) filled AND a
    //    distinct cursor item (5 Emeralds, ID 388): MUST drop EXACTLY 1 copy of the cursor item
    //    (0 duplicates) and wipe both inventory (including slot 9) and cursor cleanly!
    for slot in 5..45 {
        h.server
            .set_player_slot(p1, slot, Some(ItemStack::new(4, 64, 0))); // Cobblestone in all 40 slots
    }
    h.server
        .set_player_cursor_item(p1, Some(ItemStack::new(388, 5, 0))); // 5 Emeralds on cursor
    h.server.despawn_dropped_items_in_world(&world);

    let mut land_death = PlayerDeathEvent {
        uuid: p1,
        killer: Some(p3),
        cause: DamageCause::Melee,
        death_message: Some(ChatComponent::from_legacy_str("died")),
        keep_inventory: false,
    };
    h.runtime.on_player_death(&intercept, &mut land_death);

    let land_drops = h.drops_in_world(&world);
    let emerald_drops: Vec<_> = land_drops
        .iter()
        .filter(|d| d.item.item_id == 388)
        .collect();
    assert_eq!(
        emerald_drops.len(),
        1,
        "land death with full 36-slot inventory must drop EXACTLY 1 copy of cursor item (0 duplicates), got {emerald_drops:?}"
    );
    assert_eq!(emerald_drops[0].item.count, 5);
    assert_eq!(
        land_drops.len(),
        41,
        "expected 40 inventory/armor drops + 1 cursor drop = 41 total"
    );
    assert!(
        h.server.get_player_cursor_item(p1).is_none(),
        "cursor item must be empty after land death"
    );
    assert!(
        h.server
            .get_player_inventory(p1)
            .into_iter()
            .flatten()
            .all(|it| it.is_empty()),
        "all inventory slots (including slot 9) must be empty after land death"
    );
    let land_log = intercept.take_call_log();
    let c1 = land_log
        .iter()
        .position(|e| e == &format!("clear_inventory:{p1}"))
        .expect("first clear_inventory");
    let cw = land_log
        .iter()
        .position(|e| e == &format!("close_window:{p1}:0"))
        .expect("close_window(0)");
    let c2 = land_log
        .iter()
        .rposition(|e| e == &format!("clear_inventory:{p1}"))
        .expect("second clear_inventory");
    assert!(
        c1 < cw && cw < c2,
        "on_player_death must call clear_inventory -> close_window(0) -> clear_inventory: {land_log:?}"
    );

    // 2. Void death with ALL 36 inventory slots + 4 armor slots filled AND a cursor item:
    //    MUST drop 0 items total (0 leaked cursor overflow drops) and wipe inventory + cursor!
    for slot in 5..45 {
        h.server
            .set_player_slot(p2, slot, Some(ItemStack::new(4, 64, 0)));
    }
    h.server
        .set_player_cursor_item(p2, Some(ItemStack::new(388, 7, 0)));
    h.server.despawn_dropped_items_in_world(&world);

    let mut void_death = PlayerDeathEvent {
        uuid: p2,
        killer: Some(p3),
        cause: DamageCause::Void,
        death_message: Some(ChatComponent::from_legacy_str("fell into void")),
        keep_inventory: false,
    };
    h.runtime.on_player_death(&intercept, &mut void_death);

    let void_drops = h.drops_in_world(&world);
    assert!(
        void_drops.is_empty(),
        "void death must drop 0 items even with full 36-slot inventory + cursor item, got {void_drops:?}"
    );
    assert!(
        h.server.get_player_cursor_item(p2).is_none(),
        "cursor item must be empty after void death"
    );
    assert!(
        h.server
            .get_player_inventory(p2)
            .into_iter()
            .flatten()
            .all(|it| it.is_empty()),
        "all inventory slots (including slot 9) must be empty after void death"
    );
}

#[test]
fn reaudit_p1_1_storage_shutdown_and_flush_and_plugin_on_disable_lifecycle() {
    // 1. `SkywarsStorage::shutdown_and_flush()` joins worker thread cleanly, flushes prior
    //    mutations, and persists any subsequent mutations synchronously!
    let dir = TempDir::new().unwrap();
    let json_path = dir.path().join("skywars.json");
    let u = Uuid::new_v4();
    let storage = SkywarsStorage::new(json_path.clone());
    assert!(
        storage.is_worker_alive(),
        "background worker thread must be running before shutdown_and_flush"
    );

    let unlock_cfg = PerkUnlockGamesConfig::default();
    storage.set_selected_kit(u, "Alice", SkywarsKit::Knight);
    storage.record_win(u, "Alice", &unlock_cfg);
    storage.shutdown_and_flush();
    assert!(
        !storage.is_worker_alive(),
        "shutdown_and_flush must cleanly join and clear the background worker thread"
    );
    assert!(!storage.is_dirty());

    // Subsequent mutation AFTER shutdown_and_flush() must persist synchronously without flush_sync()!
    storage.set_selected_kit(u, "Alice", SkywarsKit::Scout);
    storage.record_elimination((Uuid::new_v4(), "Bob"), Some((u, "Alice")), true, &unlock_cfg);
    assert!(!storage.is_dirty());
    // Idempotent second call must be a safe no-op.
    storage.shutdown_and_flush();

    let reloaded = SkywarsStorage::new(json_path);
    reloaded.load().unwrap();
    let stats = reloaded.get_or_default(u, "Alice");
    assert_eq!(stats.selected_kit, SkywarsKit::Scout);
    assert_eq!(stats.wins, 1);
    assert_eq!(stats.games_played, 1);
    assert_eq!(stats.kills, 1);

    // 2. `SkywarsPlugin::on_disable` removes `Arc<dyn SkywarsApi>`, joins storage worker thread,
    //    and clears `runtime.services` (`None`)!
    let h = Harness::new(ServerLanguage::En);
    assert!(h.services.get::<Arc<dyn SkywarsApi>>().is_some());
    assert!(h.runtime.attached_services().is_some());
    assert!(h.runtime.storage.is_worker_alive());

    let p = h.add_player("LifecycleUser", 1);
    h.runtime.storage.record_win(p, "LifecycleUser", &unlock_cfg);

    let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&h.server) as Arc<dyn ServerHandle>;
    let ctx = PluginContext {
        plugin_id: h.plugin.metadata().id,
        data_dir: h._dir.path().to_path_buf(),
        server: Arc::clone(&server_dyn),
        events: Arc::clone(&h.events),
        commands: Arc::clone(&h._commands),
        scheduler: Arc::clone(&h.scheduler),
        permissions: Arc::clone(&h.permissions) as Arc<dyn PermissionProvider>,
        bungee: BungeeApi::new(server_dyn),
        services: Arc::clone(&h.services),
    };
    h.plugin.on_disable(&ctx).expect("on_disable succeeds");

    assert!(
        h.services.get::<Arc<dyn SkywarsApi>>().is_none(),
        "on_disable must remove Arc<dyn SkywarsApi> from ctx.services"
    );
    assert!(
        h.runtime.attached_services().is_none(),
        "on_disable must clear runtime.services to None"
    );
    assert!(
        !h.runtime.storage.is_worker_alive(),
        "on_disable must call storage.shutdown_and_flush() to join the IO worker thread"
    );

    let disk_check = SkywarsStorage::new(h.runtime.storage.path());
    disk_check.load().unwrap();
    assert_eq!(disk_check.wins_and_kills(p), (1, 0));
}

#[test]
fn reaudit_p2_1_empty_waiting_finalize_guard_and_join_filter() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("Leaver", 1);
    let p2 = h.add_player("ConcurrentJoiner", 2);
    let p3 = h.add_player("FreshJoiner", 3);

    // 1. Direct guard checks: `finalize_match_if_empty_waiting` refuses when participants remain
    //    OR when `joining_in_flight > 0`, and `join_skywars_mode` skips emptying (`participants.is_empty()`)
    //    waiting arenas!
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    let world1 = h.runtime.player_match_world(p1).unwrap();
    let mid1 = h.runtime.state.lock().world_match[&world1];

    assert!(
        !h.runtime
            .finalize_match_if_empty_waiting(h.server.as_ref(), mid1),
        "must NOT finalize non-empty waiting match"
    );
    assert!(h.runtime.state.lock().matches.contains_key(&mid1));

    // Simulate an emptying waiting arena with `participants.is_empty()` and `joining_in_flight == 1`:
    {
        let mut st = h.runtime.state.lock();
        st.player_match.remove(&p1);
        let m = st.matches.get_mut(&mid1).unwrap();
        m.participants.clear();
        m.joining_in_flight = 1;
    }
    assert!(
        !h.runtime
            .finalize_match_if_empty_waiting(h.server.as_ref(), mid1),
        "must NOT finalize waiting match while joining_in_flight > 0"
    );
    assert!(h.runtime.state.lock().matches.contains_key(&mid1));

    // A new joiner `p3` must NOT attach to the emptying (`participants.is_empty()`) waiting arena!
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p3,
        SkywarsMode::SoloNormal
    ));
    let world3 = h.runtime.player_match_world(p3).unwrap();
    let mid3 = h.runtime.state.lock().world_match[&world3];
    assert_ne!(
        mid3, mid1,
        "join_skywars_mode must exclude emptying waiting arenas with participants.is_empty()"
    );

    // Once `joining_in_flight` drops to 0 and `mid1` is still empty Waiting, finalize succeeds!
    h.runtime.state.lock().matches.get_mut(&mid1).unwrap().joining_in_flight = 0;
    assert!(
        h.runtime
            .finalize_match_if_empty_waiting(h.server.as_ref(), mid1),
        "empty waiting match with joining_in_flight == 0 must finalize cleanly"
    );
    assert!(!h.runtime.state.lock().matches.contains_key(&mid1));
    assert!(h.runtime.state.lock().matches.contains_key(&mid3));

    // 2. End-to-end race hook during `handle_leave`: `p3` leaves (`empty_now = true`), and before
    //    `finalize_match_if_empty_waiting` executes, a new player `p2` enters `mid3` -> `mid3`
    //    MUST NOT be torn down!
    let intercept = InterceptServer::new(Arc::clone(&h.server));
    let rt_hook = Arc::clone(&h.runtime);
    let injected = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let injected_hook = Arc::clone(&injected);
    intercept.set_hook(move |tag| {
        if tag.starts_with("set_blocks_batch:")
            && !injected_hook.swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            let mut st = rt_hook.state.lock();
            if let Some(m) = st.matches.get_mut(&mid3) {
                let sp = m.template.spawns[1].clone();
                m.participants.push(SkywarsParticipant {
                    uuid: p2,
                    username: "ConcurrentJoiner".to_string(),
                    spawn_slot: 1,
                    spawn_loc: sp.to_location(),
                    alive: true,
                    kills: 0,
                    kit: SkywarsKit::Default,
                    last_attacker: None,
                    fall_immune_until_tick: 0,
                    placement: 0,
                    counted_game_played: false,
                });
                st.player_match.insert(p2, mid3);
            }
        }
    });

    h.runtime.handle_leave(&intercept, p3);
    assert!(
        injected.load(std::sync::atomic::Ordering::Acquire),
        "hook must have fired before finalize_match_if_empty_waiting"
    );
    assert!(
        h.runtime.state.lock().matches.contains_key(&mid3),
        "handle_leave must NOT tear down waiting match after a new player joined before finalize check"
    );
    assert!(
        h.runtime.is_in_skywars(p2),
        "newly joined player p2 must remain safely in mid3"
    );
}

#[test]
fn reaudit_p2_2_right_clicking_crafting_table_with_ender_pearl_opens_table() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("Crafter", 1);
    let p2 = h.add_player("Opponent", 2);

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(200); // GO!
    let world = h.runtime.player_match_world(p1).unwrap();
    let mid = h.runtime.state.lock().world_match[&world];

    let table_pos = BlockPos::new(10, 65, 10);
    h.server
        .set_block_in(&world, table_pos, BlockState::new(58, 0)); // CRAFTING_TABLE (58)
    h.server
        .set_player_slot(p1, HOTBAR_START, Some(ItemStack::new(368, 4, 0)));
    h.server.set_held_slot(p1, 0);

    // 1. Non-sneaking right-click on Crafting Table (58) while holding Ender Pearl ->
    //    MUST NOT cancel event and MUST NOT consume or launch pearl!
    h.server.set_player_sneaking(p1, false);
    let mut ev = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(368, 4, 0)),
        clicked_block: Some(table_pos),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut ev);
    assert!(
        !ev.cancelled,
        "non-sneaking right-click on CRAFTING_TABLE (58) while holding Ender Pearl must open table"
    );
    assert_eq!(
        h.server.get_player_slot(p1, HOTBAR_START).unwrap().count,
        4,
        "Ender Pearl count must stay unchanged when opening Crafting Table"
    );
    assert!(
        h.runtime.state.lock().matches[&mid].active_pearls.is_empty(),
        "no Ender Pearl may be thrown when right-clicking Crafting Table without sneaking"
    );

    // 2. Sneaking right-click on Crafting Table (58) while holding Ender Pearl ->
    //    DOES consume and launch the pearl!
    h.server.set_player_sneaking(p1, true);
    let mut sneak_ev = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(368, 4, 0)),
        clicked_block: Some(table_pos),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut sneak_ev);
    assert!(
        sneak_ev.cancelled,
        "sneak + right-click on CRAFTING_TABLE (58) with Ender Pearl must throw pearl"
    );
    assert_eq!(
        h.server.get_player_slot(p1, HOTBAR_START).unwrap().count,
        3
    );
    assert_eq!(h.runtime.state.lock().matches[&mid].active_pearls.len(), 1);
}

// ================================================================================================
// 9. Match-Count Perk Unlock Progression, Default-OFF, Anti-Farm Accounting & Legacy Masking
// ================================================================================================

#[test]
fn perk_unlock_thresholds_defaults_and_partial_toml_override() {
    let def = PerkUnlockGamesConfig::default();
    assert_eq!(def.required_games(SkywarsPerk::Nourishment), 3);
    assert_eq!(def.required_games(SkywarsPerk::ArrowRecovery), 5);
    assert_eq!(def.required_games(SkywarsPerk::Juggernaut), 10);
    assert_eq!(def.required_games(SkywarsPerk::BlazingArrows), 20);
    assert_eq!(def.required_games(SkywarsPerk::EnderMastery), 30);
    assert_eq!(def.required_games(SkywarsPerk::Bulldozer), 50);

    // GUI 92 slot ordering strictly matches unlock progression order
    let gui_order: Vec<SkywarsPerk> = PERK_GUI_SLOTS.iter().map(|&(_, p)| p).collect();
    assert_eq!(gui_order, SkywarsPerk::PROGRESSION_ORDER.to_vec());

    // Partial TOML [perk_unlock_games] fills omitted fields with canonical defaults
    let partial_toml = r#"
[perk_unlock_games]
nourishment = 1
bulldozer = 25
"#;
    let parsed: SkywarsConfig = toml::from_str(partial_toml).expect("parse partial config");
    assert_eq!(parsed.perk_unlock_games.required_games(SkywarsPerk::Nourishment), 1);
    assert_eq!(parsed.perk_unlock_games.required_games(SkywarsPerk::ArrowRecovery), 5);
    assert_eq!(parsed.perk_unlock_games.required_games(SkywarsPerk::Juggernaut), 10);
    assert_eq!(parsed.perk_unlock_games.required_games(SkywarsPerk::BlazingArrows), 20);
    assert_eq!(parsed.perk_unlock_games.required_games(SkywarsPerk::EnderMastery), 30);
    assert_eq!(parsed.perk_unlock_games.required_games(SkywarsPerk::Bulldozer), 25);
}

#[test]
fn perk_progression_fresh_player_locked_gui_92_mode_selector_90_and_commands() {
    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let h = Harness::new(lang);
        let p = h.add_player("FreshPlayer", 1);
        let unlock_cfg = h.runtime.config.read().perk_unlock_games.clone();

        // 0 games: all 6 perks locked, effective_enabled_perks empty
        assert_eq!(h.runtime.storage.games_played(p), 0);
        assert!(h.runtime.storage.unlocked_perks(p, &unlock_cfg).is_empty());
        assert!(h.runtime.storage.effective_enabled_perks(p, &unlock_cfg).is_empty());

        // Mode Selector GUI (90) shows 0/6 unlocked, 0/6 enabled, 0 games played (no "All free")
        assert!(h.runtime.open_mode_selector_gui(h.server.as_ref(), p));
        let sel_gui = h
            .server
            .opened_guis()
            .into_iter()
            .rev()
            .find(|g| g.uuid == p && g.window_id == SKYWARS_SELECTOR_WINDOW_ID)
            .expect("selector GUI 90 opened");
        let perk_icon = sel_gui
            .items
            .iter()
            .find(|(slot, _)| *slot == SLOT_OPEN_PERKS)
            .map(|(_, item)| item)
            .expect("perk icon in slot 24");
        let perk_icon_lore = perk_icon.lore().join("\n");
        assert!(perk_icon_lore.contains("0/6"));
        assert!(!perk_icon_lore.contains("全部免费解锁"));
        assert!(!perk_icon_lore.contains("All free"));
        if lang.is_en() {
            assert!(perk_icon_lore.contains("Games Played"));
        } else {
            assert!(perk_icon_lore.contains("累计局数"));
        }

        // Perk Manager GUI (92): info book at slot 4 + 6 Gray Dye (351:8) locked items, 0 glint, 0 lock emoji
        assert!(h.runtime.open_perk_manager_gui(h.server.as_ref(), p));
        let perk_gui = h
            .server
            .opened_guis()
            .into_iter()
            .rev()
            .find(|g| g.uuid == p && g.window_id == SKYWARS_PERK_WINDOW_ID)
            .expect("perk GUI 92 opened");
        assert!(perk_gui.title.to_plain_text().contains("0/6"));
        let info_item = perk_gui
            .items
            .iter()
            .find(|(slot, _)| *slot == SLOT_PERK_INFO)
            .map(|(_, item)| item)
            .expect("info item at SLOT_PERK_INFO");
        assert!(info_item.lore().join("\n").contains("0/6"));

        for &(slot, perk) in &PERK_GUI_SLOTS {
            let item = perk_gui
                .items
                .iter()
                .find(|(s, _)| *s == slot)
                .map(|(_, i)| i)
                .expect("perk slot populated");
            assert_eq!((item.item_id, item.damage), (ITEM_DYE, DYE_GRAY));
            assert!(item.enchants().is_empty(), "locked perk must have no enchant glint");
            let name = item.display_name().unwrap_or_default();
            let lore = item.lore().join("\n");
            assert!(!name.contains('\u{1F512}') && !lore.contains('\u{1F512}'));
            let req = unlock_cfg.required_games(perk);
            assert!(
                lore.contains(&format!("0/{req}")),
                "locked lore must show 0/{req}, got: {lore}"
            );
            if lang.is_en() {
                assert!(name.contains("[Locked]"));
            } else {
                assert!(name.contains("[未解锁]"));
            }
        }

        // Clicking locked Bulldozer (slot 16) sends 0/50 locked message & does NOT enable or dirty storage
        h.server.clear_recorded();
        let mut click_locked = InventoryClickEvent {
            uuid: p,
            window_id: SKYWARS_PERK_WINDOW_ID,
            slot: 16, // Bulldozer (50 games)
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.events.fire(&mut click_locked);
        assert!(click_locked.cancelled);
        assert!(!h.runtime.storage.is_dirty(), "locked click must not dirty storage");
        assert!(h.runtime.storage.effective_enabled_perks(p, &unlock_cfg).is_empty());
        let msgs = h.messages_for(p).join("\n");
        assert!(
            msgs.contains("0/50"),
            "locked click must send exact 0/50 progress, got: {msgs}"
        );

        // `/sw perks nourishment` also enforces unlock gate with 0/3 progress
        h.server.clear_recorded();
        let sender = CommandSender::Player {
            uuid: p,
            name: "FreshPlayer".into(),
        };
        h.run_cmd(sender.clone(), &["perks", "nourishment"]);
        let cmd_msgs = h.messages_for(p).join("\n");
        assert!(
            cmd_msgs.contains("0/3"),
            "/sw perks nourishment must report 0/3 when locked, got: {cmd_msgs}"
        );
        assert!(h.runtime.storage.effective_enabled_perks(p, &unlock_cfg).is_empty());

        // `/sw stats` reports Games Played: 0 and Perks Unlocked: 0/6
        h.server.clear_recorded();
        h.run_cmd(sender, &["stats"]);
        let stats_msg = h.messages_for(p).join("\n");
        if lang.is_en() {
            assert!(stats_msg.contains("Games Played: 0"), "got: {stats_msg}");
            assert!(stats_msg.contains("Perks Unlocked: 0/6"), "got: {stats_msg}");
        } else {
            assert!(stats_msg.contains("累计对局：0"), "got: {stats_msg}");
            assert!(stats_msg.contains("已解锁天赋：0/6"), "got: {stats_msg}");
        }
    }
}

#[test]
fn perk_progression_unlock_notifications_default_off_manual_toggle_and_persistence() {
    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let h = Harness::new(lang);
        let hero = h.add_player("Hero", 1);
        let rival = h.add_player("Rival", 2);
        let unlock_cfg = h.runtime.config.read().perk_unlock_games.clone();

        // Advance through every exact milestone (3, 5, 10, 20, 30, 50) via real match completion
        // (using `record_win` up to `req - 1` and completing a real match on the threshold game so
        // `runtime.rs` emits the celebratory chat message!)
        let milestones = [
            (3u32, SkywarsPerk::Nourishment, 10usize),
            (5u32, SkywarsPerk::ArrowRecovery, 11usize),
            (10u32, SkywarsPerk::Juggernaut, 12usize),
            (20u32, SkywarsPerk::BlazingArrows, 14usize),
            (30u32, SkywarsPerk::EnderMastery, 15usize),
            (50u32, SkywarsPerk::Bulldozer, 16usize),
        ];

        for &(req, expected_perk, _) in &milestones {
            while h.runtime.storage.games_played(hero) + 1 < req {
                let newly = h.runtime.storage.record_draw(hero, "Hero", &unlock_cfg);
                assert!(newly.is_empty(), "no spurious unlock before threshold {req}");
            }
            assert_eq!(h.runtime.storage.games_played(hero), req - 1);
            assert!(!h.runtime.storage.is_perk_unlocked(hero, expected_perk, &unlock_cfg));

            // Play a real 2-player match where Rival dies in void -> Hero wins game #req!
            assert!(h.runtime.join_skywars_mode(
                h.server.as_ref(),
                &h.services,
                hero,
                SkywarsMode::SoloNormal
            ));
            assert!(h.runtime.join_skywars_mode(
                h.server.as_ref(),
                &h.services,
                rival,
                SkywarsMode::SoloNormal
            ));
            h.tick_n(200); // GO!
            h.server.clear_recorded();
            h.runtime.eliminate_player(
                h.server.as_ref(),
                rival,
                Some(hero),
                DamageCause::Void,
                false,
                true,
            );

            assert_eq!(h.runtime.storage.games_played(hero), req);
            assert!(h.runtime.storage.is_perk_unlocked(hero, expected_perk, &unlock_cfg));
            // Newly unlocked perk MUST stay OFF by default!
            assert!(
                !h.runtime
                    .storage
                    .effective_enabled_perks(hero, &unlock_cfg)
                    .contains(&expected_perk),
                "newly unlocked {expected_perk:?} must remain OFF by default"
            );

            let chat = h.messages_for(hero).join("\n");
            assert!(
                chat.contains(expected_perk.display_name(lang)) && chat.contains("/sw perks"),
                "unlock notification for {expected_perk:?} at {req} games missing in chat: {chat}"
            );

            // Finalize match cleanly before next milestone
            let ending_ticks = h.runtime.config.read().ending_ticks() as usize + 2;
            h.tick_n(ending_ticks);
        }

        // At 50 games: all 6 perks unlocked, ALL 6 still OFF by default!
        assert_eq!(h.runtime.storage.unlocked_perks(hero, &unlock_cfg).len(), 6);
        assert!(h.runtime.storage.effective_enabled_perks(hero, &unlock_cfg).is_empty());

        // Open GUI 92 -> every perk shows its iconic item (NOT Gray Dye) with NO enchant glint
        assert!(h.runtime.open_perk_manager_gui(h.server.as_ref(), hero));
        let gui_off = h
            .server
            .opened_guis()
            .into_iter()
            .rev()
            .find(|g| g.uuid == hero && g.window_id == SKYWARS_PERK_WINDOW_ID)
            .expect("GUI 92 opened");
        for &(slot, perk) in &PERK_GUI_SLOTS {
            let item = gui_off
                .items
                .iter()
                .find(|(s, _)| *s == slot)
                .map(|(_, i)| i)
                .unwrap();
            assert_eq!(item.item_id, perk.icon_item().item_id);
            assert!(item.enchants().is_empty(), "unlocked-OFF perk must have no glint");
            let name = item.display_name().unwrap_or_default();
            if lang.is_en() {
                assert!(name.contains("[OFF]"), "got {name}");
            } else {
                assert!(name.contains("[已关闭]"), "got {name}");
            }
        }

        // Click slot 16 (Bulldozer) in GUI 92 -> toggles ON with enchant glint & persists across reload!
        let mut click_on = InventoryClickEvent {
            uuid: hero,
            window_id: SKYWARS_PERK_WINDOW_ID,
            slot: 16,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.events.fire(&mut click_on);
        assert!(
            h.runtime
                .storage
                .effective_enabled_perks(hero, &unlock_cfg)
                .contains(&SkywarsPerk::Bulldozer)
        );
        // Verify updated GUI 92 now renders glint + ✔ on slot 16
        assert!(h.runtime.open_perk_manager_gui(h.server.as_ref(), hero));
        let gui_on = h
            .server
            .opened_guis()
            .into_iter()
            .rev()
            .find(|g| g.uuid == hero && g.window_id == SKYWARS_PERK_WINDOW_ID)
            .unwrap();
        let b_item = gui_on
            .items
            .iter()
            .find(|(s, _)| *s == 16)
            .map(|(_, i)| i)
            .unwrap();
        assert_eq!(b_item.item_id, SkywarsPerk::Bulldozer.icon_item().item_id);
        assert_eq!(b_item.enchants(), vec![(0, 1)]);
        assert!(b_item.display_name().unwrap_or_default().contains('✔'));

        // Flush to disk and reload -> Bulldozer remains ON and games_played == 50!
        h.runtime.storage.flush_sync().unwrap();
        let reloaded = SkywarsStorage::new(h.runtime.storage.path());
        reloaded.load().unwrap();
        assert_eq!(reloaded.games_played(hero), 50);
        assert!(reloaded
            .effective_enabled_perks(hero, &unlock_cfg)
            .contains(&SkywarsPerk::Bulldozer));

        // Click slot 16 again -> toggles OFF and persists across reload!
        let mut click_off = InventoryClickEvent {
            uuid: hero,
            window_id: SKYWARS_PERK_WINDOW_ID,
            slot: 16,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.events.fire(&mut click_off);
        assert!(
            !h.runtime
                .storage
                .effective_enabled_perks(hero, &unlock_cfg)
                .contains(&SkywarsPerk::Bulldozer)
        );
        h.runtime.storage.flush_sync().unwrap();
        let reloaded2 = SkywarsStorage::new(h.runtime.storage.path());
        reloaded2.load().unwrap();
        assert!(!reloaded2
            .effective_enabled_perks(hero, &unlock_cfg)
            .contains(&SkywarsPerk::Bulldozer));
    }
}

#[test]
fn perk_progression_anti_farm_games_played_accounting() {
    let h = Harness::new(ServerLanguage::En);
    let p_wait = h.add_player("WaitLeaver", 1);
    let p_early = h.add_player("EarlyAbandon", 2);
    let p_late = h.add_player("LateLeaver", 3);
    let p_victim = h.add_player("RealVictim", 4);
    let p_winner = h.add_player("MatchWinner", 5);

    // 1. Waiting & Countdown cage leaves MUST NEVER increment games_played!
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p_wait,
        SkywarsMode::SoloNormal
    ));
    h.runtime.handle_leave(h.server.as_ref(), p_wait);
    assert_eq!(h.runtime.storage.games_played(p_wait), 0);

    // Countdown quit also does NOT increment games_played
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p_wait,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p_early,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(20); // Still in Countdown
    h.runtime.on_player_quit(h.server.as_ref(), p_wait);
    assert_eq!(h.runtime.storage.games_played(p_wait), 0);
    // Re-add p_wait & clear p_early from waiting
    h.runtime.handle_leave(h.server.as_ref(), p_early);
    assert_eq!(h.runtime.storage.games_played(p_early), 0);

    // 2. Start 4-player active match: p_early, p_late, p_victim, p_winner
    for &u in &[p_early, p_late, p_victim, p_winner] {
        assert!(h.runtime.join_skywars_mode(
            h.server.as_ref(),
            &h.services,
            u,
            SkywarsMode::SoloNormal
        ));
    }
    h.tick_n(200); // GO! (elapsed_ticks == 0)

    // 2a. Early voluntary `/sw leave` at 50 ticks (< 200 ticks = 10s, no killer) ->
    //     records loss/death, does NOT increment games_played!
    h.tick_n(50);
    h.runtime.handle_leave(h.server.as_ref(), p_early);
    let early_stats = h.runtime.storage.get_or_default(p_early, "EarlyAbandon");
    assert_eq!(early_stats.losses, 1);
    assert_eq!(early_stats.deaths, 1);
    assert_eq!(
        early_stats.games_played, 0,
        "early voluntary abandon (<10s, no killer) must NOT increment games_played"
    );
    // Verify reload from disk (v2 JSON) preserves games_played == 0 despite losses == 1!
    h.runtime.storage.flush_sync().unwrap();
    let reload_check = SkywarsStorage::new(h.runtime.storage.path());
    reload_check.load().unwrap();
    assert_eq!(
        reload_check.games_played(p_early),
        0,
        "v2 reload must NOT spuriously migrate early-abandon losses into games_played"
    );

    // 2b. Real void death at 60 ticks (< 10s) -> DOES increment games_played by exactly 1!
    h.tick_n(10);
    h.runtime.eliminate_player(
        h.server.as_ref(),
        p_victim,
        Some(p_winner),
        DamageCause::Void,
        false,
        true,
    );
    assert_eq!(h.runtime.storage.games_played(p_victim), 1);

    // Eliminated victim later leaving as spectator MUST NOT increment games_played a second time!
    h.runtime.handle_leave(h.server.as_ref(), p_victim);
    assert_eq!(h.runtime.storage.games_played(p_victim), 1);

    // 2c. Advance past 200 active ticks (>= 10s) -> voluntary `/sw leave` by p_late DOES count (+1)
    //     AND p_winner wins -> p_winner gets (+1)!
    h.tick_n(150); // total active ticks = 210 >= 200
    h.runtime.handle_leave(h.server.as_ref(), p_late);
    assert_eq!(
        h.runtime.storage.games_played(p_late),
        1,
        "voluntary leave after >= 10s active play must count as 1 completed game"
    );
    assert_eq!(
        h.runtime.storage.games_played(p_winner),
        1,
        "match winner must receive exactly 1 games_played"
    );
    let ending_ticks = h.runtime.config.read().ending_ticks() as usize + 2;
    h.tick_n(ending_ticks);

    // 3. Voluntary leave within < 10s AFTER taking enemy damage (combat log!) DOES count (+1)
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p_early,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p_winner,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(200); // GO!
    h.tick_n(20); // 1s active
    let mut hit = PlayerDamageEvent {
        uuid: p_early,
        attacker: Some(p_winner),
        damage: 2.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    h.events.fire(&mut hit);
    h.runtime.handle_leave(h.server.as_ref(), p_early);
    assert_eq!(
        h.runtime.storage.games_played(p_early),
        1,
        "leave after taking enemy credit counts as 1 game"
    );
    assert_eq!(h.runtime.storage.games_played(p_winner), 2);
    h.tick_n(ending_ticks);

    // 4. Draw / time-limit timeout: alive participants get +1 games_played without changing wins/losses,
    //    while already-eliminated spectator & early abandoner do NOT get double-credited!
    let p_draw_a = h.add_player("DrawA", 10);
    let p_draw_b = h.add_player("DrawB", 11);
    let p_draw_dead = h.add_player("DrawDead", 12);
    let p_draw_aband = h.add_player("DrawAband", 13);
    for &u in &[p_draw_a, p_draw_b, p_draw_dead, p_draw_aband] {
        assert!(h.runtime.join_skywars_mode(
            h.server.as_ref(),
            &h.services,
            u,
            SkywarsMode::SoloNormal
        ));
    }
    h.tick_n(200); // GO!
    h.tick_n(20);
    // p_draw_aband early-abandons (<10s, no killer) -> 0 games_played
    h.runtime.handle_leave(h.server.as_ref(), p_draw_aband);
    // p_draw_dead dies in void -> 1 games_played (counted_game_played = true)
    h.runtime.eliminate_player(
        h.server.as_ref(),
        p_draw_dead,
        None,
        DamageCause::Void,
        false,
        true,
    );
    assert_eq!(h.runtime.storage.games_played(p_draw_dead), 1);

    // Fast-forward active match elapsed_ticks to max_match_ticks - 1 so next tick concludes as Draw!
    let max_ticks = h.runtime.config.read().max_match_ticks();
    {
        let mut st = h.runtime.state.lock();
        let mid = st.player_match[&p_draw_a];
        st.matches.get_mut(&mid).unwrap().phase = MatchPhase::Active {
            elapsed_ticks: max_ticks - 1,
            refill_1_done: true,
            refill_2_done: true,
            doom_started: true,
        };
    }
    h.tick_n(1);

    let sa = h.runtime.storage.get_or_default(p_draw_a, "DrawA");
    let sb = h.runtime.storage.get_or_default(p_draw_b, "DrawB");
    assert_eq!((sa.games_played, sa.wins, sa.losses), (1, 0, 0));
    assert_eq!((sb.games_played, sb.wins, sb.losses), (1, 0, 0));
    assert_eq!(
        h.runtime.storage.games_played(p_draw_dead),
        1,
        "already-eliminated spectator must NOT be double-credited on draw"
    );
    assert_eq!(
        h.runtime.storage.games_played(p_draw_aband),
        0,
        "early abandoner must NOT be retroactively credited on draw"
    );
}

#[test]
fn perk_progression_legacy_json_strict_masking_and_v1_migration() {
    let h = Harness::new(ServerLanguage::En);
    let legacy_zero = h.add_player("LegacyZero", 1);
    let victim = h.add_player("LegacyVictim", 2);
    let veteran = h.add_player("LegacyVeteran", 3);

    // Write a legacy v1 JSON where BOTH players have all 6 perks in `enabled_perks`:
    // - `legacy_zero`: wins=0, losses=0, games_played=0 -> ALL 6 perks MUST be masked out!
    // - `veteran`: wins=7, losses=3 (no `games_played` field) -> migrates ONCE to games_played=10
    //   so only Nourishment (3), ArrowRecovery (5), Juggernaut (10) are effective (3/6)!
    let legacy_json = format!(
        r#"{{
  "version": 1,
  "players": {{
    "{legacy_zero}": {{
      "uuid": "{legacy_zero}",
      "username": "LegacyZero",
      "wins": 0,
      "losses": 0,
      "kills": 0,
      "deaths": 0,
      "selected_kit": "default",
      "enabled_perks": [
        "bulldozer",
        "juggernaut",
        "ender_mastery",
        "arrow_recovery",
        "nourishment",
        "blazing_arrows"
      ]
    }},
    "{veteran}": {{
      "uuid": "{veteran}",
      "username": "LegacyVeteran",
      "wins": 7,
      "losses": 3,
      "kills": 12,
      "deaths": 3,
      "selected_kit": "knight",
      "enabled_perks": [
        "bulldozer",
        "juggernaut",
        "ender_mastery",
        "arrow_recovery",
        "nourishment",
        "blazing_arrows"
      ]
    }}
  }}
}}"#
    );
    std::fs::write(h.runtime.storage.path(), legacy_json).expect("write legacy v1 json");
    h.runtime.storage.load().expect("load legacy v1 json");

    let unlock_cfg = h.runtime.config.read().perk_unlock_games.clone();

    // Verify veteran v1 migration -> games_played = 10 -> exactly 3 effective perks (3, 5, 10)
    assert_eq!(h.runtime.storage.games_played(veteran), 10);
    let vet_eff = h.runtime.storage.effective_enabled_perks(veteran, &unlock_cfg);
    assert_eq!(vet_eff.len(), 3);
    assert!(vet_eff.contains(&SkywarsPerk::Nourishment));
    assert!(vet_eff.contains(&SkywarsPerk::ArrowRecovery));
    assert!(vet_eff.contains(&SkywarsPerk::Juggernaut));
    assert!(!vet_eff.contains(&SkywarsPerk::BlazingArrows));
    assert!(!vet_eff.contains(&SkywarsPerk::EnderMastery));
    assert!(!vet_eff.contains(&SkywarsPerk::Bulldozer));

    // Verify legacy_zero: raw enabled_perks has 6, but effective_enabled_perks is STRICTLY EMPTY!
    assert_eq!(h.runtime.storage.games_played(legacy_zero), 0);
    assert_eq!(h.runtime.storage.enabled_perks(legacy_zero).len(), 6);
    assert!(
        h.runtime
            .storage
            .effective_enabled_perks(legacy_zero, &unlock_cfg)
            .is_empty(),
        "locked legacy perks MUST be strictly masked out"
    );

    // Live match verification: NONE of the 6 masked perks may trigger for `legacy_zero`!
    let bystander = h.add_player("Bystander", 4);
    for &u in &[legacy_zero, victim, bystander] {
        assert!(h.runtime.join_skywars_mode(
            h.server.as_ref(),
            &h.services,
            u,
            SkywarsMode::SoloInsane
        ));
    }
    h.tick_n(200); // GO!
    let world = h.runtime.player_match_world(legacy_zero).unwrap();

    // 1. Arrow hits (60 hits): NO ArrowRecovery, NO BlazingArrows!
    h.server.clear_inventory(legacy_zero);
    for _ in 0..60 {
        h.server.set_fire_ticks(victim, 0);
        let mut arrow_ev = PlayerDamageEvent {
            uuid: victim,
            attacker: Some(legacy_zero),
            damage: 4.0,
            cause: DamageCause::Projectile,
            cancelled: false,
        };
        h.events.fire(&mut arrow_ev);
        assert_eq!(
            h.server.get_fire_ticks(victim),
            0,
            "locked BlazingArrows must NEVER ignite target"
        );
    }
    let arrows: i32 = h
        .server
        .get_player_inventory(legacy_zero)
        .iter()
        .flatten()
        .filter(|i| i.item_id == 262)
        .map(|i| i32::from(i.count))
        .sum();
    assert_eq!(arrows, 0, "locked ArrowRecovery must NEVER return arrows");

    // 2. Kill victim with lowered hunger: NO Bulldozer, NO Juggernaut, NO Nourishment!
    h.server.set_health(legacy_zero, 14.0, 6);
    h.runtime.eliminate_player(
        h.server.as_ref(),
        victim,
        Some(legacy_zero),
        DamageCause::Void,
        false,
        true,
    );
    assert_eq!(
        h.server.get_player_potion_effect(legacy_zero, 5),
        None,
        "locked Bulldozer must NEVER grant Strength"
    );
    assert_eq!(
        h.server.get_player_potion_effect(legacy_zero, 10),
        None,
        "locked Juggernaut must NEVER grant Regeneration"
    );
    assert_eq!(
        h.server.get_player(legacy_zero).unwrap().food,
        6,
        "locked Nourishment must NEVER restore hunger"
    );

    // 3. Ender Pearl landing: MUST deal 5.0 self-damage (NO EnderMastery)!
    h.server
        .set_block_in(&world, BlockPos::new(0, 65, 0), BlockState::new(1, 0));
    h.server
        .set_block_in(&world, BlockPos::new(0, 65, 1), BlockState::new(1, 0));
    h.server
        .set_block_in(&world, BlockPos::new(0, 65, 2), BlockState::new(1, 0));
    let _ = h.server.teleport_player(
        legacy_zero,
        Location::new(0.5, 66.0, 0.5, 0.0, 45.0, true),
    );
    h.server
        .set_player_slot(legacy_zero, HOTBAR_START, Some(ItemStack::new(368, 1, 0)));
    h.server.set_held_slot(legacy_zero, 0);
    h.server.set_health(legacy_zero, 20.0, 20);
    h.server.clear_recorded();
    let mut throw_pearl = PlayerInteractEvent {
        uuid: legacy_zero,
        item: Some(ItemStack::new(368, 1, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut throw_pearl);
    h.tick_n(10);
    assert!(
        h.server
            .damages()
            .iter()
            .any(|d| d.uuid == legacy_zero && (d.amount - 5.0).abs() < 1e-4),
        "locked EnderMastery must NEVER negate 5.0 pearl landing damage"
    );

    // 4. When `legacy_zero` later reaches 3 games and unlocks Nourishment, it starts OFF by default!
    for _ in 0..3 {
        let _ = h
            .runtime
            .storage
            .record_draw(legacy_zero, "LegacyZero", &unlock_cfg);
    }
    assert!(
        !h.runtime
            .storage
            .effective_enabled_perks(legacy_zero, &unlock_cfg)
            .contains(&SkywarsPerk::Nourishment),
        "crossing unlock threshold on legacy 0-game record must still leave newly unlocked perk OFF by default"
    );
}

// ================================================================================================
// 10. Enchanting Table (116 / Window 53), Bottle o' Enchanting (384), Lapis Loot & XP Grants
// ================================================================================================

#[test]
fn enchanting_constants_and_loot_guarantee_exp_bottles_and_lapis() {
    assert_eq!(ITEM_EXP_BOTTLE, 384);
    assert_eq!(ITEM_DYE, 351);
    assert_eq!(DYE_LAPIS, 4);
    assert_eq!(BLOCK_ENCHANTING_TABLE, 116);
    assert_eq!(WINDOW_ID_ENCHANTING_TABLE, 53);

    // 1. Island 3-chest bundles (Solo Normal & Solo Insane, Initial & Refill1) MUST always include
    //    6..=12 EXP Bottles (384) and 6..=12 Lapis Lazuli (351:4) without replacing core gear!
    for mode in SkywarsMode::ALL {
        for stage in [RefillStage::Initial, RefillStage::Refill1] {
            let mut rng = SkywarsRng::new(0xE4C4_A471 ^ (mode as u64) ^ ((stage as u64) << 8));
            for trial in 0..100 {
                let chests = generate_island_loot_bundle(mode, stage, &mut rng);
                let all_items: Vec<ItemStack> = chests
                    .into_iter()
                    .flat_map(|c| c.into_iter().flatten())
                    .collect();

                let exp_bottles: Vec<&ItemStack> = all_items
                    .iter()
                    .filter(|it| it.item_id == ITEM_EXP_BOTTLE && it.damage == 0)
                    .collect();
                assert_eq!(
                    exp_bottles.len(),
                    1,
                    "{mode:?} {stage:?} trial {trial} must include guaranteed EXP bottle stack"
                );
                assert!(
                    (6..=12).contains(&exp_bottles[0].count),
                    "{mode:?} {stage:?} trial {trial} EXP bottle count {} must be in 6..=12",
                    exp_bottles[0].count
                );

                let lapis: Vec<&ItemStack> = all_items
                    .iter()
                    .filter(|it| it.item_id == ITEM_DYE && it.damage == DYE_LAPIS)
                    .collect();
                assert_eq!(
                    lapis.len(),
                    1,
                    "{mode:?} {stage:?} trial {trial} must include guaranteed Lapis Lazuli (351:4) stack"
                );
                assert!(
                    (6..=12).contains(&lapis[0].count),
                    "{mode:?} {stage:?} trial {trial} Lapis count {} must be in 6..=12",
                    lapis[0].count
                );

                // Core guaranteed gear (sword, blocks, >=2 armor, bow, arrows) must NEVER be replaced!
                assert!(
                    all_items.iter().any(|i| matches!(i.item_id, 272 | 267 | 276)),
                    "{mode:?} {stage:?} trial {trial} missing guaranteed sword"
                );
                let armor_count = all_items
                    .iter()
                    .filter(|i| (298..=317).contains(&i.item_id))
                    .count();
                assert!(
                    armor_count >= 2,
                    "{mode:?} {stage:?} trial {trial} missing guaranteed armor (got {armor_count})"
                );
                assert!(
                    all_items
                        .iter()
                        .any(|i| matches!(i.item_id, 4 | 5) && i.count >= 24),
                    "{mode:?} {stage:?} trial {trial} missing guaranteed building blocks"
                );
                assert!(
                    all_items.iter().any(|i| i.item_id == 261),
                    "{mode:?} {stage:?} trial {trial} missing guaranteed bow"
                );
                assert!(
                    all_items.iter().any(|i| i.item_id == 262),
                    "{mode:?} {stage:?} trial {trial} missing guaranteed arrows"
                );
            }
        }
    }

    // 2. Mid chests (Solo Normal & Solo Insane) provide high-chance 12..=24 EXP Bottles and
    //    8..=16 Lapis Lazuli (and guaranteed on Refill1 / Refill2).
    for mode in SkywarsMode::ALL {
        let mut rng = SkywarsRng::new(0x11D0_533D ^ (mode as u64));
        let mut exp_hits = 0usize;
        let mut lapis_hits = 0usize;
        for trial in 0..200 {
            let slots = generate_mid_chest_loot(mode, RefillStage::Initial, &mut rng);
            let items: Vec<ItemStack> = slots.into_iter().flatten().collect();
            if let Some(exp) = items.iter().find(|it| it.item_id == ITEM_EXP_BOTTLE) {
                assert!(
                    (12..=24).contains(&exp.count),
                    "{mode:?} Mid trial {trial} EXP count {} must be in 12..=24",
                    exp.count
                );
                exp_hits += 1;
            }
            if let Some(lap) = items
                .iter()
                .find(|it| it.item_id == ITEM_DYE && it.damage == DYE_LAPIS)
            {
                assert!(
                    (8..=16).contains(&lap.count),
                    "{mode:?} Mid trial {trial} Lapis count {} must be in 8..=16",
                    lap.count
                );
                lapis_hits += 1;
            }
        }
        assert!(
            exp_hits >= 110,
            "{mode:?} Mid chests should have high-chance EXP bottles (got {exp_hits}/200)"
        );
        assert!(
            lapis_hits >= 110,
            "{mode:?} Mid chests should have high-chance Lapis Lazuli (got {lapis_hits}/200)"
        );

        for stage in [RefillStage::Refill1, RefillStage::Refill2] {
            for trial in 0..30 {
                let slots = generate_mid_chest_loot(mode, stage, &mut rng);
                let items: Vec<ItemStack> = slots.into_iter().flatten().collect();
                let exp = items
                    .iter()
                    .find(|it| it.item_id == ITEM_EXP_BOTTLE)
                    .unwrap_or_else(|| {
                        panic!("{mode:?} {stage:?} Mid trial {trial} must include EXP bottles")
                    });
                assert!((12..=24).contains(&exp.count));
                let lap = items
                    .iter()
                    .find(|it| it.item_id == ITEM_DYE && it.damage == DYE_LAPIS)
                    .unwrap_or_else(|| {
                        panic!("{mode:?} {stage:?} Mid trial {trial} must include Lapis Lazuli")
                    });
                assert!((8..=16).contains(&lap.count));
            }
        }
    }
}

#[test]
fn ore_auto_smelt_and_combat_kills_grant_expected_xp_and_reset_cleanly() {
    let h = Harness::new(ServerLanguage::En);
    let miner = h.add_player("XpMiner", 1);
    let victim1 = h.add_player("XpVictim1", 2);
    let victim2 = h.add_player("XpVictim2", 3);
    let bystander = h.add_player("XpBystander", 4);

    // Seed stale lobby XP before joining; `join_skywars_mode` MUST reset it to (0.0, 0, 0)!
    h.server.set_experience(miner, 0.5, 12, 250);
    for &u in &[miner, victim1, victim2, bystander] {
        assert!(h.runtime.join_skywars_mode(
            h.server.as_ref(),
            &h.services,
            u,
            SkywarsMode::SoloNormal
        ));
    }
    assert_eq!(
        h.server.player_experience(miner),
        Some((0.0, 0, 0)),
        "joining SkyWars waiting cage must reset XP to 0"
    );

    // Seed stale XP while in waiting cage; `launch_match_go` MUST reset it to (0.0, 0, 0)!
    h.server.set_experience(miner, 0.75, 5, 65);
    h.tick_n(200); // GO!
    assert_eq!(
        h.server.player_experience(miner),
        Some((0.0, 0, 0)),
        "launch_match_go must reset participant XP to 0"
    );

    h.server.set_held_slot(miner, 0);
    let ore_pos = BlockPos::new(36, 63, 0);

    // 1. Invalid pickaxes / bare hands / non-ore blocks MUST grant 0 XP (never call add_experience).
    let invalid_cases: &[(u16, Option<i16>)] = &[
        (BLOCK_COAL_ORE, None),
        (BLOCK_COAL_ORE, Some(272)),                      // Stone Sword
        (BLOCK_IRON_ORE, Some(270)),                      // Wood Pickaxe
        (BLOCK_IRON_ORE, Some(285)),                      // Gold Pickaxe
        (crate::kits::BLOCK_GOLD_ORE, Some(274)),         // Stone Pickaxe
        (BLOCK_DIAMOND_ORE, Some(274)),                   // Stone Pickaxe
        (crate::kits::BLOCK_STONE, Some(278)),            // Non-ore with Diamond Pickaxe
    ];
    for &(block_id, tool) in invalid_cases {
        h.server.clear_recorded();
        h.server
            .set_player_slot(miner, HOTBAR_START, tool.map(|id| ItemStack::new(id, 1, 0)));
        let mut ev = BlockBreakEvent {
            uuid: miner,
            pos: ore_pos,
            previous_state: BlockState::new(block_id, 0),
            cancelled: false,
        };
        h.events.fire(&mut ev);
        assert!(!ev.cancelled);
        assert!(
            h.server.experience_updates().is_empty(),
            "block {block_id} with tool {tool:?} must NOT grant XP"
        );
        assert_eq!(h.server.player_experience(miner), Some((0.0, 0, 0)));
    }

    // 2. Valid pickaxes MUST grant exact XP: Coal +10, Iron +15, Gold +20, Diamond +35!
    let valid_cases: &[(u16, i16, i32)] = &[
        (BLOCK_COAL_ORE, 270, 10),                   // Wood Pickaxe -> +10
        (BLOCK_IRON_ORE, 274, 15),                   // Stone Pickaxe -> +15
        (crate::kits::BLOCK_GOLD_ORE, 257, 20),      // Iron Pickaxe -> +20
        (BLOCK_DIAMOND_ORE, 278, 35),                // Diamond Pickaxe -> +35
    ];
    let mut expected_total = 0;
    for &(ore_block, pickaxe_id, xp_gain) in valid_cases {
        h.server.clear_recorded();
        h.server
            .set_player_slot(miner, HOTBAR_START, Some(ItemStack::new(pickaxe_id, 1, 0)));
        let mut ev = BlockBreakEvent {
            uuid: miner,
            pos: ore_pos,
            previous_state: BlockState::new(ore_block, 0),
            cancelled: false,
        };
        h.events.fire(&mut ev);
        assert!(!ev.cancelled);
        expected_total += xp_gain;
        let xp_updates: Vec<_> = h
            .server
            .experience_updates()
            .into_iter()
            .filter(|u| u.uuid == miner)
            .collect();
        assert_eq!(
            xp_updates.len(),
            1,
            "mining ore {ore_block} with pickaxe {pickaxe_id} must call add_experience once"
        );
        assert_eq!(
            xp_updates[0].total_xp, expected_total,
            "mining ore {ore_block} must grant +{xp_gain} XP (cumulative {expected_total})"
        );
    }
    assert_eq!(expected_total, 80); // 10 + 15 + 20 + 35

    // 3. Alive killer eliminating an opponent MUST receive +35 XP via add_experience!
    h.server.clear_recorded();
    h.runtime.eliminate_player(
        h.server.as_ref(),
        victim1,
        Some(miner),
        DamageCause::Melee,
        false,
        true,
    );
    expected_total += 35;
    let killer_xp_updates: Vec<_> = h
        .server
        .experience_updates()
        .into_iter()
        .filter(|u| u.uuid == miner)
        .collect();
    assert_eq!(
        killer_xp_updates.len(),
        1,
        "alive killer must receive +35 XP on combat kill"
    );
    assert_eq!(killer_xp_updates[0].total_xp, expected_total); // 115
    assert_eq!(
        h.server.player_experience(victim1),
        Some((0.0, 0, 0)),
        "eliminated victim entering spectator must have XP reset to 0"
    );

    // 4. Dead/eliminated killer (victim1 already dead) credited for a later kill gets 0 XP!
    h.server.clear_recorded();
    h.runtime.eliminate_player(
        h.server.as_ref(),
        victim2,
        Some(victim1),
        DamageCause::Void,
        false,
        true,
    );
    assert!(
        !h.server
            .experience_updates()
            .iter()
            .any(|u| u.uuid == victim1),
        "already-eliminated killer must NOT receive combat kill XP"
    );

    // 5. Leaving / returning to lobby via `reset_player_state` resets XP cleanly to (0.0, 0, 0)!
    h.runtime.handle_leave(h.server.as_ref(), miner);
    assert_eq!(
        h.server.player_experience(miner),
        Some((0.0, 0, 0)),
        "returning to lobby must reset player XP cleanly to 0"
    );
}

#[test]
fn enchanting_table_right_click_with_ender_pearl_opens_table_unless_sneaking() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("Enchanter", 1);
    let p2 = h.add_player("Opponent", 2);

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(200); // GO!
    let world = h.runtime.player_match_world(p1).unwrap();
    let mid = h.runtime.state.lock().world_match[&world];

    let table_pos = BlockPos::new(0, 65, 0);
    h.server.set_block_in(
        &world,
        table_pos,
        BlockState::new(BLOCK_ENCHANTING_TABLE, 0),
    );
    h.server
        .set_player_slot(p1, HOTBAR_START, Some(ItemStack::new(368, 4, 0)));
    h.server.set_held_slot(p1, 0);

    // 1. Non-sneaking right-click on Enchanting Table (116) while holding Ender Pearl ->
    //    MUST NOT cancel event, MUST NOT consume pearl, and MUST NOT launch a pearl!
    h.server.set_player_sneaking(p1, false);
    let mut ev = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(368, 4, 0)),
        clicked_block: Some(table_pos),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut ev);
    assert!(
        !ev.cancelled,
        "non-sneaking right-click on ENCHANTING_TABLE (116) while holding Ender Pearl must open table"
    );
    assert_eq!(
        h.server.get_player_slot(p1, HOTBAR_START).unwrap().count,
        4,
        "Ender Pearl count must stay unchanged when opening Enchanting Table"
    );
    assert!(
        h.runtime.state.lock().matches[&mid].active_pearls.is_empty(),
        "no Ender Pearl may be thrown when right-clicking Enchanting Table without sneaking"
    );

    // 2. Sneaking right-click on Enchanting Table (116) while holding Ender Pearl ->
    //    DOES consume and launch the pearl!
    h.server.set_player_sneaking(p1, true);
    let mut sneak_ev = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(368, 4, 0)),
        clicked_block: Some(table_pos),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut sneak_ev);
    assert!(
        sneak_ev.cancelled,
        "sneak + right-click on ENCHANTING_TABLE (116) with Ender Pearl must throw pearl"
    );
    assert_eq!(
        h.server.get_player_slot(p1, HOTBAR_START).unwrap().count,
        3
    );
    assert_eq!(h.runtime.state.lock().matches[&mid].active_pearls.len(), 1);
}

#[test]
fn enchanting_table_window_id_53_click_allowed_in_active_and_blocked_in_waiting_ending_spectator() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("Fighter1", 1);
    let p2 = h.add_player("Fighter2", 2);
    let p3 = h.add_player("Fighter3", 3);
    let ext_spec = h.add_player("ExtSpec", 4);

    let click_enchant = |h: &Harness, uuid: Uuid| -> bool {
        let mut ev = InventoryClickEvent {
            uuid,
            window_id: WINDOW_ID_ENCHANTING_TABLE,
            slot: 0,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.events.fire(&mut ev);
        ev.cancelled
    };

    // 1. Waiting phase (1 player in glass cage) -> window_id 53 click MUST be cancelled!
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    assert!(
        click_enchant(&h, p1),
        "window_id 53 click must be cancelled during Waiting phase"
    );

    // 2. Countdown phase (2+ players in glass cages before GO!) -> MUST be cancelled!
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p3,
        SkywarsMode::SoloNormal
    ));
    assert!(
        click_enchant(&h, p1),
        "window_id 53 click must be cancelled during Countdown phase"
    );

    // 3. Active phase -> alive participant click MUST be allowed (`!cancelled`)!
    h.tick_n(200); // GO!
    assert!(
        !click_enchant(&h, p1),
        "window_id 53 click must be allowed for alive participant during Active play"
    );

    // 4. External spectator -> MUST be cancelled!
    assert!(h
        .runtime
        .spectate_player(h.server.as_ref(), &h.services, ext_spec, "Fighter1"));
    assert!(
        click_enchant(&h, ext_spec),
        "window_id 53 click must be cancelled for external spectator"
    );

    // 5. Soft spectator (eliminated participant) -> MUST be cancelled, while alive p1 stays allowed!
    h.runtime.eliminate_player(
        h.server.as_ref(),
        p2,
        Some(p1),
        DamageCause::Void,
        false,
        true,
    );
    assert!(
        click_enchant(&h, p2),
        "window_id 53 click must be cancelled for eliminated soft spectator"
    );
    assert!(
        !click_enchant(&h, p1),
        "window_id 53 click must remain allowed for alive participant"
    );

    // 6. Ending phase (last opponent eliminated) -> MUST be cancelled even for the winner!
    h.runtime.eliminate_player(
        h.server.as_ref(),
        p3,
        Some(p1),
        DamageCause::Melee,
        false,
        true,
    );
    assert!(
        click_enchant(&h, p1),
        "window_id 53 click must be cancelled during Ending phase"
    );
}

#[test]
fn anvil_right_click_with_ender_pearl_opens_anvil_unless_sneaking() {
    assert_eq!(BLOCK_ANVIL, 145);
    assert_eq!(WINDOW_ID_ANVIL, 54);

    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("Blacksmith", 1);
    let p2 = h.add_player("Opponent", 2);

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(200); // GO!
    let world = h.runtime.player_match_world(p1).unwrap();
    let mid = h.runtime.state.lock().world_match[&world];

    let anvil_pos = BlockPos::new(0, 65, 0);
    h.server
        .set_block_in(&world, anvil_pos, BlockState::new(BLOCK_ANVIL, 0));
    h.server
        .set_player_slot(p1, HOTBAR_START, Some(ItemStack::new(368, 4, 0)));
    h.server.set_held_slot(p1, 0);

    // 1. Non-sneaking right-click on Anvil (145) while holding Ender Pearl ->
    //    MUST NOT cancel event, MUST NOT consume pearl, and MUST NOT launch a pearl!
    h.server.set_player_sneaking(p1, false);
    let mut ev = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(368, 4, 0)),
        clicked_block: Some(anvil_pos),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut ev);
    assert!(
        !ev.cancelled,
        "non-sneaking right-click on ANVIL (145) while holding Ender Pearl must open anvil"
    );
    assert_eq!(
        h.server.get_player_slot(p1, HOTBAR_START).unwrap().count,
        4,
        "Ender Pearl count must stay unchanged when opening Anvil"
    );
    assert!(
        h.runtime.state.lock().matches[&mid].active_pearls.is_empty(),
        "no Ender Pearl may be thrown when right-clicking Anvil without sneaking"
    );

    // 2. Sneaking right-click on Anvil (145) while holding Ender Pearl ->
    //    DOES consume and launch the pearl!
    h.server.set_player_sneaking(p1, true);
    let mut sneak_ev = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(368, 4, 0)),
        clicked_block: Some(anvil_pos),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut sneak_ev);
    assert!(
        sneak_ev.cancelled,
        "sneak + right-click on ANVIL (145) with Ender Pearl must throw pearl"
    );
    assert_eq!(
        h.server.get_player_slot(p1, HOTBAR_START).unwrap().count,
        3
    );
    assert_eq!(h.runtime.state.lock().matches[&mid].active_pearls.len(), 1);
}

#[test]
fn anvil_window_id_54_click_allowed_in_active_and_blocked_in_waiting_ending_spectator() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("AnvilFighter1", 1);
    let p2 = h.add_player("AnvilFighter2", 2);
    let p3 = h.add_player("AnvilFighter3", 3);
    let ext_spec = h.add_player("AnvilExtSpec", 4);

    let click_anvil = |h: &Harness, uuid: Uuid| -> bool {
        let mut ev = InventoryClickEvent {
            uuid,
            window_id: WINDOW_ID_ANVIL,
            slot: 2,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.events.fire(&mut ev);
        ev.cancelled
    };

    // 1. Waiting phase (1 player in glass cage) -> window_id 54 click MUST be cancelled!
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    assert!(
        click_anvil(&h, p1),
        "window_id 54 click must be cancelled during Waiting phase"
    );

    // 2. Countdown phase (2+ players in glass cages before GO!) -> MUST be cancelled!
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p3,
        SkywarsMode::SoloNormal
    ));
    assert!(
        click_anvil(&h, p1),
        "window_id 54 click must be cancelled during Countdown phase"
    );

    // 3. Active phase -> alive participant click MUST be allowed (`!cancelled`)!
    h.tick_n(200); // GO!
    assert!(
        !click_anvil(&h, p1),
        "window_id 54 click must be allowed for alive participant during Active play"
    );

    // 4. External spectator -> MUST be cancelled!
    assert!(h
        .runtime
        .spectate_player(h.server.as_ref(), &h.services, ext_spec, "AnvilFighter1"));
    assert!(
        click_anvil(&h, ext_spec),
        "window_id 54 click must be cancelled for external spectator"
    );

    // 5. Soft spectator (eliminated participant) -> MUST be cancelled, while alive p1 stays allowed!
    h.runtime.eliminate_player(
        h.server.as_ref(),
        p2,
        Some(p1),
        DamageCause::Void,
        false,
        true,
    );
    assert!(
        click_anvil(&h, p2),
        "window_id 54 click must be cancelled for eliminated soft spectator"
    );
    assert!(
        !click_anvil(&h, p1),
        "window_id 54 click must remain allowed for alive participant"
    );

    // 6. Ending phase (last opponent eliminated) -> MUST be cancelled even for the winner!
    h.runtime.eliminate_player(
        h.server.as_ref(),
        p3,
        Some(p1),
        DamageCause::Melee,
        false,
        true,
    );
    assert!(
        click_anvil(&h, p1),
        "window_id 54 click must be cancelled during Ending phase"
    );
}

#[test]
fn anvil_is_blast_resistant_against_tnt_detonation() {
    let h = Harness::new(ServerLanguage::En);
    let p1 = h.add_player("Demolisher", 1);
    let p2 = h.add_player("Bystander", 2);

    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p1,
        SkywarsMode::SoloNormal
    ));
    assert!(h.runtime.join_skywars_mode(
        h.server.as_ref(),
        &h.services,
        p2,
        SkywarsMode::SoloNormal
    ));
    h.tick_n(200); // GO!
    let world = h.runtime.player_match_world(p1).unwrap();
    let mid = h.runtime.state.lock().world_match[&world];

    let anvil_pos = BlockPos::new(0, 66, 0);
    let cobble_pos = BlockPos::new(1, 66, 0);
    h.server
        .set_block_in(&world, anvil_pos, BlockState::new(BLOCK_ANVIL, 0));
    h.server
        .set_block_in(&world, cobble_pos, BlockState::new(4, 0));

    h.runtime.apply_tnt_detonation(
        h.server.as_ref(),
        TntDetonation {
            match_id: mid,
            owner: p1,
            world: world.clone(),
            pos: Location::new(0.5, 66.5, 0.5, 0.0, 0.0, false),
        },
    );

    assert_eq!(
        h.server.get_block_in(&world, anvil_pos),
        BlockState::new(BLOCK_ANVIL, 0),
        "ANVIL (145) has 1200 vanilla blast resistance and must survive TNT detonation"
    );
    assert_eq!(
        h.server.get_block_in(&world, cobble_pos),
        BlockState::AIR,
        "adjacent cobblestone must still be destroyed by TNT detonation"
    );
}
