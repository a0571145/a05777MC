//! End-to-end TCP integration tests against live `a05777mc-server::Server` instances
//! using `MockMcClient` (real TCP + Protocol 47 wire framing).

use a05777mc_example_plugin::ExamplePlugin;
use a05777mc_integration_tests::{LoginOutcome, MockMcClient};
use a05777mc_plugin::PLUGIN_API_VERSION;
use a05777mc_protocol::{
    decode_mc_brand, BungeeCordHandshake, BungeeCordPluginMessage, PlayClientbound,
    PlayerListAction, BUNGEECORD_CHANNEL, MC_BRAND_CHANNEL,
};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    offline_uuid, BlockPos, BlockState, Direction, GameMode, ItemStack, MC_VERSION_1_8_9,
    PROTOCOL_VERSION_1_8_9, ProfileProperty, ServerConfig,
};
use a05777mc_world::block;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

const PACKET_WAIT: Duration = Duration::from_secs(5);

fn base_test_config() -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.network.compression_threshold = 256;
    cfg.world.level_type = "flat".to_string();
    cfg.world.gamemode = GameMode::Survival;
    cfg.world.view_distance = 2;
    cfg.plugins.enabled = false;
    cfg
}

fn start_ephemeral_server(cfg: ServerConfig, with_example_plugin: bool) -> RunningServer {
    let mut builder = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins();
    if with_example_plugin {
        builder = builder.with_plugin(Box::new(ExamplePlugin::new()));
    }
    builder
        .build()
        .expect("ServerBuilder::build failed")
        .start()
        .expect("Server::start failed")
}

