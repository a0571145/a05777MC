//! Comprehensive real-TCP adversarial & security audit-remediation E2E test suite
//! covering protocol DoS/auth hardening, core-server & anticheat exploits, live all-6
//! dynamic `.so` `cdylib` stress + BedWars/Addons/Lobby anti-exploit guarantees, and
//! multi-version (`1.8.9`, `1.12.2`, `1.20.6`, `1.21.5`, `26.3`, `26.4`) wire fixes.

use anyhow::{bail, Context};
use a05777mc_bedwars_api::{ArenaConfig, BedwarsApi, ForgeRatesOverride, PartyHook};
use a05777mc_integration_tests::multiversion_codec::decode_play_clientbound;
use a05777mc_integration_tests::MockMcClient;
use a05777mc_plugin::{
    AnticheatViolationEvent, DamageCause, EventPriority, PluginMessageEvent, ServerHandle,
};
use a05777mc_protocol::multiversion::generated::data_component_name_to_id;
use a05777mc_protocol::multiversion::nbt_text::{read_compound_entries, NbtValue};
use a05777mc_protocol::multiversion::{
    read_versioned_position, translate_item_id, ConfigClientbound, ConfigServerbound,
    LoginAcknowledged, ProtocolVersion, RegistryDataPayload, VersionTranslator,
};
use a05777mc_protocol::{
    BungeeCordPluginMessage, HandshakingServerbound, MinecraftStream, NextState, PacketReader,
    PacketWriter, PlayClientbound, TeamMode, UseEntityAction, BUNGEECORD_CHANNEL,
};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    offline_uuid, AnticheatConfig, BlockPos, BlockState, ChatColor, ChatComponent, Direction,
    GameMode, ItemStack, Location, MultiVersionConfig, ServerConfig,
};
use a05777mc_world::{block, ChunkBlockEntity};
use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use uuid::Uuid;

