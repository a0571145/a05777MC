//! Comprehensive End-to-End Security & Architecture Audit Remediation Suite (`V-01` ..= `V-07`).
//!
//! Exercises ALL 7 findings from `DEBUG_REPORT.md` over real TCP sockets, real `ServerBuilder` /
//! `RunningServer` instances, real Anvil disk persistence (inside `tempfile::tempdir()`), and real
//! plugin configurations:
//! - `V-01`: RSA-1024 Bleichenbacher PKCS#1 v1.5 padding oracle elimination (RFC 5246 §7.4.7.1
//!   implicit rejection + unified verify-token failure reason + `OsRng` challenge tokens)
//! - `V-02`: Minecraft `1.19.1–1.19.2` (`protocol 760`) `ProfilePublicKey` UUID binding against
//!   authenticated Mojang `hasJoined` profile UUID
//! - `V-03`: `ServiceRegistry` & `EventBus` cross-DSO `CrossDsoService` / `register_local`
//!   isolation and compile-time `PLUGIN_ABI_FINGERPRINT` verification
//! - `V-04.1`: Per-IP unauthenticated connection cap, `promote()` slot release, and fast
//!   handshake/status timeout never stalling `accept()`
//! - `V-04.2`: Play-phase inbound PPS flood limiter kicking attacker while sparing innocent
//!   victim (plus 20 Hz visual coalescing and chat token-bucket rate limit)
//! - `V-04.3`: Shared per-packet `NbtBudget` across `1.20.5+` (`protocol 769`) multi-slot
//!   `ClickWindow` payloads and Creative-mode oversized/Book-Ban NBT sanitization protecting
//!   `1.8.9` observers from 2 MiB `PacketTooLarge` disconnects
//! - `V-05`: `max_chunks_per_tick` off-Tokio async chunk streaming, deterministic
//!   `generate_structures = true` (with unobstructed spawn chunk `(0, 0)`), and production idle
//!   chunk GC with writable Anvil dirty-chunk persistence and reload
//! - `V-06`: Hardened offline `OwnerAnnouncerPlugin` default (`allow_offline_username_match = false`),
//!   hardened `example_plugin = false` default, persistent `ops.json` & `banned-players.json`
//!   across full server restarts, and `/ban`, `/banlist`, `/unban`, `/pardon` commands
//! - `V-07`: Bounded offline persistence tables across `SkinStorage`, BedWars `FileStatsStorage`
//!   (including zero-activity skip), and `KillTitlePlugin`

use anyhow::{bail, ensure, Context};
use a05777mc_bedwars::stats::{FileStatsStorage, MAX_STATS_ENTRIES};
use a05777mc_bedwars_api::{BedwarsApi, BedwarsPlayerStats, StatsStorageBackend};
use a05777mc_integration_tests::{LoginOutcome, MockMcClient};
use a05777mc_killtitle::{KillTitlePlugin, MAX_PERSISTED_KILL_ENTRIES};
use a05777mc_owner_announcer::{OwnerAnnouncerConfig, OwnerAnnouncerPlugin};
use a05777mc_plugin::{
    BungeeApi, CommandDispatchResult, CommandSender, CrossDsoService, DamageCause, EventBus,
    EventPriority, PlayerDeathEvent, PlayerJoinEvent, PlayerQuitEvent, ServerHandle,
    ServiceRegistry, PLUGIN_ABI_FINGERPRINT, PLUGIN_ABI_FINGERPRINT_HASH,
};
use a05777mc_protocol::multiversion::generated::data_component_name_to_id;
use a05777mc_protocol::multiversion::{
    encode_chat_component_nbt, encode_slot, translate_item_id, ConfigClientbound,
    ConfigServerbound, LoginAcknowledged, ProtocolVersion,
};
use a05777mc_protocol::{
    HandshakingServerbound, MinecraftStream, NextState, PacketReader, PacketWriter,
    PlayClientbound, StatusClientbound, StatusResponse, StatusServerbound,
};
use a05777mc_server::auth::{mojang_server_hash, MojangSessionVerifier};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_skins::{SkinStorage, MAX_OVERRIDE_ENTRIES};
use a05777mc_types::{
    offline_uuid, BlockPos, BlockState, ChatComponent, ChunkPos, GameMode, ItemStack, Location,
    MultiVersionConfig, ServerConfig, ServerLanguage,
};
use a05777mc_world::{block, TerrainGenerator, WorldGenerator};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write as IoWrite};
use std::net::{Ipv4Addr, SocketAddr, TcpListener as StdTcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpSocket, TcpStream};
use uuid::Uuid;

const PACKET_WAIT: Duration = Duration::from_secs(5);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn base_offline_config() -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.network.compression_threshold = 256;
    cfg.world.level_type = "flat".to_string();
    cfg.world.gamemode = GameMode::Survival;
    cfg.world.view_distance = 2;
    cfg.plugins.enabled = false;
    cfg.anticheat.enabled = false;
    cfg.multiversion = MultiVersionConfig {
        enabled: true,
        min_protocol: 47,
        max_protocol: 778,
        allow_future_protocols: false,
        legacy_pvp_1_8: true,
    };
    cfg
}

fn start_ephemeral_server(cfg: ServerConfig) -> anyhow::Result<RunningServer> {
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
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    handle.get_player(uuid).is_none()
}

fn dispatch_console(server: &RunningServer, cmd: &str) -> CommandDispatchResult {
    let handle = server.server_handle();
    let bungee = BungeeApi::new(Arc::clone(&handle));
    server.plugin_commands().dispatch_with_services(
        CommandSender::Console,
        cmd,
        handle,
        server.permissions(),
        bungee,
        server.services(),
    )
}

// ============================================================================
// Pure-Rust RSA-1024 PKCS#1 v1.5 Public-Key Encryption Helpers (for V-01 & V-02)
// ============================================================================

fn read_der_tlv<'a>(input: &mut &'a [u8], expected_tag: u8) -> anyhow::Result<&'a [u8]> {
    ensure!(!input.is_empty(), "truncated DER TLV");
    let tag = input[0];
    ensure!(
        tag == expected_tag,
        "unexpected DER tag 0x{tag:02X}, expected 0x{expected_tag:02X}"
    );
    *input = &input[1..];
    ensure!(!input.is_empty(), "truncated DER length");
    let first = input[0];
    *input = &input[1..];
    let len = if first < 0x80 {
        usize::from(first)
    } else {
        let count = usize::from(first & 0x7F);
        ensure!(
            count > 0 && count <= 4 && input.len() >= count,
            "invalid DER long length"
        );
        let mut acc = 0usize;
        for &b in &input[..count] {
            acc = (acc << 8) | usize::from(b);
        }
        *input = &input[count..];
        acc
    };
    ensure!(input.len() >= len, "DER value exceeds remaining bytes");
    let val = &input[..len];
    *input = &input[len..];
    Ok(val)
}

fn parse_rsa_spki_der(spki_der: &[u8]) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    let mut s = spki_der;
    let mut outer = read_der_tlv(&mut s, 0x30)?;
    let _alg_id = read_der_tlv(&mut outer, 0x30)?;
    let bit_str = read_der_tlv(&mut outer, 0x03)?;
    ensure!(
        !bit_str.is_empty() && bit_str[0] == 0x00,
        "unexpected SPKI BIT STRING unused bits"
    );
    let mut inner = &bit_str[1..];
    let mut rsa_pub = read_der_tlv(&mut inner, 0x30)?;
    let mut n = read_der_tlv(&mut rsa_pub, 0x02)?;
    let mut e = read_der_tlv(&mut rsa_pub, 0x02)?;
    while n.len() > 1 && n[0] == 0x00 {
        n = &n[1..];
    }
    while e.len() > 1 && e[0] == 0x00 {
        e = &e[1..];
    }
    Ok((n.to_vec(), e.to_vec()))
}

type Limbs1088 = [u64; 17];

fn limbs_from_be_bytes(bytes: &[u8]) -> anyhow::Result<Limbs1088> {
    ensure!(bytes.len() <= 128, "RSA modulus/block exceeds 1024 bits");
    let mut padded = [0u8; 136];
    padded[136 - bytes.len()..].copy_from_slice(bytes);
    let mut limbs = [0u64; 17];
    for (k, limb) in limbs.iter_mut().enumerate() {
        let start = 136 - (k + 1) * 8;
        *limb = u64::from_be_bytes(padded[start..start + 8].try_into().unwrap());
    }
    Ok(limbs)
}

fn limbs_to_be_bytes(limbs: &Limbs1088, out_len: usize) -> Vec<u8> {
    let mut padded = [0u8; 136];
    for (k, &limb) in limbs.iter().enumerate() {
        let start = 136 - (k + 1) * 8;
        padded[start..start + 8].copy_from_slice(&limb.to_be_bytes());
    }
    padded[136 - out_len..].to_vec()
}

fn limbs_ge(a: &Limbs1088, b: &Limbs1088) -> bool {
    for i in (0..17).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

fn limbs_add_mod(a: &Limbs1088, b: &Limbs1088, m: &Limbs1088) -> Limbs1088 {
    let mut sum = [0u64; 17];
    let mut carry = 0u64;
    for i in 0..17 {
        let (s1, c1) = a[i].overflowing_add(b[i]);
        let (s2, c2) = s1.overflowing_add(carry);
        sum[i] = s2;
        carry = u64::from(c1 || c2);
    }
    if limbs_ge(&sum, m) {
        let mut borrow = 0u64;
        for i in 0..17 {
            let (d1, b1) = sum[i].overflowing_sub(m[i]);
            let (d2, b2) = d1.overflowing_sub(borrow);
            sum[i] = d2;
            borrow = u64::from(b1 || b2);
        }
    }
    sum
}

fn limbs_mul_mod(a: &Limbs1088, b: &Limbs1088, m: &Limbs1088) -> Limbs1088 {
    let mut acc = [0u64; 17];
    for i in (0..17).rev() {
        let word = a[i];
        for bit in (0..64).rev() {
            acc = limbs_add_mod(&acc, &acc, m);
            if ((word >> bit) & 1) != 0 {
                acc = limbs_add_mod(&acc, b, m);
            }
        }
    }
    acc
}

fn limbs_pow_mod(base: &Limbs1088, exp_be: &[u8], m: &Limbs1088) -> Limbs1088 {
    let mut res = [0u64; 17];
    res[0] = 1;
    for &byte in exp_be {
        for bit in (0..8).rev() {
            res = limbs_mul_mod(&res, &res, m);
            if ((byte >> bit) & 1) != 0 {
                res = limbs_mul_mod(&res, base, m);
            }
        }
    }
    res
}

fn encrypt_rsa_pkcs1_v1_5_from_spki_der(
    spki_der: &[u8],
    plaintext: &[u8],
    salt_seed: u8,
) -> anyhow::Result<Vec<u8>> {
    let (n_be, e_be) = parse_rsa_spki_der(spki_der)?;
    let key_len = n_be.len();
    ensure!(
        key_len >= 64 && plaintext.len() + 11 <= key_len,
        "plaintext too long ({}) for {key_len}-byte RSA key",
        plaintext.len()
    );
    let ps_len = key_len - 3 - plaintext.len();
    let mut block = Vec::with_capacity(key_len);
    block.push(0x00);
    block.push(0x02);
    for i in 0..ps_len {
        let b = ((i.wrapping_mul(73).wrapping_add(usize::from(salt_seed) * 19 + 17)) % 255 + 1)
            as u8;
        block.push(b);
    }
    block.push(0x00);
    block.extend_from_slice(plaintext);
    let m_limbs = limbs_from_be_bytes(&block)?;
    let n_limbs = limbs_from_be_bytes(&n_be)?;
    let c_limbs = limbs_pow_mod(&m_limbs, &e_be, &n_limbs);
    Ok(limbs_to_be_bytes(&c_limbs, key_len))
}

/// Minimal local mock Mojang `hasJoined` HTTP server for real-TCP `online_mode = true` tests.
struct LocalMockHasJoined {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    seen_paths: Arc<Mutex<Vec<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LocalMockHasJoined {
    fn start<F>(handler: F) -> anyhow::Result<Self>
    where
        F: Fn(&str) -> (&'static str, String) + Send + Sync + 'static,
    {
        let listener = StdTcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let seen_paths = Arc::new(Mutex::new(Vec::new()));
        let seen_bg = Arc::clone(&seen_paths);

        let thread = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let _ = sock.set_nonblocking(false);
                        let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
                        let Ok(clone) = sock.try_clone() else {
                            continue;
                        };
                        let mut reader = BufReader::new(clone);
                        let mut req_line = String::new();
                        if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                            continue;
                        }
                        loop {
                            let mut header = String::new();
                            if reader.read_line(&mut header).unwrap_or(0) <= 2 {
                                break;
                            }
                        }
                        let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_string();
                        seen_bg.lock().unwrap().push(path.clone());
                        let (status, body) = handler(&path);
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes());
                        let _ = sock.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            addr,
            stop,
            seen_paths,
            thread: Some(thread),
        })
    }

    fn endpoint_url(&self) -> String {
        format!("http://{}/session/minecraft/hasJoined", self.addr)
    }

    fn seen_paths(&self) -> Vec<String> {
        self.seen_paths.lock().unwrap().clone()
    }
}

impl Drop for LocalMockHasJoined {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

// ============================================================================
// Minimal NBT Binary Helpers (for V-04.3 Creative Book-Ban & ClickWindow Tests)
// ============================================================================

fn write_nbt_string(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn build_creative_book_ban_nbt() -> Vec<u8> {
    let mut out = Vec::with_capacity(48 * 1024);
    out.push(0x0A); // root TAG_Compound
    write_nbt_string(&mut out, "");

    // display: { Name: "...", Lore: [ 40 dense legacy color-code lines ] }
    out.push(0x0A); // TAG_Compound
    write_nbt_string(&mut out, "display");
    out.push(0x08); // TAG_String
    write_nbt_string(&mut out, "Name");
    write_nbt_string(&mut out, &"§c§l§n§oBookBan".repeat(25));
    out.push(0x09); // TAG_List
    write_nbt_string(&mut out, "Lore");
    out.push(0x08); // elem type TAG_String
    out.extend_from_slice(&40i32.to_be_bytes());
    let dense_lore_line = "§a§l§o§n§kX".repeat(25);
    for _ in 0..40 {
        write_nbt_string(&mut out, &dense_lore_line);
    }
    out.push(0x00); // end display

    // pages: [ 60 pages x ~580 bytes = ~35 KiB > 32 KiB cap AND > 50 pages AND > 8 KiB book cap ]
    out.push(0x09); // TAG_List
    write_nbt_string(&mut out, "pages");
    out.push(0x08); // elem type TAG_String
    out.extend_from_slice(&60i32.to_be_bytes());
    let big_page = "§c§lBookBanPayload".repeat(32);
    for _ in 0..60 {
        write_nbt_string(&mut out, &big_page);
    }

    out.push(0x00); // end root compound
    assert!(
        out.len() > 32 * 1024 && out.len() < 128 * 1024,
        "book-ban NBT must exceed 32 KiB creative cap while staying below 256 KiB Play frame cap (got {} bytes)",
        out.len()
    );
    out
}

fn build_valid_small_creative_nbt() -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    out.push(0x0A); // root TAG_Compound ""
    write_nbt_string(&mut out, "");
    out.push(0x0A); // display
    write_nbt_string(&mut out, "display");
    out.push(0x08); // Name
    write_nbt_string(&mut out, "Name");
    write_nbt_string(&mut out, "§bExcalibur");
    out.push(0x09); // Lore
    write_nbt_string(&mut out, "Lore");
    out.push(0x08); // TAG_String
    out.extend_from_slice(&2i32.to_be_bytes());
    write_nbt_string(&mut out, "§7Forged in Rust");
    write_nbt_string(&mut out, "§aSafe NBT");
    out.push(0x00); // end display
    out.push(0x00); // end root
    out
}

fn build_compact_network_compound_list_nbt(empty_compounds: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(empty_compounds + 16);
    out.push(0x0A); // anonymous network root TAG_Compound
    out.push(0x09); // TAG_List
    write_nbt_string(&mut out, "p");
    out.push(0x0A); // element type TAG_Compound
    out.extend_from_slice(&(empty_compounds as i32).to_be_bytes());
    out.resize(out.len() + empty_compounds, 0x00);
    out.push(0x00); // end root compound
    out
}

// ============================================================================
// V-01: RSA-1024 Padding Oracle Elimination (Implicit Rejection over Real TCP)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v01_rsa_padding_oracle_implicit_rejection_over_real_tcp() -> anyhow::Result<()> {
    let accepted_hash: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let accepted_hash_http = Arc::clone(&accepted_hash);
    let valid_uuid_hex = "a1b2c3d4e5f64789a0b1c2d3e4f50617";

    let mock_http = LocalMockHasJoined::start(move |path| {
        let expected = accepted_hash_http.lock().unwrap().clone();
        if let Some(hash) = expected {
            if path.contains("username=ValidOnlineV01") && path.contains(&format!("serverId={hash}"))
            {
                return (
                    "200 OK",
                    format!(
                        r#"{{"id":"{valid_uuid_hex}","name":"ValidOnlineV01","properties":[]}}"#
                    ),
                );
            }
        }
        ("204 No Content", String::new())
    })?;

    let mut cfg = base_offline_config();
    cfg.language = ServerLanguage::En;
    cfg.network.online_mode = true;
    cfg.network.compression_threshold = 256;
    let verifier = MojangSessionVerifier::with_endpoint(mock_http.endpoint_url(), false)
        .with_language(ServerLanguage::En);