fn find_or_build_example_cdylib() -> PathBuf {
    let lib_name = format!(
        "{}a05777mc_example_plugin.{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_EXTENSION
    );

    let locate = || -> Option<PathBuf> {
        if let Ok(exe) = std::env::current_exe() {
            for ancestor in exe.ancestors() {
                let candidate = ancestor.join(&lib_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let workspace_root = manifest_dir.parent()?.parent()?;
        for profile in ["debug", "release"] {
            let candidate = workspace_root.join("target").join(profile).join(&lib_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    };

    if let Some(path) = locate() {
        return path;
    }

    let status = std::process::Command::new("cargo")
        .args(["build", "--lib", "-p", "a05777mc-example-plugin"])
        .status()
        .expect("failed to invoke cargo build --lib -p a05777mc-example-plugin");
    assert!(status.success(), "cargo build --lib -p a05777mc-example-plugin failed");

    locate().unwrap_or_else(|| panic!("could not locate {lib_name} after cargo build"))
}

/// Completes login and consumes the initial Play join sequence up through `PlayerPositionAndLook`,
/// returning all packets observed before/including `PlayerPositionAndLook`.
async fn login_and_consume_join(
    addr: std::net::SocketAddr,
    username: &str,
) -> anyhow::Result<(MockMcClient, Vec<PlayClientbound>)> {
    let mut client = MockMcClient::connect_and_login(addr, username).await?;
    let (pos_pkt, mut seen) = client
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then(|| pkt.clone())
        })
        .await?;
    seen.push(pos_pkt);
    Ok((client, seen))
}

#[tokio::test]
async fn status_ping_e2e() {
    // Part A: Verify localized default Chinese MOTD
    let default_cfg = base_test_config();
    let default_srv = start_ephemeral_server(default_cfg, false);
    let default_addr = default_srv.local_addr();
    let default_ping = MockMcClient::status_ping(
        default_addr,
        "play.a05777mc.test",
        default_addr.port(),
        42i64,
    )
    .await
    .expect("default status_ping failed");
    let default_motd = default_ping.response.description.to_plain_text();
    assert!(
        default_motd.contains("a05777MC") && default_motd.contains("全版本起床战争服务器"),
        "unexpected default Chinese MOTD: {default_motd}"
    );
    default_srv.shutdown();
    default_srv.wait_stopped().await;

    // Part B: Custom MOTD + max players + Ping/Pong payload parity
    let mut cfg = base_test_config();
    cfg.network.motd = "§aWelcome to §6a05777MC E2E".to_string();
    cfg.network.max_players = 77;

    let server = start_ephemeral_server(cfg, false);
    let addr = server.local_addr();

    let ping_nonce = 1_700_000_123_456i64;
    let res = MockMcClient::status_ping(addr, "play.a05777mc.test", addr.port(), ping_nonce)
        .await
        .expect("status_ping failed");

    assert_eq!(res.response.version.protocol, PROTOCOL_VERSION_1_8_9);
    assert_eq!(res.response.version.name, MC_VERSION_1_8_9);
    assert_eq!(res.response.players.max, 77);
    assert_eq!(res.response.players.online, 0);
    assert_eq!(res.response.description.to_plain_text(), "Welcome to a05777MC E2E");
    assert_eq!(res.pong_payload, ping_nonce);

    server.shutdown();
    server.wait_stopped().await;
}

#[tokio::test]
async fn direct_login_and_play_e2e() {
    let mut cfg = base_test_config();
    // Speed up tick rate (100 TPS => 10ms/tick) so the 200-tick KeepAlive challenge fires in ~2s.
    cfg.performance.tps = 100;
    cfg.network.compression_threshold = 256;

    let server = start_ephemeral_server(cfg, false);
    let addr = server.local_addr();

    let outcome = MockMcClient::login_direct(addr, "Steve", "127.0.0.1", addr.port())
        .await
        .expect("login_direct failed");
    let (uuid, username, mut client) = match outcome {
        LoginOutcome::Success {
            uuid,
            username,
            client,
        } => (uuid, username, *client),
        LoginOutcome::Disconnected(reason) => {
            panic!("expected login success, got disconnect: {}", reason.to_plain_text());
        }
    };

    assert_eq!(username, "Steve");
    assert_eq!(uuid, offline_uuid("Steve"));
    assert_eq!(client.compression_threshold(), Some(256));

    // Collect full join sequence through PlayerPositionAndLook
    let (pos_pkt, mut join_packets) = client
        .recv_until(PACKET_WAIT, false, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then(|| pkt.clone())
        })
        .await
        .expect("did not receive PlayerPositionAndLook");
    join_packets.push(pos_pkt);

    // 1. JoinGame
    assert!(join_packets.iter().any(|p| matches!(
        p,
        PlayClientbound::JoinGame {
            gamemode: GameMode::Survival,
            level_type,
            ..
        } if level_type == "flat"
    )));

    // 2. MC|Brand
    let brand_data = join_packets.iter().find_map(|p| match p {
        PlayClientbound::PluginMessage { channel, data } if channel == MC_BRAND_CHANNEL => {
            Some(data.clone())
        }
        _ => None,
    });
    let brand = decode_mc_brand(&brand_data.expect("missing MC|Brand PluginMessage"))
        .expect("invalid MC|Brand payload");
    assert_eq!(brand, "a05777MC 1.8.9");

    // 3. SpawnPosition
    assert!(join_packets
        .iter()
        .any(|p| matches!(p, PlayClientbound::SpawnPosition { .. })));

    // 4. ChunkData (Overworld FlatGenerator => 1 section (0x0001): 8192 + 2048 + 2048 + 256 = 12544 bytes)
    let chunk_pkt = join_packets.iter().find_map(|p| match p {
        PlayClientbound::ChunkData {
            primary_bit_mask,
            ground_up_continuous: true,
            data,
            ..
        } if *primary_bit_mask != 0 => Some((*primary_bit_mask, data.len())),
        _ => None,
    });
    let (mask, data_len) = chunk_pkt.expect("missing non-empty ChunkData in join sequence");
    assert_eq!(mask, 0x0001);
    assert_eq!(data_len, 12544);

    // 5. PlayerPositionAndLook (y=4.0 on flat world)
    let pos_look = join_packets.iter().find(|p| {
        matches!(
            p,
            PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 4.0).abs() < 1e-6
        )
    });
    assert!(pos_look.is_some(), "expected PlayerPositionAndLook at y=4.0");

    // 6. Tablist Header/Footer & KeepAlive echo + latency update
    let (tab_header, tab_footer) = if let Some((h, f)) = join_packets.iter().find_map(|p| match p {
        PlayClientbound::PlayerListHeaderAndFooter { header, footer } => {
            Some((header.to_plain_text(), footer.to_plain_text()))
        }
        _ => None,
    }) {
        (h, f)
    } else {
        let (hf, _) = client
            .recv_until(PACKET_WAIT, false, |pkt| match pkt {
                PlayClientbound::PlayerListHeaderAndFooter { header, footer } => {
                    Some((header.to_plain_text(), footer.to_plain_text()))
                }
                _ => None,
            })
            .await
            .expect("did not receive Chinese Tablist Header/Footer");
        hf
    };
    assert!(
        tab_header.contains("全版本服务器") && tab_footer.contains("祝你游戏愉快"),
        "unexpected tablist header/footer: {tab_header:?} / {tab_footer:?}"
    );

    let (ka_id, _) = client
        .recv_until(Duration::from_secs(5), false, |pkt| match pkt {
            PlayClientbound::KeepAlive { keep_alive_id } => Some(*keep_alive_id),
            _ => None,
        })
        .await
        .expect("timed out waiting for KeepAlive challenge");
    client.send_keep_alive(ka_id).await.unwrap();

    // Server broadcasts PlayerListItem(UpdateLatency) after processing KeepAlive echo
    client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::PlayerListItem(PlayerListAction::UpdateLatency(entries))
                if entries.iter().any(|(u, _)| *u == uuid) =>
            {
                Some(())
            }
            _ => None,
        })
        .await
        .expect("expected UpdateLatency after KeepAlive echo");

    // 7. Chat broadcast
    client.send_chat("Hello Protocol 47!").await.unwrap();
    let (chat_text, _) = client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("Hello Protocol 47!") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await
        .expect("did not receive echoed chat broadcast");
    assert!(chat_text.contains("<Steve> Hello Protocol 47!"));

    // 8. Built-in commands (Chinese replies): /version, /tps, /list, /help
    client.send_command("/version").await.unwrap();
    let (ver_text, _) = client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("核心协议 47") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await
        .expect("did not receive /version Chinese reply");
    assert!(ver_text.contains("1.8.9"));

    client.send_command("/tps").await.unwrap();
    let (tps_text, _) = client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("服务器实时 TPS：") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await
        .expect("did not receive /tps Chinese reply");
    assert!(tps_text.contains("服务器实时 TPS："));

    client.send_command("/list").await.unwrap();
    let (list_text, _) = client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("当前在线玩家") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await
        .expect("did not receive /list Chinese reply");
    assert!(list_text.contains("Steve"));

    client.send_command("/help").await.unwrap();
    let (help_text, _) = client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("a05777MC 服务器指令列表") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await
        .expect("did not receive /help Chinese reply");
    assert!(help_text.contains("a05777MC 服务器指令列表"));

    // 9. Clean disconnect
    client.disconnect().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.server_handle().online_players().len(), 0);

    server.shutdown();
    server.wait_stopped().await;
}

