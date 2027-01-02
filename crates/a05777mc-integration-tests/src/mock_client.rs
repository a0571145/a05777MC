//! Reusable real-TCP multi-version Minecraft mock client harness (1.8.9 Protocol 47 through 26.4 Protocol 778+).

use crate::multiversion_codec::{
    decode_login_clientbound, decode_play_clientbound, encode_chunk_batch_received,
    encode_confirm_teleportation, encode_login_start, encode_ping_request,
    encode_play_serverbound, encode_use_item_with_look, DecodedClientbound, DecodedLoginPacket,
};
use anyhow::{bail, Context};
use a05777mc_protocol::multiversion::{
    ConfigClientbound, ConfigServerbound, ProtocolVersion, LOGIN_ACKNOWLEDGED_PACKET_ID,
};
use a05777mc_protocol::{
    BungeeCordHandshake, ClientStatusAction, HandshakingServerbound, MinecraftStream, NextState,
    PlayClientbound, PlayServerbound, StatusClientbound, StatusResponse, StatusServerbound,
    UseEntityAction,
};
use a05777mc_types::{
    offline_uuid, BlockPos, ChatComponent, EntityId, ItemStack, ProfileProperty, Slot,
};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::time::timeout;
use uuid::Uuid;

/// Default timeout for awaiting individual protocol packets in tests.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Result of a Status Server List Ping + Ping/Pong exchange.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusPingResult {
    pub response: StatusResponse,
    pub raw_json: String,
    pub pong_payload: i64,
}

/// Outcome of a Login (plus `1.20.2+` Configuration) handshake sequence.
pub enum LoginOutcome {
    /// Login succeeded; the client stream is now in the `Play` state.
    Success {
        uuid: Uuid,
        username: String,
        client: Box<MockMcClient>,
    },
    /// Server rejected the login (or configuration) with a Disconnect packet.
    Disconnected(ChatComponent),
}

/// Reusable multi-version Minecraft TCP client for end-to-end server verification.
pub struct MockMcClient {
    stream: MinecraftStream<TcpStream>,
    peer_addr: SocketAddr,
    version: ProtocolVersion,
    uuid: Option<Uuid>,
    username: Option<String>,
    login_properties: Vec<ProfileProperty>,
    login_session_id: Option<Uuid>,
    config_packets: Vec<ConfigClientbound>,
    last_teleport_id: Option<i32>,
    auto_confirm_teleport: bool,
    empty_known_packs: bool,
    action_seq: i32,
}

impl MockMcClient {
    /// Connects to `addr` as Minecraft 1.8.9 (Protocol 47).
    pub async fn connect(addr: SocketAddr) -> anyhow::Result<Self> {
        Self::connect_version(addr, ProtocolVersion::V1_8_9).await
    }

    /// Connects to `addr` targeting `version`.
    pub async fn connect_version(
        addr: SocketAddr,
        version: ProtocolVersion,
    ) -> anyhow::Result<Self> {
        let tcp = TcpStream::connect(addr)
            .await
            .with_context(|| format!("failed to connect to {addr}"))?;
        let _ = tcp.set_nodelay(true);
        let peer_addr = tcp.peer_addr()?;
        Ok(Self {
            stream: MinecraftStream::new(tcp),
            peer_addr,
            version,
            uuid: None,
            username: None,
            login_properties: Vec::new(),
            login_session_id: None,
            config_packets: Vec::new(),
            last_teleport_id: None,
            auto_confirm_teleport: true,
            empty_known_packs: false,
            action_seq: 0,
        })
    }

    /// Performs a complete Status Server List Ping (`0x00 Request` + `0x01 Ping`) as 1.8.9.
    pub async fn status_ping(
        addr: SocketAddr,
        host: &str,
        port: u16,
        ping_payload: i64,
    ) -> anyhow::Result<StatusPingResult> {
        Self::status_ping_version(addr, ProtocolVersion::V1_8_9, host, port, ping_payload).await
    }

