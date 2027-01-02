//! Comprehensive `MockServerHandle` integration tests for `a05777mc-replay`.

use a05777mc_bedwars_api::extensions::{
    CosmeticHook, CustomTrapHandler, PartyHook, PlaceholderProvider, ScoreboardProvider,
    ShopCategoryProvider, ShopItemDef, SpecialItemHandler, StatsStorageBackend, TeamUpgradeHandler,
};
use a05777mc_bedwars_api::models::{ArenaConfig, ArenaId, BedwarsMode, TeamColor};
use a05777mc_bedwars_api::stats::{
    ArenaSnapshot, BedwarsPlayerStats, LeaderboardEntry, LeaderboardMetric,
};
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_plugin::testing::MockServerHandle;
use a05777mc_plugin::{
    AuthApi, BlockBreakEvent, BlockPlaceEvent, BungeeApi, CommandDispatchResult, CommandRegistry,
    CommandSender, DamageCause, DefaultPermissionManager, DuelsApi, EventBus, EventPriority,
    InventoryClickEvent, LobbyApi, LobbyKind, PermissionProvider, PlayerCommandPreprocessEvent,
    PlayerDamageEvent, PlayerDeathEvent, PlayerDropItemEvent, PlayerInteractEntityEvent,
    PlayerInteractEvent, PlayerPickupItemEvent, PlayerQuitEvent, PlayerShootBowEvent,
    PlayerSnapshot, PlayerWorldChangeEvent, Plugin, PluginContext, ReplayApi, ReplayMatchKind,
    ReplayParticipantSeed, ServerHandle, ServiceRegistry, SkywarsApi, TaskScheduler,
};
use a05777mc_replay::{
    i18n as replay_i18n, load_replay_file, ReplayConfig, ReplayPlugin, ReplayRuntime,
    ReplayStorage, HOTBAR_SLOT_EXIT, HOTBAR_SLOT_FASTER, HOTBAR_SLOT_FORWARD, HOTBAR_SLOT_PAUSE,
    HOTBAR_SLOT_REWIND, HOTBAR_SLOT_SLOWER, HOTBAR_SLOT_TELEPORT, ITEM_ARROW, ITEM_BED,
    ITEM_BLAZE_POWDER, ITEM_COMPASS, ITEM_EMERALD, ITEM_GLOWSTONE_DUST, ITEM_REDSTONE_BLOCK,
    ITEM_SUGAR, PERM_ADMIN, PERM_MODERATION_STAFF, PERM_STAFF, REPLAY_BROWSER_WINDOW_ID,
    SLOT_CLOSE, SLOT_NEXT_PAGE, SLOT_PREV_PAGE,
};
use a05777mc_types::{
    BlockPos, BlockState, EntityId, GameMode, ItemStack, Location, ServerLanguage,
};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use tempfile::TempDir;
use uuid::Uuid;

fn test_addr() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565))
}

fn make_player(id: i32, uuid: Uuid, name: &str, world: &str, loc: Location) -> PlayerSnapshot {
    let mut p = PlayerSnapshot::new(EntityId(id), uuid, name, loc, test_addr());
    p.world = world.to_string();
    p
}

struct MockAuth {
    locked: Mutex<HashSet<Uuid>>,
}

impl AuthApi for MockAuth {
    fn is_authenticated(&self, uuid: Uuid) -> bool {
        !self.locked.lock().contains(&uuid)
    }

    fn is_locked(&self, uuid: Uuid) -> bool {
        self.locked.lock().contains(&uuid)
    }

