//! Comprehensive commercial BedWars unit, match simulation, special items,
//! third-party addon extension, and dynamic `cdylib` loading tests.

use a05777mc_bedwars::{BedwarsPlugin, BEDWARS_SPECTATOR_TP_WINDOW_ID};
use a05777mc_bedwars_api::{
    ArenaConfig, ArenaSnapshot, ArenaState, BedwarsApi, BedwarsArenaResetEvent,
    BedwarsBedBreakEvent, BedwarsGameEndEvent, BedwarsGameStartEvent, BedwarsMode,
    BedwarsPlayerJoinArenaEvent, BedwarsPlayerKillEvent, BedwarsPlayerStats,
    BedwarsReconnectEvent, BedwarsShopPurchaseEvent, BedwarsUpgradePurchaseEvent, CosmeticHook,
    Currency, CustomTeamUpgradeDef, CustomTrapHandler, ForgeRatesOverride, GeneratorPointConfig,
    LeaderboardEntry, LeaderboardMetric, LocConfig, PartyHook, PlaceholderProvider,
    ScoreboardProvider, ShopCategoryDef, ShopCategoryProvider, ShopItemDef, SpecialItemHandler,
    StatsStorageBackend, TeamArenaConfig, TeamColor, TeamUpgradeHandler, Vec3Config,
};
use a05777mc_plugin::testing::MockServerHandle;
use a05777mc_plugin::{
    BlockBreakEvent, BlockPlaceEvent, Cancellable, CommandSender, DamageCause, EventPriority,
    InventoryClickEvent, LobbyApi, LobbyKind, PartySnapshot, PermissionProvider, PlayerDamageEvent,
    PlayerDeathEvent, PlayerDropItemEvent, PlayerInteractEntityEvent, PlayerInteractEvent,
    PlayerItemConsumeEvent, PlayerMoveEvent, PlayerPickupItemEvent, PlayerQuitEvent,
    PlayerRespawnEvent, PlayerSnapshot, PlayerWorldChangeEvent, PluginManager, ReplayApi,
    ReplayMatchKind, ReplayParticipantSeed, ServerHandle, SocialApi,
};
use a05777mc_types::{BlockPos, BlockState, Direction, EntityId, GameMode, ItemStack, Location};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

fn test_arena_config(id: &str) -> ArenaConfig {
    ArenaConfig {
        id: id.to_string(),
        display_name: format!("Arena {id}"),
        mode: BedwarsMode::Doubles,
        min_players: 2,
        max_players: 4,
        team_size: 2,
        world_name: format!("world_{id}"),
        world_dir: format!("maps/{id}"),
        waiting_lobby: LocConfig::new(0.5, 115.0, 0.5, 0.0, 0.0),
        spectator_spawn: Some(LocConfig::new(0.5, 90.0, 0.5, 0.0, 0.0)),
        bounds_min: Vec3Config::new(-100, 10, -100),
        bounds_max: Vec3Config::new(100, 130, 100),
        void_y: 35.0,
        enabled: true,
        teams: vec![
            TeamArenaConfig {
                color: TeamColor::Red,
                spawn: LocConfig::new(-20.5, 65.0, 0.5, 0.0, 0.0),
                bed_foot: Vec3Config::new(-15, 65, 0),
                bed_head: Vec3Config::new(-14, 65, 0),
                forge: LocConfig::new(-22.5, 65.0, 0.5, 0.0, 0.0),
                shop_npc: LocConfig::new(-20.5, 65.0, -3.5, 0.0, 0.0),
                upgrade_npc: LocConfig::new(-20.5, 65.0, 4.5, 0.0, 0.0),
            },
            TeamArenaConfig {
                color: TeamColor::Blue,
                spawn: LocConfig::new(20.5, 65.0, 0.5, 180.0, 0.0),
                bed_foot: Vec3Config::new(15, 65, 0),
                bed_head: Vec3Config::new(14, 65, 0),
                forge: LocConfig::new(22.5, 65.0, 0.5, 0.0, 0.0),
                shop_npc: LocConfig::new(20.5, 65.0, -3.5, 0.0, 0.0),
                upgrade_npc: LocConfig::new(20.5, 65.0, 4.5, 0.0, 0.0),
            },
        ],
        diamond_generators: vec![GeneratorPointConfig {
            x: 0.5,
            y: 66.0,
            z: -25.5,
            tier_override: None,
        }],
        emerald_generators: vec![GeneratorPointConfig {
            x: 0.5,
            y: 66.0,
            z: 0.5,
            tier_override: None,
        }],
    }
}

fn seed_arena_world(server: &MockServerHandle, cfg: &ArenaConfig) {
    server
        .load_world(&cfg.world_name, std::path::Path::new(&cfg.world_dir), "flat")
        .unwrap();
    // Place real 2-block beds and map floor blocks
    for team in &cfg.teams {
        server.set_block_in(
            &cfg.world_name,
            team.bed_foot.to_block_pos(),
            BlockState::new(26, 0),
        );
        server.set_block_in(
            &cfg.world_name,
            team.bed_head.to_block_pos(),
            BlockState::new(26, 8),
        );
    }
    server.set_block_in(
        &cfg.world_name,
        BlockPos::new(0, 64, 0),
        BlockState::new(1, 0), // Map stone block
    );
}

fn add_test_player(server: &MockServerHandle, id: i32, name: &str) -> Uuid {
    let uuid = Uuid::new_v4();
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
    server.add_player(PlayerSnapshot::new(
        EntityId(id),
        uuid,
        name,
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
        addr,
    ));
    uuid
}

fn setup_plugin(
    data_dir: &std::path::Path,
) -> (
    PluginManager,
    Arc<MockServerHandle>,
    Arc<dyn ServerHandle>,
    Arc<dyn BedwarsApi>,
) {
    let mock = Arc::new(MockServerHandle::new());
    let server: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;
    let mut pm = PluginManager::new();
    let plugin = BedwarsPlugin::with_config_root(data_dir);
    pm.register_static(Box::new(plugin)).unwrap();
    pm.enable_all(data_dir, Arc::clone(&server)).unwrap();
    let bw = pm.services().get::<Arc<dyn BedwarsApi>>().unwrap();
    (pm, mock, server, bw)
}

fn tick_n(pm: &PluginManager, server: &MockServerHandle, cursor: &mut u64, ticks: u64) {
    for _ in 0..ticks {
        *cursor += 1;
        pm.scheduler().tick(*cursor, server);
    }
}

#[test]
fn real_config_loading_from_workspace_disk() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let data_dir = tempfile::tempdir().unwrap();

    let mock = Arc::new(MockServerHandle::new());
    let server: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;
    let mut pm = PluginManager::new();
    pm.register_static(Box::new(BedwarsPlugin::with_config_root(workspace_root)))
        .unwrap();
    pm.enable_all(data_dir.path(), server).unwrap();

    let bw = pm.services().get::<Arc<dyn BedwarsApi>>().unwrap();
    let arenas = bw.arenas();
    assert_eq!(
        arenas.len(),
        36,
        "expected all 36 original BedWars arena TOMLs across 18 worlds; got {}",
        arenas.len()
    );
    // Lazy world loading: enabling 36 disk arenas must NOT eagerly load arena .mca worlds!
    assert_eq!(mock.world_names(), vec!["world".to_string()]);
    let sunspire = bw.get_arena("sunspire").unwrap();
    assert_eq!(sunspire.mode, BedwarsMode::Solo);
    assert_eq!(sunspire.max_players, 8);
    assert!(!sunspire.teams.is_empty());
    let doubles = bw.get_arena("sunspire_doubles").unwrap();
    assert_eq!(doubles.mode, BedwarsMode::Doubles);
    assert_eq!(doubles.max_players, 16);
    let invasion = bw.get_arena("invasion").unwrap();
    assert_eq!(invasion.mode, BedwarsMode::Quads);
    assert_eq!(invasion.max_players, 16);
    let twin_keeps = bw.get_arena("twin_keeps_4v4").unwrap();
    assert_eq!(twin_keeps.mode, BedwarsMode::Custom("4v4".to_string()));
    assert_eq!(twin_keeps.mode.display_name(), "4v4 对决");
}

#[test]
fn full_match_bed_break_void_kill_rollback_and_json_stats() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("mini");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let start_hits = Arc::new(AtomicUsize::new(0));
    let end_hits = Arc::new(AtomicUsize::new(0));
    let bed_hits = Arc::new(AtomicUsize::new(0));
    let kill_hits = Arc::new(AtomicUsize::new(0));
    let sh = Arc::clone(&start_hits);
    let eh = Arc::clone(&end_hits);
    let bh = Arc::clone(&bed_hits);
    let kh = Arc::clone(&kill_hits);
    pm.events()
        .register::<BedwarsGameStartEvent, _>("test", EventPriority::Normal, move |_| {
            sh.fetch_add(1, Ordering::Relaxed);
        });
    pm.events()
        .register::<BedwarsGameEndEvent, _>("test", EventPriority::Normal, move |_| {
            eh.fetch_add(1, Ordering::Relaxed);
        });
    pm.events()
        .register::<BedwarsBedBreakEvent, _>("test", EventPriority::Monitor, move |ev| {
            if !ev.is_cancelled() {
                bh.fetch_add(1, Ordering::Relaxed);
            }
        });
    pm.events()
        .register::<BedwarsPlayerKillEvent, _>("test", EventPriority::Monitor, move |ev| {
            if ev.is_final_kill {
                kh.fetch_add(1, Ordering::Relaxed);
            }
        });

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");

    bw.join_arena(alice, "mini").unwrap();
    bw.join_arena(bob, "mini").unwrap();
    assert_eq!(bw.get_arena("mini").unwrap().state, ArenaState::Starting);

    // Force-start match (Alice -> Red, Bob -> Blue)
    bw.force_start("mini").unwrap();
    assert_eq!(start_hits.load(Ordering::Relaxed), 1);
    assert_eq!(bw.get_arena("mini").unwrap().state, ArenaState::Playing);
    let alice_team = bw.player_team(alice).unwrap();
    let bob_team = bw.player_team(bob).unwrap();
    assert_ne!(alice_team, bob_team);

    let bob_bed_foot = cfg
        .teams
        .iter()
        .find(|t| t.color == bob_team)
        .unwrap()
        .bed_foot
        .to_block_pos();
    let bob_bed_head = cfg
        .teams
        .iter()
        .find(|t| t.color == bob_team)
        .unwrap()
        .bed_head
        .to_block_pos();
    let alice_bed_foot = cfg
        .teams
        .iter()
        .find(|t| t.color == alice_team)
        .unwrap()
        .bed_foot
        .to_block_pos();

    // 1. Map block break protection
    let mut map_break = BlockBreakEvent {
        uuid: alice,
        pos: BlockPos::new(0, 64, 0),
        previous_state: BlockState::new(1, 0),
        cancelled: false,
    };
    pm.events().fire(&mut map_break);
    assert!(map_break.is_cancelled());

    // 2. Own bed protection
    let mut own_bed = BlockBreakEvent {
        uuid: alice,
        pos: alice_bed_foot,
        previous_state: BlockState::new(26, 0),
        cancelled: false,
    };
    pm.events().fire(&mut own_bed);
    assert!(own_bed.is_cancelled());

    // 3. Player places wool block and can break it
    let wool_pos = BlockPos::new(0, 65, 2);
    let mut place = BlockPlaceEvent {
        uuid: alice,
        pos: wool_pos,
        placed_against: BlockPos::new(0, 64, 2),
        new_state: BlockState::new(35, alice_team.wool_meta()),
        cancelled: false,
    };
    pm.events().fire(&mut place);
    assert!(!place.is_cancelled());
    mock.set_block_in(&cfg.world_name, wool_pos, BlockState::new(35, alice_team.wool_meta()));

    let mut tick = 0_u64;
    // 4. Tick 20 ticks (1s) -> Team Forge spawns Iron & sidebar scoreboard updates
    tick_n(&pm, &mock, &mut tick, 20);
    assert!(mock.sidebar_scoreboard(alice).is_some());

    // 5. Alice breaks Bob's bed
    let mut break_bob_bed = BlockBreakEvent {
        uuid: alice,
        pos: bob_bed_foot,
        previous_state: BlockState::new(26, 0),
        cancelled: false,
    };
    pm.events().fire(&mut break_bob_bed);
    assert!(!break_bob_bed.is_cancelled());
    assert_eq!(
        mock.get_block_in(&cfg.world_name, bob_bed_foot),
        BlockState::AIR
    );
    assert_eq!(
        mock.get_block_in(&cfg.world_name, bob_bed_head),
        BlockState::AIR
    );

    // 6. Alice hits Bob, then Bob falls into void -> Final Kill + Red Victory
    let mut hit = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 2.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut hit);
    let mut void_fall = PlayerMoveEvent {
        uuid: bob,
        from: Location::new(0.5, 40.0, 0.5, 0.0, 0.0, false),
        to: Location::new(0.5, 30.0, 0.5, 0.0, 0.0, false),
        cancelled: false,
    };
    pm.events().fire(&mut void_fall);

    assert_eq!(bed_hits.load(Ordering::Relaxed), 1);
    assert_eq!(kill_hits.load(Ordering::Relaxed), 1);
    assert_eq!(end_hits.load(Ordering::Relaxed), 1);
    assert_eq!(bw.get_arena("mini").unwrap().state, ArenaState::Ending);

    // 7. Tick 6s -> Ending -> Restarting -> Rollback restores beds & clears player wool
    tick_n(&pm, &mock, &mut tick, 120);
    assert_eq!(bw.get_arena("mini").unwrap().state, ArenaState::Waiting);
    assert_eq!(
        mock.get_block_in(&cfg.world_name, bob_bed_foot),
        BlockState::new(26, 0)
    );
    assert_eq!(
        mock.get_block_in(&cfg.world_name, bob_bed_head),
        BlockState::new(26, 8)
    );
    assert_eq!(
        mock.get_block_in(&cfg.world_name, wool_pos),
        BlockState::AIR
    );

    // 8. Verify JSON stats persisted cleanly across storage reopen
    let stats = bw.get_stats(alice).unwrap();
    assert_eq!(stats.wins, 1);
    assert_eq!(stats.beds_broken, 1);
    assert_eq!(stats.final_kills, 1);
    assert_eq!(stats.coins, 175); // 50 bed + 25 final kill + 100 win

    pm.disable_all();

    let json_path = dir.path().join("a05777mc-bedwars/data/bedwars_stats.json");
    let reopened = a05777mc_bedwars::stats::FileStatsStorage::open(json_path).unwrap();
    let lb = reopened.top_leaderboard(LeaderboardMetric::Wins, 10).unwrap();
    assert_eq!(lb[0].uuid, alice);
    assert_eq!(lb[0].value, 1);
}
#[test]
fn shop_permanent_armor_tool_downgrade_and_respawn() {
    let dir = tempfile::tempdir().unwrap();
    let (pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("shop_test");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "shop_test").unwrap();
    bw.join_arena(bob, "shop_test").unwrap();
    bw.force_start("shop_test").unwrap();

    // Give Alice plenty of currency
    mock.give_item(alice, ItemStack::new(Currency::Iron.item_id(), 64, 0));
    mock.give_item(alice, ItemStack::new(Currency::Gold.item_id(), 32, 0));
    mock.give_item(alice, ItemStack::new(Currency::Emerald.item_id(), 16, 0));

    // Open Shop GUI -> switch to Armor tab (slot 3) -> buy Diamond Armor (slot 21)
    bw.open_item_shop(alice).unwrap();
    let mut tab_armor = InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 3,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut tab_armor);

    let mut buy_dia_armor = InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 21,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut buy_dia_armor);
    assert_eq!(mock.get_player_slot(alice, 8).unwrap().item_id, 313); // Diamond Boots

    // Attempt downgrade to Chainmail (slot 19) -> blocked, boots stay Diamond!
    let mut buy_chain = InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 19,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut buy_chain);
    assert_eq!(mock.get_player_slot(alice, 8).unwrap().item_id, 313);

    // Switch to Tools tab (slot 4) -> buy Shears (slot 19) and Pickaxe 3x (Wood -> Iron -> Gold)
    let mut tab_tools = InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 4,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut tab_tools);
    for slot in [19, 20, 20, 20] {
        let mut click = InventoryClickEvent {
            uuid: alice,
            window_id: 1,
            slot,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut click);
    }
    assert!(mock
        .get_player_inventory(alice)
        .into_iter()
        .flatten()
        .any(|s| s.item_id == 285)); // Golden Pickaxe

    // Alice dies with her bed alive -> wait 5s (100 ticks) -> respawns with Diamond Armor, Shears, AND downgraded Iron Pickaxe (257)!
    let mut tick = 0_u64;
    let mut void_ev = PlayerMoveEvent {
        uuid: alice,
        from: Location::new(0.5, 40.0, 0.5, 0.0, 0.0, false),
        to: Location::new(0.5, 20.0, 0.5, 0.0, 0.0, false),
        cancelled: false,
    };
    pm.events().fire(&mut void_ev);
    tick_n(&pm, &mock, &mut tick, 105);

    assert_eq!(mock.get_player_slot(alice, 8).unwrap().item_id, 313); // Diamond Armor persisted!
    let inv = mock.get_player_inventory(alice);
    assert!(inv.iter().flatten().any(|s| s.item_id == 359)); // Shears persisted!
    assert!(inv.iter().flatten().any(|s| s.item_id == 257)); // Pickaxe downgraded Gold(3) -> Iron(2)!
}

#[test]
fn team_upgrades_fifo_traps_and_magic_milk() {
    let dir = tempfile::tempdir().unwrap();
    let (pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("traps");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "traps").unwrap();
    bw.join_arena(bob, "traps").unwrap();
    bw.force_start("traps").unwrap();

    mock.give_item(alice, ItemStack::new(Currency::Diamond.item_id(), 32, 0));
    bw.open_upgrades_shop(alice).unwrap();

    // Buy Maniac Miner (slot 12), Heal Pool (slot 14), and 3 FIFO traps: It's a Trap (28), Counter-Offensive (29), Alarm (30)
    for slot in [12, 14, 28, 29, 30, 31] {
        let mut click = InventoryClickEvent {
            uuid: alice,
            window_id: 2,
            slot,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut click);
    }
    let alice_team = bw.player_team(alice).unwrap();
    let snap = bw.get_arena("traps").unwrap();
    let ts = snap.teams.iter().find(|t| t.color == alice_team).unwrap();
    assert_eq!(ts.haste, 1);
    assert!(ts.heal_pool);
    assert_eq!(ts.trap_queue.len(), 3); // 4th trap (slot 31) rejected because queue max is 3

    // Bob drinks Magic Milk (335): right-click starts 32t drink animation (not instant),
    // then PlayerItemConsumeEvent grants 30s trap immunity -> trap does NOT trigger!
    let milk = ItemStack::new(335, 1, 0);
    mock.set_player_slot(bob, 36, Some(milk.clone()));
    let mut use_milk = PlayerInteractEvent {
        uuid: bob,
        item: Some(milk.clone()),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut use_milk);
    assert!(!use_milk.is_cancelled(), "Magic Milk must not instant-consume on right-click");
    let mut consume_milk = PlayerItemConsumeEvent {
        uuid: bob,
        slot: 36,
        item: milk,
        cancelled: false,
    };
    pm.events().fire(&mut consume_milk);
    assert!(consume_milk.is_cancelled(), "BedWars handles & consumes Magic Milk on consume");

    let alice_bed = cfg
        .teams
        .iter()
        .find(|t| t.color == alice_team)
        .unwrap()
        .bed_foot
        .to_block_pos();
    mock.teleport_player(
        bob,
        Location::new(
            f64::from(alice_bed.x),
            f64::from(alice_bed.y),
            f64::from(alice_bed.z),
            0.0,
            0.0,
            true,
        ),
    )
    .unwrap();
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 5);
    assert_eq!(
        bw.get_arena("traps")
            .unwrap()
            .teams
            .iter()
            .find(|t| t.color == alice_team)
            .unwrap()
            .trap_queue
            .len(),
        3
    );

    // Advance 600 ticks (30s) -> Magic Milk expires -> It's a Trap triggers first (FIFO)!
    tick_n(&pm, &mock, &mut tick, 600);
    assert_eq!(
        bw.get_arena("traps")
            .unwrap()
            .teams
            .iter()
            .find(|t| t.color == alice_team)
            .unwrap()
            .trap_queue
            .len(),
        2
    );
    assert!(mock.potion_effects(bob).contains_key(&15)); // Blindness from It's a Trap!

    // Advance past 10s trap cooldown -> Counter-Offensive triggers second!
    tick_n(&pm, &mock, &mut tick, 205);
    assert_eq!(
        bw.get_arena("traps")
            .unwrap()
            .teams
            .iter()
            .find(|t| t.color == alice_team)
            .unwrap()
            .trap_queue
            .len(),
        1
    );
    assert!(mock.potion_effects(alice).contains_key(&1)); // Speed I on defender!
}

#[test]
fn special_items_fireball_tnt_blastproof_bridge_egg_and_popup_tower() {
    let dir = tempfile::tempdir().unwrap();
    let (pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("items");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "items").unwrap();
    bw.join_arena(bob, "items").unwrap();
    bw.force_start("items").unwrap();

    // Place player wool AND blast-proof glass/obsidian near (5, 65, 0)
    let wool_pos = BlockPos::new(5, 65, 0);
    let glass_pos = BlockPos::new(5, 65, 1);
    let obs_pos = BlockPos::new(5, 65, -1);
    for (p, state) in [
        (wool_pos, BlockState::new(35, 14)),
        (glass_pos, BlockState::new(95, 14)),
        (obs_pos, BlockState::new(49, 0)),
    ] {
        let mut place = BlockPlaceEvent {
            uuid: alice,
            pos: p,
            placed_against: BlockPos::new(5, 64, 0),
            new_state: state,
            cancelled: false,
        };
        pm.events().fire(&mut place);
        mock.set_block_in(&cfg.world_name, p, state);
    }

    // Place Auto-TNT at (5, 66, 0) -> cancels static block place & spawns PrimedTNT entity (50, 52t fuse)
    let tnt_pos = BlockPos::new(5, 66, 0);
    mock.set_player_slot(alice, 36, Some(ItemStack::new(46, 1, 0)));
    let mut place_tnt = BlockPlaceEvent {
        uuid: alice,
        pos: tnt_pos,
        placed_against: wool_pos,
        new_state: BlockState::new(46, 0),
        cancelled: false,
    };
    pm.events().fire(&mut place_tnt);
    assert!(place_tnt.is_cancelled(), "Auto-TNT cancels static block placement and spawns PrimedTNT");
    assert!(mock.active_objects().values().any(|o| o.kind == 50));

    // Tick 52 ticks -> Auto-TNT detonates: wool is destroyed, blast-proof glass & obsidian survive!
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 53);
    assert_eq!(mock.get_block_in(&cfg.world_name, wool_pos), BlockState::AIR);
    assert_eq!(
        mock.get_block_in(&cfg.world_name, glass_pos),
        BlockState::new(95, 14)
    );
    assert_eq!(
        mock.get_block_in(&cfg.world_name, obs_pos),
        BlockState::new(49, 0)
    );
    assert!(!mock.detailed_explosions().is_empty());

    // Fireball right-click -> launches real flying fireball entity (63) hitting Bob in ~3-5 ticks!
    mock.teleport_player(bob, Location::new(1.0, 65.0, 4.0, 0.0, 0.0, true))
        .unwrap();
    mock.teleport_player(alice, Location::new(1.0, 65.0, 0.0, 0.0, 0.0, true))
        .unwrap();
    let fireball = ItemStack::new(385, 1, 0);
    mock.set_player_slot(alice, 36, Some(fireball.clone()));
    let mut use_fb = PlayerInteractEvent {
        uuid: alice,
        item: Some(fireball),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut use_fb);
    assert!(use_fb.is_cancelled());
    assert!(mock.active_objects().values().any(|o| o.kind == 63));
    tick_n(&pm, &mock, &mut tick, 5);
    assert!(!mock.anticheat_movement_exemptions().is_empty());

    // Bridge Egg -> launches flying egg (62) and places wool trail with 2-tick delay
    let egg = ItemStack::new(344, 1, 0);
    mock.set_player_slot(alice, 36, Some(egg.clone()));
    let mut use_egg = PlayerInteractEvent {
        uuid: alice,
        item: Some(egg),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut use_egg);
    tick_n(&pm, &mock, &mut tick, 12);

    // Pop-Up Tower at (30, 65, 30) -> builds progressively at 3 blocks/tick!
    mock.set_player_slot(alice, 36, Some(ItemStack::new(54, 1, 0)));
    let mut place_tower = BlockPlaceEvent {
        uuid: alice,
        pos: BlockPos::new(30, 65, 30),
        placed_against: BlockPos::new(30, 64, 30),
        new_state: BlockState::new(54, 0),
        cancelled: false,
    };
    pm.events().fire(&mut place_tower);
    assert!(place_tower.is_cancelled());
    tick_n(&pm, &mock, &mut tick, 40);
    // Forward-offset 5x5x6 tower along +Z (alice yaw=0) places side walls, top floor, & ladder at (30,65..=69,33)
    assert_eq!(
        mock.get_block_in(&cfg.world_name, BlockPos::new(32, 65, 30))
            .block_id(),
        35
    );
    assert_eq!(
        mock.get_block_in(&cfg.world_name, BlockPos::new(30, 65, 33))
            .block_id(),
        65
    );
}

#[test]
fn third_party_addon_extensions_and_party_hook() {
    let dir = tempfile::tempdir().unwrap();
    let (pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("addons");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg).unwrap();

    // 1. Custom CosmeticHook, ScoreboardProvider, PlaceholderProvider, TeamUpgrade, Trap, SpecialItem, PartyHook
    struct CustomCosmetic(Arc<AtomicUsize>);
    impl CosmeticHook for CustomCosmetic {
        fn on_kill_effect(&self, _: &str, _: Uuid, _: Uuid, _: Location, _: bool, _: &dyn ServerHandle) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        fn on_bed_break_effect(&self, _: &str, _: Uuid, _: TeamColor, _: Location, _: &dyn ServerHandle) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        fn on_victory_dance(&self, _: &str, _: &[Uuid], _: &str, _: &dyn ServerHandle) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    struct CustomScoreboard;
    impl ScoreboardProvider for CustomScoreboard {
        fn build_sidebar(
            &self,
            snap: &ArenaSnapshot,
            _: Uuid,
            _: Option<TeamColor>,
            _: u32,
            _: u32,
            _: u32,
        ) -> (String, Vec<String>) {
            ("CUSTOM BW".to_string(), vec![format!("Arena: {}", snap.id)])
        }
    }

    struct FixedParty(Vec<Uuid>);
    impl PartyHook for FixedParty {
        fn party_members(&self, u: Uuid) -> Option<Vec<Uuid>> {
            self.0.contains(&u).then(|| self.0.clone())
        }
        fn party_leader(&self, _: Uuid) -> Option<Uuid> {
            self.0.first().copied()
        }
    }

    struct CustomGrapple(Arc<AtomicUsize>);
    impl SpecialItemHandler for CustomGrapple {
        fn id(&self) -> &str {
            "grapple"
        }
        fn matches_item(&self, item: &ItemStack) -> bool {
            item.item_id == 346
        }
        fn on_use(&self, _: &str, _: Uuid, _: TeamColor, _: Location, _: &dyn ServerHandle) -> anyhow::Result<bool> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(false)
        }
    }

    struct CustomHealUpgrade;
    impl TeamUpgradeHandler for CustomHealUpgrade {
        fn definition(&self) -> CustomTeamUpgradeDef {
            CustomTeamUpgradeDef {
                id: "mega_forge".to_string(),
                display_name: "Mega Forge".to_string(),
                icon: ItemStack::new(264, 1, 0),
                slot: 20,
                max_level: 1,
                costs: vec![1],
                description: vec!["Addon upgrade".into()],
            }
        }
        fn on_apply(&self, _: &str, _: TeamColor, _: u8, players: &[Uuid], server: &dyn ServerHandle) -> anyhow::Result<()> {
            for &p in players {
                server.add_potion_effect(p, 5, 0, 100);
            }
            Ok(())
        }
    }

    struct CustomPlaceholders;
    impl PlaceholderProvider for CustomPlaceholders {
        fn resolve(&self, _: Uuid, placeholder: &str) -> Option<String> {
            (placeholder == "addon_rank").then(|| "MVP++".to_string())
        }
    }

    struct CustomTrap(Arc<AtomicUsize>);
    impl CustomTrapHandler for CustomTrap {
        fn id(&self) -> &str {
            "frost_trap"
        }
        fn display_name(&self) -> &str {
            "Frost Trap"
        }
        fn icon(&self) -> ItemStack {
            ItemStack::new(79, 1, 0)
        }
        fn description(&self) -> Vec<String> {
            vec!["Freezes intruder".into()]
        }
        fn on_trigger(&self, _: &str, _: TeamColor, _: Uuid, _: &[Uuid], _: &dyn ServerHandle) -> anyhow::Result<()> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    struct CustomCategory;
    impl ShopCategoryProvider for CustomCategory {
        fn category(&self, _: Uuid, _: TeamColor) -> ShopCategoryDef {
            ShopCategoryDef {
                id: "seasonal".into(),
                title: "Seasonal".into(),
                icon: ItemStack::new(388, 1, 0),
                slot: 8,
                items: vec![ShopItemDef {
                    id: "candy_cane".into(),
                    category_id: "seasonal".into(),
                    display_name: "Candy Cane".into(),
                    item: ItemStack::new(353, 1, 0),
                    currency: Currency::Iron,
                    cost: 5,
                    slot: Some(19),
                    lore: vec![],
                    team_colored: false,
                    permanent: false,
                }],
            }
        }
        fn on_purchase(&self, _: &str, _: Uuid, _: &str, _: &dyn ServerHandle) -> anyhow::Result<bool> {
            Ok(false)
        }
    }

    struct InMemStats(parking_lot::Mutex<std::collections::HashMap<Uuid, BedwarsPlayerStats>>);
    impl StatsStorageBackend for InMemStats {
        fn load_stats(&self, uuid: Uuid, username: &str) -> anyhow::Result<BedwarsPlayerStats> {
            let mut m = self.0.lock();
            Ok(m.entry(uuid)
                .or_insert_with(|| BedwarsPlayerStats::new(uuid, username))
                .clone())
        }
        fn save_stats(&self, stats: &BedwarsPlayerStats) -> anyhow::Result<()> {
            self.0.lock().insert(stats.uuid, stats.clone());
            Ok(())
        }
        fn top_leaderboard(&self, _: LeaderboardMetric, _: usize) -> anyhow::Result<Vec<LeaderboardEntry>> {
            Ok(Vec::new())
        }
    }

    let cosmetic_hits = Arc::new(AtomicUsize::new(0));
    let grapple_hits = Arc::new(AtomicUsize::new(0));
    let trap_hits = Arc::new(AtomicUsize::new(0));
    let shop_ev_hits = Arc::new(AtomicUsize::new(0));
    let seh = Arc::clone(&shop_ev_hits);
    pm.events()
        .register::<BedwarsShopPurchaseEvent, _>("addon", EventPriority::Monitor, move |_| {
            seh.fetch_add(1, Ordering::Relaxed);
        });

    bw.set_stats_storage(Arc::new(InMemStats(Default::default())));
    bw.register_placeholder_provider(Arc::new(CustomPlaceholders));
    bw.register_trap_handler(Arc::new(CustomTrap(Arc::clone(&trap_hits))));
    bw.register_shop_category(Arc::new(CustomCategory));
    bw.register_shop_item(ShopItemDef {
        id: "extra_wool".into(),
        category_id: "blocks".into(),
        display_name: "Extra Wool".into(),
        item: ItemStack::new(35, 8, 0),
        currency: Currency::Iron,
        cost: 2,
        slot: Some(28),
        lore: vec![],
        team_colored: true,
        permanent: false,
    });
    bw.register_cosmetic_hook(Arc::new(CustomCosmetic(Arc::clone(&cosmetic_hits))));
    bw.register_scoreboard_provider(Arc::new(CustomScoreboard));
    bw.register_special_item_handler(Arc::new(CustomGrapple(Arc::clone(&grapple_hits))));
    bw.register_team_upgrade(Arc::new(CustomHealUpgrade));

    let p1 = add_test_player(&mock, 1, "P1");
    let p2 = add_test_player(&mock, 2, "P2");
    let p3 = add_test_player(&mock, 3, "P3");
    bw.set_party_hook(Arc::new(FixedParty(vec![p1, p2])));

    bw.join_arena(p1, "addons").unwrap();
    bw.join_arena(p2, "addons").unwrap();
    bw.join_arena(p3, "addons").unwrap();
    bw.force_start("addons").unwrap();

    // Party hook put P1 & P2 on the SAME team, and P3 on the other team!
    assert_eq!(bw.player_team(p1), bw.player_team(p2));
    assert_ne!(bw.player_team(p1), bw.player_team(p3));

    // Clicking P1's own team Shop NPC entity (within <= 6.5 block reach) opens Shop GUI -> switch to Seasonal tab (8) -> buy Candy Cane (19)
    let p1_loc = mock.get_player(p1).unwrap().location;
    let shop_npc_id = mock
        .active_npcs()
        .into_iter()
        .filter(|(_, spec)| spec.id.contains(":shop:"))
        .min_by(|(_, a), (_, b)| {
            a.location
                .distance_squared(&p1_loc)
                .total_cmp(&b.location.distance_squared(&p1_loc))
        })
        .map(|(eid, _)| eid)
        .unwrap();
    mock.give_item(p1, ItemStack::new(Currency::Iron.item_id(), 10, 0));
    let mut npc_click = PlayerInteractEntityEvent {
        uuid: p1,
        target_entity_id: shop_npc_id,
        is_attack: false,
        npc_id: None,
        cancelled: false,
    };
    pm.events().fire(&mut npc_click);
    let mut tab8 = InventoryClickEvent {
        uuid: p1,
        window_id: 1,
        slot: 8,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut tab8);
    let mut buy_candy = InventoryClickEvent {
        uuid: p1,
        window_id: 1,
        slot: 19,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut buy_candy);
    assert_eq!(shop_ev_hits.load(Ordering::Relaxed), 1);

    // Reconnect grace flow: P2 disconnects with bed alive -> /bw rejoin returns P2 to match!
    let mut quit = PlayerQuitEvent {
        uuid: p2,
        username: "P2".into(),
        quit_message: None,
    };
    pm.events().fire(&mut quit);
    assert!(bw.player_arena(p2).is_none());
    assert_eq!(bw.rejoin_arena(p2).unwrap(), "addons");
    assert_eq!(bw.player_arena(p2).as_deref(), Some("addons"));

    // Tick 1s -> custom scoreboard renders
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 20);
    assert_eq!(mock.sidebar_scoreboard(p1).unwrap().0, "CUSTOM BW");

    // Custom SpecialItemHandler fires on Fishing Rod (346)
    let rod = ItemStack::new(346, 1, 0);
    let mut interact = PlayerInteractEvent {
        uuid: p1,
        item: Some(rod),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut interact);
    assert_eq!(grapple_hits.load(Ordering::Relaxed), 1);

    // Custom TeamUpgradeHandler fires when clicking slot 20 in upgrades GUI
    mock.give_item(p1, ItemStack::new(Currency::Diamond.item_id(), 4, 0));
    bw.open_upgrades_shop(p1).unwrap();
    let mut buy_addon_upg = InventoryClickEvent {
        uuid: p1,
        window_id: 2,
        slot: 20,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut buy_addon_upg);
    assert!(mock.potion_effects(p1).contains_key(&5));

    bw.leave_arena(p3).unwrap();
    let _ = cosmetic_hits.load(Ordering::Relaxed);
    let _ = trap_hits.load(Ordering::Relaxed);
}

