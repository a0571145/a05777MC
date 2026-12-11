//! Per-connection TCP lifecycle: Handshaking -> Status / Login (multi-version 1.8.9–26.4+,
//! BungeeCord, RSA/CFB8) -> Configuration (1.20.2+) -> Play.

use crate::anticheat_bridge::sync_player_anticheat_perms;
use crate::auth::{
    mojang_server_hash, verify_pkcs1v15_sha256_der, MAX_PROFILE_RSA_KEY_DER_LEN,
};
use crate::network::bungee;
use crate::play;
use crate::server::{chunks_in_radius, ConnectedPlayer, OutboundPacket, ServerInner};
use rand::RngCore;
use rustmc_plugin::{
    PlayerJoinEvent, PlayerPreLoginEvent, PlayerQuitEvent, ServerHandle, ServerPingEvent,
};
use rustmc_protocol::multiversion::{
    build_post_known_packs_config_preframed, build_pre_known_packs_config_packets,
    client_accepted_minecraft_core_pack, encode_play_update_tags_cached, ConfigClientbound,
    ConfigServerbound, EncryptionVerifyChallenge, LoginAcknowledged, ProtocolVersion,
    VersionTranslator, NO_PACKET_ID,
};
use rustmc_protocol::{
    decode_mc_brand, encode_mc_brand, entity_flags, EntityMetadata, HandshakingServerbound,
    MetadataValue, MinecraftStream, NextState, PacketReader, PlayClientbound, PlayerListAction,
    PlayerListAddEntry, PlayerSample, PlayersInfo, StatusClientbound, StatusResponse,
    StatusServerbound, VersionInfo, MC_BRAND_CHANNEL,
};
use rustmc_types::{
    format_uuid_hyphenated, ChatComponent, GameProfile, MultiVersionConfig,
    PlayerAbilities, ServerLanguage, MC_VERSION_1_8_9, PROTOCOL_VERSION_1_8_9,
};
use rustmc_world::PlayerState;
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::TcpStream;
use uuid::Uuid;

/// Hard write timeout for outbound TCP frames so zero-window / stalled clients cannot hang tasks.
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);

/// Short write timeout used when flushing Disconnect packets on kick or shutdown.
const KICK_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// Hard total deadline across the entire 1.20.2+ Configuration phase.
const CONFIG_PHASE_MAX_DURATION: Duration = Duration::from_secs(30);

/// Timeout for external `SessionVerifier::verify_session` calls.
const SESSION_VERIFY_TIMEOUT: Duration = Duration::from_secs(10);

struct ActiveConnGuard {
    server: Arc<ServerInner>,
}

impl ActiveConnGuard {
    fn enter(server: Arc<ServerInner>) -> Self {
        server.active_connections.fetch_add(1, Ordering::AcqRel);
        Self { server }
    }
}

impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        if self.server.active_connections.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.server.connections_drained.notify_waiters();
        }
    }
}

struct LoginReservation {
    server: Arc<ServerInner>,
    uuid: Option<Uuid>,
    name_lower: Option<String>,
}

const fn shutdown_disconnect_msg(lang: ServerLanguage) -> &'static str {
    lang.tr(
        "§c服务器正在关闭，请稍后重新连接。",
        "§cServer is shutting down. Please reconnect shortly.",
    )
}

const fn generic_disconnect_msg(lang: ServerLanguage) -> &'static str {
    lang.tr("§c你已断开连接。", "§cDisconnected.")
}

impl LoginReservation {
    fn acquire(
        server: &Arc<ServerInner>,
        uuid: Uuid,
        name_lower: String,
    ) -> Result<Self, String> {
        let lang = server.config.language;
        let _guard = server.login_lock.lock();
        if server.is_shutting_down() {
            return Err(shutdown_disconnect_msg(lang).to_string());
        }
        if let Some(reason) = server.banned_uuids.get(&uuid) {
            return Err(reason.value().clone());
        }
        if let Some(reason) = server.banned_names.get(&name_lower) {
            return Err(reason.value().clone());
        }
        if server.players.contains_key(&uuid)
            || server.players_by_name.contains_key(&name_lower)
            || server.pending_uuids.contains(&uuid)
            || server.pending_names.contains(&name_lower)
        {
            return Err(lang
                .tr(
                    "§c该玩家已在服务器中在线。",
                    "§cYou are already logged in on this server.",
                )
                .to_string());
        }
        let max_players = server.config.network.max_players as usize;
        let current = server.online_player_count() + server.pending_uuids.len();
        if current >= max_players {
            return Err(if lang.is_en() {
                format!("§cThe server is full ({current} / {max_players})!")
            } else {
                format!("§c服务器人数已满（{current} / {max_players}）！")
            });
        }
        server.pending_uuids.insert(uuid);
        server.pending_names.insert(name_lower.clone());
        Ok(Self {
            server: Arc::clone(server),
            uuid: Some(uuid),
            name_lower: Some(name_lower),
        })
    }

    fn promote(
        mut self,
        player: Arc<ConnectedPlayer>,
        profile_name: &str,
    ) -> Result<(), String> {
        let lang = self.server.config.language;
        let _guard = self.server.login_lock.lock();
        let Some(uuid) = self.uuid.take() else {
            return Err(lang
                .tr(
                    "§c登录预留已失效，请重新连接。",
                    "§cLogin session expired. Please reconnect.",
                )
                .to_string());
        };
        let reserved_name = self.name_lower.take();
        let profile_lower = profile_name.to_ascii_lowercase();

        let reject_reason = if self.server.is_shutting_down() {
            Some(shutdown_disconnect_msg(lang).to_string())
        } else if let Some(reason) = self.server.banned_uuids.get(&uuid) {
            Some(reason.value().clone())
        } else if let Some(reason) = self.server.banned_names.get(&profile_lower) {
            Some(reason.value().clone())
        } else if let Some(ref res_name) = reserved_name {
            self.server
                .banned_names
                .get(res_name)
                .map(|r| r.value().clone())
        } else {
            None
        };

        self.server.pending_uuids.remove(&uuid);
        if let Some(ref res_name) = reserved_name {
            self.server.pending_names.remove(res_name);
        }

        if let Some(reason) = reject_reason {
            return Err(reason);
        }

        self.server.register_online_player(player, profile_lower);
        Ok(())
    }
}

/// RAII cleanup guard ensuring that once a player is promoted into `server.players`,
/// disconnect cleanup ALWAYS executes even on early `?` returns or handler panics.
struct PlayerSessionGuard {
    server: Arc<ServerInner>,
    player: Arc<ConnectedPlayer>,
    cleaned: bool,
}

impl PlayerSessionGuard {
    fn new(server: Arc<ServerInner>, player: Arc<ConnectedPlayer>) -> Self {
        Self {
            server,
            player,
            cleaned: false,
        }
    }

    fn cleanup(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        let uuid = self.player.profile.uuid;
        let entity_id = self.player.entity_id;
        let profile_name = self.player.profile.name.clone();

        let removed_current = {
            let _login_guard = self.server.login_lock.lock();
            self.server
                .unregister_online_player(uuid, entity_id, &profile_name.to_ascii_lowercase())
                .is_some()
        };
        if removed_current {
            if self.player.chunk_resync_due.lock().take().is_some() {
                let _ = self.server.pending_chunk_resync_count.try_update(
                    Ordering::AcqRel,
                    Ordering::Acquire,
                    |cur| Some(cur.saturating_sub(1)),
                );
            }
            let pending_npc_len = {
                let mut pending = self.player.pending_npc_tab_removals.lock();
                let n = pending.len();
                pending.clear();
                n
            };
            if pending_npc_len > 0 {
                let _ = self.server.pending_npc_tab_removal_count.try_update(
                    Ordering::AcqRel,
                    Ordering::Acquire,
                    |cur| Some(cur.saturating_sub(pending_npc_len)),
                );
            }
            self.server.return_cursor_item(&self.player);
            self.server.set_player_open_container(&self.player, None);
            *self.player.gui_window_slots.lock() = None;
            self.server.detach_all_links(uuid);
            self.server.anticheat.on_player_quit(uuid);
            self.server.alerts_muted.remove(&uuid);
            self.server.manual_exempt.remove(&uuid);
            self.server
                .hidden_players
                .retain(|&(viewer, target)| viewer != uuid && target != uuid);

            // Evict empty personal ender chest entries on disconnect and cap offline entries to
            // prevent unbounded memory growth across long-lived server sessions.
            self.server.ender_chests.remove_if(&uuid, |_, container| {
                container
                    .lock()
                    .iter()
                    .all(|slot| slot.as_ref().is_none_or(|item| item.is_empty()))
            });
            const MAX_CACHED_OFFLINE_ENDER_CHESTS: usize = 1024;
            if self.server.ender_chests.len() > MAX_CACHED_OFFLINE_ENDER_CHESTS {
                let offline_keys: Vec<Uuid> = self
                    .server
                    .ender_chests
                    .iter()
                    .filter(|e| !self.server.players.contains_key(e.key()))
                    .take(256)
                    .map(|e| *e.key())
                    .collect();
                for stale_uuid in offline_keys {
                    if !self.server.players.contains_key(&stale_uuid) {
                        self.server.ender_chests.remove(&stale_uuid);
                    }
                }
            }

            self.server
                .prune_disconnected_player_from_teams(uuid, &profile_name);
            self.server
                .clear_viewer_tracking_on_disconnect(&self.player);
            self.server
                .despawn_player_from_all_trackers(&self.player, true);

            let mut quit_ev = PlayerQuitEvent {
                uuid,
                username: profile_name.clone(),
                quit_message: Some(ChatComponent::from_legacy_str(&if self.server.config.language.is_en() {
                    format!("§e{profile_name} left the game")
                } else {
                    format!("§e{profile_name} 离开了服务器")
                })),
            };
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.server.events.fire(&mut quit_ev);
            }));
            if let Some(msg) = quit_ev.quit_message {
                self.server.broadcast(msg);
            }
        }
    }
}

impl Drop for PlayerSessionGuard {
    fn drop(&mut self) {
        if !self.cleaned {
            self.cleanup();
        }
    }
}

impl Drop for LoginReservation {
    fn drop(&mut self) {
        if self.uuid.is_some() || self.name_lower.is_some() {
            let _guard = self.server.login_lock.lock();
            if let Some(uuid) = self.uuid.take() {
                self.server.pending_uuids.remove(&uuid);
            }
            if let Some(name_lower) = self.name_lower.take() {
                self.server.pending_names.remove(&name_lower);
            }
        }
    }
}

/// Resolves an incoming client protocol version against [`MultiVersionConfig`] policy.
pub fn resolve_login_protocol(
    cfg: &MultiVersionConfig,
    protocol_version: i32,
) -> Result<ProtocolVersion, String> {
    resolve_login_protocol_localized(cfg, protocol_version, ServerLanguage::Zh)
}

/// Resolves an incoming client protocol version against [`MultiVersionConfig`] policy
/// with localized rejection messages.
pub fn resolve_login_protocol_localized(
    cfg: &MultiVersionConfig,
    protocol_version: i32,
    lang: ServerLanguage,
) -> Result<ProtocolVersion, String> {
    if !cfg.enabled {
        if protocol_version == PROTOCOL_VERSION_1_8_9 {
            return Ok(ProtocolVersion::V1_8_9);
        }
        return Err(if lang.is_en() {
            format!(
                "§cUnsupported client version (protocol {protocol_version}). This server only supports Minecraft {MC_VERSION_1_8_9} (protocol {PROTOCOL_VERSION_1_8_9})."
            )
        } else {
            format!(
                "§c不支持的客户端版本（协议号 {protocol_version}），当前服务器仅支持 Minecraft {MC_VERSION_1_8_9}（协议 {PROTOCOL_VERSION_1_8_9}）。"
            )
        });
    }

    ProtocolVersion::from_protocol_with_policy(
        protocol_version,
        cfg.min_protocol,
        cfg.max_protocol,
        cfg.allow_future_protocols,
    )
    .ok_or_else(|| {
        if lang.is_en() {
            format!(
                "§cUnsupported client version (protocol {protocol_version}). Supported versions: Minecraft 1.8.9 - 26.4+ (protocol {}..={}).",
                cfg.min_protocol, cfg.max_protocol
            )
        } else {
            format!(
                "§c不支持的客户端版本（协议号 {protocol_version}），服务器支持 Minecraft 1.8.9 - 26.4+（协议 {}..={}）。",
                cfg.min_protocol, cfg.max_protocol
            )
        }
    })
}

/// Handles a single accepted TCP client connection from Handshaking through Play disconnect.
pub async fn handle_connection(
    server: Arc<ServerInner>,
    tcp_stream: TcpStream,
    peer_addr: SocketAddr,
) -> anyhow::Result<()> {
    let _conn_guard = ActiveConnGuard::enter(Arc::clone(&server));
    let mut shutdown_rx = server.shutdown_rx.clone();
    if *shutdown_rx.borrow() {
        return Ok(());
    }
    let mut stream = MinecraftStream::new(tcp_stream);
    // Cap pre-auth inbound packets tightly (64 KiB) to prevent memory amplification before login.
    stream.set_max_inbound_packet_size(64 * 1024);
    let timeout = Duration::from_secs(server.config.network.read_timeout_secs.max(5));

    let HandshakingServerbound::Handshake {
        protocol_version,
        server_address,
        server_port: _,
        next_state,
    } = tokio::select! {
        _ = shutdown_rx.changed() => {
            return Ok(());
        }
        res = tokio::time::timeout(timeout, stream.read_packet()) => {
            res??
        }
    };

    match next_state {
        NextState::Status => {
            handle_status(server, stream, peer_addr, protocol_version, timeout).await
        }
        NextState::Login => {
            handle_login_and_play(
                server,
                stream,
                peer_addr,
                protocol_version,
                server_address,
                timeout,
            )
            .await
        }
        NextState::Transfer => {
            if protocol_version < 766 {
                let tmp = VersionTranslator::new(ProtocolVersion::V1_8_9);
                send_login_disconnect(
                    &mut stream,
                    &tmp,
                    server.config.language.tr(
                        "§cTransfer 握手仅支持 Minecraft 1.20.5 及以上版本。",
                        "§cTransfer handshakes require Minecraft 1.20.5 or newer.",
                    ),
                )
                .await;
                return Ok(());
            }
            handle_login_and_play(
                server,
                stream,
                peer_addr,
                protocol_version,
                server_address,
                timeout,
            )
            .await
        }
    }
}

async fn write_raw_with_timeout(
    stream: &mut MinecraftStream<TcpStream>,
    packet_id: i32,
    payload: &[u8],
    dur: Duration,
) -> anyhow::Result<()> {
    tokio::time::timeout(dur, stream.write_raw_packet(packet_id, payload))
        .await
        .map_err(|_| anyhow::anyhow!("TCP 写入超时（>{}s）", dur.as_secs()))??;
    Ok(())
}

async fn send_login_disconnect(
    stream: &mut MinecraftStream<TcpStream>,
    translator: &VersionTranslator,
    reason: &str,
) {
    let (id, payload) = translator.encode_login_disconnect(&ChatComponent::from_legacy_str(reason));
    let _ = write_raw_with_timeout(stream, id, &payload, KICK_WRITE_TIMEOUT).await;
}

async fn send_config_disconnect(
    stream: &mut MinecraftStream<TcpStream>,
    version: ProtocolVersion,
    reason: &str,
) {
    let (id, payload) = ConfigClientbound::Disconnect {
        reason: ChatComponent::from_legacy_str(reason),
    }
    .encode(version);
    if id >= 0 {
        let _ = write_raw_with_timeout(stream, id, &payload, KICK_WRITE_TIMEOUT).await;
    }
}

async fn send_play_disconnect_immediate(
    stream: &mut MinecraftStream<TcpStream>,
    translator: &mut VersionTranslator,
    player: &ConnectedPlayer,
    fallback_reason: &str,
) {
    let reason = player
        .disconnect_reason
        .lock()
        .take()
        .unwrap_or_else(|| ChatComponent::from_legacy_str(fallback_reason));
    let _ = write_translated_with_timeout(
        stream,
        translator,
        &PlayClientbound::Disconnect { reason },
        KICK_WRITE_TIMEOUT,
    )
    .await;
}

struct ConfigPhaseResult {
    view_distance: Option<u8>,
    skin_parts: Option<u8>,
    brand: Option<String>,
}

