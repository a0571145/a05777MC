//! Phase 3 comprehensive regression & end-to-end TCP tests covering critical
//! protocol/multiversion, core-server, anticheat, BedWars, Lobby, Addons, KillTitle,
//! and all-6 dynamic `.so` `cdylib` scenarios.

use a05777mc_anticheat::CheckType;
use a05777mc_bedwars::manager::BedwarsManager;
use a05777mc_bedwars::shop::{QUICK_BUY_EDITOR_WINDOW_ID, QUICK_BUY_PALETTE_SLOTS, QUICK_BUY_SLOTS};
use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_bwaddons::{BwAddonsConfig, BwAddonsPlugin};
use a05777mc_integration_tests::{LoginOutcome, MockMcClient};
use a05777mc_killtitle::KillTitlePlugin;
use a05777mc_lobby::{LobbyConfig, LobbyPlugin};
use a05777mc_plugin::{
    AnticheatPunishEvent, AnticheatViolationEvent, Cancellable, EventPriority, InventoryClickEvent,
    PlayerChatEvent, Plugin, PluginContext, PluginMetadata,
};
use a05777mc_protocol::multiversion::{ProtocolVersion, VersionTranslator};
use a05777mc_protocol::{
    ClientStatusAction, EntityActionKind, EntityProperty, MetadataValue, PacketReader,
    PacketWriter, PlayClientbound, TeamMode, UseEntityAction,
};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    offline_uuid, AnticheatCheckConfig, AnticheatConfig, BlockPos, BlockState, ChatComponent,
    Direction, EntityId, GameMode, ItemStack, Location, MultiVersionConfig, ServerConfig,
};
use a05777mc_world::block;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

fn encode_display_nbt(name: &str, lore_line: &str) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&[0x0a, 0x00, 0x00]);
    b.extend_from_slice(&[0x01, 0x00, 11]);
    b.extend_from_slice(b"Unbreakable");
    b.push(1);
    b.extend_from_slice(&[0x0a, 0x00, 7]);
    b.extend_from_slice(b"display");
    let nb = name.as_bytes();
    b.extend_from_slice(&[0x08, 0x00, 4]);
    b.extend_from_slice(b"Name");
    b.extend_from_slice(&(nb.len() as u16).to_be_bytes());
    b.extend_from_slice(nb);
    let lb = lore_line.as_bytes();
    b.extend_from_slice(&[0x09, 0x00, 4]);
    b.extend_from_slice(b"Lore");
    b.push(0x08);
    b.extend_from_slice(&1i32.to_be_bytes());
    b.extend_from_slice(&(lb.len() as u16).to_be_bytes());
    b.extend_from_slice(lb);
    b.push(0x00);
    b.push(0x00);
    b
}

const PACKET_WAIT: Duration = Duration::from_secs(5);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn base_flat_config() -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.network.compression_threshold = 256;
    cfg.world.level_type = "flat".to_string();
    cfg.world.gamemode = GameMode::Survival;
    cfg.world.view_distance = 2;
    cfg.plugins.enabled = false;
    cfg.anticheat.enabled = false;
    cfg
}

fn start_server(cfg: ServerConfig) -> anyhow::Result<RunningServer> {
    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .build()?
        .start()?;
    Ok(server)
}

async fn login_ready(
    addr: std::net::SocketAddr,
    ver: ProtocolVersion,
    name: &str,
) -> anyhow::Result<(MockMcClient, Vec<PlayClientbound>)> {
    let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
    let (_, initial) = client
        .recv_until(Duration::from_secs(8), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    Ok((client, initial))
}

struct SharedBedwars {
    inner: BedwarsPlugin,
    mgr_out: Arc<Mutex<Option<Arc<BedwarsManager>>>>,
}

impl Plugin for SharedBedwars {
    fn metadata(&self) -> PluginMetadata {
        self.inner.metadata()
    }

    fn on_load(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        self.inner.on_load(ctx)
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        self.inner.on_enable(ctx)?;
        *self.mgr_out.lock().unwrap() = self.inner.manager();
        Ok(())
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        self.inner.on_disable(ctx)
    }
}

struct ArenaEnv {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    plugins_dir: PathBuf,
    lobby_toml: PathBuf,
    bwaddons_toml: PathBuf,
    killtitle_json: PathBuf,
}

fn prepare_arena_env(arena_ids: &[&str], countdown_secs: u64) -> anyhow::Result<ArenaEnv> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().to_path_buf();
    let cfg_dir = root.join("config/bedwars/arenas");
    std::fs::create_dir_all(&cfg_dir)?;
    let plugins_dir = root.join("plugins");
    std::fs::create_dir_all(&plugins_dir)?;

    let global_src = std::fs::read_to_string(repo_root().join("config/bedwars/bedwars.toml"))?;
    let mut global_val: toml::Value = toml::from_str(&global_src)?;
    if let Some(tbl) = global_val.as_table_mut() {
        tbl.insert(
            "stats_file".into(),
            toml::Value::String(root.join("stats.json").to_string_lossy().into_owned()),
        );
        tbl.insert(
            "fast_countdown_seconds".into(),
            toml::Value::Integer(countdown_secs as i64),
        );
    }
    std::fs::write(
        root.join("config/bedwars/bedwars.toml"),
        toml::to_string_pretty(&global_val)?,
    )?;

    for id in arena_ids {
        let arena_src = repo_root().join(format!("config/bedwars/arenas/{id}.toml"));
        let raw = std::fs::read_to_string(&arena_src)?;
        let mut val: toml::Value = toml::from_str(&raw)?;
        if let Some(tbl) = val.as_table_mut() {
            if let Some(wd) = tbl.get("world_dir").and_then(|v| v.as_str()).map(str::to_owned) {
                let p = Path::new(&wd);
                if p.is_relative() {
                    tbl.insert(
                        "world_dir".into(),
                        toml::Value::String(repo_root().join(p).to_string_lossy().into_owned()),
                    );
                }
            }
        }
        std::fs::write(cfg_dir.join(format!("{id}.toml")), toml::to_string_pretty(&val)?)?;
    }

    let lobby_toml = root.join("lobby.toml");
    let lobby_cfg = LobbyConfig {
        world_name: "bw_lobby".to_string(),
        ..Default::default()
    };
    std::fs::write(&lobby_toml, toml::to_string_pretty(&lobby_cfg)?)?;

    let bwaddons_toml = root.join("bwaddons.toml");
    std::fs::copy(repo_root().join("config/bwaddons.toml"), &bwaddons_toml)?;

    let killtitle_json = root.join("killtitle_kills.json");

    Ok(ArenaEnv {
        _tmp: tmp,
        root,
        plugins_dir,
        lobby_toml,
        bwaddons_toml,
        killtitle_json,
    })
}

fn bedwars_server_config(plugins_dir: &Path) -> ServerConfig {
    let mut cfg = base_flat_config();
    cfg.world.level_name = "bw_lobby".to_string();
    cfg.world.lobby_world = Some("bw_lobby".to_string());
    cfg.world.gamemode = GameMode::Adventure;
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.to_string_lossy().into_owned();
    cfg.multiversion = MultiVersionConfig {
        enabled: true,
        min_protocol: 47,
        max_protocol: 779,
        allow_future_protocols: false,
        legacy_pvp_1_8: true,
    };
    cfg
}