#[tokio::test]
async fn bungeecord_forwarding_e2e() {
    // Part A: Trusted 4-part handshake with skin properties + FML + direct rejection
    let mut cfg = base_test_config();
    cfg.bungeecord.enabled = true;
    cfg.bungeecord.trusted_proxies = vec!["127.0.0.1/32".to_string()];

    let server = start_ephemeral_server(cfg, false);
    let addr = server.local_addr();

    let forwarded_uuid = Uuid::parse_str("069a79f4-44e9-4726-a5be-fca90e38aaf5").unwrap();
    let props = vec![ProfileProperty {
        name: "textures".to_string(),
        value: "dGVzdA==".to_string(),
        signature: Some("c2ln".to_string()),
    }];

    // 1. 4-part forwarded handshake
    let outcome = MockMcClient::login_bungeecord_fields(
        addr,
        "Notch",
        "play.example.com",
        "198.51.100.42",
        forwarded_uuid,
        props.clone(),
        false,
    )
    .await
    .expect("login_bungeecord_fields failed");

    let (got_uuid, mut client) = match outcome {
        LoginOutcome::Success { uuid, client, .. } => (uuid, *client),
        LoginOutcome::Disconnected(r) => {
            panic!("expected 4-part BC login success, got disconnect: {}", r.to_plain_text());
        }
    };
    assert_eq!(got_uuid, forwarded_uuid);

    // Verify PlayerListItem(AddPlayer) carries exact textures property + signature
    let (add_entries, _) = client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries)) => {
                Some(entries.clone())
            }
            _ => None,
        })
        .await
        .expect("missing PlayerListItem::AddPlayer");

    let notch_entry = add_entries
        .iter()
        .find(|e| e.profile.uuid == forwarded_uuid)
        .expect("missing forwarded player in PlayerListItem");
    assert_eq!(notch_entry.profile.properties, props);

    // Verify PlayerSnapshot.bungee_forwarded == true and real IP 198.51.100.42
    let snap = server
        .server_handle()
        .get_player(forwarded_uuid)
        .expect("missing PlayerSnapshot");
    assert!(snap.bungee_forwarded);
    assert_eq!(
        snap.remote_addr.ip(),
        IpAddr::V4(Ipv4Addr::new(198, 51, 100, 42))
    );

    client.disconnect().await.unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    // 2. Forge / FML handshake (`host\0FML\0198.51.100.43\0<undashed-uuid>`) must be REJECTED
    //    when `forward_forge_fml` is left at its secure default (`false`)
    assert!(!server.server_handle().online_players().iter().any(|p| p.username == "jeb_"));
    let fml_uuid = Uuid::parse_str("853c80ef-3c37-49fd-aa49-938b674adae6").unwrap();
    let fml_hs = BungeeCordHandshake {
        server_host: "play.example.com".to_string(),
        client_ip: "198.51.100.43".to_string(),
        player_uuid: fml_uuid,
        properties: Vec::new(),
        is_fml: true,
    };
    let fml_denied = MockMcClient::login_bungeecord(addr, "jeb_", addr.port(), &fml_hs)
        .await
        .expect("FML BC login attempt errored");
    match fml_denied {
        LoginOutcome::Disconnected(reason) => {
            let txt = reason.to_plain_text();
            assert!(
                txt.contains("Forge/FML"),
                "unexpected FML reject reason when forward_forge_fml=false: {txt}"
            );
        }
        LoginOutcome::Success { .. } => {
            panic!("FML BC handshake must be rejected when forward_forge_fml=false");
        }
    }

    // 3. Direct/unforwarded handshake must be rejected when bungeecord.enabled = true
    let direct_outcome = MockMcClient::login_direct(addr, "DirectUser", "play.example.com", addr.port())
        .await
        .expect("direct login attempt errored");
    match direct_outcome {
        LoginOutcome::Disconnected(reason) => {
            let txt = reason.to_plain_text();
            assert!(
                txt.contains("未检测到有效的 BungeeCord IP 转发数据"),
                "unexpected direct reject reason: {txt}"
            );
        }
        LoginOutcome::Success { .. } => {
            panic!("direct unforwarded connection should have been rejected");
        }
    }

    server.shutdown();
    server.wait_stopped().await;

    // Part A2: Explicit `forward_forge_fml = true` allows `\0FML\0` forwarded handshakes
    let mut fml_cfg = base_test_config();
    fml_cfg.bungeecord.enabled = true;
    fml_cfg.bungeecord.trusted_proxies = vec!["127.0.0.1/32".to_string()];
    fml_cfg.bungeecord.forward_forge_fml = true;
    let fml_server = start_ephemeral_server(fml_cfg, false);
    let fml_addr = fml_server.local_addr();

    let fml_outcome = MockMcClient::login_bungeecord(fml_addr, "jeb_", fml_addr.port(), &fml_hs)
        .await
        .expect("FML BC login failed");
    let fml_client = match fml_outcome {
        LoginOutcome::Success { uuid, client, .. } => {
            assert_eq!(uuid, fml_uuid);
            *client
        }
        LoginOutcome::Disconnected(r) => {
            panic!(
                "expected FML BC login success when forward_forge_fml=true, got disconnect: {}",
                r.to_plain_text()
            );
        }
    };
    let fml_snap = fml_server.server_handle().get_player(fml_uuid).unwrap();
    assert!(fml_snap.bungee_forwarded);
    assert_eq!(
        fml_snap.remote_addr.ip(),
        IpAddr::V4(Ipv4Addr::new(198, 51, 100, 43))
    );
    fml_client.disconnect().await.unwrap();
    fml_server.shutdown();
    fml_server.wait_stopped().await;

    // Part B: Untrusted proxy IP (`trusted_proxies = ["10.0.0.1/32"]`, connecting from 127.0.0.1)
    let mut untrusted_cfg = base_test_config();
    untrusted_cfg.bungeecord.enabled = true;
    untrusted_cfg.bungeecord.trusted_proxies = vec!["10.0.0.1/32".to_string()];

    let untrusted_server = start_ephemeral_server(untrusted_cfg, false);
    let uaddr = untrusted_server.local_addr();

    let untrusted_outcome = MockMcClient::login_bungeecord_fields(
        uaddr,
        "Spoofer",
        "play.example.com",
        "198.51.100.99",
        forwarded_uuid,
        Vec::new(),
        false,
    )
    .await
    .expect("untrusted proxy login errored");
    match untrusted_outcome {
        LoginOutcome::Disconnected(reason) => {
            let txt = reason.to_plain_text();
            assert!(
                txt.contains("禁止直连后端子服"),
                "unexpected disconnect reason: {txt}"
            );
        }
        LoginOutcome::Success { .. } => {
            panic!("untrusted proxy connection should have been rejected");
        }
    }

    untrusted_server.shutdown();
    untrusted_server.wait_stopped().await;
}

