//! Live-TCP multi-version (`1.8.9`, `1.12.2`, `1.21.5`, `26.4`) end-to-end test suite verifying
//! core BedWars & PvP gameplay feel improvements across real `MockMcClient` TCP connections:
//!
//! 1. Flying Fireball sniping, 0.5s cooldown, blast-proof Glass & Endstone ray occlusion,
//!    punch deflection, Fireball-Jump with live Anticheat, teammate immunity, & 1.20.3+
//!    no-double-explosion-sound deduplication.
//! 2. Primed TNT entity physics & ray-occluded blasts, Power I + Punch I Bow & Arrow,
//!    Ender Pearl wall clutch over void (preserving Invisibility) + death cancellation,
//!    & Bridge Egg continuous trail with zero Phase AC violations.
//! 3. Authentic 1.8.9 PvP hurt i-frames & `EntityStatus(2)` red flash, W-tap sprint KB & reset,
//!    Diamond Axe damage, 1.8.9 Sword Blocking & Armor reduction, Jump Boost V 32-tick drink
//!    & zero fall damage, Golden Apple 32-tick eat + Absorption yellow hearts + Regen II,
//!    & Heal Pool upgrade particles/healing.
//! 4. Own Chest + Fireball safety, Bedbug & Dream Defender AI + killable mobs, progressive
//!    Pop-Up Tower, Water flow + Sponge auto-remove + Empty Bucket scoop, remote `/bw shop`
//!    rejection, hotbar number-key buy + in-place `WindowItems` refresh without cursor reset,
//!    & locked-gear Q-drop / equipped armor click cancellation.

use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{ArenaConfig, BedwarsApi, PartyHook};
use a05777mc_integration_tests::MockMcClient;
use a05777mc_lobby::{LobbyConfig, LobbyPlugin};
use a05777mc_plugin::{AnticheatViolationEvent, DamageCause, EventPriority, ServerHandle};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{
    entity_flags, EntityActionKind, MetadataValue, PlayClientbound, UseEntityAction,
};
use a05777mc_server::ServerBuilder;
use a05777mc_types::{
    AnticheatConfig, BlockPos, BlockState, Direction, EntityId, ItemStack, Location,
    MultiVersionConfig, ServerConfig,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

struct TestConfigs {
    _temp: TempDir,
    root: PathBuf,
    lobby_toml: PathBuf,
    plugins_dir: PathBuf,
}

fn prepare_test_configs(fast_countdown_secs: u64) -> anyhow::Result<TestConfigs> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();
    let repo = repo_root();

    let maps_lobby = repo.join("maps/bw_lobby");
    let maps_sunspire = repo.join("maps/arenas/sunspire");

    let lobby_raw = std::fs::read_to_string(repo.join("config/lobby.toml"))?;
    let mut lobby_cfg: LobbyConfig = toml::from_str(&lobby_raw)?;
    lobby_cfg.world_dir = maps_lobby.display().to_string();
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
        .replace(
            "fast_countdown_seconds = 5",
            &format!("fast_countdown_seconds = {fast_countdown_secs}"),
        )
        .replace(
            "countdown_seconds = 20",
            &format!("countdown_seconds = {fast_countdown_secs}"),
        );
    std::fs::write(bw_dir.join("bedwars.toml"), rewritten_bw)?;

    for name in ["sunspire.toml", "sunspire_doubles.toml"] {
        let arena_raw = std::fs::read_to_string(repo.join("config/bedwars/arenas").join(name))?;
        let arena_rewritten = arena_raw.replace(
            "world_dir = \"maps/arenas/sunspire\"",
            &format!("world_dir = \"{}\"", maps_sunspire.display()),
        );
        std::fs::write(arenas_dir.join(name), arena_rewritten)?;
    }

    Ok(TestConfigs {
        _temp: temp,
        root,
        lobby_toml,
        plugins_dir,
    })
}

fn base_server_config(plugins_dir: &Path, anticheat_enabled: bool) -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 4;
    cfg.world.lobby_world = None;
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
    cfg.anticheat = AnticheatConfig {
        enabled: anticheat_enabled,
        ..AnticheatConfig::default()
    };
    cfg.multiversion = MultiVersionConfig {
        enabled: true,
        min_protocol: 47,
        max_protocol: 779,
        allow_future_protocols: false,
        legacy_pvp_1_8: true,
    };
    cfg
}

async fn login_wait_lobby(
    addr: std::net::SocketAddr,
    ver: ProtocolVersion,
    name: &str,
) -> anyhow::Result<(MockMcClient, Vec<PlayClientbound>)> {
    let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
    let mut all = Vec::new();
    let (_, initial) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    all.extend(initial);
    let extra = client.collect_for(Duration::from_millis(300), true).await?;
    all.extend(extra);
    Ok((client, all))
}

async fn wait_pos_near(
    client: &mut MockMcClient,
    target_y: f64,
) -> anyhow::Result<Vec<PlayClientbound>> {
    let (_, pkts) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(
                pkt,
                PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - target_y).abs() < 2.0
            )
            .then_some(())
        })
        .await?;
    Ok(pkts)
}

async fn wait_pos_xyz(
    client: &mut MockMcClient,
    target: Location,
) -> anyhow::Result<Vec<PlayClientbound>> {
    let (_, pkts) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(
                pkt,
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if (*x - target.x).abs() < 1.5
                        && (*y - target.y).abs() < 1.5
                        && (*z - target.z).abs() < 1.5
            )
            .then_some(())
        })
        .await?;
    Ok(pkts)
}

async fn teleport_and_confirm(
    handle: &Arc<dyn ServerHandle>,
    client: &mut MockMcClient,
    uuid: Uuid,
    target: Location,
) -> anyhow::Result<()> {
    handle.teleport_player(uuid, target)?;
    wait_pos_xyz(client, target).await?;
    client
        .send_position_and_look(
            target.x,
            target.y,
            target.z,
            target.yaw,
            target.pitch,
            target.on_ground,
        )
        .await?;
    Ok(())
}

async fn drain_three(
    a: &mut MockMcClient,
    b: &mut MockMcClient,
    c: &mut MockMcClient,
    window: Duration,
) -> anyhow::Result<(
    Vec<PlayClientbound>,
    Vec<PlayClientbound>,
    Vec<PlayClientbound>,
)> {
    let (pa, pb, pc) = tokio::join!(
        a.collect_for(window, true),
        b.collect_for(window, true),
        c.collect_for(window, true),
    );
    Ok((pa?, pb?, pc?))
}

async fn drain_two(
    a: &mut MockMcClient,
    b: &mut MockMcClient,
    window: Duration,
) -> anyhow::Result<(Vec<PlayClientbound>, Vec<PlayClientbound>)> {
    let (pa, pb) = tokio::join!(a.collect_for(window, true), b.collect_for(window, true));
    Ok((pa?, pb?))
}

fn build_sky_pad(
    handle: &Arc<dyn ServerHandle>,
    world: &str,
    min_x: i32,
    max_x: i32,
    floor_y: i32,
    min_z: i32,
    max_z: i32,
) {
    let mut batch = Vec::new();
    for x in min_x..=max_x {
        for z in min_z..=max_z {
            batch.push((BlockPos::new(x, floor_y, z), BlockState::new(1, 0)));
            for dy in 1..=8 {
                batch.push((BlockPos::new(x, floor_y + dy, z), BlockState::AIR));
            }
        }
    }
    handle.set_blocks_batch(world, &batch);
}

fn set_player_placed(
    handle: &Arc<dyn ServerHandle>,
    bw_api: &Arc<dyn BedwarsApi>,
    arena_id: &str,
    world: &str,
    pos: BlockPos,
    state: BlockState,
) {
    handle.set_block_in(world, pos, state);
    assert!(bw_api.register_placed_block(arena_id, pos));
}

fn count_inventory_item(handle: &Arc<dyn ServerHandle>, uuid: Uuid, item_id: i16) -> u32 {
    handle
        .get_player_inventory(uuid)
        .into_iter()
        .flatten()
        .filter(|it| it.item_id == item_id && it.count > 0)
        .map(|it| it.count as u32)
        .sum()
}

fn clear_armor(handle: &Arc<dyn ServerHandle>, uuid: Uuid) {
    for slot in 5..=8 {
        handle.set_player_slot(uuid, slot, None);
    }
}

struct StaticPairPartyHook {
    a: Uuid,
    b: Uuid,
}

impl PartyHook for StaticPairPartyHook {
    fn party_members(&self, leader_or_member: Uuid) -> Option<Vec<Uuid>> {
        if leader_or_member == self.a || leader_or_member == self.b {
            Some(vec![self.a, self.b])
        } else {
            None
        }
    }

    fn party_leader(&self, member: Uuid) -> Option<Uuid> {
        if member == self.a || member == self.b {
            Some(self.a)
        } else {
            None
        }
    }
}

