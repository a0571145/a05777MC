//! Live-TCP End-to-End integration tests for a05777MC core multi-version support
//! (Minecraft 1.8.9 Protocol 47 through Minecraft 26.4 Protocol 778+ & future versions).

use a05777mc_integration_tests::{
    LoginOutcome, MockMcClient, ALL_CRITICAL_ERA_VERSIONS, REPRESENTATIVE_VERSIONS,
};
use a05777mc_protocol::multiversion::{ConfigClientbound, ProtocolVersion, RegistryDataPayload};
use a05777mc_protocol::{
    write_java_utf, BungeeCordHandshake, PlayClientbound, PlayerListAction, UseEntityAction,
    BUNGEECORD_CHANNEL,
};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    BlockPos, BlockState, EntityId, ItemStack, Location, MultiVersionConfig, ProfileProperty,
    ServerConfig,
};
use std::time::Duration;
use uuid::Uuid;

fn start_multiversion_server(
    mut cfg: ServerConfig,
    disable_anticheat: bool,
) -> anyhow::Result<RunningServer> {
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 2;
    cfg.plugins.enabled = false;
    if disable_anticheat {
        cfg.anticheat.enabled = false;
    }

    ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .build()?
        .start()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multiversion_all_9_status_and_simultaneous_login_config_and_play_e2e() -> anyhow::Result<()>
{
    let cfg = ServerConfig {
        network: a05777mc_types::NetworkConfig {
            motd: "a05777MC MultiVersion Grid".to_string(),
            max_players: 100,
            ..Default::default()
        },
        multiversion: MultiVersionConfig::default(),
        ..Default::default()
    };
    let server = start_multiversion_server(cfg, true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // 1. Status ping for all 9 representative versions
    for (idx, ver) in REPRESENTATIVE_VERSIONS.iter().enumerate() {
        let payload = 900_000 + idx as i64;
        let ping = MockMcClient::status_ping_version(addr, *ver, "127.0.0.1", addr.port(), payload)
            .await?;
        assert_eq!(ping.response.version.protocol, ver.protocol);
        assert_eq!(ping.response.players.max, 100);
        assert_eq!(ping.pong_payload, payload);
    }

    // 2. Connect all 9 versions SIMULTANEOUSLY
    let mut clients = Vec::with_capacity(REPRESENTATIVE_VERSIONS.len());
    for (idx, ver) in REPRESENTATIVE_VERSIONS.iter().enumerate() {
        let name = format!("PlayerV{idx}");
        let mut client = MockMcClient::connect_and_login_version(addr, *ver, &name).await?;
        let uuid = client.uuid().expect("assigned uuid");

        let (_, packets) = client
            .recv_until(Duration::from_secs(5), true, |pkt| {
                matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
            })
            .await?;

        // Give the connection task a brief moment after PlayerListHeaderAndFooter to insert into server.players
        for _ in 0..20 {
            if handle.player_protocol_version(uuid).is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        assert_eq!(handle.player_protocol_version(uuid), Some(ver.protocol));
        assert!(handle.player_version_name(uuid).is_some());

        // Configuration phase check for 1.20.2+ (>= 764) vs earlier versions
        if ver.uses_configuration_state() {
            let cfgs = client.config_packets();
            assert!(
                cfgs.iter().any(|p| matches!(
                    p,
                    ConfigClientbound::CustomPayload { channel, .. } if channel == "minecraft:brand"
                )),
                "expected minecraft:brand CustomPayload in Config phase for {:?}",
                ver
            );
            assert!(
                cfgs.iter().any(|p| matches!(p, ConfigClientbound::RegistryData(_))),
                "expected RegistryData in Config phase for {:?}",
                ver
            );
            assert!(
                cfgs.iter().any(|p| matches!(p, ConfigClientbound::FinishConfiguration)),
                "expected FinishConfiguration in Config phase for {:?}",
                ver
            );
        } else {
            assert!(
                client.config_packets().is_empty(),
                "expected no Config packets on pre-1.20.2 {:?}",
                ver
            );
        }

        // Verify JoinGame, non-empty ChunkData, PlayerPositionAndLook, and 1.8 attack_speed on 1.9+
        assert!(
            packets
                .iter()
                .any(|p| matches!(p, PlayClientbound::JoinGame { .. })),
            "missing JoinGame for {:?}",
            ver
        );
        assert!(
            packets
                .iter()
                .any(|p| matches!(p, PlayClientbound::ChunkData { data, .. } if !data.is_empty())),
            "missing non-empty ChunkData for {:?}",
            ver
        );
        assert!(
            packets
                .iter()
                .any(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. })),
            "missing PlayerPositionAndLook for {:?}",
            ver
        );

        let has_attack_speed = packets.iter().any(|p| {
            matches!(
                p,
                PlayClientbound::EntityProperties { properties, .. }
                if properties.iter().any(|attr| attr.key.contains("attack") && (attr.value - 1024.0).abs() < 0.01)
            )
        });
        if ver.requires_legacy_attack_speed_attr() {
            assert!(
                has_attack_speed,
                "expected legacy 1.8 attack_speed = 1024.0 attribute on {:?}",
                ver
            );
            assert!(
                client.last_teleport_id().is_some(),
                "expected 1.9+ teleport_id on {:?}",
                ver
            );
        } else {
            assert!(
                !has_attack_speed,
                "did not expect EntityProperties attack_speed on 1.8.9"
            );
        }

        clients.push(client);
    }

    assert_eq!(handle.online_players().len(), REPRESENTATIVE_VERSIONS.len());

    // 3. Each client sends `/version` command (ChatMessage on <1.19, ChatCommand on >=1.19)
    for client in &mut clients {
        client.send_command("version").await?;
        let ver = client.protocol_version();
        let (reply, _) = client
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. } => {
                    let txt = message.to_plain_text();
                    if txt.contains("a05777MC") || txt.contains("version") {
                        Some(txt)
                    } else {
                        None
                    }
                }
                _ => None,
            })
            .await?;
        assert!(
            !reply.is_empty(),
            "empty /version response for {:?}",
            ver
        );
    }

    // 4. Server block change broadcasts translated block state to all 9 versions cleanly
    let test_pos = BlockPos::new(5, 4, 5);
    let red_wool = BlockState::new(35, 14);
    assert!(handle.set_block_in("world", test_pos, red_wool));

    for client in &mut clients {
        let ver = client.protocol_version();
        let (seen_state, _) = client
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == test_pos => Some(*block_state),
                _ => None,
            })
            .await?;
        assert_eq!(
            seen_state, red_wool,
            "translated BlockChange mismatch for {:?}",
            ver
        );
    }

    for c in clients {
        c.disconnect().await?;
    }
    server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cross_version_visibility_movement_and_chat_e2e() -> anyhow::Result<()> {
    let server = start_multiversion_server(ServerConfig::default(), true)?;
    let addr = server.local_addr();

    let mut legacy =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_8_9, "LegacyPvPer")
            .await?;
    let (_, _) = legacy
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;

    let mut modern =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V26_4, "FuturePlayer")
            .await?;
    let modern_uuid = modern.uuid().expect("modern uuid");
    let legacy_uuid = legacy.uuid().expect("legacy uuid");

    // 1. Legacy 1.8.9 sees 26.4 SpawnPlayer & PlayerListItem
    let (_, _) = legacy
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::SpawnPlayer { player_uuid, .. } if *player_uuid == modern_uuid => {
                Some(())
            }
            _ => None,
        })
        .await?;

    // 2. Modern 26.4 sees 1.8.9 SpawnPlayer (via SpawnEntity) & PlayerListItem
    let (_, modern_pkts) = modern
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::SpawnPlayer { player_uuid, .. } if *player_uuid == legacy_uuid => {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(
        modern_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries))
            if entries.iter().any(|e| e.profile.uuid == legacy_uuid)
        )),
        "26.4 client missing 1.8.9 PlayerListItem(AddPlayer)"
    );

    // 3. Cross-version movement & chat
    modern.send_position_and_look(1.25, 4.0, 0.5, 45.0, 0.0, true).await?;
    let (_, _) = legacy
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::EntityRelativeMove { .. }
            | PlayClientbound::EntityLookAndRelativeMove { .. }
            | PlayClientbound::EntityTeleport { .. } => Some(()),
            _ => None,
        })
        .await?;

    legacy.send_chat("greetings from 1.8.9").await?;
    let (msg_on_modern, _) = modern
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("greetings from 1.8.9") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(msg_on_modern.contains("LegacyPvPer"));

    modern.send_chat("greetings from 26.4").await?;
    let (msg_on_legacy, _) = legacy
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("greetings from 26.4") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(msg_on_legacy.contains("FuturePlayer"));

    // 4. Modern disconnects -> Legacy sees DestroyEntities & RemovePlayer
    modern.disconnect().await?;
    let (_, _) = legacy
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids))
                if uuids.contains(&modern_uuid) =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    legacy.disconnect().await?;
    server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multiversion_bungeecord_and_protocol_policy_e2e() -> anyhow::Result<()> {
    // Part A: BungeeCord + 26.4 channel translation + allow_future_protocols = true
    let mut cfg = ServerConfig::default();
    cfg.bungeecord.enabled = true;
    cfg.bungeecord.trusted_proxies = vec!["127.0.0.1/32".to_string()];
    cfg.multiversion = MultiVersionConfig {
        enabled: true,
        min_protocol: 47,
        max_protocol: 779,
        allow_future_protocols: true,
        legacy_pvp_1_8: true,
    };
    let server = start_multiversion_server(cfg, true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let forwarded_uuid = Uuid::parse_str("01234567-89ab-4def-8123-456789abcdef")?;
    let skin_props = vec![ProfileProperty {
        name: "textures".to_string(),
        value: "dGVzdA==".to_string(),
        signature: Some("c2ln".to_string()),
    }];
    let hs = BungeeCordHandshake {
        server_host: "play.a05777mc.org".to_string(),
        client_ip: "198.51.100.77".to_string(),
        player_uuid: forwarded_uuid,
        properties: skin_props,
        is_fml: false,
    };

    let outcome = MockMcClient::login_bungeecord_version(
        addr,
        ProtocolVersion::V26_4,
        "BungeeFuture",
        addr.port(),
        &hs,
    )
    .await?;

    let mut client = match outcome {
        LoginOutcome::Success { uuid, client, .. } => {
            assert_eq!(uuid, forwarded_uuid);
            client
        }
        LoginOutcome::Disconnected(r) => anyhow::bail!("unexpected reject: {}", r.to_plain_text()),
    };
    assert!(client
        .login_properties()
        .iter()
        .any(|p| p.name == "textures" && p.value == "dGVzdA=="));

    let (_, _) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    for _ in 0..20 {
        if handle.get_player(forwarded_uuid).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let snap = handle
        .get_player(forwarded_uuid)
        .expect("forwarded player online");
    assert!(snap.bungee_forwarded);
    assert_eq!(snap.remote_addr.ip().to_string(), "198.51.100.77");
    assert_eq!(snap.protocol_version, 778);

    // Server sends BungeeCord plugin message -> 26.4 wire channel must be `bungeecord:main`
    let mut payload = Vec::new();
    write_java_utf(&mut payload, "Connect")?;
    write_java_utf(&mut payload, "bedwars-1")?;
    handle.send_plugin_message(forwarded_uuid, BUNGEECORD_CHANNEL, &payload)?;

    let (received_data, _) = client
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PluginMessage { channel, data } if channel == "bungeecord:main" => {
                Some(data.clone())
            }
            _ => None,
        })
        .await?;
    assert_eq!(received_data, payload);

    // Hypothetical future protocol (790 > 778) accepted via forward compatibility
    let future_ver = ProtocolVersion { protocol: 790 };
    let future_client = MockMcClient::login_bungeecord_fields_version(
        addr,
        future_ver,
        "Future790",
        "play.a05777mc.org",
        "198.51.100.78",
        Uuid::new_v4(),
        vec![],
        false,
    )
    .await?;
    let mut future_client = match future_client {
        LoginOutcome::Success { client, .. } => client,
        LoginOutcome::Disconnected(r) => {
            anyhow::bail!("future protocol 790 rejected: {}", r.to_plain_text())
        }
    };
    let (_, _) = future_client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    let fuuid = future_client.uuid().unwrap();
    for _ in 0..20 {
        if handle.player_protocol_version(fuuid).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(handle.player_protocol_version(fuuid), Some(790));

    client.disconnect().await?;
    future_client.disconnect().await?;
    server.shutdown();

    // Part B: Restricted protocol range (min=340, max=769, allow_future=false)
    let restricted_cfg = ServerConfig {
        multiversion: MultiVersionConfig {
            enabled: true,
            min_protocol: 340,
            max_protocol: 769,
            allow_future_protocols: false,
            legacy_pvp_1_8: true,
        },
        ..Default::default()
    };
    let restricted_server = start_multiversion_server(restricted_cfg, true)?;
    let raddr = restricted_server.local_addr();

    match MockMcClient::login_direct_version(
        raddr,
        ProtocolVersion::V1_8_9,
        "TooOld",
        "127.0.0.1",
        raddr.port(),
    )
    .await?
    {
        LoginOutcome::Disconnected(reason) => {
            assert!(
                reason.to_plain_text().contains("不支持的客户端版本"),
                "expected Chinese unsupported version error, got: {}",
                reason.to_plain_text()
            );
        }
        LoginOutcome::Success { .. } => anyhow::bail!("TooOld should have been rejected"),
    }
    match MockMcClient::login_direct_version(
        raddr,
        ProtocolVersion { protocol: 790 },
        "TooNew",
        "127.0.0.1",
        raddr.port(),
    )
    .await?
    {
        LoginOutcome::Disconnected(reason) => {
            assert!(
                reason.to_plain_text().contains("不支持的客户端版本"),
                "expected Chinese unsupported version error, got: {}",
                reason.to_plain_text()
            );
        }
        LoginOutcome::Success { .. } => anyhow::bail!("TooNew should have been rejected"),
    }
    let ok_340 = MockMcClient::connect_and_login_version(
        raddr,
        ProtocolVersion::V1_12_2,
        "Allowed340",
    )
    .await?;
    ok_340.disconnect().await?;
    restricted_server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multiversion_all_32_critical_eras_config_join_and_gameplay_e2e() -> anyhow::Result<()> {
    let cfg = ServerConfig {
        network: a05777mc_types::NetworkConfig {
            motd: "a05777MC 32-Era Matrix".to_string(),
            max_players: 100,
            ..Default::default()
        },
        multiversion: MultiVersionConfig::default(),
        ..Default::default()
    };
    let server = start_multiversion_server(cfg, true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    assert_eq!(ALL_CRITICAL_ERA_VERSIONS.len(), 33);

    for (idx, &ver) in ALL_CRITICAL_ERA_VERSIONS.iter().enumerate() {
        // 1. Live Status Ping
        let ping_payload = 700_000 + idx as i64;
        let ping =
            MockMcClient::status_ping_version(addr, ver, "127.0.0.1", addr.port(), ping_payload)
                .await?;
        assert_eq!(ping.response.version.protocol, ver.protocol);
        assert_eq!(ping.pong_payload, ping_payload);

        // 2. Live Login + Configuration (with matching minecraft:core KnownPacks on >= 766)
        let name = format!("EraP{idx}");
        let mut client = MockMcClient::connect_and_login_version(addr, ver, &name).await?;
        let uuid = client.uuid().expect("assigned uuid");

        if ver.uses_26_2_session_id() {
            assert!(
                client.login_session_id().is_some(),
                "expected 26.2+ LoginSuccess session_id on {ver}"
            );
        } else {
            assert!(
                client.login_session_id().is_none(),
                "did not expect session_id on pre-26.2 {ver}"
            );
        }

        // Verify Configuration phase handshake on >= 764
        if ver.uses_configuration_state() {
            let cfgs = client.config_packets();
            assert!(
                cfgs.iter().any(|p| matches!(
                    p,
                    ConfigClientbound::CustomPayload { channel, .. } if channel == "minecraft:brand"
                )),
                "missing minecraft:brand in Config phase for {ver}"
            );
            assert!(
                cfgs.iter().any(|p| matches!(
                    p,
                    ConfigClientbound::UpdateTags { registries } if !registries.is_empty()
                )),
                "missing non-empty UpdateTags in Config phase for {ver}"
            );
            assert!(
                cfgs.iter().any(|p| matches!(p, ConfigClientbound::FinishConfiguration)),
                "missing FinishConfiguration for {ver}"
            );

            if ver.protocol >= 766 {
                let kp_pos = cfgs
                    .iter()
                    .position(|p| matches!(
                        p,
                        ConfigClientbound::ClientboundKnownPacks { packs } if !packs.is_empty()
                    ))
                    .unwrap_or_else(|| {
                        panic!("missing ClientboundKnownPacks in Config phase for {ver}")
                    });
                let first_reg_pos = cfgs
                    .iter()
                    .position(|p| matches!(p, ConfigClientbound::RegistryData(_)))
                    .unwrap_or_else(|| panic!("missing RegistryData in Config phase for {ver}"));
                assert!(
                    kp_pos < first_reg_pos,
                    "ClientboundKnownPacks (idx {kp_pos}) must precede RegistryData (idx {first_reg_pos}) for {ver}"
                );
                // Client echoed matching minecraft:core pack -> RegistryData entries omit inline NBT
                // (except `minecraft:wolf_variant` on `766..=769`, which intentionally stays inline
                // with `biomes: []` so clients never fail validating vanilla wolf biome references).
                let all_expected = cfgs.iter().all(|p| match p {
                    ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
                        registry_id,
                        entries,
                    }) => {
                        if registry_id == "minecraft:wolf_variant" && ver.protocol <= 769 {
                            entries.iter().all(|e| e.data.is_some())
                        } else {
                            entries.iter().all(|e| e.data.is_none())
                        }
                    }
                    _ => true,
                });
                assert!(
                    all_expected,
                    "unexpected RegistryData inline NBT presence when client accepted minecraft:core for {ver}"
                );
            }
        } else {
            assert!(
                client.config_packets().is_empty(),
                "did not expect Config packets on pre-1.20.2 {ver}"
            );
        }

        // 3. Receive Play join burst with full metadata
        let (_, join_burst) = client
            .recv_until_with_meta(Duration::from_secs(5), true, |d| {
                matches!(d.packet, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
            })
            .await?;

        for _ in 0..20 {
            if handle.player_protocol_version(uuid).is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(handle.player_protocol_version(uuid), Some(ver.protocol));

        // JoinGame (+ non-zero entity_id on >= 776)
        let join_eid = join_burst
            .iter()
            .find_map(|d| match d.packet {
                PlayClientbound::JoinGame { entity_id, .. } => Some(entity_id),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing JoinGame for {ver}"));
        if ver.protocol >= 776 {
            assert_ne!(
                join_eid,
                EntityId(0),
                "26.2+ client rejects entity_id == 0 on {ver}"
            );
        }

        // Play-state UpdateTags: emitted ONLY on 1.13–1.20.1 (393..=763); no-op on <393 and >=764.
        let saw_play_tags = join_burst
            .iter()
            .any(|d| matches!(d.packet, PlayClientbound::UpdateTags));
        if (393..=763).contains(&ver.protocol) {
            assert!(
                saw_play_tags,
                "expected PlayClientbound::UpdateTags in join burst for {ver}"
            );
        } else {
            assert!(
                !saw_play_tags,
                "did not expect PlayClientbound::UpdateTags in Play join burst for {ver}"
            );
        }

        // TimeUpdate (including 26.1+ World Clocks)
        assert!(
            join_burst
                .iter()
                .any(|d| matches!(d.packet, PlayClientbound::TimeUpdate { .. })),
            "missing TimeUpdate in join burst for {ver}"
        );

        // Chunks + SetCenterChunk (>= 477) + ChunkBatchStart/Finished (>= 764) + GameEvent(13) (>= 765)
        let first_chunk_idx = join_burst
            .iter()
            .position(|d| matches!(&d.packet, PlayClientbound::ChunkData { data, .. } if !data.is_empty()))
            .unwrap_or_else(|| panic!("missing non-empty ChunkData for {ver}"));

        if ver.uses_chunk_fluid_count() {
            let fluid_counts = join_burst[first_chunk_idx]
                .chunk_section_fluid_counts
                .as_ref()
                .unwrap_or_else(|| {
                    panic!("missing parsed 26.1+ chunk section fluid counts for {ver}")
                });
            assert_eq!(
                fluid_counts.len(),
                24,
                "expected 24 Overworld chunk sections on {ver}"
            );
        }

        if ver.protocol >= 477 {
            let center_idx = join_burst
                .iter()
                .position(|d| matches!(d.packet, PlayClientbound::SetCenterChunk { .. }))
                .unwrap_or_else(|| panic!("missing SetCenterChunk for {ver}"));
            assert!(
                center_idx < first_chunk_idx,
                "SetCenterChunk (idx {center_idx}) must precede first ChunkData (idx {first_chunk_idx}) for {ver}"
            );
        }

        if ver.protocol >= 764 {
            let batch_start_idx = join_burst
                .iter()
                .position(|d| matches!(d.packet, PlayClientbound::ChunkBatchStart))
                .unwrap_or_else(|| panic!("missing ChunkBatchStart for {ver}"));
            let batch_fin_idx = join_burst
                .iter()
                .rposition(|d| matches!(
                    d.packet,
                    PlayClientbound::ChunkBatchFinished { batch_size } if batch_size > 0
                ))
                .unwrap_or_else(|| panic!("missing ChunkBatchFinished(>0) for {ver}"));
            assert!(
                batch_start_idx < first_chunk_idx && first_chunk_idx < batch_fin_idx,
                "ChunkBatchStart ({batch_start_idx}) < ChunkData ({first_chunk_idx}) < ChunkBatchFinished ({batch_fin_idx}) violated for {ver}"
            );
        }

        if ver.protocol >= 765 {
            assert!(
                join_burst.iter().any(|d| matches!(
                    d.packet,
                    PlayClientbound::ChangeGameState { reason: 13, .. }
                )),
                "missing GameEvent(13) START_WAITING_FOR_LEVEL_CHUNKS for {ver}"
            );
        }

        // Legacy 1.8 attack_speed attribute on >= 107 (ID 4 on 766..=775, ID 5 on >= 776!)
        if ver.requires_legacy_attack_speed_attr() {
            assert!(
                join_burst.iter().any(|d| matches!(
                    &d.packet,
                    PlayClientbound::EntityProperties { properties, .. }
                    if properties.iter().any(|p| p.key.contains("attack_speed") && (p.value - 1024.0).abs() < 0.01)
                        || properties.iter().any(|p| p.key.contains("attackSpeed") && (p.value - 1024.0).abs() < 0.01)
                )),
                "missing legacy attack_speed = 1024.0 on {ver}"
            );
        }

        // 4. EntityEffect (0-based on >= 764 decoded back to canonical 1-based Speed = 1)
        handle.add_potion_effect(uuid, 1, 1, 80);
        client
            .recv_until(Duration::from_secs(3), true, |pkt| {
                matches!(
                    pkt,
                    PlayClientbound::EntityEffect {
                        effect_id: 1,
                        amplifier: 1,
                        ..
                    }
                )
                .then_some(())
            })
            .await?;

        // 5. TabComplete tx_id echo
        let tx = client.send_tab_complete("/ver").await?;
        let ((got_tx, matches), _) = client
            .recv_until_with_meta(Duration::from_secs(3), true, |d| match &d.packet {
                PlayClientbound::TabComplete { matches } => {
                    Some((d.tab_complete_tx_id, matches.clone()))
                }
                _ => None,
            })
            .await?;
        assert!(!matches.is_empty(), "empty TabComplete matches for {ver}");
        if ver.protocol >= 393 {
            assert_eq!(
                got_tx,
                Some(tx),
                "TabComplete tx_id echo mismatch for {ver}"
            );
        }

        // 6. Play-state PingRequest -> PongResponse round-trip (>= 764)
        if ver.protocol >= 764 {
            let token = 0x55AA_0000_i64 + idx as i64;
            client.send_ping_request(token).await?;
            let (pong, _) = client
                .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                    PlayClientbound::PongResponse { payload } if *payload == token => {
                        Some(*payload)
                    }
                    _ => None,
                })
                .await?;
            assert_eq!(pong, token);
        }

        client.disconnect().await?;
    }

    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multiversion_known_packs_empty_inline_nbt_fallback_e2e() -> anyhow::Result<()> {
    let server = start_multiversion_server(ServerConfig::default(), true)?;
    let addr = server.local_addr();

    // Cover every distinct >= 766 registry schema era when client declines KnownPacks (empty list).
    let versions = [
        ProtocolVersion::V1_20_6,  // 766
        ProtocolVersion::V1_21_1,  // 767
        ProtocolVersion::V1_21_3,  // 768
        ProtocolVersion::V1_21_4,  // 769
        ProtocolVersion::V1_21_5,  // 770
        ProtocolVersion::V1_21_6,  // 771
        ProtocolVersion::V1_21_10, // 773
        ProtocolVersion::V1_21_11, // 774
        ProtocolVersion::V26_1,    // 775
        ProtocolVersion::V26_2,    // 776
        ProtocolVersion::V26_3,    // 777
        ProtocolVersion::V26_4,    // 778
        ProtocolVersion::V26_4_1,  // 779
    ];

    for (idx, &ver) in versions.iter().enumerate() {
        let name = format!("InlineNbt{idx}");
        let mut client =
            MockMcClient::connect_and_login_version_empty_known_packs(addr, ver, &name).await?;

        let cfgs = client.config_packets();
        let kp_pos = cfgs
            .iter()
            .position(|p| matches!(p, ConfigClientbound::ClientboundKnownPacks { .. }))
            .unwrap_or_else(|| panic!("missing ClientboundKnownPacks for {ver}"));
        let first_reg_pos = cfgs
            .iter()
            .position(|p| matches!(p, ConfigClientbound::RegistryData(_)))
            .unwrap_or_else(|| panic!("missing RegistryData for {ver}"));
        assert!(
            kp_pos < first_reg_pos,
            "ClientboundKnownPacks must precede RegistryData on {ver}"
        );
        assert!(
            cfgs.iter().any(|p| matches!(
                p,
                ConfigClientbound::UpdateTags { registries } if !registries.is_empty()
            )),
            "missing UpdateTags in inline-NBT fallback path for {ver}"
        );

        let mut reg_count = 0usize;
        let mut inline_entry_count = 0usize;
        for p in cfgs {
            if let ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
                registry_id,
                entries,
            }) = p
            {
                reg_count += 1;
                if !matches!(
                    registry_id.as_str(),
                    "minecraft:sulfur_cube_archetype"
                        | "minecraft:dialog"
                        | "minecraft:block_state_provider"
                ) {
                    assert!(
                        !entries.is_empty(),
                        "empty required RegistryData '{registry_id}' on {ver}"
                    );
                }
                for entry in entries {
                    let bytes = entry.data.as_deref().unwrap_or_else(|| {
                        panic!(
                            "expected inline Network NBT for {registry_id}/{} when client returned empty KnownPacks on {ver}",
                            entry.id
                        )
                    });
                    assert!(
                        !bytes.is_empty(),
                        "empty inline Network NBT for {registry_id}/{} on {ver}",
                        entry.id
                    );
                    if matches!(
                        registry_id.as_str(),
                        "minecraft:block_transformer" | "minecraft:dispense_behavior"
                    ) {
                        assert_eq!(
                            bytes[0], 0x09,
                            "26.3+/26.4+ {registry_id} root tag must be TAG_List (0x09) on {ver}"
                        );
                    }
                    inline_entry_count += 1;
                }
            }
        }
        assert!(
            reg_count >= 8 && inline_entry_count > 0,
            "expected at least 8 synced registries with inline entries for {ver}, got regs={reg_count} entries={inline_entry_count}"
        );

        // Client still transitions cleanly into Play and receives JoinGame + chunks + teleport.
        let (_, burst) = client
            .recv_until(Duration::from_secs(5), true, |pkt| {
                matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
            })
            .await?;
        assert!(burst.iter().any(|p| matches!(p, PlayClientbound::JoinGame { .. })));
        assert!(burst
            .iter()
            .any(|p| matches!(p, PlayClientbound::ChunkData { data, .. } if !data.is_empty())));
        assert!(burst
            .iter()
            .any(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. })));

        client.disconnect().await?;
    }

    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multiversion_modern_pvp_block_ack_time_and_velocity_e2e() -> anyhow::Result<()> {
    let server = start_multiversion_server(ServerConfig::default(), true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let mut c_189 =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_8_9, "Pvp189").await?;
    let mut c_773 =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_21_10, "Pvp12110")
            .await?;
    let mut c_775 =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V26_1, "Pvp261").await?;
    let mut c_777 =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V26_3, "Pvp263").await?;
    let mut c_778 =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V26_4, "Pvp264").await?;

    for c in [&mut c_189, &mut c_773, &mut c_775, &mut c_777, &mut c_778] {
        c.recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    }

    let u_773 = c_773.uuid().unwrap();
    let u_777 = c_777.uuid().unwrap();
    let u_778 = c_778.uuid().unwrap();
    for _ in 0..20 {
        if handle.get_player(u_773).is_some()
            && handle.get_player(u_777).is_some()
            && handle.get_player(u_778).is_some()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let eid_773 = handle.get_player(u_773).unwrap().entity_id;
    let eid_778 = handle.get_player(u_778).unwrap().entity_id;

    // 1. Cross-version PvP: 26.4 client sends dedicated `Attack (0x01)` + `Punch (0x2E)` against 1.21.10 victim!
    let attacker_loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
    let victim_loc = Location::new(0.5, 4.0, 2.2, 180.0, 0.0, true);
    let observer_loc = Location::new(2.5, 4.0, 1.5, 90.0, 0.0, true);
    handle.teleport_player(u_778, attacker_loc)?;
    handle.teleport_player(u_773, victim_loc)?;
    handle.teleport_player(c_775.uuid().unwrap(), observer_loc)?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    c_778
        .send_position_and_look(attacker_loc.x, attacker_loc.y, attacker_loc.z, 0.0, 0.0, true)
        .await?;
    c_773
        .send_position_and_look(victim_loc.x, victim_loc.y, victim_loc.z, 180.0, 0.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let _ = c_773.collect_for(Duration::from_millis(40), true).await?;
    let _ = c_775.collect_for(Duration::from_millis(40), true).await?;

    // Send 26.3+ 0-byte Punch (0x2E) + 26.1+ dedicated Attack (0x01)
    c_778.send_animation().await?;
    c_778.send_use_entity(eid_773, UseEntityAction::Attack).await?;

    // Victim on 1.21.10 (773) receives UpdateHealth < 20.0 AND non-zero LpVec3 EntityVelocity!
    let mut saw_hurt_health = false;
    let mut saw_lp_velocity = false;
    c_773
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::UpdateHealth { health, .. } if *health < 20.0 => {
                    saw_hurt_health = true;
                }
                PlayClientbound::EntityVelocity {
                    entity_id,
                    velocity_x,
                    velocity_y,
                    velocity_z,
                } if *entity_id == eid_773
                    && (i32::from(*velocity_x).abs()
                        + i32::from(*velocity_y).abs()
                        + i32::from(*velocity_z).abs())
                        > 0 =>
                {
                    saw_lp_velocity = true;
                }
                _ => {}
            }
            (saw_hurt_health && saw_lp_velocity).then_some(())
        })
        .await?;

    // Observer on 26.1 (775) sees both swing Animation(0) from 26.4 Punch and HurtAnimation(1) on victim!
    let mut saw_swing = false;
    let mut saw_hurt_anim = false;
    c_775
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::Animation {
                    entity_id,
                    animation: 0,
                } if *entity_id == eid_778 => saw_swing = true,
                PlayClientbound::Animation {
                    entity_id,
                    animation: 1,
                } if *entity_id == eid_773 => saw_hurt_anim = true,
                _ => {}
            }
            (saw_swing && saw_hurt_anim).then_some(())
        })
        .await?;

    // 2. Block place & break on 26.3 (777): verifies BlockChangedAck + 26.3+ PLAYER_ACTION status shift!
    let place_against = BlockPos::new(4, 3, 4);
    let placed_pos = BlockPos::new(4, 4, 4);
    handle.teleport_player(u_777, Location::new(3.5, 4.0, 4.5, -90.0, 30.0, true))?;
    assert!(handle.set_player_slot(u_777, 36, Some(ItemStack::new(1, 64, 0))));
    c_777.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = c_777.collect_for(Duration::from_millis(40), true).await?;

    c_777.place_block_at(place_against, 1, 1, 0).await?;
    let mut saw_place_change = false;
    let mut saw_place_ack = false;
    c_777
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == placed_pos && block_state.block_id() == 1 => {
                    saw_place_change = true;
                }
                PlayClientbound::BlockChangedAck { .. } => saw_place_ack = true,
                _ => {}
            }
            (saw_place_change && saw_place_ack).then_some(())
        })
        .await?;
    assert_eq!(handle.get_block_in("world", placed_pos).block_id(), 1);

    // Break the placed Stone block (status 0 = START, status 2 = STOP -> wire 3 on 26.3!)
    c_777.send_digging(0, placed_pos, 1).await?;
    c_777.send_digging(2, placed_pos, 1).await?;
    let mut saw_break_change = false;
    let mut saw_break_ack = false;
    c_777
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == placed_pos && *block_state == BlockState::AIR => {
                    saw_break_change = true;
                }
                PlayClientbound::BlockChangedAck { .. } => saw_break_ack = true,
                _ => {}
            }
            (saw_break_change && saw_break_ack).then_some(())
        })
        .await?;
    assert_eq!(handle.get_block_in("world", placed_pos), BlockState::AIR);

    // 3. TimeUpdate broadcast across legacy (< 768), 1.21.10 (768..=774), and 26.1+ World Clocks (>= 775)!
    server.permission_manager().add_op(u_778);
    c_778.send_command("time set 18000").await?;
    for c in [&mut c_189, &mut c_773, &mut c_775, &mut c_777, &mut c_778] {
        let ver = c.protocol_version();
        c.recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::TimeUpdate { time_of_day, .. }
                if (18_000..=18_100).contains(&time_of_day.abs()) =>
            {
                Some(())
            }
            _ => None,
        })
        .await
        .unwrap_or_else(|e| panic!("failed receiving TimeUpdate(18000) on {ver}: {e}"));
    }

    for c in [c_189, c_773, c_775, c_777, c_778] {
        c.disconnect().await?;
    }
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