async fn run_configuration_phase(
    server: &ServerInner,
    stream: &mut MinecraftStream<TcpStream>,
    translator: &VersionTranslator,
    version: ProtocolVersion,
    timeout: Duration,
    deferred_compression: Option<i32>,
) -> anyhow::Result<Option<ConfigPhaseResult>> {
    let lang = server.config.language;
    let mut shutdown_rx = server.shutdown_rx.clone();
    if *shutdown_rx.borrow() {
        send_login_disconnect(stream, translator, shutdown_disconnect_msg(lang)).await;
        return Ok(None);
    }

    let hard_deadline = tokio::time::Instant::now() + CONFIG_PHASE_MAX_DURATION;
    let ack_deadline = (tokio::time::Instant::now() + timeout).min(hard_deadline);

    let (ack_id, ack_payload) = tokio::select! {
        _ = shutdown_rx.changed() => {
            send_login_disconnect(stream, translator, shutdown_disconnect_msg(lang)).await;
            return Ok(None);
        }
        _ = tokio::time::sleep_until(ack_deadline) => {
            send_login_disconnect(
                stream,
                translator,
                lang.tr("§c等待 LoginAcknowledged 超时。", "§cTimed out waiting for LoginAcknowledged."),
            ).await;
            return Ok(None);
        }
        read_res = stream.read_raw_packet() => {
            match read_res {
                Ok(pkt) => pkt,
                Err(err) => return Err(err.into()),
            }
        }
    };
    let mut ack_reader = PacketReader::new(&ack_payload);
    if let Err(err) = LoginAcknowledged::decode(ack_id, &mut ack_reader) {
        send_login_disconnect(
            stream,
            translator,
            &if lang.is_en() {
                format!("§cInvalid LoginAcknowledged packet: {err}")
            } else {
                format!("§c无效的 LoginAcknowledged 数据包：{err}")
            },
        )
        .await;
        return Ok(None);
    }

    // 26.4+ (`>= 778`): activate previously negotiated compression right after receiving
    // uncompressed `LoginAcknowledged`, matching vanilla `ServerLoginPacketListenerImpl`.
    if let Some(threshold) = deferred_compression {
        stream.set_compression(threshold);
    }

    let server_cap = server.config.world.view_distance.clamp(2, 16);
    let mut result = ConfigPhaseResult {
        view_distance: None,
        skin_parts: None,
        brand: None,
    };

    let mut ka_interval = tokio::time::interval(Duration::from_secs(15));
    ka_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Consume the immediate initial tick so the first KeepAlive fires after 15 seconds.
    ka_interval.tick().await;
    let mut next_ka_id: i64 = 1;
    let mut last_sent_ka_id: Option<i64> = None;

    // Stage 1: buffer minecraft:brand + (on >= 766) ClientboundKnownPacks and flush ONCE.
    for (cfg_id, cfg_payload) in build_pre_known_packs_config_packets(version, "RustMC 1.8.9-26.4")
    {
        if cfg_id >= 0 {
            stream.buffer_raw_packet(cfg_id, &cfg_payload)?;
        }
    }
    flush_with_timeout(stream, WRITE_TIMEOUT).await?;

    let accepted_core_pack = if version.protocol >= 766 {
        let mut deadline = (tokio::time::Instant::now() + timeout).min(hard_deadline);
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    send_config_disconnect(stream, version, shutdown_disconnect_msg(lang)).await;
                    return Ok(None);
                }
                _ = tokio::time::sleep_until(deadline.min(hard_deadline)) => {
                    send_config_disconnect(
                        stream,
                        version,
                        lang.tr(
                            "§c配置阶段超时（等待 KnownPacks）。",
                            "§cConfiguration timed out (waiting for KnownPacks).",
                        ),
                    ).await;
                    return Ok(None);
                }
                _ = ka_interval.tick() => {
                    let ka_val = next_ka_id;
                    next_ka_id = next_ka_id.wrapping_add(1).max(1);
                    last_sent_ka_id = Some(ka_val);
                    let (ka_id, ka_payload) = ConfigClientbound::KeepAlive { id: ka_val }.encode(version);
                    write_raw_with_timeout(stream, ka_id, &ka_payload, WRITE_TIMEOUT).await?;
                }
                read_res = stream.read_raw_packet() => {
                    let (cid, cpayload) = match read_res {
                        Ok(pkt) => pkt,
                        Err(err) => return Err(err.into()),
                    };
                    deadline = (tokio::time::Instant::now() + timeout).min(hard_deadline);
                    match ConfigServerbound::decode(cid, &cpayload, version) {
                        Ok(ConfigServerbound::ClientInformation {
                            view_distance,
                            displayed_skin_parts,
                            ..
                        }) => {
                            result.view_distance = Some((view_distance.max(2) as u8).clamp(2, server_cap));
                            result.skin_parts = Some(displayed_skin_parts);
                        }
                        Ok(ConfigServerbound::CustomPayload { channel, data }) => {
                            if channel == "minecraft:brand" || channel == MC_BRAND_CHANNEL {
                                if let Ok(brand) = decode_mc_brand(&data) {
                                    result.brand = Some(brand);
                                }
                            }
                        }
                        Ok(ConfigServerbound::ServerboundKnownPacks { packs }) => {
                            break client_accepted_minecraft_core_pack(&packs, version);
                        }
                        Ok(ConfigServerbound::AcknowledgeFinishConfiguration) => {
                            send_config_disconnect(
                                stream,
                                version,
                                lang.tr(
                                    "§c配置阶段协议顺序错误（未完成 KnownPacks 协商）。",
                                    "§cConfiguration protocol error (KnownPacks not acknowledged).",
                                ),
                            )
                            .await;
                            return Ok(None);
                        }
                        Ok(ConfigServerbound::KeepAlive { id }) => {
                            if last_sent_ka_id != Some(id) {
                                send_config_disconnect(
                                    stream,
                                    version,
                                    lang.tr(
                                        "§c无效的配置阶段心跳响应。",
                                        "§cInvalid KeepAlive response during configuration.",
                                    ),
                                )
                                .await;
                                return Ok(None);
                            }
                            last_sent_ka_id = None;
                        }
                        Ok(ConfigServerbound::Pong { .. })
                        | Ok(ConfigServerbound::CookieResponse { .. })
                        | Ok(ConfigServerbound::ResourcePackResponse { .. })
                        | Ok(ConfigServerbound::CustomClickAction { .. })
                        | Ok(ConfigServerbound::AcceptCodeOfConduct) => {}
                        Err(err) => {
                            send_config_disconnect(
                                stream,
                                version,
                                &if lang.is_en() {
                                    format!("§cMalformed configuration packet (id=0x{cid:02X}): {err}")
                                } else {
                                    format!("§c配置阶段数据包格式错误 (id=0x{cid:02X})：{err}")
                                },
                            )
                            .await;
                            return Ok(None);
                        }
                    }
                }
            }
        }
    } else {
        false
    };

    // Stage 2: buffer pre-compressed RegistryData + UpdateTags + FinishConfiguration and flush in
    // cohesive batches (zero per-client Zlib compression and 1 syscall instead of ~20).
    let compression_threshold = stream.codec().compression_threshold().unwrap_or(-1);
    let post_frames =
        build_post_known_packs_config_preframed(version, accepted_core_pack, compression_threshold);
    for frame in post_frames.iter() {
        stream.buffer_preframed(frame.as_ref());
        if stream.pending_write_bytes() >= WRITE_FLUSH_THRESHOLD_BYTES {
            flush_with_timeout(stream, WRITE_TIMEOUT).await?;
        }
    }
    flush_with_timeout(stream, WRITE_TIMEOUT).await?;

    let mut deadline = (tokio::time::Instant::now() + timeout).min(hard_deadline);
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                send_config_disconnect(stream, version, shutdown_disconnect_msg(lang)).await;
                return Ok(None);
            }
            _ = tokio::time::sleep_until(deadline.min(hard_deadline)) => {
                send_config_disconnect(
                    stream,
                    version,
                    lang.tr(
                        "§c配置阶段超时（等待 FinishConfiguration 确认）。",
                        "§cConfiguration timed out (waiting for FinishConfiguration).",
                    ),
                ).await;
                return Ok(None);
            }
            _ = ka_interval.tick() => {
                let ka_val = next_ka_id;
                next_ka_id = next_ka_id.wrapping_add(1).max(1);
                last_sent_ka_id = Some(ka_val);
                let (ka_id, ka_payload) = ConfigClientbound::KeepAlive { id: ka_val }.encode(version);
                write_raw_with_timeout(stream, ka_id, &ka_payload, WRITE_TIMEOUT).await?;
            }
            read_res = stream.read_raw_packet() => {
                let (cid, cpayload) = match read_res {
                    Ok(pkt) => pkt,
                    Err(err) => return Err(err.into()),
                };
                deadline = (tokio::time::Instant::now() + timeout).min(hard_deadline);
                match ConfigServerbound::decode(cid, &cpayload, version) {
                    Ok(ConfigServerbound::ClientInformation {
                        view_distance,
                        displayed_skin_parts,
                        ..
                    }) => {
                        result.view_distance = Some((view_distance.max(2) as u8).clamp(2, server_cap));
                        result.skin_parts = Some(displayed_skin_parts);
                    }
                    Ok(ConfigServerbound::CustomPayload { channel, data }) => {
                        if channel == "minecraft:brand" || channel == MC_BRAND_CHANNEL {
                            if let Ok(brand) = decode_mc_brand(&data) {
                                result.brand = Some(brand);
                            }
                        }
                    }
                    Ok(ConfigServerbound::AcknowledgeFinishConfiguration) => {
                        return Ok(Some(result));
                    }
                    Ok(ConfigServerbound::KeepAlive { id }) => {
                        if last_sent_ka_id != Some(id) {
                            send_config_disconnect(
                                stream,
                                version,
                                lang.tr(
                                    "§c无效的配置阶段心跳响应。",
                                    "§cInvalid KeepAlive response during configuration.",
                                ),
                            )
                            .await;
                            return Ok(None);
                        }
                        last_sent_ka_id = None;
                    }
                    Ok(ConfigServerbound::Pong { .. })
                    | Ok(ConfigServerbound::CookieResponse { .. })
                    | Ok(ConfigServerbound::ResourcePackResponse { .. })
                    | Ok(ConfigServerbound::ServerboundKnownPacks { .. })
                    | Ok(ConfigServerbound::CustomClickAction { .. })
                    | Ok(ConfigServerbound::AcceptCodeOfConduct) => {}
                    Err(err) => {
                        send_config_disconnect(
                            stream,
                            version,
                            &if lang.is_en() {
                                format!("§cMalformed configuration packet (id=0x{cid:02X}): {err}")
                            } else {
                                format!("§c配置阶段数据包格式错误 (id=0x{cid:02X})：{err}")
                            },
                        )
                        .await;
                        return Ok(None);
                    }
                }
            }
        }
    }
}

async fn handle_status(
    server: Arc<ServerInner>,
    mut stream: MinecraftStream<TcpStream>,
    peer_addr: SocketAddr,
    client_protocol: i32,
    timeout: Duration,
) -> anyhow::Result<()> {
    let mut shutdown_rx = server.shutdown_rx.clone();
    if *shutdown_rx.borrow() {
        return Ok(());
    }
    let req: StatusServerbound = tokio::select! {
        _ = shutdown_rx.changed() => return Ok(()),
        res = tokio::time::timeout(timeout, stream.read_packet()) => res??,
    };
    if !matches!(req, StatusServerbound::Request) {
        anyhow::bail!("expected Status Request packet");
    }

    let (reported_protocol, reported_version) = if server.config.multiversion.enabled {
        let mv = &server.config.multiversion;
        if let Some(ver) = ProtocolVersion::from_protocol_with_policy(
            client_protocol,
            mv.min_protocol,
            mv.max_protocol,
            mv.allow_future_protocols,
        ) {
            (ver.protocol, ver.name().to_string())
        } else {
            let fallback = ProtocolVersion {
                protocol: mv.max_protocol,
            };
            (fallback.protocol, fallback.name().to_string())
        }
    } else {
        (PROTOCOL_VERSION_1_8_9, MC_VERSION_1_8_9.to_string())
    };

    let online_count = server.online_player_count();
    let mut ping_ev = ServerPingEvent {
        motd: ChatComponent::from_legacy_str(&server.config.network.motd),
        max_players: server.config.network.max_players as usize,
        online_players: online_count,
        protocol_version: reported_protocol,
        version_name: reported_version,
        remote_addr: peer_addr,
    };
    server.events.fire(&mut ping_ev);

    let sample = server
        .players
        .iter()
        .take(12)
        .map(|entry| {
            let p = entry.value();
            PlayerSample {
                name: p.profile.name.clone(),
                id: format_uuid_hyphenated(&p.profile.uuid),
            }
        })
        .collect();

    let favicon = server.cached_favicon.clone();

    let status = StatusResponse {
        version: VersionInfo {
            name: ping_ev.version_name,
            protocol: ping_ev.protocol_version,
        },
        players: PlayersInfo {
            max: ping_ev.max_players,
            online: ping_ev.online_players,
            sample,
        },
        description: ping_ev.motd,
        favicon,
        enforces_secure_chat: (client_protocol >= 759).then_some(false),
    };

    let status_pkt = StatusClientbound::from_status_response_for_protocol(&status, client_protocol)?;
    tokio::time::timeout(WRITE_TIMEOUT, stream.write_packet(&status_pkt))
        .await
        .map_err(|_| anyhow::anyhow!("Status 响应写入超时"))??;

    let ping_res = tokio::select! {
        _ = shutdown_rx.changed() => return Ok(()),
        res = tokio::time::timeout(timeout, stream.read_packet::<StatusServerbound>()) => res,
    };
    if let Ok(Ok(StatusServerbound::Ping { payload })) = ping_res {
        let _ = tokio::time::timeout(
            WRITE_TIMEOUT,
            stream.write_packet(&StatusClientbound::Pong { payload }),
        )
        .await;
    }

    Ok(())
}

async fn write_translated_with_timeout(
    stream: &mut MinecraftStream<TcpStream>,
    translator: &mut VersionTranslator,
    pkt: &PlayClientbound,
    dur: Duration,
) -> anyhow::Result<()> {
    let frames = translator.encode_play_clientbound(pkt)?;
    for (id, payload) in frames {
        write_raw_with_timeout(stream, id, &payload, dur).await?;
    }
    Ok(())
}

const WRITE_FLUSH_THRESHOLD_BYTES: usize = 32 * 1024;
const LOW_PRIORITY_FLUSH_THRESHOLD_BYTES: usize = 16 * 1024;
const LOW_PRIORITY_FLUSH_DELAY: Duration = Duration::from_millis(4);
const MAX_OUTBOUND_DRAIN_BURST: usize = 128;

async fn flush_with_timeout(
    stream: &mut MinecraftStream<TcpStream>,
    dur: Duration,
) -> anyhow::Result<()> {
    if !stream.has_pending_writes() {
        return Ok(());
    }
    tokio::time::timeout(dur, stream.flush_pending_writes())
        .await
        .map_err(|_| anyhow::anyhow!("数据包刷新超时"))??;
    Ok(())
}

