//! Comprehensive tests for `a05777mc-bwaddons` modules (Quick Deposit, Rush),
//! workspace TOML schema, and dynamic `cdylib` inter-plugin loading with `liba05777mc_bedwars.so`.

use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{
    ArenaConfig, BedwarsApi, BedwarsMode, GeneratorPointConfig, LocConfig, TeamArenaConfig,
    TeamColor, Vec3Config,
};
use a05777mc_bwaddons::{BwAddonsConfig, BwAddonsPlugin};
use a05777mc_plugin::testing::MockServerHandle;
use a05777mc_plugin::{
    BlockPlaceEvent, Cancellable, DamageCause, PlayerInteractEntityEvent, PlayerInteractEvent,
    PlayerSnapshot, PluginManager, ServerHandle,
};
use a05777mc_types::{BlockPos, BlockState, Direction, EntityId, ItemStack, Location};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

fn test_arena(id: &str, mode: BedwarsMode, world_name: &str) -> ArenaConfig {
    ArenaConfig {
        id: id.to_string(),
        display_name: format!("Arena {id}"),
        mode,
        min_players: 2,
        max_players: 8,
        team_size: 1,
        world_name: world_name.to_string(),
        world_dir: "maps/test".to_string(),
        waiting_lobby: LocConfig::new(0.5, 115.0, 0.5, 0.0, 0.0),
        spectator_spawn: Some(LocConfig::new(0.5, 90.0, 0.5, 0.0, 0.0)),
        bounds_min: Vec3Config::new(-100, 10, -100),
        bounds_max: Vec3Config::new(100, 200, 100),
        void_y: 35.0,
        enabled: true,
        teams: vec![
            TeamArenaConfig {
                color: TeamColor::Red,
                spawn: LocConfig::new(-20.5, 65.0, 0.5, 0.0, 0.0),
                bed_foot: Vec3Config::new(-15, 65, 0),
                bed_head: Vec3Config::new(-14, 65, 0),
                forge: LocConfig::new(-26.5, 65.0, 0.5, 0.0, 0.0),
                shop_npc: LocConfig::new(-20.5, 65.0, -3.5, 0.0, 0.0),
                upgrade_npc: LocConfig::new(-20.5, 65.0, 4.5, 0.0, 0.0),
            },
            TeamArenaConfig {
                color: TeamColor::Blue,
                spawn: LocConfig::new(20.5, 65.0, 0.5, 180.0, 0.0),
                bed_foot: Vec3Config::new(15, 65, 0),
                bed_head: Vec3Config::new(14, 65, 0),
                forge: LocConfig::new(26.5, 65.0, 0.5, 0.0, 0.0),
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

fn seed_bed_and_floor(mock: &MockServerHandle, cfg: &ArenaConfig) {
    mock.load_world(&cfg.world_name, std::path::Path::new(&cfg.world_dir), "flat")
        .unwrap();
    for team in &cfg.teams {
        let foot = team.bed_foot.to_block_pos();
        let head = team.bed_head.to_block_pos();
        mock.set_block_in(&cfg.world_name, foot, BlockState::new(26, 0));
        mock.set_block_in(&cfg.world_name, head, BlockState::new(26, 8));
        // Solid stone floor beneath bed & protection shell
        for dx in -4..=4 {
            for dz in -4..=4 {
                mock.set_block_in(
                    &cfg.world_name,
                    BlockPos::new(foot.x + dx, foot.y - 1, foot.z + dz),
                    BlockState::new(1, 0),
                );
            }
        }
    }
}

fn add_player(mock: &MockServerHandle, eid: i32, name: &str, yaw: f32, pitch: f32) -> Uuid {
    let uuid = Uuid::new_v4();
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
    mock.add_player(PlayerSnapshot::new(
        EntityId(eid),
        uuid,
        name,
        Location::new(0.5, 65.0, 0.5, yaw, pitch, true),
        addr,
    ));
    uuid
}

struct TestHarness {
    _tmp: tempfile::TempDir,
    pm: PluginManager,
    mock: Arc<MockServerHandle>,
    bw: Arc<dyn BedwarsApi>,
}

fn setup_stack(cfg: BwAddonsConfig) -> TestHarness {
    let tmp = tempfile::tempdir().unwrap();
    let mock = Arc::new(MockServerHandle::new());
    let server: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;
    let mut pm = PluginManager::new();
    mock.attach_event_bus(Arc::clone(pm.events()));

    // Register in reverse order intentionally to verify dependency resolution!
    pm.register_static(Box::new(BwAddonsPlugin::with_config(cfg)))
        .unwrap();
    pm.register_static(Box::new(BedwarsPlugin::with_config_root(tmp.path())))
        .unwrap();
    pm.enable_all(&tmp.path().join("plugins_data"), server)
        .unwrap();

    let bw = pm.services().get::<Arc<dyn BedwarsApi>>().unwrap();
    TestHarness {
        _tmp: tmp,
        pm,
        mock,
        bw,
    }
}

fn tick_n(pm: &PluginManager, mock: &MockServerHandle, cursor: &mut u64, n: u64) {
    for _ in 0..n {
        *cursor += 1;
        pm.scheduler().tick(*cursor, mock);
    }
}

#[test]
fn config_and_workspace_toml_schema_compatibility() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_toml = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("config/bwaddons.toml");
    let cfg = BwAddonsConfig::load_or_default(&workspace_toml).unwrap();
    assert!(cfg.quick_deposit_enabled);
    assert_eq!(cfg.rush.len(), 4);
    assert!(cfg.is_rush("rush_sunspire"));
    assert!(cfg.is_rush("rush_clockwork"));
    assert!(cfg.is_rush("rush_amber"));
    assert!(cfg.is_rush("rush_oasis_4v4"));
    assert!(!cfg.is_rush("sunspire"));
    assert!(!cfg.is_rush("clockwork_foundry"));
    assert_eq!(cfg.fast_bridge_max_blocks, 5);
    assert_eq!(cfg.fast_bridge_period_ticks, 2);
}

#[test]
fn quick_deposit_chest_ender_chest_and_full_guard() {
    let TestHarness {
        _tmp: _,
        mut pm,
        mock,
        bw,
    } = setup_stack(BwAddonsConfig::default());
    let cfg = test_arena("bw_standard", BedwarsMode::Solo, "arena_bw_standard");
    seed_bed_and_floor(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let p1 = add_player(&mock, 1, "Alice", 0.0, 0.0);
    let p2 = add_player(&mock, 2, "Bob", 0.0, 0.0);
    bw.join_arena(p1, "bw_standard").unwrap();
    bw.join_arena(p2, "bw_standard").unwrap();
    bw.force_start("bw_standard").unwrap();

    let p1_team = bw.player_team(p1).unwrap();
    let p1_spawn = cfg
        .teams
        .iter()
        .find(|t| t.color == p1_team)
        .unwrap()
        .spawn
        .to_location();
    let base_x = p1_spawn.x.floor() as i32;
    let base_y = p1_spawn.y.floor() as i32;
    let base_z = p1_spawn.z.floor() as i32;
    let chest_pos = BlockPos::new(base_x + 1, base_y, base_z);
    let trapped_pos = BlockPos::new(base_x + 2, base_y, base_z);
    let ender_pos = BlockPos::new(base_x - 1, base_y, base_z);
    mock.set_block_in("arena_bw_standard", chest_pos, BlockState::new(54, 0));
    mock.set_block_in("arena_bw_standard", trapped_pos, BlockState::new(146, 0));
    mock.set_block_in("arena_bw_standard", ender_pos, BlockState::new(130, 0));

    // 1. Iron (265) into regular Chest (54)
    let iron = ItemStack::new(265, 16, 0);
    mock.set_player_slot(p1, 36, Some(iron.clone()));
    let mut click_chest = PlayerInteractEvent {
        uuid: p1,
        item: Some(iron),
        clicked_block: Some(chest_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut click_chest);
    assert!(click_chest.is_cancelled());
    assert!(mock.get_player_slot(p1, 36).is_none());
    assert_eq!(
        mock.world_chest_contents("arena_bw_standard", chest_pos)[0]
            .as_ref()
            .unwrap()
            .count,
        16
    );
    assert!(mock
        .sounds()
        .iter()
        .any(|s| s.uuid == Some(p1) && s.sound == "random.chestclosed"));
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("已将 16 个铁锭存入箱子")));

    // 2. Emerald (388) into Trapped Chest (146)
    let em = ItemStack::new(388, 4, 0);
    mock.set_player_slot(p1, 36, Some(em.clone()));
    let mut click_trapped = PlayerInteractEvent {
        uuid: p1,
        item: Some(em),
        clicked_block: Some(trapped_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut click_trapped);
    assert!(click_trapped.is_cancelled());
    assert_eq!(
        mock.world_chest_contents("arena_bw_standard", trapped_pos)[0]
            .as_ref()
            .unwrap()
            .item_id,
        388
    );

    // 3. Diamond (264) into Ender Chest (130), then fill Ender Chest -> warning!
    let dia = ItemStack::new(264, 6, 0);
    mock.set_player_slot(p1, 36, Some(dia.clone()));
    let mut click_ender = PlayerInteractEvent {
        uuid: p1,
        item: Some(dia),
        clicked_block: Some(ender_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut click_ender);
    assert!(click_ender.is_cancelled());
    assert_eq!(mock.ender_chest_contents(p1)[0].as_ref().unwrap().count, 6);
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("已将 6 个钻石存入末影箱")));

    // Fill all 27 ender chest slots -> next deposit reports "你的末影箱已满！" and keeps held item
    for slot in 0..27 {
        mock.set_ender_chest_slot(p1, slot, Some(ItemStack::new(264, 64, 0)));
    }
    let gold = ItemStack::new(266, 8, 0);
    mock.set_player_slot(p1, 36, Some(gold.clone()));
    let mut click_full = PlayerInteractEvent {
        uuid: p1,
        item: Some(gold),
        clicked_block: Some(ender_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut click_full);
    assert!(click_full.is_cancelled());
    assert_eq!(mock.get_player_slot(p1, 36).unwrap().count, 8);
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("你的末影箱已满")));

    // Fill all 27 world chest slots -> "该箱子已满！"
    for slot in 0..27 {
        mock.set_world_chest_slot("arena_bw_standard", chest_pos, slot, Some(ItemStack::new(265, 64, 0)));
    }
    let gold2 = ItemStack::new(266, 3, 0);
    mock.set_player_slot(p1, 36, Some(gold2.clone()));
    let mut click_chest_full = PlayerInteractEvent {
        uuid: p1,
        item: Some(gold2),
        clicked_block: Some(chest_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut click_chest_full);
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("该箱子已满")));

    pm.disable_all();
}

#[test]
fn rush_bed_protection_tier4_forge_and_fast_bridge_with_rollback() {
    let TestHarness {
        _tmp: _,
        mut pm,
        mock,
        bw,
    } = setup_stack(BwAddonsConfig::default());
    let cfg = test_arena(
        "rush_sunspire",
        BedwarsMode::Custom("rush".into()),
        "arena_rush_sunspire",
    );
    seed_bed_and_floor(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let p1 = add_player(&mock, 1, "Alice", 0.0, 0.0);
    let p2 = add_player(&mock, 2, "Bob", 0.0, 0.0);
    bw.join_arena(p1, "rush_sunspire").unwrap();
    bw.join_arena(p2, "rush_sunspire").unwrap();
    bw.force_start("rush_sunspire").unwrap();

    // 1. Verify 3-layer bed protection placed & registered, beds preserved, below-bed untouched
    for (team, foot, head) in bw.arena_team_beds("rush_sunspire") {
        let wm = team.wool_meta();
        assert_eq!(
            mock.get_block_in("arena_rush_sunspire", foot).block_id(),
            26
        );
        assert_eq!(
            mock.get_block_in("arena_rush_sunspire", head).block_id(),
            26
        );
        // Layer 1 (directly above bed) = Oak Planks (5)
        let l1 = BlockPos::new(foot.x, foot.y + 1, foot.z);
        assert_eq!(mock.get_block_in("arena_rush_sunspire", l1), BlockState::new(5, 0));
        // Layer 2 (+2 above bed) = Team Wool (35:wm)
        let l2 = BlockPos::new(foot.x, foot.y + 2, foot.z);
        assert_eq!(mock.get_block_in("arena_rush_sunspire", l2), BlockState::new(35, wm));
        // Layer 3 (+3 above bed) = Team Glass (95:wm)
        let l3 = BlockPos::new(foot.x, foot.y + 3, foot.z);
        assert_eq!(mock.get_block_in("arena_rush_sunspire", l3), BlockState::new(95, wm));
        // Beneath bed remains stone (not overwritten!)
        assert_eq!(
            mock.get_block_in("arena_rush_sunspire", BlockPos::new(foot.x, foot.y - 1, foot.z)),
            BlockState::new(1, 0)
        );
    }

    // 2. Verify Tier-4 custom forge spawns 4 Iron @ 20t, 4 Gold @ 40t, 2 Emerald @ 200t
    let mut cursor = 0_u64;
    tick_n(&pm, &mock, &mut cursor, 200);
    let drops: Vec<_> = mock.active_drops().into_values().collect();
    assert!(drops
        .iter()
        .any(|d| d.world == "arena_rush_sunspire" && d.item.item_id == 265 && d.item.count == 4));
    assert!(drops
        .iter()
        .any(|d| d.world == "arena_rush_sunspire" && d.item.item_id == 266 && d.item.count == 4));
    assert!(drops
        .iter()
        .any(|d| d.world == "arena_rush_sunspire" && d.item.item_id == 388 && d.item.count == 2));

    // 3. Fast Bridge toggle ON via left-click air with Wool (give p1 64 wool blocks to consume!)
    let p1_team = bw.player_team(p1).unwrap();
    let wool_state = BlockState::new(35, p1_team.wool_meta());
    mock.set_player_slot(
        p1,
        36,
        Some(ItemStack::new(35, 64, i16::from(p1_team.wool_meta()))),
    );
    let mut toggle_on = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(35, 64, i16::from(p1_team.wool_meta()))),
        clicked_block: None,
        face: None,
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut toggle_on);
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("极速搭桥：") && m.to_plain_text().contains("已开启")));

    // Place a wool block at (0, 68, 0) against (-1, 68, 0) -> extends 5 blocks at x = 1..=5
    let placed_origin = BlockPos::new(0, 68, 0);
    let against = BlockPos::new(-1, 68, 0);
    mock.set_block_in("arena_rush_sunspire", placed_origin, wool_state);
    let mut place_ev = BlockPlaceEvent {
        uuid: p1,
        pos: placed_origin,
        placed_against: against,
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut place_ev);
    assert!(!place_ev.is_cancelled());

    tick_n(&pm, &mock, &mut cursor, 12);
    for x in 1..=5 {
        assert_eq!(
            mock.get_block_in("arena_rush_sunspire", BlockPos::new(x, 68, 0)),
            wool_state
        );
    }
    assert_eq!(
        mock.get_block_in("arena_rush_sunspire", BlockPos::new(6, 68, 0)),
        BlockState::AIR
    );

    // Obstacle stop: stone block at (2, 72, 0) stops bridge at step 1 (1, 72, 0)
    mock.set_block_in(
        "arena_rush_sunspire",
        BlockPos::new(2, 72, 0),
        BlockState::new(1, 0),
    );
    let obs_origin = BlockPos::new(0, 72, 0);
    mock.set_block_in("arena_rush_sunspire", obs_origin, wool_state);
    let mut obs_place = BlockPlaceEvent {
        uuid: p1,
        pos: obs_origin,
        placed_against: BlockPos::new(-1, 72, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut obs_place);
    tick_n(&pm, &mock, &mut cursor, 12);
    assert_eq!(
        mock.get_block_in("arena_rush_sunspire", BlockPos::new(1, 72, 0)),
        wool_state
    );
    assert_eq!(
        mock.get_block_in("arena_rush_sunspire", BlockPos::new(3, 72, 0)),
        BlockState::AIR
    );

    // Player AABB overlap stop: stand Bob at (2.5, 76.0, 0.5) -> stops bridge before (2, 76, 0)
    mock.teleport_player(p2, Location::new(2.5, 76.0, 0.5, 0.0, 0.0, true))
        .unwrap();
    let aabb_origin = BlockPos::new(0, 76, 0);
    mock.set_block_in("arena_rush_sunspire", aabb_origin, wool_state);
    let mut aabb_place = BlockPlaceEvent {
        uuid: p1,
        pos: aabb_origin,
        placed_against: BlockPos::new(-1, 76, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut aabb_place);
    tick_n(&pm, &mock, &mut cursor, 12);
    assert_eq!(
        mock.get_block_in("arena_rush_sunspire", BlockPos::new(1, 76, 0)),
        wool_state
    );
    assert_eq!(
        mock.get_block_in("arena_rush_sunspire", BlockPos::new(2, 76, 0)),
        BlockState::AIR
    );

    // Rollback cleans up BOTH bed protection blocks AND fast-bridged blocks
    bw.force_stop("rush_sunspire").unwrap();
    assert_eq!(
        mock.get_block_in("arena_rush_sunspire", BlockPos::new(-15, 66, 0)),
        BlockState::AIR
    );
    assert_eq!(
        mock.get_block_in("arena_rush_sunspire", BlockPos::new(3, 68, 0)),
        BlockState::AIR
    );

    pm.disable_all();
}

#[test]
fn dynamic_cdylib_load_and_end_to_end_interop() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target_debug = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("target/debug");
    let bw_so = target_debug.join("liba05777mc_bedwars.so");
    let addons_so = target_debug.join("liba05777mc_bwaddons.so");
    assert!(
        bw_so.is_file(),
        "run `cargo build --lib -p a05777mc-bedwars` first ({bw_so:?})"
    );
    assert!(
        addons_so.is_file(),
        "run `cargo build --lib -p a05777mc-bwaddons` first ({addons_so:?})"
    );

    let tmp = tempfile::tempdir().unwrap();
    let mock = Arc::new(MockServerHandle::new());
    let server: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;
    let mut pm = PluginManager::new();
    mock.attach_event_bus(Arc::clone(pm.events()));
    // Load bwaddons BEFORE bedwars intentionally to test topological dependency order across .so!
    let addons_meta = pm.load_dynamic_file(&addons_so).unwrap();
    let bw_meta = pm.load_dynamic_file(&bw_so).unwrap();
    assert_eq!(addons_meta.id, "a05777mc-bwaddons");
    assert_eq!(bw_meta.id, "a05777mc-bedwars");

    pm.enable_all(&tmp.path().join("plugins_data"), server).unwrap();
    let bw = pm.services().get::<Arc<dyn BedwarsApi>>().unwrap();

    let cfg = test_arena(
        "rush_sunspire",
        BedwarsMode::Custom("rush".into()),
        "arena_rush_sunspire_dyn",
    );
    seed_bed_and_floor(&mock, &cfg);
    bw.register_arena(cfg).unwrap();

    let p1 = add_player(&mock, 21, "DynA", 0.0, 0.0);
    let p2 = add_player(&mock, 22, "DynB", 0.0, 0.0);
    bw.join_arena(p1, "rush_sunspire").unwrap();
    bw.join_arena(p2, "rush_sunspire").unwrap();
    bw.force_start("rush_sunspire").unwrap();

    // Rush 3-layer bed protection & Tier-4 forge registered by `.so` `liba05777mc_bwaddons.so`
    // interoperating with `.so` `liba05777mc_bedwars.so`!
    let beds = bw.arena_team_beds("rush_sunspire");
    assert_eq!(beds.len(), 2);
    for (team, foot, _head) in beds {
        let wm = team.wool_meta();
        let l1 = BlockPos::new(foot.x, foot.y + 1, foot.z);
        assert_eq!(
            mock.get_block_in("arena_rush_sunspire_dyn", l1),
            BlockState::new(5, 0)
        );
        assert!(bw.is_block_player_placed("rush_sunspire", l1));
        assert_eq!(
            mock.get_block_in("arena_rush_sunspire_dyn", BlockPos::new(foot.x, foot.y + 2, foot.z)),
            BlockState::new(35, wm)
        );
        assert_eq!(
            mock.get_block_in("arena_rush_sunspire_dyn", BlockPos::new(foot.x, foot.y + 3, foot.z)),
            BlockState::new(95, wm)
        );
    }

    let mut cursor = 0_u64;
    tick_n(&pm, &mock, &mut cursor, 200);
    let drops: Vec<_> = mock.active_drops().into_values().collect();
    assert!(drops
        .iter()
        .any(|d| d.world == "arena_rush_sunspire_dyn" && d.item.item_id == 265 && d.item.count == 4));
    assert!(drops
        .iter()
        .any(|d| d.world == "arena_rush_sunspire_dyn" && d.item.item_id == 266 && d.item.count == 4));
    assert!(drops
        .iter()
        .any(|d| d.world == "arena_rush_sunspire_dyn" && d.item.item_id == 388 && d.item.count == 2));

    pm.disable_all();
}

