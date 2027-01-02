//! Comprehensive unit and `MockServerHandle` integration test suite for `a05777mc-duels`.

use a05777mc_bedwars_api::{
    ArenaConfig, ArenaId, ArenaSnapshot, BedwarsApi, BedwarsMode, BedwarsPlayerJoinArenaEvent,
    BedwarsPlayerStats, BedwarsReconnectEvent, CosmeticHook, CustomTrapHandler, LeaderboardEntry,
    LeaderboardMetric, PartyHook, PlaceholderProvider, ScoreboardProvider, ShopCategoryProvider,
    ShopItemDef, SpecialItemHandler, StatsStorageBackend, TeamColor, TeamUpgradeHandler,
};
use a05777mc_duels::{
    build_classic_kit, build_nodebuff_kit, compute_elo_delta, ArenaPool, ArenaTemplateConfig,
    DuelMode, DuelsConfig, DuelsPlugin, DuelsStorage, QueueKey, TeamSize, BLOCK_FIRE,
    CLASSIC_FLINT_AND_STEEL_DAMAGE, DUELS_SELECTOR_WINDOW_ID, HOTBAR_START, MAIN_INV_START,
    OBJECT_TYPE_ENDER_PEARL, POTION_FIRE_RESISTANCE, POTION_SPLASH_HEALING_II, POTION_SWIFTNESS_II,
    SLOT_BOOTS, SLOT_BOTTOM_CENTER, SLOT_CHESTPLATE, SLOT_CLASSIC_1V1, SLOT_HELMET, SLOT_LEGGINGS,
};
use a05777mc_plugin::testing::MockServerHandle;
use a05777mc_plugin::{
    AuthApi, BlockBreakEvent, BlockPlaceEvent, CommandDispatchResult, CommandSender, DamageCause,
    EventPriority, InventoryClickEvent, PermissionProvider, PlayerCommandPreprocessEvent,
    PlayerDamageEvent, PlayerDeathEvent, PlayerDropItemEvent, PlayerInteractEntityEvent,
    PlayerInteractEvent, PlayerItemConsumeEvent, PlayerMoveEvent, PlayerQuitEvent,
    PlayerRespawnEvent, PlayerShootBowEvent, PlayerSnapshot, PlayerWorldChangeEvent, PluginManager,
    ServerHandle,
};
use a05777mc_types::{
    BlockPos, BlockState, EntityId, GameMode, ItemStack, Location, ServerLanguage,
};
use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;
use uuid::Uuid;

struct MockAuthService {
    locked: RwLock<HashSet<Uuid>>,
}

impl MockAuthService {
    fn new() -> Self {
        Self {
            locked: RwLock::new(HashSet::new()),
        }
    }

    fn set_locked(&self, uuid: Uuid, locked: bool) {
        let mut guard = self.locked.write();
        if locked {
            guard.insert(uuid);
        } else {
            guard.remove(&uuid);
        }
    }
}

impl AuthApi for MockAuthService {
    fn is_authenticated(&self, uuid: Uuid) -> bool {
        !self.locked.read().contains(&uuid)
    }

    fn is_locked(&self, uuid: Uuid) -> bool {
        self.locked.read().contains(&uuid)
    }

    fn is_registered(&self, _username: &str) -> bool {
        true
    }
}

struct MockBedwarsService {
    player_arenas: RwLock<HashMap<Uuid, ArenaId>>,
}

impl MockBedwarsService {
    fn new() -> Self {
        Self {
            player_arenas: RwLock::new(HashMap::new()),
        }
    }

    fn set_player_arena(&self, uuid: Uuid, arena: Option<&str>) {
        let mut guard = self.player_arenas.write();
        match arena {
            Some(id) => {
                guard.insert(uuid, id.to_string());
            }
            None => {
                guard.remove(&uuid);
            }
        }
    }
}