async fn write_translated_buffered(
    stream: &mut MinecraftStream<TcpStream>,
    translator: &mut VersionTranslator,
    pkt: &PlayClientbound,
) -> anyhow::Result<()> {
    let frames = translator.encode_play_clientbound(pkt)?;
    for (id, payload) in frames {
        stream.buffer_raw_packet(id, &payload)?;
        if stream.pending_write_bytes() >= WRITE_FLUSH_THRESHOLD_BYTES {
            flush_with_timeout(stream, WRITE_TIMEOUT).await?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlayWriteStatus {
    Ok,
    CancelledForDisconnect,
    IoError,
}

async fn flush_play_cancellable(
    stream: &mut MinecraftStream<TcpStream>,
    player: &ConnectedPlayer,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> PlayWriteStatus {
    if !stream.has_pending_writes() {
        return PlayWriteStatus::Ok;
    }
    loop {
        if player.disconnect_flag.load(Ordering::Acquire) || *shutdown_rx.borrow() {
            return PlayWriteStatus::CancelledForDisconnect;
        }
        enum FlushWait {
            Done(PlayWriteStatus),
            ShutdownChanged,
        }
        let step = tokio::select! {
            biased;
            _ = player.disconnect_notify.notified() => {
                FlushWait::Done(PlayWriteStatus::CancelledForDisconnect)
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    FlushWait::Done(PlayWriteStatus::CancelledForDisconnect)
                } else {
                    FlushWait::ShutdownChanged
                }
            }
            res = flush_with_timeout(stream, WRITE_TIMEOUT) => {
                FlushWait::Done(if res.is_ok() {
                    PlayWriteStatus::Ok
                } else {
                    PlayWriteStatus::IoError
                })
            }
        };
        match step {
            FlushWait::Done(status) => return status,
            FlushWait::ShutdownChanged => continue,
        }
    }
}

#[inline]
fn is_disconnect_outbound(pkt: &OutboundPacket) -> bool {
    matches!(pkt, OutboundPacket::Play(inner) if matches!(**inner, PlayClientbound::Disconnect { .. }))
}

async fn buffer_play_cancellable(
    stream: &mut MinecraftStream<TcpStream>,
    translator: &mut VersionTranslator,
    outbound: &OutboundPacket,
    player: &ConnectedPlayer,
    pending_teleport_dest: &mut Option<(f64, f64, f64, Instant)>,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> PlayWriteStatus {
    match outbound {
        OutboundPacket::PreFramed(frame) | OutboundPacket::PreFramedLowPriority(frame) => {
            stream.buffer_preframed(frame.as_ref());
            if stream.pending_write_bytes() >= WRITE_FLUSH_THRESHOLD_BYTES {
                return flush_play_cancellable(stream, player, shutdown_rx).await;
            }
            PlayWriteStatus::Ok
        }
        OutboundPacket::Play(pkt) => {
            let is_disconnect = matches!(**pkt, PlayClientbound::Disconnect { .. });
            let teleport_dest = match &**pkt {
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. } => Some((*x, *y, *z)),
                _ => None,
            };
            let encoded = translator.encode_play_clientbound(pkt);
            if let Some((tx, ty, tz)) = teleport_dest {
                // `translator.encode_play_clientbound` has now pushed the teleport ID into
                // `translator.pending_teleports`, so hand off tracking from `pending_outbound_teleports`.
                let _ = player.pending_outbound_teleports.try_update(
                    Ordering::AcqRel,
                    Ordering::Acquire,
                    |v| Some(v.saturating_sub(1)),
                );
                *pending_teleport_dest = Some((tx, ty, tz, Instant::now()));
            }
            let Ok(frames) = encoded else {
                return PlayWriteStatus::IoError;
            };
            for (id, payload) in frames {
                if stream.buffer_raw_packet(id, &payload).is_err() {
                    return PlayWriteStatus::IoError;
                }
                if !is_disconnect && stream.pending_write_bytes() >= WRITE_FLUSH_THRESHOLD_BYTES {
                    let status = flush_play_cancellable(stream, player, shutdown_rx).await;
                    if status != PlayWriteStatus::Ok {
                        return status;
                    }
                }
            }
            PlayWriteStatus::Ok
        }
    }
}

async fn handle_login_and_play(
    server: Arc<ServerInner>,
    mut stream: MinecraftStream<TcpStream>,
    peer_addr: SocketAddr,
    protocol_version: i32,
    server_address: String,
    timeout: Duration,
) -> anyhow::Result<()> {
    let lang = server.config.language;
    let mut shutdown_rx = server.shutdown_rx.clone();
    let version = match resolve_login_protocol_localized(
        &server.config.multiversion,
        protocol_version,
        lang,
    ) {
        Ok(v) => v,
        Err(reason) => {
            let tmp = VersionTranslator::new(ProtocolVersion::V1_8_9);
            send_login_disconnect(&mut stream, &tmp, &reason).await;
            return Ok(());
        }
    };

    let mut translator =
        VersionTranslator::with_legacy_pvp(version, server.config.multiversion.legacy_pvp_1_8);
    // Vanilla < 1.17.1 (including 1.8.9) enforces a 2 MiB decompressed packet limit in
    // `NettyCompressionDecoder`; cap outbound frames accordingly while keeping inbound capped
    // tightly (64 KiB during login, 256 KiB in Config/Play) to prevent zlib amplification DoS.
    if version.protocol < 755 {
        stream.set_max_outbound_packet_size(2 * 1024 * 1024);
    }

    if *shutdown_rx.borrow() {
        send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
        return Ok(());
    }

    // Enforce BungeeCord proxy trust & IP forwarding before reading LoginStart.
    let bungee_identity = match bungee::validate_bungeecord_login(
        &server.config.bungeecord,
        peer_addr,
        &server_address,
    ) {
        Ok(id) => id,
        Err(reason) => {
            send_login_disconnect(&mut stream, &translator, reason.localized_message(lang)).await;
            return Ok(());
        }
    };

    let (login_pkt_id, login_payload) = tokio::select! {
        _ = shutdown_rx.changed() => {
            send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
            return Ok(());
        }
        res = tokio::time::timeout(timeout, stream.read_raw_packet()) => {
            match res {
                Ok(Ok(pkt)) => pkt,
                Ok(Err(err)) => return Err(err.into()),
                Err(_) => {
                    send_login_disconnect(
                        &mut stream,
                        &translator,
                        lang.tr("§c登录握手超时。", "§cLogin handshake timed out."),
                    ).await;
                    return Ok(());
                }
            }
        }
    };
    let (name, _client_uuid, profile_public_key) =
        match translator.decode_login_start_full(login_pkt_id, &login_payload) {
            Ok(decoded) => decoded,
            Err(err) => {
                send_login_disconnect(
                    &mut stream,
                    &translator,
                    &if lang.is_en() {
                        format!("§cInvalid LoginStart packet: {err}")
                    } else {
                        format!("§c无效的 LoginStart 数据包：{err}")
                    },
                )
                .await;
                return Ok(());
            }
        };

    if name.is_empty()
        || name.len() > 16
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        send_login_disconnect(
            &mut stream,
            &translator,
            lang.tr(
                "§c无效的游戏用户名（仅支持 1~16 位字母、数字或下划线）。",
                "§cInvalid username (must be 1-16 alphanumeric or underscore characters).",
            ),
        )
        .await;
        return Ok(());
    }

    let (profile, effective_addr, bungee_forwarded) = if let Some(forwarded) = bungee_identity {
        (
            GameProfile {
                uuid: forwarded.player_uuid,
                name,
                properties: forwarded.properties,
            },
            forwarded.client_addr,
            true,
        )
    } else if server.config.network.online_mode {
        if version.uses_26_4_deferred_connection_options() {
            // Minecraft `26.4+` (`>= 778`) Login Encryption:
            // X25519 (`XDH`) + HKDF-SHA256 + HmacSHA256 + separate-key/IV AES-128-CFB8
            // activated via `ClientboundApplyOptionsPacket (0x06)` <-> `ServerboundOptionsAppliedPacket (0x05)`.
            let mut priv_bytes = [0u8; 32];
            rand::rngs::OsRng.fill_bytes(&mut priv_bytes);
            let mut salt_bytes = [0u8; 8];
            rand::rngs::OsRng.fill_bytes(&mut salt_bytes);
            let salt = i64::from_be_bytes(salt_bytes);
            let server_kp = rustmc_protocol::X25519KeyPair::from_private_bytes(priv_bytes);
            let should_authenticate = server.session_verifier.should_authenticate();

            let (req_id, req_payload) = translator.encode_v26_4_key_request(
                salt,
                rustmc_protocol::DEFAULT_SERVER_NAME,
                server_kp.public_key_spki(),
                should_authenticate,
            );
            write_raw_with_timeout(&mut stream, req_id, &req_payload, WRITE_TIMEOUT).await?;

            let (resp_id, resp_payload) = tokio::select! {
                _ = shutdown_rx.changed() => {
                    send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
                    return Ok(());
                }
                res = tokio::time::timeout(timeout, stream.read_raw_packet()) => {
                    match res {
                        Ok(Ok(pkt)) => pkt,
                        Ok(Err(err)) => return Err(err.into()),
                        Err(_) => {
                            send_login_disconnect(
                                &mut stream,
                                &translator,
                                lang.tr("§c加密握手超时。", "§cEncryption handshake timed out."),
                            ).await;
                            return Ok(());
                        }
                    }
                }
            };
            let (client_spki, client_signature) =
                match translator.decode_v26_4_key_response(resp_id, &resp_payload) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        send_login_disconnect(
                            &mut stream,
                            &translator,
                            &if lang.is_en() {
                                format!("§cInvalid encryption response: {err}")
                            } else {
                                format!("§c加密响应无效：{err}")
                            },
                        )
                        .await;
                        return Ok(());
                    }
                };

            let _crypto_permit = tokio::select! {
                _ = shutdown_rx.changed() => {
                    send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
                    return Ok(());
                }
                res = tokio::time::timeout(timeout, Arc::clone(&server.crypto_semaphore).acquire_owned()) => {
                    match res {
                        Ok(Ok(p)) => p,
                        _ => {
                            send_login_disconnect(
                                &mut stream,
                                &translator,
                                lang.tr(
                                    "§c认证队列繁忙，请稍后重试。",
                                    "§cAuthentication queue is busy. Please try again shortly.",
                                ),
                            ).await;
                            return Ok(());
                        }
                    }
                }
            };

            let common_info = rustmc_protocol::SessionCommonInfo {
                protocol_version: version.protocol,
                salt,
                authentication_requested: should_authenticate,
            };
            let name_for_kdf = name.clone();
            let derive_res = tokio::task::spawn_blocking(move || {
                rustmc_protocol::SessionKeys::derive(
                    rustmc_protocol::SessionSide::Server,
                    &server_kp,
                    rustmc_protocol::DEFAULT_SERVER_NAME,
                    &client_spki,
                    &name_for_kdf,
                    common_info,
                )
            })
            .await;
            drop(_crypto_permit);

            let session_keys = match derive_res {
                Ok(Ok(keys)) => keys,
                Ok(Err(err)) => {
                    send_login_disconnect(
                        &mut stream,
                        &translator,
                        &if lang.is_en() {
                            format!("§cKey exchange failed: {err}")
                        } else {
                            format!("§c密钥交换失败：{err}")
                        },
                    )
                    .await;
                    return Ok(());
                }
                Err(_) => {
                    send_login_disconnect(
                        &mut stream,
                        &translator,
                        lang.tr("§c密钥交换内部错误。", "§cInternal key exchange error."),
                    )
                    .await;
                    return Ok(());
                }
            };

            if !session_keys.verify_integrity_digest(&client_signature) {
                send_login_disconnect(
                    &mut stream,
                    &translator,
                    lang.tr(
                        "§c加密完整性签名校验失败。",
                        "§cEncryption integrity signature mismatch.",
                    ),
                )
                .await;
                return Ok(());
            }

            let iv_pair = session_keys.derive_iv_pair();
            let auth_digest = session_keys.compute_keys_authentication_digest();

            let verified_profile = tokio::select! {
                _ = shutdown_rx.changed() => {
                    send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
                    return Ok(());
                }
                res = tokio::time::timeout(
                    SESSION_VERIFY_TIMEOUT,
                    server.session_verifier.verify_session(&name, &auth_digest, Some(peer_addr.ip())),
                ) => {
                    match res {
                        Ok(Ok(prof)) => prof,
                        Ok(Err(err)) => {
                            send_login_disconnect(
                                &mut stream,
                                &translator,
                                &if lang.is_en() {
                                    format!("§cSession verification failed: {err}")
                                } else {
                                    format!("§c正版会话验证失败：{err}")
                                },
                            )
                            .await;
                            return Ok(());
                        }
                        Err(_) => {
                            send_login_disconnect(
                                &mut stream,
                                &translator,
                                lang.tr(
                                    "§c正版会话验证超时，请稍后重试。",
                                    "§cSession verification timed out. Please try again shortly.",
                                ),
                            )
                            .await;
                            return Ok(());
                        }
                    }
                }
            };

            // Send `ClientboundApplyOptionsPacket (0x06)` with `FLAG_ENCRYPTION (0x01)` unencrypted,
            // then immediately enable outbound encryption (the client enables its inbound decryptor
            // on receiving `0x06` before replying), wait for `ServerboundOptionsAppliedPacket (0x05)`
            // unencrypted, and then enable inbound decryption.
            let (apply_id, apply_payload) =
                translator.encode_v26_4_apply_options(rustmc_protocol::LOGIN_OPTION_ENCRYPTION);
            write_raw_with_timeout(&mut stream, apply_id, &apply_payload, WRITE_TIMEOUT).await?;
            stream.enable_outbound_encryption(
                &session_keys.outbound_stream_key(rustmc_protocol::SessionSide::Server),
                &iv_pair.outbound_iv(rustmc_protocol::SessionSide::Server),
            );

            let (ack_id, ack_payload) = tokio::select! {
                _ = shutdown_rx.changed() => {
                    send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
                    return Ok(());
                }
                res = tokio::time::timeout(timeout, stream.read_raw_packet()) => {
                    match res {
                        Ok(Ok(pkt)) => pkt,
                        Ok(Err(err)) => return Err(err.into()),
                        Err(_) => {
                            send_login_disconnect(
                                &mut stream,
                                &translator,
                                lang.tr(
                                    "§c等待客户端加密确认超时。",
                                    "§cTimed out waiting for encryption options acknowledgement.",
                                ),
                            ).await;
                            return Ok(());
                        }
                    }
                }
            };
            if let Err(err) = translator.decode_v26_4_options_applied(ack_id, &ack_payload) {
                send_login_disconnect(
                    &mut stream,
                    &translator,
                    &if lang.is_en() {
                        format!("§cInvalid encryption options acknowledgement: {err}")
                    } else {
                        format!("§c无效的加密确认数据包：{err}")
                    },
                )
                .await;
                return Ok(());
            }

            stream.enable_inbound_encryption(
                &session_keys.inbound_stream_key(rustmc_protocol::SessionSide::Server),
                &iv_pair.inbound_iv(rustmc_protocol::SessionSide::Server),
            );

            (verified_profile, peer_addr, false)
        } else {
        // Validate optional 1.19-1.19.2 ProfilePublicKey bounds & expiry up front before
        // issuing EncryptionRequest or allocating crypto permits.
        if let Some(pk) = profile_public_key.as_ref() {
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            if pk.timestamp <= 0 || pk.timestamp < now_ms {
                send_login_disconnect(
                    &mut stream,
                    &translator,
                    lang.tr("§c玩家公钥已过期。", "§cPlayer public key has expired."),
                ).await;
                return Ok(());
            }
            if pk.public_key.len() > MAX_PROFILE_RSA_KEY_DER_LEN || pk.signature.len() > 512 {
                send_login_disconnect(
                    &mut stream,
                    &translator,
                    lang.tr(
                        "§c玩家公钥尺寸超出安全限制。",
                        "§cPlayer public key exceeds size limits.",
                    ),
                )
                .await;
                return Ok(());
            }
        }

        let mut verify_token = [0u8; 4];
        rand::thread_rng().fill_bytes(&mut verify_token);

        let should_authenticate = server.session_verifier.should_authenticate();
        let (req_id, req_payload) = translator.encode_encryption_request(
            "",
            server.rsa_keypair.public_key_der(),
            &verify_token,
            should_authenticate,
        );
        write_raw_with_timeout(&mut stream, req_id, &req_payload, WRITE_TIMEOUT).await?;

        let (resp_id, resp_payload) = tokio::select! {
            _ = shutdown_rx.changed() => {
                send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
                return Ok(());
            }
            res = tokio::time::timeout(timeout, stream.read_raw_packet()) => {
                match res {
                    Ok(Ok(pkt)) => pkt,
                    Ok(Err(err)) => return Err(err.into()),
                    Err(_) => {
                        send_login_disconnect(
                            &mut stream,
                            &translator,
                            lang.tr("§c加密握手超时。", "§cEncryption handshake timed out."),
                        ).await;
                        return Ok(());
                    }
                }
            }
        };
        let (shared_secret, challenge) =
            match translator.decode_encryption_response_full(resp_id, &resp_payload) {
                Ok(parsed) => parsed,
                Err(err) => {
                    send_login_disconnect(
                        &mut stream,
                        &translator,
                        &if lang.is_en() {
                            format!("§cInvalid encryption response: {err}")
                        } else {
                            format!("§c加密响应无效：{err}")
                        },
                    )
                    .await;
                    return Ok(());
                }
            };

        let _crypto_permit = tokio::select! {
            _ = shutdown_rx.changed() => {
                send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
                return Ok(());
            }
            res = tokio::time::timeout(timeout, Arc::clone(&server.crypto_semaphore).acquire_owned()) => {
                match res {
                    Ok(Ok(p)) => p,
                    _ => {
                        send_login_disconnect(
                            &mut stream,
                            &translator,
                            lang.tr(
                                "§c认证队列繁忙，请稍后重试。",
                                "§cAuthentication queue is busy. Please try again shortly.",
                            ),
                        ).await;
                        return Ok(());
                    }
                }
            }
        };

        match challenge {
            EncryptionVerifyChallenge::EncryptedToken(encrypted_token) => {
                let kp = server.rsa_keypair.clone();
                let decrypt_res =
                    tokio::task::spawn_blocking(move || kp.decrypt_pkcs1(&encrypted_token)).await;
                let decrypted_token = match decrypt_res {
                    Ok(Ok(tok)) => tok,
                    _ => {
                        send_login_disconnect(
                            &mut stream,
                            &translator,
                            lang.tr(
                                "§c加密校验令牌解密失败。",
                                "§cFailed to decrypt encryption verify token.",
                            ),
                        )
                        .await;
                        return Ok(());
                    }
                };
                if decrypted_token.as_slice() != verify_token {
                    send_login_disconnect(
                        &mut stream,
                        &translator,
                        lang.tr(
                            "§c加密校验令牌不匹配。",
                            "§cEncryption verify token mismatch.",
                        ),
                    ).await;
                    return Ok(());
                }
            }
            EncryptionVerifyChallenge::SignedSalt { salt, signature } => {
                let Some(pk) = profile_public_key.as_ref() else {
                    send_login_disconnect(
                        &mut stream,
                        &translator,
                        lang.tr(
                            "§c缺少用于验证签名盐值的玩家公钥。",
                            "§cMissing player public key required to verify signed salt.",
                        ),
                    )
                    .await;
                    return Ok(());
                };
                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as i64;
                if pk.timestamp <= 0 || pk.timestamp < now_ms {
                    send_login_disconnect(
                        &mut stream,
                        &translator,
                        lang.tr("§c玩家公钥已过期。", "§cPlayer public key has expired."),
                    ).await;
                    return Ok(());
                }
                if pk.public_key.len() > MAX_PROFILE_RSA_KEY_DER_LEN || signature.len() > 512 {
                    send_login_disconnect(
                        &mut stream,
                        &translator,
                        lang.tr(
                            "§c玩家公钥尺寸超出安全限制。",
                            "§cPlayer public key exceeds size limits.",
                        ),
                    )
                    .await;
                    return Ok(());
                }
                if !server
                    .session_verifier
                    .verify_profile_public_key(version.protocol, _client_uuid, pk)
                {
                    send_login_disconnect(
                        &mut stream,
                        &translator,
                        lang.tr(
                            "§c无法验证玩家公钥的 Mojang 签名证书。",
                            "§cFailed to verify Mojang certificate for player public key.",
                        ),
                    )
                    .await;
                    return Ok(());
                }
                let mut signed_msg = Vec::with_capacity(verify_token.len() + 8);
                signed_msg.extend_from_slice(&verify_token);
                signed_msg.extend_from_slice(&salt.to_be_bytes());
                let pubkey_der = pk.public_key.clone();
                let sig_ok = tokio::task::spawn_blocking(move || {
                    verify_pkcs1v15_sha256_der(&pubkey_der, &signed_msg, &signature)
                })
                .await
                .unwrap_or(false);
                if !sig_ok {
                    send_login_disconnect(
                        &mut stream,
                        &translator,
                        lang.tr(
                            "§c加密挑战签名校验失败。",
                            "§cEncryption challenge signature verification failed.",
                        ),
                    )
                    .await;
                    return Ok(());
                }
            }
        }

        let kp = server.rsa_keypair.clone();
        let decrypted_secret = match tokio::task::spawn_blocking(move || kp.decrypt_pkcs1(&shared_secret)).await {
            Ok(Ok(sec)) => sec,
            _ => {
                send_login_disconnect(
                    &mut stream,
                    &translator,
                    lang.tr("§c共享密钥解密失败。", "§cFailed to decrypt shared secret."),
                ).await;
                return Ok(());
            }
        };
        drop(_crypto_permit);

        let Ok(secret_16): Result<[u8; 16], _> = decrypted_secret.try_into() else {
            send_login_disconnect(
                &mut stream,
                &translator,
                lang.tr("§c无效的 AES 共享密钥长度。", "§cInvalid AES shared secret length."),
            ).await;
            return Ok(());
        };

        stream.enable_encryption(&secret_16);

        let server_hash =
            mojang_server_hash("", &secret_16, server.rsa_keypair.public_key_der());
        let verified_profile = tokio::select! {
            _ = shutdown_rx.changed() => {
                send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
                return Ok(());
            }
            res = tokio::time::timeout(
                SESSION_VERIFY_TIMEOUT,
                server.session_verifier.verify_session(&name, &server_hash, Some(peer_addr.ip())),
            ) => {
                match res {
                    Ok(Ok(prof)) => prof,
                    Ok(Err(err)) => {
                        send_login_disconnect(
                            &mut stream,
                            &translator,
                            &if lang.is_en() {
                                format!("§cSession verification failed: {err}")
                            } else {
                                format!("§c正版会话验证失败：{err}")
                            },
                        )
                        .await;
                        return Ok(());
                    }
                    Err(_) => {
                        send_login_disconnect(
                            &mut stream,
                            &translator,
                            lang.tr(
                                "§c正版会话验证超时，请稍后重试。",
                                "§cSession verification timed out. Please try again shortly.",
                            ),
                        )
                        .await;
                        return Ok(());
                    }
                }
            }
        };
        (verified_profile, peer_addr, false)
        }
    } else {
        (GameProfile::offline(name), peer_addr, false)
    };

    // PlayerPreLoginEvent
    let mut pre_login = PlayerPreLoginEvent {
        profile,
        remote_addr: effective_addr,
        bungee_forwarded,
        kick_reason: None,
        cancelled: false,
    };
    server.events.fire(&mut pre_login);
    if pre_login.cancelled {
        let reason = pre_login.kick_reason.unwrap_or_else(|| {
            ChatComponent::from_legacy_str(lang.tr(
                "§c你被禁止加入此服务器。",
                "§cYou are not allowed to join this server.",
            ))
        });
        let (id, payload) = translator.encode_login_disconnect(&reason);
        let _ = write_raw_with_timeout(&mut stream, id, &payload, KICK_WRITE_TIMEOUT).await;
        return Ok(());
    }
    let profile = pre_login.profile;

    // Atomic duplicate, ban, shutdown, and max-player check/reservation (prevents login TOCTOU races).
    let login_reservation = match LoginReservation::acquire(
        &server,
        profile.uuid,
        profile.name.to_ascii_lowercase(),
    ) {
        Ok(res) => res,
        Err(reason) => {
            send_login_disconnect(&mut stream, &translator, &reason).await;
            return Ok(());
        }
    };

    // Compression negotiation
    let threshold = server.config.network.compression_threshold;
    let deferred_compression = if threshold >= 0 {
        tokio::time::timeout(
            WRITE_TIMEOUT,
            stream.write_packet(&rustmc_protocol::LoginClientbound::SetCompression { threshold }),
        )
        .await
        .map_err(|_| anyhow::anyhow!("SetCompression 写入超时"))??;
        if version.uses_26_4_deferred_connection_options() {
            // 26.4+ (`>= 778`): `SetupCompression` only stages the threshold; compression activates
            // via `LoginFinished.options (0x02)` right after `LoginAcknowledged`.
            translator.set_compression_enabled(true);
            Some(threshold)
        } else {
            stream.set_compression(threshold);
            None
        }
    } else {
        None
    };

    // LoginSuccess (version-specific UUID/properties/options format)
    let (succ_id, succ_payload) =
        translator.encode_login_success(profile.uuid, &profile.name, &profile.properties);
    write_raw_with_timeout(&mut stream, succ_id, &succ_payload, WRITE_TIMEOUT).await?;

    // Raise inbound limit for Config/Play (256 KiB — well above vanilla's 32 KiB serverbound
    // PluginMessage/Book limit while blocking 8 MiB inbound zlib decompression amplification).
    stream.set_max_inbound_packet_size(256 * 1024);

    // === 1.20.2+ (Protocol 764+) Two-Stage Configuration Phase ===
    let mut config_view_distance: Option<u8> = None;
    let mut config_skin_parts: Option<u8> = None;
    let mut config_brand: Option<String> = None;

    if version.uses_configuration_state() {
        let Some(cfg_res) = run_configuration_phase(
            &server,
            &mut stream,
            &translator,
            version,
            timeout,
            deferred_compression,
        )
        .await?
        else {
            return Ok(());
        };
        config_view_distance = cfg_res.view_distance;
        config_skin_parts = cfg_res.skin_parts;
        config_brand = cfg_res.brand;
    }

    // === Play Join Sequence ===
    let entity_id = server.allocate_entity_id();
    let initial_world_name = server.default_world_name.clone();
    let initial_world = server.default_world();
    let spawn_loc = initial_world.spawn_location();
    let gamemode = server.config.world.gamemode;
    let server_vd_cap = server.config.world.view_distance.clamp(2, 16);
    let view_distance = config_view_distance
        .unwrap_or(server_vd_cap)
        .clamp(2, server_vd_cap);

    translator.set_view_distance(view_distance as i32);
    translator.set_online_mode(server.config.network.online_mode);

    let mut player_state = PlayerState::new(
        entity_id,
        profile.clone(),
        spawn_loc,
        gamemode,
        effective_addr,
    );
    player_state.bungee_forwarded = bungee_forwarded;
    player_state.view_distance = view_distance;
    if let Some(parts) = config_skin_parts {
        player_state.skin_parts = parts;
    }
    if let Some(brand) = config_brand {
        player_state.client_brand = Some(brand);
    }

    // 1..9 + pre-chunk metadata: buffer initial Play Join state packets and flush in ONE batch.
    // 1. JoinGame (VersionTranslator also emits generic.attack_speed=1024.0 for 1.9+ when legacy_pvp_1_8=true)
    write_translated_buffered(
        &mut stream,
        &mut translator,
        &PlayClientbound::JoinGame {
            entity_id,
            gamemode,
            hardcore: server.config.world.hardcore,
            dimension: initial_world.dimension(),
            difficulty: initial_world.difficulty(),
            max_players: server.config.network.max_players.min(u8::MAX as u32) as u8,
            level_type: initial_world.level_type().to_string(),
            reduced_debug_info: false,
        },
    )
    .await?;

    // 2. MC|Brand (omitted on 1.20.2+ since minecraft:brand is already sent in Configuration)
    if !version.uses_configuration_state() {
        write_translated_buffered(
            &mut stream,
            &mut translator,
            &PlayClientbound::PluginMessage {
                channel: MC_BRAND_CHANNEL.to_string(),
                data: encode_mc_brand("RustMC 1.8.9"),
            },
        )
        .await?;
    }

    // 2b. Play-state UpdateTags (emitted ONLY for 1.13–1.20.1 / 393..=763 using static cache;
    // fixes water swimming/buoyancy & ladder climbing on real 1.13–1.20.1 clients, no-op otherwise)
    if (393..=763).contains(&version.protocol) {
        let tags_id = version.clientbound_ids_ref().update_tags;
        if tags_id != NO_PACKET_ID {
            let payload = encode_play_update_tags_cached(version);
            stream.buffer_raw_packet(tags_id, &payload)?;
            if stream.pending_write_bytes() >= WRITE_FLUSH_THRESHOLD_BYTES {
                flush_with_timeout(&mut stream, WRITE_TIMEOUT).await?;
            }
        }
    }

    // 3. ServerDifficulty
    write_translated_buffered(
        &mut stream,
        &mut translator,
        &PlayClientbound::ServerDifficulty {
            difficulty: initial_world.difficulty(),
        },
    )
    .await?;

    // 4. SpawnPosition
    write_translated_buffered(
        &mut stream,
        &mut translator,
        &PlayClientbound::SpawnPosition {
            location: spawn_loc.block_pos(),
        },
    )
    .await?;

    // 5. PlayerAbilities
    write_translated_buffered(
        &mut stream,
        &mut translator,
        &PlayClientbound::PlayerAbilities(PlayerAbilities::from_gamemode(gamemode)),
    )
    .await?;

    // 6. HeldItemChange(0)
    write_translated_buffered(
        &mut stream,
        &mut translator,
        &PlayClientbound::HeldItemChange { slot: 0 },
    )
    .await?;

    // 7. TimeUpdate
    write_translated_buffered(
        &mut stream,
        &mut translator,
        &PlayClientbound::TimeUpdate {
            world_age: initial_world.world_age(),
            time_of_day: initial_world.time_of_day(),
        },
    )
    .await?;

    // 8. UpdateHealth
    write_translated_buffered(
        &mut stream,
        &mut translator,
        &PlayClientbound::UpdateHealth {
            health: player_state.health,
            food: player_state.food,
            food_saturation: player_state.food_saturation,
        },
    )
    .await?;

    // 9. WindowItems (45 slots)
    write_translated_buffered(
        &mut stream,
        &mut translator,
        &PlayClientbound::WindowItems {
            window_id: 0,
            slots: player_state.inventory.slots().to_vec(),
        },
    )
    .await?;

    // 10. Initial ChunkData batch within view distance
    // 1.20.3+ (>= 765) requires ChangeGameState(13 = Start waiting for level chunks) before chunks.
    if version.protocol >= 765 {
        write_translated_buffered(
            &mut stream,
            &mut translator,
            &PlayClientbound::ChangeGameState {
                reason: 13,
                value: 0.0,
            },
        )
        .await?;
    }
    let spawn_chunk = spawn_loc.chunk_pos();
    // 1.14+ (>= 477) requires SetCenterChunk before initial chunks.
    if version.protocol >= 477 {
        write_translated_buffered(
            &mut stream,
            &mut translator,
            &PlayClientbound::SetCenterChunk {
                chunk_x: spawn_chunk.x,
                chunk_z: spawn_chunk.z,
            },
        )
        .await?;
    }
    flush_with_timeout(&mut stream, WRITE_TIMEOUT).await?;

    let norm_threshold = if threshold < 0 { -1 } else { threshold };
    let initial_chunks = chunks_in_radius(spawn_chunk, view_distance as i32);
    let mut prepared_initial = Vec::with_capacity(initial_chunks.len());
    for cpos in initial_chunks {
        if let Some(frames) =
            server.get_or_encode_chunk_wire_frames(&initial_world, cpos, version, norm_threshold)
        {
            if !frames.is_empty() {
                prepared_initial.push((cpos, frames));
            }
        }
    }
    let initial_chunk_count = prepared_initial.len() as i32;
    if version.protocol >= 764 && initial_chunk_count > 0 {
        write_translated_buffered(
            &mut stream,
            &mut translator,
            &PlayClientbound::ChunkBatchStart,
        )
        .await?;
    }
    let mut chunks_since_flush = 0usize;
    for (cpos, frames) in prepared_initial {
        for frame in frames.iter() {
            stream.buffer_preframed(frame.as_ref());
        }
        player_state.loaded_chunks.insert(cpos);
        chunks_since_flush += 1;
        if chunks_since_flush >= 16 || stream.pending_write_bytes() >= WRITE_FLUSH_THRESHOLD_BYTES {
            flush_with_timeout(&mut stream, WRITE_TIMEOUT).await?;
            chunks_since_flush = 0;
        }
    }
    if version.protocol >= 764 && initial_chunk_count > 0 {
        write_translated_buffered(
            &mut stream,
            &mut translator,
            &PlayClientbound::ChunkBatchFinished {
                batch_size: initial_chunk_count,
            },
        )
        .await?;
    }
    flush_with_timeout(&mut stream, WRITE_TIMEOUT).await?;

    // 11..13: buffer TabList + PlayerPositionAndLook + Initial KeepAlive + Header/Footer and flush ONCE.
    // 11. PlayerListItem(AddPlayer) for self + all currently online players (preserving textures!)
    let existing_players = server.all_players();
    let seen_in_initial_tab: HashSet<Uuid> =
        existing_players.iter().map(|p| p.profile.uuid).collect();
    let self_entry = PlayerListAddEntry {
        profile: profile.clone(),
        gamemode,
        ping: 0,
        display_name: None,
    };
    let mut tab_entries = Vec::with_capacity(existing_players.len() + 1);
    tab_entries.push(self_entry.clone());
    for other in &existing_players {
        tab_entries.push(other.to_player_list_entry());
    }
    write_translated_buffered(
        &mut stream,
        &mut translator,
        &PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(tab_entries)),
    )
    .await?;

    // 12. PlayerPositionAndLook
    write_translated_buffered(
        &mut stream,
        &mut translator,
        &PlayClientbound::PlayerPositionAndLook {
            x: spawn_loc.x,
            y: spawn_loc.y,
            z: spawn_loc.z,
            yaw: spawn_loc.yaw,
            pitch: spawn_loc.pitch,
            flags: 0,
        },
    )
    .await?;

    // 12b. Initial KeepAlive challenge sent before PlayerListHeaderAndFooter so clients
    // echo it immediately upon completing login and sample true RTT within 1 round-trip.
    let initial_ka_id = server.next_keep_alive_id();
    let initial_ka_sent_at = Instant::now();
    write_translated_buffered(
        &mut stream,
        &mut translator,
        &PlayClientbound::KeepAlive {
            keep_alive_id: initial_ka_id,
        },
    )
    .await?;

    // 13. PlayerListHeaderAndFooter
    write_translated_buffered(
        &mut stream,
        &mut translator,
        &PlayClientbound::PlayerListHeaderAndFooter {
            header: ChatComponent::from_legacy_str(lang.tr(
                "§e§lRustMC §f全版本服务器",
                "§e§la05777MC §fMulti-Version Server",
            )),
            footer: ChatComponent::from_legacy_str(lang.tr(
                "§7支持 Minecraft 1.8.9 - 26.4+ • 祝你游戏愉快！",
                "§7Minecraft 1.8.9 - 26.4+ • Have Fun!",
            )),
        },
    )
    .await?;
    flush_with_timeout(&mut stream, WRITE_TIMEOUT).await?;

    // Atomically promote login reservation into live player maps & register anticheat state
    let (mut player_raw, mut outbound_rx) = ConnectedPlayer::new(
        entity_id,
        profile.clone(),
        version.protocol,
        version.name().to_string(),
        initial_world_name.clone(),
        player_state,
    );
    player_raw.compression_threshold = norm_threshold;
    player_raw.language = lang;
    let player_arc = Arc::new(player_raw);
    {
        let mut sent_tab = player_arc.sent_tab_players.lock();
        sent_tab.insert(profile.uuid);
        for &u in &seen_in_initial_tab {
            sent_tab.insert(u);
        }
    }
    player_arc
        .pending_keep_alives
        .write()
        .push_back((initial_ka_id, initial_ka_sent_at));
    // Register anticheat state BEFORE promoting into `server.players` so concurrent ticks or
    // plugin callbacks observing the player can never race with initial anticheat registration.
    server.anticheat.on_player_join(
        profile.uuid,
        &profile.name,
        &initial_world_name,
        spawn_loc,
        gamemode,
    );
    server
        .anticheat
        .set_player_protocol(profile.uuid, version.protocol);
    server.anticheat.on_initial_spawn_teleport(
        profile.uuid,
        &initial_world_name,
        spawn_loc,
        version.protocol >= 107,
    );
    sync_player_anticheat_perms(&server, profile.uuid);

    if let Err(reason) = login_reservation.promote(Arc::clone(&player_arc), &profile.name) {
        server.anticheat.on_player_quit(profile.uuid);
        let _ = write_translated_with_timeout(
            &mut stream,
            &mut translator,
            &PlayClientbound::Disconnect {
                reason: ChatComponent::from_legacy_str(&reason),
            },
            KICK_WRITE_TIMEOUT,
        )
        .await;
        return Ok(());
    }
    let mut session_guard = PlayerSessionGuard::new(Arc::clone(&server), Arc::clone(&player_arc));

    // 14. Exchange PlayerListItem (global, deduplicated via `sent_tab_players`) and
    //     chunk-scoped SpawnPlayer + world entities (same world, loaded chunks only!)
    let current_others = server.all_players();
    let mut current_other_ids = HashSet::with_capacity(current_others.len());
    for other in &current_others {
        if other.profile.uuid == profile.uuid {
            continue;
        }
        current_other_ids.insert(other.profile.uuid);
        server.ensure_tab_player_sent(&player_arc, other);
        server.ensure_tab_player_sent(other, &player_arc);
    }
    // Reverse diff: remove any player seen in the initial tablist snapshot who disconnected before promote().
    let gone_tab_uuids: Vec<Uuid> = seen_in_initial_tab
        .iter()
        .copied()
        .filter(|u| *u != profile.uuid && !current_other_ids.contains(u))
        .collect();
    if !gone_tab_uuids.is_empty() {
        {
            let mut sent_tab = player_arc.sent_tab_players.lock();
            for u in &gone_tab_uuids {
                sent_tab.remove(u);
            }
        }
        player_arc.send(PlayClientbound::PlayerListItem(
            PlayerListAction::RemovePlayer(gone_tab_uuids),
        ));
    }

    // Spawn same-world players & world entities within `player_arc`'s loaded chunks,
    // and spawn `player_arc` to existing same-world viewers whose loaded chunks contain `spawn_chunk`.
    server.sync_viewer_tracking(&player_arc);
    server.send_world_passenger_links_to(&player_arc, &initial_world_name);
    server.sync_player_visibility_for_target(&player_arc);

    // 15. Fire PlayerJoinEvent & broadcast join message
    let mut join_ev = PlayerJoinEvent {
        uuid: profile.uuid,
        username: profile.name.clone(),
        join_message: Some(ChatComponent::from_legacy_str(&if lang.is_en() {
            format!("§e{} joined the game", profile.name)
        } else {
            format!("§e{} 加入了服务器", profile.name)
        })),
    };
    server.events.fire(&mut join_ev);
    if let Some(msg) = join_ev.join_message {
        server.broadcast(msg);
    }

    // Drain any packets queued synchronously during PlayerJoinEvent (e.g. LobbyPlugin spawn
    // teleport) before reading the first inbound Play packet so translator.pending_teleports
    // already tracks them and initial ConfirmTeleportation(1) cannot clear a queued teleport.
    let mut pending_teleport_dest: Option<(f64, f64, f64, Instant)> =
        Some((spawn_loc.x, spawn_loc.y, spawn_loc.z, Instant::now()));
    let mut initial_disconnect = false;
    if player_arc.disconnect_flag.load(Ordering::Acquire) || *shutdown_rx.borrow() {
        let fallback = if *shutdown_rx.borrow() {
            shutdown_disconnect_msg(lang)
        } else {
            generic_disconnect_msg(lang)
        };
        send_play_disconnect_immediate(&mut stream, &mut translator, &player_arc, fallback).await;
        initial_disconnect = true;
    } else {
        while let Ok(pkt) = outbound_rx.try_recv() {
            if player_arc.disconnect_flag.load(Ordering::Acquire) || *shutdown_rx.borrow() {
                let fallback = if *shutdown_rx.borrow() {
                    shutdown_disconnect_msg(lang)
                } else {
                    generic_disconnect_msg(lang)
                };
                send_play_disconnect_immediate(&mut stream, &mut translator, &player_arc, fallback)
                    .await;
                initial_disconnect = true;
                break;
            }
            let is_disconnect = is_disconnect_outbound(&pkt);
            match buffer_play_cancellable(
                &mut stream,
                &mut translator,
                &pkt,
                &player_arc,
                &mut pending_teleport_dest,
                &mut shutdown_rx,
            )
            .await
            {
                PlayWriteStatus::Ok => {}
                PlayWriteStatus::CancelledForDisconnect => {
                    let fallback = if *shutdown_rx.borrow() {
                        shutdown_disconnect_msg(lang)
                    } else {
                        generic_disconnect_msg(lang)
                    };
                    send_play_disconnect_immediate(
                        &mut stream,
                        &mut translator,
                        &player_arc,
                        fallback,
                    )
                    .await;
                    initial_disconnect = true;
                    break;
                }
                PlayWriteStatus::IoError => {
                    initial_disconnect = true;
                    break;
                }
            }
            if is_disconnect {
                let _ = flush_with_timeout(&mut stream, KICK_WRITE_TIMEOUT).await;
                initial_disconnect = true;
                break;
            }
        }
        if !initial_disconnect {
            match flush_play_cancellable(&mut stream, &player_arc, &mut shutdown_rx).await {
                PlayWriteStatus::Ok => {}
                PlayWriteStatus::CancelledForDisconnect => {
                    let fallback = if *shutdown_rx.borrow() {
                        shutdown_disconnect_msg(lang)
                    } else {
                        generic_disconnect_msg(lang)
                    };
                    send_play_disconnect_immediate(
                        &mut stream,
                        &mut translator,
                        &player_arc,
                        fallback,
                    )
                    .await;
                    initial_disconnect = true;
                }
                PlayWriteStatus::IoError => {
                    initial_disconnect = true;
                }
            }
        }
    }

    // === Play Packet Loop ===
    let mut deferred_flush_deadline: Option<tokio::time::Instant> = None;
    loop {
        if initial_disconnect {
            break;
        }
        if player_arc.disconnect_flag.load(Ordering::Acquire) || *shutdown_rx.borrow() {
            let fallback = if *shutdown_rx.borrow() {
                shutdown_disconnect_msg(lang)
            } else {
                generic_disconnect_msg(lang)
            };
            send_play_disconnect_immediate(&mut stream, &mut translator, &player_arc, fallback).await;
            break;
        }

        tokio::select! {
            biased;
            _ = player_arc.disconnect_notify.notified() => {
                send_play_disconnect_immediate(
                    &mut stream,
                    &mut translator,
                    &player_arc,
                    generic_disconnect_msg(lang),
                )
                .await;
                break;
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    send_play_disconnect_immediate(
                        &mut stream,
                        &mut translator,
                        &player_arc,
                        shutdown_disconnect_msg(lang),
                    )
                    .await;
                    break;
                }
            }
            _ = async {
                if let Some(deadline) = deferred_flush_deadline {
                    tokio::time::sleep_until(deadline).await;
                }
            }, if deferred_flush_deadline.is_some() => {
                deferred_flush_deadline = None;
                match flush_play_cancellable(&mut stream, &player_arc, &mut shutdown_rx).await {
                    PlayWriteStatus::Ok => {}
                    PlayWriteStatus::CancelledForDisconnect => {
                        let fallback = if *shutdown_rx.borrow() {
                            shutdown_disconnect_msg(lang)
                        } else {
                            generic_disconnect_msg(lang)
                        };
                        send_play_disconnect_immediate(
                            &mut stream,
                            &mut translator,
                            &player_arc,
                            fallback,
                        )
                        .await;
                        break;
                    }
                    PlayWriteStatus::IoError => break,
                }
            }
            maybe_pkt = outbound_rx.recv() => {
                match maybe_pkt {
                    Some(pkt) => {
                        let mut saw_disconnect_pkt = is_disconnect_outbound(&pkt);
                        let mut should_break = saw_disconnect_pkt;
                        let mut batch_only_low_priority =
                            matches!(pkt, OutboundPacket::PreFramedLowPriority(_));
                        match buffer_play_cancellable(
                            &mut stream,
                            &mut translator,
                            &pkt,
                            &player_arc,
                            &mut pending_teleport_dest,
                            &mut shutdown_rx,
                        ).await {
                            PlayWriteStatus::Ok => {}
                            PlayWriteStatus::CancelledForDisconnect => {
                                let fallback = if *shutdown_rx.borrow() {
                                    shutdown_disconnect_msg(lang)
                                } else {
                                    generic_disconnect_msg(lang)
                                };
                                send_play_disconnect_immediate(
                                    &mut stream,
                                    &mut translator,
                                    &player_arc,
                                    fallback,
                                )
                                .await;
                                break;
                            }
                            PlayWriteStatus::IoError => break,
                        }
                        if saw_disconnect_pkt {
                            let _ = flush_with_timeout(&mut stream, KICK_WRITE_TIMEOUT).await;
                            break;
                        }
                        let mut drained = 1usize;
                        let mut disconnect_already_sent = false;
                        while drained < MAX_OUTBOUND_DRAIN_BURST {
                            let Ok(next_pkt) = outbound_rx.try_recv() else {
                                break;
                            };
                            drained += 1;
                            if player_arc.disconnect_flag.load(Ordering::Acquire) || *shutdown_rx.borrow() {
                                let fallback = if *shutdown_rx.borrow() {
                                    shutdown_disconnect_msg(lang)
                                } else {
                                    generic_disconnect_msg(lang)
                                };
                                send_play_disconnect_immediate(
                                    &mut stream,
                                    &mut translator,
                                    &player_arc,
                                    fallback,
                                )
                                .await;
                                disconnect_already_sent = true;
                                should_break = true;
                                break;
                            }
                            if !matches!(next_pkt, OutboundPacket::PreFramedLowPriority(_)) {
                                batch_only_low_priority = false;
                            }
                            if is_disconnect_outbound(&next_pkt) {
                                saw_disconnect_pkt = true;
                                should_break = true;
                            }
                            match buffer_play_cancellable(
                                &mut stream,
                                &mut translator,
                                &next_pkt,
                                &player_arc,
                                &mut pending_teleport_dest,
                                &mut shutdown_rx,
                            ).await {
                                PlayWriteStatus::Ok => {}
                                PlayWriteStatus::CancelledForDisconnect => {
                                    let fallback = if *shutdown_rx.borrow() {
                                        shutdown_disconnect_msg(lang)
                                    } else {
                                        generic_disconnect_msg(lang)
                                    };
                                    send_play_disconnect_immediate(
                                        &mut stream,
                                        &mut translator,
                                        &player_arc,
                                        fallback,
                                    )
                                    .await;
                                    disconnect_already_sent = true;
                                    should_break = true;
                                    break;
                                }
                                PlayWriteStatus::IoError => {
                                    disconnect_already_sent = true;
                                    should_break = true;
                                    break;
                                }
                            }
                            if saw_disconnect_pkt {
                                break;
                            }
                        }
                        if saw_disconnect_pkt {
                            let _ = flush_with_timeout(&mut stream, KICK_WRITE_TIMEOUT).await;
                            break;
                        }
                        if !disconnect_already_sent && stream.has_pending_writes() {
                            if batch_only_low_priority
                                && stream.pending_write_bytes() < LOW_PRIORITY_FLUSH_THRESHOLD_BYTES
                            {
                                deferred_flush_deadline.get_or_insert_with(|| {
                                    tokio::time::Instant::now() + LOW_PRIORITY_FLUSH_DELAY
                                });
                            } else {
                                deferred_flush_deadline = None;
                                match flush_play_cancellable(&mut stream, &player_arc, &mut shutdown_rx).await {
                                    PlayWriteStatus::Ok => {}
                                    PlayWriteStatus::CancelledForDisconnect => {
                                        let fallback = if *shutdown_rx.borrow() {
                                            shutdown_disconnect_msg(lang)
                                        } else {
                                            generic_disconnect_msg(lang)
                                        };
                                        send_play_disconnect_immediate(
                                            &mut stream,
                                            &mut translator,
                                            &player_arc,
                                            fallback,
                                        )
                                        .await;
                                        break;
                                    }
                                    PlayWriteStatus::IoError => break,
                                }
                            }
                        } else if !stream.has_pending_writes() {
                            deferred_flush_deadline = None;
                        }
                        if should_break {
                            break;
                        }
                    }
                    None => break,
                }
            }
            read_res = stream.read_raw_packet() => {
                match read_res {
                    Ok((packet_id, payload)) => {
                        match translator.decode_play_serverbound(packet_id, &payload) {
                            Ok(maybe_packet) => {
                                if translator.take_saw_right_click() {
                                    server.anticheat.record_right_click(player_arc.profile.uuid);
                                }
                                if let Some((yaw, pitch)) = translator.take_use_item_look() {
                                    if yaw.is_finite()
                                        && pitch.is_finite()
                                        && pitch.abs() <= 90.001
                                        && yaw.abs() <= 10_000_000.0
                                    {
                                        {
                                            let mut st = player_arc.state.write();
                                            st.location.yaw = yaw;
                                            st.location.pitch = pitch;
                                        }
                                        server.anticheat.update_player_look(
                                            player_arc.profile.uuid,
                                            yaw,
                                            pitch,
                                        );
                                    }
                                }
                                if let Some(packet) = maybe_packet {
                                    let is_move_pkt = matches!(
                                        packet,
                                        rustmc_protocol::PlayServerbound::Player { .. }
                                            | rustmc_protocol::PlayServerbound::PlayerPosition { .. }
                                            | rustmc_protocol::PlayServerbound::PlayerLook { .. }
                                            | rustmc_protocol::PlayServerbound::PlayerPositionAndLook { .. }
                                    );
                                    let outbound_tp_queued = player_arc
                                        .pending_outbound_teleports
                                        .load(Ordering::Acquire)
                                        > 0;
                                    // Rule A (all protocol versions including 1.8.9): if a server
                                    // `PlayerPositionAndLook` is STILL queued in `outbound_tx` and
                                    // has not even been written to TCP yet, any inbound movement
                                    // packet is strictly pre-teleport and must be ignored so it
                                    // cannot overwrite destination coordinates or unload chunks.
                                    let mut is_stale_pre_teleport_move =
                                        is_move_pkt && outbound_tp_queued;

                                    if !is_stale_pre_teleport_move && is_move_pkt {
                                        if version.protocol >= 107 {
                                            // Vanilla 1.9+ `ServerGamePacketListenerImpl.handleMovePlayer`
                                            // ignores in-flight movement packets until the client confirms
                                            // pending server teleports via `ConfirmTeleportation`. When
                                            // anticheat is enabled (checked against `runtime_config` so
                                            // `/ac reload` toggles live connections immediately), bound by
                                            // `anticheat.has_pending_teleport`; when disabled, bound by a
                                            // 1s window since the last `PlayerPositionAndLook` so withholding
                                            // confirmation cannot freeze the player indefinitely while still
                                            // filtering short `<= 8`-block stale moves.
                                            if translator.pending_teleport_count() > 0 {
                                                let ac_enabled =
                                                    server.runtime_config.read().anticheat.enabled;
                                                if ac_enabled {
                                                    if server
                                                        .anticheat
                                                        .has_pending_teleport(player_arc.profile.uuid)
                                                    {
                                                        is_stale_pre_teleport_move = true;
                                                    }
                                                } else if let Some((_, _, _, sent_at)) =
                                                    pending_teleport_dest
                                                {
                                                    if sent_at.elapsed() < Duration::from_secs(1) {
                                                        is_stale_pre_teleport_move = true;
                                                    } else {
                                                        pending_teleport_dest = None;
                                                    }
                                                }
                                            }
                                        } else if let Some((tx, ty, tz, sent_at)) =
                                            pending_teleport_dest
                                        {
                                            // Vanilla 1.8.9 has no `ConfirmTeleportation`: drop
                                            // stale in-flight pre-teleport position packets far
                                            // (> 8 blocks) from the teleport destination for up to
                                            // 1s until the client confirms near `(tx, ty, tz)`.
                                            if sent_at.elapsed() >= Duration::from_secs(1) {
                                                pending_teleport_dest = None;
                                            } else if let rustmc_protocol::PlayServerbound::PlayerPosition {
                                                x,
                                                feet_y,
                                                z,
                                                ..
                                            }
                                            | rustmc_protocol::PlayServerbound::PlayerPositionAndLook {
                                                x,
                                                feet_y,
                                                z,
                                                ..
                                            } = packet
                                            {
                                                let dist_sq = (x - tx).powi(2)
                                                    + (feet_y - ty).powi(2)
                                                    + (z - tz).powi(2);
                                                if dist_sq <= 64.0 {
                                                    pending_teleport_dest = None;
                                                } else {
                                                    is_stale_pre_teleport_move = true;
                                                }
                                            }
                                        }
                                    }

                                    if !is_stale_pre_teleport_move {
                                        play::handler::handle_play_packet(
                                            &server,
                                            &player_arc,
                                            packet,
                                        );
                                    }
                                }
                                if let Some(seq) = translator.take_action_sequence() {
                                    player_arc.send(PlayClientbound::BlockChangedAck {
                                        sequence: seq,
                                    });
                                }
                                while let Some(pong_payload) =
                                    translator.take_pending_pong_payload()
                                {
                                    player_arc.send(PlayClientbound::PongResponse {
                                        payload: pong_payload,
                                    });
                                }
                                while let Some((tp_id, expected_dest, maybe_client_loc)) =
                                    translator.take_confirmed_teleport()
                                {
                                    // Validate 26.3+ trailing confirmed coordinates against `expected_dest`
                                    // (all 5 fields finite, pitch in bounds, and within 0.5 blocks) so
                                    // spoofed client coordinates cannot hijack anticheat position.
                                    let confirmed_loc = maybe_client_loc.filter(|loc| {
                                        loc.x.is_finite()
                                            && loc.y.is_finite()
                                            && loc.z.is_finite()
                                            && loc.yaw.is_finite()
                                            && loc.pitch.is_finite()
                                            && loc.pitch.abs() <= 90.001
                                            && loc.yaw.abs() <= 10_000_000.0
                                            && (loc.x - expected_dest.x).abs() < 0.5
                                            && (loc.y - expected_dest.y).abs() < 0.5
                                            && (loc.z - expected_dest.z).abs() < 0.5
                                    });
                                    if translator.pending_teleport_count() == 0
                                        && player_arc
                                            .pending_outbound_teleports
                                            .load(Ordering::Acquire)
                                            == 0
                                    {
                                        pending_teleport_dest = None;
                                        if let Some(loc) = confirmed_loc {
                                            player_arc.state.write().location = loc;
                                        }
                                        server.anticheat.on_teleport_confirm_with_loc(
                                            player_arc.profile.uuid,
                                            tp_id,
                                            confirmed_loc,
                                        );
                                    }
                                }
                            }
                            Err(err) => {
                                tracing::warn!(
                                    player = %player_arc.profile.name,
                                    version = %version,
                                    packet_id,
                                    error = %err,
                                    "malformed Play packet"
                                );
                                break;
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!(
                            player = %player_arc.profile.name,
                            error = %err,
                            "Play stream closed"
                        );
                        break;
                    }
                }
            }
        }
    }

    // === Clean Disconnect Cleanup (also guaranteed on panic/early return via Drop) ===
    session_guard.cleanup();

    Ok(())
}