    fn is_registered(&self, _username: &str) -> bool {
        true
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

    fn open_kit_editor(
        &self,
        _server: &dyn ServerHandle,
        _uuid: Uuid,
        _mode_key: Option<&str>,
    ) -> bool {
        false
    }

    fn enqueue_mode_default(
        &self,
        _server: &dyn ServerHandle,
        _services: &ServiceRegistry,
        _uuid: Uuid,
        _mode_key: &str,
    ) -> bool {
        false
    }

    fn start_party_duel(
        &self,
        _server: &dyn ServerHandle,
        _services: &ServiceRegistry,
        _leader: Uuid,
        _team_a: Vec<Uuid>,
        _team_b: Vec<Uuid>,
        _mode_key: &str,
    ) -> Result<(), String> {
        Ok(())
    }

    fn player_wins_and_streak(&self, _uuid: Uuid) -> (u32, u32) {
        (0, 0)
    }
}

#[derive(Default)]
struct MockBedwars {
    arenas: Mutex<HashMap<Uuid, ArenaId>>,
}

impl BedwarsApi for MockBedwars {
    fn join_arena(&self, _player_uuid: Uuid, _arena_id: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn join_mode(&self, _player_uuid: Uuid, _mode: BedwarsMode) -> anyhow::Result<ArenaId> {
        Ok("bw_1".to_string())
    }
    fn quick_join(&self, _player_uuid: Uuid) -> anyhow::Result<ArenaId> {
        Ok("bw_1".to_string())
    }
    fn leave_arena(&self, _player_uuid: Uuid) -> anyhow::Result<()> {
        Ok(())
    }
    fn rejoin_arena(&self, _player_uuid: Uuid) -> anyhow::Result<ArenaId> {
        Ok("bw_1".to_string())
    }
    fn spectate_arena(&self, _player_uuid: Uuid, _arena_id: &str) -> anyhow::Result<()> {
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
    fn online_in_mode(&self, _mode: BedwarsMode) -> usize {
        0
    }
    fn total_playing(&self) -> usize {
        0
    }
    fn player_arena(&self, player_uuid: Uuid) -> Option<ArenaId> {
        self.arenas.lock().get(&player_uuid).cloned()
    }
    fn player_team(&self, _player_uuid: Uuid) -> Option<TeamColor> {
        None
    }
    fn get_stats(&self, _player_uuid: Uuid) -> Option<BedwarsPlayerStats> {
        None
    }
    fn top_leaderboard(
        &self,
        _metric: LeaderboardMetric,
        _limit: usize,
    ) -> Vec<LeaderboardEntry> {
        Vec::new()
    }
    fn open_item_shop(&self, _player_uuid: Uuid) -> anyhow::Result<()> {
        Ok(())
    }
    fn open_upgrades_shop(&self, _player_uuid: Uuid) -> anyhow::Result<()> {
        Ok(())
    }
    fn open_quick_buy_editor(&self, _player_uuid: Uuid) -> anyhow::Result<()> {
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

struct MockLobby {
    sent: Mutex<Vec<(Uuid, LobbyKind)>>,
}

impl LobbyApi for MockLobby {
    fn main_lobby_world(&self) -> String {
        "lobby".to_string()
    }

    fn bedwars_lobby_world(&self) -> Option<String> {
        Some("bw_lobby".to_string())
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
            "lobby" => Some(LobbyKind::Main),
            "bw_lobby" => Some(LobbyKind::BedWars),
            "duels_lobby" => Some(LobbyKind::Duels),
            "skywars_lobby" => Some(LobbyKind::SkyWars),
            _ => None,
        }
    }

    fn send_to_lobby(&self, server: &dyn ServerHandle, uuid: Uuid, kind: LobbyKind) -> bool {
        self.sent.lock().push((uuid, kind));
        let world = match kind {
            LobbyKind::Main => "lobby",
            LobbyKind::BedWars => "bw_lobby",
            LobbyKind::Duels => "duels_lobby",
            LobbyKind::SkyWars => "skywars_lobby",
        };
        server.transfer_player_world(uuid, world, Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true))
    }
}

#[derive(Default)]
struct MockSkywars {
    in_skywars: Mutex<HashSet<Uuid>>,
}

impl SkywarsApi for MockSkywars {
    fn is_in_skywars(&self, uuid: Uuid) -> bool {
        self.in_skywars.lock().contains(&uuid)
    }

    fn is_in_active_skywars(&self, uuid: Uuid) -> bool {
        self.in_skywars.lock().contains(&uuid)
    }

    fn player_match_world(&self, uuid: Uuid) -> Option<String> {
        self.is_in_skywars(uuid)
            .then(|| "skywars_arena_1".to_string())
    }

    fn live_counts(&self) -> (usize, usize) {
        (self.in_skywars.lock().len(), 0)
    }

    fn mode_live_counts(&self, _mode_key: &str) -> usize {
        self.in_skywars.lock().len()
    }

    fn join_mode(
        &self,
        _server: &dyn ServerHandle,
        _services: &ServiceRegistry,
        _uuid: Uuid,
        _mode_key: &str,
    ) -> bool {
        false
    }

    fn open_mode_selector(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
        false
    }

    fn open_kit_selector(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
        false
    }

    fn open_perk_manager(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
        false
    }

    fn player_wins_and_kills(&self, _uuid: Uuid) -> (u32, u32) {
        (0, 0)
    }
}

struct TestHarness {
    _tmp: TempDir,
    server: Arc<MockServerHandle>,
    events: Arc<EventBus>,
    commands: Arc<CommandRegistry>,
    scheduler: Arc<TaskScheduler>,
    permissions: Arc<DefaultPermissionManager>,
    services: Arc<ServiceRegistry>,
    plugin: ReplayPlugin,
    ctx: PluginContext,
    tick_counter: u64,
}

impl TestHarness {
    fn new(lang: ServerLanguage, config: ReplayConfig) -> Self {
        let tmp = TempDir::new().unwrap();
        let data_dir = tmp.path().join("replays");
        let server = Arc::new(MockServerHandle::with_language(lang));
        let events = Arc::new(EventBus::new());
        server.attach_event_bus(Arc::clone(&events));
        let services = Arc::new(ServiceRegistry::new());
        let commands = Arc::new(CommandRegistry::with_services(Arc::clone(&services)));
        let scheduler = Arc::new(TaskScheduler::new());
        let permissions = Arc::new(DefaultPermissionManager::new());

        let _ = server.load_world("lobby", std::path::Path::new("maps/lobby"), "empty");
        let _ = server.load_world("bw_lobby", std::path::Path::new("maps/bw_lobby"), "empty");
        let _ = server.load_world(
            "duels_lobby",
            std::path::Path::new("maps/duels_lobby"),
            "empty",
        );
        let _ = server.load_world(
            "skywars_lobby",
            std::path::Path::new("maps/skywars_lobby"),
            "empty",
        );

        let plugin = ReplayPlugin::with_config(config, data_dir.clone());
        let ctx = PluginContext {
            plugin_id: plugin.metadata().id,
            data_dir,
            server: server.clone(),
            events: Arc::clone(&events),
            commands: Arc::clone(&commands),
            scheduler: Arc::clone(&scheduler),
            permissions: permissions.clone(),
            bungee: BungeeApi::new(server.clone()),
            services: Arc::clone(&services),
        };
        plugin.on_enable(&ctx).expect("plugin enable must succeed");

        Self {
            _tmp: tmp,
            server,
            events,
            commands,
            scheduler,
            permissions,
            services,
            plugin,
            ctx,
            tick_counter: 0,
        }
    }

    fn tick(&mut self, n: usize) {
        for _ in 0..n {
            self.tick_counter += 1;
            self.scheduler.tick(self.tick_counter, self.server.as_ref());
        }
    }

    fn replay_api(&self) -> Arc<dyn ReplayApi> {
        self.services
            .get::<Arc<dyn ReplayApi>>()
            .expect("ReplayApi must be registered")
    }

    fn dispatch_cmd(&self, sender: CommandSender, line: &str) -> CommandDispatchResult {
        self.commands.dispatch(
            sender,
            line,
            self.server.clone(),
            self.permissions.clone(),
            BungeeApi::new(self.server.clone()),
        )
    }

    fn interact_item(&self, uuid: Uuid, item_id: i16) -> PlayerInteractEvent {
        let mut ev = PlayerInteractEvent {
            uuid,
            item: Some(ItemStack::new(item_id, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        self.events.fire(&mut ev);
        ev
    }
}

#[test]
fn plugin_enable_registers_replay_api_and_disable_cleans_up() {
    let h = TestHarness::new(ServerLanguage::Zh, ReplayConfig::default());
    let meta = h.plugin.metadata();
    assert_eq!(meta.id, "a05777mc-replay");
    assert_eq!(meta.name, "Replay");
    assert!(h.services.get::<Arc<dyn ReplayApi>>().is_some());

    // Start a locked active recording so shutdown persists it!
    let alice = Uuid::new_v4();
    let api = h.replay_api();
    let active_id = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "duels_shutdown",
            "maps/duels/colosseum",
            "Colosseum",
            vec![ReplayParticipantSeed {
                uuid: alice,
                username: "Alice".to_string(),
                team: None,
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    assert!(api.lock_replay(&active_id, "shutdown evidence"));

    h.plugin.on_disable(&h.ctx).unwrap();
    assert!(h.services.get::<Arc<dyn ReplayApi>>().is_none());
    // Locked in-progress replay was preserved on shutdown!
    assert!(h.plugin.runtime().storage.get_entry(&active_id).is_some());
    assert!(h
        .plugin
        .runtime()
        .storage
        .replay_file_path(&active_id)
        .is_file());
}

#[test]
fn duels_and_bedwars_20hz_delta_recording_gzip_round_trip_and_cap() {
    let cfg = ReplayConfig {
        max_record_ticks: 25,
        ..Default::default()
    };
    let mut h = TestHarness::new(ServerLanguage::En, cfg);

    let alice = Uuid::new_v4();
    let bob = Uuid::new_v4();
    let mut a_snap = make_player(
        1,
        alice,
        "Alice",
        "duels_arena_1",
        Location::new(0.5, 65.0, -10.5, 0.0, 0.0, true),
    );
    let mut b_snap = make_player(
        2,
        bob,
        "Bob",
        "duels_arena_1",
        Location::new(0.5, 65.0, 10.5, 180.0, 0.0, true),
    );
    h.server.add_player(a_snap.clone());
    h.server.add_player(b_snap.clone());
    h.server.seed_player_skin(alice, "alice_skin", Some("alice_sig".to_string()));
    h.server.set_player_slot(alice, 36, Some(ItemStack::new(276, 1, 0))); // Diamond sword
    h.server.set_player_slot(alice, 5, Some(ItemStack::new(310, 1, 0))); // Diamond helmet

    let api = h.replay_api();
    let duel_id = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "duels_arena_1",
            "maps/duels/colosseum",
            "Colosseum",
            vec![
                ReplayParticipantSeed {
                    uuid: alice,
                    username: "Alice".to_string(),
                    team: Some("A".to_string()),
                    skin_value: None, // should auto-capture from server skin!
                    skin_signature: None,
                },
                ReplayParticipantSeed {
                    uuid: bob,
                    username: "Bob".to_string(),
                    team: Some("B".to_string()),
                    skin_value: Some("bob_skin".to_string()),
                    skin_signature: Some("bob_sig".to_string()),
                },
            ],
        )
        .expect("duels recording must start");
    assert!(duel_id.starts_with("D-"));
    assert_eq!(api.active_replay_for_player(alice).as_deref(), Some(duel_id.as_str()));

    // Tick 0: initial snapshot
    h.tick(1);

    // Tick 1: completely idle (no move, no event) -> delta compression emits 0 frames!
    h.tick(1);

    // Tick 2: Alice moves, swings bow, Bob takes melee damage & block placed
    a_snap.location.z = -8.0;
    a_snap.location.yaw = 12.0;
    h.server.add_player(a_snap.clone());
    h.server.set_player_sneaking(bob, true);
    h.server.set_fire_ticks(bob, 40);
    api.record_block_change(
        "duels_arena_1",
        BlockPos::new(1, 65, 1),
        BlockState::AIR,
        BlockState::new(51, 0),
    );
    let mut bow_ev = PlayerShootBowEvent {
        uuid: alice,
        bow: ItemStack::new(261, 1, 0),
        force: 1.0,
        cancelled: false,
    };
    h.events.fire(&mut bow_ev);
    let mut dmg_ev = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 6.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    h.events.fire(&mut dmg_ev);
    api.record_custom_event(
        "duels_arena_1",
        "pearl",
        Some(alice),
        None,
        "ender_pearl_landed",
    );
    h.tick(1);

    // Tick 3: Bob dies
    let mut death_ev = PlayerDeathEvent {
        uuid: bob,
        killer: Some(alice),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.events.fire(&mut death_ev);
    api.record_custom_event("duels_arena_1", "kill", Some(alice), Some(bob), "diamond_sword");
    h.tick(1);

    let saved_id = api
        .finish_recording("duels_arena_1", "Alice")
        .expect("finish_recording must return saved id");
    assert_eq!(saved_id, duel_id);
    assert_eq!(api.active_replay_for_player(alice), None);
    assert_eq!(api.latest_replay_for_player(alice).as_deref(), Some(duel_id.as_str()));
    assert_eq!(api.latest_replay_for_player(bob).as_deref(), Some(duel_id.as_str()));

    // Verify gzip file on disk & reload from scratch after draining background writes.
    h.plugin.runtime().storage.flush_sync();
    let gz_path = h.plugin.runtime().storage.replay_file_path(&duel_id);
    assert!(gz_path.is_file());
    let loaded = load_replay_file(&gz_path).expect("gzip replay must load");
    assert_eq!(loaded.format_version, 1);
    assert_eq!(loaded.header.kind, ReplayMatchKind::Duels);
    assert_eq!(loaded.header.duration_ticks, 4);
    assert_eq!(
        loaded.header.participants[0].skin_value.as_deref(),
        Some("alice_skin")
    );
    // Tick 1 was completely idle and skipped by delta compression!
    let ticks: Vec<u32> = loaded.frames.iter().map(|f| f.tick).collect();
    assert_eq!(ticks, vec![0, 2, 3]);
    assert_eq!(loaded.frames[1].blocks.len(), 1);
    assert_eq!(loaded.custom_events.len(), 2);

    // Reload index.json into a brand-new ReplayStorage instance.
    let fresh_storage = ReplayStorage::new(h.plugin.runtime().storage.data_dir());
    fresh_storage.load_index().unwrap();
    assert_eq!(fresh_storage.latest_for_player(alice).as_deref(), Some(duel_id.as_str()));

    // Record a BedWars match exceeding `max_record_ticks = 25` to verify cap enforcement!
    b_snap.world = "bw_arena_1".to_string();
    h.server.add_player(b_snap.clone());
    let bw_id = api
        .start_recording(
            ReplayMatchKind::BedWars,
            "solo",
            "bw_arena_1",
            "maps/bedwars/lighthouse",
            "Lighthouse",
            vec![ReplayParticipantSeed {
                uuid: bob,
                username: "Bob".to_string(),
                team: Some("Red".to_string()),
                skin_value: None,
                skin_signature: None,
            }],
        )
        .expect("bedwars recording must start");
    assert!(bw_id.starts_with("BW-"));
    api.record_custom_event("bw_arena_1", "bed_break", Some(bob), None, "Blue Bed");
    for i in 0..40 {
        b_snap.location.x = f64::from(i);
        h.server.add_player(b_snap.clone());
        h.tick(1);
    }
    let bw_saved = api.finish_recording("bw_arena_1", "Red Team").unwrap();
    let bw_file = h.plugin.runtime().storage.load_replay(&bw_saved).unwrap();
    assert_eq!(bw_file.header.kind, ReplayMatchKind::BedWars);
    assert_eq!(bw_file.header.duration_ticks, 25); // strictly capped at max_record_ticks!

    // Abort recording test
    let _aborted = api
        .start_recording(
            ReplayMatchKind::Duels,
            "nodebuff_1v1",
            "duels_abort",
            "maps/duels/temple",
            "Temple",
            vec![ReplayParticipantSeed {
                uuid: alice,
                username: "Alice".to_string(),
                team: None,
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    api.abort_recording("duels_abort");
    assert_eq!(api.active_replay_for_player(alice), None);
    assert!(api.finish_recording("duels_abort", "none").is_none());
}

#[test]
fn report_locking_works_on_active_and_finished_replays_and_survives_retention_pruning() {
    let cfg = ReplayConfig {
        max_unlocked_replays: 2,
        ..Default::default()
    };
    let mut h = TestHarness::new(ServerLanguage::Zh, cfg);
    let api = h.replay_api();
    let alice = Uuid::new_v4();

    let seed = || {
        vec![ReplayParticipantSeed {
            uuid: alice,
            username: "Alice".to_string(),
            team: None,
            skin_value: None,
            skin_signature: None,
        }]
    };

    // 1. Lock an ACTIVE in-progress recording (e.g. player reported mid-match!)
    let active_locked_id = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "arena_active_lock",
            "maps/duels/colosseum",
            "Colosseum",
            seed(),
        )
        .unwrap();
    assert!(api.lock_replay(&active_locked_id, "Report #101 (mid-match)"));
    h.tick(2);
    api.finish_recording("arena_active_lock", "Alice").unwrap();

    let entry1 = h
        .plugin
        .runtime()
        .storage
        .get_entry(&active_locked_id)
        .unwrap();
    assert!(entry1.locked);
    assert_eq!(
        entry1.lock_reason.as_deref(),
        Some("Report #101 (mid-match)")
    );

    // 2. Finish a replay unlocked, then lock it AFTER saving (e.g. post-match report!)
    let post_locked_id = api
        .start_recording(
            ReplayMatchKind::BedWars,
            "quads",
            "arena_post_lock",
            "maps/bedwars/castle",
            "Castle",
            seed(),
        )
        .unwrap();
    h.tick(2);
    api.finish_recording("arena_post_lock", "Blue").unwrap();
    assert!(api.lock_replay(&post_locked_id, "Report #102 (post-match)"));

    // 3. Save 4 more unlocked replays so retention pruning (max_unlocked = 2) kicks in!
    let mut unlocked_ids = Vec::new();
    for i in 0..4 {
        let world = format!("arena_u_{i}");
        let id = api
            .start_recording(
                ReplayMatchKind::Duels,
                "nodebuff_1v1",
                &world,
                "maps/duels/temple",
                "Temple",
                seed(),
            )
            .unwrap();
        h.tick(1);
        api.finish_recording(&world, "Alice").unwrap();
        unlocked_ids.push(id);
    }

    let storage = &h.plugin.runtime().storage;
    storage.flush_sync();
    // Both locked replays MUST survive!
    assert!(storage.get_entry(&active_locked_id).is_some());
    assert!(storage.replay_file_path(&active_locked_id).is_file());
    assert!(storage.get_entry(&post_locked_id).is_some());
    assert!(storage.replay_file_path(&post_locked_id).is_file());
    // Exactly 2 unlocked replays remain alongside the 2 locked replays => total 4 entries!
    assert_eq!(storage.entry_count(), 4);
    let remaining_unlocked = unlocked_ids
        .iter()
        .filter(|id| storage.get_entry(id).is_some())
        .count();
    assert_eq!(remaining_unlocked, 2);

    // Verify reloaded ReplayFile reflects post-save lock status!
    let loaded_post = storage.load_replay(&post_locked_id).unwrap();
    assert!(loaded_post.header.locked);
    assert_eq!(
        loaded_post.header.lock_reason.as_deref(),
        Some("Report #102 (post-match)")
    );
}

#[test]
fn live_npc_playback_controls_blocks_scrub_speed_pause_teleport_protections_and_teardown() {
    let mut h = TestHarness::new(ServerLanguage::En, ReplayConfig::default());
    let mock_lobby = Arc::new(MockLobby {
        sent: Mutex::new(Vec::new()),
    });
    let lobby_api: Arc<dyn LobbyApi> = mock_lobby.clone();
    h.services.register(lobby_api);

    let alice = Uuid::new_v4();
    let bob = Uuid::new_v4();
    let viewer = Uuid::new_v4();

    let mut a_snap = make_player(
        10,
        alice,
        "Alice",
        "arena_rec",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    );
    let mut b_snap = make_player(
        11,
        bob,
        "Bob",
        "arena_rec",
        Location::new(10.5, 65.0, 0.5, 180.0, 0.0, true),
    );
    h.server.add_player(a_snap.clone());
    h.server.add_player(b_snap.clone());
    h.server.set_player_slot(alice, 36, Some(ItemStack::new(276, 1, 0))); // Diamond sword
    h.server.set_player_slot(alice, 5, Some(ItemStack::new(310, 1, 0))); // Diamond helmet

    let api = h.replay_api();
    let replay_id = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "arena_rec",
            "maps/duels/colosseum",
            "Colosseum",
            vec![
                ReplayParticipantSeed {
                    uuid: alice,
                    username: "Alice".to_string(),
                    team: Some("Red".to_string()),
                    skin_value: Some("skin_a".to_string()),
                    skin_signature: Some("sig_a".to_string()),
                },
                ReplayParticipantSeed {
                    uuid: bob,
                    username: "Bob".to_string(),
                    team: Some("Blue".to_string()),
                    skin_value: Some("skin_b".to_string()),
                    skin_signature: Some("sig_b".to_string()),
                },
            ],
        )
        .unwrap();

    let block_early = BlockPos::new(5, 65, 5);
    let block_late = BlockPos::new(6, 65, 5);
    let wool_red = BlockState::new(35, 14);
    let sandstone = BlockState::new(24, 0);

    // Record 260 ticks (13 seconds).
    for tick in 0..260u32 {
        if tick == 5 {
            a_snap.location.x = 3.5;
            h.server.add_player(a_snap.clone());
            h.server.set_player_sneaking(bob, true);
            let mut interact = PlayerInteractEvent {
                uuid: alice,
                item: Some(ItemStack::new(276, 1, 0)),
                clicked_block: None,
                face: None,
                is_right_click: false,
                cancelled: false,
            };
            h.events.fire(&mut interact);
        }
        if tick == 10 {
            let mut dmg = PlayerDamageEvent {
                uuid: bob,
                attacker: Some(alice),
                damage: 4.0,
                cause: DamageCause::Melee,
                cancelled: false,
            };
            h.events.fire(&mut dmg);
        }
        if tick == 20 {
            api.record_block_change("arena_rec", block_early, BlockState::AIR, wool_red);
        }
        if tick == 220 {
            b_snap.location.z = 8.5;
            h.server.add_player(b_snap.clone());
            api.record_block_change("arena_rec", block_late, BlockState::AIR, sandstone);
            let mut death = PlayerDeathEvent {
                uuid: bob,
                killer: Some(alice),
                cause: DamageCause::Melee,
                death_message: None,
                keep_inventory: false,
            };
            h.events.fire(&mut death);
        }
        h.tick(1);
    }
    api.finish_recording("arena_rec", "Alice").unwrap();

    // Put staff viewer into duels_lobby and run `/replay watch <id>`!
    h.permissions.grant_permission(viewer, PERM_STAFF);
    h.server.add_player(make_player(
        20,
        viewer,
        "Spectator",
        "duels_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    ));
    h.server.add_potion_effect(viewer, 1, 0, 200);
    h.server.clear_recorded();

    let res = h.dispatch_cmd(
        CommandSender::Player {
            uuid: viewer,
            name: "Spectator".to_string(),
        },
        &format!("/replay watch {replay_id}"),
    );
    assert_eq!(res, CommandDispatchResult::Executed);
    assert!(api.is_watching_replay(viewer));

    let replay_world = h
        .plugin
        .runtime()
        .playback
        .viewer_replay_world(viewer)
        .expect("viewer must be in replay world");
    assert!(replay_world.starts_with("replay_"));
    assert_eq!(h.server.player_world(viewer).as_deref(), Some(replay_world.as_str()));
    assert_eq!(h.server.get_player(viewer).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(h.server.player_flight(viewer), (true, true));
    assert!(h.server.get_player(viewer).unwrap().invisible);
    assert!(h.server.potion_effects(viewer).is_empty());
    assert!(h
        .server
        .anticheat_movement_exemptions()
        .iter()
        .any(|&(u, ticks)| u == viewer && ticks >= 40));

    // Verify all 7 interactive hotbar slots!
    assert_eq!(h.server.get_player_slot(viewer, HOTBAR_SLOT_TELEPORT).unwrap().item_id, ITEM_COMPASS);
    assert_eq!(h.server.get_player_slot(viewer, HOTBAR_SLOT_REWIND).unwrap().item_id, ITEM_ARROW);
    assert_eq!(h.server.get_player_slot(viewer, HOTBAR_SLOT_SLOWER).unwrap().item_id, ITEM_SUGAR);
    assert_eq!(h.server.get_player_slot(viewer, HOTBAR_SLOT_PAUSE).unwrap().item_id, ITEM_EMERALD);
    assert_eq!(h.server.get_player_slot(viewer, HOTBAR_SLOT_FASTER).unwrap().item_id, ITEM_GLOWSTONE_DUST);
    assert_eq!(h.server.get_player_slot(viewer, HOTBAR_SLOT_FORWARD).unwrap().item_id, ITEM_BLAZE_POWDER);
    assert_eq!(h.server.get_player_slot(viewer, HOTBAR_SLOT_EXIT).unwrap().item_id, ITEM_BED);

    // Verify 2 NPCs spawned with recorded skins and look_at_players == false!
    let (_, _, _, npc_ids) = h.plugin.runtime().playback.session_snapshot(viewer).unwrap();
    assert_eq!(npc_ids.len(), 2);
    let alice_eid = npc_ids[0];
    let bob_eid = npc_ids[1];
    let active_npcs = h.server.active_npcs();
    assert_eq!(active_npcs[&alice_eid].skin_value.as_deref(), Some("skin_a"));
    assert_eq!(active_npcs[&bob_eid].skin_value.as_deref(), Some("skin_b"));
    assert!(!active_npcs[&alice_eid].look_at_players);

    // Verify sidebar scoreboard & ActionBar exist!
    let (sb_title, sb_lines) = h.server.sidebar_scoreboard(viewer).expect("scoreboard must be set");
    assert!(sb_title.contains("REPLAY"));
    assert!(sb_lines.iter().any(|l| l.contains(&replay_id)));
    assert!(!h.server.sent_action_bars().is_empty());

    // Step 25 ticks at 1.0x -> applies ticks 0..25!
    h.tick(25);
    assert_eq!(h.server.npc_location(alice_eid).unwrap().x, 3.5);
    assert_eq!(h.server.npc_equipment(alice_eid, 0).unwrap().item_id, 276);
    assert_eq!(h.server.npc_equipment(alice_eid, 4).unwrap().item_id, 310);
    assert_eq!(h.server.npc_flags(bob_eid), 0x02);
    assert!(h
        .server
        .entity_animations()
        .iter()
        .any(|a| a.entity_id == alice_eid && a.animation == 0));
    assert!(h
        .server
        .entity_statuses()
        .iter()
        .any(|s| s.entity_id == bob_eid && s.status == 2));
    assert_eq!(h.server.get_block_in(&replay_world, block_early), wool_red);
    assert_eq!(h.server.get_block_in(&replay_world, block_late), BlockState::AIR);

    // Test Speed Slower -> 0.5x (4 server ticks advance exactly 2 replay ticks).
    assert!(h.interact_item(viewer, ITEM_SUGAR).cancelled);
    let (before_half, speed_half, _, _) =
        h.plugin.runtime().playback.session_snapshot(viewer).unwrap();
    assert!((speed_half - 0.5).abs() < 1e-4);
    h.tick(4);
    let (after_half, _, _, _) = h.plugin.runtime().playback.session_snapshot(viewer).unwrap();
    assert_eq!(after_half, before_half + 2);

    // Test Speed Faster -> 1.0x -> 2.0x -> 4.0x (2 server ticks at 4.0x advance 8 replay ticks).
    h.interact_item(viewer, ITEM_GLOWSTONE_DUST); // 1.0x
    h.interact_item(viewer, ITEM_GLOWSTONE_DUST); // 2.0x
    let (before_2x, speed_2x, _, _) =
        h.plugin.runtime().playback.session_snapshot(viewer).unwrap();
    assert!((speed_2x - 2.0).abs() < 1e-4);
    h.tick(2);
    let (after_2x, _, _, _) = h.plugin.runtime().playback.session_snapshot(viewer).unwrap();
    assert_eq!(after_2x, before_2x + 4);

    h.interact_item(viewer, ITEM_GLOWSTONE_DUST); // 4.0x
    let (before_4x, speed_4x, _, _) =
        h.plugin.runtime().playback.session_snapshot(viewer).unwrap();
    assert!((speed_4x - 4.0).abs() < 1e-4);
    h.tick(2);
    let (after_4x, _, _, _) = h.plugin.runtime().playback.session_snapshot(viewer).unwrap();
    assert_eq!(after_4x, before_4x + 8);

    // Test Pause / Resume toggle!
    h.interact_item(viewer, ITEM_EMERALD);
    let (paused_tick, _, is_paused, _) =
        h.plugin.runtime().playback.session_snapshot(viewer).unwrap();
    assert!(is_paused);
    assert_eq!(
        h.server.get_player_slot(viewer, HOTBAR_SLOT_PAUSE).unwrap().item_id,
        ITEM_REDSTONE_BLOCK
    );
    h.tick(10);
    assert_eq!(
        h.plugin.runtime().playback.session_snapshot(viewer).unwrap().0,
        paused_tick
    );

    // Test Fast-Forward +10s (+200 ticks): applies block at tick 220 (`sandstone`) & moves Bob!
    h.interact_item(viewer, ITEM_BLAZE_POWDER);
    let (ff_tick, _, _, _) = h.plugin.runtime().playback.session_snapshot(viewer).unwrap();
    assert_eq!(ff_tick, paused_tick + 200);
    assert_eq!(h.server.get_block_in(&replay_world, block_late), sandstone);
    assert_eq!(h.server.npc_location(bob_eid).unwrap().z, 8.5);

    // Test Rewind -10s (-200 ticks): cleanly reverts `block_late` back to AIR and restores Bob!
    h.interact_item(viewer, ITEM_ARROW);
    let (rw_tick, _, _, _) = h.plugin.runtime().playback.session_snapshot(viewer).unwrap();
    assert_eq!(rw_tick, paused_tick);
    assert_eq!(h.server.get_block_in(&replay_world, block_late), BlockState::AIR);
    assert_eq!(h.server.get_block_in(&replay_world, block_early), wool_red);
    assert_eq!(h.server.npc_location(bob_eid).unwrap().z, 0.5);

    // Rewind a second time (-200 ticks -> clamps to 0): reverts `block_early` back to AIR too!
    h.interact_item(viewer, ITEM_ARROW);
    assert_eq!(h.plugin.runtime().playback.session_snapshot(viewer).unwrap().0, 0);
    assert_eq!(h.server.get_block_in(&replay_world, block_early), BlockState::AIR);

    // Resume playback and check slot swaps back to Emerald.
    h.interact_item(viewer, ITEM_REDSTONE_BLOCK);
    assert!(!h.plugin.runtime().playback.session_snapshot(viewer).unwrap().2);
    assert_eq!(
        h.server.get_player_slot(viewer, HOTBAR_SLOT_PAUSE).unwrap().item_id,
        ITEM_EMERALD
    );

    // Test Compass teleport cycling across Alice -> Bob!
    h.interact_item(viewer, ITEM_COMPASS);
    assert!((h.server.get_player(viewer).unwrap().location.x - 0.5).abs() < 1e-4);
    h.interact_item(viewer, ITEM_COMPASS);
    assert!((h.server.get_player(viewer).unwrap().location.x - 10.5).abs() < 1e-4);

    // Test Replay World Protections!
    let mut bb = BlockBreakEvent {
        uuid: viewer,
        pos: block_early,
        previous_state: wool_red,
        cancelled: false,
    };
    h.events.fire(&mut bb);
    assert!(bb.cancelled);

    let mut bp = BlockPlaceEvent {
        uuid: viewer,
        pos: block_early,
        placed_against: BlockPos::new(5, 64, 5),
        new_state: wool_red,
        cancelled: false,
    };
    h.events.fire(&mut bp);
    assert!(bp.cancelled);

    let mut dmg = PlayerDamageEvent {
        uuid: viewer,
        attacker: None,
        damage: 5.0,
        cause: DamageCause::Fall,
        cancelled: false,
    };
    h.events.fire(&mut dmg);
    assert!(dmg.cancelled);

    let mut drop = PlayerDropItemEvent {
        uuid: viewer,
        slot: 36,
        item: ItemStack::new(ITEM_COMPASS, 1, 0),
        cancelled: false,
    };
    h.events.fire(&mut drop);
    assert!(drop.cancelled);

    let mut pickup = PlayerPickupItemEvent {
        uuid: viewer,
        entity_id: EntityId(999),
        item: ItemStack::new(265, 1, 0),
        cancelled: false,
    };
    h.events.fire(&mut pickup);
    assert!(pickup.cancelled);

    let mut ent = PlayerInteractEntityEvent {
        uuid: viewer,
        target_entity_id: alice_eid,
        is_attack: true,
        npc_id: None,
        cancelled: false,
    };
    h.events.fire(&mut ent);
    assert!(ent.cancelled);

    let mut inv_click = InventoryClickEvent {
        uuid: viewer,
        window_id: 0,
        slot: 36,
        button: 0,
        mode: 0,
        clicked_item: Some(ItemStack::new(ITEM_COMPASS, 1, 0)),
        cancelled: false,
    };
    h.events.fire(&mut inv_click);
    assert!(inv_click.cancelled);

    // Test Exit Bed click -> full clean teardown, return to Duels lobby, and unload replay world!
    h.interact_item(viewer, ITEM_BED);
    assert!(!api.is_watching_replay(viewer));
    assert!(h.server.active_npcs().is_empty());
    assert!(h.server.sidebar_scoreboard(viewer).is_none());
    assert_eq!(h.server.player_flight(viewer), (false, false));
    assert!(!h.server.get_player(viewer).unwrap().invisible);
    assert!(h.server.get_player_slot(viewer, HOTBAR_SLOT_EXIT).is_none());
    assert_eq!(h.server.player_world(viewer).as_deref(), Some("duels_lobby"));
    assert_eq!(*mock_lobby.sent.lock(), vec![(viewer, LobbyKind::Duels)]);
    assert!(!h.server.world_names().contains(&replay_world));
}

#[test]
fn browser_gui_window_85_click_starts_playback_and_respects_staff_scope() {
    let mut h = TestHarness::new(ServerLanguage::Zh, ReplayConfig::default());
    let api = h.replay_api();

    let alice = Uuid::new_v4();
    let charlie = Uuid::new_v4();
    let staff = Uuid::new_v4();
    h.permissions.grant_permission(staff, PERM_STAFF);

    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    ));
    h.server.add_player(make_player(
        2,
        staff,
        "Moderator",
        "lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    ));

    // Replay 1: Alice's Duels match (locked)
    let r_alice = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "arena_a",
            "maps/duels/colosseum",
            "角斗场",
            vec![ReplayParticipantSeed {
                uuid: alice,
                username: "Alice".to_string(),
                team: None,
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    h.tick(2);
    api.finish_recording("arena_a", "Alice").unwrap();
    assert!(api.lock_replay(&r_alice, "举报取证"));

    // Replay 2: Charlie's BedWars match (unlocked)
    let _r_charlie = api
        .start_recording(
            ReplayMatchKind::BedWars,
            "solo",
            "arena_c",
            "maps/bedwars/lighthouse",
            "灯塔",
            vec![ReplayParticipantSeed {
                uuid: charlie,
                username: "Charlie".to_string(),
                team: Some("Red".to_string()),
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    h.tick(2);
    api.finish_recording("arena_c", "Red").unwrap();

    // Non-staff Alice runs `/replay` -> sees only 1 replay item (slot 0) + toolbar items!
    let res = h.dispatch_cmd(
        CommandSender::Player {
            uuid: alice,
            name: "Alice".to_string(),
        },
        "/replay",
    );
    assert_eq!(res, CommandDispatchResult::Executed);
    let alice_gui = h
        .server
        .opened_guis()
        .into_iter()
        .find(|g| g.uuid == alice && g.window_id == REPLAY_BROWSER_WINDOW_ID)
        .expect("window_id = 85 must open for Alice");
    let alice_replay_slots: Vec<_> = alice_gui.items.iter().filter(|(s, _)| *s < 45).collect();
    assert_eq!(alice_replay_slots.len(), 1);
    assert_eq!(alice_replay_slots[0].0, 0);
    // Non-staff Alice MUST NOT see `[已锁定]`, `举报取证`, or enchant glint on her locked replay!
    assert!(
        alice_replay_slots[0].1.enchants().is_empty(),
        "non-staff must not see locked enchant glint"
    );
    let alice_item_name = alice_replay_slots[0].1.display_name().unwrap();
    assert!(alice_item_name.contains(&r_alice));
    assert!(!alice_item_name.contains("已锁定"));
    assert!(!alice_item_name.contains("LOCKED"));
    for line in alice_replay_slots[0].1.lore() {
        assert!(!line.contains("已锁定"), "non-staff lore leaked lock: {line}");
        assert!(!line.contains("举报取证"), "non-staff lore leaked reason: {line}");
    }

    // Staff runs `/replay gui` -> sees BOTH replays (slots 0 and 1), WITH lock badge, reason, and glint!
    h.dispatch_cmd(
        CommandSender::Player {
            uuid: staff,
            name: "Moderator".to_string(),
        },
        "/replay gui",
    );
    let staff_gui = h
        .server
        .opened_guis()
        .into_iter()
        .find(|g| g.uuid == staff && g.window_id == REPLAY_BROWSER_WINDOW_ID)
        .expect("window_id = 85 must open for Staff");
    let staff_replay_slots: Vec<_> = staff_gui.items.iter().filter(|(s, _)| *s < 45).collect();
    assert_eq!(staff_replay_slots.len(), 2);
    let staff_locked_item = staff_replay_slots
        .iter()
        .find(|(_, stack)| stack.display_name().is_some_and(|n| n.contains(&r_alice)))
        .expect("staff must see Alice's replay");
    assert!(
        !staff_locked_item.1.enchants().is_empty(),
        "staff must see locked enchant glint"
    );
    assert!(staff_locked_item
        .1
        .display_name()
        .unwrap()
        .contains("已锁定"));
    assert!(staff_locked_item
        .1
        .lore()
        .iter()
        .any(|l| l.contains("举报取证")));

    // Alice clicks slot 0 -> closes window 85 & starts live NPC playback immediately!
    let mut click = InventoryClickEvent {
        uuid: alice,
        window_id: REPLAY_BROWSER_WINDOW_ID,
        slot: 0,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut click);
    assert!(click.cancelled);
    assert!(h
        .server
        .closed_windows()
        .contains(&(alice, REPLAY_BROWSER_WINDOW_ID)));
    assert!(api.is_watching_replay(alice));
}

#[test]
fn playback_guards_block_auth_locked_duels_busy_non_lobby_and_already_watching() {
    let mut h = TestHarness::new(ServerLanguage::En, ReplayConfig::default());

    let auth = Arc::new(MockAuth {
        locked: Mutex::new(HashSet::new()),
    });
    let duels = Arc::new(MockDuels {
        busy: Mutex::new(HashSet::new()),
    });
    let lobby = Arc::new(MockLobby {
        sent: Mutex::new(Vec::new()),
    });
    let auth_api: Arc<dyn AuthApi> = auth.clone();
    let duels_api: Arc<dyn DuelsApi> = duels.clone();
    let lobby_api: Arc<dyn LobbyApi> = lobby;
    h.services.register(auth_api);
    h.services.register(duels_api);
    h.services.register(lobby_api);

    let alice = Uuid::new_v4();
    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    ));

    let api = h.replay_api();
    let rid = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "arena_guard",
            "maps/duels/colosseum",
            "Colosseum",
            vec![ReplayParticipantSeed {
                uuid: alice,
                username: "Alice".to_string(),
                team: None,
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    h.tick(1);
    api.finish_recording("arena_guard", "Alice").unwrap();

    // 1. Auth locked -> blocks start_watching, open_replay_browser, and `/replay` command!
    auth.locked.lock().insert(alice);
    assert!(api.start_watching_replay(h.server.as_ref(), alice, &rid).is_err());
    assert!(!api.open_replay_browser(h.server.as_ref(), alice));
    h.dispatch_cmd(
        CommandSender::Player {
            uuid: alice,
            name: "Alice".to_string(),
        },
        "/replay",
    );
    assert!(h.server.opened_guis().is_empty());
    auth.locked.lock().remove(&alice);

    // 2. Active in Duels / queue -> blocks playback!
    duels.busy.lock().insert(alice);
    assert!(api.start_watching_replay(h.server.as_ref(), alice, &rid).is_err());
    duels.busy.lock().remove(&alice);

    // 3. Inside a non-lobby world (e.g. active BedWars arena) -> blocks playback!
    let _ = h.server.load_world("bw_arena_9", std::path::Path::new("maps/bw"), "empty");
    h.server.transfer_player_world(alice, "bw_arena_9", Location::default());
    assert!(api.start_watching_replay(h.server.as_ref(), alice, &rid).is_err());

    // 4. Return to lobby -> succeeds, then second start_watching while already watching fails!
    h.server.transfer_player_world(alice, "lobby", Location::default());
    assert!(api.start_watching_replay(h.server.as_ref(), alice, &rid).is_ok());
    assert!(api.start_watching_replay(h.server.as_ref(), alice, &rid).is_err());
}

#[test]
fn commands_quit_world_change_and_no_forbidden_player_strings() {
    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let mut h = TestHarness::new(lang, ReplayConfig::default());
        let api = h.replay_api();

        let alice = Uuid::new_v4();
        let admin = Uuid::new_v4();
        h.permissions.grant_permission(admin, PERM_ADMIN);
        h.permissions.grant_permission(admin, PERM_STAFF);

        h.server.add_player(make_player(
            1,
            alice,
            "Alice",
            "lobby",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
        ));
        h.server.add_player(make_player(
            2,
            admin,
            "Admin",
            "lobby",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
        ));

        let rid = api
            .start_recording(
                ReplayMatchKind::Duels,
                "classic_1v1",
                "arena_cmd",
                "maps/duels/colosseum",
                "Colosseum",
                vec![ReplayParticipantSeed {
                    uuid: alice,
                    username: "Alice".to_string(),
                    team: None,
                    skin_value: None,
                    skin_signature: None,
                }],
            )
            .unwrap();
        h.tick(3);
        api.finish_recording("arena_cmd", "Alice").unwrap();

        let alice_sender = CommandSender::Player {
            uuid: alice,
            name: "Alice".to_string(),
        };
        let admin_sender = CommandSender::Player {
            uuid: admin,
            name: "Admin".to_string(),
        };

        // Aliases `/replays` and `/rp` work!
        assert_eq!(
            h.dispatch_cmd(alice_sender.clone(), "/rp help"),
            CommandDispatchResult::Executed
        );
        assert_eq!(
            h.dispatch_cmd(alice_sender.clone(), "/replays list"),
            CommandDispatchResult::Executed
        );
        assert_eq!(
            h.dispatch_cmd(alice_sender.clone(), &format!("/replay info {rid}")),
            CommandDispatchResult::Executed
        );

        // Non-admin cannot `/replay lock`!
        h.dispatch_cmd(alice_sender.clone(), &format!("/replay lock {rid} nope"));
        assert!(!h.plugin.runtime().storage.get_entry(&rid).unwrap().locked);

        // Admin can `/replay lock`!
        h.dispatch_cmd(
            admin_sender.clone(),
            &format!("/replay lock {rid} Evidence #42"),
        );
        let locked_entry = h.plugin.runtime().storage.get_entry(&rid).unwrap();
        assert!(locked_entry.locked);
        assert_eq!(locked_entry.lock_reason.as_deref(), Some("Evidence #42"));

        // `/replay watch` then `/replay leave`
        h.dispatch_cmd(alice_sender.clone(), &format!("/replay watch {rid}"));
        assert!(api.is_watching_replay(alice));
        h.dispatch_cmd(alice_sender.clone(), "/replay leave");
        assert!(!api.is_watching_replay(alice));

        // Watch again -> teardown on external world transfer!
        h.dispatch_cmd(alice_sender.clone(), &format!("/replay watch {rid}"));
        let rw1 = h
            .plugin
            .runtime()
            .playback
            .viewer_replay_world(alice)
            .unwrap();
        h.server.transfer_player_world(alice, "lobby", Location::default());
        assert!(!api.is_watching_replay(alice));
        assert!(!h.server.world_names().contains(&rw1));

        // Watch again -> teardown on PlayerQuitEvent!
        h.dispatch_cmd(alice_sender.clone(), &format!("/replay watch {rid}"));
        let rw2 = h
            .plugin
            .runtime()
            .playback
            .viewer_replay_world(alice)
            .unwrap();
        let mut quit_ev = PlayerQuitEvent {
            uuid: alice,
            username: "Alice".to_string(),
            quit_message: None,
        };
        h.events.fire(&mut quit_ev);
        assert!(!api.is_watching_replay(alice));
        assert!(h.server.active_npcs().is_empty());
        assert!(!h.server.world_names().contains(&rw2));

        // Verify ZERO forbidden strings ("ELO", "匹配机制") in any player-facing output!
        for (_, msg) in h.server.sent_messages() {
            let plain = msg.to_plain_text();
            assert!(!plain.to_ascii_lowercase().contains("elo"), "forbidden text: {plain}");
            assert!(!plain.contains("匹配机制"), "forbidden text: {plain}");
        }
        for (_, bar) in h.server.sent_action_bars() {
            let plain = bar.to_plain_text();
            assert!(!plain.to_ascii_lowercase().contains("elo"), "forbidden bar: {plain}");
            assert!(!plain.contains("匹配机制"), "forbidden bar: {plain}");
        }
    }
}

#[test]
fn multi_step_same_block_rewind_end_auto_pause_restart_and_gui_pagination() {
    let cfg = ReplayConfig {
        scrub_ticks: 20, // 1s scrub step to verify precise multi-step rewind on same block
        ..Default::default()
    };
    let mut h = TestHarness::new(ServerLanguage::En, cfg);
    let api = h.replay_api();

    let alice = Uuid::new_v4();
    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "arena_blk",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    ));

    let pos = BlockPos::new(2, 65, 2);
    let wool = BlockState::new(35, 14);
    let stone = BlockState::new(1, 0);

    let rid = api
        .start_recording(
            ReplayMatchKind::BedWars,
            "doubles",
            "arena_blk",
            "maps/bedwars/lighthouse",
            "Lighthouse",
            vec![ReplayParticipantSeed {
                uuid: alice,
                username: "Alice".to_string(),
                team: Some("Red".to_string()),
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();

    // Tick 10: AIR -> WOOL, Tick 30: WOOL -> STONE, Tick 50: STONE -> AIR; total 60 ticks.
    for t in 0..60u32 {
        if t == 10 {
            api.record_block_change("arena_blk", pos, BlockState::AIR, wool);
        } else if t == 30 {
            api.record_block_change("arena_blk", pos, wool, stone);
        } else if t == 50 {
            api.record_block_change("arena_blk", pos, stone, BlockState::AIR);
        }
        h.tick(1);
    }
    api.finish_recording("arena_blk", "Red").unwrap();

    // Move Alice to lobby and start watching.
    h.server
        .transfer_player_world(alice, "lobby", Location::default());
    api.start_watching_replay(h.server.as_ref(), alice, &rid)
        .unwrap();
    let rw = h
        .plugin
        .runtime()
        .playback
        .viewer_replay_world(alice)
        .unwrap();

    // Play all 60 ticks to the end -> auto-pauses cleanly at tick 60, block is AIR!
    h.tick(60);
    let (cur, _, paused, _) = h.plugin.runtime().playback.session_snapshot(alice).unwrap();
    assert_eq!(cur, 60);
    assert!(paused);
    assert_eq!(h.server.get_block_in(&rw, pos), BlockState::AIR);
    assert_eq!(
        h.server.get_player_slot(alice, HOTBAR_SLOT_PAUSE).unwrap().item_id,
        ITEM_REDSTONE_BLOCK
    );

    // Rewind -20 -> tick 40 => reverts tick 50 (AIR -> STONE)!
    h.interact_item(alice, ITEM_ARROW);
    assert_eq!(h.plugin.runtime().playback.session_snapshot(alice).unwrap().0, 40);
    assert_eq!(h.server.get_block_in(&rw, pos), stone);

    // Rewind -20 -> tick 20 => reverts tick 30 (STONE -> WOOL)!
    h.interact_item(alice, ITEM_ARROW);
    assert_eq!(h.plugin.runtime().playback.session_snapshot(alice).unwrap().0, 20);
    assert_eq!(h.server.get_block_in(&rw, pos), wool);

    // Rewind -20 -> tick 0 => reverts tick 10 (WOOL -> AIR)!
    h.interact_item(alice, ITEM_ARROW);
    assert_eq!(h.plugin.runtime().playback.session_snapshot(alice).unwrap().0, 0);
    assert_eq!(h.server.get_block_in(&rw, pos), BlockState::AIR);

    // Fast-forward back to end (3 steps * 20 = 60), then click Resume (Redstone Block) -> restarts at tick 0!
    h.interact_item(alice, ITEM_BLAZE_POWDER);
    h.interact_item(alice, ITEM_BLAZE_POWDER);
    h.interact_item(alice, ITEM_BLAZE_POWDER);
    assert_eq!(h.plugin.runtime().playback.session_snapshot(alice).unwrap().0, 60);
    h.interact_item(alice, ITEM_REDSTONE_BLOCK);
    let (restarted_tick, _, paused_after, _) =
        h.plugin.runtime().playback.session_snapshot(alice).unwrap();
    assert_eq!(restarted_tick, 0);
    assert!(!paused_after);

    // Exit cleanly
    h.interact_item(alice, ITEM_BED);
    assert!(!api.is_watching_replay(alice));

    // Create 47 more replays so total = 48 (> 45 per page) and test GUI pagination + Close button!
    for i in 0..47 {
        let w = format!("arena_pg_{i}");
        api.start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            &w,
            "maps/duels/colosseum",
            "Colosseum",
            vec![ReplayParticipantSeed {
                uuid: alice,
                username: "Alice".to_string(),
                team: None,
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
        h.tick(1);
        api.finish_recording(&w, "Alice").unwrap();
    }

    h.server.clear_recorded();
    assert!(api.open_replay_browser(h.server.as_ref(), alice));
    // Page 0 has 45 replay slots + Next arrow at SLOT_NEXT_PAGE!
    let p0 = h.server.opened_guis().last().unwrap().clone();
    assert_eq!(p0.window_id, REPLAY_BROWSER_WINDOW_ID);
    assert!(p0.items.iter().any(|(s, _)| *s == SLOT_NEXT_PAGE));
    assert!(!p0.items.iter().any(|(s, _)| *s == SLOT_PREV_PAGE));

    // Click Next Page -> opens page 1 with 3 remaining replays + Prev arrow!
    let mut next_click = InventoryClickEvent {
        uuid: alice,
        window_id: REPLAY_BROWSER_WINDOW_ID,
        slot: SLOT_NEXT_PAGE as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut next_click);
    let p1 = h.server.opened_guis().last().unwrap().clone();
    let p1_replays = p1.items.iter().filter(|(s, _)| *s < 45).count();
    assert_eq!(p1_replays, 3);
    assert!(p1.items.iter().any(|(s, _)| *s == SLOT_PREV_PAGE));
    assert!(!p1.items.iter().any(|(s, _)| *s == SLOT_NEXT_PAGE));

    // Click Prev Page -> back to page 0, then click Close!
    let mut prev_click = InventoryClickEvent {
        uuid: alice,
        window_id: REPLAY_BROWSER_WINDOW_ID,
        slot: SLOT_PREV_PAGE as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut prev_click);
    let mut close_click = InventoryClickEvent {
        uuid: alice,
        window_id: REPLAY_BROWSER_WINDOW_ID,
        slot: SLOT_CLOSE as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut close_click);
    assert!(h
        .server
        .closed_windows()
        .contains(&(alice, REPLAY_BROWSER_WINDOW_ID)));

    // Path traversal guard in watch / lock!
    assert!(api
        .start_watching_replay(h.server.as_ref(), alice, "../../etc/passwd")
        .is_err());
    assert!(!api.lock_replay("../escape", "bad"));
}

#[test]
fn bedwars_api_blocks_replay_watch_even_without_lobby_api() {
    let mut h = TestHarness::new(ServerLanguage::En, ReplayConfig::default());
    // Deliberately do NOT register LobbyApi — only BedwarsApi!
    let bw = Arc::new(MockBedwars::default());
    let bw_api: Arc<dyn BedwarsApi> = bw.clone();
    h.services.register(bw_api);

    let alice = Uuid::new_v4();
    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "bw_arena_1",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    ));

    let api = h.replay_api();
    let rid = api
        .start_recording(
            ReplayMatchKind::BedWars,
            "solo",
            "bw_rec_1",
            "maps/bedwars/lighthouse",
            "Lighthouse",
            vec![ReplayParticipantSeed {
                uuid: alice,
                username: "Alice".to_string(),
                team: Some("Red".to_string()),
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    h.tick(2);
    api.finish_recording("bw_rec_1", "Red").unwrap();

    // While BedwarsApi reports Alice in an arena, `/replay watch` MUST be rejected!
    bw.arenas.lock().insert(alice, "bw_arena_1".to_string());
    assert!(api.start_watching_replay(h.server.as_ref(), alice, &rid).is_err());
    assert!(!api.is_watching_replay(alice));

    // Once Alice leaves the BedWars arena, watching succeeds!
    bw.arenas.lock().remove(&alice);
    assert!(api.start_watching_replay(h.server.as_ref(), alice, &rid).is_ok());
    assert!(api.is_watching_replay(alice));
}

#[test]
fn world_change_low_priority_teardown_preserves_lobby_high_setup_and_gamemode() {
    let mut h = TestHarness::new(ServerLanguage::En, ReplayConfig::default());
    let lobby = Arc::new(MockLobby {
        sent: Mutex::new(Vec::new()),
    });
    let lobby_api: Arc<dyn LobbyApi> = lobby.clone();
    h.services.register(lobby_api);

    // Register a simulated `LobbyPlugin` listener at `EventPriority::High` that applies
    // Adventure mode + Lobby hotbar item + Lobby scoreboard upon entering any lobby world.
    let order_log = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    {
        let srv = Arc::clone(&h.server);
        let rt = h.plugin.runtime();
        let lobby_check = Arc::clone(&lobby);
        let log = Arc::clone(&order_log);
        h.events
            .register::<PlayerWorldChangeEvent, _>("test-lobby", EventPriority::High, move |ev| {
                if lobby_check.is_lobby_world(&ev.to_world) {
                    // ReplayPlugin (`Low`) must ALREADY have torn down the replay session!
                    assert!(
                        !rt.playback.is_watching(ev.uuid),
                        "ReplayPlugin must tear down BEFORE LobbyPlugin High listener runs"
                    );
                    log.lock().push("lobby_high");
                    let _ = srv.set_gamemode(ev.uuid, GameMode::Adventure);
                    srv.set_player_slot(ev.uuid, 36, Some(ItemStack::new(345, 1, 0)));
                    srv.set_sidebar_scoreboard(
                        ev.uuid,
                        "§6§lLOBBY",
                        &["§fWelcome".to_string()],
                    );
                }
            });
    }

    let admin = Uuid::new_v4();
    h.permissions.add_op(admin);
    let mut snap = make_player(
        1,
        admin,
        "Admin",
        "lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    );
    snap.gamemode = GameMode::Creative;
    h.server.add_player(snap);

    let api = h.replay_api();
    let rid = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "arena_p05",
            "maps/duels/colosseum",
            "Colosseum",
            vec![ReplayParticipantSeed {
                uuid: admin,
                username: "Admin".to_string(),
                team: None,
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    h.tick(2);
    api.finish_recording("arena_p05", "Admin").unwrap();

    // Start watching -> viewer is in `replay_*` with Adventure, flying, invisible, replay scoreboard.
    api.start_watching_replay(h.server.as_ref(), admin, &rid)
        .unwrap();
    let rw = h
        .plugin
        .runtime()
        .playback
        .viewer_replay_world(admin)
        .unwrap();

    // Simulate `/hub` unmanaged transfer out of replay world into `"lobby"`.
    assert!(h
        .server
        .transfer_player_world(admin, "lobby", Location::default()));

    assert!(!api.is_watching_replay(admin));
    assert!(!h.server.world_names().contains(&rw));
    assert_eq!(*order_log.lock(), vec!["lobby_high"]);
    assert_eq!(h.server.player_flight(admin), (false, false));
    assert!(!h.server.get_player(admin).unwrap().invisible);
    // LobbyPlugin's Adventure gamemode, hotbar item, and LOBBY scoreboard survived intact!
    assert_eq!(
        h.server.get_player(admin).unwrap().gamemode,
        GameMode::Adventure
    );
    assert_eq!(h.server.get_player_slot(admin, 36).unwrap().item_id, 345);
    let (sb_title, _) = h.server.sidebar_scoreboard(admin).expect("lobby scoreboard");
    assert!(sb_title.contains("LOBBY"));

    // Now test unmanaged exit to a NON-lobby world: `return_gamemode` (Creative) MUST be restored!
    let _ = h
        .server
        .load_world("survival", std::path::Path::new("maps/survival"), "empty");
    let _ = h.server.set_gamemode(admin, GameMode::Creative);
    api.start_watching_replay(h.server.as_ref(), admin, &rid)
        .unwrap();
    assert!(h
        .server
        .transfer_player_world(admin, "survival", Location::default()));
    assert!(!api.is_watching_replay(admin));
    assert_eq!(
        h.server.get_player(admin).unwrap().gamemode,
        GameMode::Creative,
        "non-lobby unmanaged exit must restore return_gamemode"
    );
    assert!(h.server.sidebar_scoreboard(admin).is_none());
}

#[test]
fn replay_authorization_and_lock_hiding_for_non_staff() {
    let mut h = TestHarness::new(ServerLanguage::En, ReplayConfig::default());
    let api = h.replay_api();

    let cheater = Uuid::new_v4();
    let outsider = Uuid::new_v4();
    let staff = Uuid::new_v4();
    let admin = Uuid::new_v4();
    h.permissions.grant_permission(staff, PERM_STAFF);
    h.permissions.grant_permission(admin, PERM_ADMIN);

    for (id, uuid, name) in [
        (1, cheater, "Cheater"),
        (2, outsider, "Outsider"),
        (3, staff, "StaffMod"),
        (4, admin, "AdminUser"),
    ] {
        h.server.add_player(make_player(
            id,
            uuid,
            name,
            "lobby",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
        ));
    }

    let rid = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "arena_authz",
            "maps/duels/colosseum",
            "Colosseum",
            vec![ReplayParticipantSeed {
                uuid: cheater,
                username: "Cheater".to_string(),
                team: None,
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    h.tick(2);
    api.finish_recording("arena_authz", "Cheater").unwrap();
    assert!(api.lock_replay(&rid, "report #77: killaura evidence"));

    let outsider_sender = CommandSender::Player {
        uuid: outsider,
        name: "Outsider".to_string(),
    };
    let cheater_sender = CommandSender::Player {
        uuid: cheater,
        name: "Cheater".to_string(),
    };
    let staff_sender = CommandSender::Player {
        uuid: staff,
        name: "StaffMod".to_string(),
    };
    let admin_sender = CommandSender::Player {
        uuid: admin,
        name: "AdminUser".to_string(),
    };

    // 1. Unauthorized non-participant `Outsider` CANNOT `/replay watch` or `/replay info`!
    assert!(api
        .start_watching_replay(h.server.as_ref(), outsider, &rid)
        .is_err());
    h.server.clear_recorded();
    h.dispatch_cmd(outsider_sender.clone(), &format!("/replay watch {rid}"));
    assert!(!api.is_watching_replay(outsider));

    h.server.clear_recorded();
    h.dispatch_cmd(outsider_sender, &format!("/replay info {rid}"));
    let outsider_msg = h
        .server
        .sent_messages()
        .into_iter()
        .filter(|(u, _)| *u == outsider)
        .map(|(_, c)| c.to_plain_text())
        .next_back()
        .expect("outsider must receive denial");
    assert!(
        outsider_msg.contains("permission"),
        "outsider must get permission error, got: {outsider_msg}"
    );
    assert!(!outsider_msg.contains("Colosseum"));
    assert!(!outsider_msg.contains("killaura"));

    // 2. Participant `Cheater` (non-staff) CAN `/replay info`, `/replay list`, `/replay` GUI, and
    //    `/replay watch` — but MUST NEVER see `LOCKED` or `report #77: killaura evidence`!
    h.server.clear_recorded();
    h.dispatch_cmd(cheater_sender.clone(), &format!("/replay info {rid}"));
    let cheater_info = h
        .server
        .sent_messages()
        .into_iter()
        .filter(|(u, _)| *u == cheater)
        .map(|(_, c)| c.to_plain_text())
        .next_back()
        .expect("cheater info");
    assert!(cheater_info.contains(&rid));
    assert!(!cheater_info.contains("LOCKED"), "info leaked LOCKED: {cheater_info}");
    assert!(!cheater_info.contains("killaura"), "info leaked reason: {cheater_info}");
    assert!(!cheater_info.contains("report #77"), "info leaked report id: {cheater_info}");

    h.server.clear_recorded();
    h.dispatch_cmd(cheater_sender.clone(), "/replay list");
    let cheater_list = h
        .server
        .sent_messages()
        .into_iter()
        .filter(|(u, _)| *u == cheater)
        .map(|(_, c)| c.to_plain_text())
        .next_back()
        .expect("cheater list");
    assert!(cheater_list.contains(&rid));
    assert!(!cheater_list.contains("LOCKED"), "list leaked LOCKED: {cheater_list}");

    h.server.clear_recorded();
    h.dispatch_cmd(cheater_sender.clone(), &format!("/replay watch {rid}"));
    assert!(api.is_watching_replay(cheater));
    let (_, cheater_sb_lines) = h
        .server
        .sidebar_scoreboard(cheater)
        .expect("playback scoreboard");
    assert!(
        cheater_sb_lines.iter().all(|l| !l.contains("LOCKED")),
        "non-staff playback scoreboard leaked LOCKED: {cheater_sb_lines:?}"
    );
    h.dispatch_cmd(cheater_sender, "/replay leave");

    // 3. Staff (`PERM_STAFF`) and Admin (`PERM_ADMIN`) CAN access non-participant replay AND DO see
    //    lock badge + lock reason across info, list, GUI, and playback scoreboard!
    for (uid, sender) in [(staff, staff_sender), (admin, admin_sender)] {
        h.server.clear_recorded();
        h.dispatch_cmd(sender.clone(), &format!("/replay info {rid}"));
        let info = h
            .server
            .sent_messages()
            .into_iter()
            .filter(|(u, _)| *u == uid)
            .map(|(_, c)| c.to_plain_text())
            .next_back()
            .expect("staff info");
        assert!(info.contains("LOCKED"), "staff info must show LOCKED: {info}");
        assert!(
            info.contains("report #77: killaura evidence"),
            "staff info must show lock_reason: {info}"
        );

        h.dispatch_cmd(sender.clone(), &format!("/replay watch {rid}"));
        assert!(api.is_watching_replay(uid));
        let (_, sb_lines) = h.server.sidebar_scoreboard(uid).expect("staff scoreboard");
        assert!(
            sb_lines.iter().any(|l| l.contains("LOCKED")),
            "staff playback scoreboard must show LOCKED: {sb_lines:?}"
        );
        h.dispatch_cmd(sender, "/replay leave");
    }
}

#[test]
fn fallback_lobby_world_defaults_to_bw_lobby_when_no_lobby_api() {
    let cfg = ReplayConfig::default();
    assert_eq!(cfg.fallback_lobby_world, "bw_lobby");

    let mut h = TestHarness::new(ServerLanguage::En, cfg);
    let alice = Uuid::new_v4();
    // Simulate a player with empty return_world (so fallback_lobby_world is used on exit!).
    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    ));

    let api = h.replay_api();
    let rid = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "arena_fb",
            "maps/duels/colosseum",
            "Colosseum",
            vec![ReplayParticipantSeed {
                uuid: alice,
                username: "Alice".to_string(),
                team: None,
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    h.tick(1);
    api.finish_recording("arena_fb", "Alice").unwrap();

    api.start_watching_replay(h.server.as_ref(), alice, &rid)
        .unwrap();
    assert!(h
        .plugin
        .runtime()
        .stop_watching_with_services(h.server.as_ref(), None, alice, true, false));
    assert_eq!(h.server.player_world(alice).as_deref(), Some("bw_lobby"));
}

#[test]
fn moderation_staff_permission_can_watch_reported_replay() {
    let mut h = TestHarness::new(ServerLanguage::En, ReplayConfig::default());
    let alice = Uuid::new_v4();
    let mod_staff = Uuid::new_v4();
    let bystander = Uuid::new_v4();

    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "duels_1",
        Location::new(0.0, 65.0, 0.0, 0.0, 0.0, true),
    ));
    h.server.add_player(make_player(
        2,
        mod_staff,
        "ModStaff",
        "lobby",
        Location::new(0.0, 65.0, 0.0, 0.0, 0.0, true),
    ));
    h.server.add_player(make_player(
        3,
        bystander,
        "Bystander",
        "lobby",
        Location::new(0.0, 65.0, 0.0, 0.0, 0.0, true),
    ));

    // Grant ONLY `a05777mc.moderation.staff` (non-OP, no replay.staff, no replay.admin).
    h.permissions
        .grant_permission(mod_staff, PERM_MODERATION_STAFF);
    assert!(!h.permissions.is_op(mod_staff));

    let api = h.replay_api();
    let rid = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "duels_1",
            "maps/duels/colosseum",
            "Colosseum",
            vec![ReplayParticipantSeed {
                uuid: alice,
                username: "Alice".to_string(),
                team: None,
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    h.tick(2);
    api.finish_recording("duels_1", "Alice").unwrap();
    assert!(api.lock_replay(&rid, "report #1: Combat Cheat"));

    // Bystander without permissions is denied.
    assert!(api
        .start_watching_replay(h.server.as_ref(), bystander, &rid)
        .is_err());

    // Moderation staff with ONLY `a05777mc.moderation.staff` CAN watch the reported replay!
    api.start_watching_replay(h.server.as_ref(), mod_staff, &rid)
        .expect("moderation.staff must be allowed to watch reported replay");
    assert!(api.is_watching_replay(mod_staff));
}

#[test]
fn eliminated_bedwars_player_can_watch_replay_and_stops_recording_ghost_actions() {
    let mut h = TestHarness::new(ServerLanguage::En, ReplayConfig::default());
    let alice = Uuid::new_v4();
    let bob = Uuid::new_v4();

    // First, create a saved historical replay involving Alice so she has something to watch.
    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "duels_old",
        Location::new(0.0, 65.0, 0.0, 0.0, 0.0, true),
    ));
    let api = h.replay_api();
    let old_rid = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "duels_old",
            "maps/duels/colosseum",
            "Colosseum",
            vec![ReplayParticipantSeed {
                uuid: alice,
                username: "Alice".to_string(),
                team: None,
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    h.tick(2);
    api.finish_recording("duels_old", "Alice").unwrap();

    // Now start an active BedWars match with Alice & Bob in `"bw_arena_1"`.
    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "bw_arena_1",
        Location::new(10.0, 65.0, 10.0, 0.0, 0.0, true),
    ));
    h.server.add_player(make_player(
        2,
        bob,
        "Bob",
        "bw_arena_1",
        Location::new(-10.0, 65.0, -10.0, 0.0, 0.0, true),
    ));

    let bw_rid = api
        .start_recording(
            ReplayMatchKind::BedWars,
            "solo",
            "bw_arena_1",
            "maps/bw/lighthouse",
            "Lighthouse",
            vec![
                ReplayParticipantSeed {
                    uuid: alice,
                    username: "Alice".to_string(),
                    team: Some("Red".to_string()),
                    skin_value: None,
                    skin_signature: None,
                },
                ReplayParticipantSeed {
                    uuid: bob,
                    username: "Bob".to_string(),
                    team: Some("Blue".to_string()),
                    skin_value: None,
                    skin_signature: None,
                },
            ],
        )
        .unwrap();

    // Tick 0 inside arena -> both Alice and Bob recorded; Alice still in arena CANNOT watch replays.
    h.tick(1);
    assert!(api
        .start_watching_replay(h.server.as_ref(), alice, &old_rid)
        .is_err());

    // Alice is eliminated and returns to `"lobby"`, while `"bw_arena_1"` keeps recording!
    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "lobby",
        Location::new(100.0, 80.0, 100.0, 0.0, 0.0, true),
    ));

    // Fire lobby actions (swing, damage, death, bow) for Alice while she is in `"lobby"`.
    let mut interact = PlayerInteractEvent {
        uuid: alice,
        item: None,
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut interact);
    let mut dmg = PlayerDamageEvent {
        uuid: alice,
        attacker: Some(bob),
        damage: 2.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    h.events.fire(&mut dmg);
    let mut death = PlayerDeathEvent {
        uuid: alice,
        killer: None,
        cause: DamageCause::Void,
        death_message: None,
        keep_inventory: false,
    };
    h.events.fire(&mut death);
    let mut bow = PlayerShootBowEvent {
        uuid: alice,
        bow: ItemStack::new(261, 1, 0),
        force: 1.0,
        cancelled: false,
    };
    h.events.fire(&mut bow);
    h.tick(2);

    // Alice MUST be immediately allowed to watch `old_rid` from the lobby!
    api.start_watching_replay(h.server.as_ref(), alice, &old_rid)
        .expect("eliminated BedWars player in lobby must be allowed to watch replays immediately");
    assert!(api.is_watching_replay(alice));

    // Finish the BedWars recording and confirm NO ghost lobby position/actions were recorded for Alice!
    api.finish_recording("bw_arena_1", "Blue").unwrap();
    h.plugin.runtime().storage.flush_sync();
    let gz_path = h.plugin.runtime().storage.replay_file_path(&bw_rid);
    let loaded = load_replay_file(&gz_path).expect("bw replay must load");
    for frame in loaded.frames.iter().filter(|f| f.tick >= 1) {
        assert!(
            frame.players.iter().all(|p| p.idx != 0),
            "ghost movement delta recorded for Alice after leaving arena at tick {}: {:?}",
            frame.tick,
            frame.players
        );
        assert!(
            frame.actions.iter().all(|a| a.idx != 0),
            "ghost action recorded for Alice after leaving arena at tick {}: {:?}",
            frame.tick,
            frame.actions
        );
    }
}

#[test]
fn replay_browser_click_guards_auth_lock_and_logout_blocking_and_bilingual_spec() {
    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let mut h = TestHarness::new(lang, ReplayConfig::default());
        let auth = Arc::new(MockAuth {
            locked: Mutex::new(HashSet::new()),
        });
        h.services.register(Arc::clone(&auth) as Arc<dyn AuthApi>);

        // Verify bilingual `/replay` CommandSpec.description (no CJK leaks in English!).
        let replay_spec = h
            .commands
            .list_commands()
            .into_iter()
            .find(|s| s.name == "replay")
            .expect("replay command registered");
        let has_cjk = replay_spec
            .description
            .chars()
            .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));
        if lang.is_en() {
            assert!(
                !has_cjk,
                "English /replay description leaked CJK: {}",
                replay_spec.description
            );
        } else {
            assert!(
                has_cjk,
                "Chinese /replay description must be localized: {}",
                replay_spec.description
            );
        }

        let alice = Uuid::new_v4();
        h.server.add_player(make_player(
            1,
            alice,
            "Alice",
            "duels_1",
            Location::new(0.0, 65.0, 0.0, 0.0, 0.0, true),
        ));
        let api = h.replay_api();
        let rid = api
            .start_recording(
                ReplayMatchKind::Duels,
                "classic_1v1",
                "duels_1",
                "maps/duels/colosseum",
                "Colosseum",
                vec![ReplayParticipantSeed {
                    uuid: alice,
                    username: "Alice".to_string(),
                    team: None,
                    skin_value: None,
                    skin_signature: None,
                }],
            )
            .unwrap();
        h.tick(2);
        api.finish_recording("duels_1", "Alice").unwrap();

        h.server.add_player(make_player(
            1,
            alice,
            "Alice",
            "lobby",
            Location::new(0.0, 65.0, 0.0, 0.0, 0.0, true),
        ));
        assert!(api.open_replay_browser(h.server.as_ref(), alice));

        // Non-standard clicks (Q-drop mode 4, hotbar swap mode 2, middle-click button 2)
        // must cancel the event WITHOUT starting playback!
        for (mode, button) in [(4, 0), (2, 0), (0, 2)] {
            let mut click = InventoryClickEvent {
                uuid: alice,
                window_id: REPLAY_BROWSER_WINDOW_ID,
                slot: 0,
                button,
                mode,
                clicked_item: None,
                cancelled: false,
            };
            h.events.fire(&mut click);
            assert!(click.cancelled);
            assert!(
                !api.is_watching_replay(alice),
                "mode={mode}, button={button} must not start replay playback"
            );
        }

        // Pre-cancelled click must be ignored.
        let mut precancelled = InventoryClickEvent {
            uuid: alice,
            window_id: REPLAY_BROWSER_WINDOW_ID,
            slot: 0,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: true,
        };
        h.events.fire(&mut precancelled);
        assert!(!api.is_watching_replay(alice));

        // Auth-locked player clicking browser GUI must be refused and window closed.
        auth.locked.lock().insert(alice);
        let mut locked_click = InventoryClickEvent {
            uuid: alice,
            window_id: REPLAY_BROWSER_WINDOW_ID,
            slot: 0,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.events.fire(&mut locked_click);
        assert!(locked_click.cancelled);
        assert!(!api.is_watching_replay(alice));
        auth.locked.lock().remove(&alice);

        // Start watching legitimately -> verify `/logout` & `/unregister` are blocked,
        // and auth-locked / pre-cancelled interact cannot trigger hotbar exit!
        api.start_watching_replay(h.server.as_ref(), alice, &rid)
            .unwrap();
        assert!(api.is_watching_replay(alice));

        for cmd in ["/logout", "/unregister mypass", "/a05777mc-auth:logout"] {
            let mut ev = PlayerCommandPreprocessEvent {
                uuid: alice,
                username: "Alice".to_string(),
                command_line: cmd.to_string(),
                cancelled: false,
            };
            h.events.fire(&mut ev);
            assert!(ev.cancelled, "{cmd} must be blocked while watching replay");
        }

        // Pre-cancelled exit-bed interact must not stop playback.
        let mut cancelled_exit = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_BED, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: true,
        };
        h.events.fire(&mut cancelled_exit);
        assert!(api.is_watching_replay(alice));

        // Auth-locked exit-bed interact must not stop playback.
        auth.locked.lock().insert(alice);
        let mut locked_exit = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(ITEM_BED, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        h.events.fire(&mut locked_exit);
        assert!(locked_exit.cancelled);
        assert!(api.is_watching_replay(alice));
        auth.locked.lock().remove(&alice);
    }
}

#[test]
fn skywars_replay_recording_id_browser_gui_and_busy_guard() {
    let mut h = TestHarness::new(ServerLanguage::En, ReplayConfig::default());
    let api = h.replay_api();

    let mock_lobby = Arc::new(MockLobby {
        sent: Mutex::new(Vec::new()),
    });
    let mock_skywars = Arc::new(MockSkywars::default());
    h.services
        .register(Arc::clone(&mock_lobby) as Arc<dyn LobbyApi>);
    h.services
        .register(Arc::clone(&mock_skywars) as Arc<dyn SkywarsApi>);

    // 1. Bilingual kind label verification for ReplayMatchKind::SkyWars.
    assert_eq!(
        replay_i18n::kind_label(ServerLanguage::Zh, ReplayMatchKind::SkyWars),
        "空岛战争"
    );
    assert_eq!(
        replay_i18n::kind_label(ServerLanguage::En, ReplayMatchKind::SkyWars),
        "SkyWars"
    );

    // 2. Record a SkyWars match -> verify `"S-"` ID prefix and persistence.
    let alice = Uuid::new_v4();
    let bob = Uuid::new_v4();
    let _ = h.server.load_world(
        "skywars_arena_1",
        std::path::Path::new("maps/skywars/shire"),
        "empty",
    );
    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "skywars_arena_1",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    ));
    h.server.add_player(make_player(
        2,
        bob,
        "Bob",
        "skywars_arena_1",
        Location::new(12.5, 65.0, 0.5, 180.0, 0.0, true),
    ));

    let sw_replay_id = api
        .start_recording(
            ReplayMatchKind::SkyWars,
            "insane",
            "skywars_arena_1",
            "maps/skywars/shire",
            "Shire",
            vec![
                ReplayParticipantSeed {
                    uuid: alice,
                    username: "Alice".to_string(),
                    team: None,
                    skin_value: None,
                    skin_signature: None,
                },
                ReplayParticipantSeed {
                    uuid: bob,
                    username: "Bob".to_string(),
                    team: None,
                    skin_value: None,
                    skin_signature: None,
                },
            ],
        )
        .expect("SkyWars replay recording must start");
    assert!(
        sw_replay_id.starts_with("S-"),
        "SkyWars replay ID must start with S-, got {sw_replay_id}"
    );
    h.tick(3);
    let saved_id = api
        .finish_recording("skywars_arena_1", "Alice")
        .expect("SkyWars replay must save");
    assert_eq!(saved_id, sw_replay_id);

    h.plugin.runtime().storage.flush_sync();
    let loaded = load_replay_file(&h.plugin.runtime().storage.replay_file_path(&sw_replay_id))
        .expect("SkyWars replay file must load");
    assert_eq!(loaded.header.kind, ReplayMatchKind::SkyWars);
    assert_eq!(loaded.header.mode, "insane");
    assert_eq!(loaded.header.map_name, "Shire");

    // 3. `record_skywars = false` disables SkyWars recording cleanly.
    h.plugin.runtime().config.write().record_skywars = false;
    assert!(
        api.start_recording(
            ReplayMatchKind::SkyWars,
            "normal",
            "skywars_disabled",
            "maps/skywars/shire",
            "Shire",
            vec![],
        )
        .is_none(),
        "record_skywars = false must suppress SkyWars recording"
    );
    h.plugin.runtime().config.write().record_skywars = true;

    // 4. Replay Browser GUI (`window_id = 85`) displays Eye of Ender (`381`) icon & SkyWars label.
    h.server.transfer_player_world(
        alice,
        "skywars_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    );
    h.server.clear_recorded();
    assert!(api.open_replay_browser(h.server.as_ref(), alice));
    let gui = h
        .server
        .opened_guis()
        .into_iter()
        .find(|g| g.uuid == alice && g.window_id == REPLAY_BROWSER_WINDOW_ID)
        .expect("Replay browser GUI must open");
    let (_, sw_item) = gui
        .items
        .iter()
        .find(|(slot, _)| *slot == 0)
        .expect("SkyWars replay item must be in slot 0");
    assert_eq!(
        sw_item.item_id, 381,
        "SkyWars replay browser icon must be Eye of Ender (381)"
    );
    assert!(sw_item.display_name().unwrap().contains(&sw_replay_id));
    assert!(sw_item.lore().iter().any(|l| l.contains("SkyWars")));

    // 5. SkywarsApi busy guard: active SkyWars player is blocked from watching replays.
    mock_skywars.in_skywars.lock().insert(alice);
    let err = api
        .start_watching_replay(h.server.as_ref(), alice, &sw_replay_id)
        .expect_err("SkyWars player must be blocked from watching replay");
    assert!(!err.is_empty());
    assert!(!api.is_watching_replay(alice));

    // 6. Eliminated SkyWars player who returned to `skywars_lobby` (even while another SkyWars match
    //    listing them as participant is still recording!) can watch immediately, and leaving returns
    //    them to `LobbyKind::SkyWars`!
    let _ongoing = api
        .start_recording(
            ReplayMatchKind::SkyWars,
            "normal",
            "skywars_ongoing",
            "maps/skywars/shire",
            "Shire",
            vec![ReplayParticipantSeed {
                uuid: alice,
                username: "Alice".to_string(),
                team: None,
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    mock_skywars.in_skywars.lock().remove(&alice);
    // Alice is in `skywars_lobby` (not `skywars_ongoing`) and `is_in_skywars(alice) == false`.
    api.start_watching_replay(h.server.as_ref(), alice, &sw_replay_id)
        .expect("eliminated SkyWars player returned to skywars_lobby must be able to watch replay");
    assert!(api.is_watching_replay(alice));

    // Exit playback -> returns to `LobbyKind::SkyWars`!
    assert!(h.plugin.runtime().stop_watching_with_services(
        h.server.as_ref(),
        Some(&h.services),
        alice,
        true,
        true
    ));
    assert!(!api.is_watching_replay(alice));
    assert_eq!(
        *mock_lobby.sent.lock(),
        vec![(alice, LobbyKind::SkyWars)]
    );
    api.abort_recording("skywars_ongoing");
}

#[test]
fn async_finish_recording_is_immediately_visible_lockable_loadable_and_persists_on_flush_and_disable() {
    let mut h = TestHarness::new(ServerLanguage::En, ReplayConfig::default());
    let api = h.replay_api();
    let alice = Uuid::new_v4();

    let seed = || {
        vec![ReplayParticipantSeed {
            uuid: alice,
            username: "Alice".to_string(),
            team: None,
            skin_value: None,
            skin_signature: None,
        }]
    };

    // 1. Record and finish Match #1 -> immediately visible via list/get/latest/load AND lockable!
    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "arena_async_1",
        Location::new(1.0, 65.0, 1.0, 0.0, 0.0, true),
    ));
    let rid1 = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "arena_async_1",
            "maps/duels/colosseum",
            "Colosseum",
            seed(),
        )
        .unwrap();
    h.tick(3);
    api.record_custom_event("arena_async_1", "kill", Some(alice), None, "sword");
    let finished1 = api
        .finish_recording("arena_async_1", "Alice")
        .expect("finish_recording must return immediately");
    assert_eq!(finished1, rid1);

    let storage = h.plugin.runtime().storage.clone();
    // Immediately visible in memory WITHOUT calling flush_sync()!
    let listed1 = storage.list_entries(Some(alice), false);
    assert!(listed1.iter().any(|e| e.replay_id == rid1));
    assert!(storage.get_entry(&rid1).is_some());
    assert_eq!(
        api.latest_replay_for_player(alice).as_deref(),
        Some(rid1.as_str())
    );
    let loaded1 = storage
        .load_replay(&rid1)
        .expect("load_replay must succeed immediately after finish_recording");
    assert_eq!(loaded1.header.replay_id, rid1);
    assert_eq!(loaded1.custom_events.len(), 1);

    // Lock immediately via ReplayApi::lock_replay (as `/report` does) -> drains & persists on disk!
    assert!(api.lock_replay(&rid1, "Report #async-1"));
    assert!(storage.get_entry(&rid1).unwrap().locked);
    assert!(storage.load_replay(&rid1).unwrap().header.locked);
    assert!(storage.replay_file_path(&rid1).is_file());

    // 2. Record and finish Match #2 -> flush_sync() persists `.rplay.gz` and `index.json` cleanly!
    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "arena_async_2",
        Location::new(2.0, 65.0, 2.0, 0.0, 0.0, true),
    ));
    let rid2 = api
        .start_recording(
            ReplayMatchKind::BedWars,
            "solo",
            "arena_async_2",
            "maps/bedwars/lighthouse",
            "Lighthouse",
            seed(),
        )
        .unwrap();
    h.tick(2);
    assert_eq!(
        api.finish_recording("arena_async_2", "Red").as_deref(),
        Some(rid2.as_str())
    );
    assert!(storage
        .list_entries(Some(alice), false)
        .iter()
        .any(|e| e.replay_id == rid2));
    assert_eq!(storage.load_replay(&rid2).unwrap().header.replay_id, rid2);

    storage.flush_sync();
    assert_eq!(storage.pending_write_count(), 0);
    let gz2 = storage.replay_file_path(&rid2);
    assert!(gz2.is_file());
    assert_eq!(load_replay_file(&gz2).unwrap().header.replay_id, rid2);
    assert!(storage.get_entry(&rid2).unwrap().file_size_bytes > 0);

    // 3. Record and finish Match #3 -> `on_disable` drains & persists cleanly without manual flush!
    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "arena_async_3",
        Location::new(3.0, 65.0, 3.0, 0.0, 0.0, true),
    ));
    let rid3 = api
        .start_recording(
            ReplayMatchKind::SkyWars,
            "normal",
            "arena_async_3",
            "maps/skywars/shire",
            "Shire",
            seed(),
        )
        .unwrap();
    h.tick(2);
    assert_eq!(
        api.finish_recording("arena_async_3", "Alice").as_deref(),
        Some(rid3.as_str())
    );

    h.plugin.on_disable(&h.ctx).unwrap();
    assert_eq!(storage.pending_write_count(), 0);
    let gz3 = storage.replay_file_path(&rid3);
    assert!(
        gz3.is_file(),
        "on_disable must flush queued replay writes to disk"
    );
    assert_eq!(load_replay_file(&gz3).unwrap().header.replay_id, rid3);

    // Reload `index.json` into a brand-new ReplayStorage and confirm all 3 replays persisted cleanly.
    let fresh = ReplayStorage::new(storage.data_dir());
    fresh.load_index().unwrap();
    assert_eq!(fresh.entry_count(), 3);
    assert!(fresh.get_entry(&rid1).unwrap().locked);
    assert!(fresh.get_entry(&rid2).is_some());
    assert!(fresh.get_entry(&rid3).is_some());
}

#[test]
fn auth_guard_blocks_unauthenticated_player_even_when_not_locked() {
    struct UnauthenticatedOnlyAuth {
        unauthenticated: Mutex<HashSet<Uuid>>,
    }

    impl AuthApi for UnauthenticatedOnlyAuth {
        fn is_authenticated(&self, uuid: Uuid) -> bool {
            !self.unauthenticated.lock().contains(&uuid)
        }

        fn is_locked(&self, _uuid: Uuid) -> bool {
            // Deliberately false to verify `!is_authenticated(uuid) || is_locked(uuid)` guard!
            false
        }

        fn is_registered(&self, _username: &str) -> bool {
            true
        }
    }

    let mut h = TestHarness::new(ServerLanguage::En, ReplayConfig::default());
    let auth = Arc::new(UnauthenticatedOnlyAuth {
        unauthenticated: Mutex::new(HashSet::new()),
    });
    h.services.register(Arc::clone(&auth) as Arc<dyn AuthApi>);

    let alice = Uuid::new_v4();
    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "duels_1",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    ));

    let api = h.replay_api();
    let rid = api
        .start_recording(
            ReplayMatchKind::Duels,
            "classic_1v1",
            "duels_1",
            "maps/duels/colosseum",
            "Colosseum",
            vec![ReplayParticipantSeed {
                uuid: alice,
                username: "Alice".to_string(),
                team: None,
                skin_value: None,
                skin_signature: None,
            }],
        )
        .unwrap();
    h.tick(2);
    api.finish_recording("duels_1", "Alice").unwrap();

    h.server.add_player(make_player(
        1,
        alice,
        "Alice",
        "lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    ));

    // Authenticated & unlocked -> allowed.
    assert!(!ReplayRuntime::is_auth_locked(&h.services, alice));
    assert!(api.open_replay_browser(h.server.as_ref(), alice));

    // Unauthenticated with `is_locked == false` -> MUST be blocked everywhere!
    auth.unauthenticated.lock().insert(alice);
    assert!(ReplayRuntime::is_auth_locked(&h.services, alice));

    // Browser GUI click must be rejected & closed.
    let mut click = InventoryClickEvent {
        uuid: alice,
        window_id: REPLAY_BROWSER_WINDOW_ID,
        slot: 0,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut click);
    assert!(click.cancelled);
    assert!(!api.is_watching_replay(alice));

    // `start_watching_replay`, `open_replay_browser`, and `/replay` command all blocked.
    assert!(api.start_watching_replay(h.server.as_ref(), alice, &rid).is_err());
    h.server.clear_recorded();
    assert!(!api.open_replay_browser(h.server.as_ref(), alice));
    h.dispatch_cmd(
        CommandSender::Player {
            uuid: alice,
            name: "Alice".to_string(),
        },
        "/replay",
    );
    assert!(h.server.opened_guis().is_empty());

    // Once authenticated, watching works; if session becomes unauthenticated mid-playback,
    // hotbar exit-bed interact is blocked cleanly.
    auth.unauthenticated.lock().remove(&alice);
    api.start_watching_replay(h.server.as_ref(), alice, &rid)
        .unwrap();
    assert!(api.is_watching_replay(alice));

    auth.unauthenticated.lock().insert(alice);
    let mut exit_interact = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(ITEM_BED, 1, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.events.fire(&mut exit_interact);
    assert!(exit_interact.cancelled);
    assert!(api.is_watching_replay(alice));
}

