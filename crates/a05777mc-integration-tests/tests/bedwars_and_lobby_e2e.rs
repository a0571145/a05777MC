//! Live-TCP End-to-End integration tests for `a05777mc-lobby`, `a05777mc-bedwars`,
//! `a05777mc-bedwars-api`, real Hypixel Lighthouse & Main Lobby `.mca` assets,
//! third-party addon extensions, and dynamic `.so` `cdylib` plugin loading.

use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{
    BedwarsApi, BedwarsArenaResetEvent, BedwarsBedBreakEvent, BedwarsGameEndEvent,
    BedwarsGameStartEvent, BedwarsPlayerKillEvent, BedwarsSpecialItemUseEvent, CosmeticHook,
    Currency, CustomTrapHandler, ShopItemDef, TeamColor,
};
use a05777mc_integration_tests::MockMcClient;
use a05777mc_lobby::{
    LobbyConfig, LobbyPlugin, GAME_SELECTOR_WINDOW_ID, ITEM_BOOK, ITEM_CLOCK, ITEM_COMPASS,
    ITEM_DYE, ITEM_EMERALD, ITEM_NETHER_STAR, ITEM_PAPER, LOBBY_SWITCHER_WINDOW_ID,
    SLOT_GAME_SELECTOR, SLOT_MAIN_FRIENDS, SLOT_MAIN_PARTY, SLOT_MAIN_SWITCHER, SLOT_QUICK_PLAY,
    SLOT_REPLAYS, SLOT_STATS, SLOT_VISIBILITY,
};
use a05777mc_plugin::{
    EventPriority, Plugin, PluginContext, PluginMetadata, ServerHandle, PLUGIN_API_VERSION,
};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{PlayClientbound, ScoreboardObjectiveMode, UseEntityAction};
use a05777mc_server::ServerBuilder;
use a05777mc_types::{offline_uuid, BlockPos, BlockState, ItemStack, Location, ServerConfig};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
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
    stats_file: PathBuf,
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
    let maps_invasion = repo.join("maps/arenas/invasion");

    // 1. Rewritten lobby.toml pointing to real repo maps (bw_lobby, bedwars_lobby, duels_lobby, skywars_lobby)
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

    // 2. Rewritten config/bedwars/bedwars.toml + config/bedwars/arenas/*.toml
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
        .replace("countdown_seconds = 20", &format!("countdown_seconds = {fast_countdown_secs}"))
        .replace("respawn_seconds = 5", "respawn_seconds = 1");
    std::fs::write(bw_dir.join("bedwars.toml"), rewritten_bw)?;

    for (name, target_map) in [
        ("sunspire.toml", &maps_sunspire),
        ("sunspire_doubles.toml", &maps_sunspire),
        ("invasion.toml", &maps_invasion),
    ] {
        let arena_raw = std::fs::read_to_string(repo.join("config/bedwars/arenas").join(name))?;
        let arena_rewritten = arena_raw
            .replace(
                "world_dir = \"maps/arenas/sunspire\"",
                &format!("world_dir = \"{}\"", target_map.display()),
            )
            .replace(
                "world_dir = \"maps/arenas/invasion\"",
                &format!("world_dir = \"{}\"", target_map.display()),
            );
        std::fs::write(arenas_dir.join(name), arena_rewritten)?;
    }

    Ok(TestConfigs {
        _temp: temp,
        root,
        lobby_toml,
        stats_file,
        plugins_dir,
    })
}

fn base_server_config(plugins_dir: &Path) -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 2;
    cfg.world.lobby_world = None; // Keep "world" default so LobbyPlugin loads bw_lobby via read-only AnvilStorage
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
    cfg
}