/// Full end-to-end verification of Minecraft `26.4 (778)` and `26.4.1 (779)` `online_mode = true`
/// Login encryption (X25519 + HKDF-SHA256 + HmacSHA256 + `ApplyOptions`/`OptionsApplied` +
/// separate-key/IV AES-128-CFB8) combined with deferred Zlib compression (`compression_threshold = 256`),
/// `MojangSessionVerifier` (`prevent_proxy_connections = true`), Configuration (`SelectKnownPacks`),
/// and live Play!
#[tokio::test]
async fn multiversion_26_4_online_mode_encrypted_and_compressed_e2e() -> anyhow::Result<()> {
    use a05777mc_server::auth::MojangSessionVerifier;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    let cases = [
        (
            ProtocolVersion::V26_4,
            "Online264",
            "0123456789abcdef0123456789abcdef",
            "01234567-89ab-cdef-0123-456789abcdef",
            [0x99u8; 32],
            "26.4",
        ),
        (
            ProtocolVersion::V26_4_1,
            "Online2641",
            "fedcba9876543210fedcba9876543210",
            "fedcba98-7654-3210-fedc-ba9876543210",
            [0x77u8; 32],
            "26.4.1",
        ),
    ];

    let mock_http = TcpListener::bind("127.0.0.1:0")?;
    let mock_addr = mock_http.local_addr()?;
    let expected_auth: Arc<Mutex<Option<(String, String, String)>>> = Arc::new(Mutex::new(None));
    let expected_auth_bg = Arc::clone(&expected_auth);

    let http_thread = std::thread::spawn(move || {
        for _ in 0..2 {
            if let Ok((mut s, _)) = mock_http.accept() {
                let mut reader = BufReader::new(s.try_clone().unwrap());
                let mut req_line = String::new();
                let _ = reader.read_line(&mut req_line);
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) <= 2 {
                        break;
                    }
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("/");
                let expected = expected_auth_bg.lock().unwrap().clone();
                let (status, body) = match expected {
                    Some((uname, uuid_nodash, digest))
                        if !digest.is_empty()
                            && path.contains(&format!("username={uname}"))
                            && path.contains(&format!("serverId={digest}"))
                            && path.contains("ip=127.0.0.1") =>
                    {
                        (
                            "200 OK",
                            format!(
                                r#"{{"id":"{uuid_nodash}","name":"{uname}","properties":[{{"name":"textures","value":"dGV4MjY0","signature":"c2lnMjY0"}}]}}"#
                            ),
                        )
                    }
                    _ => ("204 No Content", String::new()),
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            }
        }
    });

    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = true;
    cfg.network.compression_threshold = 256;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 2;
    cfg.plugins.enabled = false;
    cfg.anticheat.enabled = false;
    let verifier = MojangSessionVerifier::with_endpoint(
        format!("http://{mock_addr}/session/minecraft/hasJoined"),
        true,
    );
    let server = ServerBuilder::new(cfg)
        .with_auth_provider(Arc::new(verifier))
        .without_disk_persistence()
        .without_dynamic_plugins()
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    for (ver, username, uuid_nodash, uuid_dashed, client_priv, expected_pack_ver) in cases {
        let expected_auth_client = Arc::clone(&expected_auth);
        let uname_owned = username.to_string();
        let uuid_owned = uuid_nodash.to_string();
        let mut client = MockMcClient::connect_and_login_v26_4_online(
            addr,
            ver,
            username,
            client_priv,
            move |digest| {
                assert_eq!(digest.len(), 40);
                *expected_auth_client.lock().unwrap() =
                    Some((uname_owned.clone(), uuid_owned.clone(), digest.to_string()));
            },
        )
        .await?;

        assert_eq!(client.uuid(), Some(uuid::Uuid::parse_str(uuid_dashed)?));
        assert_eq!(client.login_properties().len(), 1);
        assert_eq!(client.login_properties()[0].name, "textures");

        // Confirm Configuration advertised the exact versioned vanilla `minecraft:core` known pack
        let advertised_core = client.config_packets().iter().any(|p| {
            matches!(
                p,
                ConfigClientbound::ClientboundKnownPacks { packs }
                    if packs.iter().any(|kp| kp.namespace == "minecraft"
                        && kp.id == "core"
                        && kp.version == expected_pack_ver)
            )
        });
        assert!(
            advertised_core,
            "{ver} must advertise minecraft:core={expected_pack_ver} in ClientboundKnownPacks"
        );

        // Verify encrypted + compressed Play state: JoinGame, ChunkData, PlayerPositionAndLook, and Chat echo!
        let mut saw_join = false;
        let mut saw_chunk = false;
        let mut saw_pos = false;
        client
            .recv_until(Duration::from_secs(5), true, |pkt| {
                match pkt {
                    PlayClientbound::JoinGame { .. } => saw_join = true,
                    PlayClientbound::ChunkData { .. } => saw_chunk = true,
                    PlayClientbound::PlayerPositionAndLook { .. } => saw_pos = true,
                    _ => {}
                }
                (saw_join && saw_chunk && saw_pos).then_some(())
            })
            .await?;

        let msg = format!("Encrypted {} hello!", ver.name());
        client.send_chat(&msg).await?;
        client
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains(&msg) =>
                {
                    Some(())
                }
                _ => None,
            })
            .await?;

        let snap = handle
            .get_player(client.uuid().unwrap())
            .unwrap_or_else(|| panic!("{username} must be registered on server"));
        assert_eq!(snap.protocol_version, ver.protocol);
        assert_eq!(snap.username, username);

        client.disconnect().await?;
    }

    http_thread.join().unwrap();
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}