/// 1. Fireball long-range flight, 0.5s cooldown, blast-proof Glass & Endstone ray occlusion,
///    mid-air punch deflection, Fireball-Jump under LIVE Anticheat, teammate immunity,
///    & 1.20.3+ no-double-explosion-sound verification across `1.8.9`, `1.21.5`, and `26.4`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fireball_flight_deflection_jump_anticheat_occlusion_and_teammate_e2e() -> anyhow::Result<()>
{
    let cfgs = prepare_test_configs(60)?;
    let srv_cfg = base_server_config(&cfgs.plugins_dir, true);

    let lobby_plugin = LobbyPlugin::with_config_path(cfgs.lobby_toml.clone());
    let bw_plugin = BedwarsPlugin::with_config_root(cfgs.root.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let violations: Arc<Mutex<Vec<(Uuid, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let viol_sink = Arc::clone(&violations);
    server.plugin_events().register::<AnticheatViolationEvent, _>(
        "ac-audit",
        EventPriority::Monitor,
        move |ev| {
            viol_sink
                .lock()
                .unwrap()
                .push((ev.uuid, ev.check_name.clone(), ev.detail.clone()));
        },
    );

    // Connect 1.8.9, 1.21.5, and 26.4 non-OP clients (anticheat 100% live!)
    let (mut p_189, _) = login_wait_lobby(addr, ProtocolVersion::V1_8_9, "FbLegacy").await?;
    let (mut p_1215, _) = login_wait_lobby(addr, ProtocolVersion::V1_21_5, "FbModern").await?;
    let (mut p_264, _) = login_wait_lobby(addr, ProtocolVersion::V26_4, "FbFuture").await?;

    let u_189 = p_189.uuid().expect("1.8.9 uuid");
    let u_1215 = p_1215.uuid().expect("1.21.5 uuid");
    let u_264 = p_264.uuid().expect("26.4 uuid");

    let lh_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;

    bw_api.join_arena(u_189, "sunspire")?;
    bw_api.join_arena(u_1215, "sunspire")?;
    bw_api.join_arena(u_264, "sunspire")?;
    wait_pos_near(&mut p_189, lh_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_1215, lh_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_264, lh_cfg.waiting_lobby.y).await?;

    bw_api.force_start("sunspire")?;
    wait_pos_near(&mut p_189, 65.0).await?;
    wait_pos_near(&mut p_1215, 65.0).await?;
    wait_pos_near(&mut p_264, 65.0).await?;

    let pad_x = -34_i32;
    let pad_y = 80_i32;
    let pad_z = -52_i32;
    build_sky_pad(
        &handle,
        "arena_sunspire",
        pad_x - 4,
        pad_x + 12,
        pad_y,
        pad_z - 5,
        pad_z + 24,
    );

    let shooter_loc = Location::new(pad_x as f64 + 0.5, 81.0, pad_z as f64 + 0.5, 0.0, 0.0, true);
    let obs_1215_loc = Location::new(
        pad_x as f64 + 8.5,
        81.0,
        pad_z as f64 + 4.5,
        180.0,
        0.0,
        true,
    );
    let obs_264_loc = Location::new(
        pad_x as f64 + 8.5,
        81.0,
        pad_z as f64 + 8.5,
        180.0,
        0.0,
        true,
    );
    teleport_and_confirm(&handle, &mut p_189, u_189, shooter_loc).await?;
    teleport_and_confirm(&handle, &mut p_1215, u_1215, obs_1215_loc).await?;
    teleport_and_confirm(&handle, &mut p_264, u_264, obs_264_loc).await?;

    // Expire start_match (60t) and teleport (10t) exemptions so Anticheat is 100% live.
    for _ in 0..7 {
        let _ = drain_three(
            &mut p_189,
            &mut p_1215,
            &mut p_264,
            Duration::from_millis(470),
        )
        .await?;
    }
    violations.lock().unwrap().clear();

    // ---- 1A. Long-range flying Fireball (~18 blocks) & 0.5s cooldown ----
    for dx in -1..=1 {
        for dy in 1..=3 {
            set_player_placed(
                &handle,
                &bw_api,
                "sunspire",
                "arena_sunspire",
                BlockPos::new(pad_x + dx, pad_y + dy, pad_z + 18),
                BlockState::new(35, 14),
            );
        }
    }
    let long_target = BlockPos::new(pad_x, pad_y + 2, pad_z + 18);
    assert_eq!(
        handle.get_block_in("arena_sunspire", long_target).block_id(),
        35
    );

    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(385, 3, 0))));
    p_189.send_held_item_change(0).await?;
    p_189
        .send_position_and_look(shooter_loc.x, shooter_loc.y, shooter_loc.z, 0.0, 0.0, true)
        .await?;
    let _ = drain_three(
        &mut p_189,
        &mut p_1215,
        &mut p_264,
        Duration::from_millis(80),
    )
    .await?;

    let t_fire = Instant::now();
    // Immediate double-click: 1st fires, 2nd within 0.5s cooldown must be rejected!
    p_189
        .send_use_item(Some(ItemStack::new(385, 3, 0)))
        .await?;
    p_189
        .send_use_item(Some(ItemStack::new(385, 2, 0)))
        .await?;

    let mut fb_eid = None;
    let mut saw_ghast_sound = false;
    let mut exp_z = None;
    let mut exp_elapsed = Duration::ZERO;
    let (_, pkts_189) = p_189
        .recv_until(Duration::from_secs(4), true, |pkt| {
            match pkt {
                PlayClientbound::SpawnObject {
                    entity_id,
                    kind: 63,
                    ..
                } => {
                    fb_eid = Some(*entity_id);
                }
                PlayClientbound::SoundEffect { sound_name, .. }
                    if sound_name == "mob.ghast.fireball" =>
                {
                    saw_ghast_sound = true;
                }
                PlayClientbound::Explosion { z, .. } => {
                    exp_z = Some(*z);
                    exp_elapsed = t_fire.elapsed();
                }
                _ => {}
            }
            (fb_eid.is_some() && saw_ghast_sound && exp_z.is_some()).then_some(())
        })
        .await?;
    let _ = pkts_189;
    let fb_eid = fb_eid.expect("1.8.9 must receive SpawnObject { kind: 63 }");
    let (pkts_1215, pkts_264) =
        drain_two(&mut p_1215, &mut p_264, Duration::from_millis(120)).await?;
    assert!(
        pkts_1215
            .iter()
            .any(|p| matches!(p, PlayClientbound::SpawnObject { entity_id, .. } if *entity_id == fb_eid)),
        "1.21.5 client must receive SpawnObject for flying fireball {fb_eid:?}"
    );
    assert!(
        pkts_264
            .iter()
            .any(|p| matches!(p, PlayClientbound::SpawnObject { entity_id, .. } if *entity_id == fb_eid)),
        "26.4 client must receive SpawnObject for flying fireball {fb_eid:?}"
    );
    assert!(
        exp_elapsed >= Duration::from_millis(400),
        "18-block fireball must fly across multiple ticks (>= 400ms), exploded too quickly in {exp_elapsed:?}"
    );
    let exp_z = exp_z.unwrap();
    assert!(
        exp_z >= (pad_z + 15) as f32,
        "fireball must reach 18-block target (expected z >= {}, got {exp_z})",
        pad_z + 15
    );
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        handle.get_block_in("arena_sunspire", long_target),
        BlockState::AIR,
        "18-block-away player-placed wool must be destroyed by flying fireball"
    );
    assert_eq!(
        handle.get_player_slot(u_189, 36).map(|s| s.count),
        Some(2),
        "2nd fireball click within 0.5s cooldown must be rejected without consuming stack"
    );

    // ---- 1B. Endstone (121) & Blast-Proof Stained Glass (95) Ray Occlusion ----
    // Case 1: Endstone wall at z = pad_z + 6 shielding Wool at z = pad_z + 7
    for dx in -1..=1 {
        for dy in 1..=3 {
            set_player_placed(
                &handle,
                &bw_api,
                "sunspire",
                "arena_sunspire",
                BlockPos::new(pad_x + dx, pad_y + dy, pad_z + 6),
                BlockState::new(121, 0),
            );
        }
    }
    let endstone_center = BlockPos::new(pad_x, pad_y + 2, pad_z + 6);
    let wool_behind_endstone = BlockPos::new(pad_x, pad_y + 2, pad_z + 7);
    let exposed_wool_1 = BlockPos::new(pad_x, pad_y + 1, pad_z + 5);
    set_player_placed(
        &handle,
        &bw_api,
        "sunspire",
        "arena_sunspire",
        wool_behind_endstone,
        BlockState::new(35, 14),
    );
    set_player_placed(
        &handle,
        &bw_api,
        "sunspire",
        "arena_sunspire",
        exposed_wool_1,
        BlockState::new(35, 14),
    );

    let _ = drain_three(
        &mut p_189,
        &mut p_1215,
        &mut p_264,
        Duration::from_millis(600),
    )
    .await?;
    p_189
        .send_use_item(Some(ItemStack::new(385, 2, 0)))
        .await?;
    p_189
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::Explosion { .. }).then_some(())
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        handle
            .get_block_in("arena_sunspire", endstone_center)
            .block_id(),
        121,
        "player-placed Endstone must survive Fireball blast"
    );
    assert_eq!(
        handle
            .get_block_in("arena_sunspire", wool_behind_endstone)
            .block_id(),
        35,
        "Wool behind Endstone must survive due to ray occlusion"
    );
    assert_eq!(
        handle.get_block_in("arena_sunspire", exposed_wool_1),
        BlockState::AIR,
        "unshielded Wool in front of Endstone must be destroyed"
    );

    // Case 2: Blast-proof Stained Glass (95) wall at z = pad_z + 6 shielding Wool at z = pad_z + 7
    for dx in -1..=1 {
        for dy in 1..=3 {
            set_player_placed(
                &handle,
                &bw_api,
                "sunspire",
                "arena_sunspire",
                BlockPos::new(pad_x + dx, pad_y + dy, pad_z + 6),
                BlockState::new(95, 14),
            );
        }
    }
    let glass_center = BlockPos::new(pad_x, pad_y + 2, pad_z + 6);
    let wool_behind_glass = BlockPos::new(pad_x, pad_y + 2, pad_z + 7);
    let exposed_wool_2 = BlockPos::new(pad_x, pad_y + 1, pad_z + 5);
    set_player_placed(
        &handle,
        &bw_api,
        "sunspire",
        "arena_sunspire",
        wool_behind_glass,
        BlockState::new(35, 14),
    );
    set_player_placed(
        &handle,
        &bw_api,
        "sunspire",
        "arena_sunspire",
        exposed_wool_2,
        BlockState::new(35, 14),
    );

    let _ = drain_three(
        &mut p_189,
        &mut p_1215,
        &mut p_264,
        Duration::from_millis(600),
    )
    .await?;
    p_189
        .send_use_item(Some(ItemStack::new(385, 1, 0)))
        .await?;
    p_189
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::Explosion { .. }).then_some(())
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        handle
            .get_block_in("arena_sunspire", glass_center)
            .block_id(),
        95,
        "player-placed Stained Glass must survive Fireball blast"
    );
    assert_eq!(
        handle
            .get_block_in("arena_sunspire", wool_behind_glass)
            .block_id(),
        35,
        "Wool behind Stained Glass must survive due to ray occlusion"
    );
    assert_eq!(
        handle.get_block_in("arena_sunspire", exposed_wool_2),
        BlockState::AIR,
        "unshielded Wool in front of Stained Glass must be destroyed"
    );

    // ---- 1C. Mid-Air Fireball Deflection ----
    // Clear occlusion wall and place a backstop behind Player A at z = pad_z - 3
    for dx in -1..=1 {
        for dy in 1..=4 {
            handle.set_block_in(
                "arena_sunspire",
                BlockPos::new(pad_x + dx, pad_y + dy, pad_z + 6),
                BlockState::AIR,
            );
            handle.set_block_in(
                "arena_sunspire",
                BlockPos::new(pad_x + dx, pad_y + dy, pad_z + 7),
                BlockState::AIR,
            );
            handle.set_block_in(
                "arena_sunspire",
                BlockPos::new(pad_x + dx, pad_y + dy, pad_z - 3),
                BlockState::new(1, 0),
            );
        }
    }
    let deflect_b_loc = Location::new(
        pad_x as f64 + 0.5,
        81.0,
        pad_z as f64 + 12.5,
        180.0,
        0.0,
        true,
    );
    teleport_and_confirm(&handle, &mut p_1215, u_1215, deflect_b_loc).await?;
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(385, 2, 0))));
    p_189.send_held_item_change(0).await?;
    p_189
        .send_position_and_look(shooter_loc.x, shooter_loc.y, shooter_loc.z, 0.0, 0.0, true)
        .await?;
    let _ = drain_three(
        &mut p_189,
        &mut p_1215,
        &mut p_264,
        Duration::from_millis(600),
    )
    .await?;

    p_189
        .send_use_item(Some(ItemStack::new(385, 2, 0)))
        .await?;
    let (deflect_eid, _) = p_189
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::SpawnObject {
                entity_id,
                kind: 63,
                ..
            } => Some(*entity_id),
            _ => None,
        })
        .await?;

    // Wait until fireball enters Player B's <= 6.5 block reach (z >= pad_z + 7.0), then punch!
    let mut tracked_z = shooter_loc.z + 0.72;
    let deadline = Instant::now() + Duration::from_secs(2);
    while tracked_z < pad_z as f64 + 7.2 && Instant::now() < deadline {
        let pkt = p_189.recv_play_timeout(Duration::from_millis(200)).await?;
        match pkt {
            PlayClientbound::EntityRelativeMove {
                entity_id, delta_z, ..
            }
            | PlayClientbound::EntityLookAndRelativeMove {
                entity_id, delta_z, ..
            } if entity_id == deflect_eid => {
                tracked_z += f64::from(delta_z) / 32.0;
            }
            PlayClientbound::EntityTeleport { entity_id, z, .. } if entity_id == deflect_eid => {
                tracked_z = f64::from(z) / 32.0;
            }
            PlayClientbound::KeepAlive { keep_alive_id } => {
                p_189.send_keep_alive(keep_alive_id).await?;
            }
            _ => {}
        }
    }
    assert!(
        tracked_z >= pad_z as f64 + 7.0 && tracked_z < pad_z as f64 + 11.5,
        "fireball must be inside deflection window before hitting Player B, tracked_z={tracked_z}"
    );
    p_1215
        .send_use_entity(deflect_eid, UseEntityAction::Attack)
        .await?;

    let mut saw_reversed_vel = false;
    let mut saw_deflect_sound = false;
    let mut deflected_exp_z = None;
    p_189
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::EntityVelocity {
                    entity_id,
                    velocity_z,
                    ..
                } if *entity_id == deflect_eid && *velocity_z < 0 => {
                    saw_reversed_vel = true;
                }
                PlayClientbound::SoundEffect { sound_name, .. }
                    if sound_name == "mob.ghast.fireball" || sound_name == "random.bow" =>
                {
                    saw_deflect_sound = true;
                }
                PlayClientbound::Explosion { z, .. } => {
                    deflected_exp_z = Some(*z);
                }
                _ => {}
            }
            (saw_reversed_vel && saw_deflect_sound && deflected_exp_z.is_some()).then_some(())
        })
        .await?;
    let deflected_exp_z = deflected_exp_z.unwrap();
    assert!(
        deflected_exp_z < (pad_z + 4) as f32,
        "deflected fireball must explode back on Player A's side (expected z < {}, got {deflected_exp_z})",
        pad_z + 4
    );

    // ---- 1D. Fireball Jump with LIVE Anticheat ----
    // Clear backstop wall and move Player A onto clean flat jump runway
    for dx in -1..=1 {
        for dy in 1..=4 {
            handle.set_block_in(
                "arena_sunspire",
                BlockPos::new(pad_x + dx, pad_y + dy, pad_z - 3),
                BlockState::AIR,
            );
        }
    }
    let jump_start = Location::new(pad_x as f64 + 4.5, 81.0, pad_z as f64 + 1.5, 180.0, 72.0, true);
    teleport_and_confirm(&handle, &mut p_189, u_189, jump_start).await?;
    handle.set_health(u_189, 20.0, 20);
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(385, 1, 0))));
    p_189.send_held_item_change(0).await?;

    // Wait 1.6s so teleport exemption (10t) and fireball cooldown (10t) are completely expired.
    for _ in 0..4 {
        let _ = drain_three(
            &mut p_189,
            &mut p_1215,
            &mut p_264,
            Duration::from_millis(400),
        )
        .await?;
    }
    violations.lock().unwrap().clear();

    // Jump up + look down-behind (yaw=180, pitch=72) + throw Fireball
    let mut cx = jump_start.x;
    let mut cy = 81.42;
    let mut cz = jump_start.z + 0.12;
    p_189
        .send_position_and_look(cx, cy, cz, 180.0, 72.0, false)
        .await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    p_189
        .send_use_item(Some(ItemStack::new(385, 1, 0)))
        .await?;

    let ((exp_vx, exp_vy, exp_vz), _) = p_189
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::Explosion {
                player_vx,
                player_vy,
                player_vz,
                ..
            } => Some((*player_vx, *player_vy, *player_vz)),
            _ => None,
        })
        .await?;
    assert!(
        exp_vy >= 0.45,
        "Fireball jump must grant strong upward additive velocity (player_vy >= 0.45), got ({exp_vx}, {exp_vy}, {exp_vz})"
    );
    assert!(
        f64::from(exp_vx).hypot(f64::from(exp_vz)) > 0.1,
        "Fireball jump must grant horizontal launch velocity, got ({exp_vx}, {exp_vy}, {exp_vz})"
    );
    tokio::time::sleep(Duration::from_millis(60)).await;
    let hp_after_fb_jump = handle.get_player(u_189).unwrap().health;
    let self_dmg = 20.0 - hp_after_fb_jump;
    assert!(
        self_dmg <= 3.5,
        "Fireball jump self-damage must stay low (<= 3.5), took {self_dmg:.2} (hp={hp_after_fb_jump})"
    );

    // Fly ~16 realistic parabolic mid-air ticks following the launch velocity arc
    let mut vx = f64::from(exp_vx);
    let mut vy = f64::from(exp_vy);
    let mut vz = f64::from(exp_vz);
    for _ in 0..16 {
        cx += vx;
        cy += vy;
        cz += vz;
        let on_ground = if cy <= 81.0 {
            cy = 81.0;
            vy = 0.0;
            vx *= 0.6;
            vz *= 0.6;
            true
        } else {
            vx *= 0.91;
            vz *= 0.91;
            vy = (vy - 0.08) * 0.98;
            false
        };
        p_189.send_position(cx, cy, cz, on_ground).await?;
        let _ = p_189.collect_for(Duration::from_millis(50), true).await?;
    }

    let fb_jump_viols: Vec<_> = violations
        .lock()
        .unwrap()
        .iter()
        .filter(|(u, _, _)| *u == u_189)
        .cloned()
        .collect();
    assert!(
        fb_jump_viols.is_empty(),
        "legitimate Fireball jump arc must trigger ZERO anticheat violations, got: {fb_jump_viols:?}"
    );

    // ---- 1E. Teammate Immunity & 1.20.3+ No-Double-Explosion-Sound (`sunspire_doubles`) ----
    bw_api.force_stop("sunspire")?;
    let _ = drain_three(
        &mut p_189,
        &mut p_1215,
        &mut p_264,
        Duration::from_millis(250),
    )
    .await?;

    bw_api.set_party_hook(Arc::new(StaticPairPartyHook {
        a: u_189,
        b: u_1215,
    }));
    bw_api.join_arena(u_189, "sunspire_doubles")?;
    bw_api.join_arena(u_1215, "sunspire_doubles")?;
    bw_api.join_arena(u_264, "sunspire_doubles")?;
    wait_pos_near(&mut p_189, lh_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_1215, lh_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_264, lh_cfg.waiting_lobby.y).await?;

    bw_api.force_start("sunspire_doubles")?;
    wait_pos_near(&mut p_189, 65.0).await?;
    wait_pos_near(&mut p_1215, 65.0).await?;
    wait_pos_near(&mut p_264, 65.0).await?;

    let team_189 = bw_api.player_team(u_189).expect("1.8.9 doubles team");
    let team_1215 = bw_api.player_team(u_1215).expect("1.21.5 doubles team");
    let team_264 = bw_api.player_team(u_264).expect("26.4 doubles team");
    assert_eq!(
        team_189, team_1215,
        "PartyHook must pair 1.8.9 and 1.21.5 onto the same doubles team"
    );
    assert_ne!(
        team_264, team_189,
        "26.4 player must be assigned to an opposing team"
    );

    build_sky_pad(
        &handle,
        "arena_sunspire_doubles",
        pad_x - 4,
        pad_x + 8,
        pad_y,
        pad_z - 2,
        pad_z + 16,
    );
    // Solid impact pillar right next to teammate `p_1215`
    handle.set_block_in(
        "arena_sunspire_doubles",
        BlockPos::new(pad_x, pad_y + 1, pad_z + 3),
        BlockState::new(1, 0),
    );
    handle.set_block_in(
        "arena_sunspire_doubles",
        BlockPos::new(pad_x, pad_y + 2, pad_z + 3),
        BlockState::new(1, 0),
    );

    let dbl_shooter = Location::new(pad_x as f64 + 0.5, 81.0, pad_z as f64 + 0.5, 0.0, 10.0, true);
    let dbl_mate = Location::new(pad_x as f64 + 1.5, 81.0, pad_z as f64 + 2.5, 180.0, 0.0, true);
    let dbl_enemy_obs = Location::new(
        pad_x as f64 + 0.5,
        81.0,
        pad_z as f64 + 12.5,
        180.0,
        0.0,
        true,
    );
    teleport_and_confirm(&handle, &mut p_189, u_189, dbl_shooter).await?;
    teleport_and_confirm(&handle, &mut p_1215, u_1215, dbl_mate).await?;
    teleport_and_confirm(&handle, &mut p_264, u_264, dbl_enemy_obs).await?;
    handle.set_health(u_1215, 20.0, 20);
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(385, 1, 0))));
    p_189.send_held_item_change(0).await?;

    let _ = drain_three(
        &mut p_189,
        &mut p_1215,
        &mut p_264,
        Duration::from_millis(600),
    )
    .await?;

    let mate_eid = handle.get_player(u_1215).unwrap().entity_id;
    p_189
        .send_use_item(Some(ItemStack::new(385, 1, 0)))
        .await?;

    let (pkts_189, pkts_1215, pkts_264) = drain_three(
        &mut p_189,
        &mut p_1215,
        &mut p_264,
        Duration::from_millis(700),
    )
    .await?;

    // Verify teammate took ZERO damage & ZERO knockback
    assert_eq!(
        handle.get_player(u_1215).unwrap().health,
        20.0,
        "teammate must take ZERO damage from allied Fireball"
    );
    let mate_exp = pkts_1215
        .iter()
        .find_map(|p| match p {
            PlayClientbound::Explosion {
                player_vx,
                player_vy,
                player_vz,
                ..
            } => Some((*player_vx, *player_vy, *player_vz)),
            _ => None,
        })
        .expect("teammate 1.21.5 must receive Explosion packet");
    assert_eq!(
        mate_exp,
        (0.0, 0.0, 0.0),
        "teammate Explosion packet must carry ZERO knockback impulse, got {mate_exp:?}"
    );
    assert!(
        !pkts_1215.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityVelocity { entity_id, .. } if *entity_id == mate_eid
        )),
        "teammate must NOT receive EntityVelocity knockback from allied Fireball"
    );

    // Verify version-aware explosion sound deduplication across 1.8.9, 1.21.5, and 26.4
    let exp_189 = pkts_189
        .iter()
        .any(|p| matches!(p, PlayClientbound::Explosion { .. }));
    let explode_sounds_189 = pkts_189
        .iter()
        .filter(|p| {
            matches!(p, PlayClientbound::SoundEffect { sound_name, .. } if sound_name == "random.explode")
        })
        .count();
    assert!(
        exp_189 && explode_sounds_189 == 1,
        "1.8.9 client must receive Explosion + exactly 1 random.explode SoundEffect (exp={exp_189}, sounds={explode_sounds_189})"
    );

    let exp_264 = pkts_264
        .iter()
        .any(|p| matches!(p, PlayClientbound::Explosion { .. }));
    assert!(exp_264, "26.4 client must receive Explosion packet");

    let redundant_1215: Vec<_> = pkts_1215
        .iter()
        .filter_map(|p| match p {
            PlayClientbound::SoundEffect { sound_name, .. } if sound_name.contains("explode") => {
                Some(sound_name.clone())
            }
            _ => None,
        })
        .collect();
    let redundant_264: Vec<_> = pkts_264
        .iter()
        .filter_map(|p| match p {
            PlayClientbound::SoundEffect { sound_name, .. } if sound_name.contains("explode") => {
                Some(sound_name.clone())
            }
            _ => None,
        })
        .collect();
    assert!(
        redundant_1215.is_empty(),
        "1.21.5 must NOT receive redundant explosion SoundEffect alongside Explosion: {redundant_1215:?}"
    );
    assert!(
        redundant_264.is_empty(),
        "26.4 must NOT receive redundant explosion SoundEffect alongside Explosion: {redundant_264:?}"
    );

    p_189.disconnect().await?;
    p_1215.disconnect().await?;
    p_264.disconnect().await?;
    server.shutdown();
    Ok(())
}

