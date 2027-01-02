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
use a05777mc_plugin::{
    PlayerJoinEvent, PlayerPreLoginEvent, PlayerQuitEvent, ServerHandle, ServerPingEvent,
};
use a05777mc_protocol::multiversion::{
    build_post_known_packs_config_preframed, build_pre_known_packs_config_packets,
    client_accepted_minecraft_core_pack, encode_play_update_tags_cached, ConfigClientbound,
    ConfigServerbound, EncryptionVerifyChallenge, LoginAcknowledged, ProtocolVersion,
    VersionTranslator, NO_PACKET_ID,
};
use a05777mc_protocol::{
    decode_mc_brand, encode_mc_brand, entity_flags, EntityMetadata, HandshakingServerbound,
    MetadataValue, MinecraftStream, NextState, PacketReader, PlayClientbound, PlayerListAction,
    PlayerListAddEntry, PlayerSample, PlayersInfo, StatusClientbound, StatusResponse,
    StatusServerbound, VersionInfo, MC_BRAND_CHANNEL,
};
use a05777mc_types::{
    format_uuid_hyphenated, ChatComponent, ChunkPos, EntityId, GameMode, GameProfile, Location,
    MultiVersionConfig, PlayerAbilities, ServerLanguage, Slot, MC_VERSION_1_8_9,
    PROTOCOL_VERSION_1_8_9,
};
use a05777mc_world::{PlayerState, World};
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

#[cfg(test)]
type BeforePromoteHook = Arc<dyn Fn(&ServerInner, Uuid) + Send + Sync>;

#[cfg(test)]
static TEST_BEFORE_PROMOTE_HOOK: parking_lot::Mutex<Option<BeforePromoteHook>> =
    parking_lot::Mutex::new(None);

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

/// Per-connection token bucket limiting inbound Play-phase packets per second (PPS).
///
/// Configured via `network.max_play_packets_per_sec` (default `300`, burst `600`; `0` disables).
struct PlayPpsLimiter {
    rate: f64,
    burst: f64,
    tokens: f64,
    last_refill: Instant,
}

impl PlayPpsLimiter {
    fn new(max_pps: u32) -> Option<Self> {
        if max_pps == 0 {
            return None;
        }
        let rate = f64::from(max_pps);
        let burst = (rate * 2.0).max(rate);
        Some(Self {
            rate,
            burst,
            tokens: burst,
            last_refill: Instant::now(),
        })
    }

    #[inline]
    fn allow(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last_refill).as_secs_f64();
        if elapsed > 0.0 {
            self.tokens = (self.tokens + elapsed * self.rate).min(self.burst);
            self.last_refill = now;
        }
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LoginAcquireError {
    Disconnecting,
    Rejected(String),
}

/// RAII barrier held for the duration of [`PlayerSessionGuard::cleanup`] after unregistering
/// a disconnecting player from `server.players`. Prevents any fast-reconnecting client with
/// the same UUID or username from passing [`LoginReservation::acquire`] until `PlayerQuitEvent`
/// and quit cleanup complete (even on panic unwind).
pub(crate) struct QuittingGuard {
    server: Arc<ServerInner>,
    uuid: Uuid,
    name_lower: String,
}

impl QuittingGuard {
    /// Registers `(uuid, name_lower)` in the quitting sets while the caller holds `server.login_lock`.
    pub(crate) fn enter_locked(server: Arc<ServerInner>, uuid: Uuid, name_lower: String) -> Self {
        server.quitting_uuids.lock().insert(uuid);
        server.quitting_names.lock().insert(name_lower.clone());
        Self {
            server,
            uuid,
            name_lower,
        }
    }
}

impl Drop for QuittingGuard {
    fn drop(&mut self) {
        let _guard = self.server.login_lock.lock();
        self.server.quitting_uuids.lock().remove(&self.uuid);
        self.server.quitting_names.lock().remove(&self.name_lower);
    }
}

pub(crate) struct LoginReservation {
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
    pub(crate) fn acquire(
        server: &Arc<ServerInner>,
        uuid: Uuid,
        name_lower: String,
    ) -> Result<Self, LoginAcquireError> {
        let lang = server.config.language;
        let _guard = server.login_lock.lock();
        if server.is_shutting_down() {
            return Err(LoginAcquireError::Rejected(
                shutdown_disconnect_msg(lang).to_string(),
            ));
        }
        if let Some(reason) = server.banned_uuids.get(&uuid) {
            return Err(LoginAcquireError::Rejected(reason.value().clone()));
        }
        if let Some(reason) = server.banned_names.get(&name_lower) {
            return Err(LoginAcquireError::Rejected(reason.value().clone()));
        }
        if server.quitting_uuids.lock().contains(&uuid)
            || server.quitting_names.lock().contains(&name_lower)
        {
            return Err(LoginAcquireError::Disconnecting);
        }
        if server.players.contains_key(&uuid)
            || server.players_by_name.contains_key(&name_lower)
            || server.pending_uuids.contains(&uuid)
            || server.pending_names.contains(&name_lower)
        {
            return Err(LoginAcquireError::Rejected(
                lang.tr(
                    "§c该玩家已在服务器中在线。",
                    "§cYou are already logged in on this server.",
                )
                .to_string(),
            ));
        }
        let max_players = server.config.network.max_players as usize;
        let current = server.online_player_count() + server.pending_uuids.len();
        if current >= max_players {
            return Err(LoginAcquireError::Rejected(if lang.is_en() {
                format!("§cThe server is full ({current} / {max_players})!")
            } else {
                format!("§c服务器人数已满（{current} / {max_players}）！")
            }));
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

        let name_lower = profile_name.to_ascii_lowercase();
        let quitting_guard = {
            let _login_guard = self.server.login_lock.lock();
            let was_removed = self
                .server
                .unregister_online_player(uuid, entity_id, &name_lower)
                .is_some();
            if was_removed {
                // Purge per-UUID anticheat and session sets while still holding `login_lock` so a
                // fast reconnect with the same UUID cannot reserve+join and have its fresh state
                // wiped by the dying old connection, and enter the quitting barrier so
                // `PlayerQuitEvent` strictly happens-before any reconnect's `PlayerJoinEvent`.
                self.server.anticheat.on_player_quit(uuid);
                self.server.alerts_muted.remove(&uuid);
                self.server.manual_exempt.remove(&uuid);
                self.server
                    .hidden_players
                    .retain(|&(viewer, target)| viewer != uuid && target != uuid);
                Some(QuittingGuard::enter_locked(
                    Arc::clone(&self.server),
                    uuid,
                    name_lower,
                ))
            } else {
                None
            }
        };
        if quitting_guard.is_some() {
            self.server.clear_player_chunk_stream(&self.player);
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
            self.server.return_player_crafting_grid(&self.player);
            self.server.set_player_open_container(&self.player, None);
            *self.player.gui_window_slots.lock() = None;
            self.server.detach_all_links(uuid);
            self.server.despawn_player_fishing_bobber(uuid);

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
        drop(quitting_guard);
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
                "§cUnsupported client version (protocol {protocol_version}). Supported versions: Minecraft 1.8.9 - 26.4.1+ (protocol {}..={}).",
                cfg.min_protocol, cfg.max_protocol
            )
        } else {
            format!(
                "§c不支持的客户端版本（协议号 {protocol_version}），服务器支持 Minecraft 1.8.9 - 26.4.1+（协议 {}..={}）。",
                cfg.min_protocol, cfg.max_protocol
            )
        }
    })
}