#[test]
fn bwaddons_audit_fixes_deposit_and_rush() {
    let TestHarness {
        _tmp: _,
        mut pm,
        mock,
        bw,
    } = setup_stack(BwAddonsConfig::default());

    let cfg = test_arena(
        "rush_sunspire",
        BedwarsMode::Custom("rush".into()),
        "arena_rush_audit",
    );
    seed_bed_and_floor(&mock, &cfg);
    // Add solid wall next to Blue bed foot (+15, 65, 0) at (+16, 65, 0) to verify BFS doesn't bleed past wall
    mock.set_block_in("arena_rush_audit", BlockPos::new(16, 65, 0), BlockState::new(1, 0));
    bw.register_arena(cfg.clone()).unwrap();

    let p1 = add_player(&mock, 1, "Alice", 0.0, 0.0);
    let p2 = add_player(&mock, 2, "Bob", 0.0, 0.0);
    bw.join_arena(p1, "rush_sunspire").unwrap();
    bw.join_arena(p2, "rush_sunspire").unwrap();
    bw.force_start("rush_sunspire").unwrap();

    // BA-05: stone wall at (16, 65, 0) must remain stone, and (17, 65, 0) behind wall must stay AIR
    assert_eq!(mock.get_block_in("arena_rush_audit", BlockPos::new(16, 65, 0)), BlockState::new(1, 0));
    assert_eq!(mock.get_block_in("arena_rush_audit", BlockPos::new(17, 65, 0)), BlockState::AIR);

    // BA-03: Quick Deposit rejects enemy team base chest
    let p1_team = bw.player_team(p1).unwrap();
    let enemy_spawn = cfg
        .teams
        .iter()
        .find(|t| t.color != p1_team)
        .unwrap()
        .spawn
        .to_location();
    let enemy_chest = BlockPos::new(
        enemy_spawn.x.floor() as i32 + 1,
        enemy_spawn.y.floor() as i32,
        enemy_spawn.z.floor() as i32,
    );
    mock.set_block_in("arena_rush_audit", enemy_chest, BlockState::new(54, 0));
    mock.teleport_player(p1, enemy_spawn).unwrap();
    mock.set_player_slot(p1, 36, Some(ItemStack::new(265, 8, 0)));
    let mut click_enemy_chest = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(265, 8, 0)),
        clicked_block: Some(enemy_chest),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut click_enemy_chest);
    assert!(click_enemy_chest.is_cancelled());
    assert_eq!(mock.get_player_slot(p1, 36).unwrap().count, 8, "iron must not enter enemy chest");
    assert!(mock.world_chest_contents("arena_rush_audit", enemy_chest).iter().all(Option::is_none));

    // BA-02: Fast Bridge stops when player runs out of wool (wait past 150ms block-click arm-swing guard)
    std::thread::sleep(Duration::from_millis(160));
    mock.set_player_slot(p1, 36, Some(ItemStack::new(35, 2, i16::from(p1_team.wool_meta()))));
    let mut toggle = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(35, 2, i16::from(p1_team.wool_meta()))),
        clicked_block: None,
        face: None,
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut toggle);
    mock.set_block_in("arena_rush_audit", BlockPos::new(0, 80, 0), BlockState::new(35, p1_team.wool_meta()));
    let mut fb_place = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 80, 0),
        placed_against: BlockPos::new(-1, 80, 0),
        new_state: BlockState::new(35, p1_team.wool_meta()),
        cancelled: false,
    };
    pm.events().fire(&mut fb_place);
    let mut cursor = 0_u64;
    tick_n(&pm, &mock, &mut cursor, 12);
    assert_eq!(mock.get_block_in("arena_rush_audit", BlockPos::new(2, 80, 0)).block_id(), 35);
    assert_eq!(mock.get_block_in("arena_rush_audit", BlockPos::new(3, 80, 0)), BlockState::AIR);

    // Obsidian (49) must NOT auto-extend via Fast Bridge even while toggled ON
    mock.set_player_slot(p1, 36, Some(ItemStack::new(49, 4, 0)));
    mock.set_block_in("arena_rush_audit", BlockPos::new(0, 82, 0), BlockState::new(49, 0));
    let mut obby_place = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 82, 0),
        placed_against: BlockPos::new(-1, 82, 0),
        new_state: BlockState::new(49, 0),
        cancelled: false,
    };
    pm.events().fire(&mut obby_place);
    tick_n(&pm, &mock, &mut cursor, 12);
    assert_eq!(mock.get_block_in("arena_rush_audit", BlockPos::new(1, 82, 0)), BlockState::AIR);
    assert_eq!(mock.get_player_slot(p1, 36).unwrap().count, 4);

    pm.disable_all();
}