async fn login_wait_world_and_packets(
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
    // Allow PlayerJoinEvent transfer into `bw_lobby` and NPC/hotbar packets to arrive
    let extra = client.collect_for(Duration::from_millis(350), true).await?;
    all.extend(extra);
    Ok((client, all))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bw_lobby_spawn_npcs_protection_void_and_selector_e2e() -> anyhow::Result<()> {
    let cfgs = prepare_test_configs(2)?;
    let mut srv_cfg = base_server_config(&cfgs.plugins_dir);
    srv_cfg.anticheat.enabled = false;

    let lobby_plugin = LobbyPlugin::with_config_path(cfgs.lobby_toml.clone());
    let lobby_rt = lobby_plugin.runtime();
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

    let (mut hub_legacy, legacy_pkts) =
        login_wait_world_and_packets(addr, ProtocolVersion::V1_8_9, "HubPlayer").await?;
    let (mut hub_modern, modern_pkts) =
        login_wait_world_and_packets(addr, ProtocolVersion::V1_21_4, "ModernHub").await?;

    let legacy_uuid = hub_legacy.uuid().expect("legacy uuid");
    let modern_uuid = hub_modern.uuid().expect("modern uuid");

    assert_eq!(handle.player_world(legacy_uuid).as_deref(), Some("bw_lobby"));
    assert_eq!(handle.player_world(modern_uuid).as_deref(), Some("bw_lobby"));

    // 1. Verify MainHub (`bw_lobby`) hotbar items, Chinese sidebar scoreboard ("主大厅"),
    //    27 total 4-tier NPCs (3 in bw_lobby, 8 in bedwars_lobby, 10 in duels_lobby, 6 in skywars_lobby), and holograms
    for (label, pkts) in [("1.8.9", &legacy_pkts), ("1.21.4", &modern_pkts)] {
        let has_scoreboard = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::ScoreboardObjective {
                    mode: ScoreboardObjectiveMode::Create | ScoreboardObjectiveMode::Update,
                    value: Some(val),
                    ..
                } if val.contains("主大厅")
            )
        });
        assert!(has_scoreboard, "{label} missing Chinese MainHub sidebar scoreboard (主大厅)");

        let has_tablist_branding = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::PlayerListHeaderAndFooter { header, footer }
                    if header.to_plain_text().contains("a05777MC")
                        && footer.to_plain_text().contains("test.rustmc.dev")
            )
        });
        assert!(
            has_tablist_branding,
            "{label} missing Lobby TabList branding (a05777MC / test.rustmc.dev)"
        );

        let has_lobby_footer = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::UpdateScore { score_name, .. }
                    if score_name.contains("test.rustmc.dev")
            )
        });
        let has_lobby_author_last_line = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::UpdateScore {
                    score_name,
                    value: Some(1),
                    ..
                } if score_name == "§7by a05777"
            )
        });
        assert!(
            has_lobby_footer && has_lobby_author_last_line,
            "{label} missing Lobby scoreboard footer (test.rustmc.dev) or last line (§7by a05777)"
        );

        let has_compass = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::SetSlot { slot, item: Some(it), .. }
                    if *slot as usize == SLOT_MAIN_SWITCHER && it.item_id == ITEM_COMPASS
            ) || matches!(
                p,
                PlayClientbound::WindowItems { slots, .. }
                    if slots.get(SLOT_MAIN_SWITCHER).and_then(|s| s.as_ref()).is_some_and(|it| it.item_id == ITEM_COMPASS)
            )
        });
        assert!(has_compass, "{label} missing MainHub Lobby Switcher Compass hotbar item");

        // Verify MainHub hotbar slots: 37 Book, 38 Paper, 40 Clock, 44 Dye
        let has_book = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::SetSlot { slot, item: Some(it), .. }
                    if *slot as usize == SLOT_MAIN_FRIENDS && it.item_id == ITEM_BOOK
            )
        });
        let has_paper = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::SetSlot { slot, item: Some(it), .. }
                    if *slot as usize == SLOT_MAIN_PARTY && it.item_id == ITEM_PAPER
            )
        });
        let has_clock = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::SetSlot { slot, item: Some(it), .. }
                    if *slot as usize == SLOT_REPLAYS && it.item_id == ITEM_CLOCK
            )
        });
        let has_dye = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::SetSlot { slot, item: Some(it), .. }
                    if *slot as usize == SLOT_VISIBILITY && it.item_id == ITEM_DYE
            )
        });
        assert!(
            has_book && has_paper && has_clock && has_dye,
            "{label} missing MainHub hotbar items (book={has_book}, paper={has_paper}, clock={has_clock}, dye={has_dye})"
        );
    }

    // Verify all 27 4-tier Lobby NPCs spawned across bw_lobby (3), bedwars_lobby (8), duels_lobby (10), skywars_lobby (6)
    let npcs = lobby_rt.active_npcs();
    assert_eq!(npcs.len(), 27, "expected 27 total 4-tier Lobby NPCs");
    assert_eq!(
        npcs.iter().filter(|n| n.world == "bw_lobby").count(),
        3,
        "expected 3 MainHub NPCs in bw_lobby"
    );
    assert_eq!(
        npcs.iter().filter(|n| n.world == "bedwars_lobby").count(),
        8,
        "expected 8 BedWars Lobby NPCs in bedwars_lobby"
    );
    assert_eq!(
        npcs.iter().filter(|n| n.world == "duels_lobby").count(),
        10,
        "expected 10 Duels Lobby NPCs in duels_lobby"
    );
    assert_eq!(
        npcs.iter().filter(|n| n.world == "skywars_lobby").count(),
        6,
        "expected 6 SkyWars Lobby NPCs in skywars_lobby"
    );
    for expected_name in [
        "起床战争大厅",
        "决斗竞技大厅",
        "空岛战争大厅",
        "起床战争 · 单人",
        "起床战争 · 双人",
        "起床战争 · 四人",
        "快速加入对局",
        "战绩与排行榜",
        "快捷购买与装饰",
        "极速起床",
    ] {
        assert!(
            npcs.iter().any(|n| n.name.contains(expected_name)),
            "missing localized NPC name '{expected_name}': {:?}",
            npcs.iter().map(|n| &n.name).collect::<Vec<_>>()
        );
    }
    let goto_bw_npc = npcs
        .iter()
        .find(|n| n.world == "bw_lobby" && n.id == "goto_bedwars")
        .expect("goto_bedwars NPC in bw_lobby");
    let solo_npc = npcs
        .iter()
        .find(|n| n.world == "bedwars_lobby" && n.id == "bw_solo")
        .expect("bw_solo NPC in bedwars_lobby");
    // Verify SpawnPlayer for MainHub NPC and ArmorStand/SpawnMob holograms arrived on 1.8.9 client
    assert!(
        legacy_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::SpawnPlayer { entity_id, .. } if *entity_id == goto_bw_npc.entity_id
        )),
        "1.8.9 client did not receive goto_bedwars NPC SpawnPlayer in bw_lobby"
    );
    assert!(
        legacy_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::SpawnMob { mob_type: 30, .. })),
        "1.8.9 client did not receive ArmorStand hologram lines"
    );

    // 2. Block break protection in bw_lobby -> cancelled & reverted
    let lobby_block_pos = BlockPos::new(0, 64, 0);
    let orig_block = handle.get_block_in("bw_lobby", lobby_block_pos);
    hub_legacy.send_digging(0, lobby_block_pos, 1).await?;
    hub_legacy.send_digging(2, lobby_block_pos, 1).await?;
    let (reverted, _) = hub_legacy
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } if *location == lobby_block_pos => Some(*block_state),
            _ => None,
        })
        .await?;
    assert_eq!(reverted, orig_block);
    assert_eq!(handle.get_block_in("bw_lobby", lobby_block_pos), orig_block);

    // 3. PvP damage protection in bw_lobby -> zero health loss
    let modern_eid = handle.get_player(modern_uuid).unwrap().entity_id;
    hub_legacy
        .send_use_entity(modern_eid, UseEntityAction::Attack)
        .await?;
    let mod_after_hit = hub_modern.collect_for(Duration::from_millis(120), true).await?;
    assert!(
        !mod_after_hit
            .iter()
            .any(|p| matches!(p, PlayClientbound::UpdateHealth { health, .. } if *health < 20.0)),
        "Lobby PvP protection failed!"
    );

    // 4. Void rescue (< void_y = 40.0) teleports back to (0.5, 65.0, 0.5)
    // First echo the vanilla 1.8.9 post-teleport spawn position so a fast (<1s) login does not
    // trigger the server's 1.8.9 anti-stale-pre-teleport movement filter when jumping 30 blocks.
    hub_legacy.send_position(0.5, 65.0, 0.5, true).await?;
    hub_legacy.send_position(0.5, 35.0, 0.5, false).await?;
    let (_, _) = hub_legacy
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 65.0).abs() < 0.5 => {
                Some(())
            }
            _ => None,
        })
        .await?;

    // 5a. Right-click Compass in MainHub (`bw_lobby`) -> Lobby Switcher GUI (`window_id = 41`) opens
    hub_modern.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    hub_modern
        .send_use_item(Some(ItemStack::new(ITEM_COMPASS, 1, 0)))
        .await?;
    let (switcher_title, _) = hub_modern
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::OpenWindow {
                window_id,
                window_title,
                ..
            } if *window_id == LOBBY_SWITCHER_WINDOW_ID => Some(window_title.to_plain_text()),
            _ => None,
        })
        .await?;
    assert!(
        switcher_title.contains("大厅与游戏切换"),
        "unexpected MainHub switcher title: {switcher_title}"
    );
    hub_modern.send_close_window(LOBBY_SWITCHER_WINDOW_ID).await?;

    // 5b. Transition both clients to `bedwars_lobby` via `/bwlobby` -> verify BedWars Lobby
    //     scoreboard ("起床战争大厅"), hotbar (`ITEM_NETHER_STAR`, `ITEM_EMERALD`), and `bw_solo` NPC
    hub_modern.send_command("bwlobby").await?;
    let (_, mut mod_bw_pkts) = hub_modern
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(
                pkt,
                PlayClientbound::PlayerPositionAndLook { y, z, .. }
                    if (*y - 65.0).abs() < 1.5 && (*z - 12.5).abs() < 2.0
            )
            .then_some(())
        })
        .await?;
    mod_bw_pkts.extend(hub_modern.collect_for(Duration::from_millis(250), true).await?);

    hub_legacy.send_command("bwlobby").await?;
    let (_, mut leg_bw_pkts) = hub_legacy
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(
                pkt,
                PlayClientbound::PlayerPositionAndLook { y, z, .. }
                    if (*y - 65.0).abs() < 1.5 && (*z - 12.5).abs() < 2.0
            )
            .then_some(())
        })
        .await?;
    leg_bw_pkts.extend(hub_legacy.collect_for(Duration::from_millis(250), true).await?);

    assert_eq!(handle.player_world(modern_uuid).as_deref(), Some("bedwars_lobby"));
    assert_eq!(handle.player_world(legacy_uuid).as_deref(), Some("bedwars_lobby"));

    for (label, pkts) in [("1.8.9", &leg_bw_pkts), ("1.21.4", &mod_bw_pkts)] {
        let has_bw_scoreboard = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::ScoreboardObjective {
                    mode: ScoreboardObjectiveMode::Create | ScoreboardObjectiveMode::Update,
                    value: Some(val),
                    ..
                } if val.contains("起床战争大厅")
            )
        });
        assert!(
            has_bw_scoreboard,
            "{label} missing BedWars Lobby sidebar scoreboard (起床战争大厅)"
        );

        let has_star = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::SetSlot { slot, item: Some(it), .. }
                    if *slot as usize == SLOT_QUICK_PLAY && it.item_id == ITEM_NETHER_STAR
            )
        });
        let has_emerald = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::SetSlot { slot, item: Some(it), .. }
                    if *slot as usize == SLOT_STATS && it.item_id == ITEM_EMERALD
            )
        });
        let has_compass = pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::SetSlot { slot, item: Some(it), .. }
                    if *slot as usize == SLOT_GAME_SELECTOR && it.item_id == ITEM_COMPASS
            )
        });
        assert!(
            has_compass && has_star && has_emerald,
            "{label} missing BedWars Lobby hotbar items (compass={has_compass}, star={has_star}, emerald={has_emerald})"
        );
    }
    assert!(
        leg_bw_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::SpawnPlayer { entity_id, .. } if *entity_id == solo_npc.entity_id
        )),
        "1.8.9 client did not receive bw_solo NPC SpawnPlayer in bedwars_lobby"
    );

    // 5c. Right-click Game Selector Compass in `bedwars_lobby` -> Chest GUI window_id = 40 opens -> click slot 10 joins Solo
    hub_modern.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    hub_modern
        .send_use_item(Some(ItemStack::new(ITEM_COMPASS, 1, 0)))
        .await?;
    let (selector_title, _) = hub_modern
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::OpenWindow {
                window_id,
                window_title,
                ..
            } if *window_id == GAME_SELECTOR_WINDOW_ID => Some(window_title.to_plain_text()),
            _ => None,
        })
        .await?;
    assert!(
        selector_title.contains("起床战争 · 模式选择"),
        "unexpected selector title: {selector_title}"
    );

    let lh_cfg: a05777mc_bedwars_api::ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    let lh_wl_y = lh_cfg.waiting_lobby.y;

    hub_modern
        .send_click_window(
            GAME_SELECTOR_WINDOW_ID,
            10,
            0,
            1,
            0,
            Some(ItemStack::new(355, 1, 14)),
        )
        .await?;
    let (_, _) = hub_modern
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - lh_wl_y).abs() < 1.5 => {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert_eq!(
        handle.player_world(modern_uuid).as_deref(),
        Some("arena_sunspire")
    );

    // 6. HubPlayer (in bedwars_lobby) walks within NPC reach (<= 6.5 blocks) and right-clicks `bw_solo` NPC -> joins `arena_sunspire`
    let near_solo_npc = Location::new(
        solo_npc.location.x + 1.5,
        solo_npc.location.y,
        solo_npc.location.z + 1.5,
        0.0,
        0.0,
        true,
    );
    handle.teleport_player(legacy_uuid, near_solo_npc)?;
    let (_, _) = hub_legacy
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { x, z, .. }
                if (*x - near_solo_npc.x).abs() < 1.0 && (*z - near_solo_npc.z).abs() < 1.0 =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    hub_legacy
        .send_position_and_look(
            near_solo_npc.x,
            near_solo_npc.y,
            near_solo_npc.z,
            near_solo_npc.yaw,
            near_solo_npc.pitch,
            true,
        )
        .await?;
    hub_legacy
        .send_use_entity(solo_npc.entity_id, UseEntityAction::Interact)
        .await?;
    let (_, _) = hub_legacy
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - lh_wl_y).abs() < 1.5 => {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert_eq!(
        handle.player_world(legacy_uuid).as_deref(),
        Some("arena_sunspire")
    );

    hub_legacy.disconnect().await?;
    hub_modern.disconnect().await?;
    server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_cross_version_bedwars_match_shop_upgrades_rollback_stats_e2e() -> anyhow::Result<()>
{
    let cfgs = prepare_test_configs(1)?;
    let mut srv_cfg = base_server_config(&cfgs.plugins_dir);
    srv_cfg.anticheat.enabled = true;

    let lobby_plugin = LobbyPlugin::with_config_path(cfgs.lobby_toml.clone());
    let bw_plugin = BedwarsPlugin::with_config_root(cfgs.root.clone());

    let started = Arc::new(AtomicBool::new(false));
    let bed_broken = Arc::new(AtomicBool::new(false));
    let game_ended = Arc::new(AtomicBool::new(false));
    let arena_reset = Arc::new(AtomicBool::new(false));
    let special_used = Arc::new(AtomicBool::new(false));
    let final_kills = Arc::new(AtomicUsize::new(0));

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let events = server.plugin_events();

    {
        let s = Arc::clone(&started);
        events.register::<BedwarsGameStartEvent, _>("bw-test", EventPriority::Monitor, move |_| {
            s.store(true, Ordering::SeqCst);
        });
    }
    {
        let b = Arc::clone(&bed_broken);
        events.register::<BedwarsBedBreakEvent, _>("bw-test", EventPriority::Monitor, move |_| {
            b.store(true, Ordering::SeqCst);
        });
    }
    {
        let e = Arc::clone(&game_ended);
        events.register::<BedwarsGameEndEvent, _>("bw-test", EventPriority::Monitor, move |_| {
            e.store(true, Ordering::SeqCst);
        });
    }
    {
        let r = Arc::clone(&arena_reset);
        events.register::<BedwarsArenaResetEvent, _>("bw-test", EventPriority::Monitor, move |_| {
            r.store(true, Ordering::SeqCst);
        });
    }
    {
        let sp = Arc::clone(&special_used);
        events.register::<BedwarsSpecialItemUseEvent, _>(
            "bw-test",
            EventPriority::Monitor,
            move |_| {
                sp.store(true, Ordering::SeqCst);
            },
        );
    }
    {
        let fk = Arc::clone(&final_kills);
        events.register::<BedwarsPlayerKillEvent, _>(
            "bw-test",
            EventPriority::Monitor,
            move |ev| {
                if ev.is_final_kill {
                    fk.fetch_add(1, Ordering::SeqCst);
                }
            },
        );
    }

    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    let red_uuid = offline_uuid("RedLegacy");
    server.permission_manager().add_op(red_uuid);
    server
        .permission_manager()
        .grant_permission(red_uuid, "a05777mc.bedwars.admin");

    let (mut p_red, _) =
        login_wait_world_and_packets(addr, ProtocolVersion::V1_8_9, "RedLegacy").await?;
    let (mut p_blue, _) =
        login_wait_world_and_packets(addr, ProtocolVersion::V26_4, "BlueFuture").await?;
    let blue_uuid = p_blue.uuid().expect("blue uuid");

    let lh_cfg: a05777mc_bedwars_api::ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    let lh_wl_y = lh_cfg.waiting_lobby.y;

    // 1. Both players join `sunspire` arena via `/bw join sunspire`
    p_red.send_command("bw join sunspire").await?;
    let (_, red_join_pkts) = p_red
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - lh_wl_y).abs() < 1.5).then_some(())
        })
        .await?;

    p_blue.send_command("bw join sunspire").await?;
    let (_, _) = p_blue
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - lh_wl_y).abs() < 1.5).then_some(())
        })
        .await?;

    // Force-start match cleanly via `/bw forcestart sunspire`
    p_red.send_command("bw forcestart sunspire").await?;
    let (_, red_start_pkts) = p_red
        .recv_until(Duration::from_secs(4), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 66.0).abs() < 2.0).then_some(())
        })
        .await?;
    let (_, _) = p_blue
        .recv_until(Duration::from_secs(4), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 66.0).abs() < 2.0).then_some(())
        })
        .await?;
    assert!(started.load(Ordering::SeqCst));
    // Verify Chinese BedWars sidebar scoreboard objective & playing scores arrived
    let has_bw_sb_objective = red_join_pkts.iter().chain(red_start_pkts.iter()).any(|p| {
        matches!(
            p,
            PlayClientbound::ScoreboardObjective {
                value: Some(val),
                ..
            } if val.contains("起床战争")
        )
    });
    if !has_bw_sb_objective {
        p_red
            .recv_until(Duration::from_secs(2), true, |p| match p {
                PlayClientbound::ScoreboardObjective {
                    value: Some(val), ..
                } if val.contains("起床战争") => Some(()),
                _ => None,
            })
            .await?;
    }
    let has_playing_score = red_start_pkts.iter().any(|p| {
        matches!(
            p,
            PlayClientbound::UpdateScore { score_name, .. }
                if score_name.contains("击杀数") || score_name.contains("红")
        )
    });
    let mut bw_score_pkts: Vec<PlayClientbound> = red_start_pkts.clone();
    if !has_playing_score {
        let (matched, extra_scores) = p_red
            .recv_until(Duration::from_secs(2), true, |p| match p {
                PlayClientbound::UpdateScore { score_name, .. }
                    if score_name.contains("击杀数") || score_name.contains("红") =>
                {
                    Some(p.clone())
                }
                _ => None,
            })
            .await?;
        bw_score_pkts.extend(extra_scores);
        bw_score_pkts.push(matched);
    }
    let has_bw_author_last_line = |pkts: &[PlayClientbound]| {
        pkts.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::UpdateScore {
                    score_name,
                    value: Some(1),
                    ..
                } if score_name == "§7by a05777"
            )
        })
    };
    if !has_bw_author_last_line(&bw_score_pkts) {
        let (matched, extra_author) = p_red
            .recv_until(Duration::from_secs(2), true, |p| match p {
                PlayClientbound::UpdateScore {
                    score_name,
                    value: Some(1),
                    ..
                } if score_name == "§7by a05777" => Some(p.clone()),
                _ => None,
            })
            .await?;
        bw_score_pkts.extend(extra_author);
        bw_score_pkts.push(matched);
    }
    assert!(
        bw_score_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::UpdateScore { score_name, .. } if score_name == "§etest.rustmc.dev"
        )),
        "BedWars sidebar scoreboard must include §etest.rustmc.dev"
    );
    assert!(
        has_bw_author_last_line(&bw_score_pkts),
        "BedWars sidebar scoreboard last line (score=1) must be §7by a05777"
    );

    let red_team = bw_api.player_team(red_uuid).expect("p_red team");
    let blue_team = bw_api.player_team(blue_uuid).expect("p_blue team");
    assert_ne!(red_team, blue_team);

    // Send vanilla 1.8.9 confirming PosLook after island spawn teleport so `pending_teleport`
    // clears cleanly (matching real 1.8.9 clients) before using items with anticheat enabled.
    if let Some(red_snap) = handle.get_player(red_uuid) {
        let loc = red_snap.location;
        p_red
            .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, true)
            .await?;
    }
    let _ = p_red.collect_for(Duration::from_millis(120), true).await?;

    // 2. Give currencies and verify Item Shop (`/bw shop`), Team Upgrades (`/bw upgrades`), & Fireball
    assert!(handle.give_item(red_uuid, ItemStack::new(265, 64, 0))); // Iron
    assert!(handle.give_item(red_uuid, ItemStack::new(266, 16, 0))); // Gold
    assert!(handle.give_item(red_uuid, ItemStack::new(264, 8, 0)));  // Diamond

    p_red.send_command("bw shop").await?;
    let (shop_title, _) = p_red
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::OpenWindow {
                window_id: 1,
                window_title,
                ..
            } => Some(window_title.to_plain_text()),
            _ => None,
        })
        .await?;
    assert!(
        shop_title.contains("物品商店"),
        "unexpected shop GUI title: {shop_title}"
    );
    // Buy Wool (slot 19, 4 Iron) + Chainmail Armor (slot 21, 40 Iron)
    p_red
        .send_click_window(1, 19, 0, 1, 0, Some(ItemStack::new(35, 16, 0)))
        .await?;
    p_red
        .send_click_window(1, 21, 0, 2, 0, Some(ItemStack::new(305, 1, 0)))
        .await?;
    p_red.send_close_window(1).await?;

    p_red.send_command("bw upgrades").await?;
    let (up_title, _) = p_red
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::OpenWindow {
                window_id: 2,
                window_title,
                ..
            } => Some(window_title.to_plain_text()),
            _ => None,
        })
        .await?;
    assert!(
        up_title.contains("团队升级与陷阱"),
        "unexpected upgrades GUI title: {up_title}"
    );
    // Buy Sharpness (slot 10) + It's a Trap (slot 28)
    p_red
        .send_click_window(2, 10, 0, 3, 0, Some(ItemStack::new(267, 1, 0)))
        .await?;
    p_red
        .send_click_window(2, 28, 0, 4, 0, Some(ItemStack::new(131, 1, 0)))
        .await?;
    p_red.send_close_window(2).await?;
    tokio::time::sleep(Duration::from_millis(120)).await;

    let inv_after_shop = handle.get_player_inventory(red_uuid);
    assert!(
        inv_after_shop
            .iter()
            .flatten()
            .any(|it| it.item_id == 35 && it.count >= 16),
        "expected purchased Wool in inventory"
    );

    // Activate a Fireball special item
    assert!(handle.set_player_slot(red_uuid, 44, Some(ItemStack::new(385, 1, 0))));
    p_red.send_held_item_change(8).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p_red.send_use_item(Some(ItemStack::new(385, 1, 0))).await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(special_used.load(Ordering::SeqCst));

    // 3. Reconnect grace test on Blue: Blue disconnects while bed alive, reconnects via `/bw rejoin`
    let snap_before_disc = handle.get_player(blue_uuid).unwrap().location;
    p_blue.disconnect().await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (mut p_blue2, _) =
        login_wait_world_and_packets(addr, ProtocolVersion::V26_4, "BlueFuture").await?;
    p_blue2.send_command("bw rejoin").await?;
    let (_, _) = p_blue2
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 65.0).abs() < 2.0).then_some(())
        })
        .await?;
    assert_eq!(
        handle.player_world(blue_uuid).as_deref(),
        Some("arena_sunspire")
    );
    let _ = snap_before_disc;

    // 4. Red places a wool block in arena (to verify fast O(changes) rollback) & breaks Blue's real bed
    let repo_arena: a05777mc_bedwars_api::ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    let blue_cfg = repo_arena
        .teams
        .iter()
        .find(|t| t.color == blue_team)
        .expect("blue team config");
    let target_bed_foot = blue_cfg.bed_foot.to_block_pos();
    assert_eq!(
        handle.get_block_in("arena_sunspire", target_bed_foot).block_id(),
        26,
        "expected real ID 26 bed block in maps/arenas/sunspire"
    );

    // Pick a nearby buildable air spot (avoiding bed_head at bed_foot.z - 1 and player hitbox)
    let (wool_base, placed_wool_pos) = [
        (target_bed_foot.x + 1, target_bed_foot.y, target_bed_foot.z - 2),
        (target_bed_foot.x - 1, target_bed_foot.y, target_bed_foot.z - 2),
        (target_bed_foot.x + 1, target_bed_foot.y - 1, target_bed_foot.z - 2),
        (target_bed_foot.x - 1, target_bed_foot.y - 1, target_bed_foot.z - 2),
        (target_bed_foot.x + 1, target_bed_foot.y, target_bed_foot.z),
        (target_bed_foot.x - 1, target_bed_foot.y, target_bed_foot.z),
        (target_bed_foot.x, target_bed_foot.y - 1, target_bed_foot.z - 4),
    ]
    .into_iter()
    .map(|(x, y, z)| (BlockPos::new(x, y - 1, z), BlockPos::new(x, y, z)))
    .find(|(base, top)| {
        handle.get_block_in("arena_sunspire", *base) != BlockState::AIR
            && handle.get_block_in("arena_sunspire", *top) == BlockState::AIR
    })
    .expect("expected open buildable air spot near Blue bed");

    // Move Red near Blue's bed and wait out 10-tick teleport exemption
    let near_bed = Location::new(
        f64::from(target_bed_foot.x) + 0.5,
        f64::from(placed_wool_pos.y),
        f64::from(target_bed_foot.z) - 2.5,
        0.0,
        0.0,
        true,
    );
    handle.teleport_player(red_uuid, near_bed)?;
    let (_, _) = p_red
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { z, .. } if (*z - near_bed.z).abs() < 1.0).then_some(())
        })
        .await?;
    // Confirm vanilla 1.8.9 teleport immediately so `pending_teleport` clears regardless of RTT scaling
    p_red
        .send_position_and_look(
            near_bed.x,
            near_bed.y,
            near_bed.z,
            near_bed.yaw,
            near_bed.pitch,
            near_bed.on_ground,
        )
        .await?;
    let _ = p_red.collect_for(Duration::from_millis(120), true).await?;

    // Place a wool block on open spot (to verify fast O(changes) rollback restores it to AIR)
    let inv_now = handle.get_player_inventory(red_uuid);
    let wool_hotbar = inv_now[36..=44]
        .iter()
        .position(|s| s.as_ref().is_some_and(|it| it.item_id == 35))
        .expect("expected purchased wool in Red's hotbar") as i16;
    p_red.send_held_item_change(wool_hotbar).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p_red.place_block_at(wool_base, 1, 35, red_team.wool_meta() as i16).await?;
    p_red.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        handle.get_block_in("arena_sunspire", placed_wool_pos).block_id(),
        35,
        "expected Red wool block at {placed_wool_pos:?} before rollback"
    );

    // Break Blue's bed legitimately (START + 250ms + FINISH -> passes FastBreak & BedFucker cleanly!)
    p_red.send_digging(0, target_bed_foot, 1).await?;
    tokio::time::sleep(Duration::from_millis(260)).await;
    p_red.send_digging(2, target_bed_foot, 1).await?;
    let (_, _) = p_red
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::ChatMessage { message, .. } if message.to_plain_text().contains("床已被摧毁")).then_some(())
        })
        .await?;
    assert!(bed_broken.load(Ordering::SeqCst), "Blue bed break event did not fire");

    // 5. RedLegacy hits BlueFuture near the void edge -> BlueFuture falls below void_y
    //    -> Red gets credited Final Kill -> Red wins -> Stats persisted -> Arena Rollback!
    // Wait for BlueFuture's 1-second rejoin respawn countdown (Spectator -> Survival) to complete
    // so BedWars does not respawn BlueFuture back to team spawn after we teleport them over_void.
    for _ in 0..40 {
        if handle
            .get_player(blue_uuid)
            .is_some_and(|s| s.gamemode == a05777mc_types::GameMode::Survival)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = p_blue2.collect_for(Duration::from_millis(100), true).await?;
    let start_void_y = lh_cfg.void_y + 2.0;
    let over_void = Location::new(
        blue_cfg.spawn.x,
        start_void_y,
        blue_cfg.spawn.z - 25.0,
        0.0,
        0.0,
        false,
    );
    let near_over_void = Location::new(
        over_void.x,
        start_void_y,
        over_void.z + 2.0,
        180.0,
        0.0,
        false,
    );
    let blue_eid = handle
        .get_player(blue_uuid)
        .expect("blue snapshot")
        .entity_id;
    handle.teleport_player(blue_uuid, over_void)?;
    handle.teleport_player(red_uuid, near_over_void)?;
    let (_, _) = p_blue2
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - start_void_y).abs() < 1.0).then_some(())
        })
        .await?;
    let (_, _) = p_red
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { z, .. } if (*z - near_over_void.z).abs() < 1.0).then_some(())
        })
        .await?;
    // Confirm vanilla 1.8.9 teleport immediately so `pending_teleport` clears regardless of RTT scaling
    p_red
        .send_position_and_look(
            near_over_void.x,
            near_over_void.y,
            near_over_void.z,
            near_over_void.yaw,
            near_over_void.pitch,
            near_over_void.on_ground,
        )
        .await?;
    let _ = p_red.collect_for(Duration::from_millis(120), true).await?;
    p_red
        .send_use_entity(blue_eid, UseEntityAction::Attack)
        .await?;
    // Wait for Red's melee combat tag to land before Blue falls into the void so heavy parallel
    // debug runs never race void death ahead of hit processing.
    let (_, _) = p_blue2
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::UpdateHealth { health, .. } if *health < 20.0)
                .then_some(())
        })
        .await?;
    for dy in [-0.15, -0.45, -0.95, -1.65, -2.6] {
        p_blue2
            .send_position(over_void.x, start_void_y + dy, over_void.z, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(55)).await;
    }
    let mut saw_final_kill = false;
    let mut saw_victory = false;
    let (_, _) = p_red
        .recv_until(Duration::from_secs(4), true, |pkt| {
            if let PlayClientbound::ChatMessage { message, .. } = pkt {
                let txt = message.to_plain_text();
                if txt.contains("最终击杀") {
                    saw_final_kill = true;
                }
                if txt.contains("胜利！") {
                    saw_victory = true;
                }
            }
            (saw_final_kill && saw_victory).then_some(())
        })
        .await?;
    assert!(game_ended.load(Ordering::SeqCst));
    assert_eq!(final_kills.load(Ordering::SeqCst), 1);

    // Wait for 5-second Ending -> Restarting rollback (up to 12s under debug load)
    for _ in 0..120 {
        if arena_reset.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(arena_reset.load(Ordering::SeqCst), "Arena failed to reset after victory");

    // Verify pristine rollback restored Blue's 2-block bed (ID 26) AND removed player-placed wool
    assert_eq!(
        handle.get_block_in("arena_sunspire", target_bed_foot).block_id(),
        26
    );
    assert_eq!(
        handle.get_block_in("arena_sunspire", placed_wool_pos),
        BlockState::AIR
    );

    // Verify stats JSON persisted on disk
    let stats_json = std::fs::read_to_string(&cfgs.stats_file)?;
    assert!(stats_json.contains("RedLegacy"));
    let red_stats = bw_api.get_stats(red_uuid).expect("red lifetime stats");
    assert!(red_stats.wins >= 1);
    assert!(red_stats.beds_broken >= 1);
    assert!(red_stats.final_kills >= 1);

    // `/bw stats` live command over TCP (Chinese)
    p_red.send_command("bw stats").await?;
    let (_, _) = p_red
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::ChatMessage { message, .. } if message.to_plain_text().contains("胜场：1")).then_some(())
        })
        .await?;

    p_red.disconnect().await?;
    p_blue2.disconnect().await?;
    server.shutdown();
    Ok(())
}