fn find_bedwars_cdylib() -> PathBuf {
    let lib_name = format!(
        "{}a05777mc_bedwars.{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_EXTENSION
    );
    let exe = std::env::current_exe().unwrap();
    for ancestor in exe.ancestors() {
        let candidate = ancestor.join(&lib_name);
        if candidate.is_file() {
            return candidate;
        }
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    workspace_root.join("target/debug").join(lib_name)
}

#[test]
fn dynamic_cdylib_load_and_service_registry_interop() {
    let cdylib = find_bedwars_cdylib();
    assert!(
        cdylib.is_file(),
        "missing cdylib at {} (run `cargo build -p a05777mc-bedwars`)",
        cdylib.display()
    );
    let dir = tempfile::tempdir().unwrap();
    let mock = Arc::new(MockServerHandle::new());
    let server: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;

    let mut pm = PluginManager::new();
    let meta = pm.load_dynamic_file(&cdylib).unwrap();
    assert_eq!(meta.id, "a05777mc-bedwars");

    pm.enable_all(dir.path(), Arc::clone(&server)).unwrap();
    let bw = pm
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi must resolve across cdylib boundary");

    let cfg = test_arena_config("cdylib_arena");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg).unwrap();
    assert_eq!(bw.arenas().len(), 1);

    let p1 = add_test_player(&mock, 1, "Alice");
    let p2 = add_test_player(&mock, 2, "Bob");

    let perms = Arc::clone(pm.permissions()) as Arc<dyn PermissionProvider>;
    let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&server));
    assert_eq!(
        pm.commands().dispatch(
            CommandSender::Player {
                uuid: p1,
                name: "Alice".to_string()
            },
            "/bw join cdylib_arena",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee,
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    bw.join_arena(p2, "cdylib_arena").unwrap();
    bw.force_start("cdylib_arena").unwrap();
    assert_eq!(
        bw.get_arena("cdylib_arena").unwrap().state,
        ArenaState::Playing
    );

    pm.disable_all();
    assert!(pm.services().get::<Arc<dyn BedwarsApi>>().is_none());
    assert_eq!(pm.events().total_listeners(), 0);
    assert!(pm.commands().list_commands().is_empty());
    assert_eq!(pm.scheduler().pending_count(), 0);
}

#[test]
fn reentrant_world_change_and_event_callbacks_do_not_deadlock() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let dir = tempfile::tempdir().unwrap();
        let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
        mock.attach_event_bus(Arc::clone(pm.events()));
        mock.load_world("bw_lobby", dir.path(), "void").unwrap();

        let cfg = test_arena_config("reentrant");
        seed_arena_world(&mock, &cfg);
        bw.register_arena(cfg.clone()).unwrap();

        let alice = add_test_player(&mock, 1, "Alice");
        let bob = add_test_player(&mock, 2, "Bob");

        let world_change_hits = Arc::new(AtomicUsize::new(0));
        let lobby_transfers = Arc::new(AtomicUsize::new(0));
        let reset_hits = Arc::new(AtomicUsize::new(0));
        let end_hits = Arc::new(AtomicUsize::new(0));

        // Simulate LobbyPlugin synchronously calling BedwarsApi from PlayerWorldChangeEvent
        {
            let bw_cb = Arc::clone(&bw);
            let wc = Arc::clone(&world_change_hits);
            let lt = Arc::clone(&lobby_transfers);
            pm.events().register::<PlayerWorldChangeEvent, _>(
                "reentrancy_test",
                EventPriority::Monitor,
                move |ev| {
                    wc.fetch_add(1, Ordering::Relaxed);
                    let _ = bw_cb.total_playing();
                    let _ = bw_cb.online_in_mode(BedwarsMode::Doubles);
                    let _ = bw_cb.arenas();
                    let _ = bw_cb.get_arena("reentrant");
                    let _ = bw_cb.player_arena(ev.uuid);
                    let _ = bw_cb.player_team(ev.uuid);
                    let _ = bw_cb.get_stats(ev.uuid);
                    if ev.to_world == "bw_lobby" {
                        lt.fetch_add(1, Ordering::Relaxed);
                    }
                },
            );
        }

        // Simulate addon calling BedwarsApi from BedwarsGameEndEvent and PlayerDamageEvent
        {
            let bw_cb = Arc::clone(&bw);
            let eh = Arc::clone(&end_hits);
            pm.events().register::<BedwarsGameEndEvent, _>(
                "reentrancy_test",
                EventPriority::Monitor,
                move |_| {
                    eh.fetch_add(1, Ordering::Relaxed);
                    let _ = bw_cb.total_playing();
                    let _ = bw_cb.arenas();
                },
            );
        }
        {
            let bw_cb = Arc::clone(&bw);
            pm.events().register::<PlayerDamageEvent, _>(
                "reentrancy_test",
                EventPriority::Monitor,
                move |ev| {
                    let _ = bw_cb.player_team(ev.uuid);
                    let _ = bw_cb.total_playing();
                },
            );
        }

        // Re-entrantly join the same arena directly from BedwarsArenaResetEvent during tick()
        {
            let bw_cb = Arc::clone(&bw);
            let rh = Arc::clone(&reset_hits);
            pm.events().register::<BedwarsArenaResetEvent, _>(
                "reentrancy_test",
                EventPriority::Monitor,
                move |_| {
                    if rh.fetch_add(1, Ordering::Relaxed) == 0 {
                        let _ = bw_cb.total_playing();
                        let _ = bw_cb.arenas();
                        bw_cb.join_arena(alice, "reentrant").unwrap();
                    }
                },
            );
        }

        bw.join_arena(alice, "reentrant").unwrap();
        bw.join_arena(bob, "reentrant").unwrap();
        bw.force_start("reentrant").unwrap();

        let bob_team = bw.player_team(bob).unwrap();
        let bob_bed_foot = cfg
            .teams
            .iter()
            .find(|t| t.color == bob_team)
            .unwrap()
            .bed_foot
            .to_block_pos();

        let mut break_bed = BlockBreakEvent {
            uuid: alice,
            pos: bob_bed_foot,
            previous_state: BlockState::new(26, 0),
            cancelled: false,
        };
        pm.events().fire(&mut break_bed);
        assert!(!break_bed.is_cancelled());

        let mut hit = PlayerDamageEvent {
            uuid: bob,
            attacker: Some(alice),
            damage: 2.0,
            cause: DamageCause::Melee,
            cancelled: false,
        };
        pm.events().fire(&mut hit);
        let mut void_fall = PlayerMoveEvent {
            uuid: bob,
            from: Location::new(0.5, 40.0, 0.5, 0.0, 0.0, false),
            to: Location::new(0.5, 30.0, 0.5, 0.0, 0.0, false),
            cancelled: false,
        };
        pm.events().fire(&mut void_fall);

        let mut tick = 0_u64;
        tick_n(&pm, &mock, &mut tick, 120);

        assert_eq!(end_hits.load(Ordering::Relaxed), 1);
        assert_eq!(reset_hits.load(Ordering::Relaxed), 1);
        // BedwarsArenaResetEvent callback re-joined Alice into "reentrant"!
        assert_eq!(bw.player_arena(alice).as_deref(), Some("reentrant"));
        assert!(lobby_transfers.load(Ordering::Relaxed) >= 1);

        // Leave arena -> transfers Alice back to bw_lobby and fires PlayerWorldChangeEvent
        bw.leave_arena(alice).unwrap();
        assert!(bw.player_arena(alice).is_none());
        assert_eq!(bw.total_playing(), 0);
        assert!(world_change_hits.load(Ordering::Relaxed) >= 4);
        assert!(lobby_transfers.load(Ordering::Relaxed) >= 2);

        pm.disable_all();
        let _ = tx.send(());
    });

    rx.recv_timeout(std::time::Duration::from_secs(5))
        .expect("BedwarsApi re-entrant callbacks must not deadlock");
}

#[test]
fn lazy_world_loading_bw_list_pagination_and_chinese_ui() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, server, bw) = setup_plugin(dir.path());

    // Register 25 arenas WITHOUT calling mock.load_world(...)
    for i in 0..25 {
        let mut cfg = test_arena_config(&format!("map_{i:02}"));
        if i == 5 {
            cfg.mode = BedwarsMode::from_str_name("4v4");
            cfg.team_size = 4;
            cfg.max_players = 8;
        }
        bw.register_arena(cfg).unwrap();
    }
    assert_eq!(bw.arenas().len(), 25);
    assert_eq!(
        mock.world_names(),
        vec!["world".to_string()],
        "arenas must not eagerly load worlds on startup"
    );

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    let perms = Arc::clone(pm.permissions()) as Arc<dyn PermissionProvider>;
    let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&server));

    // `/bw list` paginates at 12 arenas per page + Chinese header
    let alice_sender = CommandSender::Player {
        uuid: alice,
        name: "Alice".to_string(),
    };
    assert_eq!(
        pm.commands().dispatch(
            alice_sender.clone(),
            "/bw list",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee.clone(),
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    let msgs_p1: Vec<String> = mock
        .sent_messages()
        .iter()
        .filter(|(u, _)| *u == alice)
        .map(|(_, c)| c.to_plain_text())
        .collect();
    assert!(msgs_p1.iter().any(|m| m.contains("共 25 张") && m.contains("第 1/3 页")));
    assert_eq!(msgs_p1.iter().filter(|m| m.contains("• map_")).count(), 12);

    // Page 3 has remaining 1 arena (`map_24`)
    assert_eq!(
        pm.commands().dispatch(
            alice_sender.clone(),
            "/bw list 3",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee.clone(),
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(_, c)| c.to_plain_text().contains("• map_24")));

    // `/bw join 4v4` joins `map_05` and lazily loads ONLY `world_map_05`
    assert_eq!(
        pm.commands().dispatch(
            alice_sender.clone(),
            "/bw join 4v4",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee.clone(),
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    assert_eq!(bw.player_arena(alice).as_deref(), Some("map_05"));
    let worlds_after_first = mock.world_names();
    assert_eq!(worlds_after_first.len(), 2);
    assert!(worlds_after_first.contains(&"world_map_05".to_string()));

    // `/bw join MaP_03` joins by case-insensitive arena ID and lazily loads ONLY `world_map_03`
    assert_eq!(
        pm.commands().dispatch(
            CommandSender::Player {
                uuid: bob,
                name: "Bob".to_string()
            },
            "/bw join MaP_03",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee,
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    assert_eq!(bw.player_arena(bob).as_deref(), Some("map_03"));
    assert_eq!(mock.world_names().len(), 3);

    // Check localized Chinese NPC names, Shop GUI title, Upgrades GUI title, and Sidebar
    assert!(mock
        .active_npcs()
        .iter()
        .any(|(_, n)| n.name == "§e§l物品商店"));
    assert!(mock
        .active_npcs()
        .iter()
        .any(|(_, n)| n.name == "§b§l团队升级"));

    let bob2 = add_test_player(&mock, 3, "Bob2");
    bw.join_arena(bob2, "map_05").unwrap();
    bw.force_start("map_05").unwrap();
    let mut cursor = 0_u64;
    tick_n(&pm, &mock, &mut cursor, 20);
    let sb = mock.sidebar_scoreboard(alice).unwrap();
    assert_eq!(sb.0, "§e§l起床战争");
    assert!(
        sb.1.len() <= 15,
        "playing scoreboard must fit within 15-line cap, got {} lines: {:?}",
        sb.1.len(),
        sb.1
    );
    assert!(sb.1.iter().any(|l| l.contains("击杀数")));
    assert!(
        sb.1.iter().any(|l| l == "§etest.rustmc.dev"),
        "playing scoreboard must display §etest.rustmc.dev, got: {:?}",
        sb.1
    );
    assert_eq!(
        sb.1.last().map(String::as_str),
        Some("§7by a05777"),
        "playing scoreboard last line must be §7by a05777, got: {:?}",
        sb.1
    );

    bw.open_item_shop(alice).unwrap();
    bw.open_upgrades_shop(alice).unwrap();
    let guis = mock.opened_guis();
    assert!(guis
        .iter()
        .any(|g| g.title.to_plain_text().contains("物品商店 - 快速购买")));
    assert!(guis
        .iter()
        .any(|g| g.title.to_plain_text().contains("团队升级与陷阱")));

    pm.disable_all();
}
#[test]
fn step1_addon_hooks_prefix_join_and_container_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut pm, mock, server, bw) = setup_plugin(tmp.path());
    let mut rush_cfg = test_arena_config("rush_custom");
    rush_cfg.mode = BedwarsMode::Custom("rush".into());
    rush_cfg.world_name = "arena_rush_custom".into();
    bw.register_arena(rush_cfg).unwrap();

    let mut normal_cfg = test_arena_config("bw_lighthouse");
    normal_cfg.mode = BedwarsMode::Solo;
    normal_cfg.world_name = "arena_bw_lighthouse".into();
    bw.register_arena(normal_cfg).unwrap();

    // Arena-scoped shop item ONLY in `rush_custom`
    bw.register_arena_shop_item(
        vec!["rush_custom".into()],
        ShopItemDef {
            id: "custom_charm".into(),
            category_id: "utility".into(),
            display_name: "自定义道具".into(),
            item: ItemStack::new(377, 1, 0),
            currency: Currency::Iron,
            cost: 1,
            slot: Some(32),
            lore: vec![],
            team_colored: false,
            permanent: false,
        },
    );

    let alice = add_test_player(&mock, 10, "Alice");
    let bob = add_test_player(&mock, 11, "Bob");

    // Prefix/mode join via `/bw join rush` -> joins `rush_custom`
    let perms: Arc<dyn PermissionProvider> =
        Arc::clone(pm.permissions()) as Arc<dyn PermissionProvider>;
    let res = pm.commands().dispatch(
        CommandSender::Player {
            uuid: alice,
            name: "Alice".into(),
        },
        "/bw join rush",
        Arc::clone(&server),
        perms,
        a05777mc_plugin::BungeeApi::new(Arc::clone(&server)),
    );
    assert!(matches!(res, a05777mc_plugin::CommandDispatchResult::Executed));
    assert_eq!(bw.player_arena(alice).as_deref(), Some("rush_custom"));

    // Prefix join via API (`join_by_prefix`)
    let joined_bw = bw.join_by_prefix(bob, "bw").unwrap();
    assert_eq!(joined_bw, "bw_lighthouse");

    let carol = add_test_player(&mock, 12, "Carol");
    bw.join_arena(carol, "rush_custom").unwrap();
    bw.force_start("rush_custom").unwrap();

    // Arena team beds & custom placed block tracking & rollback
    let beds = bw.arena_team_beds("rush_custom");
    assert_eq!(beds.len(), 2);
    let extra_pos = BlockPos::new(15, 70, 15);
    mock.set_block_in("arena_rush_custom", extra_pos, BlockState::new(5, 0));
    assert!(bw.register_placed_block("rush_custom", extra_pos));
    assert!(mock
        .deposit_to_chest("arena_rush_custom", BlockPos::new(1, 65, 1), ItemStack::new(265, 8, 0))
        .is_ok());
    assert!(mock
        .deposit_to_ender_chest(alice, ItemStack::new(266, 4, 0))
        .is_ok());

    // Forge rates override + upgrade level
    let active_team = bw.player_team(alice).unwrap();
    assert!(bw.set_team_forge_rates(
        "rush_custom",
        active_team,
        ForgeRatesOverride {
            iron_ticks: 10,
            iron_amount: 4,
            iron_cap: 120,
            gold_ticks: 20,
            gold_amount: 4,
            gold_cap: 80,
            emerald_ticks: Some(40),
            emerald_amount: 2,
            emerald_cap: 20,
        },
    ));
    assert!(bw.set_team_upgrade_level("rush_custom", active_team, "iron_forge", 4));
    assert!(bw.set_team_upgrade_level("rush_custom", active_team, "maniac_miner", 1));
    assert!(mock.potion_effects(alice).contains_key(&3));

    // Tick 10 times -> custom 10-tick iron forge spawns a physical drop of 4 Iron at team forge
    let mut cursor = 0_u64;
    tick_n(&pm, &mock, &mut cursor, 10);
    let forge_iron_dropped: i32 = mock
        .active_drops()
        .values()
        .filter(|d| d.world == "arena_rush_custom" && d.item.item_id == 265)
        .map(|d| i32::from(d.item.count))
        .sum();
    assert_eq!(forge_iron_dropped, 4);

    // Open shop in rush_custom vs bw_lighthouse -> only rush_custom exposes slot 37 (Quick Buy) & 32 (Utility)
    bw.open_item_shop(alice).unwrap();
    let rush_gui = mock.opened_guis().last().unwrap().clone();
    assert!(rush_gui.items.iter().any(|(s, st)| *s == 37 && st.item_id == 377));

    let dave = add_test_player(&mock, 13, "Dave");
    bw.join_arena(dave, "bw_lighthouse").unwrap();
    bw.force_start("bw_lighthouse").unwrap();
    bw.open_item_shop(dave).unwrap();
    let normal_gui = mock.opened_guis().last().unwrap().clone();
    assert!(normal_gui
        .items
        .iter()
        .all(|(s, st)| *s < 19 || st.item_id != 377));

    // Force stop -> rollback clears registered block, world chests, AND ender chests
    bw.force_stop("rush_custom").unwrap();
    assert_eq!(mock.get_block_in("arena_rush_custom", extra_pos), BlockState::AIR);
    assert!(mock
        .world_chest_contents("arena_rush_custom", BlockPos::new(1, 65, 1))
        .iter()
        .all(Option::is_none));
    assert!(mock.ender_chest_contents(alice).iter().all(Option::is_none));

    pm.disable_all();
}
#[test]
fn audit_fixes_lifecycle_combat_potions_shop_chat_and_reset() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let mut cfg = test_arena_config("audit_arena");
    cfg.diamond_generators[0].tier_override = Some(2);
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    // BW-01: 1 player in min_players=2 arena stays Waiting (no solo countdown start), 2nd starts countdown, leave cancels
    let p1 = add_test_player(&mock, 1, "Alice");
    let p2 = add_test_player(&mock, 2, "Bob");
    bw.join_arena(p1, "audit_arena").unwrap();
    assert_eq!(bw.get_arena("audit_arena").unwrap().state, ArenaState::Waiting);
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 20);
    // BW-21: waiting lobby sidebar scoreboard renders
    let wait_sb = mock
        .sidebar_scoreboard(p1)
        .expect("waiting lobby sidebar scoreboard must render");
    assert!(
        wait_sb.1.len() <= 15,
        "waiting scoreboard must fit within 15-line cap, got {} lines: {:?}",
        wait_sb.1.len(),
        wait_sb.1
    );
    assert!(
        wait_sb.1.iter().any(|l| l == "§etest.rustmc.dev"),
        "waiting scoreboard must display §etest.rustmc.dev, got: {:?}",
        wait_sb.1
    );
    assert_eq!(
        wait_sb.1.last().map(String::as_str),
        Some("§7by a05777"),
        "waiting scoreboard last line must be §7by a05777, got: {:?}",
        wait_sb.1
    );

    // BW-10: void fall in waiting lobby teleports back and cancels PlayerMoveEvent
    let mut lobby_void = PlayerMoveEvent {
        uuid: p1,
        from: Location::new(0.5, 45.0, 0.5, 0.0, 0.0, true),
        to: Location::new(0.5, 10.0, 0.5, 0.0, 0.0, true),
        cancelled: false,
    };
    pm.events().fire(&mut lobby_void);
    assert!(lobby_void.is_cancelled());

    bw.join_arena(p2, "audit_arena").unwrap();
    assert_eq!(bw.get_arena("audit_arena").unwrap().state, ArenaState::Starting);
    bw.leave_arena(p2).unwrap();
    assert_eq!(bw.get_arena("audit_arena").unwrap().state, ArenaState::Waiting);

    // BW-16: joining invalid arena does NOT leave old arena
    assert!(bw.join_arena(p1, "does_not_exist").is_err());
    assert_eq!(bw.player_arena(p1).as_deref(), Some("audit_arena"));

    // Start 2-player match
    bw.join_arena(p2, "audit_arena").unwrap();
    bw.force_start("audit_arena").unwrap();
    let p1_team = bw.player_team(p1).unwrap();
    let p2_team = bw.player_team(p2).unwrap();
    assert_ne!(p1_team, p2_team);

    // BW-11: team chat only delivers to sender's team, NOT enemy team
    let msgs_before = mock.sent_messages().len();
    let mut team_chat = a05777mc_plugin::PlayerChatEvent {
        uuid: p1,
        username: "Alice".to_string(),
        message: "rush mid".to_string(),
        formatted: None,
        cancelled: false,
    };
    pm.events().fire(&mut team_chat);
    assert!(team_chat.is_cancelled());
    let chat_slice = &mock.sent_messages()[msgs_before..];
    assert!(chat_slice.iter().any(|(u, m)| *u == p1 && m.to_plain_text().contains("rush mid")));
    assert!(!chat_slice.iter().any(|(u, m)| *u == p2 && m.to_plain_text().contains("rush mid")));

    // BW-04: Speed II (373:8226), Jump V (373:8203), Invisibility (373:8238) via authentic PlayerItemConsumeEvent + 600-tick auto expiry
    mock.set_player_slot(p1, 36, Some(ItemStack::new(373, 1, 8226)));
    let mut use_speed = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(373, 1, 8226)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut use_speed);
    assert!(!use_speed.is_cancelled());
    let mut consume_speed = PlayerItemConsumeEvent {
        uuid: p1,
        slot: 36,
        item: ItemStack::new(373, 1, 8226),
        cancelled: false,
    };
    pm.events().fire(&mut consume_speed);
    assert!(consume_speed.is_cancelled());
    assert!(mock.potion_effects(p1).contains_key(&1));

    mock.set_player_slot(p1, 36, Some(ItemStack::new(373, 1, 8203)));
    let mut consume_jump = PlayerItemConsumeEvent {
        uuid: p1,
        slot: 36,
        item: ItemStack::new(373, 1, 8203),
        cancelled: false,
    };
    pm.events().fire(&mut consume_jump);
    assert!(consume_jump.is_cancelled());
    assert!(mock.potion_effects(p1).contains_key(&8));

    mock.set_player_slot(p1, 36, Some(ItemStack::new(373, 1, 8238)));
    let mut consume_invis = PlayerItemConsumeEvent {
        uuid: p1,
        slot: 36,
        item: ItemStack::new(373, 1, 8238),
        cancelled: false,
    };
    pm.events().fire(&mut consume_invis);
    assert!(consume_invis.is_cancelled());
    assert!(mock.get_player(p1).unwrap().invisible);
    tick_n(&pm, &mock, &mut tick, 601);
    assert!(!mock.get_player(p1).unwrap().invisible);

    // BW-09: Auto-TNT spawns a PrimedTNT entity (cannot be 1-punch defused as static block) and detonates in 52 ticks
    let tnt_pos = BlockPos::new(10, 65, 10);
    mock.set_player_slot(p1, 36, Some(ItemStack::new(46, 1, 0)));
    let mut place_tnt = BlockPlaceEvent {
        uuid: p1,
        pos: tnt_pos,
        placed_against: BlockPos::new(10, 64, 10),
        new_state: BlockState::new(46, 0),
        cancelled: false,
    };
    pm.events().fire(&mut place_tnt);
    assert!(place_tnt.is_cancelled(), "Auto-TNT cancels static block place and spawns PrimedTNT");
    let expl_before = mock.detailed_explosions().len();
    tick_n(&pm, &mock, &mut tick, 53);
    assert_eq!(mock.detailed_explosions().len(), expl_before + 1, "PrimedTNT must detonate at 52 ticks");

    // BW-15: full inventory purchase refunds currency
    for s in 9..45 {
        mock.set_player_slot(p1, s, Some(ItemStack::new(1, 1, 0)));
    }
    mock.set_player_slot(p1, 36, Some(ItemStack::new(Currency::Iron.item_id(), 16, 0))); // stack > 4 iron stays occupied!
    bw.open_item_shop(p1).unwrap();
    let mut click_blocks_tab = InventoryClickEvent {
        uuid: p1,
        window_id: 1,
        slot: 1,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut click_blocks_tab);
    let mut click_wool = InventoryClickEvent {
        uuid: p1,
        window_id: 1,
        slot: 19,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut click_wool);
    assert_eq!(
        mock.get_player_slot(p1, 36).unwrap().count,
        16,
        "full inventory must refund iron"
    );

    // BW-12: Quick Buy Editor 2-step flow works in lobby too
    let p3 = add_test_player(&mock, 3, "Carol");
    bw.open_quick_buy_editor(p3).unwrap();
    let mut pick_catalog = InventoryClickEvent {
        uuid: p3,
        window_id: 3,
        slot: 36, // first palette slot
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut pick_catalog);
    let mut assign_qb = InventoryClickEvent {
        uuid: p3,
        window_id: 3,
        slot: 20, // reassign slot 20
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut assign_qb);
    assert!(bw.get_stats(p3).unwrap().quick_buy.contains_key(&20));

    // BW-20: kill drops > 64 iron completely (100 iron -> full 100 transferred)
    mock.clear_inventory(p2);
    mock.set_player_slot(p2, 36, Some(ItemStack::new(Currency::Iron.item_id(), 64, 0)));
    mock.set_player_slot(p2, 37, Some(ItemStack::new(Currency::Iron.item_id(), 36, 0)));
    mock.clear_inventory(p1);
    let mut hit_p2 = PlayerDamageEvent {
        uuid: p2,
        attacker: Some(p1),
        damage: 25.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut hit_p2);
    let p1_iron: i32 = mock
        .get_player_inventory(p1)
        .into_iter()
        .flatten()
        .filter(|s| s.item_id == Currency::Iron.item_id())
        .map(|s| i32::from(s.count))
        .sum();
    assert_eq!(p1_iron, 100);

    // BW-02: p2 disconnects -> p1 breaks p2 bed -> p2 cannot rejoin and match ends
    tick_n(&pm, &mock, &mut tick, 110); // let p2 respawn
    pm.events().fire(&mut PlayerQuitEvent {
        uuid: p2,
        username: "Bob".to_string(),
        quit_message: None,
    });
    let p2_foot = cfg.teams.iter().find(|t| t.color == p2_team).unwrap().bed_foot.to_block_pos();
    let mut break_bed = BlockBreakEvent {
        uuid: p1,
        pos: p2_foot,
        previous_state: BlockState::new(26, 0),
        cancelled: false,
    };
    pm.events().fire(&mut break_bed);
    assert!(!break_bed.is_cancelled());
    assert!(bw.rejoin_arena(p2).is_err(), "cannot rejoin after bed destroyed");
    assert_eq!(bw.get_arena("audit_arena").unwrap().state, ArenaState::Ending);

    // BW-06 & BW-13 & BW-17: corrupt stats backed up + disable rolls back active/ending arena
    let corrupt_path = dir.path().join("corrupt_stats.json");
    std::fs::write(&corrupt_path, "{broken json").unwrap();
    let _recovered = a05777mc_bedwars::stats::FileStatsStorage::open(&corrupt_path).unwrap();
    assert!(!corrupt_path.exists(), "corrupt stats file must be moved aside as backup");
    assert!(std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().contains(".corrupt.")));

    pm.disable_all();
    assert!(mock.tablist_team_removals().iter().any(|(_, t, _)| t.starts_with("bw_")));
}

#[test]
fn rich_shop_upgrades_quickbuy_armor_potions_and_npc_holograms() {
    use a05777mc_bedwars::shop::{enchant_player_swords, equip_team_armor_with_prot};
    use a05777mc_bedwars::special_items::classify_special_item;
    use a05777mc_bedwars_api::SpecialItemKind;

    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("polish_test");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg).unwrap();

    // Register arena-scoped addon item (custom_utility_charm) and a custom ShopCategoryProvider with slot: None (BUG-BW8)
    bw.register_arena_shop_item(
        vec!["polish_test".into()],
        ShopItemDef {
            id: "custom_utility_charm".into(),
            category_id: "utility".into(),
            display_name: "自定义扩展道具".into(),
            item: ItemStack::new(377, 1, 0)
                .with_display("§d§l自定义扩展道具", ["§7测试扩展道具的商店展示与购买"]),
            currency: Currency::Iron,
            cost: 1,
            slot: Some(32),
            lore: vec!["§7测试扩展道具的商店展示与购买".into()],
            team_colored: false,
            permanent: false,
        },
    );

    struct AutoSlotCategory;
    impl ShopCategoryProvider for AutoSlotCategory {
        fn category(&self, _: Uuid, _: TeamColor) -> ShopCategoryDef {
            ShopCategoryDef {
                id: "custom_auto".into(),
                title: "限定商店".into(),
                icon: ItemStack::new(388, 1, 0),
                slot: 8,
                items: vec![ShopItemDef {
                    id: "auto_item".into(),
                    category_id: "custom_auto".into(),
                    display_name: "自动槽位道具".into(),
                    item: ItemStack::new(353, 1, 0),
                    currency: Currency::Iron,
                    cost: 2,
                    slot: None, // BUG-BW8: must be auto-assigned & clickable!
                    lore: vec!["自定义说明".into()],
                    team_colored: false,
                    permanent: false,
                }],
            }
        }
        fn on_purchase(&self, _: &str, _: Uuid, _: &str, _: &dyn ServerHandle) -> anyhow::Result<bool> {
            Ok(false)
        }
    }
    bw.register_shop_category(Arc::new(AutoSlotCategory));

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "polish_test").unwrap();
    bw.join_arena(bob, "polish_test").unwrap();
    bw.force_start("polish_test").unwrap();

    // 1. Verify NPC holograms spawned for Item Shop and Team Upgrades
    let holos = mock.active_holograms();
    assert!(
        holos.values().any(|line| line == "§e§l物品商店"),
        "expected Item Shop hologram title"
    );
    assert!(
        holos.values().any(|line| line == "§7右键打开商店"),
        "expected Item Shop hologram subtitle"
    );
    assert!(
        holos.values().any(|line| line == "§b§l团队升级"),
        "expected Team Upgrades hologram title"
    );
    assert!(
        holos.values().any(|line| line == "§7右键打开升级与陷阱"),
        "expected Team Upgrades hologram subtitle"
    );

    // 2. Verify team leather armor dyeing, unbreakable flag, and non-destructive Protection enchanting
    let alice_team = bw.player_team(alice).unwrap();
    for slot in 5..=8 {
        let piece = mock.get_player_slot(alice, slot).expect("armor piece equipped");
        assert_eq!(
            piece.leather_color(),
            Some(alice_team.leather_rgb()),
            "leather armor slot {slot} must be dyed to team RGB"
        );
        assert!(piece.is_unbreakable(), "armor slot {slot} must be Unbreakable");
    }
    equip_team_armor_with_prot(mock.as_ref(), alice, alice_team, 0, 3);
    for slot in 5..=8 {
        let piece = mock.get_player_slot(alice, slot).unwrap();
        assert_eq!(
            piece.leather_color(),
            Some(alice_team.leather_rgb()),
            "Protection upgrade must preserve leather dye color"
        );
        assert!(piece.is_unbreakable());
        assert!(piece.enchants().contains(&(0, 3)));
    }

    // 3. Verify Sharpness preserves existing sword NBT via with_merged_enchants
    let custom_sword = ItemStack::new(267, 1, 0)
        .with_display("§b自定义铁剑", ["§7保留此说明"])
        .with_unbreakable(true)
        .with_enchants(&[(19, 1)]);
    mock.set_player_slot(alice, 36, Some(custom_sword));
    enchant_player_swords(mock.as_ref(), alice, 1);
    let after_sword = mock.get_player_slot(alice, 36).unwrap();
    assert_eq!(after_sword.display_name().as_deref(), Some("§b自定义铁剑"));
    assert!(after_sword.is_unbreakable());
    assert!(after_sword.enchants().contains(&(19, 1)));
    assert!(after_sword.enchants().contains(&(16, 1)));

    // 4. Open every BedWars shop category (0..=8) and verify custom Chinese names, lore, and lime indicator
    mock.give_item(alice, ItemStack::new(Currency::Iron.item_id(), 64, 0));
    mock.give_item(alice, ItemStack::new(Currency::Gold.item_id(), 64, 0));
    mock.give_item(alice, ItemStack::new(Currency::Emerald.item_id(), 16, 0));
    bw.open_item_shop(alice).unwrap();

    for tab_slot in 0..=8usize {
        if tab_slot > 0 {
            let mut switch = InventoryClickEvent {
                uuid: alice,
                window_id: 1,
                slot: tab_slot as i16,
                button: 0,
                mode: 0,
                clicked_item: None,
                cancelled: false,
            };
            pm.events().fire(&mut switch);
        }
        let gui = mock.opened_guis().last().unwrap().clone();
        // Every single item in the GUI must have a custom display_name and colored lore
        for (slot, stack) in &gui.items {
            let name = stack
                .display_name()
                .unwrap_or_else(|| panic!("tab {tab_slot} slot {slot} missing display_name"));
            assert!(!name.is_empty(), "tab {tab_slot} slot {slot} empty display_name");
            let lore = stack.lore();
            assert!(!lore.is_empty(), "tab {tab_slot} slot {slot} missing lore");
            assert!(
                lore.iter().any(|l| l.contains('§')),
                "tab {tab_slot} slot {slot} lore should be colored: {lore:?}"
            );
        }
        // Separator row must have lime pane (160:5) directly beneath active tab_slot and gray (160:7) elsewhere
        for sep_slot in 9..18usize {
            let (_, pane) = gui
                .items
                .iter()
                .find(|(s, _)| *s == sep_slot)
                .unwrap_or_else(|| panic!("missing separator pane at slot {sep_slot}"));
            assert_eq!(pane.item_id, 160);
            if sep_slot == 9 + tab_slot {
                assert_eq!(pane.damage, 5, "active tab {tab_slot} must have lime pane at {sep_slot}");
            } else {
                assert_eq!(pane.damage, 7, "inactive separator at {sep_slot} must be gray pane");
            }
        }

        // Potions tab (slot 6): verify CustomPotionEffects and canonical 8206 for invisibility
        if tab_slot == 6 {
            for (pslot, expected_dmg, expected_eff_id) in [(19, 8226, 1), (20, 8203, 8), (21, 8206, 14)] {
                let (_, pot) = gui.items.iter().find(|(s, _)| *s == pslot).unwrap();
                assert_eq!(pot.item_id, 373);
                assert_eq!(pot.damage, expected_dmg);
                let nbt = pot.nbt_compound().expect("potion must have NBT");
                let effects = nbt
                    .get_list("CustomPotionEffects")
                    .expect("potion must carry CustomPotionEffects");
                assert_eq!(effects.len(), 1);
                let eff_id = effects[0]
                    .as_compound()
                    .and_then(|c| c.get_byte("Id"))
                    .expect("effect Id");
                assert_eq!(eff_id, expected_eff_id);
            }
        }

        // Utility tab (slot 7): verify addon custom_utility_charm has custom Chinese display & lore
        if tab_slot == 7 {
            let (_, charm) = gui.items.iter().find(|(s, _)| *s == 32).unwrap();
            assert_eq!(charm.item_id, 377);
            assert!(charm.display_name().unwrap().contains("自定义扩展道具"));
            assert!(charm.lore().iter().any(|l| l.contains("测试扩展道具的商店展示与购买")));
        }

        // Custom auto-slot category tab (slot 8): verify BUG-BW8 auto-assigned item is clickable & purchasable
        if tab_slot == 8 {
            let (_, auto_stack) = gui.items.iter().find(|(s, _)| *s == 19).unwrap();
            assert_eq!(auto_stack.item_id, 353);
            assert!(auto_stack.display_name().unwrap().contains("自动槽位道具"));
            let mut buy_auto = InventoryClickEvent {
                uuid: alice,
                window_id: 1,
                slot: 19,
                button: 0,
                mode: 0,
                clicked_item: None,
                cancelled: false,
            };
            pm.events().fire(&mut buy_auto);
            assert!(
                mock.get_player_inventory(alice)
                    .into_iter()
                    .flatten()
                    .any(|s| s.item_id == 353),
                "BUG-BW8: custom category item with slot: None must be purchasable"
            );
        }
    }

    // Verify classify_special_item accepts both 8206 and 8238 for invisibility, and 383:99 / 383:56 for Dream Defender
    assert_eq!(
        classify_special_item(&ItemStack::new(373, 1, 8206)),
        Some(SpecialItemKind::InvisibilityPotion)
    );
    assert_eq!(
        classify_special_item(&ItemStack::new(373, 1, 8238)),
        Some(SpecialItemKind::InvisibilityPotion)
    );
    assert_eq!(
        classify_special_item(&ItemStack::new(383, 1, 99)),
        Some(SpecialItemKind::DreamDefender)
    );
    assert_eq!(
        classify_special_item(&ItemStack::new(383, 1, 56)),
        Some(SpecialItemKind::DreamDefender)
    );

    // 5. Upgrades GUI: verify every upgrade, trap icon fixes (29=Feather 288, 31=Iron Pickaxe 257),
    // trap queue indicators, and count <= max_stack_size() even after maxing upgrades
    mock.give_item(alice, ItemStack::new(Currency::Diamond.item_id(), 64, 0));
    bw.open_upgrades_shop(alice).unwrap();
    // Buy Reinforced Armor x3 (slot 11) and 1 trap (slot 29)
    for slot in [11, 11, 11, 29] {
        let mut click = InventoryClickEvent {
            uuid: alice,
            window_id: 2,
            slot,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut click);
    }
    let upg_gui = mock.opened_guis().last().unwrap().clone();
    assert_eq!(upg_gui.window_id, 2);
    let (_, trap_counter) = upg_gui.items.iter().find(|(s, _)| *s == 29).unwrap();
    assert_eq!(trap_counter.item_id, 288, "Counter-Offensive trap must use Feather (288)");
    let (_, trap_fatigue) = upg_gui.items.iter().find(|(s, _)| *s == 31).unwrap();
    assert_eq!(trap_fatigue.item_id, 257, "Miner Fatigue trap must use Iron Pickaxe (257)");
    for (slot, stack) in &upg_gui.items {
        assert!(
            stack.count <= stack.max_stack_size(),
            "upgrades slot {slot} item {} has invalid stack count {} > max {}",
            stack.item_id,
            stack.count,
            stack.max_stack_size()
        );
        assert!(
            stack.display_name().is_some(),
            "upgrades slot {slot} must have display_name"
        );
        assert!(
            !stack.lore().is_empty(),
            "upgrades slot {slot} must have lore"
        );
    }
    let (_, q0) = upg_gui.items.iter().find(|(s, _)| *s == 48).unwrap();
    assert_eq!(q0.item_id, 351);
    assert!(q0.display_name().unwrap().contains("反攻陷阱"));
    let (_, q1) = upg_gui.items.iter().find(|(s, _)| *s == 49).unwrap();
    assert_eq!(q1.item_id, 160);
    assert!(q1.display_name().unwrap().contains("未部署"));

    // 6. Quick Buy Editor GUI: verify every slot (paper, red dye, empty panes, items, next/prev arrows) is named
    bw.open_quick_buy_editor(alice).unwrap();
    let qb_gui_initial = mock.opened_guis().last().unwrap().clone();
    assert_eq!(qb_gui_initial.window_id, 3);
    assert!(qb_gui_initial.items.iter().any(|(s, st)| *s == 4 && st.item_id == 339));
    assert!(qb_gui_initial.items.iter().any(|(s, st)| *s == 8 && st.item_id == 351));
    assert!(qb_gui_initial.items.iter().any(|(s, st)| *s == 53 && st.item_id == 262));
    for (slot, stack) in &qb_gui_initial.items {
        assert!(
            stack.display_name().is_some(),
            "quick buy initial slot {slot} missing display_name"
        );
        assert!(!stack.lore().is_empty(), "quick buy initial slot {slot} missing lore");
    }

    // Clear slot 19 so empty red glass pane (160:14) appears, select palette slot 36, and page to page 2 (prev arrow 45)
    for click_slot in [19_i16, 36, 53] {
        let mut click = InventoryClickEvent {
            uuid: alice,
            window_id: 3,
            slot: click_slot,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut click);
    }
    let qb_gui_p2 = mock.opened_guis().last().unwrap().clone();
    assert!(qb_gui_p2.items.iter().any(|(s, st)| *s == 19 && st.item_id == 160 && st.damage == 14));
    assert!(qb_gui_p2.items.iter().any(|(s, st)| *s == 45 && st.item_id == 262));
    for (slot, stack) in &qb_gui_p2.items {
        assert!(
            stack.display_name().is_some(),
            "quick buy page 2 slot {slot} missing display_name"
        );
        assert!(!stack.lore().is_empty(), "quick buy page 2 slot {slot} missing lore");
    }

    // 7. Disabling plugin must despawn all NPC and generator holograms cleanly
    pm.disable_all();
    assert!(
        mock.active_holograms().is_empty(),
        "all BedWars NPC & generator holograms must be despawned on disable"
    );
}