#[tokio::test]
async fn bungeecord_plugin_messaging_e2e() {
    // Part A: Direct non-forwarded client without `a05777mc.command.bungee` must be denied `/bcinfo`
    // and `/hub lobby2`, and forged `"BungeeCord"` plugin messages must be silently dropped.
    let direct_cfg = base_test_config();
    let direct_server = start_ephemeral_server(direct_cfg, true);
    let direct_addr = direct_server.local_addr();

    let (mut direct_client, _) = login_and_consume_join(direct_addr, "DirectUser")
        .await
        .expect("direct login failed");

    direct_client.send_command("/bcinfo").await.unwrap();
    let (bc_denied, _) = direct_client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("a05777mc.command.bungee") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await
        .expect("unprivileged /bcinfo must return permission denied");
    assert!(bc_denied.contains("没有权限"));

    direct_client.send_command("/hub lobby2").await.unwrap();
    let (hub_denied, _) = direct_client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("a05777mc.command.bungee") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await
        .expect("unprivileged /hub lobby2 must return permission denied");
    assert!(hub_denied.contains("没有权限"));

    let forged_resp = BungeeCordPluginMessage::GetServerResponse {
        server: "forged-backend".to_string(),
    }
    .encode()
    .unwrap();
    direct_client
        .send_plugin_message(BUNGEECORD_CHANNEL, forged_resp)
        .await
        .unwrap();
    let after_forged = direct_client
        .collect_for(Duration::from_millis(180), true)
        .await
        .unwrap();
    assert!(
        !after_forged.iter().any(|pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. } => {
                message.to_plain_text().contains("forged-backend")
            }
            _ => false,
        }),
        "non-forwarded client's BungeeCord plugin message must be dropped"
    );

    direct_client.disconnect().await.unwrap();
    direct_server.shutdown();
    direct_server.wait_stopped().await;

    // Part B: Trusted BungeeCord-forwarded client with `a05777mc.command.bungee` works end-to-end
    let mut cfg = base_test_config();
    cfg.bungeecord.enabled = true;
    cfg.bungeecord.trusted_proxies = vec!["127.0.0.1/32".to_string()];
    let server = start_ephemeral_server(cfg, true);
    let addr = server.local_addr();

    let forwarded_uuid = Uuid::parse_str("069a79f4-44e9-4726-a5be-fca90e38aaf5").unwrap();
    let outcome = MockMcClient::login_bungeecord_fields(
        addr,
        "BungeeUser",
        "play.example.com",
        "198.51.100.55",
        forwarded_uuid,
        Vec::new(),
        false,
    )
    .await
    .expect("forwarded login failed");
    let mut client = match outcome {
        LoginOutcome::Success { uuid, client, .. } => {
            assert_eq!(uuid, forwarded_uuid);
            *client
        }
        LoginOutcome::Disconnected(r) => {
            panic!("expected forwarded login success, got: {}", r.to_plain_text());
        }
    };
    client
        .recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await
        .expect("missing PlayerPositionAndLook for forwarded client");

    server
        .permission_manager()
        .grant_permission(forwarded_uuid, "a05777mc.command.bungee");

    // 1. `/hub lobby2` -> client/proxy receives PluginMessage("BungeeCord") with Java UTF bytes for Connect + "lobby2"
    client.send_command("/hub lobby2").await.unwrap();
    let (connect_raw, _) = client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::PluginMessage { channel, data } if channel == BUNGEECORD_CHANNEL => {
                Some(data.clone())
            }
            _ => None,
        })
        .await
        .expect("did not receive BungeeCord Connect plugin message");
    assert_eq!(
        connect_raw,
        [
            0x00, 0x07, b'C', b'o', b'n', b'n', b'e', b'c', b't', // Java UTF "Connect"
            0x00, 0x06, b'l', b'o', b'b', b'b', b'y', b'2', // Java UTF "lobby2"
        ]
    );
    let connect_msg = BungeeCordPluginMessage::decode_request(&connect_raw)
        .expect("valid BungeeCord Connect request");
    assert_eq!(
        connect_msg,
        BungeeCordPluginMessage::Connect {
            server: "lobby2".to_string(),
        }
    );

    // 2. `/bcinfo` -> proxy receives GetServer and GetServers
    client.send_command("/bcinfo").await.unwrap();
    let mut saw_get_server = false;
    let mut saw_get_servers = false;
    client
        .recv_until(PACKET_WAIT, true, |pkt| {
            if let PlayClientbound::PluginMessage { channel, data } = pkt {
                if channel == BUNGEECORD_CHANNEL {
                    if let Ok(req) = BungeeCordPluginMessage::decode_request(data) {
                        match req {
                            BungeeCordPluginMessage::GetServerRequest => saw_get_server = true,
                            BungeeCordPluginMessage::GetServersRequest => saw_get_servers = true,
                            _ => {}
                        }
                    }
                }
            }
            (saw_get_server && saw_get_servers).then_some(())
        })
        .await
        .expect("did not receive both GetServer and GetServers requests");

    // 3. Proxy sends simulated BungeeCord response (GetServer -> "survival-1") over PlayServerbound::PluginMessage
    let resp_bytes = BungeeCordPluginMessage::GetServerResponse {
        server: "survival-1".to_string(),
    }
    .encode()
    .unwrap();
    client
        .send_plugin_message(BUNGEECORD_CHANNEL, resp_bytes)
        .await
        .unwrap();

    // ExamplePlugin listens to PluginMessageEvent and replies to the player with the current server name
    let (reply, _) = client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("survival-1") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await
        .expect("ExamplePlugin did not receive/handle simulated BungeeCord response");
    assert!(reply.contains("当前 BungeeCord 子服：survival-1"));

    client.disconnect().await.unwrap();
    server.shutdown();
    server.wait_stopped().await;
}