/// 2. Primed TNT entity & ray-occluded Endstone/Wool/Glass blast, Power I + Punch I Bow & Arrow,
///    Ender Pearl wall clutch over void (preserving Invisibility) + mid-flight death cancel,
///    and Bridge Egg continuous trail with zero Phase anticheat violations across
///    `1.8.9`, `1.12.2`, and `1.21.5`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tnt_primed_entity_bow_arrows_ender_pearl_clutch_and_bridge_egg_e2e() -> anyhow::Result<()>
{
    let cfgs = prepare_test_configs(60)?;
    let srv_cfg = base_server_config(&cfgs.plugins_dir, true);

    let lobby_plugin = LobbyPlugin::with_config_path(cfgs.lobby_toml.clone());
    let bw_plugin = BedwarsPlugin::with_config_root(cfgs.root.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let violations: Arc<Mutex<Vec<(Uuid, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let viol_sink = Arc::clone(&violations);
    server.plugin_events().register::<AnticheatViolationEvent, _>(
        "ac-audit",
        EventPriority::Monitor,
        move |ev| {
            viol_sink
                .lock()
                .unwrap()
                .push((ev.uuid, ev.check_name.clone(), ev.detail.clone()));
        },
    );

    let (mut p_189, _) = login_wait_lobby(addr, ProtocolVersion::V1_8_9, "TntLegacy").await?;
    let (mut p_1122, _) = login_wait_lobby(addr, ProtocolVersion::V1_12_2, "TntMid").await?;
    let (mut p_1215, _) = login_wait_lobby(addr, ProtocolVersion::V1_21_5, "TntModern").await?;

    let u_189 = p_189.uuid().expect("1.8.9 uuid");
    let u_1122 = p_1122.uuid().expect("1.12.2 uuid");
    let u_1215 = p_1215.uuid().expect("1.21.5 uuid");

    let lh_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;

    bw_api.join_arena(u_189, "sunspire")?;
    bw_api.join_arena(u_1122, "sunspire")?;
    bw_api.join_arena(u_1215, "sunspire")?;
    wait_pos_near(&mut p_189, lh_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_1122, lh_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_1215, lh_cfg.waiting_lobby.y).await?;

    bw_api.force_start("sunspire")?;
    wait_pos_near(&mut p_189, 65.0).await?;
    wait_pos_near(&mut p_1122, 65.0).await?;
    wait_pos_near(&mut p_1215, 65.0).await?;

    let pad_x = -34_i32;
    let pad_y = 80_i32;
    let pad_z = -52_i32;
    build_sky_pad(
        &handle,
        "arena_sunspire",
        pad_x - 4,
        pad_x + 12,
        pad_y,
        pad_z - 4,
        pad_z + 18,
    );

    let p189_start = Location::new(pad_x as f64 + 0.5, 81.0, pad_z as f64 + 0.5, 0.0, 0.0, true);
    let p1122_start = Location::new(
        pad_x as f64 + 8.5,
        81.0,
        pad_z as f64 + 0.5,
        180.0,
        0.0,
        true,
    );
    let p1215_start = Location::new(
        pad_x as f64 + 0.5,
        81.0,
        pad_z as f64 + 8.5,
        180.0,
        0.0,
        true,
    );
    teleport_and_confirm(&handle, &mut p_189, u_189, p189_start).await?;
    teleport_and_confirm(&handle, &mut p_1122, u_1122, p1122_start).await?;
    teleport_and_confirm(&handle, &mut p_1215, u_1215, p1215_start).await?;

    for _ in 0..7 {
        let _ = drain_three(
            &mut p_189,
            &mut p_1122,
            &mut p_1215,
            Duration::from_millis(470),
        )
        .await?;
    }
    violations.lock().unwrap().clear();

    // ---- 2A. Primed TNT Entity (52-tick fuse, no static block 46, Endstone/Wool broken, Glass + shielded Wool intact) ----
    let tnt_x = pad_x + 3;
    let tnt_z = pad_z + 3;
    // Raised player-placed base at y = 82 (stone support at y = 81)
    handle.set_block_in(
        "arena_sunspire",
        BlockPos::new(tnt_x, pad_y + 1, tnt_z),
        BlockState::new(1, 0),
    );
    let tnt_support = BlockPos::new(tnt_x, pad_y + 2, tnt_z);
    let tnt_place_pos = BlockPos::new(tnt_x, pad_y + 3, tnt_z);
    let exposed_wool = BlockPos::new(tnt_x - 1, pad_y + 2, tnt_z);
    let exposed_endstone = BlockPos::new(tnt_x + 1, pad_y + 3, tnt_z);
    let glass_center = BlockPos::new(tnt_x, pad_y + 3, tnt_z + 1);
    let wool_behind_glass = BlockPos::new(tnt_x, pad_y + 3, tnt_z + 2);

    set_player_placed(
        &handle,
        &bw_api,
        "sunspire",
        "arena_sunspire",
        tnt_support,
        BlockState::new(35, 14),
    );
    set_player_placed(
        &handle,
        &bw_api,
        "sunspire",
        "arena_sunspire",
        exposed_wool,
        BlockState::new(35, 14),
    );
    set_player_placed(
        &handle,
        &bw_api,
        "sunspire",
        "arena_sunspire",
        exposed_endstone,
        BlockState::new(121, 0),
    );
    // 3x3 Stained Glass blast shield wall at z = tnt_z + 1 shielding Wool at (tnt_x, pad_y+3, tnt_z+2)
    for dx in -1..=1 {
        for dy in 2..=4 {
            set_player_placed(
                &handle,
                &bw_api,
                "sunspire",
                "arena_sunspire",
                BlockPos::new(tnt_x + dx, pad_y + dy, tnt_z + 1),
                BlockState::new(95, 14),
            );
        }
    }
    set_player_placed(
        &handle,
        &bw_api,
        "sunspire",
        "arena_sunspire",
        wool_behind_glass,
        BlockState::new(35, 14),
    );

    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(46, 1, 0))));
    p_189.send_held_item_change(0).await?;
    let _ = drain_three(
        &mut p_189,
        &mut p_1122,
        &mut p_1215,
        Duration::from_millis(80),
    )
    .await?;

    let t_tnt = Instant::now();
    p_189
        .place_block_at(tnt_support, Direction::Up.to_u8() as i8, 46, 0)
        .await?;

    let mut tnt_eid = None;
    let mut saw_tnt_prime_sound = false;
    p_189
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::SpawnObject {
                    entity_id,
                    kind: 50,
                    ..
                } => {
                    tnt_eid = Some(*entity_id);
                }
                PlayClientbound::SoundEffect { sound_name, .. }
                    if sound_name == "game.tnt.primed" =>
                {
                    saw_tnt_prime_sound = true;
                }
                _ => {}
            }
            (tnt_eid.is_some() && saw_tnt_prime_sound).then_some(())
        })
        .await?;
    let tnt_eid = tnt_eid.expect("Primed TNT SpawnObject { kind: 50 } required");
    // Assert NO static block 46 remains at placement pos (cannot be 1-punch defused!)
    assert_eq!(
        handle.get_block_in("arena_sunspire", tnt_place_pos),
        BlockState::AIR,
        "TNT must spawn as PRIMED_TNT entity with NO static block 46 left behind"
    );
    assert!(
        handle.get_player_slot(u_189, 36).is_none(),
        "TNT item must be consumed on prime"
    );
    let (pkts_1122_tnt, pkts_1215_tnt) =
        drain_two(&mut p_1122, &mut p_1215, Duration::from_millis(80)).await?;
    assert!(
        pkts_1122_tnt
            .iter()
            .any(|p| matches!(p, PlayClientbound::SpawnObject { entity_id, .. } if *entity_id == tnt_eid)),
        "1.12.2 must also receive SpawnObject for Primed TNT {tnt_eid:?}"
    );
    assert!(
        pkts_1215_tnt
            .iter()
            .any(|p| matches!(p, PlayClientbound::SpawnObject { entity_id, .. } if *entity_id == tnt_eid)),
        "1.21.5 must also receive SpawnObject for Primed TNT {tnt_eid:?}"
    );

    // Wait ~2.6-2.8s (52 ticks) for TNT explosion
    p_189
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::Explosion { .. }).then_some(())
        })
        .await?;
    let tnt_fuse_elapsed = t_tnt.elapsed();
    assert!(
        tnt_fuse_elapsed >= Duration::from_millis(2000),
        "Primed TNT 52-tick fuse must last >= 2.0s before detonation, exploded in {tnt_fuse_elapsed:?}"
    );
    let (_, tnt_exp_1122, tnt_exp_1215) = drain_three(
        &mut p_189,
        &mut p_1122,
        &mut p_1215,
        Duration::from_millis(120),
    )
    .await?;
    assert!(
        tnt_exp_1122
            .iter()
            .any(|p| matches!(p, PlayClientbound::Explosion { .. }))
            && tnt_exp_1122.iter().any(|p| matches!(
                p,
                PlayClientbound::SoundEffect { sound_name, .. } if sound_name.contains("explode")
            )),
        "1.12.2 (< 1.20.3) must receive Explosion + explosion SoundEffect for TNT"
    );
    assert!(
        tnt_exp_1215
            .iter()
            .any(|p| matches!(p, PlayClientbound::Explosion { .. }))
            && !tnt_exp_1215.iter().any(|p| matches!(
                p,
                PlayClientbound::SoundEffect { sound_name, .. } if sound_name.contains("explode")
            )),
        "1.21.5 (>= 1.20.3) must receive Explosion with ZERO redundant explosion SoundEffect for TNT"
    );

    assert_eq!(
        handle.get_block_in("arena_sunspire", tnt_support),
        BlockState::AIR,
        "TNT must destroy exposed Wool directly under it"
    );
    assert_eq!(
        handle.get_block_in("arena_sunspire", exposed_wool),
        BlockState::AIR,
        "TNT must destroy exposed Wool beside it"
    );
    assert_eq!(
        handle.get_block_in("arena_sunspire", exposed_endstone),
        BlockState::AIR,
        "TNT must destroy player-placed Endstone"
    );
    assert_eq!(
        handle
            .get_block_in("arena_sunspire", glass_center)
            .block_id(),
        95,
        "blast-proof Stained Glass must survive TNT"
    );
    assert_eq!(
        handle
            .get_block_in("arena_sunspire", wool_behind_glass)
            .block_id(),
        35,
        "Wool shielded behind Stained Glass must survive TNT"
    );

    // ---- 2B. Bow & Arrow (Power I + Punch I) ----
    // Clear any TNT glass wall remnants in the shooting lane
    for dx in -1..=5 {
        for dy in 1..=5 {
            for dz in 0..=10 {
                handle.set_block_in(
                    "arena_sunspire",
                    BlockPos::new(pad_x + dx, pad_y + dy, pad_z + dz),
                    BlockState::AIR,
                );
            }
        }
    }
    let archer_loc = Location::new(pad_x as f64 + 0.5, 81.0, pad_z as f64 + 0.5, 0.0, 0.0, true);
    let victim_loc = Location::new(
        pad_x as f64 + 0.5,
        81.0,
        pad_z as f64 + 8.5,
        180.0,
        0.0,
        true,
    );
    teleport_and_confirm(&handle, &mut p_189, u_189, archer_loc).await?;
    teleport_and_confirm(&handle, &mut p_1215, u_1215, victim_loc).await?;
    handle.set_health(u_1215, 20.0, 20);
    let victim_eid = handle.get_player(u_1215).unwrap().entity_id;

    let power_punch_bow = ItemStack::new(261, 1, 0).with_enchants(&[(48, 1), (49, 1)]);
    assert!(handle.set_player_slot(u_189, 36, Some(power_punch_bow.clone())));
    assert!(handle.set_player_slot(u_189, 37, Some(ItemStack::new(262, 4, 0))));
    p_189.send_held_item_change(0).await?;
    let _ = drain_three(
        &mut p_189,
        &mut p_1122,
        &mut p_1215,
        Duration::from_millis(600),
    )
    .await?;

    p_189.send_use_item(Some(power_punch_bow)).await?;
    // Full bow charge (~1100ms) while keeping all TCP clients alive
    for _ in 0..3 {
        let _ = drain_three(
            &mut p_189,
            &mut p_1122,
            &mut p_1215,
            Duration::from_millis(370),
        )
        .await?;
    }
    p_189
        .send_digging(5, BlockPos::new(0, 0, 0), 0)
        .await?;

    let (bow_189, bow_1122, bow_1215) = drain_three(
        &mut p_189,
        &mut p_1122,
        &mut p_1215,
        Duration::from_millis(550),
    )
    .await?;

    assert_eq!(
        count_inventory_item(&handle, u_189, 262),
        3,
        "shooting Bow must consume exactly 1 Arrow (4 -> 3)"
    );
    assert!(
        bow_189
            .iter()
            .any(|p| matches!(p, PlayClientbound::SpawnObject { kind: 60, .. })),
        "1.8.9 must receive SpawnObject {{ kind: 60 }} Arrow"
    );
    assert!(
        bow_1122
            .iter()
            .any(|p| matches!(p, PlayClientbound::SpawnObject { kind: 60, .. })),
        "1.12.2 must receive SpawnObject {{ kind: 60 }} Arrow"
    );
    assert!(
        bow_189
            .iter()
            .any(|p| matches!(p, PlayClientbound::SoundEffect { sound_name, .. } if sound_name == "random.bow")),
        "bow release must emit random.bow sound"
    );
    assert!(
        bow_189
            .iter()
            .any(|p| matches!(p, PlayClientbound::SoundEffect { sound_name, .. } if sound_name == "random.successful_hit")),
        "shooter must receive random.successful_hit ding on player hit"
    );
    assert!(
        bow_189.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityStatus {
                entity_id,
                status: 2
            } if *entity_id == victim_eid
        )),
        "1.8.9 must observe EntityStatus(2) red flash on arrow-struck enemy"
    );
    let victim_hp_after_arrow = handle.get_player(u_1215).unwrap().health;
    assert!(
        victim_hp_after_arrow < 16.0,
        "Power I full-draw arrow must deal substantial damage, victim hp={victim_hp_after_arrow}"
    );
    let punch_kb = bow_1215
        .iter()
        .find_map(|p| match p {
            PlayClientbound::EntityVelocity {
                entity_id,
                velocity_x,
                velocity_z,
                ..
            } if *entity_id == victim_eid => Some(f64::from(*velocity_x).hypot(f64::from(*velocity_z))),
            _ => None,
        })
        .expect("arrow-struck enemy must receive Punch I EntityVelocity knockback");
    assert!(
        punch_kb > 5500.0,
        "Punch I knockback horizontal magnitude must exceed 5500, got {punch_kb:.1}"
    );

    // ---- 2C. Ender Pearl Wall Clutch over Void (preserving Invisibility, ZERO AC violations) ----
    let wall_x = pad_x - 10;
    let wall_z = pad_z + 10;
    // Clear pure void around the wall clutch spot (no floor directly underneath!)
    let mut clear_void = Vec::new();
    for dx in -2..=2 {
        for dz in -8..=1 {
            for y in 62..=86 {
                clear_void.push((BlockPos::new(wall_x + dx, y, wall_z + dz), BlockState::AIR));
            }
        }
    }
    handle.set_blocks_batch("arena_sunspire", &clear_void);
    // Launch pad 7 blocks in front of the vertical wall
    handle.set_block_in(
        "arena_sunspire",
        BlockPos::new(wall_x, pad_y, wall_z - 7),
        BlockState::new(1, 0),
    );
    // 3x6 vertical stone wall over pure void
    for dx in -1..=1 {
        for dy in -1..=4 {
            handle.set_block_in(
                "arena_sunspire",
                BlockPos::new(wall_x + dx, pad_y + dy, wall_z),
                BlockState::new(1, 0),
            );
        }
    }
    let pearl_launch = Location::new(
        wall_x as f64 + 0.5,
        81.0,
        (wall_z - 7) as f64 + 0.5,
        0.0,
        -4.0,
        true,
    );
    teleport_and_confirm(&handle, &mut p_189, u_189, pearl_launch).await?;
    handle.set_health(u_189, 20.0, 20);

    // Drink a real Invisibility Potion (373:8206) so arena invisibility tracking is active
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(373, 1, 8206))));
    p_189.send_held_item_change(0).await?;
    let _ = drain_three(
        &mut p_189,
        &mut p_1122,
        &mut p_1215,
        Duration::from_millis(80),
    )
    .await?;
    p_189
        .send_use_item(Some(ItemStack::new(373, 1, 8206)))
        .await?;
    for _ in 0..4 {
        let _ = drain_three(
            &mut p_189,
            &mut p_1122,
            &mut p_1215,
            Duration::from_millis(470),
        )
        .await?;
    }
    assert!(
        handle.get_player(u_189).unwrap().invisible,
        "player must be invisible after drinking Invisibility Potion"
    );

    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(368, 2, 0))));
    // Slot 0 is already selected from drinking the Invisibility Potion above; avoid sending a
    // redundant duplicate HeldItemChange(0) packet that vanilla clients never emit.
    p_189
        .send_position_and_look(
            pearl_launch.x,
            pearl_launch.y,
            pearl_launch.z,
            0.0,
            -4.0,
            true,
        )
        .await?;
    violations.lock().unwrap().clear();
    let _ = drain_three(
        &mut p_189,
        &mut p_1122,
        &mut p_1215,
        Duration::from_millis(80),
    )
    .await?;

    p_189
        .send_use_item(Some(ItemStack::new(368, 2, 0)))
        .await?;
    let mut saw_pearl_spawn = false;
    let mut saw_portal_sound = false;
    let mut clutch_loc = None;
    p_189
        .recv_until(Duration::from_secs(4), true, |pkt| {
            match pkt {
                PlayClientbound::SpawnObject { kind: 65, .. } => {
                    saw_pearl_spawn = true;
                }
                PlayClientbound::SoundEffect { sound_name, .. }
                    if sound_name == "mob.endermen.portal" =>
                {
                    saw_portal_sound = true;
                }
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if *z > (wall_z - 3) as f64 =>
                {
                    clutch_loc = Some((*x, *y, *z));
                }
                _ => {}
            }
            (saw_pearl_spawn && saw_portal_sound && clutch_loc.is_some()).then_some(())
        })
        .await?;
    let (cl_x, cl_y, cl_z) = clutch_loc.expect("pearl must teleport player against vertical wall");
    assert!(
        cl_z >= wall_z as f64 - 1.0 && cl_z <= wall_z as f64,
        "wall clutch must position player right outside the struck wall face (z={cl_z}, wall_z={wall_z})"
    );
    let below_clutch = BlockPos::new(cl_x.floor() as i32, cl_y.floor() as i32 - 1, cl_z.floor() as i32);
    assert_eq!(
        handle.get_block_in("arena_sunspire", below_clutch),
        BlockState::AIR,
        "wall clutch landing must succeed with pure void (AIR) directly underneath"
    );
    tokio::time::sleep(Duration::from_millis(80)).await;
    let hp_after_pearl = handle.get_player(u_189).unwrap().health;
    assert!(
        (hp_after_pearl - 15.0).abs() < 0.01,
        "Ender Pearl landing must deal exactly 5.0 fall damage (20 -> 15), got {hp_after_pearl}"
    );
    assert!(
        handle.get_player(u_189).unwrap().invisible,
        "Ender Pearl fall damage must NOT break active Invisibility!"
    );
    p_189
        .send_position_and_look(cl_x, cl_y, cl_z, 0.0, 0.0, false)
        .await?;
    let _ = p_189.collect_for(Duration::from_millis(80), true).await?;
    let pearl_viols: Vec<_> = violations
        .lock()
        .unwrap()
        .iter()
        .filter(|(u, _, _)| *u == u_189)
        .cloned()
        .collect();
    assert!(
        pearl_viols.is_empty(),
        "Ender Pearl wall clutch must trigger ZERO anticheat violations, got: {pearl_viols:?}"
    );

    // ---- 2D. Bridge Egg continuous trail + sprinting with ZERO Phase AC violations ----
    let egg_x = pad_x + 16;
    let egg_z = pad_z;
    let mut clear_egg_lane = Vec::new();
    for dx in -1..=3 {
        for dz in 0..=22 {
            for y in 75..=86 {
                clear_egg_lane.push((BlockPos::new(egg_x + dx, y, egg_z + dz), BlockState::AIR));
            }
        }
    }
    handle.set_blocks_batch("arena_sunspire", &clear_egg_lane);
    handle.set_block_in(
        "arena_sunspire",
        BlockPos::new(egg_x, pad_y, egg_z),
        BlockState::new(1, 0),
    );
    handle.set_block_in(
        "arena_sunspire",
        BlockPos::new(egg_x + 1, pad_y, egg_z),
        BlockState::new(1, 0),
    );

    let egg_launch = Location::new(egg_x as f64 + 0.5, 81.0, egg_z as f64 + 0.5, 0.0, -4.0, true);
    teleport_and_confirm(&handle, &mut p_189, u_189, egg_launch).await?;
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(344, 1, 0))));
    p_189.send_held_item_change(0).await?;

    // Wait 1.2s to clear teleport exemption so Phase / Fly / Speed AC checks are live while sprinting
    for _ in 0..3 {
        let _ = drain_three(
            &mut p_189,
            &mut p_1122,
            &mut p_1215,
            Duration::from_millis(400),
        )
        .await?;
    }
    violations.lock().unwrap().clear();

    p_189
        .send_use_item(Some(ItemStack::new(344, 1, 0)))
        .await?;
    p_189
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::SpawnObject { kind: 62, .. }).then_some(())
        })
        .await?;

    // Wait 750ms (~15 ticks) for Bridge Egg wool bridge to materialize
    let _ = drain_three(
        &mut p_189,
        &mut p_1122,
        &mut p_1215,
        Duration::from_millis(750),
    )
    .await?;

    // Assert zero thrower suffocation (thrower's feet/head remain AIR)
    assert_eq!(
        handle.get_block_in("arena_sunspire", BlockPos::new(egg_x, pad_y + 1, egg_z)),
        BlockState::AIR,
        "Bridge Egg must never place wool inside thrower's feet"
    );
    assert_eq!(
        handle.get_block_in("arena_sunspire", BlockPos::new(egg_x, pad_y + 2, egg_z)),
        BlockState::AIR,
        "Bridge Egg must never place wool inside thrower's head"
    );
    // Assert continuous wool bridge from z = egg_z + 1 through egg_z + 10 at y = pad_y
    for dz in 1..=10 {
        let b0 = handle
            .get_block_in("arena_sunspire", BlockPos::new(egg_x, pad_y, egg_z + dz))
            .block_id();
        let b1 = handle
            .get_block_in("arena_sunspire", BlockPos::new(egg_x + 1, pad_y, egg_z + dz))
            .block_id();
        assert_eq!(
            (b0, b1),
            (35, 35),
            "Bridge Egg must build a gap-free 2-wide wool bridge at dz={dz}, got ({b0}, {b1})"
        );
    }

    // Sprint across the newly built bridge at realistic 1.8.9 sprint speed (~0.28 blocks/tick)
    let eid_189 = handle.get_player(u_189).unwrap().entity_id;
    p_189
        .send_entity_action(eid_189, EntityActionKind::StartSprinting, 0)
        .await?;
    tokio::time::sleep(Duration::from_millis(55)).await;
    let mut run_z = egg_launch.z;
    for _ in 0..32 {
        run_z += 0.275;
        p_189
            .send_position(egg_launch.x, 81.0, run_z, true)
            .await?;
        let _ = p_189.collect_for(Duration::from_millis(55), true).await?;
    }
    let egg_viols: Vec<_> = violations
        .lock()
        .unwrap()
        .iter()
        .filter(|(u, _, _)| *u == u_189)
        .cloned()
        .collect();
    assert!(
        egg_viols.is_empty(),
        "sprinting along freshly built Bridge Egg wool must trigger ZERO anticheat violations, got: {egg_viols:?}"
    );

    // ---- 2E. Dying mid-flight cancels pending Ender Pearl teleport ----
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(368, 1, 0))));
    p_189.send_held_item_change(0).await?;
    p_189
        .send_position_and_look(egg_launch.x, 81.0, run_z, 0.0, -68.0, true)
        .await?;
    let _ = drain_three(
        &mut p_189,
        &mut p_1122,
        &mut p_1215,
        Duration::from_millis(80),
    )
    .await?;

    p_189
        .send_use_item(Some(ItemStack::new(368, 1, 0)))
        .await?;
    let (pearl2_eid, _) = p_189
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::SpawnObject {
                entity_id,
                kind: 65,
                ..
            } => Some(*entity_id),
            _ => None,
        })
        .await?;

    // Kill player while pearl2 is high in mid-flight
    handle.damage_player(u_189, 100.0, None, DamageCause::Void);
    let mut saw_pearl2_despawn = false;
    let mut saw_late_portal = false;
    let death_pkts = p_189.collect_for(Duration::from_millis(1200), true).await?;
    for pkt in &death_pkts {
        match pkt {
            PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&pearl2_eid) => {
                saw_pearl2_despawn = true;
            }
            PlayClientbound::SoundEffect { sound_name, .. }
                if sound_name == "mob.endermen.portal" =>
            {
                saw_late_portal = true;
            }
            _ => {}
        }
    }
    assert!(
        saw_pearl2_despawn,
        "dying mid-flight must immediately despawn pending Ender Pearl {pearl2_eid:?}"
    );
    assert!(
        !saw_late_portal,
        "dying mid-flight must cancel pending Ender Pearl teleport (no portal sound)"
    );

    p_189.disconnect().await?;
    p_1122.disconnect().await?;
    p_1215.disconnect().await?;
    server.shutdown();
    Ok(())
}