#[test]
fn gameplay_hardening_potions_ender_chest_kb_zones_chests_lobby_and_arena_names() {
    use a05777mc_bedwars::special_items::ArenaBlockTracker;

    // 1. ArenaBlockTracker::record_change(by_player = false) removes player-placed mark
    let mut tracker = ArenaBlockTracker::new();
    let p = BlockPos::new(10, 65, 10);
    tracker.record_change(p, BlockState::AIR, true);
    assert!(tracker.is_player_placed(p));
    tracker.record_change(p, BlockState::new(35, 14), false);
    assert!(!tracker.is_player_placed(p));

    // 2. Verify ALL workspace arena TOMLs fit within 1.8.9 40-char UpdateScore entry limit
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let arenas_dir = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("config/bedwars/arenas");
    let mut checked_arenas = 0usize;
    for entry in std::fs::read_dir(&arenas_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("toml") {
            continue;
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        let cfg: ArenaConfig = toml::from_str(&raw).unwrap();
        let scoreboard_line = format!("§f地图：§a{}", cfg.display_name);
        let utf16_len = scoreboard_line.encode_utf16().count();
        assert!(
            utf16_len <= 40,
            "{} display_name '{}' produces {utf16_len}-char scoreboard line (> 40)",
            path.display(),
            cfg.display_name
        );
        checked_arenas += 1;
    }
    assert_eq!(checked_arenas, 36, "expected 36 original arena TOMLs, checked {checked_arenas}");

    // 3. Full match hardening checks
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    mock.load_world("bw_lobby", dir.path(), "void").unwrap();
    let cfg = test_arena_config("harden");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");

    // Smuggling check: pre-fill Alice's ender chest BEFORE joining arena -> must be cleared on join!
    mock.set_ender_chest_slot(alice, 0, Some(ItemStack::new(264, 64, 0)));
    bw.join_arena(alice, "harden").unwrap();
    assert!(
        mock.ender_chest_contents(alice).iter().all(Option::is_none),
        "personal ender chest must be cleared on arena join"
    );

    // Waiting state chest & ender chest interaction must be blocked
    let wait_chest = BlockPos::new(0, 115, 1);
    let wait_echest = BlockPos::new(0, 115, 2);
    mock.set_block_in(&cfg.world_name, wait_chest, BlockState::new(54, 0));
    mock.set_block_in(&cfg.world_name, wait_echest, BlockState::new(130, 0));
    for pos in [wait_chest, wait_echest] {
        let mut click = PlayerInteractEvent {
            uuid: alice,
            item: None,
            clicked_block: Some(pos),
            face: Some(a05777mc_types::Direction::Up),
            is_right_click: true,
            cancelled: false,
        };
        pm.events().fire(&mut click);
        assert!(click.is_cancelled(), "chest/ender chest must be blocked in Waiting state");
    }

    bw.join_arena(bob, "harden").unwrap();
    bw.force_start("harden").unwrap();
    let alice_team = bw.player_team(alice).unwrap();
    let bob_team = bw.player_team(bob).unwrap();
    let alice_team_cfg = cfg.teams.iter().find(|t| t.color == alice_team).unwrap();
    let bob_team_cfg = cfg.teams.iter().find(|t| t.color == bob_team).unwrap();

    // Protected zones: cannot place within 1.5 blocks of shop_npc, upgrade_npc, diamond/emerald generators
    for protected_loc in [
        alice_team_cfg.shop_npc.to_location(),
        alice_team_cfg.upgrade_npc.to_location(),
        cfg.diamond_generators[0].to_location(),
        cfg.emerald_generators[0].to_location(),
    ] {
        let bp = protected_loc.block_pos();
        let mut place = BlockPlaceEvent {
            uuid: alice,
            pos: bp,
            placed_against: BlockPos::new(bp.x, bp.y - 1, bp.z),
            new_state: BlockState::new(35, alice_team.wool_meta()),
            cancelled: false,
        };
        pm.events().fire(&mut place);
        assert!(
            place.is_cancelled(),
            "block placement at protected NPC/generator pos {bp:?} must be cancelled"
        );
    }

    // Enemy team chest blocked while enemy team is alive, own chest & ender chest allowed
    let enemy_chest = BlockPos::new(
        bob_team_cfg.spawn.x.floor() as i32 + 1,
        bob_team_cfg.spawn.y.floor() as i32,
        bob_team_cfg.spawn.z.floor() as i32,
    );
    let own_chest = BlockPos::new(
        alice_team_cfg.spawn.x.floor() as i32 + 1,
        alice_team_cfg.spawn.y.floor() as i32,
        alice_team_cfg.spawn.z.floor() as i32,
    );
    let echest = BlockPos::new(
        alice_team_cfg.spawn.x.floor() as i32 - 1,
        alice_team_cfg.spawn.y.floor() as i32,
        alice_team_cfg.spawn.z.floor() as i32,
    );
    mock.set_block_in(&cfg.world_name, enemy_chest, BlockState::new(54, 0));
    mock.set_block_in(&cfg.world_name, own_chest, BlockState::new(54, 0));
    mock.set_block_in(&cfg.world_name, echest, BlockState::new(130, 0));

    let mut open_enemy = PlayerInteractEvent {
        uuid: alice,
        item: None,
        clicked_block: Some(enemy_chest),
        face: Some(a05777mc_types::Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut open_enemy);
    assert!(open_enemy.is_cancelled(), "enemy chest must be blocked while team alive");

    let mut open_own = PlayerInteractEvent {
        uuid: alice,
        item: None,
        clicked_block: Some(own_chest),
        face: Some(a05777mc_types::Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut open_own);
    assert!(!open_own.is_cancelled(), "own team chest must be allowed");

    let mut open_ec = PlayerInteractEvent {
        uuid: alice,
        item: None,
        clicked_block: Some(echest),
        face: Some(a05777mc_types::Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut open_ec);
    assert!(!open_ec.is_cancelled(), "ender chest must be allowed during match");

    // Knockback Stick: non-lethal applies velocity without double KB registration; lethal skips KB
    mock.clear_recorded();
    mock.set_player_slot(
        alice,
        36,
        Some(ItemStack::new(280, 1, 0).with_enchants(&[(19, 1)])),
    );
    let mut non_lethal = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 2.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut non_lethal);
    assert_eq!(mock.velocities().len(), 1);
    assert!(mock.anticheat_knockbacks().is_empty());
    assert!(mock.anticheat_exemptions().is_empty());

    // Potion effects cleared on death, Maniac Miner Haste (3) re-applied on respawn!
    bw.set_team_upgrade_level("harden", bob_team, "maniac_miner", 2);
    for eff in [1_i8, 2, 4, 8, 10, 14, 15, 22] {
        mock.add_potion_effect(bob, eff, 0, 600);
    }
    assert!(mock.potion_effects(bob).contains_key(&3));
    mock.clear_recorded();
    let mut lethal = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 30.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut lethal);
    assert!(
        mock.velocities().is_empty(),
        "lethal KB stick hit must NOT push spectator-bound victim"
    );
    assert!(
        mock.potion_effects(bob).is_empty(),
        "all BedWars potion effects must be cleared on death, left: {:?}",
        mock.potion_effects(bob)
    );

    // Tick 105 ticks -> Bob respawns and regains Maniac Miner Haste II (effect 3, amp 1), NOT Speed/Jump
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 105);
    let respawn_effects = mock.potion_effects(bob);
    assert_eq!(respawn_effects.get(&3).map(|(amp, _)| *amp), Some(1));
    assert!(!respawn_effects.contains_key(&1));
    assert!(!respawn_effects.contains_key(&8));

    // Leaving arena clears ALL potion effects and returns to lobby with yaw = 180.0
    for eff in [1_i8, 2, 3, 4, 8, 10, 14, 15, 22] {
        mock.add_potion_effect(bob, eff, 0, 600);
    }
    mock.clear_recorded();
    bw.leave_arena(bob).unwrap();
    assert!(
        mock.potion_effects(bob).is_empty(),
        "leave_arena must clear all BedWars potion effects"
    );
    let lobby_tp = mock
        .world_transfers()
        .into_iter()
        .find(|(u, w, _)| *u == bob && w == "bw_lobby")
        .expect("bob transferred to bw_lobby");
    assert!((lobby_tp.2.yaw - 180.0).abs() < 1e-3);

    // Arena reset clears ALL potion effects on remaining players too
    for eff in [1_i8, 2, 3, 4, 8, 10, 14, 15, 22] {
        mock.add_potion_effect(alice, eff, 0, 600);
    }
    bw.force_stop("harden").unwrap();
    assert!(
        mock.potion_effects(alice).is_empty(),
        "arena reset must clear all BedWars potion effects"
    );

    pm.disable_all();
}

#[test]
fn fireball_flying_deflection_jump_occlusion_and_teammate_immunity() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("fb_arena");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    // Doubles: 3 players -> two teammates + one enemy
    let p1 = add_test_player(&mock, 1, "Alice");
    let p2 = add_test_player(&mock, 2, "Ally");
    let p3 = add_test_player(&mock, 3, "Enemy");
    bw.join_arena(p1, "fb_arena").unwrap();
    bw.join_arena(p2, "fb_arena").unwrap();
    bw.join_arena(p3, "fb_arena").unwrap();
    bw.force_start("fb_arena").unwrap();

    // Identify two teammates (shooter + ally) and the solo enemy
    let t1 = bw.player_team(p1).unwrap();
    let t2 = bw.player_team(p2).unwrap();
    let t3 = bw.player_team(p3).unwrap();
    let (shooter, ally, enemy) = if t1 == t2 {
        (p1, p2, p3)
    } else if t1 == t3 {
        (p1, p3, p2)
    } else {
        (p2, p3, p1)
    };
    assert_eq!(bw.player_team(shooter), bw.player_team(ally));
    assert_ne!(bw.player_team(shooter), bw.player_team(enemy));

    // Place a solid wall at z = 25 for long-range check (> 20 blocks flight in empty air)
    mock.set_block_in(&cfg.world_name, BlockPos::new(0, 66, 25), BlockState::new(1, 0));
    mock.teleport_player(shooter, Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true))
        .unwrap();
    mock.teleport_player(ally, Location::new(0.5, 65.0, 2.5, 0.0, 0.0, true))
        .unwrap(); // teammate directly in line of fire must NOT body-block!
    mock.teleport_player(enemy, Location::new(50.0, 65.0, 50.0, 0.0, 0.0, true))
        .unwrap();

    mock.set_player_slot(shooter, 36, Some(ItemStack::new(385, 3, 0)));
    let mut launch1 = PlayerInteractEvent {
        uuid: shooter,
        item: Some(ItemStack::new(385, 3, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut launch1);
    assert!(launch1.is_cancelled());
    assert!(mock.sounds().iter().any(|s| s.sound == "mob.ghast.fireball"));

    // Immediate second fireball within 10-tick cooldown is blocked without consuming item
    assert_eq!(mock.get_player_slot(shooter, 36).unwrap().count, 2);
    let mut launch_cd = PlayerInteractEvent {
        uuid: shooter,
        item: Some(ItemStack::new(385, 2, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut launch_cd);
    assert!(launch_cd.is_cancelled());
    assert_eq!(mock.get_player_slot(shooter, 36).unwrap().count, 2, "10t cooldown must block throw");

    // Tick 10 ticks -> fireball flew > 12 blocks past teammate WITHOUT detonating!
    let mut tick = 0_u64;
    let expl_before = mock.detailed_explosions().len();
    tick_n(&pm, &mock, &mut tick, 10);
    assert_eq!(
        mock.detailed_explosions().len(),
        expl_before,
        "fireball must fly through empty air & past teammates without premature detonation"
    );
    assert!(mock.active_objects().values().any(|o| o.kind == 63));
    assert!(
        mock.particles().iter().any(|p| p.1 == 26),
        "flying fireball must emit smoke/flame trail particles"
    );

    // Deflection! Put enemy within 6.5 blocks of flying fireball facing back toward shooter (-Z, yaw=180)
    let fb_obj = mock
        .active_objects()
        .values()
        .find(|o| o.kind == 63)
        .unwrap()
        .clone();
    mock.teleport_player(
        enemy,
        Location::new(fb_obj.location.x, fb_obj.location.y - 1.0, fb_obj.location.z + 2.0, 180.0, 0.0, true),
    )
    .unwrap();
    let mut deflect = PlayerInteractEntityEvent {
        uuid: enemy,
        target_entity_id: fb_obj.entity_id,
        is_attack: true,
        npc_id: None,
        cancelled: false,
    };
    pm.events().fire(&mut deflect);
    assert!(deflect.is_cancelled(), "punching incoming fireball must deflect and cancel event");
    assert!(
        mock.entity_velocities()
            .iter()
            .any(|v| v.entity_id == fb_obj.entity_id && v.vz < -1.0),
        "deflected fireball must reverse velocity along attacker look vector"
    );
    // Tick until deflected fireball returns and impacts original shooter
    tick_n(&pm, &mock, &mut tick, 20);
    assert!(mock.detailed_explosions().len() > expl_before);

    // Fireball Jump + Teammate Immunity: shooter shoots straight down (pitch=90) onto solid floor while ally stands next to them
    for x in 13..=18 {
        for z in 13..=18 {
            mock.set_block_in(&cfg.world_name, BlockPos::new(x, 64, z), BlockState::new(1, 0));
        }
    }
    mock.clear_recorded();
    mock.teleport_player(shooter, Location::new(15.5, 65.0, 15.5, 0.0, 88.0, true))
        .unwrap();
    mock.teleport_player(ally, Location::new(16.5, 65.0, 15.5, 0.0, 0.0, true))
        .unwrap();
    mock.set_player_slot(shooter, 36, Some(ItemStack::new(385, 2, 0)));
    let mut fb_jump = PlayerInteractEvent {
        uuid: shooter,
        item: Some(ItemStack::new(385, 2, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut fb_jump);
    tick_n(&pm, &mock, &mut tick, 4);
    let jump_expl = mock
        .detailed_explosions()
        .into_iter()
        .last()
        .expect("fireball jump explosion");
    let shooter_imp = jump_expl
        .player_impulses
        .iter()
        .find(|(u, _, _, _, _)| *u == shooter)
        .expect("shooter receives fireball-jump impulse");
    assert!(
        (0.55..=1.18).contains(&shooter_imp.2),
        "fireball-jump vy must be in 0.55..=1.18, got {}",
        shooter_imp.2
    );
    assert_eq!(shooter_imp.4, 45, "fireball-jump grace must be 45 ticks");
    assert!(
        jump_expl.player_impulses.iter().all(|(u, _, _, _, _)| *u != ally),
        "teammate must NOT receive fireball knockback"
    );
    assert!(
        mock.damages().iter().all(|d| d.uuid != ally),
        "teammate must NOT take fireball damage"
    );
    assert!(
        mock.damages()
            .iter()
            .find(|d| d.uuid == shooter)
            .is_some_and(|d| d.amount <= 3.0),
        "self fireball-jump damage must be <= 3.0"
    );

    // Ray-Occluded Fireball Explosion: Wool & Wood break; Endstone, Clay, Glass resist AND shield Wool behind them!
    let wool_open = BlockPos::new(30, 65, 31);
    let wood_open = BlockPos::new(31, 65, 30);
    let endstone_wall = BlockPos::new(30, 65, 29);
    let shielded_wool_endstone = BlockPos::new(30, 65, 28);
    let clay_wall = BlockPos::new(29, 65, 30);
    let shielded_wool_clay = BlockPos::new(28, 65, 30);
    let glass_wall = BlockPos::new(30, 66, 30);
    let shielded_wool_glass = BlockPos::new(30, 67, 30);

    for (pos, state) in [
        (wool_open, BlockState::new(35, 14)),
        (wood_open, BlockState::new(5, 0)),
        (endstone_wall, BlockState::new(121, 0)),
        (shielded_wool_endstone, BlockState::new(35, 14)),
        (clay_wall, BlockState::new(159, 14)),
        (shielded_wool_clay, BlockState::new(35, 14)),
        (glass_wall, BlockState::new(95, 14)),
        (shielded_wool_glass, BlockState::new(35, 14)),
    ] {
        mock.set_block_in(&cfg.world_name, pos, state);
        assert!(bw.register_placed_block("fb_arena", pos));
    }

    // Shoot fireball straight into (30, 65, 30) air pocket
    tick_n(&pm, &mock, &mut tick, 12);
    mock.teleport_player(shooter, Location::new(30.5, 65.0, 34.0, 180.0, 18.0, true))
        .unwrap();
    mock.set_player_slot(shooter, 36, Some(ItemStack::new(385, 1, 0)));
    // Put solid stop block at (30, 65, 30) as wool_open? Better: place wool at (30,65,30) and fire from (30.5,64.0,33.5)
    mock.set_block_in(&cfg.world_name, BlockPos::new(30, 65, 30), BlockState::AIR);
    // Use direct detonate_explosion_v2 test as well as live fireball check for deterministic center at (30.5, 65.5, 30.5)
    let mut tracker = a05777mc_bedwars::special_items::ArenaBlockTracker::default();
    for (pos, state) in [
        (wool_open, BlockState::new(35, 14)),
        (wood_open, BlockState::new(5, 0)),
        (endstone_wall, BlockState::new(121, 0)),
        (shielded_wool_endstone, BlockState::new(35, 14)),
        (clay_wall, BlockState::new(159, 14)),
        (shielded_wool_clay, BlockState::new(35, 14)),
        (glass_wall, BlockState::new(95, 14)),
        (shielded_wool_glass, BlockState::new(35, 14)),
    ] {
        tracker.record_change(pos, BlockState::AIR, true);
        mock.set_block_in(&cfg.world_name, pos, state);
    }
    a05777mc_bedwars::special_items::detonate_explosion_v2(
        &cfg.world_name,
        Location::new(30.5, 65.5, 30.5, 0.0, 0.0, false),
        a05777mc_bedwars::special_items::ExplosionKind::Fireball,
        Some(shooter),
        Some(bw.player_team(shooter).unwrap()),
        &mut tracker,
        &[],
        &*mock,
    );
    assert_eq!(mock.get_block_in(&cfg.world_name, wool_open), BlockState::AIR, "fireball breaks wool");
    assert_eq!(mock.get_block_in(&cfg.world_name, wood_open), BlockState::AIR, "fireball breaks wood");
    assert_eq!(mock.get_block_in(&cfg.world_name, endstone_wall).block_id(), 121, "endstone resists fireball");
    assert_eq!(mock.get_block_in(&cfg.world_name, shielded_wool_endstone).block_id(), 35, "wool behind endstone shielded from fireball");
    assert_eq!(mock.get_block_in(&cfg.world_name, clay_wall).block_id(), 159, "terracotta resists fireball");
    assert_eq!(mock.get_block_in(&cfg.world_name, shielded_wool_clay).block_id(), 35, "wool behind clay shielded from fireball");
    assert_eq!(mock.get_block_in(&cfg.world_name, glass_wall).block_id(), 95, "glass resists fireball");
    assert_eq!(mock.get_block_in(&cfg.world_name, shielded_wool_glass).block_id(), 35, "wool behind glass shielded from fireball");

    // Water at explosion center suppresses ALL block destruction
    let water_center = BlockPos::new(40, 65, 40);
    let wool_by_water = BlockPos::new(41, 65, 40);
    mock.set_block_in(&cfg.world_name, water_center, BlockState::new(9, 0));
    mock.set_block_in(&cfg.world_name, wool_by_water, BlockState::new(35, 14));
    tracker.record_change(wool_by_water, BlockState::AIR, true);
    a05777mc_bedwars::special_items::detonate_explosion_v2(
        &cfg.world_name,
        Location::new(40.5, 65.5, 40.5, 0.0, 0.0, false),
        a05777mc_bedwars::special_items::ExplosionKind::Tnt,
        Some(shooter),
        Some(bw.player_team(shooter).unwrap()),
        &mut tracker,
        &[],
        &*mock,
    );
    assert_eq!(
        mock.get_block_in(&cfg.world_name, wool_by_water).block_id(),
        35,
        "explosion inside water must break 0 blocks"
    );

    pm.disable_all();
}

#[test]
fn primed_tnt_gravity_settling_endstone_vs_glass_and_tnt_jump() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("tnt_arena");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "tnt_arena").unwrap();
    bw.join_arena(bob, "tnt_arena").unwrap();
    bw.force_start("tnt_arena").unwrap();

    // Seed solid stone floor at y = 64 around (10, 64, 10) so PrimedTNT settles cleanly onto y = 65!
    for x in 6..=15 {
        for z in 6..=15 {
            mock.set_block_in(&cfg.world_name, BlockPos::new(x, 64, z), BlockState::new(1, 0));
        }
    }
    // Place Endstone (121), Clay (159), Glass (95) + Wool shielded behind Glass around (10, 65, 10)
    let endstone_pos = BlockPos::new(11, 65, 10);
    let clay_pos = BlockPos::new(9, 65, 10);
    let glass_pos = BlockPos::new(10, 65, 11);
    let shielded_wool = BlockPos::new(10, 65, 12);
    for (p, st) in [
        (endstone_pos, BlockState::new(121, 0)),
        (clay_pos, BlockState::new(159, 14)),
        (glass_pos, BlockState::new(95, 14)),
        (shielded_wool, BlockState::new(35, 14)),
    ] {
        mock.set_block_in(&cfg.world_name, p, st);
        assert!(bw.register_placed_block("tnt_arena", p));
    }

    // Place TNT at midair y = 69 above floor y = 64 -> must fall with gravity and detonate at exact tick 52!
    mock.teleport_player(alice, Location::new(10.5, 65.0, 9.0, 0.0, 0.0, true))
        .unwrap();
    mock.teleport_player(bob, Location::new(10.5, 65.0, 8.0, 0.0, 0.0, true))
        .unwrap();
    mock.set_player_slot(alice, 36, Some(ItemStack::new(46, 2, 0)));
    let mut place_tnt = BlockPlaceEvent {
        uuid: alice,
        pos: BlockPos::new(10, 69, 10),
        placed_against: BlockPos::new(10, 68, 10),
        new_state: BlockState::new(46, 0),
        cancelled: false,
    };
    pm.events().fire(&mut place_tnt);
    assert!(place_tnt.is_cancelled());
    assert_eq!(mock.get_player_slot(alice, 36).unwrap().count, 1, "1 TNT consumed");
    assert!(mock.sounds().iter().any(|s| s.sound == "game.tnt.primed"));
    let tnt_eid = mock
        .active_objects()
        .values()
        .find(|o| o.kind == 50)
        .expect("PrimedTNT entity spawned")
        .entity_id;

    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 51);
    assert!(mock.detailed_explosions().is_empty(), "TNT must NOT detonate before 52 ticks");
    assert!(
        mock.entity_moves()
            .iter()
            .any(|m| m.entity_id == tnt_eid && m.location.y <= 65.05),
        "PrimedTNT must fall under gravity and settle onto floor y=65"
    );

    // Tick 52 -> detonates and despawns entity!
    tick_n(&pm, &mock, &mut tick, 1);
    assert_eq!(mock.detailed_explosions().len(), 1);
    assert!(!mock.active_objects().contains_key(&tnt_eid), "PrimedTNT must despawn on detonation");
    assert_eq!(mock.get_block_in(&cfg.world_name, endstone_pos), BlockState::AIR, "TNT destroys Endstone");
    assert_eq!(mock.get_block_in(&cfg.world_name, clay_pos), BlockState::AIR, "TNT destroys Clay");
    assert_eq!(mock.get_block_in(&cfg.world_name, glass_pos).block_id(), 95, "Blast-Proof Glass survives TNT");
    assert_eq!(
        mock.get_block_in(&cfg.world_name, shielded_wool).block_id(),
        35,
        "Wool directly behind Blast-Proof Glass is 100% shielded from TNT"
    );
    let expl = mock.detailed_explosions().pop().unwrap();
    let self_imp = expl.player_impulses.iter().find(|(u, _, _, _, _)| *u == alice).unwrap();
    assert!((0.60..=1.28).contains(&self_imp.2), "TNT-jump vy must be in 0.60..=1.28");
    assert_eq!(self_imp.4, 50, "TNT-jump self grace must be 50 ticks");
    let enemy_imp = expl.player_impulses.iter().find(|(u, _, _, _, _)| *u == bob).unwrap();
    assert_eq!(enemy_imp.4, 40, "TNT enemy grace must be 40 ticks");

    pm.disable_all();
}

#[test]
fn ender_pearl_flight_wall_clutch_death_cancel_and_invis_preservation() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("pearl_arena");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "pearl_arena").unwrap();
    bw.join_arena(bob, "pearl_arena").unwrap();
    bw.force_start("pearl_arena").unwrap();

    // Drink Invisibility first so we can verify pearl DamageCause::Fall preserves Invisibility!
    mock.set_player_slot(alice, 36, Some(ItemStack::new(373, 1, 8238)));
    let mut consume_invis = PlayerItemConsumeEvent {
        uuid: alice,
        slot: 36,
        item: ItemStack::new(373, 1, 8238),
        cancelled: false,
    };
    pm.events().fire(&mut consume_invis);
    assert!(mock.get_player(alice).unwrap().invisible);

    // Build a floating vertical wall at z = 10, y = 72..=75 over empty air (no floor at y=71!) for wall clutch
    for y in 70..=76 {
        mock.set_block_in(&cfg.world_name, BlockPos::new(0, y, 10), BlockState::new(1, 0));
    }
    mock.set_block_in(&cfg.world_name, BlockPos::new(0, 71, 9), BlockState::AIR);
    mock.set_block_in(&cfg.world_name, BlockPos::new(0, 72, 9), BlockState::AIR);

    // Alice throws Ender Pearl horizontally (+Z, yaw=0, pitch=0) from (0.5, 72.0, 5.5) toward wall z=10
    mock.teleport_player(alice, Location::new(0.5, 72.0, 5.5, 0.0, 0.0, true))
        .unwrap();
    mock.set_player_slot(alice, 36, Some(ItemStack::new(368, 2, 0)));
    let mut throw_pearl = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 2, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut throw_pearl);
    assert!(throw_pearl.is_cancelled());
    assert_eq!(mock.get_player_slot(alice, 36).unwrap().count, 1, "1 pearl consumed immediately");
    assert!(mock.active_objects().values().any(|o| o.kind == 65));

    mock.clear_recorded();
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 8);
    // Wall clutch must succeed without requiring a floor below!
    let tp = mock
        .teleports()
        .into_iter()
        .find(|(u, _)| *u == alice)
        .expect("pearl wall-clutch teleport");
    assert!(tp.1.z < 10.0 && tp.1.z > 8.5, "pearl must land cleanly outside struck wall face, got z={}", tp.1.z);
    assert!(mock.anticheat_exemptions().iter().any(|(u, t)| *u == alice && *t >= 25));
    assert!(mock.sounds().iter().any(|s| s.sound == "mob.endermen.portal"));
    assert!(mock.particles().iter().any(|p| p.1 == 24));
    assert!(
        mock.damages()
            .iter()
            .any(|d| d.uuid == alice && d.cause == DamageCause::Fall && (d.amount - 5.0).abs() < 0.01)
    );
    // Fall damage from pearl MUST NOT break Invisibility!
    let mut fall_dmg = PlayerDamageEvent {
        uuid: alice,
        attacker: None,
        damage: 5.0,
        cause: DamageCause::Fall,
        cancelled: false,
    };
    pm.events().fire(&mut fall_dmg);
    assert!(
        mock.get_player(alice).unwrap().invisible,
        "DamageCause::Fall (pearl/fall) must NOT strip Invisibility!"
    );

    // Melee hit from Bob DOES strip Invisibility!
    let mut melee_hit = PlayerDamageEvent {
        uuid: alice,
        attacker: Some(bob),
        damage: 2.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut melee_hit);
    assert!(
        !mock.get_player(alice).unwrap().invisible,
        "enemy combat damage must strip Invisibility"
    );

    // Death cancels in-flight Ender Pearls!
    mock.teleport_player(alice, Location::new(0.5, 80.0, 0.5, 0.0, -25.0, true))
        .unwrap();
    mock.set_player_slot(alice, 36, Some(ItemStack::new(368, 1, 0)));
    let mut throw2 = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(368, 1, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut throw2);
    assert!(mock.active_objects().values().any(|o| o.kind == 65));
    // Kill Alice while pearl is airborne
    let mut fatal = PlayerDamageEvent {
        uuid: alice,
        attacker: Some(bob),
        damage: 30.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut fatal);
    assert!(
        !mock.active_objects().values().any(|o| o.kind == 65),
        "owner death must immediately despawn & clear in-flight Ender Pearls"
    );

    pm.disable_all();
}

#[test]
fn bridge_egg_delay_zero_holes_and_popup_tower_progressive_and_aabb() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("bridge_arena");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "bridge_arena").unwrap();
    bw.join_arena(bob, "bridge_arena").unwrap();
    bw.force_start("bridge_arena").unwrap();

    // Diagonal Bridge Egg throw at y=72 (open air above floor y=64) with yaw = -45 (+X, +Z)
    mock.teleport_player(alice, Location::new(10.5, 72.0, 10.5, -45.0, 0.0, true))
        .unwrap();
    // Place Bob right in the egg's wool trail path to verify suffocation avoidance!
    mock.teleport_player(bob, Location::new(14.5, 71.0, 14.5, 0.0, 0.0, true))
        .unwrap();
    mock.set_player_slot(alice, 36, Some(ItemStack::new(344, 1, 0)));
    let mut use_egg = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(344, 1, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut use_egg);
    assert!(use_egg.is_cancelled());
    assert!(mock.active_objects().values().any(|o| o.kind == 62));

    // Tick 1: 2-tick trailing delay means ZERO wool placed yet!
    let mut tick = 0_u64;
    mock.clear_recorded();
    tick_n(&pm, &mock, &mut tick, 1);
    assert!(
        mock.anticheat_placed_blocks().is_empty(),
        "Bridge Egg must respect 2-tick trailing delay on tick 1"
    );

    // Tick 35 ticks -> egg finishes, despawns, notifies anticheat, zero diagonal holes & Bob not suffocated!
    tick_n(&pm, &mock, &mut tick, 35);
    assert!(!mock.active_objects().values().any(|o| o.kind == 62), "egg entity must despawn");
    assert!(!mock.anticheat_placed_blocks().is_empty());
    let placed_count: usize = mock
        .anticheat_placed_blocks()
        .iter()
        .map(|(_, v)| v.len())
        .sum();
    assert!(placed_count >= 16, "diagonal bridge egg must build substantial hole-free trail, got {placed_count}");
    assert_eq!(
        mock.get_block_in(&cfg.world_name, BlockPos::new(14, 71, 14)),
        BlockState::AIR,
        "bridge egg must NOT place wool overlapping alive player AABB"
    );

    // Pop-Up Tower (at -30, 65, 30, well clear of diagonal +X,+Z Bridge Egg path):
    // progressive 3 blocks/tick + skips alive player AABB + no consume if 0 blocks queued
    mock.teleport_player(alice, Location::new(-29.5, 65.0, 29.0, 0.0, 0.0, true))
        .unwrap();
    // Place Bob right inside the tower's side wall at (-28, 65, 31) so that block is skipped!
    mock.teleport_player(bob, Location::new(-27.5, 65.0, 31.5, 0.0, 0.0, true))
        .unwrap();
    mock.set_player_slot(alice, 36, Some(ItemStack::new(54, 2, 0)));
    let mut place_tower = BlockPlaceEvent {
        uuid: alice,
        pos: BlockPos::new(-30, 65, 30),
        placed_against: BlockPos::new(-30, 64, 30),
        new_state: BlockState::new(54, 0),
        cancelled: false,
    };
    pm.events().fire(&mut place_tower);
    assert!(place_tower.is_cancelled());
    assert_eq!(mock.get_player_slot(alice, 36).unwrap().count, 1, "1 Pop-Up Tower chest consumed");

    mock.clear_recorded();
    tick_n(&pm, &mock, &mut tick, 1);
    let tick1_placed: usize = mock
        .anticheat_placed_blocks()
        .iter()
        .map(|(_, v)| v.len())
        .sum();
    assert!(
        (1..=3).contains(&tick1_placed),
        "Pop-Up Tower must build progressively at <= 3 blocks/tick, got {tick1_placed}"
    );

    tick_n(&pm, &mock, &mut tick, 40);
    // Verify doorway open, ladder present up to dy=4, top floor present, battlements at dy=5, Bob not suffocated
    assert_eq!(mock.get_block_in(&cfg.world_name, BlockPos::new(-30, 65, 30)), BlockState::AIR);
    assert_eq!(mock.get_block_in(&cfg.world_name, BlockPos::new(-30, 66, 30)), BlockState::AIR);
    assert_eq!(mock.get_block_in(&cfg.world_name, BlockPos::new(-30, 69, 33)).block_id(), 65);
    assert_eq!(mock.get_block_in(&cfg.world_name, BlockPos::new(-29, 69, 31)).block_id(), 35);
    assert_eq!(mock.get_block_in(&cfg.world_name, BlockPos::new(-28, 70, 30)).block_id(), 35);
    assert_eq!(
        mock.get_block_in(&cfg.world_name, BlockPos::new(-28, 65, 31)),
        BlockState::AIR,
        "Pop-Up Tower must skip blocks overlapping alive player AABB"
    );

    // Placing a Pop-Up Tower completely encased in solid stone (0 air slots) must NOT consume chest!
    for dy in 0..=5 {
        for lz in 0..=4 {
            for lx in -2..=2 {
                mock.set_block_in(
                    &cfg.world_name,
                    BlockPos::new(50 + lx, 65 + dy, 50 + lz),
                    BlockState::new(1, 0),
                );
            }
        }
    }
    mock.teleport_player(alice, Location::new(50.5, 65.0, 49.0, 0.0, 0.0, true))
        .unwrap();
    let mut blocked_tower = BlockPlaceEvent {
        uuid: alice,
        pos: BlockPos::new(50, 65, 50),
        placed_against: BlockPos::new(50, 64, 50),
        new_state: BlockState::new(54, 0),
        cancelled: false,
    };
    pm.events().fire(&mut blocked_tower);
    assert_eq!(
        mock.get_player_slot(alice, 36).unwrap().count,
        1,
        "Pop-Up Tower must NOT consume chest when 0 blocks can be queued"
    );

    pm.disable_all();
}

#[test]
fn water_flow_empty_bucket_pickup_and_sponge_auto_remove() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("water_arena");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "water_arena").unwrap();
    bw.join_arena(bob, "water_arena").unwrap();
    bw.force_start("water_arena").unwrap();

    // Seed flat stone platform at y = 64 so water spreads horizontally up to 7 blocks!
    for x in 5..=25 {
        for z in 5..=25 {
            mock.set_block_in(&cfg.world_name, BlockPos::new(x, 64, z), BlockState::new(1, 0));
        }
    }
    // Place Water Bucket (326) on top of (15, 64, 15) -> source at (15, 65, 15) + swaps to Empty Bucket (325)
    mock.teleport_player(alice, Location::new(14.0, 65.0, 15.0, 0.0, 0.0, true))
        .unwrap();
    mock.set_player_slot(alice, 36, Some(ItemStack::new(326, 1, 0)));
    let mut place_water = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(326, 1, 0)),
        clicked_block: Some(BlockPos::new(15, 64, 15)),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut place_water);
    assert!(place_water.is_cancelled());
    assert_eq!(
        mock.get_block_in(&cfg.world_name, BlockPos::new(15, 65, 15)),
        BlockState::new(9, 0)
    );
    assert_eq!(mock.get_player_slot(alice, 36).unwrap().item_id, 325);
    assert!(mock.sounds().iter().any(|s| s.sound == "liquid.splash"));

    // Tick 25 ticks -> bounded 4 Hz flow spreads horizontally (1..=7) but NOT beyond 7 blocks!
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 40);
    assert_eq!(
        mock.get_block_in(&cfg.world_name, BlockPos::new(16, 65, 15)).block_id(),
        8,
        "water must spread horizontally at 4 Hz"
    );
    assert_eq!(
        mock.get_block_in(&cfg.world_name, BlockPos::new(23, 65, 15)),
        BlockState::AIR,
        "water spread must remain bounded to <= 7 horizontal blocks"
    );

    // Scoop water source back up with Empty Bucket (325) -> removes source, drains spread, swaps 325 -> 326!
    let mut scoop = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(325, 1, 0)),
        clicked_block: Some(BlockPos::new(15, 65, 15)),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut scoop);
    assert!(scoop.is_cancelled());
    assert_eq!(mock.get_block_in(&cfg.world_name, BlockPos::new(15, 65, 15)), BlockState::AIR);
    assert_eq!(mock.get_block_in(&cfg.world_name, BlockPos::new(16, 65, 15)), BlockState::AIR);
    assert_eq!(mock.get_player_slot(alice, 36).unwrap().item_id, 326);

    // Place Water again, then place Sponge (19) -> absorbs water within 3 blocks & auto-removes after 20 ticks!
    let mut place_water2 = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(326, 1, 0)),
        clicked_block: Some(BlockPos::new(15, 64, 15)),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut place_water2);
    tick_n(&pm, &mock, &mut tick, 10);
    let sponge_pos = BlockPos::new(16, 65, 15);
    let mut place_sponge = BlockPlaceEvent {
        uuid: alice,
        pos: sponge_pos,
        placed_against: BlockPos::new(16, 64, 15),
        new_state: BlockState::new(19, 0),
        cancelled: false,
    };
    pm.events().fire(&mut place_sponge);
    mock.set_block_in(&cfg.world_name, sponge_pos, BlockState::new(19, 0));
    assert_eq!(mock.get_block_in(&cfg.world_name, BlockPos::new(15, 65, 15)), BlockState::AIR);
    assert!(mock.particles().iter().any(|p| p.1 == 0));
    tick_n(&pm, &mock, &mut tick, 21);
    assert_eq!(
        mock.get_block_in(&cfg.world_name, sponge_pos),
        BlockState::AIR,
        "Sponge must auto-remove back to AIR after 20 ticks"
    );

    pm.disable_all();
}