#[tokio::test]
async fn multiplayer_sync_e2e() {
    let cfg = base_test_config();
    let server = start_ephemeral_server(cfg, false);
    let addr = server.local_addr();

    // 1. Alice joins first
    let (mut alice, _) = login_and_consume_join(addr, "Alice")
        .await
        .expect("Alice join failed");
    let alice_uuid = alice.uuid().unwrap();

    // 2. Bob joins while Alice is online
    let (mut bob, bob_join_pkts) = login_and_consume_join(addr, "Bob")
        .await
        .expect("Bob join failed");
    let bob_uuid = bob.uuid().unwrap();

    // Bob's join packets include PlayerListItem(AddPlayer) for both Bob and Alice
    assert!(bob_join_pkts.iter().any(|p| matches!(
        p,
        PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries))
            if entries.iter().any(|e| e.profile.uuid == alice_uuid)
    )));

    // Bob receives SpawnPlayer for Alice (verify fixed-point coords and non-empty metadata!)
    let (alice_eid, _) = bob
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::SpawnPlayer {
                entity_id,
                player_uuid,
                x,
                y,
                z,
                metadata,
                ..
            } if *player_uuid == alice_uuid => {
                assert!(*y > 0, "expected positive fixed-point Y, got {y}");
                assert_eq!(*x, 16); // floor(0.5 * 32)
                assert_eq!(*z, 16);
                assert!(!metadata.is_empty(), "SpawnPlayer metadata must be non-empty");
                Some(*entity_id)
            }
            _ => None,
        })
        .await
        .expect("Bob did not receive SpawnPlayer for Alice");

    // Alice receives PlayerListItem(AddPlayer), SpawnPlayer, and Chinese join broadcast for Bob
    let mut alice_saw_bob_tab = false;
    let mut alice_saw_bob_spawn = false;
    let mut alice_saw_bob_join_chat = false;
    alice
        .recv_until(PACKET_WAIT, true, |pkt| {
            match pkt {
                PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries))
                    if entries.iter().any(|e| e.profile.uuid == bob_uuid) =>
                {
                    alice_saw_bob_tab = true;
                }
                PlayClientbound::SpawnPlayer {
                    player_uuid,
                    metadata,
                    ..
                } if *player_uuid == bob_uuid => {
                    assert!(!metadata.is_empty());
                    alice_saw_bob_spawn = true;
                }
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("Bob 加入了服务器") =>
                {
                    alice_saw_bob_join_chat = true;
                }
                _ => {}
            }
            (alice_saw_bob_tab && alice_saw_bob_spawn && alice_saw_bob_join_chat).then_some(())
        })
        .await
        .expect("Alice did not receive AddPlayer + SpawnPlayer + join broadcast for Bob");

    // 3. Alice moves -> Bob receives movement packet
    alice.send_position(1.5, 4.0, 0.5, true).await.unwrap();
    bob.recv_until(PACKET_WAIT, true, |pkt| match pkt {
        PlayClientbound::EntityRelativeMove {
            entity_id,
            delta_x,
            ..
        } if *entity_id == alice_eid && *delta_x == 32 => Some(()),
        PlayClientbound::EntityTeleport { entity_id, x, .. }
            if *entity_id == alice_eid && *x == 48 =>
        {
            Some(())
        }
        _ => None,
    })
    .await
    .expect("Bob did not receive movement packet for Alice");

    // 4. Alice sends chat -> Bob receives chat
    alice.send_chat("Hi Bob!").await.unwrap();
    bob.recv_until(PACKET_WAIT, true, |pkt| match pkt {
        PlayClientbound::ChatMessage { message, .. }
            if message.to_plain_text().contains("<Alice> Hi Bob!") =>
        {
            Some(())
        }
        _ => None,
    })
    .await
    .expect("Bob did not receive Alice's chat message");

    // 5. Alice places a stone block at (3, 4, 3) (against (3, 3, 3) Up face) -> Bob receives BlockChange
    assert!(server
        .server_handle()
        .set_player_slot(alice_uuid, 36, Some(ItemStack::new(block::STONE as i16, 1, 0))));
    alice.send_held_item_change(0).await.unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    let against = BlockPos::new(3, 3, 3);
    let placed_pos = BlockPos::new(3, 4, 3);
    alice
        .place_block_at(against, Direction::Up.to_u8() as i8, block::STONE as i16, 0)
        .await
        .unwrap();
    bob.recv_until(PACKET_WAIT, true, |pkt| match pkt {
        PlayClientbound::BlockChange {
            location,
            block_state,
        } if *location == placed_pos && block_state.block_id() == block::STONE => Some(()),
        _ => None,
    })
    .await
    .expect("Bob did not receive BlockChange for Alice's placement");

    // Alice breaks (3, 4, 3) (Survival mode => status = 2) -> Bob receives BlockChange(AIR)
    alice
        .send_digging(2, placed_pos, Direction::Up.to_u8())
        .await
        .unwrap();
    bob.recv_until(PACKET_WAIT, true, |pkt| match pkt {
        PlayClientbound::BlockChange {
            location,
            block_state,
        } if *location == placed_pos && block_state.is_air() => Some(()),
        _ => None,
    })
    .await
    .expect("Bob did not receive BlockChange(AIR) for Alice's break");

    // 6. Alice disconnects -> Bob receives DestroyEntities, PlayerListItem(RemovePlayer), and quit broadcast
    alice.disconnect().await.unwrap();
    let mut bob_saw_destroy = false;
    let mut bob_saw_remove = false;
    let mut bob_saw_quit_chat = false;
    bob.recv_until(PACKET_WAIT, true, |pkt| {
        match pkt {
            PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&alice_eid) => {
                bob_saw_destroy = true;
            }
            PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids))
                if uuids.contains(&alice_uuid) =>
            {
                bob_saw_remove = true;
            }
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("Alice 离开了服务器") =>
            {
                bob_saw_quit_chat = true;
            }
            _ => {}
        }
        (bob_saw_destroy && bob_saw_remove && bob_saw_quit_chat).then_some(())
    })
    .await
    .expect("Bob did not receive DestroyEntities + RemovePlayer + quit broadcast when Alice disconnected");

    bob.disconnect().await.unwrap();
    server.shutdown();
    server.wait_stopped().await;
}

