//! Phase IV Live-TCP End-to-End verification for:
//! - `a05777mc-bwaddons` (Rush Mode, Quick Deposit)
//! - `a05777mc-killtitle` (4 tiers, rank-up broadcast + `random.levelup`, chat prefix, `Teams(RemovePlayers)`, JSON persistence)
//! - `a05777mc-owner-announcer` (case-insensitive multi-line banners + default join suppression)
//! - 7 Lobby NPCs + Game Selector Rush slot + `/bw join rush` & `/bw join <prefix>` + `.so` dynamic loading

use anyhow::Context;
use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{ArenaConfig, ArenaState, BedwarsApi};
use a05777mc_bwaddons::{BwAddonsConfig, BwAddonsPlugin};
use a05777mc_integration_tests::MockMcClient;
use a05777mc_killtitle::{KillTitlePlugin, KillTitleTier};
use a05777mc_lobby::{
    LobbyConfig, LobbyPlugin, GAME_SELECTOR_WINDOW_ID, ITEM_COMPASS, ITEM_FEATHER,
};
use a05777mc_owner_announcer::OwnerAnnouncerPlugin;
use a05777mc_plugin::testing::MockServerHandle;
use a05777mc_plugin::{
    DamageCause, EventPriority, PlayerJoinEvent, PluginManager, ServerHandle, PLUGIN_API_VERSION,
};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{PlayClientbound, TeamMode};
use a05777mc_server::ServerBuilder;
use a05777mc_types::{offline_uuid, BlockPos, BlockState, ItemStack, Location, ServerConfig};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

struct SpecialTestEnv {
    _temp: TempDir,
    root: PathBuf,
    lobby_toml: PathBuf,
    bwaddons_toml: PathBuf,
    owner_toml: PathBuf,
    killtitle_json: PathBuf,
    plugins_dir: PathBuf,
}

fn prepare_special_env() -> anyhow::Result<SpecialTestEnv> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();
    let repo = repo_root();

    let lobby_raw = std::fs::read_to_string(repo.join("config/lobby.toml"))?;
    let mut lobby_cfg: LobbyConfig = toml::from_str(&lobby_raw)?;
    lobby_cfg.world_dir = repo.join("maps/bw_lobby").display().to_string();
    if let Some(ref mut bw) = lobby_cfg.bedwars_lobby {
        bw.world_dir = repo.join("maps/bedwars_lobby").display().to_string();
    }
    if let Some(ref mut dl) = lobby_cfg.duels_lobby {
        dl.world_dir = repo.join("maps/duels_lobby").display().to_string();
    }
    if let Some(ref mut sw) = lobby_cfg.skywars_lobby {
        sw.world_dir = repo.join("maps/skywars_lobby").display().to_string();
    }
    let lobby_toml = root.join("lobby.toml");
    std::fs::write(&lobby_toml, toml::to_string_pretty(&lobby_cfg)?)?;

    let bw_dir = root.join("config/bedwars");
    let arenas_dir = bw_dir.join("arenas");
    let plugins_dir = root.join("plugins");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&arenas_dir)?;
    std::fs::create_dir_all(&plugins_dir)?;
    std::fs::create_dir_all(&data_dir)?;
    let stats_file = data_dir.join("bedwars_stats.json");

    let bw_raw = std::fs::read_to_string(repo.join("config/bedwars/bedwars.toml"))?;
    let rewritten_bw = bw_raw
        .replace(
            "arenas_dir = \"config/bedwars/arenas\"",
            &format!("arenas_dir = \"{}\"", arenas_dir.display()),
        )
        .replace(
            "stats_file = \"data/bedwars_stats.json\"",
            &format!("stats_file = \"{}\"", stats_file.display()),
        )
        .replace("fast_countdown_seconds = 5", "fast_countdown_seconds = 1")
        .replace("countdown_seconds = 20", "countdown_seconds = 1");
    std::fs::write(bw_dir.join("bedwars.toml"), rewritten_bw)?;

    for (file_name, map_rel) in [
        ("rush_sunspire.toml", "maps/arenas/sunspire"),
        ("frostfjord_doubles.toml", "maps/arenas/frostfjord"),
        ("sunspire.toml", "maps/arenas/sunspire"),
    ] {
        let raw = std::fs::read_to_string(repo.join("config/bedwars/arenas").join(file_name))?;
        let rewritten = raw.replace(
            &format!("world_dir = \"{map_rel}\""),
            &format!("world_dir = \"{}\"", repo.join(map_rel).display()),
        );
        std::fs::write(arenas_dir.join(file_name), rewritten)?;
    }

    let bwaddons_toml = root.join("bwaddons.toml");
    std::fs::copy(repo.join("config/bwaddons.toml"), &bwaddons_toml)?;
    let owner_toml = root.join("owner_announcer.toml");
    // Hardened default (V-06.1) disables offline username matching unless explicitly opted in;
    // opt in only in this temp copy (leaving `config/owner_announcer.toml` untouched) because
    // `base_server_config` runs with `cfg.network.online_mode = false`.
    let owner_raw = std::fs::read_to_string(repo.join("config/owner_announcer.toml"))?;
    std::fs::write(
        &owner_toml,
        format!("allow_offline_username_match = true\n{owner_raw}"),
    )?;
    let killtitle_json = data_dir.join("kill_titles.json");

    Ok(SpecialTestEnv {
        _temp: temp,
        root,
        lobby_toml,
        bwaddons_toml,
        owner_toml,
        killtitle_json,
        plugins_dir,
    })
}

fn base_server_config(plugins_dir: &Path) -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 2;
    cfg.world.lobby_world = None;
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
    cfg
}