#[test]
fn bedbug_snowball_silverfish_dream_defender_and_mob_combat() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("mobs_arena");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "mobs_arena").unwrap();
    bw.join_arena(bob, "mobs_arena").unwrap();
    bw.force_start("mobs_arena").unwrap();

    // Seed flat stone floor at y = 64 so Bedbug snowball lands and mobs walk cleanly!
    for x in 6..=18 {
        for z in 6..=18 {
            mock.set_block_in(&cfg.world_name, BlockPos::new(x, 64, z), BlockState::new(1, 0));
        }
    }
    // Throw Bedbug snowball (332) downward at floor -> spawns team Silverfish (mob_type = 60)
    mock.teleport_player(alice, Location::new(10.5, 65.0, 10.5, 0.0, 80.0, true))
        .unwrap();
    mock.teleport_player(bob, Location::new(12.0, 65.0, 10.5, 0.0, 0.0, true))
        .unwrap();
    mock.set_player_slot(alice, 36, Some(ItemStack::new(332, 1, 0)));
    let mut use_bedbug = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(332, 1, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut use_bedbug);
    assert!(use_bedbug.is_cancelled());
    assert!(mock.active_objects().values().any(|o| o.kind == 61), "Bedbug must launch Snowball object 61");

    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 5);
    let sf_eid = mock
        .active_mobs()
        .values()
        .find(|m| m.mob_type == 60)
        .expect("Silverfish spawned on snowball impact")
        .entity_id;

    // Spawn Dream Defender (383:99) on top of block (11, 64, 10) -> spawns Iron Golem (mob_type = 99)
    mock.set_player_slot(alice, 36, Some(ItemStack::new(383, 1, 99)));
    let mut use_golem = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(383, 1, 99)),
        clicked_block: Some(BlockPos::new(11, 64, 10)),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut use_golem);
    assert!(use_golem.is_cancelled());
    let golem = mock
        .active_mobs()
        .values()
        .find(|m| m.mob_type == 99)
        .expect("Dream Defender Iron Golem spawned")
        .clone();
    assert!((golem.location.y - 65.0).abs() < 0.01);

    // Tick 10 ticks -> Iron Golem attacks nearby enemy Bob with 6.5 dmg + fling + status 4 + throw sound!
    mock.clear_recorded();
    tick_n(&pm, &mock, &mut tick, 10);
    assert!(
        mock.damages().iter().any(|d| d.uuid == bob && d.cause == DamageCause::Mob),
        "arena mob must melee attack visible enemy"
    );
    assert!(
        mock.entity_statuses()
            .iter()
            .any(|s| s.entity_id == golem.entity_id && s.status == 4),
        "Iron Golem attack must send arm-swing status 4"
    );
    assert!(mock.sounds().iter().any(|s| s.sound == "mob.irongolem.throw"));

    // Bob attacks Alice's Silverfish (8 HP) with iron sword (6 dmg):
    // 1) First hit deals 6 dmg (status 2, 10-tick hurt i-frames start)
    // 2) Immediate spam hit within i-frames is blocked (Silverfish stays alive, no status 3!)
    // 3) After 10 ticks, second real hit deals 6 dmg -> status 3 + despawn!
    mock.set_player_slot(bob, 36, Some(ItemStack::new(267, 1, 0)));
    mock.clear_recorded();
    let mut hit_sf_1 = PlayerInteractEntityEvent {
        uuid: bob,
        target_entity_id: sf_eid,
        is_attack: true,
        npc_id: None,
        cancelled: false,
    };
    pm.events().fire(&mut hit_sf_1);
    assert!(hit_sf_1.is_cancelled());
    assert!(mock.entity_statuses().iter().any(|s| s.entity_id == sf_eid && s.status == 2));

    // Rapid spam hit within 10-tick i-frames must NOT kill the Silverfish!
    let mut hit_sf_spam = PlayerInteractEntityEvent {
        uuid: bob,
        target_entity_id: sf_eid,
        is_attack: true,
        npc_id: None,
        cancelled: false,
    };
    pm.events().fire(&mut hit_sf_spam);
    assert!(hit_sf_spam.is_cancelled());
    assert!(
        mock.active_mobs().contains_key(&sf_eid),
        "10-tick mob hurt i-frames must block rapid spam hits"
    );
    assert!(!mock.entity_statuses().iter().any(|s| s.entity_id == sf_eid && s.status == 3));

    // Advance 10 ticks so hurt_cooldown expires, then strike again -> lethal status 3 + despawn!
    tick_n(&pm, &mock, &mut tick, 10);
    let mut hit_sf_2 = PlayerInteractEntityEvent {
        uuid: bob,
        target_entity_id: sf_eid,
        is_attack: true,
        npc_id: None,
        cancelled: false,
    };
    pm.events().fire(&mut hit_sf_2);
    assert!(hit_sf_2.is_cancelled());
    assert!(mock.entity_statuses().iter().any(|s| s.entity_id == sf_eid && s.status == 3));
    assert!(!mock.active_mobs().contains_key(&sf_eid), "killed Silverfish must despawn");

    pm.disable_all();
}

#[test]
fn consumables_gapple_no_instant_hp_and_own_chest_no_fireball() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("chest_arena");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "chest_arena").unwrap();
    bw.join_arena(bob, "chest_arena").unwrap();
    bw.force_start("chest_arena").unwrap();

    // Golden Apple via PlayerItemConsumeEvent: Regen II (10, amp 1, 100t) + Absorption I (22, amp 0, 2400t), NO instant +4 HP!
    mock.set_health(alice, 10.0, 20);
    mock.set_player_slot(alice, 36, Some(ItemStack::new(322, 1, 0)));
    let mut consume_gapple = PlayerItemConsumeEvent {
        uuid: alice,
        slot: 36,
        item: ItemStack::new(322, 1, 0),
        cancelled: false,
    };
    pm.events().fire(&mut consume_gapple);
    assert!(consume_gapple.is_cancelled());
    assert_eq!(mock.potion_effects(alice).get(&10), Some(&(1, 100)));
    assert_eq!(mock.potion_effects(alice).get(&22), Some(&(0, 2400)));
    assert!(
        (mock.get_player(alice).unwrap().health - 10.0).abs() < 0.01,
        "Golden Apple must NOT instantly inject +4 HP"
    );

    // Right-clicking own chest while holding a Fireball (not sneaking) must NOT fire the Fireball!
    let alice_team = bw.player_team(alice).unwrap();
    let alice_spawn = cfg.teams.iter().find(|t| t.color == alice_team).unwrap().spawn.to_location();
    let own_chest = BlockPos::new(alice_spawn.x as i32 + 2, 65, alice_spawn.z as i32);
    mock.set_block_in(&cfg.world_name, own_chest, BlockState::new(54, 0));
    mock.set_player_slot(alice, 36, Some(ItemStack::new(385, 1, 0)));
    mock.set_player_sneaking(alice, false);
    let mut click_own_chest = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(385, 1, 0)),
        clicked_block: Some(own_chest),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut click_own_chest);
    assert!(!click_own_chest.is_cancelled(), "opening own chest must NOT be cancelled");
    assert!(
        !mock.active_objects().values().any(|o| o.kind == 63),
        "opening own chest while holding Fireball must NOT launch a Fireball!"
    );
    assert_eq!(mock.get_player_slot(alice, 36).unwrap().count, 1);

    // Enemy trying to open an alive team's chest 12 blocks away (within 16-block radius, closer to enemy than own base) is cancelled!
    let bob_team = bw.player_team(bob).unwrap();
    let bob_spawn = cfg.teams.iter().find(|t| t.color == bob_team).unwrap().spawn.to_location();
    let enemy_chest = BlockPos::new(bob_spawn.x as i32 - 12, 65, bob_spawn.z as i32);
    mock.set_block_in(&cfg.world_name, enemy_chest, BlockState::new(54, 0));
    let mut click_enemy_chest = PlayerInteractEvent {
        uuid: alice,
        item: None,
        clicked_block: Some(enemy_chest),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut click_enemy_chest);
    assert!(
        click_enemy_chest.is_cancelled(),
        "enemy base chest protection must cover 16-block radius when closer to alive enemy spawn/forge"
    );

    pm.disable_all();
}

#[test]
fn anti_dupe_forge_splitting_armor_and_tool_drop_locks() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("antidupe");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let p1 = add_test_player(&mock, 1, "Alice");
    let p2 = add_test_player(&mock, 2, "Ally");
    let p3 = add_test_player(&mock, 3, "Enemy");
    bw.join_arena(p1, "antidupe").unwrap();
    bw.join_arena(p2, "antidupe").unwrap();
    bw.join_arena(p3, "antidupe").unwrap();
    bw.force_start("antidupe").unwrap();

    let t1 = bw.player_team(p1).unwrap();
    let t2 = bw.player_team(p2).unwrap();
    let t3 = bw.player_team(p3).unwrap();
    let (a, b) = if t1 == t2 {
        (p1, p2)
    } else if t1 == t3 {
        (p1, p3)
    } else {
        (p2, p3)
    };
    let team = bw.player_team(a).unwrap();
    let forge = cfg.teams.iter().find(|t| t.color == team).unwrap().forge.to_location();
    mock.teleport_player(a, forge).unwrap();
    mock.teleport_player(b, forge).unwrap();

    // Tick 40 ticks (2 seconds) -> team forge spawns physical iron drops tracked in forge_split_eids
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 40);
    let forge_drop_eid = mock
        .active_drops()
        .values()
        .find(|d| d.item.item_id == 265 && d.location.distance_squared(&forge) < 4.0)
        .expect("team forge physical iron drop")
        .entity_id;

    // Picking up genuine forge drop splits to nearby teammate B!
    mock.clear_inventory(b);
    let mut pickup_forge = PlayerPickupItemEvent {
        uuid: a,
        entity_id: forge_drop_eid,
        item: ItemStack::new(265, 1, 0),
        cancelled: false,
    };
    pm.events().fire(&mut pickup_forge);
    let b_iron_after_forge: i32 = mock
        .get_player_inventory(b)
        .into_iter()
        .flatten()
        .filter(|s| s.item_id == 265)
        .map(|s| i32::from(s.count))
        .sum();
    assert_eq!(b_iron_after_forge, 1, "genuine team forge drop must split to nearby teammate");

    // Picking up a player-dropped stack (untracked EntityId) must NOT duplicate to teammate B!
    let mut pickup_player_drop = PlayerPickupItemEvent {
        uuid: a,
        entity_id: EntityId(999_999),
        item: ItemStack::new(265, 32, 0),
        cancelled: false,
    };
    pm.events().fire(&mut pickup_player_drop);
    let b_iron_after_fake: i32 = mock
        .get_player_inventory(b)
        .into_iter()
        .flatten()
        .filter(|s| s.item_id == 265)
        .map(|s| i32::from(s.count))
        .sum();
    assert_eq!(b_iron_after_fake, 1, "player-dropped items must NEVER forge-split (anti-dupe!)");

    // Armor slots 5..=8 on window_id == 0 are locked during active matches!
    for armor_slot in 5..=8_i16 {
        let mut click_armor = InventoryClickEvent {
            uuid: a,
            window_id: 0,
            slot: armor_slot,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut click_armor);
        assert!(click_armor.is_cancelled(), "armor slot {armor_slot} must be locked");
    }

    // Permanent gear drops are cancelled; wool & upgraded stone sword drops are allowed!
    for locked_id in [268_i16, 270, 274, 257, 285, 278, 271, 275, 258, 286, 279, 359, 301, 345] {
        let mut drop_ev = PlayerDropItemEvent {
            uuid: a,
            slot: 36,
            item: ItemStack::new(locked_id, 1, 0),
            cancelled: false,
        };
        pm.events().fire(&mut drop_ev);
        assert!(drop_ev.is_cancelled(), "locked BedWars item {locked_id} must not be droppable");
    }
    for allowed_id in [35_i16, 272] {
        let mut drop_ev = PlayerDropItemEvent {
            uuid: a,
            slot: 36,
            item: ItemStack::new(allowed_id, 1, 0),
            cancelled: false,
        };
        pm.events().fire(&mut drop_ev);
        assert!(!drop_ev.is_cancelled(), "wool / upgraded sword {allowed_id} must remain droppable");
    }

    pm.disable_all();
}

#[test]
fn shop_ux_hotbar_quickbuy_shift_empty_customize_inplace_refresh_and_proximity() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("shop_ux");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    let outsider = add_test_player(&mock, 3, "Outsider");
    bw.join_arena(alice, "shop_ux").unwrap();

    // Waiting lobby chat is scoped to arena and strips '§' formatting codes!
    mock.clear_recorded();
    let mut lobby_chat = a05777mc_plugin::PlayerChatEvent {
        uuid: alice,
        username: "Alice".to_string(),
        message: "§c§lFAKE ADMIN".to_string(),
        formatted: None,
        cancelled: false,
    };
    pm.events().fire(&mut lobby_chat);
    assert!(lobby_chat.is_cancelled());
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == alice && m.to_plain_text().contains("FAKE ADMIN") && !m.to_plain_text().contains("§c")));
    assert!(
        mock.sent_messages().iter().all(|(u, _)| *u != outsider),
        "waiting lobby chat must NOT leak to players outside the arena"
    );

    bw.join_arena(bob, "shop_ux").unwrap();
    bw.force_start("shop_ux").unwrap();

    // Spawn kit includes Compass Tracker (345) in hotbar slot 8 (index 44)!
    assert_eq!(mock.get_player_slot(alice, 44).map(|s| s.item_id), Some(345));

    // Mode == 2 (hotbar key 5 -> slot 41) buys Wool directly into hotbar slot 5 and relocates displaced item!
    mock.set_player_slot(alice, 41, Some(ItemStack::new(265, 64, 0))); // 64 Iron sitting in slot 41
    bw.open_item_shop(alice).unwrap();
    mock.clear_recorded();
    let mut hotbar_buy = InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 19, // Wool in Quick Buy
        button: 5,
        mode: 2,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut hotbar_buy);
    assert!(hotbar_buy.is_cancelled());
    assert_eq!(mock.get_player_slot(alice, 41).map(|s| s.item_id), Some(35), "mode=2 places bought Wool into hotbar slot 5");
    assert!(
        mock.sounds().iter().any(|s| s.sound == "note.pling" && (s.pitch - 2.0).abs() < 0.05),
        "purchase success must play note.pling pitch 2.0"
    );
    assert!(
        !mock.updated_guis().is_empty(),
        "shop purchase must refresh GUI in-place via update_chest_gui"
    );
    assert!(
        mock.opened_guis().is_empty(),
        "shop purchase must NOT re-send OpenWindow (no cursor recenter!)"
    );

    // Mode == 3 | 4 | 5 | 6 cancels without purchasing!
    let wool_before = mock.get_player_slot(alice, 41).unwrap().count;
    for bad_mode in [3_i8, 4, 5, 6] {
        let mut bad_click = InventoryClickEvent {
            uuid: alice,
            window_id: 1,
            slot: 19,
            button: 0,
            mode: bad_mode,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut bad_click);
        assert!(bad_click.is_cancelled());
    }
    assert_eq!(mock.get_player_slot(alice, 41).unwrap().count, wool_before);

    // Buying Pickaxe Upgrade replaces old pickaxe IN-PLACE in the exact same slot!
    mock.set_player_slot(alice, 38, None);
    let mut buy_pick1 = InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 29, // pickaxe_upgrade in Quick Buy
        button: 2,
        mode: 2, // place tier 1 wooden pickaxe in hotbar slot 2 (index 38)
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut buy_pick1);
    assert_eq!(mock.get_player_slot(alice, 38).map(|s| s.item_id), Some(270));
    let mut buy_pick2 = InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 29, // upgrade to tier 2 iron pickaxe
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut buy_pick2);
    assert_eq!(
        mock.get_player_slot(alice, 38).map(|s| s.item_id),
        Some(257),
        "upgrading pickaxe must replace old pickaxe directly in old_slot 38"
    );

    // Insufficient currency plays failure sound mob.villager.no!
    mock.clear_inventory(alice);
    mock.clear_recorded();
    let mut fail_buy = InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 19,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut fail_buy);
    assert!(mock.sounds().iter().any(|s| s.sound == "mob.villager.no"));

    // Shift-click (mode == 1) in Quick Buy removes ALL 14 slots -> stays EMPTY (quick_buy_customized = true)!
    for &qb_slot in &a05777mc_bedwars::shop::QUICK_BUY_SLOTS {
        let mut unbind = InventoryClickEvent {
            uuid: alice,
            window_id: 1,
            slot: qb_slot as i16,
            button: 0,
            mode: 1,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut unbind);
    }
    let stats_after_clear = bw.get_stats(alice).unwrap();
    assert!(stats_after_clear.quick_buy_customized);
    assert!(stats_after_clear.quick_buy.is_empty());
    // Re-opening shop must keep Quick Buy empty instead of resurrecting 14 defaults!
    bw.open_item_shop(alice).unwrap();
    let reopened = mock.opened_guis().pop().unwrap();
    let qb_items_count = reopened
        .items
        .iter()
        .filter(|(s, _)| a05777mc_bedwars::shop::QUICK_BUY_SLOTS.contains(s))
        .count();
    assert_eq!(qb_items_count, 0, "clearing all Quick Buy slots must stay empty!");

    // Switch to Blocks tab (slot 1) and shift-click Wool (slot 19) -> binds into first free Quick Buy slot (19)!
    let mut open_blocks = InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 1,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut open_blocks);
    let mut bind_wool = InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 19,
        button: 0,
        mode: 1,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut bind_wool);
    assert_eq!(bw.get_stats(alice).unwrap().quick_buy.get(&19).map(String::as_str), Some("wool"));

    // /bw shop proximity gating (> 8 blocks rejected for non-admin, allowed when <= 8 blocks or admin)
    let perms = Arc::clone(pm.permissions()) as Arc<dyn PermissionProvider>;
    let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&server));
    let sender_alice = CommandSender::Player {
        uuid: alice,
        name: "Alice".to_string(),
    };
    mock.teleport_player(alice, Location::new(0.0, 65.0, 0.0, 0.0, 0.0, true))
        .unwrap(); // far from both NPCs (x = ±40)
    mock.clear_recorded();
    assert_eq!(
        pm.commands().dispatch(
            sender_alice.clone(),
            "/bw shop",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee.clone(),
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    assert!(mock.opened_guis().is_empty(), "/bw shop must be blocked > 8 blocks from NPC for regular players");

    // NPC right-click > 6.5 blocks is also blocked from opening GUI
    let far_npc = mock.active_npcs().keys().next().copied().unwrap();
    let mut far_click = PlayerInteractEntityEvent {
        uuid: alice,
        target_entity_id: far_npc,
        is_attack: false,
        npc_id: None,
        cancelled: false,
    };
    pm.events().fire(&mut far_click);
    assert!(far_click.is_cancelled());
    assert!(mock.opened_guis().is_empty(), "NPC interaction > 6.5 blocks must not open shop");

    // Move near team shop NPC -> /bw shop succeeds!
    let alice_team = bw.player_team(alice).unwrap();
    let shop_loc = cfg.teams.iter().find(|t| t.color == alice_team).unwrap().shop_npc.to_location();
    mock.teleport_player(alice, shop_loc).unwrap();
    assert_eq!(
        pm.commands().dispatch(
            sender_alice.clone(),
            "/bw shop",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee.clone(),
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    assert!(!mock.opened_guis().is_empty(), "/bw shop succeeds within 8 blocks of NPC");

    // /bw shout: 60s cooldown + strips '§'
    mock.clear_recorded();
    assert_eq!(
        pm.commands().dispatch(
            sender_alice.clone(),
            "/bw shout §4hello",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee.clone(),
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    assert!(mock.sent_messages().iter().any(|(_, m)| m.to_plain_text().contains("hello") && !m.to_plain_text().contains("§4")));
    let second_shout = pm.commands().dispatch(
        sender_alice,
        "/bw shout spam",
        Arc::clone(&server),
        Arc::clone(&perms),
        bungee.clone(),
    );
    assert!(
        matches!(second_shout, a05777mc_plugin::CommandDispatchResult::Error(_))
            || mock.sent_messages().iter().any(|(u, m)| *u == alice && m.to_plain_text().contains("冷却")),
        "/bw shout must enforce 60s cooldown, got {second_shout:?}"
    );

    // /bw spectate <arena> works and renders dedicated spectator scoreboard
    let sender_outsider = CommandSender::Player {
        uuid: outsider,
        name: "Outsider".to_string(),
    };
    assert_eq!(
        pm.commands().dispatch(
            sender_outsider,
            "/bw spectate shop_ux",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee,
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    assert!(bw.is_player_spectator(outsider));
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 20);
    assert!(
        mock.sidebar_scoreboard(outsider).is_some(),
        "dedicated spectator must receive sidebar scoreboard"
    );

    pm.disable_all();
}

#[test]
fn combat_spawn_protection_compass_tracker_rejoin_combatlog_8team_scoreboard_and_api_hooks() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("combat_api");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "combat_api").unwrap();
    bw.join_arena(bob, "combat_api").unwrap();
    bw.force_start("combat_api").unwrap();

    // Check set_tablist_team_ex(..., true) was used for translucent invisible teammates!
    assert!(
        mock.tablist_teams_ex().iter().any(|t| t.see_friendly_invisibles),
        "tablist teams must enable see_friendly_invisibles"
    );

    // New BedwarsApi::is_protected_placement matches core spawn/forge/bed/NPC/generator zones
    let red_team = &cfg.teams[0];
    assert!(bw.is_protected_placement("combat_api", red_team.spawn.to_location().block_pos()));
    assert!(bw.is_protected_placement("combat_api", red_team.bed_foot.to_block_pos()));
    assert!(bw.is_protected_placement("combat_api", red_team.shop_npc.to_location().block_pos()));
    assert!(!bw.is_protected_placement("combat_api", BlockPos::new(15, 70, 15)));

    // Combat damage: NO double armor reduction and NO fist Sharpness bug!
    let alice_team = bw.player_team(alice).unwrap();
    let bob_team = bw.player_team(bob).unwrap();
    assert!(bw.set_team_upgrade_level("combat_api", alice_team, "sharpness", 1));
    assert!(bw.set_team_upgrade_level("combat_api", bob_team, "reinforced_armor", 4));
    // Bare fist (slot 36 empty) must NOT gain Sharpness +1.25!
    mock.set_player_slot(alice, 36, None);
    let mut fist_hit = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 4.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut fist_hit);
    assert!(
        (fist_hit.damage - 4.0).abs() < 0.01,
        "arena must NOT double-reduce armor or add Sharpness to bare fist; got {}",
        fist_hit.damage
    );

    // Spawn protection (40 ticks on respawn) + immediate clear when attacker hits enemy!
    let mut kill_bob = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 30.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut kill_bob);
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 102); // Bob respawns with 40t spawn protection
    let mut spawn_camp = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 5.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut spawn_camp);
    assert!(spawn_camp.is_cancelled(), "respawned player must have 40-tick spawn protection");
    // Bob attacks Alice -> immediately clears Bob's spawn protection!
    let mut bob_strikes = PlayerDamageEvent {
        uuid: alice,
        attacker: Some(bob),
        damage: 2.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut bob_strikes);
    let mut retaliate = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 3.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut retaliate);
    assert!(!retaliate.is_cancelled(), "attacking an enemy must immediately clear spawn protection");

    // Invisibility footsteps: moving, non-sneaking, on-ground invisible player emits footstep particle (28) every 6 ticks
    mock.set_player_slot(alice, 36, Some(ItemStack::new(373, 1, 8238)));
    let mut drink_invis = PlayerItemConsumeEvent {
        uuid: alice,
        slot: 36,
        item: ItemStack::new(373, 1, 8238),
        cancelled: false,
    };
    pm.events().fire(&mut drink_invis);
    mock.clear_recorded();
    let a_loc = mock.get_player(alice).unwrap().location;
    mock.teleport_player(alice, Location::new(a_loc.x + 2.0, a_loc.y, a_loc.z, 0.0, 0.0, true))
        .unwrap();
    tick_n(&pm, &mock, &mut tick, 8);
    assert!(
        mock.particles().iter().any(|p| p.1 == 28),
        "moving non-sneaking invisible player must emit footstep particles (28)"
    );

    // New BedwarsApi::record_combat_credit grants void-kill credit!
    bw.record_combat_credit("combat_api", bob, alice);
    let alice_kills_before = bw.get_stats(alice).map(|s| s.kills).unwrap_or(0);
    let mut bob_void = PlayerMoveEvent {
        uuid: bob,
        from: Location::new(0.0, 40.0, 0.0, 0.0, 0.0, false),
        to: Location::new(0.0, 20.0, 0.0, 0.0, 0.0, false),
        cancelled: false,
    };
    pm.events().fire(&mut bob_void);
    assert_eq!(
        bw.get_stats(alice).unwrap().kills,
        alice_kills_before + 1,
        "record_combat_credit must grant void-kill credit to attacker"
    );

    // Combat-log kill credit + Rejoin 5s spectator respawn & tool downgrade!
    tick_n(&pm, &mock, &mut tick, 105); // Bob respawns
    tick_n(&pm, &mock, &mut tick, 45); // clear Bob's spawn protection
    // Give Bob iron + pickaxe upgrade (tier 2) before combat-logging
    mock.give_item(bob, ItemStack::new(265, 20, 0));
    bw.open_item_shop(bob).unwrap();
    let mut buy_p1 = InventoryClickEvent { uuid: bob, window_id: 1, slot: 29, button: 0, mode: 0, clicked_item: None, cancelled: false };
    pm.events().fire(&mut buy_p1);
    let mut buy_p2 = InventoryClickEvent { uuid: bob, window_id: 1, slot: 29, button: 0, mode: 0, clicked_item: None, cancelled: false };
    pm.events().fire(&mut buy_p2);
    // Alice hits Bob then Bob disconnects!
    let mut hit_bob = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 2.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut hit_bob);
    let kills_before_quit = bw.get_stats(alice).unwrap().kills;
    pm.events().fire(&mut PlayerQuitEvent {
        uuid: bob,
        username: "Bob".to_string(),
        quit_message: None,
    });
    assert_eq!(
        bw.get_stats(alice).unwrap().kills,
        kills_before_quit + 1,
        "combat-logging mid-match must award kill credit to recent attacker"
    );
    // Bob rejoins -> placed into 5s GameMode::Spectator respawn at team spawn (not instant alive!)
    mock.clear_recorded();
    bw.rejoin_arena(bob).unwrap();
    assert!(
        mock.gamemode_changes()
            .iter()
            .any(|(u, gm)| *u == bob && *gm == GameMode::Spectator),
        "rejoin must place player into 5s Spectator respawn"
    );
    // Tick 105 ticks -> Bob finishes 5s respawn with downgraded tier-1 Wooden Pickaxe (270)!
    tick_n(&pm, &mock, &mut tick, 105);
    assert!(
        mock.get_player_inventory(bob)
            .into_iter()
            .flatten()
            .any(|s| s.item_id == 270),
        "rejoin must apply death tool downgrade (Iron -> Wooden Pickaxe)"
    );

    // Compass Tracker: break Bob's bed -> within 10 ticks Alice's compass tracks Bob + action bar shows distance!
    let bob_bed = cfg.teams.iter().find(|t| t.color == bob_team).unwrap().bed_foot.to_block_pos();
    let mut break_bob_bed = BlockBreakEvent {
        uuid: alice,
        pos: bob_bed,
        previous_state: BlockState::new(26, 0),
        cancelled: false,
    };
    pm.events().fire(&mut break_bob_bed);
    assert!(!break_bob_bed.is_cancelled());
    mock.clear_recorded();
    tick_n(&pm, &mock, &mut tick, 11);
    assert!(mock.compass_target(alice).is_some(), "compass tracker must update set_compass_target");
    assert!(
        mock.sent_action_bars()
            .iter()
            .any(|(u, c)| *u == alice && c.to_plain_text().contains("追踪")),
        "compass tracker must send distance action bar when enemy beds are broken"
    );

    // 8-team scoreboard stays <= 15 lines AND shows GamePhase::next_event_name()!
    let mut cfg8 = test_arena_config("eight_teams");
    cfg8.mode = BedwarsMode::Solo;
    cfg8.max_players = 8;
    cfg8.team_size = 1;
    cfg8.teams = TeamColor::ALL
        .into_iter()
        .enumerate()
        .map(|(i, color)| {
            let x = (i as i32 - 4) * 18;
            TeamArenaConfig {
                color,
                spawn: LocConfig::new(f64::from(x) + 0.5, 65.0, 0.5, 0.0, 0.0),
                forge: LocConfig::new(f64::from(x) + 0.5, 65.0, -2.5, 0.0, 0.0),
                bed_foot: Vec3Config::new(x, 65, 3),
                bed_head: Vec3Config::new(x, 65, 4),
                shop_npc: LocConfig::new(f64::from(x) + 3.5, 65.0, 0.5, 0.0, 0.0),
                upgrade_npc: LocConfig::new(f64::from(x) - 3.5, 65.0, 0.5, 0.0, 0.0),
            }
        })
        .collect();
    seed_arena_world(&mock, &cfg8);
    bw.register_arena(cfg8).unwrap();
    let u1 = add_test_player(&mock, 101, "T1");
    let u2 = add_test_player(&mock, 102, "T2");
    bw.join_arena(u1, "eight_teams").unwrap();
    bw.join_arena(u2, "eight_teams").unwrap();
    bw.force_start("eight_teams").unwrap();
    tick_n(&pm, &mock, &mut tick, 20);
    let (_title, lines) = mock
        .sidebar_scoreboard(u1)
        .expect("8-team sidebar scoreboard rendered");
    assert!(
        lines.len() <= 15,
        "8-team scoreboard MUST fit within 1.8.9 15-line cap, got {} lines: {:?}",
        lines.len(),
        lines
    );
    let unique_lines: std::collections::HashSet<&String> = lines.iter().collect();
    assert_eq!(
        unique_lines.len(),
        lines.len(),
        "8-team scoreboard lines must all be unique for 1.8.9 rendering: {:?}",
        lines
    );
    assert!(
        lines.iter().any(|l| l.contains("钻石生成点 II 级")),
        "scoreboard must display GamePhase::next_event_name(), got: {:?}",
        lines
    );
    assert!(
        lines.iter().any(|l| l == "§etest.rustmc.dev"),
        "8-team scoreboard must display §etest.rustmc.dev, got: {:?}",
        lines
    );
    assert_eq!(
        lines.last().map(String::as_str),
        Some("§7by a05777"),
        "8-team scoreboard last line must be §7by a05777, got: {:?}",
        lines
    );

    pm.disable_all();
}

fn sum_item(mock: &MockServerHandle, uuid: Uuid, item_id: i16) -> i32 {
    mock.get_player_inventory(uuid)
        .into_iter()
        .flatten()
        .filter(|s| s.item_id == item_id)
        .map(|s| i32::from(s.count))
        .sum()
}

#[test]
fn domain7a_critical_1_forge_split_exact_count_clamping_and_reset_clear() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("d7_c1");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let p1 = add_test_player(&mock, 1, "Alice");
    let p2 = add_test_player(&mock, 2, "Ally");
    let p3 = add_test_player(&mock, 3, "Enemy");
    bw.join_arena(p1, "d7_c1").unwrap();
    bw.join_arena(p2, "d7_c1").unwrap();
    bw.join_arena(p3, "d7_c1").unwrap();
    bw.force_start("d7_c1").unwrap();

    let t1 = bw.player_team(p1).unwrap();
    let t2 = bw.player_team(p2).unwrap();
    let (a, b) = if t1 == t2 {
        (p1, p2)
    } else if t1 == bw.player_team(p3).unwrap() {
        (p1, p3)
    } else {
        (p2, p3)
    };
    let team = bw.player_team(a).unwrap();
    let forge = cfg.teams.iter().find(|t| t.color == team).unwrap().forge.to_location();
    mock.teleport_player(a, forge).unwrap();
    mock.teleport_player(b, forge).unwrap();

    // Forge spawns 1 Iron drop tracked with exact recorded_count = 1
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 20);
    let forge_drop = mock
        .active_drops()
        .values()
        .find(|d| d.item.item_id == 265 && d.location.distance_squared(&forge) < 4.0)
        .expect("forge iron drop")
        .clone();
    assert_eq!(forge_drop.item.count, 1);

    // Adversary merges 31 player-dropped Iron onto the forge entity -> pickup reports count = 32!
    // Anti-dupe MUST clamp teammate grant strictly to recorded_count (1), NEVER 32!
    mock.clear_inventory(b);
    let mut merged_pickup = PlayerPickupItemEvent {
        uuid: a,
        entity_id: forge_drop.entity_id,
        item: ItemStack::new(265, 32, 0),
        cancelled: false,
    };
    pm.events().fire(&mut merged_pickup);
    assert_eq!(
        sum_item(&mock, b, 265),
        1,
        "merged forge drop must clamp split grant strictly to original spawned count (1), not 32!"
    );

    // Replaying pickup of the exact same entity_id must grant 0 (removed on first consume)
    let mut replay_pickup = PlayerPickupItemEvent {
        uuid: a,
        entity_id: forge_drop.entity_id,
        item: ItemStack::new(265, 1, 0),
        cancelled: false,
    };
    pm.events().fire(&mut replay_pickup);
    assert_eq!(sum_item(&mock, b, 265), 1, "replayed forge entity_id must not split twice");

    // Reset clears forge_split_eids so stale entity IDs from a previous match never split in match 2
    tick_n(&pm, &mock, &mut tick, 20);
    let stale_eid = mock
        .active_drops()
        .values()
        .find(|d| d.item.item_id == 265 && d.location.distance_squared(&forge) < 4.0)
        .expect("second forge iron drop")
        .entity_id;
    bw.force_stop("d7_c1").unwrap();

    bw.join_arena(p1, "d7_c1").unwrap();
    bw.join_arena(p2, "d7_c1").unwrap();
    bw.join_arena(p3, "d7_c1").unwrap();
    bw.force_start("d7_c1").unwrap();
    let (a2, b2) = if bw.player_team(p1) == bw.player_team(p2) {
        (p1, p2)
    } else if bw.player_team(p1) == bw.player_team(p3) {
        (p1, p3)
    } else {
        (p2, p3)
    };
    let team2 = bw.player_team(a2).unwrap();
    let forge2 = cfg.teams.iter().find(|t| t.color == team2).unwrap().forge.to_location();
    mock.teleport_player(a2, forge2).unwrap();
    mock.teleport_player(b2, forge2).unwrap();
    mock.clear_inventory(b2);
    let mut stale_pickup = PlayerPickupItemEvent {
        uuid: a2,
        entity_id: stale_eid,
        item: ItemStack::new(265, 1, 0),
        cancelled: false,
    };
    pm.events().fire(&mut stale_pickup);
    assert_eq!(sum_item(&mock, b2, 265), 0, "forge_split_eids must be cleared across reset/start");

    pm.disable_all();
}

#[test]
fn domain7a_critical_2_cursor_item_kill_loot_and_force_close_clear() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("d7_c2");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "d7_c2").unwrap();
    bw.join_arena(bob, "d7_c2").unwrap();
    bw.force_start("d7_c2").unwrap();

    // Victim Bob hides 12 Gold on his mouse cursor + 5 Iron in inventory while fighting Alice
    mock.clear_inventory(alice);
    mock.clear_inventory(bob);
    mock.set_player_slot(bob, 36, Some(ItemStack::new(265, 5, 0)));
    mock.set_player_cursor_item(bob, Some(ItemStack::new(266, 12, 0)));
    mock.clear_recorded();

    // Alice kills Bob via lethal melee hit
    let mut lethal = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 25.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut lethal);
    assert!(lethal.is_cancelled());

    // Alice MUST receive BOTH inventory Iron (5) AND cursor Gold (12)!
    assert_eq!(sum_item(&mock, alice, 265), 5, "killer must receive victim inventory currency");
    assert_eq!(sum_item(&mock, alice, 266), 12, "killer must receive victim cursor currency");
    // Victim must have window 0 force-closed so cursor items cannot be smuggled past death!
    assert!(
        mock.closed_windows().iter().any(|&(u, wid)| u == bob && wid == 0),
        "kill_player must force-close window 0 to flush/clear cursor items"
    );
    assert!(
        mock.get_player_inventory(bob).into_iter().flatten().next().is_none(),
        "victim inventory must be completely wiped on death"
    );

    // Leaving arena must also force-close window 0 on TransferWorld
    mock.clear_recorded();
    bw.leave_arena(alice).unwrap();
    assert!(
        mock.closed_windows().iter().any(|&(u, wid)| u == alice && wid == 0),
        "leaving arena TransferWorld must force-close window 0 and clear inventory"
    );

    pm.disable_all();
}