#[tokio::test]
async fn plugin_system_and_dynamic_cdylib_e2e() {
    // Part A: Static ExamplePlugin + BlockBreakEvent cancellation on y == 0 bedrock
    let cfg = base_test_config();
    let server = start_ephemeral_server(cfg, true);
    let addr = server.local_addr();

    let (mut client, _) = login_and_consume_join(addr, "Miner")
        .await
        .expect("Miner login failed");

    // Try digging bedrock at (0, 0, 0) in Survival mode (status = 2)
    let bedrock_pos = BlockPos::new(0, 0, 0);
    client
        .send_digging(2, bedrock_pos, Direction::Up.to_u8())
        .await
        .unwrap();

    let mut saw_revert = false;
    let mut saw_warning = false;
    client
        .recv_until(PACKET_WAIT, true, |pkt| {
            match pkt {
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == bedrock_pos && block_state.block_id() == block::BEDROCK => {
                    saw_revert = true;
                }
                PlayClientbound::ChatMessage { message, .. }
                    if message
                        .to_plain_text()
                        .contains("基岩层受保护，无法破坏！") =>
                {
                    saw_warning = true;
                }
                _ => {}
            }
            (saw_revert && saw_warning).then_some(())
        })
        .await
        .expect("expected bedrock revert BlockChange + warning chat");

    assert_eq!(
        server.world().get_block(bedrock_pos).block_id(),
        block::BEDROCK
    );

    client.disconnect().await.unwrap();
    server.shutdown();
    server.wait_stopped().await;

    // Part B: Dynamic `.so` plugin loading from temp plugins/ directory
    let cdylib_src = find_or_build_example_cdylib();
    let plugins_dir = tempfile::tempdir().unwrap();
    let cdylib_dst = plugins_dir
        .path()
        .join(cdylib_src.file_name().expect("cdylib filename"));
    std::fs::copy(&cdylib_src, &cdylib_dst).unwrap();

    let mut dyn_cfg = base_test_config();
    dyn_cfg.plugins.enabled = true;
    dyn_cfg.plugins.directory = plugins_dir.path().to_string_lossy().into_owned();

    // Note: Do NOT pass .with_plugin(ExamplePlugin) — must load dynamically from `.so`!
    let dyn_server = ServerBuilder::new(dyn_cfg)
        .without_disk_persistence()
        .build()
        .expect("dynamic ServerBuilder::build failed")
        .start()
        .expect("dynamic Server::start failed");

    let loaded = dyn_server.server_handle().loaded_plugins();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, "a05777mc-example-plugin");
    assert_eq!(loaded[0].api_version, PLUGIN_API_VERSION);

    let dyn_addr = dyn_server.local_addr();
    let (mut dyn_client, _) = login_and_consume_join(dyn_addr, "DynPlayer")
        .await
        .expect("dynamic server login failed");

    // Verify `/welcome` command registered by dynamic `.so`
    dyn_client.send_command("/welcome LiveSO").await.unwrap();
    let (welcome_reply, _) = dyn_client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("[a05777MC] LiveSO") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await
        .expect("did not receive /welcome reply from dynamic .so plugin");
    assert_eq!(welcome_reply, "[a05777MC] LiveSO");

    // Verify `/hub` registered by dynamic `.so`:
    // - Unprivileged `/hub` connects to `"lobby"`
    dyn_client.send_command("/hub").await.unwrap();
    let (lobby_req, _) = dyn_client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::PluginMessage { channel, data } if channel == BUNGEECORD_CHANNEL => {
                Some(BungeeCordPluginMessage::decode_request(data).unwrap())
            }
            _ => None,
        })
        .await
        .expect("did not receive BungeeCord PluginMessage from unprivileged dynamic .so /hub");
    assert_eq!(
        lobby_req,
        BungeeCordPluginMessage::Connect {
            server: "lobby".to_string(),
        }
    );

    // - Unprivileged `/hub survival2` is denied
    dyn_client.send_command("/hub survival2").await.unwrap();
    let (denied_msg, _) = dyn_client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("a05777mc.command.bungee") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await
        .expect("unprivileged /hub survival2 must be denied");
    assert!(denied_msg.contains("没有权限"));

    // - Grant `a05777mc.command.bungee` and verify `/hub survival2` emits Connect("survival2")
    let dyn_uuid = dyn_client.uuid().expect("dyn_client uuid");
    dyn_server
        .permission_manager()
        .grant_permission(dyn_uuid, "a05777mc.command.bungee");
    dyn_client.send_command("/hub survival2").await.unwrap();
    let (bungee_req, _) = dyn_client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::PluginMessage { channel, data } if channel == BUNGEECORD_CHANNEL => {
                Some(BungeeCordPluginMessage::decode_request(data).unwrap())
            }
            _ => None,
        })
        .await
        .expect("did not receive BungeeCord PluginMessage from dynamic .so /hub survival2");
    assert_eq!(
        bungee_req,
        BungeeCordPluginMessage::Connect {
            server: "survival2".to_string(),
        }
    );

    dyn_client.disconnect().await.unwrap();
    dyn_server.shutdown();
    dyn_server.wait_stopped().await;
}