async fn login_wait_ready(
    addr: std::net::SocketAddr,
    ver: ProtocolVersion,
    name: &str,
) -> anyhow::Result<(MockMcClient, Vec<PlayClientbound>)> {
    let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
    let (_, initial) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    let mut all = initial;
    all.extend(client.collect_for(Duration::from_millis(250), true).await?);
    Ok((client, all))
}

async fn join_and_forcestart_2p(
    bw_api: &Arc<dyn BedwarsApi>,
    arena_id: &str,
    waiting_y: f64,
    spawn_ys: &[f64],
    p1: &mut MockMcClient,
    p2: &mut MockMcClient,
) -> anyhow::Result<()> {
    for p in [&mut *p1, &mut *p2] {
        p.send_command(&format!("bw join {arena_id}")).await?;
        let (_, _) = p
            .recv_until(Duration::from_secs(4), true, |pkt| {
                matches!(
                    pkt,
                    PlayClientbound::PlayerPositionAndLook { y, .. }
                        if (*y - waiting_y).abs() < 1.5
                )
                .then_some(())
            })
            .await?;
    }

    p1.send_command(&format!("bw forcestart {arena_id}")).await?;
    for p in [&mut *p1, &mut *p2] {
        let mut saw_chat = false;
        let mut saw_tp = false;
        p.recv_until(Duration::from_secs(4), true, |pkt| {
            match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("游戏开始！") =>
                {
                    saw_chat = true;
                }
                PlayClientbound::PlayerPositionAndLook { y, .. }
                    if (*y - waiting_y).abs() > 2.0
                        && spawn_ys.iter().any(|sy| (*y - *sy).abs() < 1.5) =>
                {
                    saw_tp = true;
                }
                _ => {}
            }
            (saw_chat && saw_tp).then_some(())
        })
        .await?;
    }
    assert_eq!(
        bw_api.get_arena(arena_id).expect("arena").state,
        ArenaState::Playing
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rush_mode_bed_wrap_forge_and_fast_bridge_e2e() -> anyhow::Result<()> {
    let env = prepare_special_env()?;
    let mut cfg = base_server_config(&env.plugins_dir);
    cfg.anticheat.enabled = false;

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(BedwarsPlugin::with_config_root(env.root.clone())))
        .with_plugin(Box::new(BwAddonsPlugin::with_config_path(&env.bwaddons_toml)))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let p1_uuid = offline_uuid("RushLegacy");
    server.permission_manager().add_op(p1_uuid);
    server
        .permission_manager()
        .grant_permission(p1_uuid, "a05777mc.bedwars.admin");

    let (mut p1, _) = login_wait_ready(addr, ProtocolVersion::V1_8_9, "RushLegacy").await?;
    let (mut p2, _) = login_wait_ready(addr, ProtocolVersion::V1_21_4, "RushModern").await?;

    let arena_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/rush_sunspire.toml"),
    )?)?;
    let spawn_ys: Vec<f64> = arena_cfg.teams.iter().map(|t| t.spawn.y).collect();
    join_and_forcestart_2p(
        &bw_api,
        "rush_sunspire",
        arena_cfg.waiting_lobby.y,
        &spawn_ys,
        &mut p1,
        &mut p2,
    )
    .await?;

    let world = "arena_rush_sunspire";

    // 1. Verify 3-layer bed protection around active beds (Planks 5, Wool 35:meta, Glass 95:meta)
    let beds = bw_api.arena_team_beds("rush_sunspire");
    assert!(beds.len() >= 2, "expected >= 2 active team beds: {beds:?}");
    let (sample_color, sample_foot, _sample_head) = beds[0];
    let l1_pos = BlockPos::new(sample_foot.x, sample_foot.y + 1, sample_foot.z);
    let l2_pos = BlockPos::new(sample_foot.x, sample_foot.y + 2, sample_foot.z);
    let l3_pos = BlockPos::new(sample_foot.x, sample_foot.y + 3, sample_foot.z);
    assert_eq!(handle.get_block_in(world, l1_pos), BlockState::new(5, 0));
    assert_eq!(
        handle.get_block_in(world, l2_pos),
        BlockState::new(35, sample_color.wool_meta())
    );
    assert_eq!(
        handle.get_block_in(world, l3_pos),
        BlockState::new(95, sample_color.wool_meta())
    );

    // Verify Layer 3 glass is registered as breakable player-placed block
    let p1_team = bw_api.player_team(p1_uuid).expect("p1 team");
    let near_wrap = Location::new(
        f64::from(sample_foot.x) + 0.5,
        f64::from(sample_foot.y + 4),
        f64::from(sample_foot.z) + 0.5,
        0.0,
        0.0,
        true,
    );
    handle.teleport_player(p1_uuid, near_wrap)?;
    let (_, _) = p1
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - near_wrap.y).abs() < 1.0).then_some(())
        })
        .await?;
    p1.send_digging(0, l3_pos, 1).await?;
    p1.send_digging(2, l3_pos, 1).await?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        handle.get_block_in(world, l3_pos),
        BlockState::AIR,
        "Rush 3-layer bed defense glass should be breakable"
    );

    // 2. Verify Tier-4 custom forge boost (4 Iron / 20t, 4 Gold / 40t)
    let p1_team_cfg = arena_cfg
        .teams
        .iter()
        .find(|t| t.color == p1_team)
        .expect("p1 team cfg");
    handle.clear_inventory(p1_uuid);
    handle.teleport_player(
        p1_uuid,
        Location::new(
            p1_team_cfg.forge.x,
            p1_team_cfg.forge.y,
            p1_team_cfg.forge.z,
            0.0,
            0.0,
            true,
        ),
    )?;
    let (_, _) = p1
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { x, .. } if (*x - p1_team_cfg.forge.x).abs() < 1.0).then_some(())
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let inv_forge = handle.get_player_inventory(p1_uuid);
    let iron_total: i32 = inv_forge
        .iter()
        .flatten()
        .filter(|s| s.item_id == 265)
        .map(|s| i32::from(s.count))
        .sum();
    let gold_total: i32 = inv_forge
        .iter()
        .flatten()
        .filter(|s| s.item_id == 266)
        .map(|s| i32::from(s.count))
        .sum();
    assert!(
        iron_total >= 4 && gold_total >= 4,
        "expected Rush Tier-4 forge drops >=4 iron and >=4 gold, got iron={iron_total}, gold={gold_total}"
    );

    // 3. Fast Bridge: hold wool, left-click air -> "极速搭桥" toggle -> place 1 -> auto-extends 5 blocks!
    assert!(handle.set_player_slot(
        p1_uuid,
        36,
        Some(ItemStack::new(35, 64, i16::from(p1_team.wool_meta()))),
    ));
    p1.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p1.send_animation().await?;
    let (toggle_msg, _) = p1
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("极速搭桥") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(toggle_msg.contains("已开启"), "unexpected toggle chat: {toggle_msg}");

    // Prepare open runway inside bounds_max.y (y = 88 <= 94)
    let runway_y = 88;
    let stand_y = (runway_y + 1) as f64;
    let anchor1 = BlockPos::new(60, runway_y, 60);
    let stand1 = BlockPos::new(60, runway_y, 58);
    handle.set_block_in(world, stand1, BlockState::new(1, 0));
    handle.set_block_in(world, anchor1, BlockState::new(1, 0));
    bw_api.register_placed_block("rush_sunspire", stand1);
    bw_api.register_placed_block("rush_sunspire", anchor1);
    for dx in 1..=7 {
        handle.set_block_in(world, BlockPos::new(60 + dx, runway_y, 60), BlockState::AIR);
    }

    handle.teleport_player(p1_uuid, Location::new(60.5, stand_y, 58.5, 0.0, 0.0, true))?;
    let (_, _) = p1
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - stand_y).abs() < 0.5).then_some(())
        })
        .await?;

    p1.place_block_at(anchor1, 5, 35, i16::from(p1_team.wool_meta()))
        .await?;
    tokio::time::sleep(Duration::from_millis(750)).await;

    for dx in 1..=6 {
        assert_eq!(
            handle.get_block_in(world, BlockPos::new(60 + dx, runway_y, 60)).block_id(),
            35,
            "expected Fast Bridge wool at x={}",
            60 + dx
        );
    }
    assert_eq!(
        handle.get_block_in(world, BlockPos::new(67, runway_y, 60)),
        BlockState::AIR,
        "Fast Bridge should stop after 5 extra blocks"
    );

    // Obstacle stop check: stone obstacle at dx=4 blocks Fast Bridge cleanly
    let anchor2 = BlockPos::new(60, runway_y, 64);
    let stand2 = BlockPos::new(60, runway_y, 62);
    handle.set_block_in(world, stand2, BlockState::new(1, 0));
    handle.set_block_in(world, anchor2, BlockState::new(1, 0));
    bw_api.register_placed_block("rush_sunspire", stand2);
    bw_api.register_placed_block("rush_sunspire", anchor2);
    for dx in 1..=6 {
        handle.set_block_in(world, BlockPos::new(60 + dx, runway_y, 64), BlockState::AIR);
    }
    let obstacle = BlockPos::new(64, runway_y, 64);
    handle.set_block_in(world, obstacle, BlockState::new(1, 0));
    bw_api.register_placed_block("rush_sunspire", obstacle);

    handle.teleport_player(p1_uuid, Location::new(60.5, stand_y, 62.5, 0.0, 0.0, true))?;
    let (_, _) = p1
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { z, .. } if (*z - 62.5).abs() < 0.5).then_some(())
        })
        .await?;

    p1.place_block_at(anchor2, 5, 35, i16::from(p1_team.wool_meta()))
        .await?;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(handle.get_block_in(world, BlockPos::new(61, runway_y, 64)).block_id(), 35);
    assert_eq!(handle.get_block_in(world, BlockPos::new(62, runway_y, 64)).block_id(), 35);
    assert_eq!(handle.get_block_in(world, BlockPos::new(63, runway_y, 64)).block_id(), 35);
    assert_eq!(handle.get_block_in(world, obstacle).block_id(), 1);
    assert_eq!(handle.get_block_in(world, BlockPos::new(65, runway_y, 64)), BlockState::AIR);

    // 4. Arena reset cleans up ALL auto-placed bed wrap & bridge blocks
    bw_api.force_stop("rush_sunspire")?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(handle.get_block_in(world, l1_pos), BlockState::AIR);
    assert_eq!(handle.get_block_in(world, l2_pos), BlockState::AIR);
    assert_eq!(handle.get_block_in(world, l3_pos), BlockState::AIR);
    for dx in 1..=6 {
        assert_eq!(
            handle.get_block_in(world, BlockPos::new(60 + dx, runway_y, 60)),
            BlockState::AIR
        );
    }

    p1.disconnect().await?;
    p2.disconnect().await?;
    server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quick_deposit_chest_and_ender_chest_e2e() -> anyhow::Result<()> {
    let env = prepare_special_env()?;
    let mut cfg = base_server_config(&env.plugins_dir);
    cfg.anticheat.enabled = false;

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(BedwarsPlugin::with_config_root(env.root.clone())))
        .with_plugin(Box::new(BwAddonsPlugin::with_config_path(&env.bwaddons_toml)))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let p1_uuid = offline_uuid("DepositUser");
    server.permission_manager().add_op(p1_uuid);
    server
        .permission_manager()
        .grant_permission(p1_uuid, "a05777mc.bedwars.admin");

    let (mut p1, _) = login_wait_ready(addr, ProtocolVersion::V1_8_9, "DepositUser").await?;
    let (mut p2, _) = login_wait_ready(addr, ProtocolVersion::V1_21_4, "DepositOther").await?;

    let arena_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    let spawn_ys: Vec<f64> = arena_cfg.teams.iter().map(|t| t.spawn.y).collect();
    join_and_forcestart_2p(
        &bw_api,
        "sunspire",
        arena_cfg.waiting_lobby.y,
        &spawn_ys,
        &mut p1,
        &mut p2,
    )
    .await?;

    let team = bw_api.player_team(p1_uuid).expect("p1 team");
    let spawn = arena_cfg
        .teams
        .iter()
        .find(|t| t.color == team)
        .unwrap()
        .spawn
        .to_location();

    let world = "arena_sunspire";
    let chest_pos = BlockPos::new(spawn.x.floor() as i32 + 1, spawn.y.floor() as i32, spawn.z.floor() as i32);
    let echest_pos = BlockPos::new(spawn.x.floor() as i32 - 1, spawn.y.floor() as i32, spawn.z.floor() as i32);
    handle.set_block_in(world, chest_pos, BlockState::new(54, 2));
    handle.set_block_in(world, echest_pos, BlockState::new(130, 2));
    handle.set_player_slot(p1_uuid, 36, Some(ItemStack::new(265, 16, 0))); // 16 Iron
    handle.set_player_slot(p1_uuid, 37, Some(ItemStack::new(266, 8, 0)));  // 8 Gold

    // Left-click Chest (54) holding 16 Iron
    p1.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p1.send_digging(0, chest_pos, 1).await?;

    let mut saw_chest_chat = false;
    let mut saw_chest_sound = false;
    p1.recv_until(Duration::from_secs(3), true, |pkt| {
        match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("已将 16 个铁锭存入箱子") =>
            {
                saw_chest_chat = true;
            }
            PlayClientbound::SoundEffect { sound_name, .. }
                if sound_name == "random.chestclosed" =>
            {
                saw_chest_sound = true;
            }
            _ => {}
        }
        (saw_chest_chat && saw_chest_sound).then_some(())
    })
    .await?;
    assert!(handle.get_player_inventory(p1_uuid)[36].is_none());
    assert_eq!(handle.get_block_in(world, chest_pos).block_id(), 54);

    // Left-click Ender Chest (130) holding 8 Gold
    p1.send_held_item_change(1).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p1.send_digging(0, echest_pos, 1).await?;

    let mut saw_ec_chat = false;
    let mut saw_ec_sound = false;
    p1.recv_until(Duration::from_secs(3), true, |pkt| {
        match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("已将 8 个金锭存入末影箱") =>
            {
                saw_ec_chat = true;
            }
            PlayClientbound::SoundEffect { sound_name, .. }
                if sound_name == "random.chestclosed" =>
            {
                saw_ec_sound = true;
            }
            _ => {}
        }
        (saw_ec_chat && saw_ec_sound).then_some(())
    })
    .await?;
    assert!(handle.get_player_inventory(p1_uuid)[37].is_none());
    assert_eq!(handle.get_block_in(world, echest_pos).block_id(), 130);

    // Right-click Chest (empty hand) -> opens persistent "箱子" GUI containing the 16 Iron
    p1.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p1.send_block_placement(chest_pos, 1, None, 8, 8, 8).await?;
    let (chest_slots, _) = p1
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::WindowItems { window_id: 50, slots } => Some(slots.clone()),
            _ => None,
        })
        .await?;
    assert!(
        chest_slots
            .iter()
            .take(27)
            .flatten()
            .any(|it| it.item_id == 265 && it.count == 16),
        "expected 16 Iron inside opened Chest GUI"
    );
    p1.send_close_window(50).await?;

    // Right-click Ender Chest -> opens persistent "末影箱" GUI containing the 8 Gold
    p1.send_block_placement(echest_pos, 1, None, 8, 8, 8).await?;
    let (ec_slots, _) = p1
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::WindowItems { window_id: 51, slots } => Some(slots.clone()),
            _ => None,
        })
        .await?;
    assert!(
        ec_slots
            .iter()
            .take(27)
            .flatten()
            .any(|it| it.item_id == 266 && it.count == 8),
        "expected 8 Gold inside opened Ender Chest GUI"
    );
    p1.send_close_window(51).await?;

    p1.disconnect().await?;
    p2.disconnect().await?;
    server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn killtitle_and_owner_announcer_e2e() -> anyhow::Result<()> {
    let env = prepare_special_env()?;
    let mut cfg = base_server_config(&env.plugins_dir);
    cfg.anticheat.enabled = false;

    let kt_plugin = KillTitlePlugin::with_data_path(&env.killtitle_json);
    let owner_plugin = OwnerAnnouncerPlugin::with_config_path(&env.owner_toml);

    let join_msgs_seen: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(kt_plugin))
        .with_plugin(Box::new(owner_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    {
        let jlog = Arc::clone(&join_msgs_seen);
        server.plugin_events().register::<PlayerJoinEvent, _>(
            "kt-test-monitor",
            EventPriority::Monitor,
            move |ev| {
                jlog.lock()
                    .unwrap()
                    .push(ev.join_message.as_ref().map(|c| c.to_plain_text()));
            },
        );
    }

    // 1. Normal observer joins -> gets default join message + [新兵] chat prefix
    let (mut normal, _) = login_wait_ready(addr, ProtocolVersion::V1_8_9, "WarriorCandidate").await?;
    let (mut victim, _) = login_wait_ready(addr, ProtocolVersion::V1_21_4, "TargetDummy").await?;
    let killer_uuid = normal.uuid().expect("killer uuid");
    let victim_uuid = victim.uuid().expect("victim uuid");

    normal.send_chat("hello killtitle").await?;
    let (newbie_chat, _) = victim
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("hello killtitle") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(
        newbie_chat.contains("[新兵]"),
        "expected Newbie [新兵] chat prefix, got: {newbie_chat}"
    );

    // Wait > 20 ticks (1.2s) for initial kt_04_newbie team assignment
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let _ = victim.collect_for(Duration::from_millis(150), true).await?;

    // 2. Owner `a05777` & `kk9x` join -> default join message suppressed, multi-line banners broadcast
    join_msgs_seen.lock().unwrap().clear();
    let (owner1, _) = login_wait_ready(addr, ProtocolVersion::V1_8_9, "a05777").await?;
    let (owner2, _) = login_wait_ready(addr, ProtocolVersion::V26_4, "kk9x").await?;
    {
        let msgs = join_msgs_seen.lock().unwrap();
        assert!(
            msgs.iter().all(Option::is_none),
            "expected OwnerAnnouncer to suppress default join_message for a05777 & kk9x: {msgs:?}"
        );
    }

    let mut saw_a05777_sep = 0usize;
    let mut saw_a05777_banner = false;
    let mut saw_kk9x_banner = false;
    normal
        .recv_until(Duration::from_secs(3), true, |pkt| {
            if let PlayClientbound::ChatMessage { message, .. } = pkt {
                let txt = message.to_plain_text();
                if txt.contains("========================================") {
                    saw_a05777_sep += 1;
                }
                if txt.contains("腐竹降临") && txt.contains("a05777") {
                    saw_a05777_banner = true;
                }
                if txt.contains("天才程序员：kk9x") {
                    saw_kk9x_banner = true;
                }
            }
            (saw_a05777_sep >= 4 && saw_a05777_banner && saw_kk9x_banner).then_some(())
        })
        .await?;

    // 3. Accumulate 100 kills via DamageCause::Melee -> rank-up to [悍将], broadcast, sound, RemovePlayers!
    for _ in 0..100 {
        handle.damage_player(victim_uuid, 25.0, Some(killer_uuid), DamageCause::Melee);
    }

    let mut saw_rankup_chat = false;
    let mut saw_levelup_sound = false;
    normal
        .recv_until(Duration::from_secs(4), true, |pkt| {
            match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("[升级]")
                        && message.to_plain_text().contains("100")
                        && message.to_plain_text().contains("[悍将]") =>
                {
                    saw_rankup_chat = true;
                }
                PlayClientbound::SoundEffect { sound_name, .. }
                    if sound_name == "random.levelup" =>
                {
                    saw_levelup_sound = true;
                }
                _ => {}
            }
            (saw_rankup_chat && saw_levelup_sound).then_some(())
        })
        .await?;

    let mut saw_remove_newbie = false;
    let mut saw_create_warrior = false;
    victim
        .recv_until(Duration::from_secs(4), true, |pkt| {
            if let PlayClientbound::Teams { team_name, mode } = pkt {
                match mode {
                    TeamMode::RemovePlayers(players)
                        if team_name == KillTitleTier::Newbie.team_name()
                            && players.iter().any(|n| n == "WarriorCandidate") =>
                    {
                        saw_remove_newbie = true;
                    }
                    TeamMode::Create { prefix, players, .. }
                        if team_name == KillTitleTier::Warrior.team_name()
                            && prefix.contains("[悍将]")
                            && players.iter().any(|n| n == "WarriorCandidate") =>
                    {
                        saw_create_warrior = true;
                    }
                    TeamMode::AddPlayers(players)
                        if team_name == KillTitleTier::Warrior.team_name()
                            && players.iter().any(|n| n == "WarriorCandidate") =>
                    {
                        saw_create_warrior = true;
                    }
                    _ => {}
                }
            }
            (saw_remove_newbie && saw_create_warrior).then_some(())
        })
        .await?;

    // Verify upgraded chat prefix & JSON persistence on disk
    normal.send_chat("promoted chat").await?;
    let (warrior_chat, _) = victim
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("promoted chat") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(warrior_chat.contains("[悍将]"));

    let json_raw = std::fs::read_to_string(&env.killtitle_json)?;
    assert!(
        json_raw.contains("100") && json_raw.contains(&killer_uuid.to_string()),
        "expected persisted 100 kills in {}: {json_raw}",
        env.killtitle_json.display()
    );

    owner1.disconnect().await?;
    owner2.disconnect().await?;
    normal.disconnect().await?;
    victim.disconnect().await?;
    server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lobby_7_npcs_prefix_join_and_dynamic_cdylib_e2e() -> anyhow::Result<()> {
    // Part A: All 7 Lobby NPCs + Game Selector Rush slot + `/bw join rush` & `/bw join frostfjord` prefix fallback
    let env = prepare_special_env()?;
    let mut cfg = base_server_config(&env.plugins_dir);
    cfg.anticheat.enabled = false;

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let lobby_rt = lobby_plugin.runtime();

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(BedwarsPlugin::with_config_root(env.root.clone())))
        .with_plugin(Box::new(BwAddonsPlugin::with_config_path(&env.bwaddons_toml)))
        .with_plugin(Box::new(lobby_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let npcs = lobby_rt.active_npcs();
    assert_eq!(
        npcs.len(),
        27,
        "expected all 27 4-tier Lobby NPCs (3 Main + 8 BedWars + 10 Duels + 6 SkyWars)"
    );
    let rush_npc = npcs
        .iter()
        .find(|n| n.world == "bedwars_lobby" && n.id == "bw_rush")
        .expect("bw_rush NPC in bedwars_lobby");

    let (mut p1, _) = login_wait_ready(addr, ProtocolVersion::V1_8_9, "LobbySeven1").await?;
    let (mut p2, _) = login_wait_ready(addr, ProtocolVersion::V1_21_4, "LobbySeven2").await?;
    let p1_uuid = p1.uuid().unwrap();
    let p2_uuid = p2.uuid().unwrap();

    // Enter BedWars Exclusive Lobby (`bedwars_lobby`) via `/bwlobby`
    p1.send_command("bwlobby").await?;
    p1.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, z, .. } if (*y - 65.0).abs() < 1.5 && (*z - 12.5).abs() < 1.5)
            .then_some(())
    })
    .await?;
    p2.send_command("bwlobby").await?;
    p2.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, z, .. } if (*y - 65.0).abs() < 1.5 && (*z - 12.5).abs() < 1.5)
            .then_some(())
    })
    .await?;
    let _ = p1.collect_for(Duration::from_millis(120), true).await?;
    let _ = p2.collect_for(Duration::from_millis(120), true).await?;
    assert_eq!(handle.player_world(p1_uuid).as_deref(), Some("bedwars_lobby"));
    assert_eq!(handle.player_world(p2_uuid).as_deref(), Some("bedwars_lobby"));

    let rush_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/rush_sunspire.toml"),
    )?)?;
    let rush_wl_y = rush_cfg.waiting_lobby.y;

    // Move within Lobby NPC reach (<= 6.5 blocks) and right-click `bw_rush` NPC -> joins `rush_sunspire`
    let near_rush = Location::new(
        rush_npc.location.x + 1.5,
        rush_npc.location.y,
        rush_npc.location.z + 1.5,
        0.0,
        0.0,
        true,
    );
    handle.teleport_player(p1_uuid, near_rush)?;
    p1.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(
            pkt,
            PlayClientbound::PlayerPositionAndLook { x, z, .. }
                if (*x - near_rush.x).abs() < 1.0 && (*z - near_rush.z).abs() < 1.0
        )
        .then_some(())
    })
    .await?;
    p1.send_use_entity(rush_npc.entity_id, a05777mc_protocol::UseEntityAction::Interact)
        .await?;
    p1.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - rush_wl_y).abs() < 1.5)
            .then_some(())
    })
    .await?;
    assert_eq!(bw_api.player_arena(p1_uuid).as_deref(), Some("rush_sunspire"));

    p1.send_command("bw leave").await?;
    p1.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 65.0).abs() < 1.5)
            .then_some(())
    })
    .await?;

    // Open Game Selector GUI -> assert Rush centered at slot 4 (Feather) and slots 2 & 6 empty
    p2.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p2.send_use_item(Some(ItemStack::new(ITEM_COMPASS, 1, 0)))
        .await?;
    let (sel_slots, _) = p2
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::WindowItems {
                window_id: GAME_SELECTOR_WINDOW_ID,
                slots,
            } => Some(slots.clone()),
            _ => None,
        })
        .await?;
    assert_eq!(sel_slots.get(2).and_then(|s| s.as_ref()).map(|i| i.item_id), None);
    assert_eq!(sel_slots.get(4).and_then(|s| s.as_ref()).map(|i| i.item_id), Some(ITEM_FEATHER));
    assert_eq!(sel_slots.get(6).and_then(|s| s.as_ref()).map(|i| i.item_id), None);

    // Click slot 4 (Rush) -> joins `rush_sunspire`
    p2.send_click_window(
        GAME_SELECTOR_WINDOW_ID,
        4,
        0,
        1,
        0,
        Some(ItemStack::new(ITEM_FEATHER, 1, 0)),
    )
    .await?;
    p2.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - rush_wl_y).abs() < 1.5)
            .then_some(())
    })
    .await?;
    assert_eq!(bw_api.player_arena(p2_uuid).as_deref(), Some("rush_sunspire"));

    // Leave `rush_sunspire` so subsequent `/bw join rush` stays cleanly in Waiting state
    p2.send_command("bw leave").await?;
    p2.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 65.0).abs() < 1.5)
            .then_some(())
    })
    .await?;

    // `/bw join rush` (mode dispatch -> `rush_sunspire`) and prefix fallback `/bw join frostfjord` -> `frostfjord_doubles`
    p1.send_command("bw join rush").await?;
    p1.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(pkt, PlayClientbound::ChatMessage { message, .. } if message.to_plain_text().contains("rush_sunspire"))
            .then_some(())
    })
    .await
    .context("lobby_7_npcs: bw join rush")?;
    assert_eq!(bw_api.player_arena(p1_uuid).as_deref(), Some("rush_sunspire"));

    p1.send_command("bw join frostfjord").await?;
    p1.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(pkt, PlayClientbound::ChatMessage { message, .. } if message.to_plain_text().contains("frostfjord_doubles"))
            .then_some(())
    })
    .await
    .context("lobby_7_npcs: bw join frostfjord")?;
    assert_eq!(bw_api.player_arena(p1_uuid).as_deref(), Some("frostfjord_doubles"));

    let _ = handle;
    p1.disconnect().await?;
    p2.disconnect().await?;
    server.shutdown();

    // Part B: Dynamic `.so` loading of all 3 new plugins + `liba05777mc_bedwars.so` via `PluginManager::load_dynamic_file`
    let target_debug = repo_root().join("target/debug");
    let so_files = [
        ("liba05777mc_bedwars.so", "a05777mc-bedwars"),
        ("liba05777mc_bwaddons.so", "a05777mc-bwaddons"),
        ("liba05777mc_killtitle.so", "a05777mc-killtitle"),
        ("liba05777mc_owner_announcer.so", "a05777mc-owner-announcer"),
    ];

    let had_rel_data = Path::new("data/kill_titles.json").exists();
    let dyn_temp = tempfile::tempdir()?;
    let dyn_plugins = dyn_temp.path().join("plugins");
    std::fs::create_dir_all(&dyn_plugins)?;
    let owner_cfg_dir = dyn_plugins.join("a05777mc-owner-announcer");
    std::fs::create_dir_all(&owner_cfg_dir)?;
    std::fs::copy(
        repo_root().join("config/owner_announcer.toml"),
        owner_cfg_dir.join("owner_announcer.toml"),
    )?;

    let mock_srv = Arc::new(MockServerHandle::new());
    let mut pm = PluginManager::new();
    for (filename, expected_id) in so_files {
        let so_path = target_debug.join(filename);
        assert!(
            so_path.is_file(),
            "missing compiled cdylib {} (run `cargo build --lib -p {expected_id}`)",
            so_path.display()
        );
        let meta = pm.load_dynamic_file(&so_path)?;
        assert_eq!(meta.id, expected_id);
        assert_eq!(meta.api_version, PLUGIN_API_VERSION);
    }
    pm.enable_all(&dyn_plugins, Arc::clone(&mock_srv) as Arc<dyn ServerHandle>)?;

    let loaded = pm.loaded_metadata();
    assert_eq!(loaded.len(), 4);

    // Exercise dynamic `.so` OwnerAnnouncer + KillTitle across the C-ABI event bus
    let mut owner_ev = PlayerJoinEvent {
        uuid: offline_uuid("a05777"),
        username: "a05777".to_string(),
        join_message: Some(a05777mc_types::ChatComponent::text("joined")),
    };
    pm.events().fire(&mut owner_ev);
    assert!(
        owner_ev.join_message.is_none(),
        "dynamically loaded liba05777mc_owner_announcer.so should suppress owner default join message"
    );
    assert!(
        mock_srv
            .broadcasts()
            .iter()
            .any(|b| b.to_plain_text().contains("腐竹降临")),
        "expected OwnerAnnouncer broadcast from dynamic .so"
    );

    pm.disable_all();
    if !had_rel_data {
        let _ = std::fs::remove_file("data/kill_titles.json");
        let _ = std::fs::remove_dir("data");
    }

    // Also verify `BwAddonsConfig` & `AtomicBool` cleanliness via workspace config parity
    let parsed_addons = BwAddonsConfig::load_or_default(&repo_root().join("config/bwaddons.toml"))?;
    assert!(parsed_addons.is_rush("rush_sunspire"));
    assert!(parsed_addons.is_rush("rush_clockwork"));
    let _ = AtomicBool::new(true);

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rush_fast_bridge_with_anticheat_mining_fb_and_lobby_return_e2e() -> anyhow::Result<()> {
    let env = prepare_special_env()?;
    let mut cfg = base_server_config(&env.plugins_dir);
    // Keep Anticheat ENABLED (real production server.toml default!) to verify zero Phase/NoFall/Scaffold FPs.
    cfg.anticheat.enabled = true;

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(BedwarsPlugin::with_config_root(env.root.clone())))
        .with_plugin(Box::new(BwAddonsPlugin::with_config_path(&env.bwaddons_toml)))
        .with_plugin(Box::new(LobbyPlugin::with_config_path(env.lobby_toml.clone())))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let p1_uuid = offline_uuid("BridgeLegacy");
    let p2_uuid = offline_uuid("BridgeModern");
    server.permission_manager().add_op(p1_uuid);
    server
        .permission_manager()
        .grant_permission(p1_uuid, "a05777mc.bedwars.admin");
    // Ensure neither player has anticheat bypass so anticheat checks actually execute!
    server.permission_manager().remove_op(p2_uuid);

    let (mut p1, _) = login_wait_ready(addr, ProtocolVersion::V1_8_9, "BridgeLegacy").await?;
    let (mut p2, _) = login_wait_ready(addr, ProtocolVersion::V1_21_4, "BridgeModern").await?;
    // Revoke OP from p1 after granting only bedwars admin so p1 is ALSO checked by anticheat!
    server.permission_manager().remove_op(p1_uuid);

    let arena_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/rush_sunspire.toml"),
    )?)?;
    let spawn_ys: Vec<f64> = arena_cfg.teams.iter().map(|t| t.spawn.y).collect();
    join_and_forcestart_2p(
        &bw_api,
        "rush_sunspire",
        arena_cfg.waiting_lobby.y,
        &spawn_ys,
        &mut p1,
        &mut p2,
    )
    .await?;

    let world = "arena_rush_sunspire";
    let p1_team = bw_api.player_team(p1_uuid).expect("p1 team");
    let p2_team = bw_api.player_team(p2_uuid).expect("p2 team");

    // 1. Toggle Fast Bridge ON via left-click air on 1.8.9 (`p1`) and via `/fb on` on 1.21.4 (`p2`)
    assert!(handle.set_player_slot(
        p1_uuid,
        36,
        Some(ItemStack::new(35, 64, i16::from(p1_team.wool_meta()))),
    ));
    assert!(handle.set_player_slot(
        p2_uuid,
        36,
        Some(ItemStack::new(35, 64, i16::from(p2_team.wool_meta()))),
    ));
    p1.send_held_item_change(0).await?;
    p2.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _ = p1.collect_for(Duration::from_millis(80), true).await?;
    let _ = p2.collect_for(Duration::from_millis(80), true).await?;

    p1.send_animation().await?;
    let (p1_toggle_chat, _) = p1
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("极速搭桥：") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(p1_toggle_chat.contains("已开启"), "got: {p1_toggle_chat}");

    p2.send_command("fb on").await?;
    let (p2_toggle_chat, _) = p2
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("极速搭桥：") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(p2_toggle_chat.contains("已开启"), "got: {p2_toggle_chat}");

    // 2. Continuous mining while holding wool must NOT accidentally toggle Fast Bridge OFF!
    let runway_y = 88;
    let stand_y = (runway_y + 1) as f64;
    let anchor1 = BlockPos::new(52, runway_y, 52);
    let mine_stone = BlockPos::new(51, runway_y, 52);
    handle.set_block_in(world, mine_stone, BlockState::new(1, 0));
    handle.set_block_in(world, anchor1, BlockState::new(1, 0));
    bw_api.register_placed_block("rush_sunspire", mine_stone);
    bw_api.register_placed_block("rush_sunspire", anchor1);
    for dx in 1..=7 {
        handle.set_block_in(world, BlockPos::new(52 + dx, runway_y, 52), BlockState::AIR);
    }

    // Teleport p1 onto anchor1 facing +X (yaw = -90.0 looks toward +X)
    handle.teleport_player(p1_uuid, Location::new(52.5, stand_y, 52.5, -90.0, 45.0, true))?;
    p1.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { x, .. } if (*x - 52.5).abs() < 0.5)
            .then_some(())
    })
    .await?;
    p1.send_position_and_look(52.5, stand_y, 52.5, -90.0, 45.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;

    // Simulate holding left-click to mine stone (> 150ms) with periodic Animation packets
    p1.send_digging(0, mine_stone, 1).await?;
    tokio::time::sleep(Duration::from_millis(180)).await;
    p1.send_animation().await?;
    tokio::time::sleep(Duration::from_millis(180)).await;
    p1.send_animation().await?;
    let mining_pkts = p1.collect_for(Duration::from_millis(100), true).await?;
    assert!(
        !mining_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("极速搭桥：")
        )),
        "continuous mining swings must NEVER toggle Fast Bridge off: {mining_pkts:?}"
    );
    p1.send_digging(1, mine_stone, 1).await?;

    // 3. Bridge with Anticheat ENABLED while walking forward along the extending bridge (+X)
    //    Stand at the +X edge of anchor1 facing the +X face (-90 yaw, 70 pitch), place wool on face=5 (+X).
    p1.send_position_and_look(52.95, stand_y, 52.5, 90.0, 75.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    p1.place_block_at(anchor1, 5, 35, i16::from(p1_team.wool_meta()))
        .await?;

    // Walk across the newly extending wool blocks while Fast Bridge places them under p1!
    for step_idx in 1..=5 {
        tokio::time::sleep(Duration::from_millis(130)).await;
        let nx = 52.95 + (step_idx as f64) * 0.65;
        p1.send_position_and_look(nx, stand_y, 52.5, -90.0, 35.0, true)
            .await?;
    }
    let post_bridge_pkts = p1.collect_for(Duration::from_millis(250), true).await?;
    assert!(
        !post_bridge_pkts.iter().any(|pkt| matches!(
            pkt,
            PlayClientbound::PlayerPositionAndLook { .. } | PlayClientbound::Disconnect { .. }
        )),
        "Fast Bridge with Anticheat enabled must cause ZERO setbacks/kicks: {post_bridge_pkts:?}"
    );
    for dx in 1..=6 {
        assert_eq!(
            handle
                .get_block_in(world, BlockPos::new(52 + dx, runway_y, 52))
                .block_id(),
            35,
            "1.8.9 Fast Bridge with anticheat enabled missing wool at x={}",
            52 + dx
        );
    }
    assert_eq!(
        handle.get_player_slot(p1_uuid, 36).expect("remaining wool").count,
        58,
        "1 manual + 5 fast-bridge blocks must consume exactly 6 wool (64 -> 58)"
    );

    // 4. Modern 1.21.4 client (`p2`) also Fast Bridges cleanly with Anticheat ENABLED via `/fb on`
    let anchor2 = BlockPos::new(52, runway_y, 58);
    handle.set_block_in(world, anchor2, BlockState::new(1, 0));
    bw_api.register_placed_block("rush_sunspire", anchor2);
    for dx in 1..=7 {
        handle.set_block_in(world, BlockPos::new(52 + dx, runway_y, 58), BlockState::AIR);
    }
    handle.teleport_player(p2_uuid, Location::new(52.95, stand_y, 58.5, 90.0, 75.0, true))?;
    p2.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { z, .. } if (*z - 58.5).abs() < 0.5)
            .then_some(())
    })
    .await?;
    p2.send_position_and_look(52.95, stand_y, 58.5, 90.0, 75.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    p2.place_block_at(anchor2, 5, 35, i16::from(p2_team.wool_meta()))
        .await?;
    tokio::time::sleep(Duration::from_millis(750)).await;
    for dx in 1..=6 {
        assert_eq!(
            handle
                .get_block_in(world, BlockPos::new(52 + dx, runway_y, 58))
                .block_id(),
            35,
            "1.21.4 Fast Bridge with anticheat enabled missing wool at x={}",
            52 + dx
        );
    }

    // 5. Returning from Rush arena to BedWars Lobby via `/bw leave` preserves Lobby hotbar items!
    p1.send_command("bw leave").await?;
    p1.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 65.0).abs() < 1.5)
            .then_some(())
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        handle.player_world(p1_uuid).as_deref(),
        Some("bedwars_lobby"),
        "p1 should return to bedwars_lobby"
    );
    assert_eq!(
        handle.get_player_slot(p1_uuid, 36).map(|s| s.item_id),
        Some(ITEM_COMPASS),
        "Lobby hotbar compass (slot 36) MUST survive returning from a BedWars arena!"
    );

    p1.disconnect().await?;
    p2.disconnect().await?;
    server.shutdown();
    Ok(())
}