#[test]
fn domain7a_critical_3_chest_and_ender_chest_locked_gear_all_click_modes() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("d7_c3");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "d7_c3").unwrap();
    bw.join_arena(bob, "d7_c3").unwrap();

    // Even before Playing starts, clicking world chest (50) or ender chest (51) is blocked
    for wid in [50_u8, 51] {
        let mut click_waiting = InventoryClickEvent {
            uuid: alice,
            window_id: wid,
            slot: 0,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut click_waiting);
        assert!(click_waiting.is_cancelled(), "chest window {wid} click must be cancelled outside Playing");
    }

    bw.force_start("d7_c3").unwrap();

    // Place locked Wooden Sword (268) in hotbar slot 0 (inv 36), Shears (359) in main inv slot 9,
    // and non-locked Wool (35) in hotbar slot 1 (inv 37).
    mock.set_player_slot(alice, 36, Some(ItemStack::new(268, 1, 0)));
    mock.set_player_slot(alice, 9, Some(ItemStack::new(359, 1, 0)));
    mock.set_player_slot(alice, 37, Some(ItemStack::new(35, 16, 0)));

    for wid in [50_u8, 51] {
        // 1) mode=0 with locked clicked_item -> cancelled
        let mut click_locked = InventoryClickEvent {
            uuid: alice,
            window_id: wid,
            slot: 0,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(268, 1, 0)),
            cancelled: false,
        };
        pm.events().fire(&mut click_locked);
        assert!(click_locked.is_cancelled(), "wid {wid}: mode=0 locked clicked_item must cancel");

        // 2) mode=0 placing locked item currently on cursor into chest slot 0 -> cancelled
        mock.set_player_cursor_item(alice, Some(ItemStack::new(345, 1, 0))); // Compass
        let mut click_cursor = InventoryClickEvent {
            uuid: alice,
            window_id: wid,
            slot: 0,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut click_cursor);
        assert!(click_cursor.is_cancelled(), "wid {wid}: locked cursor item deposit must cancel");
        mock.set_player_cursor_item(alice, None);

        // 3) mode=2 hotbar swap (button=0 -> inv 36 = Wooden Sword) into chest slot 0 -> cancelled
        let mut click_hotbar = InventoryClickEvent {
            uuid: alice,
            window_id: wid,
            slot: 0,
            button: 0,
            mode: 2,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut click_hotbar);
        assert!(click_hotbar.is_cancelled(), "wid {wid}: mode=2 hotbar swap of locked gear must cancel");

        // 4) mode=1 shift-click from player inv slot 27 (maps to inv_slot 9 = Shears) even with clicked_item=None -> cancelled!
        let mut click_shift = InventoryClickEvent {
            uuid: alice,
            window_id: wid,
            slot: 27,
            button: 0,
            mode: 1,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut click_shift);
        assert!(click_shift.is_cancelled(), "wid {wid}: shift-click of locked inv slot 27->9 must cancel");

        // 5) Non-locked Wool in hotbar slot 1 (container slot 55 -> inv 37) IS allowed!
        let mut click_wool = InventoryClickEvent {
            uuid: alice,
            window_id: wid,
            slot: 55,
            button: 1,
            mode: 2,
            clicked_item: Some(ItemStack::new(35, 16, 0)),
            cancelled: false,
        };
        pm.events().fire(&mut click_wool);
        assert!(!click_wool.is_cancelled(), "wid {wid}: non-locked wool deposit must be allowed");
    }

    pm.disable_all();
}

#[test]
fn domain7a_critical_4_and_high_3_4_membership_serialization_offline_and_stale_transfer_guard() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg_a = test_arena_config("d7_a");
    let cfg_b = test_arena_config("d7_b");
    seed_arena_world(&mock, &cfg_a);
    seed_arena_world(&mock, &cfg_b);
    bw.register_arena(cfg_a.clone()).unwrap();
    bw.register_arena(cfg_b.clone()).unwrap();

    // HIGH-3: Offline player cannot join, rejoin, or spectate
    let ghost = Uuid::new_v4();
    assert!(bw.join_arena(ghost, "d7_a").is_err(), "offline join must fail");
    assert!(bw.rejoin_arena(ghost).is_err(), "offline rejoin must fail");
    assert!(bw.spectate_arena(ghost, "d7_a").is_err(), "offline spectate must fail");

    // HIGH-3: Player going offline DURING BedwarsPlayerJoinArenaEvent must be rejected under membership_lock!
    let quitter = add_test_player(&mock, 10, "Quitter");
    let mock_q = Arc::clone(&mock);
    pm.events().register::<BedwarsPlayerJoinArenaEvent, _>(
        "test",
        EventPriority::Normal,
        move |ev| {
            if ev.player_uuid == quitter {
                mock_q.remove_player(quitter);
            }
        },
    );
    assert!(
        bw.join_arena(quitter, "d7_a").is_err(),
        "join must reject player who went offline during BedwarsPlayerJoinArenaEvent"
    );
    assert!(bw.player_arena(quitter).is_none());
    assert_eq!(bw.get_arena("d7_a").unwrap().player_count, 0);

    // HIGH-3: Player going offline DURING BedwarsReconnectEvent must also be rejected cleanly!
    let r_p1 = add_test_player(&mock, 11, "Rejoiner");
    let r_p2 = add_test_player(&mock, 12, "Partner");
    bw.join_arena(r_p1, "d7_a").unwrap();
    bw.join_arena(r_p2, "d7_a").unwrap();
    bw.force_start("d7_a").unwrap();
    pm.events().fire(&mut PlayerQuitEvent {
        uuid: r_p1,
        username: "Rejoiner".to_string(),
        quit_message: None,
    });
    let mock_r = Arc::clone(&mock);
    pm.events().register::<BedwarsReconnectEvent, _>(
        "test",
        EventPriority::Normal,
        move |ev| {
            if ev.player_uuid == r_p1 {
                mock_r.remove_player(r_p1);
            }
        },
    );
    assert!(
        bw.rejoin_arena(r_p1).is_err(),
        "rejoin must reject player who went offline during BedwarsReconnectEvent"
    );
    assert!(bw.player_arena(r_p1).is_none());
    bw.force_stop("d7_a").unwrap();

    // CRITICAL-4 & HIGH-3: Concurrent join/leave across two arenas on multiple threads must
    // preserve exact player_index consistency without deadlocking or ghost membership!
    let p1 = add_test_player(&mock, 1, "P1");
    let p2 = add_test_player(&mock, 2, "P2");
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let bw_c = Arc::clone(&bw);
            let target = if i % 2 == 0 { "d7_a" } else { "d7_b" };
            std::thread::spawn(move || {
                for _ in 0..15 {
                    let _ = bw_c.join_arena(p1, target);
                    let _ = bw_c.join_arena(p2, if target == "d7_a" { "d7_b" } else { "d7_a" });
                    let _ = bw_c.leave_arena(p1);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let total_counted: usize = bw.arenas().iter().map(|a| a.player_count).sum();
    let indexed_count = usize::from(bw.player_arena(p1).is_some())
        + usize::from(bw.player_arena(p2).is_some());
    assert_eq!(
        total_counted, indexed_count,
        "snapshot player_count and player_index must remain strictly consistent under concurrency"
    );

    // HIGH-4: Stale waiting-lobby TransferWorld cannot overwrite Survival/kit if force_start runs!
    let _ = bw.leave_arena(p1);
    let _ = bw.leave_arena(p2);
    let cfg_c = test_arena_config("d7_c");
    seed_arena_world(&mock, &cfg_c);
    bw.register_arena(cfg_c.clone()).unwrap();
    bw.join_arena(p1, "d7_c").unwrap();
    bw.join_arena(p2, "d7_c").unwrap();
    // Simulate p2 still being in lobby world when force_start runs -> start_match emits higher-seq Survival+kit TransferWorld!
    mock.transfer_player_world(p2, "world", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    mock.clear_inventory(p2);
    mock.clear_recorded();
    bw.force_start("d7_c").unwrap();
    assert_eq!(mock.player_world(p2).as_deref(), Some(cfg_c.world_name.as_str()));
    assert_eq!(
        mock.gamemode_changes()
            .iter()
            .rev()
            .find(|(u, _)| *u == p2)
            .map(|(_, gm)| *gm),
        Some(GameMode::Survival),
        "start_match must set Survival even if waiting TransferWorld had not completed"
    );
    assert!(
        mock.get_player_inventory(p2)
            .into_iter()
            .flatten()
            .any(|s| s.item_id == 268),
        "start_match must deliver spawn kit via superseded TransferWorld"
    );

    pm.disable_all();
}

#[test]
fn domain7a_high_1_concurrent_upgrade_race_and_event_diamond_cost() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("d7_h1");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let p1 = add_test_player(&mock, 1, "Alice");
    let p2 = add_test_player(&mock, 2, "Ally");
    let p3 = add_test_player(&mock, 3, "Enemy");
    bw.join_arena(p1, "d7_h1").unwrap();
    bw.join_arena(p2, "d7_h1").unwrap();
    bw.join_arena(p3, "d7_h1").unwrap();
    bw.force_start("d7_h1").unwrap();

    let (a, b) = if bw.player_team(p1) == bw.player_team(p2) {
        (p1, p2)
    } else if bw.player_team(p1) == bw.player_team(p3) {
        (p1, p3)
    } else {
        (p2, p3)
    };
    let team = bw.player_team(a).unwrap();

    // Both teammates open Upgrades GUI and hold 10 Diamonds each
    mock.set_player_slot(a, 37, Some(ItemStack::new(264, 10, 0)));
    mock.set_player_slot(b, 37, Some(ItemStack::new(264, 10, 0)));
    bw.open_upgrades_shop(a).unwrap();
    bw.open_upgrades_shop(b).unwrap();

    // While `a` is firing BedwarsUpgradePurchaseEvent for Reinforced Armor I (cost 2),
    // simulate `b` racing and committing Reinforced Armor I first!
    // `a` must NOT silently jump to level 2 AND must NOT lose any diamonds!
    let bw_race = Arc::clone(&bw);
    let raced_once = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let raced_flag = Arc::clone(&raced_once);
    pm.events().register::<BedwarsUpgradePurchaseEvent, _>(
        "test",
        EventPriority::Normal,
        move |ev| {
            if ev.player_uuid == a
                && ev.upgrade_id == "reinforced_armor"
                && !raced_flag.swap(true, Ordering::SeqCst)
            {
                bw_race.set_team_upgrade_level("d7_h1", team, "reinforced_armor", 1);
            }
            // Also test HIGH-9 / HIGH-1 event diamond_cost override on sharpness (4 -> 2)!
            if ev.upgrade_id == "sharpness" {
                ev.diamond_cost = 2;
            }
        },
    );

    let mut click_armor = InventoryClickEvent {
        uuid: a,
        window_id: 2,
        slot: 11, // reinforced_armor
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut click_armor);
    assert!(click_armor.is_cancelled());
    assert_eq!(
        sum_item(&mock, a, 264),
        10,
        "raced upgrade commit (current+1 != plan.next_level) must NOT deduct buyer's diamonds!"
    );

    // Event diamond_cost mutation on sharpness (4 -> 2) deducts exactly 2 diamonds!
    let mut click_sharp = InventoryClickEvent {
        uuid: a,
        window_id: 2,
        slot: 10, // sharpness
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut click_sharp);
    assert_eq!(
        sum_item(&mock, a, 264),
        8,
        "BedwarsUpgradePurchaseEvent modified diamond_cost (2) must be charged instead of 4"
    );

    pm.disable_all();
}

#[test]
fn domain7a_high_2_spectate_guards_no_deadlock_and_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg_wait = test_arena_config("d7_wait");
    let cfg_play = test_arena_config("d7_play");
    let mut cfg_dis = test_arena_config("d7_dis");
    cfg_dis.enabled = false;
    seed_arena_world(&mock, &cfg_wait);
    seed_arena_world(&mock, &cfg_play);
    seed_arena_world(&mock, &cfg_dis);
    bw.register_arena(cfg_wait).unwrap();
    bw.register_arena(cfg_play.clone()).unwrap();
    bw.register_arena(cfg_dis).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    let watcher = add_test_player(&mock, 3, "Watcher");

    // Reject Waiting and Disabled arenas
    assert!(bw.spectate_arena(watcher, "d7_wait").is_err(), "cannot spectate Waiting arena");
    assert!(bw.spectate_arena(watcher, "d7_dis").is_err(), "cannot spectate Disabled arena");

    // Start d7_play with Alice & Bob
    bw.join_arena(alice, "d7_play").unwrap();
    bw.join_arena(bob, "d7_play").unwrap();
    bw.force_start("d7_play").unwrap();

    // Watcher joins d7_wait, then tries to spectate Disabled arena -> MUST stay in d7_wait!
    bw.join_arena(watcher, "d7_wait").unwrap();
    assert!(bw.spectate_arena(watcher, "d7_dis").is_err());
    assert_eq!(
        bw.player_arena(watcher).as_deref(),
        Some("d7_wait"),
        "rejected spectate must NOT evict player from their existing arena"
    );

    // Bob disconnects (enters disconnected reconnect map) -> cannot spectate d7_play while holding reconnect slot!
    pm.events().fire(&mut PlayerQuitEvent {
        uuid: bob,
        username: "Bob".to_string(),
        quit_message: None,
    });
    assert!(
        bw.spectate_arena(bob, "d7_play").is_err(),
        "disconnected player with reconnect reservation must be rejected from spectating own match"
    );

    // Watcher has lobby items + potion effects + invisibility -> spectating Playing arena clears ALL
    // pre-existing items, equips ONLY spectator hotbar utilities (Compass 345 + Bed 355), & sets Spectator!
    mock.set_player_slot(watcher, 36, Some(ItemStack::new(264, 5, 0)));
    mock.add_potion_effect(watcher, 1, 1, 500);
    mock.set_invisible(watcher, true);
    mock.clear_recorded();
    bw.spectate_arena(watcher, "d7_play").unwrap();
    assert!(bw.is_player_spectator(watcher));
    assert_eq!(bw.player_arena(watcher).as_deref(), Some("d7_play"));
    let watcher_inv = mock.get_player_inventory(watcher);
    assert!(
        !watcher_inv.iter().flatten().any(|s| s.item_id == 264),
        "pre-existing Diamonds must be wiped on entering spectate"
    );
    assert_eq!(watcher_inv[36].as_ref().map(|s| s.item_id), Some(345));
    assert_eq!(watcher_inv[44].as_ref().map(|s| s.item_id), Some(355));
    assert_eq!(
        watcher_inv.iter().flatten().count(),
        2,
        "spectator inventory must contain only Compass (36) and Return Bed (44)"
    );
    assert!(mock.potion_effects(watcher).is_empty());
    let watcher_snap = mock.get_player(watcher).unwrap();
    assert_eq!(watcher_snap.gamemode, GameMode::Adventure);
    assert!(watcher_snap.invisible, "permanent soft-spectator must be invisible");
    assert_eq!(mock.player_flight(watcher), (true, true));
    assert!(mock.is_player_hidden(alice, watcher));
    assert!(
        !mock.tablist_teams_ex().is_empty(),
        "spectate_arena must refresh tablist"
    );
    bw.leave_arena(watcher).unwrap();
    assert!(!mock.get_player(watcher).unwrap().invisible);
    assert_eq!(mock.player_flight(watcher), (false, false));
    assert!(!mock.is_player_hidden(alice, watcher));

    pm.disable_all();
}

#[test]
fn domain7a_high_5_6_absorption_lethal_death_respawn_and_dead_owner_projectiles() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("d7_h56");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "d7_h56").unwrap();
    bw.join_arena(bob, "d7_h56").unwrap();

    // HIGH-5: PlayerRespawnEvent in Waiting redirects to waiting_lobby
    let mut respawn_wait = PlayerRespawnEvent {
        uuid: alice,
        respawn_world: "world".to_string(),
        respawn_location: Location::default(),
    };
    pm.events().fire(&mut respawn_wait);
    assert_eq!(respawn_wait.respawn_world, cfg.world_name);
    assert!((respawn_wait.respawn_location.y - cfg.waiting_lobby.y).abs() < 0.01);

    bw.force_start("d7_h56").unwrap();

    // HIGH-5: Golden Apple absorption prevents false lethal interception!
    // Alice has 4.0 HP + 4.0 Absorption = 8.0 effective HP -> 6.0 dmg is NOT lethal!
    mock.set_health(alice, 4.0, 20);
    mock.set_player_absorption(alice, 4.0);
    let mut non_lethal = PlayerDamageEvent {
        uuid: alice,
        attacker: Some(bob),
        damage: 6.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut non_lethal);
    assert!(
        !non_lethal.is_cancelled(),
        "4 HP + 4 Absorption taking 6 dmg must NOT be treated as lethal!"
    );

    // Taking 9.0 dmg (> 8.0 effective HP) IS lethal -> kills Alice (respawning)!
    let mut lethal = PlayerDamageEvent {
        uuid: alice,
        attacker: Some(bob),
        damage: 9.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut lethal);
    assert!(lethal.is_cancelled());

    // HIGH-5: PlayerRespawnEvent in Playing redirects to spectator_spawn
    let spec_loc = cfg.spectator_spawn.unwrap().to_location();
    let mut respawn_play = PlayerRespawnEvent {
        uuid: alice,
        respawn_world: "world".to_string(),
        respawn_location: Location::default(),
    };
    pm.events().fire(&mut respawn_play);
    assert_eq!(respawn_play.respawn_world, cfg.world_name);
    assert!((respawn_play.respawn_location.y - spec_loc.y).abs() < 0.01);

    // HIGH-6: Dead/respawning Alice's Melee hit IS cancelled, but her already-placed TNT/Fireball/Arrow/Mob IS NOT!
    let mut dead_melee = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 5.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut dead_melee);
    assert!(dead_melee.is_cancelled(), "dead/respawning attacker Melee must be cancelled");

    for non_melee in [
        DamageCause::Explosion,
        DamageCause::Fire,
        DamageCause::Projectile,
        DamageCause::Mob,
    ] {
        let mut hit = PlayerDamageEvent {
            uuid: bob,
            attacker: Some(alice),
            damage: 2.0,
            cause: non_melee,
            cancelled: false,
        };
        pm.events().fire(&mut hit);
        assert!(
            !hit.is_cancelled(),
            "dead/respawning owner's {non_melee:?} damage must NOT be cancelled"
        );
    }

    // Dead Alice's lethal TNT kills Bob -> Alice gets kill credit, but does NOT get currency in spectator inv!
    let alice_kills_before = bw.get_stats(alice).unwrap().kills;
    mock.clear_inventory(alice);
    mock.set_player_slot(bob, 36, Some(ItemStack::new(266, 10, 0)));
    let mut dead_tnt_kill = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 30.0,
        cause: DamageCause::Explosion,
        cancelled: false,
    };
    pm.events().fire(&mut dead_tnt_kill);
    assert!(dead_tnt_kill.is_cancelled());
    assert_eq!(
        bw.get_stats(alice).unwrap().kills,
        alice_kills_before + 1,
        "dead owner's TNT kill must still award kill credit"
    );
    assert_eq!(
        sum_item(&mock, alice, 266),
        0,
        "dead/spectator killer must NOT receive currency loot into spectator inventory"
    );

    // HIGH-5: PlayerDeathEvent suppresses vanilla death_message and sets keep_inventory = true
    let mut death_ev = PlayerDeathEvent {
        uuid: bob,
        killer: Some(alice),
        cause: DamageCause::Custom,
        death_message: Some(a05777mc_types::ChatComponent::text("Bob died")),
        keep_inventory: false,
    };
    pm.events().fire(&mut death_ev);
    assert!(death_ev.death_message.is_none());
    assert!(death_ev.keep_inventory);

    pm.disable_all();
}

#[test]
fn domain7a_high_7_bed_destruction_eliminates_offline_teams_and_dual_offline_draw() {
    let dir = tempfile::tempdir().unwrap();
    // Configure fast BedDestruction (2 seconds) so we can exercise it cleanly
    let bw_cfg_dir = dir.path().join("config/bedwars");
    std::fs::create_dir_all(&bw_cfg_dir).unwrap();
    std::fs::write(
        bw_cfg_dir.join("bedwars.toml"),
        r#"
[phase_schedule]
diamond_ii_secs = 1
emerald_ii_secs = 1
diamond_iii_secs = 1
emerald_iii_secs = 1
bed_destruction_secs = 2
sudden_death_secs = 60
game_over_secs = 120
"#,
    )
    .unwrap();

    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("d7_h7");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let game_ends: Arc<parking_lot::Mutex<Vec<Option<TeamColor>>>> =
        Arc::new(parking_lot::Mutex::new(Vec::new()));
    let ge_clone = Arc::clone(&game_ends);
    pm.events().register::<BedwarsGameEndEvent, _>(
        "test",
        EventPriority::Monitor,
        move |ev| {
            ge_clone.lock().push(ev.winning_team);
        },
    );

    // Scenario 1: Bob disconnects while bed alive, Alice stays online -> BedDestruction evicts Bob & Alice wins!
    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "d7_h7").unwrap();
    bw.join_arena(bob, "d7_h7").unwrap();
    bw.force_start("d7_h7").unwrap();
    let alice_team = bw.player_team(alice).unwrap();
    mock.set_ender_chest_slot(bob, 0, Some(ItemStack::new(264, 4, 0)));

    pm.events().fire(&mut PlayerQuitEvent {
        uuid: bob,
        username: "Bob".to_string(),
        quit_message: None,
    });
    assert_eq!(bw.get_arena("d7_h7").unwrap().state, ArenaState::Playing);

    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 45);
    assert_eq!(
        bw.get_arena("d7_h7").unwrap().state,
        ArenaState::Ending,
        "BedDestruction must eliminate offline-only team and declare online team winner"
    );
    assert_eq!(game_ends.lock().last().copied(), Some(Some(alice_team)));
    assert!(
        mock.ender_chest_contents(bob).into_iter().flatten().next().is_none(),
        "evicted disconnected player must have ender chest cleared"
    );
    assert_eq!(bw.get_stats(bob).unwrap().losses, 1, "evicted disconnected player must record loss");

    // Scenario 2: BOTH teams have ONLY disconnected players when BedDestruction triggers -> Draw (None), no false winner!
    bw.force_stop("d7_h7").unwrap();
    let p3 = add_test_player(&mock, 3, "Off1");
    let p4 = add_test_player(&mock, 4, "Off2");
    bw.join_arena(p3, "d7_h7").unwrap();
    bw.join_arena(p4, "d7_h7").unwrap();
    bw.force_start("d7_h7").unwrap();
    pm.events().fire(&mut PlayerQuitEvent {
        uuid: p3,
        username: "Off1".to_string(),
        quit_message: None,
    });
    pm.events().fire(&mut PlayerQuitEvent {
        uuid: p4,
        username: "Off2".to_string(),
        quit_message: None,
    });
    assert_eq!(bw.get_arena("d7_h7").unwrap().state, ArenaState::Playing);
    tick_n(&pm, &mock, &mut tick, 45);
    assert_eq!(
        bw.get_arena("d7_h7").unwrap().state,
        ArenaState::Ending,
        "dual-offline BedDestruction must end match"
    );
    assert_eq!(
        game_ends.lock().last().copied(),
        Some(None),
        "dual-offline BedDestruction must end in Draw (None), NOT award victory to second team!"
    );

    pm.disable_all();
}

#[test]
fn domain7a_high_8_exact_once_team_win_after_final_death_respawn_leave_and_evicted_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("d7_h8");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    // 2v1 match: Team A has (a1, a2), Team B has (b1)
    let p1 = add_test_player(&mock, 1, "P1");
    let p2 = add_test_player(&mock, 2, "P2");
    let p3 = add_test_player(&mock, 3, "P3");
    bw.join_arena(p1, "d7_h8").unwrap();
    bw.join_arena(p2, "d7_h8").unwrap();
    bw.join_arena(p3, "d7_h8").unwrap();
    bw.force_start("d7_h8").unwrap();

    let (a1, a2, b1) = if bw.player_team(p1) == bw.player_team(p2) {
        (p1, p2, p3)
    } else if bw.player_team(p1) == bw.player_team(p3) {
        (p1, p3, p2)
    } else {
        (p2, p3, p1)
    };
    let team_a = bw.player_team(a1).unwrap();
    let team_b = bw.player_team(b1).unwrap();

    // b1 breaks Team A's bed and final-kills a1
    let bed_a = cfg.teams.iter().find(|t| t.color == team_a).unwrap().bed_foot.to_block_pos();
    let mut break_a = BlockBreakEvent {
        uuid: b1,
        pos: bed_a,
        previous_state: BlockState::new(26, 0),
        cancelled: false,
    };
    pm.events().fire(&mut break_a);
    assert!(!break_a.is_cancelled());
    let mut kill_a1 = PlayerDamageEvent {
        uuid: a1,
        attacker: Some(b1),
        damage: 25.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut kill_a1);
    assert!(bw.is_player_spectator(a1));
    assert_eq!(bw.get_stats(a1).unwrap().final_deaths, 1);
    assert_eq!(
        bw.get_stats(a1).unwrap().losses,
        0,
        "final death must NOT record a loss while teammate is still alive!"
    );

    // a2 clutches: breaks Team B's bed and final-kills b1 -> Team A wins!
    let bed_b = cfg.teams.iter().find(|t| t.color == team_b).unwrap().bed_foot.to_block_pos();
    let mut break_b = BlockBreakEvent {
        uuid: a2,
        pos: bed_b,
        previous_state: BlockState::new(26, 0),
        cancelled: false,
    };
    pm.events().fire(&mut break_b);
    let mut kill_b1 = PlayerDamageEvent {
        uuid: b1,
        attacker: Some(a2),
        damage: 25.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut kill_b1);
    assert_eq!(bw.get_arena("d7_h8").unwrap().state, ArenaState::Ending);

    let st_a1 = bw.get_stats(a1).unwrap();
    assert_eq!(st_a1.wins, 1, "final-killed teammate on winning team must earn win");
    assert_eq!(st_a1.losses, 0, "final-killed teammate on winning team must have 0 losses");
    assert_eq!(st_a1.games_played, 1, "games_played must be counted exact-once");
    assert_eq!(st_a1.winstreak, 1, "winstreak must NOT be wiped when team wins");

    let st_b1 = bw.get_stats(b1).unwrap();
    assert_eq!(st_b1.losses, 1);
    assert_eq!(st_b1.games_played, 1);

    // Match 2: Respawn-screen `/bw leave` MUST count as a loss & reset winstreak!
    bw.force_stop("d7_h8").unwrap();
    bw.join_arena(a1, "d7_h8").unwrap();
    bw.join_arena(b1, "d7_h8").unwrap();
    bw.force_start("d7_h8").unwrap();
    // Normal death (bed alive) puts a1 on 5s respawn screen
    let mut normal_die = PlayerDamageEvent {
        uuid: a1,
        attacker: Some(b1),
        damage: 25.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut normal_die);
    // a1 leaves while respawning -> MUST record loss and reset winstreak from 1 -> 0!
    bw.leave_arena(a1).unwrap();
    let st_a1_after = bw.get_stats(a1).unwrap();
    assert_eq!(st_a1_after.losses, 1, "leaving on respawn screen must record loss");
    assert_eq!(st_a1_after.winstreak, 0, "leaving on respawn screen must reset winstreak");

    pm.disable_all();
}

#[test]
fn domain7a_high_9_shop_toctou_reentrant_custom_provider_refund_and_event_cost() {
    struct ReentrantShopProvider {
        bw: Arc<dyn BedwarsApi>,
        fail_next: Arc<std::sync::atomic::AtomicBool>,
    }
    impl ShopCategoryProvider for ReentrantShopProvider {
        fn category(&self, _player_uuid: Uuid, _team: TeamColor) -> ShopCategoryDef {
            ShopCategoryDef {
                id: "custom_reentrant".to_string(),
                title: "自定义".to_string(),
                icon: ItemStack::new(399, 1, 0),
                slot: 8,
                items: vec![ShopItemDef {
                    id: "reentrant_item".to_string(),
                    category_id: "custom_reentrant".to_string(),
                    display_name: "重入道具".to_string(),
                    item: ItemStack::new(264, 1, 0),
                    currency: Currency::Iron,
                    cost: 10,
                    slot: Some(19),
                    lore: vec![],
                    team_colored: false,
                    permanent: false,
                }],
            }
        }
        fn on_purchase(
            &self,
            arena_id: &str,
            player_uuid: Uuid,
            item_id: &str,
            _server: &dyn ServerHandle,
        ) -> anyhow::Result<bool> {
            if item_id != "reentrant_item" {
                return Ok(false);
            }
            // Re-enter BedwarsApi (locks arena_arc!) — MUST NOT deadlock!
            let is_spec = self.bw.is_player_spectator(player_uuid);
            assert!(!is_spec);
            let team = self.bw.player_team(player_uuid).unwrap();
            assert!(self.bw.set_team_upgrade_level(arena_id, team, "iron_forge", 1));
            if self.fail_next.load(Ordering::SeqCst) {
                anyhow::bail!("simulated provider failure");
            }
            Ok(true)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("d7_h9");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let fail_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    bw.register_shop_category(Arc::new(ReentrantShopProvider {
        bw: Arc::clone(&bw),
        fail_next: Arc::clone(&fail_flag),
    }));

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "d7_h9").unwrap();
    bw.join_arena(bob, "d7_h9").unwrap();
    bw.force_start("d7_h9").unwrap();
    let alice_team = bw.player_team(alice).unwrap();

    // 1) Re-entrant custom ShopCategoryProvider::on_purchase succeeds without deadlocking!
    mock.set_player_slot(alice, 37, Some(ItemStack::new(265, 30, 0)));
    bw.open_item_shop(alice).unwrap();
    // Click custom tab slot 8
    pm.events().fire(&mut InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 8,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    });
    // Click custom item slot 19 (costs 10 Iron)
    pm.events().fire(&mut InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 19,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    });
    assert_eq!(sum_item(&mock, alice, 265), 20, "successful custom provider purchase deducts 10 Iron");

    // 2) Custom provider returning Err MUST refund currency!
    fail_flag.store(true, Ordering::SeqCst);
    pm.events().fire(&mut InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 19,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    });
    assert_eq!(sum_item(&mock, alice, 265), 20, "failed custom on_purchase Err must refund 10 Iron");

    // 3) BedwarsShopPurchaseEvent modifies ev.currency & ev.cost, applies live Sharpness during event,
    //    AND tests dead-buyer TOCTOU rejection (buyer leaves/dies during event -> no charge, no delivery)!
    let bw_ev = Arc::clone(&bw);
    let kill_buyer = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let kb_flag = Arc::clone(&kill_buyer);
    pm.events().register::<BedwarsShopPurchaseEvent, _>(
        "test",
        EventPriority::Normal,
        move |ev| {
            if ev.item_id == "wool" {
                if kb_flag.load(Ordering::SeqCst) {
                    // Buyer leaves arena mid-event -> commit under lock must reject without deducting!
                    let _ = bw_ev.leave_arena(ev.player_uuid);
                } else {
                    ev.currency = Currency::Gold;
                    ev.cost = 2;
                }
            } else if ev.item_id == "stone_sword" {
                bw_ev.set_team_upgrade_level("d7_h9", alice_team, "sharpness", 1);
            }
        },
    );

    // Switch back to Quick Buy (slot 0); buy Wool (event overrides 4 Iron -> 2 Gold)
    mock.set_player_slot(alice, 38, Some(ItemStack::new(266, 5, 0)));
    pm.events().fire(&mut InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 0,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    });
    pm.events().fire(&mut InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 19, // Wool
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    });
    assert_eq!(sum_item(&mock, alice, 266), 3, "ev.currency=Gold & ev.cost=2 must charge 2 Gold");
    assert_eq!(sum_item(&mock, alice, 265), 20, "Iron must remain untouched when ev.currency=Gold");
    assert!(sum_item(&mock, alice, 35) >= 16, "Wool must be delivered when custom provider returns Ok(false)");

    // Buy Stone Sword (slot 20): event grants team Sharpness I mid-event -> bought Stone Sword gets Sharpness I!
    pm.events().fire(&mut InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 20, // stone_sword
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    });
    let stone_sword = mock
        .get_player_inventory(alice)
        .into_iter()
        .flatten()
        .find(|s| s.item_id == 272)
        .expect("bought stone sword");
    assert!(
        stone_sword.enchants().contains(&(16, 1)),
        "live Sharpness purchased during BedwarsShopPurchaseEvent must enchant newly bought sword!"
    );

    // 4) TOCTOU guard: buyer leaves arena during BedwarsShopPurchaseEvent -> NO item delivered into lobby!
    kill_buyer.store(true, Ordering::SeqCst);
    pm.events().fire(&mut InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 19, // Wool
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    });
    assert!(bw.player_arena(alice).is_none());
    assert_eq!(
        sum_item(&mock, alice, 35),
        0,
        "TOCTOU guard must prevent delivering Wool to player who left arena during BedwarsShopPurchaseEvent"
    );

    pm.disable_all();
}

#[test]
fn domain7a_medium_low_potions_wall_kb_admin_disable_water_sneak_consume_bucket_arrows_reload() {
    let dir = tempfile::tempdir().unwrap();
    let arenas_dir = dir.path().join("config/bedwars/arenas");
    std::fs::create_dir_all(&arenas_dir).unwrap();
    let cfg_disk = test_arena_config("d7_disk");
    std::fs::write(
        arenas_dir.join("d7_disk.toml"),
        toml::to_string_pretty(&cfg_disk).unwrap(),
    )
    .unwrap();

    let (mut pm, mock, server, bw) = setup_plugin(dir.path());
    assert!(bw.get_arena("d7_disk").is_some(), "disk arena loaded initially");

    // LOW-5: Deleting TOML file from disk and calling reload_arenas removes stale arena!
    std::fs::remove_file(arenas_dir.join("d7_disk.toml")).unwrap();
    bw.reload_arenas().unwrap();
    assert!(
        bw.get_arena("d7_disk").is_none(),
        "reload_arenas must remove arenas whose TOML files were deleted from disk"
    );

    let cfg = test_arena_config("d7_ml");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "d7_ml").unwrap();

    // LOW-2: Consuming Golden Apple in Waiting lobby must be cancelled!
    let mut wait_consume = PlayerItemConsumeEvent {
        uuid: alice,
        slot: 36,
        item: ItemStack::new(322, 1, 0),
        cancelled: false,
    };
    pm.events().fire(&mut wait_consume);
    assert!(wait_consume.is_cancelled(), "consumables outside Playing must be cancelled");

    // MEDIUM-3: `/bw admin disable` evacuates waiting/starting players & `/bw admin setlobby` validates world!
    let perms = Arc::clone(pm.permissions()) as Arc<dyn PermissionProvider>;
    let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&server));
    let console = CommandSender::Console;
    // First set lobby to valid loaded world "world", then try setting an invalid world -> must stay "world"!
    pm.commands().dispatch(
        console.clone(),
        "/bw admin setlobby world",
        Arc::clone(&server),
        Arc::clone(&perms),
        bungee.clone(),
    );
    pm.commands().dispatch(
        console.clone(),
        "/bw admin setlobby nonexistent_world_xyz",
        Arc::clone(&server),
        Arc::clone(&perms),
        bungee.clone(),
    );
    mock.clear_recorded();
    pm.commands().dispatch(
        console.clone(),
        "/bw admin disable d7_ml",
        Arc::clone(&server),
        Arc::clone(&perms),
        bungee.clone(),
    );
    assert_eq!(bw.get_arena("d7_ml").unwrap().state, ArenaState::Disabled);
    assert!(bw.player_arena(alice).is_none(), "admin disable must evacuate waiting players");
    assert!(
        mock.world_transfers()
            .iter()
            .any(|(u, w, _)| *u == alice && w == "world"),
        "invalid setlobby world must be rejected so evacuated players still transfer to 'world'"
    );
    pm.commands().dispatch(
        console,
        "/bw admin enable d7_ml",
        Arc::clone(&server),
        Arc::clone(&perms),
        bungee,
    );
    assert_eq!(bw.get_arena("d7_ml").unwrap().state, ArenaState::Waiting);

    // Start match to test Heal Pool non-downgrade, sneaking enemy-chest placement, water drain, bucket full-inv, and arrow despawn
    bw.join_arena(alice, "d7_ml").unwrap();
    bw.join_arena(bob, "d7_ml").unwrap();
    bw.force_start("d7_ml").unwrap();

    let alice_team = bw.player_team(alice).unwrap();
    let bob_team = bw.player_team(bob).unwrap();
    let alice_spawn = cfg.teams.iter().find(|t| t.color == alice_team).unwrap().spawn.to_location();
    let bob_spawn = cfg.teams.iter().find(|t| t.color == bob_team).unwrap().spawn.to_location();

    // MEDIUM-1: Heal Pool (Regen I, amp 0) must NOT downgrade Golden Apple Regen II (amp 1)!
    bw.set_team_upgrade_level("d7_ml", alice_team, "heal_pool", 1);
    mock.teleport_player(alice, alice_spawn).unwrap();
    mock.add_potion_effect(alice, 10, 1, 100); // Regen II
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 20);
    assert_eq!(
        mock.potion_effects(alice).get(&10).map(|&(amp, _)| amp),
        Some(1),
        "Heal Pool Regen I must NOT downgrade active Regen II!"
    );

    // LOW-1: Sneaking with wool against enemy base chest must be allowed (block placement, not opening)!
    let enemy_chest = BlockPos::new(bob_spawn.x as i32 - 3, 65, bob_spawn.z as i32);
    mock.set_block_in(&cfg.world_name, enemy_chest, BlockState::new(54, 0));
    mock.set_player_sneaking(alice, true);
    let mut sneak_place_on_chest = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(35, 16, 0)),
        clicked_block: Some(enemy_chest),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut sneak_place_on_chest);
    assert!(
        !sneak_place_on_chest.is_cancelled(),
        "sneaking with wool against enemy chest must allow block placement"
    );
    mock.set_player_sneaking(alice, false);

    // MEDIUM-5 & LOW-3: Water source placed & spread -> scooping with stacked empty buckets & FULL inventory restores stack!
    // Then replacing source with solid block drains unfed flowing water!
    let floor_pos = BlockPos::new(0, 64, 10);
    for dx in -2..=2 {
        for dz in -2..=2 {
            mock.set_block_in(&cfg.world_name, BlockPos::new(dx, 64, 10 + dz), BlockState::new(1, 0));
        }
    }
    mock.set_player_slot(alice, 36, Some(ItemStack::new(326, 1, 0)));
    let mut place_water = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(326, 1, 0)),
        clicked_block: Some(floor_pos),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut place_water);
    assert!(place_water.is_cancelled());
    let water_src = BlockPos::new(0, 65, 10);
    assert_eq!(mock.get_block_in(&cfg.world_name, water_src).block_id(), 9);
    tick_n(&pm, &mock, &mut tick, 10);
    let flowed = BlockPos::new(1, 65, 10);
    assert_eq!(mock.get_block_in(&cfg.world_name, flowed).block_id(), 8);

    // Fill EVERY inventory slot (9..45) with non-stackable sticks except slot 36 has 2 Empty Buckets
    for s in 9..45 {
        mock.set_player_slot(alice, s, Some(ItemStack::new(268, 1, 0)));
    }
    mock.set_player_slot(alice, 36, Some(ItemStack::new(325, 2, 0)));
    let mut scoop_full = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(325, 2, 0)),
        clicked_block: Some(water_src),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut scoop_full);
    assert_eq!(
        mock.get_player_slot(alice, 36).map(|s| (s.item_id, s.count)),
        Some((325, 2)),
        "full-inventory empty bucket scoop must restore original 2-bucket stack"
    );
    assert_eq!(
        mock.get_block_in(&cfg.world_name, water_src).block_id(),
        9,
        "water source must remain intact when bucket scoop fails due to full inventory"
    );

    // Placing solid block directly on water_src drains unfed flowing water!
    let mut overwrite_water = BlockPlaceEvent {
        uuid: alice,
        pos: water_src,
        placed_against: floor_pos,
        new_state: BlockState::new(35, 0),
        cancelled: false,
    };
    pm.events().fire(&mut overwrite_water);
    assert!(!overwrite_water.is_cancelled());
    assert!(
        mock.get_block_in(&cfg.world_name, flowed).is_air(),
        "replacing tracked water source with solid block must drain unfed flowing water"
    );

    // LOW-4: force_stop / perform_reset despawns world arrows!
    mock.clear_recorded();
    bw.force_stop("d7_ml").unwrap();
    assert!(
        mock.despawned_arrow_worlds().iter().any(|w| w == &cfg.world_name),
        "arena reset must call despawn_world_arrows"
    );

    pm.disable_all();
}