#[tokio::test]
async fn anvil_persistence_e2e() {
    let world_dir = tempfile::tempdir().unwrap();
    let target_pos = BlockPos::new(2, 4, 2);

    // Boot server #1 with disk persistence pointing to `world_dir`
    {
        let cfg1 = base_test_config();
        let server1 = ServerBuilder::new(cfg1)
            .with_world_dir(world_dir.path())
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr1 = server1.local_addr();

        let (mut client1, _) = login_and_consume_join(addr1, "Builder")
            .await
            .expect("Builder login failed");
        let builder_uuid = client1.uuid().unwrap();
        server1.permission_manager().add_op(builder_uuid);

        // Place diamond block (57) at (2, 4, 2) via `/setblock` AND also place another block via packet
        client1
            .send_command("/setblock 2 4 2 diamond_block")
            .await
            .unwrap();
        client1
            .recv_until(PACKET_WAIT, true, |pkt| match pkt {
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == target_pos && block_state.block_id() == block::DIAMOND_BLOCK => {
                    Some(())
                }
                _ => None,
            })
            .await
            .expect("did not receive diamond_block BlockChange");

        // Also place a gold block at (3, 4, 2) via PlayerBlockPlacement
        assert!(server1.server_handle().set_player_slot(
            builder_uuid,
            36,
            Some(ItemStack::new(block::GOLD_BLOCK as i16, 1, 0)),
        ));
        client1.send_held_item_change(0).await.unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        let gold_pos = BlockPos::new(3, 4, 2);
        client1
            .place_block_at(
                BlockPos::new(3, 3, 2),
                Direction::Up.to_u8() as i8,
                block::GOLD_BLOCK as i16,
                0,
            )
            .await
            .unwrap();
        client1
            .recv_until(PACKET_WAIT, true, |pkt| match pkt {
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == gold_pos && block_state.block_id() == block::GOLD_BLOCK => {
                    Some(())
                }
                _ => None,
            })
            .await
            .expect("did not receive gold_block BlockChange");

        // Trigger `/save-all`
        client1.send_command("/save-all").await.unwrap();
        client1
            .recv_until(PACKET_WAIT, true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("已保存所有世界区块数据") =>
                {
                    Some(())
                }
                _ => None,
            })
            .await
            .expect("did not receive /save-all Chinese confirmation");

        client1.disconnect().await.unwrap();
        server1.shutdown();
        server1.wait_stopped().await;
    }

    // Confirm `.mca` region file was written on disk
    let mca_path = Path::new(world_dir.path()).join("region").join("r.0.0.mca");
    assert!(mca_path.is_file(), "expected Anvil file {}", mca_path.display());

    // Boot server #2 pointing at the SAME `world_dir`
    let cfg2 = base_test_config();
    let server2 = ServerBuilder::new(cfg2)
        .with_world_dir(world_dir.path())
        .without_dynamic_plugins()
        .build()
        .unwrap()
        .start()
        .unwrap();

    assert_eq!(
        server2.world().get_block(target_pos),
        BlockState::new(block::DIAMOND_BLOCK, 0)
    );
    assert_eq!(
        server2.world().get_block(BlockPos::new(3, 4, 2)),
        BlockState::new(block::GOLD_BLOCK, 0)
    );

    // Also verify a fresh client logging into server #2 receives valid chunk data loaded from `.mca`
    let (client2, join2) = login_and_consume_join(server2.local_addr(), "Inspector")
        .await
        .expect("Inspector login failed");
    assert!(join2.iter().any(|p| matches!(
        p,
        PlayClientbound::ChunkData {
            chunk_x: 0,
            chunk_z: 0,
            primary_bit_mask: 0x0001,
            data,
            ..
        } if data.len() == 12544
    )));

    client2.disconnect().await.unwrap();
    server2.shutdown();
    server2.wait_stopped().await;
}
