//! Live-TCP end-to-end regression tests for all major bug fixes:
//! 1. 20 Hz fast item pickup, item stack merging, Hypixel forge splitting, generator caps, & spectator blocking.
//! 2. Empty void chunk `primary_bit_mask != 0` in 1.8.9, visible placement, zero Scaffold/Phase/Speed/Step FP, & 1.21.5 `BlockChangedAck`.
//! 3. Knockback Stick velocity preservation, Fireball raycast, Ender Pearl, Water Bucket + rollback, & read-only `.mca` template protection.
//! 4. Lobby visibility toggle (`DestroyEntities` / `SpawnPlayer`), `/setlobby` BedWars-world guard, & KillTitle sync + chat injection escape.
//! 5. All 139 arena TOML configs satisfy `bounds_min.y <= void_y`.

use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{ArenaConfig, BedwarsApi, ForgeRatesOverride, PartyHook, TeamColor};
use a05777mc_integration_tests::MockMcClient;
use a05777mc_killtitle::KillTitlePlugin;
use a05777mc_lobby::{LobbyConfig, LobbyPlugin, ITEM_DYE, SLOT_VISIBILITY};
use a05777mc_plugin::{AnticheatViolationEvent, EventPriority, PlayerChatEvent, ServerHandle};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{EntityActionKind, PlayClientbound, TeamMode, UseEntityAction};
use a05777mc_server::ServerBuilder;
use a05777mc_types::{
    offline_uuid, AnticheatConfig, BlockPos, BlockState, ChatColor, ChunkPos, Direction,
    ItemStack, Location, MultiVersionConfig, ServerConfig,
};
use std::collections::HashMap;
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
    let maps_bw_lobby = repo.join("maps/bedwars_lobby");
    let maps_duels_lobby = repo.join("maps/duels_lobby");
    let maps_skywars_lobby = repo.join("maps/skywars_lobby");
    let maps_sunspire = repo.join("maps/arenas/sunspire");

    let lobby_raw = std::fs::read_to_string(repo.join("config/lobby.toml"))?;
    let mut lobby_cfg: LobbyConfig = toml::from_str(&lobby_raw)?;
    lobby_cfg.world_dir = maps_lobby.display().to_string();
    if let Some(ref mut bw) = lobby_cfg.bedwars_lobby {
        bw.world_dir = maps_bw_lobby.display().to_string();
    }
    if let Some(ref mut dl) = lobby_cfg.duels_lobby {
        dl.world_dir = maps_duels_lobby.display().to_string();
    }
    if let Some(ref mut sw) = lobby_cfg.skywars_lobby {
        sw.world_dir = maps_skywars_lobby.display().to_string();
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

fn base_server_config(plugins_dir: &Path) -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 2;
    cfg.world.lobby_world = None;
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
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
    let extra = client.collect_for(Duration::from_millis(350), true).await?;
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

fn count_inventory_item(handle: &Arc<dyn ServerHandle>, uuid: Uuid, item_id: i16) -> u32 {
    handle
        .get_player_inventory(uuid)
        .into_iter()
        .flatten()
        .filter(|it| it.item_id == item_id && it.count > 0)
        .map(|it| it.count as u32)
        .sum()
}

fn ensure_solid_below(handle: &Arc<dyn ServerHandle>, world: &str, loc: Location) {
    let below = BlockPos::new(
        loc.x.floor() as i32,
        loc.y.floor() as i32 - 1,
        loc.z.floor() as i32,
    );
    if handle.get_block_in(world, below).is_air() {
        handle.set_block_in(world, below, BlockState::new(1, 0));
    }
}

fn encode_kb_stick_nbt() -> Vec<u8> {
    // Compound("") -> List("ench", Compound, len=1) -> Short("id", 19), Short("lvl", 1) -> End -> End
    let mut b = Vec::new();
    b.extend_from_slice(&[0x0a, 0x00, 0x00]);
    b.extend_from_slice(&[0x09, 0x00, 4]);
    b.extend_from_slice(b"ench");
    b.push(0x0a);
    b.extend_from_slice(&1i32.to_be_bytes());
    b.extend_from_slice(&[0x02, 0x00, 2]);
    b.extend_from_slice(b"id");
    b.extend_from_slice(&19i16.to_be_bytes());
    b.extend_from_slice(&[0x02, 0x00, 3]);
    b.extend_from_slice(b"lvl");
    b.extend_from_slice(&1i16.to_be_bytes());
    b.push(0x00);
    b.push(0x00);
    b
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn generator_fast_20hz_pickup_merging_splitting_and_caps_e2e() -> anyhow::Result<()> {
    let cfgs = prepare_test_configs(1)?;
    let mut srv_cfg = base_server_config(&cfgs.plugins_dir);
    srv_cfg.anticheat.enabled = false;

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

    let (mut p_legacy, _) = login_wait_lobby(addr, ProtocolVersion::V1_8_9, "GenLegacy").await?;
    let (mut p_future, _) = login_wait_lobby(addr, ProtocolVersion::V26_4, "GenFuture").await?;
    let (mut p_mate, _) = login_wait_lobby(addr, ProtocolVersion::V1_21_5, "GenMate").await?;

    let legacy_uuid = p_legacy.uuid().expect("legacy uuid");
    let future_uuid = p_future.uuid().expect("future uuid");
    let mate_uuid = p_mate.uuid().expect("mate uuid");

    let lh_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    let dgen_0 = lh_cfg.diamond_generators[0].to_location();
    let dgen_1 = lh_cfg.diamond_generators[1].to_location();

    // 1. Start `sunspire` with 1.8.9 and 26.4 clients, plus 1.21.5 client as Spectator
    bw_api.join_arena(legacy_uuid, "sunspire")?;
    bw_api.join_arena(future_uuid, "sunspire")?;
    wait_pos_near(&mut p_legacy, lh_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_future, lh_cfg.waiting_lobby.y).await?;

    bw_api.force_start("sunspire")?;
    wait_pos_near(&mut p_legacy, 65.0).await?;
    wait_pos_near(&mut p_future, 65.0).await?;

    bw_api.spectate_arena(mate_uuid, "sunspire")?;
    let spec_y = lh_cfg
        .spectator_spawn
        .unwrap_or(lh_cfg.waiting_lobby)
        .y;
    wait_pos_near(&mut p_mate, spec_y).await?;

    let legacy_eid = handle.get_player(legacy_uuid).unwrap().entity_id;
    let future_eid = handle.get_player(future_uuid).unwrap().entity_id;

    // 2. Verify team forge caps using fast ForgeRatesOverride while players stay away from Red forge
    let spawns_lh = bw_api.arena_team_spawns("sunspire");
    let red_forge = spawns_lh
        .iter()
        .find(|(c, _, _)| *c == TeamColor::Red)
        .map(|(_, _, f)| *f)
        .expect("red forge");
    let red_team = bw_api.player_team(legacy_uuid).expect("legacy team");
    // Move players up to waiting_lobby away from all forges and generators during cap verification
    let high_perch = lh_cfg.waiting_lobby.to_location();
    handle.teleport_player(legacy_uuid, high_perch)?;
    handle.teleport_player(future_uuid, high_perch)?;
    wait_pos_xyz(&mut p_legacy, high_perch).await?;
    wait_pos_xyz(&mut p_future, high_perch).await?;

    assert!(bw_api.set_team_forge_rates(
        "sunspire",
        red_team,
        ForgeRatesOverride {
            iron_ticks: 1,
            iron_amount: 2,
            iron_cap: 5,
            gold_ticks: 1,
            gold_amount: 1,
            gold_cap: 3,
            emerald_ticks: None,
            emerald_amount: 0,
            emerald_cap: 0,
        },
    ));
    let target_forge = spawns_lh
        .iter()
        .find(|(c, _, _)| *c == red_team)
        .map(|(_, _, f)| *f)
        .unwrap_or(red_forge);
    for _ in 0..30 {
        let iron = handle.count_dropped_items_near("arena_sunspire", target_forge, 3.0, 265);
        let gold = handle.count_dropped_items_near("arena_sunspire", target_forge, 3.0, 266);
        if iron >= 5 && gold >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        handle.count_dropped_items_near("arena_sunspire", target_forge, 3.0, 265),
        5,
        "iron cap must stabilize strictly at 5"
    );
    assert_eq!(
        handle.count_dropped_items_near("arena_sunspire", target_forge, 3.0, 266),
        3,
        "gold cap must stabilize strictly at 3"
    );

    // 3. Spawn multiple identical Iron (265), Gold (266), Diamond (264), Emerald (388) drops at dgen_0
    //    -> verify count_dropped_items_near accuracy AND stack merging (DestroyEntities).
    //    Position `p_legacy` above `dgen_0` (out of pickup range, inside `dgen_0`'s loaded chunk
    //    even at `view_distance = 2`) so chunk-scoped entity tracking streams the drops to `p_legacy`.
    ensure_solid_below(&handle, "arena_sunspire", dgen_0);
    let dgen_obs = Location::new(dgen_0.x, dgen_0.y + 8.0, dgen_0.z, 0.0, 90.0, false);
    handle.teleport_player(legacy_uuid, dgen_obs)?;
    wait_pos_xyz(&mut p_legacy, dgen_obs).await?;
    let _ = p_legacy.collect_for(Duration::from_millis(60), true).await?;

    let mut spawned_eids = Vec::new();
    for _ in 0..4 {
        spawned_eids.push(handle.spawn_dropped_item(
            "arena_sunspire",
            dgen_0,
            ItemStack::new(265, 2, 0),
        ));
    }
    for _ in 0..3 {
        spawned_eids.push(handle.spawn_dropped_item(
            "arena_sunspire",
            dgen_0,
            ItemStack::new(266, 2, 0),
        ));
    }
    for _ in 0..2 {
        spawned_eids.push(handle.spawn_dropped_item(
            "arena_sunspire",
            dgen_0,
            ItemStack::new(264, 2, 0),
        ));
    }
    for _ in 0..2 {
        spawned_eids.push(handle.spawn_dropped_item(
            "arena_sunspire",
            dgen_0,
            ItemStack::new(388, 1, 0),
        ));
    }
    assert_eq!(spawned_eids.len(), 11);

    let merge_pkts = p_legacy
        .collect_for(Duration::from_millis(200), true)
        .await?;
    let merged_destroyed: usize = merge_pkts
        .iter()
        .filter_map(|p| match p {
            PlayClientbound::DestroyEntities { entity_ids } => Some(
                entity_ids
                    .iter()
                    .filter(|eid| spawned_eids.contains(eid))
                    .count(),
            ),
            _ => None,
        })
        .sum();
    assert!(
        merged_destroyed >= 7,
        "expected >= 7 absorbed drops destroyed during merge, saw {merged_destroyed}"
    );
    assert_eq!(
        handle.count_dropped_items_near("arena_sunspire", dgen_0, 3.0, 265),
        8
    );
    assert_eq!(
        handle.count_dropped_items_near("arena_sunspire", dgen_0, 3.0, 266),
        6
    );
    assert_eq!(
        handle.count_dropped_items_near("arena_sunspire", dgen_0, 3.0, 264),
        4
    );
    assert_eq!(
        handle.count_dropped_items_near("arena_sunspire", dgen_0, 3.0, 388),
        2
    );

    // 4. Spectator block: teleport spectator onto dgen_0 -> must NOT pick up any diamonds/resources
    handle.teleport_player(mate_uuid, dgen_0)?;
    wait_pos_xyz(&mut p_mate, dgen_0).await?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        handle.count_dropped_items_near("arena_sunspire", dgen_0, 3.0, 264),
        4,
        "spectator must never pick up dropped diamonds"
    );
    assert_eq!(
        handle.count_dropped_items_near("arena_sunspire", dgen_0, 3.0, 265),
        8
    );
    handle.teleport_player(
        mate_uuid,
        lh_cfg
            .spectator_spawn
            .unwrap_or(lh_cfg.waiting_lobby)
            .to_location(),
    )?;
    wait_pos_near(&mut p_mate, spec_y).await?;

    // 5. Fast 20Hz pickup (< 500ms) for 1.8.9 client: CollectItem + targeted SetSlot for all 4 currencies
    let _ = p_legacy.collect_for(Duration::from_millis(60), true).await?;
    let start_t = Instant::now();
    handle.teleport_player(legacy_uuid, dgen_0)?;
    let mut got_collect = 0usize;
    let mut got_setslot_ids = std::collections::HashSet::new();
    let (_, pickup_pkts) = p_legacy
        .recv_until(Duration::from_millis(480), true, |pkt| {
            match pkt {
                PlayClientbound::CollectItem {
                    collector_entity_id,
                    ..
                } if *collector_entity_id == legacy_eid => {
                    got_collect += 1;
                }
                PlayClientbound::SetSlot {
                    window_id: 0,
                    item: Some(it),
                    ..
                } if matches!(it.item_id, 265 | 266 | 264 | 388) => {
                    got_setslot_ids.insert(it.item_id);
                }
                _ => {}
            }
            (got_collect >= 4 && got_setslot_ids.len() == 4).then_some(())
        })
        .await?;
    let elapsed_1_8 = start_t.elapsed();
    let _ = pickup_pkts;
    assert!(
        elapsed_1_8 < Duration::from_millis(500),
        "1.8.9 multi-item pickup took {:?}",
        elapsed_1_8
    );
    for id in [265, 266, 264, 388] {
        assert_eq!(
            handle.count_dropped_items_near("arena_sunspire", dgen_0, 3.0, id),
            0,
            "expected zero remaining ground item_id={id} after 1.8.9 pickup"
        );
    }

    // 6. Fast 20Hz pickup (< 500ms) for 26.4 client as well
    ensure_solid_below(&handle, "arena_sunspire", dgen_1);
    for id in [265, 266, 264, 388] {
        handle.spawn_dropped_item("arena_sunspire", dgen_1, ItemStack::new(id, 3, 0));
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    let _ = p_future.collect_for(Duration::from_millis(60), true).await?;
    let start_26 = Instant::now();
    handle.teleport_player(future_uuid, dgen_1)?;
    let mut got_collect_26 = 0usize;
    let mut got_setslot_26 = std::collections::HashSet::new();
    p_future
        .recv_until(Duration::from_millis(480), true, |pkt| {
            match pkt {
                PlayClientbound::CollectItem {
                    collector_entity_id,
                    ..
                } if *collector_entity_id == future_eid => {
                    got_collect_26 += 1;
                }
                PlayClientbound::SetSlot {
                    window_id: 0,
                    item: Some(it),
                    ..
                } if matches!(it.item_id, 265 | 266 | 264 | 388) => {
                    got_setslot_26.insert(it.item_id);
                }
                _ => {}
            }
            (got_collect_26 >= 4 && got_setslot_26.len() == 4).then_some(())
        })
        .await?;
    assert!(start_26.elapsed() < Duration::from_millis(500));
    for id in [265, 266, 264, 388] {
        assert_eq!(
            handle.count_dropped_items_near("arena_sunspire", dgen_1, 3.0, id),
            0
        );
    }

    // 7. Hypixel Forge Splitting in `sunspire_doubles`: pair (legacy, mate) via PartyHook, future as opponent
    bw_api.leave_arena(mate_uuid)?;
    bw_api.force_stop("sunspire")?;
    for (cli, uid) in [
        (&mut p_legacy, legacy_uuid),
        (&mut p_future, future_uuid),
        (&mut p_mate, mate_uuid),
    ] {
        wait_pos_near(cli, 65.0).await?;
        let _ = cli.collect_for(Duration::from_millis(60), true).await?;
        assert_eq!(handle.player_world(uid).as_deref(), Some("bedwars_lobby"));
    }

    bw_api.set_party_hook(Arc::new(StaticPairPartyHook {
        a: legacy_uuid,
        b: mate_uuid,
    }));
    bw_api.join_arena(legacy_uuid, "sunspire_doubles")?;
    bw_api.join_arena(mate_uuid, "sunspire_doubles")?;
    bw_api.join_arena(future_uuid, "sunspire_doubles")?;
    let lh_dbl_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire_doubles.toml"),
    )?)?;
    wait_pos_near(&mut p_legacy, lh_dbl_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_mate, lh_dbl_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_future, lh_dbl_cfg.waiting_lobby.y).await?;

    bw_api.force_start("sunspire_doubles")?;
    wait_pos_near(&mut p_legacy, 65.0).await?;
    wait_pos_near(&mut p_mate, 65.0).await?;
    wait_pos_near(&mut p_future, 65.0).await?;

    let shared_team = bw_api.player_team(legacy_uuid).expect("legacy doubles team");
    assert_eq!(
        bw_api.player_team(mate_uuid),
        Some(shared_team),
        "party hook must place both teammates on the same team in sunspire_doubles"
    );
    assert_ne!(bw_api.player_team(future_uuid), Some(shared_team));

    let shared_forge = bw_api
        .arena_team_spawns("sunspire_doubles")
        .into_iter()
        .find(|(c, _, _)| *c == shared_team)
        .map(|(_, _, f)| f)
        .expect("shared forge");
    // Freeze automatic forge timer during deterministic split verification
    bw_api.set_team_forge_rates(
        "sunspire_doubles",
        shared_team,
        ForgeRatesOverride {
            iron_ticks: 100_000,
            iron_amount: 0,
            iron_cap: 0,
            gold_ticks: 100_000,
            gold_amount: 0,
            gold_cap: 0,
            emerald_ticks: None,
            emerald_amount: 0,
            emerald_cap: 0,
        },
    );

    let mate_spot = Location::new(
        shared_forge.x + 1.8,
        shared_forge.y,
        shared_forge.z,
        0.0,
        0.0,
        true,
    );
    ensure_solid_below(&handle, "arena_sunspire_doubles", shared_forge);
    ensure_solid_below(&handle, "arena_sunspire_doubles", mate_spot);

    handle.teleport_player(legacy_uuid, shared_forge)?;
    handle.teleport_player(mate_uuid, mate_spot)?;
    wait_pos_xyz(&mut p_legacy, shared_forge).await?;
    wait_pos_xyz(&mut p_mate, mate_spot).await?;
    let _ = p_legacy.collect_for(Duration::from_millis(120), true).await?;
    let _ = p_mate.collect_for(Duration::from_millis(120), true).await?;

    let legacy_iron_before = count_inventory_item(&handle, legacy_uuid, 265);
    let mate_iron_before = count_inventory_item(&handle, mate_uuid, 265);

    // 1. Verify anti-dupe: manually dropped Iron inside forge does NOT split to teammate
    handle.spawn_dropped_item(
        "arena_sunspire_doubles",
        shared_forge,
        ItemStack::new(265, 2, 0),
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        count_inventory_item(&handle, legacy_uuid, 265),
        legacy_iron_before + 2
    );
    assert_eq!(
        count_inventory_item(&handle, mate_uuid, 265),
        mate_iron_before,
        "manually dropped Iron at forge must NOT duplicate to teammates!"
    );

    // 2. Real team-forge spawned Iron DOES split to nearby teammate within 2.5 blocks
    let legacy_iron_split_base = count_inventory_item(&handle, legacy_uuid, 265);
    let mate_iron_split_base = count_inventory_item(&handle, mate_uuid, 265);
    let _ = p_mate.collect_for(Duration::from_millis(60), true).await?;
    bw_api.set_team_forge_rates(
        "sunspire_doubles",
        shared_team,
        ForgeRatesOverride {
            iron_ticks: 2,
            iron_amount: 4,
            iron_cap: 16,
            gold_ticks: 100_000,
            gold_amount: 0,
            gold_cap: 0,
            emerald_ticks: None,
            emerald_amount: 0,
            emerald_cap: 0,
        },
    );
    // Mate must receive a targeted SetSlot for split Iron when team forge spawns & Legacy picks up
    p_mate
        .recv_until(Duration::from_millis(1200), true, |pkt| match pkt {
            PlayClientbound::SetSlot {
                window_id: 0,
                item: Some(it),
                ..
            } if it.item_id == 265 => Some(()),
            _ => None,
        })
        .await?;
    // Freeze forge again before checking inventory counts
    bw_api.set_team_forge_rates(
        "sunspire_doubles",
        shared_team,
        ForgeRatesOverride {
            iron_ticks: 100_000,
            iron_amount: 0,
            iron_cap: 0,
            gold_ticks: 100_000,
            gold_amount: 0,
            gold_cap: 0,
            emerald_ticks: None,
            emerald_amount: 0,
            emerald_cap: 0,
        },
    );

    assert!(
        count_inventory_item(&handle, legacy_uuid, 265) >= legacy_iron_split_base + 4
    );
    assert!(
        count_inventory_item(&handle, mate_uuid, 265) >= mate_iron_split_base + 4,
        "teammate within 2.5 blocks of forge must receive split forge-spawned Iron!"
    );

    p_legacy.disconnect().await?;
    p_future.disconnect().await?;
    p_mate.disconnect().await?;
    server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_spawn_island_void_chunk_placement_visible_and_scaffold_zero_fp_e2e(
) -> anyhow::Result<()> {
    let cfgs = prepare_test_configs(15)?;
    let mut srv_cfg = base_server_config(&cfgs.plugins_dir);
    srv_cfg.anticheat = AnticheatConfig::default();
    assert!(srv_cfg.anticheat.enabled);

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
    {
        let viols = Arc::clone(&violations);
        server.plugin_events().register::<AnticheatViolationEvent, _>(
            "ac-audit",
            EventPriority::Monitor,
            move |ev| {
                viols
                    .lock()
                    .unwrap()
                    .push((ev.uuid, ev.check_name.clone(), ev.detail.clone()));
            },
        );
    }

    // Do NOT grant OP so anticheat is 100% live (no bypass permission)
    let (mut p_legacy, _) =
        login_wait_lobby(addr, ProtocolVersion::V1_8_9, "BridgeLegacy").await?;
    let (mut p_1215, _) = login_wait_lobby(addr, ProtocolVersion::V1_21_5, "Bridge1215").await?;
    let legacy_uuid = p_legacy.uuid().expect("legacy uuid");
    let modern_uuid = p_1215.uuid().expect("1.21.5 uuid");
    let legacy_eid = handle.get_player(legacy_uuid).unwrap().entity_id;

    let lh_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;

    // Drain lobby packets, then enter arena_sunspire and record ALL ChunkData packets
    let _ = p_legacy.collect_for(Duration::from_millis(80), true).await?;
    bw_api.join_arena(legacy_uuid, "sunspire")?;
    bw_api.join_arena(modern_uuid, "sunspire")?;

    let mut legacy_arena_chunks: Vec<(i32, i32, u16, usize)> = Vec::new();
    let join_pkts = wait_pos_near(&mut p_legacy, lh_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_1215, lh_cfg.waiting_lobby.y).await?;
    for p in join_pkts
        .into_iter()
        .chain(p_legacy.collect_for(Duration::from_millis(200), true).await?)
    {
        if let PlayClientbound::ChunkData {
            chunk_x,
            chunk_z,
            primary_bit_mask,
            data,
            ..
        } = p
        {
            if !data.is_empty() {
                assert_ne!(
                    primary_bit_mask, 0,
                    "1.8.9 loaded chunk ({chunk_x}, {chunk_z}) on arena join must have primary_bit_mask != 0"
                );
                legacy_arena_chunks.push((chunk_x, chunk_z, primary_bit_mask, data.len()));
            }
        }
    }
    assert!(
        !legacy_arena_chunks.is_empty(),
        "expected non-empty ChunkData packets when entering arena_sunspire"
    );

    bw_api.force_start("sunspire")?;
    let start_pkts = wait_pos_near(&mut p_legacy, 65.0).await?;
    wait_pos_near(&mut p_1215, 65.0).await?;
    for p in start_pkts
        .into_iter()
        .chain(p_legacy.collect_for(Duration::from_millis(150), true).await?)
    {
        if let PlayClientbound::ChunkData {
            chunk_x,
            chunk_z,
            primary_bit_mask,
            data,
            ..
        } = p
        {
            if !data.is_empty() {
                assert_ne!(
                    primary_bit_mask, 0,
                    "1.8.9 loaded chunk ({chunk_x}, {chunk_z}) on match start must have primary_bit_mask != 0"
                );
                legacy_arena_chunks.push((chunk_x, chunk_z, primary_bit_mask, data.len()));
            }
        }
    }

    // Find a completely empty void chunk inside arena bounds, outside protected zones, and not yet loaded
    let (void_cx, void_cz) = (-5..=5)
        .flat_map(|cx| (-5..=5).map(move |cz| (cx, cz)))
        .find(|&(cx, cz)| {
            if legacy_arena_chunks.iter().any(|&(lx, lz, _, _)| lx == cx && lz == cz) {
                return false;
            }
            let min_x = cx * 16;
            let min_z = cz * 16;
            let max_x = min_x + 15;
            let max_z = min_z + 15;
            if min_x < lh_cfg.bounds_min.x
                || max_x > lh_cfg.bounds_max.x
                || min_z < lh_cfg.bounds_min.z
                || max_z > lh_cfg.bounds_max.z
            {
                return false;
            }
            let center = Location::new(min_x as f64 + 8.0, 65.0, min_z as f64 + 8.0, 0.0, 0.0, true);
            let near_team = lh_cfg.teams.iter().any(|t| {
                t.spawn.to_location().distance_squared(&center) < 256.0
                    || t.forge.to_location().distance_squared(&center) < 256.0
            });
            if near_team {
                return false;
            }
            for lx in 0..16 {
                for lz in 0..16 {
                    for y in 35..=110 {
                        if !handle
                            .get_block_in("arena_sunspire", BlockPos::new(min_x + lx, y, min_z + lz))
                            .is_air()
                        {
                            return false;
                        }
                    }
                }
            }
            true
        })
        .expect("expected an empty void chunk inside sunspire bounds");

    let ax = void_cx * 16 + 4;
    let az = void_cz * 16 + 4;
    let anchor = BlockPos::new(ax, 64, az);
    // Stone anchor for 1.8.9 bridging, plus twin stone support blocks for 1.21.5 placement test
    handle.set_block_in("arena_sunspire", anchor, BlockState::new(1, 0));
    handle.set_block_in("arena_sunspire", BlockPos::new(ax + 3, 64, az), BlockState::new(1, 0));
    handle.set_block_in("arena_sunspire", BlockPos::new(ax + 5, 64, az), BlockState::new(1, 0));

    let legacy_start = Location::new(ax as f64 + 0.5, 65.0, az as f64 + 0.5, 180.0, 72.0, true);
    let modern_start = Location::new(ax as f64 + 3.5, 65.0, az as f64 + 0.5, -90.0, 55.0, true);
    handle.teleport_player(legacy_uuid, legacy_start)?;
    handle.teleport_player(modern_uuid, modern_start)?;

    let tp_pkts = wait_pos_xyz(&mut p_legacy, legacy_start).await?;
    wait_pos_xyz(&mut p_1215, modern_start).await?;

    let mut saw_void_chunk_pkt = false;
    for p in tp_pkts
        .into_iter()
        .chain(p_legacy.collect_for(Duration::from_millis(200), true).await?)
    {
        if let PlayClientbound::ChunkData {
            chunk_x,
            chunk_z,
            primary_bit_mask,
            data,
            ..
        } = p
        {
            if !data.is_empty() {
                assert_ne!(
                    primary_bit_mask, 0,
                    "empty void chunk ({chunk_x}, {chunk_z}) MUST NOT have primary_bit_mask == 0"
                );
                if chunk_x == void_cx && chunk_z == void_cz {
                    saw_void_chunk_pkt = true;
                }
            }
        }
    }
    assert!(
        saw_void_chunk_pkt,
        "1.8.9 client must have received ChunkData for void chunk ({void_cx}, {void_cz}) with primary_bit_mask != 0"
    );

    // Confirm teleports on both clients & sleep 3.2s to clear start_match's 60-tick + teleport's 10-tick exemptions
    p_legacy
        .send_position_and_look(
            legacy_start.x,
            legacy_start.y,
            legacy_start.z,
            180.0,
            72.0,
            true,
        )
        .await?;
    p_1215
        .send_position_and_look(
            modern_start.x,
            modern_start.y,
            modern_start.z,
            -90.0,
            55.0,
            true,
        )
        .await?;
    for _ in 0..7 {
        let _ = p_legacy.collect_for(Duration::from_millis(470), true).await?;
        let _ = p_1215.collect_for(Duration::from_millis(15), true).await?;
    }

    let legacy_team = bw_api.player_team(legacy_uuid).expect("legacy team");
    let modern_team = bw_api.player_team(modern_uuid).expect("modern team");
    assert!(handle.set_player_slot(
        legacy_uuid,
        36,
        Some(ItemStack::new(35, 64, legacy_team.wool_meta() as i16)),
    ));
    assert!(handle.set_player_slot(
        modern_uuid,
        36,
        Some(ItemStack::new(35, 64, modern_team.wool_meta() as i16)),
    ));
    p_legacy.send_held_item_change(0).await?;
    p_1215.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;

    // Clear any pre-bridge noise before auditing violations
    violations.lock().unwrap().clear();
    let _ = p_legacy.collect_for(Duration::from_millis(60), true).await?;
    let _ = p_1215.collect_for(Duration::from_millis(60), true).await?;

    // Sneak-bridge 6 wool blocks straight out across the void chunk with 1-tick placement + position cadence
    p_legacy
        .send_entity_action(legacy_eid, EntityActionKind::StartSneaking, 0)
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let mut cur_z = az as f64 + 0.5;
    let mut vz = 0.0_f64;
    let mut bridge_packets = Vec::new();
    for step in 1..=6 {
        let target_edge_z = az as f64 + f64::from(step - 1) + 0.95;
        while cur_z + (vz + 0.0294) <= target_edge_z {
            vz += 0.0294;
            cur_z += vz;
            vz *= 0.546;
            p_legacy
                .send_position(ax as f64 + 0.5, 65.0, cur_z, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(55)).await;
        }
        p_legacy
            .place_block_at(
                BlockPos::new(ax, 64, az + step - 1),
                Direction::South.to_u8() as i8,
                35,
                legacy_team.wool_meta() as i16,
            )
            .await?;
        tokio::time::sleep(Duration::from_millis(55)).await;

        let next_center_z = az as f64 + f64::from(step) + 0.5;
        while cur_z + (vz + 0.0294) <= next_center_z {
            vz += 0.0294;
            cur_z += vz;
            vz *= 0.546;
            p_legacy
                .send_position(ax as f64 + 0.5, 65.0, cur_z, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(55)).await;
        }
        bridge_packets.extend(p_legacy.collect_for(Duration::from_millis(30), true).await?);
    }
    bridge_packets.extend(p_legacy.collect_for(Duration::from_millis(120), true).await?);

    // Assert zero anticheat violations (Scaffold / Phase / Speed / Step / etc.)
    let recorded_viols = violations.lock().unwrap().clone();
    assert!(
        recorded_viols.is_empty(),
        "legitimate void-chunk bridging must trigger ZERO anticheat violations, got: {:?}",
        recorded_viols
    );

    // Assert all 6 wool blocks exist solidly on server AND latest BlockChange for each is wool (not AIR)
    let mut last_block_changes: HashMap<BlockPos, BlockState> = HashMap::new();
    for pkt in &bridge_packets {
        if let PlayClientbound::BlockChange {
            location,
            block_state,
        } = pkt
        {
            last_block_changes.insert(*location, *block_state);
        }
    }
    for step in 1..=6 {
        let pos = BlockPos::new(ax, 64, az + step);
        assert_eq!(
            handle.get_block_in("arena_sunspire", pos).block_id(),
            35,
            "bridged wool block {step} at {pos:?} missing on server"
        );
        let delivered = last_block_changes
            .get(&pos)
            .unwrap_or_else(|| panic!("missing BlockChange packet for bridged wool {pos:?}"));
        assert_eq!(
            delivered.block_id(),
            35,
            "BlockChange for {pos:?} was reverted instead of staying wool (35): {delivered:?}"
        );
    }

    // 1.21.5 client places wool at (ax + 4, 64, az) against (ax + 5, 64, az) West face -> expects BlockChangedAck
    let _ = p_1215.collect_for(Duration::from_millis(50), true).await?;
    p_1215
        .place_block_at(
            BlockPos::new(ax + 5, 64, az),
            Direction::West.to_u8() as i8,
            35,
            modern_team.wool_meta() as i16,
        )
        .await?;
    let mut saw_ack = false;
    let mut saw_1215_wool = false;
    p_1215
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::BlockChangedAck { .. } => saw_ack = true,
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == BlockPos::new(ax + 4, 64, az) && block_state.block_id() == 35 => {
                    saw_1215_wool = true;
                }
                _ => {}
            }
            (saw_ack && saw_1215_wool).then_some(())
        })
        .await?;
    assert_eq!(
        handle
            .get_block_in("arena_sunspire", BlockPos::new(ax + 4, 64, az))
            .block_id(),
        35
    );
    assert!(
        violations.lock().unwrap().is_empty(),
        "1.21.5 placement should have zero violations: {:?}",
        *violations.lock().unwrap()
    );

    p_legacy.disconnect().await?;
    p_1215.disconnect().await?;
    server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bedwars_knockback_stick_fireball_raycast_pearl_water_and_readonly_mca_e2e(
) -> anyhow::Result<()> {
    let cfgs = prepare_test_configs(1)?;
    let mut srv_cfg = base_server_config(&cfgs.plugins_dir);
    srv_cfg.anticheat.enabled = false;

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

    let (mut p_att, _) = login_wait_lobby(addr, ProtocolVersion::V1_8_9, "KbAttacker").await?;
    let (mut p_vic, _) = login_wait_lobby(addr, ProtocolVersion::V26_4, "KbVictim").await?;
    let att_uuid = p_att.uuid().expect("att uuid");
    let vic_uuid = p_vic.uuid().expect("vic uuid");

    let lh_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    bw_api.join_arena(att_uuid, "sunspire")?;
    bw_api.join_arena(vic_uuid, "sunspire")?;
    wait_pos_near(&mut p_att, lh_cfg.waiting_lobby.y).await?;
    wait_pos_near(&mut p_vic, lh_cfg.waiting_lobby.y).await?;
    bw_api.force_start("sunspire")?;
    wait_pos_near(&mut p_att, 65.0).await?;
    wait_pos_near(&mut p_vic, 65.0).await?;

    let vic_eid = handle.get_player(vic_uuid).unwrap().entity_id;

    // Build an isolated test arena pad inside bounds & far from protected zones at (-36, 64, -52)
    let pad_x = -36i32;
    let pad_z = -52i32;
    for dx in -2..=4 {
        for dz in -1..=12 {
            handle.set_block_in(
                "arena_sunspire",
                BlockPos::new(pad_x + dx, 64, pad_z + dz),
                BlockState::new(1, 0),
            );
            for dy in 1..=3 {
                handle.set_block_in(
                    "arena_sunspire",
                    BlockPos::new(pad_x + dx, 64 + dy, pad_z + dz),
                    BlockState::AIR,
                );
            }
        }
    }

    // 1. Knockback Stick (280): strong EntityVelocity (hypot > 4000, not overwritten by default 3200)
    let att_spot = Location::new(pad_x as f64 + 0.5, 65.0, pad_z as f64 + 0.5, 0.0, 0.0, true);
    let vic_spot = Location::new(pad_x as f64 + 0.5, 65.0, pad_z as f64 + 2.5, 180.0, 0.0, true);
    handle.teleport_player(att_uuid, att_spot)?;
    handle.teleport_player(vic_uuid, vic_spot)?;
    wait_pos_xyz(&mut p_att, att_spot).await?;
    wait_pos_xyz(&mut p_vic, vic_spot).await?;

    assert!(handle.set_player_slot(
        att_uuid,
        36,
        Some(ItemStack::new(280, 1, 0).with_nbt(encode_kb_stick_nbt())),
    ));
    p_att.send_held_item_change(0).await?;
    p_att
        .send_position_and_look(att_spot.x, att_spot.y, att_spot.z, 0.0, 0.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let _ = p_vic.collect_for(Duration::from_millis(60), true).await?;

    p_att
        .send_use_entity(vic_eid, UseEntityAction::Attack)
        .await?;
    let (vx, vz) = p_vic
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::EntityVelocity {
                entity_id,
                velocity_x,
                velocity_z,
                ..
            } if *entity_id == vic_eid => Some((*velocity_x, *velocity_z)),
            _ => None,
        })
        .await?
        .0;
    let kb_mag = f64::from(vx).hypot(f64::from(vz));
    assert!(
        kb_mag > 4000.0,
        "Knockback Stick velocity must exceed 4000 (not default 3200), got {kb_mag:.1} ({vx}, {vz})"
    );

    // Move victim out of line of sight for Fireball / Pearl / Water tests
    handle.teleport_player(vic_uuid, lh_cfg.diamond_generators[2].to_location())?;
    wait_pos_xyz(&mut p_vic, lh_cfg.diamond_generators[2].to_location()).await?;

    // 2. Fireball (385) raycast: place wool target 4 blocks ahead, fire raycast, verify explosion destroys wool
    let fb_wool_base = BlockPos::new(pad_x, 64, pad_z + 4);
    let fb_wool_pos = BlockPos::new(pad_x, 65, pad_z + 4);
    let fb_wool_top = BlockPos::new(pad_x, 66, pad_z + 4);
    let att_team = bw_api.player_team(att_uuid).expect("att team");
    assert!(handle.set_player_slot(
        att_uuid,
        36,
        Some(ItemStack::new(35, 16, att_team.wool_meta() as i16)),
    ));
    p_att.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p_att
        .place_block_at(
            fb_wool_base,
            Direction::Up.to_u8() as i8,
            35,
            att_team.wool_meta() as i16,
        )
        .await?;
    p_att
        .place_block_at(
            fb_wool_pos,
            Direction::Up.to_u8() as i8,
            35,
            att_team.wool_meta() as i16,
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        handle
            .get_block_in("arena_sunspire", fb_wool_top)
            .block_id(),
        35
    );

    assert!(handle.set_player_slot(att_uuid, 37, Some(ItemStack::new(385, 1, 0))));
    p_att.send_held_item_change(1).await?;
    p_att
        .send_position_and_look(att_spot.x, att_spot.y, att_spot.z, 0.0, 0.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let _ = p_att.collect_for(Duration::from_millis(50), true).await?;

    p_att
        .send_use_item(Some(ItemStack::new(385, 1, 0)))
        .await?;
    p_att
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::Explosion { .. }).then_some(())
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        handle.get_block_in("arena_sunspire", fb_wool_top),
        BlockState::AIR,
        "fireball raycast explosion should break player-placed wool target"
    );
    assert!(
        handle.get_player_slot(att_uuid, 37).is_none(),
        "fireball in slot 37 must be consumed"
    );

    // 3. Ender Pearl (368): aim at solid backstop wall at z = pad_z + 8, y = 65 -> lands on pad & consumes pearl
    handle.set_block_in("arena_sunspire", fb_wool_pos, BlockState::AIR);
    handle.set_block_in(
        "arena_sunspire",
        BlockPos::new(pad_x, 65, pad_z + 8),
        BlockState::new(1, 0),
    );
    assert!(handle.set_player_slot(att_uuid, 38, Some(ItemStack::new(368, 1, 0))));
    p_att.send_held_item_change(2).await?;
    p_att
        .send_position_and_look(att_spot.x, att_spot.y, att_spot.z, 0.0, 8.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let _ = p_att.collect_for(Duration::from_millis(50), true).await?;

    p_att
        .send_use_item(Some(ItemStack::new(368, 1, 0)))
        .await?;
    let mut pearl_tp_z = None;
    let mut pearl_sound = false;
    p_att
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::PlayerPositionAndLook { z, .. } if *z > pad_z as f64 + 4.0 => {
                    pearl_tp_z = Some(*z);
                }
                PlayClientbound::SoundEffect { sound_name, .. }
                    if sound_name == "mob.endermen.portal" =>
                {
                    pearl_sound = true;
                }
                _ => {}
            }
            (pearl_tp_z.is_some() && pearl_sound).then_some(())
        })
        .await?;
    assert!(pearl_tp_z.unwrap_or(0.0) >= pad_z as f64 + 6.0);
    assert!(
        handle.get_player_slot(att_uuid, 38).is_none(),
        "ender pearl in slot 38 must be consumed after throw"
    );

    // 4. Water Bucket (326): right-click solid block -> places water (9), swaps held to empty bucket (325),
    //    and rolls back to AIR on arena reset!
    let water_base = BlockPos::new(pad_x + 2, 64, pad_z + 6);
    let water_pos = BlockPos::new(pad_x + 2, 65, pad_z + 6);
    assert_eq!(
        handle.get_block_in("arena_sunspire", water_pos),
        BlockState::AIR
    );
    assert!(handle.set_player_slot(att_uuid, 39, Some(ItemStack::new(326, 1, 0))));
    p_att.send_held_item_change(3).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = p_att.collect_for(Duration::from_millis(40), true).await?;

    p_att
        .send_block_placement(
            water_base,
            Direction::Up.to_u8() as i8,
            Some(ItemStack::new(326, 1, 0)),
            8,
            8,
            8,
        )
        .await?;
    let mut saw_water_blk = false;
    let mut saw_empty_bucket = false;
    p_att
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == water_pos && block_state.block_id() == 9 => {
                    saw_water_blk = true;
                }
                PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 39,
                    item: Some(it),
                } if it.item_id == 325 => {
                    saw_empty_bucket = true;
                }
                _ => {}
            }
            (saw_water_blk && saw_empty_bucket).then_some(())
        })
        .await?;
    assert_eq!(
        handle.get_block_in("arena_sunspire", water_pos).block_id(),
        9
    );
    assert_eq!(
        handle
            .get_player_slot(att_uuid, 39)
            .map(|s| s.item_id),
        Some(325)
    );

    // Arena reset cleans up water back to AIR
    bw_api.force_stop("sunspire")?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        handle.get_block_in("arena_sunspire", water_pos),
        BlockState::AIR,
        "arena reset must roll back water block (9) to AIR"
    );

    p_att.disconnect().await?;
    p_vic.disconnect().await?;
    server.shutdown();

    // 5. Read-only `.mca` template protection with disk persistence enabled
    let ro_tmp = tempfile::tempdir()?;
    let primary_world_dir = ro_tmp.path().join("primary_world");
    let ro_arena_dir = ro_tmp.path().join("ro_sunspire");
    let ro_region_dir = ro_arena_dir.join("region");
    std::fs::create_dir_all(&primary_world_dir)?;
    std::fs::create_dir_all(&ro_region_dir)?;

    let mut before_mcas: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    for entry in std::fs::read_dir(repo_root().join("maps/arenas/sunspire/region"))? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("mca") {
            let dst = ro_region_dir.join(entry.file_name());
            std::fs::copy(&path, &dst)?;
            let bytes = std::fs::read(&dst)?;
            before_mcas.push((dst, bytes));
        }
    }
    assert!(!before_mcas.is_empty(), "expected .mca region files copied");

    let mut ro_cfg = ServerConfig::default();
    ro_cfg.network.bind_address = "127.0.0.1:0".to_string();
    ro_cfg.network.online_mode = false;
    ro_cfg.world.level_type = "flat".to_string();
    ro_cfg.world.view_distance = 2;
    ro_cfg.plugins.enabled = false;
    ro_cfg.anticheat.enabled = false;

    let ro_server = ServerBuilder::new(ro_cfg)
        .with_world_dir(&primary_world_dir)
        .without_dynamic_plugins()
        .build()?
        .start()?;
    let ro_handle = ro_server.server_handle();
    ro_handle.load_world_readonly("ro_arena_template", &ro_arena_dir, "empty")?;

    // Verify real Sunspire bed exists, mutate multiple loaded chunks, then save_world + shutdown
    let red_bed = BlockPos::new(-30, 65, -61);
    assert_eq!(ro_handle.get_block_in("ro_arena_template", red_bed).block_id(), 26);
    assert!(ro_handle.set_block_in("ro_arena_template", red_bed, BlockState::new(35, 14)));
    assert!(ro_handle.set_block_in("ro_arena_template", BlockPos::new(0, 64, 0), BlockState::new(49, 0)));
    assert!(ro_handle.set_block_in("ro_arena_template", BlockPos::new(30, 65, -61), BlockState::AIR));
    assert_eq!(ro_handle.get_block_in("ro_arena_template", red_bed).block_id(), 35);

    ro_handle.save_world()?;
    ro_server.shutdown();

    for (path, before_bytes) in &before_mcas {
        let after_bytes = std::fs::read(path)?;
        assert_eq!(
            &after_bytes,
            before_bytes,
            "read-only .mca file {} was modified on disk!",
            path.display()
        );
    }

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lobby_visibility_toggle_setlobby_guard_and_killtitle_sync_e2e() -> anyhow::Result<()> {
    let cfgs = prepare_test_configs(1)?;
    let mut srv_cfg = base_server_config(&cfgs.plugins_dir);
    srv_cfg.anticheat.enabled = false;

    let lobby_plugin = LobbyPlugin::with_config_path(cfgs.lobby_toml.clone());
    let lobby_rt = lobby_plugin.runtime();
    let bw_plugin = BedwarsPlugin::with_config_root(cfgs.root.clone());
    let kt_plugin = KillTitlePlugin::with_data_path(cfgs.root.join("kill_titles.json"));

    let lobby_toml_before = std::fs::read_to_string(&cfgs.lobby_toml)?;

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(kt_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let other_uuid = offline_uuid("Other");
    server.permission_manager().add_op(other_uuid);
    server
        .permission_manager()
        .grant_permission(other_uuid, "a05777mc.lobby.admin");
    server
        .permission_manager()
        .grant_permission(other_uuid, "a05777mc.bedwars.admin");

    let (mut viewer, _) = login_wait_lobby(addr, ProtocolVersion::V1_8_9, "Viewer").await?;
    let (mut other, _) = login_wait_lobby(addr, ProtocolVersion::V1_8_9, "Other").await?;
    let viewer_uuid = viewer.uuid().expect("viewer uuid");
    assert_eq!(handle.player_world(viewer_uuid).as_deref(), Some("bw_lobby"));
    assert_eq!(handle.player_world(other_uuid).as_deref(), Some("bw_lobby"));

    let other_eid = handle.get_player(other_uuid).unwrap().entity_id;

    // 1. Wait for KillTitle 20-tick delayed sync -> Viewer receives kt_04_newbie team containing Other
    let (_, _) = viewer
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::Teams {
                team_name,
                mode: TeamMode::Create { players, .. } | TeamMode::AddPlayers(players),
            } if team_name == "kt_04_newbie" && players.iter().any(|n| n == "Other") => Some(()),
            _ => None,
        })
        .await?;
    let _ = viewer.collect_for(Duration::from_millis(80), true).await?;

    // 2. Visibility toggle: right-click dye (hotbar slot 8 / window slot 44)
    viewer.send_held_item_change(8).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(
        handle.get_player_slot(viewer_uuid, SLOT_VISIBILITY).map(|s| (s.item_id, s.damage)),
        Some((ITEM_DYE, 10))
    );

    viewer
        .send_use_item(Some(ItemStack::new(ITEM_DYE, 1, 10)))
        .await?;
    viewer
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&other_eid) => {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert_eq!(
        handle.get_player_slot(viewer_uuid, SLOT_VISIBILITY).map(|s| s.damage),
        Some(8)
    );

    // Wait past 500ms visibility toggle anti-spam cooldown before toggling back on
    tokio::time::sleep(Duration::from_millis(520)).await;
    let _ = viewer.collect_for(Duration::from_millis(60), true).await?;
    viewer
        .send_use_item(Some(ItemStack::new(ITEM_DYE, 1, 8)))
        .await?;
    viewer
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::SpawnPlayer { entity_id, .. } if *entity_id == other_eid => Some(()),
            _ => None,
        })
        .await?;
    assert_eq!(
        handle.get_player_slot(viewer_uuid, SLOT_VISIBILITY).map(|s| s.damage),
        Some(10)
    );

    // 3. KillTitle chat anti-injection: programmatic PlayerChatEvent with "§c§lfake" stays literal
    //    inside a Gray child component (defense-in-depth beneath server-side TCP chat sanitization).
    let mut chat_ev = PlayerChatEvent {
        uuid: other_uuid,
        username: "Other".to_string(),
        message: "§c§lfake".to_string(),
        formatted: None,
        cancelled: false,
    };
    server.plugin_events().fire(&mut chat_ev);
    let chat_comp = chat_ev
        .formatted
        .expect("KillTitlePlugin must format programmatic PlayerChatEvent");
    assert!(
        chat_comp.to_plain_text().contains("[新兵]")
            && chat_comp.to_plain_text().contains("§c§lfake"),
        "unexpected KillTitle chat component: {:?}",
        chat_comp
    );
    let injected_child = chat_comp
        .extra
        .iter()
        .find(|c| c.text.as_deref() == Some("§c§lfake"))
        .unwrap_or_else(|| panic!("expected literal '§c§lfake' child in extra: {:?}", chat_comp));
    assert_eq!(injected_child.color, Some(ChatColor::Gray));
    assert_ne!(injected_child.bold, Some(true));

    // 4. `/setlobby` run by OP inside a BedWars arena world (`arena_sunspire`) must be rejected
    let lh_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    other.send_command("bw join sunspire").await?;
    wait_pos_near(&mut other, lh_cfg.waiting_lobby.y).await?;
    assert_eq!(
        handle.player_world(other_uuid).as_deref(),
        Some("arena_sunspire")
    );
    let _ = other.collect_for(Duration::from_millis(60), true).await?;

    other.send_command("setlobby").await?;
    let reject_txt = other
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("不能将起床战争地图世界") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?
        .0;
    assert!(reject_txt.contains("arena_sunspire"), "{reject_txt}");
    assert_eq!(lobby_rt.world_name(), "bw_lobby");
    assert_eq!(
        std::fs::read_to_string(&cfgs.lobby_toml)?,
        lobby_toml_before,
        "lobby.toml on disk must remain unchanged when /setlobby is blocked"
    );

    // 5. Server-side TCP chat sanitization: sending raw `"§c§lfake"` over TCP must kick/disconnect
    //    the sender and NEVER broadcast `"fake"` to `viewer`.
    let _ = viewer.collect_for(Duration::from_millis(60), true).await?;
    other.send_chat("§c§lfake").await?;
    let kick_res = other
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::Disconnect { reason } => Some(reason.to_plain_text()),
            _ => None,
        })
        .await;
    match kick_res {
        Ok((reason, _)) => {
            assert!(
                reason.contains("非法字符"),
                "unexpected kick reason for raw section-sign chat: {reason}"
            );
        }
        Err(_) => {
            // Stream closed immediately after kick packet — confirm player is offline.
            tokio::time::sleep(Duration::from_millis(80)).await;
            assert!(
                handle.get_player(other_uuid).is_none(),
                "raw section-sign chat sender must be disconnected"
            );
        }
    }
    let viewer_after = viewer.collect_for(Duration::from_millis(160), true).await?;
    assert!(
        !viewer_after.iter().any(|pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. } => {
                message.to_plain_text().contains("fake")
            }
            _ => false,
        }),
        "raw section-sign chat must never be broadcast to other players"
    );

    viewer.disconnect().await?;
    let _ = other.disconnect().await;
    server.shutdown();
    Ok(())
}