#[test]
fn lobby_hotbar_preserved_on_arena_leave_and_match_reset() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    mock.attach_event_bus(Arc::clone(pm.events()));
    mock.load_world("bw_lobby", dir.path(), "void").unwrap();

    // Simulate LobbyPlugin synchronously equipping the 4 lobby hotbar items on PlayerWorldChangeEvent
    let srv_cb = Arc::clone(&mock);
    pm.events().register::<PlayerWorldChangeEvent, _>(
        "mock-lobby",
        EventPriority::Normal,
        move |ev| {
            if ev.to_world == "bw_lobby" {
                srv_cb.clear_inventory(ev.uuid);
                srv_cb.set_player_slot(ev.uuid, 36, Some(ItemStack::new(345, 1, 0)));
                srv_cb.set_player_slot(ev.uuid, 37, Some(ItemStack::new(399, 1, 0)));
                srv_cb.set_player_slot(ev.uuid, 40, Some(ItemStack::new(388, 1, 0)));
                srv_cb.set_player_slot(ev.uuid, 44, Some(ItemStack::new(351, 1, 10)));
            }
        },
    );

    let cfg = test_arena_config("lobby_hotbar");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    // Pre-populate lobby items before joining arena
    for p in [alice, bob] {
        mock.set_player_slot(p, 36, Some(ItemStack::new(345, 1, 0)));
        mock.set_player_slot(p, 37, Some(ItemStack::new(399, 1, 0)));
    }

    bw.join_arena(alice, "lobby_hotbar").unwrap();
    bw.join_arena(bob, "lobby_hotbar").unwrap();
    // Entering arena waiting lobby must wipe lobby items cleanly
    assert!(
        mock.get_player_inventory(alice).into_iter().flatten().next().is_none(),
        "entering waiting lobby must wipe lobby hotbar"
    );

    bw.force_start("lobby_hotbar").unwrap();
    mock.give_item(alice, ItemStack::new(265, 16, 0));

    // Leaving arena back to lobby must clear arena items BEFORE transfer and preserve all 4 lobby items AFTER transfer!
    bw.leave_arena(alice).unwrap();
    assert_eq!(mock.player_world(alice).as_deref(), Some("bw_lobby"));
    assert_eq!(mock.get_player_slot(alice, 36).map(|s| s.item_id), Some(345));
    assert_eq!(mock.get_player_slot(alice, 37).map(|s| s.item_id), Some(399));
    assert_eq!(mock.get_player_slot(alice, 40).map(|s| s.item_id), Some(388));
    assert_eq!(
        mock.get_player_slot(alice, 44).map(|s| (s.item_id, s.damage)),
        Some((351, 10))
    );
    assert!(
        !mock
            .get_player_inventory(alice)
            .into_iter()
            .flatten()
            .any(|s| matches!(s.item_id, 265 | 268)),
        "arena items must not leak into lobby inventory"
    );

    // Force-stop / arena reset returning Bob to lobby must also preserve all 4 lobby hotbar items!
    bw.force_stop("lobby_hotbar").unwrap();
    assert_eq!(mock.player_world(bob).as_deref(), Some("bw_lobby"));
    assert_eq!(mock.get_player_slot(bob, 36).map(|s| s.item_id), Some(345));
    assert_eq!(mock.get_player_slot(bob, 37).map(|s| s.item_id), Some(399));
    assert_eq!(mock.get_player_slot(bob, 40).map(|s| s.item_id), Some(388));
    assert_eq!(
        mock.get_player_slot(bob, 44).map(|s| (s.item_id, s.damage)),
        Some((351, 10))
    );

    pm.disable_all();
}

#[test]
fn set_team_upgrade_level_updates_snapshot_cache_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("snap_upg");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "snap_upg").unwrap();
    bw.join_arena(bob, "snap_upg").unwrap();
    bw.force_start("snap_upg").unwrap();

    let team = bw.player_team(alice).unwrap();
    assert_eq!(
        bw.get_arena("snap_upg")
            .unwrap()
            .teams
            .iter()
            .find(|t| t.color == team)
            .unwrap()
            .forge_level,
        0
    );

    assert!(bw.set_team_upgrade_level("snap_upg", team, "iron_forge", 4));
    assert!(bw.set_team_upgrade_level("snap_upg", team, "sharpness", 1));
    assert!(bw.set_team_upgrade_level("snap_upg", team, "reinforced_armor", 2));

    // Must immediately reflect in snapshot_cache with ZERO ticks elapsed
    let snap = bw.get_arena("snap_upg").unwrap();
    let team_snap = snap.teams.iter().find(|t| t.color == team).unwrap();
    assert_eq!(team_snap.forge_level, 4);
    assert_eq!(team_snap.sharpness, 1);
    assert_eq!(team_snap.protection, 2);

    pm.disable_all();
}

#[test]
fn npc_head_protected_on_integer_block_seams() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let mut cfg = test_arena_config("npc_head");
    // Place Shop and Upgrade NPCs squarely on integer block seams (x.0, y.0, z.0)
    cfg.teams[0].shop_npc = LocConfig::new(5.0, 64.0, 5.0, 0.0, 0.0);
    cfg.teams[0].upgrade_npc = LocConfig::new(-5.0, 64.0, 5.0, 0.0, 0.0);
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "npc_head").unwrap();
    bw.join_arena(bob, "npc_head").unwrap();
    bw.force_start("npc_head").unwrap();

    for (label, pos) in [
        ("shop feet", BlockPos::new(5, 64, 5)),
        ("shop head", BlockPos::new(5, 65, 5)),
        ("upgrade feet", BlockPos::new(-5, 64, 5)),
        ("upgrade head", BlockPos::new(-5, 65, 5)),
    ] {
        let mut place = BlockPlaceEvent {
            uuid: alice,
            pos,
            placed_against: BlockPos::new(pos.x, pos.y - 1, pos.z),
            new_state: BlockState::new(35, 0),
            cancelled: false,
        };
        pm.events().fire(&mut place);
        assert!(
            place.is_cancelled(),
            "block placement at {label} ({pos:?}) must be rejected to prevent burying NPC"
        );
    }

    // Outside radius must still be allowed
    let mut far_place = BlockPlaceEvent {
        uuid: alice,
        pos: BlockPos::new(10, 65, 5),
        placed_against: BlockPos::new(10, 64, 5),
        new_state: BlockState::new(35, 0),
        cancelled: false,
    };
    pm.events().fire(&mut far_place);
    assert!(!far_place.is_cancelled());

    pm.disable_all();
}

#[test]
fn simultaneous_reconnect_expiry_produces_draw_without_phantom_winner() {
    // Part A: 2-team match where both teams disconnect on the exact same tick and expire together
    {
        let dir = tempfile::tempdir().unwrap();
        let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
        let mut cfg = test_arena_config("sim_exp_2");
        cfg.mode = BedwarsMode::Solo;
        cfg.team_size = 1;
        cfg.max_players = 2;
        seed_arena_world(&mock, &cfg);
        bw.register_arena(cfg.clone()).unwrap();

        let winners_seen: Arc<parking_lot::Mutex<Vec<Option<TeamColor>>>> =
            Arc::new(parking_lot::Mutex::new(Vec::new()));
        let w_clone = Arc::clone(&winners_seen);
        pm.events()
            .register::<BedwarsGameEndEvent, _>("spy", EventPriority::Monitor, move |ev| {
                w_clone.lock().push(ev.winning_team);
            });

        let alice = add_test_player(&mock, 1, "Alice");
        let bob = add_test_player(&mock, 2, "Bob");
        bw.join_arena(alice, "sim_exp_2").unwrap();
        bw.join_arena(bob, "sim_exp_2").unwrap();
        bw.force_start("sim_exp_2").unwrap();

        // Both disconnect on the same tick with beds alive -> identical expires_at_tick
        for (u, name) in [(alice, "Alice"), (bob, "Bob")] {
            pm.events().fire(&mut PlayerQuitEvent {
                uuid: u,
                username: name.to_string(),
                quit_message: None,
            });
            mock.remove_player(u);
        }

        // Advance past default 120s reconnect grace (2400 ticks)
        let mut tick = 0_u64;
        tick_n(&pm, &mock, &mut tick, 2410);

        let recorded = winners_seen.lock().clone();
        assert_eq!(
            recorded,
            vec![None],
            "simultaneous reconnect expiry must end in Draw (None), never a phantom winner"
        );
        assert_eq!(bw.get_stats(alice).unwrap().wins, 0);
        assert_eq!(bw.get_stats(alice).unwrap().losses, 1);
        assert_eq!(bw.get_stats(bob).unwrap().wins, 0);
        assert_eq!(bw.get_stats(bob).unwrap().losses, 1);

        pm.disable_all();
    }

    // Part B: 3-team match where Green is already spectating (players non-empty) and Red + Blue expire together
    {
        let dir = tempfile::tempdir().unwrap();
        let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
        let mut cfg = test_arena_config("sim_exp_3");
        cfg.mode = BedwarsMode::Solo;
        cfg.team_size = 1;
        cfg.min_players = 3;
        cfg.max_players = 3;
        cfg.teams.push(TeamArenaConfig {
            color: TeamColor::Green,
            spawn: LocConfig::new(0.5, 65.0, 20.5, 180.0, 0.0),
            bed_foot: Vec3Config::new(0, 65, 15),
            bed_head: Vec3Config::new(0, 65, 14),
            forge: LocConfig::new(0.5, 65.0, 22.5, 0.0, 0.0),
            shop_npc: LocConfig::new(3.5, 65.0, 20.5, 0.0, 0.0),
            upgrade_npc: LocConfig::new(-3.5, 65.0, 20.5, 0.0, 0.0),
        });
        seed_arena_world(&mock, &cfg);
        bw.register_arena(cfg.clone()).unwrap();

        let winners_seen: Arc<parking_lot::Mutex<Vec<Option<TeamColor>>>> =
            Arc::new(parking_lot::Mutex::new(Vec::new()));
        let w_clone = Arc::clone(&winners_seen);
        pm.events()
            .register::<BedwarsGameEndEvent, _>("spy3", EventPriority::Monitor, move |ev| {
                w_clone.lock().push(ev.winning_team);
            });

        let p1 = add_test_player(&mock, 1, "P1");
        let p2 = add_test_player(&mock, 2, "P2");
        let p3 = add_test_player(&mock, 3, "P3");
        for p in [p1, p2, p3] {
            bw.join_arena(p, "sim_exp_3").unwrap();
        }
        bw.force_start("sim_exp_3").unwrap();

        // Eliminate Green so Green stays online as a spectator while Red and Blue remain active
        let green_player = [p1, p2, p3]
            .into_iter()
            .find(|&p| bw.player_team(p) == Some(TeamColor::Green))
            .unwrap();
        let other_players: Vec<Uuid> = [p1, p2, p3]
            .into_iter()
            .filter(|&p| p != green_player)
            .collect();
        let breaker = other_players[0];
        let mut break_green_bed = BlockBreakEvent {
            uuid: breaker,
            pos: BlockPos::new(0, 65, 15),
            previous_state: BlockState::new(26, 0),
            cancelled: false,
        };
        pm.events().fire(&mut break_green_bed);
        assert!(!break_green_bed.is_cancelled());
        let mut kill_green = PlayerDamageEvent {
            uuid: green_player,
            attacker: Some(breaker),
            damage: 30.0,
            cause: DamageCause::Melee,
            cancelled: false,
        };
        pm.events().fire(&mut kill_green);

        // Now Red and Blue both disconnect on the exact same tick while Green watches as spectator
        for &u in &other_players {
            let uname = mock.get_player(u).unwrap().username;
            pm.events().fire(&mut PlayerQuitEvent {
                uuid: u,
                username: uname,
                quit_message: None,
            });
            mock.remove_player(u);
        }

        let mut tick = 0_u64;
        tick_n(&pm, &mock, &mut tick, 2410);

        let recorded = winners_seen.lock().clone();
        assert_eq!(
            recorded,
            vec![None],
            "simultaneous expiry of last two teams with online spectator must produce Draw (None)"
        );

        pm.disable_all();
    }
}

#[test]
fn disconnect_while_dead_rejoin_does_not_double_downgrade_gear() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let mut cfg = test_arena_config("no_dbl_dg");
    cfg.mode = BedwarsMode::Solo;
    cfg.team_size = 1;
    cfg.max_players = 2;
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "no_dbl_dg").unwrap();
    bw.join_arena(bob, "no_dbl_dg").unwrap();
    bw.force_start("no_dbl_dg").unwrap();

    // Give Alice plenty of Iron + Gold and buy Pickaxe tiers 1 -> 2 -> 3 -> 4 (Diamond Pickaxe)
    mock.give_item(alice, ItemStack::new(265, 64, 0));
    mock.give_item(alice, ItemStack::new(266, 64, 0));
    bw.open_item_shop(alice).unwrap();
    // Switch to Tools tab (slot 4)
    pm.events().fire(&mut InventoryClickEvent {
        uuid: alice,
        window_id: 1,
        slot: 4,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    });
    for _ in 0..4 {
        pm.events().fire(&mut InventoryClickEvent {
            uuid: alice,
            window_id: 1,
            slot: 20, // pickaxe_upgrade
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        });
    }
    assert!(
        mock.get_player_inventory(alice)
            .into_iter()
            .flatten()
            .any(|s| s.item_id == 278),
        "Alice must hold Diamond Pickaxe (tier 4) before death"
    );

    // 1. Kill Alice -> downgrades tier 4 (Diamond) -> tier 3 (Gold) and enters 5s respawn countdown
    let mut lethal = PlayerDamageEvent {
        uuid: alice,
        attacker: Some(bob),
        damage: 25.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut lethal);
    assert!(lethal.is_cancelled());

    // 2. While DEAD in respawn countdown, Alice disconnects and reconnects
    let alice_snap = mock.get_player(alice).unwrap();
    pm.events().fire(&mut PlayerQuitEvent {
        uuid: alice,
        username: "Alice".to_string(),
        quit_message: None,
    });
    mock.remove_player(alice);

    // Rejoin online and commit_rejoin
    mock.add_player(alice_snap.clone());
    bw.rejoin_arena(alice).unwrap();

    // Complete 5s respawn countdown (100+ ticks)
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 110);
    assert!(
        mock.get_player_inventory(alice)
            .into_iter()
            .flatten()
            .any(|s| s.item_id == 285),
        "disconnect-while-dead + rejoin must preserve Gold Pickaxe (tier 3, 285) without double-downgrading to Iron (257)!"
    );

    // 3. Contrast: disconnect while ALIVE with Gold Pickaxe (tier 3) -> MUST downgrade once to Iron (257)
    pm.events().fire(&mut PlayerQuitEvent {
        uuid: alice,
        username: "Alice".to_string(),
        quit_message: None,
    });
    mock.remove_player(alice);
    mock.add_player(alice_snap);
    bw.rejoin_arena(alice).unwrap();
    tick_n(&pm, &mock, &mut tick, 110);
    assert!(
        mock.get_player_inventory(alice)
            .into_iter()
            .flatten()
            .any(|s| s.item_id == 257),
        "disconnect-while-alive + rejoin must downgrade once from Gold (285) to Iron Pickaxe (257)"
    );

    pm.disable_all();
}

#[test]
fn special_items_potions_and_spawn_eggs_damage_aware_atomic_consumption_and_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("dmg_consume");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "dmg_consume").unwrap();
    bw.join_arena(bob, "dmg_consume").unwrap();
    bw.force_start("dmg_consume").unwrap();

    // 1. Potions: slot 36 = Speed (373:8226), slot 37 = Invisibility (373:8206)
    mock.clear_inventory(alice);
    mock.set_player_slot(alice, 36, Some(ItemStack::new(373, 1, 8226)));
    mock.set_player_slot(alice, 37, Some(ItemStack::new(373, 1, 8206)));

    // Spoofed Jump potion (373:8203) consumption must NOT grant Jump and must NOT touch Speed or Invis!
    let mut spoof_jump = PlayerItemConsumeEvent {
        uuid: alice,
        slot: 36,
        item: ItemStack::new(373, 1, 8203),
        cancelled: false,
    };
    pm.events().fire(&mut spoof_jump);
    assert!(spoof_jump.is_cancelled());
    assert!(
        !mock.potion_effects(alice).contains_key(&8),
        "must not grant Jump V when player has no Jump potion (373:8203)"
    );
    assert_eq!(
        mock.get_player_slot(alice, 36).map(|s| (s.item_id, s.damage)),
        Some((373, 8226)),
        "Speed potion must remain untouched"
    );
    assert_eq!(
        mock.get_player_slot(alice, 37).map(|s| (s.item_id, s.damage)),
        Some((373, 8206)),
        "Invisibility potion must remain untouched"
    );

    // Drinking Invisibility (373:8206) even if slot points to 36 must skip 373:8226 and consume ONLY 373:8206 in slot 37!
    let mut drink_invis = PlayerItemConsumeEvent {
        uuid: alice,
        slot: 36,
        item: ItemStack::new(373, 1, 8206),
        cancelled: false,
    };
    pm.events().fire(&mut drink_invis);
    assert!(drink_invis.is_cancelled());
    assert!(mock.potion_effects(alice).contains_key(&14));
    assert_eq!(
        mock.get_player_slot(alice, 36).map(|s| (s.item_id, s.damage)),
        Some((373, 8226)),
        "Speed potion in slot 36 must NOT be consumed when drinking Invisibility"
    );
    assert!(
        mock.get_player_slot(alice, 37).is_none(),
        "exact matching Invisibility potion in slot 37 must be consumed"
    );

    // 2. Spawn Eggs & Dream Defender bounds validation
    mock.clear_inventory(alice);
    mock.set_player_slot(alice, 36, Some(ItemStack::new(383, 1, 60))); // Bedbug egg ONLY
    let mobs_before = mock.active_mobs().len();
    let mut spoof_golem = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(383, 1, 99)),
        clicked_block: Some(BlockPos::new(10, 64, 10)),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut spoof_golem);
    assert!(spoof_golem.is_cancelled());
    assert_eq!(
        mock.active_mobs().len(),
        mobs_before,
        "must not spawn Iron Golem when player only holds Bedbug egg (383:60)"
    );
    assert_eq!(
        mock.get_player_slot(alice, 36).map(|s| (s.item_id, s.damage)),
        Some((383, 60)),
        "Bedbug egg (383:60) must NOT be consumed by Dream Defender (383:99) interact"
    );

    // Dream Defender out-of-bounds must be rejected BEFORE consuming egg or spawning mob
    mock.set_player_slot(alice, 36, Some(ItemStack::new(383, 1, 99)));
    let mut oob_golem = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(383, 1, 99)),
        clicked_block: Some(BlockPos::new(200, 64, 200)), // outside bounds_max (100, 130, 100)
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut oob_golem);
    assert!(oob_golem.is_cancelled());
    assert_eq!(mock.active_mobs().len(), mobs_before);
    assert_eq!(
        mock.get_player_slot(alice, 36).map(|s| (s.item_id, s.damage)),
        Some((383, 99)),
        "out-of-bounds Dream Defender attempt must not consume spawn egg"
    );

    // In-bounds Dream Defender succeeds and consumes exact egg
    let mut ok_golem = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(383, 1, 99)),
        clicked_block: Some(BlockPos::new(10, 64, 10)),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut ok_golem);
    assert!(ok_golem.is_cancelled());
    assert_eq!(mock.active_mobs().len(), mobs_before + 1);
    assert!(mock.get_player_slot(alice, 36).is_none());

    // 3. Empty-inventory spoofs for Fireball, BridgeEgg, EnderPearl, AutoTnt must NOT spawn objects
    mock.clear_inventory(alice);
    let objs_before = mock.active_objects().len();
    for item_id in [385_i16, 344, 368] {
        let mut spoof = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(item_id, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        pm.events().fire(&mut spoof);
        assert!(spoof.is_cancelled());
    }
    let mut spoof_tnt = BlockPlaceEvent {
        uuid: alice,
        pos: BlockPos::new(10, 65, 10),
        placed_against: BlockPos::new(10, 64, 10),
        new_state: BlockState::new(46, 0),
        cancelled: false,
    };
    pm.events().fire(&mut spoof_tnt);
    assert!(spoof_tnt.is_cancelled());
    assert_eq!(
        mock.active_objects().len(),
        objs_before,
        "spoofed special items without matching inventory item must spawn zero projectiles/TNT"
    );

    pm.disable_all();
}

#[test]
fn give_currency_chunks_overflow_drops_and_stats_concurrent_reads() {
    // 1. give_currency_chunks drops overflow stacks when inventory is completely full
    let mock = MockServerHandle::new();
    let alice = add_test_player(&mock, 1, "OverflowPlayer");
    for slot in 9..45 {
        mock.set_player_slot(alice, slot, Some(ItemStack::new(1, 1, 0)));
    }
    a05777mc_bedwars::shop::give_currency_chunks(&mock, alice, Currency::Iron, 80);
    let dropped_iron: i32 = mock
        .active_drops()
        .values()
        .filter(|d| d.item.item_id == 265)
        .map(|d| i32::from(d.item.count))
        .sum();
    assert_eq!(
        dropped_iron, 80,
        "full-inventory give_currency_chunks must drop all 80 Iron instead of silently deleting it"
    );

    // 2. FileStatsStorage allows concurrent load_stats / top_leaderboard / find_by_name alongside save_stats
    let dir = tempfile::tempdir().unwrap();
    let stats_path = dir.path().join("concurrent_stats.json");
    let storage = Arc::new(a05777mc_bedwars::stats::FileStatsStorage::open(&stats_path).unwrap());
    let mut handles = Vec::new();
    for w in 0..4_u64 {
        let st = Arc::clone(&storage);
        handles.push(std::thread::spawn(move || {
            let uid = Uuid::new_v4();
            for step in 1..=10_u64 {
                let mut rec = st.load_stats(uid, &format!("Writer{w}")).unwrap();
                rec.wins = step;
                rec.coins = step * 100;
                st.save_stats(&rec).unwrap();
            }
        }));
    }
    for _ in 0..4 {
        let st = Arc::clone(&storage);
        handles.push(std::thread::spawn(move || {
            for _ in 0..40 {
                let _ = st.top_leaderboard(LeaderboardMetric::Wins, 10).unwrap();
                let _ = st.find_by_name("Writer0");
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    storage.flush_now().unwrap();
    let reloaded = a05777mc_bedwars::stats::FileStatsStorage::open(&stats_path).unwrap();
    let top = reloaded.top_leaderboard(LeaderboardMetric::Wins, 10).unwrap();
    assert_eq!(top.len(), 4);
    assert!(top.iter().all(|e| e.value == 10));
}

#[test]
fn english_mode_all_139_arena_names_scoreboards_shop_and_upgrades_have_zero_cjk() {
    use a05777mc_types::ServerLanguage;

    fn has_cjk(s: &str) -> bool {
        s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
    }

    // 1. Verify EVERY real arena config in `config/bedwars/arenas/*.toml` has a clean English name
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let arenas_dir = repo_root.join("config/bedwars/arenas");
    let mut arena_count = 0usize;
    for entry in std::fs::read_dir(&arenas_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        let cfg: ArenaConfig = toml::from_str(&raw)
            .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));
        let en_name = cfg.localized_display_name(ServerLanguage::En);
        assert!(
            !en_name.is_empty() && !has_cjk(&en_name),
            "Arena '{}' ({}) produced invalid English display name: '{en_name}'",
            cfg.id,
            cfg.display_name
        );
        arena_count += 1;
    }
    assert_eq!(
        arena_count,
        36,
        "Expected 36 original arena configs, found {arena_count}"
    );

    // 2. Spin up BedwarsPlugin on an English MockServerHandle and verify Waiting, 4-team, and 8-team scoreboards
    let tmp = tempfile::tempdir().unwrap();
    let mock = Arc::new(MockServerHandle::with_language(ServerLanguage::En));
    let mut pm = PluginManager::new();
    mock.attach_event_bus(Arc::clone(pm.events()));
    pm.register_static(Box::new(BedwarsPlugin::with_config_root(tmp.path())))
        .unwrap();
    pm.enable_all(
        &tmp.path().join("plugins_data"),
        Arc::clone(&mock) as Arc<dyn ServerHandle>,
    )
    .unwrap();
    let bw = pm.services().get::<Arc<dyn BedwarsApi>>().unwrap();

    // 2a. 2-team (<= 4 teams) arena with bilingual display_name
    let mut arena2 = test_arena_config("acropolis_en");
    arena2.display_name = "空岛遗迹 (Acropolis)".to_string();
    arena2.mode = BedwarsMode::Quads;
    seed_arena_world(&mock, &arena2);
    bw.register_arena(arena2.clone()).unwrap();

    let p1 = add_test_player(&mock, 1, "Alice");
    let p2 = add_test_player(&mock, 2, "Bob");
    bw.join_arena(p1, "acropolis_en").unwrap();

    // Advance 20 ticks so Waiting scoreboard renders
    let mut tick = 0u64;
    for _ in 0..20 {
        tick += 1;
        pm.scheduler().tick(tick, mock.as_ref());
    }
    let (wait_title, wait_lines) = mock
        .sidebar_scoreboard(p1)
        .expect("English Waiting scoreboard rendered");
    assert_eq!(wait_title, "§e§lBED WARS");
    assert!(wait_lines.len() <= 15);
    assert_eq!(
        wait_lines.get(wait_lines.len() - 2).map(String::as_str),
        Some("§etest.rustmc.dev")
    );
    assert_eq!(wait_lines.last().map(String::as_str), Some("§7by a05777"));
    let wait_joined = wait_lines.join("\n");
    assert!(wait_joined.contains("Map: §aAcropolis"), "wait_joined:\n{wait_joined}");
    assert!(wait_joined.contains("Mode: §aQuads"), "wait_joined:\n{wait_joined}");
    assert!(wait_joined.contains("Waiting..."), "wait_joined:\n{wait_joined}");
    assert!(!has_cjk(&wait_joined), "English Waiting scoreboard has CJK:\n{wait_joined}");

    // Start 2-team match -> verify Playing <= 4 teams scoreboard + NPCs + Shop + Upgrades
    bw.join_arena(p2, "acropolis_en").unwrap();
    bw.force_start("acropolis_en").unwrap();
    for _ in 0..20 {
        tick += 1;
        pm.scheduler().tick(tick, mock.as_ref());
    }
    let (play2_title, play2_lines) = mock
        .sidebar_scoreboard(p1)
        .expect("English 2-team Playing scoreboard rendered");
    assert_eq!(play2_title, "§e§lBED WARS");
    assert!(play2_lines.len() <= 15);
    assert_eq!(
        play2_lines.get(play2_lines.len() - 2).map(String::as_str),
        Some("§etest.rustmc.dev")
    );
    assert_eq!(play2_lines.last().map(String::as_str), Some("§7by a05777"));
    let play2_joined = play2_lines.join("\n");
    assert!(play2_joined.contains("(YOU)"), "play2_joined:\n{play2_joined}");
    assert!(play2_joined.contains("Diamond II:"), "play2_joined:\n{play2_joined}");
    assert!(play2_joined.contains("Final Kills:"), "play2_joined:\n{play2_joined}");
    assert!(!has_cjk(&play2_joined), "English 2-team scoreboard has CJK:\n{play2_joined}");

    // Verify Shop & Upgrades GUIs have zero CJK
    mock.clear_recorded();
    bw.open_item_shop(p1).unwrap();
    let shop_gui = mock
        .opened_guis()
        .pop()
        .expect("English Item Shop opened");
    let shop_title = shop_gui.title.to_plain_text();
    assert!(!has_cjk(&shop_title), "English shop title has CJK: {shop_title}");
    assert!(shop_title.contains("Quick Buy"), "shop_title: {shop_title}");
    for (_, item) in &shop_gui.items {
        if let Some(name) = item.display_name() {
            assert!(!has_cjk(&name), "English shop item name has CJK: {name}");
        }
        for l in item.lore() {
            assert!(!has_cjk(&l), "English shop item lore has CJK: {l}");
        }
    }

    mock.clear_recorded();
    bw.open_upgrades_shop(p1).unwrap();
    let upg_gui = mock
        .opened_guis()
        .pop()
        .expect("English Upgrades GUI opened");
    let upg_title = upg_gui.title.to_plain_text();
    assert!(!has_cjk(&upg_title), "English upgrades title has CJK: {upg_title}");
    assert!(upg_title.contains("Upgrades"), "upg_title: {upg_title}");
    for (_, item) in &upg_gui.items {
        if let Some(name) = item.display_name() {
            assert!(!has_cjk(&name), "English upgrade item name has CJK: {name}");
        }
        for l in item.lore() {
            assert!(!has_cjk(&l), "English upgrade item lore has CJK: {l}");
        }
    }

    // 2b. 8-team compact scoreboard in English (strictly <= 15 lines, ends with §7by a05777, zero CJK!)
    let mut arena8 = test_arena_config("solo_8team_en");
    arena8.display_name = "灯塔 (Lighthouse)".to_string();
    arena8.mode = BedwarsMode::Solo;
    arena8.max_players = 8;
    arena8.teams = [
        TeamColor::Red,
        TeamColor::Blue,
        TeamColor::Green,
        TeamColor::Yellow,
        TeamColor::Aqua,
        TeamColor::White,
        TeamColor::Pink,
        TeamColor::Gray,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, color)| {
        let base_x = -60 + (i as i32) * 16;
        TeamArenaConfig {
            color,
            spawn: LocConfig::new(f64::from(base_x) + 0.5, 65.0, 0.5, 0.0, 0.0),
            bed_foot: Vec3Config::new(base_x, 65, 4),
            bed_head: Vec3Config::new(base_x, 65, 5),
            forge: LocConfig::new(f64::from(base_x) + 0.5, 65.0, -4.5, 0.0, 0.0),
            shop_npc: LocConfig::new(f64::from(base_x) - 2.5, 65.0, 0.5, 0.0, 0.0),
            upgrade_npc: LocConfig::new(f64::from(base_x) + 2.5, 65.0, 0.5, 0.0, 0.0),
        }
    })
    .collect();
    seed_arena_world(&mock, &arena8);
    bw.register_arena(arena8).unwrap();

    let p3 = add_test_player(&mock, 3, "SoloA");
    let p4 = add_test_player(&mock, 4, "SoloB");
    bw.join_arena(p3, "solo_8team_en").unwrap();
    bw.join_arena(p4, "solo_8team_en").unwrap();
    bw.force_start("solo_8team_en").unwrap();
    for _ in 0..20 {
        tick += 1;
        pm.scheduler().tick(tick, mock.as_ref());
    }

    let (play8_title, play8_lines) = mock
        .sidebar_scoreboard(p3)
        .expect("English 8-team compact scoreboard rendered");
    assert_eq!(play8_title, "§e§lBED WARS");
    assert!(
        play8_lines.len() <= 15,
        "8-team compact English scoreboard exceeded 15 lines ({}): {play8_lines:#?}",
        play8_lines.len()
    );
    assert_eq!(
        play8_lines.get(play8_lines.len() - 2).map(String::as_str),
        Some("§etest.rustmc.dev")
    );
    assert_eq!(play8_lines.last().map(String::as_str), Some("§7by a05777"));
    let play8_joined = play8_lines.join("\n");
    assert!(play8_joined.contains("Kills: §a0 §7| §fFinals: §a0"), "play8_joined:\n{play8_joined}");
    assert!(play8_joined.contains("Beds Broken: §a0"), "play8_joined:\n{play8_joined}");
    assert!(play8_joined.contains("(YOU)"), "play8_joined:\n{play8_joined}");
    assert!(!has_cjk(&play8_joined), "English 8-team scoreboard has CJK:\n{play8_joined}");

    pm.disable_all();
}

#[test]
fn idle_arena_unloads_world_after_120s_and_reloads_on_next_join_plus_batch_placed_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("idle_unload");
    let world_name = cfg.world_name.clone();
    bw.register_arena(cfg).unwrap();

    // 1. First player joins -> lazily loads arena world & spawns NPCs/holograms
    let alice = add_test_player(&mock, 1, "Alice");
    bw.join_arena(alice, "idle_unload").unwrap();
    assert!(mock.world_names().contains(&world_name));
    assert!(!mock.active_npcs().is_empty());
    assert!(!mock.active_holograms().is_empty());

    // Batch placed-block registration works in a single lock call
    let batch_positions = [
        BlockPos::new(10, 65, 10),
        BlockPos::new(11, 65, 10),
        BlockPos::new(12, 65, 10),
    ];
    bw.register_placed_blocks_batch("idle_unload", &batch_positions)
        .unwrap();
    for pos in batch_positions {
        assert!(bw.is_block_player_placed("idle_unload", pos));
    }

    // 2. Player leaves -> arena becomes idle; ticking 2,399 ticks keeps world loaded,
    //    and tick 2,400 (120s) despawns static entities & unloads the world!
    bw.leave_arena(alice).unwrap();
    let mut tick = 0_u64;
    tick_n(
        &pm,
        &mock,
        &mut tick,
        a05777mc_bedwars::arena::IDLE_WORLD_UNLOAD_TICKS - 1,
    );
    assert!(mock.world_names().contains(&world_name));

    tick_n(&pm, &mock, &mut tick, 1);
    assert!(
        !mock.world_names().contains(&world_name),
        "idle arena world must be unloaded after IDLE_WORLD_UNLOAD_TICKS"
    );
    assert!(
        mock.active_npcs().is_empty(),
        "static NPCs must be despawned on idle unload"
    );
    assert!(
        mock.active_holograms().is_empty(),
        "static holograms must be despawned on idle unload"
    );

    // 3. Next player joining cleanly reloads the world and respawns NPCs/holograms
    bw.join_arena(alice, "idle_unload").unwrap();
    assert!(mock.world_names().contains(&world_name));
    assert!(!mock.active_npcs().is_empty());
    assert!(!mock.active_holograms().is_empty());

    pm.disable_all();
}

#[test]
fn bedwars_arena_npcs_use_mojang_signed_skins_for_shop_and_upgrades() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("npc_skins_arena");
    let team_count = cfg.teams.len();
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "npc_skins_arena").unwrap();
    bw.join_arena(bob, "npc_skins_arena").unwrap();
    bw.force_start("npc_skins_arena").unwrap();

    let (a05777_value, a05777_signature) = a05777mc_bedwars::npc_skins::item_shop_skin();
    let (a057_value, a057_signature) = a05777mc_bedwars::npc_skins::team_upgrades_skin();
    assert_eq!(
        a05777mc_bedwars::npc_skins::lookup_builtin_npc_skin("a05777"),
        Some((a05777_value, a05777_signature))
    );
    assert_eq!(
        a05777mc_bedwars::npc_skins::lookup_builtin_npc_skin("a057"),
        Some((a057_value, a057_signature))
    );

    let active_npcs = mock.active_npcs();
    assert_eq!(
        active_npcs.len(),
        team_count * 2,
        "expected 1 shop NPC and 1 upgrade NPC per team"
    );

    let mut shop_count = 0usize;
    let mut upgrade_count = 0usize;
    for npc in active_npcs.values() {
        assert!(npc.look_at_players, "NPC {} must look at players", npc.id);
        if npc.id.contains(":shop:") {
            shop_count += 1;
            assert_eq!(
                npc.skin_value.as_deref(),
                Some(a05777_value),
                "Item Shop NPC {} must use a05777 skin value",
                npc.id
            );
            assert_eq!(
                npc.skin_signature.as_deref(),
                Some(a05777_signature),
                "Item Shop NPC {} must use a05777 skin signature",
                npc.id
            );
        } else if npc.id.contains(":upgrade:") {
            upgrade_count += 1;
            assert_eq!(
                npc.skin_value.as_deref(),
                Some(a057_value),
                "Team Upgrades NPC {} must use a057 skin value",
                npc.id
            );
            assert_eq!(
                npc.skin_signature.as_deref(),
                Some(a057_signature),
                "Team Upgrades NPC {} must use a057 skin signature",
                npc.id
            );
        } else {
            panic!("unexpected BedWars NPC id: {}", npc.id);
        }
    }

    assert_eq!(shop_count, team_count);
    assert_eq!(upgrade_count, team_count);

    pm.disable_all();
}

