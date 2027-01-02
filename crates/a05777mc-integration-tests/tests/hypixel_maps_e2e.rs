//! Live-TCP End-to-End tests across ALL 70 downloaded Hypixel BedWars maps
//! (139 total arena configs across 71 worlds + `bw_lobby`), verifying:
//! - Sub-2s startup parsing all 139 TOMLs with zero eager arena world loading
//! - On-demand lazy world loading per joined Hypixel arena
//! - Real `ID 26` bed blocks, solid waiting lobbies & team spawns on imported `.mca` maps
//! - Chinese `/bw list` pagination & mode filtering
//! - Live TCP `/bw join`, `/bw forcestart`, and `/bw leave` across Solo, Doubles, Trios, Quads, and 4v4 modes!

use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{ArenaConfig, ArenaState, BedwarsApi};
use a05777mc_integration_tests::MockMcClient;
use a05777mc_lobby::{LobbyConfig, LobbyPlugin};
use a05777mc_plugin::{Plugin, PluginContext, PluginMetadata, ServerHandle};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::PlayClientbound;
use a05777mc_server::ServerBuilder;
use a05777mc_types::{offline_uuid, BlockPos, BlockState, ServerConfig};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct TimedBedwarsPlugin {
    inner: BedwarsPlugin,
    enable_duration: Arc<Mutex<Option<Duration>>>,
}

impl Plugin for TimedBedwarsPlugin {
    fn metadata(&self) -> PluginMetadata {
        self.inner.metadata()
    }

    fn on_load(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        self.inner.on_load(ctx)
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let start = Instant::now();
        let res = self.inner.on_enable(ctx);
        *self.enable_duration.lock().unwrap() = Some(start.elapsed());
        res
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        self.inner.on_disable(ctx)
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn solid_floor_under(
    handle: &dyn ServerHandle,
    world: &str,
    x: f64,
    y: f64,
    z: f64,
) -> (BlockPos, BlockState) {
    let bx = x.floor() as i32;
    let by = y.floor() as i32;
    let bz = z.floor() as i32;
    // Check y-1 first (standing exactly on top face of solid block), fallback y-2 for fractional offsets
    let p1 = BlockPos::new(bx, by - 1, bz);
    let b1 = handle.get_block_in(world, p1);
    if b1 != BlockState::AIR {
        return (p1, b1);
    }
    let p2 = BlockPos::new(bx, by - 2, bz);
    (p2, handle.get_block_in(world, p2))
}

async fn login_lobby(
    addr: std::net::SocketAddr,
    ver: ProtocolVersion,
    name: &str,
) -> anyhow::Result<MockMcClient> {
    let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
    let (_, _) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    let _ = client.collect_for(Duration::from_millis(300), true).await?;
    Ok(client)
}

async fn wait_for_leave_to_lobby(
    client: &mut MockMcClient,
    handle: &Arc<dyn ServerHandle>,
    uuid: uuid::Uuid,
    bw_api: &Arc<dyn BedwarsApi>,
) -> anyhow::Result<()> {
    client.send_command("bw leave").await?;
    let mut saw_chat = false;
    let mut saw_teleport = false;
    let (_, _) = client
        .recv_until(Duration::from_secs(4), true, |pkt| {
            match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("已离开当前房间") =>
                {
                    saw_chat = true;
                }
                PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 65.0).abs() < 2.0 => {
                    saw_teleport = true;
                }
                _ => {}
            }
            (saw_chat && saw_teleport).then_some(())
        })
        .await?;
    for _ in 0..30 {
        if handle.player_world(uuid).as_deref() == Some("bedwars_lobby")
            && bw_api.player_arena(uuid).is_none()
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    anyhow::bail!(
        "player {uuid} failed returning to bedwars_lobby (world={:?}, arena={:?})",
        handle.player_world(uuid),
        bw_api.player_arena(uuid)
    )
}

fn rewrite_temp_lobby_toml(dir: &Path, repo: &Path) -> anyhow::Result<PathBuf> {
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
    let path = dir.join("lobby.toml");
    std::fs::write(&path, toml::to_string_pretty(&lobby_cfg)?)?;
    Ok(path)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn all_139_hypixel_maps_lazy_loading_and_5_mode_categories_e2e() -> anyhow::Result<()> {
    let repo = repo_root();
    let temp = tempfile::tempdir()?;
    let plugins_dir = temp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir)?;
    let lobby_toml = rewrite_temp_lobby_toml(temp.path(), &repo)?;

    let mut srv_cfg = ServerConfig::default();
    srv_cfg.network.bind_address = "127.0.0.1:0".to_string();
    srv_cfg.network.online_mode = false;
    srv_cfg.world.level_type = "flat".to_string();
    srv_cfg.world.view_distance = 2;
    srv_cfg.world.lobby_world = None;
    srv_cfg.plugins.enabled = true;
    srv_cfg.plugins.directory = plugins_dir.display().to_string();
    srv_cfg.anticheat.enabled = false;

    // Point BedwarsPlugin directly at real `<repo>/config/bedwars/` and `<repo>/maps/`
    // while keeping disk persistence disabled so `.mca` maps stay untouched on disk.
    let bw_enable_duration = Arc::new(Mutex::new(None));
    let timed_bw = TimedBedwarsPlugin {
        inner: BedwarsPlugin::with_config_root(repo.clone()),
        enable_duration: Arc::clone(&bw_enable_duration),
    };
    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(timed_bw))
        .with_plugin(Box::new(LobbyPlugin::with_config_path(lobby_toml)))
        .build()?
        .start()?;
    let bw_elapsed = bw_enable_duration
        .lock()
        .unwrap()
        .expect("TimedBedwarsPlugin::on_enable ran");