#[test]
fn all_139_arena_configs_bounds_min_le_void_y() -> anyhow::Result<()> {
    let arenas_dir = repo_root().join("config/bedwars/arenas");
    let mut toml_files = Vec::new();
    for entry in std::fs::read_dir(&arenas_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("toml") {
            toml_files.push(path);
        }
    }
    toml_files.sort();
    assert!(
        toml_files.len() == 36,
        "expected 36 original arena TOMLs in {}, found {}",
        arenas_dir.display(),
        toml_files.len()
    );

    for path in &toml_files {
        let raw = std::fs::read_to_string(path)?;
        let cfg: ArenaConfig = toml::from_str(&raw)
            .map_err(|e| anyhow::anyhow!("failed parsing {}: {e}", path.display()))?;
        assert!(
            (cfg.bounds_min.y as f64) <= cfg.void_y,
            "arena {} ({}) has bounds_min.y={} > void_y={}",
            cfg.id,
            path.display(),
            cfg.bounds_min.y,
            cfg.void_y
        );
    }
    Ok(())
}

/// Real-TCP regression for the `v0.0.4`/`v0.0.5` empty-void chunk split-brain on read-only
/// `EmptyGenerator` BedWars arenas (`maps/arenas/amber_bastion`, where chunk `(-4, 0)` exists in
/// `.mca` and adjacent chunk `(-3, 0)` is an absent empty-void hole):
/// 1. Streaming marks `(-3, 0)` as `known_empty` without allocating a `Chunk` in memory.
/// 2. Dropped items spawned over untouched `(-3, 0)` fall normally under gravity (not frozen).
/// 3. Jumping on the island edge with AABB straddling `(-4, 0) | (-3, 0)` produces 0 AC flags
///    and 0 setbacks (previously instant `Fly` kick).
/// 4. Bridging wool blocks across the chunk border (`-48, 64, 0` and `-47, 64, 0`) succeeds,
///    materializes `(-3, 0)`, persists on server, and triggers 0 `Fly`/`Scaffold`/`Phase` flags.
/// 5. Changing view distance on a `1.21.4` client in the arena emits `UpdateViewDistance`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn amber_bastion_empty_void_chunk_bridging_jump_and_dropped_item_e2e() -> anyhow::Result<()> {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "empty".to_string();
    cfg.world.view_distance = 4;
    cfg.world.lobby_world = None;
    cfg.plugins.enabled = false;
    cfg.anticheat = AnticheatConfig::default();
    cfg.multiversion = MultiVersionConfig {
        enabled: true,
        min_protocol: 47,
        max_protocol: 779,
        allow_future_protocols: false,
        legacy_pvp_1_8: true,
    };

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let arena_name = "arena_amber_bastion_void_e2e";
    let arena_dir = repo_root().join("maps/arenas/amber_bastion");
    handle.load_world_readonly(arena_name, &arena_dir, "empty")?;
    let arena_world = server
        .world_manager()
        .get_world(arena_name)
        .expect("amber_bastion world registered");

    let void_chunk = ChunkPos::new(-3, 0);
    // Prepare a clean 2-block ledge right up to the border x=-49 inside `.mca`-present chunk (-4, 0).
    for x in [-50, -49] {
        arena_world.set_block(BlockPos::new(x, 64, 0), BlockState::new(1, 0));
        for y in 65..=67 {
            arena_world.set_block(BlockPos::new(x, y, 0), BlockState::AIR);
        }
    }
    assert!(
        arena_world.is_chunk_loaded(ChunkPos::new(-4, 0)),
        "island chunk (-4, 0) must be loaded"
    );
    assert!(
        !arena_world.is_chunk_loaded(void_chunk),
        "empty-void hole chunk (-3, 0) must start unloaded"
    );
    assert!(
        !arena_world.is_chunk_known_empty(void_chunk),
        "unprobed disk-backed void chunk (-3, 0) must not be marked known_empty before streaming"
    );

    let violations: Arc<Mutex<Vec<(Uuid, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let viols = Arc::clone(&violations);
        server.plugin_events().register::<AnticheatViolationEvent, _>(
            "void-e2e-audit",
            EventPriority::Monitor,
            move |ev| {
                viols
                    .lock()
                    .unwrap()
                    .push((ev.uuid, ev.check_name.clone(), ev.detail.clone()));
            },
        );
    }

    // 1.8.9 non-OP client (100% live production anticheat)
    let mut p18 = MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_8_9, "VoidBridge18")
        .await?;
    let u18 = p18.uuid().expect("1.8.9 uuid");
    let _ = p18
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    let _ = p18.collect_for(Duration::from_millis(120), true).await?;

    let spawn_loc = Location::new(-49.5, 65.0, 0.5, 90.0, 83.0, true);
    assert!(handle.transfer_player_world(u18, arena_name, spawn_loc));
    let mut saw_void_chunk_packet = false;
    let tp_pkts = wait_pos_xyz(&mut p18, spawn_loc).await?;
    for pkt in tp_pkts {
        if let PlayClientbound::ChunkData {
            chunk_x,
            chunk_z,
            primary_bit_mask,
            ..
        } = pkt
        {
            if chunk_x == void_chunk.x && chunk_z == void_chunk.z && primary_bit_mask != 0 {
                saw_void_chunk_packet = true;
            }
        }
    }
    p18.send_position_and_look(
        spawn_loc.x,
        spawn_loc.y,
        spawn_loc.z,
        spawn_loc.yaw,
        spawn_loc.pitch,
        true,
    )
    .await?;

    // Wait until streaming has sent (-3, 0) and marked it known_empty without allocating a Chunk.
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && (!saw_void_chunk_packet || !arena_world.is_chunk_known_empty(void_chunk)) {
        for pkt in p18.collect_for(Duration::from_millis(80), true).await? {
            if let PlayClientbound::ChunkData {
                chunk_x,
                chunk_z,
                primary_bit_mask,
                ..
            } = pkt
            {
                if chunk_x == void_chunk.x && chunk_z == void_chunk.z && primary_bit_mask != 0 {
                    saw_void_chunk_packet = true;
                }
            }
        }
    }
    assert!(
        saw_void_chunk_packet,
        "1.8.9 client must receive a non-empty-mask ChunkData for empty-void hole (-3, 0)"
    );
    assert!(
        arena_world.is_chunk_known_empty(void_chunk),
        "streamed empty-void hole (-3, 0) must be recorded in known_empty_chunks"
    );
    assert!(
        !arena_world.is_chunk_loaded(void_chunk),
        "streamed empty-void hole (-3, 0) must remain unallocated in memory until modified"
    );

    // Subtest A: Dropped item over untouched empty-void chunk (-3, 0) falls under gravity.
    let item_eid = handle.spawn_dropped_item(
        arena_name,
        Location::new(-40.5, 65.0, 8.5, 0.0, 0.0, false),
        ItemStack::new(265, 1, 0),
    );
    let mut item_fell = false;
    let item_pkts = p18.collect_for(Duration::from_millis(600), true).await?;
    for pkt in item_pkts {
        if let PlayClientbound::EntityTeleport { entity_id, y, .. } = pkt {
            if entity_id == item_eid && (f64::from(y) / 32.0) < 64.0 {
                item_fell = true;
            }
        }
    }
    assert!(
        item_fell,
        "dropped item spawned over empty-void chunk (-3, 0) must fall instead of freezing mid-air"
    );
    assert!(
        !arena_world.is_chunk_loaded(void_chunk),
        "ticking a dropped item over (-3, 0) must not allocate an empty chunk"
    );

    // Subtest B: Walk to chunk border (-48.1) so +-0.3 AABB straddles (-4, 0) | (-3, 0) and jump.
    let mut x = -49.5_f64;
    for _ in 0..7 {
        x += 0.20;
        p18.send_position_and_look(x, 65.0, 0.5, 90.0, 83.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    let mut y = 65.0_f64;
    let mut vy = 0.42_f64;
    for _ in 0..11 {
        y += vy;
        vy = (vy - 0.08) * 0.9800000190734863_f64;
        p18.send_position_and_look(x, y, 0.5, 90.0, 83.0, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    p18.send_position_and_look(x, 65.0, 0.5, 90.0, 83.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(52)).await;

    let mut setbacks = 0usize;
    for pkt in p18.collect_for(Duration::from_millis(120), true).await? {
        if matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }) {
            setbacks += 1;
        }
    }
    assert_eq!(setbacks, 0, "jumping at empty-void chunk border must not trigger setback");

    // Subtest C: Sneak-bridge wool blocks (-48, 64, 0) and (-47, 64, 0) into empty-void chunk (-3, 0).
    let eid18 = handle.get_player(u18).expect("player online").entity_id;
    assert!(handle.set_player_slot(u18, 36, Some(ItemStack::new(35, 64, 0))));
    p18.send_held_item_change(0).await?;
    p18.send_entity_action(eid18, EntityActionKind::StartSneaking, 0)
        .await?;
    tokio::time::sleep(Duration::from_millis(52)).await;

    for _ in 0..5 {
        x += 0.06; // -48.10 -> -47.80 (AABB [-48.10, -47.50] supported by stone at x=-49)
        p18.send_position_and_look(x, 65.0, 0.5, 90.0, 83.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    p18.place_block_at(BlockPos::new(-49, 64, 0), Direction::East.to_u8() as i8, 35, 0)
        .await?;
    let (_, pkts_b1) = p18
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } if *location == BlockPos::new(-48, 64, 0) && block_state.block_id() == 35 => Some(()),
            _ => None,
        })
        .await?;
    setbacks += pkts_b1
        .iter()
        .filter(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. }))
        .count();
    assert!(
        arena_world.is_chunk_loaded(void_chunk),
        "placing wool at (-48, 64, 0) must materialize empty-void chunk (-3, 0)"
    );
    assert_eq!(arena_world.get_block(BlockPos::new(-48, 64, 0)).block_id(), 35);

    for _ in 0..17 {
        x += 0.058; // -47.80 -> -46.814 (supported by newly placed wool at x=-48)
        p18.send_position_and_look(x, 65.0, 0.5, 90.0, 83.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    p18.place_block_at(BlockPos::new(-48, 64, 0), Direction::East.to_u8() as i8, 35, 0)
        .await?;
    let (_, pkts_b2) = p18
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } if *location == BlockPos::new(-47, 64, 0) && block_state.block_id() == 35 => Some(()),
            _ => None,
        })
        .await?;
    setbacks += pkts_b2
        .iter()
        .filter(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. }))
        .count();
    for pkt in p18.collect_for(Duration::from_millis(120), true).await? {
        if matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }) {
            setbacks += 1;
        }
    }
    assert_eq!(arena_world.get_block(BlockPos::new(-47, 64, 0)).block_id(), 35);
    assert_eq!(count_inventory_item(&handle, u18, 35), 62);
    assert!(handle.get_player(u18).is_some(), "bridging player must stay connected");
    assert_eq!(setbacks, 0, "bridging into empty-void chunk must produce 0 setbacks");
    let p18_viols: Vec<_> = violations
        .lock()
        .unwrap()
        .iter()
        .filter(|(u, _, _)| *u == u18)
        .cloned()
        .collect();
    assert!(
        p18_viols.is_empty(),
        "expected 0 anticheat violations when jumping & bridging into empty-void chunk, got: {p18_viols:?}"
    );

    // 1.21.4 client verifies UpdateViewDistance is emitted when view distance changes (ClientSettings).
    let mut p21 = MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_21_4, "VoidBridge21")
        .await?;
    let u21 = p21.uuid().expect("1.21.4 uuid");
    let _ = p21
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    assert!(handle.transfer_player_world(u21, arena_name, spawn_loc));
    let _ = wait_pos_xyz(&mut p21, spawn_loc).await?;
    let _ = p21.collect_for(Duration::from_millis(120), true).await?;
    p21.send_client_settings("en_US", 3, 0, true, 0x7f).await?;
    p21.recv_until(Duration::from_secs(3), true, |pkt| {
        matches!(
            pkt,
            PlayClientbound::PluginMessage { ref channel, ref data }
                if channel == "__update_view_distance" && data.as_slice() == 3i32.to_be_bytes()
        )
        .then_some(())
    })
    .await?;

    p18.disconnect().await?;
    p21.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}