    let server = ServerBuilder::new(cfg)
        .with_auth_provider(Arc::new(verifier))
        .without_disk_persistence()
        .without_dynamic_plugins()
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let begin_rsa_login = |username: &'static str| async move {
        let tcp = TcpStream::connect(addr).await?;
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: ProtocolVersion::V1_21_4.protocol,
                server_address: "127.0.0.1".to_string(),
                server_port: addr.port(),
                next_state: NextState::Login,
            })
            .await?;
        let mut start = PacketWriter::new();
        start.write_string(username);
        start.write_uuid(&Uuid::new_v4());
        stream.write_raw_packet(0x00, start.as_slice()).await?;

        let (req_id, req_payload) =
            tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
        ensure!(req_id == 0x01, "expected EncryptionRequest 0x01, got 0x{req_id:02X}");
        let mut r = PacketReader::new(&req_payload);
        let _server_id = r.read_string()?;
        let pub_der = r.read_byte_array()?;
        let verify_token = r.read_byte_array()?;
        ensure!(r.read_bool()?, "online_mode=true must set should_authenticate=true");
        Ok::<_, anyhow::Error>((stream, pub_der, verify_token))
    };

    // Case 1 & Case 2: Invalid PKCS#1 v1.5 padding on verify_token vs valid padding with wrong
    // token content MUST return the EXACT same unified plaintext disconnect message!
    let (mut s_bad_pad, pub_der_1, tok_1) = begin_rsa_login("BadTokPad").await?;
    let valid_sec = [0x33u8; 16];
    let enc_sec_1 = encrypt_rsa_pkcs1_v1_5_from_spki_der(&pub_der_1, &valid_sec, 1)?;
    let mut bad_pad_tok = encrypt_rsa_pkcs1_v1_5_from_spki_der(&pub_der_1, &tok_1, 2)?;
    bad_pad_tok[0] &= 0x7F;
    bad_pad_tok[127] ^= 0xFF; // corrupt RSA block -> invalid PKCS#1 v1.5 padding
    let mut resp1 = PacketWriter::new();
    resp1.write_byte_array(&enc_sec_1);
    resp1.write_byte_array(&bad_pad_tok);
    s_bad_pad.write_raw_packet(0x01, resp1.as_slice()).await?;
    let (id1, payload1) = tokio::time::timeout(PACKET_WAIT, s_bad_pad.read_raw_packet()).await??;
    assert_eq!(id1, 0x00, "invalid verify_token padding must send LoginDisconnect");
    let reason_bad_tok_padding = PacketReader::new(&payload1).read_string()?;

    let (mut s_wrong_tok, pub_der_2, tok_2) = begin_rsa_login("WrongTokVal").await?;
    let enc_sec_2 = encrypt_rsa_pkcs1_v1_5_from_spki_der(&pub_der_2, &valid_sec, 3)?;
    let mut wrong_tok = tok_2.clone();
    wrong_tok[0] ^= 0xFF; // valid PKCS#1 v1.5 padding, wrong 4-byte token value
    let enc_wrong_tok = encrypt_rsa_pkcs1_v1_5_from_spki_der(&pub_der_2, &wrong_tok, 4)?;
    let mut resp2 = PacketWriter::new();
    resp2.write_byte_array(&enc_sec_2);
    resp2.write_byte_array(&enc_wrong_tok);
    s_wrong_tok.write_raw_packet(0x01, resp2.as_slice()).await?;
    let (id2, payload2) =
        tokio::time::timeout(PACKET_WAIT, s_wrong_tok.read_raw_packet()).await??;
    assert_eq!(id2, 0x00, "wrong verify_token content must send LoginDisconnect");
    let reason_wrong_tok_content = PacketReader::new(&payload2).read_string()?;

    assert_eq!(
        reason_bad_tok_padding, reason_wrong_tok_content,
        "V-01 padding oracle regression: invalid padding ({reason_bad_tok_padding}) and wrong token ({reason_wrong_tok_content}) must return identical disconnect text"
    );
    assert!(
        reason_bad_tok_padding.is_ascii(),
        "English mode disconnect must contain zero CJK characters: {reason_bad_tok_padding}"
    );
    assert!(
        !reason_bad_tok_padding.to_ascii_lowercase().contains("decrypt")
            && !reason_bad_tok_padding.to_ascii_lowercase().contains("mismatch"),
        "disconnect text must not leak decrypt vs mismatch oracle distinction: {reason_bad_tok_padding}"
    );

    // Case 3 & Case 4: Valid verify_token with (a) valid 16-byte random secret (HTTP 204),
    // (b) corrupted shared_secret PKCS#1 padding, (c) 15-byte shared_secret, and (d) 32-byte
    // shared_secret MUST ALL perform deterministic implicit rejection (draft-irtf-cfrg-rsa-guidance-10):
    // enable encryption with deterministic keypair-bound secret, STILL query hasJoined, NEVER leak
    // plaintext padding/length errors, emit equal wire lengths, AND produce byte-for-byte identical
    // encrypted wire bytes on 2-query replay (W_1 == W_2) across all 4 ciphertext classes!
    let http_before = mock_http.seen_paths().len();
    let fixed_ciphertexts = [
        encrypt_rsa_pkcs1_v1_5_from_spki_der(&pub_der_1, &[0x44u8; 16], 19)?,
        {
            let mut corrupted =
                encrypt_rsa_pkcs1_v1_5_from_spki_der(&pub_der_1, &[0x44u8; 16], 20)?;
            corrupted[0] &= 0x7F;
            corrupted[127] ^= 0x55;
            corrupted
        },
        encrypt_rsa_pkcs1_v1_5_from_spki_der(&pub_der_1, &[0x55u8; 15], 21)?,
        encrypt_rsa_pkcs1_v1_5_from_spki_der(&pub_der_1, &[0x66u8; 32], 22)?,
    ];
    let mut expected_wire_len: Option<usize> = None;
    for (idx, enc_sec) in fixed_ciphertexts.iter().enumerate() {
        let mut replay_wires: Vec<Vec<u8>> = Vec::with_capacity(2);
        for attempt in 0..2 {
            let (mut s_case, pub_der, tok) = begin_rsa_login("OracleProbe").await?;
            let enc_tok = encrypt_rsa_pkcs1_v1_5_from_spki_der(
                &pub_der,
                &tok,
                10 + (idx * 2 + attempt) as u8,
            )?;
            let mut resp = PacketWriter::new();
            resp.write_byte_array(enc_sec);
            resp.write_byte_array(&enc_tok);
            s_case.write_raw_packet(0x01, resp.as_slice()).await?;

            // Read raw bytes from the TCP socket WITHOUT enabling encryption on the client side:
            // server MUST have switched to AES-128-CFB8 encryption with its deterministic secret,
            // so the wire bytes MUST NOT contain any plaintext disconnect reason or padding error!
            let mut tcp = s_case.into_inner();
            let mut raw_wire = Vec::new();
            let mut buf = [0u8; 512];
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                match tokio::time::timeout(Duration::from_millis(500), tcp.read(&mut buf)).await {
                    Ok(Ok(0)) | Err(_) => break,
                    Ok(Ok(n)) => raw_wire.extend_from_slice(&buf[..n]),
                    Ok(Err(_)) => break,
                }
            }
            assert!(
                !raw_wire.is_empty(),
                "case {idx} attempt {attempt}: server should emit encrypted disconnect frame before closing"
            );
            let wire_lossy = String::from_utf8_lossy(&raw_wire);
            for forbidden_plaintext in [
                "Failed to verify",
                "Failed to decrypt",
                "shared secret",
                "Invalid AES",
                "共享密钥",
                "加密握手",
            ] {
                assert!(
                    !wire_lossy.contains(forbidden_plaintext),
                    "case {idx}: plaintext '{forbidden_plaintext}' leaked on wire before stream encryption!"
                );
            }
            if let Some(prev_len) = expected_wire_len {
                assert_eq!(
                    raw_wire.len(),
                    prev_len,
                    "case {idx}: encrypted disconnect wire length must match across all ciphertext classes"
                );
            } else {
                expected_wire_len = Some(raw_wire.len());
            }
            replay_wires.push(raw_wire);
        }
        assert_eq!(
            replay_wires[0], replay_wires[1],
            "case {idx}: replaying the same shared_secret ciphertext must yield byte-identical encrypted wire output (no 2-query Bleichenbacher distinguisher)"
        );
    }
    let http_after = mock_http.seen_paths().len();
    assert_eq!(
        http_after - http_before,
        8,
        "implicit rejection must unconditionally query hasJoined for all 4x2 shared_secret replay probes"
    );
    assert!(
        handle.online_players().is_empty(),
        "rejected shared_secret probes must NEVER admit any player"
    );

    // Case 5 (Positive regression): Valid RSA-1024 verify_token + valid 16-byte shared_secret
    // authenticates cleanly, enables AES-128-CFB8, finishes Configuration, and enters Play!
    {
        let (mut s_ok, pub_der, tok) = begin_rsa_login("ValidOnlineV01").await?;
        let shared_secret = [0xA7u8; 16];
        let expected_hash = mojang_server_hash("", &shared_secret, &pub_der);
        *accepted_hash.lock().unwrap() = Some(expected_hash);

        let enc_sec = encrypt_rsa_pkcs1_v1_5_from_spki_der(&pub_der, &shared_secret, 30)?;
        let enc_tok = encrypt_rsa_pkcs1_v1_5_from_spki_der(&pub_der, &tok, 31)?;
        let mut resp = PacketWriter::new();
        resp.write_byte_array(&enc_sec);
        resp.write_byte_array(&enc_tok);
        s_ok.write_raw_packet(0x01, resp.as_slice()).await?;
        s_ok.enable_encryption(&shared_secret);

        let ver = ProtocolVersion::V1_21_4;
        loop {
            let (pid, payload) =
                tokio::time::timeout(PACKET_WAIT, s_ok.read_raw_packet()).await??;
            match pid {
                0x03 => {
                    let threshold = PacketReader::new(&payload).read_varint()?;
                    s_ok.set_compression(threshold);
                }
                0x02 => break, // LoginSuccess
                other => bail!("unexpected encrypted Login packet 0x{other:02X}"),
            }
        }
        s_ok.write_raw_packet(LoginAcknowledged::packet_id(), &[])
            .await?;
        let (info_id, info_payload) = ConfigServerbound::ClientInformation {
            locale: "en_US".to_string(),
            view_distance: 2,
            chat_mode: 0,
            chat_colors: true,
            displayed_skin_parts: 0x7F,
            main_hand: 1,
            enable_text_filtering: false,
            allow_server_listings: true,
            particle_status: Some(0),
        }
        .encode(ver);
        s_ok.write_raw_packet(info_id, &info_payload).await?;
        loop {
            let (cid, cpayload) =
                tokio::time::timeout(PACKET_WAIT, s_ok.read_raw_packet()).await??;
            match ConfigClientbound::decode(cid, &cpayload, ver)? {
                ConfigClientbound::ClientboundKnownPacks { packs } => {
                    let (rid, rpayload) = ConfigServerbound::ServerboundKnownPacks { packs }.encode(ver);
                    s_ok.write_raw_packet(rid, &rpayload).await?;
                }
                ConfigClientbound::FinishConfiguration => {
                    let (rid, rpayload) =
                        ConfigServerbound::AcknowledgeFinishConfiguration.encode(ver);
                    s_ok.write_raw_packet(rid, &rpayload).await?;
                    break;
                }
                ConfigClientbound::Disconnect { reason } => {
                    bail!("valid online client disconnected in config: {}", reason.to_plain_text());
                }
                _ => {}
            }
        }
        let expected_uuid = Uuid::parse_str("a1b2c3d4-e5f6-4789-a0b1-c2d3e4f50617")?;
        // Drain encrypted Play join packets until PlayerListHeaderAndFooter (or JoinGame + player online)
        let join_deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_join_game = false;
        while Instant::now() < join_deadline {
            let (pid, _) = tokio::time::timeout(PACKET_WAIT, s_ok.read_raw_packet()).await??;
            if pid == ver.clientbound_ids().join_game {
                saw_join_game = true;
            }
            if pid == ver.clientbound_ids().player_list_header_footer {
                break;
            }
        }
        assert!(saw_join_game, "expected encrypted JoinGame packet after valid RSA login");
        let online_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < online_deadline && handle.get_player(expected_uuid).is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            handle.get_player(expected_uuid).is_some(),
            "valid RSA-1024 online_mode login must enter Play"
        );
    }

    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// V-02: Minecraft 1.19.1–1.19.2 (Protocol 760) Public Key Certificate UUID Binding
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v02_protocol_760_public_key_uuid_binding_over_real_tcp() -> anyhow::Result<()> {
    let real_uuid = Uuid::parse_str("11111111-2222-4333-8444-555555555555")?;
    let real_uuid_hex = real_uuid.simple().to_string();
    let other_uuid = Uuid::parse_str("99999999-8888-4777-8666-555555555555")?;

    let mock_http = LocalMockHasJoined::start(move |path| {
        let name = if path.contains("username=SpoofUuid760") {
            "SpoofUuid760"
        } else if path.contains("username=MissingUuid760") {
            "MissingUuid760"
        } else if path.contains("username=ValidMatch760") {
            "ValidMatch760"
        } else {
            return ("204 No Content", String::new());
        };
        (
            "200 OK",
            format!(r#"{{"id":"{real_uuid_hex}","name":"{name}","properties":[]}}"#),
        )
    })?;

    let mut cfg = base_offline_config();
    cfg.language = ServerLanguage::En;
    cfg.network.online_mode = true;
    cfg.network.compression_threshold = -1;
    let verifier = MojangSessionVerifier::with_endpoint(mock_http.endpoint_url(), false)
        .with_language(ServerLanguage::En);

    let server = ServerBuilder::new(cfg)
        .with_auth_provider(Arc::new(verifier))
        .without_disk_persistence()
        .without_dynamic_plugins()
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let future_ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
        + 3_600_000;

    let run_760_login = |username: &'static str, claimed_uuid: Option<Uuid>, secret_byte: u8| async move {
        let tcp = TcpStream::connect(addr).await?;
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: 760, // Minecraft 1.19.1–1.19.2
                server_address: "127.0.0.1".to_string(),
                server_port: addr.port(),
                next_state: NextState::Login,
            })
            .await?;

        let mut start = PacketWriter::new();
        start.write_string(username);
        start.write_bool(true); // has_sig = true (carries ProfilePublicKey)
        start.write_i64(future_ts_ms);
        start.write_byte_array(&[0x30u8; 32]); // dummy key DER
        start.write_byte_array(&[0xAAu8; 16]); // dummy cert signature
        match claimed_uuid {
            Some(u) => {
                start.write_bool(true);
                start.write_uuid(&u);
            }
            None => {
                start.write_bool(false);
            }
        }
        stream.write_raw_packet(0x00, start.as_slice()).await?;

        let (req_id, req_payload) =
            tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
        ensure!(req_id == 0x01, "expected EncryptionRequest 0x01, got 0x{req_id:02X}");
        let mut r = PacketReader::new(&req_payload);
        let _server_id = r.read_string()?;
        let pub_der = r.read_byte_array()?;
        let verify_token = r.read_byte_array()?;

        let shared_secret = [secret_byte; 16];
        let enc_sec = encrypt_rsa_pkcs1_v1_5_from_spki_der(&pub_der, &shared_secret, secret_byte)?;
        let enc_tok =
            encrypt_rsa_pkcs1_v1_5_from_spki_der(&pub_der, &verify_token, secret_byte + 1)?;
        let mut resp = PacketWriter::new();
        resp.write_byte_array(&enc_sec);
        resp.write_bool(true); // EncryptedToken
        resp.write_byte_array(&enc_tok);
        stream.write_raw_packet(0x01, resp.as_slice()).await?;
        stream.enable_encryption(&shared_secret);

        let (pkt_id, payload) =
            tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
        Ok::<_, anyhow::Error>((stream, pkt_id, payload))
    };

    // 1. Negative attack: protocol 760 LoginStart declares victim's UUID (`other_uuid != real_uuid`)
    //    with a ProfilePublicKey -> MUST be rejected with LoginDisconnect mentioning UUID!
    {
        let (_stream, pkt_id, payload) =
            run_760_login("SpoofUuid760", Some(other_uuid), 0x41).await?;
        assert_eq!(
            pkt_id, 0x00,
            "protocol 760 mismatched client_uuid with ProfilePublicKey must yield LoginDisconnect"
        );
        let reason = PacketReader::new(&payload).read_string()?;
        assert!(
            reason.contains("UUID") && reason.is_ascii(),
            "expected English UUID mismatch disconnect, got: {reason}"
        );
        assert!(handle.online_players().is_empty());
    }

    // 2. Negative attack: protocol 760 LoginStart omits client_uuid (`None`) while carrying
    //    ProfilePublicKey -> MUST also be rejected!
    {
        let (_stream, pkt_id, payload) = run_760_login("MissingUuid760", None, 0x42).await?;
        assert_eq!(
            pkt_id, 0x00,
            "protocol 760 missing client_uuid with ProfilePublicKey must yield LoginDisconnect"
        );
        let reason = PacketReader::new(&payload).read_string()?;
        assert!(reason.contains("UUID"), "unexpected disconnect reason: {reason}");
        assert!(handle.online_players().is_empty());
    }

    // 3. Positive regression: protocol 760 LoginStart with matching `client_uuid == verified_profile.uuid`
    //    succeeds with LoginSuccess (0x02) and enters Play!
    {
        let (mut stream, pkt_id, payload) =
            run_760_login("ValidMatch760", Some(real_uuid), 0x43).await?;
        assert_eq!(
            pkt_id, 0x02,
            "protocol 760 matching client_uuid == verified_profile.uuid must yield LoginSuccess"
        );
        let mut r = PacketReader::new(&payload);
        assert_eq!(r.read_uuid()?, real_uuid);
        assert_eq!(r.read_string()?, "ValidMatch760");

        let ver760 = ProtocolVersion { protocol: 760 };
        let join_deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_join_game = false;
        while Instant::now() < join_deadline {
            let (pid, _) = tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
            if pid == ver760.clientbound_ids().join_game {
                saw_join_game = true;
            }
            if pid == ver760.clientbound_ids().player_list_header_footer {
                break;
            }
        }
        assert!(
            saw_join_game,
            "expected encrypted JoinGame for protocol 760 matching UUID login"
        );
        let online_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < online_deadline && handle.get_player(real_uuid).is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            handle.get_player(real_uuid).is_some(),
            "authenticated protocol 760 player with matching UUID must enter Play"
        );
    }

    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// V-03: ServiceRegistry & EventBus Cross-DSO Safety & Compile-Time ABI Fingerprint
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v03_service_registry_and_event_bus_cross_dso_safety_and_abi_fingerprint(
) -> anyhow::Result<()> {
    // 1. Verify compile-time ABI fingerprint includes core + extension API crates and is non-zero.
    assert!(
        !PLUGIN_ABI_FINGERPRINT.is_empty(),
        "PLUGIN_ABI_FINGERPRINT must be populated by build.rs"
    );
    assert_ne!(
        PLUGIN_ABI_FINGERPRINT_HASH, 0,
        "PLUGIN_ABI_FINGERPRINT_HASH must be non-zero"
    );
    // Domain-separated Arc<T> schema ID must differ from T's schema ID.
    assert_ne!(
        <dyn BedwarsApi as CrossDsoService>::SCHEMA_ID,
        <Arc<dyn BedwarsApi> as CrossDsoService>::SCHEMA_ID,
        "Arc<dyn BedwarsApi> must have domain-separated SCHEMA_ID distinct from dyn BedwarsApi"
    );

    // 2. Verify same-DSO local ServiceRegistry & EventBus never confuse distinct types with
    //    identical local struct name, identical size (16 bytes), and identical alignment (8 bytes).
    let services = ServiceRegistry::new();
    let bus = EventBus::new();
    let forged_hits = Arc::new(AtomicUsize::new(0));
    let safe_hits = Arc::new(AtomicUsize::new(0));

    let (size_a, align_a);
    {
        #[derive(Clone)]
        #[allow(dead_code)]
        struct SharedState {
            raw_ptr: usize,
            raw_len: usize,
        }
        size_a = std::mem::size_of::<SharedState>();
        align_a = std::mem::align_of::<SharedState>();
        services.register_local(SharedState {
            raw_ptr: 0xDEAD_BEEF_CAFE_BABE,
            raw_len: 128,
        });
        assert_eq!(
            services.get_local::<SharedState>().map(|s| s.raw_ptr),
            Some(0xDEAD_BEEF_CAFE_BABE)
        );
        let hits = Arc::clone(&forged_hits);
        bus.register_local::<SharedState, _>("plugin-a", EventPriority::Normal, move |ev| {
            ev.raw_ptr = 0x1;
            hits.fetch_add(1, Ordering::SeqCst);
        });
    }
    {
        #[derive(Clone)]
        struct SharedState {
            text: &'static str,
        }
        assert_eq!(std::mem::size_of::<SharedState>(), size_a);
        assert_eq!(std::mem::align_of::<SharedState>(), align_a);

        // Must NEVER cast plugin-a's `{ usize, usize }` into `&'static str`!
        assert!(
            !services.contains_local::<SharedState>(),
            "distinct local struct with identical name/size/align must not collide in ServiceRegistry"
        );
        assert!(services.get_local::<SharedState>().is_none());

        services.register_local(SharedState {
            text: "safe-isolated-str",
        });
        assert_eq!(
            services.get_local::<SharedState>().map(|s| s.text),
            Some("safe-isolated-str")
        );
        assert_eq!(services.len(), 2);

        let hits = Arc::clone(&safe_hits);
        bus.register_local::<SharedState, _>("plugin-b", EventPriority::Normal, move |ev| {
            assert_eq!(ev.text, "safe-event-payload");
            hits.fetch_add(1, Ordering::SeqCst);
        });
        let mut ev = SharedState {
            text: "safe-event-payload",
        };
        bus.fire_local(&mut ev);
        assert_eq!(forged_hits.load(Ordering::SeqCst), 0);
        assert_eq!(safe_hits.load(Ordering::SeqCst), 1);
    }

    // 3. Verify live server mounting `BedwarsPlugin` publishes `Arc<dyn BedwarsApi>` via
    //    `CrossDsoService` and cleans it up cleanly on graceful shutdown.
    let tmp = tempfile::tempdir()?;
    let cfg = base_offline_config();
    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(a05777mc_bedwars::BedwarsPlugin::with_config_root(
            tmp.path(),
        )))
        .build()?
        .start()?;
    assert!(
        server.services().contains::<Arc<dyn BedwarsApi>>(),
        "BedwarsPlugin must register CrossDsoService Arc<dyn BedwarsApi>"
    );
    let api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .context("expected live Arc<dyn BedwarsApi> from ServiceRegistry")?;
    assert!(api.arenas().is_empty());

    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 1. V-04.1: Per-IP Unauth Connection Cap + Fast Handshake Timeout + Promote Release
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v04_1_unauth_per_ip_limit_and_fast_handshake_timeout_never_stalls_accept(
) -> anyhow::Result<()> {
    let mut cfg = base_offline_config();
    cfg.network.max_unauthenticated_conns_per_ip = 4;
    cfg.network.handshake_timeout_secs = 2;
    cfg.network.read_timeout_secs = 30;
    cfg.network.online_mode = false;

    let server = start_ephemeral_server(cfg)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // 1. Open 4 idle TCP connections from 127.0.0.1 without sending a single byte.
    let opened_at = Instant::now();
    let mut idle_conns = Vec::with_capacity(4);
    for _ in 0..4 {
        idle_conns.push(TcpStream::connect(addr).await?);
    }
    // Allow run_accept_loop to accept all 4 sockets and account their per-IP slots.
    tokio::time::sleep(Duration::from_millis(80)).await;

    // 2. Verify a 5th TCP connection from 127.0.0.1 is rejected/closed immediately (cannot complete
    //    Status Ping or Login while the 4 idle slots are occupied), proving single-IP cap
    //    enforcement without hanging `accept()`.
    let ping_attempt_start = Instant::now();
    let blocked_ping = tokio::time::timeout(
        Duration::from_secs(1),
        MockMcClient::status_ping(addr, "127.0.0.1", addr.port(), 0x55AA),
    )
    .await
    .context("5th connection hung instead of being rejected immediately!")?;
    assert!(
        blocked_ping.is_err(),
        "5th Status Ping from 127.0.0.1 must be rejected immediately while 4 unauth slots are occupied"
    );
    assert!(
        ping_attempt_start.elapsed() < Duration::from_millis(800),
        "rejection must happen immediately without stalling accept()"
    );

    let blocked_login = tokio::time::timeout(
        Duration::from_secs(1),
        MockMcClient::login_direct(addr, "BlockedByCap", "127.0.0.1", addr.port()),
    )
    .await
    .context("6th Login connection hung instead of being rejected immediately!")?;
    assert!(
        blocked_login.is_err(),
        "Login from 127.0.0.1 must also be rejected while all 4 unauth slots are occupied"
    );

    // 3. Wait ~2.5s (well below read_timeout_secs = 30!): verify all 4 idle connections are timed
    //    out and closed by the 2s handshake timeout, releasing the per-IP slots.
    for (idx, mut sock) in idle_conns.into_iter().enumerate() {
        let mut buf = [0u8; 16];
        let read_res = tokio::time::timeout(Duration::from_secs(4), sock.read(&mut buf))
            .await
            .with_context(|| format!("idle socket {idx} was not closed by 2s handshake timeout"))?;
        match read_res {
            Ok(0) | Err(_) => {}
            Ok(n) => bail!("unexpected {n} bytes from server on idle unauth socket {idx}"),
        }
    }
    let elapsed_to_close = opened_at.elapsed();
    assert!(
        elapsed_to_close < Duration::from_secs(10),
        "idle sockets must close via 2s handshake_timeout_secs, not 30s read_timeout_secs (elapsed={elapsed_to_close:?})"
    );
    // Give task drop guards a tiny moment to decrement the per-IP counter cleanly.
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Fresh client can immediately complete Status Ping and log in!
    let ping = MockMcClient::status_ping(addr, "127.0.0.1", addr.port(), 0x56_30_34_31).await?;
    assert_eq!(ping.pong_payload, 0x56_30_34_31);

    let (fresh, _) = login_ready(addr, ProtocolVersion::V1_8_9, "FreshAfterIdle").await?;
    let fresh_uuid = fresh.uuid().expect("fresh uuid");
    assert!(handle.get_player(fresh_uuid).is_some());
    fresh.disconnect().await?;
    assert!(wait_player_offline(&handle, fresh_uuid, Duration::from_secs(3)).await);

    // 4. Verify that completing login (`promote`) releases the unauth slot so 6 authenticated
    //    players from 127.0.0.1 can stay online simultaneously even when
    //    `max_unauthenticated_conns_per_ip = 4`!
    let mut authed_clients = Vec::with_capacity(6);
    for i in 0..6 {
        let name = format!("Promoted{i}");
        let (client, _) = login_ready(addr, ProtocolVersion::V1_8_9, &name).await?;
        authed_clients.push(client);
    }
    assert_eq!(
        handle.online_players().len(),
        6,
        "all 6 authenticated players from 127.0.0.1 must stay online simultaneously (> cap 4)"
    );
    // And a fresh Status Ping still works immediately because promoted players hold 0 unauth slots!
    let ping_while_6_online =
        MockMcClient::status_ping(addr, "127.0.0.1", addr.port(), 0x1234_5678).await?;
    assert_eq!(ping_while_6_online.pong_payload, 0x1234_5678);

    for c in authed_clients {
        let _ = c.disconnect().await;
    }
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 2. V-04.2: Play PPS Flood Limiter + Innocent Victim Protection + Chat Rate Limit
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v04_2_play_pps_flood_kicks_attacker_and_spares_victim_plus_chat_rate_limit(
) -> anyhow::Result<()> {
    let mut cfg = base_offline_config();
    cfg.network.max_play_packets_per_sec = 80; // burst = 160
    cfg.network.online_mode = false;
    cfg.language = ServerLanguage::En;

    let server = start_ephemeral_server(cfg)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let (mut victim, _) = login_ready(addr, ProtocolVersion::V1_8_9, "Victim").await?;
    let (mut attacker, _) = login_ready(addr, ProtocolVersion::V1_8_9, "Attacker").await?;
    let victim_uuid = victim.uuid().expect("victim uuid");
    let attacker_uuid = attacker.uuid().expect("attacker uuid");

    // Settle initial join / spawn packets for both players.
    let _ = victim.collect_for(Duration::from_millis(120), true).await?;
    let _ = attacker.collect_for(Duration::from_millis(120), true).await?;

    // 1. Chat token-bucket rate limit (burst = 10, refill = 3/s):
    //    Attacker sends 15 rapid chat messages -> first 10 broadcast, remaining receive bilingual
    //    rate-limit warning and are NOT broadcast to Victim!
    for i in 0..15 {
        attacker.send_chat(format!("burst_chat_{i:02}")).await?;
    }
    let victim_packets = victim.collect_for(Duration::from_millis(300), true).await?;
    let attacker_packets = attacker.collect_for(Duration::from_millis(300), true).await?;

    let victim_burst_msgs: Vec<String> = victim_packets
        .iter()
        .filter_map(|p| match p {
            PlayClientbound::ChatMessage { message, .. } => {
                let text = message.to_plain_text();
                text.contains("burst_chat_").then_some(text)
            }
            _ => None,
        })
        .collect();
    let attacker_rate_warnings: Vec<String> = attacker_packets
        .iter()
        .filter_map(|p| match p {
            PlayClientbound::ChatMessage { message, .. } => {
                let text = message.to_plain_text();
                (text.contains("too fast") || text.contains("过于频繁")).then_some(text)
            }
            _ => None,
        })
        .collect();

    assert!(
        (10..=11).contains(&victim_burst_msgs.len()),
        "expected ~10 burst chat messages delivered to Victim, got {}: {victim_burst_msgs:?}",
        victim_burst_msgs.len()
    );
    assert!(
        !victim_burst_msgs.iter().any(|m| m.contains("burst_chat_14")),
        "rate-limited message burst_chat_14 must NOT be broadcast to Victim"
    );
    assert!(
        attacker_rate_warnings.len() >= 4,
        "Attacker must receive rate-limit warnings for messages beyond burst 10, got {:?}",
        attacker_rate_warnings
    );
    for w in &attacker_rate_warnings {
        assert!(
            w.is_ascii(),
            "English chat rate-limit warning must have zero CJK characters: {w}"
        );
    }

    // Wait briefly so attacker's Play PPS token bucket refills cleanly before flood test.
    tokio::time::sleep(Duration::from_millis(250)).await;

    // 2. Play PPS flood: Attacker blasts 250 rapid `Animation` packets in a tight burst
    //    (> burst 160 at max_play_packets_per_sec = 80).
    for _ in 0..250 {
        if attacker.send_animation().await.is_err() {
            break;
        }
    }

    // Attacker MUST be kicked by the Play PPS limiter (Disconnect packet or EOF) and removed.
    let mut saw_pps_disconnect_or_eof = false;
    for _ in 0..64 {
        match attacker.recv_play_timeout(Duration::from_secs(2)).await {
            Ok(PlayClientbound::Disconnect { reason }) => {
                let text = reason.to_plain_text();
                assert!(
                    text.contains("too rapidly") || text.contains("发送数据包过于频繁"),
                    "unexpected PPS kick reason: {text}"
                );
                assert!(
                    text.is_ascii(),
                    "English PPS disconnect reason must contain zero CJK characters: {text}"
                );
                saw_pps_disconnect_or_eof = true;
                break;
            }
            Ok(_) => continue,
            Err(_) => {
                saw_pps_disconnect_or_eof = true;
                break;
            }
        }
    }
    assert!(
        saw_pps_disconnect_or_eof,
        "Attacker flooding 250 Animation packets must receive Disconnect or EOF"
    );
    assert!(
        wait_player_offline(&handle, attacker_uuid, Duration::from_secs(3)).await,
        "Attacker must be disconnected and removed from server"
    );

    // 3. Victim stays 100% connected, received coalesced animations (far fewer than 250), can move,
    //    and can still send & receive chat without ever being congestion-kicked!
    let victim_during_flood = victim.collect_for(Duration::from_millis(250), true).await?;
    let victim_anim_count = victim_during_flood
        .iter()
        .filter(|p| matches!(p, PlayClientbound::Animation { .. }))
        .count();
    assert!(
        victim_anim_count < 60,
        "20 Hz visual coalescing + PPS limiter should shield Victim from animation flood (got {victim_anim_count})"
    );
    assert!(
        handle.get_player(victim_uuid).is_some(),
        "Victim must stay 100% connected after Attacker's Play PPS flood"
    );

    victim.send_position(1.5, 4.0, 0.5, true).await?;
    victim.send_chat("victim_still_healthy_after_flood").await?;
    victim
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message
                    .to_plain_text()
                    .contains("victim_still_healthy_after_flood") =>
            {
                Some(())
            }
            _ => None,
        })
        .await
        .context("Victim failed to receive chat echo after Attacker flood")?;

    victim.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 3. V-04.3: Shared ClickWindow NbtBudget + Creative Book-Ban Protection
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v04_3_click_window_shared_nbt_budget_and_creative_book_ban_protection(
) -> anyhow::Result<()> {
    let mut cfg = base_offline_config();
    cfg.world.gamemode = GameMode::Creative;
    cfg.network.online_mode = false;
    cfg.network.compression_threshold = 256;

    let server = start_ephemeral_server(cfg)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let (mut observer_189, _) = login_ready(addr, ProtocolVersion::V1_8_9, "Observer189").await?;
    let (mut creative_attacker, _) =
        login_ready(addr, ProtocolVersion::V1_8_9, "CreativeAtk").await?;
    let observer_uuid = observer_189.uuid().expect("observer uuid");
    let attacker_uuid = creative_attacker.uuid().expect("attacker uuid");
    let attacker_eid = handle
        .get_player(attacker_uuid)
        .expect("attacker snapshot")
        .entity_id;

    // Select hotbar slot 0 (inventory slot 36) and settle initial join traffic.
    creative_attacker.send_held_item_change(0).await?;
    let _ = observer_189
        .collect_for(Duration::from_millis(150), true)
        .await?;
    let _ = creative_attacker
        .collect_for(Duration::from_millis(150), true)
        .await?;

    // 1. Creative Book-Ban attack: put oversized (> 32 KiB) NBT with dense legacy color-code lore
    //    and 60 book pages into held hotbar slot 36 AND also drop it via slot = -1.
    let book_ban_nbt = build_creative_book_ban_nbt();
    let book_ban_item = ItemStack::new(387, 1, 0).with_nbt(book_ban_nbt.clone());
    creative_attacker
        .send_creative_inventory_action(36, Some(book_ban_item.clone()))
        .await?;

    // Verify CreativeAttacker receives SetSlot resync for slot 36 with `nbt_bytes == None` (stripped!).
    let (resynced_item, _) = creative_attacker
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::SetSlot {
                window_id: 0,
                slot: 36,
                item,
            } => Some(item.clone()),
            _ => None,
        })
        .await
        .context("CreativeAttacker did not receive stripped SetSlot resync for slot 36")?;
    let resynced = resynced_item.expect("slot 36 item must remain present with stripped NBT");
    assert_eq!(resynced.item_id, 387);
    assert_eq!(
        resynced.nbt_bytes, None,
        "oversized/Book-Ban NBT in CreativeInventoryAction slot 36 must be stripped"
    );
    assert_eq!(
        handle
            .get_player_slot(attacker_uuid, 36)
            .and_then(|s| s.nbt_bytes),
        None,
        "server inventory slot 36 must store stripped item with nbt_bytes == None"
    );

    // Verify Observer189 receives sanitized EntityEquipment (nbt_bytes == None) and is NOT kicked!
    let (eq_item, _) = observer_189
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::EntityEquipment {
                entity_id,
                slot: 0,
                item,
            } if *entity_id == attacker_eid => Some(item.clone()),
            _ => None,
        })
        .await
        .context("Observer189 did not receive EntityEquipment for CreativeAttacker")?;
    assert_eq!(
        eq_item.and_then(|s| s.nbt_bytes),
        None,
        "EntityEquipment broadcast to Observer189 must carry stripped nbt_bytes == None"
    );

    // Also drop the Book-Ban item via `slot = -1` and verify Observer189 stays connected & healthy!
    creative_attacker
        .send_creative_inventory_action(-1, Some(book_ban_item))
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let _ = observer_189
        .collect_for(Duration::from_millis(120), true)
        .await?;

    // Positive regression: small, valid Creative item NBT IS preserved intact.
    let valid_small_nbt = build_valid_small_creative_nbt();
    creative_attacker
        .send_creative_inventory_action(
            36,
            Some(ItemStack::new(276, 1, 0).with_nbt(valid_small_nbt.clone())),
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        handle
            .get_player_slot(attacker_uuid, 36)
            .and_then(|s| s.nbt_bytes),
        Some(valid_small_nbt),
        "valid small Creative NBT must remain intact"
    );

    assert!(
        handle.get_player(observer_uuid).is_some(),
        "Observer189 must stay 100% connected after Creative Book-Ban hold & drop"
    );
    observer_189.send_chat("observer189_alive_after_bookban").await?;
    observer_189
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message
                    .to_plain_text()
                    .contains("observer189_alive_after_bookban") =>
            {
                Some(())
            }
            _ => None,
        })
        .await
        .context("Observer189 chat echo failed after Creative Book-Ban test")?;

    // 2. 1.20.5+ (protocol 769 / Minecraft 1.21.4) multi-slot `ClickWindow` shared `NbtBudget`:
    //    Each individual changed slot carries 2,000 empty TAG_Compounds (well under 32,768),
    //    so 1 slot succeeds, while 18 slots in a single ClickWindow (~36,054 nodes > 32,768)
    //    exceed the shared per-packet NbtBudget and cleanly disconnect the attacker without OOM!
    {
        let ver = ProtocolVersion::V1_21_4;
        assert_eq!(ver.protocol, 769);
        let (mut click_attacker, _) = login_ready(addr, ver, "ClickBudget769").await?;
        let click_uuid = click_attacker.uuid().expect("769 uuid");
        assert!(
            click_attacker.compression_threshold().is_some(),
            "compression should be enabled for realistic tiny wire-size NBT amplification payload"
        );

        let click_id = ver.serverbound_ids().click_window;
        let sword_id = translate_item_id(276, 0, ver);
        let custom_data_id =
            data_component_name_to_id(ver.protocol, "custom_data").expect("769 custom_data id");
        let per_slot_nbt = build_compact_network_compound_list_nbt(2_000);

        let build_click_window_769 = |slot_count: i32| -> Vec<u8> {
            let mut w = PacketWriter::new();
            w.write_varint(0); // window_id (VarInt on >= 768)
            w.write_varint(1); // state_id
            w.write_i16(36); // clicked slot
            w.write_i8(0); // button
            w.write_varint(0); // mode = pickup
            w.write_varint(slot_count);
            for idx in 0..slot_count {
                w.write_i16(idx as i16);
                w.write_varint(1); // count
                w.write_varint(sword_id);
                w.write_varint(1); // 1 added component
                w.write_varint(0); // 0 removed components
                w.write_varint(custom_data_id);
                w.write_bytes(&per_slot_nbt);
            }
            w.write_varint(0); // empty carried item
            w.into_inner()
        };

        // Positive check: 1 changed slot (2,000 nodes < 32,768) is accepted cleanly.
        click_attacker
            .send_raw_play(click_id, &build_click_window_769(1))
            .await?;
        click_attacker.send_chat("single_slot_budget_ok").await?;
        click_attacker
            .recv_until(PACKET_WAIT, true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("single_slot_budget_ok") =>
                {
                    Some(())
                }
                _ => None,
            })
            .await
            .context("single 2k-node ClickWindow slot should succeed")?;

        // Attack: 18 changed slots (each 2k nodes, combined ~36,054 > 32,768 shared NbtBudget).
        click_attacker
            .send_raw_play(click_id, &build_click_window_769(18))
            .await?;
        assert!(
            wait_player_offline(&handle, click_uuid, Duration::from_secs(3)).await,
            "1.21.4 (769) multi-slot ClickWindow exceeding shared NbtBudget must be cleanly disconnected"
        );
        let _ = click_attacker.disconnect().await;
    }

    // Observer189 remains completely healthy after the 769 ClickWindow budget attack too.
    assert!(handle.get_player(observer_uuid).is_some());
    observer_189
        .send_chat("observer189_still_healthy_at_end")
        .await?;
    observer_189
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message
                    .to_plain_text()
                    .contains("observer189_still_healthy_at_end") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    creative_attacker.disconnect().await?;
    observer_189.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 4. V-05: max_chunks_per_tick Async Streaming + Idle Chunk GC + generate_structures
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v05_max_chunks_per_tick_async_streaming_idle_gc_and_generate_structures(
) -> anyhow::Result<()> {
    let world_dir = tempfile::tempdir()?;
    let seed = 42i64;

    let mut cfg = base_offline_config();
    cfg.world.level_type = "default".to_string();
    cfg.world.seed = seed;
    cfg.world.generate_structures = true;
    cfg.world.view_distance = 4;
    cfg.performance.chunk_load_threads = 2;
    cfg.performance.max_chunks_per_tick = 4;

    let server = ServerBuilder::new(cfg)
        .with_world_dir(world_dir.path())
        .without_dynamic_plugins()
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let world = server.world();

    // 1. Connect real TCP 1.8.9 client and verify immediate initial chunks (<= 4 + spawn chunk)
    //    arrive BEFORE PlayerPositionAndLook, and remaining chunks stream across subsequent ticks
    //    until all `(2*4 + 1)^2 = 81` chunks have arrived smoothly without blocking login!
    let mut client = MockMcClient::connect_and_login_version(
        addr,
        ProtocolVersion::V1_8_9,
        "ChunkStreamUser",
    )
    .await?;
    let client_uuid = client.uuid().expect("client uuid");

    let mut received_chunks: HashSet<(i32, i32)> = HashSet::new();
    let mut pre_pos_chunks: HashSet<(i32, i32)> = HashSet::new();
    let (_, pre_packets) = client
        .recv_until(Duration::from_secs(8), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    for pkt in &pre_packets {
        if let PlayClientbound::ChunkData {
            chunk_x,
            chunk_z,
            primary_bit_mask,
            ..
        }
        | PlayClientbound::ChunkDataWithBlockEntities {
            chunk_x,
            chunk_z,
            primary_bit_mask,
            ..
        } = pkt
        {
            if *primary_bit_mask != 0 {
                pre_pos_chunks.insert((*chunk_x, *chunk_z));
                received_chunks.insert((*chunk_x, *chunk_z));
            }
        }
    }

    assert!(
        !pre_pos_chunks.is_empty() && pre_pos_chunks.len() <= 5,
        "expected <= 4 (+ spawn) immediate chunks before PlayerPositionAndLook with max_chunks_per_tick=4, got {}",
        pre_pos_chunks.len()
    );
    assert!(
        pre_pos_chunks.contains(&(0, 0)),
        "spawn chunk (0, 0) must be delivered before PlayerPositionAndLook"
    );

    // Continue receiving tick-paced chunks until all 81 chunks in -4..=4 x -4..=4 arrive.
    let stream_deadline = Instant::now() + Duration::from_secs(10);
    while received_chunks.len() < 81 && Instant::now() < stream_deadline {
        let remaining = stream_deadline.saturating_duration_since(Instant::now());
        match client
            .recv_play_timeout(remaining.min(Duration::from_millis(500)))
            .await
        {
            Ok(PlayClientbound::KeepAlive { keep_alive_id }) => {
                client.send_keep_alive(keep_alive_id).await?;
            }
            Ok(
                PlayClientbound::ChunkData {
                    chunk_x,
                    chunk_z,
                    primary_bit_mask,
                    ..
                }
                | PlayClientbound::ChunkDataWithBlockEntities {
                    chunk_x,
                    chunk_z,
                    primary_bit_mask,
                    ..
                },
            ) if primary_bit_mask != 0 => {
                received_chunks.insert((chunk_x, chunk_z));
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    assert_eq!(
        received_chunks.len(),
        81,
        "async chunk streaming must deliver all (2*4+1)^2 = 81 chunks smoothly, got {}",
        received_chunks.len()
    );
    assert!(
        received_chunks.len() > pre_pos_chunks.len(),
        "remaining chunks must be streamed across ticks after PlayerPositionAndLook"
    );
    for cx in -4..=4 {
        for cz in -4..=4 {
            assert!(
                received_chunks.contains(&(cx, cz)),
                "missing streamed chunk ({cx}, {cz})"
            );
        }
    }

    // 2. Verify `generate_structures = true` produced deterministic structure blocks in generated
    //    chunks while spawn chunk `(0, 0)` stayed completely unobstructed (identical to no-structure).
    let no_struct_gen = TerrainGenerator::with_structures(seed, false);
    let expected_spawn_chunk = no_struct_gen.generate_chunk(ChunkPos::new(0, 0));
    for lx in 0..16 {
        for lz in 0..16 {
            for y in 0..128 {
                let actual = world.get_block(BlockPos::new(lx as i32, y as i32, lz as i32));
                let expected = expected_spawn_chunk.get_block(lx, y, lz);
                assert_eq!(
                    actual, expected,
                    "spawn chunk (0, 0) block at ({lx}, {y}, {lz}) must stay unobstructed by structures"
                );
            }
        }
    }

    // Check generated chunks around spawn (extending up to radius 8 if needed) for structure blocks.
    let mut found_structure_chunk: Option<ChunkPos> = None;
    'find_struct: for radius in [4i32, 8] {
        for cx in -radius..=radius {
            for cz in -radius..=radius {
                if (-1..=1).contains(&cx) && (-1..=1).contains(&cz) {
                    continue;
                }
                let cpos = ChunkPos::new(cx, cz);
                let plain = no_struct_gen.generate_chunk(cpos);
                let base_x = cx * 16;
                let base_z = cz * 16;
                // Sample structure interior columns (4..=10, 4..=10) at dungeon Y (10..=16) and
                // surface heights (60..=110) where villages/wells/dungeons generate.
                for lx in (4..=10).step_by(2) {
                    for lz in (4..=10).step_by(2) {
                        for y in [12usize, 14, 15].into_iter().chain(62..=105) {
                            let actual = world.get_block(BlockPos::new(
                                base_x + lx as i32,
                                y as i32,
                                base_z + lz as i32,
                            ));
                            if actual != plain.get_block(lx, y, lz) {
                                found_structure_chunk = Some(cpos);
                                break 'find_struct;
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(
        found_structure_chunk.is_some(),
        "generate_structures = true must emit deterministic structure blocks in TerrainGenerator world"
    );

    // 3. Teleport player far away to chunk `(40, 40)`, edit a block there (confirming writable
    //    Anvil persistence), teleport back & disconnect, then verify idle chunk unloading drops
    //    `world.loaded_chunk_count()` while preserving the edited block when reloaded from Anvil!
    let distant_cpos = ChunkPos::new(40, 40);
    let edit_pos = BlockPos::new(distant_cpos.x * 16 + 5, 130, distant_cpos.z * 16 + 5);
    let distant_loc = Location::new(
        (distant_cpos.x * 16 + 5) as f64 + 0.5,
        132.0,
        (distant_cpos.z * 16 + 5) as f64 + 0.5,
        0.0,
        0.0,
        false,
    );
    handle.teleport_player(client_uuid, distant_loc)?;
    client
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { x, z, .. }
                if (x - distant_loc.x).abs() < 1.0 && (z - distant_loc.z).abs() < 1.0 =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    client
        .send_position(distant_loc.x, distant_loc.y, distant_loc.z, false)
        .await?;
    // Allow distant chunks around (40, 40) to load & stream.
    let _ = client.collect_for(Duration::from_millis(400), true).await?;

    let marker_block = BlockState::new(block::DIAMOND_BLOCK, 0);
    handle.set_block_in("world", edit_pos, marker_block);
    assert_eq!(
        world.get_block_if_loaded(edit_pos),
        Some(marker_block),
        "edited block in distant chunk (40, 40) must be present in memory before unload"
    );
    let peak_loaded = world.loaded_chunk_count();
    assert!(
        peak_loaded >= 82,
        "expected >= 82 loaded chunks after spawn + distant teleport, got {peak_loaded}"
    );

    // Move player back to spawn and disconnect so all chunks become unreferenced.
    let spawn_loc = world.spawn_location();
    handle.teleport_player(client_uuid, spawn_loc)?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    client.disconnect().await?;
    assert!(wait_player_offline(&handle, client_uuid, Duration::from_secs(3)).await);

    // Wait for the real production tick-loop idle chunk GC sweep (CHUNK_UNLOAD_GRACE_MS = 30s,
    // sweep every 100 ticks / 5s, up to 128 chunks per sweep) to unload idle chunks onto Anvil!
    // Note: ONLY poll `is_chunk_loaded` & `loaded_chunk_count` (neither refreshes `last_accessed_ms`).
    let gc_deadline = Instant::now() + Duration::from_secs(48);
    while Instant::now() < gc_deadline {
        if !world.is_chunk_loaded(distant_cpos) && world.loaded_chunk_count() < peak_loaded / 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let after_gc_loaded = world.loaded_chunk_count();
    assert!(
        !world.is_chunk_loaded(distant_cpos),
        "production idle chunk GC must unload distant chunk {distant_cpos:?} (loaded={after_gc_loaded}, peak={peak_loaded})"
    );
    assert!(
        after_gc_loaded < peak_loaded,
        "idle chunk unloading must drop world.loaded_chunk_count() below peak ({after_gc_loaded} vs {peak_loaded})"
    );
    assert!(
        world.get_block_if_loaded(edit_pos).is_none(),
        "distant chunk must truly be evicted from RAM before reload verification"
    );

    // Reload from Anvil disk and confirm the edited block was saved & restored intact!
    assert_eq!(
        world.get_block(edit_pos),
        marker_block,
        "edited block in distant chunk must survive idle GC unload + Anvil disk reload!"
    );

    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 5. V-06: Hardened Defaults + Persistent ops.json & banned-players.json + Ban Commands
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v06_ops_and_bans_persist_across_restart_and_ban_unban_banlist_commands(
) -> anyhow::Result<()> {
    let data_dir = tempfile::tempdir()?;
    let world_dir = tempfile::tempdir()?;

    // Copy workspace `config/owner_announcer.toml` UNMODIFIED into tempdir (NEVER edit original!).
    let workspace_owner_raw =
        std::fs::read_to_string(repo_root().join("config/owner_announcer.toml"))?;
    assert!(
        !workspace_owner_raw.contains("allow_offline_username_match"),
        "workspace config/owner_announcer.toml should not opt into insecure offline matching"
    );
    let parsed_owner_cfg = OwnerAnnouncerConfig::from_toml_str(&workspace_owner_raw)?;
    assert!(
        !parsed_owner_cfg.allow_offline_username_match,
        "V-06.1: omitting allow_offline_username_match in TOML must default to false"
    );
    assert!(
        !ServerConfig::default().plugins.example_plugin,
        "V-06.2: PluginConfig::default().example_plugin must default to false"
    );
    let owner_toml_copy = data_dir.path().join("owner_announcer.toml");
    std::fs::write(&owner_toml_copy, &workspace_owner_raw)?;

    let make_server_cfg = || {
        let mut cfg = base_offline_config();
        cfg.language = ServerLanguage::Zh;
        cfg.network.online_mode = false;
        cfg.plugins.enabled = false;
        cfg.plugins.directory = data_dir.path().join("plugins").display().to_string();
        cfg
    };

    let admin_uuid;
    let griefer_uuid;

    // ------------------------------------------------------------------------
    // Server #1: Verify V-06.1 spoofing blocked, /op Admin, /ban Griefer, /banlist, shutdown
    // ------------------------------------------------------------------------
    {
        let server1 = ServerBuilder::new(make_server_cfg())
            .with_world_dir(world_dir.path())
            .with_data_dir(data_dir.path())
            .with_plugin(Box::new(OwnerAnnouncerPlugin::with_config_path(
                owner_toml_copy.clone(),
            )))
            .without_dynamic_plugins()
            .build()?
            .start()?;
        let addr1 = server1.local_addr();
        let handle1 = server1.server_handle();

        // Connect Admin first so we observe all join broadcasts.
        let (mut admin, _) = login_ready(addr1, ProtocolVersion::V1_8_9, "Admin").await?;
        admin_uuid = admin.uuid().expect("admin uuid");
        let _ = admin.collect_for(Duration::from_millis(120), true).await?;

        // V-06.1: Offline client logging in as "a05777" MUST NOT trigger "腐竹降临" owner banner!
        let (mut spoof_owner, spoof_initial) =
            login_ready(addr1, ProtocolVersion::V1_8_9, "a05777").await?;
        let spoof_more = spoof_owner
            .collect_for(Duration::from_millis(200), true)
            .await?;
        let admin_seen = admin.collect_for(Duration::from_millis(250), true).await?;
        for pkt in spoof_initial
            .iter()
            .chain(spoof_more.iter())
            .chain(admin_seen.iter())
        {
            if let PlayClientbound::ChatMessage { message, .. } = pkt {
                let text = message.to_plain_text();
                assert!(
                    !text.contains("腐竹降临"),
                    "V-06.1 regression: offline spoof 'a05777' triggered owner banner: {text}"
                );
            }
        }
        let spoof_uuid = spoof_owner.uuid().expect("spoof uuid");
        spoof_owner.disconnect().await?;
        assert!(wait_player_offline(&handle1, spoof_uuid, Duration::from_secs(3)).await);

        // Connect Griefer.
        let (mut griefer, _) = login_ready(addr1, ProtocolVersion::V1_8_9, "Griefer").await?;
        griefer_uuid = griefer.uuid().expect("griefer uuid");
        let _ = griefer.collect_for(Duration::from_millis(100), true).await?;

        // Run console commands: /op Admin, /ban Griefer cheating test, /banlist
        assert!(matches!(
            dispatch_console(&server1, "/op Admin"),
            CommandDispatchResult::Executed
        ));
        assert!(
            server1.permissions().is_op(admin_uuid),
            "/op Admin must grant OP"
        );

        assert!(matches!(
            dispatch_console(&server1, "/ban Griefer cheating test"),
            CommandDispatchResult::Executed
        ));
        assert!(matches!(
            dispatch_console(&server1, "/banlist"),
            CommandDispatchResult::Executed
        ));

        // Verify Griefer is immediately kicked with ban reason.
        let mut griefer_saw_kick = false;
        for _ in 0..32 {
            match griefer.recv_play_timeout(Duration::from_secs(2)).await {
                Ok(PlayClientbound::Disconnect { reason }) => {
                    let text = reason.to_plain_text();
                    assert!(
                        text.contains("cheating test"),
                        "Griefer kick must include ban reason 'cheating test', got: {text}"
                    );
                    griefer_saw_kick = true;
                    break;
                }
                Ok(_) => continue,
                Err(_) => {
                    griefer_saw_kick = true;
                    break;
                }
            }
        }
        assert!(griefer_saw_kick, "Griefer must be immediately kicked by /ban");
        assert!(wait_player_offline(&handle1, griefer_uuid, Duration::from_secs(3)).await);

        // Verify /banlist as Admin over real TCP lists Griefer + reason, and server1.list_bans() matches.
        let bans1 = server1.list_bans();
        assert_eq!(bans1.len(), 1);
        assert_eq!(bans1[0].name.as_deref(), Some("griefer"));
        assert_eq!(bans1[0].reason, "cheating test");

        admin.send_command("/banlist").await?;
        let admin_banlist = admin.collect_for(Duration::from_millis(250), true).await?;
        let banlist_text: String = admin_banlist
            .iter()
            .filter_map(|p| match p {
                PlayClientbound::ChatMessage { message, .. } => Some(message.to_plain_text()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            banlist_text.to_ascii_lowercase().contains("griefer")
                && banlist_text.contains("cheating test"),
            "/banlist output must list Griefer and reason 'cheating test', got:\n{banlist_text}"
        );

        // Verify reconnect attempt by Griefer is rejected with the ban reason.
        match MockMcClient::login_direct(addr1, "Griefer", "127.0.0.1", addr1.port()).await? {
            LoginOutcome::Disconnected(reason) => {
                let text = reason.to_plain_text();
                assert!(
                    text.contains("cheating test"),
                    "banned reconnect rejection must include reason 'cheating test', got: {text}"
                );
            }
            LoginOutcome::Success { .. } => {
                bail!("banned player Griefer must be rejected on reconnect");
            }
        }

        admin.disconnect().await?;
        server1.shutdown();
        server1.wait_stopped().await;
    }

    // Verify `ops.json` and `banned-players.json` exist on disk inside `data_dir`!
    let ops_path = data_dir.path().join("ops.json");
    let bans_path = data_dir.path().join("banned-players.json");
    assert!(ops_path.is_file(), "ops.json must be persisted in data_dir");
    assert!(
        bans_path.is_file(),
        "banned-players.json must be persisted in data_dir"
    );

    // ------------------------------------------------------------------------
    // Server #2: Restart pointing to the SAME `data_dir` and verify persistence + /unban + /pardon
    // ------------------------------------------------------------------------
    {
        let server2 = ServerBuilder::new(make_server_cfg())
            .with_world_dir(world_dir.path())
            .with_data_dir(data_dir.path())
            .without_dynamic_plugins()
            .build()?
            .start()?;
        let addr2 = server2.local_addr();
        let handle2 = server2.server_handle();

        // Admin STILL has OP after restart!
        assert!(
            server2.permissions().is_op(admin_uuid),
            "Admin must retain OP status across server restart via ops.json"
        );

        // Griefer is STILL banned after restart!
        match MockMcClient::login_direct(addr2, "Griefer", "127.0.0.1", addr2.port()).await? {
            LoginOutcome::Disconnected(reason) => {
                let text = reason.to_plain_text();
                assert!(
                    text.contains("cheating test"),
                    "persisted ban after restart must preserve reason 'cheating test', got: {text}"
                );
            }
            LoginOutcome::Success { .. } => {
                bail!("Griefer must remain banned after server restart!");
            }
        }

        // Verify Admin can also run OP-only `/banlist` over real TCP after restart without re-OPing.
        let (mut admin2, _) = login_ready(addr2, ProtocolVersion::V1_8_9, "Admin").await?;
        let _ = admin2.collect_for(Duration::from_millis(100), true).await?;
        admin2.send_command("/banlist").await?;
        let post_restart_banlist = admin2.collect_for(Duration::from_millis(250), true).await?;
        assert!(
            post_restart_banlist.iter().any(|p| match p {
                PlayClientbound::ChatMessage { message, .. } => {
                    message
                        .to_plain_text()
                        .to_ascii_lowercase()
                        .contains("griefer")
                }
                _ => false,
            }),
            "Admin must retain OP permission to execute /banlist after restart"
        );

        // Run `/unban Griefer` -> verify Griefer can immediately reconnect and enter Play!
        assert!(matches!(
            dispatch_console(&server2, "/unban Griefer"),
            CommandDispatchResult::Executed
        ));
        let (griefer_back, _) = login_ready(addr2, ProtocolVersion::V1_8_9, "Griefer").await?;
        assert_eq!(griefer_back.uuid(), Some(griefer_uuid));
        assert!(handle2.get_player(griefer_uuid).is_some());
        griefer_back.disconnect().await?;
        assert!(wait_player_offline(&handle2, griefer_uuid, Duration::from_secs(3)).await);

        // Also verify `/pardon` alias works end-to-end!
        assert!(matches!(
            dispatch_console(&server2, "/ban PardonTarget alias check"),
            CommandDispatchResult::Executed
        ));
        assert!(
            matches!(
                MockMcClient::login_direct(addr2, "PardonTarget", "127.0.0.1", addr2.port())
                    .await?,
                LoginOutcome::Disconnected(_)
            ),
            "PardonTarget must be rejected while banned"
        );
        assert!(matches!(
            dispatch_console(&server2, "/pardon PardonTarget"),
            CommandDispatchResult::Executed
        ));
        let (pardoned, _) = login_ready(addr2, ProtocolVersion::V1_8_9, "PardonTarget").await?;
        let pardoned_uuid = pardoned.uuid().expect("pardoned uuid");
        assert!(handle2.get_player(pardoned_uuid).is_some());
        pardoned.disconnect().await?;

        admin2.disconnect().await?;
        server2.shutdown();
        server2.wait_stopped().await;
    }

    // Verify `banned-players.json` no longer contains "Griefer" (or "PardonTarget") after shutdown!
    let final_bans_raw = std::fs::read_to_string(&bans_path)?;
    assert!(
        !final_bans_raw.to_ascii_lowercase().contains("griefer")
            && !final_bans_raw.to_ascii_lowercase().contains("pardontarget"),
        "banned-players.json must no longer contain unbanned players after shutdown, got:\n{final_bans_raw}"
    );
    let parsed_final_bans: Vec<serde_json::Value> = serde_json::from_str(&final_bans_raw)?;
    assert!(
        parsed_final_bans.is_empty(),
        "expected empty banned-players.json array after unban + pardon"
    );

    Ok(())
}

// ============================================================================
// V-07: Bounded Offline JSON Persistence (Skins, BedWars Stats, KillTitle)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v07_bounded_offline_storage_skins_bedwars_stats_and_killtitle() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;

    // Verify hardened production default caps.
    assert_eq!(MAX_OVERRIDE_ENTRIES, 10_000);
    assert_eq!(MAX_STATS_ENTRIES, 50_000);
    assert_eq!(MAX_PERSISTED_KILL_ENTRIES, 50_000);

    // 1. SkinStorage bounded LRU eviction for offline UUID overrides
    {
        let skins_path = dir.path().join("skins_cache.json");
        let storage = SkinStorage::with_max_override_entries(skins_path.clone(), 6);
        let favorite_uuid = offline_uuid("FavoriteSkinUser");
        storage.set_override(favorite_uuid, "Notch".to_string());
        for i in 0..16 {
            // Keep FavoriteSkinUser hot via LRU read touch before cap 6 evicts cold entries
            if i % 3 == 0 {
                assert_eq!(storage.get_override(favorite_uuid).as_deref(), Some("Notch"));
            }
            storage.set_override(offline_uuid(&format!("BotSkin{i}")), "Steve".to_string());
        }
        assert!(
            storage.override_count() <= 6,
            "SkinStorage overrides must remain bounded to cap 6, got {}",
            storage.override_count()
        );
        assert_eq!(
            storage.get_override(favorite_uuid).as_deref(),
            Some("Notch"),
            "hot LRU override must survive cold offline bot flood"
        );
        storage.stop_and_flush();
        assert!(skins_path.is_file(), "skins_cache.json must be written to tempdir");

        let reloaded = SkinStorage::with_max_override_entries(skins_path, 6);
        reloaded.load_from_disk();
        assert!(reloaded.override_count() <= 6);
        assert_eq!(reloaded.get_override(favorite_uuid).as_deref(), Some("Notch"));
    }

    // 2. BedWars FileStatsStorage skips untouched all-zero offline records and bounds active records
    {
        let stats_path = dir.path().join("bedwars_stats.json");
        let store = FileStatsStorage::open_with_max_entries(&stats_path, 5)?;

        // Flood 20 untouched all-zero offline joiners -> zero persisted/cached entries!
        for i in 0..20 {
            let name = format!("ZeroBot{i}");
            let untouched = BedwarsPlayerStats::new(offline_uuid(&name), name);
            store.save_stats(&untouched)?;
        }
        assert_eq!(
            store.len(),
            0,
            "untouched all-zero offline players must not bloat BedWars stats cache or JSON"
        );

        // Save 1 veteran + 10 low-activity throwaway players -> bounded to 5, veteran preserved!
        let veteran_uuid = offline_uuid("BedwarsVeteran");
        let mut vet = BedwarsPlayerStats::new(veteran_uuid, "BedwarsVeteran");
        vet.wins = 100;
        vet.final_kills = 500;
        vet.games_played = 120;
        store.save_stats(&vet)?;

        for i in 0..10u64 {
            let name = format!("ThrowawayBw{i}");
            let mut st = BedwarsPlayerStats::new(offline_uuid(&name), name);
            st.kills = 1;
            st.games_played = 1;
            store.save_stats(&st)?;
        }
        assert!(
            store.len() <= 5,
            "FileStatsStorage must bound entries to cap 5, got {}",
            store.len()
        );
        assert_eq!(
            store.load_stats(veteran_uuid, "BedwarsVeteran")?.wins,
            100,
            "high-activity veteran must survive eviction over 1-game throwaway bots"
        );
        let _ = store.flush_now()?;
        store.stop_and_flush();

        let raw = std::fs::read_to_string(&stats_path)?;
        let disk_entries: Vec<BedwarsPlayerStats> = serde_json::from_str(&raw)?;
        assert!(
            disk_entries.len() <= 5,
            "on-disk bedwars_stats.json must stay bounded to cap 5, got {}",
            disk_entries.len()
        );
        assert!(disk_entries.iter().any(|e| e.uuid == veteran_uuid));
    }

    // 3. KillTitlePlugin mounted on a real RunningServer with bounded capacity (uses tempdir ONLY!)
    {
        let kt_path = dir.path().join("kill_titles.json");
        let server = ServerBuilder::new(base_offline_config())
            .without_disk_persistence()
            .without_dynamic_plugins()
            .with_plugin(Box::new(KillTitlePlugin::with_max_persisted_entries(
                kt_path.clone(),
                5,
            )))
            .build()?
            .start()?;

        let veteran_killer = offline_uuid("VeteranKiller");
        let victim = offline_uuid("DummyVictim");

        // Award 20 kills to veteran killer
        for _ in 0..20 {
            let mut ev = PlayerDeathEvent {
                uuid: victim,
                killer: Some(veteran_killer),
                cause: DamageCause::Melee,
                death_message: None,
                keep_inventory: false,
            };
            server.plugin_events().fire(&mut ev);
        }
        // Flood 12 distinct 1-kill offline bots
        for i in 0..12 {
            let bot = offline_uuid(&format!("OneKillBot{i}"));
            let mut ev = PlayerDeathEvent {
                uuid: victim,
                killer: Some(bot),
                cause: DamageCause::Melee,
                death_message: None,
                keep_inventory: false,
            };
            server.plugin_events().fire(&mut ev);
        }

        // Graceful shutdown flushes KillTitlePlugin to `kt_path` inside tempdir.
        server.shutdown();
        server.wait_stopped().await;

        assert!(kt_path.is_file(), "tempdir kill_titles.json must be flushed on shutdown");
        let raw = std::fs::read_to_string(&kt_path)?;
        let persisted: HashMap<String, u64> = serde_json::from_str(&raw)?;
        assert!(
            persisted.len() <= 5,
            "KillTitlePlugin persisted map must remain bounded to cap 5, got {}",
            persisted.len()
        );
        assert_eq!(
            persisted.get(&veteran_killer.to_string()).copied(),
            Some(20),
            "high-kill veteran must be retained over 1-kill throwaway bots"
        );
    }

    Ok(())
}

// ============================================================================
// Re-Audit Adversarial Real-TCP E2E Security Regression Tests
// ============================================================================

async fn connect_from_local_ip(
    local_ip: Ipv4Addr,
    remote: SocketAddr,
) -> anyhow::Result<TcpStream> {
    let socket = TcpSocket::new_v4()?;
    socket.bind(SocketAddr::from((local_ip, 0)))?;
    let stream = socket.connect(remote).await?;
    Ok(stream)
}

/// Builds the exact Re-Audit Critical-1 adversarial raw NBT payload (`<= 16 KiB`) targeting
/// duplicate compound keys (`display` + `Name`) combined with `1.15.2` / `1.16.4` JSON expansion
/// and `show_item` hoverEvent passthrough.
fn build_re_audit_critical1_duplicate_key_show_item_nbt() -> Vec<u8> {
    let mut out = Vec::with_capacity(16 * 1024);
    out.push(0x0A); // root TAG_Compound ""
    write_nbt_string(&mut out, "");

    // First "display" compound carrying two duplicate "Name" TAG_Strings:
    //   Name #1: hex + obfuscated/bold/strike/underline legacy expansion (278 x §kA)
    //   Name #2: 15,000-byte show_item hoverEvent JSON component
    out.push(0x0A); // TAG_Compound
    write_nbt_string(&mut out, "display");

    out.push(0x08); // TAG_String
    write_nbt_string(&mut out, "Name");
    let mut name1 = String::from("§x§f§f§5§5§f§f§k§l§m§n");
    for _ in 0..278 {
        name1.push_str("§kA");
    }
    write_nbt_string(&mut out, &name1);

    out.push(0x08); // TAG_String (duplicate "Name")
    write_nbt_string(&mut out, "Name");
    let name2 = format!(
        r#"{{"text":"","hoverEvent":{{"action":"show_item","value":{{"id":"!","p":"{}"}}}}}}"#,
        "A".repeat(15_000)
    );
    write_nbt_string(&mut out, &name2);

    out.push(0x00); // end first "display"

    // Second duplicate "display": {} at root (overwrites first "display" in naive map parsers!)
    out.push(0x0A); // TAG_Compound
    write_nbt_string(&mut out, "display");
    out.push(0x00); // end second "display"

    out.push(0x00); // end root compound
    assert!(
        out.len() <= 16 * 1024,
        "Re-Audit Critical-1 raw NBT must fit within 16 KiB creative cap (got {} bytes)",
        out.len()
    );
    out
}

// ============================================================================
// 6. V-04.1: Multi-IP Isolation + Login Slowloris + Config-Phase Packet Cap
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v04_1_multi_ip_isolation_slowloris_login_and_config_flood() -> anyhow::Result<()> {
    let mut cfg = base_offline_config();
    cfg.language = ServerLanguage::En;
    cfg.network.bind_address = "0.0.0.0:0".to_string();
    cfg.network.max_unauthenticated_conns_per_ip = 2;
    cfg.network.handshake_timeout_secs = 1;
    cfg.network.read_timeout_secs = 30;
    cfg.network.max_players = 10;
    cfg.network.compression_threshold = 256;

    let server = start_ephemeral_server(cfg)?;
    let port = server.local_addr().port();
    let handle = server.server_handle();
    let addr_ip1 = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let addr_ip2 = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 2), port));

    // ------------------------------------------------------------------------
    // Sub-case A: Multi-IP Isolation (127.0.0.1 saturated, 127.0.0.2 unaffected)
    // ------------------------------------------------------------------------
    let mut stalled_ip1 = Vec::with_capacity(2);
    for _ in 0..2 {
        stalled_ip1.push(connect_from_local_ip(Ipv4Addr::LOCALHOST, addr_ip1).await?);
    }
    // Give run_accept_loop a brief moment to accept both sockets and account 127.0.0.1 slots.
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 3rd connection from 127.0.0.1 MUST be rejected/closed quickly while 2 unauth slots are full.
    let blocked_start = Instant::now();
    let blocked_res: anyhow::Result<StatusClientbound> = tokio::time::timeout(
        Duration::from_millis(800),
        async {
            let tcp = connect_from_local_ip(Ipv4Addr::LOCALHOST, addr_ip1).await?;
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: ProtocolVersion::V1_8_9.protocol,
                    server_address: "127.0.0.1".to_string(),
                    server_port: port,
                    next_state: NextState::Status,
                })
                .await?;
            stream.write_packet(&StatusServerbound::Request).await?;
            let resp: StatusClientbound = stream.read_packet().await?;
            Ok(resp)
        },
    )
    .await
    .context("3rd connection from saturated 127.0.0.1 hung instead of rejecting promptly")?;
    assert!(
        blocked_res.is_err(),
        "3rd connection from 127.0.0.1 must fail while 2 unauth slots are occupied"
    );
    assert!(
        blocked_start.elapsed() < Duration::from_millis(700),
        "per-IP cap rejection must happen immediately (elapsed={:?})",
        blocked_start.elapsed()
    );

    // Client bound to local 127.0.0.2 MUST immediately succeed in full Status Ping!
    {
        let tcp = connect_from_local_ip(Ipv4Addr::new(127, 0, 0, 2), addr_ip2).await?;
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: ProtocolVersion::V1_8_9.protocol,
                server_address: "127.0.0.2".to_string(),
                server_port: port,
                next_state: NextState::Status,
            })
            .await?;
        stream.write_packet(&StatusServerbound::Request).await?;
        let resp: StatusClientbound =
            tokio::time::timeout(PACKET_WAIT, stream.read_packet()).await??;
        let json = match resp {
            StatusClientbound::Response { json_response } => json_response,
            other => bail!("expected StatusClientbound::Response from 127.0.0.2, got {other:?}"),
        };
        let parsed = StatusResponse::from_json(&json)?;
        assert_eq!(parsed.players.max, 10);

        let ping_val = 0x0127_0002_i64;
        stream
            .write_packet(&StatusServerbound::Ping { payload: ping_val })
            .await?;
        let pong: StatusClientbound =
            tokio::time::timeout(PACKET_WAIT, stream.read_packet()).await??;
        match pong {
            StatusClientbound::Pong { payload } => assert_eq!(payload, ping_val),
            other => bail!("expected StatusClientbound::Pong from 127.0.0.2, got {other:?}"),
        }
    }

    // Client bound to local 127.0.0.2 MUST ALSO immediately complete full Login + Play!
    let peer2_uuid = offline_uuid("Peer127002");
    let mut peer2_stream = {
        let tcp = connect_from_local_ip(Ipv4Addr::new(127, 0, 0, 2), addr_ip2).await?;
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: ProtocolVersion::V1_8_9.protocol,
                server_address: "127.0.0.2".to_string(),
                server_port: port,
                next_state: NextState::Login,
            })
            .await?;
        let mut start = PacketWriter::new();
        start.write_string("Peer127002");
        stream.write_raw_packet(0x00, start.as_slice()).await?;

        loop {
            let (pid, payload) =
                tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
            match pid {
                0x03 => {
                    let threshold = PacketReader::new(&payload).read_varint()?;
                    stream.set_compression(threshold);
                }
                0x02 => break, // LoginSuccess
                other => bail!("unexpected Login packet 0x{other:02X} for 127.0.0.2 client"),
            }
        }

        let ids_189 = ProtocolVersion::V1_8_9.clientbound_ids();
        let mut saw_join_game = false;
        let mut saw_pos_look = false;
        let play_deadline = Instant::now() + PACKET_WAIT;
        while Instant::now() < play_deadline && !(saw_join_game && saw_pos_look) {
            let (pid, _) = tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
            if pid == ids_189.join_game {
                saw_join_game = true;
            } else if pid == ids_189.player_position_and_look {
                saw_pos_look = true;
            }
        }
        assert!(saw_join_game, "127.0.0.2 client must receive JoinGame");
        assert!(
            saw_pos_look,
            "127.0.0.2 client must receive PlayerPositionAndLook"
        );
        let online_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < online_deadline && handle.get_player(peer2_uuid).is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            handle.get_player(peer2_uuid).is_some(),
            "127.0.0.2 client must enter Play while 127.0.0.1 unauth quota is saturated"
        );
        stream
    };

    // Wait for both stalled 127.0.0.1 sockets to expire under handshake_timeout_secs=1 so
    // 127.0.0.1's unauth slots are cleanly freed before Sub-case B.
    for (idx, mut sock) in stalled_ip1.into_iter().enumerate() {
        let mut buf = [0u8; 16];
        let res = tokio::time::timeout(Duration::from_secs(3), sock.read(&mut buf))
            .await
            .with_context(|| format!("stalled 127.0.0.1 socket {idx} did not time out"))?;
        match res {
            Ok(0) | Err(_) => {}
            Ok(n) => bail!("unexpected {n} bytes on stalled 127.0.0.1 socket {idx}"),
        }
    }
    tokio::time::sleep(Duration::from_millis(60)).await;

    // ------------------------------------------------------------------------
    // Sub-case B: Login Slowloris (Handshake(next_state=Login) then stall)
    // ------------------------------------------------------------------------
    {
        let tcp = TcpStream::connect(addr_ip1).await?;
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: ProtocolVersion::V1_8_9.protocol,
                server_address: "127.0.0.1".to_string(),
                server_port: port,
                next_state: NextState::Login,
            })
            .await?;

        let slowloris_start = Instant::now();
        match tokio::time::timeout(Duration::from_millis(2500), stream.read_raw_packet()).await {
            Ok(Ok((0x00, payload))) => {
                let reason = PacketReader::new(&payload).read_string()?;
                assert!(
                    reason.is_ascii(),
                    "English Login Slowloris disconnect must contain zero CJK characters: {reason}"
                );
                // Confirm the underlying TCP socket closes promptly after LoginDisconnect.
                let mut tcp = stream.into_inner();
                let mut buf = [0u8; 16];
                let eof = tokio::time::timeout(Duration::from_secs(1), tcp.read(&mut buf))
                    .await
                    .context("TCP socket did not close promptly after Slowloris LoginDisconnect")?;
                match eof {
                    Ok(0) | Err(_) => {}
                    Ok(n) => bail!("unexpected {n} trailing bytes after Slowloris LoginDisconnect"),
                }
            }
            Ok(Err(_)) => {
                // Direct connection close without LoginDisconnect also satisfies fast close.
            }
            Ok(Ok((other, _))) => {
                bail!("unexpected Login packet 0x{other:02X} on stalled LoginStart");
            }
            Err(_) => {
                bail!(
                    "Login Slowloris connection stayed open beyond handshake_timeout_secs + 1.5s (2.5s)"
                );
            }
        }
        assert!(
            slowloris_start.elapsed() < Duration::from_millis(3000),
            "Login Slowloris must close near handshake_timeout_secs=1, not 30s read_timeout_secs (elapsed={:?})",
            slowloris_start.elapsed()
        );
    }
    tokio::time::sleep(Duration::from_millis(60)).await;

    // ------------------------------------------------------------------------
    // Sub-case C: Configuration Phase Packet Cap (1.20.4 / protocol 765)
    // ------------------------------------------------------------------------
    {
        let ver = ProtocolVersion::V1_20_4;
        assert_eq!(ver.protocol, 765);
        let cfg_flood_uuid = offline_uuid("CfgFlood765");

        let tcp = TcpStream::connect(addr_ip1).await?;
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: ver.protocol,
                server_address: "127.0.0.1".to_string(),
                server_port: port,
                next_state: NextState::Login,
            })
            .await?;
        let mut start = PacketWriter::new();
        start.write_string("CfgFlood765");
        start.write_uuid(&cfg_flood_uuid);
        stream.write_raw_packet(0x00, start.as_slice()).await?;

        loop {
            let (pid, payload) =
                tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
            match pid {
                0x03 => {
                    let threshold = PacketReader::new(&payload).read_varint()?;
                    stream.set_compression(threshold);
                }
                0x02 => break, // LoginSuccess
                other => bail!("unexpected 1.20.4 Login packet 0x{other:02X}"),
            }
        }

        // Transition into Configuration phase and wait until FinishConfiguration arrives.
        stream
            .write_raw_packet(LoginAcknowledged::packet_id(), &[])
            .await?;
        loop {
            let (cid, cpayload) =
                tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
            if matches!(
                ConfigClientbound::decode(cid, &cpayload, ver)?,
                ConfigClientbound::FinishConfiguration
            ) {
                break;
            }
        }

        // Flood 66 benign ClientInformation (0x00) packets without acknowledging FinishConfiguration.
        let (info_id, info_payload) = ConfigServerbound::ClientInformation {
            locale: "en_US".to_string(),
            view_distance: 2,
            chat_mode: 0,
            chat_colors: true,
            displayed_skin_parts: 0x7F,
            main_hand: 1,
            enable_text_filtering: false,
            allow_server_listings: true,
            particle_status: None,
        }
        .encode(ver);
        assert_eq!(info_id, 0x00);
        for _ in 0..66 {
            stream.buffer_raw_packet(info_id, &info_payload)?;
        }
        let _ = stream.flush_pending_writes().await;

        let mut saw_config_disconnect = false;
        for _ in 0..16 {
            match tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet()).await {
                Ok(Ok((cid, cpayload))) => {
                    if let ConfigClientbound::Disconnect { reason } =
                        ConfigClientbound::decode(cid, &cpayload, ver)?
                    {
                        let plain = reason.to_plain_text();
                        assert!(
                            plain.is_ascii(),
                            "English Config flood disconnect must contain zero CJK characters: {plain}"
                        );
                        saw_config_disconnect = true;
                        break;
                    }
                }
                Ok(Err(_)) => {
                    saw_config_disconnect = true;
                    break;
                }
                Err(_) => break,
            }
        }
        assert!(
            saw_config_disconnect,
            "1.20.4 client sending 66 Config packets (> MAX_CONFIG_PHASE_PACKETS=64) must be disconnected"
        );
        assert!(
            handle.get_player(cfg_flood_uuid).is_none(),
            "Config-phase flooder must never be admitted into Play"
        );
    }

    // Verify server and existing 127.0.0.2 Play client remain 100% healthy!
    tokio::time::sleep(Duration::from_millis(50)).await;
    let healthy_ping =
        MockMcClient::status_ping(addr_ip1, "127.0.0.1", port, 0x0401_CAFE).await?;
    assert_eq!(healthy_ping.pong_payload, 0x0401_CAFE);
    assert!(
        handle.get_player(peer2_uuid).is_some(),
        "127.0.0.2 Play client must remain online and healthy after Slowloris & Config flood"
    );

    // Explicitly shut down peer2_stream before server shutdown.
    let _ = tokio::io::AsyncWriteExt::shutdown(peer2_stream.get_mut()).await;
    drop(peer2_stream);

    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 7. V-04.2: Chest Lid Spam, Shared Chest Ping-Pong, Creative Q-Drop & Held/Block
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v04_2_chest_lid_spam_creative_q_drop_bypass_and_chest_pingpong_do_not_kick_victim(
) -> anyhow::Result<()> {
    let mut cfg = base_offline_config();
    cfg.language = ServerLanguage::En;
    cfg.performance.tps = 20;
    cfg.network.max_play_packets_per_sec = 300;
    cfg.world.gamemode = GameMode::Survival;

    let server = start_ephemeral_server(cfg)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // Place a real chest right beside flat-world spawn so both clients are within reach (<= 6.5 blocks).
    let spawn = server.world().spawn_location();
    let chest_pos = BlockPos::new(
        spawn.x.floor() as i32 + 1,
        spawn.y.floor() as i32,
        spawn.z.floor() as i32,
    );
    server
        .world()
        .set_block(chest_pos, BlockState::new(block::CHEST, 2));
    assert_eq!(
        server.world().get_block(chest_pos),
        BlockState::new(block::CHEST, 2)
    );

    let (mut victim, _) = login_ready(addr, ProtocolVersion::V1_8_9, "Victim").await?;
    let (mut attacker, _) = login_ready(addr, ProtocolVersion::V1_8_9, "Attacker").await?;
    let victim_uuid = victim.uuid().expect("victim uuid");
    let attacker_uuid = attacker.uuid().expect("attacker uuid");
    let attacker_eid = handle
        .get_player(attacker_uuid)
        .expect("attacker snapshot")
        .entity_id;

    // Drain initial spawn traffic cleanly.
    let (v_init, a_init) = tokio::join!(
        victim.collect_for(Duration::from_millis(120), true),
        attacker.collect_for(Duration::from_millis(120), true),
    );
    let _ = v_init?;
    let _ = a_init?;

    // ------------------------------------------------------------------------
    // Phase A (Chest Lid/Sound Spam — Major 2A):
    // 60 rapid PlayerBlockPlacement right-clicks on the chest must NOT flood Victim with 60 * 2
    // BlockAction / SoundEffect packets!
    // ------------------------------------------------------------------------
    for _ in 0..60 {
        attacker
            .send_block_placement(chest_pos, 1, None, 8, 8, 8)
            .await?;
    }
    let (v_phase_a, a_phase_a) = tokio::join!(
        victim.collect_for(Duration::from_millis(300), true),
        attacker.collect_for(Duration::from_millis(300), true),
    );
    let v_phase_a = v_phase_a?;
    let _ = a_phase_a?;

    let block_actions = v_phase_a
        .iter()
        .filter(|p| matches!(p, PlayClientbound::BlockAction { .. }))
        .count();
    let sound_effects = v_phase_a
        .iter()
        .filter(|p| matches!(p, PlayClientbound::SoundEffect { .. }))
        .count();
    assert!(
        handle.get_player(victim_uuid).is_some(),
        "Victim must stay connected during 60 rapid chest right-clicks"
    );
    assert!(
        block_actions < 20,
        "Major 2A: 60 rapid chest right-clicks must not spam BlockAction to Victim (got {block_actions})"
    );
    assert!(
        sound_effects < 20,
        "Major 2A: 60 rapid chest right-clicks must not spam SoundEffect to Victim (got {sound_effects})"
    );
    assert!(
        block_actions + sound_effects < 60,
        "Major 2A: combined BlockAction ({block_actions}) + SoundEffect ({sound_effects}) must be far below 60 * 2"
    );

    // Close Attacker's chest window before Phase B.
    attacker.send_close_window(50).await?;
    let (v_post_a, a_post_a) = tokio::join!(
        victim.collect_for(Duration::from_millis(120), true),
        attacker.collect_for(Duration::from_millis(120), true),
    );
    let _ = v_post_a?;
    let _ = a_post_a?;

    // ------------------------------------------------------------------------
    // Phase B (Shared WorldChest 1-Item Ping-Pong — Major 2C):
    // Both Victim and Attacker open the chest; Attacker toggles slot 0 (Some <-> None) 40 times
    // plus 40 no-op clicks on empty slot 1. Victim stays connected with far fewer than 40 WindowItems!
    // ------------------------------------------------------------------------
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        handle.set_player_slot(attacker_uuid, 36, Some(ItemStack::new(1, 1, 0))),
        "failed to give Attacker 1 Stone in slot 36"
    );

    victim
        .send_block_placement(chest_pos, 1, None, 8, 8, 8)
        .await?;
    attacker
        .send_block_placement(chest_pos, 1, None, 8, 8, 8)
        .await?;

    let (victim_wid, _) = victim
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::OpenWindow { window_id, .. } => Some(*window_id),
            _ => None,
        })
        .await
        .context("Victim did not receive OpenWindow for WorldChest")?;
    let (attacker_wid, _) = attacker
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::OpenWindow { window_id, .. } => Some(*window_id),
            _ => None,
        })
        .await
        .context("Attacker did not receive OpenWindow for WorldChest")?;

    let (v_open_drain, a_open_drain) = tokio::join!(
        victim.collect_for(Duration::from_millis(120), true),
        attacker.collect_for(Duration::from_millis(120), true),
    );
    let _ = v_open_drain?;
    let _ = a_open_drain?;

    // Pick up 1 Stone from player hotbar slot 0 (chest window slot 27 + (36 - 9) = 54) onto cursor.
    let mut action_num = 1i16;
    attacker
        .send_click_window(attacker_wid, 54, 0, action_num, 0, None)
        .await?;
    action_num += 1;

    // 40 rapid ClickWindow toggles on chest slot 0 (Some <-> None).
    for _ in 0..40 {
        attacker
            .send_click_window(attacker_wid, 0, 0, action_num, 0, None)
            .await?;
        action_num += 1;
    }

    // Place Stone back into player slot 54 (cursor is now empty), then 40 no-op clicks on empty slot 1.
    attacker
        .send_click_window(attacker_wid, 54, 0, action_num, 0, None)
        .await?;
    action_num += 1;
    for _ in 0..40 {
        attacker
            .send_click_window(attacker_wid, 1, 0, action_num, 0, None)
            .await?;
        action_num += 1;
    }

    let (v_phase_b, a_phase_b) = tokio::join!(
        victim.collect_for(Duration::from_millis(300), true),
        attacker.collect_for(Duration::from_millis(300), true),
    );
    let v_phase_b = v_phase_b?;
    let _ = a_phase_b?;

    let victim_window_items = v_phase_b
        .iter()
        .filter(|p| {
            matches!(
                p,
                PlayClientbound::WindowItems { window_id, .. } if *window_id == victim_wid
            )
        })
        .count();
    assert!(
        handle.get_player(victim_uuid).is_some(),
        "Victim must stay connected during shared WorldChest ping-pong"
    );
    assert!(
        victim_window_items < 20,
        "Major 2C: 40 chest slot-0 toggles + 40 no-op clicks must yield far fewer than 40 WindowItems to Victim (got {victim_window_items})"
    );

    // Close chest on both players before Phase C.
    attacker.send_close_window(attacker_wid).await?;
    victim.send_close_window(victim_wid).await?;
    let (v_close, a_close) = tokio::join!(
        victim.collect_for(Duration::from_millis(120), true),
        attacker.collect_for(Duration::from_millis(120), true),
    );
    let _ = v_close?;
    let _ = a_close?;

    // ------------------------------------------------------------------------
    // Phase C (Creative Q-Drop Bypass — Major 2B):
    // Switch Attacker to Creative, set slot 36 to 64 Stone via CreativeInventoryAction, and blast
    // 64 rapid PlayerDigging(status=4) single-item drops. Drops must be strictly bounded (<= 30)!
    // ------------------------------------------------------------------------
    tokio::time::sleep(Duration::from_millis(250)).await;
    // Move Victim 4 blocks away (still in spawn chunk (0, 0) observing spawns, but never picking up).
    victim
        .send_position(spawn.x - 4.0, spawn.y, spawn.z, true)
        .await?;
    handle.despawn_dropped_items_in_world("world");
    handle.set_gamemode(attacker_uuid, GameMode::Creative)?;
    attacker.send_held_item_change(0).await?;
    attacker
        .send_creative_inventory_action(36, Some(ItemStack::new(1, 64, 0)))
        .await?;

    let slot_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < slot_deadline {
        if handle
            .get_player_slot(attacker_uuid, 36)
            .is_some_and(|s| s.item_id == 1 && s.count == 64)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        handle
            .get_player_slot(attacker_uuid, 36)
            .is_some_and(|s| s.item_id == 1 && s.count == 64),
        "CreativeInventoryAction must populate slot 36 with 64 Stone before Q-drop burst"
    );
    let (v_pre_c, a_pre_c) = tokio::join!(
        victim.collect_for(Duration::from_millis(80), true),
        attacker.collect_for(Duration::from_millis(80), true),
    );
    let _ = v_pre_c?;
    let _ = a_pre_c?;

    for _ in 0..64 {
        attacker
            .send_digging(4, BlockPos::new(0, 0, 0), 0)
            .await?;
    }
    let (v_phase_c, a_phase_c) = tokio::join!(
        victim.collect_for(Duration::from_millis(200), true),
        attacker.collect_for(Duration::from_millis(200), true),
    );
    let v_phase_c = v_phase_c?;
    let _ = a_phase_c?;

    let dropped_stone = handle.count_dropped_items_near("world", spawn, 32.0, 1);
    let victim_spawn_items = v_phase_c
        .iter()
        .filter(|p| matches!(p, PlayClientbound::SpawnObject { kind: 2, .. }))
        .count();
    assert!(
        handle.get_player(victim_uuid).is_some(),
        "Victim must stay connected during Creative Q-drop burst"
    );
    assert!(
        (1..=30).contains(&dropped_stone),
        "Major 2B: 64 rapid Creative Q-drops must remain strictly bounded in 1..=30 (never 64 unthrottled; got {dropped_stone})"
    );
    assert!(
        victim_spawn_items <= 30,
        "Victim must receive <= 30 SpawnObject item entities from throttled Q-drop burst (got {victim_spawn_items})"
    );

    // ------------------------------------------------------------------------
    // Phase D (HeldItemChange Ping-Pong & Sword Block):
    // 60 identical-item HeldItemChange (0 <-> 1) + 60 sword-block cycles must not kick Victim.
    // ------------------------------------------------------------------------
    tokio::time::sleep(Duration::from_millis(250)).await;
    let sword = ItemStack::new(276, 1, 0);
    assert!(handle.set_player_slot(attacker_uuid, 36, Some(sword.clone())));
    assert!(handle.set_player_slot(attacker_uuid, 37, Some(sword.clone())));
    attacker.send_held_item_change(0).await?;
    let (v_pre_d, a_pre_d) = tokio::join!(
        victim.collect_for(Duration::from_millis(120), true),
        attacker.collect_for(Duration::from_millis(120), true),
    );
    let _ = v_pre_d?;
    let _ = a_pre_d?;

    for i in 0..60 {
        attacker.send_held_item_change(i % 2).await?;
    }
    for _ in 0..60 {
        attacker.send_use_item(Some(sword.clone())).await?;
        attacker
            .send_digging(5, BlockPos::new(0, 0, 0), 0)
            .await?;
    }
    let (v_phase_d, a_phase_d) = tokio::join!(
        victim.collect_for(Duration::from_millis(250), true),
        attacker.collect_for(Duration::from_millis(250), true),
    );
    let v_phase_d = v_phase_d?;
    let _ = a_phase_d?;

    let victim_eq_count = v_phase_d
        .iter()
        .filter(|p| {
            matches!(
                p,
                PlayClientbound::EntityEquipment { entity_id, .. } if *entity_id == attacker_eid
            )
        })
        .count();
    let victim_meta_count = v_phase_d
        .iter()
        .filter(|p| {
            matches!(
                p,
                PlayClientbound::EntityMetadata { entity_id, .. } if *entity_id == attacker_eid
            )
        })
        .count();
    assert!(
        victim_eq_count <= 2,
        "identical-item HeldItemChange ping-pong must suppress redundant EntityEquipment (got {victim_eq_count})"
    );
    assert!(
        victim_meta_count < 30,
        "60 rapid sword-block cycles must coalesce EntityMetadata (got {victim_meta_count})"
    );
    assert!(
        handle.get_player(victim_uuid).is_some(),
        "Victim must stay 100% connected after all V-04.2 phases"
    );

    // Confirm Victim can still exchange chat and execute commands cleanly.
    victim.send_chat("victim_responsive_after_v04_2").await?;
    victim
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message
                    .to_plain_text()
                    .contains("victim_responsive_after_v04_2") =>
            {
                Some(())
            }
            _ => None,
        })
        .await
        .context("Victim failed to receive chat echo after V-04.2 stress phases")?;

    victim.send_command("/list").await?;
    victim
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("Victim") =>
            {
                Some(())
            }
            _ => None,
        })
        .await
        .context("Victim failed to receive /list command response after V-04.2 stress phases")?;

    attacker.disconnect().await?;
    victim.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 8. V-04.3: 1.15.2 / 1.16.4 Duplicate-Key show_item Book-Ban + Survival 1.21.5 Dup Component
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v04_3_1_15_2_duplicate_key_show_item_book_ban_and_1_16_4_chest_plus_survival_dup_component(
) -> anyhow::Result<()> {
    let mut cfg = base_offline_config();
    cfg.language = ServerLanguage::En;
    cfg.world.gamemode = GameMode::Survival;
    cfg.network.compression_threshold = 256;

    let server = start_ephemeral_server(cfg)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let spawn = server.world().spawn_location();
    let chest_pos = BlockPos::new(
        spawn.x.floor() as i32 + 1,
        spawn.y.floor() as i32,
        spawn.z.floor() as i32,
    );
    server
        .world()
        .set_block(chest_pos, BlockState::new(block::CHEST, 2));

    // ------------------------------------------------------------------------
    // Sub-case A: V1_15_2 (578) + V1_16_4 (754) Duplicate-Key show_item/Hex Book-Ban Defense
    // ------------------------------------------------------------------------
    assert_eq!(ProtocolVersion::V1_15_2.protocol, 578);
    assert_eq!(ProtocolVersion::V1_16_4.protocol, 754);

    let (mut creative_atk, _) =
        login_ready(addr, ProtocolVersion::V1_8_9, "CreativeDupAtk").await?;
    let attacker_uuid = creative_atk.uuid().expect("attacker uuid");
    handle.set_gamemode(attacker_uuid, GameMode::Creative)?;

    let (mut obs_115, _) = login_ready(addr, ProtocolVersion::V1_15_2, "Obs115").await?;
    let (mut obs_116, _) = login_ready(addr, ProtocolVersion::V1_16_4, "Obs116").await?;
    let obs_115_uuid = obs_115.uuid().expect("obs115 uuid");
    let obs_116_uuid = obs_116.uuid().expect("obs116 uuid");

    let (d1, d2, d3) = tokio::join!(
        creative_atk.collect_for(Duration::from_millis(120), true),
        obs_115.collect_for(Duration::from_millis(120), true),
        obs_116.collect_for(Duration::from_millis(120), true),
    );
    let _ = d1?;
    let _ = d2?;
    let _ = d3?;

    let adversarial_nbt = build_re_audit_critical1_duplicate_key_show_item_nbt();
    let attack_item = ItemStack::new(276, 1, 0).with_nbt(adversarial_nbt);

    // Flood all 27 main-inventory slots (9..36) with the duplicate-key show_item/hex payload.
    for slot_idx in 9i16..36 {
        creative_atk
            .send_creative_inventory_action(slot_idx, Some(attack_item.clone()))
            .await?;
    }

    // Wait until all 27 Creative slots are processed and drain attacker's SetSlot resyncs.
    let sync_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < sync_deadline && handle.get_player_slot(attacker_uuid, 35).is_none() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = creative_atk
        .collect_for(Duration::from_millis(150), true)
        .await?;

    // Inspect all 27 stored inventory slots: every slot must be sanitized so even a full 45-slot
    // inventory stays strictly < 2 MiB on BOTH V1_15_2 (578) and V1_16_4 (754)!
    let mut sanitized_items = Vec::with_capacity(27);
    let mut max_slot_115 = 0usize;
    let mut max_slot_116 = 0usize;
    for slot_idx in 9usize..36 {
        let stored = handle
            .get_player_slot(attacker_uuid, slot_idx)
            .with_context(|| format!("expected sanitized item in Creative slot {slot_idx}"))?;
        assert_eq!(stored.item_id, 276);
        assert_eq!(
            stored.nbt_bytes, None,
            "Re-Audit Critical-1 duplicate-key show_item/hex NBT in slot {slot_idx} must be stripped"
        );
        let mut w115 = PacketWriter::new();
        encode_slot(&mut w115, &Some(stored.clone()), ProtocolVersion::V1_15_2);
        let mut w116 = PacketWriter::new();
        encode_slot(&mut w116, &Some(stored.clone()), ProtocolVersion::V1_16_4);
        max_slot_115 = max_slot_115.max(w115.as_slice().len());
        max_slot_116 = max_slot_116.max(w116.as_slice().len());
        sanitized_items.push(stored);
    }
    assert!(
        max_slot_115 * 45 < 2 * 1024 * 1024,
        "45-slot V1_15_2 wire encoding must stay strictly < 2 MiB (max_slot={max_slot_115})"
    );
    assert!(
        max_slot_116 * 45 < 2 * 1024 * 1024,
        "45-slot V1_16_4 wire encoding must stay strictly < 2 MiB (max_slot={max_slot_116})"
    );

    // Populate all 27 slots of the world chest with the attacker's sanitized items (diamond swords
    // are unstackable so 27 deposits occupy all 27 chest slots).
    for (i, item) in sanitized_items.into_iter().enumerate() {
        assert!(
            handle.deposit_to_chest("world", chest_pos, item).is_ok(),
            "chest deposit {i} must succeed"
        );
    }

    // Both Obs115 (1.15.2) and Obs116 (1.16.4) open the 27-slot chest via PlayerBlockPlacement
    // and receive WindowItems cleanly without any PacketTooLarge disconnect!
    obs_115
        .send_block_placement(chest_pos, 1, None, 8, 8, 8)
        .await?;
    obs_116
        .send_block_placement(chest_pos, 1, None, 8, 8, 8)
        .await?;

    let ((wid_115, slots_115), _) = obs_115
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::WindowItems { window_id, slots } if *window_id != 0 => {
                Some((*window_id, slots.clone()))
            }
            _ => None,
        })
        .await
        .context("Obs115 (1.15.2) failed to receive WindowItems for 27-slot sanitized chest")?;
    assert!(
        slots_115.len() >= 27,
        "Obs115 WindowItems must include all 27 chest slots, got {}",
        slots_115.len()
    );
    for (idx, slot) in slots_115.iter().take(27).enumerate() {
        let item = slot
            .as_ref()
            .with_context(|| format!("Obs115 chest slot {idx} unexpectedly empty"))?;
        assert_eq!(item.item_id, 276);
        assert_eq!(item.nbt_bytes, None);
    }

    let ((wid_116, slots_116), _) = obs_116
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::WindowItems { window_id, slots } if *window_id != 0 => {
                Some((*window_id, slots.clone()))
            }
            _ => None,
        })
        .await
        .context("Obs116 (1.16.4) failed to receive WindowItems for 27-slot sanitized chest")?;
    assert!(
        slots_116.len() >= 27,
        "Obs116 WindowItems must include all 27 chest slots, got {}",
        slots_116.len()
    );
    for (idx, slot) in slots_116.iter().take(27).enumerate() {
        let item = slot
            .as_ref()
            .with_context(|| format!("Obs116 chest slot {idx} unexpectedly empty"))?;
        assert_eq!(item.item_id, 276);
        assert_eq!(item.nbt_bytes, None);
    }

    obs_115.send_close_window(wid_115).await?;
    obs_116.send_close_window(wid_116).await?;
    assert!(handle.get_player(obs_115_uuid).is_some());
    assert!(handle.get_player(obs_116_uuid).is_some());

    // ------------------------------------------------------------------------
    // Sub-case B: Survival 1.21.5 (770) Duplicate Component & >64 Banner Patterns Rejection
    // ------------------------------------------------------------------------
    let ver770 = ProtocolVersion::V1_21_5;
    assert_eq!(ver770.protocol, 770);
    let creative_id = ver770.serverbound_ids().creative_inventory_action;
    assert_eq!(creative_id, 0x36);

    // B1: Survival 1.21.5 client sends CreativeInventoryAction with duplicate `custom_name` IDs.
    {
        let (mut surv_dup, _) = login_ready(addr, ver770, "SurvDupComp").await?;
        let surv_dup_uuid = surv_dup.uuid().expect("surv_dup uuid");
        assert_eq!(
            handle
                .get_player(surv_dup_uuid)
                .expect("surv_dup snapshot")
                .gamemode,
            GameMode::Survival,
            "SurvDupComp must be in Survival (non-Creative) mode"
        );

        let custom_name_id = data_component_name_to_id(ver770.protocol, "custom_name")
            .expect("1.21.5 custom_name component id");
        let custom_name_nbt = encode_chat_component_nbt(&ChatComponent::text("DupComponent"));
        let mut payload = PacketWriter::new();
        payload.write_i16(36); // hotbar slot 0
        payload.write_varint(1); // count
        payload.write_varint(translate_item_id(276, 0, ver770));
        payload.write_varint(2); // 2 added components (duplicate custom_name!)
        payload.write_varint(0); // 0 removed components
        payload.write_varint(custom_name_id);
        payload.write_byte_array(&custom_name_nbt);
        payload.write_varint(custom_name_id);
        payload.write_byte_array(&custom_name_nbt);

        surv_dup
            .send_raw_play(creative_id, payload.as_slice())
            .await?;
        assert!(
            wait_player_offline(&handle, surv_dup_uuid, Duration::from_secs(3)).await,
            "Survival 1.21.5 client sending duplicate custom_name components must be disconnected at decode time"
        );
        let _ = surv_dup.disconnect().await;
    }

    // B2: Survival 1.21.5 client sends CreativeInventoryAction with > 64 `banner_patterns`.
    {
        let (mut surv_bp, _) = login_ready(addr, ver770, "SurvBanner65").await?;
        let surv_bp_uuid = surv_bp.uuid().expect("surv_bp uuid");
        assert_eq!(
            handle
                .get_player(surv_bp_uuid)
                .expect("surv_bp snapshot")
                .gamemode,
            GameMode::Survival,
            "SurvBanner65 must be in Survival (non-Creative) mode"
        );

        let banner_patterns_id = data_component_name_to_id(ver770.protocol, "banner_patterns")
            .expect("1.21.5 banner_patterns component id");
        let mut over_cap_bp = PacketWriter::new();
        over_cap_bp.write_varint(65); // exceeds MAX_DECODED_COMPONENT_ENTRIES (64)
        let mut payload = PacketWriter::new();
        payload.write_i16(36);
        payload.write_varint(1);
        payload.write_varint(translate_item_id(425, 0, ver770));
        payload.write_varint(1); // 1 added component
        payload.write_varint(0); // 0 removed components
        payload.write_varint(banner_patterns_id);
        payload.write_byte_array(over_cap_bp.as_slice());

        surv_bp
            .send_raw_play(creative_id, payload.as_slice())
            .await?;
        assert!(
            wait_player_offline(&handle, surv_bp_uuid, Duration::from_secs(3)).await,
            "Survival 1.21.5 client sending > 64 banner_patterns must be disconnected at decode time"
        );
        let _ = surv_bp.disconnect().await;
    }

    // Verify innocent peers Obs115 & Obs116 remain healthy and can exchange chat!
    assert!(handle.get_player(obs_115_uuid).is_some());
    assert!(handle.get_player(obs_116_uuid).is_some());
    obs_115.send_chat("obs115_alive_after_v04_3").await?;
    obs_116
        .recv_until(PACKET_WAIT, true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message
                    .to_plain_text()
                    .contains("obs115_alive_after_v04_3") =>
            {
                Some(())
            }
            _ => None,
        })
        .await
        .context("Obs116 did not receive chat from Obs115 after V-04.3 adversarial tests")?;

    creative_atk.disconnect().await?;
    obs_115.disconnect().await?;
    obs_116.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 9. V-06: Ban Username Collision Across Restart & Unban UUID Isolation
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v06_ban_username_collision_across_restart_and_unban_uuid_isolation(
) -> anyhow::Result<()> {
    let data_dir = tempfile::tempdir()?;
    let world_dir = tempfile::tempdir()?;

    let make_cfg = || {
        let mut cfg = base_offline_config();
        cfg.language = ServerLanguage::En;
        cfg.network.online_mode = false;
        cfg.plugins.enabled = false;
        cfg
    };

    // Two distinct UUIDs sharing the same username "Alice":
    // uuid_a matches offline_uuid("Alice") so after unbanning uuid_a, a real offline TCP login
    // as "Alice" directly proves username "Alice" remains banned via uuid_b's record!
    let uuid_a = offline_uuid("Alice");
    let uuid_b = Uuid::from_u128(0xA11C_E000_0000_4000_8000_0000_0000_0002);
    assert_ne!(uuid_a, uuid_b);

    // ------------------------------------------------------------------------
    // Server #1: Ban both (uuid_a, "Alice") and (uuid_b, "Alice") and shut down cleanly
    // ------------------------------------------------------------------------
    {
        let server1 = ServerBuilder::new(make_cfg())
            .with_world_dir(world_dir.path())
            .with_data_dir(data_dir.path())
            .without_dynamic_plugins()
            .build()?
            .start()?;

        server1.ban_player(Some(uuid_a), Some("Alice"), "Reason A", "Console");
        server1.ban_player(Some(uuid_b), Some("Alice"), "Reason B", "Console");

        let bans1 = server1.list_bans();
        assert_eq!(
            bans1.len(),
            2,
            "both distinct UUID bans sharing username 'Alice' must be retained"
        );
        assert!(bans1
            .iter()
            .any(|b| b.uuid == Some(uuid_a) && b.name.as_deref() == Some("alice") && b.reason == "Reason A"));
        assert!(bans1
            .iter()
            .any(|b| b.uuid == Some(uuid_b) && b.name.as_deref() == Some("alice") && b.reason == "Reason B"));

        server1.shutdown();
        server1.wait_stopped().await;
    }

    let bans_path = data_dir.path().join("banned-players.json");
    assert!(
        bans_path.is_file(),
        "banned-players.json must be persisted in data_dir"
    );

    // ------------------------------------------------------------------------
    // Server #2: Restart on same data_dir, verify both survive, unban ONLY uuid_a,
    // verify uuid_b & username "Alice" stay banned, then unban uuid_b.
    // ------------------------------------------------------------------------
    {
        let server2 = ServerBuilder::new(make_cfg())
            .with_world_dir(world_dir.path())
            .with_data_dir(data_dir.path())
            .without_dynamic_plugins()
            .build()?
            .start()?;
        let addr2 = server2.local_addr();

        let bans_after_restart = server2.list_bans();
        assert_eq!(
            bans_after_restart.len(),
            2,
            "both colliding-username bans must survive restart"
        );
        assert!(bans_after_restart
            .iter()
            .any(|b| b.uuid == Some(uuid_a) && b.name.as_deref() == Some("alice") && b.reason == "Reason A"));
        assert!(bans_after_restart
            .iter()
            .any(|b| b.uuid == Some(uuid_b) && b.name.as_deref() == Some("alice") && b.reason == "Reason B"));

        // Name lookup "Alice" is rejected on real TCP login.
        match MockMcClient::login_direct(addr2, "Alice", "127.0.0.1", addr2.port()).await? {
            LoginOutcome::Disconnected(reason) => {
                let text = reason.to_plain_text();
                assert!(
                    text.contains("Reason A") || text.contains("Reason B"),
                    "expected ban reason for Alice after restart, got: {text}"
                );
            }
            LoginOutcome::Success { .. } => {
                bail!("banned username Alice must be rejected after restart");
            }
        }

        // Unban ONLY uuid_a by UUID string.
        let removed_a = server2
            .unban_player(&uuid_a.to_string())
            .context("unban_player(uuid_a) must remove uuid_a's ban entry")?;
        assert_eq!(removed_a.uuid, Some(uuid_a));

        // Verify uuid_a is unbanned while uuid_b AND username "Alice" remain banned!
        let remaining = server2.list_bans();
        assert_eq!(
            remaining.len(),
            1,
            "unbanning uuid_a must leave uuid_b's ban entry intact"
        );
        assert!(
            remaining.iter().all(|b| b.uuid != Some(uuid_a)),
            "uuid_a must no longer appear in active bans"
        );
        assert_eq!(remaining[0].uuid, Some(uuid_b));
        assert_eq!(remaining[0].name.as_deref(), Some("alice"));
        assert_eq!(remaining[0].reason, "Reason B");

        // Real TCP login as "Alice" (whose offline UUID is the now-unbanned uuid_a) MUST STILL
        // be rejected with uuid_b's "Reason B" because shared name "alice" stays banned!
        match MockMcClient::login_direct(addr2, "Alice", "127.0.0.1", addr2.port()).await? {
            LoginOutcome::Disconnected(reason) => {
                let text = reason.to_plain_text();
                assert!(
                    text.contains("Reason B"),
                    "after unbanning uuid_a, Alice must stay banned via uuid_b ('Reason B'), got: {text}"
                );
            }
            LoginOutcome::Success { .. } => {
                bail!("unbanning uuid_a must NOT unban shared username Alice while uuid_b is banned!");
            }
        }

        // Now unban uuid_b as well and shut down Server #2 cleanly.
        let removed_b = server2
            .unban_player(&uuid_b.to_string())
            .context("unban_player(uuid_b) must remove uuid_b's ban entry")?;
        assert_eq!(removed_b.uuid, Some(uuid_b));
        assert!(
            server2.list_bans().is_empty(),
            "all bans must be cleared after unbanning both uuid_a and uuid_b"
        );

        server2.shutdown();
        server2.wait_stopped().await;
    }

    // ------------------------------------------------------------------------
    // Server #3: Restart on same data_dir and verify "Alice" can now log in over real TCP!
    // ------------------------------------------------------------------------
    {
        let server3 = ServerBuilder::new(make_cfg())
            .with_world_dir(world_dir.path())
            .with_data_dir(data_dir.path())
            .without_dynamic_plugins()
            .build()?
            .start()?;
        let addr3 = server3.local_addr();
        let handle3 = server3.server_handle();

        assert!(
            server3.list_bans().is_empty(),
            "ban list must remain empty after restart once both UUIDs were unbanned"
        );

        let (alice, _) = login_ready(addr3, ProtocolVersion::V1_8_9, "Alice").await?;
        assert_eq!(alice.uuid(), Some(uuid_a));
        assert!(
            handle3.get_player(uuid_a).is_some(),
            "Alice must enter Play cleanly after both colliding UUID bans are removed"
        );
        alice.disconnect().await?;

        server3.shutdown();
        server3.wait_stopped().await;
    }

    Ok(())
}