struct TestAddonPlugin {
    bed_events: Arc<AtomicUsize>,
    cosmetic_calls: Arc<AtomicUsize>,
}

struct TestCosmeticHook(Arc<AtomicUsize>);

impl CosmeticHook for TestCosmeticHook {
    fn on_kill_effect(
        &self,
        _arena_id: &str,
        _killer: Uuid,
        _victim: Uuid,
        _loc: Location,
        _is_final: bool,
        _server: &dyn ServerHandle,
    ) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    fn on_bed_break_effect(
        &self,
        _arena_id: &str,
        _breaker: Uuid,
        _team: TeamColor,
        _loc: Location,
        _server: &dyn ServerHandle,
    ) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    fn on_victory_dance(
        &self,
        _arena_id: &str,
        _winners: &[Uuid],
        _world: &str,
        _server: &dyn ServerHandle,
    ) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct TestTrap(Arc<AtomicUsize>);

impl CustomTrapHandler for TestTrap {
    fn id(&self) -> &str {
        "custom_lightning_trap"
    }

    fn display_name(&self) -> &str {
        "Lightning Trap"
    }

    fn icon(&self) -> ItemStack {
        ItemStack::new(264, 1, 0)
    }

    fn description(&self) -> Vec<String> {
        vec!["Custom addon trap".to_string()]
    }