#[test]
fn quick_deposit_reach_rejection_for_chest_and_ender_chest() {
    let TestHarness {
        _tmp: _,
        mut pm,
        mock,
        bw,
    } = setup_stack(BwAddonsConfig::default());
    let cfg = test_arena("bw_reach", BedwarsMode::Solo, "arena_bw_reach");
    seed_bed_and_floor(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let p1 = add_player(&mock, 1, "Alice", 0.0, 0.0);
    let p2 = add_player(&mock, 2, "Bob", 0.0, 0.0);
    bw.join_arena(p1, "bw_reach").unwrap();
    bw.join_arena(p2, "bw_reach").unwrap();
    bw.force_start("bw_reach").unwrap();

    let p1_team = bw.player_team(p1).unwrap();
    let p1_spawn = cfg
        .teams
        .iter()
        .find(|t| t.color == p1_team)
        .unwrap()
        .spawn
        .to_location();
    let base_x = p1_spawn.x.floor() as i32;
    let base_y = p1_spawn.y.floor() as i32;
    let base_z = p1_spawn.z.floor() as i32;
    let chest_pos = BlockPos::new(base_x + 1, base_y, base_z);
    let ender_pos = BlockPos::new(base_x - 1, base_y, base_z);
    mock.set_block_in("arena_bw_reach", chest_pos, BlockState::new(54, 0));
    mock.set_block_in("arena_bw_reach", ender_pos, BlockState::new(130, 0));

    // Teleport p1 12 blocks away (> 6.0 reach) -> cross-map deposit rejected for both chest and ender chest!
    mock.teleport_player(
        p1,
        Location::new(p1_spawn.x, p1_spawn.y, p1_spawn.z + 12.0, 0.0, 0.0, true),
    )
    .unwrap();
    mock.clear_recorded();

    let iron = ItemStack::new(265, 12, 0);
    mock.set_player_slot(p1, 36, Some(iron.clone()));
    let mut far_chest = PlayerInteractEvent {
        uuid: p1,
        item: Some(iron.clone()),
        clicked_block: Some(chest_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut far_chest);
    assert!(!far_chest.is_cancelled());
    assert_eq!(mock.get_player_slot(p1, 36).unwrap().count, 12);
    assert!(mock
        .world_chest_contents("arena_bw_reach", chest_pos)
        .iter()
        .all(Option::is_none));

    let dia = ItemStack::new(264, 5, 0);
    mock.set_player_slot(p1, 36, Some(dia.clone()));
    let mut far_ender = PlayerInteractEvent {
        uuid: p1,
        item: Some(dia.clone()),
        clicked_block: Some(ender_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut far_ender);
    assert!(!far_ender.is_cancelled());
    assert_eq!(mock.get_player_slot(p1, 36).unwrap().count, 5);
    assert!(mock.ender_chest_contents(p1).iter().all(Option::is_none));
    assert!(mock.sounds().is_empty());

    // Move p1 back within 6.0 blocks -> both chest and ender chest deposit succeed
    mock.teleport_player(p1, p1_spawn).unwrap();
    mock.set_player_slot(p1, 36, Some(iron.clone()));
    let mut near_chest = PlayerInteractEvent {
        uuid: p1,
        item: Some(iron),
        clicked_block: Some(chest_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut near_chest);
    assert!(near_chest.is_cancelled());
    assert!(mock.get_player_slot(p1, 36).is_none());
    assert_eq!(
        mock.world_chest_contents("arena_bw_reach", chest_pos)[0]
            .as_ref()
            .unwrap()
            .count,
        12
    );

    mock.set_player_slot(p1, 36, Some(dia.clone()));
    let mut near_ender = PlayerInteractEvent {
        uuid: p1,
        item: Some(dia),
        clicked_block: Some(ender_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut near_ender);
    assert!(near_ender.is_cancelled());
    assert_eq!(mock.ender_chest_contents(p1)[0].as_ref().unwrap().count, 5);

    pm.disable_all();
}

#[test]
fn rush_fast_bridge_arm_swing_suppression_no_vertical_pillar_protected_zones_and_held_slot() {
    let TestHarness {
        _tmp: _,
        mut pm,
        mock,
        bw,
    } = setup_stack(BwAddonsConfig::default());
    let cfg = test_arena(
        "rush_clockwork",
        BedwarsMode::Custom("rush".into()),
        "arena_rush_clockwork",
    );
    seed_bed_and_floor(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let p1 = add_player(&mock, 1, "Alice", 0.0, 0.0);
    let p2 = add_player(&mock, 2, "Bob", 0.0, 0.0);
    bw.join_arena(p1, "rush_clockwork").unwrap();
    bw.join_arena(p2, "rush_clockwork").unwrap();
    bw.force_start("rush_clockwork").unwrap();

    let p1_team = bw.player_team(p1).unwrap();
    let wool_meta = i16::from(p1_team.wool_meta());
    let wool_state = BlockState::new(35, p1_team.wool_meta());
    let wool_item = ItemStack::new(35, 64, wool_meta);

    // 1. Toggle Fast Bridge ON via left-click air with wool
    mock.clear_recorded();
    let mut toggle_on = PlayerInteractEvent {
        uuid: p1,
        item: Some(wool_item.clone()),
        clicked_block: None,
        face: None,
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut toggle_on);
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("已开启")));

    // 2. ArmSwing suppression after BlockPlaceEvent, right-click/block-click PlayerInteractEvent,
    //    and PlayerInteractEntityEvent (NPC/player) must NEVER accidentally toggle Fast Bridge OFF!
    mock.clear_recorded();
    let mut place_only = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(10, 70, 10),
        placed_against: BlockPos::new(10, 69, 10),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut place_only);
    let mut trailing_swing_after_place = PlayerInteractEvent {
        uuid: p1,
        item: Some(wool_item.clone()),
        clicked_block: None,
        face: None,
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut trailing_swing_after_place);

    let mut right_click_air = PlayerInteractEvent {
        uuid: p1,
        item: Some(wool_item.clone()),
        clicked_block: None,
        face: None,
        is_right_click: true,
        cancelled: false,
    };
    pm.events().fire(&mut right_click_air);
    let mut trailing_swing_after_rc = PlayerInteractEvent {
        uuid: p1,
        item: Some(wool_item.clone()),
        clicked_block: None,
        face: None,
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut trailing_swing_after_rc);

    let mut left_click_block = PlayerInteractEvent {
        uuid: p1,
        item: Some(wool_item.clone()),
        clicked_block: Some(BlockPos::new(10, 69, 10)),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut left_click_block);
    let mut trailing_swing_after_blk = PlayerInteractEvent {
        uuid: p1,
        item: Some(wool_item.clone()),
        clicked_block: None,
        face: None,
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut trailing_swing_after_blk);

    let mut npc_click = PlayerInteractEntityEvent {
        uuid: p1,
        target_entity_id: EntityId(999),
        is_attack: false,
        npc_id: Some("shop_red".to_string()),
        cancelled: false,
    };
    pm.events().fire(&mut npc_click);
    let mut trailing_swing_after_npc = PlayerInteractEvent {
        uuid: p1,
        item: Some(wool_item.clone()),
        clicked_block: None,
        face: None,
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut trailing_swing_after_npc);

    assert!(
        mock.sent_messages().is_empty(),
        "trailing arm-swings after place/interact/NPC click must not toggle Fast Bridge: {:?}",
        mock.sent_messages()
    );

    // Deliberate toggle OFF after 150ms window works cleanly, and immediate toggle back ON works too
    std::thread::sleep(Duration::from_millis(160));
    let mut toggle_off = PlayerInteractEvent {
        uuid: p1,
        item: Some(wool_item.clone()),
        clicked_block: None,
        face: None,
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut toggle_off);
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("已关闭")));

    mock.clear_recorded();
    let mut toggle_back_on = PlayerInteractEvent {
        uuid: p1,
        item: Some(wool_item.clone()),
        clicked_block: None,
        face: None,
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut toggle_back_on);
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("已开启")));

    // 3. No vertical pillaring (dy != 0 must NOT extend upwards or downwards)
    mock.clear_inventory(p1);
    mock.set_player_slot(p1, 36, Some(ItemStack::new(35, 64, wool_meta)));
    let mut cursor = 0_u64;
    mock.set_block_in("arena_rush_clockwork", BlockPos::new(0, 70, 0), wool_state);
    let mut floor_place = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 70, 0),
        placed_against: BlockPos::new(0, 69, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut floor_place);
    tick_n(&pm, &mock, &mut cursor, 12);
    assert_eq!(
        mock.get_block_in("arena_rush_clockwork", BlockPos::new(0, 71, 0)),
        BlockState::AIR,
        "floor placement (dy == +1) must not build vertical pillars"
    );

    mock.set_block_in("arena_rush_clockwork", BlockPos::new(0, 75, 0), wool_state);
    let mut ceiling_place = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 75, 0),
        placed_against: BlockPos::new(0, 76, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut ceiling_place);
    tick_n(&pm, &mock, &mut cursor, 12);
    assert_eq!(
        mock.get_block_in("arena_rush_clockwork", BlockPos::new(0, 74, 0)),
        BlockState::AIR,
        "ceiling placement (dy == -1) must not build vertical pillars"
    );

    // 4. Protected zones: Fast Bridge stops before Emerald generator (0.5, 66.0, 0.5) & Shop NPC (-20.5, 65.0, -3.5)
    mock.set_block_in("arena_rush_clockwork", BlockPos::new(-3, 66, 0), wool_state);
    let mut toward_emerald = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(-3, 66, 0),
        placed_against: BlockPos::new(-4, 66, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut toward_emerald);
    tick_n(&pm, &mock, &mut cursor, 12);
    assert_eq!(
        mock.get_block_in("arena_rush_clockwork", BlockPos::new(-2, 66, 0)),
        wool_state
    );
    assert_eq!(
        mock.get_block_in("arena_rush_clockwork", BlockPos::new(-1, 66, 0)),
        BlockState::AIR,
        "Fast Bridge must stop before Emerald generator protected radius"
    );
    assert_eq!(
        mock.get_block_in("arena_rush_clockwork", BlockPos::new(0, 66, 0)),
        BlockState::AIR
    );

    mock.set_block_in("arena_rush_clockwork", BlockPos::new(-23, 65, -4), wool_state);
    let mut toward_shop_npc = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(-23, 65, -4),
        placed_against: BlockPos::new(-24, 65, -4),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut toward_shop_npc);
    tick_n(&pm, &mock, &mut cursor, 12);
    assert_eq!(
        mock.get_block_in("arena_rush_clockwork", BlockPos::new(-21, 65, -4)),
        BlockState::AIR,
        "Fast Bridge must not bury Shop NPC"
    );

    // 5. Held-slot-first consumption + anticheat notify + dig.cloth / dig.stone sounds
    let mut p1_snap = mock.get_player(p1).unwrap();
    p1_snap.held_slot = 3; // window slot 39
    mock.add_player(p1_snap);
    mock.clear_inventory(p1);
    mock.set_player_slot(p1, 9, Some(ItemStack::new(35, 64, wool_meta)));
    mock.set_player_slot(p1, 36, Some(ItemStack::new(35, 64, wool_meta)));
    mock.set_player_slot(p1, 39, Some(ItemStack::new(35, 3, wool_meta)));
    mock.clear_recorded();

    mock.set_block_in("arena_rush_clockwork", BlockPos::new(0, 84, 0), wool_state);
    let mut wool_bridge = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 84, 0),
        placed_against: BlockPos::new(-1, 84, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut wool_bridge);
    tick_n(&pm, &mock, &mut cursor, 12);

    assert!(
        mock.get_player_slot(p1, 39).is_none(),
        "held hotbar slot 39 must be consumed first"
    );
    assert_eq!(
        mock.get_player_slot(p1, 9).unwrap().count,
        62,
        "remaining 2 blocks fall back to storage slot 9"
    );
    assert_eq!(mock.get_player_slot(p1, 36).unwrap().count, 64);

    let ac_placed: Vec<BlockPos> = mock
        .anticheat_placed_blocks()
        .into_iter()
        .filter(|(w, _)| w == "arena_rush_clockwork")
        .flat_map(|(_, ps)| ps)
        .collect();
    for x in 1..=5 {
        assert!(
            ac_placed.contains(&BlockPos::new(x, 84, 0)),
            "bridge block ({x}, 84, 0) must notify anticheat"
        );
    }
    assert!(mock
        .sounds()
        .iter()
        .any(|s| s.world.as_deref() == Some("arena_rush_clockwork") && s.sound == "dig.cloth"));

    // End Stone (121) bridge plays "dig.stone"
    mock.clear_recorded();
    mock.clear_inventory(p1);
    mock.set_player_slot(p1, 39, Some(ItemStack::new(121, 2, 0)));
    mock.set_block_in(
        "arena_rush_clockwork",
        BlockPos::new(0, 88, 0),
        BlockState::new(121, 0),
    );
    let mut stone_bridge = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 88, 0),
        placed_against: BlockPos::new(-1, 88, 0),
        new_state: BlockState::new(121, 0),
        cancelled: false,
    };
    pm.events().fire(&mut stone_bridge);
    tick_n(&pm, &mock, &mut cursor, 12);
    assert_eq!(
        mock.get_block_in("arena_rush_clockwork", BlockPos::new(2, 88, 0)),
        BlockState::new(121, 0)
    );
    assert!(mock
        .sounds()
        .iter()
        .any(|s| s.world.as_deref() == Some("arena_rush_clockwork") && s.sound == "dig.stone"));

    pm.disable_all();
}