/// Handles a single accepted TCP client connection from Handshaking through Play disconnect.
pub(crate) async fn handle_connection(
    server: Arc<ServerInner>,
    tcp_stream: TcpStream,
    peer_addr: SocketAddr,
    unauth_guard: Option<crate::server::UnauthConnGuard>,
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
    let handshake_timeout =
        Duration::from_secs(server.config.network.handshake_timeout_secs.max(1)).min(timeout);

    let HandshakingServerbound::Handshake {
        protocol_version,
        server_address,
        server_port: _,
        next_state,
    } = tokio::select! {
        _ = shutdown_rx.changed() => {
            return Ok(());
        }
        res = tokio::time::timeout(handshake_timeout, stream.read_packet()) => {
            res??
        }
    };

    match next_state {
        NextState::Status => {
            let _unauth_guard = unauth_guard;
            handle_status(server, stream, peer_addr, protocol_version, handshake_timeout).await
        }
        NextState::Login => {
            handle_login_and_play(
                server,
                stream,
                peer_addr,
                protocol_version,
                server_address,
                timeout,
                handshake_timeout,
                unauth_guard,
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
                handshake_timeout,
                unauth_guard,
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
    ack_timeout: Duration,
    deferred_compression: Option<i32>,
) -> anyhow::Result<Option<ConfigPhaseResult>> {
    const MAX_CONFIG_PHASE_PACKETS: usize = 64;
    let lang = server.config.language;
    let mut shutdown_rx = server.shutdown_rx.clone();
    if *shutdown_rx.borrow() {
        send_login_disconnect(stream, translator, shutdown_disconnect_msg(lang)).await;
        return Ok(None);
    }

    let hard_deadline = tokio::time::Instant::now() + CONFIG_PHASE_MAX_DURATION;
    let ack_deadline = (tokio::time::Instant::now() + ack_timeout).min(hard_deadline);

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
    let mut config_packets: usize = 0;

    // Stage 1: buffer minecraft:brand + (on >= 766) ClientboundKnownPacks and flush ONCE.
    for (cfg_id, cfg_payload) in
        build_pre_known_packs_config_packets(version, "a05777MC 1.8.9-26.4.1")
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
                    config_packets += 1;
                    if config_packets > MAX_CONFIG_PHASE_PACKETS {
                        tracing::warn!(
                            version = %version,
                            config_packets,
                            limit = MAX_CONFIG_PHASE_PACKETS,
                            "disconnecting client for exceeding configuration phase packet limit"
                        );
                        send_config_disconnect(
                            stream,
                            version,
                            lang.tr(
                                "§c配置阶段数据包过多，已断开连接。",
                                "§cDisconnected: too many configuration packets.",
                            ),
                        )
                        .await;
                        return Err(anyhow::anyhow!("too many configuration phase packets"));
                    }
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
                config_packets += 1;
                if config_packets > MAX_CONFIG_PHASE_PACKETS {
                    tracing::warn!(
                        version = %version,
                        config_packets,
                        limit = MAX_CONFIG_PHASE_PACKETS,
                        "disconnecting client for exceeding configuration phase packet limit"
                    );
                    send_config_disconnect(
                        stream,
                        version,
                        lang.tr(
                            "§c配置阶段数据包过多，已断开连接。",
                            "§cDisconnected: too many configuration packets.",
                        ),
                    )
                    .await;
                    return Err(anyhow::anyhow!("too many configuration phase packets"));
                }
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
    handshake_timeout: Duration,
) -> anyhow::Result<()> {
    let mut shutdown_rx = server.shutdown_rx.clone();
    if *shutdown_rx.borrow() {
        return Ok(());
    }
    let status_deadline = tokio::time::Instant::now() + handshake_timeout.saturating_mul(2);
    let step_timeout = || -> Duration {
        status_deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .min(handshake_timeout)
    };

    let req_timeout = step_timeout();
    if req_timeout.is_zero() {
        anyhow::bail!("Status 请求超时");
    }
    let req: StatusServerbound = tokio::select! {
        _ = shutdown_rx.changed() => return Ok(()),
        res = tokio::time::timeout(req_timeout, stream.read_packet()) => res??,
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
    let resp_timeout = step_timeout();
    if resp_timeout.is_zero() {
        anyhow::bail!("Status 响应写入超时");
    }
    tokio::time::timeout(resp_timeout, stream.write_packet(&status_pkt))
        .await
        .map_err(|_| anyhow::anyhow!("Status 响应写入超时"))??;

    let ping_timeout = step_timeout();
    if ping_timeout.is_zero() {
        anyhow::bail!("Status Ping 读取超时");
    }
    let ping_res = tokio::select! {
        _ = shutdown_rx.changed() => return Ok(()),
        res = tokio::time::timeout(ping_timeout, stream.read_packet::<StatusServerbound>()) => res,
    };
    match ping_res {
        Ok(Ok(StatusServerbound::Ping { payload })) => {
            let pong_timeout = step_timeout();
            if pong_timeout.is_zero() {
                anyhow::bail!("Status Pong 写入超时");
            }
            tokio::time::timeout(
                pong_timeout,
                stream.write_packet(&StatusClientbound::Pong { payload }),
            )
            .await
            .map_err(|_| anyhow::anyhow!("Status Pong 写入超时"))??;
        }
        Err(_) => anyhow::bail!("Status Ping 读取超时"),
        Ok(Ok(_)) | Ok(Err(_)) => {}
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

fn buffer_translated_only(
    stream: &mut MinecraftStream<TcpStream>,
    translator: &mut VersionTranslator,
    pkt: &PlayClientbound,
) -> anyhow::Result<()> {
    let frames = translator.encode_play_clientbound(pkt)?;
    for (id, payload) in frames {
        stream.buffer_raw_packet(id, &payload)?;
    }
    Ok(())
}

struct PlayJoinPreChunkContext<'a> {
    version: ProtocolVersion,
    server: &'a ServerInner,
    initial_world: &'a World,
    entity_id: EntityId,
    gamemode: GameMode,
    spawn_loc: Location,
    spawn_chunk: ChunkPos,
    health: f32,
    food: i32,
    food_saturation: f32,
    inventory_slots: Vec<Slot>,
}

struct LegacyJoinPayload {
    prepared_chunks: Vec<(ChunkPos, Arc<[Arc<bytes::Bytes>]>)>,
    tab_entries: Vec<PlayerListAddEntry>,
    inventory_slots: Vec<Slot>,
}

/// Buffers Play Join Sequence packets 1..10b (`JoinGame` through `SetCenterChunk`) into
/// `stream.write_buf` purely in memory (zero `.await`, zero threshold flushes).
fn buffer_play_join_pre_chunks(
    stream: &mut MinecraftStream<TcpStream>,
    translator: &mut VersionTranslator,
    ctx: PlayJoinPreChunkContext<'_>,
) -> anyhow::Result<()> {
    // 1. JoinGame (VersionTranslator also emits generic.attack_speed=1024.0 for 1.9+ when legacy_pvp_1_8=true)
    buffer_translated_only(
        stream,
        translator,
        &PlayClientbound::JoinGame {
            entity_id: ctx.entity_id,
            gamemode: ctx.gamemode,
            hardcore: ctx.server.config.world.hardcore,
            dimension: ctx.initial_world.dimension(),
            difficulty: ctx.initial_world.difficulty(),
            max_players: ctx.server.config.network.max_players.min(u8::MAX as u32) as u8,
            level_type: ctx.initial_world.level_type().to_string(),
            reduced_debug_info: false,
        },
    )?;

    // 2. MC|Brand (omitted on 1.20.2+ since minecraft:brand is already sent in Configuration)
    if !ctx.version.uses_configuration_state() {
        buffer_translated_only(
            stream,
            translator,
            &PlayClientbound::PluginMessage {
                channel: MC_BRAND_CHANNEL.to_string(),
                data: encode_mc_brand("a05777MC 1.8.9"),
            },
        )?;
    }

    // 2b. Play-state UpdateTags (emitted ONLY for 1.13–1.20.1 / 393..=763 using static cache;
    // fixes water swimming/buoyancy & ladder climbing on real 1.13–1.20.1 clients, no-op otherwise)
    if (393..=763).contains(&ctx.version.protocol) {
        let tags_id = ctx.version.clientbound_ids_ref().update_tags;
        if tags_id != NO_PACKET_ID {
            let payload = encode_play_update_tags_cached(ctx.version);
            stream.buffer_raw_packet(tags_id, &payload)?;
        }
    }

    // 3. ServerDifficulty
    buffer_translated_only(
        stream,
        translator,
        &PlayClientbound::ServerDifficulty {
            difficulty: ctx.initial_world.difficulty(),
        },
    )?;

    // 4. SpawnPosition
    buffer_translated_only(
        stream,
        translator,
        &PlayClientbound::SpawnPosition {
            location: ctx.spawn_loc.block_pos(),
        },
    )?;

    // 5. PlayerAbilities
    buffer_translated_only(
        stream,
        translator,
        &PlayClientbound::PlayerAbilities(PlayerAbilities::from_gamemode(ctx.gamemode)),
    )?;

    // 6. HeldItemChange(0)
    buffer_translated_only(stream, translator, &PlayClientbound::HeldItemChange { slot: 0 })?;

    // 7. TimeUpdate
    buffer_translated_only(
        stream,
        translator,
        &PlayClientbound::TimeUpdate {
            world_age: ctx.initial_world.world_age(),
            time_of_day: ctx.initial_world.time_of_day(),
        },
    )?;

    // 8. UpdateHealth
    buffer_translated_only(
        stream,
        translator,
        &PlayClientbound::UpdateHealth {
            health: ctx.health,
            food: ctx.food,
            food_saturation: ctx.food_saturation,
        },
    )?;

    // 9. WindowItems (45 slots)
    buffer_translated_only(
        stream,
        translator,
        &PlayClientbound::WindowItems {
            window_id: 0,
            slots: ctx.inventory_slots,
        },
    )?;

    // 10. Pre-chunk state packets
    // 1.20.3+ (>= 765) requires ChangeGameState(13 = Start waiting for level chunks) before chunks.
    if ctx.version.protocol >= 765 {
        buffer_translated_only(
            stream,
            translator,
            &PlayClientbound::ChangeGameState {
                reason: 13,
                value: 0.0,
            },
        )?;
    }
    // 1.14+ (>= 477) requires SetCenterChunk before initial chunks.
    if ctx.version.protocol >= 477 {
        buffer_translated_only(
            stream,
            translator,
            &PlayClientbound::SetCenterChunk {
                chunk_x: ctx.spawn_chunk.x,
                chunk_z: ctx.spawn_chunk.z,
            },
        )?;
    }

    Ok(())
}

/// Buffers Play Join Sequence packets 11..13 (`PlayerListItem` through
/// `PlayerListHeaderAndFooter`) into `stream.write_buf` purely in memory (zero `.await`).
fn buffer_play_join_post_chunks(
    stream: &mut MinecraftStream<TcpStream>,
    translator: &mut VersionTranslator,
    lang: ServerLanguage,
    tab_entries: Vec<PlayerListAddEntry>,
    spawn_loc: Location,
    initial_ka_id: i32,
) -> anyhow::Result<()> {
    // 11. PlayerListItem(AddPlayer) for self + all currently online players (preserving textures!)
    buffer_translated_only(
        stream,
        translator,
        &PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(tab_entries)),
    )?;

    // 12. PlayerPositionAndLook
    buffer_translated_only(
        stream,
        translator,
        &PlayClientbound::PlayerPositionAndLook {
            x: spawn_loc.x,
            y: spawn_loc.y,
            z: spawn_loc.z,
            yaw: spawn_loc.yaw,
            pitch: spawn_loc.pitch,
            flags: 0,
        },
    )?;

    // 12b. Initial KeepAlive challenge sent before PlayerListHeaderAndFooter so clients
    // echo it immediately upon completing login and sample true RTT within 1 round-trip.
    buffer_translated_only(
        stream,
        translator,
        &PlayClientbound::KeepAlive {
            keep_alive_id: initial_ka_id,
        },
    )?;

    // 13. PlayerListHeaderAndFooter
    buffer_translated_only(
        stream,
        translator,
        &PlayClientbound::PlayerListHeaderAndFooter {
            header: ChatComponent::from_legacy_str(lang.tr(
                "§e§la05777MC §f全版本服务器",
                "§e§la05777MC §fMulti-Version Server",
            )),
            footer: ChatComponent::from_legacy_str(lang.tr(
                "§7支持 Minecraft 1.8.9 - 26.4.1+ • 祝你游戏愉快！",
                "§7Minecraft 1.8.9 - 26.4.1+ • Have Fun!",
            )),
        },
    )?;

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

#[inline]
fn is_teleport_outbound(pkt: &OutboundPacket) -> bool {
    matches!(pkt, OutboundPacket::Play(inner) if matches!(**inner, PlayClientbound::PlayerPositionAndLook { .. }))
}

/// Resolves the Grim-style anticheat [`a05777mc_anticheat::TxEvent`] to anchor via a trailing
/// `PlayClientbound::TransactionPing` (and performs immediate window/item-use state sync)
/// for an outbound `PlayClientbound` packet sent to `player`.
fn anticheat_tx_event_for_outbound(
    server: &ServerInner,
    player: &ConnectedPlayer,
    pkt: &PlayClientbound,
) -> Option<a05777mc_anticheat::TxEvent> {
    use a05777mc_anticheat::TxEvent;

    let uuid = player.profile.uuid;
    let player_eid = player.entity_id.0;

    match pkt {
        PlayClientbound::EntityVelocity {
            entity_id,
            velocity_x,
            velocity_y,
            velocity_z,
        } if entity_id.0 == player_eid => Some(TxEvent::Velocity {
            vx: f64::from(*velocity_x) / 8000.0,
            vy: f64::from(*velocity_y) / 8000.0,
            vz: f64::from(*velocity_z) / 8000.0,
            is_explosion: false,
            grace_ticks: 0,
        }),
        PlayClientbound::Explosion {
            player_vx,
            player_vy,
            player_vz,
            ..
        } if (*player_vx != 0.0 || *player_vy != 0.0 || *player_vz != 0.0)
            && player_vx.is_finite()
            && player_vy.is_finite()
            && player_vz.is_finite() =>
        {
            Some(TxEvent::Velocity {
                vx: f64::from(*player_vx),
                vy: f64::from(*player_vy),
                vz: f64::from(*player_vz),
                is_explosion: true,
                grace_ticks: 15,
            })
        }
        PlayClientbound::EntityEffect {
            entity_id,
            effect_id,
            amplifier,
            duration,
            ..
        } if entity_id.0 == player_eid => Some(TxEvent::PotionAdd {
            effect_id: *effect_id,
            amplifier: *amplifier,
            duration_ticks: *duration,
        }),
        PlayClientbound::RemoveEntityEffect {
            entity_id,
            effect_id,
        } if entity_id.0 == player_eid => Some(TxEvent::PotionRemove {
            effect_id: *effect_id,
        }),
        PlayClientbound::PlayerAbilities(abilities) => Some(TxEvent::Abilities {
            allow_flying: abilities.allow_flying,
            is_flying: abilities.flying,
        }),
        PlayClientbound::ChangeGameState { reason: 3, value } => {
            if value.is_finite() && (0.0..=255.0).contains(value) {
                GameMode::from_u8(*value as u8).map(TxEvent::Gamemode)
            } else {
                None
            }
        }
        PlayClientbound::OpenWindow { window_id, .. } => {
            server.anticheat.on_window_open(uuid, *window_id);
            let _ = server
                .anticheat
                .set_using_item(uuid, false, server.anticheat.elapsed_ms());
            None
        }
        PlayClientbound::CloseWindow { .. } => {
            server.anticheat.on_window_close(uuid);
            None
        }
        PlayClientbound::HeldItemChange { slot } => Some(TxEvent::HeldSlot(i16::from(*slot))),
        PlayClientbound::Respawn { .. } => {
            server.anticheat.on_server_held_slot_change(uuid);
            Some(TxEvent::ClearTrackedEntities)
        }
        PlayClientbound::KeepAlive { .. } => Some(TxEvent::PingMarker),
        PlayClientbound::PlayerPositionAndLook {
            x,
            y,
            z,
            yaw,
            pitch,
            ..
        } if x.is_finite() && y.is_finite() && z.is_finite() => Some(TxEvent::Teleport {
            world: String::new(),
            location: a05777mc_types::Location::new(*x, *y, *z, *yaw, *pitch, false),
        }),
        PlayClientbound::EntityStatus {
            entity_id,
            status: 9,
        } if entity_id.0 == player_eid => {
            let _ = server
                .anticheat
                .set_using_item(uuid, false, server.anticheat.elapsed_ms());
            None
        }
        PlayClientbound::EntityMetadata { entity_id, .. } if entity_id.0 == player_eid => {
            if player.active_item_use.lock().is_none() {
                let _ = server
                    .anticheat
                    .set_using_item(uuid, false, server.anticheat.elapsed_ms());
            }
            None
        }
        _ => None,
    }
}

/// Spoofs living enemy player health (index `6`: any positive float -> `20.0`, keeping `<= 0.0`
/// intact for death animations) and Golden Apple absorption hearts (index `17` -> `0.0`), while
/// preserving entity flags (`0`), potion swirl color (`7`), skin parts (`10`), and all other entries.
pub(crate) fn spoof_enemy_metadata(metadata: &mut EntityMetadata) {
    if matches!(metadata.get(6), Some(MetadataValue::Float(v)) if *v > 0.0) {
        metadata.set(6, MetadataValue::Float(20.0));
    }
    if matches!(metadata.get(17), Some(MetadataValue::Float(_))) {
        metadata.set(17, MetadataValue::Float(0.0));
    }
}

/// Applies enemy health & absorption spoofing in place to an outbound `EntityMetadata` or
/// `SpawnPlayer` packet when `anticheat.hide_enemy_health_and_enchants()` is enabled and the
/// target is another online non-cooperative-teammate player.
pub(crate) fn maybe_spoof_enemy_metadata_packet(
    server: &ServerInner,
    viewer: &ConnectedPlayer,
    pkt: &mut PlayClientbound,
) {
    if !server.anticheat.hide_enemy_health_and_enchants() {
        return;
    }
    let (entity_id, metadata) = match pkt {
        PlayClientbound::EntityMetadata {
            entity_id,
            metadata,
        }
        | PlayClientbound::SpawnPlayer {
            entity_id,
            metadata,
            ..
        } => (*entity_id, metadata),
        _ => return,
    };
    if entity_id == viewer.entity_id {
        return;
    }
    if let Some(target) = server.player_by_entity_id(entity_id) {
        if !viewer.is_cooperative_teammate(&target.profile.name) {
            spoof_enemy_metadata(metadata);
        }
    }
}

/// Encodes an outbound `PlayClientbound` packet for `player`, resolving cross-chunk and
/// world-neighbor `1.13+` (`>= 393`) block states against the player's current [`World`] for
/// `BlockChange`, `MultiBlockChange`, `ChunkData`, `ChunkDataWithBlockEntities`, and
/// `MapChunkBulk` without holding any player/world write locks.
fn encode_play_for_player(
    server: &ServerInner,
    player: &ConnectedPlayer,
    translator: &mut VersionTranslator,
    pkt: &PlayClientbound,
) -> Result<Vec<(i32, Vec<u8>)>, a05777mc_protocol::ProtocolError> {
    if translator.version.uses_flattened_blocks()
        && matches!(
            pkt,
            PlayClientbound::BlockChange { .. }
                | PlayClientbound::MultiBlockChange { .. }
                | PlayClientbound::ChunkData { .. }
                | PlayClientbound::ChunkDataWithBlockEntities { .. }
                | PlayClientbound::MapChunkBulk { .. }
        )
    {
        let world_name = player.world.read().clone();
        if let Some(world) = server.worlds.get_world(&world_name) {
            return translator.encode_play_clientbound_with_neighbors(pkt, |pos| {
                world.get_block_if_loaded(pos)
            });
        }
    }
    translator.encode_play_clientbound(pkt)
}

async fn buffer_play_cancellable(
    server: &ServerInner,
    stream: &mut MinecraftStream<TcpStream>,
    translator: &mut VersionTranslator,
    outbound: OutboundPacket,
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
        OutboundPacket::TxBoundary(ev) => {
            if !server.is_anticheat_enabled() {
                return PlayWriteStatus::Ok;
            }
            if let Some(tx_id) = server
                .anticheat
                .allocate_and_record_outbound_tx(player.profile.uuid, *ev)
            {
                if let Ok(tx_frames) = translator
                    .encode_play_clientbound(&PlayClientbound::TransactionPing { id: tx_id })
                {
                    for (id, payload) in tx_frames {
                        if stream.buffer_raw_packet(id, &payload).is_err() {
                            return PlayWriteStatus::IoError;
                        }
                        if stream.pending_write_bytes() >= WRITE_FLUSH_THRESHOLD_BYTES {
                            let status = flush_play_cancellable(stream, player, shutdown_rx).await;
                            if status != PlayWriteStatus::Ok {
                                return status;
                            }
                        }
                    }
                }
            }
            PlayWriteStatus::Ok
        }
        OutboundPacket::Play(mut pkt) => {
            maybe_spoof_enemy_metadata_packet(server, player, &mut pkt);
            let is_disconnect = matches!(*pkt, PlayClientbound::Disconnect { .. });
            let keep_alive_id = match &*pkt {
                PlayClientbound::KeepAlive { keep_alive_id } => Some(*keep_alive_id),
                _ => None,
            };
            let is_non_essential = matches!(
                *pkt,
                PlayClientbound::EntityEquipment { .. }
                    | PlayClientbound::EntityMetadata { .. }
                    | PlayClientbound::Effect { .. }
                    | PlayClientbound::SoundEffect { .. }
                    | PlayClientbound::Particle { .. }
                    | PlayClientbound::ChatMessage { .. }
                    | PlayClientbound::Title(_)
            );
            let teleport_dest = match &*pkt {
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. } => Some((*x, *y, *z)),
                _ => None,
            };
            let encoded = encode_play_for_player(server, player, translator, &pkt);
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
            let frames = match encoded {
                Ok(frames) => frames,
                Err(a05777mc_protocol::ProtocolError::PacketTooLarge { size, max })
                    if is_non_essential =>
                {
                    tracing::warn!(
                        player = %player.profile.name,
                        size,
                        max,
                        "skipping oversized non-essential outbound Play packet during encoding"
                    );
                    return PlayWriteStatus::Ok;
                }
                Err(_) => return PlayWriteStatus::IoError,
            };
            for (id, payload) in frames {
                match stream.buffer_raw_packet(id, &payload) {
                    Ok(()) => {}
                    Err(a05777mc_protocol::ProtocolError::PacketTooLarge { size, max })
                        if is_non_essential =>
                    {
                        tracing::warn!(
                            player = %player.profile.name,
                            packet_id = id,
                            size,
                            max,
                            "skipping oversized non-essential outbound Play frame"
                        );
                        continue;
                    }
                    Err(_) => return PlayWriteStatus::IoError,
                }
                if !is_disconnect
                    && keep_alive_id.is_none()
                    && stream.pending_write_bytes() >= WRITE_FLUSH_THRESHOLD_BYTES
                {
                    let status = flush_play_cancellable(stream, player, shutdown_rx).await;
                    if status != PlayWriteStatus::Ok {
                        return status;
                    }
                }
            }
            if !is_disconnect {
                if let Some(ka_id) = keep_alive_id {
                    // Stamp actual socket-write time after any queued chunk/entity backlog drained,
                    // right alongside the paired `TransactionPing(TxEvent::PingMarker)` below.
                    player.record_keepalive_written(ka_id, Instant::now());
                }
                if let Some(tx_event) = anticheat_tx_event_for_outbound(server, player, &pkt) {
                    if let Some(tx_id) = server
                        .anticheat
                        .allocate_and_record_outbound_tx(player.profile.uuid, tx_event)
                    {
                        if keep_alive_id.is_some() {
                            server
                                .anticheat
                                .mark_keepalive_pair_tx(player.profile.uuid, tx_id);
                        }
                        if let Ok(tx_frames) = translator
                            .encode_play_clientbound(&PlayClientbound::TransactionPing { id: tx_id })
                        {
                            for (id, payload) in tx_frames {
                                if stream.buffer_raw_packet(id, &payload).is_err() {
                                    return PlayWriteStatus::IoError;
                                }
                                if stream.pending_write_bytes() >= WRITE_FLUSH_THRESHOLD_BYTES {
                                    let status =
                                        flush_play_cancellable(stream, player, shutdown_rx).await;
                                    if status != PlayWriteStatus::Ok {
                                        return status;
                                    }
                                }
                            }
                        }
                    }
                }
                if keep_alive_id.is_some()
                    && stream.pending_write_bytes() >= WRITE_FLUSH_THRESHOLD_BYTES
                {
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

#[allow(clippy::too_many_arguments)]
async fn handle_login_and_play(
    server: Arc<ServerInner>,
    mut stream: MinecraftStream<TcpStream>,
    peer_addr: SocketAddr,
    protocol_version: i32,
    server_address: String,
    timeout: Duration,
    handshake_timeout: Duration,
    mut unauth_guard: Option<crate::server::UnauthConnGuard>,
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

    // Bound total pre-auth Login duration tightly so slowloris Login clients cannot hold
    // unauthenticated slots across multi-step Login reads.
    let login_deadline = Instant::now()
        + handshake_timeout
            .saturating_mul(3)
            .clamp(Duration::from_secs(10), Duration::from_secs(20));
    let step_timeout = |max_dur: Duration| -> Duration {
        login_deadline
            .saturating_duration_since(Instant::now())
            .min(max_dur)
    };
    let enc_step_cap = handshake_timeout
        .saturating_mul(2)
        .min(Duration::from_secs(10));

    let login_start_timeout = step_timeout(handshake_timeout);
    if login_start_timeout.is_zero() {
        send_login_disconnect(
            &mut stream,
            &translator,
            lang.tr("§c登录握手超时。", "§cLogin handshake timed out."),
        )
        .await;
        return Ok(());
    }

    let (login_pkt_id, login_payload) = tokio::select! {
        _ = shutdown_rx.changed() => {
            send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
            return Ok(());
        }
        res = tokio::time::timeout(login_start_timeout, stream.read_raw_packet()) => {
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
    let (name, client_uuid, profile_public_key) =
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
            let server_kp = a05777mc_protocol::X25519KeyPair::from_private_bytes(priv_bytes);
            for b in &mut priv_bytes {
                // SAFETY: `b` is a valid, aligned, uniquely borrowed mutable reference.
                unsafe { std::ptr::write_volatile(b, 0) };
            }
            std::sync::atomic::compiler_fence(Ordering::SeqCst);
            let should_authenticate = server.session_verifier.should_authenticate();

            let (req_id, req_payload) = translator.encode_v26_4_key_request(
                salt,
                a05777mc_protocol::DEFAULT_SERVER_NAME,
                server_kp.public_key_spki(),
                should_authenticate,
            );
            write_raw_with_timeout(&mut stream, req_id, &req_payload, WRITE_TIMEOUT).await?;

            let enc_resp_timeout = step_timeout(enc_step_cap);
            if enc_resp_timeout.is_zero() {
                send_login_disconnect(
                    &mut stream,
                    &translator,
                    lang.tr("§c加密握手超时。", "§cEncryption handshake timed out."),
                )
                .await;
                return Ok(());
            }
            let (resp_id, resp_payload) = tokio::select! {
                _ = shutdown_rx.changed() => {
                    send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
                    return Ok(());
                }
                res = tokio::time::timeout(enc_resp_timeout, stream.read_raw_packet()) => {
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

            let crypto_wait_timeout = step_timeout(enc_step_cap);
            if crypto_wait_timeout.is_zero() {
                send_login_disconnect(
                    &mut stream,
                    &translator,
                    lang.tr(
                        "§c认证队列繁忙，请稍后重试。",
                        "§cAuthentication queue is busy. Please try again shortly.",
                    ),
                )
                .await;
                return Ok(());
            }
            let _crypto_permit = tokio::select! {
                _ = shutdown_rx.changed() => {
                    send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
                    return Ok(());
                }
                res = tokio::time::timeout(crypto_wait_timeout, Arc::clone(&server.crypto_semaphore).acquire_owned()) => {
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

            let common_info = a05777mc_protocol::SessionCommonInfo {
                protocol_version: version.protocol,
                salt,
                authentication_requested: should_authenticate,
            };
            let name_for_kdf = name.clone();
            let derive_res = tokio::task::spawn_blocking(move || {
                a05777mc_protocol::SessionKeys::derive(
                    a05777mc_protocol::SessionSide::Server,
                    &server_kp,
                    a05777mc_protocol::DEFAULT_SERVER_NAME,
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
                            tracing::debug!(
                                player = %name,
                                error = %err,
                                "26.4+ online session verification failed"
                            );
                            send_login_disconnect(
                                &mut stream,
                                &translator,
                                lang.tr(
                                    "§c正版会话验证失败，请重启正版客户端后重试。",
                                    "§cFailed to verify your Minecraft session. Please restart your client and try again.",
                                ),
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
                translator.encode_v26_4_apply_options(a05777mc_protocol::LOGIN_OPTION_ENCRYPTION);
            write_raw_with_timeout(&mut stream, apply_id, &apply_payload, WRITE_TIMEOUT).await?;
            stream.enable_outbound_encryption(
                &session_keys.outbound_stream_key(a05777mc_protocol::SessionSide::Server),
                &iv_pair.outbound_iv(a05777mc_protocol::SessionSide::Server),
            );

            let opts_ack_timeout = step_timeout(enc_step_cap);
            if opts_ack_timeout.is_zero() {
                send_login_disconnect(
                    &mut stream,
                    &translator,
                    lang.tr(
                        "§c等待客户端加密确认超时。",
                        "§cTimed out waiting for encryption options acknowledgement.",
                    ),
                )
                .await;
                return Ok(());
            }
            let (ack_id, ack_payload) = tokio::select! {
                _ = shutdown_rx.changed() => {
                    send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
                    return Ok(());
                }
                res = tokio::time::timeout(opts_ack_timeout, stream.read_raw_packet()) => {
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
                &session_keys.inbound_stream_key(a05777mc_protocol::SessionSide::Server),
                &iv_pair.inbound_iv(a05777mc_protocol::SessionSide::Server),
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
        rand::rngs::OsRng.fill_bytes(&mut verify_token);

        let should_authenticate = server.session_verifier.should_authenticate();
        let (req_id, req_payload) = translator.encode_encryption_request(
            "",
            server.rsa_keypair.public_key_der(),
            &verify_token,
            should_authenticate,
        );
        write_raw_with_timeout(&mut stream, req_id, &req_payload, WRITE_TIMEOUT).await?;

        let enc_resp_timeout = step_timeout(enc_step_cap);
        if enc_resp_timeout.is_zero() {
            send_login_disconnect(
                &mut stream,
                &translator,
                lang.tr("§c加密握手超时。", "§cEncryption handshake timed out."),
            )
            .await;
            return Ok(());
        }
        let (resp_id, resp_payload) = tokio::select! {
            _ = shutdown_rx.changed() => {
                send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
                return Ok(());
            }
            res = tokio::time::timeout(enc_resp_timeout, stream.read_raw_packet()) => {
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

        let crypto_wait_timeout = step_timeout(enc_step_cap);
        if crypto_wait_timeout.is_zero() {
            send_login_disconnect(
                &mut stream,
                &translator,
                lang.tr(
                    "§c认证队列繁忙，请稍后重试。",
                    "§cAuthentication queue is busy. Please try again shortly.",
                ),
            )
            .await;
            return Ok(());
        }
        let _crypto_permit = tokio::select! {
            _ = shutdown_rx.changed() => {
                send_login_disconnect(&mut stream, &translator, shutdown_disconnect_msg(lang)).await;
                return Ok(());
            }
            res = tokio::time::timeout(crypto_wait_timeout, Arc::clone(&server.crypto_semaphore).acquire_owned()) => {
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

        let mut secret_16 = match challenge {
            EncryptionVerifyChallenge::EncryptedToken(encrypted_token) => {
                let kp = server.rsa_keypair.clone();
                let expected_token = verify_token;
                // Unconditionally decrypt BOTH encrypted_token and shared_secret in ONE blocking
                // task (never short-circuiting on token failure) so timing and error paths cannot
                // act as a Bleichenbacher PKCS#1 v1.5 padding oracle.
                let decrypt_res = tokio::task::spawn_blocking(move || {
                    let token_valid = kp
                        .decrypt_pkcs1(&encrypted_token)
                        .is_ok_and(|tok| a05777mc_protocol::ct_eq(&tok, &expected_token));
                    let secret = kp.decrypt_pkcs1_implicit_reject(&shared_secret);
                    (token_valid, secret)
                })
                .await;
                match decrypt_res {
                    Ok((true, secret)) => secret,
                    Ok((false, mut secret)) => {
                        for b in &mut secret {
                            // SAFETY: `b` is a valid, aligned, uniquely borrowed mutable reference.
                            unsafe { std::ptr::write_volatile(b, 0) };
                        }
                        std::sync::atomic::compiler_fence(Ordering::SeqCst);
                        send_login_disconnect(
                            &mut stream,
                            &translator,
                            lang.tr(
                                "§c加密握手验证失败。",
                                "§cEncryption handshake verification failed.",
                            ),
                        )
                        .await;
                        return Ok(());
                    }
                    Err(_) => {
                        send_login_disconnect(
                            &mut stream,
                            &translator,
                            lang.tr(
                                "§c加密握手验证失败。",
                                "§cEncryption handshake verification failed.",
                            ),
                        )
                        .await;
                        return Ok(());
                    }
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
                let mut signed_msg = Vec::with_capacity(verify_token.len() + 8);
                signed_msg.extend_from_slice(&verify_token);
                signed_msg.extend_from_slice(&salt.to_be_bytes());
                let verifier = Arc::clone(&server.session_verifier);
                let kp = server.rsa_keypair.clone();
                let pk_owned = pk.clone();
                let proto = version.protocol;

                enum SignedSaltOutcome {
                    CertInvalid,
                    SigInvalid,
                    Verified([u8; 16]),
                }

                // Run RSA-4096 cert verification, player RSA-SHA256 signature verification, and
                // RSA-1024 implicit-rejection decryption inside one blocking task so CPU-heavy
                // RSA verification never blocks Tokio async workers.
                let outcome = tokio::task::spawn_blocking(move || {
                    if !verifier.verify_profile_public_key(proto, client_uuid, &pk_owned) {
                        return SignedSaltOutcome::CertInvalid;
                    }
                    if !verify_pkcs1v15_sha256_der(&pk_owned.public_key, &signed_msg, &signature) {
                        return SignedSaltOutcome::SigInvalid;
                    }
                    SignedSaltOutcome::Verified(kp.decrypt_pkcs1_implicit_reject(&shared_secret))
                })
                .await;

                match outcome {
                    Ok(SignedSaltOutcome::Verified(secret)) => secret,
                    Ok(SignedSaltOutcome::CertInvalid) => {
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
                    Ok(SignedSaltOutcome::SigInvalid) | Err(_) => {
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
        };
        drop(_crypto_permit);

        // RFC 5246 §7.4.7.1 + draft-irtf-cfrg-rsa-guidance-10 §7.2 Deterministic Implicit
        // Rejection: unconditionally enable stream encryption and run session verification
        // without branching on padding validity or secret length, so valid, wrong-length, and
        // invalid-padding ciphertexts are indistinguishable across single AND repeated queries.
        stream.enable_encryption(&secret_16);

        let server_hash =
            mojang_server_hash("", &secret_16, server.rsa_keypair.public_key_der());
        for b in &mut secret_16 {
            // SAFETY: `b` is a valid, aligned, uniquely borrowed mutable reference.
            unsafe { std::ptr::write_volatile(b, 0) };
        }
        std::sync::atomic::compiler_fence(Ordering::SeqCst);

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
                        tracing::debug!(
                            player = %name,
                            error = %err,
                            "online session verification failed"
                        );
                        send_login_disconnect(
                            &mut stream,
                            &translator,
                            lang.tr(
                                "§c正版会话验证失败，请重启正版客户端后重试。",
                                "§cFailed to verify your Minecraft session. Please restart your client and try again.",
                            ),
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

        // V-02: Minecraft 1.19.1-1.19.2 (protocol 760) V2 ProfilePublicKey certificates bind
        // `client_uuid` from LoginStart; enforce equality with the Mojang-authenticated UUID.
        if version.protocol == 760
            && profile_public_key.is_some()
            && client_uuid != Some(verified_profile.uuid)
        {
            send_login_disconnect(
                &mut stream,
                &translator,
                lang.tr(
                    "§c玩家公钥证书 UUID 与正版会话账号不匹配。",
                    "§cPlayer public key UUID does not match authenticated profile.",
                ),
            )
            .await;
            return Ok(());
        }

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

    // Atomic duplicate, ban, shutdown, quitting-barrier, and max-player check/reservation
    // (prevents login TOCTOU races and guarantees PlayerQuitEvent(Conn 1) happens-before
    // PlayerJoinEvent(Conn 2)).
    let name_lower = profile.name.to_ascii_lowercase();
    let login_reservation = {
        const MAX_DISCONNECT_WAIT_RETRIES: usize = 40;
        let mut retries = 0usize;
        loop {
            match LoginReservation::acquire(&server, profile.uuid, name_lower.clone()) {
                Ok(res) => break res,
                Err(LoginAcquireError::Disconnecting) => {
                    if retries >= MAX_DISCONNECT_WAIT_RETRIES {
                        send_login_disconnect(
                            &mut stream,
                            &translator,
                            lang.tr(
                                "§c上一会话仍在断开清理中，请稍后重试。",
                                "§cYour previous session is still disconnecting. Please retry shortly.",
                            ),
                        )
                        .await;
                        return Ok(());
                    }
                    retries += 1;
                    tokio::select! {
                        biased;
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                send_login_disconnect(
                                    &mut stream,
                                    &translator,
                                    shutdown_disconnect_msg(lang),
                                )
                                .await;
                                return Ok(());
                            }
                        }
                        _ = tokio::time::sleep(Duration::from_millis(5)) => {}
                    }
                }
                Err(LoginAcquireError::Rejected(reason)) => {
                    send_login_disconnect(&mut stream, &translator, &reason).await;
                    return Ok(());
                }
            }
        }
    };

    // Compression negotiation
    let threshold = server.config.network.compression_threshold;
    let deferred_compression = if threshold >= 0 {
        tokio::time::timeout(
            WRITE_TIMEOUT,
            stream.write_packet(&a05777mc_protocol::LoginClientbound::SetCompression { threshold }),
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

    let norm_threshold = if threshold < 0 { -1 } else { threshold };
    let initial_world_name = server.default_world_name.clone();
    let initial_world = server.default_world();
    let spawn_loc = initial_world.spawn_location();
    let spawn_chunk = spawn_loc.chunk_pos();
    let server_vd_cap = server.config.world.view_distance.clamp(2, 16);

    // LoginSuccess payload (version-specific UUID/properties/options format)
    let (succ_id, succ_payload) =
        translator.encode_login_success(profile.uuid, &profile.name, &profile.properties);

    // For `< 1.20.2` (no Configuration phase), view distance is already known. Pre-encode the
    // immediate initial chunks off-Tokio BEFORE `login_reservation.promote(...)` and BEFORE
    // buffering `LoginSuccess`, so:
    //   1. Banned/shutdown/rejected clients at `promote()` receive ONLY `LoginClientbound::Disconnect`
    //      with zero buffered or flushed Play/Chunk/TabList packets.
    //   2. Once `promote()` succeeds, `LoginSuccess..HeaderAndFooter` -> chunk stream queueing ->
    //      tablist/entity sync -> `PlayerJoinEvent` executes 100% synchronously (zero `.await`,
    //      zero `?`), followed by a single cancellable flush (`flush_play_cancellable`).
    let (legacy_pre_encoded, config_view_distance, config_skin_parts, config_brand) =
        if !version.uses_configuration_state() {
            let legacy_chunks = chunks_in_radius(spawn_chunk, server_vd_cap as i32);
            let budget = server.effective_max_chunks_per_tick();
            let immediate_count = budget
                .min(legacy_chunks.len())
                .max(1)
                .min(legacy_chunks.len());
            let encoded: Vec<_> = server
                .get_or_encode_chunks_async(
                    &initial_world_name,
                    &initial_world,
                    &legacy_chunks[..immediate_count],
                    version,
                    norm_threshold,
                )
                .await
                .into_iter()
                .filter(|(_, frames)| !frames.is_empty())
                .collect();
            (Some((legacy_chunks, immediate_count, encoded)), None, None, None)
        } else {
            // === 1.20.2+ (Protocol 764+) Two-Stage Configuration Phase ===
            write_raw_with_timeout(&mut stream, succ_id, &succ_payload, WRITE_TIMEOUT).await?;

            // Raise inbound limit for Config/Play (256 KiB — well above vanilla's 32 KiB serverbound
            // PluginMessage/Book limit while blocking 8 MiB inbound zlib decompression amplification).
            stream.set_max_inbound_packet_size(256 * 1024);

            let ack_timeout = step_timeout(handshake_timeout);
            if ack_timeout.is_zero() {
                send_login_disconnect(
                    &mut stream,
                    &translator,
                    lang.tr(
                        "§c等待 LoginAcknowledged 超时。",
                        "§cTimed out waiting for LoginAcknowledged.",
                    ),
                )
                .await;
                return Ok(());
            }
            let Some(cfg_res) = run_configuration_phase(
                &server,
                &mut stream,
                &translator,
                version,
                timeout,
                ack_timeout,
                deferred_compression,
            )
            .await?
            else {
                return Ok(());
            };
            (None, cfg_res.view_distance, cfg_res.skin_parts, cfg_res.brand)
        };

    // === Play Join Sequence ===
    let entity_id = server.allocate_entity_id();
    let gamemode = server.config.world.gamemode;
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

    let initial_health = player_state.health;
    let initial_food = player_state.food;
    let initial_saturation = player_state.food_saturation;
    let initial_slots = player_state.inventory.slots().to_vec();

    let (
        initial_chunks,
        immediate_count,
        seen_in_initial_tab,
        initial_ka_id,
        initial_ka_sent_at,
        legacy_join_payload,
    ) = if let Some((legacy_chunks, immediate_count, prepared_initial)) = legacy_pre_encoded {
        // `< 1.20.2`: record loaded initial chunks and snapshot initial TabList BEFORE promote(),
        // keeping `stream.write_buf` completely empty until `promote()` succeeds.
        for (cpos, _) in &prepared_initial {
            player_state.loaded_chunks.insert(*cpos);
        }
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
        tab_entries.push(self_entry);
        for other in &existing_players {
            tab_entries.push(other.to_player_list_entry());
        }
        let initial_ka_id = server.next_keep_alive_id();
        let initial_ka_sent_at = Instant::now();
        (
            legacy_chunks,
            immediate_count,
            seen_in_initial_tab,
            initial_ka_id,
            initial_ka_sent_at,
            Some(LegacyJoinPayload {
                prepared_chunks: prepared_initial,
                tab_entries,
                inventory_slots: initial_slots,
            }),
        )
    } else {
        // `>= 1.20.2`: LoginSuccess + Configuration phase already ran on the wire, so stream the
        // Play Join Sequence (1..13) BEFORE promoting into `server.players`.
        buffer_play_join_pre_chunks(
            &mut stream,
            &mut translator,
            PlayJoinPreChunkContext {
                version,
                server: &server,
                initial_world: &initial_world,
                entity_id,
                gamemode,
                spawn_loc,
                spawn_chunk,
                health: initial_health,
                food: initial_food,
                food_saturation: initial_saturation,
                inventory_slots: initial_slots,
            },
        )?;
        flush_with_timeout(&mut stream, WRITE_TIMEOUT).await?;

        let initial_chunks = chunks_in_radius(spawn_chunk, view_distance as i32);
        let budget = server.effective_max_chunks_per_tick();
        let immediate_count = budget
            .min(initial_chunks.len())
            .max(1)
            .min(initial_chunks.len());
        // Offload initial chunk disk I/O + wire encoding to the bounded ChunkLoadPool (off-Tokio).
        // Zero locks are held across this `.await`.
        let prepared_initial: Vec<_> = server
            .get_or_encode_chunks_async(
                &initial_world_name,
                &initial_world,
                &initial_chunks[..immediate_count],
                version,
                norm_threshold,
            )
            .await
            .into_iter()
            .filter(|(_, frames)| !frames.is_empty())
            .collect();

        let initial_chunk_count = prepared_initial.len() as i32;
        if version.protocol >= 764 && initial_chunk_count > 0 {
            buffer_translated_only(
                &mut stream,
                &mut translator,
                &PlayClientbound::ChunkBatchStart,
            )?;
        }
        let mut chunks_since_flush = 0usize;
        for (cpos, frames) in prepared_initial {
            for frame in frames.iter() {
                stream.buffer_preframed(frame.as_ref());
            }
            player_state.loaded_chunks.insert(cpos);
            chunks_since_flush += 1;
            if chunks_since_flush >= 16
                || stream.pending_write_bytes() >= WRITE_FLUSH_THRESHOLD_BYTES
            {
                flush_with_timeout(&mut stream, WRITE_TIMEOUT).await?;
                chunks_since_flush = 0;
            }
        }
        if version.protocol >= 764 && initial_chunk_count > 0 {
            buffer_translated_only(
                &mut stream,
                &mut translator,
                &PlayClientbound::ChunkBatchFinished {
                    batch_size: initial_chunk_count,
                },
            )?;
        }
        flush_with_timeout(&mut stream, WRITE_TIMEOUT).await?;

        // 11..13: buffer TabList + PlayerPositionAndLook + Initial KeepAlive + Header/Footer and flush ONCE.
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
        tab_entries.push(self_entry);
        for other in &existing_players {
            tab_entries.push(other.to_player_list_entry());
        }
        let initial_ka_id = server.next_keep_alive_id();
        let initial_ka_sent_at = Instant::now();
        buffer_play_join_post_chunks(
            &mut stream,
            &mut translator,
            lang,
            tab_entries,
            spawn_loc,
            initial_ka_id,
        )?;
        flush_with_timeout(&mut stream, WRITE_TIMEOUT).await?;

        (
            initial_chunks,
            immediate_count,
            seen_in_initial_tab,
            initial_ka_id,
            initial_ka_sent_at,
            None,
        )
    };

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
        let initial_loaded: Vec<ChunkPos> =
            player_arc.state.read().loaded_chunks.iter().copied().collect();
        player_arc.record_loaded_chunks_sent(&initial_loaded, server.anticheat.elapsed_ms());
    }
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
    if legacy_join_payload.is_none() {
        player_arc.record_keepalive_written(initial_ka_id, initial_ka_sent_at);
    }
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

    #[cfg(test)]
    {
        let hook = TEST_BEFORE_PROMOTE_HOOK.lock().clone();
        if let Some(hook) = hook {
            hook(&server, profile.uuid);
        }
    }

    if let Err(reason) = login_reservation.promote(Arc::clone(&player_arc), &profile.name) {
        server.anticheat.on_player_quit(profile.uuid);
        if version.uses_configuration_state() {
            let _ = write_translated_with_timeout(
                &mut stream,
                &mut translator,
                &PlayClientbound::Disconnect {
                    reason: ChatComponent::from_legacy_str(&reason),
                },
                KICK_WRITE_TIMEOUT,
            )
            .await;
        } else {
            // `< 1.20.2`: `stream.write_buf` is still completely empty (neither LoginSuccess nor
            // any Play/Chunk/TabList packet has been buffered), so send ONLY LoginDisconnect.
            send_login_disconnect(&mut stream, &translator, &reason).await;
        }
        return Ok(());
    }
    if let Some(guard) = unauth_guard.take() {
        guard.release();
    }
    let mut session_guard = PlayerSessionGuard::new(Arc::clone(&server), Arc::clone(&player_arc));

    // === Post-promote synchronous critical section (ZERO `.await`, ZERO `?` before PlayerJoinEvent) ===
    let mut initial_buffer_failed = false;
    if let Some(legacy_join) = legacy_join_payload {
        // Raise inbound limit for Play on `< 1.20.2` now that Login promotion succeeded.
        stream.set_max_inbound_packet_size(256 * 1024);

        // Buffer `LoginSuccess` + full Play Join Sequence (1..13) purely in memory into
        // `stream.write_buf` with ZERO `.await` and ZERO threshold flushes. The single
        // cancellable flush runs immediately after `PlayerJoinEvent`.
        let buffer_res: anyhow::Result<()> = (|| {
            stream.buffer_raw_packet(succ_id, &succ_payload)?;
            buffer_play_join_pre_chunks(
                &mut stream,
                &mut translator,
                PlayJoinPreChunkContext {
                    version,
                    server: &server,
                    initial_world: &initial_world,
                    entity_id,
                    gamemode,
                    spawn_loc,
                    spawn_chunk,
                    health: initial_health,
                    food: initial_food,
                    food_saturation: initial_saturation,
                    inventory_slots: legacy_join.inventory_slots,
                },
            )?;
            for (_cpos, frames) in legacy_join.prepared_chunks {
                for frame in frames.iter() {
                    stream.buffer_preframed(frame.as_ref());
                }
            }
            buffer_play_join_post_chunks(
                &mut stream,
                &mut translator,
                lang,
                legacy_join.tab_entries,
                spawn_loc,
                initial_ka_id,
            )?;
            Ok(())
        })();
        if let Err(err) = buffer_res {
            tracing::warn!(
                player = %player_arc.profile.name,
                version = %version,
                error = %err,
                "failed to buffer initial `< 1.20.2` Play join burst"
            );
            initial_buffer_failed = true;
        } else {
            player_arc.record_keepalive_written(initial_ka_id, Instant::now());
        }
    }

    // Grim-style initial transaction ping marker right AFTER `PlayerListHeaderAndFooter`
    // (0 extra bytes before JoinGame, no-op when anticheat is disabled) so `tx_tracker.is_active()`
    // activates immediately on the first round-trip after login across all protocol versions.
    if !initial_buffer_failed {
        if let Some(tx_id) = server.anticheat.allocate_and_record_outbound_tx(
            profile.uuid,
            a05777mc_anticheat::TxEvent::PingMarker,
        ) {
            if let Err(err) = buffer_translated_only(
                &mut stream,
                &mut translator,
                &PlayClientbound::TransactionPing { id: tx_id },
            ) {
                tracing::warn!(
                    player = %player_arc.profile.name,
                    version = %version,
                    error = %err,
                    "failed to buffer initial anticheat TransactionPing"
                );
                initial_buffer_failed = true;
            }
        }
    }

    if immediate_count < initial_chunks.len() {
        // V-05: Serialize initial deferred chunk-stream queueing under `chunk_stream_lock`
        // (lock order: `chunk_stream_lock -> player.world -> chunk_stream_queue`) and verify
        // the player was neither disconnected, transferred to another world, nor teleported
        // within `initial_world_name` right after promote().
        let _stream_guard = player_arc.chunk_stream_lock.lock();
        let still_in_initial_world = !player_arc.is_disconnecting()
            && *player_arc.world.read() == initial_world_name
            && player_arc.teleport_seq.load(Ordering::Acquire) == 0;
        if still_in_initial_world {
            server.queue_player_chunk_stream(
                &player_arc,
                &initial_world_name,
                &initial_world,
                initial_chunks[immediate_count..].to_vec(),
                true,
            );
        }
    }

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
    if initial_buffer_failed {
        initial_disconnect = true;
    } else if player_arc.disconnect_flag.load(Ordering::Acquire) || *shutdown_rx.borrow() {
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
                &server,
                &mut stream,
                &mut translator,
                pkt,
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
    let mut pps_limiter = PlayPpsLimiter::new(server.config.network.max_play_packets_per_sec);
    let mut deferred_flush_deadline: Option<tokio::time::Instant> = None;
    let mut unconfirmed_tp_since: Option<tokio::time::Instant> = None;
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
                        if is_teleport_outbound(&pkt) {
                            unconfirmed_tp_since = None;
                        }
                        match buffer_play_cancellable(
                            &server,
                            &mut stream,
                            &mut translator,
                            pkt,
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
                            if is_teleport_outbound(&next_pkt) {
                                unconfirmed_tp_since = None;
                            }
                            match buffer_play_cancellable(
                                &server,
                                &mut stream,
                                &mut translator,
                                next_pkt,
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
                        if let Some(limiter) = pps_limiter.as_mut() {
                            if !limiter.allow(Instant::now()) {
                                tracing::warn!(
                                    player = %player_arc.profile.name,
                                    peer = %peer_addr,
                                    version = %version,
                                    max_pps = server.config.network.max_play_packets_per_sec,
                                    "disconnecting player for exceeding Play PPS limit"
                                );
                                let _ = write_translated_with_timeout(
                                    &mut stream,
                                    &mut translator,
                                    &PlayClientbound::Disconnect {
                                        reason: ChatComponent::from_legacy_str(lang.tr(
                                            "§c发送数据包过于频繁，已断开连接。",
                                            "§cDisconnected: sending packets too rapidly.",
                                        )),
                                    },
                                    KICK_WRITE_TIMEOUT,
                                )
                                .await;
                                break;
                            }
                        }
                        let tp_seq_before = player_arc.teleport_seq.load(Ordering::Acquire);
                        match translator.decode_play_serverbound(packet_id, &payload) {
                            Ok(maybe_packet) => {
                                let outbound_tp_queued = player_arc
                                    .pending_outbound_teleports
                                    .load(Ordering::Acquire)
                                    > 0;
                                if translator.pending_teleport_count() == 0 {
                                    unconfirmed_tp_since = None;
                                }
                                if translator.take_saw_right_click() {
                                    server.anticheat.record_right_click(player_arc.profile.uuid);
                                }
                                if let Some((yaw, pitch)) = translator.take_use_item_look() {
                                    if yaw.is_finite()
                                        && pitch.is_finite()
                                        && pitch.abs() <= 90.001
                                        && yaw.abs() <= 10_000_000.0
                                        && !player_arc.is_dead.load(Ordering::Acquire)
                                        && !outbound_tp_queued
                                        && !server
                                            .anticheat
                                            .has_pending_teleport(player_arc.profile.uuid)
                                        && translator.pending_teleport_count() == 0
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
                                        a05777mc_protocol::PlayServerbound::Player { .. }
                                            | a05777mc_protocol::PlayServerbound::PlayerPosition { .. }
                                            | a05777mc_protocol::PlayServerbound::PlayerLook { .. }
                                            | a05777mc_protocol::PlayServerbound::PlayerPositionAndLook { .. }
                                    );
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
                                            // `/ac reload` toggles live connections immediately), keep
                                            // ignoring while `anticheat.has_pending_teleport` or for up
                                            // to 4s of unconfirmed pending teleport so a 0.7–2s terrain
                                            // load or lag spike never feeds stale moves into physics;
                                            // when disabled, bound by a 1s window since the last
                                            // `PlayerPositionAndLook` so withholding confirmation cannot
                                            // freeze the player indefinitely while still filtering short
                                            // `<= 8`-block stale moves.
                                            if translator.pending_teleport_count() > 0 {
                                                let ac_enabled = server.is_anticheat_enabled();
                                                if ac_enabled {
                                                    let since = *unconfirmed_tp_since
                                                        .get_or_insert_with(
                                                            tokio::time::Instant::now,
                                                        );
                                                    if server
                                                        .anticheat
                                                        .has_pending_teleport(player_arc.profile.uuid)
                                                        || since.elapsed() < Duration::from_secs(4)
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
                                            } else {
                                                unconfirmed_tp_since = None;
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
                                            } else if let a05777mc_protocol::PlayServerbound::PlayerPosition {
                                                x,
                                                feet_y,
                                                z,
                                                ..
                                            }
                                            | a05777mc_protocol::PlayServerbound::PlayerPositionAndLook {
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
                                    // (all 5 fields finite, pitch in bounds, and within 0.05 blocks) so
                                    // spoofed client coordinates cannot hijack anticheat position.
                                    let confirmed_loc = maybe_client_loc.filter(|loc| {
                                        loc.x.is_finite()
                                            && loc.y.is_finite()
                                            && loc.z.is_finite()
                                            && loc.yaw.is_finite()
                                            && loc.pitch.is_finite()
                                            && loc.pitch.abs() <= 90.001
                                            && loc.yaw.abs() <= 10_000_000.0
                                            && (loc.x - expected_dest.x).abs() < 0.05
                                            && (loc.y - expected_dest.y).abs() < 0.05
                                            && (loc.z - expected_dest.z).abs() < 0.05
                                    });
                                    if translator.pending_teleport_count() == 0 {
                                        unconfirmed_tp_since = None;
                                        let mut still_current = player_arc
                                            .teleport_seq
                                            .load(Ordering::Acquire)
                                            == tp_seq_before
                                            && player_arc
                                                .pending_outbound_teleports
                                                .load(Ordering::Acquire)
                                                == 0;
                                        if still_current {
                                            if let Some(loc) = confirmed_loc {
                                                let mut st = player_arc.state.write();
                                                if player_arc
                                                    .teleport_seq
                                                    .load(Ordering::Acquire)
                                                    == tp_seq_before
                                                    && player_arc
                                                        .pending_outbound_teleports
                                                        .load(Ordering::Acquire)
                                                        == 0
                                                {
                                                    st.location = loc;
                                                    player_arc.update_last_fixed_pos(loc);
                                                } else {
                                                    still_current = false;
                                                }
                                            }
                                        }
                                        if still_current {
                                            pending_teleport_dest = None;
                                            server.anticheat.on_teleport_confirm_with_loc(
                                                player_arc.profile.uuid,
                                                tp_id,
                                                confirmed_loc,
                                            );
                                        }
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
    build_player_metadata_full_with_fire(state, invisible, false, false, 0, 0.0)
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
    build_player_metadata_full_with_fire(state, invisible, using_item, false, potion_color, absorption)
}

/// Builds a full Protocol 47 [`EntityMetadata`] snapshot for a player entity, including
/// `ON_FIRE` (`0x01`), `CROUCHED` (`0x02`), `SPRINTING` (`0x08`), `EATING_DRINKING_BLOCKING`
/// (`0x10`), `INVISIBLE` (`0x20`), blended potion swirl color (index `7`), and absorption hearts
/// (index `17`).
pub fn build_player_metadata_full_with_fire(
    state: &PlayerState,
    invisible: bool,
    using_item: bool,
    on_fire: bool,
    potion_color: i32,
    absorption: f32,
) -> EntityMetadata {
    let mut flags = 0u8;
    if on_fire {
        flags |= entity_flags::ON_FIRE;
    }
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
        assert_eq!(
            resolve_login_protocol(&enabled, 779).unwrap(),
            ProtocolVersion::V26_4_1
        );
        // Future protocol > 779 allowed when allow_future_protocols=true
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
        assert!(resolve_login_protocol(&strict_future_off, 779).is_err());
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
        use a05777mc_types::ServerConfig;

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

        // 1. Status ping with -1 falls back to max_protocol (779 / "26.4.1"), not 47 / "1.8.9"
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
            assert_eq!(parsed.version.name, "26.4.1");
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
            let mut w = a05777mc_protocol::PacketWriter::new();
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
                        a05777mc_protocol::multiversion::RegistryDataPayload::PerRegistry {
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
            let mut pw = a05777mc_protocol::PacketWriter::new();
            pw.write_i64(0x1234_5678_9ABC_DEF0_i64);
            stream
                .write_raw_packet(sb_ids.ping_request, pw.as_slice())
                .await
                .unwrap();
            let mut got_pong = false;
            for _ in 0..64 {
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
            let mut uw = a05777mc_protocol::PacketWriter::new();
            uw.write_varint(1); // offhand
            uw.write_varint(77); // sequence
            uw.write_f32(0.0);
            uw.write_f32(0.0);
            stream
                .write_raw_packet(sb_ids.use_item, uw.as_slice())
                .await
                .unwrap();
            let mut got_ack = false;
            for _ in 0..64 {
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
        use crate::auth::{RsaOsRng, SessionVerifier};
        use crate::server::ServerBuilder;
        use rsa::pkcs8::{DecodePublicKey, EncodePublicKey};
        use rsa::{Pkcs1v15Sign, PrivateKey, PublicKey};
        use a05777mc_types::ServerConfig;

        struct AcceptAllVerifier;
        #[async_trait::async_trait]
        impl SessionVerifier for AcceptAllVerifier {
            fn verify_profile_public_key(
                &self,
                _protocol_version: i32,
                _client_uuid: Option<uuid::Uuid>,
                _pk: &a05777mc_protocol::ProfilePublicKey,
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
            let mut rng = RsaOsRng;
            let client_priv = PrivateKey::new(&mut rng, 1024).unwrap();
            let client_pub_der = client_priv
                .to_public_key()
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
            let mut w = a05777mc_protocol::PacketWriter::new();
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

            let server_pub = PublicKey::from_public_key_der(&server_pub_der).unwrap();
            let shared_secret = [0x5Au8; 16];
            let enc_secret = server_pub.pkcs1v15_encrypt(&shared_secret).unwrap();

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

            let mut resp = a05777mc_protocol::PacketWriter::new();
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
            let mut w = a05777mc_protocol::PacketWriter::new();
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
        use a05777mc_types::ServerConfig;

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

        let mut w = a05777mc_protocol::PacketWriter::new();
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
        let mut bad = a05777mc_protocol::PacketWriter::new();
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
        use rsa::PublicKey;
        use a05777mc_types::ServerConfig;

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

        let mut w = a05777mc_protocol::PacketWriter::new();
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
        let server_pub = PublicKey::from_public_key_der(&pub_der).unwrap();
        let shared_secret = [0x5Au8; 16];
        let enc_secret = server_pub.pkcs1v15_encrypt(&shared_secret).unwrap();
        let enc_token = server_pub.pkcs1v15_encrypt(&verify_token).unwrap();

        let mut resp = a05777mc_protocol::PacketWriter::new();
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
        use a05777mc_types::ServerConfig;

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

            let mut w = a05777mc_protocol::PacketWriter::new();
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
            let mut w = a05777mc_protocol::PacketWriter::new();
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
        use a05777mc_types::ServerConfig;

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
            let mut w = a05777mc_protocol::PacketWriter::new();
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
            let eid = a05777mc_types::EntityId(999);
            let state = PlayerState::new(
                eid,
                profile.clone(),
                a05777mc_types::Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
                a05777mc_types::GameMode::Survival,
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
        use rsa::PublicKey;
        use a05777mc_types::ServerConfig;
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

            let mut w = a05777mc_protocol::PacketWriter::new();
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

            let server_pub = PublicKey::from_public_key_der(&pub_der).unwrap();
            let enc_secret = server_pub.pkcs1v15_encrypt(&shared_secret).unwrap();
            let enc_token = server_pub.pkcs1v15_encrypt(&verify_token).unwrap();

            let mut resp = a05777mc_protocol::PacketWriter::new();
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

            let mut w = a05777mc_protocol::PacketWriter::new();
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
            let server_pub = PublicKey::from_public_key_der(&pub_der).unwrap();
            let enc_secret = server_pub.pkcs1v15_encrypt(&shared_secret).unwrap();
            let enc_token = server_pub.pkcs1v15_encrypt(&verify_token).unwrap();

            let mut resp = a05777mc_protocol::PacketWriter::new();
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
        use a05777mc_protocol::{
            ConfigClientbound, ConfigServerbound, LoginAcknowledged, SessionCommonInfo,
            SessionKeys, SessionSide, X25519KeyPair, CLIENTBOUND_APPLY_OPTIONS_PACKET_ID,
            LOGIN_OPTION_COMPRESSION, LOGIN_OPTION_ENCRYPTION,
            SERVERBOUND_OPTIONS_APPLIED_PACKET_ID,
        };
        use a05777mc_types::ServerConfig;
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
            let mut w = a05777mc_protocol::PacketWriter::new();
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
            let mut resp = a05777mc_protocol::PacketWriter::new();
            resp.write_byte_array(cli_kp.public_key_spki());
            resp.write_bytes(&sig);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();

            let (disc_id, disc_payload) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(
                disc_id, 0x00,
                "online_mode without SessionVerifier must fail closed with LoginDisconnect on 26.4"
            );
            let reason = PacketReader::new(&disc_payload).read_string().unwrap();
            assert!(
                reason.contains("正版会话验证失败，请重启正版客户端后重试"),
                "26.4+ verify_session disconnect must use sanitized message, got: {reason}"
            );
            assert!(
                !reason.contains("with_auth_provider") && !reason.contains("online_mode"),
                "26.4+ disconnect must not leak internal verifier error details: {reason}"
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
            let mut w = a05777mc_protocol::PacketWriter::new();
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
            let mut resp = a05777mc_protocol::PacketWriter::new();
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
            let mut w = a05777mc_protocol::PacketWriter::new();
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
            let mut resp = a05777mc_protocol::PacketWriter::new();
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
            let mut w = a05777mc_protocol::PacketWriter::new();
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
            let mut resp = a05777mc_protocol::PacketWriter::new();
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

    #[tokio::test]
    async fn v01_bleichenbacher_padding_oracle_eliminated_token_and_shared_secret() {
        use crate::auth::{MojangSessionVerifier, SessionVerifier};
        use crate::server::ServerBuilder;
        use bytes::BytesMut;
        use rsa::pkcs8::DecodePublicKey;
        use rsa::PublicKey;
        use a05777mc_protocol::PacketCodec;
        use a05777mc_types::ServerConfig;
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicUsize;
        use std::sync::Mutex;
        use tokio::io::AsyncReadExt;

        struct RejectingCountingVerifier {
            calls: Arc<AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl SessionVerifier for RejectingCountingVerifier {
            async fn verify_session(
                &self,
                _username: &str,
                _server_hash: &str,
                _client_ip: Option<std::net::IpAddr>,
            ) -> anyhow::Result<GameProfile> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                anyhow::bail!("simulated Mojang HTTP 204")
            }
        }

        let verify_calls = Arc::new(AtomicUsize::new(0));
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = true;
        cfg.network.compression_threshold = -1;
        cfg.plugins.enabled = false;
        let running = ServerBuilder::new(cfg)
            .with_auth_provider(Arc::new(RejectingCountingVerifier {
                calls: Arc::clone(&verify_calls),
            }))
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();

        // Helper: handshake + LoginStart (769) -> returns (stream, server_pub, verify_token)
        async fn start_login_769(
            addr: SocketAddr,
            name: &str,
        ) -> (MinecraftStream<TcpStream>, PublicKey, Vec<u8>) {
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
            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_string(name);
            w.write_uuid(&Uuid::new_v4());
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let _server_id = r.read_string().unwrap();
            let pub_der = r.read_byte_array().unwrap();
            let verify_token = r.read_byte_array().unwrap();
            let _should_auth = r.read_bool().unwrap();
            let server_pub = PublicKey::from_public_key_der(&pub_der).unwrap();
            (stream, server_pub, verify_token)
        }

        // Part 1: EncryptedToken Oracle #1 — bad PKCS#1 padding vs valid-padding wrong-token
        // vs short malformed ciphertext MUST return byte-identical unencrypted LoginDisconnect.
        let token_bad_padding_payload = {
            let (mut stream, server_pub, verify_token) =
                start_login_769(addr, "TokBadPad").await;
            let enc_secret = server_pub.pkcs1v15_encrypt(&[0x42u8; 16]).unwrap();
            let mut bad_enc_token = server_pub.pkcs1v15_encrypt(&verify_token).unwrap();
            bad_enc_token[0] &= 0x7F; // guarantee c < n so RSA decryption exercises bad PKCS#1 v1.5 padding
            bad_enc_token[127] ^= 0xFF;
            let mut resp = a05777mc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_byte_array(&bad_enc_token);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            let (id, payload) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(id, 0x00);
            payload
        };

        let token_wrong_value_payload = {
            let (mut stream, server_pub, verify_token) =
                start_login_769(addr, "TokWrongVal").await;
            let enc_secret = server_pub.pkcs1v15_encrypt(&[0x42u8; 16]).unwrap();
            let mut wrong_token = verify_token.clone();
            wrong_token[0] ^= 0xFF;
            let enc_wrong_token = server_pub.pkcs1v15_encrypt(&wrong_token).unwrap();
            let mut resp = a05777mc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_byte_array(&enc_wrong_token);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            let (id, payload) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(id, 0x00);
            payload
        };

        let token_short_ct_payload = {
            let (mut stream, server_pub, _verify_token) =
                start_login_769(addr, "TokShortCt").await;
            let enc_secret = server_pub.pkcs1v15_encrypt(&[0x42u8; 16]).unwrap();
            let mut resp = a05777mc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_byte_array(&[0xAAu8; 12]);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            let (id, payload) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(id, 0x00);
            payload
        };

        assert_eq!(
            token_bad_padding_payload, token_wrong_value_payload,
            "bad PKCS#1 padding and wrong verify_token must emit byte-identical LoginDisconnect"
        );
        assert_eq!(
            token_short_ct_payload, token_wrong_value_payload,
            "short malformed token ciphertext and wrong verify_token must emit byte-identical LoginDisconnect"
        );
        assert_eq!(verify_calls.load(Ordering::SeqCst), 0);

        // Part 2: shared_secret Oracle #2 (RFC 5246 §7.4.7.1 Implicit Rejection) —
        // bad padding, valid-padding len=15, valid-padding len=32, and valid-padding random 16B
        // MUST ALL invoke verify_session AND emit encrypted LoginDisconnect of identical wire length!
        async fn send_secret_ct_read_raw(
            addr: SocketAddr,
            name: &str,
            make_secret_ct: impl FnOnce(&PublicKey) -> Vec<u8>,
        ) -> Vec<u8> {
            let (mut stream, server_pub, verify_token) = start_login_769(addr, name).await;
            let enc_secret = make_secret_ct(&server_pub);
            let enc_token = server_pub.pkcs1v15_encrypt(&verify_token).unwrap();
            let mut resp = a05777mc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_byte_array(&enc_token);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            let mut tcp = stream.into_inner();
            let mut wire = Vec::new();
            tokio::time::timeout(Duration::from_secs(5), tcp.read_to_end(&mut wire))
                .await
                .unwrap()
                .unwrap();
            wire
        }

        let rand_secret = [0x99u8; 16];
        let wire_random_16 = send_secret_ct_read_raw(addr, "SecRand16", |pk| {
            pk.pkcs1v15_encrypt(&rand_secret).unwrap()
        })
        .await;
        assert_eq!(verify_calls.load(Ordering::SeqCst), 1);
        assert!(!wire_random_16.is_empty());

        // Decrypt the random-16-byte response to confirm it is an encrypted 0x00 LoginDisconnect
        let mut dec_codec = PacketCodec::new();
        dec_codec.enable_encryption(&rand_secret);
        let mut dec_buf = BytesMut::from(wire_random_16.as_slice());
        dec_codec.decrypt_in_place(&mut dec_buf);
        let (disc_id, disc_payload) = dec_codec
            .try_decode_frame(&mut dec_buf)
            .unwrap()
            .expect("expected complete encrypted LoginDisconnect frame");
        assert_eq!(disc_id, 0x00);
        let reason = PacketReader::new(&disc_payload).read_string().unwrap();
        assert!(
            reason.contains("正版会话验证失败，请重启正版客户端后重试"),
            "unexpected auth-failure disconnect reason: {reason}"
        );

        let wire_len_15 = send_secret_ct_read_raw(addr, "SecLen15", |pk| {
            pk.pkcs1v15_encrypt(&[0x11u8; 15]).unwrap()
        })
        .await;
        assert_eq!(verify_calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            wire_len_15.len(),
            wire_random_16.len(),
            "valid-padding 15-byte secret must produce identical encrypted wire length as random 16-byte secret"
        );

        let wire_len_32 = send_secret_ct_read_raw(addr, "SecLen32", |pk| {
            pk.pkcs1v15_encrypt(&[0x22u8; 32]).unwrap()
        })
        .await;
        assert_eq!(verify_calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            wire_len_32.len(),
            wire_random_16.len(),
            "valid-padding 32-byte secret must produce identical encrypted wire length as random 16-byte secret"
        );

        let wire_bad_pad = send_secret_ct_read_raw(addr, "SecBadPad", |pk| {
            let mut ct = pk.pkcs1v15_encrypt(&[0x33u8; 16]).unwrap();
            ct[0] &= 0x7F; // guarantee c < n so RSA decryption exercises bad PKCS#1 v1.5 padding
            ct[127] ^= 0xFF;
            ct
        })
        .await;
        assert_eq!(verify_calls.load(Ordering::SeqCst), 4);
        assert_eq!(
            wire_bad_pad.len(),
            wire_random_16.len(),
            "bad PKCS#1 padding in shared_secret must produce identical encrypted wire length as random 16-byte secret"
        );

        running.shutdown();
        running.wait_stopped().await;

        // Part 3: 2-Query Replay Indistinguishability Test against MojangSessionVerifier
        // (mock HTTP 204): every ciphertext class sent TWICE across independent TCP connections
        // must produce (a) the exact same wire length across all 5 classes AND (b) byte-for-byte
        // identical encrypted wire frames (`wire_1 == wire_2`), eliminating the 2-query
        // Bleichenbacher distinguisher when AES-128-CFB8 has no server nonce.
        let mock_http = TcpListener::bind("127.0.0.1:0").unwrap();
        let mock_addr = mock_http.local_addr().unwrap();
        let captured_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_bg = Arc::clone(&captured_paths);

        let http_thread = std::thread::spawn(move || {
            for _ in 0..10 {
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
                let path = req_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                captured_bg.lock().unwrap().push(path);
                let resp = "HTTP/1.1 204 No Content\r\nContent-Type: application/json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            }
        });

        let mut mojang_cfg = ServerConfig::default();
        mojang_cfg.network.bind_address = "127.0.0.1:0".to_string();
        mojang_cfg.network.online_mode = true;
        mojang_cfg.network.compression_threshold = -1;
        mojang_cfg.plugins.enabled = false;
        let verifier = MojangSessionVerifier::with_endpoint(
            format!("http://{mock_addr}/session/minecraft/hasJoined"),
            false,
        );
        let running_mojang = ServerBuilder::new(mojang_cfg)
            .with_auth_provider(Arc::new(verifier))
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let mojang_addr = running_mojang.local_addr();
        let mojang_server_pub = PublicKey::from_public_key_der(
            running_mojang
                .server_inner_for_test()
                .rsa_keypair
                .public_key_der(),
        )
        .unwrap();

        let replay_cases: [(&str, Vec<u8>); 5] = [
            (
                "Replay16",
                mojang_server_pub.pkcs1v15_encrypt(&[0x99u8; 16]).unwrap(),
            ),
            (
                "Replay15",
                mojang_server_pub.pkcs1v15_encrypt(&[0x11u8; 15]).unwrap(),
            ),
            (
                "Replay32",
                mojang_server_pub.pkcs1v15_encrypt(&[0x22u8; 32]).unwrap(),
            ),
            (
                "ReplayBad",
                {
                    let mut ct = mojang_server_pub.pkcs1v15_encrypt(&[0x33u8; 16]).unwrap();
                    ct[0] &= 0x7F; // guarantee c < n so RSA decryption exercises bad PKCS#1 v1.5 padding
                    ct[127] ^= 0xFF;
                    ct
                },
            ),
            ("Replay64", vec![0x77u8; 64]),
        ];

        let mut class_wires: Vec<(&str, Vec<u8>)> = Vec::with_capacity(replay_cases.len());
        for (label, ct) in &replay_cases {
            let wire_1 =
                send_secret_ct_read_raw(mojang_addr, &format!("{label}A"), |_| ct.clone()).await;
            let wire_2 =
                send_secret_ct_read_raw(mojang_addr, &format!("{label}B"), |_| ct.clone()).await;
            assert_eq!(
                wire_1.len(),
                wire_random_16.len(),
                "{label}: encrypted LoginDisconnect wire length must match valid 16B class"
            );
            assert_eq!(
                wire_1, wire_2,
                "{label}: replaying identical ciphertext across connections must produce byte-identical encrypted wire frames (no 2-query Bleichenbacher distinguisher)"
            );
            class_wires.push((*label, wire_1));
        }

        // Distinct ciphertext classes must derive independent encryption keys (distinct wire bytes).
        for (i, (label_i, wire_i)) in class_wires.iter().enumerate() {
            for (label_j, wire_j) in &class_wires[(i + 1)..] {
                assert_ne!(
                    wire_i, wire_j,
                    "distinct ciphertext classes {label_i} and {label_j} must not reuse the same AES key"
                );
            }
        }

        http_thread.join().unwrap();
        assert_eq!(
            captured_paths.lock().unwrap().len(),
            10,
            "every single query across all 5 ciphertext classes must reach Mojang hasJoined"
        );
        assert_eq!(
            running_mojang.server_inner_for_test().online_player_count(),
            0
        );

        running_mojang.shutdown();
        running_mojang.wait_stopped().await;
    }

    #[tokio::test]
    async fn v02_protocol_760_profile_public_key_uuid_binding() {
        use crate::auth::{
            base64_encode_mime_76, sha256, MojangSessionVerifier, RsaOsRng, SessionVerifier,
            SHA1_PKCS1_PREFIX, SHA256_PKCS1_PREFIX,
        };
        use crate::server::ServerBuilder;
        use rsa::pkcs8::{DecodePublicKey, EncodePublicKey};
        use rsa::{Pkcs1v15Sign, PrivateKey, PublicKey};
        use a05777mc_types::ServerConfig;
        use sha1::{Digest, Sha1};

        let mut rng = RsaOsRng;
        let root_priv = PrivateKey::new(&mut rng, 1024).unwrap();
        let victim_a_priv = PrivateKey::new(&mut rng, 1024).unwrap();
        let victim_b_priv = PrivateKey::new(&mut rng, 1024).unwrap();
        let victim_759_priv = PrivateKey::new(&mut rng, 1024).unwrap();

        let victim_a_pub_der = victim_a_priv
            .to_public_key()
            .to_public_key_der()
            .unwrap()
            .into_vec();
        let victim_b_pub_der = victim_b_priv
            .to_public_key()
            .to_public_key_der()
            .unwrap()
            .into_vec();
        let victim_759_pub_der = victim_759_priv
            .to_public_key()
            .to_public_key_der()
            .unwrap()
            .into_vec();

        let victim_a_uuid =
            Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap();
        let victim_b_uuid =
            Uuid::parse_str("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee").unwrap();
        let victim_759_uuid =
            Uuid::parse_str("99999999-8888-7777-6666-555555555555").unwrap();
        let no_pk_760_uuid =
            Uuid::parse_str("77777777-6666-5555-4444-333333333333").unwrap();

        let sha1_scheme = || Pkcs1v15Sign {
            hash_len: Some(20),
            prefix: SHA1_PKCS1_PREFIX.to_vec().into_boxed_slice(),
        };
        let sha256_scheme = || Pkcs1v15Sign {
            hash_len: Some(32),
            prefix: SHA256_PKCS1_PREFIX.to_vec().into_boxed_slice(),
        };

        let future_ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64
            + 3_600_000;

        let sign_v2_cert = |uuid: Uuid, pub_der: &[u8]| -> Vec<u8> {
            let mut msg = Vec::with_capacity(16 + 8 + pub_der.len());
            msg.extend_from_slice(uuid.as_bytes());
            msg.extend_from_slice(&future_ts_ms.to_be_bytes());
            msg.extend_from_slice(pub_der);
            root_priv
                .sign(sha1_scheme(), &Sha1::digest(&msg))
                .unwrap()
        };
        let cert_a_sig = sign_v2_cert(victim_a_uuid, &victim_a_pub_der);
        let cert_b_sig = sign_v2_cert(victim_b_uuid, &victim_b_pub_der);

        let v1_msg = format!(
            "{}-----BEGIN RSA PUBLIC KEY-----\n{}\n-----END RSA PUBLIC KEY-----\n",
            future_ts_ms,
            base64_encode_mime_76(&victim_759_pub_der)
        );
        let cert_759_sig = root_priv
            .sign(sha1_scheme(), &Sha1::digest(v1_msg.as_bytes()))
            .unwrap();

        struct MockProfileVerifier {
            cert_verifier: MojangSessionVerifier,
            victim_a_uuid: Uuid,
            victim_759_uuid: Uuid,
            no_pk_760_uuid: Uuid,
        }
        #[async_trait::async_trait]
        impl SessionVerifier for MockProfileVerifier {
            fn verify_profile_public_key(
                &self,
                protocol_version: i32,
                client_uuid: Option<Uuid>,
                pk: &a05777mc_protocol::ProfilePublicKey,
            ) -> bool {
                self.cert_verifier
                    .verify_profile_public_key(protocol_version, client_uuid, pk)
            }

            async fn verify_session(
                &self,
                username: &str,
                _server_hash: &str,
                _client_ip: Option<std::net::IpAddr>,
            ) -> anyhow::Result<GameProfile> {
                let uuid = match username {
                    "User759" => self.victim_759_uuid,
                    "NoPk760" => self.no_pk_760_uuid,
                    _ => self.victim_a_uuid,
                };
                Ok(GameProfile {
                    uuid,
                    name: username.to_string(),
                    properties: Vec::new(),
                })
            }
        }

        let verifier = MockProfileVerifier {
            cert_verifier: MojangSessionVerifier::new()
                .with_certificate_keys(vec![root_priv.to_public_key()]),
            victim_a_uuid,
            victim_759_uuid,
            no_pk_760_uuid,
        };

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = true;
        cfg.network.compression_threshold = -1;
        cfg.plugins.enabled = false;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .with_auth_provider(Arc::new(verifier))
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();

        // Case 1: Protocol 760 SignedSalt with MATCHING client_uuid == verified_profile.uuid -> SUCCEEDS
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

            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_string("VictimA");
            w.write_bool(true);
            w.write_i64(future_ts_ms);
            w.write_byte_array(&victim_a_pub_der);
            w.write_byte_array(&cert_a_sig);
            w.write_bool(true);
            w.write_uuid(&victim_a_uuid);
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let _server_id = r.read_string().unwrap();
            let server_pub = PublicKey::from_public_key_der(&r.read_byte_array().unwrap()).unwrap();
            let verify_token = r.read_byte_array().unwrap();

            let shared_secret = [0x41u8; 16];
            let enc_secret = server_pub.pkcs1v15_encrypt(&shared_secret).unwrap();
            let salt: i64 = 0x0102_0304_0506_0708;
            let mut signed_msg = Vec::with_capacity(verify_token.len() + 8);
            signed_msg.extend_from_slice(&verify_token);
            signed_msg.extend_from_slice(&salt.to_be_bytes());
            let sig = victim_a_priv
                .sign(sha256_scheme(), &sha256(&signed_msg))
                .unwrap();

            let mut resp = a05777mc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_bool(false); // SignedSalt
            resp.write_i64(salt);
            resp.write_byte_array(&sig);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            stream.enable_encryption(&shared_secret);

            let (pkt_id, _) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(
                pkt_id, 0x02,
                "protocol 760 SignedSalt with matching UUID must succeed with LoginSuccess"
            );
        }

        // Case 2: Protocol 760 SignedSalt with MISMATCHED client_uuid (VictimB cert, VictimA session) -> REJECTED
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

            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_string("SpoofSalt");
            w.write_bool(true);
            w.write_i64(future_ts_ms);
            w.write_byte_array(&victim_b_pub_der);
            w.write_byte_array(&cert_b_sig);
            w.write_bool(true);
            w.write_uuid(&victim_b_uuid);
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let _server_id = r.read_string().unwrap();
            let server_pub = PublicKey::from_public_key_der(&r.read_byte_array().unwrap()).unwrap();
            let verify_token = r.read_byte_array().unwrap();

            let shared_secret = [0x42u8; 16];
            let enc_secret = server_pub.pkcs1v15_encrypt(&shared_secret).unwrap();
            let salt: i64 = 0x1122_3344_5566_7788;
            let mut signed_msg = Vec::with_capacity(verify_token.len() + 8);
            signed_msg.extend_from_slice(&verify_token);
            signed_msg.extend_from_slice(&salt.to_be_bytes());
            let sig = victim_b_priv
                .sign(sha256_scheme(), &sha256(&signed_msg))
                .unwrap();

            let mut resp = a05777mc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_bool(false); // SignedSalt
            resp.write_i64(salt);
            resp.write_byte_array(&sig);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            stream.enable_encryption(&shared_secret);

            let (disc_id, disc_payload) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(
                disc_id, 0x00,
                "protocol 760 SignedSalt with mismatched UUID must be rejected with LoginDisconnect"
            );
            let reason = PacketReader::new(&disc_payload).read_string().unwrap();
            assert!(reason.contains("UUID"), "unexpected disconnect reason: {reason}");
        }

        // Case 3: Protocol 760 EncryptedToken with MISMATCHED client_uuid + Some(profile_public_key) -> REJECTED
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

            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_string("SpoofTok");
            w.write_bool(true);
            w.write_i64(future_ts_ms);
            w.write_byte_array(&victim_b_pub_der);
            w.write_byte_array(&cert_b_sig);
            w.write_bool(true);
            w.write_uuid(&victim_b_uuid);
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let _server_id = r.read_string().unwrap();
            let server_pub = PublicKey::from_public_key_der(&r.read_byte_array().unwrap()).unwrap();
            let verify_token = r.read_byte_array().unwrap();

            let shared_secret = [0x43u8; 16];
            let enc_secret = server_pub.pkcs1v15_encrypt(&shared_secret).unwrap();
            let enc_token = server_pub.pkcs1v15_encrypt(&verify_token).unwrap();

            let mut resp = a05777mc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_bool(true); // EncryptedToken
            resp.write_byte_array(&enc_token);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            stream.enable_encryption(&shared_secret);

            let (disc_id, disc_payload) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(
                disc_id, 0x00,
                "protocol 760 EncryptedToken with mismatched UUID + ProfilePublicKey must be rejected"
            );
            let reason = PacketReader::new(&disc_payload).read_string().unwrap();
            assert!(reason.contains("UUID"), "unexpected disconnect reason: {reason}");
        }

        // Case 4: Protocol 759 SignedSalt (no client_uuid in LoginStart, V1 cert) -> SUCCEEDS
        {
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

            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_string("User759");
            w.write_bool(true);
            w.write_i64(future_ts_ms);
            w.write_byte_array(&victim_759_pub_der);
            w.write_byte_array(&cert_759_sig);
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let _server_id = r.read_string().unwrap();
            let server_pub = PublicKey::from_public_key_der(&r.read_byte_array().unwrap()).unwrap();
            let verify_token = r.read_byte_array().unwrap();

            let shared_secret = [0x44u8; 16];
            let enc_secret = server_pub.pkcs1v15_encrypt(&shared_secret).unwrap();
            let salt: i64 = 0x5566_7788_1122_3344;
            let mut signed_msg = Vec::with_capacity(verify_token.len() + 8);
            signed_msg.extend_from_slice(&verify_token);
            signed_msg.extend_from_slice(&salt.to_be_bytes());
            let sig = victim_759_priv
                .sign(sha256_scheme(), &sha256(&signed_msg))
                .unwrap();

            let mut resp = a05777mc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_bool(false); // SignedSalt
            resp.write_i64(salt);
            resp.write_byte_array(&sig);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            stream.enable_encryption(&shared_secret);

            let (pkt_id, _) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(
                pkt_id, 0x02,
                "protocol 759 SignedSalt without client_uuid must continue to succeed"
            );
        }

        // Case 5: Protocol 760 EncryptedToken with client_uuid = None + Some(profile_public_key) -> REJECTED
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

            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_string("NoUuid760");
            w.write_bool(true); // has_sig = true -> Some(pk)
            w.write_i64(future_ts_ms);
            w.write_byte_array(&victim_a_pub_der);
            w.write_byte_array(&cert_a_sig);
            w.write_bool(false); // has_uuid = false -> client_uuid = None
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let _server_id = r.read_string().unwrap();
            let server_pub = PublicKey::from_public_key_der(&r.read_byte_array().unwrap()).unwrap();
            let verify_token = r.read_byte_array().unwrap();

            let shared_secret = [0x45u8; 16];
            let enc_secret = server_pub.pkcs1v15_encrypt(&shared_secret).unwrap();
            let enc_token = server_pub.pkcs1v15_encrypt(&verify_token).unwrap();

            let mut resp = a05777mc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_bool(true); // EncryptedToken
            resp.write_byte_array(&enc_token);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            stream.enable_encryption(&shared_secret);

            let (disc_id, disc_payload) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(
                disc_id, 0x00,
                "protocol 760 with client_uuid=None + Some(profile_public_key) must be rejected"
            );
            let reason = PacketReader::new(&disc_payload).read_string().unwrap();
            assert!(reason.contains("UUID"), "unexpected disconnect reason: {reason}");
        }

        // Case 6: Protocol 760 with profile_public_key = None (client_uuid = None) -> ACCEPTED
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

            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_string("NoPk760");
            w.write_bool(false); // has_sig = false -> profile_public_key = None
            w.write_bool(false); // has_uuid = false -> client_uuid = None
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (req_id, req_payload) = stream.read_raw_packet().await.unwrap();
            assert_eq!(req_id, 0x01);
            let mut r = PacketReader::new(&req_payload);
            let _server_id = r.read_string().unwrap();
            let server_pub = PublicKey::from_public_key_der(&r.read_byte_array().unwrap()).unwrap();
            let verify_token = r.read_byte_array().unwrap();

            let shared_secret = [0x46u8; 16];
            let enc_secret = server_pub.pkcs1v15_encrypt(&shared_secret).unwrap();
            let enc_token = server_pub.pkcs1v15_encrypt(&verify_token).unwrap();

            let mut resp = a05777mc_protocol::PacketWriter::new();
            resp.write_byte_array(&enc_secret);
            resp.write_bool(true); // EncryptedToken
            resp.write_byte_array(&enc_token);
            stream.write_raw_packet(0x01, resp.as_slice()).await.unwrap();
            stream.enable_encryption(&shared_secret);

            let (pkt_id, _) =
                tokio::time::timeout(Duration::from_secs(5), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(
                pkt_id, 0x02,
                "protocol 760 without ProfilePublicKey must be accepted with LoginSuccess"
            );
        }

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn v04_play_pps_limiter_and_handshake_timeout() {
        use crate::server::ServerBuilder;
        use a05777mc_types::ServerConfig;
        use tokio::io::AsyncReadExt;

        // 1. Unit-test PlayPpsLimiter token bucket math
        assert!(PlayPpsLimiter::new(0).is_none());
        let mut limiter = PlayPpsLimiter::new(10).unwrap();
        let t0 = limiter.last_refill;
        for _ in 0..20 {
            assert!(limiter.allow(t0), "burst=20 should allow first 20 packets");
        }
        assert!(!limiter.allow(t0), "21st packet at t0 must be rejected");
        let t1 = t0 + Duration::from_millis(100);
        assert!(limiter.allow(t1), "100ms at 10 PPS refills 1 token");
        assert!(!limiter.allow(t1));
        let t2 = t1 + Duration::from_secs(10);
        for _ in 0..20 {
            assert!(limiter.allow(t2), "refill must cap at burst=20");
        }
        assert!(!limiter.allow(t2));

        // 2. Real TCP test: V-04.1 handshake_timeout_secs=1 closes stalled connections quickly,
        //    and V-04.2 max_play_packets_per_sec=20 kicks flooding Play clients cleanly.
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.network.compression_threshold = -1;
        cfg.network.read_timeout_secs = 30;
        cfg.network.handshake_timeout_secs = 1;
        cfg.network.max_play_packets_per_sec = 20;
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = false;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();

        // 2a. Stalled Handshake closes in ~1s (well under 30s read_timeout_secs)
        {
            let mut tcp = TcpStream::connect(addr).await.unwrap();
            let mut buf = [0u8; 16];
            let n = tokio::time::timeout(Duration::from_secs(3), tcp.read(&mut buf))
                .await
                .expect("stalled handshake must time out under handshake_timeout_secs=1")
                .unwrap();
            assert_eq!(n, 0, "server must close stalled Handshake TCP connection");
        }

        // 2b. Stalled Status Request closes in ~1s
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 47,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Status,
                })
                .await
                .unwrap();
            let mut tcp = stream.into_inner();
            let mut buf = [0u8; 16];
            let n = tokio::time::timeout(Duration::from_secs(3), tcp.read(&mut buf))
                .await
                .expect("stalled Status Request must time out under handshake_timeout_secs=1")
                .unwrap();
            assert_eq!(n, 0, "server must close stalled Status TCP connection");
        }

        // 2c. Play-phase PPS flood (> 40 burst at 20 PPS) triggers PlayClientbound::Disconnect
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 47,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();
            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_string("FloodBot");
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            // Wait for LoginSuccess (0x02) then Play PlayerListHeaderAndFooter (0x47)
            let (succ_id, _) = stream.read_raw_packet().await.unwrap();
            assert_eq!(succ_id, 0x02);
            loop {
                let (pid, _) =
                    tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                        .await
                        .unwrap()
                        .unwrap();
                if pid == 0x47 {
                    break;
                }
            }

            // Flood 80 tiny 1.8.9 `0x03 Player` packets in a single burst (> 40 burst)
            for _ in 0..80 {
                stream.buffer_raw_packet(0x03, &[1u8]).unwrap();
            }
            let _ = stream.flush_pending_writes().await;

            let mut saw_rate_disconnect = false;
            for _ in 0..128 {
                match tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet()).await {
                    Ok(Ok((0x40, payload))) => {
                        let reason = PacketReader::new(&payload).read_string().unwrap();
                        assert!(
                            reason.contains("发送数据包过于频繁"),
                            "unexpected rate-limit disconnect reason: {reason}"
                        );
                        saw_rate_disconnect = true;
                        break;
                    }
                    Ok(Ok(_)) => continue,
                    _ => break,
                }
            }
            assert!(
                saw_rate_disconnect,
                "flooding Play client must receive PlayClientbound::Disconnect (0x40)"
            );
        }

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn v04_slowloris_login_timeout_and_config_phase_packet_cap() {
        use crate::server::ServerBuilder;
        use a05777mc_types::ServerConfig;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.network.compression_threshold = -1;
        cfg.network.read_timeout_secs = 30;
        cfg.network.handshake_timeout_secs = 1;
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = false;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();

        // 1. V-04.1 Slowloris Login: sending a minimal 7-byte Handshake(next_state=Login) and
        //    stalling on LoginStart must time out in handshake_timeout (~1s), NOT read_timeout_secs (30s).
        {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 47,
                    server_address: String::new(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();

            let started = Instant::now();
            let (disc_id, disc_payload) =
                tokio::time::timeout(Duration::from_secs(4), stream.read_raw_packet())
                    .await
                    .expect("stalled LoginStart must time out under handshake_timeout_secs=1, not read_timeout_secs=30")
                    .unwrap();
            assert_eq!(disc_id, 0x00, "stalled LoginStart must send LoginDisconnect");
            assert!(
                started.elapsed() < Duration::from_secs(4),
                "LoginStart timeout took too long: {:?}",
                started.elapsed()
            );
            let reason = PacketReader::new(&disc_payload).read_string().unwrap();
            assert!(
                reason.contains("登录握手超时"),
                "unexpected slowloris login timeout reason: {reason}"
            );
        }

        // Helper to reach Stage-1 Configuration on 1.21.4 (769)
        let ver = ProtocolVersion::V1_21_4;
        async fn enter_stage1_cfg(
            addr: SocketAddr,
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
            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_string(name);
            w.write_uuid(&Uuid::new_v4());
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();
            let (succ_id, _) = stream.read_raw_packet().await.unwrap();
            assert_eq!(succ_id, 0x02);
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

        // 2. V-04.1 Config-phase packet cap (Stage 1): flooding > 64 packets disconnects cleanly
        {
            let mut stream = enter_stage1_cfg(addr, "CfgFloodS1", ver).await;
            for i in 0..70 {
                let (pid, ppayload) = ConfigServerbound::Pong { id: i }.encode(ver);
                stream.buffer_raw_packet(pid, &ppayload).unwrap();
            }
            let _ = stream.flush_pending_writes().await;

            let (cid, cpayload) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .expect("config-phase packet flooder must be disconnected promptly")
                    .unwrap();
            match ConfigClientbound::decode(cid, &cpayload, ver).unwrap() {
                ConfigClientbound::Disconnect { reason } => {
                    let plain = reason.to_plain_text();
                    assert!(
                        plain.contains("配置阶段数据包过多"),
                        "unexpected Stage-1 config flood disconnect reason: {plain}"
                    );
                }
                other => panic!("expected ConfigClientbound::Disconnect, got {other:?}"),
            }
        }

        // 3. V-04.1 Config-phase packet cap (combined Stage 1 + Stage 2): 30 + KnownPacks + 40 > 64 disconnects cleanly
        {
            let mut stream = enter_stage1_cfg(addr, "CfgFloodS2", ver).await;
            for i in 0..30 {
                let (pid, ppayload) = ConfigServerbound::Pong { id: i }.encode(ver);
                stream.buffer_raw_packet(pid, &ppayload).unwrap();
            }
            let (kp_id, kp_payload) =
                ConfigServerbound::ServerboundKnownPacks { packs: Vec::new() }.encode(ver);
            stream.buffer_raw_packet(kp_id, &kp_payload).unwrap();
            stream.flush_pending_writes().await.unwrap();

            // Drain Stage-2 packets until FinishConfiguration
            loop {
                let (cid, cpayload) =
                    tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                        .await
                        .unwrap()
                        .unwrap();
                if matches!(
                    ConfigClientbound::decode(cid, &cpayload, ver).unwrap(),
                    ConfigClientbound::FinishConfiguration
                ) {
                    break;
                }
            }

            // Send 40 more Pong packets in Stage 2 (total 31 + 40 = 71 > 64)
            for i in 0..40 {
                let (pid, ppayload) = ConfigServerbound::Pong { id: 100 + i }.encode(ver);
                stream.buffer_raw_packet(pid, &ppayload).unwrap();
            }
            let _ = stream.flush_pending_writes().await;

            let (cid, cpayload) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .expect("cross-stage config-phase flooder must be disconnected promptly")
                    .unwrap();
            match ConfigClientbound::decode(cid, &cpayload, ver).unwrap() {
                ConfigClientbound::Disconnect { reason } => {
                    let plain = reason.to_plain_text();
                    assert!(
                        plain.contains("配置阶段数据包过多"),
                        "unexpected Stage-2 config flood disconnect reason: {plain}"
                    );
                }
                other => panic!("expected ConfigClientbound::Disconnect, got {other:?}"),
            }
        }

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn status_cumulative_deadline_and_normal_ping_pong() {
        use crate::server::ServerBuilder;
        use a05777mc_plugin::EventPriority;
        use a05777mc_types::ServerConfig;
        use std::sync::atomic::AtomicBool;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.network.compression_threshold = -1;
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = false;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let server_inner = running.server_inner_for_test();

        let delay_ping_event = Arc::new(AtomicBool::new(false));
        let ping_event_ran = Arc::new(AtomicBool::new(false));
        {
            let delay_flag = Arc::clone(&delay_ping_event);
            let ran_flag = Arc::clone(&ping_event_ran);
            running.plugin_events().register::<ServerPingEvent, _>(
                "test-status-cumulative-deadline",
                EventPriority::Normal,
                move |_ev| {
                    if delay_flag.load(Ordering::Acquire) {
                        ran_flag.store(true, Ordering::Release);
                        std::thread::sleep(Duration::from_millis(700));
                    }
                },
            );
        }

        // 1. Positive regression: normal Status Request -> Response -> Ping -> Pong completes cleanly.
        {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let listen_addr = listener.local_addr().unwrap();
            let (client_tcp, accepted) =
                tokio::join!(TcpStream::connect(listen_addr), listener.accept());
            let mut client = MinecraftStream::new(client_tcp.unwrap());
            let (server_tcp, peer) = accepted.unwrap();

            let srv = Arc::clone(&server_inner);
            let server_task = tokio::spawn(async move {
                handle_status(
                    srv,
                    MinecraftStream::new(server_tcp),
                    peer,
                    47,
                    Duration::from_secs(2),
                )
                .await
            });

            client
                .write_packet(&StatusServerbound::Request)
                .await
                .unwrap();
            let StatusClientbound::Response { json_response } = tokio::time::timeout(
                Duration::from_secs(2),
                client.read_packet::<StatusClientbound>(),
            )
            .await
            .unwrap()
            .unwrap() else {
                panic!("expected StatusClientbound::Response");
            };
            let parsed = StatusResponse::from_json(&json_response).unwrap();
            assert_eq!(parsed.version.protocol, 47);

            let ping_payload = 0x0123_4567_89AB_CDEF_i64;
            client
                .write_packet(&StatusServerbound::Ping {
                    payload: ping_payload,
                })
                .await
                .unwrap();
            let StatusClientbound::Pong { payload } = tokio::time::timeout(
                Duration::from_secs(2),
                client.read_packet::<StatusClientbound>(),
            )
            .await
            .unwrap()
            .unwrap() else {
                panic!("expected StatusClientbound::Pong");
            };
            assert_eq!(payload, ping_payload);
            server_task.await.unwrap().unwrap();
        }

        // 2. Zero timeout fails immediately when status_deadline is already reached.
        {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let listen_addr = listener.local_addr().unwrap();
            let (client_tcp, accepted) =
                tokio::join!(TcpStream::connect(listen_addr), listener.accept());
            let _client_tcp = client_tcp.unwrap();
            let (server_tcp, peer) = accepted.unwrap();
            let res = handle_status(
                Arc::clone(&server_inner),
                MinecraftStream::new(server_tcp),
                peer,
                47,
                Duration::ZERO,
            )
            .await;
            assert!(
                res.is_err(),
                "zero status deadline must fail cleanly with timeout"
            );
        }

        // 3. Cumulative status_deadline (`2 * handshake_timeout`) enforced across steps:
        //    Step 1 takes ~150ms (< 400ms per-step cap), ServerPingEvent takes 700ms -> total >= 850ms
        //    exceeds 800ms cumulative deadline so Step 2 must time out instead of getting a fresh 400ms.
        {
            delay_ping_event.store(true, Ordering::Release);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let listen_addr = listener.local_addr().unwrap();
            let (client_tcp, accepted) =
                tokio::join!(TcpStream::connect(listen_addr), listener.accept());
            let mut client = MinecraftStream::new(client_tcp.unwrap());
            let (server_tcp, peer) = accepted.unwrap();

            let srv = Arc::clone(&server_inner);
            let server_task = tokio::spawn(async move {
                handle_status(
                    srv,
                    MinecraftStream::new(server_tcp),
                    peer,
                    47,
                    Duration::from_millis(400),
                )
                .await
            });

            tokio::time::sleep(Duration::from_millis(150)).await;
            client
                .write_packet(&StatusServerbound::Request)
                .await
                .unwrap();

            let server_res = tokio::time::timeout(Duration::from_secs(3), server_task)
                .await
                .expect("handle_status must complete promptly on cumulative deadline")
                .unwrap();
            assert!(
                ping_event_ran.load(Ordering::Acquire),
                "Step 1 must succeed and run ServerPingEvent before cumulative deadline triggers at Step 2"
            );
            assert!(
                server_res.is_err(),
                "handle_status must fail when cumulative status_deadline expires before Step 2"
            );
            let read_res = tokio::time::timeout(
                Duration::from_secs(1),
                client.read_packet::<StatusClientbound>(),
            )
            .await
            .unwrap();
            assert!(
                read_res.is_err(),
                "expired cumulative status_deadline must close stream without sending StatusResponse"
            );
        }

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn legacy_1_8_9_promote_ban_sends_only_login_disconnect_and_join_kick_stays_symmetric() {
        use crate::server::ServerBuilder;
        use a05777mc_plugin::EventPriority;
        use a05777mc_types::{offline_uuid, ServerConfig};
        use std::sync::atomic::AtomicBool;

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.network.compression_threshold = 256;
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = false;
        cfg.world.view_distance = 3;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();
        let handle = running.server_handle();

        let join_events: Arc<parking_lot::Mutex<Vec<Uuid>>> =
            Arc::new(parking_lot::Mutex::new(Vec::new()));
        let quit_events: Arc<parking_lot::Mutex<Vec<Uuid>>> =
            Arc::new(parking_lot::Mutex::new(Vec::new()));
        {
            let joins = Arc::clone(&join_events);
            let kick_handle = Arc::clone(&handle);
            running.plugin_events().register::<PlayerJoinEvent, _>(
                "test-legacy-join-lifecycle",
                EventPriority::Normal,
                move |ev| {
                    joins.lock().push(ev.uuid);
                    if ev.username == "JoinKick189" {
                        let _ = kick_handle.kick_player(
                            ev.uuid,
                            ChatComponent::from_legacy_str("§cKicked in PlayerJoinEvent"),
                        );
                    }
                },
            );
            let quits = Arc::clone(&quit_events);
            running.plugin_events().register::<PlayerQuitEvent, _>(
                "test-legacy-quit-lifecycle",
                EventPriority::Normal,
                move |ev| {
                    quits.lock().push(ev.uuid);
                },
            );
        }

        // 1. Online witness joins on 1.8.9 so existing_players (TabList) is non-empty.
        let witness_uuid = offline_uuid("OnlineWitness");
        let witness_stream = {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 47,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();
            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_string("OnlineWitness");
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            loop {
                let (id, payload) =
                    tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                        .await
                        .unwrap()
                        .unwrap();
                if id == 0x03 {
                    let threshold = PacketReader::new(&payload).read_varint().unwrap();
                    stream.set_compression(threshold);
                } else {
                    assert_eq!(id, 0x02, "witness must receive LoginSuccess (0x02)");
                    break;
                }
            }
            let mut saw_join_game = false;
            loop {
                let (pid, _) =
                    tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                        .await
                        .unwrap()
                        .unwrap();
                if pid == 0x01 {
                    saw_join_game = true;
                }
                if pid == 0x47 {
                    break;
                }
            }
            assert!(saw_join_game, "witness must receive JoinGame (0x01)");
            assert!(
                handle.get_player(witness_uuid).is_some(),
                "witness must be visible in server.players once LoginSuccess/HeaderAndFooter arrives"
            );
            stream
        };

        // 2. `< 1.20.2` (1.8.9) player banned right before `login_reservation.promote(...)`
        //    must receive ONLY `LoginClientbound::Disconnect (0x00)` (after optional SetCompression)
        //    and NEVER `LoginSuccess (0x02)` or `JoinGame (0x01)` or any Play/Chunk/TabList packet.
        {
            struct HookGuard;
            impl Drop for HookGuard {
                fn drop(&mut self) {
                    *TEST_BEFORE_PROMOTE_HOOK.lock() = None;
                }
            }

            let banned_uuid = offline_uuid("PromoteBan189");
            let hook_fired = Arc::new(AtomicBool::new(false));
            let hook_fired_clone = Arc::clone(&hook_fired);
            *TEST_BEFORE_PROMOTE_HOOK.lock() =
                Some(Arc::new(move |srv: &ServerInner, uuid: Uuid| {
                    if uuid == banned_uuid {
                        hook_fired_clone.store(true, Ordering::Release);
                        srv.ban_player(
                            Some(uuid),
                            Some("PromoteBan189"),
                            "§cBanned at promote!",
                            "test",
                        );
                    }
                }));
            let _hook_guard = HookGuard;

            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 47,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();
            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_string("PromoteBan189");
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            let (first_id, first_payload) = loop {
                let (id, payload) =
                    tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                        .await
                        .expect("banned client must receive LoginDisconnect promptly")
                        .unwrap();
                if id == 0x03 {
                    let threshold = PacketReader::new(&payload).read_varint().unwrap();
                    stream.set_compression(threshold);
                } else {
                    break (id, payload);
                }
            };
            assert!(
                hook_fired.load(Ordering::Acquire),
                "ban must have been applied right before login_reservation.promote()"
            );
            assert_eq!(
                first_id, 0x00,
                "1.8.9 client rejected at promote() must receive ONLY LoginDisconnect (0x00), never LoginSuccess (0x02) or JoinGame (0x01)"
            );
            let reason = PacketReader::new(&first_payload).read_string().unwrap();
            assert!(
                reason.contains("Banned at promote!"),
                "unexpected promote-ban disconnect reason: {reason}"
            );

            let trailing = tokio::time::timeout(Duration::from_secs(2), stream.read_raw_packet())
                .await
                .expect("server must close TCP immediately after LoginDisconnect");
            assert!(
                trailing.is_err(),
                "no LoginSuccess/JoinGame/ChunkData/TabList packets may follow LoginDisconnect, got {trailing:?}"
            );
            assert!(handle.get_player(banned_uuid).is_none());
            assert!(
                !join_events.lock().contains(&banned_uuid),
                "PlayerJoinEvent must not fire for promote-rejected player"
            );
            assert!(
                !quit_events.lock().contains(&banned_uuid),
                "PlayerQuitEvent must not fire for promote-rejected player"
            );
        }

        // 3. `< 1.20.2` (1.8.9) player kicked synchronously inside `PlayerJoinEvent` must receive
        //    LoginSuccess -> JoinGame -> PlayClientbound::Disconnect cleanly and fire symmetric
        //    PlayerJoinEvent + PlayerQuitEvent (1 each).
        {
            let kicked_uuid = offline_uuid("JoinKick189");
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 47,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();
            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_string("JoinKick189");
            stream.write_raw_packet(0x00, w.as_slice()).await.unwrap();

            loop {
                let (id, payload) =
                    tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                        .await
                        .unwrap()
                        .unwrap();
                if id == 0x03 {
                    let threshold = PacketReader::new(&payload).read_varint().unwrap();
                    stream.set_compression(threshold);
                } else {
                    assert_eq!(id, 0x02, "JoinKick189 must receive LoginSuccess (0x02)");
                    break;
                }
            }

            let mut saw_join_game = false;
            let mut saw_play_disconnect = false;
            for _ in 0..256 {
                match tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet()).await {
                    Ok(Ok((0x01, _))) => saw_join_game = true,
                    Ok(Ok((0x40, payload))) => {
                        let reason = PacketReader::new(&payload).read_string().unwrap();
                        assert!(
                            reason.contains("Kicked in PlayerJoinEvent"),
                            "unexpected join-kick reason: {reason}"
                        );
                        saw_play_disconnect = true;
                        break;
                    }
                    Ok(Ok(_)) => continue,
                    _ => break,
                }
            }
            assert!(
                saw_join_game,
                "JoinKick189 must receive JoinGame before Play Disconnect"
            );
            assert!(
                saw_play_disconnect,
                "JoinKick189 must receive PlayClientbound::Disconnect (0x40)"
            );

            for _ in 0..100 {
                if quit_events.lock().contains(&kicked_uuid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(
                join_events.lock().iter().filter(|&&u| u == kicked_uuid).count(),
                1,
                "PlayerJoinEvent must fire exactly once"
            );
            assert_eq!(
                quit_events.lock().iter().filter(|&&u| u == kicked_uuid).count(),
                1,
                "PlayerQuitEvent must fire symmetrically exactly once"
            );
        }

        // Keep witness connected across both checks above, then shut down cleanly.
        assert!(witness_stream.get_ref().peer_addr().is_ok());
        drop(witness_stream);
        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn wave4a_transaction_ping_bracketing_1_8_9_and_1_21_4_and_disabled() {
        use crate::server::ServerBuilder;
        use a05777mc_protocol::PacketWriter;
        use a05777mc_types::{offline_uuid, ServerConfig};

        // 1. Anticheat enabled: verify initial PingMarker + state-packet TransactionPing bracketing
        //    on both 1.8.9 (ConfirmTransaction 0x32) and 1.21.4 (CommonPing).
        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.network.compression_threshold = -1;
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();
        let inner = running.server_inner_for_test();

        // --- 1a. Minecraft 1.8.9 (Protocol 47) ---
        {
            let uuid = offline_uuid("TxPing189");
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut stream = MinecraftStream::new(tcp);
            stream
                .write_packet(&HandshakingServerbound::Handshake {
                    protocol_version: 47,
                    server_address: "127.0.0.1".to_string(),
                    server_port: addr.port(),
                    next_state: NextState::Login,
                })
                .await
                .unwrap();
            let mut lw = PacketWriter::new();
            lw.write_string("TxPing189");
            stream.write_raw_packet(0x00, lw.as_slice()).await.unwrap();

            let (succ_id, _) = tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(succ_id, 0x02, "expected LoginSuccess on 1.8.9");

            // Read initial Play burst: NO TransactionPing before PlayerListHeaderAndFooter (0x47),
            // then initial TransactionPing (0x32, window=0, action<0, accepted=false) right after!
            let mut saw_join = false;
            let mut saw_tx_before_footer = false;
            let mut saw_footer = false;
            let mut initial_tx_id = None;
            for _ in 0..128 {
                let (pid, payload) =
                    tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                        .await
                        .unwrap()
                        .unwrap();
                if pid == 0x01 {
                    saw_join = true;
                } else if pid == 0x47 {
                    saw_footer = true;
                } else if pid == 0x32 {
                    let mut r = PacketReader::new(&payload);
                    let wid = r.read_i8().unwrap();
                    let act = r.read_i16().unwrap();
                    let acc = r.read_bool().unwrap();
                    if wid == 0 && act < 0 && !acc {
                        if !saw_footer {
                            saw_tx_before_footer = true;
                        } else {
                            initial_tx_id = Some(i32::from(act));
                            break;
                        }
                    }
                }
            }
            assert!(saw_join && saw_footer);
            assert!(
                !saw_tx_before_footer,
                "initial TransactionPing must be buffered AFTER PlayerListHeaderAndFooter"
            );
            let tx0 = initial_tx_id.expect("expected initial PingMarker TransactionPing on 1.8.9");
            assert!(tx0 < 0);

            // Reply with 1.8.9 ConfirmTransaction (0x0F) -> activates tx_tracker!
            let mut pw = PacketWriter::new();
            pw.write_i8(0);
            pw.write_i16(tx0 as i16);
            pw.write_bool(true);
            stream.write_raw_packet(0x0F, pw.as_slice()).await.unwrap();

            for _ in 0..50 {
                if inner.anticheat.has_active_transactions(uuid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                inner.anticheat.has_active_transactions(uuid),
                "1.8.9 TransactionPong must activate TransactionTracker"
            );

            // Queue state packets directly on the player and verify each emits a trailing TransactionPing:
            // EntityVelocity (self), Explosion (non-zero), EntityEffect (self), RemoveEntityEffect (self),
            // PlayerAbilities, ChangeGameState(3), KeepAlive; plus non-self EntityVelocity (no ping).
            let player = inner.player(uuid).expect("player online");
            let self_eid = player.entity_id;
            let other_eid = EntityId(self_eid.0 + 999);
            player.send(PlayClientbound::EntityVelocity {
                entity_id: other_eid,
                velocity_x: 1000,
                velocity_y: 2000,
                velocity_z: 0,
            });
            player.send(PlayClientbound::EntityVelocity {
                entity_id: self_eid,
                velocity_x: 1600,
                velocity_y: 2880,
                velocity_z: 0,
            });
            player.send(PlayClientbound::Explosion {
                x: 0.0,
                y: 4.0,
                z: 0.0,
                radius: 2.0,
                records: Vec::new(),
                player_vx: 0.25,
                player_vy: 0.5,
                player_vz: 0.0,
            });
            player.send(PlayClientbound::EntityEffect {
                entity_id: self_eid,
                effect_id: 1,
                amplifier: 1,
                duration: 200,
                hide_particles: false,
            });
            player.send(PlayClientbound::RemoveEntityEffect {
                entity_id: self_eid,
                effect_id: 1,
            });
            player.send(PlayClientbound::PlayerAbilities(
                PlayerAbilities::from_gamemode(GameMode::Survival),
            ));
            player.send(PlayClientbound::ChangeGameState {
                reason: 3,
                value: 0.0,
            });
            player.send(PlayClientbound::KeepAlive { keep_alive_id: 777 });

            // Read wire sequence: expect 7 trailing TransactionPings (one immediately AFTER each
            // of the 7 self/state packets, and ZERO after other_eid EntityVelocity).
            let mut state_and_tx: Vec<i32> = Vec::new();
            let mut tx_ids: Vec<i32> = Vec::new();
            while tx_ids.len() < 7 {
                let (pid, payload) =
                    tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                        .await
                        .unwrap()
                        .unwrap();
                match pid {
                    0x12 | 0x27 | 0x1D | 0x1E | 0x39 | 0x2B | 0x00 => {
                        state_and_tx.push(pid);
                    }
                    0x32 => {
                        let mut r = PacketReader::new(&payload);
                        let wid = r.read_i8().unwrap();
                        let act = r.read_i16().unwrap();
                        let acc = r.read_bool().unwrap();
                        if wid == 0 && act < 0 && !acc {
                            state_and_tx.push(0x32);
                            tx_ids.push(i32::from(act));
                        }
                    }
                    _ => {}
                }
            }
            assert_eq!(
                state_and_tx,
                vec![
                    0x12, // other_eid velocity (NO trailing 0x32!)
                    0x12, 0x32, // self EntityVelocity + TransactionPing
                    0x27, 0x32, // Explosion + TransactionPing
                    0x1D, 0x32, // EntityEffect + TransactionPing
                    0x1E, 0x32, // RemoveEntityEffect + TransactionPing
                    0x39, 0x32, // PlayerAbilities + TransactionPing
                    0x2B, 0x32, // ChangeGameState(3) + TransactionPing
                    0x00, 0x32, // KeepAlive + TransactionPing
                ]
            );

            // Echo all 7 pongs in FIFO order -> zero BadPackets anomalies!
            for tid in tx_ids {
                let mut pw = PacketWriter::new();
                pw.write_i8(0);
                pw.write_i16(tid as i16);
                pw.write_bool(true);
                stream.write_raw_packet(0x0F, pw.as_slice()).await.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
            assert!(
                inner.anticheat.get_violations(uuid).is_empty(),
                "valid FIFO TransactionPong sequence must produce 0 violations: {:?}",
                inner.anticheat.get_violations(uuid)
            );
        }

        // --- 1b. Minecraft 1.21.4 (Protocol 769) CommonPing / Pong ---
        {
            let ver = ProtocolVersion::V1_21_4;
            let uuid = offline_uuid("TxPing1214");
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
            let mut lw = PacketWriter::new();
            lw.write_string("TxPing1214");
            lw.write_uuid(&uuid);
            stream.write_raw_packet(0x00, lw.as_slice()).await.unwrap();
            let (succ_id, _) = stream.read_raw_packet().await.unwrap();
            assert_eq!(succ_id, 0x02);
            stream
                .write_raw_packet(LoginAcknowledged::packet_id(), &[])
                .await
                .unwrap();
            // Config phase: reply KnownPacks then FinishConfiguration
            loop {
                let (cid, cpayload) = stream.read_raw_packet().await.unwrap();
                match ConfigClientbound::decode(cid, &cpayload, ver).unwrap() {
                    ConfigClientbound::ClientboundKnownPacks { packs } => {
                        let (id, pl) =
                            ConfigServerbound::ServerboundKnownPacks { packs }.encode(ver);
                        stream.write_raw_packet(id, &pl).await.unwrap();
                    }
                    ConfigClientbound::FinishConfiguration => {
                        let (id, pl) =
                            ConfigServerbound::AcknowledgeFinishConfiguration.encode(ver);
                        stream.write_raw_packet(id, &pl).await.unwrap();
                        break;
                    }
                    _ => {}
                }
            }
            let cb = ver.clientbound_ids();
            let sb = ver.serverbound_ids();
            let mut saw_footer = false;
            let mut ping_id = None;
            for _ in 0..128 {
                let (pid, payload) =
                    tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                        .await
                        .unwrap()
                        .unwrap();
                if pid == cb.player_list_header_footer {
                    saw_footer = true;
                } else if pid == cb.ping {
                    assert!(
                        saw_footer,
                        "1.21.4 initial CommonPing must arrive AFTER PlayerListHeaderAndFooter"
                    );
                    let mut r = PacketReader::new(&payload);
                    ping_id = Some(r.read_i32().unwrap());
                    break;
                }
            }
            let tid = ping_id.expect("expected initial 1.21.4 CommonPing");
            assert!(tid < 0);
            stream
                .write_raw_packet(sb.pong, &tid.to_be_bytes())
                .await
                .unwrap();
            for _ in 0..50 {
                if inner.anticheat.has_active_transactions(uuid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                inner.anticheat.has_active_transactions(uuid),
                "1.21.4 Pong must activate TransactionTracker"
            );
        }

        running.shutdown();
        running.wait_stopped().await;

        // 2. Anticheat disabled: ZERO TransactionPing emitted on login or outbound velocity!
        let mut cfg_off = ServerConfig::default();
        cfg_off.network.bind_address = "127.0.0.1:0".to_string();
        cfg_off.network.online_mode = false;
        cfg_off.network.compression_threshold = -1;
        cfg_off.plugins.enabled = false;
        cfg_off.anticheat.enabled = false;
        cfg_off.world.view_distance = 2;
        let running_off = ServerBuilder::new(cfg_off)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr_off = running_off.local_addr();
        let inner_off = running_off.server_inner_for_test();
        let uuid_off = offline_uuid("TxDisabled189");

        let tcp = TcpStream::connect(addr_off).await.unwrap();
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: 47,
                server_address: "127.0.0.1".to_string(),
                server_port: addr_off.port(),
                next_state: NextState::Login,
            })
            .await
            .unwrap();
        let mut lw = PacketWriter::new();
        lw.write_string("TxDisabled189");
        stream.write_raw_packet(0x00, lw.as_slice()).await.unwrap();
        assert_eq!(stream.read_raw_packet().await.unwrap().0, 0x02);
        loop {
            let (pid, _) = stream.read_raw_packet().await.unwrap();
            assert_ne!(pid, 0x32, "anticheat disabled must not emit TransactionPing");
            if pid == 0x47 {
                break;
            }
        }
        let player_off = inner_off.player(uuid_off).unwrap();
        player_off.send(PlayClientbound::EntityVelocity {
            entity_id: player_off.entity_id,
            velocity_x: 1000,
            velocity_y: 2000,
            velocity_z: 0,
        });
        player_off.send(PlayClientbound::KeepAlive { keep_alive_id: 99 });
        let mut saw_ka = false;
        while !saw_ka {
            let (pid, _) = tokio::time::timeout(Duration::from_secs(2), stream.read_raw_packet())
                .await
                .unwrap()
                .unwrap();
            assert_ne!(
                pid, 0x32,
                "anticheat disabled must never bracket outbound packets with TransactionPing"
            );
            if pid == 0x00 {
                saw_ka = true;
            }
        }

        running_off.shutdown();
        running_off.wait_stopped().await;
    }

    #[tokio::test]
    async fn fp_w3_held_slot_respawn_tx_bracketing_and_keepalive_written_timestamp() {
        use crate::server::ServerBuilder;
        use a05777mc_protocol::PacketWriter;
        use a05777mc_types::{offline_uuid, Difficulty, Dimension, ServerConfig};

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.network.compression_threshold = -1;
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        cfg.anticheat.auto_kick_enabled = false;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();
        let inner = running.server_inner_for_test();

        let uuid = offline_uuid("FpW3Proto189");
        let tcp = TcpStream::connect(addr).await.unwrap();
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: 47,
                server_address: "127.0.0.1".to_string(),
                server_port: addr.port(),
                next_state: NextState::Login,
            })
            .await
            .unwrap();
        let mut lw = PacketWriter::new();
        lw.write_string("FpW3Proto189");
        stream.write_raw_packet(0x00, lw.as_slice()).await.unwrap();
        assert_eq!(stream.read_raw_packet().await.unwrap().0, 0x02);

        let mut initial_tx_id = None;
        while initial_tx_id.is_none() {
            let (pid, payload) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            if pid == 0x32 {
                let mut r = PacketReader::new(&payload);
                let wid = r.read_i8().unwrap();
                let act = r.read_i16().unwrap();
                let acc = r.read_bool().unwrap();
                if wid == 0 && act < 0 && !acc {
                    initial_tx_id = Some(act);
                }
            }
        }
        let tx0 = initial_tx_id.unwrap();
        let mut pw = PacketWriter::new();
        pw.write_i8(0);
        pw.write_i16(tx0);
        pw.write_bool(true);
        stream.write_raw_packet(0x0F, pw.as_slice()).await.unwrap();
        for _ in 0..30 {
            if inner.anticheat.has_active_transactions(uuid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(inner.anticheat.has_active_transactions(uuid));

        let player = inner.player(uuid).expect("player online");
        player.send(PlayClientbound::HeldItemChange { slot: 4 });
        player.send(PlayClientbound::Respawn {
            dimension: Dimension::Overworld,
            difficulty: Difficulty::Normal,
            gamemode: GameMode::Survival,
            level_type: "default".to_string(),
        });
        player.send(PlayClientbound::KeepAlive { keep_alive_id: 909 });

        let mut seq = Vec::new();
        let mut tx_ids = Vec::new();
        while tx_ids.len() < 3 {
            let (pid, payload) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            match pid {
                0x09 | 0x07 | 0x00 => seq.push(pid),
                0x32 => {
                    let mut r = PacketReader::new(&payload);
                    let wid = r.read_i8().unwrap();
                    let act = r.read_i16().unwrap();
                    let acc = r.read_bool().unwrap();
                    if wid == 0 && act < 0 && !acc {
                        seq.push(0x32);
                        tx_ids.push(act);
                    }
                }
                _ => {}
            }
        }
        assert_eq!(
            seq,
            vec![
                0x09, 0x32, // HeldItemChange + TxEvent::HeldSlot(4)
                0x07, 0x32, // Respawn + TxEvent::ClearTrackedEntities
                0x00, 0x32, // KeepAlive + paired PingMarker
            ]
        );
        assert!(
            player.take_keepalive_written(909).is_some(),
            "connection.rs must record socket-write timestamp for outbound KeepAlive(909)"
        );

        // Echo all 3 TransactionPongs in FIFO order -> zero BadPackets violations!
        for tid in tx_ids {
            let mut pong = PacketWriter::new();
            pong.write_i8(0);
            pong.write_i16(tid);
            pong.write_bool(true);
            stream.write_raw_packet(0x0F, pong.as_slice()).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            inner.anticheat.get_violations(uuid).is_empty(),
            "TxEvent::HeldSlot + paired KeepAlive pongs must produce 0 violations: {:?}",
            inner.anticheat.get_violations(uuid)
        );

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn quitting_guard_blocks_login_reservation_until_dropped_and_spans_quit_event() {
        use crate::server::ServerBuilder;
        use a05777mc_plugin::{EventPriority, PlayerQuitEvent};
        use a05777mc_types::ServerConfig;
        use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.plugins.enabled = false;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .expect("build server")
            .start()
            .expect("start server");
        let inner = running.server_inner_for_test();

        // 1. Direct QuittingGuard test: blocks both same-UUID and same-name acquires until dropped.
        let profile = GameProfile::offline("FastRejoinUser");
        let uuid = profile.uuid;
        let name_lower = profile.name.to_ascii_lowercase();
        let guard = {
            let _lock = inner.login_lock.lock();
            QuittingGuard::enter_locked(Arc::clone(&inner), uuid, name_lower.clone())
        };
        assert_eq!(
            LoginReservation::acquire(&inner, uuid, name_lower.clone()).err(),
            Some(LoginAcquireError::Disconnecting),
            "acquire with same UUID+name must return Disconnecting while QuittingGuard is active"
        );
        assert_eq!(
            LoginReservation::acquire(&inner, uuid, "othername".to_string()).err(),
            Some(LoginAcquireError::Disconnecting),
            "acquire with same UUID must return Disconnecting while QuittingGuard is active"
        );
        assert_eq!(
            LoginReservation::acquire(&inner, Uuid::new_v4(), name_lower.clone()).err(),
            Some(LoginAcquireError::Disconnecting),
            "acquire with same name must return Disconnecting while QuittingGuard is active"
        );
        drop(guard);

        let res = LoginReservation::acquire(&inner, uuid, name_lower.clone())
            .expect("acquire must succeed immediately after QuittingGuard drops");

        // 2. End-to-end PlayerSessionGuard::cleanup() barrier: while PlayerQuitEvent is executing,
        //    LoginReservation::acquire must return Disconnecting, and immediately succeed after.
        let eid = inner.entity_ids.allocate();
        let state = PlayerState::new(
            eid,
            profile.clone(),
            a05777mc_types::Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
            a05777mc_types::GameMode::Survival,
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
        res.promote(Arc::clone(&player), &profile.name)
            .expect("promote should register player");

        let quit_saw_disconnecting = Arc::new(AtomicBool::new(false));
        let quit_saw_flag = Arc::clone(&quit_saw_disconnecting);
        let inner_cb = Arc::clone(&inner);
        let name_cb = name_lower.clone();
        inner.events.register::<PlayerQuitEvent, _>(
            "quitting-barrier-test",
            EventPriority::Normal,
            move |ev| {
                if ev.uuid == uuid {
                    let acquire_res =
                        LoginReservation::acquire(&inner_cb, uuid, name_cb.clone());
                    if matches!(acquire_res, Err(LoginAcquireError::Disconnecting)) {
                        quit_saw_flag.store(true, AtomicOrdering::Release);
                    }
                }
            },
        );

        let mut session_guard = PlayerSessionGuard::new(Arc::clone(&inner), player);
        session_guard.cleanup();

        assert!(
            quit_saw_disconnecting.load(AtomicOrdering::Acquire),
            "LoginReservation::acquire must return Disconnecting while PlayerQuitEvent is running"
        );
        let post_cleanup = LoginReservation::acquire(&inner, uuid, name_lower)
            .expect("LoginReservation::acquire must succeed immediately after cleanup finishes");
        drop(post_cleanup);

        running.shutdown();
        running.wait_stopped().await;
    }

    #[tokio::test]
    async fn wave4_tx_boundary_teleport_tx_and_metadata_spoof_over_wire() {
        use crate::server::ServerBuilder;
        use a05777mc_anticheat::{EntityPosUpdate, TxEvent};
        use a05777mc_protocol::{PacketDecode, PacketWriter};
        use a05777mc_types::{offline_uuid, ServerConfig};

        let mut cfg = ServerConfig::default();
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.network.compression_threshold = -1;
        cfg.plugins.enabled = false;
        cfg.anticheat.enabled = true;
        cfg.anticheat.auto_kick_enabled = false;
        cfg.anticheat.hide_enemy_health_and_enchants = true;
        cfg.world.view_distance = 2;
        let running = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()
            .unwrap()
            .start()
            .unwrap();
        let addr = running.local_addr();
        let inner = running.server_inner_for_test();

        let uuid = offline_uuid("W4WireViewer");
        let tcp = TcpStream::connect(addr).await.unwrap();
        let mut stream = MinecraftStream::new(tcp);
        stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: 47,
                server_address: "127.0.0.1".to_string(),
                server_port: addr.port(),
                next_state: NextState::Login,
            })
            .await
            .unwrap();
        let mut lw = PacketWriter::new();
        lw.write_string("W4WireViewer");
        stream.write_raw_packet(0x00, lw.as_slice()).await.unwrap();
        assert_eq!(stream.read_raw_packet().await.unwrap().0, 0x02);

        // Drain login burst up to initial TransactionPing (0x32) and echo accepted=true.
        let mut init_tx = None;
        while init_tx.is_none() {
            let (pid, payload) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            if pid == 0x32 {
                let mut r = PacketReader::new(&payload);
                let wid = r.read_i8().unwrap();
                let act = r.read_i16().unwrap();
                let acc = r.read_bool().unwrap();
                if wid == 0 && act < 0 && !acc {
                    init_tx = Some(act);
                }
            }
        }
        let mut pong0 = PacketWriter::new();
        pong0.write_i8(0);
        pong0.write_i16(init_tx.unwrap());
        pong0.write_bool(true);
        stream.write_raw_packet(0x0F, pong0.as_slice()).await.unwrap();
        for _ in 0..40 {
            if inner.anticheat.has_active_transactions(uuid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(inner.anticheat.has_active_transactions(uuid));

        // Register a live enemy player in the same world so buffer_play_cancellable spoofs metadata.
        let enemy_profile = GameProfile::offline("W4WireEnemy");
        let enemy_eid = inner.entity_ids.allocate();
        let enemy_loc = a05777mc_types::Location::new(3.5, 4.0, 0.5, 0.0, 0.0, true);
        let enemy_state = PlayerState::new(
            enemy_eid,
            enemy_profile.clone(),
            enemy_loc,
            GameMode::Survival,
            "127.0.0.1:25565".parse().unwrap(),
        );
        let (enemy_raw, _enemy_rx) = ConnectedPlayer::new(
            enemy_eid,
            enemy_profile.clone(),
            47,
            "1.8.9".to_string(),
            inner.default_world_name.clone(),
            enemy_state,
        );
        let enemy = Arc::new(enemy_raw);
        inner.register_online_player(Arc::clone(&enemy), "w4wireenemy".to_string());

        let viewer = inner.player(uuid).expect("viewer online");
        // 1. Outbound PlayerPositionAndLook -> trailing TransactionPing (TxEvent::Teleport).
        viewer.send(PlayClientbound::PlayerPositionAndLook {
            x: 1.5,
            y: 4.0,
            z: 1.5,
            yaw: 0.0,
            pitch: 0.0,
            flags: 0,
        });
        // 2. Outbound TxBoundary(EntityPosBatch) -> TransactionPing.
        viewer.try_send_tx_boundary(TxEvent::EntityPosBatch(vec![EntityPosUpdate {
            entity_id: enemy_eid.0,
            fx: 112,
            fy: 128,
            fz: 16,
            is_teleport: false,
        }]));
        // 3. Outbound alive enemy EntityMetadata -> spoofed health 20.0 & absorption 0.0 on the wire!
        viewer.send(PlayClientbound::EntityMetadata {
            entity_id: enemy_eid,
            metadata: EntityMetadata::new()
                .with_entity_flags(0x02)
                .with_health(6.5)
                .with(17, MetadataValue::Float(4.0)),
        });
        // 4. Outbound dead enemy EntityMetadata -> health 0.0 preserved on the wire!
        viewer.send(PlayClientbound::EntityMetadata {
            entity_id: enemy_eid,
            metadata: EntityMetadata::new()
                .with_health(0.0)
                .with(17, MetadataValue::Float(4.0)),
        });

        let mut seq = Vec::new();
        let mut tx_ids = Vec::new();
        let mut decoded_metas = Vec::new();
        while tx_ids.len() < 2 || decoded_metas.len() < 2 {
            let (pid, payload) =
                tokio::time::timeout(Duration::from_secs(3), stream.read_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            match pid {
                0x08 => seq.push(0x08),
                0x32 => {
                    let mut r = PacketReader::new(&payload);
                    let wid = r.read_i8().unwrap();
                    let act = r.read_i16().unwrap();
                    let acc = r.read_bool().unwrap();
                    if wid == 0 && act < 0 && !acc {
                        seq.push(0x32);
                        tx_ids.push(act);
                    }
                }
                0x1C => {
                    let mut r = PacketReader::new(&payload);
                    if let Ok(PlayClientbound::EntityMetadata { entity_id, metadata }) =
                        PlayClientbound::decode(pid, &mut r)
                    {
                        if entity_id == enemy_eid {
                            decoded_metas.push(metadata);
                        }
                    }
                }
                _ => {}
            }
        }
        assert_eq!(
            seq,
            vec![0x08, 0x32, 0x32],
            "PlayerPositionAndLook must emit trailing TransactionPing followed by TxBoundary TransactionPing"
        );
        assert_eq!(decoded_metas.len(), 2);
        assert_eq!(decoded_metas[0].get(6), Some(&MetadataValue::Float(20.0)));
        assert_eq!(decoded_metas[0].get(17), Some(&MetadataValue::Float(0.0)));
        assert_eq!(decoded_metas[0].get(0), Some(&MetadataValue::Byte(0x02)));
        assert_eq!(decoded_metas[1].get(6), Some(&MetadataValue::Float(0.0)));
        assert_eq!(decoded_metas[1].get(17), Some(&MetadataValue::Float(0.0)));

        // Echo both pongs in FIFO order -> zero BadPackets violations!
        for tid in tx_ids {
            let mut p = PacketWriter::new();
            p.write_i8(0);
            p.write_i16(tid);
            p.write_bool(true);
            stream.write_raw_packet(0x0F, p.as_slice()).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            inner.anticheat.get_violations(uuid).is_empty(),
            "FIFO pongs for Teleport + EntityPosBatch must produce 0 violations: {:?}",
            inner.anticheat.get_violations(uuid)
        );

        running.shutdown();
        running.wait_stopped().await;
    }
}