fn find_plugin_cdylib(crate_lib_stem: &str) -> PathBuf {
    let lib_name = format!(
        "{}{}.{}",
        std::env::consts::DLL_PREFIX,
        crate_lib_stem,
        std::env::consts::DLL_EXTENSION
    );
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors() {
            let candidate = ancestor.join(&lib_name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    let root = repo_root();
    for profile in ["debug", "release"] {
        let candidate = root.join("target").join(profile).join(&lib_name);
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("missing built cdylib {lib_name}; build plugins with cargo build --lib first");
}

// ---------------------------------------------------------------------------
// 1. Protocol & Multiversion regressions
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn protocol_and_multiversion_regressions_e2e() -> anyhow::Result<()> {
    let mut cfg = base_flat_config();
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

    type RecordedClicks = Vec<(Uuid, u8, i16, Option<i16>)>;
    let recorded_clicks: Arc<Mutex<RecordedClicks>> = Arc::new(Mutex::new(Vec::new()));
    let clicks_cb = Arc::clone(&recorded_clicks);
    server.plugin_events().register::<InventoryClickEvent, _>(
        "reg-test",
        EventPriority::Monitor,
        move |ev| {
            clicks_cb.lock().unwrap().push((
                ev.uuid,
                ev.window_id,
                ev.slot,
                ev.clicked_item.as_ref().map(|i| i.item_id),
            ));
        },
    );

    // 1. Boundary eras: 47, 107, 393, 735, 755, 759, 764, 766, 768, 770, 771, 778
    let boundary_eras = [
        (ProtocolVersion::V1_8_9, "Era47"),
        (ProtocolVersion::V1_9, "Era107"),
        (ProtocolVersion::V1_13, "Era393"),
        (ProtocolVersion::V1_16, "Era735"),
        (ProtocolVersion::V1_17, "Era755"),
        (ProtocolVersion::V1_19, "Era759"),
        (ProtocolVersion::V1_20_2, "Era764"),
        (ProtocolVersion::V1_20_6, "Era766"),
        (ProtocolVersion::V1_21_3, "Era768"),
        (ProtocolVersion::V1_21_5, "Era770"),
        (ProtocolVersion::V1_21_6, "Era771"),
        (ProtocolVersion::V26_4, "Era778"),
    ];

    let mut clients: Vec<(ProtocolVersion, MockMcClient, Vec<PlayClientbound>)> = Vec::new();
    for &(ver, name) in &boundary_eras {
        let (client, init_pkts) = login_ready(addr, ver, name).await?;
        clients.push((ver, client, init_pkts));
    }
    assert_eq!(handle.online_players().len(), boundary_eras.len());

    // 2. 1.20.5+ attack_speed attribute ID: 4 on 1.20.5–26.1 (766..=775), 5 on 26.2+ (>= 776)
    //    (26.2 inserted `air_drag_modifier = 0` into `minecraft:attribute`).
    for (ver, expected_attr_id) in [
        (ProtocolVersion::V1_20_6, 4),
        (ProtocolVersion::V1_21_5, 4),
        (ProtocolVersion::V26_4, 5),
    ] {
        let mut tr = VersionTranslator::new(ver);
        let encoded = tr.encode_play_clientbound(&PlayClientbound::EntityProperties {
            entity_id: EntityId(1),
            properties: vec![EntityProperty {
                key: "generic.attack_speed".to_string(),
                value: 1024.0,
                modifiers: Vec::new(),
            }],
        })?;
        assert_eq!(encoded.len(), 1);
        let mut r = PacketReader::new(&encoded[0].1);
        assert_eq!(r.read_varint()?, 1); // entity_id
        assert_eq!(r.read_varint()?, 1); // property count
        assert_eq!(
            r.read_varint()?,
            expected_attr_id,
            "attack_speed attribute ID must be {expected_attr_id} on {ver:?}"
        );
        assert!((r.read_f64()? - 1024.0).abs() < 1e-6);
    }

    for (ver, _client, init_pkts) in &clients {
        if matches!(
            *ver,
            ProtocolVersion::V1_20_6 | ProtocolVersion::V1_21_5 | ProtocolVersion::V26_4
        ) {
            let has_fast_attack_speed = init_pkts.iter().any(|p| match p {
                PlayClientbound::EntityProperties { properties, .. } => properties
                    .iter()
                    .any(|pr| pr.key.ends_with("attack_speed") && pr.value >= 16.0),
                _ => false,
            });
            assert!(
                has_fast_attack_speed,
                "{ver:?} join missing generic.attack_speed >= 16.0"
            );
        }
    }

    // 3. Data Components (1.20.6+) via live SetSlot with custom name/lore/unbreakable NBT
    let sword_nbt = encode_display_nbt("§bRegSword", "§7Sharp I");
    let fancy_sword = ItemStack::new(276, 1, 0).with_nbt(sword_nbt);

    for (ver, client, _) in &mut clients {
        if matches!(
            *ver,
            ProtocolVersion::V1_20_6 | ProtocolVersion::V1_21_5 | ProtocolVersion::V26_4
        ) {
            let uuid = client.uuid().unwrap();
            assert!(handle.set_player_slot(uuid, 36, Some(fancy_sword.clone())));
            let (recv_item, _) = client
                .recv_until(PACKET_WAIT, true, |pkt| match pkt {
                    PlayClientbound::SetSlot {
                        slot: 36,
                        item: Some(it),
                        ..
                    }
                    | PlayClientbound::SetSlot {
                        window_id: -2,
                        slot: 0,
                        item: Some(it),
                    } if it.item_id == 276 => Some(it.clone()),
                    _ => None,
                })
                .await?;
            assert!(
                recv_item.nbt_bytes.as_ref().is_some_and(|b| !b.is_empty()),
                "{ver:?} SetSlot dropped Data Components"
            );
        }
    }

    // 4. 1.21.5+ ClickWindow HashedStack on live server GUI
    for (ver, client, _) in &mut clients {
        if matches!(*ver, ProtocolVersion::V1_21_5 | ProtocolVersion::V26_4) {
            let uuid = client.uuid().unwrap();
            assert!(handle.open_chest_gui(
                uuid,
                10,
                ChatComponent::text("HashedStack Test"),
                1,
                vec![(4, ItemStack::new(264, 1, 0))],
            ));
            client
                .recv_until(PACKET_WAIT, true, |pkt| {
                    matches!(pkt, PlayClientbound::OpenWindow { window_id: 10, .. }).then_some(())
                })
                .await?;
            client
                .send_click_window(10, 4, 0, 1, 0, Some(ItemStack::new(264, 1, 0)))
                .await?;
        }
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    {
        let clicks = recorded_clicks.lock().unwrap();
        for (ver, client, _) in &clients {
            if matches!(*ver, ProtocolVersion::V1_21_5 | ProtocolVersion::V26_4) {
                let uuid = client.uuid().unwrap();
                assert!(
                    clicks
                        .iter()
                        .any(|&(u, wid, slot, id)| u == uuid && wid == 10 && slot == 4 && id == Some(264)),
                    "{ver:?} HashedStack ClickWindow did not deliver expected clicked item on server"
                );
            }
        }
    }

    // 5. SoundEffect, Explosion, EntityEffect, and Particle across legacy, mid, 1.19, 1.20.6, 1.21.5, 26.4
    let first_uuid = clients[0].1.uuid().unwrap();
    let world_name = handle.player_world(first_uuid).unwrap();
    let fx_loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
    handle.play_sound_world(&world_name, "random.orb", fx_loc, 1.0, 1.0);
    handle.spawn_particle(&world_name, 0, fx_loc, (0.0, 0.1, 0.0), 0.01, 2);
    handle.spawn_explosion(&world_name, fx_loc, 1.5, false);

    let fx_check_versions = [
        ProtocolVersion::V1_8_9,
        ProtocolVersion::V1_13,
        ProtocolVersion::V1_19,
        ProtocolVersion::V1_20_6,
        ProtocolVersion::V1_21_5,
        ProtocolVersion::V26_4,
    ];
    for (ver, client, _) in &mut clients {
        if !fx_check_versions.contains(ver) {
            continue;
        }
        let uuid = client.uuid().unwrap();
        handle.add_potion_effect(uuid, 1, 1, 80);

        let mut saw_sound = false;
        let mut saw_particle = false;
        let mut saw_explosion = false;
        let mut saw_effect = false;
        client
            .recv_until(PACKET_WAIT, true, |pkt| {
                match pkt {
                    PlayClientbound::SoundEffect { .. } => saw_sound = true,
                    PlayClientbound::Particle { .. } => saw_particle = true,
                    PlayClientbound::Explosion { .. } => saw_explosion = true,
                    PlayClientbound::EntityEffect { effect_id: 1, .. } => saw_effect = true,
                    _ => {}
                }
                (saw_sound && saw_particle && saw_explosion && saw_effect).then_some(())
            })
            .await?;
    }

    // 6. 1.21.6+ EntityAction (StartSprinting) & PlayerInput sneak (0x20)
    let era771_eid = handle.get_player(clients[10].1.uuid().unwrap()).unwrap().entity_id;
    let era778_eid = handle.get_player(clients[11].1.uuid().unwrap()).unwrap().entity_id;
    let era47_idx = 0;

    // Drain observer packets first
    let _ = clients[era47_idx]
        .1
        .collect_for(Duration::from_millis(50), true)
        .await?;

    // StartSprinting on 771 and 778 must set sprint bit (0x08), NOT sneak bit (0x02)
    clients[10]
        .1
        .send_entity_action(era771_eid, EntityActionKind::StartSprinting, 0)
        .await?;
    clients[era47_idx]
        .1
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::EntityMetadata {
                entity_id,
                metadata,
            } if *entity_id == era771_eid => match metadata.get(0) {
                Some(MetadataValue::Byte(flags)) if (flags & 0x08) != 0 && (flags & 0x02) == 0 => {
                    Some(())
                }
                _ => None,
            },
            _ => None,
        })
        .await?;

    // PlayerInput sneak bit (0x20 via send_unmount while NOT riding) on 778 sets sneak (0x02), 0x00 clears
    clients[11].1.send_unmount().await?;
    clients[era47_idx]
        .1
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::EntityMetadata {
                entity_id,
                metadata,
            } if *entity_id == era778_eid => match metadata.get(0) {
                Some(MetadataValue::Byte(flags)) if (flags & 0x02) != 0 => Some(()),
                _ => None,
            },
            _ => None,
        })
        .await?;

    clients[11].1.send_steer_vehicle(0.0, 0.0, 0).await?;
    clients[era47_idx]
        .1
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::EntityMetadata {
                entity_id,
                metadata,
            } if *entity_id == era778_eid => match metadata.get(0) {
                Some(MetadataValue::Byte(flags)) if (flags & 0x02) == 0 => Some(()),
                _ => None,
            },
            _ => None,
        })
        .await?;

    // 7. 1.8.9 ConfirmTransaction (0x0F), EnchantItem (0x11), UpdateSign (0x12) accepted without kick
    {
        let c189 = &mut clients[era47_idx].1;
        // 0x0F ConfirmTransaction(window_id=0, action=1, accepted=true)
        let mut w_ct = PacketWriter::new();
        w_ct.write_i8(0);
        w_ct.write_i16(1);
        w_ct.write_bool(true);
        c189.send_raw_play(0x0F, &w_ct.into_inner()).await?;

        // 0x11 EnchantItem(window_id=0, enchantment=0)
        let mut w_enc = PacketWriter::new();
        w_enc.write_i8(0);
        w_enc.write_i8(0);
        c189.send_raw_play(0x11, &w_enc.into_inner()).await?;

        // 0x12 UpdateSign(pos, 4 JSON strings)
        let mut w_sign = PacketWriter::new();
        w_sign.write_position(BlockPos::new(0, 64, 0));
        for line in ["\"a\"", "\"b\"", "\"c\"", "\"d\""] {
            w_sign.write_string(line);
        }
        c189.send_raw_play(0x12, &w_sign.into_inner()).await?;

        c189.send_chat("after_189_legacy_pkts").await?;
        c189.recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("after_189_legacy_pkts") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    }

    for (_, c, _) in clients {
        let _ = c.disconnect().await;
    }
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. Core server regressions (S-01, S-02, S-03, S-04, S-05, S-07)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn core_server_security_and_lifecycle_regressions_e2e() -> anyhow::Result<()> {
    let mut cfg = base_flat_config();
    cfg.anticheat.enabled = true;
    let server = start_server(cfg)?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let world = server.world();

    // Cancel GUI click on window_id = 12 to test S-04 WindowItems + cursor SetSlot(-1,-1,None) resync
    server.plugin_events().register::<InventoryClickEvent, _>(
        "cancel-gui",
        EventPriority::Normal,
        |ev| {
            if ev.window_id == 12 {
                ev.set_cancelled(true);
            }
        },
    );

    // S-05: Invalid usernames rejected at LoginStart
    for bad_name in ["", "bad name", "seventeen_chars_1", "bad/name"] {
        let outcome = MockMcClient::login_direct_version(
            addr,
            ProtocolVersion::V1_8_9,
            bad_name,
            "127.0.0.1",
            addr.port(),
        )
        .await?;
        assert!(
            matches!(outcome, LoginOutcome::Disconnected(_)),
            "expected Disconnect for invalid username '{bad_name}'"
        );
    }

    // S-01: Concurrent duplicate login race safety (8 simultaneous logins for same username)
    let mut race_handles = Vec::new();
    for _ in 0..8 {
        let port = addr.port();
        race_handles.push(tokio::spawn(async move {
            MockMcClient::login_direct_version(
                addr,
                ProtocolVersion::V1_8_9,
                "RaceUser",
                "127.0.0.1",
                port,
            )
            .await
        }));
    }
    let mut survivors = Vec::new();
    for h in race_handles {
        let res = h.await??;
        if let LoginOutcome::Success { client, .. } = res {
            survivors.push(*client);
        }
    }
    assert_eq!(
        survivors.len(),
        1,
        "expected exactly 1 duplicate-login winner, got {}",
        survivors.len()
    );
    survivors[0]
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    assert_eq!(handle.online_players().len(), 1);
    for s in survivors {
        s.disconnect().await?;
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(handle.online_players().len(), 0);

    // Connect test player
    let (mut client, _) = login_ready(addr, ProtocolVersion::V1_8_9, "CoreUser").await?;
    let uuid = client.uuid().unwrap();

    // S-03: Spoofed held_item rejected when hand is empty OR holding non-block item (265)
    let target = BlockPos::new(2, 4, 2);
    assert_eq!(world.get_block(target), BlockState::AIR);
    handle.clear_inventory(uuid);
    client
        .place_block_at(
            BlockPos::new(2, 3, 2),
            Direction::Up.to_u8() as i8,
            block::STONE as i16,
            0,
        )
        .await?;
    client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } if *location == target && *block_state == BlockState::AIR => Some(()),
            _ => None,
        })
        .await?;
    assert_eq!(world.get_block(target), BlockState::AIR);

    // Non-block item (Iron Ingot 265) claiming STONE -> block stays AIR and 0 Scaffold false positives
    assert!(handle.set_player_slot(uuid, 36, Some(ItemStack::new(265, 1, 0))));
    client.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    client
        .place_block_at(
            BlockPos::new(2, 3, 2),
            Direction::Up.to_u8() as i8,
            block::STONE as i16,
            0,
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(world.get_block(target), BlockState::AIR);
    assert!(
        !server
            .anticheat()
            .get_violations(uuid)
            .contains_key(&CheckType::Scaffold),
        "holding non-block item should not trigger Scaffold"
    );

    // S-02: Living player PerformRespawn rejected (stays at moved position with full health)
    client.send_position(2.5, 4.0, 2.5, true).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let loc_before = handle.get_player(uuid).unwrap().location;
    assert!((loc_before.x - 2.5).abs() < 0.1);
    client
        .send_client_status(ClientStatusAction::PerformRespawn)
        .await?;
    let respawn_pkts = client.collect_for(Duration::from_millis(120), true).await?;
    assert!(
        !respawn_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::Respawn { .. })),
        "living player should not receive Respawn on PerformRespawn"
    );
    let loc_after = handle.get_player(uuid).unwrap().location;
    assert!((loc_after.x - 2.5).abs() < 0.1);
    assert_eq!(handle.get_player(uuid).unwrap().health, 20.0);

    // S-04: Cancelled GUI ClickWindow sends WindowItems + cursor SetSlot(-1, -1, None) resync
    assert!(handle.open_chest_gui(
        uuid,
        12,
        ChatComponent::text("Cancelled GUI"),
        1,
        vec![(3, ItemStack::new(264, 1, 0))],
    ));
    client
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::OpenWindow { window_id: 12, .. }).then_some(())
        })
        .await?;
    client
        .send_click_window(12, 3, 0, 1, 0, Some(ItemStack::new(264, 1, 0)))
        .await?;
    let mut saw_win_resync = false;
    let mut saw_cursor_clear = false;
    client
        .recv_until(PACKET_WAIT, true, |pkt| {
            match pkt {
                PlayClientbound::WindowItems { window_id: 12, .. } => saw_win_resync = true,
                PlayClientbound::SetSlot {
                    window_id: -1,
                    slot: -1,
                    item: None,
                } => saw_cursor_clear = true,
                _ => {}
            }
            (saw_win_resync && saw_cursor_clear).then_some(())
        })
        .await?;

    // S-07: NaN movement rejected safely without poisoning player location
    client.send_position(f64::NAN, 4.0, 0.5, true).await?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    if let Some(snap) = handle.get_player(uuid) {
        assert!(
            snap.location.x.is_finite()
                && snap.location.y.is_finite()
                && snap.location.z.is_finite(),
            "NaN movement poisoned player location: {:?}",
            snap.location
        );
    }

    let _ = client.disconnect().await;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. Anticheat regressions (AC-01, AC-03, AC-06, AC-17, AC-20)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn anticheat_regressions_e2e() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let cfg_path = tmp.path().join("server.toml");

    let mut cfg = base_flat_config();
    cfg.anticheat = AnticheatConfig::default();
    cfg.anticheat.enabled = true;
    cfg.anticheat.auto_kick_enabled = false; // AC-17
    cfg.anticheat.checks.insert(
        "fly".to_string(),
        AnticheatCheckConfig::new(true, 4.0, 2.0, "kick"),
    );
    cfg.anticheat.checks.insert(
        "badpackets".to_string(),
        AnticheatCheckConfig::new(true, 5.0, 2.0, "cancel"),
    );
    cfg.anticheat.checks.insert(
        "speed".to_string(),
        AnticheatCheckConfig::new(true, 40.0, 1.0, "setback"),
    );
    cfg.anticheat.checks.insert(
        "bedfucker".to_string(),
        // START+FINISH on a single encased bed now charges VL once (2.5) with a 0-VL Cancel on FINISH.
        AnticheatCheckConfig::new(true, 20.0, 2.0, "cancel"),
    );
    std::fs::write(&cfg_path, toml::to_string_pretty(&cfg)?)?;

    let server = ServerBuilder::new(cfg.clone())
        .with_config_path(&cfg_path)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let world = server.world();

    let punish_fired = Arc::new(AtomicUsize::new(0));
    let pf_cb = Arc::clone(&punish_fired);
    server.plugin_events().register::<AnticheatPunishEvent, _>(
        "ac-reg",
        EventPriority::Monitor,
        move |_| {
            pf_cb.fetch_add(1, Ordering::SeqCst);
        },
    );

    let vio_log: Arc<Mutex<Vec<(Uuid, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let vl_cb = Arc::clone(&vio_log);
    server
        .plugin_events()
        .register::<AnticheatViolationEvent, _>("ac-reg", EventPriority::Monitor, move |ev| {
            vl_cb.lock().unwrap().push((ev.uuid, ev.check_name.clone()));
        });

    // AC-01: 1.9+ offhand swap (status=6) does NOT flag BadPackets; invalid status 9 DOES flag
    let (mut c19, _) = login_ready(addr, ProtocolVersion::V1_9, "Offhand19").await?;
    let c19_uuid = c19.uuid().unwrap();
    for _ in 0..15 {
        c19.send_digging(6, BlockPos::new(0, 64, 0), 0).await?;
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !server
            .anticheat()
            .get_violations(c19_uuid)
            .contains_key(&CheckType::BadPackets),
        "1.9 offhand swap status=6 must not trigger BadPackets"
    );
    c19.send_digging(9, BlockPos::new(0, 64, 0), 0).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        server
            .anticheat()
            .get_violations(c19_uuid)
            .get(&CheckType::BadPackets)
            .copied()
            .unwrap_or(0.0)
            > 0.0,
        "invalid digging status=9 should trigger BadPackets"
    );
    c19.disconnect().await?;

    // AC-03: Independent Speed + Jump Boost potion tracking & expiry
    let (mut pot_client, _) = login_ready(addr, ProtocolVersion::V1_8_9, "PotionUser").await?;
    let pot_uuid = pot_client.uuid().unwrap();
    handle.add_potion_effect(pot_uuid, 1, 1, 80); // Speed II for 80 ticks (4s)
    handle.add_potion_effect(pot_uuid, 8, 1, 12); // Jump II for 12 ticks (0.6s)
    tokio::time::sleep(Duration::from_millis(750)).await; // Jump expires; Speed remains active!

    // Sprint East (+X, yaw=-90°) at Speed II pace (exact vanilla acceleration up to ~0.388 b/t) -> 0 Speed VL while Speed still active
    let mut px = 0.5_f64;
    let mut pvx = 0.0_f64;
    for _ in 1..=6 {
        pvx += 0.13 * 1.4 * 0.98;
        px += pvx;
        pot_client
            .send_position_and_look(px, 4.0, 0.5, -90.0, 0.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(55)).await;
        pvx *= 0.546;
    }
    assert_eq!(
        server
            .anticheat()
            .get_violations(pot_uuid)
            .get(&CheckType::Speed)
            .copied()
            .unwrap_or(0.0),
        0.0,
        "active Speed II should remain exempt after Jump II expired"
    );

    // Now re-grant Jump Boost III (80t) & remove ONLY Speed -> Jump stays exempt, Speed flags!
    handle.add_potion_effect(pot_uuid, 8, 2, 80);
    handle.remove_potion_effect(pot_uuid, 1);
    tokio::time::sleep(Duration::from_millis(60)).await;
    let cur = handle.get_player(pot_uuid).unwrap().location;
    pot_client
        .send_position(cur.x, cur.y + 0.72, cur.z, false)
        .await?;
    tokio::time::sleep(Duration::from_millis(55)).await;
    assert_eq!(
        server
            .anticheat()
            .get_violations(pot_uuid)
            .get(&CheckType::Fly)
            .copied()
            .unwrap_or(0.0),
        0.0,
        "active Jump Boost III should keep upward jump exempt after removing Speed"
    );
    // Wait past the Speed-removal RTT tail (8 ticks / 400ms default without ping sample)
    // and sprint too fast now that Speed was removed.
    tokio::time::sleep(Duration::from_millis(450)).await;
    let mut sx = cur.x;
    for _ in 0..8 {
        sx += 0.48;
        pot_client
            .send_position(sx, cur.y, cur.z, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(55)).await;
    }
    assert!(
        server
            .anticheat()
            .get_violations(pot_uuid)
            .get(&CheckType::Speed)
            .copied()
            .unwrap_or(0.0)
            > 0.0,
        "removing Speed potion should restore Speed check immediately"
    );
    pot_client.disconnect().await?;

    // AC-17 + AC-20: Moderator alerts + /deop revoking alerts + auto_kick_enabled=false setback without kick
    let (mut mod_client, _) = login_ready(addr, ProtocolVersion::V1_8_9, "ModUser").await?;
    let mod_uuid = mod_client.uuid().unwrap();
    server.permission_manager().add_op(mod_uuid);
    mod_client.send_command("ac alerts").await?;
    mod_client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("反作弊实时告警") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    let (mut fly_client, _) = login_ready(addr, ProtocolVersion::V1_8_9, "FlyUser").await?;
    let fly_uuid = fly_client.uuid().unwrap();
    // Wait past the 5-tick (250ms) initial join exemption window before sending fly packets.
    tokio::time::sleep(Duration::from_millis(320)).await;
    for i in 1..=5 {
        fly_client
            .send_position(0.5, 4.0 + (i as f64) * 1.5, 0.5, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(55)).await;
    }
    // FlyUser must get set back but MUST NOT be kicked when auto_kick_enabled = false
    fly_client
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if *y <= 4.5)
                .then_some(())
        })
        .await?;
    assert!(handle.get_player(fly_uuid).is_some());
    assert_eq!(punish_fired.load(Ordering::SeqCst), 0);
    mod_client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("FlyUser") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    // AC-20: /deop revokes AC alerts so ModUser stops seeing subsequent violations
    let _ = mod_client.collect_for(Duration::from_millis(120), true).await?;
    mod_client.send_command("deop ModUser").await?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let _ = mod_client.collect_for(Duration::from_millis(50), true).await?;
    // Wait past the 16-tick (800ms) 1.8.9 unconfirmed-setback grace window before re-flying.
    let _ = fly_client.collect_for(Duration::from_millis(800), true).await?;
    let before_count = vio_log.lock().unwrap().len();
    for i in 1..=6 {
        fly_client
            .send_position(0.5, 4.0 + (i as f64) * 1.5, 0.5, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(55)).await;
    }
    assert!(vio_log.lock().unwrap().len() > before_count);
    let mod_pkts = mod_client.collect_for(Duration::from_millis(150), true).await?;
    assert!(
        !mod_pkts.iter().any(|p| match p {
            PlayClientbound::ChatMessage { message, .. } => {
                message.to_plain_text().contains("[反作弊]") && message.to_plain_text().contains("FlyUser")
            }
            _ => false,
        }),
        "deopped player should no longer receive AC alert broadcasts"
    );

    // AC-20: /ac reload error reporting on invalid TOML + live update on valid TOML
    server.permission_manager().add_op(mod_uuid);
    std::fs::write(&cfg_path, "this = [invalid toml syntax\n")?;
    mod_client.send_command("ac reload").await?;
    let (err_reply, _) = mod_client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("失败") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(err_reply.contains("失败"));

    let mut updated_cfg = cfg.clone();
    updated_cfg.anticheat.checks.insert(
        "fly".to_string(),
        AnticheatCheckConfig::new(true, 99.0, 2.0, "setback"),
    );
    std::fs::write(&cfg_path, toml::to_string_pretty(&updated_cfg)?)?;
    mod_client.send_command("ac reload").await?;
    mod_client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("重新加载反作弊配置") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!((server.anticheat().config().check_config("fly").max_vl - 99.0).abs() < 1e-6);

    // AC-06: BedFucker through GLASS (20) & STAINED_GLASS (95)
    let glass_bed_pos = BlockPos::new(10, 4, 10);
    world.set_block(glass_bed_pos, BlockState::new(block::BED, 0));
    for (dx, dy, dz) in [
        (1, 0, 0),
        (-1, 0, 0),
        (0, 1, 0),
        (0, 0, 1),
        (0, 0, -1),
    ] {
        let block_id = if dx == 0 { block::GLASS } else { block::STAINED_GLASS };
        world.set_block(
            BlockPos::new(glass_bed_pos.x + dx, glass_bed_pos.y + dy, glass_bed_pos.z + dz),
            BlockState::new(block_id, 0),
        );
    }
    handle.teleport_player(fly_uuid, Location::new(10.5, 4.0, 7.5, 0.0, 0.0, true))?;
    fly_client
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { z, .. } if (*z - 7.5).abs() < 0.5)
                .then_some(())
        })
        .await?;
    // Confirm the teleport with a position echo (like a real 1.8.9 client) so `pending_teleport`
    // clears deterministically instead of racing 10 server ticks under parallel load.
    fly_client.send_position(10.5, 4.0, 7.5, true).await?;
    tokio::time::sleep(Duration::from_millis(600)).await;
    fly_client.send_digging(0, glass_bed_pos, 1).await?;
    fly_client.send_digging(2, glass_bed_pos, 1).await?;
    fly_client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } if *location == glass_bed_pos && block_state.block_id() == block::BED => Some(()),
            _ => None,
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        world.get_block(glass_bed_pos).block_id(),
        block::BED,
        "encased bed must remain intact after cancelled START+FINISH"
    );
    assert!(
        server
            .anticheat()
            .get_violations(fly_uuid)
            .get(&CheckType::BedFucker)
            .copied()
            .unwrap_or(0.0)
            > 0.0,
        "BedFucker must flag breaking bed encased in glass"
    );

    fly_client.disconnect().await?;
    mod_client.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// 4. BedWars regressions (BW-02, BW-04, BW-08, BW-11, BW-12/LB-02)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bedwars_offline_rejoin_invis_chat_spectator_and_quickbuy_e2e() -> anyhow::Result<()> {
    let env = prepare_arena_env(&["sunspire"], 1)?;
    let cfg = bedwars_server_config(&env.plugins_dir);

    let mgr_holder: Arc<Mutex<Option<Arc<BedwarsManager>>>> = Arc::new(Mutex::new(None));
    let bw = SharedBedwars {
        inner: BedwarsPlugin::with_config_root(&env.root),
        mgr_out: Arc::clone(&mgr_holder),
    };
    let lobby = LobbyPlugin::with_config_path(env.lobby_toml.clone());

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(bw))
        .with_plugin(Box::new(lobby))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi");
    let bw_mgr = mgr_holder
        .lock()
        .unwrap()
        .clone()
        .expect("BedwarsManager");

    // LB-02 + BW-12: Functional Quick Buy Editor step 1 + step 2 inside bw_lobby
    let (mut qb_user, _) = login_ready(addr, ProtocolVersion::V1_8_9, "QbUser").await?;
    qb_user.send_command("bw quickbuy").await?;
    qb_user
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::WindowItems { window_id, .. } if *window_id == QUICK_BUY_EDITOR_WINDOW_ID)
                .then_some(())
        })
        .await?;
    // Step 1: click palette slot -> updates editor without LobbyPlugin cancelling it
    qb_user
        .send_click_window(
            QUICK_BUY_EDITOR_WINDOW_ID,
            QUICK_BUY_PALETTE_SLOTS[5] as i16,
            0,
            1,
            0,
            None,
        )
        .await?;
    let (selected_item_id, _) = qb_user
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::WindowItems { window_id, slots }
                if *window_id == QUICK_BUY_EDITOR_WINDOW_ID =>
            {
                slots
                    .get(4)
                    .and_then(|s| s.as_ref().map(|i| i.item_id))
            }
            _ => None,
        })
        .await?;
    // Step 2: assign to Quick Buy grid slot 19 -> slot 19 updates to selected item
    qb_user
        .send_click_window(
            QUICK_BUY_EDITOR_WINDOW_ID,
            QUICK_BUY_SLOTS[0] as i16,
            0,
            2,
            0,
            None,
        )
        .await?;
    qb_user
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::WindowItems { window_id, slots }
                if *window_id == QUICK_BUY_EDITOR_WINDOW_ID =>
            {
                slots
                    .get(QUICK_BUY_SLOTS[0])
                    .and_then(|s| s.as_ref())
                    .filter(|it| it.item_id == selected_item_id)
                    .map(|_| ())
            }
            _ => None,
        })
        .await?;
    qb_user.send_close_window(QUICK_BUY_EDITOR_WINDOW_ID).await?;
    qb_user.disconnect().await?;

    // Start 3-player BedWars match on sunspire + 1 spectator
    let red_uuid = offline_uuid("BwRed");
    server.permission_manager().add_op(red_uuid);
    server
        .permission_manager()
        .grant_permission(red_uuid, "a05777mc.bedwars.admin");

    let (mut p_red, _) = login_ready(addr, ProtocolVersion::V1_8_9, "BwRed").await?;
    let (mut p_blue, _) = login_ready(addr, ProtocolVersion::V1_8_9, "BwBlue").await?;
    let (mut p_yellow, _) = login_ready(addr, ProtocolVersion::V1_8_9, "BwYellow").await?;
    let (mut p_spec, _) = login_ready(addr, ProtocolVersion::V1_8_9, "BwSpec").await?;

    let blue_uuid = p_blue.uuid().unwrap();
    let yellow_uuid = p_yellow.uuid().unwrap();
    let spec_uuid = p_spec.uuid().unwrap();

    let arena_cfg: a05777mc_bedwars_api::ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    let lh_wl_y = arena_cfg.waiting_lobby.y;

    for p in [&mut p_red, &mut p_blue, &mut p_yellow] {
        p.send_command("bw join sunspire").await?;
        p.recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - lh_wl_y).abs() < 2.0)
                .then_some(())
        })
        .await?;
    }
    p_red.send_command("bw forcestart sunspire").await?;
    for p in [&mut p_red, &mut p_blue, &mut p_yellow] {
        p.recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 66.0).abs() < 2.5)
                .then_some(())
        })
        .await?;
    }

    let blue_team = bw_api.player_team(blue_uuid).expect("blue team");
    let blue_bed = arena_cfg
        .teams
        .iter()
        .find(|t| t.color == blue_team)
        .expect("blue cfg")
        .bed_foot
        .to_block_pos();

    // BW-08: Spectator combat & shop blocked
    bw_api.spectate_arena(spec_uuid, "sunspire")?;
    p_spec
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    assert!(bw_api.is_player_spectator(spec_uuid));

    let _ = p_spec.collect_for(Duration::from_millis(60), true).await?;
    p_spec.send_command("bw shop").await?;
    let spec_shop = p_spec.collect_for(Duration::from_millis(120), true).await?;
    assert!(
        !spec_shop
            .iter()
            .any(|p| matches!(p, PlayClientbound::OpenWindow { .. })),
        "spectator must not open BedWars shop GUI"
    );

    let yellow_eid = handle.get_player(yellow_uuid).unwrap().entity_id;
    let yellow_loc = handle.get_player(yellow_uuid).unwrap().location;
    handle.teleport_player(spec_uuid, yellow_loc)?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    p_spec
        .send_use_entity(yellow_eid, UseEntityAction::Attack)
        .await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        handle.get_player(yellow_uuid).unwrap().health,
        20.0,
        "spectator attack must deal 0 damage"
    );

    // BW-11: Team chat isolated from enemy Yellow; /bw shout reaches both
    let _ = p_yellow.collect_for(Duration::from_millis(60), true).await?;
    p_red.send_chat("team_only_secret_msg").await?;
    p_red
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("team_only_secret_msg") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    let yellow_pkts = p_yellow.collect_for(Duration::from_millis(150), true).await?;
    assert!(
        !yellow_pkts.iter().any(|p| match p {
            PlayClientbound::ChatMessage { message, .. } => {
                message.to_plain_text().contains("team_only_secret_msg")
            }
            _ => false,
        }),
        "enemy Yellow received Red's team chat"
    );
    p_red.send_command("bw shout global_shout_ping").await?;
    p_yellow
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("global_shout_ping") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    // BW-02: Offline bed-broken rejoin denied
    p_blue.disconnect().await?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    handle.teleport_player(
        red_uuid,
        Location::new(
            f64::from(blue_bed.x) + 0.5,
            f64::from(blue_bed.y),
            f64::from(blue_bed.z) - 2.0,
            0.0,
            0.0,
            true,
        ),
    )?;
    p_red
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    p_red.send_digging(0, blue_bed, 1).await?;
    p_red.send_digging(2, blue_bed, 1).await?;
    p_red
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("床已被摧毁") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    let (mut p_blue2, _) = login_ready(addr, ProtocolVersion::V1_8_9, "BwBlue").await?;
    p_blue2.send_command("bw rejoin").await?;
    p_blue2
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("床已被摧毁")
                    || message.to_plain_text().contains("未找到可重连的对局") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert_eq!(handle.player_world(blue_uuid).as_deref(), Some("bw_lobby"));

    // BW-04: Invisibility potion activates EntityEffect(14) + invisible=true and clears on 600-tick expiry
    assert!(handle.set_player_slot(red_uuid, 44, Some(ItemStack::new(373, 1, 8238))));
    p_red.send_held_item_change(8).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p_red
        .send_use_item(Some(ItemStack::new(373, 1, 8238)))
        .await?;
    p_red
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::EntityEffect { effect_id: 14, .. }).then_some(())
        })
        .await?;
    assert!(handle.get_player(red_uuid).unwrap().invisible);

    for _ in 0..601 {
        bw_mgr.tick();
    }
    p_red
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::RemoveEntityEffect { effect_id: 14, .. })
                .then_some(())
        })
        .await?;
    assert!(!handle.get_player(red_uuid).unwrap().invisible);

    let _ = p_red.disconnect().await;
    let _ = p_blue2.disconnect().await;
    let _ = p_yellow.disconnect().await;
    let _ = p_spec.disconnect().await;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// 5. Addons & KillTitle exact regressions (BA-02, BA-03, KT-01, KT-03)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bwaddons_and_killtitle_exact_regressions_e2e() -> anyhow::Result<()> {
    let env = prepare_arena_env(&["rush_sunspire"], 1)?;
    let cfg = bedwars_server_config(&env.plugins_dir);

    let addons_cfg = BwAddonsConfig::load_or_default(&env.bwaddons_toml)?;
    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(BedwarsPlugin::with_config_root(&env.root)))
        .with_plugin(Box::new(LobbyPlugin::with_config_path(
            env.lobby_toml.clone(),
        )))
        .with_plugin(Box::new(BwAddonsPlugin::with_config(addons_cfg)))
        .with_plugin(Box::new(KillTitlePlugin::with_data_path(
            &env.killtitle_json,
        )))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi");

    // Cancel messages containing "kt_blocked_msg" before KillTitle's Normal listener (KT-03)
    server.plugin_events().register::<PlayerChatEvent, _>(
        "kt-cancel-test",
        EventPriority::High,
        |ev| {
            if ev.message.contains("kt_blocked_msg") {
                ev.set_cancelled(true);
            }
        },
    );

    // 1. KT-03: Cancelled chat does not get KillTitle "[新兵]" broadcast; allowed chat does
    let (mut p1, _) = login_ready(addr, ProtocolVersion::V1_8_9, "AddonUser1").await?;
    let (mut p2, _) = login_ready(addr, ProtocolVersion::V1_8_9, "AddonUser2").await?;
    let (mut p3, _) = login_ready(addr, ProtocolVersion::V1_8_9, "AddonUser3").await?;
    let p1_uuid = p1.uuid().unwrap();
    let p2_uuid = p2.uuid().unwrap();
    server.permission_manager().add_op(p1_uuid);
    server
        .permission_manager()
        .grant_permission(p1_uuid, "a05777mc.bedwars.admin");

    let _ = p2.collect_for(Duration::from_millis(60), true).await?;
    p1.send_chat("kt_blocked_msg").await?;
    let blocked_pkts = p2.collect_for(Duration::from_millis(120), true).await?;
    assert!(
        !blocked_pkts.iter().any(|p| match p {
            PlayClientbound::ChatMessage { message, .. } => {
                message.to_plain_text().contains("kt_blocked_msg")
            }
            _ => false,
        }),
        "KT-03 failed: cancelled chat still broadcast by KillTitle"
    );
    p1.send_chat("kt_allowed_msg").await?;
    p2.recv_until(PACKET_WAIT, true, |pkt| match pkt {
        PlayClientbound::ChatMessage { message, .. }
            if message.to_plain_text().contains("[新兵]")
                && message.to_plain_text().contains("kt_allowed_msg") =>
        {
            Some(())
        }
        _ => None,
    })
    .await?;

    // 2. BA-02 + BA-03 + KT-01 on rush_sunspire (p1 vs p2)
    let rush_cfg: a05777mc_bedwars_api::ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/rush_sunspire.toml"),
    )?)?;
    let rush_wl_y = rush_cfg.waiting_lobby.y;
    for p in [&mut p1, &mut p2] {
        p.send_command("bw join rush_sunspire").await?;
        p.recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - rush_wl_y).abs() < 2.0)
                .then_some(())
        })
        .await?;
    }
    let _ = p2.collect_for(Duration::from_millis(50), true).await?;
    p1.send_command("bw forcestart rush_sunspire").await?;
    for p in [&mut p1, &mut p2] {
        p.recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 66.0).abs() < 2.5)
                .then_some(())
        })
        .await?;
    }

    // KT-01: While Playing, KillTitle must NOT send kt_* team packets overwriting BedWars teams
    p3.send_command("killtitle check").await.ok();
    let mid_match_p2 = p2.collect_for(Duration::from_millis(150), true).await?;
    assert!(
        !mid_match_p2.iter().any(|p| match p {
            PlayClientbound::Teams {
                team_name,
                mode: TeamMode::Create { players, .. } | TeamMode::AddPlayers(players),
            } => {
                team_name.starts_with("kt_")
                    && players.iter().any(|n| n == "AddonUser1" || n == "AddonUser2")
            }
            _ => false,
        }),
        "KT-01 failed: KillTitle sent kt_* team update to active BedWars match viewer"
    );

    // BA-02: Fast Bridge consumes matching wool from inventory (10 -> 4) & blocks Obsidian (49)
    let p1_team = bw_api.player_team(p1_uuid).expect("p1 team");
    let p2_team = bw_api.player_team(p2_uuid).expect("p2 team");
    let rush_world = "arena_rush_sunspire";

    handle.clear_inventory(p1_uuid);
    assert!(handle.set_player_slot(
        p1_uuid,
        36,
        Some(ItemStack::new(35, 10, i16::from(p1_team.wool_meta()))),
    ));
    assert!(handle.set_player_slot(p1_uuid, 37, Some(ItemStack::new(block::OBSIDIAN as i16, 8, 0))));
    p1.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p1.send_animation().await?;
    p1.recv_until(PACKET_WAIT, true, |pkt| match pkt {
        PlayClientbound::ChatMessage { message, .. } if message.to_plain_text().contains("已开启") => {
            Some(())
        }
        _ => None,
    })
    .await?;

    let runway_y = (rush_cfg.bounds_max.y - 6).min(88);
    let stand = BlockPos::new(50, runway_y, 48);
    let anchor_wool = BlockPos::new(50, runway_y, 50);
    handle.set_block_in(rush_world, stand, BlockState::new(1, 0));
    handle.set_block_in(rush_world, anchor_wool, BlockState::new(1, 0));
    for dx in 1..=6 {
        handle.set_block_in(rush_world, BlockPos::new(50 + dx, runway_y, 50), BlockState::AIR);
    }
    let stand_y = (runway_y + 1) as f64;
    handle.teleport_player(p1_uuid, Location::new(50.5, stand_y, 48.5, 0.0, 0.0, true))?;
    p1.recv_until(PACKET_WAIT, true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - stand_y).abs() < 0.5)
            .then_some(())
    })
    .await?;

    p1.place_block_at(anchor_wool, 5, 35, i16::from(p1_team.wool_meta()))
        .await?;
    tokio::time::sleep(Duration::from_millis(750)).await;
    for dx in 1..=6 {
        assert_eq!(
            handle
                .get_block_in(rush_world, BlockPos::new(50 + dx, runway_y, 50))
                .block_id(),
            35
        );
    }
    let remaining_wool = handle
        .get_player_slot(p1_uuid, 36)
        .map(|s| s.count)
        .unwrap_or(0);
    assert_eq!(
        remaining_wool, 4,
        "BA-02 expected 10 - 6 = 4 wool remaining after Fast Bridge, got {remaining_wool}"
    );

    // Try placing Obsidian with Fast Bridge ON:
    // First from `z = 48.5` (> 8 blocks away from anchor_obs at z = 56) -> MUST be rejected by hard reach!
    let anchor_obs = BlockPos::new(50, runway_y, 56);
    handle.set_block_in(rush_world, anchor_obs, BlockState::new(1, 0));
    for dx in 1..=6 {
        handle.set_block_in(rush_world, BlockPos::new(50 + dx, runway_y, 56), BlockState::AIR);
    }
    p1.send_held_item_change(1).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    p1.place_block_at(anchor_obs, 5, block::OBSIDIAN as i16, 0)
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        handle.get_block_in(rush_world, BlockPos::new(51, runway_y, 56)),
        BlockState::AIR,
        "BA-02 hard reach check: placing Obsidian from >8 blocks away must be rejected"
    );
    assert_eq!(
        handle.get_player_slot(p1_uuid, 37).map(|s| s.count).unwrap_or(0),
        8,
        "rejected out-of-reach Obsidian placement must not consume inventory"
    );

    // Now teleport `p1` within reach of `anchor_obs` and confirm teleport before placing Obsidian ->
    // Obsidian must place cleanly at dx=1 but NOT auto-extend 5 extra blocks.
    handle.set_block_in(rush_world, BlockPos::new(50, runway_y, 54), BlockState::new(1, 0));
    handle.teleport_player(p1_uuid, Location::new(50.5, stand_y, 54.5, 0.0, 0.0, true))?;
    p1.recv_until(PACKET_WAIT, true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { z, .. } if (*z - 54.5).abs() < 0.5)
            .then_some(())
    })
    .await?;
    p1.send_position_and_look(50.5, stand_y, 54.5, 0.0, 0.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(40)).await;

    p1.place_block_at(anchor_obs, 5, block::OBSIDIAN as i16, 0)
        .await?;
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert_eq!(
        handle
            .get_block_in(rush_world, BlockPos::new(51, runway_y, 56))
            .block_id(),
        block::OBSIDIAN
    );
    for dx in 2..=6 {
        assert_eq!(
            handle.get_block_in(rush_world, BlockPos::new(50 + dx, runway_y, 56)),
            BlockState::AIR,
            "BA-02 failed: Obsidian auto-extended to dx={dx}"
        );
    }
    assert_eq!(
        handle.get_player_slot(p1_uuid, 37).map(|s| s.count).unwrap_or(0),
        7
    );

    // BA-03: Quick Deposit blocks enemy team chest, allows own base chest
    let p1_spawn = rush_cfg
        .teams
        .iter()
        .find(|t| t.color == p1_team)
        .unwrap()
        .spawn
        .to_location();
    let p2_spawn = rush_cfg
        .teams
        .iter()
        .find(|t| t.color == p2_team)
        .unwrap()
        .spawn
        .to_location();
    let own_chest = BlockPos::new(p1_spawn.x.floor() as i32 + 1, p1_spawn.y.floor() as i32, p1_spawn.z.floor() as i32);
    let enemy_chest = BlockPos::new(p2_spawn.x.floor() as i32 + 1, p2_spawn.y.floor() as i32, p2_spawn.z.floor() as i32);
    handle.set_block_in(rush_world, own_chest, BlockState::new(block::CHEST, 0));
    handle.set_block_in(rush_world, enemy_chest, BlockState::new(block::CHEST, 0));

    assert!(handle.set_player_slot(p1_uuid, 38, Some(ItemStack::new(265, 8, 0))));
    p1.send_held_item_change(2).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    handle.teleport_player(p1_uuid, p2_spawn)?;
    p1.recv_until(PACKET_WAIT, true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
    })
    .await?;
    p1.send_digging(0, enemy_chest, 1).await?;
    p1.recv_until(PACKET_WAIT, true, |pkt| match pkt {
        PlayClientbound::ChatMessage { message, .. }
            if message.to_plain_text().contains("只能向自己队伍基地的箱子快捷存入资源") =>
        {
            Some(())
        }
        _ => None,
    })
    .await?;
    assert_eq!(
        handle.get_player_slot(p1_uuid, 38).map(|s| s.count).unwrap_or(0),
        8
    );

    handle.teleport_player(p1_uuid, p1_spawn)?;
    p1.recv_until(PACKET_WAIT, true, |pkt| {
        matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
    })
    .await?;
    p1.send_digging(0, own_chest, 1).await?;
    p1.recv_until(PACKET_WAIT, true, |pkt| match pkt {
        PlayClientbound::ChatMessage { message, .. }
            if message.to_plain_text().contains("存入箱子") =>
        {
            Some(())
        }
        _ => None,
    })
    .await?;
    assert!(handle.get_player_slot(p1_uuid, 38).is_none());

    // Reset rush_sunspire -> KT-01 restores kt_* tablist on return to lobby
    bw_api.force_stop("rush_sunspire")?;
    p3.recv_until(PACKET_WAIT, true, |pkt| match pkt {
        PlayClientbound::Teams {
            team_name,
            mode: TeamMode::Create { players, .. } | TeamMode::AddPlayers(players),
        } if team_name.starts_with("kt_") && players.iter().any(|n| n == "AddonUser1") => Some(()),
        _ => None,
    })
    .await?;

    let _ = p1.disconnect().await;
    let _ = p2.disconnect().await;
    let _ = p3.disconnect().await;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// 6. All 6 dynamic .so cdylib plugins loaded together + Lobby /hub & /bw quickbuy
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn all_6_dynamic_cdylib_plugins_and_lobby_hub_quickbuy_e2e() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir)?;
    let owner_cfg_dir = plugins_dir.join("a05777mc-owner-announcer");
    std::fs::create_dir_all(&owner_cfg_dir)?;
    // Hardened default (V-06.1) disables offline username matching unless explicitly opted in;
    // opt in only in this temp copy (leaving `config/owner_announcer.toml` untouched) because
    // `bedwars_server_config` runs with `cfg.network.online_mode = false`.
    let owner_raw = std::fs::read_to_string(repo_root().join("config/owner_announcer.toml"))?;
    std::fs::write(
        owner_cfg_dir.join("owner_announcer.toml"),
        format!("allow_offline_username_match = true\n{owner_raw}"),
    )?;

    let stems = [
        "a05777mc_example_plugin",
        "a05777mc_bedwars",
        "a05777mc_lobby",
        "a05777mc_bwaddons",
        "a05777mc_killtitle",
        "a05777mc_owner_announcer",
    ];
    for stem in stems {
        let src = find_plugin_cdylib(stem);
        let file_name = src.file_name().expect("cdylib filename");
        std::fs::copy(&src, plugins_dir.join(file_name))?;
    }

    let mut cfg = bedwars_server_config(&plugins_dir);
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.to_string_lossy().into_owned();

    // Note: no static fallback plugins — all 6 must load cleanly from `.so`!
    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let loaded_ids: HashSet<String> = handle
        .loaded_plugins()
        .into_iter()
        .map(|m| m.id)
        .collect();
    for expected in [
        "a05777mc-example-plugin",
        "a05777mc-bedwars",
        "a05777mc-lobby",
        "a05777mc-bwaddons",
        "a05777mc-killtitle",
        "a05777mc-owner-announcer",
    ] {
        assert!(
            loaded_ids.contains(expected),
            "missing dynamically loaded plugin '{expected}': {loaded_ids:?}"
        );
    }

    // Connect VIP owner `a05777` -> OwnerAnnouncer banner + Lobby adventure/hub + KillTitle tablist
    let (mut owner, owner_pkts) = login_ready(addr, ProtocolVersion::V1_8_9, "a05777").await?;
    let saw_owner_banner = owner_pkts.iter().any(|p| match p {
        PlayClientbound::ChatMessage { message, .. } => {
            message.to_plain_text().contains("腐竹降临")
        }
        _ => false,
    });
    if !saw_owner_banner {
        owner
            .recv_until(PACKET_WAIT, true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("腐竹降临") =>
                {
                    Some(())
                }
                _ => None,
            })
            .await?;
    }

    // LB-01: `/hub` handled by LobbyPlugin even with ExamplePlugin loaded
    owner.send_command("hub").await?;
    owner
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("已传送至主大厅") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert_eq!(
        handle.player_world(owner.uuid().unwrap()).as_deref(),
        Some("bw_lobby")
    );

    // ExamplePlugin command still works cleanly alongside Lobby/Bedwars
    owner.send_command("welcome").await?;
    owner
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("欢迎来到 a05777MC") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    // LB-02: `/bw quickbuy` opens window_id = 3 and palette click is NOT cancelled by LobbyPlugin
    owner.send_command("bw quickbuy").await?;
    owner
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::WindowItems { window_id, .. } if *window_id == QUICK_BUY_EDITOR_WINDOW_ID)
                .then_some(())
        })
        .await?;
    owner
        .send_click_window(
            QUICK_BUY_EDITOR_WINDOW_ID,
            QUICK_BUY_PALETTE_SLOTS[0] as i16,
            0,
            1,
            0,
            None,
        )
        .await?;
    owner
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::WindowItems { window_id, .. } if *window_id == QUICK_BUY_EDITOR_WINDOW_ID)
                .then_some(())
        })
        .await?;
    owner.send_close_window(QUICK_BUY_EDITOR_WINDOW_ID).await?;

    // Check cross-.so BedwarsApi registration + `/bw list` alongside all 6 .so plugins
    // Intentionally keep `bw_api` alive across `server.wait_stopped().await` to verify
    // dynamic `.so` libraries remain mapped until `RunningServer` (`ServerInner`) drops.
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("cross-cdylib BedwarsApi");
    let arena_cfg: a05777mc_bedwars_api::ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    bw_api.register_arena(arena_cfg)?;
    assert!(bw_api.arenas().iter().any(|a| a.id == "sunspire"));
    owner.send_command("bw list").await?;
    owner
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("sunspire") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    owner.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}