#[test]
fn quick_deposit_atomic_slot_deduction_no_dup_no_clobber_and_partial_refund() {
    let TestHarness {
        _tmp: _,
        mut pm,
        mock,
        bw,
    } = setup_stack(BwAddonsConfig::default());
    let cfg = test_arena("bw_atomic_dep", BedwarsMode::Solo, "arena_bw_atomic_dep");
    seed_bed_and_floor(&mock, &cfg);
    bw.register_arena(cfg.clone()).unwrap();

    let p1 = add_player(&mock, 51, "Alice", 0.0, 0.0);
    let p2 = add_player(&mock, 52, "Bob", 0.0, 0.0);
    bw.join_arena(p1, "bw_atomic_dep").unwrap();
    bw.join_arena(p2, "bw_atomic_dep").unwrap();
    bw.force_start("bw_atomic_dep").unwrap();

    let p1_team = bw.player_team(p1).unwrap();
    let p1_spawn = cfg
        .teams
        .iter()
        .find(|t| t.color == p1_team)
        .unwrap()
        .spawn
        .to_location();
    let chest_pos = BlockPos::new(
        p1_spawn.x.floor() as i32 + 1,
        p1_spawn.y.floor() as i32,
        p1_spawn.z.floor() as i32,
    );
    mock.set_block_in("arena_bw_atomic_dep", chest_pos, BlockState::new(54, 0));

    // 1. Hotbar-swap race: event reports 16 iron, but held slot 36 now holds a wooden sword (268).
    //    Atomic `take_matching_slot` must reject cleanly -> zero duplication, sword preserved!
    mock.set_player_slot(p1, 36, Some(ItemStack::new(268, 1, 0)));
    let mut stale_swap = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(265, 16, 0)),
        clicked_block: Some(chest_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut stale_swap);
    assert!(!stale_swap.is_cancelled());
    assert_eq!(mock.get_player_slot(p1, 36).unwrap().item_id, 268);
    assert!(mock
        .world_chest_contents("arena_bw_atomic_dep", chest_pos)
        .iter()
        .all(Option::is_none));

    // 2. Concurrent death / cleared inventory with stale event stack -> zero duplication!
    mock.set_player_slot(p1, 36, None);
    let mut stale_empty = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(265, 12, 0)),
        clicked_block: Some(chest_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut stale_empty);
    assert!(mock
        .world_chest_contents("arena_bw_atomic_dep", chest_pos)
        .iter()
        .all(Option::is_none));

    // 3. Forge pickup race: event claims 16 iron, actual held slot has 24 iron (picked up 8 from forge).
    //    Atomic deduction takes 16, deposits 16, and leaves the 8 forge iron intact!
    mock.set_player_slot(p1, 36, Some(ItemStack::new(265, 24, 0)));
    let mut forge_race = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(265, 16, 0)),
        clicked_block: Some(chest_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut forge_race);
    assert!(forge_race.is_cancelled());
    assert_eq!(
        mock.get_player_slot(p1, 36).unwrap().count,
        8,
        "forge-picked-up iron must not be clobbered"
    );
    assert_eq!(
        mock.world_chest_contents("arena_bw_atomic_dep", chest_pos)[0]
            .as_ref()
            .unwrap()
            .count,
        16
    );

    // 4. Partial chest deposit: 26 full slots + 1 slot with 60 iron (room for 4).
    //    Holding 16 iron -> deposits 4, cleanly refunds 12 back into held slot!
    for slot in 0..26 {
        mock.set_world_chest_slot(
            "arena_bw_atomic_dep",
            chest_pos,
            slot,
            Some(ItemStack::new(266, 64, 0)),
        );
    }
    mock.set_world_chest_slot(
        "arena_bw_atomic_dep",
        chest_pos,
        26,
        Some(ItemStack::new(265, 60, 0)),
    );
    mock.set_player_slot(p1, 36, Some(ItemStack::new(265, 16, 0)));
    mock.clear_recorded();
    let mut partial = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(265, 16, 0)),
        clicked_block: Some(chest_pos),
        face: Some(Direction::Up),
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut partial);
    assert!(partial.is_cancelled());
    assert_eq!(
        mock.world_chest_contents("arena_bw_atomic_dep", chest_pos)[26]
            .as_ref()
            .unwrap()
            .count,
        64
    );
    assert_eq!(
        mock.get_player_slot(p1, 36).unwrap().count,
        12,
        "partial chest remainder (12) must be refunded cleanly to held slot"
    );
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("已将 4 个铁锭存入箱子")));
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("该箱子已满")));

    pm.disable_all();
}