#[test]
fn spectator_returning_to_lobby_exits_spectator_and_invisibility_before_world_transfer() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    mock.attach_event_bus(Arc::clone(pm.events()));
    mock.load_world("bw_lobby", std::path::Path::new("maps/bw_lobby"), "flat")
        .unwrap();

    let cfg = test_arena_config("spec_return");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let cfg_next = test_arena_config("spec_next");
    seed_arena_world(&mock, &cfg_next);
    bw.register_arena(cfg_next.clone()).unwrap();

    // Observe the player's EXACT gamemode & invisibility at EventPriority::Lowest inside
    // `transfer_player_world` (BEFORE `LobbyPlugin`'s Normal listener runs — matching what
    // `sync_player_visibility_for_target` sees when sending `SpawnPlayer` to destination viewers).
    let observed = Arc::new(parking_lot::Mutex::new(Vec::<(
        Uuid,
        String,
        String,
        GameMode,
        bool,
    )>::new()));
    {
        let obs = Arc::clone(&observed);
        let m = Arc::clone(&mock);
        pm.events().register::<PlayerWorldChangeEvent, _>(
            "observer",
            EventPriority::Lowest,
            move |ev| {
                let snap = m.get_player(ev.uuid).expect("player online during transfer");
                obs.lock().push((
                    ev.uuid,
                    ev.from_world.clone(),
                    ev.to_world.clone(),
                    snap.gamemode,
                    snap.invisible,
                ));
            },
        );
    }
    // Simulate `LobbyPlugin` at EventPriority::Normal equipping the lobby hotbar & Adventure.
    {
        let m = Arc::clone(&mock);
        pm.events().register::<PlayerWorldChangeEvent, _>(
            "mock_lobby",
            EventPriority::Normal,
            move |ev| {
                if ev.to_world == "bw_lobby" {
                    let _ = m.set_gamemode(ev.uuid, GameMode::Adventure);
                    m.set_invisible(ev.uuid, false);
                    m.clear_inventory(ev.uuid);
                    m.set_player_slot(ev.uuid, 36, Some(ItemStack::new(345, 1, 0)));
                }
            },
        );
    }

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    let charlie = add_test_player(&mock, 3, "Charlie");
    for pid in [alice, bob, charlie] {
        mock.transfer_player_world(pid, "bw_lobby", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    }

    // 1. Match reset path: eliminated Spectator (Bob) + invisible winner (Alice) return to bw_lobby
    bw.join_arena(alice, "spec_return").unwrap();
    bw.join_arena(bob, "spec_return").unwrap();
    bw.force_start("spec_return").unwrap();

    // Alice drinks Invisibility Potion and keeps it active through victory
    mock.set_player_slot(alice, 36, Some(ItemStack::new(373, 1, 8238)));
    let mut consume_invis = PlayerItemConsumeEvent {
        uuid: alice,
        slot: 36,
        item: ItemStack::new(373, 1, 8238),
        cancelled: false,
    };
    pm.events().fire(&mut consume_invis);
    assert!(mock.get_player(alice).unwrap().invisible);

    // Alice breaks Bob's bed and final-kills Bob -> Bob enters Spectator, match enters Ending
    let bob_team = bw.player_team(bob).unwrap();
    let bob_bed_foot = cfg
        .teams
        .iter()
        .find(|t| t.color == bob_team)
        .unwrap()
        .bed_foot
        .to_block_pos();
    let mut break_bed = BlockBreakEvent {
        uuid: alice,
        pos: bob_bed_foot,
        previous_state: BlockState::new(26, 0),
        cancelled: false,
    };
    pm.events().fire(&mut break_bed);
    assert!(!break_bed.is_cancelled());

    let mut void_fall = PlayerMoveEvent {
        uuid: bob,
        from: Location::new(0.5, 40.0, 0.5, 0.0, 0.0, false),
        to: Location::new(0.5, 30.0, 0.5, 0.0, 0.0, false),
        cancelled: false,
    };
    pm.events().fire(&mut void_fall);
    let bob_snap = mock.get_player(bob).unwrap();
    assert_eq!(bob_snap.gamemode, GameMode::Adventure);
    assert!(bob_snap.invisible, "final-killed permanent spectator must be invisible");
    assert_eq!(
        mock.player_flight(bob),
        (true, true),
        "final-killed permanent spectator must have flight enabled"
    );
    assert_eq!(
        mock.get_player_slot(bob, 36).map(|s| s.item_id),
        Some(345),
        "final-killed permanent spectator must receive Compass (345)"
    );
    assert_eq!(
        mock.get_player_slot(bob, 44).map(|s| s.item_id),
        Some(355),
        "final-killed permanent spectator must receive Red Bed (355)"
    );
    assert!(
        mock.is_player_hidden(alice, bob),
        "final-killed permanent spectator must be hidden from alive players"
    );
    assert_eq!(bw.get_arena("spec_return").unwrap().state, ArenaState::Ending);

    observed.lock().clear();
    mock.clear_recorded();
    let mut tick = 0_u64;
    // Tick 6s (120 ticks) -> perform_reset returns both Bob (Spectator) and Alice (invisible) to bw_lobby
    tick_n(&pm, &mock, &mut tick, 120);
    assert_eq!(bw.get_arena("spec_return").unwrap().state, ArenaState::Waiting);

    {
        let obs = observed.lock();
        let bob_return = obs
            .iter()
            .find(|(u, _, to, _, _)| *u == bob && to == "bw_lobby")
            .expect("Bob must transfer back to bw_lobby on match reset");
        assert_eq!(
            bob_return.3,
            GameMode::Adventure,
            "eliminated Spectator must exit Spectator BEFORE transfer_player_world to bw_lobby"
        );
        assert!(
            !bob_return.4,
            "eliminated Spectator must not be invisible during transfer_player_world to bw_lobby"
        );

        let alice_return = obs
            .iter()
            .find(|(u, _, to, _, _)| *u == alice && to == "bw_lobby")
            .expect("Alice must transfer back to bw_lobby on match reset");
        assert_eq!(
            alice_return.3,
            GameMode::Adventure,
            "returning winner must already be Adventure during transfer_player_world to bw_lobby"
        );
        assert!(
            !alice_return.4,
            "invisibility-potion winner must have invisible cleared BEFORE transfer_player_world to bw_lobby"
        );
    }
    // Simulated LobbyPlugin hotbar compass (slot 36) must survive intact after execute_effects
    for pid in [alice, bob] {
        assert_eq!(
            mock.get_player_inventory(pid)[36]
                .as_ref()
                .map(|s| s.item_id),
            Some(345),
            "LobbyPlugin hotbar compass must not be wiped after transfer_player_world"
        );
        assert_eq!(mock.get_player(pid).unwrap().gamemode, GameMode::Adventure);
        assert!(!mock.get_player(pid).unwrap().invisible);
    }

    // 2. External spectator entering arena (must arrive in Hypixel soft-spectator Adventure +
    //    flight + invisible + hidden from alive players + Compass/Red Bed hotbar), then leaving
    //    to bw_lobby (must clear flight, invisible, and hidden pairs BEFORE transfer_player_world)
    bw.join_arena(alice, "spec_return").unwrap();
    bw.join_arena(bob, "spec_return").unwrap();
    bw.force_start("spec_return").unwrap();

    observed.lock().clear();
    bw.spectate_arena(charlie, "spec_return").unwrap();
    {
        let obs = observed.lock();
        let charlie_enter = obs
            .iter()
            .find(|(u, _, to, _, _)| *u == charlie && to == &cfg.world_name)
            .expect("Charlie must transfer into arena to spectate");
        assert_eq!(
            charlie_enter.3,
            GameMode::Adventure,
            "permanent spectator entering arena must use Adventure soft-spectator mode"
        );
        assert!(
            charlie_enter.4,
            "permanent spectator entering arena must already be invisible during transfer"
        );
    }
    assert_eq!(mock.player_flight(charlie), (true, true));
    assert!(mock.get_player(charlie).unwrap().invisible);
    assert!(mock.is_player_hidden(alice, charlie));
    assert!(mock.is_player_hidden(bob, charlie));
    assert_eq!(mock.get_player_slot(charlie, 36).map(|s| s.item_id), Some(345));
    assert_eq!(mock.get_player_slot(charlie, 44).map(|s| s.item_id), Some(355));

    observed.lock().clear();
    bw.leave_arena(charlie).unwrap();
    {
        let obs = observed.lock();
        let charlie_leave = obs
            .iter()
            .find(|(u, _, to, _, _)| *u == charlie && to == "bw_lobby")
            .expect("Charlie must transfer back to bw_lobby on /bw leave");
        assert_eq!(
            charlie_leave.3,
            GameMode::Adventure,
            "spectator leaving via /bw leave must remain Adventure BEFORE transfer_player_world"
        );
        assert!(
            !charlie_leave.4,
            "spectator leaving via /bw leave must clear invisible BEFORE transfer_player_world"
        );
    }
    assert_eq!(mock.player_flight(charlie), (false, false));
    assert!(!mock.is_player_hidden(alice, charlie));
    assert!(!mock.is_player_hidden(bob, charlie));

    // 3. Spectator joining another arena's waiting lobby directly (/bw join spec_next)
    bw.spectate_arena(charlie, "spec_return").unwrap();
    assert_eq!(mock.get_player(charlie).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(mock.player_flight(charlie), (true, true));
    assert!(mock.get_player(charlie).unwrap().invisible);
    observed.lock().clear();
    bw.join_arena(charlie, "spec_next").unwrap();
    {
        let obs = observed.lock();
        let charlie_join_next = obs
            .iter()
            .find(|(u, _, to, _, _)| *u == charlie && to == &cfg_next.world_name)
            .expect("Charlie must transfer to spec_next waiting lobby");
        assert_eq!(
            charlie_join_next.3,
            GameMode::Adventure,
            "Spectator joining another arena must be Adventure BEFORE transfer_player_world"
        );
        assert!(!charlie_join_next.4);
    }
    assert_eq!(mock.player_flight(charlie), (false, false));
    assert!(!mock.is_player_hidden(alice, charlie));

    // 4. Active player drinking Invisibility Potion then leaving mid-match via /bw leave
    mock.set_player_slot(alice, 36, Some(ItemStack::new(373, 1, 8238)));
    let mut consume_invis2 = PlayerItemConsumeEvent {
        uuid: alice,
        slot: 36,
        item: ItemStack::new(373, 1, 8238),
        cancelled: false,
    };
    pm.events().fire(&mut consume_invis2);
    assert!(mock.get_player(alice).unwrap().invisible);
    observed.lock().clear();
    bw.leave_arena(alice).unwrap();
    {
        let obs = observed.lock();
        let alice_leave = obs
            .iter()
            .find(|(u, _, to, _, _)| *u == alice && to == "bw_lobby")
            .expect("Alice must transfer to bw_lobby on mid-match /bw leave");
        assert_eq!(alice_leave.3, GameMode::Adventure);
        assert!(
            !alice_leave.4,
            "invisible player leaving mid-match must clear invisible BEFORE transfer_player_world"
        );
    }

    pm.disable_all();
}

#[test]
fn spectator_superseded_by_force_start_exits_spectator_before_transfer_and_receives_survival_kit() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    mock.load_world("bw_lobby", std::path::Path::new("maps/bw_lobby"), "flat")
        .unwrap();

    let cfg = test_arena_config("spec_start_fallback");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let observed = Arc::new(parking_lot::Mutex::new(Vec::<(
        Uuid,
        String,
        GameMode,
        bool,
    )>::new()));
    let force_override_to_creative = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let obs = Arc::clone(&observed);
        let m = Arc::clone(&mock);
        let override_flag = Arc::clone(&force_override_to_creative);
        pm.events().register::<PlayerWorldChangeEvent, _>(
            "observer",
            EventPriority::Lowest,
            move |ev| {
                let snap = m.get_player(ev.uuid).expect("player online during transfer");
                obs.lock()
                    .push((ev.uuid, ev.to_world.clone(), snap.gamemode, snap.invisible));
                if override_flag.load(Ordering::Relaxed) && ev.to_world == "bw_lobby" {
                    let _ = m.set_gamemode(ev.uuid, GameMode::Creative);
                }
            },
        );
    }

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "spec_start_fallback").unwrap();
    bw.join_arena(bob, "spec_start_fallback").unwrap();

    // Simulate Bob still being in another world as an invisible Spectator when `force_start` runs
    // -> `start_match` emits a fallback `TransferWorld` with `gamemode: Some(GameMode::Survival)`.
    mock.transfer_player_world(bob, "world", Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    mock.set_gamemode(bob, GameMode::Spectator).unwrap();
    mock.set_invisible(bob, true);
    mock.clear_inventory(bob);
    observed.lock().clear();
    mock.attach_event_bus(Arc::clone(pm.events()));

    bw.force_start("spec_start_fallback").unwrap();
    {
        let obs = observed.lock();
        let bob_start = obs
            .iter()
            .find(|(u, to, _, _)| *u == bob && to == &cfg.world_name)
            .expect("Bob must transfer into arena via start_match fallback");
        assert_eq!(
            bob_start.2,
            GameMode::Adventure,
            "Spectator superseded by start_match must exit Spectator via safe Adventure before transfer (neither Spectator nor premature Survival)"
        );
        assert!(
            !bob_start.3,
            "invisibility must be cleared before start_match fallback transfer"
        );
    }
    assert_eq!(mock.get_player(bob).unwrap().gamemode, GameMode::Survival);
    assert!(!mock.get_player(bob).unwrap().invisible);
    assert!(
        mock.get_player_inventory(bob)
            .into_iter()
            .flatten()
            .any(|s| s.item_id == 268),
        "Bob must receive Wooden Sword spawn kit after start_match fallback transfer"
    );

    // Also verify post-transfer verification restores Adventure if a listener overrode gamemode
    force_override_to_creative.store(true, Ordering::Relaxed);
    bw.leave_arena(bob).unwrap();
    assert_eq!(
        mock.get_player(bob).unwrap().gamemode,
        GameMode::Adventure,
        "post-transfer verification must restore Adventure if a world-change listener mutated gamemode"
    );

    pm.disable_all();
}

#[test]
fn stage2_party_aware_arena_selection_and_atomic_party_warp() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());

    // Two Doubles arenas (max_players = 4 each):
    // - `party_almost_full` has 3/4 solo players (only 1 free slot -> cannot fit 2-player party!)
    // - `party_roomy` has 1/4 solo player (3 free slots -> CAN fit 2-player party!)
    let cfg_tight = test_arena_config("party_almost_full");
    let cfg_roomy = test_arena_config("party_roomy");
    let cfg_quick = test_arena_config("party_quick");
    seed_arena_world(&mock, &cfg_tight);
    seed_arena_world(&mock, &cfg_roomy);
    seed_arena_world(&mock, &cfg_quick);
    bw.register_arena(cfg_tight).unwrap();
    bw.register_arena(cfg_roomy).unwrap();
    bw.register_arena(cfg_quick).unwrap();

    let solo1 = add_test_player(&mock, 1, "Solo1");
    let solo2 = add_test_player(&mock, 2, "Solo2");
    let solo3 = add_test_player(&mock, 3, "Solo3");
    let solo4 = add_test_player(&mock, 4, "Solo4");
    let solo5 = add_test_player(&mock, 5, "Solo5");
    let leader = add_test_player(&mock, 6, "PartyLeader");
    let member = add_test_player(&mock, 7, "PartyMember");
    let offline_member = Uuid::new_v4(); // offline party member -> skipped cleanly

    bw.join_arena(solo1, "party_almost_full").unwrap();
    bw.join_arena(solo2, "party_almost_full").unwrap();
    bw.join_arena(solo3, "party_almost_full").unwrap();
    bw.join_arena(solo4, "party_roomy").unwrap();

    // Register SocialApi (without PartyHook!) to verify SocialApi fallback works seamlessly.
    struct MockSocial {
        party: PartySnapshot,
    }
    impl SocialApi for MockSocial {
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
            self.party
                .members
                .contains(&uuid)
                .then(|| self.party.clone())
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
    pm.services().register(Arc::new(MockSocial {
        party: PartySnapshot {
            id: 7,
            leader,
            members: vec![leader, member, offline_member],
        },
    }) as Arc<dyn SocialApi>);

    // 1. Non-leader party member MUST be rejected from join_mode, quick_join, join_by_prefix, and join_arena!
    for err in [
        bw.join_mode(member, BedwarsMode::Doubles).unwrap_err(),
        bw.quick_join(member).unwrap_err(),
        bw.join_by_prefix(member, "party").unwrap_err(),
        bw.join_arena(member, "party_roomy").unwrap_err(),
    ] {
        let msg = err.to_string();
        assert!(
            msg.contains("只有队长") || msg.contains("Only the party leader"),
            "unexpected non-leader rejection error: {msg}"
        );
    }
    assert!(bw.player_arena(member).is_none());
    assert!(bw.player_arena(leader).is_none());

    // 2. Party leader joining `join_mode(Doubles)` MUST skip `party_almost_full` (3/4, only 1 slot)
    //    and atomically warp BOTH leader and online member into `party_roomy` (1/4 -> 3/4), skipping offline member!
    let chosen = bw.join_mode(leader, BedwarsMode::Doubles).unwrap();
    assert_eq!(chosen, "party_roomy");
    assert_eq!(bw.player_arena(leader).as_deref(), Some("party_roomy"));
    assert_eq!(bw.player_arena(member).as_deref(), Some("party_roomy"));
    assert_eq!(bw.get_arena("party_roomy").unwrap().player_count, 3);

    // 3. Force-start `party_roomy` -> SocialApi fallback places leader & member onto the SAME team!
    bw.force_start("party_roomy").unwrap();
    assert_eq!(
        bw.player_team(leader),
        bw.player_team(member),
        "SocialApi fallback must assign party leader and member to the same BedWars team"
    );
    assert_ne!(bw.player_team(leader), bw.player_team(solo4));

    // 4. Solo player (not in party) still fits into `party_almost_full` (3/4 -> 4/4) identically to before!
    bw.join_arena(solo5, "party_almost_full").unwrap();
    assert_eq!(bw.player_arena(solo5).as_deref(), Some("party_almost_full"));
    assert_eq!(bw.get_arena("party_almost_full").unwrap().player_count, 4);

    // 5. PartyHook takes priority over SocialApi; leader calling `quick_join` with a 2-player party
    //    warps both atomically into `party_quick` (the only arena with >= 2 free slots), and rejects
    //    if a party member is currently in an active `Playing` match!
    let p_lead = add_test_player(&mock, 8, "HookLeader");
    let p_mate = add_test_player(&mock, 9, "HookMate");
    struct HookParty {
        leader: Uuid,
        members: parking_lot::Mutex<Vec<Uuid>>,
    }
    impl PartyHook for HookParty {
        fn party_members(&self, u: Uuid) -> Option<Vec<Uuid>> {
            let m = self.members.lock();
            m.contains(&u).then(|| m.clone())
        }
        fn party_leader(&self, u: Uuid) -> Option<Uuid> {
            self.members
                .lock()
                .contains(&u)
                .then_some(self.leader)
        }
    }
    let hook = Arc::new(HookParty {
        leader: p_lead,
        members: parking_lot::Mutex::new(vec![p_lead, member]), // `member` is currently in Playing `party_roomy`!
    });
    bw.set_party_hook(Arc::clone(&hook) as Arc<dyn PartyHook>);
    assert!(
        bw.quick_join(p_lead).is_err(),
        "party join must reject when an online party member is currently in an active Playing arena"
    );
    assert!(bw.player_arena(p_lead).is_none());

    // Now pair `(p_lead, p_mate)` -> `quick_join` atomically warps BOTH into `party_quick`!
    *hook.members.lock() = vec![p_lead, p_mate];
    assert!(bw.quick_join(p_mate).is_err(), "non-leader quick_join must be rejected");
    let q_arena = bw.quick_join(p_lead).unwrap();
    assert_eq!(q_arena, "party_quick");
    assert_eq!(bw.player_arena(p_lead).as_deref(), Some("party_quick"));
    assert_eq!(bw.player_arena(p_mate).as_deref(), Some("party_quick"));

    pm.disable_all();
}

#[test]
fn stage2_three_tier_sub_lobby_return_and_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    mock.load_world("bw_lobby", dir.path(), "void").unwrap();
    mock.load_world("bedwars_lobby", dir.path(), "void").unwrap();

    let cfg = test_arena_config("tier3_lobby");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    struct MockLobbyApi {
        bw_world: parking_lot::Mutex<Option<String>>,
        sent: parking_lot::Mutex<Vec<(Uuid, LobbyKind)>>,
    }
    impl LobbyApi for MockLobbyApi {
        fn main_lobby_world(&self) -> String {
            "lobby".to_string()
        }
        fn bedwars_lobby_world(&self) -> Option<String> {
            self.bw_world.lock().clone()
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
                "bedwars_lobby" => Some(LobbyKind::BedWars),
                "duels_lobby" => Some(LobbyKind::Duels),
                "skywars_lobby" => Some(LobbyKind::SkyWars),
                _ => None,
            }
        }
        fn send_to_lobby(&self, server: &dyn ServerHandle, uuid: Uuid, kind: LobbyKind) -> bool {
            self.sent.lock().push((uuid, kind));
            let target = match kind {
                LobbyKind::BedWars => self.bedwars_lobby_world().unwrap_or_else(|| "bw_lobby".into()),
                LobbyKind::Duels => "duels_lobby".into(),
                LobbyKind::SkyWars => "skywars_lobby".into(),
                LobbyKind::Main => self.main_lobby_world(),
            };
            server.transfer_player_world(uuid, &target, Location::new(0.5, 65.0, 0.5, 180.0, 0.0, true))
        }
    }

    let lobby = Arc::new(MockLobbyApi {
        bw_world: parking_lot::Mutex::new(Some("bedwars_lobby".to_string())),
        sent: parking_lot::Mutex::new(Vec::new()),
    });
    pm.services()
        .register(Arc::clone(&lobby) as Arc<dyn LobbyApi>);

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");

    // 1. With LobbyApi providing loaded `bedwars_lobby`, leaving routes to `bedwars_lobby` via LobbyKind::BedWars!
    bw.join_arena(alice, "tier3_lobby").unwrap();
    bw.leave_arena(alice).unwrap();
    assert_eq!(mock.player_world(alice).as_deref(), Some("bedwars_lobby"));
    assert_eq!(mock.get_player(alice).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(*lobby.sent.lock(), vec![(alice, LobbyKind::BedWars)]);

    // 2. Match end & reset returns both winner & eliminated spectator to `bedwars_lobby` with clean inventory!
    lobby.sent.lock().clear();
    bw.join_arena(alice, "tier3_lobby").unwrap();
    bw.join_arena(bob, "tier3_lobby").unwrap();
    bw.force_start("tier3_lobby").unwrap();
    let bob_team = bw.player_team(bob).unwrap();
    let bob_bed = cfg
        .teams
        .iter()
        .find(|t| t.color == bob_team)
        .unwrap()
        .bed_foot
        .to_block_pos();
    let mut break_bed = BlockBreakEvent {
        uuid: alice,
        pos: bob_bed,
        previous_state: BlockState::new(26, 0),
        cancelled: false,
    };
    pm.events().fire(&mut break_bed);
    let mut lethal = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 40.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut lethal);
    assert_eq!(bw.get_arena("tier3_lobby").unwrap().state, ArenaState::Ending);

    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 120);
    assert_eq!(mock.player_world(alice).as_deref(), Some("bedwars_lobby"));
    assert_eq!(mock.player_world(bob).as_deref(), Some("bedwars_lobby"));
    assert!(
        mock.get_player_inventory(bob)
            .into_iter()
            .flatten()
            .next()
            .is_none(),
        "spectator hotbar items must be wiped cleanly upon lobby return"
    );
    assert_eq!(lobby.sent.lock().len(), 2);

    // 3. If LobbyApi points to an unloaded world, seamlessly fall back to global.lobby_world (`bw_lobby`)!
    *lobby.bw_world.lock() = Some("nonexistent_bw_lobby".to_string());
    lobby.sent.lock().clear();
    bw.join_arena(alice, "tier3_lobby").unwrap();
    bw.leave_arena(alice).unwrap();
    assert_eq!(mock.player_world(alice).as_deref(), Some("bw_lobby"));
    assert!(lobby.sent.lock().is_empty());

    // 4. If LobbyApi returns None (or is removed), seamlessly fall back to `bw_lobby`!
    *lobby.bw_world.lock() = None;
    bw.join_arena(bob, "tier3_lobby").unwrap();
    bw.leave_arena(bob).unwrap();
    assert_eq!(mock.player_world(bob).as_deref(), Some("bw_lobby"));

    pm.disable_all();
}

#[test]
fn stage2_spectator_teleporter_gui_hotbar_and_commands() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, server, bw) = setup_plugin(dir.path());
    mock.load_world("bw_lobby", dir.path(), "void").unwrap();

    let cfg = test_arena_config("spec_tp_gui");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    let watcher = add_test_player(&mock, 3, "Watcher");

    bw.join_arena(alice, "spec_tp_gui").unwrap();
    bw.join_arena(bob, "spec_tp_gui").unwrap();
    bw.force_start("spec_tp_gui").unwrap();

    // Place Alice and Bob at distinct coordinates so teleport jumps are unambiguous.
    let alice_pos = Location::new(-20.5, 65.0, 0.5, 0.0, 0.0, true);
    let bob_pos = Location::new(20.5, 65.0, 0.5, 180.0, 0.0, true);
    mock.teleport_player(alice, alice_pos).unwrap();
    mock.teleport_player(bob, bob_pos).unwrap();
    mock.set_health(alice, 14.0, 20);
    mock.set_health(bob, 18.0, 20);

    let perms = Arc::clone(pm.permissions()) as Arc<dyn PermissionProvider>;
    let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&server));
    let sender_watcher = CommandSender::Player {
        uuid: watcher,
        name: "Watcher".to_string(),
    };
    let sender_alice = CommandSender::Player {
        uuid: alice,
        name: "Alice".to_string(),
    };

    // 1. `/bw spectate Bob` enters Bob's Playing arena as GameMode::Spectator right near Bob & equips hotbar!
    mock.clear_recorded();
    assert_eq!(
        pm.commands().dispatch(
            sender_watcher.clone(),
            "/bw spectate Bob",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee.clone(),
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    assert!(bw.is_player_spectator(watcher));
    assert_eq!(bw.player_arena(watcher).as_deref(), Some("spec_tp_gui"));
    let watcher_snap = mock.get_player(watcher).unwrap();
    assert_eq!(watcher_snap.gamemode, GameMode::Adventure);
    assert!(watcher_snap.invisible);
    assert_eq!(mock.player_flight(watcher), (true, true));
    assert!(mock.is_player_hidden(alice, watcher));
    assert!(mock.is_player_hidden(bob, watcher));
    let watcher_loc = mock.get_player(watcher).unwrap().location;
    assert!(
        (watcher_loc.x - bob_pos.x).abs() < 0.1 && (watcher_loc.z - bob_pos.z).abs() < 0.1,
        "/bw spectate <player> must teleport spectator directly near Bob, got {watcher_loc:?}"
    );
    assert_eq!(
        mock.get_player_slot(watcher, 36).map(|s| s.item_id),
        Some(345),
        "spectator slot 36 must hold Compass (345)"
    );
    assert_eq!(
        mock.get_player_slot(watcher, 44).map(|s| s.item_id),
        Some(355),
        "spectator slot 44 must hold Red Bed (355)"
    );

    // 2. Right-clicking Compass (345) opens Spectator Teleporter Chest GUI (`window_id == 4`) listing alive players!
    mock.clear_recorded();
    let compass = mock.get_player_slot(watcher, 36).unwrap();
    let mut use_compass = PlayerInteractEvent {
        uuid: watcher,
        is_right_click: true,
        item: Some(compass),
        clicked_block: None,
        face: None,
        cancelled: false,
    };
    pm.events().fire(&mut use_compass);
    assert!(use_compass.is_cancelled());
    let opened = mock.opened_guis();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].window_id, BEDWARS_SPECTATOR_TP_WINDOW_ID);
    assert_eq!(BEDWARS_SPECTATOR_TP_WINDOW_ID, 4);
    assert_eq!(
        opened[0].items.len(),
        2,
        "teleporter GUI must list both alive players (Alice and Bob)"
    );
    // Find which slot belongs to Alice by display name
    let alice_slot = opened[0]
        .items
        .iter()
        .find(|(_, stack)| {
            stack.item_id == 397
                && stack.damage == 3
                && stack
                    .display_name()
                    .as_deref()
                    .is_some_and(|n| n.contains("Alice"))
        })
        .map(|(slot, _)| *slot as i16)
        .expect("Alice must appear as a player head in Teleporter GUI");

    // 3. Clicking Alice's slot in `window_id == 4` cancels click (no theft), closes window 4,
    //    exempts movement anticheat for 20 ticks, and teleports watcher safely to Alice!
    mock.clear_recorded();
    let mut click_alice = InventoryClickEvent {
        uuid: watcher,
        window_id: BEDWARS_SPECTATOR_TP_WINDOW_ID,
        slot: alice_slot,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut click_alice);
    assert!(
        click_alice.is_cancelled(),
        "InventoryClickEvent on window_id=4 MUST always be cancelled to prevent item theft"
    );
    assert!(
        mock.closed_windows()
            .contains(&(watcher, BEDWARS_SPECTATOR_TP_WINDOW_ID)),
        "clicking target must close window_id=4"
    );
    assert!(
        mock.anticheat_movement_exemptions()
            .iter()
            .any(|&(u, ticks)| u == watcher && ticks >= 20),
        "teleporting spectator must grant anticheat_movement_exempt_ticks(20)"
    );
    let after_tp = mock.get_player(watcher).unwrap().location;
    assert!(
        (after_tp.x - alice_pos.x).abs() < 0.1 && (after_tp.z - alice_pos.z).abs() < 0.1,
        "clicking Alice in Teleporter GUI must teleport spectator to Alice, got {after_tp:?}"
    );

    // 4. Forged click on window_id=4 while GUI is closed MUST still be cancelled!
    let mut forged_click = InventoryClickEvent {
        uuid: watcher,
        window_id: BEDWARS_SPECTATOR_TP_WINDOW_ID,
        slot: 0,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut forged_click);
    assert!(forged_click.is_cancelled());

    // 5. `/bw tp` (no args) opens Teleporter GUI (`window_id = 4`); `/bw tp Bob` teleports directly to Bob!
    mock.clear_recorded();
    assert_eq!(
        pm.commands().dispatch(
            sender_watcher.clone(),
            "/bw tp",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee.clone(),
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    assert_eq!(
        mock.opened_guis().last().map(|g| g.window_id),
        Some(BEDWARS_SPECTATOR_TP_WINDOW_ID)
    );

    mock.clear_recorded();
    assert_eq!(
        pm.commands().dispatch(
            sender_watcher,
            "/bw tp Bob",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee.clone(),
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    let after_cmd_tp = mock.get_player(watcher).unwrap().location;
    assert!(
        (after_cmd_tp.x - bob_pos.x).abs() < 0.1 && (after_cmd_tp.z - bob_pos.z).abs() < 0.1,
        "/bw tp Bob must teleport spectator directly to Bob, got {after_cmd_tp:?}"
    );
    assert!(mock
        .anticheat_movement_exemptions()
        .iter()
        .any(|&(u, ticks)| u == watcher && ticks >= 20));

    // Non-spectator running `/bw tp` must NOT open GUI
    mock.clear_recorded();
    assert_eq!(
        pm.commands().dispatch(
            sender_alice,
            "/bw tp",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee,
        ),
        a05777mc_plugin::CommandDispatchResult::Executed
    );
    assert!(mock.opened_guis().is_empty());

    // 6. Right-clicking Red Bed (355) leaves spectating cleanly back to `bw_lobby` and clears hotbar!
    let bed = mock.get_player_slot(watcher, 44).unwrap();
    let mut use_bed = PlayerInteractEvent {
        uuid: watcher,
        is_right_click: true,
        item: Some(bed),
        clicked_block: None,
        face: None,
        cancelled: false,
    };
    pm.events().fire(&mut use_bed);
    assert!(use_bed.is_cancelled());
    assert!(bw.player_arena(watcher).is_none());
    assert_eq!(mock.player_world(watcher).as_deref(), Some("bw_lobby"));
    assert_eq!(mock.get_player(watcher).unwrap().gamemode, GameMode::Adventure);
    assert!(
        mock.get_player_inventory(watcher)
            .into_iter()
            .flatten()
            .next()
            .is_none(),
        "spectator hotbar items must be cleared cleanly on Red Bed lobby return"
    );

    pm.disable_all();
}

#[test]
fn stage2_replay_recording_full_match_and_force_stop_abort() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    mock.load_world("bw_lobby", dir.path(), "void").unwrap();

    type StartedRec = (
        ReplayMatchKind,
        String,
        String,
        String,
        String,
        Vec<ReplayParticipantSeed>,
    );
    type BlockChangeRec = (String, BlockPos, BlockState, BlockState);
    type CustomEventRec = (String, String, Option<Uuid>, Option<Uuid>, String);

    #[derive(Default)]
    struct MockReplayApi {
        started: parking_lot::Mutex<Vec<StartedRec>>,
        blocks: parking_lot::Mutex<Vec<BlockChangeRec>>,
        events: parking_lot::Mutex<Vec<CustomEventRec>>,
        finished: parking_lot::Mutex<Vec<(String, String)>>,
        aborted: parking_lot::Mutex<Vec<String>>,
    }
    impl ReplayApi for MockReplayApi {
        fn start_recording(
            &self,
            kind: ReplayMatchKind,
            mode: &str,
            arena_world: &str,
            template_dir: &str,
            map_name: &str,
            participants: Vec<ReplayParticipantSeed>,
        ) -> Option<String> {
            self.started.lock().push((
                kind,
                mode.to_string(),
                arena_world.to_string(),
                template_dir.to_string(),
                map_name.to_string(),
                participants,
            ));
            Some(format!("bw-replay-{arena_world}"))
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
            Some(format!("bw-replay-{arena_world}"))
        }
        fn abort_recording(&self, arena_world: &str) {
            self.aborted.lock().push(arena_world.to_string());
        }
        fn lock_replay(&self, _: &str, _: &str) -> bool {
            false
        }
        fn active_replay_for_player(&self, _: Uuid) -> Option<String> {
            None
        }
        fn latest_replay_for_player(&self, _: Uuid) -> Option<String> {
            None
        }
        fn is_watching_replay(&self, _: Uuid) -> bool {
            false
        }
    }

    let replay = Arc::new(MockReplayApi::default());
    pm.services()
        .register(Arc::clone(&replay) as Arc<dyn ReplayApi>);

    let cfg = test_arena_config("replay_full");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    mock.set_player_skin(alice, "alice_skin_val".into(), "alice_skin_sig".into());
    mock.set_player_skin(bob, "bob_skin_val".into(), "bob_skin_sig".into());

    bw.join_arena(alice, "replay_full").unwrap();
    bw.join_arena(bob, "replay_full").unwrap();
    bw.force_start("replay_full").unwrap();

    // 1. Verify start_recording received ReplayMatchKind::BedWars, metadata, teams & skins!
    {
        let started = replay.started.lock();
        assert_eq!(started.len(), 1);
        let (kind, mode, world, template_dir, map_name, participants) = &started[0];
        assert_eq!(*kind, ReplayMatchKind::BedWars);
        assert_eq!(mode, "doubles");
        assert_eq!(world, &cfg.world_name);
        assert_eq!(template_dir, &cfg.world_dir);
        assert_eq!(map_name, &cfg.display_name);
        assert_eq!(participants.len(), 2);
        let alice_seed = participants.iter().find(|p| p.uuid == alice).unwrap();
        assert_eq!(alice_seed.username, "Alice");
        assert!(alice_seed.team.is_some());
        assert_eq!(alice_seed.skin_value.as_deref(), Some("alice_skin_val"));
        assert_eq!(alice_seed.skin_signature.as_deref(), Some("alice_skin_sig"));
    }

    // 2. Player block place & break -> recorded via record_block_change!
    let wool_pos = BlockPos::new(0, 66, 10);
    let wool_state = BlockState::new(35, 14);
    let mut place_ev = BlockPlaceEvent {
        uuid: alice,
        pos: wool_pos,
        placed_against: BlockPos::new(0, 65, 10),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut place_ev);
    assert!(!place_ev.is_cancelled());
    mock.set_block_in(&cfg.world_name, wool_pos, wool_state);

    let mut break_ev = BlockBreakEvent {
        uuid: alice,
        pos: wool_pos,
        previous_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut break_ev);
    assert!(!break_ev.is_cancelled());
    mock.set_block_in(&cfg.world_name, wool_pos, BlockState::AIR);

    // 3. Explosion block destruction (TNT placed next to player wool) -> recorded via record_block_change!
    let blast_wool = BlockPos::new(4, 66, 10);
    let mut place_blast_wool = BlockPlaceEvent {
        uuid: alice,
        pos: blast_wool,
        placed_against: BlockPos::new(4, 65, 10),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut place_blast_wool);
    mock.set_block_in(&cfg.world_name, blast_wool, wool_state);
    mock.set_block_in(&cfg.world_name, BlockPos::new(5, 65, 10), BlockState::new(1, 0));
    mock.set_player_slot(alice, 36, Some(ItemStack::new(46, 1, 0)));
    let mut place_tnt = BlockPlaceEvent {
        uuid: alice,
        pos: BlockPos::new(5, 66, 10),
        placed_against: BlockPos::new(5, 65, 10),
        new_state: BlockState::new(46, 0),
        cancelled: false,
    };
    pm.events().fire(&mut place_tnt);
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 60);

    // 4. Normal kill (Bob's bed still alive) -> custom event "kill"!
    let mut normal_kill = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 40.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut normal_kill);

    // Wait 5s for Bob to respawn + 2s spawn protection to expire
    tick_n(&pm, &mock, &mut tick, 150);

    // 5. Alice breaks Bob's bed -> bed block changes + custom event "bed_break"!
    let bob_team = bw.player_team(bob).unwrap();
    let bob_bed_foot = cfg
        .teams
        .iter()
        .find(|t| t.color == bob_team)
        .unwrap()
        .bed_foot
        .to_block_pos();
    let mut break_bed = BlockBreakEvent {
        uuid: alice,
        pos: bob_bed_foot,
        previous_state: BlockState::new(26, 0),
        cancelled: false,
    };
    pm.events().fire(&mut break_bed);
    assert!(!break_bed.is_cancelled());

    // 6. Final kill Bob -> custom events "final_kill" & "team_eliminated", plus finish_recording!
    let mut final_kill = PlayerDamageEvent {
        uuid: bob,
        attacker: Some(alice),
        damage: 40.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut final_kill);

    {
        let blocks = replay.blocks.lock();
        assert!(
            blocks
                .iter()
                .any(|(w, p, o, n)| w == &cfg.world_name && *p == wool_pos && *o == BlockState::AIR && *n == wool_state),
            "player block placement must call replay.record_block_change"
        );
        assert!(
            blocks
                .iter()
                .any(|(w, p, o, n)| w == &cfg.world_name && *p == wool_pos && *o == wool_state && *n == BlockState::AIR),
            "player block break must call replay.record_block_change"
        );
        assert!(
            blocks
                .iter()
                .any(|(w, p, o, n)| w == &cfg.world_name && *p == blast_wool && *o == wool_state && *n == BlockState::AIR),
            "TNT explosion block destruction must call replay.record_block_change"
        );
        assert!(
            blocks
                .iter()
                .any(|(w, p, _, n)| w == &cfg.world_name && *p == bob_bed_foot && *n == BlockState::AIR),
            "bed break must record bed block removal"
        );
    }
    {
        let evs = replay.events.lock();
        assert!(
            evs.iter()
                .any(|(w, k, a, t, _)| w == &cfg.world_name && k == "kill" && *a == Some(alice) && *t == Some(bob)),
            "normal kill must record 'kill' custom event"
        );
        assert!(
            evs.iter()
                .any(|(w, k, a, _, _)| w == &cfg.world_name && k == "bed_break" && *a == Some(alice)),
            "bed break must record 'bed_break' custom event"
        );
        assert!(
            evs.iter()
                .any(|(w, k, a, t, _)| w == &cfg.world_name && k == "final_kill" && *a == Some(alice) && *t == Some(bob)),
            "final kill must record 'final_kill' custom event"
        );
        assert!(
            evs.iter()
                .any(|(w, k, _, _, _)| w == &cfg.world_name && k == "team_eliminated"),
            "team elimination must record 'team_eliminated' custom event"
        );
    }
    {
        let fin = replay.finished.lock();
        assert_eq!(fin.len(), 1, "victory must call replay.finish_recording once");
        assert_eq!(fin[0].0, cfg.world_name);
        assert!(
            fin[0].1.contains("Alice"),
            "winner summary should mention winning player/team, got: {}",
            fin[0].1
        );
        assert!(replay.aborted.lock().is_empty());
    }

    // 7. Abnormal force_stop mid-match -> calls abort_recording (NOT finish_recording)!
    let cfg_abort = test_arena_config("replay_abort");
    seed_arena_world(&mock, &cfg_abort);
    bw.register_arena(cfg_abort.clone()).unwrap();
    bw.join_arena(alice, "replay_abort").unwrap();
    bw.join_arena(bob, "replay_abort").unwrap();
    bw.force_start("replay_abort").unwrap();
    bw.force_stop("replay_abort").unwrap();

    assert_eq!(
        *replay.aborted.lock(),
        vec![cfg_abort.world_name.clone()],
        "force_stop mid-match must call replay.abort_recording"
    );
    assert_eq!(
        replay.finished.lock().len(),
        1,
        "force_stop mid-match must NOT call replay.finish_recording"
    );

    pm.disable_all();
}