/// 3. Authentic 1.8.9 PvP hurt i-frames & `EntityStatus(2)` red flash, W-tap sprint knockback
///    & sprint reset, Diamond Axe damage, 1.8.9 Sword Blocking & Armor defense, Jump Boost V
///    32-tick drink & zero fall damage, Golden Apple 32-tick eat + Absorption yellow hearts
///    + Regen II, and Heal Pool upgrade particles/healing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pvp_1_8_9_iframes_redflash_wtap_block_armor_jumpv_gapple_regen_e2e() -> anyhow::Result<()>
{
    let cfgs = prepare_test_configs(60)?;
    let srv_cfg = base_server_config(&cfgs.plugins_dir, false);

    let lobby_plugin = LobbyPlugin::with_config_path(cfgs.lobby_toml.clone());
    let bw_plugin = BedwarsPlugin::with_config_root(cfgs.root.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let (mut p_189, _) = login_wait_lobby(addr, ProtocolVersion::V1_8_9, "PvpLegacy").await?;
    let (mut p_1215, _) = login_wait_lobby(addr, ProtocolVersion::V1_21_5, "PvpModern").await?;

    let u_189 = p_189.uuid().expect("1.8.9 uuid");
    let u_1215 = p_1215.uuid().expect("1.21.5 uuid");

    let lh_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;

    bw_api.join_arena(u_189, "sunspire")?;
    bw_api.join_arena(u_1215, "sunspire")?;
    wait_pos_near(&mut p_189, lh_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_1215, lh_cfg.waiting_lobby.y).await?;

    bw_api.force_start("sunspire")?;
    wait_pos_near(&mut p_189, 65.0).await?;
    wait_pos_near(&mut p_1215, 65.0).await?;

    let pad_x = -34_i32;
    let pad_y = 80_i32;
    let pad_z = -52_i32;
    build_sky_pad(
        &handle,
        "arena_sunspire",
        pad_x - 3,
        pad_x + 4,
        pad_y,
        pad_z - 3,
        pad_z + 8,
    );

    let att_loc = Location::new(pad_x as f64 + 0.5, 81.0, pad_z as f64 + 0.5, 0.0, 0.0, true);
    let vic_loc = Location::new(
        pad_x as f64 + 0.5,
        81.0,
        pad_z as f64 + 2.5,
        180.0,
        0.0,
        true,
    );
    teleport_and_confirm(&handle, &mut p_189, u_189, att_loc).await?;
    teleport_and_confirm(&handle, &mut p_1215, u_1215, vic_loc).await?;

    let eid_189 = handle.get_player(u_189).unwrap().entity_id;
    let eid_1215 = handle.get_player(u_1215).unwrap().entity_id;

    clear_armor(&handle, u_189);
    clear_armor(&handle, u_1215);
    handle.set_health(u_189, 20.0, 16);
    handle.set_health(u_1215, 20.0, 16);

    // ---- 3A. Hurt I-Frames & EntityStatus(2) Red Flash ----
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(268, 1, 0)))); // Wood sword = 5.0
    p_189.send_held_item_change(0).await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(600)).await?;

    // 4 rapid attacks within 90ms (strictly < 120ms) -> victim must lose HP ONLY ONCE!
    for idx in 0..4 {
        p_189
            .send_use_entity(eid_1215, UseEntityAction::Attack)
            .await?;
        if idx < 3 {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
    let (iframe_189, iframe_1215) =
        drain_two(&mut p_189, &mut p_1215, Duration::from_millis(120)).await?;
    let hp_after_burst = handle.get_player(u_1215).unwrap().health;
    assert!(
        (hp_after_burst - 15.0).abs() < 0.01,
        "4 hits within 120ms must only deal 1x Wood Sword damage (20 -> 15), got hp={hp_after_burst}"
    );
    let red_flash_count_189 = iframe_189
        .iter()
        .filter(|p| {
            matches!(
                p,
                PlayClientbound::EntityStatus {
                    entity_id,
                    status: 2
                } if *entity_id == eid_1215
            )
        })
        .count();
    assert_eq!(
        red_flash_count_189, 1,
        "1.8.9 must receive exactly 1 EntityStatus(2) red flash during 4-hit i-frame burst"
    );
    assert!(
        iframe_1215.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityStatus {
                entity_id,
                status: 2
            } if *entity_id == eid_1215
        )),
        "victim 1.21.5 must also receive EntityStatus(2)"
    );

    // Wait > 10 ticks (560ms) -> next hit deals damage cleanly!
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(560)).await?;
    p_189
        .send_use_entity(eid_1215, UseEntityAction::Attack)
        .await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(100)).await?;
    let hp_after_cooldown = handle.get_player(u_1215).unwrap().health;
    assert!(
        (hp_after_cooldown - 10.0).abs() < 0.01,
        "attack after > 560ms i-frame expiry must deal clean 5.0 damage (15 -> 10), got {hp_after_cooldown}"
    );

    // ---- 3B. W-Tap Sprint Knockback & Sprint Reset ----
    handle.set_health(u_1215, 20.0, 16);
    assert!(handle.set_player_slot(u_189, 36, None)); // Bare fist so pure sprint KB
    p_189.send_held_item_change(0).await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(560)).await?;

    p_189
        .send_entity_action(eid_189, EntityActionKind::StartSprinting, 0)
        .await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(80)).await?;

    p_189
        .send_use_entity(eid_1215, UseEntityAction::Attack)
        .await?;
    let (wtap_189, wtap_1215) =
        drain_two(&mut p_189, &mut p_1215, Duration::from_millis(200)).await?;

    let sprint_kb = wtap_1215
        .iter()
        .find_map(|p| match p {
            PlayClientbound::EntityVelocity {
                entity_id,
                velocity_x,
                velocity_z,
                ..
            } if *entity_id == eid_1215 => Some(f64::from(*velocity_x).hypot(f64::from(*velocity_z))),
            _ => None,
        })
        .expect("victim must receive EntityVelocity on sprint attack");
    assert!(
        sprint_kb > 5000.0,
        "sprint attack knockback horizontal magnitude must exceed 5000, got {sprint_kb:.1}"
    );
    let saw_sprint_cleared = wtap_189.iter().any(|p| match p {
        PlayClientbound::EntityMetadata {
            entity_id,
            metadata,
        } if *entity_id == eid_189 => matches!(
            metadata.get(0),
            Some(MetadataValue::Byte(flags)) if (*flags as u8 & entity_flags::SPRINTING) == 0
        ),
        _ => false,
    });
    assert!(
        saw_sprint_cleared,
        "W-tap sprint hit must clear attacker's sprint metadata bit (0x08)"
    );

    // ---- 3C. Diamond Axe (279) ~7.0 Damage, 1.8.9 Sword Blocking (~50%), & Armor Defense ----
    handle.set_health(u_1215, 20.0, 16);
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(279, 1, 0)))); // Diamond Axe = 7.0
    p_189.send_held_item_change(0).await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(560)).await?;

    p_189
        .send_use_entity(eid_1215, UseEntityAction::Attack)
        .await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(100)).await?;
    let hp_after_axe = handle.get_player(u_1215).unwrap().health;
    assert!(
        (hp_after_axe - 13.0).abs() < 0.01,
        "Diamond Axe (279) must deal 7.0 base damage (20 -> 13, not 1.0!), got hp={hp_after_axe}"
    );

    // 1.8.9 Sword Blocking with Iron Sword (267): (7.0 + 1.0) * 0.5 = 4.0 damage (~43-50% reduction)
    handle.set_health(u_1215, 20.0, 16);
    assert!(handle.set_player_slot(u_1215, 36, Some(ItemStack::new(267, 1, 0))));
    p_1215.send_held_item_change(0).await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(560)).await?;

    p_1215
        .send_use_item(Some(ItemStack::new(267, 1, 0)))
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    p_189
        .send_use_entity(eid_1215, UseEntityAction::Attack)
        .await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(100)).await?;
    let hp_after_block = handle.get_player(u_1215).unwrap().health;
    assert!(
        (hp_after_block - 16.0).abs() < 0.01,
        "1.8.9 sword blocking must reduce 7.0 Diamond Axe hit to 4.0 (20 -> 16), got hp={hp_after_block}"
    );

    // Release sword block and verify full Iron Armor (15 points = 60% reduction: 7.0 * 0.4 = 2.8 dmg)
    p_1215
        .send_digging(5, BlockPos::new(0, 0, 0), 0)
        .await?;
    handle.set_health(u_1215, 20.0, 16);
    handle.set_player_slot(u_1215, 5, Some(ItemStack::new(306, 1, 0)));
    handle.set_player_slot(u_1215, 6, Some(ItemStack::new(307, 1, 0)));
    handle.set_player_slot(u_1215, 7, Some(ItemStack::new(308, 1, 0)));
    handle.set_player_slot(u_1215, 8, Some(ItemStack::new(309, 1, 0)));
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(560)).await?;

    p_189
        .send_use_entity(eid_1215, UseEntityAction::Attack)
        .await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(100)).await?;
    let hp_after_armor = handle.get_player(u_1215).unwrap().health;
    assert!(
        (hp_after_armor - 17.2).abs() < 0.05,
        "Full Iron Armor (15 pts = 60% reduction) must reduce 7.0 to 2.8 (hp ~17.2), got {hp_after_armor}"
    );
    clear_armor(&handle, u_1215);

    // ---- 3D. Jump Boost V (373:8203) 32-Tick Drink & Zero Fall Damage on 5.5-Block Jump ----
    handle.set_health(u_189, 20.0, 16);
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(373, 1, 8203))));
    p_189.send_held_item_change(0).await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(80)).await?;

    p_189
        .send_use_item(Some(ItemStack::new(373, 1, 8203)))
        .await?;
    let (jump_pkts, _) = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(1850)).await?;
    assert!(
        jump_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityStatus {
                entity_id,
                status: 9
            } if *entity_id == eid_189
        )),
        "Jump V potion drink must emit EntityStatus(9) after 32 ticks"
    );
    assert!(
        jump_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEffect {
                entity_id,
                effect_id: 8,
                amplifier: 4,
                ..
            } if *entity_id == eid_189
        )),
        "Jump V potion must apply EntityEffect(id=8, amp=4)"
    );

    // Simulate a 5.5-block jump peak (81.0 -> 86.5 -> 83.5 -> land 81.0) on flat stone
    p_189.send_position(att_loc.x, 86.5, att_loc.z, false).await?;
    tokio::time::sleep(Duration::from_millis(55)).await;
    p_189.send_position(att_loc.x, 83.5, att_loc.z, false).await?;
    tokio::time::sleep(Duration::from_millis(55)).await;
    p_189.send_position(att_loc.x, 81.0, att_loc.z, true).await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(120)).await?;
    assert_eq!(
        handle.get_player(u_189).unwrap().health,
        20.0,
        "Jump Boost V must prevent ALL fall damage on a 5.5-block flat jump"
    );

    // ---- 3E. Golden Apple 32-Tick Eat + Real Absorption Yellow Hearts + Regen II + Heal Pool ----
    handle.set_health(u_189, 10.0, 16); // food=16 isolates Regen II from natural regen
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(322, 1, 0))));
    p_189.send_held_item_change(0).await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(80)).await?;

    p_189
        .send_use_item(Some(ItemStack::new(322, 1, 0)))
        .await?;
    // At t = 200ms, Golden Apple is still mid-eat: NO instant +4 HP spam!
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(200)).await?;
    assert_eq!(
        handle.get_player(u_189).unwrap().health,
        10.0,
        "Golden Apple must NOT grant instant health at t=200ms (must wait 32 ticks)"
    );

    // Collect remaining ~1.7s for 32-tick eat completion
    let (gapple_pkts, _) = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(1700)).await?;
    assert!(
        gapple_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityStatus {
                entity_id,
                status: 9
            } if *entity_id == eid_189
        )),
        "Golden Apple finish must emit EntityStatus(9)"
    );
    assert!(
        gapple_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEffect {
                entity_id,
                effect_id: 10,
                amplifier: 1,
                ..
            } if *entity_id == eid_189
        )),
        "Golden Apple must apply Regen II (effect 10, amp 1)"
    );
    assert!(
        gapple_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityEffect {
                entity_id,
                effect_id: 22,
                amplifier: 0,
                ..
            } if *entity_id == eid_189
        )),
        "Golden Apple must apply Absorption I (effect 22, amp 0)"
    );
    let saw_absorption_meta = gapple_pkts.iter().any(|p| match p {
        PlayClientbound::EntityMetadata {
            entity_id,
            metadata,
        } if *entity_id == eid_189 => matches!(
            metadata.get(17),
            Some(MetadataValue::Float(v)) if (*v - 4.0).abs() < 0.01
        ),
        _ => false,
    });
    assert!(
        saw_absorption_meta,
        "Golden Apple must broadcast EntityMetadata index 17 absorption = 4.0 yellow hearts"
    );

    // Deal 3.0 melee damage (Wooden Pickaxe 270 = 3.0 base dmg) -> fully shielded by 4.0 Absorption!
    assert!(handle.set_player_slot(u_1215, 36, Some(ItemStack::new(270, 1, 0))));
    p_1215.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    let hp_before_abs_hit = handle.get_player(u_189).unwrap().health;
    p_1215
        .send_use_entity(eid_189, UseEntityAction::Attack)
        .await?;
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(120)).await?;
    let hp_after_abs_hit = handle.get_player(u_189).unwrap().health;
    assert!(
        hp_after_abs_hit >= hp_before_abs_hit,
        "3.0 melee damage must be absorbed by 4.0 Absorption hearts (before={hp_before_abs_hit}, after={hp_after_abs_hit})"
    );

    // Wait 1.6s -> Regen II (+1 HP every 25 ticks = 1.25s) must actually increase server-side health!
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(1600)).await?;
    let hp_after_regen2 = handle.get_player(u_189).unwrap().health;
    assert!(
        hp_after_regen2 > hp_after_abs_hit,
        "Regen II must increase server-side health (before={hp_after_abs_hit}, after={hp_after_regen2})"
    );

    // Heal Pool upgrade: emit HAPPY_VILLAGER (21) particles & heal teammate at own base!
    handle.remove_potion_effect(u_189, 10);
    let team_189 = bw_api.player_team(u_189).expect("1.8.9 team");
    let own_spawn = bw_api
        .arena_team_spawns("sunspire")
        .into_iter()
        .find(|(c, _, _)| *c == team_189)
        .map(|(_, s, _)| s)
        .expect("own spawn");
    teleport_and_confirm(&handle, &mut p_189, u_189, own_spawn).await?;
    handle.set_health(u_189, 12.0, 16);
    let _ = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(100)).await?;

    assert!(bw_api.set_team_upgrade_level("sunspire", team_189, "heal_pool", 1));
    let mut saw_happy_villager = false;
    let mut saw_heal_pool_regen = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let (hp_pkts, _) = drain_two(&mut p_189, &mut p_1215, Duration::from_millis(350)).await?;
        for pkt in &hp_pkts {
            match pkt {
                PlayClientbound::Particle {
                    particle_id: 21, ..
                } => saw_happy_villager = true,
                PlayClientbound::EntityEffect {
                    entity_id,
                    effect_id: 10,
                    amplifier: 0,
                    ..
                } if *entity_id == eid_189 => saw_heal_pool_regen = true,
                _ => {}
            }
        }
        if saw_happy_villager
            && saw_heal_pool_regen
            && handle.get_player(u_189).unwrap().health > 12.0
        {
            break;
        }
    }
    assert!(
        saw_happy_villager,
        "Heal Pool upgrade must emit HAPPY_VILLAGER (21) particles around team base"
    );
    assert!(
        saw_heal_pool_regen,
        "Heal Pool upgrade must apply Regeneration I (effect 10, amp 0) to defender at base"
    );
    assert!(
        handle.get_player(u_189).unwrap().health > 12.0,
        "Heal Pool must heal defender's server-side health above 12.0, got {}",
        handle.get_player(u_189).unwrap().health
    );

    p_189.disconnect().await?;
    p_1215.disconnect().await?;
    server.shutdown();
    Ok(())
}