const PACKET_WAIT: Duration = Duration::from_secs(5);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn multiversion_server_config(anticheat_enabled: bool) -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.network.compression_threshold = 256;
    cfg.world.level_type = "flat".to_string();
    cfg.world.gamemode = GameMode::Survival;
    cfg.world.view_distance = 2;
    cfg.plugins.enabled = false;
    cfg.anticheat = AnticheatConfig {
        enabled: anticheat_enabled,
        auto_kick_enabled: false,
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

fn start_flat_server(cfg: ServerConfig) -> anyhow::Result<RunningServer> {
    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .build()?
        .start()?;
    Ok(server)
}

async fn login_ready(
    addr: SocketAddr,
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

async fn wait_player_offline(handle: &Arc<dyn ServerHandle>, uuid: Uuid, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if handle.get_player(uuid).is_none() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    handle.get_player(uuid).is_none()
}

async fn teleport_and_confirm_exact(
    handle: &Arc<dyn ServerHandle>,
    client: &mut MockMcClient,
    uuid: Uuid,
    dest: Location,
) -> anyhow::Result<()> {
    handle.teleport_player(uuid, dest)?;
    let (tp_id, _) = client
        .recv_until_with_meta(PACKET_WAIT, true, |d| match d.packet {
            PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                if (x - dest.x).abs() < 0.5
                    && (y - dest.y).abs() < 0.5
                    && (z - dest.z).abs() < 0.5 =>
            {
                Some(d.teleport_id)
            }
            _ => None,
        })
        .await?;
    if let Some(tid) = tp_id {
        client.send_confirm_teleport(tid).await?;
    }
    client
        .send_position_and_look(dest.x, dest.y, dest.z, dest.yaw, dest.pitch, dest.on_ground)
        .await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    Ok(())
}

/// Builds a `1.21.5` (`770`) `can_place_on` mutual-recursion component payload nested `depth` levels.
fn encode_nested_can_place_on_1_21_5(w: &mut PacketWriter, can_place_on_id: i32, depth: usize) {
    // can_place_on: VarInt(count = 1), 1 BlockPredicate
    w.write_varint(1);
    w.write_bool(false); // has_blocks = false
    w.write_bool(false); // has_properties = false
    w.write_bool(false); // has_nbt = false
    if depth > 0 {
        // 1.21.5+ DataComponentMatchers: exact_cnt = 1 -> recursive can_place_on component
        w.write_varint(1);
        w.write_varint(can_place_on_id);
        encode_nested_can_place_on_1_21_5(w, can_place_on_id, depth - 1);
    } else {
        w.write_varint(0);
    }
    w.write_varint(0); // partial_cnt = 0
}

/// Completes 1.20.6 login + LoginAcknowledged and stops at Stage 1 Configuration (right after
/// receiving `ClientboundKnownPacks`).
async fn enter_stage1_config_1_20_6(
    addr: SocketAddr,
    username: &str,
) -> anyhow::Result<MinecraftStream<TcpStream>> {
    let ver = ProtocolVersion::V1_20_6;
    let tcp = TcpStream::connect(addr).await?;
    let mut stream = MinecraftStream::new(tcp);
    stream
        .write_packet(&HandshakingServerbound::Handshake {
            protocol_version: ver.protocol,
            server_address: "127.0.0.1".to_string(),
            server_port: addr.port(),
            next_state: NextState::Login,
        })
        .await?;

    let mut start = PacketWriter::new();
    start.write_string(username);
    start.write_uuid(&offline_uuid(username));
    stream.write_raw_packet(0x00, start.as_slice()).await?;

    let mut pending_compression: Option<i32> = None;
    loop {
        let (pkt_id, payload) =
            tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
        if pkt_id == 0x03 {
            let mut r = PacketReader::new(&payload);
            let th = r.read_varint()?;
            if ver.uses_26_4_deferred_connection_options() {
                pending_compression = Some(th);
            } else {
                stream.set_compression(th);
            }
        } else if pkt_id == 0x02 {
            break;
        } else {
            bail!("unexpected Login packet 0x{pkt_id:02X} for {username}");
        }
    }

    stream
        .write_raw_packet(LoginAcknowledged::packet_id(), &[])
        .await?;
    if let Some(th) = pending_compression {
        stream.set_compression(th);
    }

    loop {
        let (cid, cpayload) =
            tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
        if matches!(
            ConfigClientbound::decode(cid, &cpayload, ver)?,
            ConfigClientbound::ClientboundKnownPacks { .. }
        ) {
            break;
        }
    }

    Ok(stream)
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
    panic!("missing compiled cdylib {lib_name}");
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
        handle.set_block_in(world, below, BlockState::new(block::STONE, 0));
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

// ============================================================================
// 1. Adversarial Protocol DoS, Configuration State Machine & Auth Fail-Closed
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn adversarial_protocol_dos_and_auth_e2e() -> anyhow::Result<()> {
    // ------------------------------------------------------------------------
    // 1A. `online_mode = true` with NO auth provider -> fail-closed EncryptionRequest(should_authenticate = true)
    // ------------------------------------------------------------------------
    {
        let mut online_cfg = multiversion_server_config(false);
        online_cfg.network.online_mode = true;
        // Deliberately do NOT attach `.with_auth_provider(...)`
        let online_srv = start_flat_server(online_cfg)?;
        let online_addr = online_srv.local_addr();

        let tcp = TcpStream::connect(online_addr).await?;
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: ProtocolVersion::V1_21_4.protocol,
                server_address: "127.0.0.1".to_string(),
                server_port: online_addr.port(),
                next_state: NextState::Login,
            })
            .await?;

        let mut start = PacketWriter::new();
        start.write_string("OnlineFailClosed");
        start.write_uuid(&Uuid::new_v4());
        stream.write_raw_packet(0x00, start.as_slice()).await?;

        let (req_id, req_payload) =
            tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
        assert_eq!(
            req_id, 0x01,
            "online_mode=true must emit Login EncryptionRequest (0x01)"
        );
        let mut r = PacketReader::new(&req_payload);
        let _server_id = r.read_string()?;
        let pub_der = r.read_byte_array()?;
        let verify_token = r.read_byte_array()?;
        assert!(!pub_der.is_empty());
        assert!(!verify_token.is_empty());
        let should_authenticate = r.read_bool()?;
        assert!(
            should_authenticate,
            "online_mode=true without auth provider MUST set should_authenticate=true"
        );

        // Attempting to bypass auth via forged LoginAcknowledged (0x03) or bogus EncryptionResponse (0x01)
        // must fail cleanly and never admit the player.
        stream
            .write_raw_packet(LoginAcknowledged::packet_id(), &[])
            .await?;
        let after = tokio::time::timeout(Duration::from_secs(2), stream.read_raw_packet()).await;
        if let Ok(Ok((pkt_id, _))) = after {
            assert_eq!(
                pkt_id, 0x00,
                "forged LoginAcknowledged during auth must only yield LoginDisconnect (0x00)"
            );
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            online_srv.server_handle().online_players().is_empty(),
            "unauthenticated client must never bypass online_mode=true"
        );

        online_srv.shutdown();
        online_srv.wait_stopped().await;
    }

    // ------------------------------------------------------------------------
    // 1B–1G. Shared multi-version server with bystander 1.8.9 client
    // ------------------------------------------------------------------------
    let cfg = multiversion_server_config(false);
    let server = start_flat_server(cfg)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let bungee_events_seen = Arc::new(AtomicUsize::new(0));
    {
        let counter = Arc::clone(&bungee_events_seen);
        server.plugin_events().register::<PluginMessageEvent, _>(
            "audit-bungee-drop-spy",
            EventPriority::Monitor,
            move |ev| {
                if ev.channel.eq_ignore_ascii_case("BungeeCord")
                    || ev.channel.eq_ignore_ascii_case("bungeecord:main")
                {
                    counter.fetch_add(1, Ordering::SeqCst);
                }
            },
        );
    }

    let (mut bystander, _) = login_ready(addr, ProtocolVersion::V1_8_9, "Bystander").await?;
    let bystander_uuid = bystander.uuid().expect("bystander uuid");

    // 1B. 1.21.5 Survival player sends deeply nested `can_place_on` mutual-recursion SetCreativeModeSlot (depth 24 > 20)
    {
        let (mut attacker_215, _) = login_ready(addr, ProtocolVersion::V1_21_5, "Recurse215").await?;
        let attacker_uuid = attacker_215.uuid().expect("215 uuid");

        let ver = ProtocolVersion::V1_21_5;
        let can_place_on_id = data_component_name_to_id(ver.protocol, "can_place_on")
            .expect("1.21.5 can_place_on id");
        let mut comp_body = PacketWriter::new();
        encode_nested_can_place_on_1_21_5(&mut comp_body, can_place_on_id, 24);

        let mut slot_pkt = PacketWriter::new();
        slot_pkt.write_i16(36); // slot
        slot_pkt.write_varint(1); // count
        slot_pkt.write_varint(translate_item_id(1, 0, ver)); // stone
        slot_pkt.write_varint(1); // added_count
        slot_pkt.write_varint(0); // removed_count
        slot_pkt.write_varint(can_place_on_id);
        slot_pkt.write_byte_array(comp_body.as_slice()); // 1.21.5 UntrustedSlot length-prefixed

        attacker_215
            .send_raw_play(ver.serverbound_ids().creative_inventory_action, slot_pkt.as_slice())
            .await?;

        assert!(
            wait_player_offline(&handle, attacker_uuid, Duration::from_secs(3)).await,
            "1.21.5 deeply nested can_place_on DoS sender must be rejected & disconnected cleanly"
        );
        let _ = attacker_215.disconnect().await;

        // Verify bystander 1.8.9 player stays completely healthy & continues chatting
        bystander.send_chat("alive_after_can_place_on").await?;
        bystander
            .recv_until(PACKET_WAIT, true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("alive_after_can_place_on") =>
                {
                    Some(())
                }
                _ => None,
            })
            .await
            .context("bystander chat failed after 1.21.5 recursion DoS")?;
    }

    // 1C. 1.20.6 Survival player sends SetCreativeModeSlot with `custom_name` NBT TAG_List of 500,000 empty TAG_Compounds
    {
        let (mut attacker_206, _) = login_ready(addr, ProtocolVersion::V1_20_6, "NbtBomb206").await?;
        let attacker_uuid = attacker_206.uuid().expect("206 uuid");
        assert!(
            attacker_206.compression_threshold().is_some(),
            "compression should be active so the 500k TAG_List compresses tiny on the wire"
        );

        let ver = ProtocolVersion::V1_20_6;
        let custom_name_id =
            data_component_name_to_id(ver.protocol, "custom_name").expect("1.20.6 custom_name id");

        let mut slot_pkt = PacketWriter::new();
        slot_pkt.write_i16(36); // slot
        slot_pkt.write_varint(1); // count
        slot_pkt.write_varint(translate_item_id(1, 0, ver)); // stone
        slot_pkt.write_varint(1); // added_count
        slot_pkt.write_varint(0); // removed_count
        slot_pkt.write_varint(custom_name_id);
        // Anonymous network NBT compound: { "extra": [ {}, {}, ... x500_000 ] }
        slot_pkt.write_u8(0x0A); // TAG_Compound (anonymous network root)
        slot_pkt.write_u8(0x09); // TAG_List
        slot_pkt.write_u16(5);
        slot_pkt.write_bytes(b"extra");
        slot_pkt.write_u8(0x0A); // element type = TAG_Compound
        slot_pkt.write_i32(500_000);
        slot_pkt.write_bytes(&vec![0x00u8; 500_000]); // 500,000 empty TAG_Compounds
        slot_pkt.write_u8(0x00); // end root compound

        attacker_206
            .send_raw_play(ver.serverbound_ids().creative_inventory_action, slot_pkt.as_slice())
            .await?;

        assert!(
            wait_player_offline(&handle, attacker_uuid, Duration::from_secs(3)).await,
            "1.20.6 500k TAG_Compound custom_name NBT bomb must be rejected without OOM"
        );
        let _ = attacker_206.disconnect().await;

        bystander.send_chat("alive_after_nbt_bomb").await?;
        bystander
            .recv_until(PACKET_WAIT, true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("alive_after_nbt_bomb") =>
                {
                    Some(())
                }
                _ => None,
            })
            .await
            .context("bystander chat failed after 1.20.6 NBT bomb")?;
    }

    // 1D. 1.20.6 client in Configuration phase sends ServerboundKnownPacks with count = 100_000 -> disconnected cleanly
    {
        let ver = ProtocolVersion::V1_20_6;
        let mut cfg_stream = enter_stage1_config_1_20_6(addr, "KnownPacksFlood").await?;
        let mut bad_packs = PacketWriter::new();
        bad_packs.write_varint(100_000);
        // 1.20.6 ServerboundKnownPacks packet ID is 0x07
        cfg_stream
            .write_raw_packet(0x07, bad_packs.as_slice())
            .await?;

        let resp = tokio::time::timeout(Duration::from_secs(3), cfg_stream.read_raw_packet()).await;
        match resp {
            Ok(Ok((cid, cpayload))) => {
                assert!(
                    matches!(
                        ConfigClientbound::decode(cid, &cpayload, ver)?,
                        ConfigClientbound::Disconnect { .. }
                    ),
                    "ServerboundKnownPacks count=100_000 must disconnect, got pkt 0x{cid:02X}"
                );
            }
            Ok(Err(_)) => {
                // Clean EOF / disconnect from server decoding error
            }
            Err(_) => bail!("timed out waiting for server disconnect on count=100_000 KnownPacks"),
        }
        assert!(
            handle
                .get_player(offline_uuid("KnownPacksFlood"))
                .is_none(),
            "KnownPacksFlood must never enter Play state"
        );
    }

    // 1E. 1.20.6 client in Configuration phase sends premature Stage-1 AcknowledgeFinishConfiguration -> ConfigDisconnect
    {
        let ver = ProtocolVersion::V1_20_6;
        let mut cfg_stream = enter_stage1_config_1_20_6(addr, "EarlyAck206").await?;
        let (ack_id, ack_payload) = ConfigServerbound::AcknowledgeFinishConfiguration.encode(ver);
        cfg_stream.write_raw_packet(ack_id, &ack_payload).await?;

        let (cid, cpayload) =
            tokio::time::timeout(Duration::from_secs(3), cfg_stream.read_raw_packet()).await??;
        assert!(
            matches!(
                ConfigClientbound::decode(cid, &cpayload, ver)?,
                ConfigClientbound::Disconnect { .. }
            ),
            "premature Stage-1 AcknowledgeFinishConfiguration must yield ConfigDisconnect"
        );
        assert!(
            handle.get_player(offline_uuid("EarlyAck206")).is_none(),
            "EarlyAck206 must not skip RegistryData into Play state"
        );
    }

    // 1F. 1.8.9 clients sending 300-char chat and `"hi\n§c§ladmin"` -> both kicked cleanly while bystander stays healthy
    {
        let _ = bystander.collect_for(Duration::from_millis(60), true).await?;

        let (mut long_chat, _) = login_ready(addr, ProtocolVersion::V1_8_9, "LongChat").await?;
        let long_uuid = long_chat.uuid().unwrap();
        // Send raw 1.8.9 ChatMessage (0x01) with 300 'A' chars
        let mut raw_long = PacketWriter::new();
        raw_long.write_string(&"A".repeat(300));
        long_chat.send_raw_play(0x01, raw_long.as_slice()).await?;
        assert!(
            wait_player_offline(&handle, long_uuid, Duration::from_secs(3)).await,
            "300-char chat client must be kicked cleanly"
        );
        let _ = long_chat.disconnect().await;

        let (mut illegal_chat, _) = login_ready(addr, ProtocolVersion::V1_8_9, "IllegalChat").await?;
        let illegal_uuid = illegal_chat.uuid().unwrap();
        illegal_chat.send_chat("hi\n§c§ladmin").await?;
        let kick_res = illegal_chat
            .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
                PlayClientbound::Disconnect { reason } => Some(reason.to_plain_text()),
                _ => None,
            })
            .await;
        if let Ok((reason, _)) = kick_res {
            assert!(reason.contains("非法字符"), "unexpected kick reason: {reason}");
        }
        assert!(
            wait_player_offline(&handle, illegal_uuid, Duration::from_secs(3)).await,
            "control-char + section-sign chat client must be kicked cleanly"
        );
        let _ = illegal_chat.disconnect().await;

        // Bystander must have received neither forbidden message and still chat without DecoderException
        let bystander_seen = bystander.collect_for(Duration::from_millis(120), true).await?;
        assert!(
            !bystander_seen.iter().any(|p| match p {
                PlayClientbound::ChatMessage { message, .. } => {
                    let t = message.to_plain_text();
                    t.contains("AAA") || t.contains("admin")
                }
                _ => false,
            }),
            "forbidden chat payloads must never be broadcast to other players"
        );
        bystander.send_chat("bystander_still_ok").await?;
        bystander
            .recv_until(PACKET_WAIT, true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("bystander_still_ok") =>
                {
                    Some(())
                }
                _ => None,
            })
            .await?;
    }

    // 1G. Direct non-forwarded client sends `"BungeeCord"` plugin message -> dropped (zero PluginMessageEvent!)
    {
        let forged_payload = BungeeCordPluginMessage::GetServerResponse {
            server: "spoofed".to_string(),
        }
        .encode()?;
        bystander
            .send_plugin_message(BUNGEECORD_CHANNEL, forged_payload)
            .await?;
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(
            bungee_events_seen.load(Ordering::SeqCst),
            0,
            "direct non-forwarded client's BungeeCord plugin message must fire ZERO PluginMessageEvents"
        );
    }

    assert!(handle.get_player(bystander_uuid).is_some());
    bystander.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 2. Adversarial Core-Server & Anticheat Exploit Remediation E2E
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn adversarial_server_and_anticheat_e2e() -> anyhow::Result<()> {
    let cfg = multiversion_server_config(true);
    let server = start_flat_server(cfg)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let violations: Arc<Mutex<Vec<(Uuid, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let log = Arc::clone(&violations);
        server
            .plugin_events()
            .register::<AnticheatViolationEvent, _>(
                "audit-ac-spy",
                EventPriority::Monitor,
                move |ev| {
                    log.lock()
                        .unwrap()
                        .push((ev.uuid, ev.check_name.clone(), ev.detail.clone()));
                },
            );
    }

    let (mut p_main, _) = login_ready(addr, ProtocolVersion::V1_12_2, "AcMain").await?;
    let (mut p_victim, _) = login_ready(addr, ProtocolVersion::V1_8_9, "AcVictim").await?;
    let main_uuid = p_main.uuid().unwrap();
    let victim_uuid = p_victim.uuid().unwrap();
    let victim_eid = handle.get_player(victim_uuid).unwrap().entity_id;

    // Settle join grace ticks
    teleport_and_confirm_exact(
        &handle,
        &mut p_main,
        main_uuid,
        Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    teleport_and_confirm_exact(
        &handle,
        &mut p_victim,
        victim_uuid,
        Location::new(50.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    for _ in 0..8 {
        p_main.send_position(0.5, 4.0, 0.5, true).await?;
        p_victim.send_position(50.5, 4.0, 0.5, true).await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 2A. Remote non-bed digging at (5000, 64, 5000) -> rejected & loaded_chunk_count() does NOT increase!
    {
        let remote_pos = BlockPos::new(5000, 64, 5000);
        let chunks_before = server.world().loaded_chunk_count();
        assert!(server.world().get_block_if_loaded(remote_pos).is_none());

        p_main.send_digging(0, remote_pos, Direction::Up.to_u8()).await?;
        p_main.send_digging(2, remote_pos, Direction::Up.to_u8()).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;

        assert_eq!(
            server.world().loaded_chunk_count(),
            chunks_before,
            "remote digging at (5000,64,5000) must NOT generate/load remote chunks"
        );
        assert!(server.world().get_block_if_loaded(remote_pos).is_none());
    }

    // 2B. First-hit 50-block melee attack & 50-block first-block placement -> 0 damage & 0 block change
    {
        handle.set_health(victim_uuid, 20.0, 20);
        assert!(handle.set_player_slot(main_uuid, 36, Some(ItemStack::new(1, 16, 0))));
        p_main.send_held_item_change(0).await?;
        tokio::time::sleep(Duration::from_millis(40)).await;

        // Victim is at (50.5, 4.0, 0.5), 50 blocks from p_main at (0.5, 4.0, 0.5)
        p_main.send_use_entity(victim_eid, UseEntityAction::Attack).await?;

        let far_base = BlockPos::new(50, 3, 0);
        let far_above = BlockPos::new(50, 4, 0);
        handle.set_block_in("world", far_base, BlockState::new(block::STONE, 0));
        handle.set_block_in("world", far_above, BlockState::AIR);
        p_main.place_block_at(far_base, Direction::Up.to_u8() as i8, 1, 0).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;

        assert_eq!(
            handle.get_player(victim_uuid).unwrap().health,
            20.0,
            "first-hit 50-block melee attack must deal 0 damage"
        );
        assert_eq!(
            handle.get_block_in("world", far_above),
            BlockState::AIR,
            "50-block first-block placement must be blocked"
        );
        assert_eq!(
            handle.get_player_slot(main_uuid, 36).map(|s| s.count),
            Some(16),
            "blocked 50-block placement must not consume item"
        );
    }

    // 2C. Unconfirmed `pending_teleport`: teleport player, do NOT confirm -> attack + dig + place ALL rejected;
    //     once confirmed -> normal actions succeed!
    {
        let tp_dest = Location::new(20.5, 4.0, 20.5, 0.0, 0.0, true);
        let target_loc = Location::new(22.5, 4.0, 20.5, 0.0, 0.0, true);
        let dig_pos = BlockPos::new(20, 4, 22);
        let place_base = BlockPos::new(20, 4, 18);
        let place_target = BlockPos::new(20, 5, 18);

        handle.set_block_in("world", dig_pos, BlockState::new(block::TNT, 0));
        handle.set_block_in("world", place_base, BlockState::new(block::STONE, 0));
        handle.set_block_in("world", place_target, BlockState::AIR);

        teleport_and_confirm_exact(&handle, &mut p_victim, victim_uuid, target_loc).await?;
        handle.set_health(victim_uuid, 20.0, 20);

        p_main.set_auto_confirm_teleport(false);
        handle.teleport_player(main_uuid, tp_dest)?;
        let (pending_tid, _) = p_main
            .recv_until_with_meta(PACKET_WAIT, true, |d| match d.packet {
                PlayClientbound::PlayerPositionAndLook { x, z, .. }
                    if (x - tp_dest.x).abs() < 0.5 && (z - tp_dest.z).abs() < 0.5 =>
                {
                    d.teleport_id
                }
                _ => None,
            })
            .await?;

        assert!(
            server.anticheat().has_pending_teleport(main_uuid),
            "unconfirmed teleport must keep pending_teleport active"
        );

        // Attempt attack + dig + place BEFORE confirming teleport
        p_main.send_use_entity(victim_eid, UseEntityAction::Attack).await?;
        p_main.send_digging(0, dig_pos, Direction::Up.to_u8()).await?;
        p_main.place_block_at(place_base, Direction::Up.to_u8() as i8, 1, 0).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;

        assert_eq!(
            handle.get_player(victim_uuid).unwrap().health,
            20.0,
            "melee attack during unconfirmed pending_teleport must be rejected"
        );
        assert_eq!(
            handle.get_block_in("world", dig_pos).block_id(),
            block::TNT,
            "digging during unconfirmed pending_teleport must be rejected"
        );
        assert_eq!(
            handle.get_block_in("world", place_target),
            BlockState::AIR,
            "block placement during unconfirmed pending_teleport must be rejected"
        );

        // Now confirm teleport + send confirming PosRot -> actions MUST succeed!
        p_main.send_confirm_teleport(pending_tid).await?;
        p_main
            .send_position_and_look(tp_dest.x, tp_dest.y, tp_dest.z, -90.0, 10.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        p_main.set_auto_confirm_teleport(true);
        assert!(
            !server.anticheat().has_pending_teleport(main_uuid),
            "confirming teleport + PosRot must clear pending_teleport"
        );

        p_main.send_animation().await?;
        p_main.send_use_entity(victim_eid, UseEntityAction::Attack).await?;
        p_main.send_look(0.0, 20.0, true).await?;
        p_main.send_digging(0, dig_pos, Direction::Up.to_u8()).await?;
        p_main.send_look(180.0, 20.0, true).await?;
        p_main.place_block_at(place_base, Direction::Up.to_u8() as i8, 1, 0).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;

        assert!(
            handle.get_player(victim_uuid).unwrap().health < 20.0,
            "melee attack after confirming teleport must succeed"
        );
        assert_eq!(
            handle.get_block_in("world", dig_pos),
            BlockState::AIR,
            "digging after confirming teleport must succeed"
        );
        assert_eq!(
            handle.get_block_in("world", place_target).block_id(),
            block::STONE,
            "block placement after confirming teleport must succeed"
        );
    }

    // 2D. Unsolicited ConfirmTeleportation (`1.12.2` & `26.3` with shifted coords) -> ignored,
    //     cannot overwrite location or zero out anticheat!
    {
        let (mut p_263, _) = login_ready(addr, ProtocolVersion::V26_3, "Unsolicited263").await?;
        let u_263 = p_263.uuid().unwrap();
        let base_263 = Location::new(30.5, 4.0, 30.5, 0.0, 0.0, true);
        teleport_and_confirm_exact(&handle, &mut p_263, u_263, base_263).await?;
        for _ in 0..8 {
            p_263.send_position(30.5, 4.0, 30.5, true).await?;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Send unsolicited ConfirmTeleportation on 1.12.2 (random bogus teleport_id = 9999)
        let loc_112_before = handle.get_player(main_uuid).unwrap().location;
        p_main.send_confirm_teleport(9999).await?;

        // Send unsolicited ConfirmTeleportation on 26.3 with wildly shifted trailing coordinates
        let mut spoof_263 = PacketWriter::new();
        spoof_263.write_varint(9999);
        spoof_263.write_f64(500.0);
        spoof_263.write_f64(200.0);
        spoof_263.write_f64(500.0);
        spoof_263.write_f32(90.0);
        spoof_263.write_f32(0.0);
        p_263
            .send_raw_play(
                ProtocolVersion::V26_3.serverbound_ids().confirm_teleportation,
                spoof_263.as_slice(),
            )
            .await?;
        tokio::time::sleep(Duration::from_millis(80)).await;

        let loc_112_after = handle.get_player(main_uuid).unwrap().location;
        let loc_263_after = handle.get_player(u_263).unwrap().location;
        assert!(
            (loc_112_after.x - loc_112_before.x).abs() < 0.01
                && (loc_112_after.y - loc_112_before.y).abs() < 0.01,
            "1.12.2 unsolicited ConfirmTeleportation must not alter location"
        );
        assert!(
            (loc_263_after.x - base_263.x).abs() < 0.5
                && (loc_263_after.y - base_263.y).abs() < 0.5,
            "26.3 unsolicited ConfirmTeleportation must not overwrite location to (500,200,500): {loc_263_after:?}"
        );

        // Confirm anticheat was NOT zeroed out: immediate 4-block vertical fly jump MUST flag Fly!
        violations.lock().unwrap().clear();
        p_263.send_position(30.5, 8.5, 30.5, false).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            violations
                .lock()
                .unwrap()
                .iter()
                .any(|(u, c, _)| *u == u_263 && c.contains("Fly")),
            "unsolicited ConfirmTeleportation must NOT grant movement exemption to 26.3 Fly; got {:?}",
            *violations.lock().unwrap()
        );
        p_263.disconnect().await?;
    }

    // 2E. `1.12.2` Bed bounce followed by 15 ticks of `dy = +0.5` -> flags `Fly`!
    {
        let bed_pos = BlockPos::new(40, 4, 40);
        handle.set_block_in("world", bed_pos, BlockState::new(block::BED, 0));
        let on_bed = Location::new(40.5, 4.5625, 40.5, 0.0, 0.0, true);
        teleport_and_confirm_exact(&handle, &mut p_main, main_uuid, on_bed).await?;
        for _ in 0..8 {
            p_main.send_position(40.5, 4.5625, 40.5, true).await?;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        violations.lock().unwrap().clear();

        // Legit 1.12.2 bed bounce start
        p_main.send_position(40.5, 5.22, 40.5, false).await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
        p_main.send_position(40.5, 5.78, 40.5, false).await?;
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Now abuse bed bounce grace with 15 ticks of continuous `dy = +0.5`!
        let mut y = 5.78;
        for _ in 0..15 {
            y += 0.5;
            p_main.send_position(40.5, y, 40.5, false).await?;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            violations
                .lock()
                .unwrap()
                .iter()
                .any(|(u, c, _)| *u == main_uuid && c.contains("Fly")),
            "1.12.2 bed bounce followed by 15 ticks of dy=+0.5 must flag Fly; got {:?}",
            *violations.lock().unwrap()
        );
    }

    // 2F. 2-tick 1-block `Step` (`+0.42` air, `+0.58` ground onto solid wall) -> flags `Fly`/`Step`!
    {
        let (mut p_step, _) = login_ready(addr, ProtocolVersion::V1_8_9, "Stepper").await?;
        let step_uuid = p_step.uuid().unwrap();
        handle.set_block_in("world", BlockPos::new(60, 4, 61), BlockState::new(block::STONE, 0));
        teleport_and_confirm_exact(
            &handle,
            &mut p_step,
            step_uuid,
            Location::new(60.5, 4.0, 60.5, 0.0, 0.0, true),
        )
        .await?;
        for _ in 0..8 {
            p_step.send_position(60.5, 4.0, 60.5, true).await?;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        violations.lock().unwrap().clear();

        // Tick 1: +0.42 air; Tick 2: +0.58 ground onto y=5.0
        p_step.send_position(60.5, 4.42, 60.75, false).await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
        p_step.send_position(60.5, 5.0, 61.15, true).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;

        assert!(
            violations.lock().unwrap().iter().any(|(u, c, _)| {
                *u == step_uuid && (c.contains("Fly") || c.contains("Step"))
            }),
            "2-tick 1-block Step (+0.42 air, +0.58 ground) must flag Fly/Step; got {:?}",
            *violations.lock().unwrap()
        );
        p_step.disconnect().await?;
    }

    // 2G. 1-tick NoFall landing (`on_ground = false`) + jump -> still deals real server-authoritative fall damage!
    {
        let (mut p_nofall, _) = login_ready(addr, ProtocolVersion::V1_8_9, "NoFallUser").await?;
        let nf_uuid = p_nofall.uuid().unwrap();
        let high = Location::new(70.5, 14.0, 70.5, 0.0, 0.0, false);
        teleport_and_confirm_exact(&handle, &mut p_nofall, nf_uuid, high).await?;
        handle.set_health(nf_uuid, 20.0, 20);

        // Realistic gravity descent from y=14.0 to ground y=4.0, spoofing on_ground=false on EVERY tick
        let mut y = 14.0_f64;
        let mut vy = 0.0_f64;
        while y > 4.0 {
            vy = (vy - 0.08) * 0.98;
            y = (y + vy).max(4.0);
            p_nofall.send_position(70.5, y, 70.5, false).await?;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Immediately jump off the ground on the very next tick (still spoofing on_ground=false!)
        p_nofall.send_position(70.5, 4.42, 70.5, false).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;

        let hp_after = handle.get_player(nf_uuid).unwrap().health;
        assert!(
            hp_after < 20.0,
            "1-tick NoFall landing (on_ground=false) + jump must still deal real fall damage (hp={hp_after})"
        );
        p_nofall.disconnect().await?;
    }

    // 2H. Spectator & Adventure ClickWindow drop (`slot = -999`, `mode = 4`) -> rejected!
    {
        let (mut p_drop, _) = login_ready(addr, ProtocolVersion::V1_8_9, "DropGuard").await?;
        let drop_uuid = p_drop.uuid().unwrap();
        let drop_loc = Location::new(80.5, 4.0, 80.5, 0.0, 0.0, true);
        teleport_and_confirm_exact(&handle, &mut p_drop, drop_uuid, drop_loc).await?;

        for gm in [GameMode::Spectator, GameMode::Adventure] {
            handle.set_gamemode(drop_uuid, gm)?;
            assert!(handle.set_player_slot(drop_uuid, 36, Some(ItemStack::new(264, 5, 0))));
            tokio::time::sleep(Duration::from_millis(40)).await;

            // Mode 4 Q-drop from slot 36
            p_drop
                .send_click_window(0, 36, 0, 1, 4, None)
                .await?;
            // Mode 0 click slot 36 then outside-window drop (slot = -999)
            p_drop
                .send_click_window(0, 36, 0, 2, 0, Some(ItemStack::new(264, 5, 0)))
                .await?;
            p_drop
                .send_click_window(0, -999, 0, 3, 0, None)
                .await?;
            tokio::time::sleep(Duration::from_millis(120)).await;

            assert_eq!(
                handle.count_dropped_items_near("world", drop_loc, 6.0, 264),
                0,
                "{gm:?} ClickWindow drop (mode=4 / slot=-999) must NEVER drop items into the world"
            );
            assert_eq!(
                count_inventory_item(&handle, drop_uuid, 264)
                    + handle
                        .get_player_cursor_item(drop_uuid)
                        .filter(|s| s.item_id == 264)
                        .map(|s| s.count as u32)
                        .unwrap_or(0),
                5,
                "{gm:?} rejected drop must preserve all 5 diamonds"
            );
            handle.clear_inventory(drop_uuid);
        }

        // 2I. Creative CreativeInventoryAction with negative count (-128) -> sanitized to None, no panic!
        handle.set_gamemode(drop_uuid, GameMode::Creative)?;
        assert!(handle.set_player_slot(drop_uuid, 36, Some(ItemStack::new(1, 3, 0))));
        tokio::time::sleep(Duration::from_millis(40)).await;

        // Raw 1.8.9 CreativeInventoryAction (0x10): slot=36, item_id=276, count=-128 (i8), damage=0, nbt=0x00
        let mut neg_creative = PacketWriter::new();
        neg_creative.write_i16(36);
        neg_creative.write_i16(276);
        neg_creative.write_i8(-128);
        neg_creative.write_i16(0);
        neg_creative.write_u8(0x00);
        p_drop.send_raw_play(0x10, neg_creative.as_slice()).await?;
        tokio::time::sleep(Duration::from_millis(100)).await;

        assert!(
            handle.get_player(drop_uuid).is_some(),
            "negative CreativeInventoryAction count must not crash/panic"
        );
        assert!(
            handle.get_player_slot(drop_uuid, 36).is_none(),
            "negative CreativeInventoryAction count (-128) must be sanitized to None"
        );

        // 2K. Fire Resistance (effect 12) negates DamageCause::Fire & Absorption amp=127 does not overflow/panic!
        handle.set_gamemode(drop_uuid, GameMode::Survival)?;
        handle.set_health(drop_uuid, 20.0, 20);
        handle.add_potion_effect(drop_uuid, 12, 0, 200); // Fire Resistance
        handle.damage_player(drop_uuid, 6.0, None, DamageCause::Fire);
        assert_eq!(
            handle.get_player(drop_uuid).unwrap().health,
            20.0,
            "Fire Resistance (effect 12) must completely negate DamageCause::Fire"
        );

        handle.add_potion_effect(drop_uuid, 22, 127, 200); // Absorption amp = 127
        let abs_hearts = handle.get_player_absorption(drop_uuid);
        assert!(
            (abs_hearts - 512.0).abs() < 1e-3,
            "Absorption amplifier 127 must yield 512.0 without i8 overflow (got {abs_hearts})"
        );
        p_drop.disconnect().await?;
    }

    // 2J. Spoofed KeepAlive delay -> Timer still flags 2x speedhack!
    {
        let mut p_timer = MockMcClient::connect_and_login_version(
            addr,
            ProtocolVersion::V1_8_9,
            "TimerSpoof",
        )
        .await?;
        let timer_uuid = p_timer.uuid().unwrap();

        // Capture initial KeepAlive without auto-acknowledging so we intentionally delay by 1.2s (spoof high ping!)
        let mut saw_pos = false;
        let mut initial_ka_id = None;
        p_timer
            .recv_until(Duration::from_secs(5), false, |pkt| {
                match pkt {
                    PlayClientbound::KeepAlive { keep_alive_id } => {
                        initial_ka_id = Some(*keep_alive_id);
                    }
                    PlayClientbound::PlayerPositionAndLook { .. } => {
                        saw_pos = true;
                    }
                    _ => {}
                }
                (saw_pos && initial_ka_id.is_some()).then_some(())
            })
            .await?;
        let ka_id = initial_ka_id.expect("expected initial KeepAlive during join");

        // Spoof 1200ms KeepAlive RTT delay before answering
        tokio::time::sleep(Duration::from_millis(1200)).await;
        p_timer.send_keep_alive(ka_id).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;

        let tloc = Location::new(90.5, 4.0, 90.5, 0.0, 0.0, true);
        teleport_and_confirm_exact(&handle, &mut p_timer, timer_uuid, tloc).await?;
        for _ in 0..8 {
            p_timer.send_position(90.5, 4.0, 90.5, true).await?;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        violations.lock().unwrap().clear();

        // Blast 2x Timer speedhack (movement packet every 20ms instead of 50ms)
        for i in 0..45 {
            let x = 90.5 + (i % 4) as f64 * 0.05;
            p_timer.send_position(x, 4.0, 90.5, true).await?;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;

        assert!(
            violations
                .lock()
                .unwrap()
                .iter()
                .any(|(u, c, _)| *u == timer_uuid && c.contains("Timer")),
            "spoofed KeepAlive delay must NOT bypass Timer check for 2x speedhack; got {:?}",
            *violations.lock().unwrap()
        );
        p_timer.disconnect().await?;
    }

    p_main.disconnect().await?;
    p_victim.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 3. All-6 Dynamic `.so` Stress + BedWars / Addons / Lobby Anti-Exploit E2E
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn adversarial_bedwars_addons_lobby_and_cdylib_stress_e2e() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir)?;

    // Copy explicit OwnerAnnouncer config so dynamic `.so` reads workspace config cleanly
    let owner_cfg_dir = plugins_dir.join("a05777mc-owner-announcer");
    std::fs::create_dir_all(&owner_cfg_dir)?;
    std::fs::copy(
        repo_root().join("config/owner_announcer.toml"),
        owner_cfg_dir.join("owner_announcer.toml"),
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

    let mut cfg = multiversion_server_config(false);
    cfg.world.level_name = "bw_lobby".to_string();
    cfg.world.lobby_world = Some("bw_lobby".to_string());
    cfg.world.gamemode = GameMode::Adventure;
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.to_string_lossy().into_owned();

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

    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("cross-cdylib BedwarsApi");

    // Register real `sunspire` (solo) & `sunspire_doubles` (doubles) arenas with resolved map paths
    let mut lh_solo: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    lh_solo.world_dir = repo_root()
        .join(&lh_solo.world_dir)
        .to_string_lossy()
        .into_owned();
    bw_api.register_arena(lh_solo.clone())?;

    let mut lh_dbl: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire_doubles.toml"),
    )?)?;
    lh_dbl.world_dir = repo_root()
        .join(&lh_dbl.world_dir)
        .to_string_lossy()
        .into_owned();
    bw_api.register_arena(lh_dbl.clone())?;

    // ------------------------------------------------------------------------
    // 3A. Concurrent multi-player DSO stress: joins, world transfers, commands & ticks across all 6 `.so`s
    // ------------------------------------------------------------------------
    let stress_names = ["StressA", "StressB", "StressC", "StressD"];
    let mut join_tasks = Vec::new();
    for (idx, name) in stress_names.iter().enumerate() {
        let name = (*name).to_string();
        let ver = if idx % 2 == 0 {
            ProtocolVersion::V1_8_9
        } else {
            ProtocolVersion::V1_21_5
        };
        join_tasks.push(tokio::spawn(async move {
            let (mut cli, _) = login_ready(addr, ver, &name).await?;
            cli.send_command("welcome").await?;
            cli.send_command("bw list").await?;
            cli.send_command("hub").await?;
            let _ = cli.collect_for(Duration::from_millis(250), true).await?;
            Ok::<MockMcClient, anyhow::Error>(cli)
        }));
    }
    let mut stress_clients = Vec::new();
    for t in join_tasks {
        stress_clients.push(t.await??);
    }
    // Rapid concurrent world transfers & commands across DSO EventBus/CommandRegistry/TaskScheduler/ServiceRegistry
    for cli in &mut stress_clients {
        let uid = cli.uuid().unwrap();
        bw_api.join_arena(uid, "sunspire")?;
    }
    tokio::time::sleep(Duration::from_millis(180)).await;
    for cli in &mut stress_clients {
        cli.send_command("bw leave").await?;
    }
    tokio::time::sleep(Duration::from_millis(180)).await;
    for cli in stress_clients {
        assert_eq!(
            handle.player_world(cli.uuid().unwrap()).as_deref(),
            Some("bedwars_lobby")
        );
        cli.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 3B. Lobby forged ClickWindow(window_id: 40, slot: 10) without opening Game Selector
    // ------------------------------------------------------------------------
    let (mut p1, _) = login_ready(addr, ProtocolVersion::V1_8_9, "AuditP1").await?;
    let (mut p2, _) = login_ready(addr, ProtocolVersion::V1_8_9, "AuditP2").await?;
    let (mut p3, _) = login_ready(addr, ProtocolVersion::V1_8_9, "AuditP3").await?;
    let u1 = p1.uuid().unwrap();
    let u2 = p2.uuid().unwrap();
    let u3 = p3.uuid().unwrap();

    for uid in [u1, u2, u3] {
        server.permission_manager().add_op(uid);
        server
            .permission_manager()
            .grant_permission(uid, "a05777mc.bedwars.admin");
        server
            .permission_manager()
            .grant_permission(uid, "a05777mc.lobby.admin");
    }

    // Wait briefly so LobbyPlugin finishes equipping lobby hotbar in bw_lobby
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(handle.player_world(u1).as_deref(), Some("bw_lobby"));

    // Send forged ClickWindow { window_id: 40, slot: 10 } WITHOUT ever opening Game Selector!
    p1.send_click_window(40, 10, 0, 1, 0, None).await?;
    tokio::time::sleep(Duration::from_millis(180)).await;
    assert_eq!(
        bw_api.player_arena(u1),
        None,
        "forged ClickWindow(window_id=40, slot=10) without opening Game Selector must NOT join an arena"
    );
    assert_eq!(handle.player_world(u1).as_deref(), Some("bw_lobby"));

    // ------------------------------------------------------------------------
    // 3C. BedWars Forge-Split anti-dupe over TCP (1 forge gold + 63 dropped gold -> teammate <= 1 gold!)
    // ------------------------------------------------------------------------
    bw_api.set_party_hook(Arc::new(StaticPairPartyHook { a: u1, b: u2 }));
    bw_api.join_arena(u1, "sunspire_doubles")?;
    bw_api.join_arena(u2, "sunspire_doubles")?;
    bw_api.join_arena(u3, "sunspire_doubles")?;
    for cli in [&mut p1, &mut p2, &mut p3] {
        cli.recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - lh_dbl.waiting_lobby.y).abs() < 2.5)
                .then_some(())
        })
        .await?;
    }

    bw_api.force_start("sunspire_doubles")?;
    for cli in [&mut p1, &mut p2, &mut p3] {
        cli.recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 65.0).abs() < 2.5)
                .then_some(())
        })
        .await?;
    }

    let shared_team = bw_api.player_team(u1).expect("p1 doubles team");
    assert_eq!(bw_api.player_team(u2), Some(shared_team));
    let shared_forge = bw_api
        .arena_team_spawns("sunspire_doubles")
        .into_iter()
        .find(|(c, _, _)| *c == shared_team)
        .map(|(_, _, f)| f)
        .expect("shared forge");
    let dbl_world = "arena_sunspire_doubles";

    // Move teammates well away from the forge so we can spawn exactly 1 forge gold cleanly
    let away_spot = Location::new(
        shared_forge.x + 8.0,
        shared_forge.y,
        shared_forge.z,
        0.0,
        0.0,
        true,
    );
    let mate_spot = Location::new(
        shared_forge.x + 1.9,
        shared_forge.y,
        shared_forge.z,
        0.0,
        0.0,
        true,
    );
    ensure_solid_below(&handle, dbl_world, away_spot);
    ensure_solid_below(&handle, dbl_world, shared_forge);
    ensure_solid_below(&handle, dbl_world, mate_spot);

    teleport_and_confirm_exact(&handle, &mut p1, u1, away_spot).await?;
    teleport_and_confirm_exact(&handle, &mut p2, u2, away_spot).await?;

    // Clear any existing ground gold near forge by quick sweep, then configure exact 1-gold spawn
    bw_api.set_team_forge_rates(
        "sunspire_doubles",
        shared_team,
        ForgeRatesOverride {
            iron_ticks: 100_000,
            iron_amount: 0,
            iron_cap: 0,
            gold_ticks: 2,
            gold_amount: 1,
            gold_cap: 1,
            emerald_ticks: None,
            emerald_amount: 0,
            emerald_cap: 0,
        },
    );

    // Wait until the team forge spawns 1 forge gold on the ground
    let deadline = Instant::now() + Duration::from_secs(3);
    while handle.count_dropped_items_near(dbl_world, shared_forge, 2.5, 266) == 0
        && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert_eq!(
        handle.count_dropped_items_near(dbl_world, shared_forge, 2.5, 266),
        1,
        "expected exactly 1 team-forge gold on ground before merge test"
    );

    // Freeze forge immediately so no additional forge gold spawns during merge & pickup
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

    // Drop 63 non-forge gold directly onto the 1 forge gold -> server merges into a 64-stack
    handle.spawn_dropped_item(dbl_world, shared_forge, ItemStack::new(266, 63, 0));
    tokio::time::sleep(Duration::from_millis(160)).await;
    assert_eq!(
        handle.count_dropped_items_near(dbl_world, shared_forge, 2.5, 266),
        64
    );

    let p1_gold_before = count_inventory_item(&handle, u1, 266);
    let p2_gold_before = count_inventory_item(&handle, u2, 266);

    // Teleport p2 nearby (within 2.5-block forge-split radius) and p1 onto the merged stack
    teleport_and_confirm_exact(&handle, &mut p2, u2, mate_spot).await?;
    teleport_and_confirm_exact(&handle, &mut p1, u1, shared_forge).await?;
    tokio::time::sleep(Duration::from_millis(250)).await;

    let p1_gold_gain = count_inventory_item(&handle, u1, 266) - p1_gold_before;
    let p2_gold_gain = count_inventory_item(&handle, u2, 266) - p2_gold_before;
    assert_eq!(
        p1_gold_gain, 64,
        "collector must pick up all 64 merged gold ingots"
    );
    assert!(
        p2_gold_gain <= 1,
        "FORGE-SPLIT ANTI-DUPE FAILED: teammate received {p2_gold_gain} gold (expected <= 1, NOT 64!)"
    );

    // ------------------------------------------------------------------------
    // 3D. BedWars permanent gear chest lock (window 50 Team Chest & window 51 Ender Chest,
    //     Wooden Sword 268 & Shears 359 via mode = 0, mode = 1, mode = 2 -> ALL rejected!)
    // ------------------------------------------------------------------------
    {
        let p1_loc = handle.get_player(u1).unwrap().location;
        let chest_pos = BlockPos::new(
            p1_loc.x.floor() as i32,
            p1_loc.y.floor() as i32,
            p1_loc.z.floor() as i32 + 1,
        );
        let echest_pos = BlockPos::new(
            p1_loc.x.floor() as i32,
            p1_loc.y.floor() as i32,
            p1_loc.z.floor() as i32 - 1,
        );
        handle.set_block_in(dbl_world, chest_pos, BlockState::new(block::CHEST, 2));
        handle.set_block_in(dbl_world, echest_pos, BlockState::new(block::ENDER_CHEST, 2));

        // Slot 36 (hotbar 0 / chest slot 54) = Wooden Sword (268)
        // Slot 37 (hotbar 1 / chest slot 55) = Shears (359)
        // Slot 38 (hotbar 2 / chest slot 56) = Iron Ingot (265, non-locked control item)
        assert!(handle.set_player_slot(u1, 36, Some(ItemStack::new(268, 1, 0))));
        assert!(handle.set_player_slot(u1, 37, Some(ItemStack::new(359, 1, 0))));
        assert!(handle.set_player_slot(u1, 38, Some(ItemStack::new(265, 4, 0))));
        tokio::time::sleep(Duration::from_millis(40)).await;

        for (target_block, expected_wid) in [(chest_pos, 50u8), (echest_pos, 51u8)] {
            let _ = p1.collect_for(Duration::from_millis(40), true).await?;
            p1.send_block_placement(target_block, Direction::Up.to_u8() as i8, None, 8, 8, 8)
                .await?;
            p1.recv_until(PACKET_WAIT, true, |pkt| {
                matches!(pkt, PlayClientbound::OpenWindow { window_id, .. } if *window_id == expected_wid)
                    .then_some(())
            })
            .await
            .with_context(|| format!("expected OpenWindow({expected_wid})"))?;

            // mode = 0 (normal click pick-up) on Wooden Sword (slot 54) & Shears (slot 55)
            p1.send_click_window(expected_wid, 54, 0, 1, 0, Some(ItemStack::new(268, 1, 0)))
                .await?;
            p1.send_click_window(expected_wid, 55, 0, 2, 0, Some(ItemStack::new(359, 1, 0)))
                .await?;
            // mode = 1 (shift-click deposit) on Wooden Sword (slot 54) & Shears (slot 55)
            p1.send_click_window(expected_wid, 54, 0, 3, 1, Some(ItemStack::new(268, 1, 0)))
                .await?;
            p1.send_click_window(expected_wid, 55, 0, 4, 1, Some(ItemStack::new(359, 1, 0)))
                .await?;
            // mode = 2 (hotbar swap into chest slot 0/1) with button 0 (Wooden Sword) & button 1 (Shears)
            p1.send_click_window(expected_wid, 0, 0, 5, 2, None).await?;
            p1.send_click_window(expected_wid, 1, 1, 6, 2, None).await?;
            tokio::time::sleep(Duration::from_millis(120)).await;

            assert_eq!(
                handle.get_player_slot(u1, 36).map(|s| s.item_id),
                Some(268),
                "Wooden Sword must remain locked in player inventory (window {expected_wid})"
            );
            assert_eq!(
                handle.get_player_slot(u1, 37).map(|s| s.item_id),
                Some(359),
                "Shears must remain locked in player inventory (window {expected_wid})"
            );
            assert!(
                handle.get_player_cursor_item(u1).is_none(),
                "locked gear must not be picked up onto cursor in window {expected_wid}"
            );

            // Close chest cleanly
            p1.send_close_window(expected_wid).await?;
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }

    // ------------------------------------------------------------------------
    // 3E. BedWars cursor-item anti-smuggling: hold Emeralds on cursor -> killed AND `/bw leave`
    // ------------------------------------------------------------------------
    {
        // Part 1: Hold 4 Emeralds on cursor, get killed -> cursor cleared & zero Emeralds on respawn
        assert!(handle.set_player_slot(u1, 39, Some(ItemStack::new(388, 4, 0))));
        tokio::time::sleep(Duration::from_millis(40)).await;
        p1.send_click_window(0, 39, 0, 10, 0, Some(ItemStack::new(388, 4, 0)))
            .await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            handle.get_player_cursor_item(u1).map(|s| (s.item_id, s.count)),
            Some((388, 4)),
            "expected 4 Emeralds held on cursor before death"
        );

        handle.damage_player(u1, 100.0, Some(u3), DamageCause::Melee);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            handle.get_player_cursor_item(u1).is_none(),
            "cursor Emeralds MUST be cleared immediately on BedWars death (no respawn smuggling)"
        );
        assert_eq!(
            count_inventory_item(&handle, u1, 388),
            0,
            "zero Emeralds must remain in inventory after BedWars death"
        );

        // Part 2: Hold 4 Emeralds on cursor as p2, run `/bw leave` -> cursor cleared & zero Emeralds in lobby
        assert!(handle.set_player_slot(u2, 39, Some(ItemStack::new(388, 4, 0))));
        tokio::time::sleep(Duration::from_millis(40)).await;
        p2.send_click_window(0, 39, 0, 11, 0, Some(ItemStack::new(388, 4, 0)))
            .await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            handle.get_player_cursor_item(u2).map(|s| (s.item_id, s.count)),
            Some((388, 4)),
            "expected 4 Emeralds held on cursor before /bw leave"
        );

        p2.send_command("bw leave").await?;
        p2.recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(handle.player_world(u2).as_deref(), Some("bedwars_lobby"));
        assert!(
            handle.get_player_cursor_item(u2).is_none(),
            "cursor Emeralds MUST be cleared on /bw leave (no lobby smuggling)"
        );
        let smuggled_emeralds: i32 = handle
            .get_player_inventory(u2)
            .into_iter()
            .flatten()
            .filter(|s| s.item_id == 388 && s.nbt_bytes.is_none())
            .map(|s| i32::from(s.count))
            .sum();
        assert_eq!(
            smuggled_emeralds,
            0,
            "zero smuggled arena Emeralds may arrive in lobby inventory after /bw leave"
        );
        assert_eq!(
            count_inventory_item(&handle, u2, 388),
            1,
            "only the single Lobby Stats hotbar Emerald (slot 40) should be present in lobby"
        );
        assert!(
            handle
                .get_player_slot(u2, 40)
                .is_some_and(|s| s.item_id == 388 && s.count == 1 && s.nbt_bytes.is_some()),
            "Lobby Stats Emerald (slot 40) must survive /bw leave"
        );
    }

    // ------------------------------------------------------------------------
    // 3F. BedWars `/bw spectate` blocked while holding disconnect reservation!
    // ------------------------------------------------------------------------
    {
        // Disconnect p1 while still in active match (`sunspire_doubles`) -> creates reconnect reservation!
        p1.disconnect().await?;
        assert!(
            wait_player_offline(&handle, u1, Duration::from_secs(3)).await,
            "p1 disconnect did not finish"
        );

        // Reconnect as same player "AuditP1" -> lands in bw_lobby while still holding disconnect reservation
        let (mut p1_re, _) = login_ready(addr, ProtocolVersion::V1_8_9, "AuditP1").await?;
        assert_eq!(p1_re.uuid(), Some(u1));
        tokio::time::sleep(Duration::from_millis(100)).await;

        p1_re.send_command("bw spectate sunspire_doubles").await?;
        let (spec_deny, _) = p1_re
            .recv_until(PACKET_WAIT, true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("重连保留席位") =>
                {
                    Some(message.to_plain_text())
                }
                _ => None,
            })
            .await
            .context("expected /bw spectate rejection while holding disconnect reservation")?;
        assert!(spec_deny.contains("无法观战"), "{spec_deny}");
        assert_eq!(
            handle.player_world(u1).as_deref(),
            Some("bw_lobby"),
            "blocked /bw spectate must keep player in bw_lobby"
        );
        p1_re.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 3G. Lobby `/npc tp` while inside active BedWars arena cleanly leaves arena first!
    // ------------------------------------------------------------------------
    {
        // p3 is still actively playing inside `sunspire_doubles`!
        assert_eq!(bw_api.player_arena(u3).as_deref(), Some("sunspire_doubles"));
        assert_eq!(handle.player_world(u3).as_deref(), Some(dbl_world));

        p3.send_command("npc tp bw_solo").await?;
        p3.recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
        tokio::time::sleep(Duration::from_millis(120)).await;

        assert_eq!(
            bw_api.player_arena(u3),
            None,
            "/npc tp while inside active BedWars arena must cleanly leave the arena first"
        );
        assert_eq!(
            handle.player_world(u3).as_deref(),
            Some("bedwars_lobby"),
            "/npc tp bw_solo must arrive in bedwars_lobby"
        );
    }

    p2.disconnect().await?;
    p3.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 4. Multi-Version Wire Fixes (1.8.9, 1.12.2, 1.20.6, 1.21.5, 26.4 simultaneously)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multiversion_protocol_wire_fixes_e2e() -> anyhow::Result<()> {
    let cfg = multiversion_server_config(false);
    let server = start_flat_server(cfg)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // Seed a styled Sign block entity in chunk (0, 0) BEFORE clients join so modern clients
    // receive it over real TCP inside `ChunkData` AND we verify `front_text` NBT styling!
    let sign_pos = BlockPos::new(2, 4, 2);
    server
        .world()
        .set_block(sign_pos, BlockState::new(block::STANDING_SIGN, 0));
    let styled_line1 = ChatComponent::text("a05777MC Audit")
        .color(ChatColor::Gold)
        .bold(true);
    let styled_line2 = ChatComponent::text("Live Sign").color(ChatColor::Aqua);
    let sign_nbt = NbtValue::encode_named_compound(
        "",
        &[
            ("id".to_string(), NbtValue::String("Sign".to_string())),
            ("x".to_string(), NbtValue::Int(sign_pos.x)),
            ("y".to_string(), NbtValue::Int(sign_pos.y)),
            ("z".to_string(), NbtValue::Int(sign_pos.z)),
            (
                "Text1".to_string(),
                NbtValue::String(styled_line1.to_json_string()),
            ),
            (
                "Text2".to_string(),
                NbtValue::String(styled_line2.to_json_string()),
            ),
            (
                "Text3".to_string(),
                NbtValue::String(ChatComponent::text("").to_json_string()),
            ),
            (
                "Text4".to_string(),
                NbtValue::String(ChatComponent::text("").to_json_string()),
            ),
        ],
    );
    server.world().set_block_entity(ChunkBlockEntity {
        x: sign_pos.x,
        y: sign_pos.y,
        z: sign_pos.z,
        id: "Sign".to_string(),
        nbt: sign_nbt,
    });

    // Connect 1.8.9, 1.12.2, 1.20.6, 1.21.5, and 26.4 simultaneously to the same live server
    let versions = [
        (ProtocolVersion::V1_8_9, "Mv189"),
        (ProtocolVersion::V1_12_2, "Mv1122"),
        (ProtocolVersion::V1_20_6, "Mv1206"),
        (ProtocolVersion::V1_21_5, "Mv1215"),
        (ProtocolVersion::V26_4, "Mv264"),
    ];

    let mut clients: Vec<(ProtocolVersion, String, Uuid, MockMcClient, Vec<_>)> = Vec::new();
    for (ver, name) in versions {
        let mut cli = MockMcClient::connect_and_login_version(addr, ver, name).await?;
        let (_, init_meta) = cli
            .recv_until_with_meta(Duration::from_secs(8), true, |d| {
                matches!(d.packet, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
            })
            .await?;
        let extra_meta = cli.collect_for_with_meta(Duration::from_millis(120), true).await?;
        let mut all_meta = init_meta;
        all_meta.extend(extra_meta);
        let uid = cli.uuid().expect("uuid");
        clients.push((ver, name.to_string(), uid, cli, all_meta));
    }

    // ------------------------------------------------------------------------
    // 4A. Verify `1.20.6` / `1.21.5` / `26.4` receive all 39+ `minecraft:banner_pattern` entries in Config phase
    // ------------------------------------------------------------------------
    for (ver, name, _, cli, _) in &clients {
        if ver.protocol >= 766 {
            let banner_entries = cli
                .config_packets()
                .iter()
                .find_map(|pkt| match pkt {
                    ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
                        registry_id,
                        entries,
                    }) if registry_id == "minecraft:banner_pattern" => Some(entries),
                    _ => None,
                })
                .unwrap_or_else(|| {
                    panic!("{name} ({ver}) did not receive minecraft:banner_pattern RegistryData")
                });
            let min_expected = if ver.protocol >= 767 { 41 } else { 39 };
            assert!(
                banner_entries.len() >= min_expected,
                "{name} ({ver}) expected >= {min_expected} banner_pattern entries, got {}",
                banner_entries.len()
            );
            let names: HashSet<&str> = banner_entries.iter().map(|e| e.id.as_str()).collect();
            for must_have in ["minecraft:base", "minecraft:border", "minecraft:skull", "minecraft:creeper"] {
                assert!(
                    names.contains(must_have)
                        || names.contains(must_have.trim_start_matches("minecraft:")),
                    "{name} ({ver}) banner_pattern registry missing {must_have}"
                );
            }
        }
    }

    // ------------------------------------------------------------------------
    // 4B. Verify `UpdateBlockEntity` (bed / empty NBT) on `1.20.6` / `1.21.5` / `26.4` emits
    //     valid non-null compound NBT (`[0x0A, 0x00]`), and live bed BlockChange works cleanly
    // ------------------------------------------------------------------------
    for ver in [
        ProtocolVersion::V1_20_6,
        ProtocolVersion::V1_21_5,
        ProtocolVersion::V26_4,
    ] {
        let mut tr = VersionTranslator::new(ver);
        // Empty NBT UpdateBlockEntity (Beacon action=3, valid across 1.20.6..=26.4) -> `[0x0A, 0x00]`
        let frames = tr.encode_play_clientbound(&PlayClientbound::UpdateBlockEntity {
            location: BlockPos::new(1, 64, 2),
            action: 3,
            nbt: Vec::new(),
        })?;
        assert_eq!(frames.len(), 1);
        let mut r = PacketReader::new(&frames[0].1);
        let _pos = read_versioned_position(&mut r, ver)?;
        let _type_id = r.read_varint()?;
        assert_eq!(
            r.as_slice(),
            &[0x0A, 0x00],
            "UpdateBlockEntity empty NBT on {ver} must emit non-null anonymous compound [0x0A, 0x00]"
        );

        // Bed UpdateBlockEntity (action=11) with empty NBT on 1.20.6 / 1.21.5 -> also `[0x0A, 0x00]`
        // (on 26.2+ bed BE is omitted because beds use block-state coloring directly)
        let bed_frames = tr.encode_play_clientbound(&PlayClientbound::UpdateBlockEntity {
            location: BlockPos::new(3, 64, 4),
            action: 11,
            nbt: Vec::new(),
        })?;
        if ver.protocol < 776 {
            assert_eq!(bed_frames.len(), 1);
            let mut br = PacketReader::new(&bed_frames[0].1);
            let _pos = read_versioned_position(&mut br, ver)?;
            let _type_id = br.read_varint()?;
            assert_eq!(
                br.as_slice(),
                &[0x0A, 0x00],
                "Bed UpdateBlockEntity empty NBT on {ver} must emit [0x0A, 0x00]"
            );
            // Must decode cleanly with zero trailing bytes in our strict multi-version client codec
            let decoded = decode_play_clientbound(ver, bed_frames[0].0, &bed_frames[0].1)?;
            assert!(matches!(
                decoded.packet,
                PlayClientbound::UpdateBlockEntity { action: 11, .. }
            ));
        }
    }

    // Live TCP Bed BlockChange to all 5 simultaneous clients
    let live_bed = BlockPos::new(4, 4, 4);
    handle.set_block_in("world", live_bed, BlockState::new(block::BED, 0));
    for (ver, name, _, cli, _) in &mut clients {
        cli.recv_until(PACKET_WAIT, true, |pkt| {
            matches!(pkt, PlayClientbound::BlockChange { location, .. } if *location == live_bed)
                .then_some(())
        })
        .await
        .with_context(|| format!("{name} ({ver}) missing live Bed BlockChange"))?;
    }

    // ------------------------------------------------------------------------
    // 4C. Verify styled `UpdateSign` on `1.21.5` / `26.4` preserves color/bold formatting in NBT
    //     compound messages (both live TCP ChunkData block entity AND `PlayClientbound::UpdateSign`)
    // ------------------------------------------------------------------------
    let assert_sign_nbt_styled = |label: &str, raw_nbt: &[u8]| -> anyhow::Result<()> {
        let mut r = PacketReader::new(raw_nbt);
        assert_eq!(r.read_u8()?, 0x0A, "{label}: expected anonymous root TAG_Compound");
        let root_entries = read_compound_entries(&mut r, 0)?;
        let (_, NbtValue::Compound(front)) = root_entries
            .iter()
            .find(|(k, _)| k == "front_text")
            .unwrap_or_else(|| panic!("{label}: missing front_text in sign NBT: {root_entries:?}"))
        else {
            bail!("{label}: front_text must be TAG_Compound");
        };
        let (_, NbtValue::List(messages)) = front
            .iter()
            .find(|(k, _)| k == "messages")
            .unwrap_or_else(|| panic!("{label}: missing front_text.messages: {front:?}"))
        else {
            bail!("{label}: front_text.messages must be TAG_List");
        };
        assert_eq!(messages.len(), 4, "{label}: expected 4 sign lines");
        let NbtValue::Compound(line1) = &messages[0] else {
            bail!(
                "{label}: 1.21.5+/26.4 sign message[0] must be TAG_Compound (preserving color/bold), got {:?}",
                messages[0]
            );
        };
        assert!(
            line1
                .iter()
                .any(|(k, v)| k == "text" && *v == NbtValue::String("a05777MC Audit".to_string())),
            "{label}: missing text='a05777MC Audit' in {line1:?}"
        );
        assert!(
            line1
                .iter()
                .any(|(k, v)| k == "color" && *v == NbtValue::String("gold".to_string())),
            "{label}: missing color='gold' in {line1:?}"
        );
        assert!(
            line1
                .iter()
                .any(|(k, v)| k == "bold" && *v == NbtValue::Byte(1)),
            "{label}: missing bold=1 in {line1:?}"
        );
        Ok(())
    };

    // Check live TCP ChunkData inline sign block entity received by 1.21.5 and 26.4
    for (ver, name, _, _, init_meta) in &clients {
        if *ver == ProtocolVersion::V1_21_5 || *ver == ProtocolVersion::V26_4 {
            let sign_be = init_meta
                .iter()
                .filter_map(|d| d.chunk_block_entities.as_ref())
                .flatten()
                .find(|be| (be.x, be.y, be.z) == (sign_pos.x, sign_pos.y, sign_pos.z))
                .unwrap_or_else(|| {
                    panic!("{name} ({ver}) did not receive live TCP Sign block entity at {sign_pos:?}")
                });
            assert_sign_nbt_styled(&format!("live-ChunkData-{name}"), &sign_be.nbt_bytes)?;
        }
    }

    // Check PlayClientbound::UpdateSign translation wire bytes on 1.21.5 and 26.4
    for ver in [ProtocolVersion::V1_21_5, ProtocolVersion::V26_4] {
        let mut tr = VersionTranslator::new(ver);
        let frames = tr.encode_play_clientbound(&PlayClientbound::UpdateSign {
            location: sign_pos,
            lines: [
                styled_line1.clone(),
                styled_line2.clone(),
                ChatComponent::text(""),
                ChatComponent::text(""),
            ],
        })?;
        assert_eq!(frames.len(), 1);
        let decoded = decode_play_clientbound(ver, frames[0].0, &frames[0].1)?;
        let PlayClientbound::UpdateBlockEntity { nbt, .. } = decoded.packet else {
            bail!("expected UpdateBlockEntity for {ver} UpdateSign, got {:?}", decoded.packet);
        };
        assert_sign_nbt_styled(&format!("UpdateSign-{ver}"), &nbt)?;
    }

    // ------------------------------------------------------------------------
    // 4D. Verify `Teams` with >16-char prefix does NOT disconnect `1.8.9` / `1.12.2` clients
    // ------------------------------------------------------------------------
    let long_prefix = "§6§l[SUPER_LONG_ADMIN_PREFIX_28]";
    let long_suffix = "§b§l[SUPER_LONG_SUFFIX_22]";
    assert!(long_prefix.encode_utf16().count() > 16);
    assert!(long_suffix.encode_utf16().count() > 16);

    for (_, _, uid, _, _) in &clients {
        handle.set_tablist_team(*uid, "audit_long", "Mv189", long_prefix, long_suffix, 6);
    }

    for (ver, name, _, cli, _) in &mut clients {
        let (team_mode, _) = cli
            .recv_until(PACKET_WAIT, true, |pkt| match pkt {
                PlayClientbound::Teams { team_name, mode } if team_name == "audit_long" => {
                    Some(mode.clone())
                }
                _ => None,
            })
            .await
            .with_context(|| format!("{name} ({ver}) did not receive audit_long Teams packet"))?;

        match team_mode {
            TeamMode::Create { prefix, suffix, .. } | TeamMode::UpdateInfo { prefix, suffix, .. } => {
                if ver.protocol < 393 {
                    assert!(
                        prefix.encode_utf16().count() <= 16,
                        "{name} ({ver}) Teams prefix exceeded 16 UTF-16 code units: {:?} (len={})",
                        prefix,
                        prefix.encode_utf16().count()
                    );
                    assert!(
                        suffix.encode_utf16().count() <= 16,
                        "{name} ({ver}) Teams suffix exceeded 16 UTF-16 code units: {:?} (len={})",
                        suffix,
                        suffix.encode_utf16().count()
                    );
                } else {
                    assert!(
                        prefix.contains("SUPER_LONG_ADMIN_PREFIX_28"),
                        "{name} ({ver}) modern Teams prefix should remain untruncated: {prefix:?}"
                    );
                }
            }
            other => bail!("{name} ({ver}) unexpected TeamMode: {other:?}"),
        }
    }

    // Confirm ALL 5 simultaneous clients (1.8.9, 1.12.2, 1.20.6, 1.21.5, 26.4) remain healthy & chat!
    clients[0].3.send_chat("mv_all_5_alive").await?;
    for (ver, name, _, cli, _) in &mut clients {
        cli.recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("mv_all_5_alive") =>
            {
                Some(())
            }
            _ => None,
        })
        .await
        .with_context(|| format!("{name} ({ver}) failed to receive final health-check chat"))?;
    }

    for (_, _, _, cli, _) in clients {
        cli.disconnect().await?;
    }
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}