/// Builds a non-empty Protocol 47 [`EntityMetadata`] snapshot for a player entity.
pub fn build_player_metadata(state: &PlayerState, invisible: bool) -> EntityMetadata {
    build_player_metadata_full(state, invisible, false, 0, 0.0)
}

/// Builds a full Protocol 47 [`EntityMetadata`] snapshot for a player entity, including
/// `EATING_DRINKING_BLOCKING` (`0x10`), blended potion swirl color (index `7`),
/// and absorption hearts (index `17`).
pub fn build_player_metadata_full(
    state: &PlayerState,
    invisible: bool,
    using_item: bool,
    potion_color: i32,
    absorption: f32,
) -> EntityMetadata {
    let mut flags = 0u8;
    if state.sneaking {
        flags |= entity_flags::CROUCHED;
    }
    if state.sprinting {
        flags |= entity_flags::SPRINTING;
    }
    if using_item {
        flags |= entity_flags::EATING_DRINKING_BLOCKING;
    }
    if invisible {
        flags |= entity_flags::INVISIBLE;
    }
    EntityMetadata::new()
        .with_entity_flags(flags)
        .with_health(state.health)
        .with(7, MetadataValue::Int(potion_color))
        .with_skin_parts(state.skin_parts)
        .with(17, MetadataValue::Float(absorption.max(0.0)))
}