#[test]
fn rush_fast_bridge_single_active_task_anchor_break_stop_and_death_cancel() {
    let TestHarness {
        _tmp: _,
        mut pm,
        mock,
        bw,
    } = setup_stack(BwAddonsConfig::default());
    let cfg = test_arena(
        "rush_sunspire",
        BedwarsMode::Custom("rush".into()),
        "arena_rush_hardened",
    );
    seed_bed_and_floor(&mock, &cfg);
    bw.register_arena(cfg).unwrap();

    let p1 = add_player(&mock, 81, "Alice", 0.0, 0.0);
    let p2 = add_player(&mock, 82, "Bob", 0.0, 0.0);
    bw.join_arena(p1, "rush_sunspire").unwrap();
    bw.join_arena(p2, "rush_sunspire").unwrap();
    bw.force_start("rush_sunspire").unwrap();

    let p1_team = bw.player_team(p1).unwrap();
    let wool_meta = i16::from(p1_team.wool_meta());
    let wool_state = BlockState::new(35, p1_team.wool_meta());
    mock.clear_inventory(p1);
    mock.set_player_slot(p1, 36, Some(ItemStack::new(35, 64, wool_meta)));

    // Enable Fast Bridge
    let mut toggle_on = PlayerInteractEvent {
        uuid: p1,
        item: Some(ItemStack::new(35, 64, wool_meta)),
        clicked_block: None,
        face: None,
        is_right_click: false,
        cancelled: false,
    };
    pm.events().fire(&mut toggle_on);

    let mut cursor = 0_u64;

    // 1. At most ONE active Fast Bridge per player: starting Bridge #2 cancels Bridge #1!
    mock.set_block_in("arena_rush_hardened", BlockPos::new(0, 70, 0), wool_state);
    let mut bridge1 = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 70, 0),
        placed_against: BlockPos::new(-1, 70, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut bridge1);
    // Tick 2 -> Bridge #1 places step 1 at (1, 70, 0)
    tick_n(&pm, &mock, &mut cursor, 2);
    assert_eq!(
        mock.get_block_in("arena_rush_hardened", BlockPos::new(1, 70, 0)),
        wool_state
    );

    // Immediately start Bridge #2 at y=75 -> Bridge #1 must be cancelled before step 2!
    mock.set_block_in("arena_rush_hardened", BlockPos::new(0, 75, 0), wool_state);
    let mut bridge2 = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 75, 0),
        placed_against: BlockPos::new(-1, 75, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut bridge2);
    tick_n(&pm, &mock, &mut cursor, 12);

    assert_eq!(
        mock.get_block_in("arena_rush_hardened", BlockPos::new(2, 70, 0)),
        BlockState::AIR,
        "Bridge #1 must stop immediately when Bridge #2 starts"
    );
    for x in 1..=5 {
        assert_eq!(
            mock.get_block_in("arena_rush_hardened", BlockPos::new(x, 75, 0)),
            wool_state
        );
    }

    // 2. Breaking anchor block stops bridge before any floating mid-air block is placed!
    mock.set_block_in("arena_rush_hardened", BlockPos::new(0, 80, 0), wool_state);
    let mut bridge3 = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 80, 0),
        placed_against: BlockPos::new(-1, 80, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut bridge3);
    // Let step 1 place (1, 80, 0), then break (1, 80, 0) before step 2 fires!
    tick_n(&pm, &mock, &mut cursor, 2);
    assert_eq!(
        mock.get_block_in("arena_rush_hardened", BlockPos::new(1, 80, 0)),
        wool_state
    );
    let wool_before_break = mock.get_player_slot(p1, 36).unwrap().count;
    mock.set_block_in("arena_rush_hardened", BlockPos::new(1, 80, 0), BlockState::AIR);
    tick_n(&pm, &mock, &mut cursor, 12);
    for x in 2..=5 {
        assert_eq!(
            mock.get_block_in("arena_rush_hardened", BlockPos::new(x, 80, 0)),
            BlockState::AIR,
            "floating bridge block ({x}, 80, 0) must NOT materialize after anchor/prev block broken"
        );
    }
    assert_eq!(
        mock.get_player_slot(p1, 36).unwrap().count,
        wool_before_break,
        "no wool may be consumed after bridge aborts due to broken anchor"
    );

    // 2b. Breaking the initial anchor block BEFORE step 1 ticks stops step 1 too!
    mock.set_block_in("arena_rush_hardened", BlockPos::new(0, 82, 0), wool_state);
    let mut bridge3b = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 82, 0),
        placed_against: BlockPos::new(-1, 82, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut bridge3b);
    mock.set_block_in("arena_rush_hardened", BlockPos::new(0, 82, 0), BlockState::AIR);
    tick_n(&pm, &mock, &mut cursor, 12);
    assert_eq!(
        mock.get_block_in("arena_rush_hardened", BlockPos::new(1, 82, 0)),
        BlockState::AIR,
        "step 1 must NOT place a floating block when anchor block is broken before first tick"
    );

    // 3. Player death cancels active bridge immediately
    mock.set_block_in("arena_rush_hardened", BlockPos::new(0, 85, 0), wool_state);
    let mut bridge4 = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 85, 0),
        placed_against: BlockPos::new(-1, 85, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut bridge4);
    tick_n(&pm, &mock, &mut cursor, 2);
    assert_eq!(
        mock.get_block_in("arena_rush_hardened", BlockPos::new(1, 85, 0)),
        wool_state
    );
    // Kill p1 -> active bridge must cancel and NOT continue placing blocks!
    let mut kill_p1 = a05777mc_plugin::PlayerDamageEvent {
        uuid: p1,
        attacker: Some(p2),
        damage: 25.0,
        cause: DamageCause::Melee,
        cancelled: false,
    };
    pm.events().fire(&mut kill_p1);
    tick_n(&pm, &mock, &mut cursor, 12);
    assert_eq!(
        mock.get_block_in("arena_rush_hardened", BlockPos::new(2, 85, 0)),
        BlockState::AIR,
        "active Fast Bridge must cancel immediately when player dies"
    );

    pm.disable_all();
}