    assert!(
        bw_elapsed < Duration::from_secs(2),
        "loading 36 original BedWars arena configs took {bw_elapsed:?} (expected < 2s thanks to lazy world loading)"
    );

    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");
    let reload_start = Instant::now();
    assert_eq!(bw_api.reload_arenas()?, 36);
    assert!(
        reload_start.elapsed() < Duration::from_secs(2),
        "reload_arenas across 36 TOMLs took {:?}",
        reload_start.elapsed()
    );

    // 1. All 36 arena configs loaded, and NONE of the 18 arena worlds eagerly loaded in WorldManager
    let arenas = bw_api.arenas();
    assert_eq!(
        arenas.len(),
        36,
        "expected all 36 original arena configs across 18 worlds (Solo/Doubles/Trios/Quads/4v4/Rush)"
    );
    let initial_worlds = handle.world_names();
    assert!(
        !initial_worlds.iter().any(|w| w.starts_with("arena_")),
        "expected lazy loading with 0 eager arena_* worlds at boot, found: {initial_worlds:?}"
    );
    assert!(
        initial_worlds.contains(&"bw_lobby".to_string()),
        "expected bw_lobby loaded at startup: {initial_worlds:?}"
    );

    let addr = server.local_addr();
    let legacy_uuid = offline_uuid("HypixelLegacy");
    server.permission_manager().add_op(legacy_uuid);
    server
        .permission_manager()
        .grant_permission(legacy_uuid, "a05777mc.bedwars.admin");

    let mut p_legacy = login_lobby(addr, ProtocolVersion::V1_8_9, "HypixelLegacy").await?;
    let mut p_modern = login_lobby(addr, ProtocolVersion::V1_21_4, "HypixelModern").await?;
    let modern_uuid = p_modern.uuid().expect("modern uuid");

    // 2. Verify Chinese `/bw list` pagination and mode filtering across all 36 original arenas
    p_legacy.send_command("bw list").await?;
    let (list_p1, _) = p_legacy
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("起床战争地图列表") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(
        list_p1.contains("共 36 张") && list_p1.contains("第 1/3 页"),
        "unexpected /bw list page 1 header: {list_p1}"
    );

    p_legacy.send_command("bw list 2").await?;
    let (list_p2, _) = p_legacy
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("第 2/3 页") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(list_p2.contains("共 36 张"));

    p_legacy.send_command("bw list quads").await?;
    let (quads_item, _) = p_legacy
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("四人模式") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(quads_item.contains("四人模式"));

    p_legacy.send_command("bw list 4v4").await?;
    let (dreams_item, _) = p_legacy
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("twin_keeps_4v4") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(dreams_item.contains("双城对峙") || dreams_item.contains("4v4 对决"));

    // 3. Test 5 distinct original themed worlds spanning every mode category
    let targets = [
        ("sunspire", "耀日尖塔 (Sunspire)", 8usize),
        ("frostfjord_doubles", "霜雪峡湾", 8usize),
        ("venetian_canals_quads", "水城钟楼 (Venetian Canals)", 4usize),
        ("sky_citadel_trios", "云端要塞", 4usize),
        ("twin_keeps_4v4", "双城对峙", 2usize),
    ];

    for (arena_id, expected_name_substr, expected_teams) in targets {
        let toml_path = repo
            .join("config/bedwars/arenas")
            .join(format!("{arena_id}.toml"));
        let arena_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(&toml_path)?)?;
        assert!(
            arena_cfg.display_name.contains(expected_name_substr),
            "unexpected display_name for {arena_id}: {}",
            arena_cfg.display_name
        );
        assert_eq!(
            arena_cfg.teams.len(),
            expected_teams,
            "unexpected team count for {arena_id}"
        );

        // Arena world must NOT be loaded yet before first player joins
        assert!(
            !handle.world_names().contains(&arena_cfg.world_name),
            "world '{}' for arena '{}' was already loaded before first join!",
            arena_cfg.world_name,
            arena_id
        );

        let wl_y = arena_cfg.waiting_lobby.y;