#[test]
fn harden_p0_2_shout_blocked_when_muted_without_consuming_cooldown() {
    use a05777mc_plugin::{BanSnapshot, ModerationApi, MuteSnapshot};

    struct MockModeration {
        muted: parking_lot::RwLock<std::collections::HashMap<Uuid, MuteSnapshot>>,
    }
    impl ModerationApi for MockModeration {
        fn active_mute(&self, uuid: Uuid) -> Option<MuteSnapshot> {
            self.muted.read().get(&uuid).cloned()
        }
        fn active_tempban(&self, _: Option<Uuid>, _: Option<&str>) -> Option<BanSnapshot> {
            None
        }
        fn remove_tempban_by_target(&self, _: &str) -> bool {
            false
        }
        fn open_reports_count(&self) -> usize {
            0
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, server, bw) = setup_plugin(dir.path());
    mock.set_language(a05777mc_types::ServerLanguage::En);
    let mod_api = Arc::new(MockModeration {
        muted: parking_lot::RwLock::new(std::collections::HashMap::new()),
    });
    pm.services()
        .register(Arc::clone(&mod_api) as Arc<dyn ModerationApi>);

    let cfg = test_arena_config("harden_shout");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg).unwrap();
    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "harden_shout").unwrap();
    bw.join_arena(bob, "harden_shout").unwrap();
    bw.force_start("harden_shout").unwrap();

    mod_api.muted.write().insert(
        alice,
        MuteSnapshot {
            uuid: alice,
            reason: "Toxicity".to_string(),
            expires_unix_secs: Some(2_000_000_000),
            issued_by: "Staff".to_string(),
        },
    );

    mock.clear_recorded();
    let perms = Arc::clone(pm.permissions()) as Arc<dyn PermissionProvider>;
    let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&server));
    let sender = CommandSender::Player {
        uuid: alice,
        name: "Alice".to_string(),
    };
    let res = pm.commands().dispatch_with_services(
        sender.clone(),
        "/bw shout bypass attempt",
        Arc::clone(&server),
        Arc::clone(&perms),
        bungee.clone(),
        Arc::clone(pm.services()),
    );
    assert!(
        matches!(res, a05777mc_plugin::CommandDispatchResult::Error(ref msg) if msg.contains("muted") && msg.contains("Toxicity")),
        "muted player /bw shout must be rejected with reason, got {res:?}"
    );
    assert!(
        !mock
            .sent_messages()
            .iter()
            .any(|(u, m)| *u == bob && m.to_plain_text().contains("bypass attempt")),
        "muted shout must never broadcast to arena players"
    );

    // Unmute -> shout works immediately because the muted attempt did NOT consume cooldown!
    mod_api.muted.write().remove(&alice);
    mock.clear_recorded();
    let res2 = pm.commands().dispatch_with_services(
        sender,
        "/bw shout gg everyone",
        Arc::clone(&server),
        perms,
        bungee,
        Arc::clone(pm.services()),
    );
    assert_eq!(res2, a05777mc_plugin::CommandDispatchResult::Executed);
    assert!(
        mock.sent_messages()
            .iter()
            .any(|(u, m)| *u == bob && m.to_plain_text().contains("gg everyone")),
        "unmuted player must be able to shout immediately"
    );

    pm.disable_all();
}

#[test]
fn harden_p0_4_duels_and_replay_guards_block_solo_party_rejoin_and_spectate() {
    use a05777mc_plugin::{DuelsApi, ServiceRegistry};

    struct MockDuels {
        busy: parking_lot::RwLock<std::collections::HashSet<Uuid>>,
    }
    impl DuelsApi for MockDuels {
        fn is_in_duel_or_queue(&self, uuid: Uuid) -> bool {
            self.busy.read().contains(&uuid)
        }
        fn is_in_active_duel(&self, uuid: Uuid) -> bool {
            self.busy.read().contains(&uuid)
        }
        fn player_match_world(&self, _: Uuid) -> Option<String> {
            None
        }
        fn live_counts(&self) -> (usize, usize) {
            (0, 0)
        }
        fn mode_live_counts(&self, _: &str) -> (usize, usize) {
            (0, 0)
        }
        fn open_mode_selector(&self, _: &dyn ServerHandle, _: Uuid) -> bool {
            false
        }
        fn open_kit_editor(&self, _: &dyn ServerHandle, _: Uuid, _: Option<&str>) -> bool {
            false
        }
        fn enqueue_mode_default(&self, _: &dyn ServerHandle, _: &ServiceRegistry, _: Uuid, _: &str) -> bool {
            false
        }
        fn start_party_duel(
            &self,
            _: &dyn ServerHandle,
            _: &ServiceRegistry,
            _: Uuid,
            _: Vec<Uuid>,
            _: Vec<Uuid>,
            _: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        fn player_wins_and_streak(&self, _: Uuid) -> (u32, u32) {
            (0, 0)
        }
    }

    struct MockReplay {
        watching: parking_lot::RwLock<std::collections::HashSet<Uuid>>,
    }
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
                id: 77,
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

    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, server, bw) = setup_plugin(dir.path());
    mock.set_language(a05777mc_types::ServerLanguage::En);
    let duels = Arc::new(MockDuels {
        busy: parking_lot::RwLock::new(std::collections::HashSet::new()),
    });
    let replay = Arc::new(MockReplay {
        watching: parking_lot::RwLock::new(std::collections::HashSet::new()),
    });
    pm.services()
        .register(Arc::clone(&duels) as Arc<dyn DuelsApi>);
    pm.services()
        .register(Arc::clone(&replay) as Arc<dyn ReplayApi>);

    let cfg = test_arena_config("p04_arena");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg).unwrap();

    let cfg_play = test_arena_config("p04_playing");
    seed_arena_world(&mock, &cfg_play);
    bw.register_arena(cfg_play).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    let carol = add_test_player(&mock, 3, "Carol");
    let dave = add_test_player(&mock, 4, "Dave");
    let perms = Arc::clone(pm.permissions()) as Arc<dyn PermissionProvider>;
    let bungee = a05777mc_plugin::BungeeApi::new(Arc::clone(&server));
    let sender_alice = CommandSender::Player {
        uuid: alice,
        name: "Alice".to_string(),
    };

    // Put Carol & Dave into an active playing match (and disconnect Dave for rejoin test)
    bw.join_arena(carol, "p04_playing").unwrap();
    bw.join_arena(dave, "p04_playing").unwrap();
    bw.force_start("p04_playing").unwrap();
    let mut quit_dave = PlayerQuitEvent {
        uuid: dave,
        username: "Dave".to_string(),
        quit_message: None,
    };
    pm.events().fire(&mut quit_dave);

    // 1. Solo player in Duels -> all BedWars entry points rejected!
    duels.busy.write().insert(alice);
    assert!(bw.join_arena(alice, "p04_arena").is_err());
    assert!(bw.join_mode(alice, BedwarsMode::Doubles).is_err());
    assert!(bw.quick_join(alice).is_err());
    assert!(bw.join_by_prefix(alice, "p04").is_err());
    assert!(bw.spectate_arena(alice, "p04_playing").is_err());
    assert!(matches!(
        pm.commands().dispatch_with_services(
            sender_alice.clone(),
            "/bw spectate Carol",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee.clone(),
            Arc::clone(pm.services()),
        ),
        a05777mc_plugin::CommandDispatchResult::Error(_)
    ));
    duels.busy.write().remove(&alice);

    // 2. Solo player watching Replay -> all BedWars entry points (including rejoin) rejected!
    replay.watching.write().insert(dave);
    assert!(bw.rejoin_arena(dave).is_err());
    replay.watching.write().remove(&dave);
    replay.watching.write().insert(alice);
    assert!(bw.join_arena(alice, "p04_arena").is_err());
    assert!(bw.join_mode(alice, BedwarsMode::Doubles).is_err());
    assert!(bw.quick_join(alice).is_err());
    assert!(bw.join_by_prefix(alice, "p04").is_err());
    assert!(bw.spectate_arena(alice, "p04_playing").is_err());
    assert!(matches!(
        pm.commands().dispatch_with_services(
            sender_alice,
            "/bw spectate Carol",
            Arc::clone(&server),
            perms,
            bungee,
            Arc::clone(pm.services()),
        ),
        a05777mc_plugin::CommandDispatchResult::Error(_)
    ));
    replay.watching.write().remove(&alice);

    // 3. Party warp: Leader Alice is free, member Bob is in Duels OR watching Replay -> party warp REJECTED!
    pm.services().register(Arc::new(MockParty {
        leader: alice,
        members: vec![alice, bob],
    }) as Arc<dyn SocialApi>);

    duels.busy.write().insert(bob);
    assert!(bw.join_arena(alice, "p04_arena").is_err());
    assert!(bw.quick_join(alice).is_err());
    assert_eq!(bw.player_arena(alice), None);
    assert_eq!(bw.player_arena(bob), None);
    duels.busy.write().remove(&bob);

    replay.watching.write().insert(bob);
    assert!(bw.join_arena(alice, "p04_arena").is_err());
    assert!(bw.join_mode(alice, BedwarsMode::Doubles).is_err());
    assert_eq!(bw.player_arena(alice), None);
    assert_eq!(bw.player_arena(bob), None);
    replay.watching.write().remove(&bob);

    // Once Bob leaves Duels/Replay, party join succeeds atomically!
    bw.join_arena(alice, "p04_arena").unwrap();
    assert_eq!(bw.player_arena(alice).as_deref(), Some("p04_arena"));
    assert_eq!(bw.player_arena(bob).as_deref(), Some("p04_arena"));

    pm.disable_all();
}

#[test]
fn harden_p0_6_unmanaged_world_change_cleans_bedwars_state_before_high_lobby() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    mock.attach_event_bus(Arc::clone(pm.events()));
    mock.load_world("bw_lobby", std::path::Path::new("maps/bw_lobby"), "flat")
        .unwrap();
    mock.load_world("external_world", std::path::Path::new("maps/external_world"), "flat")
        .unwrap();

    // Register a `High`-priority listener simulating `LobbyPlugin` equipping the lobby hotbar on
    // arrival in `bw_lobby`, verifying BedWars's `Low` cleanup runs BEFORE it!
    {
        let m = Arc::clone(&mock);
        pm.events().register::<PlayerWorldChangeEvent, _>(
            "sim-lobby-high",
            EventPriority::High,
            move |ev| {
                if ev.to_world == "bw_lobby" {
                    m.set_player_slot(ev.uuid, 36, Some(ItemStack::new(345, 1, 0)));
                    m.set_sidebar_scoreboard(ev.uuid, "MAIN HUB", &["online".to_string()]);
                    let _ = m.set_gamemode(ev.uuid, GameMode::Adventure);
                }
            },
        );
    }

    let cfg = test_arena_config("p06_tp");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    let spec = add_test_player(&mock, 3, "Spec");
    bw.join_arena(alice, "p06_tp").unwrap();
    bw.join_arena(bob, "p06_tp").unwrap();
    bw.force_start("p06_tp").unwrap();
    bw.spectate_arena(spec, "p06_tp").unwrap();
    let spec_snap = mock.get_player(spec).unwrap();
    assert_eq!(spec_snap.gamemode, GameMode::Adventure);
    assert!(spec_snap.invisible);
    assert_eq!(mock.player_flight(spec), (true, true));
    assert!(mock.is_player_hidden(alice, spec));
    assert!(mock.is_player_hidden(bob, spec));
    assert_eq!(mock.get_player_slot(spec, 36).map(|s| s.item_id), Some(345));
    assert_eq!(mock.get_player_slot(spec, 44).map(|s| s.item_id), Some(355));
    mock.set_sidebar_scoreboard(spec, "BEDWARS", &["red".to_string()]);

    // 1. External `/tp` of Spectator to `external_world` -> cleaned out of BedWars, NO re-transfer
    //    back to `bw_lobby`, Spectator reset to Adventure, flight/invis/inv/scoreboard cleared!
    mock.transfer_player_world(
        spec,
        "external_world",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    );
    assert_eq!(bw.player_arena(spec), None, "unmanaged /tp must remove spectator from BedWars");
    assert_eq!(
        mock.player_world(spec).as_deref(),
        Some("external_world"),
        "leave_arena_without_transfer must NOT yank player back to bw_lobby"
    );
    assert_eq!(mock.get_player(spec).unwrap().gamemode, GameMode::Adventure);
    assert!(!mock.get_player(spec).unwrap().invisible);
    assert_eq!(mock.player_flight(spec), (false, false));
    assert!(mock.sidebar_scoreboard(spec).is_none());
    assert!(mock.get_player_inventory(spec).into_iter().all(|s| s.is_none()));

    // 2. External `/tp` of an active invisible fighter to `bw_lobby` -> BedWars cleans up at Low,
    //    then High-priority Lobby equips Compass (345) & MAIN HUB scoreboard cleanly!
    mock.set_invisible(bob, true);
    mock.transfer_player_world(
        bob,
        "bw_lobby",
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
    );
    assert_eq!(bw.player_arena(bob), None);
    assert_eq!(mock.player_world(bob).as_deref(), Some("bw_lobby"));
    assert!(!mock.get_player(bob).unwrap().invisible);
    assert_eq!(mock.get_player(bob).unwrap().gamemode, GameMode::Adventure);
    assert_eq!(
        mock.get_player_slot(bob, 36).map(|s| s.item_id),
        Some(345),
        "Lobby High-priority hotbar must not be wiped by BedWars Low cleanup"
    );
    assert_eq!(
        mock.sidebar_scoreboard(bob).map(|(t, _)| t).as_deref(),
        Some("MAIN HUB")
    );

    pm.disable_all();
}

#[test]
fn harden_p1_4_block_break_water_source_drains_all_unfed_flowing_water() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("p14_water");
    seed_arena_world(&mock, &cfg);
    // Build a flat stone platform away from spawn/generator protection zones so water spreads 1..7!
    for x in 5..=25 {
        for z in 5..=25 {
            mock.set_block_in(&cfg.world_name, BlockPos::new(x, 64, z), BlockState::new(1, 0));
        }
    }
    bw.register_arena(cfg.clone()).unwrap();
    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    bw.join_arena(alice, "p14_water").unwrap();
    bw.join_arena(bob, "p14_water").unwrap();
    bw.force_start("p14_water").unwrap();

    // Place a water bucket at (15, 65, 15) by right-clicking top of (15, 64, 15)
    mock.teleport_player(alice, Location::new(14.0, 65.0, 15.0, 0.0, 0.0, true))
        .unwrap();
    mock.set_player_slot(alice, 36, Some(ItemStack::new(326, 1, 0)));
    mock.set_held_slot(alice, 0);
    let mut place_water = PlayerInteractEvent {
        uuid: alice,
        item: Some(ItemStack::new(326, 1, 0)),
        clicked_block: Some(BlockPos::new(15, 64, 15)),
        face: Some(Direction::Up),
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut place_water);
    assert!(place_water.cancelled);
    let water_src = BlockPos::new(15, 65, 15);
    assert_eq!(mock.get_block_in(&cfg.world_name, water_src).block_id(), 9);

    // Tick enough for bounded 4 Hz water spread to reach distance 1..7!
    let mut tick = 0_u64;
    tick_n(&pm, &mock, &mut tick, 200);
    for dist in 1..=7 {
        let flow_pos = BlockPos::new(15 + dist, 65, 15);
        assert!(
            matches!(mock.get_block_in(&cfg.world_name, flow_pos).block_id(), 8 | 9),
            "water must have spread to distance {dist} before break"
        );
    }

    // Server-side empty-bucket air-scoop fires BlockBreakEvent on `water_src`!
    let mut brk = BlockBreakEvent {
        uuid: alice,
        pos: water_src,
        previous_state: BlockState::new(9, 0),
        cancelled: false,
    };
    pm.events().fire(&mut brk);
    assert!(!brk.is_cancelled(), "breaking player-placed water source must be allowed");
    for dist in 1..=7 {
        let flow_pos = BlockPos::new(15 + dist, 65, 15);
        assert_eq!(
            mock.get_block_in(&cfg.world_name, flow_pos),
            BlockState::AIR,
            "breaking water source via BlockBreakEvent must drain unfed flowing water at distance {dist}"
        );
    }

    pm.disable_all();
}

#[test]
fn harden_p1_6_out_of_arena_quick_buy_enforces_auth_duels_and_replay_guards() {
    use a05777mc_plugin::{AuthApi, DuelsApi, ServiceRegistry};

    struct MockAuth(parking_lot::RwLock<std::collections::HashSet<Uuid>>);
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
    struct MockDuels(parking_lot::RwLock<std::collections::HashSet<Uuid>>);
    impl DuelsApi for MockDuels {
        fn is_in_duel_or_queue(&self, u: Uuid) -> bool {
            self.0.read().contains(&u)
        }
        fn is_in_active_duel(&self, u: Uuid) -> bool {
            self.0.read().contains(&u)
        }
        fn player_match_world(&self, _: Uuid) -> Option<String> {
            None
        }
        fn live_counts(&self) -> (usize, usize) {
            (0, 0)
        }
        fn mode_live_counts(&self, _: &str) -> (usize, usize) {
            (0, 0)
        }
        fn open_mode_selector(&self, _: &dyn ServerHandle, _: Uuid) -> bool {
            false
        }
        fn open_kit_editor(&self, _: &dyn ServerHandle, _: Uuid, _: Option<&str>) -> bool {
            false
        }
        fn enqueue_mode_default(&self, _: &dyn ServerHandle, _: &ServiceRegistry, _: Uuid, _: &str) -> bool {
            false
        }
        fn start_party_duel(&self, _: &dyn ServerHandle, _: &ServiceRegistry, _: Uuid, _: Vec<Uuid>, _: Vec<Uuid>, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn player_wins_and_streak(&self, _: Uuid) -> (u32, u32) {
            (0, 0)
        }
    }
    struct MockReplay(parking_lot::RwLock<std::collections::HashSet<Uuid>>);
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
        fn is_watching_replay(&self, u: Uuid) -> bool {
            self.0.read().contains(&u)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let auth = Arc::new(MockAuth(parking_lot::RwLock::new(std::collections::HashSet::new())));
    let duels = Arc::new(MockDuels(parking_lot::RwLock::new(std::collections::HashSet::new())));
    let replay = Arc::new(MockReplay(parking_lot::RwLock::new(std::collections::HashSet::new())));
    pm.services().register(Arc::clone(&auth) as Arc<dyn AuthApi>);
    pm.services().register(Arc::clone(&duels) as Arc<dyn DuelsApi>);
    pm.services().register(Arc::clone(&replay) as Arc<dyn ReplayApi>);

    let alice = add_test_player(&mock, 1, "Alice");

    auth.0.write().insert(alice);
    assert!(bw.open_quick_buy_editor(alice).is_err(), "auth-locked player must be rejected");
    auth.0.write().remove(&alice);

    duels.0.write().insert(alice);
    assert!(bw.open_quick_buy_editor(alice).is_err(), "duels-busy player must be rejected");
    duels.0.write().remove(&alice);

    replay.0.write().insert(alice);
    assert!(bw.open_quick_buy_editor(alice).is_err(), "replay-watching player must be rejected");
    replay.0.write().remove(&alice);

    // Clear of all guards -> succeeds!
    bw.open_quick_buy_editor(alice).unwrap();
    assert_eq!(mock.opened_guis().last().map(|g| g.window_id), Some(3));

    pm.disable_all();
}

#[test]
fn harden_p1_7_spectators_can_click_external_social_report_replay_guis() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("p17_gui");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    let spec = add_test_player(&mock, 3, "Spec");
    bw.join_arena(alice, "p17_gui").unwrap();
    bw.join_arena(bob, "p17_gui").unwrap();
    bw.force_start("p17_gui").unwrap();
    bw.spectate_arena(spec, "p17_gui").unwrap();

    // External plugin GUIs: Friends (70), Party (71), Report (80), Replay (85) MUST NOT be cancelled!
    for wid in [70_u8, 71, 80, 85] {
        let mut click = InventoryClickEvent {
            uuid: spec,
            window_id: wid,
            slot: 10,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut click);
        assert!(
            !click.is_cancelled(),
            "BedWars spectator click on external GUI window_id={wid} must NOT be cancelled"
        );
    }

    // World chest (50), Ender chest (51), and player inventory (0) MUST STILL be cancelled for spectators!
    for wid in [0_u8, 50, 51] {
        let mut click = InventoryClickEvent {
            uuid: spec,
            window_id: wid,
            slot: 0,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut click);
        assert!(
            click.is_cancelled(),
            "BedWars spectator click on window_id={wid} MUST still be cancelled"
        );
    }

    pm.disable_all();
}

#[test]
fn harden_p2_6_bedwars_join_guards_block_duels_queued_and_spectators() {
    use a05777mc_plugin::{DuelsApi, ServiceRegistry};

    struct QueueOnlyDuels {
        queued_or_spectating: parking_lot::RwLock<std::collections::HashSet<Uuid>>,
    }
    impl DuelsApi for QueueOnlyDuels {
        fn is_in_duel_or_queue(&self, uuid: Uuid) -> bool {
            self.queued_or_spectating.read().contains(&uuid)
        }
        fn is_in_active_duel(&self, _uuid: Uuid) -> bool {
            false
        }
        fn player_match_world(&self, _: Uuid) -> Option<String> {
            None
        }
        fn live_counts(&self) -> (usize, usize) {
            (0, 0)
        }
        fn mode_live_counts(&self, _: &str) -> (usize, usize) {
            (0, 0)
        }
        fn open_mode_selector(&self, _: &dyn ServerHandle, _: Uuid) -> bool {
            false
        }
        fn open_kit_editor(&self, _: &dyn ServerHandle, _: Uuid, _: Option<&str>) -> bool {
            false
        }
        fn enqueue_mode_default(
            &self,
            _: &dyn ServerHandle,
            _: &ServiceRegistry,
            _: Uuid,
            _: &str,
        ) -> bool {
            false
        }
        fn start_party_duel(
            &self,
            _: &dyn ServerHandle,
            _: &ServiceRegistry,
            _: Uuid,
            _: Vec<Uuid>,
            _: Vec<Uuid>,
            _: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        fn player_wins_and_streak(&self, _: Uuid) -> (u32, u32) {
            (0, 0)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("p26_duel_q");
    seed_arena_world(&mock, &cfg);
    bw.register_arena(cfg).unwrap();

    let duels = Arc::new(QueueOnlyDuels {
        queued_or_spectating: parking_lot::RwLock::new(std::collections::HashSet::new()),
    });
    pm.services()
        .register(Arc::clone(&duels) as Arc<dyn DuelsApi>);

    let alice = add_test_player(&mock, 1, "Alice");
    duels.queued_or_spectating.write().insert(alice);

    assert!(
        bw.join_arena(alice, "p26_duel_q").is_err(),
        "Duels queued/spectating player must be blocked from join_arena"
    );
    assert!(
        bw.join_mode(alice, BedwarsMode::Solo).is_err(),
        "Duels queued/spectating player must be blocked from join_mode"
    );
    assert!(
        bw.quick_join(alice).is_err(),
        "Duels queued/spectating player must be blocked from quick_join"
    );
    assert!(
        bw.join_by_prefix(alice, "p26").is_err(),
        "Duels queued/spectating player must be blocked from join_by_prefix"
    );

    duels.queued_or_spectating.write().remove(&alice);
    bw.join_arena(alice, "p26_duel_q")
        .expect("player must join BedWars once no longer in Duels queue/spectate");

    pm.disable_all();
}

#[test]
fn skywars_api_mutual_exclusion_blocks_all_bedwars_entry_points() {
    use a05777mc_plugin::{ServiceRegistry, SkywarsApi};

    #[derive(Default)]
    struct MockSkywars {
        in_skywars: parking_lot::RwLock<std::collections::HashSet<Uuid>>,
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
                id: 1,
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
        fn open_friends_gui(&self, _: &dyn ServerHandle, _: Uuid) -> bool {
            false
        }
        fn open_party_gui(&self, _: &dyn ServerHandle, _: Uuid) -> bool {
            false
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let mut wait_cfg = test_arena_config("sw_excl_wait");
    wait_cfg.mode = BedwarsMode::Doubles;
    wait_cfg.max_players = 4;
    seed_arena_world(&mock, &wait_cfg);
    bw.register_arena(wait_cfg).unwrap();

    let play_cfg = test_arena_config("sw_excl_play");
    seed_arena_world(&mock, &play_cfg);
    bw.register_arena(play_cfg).unwrap();

    let skywars = Arc::new(MockSkywars::default());
    pm.services()
        .register(Arc::clone(&skywars) as Arc<dyn SkywarsApi>);

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    let carol = add_test_player(&mock, 3, "Carol");
    let dave = add_test_player(&mock, 4, "Dave");

    // Start an active BedWars match with Carol & Dave, disconnect Dave for rejoin check.
    bw.join_arena(carol, "sw_excl_play").unwrap();
    bw.join_arena(dave, "sw_excl_play").unwrap();
    bw.force_start("sw_excl_play").unwrap();
    let mut quit_dave = PlayerQuitEvent {
        uuid: dave,
        username: "Dave".to_string(),
        quit_message: None,
    };
    pm.events().fire(&mut quit_dave);

    // 1. Solo player in SkyWars -> blocked from all BedWars join/rejoin/spectate/quickbuy paths!
    skywars.in_skywars.write().insert(alice);
    assert!(bw.join_arena(alice, "sw_excl_wait").is_err());
    assert!(bw.join_mode(alice, BedwarsMode::Doubles).is_err());
    assert!(bw.quick_join(alice).is_err());
    assert!(bw.join_by_prefix(alice, "sw_excl").is_err());
    assert!(bw.spectate_arena(alice, "sw_excl_play").is_err());
    assert!(bw.open_quick_buy_editor(alice).is_err());
    skywars.in_skywars.write().remove(&alice);

    skywars.in_skywars.write().insert(dave);
    assert!(bw.rejoin_arena(dave).is_err());
    skywars.in_skywars.write().remove(&dave);

    // 2. Party member in SkyWars -> party BedWars join blocked atomically!
    pm.services().register(Arc::new(MockParty {
        leader: alice,
        members: vec![alice, bob],
    }) as Arc<dyn SocialApi>);
    skywars.in_skywars.write().insert(bob);
    assert!(bw.join_arena(alice, "sw_excl_wait").is_err());
    assert!(bw.quick_join(alice).is_err());
    assert_eq!(bw.player_arena(alice), None);
    assert_eq!(bw.player_arena(bob), None);

    // Once Bob leaves SkyWars, party join succeeds!
    skywars.in_skywars.write().remove(&bob);
    bw.join_arena(alice, "sw_excl_wait").unwrap();
    assert_eq!(bw.player_arena(alice).as_deref(), Some("sw_excl_wait"));
    assert_eq!(bw.player_arena(bob).as_deref(), Some("sw_excl_wait"));

    pm.disable_all();
}

#[test]
fn p0_1_blocks_crafting_and_hotbar_armor_equip_in_bedwars_arena() {
    let dir = tempfile::tempdir().unwrap();
    let (mut pm, mock, _server, bw) = setup_plugin(dir.path());
    let cfg = test_arena_config("p0_1_craft_armor");
    seed_arena_world(&mock, &cfg);
    let craft_pos = BlockPos::new(1, 65, 0);
    let enchant_pos = BlockPos::new(2, 65, 0);
    let anvil_pos = BlockPos::new(3, 65, 0);
    let stone_pos = BlockPos::new(0, 64, 0);
    mock.set_block_in(&cfg.world_name, craft_pos, BlockState::new(58, 0));
    mock.set_block_in(&cfg.world_name, enchant_pos, BlockState::new(116, 0));
    mock.set_block_in(&cfg.world_name, anvil_pos, BlockState::new(145, 0));
    bw.register_arena(cfg).unwrap();

    let alice = add_test_player(&mock, 1, "Alice");
    let bob = add_test_player(&mock, 2, "Bob");
    let outsider = add_test_player(&mock, 3, "Outsider");

    bw.join_arena(alice, "p0_1_craft_armor").unwrap();
    bw.join_arena(bob, "p0_1_craft_armor").unwrap();
    bw.force_start("p0_1_craft_armor").unwrap();

    // 1. InventoryClickEvent on window_id = 0, slots 0..=4 (2×2 crafting output & grid) MUST be cancelled.
    for slot in 0..=4_i16 {
        let mut click = InventoryClickEvent {
            uuid: alice,
            window_id: 0,
            slot,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(265, 2, 0)),
            cancelled: false,
        };
        pm.events().fire(&mut click);
        assert!(
            click.is_cancelled(),
            "2x2 crafting slot {slot} on window_id=0 must be cancelled inside BedWars arena"
        );
    }

    // Control: normal inventory / hotbar slots (e.g. 9, 36) remain allowed for active players.
    for slot in [9_i16, 36] {
        let mut click = InventoryClickEvent {
            uuid: alice,
            window_id: 0,
            slot,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(35, 16, 0)),
            cancelled: false,
        };
        pm.events().fire(&mut click);
        assert!(
            !click.is_cancelled(),
            "normal inventory slot {slot} on window_id=0 must remain allowed"
        );
    }

    // 2. InventoryClickEvent on window_id = 52 (WINDOW_ID_CRAFTING_TABLE), window_id = 53
    //    (WINDOW_ID_ENCHANTING_TABLE), and window_id = 54 (WINDOW_ID_ANVIL) MUST be cancelled
    //    across all slots (even for non-locked items).
    for slot in [0_i16, 1, 5, 9, 10, 37] {
        let mut click = InventoryClickEvent {
            uuid: alice,
            window_id: 52,
            slot,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(264, 2, 0)),
            cancelled: false,
        };
        pm.events().fire(&mut click);
        assert!(
            click.is_cancelled(),
            "3x3 crafting table click (window_id=52, slot={slot}) must be cancelled inside BedWars arena"
        );
    }
    for slot in [0_i16, 1, 2, 20, 37] {
        let mut click = InventoryClickEvent {
            uuid: alice,
            window_id: 53,
            slot,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(276, 1, 0)),
            cancelled: false,
        };
        pm.events().fire(&mut click);
        assert!(
            click.is_cancelled(),
            "enchanting table click (window_id=53, slot={slot}) must be cancelled inside BedWars arena"
        );
    }
    for slot in [0_i16, 1, 2, 3, 20, 38] {
        let mut click = InventoryClickEvent {
            uuid: alice,
            window_id: 54,
            slot,
            button: 0,
            mode: 0,
            clicked_item: Some(ItemStack::new(276, 1, 0)),
            cancelled: false,
        };
        pm.events().fire(&mut click);
        assert!(
            click.is_cancelled(),
            "anvil click (window_id=54, slot={slot}) must be cancelled inside BedWars arena"
        );
    }

    // 3. Non-sneaking PlayerInteractEvent on CRAFTING_TABLE (58), ENCHANTING_TABLE (116),
    //    and ANVIL (145) MUST be cancelled.
    mock.set_player_sneaking(alice, false);
    for (label, pos) in [
        ("CRAFTING_TABLE (58)", craft_pos),
        ("ENCHANTING_TABLE (116)", enchant_pos),
        ("ANVIL (145)", anvil_pos),
    ] {
        for held in [None, Some(ItemStack::new(35, 16, 0))] {
            let mut interact = PlayerInteractEvent {
                uuid: alice,
                item: held,
                clicked_block: Some(pos),
                face: Some(Direction::Up),
                is_right_click: true,
                cancelled: false,
            };
            pm.events().fire(&mut interact);
            assert!(
                interact.is_cancelled(),
                "non-sneaking right-click on {label} must be cancelled inside BedWars arena"
            );
        }
    }

    // Control: sneaking while holding a normal block against CRAFTING_TABLE (58),
    // ENCHANTING_TABLE (116), or ANVIL (145) remains allowed for block placement, while sneaking
    // with wearable armor is still cancelled!
    mock.set_player_sneaking(alice, true);
    for (label, pos) in [
        ("CRAFTING_TABLE (58)", craft_pos),
        ("ENCHANTING_TABLE (116)", enchant_pos),
        ("ANVIL (145)", anvil_pos),
    ] {
        let mut sneak_wool = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(35, 16, 0)),
            clicked_block: Some(pos),
            face: Some(Direction::Up),
            is_right_click: true,
            cancelled: false,
        };
        pm.events().fire(&mut sneak_wool);
        assert!(
            !sneak_wool.is_cancelled(),
            "sneaking with wool against {label} should allow block placement"
        );

        let mut sneak_armor = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(310, 1, 0)),
            clicked_block: Some(pos),
            face: Some(Direction::Up),
            is_right_click: true,
            cancelled: false,
        };
        pm.events().fire(&mut sneak_armor);
        assert!(
            sneak_armor.is_cancelled(),
            "sneaking while holding wearable armor on {label} must still be cancelled"
        );
    }
    mock.set_player_sneaking(alice, false);

    // 4. PlayerInteractEvent holding wearable armor (298..=317, e.g. 310 Diamond Helmet)
    //    MUST be cancelled on both air and block right-clicks.
    for armor_id in [298_i16, 310, 317] {
        let mut interact_air = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(armor_id, 1, 0)),
            clicked_block: None,
            face: None,
            is_right_click: true,
            cancelled: false,
        };
        pm.events().fire(&mut interact_air);
        assert!(
            interact_air.is_cancelled(),
            "air right-click holding armor item {armor_id} must be cancelled inside BedWars arena"
        );

        let mut interact_block = PlayerInteractEvent {
            uuid: alice,
            item: Some(ItemStack::new(armor_id, 1, 0)),
            clicked_block: Some(stone_pos),
            face: Some(Direction::Up),
            is_right_click: true,
            cancelled: false,
        };
        pm.events().fire(&mut interact_block);
        assert!(
            interact_block.is_cancelled(),
            "block right-click holding armor item {armor_id} must be cancelled inside BedWars arena"
        );
    }

    // Control: players outside any BedWars arena are unaffected by BedWars guards.
    let mut outsider_2x2 = InventoryClickEvent {
        uuid: outsider,
        window_id: 0,
        slot: 1,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    pm.events().fire(&mut outsider_2x2);
    assert!(!outsider_2x2.is_cancelled());

    for win_id in [52_u8, 53, 54] {
        let mut outsider_table_click = InventoryClickEvent {
            uuid: outsider,
            window_id: win_id,
            slot: 0,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        pm.events().fire(&mut outsider_table_click);
        assert!(
            !outsider_table_click.is_cancelled(),
            "outsider clicking window_id={win_id} must remain unaffected"
        );
    }

    for (label, pos) in [
        ("ENCHANTING_TABLE (116)", enchant_pos),
        ("ANVIL (145)", anvil_pos),
    ] {
        let mut outsider_interact = PlayerInteractEvent {
            uuid: outsider,
            item: None,
            clicked_block: Some(pos),
            face: Some(Direction::Up),
            is_right_click: true,
            cancelled: false,
        };
        pm.events().fire(&mut outsider_interact);
        assert!(
            !outsider_interact.is_cancelled(),
            "outsider interacting with {label} must remain unaffected"
        );
    }

    let mut outsider_armor = PlayerInteractEvent {
        uuid: outsider,
        item: Some(ItemStack::new(310, 1, 0)),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut outsider_armor);
    assert!(!outsider_armor.is_cancelled());

    pm.disable_all();
}