// ============================================================================
// 10. V-01 / Legacy 1.8.9: Immediate LoginDisconnect & Banned Promote / QuickDrop Parity
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v01_legacy_1_8_9_immediate_disconnect_and_banned_promote_rejection(
) -> anyhow::Result<()> {
    let mut cfg = base_offline_config();
    cfg.language = ServerLanguage::En;
    cfg.network.compression_threshold = 256;

    let server = start_ephemeral_server(cfg)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let join_count = Arc::new(AtomicUsize::new(0));
    let quit_count = Arc::new(AtomicUsize::new(0));
    let joined_names: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let quit_names: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    {
        let jc = Arc::clone(&join_count);
        let jn = Arc::clone(&joined_names);
        server.plugin_events().register::<PlayerJoinEvent, _>(
            "v01-legacy-join-counter",
            EventPriority::Monitor,
            move |ev| {
                jc.fetch_add(1, Ordering::SeqCst);
                jn.lock().unwrap().push(ev.username.clone());
            },
        );
    }
    {
        let qc = Arc::clone(&quit_count);
        let qn = Arc::clone(&quit_names);
        server.plugin_events().register::<PlayerQuitEvent, _>(
            "v01-legacy-quit-counter",
            EventPriority::Monitor,
            move |ev| {
                qc.fetch_add(1, Ordering::SeqCst);
                qn.lock().unwrap().push(ev.username.clone());
            },
        );
    }

    // ------------------------------------------------------------------------
    // Sub-case A: Pre-banned 1.8.9 (47) client MUST receive LoginClientbound::Disconnect (0x00)
    // as the VERY FIRST packet — NEVER SetCompression (0x03), LoginSuccess (0x02), or JoinGame!
    // ------------------------------------------------------------------------
    server.ban_player(
        None,
        Some("BannedLegacy"),
        "Legacy pre-ban rejection test",
        "Console",
    );
    {
        let tcp = TcpStream::connect(addr).await?;
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: ProtocolVersion::V1_8_9.protocol,
                server_address: "127.0.0.1".to_string(),
                server_port: addr.port(),
                next_state: NextState::Login,
            })
            .await?;
        let mut start = PacketWriter::new();
        start.write_string("BannedLegacy");
        stream.write_raw_packet(0x00, start.as_slice()).await?;

        let (first_pkt_id, payload) =
            tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
        assert_eq!(
            first_pkt_id, 0x00,
            "pre-banned 1.8.9 client must receive LoginClientbound::Disconnect (0x00) as very first packet, never LoginSuccess (0x02) or JoinGame (got 0x{first_pkt_id:02X})"
        );
        let reason_json = PacketReader::new(&payload).read_string()?;
        let reason_text = ChatComponent::from_json_str(&reason_json)
            .map(|c| c.to_plain_text())
            .unwrap_or(reason_json);
        assert!(
            reason_text.contains("Legacy pre-ban rejection test"),
            "LoginDisconnect must include ban reason, got: {reason_text}"
        );
        assert!(
            reason_text.is_ascii(),
            "English LoginDisconnect must contain zero CJK characters: {reason_text}"
        );

        // Confirm server closes the stream immediately after LoginDisconnect (no LoginSuccess/JoinGame).
        let next = tokio::time::timeout(Duration::from_secs(2), stream.read_raw_packet()).await;
        assert!(
            matches!(next, Ok(Err(_))),
            "expected EOF immediately after LoginDisconnect, got {next:?}"
        );
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        join_count.load(Ordering::SeqCst),
        0,
        "pre-banned 1.8.9 client must NEVER fire PlayerJoinEvent"
    );
    assert_eq!(
        quit_count.load(Ordering::SeqCst),
        0,
        "pre-banned 1.8.9 client must NEVER fire PlayerQuitEvent"
    );
    assert!(handle.online_players().is_empty());

    // Also verify post-acquire ban rejection at `promote()` (banned during Configuration phase
    // before AcknowledgeFinishConfiguration) rejects cleanly with zero Join/Quit events!
    {
        let ver = ProtocolVersion::V1_20_4;
        let banned_promote_uuid = offline_uuid("BannedPromote765");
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
        start.write_string("BannedPromote765");
        start.write_uuid(&banned_promote_uuid);
        stream.write_raw_packet(0x00, start.as_slice()).await?;

        loop {
            let (pid, payload) =
                tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
            match pid {
                0x03 => {
                    let threshold = PacketReader::new(&payload).read_varint()?;
                    stream.set_compression(threshold);
                }
                0x02 => break, // LoginSuccess
                other => bail!("unexpected Login packet 0x{other:02X}"),
            }
        }
        stream
            .write_raw_packet(LoginAcknowledged::packet_id(), &[])
            .await?;
        loop {
            let (cid, cpayload) =
                tokio::time::timeout(PACKET_WAIT, stream.read_raw_packet()).await??;
            if matches!(
                ConfigClientbound::decode(cid, &cpayload, ver)?,
                ConfigClientbound::FinishConfiguration
            ) {
                break;
            }
        }

        // Ban the player AFTER LoginReservation::acquire and BEFORE promote()!
        server.ban_player(
            None,
            Some("BannedPromote765"),
            "Banned before promote",
            "Console",
        );
        let (ack_id, ack_payload) = ConfigServerbound::AcknowledgeFinishConfiguration.encode(ver);
        stream.write_raw_packet(ack_id, &ack_payload).await?;

        let disconnect_id = ver.clientbound_ids().disconnect;
        let mut saw_reject = false;
        for _ in 0..128 {
            match tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet()).await {
                Ok(Ok((pid, _))) if pid == disconnect_id => {
                    saw_reject = true;
                    break;
                }
                Ok(Ok(_)) => continue,
                Ok(Err(_)) => {
                    saw_reject = true;
                    break;
                }
                Err(_) => break,
            }
        }
        assert!(
            saw_reject,
            "player banned before promote() must be disconnected cleanly"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(handle.get_player(banned_promote_uuid).is_none());
        assert_eq!(join_count.load(Ordering::SeqCst), 0);
        assert_eq!(quit_count.load(Ordering::SeqCst), 0);
    }

    // ------------------------------------------------------------------------
    // Sub-case B: Legacy 1.8.9 client sends Handshake(Login) + LoginStart and immediately drops
    // the TCP socket. Server shutdown MUST complete well within 3s (no 15s WRITE_TIMEOUT stall!)
    // and PlayerQuitEvent count MUST strictly equal PlayerJoinEvent count (never quit > join!).
    // ------------------------------------------------------------------------
    for name in ["QuickDrop", "QuickDrop2"] {
        let tcp = TcpStream::connect(addr).await?;
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: ProtocolVersion::V1_8_9.protocol,
                server_address: "127.0.0.1".to_string(),
                server_port: addr.port(),
                next_state: NextState::Login,
            })
            .await?;
        let mut start = PacketWriter::new();
        start.write_string(name);
        stream.write_raw_packet(0x00, start.as_slice()).await?;
        // Immediately drop the socket without reading any response (triggers immediate FIN/RST).
        drop(stream);
    }

    tokio::time::sleep(Duration::from_millis(120)).await;

    let shutdown_start = Instant::now();
    server.shutdown();
    tokio::time::timeout(Duration::from_secs(3), server.wait_stopped())
        .await
        .context("server.wait_stopped() stalled > 3s after QuickDrop (possible WRITE_TIMEOUT stall!)")?;
    assert!(
        shutdown_start.elapsed() < Duration::from_secs(3),
        "shutdown after QuickDrop must complete promptly without WRITE_TIMEOUT stall (elapsed={:?})",
        shutdown_start.elapsed()
    );

    let joins = join_count.load(Ordering::SeqCst);
    let quits = quit_count.load(Ordering::SeqCst);
    assert_eq!(
        quits, joins,
        "PlayerQuitEvent count ({quits}) must strictly equal PlayerJoinEvent count ({joins}) — zero asymmetric phantom PlayerQuitEvents!"
    );
    assert!(
        !joined_names.lock().unwrap().iter().any(|n| n == "BannedLegacy" || n == "BannedPromote765"),
        "banned players must never appear in PlayerJoinEvent"
    );
    assert!(
        !quit_names.lock().unwrap().iter().any(|n| n == "BannedLegacy" || n == "BannedPromote765"),
        "banned players must never appear in PlayerQuitEvent"
    );

    Ok(())
}