    /// Performs a Status Server List Ping reporting `version.protocol` in the Handshake.
    pub async fn status_ping_version(
        addr: SocketAddr,
        version: ProtocolVersion,
        host: &str,
        port: u16,
        ping_payload: i64,
    ) -> anyhow::Result<StatusPingResult> {
        let mut client = Self::connect_version(addr, version).await?;
        client
            .stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: version.protocol,
                server_address: host.to_string(),
                server_port: port,
                next_state: NextState::Status,
            })
            .await?;

        client.stream.write_packet(&StatusServerbound::Request).await?;
        let resp_pkt: StatusClientbound = timeout(DEFAULT_TIMEOUT, client.stream.read_packet())
            .await
            .context("timed out waiting for StatusClientbound::Response")??;
        let raw_json = match resp_pkt {
            StatusClientbound::Response { json_response } => json_response,
            other => bail!("expected StatusClientbound::Response, got {other:?}"),
        };
        let response = StatusResponse::from_json(&raw_json)
            .context("failed to parse StatusResponse JSON")?;

        client
            .stream
            .write_packet(&StatusServerbound::Ping {
                payload: ping_payload,
            })
            .await?;
        let pong_pkt: StatusClientbound = timeout(DEFAULT_TIMEOUT, client.stream.read_packet())
            .await
            .context("timed out waiting for StatusClientbound::Pong")??;
        let pong_payload = match pong_pkt {
            StatusClientbound::Pong { payload } => payload,
            other => bail!("expected StatusClientbound::Pong, got {other:?}"),
        };

        Ok(StatusPingResult {
            response,
            raw_json,
            pong_payload,
        })
    }

    /// Connects and performs a direct (unforwarded) offline login as 1.8.9.
    pub async fn login_direct(
        addr: SocketAddr,
        username: &str,
        host: &str,
        port: u16,
    ) -> anyhow::Result<LoginOutcome> {
        Self::login_with_handshake_address(addr, username, host, port).await
    }

    /// Connects and performs a direct offline login for `version`.
    pub async fn login_direct_version(
        addr: SocketAddr,
        version: ProtocolVersion,
        username: &str,
        host: &str,
        port: u16,
    ) -> anyhow::Result<LoginOutcome> {
        Self::login_with_handshake_address_version(addr, version, username, host, port).await
    }

    /// Connects and performs a BungeeCord-forwarded login as 1.8.9.
    pub async fn login_bungeecord(
        addr: SocketAddr,
        username: &str,
        port: u16,
        handshake: &BungeeCordHandshake,
    ) -> anyhow::Result<LoginOutcome> {
        let raw_addr = handshake.format_bungeecord_handshake();
        Self::login_with_handshake_address(addr, username, &raw_addr, port).await
    }

    /// Connects and performs a BungeeCord-forwarded login for `version`.
    pub async fn login_bungeecord_version(
        addr: SocketAddr,
        version: ProtocolVersion,
        username: &str,
        port: u16,
        handshake: &BungeeCordHandshake,
    ) -> anyhow::Result<LoginOutcome> {
        let raw_addr = handshake.format_bungeecord_handshake();
        Self::login_with_handshake_address_version(addr, version, username, &raw_addr, port).await
    }

    /// Convenience helper building a [`BungeeCordHandshake`] for 1.8.9 BungeeCord login.
    pub async fn login_bungeecord_fields(
        addr: SocketAddr,
        username: &str,
        server_host: &str,
        client_ip: &str,
        forwarded_uuid: Uuid,
        properties: Vec<ProfileProperty>,
        is_fml: bool,
    ) -> anyhow::Result<LoginOutcome> {
        Self::login_bungeecord_fields_version(
            addr,
            ProtocolVersion::V1_8_9,
            username,
            server_host,
            client_ip,
            forwarded_uuid,
            properties,
            is_fml,
        )
        .await
    }

    /// Convenience helper building a [`BungeeCordHandshake`] for a versioned BungeeCord login.
    #[allow(clippy::too_many_arguments)]
    pub async fn login_bungeecord_fields_version(
        addr: SocketAddr,
        version: ProtocolVersion,
        username: &str,
        server_host: &str,
        client_ip: &str,
        forwarded_uuid: Uuid,
        properties: Vec<ProfileProperty>,
        is_fml: bool,
    ) -> anyhow::Result<LoginOutcome> {
        let hs = BungeeCordHandshake {
            server_host: server_host.to_string(),
            client_ip: client_ip.to_string(),
            player_uuid: forwarded_uuid,
            properties,
            is_fml,
        };
        Self::login_bungeecord_version(addr, version, username, addr.port(), &hs).await
    }

    /// Connects and performs a 1.8.9 login using an arbitrary `Handshake::server_address`.
    pub async fn login_with_handshake_address(
        addr: SocketAddr,
        username: &str,
        server_address: &str,
        port: u16,
    ) -> anyhow::Result<LoginOutcome> {
        Self::login_with_handshake_address_version(
            addr,
            ProtocolVersion::V1_8_9,
            username,
            server_address,
            port,
        )
        .await
    }

    /// Connects and performs a multi-version login (plus `1.20.2+` Configuration phase).
    pub async fn login_with_handshake_address_version(
        addr: SocketAddr,
        version: ProtocolVersion,
        username: &str,
        server_address: &str,
        port: u16,
    ) -> anyhow::Result<LoginOutcome> {
        Self::login_with_handshake_address_version_opts(
            addr,
            version,
            username,
            server_address,
            port,
            false,
        )
        .await
    }

    /// Connects and completes full `26.4+` (`>= 778`) `online_mode = true` Login using X25519
    /// `SessionKeyExchange`, HKDF-SHA256, separate-key/IV AES-128-CFB8, `ApplyOptions`/`OptionsApplied`,
    /// optional deferred Zlib compression, and `Configuration`.
    pub async fn connect_and_login_v26_4_online<F>(
        addr: SocketAddr,
        version: ProtocolVersion,
        username: &str,
        client_private_key: [u8; 32],
        mut on_auth_digest: F,
    ) -> anyhow::Result<Self>
    where
        F: FnMut(&str),
    {
        let mut client = Self::connect_version(addr, version).await?;
        client.empty_known_packs = false;
        client
            .stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: version.protocol,
                server_address: "127.0.0.1".to_string(),
                server_port: addr.port(),
                next_state: NextState::Login,
            })
            .await?;

        let start_payload = encode_login_start(version, username, offline_uuid(username));
        client.stream.write_raw_packet(0x00, &start_payload).await?;

        let mut pending_keys: Option<(a05777mc_protocol::SessionKeys, a05777mc_protocol::IvPair)> =
            None;
        let mut pending_compression: Option<i32> = None;

        loop {
            let (pkt_id, payload) = timeout(DEFAULT_TIMEOUT, client.stream.read_raw_packet())
                .await
                .context("timed out waiting for 26.4 online LoginClientbound packet")??;

            match decode_login_clientbound(version, pkt_id, &payload)? {
                DecodedLoginPacket::V26_4KeyRequest {
                    salt,
                    server_id,
                    server_key,
                    should_authenticate,
                } => {
                    let cli_kp = a05777mc_protocol::X25519KeyPair::from_private_bytes(
                        client_private_key,
                    );
                    let keys = a05777mc_protocol::SessionKeys::derive(
                        a05777mc_protocol::SessionSide::Client,
                        &cli_kp,
                        username,
                        &server_key,
                        &server_id,
                        a05777mc_protocol::SessionCommonInfo {
                            protocol_version: version.protocol,
                            salt,
                            authentication_requested: should_authenticate,
                        },
                    )?;
                    let sig = keys.compute_integrity_digest();
                    let ivs = keys.derive_iv_pair();
                    if should_authenticate {
                        on_auth_digest(&keys.compute_keys_authentication_digest());
                    }
                    let mut resp = a05777mc_protocol::PacketWriter::new();
                    resp.write_byte_array(cli_kp.public_key_spki());
                    resp.write_bytes(&sig);
                    client
                        .stream
                        .write_raw_packet(0x01, resp.as_slice())
                        .await?;
                    pending_keys = Some((keys, ivs));
                }
                DecodedLoginPacket::ApplyOptions { options } => {
                    if (options & a05777mc_protocol::LOGIN_OPTION_ENCRYPTION) != 0 {
                        let (keys, ivs) = pending_keys
                            .take()
                            .context("ApplyOptions(ENCRYPTION) before V26_4KeyRequest")?;
                        client.stream.enable_inbound_encryption(
                            &keys.inbound_stream_key(a05777mc_protocol::SessionSide::Client),
                            &ivs.inbound_iv(a05777mc_protocol::SessionSide::Client),
                        );
                        client
                            .stream
                            .write_raw_packet(
                                a05777mc_protocol::SERVERBOUND_OPTIONS_APPLIED_PACKET_ID,
                                &[],
                            )
                            .await?;
                        client.stream.enable_outbound_encryption(
                            &keys.outbound_stream_key(a05777mc_protocol::SessionSide::Client),
                            &ivs.outbound_iv(a05777mc_protocol::SessionSide::Client),
                        );
                    } else {
                        client
                            .stream
                            .write_raw_packet(
                                a05777mc_protocol::SERVERBOUND_OPTIONS_APPLIED_PACKET_ID,
                                &[],
                            )
                            .await?;
                    }
                }
                DecodedLoginPacket::SetCompression { threshold } => {
                    pending_compression = Some(threshold);
                }
                DecodedLoginPacket::Disconnect(reason) => {
                    bail!(
                        "26.4 online login rejected for '{username}': {}",
                        reason.to_plain_text()
                    );
                }
                DecodedLoginPacket::EncryptionRequest { .. } => {
                    bail!("unexpected legacy RSA EncryptionRequest on 26.4 client");
                }
                DecodedLoginPacket::LoginSuccess {
                    uuid,
                    username: assigned_name,
                    properties,
                    session_id,
                    options,
                } => {
                    client.uuid = Some(uuid);
                    client.username = Some(assigned_name);
                    client.login_properties = properties;
                    client.login_session_id = session_id;
                    let apply_comp = options
                        .is_some_and(|o| (o & a05777mc_protocol::LOGIN_OPTION_COMPRESSION) != 0)
                        .then_some(pending_compression)
                        .flatten();
                    if let Some(reason) = client.run_configuration_phase(apply_comp).await? {
                        bail!(
                            "disconnected during 26.4 online configuration: {}",
                            reason.to_plain_text()
                        );
                    }
                    return Ok(client);
                }
            }
        }
    }

    /// Connects and performs a direct offline login for `version`, replying with an empty
    /// `ServerboundKnownPacks` list on `1.20.5+` to exercise the inline-NBT fallback path.
    pub async fn login_direct_version_empty_known_packs(
        addr: SocketAddr,
        version: ProtocolVersion,
        username: &str,
        host: &str,
        port: u16,
    ) -> anyhow::Result<LoginOutcome> {
        Self::login_with_handshake_address_version_opts(addr, version, username, host, port, true)
            .await
    }

    async fn login_with_handshake_address_version_opts(
        addr: SocketAddr,
        version: ProtocolVersion,
        username: &str,
        server_address: &str,
        port: u16,
        empty_known_packs: bool,
    ) -> anyhow::Result<LoginOutcome> {
        let mut client = Self::connect_version(addr, version).await?;
        client.empty_known_packs = empty_known_packs;
        client
            .stream
            .write_packet(&HandshakingServerbound::Handshake {
                protocol_version: version.protocol,
                server_address: server_address.to_string(),
                server_port: port,
                next_state: NextState::Login,
            })
            .await?;

        let start_payload = encode_login_start(version, username, offline_uuid(username));
        client.stream.write_raw_packet(0x00, &start_payload).await?;

        let mut pending_compression: Option<i32> = None;

        loop {
            let (pkt_id, payload) = timeout(DEFAULT_TIMEOUT, client.stream.read_raw_packet())
                .await
                .context("timed out waiting for LoginClientbound packet")??;

            match decode_login_clientbound(version, pkt_id, &payload)? {
                DecodedLoginPacket::SetCompression { threshold } => {
                    if version.uses_26_4_deferred_connection_options() {
                        pending_compression = Some(threshold);
                    } else {
                        client.stream.set_compression(threshold);
                    }
                }
                DecodedLoginPacket::Disconnect(reason) => {
                    return Ok(LoginOutcome::Disconnected(reason));
                }
                DecodedLoginPacket::EncryptionRequest { .. }
                | DecodedLoginPacket::V26_4KeyRequest { .. }
                | DecodedLoginPacket::ApplyOptions { .. } => {
                    bail!("unexpected encryption packet in offline/BungeeCord mock login");
                }
                DecodedLoginPacket::LoginSuccess {
                    uuid,
                    username: assigned_name,
                    properties,
                    session_id,
                    options: _,
                } => {
                    client.uuid = Some(uuid);
                    client.username = Some(assigned_name.clone());
                    client.login_properties = properties;
                    client.login_session_id = session_id;

                    if version.uses_configuration_state() {
                        if let Some(reason) =
                            client.run_configuration_phase(pending_compression).await?
                        {
                            return Ok(LoginOutcome::Disconnected(reason));
                        }
                    }

                    return Ok(LoginOutcome::Success {
                        uuid,
                        username: assigned_name,
                        client: Box::new(client),
                    });
                }
            }
        }
    }

    async fn run_configuration_phase(
        &mut self,
        pending_compression: Option<i32>,
    ) -> anyhow::Result<Option<ChatComponent>> {
        self.stream
            .write_raw_packet(LOGIN_ACKNOWLEDGED_PACKET_ID, &[])
            .await?;
        if let Some(threshold) = pending_compression {
            self.stream.set_compression(threshold);
        }

        let client_info = ConfigServerbound::ClientInformation {
            locale: "en_US".to_string(),
            view_distance: 8,
            chat_mode: 0,
            chat_colors: true,
            displayed_skin_parts: 0x7F,
            main_hand: 1,
            enable_text_filtering: false,
            allow_server_listings: true,
            particle_status: (self.version.protocol >= 768).then_some(0),
        };
        let (info_id, info_payload) = client_info.encode(self.version);
        self.stream.write_raw_packet(info_id, &info_payload).await?;

        loop {
            let (pkt_id, payload) = timeout(DEFAULT_TIMEOUT, self.stream.read_raw_packet())
                .await
                .context("timed out waiting for ConfigClientbound packet")??;
            let pkt = ConfigClientbound::decode(pkt_id, &payload, self.version)
                .with_context(|| format!("failed to decode ConfigClientbound 0x{pkt_id:02X}"))?;
            self.config_packets.push(pkt.clone());

            match pkt {
                ConfigClientbound::KeepAlive { id } => {
                    let (rid, rpayload) = ConfigServerbound::KeepAlive { id }.encode(self.version);
                    self.stream.write_raw_packet(rid, &rpayload).await?;
                }
                ConfigClientbound::Ping { id } => {
                    let (rid, rpayload) = ConfigServerbound::Pong { id }.encode(self.version);
                    self.stream.write_raw_packet(rid, &rpayload).await?;
                }
                ConfigClientbound::ClientboundKnownPacks { packs } => {
                    let reply_packs = if self.empty_known_packs {
                        Vec::new()
                    } else {
                        packs
                            .into_iter()
                            .filter(|p| p.namespace == "minecraft" && p.id == "core")
                            .collect()
                    };
                    let (rid, rpayload) = ConfigServerbound::ServerboundKnownPacks {
                        packs: reply_packs,
                    }
                    .encode(self.version);
                    self.stream.write_raw_packet(rid, &rpayload).await?;
                }
                ConfigClientbound::FinishConfiguration => {
                    let (rid, rpayload) =
                        ConfigServerbound::AcknowledgeFinishConfiguration.encode(self.version);
                    self.stream.write_raw_packet(rid, &rpayload).await?;
                    return Ok(None);
                }
                ConfigClientbound::Disconnect { reason } => {
                    return Ok(Some(reason));
                }
                ConfigClientbound::CustomPayload { .. }
                | ConfigClientbound::RegistryData(_)
                | ConfigClientbound::UpdateTags { .. } => {}
            }
        }
    }

    /// Convenience helper logging in directly as 1.8.9 and failing on disconnect.
    pub async fn connect_and_login(addr: SocketAddr, username: &str) -> anyhow::Result<Self> {
        Self::connect_and_login_version(addr, ProtocolVersion::V1_8_9, username).await
    }

    /// Convenience helper logging in directly as `version` and failing on disconnect.
    pub async fn connect_and_login_version(
        addr: SocketAddr,
        version: ProtocolVersion,
        username: &str,
    ) -> anyhow::Result<Self> {
        match Self::login_direct_version(addr, version, username, "127.0.0.1", addr.port()).await?
        {
            LoginOutcome::Success { client, .. } => Ok(*client),
            LoginOutcome::Disconnected(reason) => {
                bail!("login rejected for '{username}': {}", reason.to_plain_text())
            }
        }
    }

    /// Convenience helper logging in directly as `version` while replying with an empty
    /// `ServerboundKnownPacks` list on `1.20.5+` to test inline-NBT registry fallback.
    pub async fn connect_and_login_version_empty_known_packs(
        addr: SocketAddr,
        version: ProtocolVersion,
        username: &str,
    ) -> anyhow::Result<Self> {
        match Self::login_direct_version_empty_known_packs(
            addr,
            version,
            username,
            "127.0.0.1",
            addr.port(),
        )
        .await?
        {
            LoginOutcome::Success { client, .. } => Ok(*client),
            LoginOutcome::Disconnected(reason) => {
                bail!("login rejected for '{username}': {}", reason.to_plain_text())
            }
        }
    }

    /// Returns the protocol version this mock client speaks.
    pub const fn protocol_version(&self) -> ProtocolVersion {
        self.version
    }

    /// Returns all Configuration packets received during `1.20.2+` handshake.
    pub fn config_packets(&self) -> &[ConfigClientbound] {
        &self.config_packets
    }

    /// Returns profile properties received in `1.19+` `LoginSuccess`.
    pub fn login_properties(&self) -> &[ProfileProperty] {
        &self.login_properties
    }

    /// Returns the `26.2+` (`>= 776`) `session_id` UUID received in `LoginSuccess`.
    pub const fn login_session_id(&self) -> Option<Uuid> {
        self.login_session_id
    }

    /// Returns the most recent `1.9+` teleport ID received via `PlayerPositionAndLook`.
    pub const fn last_teleport_id(&self) -> Option<i32> {
        self.last_teleport_id
    }

    /// Configures whether `1.9+` `PlayerPositionAndLook` packets are auto-confirmed during waits.
    pub fn set_auto_confirm_teleport(&mut self, enabled: bool) {
        self.auto_confirm_teleport = enabled;
    }

    /// Returns the authenticated/assigned player UUID after login.
    pub fn uuid(&self) -> Option<Uuid> {
        self.uuid
    }

    /// Returns the authenticated/assigned username after login.
    pub fn username(&self) -> Option<&str> {
        self.username.as_deref()
    }

    /// Returns the remote server socket address.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer_addr
    }

    /// Returns the active compression threshold configured on the stream.
    pub fn compression_threshold(&self) -> Option<i32> {
        self.stream.codec().compression_threshold()
    }

    /// Reads and decodes the next Play clientbound packet together with metadata.
    pub async fn recv_play_with_meta_timeout(
        &mut self,
        wait: Duration,
    ) -> anyhow::Result<DecodedClientbound> {
        let (pkt_id, payload) = timeout(wait, self.stream.read_raw_packet())
            .await
            .context("timed out waiting for PlayClientbound packet")??;
        let decoded = decode_play_clientbound(self.version, pkt_id, &payload)
            .with_context(|| format!("failed to decode Play pkt 0x{pkt_id:02X} for {:?}", self.version))?;
        if let Some(tid) = decoded.teleport_id {
            self.last_teleport_id = Some(tid);
        }
        Ok(decoded)
    }

    /// Reads the next `PlayClientbound` packet within `wait`.
    pub async fn recv_play_timeout(&mut self, wait: Duration) -> anyhow::Result<PlayClientbound> {
        Ok(self.recv_play_with_meta_timeout(wait).await?.packet)
    }

    /// Reads the next `PlayClientbound` packet using [`DEFAULT_TIMEOUT`].
    pub async fn recv_play(&mut self) -> anyhow::Result<PlayClientbound> {
        self.recv_play_timeout(DEFAULT_TIMEOUT).await
    }

    async fn handle_auto_responses(
        &mut self,
        decoded: &DecodedClientbound,
        auto_keepalive: bool,
    ) -> anyhow::Result<()> {
        if !auto_keepalive {
            return Ok(());
        }
        if let Some(ka64) = decoded.keep_alive_i64 {
            self.send_keep_alive_i64(ka64).await?;
        } else if let PlayClientbound::KeepAlive { keep_alive_id } = &decoded.packet {
            self.send_keep_alive(*keep_alive_id).await?;
        } else if let PlayClientbound::TransactionPing { id } = &decoded.packet {
            self.send_transaction_pong(*id).await?;
        }
        if self.auto_confirm_teleport {
            if let Some(tid) = decoded.teleport_id {
                self.send_confirm_teleport(tid).await?;
            }
        }
        if matches!(decoded.packet, PlayClientbound::ChunkBatchFinished { .. }) {
            self.send_chunk_batch_received(25.0).await?;
        }
        Ok(())
    }

    /// Reads `PlayClientbound` packets (with versioned metadata) until `predicate` matches.
    pub async fn recv_until_with_meta<T, F>(
        &mut self,
        wait: Duration,
        auto_keepalive: bool,
        mut predicate: F,
    ) -> anyhow::Result<(T, Vec<DecodedClientbound>)>
    where
        F: FnMut(&DecodedClientbound) -> Option<T>,
    {
        let deadline = Instant::now() + wait;
        let mut seen: Vec<DecodedClientbound> = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                bail!(
                    "timed out after {:?} waiting for matching DecodedClientbound packet ({:?}); saw {} packets: {:?}",
                    wait,
                    self.version,
                    seen.len(),
                    seen.iter().map(|d| packet_summary(&d.packet)).collect::<Vec<_>>()
                );
            }
            let decoded = match self.recv_play_with_meta_timeout(remaining).await {
                Ok(d) => d,
                Err(err) => {
                    bail!(
                        "stream error/timeout while waiting for matching packet ({err}); saw {} packets: {:?}",
                        seen.len(),
                        seen.iter().map(|d| packet_summary(&d.packet)).collect::<Vec<_>>()
                    );
                }
            };

            self.handle_auto_responses(&decoded, auto_keepalive).await?;

            if let Some(matched) = predicate(&decoded) {
                return Ok((matched, seen));
            }
            seen.push(decoded);
        }
    }

    /// Reads `PlayClientbound` packets until `predicate` returns `Some(T)` or `wait` expires.
    ///
    /// Automatically echoes `KeepAlive` challenges (and confirms `1.9+` teleports when enabled)
    /// if `auto_keepalive` is true.
    pub async fn recv_until<T, F>(
        &mut self,
        wait: Duration,
        auto_keepalive: bool,
        mut predicate: F,
    ) -> anyhow::Result<(T, Vec<PlayClientbound>)>
    where
        F: FnMut(&PlayClientbound) -> Option<T>,
    {
        let (matched, seen) = self
            .recv_until_with_meta(wait, auto_keepalive, |d| predicate(&d.packet))
            .await?;
        Ok((matched, seen.into_iter().map(|d| d.packet).collect()))
    }

    /// Collects all `DecodedClientbound` packets arriving over `window`, echoing keepalives if requested.
    pub async fn collect_for_with_meta(
        &mut self,
        window: Duration,
        auto_keepalive: bool,
    ) -> anyhow::Result<Vec<DecodedClientbound>> {
        let deadline = Instant::now() + window;
        let mut out = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match self.recv_play_with_meta_timeout(remaining).await {
                Ok(decoded) => {
                    self.handle_auto_responses(&decoded, auto_keepalive).await?;
                    out.push(decoded);
                }
                Err(_) => break,
            }
        }
        Ok(out)
    }

    /// Collects all `PlayClientbound` packets arriving over `window`, echoing keepalives if requested.
    pub async fn collect_for(
        &mut self,
        window: Duration,
        auto_keepalive: bool,
    ) -> anyhow::Result<Vec<PlayClientbound>> {
        Ok(self
            .collect_for_with_meta(window, auto_keepalive)
            .await?
            .into_iter()
            .map(|d| d.packet)
            .collect())
    }

    /// Sends a `PlayServerbound` packet encoded for `self.version`.
    pub async fn send_play(&mut self, packet: &PlayServerbound) -> anyhow::Result<()> {
        self.action_seq += 1;
        let (pkt_id, payload) = encode_play_serverbound(self.version, packet, self.action_seq)?;
        self.stream.write_raw_packet(pkt_id, &payload).await?;
        Ok(())
    }

    /// Sends a `ConfirmTeleportation` packet on `1.9+` (no-op on `1.8.9`).
    pub async fn send_confirm_teleport(&mut self, teleport_id: i32) -> anyhow::Result<()> {
        if let Some((id, payload)) = encode_confirm_teleportation(self.version, teleport_id) {
            self.stream.write_raw_packet(id, &payload).await?;
        }
        Ok(())
    }

    /// Sends a `KeepAlive` response with an `i64` challenge (or `VarInt` on `< 1.12.2`).
    pub async fn send_keep_alive_i64(&mut self, keep_alive_id: i64) -> anyhow::Result<()> {
        if self.version.uses_i64_keep_alive() {
            let mut w = a05777mc_protocol::PacketWriter::new();
            w.write_i64(keep_alive_id);
            let id = self.version.serverbound_ids().keep_alive;
            self.stream.write_raw_packet(id, &w.into_inner()).await?;
            Ok(())
        } else {
            self.send_keep_alive(keep_alive_id as i32).await
        }
    }

    /// Sends a `KeepAlive` response.
    pub async fn send_keep_alive(&mut self, keep_alive_id: i32) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::KeepAlive { keep_alive_id })
            .await
    }

    /// Sends a Grim-style transaction pong (`ConfirmTransaction(0, id as i16, true)` on `< 755`,
    /// `Pong(id: i32)` on `1.17+` / `>= 755`).
    pub async fn send_transaction_pong(&mut self, id: i32) -> anyhow::Result<()> {
        self.send_transaction_pong_with_accepted(id, true).await
    }

    /// Sends a Grim-style transaction pong with an explicit `accepted` flag
    /// (`ConfirmTransaction(0, id as i16, accepted)` on `< 755`; `Pong(id: i32)` on `>= 755`).
    pub async fn send_transaction_pong_with_accepted(
        &mut self,
        id: i32,
        accepted: bool,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::TransactionPong { id, accepted })
            .await
    }

    /// Sends a chat message (or slash command automatically translated on `1.19+`).
    pub async fn send_chat(&mut self, message: impl Into<String>) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::ChatMessage {
            message: message.into(),
        })
        .await
    }

    /// Sends a command string (prepends `'/'` if omitted; uses `ChatCommand` on `1.19+`).
    pub async fn send_command(&mut self, cmd: &str) -> anyhow::Result<()> {
        let message = if cmd.starts_with('/') {
            cmd.to_string()
        } else {
            format!("/{cmd}")
        };
        self.send_chat(message).await
    }

    /// Sends `Player { on_ground }` status tick packet.
    pub async fn send_player_on_ground(&mut self, on_ground: bool) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::Player { on_ground }).await
    }

    /// Sends `1.21.2+` (`>= 768`) `ClientTickEnd` tick-boundary packet (errors on `< 768`).
    pub async fn send_client_tick_end(&mut self) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::ClientTickEnd).await
    }

    /// Sends `PlayerPosition`.
    pub async fn send_position(
        &mut self,
        x: f64,
        feet_y: f64,
        z: f64,
        on_ground: bool,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::PlayerPosition {
            x,
            feet_y,
            z,
            on_ground,
        })
        .await
    }

    /// Sends `PlayerLook`.
    pub async fn send_look(&mut self, yaw: f32, pitch: f32, on_ground: bool) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::PlayerLook {
            yaw,
            pitch,
            on_ground,
        })
        .await
    }

    /// Sends `PlayerPositionAndLook`.
    pub async fn send_position_and_look(
        &mut self,
        x: f64,
        feet_y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::PlayerPositionAndLook {
            x,
            feet_y,
            z,
            yaw,
            pitch,
            on_ground,
        })
        .await
    }

    /// Sends `PlayerDigging`.
    pub async fn send_digging(
        &mut self,
        status: u8,
        location: BlockPos,
        face: u8,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::PlayerDigging {
            status,
            location,
            face,
        })
        .await
    }

    /// Sends `PlayerBlockPlacement`.
    pub async fn send_block_placement(
        &mut self,
        location: BlockPos,
        face: i8,
        held_item: Slot,
        cursor_x: u8,
        cursor_y: u8,
        cursor_z: u8,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::PlayerBlockPlacement {
            location,
            face,
            held_item,
            cursor_x,
            cursor_y,
            cursor_z,
        })
        .await
    }

    /// Convenience helper for placing a block item from creative/held slot at `location`.
    pub async fn place_block_at(
        &mut self,
        placed_against: BlockPos,
        face: i8,
        block_item_id: i16,
        damage: i16,
    ) -> anyhow::Result<()> {
        let (cx, cy, cz) = match face {
            0 => (8, 0, 8),
            1 => (8, 16, 8),
            2 => (8, 8, 0),
            3 => (8, 8, 16),
            4 => (0, 8, 8),
            5 => (16, 8, 8),
            _ => (8, 8, 8),
        };
        self.send_block_placement(
            placed_against,
            face,
            Some(ItemStack::new(block_item_id, 64, damage)),
            cx,
            cy,
            cz,
        )
        .await
    }

    /// Sends `UseEntity` (attack or NPC interact).
    pub async fn send_use_entity(
        &mut self,
        target_entity_id: EntityId,
        action: UseEntityAction,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::UseEntity {
            target_entity_id,
            action,
        })
        .await
    }

    /// Sends `HeldItemChange` (`0..=8`).
    pub async fn send_held_item_change(&mut self, slot: i16) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::HeldItemChange { slot })
            .await
    }

    /// Sends `ClickWindow` for Chest GUIs or inventory actions.
    pub async fn send_click_window(
        &mut self,
        window_id: u8,
        slot: i16,
        button: i8,
        action_number: i16,
        mode: i8,
        clicked_item: Slot,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::ClickWindow {
            window_id,
            slot,
            button,
            action_number,
            mode,
            clicked_item,
        })
        .await
    }

    /// Sends `CloseWindow`.
    pub async fn send_close_window(&mut self, window_id: u8) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::CloseWindow { window_id })
            .await
    }

    /// Sends `EnchantItem` (`window_id`, button index `0..=2`).
    pub async fn send_enchant_item(
        &mut self,
        window_id: u8,
        enchantment: i8,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::EnchantItem {
            window_id,
            enchantment,
        })
        .await
    }

    /// Sends `RenameItem` (Anvil text input: `"MC|ItemName"` PluginMessage on `< 393`,
    /// dedicated `RenameItem` packet on `>= 393`).
    pub async fn send_rename_item(&mut self, name: impl Into<String>) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::RenameItem { name: name.into() })
            .await
    }

    /// Sends a right-click air `UseItem` (on `1.9+`) or `PlayerBlockPlacement(-1, -1, -1)` (on `1.8.9`).
    pub async fn send_use_item(&mut self, held_item: Slot) -> anyhow::Result<()> {
        self.send_use_item_with_look(held_item, 0.0, 0.0).await
    }

    /// Sends a right-click air `UseItem` carrying explicit `1.21+` (`>= 767`) `(yaw, pitch)` look
    /// angles (or `PlayerBlockPlacement(-1, -1, -1)` on `1.8.9`).
    pub async fn send_use_item_with_look(
        &mut self,
        held_item: Slot,
        yaw: f32,
        pitch: f32,
    ) -> anyhow::Result<()> {
        self.action_seq += 1;
        if let Some((id, payload)) =
            encode_use_item_with_look(self.version, 0, self.action_seq, yaw, pitch)
        {
            self.stream.write_raw_packet(id, &payload).await?;
            Ok(())
        } else {
            self.send_block_placement(BlockPos::new(-1, -1, -1), -1, held_item, 0, 0, 0)
                .await
        }
    }

    /// Sends `ClientStatus`.
    pub async fn send_client_status(&mut self, action: ClientStatusAction) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::ClientStatus { action })
            .await
    }

    /// Sends `ClientSettings`.
    pub async fn send_client_settings(
        &mut self,
        locale: &str,
        view_distance: i8,
        chat_mode: i8,
        chat_colors: bool,
        displayed_skin_parts: u8,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::ClientSettings {
            locale: locale.to_string(),
            view_distance,
            chat_mode,
            chat_colors,
            displayed_skin_parts,
        })
        .await
    }

    /// Sends `PluginMessage` (automatically maps `"BungeeCord"` -> `"bungeecord:main"` on `1.13+`).
    pub async fn send_plugin_message(
        &mut self,
        channel: impl Into<String>,
        data: Vec<u8>,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::PluginMessage {
            channel: channel.into(),
            data,
        })
        .await
    }

    /// Sends `Animation` (arm swing).
    pub async fn send_animation(&mut self) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::Animation).await
    }

    /// Sends `SteerVehicle` (`1.8.9..=1.21.1`) or `PlayerInput` (`1.21.2..=26.4+`).
    pub async fn send_steer_vehicle(
        &mut self,
        sideways: f32,
        forward: f32,
        flags: u8,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::SteerVehicle {
            sideways,
            forward,
            flags,
        })
        .await
    }

    /// Sends a raw Play serverbound packet ID + payload (for legacy or malformed-packet testing).
    pub async fn send_raw_play(&mut self, packet_id: i32, payload: &[u8]) -> anyhow::Result<()> {
        self.stream.write_raw_packet(packet_id, payload).await?;
        Ok(())
    }

    /// Sends an `EntityAction` packet translated for the client's protocol version.
    pub async fn send_entity_action(
        &mut self,
        entity_id: a05777mc_types::EntityId,
        action: a05777mc_protocol::EntityActionKind,
        action_parameter: i32,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::EntityAction {
            entity_id,
            action,
            action_parameter,
        })
        .await
    }

    /// Sends a `1.20.2+` `ChunkBatchReceived` packet acknowledging a chunk batch (no-op on `< 764`).
    pub async fn send_chunk_batch_received(&mut self, chunks_per_tick: f32) -> anyhow::Result<()> {
        if let Some((id, payload)) = encode_chunk_batch_received(self.version, chunks_per_tick) {
            self.stream.write_raw_packet(id, &payload).await?;
        }
        Ok(())
    }

    /// Sends a `1.20.2+` Play-state `PingRequest` packet expecting a `PongResponse` (no-op on `< 764`).
    pub async fn send_ping_request(&mut self, payload: i64) -> anyhow::Result<()> {
        if let Some((id, data)) = encode_ping_request(self.version, payload) {
            self.stream.write_raw_packet(id, &data).await?;
        }
        Ok(())
    }

    /// Sends a `TabComplete` request and returns the transaction ID used on `1.13+`.
    pub async fn send_tab_complete(&mut self, text: impl Into<String>) -> anyhow::Result<i32> {
        self.action_seq += 1;
        let tx_id = self.action_seq;
        let (pkt_id, payload) = encode_play_serverbound(
            self.version,
            &PlayServerbound::TabComplete {
                text: text.into(),
                looked_at_block: None,
            },
            tx_id,
        )?;
        self.stream.write_raw_packet(pkt_id, &payload).await?;
        Ok(tx_id)
    }

    /// Sends `CreativeInventoryAction` (uses `UntrustedSlot` delimited codec on `1.21.5+`).
    pub async fn send_creative_inventory_action(
        &mut self,
        slot: i16,
        clicked_item: Slot,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::CreativeInventoryAction { slot, clicked_item })
            .await
    }

    /// Sends `PlayerAbilities`.
    pub async fn send_player_abilities(
        &mut self,
        abilities: a05777mc_types::PlayerAbilities,
    ) -> anyhow::Result<()> {
        self.send_play(&PlayServerbound::PlayerAbilities(abilities))
            .await
    }

    /// Sends the vehicle unmount / sneak dismount bit (`steer_flags::UNMOUNT` / `PlayerInput` `0x20`).
    pub async fn send_unmount(&mut self) -> anyhow::Result<()> {
        self.send_steer_vehicle(0.0, 0.0, a05777mc_protocol::steer_flags::UNMOUNT)
            .await
    }

    /// Cleanly closes the underlying TCP write half and drops the connection.
    pub async fn disconnect(mut self) -> anyhow::Result<()> {
        use tokio::io::AsyncWriteExt;
        let _ = self.stream.get_mut().shutdown().await;
        Ok(())
    }
}