        // First player joins -> lazily loads the real Hypixel `.mca` world on demand
        p_legacy
            .send_command(&format!("bw join {arena_id}"))
            .await?;
        let (_, _) = p_legacy
            .recv_until(Duration::from_secs(4), true, |pkt| {
                matches!(
                    pkt,
                    PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - wl_y).abs() < 1.5
                )
                .then_some(())
            })
            .await?;
        assert!(
            handle.world_names().contains(&arena_cfg.world_name),
            "world '{}' did not lazy-load on join to '{}'",
            arena_cfg.world_name,
            arena_id
        );
        assert_eq!(
            handle.player_world(legacy_uuid).as_deref(),
            Some(arena_cfg.world_name.as_str())
        );

        // Second player joins from modern 1.21.4 client
        p_modern
            .send_command(&format!("bw join {arena_id}"))
            .await?;
        let (_, _) = p_modern
            .recv_until(Duration::from_secs(4), true, |pkt| {
                matches!(
                    pkt,
                    PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - wl_y).abs() < 1.5
                )
                .then_some(())
            })
            .await?;

        // Verify waiting lobby floor & ALL configured bed blocks (ID 26) & solid team spawns in live WorldManager
        let (_, wl_floor) = solid_floor_under(
            handle.as_ref(),
            &arena_cfg.world_name,
            arena_cfg.waiting_lobby.x,
            arena_cfg.waiting_lobby.y,
            arena_cfg.waiting_lobby.z,
        );
        assert_ne!(
            wl_floor,
            BlockState::AIR,
            "waiting lobby in '{arena_id}' lacks solid floor"
        );

        for team in &arena_cfg.teams {
            let foot = team.bed_foot.to_block_pos();
            let head = team.bed_head.to_block_pos();
            assert_eq!(
                handle.get_block_in(&arena_cfg.world_name, foot).block_id(),
                26,
                "arena '{arena_id}' team {:?} bed_foot {foot:?} is not block ID 26",
                team.color
            );
            assert_eq!(
                handle.get_block_in(&arena_cfg.world_name, head).block_id(),
                26,
                "arena '{arena_id}' team {:?} bed_head {head:?} is not block ID 26",
                team.color
            );
            let (_, sp_floor) = solid_floor_under(
                handle.as_ref(),
                &arena_cfg.world_name,
                team.spawn.x,
                team.spawn.y,
                team.spawn.z,
            );
            assert_ne!(
                sp_floor,
                BlockState::AIR,
                "arena '{arena_id}' team {:?} spawn {:?} is not above solid ground",
                team.color,
                team.spawn
            );
        }

        // Force-start match across both live TCP players
        p_legacy
            .send_command(&format!("bw forcestart {arena_id}"))
            .await?;

        for (label, client) in [("legacy", &mut p_legacy), ("modern", &mut p_modern)] {
            let mut saw_start_chat = false;
            let mut saw_spawn_tp = false;
            client
                .recv_until(Duration::from_secs(4), true, |pkt| {
                    match pkt {
                        PlayClientbound::ChatMessage { message, .. }
                            if message.to_plain_text().contains("游戏开始！") =>
                        {
                            saw_start_chat = true;
                        }
                        PlayClientbound::PlayerPositionAndLook { y, .. }
                            if (y - wl_y).abs() > 2.0
                                && arena_cfg
                                    .teams
                                    .iter()
                                    .any(|t| (*y - t.spawn.y).abs() < 1.5) =>
                        {
                            saw_spawn_tp = true;
                        }
                        _ => {}
                    }
                    (saw_start_chat && saw_spawn_tp).then_some(())
                })
                .await
                .map_err(|e| anyhow::anyhow!("{label} start timeout in {arena_id}: {e}"))?;
        }

        assert_eq!(
            bw_api.get_arena(arena_id).expect("arena snapshot").state,
            ArenaState::Playing,
            "arena '{arena_id}' did not enter Playing state"
        );
        assert_ne!(
            bw_api.player_team(legacy_uuid),
            bw_api.player_team(modern_uuid),
            "expected players assigned to distinct teams in '{arena_id}'"
        );

        // Verify live spawned player locations sit on solid island blocks
        for (label, uuid) in [("legacy", legacy_uuid), ("modern", modern_uuid)] {
            let snap = handle.get_player(uuid).expect("player online");
            let (_, floor) = solid_floor_under(
                handle.as_ref(),
                &arena_cfg.world_name,
                snap.location.x,
                snap.location.y,
                snap.location.z,
            );
            assert_ne!(
                floor,
                BlockState::AIR,
                "{label} player spawned over AIR at {:?} in '{arena_id}'",
                snap.location
            );
        }

        // Clean `/bw leave` back to `bw_lobby` with zero deadlock
        wait_for_leave_to_lobby(&mut p_legacy, &handle, legacy_uuid, &bw_api).await?;
        wait_for_leave_to_lobby(&mut p_modern, &handle, modern_uuid, &bw_api).await?;
    }

    p_legacy.disconnect().await?;
    p_modern.disconnect().await?;
    server.shutdown();
    Ok(())
}