#[test]
fn rush_mode_auto_detect_fb_command_placer_feet_replaceable_and_creative() {
    use a05777mc_plugin::{
        BungeeApi, CommandDispatchResult, CommandSender, DefaultPermissionManager,
        PermissionProvider,
    };
    use a05777mc_types::GameMode;

    // Intentionally empty `rush` list: Rush mode must still activate automatically for any `mode = "rush"` arena!
    let cfg = BwAddonsConfig {
        rush: Vec::new(),
        ..BwAddonsConfig::default()
    };
    let TestHarness {
        _tmp: _,
        mut pm,
        mock,
        bw,
    } = setup_stack(cfg);

    let arena_cfg = test_arena(
        "custom_rush_arena",
        BedwarsMode::Custom("rush".into()),
        "arena_custom_rush",
    );
    seed_bed_and_floor(&mock, &arena_cfg);
    bw.register_arena(arena_cfg).unwrap();

    let p1 = add_player(&mock, 91, "RushCmdA", 0.0, 0.0);
    let p2 = add_player(&mock, 92, "RushCmdB", 0.0, 0.0);
    bw.join_arena(p1, "custom_rush_arena").unwrap();
    bw.join_arena(p2, "custom_rush_arena").unwrap();
    mock.clear_recorded();
    bw.force_start("custom_rush_arena").unwrap();

    // 1. Auto-detected `mode = "rush"` arena wraps beds & sends onboarding chat + action bar
    for (_, foot, _) in bw.arena_team_beds("custom_rush_arena") {
        assert_eq!(
            mock.get_block_in("arena_custom_rush", BlockPos::new(foot.x, foot.y + 1, foot.z)),
            BlockState::new(5, 0)
        );
    }
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("/fb")));
    assert!(mock
        .sent_action_bars()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("/fb")));

    // 2. `/fb` command toggles Fast Bridge ON with chat + action bar + sound feedback
    let perms: Arc<dyn PermissionProvider> = Arc::new(DefaultPermissionManager::new());
    let server: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;
    let bungee = BungeeApi::new(Arc::clone(&server));
    mock.clear_recorded();
    let res = pm.commands().dispatch_with_services(
        CommandSender::Player {
            uuid: p1,
            name: "RushCmdA".to_string(),
        },
        "fb on",
        Arc::clone(&server),
        Arc::clone(&perms),
        bungee.clone(),
        Arc::clone(pm.services()),
    );
    assert_eq!(res, CommandDispatchResult::Executed);
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("已开启")));
    assert!(mock
        .sent_action_bars()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("已开启")));
    assert!(mock
        .sounds()
        .iter()
        .any(|s| s.uuid == Some(p1) && s.sound == "random.orb"));

    let p1_team = bw.player_team(p1).unwrap();
    let wool_meta = i16::from(p1_team.wool_meta());
    let wool_state = BlockState::new(35, p1_team.wool_meta());
    mock.clear_inventory(p1);
    mock.set_player_slot(p1, 36, Some(ItemStack::new(35, 64, wool_meta)));

    // 3. Placer's own feet dipping slightly over the edge (y=75.85 over y=75 blocks) + tall grass (31)
    //    in the path must NOT abort the bridge!
    let mut cursor = 0_u64;
    let grass_pos = BlockPos::new(2, 75, 0);
    mock.set_block_in("arena_custom_rush", grass_pos, BlockState::new(31, 1));
    mock.teleport_player(p1, Location::new(1.1, 75.85, 0.5, 0.0, 0.0, false))
        .unwrap();
    mock.set_block_in("arena_custom_rush", BlockPos::new(0, 75, 0), wool_state);
    let mut place_ev = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 75, 0),
        placed_against: BlockPos::new(-1, 75, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut place_ev);
    tick_n(&pm, &mock, &mut cursor, 12);
    for x in 1..=5 {
        assert_eq!(
            mock.get_block_in("arena_custom_rush", BlockPos::new(x, 75, 0)),
            wool_state,
            "Fast Bridge must extend cleanly past placer's own edge-dipping feet & tall grass at x={x}"
        );
    }

    // 4. Creative mode extends all 5 blocks without deleting a single wool stack
    mock.set_gamemode(p1, GameMode::Creative).unwrap();
    mock.clear_inventory(p1);
    mock.set_player_slot(p1, 36, Some(ItemStack::new(35, 1, wool_meta)));
    mock.teleport_player(p1, Location::new(-2.0, 82.0, 0.5, 0.0, 0.0, true))
        .unwrap();
    mock.set_block_in("arena_custom_rush", BlockPos::new(0, 81, 0), wool_state);
    let mut creative_ev = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 81, 0),
        placed_against: BlockPos::new(-1, 81, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut creative_ev);
    tick_n(&pm, &mock, &mut cursor, 12);
    for x in 1..=5 {
        assert_eq!(
            mock.get_block_in("arena_custom_rush", BlockPos::new(x, 81, 0)),
            wool_state
        );
    }
    assert_eq!(
        mock.get_player_slot(p1, 36).unwrap().count,
        1,
        "Creative mode Fast Bridge must not delete the player's wool"
    );

    // 5. Out-of-blocks sends ActionBar notice cleanly
    mock.set_gamemode(p1, GameMode::Survival).unwrap();
    mock.clear_inventory(p1);
    mock.clear_recorded();
    mock.set_block_in("arena_custom_rush", BlockPos::new(0, 86, 0), wool_state);
    let mut empty_ev = BlockPlaceEvent {
        uuid: p1,
        pos: BlockPos::new(0, 86, 0),
        placed_against: BlockPos::new(-1, 86, 0),
        new_state: wool_state,
        cancelled: false,
    };
    pm.events().fire(&mut empty_ev);
    tick_n(&pm, &mock, &mut cursor, 4);
    assert_eq!(
        mock.get_block_in("arena_custom_rush", BlockPos::new(1, 86, 0)),
        BlockState::AIR
    );
    assert!(mock
        .sent_action_bars()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("已耗尽")));

    // 6. Rollback restores replaced tall grass back to tall grass (31:1) and air bridge blocks to AIR!
    bw.force_stop("custom_rush_arena").unwrap();
    assert_eq!(
        mock.get_block_in("arena_custom_rush", grass_pos),
        BlockState::new(31, 1),
        "rollback must restore original replaceable tall grass"
    );
    assert_eq!(
        mock.get_block_in("arena_custom_rush", BlockPos::new(3, 75, 0)),
        BlockState::AIR
    );

    pm.disable_all();
}