    fn on_trigger(
        &self,
        _arena_id: &str,
        _owning_team: TeamColor,
        _intruder: Uuid,
        _team_players: &[Uuid],
        _server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl Plugin for TestAddonPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "test-bw-addon".to_string(),
            name: "Test BW Addon".to_string(),
            version: "0.1.0".to_string(),
            authors: vec!["Verifier".to_string()],
            description: "Third-party BedwarsApi extension test plugin".to_string(),
            dependencies: vec![],
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let bw = ctx
            .services
            .get::<Arc<dyn BedwarsApi>>()
            .ok_or_else(|| anyhow::anyhow!("BedwarsApi not found in ServiceRegistry"))?;

        bw.register_shop_item(ShopItemDef {
            id: "addon_golden_carrot".to_string(),
            category_id: "utilities".to_string(),
            display_name: "§6Addon Carrot".to_string(),
            item: ItemStack::new(396, 1, 0),
            currency: Currency::Gold,
            cost: 2,
            slot: Some(33),
            lore: vec!["Custom addon item".to_string()],
            team_colored: false,
            permanent: false,
        });
        bw.register_trap_handler(Arc::new(TestTrap(Arc::clone(&self.cosmetic_calls))));
        bw.register_cosmetic_hook(Arc::new(TestCosmeticHook(Arc::clone(&self.cosmetic_calls))));

        let bed_hits = Arc::clone(&self.bed_events);
        ctx.register_listener::<BedwarsBedBreakEvent, _>(EventPriority::Normal, move |_| {
            bed_hits.fetch_add(1, Ordering::SeqCst);
        });
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bedwars_addon_extensions_and_dynamic_cdylib_e2e() -> anyhow::Result<()> {
    // Part A: Static third-party addon fetching Arc<dyn BedwarsApi> via ServiceRegistry
    let cfgs = prepare_test_configs(1)?;
    let mut srv_cfg = base_server_config(&cfgs.plugins_dir);
    srv_cfg.anticheat.enabled = false;

    let bed_events = Arc::new(AtomicUsize::new(0));
    let cosmetic_calls = Arc::new(AtomicUsize::new(0));
    let addon = TestAddonPlugin {
        bed_events: Arc::clone(&bed_events),
        cosmetic_calls: Arc::clone(&cosmetic_calls),
    };

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(BedwarsPlugin::with_config_root(cfgs.root.clone())))
        .with_plugin(Box::new(LobbyPlugin::with_config_path(cfgs.lobby_toml.clone())))
        .with_plugin(Box::new(addon))
        .build()?
        .start()?;
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");
    assert!(bw_api.arenas().iter().any(|a| a.id == "sunspire"));
    server.shutdown();

    // Part B: Dynamic `.so` loading of `liba05777mc_bedwars.so` AND `liba05777mc_lobby.so`
    let dyn_temp = tempfile::tempdir()?;
    let dyn_plugins_dir = dyn_temp.path().join("plugins");
    std::fs::create_dir_all(&dyn_plugins_dir)?;

    let target_debug = repo_root().join("target/debug");
    let bw_so = target_debug.join("liba05777mc_bedwars.so");
    let lobby_so = target_debug.join("liba05777mc_lobby.so");
    assert!(
        bw_so.is_file(),
        "missing compiled cdylib {} (run `cargo build --lib -p a05777mc-bedwars`)",
        bw_so.display()
    );
    assert!(
        lobby_so.is_file(),
        "missing compiled cdylib {} (run `cargo build --lib -p a05777mc-lobby`)",
        lobby_so.display()
    );

    std::fs::copy(&bw_so, dyn_plugins_dir.join("liba05777mc_bedwars.so"))?;
    std::fs::copy(&lobby_so, dyn_plugins_dir.join("liba05777mc_lobby.so"))?;

    let mut dyn_cfg = base_server_config(&dyn_plugins_dir);
    dyn_cfg.anticheat.enabled = false;
    dyn_cfg.bungeecord.enabled = false;

    let dyn_server = ServerBuilder::new(dyn_cfg)
        .without_disk_persistence()
        .build()?
        .start()?;
    let dyn_addr = dyn_server.local_addr();
    let dyn_handle = dyn_server.server_handle();

    let loaded_ids: Vec<String> = dyn_handle
        .loaded_plugins()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert!(
        loaded_ids.iter().any(|id| id == "a05777mc-bedwars"),
        "liba05777mc_bedwars.so did not load dynamically: {loaded_ids:?}"
    );
    assert!(
        loaded_ids.iter().any(|id| id == "a05777mc-lobby"),
        "liba05777mc_lobby.so did not load dynamically: {loaded_ids:?}"
    );

    // Cross-cdylib ServiceRegistry lookup from host!
    let dyn_bw_api = dyn_server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered across cdylib boundary");
    let arena_raw = std::fs::read_to_string(repo_root().join("config/bedwars/arenas/sunspire.toml"))?
        .replace(
            "world_dir = \"maps/arenas/sunspire\"",
            &format!("world_dir = \"{}\"", repo_root().join("maps/arenas/sunspire").display()),
        );
    let arena_cfg: a05777mc_bedwars_api::ArenaConfig = toml::from_str(&arena_raw)?;
    dyn_bw_api.register_arena(arena_cfg)?;

    let (mut dyn_player, _) =
        login_wait_world_and_packets(dyn_addr, ProtocolVersion::V1_20_4, "DynPlayer").await?;
    assert_eq!(
        dyn_handle.player_world(dyn_player.uuid().unwrap()).as_deref(),
        Some("bw_lobby")
    );

    dyn_player.send_command("bw list").await?;
    let (list_reply, _) = dyn_player
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("sunspire") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(list_reply.contains("sunspire"));
    assert!(list_reply.contains("耀日尖塔"));

    dyn_server
        .permission_manager()
        .grant_permission(dyn_player.uuid().unwrap(), "a05777mc.lobby.admin");
    dyn_player.send_command("npc list").await?;
    let (npc_reply, _) = dyn_player
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("bw_solo") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(npc_reply.contains("bw_solo"));

    dyn_player.disconnect().await?;
    dyn_server.shutdown();
    Ok(())
}