/// 4. Own Chest + Fireball safety, Bedbug & Dream Defender AI + killable mobs, progressive
///    Pop-Up Tower, Water flow + Sponge auto-remove + Empty Bucket scoop, remote `/bw shop`
///    rejection, hotbar number-key buy + in-place `WindowItems` refresh without a 2nd `OpenWindow`,
///    & drop/armor lock across `1.8.9` and `26.4`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bedbug_golem_ai_popup_tower_water_sponge_shop_ux_and_chest_safety_e2e(
) -> anyhow::Result<()> {
    let cfgs = prepare_test_configs(60)?;
    let srv_cfg = base_server_config(&cfgs.plugins_dir, false);

    let lobby_plugin = LobbyPlugin::with_config_path(cfgs.lobby_toml.clone());
    let bw_plugin = BedwarsPlugin::with_config_root(cfgs.root.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let (mut p_189, _) = login_wait_lobby(addr, ProtocolVersion::V1_8_9, "UtilLegacy").await?;
    let (mut p_264, _) = login_wait_lobby(addr, ProtocolVersion::V26_4, "UtilFuture").await?;

    let u_189 = p_189.uuid().expect("1.8.9 uuid");
    let u_264 = p_264.uuid().expect("26.4 uuid");

    let lh_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;

    bw_api.join_arena(u_189, "sunspire")?;
    bw_api.join_arena(u_264, "sunspire")?;
    wait_pos_near(&mut p_189, lh_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_264, lh_cfg.waiting_lobby.y).await?;

    bw_api.force_start("sunspire")?;
    wait_pos_near(&mut p_189, 65.0).await?;
    wait_pos_near(&mut p_264, 65.0).await?;

    let team_189 = bw_api.player_team(u_189).expect("1.8.9 team");
    let own_team_cfg = lh_cfg
        .teams
        .iter()
        .find(|t| t.color == team_189)
        .expect("own team config");
    let own_spawn = own_team_cfg.spawn.to_location();

    // ---- 4A. Own Chest + Fireball Safety ----
    // Locate the real team chest near own_spawn in arena_sunspire
    let base_bp = own_spawn.block_pos();
    let mut chest_pos = None;
    'find_chest: for dy in -2..=3 {
        for dx in -12..=12 {
            for dz in -12..=12 {
                let bp = BlockPos::new(base_bp.x + dx, base_bp.y + dy, base_bp.z + dz);
                if matches!(
                    handle.get_block_in("arena_sunspire", bp).block_id(),
                    54 | 146
                ) {
                    chest_pos = Some(bp);
                    break 'find_chest;
                }
            }
        }
    }
    let chest_pos = chest_pos.unwrap_or_else(|| {
        let fallback = BlockPos::new(base_bp.x + 2, base_bp.y, base_bp.z);
        handle.set_block_in("arena_sunspire", fallback, BlockState::new(54, 2));
        fallback
    });
    // Ensure player is within 6.5 blocks of own team chest
    let chest_loc = Location::new(
        chest_pos.x as f64 + 0.5,
        chest_pos.y as f64,
        chest_pos.z as f64 + 0.5,
        0.0,
        0.0,
        true,
    );
    if own_spawn.distance_squared(&chest_loc) > 30.0 {
        let stand = Location::new(
            chest_pos.x as f64 + 0.5,
            chest_pos.y as f64 + 1.0,
            chest_pos.z as f64 + 0.5,
            0.0,
            0.0,
            true,
        );
        teleport_and_confirm(&handle, &mut p_189, u_189, stand).await?;
    }

    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(385, 2, 0))));
    p_189.send_held_item_change(0).await?;
    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(80)).await?;

    p_189
        .send_block_placement(
            chest_pos,
            Direction::Up.to_u8() as i8,
            Some(ItemStack::new(385, 2, 0)),
            8,
            8,
            8,
        )
        .await?;
    let (chest_pkts, _) = drain_two(&mut p_189, &mut p_264, Duration::from_millis(300)).await?;
    let chest_win_id = chest_pkts
        .iter()
        .find_map(|p| match p {
            PlayClientbound::OpenWindow { window_id, .. } => Some(*window_id),
            _ => None,
        })
        .expect("right-clicking own team chest while holding Fireball must open chest GUI");
    assert!(
        !chest_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::SpawnObject { kind: 63, .. } | PlayClientbound::Explosion { .. }
        )),
        "opening own team chest while holding Fireball must NOT launch a Fireball!"
    );
    assert_eq!(
        handle.get_player_slot(u_189, 36).map(|s| s.count),
        Some(2),
        "Fireball stack must NOT be consumed when opening own chest"
    );
    p_189.send_close_window(chest_win_id).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;

    // ---- 4B. Bedbug (332) & Dream Defender (383:99) AI + Killable Mobs ----
    let pad_x = -34_i32;
    let pad_y = 80_i32;
    let pad_z = -52_i32;
    build_sky_pad(
        &handle,
        "arena_sunspire",
        pad_x - 4,
        pad_x + 14,
        pad_y,
        pad_z - 4,
        pad_z + 16,
    );

    let throw_loc = Location::new(pad_x as f64 + 0.5, 81.0, pad_z as f64 + 0.5, 0.0, 28.0, true);
    let enemy_loc = Location::new(
        pad_x as f64 + 2.5,
        81.0,
        pad_z as f64 + 3.5,
        180.0,
        0.0,
        true,
    );
    teleport_and_confirm(&handle, &mut p_189, u_189, throw_loc).await?;
    teleport_and_confirm(&handle, &mut p_264, u_264, enemy_loc).await?;

    // Bedbug throw -> Snowball SpawnObject(61) -> lands & spawns Silverfish SpawnMob(60)
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(332, 1, 0))));
    p_189.send_held_item_change(0).await?;
    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(80)).await?;

    p_189
        .send_use_item(Some(ItemStack::new(332, 1, 0)))
        .await?;
    let mut saw_snowball = false;
    let mut sf_eid = None;
    p_189
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::SpawnObject { kind: 61, .. } => saw_snowball = true,
                PlayClientbound::SpawnMob {
                    entity_id,
                    mob_type: 60,
                    ..
                } => sf_eid = Some(*entity_id),
                _ => {}
            }
            (saw_snowball && sf_eid.is_some()).then_some(())
        })
        .await?;
    let sf_eid = sf_eid.expect("Bedbug snowball impact must spawn Silverfish (60)");

    // Enemy (26.4) attacks Silverfish via UseEntity(Attack) with Iron Sword until dead
    assert!(handle.set_player_slot(u_264, 36, Some(ItemStack::new(267, 1, 0))));
    p_264.send_held_item_change(0).await?;
    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(80)).await?;

    // Send 2 rapid hits 80ms apart: 10-tick (500ms) i-frames must prevent the 2nd spam hit from
    // insta-killing the Silverfish (8 HP vs 6.0 Iron Sword damage).
    for _ in 0..2 {
        p_264.send_use_entity(sf_eid, UseEntityAction::Attack).await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    let (sf_spam_189, _) = drain_two(&mut p_189, &mut p_264, Duration::from_millis(160)).await?;
    assert!(
        sf_spam_189.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityStatus {
                entity_id,
                status: 2
            } if *entity_id == sf_eid
        )),
        "first attack on Silverfish must emit EntityStatus(2) hurt"
    );
    assert!(
        !sf_spam_189.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityStatus {
                entity_id,
                status: 3
            } if *entity_id == sf_eid
        )) && !sf_spam_189.iter().any(|p| matches!(
            p,
            PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&sf_eid)
        )),
        "2nd spam hit within 10-tick (500ms) i-frames must NOT insta-kill Silverfish"
    );

    // Wait past the 10-tick (500ms) invulnerability window, then deliver the killing blow
    tokio::time::sleep(Duration::from_millis(550)).await;
    p_264.send_use_entity(sf_eid, UseEntityAction::Attack).await?;
    let (sf_kill_189, _) = drain_two(&mut p_189, &mut p_264, Duration::from_millis(250)).await?;
    assert!(
        sf_kill_189.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityStatus {
                entity_id,
                status: 3
            } if *entity_id == sf_eid
        )),
        "killing Silverfish after i-frames must emit EntityStatus(3) death"
    );
    assert!(
        sf_kill_189.iter().any(|p| matches!(
            p,
            PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&sf_eid)
        )),
        "killing Silverfish after i-frames must broadcast DestroyEntities"
    );

    // Dream Defender (383:99) -> spawns Iron Golem (99) & attacks nearby enemy with EntityStatus(4) + mob.irongolem.throw
    let golem_target_loc = Location::new(
        pad_x as f64 + 0.5,
        81.0,
        pad_z as f64 + 3.0,
        180.0,
        0.0,
        true,
    );
    teleport_and_confirm(&handle, &mut p_264, u_264, golem_target_loc).await?;
    handle.set_health(u_264, 20.0, 20);
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(383, 1, 99))));
    p_189.send_held_item_change(0).await?;
    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(600)).await?;

    p_189
        .send_block_placement(
            BlockPos::new(pad_x, pad_y, pad_z + 2),
            Direction::Up.to_u8() as i8,
            Some(ItemStack::new(383, 1, 99)),
            8,
            8,
            8,
        )
        .await?;

    let mut golem_eid: Option<EntityId> = None;
    let mut saw_golem_throw_status = false;
    let mut saw_golem_throw_sound = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let (g_189, _) = drain_two(&mut p_189, &mut p_264, Duration::from_millis(200)).await?;
        for pkt in &g_189 {
            match pkt {
                PlayClientbound::SpawnMob {
                    entity_id,
                    mob_type: 99,
                    ..
                } => golem_eid = Some(*entity_id),
                PlayClientbound::EntityStatus {
                    entity_id,
                    status: 4,
                } if Some(*entity_id) == golem_eid => saw_golem_throw_status = true,
                PlayClientbound::SoundEffect { sound_name, .. }
                    if sound_name == "mob.irongolem.throw" =>
                {
                    saw_golem_throw_sound = true
                }
                _ => {}
            }
        }
        if golem_eid.is_some() && saw_golem_throw_status && saw_golem_throw_sound {
            break;
        }
    }
    assert!(
        golem_eid.is_some(),
        "Dream Defender (383:99) must spawn Iron Golem (99)"
    );
    assert!(
        saw_golem_throw_status && saw_golem_throw_sound,
        "Iron Golem must attack nearby enemy with EntityStatus(4) + mob.irongolem.throw"
    );
    assert!(
        handle.get_player(u_264).unwrap().health < 20.0,
        "Iron Golem attack must damage enemy player"
    );

    // Move enemy safely away from the Iron Golem
    let mid_loc = Location::new(3.5, 66.0, 0.5, 0.0, 0.0, true);
    teleport_and_confirm(&handle, &mut p_264, u_264, mid_loc).await?;

    // ---- 4C. Pop-Up Tower (54), Water Flow (326), Sponge (19) Auto-Remove, & Empty Bucket (325 -> 326) ----
    let tower_x = pad_x + 8;
    let tower_z = pad_z + 2;
    let tower_stand = Location::new(tower_x as f64 + 0.5, 81.0, pad_z as f64 + 0.5, 0.0, 25.0, true);
    teleport_and_confirm(&handle, &mut p_189, u_189, tower_stand).await?;
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(54, 1, 0))));
    p_189.send_held_item_change(0).await?;
    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(80)).await?;

    p_189
        .place_block_at(
            BlockPos::new(tower_x, pad_y, tower_z),
            Direction::Up.to_u8() as i8,
            54,
            0,
        )
        .await?;

    let count_tower_blocks = |h: &Arc<dyn ServerHandle>| -> (usize, usize) {
        let mut wool = 0usize;
        let mut ladder = 0usize;
        for dx in -2..=2 {
            for dy in 1..=6 {
                for dz in 0..=4 {
                    match h
                        .get_block_in(
                            "arena_sunspire",
                            BlockPos::new(tower_x + dx, pad_y + dy, tower_z + dz),
                        )
                        .block_id()
                    {
                        35 => wool += 1,
                        65 => ladder += 1,
                        _ => {}
                    }
                }
            }
        }
        (wool, ladder)
    };

    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_ne!(
        handle
            .get_block_in("arena_sunspire", BlockPos::new(tower_x, pad_y + 1, tower_z))
            .block_id(),
        54,
        "Pop-Up Tower must NOT leave a static chest block"
    );
    let (early_wool, early_ladder) = count_tower_blocks(&handle);
    let early_total = early_wool + early_ladder;

    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(2100)).await?;
    let (final_wool, final_ladder) = count_tower_blocks(&handle);
    let final_total = final_wool + final_ladder;
    assert!(
        early_total > 0 && final_total > early_total + 15,
        "Pop-Up Tower must build progressively across multiple ticks (early={early_total}, final={final_total})"
    );
    assert!(
        final_wool >= 40 && final_ladder >= 4,
        "Pop-Up Tower must build full wool walls + ladder column (wool={final_wool}, ladder={final_ladder})"
    );

    // Water Bucket (326) flow + Sponge (19) absorption & 20-tick auto-removal
    let w_x = pad_x;
    let w_z = pad_z + 10;
    let w_stand = Location::new(w_x as f64 - 2.5, 81.0, w_z as f64 + 0.5, -90.0, 20.0, true);
    teleport_and_confirm(&handle, &mut p_189, u_189, w_stand).await?;
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(326, 1, 0))));
    assert!(handle.set_player_slot(u_189, 37, Some(ItemStack::new(19, 1, 0))));
    p_189.send_held_item_change(0).await?;
    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(80)).await?;

    let w_src = BlockPos::new(w_x, pad_y + 1, w_z);
    let w_flow_e = BlockPos::new(w_x + 1, pad_y + 1, w_z);
    let w_flow_n = BlockPos::new(w_x, pad_y + 1, w_z - 1);
    p_189
        .send_block_placement(
            BlockPos::new(w_x, pad_y, w_z),
            Direction::Up.to_u8() as i8,
            Some(ItemStack::new(326, 1, 0)),
            8,
            8,
            8,
        )
        .await?;
    // Wait ~550ms for bounded 4 Hz water spread
    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(550)).await?;
    assert_eq!(
        handle.get_block_in("arena_sunspire", w_src).block_id(),
        9,
        "Water source (9) must be placed"
    );
    assert_eq!(
        handle.get_block_in("arena_sunspire", w_flow_e).block_id(),
        8,
        "Water must spread horizontally into neighboring air block (8)"
    );
    assert_eq!(
        handle.get_block_in("arena_sunspire", w_flow_n).block_id(),
        8,
        "Water must spread horizontally in all cardinal directions"
    );
    assert_eq!(
        handle.get_player_slot(u_189, 36).map(|s| s.item_id),
        Some(325),
        "Water Bucket (326) must become Empty Bucket (325)"
    );

    // Place Sponge (19) -> absorbs water AND auto-removes to AIR after ~1.1s (20 ticks)
    p_189.send_held_item_change(1).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    let sponge_pos = BlockPos::new(w_x + 2, pad_y + 1, w_z);
    p_189
        .place_block_at(
            BlockPos::new(w_x + 2, pad_y, w_z),
            Direction::Up.to_u8() as i8,
            19,
            0,
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        handle.get_block_in("arena_sunspire", sponge_pos).block_id(),
        19,
        "Sponge must appear initially on placement"
    );
    assert_eq!(
        handle.get_block_in("arena_sunspire", w_src),
        BlockState::AIR,
        "Sponge must absorb water source"
    );
    assert_eq!(
        handle.get_block_in("arena_sunspire", w_flow_e),
        BlockState::AIR,
        "Sponge must absorb flowing water"
    );
    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(1250)).await?;
    assert_eq!(
        handle.get_block_in("arena_sunspire", sponge_pos),
        BlockState::AIR,
        "Sponge must auto-remove back to AIR after 20 ticks (~1.0s)"
    );

    // Place another water source and scoop it back with Empty Bucket (325 -> 326)
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(326, 1, 0))));
    p_189.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    p_189
        .send_block_placement(
            BlockPos::new(w_x, pad_y, w_z),
            Direction::Up.to_u8() as i8,
            Some(ItemStack::new(326, 1, 0)),
            8,
            8,
            8,
        )
        .await?;
    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(350)).await?;
    assert_eq!(handle.get_block_in("arena_sunspire", w_src).block_id(), 9);
    assert_eq!(
        handle.get_player_slot(u_189, 36).map(|s| s.item_id),
        Some(325)
    );

    // Scoop water source with Empty Bucket (325)
    p_189
        .send_block_placement(
            BlockPos::new(w_x, pad_y, w_z),
            Direction::Up.to_u8() as i8,
            Some(ItemStack::new(325, 1, 0)),
            8,
            8,
            8,
        )
        .await?;
    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(150)).await?;
    assert_eq!(
        handle.get_player_slot(u_189, 36).map(|s| s.item_id),
        Some(326),
        "scooping placed water with Empty Bucket (325) must restore Water Bucket (326)"
    );
    assert_eq!(
        handle.get_block_in("arena_sunspire", w_src),
        BlockState::AIR,
        "scooped water source must return to AIR"
    );
    assert_eq!(
        handle.get_block_in("arena_sunspire", w_flow_e),
        BlockState::AIR,
        "unfed flowing water must drain back to AIR after source is scooped"
    );

    // ---- 4D. Remote /bw shop Rejection, Near-NPC Hotbar Key Buy + In-Place Refresh, & Drop/Armor Lock ----
    // 1. Remote /bw shop at mid (non-OP) must be REJECTED
    teleport_and_confirm(&handle, &mut p_189, u_189, mid_loc).await?;
    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(80)).await?;
    p_189.send_command("bw shop").await?;
    let (remote_pkts, _) = drain_two(&mut p_189, &mut p_264, Duration::from_millis(250)).await?;
    assert!(
        !remote_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::OpenWindow { .. })),
        "remote /bw shop from mid must NOT open the Shop GUI for a non-OP player"
    );
    assert!(
        remote_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("靠近") || message.to_plain_text().contains("8 格")
        )),
        "remote /bw shop must send a distance-rejection chat notice"
    );

    // 2. Move near own Shop NPC, open shop, buy Wool via hotbar key 5 (mode=2, button=4 -> slot 40)
    let npc = own_team_cfg.shop_npc.to_location();
    let near_npc = Location::new(npc.x, npc.y, npc.z + 1.5, 180.0, 0.0, true);
    teleport_and_confirm(&handle, &mut p_189, u_189, near_npc).await?;
    assert!(handle.set_player_slot(u_189, 9, Some(ItemStack::new(265, 16, 0)))); // 16 Iron
    assert!(handle.set_player_slot(u_189, 40, None)); // Hotbar key 5 = slot 40 empty
    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(80)).await?;

    p_189.send_command("bw shop").await?;
    let mut saw_shop_open = false;
    let mut saw_shop_items = false;
    p_189
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::OpenWindow { window_id: 1, .. } => saw_shop_open = true,
                PlayClientbound::WindowItems { window_id: 1, .. } => saw_shop_items = true,
                _ => {}
            }
            (saw_shop_open && saw_shop_items).then_some(())
        })
        .await?;
    let _ = p_189.collect_for(Duration::from_millis(60), true).await?;

    // Buy Wool (slot 19 in Quick Buy, costs 4 Iron) directly into hotbar key 5 (button=4 -> slot 40)
    p_189.send_click_window(1, 19, 4, 1, 2, None).await?;
    let (buy_pkts, _) = drain_two(&mut p_189, &mut p_264, Duration::from_millis(300)).await?;

    let slot40 = handle.get_player_slot(u_189, 40);
    assert_eq!(
        slot40.as_ref().map(|s| (s.item_id, s.count)),
        Some((35, 16)),
        "hotbar number-key buy (mode=2, button=4) must place 16 Wool directly into slot 40, got {slot40:?}"
    );
    assert_eq!(
        count_inventory_item(&handle, u_189, 265),
        12,
        "buying Wool (4 Iron) must deduct 4 from 16 Iron"
    );
    assert!(
        buy_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::SoundEffect { sound_name, .. } if sound_name == "note.pling"
        )),
        "successful shop purchase must play note.pling"
    );
    assert!(
        buy_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::WindowItems { window_id: 1, .. })),
        "shop must refresh in-place via WindowItems after purchase"
    );
    assert!(
        !buy_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::OpenWindow { .. })),
        "in-place shop refresh must NOT emit a second OpenWindow (would recenter cursor!)"
    );
    p_189.send_close_window(1).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;

    // 3. Q-drop lock on Wooden Sword (268) & Compass (345), plus equipped armor click lock (1.8.9 & 26.4)
    assert!(handle.set_player_slot(u_189, 36, Some(ItemStack::new(268, 1, 0))));
    assert!(handle.set_player_slot(u_189, 44, Some(ItemStack::new(345, 1, 0))));
    assert!(handle.set_player_slot(u_264, 36, Some(ItemStack::new(268, 1, 0))));
    let boots_189_before = handle
        .get_player_slot(u_189, 8)
        .expect("1.8.9 must have equipped team boots in slot 8");
    let legs_264_before = handle
        .get_player_slot(u_264, 7)
        .expect("26.4 must have equipped team leggings in slot 7");

    // 1.8.9 Q-drop Wooden Sword
    p_189.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p_189.send_digging(4, BlockPos::new(0, 0, 0), 0).await?;
    // 1.8.9 Q-drop Compass
    p_189.send_held_item_change(8).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p_189.send_digging(4, BlockPos::new(0, 0, 0), 0).await?;
    // 1.8.9 click equipped boots slot 8
    p_189
        .send_click_window(0, 8, 0, 2, 0, Some(boots_189_before.clone()))
        .await?;

    // 26.4 Q-drop Wooden Sword + click equipped leggings slot 7
    p_264.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p_264.send_digging(4, BlockPos::new(0, 0, 0), 0).await?;
    p_264
        .send_click_window(0, 7, 0, 2, 0, Some(legs_264_before.clone()))
        .await?;

    let _ = drain_two(&mut p_189, &mut p_264, Duration::from_millis(200)).await?;
    assert_eq!(
        handle.get_player_slot(u_189, 36).map(|s| s.item_id),
        Some(268),
        "Q-drop on Wooden Sword (268) must be CANCELLED"
    );
    assert_eq!(
        handle.get_player_slot(u_189, 44).map(|s| s.item_id),
        Some(345),
        "Q-drop on Compass (345) must be CANCELLED"
    );
    assert_eq!(
        handle.get_player_slot(u_189, 8),
        Some(boots_189_before),
        "clicking equipped armor slot 8 on 1.8.9 must be CANCELLED"
    );
    assert_eq!(
        handle.get_player_slot(u_264, 36).map(|s| s.item_id),
        Some(268),
        "Q-drop on Wooden Sword (268) on 26.4 must be CANCELLED"
    );
    assert_eq!(
        handle.get_player_slot(u_264, 7),
        Some(legs_264_before),
        "clicking equipped armor slot 7 on 26.4 must be CANCELLED"
    );

    p_189.disconnect().await?;
    p_264.disconnect().await?;
    server.shutdown();
    Ok(())
}