impl BedwarsApi for MockBedwarsService {
    fn join_arena(&self, _player_uuid: Uuid, _arena_id: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn join_mode(&self, _player_uuid: Uuid, _mode: BedwarsMode) -> anyhow::Result<ArenaId> {
        Ok("lighthouse".to_string())
    }
    fn quick_join(&self, _player_uuid: Uuid) -> anyhow::Result<ArenaId> {
        Ok("lighthouse".to_string())
    }
    fn leave_arena(&self, _player_uuid: Uuid) -> anyhow::Result<()> {
        Ok(())
    }
    fn rejoin_arena(&self, _player_uuid: Uuid) -> anyhow::Result<ArenaId> {
        Ok("lighthouse".to_string())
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
        self.player_arenas.read().get(&player_uuid).cloned()
    }
    fn player_team(&self, _player_uuid: Uuid) -> Option<TeamColor> {
        None
    }
    fn get_stats(&self, _player_uuid: Uuid) -> Option<BedwarsPlayerStats> {
        None
    }
    fn top_leaderboard(&self, _metric: LeaderboardMetric, _limit: usize) -> Vec<LeaderboardEntry> {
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

struct TestHarness {
    _tmp: TempDir,
    server: Arc<MockServerHandle>,
    manager: PluginManager,
    runtime: Arc<a05777mc_duels::DuelsRuntime>,
    auth: Arc<MockAuthService>,
    bw: Arc<MockBedwarsService>,
    next_eid: i32,
    tick_counter: std::sync::atomic::AtomicU64,
}

impl TestHarness {
    fn new(lang: ServerLanguage) -> Self {
        Self::with_config(DuelsConfig::default_for_language(lang), lang)
    }

    fn with_config(cfg: DuelsConfig, lang: ServerLanguage) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let data_path = tmp.path().join("duels.json");
        let server = Arc::new(MockServerHandle::with_language(lang));
        let _ = server.load_world("bw_lobby", tmp.path(), "empty");

        let mut manager = PluginManager::new();
        server.attach_event_bus(Arc::clone(manager.events()));

        let auth = Arc::new(MockAuthService::new());
        let auth_api: Arc<dyn AuthApi> = Arc::clone(&auth) as Arc<dyn AuthApi>;
        manager.services().register(auth_api);

        let bw = Arc::new(MockBedwarsService::new());
        let bw_api: Arc<dyn BedwarsApi> = Arc::clone(&bw) as Arc<dyn BedwarsApi>;
        manager.services().register(bw_api);

        let plugin = DuelsPlugin::with_config(cfg, data_path);
        let runtime = plugin.runtime();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(
                &tmp.path().join("plugins_data"),
                Arc::clone(&server) as Arc<dyn ServerHandle>,
            )
            .unwrap();

        Self {
            _tmp: tmp,
            server,
            manager,
            runtime,
            auth,
            bw,
            next_eid: 10,
            tick_counter: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn add_player(&mut self, name: &str, loc: Location) -> Uuid {
        let uuid = Uuid::new_v4();
        let eid = EntityId(self.next_eid);
        self.next_eid += 1;
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let mut snap = PlayerSnapshot::new(eid, uuid, name, loc, addr);
        snap.world = "bw_lobby".to_string();
        self.server.add_player(snap);
        uuid
    }

    fn run_cmd(&self, uuid: Uuid, name: &str, line: &str) -> CommandDispatchResult {
        self.manager.commands().dispatch(
            CommandSender::Player {
                uuid,
                name: name.to_string(),
            },
            line,
            Arc::clone(&self.server) as Arc<dyn ServerHandle>,
            Arc::clone(self.manager.permissions()) as Arc<dyn PermissionProvider>,
            a05777mc_plugin::BungeeApi::new(Arc::clone(&self.server) as Arc<dyn ServerHandle>),
        )
    }

    fn tick(&self, count: u64) {
        use std::sync::atomic::Ordering;
        for _ in 0..count {
            let t = self.tick_counter.fetch_add(1, Ordering::Relaxed) + 1;
            self.manager.scheduler().tick(t, self.server.as_ref());
        }
    }
}

#[test]
fn bilingual_config_files_parse_with_standard_arenas_and_npc() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();

    for (rel, lang) in [
        ("config/duels.toml", ServerLanguage::Zh),
        ("config/duels.en.toml", ServerLanguage::En),
    ] {
        let path = root.join(rel);
        assert!(path.is_file(), "missing config file {rel}");
        let cfg = DuelsConfig::load_or_default(&path, lang).expect("valid toml");
        assert!(cfg.enabled);
        assert_eq!(cfg.lobby_world, "bw_lobby");
        assert_eq!(cfg.countdown_secs, 5);
        assert_eq!(cfg.max_match_secs, 600);
        assert_eq!(cfg.ending_secs, 4);
        assert_eq!(cfg.classic_fire_duration_secs, 8);
        assert_eq!(cfg.pearl_cooldown_secs, 16);
        assert_eq!(cfg.warm_instances_per_map, 1);
        assert_eq!(cfg.idle_reap_secs, 120);
        assert_eq!(cfg.boxing_hits_to_win, 100);
        assert_eq!(cfg.elo_initial, 1000);
        assert_eq!(cfg.elo_floor, 100);
        assert_eq!(cfg.lobby_npc.id, "duels_npc");
        assert_eq!(cfg.lobby_npc.world, "bw_lobby");
        assert_eq!(cfg.lobby_npc.skin_username, "IKEv2");
        assert_eq!((cfg.lobby_npc.x, cfg.lobby_npc.y, cfg.lobby_npc.z), (6.5, 65.0, -5.5));
        assert_eq!(cfg.arenas.len(), 5);
        let slugs: Vec<&str> = cfg.arenas.iter().map(|a| a.slug.as_str()).collect();
        assert_eq!(slugs, vec!["colosseum", "courtyard", "temple", "oasis", "glacier"]);
        for arena in &cfg.arenas {
            assert_eq!((arena.spawn_a.x, arena.spawn_a.y, arena.spawn_a.z), (0.5, 65.0, -16.5));
            assert_eq!((arena.spawn_b.x, arena.spawn_b.y, arena.spawn_b.z), (0.5, 65.0, 17.5));
            assert_eq!(
                (arena.spectator_spawn.x, arena.spectator_spawn.y, arena.spectator_spawn.z),
                (0.5, 78.0, 0.5)
            );
            assert_eq!(arena.void_y, 50.0);
            assert_eq!(
                (
                    arena.bounds.min_x,
                    arena.bounds.min_y,
                    arena.bounds.min_z,
                    arena.bounds.max_x,
                    arena.bounds.max_y,
                    arena.bounds.max_z
                ),
                (-21, 64, -21, 21, 82, 21)
            );
        }
    }
}

#[test]
fn elo_calculation_and_atomic_persistence_roundtrip() {
    assert_eq!(compute_elo_delta(1000.0, 1000.0, 32.0), 16);
    assert!(compute_elo_delta(1400.0, 1000.0, 32.0) < 16);
    assert!(compute_elo_delta(1000.0, 1400.0, 32.0) > 16);

    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("data/duels.json");
    let storage = DuelsStorage::new(path.clone());

    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let deltas = storage.record_match(
        DuelMode::Classic,
        &[(a, "Alice".to_string())],
        &[(b, "Bob".to_string())],
        32.0,
        1000,
        100,
    );
    assert_eq!(deltas.len(), 2);
    assert_eq!(storage.elo_for(a, DuelMode::Classic, 1000), 1016);
    assert_eq!(storage.elo_for(b, DuelMode::Classic, 1000), 984);
    assert_eq!(storage.elo_for(a, DuelMode::NoDebuff, 1000), 1000);

    // Floor enforcement at 100 ELO
    let c = Uuid::new_v4();
    for _ in 0..80 {
        storage.record_match(
            DuelMode::NoDebuff,
            &[(a, "Alice".to_string())],
            &[(c, "Charlie".to_string())],
            32.0,
            1000,
            100,
        );
    }
    assert!(storage.elo_for(c, DuelMode::NoDebuff, 1000) >= 100);

    // Reload fresh storage instance from atomic JSON file
    let reloaded = DuelsStorage::new(path);
    reloaded.load().unwrap();
    let a_stats = reloaded.get_or_default(a, "Alice", 1000);
    assert_eq!(a_stats.classic.elo, 1016);
    assert_eq!(a_stats.classic.wins, 1);
    assert_eq!(a_stats.classic.streak, 1);
    assert_eq!(a_stats.classic.best_streak, 1);
    assert_eq!(a_stats.nodebuff.wins, 80);
    assert_eq!(a_stats.nodebuff.best_streak, 80);

    let top_classic = reloaded.top_leaderboard(DuelMode::Classic, 10);
    assert_eq!(top_classic[0].username, "Alice");
    assert_eq!(top_classic[0].elo, 1016);
}

#[test]
fn classic_and_nodebuff_kits_match_exact_1_8_9_spec() {
    // Classic kit
    let classic: HashMap<usize, ItemStack> = build_classic_kit().into_iter().collect();
    for (slot, id) in [
        (SLOT_HELMET, 306),
        (SLOT_CHESTPLATE, 307),
        (SLOT_LEGGINGS, 308),
        (SLOT_BOOTS, 309),
        (HOTBAR_START, 267),
        (HOTBAR_START + 1, 346),
        (HOTBAR_START + 2, 261),
    ] {
        let it = &classic[&slot];
        assert_eq!(it.item_id, id);
        assert_eq!(it.enchants(), vec![(34, 3)]);
    }
    let fns = &classic[&(HOTBAR_START + 3)];
    assert_eq!(fns.item_id, 259);
    assert_eq!(fns.damage, CLASSIC_FLINT_AND_STEEL_DAMAGE);
    assert!(fns.enchants().is_empty());
    let arrows = &classic[&(HOTBAR_START + 8)];
    assert_eq!((arrows.item_id, arrows.count), (262, 5));

    // NoDebuff kit
    let ndb: HashMap<usize, ItemStack> = build_nodebuff_kit().into_iter().collect();
    for (slot, id) in [
        (SLOT_HELMET, 310),
        (SLOT_CHESTPLATE, 311),
        (SLOT_LEGGINGS, 312),
        (SLOT_BOOTS, 313),
    ] {
        let it = &ndb[&slot];
        assert_eq!(it.item_id, id);
        assert_eq!(it.enchants(), vec![(0, 2), (34, 3)]);
    }
    let sword = &ndb[&HOTBAR_START];
    assert_eq!(sword.item_id, 276);
    assert_eq!(sword.enchants(), vec![(16, 2), (20, 2), (34, 3)]);
    assert_eq!((ndb[&(HOTBAR_START + 1)].item_id, ndb[&(HOTBAR_START + 1)].count), (368, 16));
    assert_eq!((ndb[&(HOTBAR_START + 2)].item_id, ndb[&(HOTBAR_START + 2)].damage), (373, POTION_SWIFTNESS_II));
    assert_eq!((ndb[&(HOTBAR_START + 3)].item_id, ndb[&(HOTBAR_START + 3)].damage), (373, POTION_FIRE_RESISTANCE));
    assert_eq!((ndb[&(HOTBAR_START + 8)].item_id, ndb[&(HOTBAR_START + 8)].count), (364, 64));
    assert_eq!((ndb[&MAIN_INV_START].item_id, ndb[&MAIN_INV_START].damage), (373, POTION_SWIFTNESS_II));

    let splash_count = ndb
        .values()
        .filter(|it| it.item_id == 373 && it.damage == POTION_SPLASH_HEALING_II)
        .count();
    let speed_count = ndb
        .values()
        .filter(|it| it.item_id == 373 && it.damage == POTION_SWIFTNESS_II)
        .count();
    assert_eq!(splash_count, 30, "NoDebuff must contain exactly 30 Splash Instant Health II");
    assert_eq!(speed_count, 2, "NoDebuff must contain exactly 2 Speed II potions");
}

#[test]
fn classic_1v1_countdown_freeze_fire_expiry_and_rollback() {
    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

    assert_eq!(
        h.run_cmd(alice, "Alice", "/duel queue classic 1v1"),
        CommandDispatchResult::Executed
    );
    assert_eq!(
        h.runtime.player_queue(alice),
        Some(QueueKey::new(DuelMode::Classic, TeamSize::OneVOne))
    );
    assert_eq!(
        h.run_cmd(bob, "Bob", "/duel queue classic 1v1"),
        CommandDispatchResult::Executed
    );

    let world = h.runtime.player_match_world(alice).expect("match world");
    assert_eq!(h.runtime.player_match_world(bob).as_deref(), Some(world.as_str()));
    assert_eq!(h.server.player_world(alice).as_deref(), Some(world.as_str()));
    assert_eq!(h.server.get_player(alice).unwrap().gamemode, GameMode::Survival);
    assert_eq!(h.server.food_saturation(alice), Some(5.0));
    assert_eq!(h.server.get_player(alice).unwrap().held_slot, 0);
    assert!(h.server.sidebar_scoreboard(alice).is_some());

    // Countdown freeze: drifting > 0.2 blocks snaps back with AC movement exemption
    let spawn_a = h.server.get_player(alice).unwrap().location;
    let mut move_ev = PlayerMoveEvent {
        uuid: alice,
        from: spawn_a,
        to: Location::new(spawn_a.x + 1.0, spawn_a.y, spawn_a.z, 33.0, 12.0, true),
        cancelled: false,
    };
    h.manager.events().fire(&mut move_ev);
    assert!(move_ev.cancelled, "countdown drift must be cancelled");
    assert!(
        h.server
            .anticheat_movement_exemptions()
            .iter()
            .any(|(u, ticks)| *u == alice && *ticks == 10),
        "must grant AC movement exemption before snap-back teleport"
    );
    let snapped = h.server.get_player(alice).unwrap().location;
    assert!((snapped.x - spawn_a.x).abs() < 1e-6);
    assert_eq!(snapped.yaw, 33.0);

    // Countdown blocks damage, bow shots, fire placement, and item drops
    let mut dmg_cd = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 6.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    h.manager.events().fire(&mut dmg_cd);
    assert!(dmg_cd.cancelled);

    let mut bow_cd = PlayerShootBowEvent {
        uuid: alice,
        bow: ItemStack::new(261, 1, 0),
        force: 1.0,
        cancelled: false,
    };
    h.manager.events().fire(&mut bow_cd);
    assert!(bow_cd.cancelled);

    let mut fire_cd = BlockPlaceEvent {
        uuid: alice,
        pos: BlockPos::new(0, 65, 0),
        placed_against: BlockPos::new(0, 64, 0),
        new_state: BlockState::new(BLOCK_FIRE, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut fire_cd);
    assert!(fire_cd.cancelled);

    let mut drop_ev = PlayerDropItemEvent {
        uuid: alice,
        slot: HOTBAR_START,
        item: ItemStack::new(267, 1, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut drop_ev);
    assert!(drop_ev.cancelled);

    // Advance 5s (100 ticks) -> match enters Active
    h.tick(100);

    // Non-fire block placement cancelled; out-of-bounds fire cancelled; valid fire allowed!
    let mut stone_place = BlockPlaceEvent {
        uuid: alice,
        pos: BlockPos::new(0, 65, 0),
        placed_against: BlockPos::new(0, 64, 0),
        new_state: BlockState::new(1, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut stone_place);
    assert!(stone_place.cancelled);

    let mut high_fire = BlockPlaceEvent {
        uuid: alice,
        pos: BlockPos::new(0, 71, 0),
        placed_against: BlockPos::new(0, 70, 0),
        new_state: BlockState::new(BLOCK_FIRE, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut high_fire);
    assert!(high_fire.cancelled);

    let fire_pos_expire = BlockPos::new(2, 65, 2);
    let mut ok_fire = BlockPlaceEvent {
        uuid: alice,
        pos: fire_pos_expire,
        placed_against: BlockPos::new(2, 64, 2),
        new_state: BlockState::new(BLOCK_FIRE, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut ok_fire);
    assert!(!ok_fire.cancelled);
    h.server
        .set_block_in(&world, fire_pos_expire, BlockState::new(BLOCK_FIRE, 0));

    // Punching out fire allowed; breaking arena stone cancelled
    let fire_pos_punch = BlockPos::new(3, 65, 3);
    let mut punch_fire_place = BlockPlaceEvent {
        uuid: alice,
        pos: fire_pos_punch,
        placed_against: BlockPos::new(3, 64, 3),
        new_state: BlockState::new(BLOCK_FIRE, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut punch_fire_place);
    assert!(!punch_fire_place.cancelled);
    h.server
        .set_block_in(&world, fire_pos_punch, BlockState::new(BLOCK_FIRE, 0));

    let mut break_fire = BlockBreakEvent {
        uuid: bob,
        pos: fire_pos_punch,
        previous_state: BlockState::new(BLOCK_FIRE, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut break_fire);
    assert!(!break_fire.cancelled, "punching out fire must be allowed");

    let mut break_stone = BlockBreakEvent {
        uuid: bob,
        pos: BlockPos::new(0, 64, 0),
        previous_state: BlockState::new(1, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut break_stone);
    assert!(break_stone.cancelled, "breaking arena blocks must be cancelled");

    // Advance 160 ticks (8s): fire_pos_expire auto-extinguishes!
    h.tick(160);
    assert_eq!(h.server.get_block_in(&world, fire_pos_expire), BlockState::AIR);

    // Place another fire right before match ends to verify rollback on match end
    let fire_pos_rollback = BlockPos::new(-2, 65, -2);
    let mut rb_fire = BlockPlaceEvent {
        uuid: alice,
        pos: fire_pos_rollback,
        placed_against: BlockPos::new(-2, 64, -2),
        new_state: BlockState::new(BLOCK_FIRE, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut rb_fire);
    assert!(!rb_fire.cancelled);
    h.server
        .set_block_in(&world, fire_pos_rollback, BlockState::new(BLOCK_FIRE, 0));

    // Bob dies -> match concludes, ELO updated, fire rolled back & players returned after 4s
    h.server.set_fire_ticks(bob, 60);
    let mut death = PlayerDeathEvent {
        uuid: bob,
        killer: Some(alice),
        cause: DamageCause::Melee,
        death_message: Some(a05777mc_types::ChatComponent::text("Bob died")),
        keep_inventory: false,
    };
    h.manager.events().fire(&mut death);
    assert!(death.keep_inventory);
    assert!(death.death_message.is_none());
    assert_eq!(h.server.get_fire_ticks(bob), 0);
    assert_eq!(h.runtime.storage.elo_for(alice, DuelMode::Classic, 1000), 1016);
    assert_eq!(h.runtime.storage.elo_for(bob, DuelMode::Classic, 1000), 984);

    // Advance 80 ticks (4s ending) -> arena rollback + return to bw_lobby
    h.tick(80);
    assert_eq!(h.server.get_block_in(&world, fire_pos_rollback), BlockState::AIR);
    assert!(h.server.despawned_arrow_worlds().contains(&world));
    assert_eq!(h.server.player_world(alice).as_deref(), Some("bw_lobby"));
    assert_eq!(h.server.player_world(bob).as_deref(), Some("bw_lobby"));
    assert_eq!(h.server.get_player(alice).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(h.server.food_saturation(alice), Some(20.0));
    assert!(h.server.sidebar_scoreboard(alice).is_none());
}

#[test]
fn nodebuff_ender_pearl_cooldown_xp_bar_flight_impact_damage_and_fatal_cleanup() {
    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue nodebuff 1v1");
    h.run_cmd(bob, "Bob", "/duel queue nodebuff 1v1");
    let world = h.runtime.player_match_world(alice).unwrap();

    // Select Ender Pearl slot (hotbar slot 1 -> window slot 37)
    h.server.set_held_slot(alice, 1);
    assert_eq!(h.server.get_player_slot(alice, HOTBAR_START + 1).unwrap().count, 16);

    // During Countdown: pearl throw cancelled and count unchanged
    let mut cd_pearl = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 16, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut cd_pearl);
    assert!(cd_pearl.cancelled);
    assert_eq!(h.server.get_player_slot(alice, HOTBAR_START + 1).unwrap().count, 16);

    // Enter Active phase
    h.tick(100);

    // Build a solid wall directly in front of Alice (z = -12) so the pearl impacts quickly!
    for y in 64..=70 {
        for x in -2..=2 {
            h.server
                .set_block_in(&world, BlockPos::new(x, y, -12), BlockState::new(1, 0));
        }
    }

    // NoDebuff blocks all block placements (even fire)
    let mut ndb_fire = BlockPlaceEvent {
        uuid: alice,
        pos: BlockPos::new(0, 65, 0),
        placed_against: BlockPos::new(0, 64, 0),
        new_state: BlockState::new(BLOCK_FIRE, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut ndb_fire);
    assert!(ndb_fire.cancelled);

    // Throw pearl #1
    let mut throw1 = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 16, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut throw1);
    assert!(throw1.cancelled, "plugin owns pearl throw authoritatively");
    assert_eq!(h.server.get_player_slot(alice, HOTBAR_START + 1).unwrap().count, 15);
    assert!(
        h.server
            .spawned_objects()
            .iter()
            .any(|o| o.world == world && o.kind == OBJECT_TYPE_ENDER_PEARL),
        "pearl entity 65 must spawn"
    );
    assert_eq!(h.server.player_experience(alice), Some((1.0, 16, 0)));

    // Immediate second throw during 16s cooldown must be blocked with red ActionBar & no consumption
    h.server.clear_recorded();
    let mut throw_blocked = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 15, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut throw_blocked);
    assert!(throw_blocked.cancelled);
    assert_eq!(h.server.get_player_slot(alice, HOTBAR_START + 1).unwrap().count, 15);
    assert!(
        h.server
            .sent_action_bars()
            .iter()
            .any(|(u, c)| *u == alice && c.to_plain_text().contains("cooldown")),
        "cooldown ActionBar must be sent"
    );

    // Tick 10 ticks: pearl impacts wall at z = -12, teleports Alice with AC exemption & deals 5.0 damage
    h.tick(10);
    assert!(h.server.active_objects().is_empty(), "pearl must despawn on impact");
    assert!(
        h.server
            .anticheat_movement_exemptions()
            .iter()
            .any(|(u, t)| *u == alice && *t == 20),
        "AC movement exemption must be granted before pearl teleport"
    );
    assert!(
        h.server
            .sounds()
            .iter()
            .any(|s| s.sound == "mob.endermen.portal"),
        "portal sound must play on impact"
    );
    assert!(
        !h.server
            .sounds()
            .iter()
            .any(|s| s.sound == "game.player.hurt"),
        "apply_pearl_impact must not emit duplicate manual hurt sound (damage_player owns it)"
    );
    assert!(
        !h.server.entity_statuses().iter().any(|st| st.status == 2),
        "apply_pearl_impact must not emit duplicate manual entity status 2 (damage_player owns it)"
    );
    assert!(
        h.server.damages().iter().any(|d| {
            d.uuid == alice && d.cause == DamageCause::Fall && (d.amount - 5.0).abs() < 1e-6
        }),
        "pearl landing must apply 5.0 Fall damage via damage_player"
    );
    assert_eq!(h.server.get_player(alice).unwrap().health, 15.0);

    // Tick remaining 310 ticks so 320-tick cooldown completes -> XP resets to (0.0, 0, 0)
    h.tick(310);
    assert_eq!(h.server.player_experience(alice), Some((0.0, 0, 0)));

    // Lower Alice to 4.0 HP and throw pearl #2 -> fatal 5.0 pearl damage eliminates Alice!
    h.server.set_health(alice, 4.0, 20);
    let mut throw2 = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 15, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut throw2);
    assert_eq!(h.server.get_player_slot(alice, HOTBAR_START + 1).unwrap().count, 14);

    h.tick(15);
    assert_eq!(h.server.get_player(alice).unwrap().health, 0.0);
    assert_eq!(h.server.player_experience(alice), Some((0.0, 0, 0)));
    assert_eq!(h.runtime.storage.elo_for(bob, DuelMode::NoDebuff, 1000), 1016);
    assert_eq!(h.runtime.storage.elo_for(alice, DuelMode::NoDebuff, 1000), 984);
}

#[test]
fn two_v_two_friendly_fire_spectator_elimination_and_respawn_routing() {
    let mut h = TestHarness::new(ServerLanguage::Zh);
    let p1 = h.add_player("P1", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let p2 = h.add_player("P2", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let p3 = h.add_player("P3", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let p4 = h.add_player("P4", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(p1, "P1", "/duel queue classic 2v2");
    h.run_cmd(p2, "P2", "/duel queue classic 2v2");
    h.run_cmd(p3, "P3", "/duel queue classic 2v2");
    h.run_cmd(p4, "P4", "/duel queue classic 2v2");

    let world = h.runtime.player_match_world(p1).expect("2v2 match started");
    // Verify 2v2 teammate spawn offsets (-1.5 and +2.5)
    assert_eq!(h.server.get_player(p1).unwrap().location.x, -1.5);
    assert_eq!(h.server.get_player(p2).unwrap().location.x, 2.5);
    assert_eq!(h.server.get_player(p3).unwrap().location.x, -1.5);
    assert_eq!(h.server.get_player(p4).unwrap().location.x, 2.5);

    h.tick(100); // Active

    // Friendly fire between P1 and P2 is cancelled
    let mut ff = PlayerDamageEvent {
        uuid: p2,
        attacker: Some(p1),
        damage: 5.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    h.manager.events().fire(&mut ff);
    assert!(ff.cancelled, "2v2 friendly fire must be cancelled");

    // Enemy damage P1 -> P3 is allowed
    let mut enemy_hit = PlayerDamageEvent {
        uuid: p3,
        attacker: Some(p1),
        damage: 6.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    h.manager.events().fire(&mut enemy_hit);
    assert!(!enemy_hit.cancelled);

    // P3 eliminated first -> enters Adventure+flying+invisible spectator mode at spectator_spawn, match stays Active
    let mut d3 = PlayerDeathEvent {
        uuid: p3,
        killer: Some(p1),
        cause: DamageCause::Melee,
        death_message: Some(a05777mc_types::ChatComponent::text("P3 died")),
        keep_inventory: false,
    };
    h.manager.events().fire(&mut d3);
    assert_eq!(h.server.get_player(p3).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(h.server.player_flight(p3), (true, true));
    assert!(h.server.get_player(p3).unwrap().invisible);
    assert!(h.server.is_player_hidden(p1, p3));
    assert!(h.server.is_player_hidden(p2, p3));
    assert!(h.server.is_player_hidden(p4, p3));
    assert_eq!(h.server.get_player(p3).unwrap().location.y, 78.0);

    // P3 respawn routes cleanly to spectator_spawn in match world while match is still Active
    let mut r3 = PlayerRespawnEvent {
        uuid: p3,
        respawn_world: "world".to_string(),
        respawn_location: Location::new(0.0, 0.0, 0.0, 0.0, 0.0, true),
    };
    h.manager.events().fire(&mut r3);
    assert_eq!(r3.respawn_world, world);
    assert_eq!(r3.respawn_location.y, 78.0);

    // Match still Active (P4 alive); now P4 dies -> Team A (P1, P2) wins!
    let mut d4 = PlayerDeathEvent {
        uuid: p4,
        killer: Some(p2),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut d4);

    // P4 respawn routes to bw_lobby since match is now Ending
    let mut r4 = PlayerRespawnEvent {
        uuid: p4,
        respawn_world: "world".to_string(),
        respawn_location: Location::new(0.0, 0.0, 0.0, 0.0, 0.0, true),
    };
    h.manager.events().fire(&mut r4);
    assert_eq!(r4.respawn_world, "bw_lobby");

    // 2v2 ELO applied to all 4 players
    assert_eq!(h.runtime.storage.elo_for(p1, DuelMode::Classic, 1000), 1016);
    assert_eq!(h.runtime.storage.elo_for(p2, DuelMode::Classic, 1000), 1016);
    assert_eq!(h.runtime.storage.elo_for(p3, DuelMode::Classic, 1000), 984);
    assert_eq!(h.runtime.storage.elo_for(p4, DuelMode::Classic, 1000), 984);
}

#[test]
fn challenge_accept_decline_expiry_void_fall_quit_and_spectate() {
    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
    let carol = h.add_player("Carol", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));

    // Challenge -> decline
    h.run_cmd(alice, "Alice", "/duel Bob nodebuff");
    h.run_cmd(bob, "Bob", "/duel decline Alice");
    assert!(h.runtime.player_match_world(alice).is_none());

    // Challenge -> 60s expiry (1200 ticks)
    h.run_cmd(alice, "Alice", "/duel Bob classic");
    h.tick(1205);
    h.run_cmd(bob, "Bob", "/duel accept");
    assert!(h.runtime.player_match_world(alice).is_none(), "expired challenge must not start");

    // Challenge -> accept starts 1v1 immediately
    h.run_cmd(alice, "Alice", "/duel Bob classic");
    h.run_cmd(bob, "Bob", "/duel accept");
    let world = h.runtime.player_match_world(alice).expect("challenge match started");

    // Carol spectates Alice -> Adventure+flying+invisible+hidden at spectator_spawn, then leaves back to bw_lobby
    h.run_cmd(carol, "Carol", "/duel spectate Alice");
    assert_eq!(h.server.player_world(carol).as_deref(), Some(world.as_str()));
    assert_eq!(h.server.get_player(carol).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(h.server.player_flight(carol), (true, true));
    assert!(h.server.get_player(carol).unwrap().invisible);
    assert!(h.server.is_player_hidden(alice, carol));
    assert!(h.server.is_player_hidden(bob, carol));
    h.run_cmd(carol, "Carol", "/duel leave");
    assert_eq!(h.server.player_world(carol).as_deref(), Some("bw_lobby"));
    assert_eq!(h.server.player_flight(carol), (false, false));
    assert!(!h.server.get_player(carol).unwrap().invisible);
    assert!(!h.server.is_player_hidden(alice, carol));
    assert!(!h.server.is_player_hidden(bob, carol));

    // Active phase: void fall eliminates Bob immediately
    h.tick(100);
    let mut void_move = PlayerMoveEvent {
        uuid: bob,
        from: Location::new(0.5, 51.0, 0.5, 0.0, 0.0, false),
        to: Location::new(0.5, 49.0, 0.5, 0.0, 0.0, false),
        cancelled: false,
    };
    h.manager.events().fire(&mut void_move);
    assert_eq!(h.runtime.storage.elo_for(alice, DuelMode::Classic, 1000), 1016);
    h.tick(80);

    // Second match: Quit forfeit awards win to opponent!
    h.run_cmd(alice, "Alice", "/duel Bob nodebuff");
    h.run_cmd(bob, "Bob", "/duel accept");
    assert!(h.runtime.is_in_active_or_countdown_duel(alice));
    let mut quit_ev = PlayerQuitEvent {
        uuid: bob,
        username: "Bob".to_string(),
        quit_message: None,
    };
    h.manager.events().fire(&mut quit_ev);
    assert_eq!(h.runtime.storage.elo_for(alice, DuelMode::NoDebuff, 1000), 1016);
    assert_eq!(h.runtime.storage.elo_for(bob, DuelMode::NoDebuff, 1000), 984);
}

#[test]
fn lobby_npc_spawn_look_click_gui_queue_and_disable_cleanup() {
    let mut h = TestHarness::new(ServerLanguage::Zh);

    // Lobby NPC spawned with IKEv2 Mojang skin + 3-line hologram
    let npcs = h.server.active_npcs();
    assert_eq!(npcs.len(), 1);
    let (&npc_eid, npc_spec) = npcs.iter().next().unwrap();
    assert_eq!(npc_spec.id, "duels_npc");
    assert_eq!(npc_spec.world, "bw_lobby");
    assert!(npc_spec.skin_value.is_some());
    assert!(npc_spec.skin_signature.is_some());
    assert_eq!(h.server.active_holograms().len(), 3);

    // Nearby player triggers 5-tick look-at-player & can click NPC -> opens GUI window_id = 60
    let alice = h.add_player("Alice", Location::new(6.5, 65.0, -3.5, 0.0, 0.0, true));
    h.tick(5);

    let mut interact_npc = PlayerInteractEntityEvent {
        uuid: alice,
        target_entity_id: npc_eid,
        is_attack: false,
        npc_id: Some("duels_npc".to_string()),
        cancelled: false,
    };
    h.manager.events().fire(&mut interact_npc);
    assert!(interact_npc.cancelled);

    let guis = h.server.opened_guis();
    let gui = guis.last().expect("selector GUI opened");
    assert_eq!(gui.window_id, DUELS_SELECTOR_WINDOW_ID);
    assert_eq!(gui.rows, 6);
    assert!(gui.items.iter().any(|(s, it)| *s == SLOT_CLASSIC_1V1 && it.item_id == 267));
    assert!(gui.items.iter().any(|(s, it)| *s == SLOT_BOTTOM_CENTER && it.item_id == 340));

    // Click slot 10 (Classic 1v1) -> cancels click, closes window 60, queues player!
    let mut click = InventoryClickEvent {
        uuid: alice,
        window_id: DUELS_SELECTOR_WINDOW_ID,
        slot: SLOT_CLASSIC_1V1 as i16,
        button: 0,
        mode: 0,
        clicked_item: Some(ItemStack::new(267, 1, 0)),
        cancelled: false,
    };
    h.manager.events().fire(&mut click);
    assert!(click.cancelled);
    assert!(h.server.closed_windows().contains(&(alice, DUELS_SELECTOR_WINDOW_ID)));
    assert_eq!(
        h.runtime.player_queue(alice),
        Some(QueueKey::new(DuelMode::Classic, TeamSize::OneVOne))
    );

    // Hologram updated to show 1 queued
    assert!(h.server.active_holograms().values().any(|line| line.contains('1')));

    // Re-open GUI via `/duel` while queued -> slot 22 shows Barrier (166), click leaves queue
    h.run_cmd(alice, "Alice", "/duel");
    let gui2 = h.server.opened_guis().last().unwrap().clone();
    assert!(gui2.items.iter().any(|(s, it)| *s == SLOT_BOTTOM_CENTER && it.item_id == 166));
    let mut click_leave = InventoryClickEvent {
        uuid: alice,
        window_id: DUELS_SELECTOR_WINDOW_ID,
        slot: SLOT_BOTTOM_CENTER as i16,
        button: 0,
        mode: 0,
        clicked_item: Some(ItemStack::new(166, 1, 0)),
        cancelled: false,
    };
    h.manager.events().fire(&mut click_leave);
    assert!(h.runtime.player_queue(alice).is_none());

    // Disable despawns NPC & hologram cleanly
    h.manager.disable_all();
    assert!(h.server.active_npcs().is_empty());
    assert!(h.server.active_holograms().is_empty());
}

#[test]
fn auth_lock_and_mid_duel_logout_block() {
    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(6.5, 65.0, -3.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(6.5, 65.0, -3.5, 0.0, 0.0, true));

    // Auth-locked Alice cannot run /duel or click NPC
    h.auth.set_locked(alice, true);
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    assert!(h.runtime.player_queue(alice).is_none());

    let (&npc_eid, _) = h.server.active_npcs().iter().next().unwrap();
    let mut npc_click = PlayerInteractEntityEvent {
        uuid: alice,
        target_entity_id: npc_eid,
        is_attack: false,
        npc_id: Some("duels_npc".to_string()),
        cancelled: false,
    };
    h.manager.events().fire(&mut npc_click);
    assert!(h.server.opened_guis().is_empty());

    // Unlock Alice -> outside duel, `/logout` is NOT blocked
    h.auth.set_locked(alice, false);
    let mut logout_lobby = PlayerCommandPreprocessEvent {
        uuid: alice,
        username: "Alice".to_string(),
        command_line: "/logout".to_string(),
        cancelled: false,
    };
    h.manager.events().fire(&mut logout_lobby);
    assert!(!logout_lobby.cancelled);

    // Start duel -> `/logout` and `/unregister` ARE blocked during Countdown & Active!
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");

    for cmd in ["/logout", "/unregister mypass"] {
        let mut ev = PlayerCommandPreprocessEvent {
            uuid: alice,
            username: "Alice".to_string(),
            command_line: cmd.to_string(),
            cancelled: false,
        };
        h.manager.events().fire(&mut ev);
        assert!(ev.cancelled, "{cmd} must be blocked during Countdown");
    }

    h.tick(100); // Active
    let mut ev_active = PlayerCommandPreprocessEvent {
        uuid: alice,
        username: "Alice".to_string(),
        command_line: "/logout".to_string(),
        cancelled: false,
    };
    h.manager.events().fire(&mut ev_active);
    assert!(ev_active.cancelled, "/logout must be blocked during Active duel");
}

#[test]
fn bedwars_mutual_exclusion_and_auto_dequeue() {
    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(6.5, 65.0, -3.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(6.5, 65.0, -3.5, 0.0, 0.0, true));

    // While in BedWars: queue, challenge, NPC click are all blocked
    h.bw.set_player_arena(alice, Some("lighthouse"));
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    assert!(h.runtime.player_queue(alice).is_none());

    h.run_cmd(alice, "Alice", "/duel Bob classic");
    let (&npc_eid, _) = h.server.active_npcs().iter().next().unwrap();
    let mut npc_click = PlayerInteractEntityEvent {
        uuid: alice,
        target_entity_id: npc_eid,
        is_attack: false,
        npc_id: Some("duels_npc".to_string()),
        cancelled: false,
    };
    h.manager.events().fire(&mut npc_click);
    assert!(h.server.opened_guis().is_empty());

    // Leave BedWars -> queue in Duels -> joining BedWars auto-dequeues cleanly!
    h.bw.set_player_arena(alice, None);
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    assert!(h.runtime.player_queue(alice).is_some());

    let mut bw_join = BedwarsPlayerJoinArenaEvent {
        arena_id: "lighthouse".to_string(),
        player_uuid: alice,
        player_name: "Alice".to_string(),
        cancelled: false,
    };
    h.manager.events().fire(&mut bw_join);
    assert!(!bw_join.cancelled, "queued player may join BedWars");
    assert!(h.runtime.player_queue(alice).is_none(), "must auto-dequeue from Duels");

    // Re-queue and test BedwarsReconnectEvent auto-dequeue
    h.run_cmd(alice, "Alice", "/duel queue nodebuff 1v1");
    assert!(h.runtime.player_queue(alice).is_some());
    let mut bw_reconn = BedwarsReconnectEvent {
        arena_id: "lighthouse".to_string(),
        player_uuid: alice,
        team: TeamColor::Red,
        cancelled: false,
    };
    h.manager.events().fire(&mut bw_reconn);
    assert!(!bw_reconn.cancelled);
    assert!(h.runtime.player_queue(alice).is_none());

    // Now start an active duel -> BedWars join & reconnect MUST be cancelled!
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");
    assert!(h.runtime.is_in_active_or_countdown_duel(alice));

    let mut bw_join_blocked = BedwarsPlayerJoinArenaEvent {
        arena_id: "lighthouse".to_string(),
        player_uuid: alice,
        player_name: "Alice".to_string(),
        cancelled: false,
    };
    h.manager.events().fire(&mut bw_join_blocked);
    assert!(bw_join_blocked.cancelled, "BedWars join must be blocked mid-duel");

    let mut bw_reconn_blocked = BedwarsReconnectEvent {
        arena_id: "lighthouse".to_string(),
        player_uuid: alice,
        team: TeamColor::Red,
        cancelled: false,
    };
    h.manager.events().fire(&mut bw_reconn_blocked);
    assert!(bw_reconn_blocked.cancelled, "BedWars reconnect must be blocked mid-duel");
}

#[test]
fn arena_pool_concurrent_instances_and_idle_reaping() {
    let mut cfg = DuelsConfig::default_for_language(ServerLanguage::En);
    cfg.arenas.truncate(1); // single template to force multi-slot allocation
    cfg.warm_instances_per_map = 1;
    cfg.idle_reap_secs = 5; // 100 ticks

    let mut h = TestHarness::with_config(cfg, ServerLanguage::En);
    let a1 = h.add_player("A1", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let b1 = h.add_player("B1", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let a2 = h.add_player("A2", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let b2 = h.add_player("B2", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(a1, "A1", "/duel queue classic 1v1");
    h.run_cmd(b1, "B1", "/duel queue classic 1v1");
    h.run_cmd(a2, "A2", "/duel queue classic 1v1");
    h.run_cmd(b2, "B2", "/duel queue classic 1v1");

    let w1 = h.runtime.player_match_world(a1).unwrap();
    let w2 = h.runtime.player_match_world(a2).unwrap();
    assert_ne!(w1, w2, "concurrent matches must run in isolated worlds");
    assert_eq!(h.runtime.pool_world_names().len(), 2);

    // Finish both matches via death + ending timer
    h.tick(100);
    for loser in [b1, b2] {
        let mut d = PlayerDeathEvent {
            uuid: loser,
            killer: None,
            cause: DamageCause::Void,
            death_message: None,
            keep_inventory: false,
        };
        h.manager.events().fire(&mut d);
    }
    h.tick(80); // Finalize both -> both instances now idle, players returned to bw_lobby

    // Advance 200 ticks (> idle_reap_secs=5s and hits reap cadence % 100)
    h.tick(200);
    assert_eq!(
        h.runtime.pool_world_names().len(),
        1,
        "surplus idle arena instance must be reaped while keeping 1 warm instance"
    );
}

#[test]
fn consume_and_stats_top_commands_work() {
    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue nodebuff 1v1");
    h.run_cmd(bob, "Bob", "/duel queue nodebuff 1v1");

    // Consumption cancelled during Countdown
    let mut cons = PlayerItemConsumeEvent {
        uuid: alice,
        slot: HOTBAR_START + 2,
        item: ItemStack::new(373, 1, POTION_SWIFTNESS_II),
        cancelled: false,
    };
    h.manager.events().fire(&mut cons);
    assert!(cons.cancelled);

    // `/duel stats` and `/duel top` and `/duel help` execute cleanly
    assert_eq!(h.run_cmd(alice, "Alice", "/duel stats"), CommandDispatchResult::Executed);
    assert_eq!(h.run_cmd(alice, "Alice", "/duel top nodebuff"), CommandDispatchResult::Executed);
    assert_eq!(h.run_cmd(alice, "Alice", "/duel help"), CommandDispatchResult::Executed);
}

#[test]
fn pearl_hits_opponent_aabb_and_clamps_within_arena_bounds() {
    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue nodebuff 1v1");
    h.run_cmd(bob, "Bob", "/duel queue nodebuff 1v1");
    h.tick(100); // Active

    // Move Bob directly in front of Alice (yaw=0 -> +Z direction) at z = -10.5
    let alice_loc = h.server.get_player(alice).unwrap().location;
    let bob_target = Location::new(alice_loc.x, 65.0, alice_loc.z + 4.0, 180.0, 0.0, true);
    let _ = h.server.teleport_player(bob, bob_target);
    h.server.set_held_slot(alice, 1);

    let mut throw_ev = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 16, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut throw_ev);
    h.tick(6);

    let landed = h.server.get_player(alice).unwrap().location;
    assert!(
        (landed.z - bob_target.z).abs() < 1.0,
        "pearl should impact opponent AABB near z={}, got z={}",
        bob_target.z,
        landed.z
    );
    assert!((-20.5..=20.5).contains(&landed.x));
    assert!((-20.5..=20.5).contains(&landed.z));
    assert!((65.0..=75.0).contains(&landed.y));
    assert_eq!(h.server.get_player(alice).unwrap().health, 15.0);
}

#[test]
fn match_time_limit_ends_as_draw_with_zero_elo_change() {
    let mut cfg = DuelsConfig::default_for_language(ServerLanguage::En);
    cfg.countdown_secs = 1;
    cfg.max_match_secs = 30; // minimum clamped match time = 600 ticks
    cfg.ending_secs = 1;

    let mut h = TestHarness::with_config(cfg, ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");

    // Countdown (20t) + Active max_match (600t) + Ending (20t)
    h.tick(20 + 600 + 20);

    assert_eq!(h.runtime.storage.elo_for(alice, DuelMode::Classic, 1000), 1000);
    assert_eq!(h.runtime.storage.elo_for(bob, DuelMode::Classic, 1000), 1000);
    assert_eq!(h.server.player_world(alice).as_deref(), Some("bw_lobby"));
    assert_eq!(h.server.player_world(bob).as_deref(), Some("bw_lobby"));
    assert!(
        h.server
            .sent_titles()
            .iter()
            .any(|t| t.title.as_ref().is_some_and(|c| c.to_plain_text().contains("DRAW"))),
        "DRAW title must be sent on time-limit draw"
    );
}

#[test]
fn unexpected_world_change_mid_duel_forfeits_and_cleans_pearl_state() {
    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue nodebuff 1v1");
    h.run_cmd(bob, "Bob", "/duel queue nodebuff 1v1");
    h.tick(100); // Active

    // Alice throws a pearl so XP cooldown bar & active pearl are live
    h.server.set_held_slot(alice, 1);
    let mut throw_ev = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 16, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut throw_ev);
    assert_eq!(h.server.player_experience(alice), Some((1.0, 16, 0)));
    assert!(!h.server.active_objects().is_empty());

    // External plugin transfers Alice back to bw_lobby -> forfeit + pearl despawn + XP reset!
    assert!(h.server.transfer_player_world(
        alice,
        "bw_lobby",
        Location::new(0.5, 65.0, 0.5, 180.0, 0.0, true)
    ));
    assert_eq!(h.server.player_experience(alice), Some((0.0, 0, 0)));
    assert!(h.server.active_objects().is_empty());
    assert_eq!(h.runtime.storage.elo_for(bob, DuelMode::NoDebuff, 1000), 1016);
    assert_eq!(h.runtime.storage.elo_for(alice, DuelMode::NoDebuff, 1000), 984);
}

#[test]
fn with_paths_prewarms_disk_templates_and_aliases_tab_complete() {
    let tmp = TempDir::new().unwrap();
    let map_dir = tmp.path().join("colosseum");
    std::fs::create_dir_all(&map_dir).unwrap();

    let mut cfg = DuelsConfig::default_for_language(ServerLanguage::Zh);
    cfg.arenas.truncate(1);
    cfg.arenas[0].template_dir = map_dir.to_string_lossy().to_string();
    let cfg_path = tmp.path().join("duels.toml");
    let data_path = tmp.path().join("duels.json");
    std::fs::write(&cfg_path, toml::to_string_pretty(&cfg).unwrap()).unwrap();

    let server = Arc::new(MockServerHandle::with_language(ServerLanguage::Zh));
    let _ = server.load_world("bw_lobby", tmp.path(), "empty");

    let mut manager = PluginManager::new();
    server.attach_event_bus(Arc::clone(manager.events()));
    let plugin = DuelsPlugin::with_paths(cfg_path, data_path);
    let runtime = plugin.runtime();
    manager.register_static(Box::new(plugin)).unwrap();
    manager
        .enable_all(
            &tmp.path().join("plugin_data"),
            Arc::clone(&server) as Arc<dyn ServerHandle>,
        )
        .unwrap();

    // Warm pool pre-loaded duels_colosseum_1 automatically because map_dir exists on disk!
    assert_eq!(runtime.pool_world_names(), vec!["duels_colosseum_1"]);

    // Aliases `/duels` and `/1v1` plus tab-completion work
    let p = Uuid::new_v4();
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
    let mut snap = PlayerSnapshot::new(
        EntityId(1),
        p,
        "Steve",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
        addr,
    );
    snap.world = "bw_lobby".to_string();
    server.add_player(snap);

    for alias in ["/duels help", "/1v1 help"] {
        let res = manager.commands().dispatch(
            CommandSender::Player {
                uuid: p,
                name: "Steve".to_string(),
            },
            alias,
            Arc::clone(&server) as Arc<dyn ServerHandle>,
            Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
            a05777mc_plugin::BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
        );
        assert_eq!(res, CommandDispatchResult::Executed);
    }

    let completions = manager.commands().tab_complete(
        CommandSender::Player {
            uuid: p,
            name: "Steve".to_string(),
        },
        "/duel queue ",
        Arc::clone(&server) as Arc<dyn ServerHandle>,
        Arc::clone(manager.permissions()) as Arc<dyn PermissionProvider>,
        a05777mc_plugin::BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
    );
    assert!(completions.contains(&"classic".to_string()));
    assert!(completions.contains(&"nodebuff".to_string()));
}

// ---- Wave 5 Adversarial Review Regression Tests ----

#[test]
fn p0_1_pending_respawn_never_hijacks_bedwars_after_leave_void_or_world_change() {
    let mut h = TestHarness::new(ServerLanguage::En);
    let _ = h.server.load_world("bw_lighthouse", h._tmp.path(), "empty");

    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

    // Scenario A: `/duel leave` forfeit must NEVER insert pending_respawn or hijack BedWars respawn.
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");
    h.tick(100); // Active
    h.run_cmd(bob, "Bob", "/duel leave");
    assert_eq!(h.server.player_world(bob).as_deref(), Some("bw_lobby"));

    let bw_spawn = Location::new(10.5, 70.0, 10.5, 90.0, 0.0, true);
    assert!(h.server.transfer_player_world(bob, "bw_lighthouse", bw_spawn));
    let _ = h.server.set_gamemode(bob, GameMode::Survival);
    h.server
        .set_player_slot(bob, HOTBAR_START, Some(ItemStack::new(268, 1, 0)));
    let mut respawn_after_leave = PlayerRespawnEvent {
        uuid: bob,
        respawn_world: "bw_lighthouse".to_string(),
        respawn_location: bw_spawn,
    };
    h.manager.events().fire(&mut respawn_after_leave);
    assert_eq!(
        respawn_after_leave.respawn_world, "bw_lighthouse",
        "/duel leave must never hijack subsequent BedWars respawn"
    );
    assert_eq!(respawn_after_leave.respawn_location, bw_spawn);
    assert_eq!(h.server.get_player(bob).unwrap().gamemode, GameMode::Survival);
    assert_eq!(
        h.server.get_player_slot(bob, HOTBAR_START).map(|i| i.item_id),
        Some(268)
    );

    // Finish match 1 cleanly
    h.tick(80);
    assert!(h.server.transfer_player_world(
        bob,
        "bw_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    ));

    // Scenario B: Void move elimination must NOT record pending_respawn.
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");
    h.tick(100); // Active
    let mut void_move = PlayerMoveEvent {
        uuid: bob,
        from: Location::new(0.5, 51.0, 0.5, 0.0, 0.0, false),
        to: Location::new(0.5, 49.0, 0.5, 0.0, 0.0, false),
        cancelled: false,
    };
    h.manager.events().fire(&mut void_move);
    h.tick(80);
    assert!(h.server.transfer_player_world(bob, "bw_lighthouse", bw_spawn));
    let mut respawn_after_void = PlayerRespawnEvent {
        uuid: bob,
        respawn_world: "bw_lighthouse".to_string(),
        respawn_location: bw_spawn,
    };
    h.manager.events().fire(&mut respawn_after_void);
    assert_eq!(
        respawn_after_void.respawn_world, "bw_lighthouse",
        "void move elimination must never hijack subsequent BedWars respawn"
    );
    assert!(h.server.transfer_player_world(
        bob,
        "bw_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    ));

    // Scenario C: World-change forfeit to BedWars world must NOT record pending_respawn or hijack respawn.
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");
    h.tick(100);
    assert!(h.server.transfer_player_world(bob, "bw_lighthouse", bw_spawn));
    let mut respawn_after_wc = PlayerRespawnEvent {
        uuid: bob,
        respawn_world: "bw_lighthouse".to_string(),
        respawn_location: bw_spawn,
    };
    h.manager.events().fire(&mut respawn_after_wc);
    assert_eq!(
        respawn_after_wc.respawn_world, "bw_lighthouse",
        "world-change forfeit must never hijack BedWars respawn"
    );
    h.tick(80);
    assert!(h.server.transfer_player_world(
        bob,
        "bw_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    ));

    // Scenario D: Even after an actual PlayerDeathEvent that DID record pending_respawn,
    // if player is now in a non-Duels world (e.g. BedWars), on_player_respawn must discard
    // the stale entry and leave the BedWars respawn untouched!
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");
    h.tick(100);
    let mut death = PlayerDeathEvent {
        uuid: bob,
        killer: Some(alice),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut death);
    // Simulate Bob somehow moving to BedWars before firing PlayerRespawnEvent (bypassing world-change
    // or with a stale entry): on_player_respawn guards via current world!
    assert!(h.server.transfer_player_world(bob, "bw_lighthouse", bw_spawn));
    let mut respawn_stale = PlayerRespawnEvent {
        uuid: bob,
        respawn_world: "bw_lighthouse".to_string(),
        respawn_location: bw_spawn,
    };
    h.manager.events().fire(&mut respawn_stale);
    assert_eq!(respawn_stale.respawn_world, "bw_lighthouse");
    assert_eq!(respawn_stale.respawn_location, bw_spawn);
}

#[test]
fn p0_2_finalize_match_evacuates_all_players_before_releasing_arena_pool() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let mut cfg = DuelsConfig::default_for_language(ServerLanguage::En);
    cfg.arenas.truncate(1);
    cfg.max_instances_per_map = 1;
    cfg.countdown_secs = 1;
    cfg.ending_secs = 1;

    let mut h = TestHarness::with_config(cfg, ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
    let carol = h.add_player("Carol", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    let dave = h.add_player("Dave", Location::new(3.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");
    let arena_world = h.runtime.player_match_world(alice).expect("match started");
    assert!(h.runtime.is_pool_world_in_use(&arena_world));

    // Observe the exact moment `finalize_match` evacuates players from `arena_world` -> `bw_lobby`.
    // At that moment, `arena_world` MUST still be marked `in_use` so no concurrent match can
    // steal the arena while Match 1's players are still being transferred out!
    let observed_transfers = Arc::new(AtomicUsize::new(0));
    let released_too_early = Arc::new(AtomicBool::new(false));
    let stolen_during_evac = Arc::new(AtomicBool::new(false));

    {
        let rt = Arc::clone(&h.runtime);
        let server = Arc::clone(&h.server);
        let services = Arc::clone(h.manager.services());
        let target_world = arena_world.clone();
        let obs = Arc::clone(&observed_transfers);
        let early = Arc::clone(&released_too_early);
        let stolen = Arc::clone(&stolen_during_evac);
        h.manager.events().register(
            "test-observer",
            EventPriority::Monitor,
            move |ev: &mut PlayerWorldChangeEvent| {
                if ev.from_world == target_world && ev.to_world == "bw_lobby" {
                    let count = obs.fetch_add(1, Ordering::SeqCst);
                    if !rt.is_pool_world_in_use(&target_world) {
                        early.store(true, Ordering::SeqCst);
                    }
                    // On the first player evacuation, try launching Match 2 on the 1-slot pool.
                    // Because `pool.release` hasn't run yet, Match 2 MUST NOT steal `target_world`!
                    if count == 0 {
                        rt.enqueue_player(
                            server.as_ref(),
                            &services,
                            carol,
                            QueueKey::new(DuelMode::Classic, TeamSize::OneVOne),
                        );
                        rt.enqueue_player(
                            server.as_ref(),
                            &services,
                            dave,
                            QueueKey::new(DuelMode::Classic, TeamSize::OneVOne),
                        );
                        if rt.player_match_world(carol).is_some()
                            || rt.player_match_world(dave).is_some()
                        {
                            stolen.store(true, Ordering::SeqCst);
                        }
                    }
                }
            },
        );
    }

    h.tick(20); // Active
    let mut death = PlayerDeathEvent {
        uuid: bob,
        killer: Some(alice),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut death);
    h.tick(20); // Triggers finalize_match

    assert_eq!(observed_transfers.load(Ordering::SeqCst), 2);
    assert!(
        !released_too_early.load(Ordering::SeqCst),
        "arena pool must NOT be released before all players are transferred out"
    );
    assert!(
        !stolen_during_evac.load(Ordering::SeqCst),
        "new match must NOT acquire arena while old match is still evacuating players"
    );
    assert_eq!(h.server.player_world(alice).as_deref(), Some("bw_lobby"));
    assert_eq!(h.server.player_world(bob).as_deref(), Some("bw_lobby"));
    assert!(
        !h.runtime.is_pool_world_in_use(&arena_world),
        "arena pool must be released once all players have been evacuated"
    );

    // Now that evacuation & release completed, a new match immediately reuses `arena_world`!
    h.run_cmd(carol, "Carol", "/duel leave");
    h.run_cmd(dave, "Dave", "/duel leave");
    h.run_cmd(carol, "Carol", "/duel queue classic 1v1");
    h.run_cmd(dave, "Dave", "/duel queue classic 1v1");
    assert_eq!(
        h.runtime.player_match_world(carol).as_deref(),
        Some(arena_world.as_str())
    );
}

#[test]
fn p0_3_and_p1_12_accept_challenge_detaches_spectating_challenger_and_invalid_accept_keeps_spectator()
{
    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
    let carol = h.add_player("Carol", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    let dave = h.add_player("Dave", Location::new(3.5, 65.0, 0.5, 0.0, 0.0, true));

    // Match 1: Alice vs Bob
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");
    let world1 = h.runtime.player_match_world(alice).expect("match 1 world");

    // Carol spectates Match 1
    h.run_cmd(carol, "Carol", "/duel spectate Alice");
    assert!(h.runtime.is_spectating(carol));
    assert_eq!(h.server.player_world(carol).as_deref(), Some(world1.as_str()));
    assert_eq!(h.server.get_player(carol).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(h.server.player_flight(carol), (true, true));
    assert!(h.server.get_player(carol).unwrap().invisible);

    // P1 #12: Invalid `/duel accept` (no pending request) MUST NOT kick spectator Carol to lobby!
    h.run_cmd(carol, "Carol", "/duel accept");
    assert!(h.runtime.is_spectating(carol));
    assert_eq!(h.server.player_world(carol).as_deref(), Some(world1.as_str()));
    assert_eq!(h.server.get_player(carol).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(h.server.player_flight(carol), (true, true));
    assert!(h.server.get_player(carol).unwrap().invisible);

    // P1 #12: Challenge from Dave who then enters BedWars -> `/duel accept` fails validation
    // and MUST STILL keep Carol spectating Match 1!
    h.run_cmd(dave, "Dave", "/duel Carol classic");
    h.bw.set_player_arena(dave, Some("lighthouse"));
    h.run_cmd(carol, "Carol", "/duel accept Dave");
    assert!(h.runtime.is_spectating(carol));
    assert_eq!(h.server.player_world(carol).as_deref(), Some(world1.as_str()));
    h.bw.set_player_arena(dave, None);

    // P0 #3: Spectating challenger Carol challenges Dave; Dave accepts!
    h.run_cmd(carol, "Carol", "/duel Dave classic");
    h.run_cmd(dave, "Dave", "/duel accept Carol");
    let world2 = h.runtime.player_match_world(carol).expect("match 2 world");
    assert_ne!(world1, world2);
    assert!(
        !h.runtime.is_spectating(carol),
        "spectating challenger must be cleanly detached from spectator_match"
    );
    assert!(!h.runtime.is_spectating(dave));
    assert_eq!(h.server.player_world(carol).as_deref(), Some(world2.as_str()));
    assert_eq!(h.server.get_player(carol).unwrap().gamemode, GameMode::Survival);

    // Advance Match 2 to Active -> Carol and Dave MUST be able to damage each other (no spectator god-mode!)
    h.tick(100);
    let mut hit_carol = PlayerDamageEvent {
        uuid: carol,
        attacker: Some(dave),
        damage: 4.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    h.manager.events().fire(&mut hit_carol);
    assert!(!hit_carol.cancelled, "detached challenger must take normal duel damage");

    let mut hit_dave = PlayerDamageEvent {
        uuid: dave,
        attacker: Some(carol),
        damage: 4.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    h.manager.events().fire(&mut hit_dave);
    assert!(!hit_dave.cancelled, "detached challenger must deal normal duel damage");

    // Finalizing Match 1 while Match 2 is Active MUST NOT pull Carol out of Match 2!
    let mut death_bob = PlayerDeathEvent {
        uuid: bob,
        killer: Some(alice),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut death_bob);
    h.tick(80);
    assert_eq!(
        h.server.player_world(carol).as_deref(),
        Some(world2.as_str()),
        "Match 1 finalization must not disturb detached ex-spectator Carol in Match 2"
    );
}

#[test]
fn p0_5_hunger_drain_enabled_only_during_nodebuff_active() {
    let mut h = TestHarness::new(ServerLanguage::En);
    let p1 = h.add_player("P1", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let p2 = h.add_player("P2", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let p3 = h.add_player("P3", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let p4 = h.add_player("P4", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));

    // 1. Classic 1v1: hunger drain stays FALSE through Countdown, Active, Ending, and Lobby.
    h.run_cmd(p1, "P1", "/duel queue classic 1v1");
    h.run_cmd(p2, "P2", "/duel queue classic 1v1");
    assert!(!h.server.hunger_drain_enabled(p1));
    assert!(!h.server.hunger_drain_enabled(p2));

    h.tick(100); // Active Classic
    assert!(!h.server.hunger_drain_enabled(p1), "Classic Active must keep hunger drain disabled");
    assert!(!h.server.hunger_drain_enabled(p2), "Classic Active must keep hunger drain disabled");

    let mut d = PlayerDeathEvent {
        uuid: p2,
        killer: Some(p1),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut d);
    assert!(!h.server.hunger_drain_enabled(p1));
    assert!(!h.server.hunger_drain_enabled(p2));
    h.tick(80);

    // 2. NoDebuff 2v2: FALSE during Countdown, TRUE during Active, FALSE on elimination/Ending/Lobby.
    h.run_cmd(p1, "P1", "/duel queue nodebuff 2v2");
    h.run_cmd(p2, "P2", "/duel queue nodebuff 2v2");
    h.run_cmd(p3, "P3", "/duel queue nodebuff 2v2");
    h.run_cmd(p4, "P4", "/duel queue nodebuff 2v2");

    for u in [p1, p2, p3, p4] {
        assert!(!h.server.hunger_drain_enabled(u), "NoDebuff Countdown must keep hunger drain off");
    }

    h.tick(100); // Active NoDebuff
    for u in [p1, p2, p3, p4] {
        assert!(h.server.hunger_drain_enabled(u), "NoDebuff Active must enable hunger drain");
    }

    // Eliminate P3 -> P3 hunger drain off immediately; surviving participants stay on!
    let mut d3 = PlayerDeathEvent {
        uuid: p3,
        killer: Some(p1),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut d3);
    assert!(!h.server.hunger_drain_enabled(p3), "eliminated player must have hunger drain disabled");
    assert!(h.server.hunger_drain_enabled(p1));
    assert!(h.server.hunger_drain_enabled(p2));
    assert!(h.server.hunger_drain_enabled(p4));

    // Eliminate P4 -> Ending disables hunger drain for ALL participants!
    let mut d4 = PlayerDeathEvent {
        uuid: p4,
        killer: Some(p2),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut d4);
    for u in [p1, p2, p3, p4] {
        assert!(!h.server.hunger_drain_enabled(u), "Ending phase must disable hunger drain");
    }
    h.tick(80);
    for u in [p1, p2, p3, p4] {
        assert!(!h.server.hunger_drain_enabled(u), "Lobby return must keep hunger drain disabled");
    }

    // 3. Unmanaged world exit from NoDebuff Active also resets hunger drain to false.
    h.run_cmd(p1, "P1", "/duel queue nodebuff 1v1");
    h.run_cmd(p2, "P2", "/duel queue nodebuff 1v1");
    h.tick(100);
    assert!(h.server.hunger_drain_enabled(p1));
    assert!(h.server.transfer_player_world(
        p1,
        "bw_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    ));
    assert!(!h.server.hunger_drain_enabled(p1));
    assert!(!h.server.hunger_drain_enabled(p2));
}

#[test]
fn p0_7_concurrent_storage_saves_produce_valid_json_without_corruption() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("data/duels.json");
    let storage = Arc::new(DuelsStorage::new(path.clone()));

    let players: Vec<(Uuid, String)> = (0..8)
        .map(|i| (Uuid::new_v4(), format!("Player{i}")))
        .collect();

    let mut handles = Vec::new();
    for t in 0..8usize {
        let st = Arc::clone(&storage);
        let winner = players[t].clone();
        let loser = players[(t + 1) % players.len()].clone();
        handles.push(std::thread::spawn(move || {
            for _ in 0..25 {
                let deltas = st.record_match(
                    DuelMode::NoDebuff,
                    std::slice::from_ref(&winner),
                    std::slice::from_ref(&loser),
                    32.0,
                    1000,
                    100,
                );
                assert_eq!(deltas.len(), 2);
            }
        }));
    }
    for handle in handles {
        handle.join().expect("storage save thread must not panic");
    }

    // Persisted JSON on disk must parse cleanly with every single match accounted for.
    let reloaded = DuelsStorage::new(path.clone());
    reloaded.load().expect("reloaded duels.json must be valid JSON");

    let mut total_wins = 0u32;
    let mut total_losses = 0u32;
    for (uuid, name) in &players {
        let stats = reloaded.get_or_default(*uuid, name, 1000);
        total_wins += stats.nodebuff.wins;
        total_losses += stats.nodebuff.losses;
    }
    assert_eq!(total_wins, 200);
    assert_eq!(total_losses, 200);

    // No leftover temp files in the data directory.
    let leftover_tmps: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
        .collect();
    assert!(leftover_tmps.is_empty(), "no temp files should remain on disk");
}

#[test]
fn p0_8_and_p1_10_world_change_priority_low_full_cleanup_and_no_ghost_scoreboards() {
    let mut h = TestHarness::new(ServerLanguage::En);
    let _ = h.server.load_world("other_world", h._tmp.path(), "empty");

    // Simulate LobbyPlugin registering its PlayerWorldChangeEvent listener at EventPriority::Normal
    // (sets Lobby scoreboard when entering `bw_lobby`). Because Duels registers at EventPriority::Low,
    // Duels cleanup MUST run BEFORE LobbyPlugin applies its scoreboard!
    {
        let server = Arc::clone(&h.server);
        h.manager.events().register(
            "mock-lobby",
            EventPriority::Normal,
            move |ev: &mut PlayerWorldChangeEvent| {
                if ev.to_world == "bw_lobby" {
                    server.set_sidebar_scoreboard(
                        ev.uuid,
                        "§b§lLOBBY",
                        &["§7Welcome to Lobby".to_string()],
                    );
                }
            },
        );
    }

    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue nodebuff 1v1");
    h.run_cmd(bob, "Bob", "/duel queue nodebuff 1v1");
    h.tick(100); // Active NoDebuff

    // Give Alice potion effect, fire ticks, and pearl XP bar before unmanaged `/lobby` transfer.
    h.server.add_potion_effect(alice, 1, 1, 600);
    h.server.set_fire_ticks(alice, 80);
    h.server.set_experience(alice, 0.75, 12, 0);
    assert!(h.server.get_player_slot(alice, SLOT_HELMET).is_some());

    // Unmanaged transfer to `bw_lobby` (Forfeit): Duels (Low) clears duel state, then Lobby (Normal) sets Lobby SB!
    assert!(h.server.transfer_player_world(
        alice,
        "bw_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    ));
    assert_eq!(
        h.server.sidebar_scoreboard(alice).map(|(t, _)| t),
        Some("§b§lLOBBY".to_string()),
        "Duels Low-priority cleanup must not wipe Lobby Normal-priority scoreboard"
    );
    assert!(h.server.get_player_slot(alice, SLOT_HELMET).is_none());
    assert!(h.server.get_player_slot(alice, HOTBAR_START).is_none());
    assert!(h.server.potion_effects(alice).is_empty());
    assert_eq!(h.server.get_fire_ticks(alice), 0);
    assert!(!h.server.hunger_drain_enabled(alice));
    assert_eq!(h.server.player_experience(alice), Some((0.0, 0, 0)));
    assert_eq!(h.server.get_player(alice).unwrap().gamemode, GameMode::Adventure);

    // Bob is now in Ending phase with NoDebuff kit + potion effect -> unmanaged exit to `other_world`
    // MUST strip kit/armor/effects/fire/XP/scoreboard and reset Survival -> Adventure!
    h.server.add_potion_effect(bob, 12, 0, 600);
    h.server.set_fire_ticks(bob, 40);
    assert!(h.server.transfer_player_world(
        bob,
        "other_world",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    ));
    assert!(h.server.get_player_slot(bob, SLOT_HELMET).is_none());
    assert!(h.server.get_player_slot(bob, HOTBAR_START).is_none());
    assert!(h.server.potion_effects(bob).is_empty());
    assert_eq!(h.server.get_fire_ticks(bob), 0);
    assert!(!h.server.hunger_drain_enabled(bob));
    assert_eq!(h.server.player_experience(bob), Some((0.0, 0, 0)));
    assert!(h.server.sidebar_scoreboard(bob).is_none());
    assert_eq!(h.server.get_player(bob).unwrap().gamemode, GameMode::Adventure);

    // Finish match 1
    h.tick(80);
    assert!(h.server.transfer_player_world(
        bob,
        "bw_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    ));

    // P1 #10: Departed 2v2 player in `bw_lobby` must NOT receive ghost scoreboard updates or match-end titles!
    let p1 = alice;
    let p2 = bob;
    let p3 = h.add_player("P3", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    let p4 = h.add_player("P4", Location::new(3.5, 65.0, 0.5, 0.0, 0.0, true));
    h.run_cmd(p1, "Alice", "/duel queue classic 2v2");
    h.run_cmd(p2, "Bob", "/duel queue classic 2v2");
    h.run_cmd(p3, "P3", "/duel queue classic 2v2");
    h.run_cmd(p4, "P4", "/duel queue classic 2v2");
    h.tick(100); // Active

    // P3 dies then leaves via `/duel leave` -> returns to `bw_lobby` and gets Lobby scoreboard!
    let mut d3 = PlayerDeathEvent {
        uuid: p3,
        killer: Some(p1),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut d3);
    h.run_cmd(p3, "P3", "/duel leave");
    assert_eq!(h.server.player_world(p3).as_deref(), Some("bw_lobby"));
    assert_eq!(
        h.server.sidebar_scoreboard(p3).map(|(t, _)| t),
        Some("§b§lLOBBY".to_string())
    );

    // Tick 40 ticks (triggers 20-tick scoreboard refreshes in the ongoing 2v2 match).
    h.server.clear_recorded();
    h.tick(40);
    assert_eq!(
        h.server.sidebar_scoreboard(p3).map(|(t, _)| t),
        Some("§b§lLOBBY".to_string()),
        "departed 2v2 player must not receive ghost Duels scoreboard updates in bw_lobby"
    );

    // Conclude 2v2 match (P4 dies): P3 in `bw_lobby` gets NO ghost match-end title or scoreboard overwrite!
    let mut d4 = PlayerDeathEvent {
        uuid: p4,
        killer: Some(p2),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut d4);
    assert!(
        !h.server.sent_titles().iter().any(|t| t.uuid == p3),
        "departed 2v2 player must not receive ghost match-end title in bw_lobby"
    );
    assert_eq!(
        h.server.sidebar_scoreboard(p3).map(|(t, _)| t),
        Some("§b§lLOBBY".to_string())
    );
    assert!(
        h.server.sent_titles().iter().any(|t| t.uuid == p1),
        "players still in arena must receive match-end title"
    );
}

#[test]
fn p1_9_eliminated_and_alive_2v2_players_can_leave_cleanly_via_duel_leave() {
    let mut h = TestHarness::new(ServerLanguage::En);
    let p1 = h.add_player("P1", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let p2 = h.add_player("P2", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let p3 = h.add_player("P3", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let p4 = h.add_player("P4", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(p1, "P1", "/duel queue classic 2v2");
    h.run_cmd(p2, "P2", "/duel queue classic 2v2");
    h.run_cmd(p3, "P3", "/duel queue classic 2v2");
    h.run_cmd(p4, "P4", "/duel queue classic 2v2");
    let world = h.runtime.player_match_world(p1).expect("2v2 world");
    h.tick(100); // Active

    // 1. P3 dies and enters Adventure+flying+invisible spectator (`!alive`), then runs `/duel leave` -> immediately returns to `bw_lobby`!
    let mut d3 = PlayerDeathEvent {
        uuid: p3,
        killer: Some(p1),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut d3);
    assert_eq!(h.server.get_player(p3).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(h.server.player_flight(p3), (true, true));
    assert!(h.server.get_player(p3).unwrap().invisible);
    assert!(h.server.is_player_hidden(p1, p3));

    h.run_cmd(p3, "P3", "/duel leave");
    assert_eq!(h.server.player_world(p3).as_deref(), Some("bw_lobby"));
    assert_eq!(h.server.get_player(p3).unwrap().gamemode, GameMode::Adventure);
    assert!(!h.runtime.is_in_any_duel(p3));
    assert!(h.server.sidebar_scoreboard(p3).is_none());
    // Surviving players remain in match
    assert_eq!(h.server.player_world(p4).as_deref(), Some(world.as_str()));
    assert!(h.runtime.is_in_active_or_countdown_duel(p4));

    // 2. Alive 2v2 participant P1 forfeits via `/duel leave` -> returns immediately while P2 continues vs P4!
    h.run_cmd(p1, "P1", "/duel leave");
    assert_eq!(h.server.player_world(p1).as_deref(), Some("bw_lobby"));
    assert_eq!(h.server.get_player(p1).unwrap().gamemode, GameMode::Adventure);
    assert!(!h.runtime.is_in_any_duel(p1));
    assert!(h.runtime.is_in_active_or_countdown_duel(p2));
    assert!(h.runtime.is_in_active_or_countdown_duel(p4));

    // 3. Last alive on Team B (P4) forfeits via `/duel leave` -> returns to lobby & concludes match (Team A wins)!
    h.run_cmd(p4, "P4", "/duel leave");
    assert_eq!(h.server.player_world(p4).as_deref(), Some("bw_lobby"));
    assert!(!h.runtime.is_in_any_duel(p4));
    assert_eq!(h.runtime.storage.elo_for(p1, DuelMode::Classic, 1000), 1016);
    assert_eq!(h.runtime.storage.elo_for(p2, DuelMode::Classic, 1000), 1016);
    assert_eq!(h.runtime.storage.elo_for(p3, DuelMode::Classic, 1000), 984);
    assert_eq!(h.runtime.storage.elo_for(p4, DuelMode::Classic, 1000), 984);
}

#[test]
fn p2_polish_void_1v1_countdown_potion_timeout_msg_ending_logout_rod_credit_and_pool_fallback() {
    let mut cfg = DuelsConfig::default_for_language(ServerLanguage::En);
    cfg.challenge_timeout_secs = 45;
    let mut h = TestHarness::with_config(cfg, ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

    // P2 #21a: Custom challenge_timeout_secs (45s) reflected in challenge-sent message.
    h.run_cmd(alice, "Alice", "/duel Bob nodebuff");
    assert!(
        h.server
            .sent_messages()
            .iter()
            .any(|(u, m)| *u == alice && m.to_plain_text().contains("45s")),
        "challenge-sent message must reflect configured challenge_timeout_secs"
    );

    // Accept -> NoDebuff Countdown
    h.run_cmd(bob, "Bob", "/duel accept Alice");

    // P2 #20: Drinkable potion (373:8226, non-splash) right-click start cancelled during Countdown!
    h.server.set_held_slot(alice, 2);
    let mut drink_start = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(373, 1, POTION_SWIFTNESS_II)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut drink_start);
    assert!(
        drink_start.cancelled,
        "drinkable potion right-click start must be cancelled during Countdown"
    );

    // P2 #19: 1v1 void fall lifts victim to spectator_spawn (y=78) in Adventure+flying+invisible with AC movement exempt!
    h.tick(100); // Active
    h.server.clear_recorded();
    let mut void_move = PlayerMoveEvent {
        uuid: bob,
        from: Location::new(0.5, 51.0, 0.5, 0.0, 0.0, false),
        to: Location::new(0.5, 49.0, 0.5, 0.0, 0.0, false),
        cancelled: false,
    };
    h.manager.events().fire(&mut void_move);
    assert_eq!(h.server.get_player(bob).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(h.server.player_flight(bob), (true, true));
    assert!(h.server.get_player(bob).unwrap().invisible);
    assert!(h.server.is_player_hidden(alice, bob));
    assert_eq!(h.server.get_player(bob).unwrap().location.y, 78.0);
    assert!(
        h.server
            .anticheat_movement_exemptions()
            .iter()
            .any(|(u, ticks)| *u == bob && *ticks == 20),
        "void fall Ending teleport must grant 20t movement exemption"
    );

    // P2 #21b: `/logout` & `/unregister` blocked during Ending phase as well!
    for cmd in ["/logout", "/unregister secret"] {
        let mut ev = PlayerCommandPreprocessEvent {
            uuid: alice,
            username: "Alice".to_string(),
            command_line: cmd.to_string(),
            cancelled: false,
        };
        h.manager.events().fire(&mut ev);
        assert!(ev.cancelled, "{cmd} must be blocked during Ending phase too");
    }
    h.tick(80); // Finalize

    // P2 #22: 0-damage Projectile (fishing rod) records last_attacker for void credit!
    let p3 = h.add_player("P3", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    let p4 = h.add_player("P4", Location::new(3.5, 65.0, 0.5, 0.0, 0.0, true));
    h.run_cmd(alice, "Alice", "/duel queue classic 2v2");
    h.run_cmd(bob, "Bob", "/duel queue classic 2v2");
    h.run_cmd(p3, "P3", "/duel queue classic 2v2");
    h.run_cmd(p4, "P4", "/duel queue classic 2v2");
    h.tick(100); // Active

    let mut rod_hit = PlayerDamageEvent {
        uuid: p3,
        attacker: Some(alice),
        damage: 0.0,
        cause: DamageCause::Projectile,
        cancelled: false,
    };
    h.manager.events().fire(&mut rod_hit);
    assert!(!rod_hit.cancelled);

    h.server.clear_recorded();
    let mut p3_void = PlayerMoveEvent {
        uuid: p3,
        from: Location::new(0.5, 51.0, 0.5, 0.0, 0.0, false),
        to: Location::new(0.5, 49.0, 0.5, 0.0, 0.0, false),
        cancelled: false,
    };
    h.manager.events().fire(&mut p3_void);
    assert!(
        h.server.sent_messages().iter().any(|(_, m)| {
            let txt = m.to_plain_text();
            txt.contains("P3") && txt.contains("eliminated by") && txt.contains("Alice")
        }),
        "0-damage projectile rod hit must credit Alice on subsequent void elimination"
    );

    // P2 #17: ArenaPool::reap_idle keeps instance tracked when unload_world returns false,
    // and ArenaPool::acquire falls back to next template when load_world_readonly fails!
    struct FlakyWorldServer {
        inner: MockServerHandle,
        fail_load_prefix: String,
        deny_unload: bool,
    }

    impl ServerHandle for FlakyWorldServer {
        fn server_version(&self) -> &str {
            self.inner.server_version()
        }
        fn config(&self) -> a05777mc_types::ServerConfig {
            self.inner.config()
        }
        fn online_players(&self) -> Vec<PlayerSnapshot> {
            self.inner.online_players()
        }
        fn get_player(&self, uuid: Uuid) -> Option<PlayerSnapshot> {
            self.inner.get_player(uuid)
        }
        fn get_player_by_name(&self, name: &str) -> Option<PlayerSnapshot> {
            self.inner.get_player_by_name(name)
        }
        fn send_message(&self, uuid: Uuid, msg: a05777mc_types::ChatComponent) -> anyhow::Result<()> {
            self.inner.send_message(uuid, msg)
        }
        fn send_action_bar(
            &self,
            uuid: Uuid,
            msg: a05777mc_types::ChatComponent,
        ) -> anyhow::Result<()> {
            self.inner.send_action_bar(uuid, msg)
        }
        fn send_title(
            &self,
            uuid: Uuid,
            title: Option<a05777mc_types::ChatComponent>,
            subtitle: Option<a05777mc_types::ChatComponent>,
            fade_in: i32,
            stay: i32,
            fade_out: i32,
        ) -> anyhow::Result<()> {
            self.inner
                .send_title(uuid, title, subtitle, fade_in, stay, fade_out)
        }
        fn broadcast(&self, msg: a05777mc_types::ChatComponent) {
            self.inner.broadcast(msg)
        }
        fn kick_player(&self, uuid: Uuid, reason: a05777mc_types::ChatComponent) -> anyhow::Result<()> {
            self.inner.kick_player(uuid, reason)
        }
        fn teleport_player(&self, uuid: Uuid, loc: Location) -> anyhow::Result<()> {
            self.inner.teleport_player(uuid, loc)
        }
        fn set_gamemode(&self, uuid: Uuid, gm: GameMode) -> anyhow::Result<()> {
            self.inner.set_gamemode(uuid, gm)
        }
        fn send_plugin_message(
            &self,
            uuid: Uuid,
            channel: &str,
            data: &[u8],
        ) -> anyhow::Result<()> {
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
            self.inner.set_world_time(time)
        }
        fn tps(&self) -> f64 {
            self.inner.tps()
        }
        fn save_world(&self) -> anyhow::Result<()> {
            self.inner.save_world()
        }
        fn request_shutdown(&self) {
            self.inner.request_shutdown()
        }
        fn loaded_plugins(&self) -> Vec<a05777mc_plugin::PluginMetadata> {
            self.inner.loaded_plugins()
        }
        fn send_console_message(&self, msg: a05777mc_types::ChatComponent) {
            self.inner.send_console_message(msg)
        }
        fn world_names(&self) -> Vec<String> {
            self.inner.world_names()
        }
        fn load_world_readonly(
            &self,
            name: &str,
            dir: &std::path::Path,
            generator: &str,
        ) -> anyhow::Result<()> {
            if name.starts_with(&self.fail_load_prefix) {
                anyhow::bail!("simulated broken template for {name}");
            }
            self.inner.load_world_readonly(name, dir, generator)
        }
        fn unload_world(&self, name: &str) -> bool {
            if self.deny_unload {
                false
            } else {
                self.inner.unload_world(name)
            }
        }
    }

    let flaky = FlakyWorldServer {
        inner: MockServerHandle::with_language(ServerLanguage::En),
        fail_load_prefix: "duels_broken_".to_string(),
        deny_unload: true,
    };
    let templates = vec![
        ArenaTemplateConfig::standard("broken", "Broken", "nonexistent/broken"),
        ArenaTemplateConfig::standard("fallback", "Fallback", "nonexistent/fallback"),
    ];
    let mut pool = ArenaPool::new();
    let (w, tpl) = pool
        .acquire(&flaky, &templates, 4, 0)
        .expect("acquire must fall back to second template when first fails");
    assert_eq!(tpl.slug, "fallback");
    assert_eq!(w, "duels_fallback_1");

    pool.release(&w, 0);
    let reaped = pool.reap_idle(&flaky, 0, 10, 100);
    assert!(
        reaped.is_empty(),
        "reap_idle must not report reaped when unload_world returns false"
    );
    assert!(
        pool.owns_world(&w),
        "reap_idle must keep world tracked when unload_world returns false"
    );
}

fn assert_no_elo_or_matchmaking(context: &str, text: &str) {
    let lower = text.to_ascii_lowercase();
    let has_elo_word = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| {
            tok.eq_ignore_ascii_case("elo")
                || tok.eq_ignore_ascii_case("mmr")
                || tok.eq_ignore_ascii_case("ranked")
        });
    assert!(
        !text.contains("ELO") && !has_elo_word,
        "[{context}] player-visible text must not mention ELO/MMR/ranked: {text:?}"
    );
    assert!(
        !text.contains("匹配"),
        "[{context}] player-visible text must not mention '匹配': {text:?}"
    );
    assert!(
        !lower.contains("matchmaking"),
        "[{context}] player-visible text must not mention 'matchmaking': {text:?}"
    );
}

#[test]
fn player_facing_surfaces_hide_elo_and_matchmaking_and_top_sorts_by_wins() {
    use a05777mc_plugin::Plugin;

    // PluginMetadata description must not mention ELO/matchmaking.
    let meta = DuelsPlugin::new().metadata();
    assert_no_elo_or_matchmaking("PluginMetadata.description", &meta.description);

    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let mut cfg = DuelsConfig::default_for_language(lang);
        cfg.countdown_secs = 1;
        cfg.max_match_secs = 30;
        cfg.ending_secs = 1;
        let mut h = TestHarness::with_config(cfg, lang);

        let alice = h.add_player("Alice", Location::new(6.5, 65.0, -3.5, 0.0, 0.0, true));
        let bob = h.add_player("Bob", Location::new(6.5, 65.0, -3.5, 0.0, 0.0, true));

        // 1. Mode Selector Chest GUI (not queued: stats book + 4 mode buttons)
        h.run_cmd(alice, "Alice", "/duel");
        let gui_idle = h.server.opened_guis().last().expect("idle GUI").clone();
        assert_no_elo_or_matchmaking("GUI title", &gui_idle.title.to_plain_text());
        let mut saw_stats_book = false;
        for (slot, item) in &gui_idle.items {
            if let Some(name) = item.display_name() {
                assert_no_elo_or_matchmaking(&format!("GUI idle slot {slot} name"), &name);
            }
            for lore_line in item.lore() {
                assert_no_elo_or_matchmaking(&format!("GUI idle slot {slot} lore"), &lore_line);
                if *slot == SLOT_BOTTOM_CENTER && (lore_line.contains("Streak") || lore_line.contains("连胜")) {
                    saw_stats_book = true;
                }
            }
        }
        assert!(saw_stats_book, "bottom-center stats book must show wins/losses/streak");

        // 2. Queue message, queued GUI (leave barrier), NPC hologram, leave message, not-in-queue error
        h.server.clear_recorded();
        h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
        for (_, msg) in h.server.sent_messages() {
            assert_no_elo_or_matchmaking("queue msg", &msg.to_plain_text());
        }
        for line in h.server.active_holograms().values() {
            assert_no_elo_or_matchmaking("NPC hologram", line);
        }

        h.run_cmd(alice, "Alice", "/duel");
        let gui_queued = h.server.opened_guis().last().expect("queued GUI").clone();
        for (slot, item) in &gui_queued.items {
            if let Some(name) = item.display_name() {
                assert_no_elo_or_matchmaking(&format!("GUI queued slot {slot} name"), &name);
            }
            for lore_line in item.lore() {
                assert_no_elo_or_matchmaking(&format!("GUI queued slot {slot} lore"), &lore_line);
            }
        }

        h.server.clear_recorded();
        h.run_cmd(alice, "Alice", "/duel leave");
        h.run_cmd(alice, "Alice", "/duel leave"); // not in queue or duel
        for (_, msg) in h.server.sent_messages() {
            assert_no_elo_or_matchmaking("leave msgs", &msg.to_plain_text());
        }

        // 3. BedWars auto-dequeue notice
        h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
        h.server.clear_recorded();
        let mut bw_join = BedwarsPlayerJoinArenaEvent {
            arena_id: "lighthouse".to_string(),
            player_uuid: alice,
            player_name: "Alice".to_string(),
            cancelled: false,
        };
        h.manager.events().fire(&mut bw_join);
        for (_, msg) in h.server.sent_messages() {
            assert_no_elo_or_matchmaking("bedwars auto-dequeue", &msg.to_plain_text());
        }

        // 4. `/duel help` and empty `/duel top`
        h.server.clear_recorded();
        h.run_cmd(alice, "Alice", "/duel help");
        h.run_cmd(alice, "Alice", "/duel top classic");
        let msgs = h.server.sent_messages();
        assert!(msgs.len() >= 2);
        for (_, msg) in msgs {
            assert_no_elo_or_matchmaking("help & empty top", &msg.to_plain_text());
        }

        // 5. Full match: live sidebar scoreboard (Countdown + Active), post-match summary,
        //    victory/defeat titles, `/duel stats`, and populated `/duel top`
        h.server.clear_recorded();
        h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
        h.run_cmd(bob, "Bob", "/duel queue classic 1v1");

        let (sb_title, sb_lines) = h
            .server
            .sidebar_scoreboard(alice)
            .expect("sidebar scoreboard during countdown");
        assert_no_elo_or_matchmaking("scoreboard countdown title", &sb_title);
        let mut saw_wins_line = false;
        for line in &sb_lines {
            assert_no_elo_or_matchmaking("scoreboard countdown line", line);
            if line.contains("Wins:") || line.contains("胜场：") {
                saw_wins_line = true;
            }
        }
        assert!(saw_wins_line, "scoreboard must show Wins/胜场 line: {sb_lines:?}");

        h.tick(20); // Active
        let (_, active_lines) = h
            .server
            .sidebar_scoreboard(alice)
            .expect("sidebar scoreboard during active");
        for line in &active_lines {
            assert_no_elo_or_matchmaking("scoreboard active line", line);
        }

        let mut death = PlayerDeathEvent {
            uuid: bob,
            killer: Some(alice),
            cause: DamageCause::Melee,
            death_message: None,
            keep_inventory: false,
        };
        h.manager.events().fire(&mut death);

        // Hidden internal ELO still persists even though players never see it!
        assert!(h.runtime.storage.elo_for(alice, DuelMode::Classic, 1000) > 1000);
        assert!(h.runtime.storage.elo_for(bob, DuelMode::Classic, 1000) < 1000);

        h.tick(20); // Finalize back to lobby
        h.run_cmd(alice, "Alice", "/duel stats");
        h.run_cmd(alice, "Alice", "/duel top classic");

        for (_, msg) in h.server.sent_messages() {
            assert_no_elo_or_matchmaking("match/stats/top chat", &msg.to_plain_text());
        }
        for t in h.server.sent_titles() {
            if let Some(title) = t.title {
                assert_no_elo_or_matchmaking("title", &title.to_plain_text());
            }
            if let Some(sub) = t.subtitle {
                assert_no_elo_or_matchmaking("subtitle", &sub.to_plain_text());
            }
        }

        // 6. Time-limit draw match titles & summary must also contain zero ELO/matchmaking text
        h.server.clear_recorded();
        h.run_cmd(alice, "Alice", "/duel queue nodebuff 1v1");
        h.run_cmd(bob, "Bob", "/duel queue nodebuff 1v1");
        h.tick(20 + 600 + 20);
        for (_, msg) in h.server.sent_messages() {
            assert_no_elo_or_matchmaking("draw summary chat", &msg.to_plain_text());
        }
        for t in h.server.sent_titles() {
            if let Some(title) = t.title {
                assert_no_elo_or_matchmaking("draw title", &title.to_plain_text());
            }
            if let Some(sub) = t.subtitle {
                assert_no_elo_or_matchmaking("draw subtitle", &sub.to_plain_text());
            }
        }
    }

    // 7. Verify `top_leaderboard` sorts strictly by wins desc, best_streak desc, losses asc,
    //    username asc — NOT by hidden ELO!
    let tmp = TempDir::new().unwrap();
    let storage = DuelsStorage::new(tmp.path().join("duels.json"));
    let high_elo_one_win = Uuid::new_v4();
    let more_wins_low_elo = Uuid::new_v4();
    let tie_high_streak = Uuid::new_v4();
    let tie_low_streak = Uuid::new_v4();
    let fodder = Uuid::new_v4();

    // `more_wins_low_elo` loses 5 times to `fodder` (hidden ELO drops well below 1000),
    // then wins 3 times (3W / 5L, hidden ELO still < 1000).
    for _ in 0..5 {
        storage.record_match(
            DuelMode::Classic,
            &[(fodder, "Fodder".to_string())],
            &[(more_wins_low_elo, "MoreWins".to_string())],
            32.0,
            1000,
            100,
        );
    }
    for _ in 0..3 {
        storage.record_match(
            DuelMode::Classic,
            &[(more_wins_low_elo, "MoreWins".to_string())],
            &[(fodder, "Fodder".to_string())],
            32.0,
            1000,
            100,
        );
    }

    // `high_elo_one_win` beats `fodder` once -> 1W / 0L, hidden ELO > 1000.
    storage.record_match(
        DuelMode::Classic,
        &[(high_elo_one_win, "HighElo".to_string())],
        &[(fodder, "Fodder".to_string())],
        32.0,
        1000,
        100,
    );

    // `tie_high_streak` gets 2W / 1L with best_streak = 2 (W, W, L).
    storage.record_match(
        DuelMode::Classic,
        &[(tie_high_streak, "ZetaStreak2".to_string())],
        &[(fodder, "Fodder".to_string())],
        32.0,
        1000,
        100,
    );
    storage.record_match(
        DuelMode::Classic,
        &[(tie_high_streak, "ZetaStreak2".to_string())],
        &[(fodder, "Fodder".to_string())],
        32.0,
        1000,
        100,
    );
    storage.record_match(
        DuelMode::Classic,
        &[(fodder, "Fodder".to_string())],
        &[(tie_high_streak, "ZetaStreak2".to_string())],
        32.0,
        1000,
        100,
    );

    // `tie_low_streak` gets 2W / 1L with best_streak = 1 (W, L, W).
    storage.record_match(
        DuelMode::Classic,
        &[(tie_low_streak, "AlphaStreak1".to_string())],
        &[(fodder, "Fodder".to_string())],
        32.0,
        1000,
        100,
    );
    storage.record_match(
        DuelMode::Classic,
        &[(fodder, "Fodder".to_string())],
        &[(tie_low_streak, "AlphaStreak1".to_string())],
        32.0,
        1000,
        100,
    );
    storage.record_match(
        DuelMode::Classic,
        &[(tie_low_streak, "AlphaStreak1".to_string())],
        &[(fodder, "Fodder".to_string())],
        32.0,
        1000,
        100,
    );

    assert!(
        storage.elo_for(more_wins_low_elo, DuelMode::Classic, 1000)
            < storage.elo_for(high_elo_one_win, DuelMode::Classic, 1000),
        "test setup: MoreWins must have lower hidden ELO than HighElo"
    );

    let top = storage.top_leaderboard(DuelMode::Classic, 10);
    let names: Vec<&str> = top.iter().map(|r| r.username.as_str()).collect();
    // Fodder has 7 wins, MoreWins has 3 wins, ZetaStreak2 has 2W (best_streak 2),
    // AlphaStreak1 has 2W (best_streak 1), HighElo has 1W.
    assert_eq!(
        names,
        vec!["Fodder", "MoreWins", "ZetaStreak2", "AlphaStreak1", "HighElo"],
        "leaderboard must sort by wins desc -> best_streak desc -> losses asc -> username asc"
    );
}

#[test]
fn nodebuff_pearl_passes_through_decorative_blocks_and_clears_wall_corner_ceiling_aabb() {
    use a05777mc_duels::pearl::{is_player_aabb_clear, PEARL_PLAYER_HALF_WIDTH, PEARL_PLAYER_HEIGHT};

    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue nodebuff 1v1");
    h.run_cmd(bob, "Bob", "/duel queue nodebuff 1v1");
    let world = h.runtime.player_match_world(alice).expect("match world");
    h.tick(100); // Active

    // Solid floor at y = 64 across the test area.
    for x in -10..=10 {
        for z in -18..=10 {
            h.server
                .set_block_in(&world, BlockPos::new(x, 64, z), BlockState::new(1, 0));
        }
    }

    // 1. Place non-solid decorative blocks (standing banner 176, wall banner 177, fire 51,
    //    torch 50, red flower 38, tallgrass 31) directly in front of Alice (z = -15..=-10),
    //    with a real solid stone wall behind them at z = -8.
    for (z, id) in [
        (-15, 176u16),
        (-14, 177),
        (-13, 51),
        (-12, 50),
        (-11, 38),
        (-10, 31),
    ] {
        for y in 65..=67 {
            h.server
                .set_block_in(&world, BlockPos::new(0, y, z), BlockState::new(id, 0));
        }
    }
    for y in 65..=70 {
        for x in -3..=3 {
            h.server
                .set_block_in(&world, BlockPos::new(x, y, -8), BlockState::new(1, 0));
        }
    }

    h.server.set_held_slot(alice, 1);
    let mut throw1 = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 16, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut throw1);
    h.tick(15);

    let loc1 = h.server.get_player(alice).unwrap().location;
    assert!(
        loc1.z > -10.0 && loc1.z <= -8.0 - PEARL_PLAYER_HALF_WIDTH,
        "pearl must pass through banners/fire/torches/flowers and land clear of z=-8 wall, got z={}",
        loc1.z
    );
    assert!(
        is_player_aabb_clear(&world, loc1.x, loc1.y, loc1.z, h.server.as_ref()),
        "wall landing must have 100% clear ±0.305 × 1.8 AABB: {loc1:?}"
    );

    // Wait out 16s pearl cooldown and heal Alice for the corner + low ceiling throw.
    h.tick(320);
    h.server.set_health(alice, 20.0, 20);

    // 2. Build an inside +X/+Z corner at x = 6, z = 6 with a 2-block-high ceiling at y = 67.
    for x in 1..=6 {
        for z in 1..=6 {
            h.server
                .set_block_in(&world, BlockPos::new(x, 67, z), BlockState::new(1, 0));
        }
    }
    for y in 65..=67 {
        for i in 1..=6 {
            h.server
                .set_block_in(&world, BlockPos::new(6, y, i), BlockState::new(1, 0));
            h.server
                .set_block_in(&world, BlockPos::new(i, y, 6), BlockState::new(1, 0));
        }
    }

    // Position Alice facing diagonally into the (+X, +Z) inside corner under the low ceiling.
    let _ = h.server.teleport_player(
        alice,
        Location::new(2.5, 65.0, 2.5, -45.0, 0.0, true),
    );
    let mut throw2 = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 15, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut throw2);
    h.tick(15);

    let loc2 = h.server.get_player(alice).unwrap().location;
    assert!(
        loc2.x <= 6.0 - PEARL_PLAYER_HALF_WIDTH && loc2.z <= 6.0 - PEARL_PLAYER_HALF_WIDTH,
        "corner pearl must clear both +X/+Z walls at 6.0 by >= 0.305, got ({}, {})",
        loc2.x,
        loc2.z
    );
    assert!(
        loc2.y >= 65.0 && loc2.y + PEARL_PLAYER_HEIGHT < 67.0,
        "corner pearl under y=67 ceiling must preserve full 1.8 headroom, got y={}",
        loc2.y
    );
    assert!(
        is_player_aabb_clear(&world, loc2.x, loc2.y, loc2.z, h.server.as_ref()),
        "corner+ceiling landing must have 100% clear ±0.305 × 1.8 AABB: {loc2:?}"
    );
}

// =========================================================================
// Stage 3 (`ST3-DUELS-7MODES-KIT-SPEC`) Integration Tests
// =========================================================================

struct MockSocialService {
    parties: RwLock<Vec<a05777mc_plugin::PartySnapshot>>,
}

impl MockSocialService {
    fn new() -> Self {
        Self {
            parties: RwLock::new(Vec::new()),
        }
    }

    fn set_party(&self, id: u64, leader: Uuid, members: Vec<Uuid>) {
        let mut guard = self.parties.write();
        guard.retain(|p| p.id != id);
        guard.push(a05777mc_plugin::PartySnapshot {
            id,
            leader,
            members,
        });
    }
}

impl a05777mc_plugin::SocialApi for MockSocialService {
    fn are_friends(&self, _a: Uuid, _b: Uuid) -> bool {
        false
    }
    fn friends_of(&self, _uuid: Uuid) -> Vec<Uuid> {
        Vec::new()
    }
    fn online_friends_count(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> usize {
        0
    }
    fn party_of(&self, uuid: Uuid) -> Option<a05777mc_plugin::PartySnapshot> {
        self.parties
            .read()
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

struct MockLobbyService {
    duels_lobby: RwLock<Option<String>>,
}

impl MockLobbyService {
    fn new(duels_lobby: Option<&str>) -> Self {
        Self {
            duels_lobby: RwLock::new(duels_lobby.map(str::to_string)),
        }
    }
}

impl a05777mc_plugin::LobbyApi for MockLobbyService {
    fn main_lobby_world(&self) -> String {
        "bw_lobby".to_string()
    }
    fn bedwars_lobby_world(&self) -> Option<String> {
        Some("bedwars_lobby".to_string())
    }
    fn duels_lobby_world(&self) -> Option<String> {
        self.duels_lobby.read().clone()
    }
    fn skywars_lobby_world(&self) -> Option<String> {
        Some("skywars_lobby".to_string())
    }
    fn is_lobby_world(&self, world: &str) -> bool {
        self.lobby_kind_of(world).is_some()
    }
    fn lobby_kind_of(&self, world: &str) -> Option<a05777mc_plugin::LobbyKind> {
        if world == "bw_lobby" {
            Some(a05777mc_plugin::LobbyKind::Main)
        } else if world == "bedwars_lobby" {
            Some(a05777mc_plugin::LobbyKind::BedWars)
        } else if self.duels_lobby.read().as_deref() == Some(world) {
            Some(a05777mc_plugin::LobbyKind::Duels)
        } else if world == "skywars_lobby" {
            Some(a05777mc_plugin::LobbyKind::SkyWars)
        } else {
            None
        }
    }
    fn send_to_lobby(
        &self,
        _server: &dyn ServerHandle,
        _uuid: Uuid,
        _kind: a05777mc_plugin::LobbyKind,
    ) -> bool {
        true
    }
}

type RecordedReplayStart = (
    a05777mc_plugin::ReplayMatchKind,
    String,
    String,
    String,
    String,
    Vec<a05777mc_plugin::ReplayParticipantSeed>,
);
type RecordedReplayEvent = (String, String, Option<Uuid>, Option<Uuid>, String);

#[derive(Default)]
struct MockReplayService {
    started: parking_lot::Mutex<Vec<RecordedReplayStart>>,
    blocks: parking_lot::Mutex<Vec<(String, BlockPos, BlockState, BlockState)>>,
    events: parking_lot::Mutex<Vec<RecordedReplayEvent>>,
    finished: parking_lot::Mutex<Vec<(String, String)>>,
    aborted: parking_lot::Mutex<Vec<String>>,
    browser_opened: parking_lot::Mutex<Vec<Uuid>>,
}

impl a05777mc_plugin::ReplayApi for MockReplayService {
    fn start_recording(
        &self,
        kind: a05777mc_plugin::ReplayMatchKind,
        mode: &str,
        arena_world: &str,
        template_dir: &str,
        map_name: &str,
        participants: Vec<a05777mc_plugin::ReplayParticipantSeed>,
    ) -> Option<String> {
        self.started.lock().push((
            kind,
            mode.to_string(),
            arena_world.to_string(),
            template_dir.to_string(),
            map_name.to_string(),
            participants,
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
        self.events.lock().push((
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
    fn is_watching_replay(&self, _uuid: Uuid) -> bool {
        false
    }
    fn open_replay_browser(&self, _server: &dyn ServerHandle, uuid: Uuid) -> bool {
        self.browser_opened.lock().push(uuid);
        true
    }
}

#[test]
fn all_seven_modes_parse_kits_and_backwards_compatible_stats_json() {
    use a05777mc_duels::{
        build_bow_kit, build_boxing_kit, build_builduhc_kit, build_combo_kit, build_op_kit,
        is_golden_head, POTION_STRENGTH_II,
    };

    // 1. All 7 modes & aliases parse cleanly (NO sumo!)
    for (alias, expected) in [
        ("classic", DuelMode::Classic),
        ("c", DuelMode::Classic),
        ("nodebuff", DuelMode::NoDebuff),
        ("ndb", DuelMode::NoDebuff),
        ("pot", DuelMode::NoDebuff),
        ("builduhc", DuelMode::BuildUHC),
        ("uhc", DuelMode::BuildUHC),
        ("build", DuelMode::BuildUHC),
        ("boxing", DuelMode::Boxing),
        ("box", DuelMode::Boxing),
        ("bow", DuelMode::Bow),
        ("archer", DuelMode::Bow),
        ("op", DuelMode::Op),
        ("gapple", DuelMode::Op),
        ("combo", DuelMode::Combo),
    ] {
        assert_eq!(DuelMode::parse(alias), Some(expected), "alias {alias}");
    }
    assert_eq!(DuelMode::parse("sumo"), None, "Sumo must NOT exist");
    assert_eq!(DuelMode::ALL.len(), 7);

    // 2. BuildUHC kit exact spec
    let uhc: HashMap<usize, ItemStack> = build_builduhc_kit(ServerLanguage::En).into_iter().collect();
    for (slot, id) in [
        (SLOT_HELMET, 310),
        (SLOT_CHESTPLATE, 311),
        (SLOT_LEGGINGS, 312),
        (SLOT_BOOTS, 313),
    ] {
        assert_eq!(uhc[&slot].item_id, id);
        assert_eq!(uhc[&slot].enchants(), vec![(0, 2), (34, 3)]);
    }
    assert_eq!(uhc[&HOTBAR_START].item_id, 276);
    assert_eq!(uhc[&HOTBAR_START].enchants(), vec![(16, 3), (34, 3)]);
    assert_eq!(uhc[&(HOTBAR_START + 1)].item_id, 346);
    assert_eq!(uhc[&(HOTBAR_START + 2)].enchants(), vec![(48, 2), (34, 3)]);
    assert_eq!((uhc[&(HOTBAR_START + 3)].item_id, uhc[&(HOTBAR_START + 3)].count), (322, 6));
    assert!(!is_golden_head(&uhc[&(HOTBAR_START + 3)]));
    assert_eq!((uhc[&(HOTBAR_START + 4)].item_id, uhc[&(HOTBAR_START + 4)].count), (322, 3));
    assert!(is_golden_head(&uhc[&(HOTBAR_START + 4)]));
    assert_eq!(uhc[&(HOTBAR_START + 5)].item_id, 326);
    assert_eq!(uhc[&(HOTBAR_START + 6)].item_id, 327);
    assert_eq!((uhc[&(HOTBAR_START + 7)].item_id, uhc[&(HOTBAR_START + 7)].count), (4, 64));
    assert_eq!((uhc[&(HOTBAR_START + 8)].item_id, uhc[&(HOTBAR_START + 8)].count), (5, 64));
    assert_eq!(uhc.values().filter(|i| i.item_id == 326).count(), 2);
    assert_eq!(uhc.values().filter(|i| i.item_id == 327).count(), 2);
    assert!(uhc.values().any(|i| i.item_id == 278 && i.enchants() == vec![(32, 3)]));
    assert!(uhc.values().any(|i| i.item_id == 279 && i.enchants() == vec![(32, 3)]));
    assert!(uhc.values().any(|i| i.item_id == 262 && i.count == 32));
    assert!(uhc.values().any(|i| i.item_id == 364 && i.count == 64));

    // 3. Boxing kit: no armor, Unbreaking III Diamond Sword
    let boxing: HashMap<usize, ItemStack> = build_boxing_kit().into_iter().collect();
    assert!(!boxing.contains_key(&SLOT_HELMET));
    assert!(!boxing.contains_key(&SLOT_CHESTPLATE));
    assert_eq!(boxing[&HOTBAR_START].item_id, 276);
    assert_eq!(boxing[&HOTBAR_START].enchants(), vec![(34, 3)]);

    // 4. Bow kit: Iron Prot I Unb III + Power III Punch I Flame I Infinity I Unb III Bow + 16 Steak + 1 Arrow
    let bow: HashMap<usize, ItemStack> = build_bow_kit().into_iter().collect();
    for (slot, id) in [
        (SLOT_HELMET, 306),
        (SLOT_CHESTPLATE, 307),
        (SLOT_LEGGINGS, 308),
        (SLOT_BOOTS, 309),
    ] {
        assert_eq!(bow[&slot].item_id, id);
        assert_eq!(bow[&slot].enchants(), vec![(0, 1), (34, 3)]);
    }
    assert_eq!(
        bow[&HOTBAR_START].enchants(),
        vec![(48, 3), (49, 1), (50, 1), (51, 1), (34, 3)]
    );
    assert_eq!((bow[&(HOTBAR_START + 1)].item_id, bow[&(HOTBAR_START + 1)].count), (364, 16));
    assert_eq!((bow[&(HOTBAR_START + 8)].item_id, bow[&(HOTBAR_START + 8)].count), (262, 1));

    // 5. OP kit: Prot IV Unb III + Sharp V FA II Unb III + 64 Enchanted Gapples + pots + 1 spare set
    let op: HashMap<usize, ItemStack> = build_op_kit().into_iter().collect();
    assert_eq!(op[&SLOT_HELMET].enchants(), vec![(0, 4), (34, 3)]);
    assert_eq!(op[&HOTBAR_START].enchants(), vec![(16, 5), (20, 2), (34, 3)]);
    assert_eq!((op[&(HOTBAR_START + 1)].item_id, op[&(HOTBAR_START + 1)].damage, op[&(HOTBAR_START + 1)].count), (322, 1, 64));
    assert_eq!(op[&(HOTBAR_START + 2)].damage, POTION_SWIFTNESS_II);
    assert_eq!(op[&(HOTBAR_START + 3)].damage, POTION_STRENGTH_II);
    assert_eq!(op[&(HOTBAR_START + 4)].damage, POTION_FIRE_RESISTANCE);
    assert_eq!(op.values().filter(|i| i.item_id == 310).count(), 2, "OP: equipped + 1 spare helmet");

    // 6. Combo kit: Prot IV Unb III + Sharp V Unb III + 64 Gapples + 16 Pearls + 2 spare armor sets
    let combo: HashMap<usize, ItemStack> = build_combo_kit().into_iter().collect();
    assert_eq!(combo[&HOTBAR_START].enchants(), vec![(16, 5), (34, 3)]);
    assert_eq!((combo[&(HOTBAR_START + 6)].item_id, combo[&(HOTBAR_START + 6)].count), (368, 16));
    assert_eq!(combo.values().filter(|i| i.item_id == 310).count(), 3, "Combo: equipped + 2 spare helmets");
    assert_eq!(combo.values().filter(|i| i.item_id == 311).count(), 3);
    assert_eq!(combo.values().filter(|i| i.item_id == 312).count(), 3);
    assert_eq!(combo.values().filter(|i| i.item_id == 313).count(), 3);

    // 7. Backwards-compatibility with legacy 2-mode `duels.json`!
    let tmp = TempDir::new().unwrap();
    let legacy_path = tmp.path().join("duels.json");
    let uid = Uuid::new_v4();
    let legacy_json = serde_json::json!({
        "version": 1,
        "players": {
            uid.to_string(): {
                "uuid": uid,
                "username": "LegacyFighter",
                "classic": { "elo": 1050, "wins": 5, "losses": 2, "streak": 2, "best_streak": 4 },
                "nodebuff": { "elo": 1100, "wins": 8, "losses": 1, "streak": 3, "best_streak": 5 }
            }
        }
    });
    std::fs::write(&legacy_path, serde_json::to_string_pretty(&legacy_json).unwrap()).unwrap();
    let storage = DuelsStorage::new(legacy_path);
    storage.load().expect("legacy 2-mode duels.json must deserialize seamlessly");
    let loaded = storage.get_or_default(uid, "LegacyFighter", 1000);
    assert_eq!(loaded.classic.wins, 5);
    assert_eq!(loaded.nodebuff.wins, 8);
    assert_eq!(loaded.builduhc.wins, 0);
    assert_eq!(loaded.boxing.wins, 0);
    assert_eq!(loaded.bow.wins, 0);
    assert_eq!(loaded.op.wins, 0);
    assert_eq!(loaded.combo.wins, 0);
    assert_eq!(loaded.total_wins(), 13);
}

#[test]
fn builduhc_golden_head_building_floor_protection_and_full_rollback() {
    use a05777mc_duels::{
        BLOCK_COBBLESTONE, BLOCK_LAVA_STILL, BLOCK_OBSIDIAN, BLOCK_WATER_STILL,
    };

    let mut cfg = DuelsConfig::default_for_language(ServerLanguage::En);
    cfg.countdown_secs = 1;
    cfg.ending_secs = 1;
    let mut h = TestHarness::with_config(cfg, ServerLanguage::En);

    let replay = Arc::new(MockReplayService::default());
    let replay_api: Arc<dyn a05777mc_plugin::ReplayApi> =
        Arc::clone(&replay) as Arc<dyn a05777mc_plugin::ReplayApi>;
    h.manager.services().register(replay_api);

    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue uhc 1v1");
    h.run_cmd(bob, "Bob", "/duel queue builduhc 1v1");
    let world = h.runtime.player_match_world(alice).expect("BuildUHC match started");

    // Seed permanent floor at y=64 and an arena pillar at (10, 66, 10)
    let floor_pos = BlockPos::new(0, 64, 0);
    let pillar_pos = BlockPos::new(10, 66, 10);
    h.server.set_block_in(&world, floor_pos, BlockState::new(1, 0));
    h.server.set_block_in(&world, pillar_pos, BlockState::new(98, 0));

    // Advance to Active -> hunger drain enabled + ReplayApi::start_recording called
    h.tick(20);
    assert!(h.server.hunger_drain_enabled(alice));
    assert!(h.server.hunger_drain_enabled(bob));
    assert_eq!(replay.started.lock().len(), 1);
    assert_eq!(replay.started.lock()[0].1, "BuildUHC");

    // 1. Golden Head instant right-click heal (slot 4 -> window slot 40, count 3 -> 2)
    h.server.set_held_slot(alice, 4);
    let ghead_item = h.server.get_player_slot(alice, HOTBAR_START + 4).unwrap();
    let mut use_ghead = PlayerInteractEvent {
        uuid: alice,
        item: Some(ghead_item),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut use_ghead);
    assert!(use_ghead.cancelled, "Golden Head right-click must cancel 32t eat for instant heal");
    assert_eq!(h.server.get_player_slot(alice, HOTBAR_START + 4).unwrap().count, 2);
    let effects = h.server.potion_effects(alice);
    assert_eq!(effects.get(&10), Some(&(2, 80)), "Regen III for 80t");
    assert_eq!(effects.get(&1), Some(&(1, 160)), "Speed II for 160t");
    assert_eq!(effects.get(&22), Some(&(0, 2400)), "Absorption I for 2400t");
    assert!(h.server.sounds().iter().any(|s| s.sound == "random.burp"));
    assert!(h.server.sounds().iter().any(|s| s.sound == "random.orb"));
    assert!(replay.events.lock().iter().any(|e| e.1 == "golden_head"));

    // Normal Golden Apple (slot 3) is NOT intercepted as instant heal
    h.server.set_held_slot(alice, 3);
    let gapple_item = h.server.get_player_slot(alice, HOTBAR_START + 3).unwrap();
    let mut use_gapple = PlayerInteractEvent {
        uuid: alice,
        item: Some(gapple_item),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut use_gapple);
    assert!(!use_gapple.cancelled, "normal Golden Apple must use vanilla eat");

    // 2. BuildUHC block/water/lava/obsidian placement inside bounds (y = 65..=82)
    let cobble_pos = BlockPos::new(2, 65, 2);
    let water_pos = BlockPos::new(3, 65, 2);
    let lava_pos = BlockPos::new(4, 82, 2); // top playable build layer!
    let obs_pos = BlockPos::new(5, 65, 2);
    for (pos, bid) in [
        (cobble_pos, BLOCK_COBBLESTONE),
        (water_pos, BLOCK_WATER_STILL),
        (lava_pos, BLOCK_LAVA_STILL),
        (obs_pos, BLOCK_OBSIDIAN),
    ] {
        let mut place = BlockPlaceEvent {
            uuid: alice,
            pos,
            placed_against: BlockPos::new(pos.x, pos.y - 1, pos.z),
            new_state: BlockState::new(bid, 0),
            cancelled: false,
        };
        h.manager.events().fire(&mut place);
        assert!(!place.cancelled, "BuildUHC must allow placing block {bid} at {pos:?}");
        h.server.set_block_in(&world, pos, BlockState::new(bid, 0));
    }

    // Above y=82 (y=83) and at floor y=64 MUST be rejected!
    for bad_pos in [BlockPos::new(0, 83, 0), BlockPos::new(0, 64, 0), BlockPos::new(22, 66, 0)] {
        let mut bad_place = BlockPlaceEvent {
            uuid: alice,
            pos: bad_pos,
            placed_against: BlockPos::new(bad_pos.x, bad_pos.y - 1, bad_pos.z),
            new_state: BlockState::new(BLOCK_COBBLESTONE, 0),
            cancelled: false,
        };
        h.manager.events().fire(&mut bad_place);
        assert!(bad_place.cancelled, "placement at {bad_pos:?} must be rejected");
    }

    // Breaking player-placed block is allowed; breaking arena floor or permanent pillar is BLOCKED!
    let mut break_placed = BlockBreakEvent {
        uuid: bob,
        pos: cobble_pos,
        previous_state: BlockState::new(BLOCK_COBBLESTONE, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut break_placed);
    assert!(!break_placed.cancelled, "breaking player-placed cobble must be allowed");

    let mut break_floor = BlockBreakEvent {
        uuid: bob,
        pos: floor_pos,
        previous_state: BlockState::new(1, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut break_floor);
    assert!(break_floor.cancelled, "permanent arena floor y=64 must NEVER be breakable");

    let mut break_pillar = BlockBreakEvent {
        uuid: bob,
        pos: pillar_pos,
        previous_state: BlockState::new(98, 0),
        cancelled: false,
    };
    h.manager.events().fire(&mut break_pillar);
    assert!(break_pillar.cancelled, "permanent arena pillar must NEVER be breakable");

    assert!(replay.blocks.lock().len() >= 5, "ReplayApi must record all block changes");

    // 3. End match -> 100% O(changes) rollback restores ALL modified cells & finishes replay!
    let mut death = PlayerDeathEvent {
        uuid: bob,
        killer: Some(alice),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut death);
    assert_eq!(replay.finished.lock().len(), 1);

    h.tick(20); // Finalize & rollback
    for pos in [cobble_pos, water_pos, lava_pos, obs_pos] {
        assert_eq!(
            h.server.get_block_in(&world, pos),
            BlockState::AIR,
            "BuildUHC cell {pos:?} must roll back cleanly to AIR"
        );
    }
    assert_eq!(h.server.get_block_in(&world, floor_pos), BlockState::new(1, 0));
    assert!(!h.server.hunger_drain_enabled(alice));
}

#[test]
fn boxing_zero_damage_melee_scoreboard_diff_and_100_hit_victory() {
    let mut cfg = DuelsConfig::default_for_language(ServerLanguage::En);
    cfg.countdown_secs = 1;
    cfg.ending_secs = 1;
    cfg.boxing_hits_to_win = 100;
    let mut h = TestHarness::with_config(cfg, ServerLanguage::En);

    let replay = Arc::new(MockReplayService::default());
    let replay_api: Arc<dyn a05777mc_plugin::ReplayApi> =
        Arc::clone(&replay) as Arc<dyn a05777mc_plugin::ReplayApi>;
    h.manager.services().register(replay_api);

    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue box 1v1");
    h.run_cmd(bob, "Bob", "/duel queue boxing 1v1");
    assert!(!h.server.player_zero_damage_melee(alice));

    h.tick(20); // Active
    assert!(h.server.player_zero_damage_melee(alice));
    assert!(h.server.player_zero_damage_melee(bob));
    assert_eq!(h.server.potion_effects(alice).get(&1), Some(&(1, 12000)));
    assert!(!h.server.hunger_drain_enabled(alice));

    // Bob lands 38 zero-damage melee hits, then Alice lands 42 zero-damage melee hits
    for _ in 0..38 {
        let mut ev = PlayerDamageEvent {
            uuid: alice,
            attacker: Some(bob),
            damage: 0.0,
            cause: DamageCause::Melee,
            cancelled: false,
        };
        h.manager.events().fire(&mut ev);
        assert!(!ev.cancelled);
    }
    for _ in 0..42 {
        let mut ev = PlayerDamageEvent {
            uuid: bob,
            attacker: Some(alice),
            damage: 0.0,
            cause: DamageCause::Melee,
            cancelled: false,
        };
        h.manager.events().fire(&mut ev);
        assert!(!ev.cancelled);
    }

    // Live scoreboard for Alice shows `Your Hits: 42 / 100`, `Opp Hits: 38 / 100 (+4)`, and `Combo: 42`!
    let (_, lines) = h.server.sidebar_scoreboard(alice).expect("boxing scoreboard");
    let joined = lines.join("\n");
    assert!(joined.contains("42 / 100"), "scoreboard missing your hits: {joined}");
    assert!(joined.contains("38 / 100 (+4)"), "scoreboard missing opp hits diff: {joined}");
    assert!(joined.contains("Combo:") && joined.contains("42"), "scoreboard missing combo: {joined}");
    assert_no_elo_or_matchmaking("boxing scoreboard", &joined);

    // Alice lands remaining 58 hits -> reaches 100 hits and wins immediately!
    for _ in 0..58 {
        let mut ev = PlayerDamageEvent {
            uuid: bob,
            attacker: Some(alice),
            damage: 0.0,
            cause: DamageCause::Melee,
            cancelled: false,
        };
        h.manager.events().fire(&mut ev);
    }

    // Zero-damage melee reset immediately on match conclusion, stats & replay recorded!
    assert!(!h.server.player_zero_damage_melee(alice));
    assert!(!h.server.player_zero_damage_melee(bob));
    assert_eq!(h.runtime.storage.get_or_default(alice, "Alice", 1000).boxing.wins, 1);
    assert_eq!(h.runtime.storage.get_or_default(bob, "Bob", 1000).boxing.losses, 1);
    assert!(replay.events.lock().iter().any(|e| e.1 == "boxing_win"));
    assert_eq!(replay.finished.lock().len(), 1);

    h.tick(20); // Finalize back to lobby
    assert_eq!(h.server.player_world(alice).as_deref(), Some("bw_lobby"));
    assert!(!h.server.player_zero_damage_melee(alice));
}

#[test]
fn bow_cancels_melee_and_broadcasts_arrow_hit_health() {
    let mut cfg = DuelsConfig::default_for_language(ServerLanguage::En);
    cfg.countdown_secs = 1;
    cfg.ending_secs = 1;
    let mut h = TestHarness::with_config(cfg, ServerLanguage::En);

    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue archer 1v1");
    h.run_cmd(bob, "Bob", "/duel queue bow 1v1");
    h.tick(20); // Active
    assert!(h.server.hunger_drain_enabled(alice));

    // Melee attacks MUST be cancelled in Bow mode!
    let mut melee = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 3.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    h.manager.events().fire(&mut melee);
    assert!(melee.cancelled, "melee must be cancelled in Bow duels");

    // Arrow hit (7.5 damage from 20.0 HP -> 12.5 ❤) is allowed & notifies shooter via chat + ActionBar!
    h.server.clear_recorded();
    h.server.damage_player(bob, 7.5, Some(alice), DamageCause::Projectile);
    assert!(
        h.server
            .sent_messages()
            .iter()
            .any(|(u, m)| *u == alice && m.to_plain_text().contains("12.5") && m.to_plain_text().contains('❤')),
        "shooter must receive HP indicator in chat"
    );
    assert!(
        h.server
            .sent_action_bars()
            .iter()
            .any(|(u, m)| *u == alice && m.to_plain_text().contains("12.5")),
        "shooter must receive HP indicator in ActionBar"
    );
}

#[test]
fn op_and_combo_combat_modifiers_and_combo_pearls_reset_on_exit() {
    let mut cfg = DuelsConfig::default_for_language(ServerLanguage::En);
    cfg.countdown_secs = 1;
    cfg.ending_secs = 1;
    let mut h = TestHarness::with_config(cfg, ServerLanguage::En);

    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

    // 1. OP mode: armor durability damage + hunger drain enabled on Active, reset on exit!
    h.run_cmd(alice, "Alice", "/duel queue op 1v1");
    h.run_cmd(bob, "Bob", "/duel queue gapple 1v1");
    assert!(!h.server.player_armor_durability_damage(alice));
    h.tick(20); // Active
    assert!(h.server.player_armor_durability_damage(alice));
    assert!(h.server.player_armor_durability_damage(bob));
    assert!(h.server.hunger_drain_enabled(alice));
    assert_eq!(h.server.player_max_no_damage_ticks(alice), 20);

    let mut death = PlayerDeathEvent {
        uuid: bob,
        killer: Some(alice),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut death);
    assert!(!h.server.player_armor_durability_damage(alice));
    assert!(!h.server.player_armor_durability_damage(bob));
    h.tick(20); // Return to lobby

    // 2. Combo mode: max_no_damage_ticks = 4, armor durability = true, hunger = true, pearls work!
    h.run_cmd(alice, "Alice", "/duel queue combo 1v1");
    h.run_cmd(bob, "Bob", "/duel queue combo 1v1");
    assert_eq!(h.server.player_max_no_damage_ticks(alice), 20);
    h.tick(20); // Active
    assert_eq!(h.server.player_max_no_damage_ticks(alice), 4);
    assert_eq!(h.server.player_max_no_damage_ticks(bob), 4);
    assert!(h.server.player_armor_durability_damage(alice));
    assert!(h.server.hunger_drain_enabled(alice));

    // Throw Ender Pearl from hotbar slot 6 in Combo mode -> 16s CD & pearl spawns!
    h.server.set_held_slot(alice, 6);
    let mut pearl_ev = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 16, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut pearl_ev);
    assert!(pearl_ev.cancelled);
    assert_eq!(h.server.get_player_slot(alice, HOTBAR_START + 6).unwrap().count, 15);
    assert_eq!(h.server.player_experience(alice), Some((1.0, 16, 0)));

    // Unmanaged world exit resets max_no_damage_ticks back to 20 and armor wear to false!
    assert!(h.server.transfer_player_world(
        alice,
        "bw_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    ));
    assert_eq!(h.server.player_max_no_damage_ticks(alice), 20);
    assert!(!h.server.player_armor_durability_damage(alice));
    assert!(!h.server.hunger_drain_enabled(alice));
    assert_eq!(h.server.player_max_no_damage_ticks(bob), 20);
    assert!(!h.server.player_armor_durability_damage(bob));
}

#[test]
fn kit_layout_editor_swap_save_reload_reset_antidupe_and_applied_in_duel() {
    use a05777mc_duels::{
        identity_layout, is_valid_layout_bijection, KitLayoutStorage, DUELS_KIT_EDITOR_WINDOW_ID,
        DUELS_KIT_PICKER_WINDOW_ID, KIT_EDITOR_SLOT_CANCEL, KIT_EDITOR_SLOT_RESET,
        KIT_EDITOR_SLOT_SAVE, SLOT_KIT_EDITOR,
    };

    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

    // 1. Open Mode Selector (60) -> click Anvil (slot 38) -> opens Kit Mode Picker (61)
    h.run_cmd(alice, "Alice", "/duel");
    let mut click_kit_btn = InventoryClickEvent {
        uuid: alice,
        window_id: DUELS_SELECTOR_WINDOW_ID,
        slot: SLOT_KIT_EDITOR as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.manager.events().fire(&mut click_kit_btn);
    assert!(click_kit_btn.cancelled);
    let picker = h.server.opened_guis().last().expect("kit picker opened").clone();
    assert_eq!(picker.window_id, DUELS_KIT_PICKER_WINDOW_ID);
    assert_eq!(picker.rows, 3);

    // 2. Click Classic (slot 10) in Picker (61) -> opens 54-slot Kit Editor (62)
    let mut pick_classic = InventoryClickEvent {
        uuid: alice,
        window_id: DUELS_KIT_PICKER_WINDOW_ID,
        slot: 10,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.manager.events().fire(&mut pick_classic);
    assert!(pick_classic.cancelled);
    let editor = h.server.opened_guis().last().expect("kit editor opened").clone();
    assert_eq!(editor.window_id, DUELS_KIT_EDITOR_WINDOW_ID);
    assert_eq!(editor.rows, 6);
    // Row 3 (slots 27..=35) maps to hotbar (36..=44): slot 27 = Iron Sword (267), slot 28 = Rod (346)
    assert!(editor.items.iter().any(|(s, it)| *s == 27 && it.item_id == 267));
    assert!(editor.items.iter().any(|(s, it)| *s == 28 && it.item_id == 346));
    // Row 4 (36..=39) shows read-only Iron Armor preview
    assert!(editor.items.iter().any(|(s, it)| *s == 36 && it.item_id == 306));

    // 3. Click-to-Swap: select slot 27 (sword), then click slot 28 (rod) -> swapped!
    for slot in [27i16, 28i16] {
        let mut click = InventoryClickEvent {
            uuid: alice,
            window_id: DUELS_KIT_EDITOR_WINDOW_ID,
            slot,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.manager.events().fire(&mut click);
        assert!(click.cancelled, "kit editor must cancel all clicks");
    }
    let upd = h.server.updated_guis().last().expect("update_chest_gui called").clone();
    assert_eq!(upd.window_id, DUELS_KIT_EDITOR_WINDOW_ID);
    assert!(upd.items.iter().any(|(s, it)| *s == 27 && it.item_id == 346), "rod moved to hotbar 0");
    assert!(upd.items.iter().any(|(s, it)| *s == 28 && it.item_id == 267), "sword moved to hotbar 1");

    // 4. Test Reset (slot 48) then re-swap sword (27) <-> slot 31 (hotbar 4, empty) and Save (49)!
    let mut reset_click = InventoryClickEvent {
        uuid: alice,
        window_id: DUELS_KIT_EDITOR_WINDOW_ID,
        slot: KIT_EDITOR_SLOT_RESET as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.manager.events().fire(&mut reset_click);
    let after_reset = h.server.updated_guis().last().unwrap().clone();
    assert!(after_reset.items.iter().any(|(s, it)| *s == 27 && it.item_id == 267));

    for slot in [27i16, 31i16, KIT_EDITOR_SLOT_SAVE as i16] {
        let mut click = InventoryClickEvent {
            uuid: alice,
            window_id: DUELS_KIT_EDITOR_WINDOW_ID,
            slot,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.manager.events().fire(&mut click);
        assert!(click.cancelled);
    }
    assert!(h.server.closed_windows().contains(&(alice, DUELS_KIT_EDITOR_WINDOW_ID)));

    // 5. Verify persisted on disk (`duels_kits.json`) & Cancel button (50) discards edits!
    let reloaded = KitLayoutStorage::new(h.runtime.kit_storage.path());
    reloaded.load().unwrap();
    let saved_perm = reloaded.get_layout(alice, DuelMode::Classic).expect("layout persisted");
    assert!(is_valid_layout_bijection(&saved_perm));
    assert_eq!(saved_perm[31], 27);
    assert_eq!(saved_perm[27], 31);

    h.run_cmd(alice, "Alice", "/duel kit classic");
    for slot in [28i16, 29i16, KIT_EDITOR_SLOT_CANCEL as i16] {
        let mut click = InventoryClickEvent {
            uuid: alice,
            window_id: DUELS_KIT_EDITOR_WINDOW_ID,
            slot,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.manager.events().fire(&mut click);
    }
    assert_eq!(
        h.runtime.kit_storage.get_layout(alice, DuelMode::Classic),
        Some(saved_perm),
        "Cancel must not overwrite saved layout"
    );

    // 6. Strict anti-dupe bijection check rejects duplicate/out-of-range permutations!
    let mut dup_perm = identity_layout();
    dup_perm[1] = dup_perm[0]; // duplicate 0!
    assert!(!is_valid_layout_bijection(&dup_perm));
    assert!(reloaded.set_layout(alice, DuelMode::Classic, dup_perm).is_err());

    // 7. Start Classic 1v1 -> Alice gets Sword in hotbar slot 4 (window slot 40) & empty slot 36!
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");
    assert!(h.server.get_player_slot(alice, HOTBAR_START).is_none());
    assert_eq!(h.server.get_player_slot(alice, HOTBAR_START + 4).unwrap().item_id, 267);
    assert_eq!(h.server.get_player_slot(bob, HOTBAR_START).unwrap().item_id, 267);
}

#[test]
fn enhanced_spectator_teleporter_gui_leave_bed_and_chat_isolation() {
    use a05777mc_duels::{
        DUELS_SPECTATOR_TP_WINDOW_ID, SPECTATOR_TOOL_COMPASS_SLOT, SPECTATOR_TOOL_LEAVE_BED_SLOT,
    };
    use a05777mc_plugin::PlayerChatEvent;

    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
    let spec1 = h.add_player("Spec1", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    let spec2 = h.add_player("Spec2", Location::new(3.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");
    h.tick(100); // Active

    // Move Bob to a distinct location so we can assert teleportation!
    let bob_loc = Location::new(7.5, 65.0, 9.5, 90.0, 0.0, true);
    let _ = h.server.teleport_player(bob, bob_loc);

    // Spec1 & Spec2 spectate Alice -> equipped with Compass (36) + Red Bed (44) + flight + invisible
    h.run_cmd(spec1, "Spec1", "/duel spectate Alice");
    h.run_cmd(spec2, "Spec2", "/duel spectate Alice");
    assert_eq!(h.server.get_player_slot(spec1, SPECTATOR_TOOL_COMPASS_SLOT).unwrap().item_id, 345);
    assert_eq!(h.server.get_player_slot(spec1, SPECTATOR_TOOL_LEAVE_BED_SLOT).unwrap().item_id, 355);
    assert_eq!(h.server.player_flight(spec1), (true, true));
    assert!(h.server.get_player(spec1).unwrap().invisible);

    // Right-click Compass -> opens Spectator Teleporter GUI (window_id = 63) listing Alice & Bob
    let mut use_compass = PlayerInteractEvent {
        uuid: spec1,
        item: Some(ItemStack::new(345, 1, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut use_compass);
    assert!(use_compass.cancelled);
    let tp_gui = h.server.opened_guis().last().expect("spectator TP GUI opened").clone();
    assert_eq!(tp_gui.window_id, DUELS_SPECTATOR_TP_WINDOW_ID);
    assert_eq!(tp_gui.items.len(), 2);

    // Click slot 1 (Bob) -> teleports Spec1 to Bob with 20t movement exemption!
    let mut click_bob = InventoryClickEvent {
        uuid: spec1,
        window_id: DUELS_SPECTATOR_TP_WINDOW_ID,
        slot: 1,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.manager.events().fire(&mut click_bob);
    assert!(click_bob.cancelled);
    let spec1_loc = h.server.get_player(spec1).unwrap().location;
    assert!((spec1_loc.x - bob_loc.x).abs() < 1e-6 && (spec1_loc.z - bob_loc.z).abs() < 1e-6);
    assert!(h
        .server
        .anticheat_movement_exemptions()
        .iter()
        .any(|(u, t)| *u == spec1 && *t == 20));

    // Spectator chat isolation: Spec1 chats -> ONLY Spec1 & Spec2 receive `[SPECTATOR]`, NEVER Alice/Bob!
    h.server.clear_recorded();
    let mut chat = PlayerChatEvent {
        uuid: spec1,
        username: "Spec1".to_string(),
        message: "nice combo!".to_string(),
        formatted: None,
        cancelled: false,
    };
    h.manager.events().fire(&mut chat);
    assert!(chat.cancelled, "spectator chat must be cancelled from global broadcast");
    let msgs = h.server.sent_messages();
    assert!(msgs.iter().any(|(u, m)| *u == spec1 && m.to_plain_text().contains("[SPECTATOR]")));
    assert!(msgs.iter().any(|(u, m)| *u == spec2 && m.to_plain_text().contains("nice combo!")));
    assert!(!msgs.iter().any(|(u, _)| *u == alice || *u == bob));

    // Right-click Red Bed (slot 44) -> leaves spectating cleanly back to lobby with flight/invis reset!
    h.server.set_held_slot(spec1, 8);
    let mut use_bed = PlayerInteractEvent {
        uuid: spec1,
        item: Some(ItemStack::new(355, 1, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    h.manager.events().fire(&mut use_bed);
    assert!(use_bed.cancelled);
    assert!(!h.runtime.is_spectating(spec1));
    assert_eq!(h.server.player_world(spec1).as_deref(), Some("bw_lobby"));
    assert_eq!(h.server.player_flight(spec1), (false, false));
    assert!(!h.server.get_player(spec1).unwrap().invisible);
}

#[test]
fn party_2v2_queue_pairing_duels_api_private_party_duel_sub_lobby_and_replay_abort() {
    use a05777mc_duels::SLOT_WATCH_REPLAYS;
    use a05777mc_plugin::{DuelsApi, LobbyApi, ReplayApi, SocialApi};

    let mut cfg = DuelsConfig::default_for_language(ServerLanguage::En);
    cfg.countdown_secs = 1;
    cfg.ending_secs = 1;
    let mut h = TestHarness::with_config(cfg, ServerLanguage::En);
    let _ = h.server.load_world("duels_lobby", h._tmp.path(), "empty");

    let social = Arc::new(MockSocialService::new());
    let social_api: Arc<dyn SocialApi> = Arc::clone(&social) as Arc<dyn SocialApi>;
    h.manager.services().register(social_api);

    let lobby = Arc::new(MockLobbyService::new(Some("duels_lobby")));
    let lobby_api: Arc<dyn LobbyApi> = Arc::clone(&lobby) as Arc<dyn LobbyApi>;
    h.manager.services().register(lobby_api);

    let replay = Arc::new(MockReplayService::default());
    let replay_api: Arc<dyn ReplayApi> = Arc::clone(&replay) as Arc<dyn ReplayApi>;
    h.manager.services().register(replay_api);

    let duels_api = h
        .manager
        .services()
        .get::<Arc<dyn DuelsApi>>()
        .expect("DuelsPlugin must register Arc<dyn DuelsApi> in ServiceRegistry");

    let p1 = h.add_player("P1", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let p2 = h.add_player("P2", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
    let s1 = h.add_player("S1", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    let s2 = h.add_player("S2", Location::new(3.5, 65.0, 0.5, 0.0, 0.0, true));

    // Form 2-member party (leader = P1, member = P2)
    social.set_party(1, p1, vec![p1, p2]);

    // Non-leader P2 cannot queue independently!
    h.run_cmd(p2, "P2", "/duel queue classic 2v2");
    assert!(!duels_api.is_in_duel_or_queue(p2));

    // Party leader cannot queue 1v1 with 2 players
    h.run_cmd(p1, "P1", "/duel queue classic 1v1");
    assert!(!duels_api.is_in_duel_or_queue(p1));

    // Solo S1 queues 2v2 first, then Party(P1, P2) queues 2v2 via DuelsApi::enqueue_mode_default!
    h.run_cmd(s1, "S1", "/duel queue classic 2v2");
    assert!(duels_api.enqueue_mode_default(
        h.server.as_ref(),
        h.manager.services().as_ref(),
        p1,
        "classic"
    ));
    assert!(duels_api.is_in_duel_or_queue(p1));
    assert!(duels_api.is_in_duel_or_queue(p2));
    assert_eq!(duels_api.mode_live_counts("classic"), (0, 3));

    // Moving S1 between `bw_lobby` and `duels_lobby` must NOT dequeue them!
    assert!(h.server.transfer_player_world(
        s1,
        "duels_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    ));
    assert!(duels_api.is_in_duel_or_queue(s1));

    // S2 queues 2v2 -> match launches with Party(P1, P2) GUARANTEED on the SAME team!
    h.run_cmd(s2, "S2", "/duel queue classic 2v2");
    assert!(duels_api.is_in_active_duel(p1));
    assert_eq!(duels_api.live_counts(), (4, 0));
    assert_eq!(duels_api.mode_live_counts("classic"), (4, 0));
    // Verify P1 and P2 share the exact same Z spawn (same DuelTeam!)
    let z_p1 = h.server.get_player(p1).unwrap().location.z;
    let z_p2 = h.server.get_player(p2).unwrap().location.z;
    let z_s1 = h.server.get_player(s1).unwrap().location.z;
    let z_s2 = h.server.get_player(s2).unwrap().location.z;
    assert_eq!(z_p1, z_p2, "2v2 party teammates MUST be placed on the exact same DuelTeam");
    assert_eq!(z_s1, z_s2, "solo pair must be on the opposing DuelTeam");
    assert_ne!(z_p1, z_s1);

    // Forfeit during Countdown (before Active) -> ReplayApi::abort_recording called + returns to `duels_lobby`!
    h.run_cmd(s1, "S1", "/duel leave");
    h.run_cmd(s2, "S2", "/duel leave");
    assert!(!replay.aborted.lock().is_empty(), "Countdown end must call abort_recording");
    assert_eq!(h.server.player_world(s1).as_deref(), Some("duels_lobby"));
    assert_eq!(h.server.player_world(s2).as_deref(), Some("duels_lobby"));
    h.tick(20); // Finalize -> P1 and P2 also return to `duels_lobby`!
    assert_eq!(h.server.player_world(p1).as_deref(), Some("duels_lobby"));
    assert_eq!(h.server.player_world(p2).as_deref(), Some("duels_lobby"));
    assert_eq!(duels_api.player_wins_and_streak(p1), (1, 1));

    // DuelsApi::start_party_duel launches a private match without distorting wins/losses!
    duels_api
        .start_party_duel(
            h.server.as_ref(),
            h.manager.services().as_ref(),
            p1,
            vec![p1],
            vec![p2],
            "combo",
        )
        .expect("start_party_duel must succeed");
    assert!(duels_api.player_match_world(p1).is_some());
    h.tick(20); // Active
    let mut death = PlayerDeathEvent {
        uuid: p2,
        killer: Some(p1),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut death);
    h.tick(20); // Finalize
    assert_eq!(
        duels_api.player_wins_and_streak(p1),
        (1, 1),
        "private party duel must not inflate public wins"
    );

    // Watch Replays button (slot 42) in Mode Selector calls ReplayApi::open_replay_browser!
    assert!(duels_api.open_mode_selector(h.server.as_ref(), p1));
    let mut click_replays = InventoryClickEvent {
        uuid: p1,
        window_id: DUELS_SELECTOR_WINDOW_ID,
        slot: SLOT_WATCH_REPLAYS as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.manager.events().fire(&mut click_replays);
    assert!(replay.browser_opened.lock().contains(&p1));

    // DuelsApi::open_kit_editor opens picker (None) or direct editor (Some)
    assert!(duels_api.open_kit_editor(h.server.as_ref(), p1, None));
    assert!(duels_api.open_kit_editor(h.server.as_ref(), p1, Some("builduhc")));
    assert!(!duels_api.open_kit_editor(h.server.as_ref(), p1, Some("sumo")));
}

#[test]
fn zero_elo_or_matchmaking_strings_across_all_7_modes_guis_editors_and_teleporter() {
    use a05777mc_duels::{
        DUELS_KIT_EDITOR_WINDOW_ID, DUELS_KIT_PICKER_WINDOW_ID, DUELS_SPECTATOR_TP_WINDOW_ID,
    };

    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let mut cfg = DuelsConfig::default_for_language(lang);
        cfg.countdown_secs = 1;
        cfg.ending_secs = 1;
        cfg.boxing_hits_to_win = 3;
        let mut h = TestHarness::with_config(cfg, lang);

        let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
        let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
        let spec = h.add_player("Spec", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));

        // Check Mode Selector GUI (60), Kit Picker (61), and Kit Editor (62) for every mode
        h.run_cmd(alice, "Alice", "/duel");
        h.run_cmd(alice, "Alice", "/duel kit");
        for mode in DuelMode::ALL {
            h.run_cmd(alice, "Alice", &format!("/duel kit {}", mode.key()));
        }
        for gui in h.server.opened_guis() {
            assert!(matches!(
                gui.window_id,
                DUELS_SELECTOR_WINDOW_ID
                    | DUELS_KIT_PICKER_WINDOW_ID
                    | DUELS_KIT_EDITOR_WINDOW_ID
                    | DUELS_SPECTATOR_TP_WINDOW_ID
            ));
            assert_no_elo_or_matchmaking("gui title", &gui.title.to_plain_text());
            for (slot, item) in &gui.items {
                if let Some(name) = item.display_name() {
                    assert_no_elo_or_matchmaking(&format!("gui {} slot {slot} name", gui.window_id), &name);
                }
                for lore in item.lore() {
                    assert_no_elo_or_matchmaking(&format!("gui {} slot {slot} lore", gui.window_id), &lore);
                }
            }
        }

        // Play all 7 modes to completion + spectate & inspect all scoreboards/titles/chat/stats/top!
        for mode in DuelMode::ALL {
            h.server.clear_recorded();
            h.run_cmd(alice, "Alice", &format!("/duel queue {} 1v1", mode.key()));
            h.run_cmd(bob, "Bob", &format!("/duel queue {} 1v1", mode.key()));
            h.run_cmd(spec, "Spec", "/duel spectate Alice");
            h.runtime.open_spectator_teleporter(h.server.as_ref(), spec);
            h.tick(20); // Active

            if mode == DuelMode::Boxing {
                for _ in 0..3 {
                    let mut hit = PlayerDamageEvent {
                        uuid: bob,
                        attacker: Some(alice),
                        damage: 0.0,
                        cause: DamageCause::Melee,
                        cancelled: false,
                    };
                    h.manager.events().fire(&mut hit);
                }
            } else {
                let mut death = PlayerDeathEvent {
                    uuid: bob,
                    killer: Some(alice),
                    cause: DamageCause::Melee,
                    death_message: None,
                    keep_inventory: false,
                };
                h.manager.events().fire(&mut death);
            }

            if let Some((title, lines)) = h.server.sidebar_scoreboard(alice) {
                assert_no_elo_or_matchmaking(&format!("{mode:?} sb title"), &title);
                for line in lines {
                    assert_no_elo_or_matchmaking(&format!("{mode:?} sb line"), &line);
                }
            }
            h.tick(20); // Finalize

            h.run_cmd(alice, "Alice", "/duel stats");
            h.run_cmd(alice, "Alice", &format!("/duel top {}", mode.key()));
            h.run_cmd(alice, "Alice", "/duel help");

            for (_, msg) in h.server.sent_messages() {
                assert_no_elo_or_matchmaking(&format!("{mode:?} chat"), &msg.to_plain_text());
            }
            for (_, bar) in h.server.sent_action_bars() {
                assert_no_elo_or_matchmaking(&format!("{mode:?} actionbar"), &bar.to_plain_text());
            }
            for t in h.server.sent_titles() {
                if let Some(title) = t.title {
                    assert_no_elo_or_matchmaking(&format!("{mode:?} title"), &title.to_plain_text());
                }
                if let Some(sub) = t.subtitle {
                    assert_no_elo_or_matchmaking(&format!("{mode:?} subtitle"), &sub.to_plain_text());
                }
            }
            for gui in h.server.opened_guis() {
                assert_no_elo_or_matchmaking(&format!("{mode:?} spec gui title"), &gui.title.to_plain_text());
                for (_, item) in &gui.items {
                    if let Some(name) = item.display_name() {
                        assert_no_elo_or_matchmaking(&format!("{mode:?} spec gui name"), &name);
                    }
                    for lore in item.lore() {
                        assert_no_elo_or_matchmaking(&format!("{mode:?} spec gui lore"), &lore);
                    }
                }
            }
        }
    }
}

#[test]
fn harden_p0_3_p1_5_adventure_spectator_hiding_full_protections_and_window0_lock() {
    use a05777mc_duels::{SPECTATOR_TOOL_COMPASS_SLOT, SPECTATOR_TOOL_LEAVE_BED_SLOT};
    use a05777mc_plugin::PlayerPickupItemEvent;

    let mut h = TestHarness::new(ServerLanguage::En);
    let p1 = h.add_player("P1", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let p2 = h.add_player("P2", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
    let p3 = h.add_player("P3", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    let p4 = h.add_player("P4", Location::new(3.5, 65.0, 0.5, 0.0, 0.0, true));
    let spec = h.add_player("Spec", Location::new(4.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(p1, "P1", "/duel queue builduhc 2v2");
    h.run_cmd(p2, "P2", "/duel queue builduhc 2v2");
    h.run_cmd(p3, "P3", "/duel queue builduhc 2v2");
    h.run_cmd(p4, "P4", "/duel queue builduhc 2v2");
    h.tick(100); // Active

    // 1. External spectator enters Adventure + flight + invisible + hidden from all 4 alive fighters
    h.run_cmd(spec, "Spec", "/duel spectate P1");
    assert_eq!(h.server.get_player(spec).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(h.server.player_flight(spec), (true, true));
    assert!(h.server.get_player(spec).unwrap().invisible);
    for fighter in [p1, p2, p3, p4] {
        assert!(h.server.is_player_hidden(fighter, spec));
    }
    assert_eq!(
        h.server.get_player_slot(spec, SPECTATOR_TOOL_COMPASS_SLOT).unwrap().item_id,
        345
    );
    assert_eq!(
        h.server.get_player_slot(spec, SPECTATOR_TOOL_LEAVE_BED_SLOT).unwrap().item_id,
        355
    );

    // 2. Eliminated 2v2 teammate (P3) enters Adventure + flight + invisible + hidden from alive P1/P2/P4
    let mut d3 = PlayerDeathEvent {
        uuid: p3,
        killer: Some(p1),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut d3);
    assert_eq!(h.server.get_player(p3).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(h.server.player_flight(p3), (true, true));
    assert!(h.server.get_player(p3).unwrap().invisible);
    for alive in [p1, p2, p4] {
        assert!(h.server.is_player_hidden(alive, p3));
    }
    // P3 is no longer an alive fighter, so Spec is un-hidden for P3 while staying hidden for P1/P2/P4
    assert!(!h.server.is_player_hidden(p3, spec));
    assert!(h.server.is_player_hidden(p1, spec));

    // 3. Full protection matrix for BOTH external spectator (`spec`) AND eliminated teammate (`p3`)!
    for spectator in [spec, p3] {
        let mut brk = BlockBreakEvent {
            uuid: spectator,
            pos: BlockPos::new(0, 65, 0),
            previous_state: BlockState::new(4, 0),
            cancelled: false,
        };
        h.manager.events().fire(&mut brk);
        assert!(brk.cancelled, "BlockBreak must be cancelled for Duels spectator");

        let mut plc = BlockPlaceEvent {
            uuid: spectator,
            pos: BlockPos::new(0, 66, 0),
            placed_against: BlockPos::new(0, 65, 0),
            new_state: BlockState::new(4, 0),
            cancelled: false,
        };
        h.manager.events().fire(&mut plc);
        assert!(plc.cancelled, "BlockPlace must be cancelled for Duels spectator");

        let mut dmg_as_attacker = PlayerDamageEvent {
            uuid: p1,
            attacker: Some(spectator),
            damage: 5.0,
            cause: DamageCause::Melee,
            cancelled: false,
        };
        h.manager.events().fire(&mut dmg_as_attacker);
        assert!(dmg_as_attacker.cancelled, "PlayerDamage (attacker) must be cancelled");

        let mut dmg_as_victim = PlayerDamageEvent {
            uuid: spectator,
            attacker: Some(p1),
            damage: 5.0,
            cause: DamageCause::Melee,
            cancelled: false,
        };
        h.manager.events().fire(&mut dmg_as_victim);
        assert!(dmg_as_victim.cancelled, "PlayerDamage (victim) must be cancelled");

        let mut pickup = PlayerPickupItemEvent {
            uuid: spectator,
            entity_id: EntityId(900),
            item: ItemStack::new(262, 1, 0),
            cancelled: false,
        };
        h.manager.events().fire(&mut pickup);
        assert!(pickup.cancelled, "PlayerPickupItem must be cancelled for Duels spectator");

        let mut drop = PlayerDropItemEvent {
            uuid: spectator,
            slot: 36,
            item: ItemStack::new(345, 1, 0),
            cancelled: false,
        };
        h.manager.events().fire(&mut drop);
        assert!(drop.cancelled, "PlayerDropItem must be cancelled for Duels spectator");

        let mut interact_ent = PlayerInteractEntityEvent {
            uuid: spectator,
            target_entity_id: EntityId(1),
            npc_id: None,
            is_attack: false,
            cancelled: false,
        };
        h.manager.events().fire(&mut interact_ent);
        assert!(
            interact_ent.cancelled,
            "PlayerInteractEntity must be cancelled for Duels spectator"
        );

        // P1-5: InventoryClick on window_id == 0 MUST be cancelled so Compass/Bed stay locked!
        let mut click_inv = InventoryClickEvent {
            uuid: spectator,
            window_id: 0,
            slot: 36,
            button: 0,
            mode: 1,
            clicked_item: Some(ItemStack::new(345, 1, 0)),
            cancelled: false,
        };
        h.manager.events().fire(&mut click_inv);
        assert!(
            click_inv.cancelled,
            "InventoryClick(window_id=0) must be cancelled for Duels spectator"
        );

        // External GUIs (e.g., Friends=70, Report=80) must NOT be cancelled by Duels
        let mut click_ext = InventoryClickEvent {
            uuid: spectator,
            window_id: 70,
            slot: 10,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.manager.events().fire(&mut click_ext);
        assert!(!click_ext.cancelled, "external plugin GUI click must pass through Duels");
    }

    // Alive fighter P1 can still click window_id == 0 freely!
    let mut fighter_click = InventoryClickEvent {
        uuid: p1,
        window_id: 0,
        slot: 36,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.manager.events().fire(&mut fighter_click);
    assert!(!fighter_click.cancelled, "alive fighter window_id=0 click must be allowed");

    // 4. Match conclusion + finalization restores visibility, flight, and invisibility for everyone!
    let mut d4 = PlayerDeathEvent {
        uuid: p4,
        killer: Some(p2),
        cause: DamageCause::Melee,
        death_message: None,
        keep_inventory: false,
    };
    h.manager.events().fire(&mut d4);
    h.tick(80);

    for u in [spec, p3] {
        assert_eq!(h.server.player_flight(u), (false, false));
        assert!(!h.server.get_player(u).unwrap().invisible);
        for fighter in [p1, p2, p4] {
            assert!(!h.server.is_player_hidden(fighter, u));
        }
    }
}

#[test]
fn harden_p0_4_replay_watching_blocks_all_duels_queues_challenges_spectate_and_guis() {
    use a05777mc_plugin::{
        PartySnapshot, ReplayApi, ReplayMatchKind, ReplayParticipantSeed, SocialApi,
    };

    struct MockReplay {
        watching: RwLock<HashSet<Uuid>>,
    }
    impl ReplayApi for MockReplay {
        fn start_recording(&self, _: ReplayMatchKind, _: &str, _: &str, _: &str, _: &str, _: Vec<ReplayParticipantSeed>) -> Option<String> {
            None
        }
        fn record_block_change(&self, _: &str, _: BlockPos, _: BlockState, _: BlockState) {}
        fn record_custom_event(&self, _: &str, _: &str, _: Option<Uuid>, _: Option<Uuid>, _: &str) {}
        fn finish_recording(&self, _: &str, _: &str) -> Option<String> {
            None
        }
        fn abort_recording(&self, _: &str) {}
        fn lock_replay(&self, _: &str, _: &str) -> bool {
            false
        }
        fn active_replay_for_player(&self, _: Uuid) -> Option<String> {
            None
        }
        fn latest_replay_for_player(&self, _: Uuid) -> Option<String> {
            None
        }
        fn is_watching_replay(&self, uuid: Uuid) -> bool {
            self.watching.read().contains(&uuid)
        }
    }

    struct MockParty {
        leader: Uuid,
        members: Vec<Uuid>,
    }
    impl SocialApi for MockParty {
        fn are_friends(&self, _: Uuid, _: Uuid) -> bool {
            false
        }
        fn friends_of(&self, _: Uuid) -> Vec<Uuid> {
            Vec::new()
        }
        fn online_friends_count(&self, _: &dyn ServerHandle, _: Uuid) -> usize {
            0
        }
        fn party_of(&self, uuid: Uuid) -> Option<PartySnapshot> {
            self.members.contains(&uuid).then(|| PartySnapshot {
                id: 99,
                leader: self.leader,
                members: self.members.clone(),
            })
        }
        fn party_leader(&self, uuid: Uuid) -> Option<Uuid> {
            self.members.contains(&uuid).then_some(self.leader)
        }
        fn party_members_or_self(&self, uuid: Uuid) -> Vec<Uuid> {
            if self.members.contains(&uuid) {
                self.members.clone()
            } else {
                vec![uuid]
            }
        }
    }

    let mut h = TestHarness::new(ServerLanguage::En);
    let replay = Arc::new(MockReplay {
        watching: RwLock::new(HashSet::new()),
    });
    h.manager
        .services()
        .register(Arc::clone(&replay) as Arc<dyn ReplayApi>);

    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
    let carol = h.add_player("Carol", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    let dave = h.add_player("Dave", Location::new(3.5, 65.0, 0.5, 0.0, 0.0, true));

    // Active duel between Carol and Dave so we can test `/duel spectate Carol`
    h.run_cmd(carol, "Carol", "/duel queue classic 1v1");
    h.run_cmd(dave, "Dave", "/duel queue classic 1v1");

    // 1. Alice sends a challenge to Bob before Bob starts watching a replay, then Bob starts replay
    h.run_cmd(alice, "Alice", "/duel Bob classic");
    replay.watching.write().insert(bob);
    h.run_cmd(bob, "Bob", "/duel accept Alice");
    assert!(h.runtime.player_match_world(bob).is_none(), "replay watcher cannot accept challenge");

    // 2. While watching replay, Bob is blocked from enqueue, send_challenge, spectate, selector GUI, kit GUI, and party duel
    assert!(!h.runtime.enqueue_player(
        h.server.as_ref(),
        h.manager.services().as_ref(),
        bob,
        QueueKey::new(DuelMode::Classic, TeamSize::OneVOne),
    ));
    assert!(!h.runtime.open_selector_gui(h.server.as_ref(), bob));
    assert!(!h.runtime.open_kit_picker_gui(h.server.as_ref(), bob));
    assert!(h
        .runtime
        .start_private_party_duel(
            h.server.as_ref(),
            h.manager.services().as_ref(),
            alice,
            vec![alice],
            vec![bob],
            "classic",
        )
        .is_err());

    h.server.clear_recorded();
    h.run_cmd(bob, "Bob", "/duel Alice classic");
    h.run_cmd(bob, "Bob", "/duel spectate Carol");
    assert!(!h.runtime.is_spectating(bob));

    // Alice cannot challenge Bob while Bob is watching a replay
    h.run_cmd(alice, "Alice", "/duel Bob classic");
    // And if Alice's 2v2 party includes replay-watching Bob, party enqueue MUST fail!
    h.manager.services().register(Arc::new(MockParty {
        leader: alice,
        members: vec![alice, bob],
    }) as Arc<dyn SocialApi>);
    assert!(!h.runtime.enqueue_player(
        h.server.as_ref(),
        h.manager.services().as_ref(),
        alice,
        QueueKey::new(DuelMode::Classic, TeamSize::TwoVTwo),
    ));
    assert!(h.runtime.player_queue(alice).is_none());

    // 3. Challenger Alice starts watching replay -> Bob (now out of replay) cannot accept stale challenge
    replay.watching.write().remove(&bob);
    h.run_cmd(alice, "Alice", "/duel Bob classic");
    replay.watching.write().insert(alice);
    h.run_cmd(bob, "Bob", "/duel accept Alice");
    assert!(h.runtime.player_match_world(bob).is_none());
}

#[test]
fn harden_p0_5_unmanaged_world_change_low_cleanup_before_high_lobby_unhides_and_resets() {
    let mut h = TestHarness::new(ServerLanguage::En);
    // Simulate LobbyPlugin's High-priority listener on arrival in `bw_lobby`
    {
        let srv = Arc::clone(&h.server);
        h.manager.events().register::<PlayerWorldChangeEvent, _>(
            "sim-lobby-high",
            EventPriority::High,
            move |ev| {
                if ev.to_world == "bw_lobby" {
                    srv.set_player_slot(ev.uuid, 36, Some(ItemStack::new(345, 1, 0)));
                    srv.set_sidebar_scoreboard(ev.uuid, "MAIN HUB", &["online".to_string()]);
                }
            },
        );
    }

    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
    let spec = h.add_player("Spec", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");
    h.run_cmd(spec, "Spec", "/duel spectate Alice");
    assert!(h.server.is_player_hidden(alice, spec));
    assert!(h.server.is_player_hidden(bob, spec));
    assert_eq!(h.server.player_flight(spec), (true, true));
    assert!(h.server.get_player(spec).unwrap().invisible);

    // Unmanaged external transfer to `bw_lobby` -> Duels runs at Low (unhides + clears flight/invis/inv/sb),
    // then High-priority Lobby equips Compass (345) & MAIN HUB scoreboard cleanly!
    h.server.transfer_player_world(
        spec,
        "bw_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    );
    assert!(!h.runtime.is_spectating(spec));
    assert!(!h.server.is_player_hidden(alice, spec));
    assert!(!h.server.is_player_hidden(bob, spec));
    assert_eq!(h.server.player_flight(spec), (false, false));
    assert!(!h.server.get_player(spec).unwrap().invisible);
    assert_eq!(h.server.get_player_slot(spec, 36).unwrap().item_id, 345);
    assert_eq!(
        h.server.sidebar_scoreboard(spec).map(|(t, _)| t).as_deref(),
        Some("MAIN HUB")
    );
}

#[test]
fn harden_p2_5_spectator_chat_strips_legacy_formatting_codes() {
    use a05777mc_plugin::PlayerChatEvent;

    let mut h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
    let spec1 = h.add_player("Spec1", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    let spec2 = h.add_player("Spec2", Location::new(3.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");
    h.run_cmd(spec1, "Spec1", "/duel spectate Alice");
    h.run_cmd(spec2, "Spec2", "/duel spectate Alice");

    h.server.clear_recorded();
    let mut chat = PlayerChatEvent {
        uuid: spec1,
        username: "Spec1".to_string(),
        message: "§4§lFAKE §kADMIN".to_string(),
        formatted: None,
        cancelled: false,
    };
    h.manager.events().fire(&mut chat);
    assert!(chat.cancelled);

    let (_, delivered) = h
        .server
        .sent_messages()
        .into_iter()
        .find(|(u, _)| *u == spec2)
        .expect("Spec2 must receive spectator chat");
    let plain = delivered.to_plain_text();
    assert!(plain.contains("[SPECTATOR]"));
    assert!(!plain.contains('§'), "spectator chat must strip all § codes: {plain:?}");
    let json = serde_json::to_string(&delivered).unwrap();
    assert!(
        !json.contains("dark_red") && !json.contains("\"bold\":true") && !json.contains("\"obfuscated\":true"),
        "player-supplied § codes must never inject colors/bold/obfuscation: {json}"
    );
}

#[test]
fn harden_fix4_duels_spectator_auth_lock_gui_cleanup_i18n_party_and_2v2_counts() {
    use a05777mc_duels::command::DuelCommand;
    use a05777mc_duels::kit_editor::DUELS_KIT_EDITOR_WINDOW_ID;
    use a05777mc_duels::spectator::DUELS_SPECTATOR_TP_WINDOW_ID;
    use a05777mc_plugin::{
        AuthApi, CommandHandler, InventoryClickEvent, PartySnapshot, PlayerCommandPreprocessEvent,
        PlayerQuitEvent, ReplayApi, ReplayMatchKind, ReplayParticipantSeed, SocialApi,
    };
    use a05777mc_types::BlockState;
    use std::collections::HashSet;
    use std::path::Path;

    struct MockAuth(parking_lot::RwLock<HashSet<Uuid>>);
    impl AuthApi for MockAuth {
        fn is_authenticated(&self, u: Uuid) -> bool {
            !self.0.read().contains(&u)
        }
        fn is_locked(&self, u: Uuid) -> bool {
            self.0.read().contains(&u)
        }
        fn is_registered(&self, _: &str) -> bool {
            true
        }
    }

    struct MockReplay(parking_lot::RwLock<HashSet<Uuid>>);
    impl ReplayApi for MockReplay {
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
        fn record_custom_event(&self, _: &str, _: &str, _: Option<Uuid>, _: Option<Uuid>, _: &str) {}
        fn finish_recording(&self, _: &str, _: &str) -> Option<String> {
            None
        }
        fn abort_recording(&self, _: &str) {}
        fn lock_replay(&self, _: &str, _: &str) -> bool {
            false
        }
        fn active_replay_for_player(&self, _: Uuid) -> Option<String> {
            None
        }
        fn latest_replay_for_player(&self, _: Uuid) -> Option<String> {
            None
        }
        fn is_watching_replay(&self, u: Uuid) -> bool {
            self.0.read().contains(&u)
        }
    }

    struct DynamicParty {
        leader: Uuid,
        members: Vec<Uuid>,
    }
    impl SocialApi for DynamicParty {
        fn are_friends(&self, _: Uuid, _: Uuid) -> bool {
            false
        }
        fn friends_of(&self, _: Uuid) -> Vec<Uuid> {
            Vec::new()
        }
        fn online_friends_count(&self, _: &dyn ServerHandle, _: Uuid) -> usize {
            0
        }
        fn party_of(&self, uuid: Uuid) -> Option<PartySnapshot> {
            self.members.contains(&uuid).then(|| PartySnapshot {
                id: 901,
                leader: self.leader,
                members: self.members.clone(),
            })
        }
        fn party_leader(&self, uuid: Uuid) -> Option<Uuid> {
            self.members.contains(&uuid).then_some(self.leader)
        }
        fn party_members_or_self(&self, uuid: Uuid) -> Vec<Uuid> {
            if self.members.contains(&uuid) {
                self.members.clone()
            } else {
                vec![uuid]
            }
        }
    }

    // 1. Bilingual CommandSpec description + localized start_private_party_duel errors (zero banned words!)
    let banned = ["elo", "matchmaking", "mmr", "ranked", "匹配", "段位", "排位"];
    let mut h_zh = TestHarness::new(ServerLanguage::Zh);
    let zh_desc = DuelCommand {
        runtime: Arc::clone(&h_zh.runtime),
    }
    .spec()
    .description;
    assert!(zh_desc.contains("决斗"), "Zh /help description must be localized: {zh_desc}");
    let p_zh = h_zh.add_player("ZhP", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let zh_err = h_zh
        .runtime
        .start_private_party_duel(
            h_zh.server.as_ref(),
            h_zh.manager.services().as_ref(),
            p_zh,
            vec![p_zh],
            vec![],
            "classic",
        )
        .unwrap_err();
    assert!(zh_err.contains("至少需要"), "Zh party duel error must be localized: {zh_err}");
    for text in [&zh_desc, &zh_err] {
        let lower = text.to_ascii_lowercase();
        for b in banned {
            assert!(!lower.contains(b), "leaked banned term '{b}' in '{text}'");
        }
    }

    // 2. 2v2 selector GUI uses count == 1 on unstackable diamond_sword (Boxing) and diamond_chestplate (OP)
    h_zh.server.clear_recorded();
    assert!(h_zh.runtime.open_selector_gui(h_zh.server.as_ref(), p_zh));
    let opened = h_zh.server.opened_guis();
    let sel_gui = opened
        .iter()
        .find(|g| g.window_id == DUELS_SELECTOR_WINDOW_ID)
        .expect("selector GUI must open");
    for &(slot, ref stack) in &sel_gui.items {
        if matches!(stack.item_id, 276 | 311) {
            assert_eq!(
                stack.count, 1,
                "unstackable item {} at slot {slot} must have count == 1",
                stack.item_id
            );
        }
    }

    // 3. External Duel spectator cannot `/logout` or `/unregister`, AND `on_spectator_tp_click`
    //    respects `ev.cancelled` and `is_auth_locked`, AND `/duel spectate` + world change clear stale GUIs!
    let mut h = TestHarness::new(ServerLanguage::En);
    let en_desc = DuelCommand {
        runtime: Arc::clone(&h.runtime),
    }
    .spec()
    .description;
    assert!(en_desc.contains("Duels"), "En /help description must be English: {en_desc}");

    let auth = Arc::new(MockAuth(parking_lot::RwLock::new(HashSet::new())));
    let replay = Arc::new(MockReplay(parking_lot::RwLock::new(HashSet::new())));
    h.manager
        .services()
        .register(Arc::clone(&auth) as Arc<dyn AuthApi>);
    h.manager
        .services()
        .register(Arc::clone(&replay) as Arc<dyn ReplayApi>);
    h.server
        .load_world("other_world", Path::new("maps/other_world"), "flat")
        .unwrap();

    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
    let spec = h.add_player("Spec", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");

    // Open selector GUI on Spec, then run `/duel spectate Alice` -> clears stale open_selectors!
    assert!(h.runtime.open_selector_gui(h.server.as_ref(), spec));
    assert!(h.runtime.open_selectors.read().contains(&spec));
    h.run_cmd(spec, "Spec", "/duel spectate Alice");
    assert!(h.runtime.is_spectating(spec));
    assert!(
        !h.runtime.open_selectors.read().contains(&spec),
        "/duel spectate must clear stale open GUI sessions"
    );

    // Spectator blocked from `/logout` and `/unregister`
    for cmd in ["/logout", "/unregister password123"] {
        let mut pre = PlayerCommandPreprocessEvent {
            uuid: spec,
            username: "Spec".to_string(),
            command_line: cmd.to_string(),
            cancelled: false,
        };
        h.manager.events().fire(&mut pre);
        assert!(pre.cancelled, "Duels spectator must be blocked from '{cmd}'");
    }

    // Spectator teleporter respects `ev.cancelled` AND `is_auth_locked`
    assert!(h.runtime.open_spectator_teleporter(h.server.as_ref(), spec));
    let mut pre_cancelled = InventoryClickEvent {
        uuid: spec,
        window_id: DUELS_SPECTATOR_TP_WINDOW_ID,
        slot: 0,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: true,
    };
    h.manager.events().fire(&mut pre_cancelled);
    assert!(
        h.runtime.open_spectator_tps.read().contains_key(&spec),
        "already-cancelled click must not consume open_spectator_tps session"
    );

    auth.0.write().insert(spec);
    h.server.clear_recorded();
    let mut locked_tp = InventoryClickEvent {
        uuid: spec,
        window_id: DUELS_SPECTATOR_TP_WINDOW_ID,
        slot: 0,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.manager.events().fire(&mut locked_tp);
    assert!(locked_tp.cancelled);
    assert!(h.server.teleports().is_empty(), "auth-locked spectator must not teleport");
    assert!(!h.runtime.open_spectator_tps.read().contains_key(&spec));
    auth.0.write().remove(&spec);

    // 4. World change unconditionally clears open kit-editor / selector sessions, AND stale kit-editor
    //    clicks are rejected if player is watching a replay!
    let solo = h.add_player("Solo", Location::new(3.5, 65.0, 0.5, 0.0, 0.0, true));
    assert!(h.runtime.open_kit_editor_gui(h.server.as_ref(), solo, DuelMode::Classic));
    assert!(h.runtime.open_kit_editors.read().contains_key(&solo));
    h.server.transfer_player_world(
        solo,
        "other_world",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    );
    assert!(
        !h.runtime.open_kit_editors.read().contains_key(&solo),
        "world change must unconditionally clear stale kit editor sessions"
    );

    // Stale kit editor click while watching replay is rejected and closed
    assert!(h.runtime.open_kit_editor_gui(h.server.as_ref(), solo, DuelMode::Classic));
    replay.0.write().insert(solo);
    let mut replay_click = InventoryClickEvent {
        uuid: solo,
        window_id: DUELS_KIT_EDITOR_WINDOW_ID,
        slot: 0,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.manager.events().fire(&mut replay_click);
    assert!(replay_click.cancelled);
    assert!(!h.runtime.open_kit_editors.read().contains_key(&solo));
    replay.0.write().remove(&solo);

    // 5. Offline party filtering + queued teammate disconnect notification
    let leader = h.add_player("Leader", Location::new(4.5, 65.0, 0.5, 0.0, 0.0, true));
    let mate = h.add_player("Mate", Location::new(5.5, 65.0, 0.5, 0.0, 0.0, true));
    h.manager.services().register(Arc::new(DynamicParty {
        leader,
        members: vec![leader, mate],
    }) as Arc<dyn SocialApi>);

    // Leader queues 2v2 with online Mate -> both queued
    assert!(h.runtime.enqueue_player(
        h.server.as_ref(),
        h.manager.services().as_ref(),
        leader,
        QueueKey::new(DuelMode::Classic, TeamSize::TwoVTwo),
    ));
    assert!(h.runtime.player_queue(mate).is_some());

    // Leader disconnects -> Mate is dequeued AND receives bilingual disconnect notice!
    h.server.clear_recorded();
    h.server.remove_player(leader);
    h.manager.events().fire(&mut PlayerQuitEvent {
        uuid: leader,
        username: "Leader".to_string(),
        quit_message: None,
    });
    assert!(h.runtime.player_queue(mate).is_none());
    assert!(
        h.server
            .sent_messages()
            .iter()
            .any(|(u, m)| *u == mate && m.to_plain_text().contains("Leader")),
        "queued teammate must be notified when party member disconnects"
    );

    // Now that Leader is offline, lone remaining online Mate can immediately queue 1v1!
    assert!(
        h.runtime.enqueue_player(
            h.server.as_ref(),
            h.manager.services().as_ref(),
            mate,
            QueueKey::new(DuelMode::Classic, TeamSize::OneVOne),
        ),
        "lone remaining online party member must be able to queue 1v1 immediately"
    );
    assert_eq!(
        h.runtime.player_queue(mate),
        Some(QueueKey::new(DuelMode::Classic, TeamSize::OneVOne))
    );
}

fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| {
        ('\u{4E00}'..='\u{9FFF}').contains(&c)
            || ('\u{3400}'..='\u{4DBF}').contains(&c)
            || ('\u{3000}'..='\u{303F}').contains(&c)
            || ('\u{FF00}'..='\u{FFEF}').contains(&c)
    })
}

fn assert_no_banned_terms_and_lang(context: &str, lang: ServerLanguage, text: &str) {
    assert_no_elo_or_matchmaking(context, text);
    assert!(
        !text.contains("段位") && !text.contains("排位"),
        "[{context}] player-visible text must not mention 段位/排位: {text:?}"
    );
    if lang.is_en() {
        assert!(
            !contains_cjk(text),
            "[{context}] English mode must contain ZERO CJK characters: {text:?}"
        );
    }
}

#[test]
fn queue_exit_ux_a_red_bed_hotbar_clickable_chat_live_actionbar_protections_and_priority() {
    use a05777mc_duels::{
        is_queue_leave_item, queue_leave_bed_item, QUEUE_LEAVE_HOTBAR_SLOT, QUEUE_LEAVE_WINDOW_SLOT,
    };
    use a05777mc_types::{ClickEvent, HoverAction};
    use std::sync::atomic::{AtomicBool, Ordering};

    assert_eq!(QUEUE_LEAVE_HOTBAR_SLOT, 7);
    assert_eq!(QUEUE_LEAVE_WINDOW_SLOT, 43);

    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let mut h = TestHarness::new(lang);
        let lobby_saw_interact = Arc::new(AtomicBool::new(false));
        {
            let flag = Arc::clone(&lobby_saw_interact);
            h.manager.events().register::<PlayerInteractEvent, _>(
                "sim-lobby-normal",
                EventPriority::Normal,
                move |ev| {
                    if !ev.cancelled {
                        flag.store(true, Ordering::SeqCst);
                    }
                },
            );
        }

        let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
        h.server.clear_recorded();

        // 1. Joining queue equips Red Bed in slot 43, sends clickable chat button + ActionBar + confirm sound
        assert_eq!(
            h.run_cmd(alice, "Alice", "/duel queue classic 1v1"),
            CommandDispatchResult::Executed
        );
        let key = QueueKey::new(DuelMode::Classic, TeamSize::OneVOne);
        assert_eq!(h.runtime.player_queue(alice), Some(key));

        let bed = h
            .server
            .get_player_slot(alice, QUEUE_LEAVE_WINDOW_SLOT)
            .expect("Red Bed must be equipped in slot 43");
        assert_eq!(bed.item_id, 355);
        assert_eq!(bed.damage, 0);
        assert!(is_queue_leave_item(&bed));
        assert!(!is_queue_leave_item(&ItemStack::new(355, 1, 0)));
        assert!(!is_queue_leave_item(
            &ItemStack::new(355, 1, 0).with_display_name("§c§l退出观战 §7(右键)")
        ));

        // Verify clickable chat component (`ClickEvent::run_command("/duel leave")` + `HoverEvent`)
        let (_, queued_msg) = h
            .server
            .sent_messages()
            .into_iter()
            .find(|(u, _)| *u == alice)
            .expect("queued chat message");
        let plain = queued_msg.to_plain_text();
        let label = key.display_label(lang);
        assert!(plain.contains(&label), "plain must contain label: {plain}");
        assert!(plain.contains("(1/2)"), "plain must contain (1/2): {plain}");
        if lang.is_en() {
            assert!(plain.contains("Joined") && plain.contains("[Leave Queue]"));
        } else {
            assert!(plain.contains("已加入") && plain.contains("[取消排队]"));
        }
        let cancel_btn = queued_msg
            .extra
            .iter()
            .find(|c| c.click_event == Some(ClickEvent::run_command("/duel leave")))
            .expect("clickable /duel leave button must be attached via .extra");
        let hover = cancel_btn
            .hover_event
            .as_ref()
            .expect("cancel button must have HoverEvent");
        assert_eq!(hover.action, HoverAction::ShowText);

        // Verify immediate ActionBar + confirm sound
        let init_bar = h
            .server
            .sent_action_bars()
            .into_iter()
            .filter(|(u, _)| *u == alice)
            .map(|(_, c)| c.to_plain_text())
            .next_back()
            .expect("initial queue ActionBar");
        assert!(init_bar.contains(&label) && init_bar.contains("(1/2)") && init_bar.contains("00:00"));
        assert!(
            h.server
                .sounds()
                .iter()
                .any(|s| s.uuid == Some(alice) && s.sound == "random.orb"),
            "queue join must play soft confirm sound"
        );

        // 2. Live ActionBar updates every 20 ticks with incrementing wait timer
        h.server.clear_recorded();
        h.tick(40); // +2 seconds
        let bars: Vec<String> = h
            .server
            .sent_action_bars()
            .into_iter()
            .filter(|(u, _)| *u == alice)
            .map(|(_, c)| c.to_plain_text())
            .collect();
        assert!(
            bars.iter().any(|b| b.contains("00:01")),
            "ActionBar must tick 00:01 after 20 ticks: {bars:?}"
        );
        assert!(
            bars.iter().any(|b| b.contains("00:02")),
            "ActionBar must tick 00:02 after 40 ticks: {bars:?}"
        );

        // 3. Protections: dropping Red Bed & clicking slot 43 in window 0 are cancelled
        let mut drop_ev = PlayerDropItemEvent {
            uuid: alice,
            slot: QUEUE_LEAVE_WINDOW_SLOT,
            item: bed.clone(),
            cancelled: false,
        };
        h.manager.events().fire(&mut drop_ev);
        assert!(drop_ev.cancelled, "dropping Leave-Queue Red Bed must be cancelled");

        let mut inv_click = InventoryClickEvent {
            uuid: alice,
            window_id: 0,
            slot: QUEUE_LEAVE_WINDOW_SLOT as i16,
            button: 0,
            mode: 0,
            clicked_item: Some(bed.clone()),
            cancelled: false,
        };
        h.manager.events().fire(&mut inv_click);
        assert!(inv_click.cancelled, "moving Leave-Queue Red Bed in window 0 must be cancelled");

        // Wrong held slot (0) or left-click does NOT cancel queue
        h.server.set_held_slot(alice, 0);
        let mut wrong_slot_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(345, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        h.manager.events().fire(&mut wrong_slot_click);
        assert!(h.runtime.player_queue(alice).is_some());

        h.server.set_held_slot(alice, QUEUE_LEAVE_HOTBAR_SLOT);
        let mut left_click = PlayerInteractEvent {
            uuid: alice,
            item: Some(bed.clone()),
            clicked_block: None,
            face: None,
            is_right_click: false,
            cancelled: false,
        };
        h.manager.events().fire(&mut left_click);
        assert!(h.runtime.player_queue(alice).is_some());

        // Pre-cancelled event (simulating AuthPlugin Lowest) does NOT cancel queue
        let mut auth_cancelled = PlayerInteractEvent {
            uuid: alice,
            item: Some(bed.clone()),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: true,
        };
        h.manager.events().fire(&mut auth_cancelled);
        assert!(h.runtime.player_queue(alice).is_some());

        // 4. Right-clicking slot 43 at Low priority cancels queue BEFORE LobbyPlugin Normal,
        //    removes Red Bed, clears ActionBar, and plays soft cancel sound!
        lobby_saw_interact.store(false, Ordering::SeqCst);
        h.server.clear_recorded();
        let mut right_click_bed = PlayerInteractEvent {
            uuid: alice,
            item: Some(queue_leave_bed_item(lang, key)),
            clicked_block: Some(BlockPos::new(0, 64, 0)),
            face: Some(a05777mc_types::Direction::Up),
            is_right_click: true,
            cancelled: false,
        };
        h.manager.events().fire(&mut right_click_bed);
        assert!(right_click_bed.cancelled, "Low-priority handler must cancel event");
        assert!(
            !lobby_saw_interact.load(Ordering::SeqCst),
            "LobbyPlugin Normal handler must see event already cancelled"
        );
        assert!(h.runtime.player_queue(alice).is_none());
        assert!(
            h.server
                .get_player_slot(alice, QUEUE_LEAVE_WINDOW_SLOT)
                .is_none(),
            "Red Bed must be removed from slot 43"
        );
        assert!(
            h.server
                .sent_action_bars()
                .iter()
                .any(|(u, c)| *u == alice && c.to_plain_text().is_empty()),
            "ActionBar must be cleared on leave"
        );
        assert!(
            h.server
                .sounds()
                .iter()
                .any(|s| s.uuid == Some(alice) && s.sound == "random.click"),
            "queue cancel must play soft cancel sound"
        );

        // 5. Non-queue custom item in slot 43 is never overwritten on join or erased on leave
        let custom_item = ItemStack::new(264, 1, 0).with_display_name("Custom Diamond");
        h.server
            .set_player_slot(alice, QUEUE_LEAVE_WINDOW_SLOT, Some(custom_item.clone()));
        h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
        assert_eq!(
            h.server.get_player_slot(alice, QUEUE_LEAVE_WINDOW_SLOT),
            Some(custom_item.clone())
        );
        h.run_cmd(alice, "Alice", "/duel leave");
        assert_eq!(
            h.server.get_player_slot(alice, QUEUE_LEAVE_WINDOW_SLOT),
            Some(custom_item)
        );
    }
}

#[test]
fn queue_exit_ux_b_and_c_npc_toggle_mode_switch_and_selector_gui_glint_toggle() {
    use a05777mc_duels::{
        QUEUE_LEAVE_WINDOW_SLOT, SLOT_NODEBUFF_1V1,
    };
    use a05777mc_plugin::DuelsApi;
    use a05777mc_types::hide_flags;

    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let mut h = TestHarness::new(lang);
        let duels_api = h
            .manager
            .services()
            .get::<Arc<dyn DuelsApi>>()
            .expect("DuelsApi registered");
        let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));

        // (b) Clicking Classic NPC queues Classic 1v1; clicking NoDebuff NPC switches & updates Red Bed + ActionBar;
        //     clicking NoDebuff NPC AGAIN toggles/cancels the queue cleanly!
        assert!(duels_api.enqueue_mode_default(
            h.server.as_ref(),
            h.manager.services().as_ref(),
            alice,
            "classic"
        ));
        assert_eq!(
            h.runtime.player_queue(alice),
            Some(QueueKey::new(DuelMode::Classic, TeamSize::OneVOne))
        );
        let bed1 = h
            .server
            .get_player_slot(alice, QUEUE_LEAVE_WINDOW_SLOT)
            .expect("Classic Red Bed");
        assert!(bed1.lore().iter().any(|l| l.contains("Classic")));

        // Direct `/duel queue classic 1v1` remains idempotent (does NOT toggle off)
        h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
        assert_eq!(
            h.runtime.player_queue(alice),
            Some(QueueKey::new(DuelMode::Classic, TeamSize::OneVOne))
        );

        // Switch via different mode NPC -> NoDebuff 1v1 updates Red Bed lore + ActionBar
        h.server.clear_recorded();
        assert!(duels_api.enqueue_mode_default(
            h.server.as_ref(),
            h.manager.services().as_ref(),
            alice,
            "nodebuff"
        ));
        let ndb_key = QueueKey::new(DuelMode::NoDebuff, TeamSize::OneVOne);
        assert_eq!(h.runtime.player_queue(alice), Some(ndb_key));
        let bed2 = h
            .server
            .get_player_slot(alice, QUEUE_LEAVE_WINDOW_SLOT)
            .expect("NoDebuff Red Bed");
        assert!(bed2.lore().iter().any(|l| l.contains("NoDebuff")));
        assert!(h
            .server
            .sent_action_bars()
            .iter()
            .any(|(u, c)| *u == alice && c.to_plain_text().contains("NoDebuff")));

        // Click same mode NPC again -> toggles/cancels cleanly!
        h.server.clear_recorded();
        assert!(duels_api.enqueue_mode_default(
            h.server.as_ref(),
            h.manager.services().as_ref(),
            alice,
            "nodebuff"
        ));
        assert!(h.runtime.player_queue(alice).is_none());
        assert!(h
            .server
            .get_player_slot(alice, QUEUE_LEAVE_WINDOW_SLOT)
            .is_none());
        assert!(h
            .server
            .sent_action_bars()
            .iter()
            .any(|(u, c)| *u == alice && c.to_plain_text().is_empty()));

        // (c) Mode Selector GUI marks currently queued mode with glint + checkmark + queued lore,
        //     and clicking that same mode toggles/cancels the queue!
        h.run_cmd(alice, "Alice", "/duel queue nodebuff 1v1");
        h.server.clear_recorded();
        assert!(h.runtime.open_selector_gui(h.server.as_ref(), alice));
        let gui = h.server.opened_guis().last().expect("selector GUI").clone();
        let (_, ndb_item) = gui
            .items
            .iter()
            .find(|(s, _)| *s == SLOT_NODEBUFF_1V1)
            .expect("NoDebuff 1v1 button");
        assert_eq!(
            ndb_item.enchants(),
            vec![(0, 1)],
            "queued mode button must have enchantment glint"
        );
        assert_eq!(ndb_item.hide_flags(), Some(hide_flags::ALL));
        assert!(ndb_item.display_name().unwrap().contains("✔"));
        let lore_joined = ndb_item.lore().join("\n");
        if lang.is_en() {
            assert!(
                lore_joined.contains("Currently queued for this mode")
                    && lore_joined.contains("Click to leave queue"),
                "EN queued GUI lore mismatch: {lore_joined}"
            );
        } else {
            assert!(
                lore_joined.contains("当前正在该模式排队中")
                    && lore_joined.contains("点击取消排队"),
                "ZH queued GUI lore mismatch: {lore_joined}"
            );
        }
        // Unqueued Classic 1v1 button must NOT have glint
        let (_, classic_item) = gui
            .items
            .iter()
            .find(|(s, _)| *s == SLOT_CLASSIC_1V1)
            .expect("Classic 1v1 button");
        assert!(classic_item.enchants().is_empty());

        // Clicking currently queued NoDebuff 1v1 slot cancels the queue!
        h.server.clear_recorded();
        let mut click_toggle = InventoryClickEvent {
            uuid: alice,
            window_id: DUELS_SELECTOR_WINDOW_ID,
            slot: SLOT_NODEBUFF_1V1 as i16,
            button: 0,
            mode: 0,
            clicked_item: Some(ndb_item.clone()),
            cancelled: false,
        };
        h.manager.events().fire(&mut click_toggle);
        assert!(click_toggle.cancelled);
        assert!(h.runtime.player_queue(alice).is_none());
        assert!(h
            .server
            .get_player_slot(alice, QUEUE_LEAVE_WINDOW_SLOT)
            .is_none());
        assert!(h
            .server
            .sent_action_bars()
            .iter()
            .any(|(u, c)| *u == alice && c.to_plain_text().is_empty()));
    }
}

#[test]
fn queue_exit_ux_d_and_e_aliases_tab_complete_2v2_party_cancel_and_bedwars_cleanup() {
    use a05777mc_duels::{is_queue_leave_item, QUEUE_LEAVE_WINDOW_SLOT};
    use a05777mc_plugin::SocialApi;

    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let mut h = TestHarness::new(lang);
        let social = Arc::new(MockSocialService::new());
        h.manager
            .services()
            .register(Arc::clone(&social) as Arc<dyn SocialApi>);

        let leader = h.add_player("Leader", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
        let mate = h.add_player("Mate", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

        // (d) `/duel cancel`, `/duel exit`, `/duel unqueue` all cancel the queue + tab completion has "cancel"
        let tab = h.manager.commands().tab_complete(
            CommandSender::Player {
                uuid: leader,
                name: "Leader".to_string(),
            },
            "/duel ca",
            Arc::clone(&h.server) as Arc<dyn ServerHandle>,
            Arc::clone(h.manager.permissions()) as Arc<dyn PermissionProvider>,
            a05777mc_plugin::BungeeApi::new(Arc::clone(&h.server) as Arc<dyn ServerHandle>),
        );
        assert!(
            tab.contains(&"cancel".to_string()),
            "tab completion for '/duel ca' must include 'cancel': {tab:?}"
        );

        for alias in ["/duel cancel", "/duel exit", "/duel unqueue"] {
            h.run_cmd(leader, "Leader", "/duel queue classic 1v1");
            assert!(h.runtime.player_queue(leader).is_some());
            assert!(h
                .server
                .get_player_slot(leader, QUEUE_LEAVE_WINDOW_SLOT)
                .as_ref()
                .is_some_and(is_queue_leave_item));

            assert_eq!(
                h.run_cmd(leader, "Leader", alias),
                CommandDispatchResult::Executed
            );
            assert!(
                h.runtime.player_queue(leader).is_none(),
                "{alias} must cancel queue"
            );
            assert!(h
                .server
                .get_player_slot(leader, QUEUE_LEAVE_WINDOW_SLOT)
                .is_none());
        }

        // (e) 2v2 party queue cancel notifies teammate AND clears BOTH players' Red Bed & ActionBar + cancel sound
        social.set_party(7, leader, vec![leader, mate]);
        assert_eq!(
            h.run_cmd(leader, "Leader", "/duel queue classic 2v2"),
            CommandDispatchResult::Executed
        );
        assert_eq!(
            h.runtime.player_queue(leader),
            Some(QueueKey::new(DuelMode::Classic, TeamSize::TwoVTwo))
        );
        assert_eq!(
            h.runtime.player_queue(mate),
            Some(QueueKey::new(DuelMode::Classic, TeamSize::TwoVTwo))
        );
        assert!(h
            .server
            .get_player_slot(leader, QUEUE_LEAVE_WINDOW_SLOT)
            .as_ref()
            .is_some_and(is_queue_leave_item));
        assert!(h
            .server
            .get_player_slot(mate, QUEUE_LEAVE_WINDOW_SLOT)
            .as_ref()
            .is_some_and(is_queue_leave_item));

        h.server.clear_recorded();
        h.run_cmd(leader, "Leader", "/duel cancel");
        assert!(h.runtime.player_queue(leader).is_none());
        assert!(h.runtime.player_queue(mate).is_none());
        assert!(h
            .server
            .get_player_slot(leader, QUEUE_LEAVE_WINDOW_SLOT)
            .is_none());
        assert!(h
            .server
            .get_player_slot(mate, QUEUE_LEAVE_WINDOW_SLOT)
            .is_none());
        for uid in [leader, mate] {
            assert!(
                h.server
                    .sent_action_bars()
                    .iter()
                    .any(|(u, c)| *u == uid && c.to_plain_text().is_empty()),
                "both party members must have ActionBar cleared"
            );
            assert!(
                h.server
                    .sounds()
                    .iter()
                    .any(|s| s.uuid == Some(uid) && s.sound == "random.click"),
                "both party members must hear soft cancel sound"
            );
        }
        let mate_notice = h
            .server
            .sent_messages()
            .into_iter()
            .find(|(u, _)| *u == mate)
            .map(|(_, c)| c.to_plain_text())
            .expect("teammate must be notified on 2v2 party queue cancel");
        assert!(
            mate_notice.contains("Leader"),
            "teammate notice must name the leaver: {mate_notice}"
        );
        assert_no_banned_terms_and_lang("2v2 mate cancel notice", lang, &mate_notice);

        // BedWars join auto-dequeue clears Red Bed & ActionBar for both party members
        h.run_cmd(leader, "Leader", "/duel queue classic 2v2");
        h.server.clear_recorded();
        let mut bw_join = BedwarsPlayerJoinArenaEvent {
            arena_id: "lighthouse".to_string(),
            player_uuid: leader,
            player_name: "Leader".to_string(),
            cancelled: false,
        };
        h.manager.events().fire(&mut bw_join);
        assert!(!bw_join.cancelled);
        assert!(h.runtime.player_queue(leader).is_none());
        assert!(h.runtime.player_queue(mate).is_none());
        assert!(h
            .server
            .get_player_slot(leader, QUEUE_LEAVE_WINDOW_SLOT)
            .is_none());
        assert!(h
            .server
            .get_player_slot(mate, QUEUE_LEAVE_WINDOW_SLOT)
            .is_none());
        assert!(h
            .server
            .sent_action_bars()
            .iter()
            .any(|(u, c)| *u == leader && c.to_plain_text().is_empty()));
        assert!(h
            .server
            .sent_action_bars()
            .iter()
            .any(|(u, c)| *u == mate && c.to_plain_text().is_empty()));
    }
}

#[test]
fn queue_exit_ux_f_lobby_switch_reequips_bed_and_match_launch_clears_bed_and_actionbar() {
    use a05777mc_duels::{is_queue_leave_item, QUEUE_LEAVE_WINDOW_SLOT};
    use a05777mc_plugin::LobbyApi;

    let mut h = TestHarness::new(ServerLanguage::En);
    let _ = h.server.load_world("duels_lobby", h._tmp.path(), "empty");
    let _ = h.server.load_world("bedwars_lobby", h._tmp.path(), "empty");
    let _ = h.server.load_world("survival_world", h._tmp.path(), "empty");

    let lobby = Arc::new(MockLobbyService::new(Some("duels_lobby")));
    h.manager
        .services()
        .register(Arc::clone(&lobby) as Arc<dyn LobbyApi>);

    // Simulate LobbyPlugin's EventPriority::High listener wiping inventory & equipping lobby hotbar
    {
        let srv = Arc::clone(&h.server);
        h.manager.events().register::<PlayerWorldChangeEvent, _>(
            "sim-lobby-hotbar-high",
            EventPriority::High,
            move |ev| {
                if matches!(
                    ev.to_world.as_str(),
                    "bw_lobby" | "duels_lobby" | "bedwars_lobby"
                ) {
                    srv.clear_inventory(ev.uuid);
                    srv.set_player_slot(ev.uuid, HOTBAR_START, Some(ItemStack::new(345, 1, 0)));
                }
            },
        );
    }

    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));

    h.run_cmd(alice, "Alice", "/duel queue classic 1v1");
    assert!(h
        .server
        .get_player_slot(alice, QUEUE_LEAVE_WINDOW_SLOT)
        .as_ref()
        .is_some_and(is_queue_leave_item));

    // Switch lobby: bw_lobby -> duels_lobby -> bedwars_lobby
    // High-priority Lobby clears inventory, then Monitor re-equips Red Bed in slot 43 & refreshes ActionBar!
    h.tick(20); // 1 second elapsed
    h.server.clear_recorded();
    assert!(h.server.transfer_player_world(
        alice,
        "duels_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    ));
    assert!(h.runtime.player_queue(alice).is_some());
    assert_eq!(
        h.server.get_player_slot(alice, HOTBAR_START).unwrap().item_id,
        345,
        "Lobby compass in slot 36 must stay intact"
    );
    assert!(
        h.server
            .get_player_slot(alice, QUEUE_LEAVE_WINDOW_SLOT)
            .as_ref()
            .is_some_and(is_queue_leave_item),
        "Monitor listener must immediately re-equip Leave-Queue Red Bed in slot 43 after lobby switch"
    );
    assert!(
        h.server
            .sent_action_bars()
            .iter()
            .any(|(u, c)| *u == alice && c.to_plain_text().contains("Classic 1v1")),
        "Monitor listener must refresh queue ActionBar after lobby switch"
    );

    // Also test non-lobby world transfer auto-dequeues and clears Red Bed & ActionBar
    let carol = h.add_player("Carol", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    h.run_cmd(carol, "Carol", "/duel queue bow 1v1");
    assert!(h
        .server
        .get_player_slot(carol, QUEUE_LEAVE_WINDOW_SLOT)
        .as_ref()
        .is_some_and(is_queue_leave_item));
    h.server.clear_recorded();
    assert!(h.server.transfer_player_world(
        carol,
        "survival_world",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    ));
    assert!(h.runtime.player_queue(carol).is_none());
    assert!(h
        .server
        .get_player_slot(carol, QUEUE_LEAVE_WINDOW_SLOT)
        .is_none());
    assert!(h
        .server
        .sent_action_bars()
        .iter()
        .any(|(u, c)| *u == carol && c.to_plain_text().is_empty()));

    // Bob joins Classic 1v1 -> match launches immediately; Alice's Red Bed & ActionBar are cleared!
    h.server.clear_recorded();
    h.run_cmd(bob, "Bob", "/duel queue classic 1v1");
    assert!(h.runtime.player_match_world(alice).is_some());
    assert!(h.runtime.player_queue(alice).is_none());
    assert!(
        !h.server
            .get_player_slot(alice, QUEUE_LEAVE_WINDOW_SLOT)
            .as_ref()
            .is_some_and(is_queue_leave_item),
        "match launch must clear Red Bed before equipping duel kit"
    );
    assert!(
        h.server
            .sent_action_bars()
            .iter()
            .any(|(u, c)| *u == alice && c.to_plain_text().is_empty()),
        "match launch must clear ActionBar"
    );
}

#[test]
fn queue_exit_ux_g_bilingual_zero_banned_terms_and_zero_cjk_in_en() {
    use a05777mc_duels::{i18n, queue_leave_bed_item, QUEUE_LEAVE_WINDOW_SLOT};
    use a05777mc_plugin::SocialApi;

    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let mut h = TestHarness::new(lang);
        let social = Arc::new(MockSocialService::new());
        h.manager
            .services()
            .register(Arc::clone(&social) as Arc<dyn SocialApi>);

        let p1 = h.add_player("P1", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
        let p2 = h.add_player("P2", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
        social.set_party(42, p1, vec![p1, p2]);

        // Check every mode & team size helper directly
        for mode in DuelMode::ALL {
            for size in [TeamSize::OneVOne, TeamSize::TwoVTwo] {
                let key = QueueKey::new(mode, size);
                let bed = queue_leave_bed_item(lang, key);
                assert_no_banned_terms_and_lang(
                    "Red Bed name",
                    lang,
                    &bed.display_name().unwrap(),
                );
                for line in bed.lore() {
                    assert_no_banned_terms_and_lang("Red Bed lore", lang, &line);
                }

                let queued_chat = i18n::info_queued(lang, key, 1, size.total_players());
                assert_no_banned_terms_and_lang("info_queued", lang, &queued_chat.to_plain_text());
                for child in &queued_chat.extra {
                    if let Some(ref he) = child.hover_event {
                        assert_no_banned_terms_and_lang(
                            "info_queued hover",
                            lang,
                            &he.value.to_string(),
                        );
                    }
                }

                let bar = i18n::format_queue_action_bar(lang, key, 1, size.total_players(), 65);
                assert_no_banned_terms_and_lang("queue ActionBar", lang, &bar.to_plain_text());

                let left = i18n::info_left_queue(lang, key);
                assert_no_banned_terms_and_lang("info_left_queue", lang, &left.to_plain_text());

                let mate_left = i18n::info_teammate_cancelled_queue(lang, "P1", key);
                assert_no_banned_terms_and_lang(
                    "info_teammate_cancelled_queue",
                    lang,
                    &mate_left.to_plain_text(),
                );
            }
        }

        // Check live GUI + `/duel help` + 2v2 join & cancel flow
        h.server.clear_recorded();
        h.run_cmd(p1, "P1", "/duel help");
        h.run_cmd(p1, "P1", "/duel queue builduhc 2v2");
        assert!(h
            .server
            .get_player_slot(p1, QUEUE_LEAVE_WINDOW_SLOT)
            .is_some());
        h.tick(20);
        h.run_cmd(p1, "P1", "/duel");
        h.run_cmd(p1, "P1", "/duel cancel");

        for (_, msg) in h.server.sent_messages() {
            assert_no_banned_terms_and_lang("live chat", lang, &msg.to_plain_text());
        }
        for (_, bar) in h.server.sent_action_bars() {
            assert_no_banned_terms_and_lang("live actionbar", lang, &bar.to_plain_text());
        }
        for gui in h.server.opened_guis() {
            assert_no_banned_terms_and_lang("GUI title", lang, &gui.title.to_plain_text());
            for (_, item) in &gui.items {
                if let Some(name) = item.display_name() {
                    assert_no_banned_terms_and_lang("GUI item name", lang, &name);
                }
                for lore in item.lore() {
                    assert_no_banned_terms_and_lang("GUI item lore", lang, &lore);
                }
            }
        }
    }
}

#[test]
fn skywars_api_mutual_exclusion_blocks_duels_queue_challenge_spectate_and_guis() {
    use a05777mc_plugin::{DuelsApi, ServiceRegistry, SkywarsApi};
    use std::collections::HashSet;

    #[derive(Default)]
    struct MockSkywars {
        in_skywars: parking_lot::RwLock<HashSet<Uuid>>,
    }
    impl SkywarsApi for MockSkywars {
        fn is_in_skywars(&self, uuid: Uuid) -> bool {
            self.in_skywars.read().contains(&uuid)
        }
        fn is_in_active_skywars(&self, uuid: Uuid) -> bool {
            self.in_skywars.read().contains(&uuid)
        }
        fn player_match_world(&self, uuid: Uuid) -> Option<String> {
            self.is_in_skywars(uuid)
                .then(|| "skywars_arena_1".to_string())
        }
        fn live_counts(&self) -> (usize, usize) {
            (self.in_skywars.read().len(), 0)
        }
        fn mode_live_counts(&self, _: &str) -> usize {
            self.in_skywars.read().len()
        }
        fn join_mode(&self, _: &dyn ServerHandle, _: &ServiceRegistry, _: Uuid, _: &str) -> bool {
            false
        }
        fn open_mode_selector(&self, _: &dyn ServerHandle, _: Uuid) -> bool {
            false
        }
        fn open_kit_selector(&self, _: &dyn ServerHandle, _: Uuid) -> bool {
            false
        }
        fn open_perk_manager(&self, _: &dyn ServerHandle, _: Uuid) -> bool {
            false
        }
        fn player_wins_and_kills(&self, _: Uuid) -> (u32, u32) {
            (0, 0)
        }
    }

    let mut h = TestHarness::new(ServerLanguage::En);
    let skywars = Arc::new(MockSkywars::default());
    h.manager
        .services()
        .register(Arc::clone(&skywars) as Arc<dyn SkywarsApi>);

    let alice = h.add_player("Alice", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let bob = h.add_player("Bob", Location::new(1.5, 65.0, 0.5, 0.0, 0.0, true));
    let carol = h.add_player("Carol", Location::new(2.5, 65.0, 0.5, 0.0, 0.0, true));
    let dave = h.add_player("Dave", Location::new(3.5, 65.0, 0.5, 0.0, 0.0, true));

    // Put Carol and Dave into a live duel for spectate testing.
    h.run_cmd(carol, "Carol", "/duel queue classic");
    h.run_cmd(dave, "Dave", "/duel queue classic");
    assert!(h.runtime.is_in_any_duel(carol));

    // Mark Alice as inside SkyWars -> queue, challenge, spectate, selector GUI, kit GUIs, and
    // party duel MUST all be blocked!
    skywars.in_skywars.write().insert(alice);
    assert!(a05777mc_duels::DuelsRuntime::is_in_skywars(
        h.manager.services(),
        alice
    ));

    assert!(!h.runtime.enqueue_player(
        h.server.as_ref(),
        h.manager.services(),
        alice,
        QueueKey::new(DuelMode::Classic, TeamSize::OneVOne),
    ));
    assert_eq!(h.runtime.player_queue(alice), None);

    h.server.clear_recorded();
    assert!(!h.runtime.open_selector_gui(h.server.as_ref(), alice));
    assert!(!h.runtime.open_kit_picker_gui(h.server.as_ref(), alice));
    assert!(!h
        .runtime
        .open_kit_editor_gui(h.server.as_ref(), alice, DuelMode::Classic));
    assert!(h.server.opened_guis().is_empty());

    // Challenge FROM Alice blocked, and challenge TO Alice blocked.
    h.run_cmd(alice, "Alice", "/duel Bob classic");
    h.run_cmd(bob, "Bob", "/duel Alice classic");
    assert!(!h.runtime.is_in_any_duel(alice));

    // Spectate blocked while in SkyWars.
    h.run_cmd(alice, "Alice", "/duel spectate Carol");
    assert!(!h.runtime.is_duel_spectator(alice));

    // Party duel blocked while participant is in SkyWars.
    let duels_api = h.manager.services().get::<Arc<dyn DuelsApi>>().unwrap();
    assert!(duels_api
        .start_party_duel(
            h.server.as_ref(),
            h.manager.services(),
            bob,
            vec![bob],
            vec![alice],
            "classic",
        )
        .is_err());

    // Accept challenge blocked if accepter enters SkyWars after receiving challenge.
    skywars.in_skywars.write().remove(&alice);
    h.run_cmd(bob, "Bob", "/duel Alice classic");
    skywars.in_skywars.write().insert(alice);
    h.run_cmd(alice, "Alice", "/duel accept Bob");
    assert!(!h.runtime.is_in_any_duel(alice));
    assert!(!h.runtime.is_in_any_duel(bob));

    // Once Alice leaves SkyWars, selector GUI and queue succeed cleanly!
    skywars.in_skywars.write().remove(&alice);
    assert!(h.runtime.open_selector_gui(h.server.as_ref(), alice));
    assert!(h.runtime.enqueue_player(
        h.server.as_ref(),
        h.manager.services(),
        alice,
        QueueKey::new(DuelMode::Classic, TeamSize::OneVOne),
    ));
    assert!(h.runtime.player_queue(alice).is_some());
}