#[test]
fn english_mode_rush_fast_bridge_and_quick_deposit_have_zero_cjk() {
    use a05777mc_plugin::{
        BungeeApi, CommandDispatchResult, CommandSender, DefaultPermissionManager,
        PermissionProvider,
    };
    use a05777mc_types::ServerLanguage;

    fn has_cjk(s: &str) -> bool {
        s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
    }

    let tmp = tempfile::tempdir().unwrap();
    let mock = Arc::new(MockServerHandle::with_language(ServerLanguage::En));
    let server: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;
    let mut pm = PluginManager::new();
    mock.attach_event_bus(Arc::clone(pm.events()));

    pm.register_static(Box::new(BwAddonsPlugin::with_config(BwAddonsConfig::default())))
        .unwrap();
    pm.register_static(Box::new(BedwarsPlugin::with_config_root(tmp.path())))
        .unwrap();
    pm.enable_all(&tmp.path().join("plugins_data"), Arc::clone(&server))
        .unwrap();
    let bw = pm.services().get::<Arc<dyn BedwarsApi>>().unwrap();

    let arena_cfg = test_arena(
        "rush_en_arena",
        BedwarsMode::Custom("rush".into()),
        "arena_rush_en",
    );
    seed_bed_and_floor(&mock, &arena_cfg);
    bw.register_arena(arena_cfg).unwrap();

    let p1 = add_player(&mock, 101, "RushEnA", 0.0, 0.0);
    let p2 = add_player(&mock, 102, "RushEnB", 0.0, 0.0);
    bw.join_arena(p1, "rush_en_arena").unwrap();
    bw.join_arena(p2, "rush_en_arena").unwrap();
    mock.clear_recorded();
    bw.force_start("rush_en_arena").unwrap();

    // 1. Rush start announcement & action bar in English
    let start_msgs: Vec<String> = mock
        .sent_messages()
        .into_iter()
        .filter(|(u, _)| *u == p1)
        .map(|(_, m)| m.to_plain_text())
        .collect();
    assert!(
        start_msgs
            .iter()
            .any(|m| m.contains("[Rush Mode]") && m.contains("Fast Bridge")),
        "start_msgs: {start_msgs:?}"
    );
    assert!(start_msgs.iter().all(|m| !has_cjk(m)));
    assert!(mock
        .sent_action_bars()
        .iter()
        .filter(|(u, _)| *u == p1)
        .all(|(_, m)| !has_cjk(&m.to_plain_text())));

    // 2. `/fb on` & `/fb status` in English
    let perms: Arc<dyn PermissionProvider> = Arc::new(DefaultPermissionManager::new());
    let bungee = BungeeApi::new(Arc::clone(&server));
    mock.clear_recorded();
    assert_eq!(
        pm.commands().dispatch_with_services(
            CommandSender::Player {
                uuid: p1,
                name: "RushEnA".to_string(),
            },
            "fb on",
            Arc::clone(&server),
            Arc::clone(&perms),
            bungee.clone(),
            Arc::clone(pm.services()),
        ),
        CommandDispatchResult::Executed
    );
    assert!(mock
        .sent_messages()
        .iter()
        .any(|(u, m)| *u == p1 && m.to_plain_text().contains("Fast Bridge: ENABLED")));
    assert!(mock
        .sent_messages()
        .iter()
        .all(|(_, m)| !has_cjk(&m.to_plain_text())));

    // 3. Quick Deposit into Ender Chest in English
    let p1_loc = mock.get_player(p1).unwrap().location;
    let echest_pos = BlockPos::new(p1_loc.x.floor() as i32 + 1, p1_loc.y.floor() as i32, p1_loc.z.floor() as i32);
    mock.set_block_in("arena_rush_en", echest_pos, BlockState::new(130, 0));
    mock.clear_inventory(p1);
    mock.set_player_slot(p1, 36, Some(ItemStack::new(265, 16, 0)));
    mock.clear_recorded();

    let mut interact = PlayerInteractEvent {
        uuid: p1,
        is_right_click: false,
        clicked_block: Some(echest_pos),
        face: Some(Direction::Up),
        item: Some(ItemStack::new(265, 16, 0)),
        cancelled: false,
    };
    pm.events().fire(&mut interact);
    assert!(interact.is_cancelled());
    let dep_msgs: Vec<String> = mock
        .sent_messages()
        .into_iter()
        .filter(|(u, _)| *u == p1)
        .map(|(_, m)| m.to_plain_text())
        .collect();
    assert!(
        dep_msgs
            .iter()
            .any(|m| m.contains("Deposited 16 Iron into Ender Chest.")),
        "dep_msgs: {dep_msgs:?}"
    );
    assert!(dep_msgs.iter().all(|m| !has_cjk(m)));

    pm.disable_all();
}