fn packet_summary(pkt: &PlayClientbound) -> &'static str {
    match pkt {
        PlayClientbound::KeepAlive { .. } => "KeepAlive",
        PlayClientbound::JoinGame { .. } => "JoinGame",
        PlayClientbound::ChatMessage { .. } => "ChatMessage",
        PlayClientbound::TimeUpdate { .. } => "TimeUpdate",
        PlayClientbound::EntityEquipment { .. } => "EntityEquipment",
        PlayClientbound::SpawnPosition { .. } => "SpawnPosition",
        PlayClientbound::UpdateHealth { .. } => "UpdateHealth",
        PlayClientbound::Respawn { .. } => "Respawn",
        PlayClientbound::PlayerPositionAndLook { .. } => "PlayerPositionAndLook",
        PlayClientbound::HeldItemChange { .. } => "HeldItemChange",
        PlayClientbound::Animation { .. } => "Animation",
        PlayClientbound::SpawnPlayer { .. } => "SpawnPlayer",
        PlayClientbound::CollectItem { .. } => "CollectItem",
        PlayClientbound::SpawnObject { .. } => "SpawnObject",
        PlayClientbound::SpawnMob { .. } => "SpawnMob",
        PlayClientbound::EntityVelocity { .. } => "EntityVelocity",
        PlayClientbound::DestroyEntities { .. } => "DestroyEntities",
        PlayClientbound::EntityRelativeMove { .. } => "EntityRelativeMove",
        PlayClientbound::EntityLook { .. } => "EntityLook",
        PlayClientbound::EntityLookAndRelativeMove { .. } => "EntityLookAndRelativeMove",
        PlayClientbound::EntityTeleport { .. } => "EntityTeleport",
        PlayClientbound::EntityHeadLook { .. } => "EntityHeadLook",
        PlayClientbound::EntityStatus { .. } => "EntityStatus",
        PlayClientbound::AttachEntity { .. } => "AttachEntity",
        PlayClientbound::EntityMetadata { .. } => "EntityMetadata",
        PlayClientbound::EntityEffect { .. } => "EntityEffect",
        PlayClientbound::RemoveEntityEffect { .. } => "RemoveEntityEffect",
        PlayClientbound::EntityProperties { .. } => "EntityProperties",
        PlayClientbound::SetExperience { .. } => "SetExperience",
        PlayClientbound::ChunkData { .. } => "ChunkData",
        PlayClientbound::ChunkDataWithBlockEntities { .. } => "ChunkDataWithBlockEntities",
        PlayClientbound::MultiBlockChange { .. } => "MultiBlockChange",
        PlayClientbound::BlockChange { .. } => "BlockChange",
        PlayClientbound::BlockAction { .. } => "BlockAction",
        PlayClientbound::UpdateBlockEntity { .. } => "UpdateBlockEntity",
        PlayClientbound::UpdateSign { .. } => "UpdateSign",
        PlayClientbound::MapChunkBulk { .. } => "MapChunkBulk",
        PlayClientbound::Explosion { .. } => "Explosion",
        PlayClientbound::Effect { .. } => "Effect",
        PlayClientbound::SoundEffect { .. } => "SoundEffect",
        PlayClientbound::Particle { .. } => "Particle",
        PlayClientbound::ChangeGameState { .. } => "ChangeGameState",
        PlayClientbound::OpenWindow { .. } => "OpenWindow",
        PlayClientbound::CloseWindow { .. } => "CloseWindow",
        PlayClientbound::SetSlot { .. } => "SetSlot",
        PlayClientbound::WindowItems { .. } => "WindowItems",
        PlayClientbound::WindowProperty { .. } => "WindowProperty",
        PlayClientbound::ConfirmTransaction { .. } => "ConfirmTransaction",
        PlayClientbound::TransactionPing { .. } => "TransactionPing",
        PlayClientbound::PlayerListItem(_) => "PlayerListItem",
        PlayClientbound::PlayerAbilities(_) => "PlayerAbilities",
        PlayClientbound::TabComplete { .. } => "TabComplete",
        PlayClientbound::ScoreboardObjective { .. } => "ScoreboardObjective",
        PlayClientbound::UpdateScore { .. } => "UpdateScore",
        PlayClientbound::DisplayScoreboard { .. } => "DisplayScoreboard",
        PlayClientbound::Teams { .. } => "Teams",
        PlayClientbound::PluginMessage { .. } => "PluginMessage",
        PlayClientbound::Disconnect { .. } => "Disconnect",
        PlayClientbound::ServerDifficulty { .. } => "ServerDifficulty",
        PlayClientbound::Title(_) => "Title",
        PlayClientbound::PlayerListHeaderAndFooter { .. } => "PlayerListHeaderAndFooter",
        PlayClientbound::BlockChangedAck { .. } => "BlockChangedAck",
        PlayClientbound::SetCenterChunk { .. } => "SetCenterChunk",
        PlayClientbound::UpdateViewDistance { .. } => "UpdateViewDistance",
        PlayClientbound::ChunkBatchStart => "ChunkBatchStart",
        PlayClientbound::ChunkBatchFinished { .. } => "ChunkBatchFinished",
        PlayClientbound::PongResponse { .. } => "PongResponse",
        PlayClientbound::UpdateTags => "UpdateTags",
    }
}