pub(crate) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiversion_handshake_policy_accepts_and_rejects() {
        let enabled = MultiVersionConfig::default();
        assert_eq!(
            resolve_login_protocol(&enabled, 47).unwrap(),
            ProtocolVersion::V1_8_9
        );
        assert_eq!(
            resolve_login_protocol(&enabled, 340).unwrap(),
            ProtocolVersion::V1_12_2
        );
        assert_eq!(
            resolve_login_protocol(&enabled, 754).unwrap(),
            ProtocolVersion::V1_16_4
        );
        assert_eq!(
            resolve_login_protocol(&enabled, 765).unwrap(),
            ProtocolVersion::V1_20_4
        );
        assert_eq!(
            resolve_login_protocol(&enabled, 778).unwrap(),
            ProtocolVersion::V26_4
        );
        // Future protocol > 778 allowed when allow_future_protocols=true
        assert!(resolve_login_protocol(&enabled, 810).is_ok());
        // Pre-1.8.9 rejected
        let err_old = resolve_login_protocol(&enabled, 5).unwrap_err();
        assert!(err_old.contains("不支持的客户端版本"));

        let strict_future_off = MultiVersionConfig {
            enabled: true,
            min_protocol: 47,
            max_protocol: 769,
            allow_future_protocols: false,
            legacy_pvp_1_8: true,
        };
        assert!(resolve_login_protocol(&strict_future_off, 769).is_ok());
        assert!(resolve_login_protocol(&strict_future_off, 778).is_err());
        assert!(resolve_login_protocol(&strict_future_off, 900).is_err());

        let disabled = MultiVersionConfig {
            enabled: false,
            ..MultiVersionConfig::default()
        };
        assert!(resolve_login_protocol(&disabled, 47).is_ok());
        let err_mv_off = resolve_login_protocol(&disabled, 765).unwrap_err();
        assert!(err_mv_off.contains("不支持的客户端版本"));
    }

    #[tokio::test]
    async fn status_fallback_enforces_secure_chat_and_transfer_handshake() {
        use crate::server::ServerBuilder;
        use rustmc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.plugins.enabled = false;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();

        // 1. Status ping with -1 falls back to max_protocol (778 / "26.4"), not 47 / "1.8.9"
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: -1,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Status,
                })
                .await
                .unwrap();
            stream.write_packet(&StatusServerbound::Request).await.unwrap();
            let StatusClientbound::Response { json_response } =
                stream.read_packet::<StatusClientbound>().await.unwrap()
            else {
                panic!("expected StatusClientbound::Response");
            };
            let parsed = StatusResponse::from_json(&json_response).unwrap();
            assert_eq!(parsed.version.protocol, ProtocolVersion::LATEST_KNOWN_PROTOCOL);
            assert_eq!(parsed.version.name, "26.4");
            assert_eq!(parsed.enforces_secure_chat, None);
        }

        // 2. Status ping on 1.21.5 (770) sets enforces_secure_chat = Some(false)
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 770,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Status,
                })
                .await
                .unwrap();
            stream.write_packet(&StatusServerbound::Request).await.unwrap();
            let StatusClientbound::Response { json_response } =
                stream.read_packet::<StatusClientbound>().await.unwrap()
            else {
                panic!("expected StatusClientbound::Response");
            };
            let parsed = StatusResponse::from_json(&json_response).unwrap();
            assert_eq!(parsed.version.protocol, 770);
            assert_eq!(parsed.enforces_secure_chat, Some(false));
        }

        // 3. NextState::Transfer rejected for protocol < 766 with LoginDisconnect
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 765,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Transfer,
                })
                .await
                .unwrap();
            let (id, payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(id, 0x00, "expected LoginDisconnect for pre-1.20.5 Transfer");
            let mut r = PacketReader::new(&payload);
            let reason_json = r.read_string().unwrap();
            assert!(reason_json.contains("1.20.5"));
        }

        // 4. NextState::Transfer accepted for 1.21.4 (769) + Two-Stage KnownPacks Config + Play init packets
        {
            let ver = ProtocolVersion::V1_21_4;
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: ver.protocol,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Transfer,
                })
                .await
                .unwrap();

            // LoginStart (name + uuid)
            let mut w = rustmc_protocol::PacketWriter::new();
            w.write_string("TransferUser");
            w.write_uuid(&Uuid::new_v4());
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            // Expect optional SetCompression then LoginSuccess
            loop {
                let (id, payload) = stream.read_raw_packet().await.unwrap();
                if id == 0x03 {
                    let mut r = PacketReader::new(&payload);
                    let threshold = r.read_varint().unwrap();
                    stream.set_compression(threshold);
                } else {
                    assert_eq!(id, 0x02, "expected LoginSuccess, got 0x{id:02X}");
                    break;
                }
            }

            // LoginAcknowledged -> enter Configuration
            stream
                .write_raw_packet(LoginAcknowledged::packet_id(), &[])
                .await
                .unwrap();

            // Stage 1: expect minecraft:brand + ClientboundKnownPacks BEFORE any RegistryData
            let mut saw_brand = false;
            let offered_packs = loop {
                let (cid, cpayload) = stream.read_raw_packet().await.unwrap();
                match ConfigClientbound::decode(cid, &cpayload, ver).unwrap() {
                    ConfigClientbound::CustomPayload { channel, .. }
                        if channel == "minecraft:brand" =>
                    {
                        saw_brand = true;
                    }
                    ConfigClientbound::ClientboundKnownPacks { packs } => {
                        break packs;
                    }
                    other => panic!("unexpected Stage-1 config packet before KnownPacks: {other:?}"),
                }
            };
            assert!(saw_brand);
            assert!(!offered_packs.is_empty());

            // Send empty ServerboundKnownPacks (rejecting core pack -> server must send inline NBT!)
            let (kp_id, kp_payload) =
                ConfigServerbound::ServerboundKnownPacks { packs: Vec::new() }.encode(ver);
            stream.write_raw_packet(kp_id, &kp_payload).await.unwrap();

            // Stage 2: expect inline RegistryData + UpdateTags + FinishConfiguration
            let mut saw_inline_registry = false;
            let mut saw_tags = false;
            loop {
                let (cid, cpayload) = stream.read_raw_packet().await.unwrap();
                match ConfigClientbound::decode(cid, &cpayload, ver).unwrap() {
                    ConfigClientbound::RegistryData(
                        rustmc_protocol::multiversion::RegistryDataPayload::PerRegistry {
                            entries,
                            ..
                        },
                    ) => {
                        assert!(
                            entries.iter().all(|e| e.data.is_some()),
                            "rejected KnownPacks must receive inline NBT for all registry entries"
                        );
                        saw_inline_registry = true;
                    }
                    ConfigClientbound::UpdateTags { .. } => {
                        saw_tags = true;
                    }
                    ConfigClientbound::FinishConfiguration => break,
                    _ => {}
                }
            }
            assert!(saw_inline_registry);
            assert!(saw_tags);

            let (ack_id, ack_payload) =
                ConfigServerbound::AcknowledgeFinishConfiguration.encode(ver);
            stream.write_raw_packet(ack_id, &ack_payload).await.unwrap();

            // Play phase: verify JoinGame, ChangeGameState(13), SetCenterChunk, ChunkBatchStart/Finished, NO redundant MC|Brand
            let ids = ver.clientbound_ids();
            let mut saw_join = false;
            let mut saw_wait_chunks = false;
            let mut saw_center = false;
            let mut saw_batch_start = false;
            let mut saw_batch_finish = false;
            let mut saw_play_brand = false;
            for _ in 0..80 {
                let (pid, ppayload) = stream.read_raw_packet().await.unwrap();
                if pid == ids.join_game {
                    saw_join = true;
                } else if pid == ids.plugin_message {
                    let mut r = PacketReader::new(&ppayload);
                    let ch = r.read_string().unwrap();
                    if ch == "minecraft:brand" || ch == MC_BRAND_CHANNEL {
                        saw_play_brand = true;
                    }
                } else if pid == ids.change_game_state {
                    let mut r = PacketReader::new(&ppayload);
                    if r.read_u8().unwrap() == 13 {
                        saw_wait_chunks = true;
                    }
                } else if pid == ids.set_center_chunk {
                    saw_center = true;
                } else if pid == ids.chunk_batch_start {
                    saw_batch_start = true;
                } else if pid == ids.chunk_batch_finished {
                    saw_batch_finish = true;
                } else if pid == ids.player_list_header_footer {
                    break;
                }
            }
            assert!(saw_join);
            assert!(!saw_play_brand, "1.20.2+ must omit redundant Play minecraft:brand");
            assert!(saw_wait_chunks, "1.20.3+ must send ChangeGameState(13) before chunks");
            assert!(saw_center, "1.14+ must send SetCenterChunk before chunks");
            assert!(saw_batch_start, "1.20.2+ must send ChunkBatchStart");
            assert!(saw_batch_finish, "1.20.2+ must send ChunkBatchFinished");

            // Play PingRequest -> PongResponse
            let sb_ids = ver.serverbound_ids();
            let mut pw = rustmc_protocol::PacketWriter::new();
            pw.write_i64(0x1234_5678_9ABC_DEF0_i64);
            stream
                .write_raw_packet(sb_ids.ping_request, pw.as_slice())
                .await
                .unwrap();
            let mut got_pong = false;
            for _ in 0..20 {
                let (pid, ppayload) =
                    tokio::time::timeout(Duration::from_secs(2), stream.read_raw_packet())
                        .await
                        .unwrap()
                        .unwrap();
                if pid == ids.pong_response {
                    let mut r = PacketReader::new(&ppayload);
                    assert_eq!(r.read_i64().unwrap(), 0x1234_5678_9ABC_DEF0_i64);
                    got_pong = true;
                    break;
                }
            }
            assert!(got_pong, "server must reply PongResponse to Play PingRequest");

            // Offhand UseItem (hand=1 -> decode returns Ok(None)) must STILL emit BlockChangedAck(77)!
            let mut uw = rustmc_protocol::PacketWriter::new();
            uw.write_varint(1); // offhand
            uw.write_varint(77); // sequence
            uw.write_f32(0.0);
            uw.write_f32(0.0);
            stream
                .write_raw_packet(sb_ids.use_item, uw.as_slice())
                .await
                .unwrap();
            let mut got_ack = false;
            for _ in 0..20 {
                let (pid, ppayload) =
                    tokio::time::timeout(Duration::from_secs(2), stream.read_raw_packet())
                        .await
                        .unwrap()
                        .unwrap();
                if pid == ids.block_changed_ack {
                    let mut r = PacketReader::new(&ppayload);
                    assert_eq!(r.read_varint().unwrap(), 77);
                    got_ack = true;
                    break;
                }
            }
            assert!(
                got_ack,
                "offhand UseItem (Ok(None)) must still flush BlockChangedAck(77)"
            );
        }

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn online_mode_1_19_signed_salt_and_bad_token_disconnect() {
        use crate::auth::SessionVerifier;
        use crate::server::ServerBuilder;
        use rsa::pkcs8::{DecodePublicKey, EncodePublicKey};
        use rsa::{Pkcs1v15Encrypt, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
        use rustmc_types::ServerConfig;

        struct AcceptAllVerifier;
        #[async_trait::async_trait]
        impl SessionVerifier for AcceptAllVerifier {
            fn verify_profile_public_key(
                &self,
                _protocol_version: i32,
                _client_uuid: Option<uuid::Uuid>,
                _pk: &rustmc_protocol::ProfilePublicKey,
            ) -> bool {
                true
            }

            async fn verify_session(
                &self,
                username: &str,
                _server_hash: &str,
                _client_ip: Option<std::net::IpAddr>,
            ) -> anyhow::Result<GameProfile> {
                Ok(GameProfile::offline(username))
            }
        }

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = true;
        cfg.plugins.enabled = false;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .with_auth_provider(Arc::new(AcceptAllVerifier))
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();

        // 1. 1.19 (759) client using ProfilePublicKey + SignedSalt succeeds!
        {
            let mut rng = rand::rngs::OsRng;
            let client_priv = RsaPrivateKey::new(&mut rng, 1024).unwrap();
            let client_pub_der = RsaPublicKey::from(&client_priv)
                .to_public_key_der()
                .unwrap()
                .into_vec();

            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 759,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();

            // 1.19 LoginStart with non-expired ProfilePublicKey
            let future_ts_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64
                + 3_600_000;
            let mut w = rustmc_protocol::PacketWriter::new();
            w.write_string("SaltUser");
            w.write_bool(true); // has_sig
            w.write_i64(future_ts_ms);
            w.write_byte_array(&client_pub_der);
            w.write_byte_array(&[0u8; 4]);
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            // Receive EncryptionRequest
            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let _server_id = r.read_string().unwrap();
            let server_pub_der = r.read_byte_array().unwrap();
            let verify_token = r.read_byte_array().unwrap();

            let server_pub = RsaPublicKey::from_public_key_der(&server_pub_der).unwrap();
            let shared_secret = [0x5Au8; 16];
            let enc_secret = server_pub
                .encrypt(&mut rng, Pkcs1v15Encrypt, &shared_secret)
                .unwrap();

            let salt: i64 = 0x1122_3344_5566_7788;
            let mut signed_msg = Vec::with_capacity(verify_token.len() + 8);
            signed_msg.extend_from_slice(&verify_token);
            signed_msg.extend_from_slice(&salt.to_be_bytes());
            let sha256_prefix: &[u8] = &[
                0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04,
                0x02, 0x01, 0x05, 0x00, 0x04, 0x20,
            ];
            let digest = crate::auth::sha256(&signed_msg);
            let sig = client_priv
                .sign(
                    Pkcs1v15Sign {
                        hash_len: Some(32),
                        prefix: sha256_prefix.to_vec().into_boxed_slice(),
                    },
                    &digest,
                )
                .unwrap();

            let mut resp = rustmc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_bool(false); // has_token = false -> SignedSalt
            resp.write_i64(salt);
            resp.write_byte_array(&sig);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            stream.enable_encryption(&shared_secret);

            // Expect optional SetCompression then LoginSuccess (0x02)
            loop {
                let (id, payload) = stream.read_raw_packet().await.unwrap();
                if id == 0x03 {
                    let mut pr = PacketReader::new(&payload);
                    stream.set_compression(pr.read_varint().unwrap());
                } else {
                    assert_eq!(id, 0x02, "1.19 SignedSalt handshake should reach LoginSuccess");
                    break;
                }
            }
        }

        // 2. 1.21.4 (769) with online verifier receives should_authenticate == true
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 769,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();
            let mut w = rustmc_protocol::PacketWriter::new();
            w.write_string("AuthFlagUser");
            w.write_uuid(&Uuid::new_v4());
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let _server_id = r.read_string().unwrap();
            let _pub_key = r.read_byte_array().unwrap();
            let _verify_token = r.read_byte_array().unwrap();
            assert!(
                r.read_bool().unwrap(),
                "custom SessionVerifier must set should_authenticate=true"
            );
        }

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn online_mode_encryption_error_sends_login_disconnect() {
        use crate::auth::OfflineSessionVerifier;
        use crate::server::ServerBuilder;
        use rustmc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = true;
        cfg.plugins.enabled = false;
        let running = ServerBuilder::new(cfg)
            .with_auth_provider(Arc::new(OfflineSessionVerifier))
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();

        let tcp = TcpStream::connect(addr).await.unwrap();
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: 769,
                server_address: "127.0.0.1".to_string(),
                server_port: addr.port(),
                next_state: NextState::Login,
            })
            .await
            .unwrap();

        let mut w = rustmc_protocol::PacketWriter::new();
        w.write_string("BadTokenUser");
        w.write_uuid(&Uuid::new_v4());
        stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

        // Expect EncryptionRequest (0x01) with should_authenticate == false (OfflineSessionVerifier)
        let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
        assert_eq!(req_id, 0x01);
        let mut r = PacketReader::new(&req_payload);
        let _server_id = r.read_string().unwrap();
        let _pub_key = r.read_byte_array().unwrap();
        let _verify_token = r.read_byte_array().unwrap();
        let should_auth = r.read_bool().unwrap();
        assert!(!should_auth, "OfflineSessionVerifier should set should_authenticate=false");

        // Send garbage EncryptionResponse -> server must send LoginDisconnect (0x00) cleanly
        let mut bad = rustmc_protocol::PacketWriter::new();
        bad.write_byte_array(&[0x01, 0x02, 0x03]);
        bad.write_byte_array(&[0x04, 0x05, 0x06]);
        stream.write_raw_packet(0x01, bad.as_slice()).await.unwrap();

        let (disc_id, disc_payload) = stream.read_raw_packet().await.unwrap();
        assert_eq!(disc_id, 0x00, "encryption failure must send LoginDisconnect");
        let mut dr = PacketReader::new(&disc_payload);
        let reason = dr.read_string().unwrap();
        assert!(!reason.is_empty());

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn online_mode_without_provider_fails_closed_with_login_disconnect() {
        use crate::server::ServerBuilder;
        use rsa::pkcs8::DecodePublicKey;
        use rsa::{Pkcs1v15Encrypt, RsaPublicKey};
        use rustmc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = true;
        cfg.plugins.enabled = false;
        // Deliberately NO `.with_auth_provider(...)`: must install fail-closed UnconfiguredOnlineSessionVerifier!
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();

        let tcp = TcpStream::connect(addr).await.unwrap();
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: 769,
                server_address: "127.0.0.1".to_string(),
                server_port: addr.port(),
                next_state: NextState::Login,
            })
            .await
            .unwrap();

        let mut w = rustmc_protocol::PacketWriter::new();
        w.write_string("FailClosedUser");
        w.write_uuid(&Uuid::new_v4());
        stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

        // Server MUST advertise should_authenticate == true
        let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
        assert_eq!(req_id, 0x01);
        let mut r = PacketReader::new(&req_payload);
        let _server_id = r.read_string().unwrap();
        let pub_der = r.read_byte_array().unwrap();
        let verify_token = r.read_byte_array().unwrap();
        assert!(
            r.read_bool().unwrap(),
            "unconfigured online_mode=true must set should_authenticate=true"
        );

        // Even with a valid RSA-encrypted shared secret + verify token, session verification must fail closed!
        let server_pub = RsaPublicKey::from_public_key_der(&pub_der).unwrap();
        let shared_secret = [0x5Au8; 16];
        let enc_secret = server_pub
            .encrypt(&mut rand::rngs::OsRng, Pkcs1v15Encrypt, &shared_secret)
            .unwrap();
        let enc_token = server_pub
            .encrypt(&mut rand::rngs::OsRng, Pkcs1v15Encrypt, &verify_token)
            .unwrap();

        let mut resp = rustmc_protocol::PacketWriter::new();
        resp.write_byte_array(&enc_secret);
        resp.write_byte_array(&enc_token);
        stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
        stream.enable_encryption(&shared_secret);

        let (disc_id, disc_payload) =
            tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(
            disc_id, 0x00,
            "online_mode=true without auth provider must send LoginDisconnect, not LoginSuccess"
        );
        let mut dr = PacketReader::new(&disc_payload);
        assert!(!dr.read_string().unwrap().is_empty());

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn online_mode_1_19_rejects_expired_and_oversized_profile_public_key() {
        use crate::auth::SessionVerifier;
        use crate::server::ServerBuilder;
        use rustmc_types::ServerConfig;

        struct AcceptVerifier;
        #[async_trait::async_trait]
        impl SessionVerifier for AcceptVerifier {
            async fn verify_session(
                &self,
                username: &str,
                _server_hash: &str,
                _client_ip: Option<std::net::IpAddr>,
            ) -> anyhow::Result<GameProfile> {
                Ok(GameProfile::offline(username))
            }
        }

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = true;
        cfg.plugins.enabled = false;
        let running = ServerBuilder::new(cfg)
            .with_auth_provider(Arc::new(AcceptVerifier))
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();

        // Case 1: Expired timestamp (1_000 ms epoch) on 1.19.1 (protocol 760)
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 760,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();

            let mut w = rustmc_protocol::PacketWriter::new();
            w.write_string("ExpiredKeyUser");
            w.write_bool(true); // has_sig_data
            w.write_i64(1_000); // expired timestamp in 1970
            w.write_byte_array(&[0x30; 64]);
            w.write_byte_array(&[0x01; 64]);
            w.write_bool(false);
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (disc_id, _) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(disc_id, 0x00, "expired 1.19 ProfilePublicKey must be rejected");
        }

        // Case 2: Oversized DER public key (> 600 bytes) with future timestamp on 1.19.1
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 760,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();

            let future_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64
                + 3_600_000;
            let mut w = rustmc_protocol::PacketWriter::new();
            w.write_string("HugeKeyUser");
            w.write_bool(true);
            w.write_i64(future_ms);
            w.write_byte_array(&[0x30; 601]); // > MAX_PROFILE_RSA_KEY_DER_LEN (600)
            w.write_byte_array(&[0x01; 64]);
            w.write_bool(false);
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (disc_id, _) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(disc_id, 0x00, "oversized 1.19 ProfilePublicKey DER must be rejected");
        }

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn config_phase_rejects_stage1_ack_finish_and_bad_keep_alive_and_post_ban_promote() {
        use crate::server::ServerBuilder;
        use rustmc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.plugins.enabled = false;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();
        let ver = ProtocolVersion::V1_21_4;

        // Helper to reach Stage-1 Configuration right after receiving ClientboundKnownPacks
        async fn enter_stage1_config(
            addr: std::net::SocketAddr,
            name: &str,
            ver: ProtocolVersion,
        ) -> MinecraftStream<TcpStream> {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: ver.protocol,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();
            let mut w = rustmc_protocol::PacketWriter::new();
            w.write_string(name);
            w.write_uuid(&Uuid::new_v4());
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();
            loop {
                let (id, payload) = stream.read_raw_packet().await.unwrap();
                if id == 0x03 {
                    let mut r = PacketReader::new(&payload);
                    stream.set_compression(r.read_varint().unwrap());
                } else {
                    assert_eq!(id, 0x02);
                    break;
                }
            }
            stream
                .write_raw_packet(LoginAcknowledged::packet_id(), &[])
                .await
                .unwrap();
            loop {
                let (cid, cpayload) = stream.read_raw_packet().await.unwrap();
                if matches!(
                    ConfigClientbound::decode(cid, &cpayload, ver).unwrap(),
                    ConfigClientbound::ClientboundKnownPacks { .. }
                ) {
                    break;
                }
            }
            stream
        }

        // Case 1: Premature AcknowledgeFinishConfiguration during Stage 1 must disconnect
        {
            let mut stream = enter_stage1_config(addr, "EarlyAckUser", ver).await;
            let (ack_id, ack_payload) =
                ConfigServerbound::AcknowledgeFinishConfiguration.encode(ver);
            stream
                .write_raw_packet(ack_id, &ack_payload)
                .await
                .unwrap();
            let (cid, cpayload) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert!(
                matches!(
                    ConfigClientbound::decode(cid, &cpayload, ver).unwrap(),
                    ConfigClientbound::Disconnect { .. }
                ),
                "premature Stage-1 AcknowledgeFinishConfiguration must disconnect"
            );
        }

        // Case 2: Mismatched KeepAlive ID during Configuration must disconnect
        {
            let mut stream = enter_stage1_config(addr, "BadKaCfgUser", ver).await;
            let (ka_id, ka_payload) = ConfigServerbound::KeepAlive { id: 0x1337_CAFE }.encode(ver);
            stream.write_raw_packet(ka_id, &ka_payload).await.unwrap();
            let (cid, cpayload) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert!(
                matches!(
                    ConfigClientbound::decode(cid, &cpayload, ver).unwrap(),
                    ConfigClientbound::Disconnect { .. }
                ),
                "unmatched Configuration KeepAlive must disconnect"
            );
        }

        // Case 3: Post-ban LoginReservation::promote() rejects a player banned during Configuration
        {
            let inner = running.server_inner_for_test();
            let profile = GameProfile::offline("BannedInConfig");
            let reservation = LoginReservation::acquire(
                &inner,
                profile.uuid,
                profile.name.to_ascii_lowercase(),
            )
            .expect("initial acquire should succeed");
            inner
                .banned_uuids
                .insert(profile.uuid, "banned during config".to_string());
            let eid = rustmc_types::EntityId(999);
            let state = PlayerState::new(
                eid,
                profile.clone(),
                rustmc_types::Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
                rustmc_types::GameMode::Survival,
                "127.0.0.1:25565".parse().unwrap(),
            );
            let (player_raw, _rx) = ConnectedPlayer::new(
                eid,
                profile.clone(),
                47,
                "1.8.9".to_string(),
                inner.default_world_name.clone(),
                state,
            );
            let player = Arc::new(player_raw);
            let res = reservation.promote(player, &profile.name);
            assert!(
                res.is_err(),
                "promote() must reject a player banned after LoginReservation::acquire"
            );
            assert!(!inner.players.contains_key(&profile.uuid));
            assert!(!inner.players_by_name.contains_key("bannedinconfig"));
        }

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn mojang_session_verifier_end_to_end_encrypted_login_and_204_reject() {
        use crate::auth::{mojang_server_hash, MojangSessionVerifier};
        use crate::server::ServerBuilder;
        use rsa::pkcs8::DecodePublicKey;
        use rsa::{Pkcs1v15Encrypt, RsaPublicKey};
        use rustmc_types::ServerConfig;
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let mock_http = TcpListener::bind("127.0.0.1:0").unwrap();
        let mock_addr = mock_http.local_addr().unwrap();
        let expected_hash: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let expected_hash_bg = Arc::clone(&expected_hash);

        let http_thread = std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut s, _)) = mock_http.accept() else {
                    break;
                };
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
                let expected = expected_hash_bg.lock().unwrap().clone().unwrap_or_default();
                let (status, body) = if path.contains("username=PremiumAlex")
                    && !expected.is_empty()
                    && path.contains(&format!("serverId={expected}"))
                {
                    (
                        "200 OK",
                        r#"{"id":"ec561538f3fd461daff5086b22154bce","name":"PremiumAlex","properties":[{"name":"textures","value":"c2tpbg==","signature":"c2ln"}]}"#,
                    )
                } else {
                    ("204 No Content", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            }
        });

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = true;
        cfg.network.compression_threshold = -1;
        cfg.plugins.enabled = false;
        let verifier = MojangSessionVerifier::with_endpoint(
            format!("http://{mock_addr}/session/minecraft/hasJoined"),
            false,
        );
        let running = ServerBuilder::new(cfg)
            .with_auth_provider(Arc::new(verifier))
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();

        // 1. Authenticated online-mode client (1.21.4 / protocol 769) succeeds and receives Mojang UUID + textures
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 769,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();

            let mut w = rustmc_protocol::PacketWriter::new();
            w.write_string("PremiumAlex");
            w.write_uuid(&Uuid::new_v4());
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let server_id = r.read_string().unwrap();
            let pub_der = r.read_byte_array().unwrap();
            let verify_token = r.read_byte_array().unwrap();
            assert!(r.read_bool().unwrap());

            let shared_secret = [0x3Cu8; 16];
            let hash = mojang_server_hash(&server_id, &shared_secret, &pub_der);
            *expected_hash.lock().unwrap() = Some(hash);

            let server_pub = RsaPublicKey::from_public_key_der(&pub_der).unwrap();
            let enc_secret = server_pub
                .encrypt(&mut rand::rngs::OsRng, Pkcs1v15Encrypt, &shared_secret)
                .unwrap();
            let enc_token = server_pub
                .encrypt(&mut rand::rngs::OsRng, Pkcs1v15Encrypt, &verify_token)
                .unwrap();

            let mut resp = rustmc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_byte_array(&enc_token);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            stream.enable_encryption(&shared_secret);

            let (succ_id, succ_payload) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(succ_id, 0x02, "authenticated player must receive LoginSuccess");
            let mut sr = PacketReader::new(&succ_payload);
            let returned_uuid = sr.read_uuid().unwrap();
            let returned_name = sr.read_string().unwrap();
            let prop_count = sr.read_varint().unwrap();
            assert_eq!(
                returned_uuid,
                Uuid::parse_str("ec561538-f3fd-461d-aff5-086b22154bce").unwrap()
            );
            assert_eq!(returned_name, "PremiumAlex");
            assert_eq!(prop_count, 1);
            assert_eq!(sr.read_string().unwrap(), "textures");
            assert_eq!(sr.read_string().unwrap(), "c2tpbg==");
            assert!(sr.read_bool().unwrap());
            assert_eq!(sr.read_string().unwrap(), "c2ln");
        }

        // 2. Unauthenticated client (HTTP 204 from mock Mojang) gets LoginDisconnect
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 769,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();

            let mut w = rustmc_protocol::PacketWriter::new();
            w.write_string("CrackedBob");
            w.write_uuid(&Uuid::new_v4());
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let _server_id = r.read_string().unwrap();
            let pub_der = r.read_byte_array().unwrap();
            let verify_token = r.read_byte_array().unwrap();
            let _should_auth = r.read_bool().unwrap();

            let shared_secret = [0x7Du8; 16];
            let server_pub = RsaPublicKey::from_public_key_der(&pub_der).unwrap();
            let enc_secret = server_pub
                .encrypt(&mut rand::rngs::OsRng, Pkcs1v15Encrypt, &shared_secret)
                .unwrap();
            let enc_token = server_pub
                .encrypt(&mut rand::rngs::OsRng, Pkcs1v15Encrypt, &verify_token)
                .unwrap();

            let mut resp = rustmc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_byte_array(&enc_token);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            stream.enable_encryption(&shared_secret);

            let (disc_id, disc_payload) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(disc_id, 0x00, "unauthenticated player must receive LoginDisconnect");
            let mut dr = PacketReader::new(&disc_payload);
            let reason = dr.read_string().unwrap();
            assert!(
                reason.contains("正版会话验证失败"),
                "disconnect reason should explain online auth failure, got: {reason}"
            );
        }

        http_thread.join().unwrap();
        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn mojang_session_verifier_26_4_x25519_encrypted_compressed_login_and_security_guards() {
        use crate::auth::MojangSessionVerifier;
        use crate::server::ServerBuilder;
        use rustmc_protocol::{
            ConfigClientbound, ConfigServerbound, LoginAcknowledged, SessionCommonInfo,
            SessionKeys, SessionSide, X25519KeyPair, CLIENTBOUND_APPLY_OPTIONS_PACKET_ID,
            LOGIN_OPTION_COMPRESSION, LOGIN_OPTION_ENCRYPTION,
            SERVERBOUND_OPTIONS_APPLIED_PACKET_ID,
        };
        use rustmc_types::ServerConfig;
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        // 1. Verify fail-closed when `online_mode = true` has NO SessionVerifier configured!
        {
            let mut cfg = ServerConfig::default();
            cfg.network.bind_address = "127.0.0.1:0".to_string();
            cfg.network.online_mode = true;
            cfg.network.compression_threshold = 256;
            cfg.plugins.enabled = false;
            let running = ServerBuilder::new(cfg)
                .without_disk_persistence()
                .without_dynamic_plugins()
                .build()
                .unwrap()
                .start()
                .unwrap();
            let addr = running.local_addr();

            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 778,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();
            let mut w = rustmc_protocol::PacketWriter::new();
            w.write_string("FailClosed264");
            w.write_uuid(&Uuid::new_v4());
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let salt = r.read_i64().unwrap();
            let server_id = r.read_string().unwrap();
            let server_spki = r.read_byte_array().unwrap();
            let should_auth = r.read_bool().unwrap();
            assert!(should_auth, "UnconfiguredSessionVerifier must request authentication");

            let cli_kp = X25519KeyPair::from_private_bytes([0x11u8; 32]);
            let keys = SessionKeys::derive(
                SessionSide::Client,
                &cli_kp,
                "FailClosed264",
                &server_spki,
                &server_id,
                SessionCommonInfo {
                    protocol_version: 778,
                    salt,
                    authentication_requested: should_auth,
                },
            )
            .unwrap();
            let sig = keys.compute_integrity_digest();
            let mut resp = rustmc_protocol::PacketWriter::new();
            resp.write_byte_array(cli_kp.public_key_spki());
            resp.write_bytes(&sig);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();

            let (disc_id, _disc_payload) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(
                disc_id, 0x00,
                "online_mode without SessionVerifier must fail closed with LoginDisconnect on 26.4"
            );

            running.shutdown();
            running.wait_stopped().await;
        }

        // 2. Full online-mode 26.4 server with mock HTTP `hasJoined`, `prevent_proxy_connections = true`,
        //    and `compression_threshold = 256`.
        let mock_http = TcpListener::bind("127.0.0.1:0").unwrap();
        let mock_addr = mock_http.local_addr().unwrap();
        let expected_auth: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let expected_auth_bg = Arc::clone(&expected_auth);

        let http_thread = std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut s, _)) = mock_http.accept() else {
                    break;
                };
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
                let expected = expected_auth_bg.lock().unwrap().clone().unwrap_or_default();
                let (status, body) = if path.contains("username=Premium264")
                    && !expected.is_empty()
                    && path.contains(&format!("serverId={expected}"))
                    && path.contains("ip=127.0.0.1")
                {
                    (
                        "200 OK",
                        r#"{"id":"ec561538f3fd461daff5086b22154bce","name":"Premium264","properties":[{"name":"textures","value":"c2tpbjI2NA==","signature":"c2lnMjY0"}]}"#,
                    )
                } else {
                    ("204 No Content", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            }
        });

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = true;
        cfg.network.compression_threshold = 256;
        cfg.plugins.enabled = false;
        let verifier = MojangSessionVerifier::with_endpoint(
            format!("http://{mock_addr}/session/minecraft/hasJoined"),
            true, // prevent_proxy_connections = true!
        );
        let running = ServerBuilder::new(cfg)
            .with_auth_provider(Arc::new(verifier))
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();

        // 2a. Valid authenticated 26.4 client completes Encryption + Compression + Config + JoinGame!
        {
            let ver = ProtocolVersion::V26_4;
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 778,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();
            let mut w = rustmc_protocol::PacketWriter::new();
            w.write_string("Premium264");
            w.write_uuid(&Uuid::new_v4());
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            // ClientboundKeyPacket (0x01)
            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let salt = r.read_i64().unwrap();
            let server_id = r.read_string().unwrap();
            let server_spki = r.read_byte_array().unwrap();
            let should_auth = r.read_bool().unwrap();
            assert_eq!(server_id, "server");
            assert!(should_auth);
            assert!(r.is_empty());

            let cli_kp = X25519KeyPair::from_private_bytes([0x5Au8; 32]);
            let keys = SessionKeys::derive(
                SessionSide::Client,
                &cli_kp,
                "Premium264",
                &server_spki,
                &server_id,
                SessionCommonInfo {
                    protocol_version: 778,
                    salt,
                    authentication_requested: should_auth,
                },
            )
            .unwrap();
            let sig = keys.compute_integrity_digest();
            let ivs = keys.derive_iv_pair();
            let auth_digest = keys.compute_keys_authentication_digest();
            assert_eq!(auth_digest.len(), 40);
            *expected_auth.lock().unwrap() = Some(auth_digest);

            // ServerboundKeyPacket (0x01)
            let mut resp = rustmc_protocol::PacketWriter::new();
            resp.write_byte_array(cli_kp.public_key_spki());
            resp.write_bytes(&sig);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();

            // ClientboundApplyOptionsPacket (0x06) with FLAG_ENCRYPTION (0x01), unencrypted
            let (apply_id, apply_payload) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(apply_id, CLIENTBOUND_APPLY_OPTIONS_PACKET_ID);
            assert_eq!(apply_payload, vec![LOGIN_OPTION_ENCRYPTION]);

            // Mirror real client `applyConnectionOptions`: inbound decrypt -> send OptionsApplied -> outbound encrypt
            stream.enable_inbound_encryption(
                &keys.inbound_stream_key(SessionSide::Client),
                &ivs.inbound_iv(SessionSide::Client),
            );
            stream
                .write_raw_packet(SERVERBOUND_OPTIONS_APPLIED_PACKET_ID, &[])
                .await
                .unwrap();
            stream.enable_outbound_encryption(
                &keys.outbound_stream_key(SessionSide::Client),
                &ivs.outbound_iv(SessionSide::Client),
            );

            // Encrypted, uncompressed SetupCompression (0x03) + LoginFinished (0x02, options = 0x02)
            let (comp_id, comp_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(comp_id, 0x03);
            let threshold = PacketReader::new(&comp_payload).read_varint().unwrap();
            assert_eq!(threshold, 256);

            let (succ_id, succ_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(succ_id, 0x02);
            let mut sr = PacketReader::new(&succ_payload);
            assert_eq!(
                sr.read_uuid().unwrap(),
                Uuid::parse_str("ec561538-f3fd-461d-aff5-086b22154bce").unwrap()
            );
            assert_eq!(sr.read_string().unwrap(), "Premium264");
            assert_eq!(sr.read_varint().unwrap(), 1);
            assert_eq!(sr.read_string().unwrap(), "textures");
            assert_eq!(sr.read_string().unwrap(), "c2tpbjI2NA==");
            assert!(sr.read_bool().unwrap());
            assert_eq!(sr.read_string().unwrap(), "c2lnMjY0");
            let _session_id = sr.read_uuid().unwrap();
            assert_eq!(sr.read_u8().unwrap(), LOGIN_OPTION_COMPRESSION);
            assert!(sr.is_empty());

            // Send LoginAcknowledged (encrypted, uncompressed!), THEN enable compression
            stream
                .write_raw_packet(LoginAcknowledged::packet_id(), &[])
                .await
                .unwrap();
            stream.set_compression(threshold);

            // Complete Configuration phase over encrypted + compressed stream!
            loop {
                let (cid, cpayload) =
                    tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                        .await
                        .unwrap()
                        .unwrap();
                match ConfigClientbound::decode(cid, &cpayload, ver).unwrap() {
                    ConfigClientbound::ClientboundKnownPacks { packs } => {
                        let (rid, rp) = ConfigServerbound::ServerboundKnownPacks { packs }.encode(ver);
                        stream.write_raw_packet(rid, &rp).await.unwrap();
                    }
                    ConfigClientbound::FinishConfiguration => {
                        let (rid, rp) = ConfigServerbound::AcknowledgeFinishConfiguration.encode(ver);
                        stream.write_raw_packet(rid, &rp).await.unwrap();
                        break;
                    }
                    _ => {}
                }
            }

            // Receive encrypted + compressed Play JoinGame (0x33)!
            let (play_id, _play_payload) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(play_id, ver.clientbound_ids().join_game);
        }

        // 2b. Tampered 32-byte signature is rejected BEFORE Mojang HTTP call
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 778,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();
            let mut w = rustmc_protocol::PacketWriter::new();
            w.write_string("Tamper264");
            w.write_uuid(&Uuid::new_v4());
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let salt = r.read_i64().unwrap();
            let server_id = r.read_string().unwrap();
            let server_spki = r.read_byte_array().unwrap();
            let should_auth = r.read_bool().unwrap();

            let cli_kp = X25519KeyPair::from_private_bytes([0x6Bu8; 32]);
            let keys = SessionKeys::derive(
                SessionSide::Client,
                &cli_kp,
                "Tamper264",
                &server_spki,
                &server_id,
                SessionCommonInfo {
                    protocol_version: 778,
                    salt,
                    authentication_requested: should_auth,
                },
            )
            .unwrap();
            let mut bad_sig = keys.compute_integrity_digest();
            bad_sig[31] ^= 0xFF;
            let mut resp = rustmc_protocol::PacketWriter::new();
            resp.write_byte_array(cli_kp.public_key_spki());
            resp.write_bytes(&bad_sig);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();

            let (disc_id, _disc_payload) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(disc_id, 0x00, "tampered integrity signature must send LoginDisconnect");
        }

        // 2c. Unauthenticated client (HTTP 204 from mock Mojang) receives unencrypted LoginDisconnect
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 778,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();
            let mut w = rustmc_protocol::PacketWriter::new();
            w.write_string("Cracked264");
            w.write_uuid(&Uuid::new_v4());
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let salt = r.read_i64().unwrap();
            let server_id = r.read_string().unwrap();
            let server_spki = r.read_byte_array().unwrap();
            let should_auth = r.read_bool().unwrap();

            let cli_kp = X25519KeyPair::from_private_bytes([0x7Cu8; 32]);
            let keys = SessionKeys::derive(
                SessionSide::Client,
                &cli_kp,
                "Cracked264",
                &server_spki,
                &server_id,
                SessionCommonInfo {
                    protocol_version: 778,
                    salt,
                    authentication_requested: should_auth,
                },
            )
            .unwrap();
            let sig = keys.compute_integrity_digest();
            let mut resp = rustmc_protocol::PacketWriter::new();
            resp.write_byte_array(cli_kp.public_key_spki());
            resp.write_bytes(&sig);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();

            let (disc_id, disc_payload) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(disc_id, 0x00, "HTTP 204 rejection must send unencrypted LoginDisconnect");
            let reason = PacketReader::new(&disc_payload).read_string().unwrap();
            assert!(reason.contains("正版会话验证失败"), "unexpected reason: {reason}");
        }

        http_thread.join().unwrap();
        running.shutdown();
        running.wait_stopped().await;
    }
}
