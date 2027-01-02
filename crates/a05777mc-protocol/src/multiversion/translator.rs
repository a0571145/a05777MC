//! Stateful ViaVersion-style bidirectional packet translation engine between canonical
//! `1.8.9` (Protocol 47) packets and all Minecraft Java Edition clients (`47..=778+`).

use crate::error::ProtocolError;
use crate::metadata::{EntityMetadata, MetadataValue};
use crate::multiversion::blocks::{modern_block_name, translate_block_state};
use crate::multiversion::chunk_translator::{
    block_entity_name_to_1_8_action, canonical_block_entity_name,
    convert_block_entity_nbt_for_version, encode_update_light_for_dimension,
    encode_update_light_with_sky_light, extract_sign_lines_from_nbt,
    sign_lines_to_block_entity_nbt, translate_block_state_with_neighbors,
    translate_chunk_data_for_dimension, translate_chunk_data_with_block_entities,
    translate_chunk_data_with_neighbors, translate_chunk_data_with_sky_light,
};
use crate::multiversion::config_phase::{
    build_legacy_registry_codec_nbt_for_version_cached,
    dimension_type_named_nbt_for_version_cached,
};
use crate::multiversion::generated;
use crate::multiversion::items::{
    chat_component_to_legacy_str, decode_slot_with_budget, decode_untrusted_slot_with_budget,
    encode_slot,
};
use crate::multiversion::nbt_text::{write_text_component, NbtBudget, NbtValue};
use crate::multiversion::packet_ids::{ClientboundPacketIds, ServerboundPacketIds, NO_PACKET_ID};
use crate::multiversion::version::ProtocolVersion;
use crate::packets::{
    steer_flags, BlockChangeRecord, ChatPosition, ClientStatusAction, EntityActionKind,
    PlayClientbound, PlayServerbound, PlayerListAction, ResourcePackResult,
    ScoreboardObjectiveMode, TeamMode, TitleAction, UpdateScoreAction, UseEntityAction,
    WireBlockEntity,
};
use crate::state::ConnectionState;
use crate::varint::{PacketReader, PacketWriter};
use bytes::{Bytes, BytesMut};
use a05777mc_types::{
    format_uuid_hyphenated, BlockPos, BlockState, ChatComponent, Dimension, EntityId, ItemStack,
    Location, PlayerAbilities, ProfileProperty,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

static GLOBAL_SOUND_SEED: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);

const LP_VEC3_MAX_QUANTIZED: f64 = 32_766.0;
const LP_VEC3_ABS_MAX: f64 = 1.717_986_918_3e10; // ((1u64 << 34) - 1) as f64
const LP_VEC3_ABS_MIN: f64 = 1.0 / 32_766.0; // ~3.051944088384301e-5

#[inline]
fn sanitize_lp_vec3_component(v: f64) -> f64 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(-LP_VEC3_ABS_MAX, LP_VEC3_ABS_MAX)
    }
}

/// Encodes a 3D vector in Mojang's `1.21.9+` (`>= 773`) compact `LpVec3` wire format.
pub fn write_lp_vec3(w: &mut PacketWriter, x: f64, y: f64, z: f64) {
    let x = sanitize_lp_vec3_component(x);
    let y = sanitize_lp_vec3_component(y);
    let z = sanitize_lp_vec3_component(z);
    let max_coord = x.abs().max(y.abs()).max(z.abs());
    if max_coord < LP_VEC3_ABS_MIN {
        w.write_u8(0);
        return;
    }

    let scale = (max_coord.ceil() as u64).max(1);
    let has_ext = (scale & 3) != scale;
    let flags = if has_ext { (scale & 3) | 4 } else { scale };
    let pack = |v: f64| -> u64 {
        ((v * 0.5 + 0.5) * LP_VEC3_MAX_QUANTIZED)
            .round()
            .clamp(0.0, LP_VEC3_MAX_QUANTIZED) as u64
    };
    let sf = scale as f64;
    let packed: u64 = (pack(x / sf) << 3) | (pack(y / sf) << 18) | (pack(z / sf) << 33) | flags;

    w.write_u8((packed & 0xFF) as u8);
    w.write_u8(((packed >> 8) & 0xFF) as u8);
    w.write_u32((packed >> 16) as u32);
    if has_ext {
        w.write_varint((scale >> 2) as i32);
    }
}

/// Decodes a 3D vector from Mojang's `1.21.9+` (`>= 773`) compact `LpVec3` wire format.
pub fn read_lp_vec3(r: &mut PacketReader<'_>) -> Result<(f64, f64, f64), ProtocolError> {
    let b0 = r.read_u8()?;
    if b0 == 0 {
        return Ok((0.0, 0.0, 0.0));
    }
    let b1 = r.read_u8()?;
    let top = r.read_u32()?;
    let packed: u64 = ((top as u64) << 16) | ((b1 as u64) << 8) | (b0 as u64);
    let mut scale: u64 = (b0 & 0x03) as u64;
    if (b0 & 0x04) != 0 {
        let ext = r.read_varint()?;
        scale |= (ext as u32 as u64) << 2;
    }
    let unpack = |bits: u64| -> f64 {
        (((bits & 0x7FFF).min(32_766) as f64) * 2.0) / LP_VEC3_MAX_QUANTIZED - 1.0
    };
    let sf = scale as f64;
    Ok((
        unpack(packed >> 3) * sf,
        unpack(packed >> 18) * sf,
        unpack(packed >> 33) * sf,
    ))
}

/// Player profile public key carried in `1.19–1.19.2` (`759..=760`) `LoginStart`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfilePublicKey {
    pub timestamp: i64,
    pub public_key: Vec<u8>,
    pub signature: Vec<u8>,
}

/// Verification challenge payload sent in `EncryptionResponse (0x01)`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EncryptionVerifyChallenge {
    /// Standard RSA-encrypted verify token.
    EncryptedToken(Vec<u8>),
    /// `1.19–1.19.2` (`759..=760`) signed salt verification (`has_token == false`).
    SignedSalt { salt: i64, signature: Vec<u8> },
}

/// Encodes a [`BlockPos`] using 1.8–1.13.2 or 1.14+ bit packing depending on `version`.
pub fn write_versioned_position(
    writer: &mut PacketWriter,
    pos: BlockPos,
    version: ProtocolVersion,
) {
    if version.uses_new_position_packing() {
        let packed = ((pos.x as i64 & 0x3FF_FFFF) << 38)
            | ((pos.z as i64 & 0x3FF_FFFF) << 12)
            | (pos.y as i64 & 0xFFF);
        writer.write_i64(packed);
    } else {
        writer.write_position(pos);
    }
}

/// Decodes a [`BlockPos`] using 1.8–1.13.2 or 1.14+ bit packing depending on `version`.
pub fn read_versioned_position(
    reader: &mut PacketReader<'_>,
    version: ProtocolVersion,
) -> Result<BlockPos, ProtocolError> {
    let val = reader.read_i64()?;
    if version.uses_new_position_packing() {
        let x = (val >> 38) as i32;
        let z = ((val << 26) >> 38) as i32;
        let y = ((val << 52) >> 52) as i32;
        Ok(BlockPos::new(x, y, z))
    } else {
        Ok(BlockPos::from_packed_i64(val))
    }
}

/// Maps an outbound 1.8.9 plugin channel name to the target version's channel name.
pub fn translate_channel_outbound(channel: &str, version: ProtocolVersion) -> String {
    if !version.uses_namespaced_plugin_channels() {
        return channel.to_string();
    }
    match channel {
        "MC|Brand" => "minecraft:brand".to_string(),
        "BungeeCord" => "bungeecord:main".to_string(),
        "MC|BOpen" => "minecraft:book_open".to_string(),
        other if other.contains(':') => other.to_string(),
        other => format!("minecraft:{}", other.to_ascii_lowercase().replace('|', "_")),
    }
}

/// Maps an inbound modern plugin channel name back to the canonical 1.8.9 channel name.
pub fn translate_channel_inbound(channel: &str) -> String {
    match channel {
        "minecraft:brand" => "MC|Brand".to_string(),
        "bungeecord:main" => "BungeeCord".to_string(),
        "minecraft:book_open" => "MC|BOpen".to_string(),
        other => other.to_string(),
    }
}

/// Parses the payload of a legacy (`< 1.13` / `< 393`) `"MC|ItemName"` plugin message.
///
/// Vanilla `1.8.9–1.12.2` clients write a single VarInt-prefixed UTF-8 string via
/// `PacketBuffer.writeString(s)`. An empty payload clears the anvil text (matching vanilla
/// `NetHandlerPlayServer`), while truncated or invalid UTF-8 payloads return `None` so they
/// are ignored safely without disconnecting the client.
fn parse_legacy_anvil_item_name(data: &[u8]) -> Option<String> {
    if data.is_empty() {
        return Some(String::new());
    }
    let mut pr = PacketReader::new(data);
    pr.read_string().ok()
}

/// Returns `true` if `pkt` can be translated identically for every viewer on the same
/// [`ProtocolVersion`] without reading or mutating per-connection [`VersionTranslator`] state.
///
/// Stateful packets (`JoinGame`, `Respawn`, `SpawnPosition`, `PlayerPositionAndLook`,
/// `HeldItemChange`, `SpawnPlayer`, `SpawnObject`, `SpawnMob`, `DestroyEntities`,
/// `EntityMetadata`, `AttachEntity`, `ChunkData`, `ChunkDataWithBlockEntities`, `MapChunkBulk`,
/// `OpenWindow`, `CloseWindow`, `SetSlot`, `WindowItems`, `WindowProperty`, `ConfirmTransaction`, `TabComplete`)
/// return `false` so per-player translator tracking remains consistent.
pub const fn is_stateless_play_clientbound(pkt: &PlayClientbound) -> bool {
    matches!(
        pkt,
        PlayClientbound::KeepAlive { .. }
            | PlayClientbound::ChatMessage { .. }
            | PlayClientbound::TimeUpdate { .. }
            | PlayClientbound::EntityEquipment { .. }
            | PlayClientbound::UpdateHealth { .. }
            | PlayClientbound::Animation { .. }
            | PlayClientbound::CollectItem { .. }
            | PlayClientbound::EntityVelocity { .. }
            | PlayClientbound::EntityRelativeMove { .. }
            | PlayClientbound::EntityLook { .. }
            | PlayClientbound::EntityLookAndRelativeMove { .. }
            | PlayClientbound::EntityTeleport { .. }
            | PlayClientbound::EntityHeadLook { .. }
            | PlayClientbound::EntityStatus { .. }
            | PlayClientbound::EntityEffect { .. }
            | PlayClientbound::RemoveEntityEffect { .. }
            | PlayClientbound::SetExperience { .. }
            | PlayClientbound::EntityProperties { .. }
            | PlayClientbound::UpdateBlockEntity { .. }
            | PlayClientbound::BlockAction { .. }
            | PlayClientbound::UpdateSign { .. }
            | PlayClientbound::MultiBlockChange { .. }
            | PlayClientbound::BlockChange { .. }
            | PlayClientbound::Effect { .. }
            | PlayClientbound::SoundEffect { .. }
            | PlayClientbound::Particle { .. }
            | PlayClientbound::ChangeGameState { .. }
            | PlayClientbound::PlayerListItem(_)
            | PlayClientbound::PlayerAbilities(_)
            | PlayClientbound::ScoreboardObjective { .. }
            | PlayClientbound::UpdateScore { .. }
            | PlayClientbound::DisplayScoreboard { .. }
            | PlayClientbound::Teams { .. }
            | PlayClientbound::PluginMessage { .. }
            | PlayClientbound::Disconnect { .. }
            | PlayClientbound::ServerDifficulty { .. }
            | PlayClientbound::Title(_)
            | PlayClientbound::PlayerListHeaderAndFooter { .. }
            | PlayClientbound::BlockChangedAck { .. }
            | PlayClientbound::SetCenterChunk { .. }
            | PlayClientbound::UpdateViewDistance { .. }
            | PlayClientbound::ChunkBatchStart
            | PlayClientbound::ChunkBatchFinished { .. }
            | PlayClientbound::PongResponse { .. }
            | PlayClientbound::TransactionPing { .. }
            | PlayClientbound::UpdateTags
    ) || matches!(
        pkt,
        PlayClientbound::Explosion {
            player_vx,
            player_vy,
            player_vz,
            ..
        } if *player_vx == 0.0 && *player_vy == 0.0 && *player_vz == 0.0
    )
}

thread_local! {
    static TLS_STATELESS_TRANSLATOR: RefCell<VersionTranslator> =
        RefCell::new(VersionTranslator::new(ProtocolVersion::V1_8_9));
}

/// Translates a stateless [`PlayClientbound`] packet into raw `(packet_id, payload)` wire frames
/// for `version`, or returns `None` for stateful packets that depend on per-connection
/// [`VersionTranslator`] state.
pub fn encode_play_clientbound_raw_stateless(
    version: ProtocolVersion,
    pkt: &PlayClientbound,
) -> Option<Vec<(i32, Vec<u8>)>> {
    if !is_stateless_play_clientbound(pkt) {
        return None;
    }
    TLS_STATELESS_TRANSLATOR.with(|cell| {
        let mut translator = cell.borrow_mut();
        translator.version = version;
        translator.cb_ids = version.clientbound_ids_ref();
        translator.sb_ids = version.serverbound_ids_ref();
        if matches!(pkt, PlayClientbound::SoundEffect { .. }) {
            translator.sound_seed_state =
                GLOBAL_SOUND_SEED.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
        }
        translator.encode_play_clientbound(pkt).ok()
    })
}

/// Maximum uncompressed outbound packet size allowed for `version`.
///
/// Vanilla `< 1.17.1` (`< 755`, including `1.8.9`) enforces a 2 MiB decompressed packet limit in
/// `NettyCompressionDecoder`; `1.17.1+` raises it to 8 MiB ([`crate::frame::MAX_PACKET_SIZE`]).
#[inline]
const fn max_outbound_packet_size(version: ProtocolVersion) -> usize {
    if version.protocol < 755 {
        2 * 1024 * 1024
    } else {
        crate::frame::MAX_PACKET_SIZE
    }
}

/// Encodes AND pre-frames one or more stateless broadcast [`PlayClientbound`] packets sequentially
/// into a single unencrypted wire buffer `out` for `(version, compression_threshold)` so all
/// viewers on that protocol/threshold can send all concatenated frames via ONE
/// [`crate::MinecraftStream::buffer_preframed`] call.
///
/// Returns `None` if any packet in `packets` is stateful or exceeds wire limits, leaving `out`
/// truncated back to its original length. Pass `compression_threshold < 0` for uncompressed framing.
pub fn preframe_stateless_packets_into(
    version: ProtocolVersion,
    compression_threshold: i32,
    packets: &[&PlayClientbound],
    out: &mut BytesMut,
) -> Option<()> {
    for pkt in packets {
        if !is_stateless_play_clientbound(pkt) {
            return None;
        }
    }
    let max_outbound = max_outbound_packet_size(version);
    let start_len = out.len();
    TLS_STATELESS_TRANSLATOR.with(|cell| {
        let mut translator = cell.borrow_mut();
        translator.version = version;
        translator.cb_ids = version.clientbound_ids_ref();
        translator.sb_ids = version.serverbound_ids_ref();
        for pkt in packets {
            if matches!(pkt, PlayClientbound::SoundEffect { .. }) {
                translator.sound_seed_state =
                    GLOBAL_SOUND_SEED.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
            }
            let Ok(raw_frames) = translator.encode_play_clientbound(pkt) else {
                out.truncate(start_len);
                return None;
            };
            for (packet_id, payload) in raw_frames {
                if crate::frame::try_preframe_packet_into_with_limit(
                    compression_threshold,
                    max_outbound,
                    packet_id,
                    &payload,
                    out,
                )
                .is_err()
                {
                    out.truncate(start_len);
                    return None;
                }
            }
        }
        Some(())
    })
}

/// Convenience wrapper around [`preframe_stateless_packets_into`] encoding 1 or more stateless
/// [`PlayClientbound`] packets into a single concatenated [`Bytes`] wire buffer.
pub fn preframe_stateless_broadcast_batch(
    version: ProtocolVersion,
    compression_threshold: i32,
    packets: &[&PlayClientbound],
) -> Option<Bytes> {
    let mut buf = BytesMut::with_capacity(packets.len() * 32);
    preframe_stateless_packets_into(version, compression_threshold, packets, &mut buf)?;
    Some(buf.freeze())
}

/// Encodes AND pre-frames (length prefix + optional zlib compression via the thread-local pooled
/// compressor) a stateless broadcast [`PlayClientbound`] packet once per
/// `(version, compression_threshold)` so all viewers can send the resulting [`Bytes`] frames via
/// [`crate::MinecraftStream::buffer_preframed`] with zero per-viewer translation or compression.
///
/// Returns `None` for stateful packets that require per-player [`VersionTranslator`] state (or if
/// a frame exceeds wire limits). Pass `compression_threshold < 0` for uncompressed framing.
pub fn preframe_stateless_broadcast(
    version: ProtocolVersion,
    compression_threshold: i32,
    pkt: &PlayClientbound,
) -> Option<Vec<Bytes>> {
    let raw_frames = encode_play_clientbound_raw_stateless(version, pkt)?;
    let max_outbound = max_outbound_packet_size(version);
    let mut framed = Vec::with_capacity(raw_frames.len());
    for (packet_id, payload) in raw_frames {
        let frame = crate::frame::try_preframe_packet_with_limit(
            compression_threshold,
            max_outbound,
            packet_id,
            &payload,
        )
        .ok()?;
        framed.push(frame);
    }
    Some(framed)
}

#[allow(dead_code)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum SpawnedEntityKind {
    Player,
    ArmorStand,
    Item,
    PrimedTnt,
    Arrow,
    Living,
    Mob,
    Villager,
    IronGolem,
    Creeper,
    Zombie,
    Sheep,
    Slime,
    Ageable,
    Other,
}

impl SpawnedEntityKind {
    const fn is_living(self) -> bool {
        matches!(
            self,
            Self::Player
                | Self::ArmorStand
                | Self::Living
                | Self::Mob
                | Self::Villager
                | Self::IronGolem
                | Self::Creeper
                | Self::Zombie
                | Self::Sheep
                | Self::Slime
                | Self::Ageable
        )
    }

    const fn is_mob(self) -> bool {
        matches!(
            self,
            Self::Mob
                | Self::Villager
                | Self::IronGolem
                | Self::Creeper
                | Self::Zombie
                | Self::Sheep
                | Self::Slime
                | Self::Ageable
        )
    }

    const fn is_ageable(self) -> bool {
        matches!(self, Self::Ageable | Self::Sheep | Self::Villager)
    }
}

/// Per-connection bidirectional protocol translator from canonical `1.8.9` to any target version.
#[derive(Clone, Debug)]
pub struct VersionTranslator {
    pub version: ProtocolVersion,
    pub legacy_pvp_1_8: bool,
    cb_ids: &'static ClientboundPacketIds,
    sb_ids: &'static ServerboundPacketIds,
    current_dimension: Dimension,
    view_distance: i32,
    online_mode: bool,
    compression_enabled: bool,
    next_teleport_id: i32,
    pending_teleports: VecDeque<(i32, Location)>,
    confirmed_teleports: VecDeque<(i32, Location, Option<Location>)>,
    legacy_confirmed_locations: VecDeque<Location>,
    pending_pong_payloads: VecDeque<i64>,
    window_state_id: i32,
    carried_item: Option<ItemStack>,
    window_slot_cache: HashMap<u8, HashMap<i16, Option<ItemStack>>>,
    window_top_slots: HashMap<u8, i16>,
    brewing_stand_windows: HashSet<u8>,
    enchanting_table_windows: HashSet<u8>,
    last_tab_complete_tx: i32,
    last_tab_complete_span: (i32, i32),
    self_entity_id: Option<i32>,
    client_sneaking: bool,
    entity_kinds: HashMap<i32, SpawnedEntityKind>,
    active_hand_entities: HashSet<i32>,
    passenger_to_vehicle: HashMap<i32, i32>,
    vehicle_passengers: HashMap<i32, Vec<i32>>,
    last_action_sequence: Option<i32>,
    last_use_item_on: Option<(i32, Option<i32>, Instant)>,
    last_interact_at: Option<(EntityId, i32, Instant)>,
    pending_use_item_look: Option<(f32, f32)>,
    saw_right_click: bool,
    sound_seed_state: u64,
}

impl VersionTranslator {
    /// Creates a new [`VersionTranslator`] with 1.8-style attack speed enabled on 1.9+ clients.
    pub fn new(version: ProtocolVersion) -> Self {
        Self::with_legacy_pvp(version, true)
    }

    /// Creates a new [`VersionTranslator`] configuring whether `generic.attack_speed = 1024.0` is sent.
    pub fn with_legacy_pvp(version: ProtocolVersion, legacy_pvp_1_8: bool) -> Self {
        Self {
            version,
            legacy_pvp_1_8,
            cb_ids: version.clientbound_ids_ref(),
            sb_ids: version.serverbound_ids_ref(),
            current_dimension: Dimension::Overworld,
            view_distance: 8,
            online_mode: false,
            compression_enabled: false,
            next_teleport_id: 1,
            pending_teleports: VecDeque::new(),
            confirmed_teleports: VecDeque::new(),
            legacy_confirmed_locations: VecDeque::new(),
            pending_pong_payloads: VecDeque::new(),
            window_state_id: 1,
            carried_item: None,
            window_slot_cache: HashMap::new(),
            window_top_slots: HashMap::new(),
            brewing_stand_windows: HashSet::new(),
            enchanting_table_windows: HashSet::new(),
            last_tab_complete_tx: 0,
            last_tab_complete_span: (0, 0),
            self_entity_id: None,
            client_sneaking: false,
            entity_kinds: HashMap::new(),
            active_hand_entities: HashSet::new(),
            passenger_to_vehicle: HashMap::new(),
            vehicle_passengers: HashMap::new(),
            last_action_sequence: None,
            last_use_item_on: None,
            last_interact_at: None,
            pending_use_item_look: None,
            saw_right_click: false,
            sound_seed_state: 0x9E37_79B9_7F4A_7C15,
        }
    }

    pub const fn version(&self) -> ProtocolVersion {
        self.version
    }

    pub const fn current_dimension(&self) -> Dimension {
        self.current_dimension
    }

    pub const fn view_distance(&self) -> i32 {
        self.view_distance
    }

    /// Configures the view/simulation distance sent in `1.14+` `JoinGame` packets.
    pub fn set_view_distance(&mut self, vd: i32) {
        self.view_distance = vd.max(1);
    }

    pub const fn online_mode(&self) -> bool {
        self.online_mode
    }

    /// Configures whether `26.2+` (`>= 776`) `JoinGame` reports `online_mode = true`.
    pub fn set_online_mode(&mut self, online: bool) {
        self.online_mode = online;
    }

    pub const fn compression_enabled(&self) -> bool {
        self.compression_enabled
    }

    /// Configures whether `26.4+` (`>= 778`) `LoginFinished` sets `FLAG_COMPRESSION (0x02)` in its
    /// trailing connection options byte so the client activates previously negotiated compression.
    pub fn set_compression_enabled(&mut self, enabled: bool) {
        self.compression_enabled = enabled;
    }

    pub fn pending_teleport_count(&self) -> usize {
        self.pending_teleports.len()
    }

    /// Pops the oldest verified teleport confirmation as
    /// `(teleport_id, expected_destination, client_reported_location)`.
    ///
    /// Unsolicited `ConfirmTeleportation` packets whose ID was never issued by the server are
    /// ignored and never pushed into this queue.
    pub fn take_confirmed_teleport(&mut self) -> Option<(i32, Location, Option<Location>)> {
        self.confirmed_teleports.pop_front()
    }

    /// Pops the oldest teleport ID confirmed by the client via `ConfirmTeleportation`.
    pub fn take_confirmed_teleport_id(&mut self) -> Option<i32> {
        let (tp_id, _expected_dest, client_loc) = self.confirmed_teleports.pop_front()?;
        if let Some(loc) = client_loc {
            self.legacy_confirmed_locations.push_back(loc);
            if self.legacy_confirmed_locations.len() > 256 {
                self.legacy_confirmed_locations.pop_front();
            }
        }
        Some(tp_id)
    }

    /// Pops the oldest accepted teleport [`Location`] embedded in `26.3+` (`>= 777`) `ConfirmTeleportation`.
    pub fn take_confirmed_teleport_location(&mut self) -> Option<Location> {
        if let Some(loc) = self.legacy_confirmed_locations.pop_front() {
            return Some(loc);
        }
        // Fallback if caller did not call `take_confirmed_teleport_id()` first: scan for any
        // queued entry with a client location and take it cleanly.
        for (_, _, loc_opt) in &mut self.confirmed_teleports {
            if let Some(loc) = loc_opt.take() {
                return Some(loc);
            }
        }
        None
    }

    /// Pops the oldest Play-state `PingRequest` payload (`1.20.2+`) awaiting a `PongResponse`.
    pub fn take_pending_pong_payload(&mut self) -> Option<i64> {
        self.pending_pong_payloads.pop_front()
    }

    pub const fn window_state_id(&self) -> i32 {
        self.window_state_id
    }

    /// Takes the most recently decoded `1.19+` block-change sequence ID, if any.
    pub fn take_action_sequence(&mut self) -> Option<i32> {
        self.last_action_sequence.take()
    }

    /// Takes the `(yaw, pitch)` look aim carried in the most recently decoded `1.21+` (`>= 767`) `UseItem` packet.
    pub fn take_use_item_look(&mut self) -> Option<(f32, f32)> {
        self.pending_use_item_look.take()
    }

    /// Returns `true` (and resets the flag) if the most recently decoded serverbound packet was a
    /// right-click interaction (`UseItem` or `UseItemOn`, including offhand or deduplicated follow-up
    /// packets that return `Ok(None)`), so `1.17+` duplicate `PosRot` filtering stays synchronized.
    pub fn take_saw_right_click(&mut self) -> bool {
        std::mem::take(&mut self.saw_right_click)
    }

    fn next_sound_seed(&mut self) -> i64 {
        self.sound_seed_state = self.sound_seed_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.sound_seed_state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) as i64
    }

    fn reset_world_state(&mut self) {
        self.client_sneaking = false;
        self.entity_kinds.clear();
        self.active_hand_entities.clear();
        self.passenger_to_vehicle.clear();
        self.vehicle_passengers.clear();
        self.carried_item = None;
        self.window_slot_cache.clear();
        self.window_top_slots.clear();
        self.brewing_stand_windows.clear();
        self.enchanting_table_windows.clear();
        self.pending_teleports.clear();
        self.confirmed_teleports.clear();
        self.legacy_confirmed_locations.clear();
        self.last_use_item_on = None;
        self.last_interact_at = None;
        self.pending_use_item_look = None;
    }

    fn open_window_is_enchanting(&self, window_id: u8) -> bool {
        self.enchanting_table_windows.contains(&window_id)
    }

    fn mirror_player_slot_to_open_windows(&mut self, window0_slot: i16, item: &Option<ItemStack>) {
        if !(9..=44).contains(&window0_slot) {
            return;
        }
        let rel = window0_slot - 9;
        for (&open_wid, &top_slots) in &self.window_top_slots {
            if open_wid > 0 {
                let container_slot = top_slots.saturating_add(rel);
                self.window_slot_cache
                    .entry(open_wid)
                    .or_default()
                    .insert(container_slot, item.clone());
            }
        }
    }

    fn alloc_teleport_id(&mut self, dest: Location) -> i32 {
        let id = self.next_teleport_id;
        self.next_teleport_id = self.next_teleport_id.wrapping_add(1).max(1);
        self.pending_teleports.push_back((id, dest));
        if self.pending_teleports.len() > 256 {
            self.pending_teleports.pop_front();
        }
        id
    }

    /// Decodes `LoginStart` across `1.8.9..=26.4+` into `(username, optional_client_uuid, optional_public_key)`.
    pub fn decode_login_start_full(
        &self,
        packet_id: i32,
        payload: &[u8],
    ) -> Result<(String, Option<Uuid>, Option<ProfilePublicKey>), ProtocolError> {
        if packet_id != 0x00 {
            return Err(ProtocolError::UnknownPacketId {
                state: ConnectionState::Login,
                id: packet_id,
            });
        }
        let mut r = PacketReader::new(payload);
        let name = r.read_string_bounded(16)?;
        if self.version.protocol == 759 {
            // 1.19.0: required has_sig boolean + optional ProfilePublicKey
            let has_sig = r.read_bool()?;
            let pub_key = if has_sig {
                Some(ProfilePublicKey {
                    timestamp: r.read_i64()?,
                    public_key: r.read_byte_array()?,
                    signature: r.read_byte_array()?,
                })
            } else {
                None
            };
            return Ok((name, None, pub_key));
        }
        if self.version.protocol == 760 {
            // 1.19.1 - 1.19.2: required has_sig + required has_uuid
            let has_sig = r.read_bool()?;
            let pub_key = if has_sig {
                Some(ProfilePublicKey {
                    timestamp: r.read_i64()?,
                    public_key: r.read_byte_array()?,
                    signature: r.read_byte_array()?,
                })
            } else {
                None
            };
            let has_uuid = r.read_bool()?;
            let uuid = if has_uuid { Some(r.read_uuid()?) } else { None };
            return Ok((name, uuid, pub_key));
        }
        if (761..=763).contains(&self.version.protocol) {
            // 1.19.3 - 1.20.1: required has_uuid boolean + optional UUID
            let has_uuid = r.read_bool()?;
            let uuid = if has_uuid { Some(r.read_uuid()?) } else { None };
            return Ok((name, uuid, None));
        }
        if self.version.protocol >= 764 {
            // 1.20.2 - 26.4+: always 16-byte UUID
            let uuid = r.read_uuid()?;
            return Ok((name, Some(uuid), None));
        }
        Ok((name, None, None))
    }

    /// Decodes `LoginStart` across `1.8.9..=26.4+` into `(username, optional_client_uuid)`.
    pub fn decode_login_start(
        &self,
        packet_id: i32,
        payload: &[u8],
    ) -> Result<(String, Option<Uuid>), ProtocolError> {
        self.decode_login_start_full(packet_id, payload)
            .map(|(name, uuid, _)| (name, uuid))
    }

    /// Encodes `EncryptionRequest (0x01)` for `self.version` (`1.8.9–26.3`, RSA-1024).
    pub fn encode_encryption_request(
        &self,
        server_id: &str,
        public_key: &[u8],
        verify_token: &[u8],
        should_authenticate: bool,
    ) -> (i32, Vec<u8>) {
        let mut w = PacketWriter::new();
        w.write_string(server_id);
        w.write_byte_array(public_key);
        w.write_byte_array(verify_token);
        if self.version.protocol >= 766 {
            w.write_bool(should_authenticate);
        }
        (0x01, w.into_inner())
    }

    /// Encodes `26.4+` (`>= 778`) `ClientboundKeyPacket (0x01)` for X25519 `SessionKeyExchange`:
    /// `salt (i64)`, `server_id (String <= 20)`, `server_key (X509_XDH byte array)`, `should_authenticate (bool)`.
    pub fn encode_v26_4_key_request(
        &self,
        salt: i64,
        server_id: &str,
        server_spki: &[u8],
        should_authenticate: bool,
    ) -> (i32, Vec<u8>) {
        let mut w = PacketWriter::new();
        w.write_i64(salt);
        w.write_string(server_id);
        w.write_byte_array(server_spki);
        w.write_bool(should_authenticate);
        (0x01, w.into_inner())
    }

    /// Decodes `26.4+` (`>= 778`) `ServerboundKeyPacket (0x01)`:
    /// `client_key (X509_XDH byte array <= 384)` + fixed 32-byte `signature` (NO length prefix).
    pub fn decode_v26_4_key_response(
        &self,
        packet_id: i32,
        payload: &[u8],
    ) -> Result<(Vec<u8>, [u8; 32]), ProtocolError> {
        if packet_id != 0x01 {
            return Err(ProtocolError::UnknownPacketId {
                state: ConnectionState::Login,
                id: packet_id,
            });
        }
        let mut r = PacketReader::new(payload);
        let key_len = r.read_varint()?;
        if key_len < 0 {
            return Err(ProtocolError::NegativeLength(key_len));
        }
        let key_len_usize = key_len as usize;
        if key_len_usize > crate::multiversion::session_crypto::MAX_X509_XDH_PUBLIC_KEY_LEN {
            return Err(ProtocolError::InvalidFrame(format!(
                "ServerboundKeyPacket XDH public key length {key_len_usize} exceeds maximum {}",
                crate::multiversion::session_crypto::MAX_X509_XDH_PUBLIC_KEY_LEN
            )));
        }
        let client_spki = r.read_vec(key_len_usize)?;
        let sig_slice = r.read_bytes(32)?;
        let mut signature = [0u8; 32];
        signature.copy_from_slice(sig_slice);
        if !r.is_empty() {
            return Err(ProtocolError::InvalidFrame(format!(
                "trailing {} bytes in 26.4 ServerboundKeyPacket",
                r.remaining()
            )));
        }
        Ok((client_spki, signature))
    }

    /// Encodes `26.4+` (`>= 778`) `ClientboundApplyOptionsPacket (0x06)` (`options: u8`).
    pub fn encode_v26_4_apply_options(&self, options: u8) -> (i32, Vec<u8>) {
        (
            crate::multiversion::session_crypto::CLIENTBOUND_APPLY_OPTIONS_PACKET_ID,
            vec![options],
        )
    }

    /// Decodes `26.4+` (`>= 778`) `ServerboundOptionsAppliedPacket (0x05)` (empty unit payload).
    pub fn decode_v26_4_options_applied(
        &self,
        packet_id: i32,
        payload: &[u8],
    ) -> Result<(), ProtocolError> {
        if packet_id != crate::multiversion::session_crypto::SERVERBOUND_OPTIONS_APPLIED_PACKET_ID {
            return Err(ProtocolError::UnknownPacketId {
                state: ConnectionState::Login,
                id: packet_id,
            });
        }
        if !payload.is_empty() {
            return Err(ProtocolError::InvalidFrame(format!(
                "trailing {} bytes in 26.4 ServerboundOptionsAppliedPacket",
                payload.len()
            )));
        }
        Ok(())
    }

    /// Decodes `EncryptionResponse (0x01)` for `self.version` into `(shared_secret, verify_challenge)`.
    pub fn decode_encryption_response_full(
        &self,
        packet_id: i32,
        payload: &[u8],
    ) -> Result<(Vec<u8>, EncryptionVerifyChallenge), ProtocolError> {
        if packet_id != 0x01 {
            return Err(ProtocolError::UnknownPacketId {
                state: ConnectionState::Login,
                id: packet_id,
            });
        }
        let mut r = PacketReader::new(payload);
        let shared_secret = r.read_byte_array()?;
        if matches!(self.version.protocol, 759 | 760) {
            let has_token = r.read_bool()?;
            if has_token {
                let verify_token = r.read_byte_array()?;
                return Ok((
                    shared_secret,
                    EncryptionVerifyChallenge::EncryptedToken(verify_token),
                ));
            }
            let salt = r.read_i64()?;
            let signature = r.read_byte_array()?;
            return Ok((
                shared_secret,
                EncryptionVerifyChallenge::SignedSalt { salt, signature },
            ));
        }
        let verify_token = r.read_byte_array()?;
        Ok((
            shared_secret,
            EncryptionVerifyChallenge::EncryptedToken(verify_token),
        ))
    }

    /// Decodes `EncryptionResponse (0x01)` for `self.version`.
    pub fn decode_encryption_response(
        &self,
        packet_id: i32,
        payload: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>), ProtocolError> {
        let (shared_secret, challenge) = self.decode_encryption_response_full(packet_id, payload)?;
        match challenge {
            EncryptionVerifyChallenge::EncryptedToken(tok) => Ok((shared_secret, tok)),
            EncryptionVerifyChallenge::SignedSalt { .. } => Err(ProtocolError::InvalidFrame(
                "SignedSalt EncryptionResponse requires decode_encryption_response_full".to_string(),
            )),
        }
    }

    /// Encodes `LoginDisconnect (0x00)` as a protocol-appropriate JSON chat string across all versions.
    pub fn encode_login_disconnect(&self, reason: &ChatComponent) -> (i32, Vec<u8>) {
        let mut w = PacketWriter::new();
        w.write_string(&reason.to_json_string_for_protocol(self.version.protocol));
        (0x00, w.into_inner())
    }

    /// Encodes `LoginSuccess (0x02)` in the exact wire format required by `self.version`.
    pub fn encode_login_success(
        &self,
        uuid: Uuid,
        username: &str,
        properties: &[ProfileProperty],
    ) -> (i32, Vec<u8>) {
        let mut w = PacketWriter::new();
        if self.version.uses_uuid_bytes_in_login_success() {
            w.write_uuid(&uuid);
        } else {
            w.write_string(&format_uuid_hyphenated(&uuid));
        }
        w.write_string(username);

        if self.version.protocol >= 759 {
            w.write_varint(properties.len() as i32);
            for p in properties {
                w.write_string(&p.name);
                w.write_string(&p.value);
                match &p.signature {
                    Some(sig) => {
                        w.write_bool(true);
                        w.write_string(sig);
                    }
                    None => w.write_bool(false),
                }
            }
        }
        if matches!(self.version.protocol, 766 | 767) {
            w.write_bool(false); // strict_error_handling (1.20.5 - 1.21.1 only)
        }
        if self.version.uses_26_2_session_id() {
            w.write_uuid(&uuid); // session_id (26.2+ / protocol >= 776)
        }
        if self.version.uses_26_4_deferred_connection_options() {
            // 26.4+ (`>= 778`): ConnectionOptionsPacket flags (0x01=encryption, 0x02=compression).
            w.write_u8(if self.compression_enabled { 0x02 } else { 0x00 });
        }
        (0x02, w.into_inner())
    }

    /// Translates a canonical 1.8.9 [`PlayClientbound`] packet into one or more wire `(packet_id, payload)` frames,
    /// resolving cross-chunk and world-neighbor `1.13+` (`>= 393`) block states via `get_neighbor`
    /// for `BlockChange`, `MultiBlockChange`, `ChunkData`, `ChunkDataWithBlockEntities`, and
    /// `MapChunkBulk`.
    ///
    /// For `< 393` or any other packet variant, behaves identically to
    /// [`Self::encode_play_clientbound`] without invoking `get_neighbor`.
    pub fn encode_play_clientbound_with_neighbors<F>(
        &mut self,
        pkt: &PlayClientbound,
        get_neighbor: F,
    ) -> Result<Vec<(i32, Vec<u8>)>, ProtocolError>
    where
        F: Fn(BlockPos) -> Option<BlockState>,
    {
        let ver = self.version;
        if !ver.uses_flattened_blocks() {
            return self.encode_play_clientbound(pkt);
        }
        let ids = self.cb_ids;
        match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } => Ok(encode_block_change_with_neighbors(
                *location,
                *block_state,
                ver,
                get_neighbor,
            )),
            PlayClientbound::MultiBlockChange {
                chunk_x,
                chunk_z,
                records,
            } => Ok(encode_multi_block_change_with_neighbors(
                *chunk_x,
                *chunk_z,
                records,
                ver,
                get_neighbor,
            )),
            PlayClientbound::ChunkData {
                chunk_x,
                chunk_z,
                ground_up_continuous,
                primary_bit_mask,
                data,
            } => {
                let mut out = Vec::with_capacity(2);
                if *primary_bit_mask == 0 && data.is_empty() {
                    out.push((
                        ids.unload_chunk,
                        encode_unload_chunk_payload(*chunk_x, *chunk_z, ver),
                    ));
                } else {
                    if (477..=756).contains(&ver.protocol) && ids.update_light != NO_PACKET_ID {
                        let light = encode_update_light_for_dimension(
                            ver,
                            self.current_dimension,
                            *chunk_x,
                            *chunk_z,
                            *primary_bit_mask,
                            data,
                        )?;
                        out.push((ids.update_light, light));
                    }
                    let payload = translate_chunk_data_with_neighbors(
                        ver,
                        self.current_dimension,
                        self.current_dimension == Dimension::Overworld,
                        *chunk_x,
                        *chunk_z,
                        *ground_up_continuous,
                        *primary_bit_mask,
                        data,
                        &[],
                        get_neighbor,
                    )?;
                    out.push((ids.chunk_data, payload));
                }
                Ok(out)
            }
            PlayClientbound::ChunkDataWithBlockEntities {
                chunk_x,
                chunk_z,
                ground_up_continuous,
                primary_bit_mask,
                data,
                block_entities,
            } => {
                let mut out = Vec::with_capacity(2);
                if *primary_bit_mask == 0 && data.is_empty() {
                    out.push((
                        ids.unload_chunk,
                        encode_unload_chunk_payload(*chunk_x, *chunk_z, ver),
                    ));
                } else {
                    if (477..=756).contains(&ver.protocol) && ids.update_light != NO_PACKET_ID {
                        let light = encode_update_light_for_dimension(
                            ver,
                            self.current_dimension,
                            *chunk_x,
                            *chunk_z,
                            *primary_bit_mask,
                            data,
                        )?;
                        out.push((ids.update_light, light));
                    }
                    let payload = translate_chunk_data_with_neighbors(
                        ver,
                        self.current_dimension,
                        self.current_dimension == Dimension::Overworld,
                        *chunk_x,
                        *chunk_z,
                        *ground_up_continuous,
                        *primary_bit_mask,
                        data,
                        block_entities,
                        get_neighbor,
                    )?;
                    out.push((ids.chunk_data, payload));
                }
                Ok(out)
            }
            PlayClientbound::MapChunkBulk {
                sky_light_sent,
                columns,
            } => {
                let mut out = Vec::with_capacity(columns.len() * 2);
                for col in columns {
                    if col.primary_bit_mask == 0 && col.data.is_empty() {
                        out.push((
                            ids.unload_chunk,
                            encode_unload_chunk_payload(col.chunk_x, col.chunk_z, ver),
                        ));
                    } else {
                        if (477..=756).contains(&ver.protocol) && ids.update_light != NO_PACKET_ID {
                            let light = encode_update_light_with_sky_light(
                                ver,
                                self.current_dimension,
                                *sky_light_sent,
                                col.chunk_x,
                                col.chunk_z,
                                col.primary_bit_mask,
                                &col.data,
                            )?;
                            out.push((ids.update_light, light));
                        }
                        let payload = translate_chunk_data_with_neighbors(
                            ver,
                            self.current_dimension,
                            *sky_light_sent,
                            col.chunk_x,
                            col.chunk_z,
                            true,
                            col.primary_bit_mask,
                            &col.data,
                            &[],
                            &get_neighbor,
                        )?;
                        out.push((ids.chunk_data, payload));
                    }
                }
                Ok(out)
            }
            _ => self.encode_play_clientbound(pkt),
        }
    }

    /// Translates a canonical 1.8.9 [`PlayClientbound`] packet into one or more wire `(packet_id, payload)` frames.
    pub fn encode_play_clientbound(
        &mut self,
        pkt: &PlayClientbound,
    ) -> Result<Vec<(i32, Vec<u8>)>, ProtocolError> {
        if self.version.is_native_1_8_9() {
            if matches!(
                pkt,
                PlayClientbound::BlockChangedAck { .. }
                    | PlayClientbound::SetCenterChunk { .. }
                    | PlayClientbound::UpdateViewDistance { .. }
                    | PlayClientbound::ChunkBatchStart
                    | PlayClientbound::ChunkBatchFinished { .. }
                    | PlayClientbound::PongResponse { .. }
                    | PlayClientbound::UpdateTags
            ) {
                return Ok(Vec::new());
            }
            if let PlayClientbound::JoinGame {
                entity_id,
                dimension,
                ..
            } = pkt
            {
                self.reset_world_state();
                self.self_entity_id = Some(entity_id.0);
                self.current_dimension = *dimension;
            } else if let PlayClientbound::Respawn { dimension, .. } = pkt {
                self.reset_world_state();
                self.current_dimension = *dimension;
            }
            match pkt {
                PlayClientbound::SpawnPlayer { entity_id, .. } => {
                    self.entity_kinds.insert(entity_id.0, SpawnedEntityKind::Player);
                }
                PlayClientbound::SpawnObject {
                    entity_id,
                    kind,
                    x,
                    y,
                    z,
                    pitch,
                    yaw,
                    data,
                    velocity,
                } => {
                    let entity_kind = match *kind {
                        2 => SpawnedEntityKind::Item,
                        50 => SpawnedEntityKind::PrimedTnt,
                        60 => SpawnedEntityKind::Arrow,
                        78 => SpawnedEntityKind::ArmorStand,
                        _ => SpawnedEntityKind::Other,
                    };
                    self.entity_kinds.insert(entity_id.0, entity_kind);
                    let wire_data = if velocity.is_some()
                        && *data <= 0
                        && matches!(*kind, 2 | 50 | 60..=66 | 73 | 75)
                    {
                        1
                    } else {
                        *data
                    };
                    let mut w = PacketWriter::new();
                    w.write_varint(entity_id.0);
                    w.write_i8(*kind);
                    w.write_i32(*x);
                    w.write_i32(*y);
                    w.write_i32(*z);
                    w.write_i8(*pitch);
                    w.write_i8(*yaw);
                    w.write_i32(wire_data);
                    if wire_data > 0 {
                        let (vx, vy, vz) = velocity.unwrap_or((0, 0, 0));
                        w.write_i16(vx);
                        w.write_i16(vy);
                        w.write_i16(vz);
                    }
                    return Ok(vec![(0x0E, w.into_inner())]);
                }
                PlayClientbound::SpawnMob {
                    entity_id,
                    mob_type,
                    ..
                } => {
                    let entity_kind = match *mob_type {
                        30 => SpawnedEntityKind::ArmorStand,
                        50 => SpawnedEntityKind::Creeper,
                        54 => SpawnedEntityKind::Zombie,
                        55 | 62 => SpawnedEntityKind::Slime,
                        91 => SpawnedEntityKind::Sheep,
                        90 | 92 | 93 | 95 | 96 | 98 | 100 | 101 => SpawnedEntityKind::Ageable,
                        99 => SpawnedEntityKind::IronGolem,
                        120 => SpawnedEntityKind::Villager,
                        _ => SpawnedEntityKind::Mob,
                    };
                    self.entity_kinds.insert(entity_id.0, entity_kind);
                }
                PlayClientbound::DestroyEntities { entity_ids } => {
                    for id in entity_ids {
                        self.entity_kinds.remove(&id.0);
                        self.active_hand_entities.remove(&id.0);
                        self.detach_entity_state(id.0);
                        if let Some(passengers) = self.vehicle_passengers.remove(&id.0) {
                            for p in passengers {
                                self.passenger_to_vehicle.remove(&p);
                            }
                        }
                    }
                }
                PlayClientbound::EntityMetadata {
                    entity_id,
                    metadata,
                } => {
                    if self.entity_kinds.get(&entity_id.0) == Some(&SpawnedEntityKind::PrimedTnt)
                        && metadata.get(16).is_some()
                    {
                        let mut filtered = EntityMetadata::new();
                        for (&idx, val) in metadata.entries() {
                            if idx != 16 {
                                filtered.set(idx, val.clone());
                            }
                        }
                        let mut w = PacketWriter::new();
                        w.write_varint(entity_id.0);
                        filtered.encode(&mut w);
                        return Ok(vec![(0x1C, w.into_inner())]);
                    }
                }
                PlayClientbound::CloseWindow { window_id } => {
                    self.carried_item = None;
                    self.window_slot_cache.remove(window_id);
                    self.window_top_slots.remove(window_id);
                    self.brewing_stand_windows.remove(window_id);
                    self.enchanting_table_windows.remove(window_id);
                }
                PlayClientbound::SetSlot {
                    window_id,
                    slot,
                    item,
                } => {
                    if *window_id == -1 {
                        self.carried_item = item.clone();
                    } else if *window_id == -2 {
                        if let Some(mapped_slot) =
                            map_player_inventory_slot_to_window0(*slot, false)
                        {
                            let mut w = PacketWriter::new();
                            w.write_i8(0);
                            w.write_i16(mapped_slot);
                            w.write_slot(item);
                            return Ok(vec![(0x2F, w.into_inner())]);
                        }
                        return Ok(Vec::new());
                    }
                }
                PlayClientbound::ChunkData {
                    chunk_x,
                    chunk_z,
                    ground_up_continuous,
                    primary_bit_mask,
                    data,
                } => {
                    let payload = translate_chunk_data_for_dimension(
                        self.version,
                        self.current_dimension,
                        *chunk_x,
                        *chunk_z,
                        *ground_up_continuous,
                        *primary_bit_mask,
                        data,
                    )?;
                    return Ok(vec![(0x21, payload)]);
                }
                PlayClientbound::ChunkDataWithBlockEntities {
                    chunk_x,
                    chunk_z,
                    ground_up_continuous,
                    primary_bit_mask,
                    data,
                    block_entities,
                } => {
                    let mut out = Vec::with_capacity(1 + block_entities.len());
                    let payload = translate_chunk_data_for_dimension(
                        self.version,
                        self.current_dimension,
                        *chunk_x,
                        *chunk_z,
                        *ground_up_continuous,
                        *primary_bit_mask,
                        data,
                    )?;
                    out.push((0x21, payload));
                    if *primary_bit_mask != 0 || !data.is_empty() {
                        append_legacy_chunk_follow_up_block_entities(
                            &mut out,
                            block_entities,
                            self.version,
                            0x35,
                            0x33,
                        );
                    }
                    return Ok(out);
                }
                PlayClientbound::ChatMessage { message, position } => {
                    let mut w = PacketWriter::new();
                    if *position == ChatPosition::ActionBar {
                        // MC-119145: 1.8.9 ignores JSON style fields on ActionBar (position 2).
                        let legacy = chat_component_to_legacy_str(message);
                        w.write_string(&ChatComponent::text(legacy).to_json_string_legacy());
                    } else {
                        w.write_string(&message.to_json_string_legacy());
                    }
                    w.write_u8(position.as_u8());
                    return Ok(vec![(0x02, w.into_inner())]);
                }
                PlayClientbound::OpenWindow {
                    window_id,
                    window_type,
                    window_title,
                    slot_count,
                    entity_id,
                } => {
                    if *window_id > 0 {
                        self.window_slot_cache.retain(|&wid, _| wid == 0);
                        self.window_top_slots.clear();
                        self.brewing_stand_windows.clear();
                        self.enchanting_table_windows.clear();
                        if window_type == "minecraft:enchanting_table" {
                            self.enchanting_table_windows.insert(*window_id);
                        }
                    } else {
                        self.window_slot_cache.remove(window_id);
                    }
                    let mut w = PacketWriter::new();
                    w.write_u8(*window_id);
                    w.write_string(window_type);
                    w.write_string(&window_title.to_json_string_legacy());
                    let wire_slot_count = if matches!(
                        window_type.as_str(),
                        "minecraft:crafting_table" | "minecraft:enchanting_table" | "minecraft:anvil"
                    ) {
                        0
                    } else {
                        *slot_count
                    };
                    w.write_u8(wire_slot_count);
                    if window_type == "EntityHorse" {
                        w.write_i32(entity_id.unwrap_or(0));
                    }
                    return Ok(vec![(0x2D, w.into_inner())]);
                }
                PlayClientbound::UpdateSign { location, lines } => {
                    let mut w = PacketWriter::new();
                    w.write_position(*location);
                    for line in lines {
                        w.write_string(&line.to_json_string_legacy());
                    }
                    return Ok(vec![(0x33, w.into_inner())]);
                }
                PlayClientbound::PlayerListItem(action) => {
                    return Ok(encode_player_list_modern(action, self.version, self.cb_ids));
                }
                PlayClientbound::UpdateScore {
                    score_name,
                    action,
                    objective_name,
                    value,
                } => {
                    let clamped = clamp_scoreboard_entry_1_8(score_name);
                    let mut w = PacketWriter::new();
                    w.write_string(&clamped);
                    w.write_i8(action.as_i8());
                    w.write_string(crate::varint::clamp_utf16_no_trailing_section(
                        objective_name,
                        16,
                    ));
                    if *action == UpdateScoreAction::CreateOrUpdate {
                        w.write_varint(value.unwrap_or(0));
                    }
                    return Ok(vec![(0x3C, w.into_inner())]);
                }
                PlayClientbound::Disconnect { reason } => {
                    let mut w = PacketWriter::new();
                    w.write_string(&reason.to_json_string_legacy());
                    return Ok(vec![(0x40, w.into_inner())]);
                }
                PlayClientbound::Title(action) => {
                    let mut w = PacketWriter::new();
                    match action {
                        TitleAction::SetTitle(text) => {
                            w.write_varint(0);
                            w.write_string(&text.to_json_string_legacy());
                        }
                        TitleAction::SetSubtitle(text) => {
                            w.write_varint(1);
                            w.write_string(&text.to_json_string_legacy());
                        }
                        TitleAction::SetTimes {
                            fade_in,
                            stay,
                            fade_out,
                        } => {
                            w.write_varint(2);
                            w.write_i32(*fade_in);
                            w.write_i32(*stay);
                            w.write_i32(*fade_out);
                        }
                        TitleAction::Hide => w.write_varint(3),
                        TitleAction::Reset => w.write_varint(4),
                    }
                    return Ok(vec![(0x45, w.into_inner())]);
                }
                PlayClientbound::PlayerListHeaderAndFooter { header, footer } => {
                    let mut w = PacketWriter::new();
                    w.write_string(&header.to_json_string_legacy());
                    w.write_string(&footer.to_json_string_legacy());
                    return Ok(vec![(0x47, w.into_inner())]);
                }
                _ => {}
            }
            let mut w = PacketWriter::new();
            use crate::packets::PacketEncode;
            pkt.encode(&mut w);
            return Ok(vec![(pkt.packet_id(), w.into_inner())]);
        }

        let ids = self.cb_ids;
        let ver = self.version;
        let mut out = Vec::new();

        match pkt {
            PlayClientbound::KeepAlive { keep_alive_id } => {
                let mut w = PacketWriter::new();
                if ver.uses_i64_keep_alive() {
                    w.write_i64(*keep_alive_id as i64);
                } else {
                    w.write_varint(*keep_alive_id);
                }
                out.push((ids.keep_alive, w.into_inner()));
            }
            PlayClientbound::JoinGame {
                entity_id,
                gamemode,
                hardcore,
                dimension,
                difficulty,
                max_players,
                level_type,
                reduced_debug_info,
            } => {
                // 26.2+ (>= 776) rejects entity_id == 0 on the client.
                let wire_entity_id = if ver.protocol >= 776 && entity_id.0 == 0 {
                    1
                } else {
                    entity_id.0
                };
                self.reset_world_state();
                self.self_entity_id = Some(wire_entity_id);
                self.current_dimension = *dimension;
                let payload = encode_join_game(
                    ver,
                    EntityId(wire_entity_id),
                    *gamemode,
                    *hardcore,
                    *dimension,
                    *difficulty,
                    *max_players,
                    level_type,
                    *reduced_debug_info,
                    self.view_distance,
                    self.online_mode,
                );
                out.push((ids.join_game, payload));

                if self.legacy_pvp_1_8 && ver.requires_legacy_attack_speed_attr() {
                    out.push((
                        ids.entity_properties,
                        encode_legacy_attack_speed_packet(ver, wire_entity_id),
                    ));
                }
            }
            PlayClientbound::ChatMessage { message, position } => {
                let mut w = PacketWriter::new();
                if ver.protocol >= 759 {
                    write_text_component(&mut w, message, ver);
                    if ver.protocol == 759 {
                        w.write_varint(if *position == ChatPosition::ActionBar { 2 } else { 1 });
                    } else {
                        w.write_bool(*position == ChatPosition::ActionBar);
                    }
                    out.push((ids.system_chat, w.into_inner()));
                } else {
                    if *position == ChatPosition::ActionBar && ver.protocol <= 210 {
                        // MC-119145: 1.9–1.10.2 ignore JSON style fields on ActionBar (position 2).
                        let legacy = chat_component_to_legacy_str(message);
                        w.write_string(&ChatComponent::text(legacy).to_json_string_legacy());
                    } else {
                        write_text_component(&mut w, message, ver);
                    }
                    w.write_u8(position.as_u8());
                    if ver.protocol >= 735 {
                        w.write_uuid(&Uuid::nil());
                    }
                    out.push((ids.chat, w.into_inner()));
                }
            }
            PlayClientbound::TimeUpdate {
                world_age,
                time_of_day,
            } => {
                let mut w = PacketWriter::new();
                if ver.uses_world_clocks() {
                    // 26.1+ (>= 775): World Clocks
                    w.write_i64(*world_age);
                    w.write_varint(1);
                    w.write_varint(0);
                    w.write_varlong(time_of_day.saturating_abs());
                    w.write_f32(0.0);
                    w.write_f32(if *time_of_day < 0 { 0.0 } else { 1.0 });
                } else if ver.protocol >= 768 {
                    // 1.21.2 - 1.21.11: non-negative time_of_day + tick_day_time bool
                    w.write_i64(*world_age);
                    w.write_i64(time_of_day.saturating_abs());
                    w.write_bool(*time_of_day >= 0);
                } else {
                    w.write_i64(*world_age);
                    w.write_i64(*time_of_day);
                }
                out.push((ids.time_update, w.into_inner()));
            }
            PlayClientbound::EntityEquipment {
                entity_id,
                slot,
                item,
            } => {
                out.push((
                    ids.entity_equipment,
                    encode_entity_equipment_packet(*entity_id, *slot, item, ver),
                ));
            }
            PlayClientbound::SpawnPosition { location } => {
                let mut w = PacketWriter::new();
                if ver.protocol >= 773 {
                    w.write_string(dimension_world_name(self.current_dimension));
                    write_versioned_position(&mut w, *location, ver);
                    w.write_f32(0.0);
                    w.write_f32(0.0);
                } else {
                    write_versioned_position(&mut w, *location, ver);
                    if ver.protocol >= 755 {
                        w.write_f32(0.0);
                    }
                }
                out.push((ids.spawn_position, w.into_inner()));
            }
            PlayClientbound::UpdateHealth {
                health,
                food,
                food_saturation,
            } => {
                let mut w = PacketWriter::new();
                w.write_f32(*health);
                w.write_varint(*food);
                w.write_f32(*food_saturation);
                out.push((ids.update_health, w.into_inner()));
            }
            PlayClientbound::Respawn {
                dimension,
                difficulty,
                gamemode,
                level_type,
            } => {
                self.reset_world_state();
                self.current_dimension = *dimension;
                let payload = encode_respawn(ver, *dimension, *difficulty, *gamemode, level_type);
                out.push((ids.respawn, payload));

                // 1.9 - 1.19.2 clients reset player attributes on Respawn; re-apply legacy attack speed.
                if self.legacy_pvp_1_8 && ver.requires_legacy_attack_speed_attr() && ver.protocol < 761
                {
                    if let Some(self_id) = self.self_entity_id {
                        out.push((
                            ids.entity_properties,
                            encode_legacy_attack_speed_packet(ver, self_id),
                        ));
                    }
                }
            }
            PlayClientbound::PlayerPositionAndLook {
                x,
                y,
                z,
                yaw,
                pitch,
                flags,
            } => {
                let teleport_id =
                    self.alloc_teleport_id(Location::new(*x, *y, *z, *yaw, *pitch, false));
                let mut w = PacketWriter::new();
                if ver.uses_new_player_pos_sync() {
                    w.write_varint(teleport_id);
                    w.write_f64(*x);
                    w.write_f64(*y);
                    w.write_f64(*z);
                    w.write_f64(0.0);
                    w.write_f64(0.0);
                    w.write_f64(0.0);
                    w.write_f32(*yaw);
                    w.write_f32(*pitch);
                    // Preserve momentum on relative position axes (bits 5..=7 mirror bits 0..=2).
                    let modern_flags = (*flags as i32) | (((*flags & 0x07) as i32) << 5);
                    w.write_i32(modern_flags);
                } else {
                    w.write_f64(*x);
                    w.write_f64(*y);
                    w.write_f64(*z);
                    w.write_f32(*yaw);
                    w.write_f32(*pitch);
                    w.write_u8(*flags);
                    w.write_varint(teleport_id);
                    if (755..=761).contains(&ver.protocol) {
                        w.write_bool(false);
                    }
                }
                out.push((ids.player_position_and_look, w.into_inner()));
            }
            PlayClientbound::HeldItemChange { slot } => {
                let mut w = PacketWriter::new();
                if ver.protocol >= 768 {
                    w.write_varint(*slot as i32);
                } else {
                    w.write_i8(*slot);
                }
                out.push((ids.held_item_change, w.into_inner()));
            }
            PlayClientbound::Animation {
                entity_id,
                animation,
            } => {
                if ver.protocol >= 762 && *animation == 1 && ids.hurt_animation != NO_PACKET_ID {
                    let mut w = PacketWriter::new();
                    w.write_varint(entity_id.0);
                    w.write_f32(0.0);
                    out.push((ids.hurt_animation, w.into_inner()));
                } else if ver.protocol >= 777 {
                    // 26.3+ (>= 777): arm swings moved to `SWING_ANIMATION` (0x7B),
                    // and `ANIMATE` actions were renumbered: 2->0 (wake up), 4->1 (crit), 5->2 (magic crit).
                    match *animation {
                        0 | 3 if ids.swing_animation != NO_PACKET_ID => {
                            let mut w = PacketWriter::new();
                            w.write_varint(entity_id.0);
                            w.write_varint(if *animation == 0 { 0 } else { 1 }); // MAIN_HAND / OFF_HAND
                            w.write_varint(1); // SwingAnimation type: 1 = "whack" (0="none", 1="whack", 2="stab")
                            w.write_varint(6); // default duration = 6 ticks
                            out.push((ids.swing_animation, w.into_inner()));
                        }
                        2 => {
                            let mut w = PacketWriter::new();
                            w.write_varint(entity_id.0);
                            w.write_u8(0); // wake up
                            out.push((ids.animation, w.into_inner()));
                        }
                        4 => {
                            let mut w = PacketWriter::new();
                            w.write_varint(entity_id.0);
                            w.write_u8(1); // crit
                            out.push((ids.animation, w.into_inner()));
                        }
                        5 => {
                            let mut w = PacketWriter::new();
                            w.write_varint(entity_id.0);
                            w.write_u8(2); // magic crit
                            out.push((ids.animation, w.into_inner()));
                        }
                        _ => {}
                    }
                } else {
                    let mut w = PacketWriter::new();
                    w.write_varint(entity_id.0);
                    w.write_u8(*animation);
                    out.push((ids.animation, w.into_inner()));
                }
            }
            PlayClientbound::SpawnPlayer {
                entity_id,
                player_uuid,
                x,
                y,
                z,
                yaw,
                pitch,
                current_item,
                metadata,
            } => {
                self.entity_kinds.insert(entity_id.0, SpawnedEntityKind::Player);
                let fx = *x as f64 / 32.0;
                let fy = *y as f64 / 32.0;
                let fz = *z as f64 / 32.0;
                if ver.uses_modern_spawn_entity_for_players() {
                    let mut w = PacketWriter::new();
                    w.write_varint(entity_id.0);
                    w.write_uuid(player_uuid);
                    w.write_varint(generated::player_entity_type_id(ver.protocol));
                    w.write_f64(fx);
                    w.write_f64(fy);
                    w.write_f64(fz);
                    if ver.uses_lp_vec3() {
                        write_lp_vec3(&mut w, 0.0, 0.0, 0.0);
                        w.write_i8(*pitch);
                        w.write_i8(*yaw);
                        w.write_i8(*yaw);
                        w.write_varint(0);
                    } else {
                        w.write_i8(*pitch);
                        w.write_i8(*yaw);
                        w.write_i8(*yaw);
                        w.write_varint(0);
                        w.write_i16(0);
                        w.write_i16(0);
                        w.write_i16(0);
                    }
                    out.push((ids.spawn_object, w.into_inner()));
                    if !metadata.is_empty() {
                        out.push((
                            ids.entity_metadata,
                            encode_entity_metadata_packet(
                                *entity_id,
                                metadata,
                                ver,
                                SpawnedEntityKind::Player,
                                &mut self.active_hand_entities,
                            ),
                        ));
                    }
                } else {
                    let mut w = PacketWriter::new();
                    w.write_varint(entity_id.0);
                    w.write_uuid(player_uuid);
                    w.write_f64(fx);
                    w.write_f64(fy);
                    w.write_f64(fz);
                    w.write_i8(*yaw);
                    w.write_i8(*pitch);
                    if ver.protocol < 573 {
                        encode_entity_metadata_entries(
                            &mut w,
                            entity_id.0,
                            metadata,
                            ver,
                            SpawnedEntityKind::Player,
                            &mut self.active_hand_entities,
                        );
                    }
                    out.push((ids.spawn_player, w.into_inner()));
                    if ver.protocol >= 573 && !metadata.is_empty() {
                        out.push((
                            ids.entity_metadata,
                            encode_entity_metadata_packet(
                                *entity_id,
                                metadata,
                                ver,
                                SpawnedEntityKind::Player,
                                &mut self.active_hand_entities,
                            ),
                        ));
                    }
                }
                if *current_item > 0 {
                    let item = Some(ItemStack::new(*current_item, 1, 0));
                    out.push((
                        ids.entity_equipment,
                        encode_entity_equipment_packet(*entity_id, 0, &item, ver),
                    ));
                }
            }
            PlayClientbound::CollectItem {
                collected_entity_id,
                collector_entity_id,
                pickup_item_count,
            } => {
                if ids.collect_item == NO_PACKET_ID {
                    return Ok(Vec::new());
                }
                let mut w = PacketWriter::new();
                w.write_varint(collected_entity_id.0);
                w.write_varint(collector_entity_id.0);
                if ver.protocol >= 315 {
                    w.write_varint((*pickup_item_count).max(1));
                }
                out.push((ids.collect_item, w.into_inner()));
            }
            PlayClientbound::SpawnObject {
                entity_id,
                kind,
                x,
                y,
                z,
                pitch,
                yaw,
                data,
                velocity,
            } => {
                let entity_kind = match *kind {
                    2 => SpawnedEntityKind::Item,
                    50 => SpawnedEntityKind::PrimedTnt,
                    60 => SpawnedEntityKind::Arrow,
                    78 => SpawnedEntityKind::ArmorStand,
                    _ => SpawnedEntityKind::Other,
                };
                self.entity_kinds.insert(entity_id.0, entity_kind);
                let mut w = PacketWriter::new();
                w.write_varint(entity_id.0);
                w.write_uuid(&synthetic_entity_uuid(0x01, entity_id.0));
                if ver.protocol >= 477 {
                    w.write_varint(generated::object_type_to_wire(ver.protocol, *kind));
                } else {
                    w.write_i8(*kind);
                }
                w.write_f64(*x as f64 / 32.0);
                w.write_f64(*y as f64 / 32.0);
                w.write_f64(*z as f64 / 32.0);
                let wire_data = if *kind == 70 && ver.protocol >= 393 {
                    // 1.8.9 FallingBlock data encodes (block_id | (meta << 12)).
                    let raw = *data as u32;
                    let block_id = (raw & 0x0FFF) as u16;
                    let meta = ((raw >> 12) & 0x0F) as u8;
                    translate_block_state(BlockState::new(block_id, meta), ver)
                } else if *kind == 60 && *data > 0 {
                    // 1.9+ Arrow data = shooter_entity_id + 1 (0 means no owner).
                    data.saturating_add(1)
                } else {
                    *data
                };
                let (vx, vy, vz) = velocity.unwrap_or((0, 0, 0));
                if ver.uses_lp_vec3() {
                    write_lp_vec3(
                        &mut w,
                        vx as f64 / 8000.0,
                        vy as f64 / 8000.0,
                        vz as f64 / 8000.0,
                    );
                    w.write_i8(*pitch);
                    w.write_i8(*yaw);
                    w.write_i8(*yaw); // head_yaw
                    w.write_varint(wire_data);
                } else {
                    w.write_i8(*pitch);
                    w.write_i8(*yaw);
                    if ver.protocol >= 759 {
                        w.write_i8(*yaw); // head_yaw
                        w.write_varint(wire_data);
                    } else {
                        w.write_i32(wire_data);
                    }
                    w.write_i16(vx);
                    w.write_i16(vy);
                    w.write_i16(vz);
                }
                out.push((ids.spawn_object, w.into_inner()));
                if *kind == 73 && *data != 0 && ids.entity_metadata != NO_PACKET_ID {
                    // 1.9–26.4.1+: ThrownPotion ignores SpawnObject.data and renders default blue
                    // water unless a trailing EntityMetadata sets DATA_ITEM_STACK to the splash
                    // potion ItemStack (with 0x4000 splash bit guaranteed).
                    let slot = Some(ItemStack::new(373, 1, (*data as i16) | 0x4000));
                    let mut mw = PacketWriter::new();
                    mw.write_varint(entity_id.0);
                    mw.write_u8(thrown_item_slot_index(ver));
                    mw.write_varint(modern_slot_type_id(ver));
                    encode_slot(&mut mw, &slot, ver);
                    mw.write_u8(0xFF);
                    out.push((ids.entity_metadata, mw.into_inner()));
                }
            }
            PlayClientbound::SpawnMob {
                entity_id,
                mob_type,
                x,
                y,
                z,
                yaw,
                pitch,
                head_pitch,
                vx,
                vy,
                vz,
                metadata,
            } => {
                let entity_kind = match *mob_type {
                    30 => SpawnedEntityKind::ArmorStand,
                    50 => SpawnedEntityKind::Creeper,
                    54 => SpawnedEntityKind::Zombie,
                    55 | 62 => SpawnedEntityKind::Slime,
                    91 => SpawnedEntityKind::Sheep,
                    90 | 92 | 93 | 95 | 96 | 98 | 100 | 101 => SpawnedEntityKind::Ageable,
                    99 => SpawnedEntityKind::IronGolem,
                    120 => SpawnedEntityKind::Villager,
                    _ => SpawnedEntityKind::Mob,
                };
                self.entity_kinds.insert(entity_id.0, entity_kind);
                let mut w = PacketWriter::new();
                w.write_varint(entity_id.0);
                w.write_uuid(&synthetic_entity_uuid(0x02, entity_id.0));
                // 1.9–1.10.2 (`107..=210`) writes SpawnMob entity type as u8;
                // 1.11+ (`>= 315`) writes VarInt; 1.13+ maps via generated registry.
                let wire_mob_type = if ver.uses_flattened_blocks() {
                    if *mob_type == 30 {
                        generated::object_type_to_wire(ver.protocol, 78) // minecraft:armor_stand
                    } else {
                        generated::mob_type_to_wire(ver.protocol, *mob_type)
                    }
                } else {
                    *mob_type as i32
                };
                if ver.protocol < 315 {
                    w.write_u8(wire_mob_type as u8);
                } else {
                    w.write_varint(wire_mob_type);
                }
                w.write_f64(*x as f64 / 32.0);
                w.write_f64(*y as f64 / 32.0);
                w.write_f64(*z as f64 / 32.0);
                if ver.uses_lp_vec3() {
                    write_lp_vec3(
                        &mut w,
                        *vx as f64 / 8000.0,
                        *vy as f64 / 8000.0,
                        *vz as f64 / 8000.0,
                    );
                    w.write_i8(*pitch);
                    w.write_i8(*yaw);
                    w.write_i8(*head_pitch);
                    w.write_varint(0);
                } else {
                    if ver.protocol >= 759 {
                        w.write_i8(*pitch);
                        w.write_i8(*yaw);
                        w.write_i8(*head_pitch);
                        w.write_varint(0);
                    } else {
                        w.write_i8(*yaw);
                        w.write_i8(*pitch);
                        w.write_i8(*head_pitch);
                    }
                    w.write_i16(*vx);
                    w.write_i16(*vy);
                    w.write_i16(*vz);
                    if ver.protocol < 573 {
                        encode_entity_metadata_entries(
                            &mut w,
                            entity_id.0,
                            metadata,
                            ver,
                            entity_kind,
                            &mut self.active_hand_entities,
                        );
                    }
                }
                out.push((ids.spawn_mob, w.into_inner()));
                if ver.protocol >= 573 && !metadata.is_empty() {
                    out.push((
                        ids.entity_metadata,
                        encode_entity_metadata_packet(
                            *entity_id,
                            metadata,
                            ver,
                            entity_kind,
                            &mut self.active_hand_entities,
                        ),
                    ));
                }
            }
            PlayClientbound::EntityVelocity {
                entity_id,
                velocity_x,
                velocity_y,
                velocity_z,
            } => {
                let mut w = PacketWriter::new();
                w.write_varint(entity_id.0);
                if ver.uses_lp_vec3() {
                    write_lp_vec3(
                        &mut w,
                        *velocity_x as f64 / 8000.0,
                        *velocity_y as f64 / 8000.0,
                        *velocity_z as f64 / 8000.0,
                    );
                } else {
                    w.write_i16(*velocity_x);
                    w.write_i16(*velocity_y);
                    w.write_i16(*velocity_z);
                }
                out.push((ids.entity_velocity, w.into_inner()));
            }
            PlayClientbound::DestroyEntities { entity_ids } => {
                for id in entity_ids {
                    self.entity_kinds.remove(&id.0);
                    self.active_hand_entities.remove(&id.0);
                    self.detach_entity_state(id.0);
                    if let Some(passengers) = self.vehicle_passengers.remove(&id.0) {
                        for p in passengers {
                            self.passenger_to_vehicle.remove(&p);
                        }
                    }
                }
                if ver.protocol == 755 {
                    for id in entity_ids {
                        let mut w = PacketWriter::new();
                        w.write_varint(id.0);
                        out.push((ids.destroy_entities, w.into_inner()));
                    }
                } else {
                    let mut w = PacketWriter::new();
                    w.write_varint(entity_ids.len() as i32);
                    for id in entity_ids {
                        w.write_varint(id.0);
                    }
                    out.push((ids.destroy_entities, w.into_inner()));
                }
            }
            PlayClientbound::EntityRelativeMove {
                entity_id,
                delta_x,
                delta_y,
                delta_z,
                on_ground,
            } => {
                let mut w = PacketWriter::new();
                w.write_varint(entity_id.0);
                if ver.uses_26_4_entity_movement() {
                    // 26.4+ (>= 778): flags (bit0=on_ground, bit1..=stepCount=1), start_immediately(bool),
                    // ticks(3), dx, dy, dz.
                    w.write_varint(i32::from(*on_ground) | 2);
                    w.write_bool(false); // start_immediately
                    w.write_varint(3);
                    w.write_i16((*delta_x as i16) * 128);
                    w.write_i16((*delta_y as i16) * 128);
                    w.write_i16((*delta_z as i16) * 128);
                } else if ver.protocol >= 777 {
                    // 26.3 (777): flags (bit0=on_ground, bit1=SINGLE_STEP), interpolation_steps(3), dx, dy, dz.
                    w.write_varint(i32::from(*on_ground) | 2);
                    w.write_varint(3);
                    w.write_i16((*delta_x as i16) * 128);
                    w.write_i16((*delta_y as i16) * 128);
                    w.write_i16((*delta_z as i16) * 128);
                } else {
                    w.write_i16((*delta_x as i16) * 128);
                    w.write_i16((*delta_y as i16) * 128);
                    w.write_i16((*delta_z as i16) * 128);
                    w.write_bool(*on_ground);
                }
                out.push((ids.entity_relative_move, w.into_inner()));
            }
            PlayClientbound::EntityLook {
                entity_id,
                yaw,
                pitch,
                on_ground,
            } => {
                let mut w = PacketWriter::new();
                w.write_varint(entity_id.0);
                if ver.protocol >= 777 {
                    // 26.3+ (>= 777): on_ground moved before yaw and pitch.
                    w.write_bool(*on_ground);
                    w.write_i8(*yaw);
                    w.write_i8(*pitch);
                } else {
                    w.write_i8(*yaw);
                    w.write_i8(*pitch);
                    w.write_bool(*on_ground);
                }
                out.push((ids.entity_look, w.into_inner()));
            }
            PlayClientbound::EntityLookAndRelativeMove {
                entity_id,
                delta_x,
                delta_y,
                delta_z,
                yaw,
                pitch,
                on_ground,
            } => {
                let mut w = PacketWriter::new();
                w.write_varint(entity_id.0);
                if ver.uses_26_4_entity_movement() {
                    // 26.4+ (>= 778): flags (bit0=on_ground, bit1..=stepCount=1), start_immediately(bool),
                    // ticks(3), dx, dy, dz, yaw, pitch.
                    w.write_varint(i32::from(*on_ground) | 2);
                    w.write_bool(false); // start_immediately
                    w.write_varint(3);
                    w.write_i16((*delta_x as i16) * 128);
                    w.write_i16((*delta_y as i16) * 128);
                    w.write_i16((*delta_z as i16) * 128);
                    w.write_i8(*yaw);
                    w.write_i8(*pitch);
                } else if ver.protocol >= 777 {
                    // 26.3 (777): flags (bit0=on_ground, bit1=SINGLE_STEP), interpolation_steps(3), dx, dy, dz, yaw, pitch.
                    w.write_varint(i32::from(*on_ground) | 2);
                    w.write_varint(3);
                    w.write_i16((*delta_x as i16) * 128);
                    w.write_i16((*delta_y as i16) * 128);
                    w.write_i16((*delta_z as i16) * 128);
                    w.write_i8(*yaw);
                    w.write_i8(*pitch);
                } else {
                    w.write_i16((*delta_x as i16) * 128);
                    w.write_i16((*delta_y as i16) * 128);
                    w.write_i16((*delta_z as i16) * 128);
                    w.write_i8(*yaw);
                    w.write_i8(*pitch);
                    w.write_bool(*on_ground);
                }
                out.push((ids.entity_look_and_relative_move, w.into_inner()));
            }
            PlayClientbound::EntityTeleport {
                entity_id,
                x,
                y,
                z,
                yaw,
                pitch,
                on_ground,
            } => {
                let fx = *x as f64 / 32.0;
                let fy = *y as f64 / 32.0;
                let fz = *z as f64 / 32.0;
                if ver.uses_26_4_entity_movement() && ids.entity_position_sync != NO_PACKET_ID {
                    // 26.4+ (>= 778): PositionPath::Stepped (+ start_immediately bool) + y_head_rot f32.
                    let mut w = PacketWriter::new();
                    w.write_varint(entity_id.0);
                    w.write_varint(1); // PositionPath::Type::STEPPED
                    w.write_varint(1); // 1 step
                    w.write_f64(fx);
                    w.write_f64(fy);
                    w.write_f64(fz);
                    w.write_varint(3); // tickOffset
                    w.write_bool(false); // startImmediately
                    let yaw_deg = (*yaw as f32) * 360.0 / 256.0;
                    w.write_f32(yaw_deg);
                    w.write_f32((*pitch as f32) * 360.0 / 256.0);
                    w.write_f32(yaw_deg); // yHeadRot
                    w.write_bool(*on_ground);
                    out.push((ids.entity_position_sync, w.into_inner()));
                } else if ver.protocol >= 777 && ids.entity_position_sync != NO_PACKET_ID {
                    // 26.3 (777): stepped EntityPositionSync (no delta velocity).
                    let mut w = PacketWriter::new();
                    w.write_varint(entity_id.0);
                    w.write_varint(1); // Stepped
                    w.write_varint(1); // 1 step
                    w.write_f64(fx);
                    w.write_f64(fy);
                    w.write_f64(fz);
                    w.write_varint(3); // interpolation_steps
                    w.write_f32((*yaw as f32) * 360.0 / 256.0);
                    w.write_f32((*pitch as f32) * 360.0 / 256.0);
                    w.write_bool(*on_ground);
                    out.push((ids.entity_position_sync, w.into_inner()));
                } else if ver.uses_new_player_pos_sync() && ids.entity_position_sync != NO_PACKET_ID
                {
                    // 1.21.2 - 26.2 (768..=776): ClientboundEntityPositionSyncPacket updates the
                    // client's `VecDeltaCodec` base (`entity.syncPacketPositionCodec(x, y, z)`),
                    // matching Vanilla `ServerEntity.sendChanges()`. `ClientboundTeleportEntityPacket`
                    // does NOT sync `VecDeltaCodec`, causing subsequent `EntityRelativeMove` packets
                    // to snap remote entities back to pre-teleport coordinates or drift vertically.
                    let mut w = PacketWriter::new();
                    w.write_varint(entity_id.0);
                    w.write_f64(fx);
                    w.write_f64(fy);
                    w.write_f64(fz);
                    w.write_f64(0.0);
                    w.write_f64(0.0);
                    w.write_f64(0.0);
                    w.write_f32((*yaw as f32) * 360.0 / 256.0);
                    w.write_f32((*pitch as f32) * 360.0 / 256.0);
                    w.write_bool(*on_ground);
                    out.push((ids.entity_position_sync, w.into_inner()));
                } else if ver.uses_new_player_pos_sync() {
                    // Fallback when `entity_position_sync` is unavailable (unreachable for 768..=776).
                    let mut w = PacketWriter::new();
                    w.write_varint(entity_id.0);
                    w.write_f64(fx);
                    w.write_f64(fy);
                    w.write_f64(fz);
                    w.write_f64(0.0);
                    w.write_f64(0.0);
                    w.write_f64(0.0);
                    w.write_f32((*yaw as f32) * 360.0 / 256.0);
                    w.write_f32((*pitch as f32) * 360.0 / 256.0);
                    w.write_i32(0xE0); // DELTA_X | DELTA_Y | DELTA_Z
                    w.write_bool(*on_ground);
                    out.push((ids.entity_teleport, w.into_inner()));
                } else {
                    let mut w = PacketWriter::new();
                    w.write_varint(entity_id.0);
                    w.write_f64(fx);
                    w.write_f64(fy);
                    w.write_f64(fz);
                    w.write_i8(*yaw);
                    w.write_i8(*pitch);
                    w.write_bool(*on_ground);
                    out.push((ids.entity_teleport, w.into_inner()));
                }
            }
            PlayClientbound::EntityHeadLook {
                entity_id,
                head_yaw,
            } => {
                let mut w = PacketWriter::new();
                w.write_varint(entity_id.0);
                w.write_i8(*head_yaw);
                out.push((ids.entity_head_look, w.into_inner()));
            }
            PlayClientbound::EntityStatus { entity_id, status } => {
                if ids.entity_event != NO_PACKET_ID {
                    let mut w = PacketWriter::new();
                    w.write_i32(entity_id.0);
                    w.write_i8(*status);
                    out.push((ids.entity_event, w.into_inner()));
                }
                if ver.protocol >= 762 && *status == 2 && ids.hurt_animation != NO_PACKET_ID {
                    let mut hw = PacketWriter::new();
                    hw.write_varint(entity_id.0);
                    hw.write_f32(0.0);
                    out.push((ids.hurt_animation, hw.into_inner()));
                }
            }
            PlayClientbound::AttachEntity {
                entity_id,
                vehicle_id,
                leash,
            } => {
                if *leash {
                    if ids.attach_entity != NO_PACKET_ID {
                        let mut w = PacketWriter::new();
                        w.write_i32(*entity_id);
                        w.write_i32(*vehicle_id);
                        out.push((ids.attach_entity, w.into_inner()));
                    }
                } else if ids.set_passengers != NO_PACKET_ID {
                    if *vehicle_id >= 0 {
                        if let Some((old_vehicle, remaining)) = self.detach_entity_state(*entity_id)
                        {
                            if old_vehicle != *vehicle_id {
                                out.push((
                                    ids.set_passengers,
                                    encode_set_passengers(old_vehicle, &remaining),
                                ));
                            }
                        }
                        self.passenger_to_vehicle.insert(*entity_id, *vehicle_id);
                        let passengers = self.vehicle_passengers.entry(*vehicle_id).or_default();
                        if !passengers.contains(entity_id) {
                            passengers.push(*entity_id);
                        }
                        out.push((
                            ids.set_passengers,
                            encode_set_passengers(*vehicle_id, passengers),
                        ));
                    } else if let Some((old_vehicle, remaining)) =
                        self.detach_entity_state(*entity_id)
                    {
                        out.push((
                            ids.set_passengers,
                            encode_set_passengers(old_vehicle, &remaining),
                        ));
                    }
                }
            }
            PlayClientbound::EntityMetadata {
                entity_id,
                metadata,
            } => {
                let kind = self.entity_kinds.get(&entity_id.0).copied().unwrap_or_else(|| {
                    if self.self_entity_id == Some(entity_id.0) {
                        SpawnedEntityKind::Player
                    } else {
                        SpawnedEntityKind::Other
                    }
                });
                out.push((
                    ids.entity_metadata,
                    encode_entity_metadata_packet(
                        *entity_id,
                        metadata,
                        ver,
                        kind,
                        &mut self.active_hand_entities,
                    ),
                ));
            }
            PlayClientbound::EntityEffect {
                entity_id,
                effect_id,
                amplifier,
                duration,
                hide_particles,
            } => {
                let mut w = PacketWriter::new();
                w.write_varint(entity_id.0);
                if ver.protocol >= 758 {
                    w.write_varint(generated::mob_effect_to_wire(
                        ver.protocol,
                        *effect_id as u8,
                    ));
                } else {
                    w.write_i8(*effect_id);
                }
                if ver.protocol >= 766 {
                    w.write_varint((*amplifier as u8) as i32);
                } else {
                    w.write_i8(*amplifier);
                }
                w.write_varint(*duration);
                let flags = if ver.protocol >= 477 {
                    // 1.14+: include SHOW_ICON (0x04) so effect icons render in HUD
                    if *hide_particles { 0x04 } else { 0x06 }
                } else if *hide_particles {
                    0x00
                } else {
                    0x02
                };
                w.write_u8(flags);
                if (759..=765).contains(&ver.protocol) {
                    w.write_bool(false); // has_factor_data (1.19 - 1.20.4 only)
                }
                out.push((ids.entity_effect, w.into_inner()));
            }
            PlayClientbound::RemoveEntityEffect {
                entity_id,
                effect_id,
            } => {
                let mut w = PacketWriter::new();
                w.write_varint(entity_id.0);
                if ver.protocol >= 758 {
                    w.write_varint(generated::mob_effect_to_wire(
                        ver.protocol,
                        *effect_id as u8,
                    ));
                } else {
                    w.write_i8(*effect_id);
                }
                out.push((ids.remove_entity_effect, w.into_inner()));
            }
            PlayClientbound::SetExperience {
                experience_bar,
                level,
                total_experience,
            } => {
                let mut w = PacketWriter::new();
                w.write_f32(*experience_bar);
                w.write_varint(*level);
                w.write_varint(*total_experience);
                out.push((ids.set_experience, w.into_inner()));
            }
            PlayClientbound::EntityProperties {
                entity_id,
                properties,
            } => {
                if ver.protocol >= 766 {
                    // 1.20.5+: VarInt registry IDs; filter unmapped attributes BEFORE writing count.
                    let mapped: Vec<(i32, &crate::packets::EntityProperty)> = properties
                        .iter()
                        .filter_map(|prop| {
                            map_attribute_key_to_id(&prop.key, ver).map(|id| (id, prop))
                        })
                        .collect();
                    if !mapped.is_empty() || properties.is_empty() {
                        let mut w = PacketWriter::new();
                        w.write_varint(entity_id.0);
                        w.write_varint(mapped.len() as i32);
                        for (attr_id, prop) in mapped {
                            w.write_varint(attr_id);
                            w.write_f64(prop.value);
                            w.write_varint(prop.modifiers.len() as i32);
                            for m in &prop.modifiers {
                                if ver.protocol >= 767 {
                                    w.write_string(&format!("minecraft:mod_{}", m.uuid.simple()));
                                } else {
                                    w.write_uuid(&m.uuid);
                                }
                                w.write_f64(m.amount);
                                w.write_i8(m.operation);
                            }
                        }
                        out.push((ids.entity_properties, w.into_inner()));
                    }
                } else {
                    let mut w = PacketWriter::new();
                    w.write_varint(entity_id.0);
                    if ver.protocol >= 755 {
                        w.write_varint(properties.len() as i32);
                    } else {
                        w.write_i32(properties.len() as i32);
                    }
                    for prop in properties {
                        let wire_key = map_attribute_key_to_string(&prop.key, ver);
                        w.write_string(&wire_key);
                        w.write_f64(prop.value);
                        w.write_varint(prop.modifiers.len() as i32);
                        for m in &prop.modifiers {
                            w.write_uuid(&m.uuid);
                            w.write_f64(m.amount);
                            w.write_i8(m.operation);
                        }
                    }
                    out.push((ids.entity_properties, w.into_inner()));
                }
            }
            PlayClientbound::ChunkData {
                chunk_x,
                chunk_z,
                ground_up_continuous,
                primary_bit_mask,
                data,
            } => {
                if *primary_bit_mask == 0 && data.is_empty() {
                    out.push((
                        ids.unload_chunk,
                        encode_unload_chunk_payload(*chunk_x, *chunk_z, ver),
                    ));
                } else {
                    // 1.14 - 1.17.1: emit UpdateLight BEFORE ChunkData so the client has light sections ready.
                    if (477..=756).contains(&ver.protocol) && ids.update_light != NO_PACKET_ID {
                        let light = encode_update_light_for_dimension(
                            ver,
                            self.current_dimension,
                            *chunk_x,
                            *chunk_z,
                            *primary_bit_mask,
                            data,
                        )?;
                        out.push((ids.update_light, light));
                    }
                    let payload = translate_chunk_data_for_dimension(
                        ver,
                        self.current_dimension,
                        *chunk_x,
                        *chunk_z,
                        *ground_up_continuous,
                        *primary_bit_mask,
                        data,
                    )?;
                    out.push((ids.chunk_data, payload));
                }
            }
            PlayClientbound::ChunkDataWithBlockEntities {
                chunk_x,
                chunk_z,
                ground_up_continuous,
                primary_bit_mask,
                data,
                block_entities,
            } => {
                if *primary_bit_mask == 0 && data.is_empty() {
                    out.push((
                        ids.unload_chunk,
                        encode_unload_chunk_payload(*chunk_x, *chunk_z, ver),
                    ));
                } else if ver.protocol < 110 {
                    let payload = translate_chunk_data_for_dimension(
                        ver,
                        self.current_dimension,
                        *chunk_x,
                        *chunk_z,
                        *ground_up_continuous,
                        *primary_bit_mask,
                        data,
                    )?;
                    out.push((ids.chunk_data, payload));
                    append_legacy_chunk_follow_up_block_entities(
                        &mut out,
                        block_entities,
                        ver,
                        ids.update_block_entity,
                        ids.update_sign,
                    );
                } else {
                    if (477..=756).contains(&ver.protocol) && ids.update_light != NO_PACKET_ID {
                        let light = encode_update_light_for_dimension(
                            ver,
                            self.current_dimension,
                            *chunk_x,
                            *chunk_z,
                            *primary_bit_mask,
                            data,
                        )?;
                        out.push((ids.update_light, light));
                    }
                    let payload = translate_chunk_data_with_block_entities(
                        ver,
                        self.current_dimension,
                        self.current_dimension == Dimension::Overworld,
                        *chunk_x,
                        *chunk_z,
                        *ground_up_continuous,
                        *primary_bit_mask,
                        data,
                        block_entities,
                    )?;
                    out.push((ids.chunk_data, payload));
                }
            }
            PlayClientbound::UpdateBlockEntity {
                location,
                action,
                nbt,
            } => {
                let Some(canonical) = generated::block_entity_action_to_name(*action) else {
                    return Ok(out);
                };
                if (canonical == "flower_pot" && ver.uses_flattened_blocks())
                    || (canonical == "bed" && ver.protocol >= 776)
                {
                    return Ok(out);
                }
                let mut w = PacketWriter::new();
                write_versioned_position(&mut w, *location, ver);
                if ver.protocol >= 757 {
                    let Some(type_id) = generated::block_entity_type_id(ver.protocol, canonical)
                    else {
                        return Ok(out);
                    };
                    w.write_varint(type_id);
                } else {
                    w.write_u8(*action);
                }
                if let Some(converted) = convert_block_entity_nbt_for_version(
                    canonical,
                    location.x,
                    location.y,
                    location.z,
                    nbt,
                    ver,
                ) {
                    w.write_bytes(&converted);
                } else if ver.protocol >= 766 {
                    // 1.20.5+ (`>= 766`): `ClientboundBlockEntityDataPacket` requires a non-null
                    // `CompoundTag` (empty anonymous compound `[0x0A, 0x00]`, NOT bare `0x00`!).
                    w.write_u8(0x0A);
                    w.write_u8(0x00);
                } else {
                    w.write_u8(0x00);
                }
                out.push((ids.update_block_entity, w.into_inner()));
            }
            PlayClientbound::BlockAction {
                location,
                byte1,
                byte2,
                block_type,
            } => {
                let mut w = PacketWriter::new();
                write_versioned_position(&mut w, *location, ver);
                w.write_u8(*byte1);
                w.write_u8(*byte2);
                let wire_block = if ver.uses_flattened_blocks() {
                    generated::block_action_block_id(ver.protocol, *block_type)
                } else {
                    *block_type
                };
                w.write_varint(wire_block);
                out.push((ids.block_action, w.into_inner()));
            }
            PlayClientbound::UpdateSign { location, lines } => {
                if ver.protocol < 110 {
                    if ids.update_sign != NO_PACKET_ID {
                        let mut w = PacketWriter::new();
                        write_versioned_position(&mut w, *location, ver);
                        for line in lines {
                            w.write_string(&line.to_json_string_legacy());
                        }
                        out.push((ids.update_sign, w.into_inner()));
                    }
                } else {
                    let raw_nbt = sign_lines_to_block_entity_nbt(
                        location.x,
                        location.y,
                        location.z,
                        lines,
                        ver,
                    );
                    if let Some(converted) = convert_block_entity_nbt_for_version(
                        "sign",
                        location.x,
                        location.y,
                        location.z,
                        &raw_nbt,
                        ver,
                    ) {
                        let mut w = PacketWriter::new();
                        write_versioned_position(&mut w, *location, ver);
                        if ver.protocol >= 757 {
                            let Some(type_id) =
                                generated::block_entity_type_id(ver.protocol, "sign")
                            else {
                                return Ok(out);
                            };
                            w.write_varint(type_id);
                        } else {
                            w.write_u8(9);
                        }
                        w.write_bytes(&converted);
                        out.push((ids.update_block_entity, w.into_inner()));
                    }
                }
            }
            PlayClientbound::MapChunkBulk {
                sky_light_sent,
                columns,
            } => {
                for col in columns {
                    if col.primary_bit_mask == 0 && col.data.is_empty() {
                        out.push((
                            ids.unload_chunk,
                            encode_unload_chunk_payload(col.chunk_x, col.chunk_z, ver),
                        ));
                    } else {
                        if (477..=756).contains(&ver.protocol) && ids.update_light != NO_PACKET_ID {
                            let light = encode_update_light_with_sky_light(
                                ver,
                                self.current_dimension,
                                *sky_light_sent,
                                col.chunk_x,
                                col.chunk_z,
                                col.primary_bit_mask,
                                &col.data,
                            )?;
                            out.push((ids.update_light, light));
                        }
                        let payload = translate_chunk_data_with_sky_light(
                            ver,
                            self.current_dimension,
                            *sky_light_sent,
                            col.chunk_x,
                            col.chunk_z,
                            true,
                            col.primary_bit_mask,
                            &col.data,
                        )?;
                        out.push((ids.chunk_data, payload));
                    }
                }
            }
            PlayClientbound::MultiBlockChange {
                chunk_x,
                chunk_z,
                records,
            } => {
                out.extend(encode_multi_block_change_with_neighbors(
                    *chunk_x,
                    *chunk_z,
                    records,
                    ver,
                    |_| None,
                ));
            }
            PlayClientbound::BlockChange {
                location,
                block_state,
            } => {
                out.extend(encode_block_change_with_neighbors(
                    *location,
                    *block_state,
                    ver,
                    |_| None,
                ));
            }
            PlayClientbound::Explosion {
                x,
                y,
                z,
                radius,
                records,
                player_vx,
                player_vy,
                player_vz,
            } => {
                let mut w = PacketWriter::new();
                if ver.uses_26_4_explosion_format() {
                    // 26.4+ (>= 778): center f64x3, radius f32, blockCount i32,
                    // Optional<ParticleOptions>, Optional<Holder<SoundEvent>>, WeightedList blockParticles.
                    w.write_f64(*x as f64);
                    w.write_f64(*y as f64);
                    w.write_f64(*z as f64);
                    w.write_f32(*radius);
                    w.write_i32(records.len() as i32);
                    let (particle_name, fallback_legacy) = if *radius >= 2.0 {
                        ("minecraft:explosion_emitter", 2)
                    } else {
                        ("minecraft:explosion", 1)
                    };
                    let particle_id = generated::particle_by_name(ver.protocol, particle_name)
                        .unwrap_or_else(|| translate_particle_id(fallback_legacy, ver));
                    w.write_bool(true); // explosionParticle present
                    w.write_varint(particle_id);
                    w.write_bool(true); // explosionSound present
                    write_inline_sound_event(&mut w, "minecraft:entity.generic.explode");
                    w.write_varint(0); // blockParticles WeightedList
                } else if ver.protocol >= 768 {
                    // 1.21.2 - 1.21.8: center f64x3, optional knockback vec3, particle, Holder<SoundEvent>
                    // 1.21.9 - 26.2: + radius f32, block_count i32, block_particles WeightedList
                    // 26.3: + trailing play_sound bool
                    w.write_f64(*x as f64);
                    w.write_f64(*y as f64);
                    w.write_f64(*z as f64);
                    if ver.protocol >= 773 {
                        w.write_f32(*radius);
                        w.write_i32(records.len() as i32);
                    }
                    if *player_vx != 0.0 || *player_vy != 0.0 || *player_vz != 0.0 {
                        w.write_bool(true);
                        w.write_f64(*player_vx as f64);
                        w.write_f64(*player_vy as f64);
                        w.write_f64(*player_vz as f64);
                    } else {
                        w.write_bool(false);
                    }
                    let (particle_name, fallback_legacy) = if *radius >= 2.0 {
                        ("minecraft:explosion_emitter", 2)
                    } else {
                        ("minecraft:explosion", 1)
                    };
                    let particle_id = generated::particle_by_name(ver.protocol, particle_name)
                        .unwrap_or_else(|| translate_particle_id(fallback_legacy, ver));
                    w.write_varint(particle_id);
                    write_inline_sound_event(&mut w, "minecraft:entity.generic.explode");
                    if ver.protocol >= 773 {
                        w.write_varint(0); // block_particles WeightedList
                    }
                    if ver.protocol >= 777 {
                        w.write_bool(true); // play_sound (26.3+)
                    }
                } else {
                    if ver.protocol >= 761 {
                        w.write_f64(*x as f64);
                        w.write_f64(*y as f64);
                        w.write_f64(*z as f64);
                    } else {
                        w.write_f32(*x);
                        w.write_f32(*y);
                        w.write_f32(*z);
                    }
                    w.write_f32(*radius);
                    if ver.protocol >= 755 {
                        w.write_varint(records.len() as i32);
                    } else {
                        w.write_i32(records.len() as i32);
                    }
                    for &(dx, dy, dz) in records {
                        w.write_i8(dx);
                        w.write_i8(dy);
                        w.write_i8(dz);
                    }
                    w.write_f32(*player_vx);
                    w.write_f32(*player_vy);
                    w.write_f32(*player_vz);
                    if ver.protocol >= 765 {
                        let small = generated::particle_by_name(ver.protocol, "explosion")
                            .unwrap_or_else(|| translate_particle_id(1, ver));
                        let large = generated::particle_by_name(ver.protocol, "explosion_emitter")
                            .unwrap_or_else(|| translate_particle_id(2, ver));
                        w.write_varint(1); // BlockInteraction::Destroy
                        w.write_varint(small);
                        w.write_varint(large);
                        if ver.protocol == 765 {
                            // 1.20.3 - 1.20.4: direct SoundEvent (NO leading VarInt(0)!)
                            w.write_string("minecraft:entity.generic.explode");
                            w.write_bool(false);
                        } else {
                            // 1.20.5 - 1.21.1: Holder<SoundEvent>
                            write_inline_sound_event(&mut w, "minecraft:entity.generic.explode");
                        }
                    }
                }
                out.push((ids.explosion, w.into_inner()));
                if ver.uses_26_4_explosion_format()
                    && ids.add_entity_motion != NO_PACKET_ID
                    && (*player_vx != 0.0 || *player_vy != 0.0 || *player_vz != 0.0)
                {
                    if let Some(self_id) = self.self_entity_id {
                        let mut mw = PacketWriter::new();
                        mw.write_varint(self_id);
                        write_lp_vec3(
                            &mut mw,
                            *player_vx as f64,
                            *player_vy as f64,
                            *player_vz as f64,
                        );
                        out.push((ids.add_entity_motion, mw.into_inner()));
                    }
                }
                if ver.protocol >= 768 && !records.is_empty() {
                    type SectionBlockOffsets = BTreeMap<(i32, i32, i32), BTreeSet<(u8, u8, u8)>>;
                    let base_x = x.floor() as i32;
                    let base_y = y.floor() as i32;
                    let base_z = z.floor() as i32;
                    let air_state = translate_block_state(BlockState::AIR, ver);
                    let mut by_section: SectionBlockOffsets = BTreeMap::new();
                    for &(dx, dy, dz) in records {
                        let wx = base_x + dx as i32;
                        let wy = base_y + dy as i32;
                        let wz = base_z + dz as i32;
                        let cx = wx.div_euclid(16);
                        let sy = wy.div_euclid(16);
                        let cz = wz.div_euclid(16);
                        let lx = wx.rem_euclid(16) as u8;
                        let ly = wy.rem_euclid(16) as u8;
                        let lz = wz.rem_euclid(16) as u8;
                        by_section.entry((cx, sy, cz)).or_default().insert((lx, ly, lz));
                    }
                    for ((cx, sy, cz), locs) in by_section {
                        if locs.len() == 1 || !(0..16).contains(&sy) {
                            for (lx, ly, lz) in locs {
                                let pos = BlockPos::new(
                                    cx * 16 + lx as i32,
                                    sy * 16 + ly as i32,
                                    cz * 16 + lz as i32,
                                );
                                let mut bw = PacketWriter::new();
                                write_versioned_position(&mut bw, pos, ver);
                                bw.write_varint(air_state);
                                out.push((ids.block_change, bw.into_inner()));
                            }
                        } else {
                            let mut mw = PacketWriter::new();
                            let section_pos = ((cx as i64 & 0x3F_FFFF) << 42)
                                | ((cz as i64 & 0x3F_FFFF) << 20)
                                | (sy as i64 & 0xFFFFF);
                            mw.write_i64(section_pos);
                            mw.write_varint(locs.len() as i32);
                            for (lx, ly, lz) in locs {
                                let packed = ((air_state as i64) << 12)
                                    | ((lx as i64) << 8)
                                    | ((lz as i64) << 4)
                                    | (ly as i64);
                                mw.write_varlong(packed);
                            }
                            out.push((ids.multi_block_change, mw.into_inner()));
                        }
                    }
                }
            }
            PlayClientbound::Effect {
                effect_id,
                location,
                data,
                disable_relative_volume,
            } => {
                if ids.effect == NO_PACKET_ID {
                    return Ok(Vec::new());
                }
                let (wire_effect_id, wire_data) = if *effect_id == 2002 {
                    let (rgb, is_instant) = legacy_potion_damage_splash_color(*data);
                    let wire_id = if ver.protocol >= 477 && is_instant {
                        2007
                    } else {
                        2002
                    };
                    (wire_id, rgb)
                } else {
                    (*effect_id, *data)
                };
                let mut w = PacketWriter::new();
                w.write_i32(wire_effect_id);
                write_versioned_position(&mut w, *location, ver);
                w.write_i32(wire_data);
                w.write_bool(*disable_relative_volume);
                out.push((ids.effect, w.into_inner()));
            }
            PlayClientbound::SoundEffect {
                sound_name,
                effect_x,
                effect_y,
                effect_z,
                volume,
                pitch,
            } => {
                let mut w = PacketWriter::new();
                let mapped_sound = map_1_8_sound_name(sound_name, ver);
                if ver.protocol >= 761 {
                    // 1.19.3+: Holder<SoundEvent> (0 = inline string + has_fixed_range bool)
                    write_inline_sound_event(&mut w, &mapped_sound);
                } else {
                    w.write_string(&mapped_sound);
                }
                w.write_varint(sound_category_for_1_8(sound_name));
                w.write_i32(*effect_x);
                w.write_i32(*effect_y);
                w.write_i32(*effect_z);
                w.write_f32(*volume);
                if ver.protocol >= 210 {
                    w.write_f32((*pitch as f32) / 63.0);
                } else {
                    w.write_u8(*pitch);
                }
                if ver.protocol >= 759 {
                    w.write_i64(self.next_sound_seed());
                }
                out.push((ids.sound_effect, w.into_inner()));
            }
            PlayClientbound::Particle {
                particle_id,
                long_distance,
                x,
                y,
                z,
                offset_x,
                offset_y,
                offset_z,
                particle_data,
                count,
                data,
            } => {
                let mut w = PacketWriter::new();
                let mapped_id = translate_particle_id(*particle_id, ver);
                let rgb_color = extract_particle_rgb_color(
                    *particle_id,
                    *count,
                    *offset_x,
                    *offset_y,
                    *offset_z,
                    ver,
                );
                let (wire_ox, wire_oy, wire_oz, wire_count) = if rgb_color.is_some() {
                    (0.0f32, 0.0f32, 0.0f32, 1i32)
                } else {
                    (*offset_x, *offset_y, *offset_z, *count)
                };
                if ver.protocol >= 777 {
                    // 26.3+ (>= 777): particle (id + options) first, override_limiter, always_show,
                    // x/y/z(f64), offset_x/y/z(f32), max_x/y/z_speed(3xf32), count(VarInt), randomization_type(VarInt 0).
                    w.write_varint(mapped_id);
                    write_particle_options(&mut w, *particle_id, data, rgb_color, ver);
                    w.write_bool(*long_distance);
                    w.write_bool(false); // always_show
                    w.write_f64(*x as f64);
                    w.write_f64(*y as f64);
                    w.write_f64(*z as f64);
                    w.write_f32(wire_ox);
                    w.write_f32(wire_oy);
                    w.write_f32(wire_oz);
                    w.write_f32(*particle_data); // max_x_speed
                    w.write_f32(*particle_data); // max_y_speed
                    w.write_f32(*particle_data); // max_z_speed
                    w.write_varint(wire_count);
                    w.write_varint(0); // default randomization type
                } else {
                    if ver.protocol < 759 {
                        w.write_i32(mapped_id);
                    } else if ver.protocol < 766 {
                        w.write_varint(mapped_id);
                    }
                    w.write_bool(*long_distance);
                    if ver.protocol >= 769 {
                        // always_show was added in 1.21.4 (769), NOT 1.21.2 (768).
                        w.write_bool(false);
                    }
                    if ver.protocol >= 573 {
                        // 1.15+ (>= 573) uses f64 particle coordinates.
                        w.write_f64(*x as f64);
                        w.write_f64(*y as f64);
                        w.write_f64(*z as f64);
                    } else {
                        w.write_f32(*x);
                        w.write_f32(*y);
                        w.write_f32(*z);
                    }
                    w.write_f32(wire_ox);
                    w.write_f32(wire_oy);
                    w.write_f32(wire_oz);
                    w.write_f32(*particle_data);
                    w.write_i32(wire_count);
                    if ver.protocol >= 766 {
                        w.write_varint(mapped_id);
                    }
                    write_particle_options(&mut w, *particle_id, data, rgb_color, ver);
                }
                out.push((ids.particle, w.into_inner()));
            }
            PlayClientbound::ChangeGameState { reason, value } => {
                let mut w = PacketWriter::new();
                w.write_u8(*reason);
                w.write_f32(*value);
                out.push((ids.change_game_state, w.into_inner()));
            }
            PlayClientbound::OpenWindow {
                window_id,
                window_type,
                window_title,
                slot_count,
                entity_id,
            } => {
                if *window_id > 0 {
                    // Only one non-zero container window can be open at a time; purge stale
                    // non-zero container caches while keeping player inventory (window 0).
                    self.window_slot_cache.retain(|&wid, _| wid == 0);
                    self.window_top_slots.clear();
                    self.brewing_stand_windows.clear();
                    self.enchanting_table_windows.clear();
                    if window_type == "minecraft:brewing_stand" {
                        self.brewing_stand_windows.insert(*window_id);
                    } else if window_type == "minecraft:enchanting_table" {
                        self.enchanting_table_windows.insert(*window_id);
                    }
                    let top_slots: i16 = match window_type.as_str() {
                        "minecraft:dispenser" | "minecraft:dropper" => 9,
                        "minecraft:anvil" | "minecraft:furnace" | "minecraft:villager" => 3,
                        "minecraft:beacon" => 1,
                        "minecraft:brewing_stand" => if ver.protocol >= 107 { 5 } else { 4 },
                        "minecraft:crafting_table" => 10,
                        "minecraft:enchanting_table" => 2,
                        "minecraft:hopper" => 5,
                        _ => (*slot_count as i16).max(9),
                    };
                    self.window_top_slots.insert(*window_id, top_slots);
                } else {
                    self.window_slot_cache.remove(window_id);
                }
                let mut w = PacketWriter::new();
                if ver.protocol >= 477 {
                    w.write_varint(*window_id as i32);
                    let menu_name = match window_type.as_str() {
                        "minecraft:dispenser" | "minecraft:dropper" => "generic_3x3",
                        "minecraft:anvil" => "anvil",
                        "minecraft:beacon" => "beacon",
                        "minecraft:brewing_stand" => "brewing_stand",
                        "minecraft:crafting_table" => "crafting",
                        "minecraft:enchanting_table" => "enchantment",
                        "minecraft:furnace" => "furnace",
                        "minecraft:hopper" => "hopper",
                        "minecraft:villager" => "merchant",
                        _ => match (*slot_count as i32 / 9).clamp(1, 6) {
                            1 => "generic_9x1",
                            2 => "generic_9x2",
                            3 => "generic_9x3",
                            4 => "generic_9x4",
                            5 => "generic_9x5",
                            _ => "generic_9x6",
                        },
                    };
                    let menu_type_id = generated::menu_by_name(ver.protocol, menu_name)
                        .unwrap_or_else(|| ((*slot_count as i32 / 9).clamp(1, 6)) - 1);
                    w.write_varint(menu_type_id);
                    write_text_component(&mut w, window_title, ver);
                } else {
                    w.write_u8(*window_id);
                    w.write_string(window_type);
                    w.write_string(&window_title.to_json_string_legacy());
                    let wire_slot_count = if matches!(
                        window_type.as_str(),
                        "minecraft:crafting_table" | "minecraft:enchanting_table" | "minecraft:anvil"
                    ) {
                        0
                    } else {
                        *slot_count
                    };
                    w.write_u8(wire_slot_count);
                    if window_type == "EntityHorse" {
                        w.write_i32(entity_id.unwrap_or(0));
                    }
                }
                out.push((ids.open_window, w.into_inner()));
            }
            PlayClientbound::CloseWindow { window_id } => {
                self.carried_item = None;
                self.window_slot_cache.remove(window_id);
                self.window_top_slots.remove(window_id);
                self.brewing_stand_windows.remove(window_id);
                self.enchanting_table_windows.remove(window_id);
                let mut w = PacketWriter::new();
                if ver.protocol >= 768 {
                    w.write_varint(*window_id as i32);
                } else {
                    w.write_u8(*window_id);
                }
                out.push((ids.close_window, w.into_inner()));
            }
            PlayClientbound::SetSlot {
                window_id,
                slot,
                item,
            } => {
                let is_brewing_stand = *window_id > 0
                    && self.brewing_stand_windows.contains(&(*window_id as u8));
                let mapped_slot_for_window = if is_brewing_stand && *slot >= 4 {
                    slot.saturating_add(1)
                } else {
                    *slot
                };
                let remapped_neg2_slot = if *window_id == -2 {
                    map_player_inventory_slot_to_window0(*slot, true)
                } else {
                    None
                };

                if *window_id == -1 {
                    self.carried_item = item.clone();
                } else if ver.protocol >= 755 {
                    if *window_id == -2 {
                        if let Some(ws) = remapped_neg2_slot {
                            self.window_slot_cache
                                .entry(0)
                                .or_default()
                                .insert(ws, item.clone());
                            self.mirror_player_slot_to_open_windows(ws, item);
                        }
                    } else if *window_id == 0 {
                        self.window_slot_cache
                            .entry(0)
                            .or_default()
                            .insert(*slot, item.clone());
                        self.mirror_player_slot_to_open_windows(*slot, item);
                    } else if *window_id > 0 {
                        let wid = *window_id as u8;
                        self.window_slot_cache
                            .entry(wid)
                            .or_default()
                            .insert(mapped_slot_for_window, item.clone());
                        if let Some(&top_slots) = self.window_top_slots.get(&wid) {
                            if mapped_slot_for_window >= top_slots
                                && mapped_slot_for_window < top_slots.saturating_add(36)
                            {
                                let inv_slot = 9 + (mapped_slot_for_window - top_slots);
                                self.window_slot_cache
                                    .entry(0)
                                    .or_default()
                                    .insert(inv_slot, item.clone());
                            }
                        }
                    }
                }
                if ver.protocol >= 768 && *window_id == -1 && ids.set_cursor_item != NO_PACKET_ID {
                    let mut w = PacketWriter::new();
                    encode_slot(&mut w, item, ver);
                    out.push((ids.set_cursor_item, w.into_inner()));
                } else if ver.protocol >= 768
                    && *window_id == -2
                    && ids.set_player_inventory != NO_PACKET_ID
                {
                    let mut w = PacketWriter::new();
                    w.write_varint((*slot as i32).max(0));
                    encode_slot(&mut w, item, ver);
                    out.push((ids.set_player_inventory, w.into_inner()));
                } else {
                    let (wire_window_id, wire_slot) = if *window_id == -2 && ver.protocol < 756 {
                        let Some(ws) = remapped_neg2_slot else {
                            return Ok(out);
                        };
                        (0i8, ws)
                    } else {
                        (*window_id, mapped_slot_for_window)
                    };
                    self.window_state_id = self.window_state_id.wrapping_add(1);
                    let mut w = PacketWriter::new();
                    if ver.protocol >= 768 {
                        w.write_varint(wire_window_id as i32);
                    } else {
                        w.write_i8(wire_window_id);
                    }
                    if ver.protocol >= 756 {
                        w.write_varint(self.window_state_id);
                    }
                    w.write_i16(wire_slot);
                    encode_slot(&mut w, item, ver);
                    out.push((ids.set_slot, w.into_inner()));
                }
            }
            PlayClientbound::WindowItems { window_id, slots } => {
                let is_brewing_stand = self.brewing_stand_windows.contains(window_id);
                let remapped_slots;
                let effective_slots: &[Option<ItemStack>] = if is_brewing_stand && slots.len() >= 4
                {
                    remapped_slots = {
                        let mut v = Vec::with_capacity(slots.len() + 1);
                        v.extend_from_slice(&slots[..4]);
                        v.push(None);
                        v.extend_from_slice(&slots[4..]);
                        v
                    };
                    &remapped_slots
                } else {
                    slots
                };
                if ver.protocol >= 755 {
                    let entry = self.window_slot_cache.entry(*window_id).or_default();
                    entry.clear();
                    for (idx, s) in effective_slots.iter().enumerate() {
                        entry.insert(idx as i16, s.clone());
                    }
                    if *window_id == 0 {
                        for (idx, s) in effective_slots.iter().enumerate() {
                            if (9..=44).contains(&idx) {
                                self.mirror_player_slot_to_open_windows(idx as i16, s);
                            }
                        }
                    } else {
                        let top_slots =
                            *self.window_top_slots.entry(*window_id).or_insert_with(|| {
                                if effective_slots.len() > 36 {
                                    (effective_slots.len() - 36) as i16
                                } else {
                                    effective_slots.len() as i16
                                }
                            });
                        let top_usize = top_slots.max(0) as usize;
                        if effective_slots.len() > top_usize {
                            let inv_entry = self.window_slot_cache.entry(0).or_default();
                            for (rel, s) in effective_slots[top_usize..].iter().take(36).enumerate()
                            {
                                inv_entry.insert(9 + rel as i16, s.clone());
                            }
                        }
                    }
                }
                self.window_state_id = self.window_state_id.wrapping_add(1);
                let mut w = PacketWriter::new();
                if ver.protocol >= 768 {
                    w.write_varint(*window_id as i32);
                } else {
                    w.write_u8(*window_id);
                }
                // 1.9+ player inventory has 46 slots (slot 45 = offhand); pad 45-slot 1.8.9 updates.
                let pad_offhand = *window_id == 0 && effective_slots.len() == 45;
                let total_slots = effective_slots.len() + usize::from(pad_offhand);
                if ver.protocol >= 756 {
                    w.write_varint(self.window_state_id);
                    w.write_varint(total_slots as i32);
                } else {
                    w.write_i16(total_slots as i16);
                }
                for slot in effective_slots {
                    encode_slot(&mut w, slot, ver);
                }
                if pad_offhand {
                    encode_slot(&mut w, &None, ver);
                }
                if ver.protocol >= 756 {
                    encode_slot(&mut w, &self.carried_item, ver);
                }
                out.push((ids.window_items, w.into_inner()));
            }
            PlayClientbound::WindowProperty {
                window_id,
                property,
                value,
            } => {
                let write_prop = |prop: i16, val: i16| -> (i32, Vec<u8>) {
                    let mut w = PacketWriter::new();
                    if ver.protocol >= 768 {
                        w.write_varint(*window_id as i32);
                    } else {
                        w.write_u8(*window_id);
                    }
                    w.write_i16(prop);
                    w.write_i16(val);
                    (ids.window_property, w.into_inner())
                };
                if ver.protocol >= 107
                    && self.open_window_is_enchanting(*window_id)
                    && (4..=6).contains(property)
                {
                    if *value < 0 {
                        // Clearing an enchantment clue on 1.9+ must clear both
                        // `property 4..=6` (enchantment ID) and `7..=9` (clue level).
                        out.push(write_prop(*property, *value));
                        out.push(write_prop(property.saturating_add(3), -1));
                    } else if *value >= 256 {
                        // Support 1.8.9 bit-packed clues `(legacy_id | (level << 8))` by splitting
                        // into 1.9+ `property 4..=6` (enchantment ID) and `7..=9` (clue level).
                        let legacy_id = *value & 0xFF;
                        let clue_level = *value >> 8;
                        let wire_id = if ver.protocol >= 393 {
                            generated::enchantment_id_for_protocol(ver.protocol, legacy_id)
                                .map(|id| id as i16)
                                .unwrap_or(-1)
                        } else if generated::enchantment_legacy_to_name(legacy_id).is_some() {
                            legacy_id
                        } else {
                            -1
                        };
                        let wire_level = if wire_id < 0 { -1 } else { clue_level };
                        out.push(write_prop(*property, wire_id));
                        out.push(write_prop(property.saturating_add(3), wire_level));
                    } else {
                        let wire_value = if ver.protocol >= 393 {
                            generated::enchantment_id_for_protocol(ver.protocol, *value)
                                .map(|id| id as i16)
                                .unwrap_or(-1)
                        } else if generated::enchantment_legacy_to_name(*value).is_some() {
                            *value
                        } else {
                            -1
                        };
                        out.push(write_prop(*property, wire_value));
                    }
                } else {
                    out.push(write_prop(*property, *value));
                }
            }
            PlayClientbound::ConfirmTransaction {
                window_id,
                action_number,
                accepted,
            } => {
                if ver.protocol < 755 && ids.confirm_transaction != NO_PACKET_ID {
                    let mut w = PacketWriter::new();
                    w.write_i8(*window_id);
                    w.write_i16(*action_number);
                    w.write_bool(*accepted);
                    out.push((ids.confirm_transaction, w.into_inner()));
                }
            }
            PlayClientbound::TransactionPing { id } => {
                if ver.protocol < 755 {
                    if ids.confirm_transaction != NO_PACKET_ID {
                        let [hi, lo] = (*id as i16).to_be_bytes();
                        out.push((ids.confirm_transaction, vec![0, hi, lo, 0]));
                    }
                } else if ids.ping != NO_PACKET_ID {
                    out.push((ids.ping, id.to_be_bytes().to_vec()));
                }
            }
            PlayClientbound::PlayerListItem(action) => {
                out.extend(encode_player_list_modern(action, ver, ids));
            }
            PlayClientbound::PlayerAbilities(abilities) => {
                let mut w = PacketWriter::new();
                w.write_u8(abilities.flags_byte());
                w.write_f32(abilities.flying_speed);
                w.write_f32(abilities.walking_speed);
                out.push((ids.player_abilities, w.into_inner()));
            }
            PlayClientbound::TabComplete { matches } => {
                let mut w = PacketWriter::new();
                if ver.protocol >= 393 {
                    w.write_varint(self.last_tab_complete_tx);
                    w.write_varint(self.last_tab_complete_span.0);
                    w.write_varint(self.last_tab_complete_span.1);
                    w.write_varint(matches.len() as i32);
                    for m in matches {
                        w.write_string(m);
                        w.write_bool(false);
                    }
                } else {
                    w.write_varint(matches.len() as i32);
                    for m in matches {
                        w.write_string(m);
                    }
                }
                out.push((ids.tab_complete, w.into_inner()));
            }
            PlayClientbound::ScoreboardObjective {
                name,
                mode,
                value,
                kind,
            } => {
                let mut w = PacketWriter::new();
                if ver.protocol <= 340 {
                    w.write_string(crate::varint::clamp_utf16_no_trailing_section(name, 16));
                } else {
                    w.write_string(name);
                }
                w.write_i8(mode.as_i8());
                if *mode != ScoreboardObjectiveMode::Remove {
                    let title = value.as_deref().unwrap_or("");
                    if ver.protocol >= 393 {
                        write_text_component(&mut w, &ChatComponent::from_legacy_str(title), ver);
                        let kind_id = if kind.as_deref() == Some("hearts") { 1 } else { 0 };
                        w.write_varint(kind_id);
                    } else {
                        w.write_string(crate::varint::clamp_utf16_no_trailing_section(title, 32));
                        w.write_string(crate::varint::clamp_utf16_no_trailing_section(
                            kind.as_deref().unwrap_or("integer"),
                            16,
                        ));
                    }
                    if ver.protocol >= 765 {
                        w.write_bool(false); // number_format optional
                    }
                }
                out.push((ids.scoreboard_objective, w.into_inner()));
            }
            PlayClientbound::UpdateScore {
                score_name,
                action,
                objective_name,
                value,
            } => {
                if ver.protocol >= 765 && *action == UpdateScoreAction::Remove {
                    let mut w = PacketWriter::new();
                    w.write_string(score_name);
                    if objective_name.is_empty() {
                        w.write_bool(false);
                    } else {
                        w.write_bool(true);
                        w.write_string(objective_name);
                    }
                    out.push((ids.reset_score, w.into_inner()));
                } else {
                    let wire_name = if ver.protocol <= 340 {
                        crate::varint::clamp_utf16_no_trailing_section(score_name, 40)
                    } else {
                        score_name.as_str()
                    };
                    let wire_obj = if ver.protocol <= 340 {
                        crate::varint::clamp_utf16_no_trailing_section(objective_name, 16)
                    } else {
                        objective_name.as_str()
                    };
                    let mut w = PacketWriter::new();
                    w.write_string(wire_name);
                    if ver.protocol >= 765 {
                        w.write_string(wire_obj);
                        w.write_varint(value.unwrap_or(0));
                        w.write_bool(false); // display_name
                        w.write_bool(false); // number_format
                    } else {
                        w.write_i8(action.as_i8());
                        w.write_string(wire_obj);
                        if *action == UpdateScoreAction::CreateOrUpdate {
                            w.write_varint(value.unwrap_or(0));
                        }
                    }
                    out.push((ids.update_score, w.into_inner()));
                }
            }
            PlayClientbound::DisplayScoreboard {
                position,
                score_name,
            } => {
                let mut w = PacketWriter::new();
                if ver.protocol >= 764 {
                    w.write_varint(*position as i32);
                } else {
                    w.write_i8(*position);
                }
                if ver.protocol <= 340 {
                    w.write_string(crate::varint::clamp_utf16_no_trailing_section(
                        score_name, 16,
                    ));
                } else {
                    w.write_string(score_name);
                }
                out.push((ids.display_scoreboard, w.into_inner()));
            }
            PlayClientbound::Teams { team_name, mode } => {
                let mut w = PacketWriter::new();
                encode_teams_modern(&mut w, team_name, mode, ver);
                out.push((ids.teams, w.into_inner()));
            }
            PlayClientbound::PluginMessage { channel, data } => {
                let mut w = PacketWriter::new();
                w.write_string(&translate_channel_outbound(channel, ver));
                w.write_bytes(data);
                out.push((ids.plugin_message, w.into_inner()));
            }
            PlayClientbound::Disconnect { reason } => {
                let mut w = PacketWriter::new();
                write_text_component(&mut w, reason, ver);
                out.push((ids.disconnect, w.into_inner()));
            }
            PlayClientbound::ServerDifficulty { difficulty } => {
                let mut w = PacketWriter::new();
                w.write_u8(difficulty.as_u8());
                if ver.protocol >= 477 {
                    w.write_bool(false); // difficulty locked
                }
                out.push((ids.server_difficulty, w.into_inner()));
            }
            PlayClientbound::Title(action) => {
                if ver.uses_split_titles() {
                    match action {
                        TitleAction::SetTitle(text) => {
                            let mut w = PacketWriter::new();
                            write_text_component(&mut w, text, ver);
                            out.push((ids.set_title_text, w.into_inner()));
                        }
                        TitleAction::SetSubtitle(text) => {
                            let mut w = PacketWriter::new();
                            write_text_component(&mut w, text, ver);
                            out.push((ids.set_subtitle_text, w.into_inner()));
                        }
                        TitleAction::SetTimes {
                            fade_in,
                            stay,
                            fade_out,
                        } => {
                            let mut w = PacketWriter::new();
                            w.write_i32(*fade_in);
                            w.write_i32(*stay);
                            w.write_i32(*fade_out);
                            out.push((ids.set_title_times, w.into_inner()));
                        }
                        TitleAction::Hide => {
                            let mut w = PacketWriter::new();
                            w.write_bool(false);
                            out.push((ids.clear_titles, w.into_inner()));
                        }
                        TitleAction::Reset => {
                            let mut w = PacketWriter::new();
                            w.write_bool(true);
                            out.push((ids.clear_titles, w.into_inner()));
                        }
                    }
                } else {
                    let mut w = PacketWriter::new();
                    let shift_action = ver.protocol >= 315;
                    match action {
                        TitleAction::SetTitle(t) => {
                            w.write_varint(0);
                            write_text_component(&mut w, t, ver);
                        }
                        TitleAction::SetSubtitle(t) => {
                            w.write_varint(1);
                            write_text_component(&mut w, t, ver);
                        }
                        TitleAction::SetTimes {
                            fade_in,
                            stay,
                            fade_out,
                        } => {
                            w.write_varint(if shift_action { 3 } else { 2 });
                            w.write_i32(*fade_in);
                            w.write_i32(*stay);
                            w.write_i32(*fade_out);
                        }
                        TitleAction::Hide => w.write_varint(if shift_action { 4 } else { 3 }),
                        TitleAction::Reset => w.write_varint(if shift_action { 5 } else { 4 }),
                    }
                    out.push((ids.title, w.into_inner()));
                }
            }
            PlayClientbound::PlayerListHeaderAndFooter { header, footer } => {
                let mut w = PacketWriter::new();
                write_text_component(&mut w, header, ver);
                write_text_component(&mut w, footer, ver);
                out.push((ids.player_list_header_footer, w.into_inner()));
            }
            PlayClientbound::BlockChangedAck { sequence } => {
                if ver.protocol < 759 || ids.block_changed_ack == NO_PACKET_ID {
                    return Ok(Vec::new());
                }
                let mut w = PacketWriter::new();
                w.write_varint(*sequence);
                out.push((ids.block_changed_ack, w.into_inner()));
            }
            PlayClientbound::SetCenterChunk { chunk_x, chunk_z } => {
                if ver.protocol < 477 || ids.set_center_chunk == NO_PACKET_ID {
                    return Ok(Vec::new());
                }
                let mut w = PacketWriter::new();
                w.write_varint(*chunk_x);
                w.write_varint(*chunk_z);
                out.push((ids.set_center_chunk, w.into_inner()));
            }
            PlayClientbound::UpdateViewDistance { view_distance } => {
                if ver.protocol < 477 || ids.update_view_distance == NO_PACKET_ID {
                    return Ok(Vec::new());
                }
                let mut w = PacketWriter::new();
                w.write_varint(*view_distance);
                out.push((ids.update_view_distance, w.into_inner()));
            }
            PlayClientbound::ChunkBatchStart => {
                if ver.protocol < 764 || ids.chunk_batch_start == NO_PACKET_ID {
                    return Ok(Vec::new());
                }
                out.push((ids.chunk_batch_start, Vec::new()));
            }
            PlayClientbound::ChunkBatchFinished { batch_size } => {
                if ver.protocol < 764 || ids.chunk_batch_finished == NO_PACKET_ID {
                    return Ok(Vec::new());
                }
                let mut w = PacketWriter::new();
                w.write_varint(*batch_size);
                out.push((ids.chunk_batch_finished, w.into_inner()));
            }
            PlayClientbound::PongResponse { payload } => {
                if ver.protocol < 764 || ids.pong_response == NO_PACKET_ID {
                    return Ok(Vec::new());
                }
                let mut w = PacketWriter::new();
                w.write_i64(*payload);
                out.push((ids.pong_response, w.into_inner()));
            }
            PlayClientbound::UpdateTags => {
                if !(393..=763).contains(&ver.protocol) || ids.update_tags == NO_PACKET_ID {
                    return Ok(Vec::new());
                }
                out.push((
                    ids.update_tags,
                    crate::multiversion::config_phase::encode_play_update_tags(ver),
                ));
            }
        }

        Ok(out)
    }

    /// Translates an incoming wire Play C->S `(packet_id, payload)` into a canonical 1.8.9
    /// [`PlayServerbound`], or `Ok(None)` for modern-only acknowledgement packets (`ConfirmTeleportation`, etc.).
    pub fn decode_play_serverbound(
        &mut self,
        packet_id: i32,
        payload: &[u8],
    ) -> Result<Option<PlayServerbound>, ProtocolError> {
        let mut r = PacketReader::new(payload);
        if self.version.is_native_1_8_9() {
            // Clear right-click burst deduplication windows on any unrelated packet.
            if packet_id != 0x08 && packet_id != 0x0A && packet_id != 0x0F {
                self.last_use_item_on = None;
            }
            if packet_id != 0x02 && packet_id != 0x0A && packet_id != 0x0F {
                self.last_interact_at = None;
            }
            match packet_id {
                // 0x0F ConfirmTransaction: window_id i8, action_number i16, accepted bool
                0x0F => {
                    let window_id = r.read_i8()?;
                    let action_number = r.read_i16()?;
                    let accepted = r.read_bool()?;
                    if !r.is_empty() {
                        return Err(ProtocolError::InvalidFrame(format!(
                            "trailing {} bytes in 1.8.9 ConfirmTransaction",
                            r.remaining()
                        )));
                    }
                    if window_id == 0 && (-32000..0).contains(&action_number) {
                        return Ok(Some(PlayServerbound::TransactionPong {
                            id: i32::from(action_number),
                            accepted,
                        }));
                    }
                    return Ok(None);
                }
                // 0x11 EnchantItem: window_id i8, enchantment i8
                0x11 => {
                    let window_id = r.read_i8()? as u8;
                    let enchantment = r.read_i8()?;
                    return Ok(Some(PlayServerbound::EnchantItem {
                        window_id,
                        enchantment,
                    }));
                }
                // 0x12 UpdateSign: location Position + 4 line strings
                0x12 => {
                    let _pos = r.read_position()?;
                    for _ in 0..4 {
                        let _line = r.read_string()?;
                    }
                    return Ok(None);
                }
                _ => {
                    use crate::packets::PacketDecode;
                    let pkt = PlayServerbound::decode(packet_id, &mut r)?;
                    match &pkt {
                        PlayServerbound::UseEntity {
                            target_entity_id,
                            action,
                        } => match action {
                            UseEntityAction::InteractAt { .. } => {
                                self.last_interact_at =
                                    Some((*target_entity_id, 0, Instant::now()));
                            }
                            UseEntityAction::Interact => {
                                if let Some((prev_id, prev_hand, ts)) = self.last_interact_at.take()
                                {
                                    if prev_id == *target_entity_id
                                        && prev_hand == 0
                                        && ts.elapsed() <= Duration::from_millis(65)
                                    {
                                        return Ok(None);
                                    }
                                }
                            }
                            UseEntityAction::Attack => {
                                self.last_interact_at = None;
                            }
                        },
                        PlayServerbound::PlayerBlockPlacement { face, .. } => {
                            if *face >= 0 {
                                self.last_use_item_on = Some((0, None, Instant::now()));
                            } else if *face == -1 {
                                if let Some((prev_hand, _, ts)) = self.last_use_item_on.take() {
                                    if prev_hand == 0 && ts.elapsed() <= Duration::from_millis(65) {
                                        return Ok(None);
                                    }
                                }
                            }
                        }
                        PlayServerbound::CloseWindow { window_id } => {
                            self.carried_item = None;
                            self.window_slot_cache.remove(window_id);
                            self.window_top_slots.remove(window_id);
                            self.brewing_stand_windows.remove(window_id);
                            self.enchanting_table_windows.remove(window_id);
                        }
                        PlayServerbound::PluginMessage { channel, data }
                            if channel == "MC|ItemName" =>
                        {
                            return Ok(parse_legacy_anvil_item_name(data)
                                .map(|name| PlayServerbound::RenameItem { name }));
                        }
                        _ => {}
                    }
                    return Ok(Some(pkt));
                }
            }
        }

        let ver = self.version;
        let ids = self.sb_ids;

        // Clear right-click burst deduplication windows on any unrelated packet.
        let is_tx_pong_id = (ids.confirm_transaction != NO_PACKET_ID
            && packet_id == ids.confirm_transaction)
            || (ids.pong != NO_PACKET_ID && packet_id == ids.pong);
        if !is_tx_pong_id
            && packet_id != ids.use_item
            && packet_id != ids.player_block_placement
            && packet_id != ids.animation
            && (ids.punch == NO_PACKET_ID || packet_id != ids.punch)
        {
            self.last_use_item_on = None;
        }
        if !is_tx_pong_id
            && packet_id != ids.use_entity
            && packet_id != ids.animation
            && (ids.punch == NO_PACKET_ID || packet_id != ids.punch)
        {
            self.last_interact_at = None;
        }

        if ids.confirm_teleportation != NO_PACKET_ID && packet_id == ids.confirm_teleportation {
            let tp_id = r.read_varint()?;
            let client_loc = if ver.protocol >= 777 {
                // 26.3+ (`>= 777`): ConfirmTeleportation ALWAYS carries exact 32 trailing bytes
                // `(x: f64, y: f64, z: f64, yaw: f32, pitch: f32)`.
                if r.remaining() != 32 {
                    return Err(ProtocolError::InvalidFrame(format!(
                        "26.3+ ConfirmTeleportation expected 32 trailing coordinate bytes, got {}",
                        r.remaining()
                    )));
                }
                let x = r.read_f64()?;
                let y = r.read_f64()?;
                let z = r.read_f64()?;
                let yaw = r.read_f32()?;
                let pitch = r.read_f32()?;
                Some(Location::new(x, y, z, yaw, pitch, false))
            } else {
                None
            };
            if let Some(pos) = self.pending_teleports.iter().position(|(id, _)| *id == tp_id) {
                let mut expected_dest = Location::new(0.0, 0.0, 0.0, 0.0, 0.0, false);
                for _ in 0..=pos {
                    if let Some((_, dest)) = self.pending_teleports.pop_front() {
                        expected_dest = dest;
                    }
                }
                self.confirmed_teleports
                    .push_back((tp_id, expected_dest, client_loc));
                if self.confirmed_teleports.len() > 256 {
                    self.confirmed_teleports.pop_front();
                }
            }
            // Unsolicited teleport IDs not present in `pending_teleports` are ignored.
            return Ok(None);
        }

        if ids.ping_request != NO_PACKET_ID && packet_id == ids.ping_request {
            let payload = r.read_i64()?;
            self.pending_pong_payloads.push_back(payload);
            if self.pending_pong_payloads.len() > 256 {
                self.pending_pong_payloads.pop_front();
            }
            return Ok(None);
        }

        if ids.client_tick_end != NO_PACKET_ID && packet_id == ids.client_tick_end {
            if !r.is_empty() {
                return Err(ProtocolError::InvalidFrame(format!(
                    "trailing {} bytes in ClientTickEnd for {ver}",
                    r.remaining()
                )));
            }
            self.last_use_item_on = None;
            self.last_interact_at = None;
            return Ok(Some(PlayServerbound::ClientTickEnd));
        }

        if ids.confirm_transaction != NO_PACKET_ID && packet_id == ids.confirm_transaction {
            let window_id = r.read_i8()?;
            let action_number = r.read_i16()?;
            let accepted = r.read_bool()?;
            if !r.is_empty() {
                return Err(ProtocolError::InvalidFrame(format!(
                    "trailing {} bytes in ConfirmTransaction for {ver}",
                    r.remaining()
                )));
            }
            if window_id == 0 && (-32000..0).contains(&action_number) {
                return Ok(Some(PlayServerbound::TransactionPong {
                    id: i32::from(action_number),
                    accepted,
                }));
            }
            return Ok(None);
        }

        if ids.pong != NO_PACKET_ID && packet_id == ids.pong {
            let id = r.read_i32()?;
            if !r.is_empty() {
                return Err(ProtocolError::InvalidFrame(format!(
                    "trailing {} bytes in Pong for {ver}",
                    r.remaining()
                )));
            }
            return Ok(Some(PlayServerbound::TransactionPong {
                id,
                accepted: true,
            }));
        }

        if (ids.chunk_batch_received != NO_PACKET_ID && packet_id == ids.chunk_batch_received)
            || (ids.player_loaded != NO_PACKET_ID && packet_id == ids.player_loaded)
            || (ids.acknowledge_message != NO_PACKET_ID && packet_id == ids.acknowledge_message)
            || (ids.chat_session_update != NO_PACKET_ID && packet_id == ids.chat_session_update)
        {
            return Ok(None);
        }

        if packet_id == ids.keep_alive {
            let id = if ver.uses_i64_keep_alive() {
                r.read_i64()? as i32
            } else {
                r.read_varint()?
            };
            return Ok(Some(PlayServerbound::KeepAlive { keep_alive_id: id }));
        }

        if packet_id == ids.chat_message {
            let message = r.read_string_bounded(256)?;
            consume_chat_message_trailing(&mut r, ver)?;
            return Ok(Some(PlayServerbound::ChatMessage { message }));
        }

        if ids.chat_command != NO_PACKET_ID && packet_id == ids.chat_command {
            let cmd = r.read_string_bounded(256)?;
            consume_chat_command_trailing(&mut r, ver)?;
            let normalized = if cmd.starts_with('/') {
                cmd
            } else {
                format!("/{cmd}")
            };
            return Ok(Some(PlayServerbound::ChatMessage {
                message: normalized,
            }));
        }

        if ids.chat_command_signed != NO_PACKET_ID && packet_id == ids.chat_command_signed {
            let cmd = r.read_string_bounded(256)?;
            consume_chat_command_signed_trailing(&mut r, ver)?;
            let normalized = if cmd.starts_with('/') {
                cmd
            } else {
                format!("/{cmd}")
            };
            return Ok(Some(PlayServerbound::ChatMessage {
                message: normalized,
            }));
        }

        if ids.attack != NO_PACKET_ID && packet_id == ids.attack {
            // 26.1+ (>= 775): dedicated ServerboundAttack (0x01)
            let target_entity_id = EntityId(r.read_varint()?);
            return Ok(Some(PlayServerbound::UseEntity {
                target_entity_id,
                action: UseEntityAction::Attack,
            }));
        }

        if packet_id == ids.use_entity {
            if ver.uses_split_attack_packet() {
                // 26.1+ (>= 775): ServerboundInteract (0x1A) = entity_id, hand, location(LpVec3), secondary_action
                let target_entity_id = EntityId(r.read_varint()?);
                let hand = r.read_varint()?;
                let (tx, ty, tz) = read_lp_vec3(&mut r)?;
                let _secondary_action = r.read_bool()?;
                if hand != 0 {
                    return Ok(None);
                }
                return Ok(Some(PlayServerbound::UseEntity {
                    target_entity_id,
                    action: UseEntityAction::InteractAt {
                        target_x: tx as f32,
                        target_y: ty as f32,
                        target_z: tz as f32,
                    },
                }));
            }

            let target_entity_id = EntityId(r.read_varint()?);
            let act_id = r.read_varint()?;
            let mut offhand = false;
            let action = match act_id {
                0 => {
                    let hand = r.read_varint()?;
                    if hand != 0 {
                        offhand = true;
                    }
                    UseEntityAction::Interact
                }
                1 => UseEntityAction::Attack,
                2 => {
                    let tx = r.read_f32()?;
                    let ty = r.read_f32()?;
                    let tz = r.read_f32()?;
                    let hand = r.read_varint()?;
                    if hand != 0 {
                        offhand = true;
                    }
                    UseEntityAction::InteractAt {
                        target_x: tx,
                        target_y: ty,
                        target_z: tz,
                    }
                }
                other => {
                    return Err(ProtocolError::InvalidEnumValue {
                        name: "UseEntityAction",
                        value: other as i64,
                    });
                }
            };
            if ver.protocol >= 735 && !r.is_empty() {
                let _sneaking = r.read_bool()?;
            }
            if offhand {
                return Ok(None);
            }
            match action {
                UseEntityAction::InteractAt { .. } => {
                    self.last_interact_at = Some((target_entity_id, 0, Instant::now()));
                }
                UseEntityAction::Interact => {
                    if let Some((prev_id, prev_hand, ts)) = self.last_interact_at.take() {
                        if prev_id == target_entity_id
                            && prev_hand == 0
                            && ts.elapsed() <= Duration::from_millis(65)
                        {
                            return Ok(None);
                        }
                    }
                }
                UseEntityAction::Attack => {
                    self.last_interact_at = None;
                }
            }
            return Ok(Some(PlayServerbound::UseEntity {
                target_entity_id,
                action,
            }));
        }

        if packet_id == ids.player {
            let on_ground = read_move_flags(&mut r, ver)?;
            return Ok(Some(PlayServerbound::Player { on_ground }));
        }

        if packet_id == ids.player_position {
            let x = r.read_f64()?;
            let feet_y = r.read_f64()?;
            let z = r.read_f64()?;
            let on_ground = read_move_flags(&mut r, ver)?;
            return Ok(Some(PlayServerbound::PlayerPosition {
                x,
                feet_y,
                z,
                on_ground,
            }));
        }

        if packet_id == ids.player_look {
            let yaw = r.read_f32()?;
            let pitch = r.read_f32()?;
            let on_ground = read_move_flags(&mut r, ver)?;
            return Ok(Some(PlayServerbound::PlayerLook {
                yaw,
                pitch,
                on_ground,
            }));
        }

        if packet_id == ids.player_position_and_look {
            let x = r.read_f64()?;
            let feet_y = r.read_f64()?;
            let z = r.read_f64()?;
            let yaw = r.read_f32()?;
            let pitch = r.read_f32()?;
            let on_ground = read_move_flags(&mut r, ver)?;
            return Ok(Some(PlayServerbound::PlayerPositionAndLook {
                x,
                feet_y,
                z,
                yaw,
                pitch,
                on_ground,
            }));
        }

        if packet_id == ids.player_digging {
            // Status has been a VarInt since 1.9 (protocol >= 107).
            let raw_status = r.read_varint()?;
            let location = read_versioned_position(&mut r, ver)?;
            let face = r.read_u8()?;
            if ver.protocol >= 759 {
                let sequence = r.read_varint()?;
                self.last_action_sequence = Some(sequence);
            }
            // 1.21.11–26.2 (774..=776) added STAB at 7;
            // 26.3+ (>= 777) inserted CHANGE_DESTROY_DIRECTION at 1, shifting old >=1 up by +1 (STAB at 8).
            // Reject negative / >255 VarInts (preventing `256 as u8 == 0` truncation aliasing),
            // drop unknown in-range u8 statuses on unmapped future protocols (> 779), and forward
            // unknown in-range u8 statuses (e.g. 9) on known protocols so BadPackets flags them.
            let status = if ver.protocol >= 777 {
                match raw_status {
                    0 => 0,
                    1 | 8 => return Ok(None),
                    2..=7 => (raw_status - 1) as u8,
                    9..=255 if ver.protocol > ProtocolVersion::LATEST_KNOWN_PROTOCOL => {
                        return Ok(None);
                    }
                    9..=255 => raw_status as u8,
                    other => {
                        return Err(ProtocolError::InvalidEnumValue {
                            name: "PlayerDigging.status",
                            value: other as i64,
                        });
                    }
                }
            } else if ver.protocol >= 774 {
                match raw_status {
                    0..=6 => raw_status as u8,
                    7 => return Ok(None),
                    8..=255 => raw_status as u8,
                    other => {
                        return Err(ProtocolError::InvalidEnumValue {
                            name: "PlayerDigging.status",
                            value: other as i64,
                        });
                    }
                }
            } else if (0..=255).contains(&raw_status) {
                raw_status as u8
            } else {
                return Err(ProtocolError::InvalidEnumValue {
                    name: "PlayerDigging.status",
                    value: raw_status as i64,
                });
            };
            return Ok(Some(PlayServerbound::PlayerDigging {
                status,
                location,
                face,
            }));
        }

        if packet_id == ids.player_block_placement {
            self.saw_right_click = true;
            if ver.protocol >= 477 {
                let hand = r.read_varint()?;
                let location = read_versioned_position(&mut r, ver)?;
                let raw_face = r.read_varint()?;
                if !(0..=5).contains(&raw_face) {
                    return Err(ProtocolError::InvalidEnumValue {
                        name: "PlayerBlockPlacement.face",
                        value: raw_face as i64,
                    });
                }
                let face = raw_face as i8;
                let cx = encode_modern_cursor_xz(r.read_f32()?);
                let cy = encode_modern_cursor_y(r.read_f32()?);
                let cz = encode_modern_cursor_xz(r.read_f32()?);
                let _inside_block = r.read_bool()?;
                if ver.protocol >= 768 {
                    let _world_border_hit = r.read_bool()?;
                }
                let placement_seq = if ver.protocol >= 759 {
                    let sequence = r.read_varint()?;
                    self.last_action_sequence = Some(sequence);
                    Some(sequence)
                } else {
                    None
                };
                if hand != 0 {
                    return Ok(None);
                }
                self.last_use_item_on = Some((0, placement_seq, Instant::now()));
                return Ok(Some(PlayServerbound::PlayerBlockPlacement {
                    location,
                    face,
                    held_item: None,
                    cursor_x: cx,
                    cursor_y: cy,
                    cursor_z: cz,
                }));
            } else {
                let location = read_versioned_position(&mut r, ver)?;
                let raw_face = r.read_varint()?;
                if !(0..=5).contains(&raw_face) {
                    return Err(ProtocolError::InvalidEnumValue {
                        name: "PlayerBlockPlacement.face",
                        value: raw_face as i64,
                    });
                }
                let face = raw_face as i8;
                let hand = r.read_varint()?;
                let cx = if ver.protocol >= 315 {
                    encode_modern_cursor_xz(r.read_f32()?)
                } else {
                    r.read_u8()?
                };
                let cy = if ver.protocol >= 315 {
                    encode_modern_cursor_y(r.read_f32()?)
                } else {
                    r.read_u8()?
                };
                let cz = if ver.protocol >= 315 {
                    encode_modern_cursor_xz(r.read_f32()?)
                } else {
                    r.read_u8()?
                };
                if hand != 0 {
                    return Ok(None);
                }
                self.last_use_item_on = Some((0, None, Instant::now()));
                return Ok(Some(PlayServerbound::PlayerBlockPlacement {
                    location,
                    face,
                    held_item: None,
                    cursor_x: cx,
                    cursor_y: cy,
                    cursor_z: cz,
                }));
            }
        }

        if ids.use_item != NO_PACKET_ID && packet_id == ids.use_item {
            self.saw_right_click = true;
            let hand = r.read_varint()?;
            let mut use_item_seq: Option<i32> = None;
            let mut use_item_look: Option<(f32, f32)> = None;
            if ver.protocol >= 759 {
                let sequence = r.read_varint()?;
                self.last_action_sequence = Some(sequence);
                use_item_seq = Some(sequence);
                // 1.21+ (>= 767) appends yaw and pitch floats.
                if ver.protocol >= 767 && r.remaining() >= 8 {
                    let yaw = r.read_f32()?;
                    let pitch = r.read_f32()?;
                    if yaw.is_finite() && pitch.is_finite() {
                        use_item_look = Some((yaw, pitch));
                    }
                }
            }
            if hand != 0 {
                return Ok(None);
            }
            if let Some((prev_hand, prev_seq, ts)) = self.last_use_item_on.take() {
                if prev_hand == 0 {
                    let elapsed = ts.elapsed();
                    let is_seq_followup = matches!(
                        (prev_seq, use_item_seq),
                        (Some(ps), Some(cur)) if cur == ps.wrapping_add(1)
                    ) && elapsed <= Duration::from_millis(250);
                    if is_seq_followup || elapsed <= Duration::from_millis(65) {
                        return Ok(None);
                    }
                }
            }
            self.pending_use_item_look = use_item_look;
            return Ok(Some(PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            }));
        }

        if packet_id == ids.held_item_change {
            let slot = r.read_i16()?;
            return Ok(Some(PlayServerbound::HeldItemChange { slot }));
        }

        if ids.punch != NO_PACKET_ID && packet_id == ids.punch {
            // 26.3+ (>= 777): 0-byte Punch packet (0x2E) replaces SwingArm.
            return Ok(Some(PlayServerbound::Animation));
        }

        if ids.animation != NO_PACKET_ID && packet_id == ids.animation {
            if ver.protocol >= 107 && !r.is_empty() {
                let hand = r.read_varint()?;
                if hand != 0 {
                    return Ok(None);
                }
            }
            return Ok(Some(PlayServerbound::Animation));
        }

        if packet_id == ids.entity_action {
            let entity_id = EntityId(r.read_varint()?);
            let action_raw = r.read_varint()?;
            let action_parameter = r.read_varint()?;
            let action = if ver.protocol >= 771 {
                match action_raw {
                    0 => EntityActionKind::LeaveBed,
                    1 => EntityActionKind::StartSprinting,
                    2 => EntityActionKind::StopSprinting,
                    3 => EntityActionKind::HorseJump,
                    4 => return Ok(None), // StopHorseJump has no 1.8.9 action
                    5 => EntityActionKind::OpenInventory,
                    _ => return Ok(None),
                }
            } else if ver.protocol >= 107 {
                match action_raw {
                    0 => EntityActionKind::StartSneaking,
                    1 => EntityActionKind::StopSneaking,
                    2 => EntityActionKind::LeaveBed,
                    3 => EntityActionKind::StartSprinting,
                    4 => EntityActionKind::StopSprinting,
                    5 => EntityActionKind::HorseJump,
                    6 => return Ok(None), // 1.9+ StopHorseJump (NOT 1.8.9 OpenInventory!)
                    7 => EntityActionKind::OpenInventory,
                    _ => return Ok(None), // 8 = StartElytraFlying etc.
                }
            } else {
                match EntityActionKind::from_i32(action_raw) {
                    Some(kind) => kind,
                    None => return Ok(None),
                }
            };
            match action {
                EntityActionKind::StartSneaking => self.client_sneaking = true,
                EntityActionKind::StopSneaking => self.client_sneaking = false,
                _ => {}
            }
            return Ok(Some(PlayServerbound::EntityAction {
                entity_id,
                action,
                action_parameter,
            }));
        }

        if packet_id == ids.steer_vehicle {
            if ver.protocol >= 768 {
                let input = r.read_u8()?;
                let forward = match ((input & 0x01) != 0, (input & 0x02) != 0) {
                    (true, false) => 1.0,
                    (false, true) => -1.0,
                    _ => 0.0,
                };
                let sideways = match ((input & 0x04) != 0, (input & 0x08) != 0) {
                    (true, false) => 1.0,
                    (false, true) => -1.0,
                    _ => 0.0,
                };
                let mut flags = 0u8;
                if (input & 0x10) != 0 {
                    flags |= steer_flags::JUMP;
                }
                let sneaking = (input & 0x20) != 0;
                if sneaking {
                    flags |= steer_flags::UNMOUNT;
                }

                if let Some(self_id) = self.self_entity_id {
                    if self.passenger_to_vehicle.contains_key(&self_id) {
                        if sneaking {
                            self.client_sneaking = false;
                        }
                        return Ok(Some(PlayServerbound::SteerVehicle {
                            sideways,
                            forward,
                            flags,
                        }));
                    }
                    // On foot: only synthesize StartSneaking/StopSneaking on 1.21.6+ (>= 771),
                    // where EntityAction removed sneak; avoid duplicate sneak on 1.21.2-1.21.5
                    // and avoid spurious SteerVehicle packets on every WASD input.
                    if ver.protocol >= 771 && sneaking != self.client_sneaking {
                        self.client_sneaking = sneaking;
                        return Ok(Some(PlayServerbound::EntityAction {
                            entity_id: EntityId(self_id),
                            action: if sneaking {
                                EntityActionKind::StartSneaking
                            } else {
                                EntityActionKind::StopSneaking
                            },
                            action_parameter: 0,
                        }));
                    }
                    return Ok(None);
                }

                return Ok(Some(PlayServerbound::SteerVehicle {
                    sideways,
                    forward,
                    flags,
                }));
            } else {
                let sideways = r.read_f32()?;
                let forward = r.read_f32()?;
                let flags = r.read_u8()?;
                return Ok(Some(PlayServerbound::SteerVehicle {
                    sideways,
                    forward,
                    flags,
                }));
            }
        }

        if packet_id == ids.close_window {
            let window_id = if ver.protocol >= 768 {
                let raw_id = r.read_varint()?;
                u8::try_from(raw_id).map_err(|_| ProtocolError::InvalidEnumValue {
                    name: "CloseWindow.window_id",
                    value: raw_id as i64,
                })?
            } else {
                r.read_u8()?
            };
            self.carried_item = None;
            self.window_slot_cache.remove(&window_id);
            self.window_top_slots.remove(&window_id);
            self.brewing_stand_windows.remove(&window_id);
            self.enchanting_table_windows.remove(&window_id);
            return Ok(Some(PlayServerbound::CloseWindow { window_id }));
        }

        if ids.enchant_item != NO_PACKET_ID && packet_id == ids.enchant_item {
            let (window_id, enchantment) = if ver.protocol >= 768 {
                let raw_window_id = r.read_varint()?;
                let window_id = u8::try_from(raw_window_id).map_err(|_| {
                    ProtocolError::InvalidEnumValue {
                        name: "EnchantItem.window_id",
                        value: raw_window_id as i64,
                    }
                })?;
                let raw_button_id = r.read_varint()?;
                let enchantment = i8::try_from(raw_button_id).map_err(|_| {
                    ProtocolError::InvalidEnumValue {
                        name: "EnchantItem.enchantment",
                        value: raw_button_id as i64,
                    }
                })?;
                (window_id, enchantment)
            } else {
                let window_id = r.read_i8()? as u8;
                let enchantment = r.read_i8()?;
                (window_id, enchantment)
            };
            return Ok(Some(PlayServerbound::EnchantItem {
                window_id,
                enchantment,
            }));
        }

        if ids.rename_item != NO_PACKET_ID && packet_id == ids.rename_item {
            let name = r.read_string_bounded(256)?;
            return Ok(Some(PlayServerbound::RenameItem { name }));
        }

        if packet_id == ids.click_window {
            let mut nbt_budget = NbtBudget::default();
            let window_id = if ver.protocol >= 768 {
                let raw_id = r.read_varint()?;
                u8::try_from(raw_id).map_err(|_| ProtocolError::InvalidEnumValue {
                    name: "ClickWindow.window_id",
                    value: raw_id as i64,
                })?
            } else {
                r.read_u8()?
            };
            if ver.protocol >= 756 {
                let _state_id = r.read_varint()?;
            }
            let slot = r.read_i16()?;
            let button = r.read_i8()?;
            let action_number = if ver.protocol < 755 {
                r.read_i16()?
            } else {
                0
            };
            let raw_mode = r.read_varint()?;
            if !(0..=6).contains(&raw_mode) {
                return Err(ProtocolError::InvalidEnumValue {
                    name: "ClickWindow.mode",
                    value: raw_mode as i64,
                });
            }
            let mode = raw_mode as i8;
            if ver.protocol >= 755 {
                let changed_count = r.read_varint()?;
                if changed_count < 0 {
                    return Err(ProtocolError::NegativeLength(changed_count));
                }
                if changed_count > 128 {
                    return Err(ProtocolError::InvalidFrame(format!(
                        "ClickWindow changed_slots count {changed_count} exceeds max 128"
                    )));
                }
                for _ in 0..(changed_count as usize) {
                    let _s = r.read_i16()?;
                    if ver.protocol >= 770 {
                        let _item = decode_hashed_stack(&mut r, ver)?;
                    } else {
                        let _item = decode_slot_with_budget(&mut r, ver, &mut nbt_budget)?;
                    }
                }
            }
            let wire_item = if ver.protocol >= 770 {
                decode_hashed_stack(&mut r, ver)?
            } else {
                decode_slot_with_budget(&mut r, ver, &mut nbt_budget)?
            };
            // On 1.9+ (>= 107), brewing stands have a 5th blaze-powder fuel slot at index 4.
            // Ignore clicks on slot 4 cleanly and shift wire slots >= 5 back down by 1.
            let canonical_slot = if self.brewing_stand_windows.contains(&window_id) {
                if slot == 4 {
                    return Ok(None);
                } else if slot >= 5 {
                    slot - 1
                } else {
                    slot
                }
            } else {
                slot
            };
            // On 1.17+ (>= 755), the trailing ClickWindow slot is post-click `carried_item`
            // (and loses NBT in 1.21.5+ HashedStack). Populate canonical 1.8.9 `clicked_item`
            // from the cached pre-click slot (falling back to player inventory cache `window_id 0`
            // for bottom-inventory slots inside an open container) before falling back to `wire_item`.
            let clicked_item = if ver.protocol >= 755 {
                if let Some(cached_slot) = self
                    .window_slot_cache
                    .get(&window_id)
                    .and_then(|win| win.get(&slot))
                {
                    cached_slot.clone()
                } else if window_id > 0 {
                    if let Some(&top_slots) = self.window_top_slots.get(&window_id) {
                        if slot >= top_slots && slot < top_slots.saturating_add(36) {
                            let inv_slot = 9 + (slot - top_slots);
                            self.window_slot_cache
                                .get(&0)
                                .and_then(|inv| inv.get(&inv_slot))
                                .cloned()
                                .unwrap_or(wire_item)
                        } else {
                            wire_item
                        }
                    } else {
                        wire_item
                    }
                } else {
                    wire_item
                }
            } else {
                wire_item
            };
            return Ok(Some(PlayServerbound::ClickWindow {
                window_id,
                slot: canonical_slot,
                button,
                action_number,
                mode,
                clicked_item,
            }));
        }

        if packet_id == ids.creative_inventory_action {
            let slot = r.read_i16()?;
            let mut nbt_budget = NbtBudget::default();
            let clicked_item = if ver.protocol >= 770 {
                decode_untrusted_slot_with_budget(&mut r, ver, &mut nbt_budget)?
            } else {
                decode_slot_with_budget(&mut r, ver, &mut nbt_budget)?
            };
            return Ok(Some(PlayServerbound::CreativeInventoryAction {
                slot,
                clicked_item,
            }));
        }

        if packet_id == ids.player_abilities {
            let flags = r.read_u8()?;
            let (flying_speed, walking_speed) = if ver.protocol < 735 && r.remaining() >= 8 {
                (r.read_f32()?, r.read_f32()?)
            } else {
                (0.05, 0.1)
            };
            return Ok(Some(PlayServerbound::PlayerAbilities(
                PlayerAbilities::from_flags_byte(flags, flying_speed, walking_speed),
            )));
        }

        if packet_id == ids.tab_complete {
            if ver.protocol >= 393 {
                let tx = r.read_varint()?;
                let text = r.read_string()?;
                self.last_tab_complete_tx = tx;
                self.last_tab_complete_span = compute_tab_complete_span(&text);
                return Ok(Some(PlayServerbound::TabComplete {
                    text,
                    looked_at_block: None,
                }));
            } else {
                let text = r.read_string()?;
                let _assume_cmd = r.read_bool()?;
                let has_pos = r.read_bool()?;
                let looked_at_block = if has_pos {
                    Some(read_versioned_position(&mut r, ver)?)
                } else {
                    None
                };
                return Ok(Some(PlayServerbound::TabComplete {
                    text,
                    looked_at_block,
                }));
            }
        }

        if packet_id == ids.client_settings {
            let locale = r.read_string_bounded(16)?;
            let view_distance = r.read_i8()?;
            let chat_mode = if ver.protocol >= 107 {
                let raw_cm = r.read_varint()?;
                if !(0..=2).contains(&raw_cm) {
                    return Err(ProtocolError::InvalidEnumValue {
                        name: "ClientSettings.chat_mode",
                        value: raw_cm as i64,
                    });
                }
                raw_cm as i8
            } else {
                let raw_cm = r.read_i8()?;
                if !(0..=2).contains(&raw_cm) {
                    return Err(ProtocolError::InvalidEnumValue {
                        name: "ClientSettings.chat_mode",
                        value: raw_cm as i64,
                    });
                }
                raw_cm
            };
            let chat_colors = r.read_bool()?;
            let displayed_skin_parts = r.read_u8()?;
            if ver.protocol >= 107 && !r.is_empty() {
                let _main_hand = r.read_varint()?;
            }
            if ver.protocol >= 755 && !r.is_empty() {
                let _enable_text_filtering = r.read_bool()?;
            }
            if ver.protocol >= 757 && !r.is_empty() {
                let _allow_server_listings = r.read_bool()?;
            }
            if ver.protocol >= 768 && !r.is_empty() {
                let _particle_status = r.read_varint()?;
            }
            return Ok(Some(PlayServerbound::ClientSettings {
                locale,
                view_distance,
                chat_mode,
                chat_colors,
                displayed_skin_parts,
            }));
        }

        if packet_id == ids.client_status {
            let raw = r.read_varint()?;
            let Some(action) = ClientStatusAction::from_i32(raw) else {
                return Ok(None);
            };
            return Ok(Some(PlayServerbound::ClientStatus { action }));
        }

        if packet_id == ids.plugin_message {
            let raw_channel = r.read_string_bounded(256)?;
            let rem = r.remaining();
            if rem > 32_767 {
                return Err(ProtocolError::PacketTooLarge {
                    size: rem,
                    max: 32_767,
                });
            }
            let channel = translate_channel_inbound(&raw_channel);
            let data = r.read_remaining_vec();
            if ver.protocol < 393 && channel == "MC|ItemName" {
                return Ok(parse_legacy_anvil_item_name(&data)
                    .map(|name| PlayServerbound::RenameItem { name }));
            }
            return Ok(Some(PlayServerbound::PluginMessage { channel, data }));
        }

        if ids.spectate != NO_PACKET_ID && packet_id == ids.spectate {
            let target_player = r.read_uuid()?;
            return Ok(Some(PlayServerbound::Spectate { target_player }));
        }

        if packet_id == ids.resource_pack_status {
            let _uuid = if ver.protocol >= 765 {
                Some(r.read_uuid()?)
            } else {
                None
            };
            let hash = if ver.protocol < 210 {
                r.read_string()?
            } else {
                String::new()
            };
            let raw = r.read_varint()?;
            let result = match raw {
                0 => ResourcePackResult::SuccessfullyLoaded,
                1 => ResourcePackResult::Declined,
                2 => ResourcePackResult::FailedDownload,
                3 => ResourcePackResult::Accepted,
                // 1.20.3+ (`>= 765`) added 4=DOWNLOADED, 5=INVALID_URL, 6=FAILED_RELOAD, 7=DISCARDED.
                4 if ver.protocol >= 765 => ResourcePackResult::Accepted,
                5 | 6 if ver.protocol >= 765 => ResourcePackResult::FailedDownload,
                7 if ver.protocol >= 765 => ResourcePackResult::Declined,
                _ => ResourcePackResult::Accepted,
            };
            return Ok(Some(PlayServerbound::ResourcePackStatus { hash, result }));
        }

        // Unmapped optional modern C->S packets (e.g. container_slot_state) are safely ignored.
        Ok(None)
    }

    fn detach_entity_state(&mut self, entity_id: i32) -> Option<(i32, Vec<i32>)> {
        let old_vehicle = self.passenger_to_vehicle.remove(&entity_id)?;
        let remaining = if let Some(passengers) = self.vehicle_passengers.get_mut(&old_vehicle) {
            passengers.retain(|&p| p != entity_id);
            let snapshot = passengers.clone();
            if passengers.is_empty() {
                self.vehicle_passengers.remove(&old_vehicle);
            }
            snapshot
        } else {
            Vec::new()
        };
        Some((old_vehicle, remaining))
    }
}

/// Converts a `SetSlot(window_id == -2)` / `SetPlayerInventory` player-inventory slot index
/// into a canonical `window_id == 0` container slot index:
/// - `0..=8` (hotbar) -> `36..=44`
/// - `9..=35` (main inventory) -> `9..=35`
/// - `36..=39` (boots..helmet) -> `8..=5`
/// - `40` (1.9+ offhand) -> `45` when `allow_offhand` is true
const fn map_player_inventory_slot_to_window0(slot: i16, allow_offhand: bool) -> Option<i16> {
    match slot {
        0..=8 => Some(slot + 36),
        9..=35 => Some(slot),
        36..=39 => Some(8 - (slot - 36)),
        40 if allow_offhand => Some(45),
        _ => None,
    }
}

fn nbt_contains_long_array(val: &NbtValue) -> bool {
    match val {
        NbtValue::LongArray(_) => true,
        NbtValue::List(items) => items.iter().any(nbt_contains_long_array),
        NbtValue::Compound(entries) => entries.iter().any(|(_, v)| nbt_contains_long_array(v)),
        _ => false,
    }
}

fn is_valid_legacy_named_nbt(bytes: &[u8], allow_long_array: bool) -> bool {
    if bytes.is_empty() || bytes[0] != 0x0A {
        return false;
    }
    let mut r = PacketReader::new(bytes);
    if r.read_u8().ok() != Some(0x0A) {
        return false;
    }
    let Ok(name_len) = r.read_u16() else {
        return false;
    };
    if r.read_bytes(name_len as usize).is_err() {
        return false;
    }
    let Ok(entries) = crate::multiversion::nbt_text::read_compound_entries(&mut r, 0) else {
        return false;
    };
    if !r.is_empty() {
        return false;
    }
    if !allow_long_array && entries.iter().any(|(_, v)| nbt_contains_long_array(v)) {
        return false;
    }
    true
}

fn append_legacy_chunk_follow_up_block_entities(
    out: &mut Vec<(i32, Vec<u8>)>,
    block_entities: &[WireBlockEntity],
    ver: ProtocolVersion,
    update_be_id: i32,
    update_sign_id: i32,
) {
    let allow_long_array = ver.protocol >= 335;
    for be in block_entities {
        let Some(canonical) = canonical_block_entity_name(&be.id) else {
            continue;
        };
        let pos = BlockPos::new(be.x, be.y, be.z);
        if canonical == "sign" {
            if update_sign_id != NO_PACKET_ID {
                if let Some(lines) = extract_sign_lines_from_nbt(&be.nbt) {
                    if lines.iter().any(|l| !l.to_plain_text().is_empty()) {
                        let mut w = PacketWriter::new();
                        write_versioned_position(&mut w, pos, ver);
                        for line in &lines {
                            w.write_string(&line.to_json_string_legacy());
                        }
                        out.push((update_sign_id, w.into_inner()));
                    }
                }
            }
        } else if let Some(action) = block_entity_name_to_1_8_action(canonical) {
            if matches!(action, 1 | 3 | 4 | 5 | 6) && update_be_id != NO_PACKET_ID {
                let mut w = PacketWriter::new();
                write_versioned_position(&mut w, pos, ver);
                w.write_u8(action);
                if is_valid_legacy_named_nbt(&be.nbt, allow_long_array) {
                    w.write_bytes(&be.nbt);
                } else {
                    w.write_u8(0x00);
                }
                out.push((update_be_id, w.into_inner()));
            }
        }
    }
}

fn encode_1_12_red_bed_block_entity(
    location: BlockPos,
    ver: ProtocolVersion,
    update_be_id: i32,
) -> (i32, Vec<u8>) {
    let nbt = NbtValue::encode_named_compound(
        "",
        &[
            ("id".to_string(), NbtValue::String("minecraft:bed".to_string())),
            ("x".to_string(), NbtValue::Int(location.x)),
            ("y".to_string(), NbtValue::Int(location.y)),
            ("z".to_string(), NbtValue::Int(location.z)),
            ("color".to_string(), NbtValue::Int(14)),
        ],
    );
    let mut w = PacketWriter::new();
    write_versioned_position(&mut w, location, ver);
    w.write_u8(11);
    w.write_bytes(&nbt);
    (update_be_id, w.into_inner())
}

fn clamp_scoreboard_entry_1_8(s: &str) -> std::borrow::Cow<'_, str> {
    if s.encode_utf16().count() <= 40 {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut utf16_len = 0usize;
    let mut byte_end = 0usize;
    for (idx, ch) in s.char_indices() {
        let units = ch.len_utf16();
        if utf16_len + units > 40 {
            break;
        }
        utf16_len += units;
        byte_end = idx + ch.len_utf8();
    }
    let mut slice = &s[..byte_end];
    while let Some(stripped) = slice.strip_suffix('§') {
        slice = stripped;
    }
    std::borrow::Cow::Borrowed(slice)
}

fn synthetic_entity_uuid(namespace: u8, entity_id: i32) -> Uuid {
    Uuid::from_u128(((namespace as u128) << 96) | (entity_id as u32 as u128))
}

fn encode_set_passengers(vehicle_id: i32, passengers: &[i32]) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.write_varint(vehicle_id);
    w.write_varint(passengers.len() as i32);
    for &p in passengers {
        w.write_varint(p);
    }
    w.into_inner()
}

fn write_inline_sound_event(w: &mut PacketWriter, sound_id: &str) {
    w.write_varint(0);
    w.write_string(sound_id);
    w.write_bool(false);
}

fn decode_hashed_stack(
    r: &mut PacketReader<'_>,
    ver: ProtocolVersion,
) -> Result<a05777mc_types::Slot, ProtocolError> {
    let has_item = r.read_bool()?;
    if !has_item {
        return Ok(None);
    }
    let item_id = r.read_varint()?;
    let count = r.read_varint()?;
    let added = r.read_varint()?;
    if added < 0 {
        return Err(ProtocolError::NegativeLength(added));
    }
    if added > 512 {
        return Err(ProtocolError::InvalidNbt(
            "excessive hashed stack added component count".to_string(),
        ));
    }
    for _ in 0..added {
        let _comp_id = r.read_varint()?;
        let _hash = r.read_i32()?;
    }
    let removed = r.read_varint()?;
    if removed < 0 {
        return Err(ProtocolError::NegativeLength(removed));
    }
    if removed > 512 {
        return Err(ProtocolError::InvalidNbt(
            "excessive hashed stack removed component count".to_string(),
        ));
    }
    for _ in 0..removed {
        let _comp_id = r.read_varint()?;
    }
    if item_id <= 0 || count <= 0 {
        return Ok(None);
    }
    let (legacy_id, legacy_dmg) = crate::multiversion::items::reverse_item_id(item_id, ver);
    if legacy_id <= 0 {
        return Ok(None);
    }
    Ok(Some(a05777mc_types::ItemStack::new(
        legacy_id,
        count.clamp(1, i8::MAX as i32) as i8,
        legacy_dmg,
    )))
}

fn encode_entity_equipment_packet(
    entity_id: EntityId,
    slot: i16,
    item: &a05777mc_types::Slot,
    ver: ProtocolVersion,
) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.write_varint(entity_id.0);
    let modern_slot = match slot {
        0 => 0,
        1..=4 => slot + 1,
        other => other,
    };
    if ver.protocol >= 735 {
        // Mask off bit 7 (0x80 = more entries follow).
        w.write_u8((modern_slot as u8) & 0x7F);
        encode_slot(&mut w, item, ver);
    } else {
        w.write_varint(modern_slot as i32);
        encode_slot(&mut w, item, ver);
    }
    w.into_inner()
}

fn encode_legacy_attack_speed_packet(ver: ProtocolVersion, entity_id: i32) -> Vec<u8> {
    let mut aw = PacketWriter::new();
    aw.write_varint(entity_id);
    if ver.protocol >= 755 {
        aw.write_varint(1);
    } else {
        aw.write_i32(1);
    }
    if ver.protocol >= 766 {
        let attr_id = generated::attribute_name_to_id(ver.protocol, "attack_speed").unwrap_or(4);
        aw.write_varint(attr_id);
    } else if ver.protocol >= 735 {
        aw.write_string("minecraft:generic.attack_speed");
    } else {
        aw.write_string("generic.attackSpeed");
    }
    aw.write_f64(1024.0);
    aw.write_varint(0);
    aw.into_inner()
}

fn encode_unload_chunk_payload(chunk_x: i32, chunk_z: i32, ver: ProtocolVersion) -> Vec<u8> {
    let mut w = PacketWriter::new();
    if ver.protocol >= 764 {
        // 1.20.2+: ChunkPos packed i64 ((z as i64) << 32) | ((x as u32) as i64)
        let packed = ((chunk_z as i64) << 32) | ((chunk_x as u32) as i64);
        w.write_i64(packed);
    } else {
        // 1.9 - 1.20.1: (chunk_x: i32, chunk_z: i32)
        w.write_i32(chunk_x);
        w.write_i32(chunk_z);
    }
    w.into_inner()
}

fn compute_tab_complete_span(text: &str) -> (i32, i32) {
    let total_units = text.encode_utf16().count();
    if let Some(last_space) = text.rfind(' ') {
        let start = text[..last_space].encode_utf16().count() + 1;
        let len = total_units.saturating_sub(start);
        (start as i32, len as i32)
    } else if text.starts_with('/') {
        (1, total_units.saturating_sub(1) as i32)
    } else {
        (0, total_units as i32)
    }
}

fn consume_chat_message_trailing(
    r: &mut PacketReader<'_>,
    ver: ProtocolVersion,
) -> Result<(), ProtocolError> {
    if ver.protocol < 759 || r.is_empty() {
        return Ok(());
    }
    if ver.protocol == 759 {
        let _ts = r.read_i64()?;
        let _salt = r.read_i64()?;
        let _sig = r.read_byte_array()?;
        let _signed_preview = r.read_bool()?;
    } else if ver.protocol == 760 {
        let _ts = r.read_i64()?;
        let _salt = r.read_i64()?;
        let _sig = r.read_byte_array()?;
        let _signed_preview = r.read_bool()?;
        let last_seen = r.read_varint()?;
        if last_seen < 0 {
            return Err(ProtocolError::NegativeLength(last_seen));
        }
        if last_seen > 64 {
            return Err(ProtocolError::InvalidFrame(format!(
                "signed chat last_seen count {last_seen} exceeds max 64"
            )));
        }
        for _ in 0..(last_seen as usize) {
            let _sender = r.read_uuid()?;
            let _entry_sig = r.read_byte_array()?;
        }
        if r.read_bool()? {
            let _sender = r.read_uuid()?;
            let _entry_sig = r.read_byte_array()?;
        }
    } else {
        // 1.19.3+ (>= 761)
        let _ts = r.read_i64()?;
        let _salt = r.read_i64()?;
        if r.read_bool()? {
            let _sig = r.read_bytes(256)?;
        }
        let _message_count = r.read_varint()?;
        let _acknowledged = r.read_bytes(3)?;
        if ver.protocol >= 770 && !r.is_empty() {
            let _checksum = r.read_u8()?;
        }
    }
    Ok(())
}

fn consume_chat_command_trailing(
    r: &mut PacketReader<'_>,
    ver: ProtocolVersion,
) -> Result<(), ProtocolError> {
    if ver.protocol < 759 || ver.protocol >= 766 || r.is_empty() {
        return Ok(());
    }
    let _ts = r.read_i64()?;
    let _salt = r.read_i64()?;
    let arg_count = r.read_varint()?;
    if arg_count < 0 {
        return Err(ProtocolError::NegativeLength(arg_count));
    }
    if arg_count > 64 {
        return Err(ProtocolError::InvalidFrame(format!(
            "signed chat command arg_count {arg_count} exceeds max 64"
        )));
    }
    for _ in 0..(arg_count as usize) {
        let _arg_name = r.read_string()?;
        if ver.protocol >= 761 {
            let _sig = r.read_bytes(256)?;
        } else {
            let _sig = r.read_byte_array()?;
        }
    }
    if ver.protocol == 759 {
        let _signed_preview = r.read_bool()?;
    } else if ver.protocol == 760 {
        let _signed_preview = r.read_bool()?;
        let last_seen = r.read_varint()?;
        if last_seen < 0 {
            return Err(ProtocolError::NegativeLength(last_seen));
        }
        if last_seen > 64 {
            return Err(ProtocolError::InvalidFrame(format!(
                "signed chat command last_seen count {last_seen} exceeds max 64"
            )));
        }
        for _ in 0..(last_seen as usize) {
            let _sender = r.read_uuid()?;
            let _entry_sig = r.read_byte_array()?;
        }
        if r.read_bool()? {
            let _sender = r.read_uuid()?;
            let _entry_sig = r.read_byte_array()?;
        }
    } else {
        let _message_count = r.read_varint()?;
        let _acknowledged = r.read_bytes(3)?;
    }
    Ok(())
}

fn consume_chat_command_signed_trailing(
    r: &mut PacketReader<'_>,
    ver: ProtocolVersion,
) -> Result<(), ProtocolError> {
    if r.is_empty() {
        return Ok(());
    }
    let _ts = r.read_i64()?;
    let _salt = r.read_i64()?;
    let arg_count = r.read_varint()?;
    if arg_count < 0 {
        return Err(ProtocolError::NegativeLength(arg_count));
    }
    if arg_count > 64 {
        return Err(ProtocolError::InvalidFrame(format!(
            "signed chat command arg_count {arg_count} exceeds max 64"
        )));
    }
    for _ in 0..(arg_count as usize) {
        let _arg_name = r.read_string()?;
        let _sig = r.read_bytes(256)?;
    }
    let _message_count = r.read_varint()?;
    let _acknowledged = r.read_bytes(3)?;
    if ver.protocol >= 770 && !r.is_empty() {
        let _checksum = r.read_u8()?;
    }
    Ok(())
}

fn sanitize_resource_location(raw: &str) -> String {
    let (ns, path) = match raw.split_once(':') {
        Some((n, p)) => (n, p),
        None => ("minecraft", raw),
    };
    let clean_ns: String = ns
        .chars()
        .map(|c| {
            let lc = c.to_ascii_lowercase();
            if lc.is_ascii_lowercase() || lc.is_ascii_digit() || matches!(lc, '_' | '-' | '.') {
                lc
            } else {
                '_'
            }
        })
        .collect();
    let clean_path: String = path
        .chars()
        .map(|c| {
            let lc = c.to_ascii_lowercase();
            if lc.is_ascii_lowercase()
                || lc.is_ascii_digit()
                || matches!(lc, '_' | '-' | '.' | '/')
            {
                lc
            } else {
                '_'
            }
        })
        .collect();
    let final_ns = if clean_ns.is_empty() {
        "minecraft"
    } else {
        clean_ns.as_str()
    };
    let final_path = if clean_path.is_empty() {
        "unknown"
    } else {
        clean_path.as_str()
    };
    format!("{final_ns}:{final_path}")
}

fn sound_category_for_1_8(sound_name: &str) -> i32 {
    // Mojang SoundSource enum (1.9+):
    // 0=MASTER, 1=MUSIC, 2=RECORDS, 3=WEATHER, 4=BLOCKS, 5=HOSTILE, 6=NEUTRAL, 7=PLAYERS
    if sound_name.starts_with("records.") {
        2
    } else if sound_name.starts_with("dig.")
        || sound_name.starts_with("step.")
        || sound_name.starts_with("tile.")
        || sound_name.starts_with("fire.")
        || sound_name.starts_with("portal.")
        || sound_name.starts_with("note.")
        || matches!(
            sound_name,
            "liquid.water"
                | "liquid.lava"
                | "liquid.lavapop"
                | "random.chestopen"
                | "random.chestclosed"
                | "random.door_open"
                | "random.door_close"
                | "random.wood_click"
                | "random.anvil_land"
                | "random.anvil_use"
                | "random.anvil_break"
                | "random.glass"
                | "random.fizz"
                | "game.tnt.primed"
        )
    {
        4
    } else if sound_name.starts_with("game.hostile.")
        || sound_name.starts_with("creeper.")
        || sound_name.starts_with("mob.zombie.")
        || sound_name.starts_with("mob.skeleton.")
        || sound_name.starts_with("mob.creeper.")
        || sound_name.starts_with("mob.spider.")
        || sound_name.starts_with("mob.silverfish.")
        || sound_name.starts_with("mob.blaze.")
        || sound_name.starts_with("mob.ghast.")
        || sound_name.starts_with("mob.endermen.")
        || sound_name.starts_with("mob.enderdragon.")
        || sound_name.starts_with("mob.wither.")
        || sound_name.starts_with("mob.slime.")
        || sound_name.starts_with("mob.magmacube.")
        || sound_name.starts_with("mob.witch.")
        || sound_name.starts_with("mob.guardian.")
    {
        5
    } else if sound_name.starts_with("game.neutral.") || sound_name.starts_with("mob.") {
        6
    } else if sound_name.starts_with("game.player.")
        || matches!(
            sound_name,
            "random.eat"
                | "random.burp"
                | "random.drink"
                | "random.levelup"
                | "random.orb"
                | "random.pop"
                | "random.bow"
                | "random.bowhit"
                | "random.successful_hit"
                | "random.break"
                | "game.potion.smash"
                | "liquid.splash"
                | "liquid.swim"
                | "random.splash"
        )
    {
        7
    } else {
        0
    }
}

fn map_1_8_sound_name(sound_name: &str, ver: ProtocolVersion) -> std::borrow::Cow<'_, str> {
    if ver.protocol < 107 {
        return std::borrow::Cow::Borrowed(sound_name);
    }
    let flat = ver.uses_flattened_blocks(); // >= 393 (1.13+)
    let mapped = match sound_name {
        // Common UI / gameplay / random sounds
        "random.orb" => "minecraft:entity.experience_orb.pickup",
        "random.explode" => "minecraft:entity.generic.explode",
        "random.click" => "minecraft:ui.button.click",
        "random.bow" => "minecraft:entity.arrow.shoot",
        "random.bowhit" => "minecraft:entity.arrow.hit",
        "random.successful_hit" => "minecraft:entity.arrow.hit_player",
        "random.pop" => "minecraft:entity.item.pickup",
        "random.levelup" => "minecraft:entity.player.levelup",
        "random.eat" => "minecraft:entity.generic.eat",
        "random.burp" => "minecraft:entity.player.burp",
        "random.drink" => "minecraft:entity.generic.drink",
        "random.anvil_land" => "minecraft:block.anvil.land",
        "random.anvil_use" => "minecraft:block.anvil.use",
        "random.anvil_break" => "minecraft:block.anvil.destroy",
        "random.glass" => "minecraft:block.glass.break",
        "random.splash" => "minecraft:entity.generic.splash",
        "random.fizz" => "minecraft:block.fire.extinguish",
        "random.break" => "minecraft:entity.item.break",
        "random.chestopen" => "minecraft:block.chest.open",
        "random.chestclosed" => "minecraft:block.chest.close",
        "random.door_open" => "minecraft:block.wooden_door.open",
        "random.door_close" => "minecraft:block.wooden_door.close",
        "random.wood_click" => {
            if flat {
                "minecraft:block.wooden_button.click_on"
            } else {
                "minecraft:block.wood_button.click_on"
            }
        }
        "game.tnt.primed" => "minecraft:entity.tnt.primed",
        "game.potion.smash" => "minecraft:entity.splash_potion.break",
        "game.player.hurt" | "game.neutral.hurt" => "minecraft:entity.player.hurt",
        "game.player.hurt.fall.small" => "minecraft:entity.player.small_fall",
        "game.player.hurt.fall.big" => "minecraft:entity.player.big_fall",
        "game.player.die" | "game.neutral.die" => "minecraft:entity.player.death",
        "game.player.swim" => "minecraft:entity.player.swim",
        "game.player.swim.splash" => "minecraft:entity.player.splash",
        "game.neutral.swim.splash" => "minecraft:entity.generic.splash",
        "game.hostile.hurt" => "minecraft:entity.hostile.hurt",
        "game.hostile.die" => "minecraft:entity.hostile.death",
        // Fire, liquids, weather, creeper fuse
        "creeper.primed" => "minecraft:entity.creeper.primed",
        "fire.ignite" => "minecraft:item.flintandsteel.use",
        "fire.fire" => "minecraft:block.fire.ambient",
        "liquid.water" => "minecraft:block.water.ambient",
        "liquid.lava" => "minecraft:block.lava.ambient",
        "liquid.lavapop" => "minecraft:block.lava.pop",
        "liquid.splash" => "minecraft:entity.generic.splash",
        "liquid.swim" => "minecraft:entity.generic.swim",
        "ambient.weather.thunder" => {
            if flat {
                "minecraft:entity.lightning_bolt.thunder"
            } else {
                "minecraft:entity.lightning.thunder"
            }
        }
        "ambient.weather.rain" => "minecraft:weather.rain",
        // Note block (block.note.* in 1.9-1.12.2 vs block.note_block.* in 1.13+)
        "note.pling" => {
            if flat {
                "minecraft:block.note_block.pling"
            } else {
                "minecraft:block.note.pling"
            }
        }
        "note.harp" => {
            if flat {
                "minecraft:block.note_block.harp"
            } else {
                "minecraft:block.note.harp"
            }
        }
        "note.bass" | "note.bassattack" => {
            if flat {
                "minecraft:block.note_block.bass"
            } else {
                "minecraft:block.note.bass"
            }
        }
        "note.bd" => {
            if flat {
                "minecraft:block.note_block.basedrum"
            } else {
                "minecraft:block.note.basedrum"
            }
        }
        "note.snare" => {
            if flat {
                "minecraft:block.note_block.snare"
            } else {
                "minecraft:block.note.snare"
            }
        }
        "note.hat" => {
            if flat {
                "minecraft:block.note_block.hat"
            } else {
                "minecraft:block.note.hat"
            }
        }
        // Pistons & portals
        "tile.piston.in" => "minecraft:block.piston.contract",
        "tile.piston.out" => "minecraft:block.piston.extend",
        "portal.portal" => "minecraft:block.portal.ambient",
        "portal.travel" => "minecraft:block.portal.travel",
        "portal.trigger" => "minecraft:block.portal.trigger",
        // Block dig & step sounds
        "dig.stone" => "minecraft:block.stone.break",
        "dig.grass" => "minecraft:block.grass.break",
        "dig.gravel" => "minecraft:block.gravel.break",
        "dig.sand" => "minecraft:block.sand.break",
        "dig.snow" => "minecraft:block.snow.break",
        "dig.wood" => "minecraft:block.wood.break",
        "dig.glass" => "minecraft:block.glass.break",
        "dig.cloth" => {
            if flat {
                "minecraft:block.wool.break"
            } else {
                "minecraft:block.cloth.break"
            }
        }
        "step.stone" => "minecraft:block.stone.step",
        "step.grass" => "minecraft:block.grass.step",
        "step.gravel" => "minecraft:block.gravel.step",
        "step.sand" => "minecraft:block.sand.step",
        "step.snow" => "minecraft:block.snow.step",
        "step.wood" => "minecraft:block.wood.step",
        "step.ladder" => "minecraft:block.ladder.step",
        "step.cloth" => {
            if flat {
                "minecraft:block.wool.step"
            } else {
                "minecraft:block.cloth.step"
            }
        }
        // Fireworks (entity.firework.* in 1.9-1.12.2 vs entity.firework_rocket.* in 1.13+)
        "fireworks.launch" => {
            if flat {
                "minecraft:entity.firework_rocket.launch"
            } else {
                "minecraft:entity.firework.launch"
            }
        }
        "fireworks.blast" => {
            if flat {
                "minecraft:entity.firework_rocket.blast"
            } else {
                "minecraft:entity.firework.blast"
            }
        }
        "fireworks.blast_far" => {
            if flat {
                "minecraft:entity.firework_rocket.blast_far"
            } else {
                "minecraft:entity.firework.blast_far"
            }
        }
        "fireworks.largeBlast" => {
            if flat {
                "minecraft:entity.firework_rocket.large_blast"
            } else {
                "minecraft:entity.firework.large_blast"
            }
        }
        "fireworks.largeBlast_far" => {
            if flat {
                "minecraft:entity.firework_rocket.large_blast_far"
            } else {
                "minecraft:entity.firework.large_blast_far"
            }
        }
        "fireworks.twinkle" => {
            if flat {
                "minecraft:entity.firework_rocket.twinkle"
            } else {
                "minecraft:entity.firework.twinkle"
            }
        }
        "fireworks.twinkle_far" => {
            if flat {
                "minecraft:entity.firework_rocket.twinkle_far"
            } else {
                "minecraft:entity.firework.twinkle_far"
            }
        }
        // Mobs (enderdragon/irongolem/endermen renamed in 1.13+)
        "mob.enderdragon.growl" => {
            if flat {
                "minecraft:entity.ender_dragon.growl"
            } else {
                "minecraft:entity.enderdragon.growl"
            }
        }
        "mob.enderdragon.hit" => {
            if flat {
                "minecraft:entity.ender_dragon.hurt"
            } else {
                "minecraft:entity.enderdragon.hurt"
            }
        }
        "mob.enderdragon.wings" => {
            if flat {
                "minecraft:entity.ender_dragon.flap"
            } else {
                "minecraft:entity.enderdragon.flap"
            }
        }
        "mob.enderdragon.end" => {
            if flat {
                "minecraft:entity.ender_dragon.death"
            } else {
                "minecraft:entity.enderdragon.death"
            }
        }
        "mob.wither.idle" => "minecraft:entity.wither.ambient",
        "mob.wither.shoot" => "minecraft:entity.wither.shoot",
        "mob.wither.spawn" => "minecraft:entity.wither.spawn",
        "mob.wither.death" => "minecraft:entity.wither.death",
        "mob.wither.hurt" => "minecraft:entity.wither.hurt",
        "mob.endermen.portal" => {
            if flat {
                "minecraft:entity.enderman.teleport"
            } else {
                "minecraft:entity.endermen.teleport"
            }
        }
        "mob.endermen.scream" => {
            if flat {
                "minecraft:entity.enderman.scream"
            } else {
                "minecraft:entity.endermen.scream"
            }
        }
        "mob.endermen.hit" => {
            if flat {
                "minecraft:entity.enderman.hurt"
            } else {
                "minecraft:entity.endermen.hurt"
            }
        }
        "mob.endermen.death" => {
            if flat {
                "minecraft:entity.enderman.death"
            } else {
                "minecraft:entity.endermen.death"
            }
        }
        "mob.endermen.idle" => {
            if flat {
                "minecraft:entity.enderman.ambient"
            } else {
                "minecraft:entity.endermen.ambient"
            }
        }
        "mob.endermen.stare" => {
            if flat {
                "minecraft:entity.enderman.stare"
            } else {
                "minecraft:entity.endermen.stare"
            }
        }
        "mob.ghast.charge" => "minecraft:entity.ghast.warn",
        "mob.ghast.moan" => "minecraft:entity.ghast.ambient",
        "mob.ghast.scream" => "minecraft:entity.ghast.hurt",
        "mob.ghast.death" => "minecraft:entity.ghast.death",
        "mob.ghast.fireball" => "minecraft:entity.ghast.shoot",
        "mob.silverfish.say" => "minecraft:entity.silverfish.ambient",
        "mob.silverfish.hit" => "minecraft:entity.silverfish.hurt",
        "mob.silverfish.kill" => "minecraft:entity.silverfish.death",
        "mob.silverfish.step" => "minecraft:entity.silverfish.step",
        "mob.blaze.hit" => "minecraft:entity.blaze.hurt",
        "mob.blaze.death" => "minecraft:entity.blaze.death",
        "mob.zombie.hurt" => "minecraft:entity.zombie.hurt",
        "mob.zombie.death" => "minecraft:entity.zombie.death",
        "mob.zombie.say" => "minecraft:entity.zombie.ambient",
        "mob.skeleton.hurt" => "minecraft:entity.skeleton.hurt",
        "mob.skeleton.death" => "minecraft:entity.skeleton.death",
        "mob.skeleton.say" => "minecraft:entity.skeleton.ambient",
        "mob.creeper.say" => "minecraft:entity.creeper.hurt",
        "mob.creeper.death" => "minecraft:entity.creeper.death",
        "mob.villager.hit" => "minecraft:entity.villager.hurt",
        "mob.villager.death" => "minecraft:entity.villager.death",
        "mob.villager.yes" => "minecraft:entity.villager.yes",
        "mob.villager.no" => "minecraft:entity.villager.no",
        "mob.villager.idle" => "minecraft:entity.villager.ambient",
        "mob.villager.haggle" => {
            if flat {
                "minecraft:entity.villager.trade"
            } else {
                "minecraft:entity.villager.trading"
            }
        }
        "mob.irongolem.throw" => {
            if flat {
                "minecraft:entity.iron_golem.attack"
            } else {
                "minecraft:entity.irongolem.attack"
            }
        }
        "mob.irongolem.walk" => {
            if flat {
                "minecraft:entity.iron_golem.step"
            } else {
                "minecraft:entity.irongolem.step"
            }
        }
        "mob.irongolem.hit" => {
            if flat {
                "minecraft:entity.iron_golem.hurt"
            } else {
                "minecraft:entity.irongolem.hurt"
            }
        }
        "mob.irongolem.death" => {
            if flat {
                "minecraft:entity.iron_golem.death"
            } else {
                "minecraft:entity.irongolem.death"
            }
        }
        "mob.chicken.plop" => "minecraft:entity.chicken.egg",
        "mob.wolf.bark" => "minecraft:entity.wolf.ambient",
        "mob.cat.meow" => "minecraft:entity.cat.ambient",
        other => {
            return std::borrow::Cow::Owned(sanitize_resource_location(other));
        }
    };
    std::borrow::Cow::Borrowed(mapped)
}

fn translate_particle_id(id_1_8: i32, ver: ProtocolVersion) -> i32 {
    if !ver.uses_flattened_blocks() {
        return id_1_8.max(0);
    }
    generated::particle_to_wire(ver.protocol, id_1_8)
}

#[inline]
fn clamp_rgb_component(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn pack_rgb_u24(r: f32, g: f32, b: f32) -> u32 {
    let rb = (r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let gb = (g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let bb = (b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (rb << 16) | (gb << 8) | bb
}

fn extract_particle_rgb_color(
    id_1_8: i32,
    count: i32,
    offset_x: f32,
    offset_y: f32,
    offset_z: f32,
    ver: ProtocolVersion,
) -> Option<(f32, f32, f32)> {
    if count != 0 {
        return None;
    }
    match id_1_8 {
        30 if ver.protocol >= 393 => {
            // In 1.8.9 reddust (`EntityReddustFX`), offset_x == 0.0 defaults red to 1.0.
            let r = if offset_x == 0.0 {
                1.0
            } else {
                clamp_rgb_component(offset_x)
            };
            Some((r, clamp_rgb_component(offset_y), clamp_rgb_component(offset_z)))
        }
        15 | 16 if ver.protocol >= 766 => Some((
            clamp_rgb_component(offset_x),
            clamp_rgb_component(offset_y),
            clamp_rgb_component(offset_z),
        )),
        13 | 14 if ver.protocol >= 773 => Some((
            clamp_rgb_component(offset_x),
            clamp_rgb_component(offset_y),
            clamp_rgb_component(offset_z),
        )),
        _ => None,
    }
}

fn write_particle_options(
    w: &mut PacketWriter,
    id_1_8: i32,
    data: &[i32],
    rgb_color: Option<(f32, f32, f32)>,
    ver: ProtocolVersion,
) {
    if !ver.uses_flattened_blocks() {
        let expected = crate::packets::particle_extra_data_len(id_1_8);
        for i in 0..expected {
            let val = match (id_1_8, i) {
                (36, 0) => match data.first().copied() {
                    Some(id) if id > 0 => id,
                    _ => 1,
                },
                (37 | 38, 0) => data.first().copied().unwrap_or(1),
                _ => data.get(i).copied().unwrap_or(0),
            };
            w.write_varint(val);
        }
        return;
    }
    match id_1_8 {
        13 | 14 if ver.protocol >= 773 => {
            // 1.21.9+ (>= 773): effect / instant_effect gained SpellParticleOption (color: i32, power: f32).
            let color = match rgb_color {
                Some((r, g, b)) => (0xFF00_0000u32 | pack_rgb_u24(r, g, b)) as i32,
                None => -1,
            };
            w.write_i32(color);
            w.write_f32(1.0);
        }
        15 | 16 if ver.protocol >= 766 => {
            // 1.20.5+ (>= 766): mobSpell / mobSpellAmbient map to entity_effect (ColorParticleOption: ARGB i32).
            let argb = match rgb_color {
                Some((r, g, b)) => (0xFF00_0000u32 | pack_rgb_u24(r, g, b)) as i32,
                None => -1,
            };
            w.write_i32(argb);
        }
        30 => {
            // dust: RGB+scale in <768, packed RGB i32 + scale in >=768
            let (r, g, b) = rgb_color.unwrap_or((1.0, 0.0, 0.0));
            if ver.protocol >= 768 {
                w.write_i32(pack_rgb_u24(r, g, b) as i32);
                w.write_f32(1.0);
            } else {
                w.write_f32(r);
                w.write_f32(g);
                w.write_f32(b);
                w.write_f32(1.0);
            }
        }
        35 if ver.protocol >= 757 => {
            // block_marker(minecraft:barrier)
            w.write_varint(translate_block_state(BlockState::new(166, 0), ver));
        }
        36 => {
            let item_id = data.first().copied().unwrap_or(1) as i16;
            let dmg = data.get(1).copied().unwrap_or(0) as i16;
            if ver.protocol >= 775 {
                // 26.1+ (>= 775): ItemTemplate (item_id, count, added_count, removed_count)
                let wire_item =
                    crate::multiversion::items::translate_item_id(item_id.max(1), dmg, ver);
                w.write_varint(wire_item);
                w.write_varint(1);
                w.write_varint(0);
                w.write_varint(0);
            } else {
                let slot = Some(ItemStack::new(item_id.max(1), 1, dmg));
                encode_slot(w, &slot, ver);
            }
        }
        37 | 38 => {
            // 1.8.9 blockcrack/blockdust encodes block_id | (meta << 12).
            let raw = data.first().copied().unwrap_or(1) as u32;
            let block_id = (raw & 0x0FFF) as u16;
            let meta = ((raw >> 12) & 0x0F) as u8;
            w.write_varint(translate_block_state(BlockState::new(block_id, meta), ver));
        }
        _ => {}
    }
}

fn read_move_flags(reader: &mut PacketReader<'_>, ver: ProtocolVersion) -> Result<bool, ProtocolError> {
    if ver.protocol >= 768 {
        Ok((reader.read_u8()? & 0x01) != 0)
    } else {
        reader.read_bool()
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_join_game(
    ver: ProtocolVersion,
    entity_id: EntityId,
    gamemode: a05777mc_types::GameMode,
    hardcore: bool,
    dimension: Dimension,
    difficulty: a05777mc_types::Difficulty,
    max_players: u8,
    level_type: &str,
    reduced_debug_info: bool,
    view_distance: i32,
    online_mode: bool,
) -> Vec<u8> {
    let world_name = dimension_world_name(dimension);
    let gm_byte = gamemode.as_u8() | if hardcore && ver.protocol < 751 { 0x08 } else { 0 };

    let mut w = PacketWriter::new();
    w.write_i32(entity_id.0);

    if ver.protocol < 477 {
        w.write_u8(gm_byte);
        if ver.protocol <= 107 {
            // 1.9 (protocol 107) still uses i8 dimension; i32 started in 1.9.1 (108).
            w.write_i8(dimension.as_i8());
        } else {
            w.write_i32(dimension.as_i8() as i32);
        }
        w.write_u8(difficulty.as_u8());
        w.write_u8(max_players);
        w.write_string(level_type);
        w.write_bool(reduced_debug_info);
    } else if ver.protocol < 735 {
        w.write_u8(gm_byte);
        w.write_i32(dimension.as_i8() as i32);
        if ver.protocol >= 573 {
            w.write_i64(0); // hashed_seed
        }
        w.write_u8(max_players);
        w.write_string(level_type);
        w.write_varint(view_distance);
        w.write_bool(reduced_debug_info);
        if ver.protocol >= 573 {
            w.write_bool(true); // enable_respawn_screen
        }
    } else if ver.protocol < 764 {
        if ver.protocol >= 751 {
            w.write_bool(hardcore);
        }
        w.write_u8(gm_byte);
        w.write_i8(-1); // previous gamemode
        w.write_varint(3); // all 3 standard dimensions
        w.write_string("minecraft:overworld");
        w.write_string("minecraft:the_nether");
        w.write_string("minecraft:the_end");
        w.write_bytes(&build_legacy_registry_codec_nbt_for_version_cached(ver));
        if ver.protocol >= 759 || ver.protocol < 751 {
            w.write_string(world_name); // String identifier in 1.16-1.16.1 (735-736) and 1.19-1.20.1 (759-763)
        } else {
            w.write_bytes(&dimension_type_named_nbt_for_version_cached(ver, dimension));
        }
        w.write_string(world_name);
        w.write_i64(0); // hashed_seed
        if ver.protocol < 751 {
            w.write_u8(max_players);
        } else {
            w.write_varint(max_players as i32);
        }
        w.write_varint(view_distance);
        if ver.protocol >= 757 {
            w.write_varint(view_distance); // simulation_distance
        }
        w.write_bool(reduced_debug_info);
        w.write_bool(true); // enable_respawn_screen
        w.write_bool(false); // is_debug
        w.write_bool(level_type == "flat"); // is_flat
        if ver.protocol >= 759 {
            w.write_bool(false); // has_death_location
        }
        if ver.protocol >= 763 {
            w.write_varint(0); // portal_cooldown
        }
    } else {
        // 1.20.2 - 26.4+
        w.write_bool(hardcore);
        w.write_varint(3);
        w.write_string("minecraft:overworld");
        w.write_string("minecraft:the_nether");
        w.write_string("minecraft:the_end");
        w.write_varint(max_players as i32);
        w.write_varint(view_distance);
        w.write_varint(view_distance); // simulation_distance
        w.write_bool(reduced_debug_info);
        w.write_bool(true); // enable_respawn_screen
        w.write_bool(false); // do_limited_crafting
        if ver.protocol >= 766 {
            w.write_varint(dimension_registry_index(dimension));
        } else {
            w.write_string(world_name);
        }
        w.write_string(world_name);
        if !ver.uses_26_4_spawn_info_format() {
            w.write_i64(0); // hashed_seed (removed in 26.4 / protocol >= 778)
        }
        if ver.uses_26_3_varint_gamemode() {
            w.write_varint(gamemode.as_u8() as i32);
            w.write_varint(0); // previous_gamemode OptionalVarInt (0 = None)
        } else {
            w.write_u8(gamemode.as_u8());
            w.write_i8(-1); // previous_gamemode
        }
        if !ver.uses_26_4_spawn_info_format() {
            w.write_bool(false); // is_debug (removed in 26.4 / protocol >= 778)
        }
        w.write_bool(level_type == "flat");
        w.write_bool(false); // has_death_location
        w.write_varint(0); // portal_cooldown
        if ver.protocol >= 768 {
            w.write_varint(63); // sea_level (1.21.2+)
        }
        if ver.protocol >= 776 {
            w.write_bool(online_mode); // online_mode (26.2+)
        }
        if ver.protocol >= 766 {
            w.write_bool(false); // enforces_secure_chat
        }
    }
    w.into_inner()
}

fn encode_respawn(
    ver: ProtocolVersion,
    dimension: Dimension,
    difficulty: a05777mc_types::Difficulty,
    gamemode: a05777mc_types::GameMode,
    level_type: &str,
) -> Vec<u8> {
    let mut w = PacketWriter::new();
    let world_name = dimension_world_name(dimension);

    if ver.protocol < 573 {
        w.write_i32(dimension.as_i8() as i32);
        if ver.protocol < 477 {
            w.write_u8(difficulty.as_u8());
        }
        w.write_u8(gamemode.as_u8());
        w.write_string(level_type);
    } else if ver.protocol < 735 {
        w.write_i32(dimension.as_i8() as i32);
        w.write_i64(0);
        w.write_u8(gamemode.as_u8());
        w.write_string(level_type);
    } else if ver.protocol < 764 {
        if ver.protocol >= 759 || ver.protocol < 751 {
            w.write_string(world_name);
        } else {
            w.write_bytes(&dimension_type_named_nbt_for_version_cached(ver, dimension));
        }
        w.write_string(world_name);
        w.write_i64(0);
        w.write_u8(gamemode.as_u8());
        w.write_i8(-1);
        w.write_bool(false);
        w.write_bool(level_type == "flat");
        if ver.protocol >= 761 {
            w.write_u8(0x03); // data_kept
        } else {
            w.write_bool(true);
        }
        if ver.protocol >= 759 {
            w.write_bool(false); // has_death_location
        }
        if ver.protocol >= 763 {
            w.write_varint(0); // portal_cooldown
        }
    } else {
        if ver.protocol >= 766 {
            w.write_varint(dimension_registry_index(dimension));
        } else {
            w.write_string(world_name);
        }
        w.write_string(world_name);
        if !ver.uses_26_4_spawn_info_format() {
            w.write_i64(0);
        }
        if ver.uses_26_3_varint_gamemode() {
            w.write_varint(gamemode.as_u8() as i32);
            w.write_varint(0); // previous_gamemode OptionalVarInt (0 = None)
        } else {
            w.write_u8(gamemode.as_u8());
            w.write_i8(-1);
        }
        if !ver.uses_26_4_spawn_info_format() {
            w.write_bool(false);
        }
        w.write_bool(level_type == "flat");
        w.write_bool(false); // has_death_location
        w.write_varint(0); // portal_cooldown
        if ver.protocol >= 768 {
            w.write_varint(63); // sea_level
        }
        w.write_u8(0x03); // data_kept
    }
    w.into_inner()
}

/// Encodes a single `BlockChange` packet (plus the `1.12–1.12.2` red-bed `UpdateBlockEntity`
/// follow-up when placing a bed) for any protocol version `47..=779+`, resolving neighbor-dependent
/// `1.13+` (`>= 393`) block states via `get_neighbor`.
///
/// - For `< 393` (`1.8.9–1.12.2`), emits the legacy `(id << 4) | meta` value without querying
///   `get_neighbor`.
/// - For `>= 393` (`1.13–26.4.1+`), uses [`translate_block_state_with_neighbors`] so fences,
///   cobblestone walls, iron bars, glass panes, corner stairs, double chests, upper/lower door
///   halves, fence gates, snowy blocks, vines, fire, redstone wire, and tripwire match
///   `ChunkData` state IDs 1:1.
pub fn encode_block_change_with_neighbors<F>(
    location: BlockPos,
    block_state: BlockState,
    ver: ProtocolVersion,
    get_neighbor: F,
) -> Vec<(i32, Vec<u8>)>
where
    F: Fn(BlockPos) -> Option<BlockState>,
{
    let ids = ver.clientbound_ids_ref();
    let mut w = PacketWriter::new();
    write_versioned_position(&mut w, location, ver);
    w.write_varint(translate_block_state_with_neighbors(
        block_state,
        location,
        ver,
        get_neighbor,
    ));
    let mut out = Vec::with_capacity(2);
    out.push((ids.block_change, w.into_inner()));
    if (335..=340).contains(&ver.protocol) && block_state.block_id() == 26 {
        out.push(encode_1_12_red_bed_block_entity(
            location,
            ver,
            ids.update_block_entity,
        ));
    }
    out
}

/// Encodes one or more `MultiBlockChange` packets (plus `1.12–1.12.2` red-bed `UpdateBlockEntity`
/// follow-ups when applicable) for any protocol version `47..=779+`, resolving neighbor-dependent
/// `1.13+` (`>= 393`) block states via `get_neighbor`.
///
/// Handles both the `< 1.16.2` (`< 751`) chunk-wide format and the `1.16.2+` (`>= 751`)
/// per-section packed `VarLong` format (including `suppress_light_updates` on `751..=762` and
/// its removal on `>= 763`).
pub fn encode_multi_block_change_with_neighbors<F>(
    chunk_x: i32,
    chunk_z: i32,
    records: &[BlockChangeRecord],
    ver: ProtocolVersion,
    get_neighbor: F,
) -> Vec<(i32, Vec<u8>)>
where
    F: Fn(BlockPos) -> Option<BlockState>,
{
    let ids = ver.clientbound_ids_ref();
    let base_x = chunk_x.wrapping_mul(16);
    let base_z = chunk_z.wrapping_mul(16);
    if ver.protocol < 751 {
        let mut w = PacketWriter::new();
        w.write_i32(chunk_x);
        w.write_i32(chunk_z);
        w.write_varint(records.len() as i32);
        for rec in records {
            let pos = BlockPos::new(
                base_x.wrapping_add(i32::from(rec.local_x())),
                i32::from(rec.y),
                base_z.wrapping_add(i32::from(rec.local_z())),
            );
            w.write_u8(rec.horizontal_pos);
            w.write_u8(rec.y);
            w.write_varint(translate_block_state_with_neighbors(
                rec.block_state,
                pos,
                ver,
                &get_neighbor,
            ));
        }
        let mut out = vec![(ids.multi_block_change, w.into_inner())];
        if (335..=340).contains(&ver.protocol) {
            for rec in records {
                if rec.block_state.block_id() == 26 {
                    let pos = BlockPos::new(
                        base_x.wrapping_add(i32::from(rec.local_x())),
                        i32::from(rec.y),
                        base_z.wrapping_add(i32::from(rec.local_z())),
                    );
                    out.push(encode_1_12_red_bed_block_entity(
                        pos,
                        ver,
                        ids.update_block_entity,
                    ));
                }
            }
        }
        return out;
    }

    // 1.16.2+: group by section_y
    let mut by_sec: [Vec<BlockChangeRecord>; 16] = Default::default();
    for &rec in records {
        let sec = (rec.y as usize) >> 4;
        if sec < 16 {
            by_sec[sec].push(rec);
        }
    }
    let mut packets = Vec::new();
    for (sec_y, recs) in by_sec.iter().enumerate() {
        if recs.is_empty() {
            continue;
        }
        let mut w = PacketWriter::new();
        let section_pos = ((chunk_x as i64 & 0x3F_FFFF) << 42)
            | ((chunk_z as i64 & 0x3F_FFFF) << 20)
            | (sec_y as i64 & 0xFFFFF);
        w.write_i64(section_pos);
        if ver.protocol < 763 {
            w.write_bool(false); // suppress_light_updates (removed in 1.20)
        }
        w.write_varint(recs.len() as i32);
        for rec in recs {
            let pos = BlockPos::new(
                base_x.wrapping_add(i32::from(rec.local_x())),
                i32::from(rec.y),
                base_z.wrapping_add(i32::from(rec.local_z())),
            );
            let state =
                translate_block_state_with_neighbors(rec.block_state, pos, ver, &get_neighbor)
                    as i64;
            let lx = rec.local_x() as i64;
            let ly = (rec.y & 0x0F) as i64;
            let lz = rec.local_z() as i64;
            let packed = (state << 12) | (lx << 8) | (lz << 4) | ly;
            w.write_varlong(packed);
        }
        packets.push((ids.multi_block_change, w.into_inner()));
    }
    packets
}

fn encode_player_list_modern(
    action: &PlayerListAction,
    ver: ProtocolVersion,
    ids: &crate::multiversion::packet_ids::ClientboundPacketIds,
) -> Vec<(i32, Vec<u8>)> {
    if !ver.uses_player_info_update() {
        let mut w = PacketWriter::new();
        match action {
            PlayerListAction::AddPlayer(entries) => {
                w.write_varint(0);
                w.write_varint(entries.len() as i32);
                for e in entries {
                    w.write_uuid(&e.profile.uuid);
                    w.write_string(&e.profile.name);
                    w.write_varint(e.profile.properties.len() as i32);
                    for p in &e.profile.properties {
                        w.write_string(&p.name);
                        w.write_string(&p.value);
                        match &p.signature {
                            Some(sig) => {
                                w.write_bool(true);
                                w.write_string(sig);
                            }
                            None => w.write_bool(false),
                        }
                    }
                    w.write_varint(e.gamemode.as_u8() as i32);
                    w.write_varint(e.ping);
                    match &e.display_name {
                        Some(dn) => {
                            w.write_bool(true);
                            write_text_component(&mut w, dn, ver);
                        }
                        None => w.write_bool(false),
                    }
                    if ver.protocol >= 759 && ver.protocol <= 760 {
                        w.write_bool(false); // optional sig data (1.19-1.19.2)
                    }
                }
            }
            PlayerListAction::UpdateGamemode(entries) => {
                w.write_varint(1);
                w.write_varint(entries.len() as i32);
                for (uuid, gm) in entries {
                    w.write_uuid(uuid);
                    w.write_varint(gm.as_u8() as i32);
                }
            }
            PlayerListAction::UpdateLatency(entries) => {
                w.write_varint(2);
                w.write_varint(entries.len() as i32);
                for (uuid, ping) in entries {
                    w.write_uuid(uuid);
                    w.write_varint(*ping);
                }
            }
            PlayerListAction::UpdateDisplayName(entries) => {
                w.write_varint(3);
                w.write_varint(entries.len() as i32);
                for (uuid, dn) in entries {
                    w.write_uuid(uuid);
                    match dn {
                        Some(c) => {
                            w.write_bool(true);
                            write_text_component(&mut w, c, ver);
                        }
                        None => w.write_bool(false),
                    }
                }
            }
            PlayerListAction::RemovePlayer(uuids) => {
                w.write_varint(4);
                w.write_varint(uuids.len() as i32);
                for uuid in uuids {
                    w.write_uuid(uuid);
                }
            }
        }
        return vec![(ids.player_list_item, w.into_inner())];
    }

    // 1.19.3+ (PlayerInfoUpdate / PlayerInfoRemove)
    let mut w = PacketWriter::new();
    match action {
        PlayerListAction::RemovePlayer(uuids) => {
            w.write_varint(uuids.len() as i32);
            for u in uuids {
                w.write_uuid(u);
            }
            vec![(ids.player_info_remove, w.into_inner())]
        }
        PlayerListAction::AddPlayer(entries) => {
            // Bitmask: ADD_PLAYER(0x01) | UPDATE_GAME_MODE(0x04) | UPDATE_LISTED(0x08) | UPDATE_LATENCY(0x10) | UPDATE_DISPLAY_NAME(0x20)
            // + UPDATE_HAT(0x80) on 1.21.4+ (>= 769) so skin hat overlays render in tab list.
            let mut mask: u8 = 0x01 | 0x04 | 0x08 | 0x10 | 0x20;
            if ver.protocol >= 769 {
                mask |= 0x80;
            }
            w.write_u8(mask);
            w.write_varint(entries.len() as i32);
            for e in entries {
                w.write_uuid(&e.profile.uuid);
                w.write_string(&e.profile.name);
                w.write_varint(e.profile.properties.len() as i32);
                for p in &e.profile.properties {
                    w.write_string(&p.name);
                    w.write_string(&p.value);
                    match &p.signature {
                        Some(sig) => {
                            w.write_bool(true);
                            w.write_string(sig);
                        }
                        None => w.write_bool(false),
                    }
                }
                w.write_varint(e.gamemode.as_u8() as i32);
                w.write_bool(!e.profile.name.starts_with("NPC_")); // listed
                w.write_varint(e.ping);
                match &e.display_name {
                    Some(dn) => {
                        w.write_bool(true);
                        write_text_component(&mut w, dn, ver);
                    }
                    None => w.write_bool(false),
                }
                if ver.protocol >= 769 {
                    w.write_bool(true); // show_hat
                }
            }
            vec![(ids.player_list_item, w.into_inner())]
        }
        PlayerListAction::UpdateGamemode(entries) => {
            w.write_u8(0x04);
            w.write_varint(entries.len() as i32);
            for (u, gm) in entries {
                w.write_uuid(u);
                w.write_varint(gm.as_u8() as i32);
            }
            vec![(ids.player_list_item, w.into_inner())]
        }
        PlayerListAction::UpdateLatency(entries) => {
            w.write_u8(0x10);
            w.write_varint(entries.len() as i32);
            for (u, ping) in entries {
                w.write_uuid(u);
                w.write_varint(*ping);
            }
            vec![(ids.player_list_item, w.into_inner())]
        }
        PlayerListAction::UpdateDisplayName(entries) => {
            w.write_u8(0x20);
            w.write_varint(entries.len() as i32);
            for (u, dn) in entries {
                w.write_uuid(u);
                match dn {
                    Some(c) => {
                        w.write_bool(true);
                        write_text_component(&mut w, c, ver);
                    }
                    None => w.write_bool(false),
                }
            }
            vec![(ids.player_list_item, w.into_inner())]
        }
    }
}

fn encode_teams_modern(
    w: &mut PacketWriter,
    team_name: &str,
    mode: &TeamMode,
    ver: ProtocolVersion,
) {
    if ver.protocol <= 340 {
        w.write_string(crate::varint::clamp_utf16_no_trailing_section(
            team_name, 16,
        ));
    } else {
        w.write_string(team_name);
    }
    match mode {
        TeamMode::Create {
            display_name,
            prefix,
            suffix,
            friendly_fire,
            name_tag_visibility,
            color,
            players,
        } => {
            w.write_i8(0);
            write_team_params(
                w,
                team_name,
                display_name,
                prefix,
                suffix,
                *friendly_fire,
                name_tag_visibility,
                *color,
                ver,
            );
            w.write_varint(players.len() as i32);
            for p in players {
                if ver.protocol <= 340 {
                    w.write_string(crate::varint::clamp_utf16_no_trailing_section(p, 40));
                } else {
                    w.write_string(p);
                }
            }
        }
        TeamMode::Remove => w.write_i8(1),
        TeamMode::UpdateInfo {
            display_name,
            prefix,
            suffix,
            friendly_fire,
            name_tag_visibility,
            color,
        } => {
            w.write_i8(2);
            write_team_params(
                w,
                team_name,
                display_name,
                prefix,
                suffix,
                *friendly_fire,
                name_tag_visibility,
                *color,
                ver,
            );
        }
        TeamMode::AddPlayers(players) => {
            w.write_i8(3);
            w.write_varint(players.len() as i32);
            for p in players {
                if ver.protocol <= 340 {
                    w.write_string(crate::varint::clamp_utf16_no_trailing_section(p, 40));
                } else {
                    w.write_string(p);
                }
            }
        }
        TeamMode::RemovePlayers(players) => {
            w.write_i8(4);
            w.write_varint(players.len() as i32);
            for p in players {
                if ver.protocol <= 340 {
                    w.write_string(crate::varint::clamp_utf16_no_trailing_section(p, 40));
                } else {
                    w.write_string(p);
                }
            }
        }
    }
}

/// Quantizes a `1.11+` (`>= 315`) `PlayerBlockPlacement` float cursor X/Z coordinate into `1.8.9`'s
/// `0..=16` scale (`1.0 -> 16`), encoding non-finite or out-of-range (`< -0.01` or `> 1.01`) values
/// as `255` so downstream `BadPackets` validation rejects malformed floats instead of silently
/// clamping them.
#[inline]
fn encode_modern_cursor_xz(f: f32) -> u8 {
    if !f.is_finite() || !(-0.01..=1.01).contains(&f) {
        255
    } else {
        (f.clamp(0.0, 1.0) * 16.0).round() as u8
    }
}

/// Quantizes a `1.11+` (`>= 315`) `PlayerBlockPlacement` float cursor Y coordinate into `1.8.9`'s
/// `1/16`-block scale (`0..=24`), preserving valid `1.11+` open Shulker Box clicks (`cy` up to
/// `1.50` -> `24`) while encoding non-finite or out-of-range (`< -0.01` or `> 1.51`) values as
/// `255` so downstream `BadPackets` validation rejects malformed floats.
#[inline]
fn encode_modern_cursor_y(f: f32) -> u8 {
    if !f.is_finite() || !(-0.01..=1.51).contains(&f) {
        255
    } else {
        (f.clamp(0.0, 1.5) * 16.0).round() as u8
    }
}

#[allow(clippy::too_many_arguments)]
fn write_team_params(
    w: &mut PacketWriter,
    team_name: &str,
    display_name: &str,
    prefix: &str,
    suffix: &str,
    friendly_fire: i8,
    name_tag_visibility: &str,
    color: i8,
    ver: ProtocolVersion,
) {
    // NPC scoreboard team (`_a05777mc_npcs`) sets `collisionRule = never` on 1.9+ (`>= 107`) so
    // Lobby and BedWars Shop/Upgrade NPCs never push modern clients into movement false flags.
    let no_collision = team_name == "_a05777mc_npcs";
    let collision_varint = if no_collision { 1 } else { 0 }; // 0 = Always, 1 = Never
    let collision_str = if no_collision { "never" } else { "always" };
    if ver.protocol >= 776 {
        // 26.2+ (>= 776): display_name, prefix, suffix, name_tag_visibility(VarInt),
        // collision_rule(VarInt), color(BOOL_OPTIONAL_VAR_INT: 0..=15 only), friendly_flags(i8).
        write_text_component(w, &ChatComponent::from_legacy_str(display_name), ver);
        write_text_component(w, &ChatComponent::from_legacy_str(prefix), ver);
        write_text_component(w, &ChatComponent::from_legacy_str(suffix), ver);
        let vis = match name_tag_visibility {
            "always" => 0,
            "never" => 1,
            "hideForOtherTeams" => 2,
            "hideForOwnTeam" => 3,
            _ => 0,
        };
        w.write_varint(vis);
        w.write_varint(collision_varint);
        if (0..=15).contains(&color) {
            w.write_bool(true);
            w.write_varint(color as i32);
        } else {
            w.write_bool(false);
        }
        w.write_i8(friendly_fire);
    } else if ver.protocol >= 393 {
        write_text_component(w, &ChatComponent::from_legacy_str(display_name), ver);
        w.write_i8(friendly_fire);
        if ver.protocol >= 770 {
            let vis = match name_tag_visibility {
                "always" => 0,
                "never" => 1,
                "hideForOtherTeams" => 2,
                "hideForOwnTeam" => 3,
                _ => 0,
            };
            w.write_varint(vis);
            w.write_varint(collision_varint);
        } else {
            w.write_string(name_tag_visibility);
            w.write_string(collision_str);
        }
        w.write_varint(if (0..=21).contains(&color) {
            color as i32
        } else {
            21
        });
        write_text_component(w, &ChatComponent::from_legacy_str(prefix), ver);
        write_text_component(w, &ChatComponent::from_legacy_str(suffix), ver);
    } else {
        w.write_string(crate::varint::clamp_utf16_no_trailing_section(
            display_name,
            32,
        ));
        w.write_string(crate::varint::clamp_utf16_no_trailing_section(prefix, 16));
        w.write_string(crate::varint::clamp_utf16_no_trailing_section(suffix, 16));
        w.write_i8(friendly_fire);
        w.write_string(crate::varint::clamp_utf16_no_trailing_section(
            name_tag_visibility,
            32,
        ));
        w.write_string(collision_str);
        w.write_i8(color);
    }
}

fn encode_entity_metadata_packet(
    entity_id: EntityId,
    meta: &EntityMetadata,
    ver: ProtocolVersion,
    kind: SpawnedEntityKind,
    active_hand_entities: &mut HashSet<i32>,
) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.write_varint(entity_id.0);
    encode_entity_metadata_entries(&mut w, entity_id.0, meta, ver, kind, active_hand_entities);
    w.into_inner()
}

fn encode_entity_metadata_entries(
    w: &mut PacketWriter,
    entity_id: i32,
    meta: &EntityMetadata,
    ver: ProtocolVersion,
    kind: SpawnedEntityKind,
    active_hand_entities: &mut HashSet<i32>,
) {
    if ver.protocol < 107 {
        meta.encode(w);
        return;
    }

    for (&index, val) in meta.entries() {
        match index {
            0 => {
                // Entity flags: strip legacy bit 0x10 (eating/blocking -> swimming in 1.13+),
                // emit Entity Pose at index 6 on 1.14+ (>= 477),
                // and map bit 0x10 -> LivingEntity active-hand flags when kind.is_living().
                if let MetadataValue::Byte(v) = val {
                    let raw = *v as u8;
                    let clean = raw & !0x10;
                    w.write_u8(0);
                    w.write_varint(0);
                    w.write_i8(clean as i8);
                    if ver.protocol >= 477 && kind == SpawnedEntityKind::Player {
                        w.write_u8(6);
                        w.write_varint(modern_pose_type_id(ver));
                        w.write_varint(if (clean & 0x02) != 0 { 5 } else { 0 });
                    }
                    if kind.is_living() {
                        if (raw & 0x10) != 0 {
                            active_hand_entities.insert(entity_id);
                            w.write_u8(living_health_index(ver) - 1);
                            w.write_varint(0); // Byte
                            w.write_i8(0x01); // hand active (main hand)
                        } else if active_hand_entities.remove(&entity_id) {
                            w.write_u8(living_health_index(ver) - 1);
                            w.write_varint(0); // Byte
                            w.write_i8(0x00); // hand inactive
                        }
                    }
                }
            }
            1 => {
                // Air supply: Short in 1.8.9 -> VarInt in 1.9+
                w.write_u8(1);
                w.write_varint(1);
                match val {
                    MetadataValue::Short(v) => w.write_varint(*v as i32),
                    MetadataValue::Int(v) => w.write_varint(*v),
                    MetadataValue::Byte(v) => w.write_varint(*v as i32),
                    _ => w.write_varint(300),
                }
            }
            2 => {
                // CustomName: Optional<ChatComponent> in 1.13+ (>= 393), String in 1.9-1.12.2
                if let MetadataValue::String(s) = val {
                    w.write_u8(2);
                    if ver.protocol >= 393 {
                        let opt_chat_type = if ver.protocol >= 761 { 6 } else { 5 };
                        w.write_varint(opt_chat_type);
                        w.write_bool(!s.is_empty());
                        if !s.is_empty() {
                            write_text_component(w, &ChatComponent::from_legacy_str(s), ver);
                        }
                    } else {
                        w.write_varint(modern_string_type_id(ver));
                        w.write_string(s);
                    }
                }
            }
            3 => {
                // CustomNameVisible: Byte in 1.8.9 -> Boolean in 1.9+
                if let MetadataValue::Byte(b) = val {
                    w.write_u8(3);
                    w.write_varint(modern_bool_type_id(ver));
                    w.write_bool(*b != 0);
                }
            }
            4 => {
                // Silent: Byte in 1.8.9 -> Boolean in 1.9+
                if let MetadataValue::Byte(b) = val {
                    w.write_u8(4);
                    w.write_varint(modern_bool_type_id(ver));
                    w.write_bool(*b != 0);
                }
            }
            6 => {
                // LivingEntity health (Float)
                if kind.is_living() {
                    if let MetadataValue::Float(v) = val {
                        w.write_u8(living_health_index(ver));
                        w.write_varint(modern_float_type_id(ver));
                        w.write_f32(*v);
                    }
                }
            }
            7 => {
                // LivingEntity potion effect color (Int -> VarInt in <= 1.20.4; became Particles in 1.20.5+ -> skip)
                if ver.protocol < 766 && kind.is_living() {
                    if let MetadataValue::Int(color) = val {
                        w.write_u8(living_health_index(ver) + 1);
                        w.write_varint(1);
                        w.write_varint(*color);
                    }
                }
            }
            8 => {
                // LivingEntity potion ambient (Byte -> Boolean at health_idx + 2)
                if kind.is_living() {
                    if let MetadataValue::Byte(b) = val {
                        w.write_u8(living_health_index(ver) + 2);
                        w.write_varint(modern_bool_type_id(ver));
                        w.write_bool(*b != 0);
                    }
                }
            }
            9 => {
                // LivingEntity arrow count (Byte -> VarInt at health_idx + 3)
                if kind.is_living() {
                    let count = match val {
                        MetadataValue::Byte(b) => Some(*b as i32),
                        MetadataValue::Short(s) => Some(*s as i32),
                        MetadataValue::Int(i) => Some(*i),
                        _ => None,
                    };
                    if let Some(c) = count {
                        w.write_u8(living_health_index(ver) + 3);
                        w.write_varint(1);
                        w.write_varint(c);
                    }
                }
            }
            10 => {
                if kind == SpawnedEntityKind::ArmorStand {
                    if let MetadataValue::Byte(v) = val {
                        let raw = *v as u8;
                        if ver.protocol >= 210 {
                            // 1.10+ moved ArmorStand NO_GRAVITY (0x02) to Entity index 5 (Boolean).
                            // Always emit Entity[5] so clearing NO_GRAVITY also propagates cleanly.
                            w.write_u8(5);
                            w.write_varint(modern_bool_type_id(ver));
                            w.write_bool((raw & 0x02) != 0);
                            w.write_u8(armor_stand_flags_index(ver));
                            w.write_varint(0);
                            w.write_i8((raw & !0x02) as i8);
                        } else {
                            w.write_u8(armor_stand_flags_index(ver));
                            w.write_varint(0);
                            w.write_i8(*v);
                        }
                    }
                } else if kind == SpawnedEntityKind::Item || matches!(val, MetadataValue::Slot(_)) {
                    if let MetadataValue::Slot(slot) = val {
                        w.write_u8(item_entity_slot_index(ver));
                        w.write_varint(modern_slot_type_id(ver));
                        encode_slot(w, slot, ver);
                    }
                } else if kind == SpawnedEntityKind::Player {
                    if let MetadataValue::Byte(v) = val {
                        w.write_u8(player_skin_parts_index(ver));
                        w.write_varint(0);
                        w.write_i8(*v);
                    }
                }
            }
            11..=16 => {
                // ArmorStand pose rotations (Head, Body, LeftArm, RightArm, LeftLeg, RightLeg)
                if kind == SpawnedEntityKind::ArmorStand {
                    if let MetadataValue::Rotation(rx, ry, rz) = val {
                        w.write_u8(armor_stand_flags_index(ver) + (index - 10));
                        w.write_varint(modern_rotation_type_id(ver));
                        w.write_f32(*rx);
                        w.write_f32(*ry);
                        w.write_f32(*rz);
                    }
                } else if index == 12 && kind == SpawnedEntityKind::Zombie {
                    // Zombie baby flag: Byte(1) in 1.8.9 -> Boolean in 1.9+
                    if let MetadataValue::Byte(b) = val {
                        w.write_u8(armor_stand_flags_index(ver) + 1);
                        w.write_varint(modern_bool_type_id(ver));
                        w.write_bool(*b != 0);
                    }
                } else if index == 12 && kind.is_ageable() {
                    // AgeableMob baby flag: Byte(< 0) in 1.8.9 -> Boolean in 1.9+
                    let is_baby = match val {
                        MetadataValue::Byte(b) => Some(*b < 0),
                        MetadataValue::Int(i) => Some(*i < 0),
                        _ => None,
                    };
                    if let Some(baby) = is_baby {
                        w.write_u8(armor_stand_flags_index(ver) + 1);
                        w.write_varint(modern_bool_type_id(ver));
                        w.write_bool(baby);
                    }
                } else if index == 15 && kind.is_mob() {
                    // Mob NoAI flag: 1.8.9 index 15 Byte -> 1.9+ Mob flags bit 0x01
                    if let MetadataValue::Byte(b) = val {
                        w.write_u8(armor_stand_flags_index(ver));
                        w.write_varint(0);
                        w.write_i8(if *b != 0 { 0x01 } else { 0x00 });
                    }
                } else if index == 16 && kind == SpawnedEntityKind::Arrow {
                    // Arrow critical flag (1.8.9 index 16 Byte -> 1.9+ AbstractArrow flags Byte at Entity + 0)
                    if let MetadataValue::Byte(v) = val {
                        w.write_u8(item_entity_slot_index(ver));
                        w.write_varint(0);
                        w.write_i8(*v);
                    }
                } else if index == 16 && kind == SpawnedEntityKind::Villager {
                    // Villager profession: VarInt at Mob + 2 on 1.9–1.13.2; VillagerData at Mob + 3 on 1.14+
                    let prof = match val {
                        MetadataValue::Int(i) => Some(*i),
                        MetadataValue::Byte(b) => Some(*b as i32),
                        MetadataValue::Short(s) => Some(*s as i32),
                        _ => None,
                    };
                    if let Some(p) = prof {
                        if ver.protocol >= 477 {
                            let modern_prof = match p {
                                0 => 5,  // farmer
                                1 => 9,  // librarian
                                2 => 4,  // cleric
                                3 => 1,  // armorer (blacksmith)
                                4 => 2,  // butcher
                                5 => 11, // nitwit
                                _ => 0,  // none
                            };
                            // 26.4+ (`>= 778`): AgeableMob added AGE_LOCKED at 17, shifting VillagerData 18 -> 19.
                            let villager_data_idx = if ver.protocol >= 778 {
                                armor_stand_flags_index(ver) + 4
                            } else {
                                armor_stand_flags_index(ver) + 3
                            };
                            w.write_u8(villager_data_idx);
                            w.write_varint(modern_pose_type_id(ver) - 2); // VILLAGER_DATA serializer
                            w.write_varint(2); // plains
                            w.write_varint(modern_prof);
                            w.write_varint(1); // level 1 (novice)
                        } else {
                            w.write_u8(armor_stand_flags_index(ver) + 2);
                            w.write_varint(1); // VarInt
                            w.write_varint(p.clamp(0, 5));
                        }
                    }
                } else if index == 16 && kind == SpawnedEntityKind::PrimedTnt {
                    // PrimedTnt fuse: Byte/Int -> VarInt at Entity + 0 (5/6/7/8)
                    let fuse = match val {
                        MetadataValue::Byte(b) => Some(*b as i32),
                        MetadataValue::Short(s) => Some(*s as i32),
                        MetadataValue::Int(i) => Some(*i),
                        _ => None,
                    };
                    if let Some(f) = fuse {
                        w.write_u8(item_entity_slot_index(ver));
                        w.write_varint(1);
                        w.write_varint(f);
                    }
                } else if index == 16 && kind == SpawnedEntityKind::Sheep {
                    // Sheep wool color + sheared bitfield: Byte at Mob + 2 (Mob + 3 in 26.4+ due to AgeableMob.AGE_LOCKED)
                    if let MetadataValue::Byte(v) = val {
                        let wool_idx = if ver.protocol >= 778 {
                            armor_stand_flags_index(ver) + 3
                        } else {
                            armor_stand_flags_index(ver) + 2
                        };
                        w.write_u8(wool_idx);
                        w.write_varint(0);
                        w.write_i8(*v);
                    }
                } else if index == 16 && kind == SpawnedEntityKind::Slime {
                    // Slime / MagmaCube size: Byte -> VarInt at Mob + 1
                    let size = match val {
                        MetadataValue::Byte(b) => Some(*b as i32),
                        MetadataValue::Short(s) => Some(*s as i32),
                        MetadataValue::Int(i) => Some(*i),
                        _ => None,
                    };
                    if let Some(sz) = size {
                        w.write_u8(armor_stand_flags_index(ver) + 1);
                        w.write_varint(1);
                        w.write_varint(sz);
                    }
                } else if index == 16 && kind == SpawnedEntityKind::Creeper {
                    // Creeper swell state (-1 idle / 1 fusing): Byte -> VarInt at Mob + 1
                    let state = match val {
                        MetadataValue::Byte(b) => Some(*b as i32),
                        MetadataValue::Short(s) => Some(*s as i32),
                        MetadataValue::Int(i) => Some(*i),
                        _ => None,
                    };
                    if let Some(st) = state {
                        w.write_u8(armor_stand_flags_index(ver) + 1);
                        w.write_varint(1);
                        w.write_varint(st);
                    }
                }
            }
            17 => {
                // Player absorption hearts (Float) or Creeper charged (Byte -> Boolean at Mob + 2)
                if kind == SpawnedEntityKind::Player {
                    if let MetadataValue::Float(v) = val {
                        w.write_u8(player_absorption_index(ver));
                        w.write_varint(modern_float_type_id(ver));
                        w.write_f32(*v);
                    }
                } else if kind == SpawnedEntityKind::Creeper {
                    if let MetadataValue::Byte(b) = val {
                        w.write_u8(armor_stand_flags_index(ver) + 2);
                        w.write_varint(modern_bool_type_id(ver));
                        w.write_bool(*b != 0);
                    }
                }
            }
            18 => {
                // Player score (Int -> VarInt)
                if kind == SpawnedEntityKind::Player {
                    if let MetadataValue::Int(v) = val {
                        w.write_u8(player_score_index(ver));
                        w.write_varint(1);
                        w.write_varint(*v);
                    }
                }
            }
            // Safely skip unknown/untranslated 1.8.9 entity-specific indices (5, >= 19, etc.)
            // rather than emitting raw colliding indices that crash modern clients.
            _ => {}
        }
    }

    w.write_u8(0xFF);
}

const fn living_health_index(ver: ProtocolVersion) -> u8 {
    if ver.protocol >= 755 {
        9
    } else if ver.protocol >= 477 {
        8
    } else if ver.protocol >= 210 {
        7
    } else {
        6
    }
}

const fn armor_stand_flags_index(ver: ProtocolVersion) -> u8 {
    if ver.protocol >= 755 {
        15
    } else if ver.protocol >= 573 {
        14
    } else if ver.protocol >= 477 {
        13
    } else if ver.protocol >= 210 {
        11
    } else {
        10
    }
}

const fn item_entity_slot_index(ver: ProtocolVersion) -> u8 {
    if ver.protocol >= 755 {
        8
    } else if ver.protocol >= 477 {
        7
    } else if ver.protocol >= 210 {
        6
    } else {
        5
    }
}

/// `ThrownItemProjectile` / `ThrownPotion` / `ThrownSplashPotion` `DATA_ITEM_STACK` metadata index.
///
/// Shares the exact `Entity` base-field offset with `ItemEntity` across all `1.9–26.4.1+` eras:
/// `5` (`1.9–1.9.4`), `6` (`1.10–1.13.2`, +`NoGravity`), `7` (`1.14–1.16.5`, +`Pose`),
/// `8` (`1.17–26.4.1+`, +`TicksFrozen`).
const fn thrown_item_slot_index(ver: ProtocolVersion) -> u8 {
    item_entity_slot_index(ver)
}

/// Maps a 1.8.9 splash potion damage value (`Effect` `2002` data) to `(rgb_color, is_instant)`.
const fn legacy_potion_damage_splash_color(damage: i32) -> (i32, bool) {
    match damage & 0x0F {
        1 => (0xCD5CAB, false),  // Regeneration
        2 => (0x7CAFC6, false),  // Swiftness / Speed
        3 => (0xE49A3A, false),  // Fire Resistance
        4 => (0x4E9331, false),  // Poison
        5 => (0xF82423, true),   // Instant Health (Healing)
        6 => (0x1F1FA1, false),  // Night Vision
        8 => (0x484D48, false),  // Weakness
        9 => (0x932423, false),  // Strength
        10 => (0x5A6C81, false), // Slowness
        11 => (0x22FF4C, false), // Leaping
        12 => (0x430A09, true),  // Instant Damage (Harming)
        13 => (0x2E5299, false), // Water Breathing
        14 => (0x7F8392, false), // Invisibility
        _ => (0x385DC6, false),  // Water / default
    }
}

const fn player_skin_parts_index(ver: ProtocolVersion) -> u8 {
    if ver.protocol >= 773 {
        // 1.21.9+ Avatar refactor moved skin_parts from 17 -> 16!
        16
    } else if ver.protocol >= 755 {
        17
    } else if ver.protocol >= 573 {
        16
    } else if ver.protocol >= 477 {
        15
    } else if ver.protocol >= 210 {
        13
    } else {
        12
    }
}

const fn player_absorption_index(ver: ProtocolVersion) -> u8 {
    if ver.protocol >= 773 {
        17
    } else if ver.protocol >= 755 {
        15
    } else if ver.protocol >= 573 {
        14
    } else if ver.protocol >= 477 {
        13
    } else if ver.protocol >= 210 {
        11
    } else {
        10
    }
}

const fn player_score_index(ver: ProtocolVersion) -> u8 {
    if ver.protocol >= 773 {
        18
    } else if ver.protocol >= 755 {
        16
    } else if ver.protocol >= 573 {
        15
    } else if ver.protocol >= 477 {
        14
    } else if ver.protocol >= 210 {
        12
    } else {
        11
    }
}

const fn modern_pose_type_id(ver: ProtocolVersion) -> i32 {
    match ver.protocol {
        773.. => 20,     // 1.21.9+: CompoundTag (16) removed
        766..=772 => 21, // 1.20.5 - 1.21.8: Particles (18) added
        762..=765 => 20, // 1.19.4 - 1.20.4: BlockState (14) added
        761 => 19,       // 1.19.3: VarLong (2) added
        _ => 18,         // 1.14 - 1.19.2: Pose = 18
    }
}

const fn modern_float_type_id(ver: ProtocolVersion) -> i32 {
    if ver.protocol >= 761 { 3 } else { 2 }
}
const fn modern_string_type_id(ver: ProtocolVersion) -> i32 {
    if ver.protocol >= 761 { 4 } else { 3 }
}
const fn modern_slot_type_id(ver: ProtocolVersion) -> i32 {
    if ver.protocol >= 761 { 7 } else if ver.protocol >= 393 { 6 } else { 5 }
}
const fn modern_bool_type_id(ver: ProtocolVersion) -> i32 {
    if ver.protocol >= 761 { 8 } else if ver.protocol >= 393 { 7 } else { 6 }
}
const fn modern_rotation_type_id(ver: ProtocolVersion) -> i32 {
    if ver.protocol >= 761 { 9 } else if ver.protocol >= 393 { 8 } else { 7 }
}

const fn dimension_world_name(dim: Dimension) -> &'static str {
    match dim {
        Dimension::Nether => "minecraft:the_nether",
        Dimension::Overworld => "minecraft:overworld",
        Dimension::End => "minecraft:the_end",
    }
}

const fn dimension_registry_index(dim: Dimension) -> i32 {
    match dim {
        Dimension::Overworld => 0,
        Dimension::Nether => 1,
        Dimension::End => 2,
    }
}

fn map_attribute_key_to_string(key: &str, ver: ProtocolVersion) -> std::borrow::Cow<'_, str> {
    let bare = key.strip_prefix("minecraft:").unwrap_or(key);
    if ver.protocol < 735 {
        // 1.9 - 1.15.2: camelCase attribute keys
        let mapped = match bare {
            "generic.maxHealth" | "generic.max_health" | "max_health" => "generic.maxHealth",
            "generic.movementSpeed" | "generic.movement_speed" | "movement_speed" => {
                "generic.movementSpeed"
            }
            "generic.attackDamage" | "generic.attack_damage" | "attack_damage" => {
                "generic.attackDamage"
            }
            "generic.attackSpeed" | "generic.attack_speed" | "attack_speed" => {
                "generic.attackSpeed"
            }
            "generic.knockbackResistance"
            | "generic.knockback_resistance"
            | "knockback_resistance" => "generic.knockbackResistance",
            "generic.followRange" | "generic.follow_range" | "follow_range" => {
                "generic.followRange"
            }
            "generic.armor" | "armor" => "generic.armor",
            "generic.armorToughness" | "generic.armor_toughness" | "armor_toughness" => {
                "generic.armorToughness"
            }
            "generic.luck" | "luck" => "generic.luck",
            "horse.jumpStrength" | "horse.jump_strength" | "jump_strength" => "horse.jumpStrength",
            "zombie.spawnReinforcements"
            | "zombie.spawn_reinforcements"
            | "spawn_reinforcements" => "zombie.spawnReinforcements",
            _ => return std::borrow::Cow::Borrowed(key),
        };
        return std::borrow::Cow::Borrowed(mapped);
    }

    // 1.16 - 1.20.4 (735..=765): valid lowercase minecraft:* ResourceLocation
    let mapped = match bare {
        "generic.maxHealth" | "generic.max_health" | "max_health" => "minecraft:generic.max_health",
        "generic.movementSpeed" | "generic.movement_speed" | "movement_speed" => {
            "minecraft:generic.movement_speed"
        }
        "generic.attackDamage" | "generic.attack_damage" | "attack_damage" => {
            "minecraft:generic.attack_damage"
        }
        "generic.attackSpeed" | "generic.attack_speed" | "attack_speed" => {
            "minecraft:generic.attack_speed"
        }
        "generic.knockbackResistance"
        | "generic.knockback_resistance"
        | "knockback_resistance" => "minecraft:generic.knockback_resistance",
        "generic.followRange" | "generic.follow_range" | "follow_range" => {
            "minecraft:generic.follow_range"
        }
        "generic.armor" | "armor" => "minecraft:generic.armor",
        "generic.armorToughness" | "generic.armor_toughness" | "armor_toughness" => {
            "minecraft:generic.armor_toughness"
        }
        "generic.luck" | "luck" => "minecraft:generic.luck",
        "horse.jumpStrength" | "horse.jump_strength" | "jump_strength" => {
            "minecraft:horse.jump_strength"
        }
        "zombie.spawnReinforcements"
        | "zombie.spawn_reinforcements"
        | "spawn_reinforcements" => "minecraft:zombie.spawn_reinforcements",
        _ => return std::borrow::Cow::Owned(sanitize_resource_location(key)),
    };
    std::borrow::Cow::Borrowed(mapped)
}

fn map_attribute_key_to_id(key: &str, ver: ProtocolVersion) -> Option<i32> {
    let bare = key.strip_prefix("minecraft:").unwrap_or(key);
    let canonical_short = match bare {
        "generic.maxHealth" | "generic.max_health" | "max_health" => "max_health",
        "generic.movementSpeed" | "generic.movement_speed" | "movement_speed" => "movement_speed",
        "generic.attackDamage" | "generic.attack_damage" | "attack_damage" => "attack_damage",
        "generic.attackSpeed" | "generic.attack_speed" | "attack_speed" => "attack_speed",
        "generic.knockbackResistance"
        | "generic.knockback_resistance"
        | "knockback_resistance" => "knockback_resistance",
        "generic.followRange" | "generic.follow_range" | "follow_range" => "follow_range",
        "generic.armor" | "armor" => "armor",
        "generic.armorToughness" | "generic.armor_toughness" | "armor_toughness" => {
            "armor_toughness"
        }
        "generic.luck" | "luck" => "luck",
        "horse.jumpStrength" | "horse.jump_strength" | "jump_strength" => "jump_strength",
        "zombie.spawnReinforcements"
        | "zombie.spawn_reinforcements"
        | "spawn_reinforcements" => "spawn_reinforcements",
        other => other,
    };
    generated::attribute_name_to_id(ver.protocol, canonical_short)
}

/// Ensures [`modern_block_name`] is linked cleanly for callers inspecting flattened block names.
pub const fn canonical_modern_block_name(state: a05777mc_types::BlockState) -> &'static str {
    modern_block_name(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multiversion::items::decode_slot;
    use crate::multiversion::nbt_text::read_text_component;
    use a05777mc_types::{offline_uuid, BlockState, Difficulty, Dimension, GameMode, ItemStack};

    const REPRESENTATIVE_VERSIONS: &[ProtocolVersion] = &[
        ProtocolVersion::V1_8_9,
        ProtocolVersion::V1_9_4,
        ProtocolVersion::V1_12_2,
        ProtocolVersion::V1_13_2,
        ProtocolVersion::V1_14_4,
        ProtocolVersion::V1_16_4,
        ProtocolVersion::V1_17_1,
        ProtocolVersion::V1_18_2,
        ProtocolVersion::V1_19_2,
        ProtocolVersion::V1_19_4,
        ProtocolVersion::V1_20,
        ProtocolVersion::V1_20_4,
        ProtocolVersion::V1_20_6,
        ProtocolVersion::V1_21_1,
        ProtocolVersion::V1_21_4,
        ProtocolVersion::V1_21_11,
        ProtocolVersion::V26_1,
        ProtocolVersion::V26_4,
        ProtocolVersion::V26_4_1,
    ];

    #[test]
    fn version_registry_and_future_protocol_support() {
        for &ver in REPRESENTATIVE_VERSIONS {
            assert_eq!(ProtocolVersion::from_protocol(ver.protocol), Some(ver));
        }
        assert_eq!(ProtocolVersion::from_protocol(5), None);
        let future = ProtocolVersion::from_protocol(900).unwrap();
        assert!(future.is_future_protocol());
        assert!(future.uses_configuration_state());
        assert!(future.uses_data_components());
        assert!(future.uses_nbt_text_component());
    }

    #[test]
    fn login_success_wire_layout_across_eras() {
        let uuid = offline_uuid("Notch");
        let props = vec![ProfileProperty {
            name: "textures".to_string(),
            value: "abc".to_string(),
            signature: Some("sig".to_string()),
        }];

        // 47: 36-char string UUID
        let (_, p47) = VersionTranslator::new(ProtocolVersion::V1_8_9)
            .encode_login_success(uuid, "Notch", &props);
        let mut r47 = PacketReader::new(&p47);
        assert_eq!(r47.read_string().unwrap(), format_uuid_hyphenated(&uuid));
        assert_eq!(r47.read_string().unwrap(), "Notch");
        assert!(r47.is_empty());

        // 754 (1.16.5): 16-byte UUID + username
        let (_, p754) = VersionTranslator::new(ProtocolVersion::V1_16_4)
            .encode_login_success(uuid, "Notch", &props);
        let mut r754 = PacketReader::new(&p754);
        assert_eq!(r754.read_uuid().unwrap(), uuid);
        assert_eq!(r754.read_string().unwrap(), "Notch");
        assert!(r754.is_empty());

        // 760, 765: UUID + username + properties
        for ver in [ProtocolVersion::V1_19_2, ProtocolVersion::V1_20_4] {
            let (_, p) = VersionTranslator::new(ver).encode_login_success(uuid, "Notch", &props);
            let mut r = PacketReader::new(&p);
            assert_eq!(r.read_uuid().unwrap(), uuid);
            assert_eq!(r.read_string().unwrap(), "Notch");
            assert_eq!(r.read_varint().unwrap(), 1);
            assert_eq!(r.read_string().unwrap(), "textures");
            assert_eq!(r.read_string().unwrap(), "abc");
            assert!(r.read_bool().unwrap());
            assert_eq!(r.read_string().unwrap(), "sig");
            assert!(r.is_empty());
        }

        // 766 (1.20.6): adds strict_error_handling bool
        let (_, p766) = VersionTranslator::new(ProtocolVersion::V1_20_6)
            .encode_login_success(uuid, "Notch", &props);
        let mut r766 = PacketReader::new(&p766);
        assert_eq!(r766.read_uuid().unwrap(), uuid);
        assert_eq!(r766.read_string().unwrap(), "Notch");
        assert_eq!(r766.read_varint().unwrap(), 1);
        r766.read_string().unwrap();
        r766.read_string().unwrap();
        assert!(r766.read_bool().unwrap());
        r766.read_string().unwrap();
        assert!(!r766.read_bool().unwrap());
        assert!(r766.is_empty());

        // 768, 774, 775: strict_error_handling removed (no session_id yet)
        for ver in [
            ProtocolVersion::V1_21_3,
            ProtocolVersion::V1_21_11,
            ProtocolVersion::V26_1,
        ] {
            let (_, p) = VersionTranslator::new(ver).encode_login_success(uuid, "Notch", &props);
            let mut r = PacketReader::new(&p);
            assert_eq!(r.read_uuid().unwrap(), uuid);
            assert_eq!(r.read_string().unwrap(), "Notch");
            assert_eq!(r.read_varint().unwrap(), 1);
            r.read_string().unwrap();
            r.read_string().unwrap();
            assert!(r.read_bool().unwrap());
            r.read_string().unwrap();
            assert!(r.is_empty(), "trailing bytes for {ver}");
        }

        // 776, 777 (26.2–26.3): appends 16-byte session_id UUID (no trailing options byte).
        for ver in [ProtocolVersion::V26_2, ProtocolVersion::V26_3] {
            let (_, p) = VersionTranslator::new(ver).encode_login_success(uuid, "Notch", &props);
            let mut r = PacketReader::new(&p);
            assert_eq!(r.read_uuid().unwrap(), uuid);
            assert_eq!(r.read_string().unwrap(), "Notch");
            assert_eq!(r.read_varint().unwrap(), 1);
            r.read_string().unwrap();
            r.read_string().unwrap();
            assert!(r.read_bool().unwrap());
            r.read_string().unwrap();
            assert_eq!(r.read_uuid().unwrap(), uuid); // session_id
            assert!(r.is_empty(), "trailing bytes for {ver}");
        }

        // 778+ (26.4 / 26.4.1+): appends 16-byte session_id UUID + 1-byte connection options bitmask
        // (`0x00` uncompressed, `0x02` when deferred compression was negotiated).
        for ver in [ProtocolVersion::V26_4, ProtocolVersion::V26_4_1] {
            for (comp, expected_opts) in [(false, 0x00u8), (true, 0x02u8)] {
                let mut tr = VersionTranslator::new(ver);
                tr.set_compression_enabled(comp);
                let (_, p) = tr.encode_login_success(uuid, "Notch", &props);
                let mut r = PacketReader::new(&p);
                assert_eq!(r.read_uuid().unwrap(), uuid);
                assert_eq!(r.read_string().unwrap(), "Notch");
                assert_eq!(r.read_varint().unwrap(), 1);
                r.read_string().unwrap();
                r.read_string().unwrap();
                assert!(r.read_bool().unwrap());
                r.read_string().unwrap();
                assert_eq!(r.read_uuid().unwrap(), uuid); // session_id
                assert_eq!(r.read_u8().unwrap(), expected_opts); // options
                assert!(r.is_empty(), "trailing bytes for {ver} (comp={comp})");
            }
        }
    }

    #[test]
    fn block_pos_packing_1_8_vs_1_14() {
        let pos = BlockPos::new(-12345, -42, 67890);
        for ver in [ProtocolVersion::V1_8_9, ProtocolVersion::V1_13_2] {
            let mut w = PacketWriter::new();
            write_versioned_position(&mut w, pos, ver);
            let mut r = PacketReader::new(w.as_slice());
            assert_eq!(read_versioned_position(&mut r, ver).unwrap(), pos);
        }
        for ver in [
            ProtocolVersion::V1_14_4,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V26_4,
        ] {
            let mut w = PacketWriter::new();
            write_versioned_position(&mut w, pos, ver);
            let mut r = PacketReader::new(w.as_slice());
            assert_eq!(read_versioned_position(&mut r, ver).unwrap(), pos);
        }
    }

    #[test]
    fn bidirectional_play_translation_all_representative_versions() {
        let uuid = offline_uuid("Notch");
        let chunk_payload = {
            let mut d = vec![0u8; 8192 + 2048 + 2048 + 256];
            d[0..2].copy_from_slice(&BlockState::new(1, 0).0.to_le_bytes());
            d
        };

        for &ver in REPRESENTATIVE_VERSIONS {
            let mut tr = VersionTranslator::new(ver);
            let cb_ids = ver.clientbound_ids();
            let sb_ids = ver.serverbound_ids();

            // 1. JoinGame (+ EntityProperties for 1.8 attack speed on 1.9+)
            let jg = tr
                .encode_play_clientbound(&PlayClientbound::JoinGame {
                    entity_id: EntityId(1),
                    gamemode: GameMode::Survival,
                    hardcore: false,
                    dimension: Dimension::Overworld,
                    difficulty: Difficulty::Normal,
                    max_players: 20,
                    level_type: "default".to_string(),
                    reduced_debug_info: false,
                })
                .unwrap();
            assert_eq!(jg[0].0, cb_ids.join_game);
            if ver.requires_legacy_attack_speed_attr() {
                assert_eq!(jg.len(), 2);
                assert_eq!(jg[1].0, cb_ids.entity_properties);
            } else {
                assert_eq!(jg.len(), 1);
            }

            // 2. KeepAlive bidirectional
            let ka_out = tr
                .encode_play_clientbound(&PlayClientbound::KeepAlive { keep_alive_id: 777 })
                .unwrap();
            assert_eq!(ka_out[0].0, cb_ids.keep_alive);
            let ka_in = tr
                .decode_play_serverbound(sb_ids.keep_alive, &ka_out[0].1)
                .unwrap()
                .unwrap();
            assert_eq!(ka_in, PlayServerbound::KeepAlive { keep_alive_id: 777 });

            // 3. ChunkData + ChunkUnload + BlockChange
            let ch_out = tr
                .encode_play_clientbound(&PlayClientbound::ChunkData {
                    chunk_x: 0,
                    chunk_z: 0,
                    ground_up_continuous: true,
                    primary_bit_mask: 0x0001,
                    data: chunk_payload.clone(),
                })
                .unwrap();
            if (477..=756).contains(&ver.protocol) {
                // 1.14 - 1.17.1: UpdateLight precedes ChunkData
                assert_eq!(ch_out.len(), 2);
                assert_eq!(ch_out[0].0, cb_ids.update_light);
                assert_eq!(ch_out[1].0, cb_ids.chunk_data);
            } else {
                assert_eq!(ch_out[0].0, cb_ids.chunk_data);
            }

            let unload_out = tr
                .encode_play_clientbound(&PlayClientbound::ChunkData {
                    chunk_x: -3,
                    chunk_z: 7,
                    ground_up_continuous: true,
                    primary_bit_mask: 0,
                    data: Vec::new(),
                })
                .unwrap();
            if ver.is_native_1_8_9() {
                assert_eq!(unload_out[0].0, cb_ids.chunk_data);
            } else {
                assert_eq!(unload_out[0].0, cb_ids.unload_chunk);
                let mut ur = PacketReader::new(&unload_out[0].1);
                if ver.protocol >= 764 {
                    let packed = ur.read_i64().unwrap();
                    let ux = (packed & 0xFFFF_FFFF) as i32;
                    let uz = (packed >> 32) as i32;
                    assert_eq!((ux, uz), (-3, 7));
                } else {
                    assert_eq!(ur.read_i32().unwrap(), -3);
                    assert_eq!(ur.read_i32().unwrap(), 7);
                }
                assert!(ur.is_empty());
            }

            let bc_out = tr
                .encode_play_clientbound(&PlayClientbound::BlockChange {
                    location: BlockPos::new(1, 64, 2),
                    block_state: BlockState::new(35, 14),
                })
                .unwrap();
            assert_eq!(bc_out[0].0, cb_ids.block_change);

            // 4. Chat / SystemChat + 1.19+ ChatCommand -> "/cmd"
            let chat_out = tr
                .encode_play_clientbound(&PlayClientbound::ChatMessage {
                    message: ChatComponent::text("Welcome!"),
                    position: ChatPosition::Chat,
                })
                .unwrap();
            if ver.protocol >= 759 {
                assert_eq!(chat_out[0].0, cb_ids.system_chat);
                let mut r = PacketReader::new(&chat_out[0].1);
                let txt = read_text_component(&mut r, ver).unwrap();
                assert_eq!(txt.to_plain_text(), "Welcome!");
            } else {
                assert_eq!(chat_out[0].0, cb_ids.chat);
            }

            if sb_ids.chat_command != NO_PACKET_ID {
                let mut cw = PacketWriter::new();
                cw.write_string("hub lobby");
                let decoded_cmd = tr
                    .decode_play_serverbound(sb_ids.chat_command, cw.as_slice())
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    decoded_cmd,
                    PlayServerbound::ChatMessage {
                        message: "/hub lobby".to_string(),
                    }
                );
            }

            // 5. PlayerListItem / PlayerInfoUpdate + Remove
            let add = tr
                .encode_play_clientbound(&PlayClientbound::PlayerListItem(
                    PlayerListAction::AddPlayer(vec![crate::packets::PlayerListAddEntry {
                        profile: a05777mc_types::GameProfile::new(uuid, "Notch"),
                        gamemode: GameMode::Survival,
                        ping: 15,
                        display_name: None,
                    }]),
                ))
                .unwrap();
            assert_eq!(add[0].0, cb_ids.player_list_item);
            let rem = tr
                .encode_play_clientbound(&PlayClientbound::PlayerListItem(
                    PlayerListAction::RemovePlayer(vec![uuid]),
                ))
                .unwrap();
            if ver.uses_player_info_update() {
                assert_eq!(rem[0].0, cb_ids.player_info_remove);
            } else {
                assert_eq!(rem[0].0, cb_ids.player_list_item);
            }

            // 6. SpawnPlayer (+ SpawnEntity on 1.20.2+)
            let sp = tr
                .encode_play_clientbound(&PlayClientbound::SpawnPlayer {
                    entity_id: EntityId(2),
                    player_uuid: uuid,
                    x: 320,
                    y: 2048,
                    z: -320,
                    yaw: 0,
                    pitch: 0,
                    current_item: 0,
                    metadata: EntityMetadata::new().with_skin_parts(0x7F),
                })
                .unwrap();
            if ver.uses_modern_spawn_entity_for_players() {
                assert_eq!(sp[0].0, cb_ids.spawn_object);
            } else {
                assert_eq!(sp[0].0, cb_ids.spawn_player);
            }

            // 7. PlayerPositionAndLook + ConfirmTeleportation (1.9+)
            let pos = tr
                .encode_play_clientbound(&PlayClientbound::PlayerPositionAndLook {
                    x: 0.5,
                    y: 65.0,
                    z: 0.5,
                    yaw: 0.0,
                    pitch: 0.0,
                    flags: 0,
                })
                .unwrap();
            assert_eq!(pos[0].0, cb_ids.player_position_and_look);
            if sb_ids.confirm_teleportation != NO_PACKET_ID {
                assert_eq!(tr.pending_teleport_count(), 1);
                let mut tpw = PacketWriter::new();
                tpw.write_varint(1);
                if ver.protocol >= 777 {
                    tpw.write_f64(0.5);
                    tpw.write_f64(65.0);
                    tpw.write_f64(0.5);
                    tpw.write_f32(0.0);
                    tpw.write_f32(0.0);
                }
                assert_eq!(
                    tr.decode_play_serverbound(sb_ids.confirm_teleportation, tpw.as_slice())
                        .unwrap(),
                    None
                );
                assert_eq!(tr.pending_teleport_count(), 0);
            }

            // 8. Scoreboard + Teams + Split Titles + OpenWindow/SetSlot + PluginMessage
            let obj = tr
                .encode_play_clientbound(&PlayClientbound::ScoreboardObjective {
                    name: "bw".to_string(),
                    mode: ScoreboardObjectiveMode::Create,
                    value: Some("§eBED WARS".to_string()),
                    kind: Some("integer".to_string()),
                })
                .unwrap();
            assert_eq!(obj[0].0, cb_ids.scoreboard_objective);

            let title = tr
                .encode_play_clientbound(&PlayClientbound::Title(TitleAction::SetTitle(
                    ChatComponent::text("VICTORY!"),
                )))
                .unwrap();
            if ver.uses_split_titles() {
                assert_eq!(title[0].0, cb_ids.set_title_text);
            } else {
                assert_eq!(title[0].0, cb_ids.title);
            }

            let ow = tr
                .encode_play_clientbound(&PlayClientbound::OpenWindow {
                    window_id: 1,
                    window_type: "minecraft:chest".to_string(),
                    window_title: ChatComponent::text("Shop"),
                    slot_count: 54,
                    entity_id: None,
                })
                .unwrap();
            assert_eq!(ow[0].0, cb_ids.open_window);

            let ss = tr
                .encode_play_clientbound(&PlayClientbound::SetSlot {
                    window_id: 1,
                    slot: 10,
                    item: Some(ItemStack::new(276, 1, 0)),
                })
                .unwrap();
            assert_eq!(ss[0].0, cb_ids.set_slot);

            let pm = tr
                .encode_play_clientbound(&PlayClientbound::PluginMessage {
                    channel: "BungeeCord".to_string(),
                    data: vec![1, 2, 3],
                })
                .unwrap();
            assert_eq!(pm[0].0, cb_ids.plugin_message);
            let mut pmr = PacketReader::new(&pm[0].1);
            let ch = pmr.read_string().unwrap();
            if ver.uses_namespaced_plugin_channels() {
                assert_eq!(ch, "bungeecord:main");
            } else {
                assert_eq!(ch, "BungeeCord");
            }
            let pm_in = tr
                .decode_play_serverbound(sb_ids.plugin_message, &pm[0].1)
                .unwrap()
                .unwrap();
            assert_eq!(
                pm_in,
                PlayServerbound::PluginMessage {
                    channel: "BungeeCord".to_string(),
                    data: vec![1, 2, 3],
                }
            );

            // 9. SpawnMob (ArmorStand hologram), Explosion, SoundEffect, Particle, Teams, UpdateScore
            let holo = tr
                .encode_play_clientbound(&PlayClientbound::SpawnMob {
                    entity_id: EntityId(50),
                    mob_type: crate::packets::mob_type::ARMOR_STAND,
                    x: 16,
                    y: 2080,
                    z: 16,
                    yaw: 0,
                    pitch: 0,
                    head_pitch: 0,
                    vx: 0,
                    vy: 0,
                    vz: 0,
                    metadata: EntityMetadata::new()
                        .with_custom_name("§eShop")
                        .with_custom_name_visible(true),
                })
                .unwrap();
            assert_eq!(holo[0].0, cb_ids.spawn_mob);

            let exp = tr
                .encode_play_clientbound(&PlayClientbound::Explosion {
                    x: 10.0,
                    y: 64.0,
                    z: 10.0,
                    radius: 3.0,
                    records: vec![(0, 0, 0)],
                    player_vx: 0.2,
                    player_vy: 0.5,
                    player_vz: 0.0,
                })
                .unwrap();
            assert_eq!(exp[0].0, cb_ids.explosion);

            let snd = tr
                .encode_play_clientbound(&PlayClientbound::SoundEffect {
                    sound_name: "note.pling".to_string(),
                    effect_x: 80,
                    effect_y: 512,
                    effect_z: 80,
                    volume: 1.0,
                    pitch: 63,
                })
                .unwrap();
            assert_eq!(snd[0].0, cb_ids.sound_effect);

            let team = tr
                .encode_play_clientbound(&PlayClientbound::Teams {
                    team_name: "red".to_string(),
                    mode: TeamMode::Create {
                        display_name: "Red".to_string(),
                        prefix: "§c[R] ".to_string(),
                        suffix: String::new(),
                        friendly_fire: 0,
                        name_tag_visibility: "always".to_string(),
                        color: 12,
                        players: vec!["Notch".to_string()],
                    },
                })
                .unwrap();
            assert_eq!(team[0].0, cb_ids.teams);

            let score_rem = tr
                .encode_play_clientbound(&PlayClientbound::UpdateScore {
                    score_name: "line1".to_string(),
                    action: UpdateScoreAction::Remove,
                    objective_name: "bw".to_string(),
                    value: None,
                })
                .unwrap();
            if ver.protocol >= 765 {
                assert_eq!(score_rem[0].0, cb_ids.reset_score);
            } else {
                assert_eq!(score_rem[0].0, cb_ids.update_score);
            }

            // 10. Serverbound UseItem (1.9+) -> PlayerBlockPlacement (-1,-1,-1)
            if sb_ids.use_item != NO_PACKET_ID {
                let mut uiw = PacketWriter::new();
                uiw.write_varint(0);
                if ver.protocol >= 759 {
                    uiw.write_varint(17);
                }
                if ver.protocol >= 767 {
                    uiw.write_f32(45.0);
                    uiw.write_f32(-10.0);
                }
                let ui = tr
                    .decode_play_serverbound(sb_ids.use_item, uiw.as_slice())
                    .unwrap()
                    .unwrap();
                assert!(matches!(
                    ui,
                    PlayServerbound::PlayerBlockPlacement { face: -1, .. }
                ));
                if ver.protocol >= 759 {
                    assert_eq!(tr.take_action_sequence(), Some(17));
                    assert_eq!(tr.take_action_sequence(), None);
                } else {
                    assert_eq!(tr.take_action_sequence(), None);
                }
            }
        }
    }

    #[test]
    fn login_start_and_click_window_across_eras() {
        let uuid = offline_uuid("Notch");

        // LoginStart 1.8.9
        let mut w47 = PacketWriter::new();
        w47.write_string("Notch");
        assert_eq!(
            VersionTranslator::new(ProtocolVersion::V1_8_9)
                .decode_login_start(0x00, w47.as_slice())
                .unwrap(),
            ("Notch".to_string(), None)
        );

        // LoginStart 1.20.2+ (name + mandatory 16-byte UUID)
        for ver in [
            ProtocolVersion::V1_20_2,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_4,
        ] {
            let mut w = PacketWriter::new();
            w.write_string("Notch");
            w.write_uuid(&uuid);
            assert_eq!(
                VersionTranslator::new(ver)
                    .decode_login_start(0x00, w.as_slice())
                    .unwrap(),
                ("Notch".to_string(), Some(uuid))
            );
        }

        // ClickWindow 1.20.6 (Data Components Slot) & 26.4 (HashedStack)
        for ver in [ProtocolVersion::V1_20_6, ProtocolVersion::V26_4] {
            let mut tr = VersionTranslator::new(ver);
            let sb_ids = ver.serverbound_ids();
            let mut cw = PacketWriter::new();
            if ver.protocol >= 768 {
                cw.write_varint(2);
            } else {
                cw.write_u8(2);
            }
            cw.write_varint(1); // state_id
            cw.write_i16(13); // slot
            cw.write_i8(0); // button
            cw.write_varint(0); // mode
            cw.write_varint(0); // changed_slots count
            if ver.protocol >= 770 {
                cw.write_bool(true);
                cw.write_varint(crate::multiversion::items::translate_item_id(276, 0, ver));
                cw.write_varint(1);
                cw.write_varint(0); // added hashed components
                cw.write_varint(0); // removed components
            } else {
                encode_slot(&mut cw, &Some(ItemStack::new(276, 1, 0)), ver);
            }
            let decoded = tr
                .decode_play_serverbound(sb_ids.click_window, cw.as_slice())
                .unwrap()
                .unwrap();
            match decoded {
                PlayServerbound::ClickWindow {
                    window_id,
                    slot,
                    clicked_item,
                    ..
                } => {
                    assert_eq!(window_id, 2);
                    assert_eq!(slot, 13);
                    assert_eq!(clicked_item.unwrap().item_id, 276);
                }
                other => panic!("unexpected packet: {other:?}"),
            }
        }
    }

    #[test]
    fn inline_spawn_metadata_uses_modern_format_for_1_9_to_1_14() {
        let uuid = offline_uuid("Notch");
        for ver in [
            ProtocolVersion::V1_9_4,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_13_2,
            ProtocolVersion::V1_14_4,
        ] {
            let mut tr = VersionTranslator::new(ver);
            let sp = tr
                .encode_play_clientbound(&PlayClientbound::SpawnPlayer {
                    entity_id: EntityId(7),
                    player_uuid: uuid,
                    x: 32,
                    y: 2048,
                    z: 32,
                    yaw: 0,
                    pitch: 0,
                    current_item: 0,
                    metadata: EntityMetadata::new().with_skin_parts(0x7F),
                })
                .unwrap();
            assert_eq!(sp.len(), 1);
            assert_eq!(*sp[0].1.last().unwrap(), 0xFF);

            let sm = tr
                .encode_play_clientbound(&PlayClientbound::SpawnMob {
                    entity_id: EntityId(8),
                    mob_type: crate::packets::mob_type::ARMOR_STAND,
                    x: 32,
                    y: 2048,
                    z: 32,
                    yaw: 0,
                    pitch: 0,
                    head_pitch: 0,
                    vx: 0,
                    vy: 0,
                    vz: 0,
                    metadata: EntityMetadata::new()
                        .with_custom_name("§eTest")
                        .with_custom_name_visible(true),
                })
                .unwrap();
            assert_eq!(sm.len(), 1);
            assert_eq!(*sm[0].1.last().unwrap(), 0xFF);
        }
    }

    #[test]
    fn attach_entity_translates_to_set_passengers_across_all_versions() {
        // 1.8.9 native 0x1B AttachEntity (raw i32 entity_id, raw i32 vehicle_id, bool leash)
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V1_8_9);
            let attached = tr
                .encode_play_clientbound(&PlayClientbound::AttachEntity {
                    entity_id: 42,
                    vehicle_id: 7,
                    leash: false,
                })
                .unwrap();
            assert_eq!(attached.len(), 1);
            assert_eq!(attached[0].0, 0x1B);
            let mut r = PacketReader::new(&attached[0].1);
            assert_eq!(r.read_i32().unwrap(), 42);
            assert_eq!(r.read_i32().unwrap(), 7);
            assert!(!r.read_bool().unwrap());
            assert_eq!(r.remaining(), 0);

            let detached = tr
                .encode_play_clientbound(&PlayClientbound::AttachEntity {
                    entity_id: 42,
                    vehicle_id: -1,
                    leash: false,
                })
                .unwrap();
            assert_eq!(detached.len(), 1);
            assert_eq!(detached[0].0, 0x1B);
            let mut r = PacketReader::new(&detached[0].1);
            assert_eq!(r.read_i32().unwrap(), 42);
            assert_eq!(r.read_i32().unwrap(), -1);
            assert!(!r.read_bool().unwrap());
        }

        // 1.9+..=26.4+ SetPassengers with stateful passenger -> vehicle tracking
        let expected_set_passengers_ids = [
            (ProtocolVersion::V1_9_4, 0x40),
            (ProtocolVersion::V1_12, 0x42),
            (ProtocolVersion::V1_12_2, 0x43),
            (ProtocolVersion::V1_13_2, 0x46),
            (ProtocolVersion::V1_14_4, 0x4A),
            (ProtocolVersion::V1_16_4, 0x4B),
            (ProtocolVersion::V1_18_2, 0x54),
            (ProtocolVersion::V1_19, 0x54),
            (ProtocolVersion::V1_19_4, 0x59),
            (ProtocolVersion::V1_20_4, 0x5D),
            (ProtocolVersion::V1_21_1, 0x5F),
            (ProtocolVersion::V1_21_4, 0x65),
            (ProtocolVersion::V1_21_6, 0x64),
            (ProtocolVersion::V1_21_11, 0x69),
            (ProtocolVersion::V26_1, 0x6B),
            (ProtocolVersion::V26_3, 0x6D),
            (ProtocolVersion::V26_4, 0x6E),
        ];

        for (ver, expected_id) in expected_set_passengers_ids {
            assert_eq!(ver.clientbound_ids().set_passengers, expected_id);
            let mut tr = VersionTranslator::new(ver);

            // Detaching an untracked entity produces no packet.
            let untracked = tr
                .encode_play_clientbound(&PlayClientbound::AttachEntity {
                    entity_id: 300,
                    vehicle_id: -1,
                    leash: false,
                })
                .unwrap();
            assert!(untracked.is_empty());

            // Leash attach on 1.9+ emits dedicated AttachEntity (entity_id: i32, holder_id: i32).
            let leashed = tr
                .encode_play_clientbound(&PlayClientbound::AttachEntity {
                    entity_id: 300,
                    vehicle_id: 90,
                    leash: true,
                })
                .unwrap();
            assert_eq!(leashed.len(), 1);
            assert_eq!(leashed[0].0, ver.clientbound_ids().attach_entity);
            let mut lr = PacketReader::new(&leashed[0].1);
            assert_eq!(lr.read_i32().unwrap(), 300);
            assert_eq!(lr.read_i32().unwrap(), 90);
            assert!(lr.is_empty());

            // Attach entity 300 to vehicle 90 -> SetPassengers(vehicle=90, count=1, [300])
            let attached = tr
                .encode_play_clientbound(&PlayClientbound::AttachEntity {
                    entity_id: 300,
                    vehicle_id: 90,
                    leash: false,
                })
                .unwrap();
            assert_eq!(attached.len(), 1);
            assert_eq!(attached[0].0, expected_id);
            let mut r = PacketReader::new(&attached[0].1);
            assert_eq!(r.read_varint().unwrap(), 90);
            assert_eq!(r.read_varint().unwrap(), 1);
            assert_eq!(r.read_varint().unwrap(), 300);
            assert_eq!(r.remaining(), 0);

            // Detach entity 300 -> SetPassengers(vehicle=90, count=0)
            let detached = tr
                .encode_play_clientbound(&PlayClientbound::AttachEntity {
                    entity_id: 300,
                    vehicle_id: -1,
                    leash: false,
                })
                .unwrap();
            assert_eq!(detached.len(), 1);
            assert_eq!(detached[0].0, expected_id);
            let mut r = PacketReader::new(&detached[0].1);
            assert_eq!(r.read_varint().unwrap(), 90);
            assert_eq!(r.read_varint().unwrap(), 0);
            assert_eq!(r.remaining(), 0);

            // Detaching again is a no-op once untracked.
            let redundant = tr
                .encode_play_clientbound(&PlayClientbound::AttachEntity {
                    entity_id: 300,
                    vehicle_id: -1,
                    leash: false,
                })
                .unwrap();
            assert!(redundant.is_empty());
        }
    }

    #[test]
    fn steer_vehicle_and_player_input_unmount_across_all_versions() {
        // 1.8.9 ..= 1.21.1: SteerVehicle (sideways: f32, forward: f32, flags: u8)
        let legacy_and_mid = [
            (ProtocolVersion::V1_8_9, 0x0C),
            (ProtocolVersion::V1_9_4, 0x15),
            (ProtocolVersion::V1_12_2, 0x16),
            (ProtocolVersion::V1_13_2, 0x1A),
            (ProtocolVersion::V1_14_4, 0x1C),
            (ProtocolVersion::V1_16_4, 0x1D),
            (ProtocolVersion::V1_18_2, 0x1C),
            (ProtocolVersion::V1_19, 0x1E),
            (ProtocolVersion::V1_19_4, 0x1F),
            (ProtocolVersion::V1_20_4, 0x23),
            (ProtocolVersion::V1_21_1, 0x26),
        ];

        for (ver, expected_id) in legacy_and_mid {
            let sb_ids = ver.serverbound_ids();
            assert_eq!(sb_ids.steer_vehicle, expected_id);
            let mut tr = VersionTranslator::new(ver);
            let mut w = PacketWriter::new();
            w.write_f32(-0.5);
            w.write_f32(1.0);
            w.write_u8(steer_flags::UNMOUNT);
            let decoded = tr
                .decode_play_serverbound(sb_ids.steer_vehicle, w.as_slice())
                .unwrap()
                .unwrap();
            assert_eq!(
                decoded,
                PlayServerbound::SteerVehicle {
                    sideways: -0.5,
                    forward: 1.0,
                    flags: steer_flags::UNMOUNT,
                }
            );
        }

        // 1.21.2+ ..= 26.4+: PlayerInput (0x28 in 1.21.2, 0x29 in 1.21.4-1.21.5, 0x2A in 1.21.6-1.21.11, 0x2B in 26.1+)
        for (ver, expected_id) in [
            (ProtocolVersion::V1_21_3, 0x28),
            (ProtocolVersion::V1_21_4, 0x29),
            (ProtocolVersion::V1_21_5, 0x29),
            (ProtocolVersion::V1_21_11, 0x2A),
            (ProtocolVersion::V26_1, 0x2B),
            (ProtocolVersion::V26_4, 0x2B),
        ] {
            let sb_ids = ver.serverbound_ids();
            assert_eq!(sb_ids.steer_vehicle, expected_id);
            let mut tr = VersionTranslator::new(ver);

            // Shift (0x20 -> UNMOUNT) + forward (0x01) + left (0x04) + jump (0x10)
            let decoded = tr
                .decode_play_serverbound(sb_ids.steer_vehicle, &[0x01 | 0x04 | 0x10 | 0x20])
                .unwrap()
                .unwrap();
            assert_eq!(
                decoded,
                PlayServerbound::SteerVehicle {
                    sideways: 1.0,
                    forward: 1.0,
                    flags: steer_flags::JUMP | steer_flags::UNMOUNT,
                }
            );

            // Pure sneak/unmount bit
            let unmount_only = tr
                .decode_play_serverbound(sb_ids.steer_vehicle, &[0x20])
                .unwrap()
                .unwrap();
            assert_eq!(
                unmount_only,
                PlayServerbound::SteerVehicle {
                    sideways: 0.0,
                    forward: 0.0,
                    flags: steer_flags::UNMOUNT,
                }
            );
        }
    }

    #[test]
    fn teams_remove_players_translates_across_all_versions() {
        let versions = [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_9_4,
            ProtocolVersion::V1_12,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_13_2,
            ProtocolVersion::V1_14_4,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_18_2,
            ProtocolVersion::V1_19_4,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_1,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_6,
            ProtocolVersion::V1_21_11,
            ProtocolVersion::V26_4,
        ];

        for ver in versions {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::Teams {
                    team_name: "kt_hide".to_string(),
                    mode: TeamMode::RemovePlayers(vec!["Steve".to_string()]),
                })
                .unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].0, ver.clientbound_ids().teams);
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_string().unwrap(), "kt_hide");
            assert_eq!(r.read_i8().unwrap(), 4);
            assert_eq!(r.read_varint().unwrap(), 1);
            assert_eq!(r.read_string().unwrap(), "Steve");
            assert_eq!(r.remaining(), 0);
        }
    }

    #[test]
    fn critical_wire_fixes_and_ac22_sneak_translation() {
        // P-04: 1.9-1.19.2 SoundEffect uses NamedSoundEffect packet ID & modern sound names
        for (ver, expected_id) in [
            (ProtocolVersion::V1_9_4, 0x19),
            (ProtocolVersion::V1_12_2, 0x19),
            (ProtocolVersion::V1_19, 0x16),
            (ProtocolVersion::V1_19_2, 0x17),
        ] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::SoundEffect {
                    sound_name: "random.orb".to_string(),
                    effect_x: 0,
                    effect_y: 512,
                    effect_z: 0,
                    volume: 1.0,
                    pitch: 63,
                })
                .unwrap();
            assert_eq!(frames[0].0, expected_id);
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_string().unwrap(), "minecraft:entity.experience_orb.pickup");
        }

        // P-05: Explosion 1.20.4 (direct SoundEvent), 1.20.6/1.21.4/1.21.11 (Holder<SoundEvent>)
        for ver in [
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_11,
        ] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::Explosion {
                    x: 1.0,
                    y: 64.0,
                    z: 2.0,
                    radius: 3.0,
                    records: vec![(0, 0, 0)],
                    player_vx: 0.5,
                    player_vy: 0.25,
                    player_vz: 0.0,
                })
                .unwrap();
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_f64().unwrap(), 1.0);
            assert_eq!(r.read_f64().unwrap(), 64.0);
            assert_eq!(r.read_f64().unwrap(), 2.0);
            if ver.protocol >= 768 {
                if ver.protocol >= 773 {
                    assert_eq!(r.read_f32().unwrap(), 3.0);
                    assert_eq!(r.read_i32().unwrap(), 1);
                }
                assert!(r.read_bool().unwrap());
                let _ = (r.read_f64().unwrap(), r.read_f64().unwrap(), r.read_f64().unwrap());
                let _particle = r.read_varint().unwrap();
                assert_eq!(r.read_varint().unwrap(), 0); // inline sound marker
                assert_eq!(r.read_string().unwrap(), "minecraft:entity.generic.explode");
                assert!(!r.read_bool().unwrap());
                if ver.protocol >= 773 {
                    assert_eq!(r.read_varint().unwrap(), 0);
                }
            } else {
                assert_eq!(r.read_f32().unwrap(), 3.0);
                assert_eq!(r.read_varint().unwrap(), 1);
                r.read_bytes(3).unwrap();
                let _ = (r.read_f32().unwrap(), r.read_f32().unwrap(), r.read_f32().unwrap());
                assert_eq!(r.read_varint().unwrap(), 1); // Destroy
                let _small = r.read_varint().unwrap();
                let _large = r.read_varint().unwrap();
                if ver.protocol >= 766 {
                    assert_eq!(r.read_varint().unwrap(), 0); // Holder<SoundEvent> inline marker
                }
                assert_eq!(r.read_string().unwrap(), "minecraft:entity.generic.explode");
                assert!(!r.read_bool().unwrap());
            }
            assert!(r.is_empty(), "trailing explosion bytes for {ver}");
        }

        // P-06: EntityEffect has_factor_data in 1.19-1.20.4, SHOW_ICON (0x04) in 1.14+, & 1-based through 1.20.1
        {
            let mut tr763 = VersionTranslator::new(ProtocolVersion::V1_20);
            let f763 = tr763
                .encode_play_clientbound(&PlayClientbound::EntityEffect {
                    entity_id: EntityId(5),
                    effect_id: 1,
                    amplifier: 0,
                    duration: 100,
                    hide_particles: true,
                })
                .unwrap();
            let mut r = PacketReader::new(&f763[0].1);
            assert_eq!(r.read_varint().unwrap(), 5);
            assert_eq!(r.read_varint().unwrap(), 1); // Speed is still 1 in 1.20.1
            assert_eq!(r.read_i8().unwrap(), 0);
            assert_eq!(r.read_varint().unwrap(), 100);
            assert_eq!(r.read_u8().unwrap(), 0x04); // SHOW_ICON
            assert!(!r.read_bool().unwrap()); // has_factor_data
            assert!(r.is_empty());
        }

        // P-07: Particle uses VarInt in 1.19-1.20.4 & serializes options on 1.20.5+
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V1_20_4);
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::Particle {
                    particle_id: 30, // reddust -> dust
                    long_distance: true,
                    x: 1.0,
                    y: 2.0,
                    z: 3.0,
                    offset_x: 0.0,
                    offset_y: 0.0,
                    offset_z: 0.0,
                    particle_data: 1.0,
                    count: 1,
                    data: vec![],
                })
                .unwrap();
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_varint().unwrap(), 14);
            assert!(r.read_bool().unwrap());
        }

        // P-09 & P-10: 1.16.1 JoinGame String dimension + u8 max_players, 1.14-1.17.1 UpdateLight
        {
            let mut tr116 = VersionTranslator::new(ProtocolVersion::V1_16);
            let frames = tr116
                .encode_play_clientbound(&PlayClientbound::JoinGame {
                    entity_id: EntityId(1),
                    gamemode: a05777mc_types::GameMode::Survival,
                    hardcore: false,
                    dimension: a05777mc_types::Dimension::Overworld,
                    difficulty: a05777mc_types::Difficulty::Normal,
                    max_players: 20,
                    level_type: "default".to_string(),
                    reduced_debug_info: false,
                })
                .unwrap();
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_i32().unwrap(), 1);
            assert_eq!(r.read_u8().unwrap(), 0);
            assert_eq!(r.read_i8().unwrap(), -1);
            assert_eq!(r.read_varint().unwrap(), 3);
            assert_eq!(r.read_string().unwrap(), "minecraft:overworld");
            assert_eq!(r.read_string().unwrap(), "minecraft:the_nether");
            assert_eq!(r.read_string().unwrap(), "minecraft:the_end");
            // skip codec NBT
            assert_eq!(r.read_u8().unwrap(), 0x0A);
            let name_len = r.read_u16().unwrap() as usize;
            r.read_bytes(name_len).unwrap();
            crate::multiversion::nbt_text::read_compound_entries(&mut r, 0).unwrap();
            assert_eq!(r.read_string().unwrap(), "minecraft:overworld"); // dimension string!
            assert_eq!(r.read_string().unwrap(), "minecraft:overworld");
            assert_eq!(r.read_i64().unwrap(), 0);
            assert_eq!(r.read_u8().unwrap(), 20); // max_players u8!

            let chunk_raw = vec![0u8; 8192 + 2048 + 2048 + 256];
            let chunk_frames = tr116
                .encode_play_clientbound(&PlayClientbound::ChunkData {
                    chunk_x: 0,
                    chunk_z: 0,
                    ground_up_continuous: true,
                    primary_bit_mask: 0x0001,
                    data: chunk_raw,
                })
                .unwrap();
            assert_eq!(chunk_frames.len(), 2);
            // 1.14 - 1.17.1: UpdateLight is emitted BEFORE ChunkData!
            assert_eq!(chunk_frames[0].0, ProtocolVersion::V1_16.clientbound_ids().update_light);
            assert_eq!(chunk_frames[1].0, ProtocolVersion::V1_16.clientbound_ids().chunk_data);
        }

        // P-13: 1.20.5+ attack_speed registry ID 4 and modifier UUID in 766 vs String in 767+
        {
            let mut tr766 = VersionTranslator::new(ProtocolVersion::V1_20_6);
            let join = tr766
                .encode_play_clientbound(&PlayClientbound::JoinGame {
                    entity_id: EntityId(9),
                    gamemode: a05777mc_types::GameMode::Survival,
                    hardcore: false,
                    dimension: a05777mc_types::Dimension::Overworld,
                    difficulty: a05777mc_types::Difficulty::Normal,
                    max_players: 20,
                    level_type: "default".to_string(),
                    reduced_debug_info: false,
                })
                .unwrap();
            let mut ar = PacketReader::new(&join[1].1);
            assert_eq!(ar.read_varint().unwrap(), 9);
            assert_eq!(ar.read_varint().unwrap(), 1);
            assert_eq!(ar.read_varint().unwrap(), 4); // attack_speed ID = 4!

            // Unprefixed snake_case EntityProperties keys must map accurately too
            let mod_uuid = offline_uuid("speed-mod");
            for ver in [ProtocolVersion::V1_20_6, ProtocolVersion::V1_21_4] {
                let mut tr = VersionTranslator::new(ver);
                let props = tr
                    .encode_play_clientbound(&PlayClientbound::EntityProperties {
                        entity_id: EntityId(9),
                        properties: vec![crate::packets::EntityProperty {
                            key: "generic.attack_speed".to_string(),
                            value: 16.0,
                            modifiers: vec![crate::packets::AttributeModifier {
                                uuid: mod_uuid,
                                amount: 1.0,
                                operation: 0,
                            }],
                        }],
                    })
                    .unwrap();
                let mut pr = PacketReader::new(&props[0].1);
                assert_eq!(pr.read_varint().unwrap(), 9);
                assert_eq!(pr.read_varint().unwrap(), 1);
                assert_eq!(pr.read_varint().unwrap(), 4);
                assert_eq!(pr.read_f64().unwrap(), 16.0);
                assert_eq!(pr.read_varint().unwrap(), 1);
                if ver.protocol >= 767 {
                    assert!(pr.read_string().unwrap().starts_with("minecraft:mod_"));
                } else {
                    assert_eq!(pr.read_uuid().unwrap(), mod_uuid);
                }
            }
        }

        // P-14 & AC-22: 1.21.6+ EntityAction remapping + PlayerInput sneak -> EntityAction
        {
            let ver = ProtocolVersion::V1_21_6;
            let mut tr = VersionTranslator::new(ver);
            tr.encode_play_clientbound(&PlayClientbound::JoinGame {
                entity_id: EntityId(42),
                gamemode: a05777mc_types::GameMode::Survival,
                hardcore: false,
                dimension: a05777mc_types::Dimension::Overworld,
                difficulty: a05777mc_types::Difficulty::Normal,
                max_players: 20,
                level_type: "default".to_string(),
                reduced_debug_info: false,
            })
            .unwrap();
            let sb = ver.serverbound_ids();

            // 1.21.6 PlayerCommand(1) = StartSprinting (NOT StopSneaking!)
            let mut w = PacketWriter::new();
            w.write_varint(42);
            w.write_varint(1);
            w.write_varint(0);
            assert_eq!(
                tr.decode_play_serverbound(sb.entity_action, w.as_slice()).unwrap(),
                Some(PlayServerbound::EntityAction {
                    entity_id: EntityId(42),
                    action: EntityActionKind::StartSprinting,
                    action_parameter: 0,
                })
            );

            // AC-22: PlayerInput sneak press & release while on foot -> StartSneaking / StopSneaking
            assert_eq!(
                tr.decode_play_serverbound(sb.steer_vehicle, &[0x20]).unwrap(),
                Some(PlayServerbound::EntityAction {
                    entity_id: EntityId(42),
                    action: EntityActionKind::StartSneaking,
                    action_parameter: 0,
                })
            );
            assert_eq!(
                tr.decode_play_serverbound(sb.steer_vehicle, &[0x00]).unwrap(),
                Some(PlayServerbound::EntityAction {
                    entity_id: EntityId(42),
                    action: EntityActionKind::StopSneaking,
                    action_parameter: 0,
                })
            );

            // While riding (AttachEntity vehicle >= 0), 0x20 emits SteerVehicle { UNMOUNT }
            tr.encode_play_clientbound(&PlayClientbound::AttachEntity {
                entity_id: 42,
                vehicle_id: 99,
                leash: false,
            })
            .unwrap();
            assert_eq!(
                tr.decode_play_serverbound(sb.steer_vehicle, &[0x20]).unwrap(),
                Some(PlayServerbound::SteerVehicle {
                    sideways: 0.0,
                    forward: 0.0,
                    flags: steer_flags::UNMOUNT,
                })
            );
        }

        // P-15: 1.10-1.12.2 ResourcePackStatus omits hash
        {
            let ver = ProtocolVersion::V1_12_2;
            let mut tr = VersionTranslator::new(ver);
            let mut w = PacketWriter::new();
            w.write_varint(3); // Accepted
            assert_eq!(
                tr.decode_play_serverbound(ver.serverbound_ids().resource_pack_status, w.as_slice())
                    .unwrap(),
                Some(PlayServerbound::ResourcePackStatus {
                    hash: String::new(),
                    result: ResourcePackResult::Accepted,
                })
            );
        }

        // P-16 & P-17: ArmorStand metadata tracking + negative entity ID + Teams visibility 1.21.5+
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V1_21_5);
            let spawn = tr
                .encode_play_clientbound(&PlayClientbound::SpawnMob {
                    entity_id: EntityId(-5),
                    mob_type: 30, // ArmorStand
                    x: 0,
                    y: 0,
                    z: 0,
                    yaw: 0,
                    pitch: 0,
                    head_pitch: 0,
                    vx: 0,
                    vy: 0,
                    vz: 0,
                    metadata: EntityMetadata::new(),
                })
                .unwrap();
            assert_eq!(spawn.len(), 1);
            let meta_pkt = tr
                .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                    entity_id: EntityId(-5),
                    metadata: EntityMetadata::new().with(10, MetadataValue::Byte(0x01)),
                })
                .unwrap();
            let mut mr = PacketReader::new(&meta_pkt[0].1);
            assert_eq!(mr.read_varint().unwrap(), -5);
            assert_eq!(mr.read_u8().unwrap(), 5); // Entity NoGravity = false
            assert_eq!(mr.read_varint().unwrap(), 8);
            assert!(!mr.read_bool().unwrap());
            assert_eq!(mr.read_u8().unwrap(), 15); // ArmorStand flags index 15, NOT Player skin parts 17!

            let team = tr
                .encode_play_clientbound(&PlayClientbound::Teams {
                    team_name: "t".to_string(),
                    mode: TeamMode::Create {
                        display_name: "T".to_string(),
                        prefix: String::new(),
                        suffix: String::new(),
                        friendly_fire: 1,
                        name_tag_visibility: "never".to_string(),
                        color: 15,
                        players: vec![],
                    },
                })
                .unwrap();
            assert!(!team[0].1.is_empty());
        }

        // P-18: 1.8.9 0x0F ConfirmTransaction, 0x11 EnchantItem, 0x12 UpdateSign accepted cleanly
        {
            let mut tr47 = VersionTranslator::new(ProtocolVersion::V1_8_9);
            assert_eq!(tr47.decode_play_serverbound(0x0F, &[0, 0, 1, 1]).unwrap(), None);
            assert_eq!(
                tr47.decode_play_serverbound(0x11, &[1, 2]).unwrap(),
                Some(PlayServerbound::EnchantItem {
                    window_id: 1,
                    enchantment: 2,
                })
            );
            let mut sign = PacketWriter::new();
            sign.write_position(BlockPos::new(1, 64, 2));
            for _ in 0..4 {
                sign.write_string(r#"{"text":"line"}"#);
            }
            assert_eq!(tr47.decode_play_serverbound(0x12, sign.as_slice()).unwrap(), None);
        }

        // P-26: SetSlot -1/-2 routing on 1.21.2+ & multi-passenger AttachEntity
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V1_21_4);
            let ids = ProtocolVersion::V1_21_4.clientbound_ids();
            let cursor = tr
                .encode_play_clientbound(&PlayClientbound::SetSlot {
                    window_id: -1,
                    slot: -1,
                    item: Some(ItemStack::new(264, 1, 0)),
                })
                .unwrap();
            assert_eq!(cursor[0].0, ids.set_cursor_item);

            let inv = tr
                .encode_play_clientbound(&PlayClientbound::SetSlot {
                    window_id: -2,
                    slot: 5,
                    item: Some(ItemStack::new(264, 1, 0)),
                })
                .unwrap();
            assert_eq!(inv[0].0, ids.set_player_inventory);

            let a1 = tr
                .encode_play_clientbound(&PlayClientbound::AttachEntity {
                    entity_id: 10,
                    vehicle_id: 99,
                    leash: false,
                })
                .unwrap();
            let a2 = tr
                .encode_play_clientbound(&PlayClientbound::AttachEntity {
                    entity_id: 11,
                    vehicle_id: 99,
                    leash: false,
                })
                .unwrap();
            assert_eq!(a1.len(), 1);
            let mut pr = PacketReader::new(&a2[0].1);
            assert_eq!(pr.read_varint().unwrap(), 99);
            assert_eq!(pr.read_varint().unwrap(), 2);
            assert_eq!(pr.read_varint().unwrap(), 10);
            assert_eq!(pr.read_varint().unwrap(), 11);
        }
    }

    #[test]
    fn collect_item_block_ack_sequence_spawn_object_metadata_and_open_window() {
        // 1. CollectItem across all eras (2 VarInts in <315, 3 VarInts in >=315)
        for ver in REPRESENTATIVE_VERSIONS {
            let mut tr = VersionTranslator::new(*ver);
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::CollectItem {
                    collected_entity_id: EntityId(100),
                    collector_entity_id: EntityId(1),
                    pickup_item_count: 5,
                })
                .unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].0, ver.clientbound_ids().collect_item);
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_varint().unwrap(), 100);
            assert_eq!(r.read_varint().unwrap(), 1);
            if ver.protocol >= 315 {
                assert_eq!(r.read_varint().unwrap(), 5);
            }
            assert!(r.is_empty());
        }

        // 2. BlockChangedAck omitted on <759, encoded on >=759, and sequence tracked from C->S
        for ver in REPRESENTATIVE_VERSIONS {
            let mut tr = VersionTranslator::new(*ver);
            let ack = tr
                .encode_play_clientbound(&PlayClientbound::BlockChangedAck { sequence: 42 })
                .unwrap();
            if ver.protocol < 759 {
                assert!(ack.is_empty());
            } else {
                assert_eq!(ack.len(), 1);
                assert_eq!(ack[0].0, ver.clientbound_ids().block_changed_ack);
                let mut r = PacketReader::new(&ack[0].1);
                assert_eq!(r.read_varint().unwrap(), 42);
                assert!(r.is_empty());

                // PlayerDigging sequence tracking
                let sb = ver.serverbound_ids();
                let mut dw = PacketWriter::new();
                dw.write_varint(0);
                write_versioned_position(&mut dw, BlockPos::new(1, 64, 2), *ver);
                dw.write_u8(1);
                dw.write_varint(91);
                assert!(tr.decode_play_serverbound(sb.player_digging, dw.as_slice()).unwrap().is_some());
                assert_eq!(tr.take_action_sequence(), Some(91));
                assert_eq!(tr.take_action_sequence(), None);

                // PlayerBlockPlacement sequence tracking
                let mut pw = PacketWriter::new();
                pw.write_varint(0);
                write_versioned_position(&mut pw, BlockPos::new(1, 64, 2), *ver);
                pw.write_varint(1);
                pw.write_f32(0.5);
                pw.write_f32(0.5);
                pw.write_f32(0.5);
                pw.write_bool(false);
                if ver.protocol >= 768 {
                    pw.write_bool(false);
                }
                pw.write_varint(92);
                assert!(tr
                    .decode_play_serverbound(sb.player_block_placement, pw.as_slice())
                    .unwrap()
                    .is_some());
                assert_eq!(tr.take_action_sequence(), Some(92));
            }
        }

        // 3. SpawnObject 1.13.2 uses i8 kind; 1.14.4 uses VarInt; FALLING_BLOCK translates block state
        {
            let sand_legacy_data = 12i32; // block_id=12, meta=0
            let falling_pkt = PlayClientbound::SpawnObject {
                entity_id: EntityId(200),
                kind: crate::packets::object_type::FALLING_BLOCK,
                x: 32,
                y: 2048,
                z: 32,
                pitch: 0,
                yaw: 0,
                data: sand_legacy_data,
                velocity: None,
            };
            let mut tr13 = VersionTranslator::new(ProtocolVersion::V1_13_2);
            let f13 = tr13.encode_play_clientbound(&falling_pkt).unwrap();
            let mut r13 = PacketReader::new(&f13[0].1);
            assert_eq!(r13.read_varint().unwrap(), 200);
            r13.read_uuid().unwrap();
            assert_eq!(r13.read_i8().unwrap(), 70); // 1.13 still uses i8 object kind!
            r13.read_f64().unwrap();
            r13.read_f64().unwrap();
            r13.read_f64().unwrap();
            r13.read_i8().unwrap();
            r13.read_i8().unwrap();
            assert_eq!(
                r13.read_i32().unwrap(),
                translate_block_state(BlockState::new(12, 0), ProtocolVersion::V1_13_2)
            );

            let mut tr14 = VersionTranslator::new(ProtocolVersion::V1_14_4);
            let f14 = tr14.encode_play_clientbound(&falling_pkt).unwrap();
            let mut r14 = PacketReader::new(&f14[0].1);
            assert_eq!(r14.read_varint().unwrap(), 200);
            r14.read_uuid().unwrap();
            assert_eq!(
                r14.read_varint().unwrap(),
                generated::object_type_to_wire(ProtocolVersion::V1_14_4.protocol, 70)
            ); // 1.14+ uses exact Mojang VarInt falling_block (25)
        }

        // 4. 1.14.x EntityMetadata indices (ArmorStand=13, Player=15) vs 1.15.x (14, 16)
        {
            let mut tr14 = VersionTranslator::new(ProtocolVersion::V1_14_4);
            let sp14 = tr14
                .encode_play_clientbound(&PlayClientbound::SpawnPlayer {
                    entity_id: EntityId(10),
                    player_uuid: offline_uuid("Alex"),
                    x: 0,
                    y: 0,
                    z: 0,
                    yaw: 0,
                    pitch: 0,
                    current_item: 0,
                    metadata: EntityMetadata::new().with_skin_parts(0x7F),
                })
                .unwrap();
            let mut pr = PacketReader::new(&sp14[0].1);
            pr.read_varint().unwrap();
            pr.read_uuid().unwrap();
            pr.read_f64().unwrap();
            pr.read_f64().unwrap();
            pr.read_f64().unwrap();
            pr.read_i8().unwrap();
            pr.read_i8().unwrap();
            assert_eq!(pr.read_u8().unwrap(), 15); // 1.14 Player skin parts index 15

            tr14.encode_play_clientbound(&PlayClientbound::SpawnMob {
                entity_id: EntityId(11),
                mob_type: 30,
                x: 0,
                y: 0,
                z: 0,
                yaw: 0,
                pitch: 0,
                head_pitch: 0,
                vx: 0,
                vy: 0,
                vz: 0,
                metadata: EntityMetadata::new(),
            })
            .unwrap();
            let am14 = tr14
                .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                    entity_id: EntityId(11),
                    metadata: EntityMetadata::new().with(10, MetadataValue::Byte(0x01)),
                })
                .unwrap();
            let mut ar = PacketReader::new(&am14[0].1);
            assert_eq!(ar.read_varint().unwrap(), 11);
            assert_eq!(ar.read_u8().unwrap(), 5); // Entity NoGravity = false
            assert_eq!(ar.read_varint().unwrap(), 7); // Boolean type id in 1.14
            assert!(!ar.read_bool().unwrap());
            assert_eq!(ar.read_u8().unwrap(), 13); // 1.14 ArmorStand flags index 13
        }

        // 5. OpenWindow maps non-chest menu types accurately
        {
            let anvil = PlayClientbound::OpenWindow {
                window_id: 3,
                window_type: "minecraft:anvil".to_string(),
                window_title: ChatComponent::text("Anvil"),
                slot_count: 0,
                entity_id: None,
            };
            let mut tr20 = VersionTranslator::new(ProtocolVersion::V1_20);
            let f20 = tr20.encode_play_clientbound(&anvil).unwrap();
            let mut r20 = PacketReader::new(&f20[0].1);
            assert_eq!(r20.read_varint().unwrap(), 3);
            assert_eq!(r20.read_varint().unwrap(), 7);

            let mut tr21 = VersionTranslator::new(ProtocolVersion::V1_21_4);
            let f21 = tr21.encode_play_clientbound(&anvil).unwrap();
            let mut r21 = PacketReader::new(&f21[0].1);
            assert_eq!(r21.read_varint().unwrap(), 3);
            assert_eq!(r21.read_varint().unwrap(), 8);
        }
    }

    #[test]
    fn lp_vec3_exact_wire_encoding_and_round_trip() {
        // Zero and sub-threshold short-circuit to single byte 0x00
        for (x, y, z) in [(0.0, 0.0, 0.0), (1e-6, -1e-6, 0.0), (f64::NAN, 0.0, 0.0)] {
            let mut w = PacketWriter::new();
            write_lp_vec3(&mut w, x, y, z);
            assert_eq!(w.as_slice(), &[0x00]);
            let mut r = PacketReader::new(w.as_slice());
            assert_eq!(read_lp_vec3(&mut r).unwrap(), (0.0, 0.0, 0.0));
            assert!(r.is_empty());
        }

        // Small (scale = 1, 6 bytes, no extension VarInt)
        {
            let mut w = PacketWriter::new();
            write_lp_vec3(&mut w, 0.5, -0.25, 0.75);
            assert_eq!(w.as_slice().len(), 6);
            assert_eq!(w.as_slice()[0] & 0x07, 1);
            let mut r = PacketReader::new(w.as_slice());
            let (dx, dy, dz) = read_lp_vec3(&mut r).unwrap();
            assert!(r.is_empty());
            assert!((dx - 0.5).abs() < 1e-3);
            assert!((dy + 0.25).abs() < 1e-3);
            assert!((dz - 0.75).abs() < 1e-3);
        }

        // Medium (scale = 3, 6 bytes, no extension VarInt)
        {
            let mut w = PacketWriter::new();
            write_lp_vec3(&mut w, 2.5, -1.5, 3.0);
            assert_eq!(w.as_slice().len(), 6);
            assert_eq!(w.as_slice()[0] & 0x07, 3);
            let mut r = PacketReader::new(w.as_slice());
            let (dx, dy, dz) = read_lp_vec3(&mut r).unwrap();
            assert!(r.is_empty());
            assert!((dx - 2.5).abs() < 2e-3);
            assert!((dy + 1.5).abs() < 2e-3);
            assert!((dz - 3.0).abs() < 2e-3);
        }

        // Large (> 3.0 -> scale extension VarInt set via bit 0x04) & negative
        for (x, y, z, tol) in [
            (12.5, -40.0, 5.25, 0.01),
            (-500.0, -1000.0, -0.5, 0.1),
            (4.0, 0.0, -4.0, 0.01),
        ] {
            let mut w = PacketWriter::new();
            write_lp_vec3(&mut w, x, y, z);
            assert!(w.as_slice().len() > 6);
            assert_ne!(w.as_slice()[0] & 0x04, 0);
            let mut r = PacketReader::new(w.as_slice());
            let (dx, dy, dz) = read_lp_vec3(&mut r).unwrap();
            assert!(r.is_empty());
            assert!((dx - x).abs() < tol, "x mismatch: got {dx}, expected {x}");
            assert!((dy - y).abs() < tol, "y mismatch: got {dy}, expected {y}");
            assert!((dz - z).abs() < tol, "z mismatch: got {dz}, expected {z}");
        }
    }

    #[test]
    fn v1_9_join_game_i8_dimension_vs_v1_9_2_i32_and_respawn_attr() {
        let jg = PlayClientbound::JoinGame {
            entity_id: EntityId(7),
            gamemode: GameMode::Survival,
            hardcore: false,
            dimension: Dimension::Nether,
            difficulty: Difficulty::Hard,
            max_players: 20,
            level_type: "default".to_string(),
            reduced_debug_info: false,
        };

        // 1.9 (107): i8 dimension (-1)
        let mut tr107 = VersionTranslator::new(ProtocolVersion::V1_9);
        let f107 = tr107.encode_play_clientbound(&jg).unwrap();
        let mut r107 = PacketReader::new(&f107[0].1);
        assert_eq!(r107.read_i32().unwrap(), 7);
        assert_eq!(r107.read_u8().unwrap(), 0);
        assert_eq!(r107.read_i8().unwrap(), -1);
        assert_eq!(r107.read_u8().unwrap(), 3); // Hard
        assert_eq!(r107.read_u8().unwrap(), 20);
        assert_eq!(r107.read_string().unwrap(), "default");
        assert!(!r107.read_bool().unwrap());
        assert!(r107.is_empty());
        assert_eq!(tr107.current_dimension(), Dimension::Nether);

        // 1.9.1 (108) & 1.9.2 (109): i32 dimension (-1)
        for ver in [ProtocolVersion::V1_9_1, ProtocolVersion::V1_9_2] {
            let mut tr = VersionTranslator::new(ver);
            let f = tr.encode_play_clientbound(&jg).unwrap();
            let mut r = PacketReader::new(&f[0].1);
            assert_eq!(r.read_i32().unwrap(), 7);
            assert_eq!(r.read_u8().unwrap(), 0);
            assert_eq!(r.read_i32().unwrap(), -1);
            assert_eq!(r.read_u8().unwrap(), 3);
            assert_eq!(r.read_u8().unwrap(), 20);
            assert_eq!(r.read_string().unwrap(), "default");
            assert!(!r.read_bool().unwrap());
            assert!(r.is_empty());
        }

        // Respawn re-emits attack_speed on 1.9..=1.19.2, omits on 1.19.3+
        let resp = PlayClientbound::Respawn {
            dimension: Dimension::Overworld,
            difficulty: Difficulty::Normal,
            gamemode: GameMode::Survival,
            level_type: "default".to_string(),
        };
        let r107_resp = tr107.encode_play_clientbound(&resp).unwrap();
        assert_eq!(r107_resp.len(), 2);
        assert_eq!(r107_resp[1].0, ProtocolVersion::V1_9.clientbound_ids().entity_properties);
        assert_eq!(tr107.current_dimension(), Dimension::Overworld);

        let mut tr761 = VersionTranslator::new(ProtocolVersion::V1_19_3);
        tr761.encode_play_clientbound(&jg).unwrap();
        let r761_resp = tr761.encode_play_clientbound(&resp).unwrap();
        assert_eq!(r761_resp.len(), 1);
    }

    #[test]
    fn v26_2_and_v26_3_join_respawn_explosion_punch_and_confirm_tp() {
        // 26.2 (776): online_mode in JoinGame, entity_id 0 -> 1 guard, attack_speed = 5, view_distance respected
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V26_2);
            tr.set_view_distance(12);
            tr.set_online_mode(true);
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::JoinGame {
                    entity_id: EntityId(0),
                    gamemode: GameMode::Creative,
                    hardcore: false,
                    dimension: Dimension::Overworld,
                    difficulty: Difficulty::Normal,
                    max_players: 50,
                    level_type: "flat".to_string(),
                    reduced_debug_info: false,
                })
                .unwrap();
            assert_eq!(frames.len(), 2);
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_i32().unwrap(), 1); // entity_id 0 remapped to 1 on 26.2+
            assert!(!r.read_bool().unwrap()); // hardcore
            assert_eq!(r.read_varint().unwrap(), 3); // 3 dimensions
            assert_eq!(r.read_string().unwrap(), "minecraft:overworld");
            assert_eq!(r.read_string().unwrap(), "minecraft:the_nether");
            assert_eq!(r.read_string().unwrap(), "minecraft:the_end");
            assert_eq!(r.read_varint().unwrap(), 50);
            assert_eq!(r.read_varint().unwrap(), 12); // configured view_distance
            assert_eq!(r.read_varint().unwrap(), 12); // simulation_distance
            assert!(!r.read_bool().unwrap()); // reduced_debug_info
            assert!(r.read_bool().unwrap()); // enable_respawn_screen
            assert!(!r.read_bool().unwrap()); // do_limited_crafting
            assert_eq!(r.read_varint().unwrap(), 0); // overworld index
            assert_eq!(r.read_string().unwrap(), "minecraft:overworld");
            assert_eq!(r.read_i64().unwrap(), 0); // hashed_seed
            assert_eq!(r.read_u8().unwrap(), 1); // Creative (u8 in 26.2)
            assert_eq!(r.read_i8().unwrap(), -1); // previous_gamemode (i8 in 26.2)
            assert!(!r.read_bool().unwrap()); // is_debug
            assert!(r.read_bool().unwrap()); // is_flat
            assert!(!r.read_bool().unwrap()); // has_death_location
            assert_eq!(r.read_varint().unwrap(), 0); // portal_cooldown
            assert_eq!(r.read_varint().unwrap(), 63); // sea_level
            assert!(r.read_bool().unwrap()); // online_mode = true!
            assert!(!r.read_bool().unwrap()); // enforces_secure_chat
            assert!(r.is_empty());

            // attack_speed attribute ID is 5 in 26.2+ (air_drag_modifier inserted at 0)
            let mut ar = PacketReader::new(&frames[1].1);
            assert_eq!(ar.read_varint().unwrap(), 1);
            assert_eq!(ar.read_varint().unwrap(), 1);
            assert_eq!(ar.read_varint().unwrap(), 5);
            assert_eq!(ar.read_f64().unwrap(), 1024.0);
            assert_eq!(ar.read_varint().unwrap(), 0);
            assert!(ar.is_empty());
        }

        // 26.3 (777): VarInt gamemode + OptionalVarInt prev_gamemode, Explosion play_sound,
        // Punch (0x2E), ConfirmTeleportation with trailing 32-byte coords, PlayerDigging remap
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V26_3);
            let cb = ProtocolVersion::V26_3.clientbound_ids();
            let sb = ProtocolVersion::V26_3.serverbound_ids();

            let jg = tr
                .encode_play_clientbound(&PlayClientbound::JoinGame {
                    entity_id: EntityId(10),
                    gamemode: GameMode::Adventure,
                    hardcore: false,
                    dimension: Dimension::End,
                    difficulty: Difficulty::Normal,
                    max_players: 20,
                    level_type: "default".to_string(),
                    reduced_debug_info: false,
                })
                .unwrap();
            let mut r = PacketReader::new(&jg[0].1);
            assert_eq!(r.read_i32().unwrap(), 10);
            r.read_bool().unwrap();
            assert_eq!(r.read_varint().unwrap(), 3);
            for _ in 0..3 {
                r.read_string().unwrap();
            }
            for _ in 0..3 {
                r.read_varint().unwrap();
            }
            for _ in 0..3 {
                r.read_bool().unwrap();
            }
            assert_eq!(r.read_varint().unwrap(), 2); // End index
            assert_eq!(r.read_string().unwrap(), "minecraft:the_end");
            assert_eq!(r.read_i64().unwrap(), 0);
            assert_eq!(r.read_varint().unwrap(), 2); // Adventure as VarInt
            assert_eq!(r.read_varint().unwrap(), 0); // OptionalVarInt(None) = 0
            assert!(!r.read_bool().unwrap());
            assert!(!r.read_bool().unwrap());
            assert!(!r.read_bool().unwrap());
            assert_eq!(r.read_varint().unwrap(), 0);
            assert_eq!(r.read_varint().unwrap(), 63);
            assert!(!r.read_bool().unwrap()); // online_mode
            assert!(!r.read_bool().unwrap()); // enforces_secure_chat
            assert!(r.is_empty());

            // Respawn VarInt gamemode
            let resp = tr
                .encode_play_clientbound(&PlayClientbound::Respawn {
                    dimension: Dimension::Nether,
                    difficulty: Difficulty::Normal,
                    gamemode: GameMode::Spectator,
                    level_type: "default".to_string(),
                })
                .unwrap();
            let mut rr = PacketReader::new(&resp[0].1);
            assert_eq!(rr.read_varint().unwrap(), 1); // Nether
            assert_eq!(rr.read_string().unwrap(), "minecraft:the_nether");
            assert_eq!(rr.read_i64().unwrap(), 0);
            assert_eq!(rr.read_varint().unwrap(), 3); // Spectator
            assert_eq!(rr.read_varint().unwrap(), 0); // OptionalVarInt(None)
            assert!(!rr.read_bool().unwrap());
            assert!(!rr.read_bool().unwrap());
            assert!(!rr.read_bool().unwrap());
            assert_eq!(rr.read_varint().unwrap(), 0);
            assert_eq!(rr.read_varint().unwrap(), 63);
            assert_eq!(rr.read_u8().unwrap(), 0x03);
            assert!(rr.is_empty());

            // SpawnPosition uses current_dimension (Nether)
            let sp = tr
                .encode_play_clientbound(&PlayClientbound::SpawnPosition {
                    location: BlockPos::new(10, 64, -5),
                })
                .unwrap();
            let mut spr = PacketReader::new(&sp[0].1);
            assert_eq!(spr.read_string().unwrap(), "minecraft:the_nether");
            assert_eq!(
                read_versioned_position(&mut spr, ProtocolVersion::V26_3).unwrap(),
                BlockPos::new(10, 64, -5)
            );
            assert_eq!(spr.read_f32().unwrap(), 0.0);
            assert_eq!(spr.read_f32().unwrap(), 0.0);
            assert!(spr.is_empty());

            // Explosion has trailing play_sound: bool(true) in 26.3
            let exp = tr
                .encode_play_clientbound(&PlayClientbound::Explosion {
                    x: 1.0,
                    y: 2.0,
                    z: 3.0,
                    radius: 4.0,
                    records: vec![(0, 1, 0), (1, 0, 0)],
                    player_vx: 0.0,
                    player_vy: 0.0,
                    player_vz: 0.0,
                })
                .unwrap();
            assert_eq!(exp[0].0, cb.explosion);
            let mut er = PacketReader::new(&exp[0].1);
            assert_eq!(er.read_f64().unwrap(), 1.0);
            assert_eq!(er.read_f64().unwrap(), 2.0);
            assert_eq!(er.read_f64().unwrap(), 3.0);
            assert_eq!(er.read_f32().unwrap(), 4.0);
            assert_eq!(er.read_i32().unwrap(), 2);
            assert!(!er.read_bool().unwrap()); // no knockback
            assert_eq!(
                er.read_varint().unwrap(),
                generated::particle_by_name(777, "explosion_emitter").unwrap()
            );
            assert_eq!(er.read_varint().unwrap(), 0);
            assert_eq!(er.read_string().unwrap(), "minecraft:entity.generic.explode");
            assert!(!er.read_bool().unwrap());
            assert_eq!(er.read_varint().unwrap(), 0); // block_particles
            assert!(er.read_bool().unwrap()); // play_sound = true!
            assert!(er.is_empty());

            // SB Punch (0x2E, 0-byte payload) -> Animation
            assert_eq!(sb.punch, 0x2E);
            assert_eq!(
                tr.decode_play_serverbound(0x2E, &[]).unwrap(),
                Some(PlayServerbound::Animation)
            );

            // SB ConfirmTeleportation (0x00) with trailing coords (x,y,z,yaw,pitch)
            tr.encode_play_clientbound(&PlayClientbound::PlayerPositionAndLook {
                x: 5.0,
                y: 70.0,
                z: -3.0,
                yaw: 90.0,
                pitch: 15.0,
                flags: 0x05, // X + Z relative
            })
            .unwrap();
            assert_eq!(tr.pending_teleport_count(), 1);
            let mut tpw = PacketWriter::new();
            tpw.write_varint(1);
            tpw.write_f64(5.0);
            tpw.write_f64(70.0);
            tpw.write_f64(-3.0);
            tpw.write_f32(90.0);
            tpw.write_f32(15.0);
            assert_eq!(
                tr.decode_play_serverbound(sb.confirm_teleportation, tpw.as_slice())
                    .unwrap(),
                None
            );
            assert_eq!(tr.pending_teleport_count(), 0);
            assert_eq!(tr.take_confirmed_teleport_id(), Some(1));
            assert_eq!(tr.take_confirmed_teleport_id(), None);

            // SB PlayerDigging 26.3: status 1 (CHANGE_DESTROY_DIRECTION) -> None, status 3 (STOP) -> 2
            let mut dw1 = PacketWriter::new();
            dw1.write_varint(1);
            write_versioned_position(&mut dw1, BlockPos::new(1, 64, 1), ProtocolVersion::V26_3);
            dw1.write_u8(1);
            dw1.write_varint(55);
            assert_eq!(
                tr.decode_play_serverbound(sb.player_digging, dw1.as_slice())
                    .unwrap(),
                None
            );
            assert_eq!(tr.take_action_sequence(), Some(55));

            let mut dw3 = PacketWriter::new();
            dw3.write_varint(3);
            write_versioned_position(&mut dw3, BlockPos::new(1, 64, 1), ProtocolVersion::V26_3);
            dw3.write_u8(1);
            dw3.write_varint(56);
            assert_eq!(
                tr.decode_play_serverbound(sb.player_digging, dw3.as_slice())
                    .unwrap(),
                Some(PlayServerbound::PlayerDigging {
                    status: 2,
                    location: BlockPos::new(1, 64, 1),
                    face: 1,
                })
            );
            assert_eq!(tr.take_action_sequence(), Some(56));
        }
    }

    #[test]
    fn v1_21_9_lp_vec3_spawn_velocity_and_avatar_metadata() {
        let ver = ProtocolVersion::V1_21_10; // 773
        let mut tr = VersionTranslator::new(ver);
        let cb = ver.clientbound_ids();

        // SpawnPlayer with current_item > 0 emits SpawnEntity (with LpVec3 BEFORE pitch/yaw/data),
        // EntityMetadata (skin_parts = 16!), and mainhand EntityEquipment!
        let sp = tr
            .encode_play_clientbound(&PlayClientbound::SpawnPlayer {
                entity_id: EntityId(20),
                player_uuid: offline_uuid("Alex"),
                x: 64,
                y: 2048,
                z: -96,
                yaw: 16,
                pitch: -8,
                current_item: 276, // diamond sword
                metadata: EntityMetadata::new()
                    .with_entity_flags(
                        crate::metadata::entity_flags::CROUCHED
                            | crate::metadata::entity_flags::EATING_DRINKING_BLOCKING,
                    )
                    .with_skin_parts(0x7F)
                    .with(4, MetadataValue::Byte(1)) // Silent -> Boolean
                    .with(17, MetadataValue::Float(4.0)) // Player absorption -> 17
                    .with(18, MetadataValue::Int(99)), // Player score -> 18
            })
            .unwrap();
        assert_eq!(sp.len(), 3);
        assert_eq!(sp[0].0, cb.spawn_object);
        assert_eq!(sp[1].0, cb.entity_metadata);
        assert_eq!(sp[2].0, cb.entity_equipment);

        // Verify SpawnEntity LpVec3 comes immediately after (x, y, z) and before (pitch, yaw, head_yaw, data)
        let mut sr = PacketReader::new(&sp[0].1);
        assert_eq!(sr.read_varint().unwrap(), 20);
        assert_eq!(sr.read_uuid().unwrap(), offline_uuid("Alex"));
        assert_eq!(
            sr.read_varint().unwrap(),
            generated::player_entity_type_id(773)
        );
        assert_eq!(sr.read_f64().unwrap(), 2.0);
        assert_eq!(sr.read_f64().unwrap(), 64.0);
        assert_eq!(sr.read_f64().unwrap(), -3.0);
        assert_eq!(read_lp_vec3(&mut sr).unwrap(), (0.0, 0.0, 0.0)); // single 0x00 byte!
        assert_eq!(sr.read_i8().unwrap(), -8); // pitch
        assert_eq!(sr.read_i8().unwrap(), 16); // yaw
        assert_eq!(sr.read_i8().unwrap(), 16); // head_yaw
        assert_eq!(sr.read_varint().unwrap(), 0); // data
        assert!(sr.is_empty());

        // Verify EntityMetadata: flags (0x10 stripped), Pose at 6 with serializer 20 = 5 (CROUCHING),
        // Silent at 4 as Boolean(true), skin_parts at 16, absorption at 17, score at 18
        let mut mr = PacketReader::new(&sp[1].1);
        assert_eq!(mr.read_varint().unwrap(), 20);
        // index 0: Byte(0x02) (0x10 stripped!)
        assert_eq!(mr.read_u8().unwrap(), 0);
        assert_eq!(mr.read_varint().unwrap(), 0);
        assert_eq!(mr.read_i8().unwrap(), 0x02);
        // index 6: Pose (serializer type 20 in 1.21.9+!) = 5 (CROUCHING)
        assert_eq!(mr.read_u8().unwrap(), 6);
        assert_eq!(mr.read_varint().unwrap(), 20);
        assert_eq!(mr.read_varint().unwrap(), 5);
        // index 8: LivingEntity active-hand Byte(0x01) translated from 1.8.9 flag 0x10!
        assert_eq!(mr.read_u8().unwrap(), 8);
        assert_eq!(mr.read_varint().unwrap(), 0);
        assert_eq!(mr.read_i8().unwrap(), 0x01);
        // index 4: Silent Boolean(true)
        assert_eq!(mr.read_u8().unwrap(), 4);
        assert_eq!(mr.read_varint().unwrap(), 8);
        assert!(mr.read_bool().unwrap());
        // index 16: skin_parts Byte(0x7F)
        assert_eq!(mr.read_u8().unwrap(), 16);
        assert_eq!(mr.read_varint().unwrap(), 0);
        assert_eq!(mr.read_i8().unwrap(), 0x7F);
        // index 17: absorption Float(4.0)
        assert_eq!(mr.read_u8().unwrap(), 17);
        assert_eq!(mr.read_varint().unwrap(), 3);
        assert_eq!(mr.read_f32().unwrap(), 4.0);
        // index 18: score VarInt(99)
        assert_eq!(mr.read_u8().unwrap(), 18);
        assert_eq!(mr.read_varint().unwrap(), 1);
        assert_eq!(mr.read_varint().unwrap(), 99);
        assert_eq!(mr.read_u8().unwrap(), 0xFF);
        assert!(mr.is_empty());

        // Verify 1.21.8 (772) uses Pose serializer 21 and skin_parts 17
        let mut tr772 = VersionTranslator::new(ProtocolVersion::V1_21_8);
        let sp772 = tr772
            .encode_play_clientbound(&PlayClientbound::SpawnPlayer {
                entity_id: EntityId(21),
                player_uuid: offline_uuid("Steve"),
                x: 0,
                y: 0,
                z: 0,
                yaw: 0,
                pitch: 0,
                current_item: 0,
                metadata: EntityMetadata::new()
                    .with_entity_flags(0x02)
                    .with_skin_parts(0x7F),
            })
            .unwrap();
        let mut mr772 = PacketReader::new(&sp772[1].1);
        assert_eq!(mr772.read_varint().unwrap(), 21);
        assert_eq!(mr772.read_u8().unwrap(), 0);
        assert_eq!(mr772.read_varint().unwrap(), 0);
        assert_eq!(mr772.read_i8().unwrap(), 0x02);
        assert_eq!(mr772.read_u8().unwrap(), 6);
        assert_eq!(mr772.read_varint().unwrap(), 21); // Pose = 21 in 766..=772!
        assert_eq!(mr772.read_varint().unwrap(), 5);
        assert_eq!(mr772.read_u8().unwrap(), 17); // skin_parts = 17 in 755..=772!
        assert_eq!(mr772.read_varint().unwrap(), 0);
        assert_eq!(mr772.read_i8().unwrap(), 0x7F);
        assert_eq!(mr772.read_u8().unwrap(), 0xFF);
        assert!(mr772.is_empty());

        // Verify SpawnObject (velocity via LpVec3) and EntityVelocity (LpVec3) in 1.21.9+
        let obj = tr
            .encode_play_clientbound(&PlayClientbound::SpawnObject {
                entity_id: EntityId(30),
                kind: crate::packets::object_type::ARROW,
                x: 32,
                y: 64,
                z: 96,
                pitch: 10,
                yaw: 20,
                data: 1,
                velocity: Some((4000, -2000, 6000)),
            })
            .unwrap();
        let mut or = PacketReader::new(&obj[0].1);
        assert_eq!(or.read_varint().unwrap(), 30);
        or.read_uuid().unwrap();
        assert_eq!(
            or.read_varint().unwrap(),
            generated::object_type_to_wire(773, 60)
        );
        assert_eq!(or.read_f64().unwrap(), 1.0);
        assert_eq!(or.read_f64().unwrap(), 2.0);
        assert_eq!(or.read_f64().unwrap(), 3.0);
        let (vx, vy, vz) = read_lp_vec3(&mut or).unwrap();
        assert!((vx - 0.5).abs() < 1e-3);
        assert!((vy + 0.25).abs() < 1e-3);
        assert!((vz - 0.75).abs() < 1e-3);
        assert_eq!(or.read_i8().unwrap(), 10);
        assert_eq!(or.read_i8().unwrap(), 20);
        assert_eq!(or.read_i8().unwrap(), 20);
        assert_eq!(or.read_varint().unwrap(), 2); // 1.9+ Arrow data = shooter_id (1) + 1 = 2
        assert!(or.is_empty());

        let vel = tr
            .encode_play_clientbound(&PlayClientbound::EntityVelocity {
                entity_id: EntityId(30),
                velocity_x: 8000,
                velocity_y: -4000,
                velocity_z: 0,
            })
            .unwrap();
        let mut vr = PacketReader::new(&vel[0].1);
        assert_eq!(vr.read_varint().unwrap(), 30);
        let (evx, evy, evz) = read_lp_vec3(&mut vr).unwrap();
        assert!(vr.is_empty());
        assert!((evx - 1.0).abs() < 1e-3);
        assert!((evy + 0.5).abs() < 1e-3);
        assert!(evz.abs() < 1e-3);

        // ArmorStand spawned via SpawnObject(kind=78) tracks rotations 11..=16 -> 16..=21 & skips unknown indices
        tr.encode_play_clientbound(&PlayClientbound::SpawnObject {
            entity_id: EntityId(40),
            kind: 78,
            x: 0,
            y: 0,
            z: 0,
            pitch: 0,
            yaw: 0,
            data: 0,
            velocity: None,
        })
        .unwrap();
        let as_meta = tr
            .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                entity_id: EntityId(40),
                metadata: EntityMetadata::new()
                    .with_armor_stand_flags(0x05)
                    .with(11, MetadataValue::Rotation(1.0, 2.0, 3.0))
                    .with(16, MetadataValue::Rotation(4.0, 5.0, 6.0))
                    .with(20, MetadataValue::Int(999)), // unknown -> safely skipped!
            })
            .unwrap();
        let mut asr = PacketReader::new(&as_meta[0].1);
        assert_eq!(asr.read_varint().unwrap(), 40);
        assert_eq!(asr.read_u8().unwrap(), 5); // Entity NoGravity = false
        assert_eq!(asr.read_varint().unwrap(), 8);
        assert!(!asr.read_bool().unwrap());
        assert_eq!(asr.read_u8().unwrap(), 15); // flags
        assert_eq!(asr.read_varint().unwrap(), 0);
        assert_eq!(asr.read_i8().unwrap(), 0x05);
        assert_eq!(asr.read_u8().unwrap(), 16); // head pose
        assert_eq!(asr.read_varint().unwrap(), 9);
        assert_eq!(asr.read_f32().unwrap(), 1.0);
        assert_eq!(asr.read_f32().unwrap(), 2.0);
        assert_eq!(asr.read_f32().unwrap(), 3.0);
        assert_eq!(asr.read_u8().unwrap(), 21); // right leg pose
        assert_eq!(asr.read_varint().unwrap(), 9);
        assert_eq!(asr.read_f32().unwrap(), 4.0);
        assert_eq!(asr.read_f32().unwrap(), 5.0);
        assert_eq!(asr.read_f32().unwrap(), 6.0);
        assert_eq!(asr.read_u8().unwrap(), 0xFF);
        assert!(asr.is_empty());
    }

    #[test]
    fn v26_1_world_clocks_and_split_attack_interact() {
        let ver = ProtocolVersion::V26_1; // 775
        let mut tr = VersionTranslator::new(ver);
        let cb = ver.clientbound_ids();
        let sb = ver.serverbound_ids();

        // TimeUpdate normal (ticking)
        let t_norm = tr
            .encode_play_clientbound(&PlayClientbound::TimeUpdate {
                world_age: 1200,
                time_of_day: 6000,
            })
            .unwrap();
        assert_eq!(t_norm[0].0, cb.time_update);
        let mut r = PacketReader::new(&t_norm[0].1);
        assert_eq!(r.read_i64().unwrap(), 1200);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_varlong().unwrap(), 6000);
        assert_eq!(r.read_f32().unwrap(), 0.0);
        assert_eq!(r.read_f32().unwrap(), 1.0);
        assert!(r.is_empty());

        // TimeUpdate frozen (negative time_of_day -> tick_rate = 0.0)
        let t_frozen = tr
            .encode_play_clientbound(&PlayClientbound::TimeUpdate {
                world_age: 1200,
                time_of_day: -6000,
            })
            .unwrap();
        let mut rf = PacketReader::new(&t_frozen[0].1);
        assert_eq!(rf.read_i64().unwrap(), 1200);
        assert_eq!(rf.read_varint().unwrap(), 1);
        assert_eq!(rf.read_varint().unwrap(), 0);
        assert_eq!(rf.read_varlong().unwrap(), 6000);
        assert_eq!(rf.read_f32().unwrap(), 0.0);
        assert_eq!(rf.read_f32().unwrap(), 0.0);
        assert!(rf.is_empty());

        // SB Attack (0x01) -> UseEntityAction::Attack
        assert_eq!(sb.attack, 0x01);
        let mut aw = PacketWriter::new();
        aw.write_varint(42);
        assert_eq!(
            tr.decode_play_serverbound(0x01, aw.as_slice()).unwrap(),
            Some(PlayServerbound::UseEntity {
                target_entity_id: EntityId(42),
                action: UseEntityAction::Attack,
            })
        );

        // SB Interact (0x1A) mainhand (0) with LpVec3 -> InteractAt
        assert_eq!(sb.use_entity, 0x1A);
        let mut iw = PacketWriter::new();
        iw.write_varint(42);
        iw.write_varint(0); // mainhand
        write_lp_vec3(&mut iw, 0.25, 1.5, -0.5);
        iw.write_bool(false);
        match tr.decode_play_serverbound(0x1A, iw.as_slice()).unwrap() {
            Some(PlayServerbound::UseEntity {
                target_entity_id,
                action:
                    UseEntityAction::InteractAt {
                        target_x,
                        target_y,
                        target_z,
                    },
            }) => {
                assert_eq!(target_entity_id, EntityId(42));
                assert!((target_x - 0.25).abs() < 1e-2);
                assert!((target_y - 1.5).abs() < 1e-2);
                assert!((target_z + 0.5).abs() < 1e-2);
            }
            other => panic!("unexpected interact decode: {other:?}"),
        }

        // SB Interact (0x1A) offhand (1) -> filtered to None
        let mut iwoff = PacketWriter::new();
        iwoff.write_varint(42);
        iwoff.write_varint(1); // offhand
        write_lp_vec3(&mut iwoff, 0.0, 0.0, 0.0);
        iwoff.write_bool(false);
        assert_eq!(
            tr.decode_play_serverbound(0x1A, iwoff.as_slice()).unwrap(),
            None
        );
    }

    #[test]
    fn entity_effect_and_remove_effect_wire_format_across_all_eras() {
        let apply = PlayClientbound::EntityEffect {
            entity_id: EntityId(7),
            effect_id: 1, // Speed
            amplifier: 2,
            duration: 600,
            hide_particles: false,
        };
        let remove = PlayClientbound::RemoveEntityEffect {
            entity_id: EntityId(7),
            effect_id: 1,
        };

        // 1.12.2 (340): i8 1-based, i8 amp, flags 0x02
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V1_12_2);
            let f = tr.encode_play_clientbound(&apply).unwrap();
            let mut r = PacketReader::new(&f[0].1);
            assert_eq!(r.read_varint().unwrap(), 7);
            assert_eq!(r.read_i8().unwrap(), 1);
            assert_eq!(r.read_i8().unwrap(), 2);
            assert_eq!(r.read_varint().unwrap(), 600);
            assert_eq!(r.read_u8().unwrap(), 0x02);
            assert!(r.is_empty());

            let rem = tr.encode_play_clientbound(&remove).unwrap();
            let mut rr = PacketReader::new(&rem[0].1);
            assert_eq!(rr.read_varint().unwrap(), 7);
            assert_eq!(rr.read_i8().unwrap(), 1);
            assert!(rr.is_empty());
        }

        // 1.18.2 (758): VarInt 1-based, i8 amp, flags 0x06, no factor_data
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V1_18_2);
            let f = tr.encode_play_clientbound(&apply).unwrap();
            let mut r = PacketReader::new(&f[0].1);
            assert_eq!(r.read_varint().unwrap(), 7);
            assert_eq!(r.read_varint().unwrap(), 1);
            assert_eq!(r.read_i8().unwrap(), 2);
            assert_eq!(r.read_varint().unwrap(), 600);
            assert_eq!(r.read_u8().unwrap(), 0x06);
            assert!(r.is_empty());
        }

        // 1.20.2 (764) & 1.20.4 (765): VarInt 0-based (Speed=0!), i8 amp, flags 0x06, factor_data bool(false)
        for ver in [ProtocolVersion::V1_20_2, ProtocolVersion::V1_20_4] {
            let mut tr = VersionTranslator::new(ver);
            let f = tr.encode_play_clientbound(&apply).unwrap();
            let mut r = PacketReader::new(&f[0].1);
            assert_eq!(r.read_varint().unwrap(), 7);
            assert_eq!(r.read_varint().unwrap(), 0); // 0-based since 1.20.2!
            assert_eq!(r.read_i8().unwrap(), 2);
            assert_eq!(r.read_varint().unwrap(), 600);
            assert_eq!(r.read_u8().unwrap(), 0x06);
            assert!(!r.read_bool().unwrap()); // factor_data
            assert!(r.is_empty());

            let rem = tr.encode_play_clientbound(&remove).unwrap();
            let mut rr = PacketReader::new(&rem[0].1);
            assert_eq!(rr.read_varint().unwrap(), 7);
            assert_eq!(rr.read_varint().unwrap(), 0);
            assert!(rr.is_empty());
        }

        // 1.20.6 (766) & 26.3 (777): VarInt 0-based, VarInt amp, flags 0x06, NO factor_data
        for ver in [ProtocolVersion::V1_20_6, ProtocolVersion::V26_3] {
            let mut tr = VersionTranslator::new(ver);
            let f = tr.encode_play_clientbound(&apply).unwrap();
            let mut r = PacketReader::new(&f[0].1);
            assert_eq!(r.read_varint().unwrap(), 7);
            assert_eq!(r.read_varint().unwrap(), 0);
            assert_eq!(r.read_varint().unwrap(), 2); // VarInt amp!
            assert_eq!(r.read_varint().unwrap(), 600);
            assert_eq!(r.read_u8().unwrap(), 0x06);
            assert!(r.is_empty());
        }
    }

    #[test]
    fn particle_coords_always_show_blockcrack_and_spell_options() {
        // 1.14.4 (498): f32 coords; 1.15 (573): f64 coords
        let red_wool_crack = PlayClientbound::Particle {
            particle_id: 37, // blockcrack
            long_distance: true,
            x: 1.5,
            y: 64.5,
            z: -2.5,
            offset_x: 0.1,
            offset_y: 0.2,
            offset_z: 0.3,
            particle_data: 0.5,
            count: 5,
            data: vec![35 | (14 << 12)], // red wool (id=35, meta=14)
        };

        {
            let mut tr14 = VersionTranslator::new(ProtocolVersion::V1_14_4);
            let f14 = tr14.encode_play_clientbound(&red_wool_crack).unwrap();
            let mut r = PacketReader::new(&f14[0].1);
            assert_eq!(r.read_i32().unwrap(), generated::particle_to_wire(498, 37));
            assert!(r.read_bool().unwrap());
            assert_eq!(r.read_f32().unwrap(), 1.5);
            assert_eq!(r.read_f32().unwrap(), 64.5);
            assert_eq!(r.read_f32().unwrap(), -2.5);
            let _ = (r.read_f32().unwrap(), r.read_f32().unwrap(), r.read_f32().unwrap(), r.read_f32().unwrap());
            assert_eq!(r.read_i32().unwrap(), 5);
            assert_eq!(
                r.read_varint().unwrap(),
                translate_block_state(BlockState::new(35, 14), ProtocolVersion::V1_14_4)
            );
            assert!(r.is_empty());
        }

        {
            let mut tr15 = VersionTranslator::new(ProtocolVersion::V1_15);
            let f15 = tr15.encode_play_clientbound(&red_wool_crack).unwrap();
            let mut r = PacketReader::new(&f15[0].1);
            assert_eq!(r.read_i32().unwrap(), generated::particle_to_wire(573, 37));
            assert!(r.read_bool().unwrap());
            assert_eq!(r.read_f64().unwrap(), 1.5);
            assert_eq!(r.read_f64().unwrap(), 64.5);
            assert_eq!(r.read_f64().unwrap(), -2.5);
            let _ = (r.read_f32().unwrap(), r.read_f32().unwrap(), r.read_f32().unwrap(), r.read_f32().unwrap());
            assert_eq!(r.read_i32().unwrap(), 5);
            assert_eq!(
                r.read_varint().unwrap(),
                translate_block_state(BlockState::new(35, 14), ProtocolVersion::V1_15)
            );
            assert!(r.is_empty());
        }

        // 1.21.3 (768) omits always_show vs 1.21.4 (769) includes always_show
        for ver in [ProtocolVersion::V1_21_3, ProtocolVersion::V1_21_4] {
            let mut tr = VersionTranslator::new(ver);
            let f = tr.encode_play_clientbound(&red_wool_crack).unwrap();
            let mut r = PacketReader::new(&f[0].1);
            assert!(r.read_bool().unwrap()); // long_distance
            if ver.protocol >= 769 {
                assert!(!r.read_bool().unwrap()); // always_show (1.21.4+ ONLY!)
            }
            assert_eq!(r.read_f64().unwrap(), 1.5);
            assert_eq!(r.read_f64().unwrap(), 64.5);
            assert_eq!(r.read_f64().unwrap(), -2.5);
            let _ = (r.read_f32().unwrap(), r.read_f32().unwrap(), r.read_f32().unwrap(), r.read_f32().unwrap());
            assert_eq!(r.read_i32().unwrap(), 5);
            assert_eq!(r.read_varint().unwrap(), generated::particle_to_wire(ver.protocol, 37));
            assert_eq!(
                r.read_varint().unwrap(),
                translate_block_state(BlockState::new(35, 14), ver)
            );
            assert!(r.is_empty());
        }

        // 1.21.9+ (773): effect (13) writes SpellParticleOption (color: i32, power: f32)
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V1_21_10);
            let f = tr
                .encode_play_clientbound(&PlayClientbound::Particle {
                    particle_id: 13,
                    long_distance: false,
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    offset_x: 0.0,
                    offset_y: 0.0,
                    offset_z: 0.0,
                    particle_data: 0.0,
                    count: 1,
                    data: vec![],
                })
                .unwrap();
            let mut r = PacketReader::new(&f[0].1);
            assert!(!r.read_bool().unwrap());
            assert!(!r.read_bool().unwrap());
            let _ = (r.read_f64().unwrap(), r.read_f64().unwrap(), r.read_f64().unwrap());
            let _ = (r.read_f32().unwrap(), r.read_f32().unwrap(), r.read_f32().unwrap(), r.read_f32().unwrap());
            assert_eq!(r.read_i32().unwrap(), 1);
            assert_eq!(r.read_varint().unwrap(), generated::particle_to_wire(773, 13));
            assert_eq!(r.read_i32().unwrap(), -1); // color
            assert_eq!(r.read_f32().unwrap(), 1.0); // power
            assert!(r.is_empty());
        }
    }

    #[test]
    fn offhand_filtering_untrusted_slot_tab_complete_login_and_modern_packets() {
        // 1. Offhand filtering on 1.9..=1.21.11 UseEntity & Animation + 1.16+ sneaking byte
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V1_21_4);
            let sb = ProtocolVersion::V1_21_4.serverbound_ids();

            // Offhand Interact -> None
            let mut w = PacketWriter::new();
            w.write_varint(10);
            w.write_varint(0);
            w.write_varint(1); // offhand
            w.write_bool(true); // sneaking
            assert_eq!(tr.decode_play_serverbound(sb.use_entity, w.as_slice()).unwrap(), None);

            // Mainhand Interact -> Some(Interact)
            let mut wm = PacketWriter::new();
            wm.write_varint(10);
            wm.write_varint(0);
            wm.write_varint(0); // mainhand
            wm.write_bool(false);
            assert_eq!(
                tr.decode_play_serverbound(sb.use_entity, wm.as_slice()).unwrap(),
                Some(PlayServerbound::UseEntity {
                    target_entity_id: EntityId(10),
                    action: UseEntityAction::Interact,
                })
            );

            // Offhand Animation -> None; Mainhand Animation -> Some(Animation)
            assert_eq!(tr.decode_play_serverbound(sb.animation, &[1]).unwrap(), None);
            assert_eq!(
                tr.decode_play_serverbound(sb.animation, &[0]).unwrap(),
                Some(PlayServerbound::Animation)
            );

            // 1.21.4 (769) PlayerInput on foot does NOT duplicate sneak or emit SteerVehicle
            tr.encode_play_clientbound(&PlayClientbound::JoinGame {
                entity_id: EntityId(1),
                gamemode: GameMode::Survival,
                hardcore: false,
                dimension: Dimension::Overworld,
                difficulty: Difficulty::Normal,
                max_players: 20,
                level_type: "default".to_string(),
                reduced_debug_info: false,
            })
            .unwrap();
            assert_eq!(tr.decode_play_serverbound(sb.steer_vehicle, &[0x20]).unwrap(), None);
            assert_eq!(tr.decode_play_serverbound(sb.steer_vehicle, &[0x01]).unwrap(), None);

            // PingRequest -> take_pending_pong_payload + PongResponse + ChunkBatch + SetCenterChunk
            let mut pr = PacketWriter::new();
            pr.write_i64(987_654_321);
            assert_eq!(tr.decode_play_serverbound(sb.ping_request, pr.as_slice()).unwrap(), None);
            assert_eq!(tr.take_pending_pong_payload(), Some(987_654_321));
            assert_eq!(tr.take_pending_pong_payload(), None);

            let cb = ProtocolVersion::V1_21_4.clientbound_ids();
            let pong = tr
                .encode_play_clientbound(&PlayClientbound::PongResponse { payload: 987_654_321 })
                .unwrap();
            assert_eq!(pong[0].0, cb.pong_response);
            assert_eq!(pong[0].1, 987_654_321i64.to_be_bytes().to_vec());

            let center = tr
                .encode_play_clientbound(&PlayClientbound::SetCenterChunk { chunk_x: 2, chunk_z: -4 })
                .unwrap();
            assert_eq!(center[0].0, cb.set_center_chunk);

            let bstart = tr.encode_play_clientbound(&PlayClientbound::ChunkBatchStart).unwrap();
            assert_eq!(bstart[0].0, cb.chunk_batch_start);
            assert!(bstart[0].1.is_empty());

            let bfin = tr
                .encode_play_clientbound(&PlayClientbound::ChunkBatchFinished { batch_size: 9 })
                .unwrap();
            assert_eq!(bfin[0].0, cb.chunk_batch_finished);

            // Animation(1) -> hurt_animation on >= 762
            let hurt = tr
                .encode_play_clientbound(&PlayClientbound::Animation {
                    entity_id: EntityId(5),
                    animation: 1,
                })
                .unwrap();
            assert_eq!(hurt[0].0, cb.hurt_animation);

            // PlayerInfoUpdate includes UPDATE_HAT (0x80) on >= 769
            let add_p = tr
                .encode_play_clientbound(&PlayClientbound::PlayerListItem(
                    PlayerListAction::AddPlayer(vec![crate::packets::PlayerListAddEntry {
                        profile: a05777mc_types::GameProfile::new(offline_uuid("Hat"), "Hat"),
                        gamemode: GameMode::Survival,
                        ping: 10,
                        display_name: None,
                    }]),
                ))
                .unwrap();
            assert_ne!(add_p[0].1[0] & 0x80, 0);
            assert_eq!(*add_p[0].1.last().unwrap(), 1); // show_hat = true

            // PlayerPositionAndLook 1.21.2+ mirrors relative xyz flags into delta bits 5..=7
            let tp = tr
                .encode_play_clientbound(&PlayClientbound::PlayerPositionAndLook {
                    x: 1.0,
                    y: 2.0,
                    z: 3.0,
                    yaw: 0.0,
                    pitch: 0.0,
                    flags: 0x05, // X + Z relative
                })
                .unwrap();
            let mut tpr = PacketReader::new(&tp[0].1);
            tpr.read_varint().unwrap();
            for _ in 0..6 {
                tpr.read_f64().unwrap();
            }
            for _ in 0..2 {
                tpr.read_f32().unwrap();
            }
            assert_eq!(tpr.read_i32().unwrap(), 0x05 | (0x05 << 5));
        }

        // 2. 1.21.5+ CreativeInventoryAction UntrustedSlot with unknown length-prefixed component
        {
            let ver = ProtocolVersion::V1_21_5;
            let mut tr = VersionTranslator::new(ver);
            let sb = ver.serverbound_ids();
            let mut w = PacketWriter::new();
            w.write_i16(36); // slot
            w.write_varint(1); // count
            w.write_varint(crate::multiversion::items::translate_item_id(276, 0, ver)); // diamond sword
            w.write_varint(1); // 1 added component
            w.write_varint(0); // 0 removed
            w.write_varint(9999); // unknown future component ID
            w.write_varint(4); // length-prefixed payload (4 bytes)
            w.write_bytes(&[0xDE, 0xAD, 0xBE, 0xEF]);
            let decoded = tr
                .decode_play_serverbound(sb.creative_inventory_action, w.as_slice())
                .unwrap()
                .unwrap();
            match decoded {
                PlayServerbound::CreativeInventoryAction { slot, clicked_item } => {
                    assert_eq!(slot, 36);
                    assert_eq!(clicked_item.unwrap().item_id, 276);
                }
                other => panic!("unexpected: {other:?}"),
            }
        }

        // 3. TabComplete tx_id & span echo + WindowItems offhand padding & carried_item tracking
        {
            let ver = ProtocolVersion::V1_21_4;
            let mut tr = VersionTranslator::new(ver);
            let sb = ver.serverbound_ids();
            let mut tw = PacketWriter::new();
            tw.write_varint(77);
            tw.write_string("/gamemode sur");
            let req = tr.decode_play_serverbound(sb.tab_complete, tw.as_slice()).unwrap().unwrap();
            assert_eq!(
                req,
                PlayServerbound::TabComplete {
                    text: "/gamemode sur".to_string(),
                    looked_at_block: None,
                }
            );
            let resp = tr
                .encode_play_clientbound(&PlayClientbound::TabComplete {
                    matches: vec!["survival".to_string()],
                })
                .unwrap();
            let mut trr = PacketReader::new(&resp[0].1);
            assert_eq!(trr.read_varint().unwrap(), 77); // echoed tx_id
            assert_eq!(trr.read_varint().unwrap(), 10); // start of "sur"
            assert_eq!(trr.read_varint().unwrap(), 3); // length of "sur"
            assert_eq!(trr.read_varint().unwrap(), 1);
            assert_eq!(trr.read_string().unwrap(), "survival");
            assert!(!trr.read_bool().unwrap());
            assert!(trr.is_empty());

            // SetSlot(-1, -1) tracks carried_item without incrementing window_state_id on >= 768
            let state_before = tr.window_state_id();
            tr.encode_play_clientbound(&PlayClientbound::SetSlot {
                window_id: -1,
                slot: -1,
                item: Some(ItemStack::new(264, 3, 0)),
            })
            .unwrap();
            assert_eq!(tr.window_state_id(), state_before);

            // WindowItems(window=0, 45 slots) pads to 46 slots + writes carried diamond (count=3)
            let wi = tr
                .encode_play_clientbound(&PlayClientbound::WindowItems {
                    window_id: 0,
                    slots: vec![None; 45],
                })
                .unwrap();
            let mut wir = PacketReader::new(&wi[0].1);
            assert_eq!(wir.read_varint().unwrap(), 0);
            assert_eq!(wir.read_varint().unwrap(), state_before + 1);
            assert_eq!(wir.read_varint().unwrap(), 46); // padded offhand slot!
            for _ in 0..46 {
                assert!(decode_slot(&mut wir, ver).unwrap().is_none());
            }
            let carried = decode_slot(&mut wir, ver).unwrap().unwrap();
            assert_eq!(carried.item_id, 264);
            assert_eq!(carried.count, 3);
            assert!(wir.is_empty());
        }

        // 4. LoginStart 16-char bound, 1.19.2 SignedSalt, & SoundEffect 1.12 vs 1.13
        {
            let tr760 = VersionTranslator::new(ProtocolVersion::V1_19_2);
            let mut bad_name = PacketWriter::new();
            bad_name.write_string("ThisUsernameIsWayTooLong123");
            bad_name.write_bool(false);
            bad_name.write_bool(false);
            assert!(tr760.decode_login_start(0x00, bad_name.as_slice()).is_err());

            // 1.19.2 EncryptionResponse SignedSalt (has_token == false)
            let mut ew = PacketWriter::new();
            ew.write_byte_array(&[1, 2, 3]);
            ew.write_bool(false);
            ew.write_i64(42_000);
            ew.write_byte_array(&[9, 8, 7]);
            let (secret, challenge) = tr760
                .decode_encryption_response_full(0x01, ew.as_slice())
                .unwrap();
            assert_eq!(secret, vec![1, 2, 3]);
            assert_eq!(
                challenge,
                EncryptionVerifyChallenge::SignedSalt {
                    salt: 42_000,
                    signature: vec![9, 8, 7],
                }
            );

            // SoundEffect version gating: 1.12.2 vs 1.13.2
            let dragon_sound = PlayClientbound::SoundEffect {
                sound_name: "mob.enderdragon.growl".to_string(),
                effect_x: 0,
                effect_y: 0,
                effect_z: 0,
                volume: 1.0,
                pitch: 63,
            };
            let mut tr12 = VersionTranslator::new(ProtocolVersion::V1_12_2);
            let s12 = tr12.encode_play_clientbound(&dragon_sound).unwrap();
            assert_eq!(
                PacketReader::new(&s12[0].1).read_string().unwrap(),
                "minecraft:entity.enderdragon.growl"
            );
            let mut tr13 = VersionTranslator::new(ProtocolVersion::V1_13_2);
            let s13 = tr13.encode_play_clientbound(&dragon_sound).unwrap();
            assert_eq!(
                PacketReader::new(&s13[0].1).read_string().unwrap(),
                "minecraft:entity.ender_dragon.growl"
            );

            // EntityProperties: 1.16 maps camelCase -> minecraft:generic.*, 1.20.5+ filters unknown
            let mut tr16 = VersionTranslator::new(ProtocolVersion::V1_16_4);
            let ep16 = tr16
                .encode_play_clientbound(&PlayClientbound::EntityProperties {
                    entity_id: EntityId(1),
                    properties: vec![crate::packets::EntityProperty {
                        key: "generic.maxHealth".to_string(),
                        value: 20.0,
                        modifiers: vec![],
                    }],
                })
                .unwrap();
            let mut r16 = PacketReader::new(&ep16[0].1);
            assert_eq!(r16.read_varint().unwrap(), 1);
            assert_eq!(r16.read_i32().unwrap(), 1);
            assert_eq!(r16.read_string().unwrap(), "minecraft:generic.max_health");

            let mut tr206 = VersionTranslator::new(ProtocolVersion::V1_20_6);
            let ep206 = tr206
                .encode_play_clientbound(&PlayClientbound::EntityProperties {
                    entity_id: EntityId(1),
                    properties: vec![
                        crate::packets::EntityProperty {
                            key: "custom.nonexistent_attr".to_string(),
                            value: 1.0,
                            modifiers: vec![],
                        },
                        crate::packets::EntityProperty {
                            key: "generic.maxHealth".to_string(),
                            value: 20.0,
                            modifiers: vec![],
                        },
                    ],
                })
                .unwrap();
            let mut r206 = PacketReader::new(&ep206[0].1);
            assert_eq!(r206.read_varint().unwrap(), 1);
            assert_eq!(r206.read_varint().unwrap(), 1); // filtered out unknown!
            assert_eq!(
                r206.read_varint().unwrap(),
                generated::attribute_name_to_id(766, "max_health").unwrap()
            );
        }
    }

    #[test]
    fn real_client_play_fixes_pose_skin_parts_tags_teams_26_2_and_26_3_packets() {
        // 1. modern_pose_type_id across 1.14..=26.3 (1.19..=1.19.2 = 18, 1.19.3 = 19, 1.19.4..=1.20.4 = 20, 1.20.5..=1.21.8 = 21, 1.21.9+ = 20)
        for (ver, expected_pose_type) in [
            (ProtocolVersion::V1_14_4, 18),
            (ProtocolVersion::V1_18_2, 18),
            (ProtocolVersion::V1_19, 18),
            (ProtocolVersion::V1_19_2, 18),
            (ProtocolVersion::V1_19_3, 19),
            (ProtocolVersion::V1_19_4, 20),
            (ProtocolVersion::V1_20_4, 20),
            (ProtocolVersion::V1_20_6, 21),
            (ProtocolVersion::V1_21_8, 21),
            (ProtocolVersion::V1_21_10, 20),
            (ProtocolVersion::V26_3, 20),
        ] {
            let mut tr = VersionTranslator::new(ver);
            // Pose is emitted ONLY for Player entities on 1.14+; spawn EntityId(50) as a Player.
            tr.encode_play_clientbound(&PlayClientbound::SpawnPlayer {
                entity_id: EntityId(50),
                player_uuid: offline_uuid("PoseTester"),
                x: 0,
                y: 0,
                z: 0,
                yaw: 0,
                pitch: 0,
                current_item: 0,
                metadata: EntityMetadata::new(),
            })
            .unwrap();
            let meta = tr
                .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                    entity_id: EntityId(50),
                    metadata: EntityMetadata::new().with(0, MetadataValue::Byte(0x02)),
                })
                .unwrap();
            let mut r = PacketReader::new(&meta[0].1);
            assert_eq!(r.read_varint().unwrap(), 50);
            assert_eq!(r.read_u8().unwrap(), 0); // flags
            assert_eq!(r.read_varint().unwrap(), 0);
            assert_eq!(r.read_i8().unwrap(), 0x02);
            assert_eq!(r.read_u8().unwrap(), 6); // pose index
            assert_eq!(
                r.read_varint().unwrap(),
                expected_pose_type,
                "pose type ID mismatch for {ver}"
            );
            assert_eq!(r.read_varint().unwrap(), 5); // CROUCHING
            assert_eq!(r.read_u8().unwrap(), 0xFF);
            assert!(r.is_empty());
        }

        // 2. EntityMetadata index 10 (skin_parts) emitted ONLY for Player, NEVER for Other!
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V1_21_4);
            // Unknown/Other entity (id=777, not spawned as Player)
            let other_meta = tr
                .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                    entity_id: EntityId(777),
                    metadata: EntityMetadata::new().with(10, MetadataValue::Byte(0x7F)),
                })
                .unwrap();
            let mut r = PacketReader::new(&other_meta[0].1);
            assert_eq!(r.read_varint().unwrap(), 777);
            assert_eq!(r.read_u8().unwrap(), 0xFF); // index 10 MUST be skipped for Other!
            assert!(r.is_empty());

            // Spawned as Player -> emits skin_parts at index 17!
            tr.encode_play_clientbound(&PlayClientbound::SpawnPlayer {
                entity_id: EntityId(778),
                player_uuid: offline_uuid("SkinPlayer"),
                x: 0,
                y: 0,
                z: 0,
                yaw: 0,
                pitch: 0,
                current_item: 0,
                metadata: EntityMetadata::new(),
            })
            .unwrap();
            let player_meta = tr
                .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                    entity_id: EntityId(778),
                    metadata: EntityMetadata::new().with(10, MetadataValue::Byte(0x7F)),
                })
                .unwrap();
            let mut rp = PacketReader::new(&player_meta[0].1);
            assert_eq!(rp.read_varint().unwrap(), 778);
            assert_eq!(rp.read_u8().unwrap(), 17);
            assert_eq!(rp.read_varint().unwrap(), 0);
            assert_eq!(rp.read_i8().unwrap(), 0x7F);
            assert_eq!(rp.read_u8().unwrap(), 0xFF);
            assert!(rp.is_empty());
        }

        // 3. PlayClientbound::UpdateTags routing: no-op on <393 and >=764, emitted on 393..=763!
        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_20_2,
            ProtocolVersion::V26_3,
        ] {
            let mut tr = VersionTranslator::new(ver);
            assert!(
                tr.encode_play_clientbound(&PlayClientbound::UpdateTags)
                    .unwrap()
                    .is_empty(),
                "UpdateTags must be no-op in Play for {ver}"
            );
        }
        for ver in [
            ProtocolVersion::V1_13_2,
            ProtocolVersion::V1_14_4,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_17_1,
            ProtocolVersion::V1_20,
        ] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr.encode_play_clientbound(&PlayClientbound::UpdateTags).unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].0, ver.clientbound_ids().update_tags);
            assert!(!frames[0].1.is_empty());
        }

        // 4. 26.2+ (>= 776) Teams wire order: display_name, prefix, suffix, vis(VarInt), collision(VarInt), color(BOOL_OPTIONAL_VAR_INT), flags(i8)
        for ver in [ProtocolVersion::V26_2, ProtocolVersion::V26_3] {
            let mut tr = VersionTranslator::new(ver);
            // Case A: valid color 12 (red)
            let team_colored = tr
                .encode_play_clientbound(&PlayClientbound::Teams {
                    team_name: "red".to_string(),
                    mode: TeamMode::Create {
                        display_name: "Red".to_string(),
                        prefix: "[R] ".to_string(),
                        suffix: " !".to_string(),
                        friendly_fire: 3,
                        name_tag_visibility: "hideForOtherTeams".to_string(),
                        color: 12,
                        players: vec!["Steve".to_string()],
                    },
                })
                .unwrap();
            let mut r = PacketReader::new(&team_colored[0].1);
            assert_eq!(r.read_string().unwrap(), "red");
            assert_eq!(r.read_i8().unwrap(), 0); // mode Create
            let _disp = crate::multiversion::nbt_text::read_text_component(&mut r, ver).unwrap();
            let _pref = crate::multiversion::nbt_text::read_text_component(&mut r, ver).unwrap();
            let _suff = crate::multiversion::nbt_text::read_text_component(&mut r, ver).unwrap();
            assert_eq!(r.read_varint().unwrap(), 2); // hideForOtherTeams
            assert_eq!(r.read_varint().unwrap(), 0); // CollisionRule::Always
            assert!(r.read_bool().unwrap()); // has_color = true
            assert_eq!(r.read_varint().unwrap(), 12); // color = 12
            assert_eq!(r.read_i8().unwrap(), 3); // friendly_flags
            assert_eq!(r.read_varint().unwrap(), 1);
            assert_eq!(r.read_string().unwrap(), "Steve");
            assert!(r.is_empty());

            // Case B: reset/non-color (21 or -1) -> has_color = false (no VarInt color)
            let team_reset = tr
                .encode_play_clientbound(&PlayClientbound::Teams {
                    team_name: "plain".to_string(),
                    mode: TeamMode::UpdateInfo {
                        display_name: "Plain".to_string(),
                        prefix: String::new(),
                        suffix: String::new(),
                        friendly_fire: 1,
                        name_tag_visibility: "always".to_string(),
                        color: 21,
                    },
                })
                .unwrap();
            let mut rr = PacketReader::new(&team_reset[0].1);
            assert_eq!(rr.read_string().unwrap(), "plain");
            assert_eq!(rr.read_i8().unwrap(), 2); // mode UpdateInfo
            let _ = crate::multiversion::nbt_text::read_text_component(&mut rr, ver).unwrap();
            let _ = crate::multiversion::nbt_text::read_text_component(&mut rr, ver).unwrap();
            let _ = crate::multiversion::nbt_text::read_text_component(&mut rr, ver).unwrap();
            assert_eq!(rr.read_varint().unwrap(), 0); // always
            assert_eq!(rr.read_varint().unwrap(), 0); // CollisionRule::Always
            assert!(!rr.read_bool().unwrap()); // has_color = false!
            assert_eq!(rr.read_i8().unwrap(), 1); // friendly_flags
            assert!(rr.is_empty());
        }

        // 5. 26.3+ (>= 777) Entity movement packets: RelativeMove, LookAndRelativeMove, Look, Teleport
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V26_3);
            let cb = ProtocolVersion::V26_3.clientbound_ids();

            let rel = tr
                .encode_play_clientbound(&PlayClientbound::EntityRelativeMove {
                    entity_id: EntityId(10),
                    delta_x: 4,
                    delta_y: -2,
                    delta_z: 8,
                    on_ground: true,
                })
                .unwrap();
            assert_eq!(rel[0].0, cb.entity_relative_move);
            let mut r = PacketReader::new(&rel[0].1);
            assert_eq!(r.read_varint().unwrap(), 10);
            assert_eq!(r.read_varint().unwrap(), 3); // (on_ground=1) | SINGLE_STEP(2)
            assert_eq!(r.read_varint().unwrap(), 3); // interpolation_steps
            assert_eq!(r.read_i16().unwrap(), 4 * 128);
            assert_eq!(r.read_i16().unwrap(), -2 * 128);
            assert_eq!(r.read_i16().unwrap(), 8 * 128);
            assert!(r.is_empty());

            let look_rel = tr
                .encode_play_clientbound(&PlayClientbound::EntityLookAndRelativeMove {
                    entity_id: EntityId(11),
                    delta_x: 1,
                    delta_y: 2,
                    delta_z: 3,
                    yaw: 64,
                    pitch: -32,
                    on_ground: false,
                })
                .unwrap();
            assert_eq!(look_rel[0].0, cb.entity_look_and_relative_move);
            let mut rlr = PacketReader::new(&look_rel[0].1);
            assert_eq!(rlr.read_varint().unwrap(), 11);
            assert_eq!(rlr.read_varint().unwrap(), 2); // (on_ground=0) | SINGLE_STEP(2)
            assert_eq!(rlr.read_varint().unwrap(), 3); // interpolation_steps
            assert_eq!(rlr.read_i16().unwrap(), 128);
            assert_eq!(rlr.read_i16().unwrap(), 256);
            assert_eq!(rlr.read_i16().unwrap(), 384);
            assert_eq!(rlr.read_i8().unwrap(), 64);
            assert_eq!(rlr.read_i8().unwrap(), -32);
            assert!(rlr.is_empty());

            let look = tr
                .encode_play_clientbound(&PlayClientbound::EntityLook {
                    entity_id: EntityId(12),
                    yaw: 30,
                    pitch: -15,
                    on_ground: true,
                })
                .unwrap();
            assert_eq!(look[0].0, cb.entity_look);
            let mut rl = PacketReader::new(&look[0].1);
            assert_eq!(rl.read_varint().unwrap(), 12);
            assert!(rl.read_bool().unwrap()); // on_ground BEFORE yaw/pitch!
            assert_eq!(rl.read_i8().unwrap(), 30);
            assert_eq!(rl.read_i8().unwrap(), -15);
            assert!(rl.is_empty());

            let tp = tr
                .encode_play_clientbound(&PlayClientbound::EntityTeleport {
                    entity_id: EntityId(13),
                    x: 320,
                    y: 2048,
                    z: -640,
                    yaw: 64,
                    pitch: 32,
                    on_ground: true,
                })
                .unwrap();
            assert_eq!(tp[0].0, cb.entity_position_sync);
            let mut rt = PacketReader::new(&tp[0].1);
            assert_eq!(rt.read_varint().unwrap(), 13);
            assert_eq!(rt.read_varint().unwrap(), 1); // stepped
            assert_eq!(rt.read_varint().unwrap(), 1); // 1 step
            assert_eq!(rt.read_f64().unwrap(), 10.0);
            assert_eq!(rt.read_f64().unwrap(), 64.0);
            assert_eq!(rt.read_f64().unwrap(), -20.0);
            assert_eq!(rt.read_varint().unwrap(), 3); // interpolation_steps
            assert_eq!(rt.read_f32().unwrap(), 90.0);
            assert_eq!(rt.read_f32().unwrap(), 45.0);
            assert!(rt.read_bool().unwrap()); // on_ground
            assert!(rt.is_empty());
        }

        // 6. 26.3+ (>= 777) Particle (particle + options FIRST, 3x max_speed, VarInt count, randomization_type=0)
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V26_3);
            let cb = ProtocolVersion::V26_3.clientbound_ids();
            let pkt = tr
                .encode_play_clientbound(&PlayClientbound::Particle {
                    particle_id: 37, // blockcrack
                    long_distance: true,
                    x: 1.5,
                    y: 64.5,
                    z: -2.5,
                    offset_x: 0.1,
                    offset_y: 0.2,
                    offset_z: 0.3,
                    particle_data: 0.5,
                    count: 7,
                    data: vec![35 | (14 << 12)],
                })
                .unwrap();
            assert_eq!(pkt[0].0, cb.particle);
            let mut r = PacketReader::new(&pkt[0].1);
            assert_eq!(r.read_varint().unwrap(), generated::particle_to_wire(777, 37));
            assert_eq!(
                r.read_varint().unwrap(),
                translate_block_state(BlockState::new(35, 14), ProtocolVersion::V26_3)
            );
            assert!(r.read_bool().unwrap()); // override_limiter
            assert!(!r.read_bool().unwrap()); // always_show
            assert_eq!(r.read_f64().unwrap(), 1.5);
            assert_eq!(r.read_f64().unwrap(), 64.5);
            assert_eq!(r.read_f64().unwrap(), -2.5);
            assert_eq!(r.read_f32().unwrap(), 0.1);
            assert_eq!(r.read_f32().unwrap(), 0.2);
            assert_eq!(r.read_f32().unwrap(), 0.3);
            assert_eq!(r.read_f32().unwrap(), 0.5); // max_x_speed
            assert_eq!(r.read_f32().unwrap(), 0.5); // max_y_speed
            assert_eq!(r.read_f32().unwrap(), 0.5); // max_z_speed
            assert_eq!(r.read_varint().unwrap(), 7); // VarInt count!
            assert_eq!(r.read_varint().unwrap(), 0); // randomization_type
            assert!(r.is_empty());
        }

        // 7. 26.3+ (>= 777) Animation -> SWING_ANIMATION (0x7B) for 0/3, hurt_animation for 1, remapped ANIMATE for 2/4/5
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V26_3);
            let cb = ProtocolVersion::V26_3.clientbound_ids();

            // Mainhand swing (0) -> 0x7B (entity_id, hand=0, type=1 whack, duration=6)
            let sw0 = tr
                .encode_play_clientbound(&PlayClientbound::Animation {
                    entity_id: EntityId(42),
                    animation: 0,
                })
                .unwrap();
            assert_eq!(sw0.len(), 1);
            assert_eq!(sw0[0].0, 0x7B);
            assert_eq!(sw0[0].0, cb.swing_animation);
            let mut r0 = PacketReader::new(&sw0[0].1);
            assert_eq!(r0.read_varint().unwrap(), 42);
            assert_eq!(r0.read_varint().unwrap(), 0); // MAIN_HAND
            assert_eq!(r0.read_varint().unwrap(), 1); // whack
            assert_eq!(r0.read_varint().unwrap(), 6); // duration
            assert!(r0.is_empty());

            // Offhand swing (3) -> 0x7B (hand=1)
            let sw3 = tr
                .encode_play_clientbound(&PlayClientbound::Animation {
                    entity_id: EntityId(42),
                    animation: 3,
                })
                .unwrap();
            assert_eq!(sw3[0].0, 0x7B);
            let mut r3 = PacketReader::new(&sw3[0].1);
            assert_eq!(r3.read_varint().unwrap(), 42);
            assert_eq!(r3.read_varint().unwrap(), 1); // OFF_HAND
            assert_eq!(r3.read_varint().unwrap(), 1); // whack
            assert_eq!(r3.read_varint().unwrap(), 6); // duration
            assert!(r3.is_empty());

            // Hurt (1) -> hurt_animation
            let h = tr
                .encode_play_clientbound(&PlayClientbound::Animation {
                    entity_id: EntityId(42),
                    animation: 1,
                })
                .unwrap();
            assert_eq!(h[0].0, cb.hurt_animation);

            // Wake up (2 -> 0), Crit (4 -> 1), Magic crit (5 -> 2)
            for (in_anim, out_action) in [(2u8, 0u8), (4, 1), (5, 2)] {
                let f = tr
                    .encode_play_clientbound(&PlayClientbound::Animation {
                        entity_id: EntityId(42),
                        animation: in_anim,
                    })
                    .unwrap();
                assert_eq!(f[0].0, cb.animation);
                let mut rf = PacketReader::new(&f[0].1);
                assert_eq!(rf.read_varint().unwrap(), 42);
                assert_eq!(rf.read_u8().unwrap(), out_action);
                assert!(rf.is_empty());
            }

            // Unknown animation (99) cancelled cleanly on 26.3+
            assert!(tr
                .encode_play_clientbound(&PlayClientbound::Animation {
                    entity_id: EntityId(42),
                    animation: 99,
                })
                .unwrap()
                .is_empty());
        }
    }

    #[test]
    fn decode_hashed_stack_rejects_excessive_component_counts() {
        for (added, removed) in [(513, 0), (0, 513)] {
            let mut w = PacketWriter::new();
            w.write_bool(true);
            w.write_varint(1); // item_id
            w.write_varint(1); // count
            w.write_varint(added);
            if added == 0 {
                w.write_varint(removed);
            }
            let mut r = PacketReader::new(w.as_slice());
            assert!(matches!(
                decode_hashed_stack(&mut r, ProtocolVersion::V1_21_5),
                Err(ProtocolError::InvalidNbt(_))
            ));
        }
    }

    #[test]
    fn player_info_update_unlists_npc_entries_on_1_19_3_plus() {
        for ver in [
            ProtocolVersion::V1_19_3,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_4,
        ] {
            let mut tr = VersionTranslator::new(ver);
            let pkts = tr
                .encode_play_clientbound(&PlayClientbound::PlayerListItem(
                    PlayerListAction::AddPlayer(vec![
                        crate::packets::PlayerListAddEntry {
                            profile: a05777mc_types::GameProfile::new(
                                offline_uuid("NPC_shop"),
                                "NPC_shop",
                            ),
                            gamemode: GameMode::Survival,
                            ping: 0,
                            display_name: None,
                        },
                        crate::packets::PlayerListAddEntry {
                            profile: a05777mc_types::GameProfile::new(
                                offline_uuid("Steve"),
                                "Steve",
                            ),
                            gamemode: GameMode::Survival,
                            ping: 25,
                            display_name: None,
                        },
                    ]),
                ))
                .unwrap();

            let mut r = PacketReader::new(&pkts[0].1);
            let mask = r.read_u8().unwrap();
            assert_ne!(mask & 0x08, 0, "UPDATE_LISTED bit must be set on {ver}");
            assert_eq!(r.read_varint().unwrap(), 2);

            // Entry 1: NPC_shop -> listed = false
            let _uuid1 = r.read_uuid().unwrap();
            assert_eq!(r.read_string().unwrap(), "NPC_shop");
            assert_eq!(r.read_varint().unwrap(), 0); // properties
            let _gm1 = r.read_varint().unwrap();
            assert!(!r.read_bool().unwrap(), "NPC_shop must have listed=false on {ver}");
            let _ping1 = r.read_varint().unwrap();
            assert!(!r.read_bool().unwrap()); // display_name
            if ver.protocol >= 769 {
                assert!(r.read_bool().unwrap()); // show_hat
            }

            // Entry 2: Steve -> listed = true
            let _uuid2 = r.read_uuid().unwrap();
            assert_eq!(r.read_string().unwrap(), "Steve");
            assert_eq!(r.read_varint().unwrap(), 0); // properties
            let _gm2 = r.read_varint().unwrap();
            assert!(r.read_bool().unwrap(), "Steve must have listed=true on {ver}");
            let _ping2 = r.read_varint().unwrap();
            assert!(!r.read_bool().unwrap()); // display_name
            if ver.protocol >= 769 {
                assert!(r.read_bool().unwrap()); // show_hat
            }
            assert!(r.is_empty());
        }
    }

    #[test]
    fn block_entity_packets_1_12_bed_hex_clamp_metadata_and_c2s_dedup() {
        // 1. UpdateBlockEntity drops flower_pot on >= 393 and bed on >= 776
        let pot_pkt = PlayClientbound::UpdateBlockEntity {
            location: BlockPos::new(1, 64, 2),
            action: 5,
            nbt: Vec::new(),
        };
        assert_eq!(
            VersionTranslator::new(ProtocolVersion::V1_12_2)
                .encode_play_clientbound(&pot_pkt)
                .unwrap()
                .len(),
            1
        );
        assert!(VersionTranslator::new(ProtocolVersion::V1_13)
            .encode_play_clientbound(&pot_pkt)
            .unwrap()
            .is_empty());

        let bed_pkt = PlayClientbound::UpdateBlockEntity {
            location: BlockPos::new(1, 64, 2),
            action: 11,
            nbt: Vec::new(),
        };
        assert_eq!(
            VersionTranslator::new(ProtocolVersion::V26_1)
                .encode_play_clientbound(&bed_pkt)
                .unwrap()
                .len(),
            1
        );
        assert!(VersionTranslator::new(ProtocolVersion::V26_2)
            .encode_play_clientbound(&bed_pkt)
            .unwrap()
            .is_empty());

        // 2. 1.12–1.12.2 dynamic Bed BlockChange and MultiBlockChange append red bed UpdateBlockEntity
        let mut tr112 = VersionTranslator::new(ProtocolVersion::V1_12_2);
        let bc_frames = tr112
            .encode_play_clientbound(&PlayClientbound::BlockChange {
                location: BlockPos::new(4, 65, -2),
                block_state: BlockState::new(26, 8),
            })
            .unwrap();
        assert_eq!(bc_frames.len(), 2);
        assert_eq!(bc_frames[0].0, ProtocolVersion::V1_12_2.clientbound_ids().block_change);
        assert_eq!(
            bc_frames[1].0,
            ProtocolVersion::V1_12_2.clientbound_ids().update_block_entity
        );
        let mbc_frames = tr112
            .encode_play_clientbound(&PlayClientbound::MultiBlockChange {
                chunk_x: 0,
                chunk_z: 0,
                records: vec![
                    BlockChangeRecord::new(1, 65, 1, BlockState::new(26, 0)),
                    BlockChangeRecord::new(1, 65, 2, BlockState::new(26, 8)),
                ],
            })
            .unwrap();
        assert_eq!(mbc_frames.len(), 3);

        // 3. Scoreboard 40-char UTF-16 clamping without trailing dangling '§' on <= 340
        let long_score = format!("{}§aEXTRA_TEXT", "A".repeat(39));
        for ver in [ProtocolVersion::V1_8_9, ProtocolVersion::V1_12_2] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::UpdateScore {
                    score_name: long_score.clone(),
                    action: UpdateScoreAction::CreateOrUpdate,
                    objective_name: "sb".to_string(),
                    value: Some(1),
                })
                .unwrap();
            let mut r = PacketReader::new(&frames[0].1);
            let decoded_name = r.read_string().unwrap();
            assert!(decoded_name.encode_utf16().count() <= 40);
            assert!(!decoded_name.ends_with('§'));
            assert_eq!(decoded_name, "A".repeat(39));
        }

        // 4. Pre-1.16 hex color downgrade in ChatMessage, OpenWindow, Title, PlayerListItem
        let hex_msg = ChatComponent::text("Hello").with_hex_color("#ff5500");
        for ver in [ProtocolVersion::V1_8_9, ProtocolVersion::V1_12_2] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::ChatMessage {
                    message: hex_msg.clone(),
                    position: ChatPosition::Chat,
                })
                .unwrap();
            let mut r = PacketReader::new(&frames[0].1);
            let json = r.read_string().unwrap();
            assert!(!json.contains("#ff5500"), "hex color must downgrade on {ver}: {json}");
        }

        // 5. BlockAction translates chest (54) to modern Mojang block registry ID on 1.13+
        let ba_26_3 = VersionTranslator::new(ProtocolVersion::V26_3)
            .encode_play_clientbound(&PlayClientbound::BlockAction {
                location: BlockPos::new(0, 64, 0),
                byte1: 1,
                byte2: 1,
                block_type: 54,
            })
            .unwrap();
        let mut br = PacketReader::new(&ba_26_3[0].1);
        assert_eq!(
            read_versioned_position(&mut br, ProtocolVersion::V26_3).unwrap(),
            BlockPos::new(0, 64, 0)
        );
        assert_eq!(br.read_u8().unwrap(), 1);
        assert_eq!(br.read_u8().unwrap(), 1);
        assert_eq!(
            br.read_varint().unwrap(),
            generated::block_action_block_id(777, 54)
        );
        assert!(br.is_empty());

        // 6. Entity metadata: Other drops LivingEntity health(6), PrimedTnt maps fuse(16),
        //    and Player active-hand clears cleanly when 0x10 is removed.
        let mut tr = VersionTranslator::new(ProtocolVersion::V1_21_4);
        let _ = tr
            .encode_play_clientbound(&PlayClientbound::SpawnObject {
                entity_id: EntityId(500),
                kind: 60, // arrow -> Other
                x: 0,
                y: 0,
                z: 0,
                pitch: 0,
                yaw: 0,
                data: 0,
                velocity: None,
            })
            .unwrap();
        let arrow_meta = tr
            .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                entity_id: EntityId(500),
                metadata: EntityMetadata::new().with(6, MetadataValue::Float(20.0)),
            })
            .unwrap();
        let mut ar = PacketReader::new(&arrow_meta[0].1);
        assert_eq!(ar.read_varint().unwrap(), 500);
        assert_eq!(ar.read_u8().unwrap(), 0xFF, "Other entity must skip LivingEntity health");

        let _ = tr
            .encode_play_clientbound(&PlayClientbound::SpawnObject {
                entity_id: EntityId(501),
                kind: 50, // PrimedTnt
                x: 0,
                y: 0,
                z: 0,
                pitch: 0,
                yaw: 0,
                data: 0,
                velocity: None,
            })
            .unwrap();
        let tnt_meta = tr
            .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                entity_id: EntityId(501),
                metadata: EntityMetadata::new().with(16, MetadataValue::Byte(40)),
            })
            .unwrap();
        let mut tmr = PacketReader::new(&tnt_meta[0].1);
        assert_eq!(tmr.read_varint().unwrap(), 501);
        assert_eq!(tmr.read_u8().unwrap(), 8); // PrimedTnt fuse index on 1.17+
        assert_eq!(tmr.read_varint().unwrap(), 1); // VarInt serializer
        assert_eq!(tmr.read_varint().unwrap(), 40);
        assert_eq!(tmr.read_u8().unwrap(), 0xFF);

        // 7. C2S STAB filtering on 774..=776 and >= 777 + 26.3 ConfirmTeleportation location capture
        for (ver, stab_status) in [
            (ProtocolVersion::V1_21_11, 7),
            (ProtocolVersion::V26_1, 7),
            (ProtocolVersion::V26_3, 8),
        ] {
            let mut ctr = VersionTranslator::new(ver);
            let mut dw = PacketWriter::new();
            dw.write_varint(stab_status);
            write_versioned_position(&mut dw, BlockPos::new(1, 64, 1), ver);
            dw.write_u8(1);
            dw.write_varint(99);
            let decoded = ctr
                .decode_play_serverbound(ver.serverbound_ids().player_digging, dw.as_slice())
                .unwrap();
            assert_eq!(decoded, None, "STAB action must be filtered on {ver}");
            assert_eq!(ctr.take_action_sequence(), Some(99));
        }

        let mut tr263 = VersionTranslator::new(ProtocolVersion::V26_3);
        tr263
            .encode_play_clientbound(&PlayClientbound::PlayerPositionAndLook {
                x: 12.5,
                y: 64.0,
                z: -8.25,
                yaw: 90.0,
                pitch: -15.0,
                flags: 0,
            })
            .unwrap();
        // Unsolicited teleport ID 7 must be ignored.
        let mut fake_tpw = PacketWriter::new();
        fake_tpw.write_varint(7);
        fake_tpw.write_f64(999.0);
        fake_tpw.write_f64(999.0);
        fake_tpw.write_f64(999.0);
        fake_tpw.write_f32(0.0);
        fake_tpw.write_f32(0.0);
        assert_eq!(
            tr263
                .decode_play_serverbound(
                    ProtocolVersion::V26_3.serverbound_ids().confirm_teleportation,
                    fake_tpw.as_slice()
                )
                .unwrap(),
            None
        );
        assert_eq!(tr263.take_confirmed_teleport_id(), None);

        // Real issued teleport ID 1 is accepted with both expected destination and client location.
        let mut tpw = PacketWriter::new();
        tpw.write_varint(1);
        tpw.write_f64(12.5);
        tpw.write_f64(64.0);
        tpw.write_f64(-8.25);
        tpw.write_f32(90.0);
        tpw.write_f32(-15.0);
        assert_eq!(
            tr263
                .decode_play_serverbound(
                    ProtocolVersion::V26_3.serverbound_ids().confirm_teleportation,
                    tpw.as_slice()
                )
                .unwrap(),
            None
        );
        assert_eq!(tr263.take_confirmed_teleport_id(), Some(1));
        let loc = tr263.take_confirmed_teleport_location().unwrap();
        assert_eq!((loc.x, loc.y, loc.z, loc.yaw, loc.pitch), (12.5, 64.0, -8.25, 90.0, -15.0));

        // 8. 1.9+ right-click deduplication (UseItemOn -> immediate UseItem suppressed, standalone preserved)
        let ver = ProtocolVersion::V1_21_4;
        let sb = ver.serverbound_ids();
        let mut dtr = VersionTranslator::new(ver);
        let mut pw = PacketWriter::new();
        pw.write_varint(0);
        write_versioned_position(&mut pw, BlockPos::new(0, 64, 0), ver);
        pw.write_varint(1);
        pw.write_f32(0.5);
        pw.write_f32(0.5);
        pw.write_f32(0.5);
        pw.write_bool(false);
        pw.write_bool(false);
        pw.write_varint(10);
        assert!(dtr
            .decode_play_serverbound(sb.player_block_placement, pw.as_slice())
            .unwrap()
            .is_some());

        let mut uw = PacketWriter::new();
        uw.write_varint(0);
        uw.write_varint(11);
        uw.write_f32(0.0);
        uw.write_f32(0.0);
        // Immediate UseItem right after UseItemOn -> suppressed!
        assert_eq!(
            dtr.decode_play_serverbound(sb.use_item, uw.as_slice()).unwrap(),
            None
        );
        assert_eq!(dtr.take_action_sequence(), Some(11));
        // Next standalone UseItem -> passes through!
        assert!(dtr
            .decode_play_serverbound(sb.use_item, uw.as_slice())
            .unwrap()
            .is_some());

        // InteractAt followed immediately by Interact for same entity -> duplicate Interact suppressed!
        let mut iaw = PacketWriter::new();
        iaw.write_varint(42);
        iaw.write_varint(2); // InteractAt
        iaw.write_f32(0.1);
        iaw.write_f32(0.5);
        iaw.write_f32(0.1);
        iaw.write_varint(0); // main hand
        iaw.write_bool(false);
        assert!(dtr
            .decode_play_serverbound(sb.use_entity, iaw.as_slice())
            .unwrap()
            .is_some());
        let mut iw = PacketWriter::new();
        iw.write_varint(42);
        iw.write_varint(0); // Interact
        iw.write_varint(0); // main hand
        iw.write_bool(false);
        assert_eq!(
            dtr.decode_play_serverbound(sb.use_entity, iw.as_slice()).unwrap(),
            None
        );
    }

    #[test]
    fn entity_status_and_confirm_transaction_across_all_eras() {
        // EntityStatus(2) emits entity_event only on < 762, and entity_event + hurt_animation on >= 762.
        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_19_3,
            ProtocolVersion::V1_19_4,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_3,
        ] {
            let mut tr = VersionTranslator::new(ver);
            let cb = ver.clientbound_ids();
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::EntityStatus {
                    entity_id: EntityId(77),
                    status: 2,
                })
                .unwrap();
            if ver.protocol >= 762 {
                assert_eq!(frames.len(), 2, "expected hurt_animation on {ver}");
                assert_eq!(frames[0].0, cb.entity_event);
                assert_eq!(frames[1].0, cb.hurt_animation);
                let mut hr = PacketReader::new(&frames[1].1);
                assert_eq!(hr.read_varint().unwrap(), 77);
                assert_eq!(hr.read_f32().unwrap(), 0.0);
                assert!(hr.is_empty());
            } else {
                assert_eq!(frames.len(), 1, "no hurt_animation on {ver}");
                assert_eq!(frames[0].0, cb.entity_event);
            }
            let mut er = PacketReader::new(&frames[0].1);
            assert_eq!(er.read_i32().unwrap(), 77);
            assert_eq!(er.read_i8().unwrap(), 2);
            assert!(er.is_empty());

            // Non-hurt status (e.g. 4 = iron golem attack) emits ONLY entity_event on all versions.
            let non_hurt = tr
                .encode_play_clientbound(&PlayClientbound::EntityStatus {
                    entity_id: EntityId(77),
                    status: 4,
                })
                .unwrap();
            assert_eq!(non_hurt.len(), 1);
            assert_eq!(non_hurt[0].0, cb.entity_event);
        }

        // ConfirmTransaction: exact wire IDs on < 755, no-op on >= 755.
        for (ver, expected_id) in [
            (ProtocolVersion::V1_8_9, Some(0x32)),
            (ProtocolVersion::V1_9, Some(0x11)),
            (ProtocolVersion::V1_11_2, Some(0x11)),
            (ProtocolVersion::V1_12, Some(0x11)),
            (ProtocolVersion::V1_12_2, Some(0x11)),
            (ProtocolVersion::V1_13_2, Some(0x12)),
            (ProtocolVersion::V1_14_4, Some(0x12)),
            (ProtocolVersion::V1_15_2, Some(0x13)),
            (ProtocolVersion::V1_16, Some(0x12)),
            (ProtocolVersion::V1_16_1, Some(0x12)),
            (ProtocolVersion::V1_16_2, Some(0x11)),
            (ProtocolVersion::V1_16_4, Some(0x11)),
            (ProtocolVersion::V1_17, None),
            (ProtocolVersion::V1_21_4, None),
            (ProtocolVersion::V26_3, None),
        ] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::ConfirmTransaction {
                    window_id: 2,
                    action_number: 19,
                    accepted: true,
                })
                .unwrap();
            match expected_id {
                Some(id) => {
                    assert_eq!(frames.len(), 1, "expected ConfirmTransaction on {ver}");
                    assert_eq!(frames[0].0, id, "wrong ConfirmTransaction ID on {ver}");
                    let mut r = PacketReader::new(&frames[0].1);
                    assert_eq!(r.read_i8().unwrap(), 2);
                    assert_eq!(r.read_i16().unwrap(), 19);
                    assert!(r.read_bool().unwrap());
                    assert!(r.is_empty());
                }
                None => assert!(frames.is_empty(), "expected no-op ConfirmTransaction on {ver}"),
            }
        }
    }

    #[test]
    fn spawn_object_1_8_velocity_fix_and_1_9_arrow_shooter_remap() {
        // 1.8.9 native path: projectiles/items with data <= 0 & velocity Some -> data = 1 + velocity written
        let mut tr47 = VersionTranslator::new(ProtocolVersion::V1_8_9);
        for kind in [2i8, 50, 60, 61, 62, 63, 64, 65, 66, 73, 75] {
            let frames = tr47
                .encode_play_clientbound(&PlayClientbound::SpawnObject {
                    entity_id: EntityId(100 + kind as i32),
                    kind,
                    x: 32,
                    y: 2048,
                    z: -32,
                    pitch: 4,
                    yaw: -8,
                    data: 0,
                    velocity: Some((100, -200, 300)),
                })
                .unwrap();
            assert_eq!(frames[0].0, 0x0E);
            let mut r = PacketReader::new(&frames[0].1);
            let decoded = crate::packets::PacketDecode::decode(0x0E, &mut r).unwrap();
            assert!(r.is_empty());
            match decoded {
                PlayClientbound::SpawnObject { data, velocity, .. } => {
                    assert_eq!(data, 1, "kind {kind} must encode data=1 on 1.8.9");
                    assert_eq!(velocity, Some((100, -200, 300)));
                }
                other => panic!("unexpected: {other:?}"),
            }
        }

        // 1.8.9 with velocity: None and data: 0 stays data = 0 with no velocity bytes
        let no_vel = tr47
            .encode_play_clientbound(&PlayClientbound::SpawnObject {
                entity_id: EntityId(250),
                kind: 50,
                x: 0,
                y: 0,
                z: 0,
                pitch: 0,
                yaw: 0,
                data: 0,
                velocity: None,
            })
            .unwrap();
        let mut nr = PacketReader::new(&no_vel[0].1);
        match <PlayClientbound as crate::packets::PacketDecode>::decode(0x0E, &mut nr).unwrap() {
            PlayClientbound::SpawnObject { data, velocity, .. } => {
                assert_eq!(data, 0);
                assert_eq!(velocity, None);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // 1.9+ Arrow shooter ID remaps data > 0 to data + 1; data == 0 remains 0
        for ver in [
            ProtocolVersion::V1_9_4,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_10,
            ProtocolVersion::V26_3,
        ] {
            let mut tr = VersionTranslator::new(ver);
            for (in_data, expected_wire) in [(0, 0), (42, 43)] {
                let frames = tr
                    .encode_play_clientbound(&PlayClientbound::SpawnObject {
                        entity_id: EntityId(300),
                        kind: 60, // Arrow
                        x: 0,
                        y: 64 * 32,
                        z: 0,
                        pitch: 0,
                        yaw: 0,
                        data: in_data,
                        velocity: Some((400, 0, 0)),
                    })
                    .unwrap();
                let mut r = PacketReader::new(&frames[0].1);
                r.read_varint().unwrap(); // eid
                r.read_uuid().unwrap();
                if ver.protocol >= 477 {
                    r.read_varint().unwrap();
                } else {
                    r.read_i8().unwrap();
                }
                for _ in 0..3 {
                    r.read_f64().unwrap();
                }
                if ver.uses_lp_vec3() {
                    let _ = read_lp_vec3(&mut r).unwrap();
                    r.read_i8().unwrap();
                    r.read_i8().unwrap();
                    r.read_i8().unwrap();
                    assert_eq!(r.read_varint().unwrap(), expected_wire, "Arrow data on {ver}");
                } else {
                    r.read_i8().unwrap();
                    r.read_i8().unwrap();
                    let wire_d = if ver.protocol >= 759 {
                        r.read_i8().unwrap();
                        r.read_varint().unwrap()
                    } else {
                        r.read_i32().unwrap()
                    };
                    assert_eq!(wire_d, expected_wire, "Arrow data on {ver}");
                }
            }
        }
    }

    #[test]
    fn explosion_1_21_2_plus_block_clearing_and_radius_particle() {
        for ver in [
            ProtocolVersion::V1_21_3,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_10,
            ProtocolVersion::V26_3,
        ] {
            let mut tr = VersionTranslator::new(ver);
            let cb = ver.clientbound_ids();

            // Small radius (< 2.0) picks "explosion" particle and single record emits follow-up BlockChange(AIR)
            let small_exp = tr
                .encode_play_clientbound(&PlayClientbound::Explosion {
                    x: 10.7,
                    y: 64.9,
                    z: -5.2, // floor = (10, 64, -6)
                    radius: 1.5,
                    records: vec![(0, 1, -1)], // target = (10, 65, -7)
                    player_vx: 0.0,
                    player_vy: 0.0,
                    player_vz: 0.0,
                })
                .unwrap();
            assert_eq!(small_exp.len(), 2, "expected Explosion + BlockChange on {ver}");
            assert_eq!(small_exp[0].0, cb.explosion);
            let mut er = PacketReader::new(&small_exp[0].1);
            for _ in 0..3 {
                er.read_f64().unwrap();
            }
            if ver.protocol >= 773 {
                er.read_f32().unwrap();
                assert_eq!(er.read_i32().unwrap(), 1);
            }
            assert!(!er.read_bool().unwrap());
            assert_eq!(
                er.read_varint().unwrap(),
                generated::particle_by_name(ver.protocol, "explosion").unwrap(),
                "radius < 2.0 must select minecraft:explosion on {ver}"
            );

            assert_eq!(small_exp[1].0, cb.block_change);
            let mut br = PacketReader::new(&small_exp[1].1);
            assert_eq!(
                read_versioned_position(&mut br, ver).unwrap(),
                BlockPos::new(10, 65, -7)
            );
            assert_eq!(br.read_varint().unwrap(), translate_block_state(BlockState::AIR, ver));
            assert!(br.is_empty());

            // Large radius (>= 2.0) picks "explosion_emitter" and multiple records in same section emit MultiBlockChange
            let large_exp = tr
                .encode_play_clientbound(&PlayClientbound::Explosion {
                    x: 16.0,
                    y: 64.0,
                    z: 16.0,
                    radius: 3.0,
                    records: vec![(0, 0, 0), (1, 0, 0), (0, 1, 0)],
                    player_vx: 0.0,
                    player_vy: 0.0,
                    player_vz: 0.0,
                })
                .unwrap();
            assert_eq!(large_exp.len(), 2, "expected Explosion + MultiBlockChange on {ver}");
            assert_eq!(large_exp[0].0, cb.explosion);
            let mut er2 = PacketReader::new(&large_exp[0].1);
            for _ in 0..3 {
                er2.read_f64().unwrap();
            }
            if ver.protocol >= 773 {
                er2.read_f32().unwrap();
                assert_eq!(er2.read_i32().unwrap(), 3);
            }
            assert!(!er2.read_bool().unwrap());
            assert_eq!(
                er2.read_varint().unwrap(),
                generated::particle_by_name(ver.protocol, "explosion_emitter").unwrap(),
                "radius >= 2.0 must select minecraft:explosion_emitter on {ver}"
            );

            assert_eq!(large_exp[1].0, cb.multi_block_change);
            let mut mr = PacketReader::new(&large_exp[1].1);
            let sec_pos = mr.read_i64().unwrap();
            assert_eq!((sec_pos >> 42) as i32, 1);
            assert_eq!(((sec_pos << 22) >> 42) as i32, 1);
            assert_eq!(((sec_pos << 44) >> 44) as i32, 4);
            assert_eq!(mr.read_varint().unwrap(), 3);
            for _ in 0..3 {
                let packed = mr.read_varlong().unwrap();
                assert_eq!((packed >> 12) as i32, translate_block_state(BlockState::AIR, ver));
            }
            assert!(mr.is_empty());

            // Empty records emits only Explosion
            let empty_exp = tr
                .encode_play_clientbound(&PlayClientbound::Explosion {
                    x: 0.0,
                    y: 64.0,
                    z: 0.0,
                    radius: 2.0,
                    records: vec![],
                    player_vx: 0.0,
                    player_vy: 0.0,
                    player_vz: 0.0,
                })
                .unwrap();
            assert_eq!(empty_exp.len(), 1);
        }
    }

    #[test]
    fn entity_teleport_1_21_2_to_26_2_uses_entity_position_sync() {
        let expected_768_to_776: &[(ProtocolVersion, i32)] = &[
            (ProtocolVersion::V1_21_3, 0x20),  // 768 (1.21.2 / 1.21.3)
            (ProtocolVersion::V1_21_4, 0x20),  // 769 (1.21.4)
            (ProtocolVersion::V1_21_5, 0x1F),  // 770 (1.21.5)
            (ProtocolVersion::V1_21_6, 0x1F),  // 771 (1.21.6)
            (ProtocolVersion::V1_21_8, 0x1F),  // 772 (1.21.7 / 1.21.8)
            (ProtocolVersion::V1_21_10, 0x23), // 773 (1.21.9 / 1.21.10)
            (ProtocolVersion::V1_21_11, 0x23), // 774 (1.21.11)
            (ProtocolVersion::V26_1, 0x23),    // 775 (26.1)
            (ProtocolVersion::V26_2, 0x23),    // 776 (26.2)
        ];
        assert_eq!(expected_768_to_776.len(), 9);

        let pkt = PlayClientbound::EntityTeleport {
            entity_id: EntityId(55),
            x: 320,
            y: 2048,
            z: -640,
            yaw: 64,
            pitch: -32,
            on_ground: false,
        };

        // Every protocol in 768..=776 must emit ClientboundEntityPositionSyncPacket (no trailing relatives i32).
        for &(ver, expected_id) in expected_768_to_776 {
            let mut tr = VersionTranslator::new(ver);
            let cb = ver.clientbound_ids();
            assert_eq!(cb.entity_position_sync, expected_id, "entity_position_sync ID on {ver}");
            let frames = tr.encode_play_clientbound(&pkt).unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(
                frames[0].0, cb.entity_position_sync,
                "768..=776 must use entity_position_sync so client VecDeltaCodec stays synced on {ver}"
            );
            // Exact byte length: 1 (VarInt 55) + 24 (x/y/z) + 24 (vx/vy/vz) + 8 (yaw/pitch) + 1 (on_ground) = 58 bytes.
            assert_eq!(
                frames[0].1.len(),
                58,
                "EntityPositionSync must omit the 4-byte relatives field on {ver}"
            );
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_varint().unwrap(), 55);
            assert_eq!(r.read_f64().unwrap(), 10.0);
            assert_eq!(r.read_f64().unwrap(), 64.0);
            assert_eq!(r.read_f64().unwrap(), -20.0);
            assert_eq!(r.read_f64().unwrap(), 0.0);
            assert_eq!(r.read_f64().unwrap(), 0.0);
            assert_eq!(r.read_f64().unwrap(), 0.0);
            assert_eq!(r.read_f32().unwrap(), 90.0);
            assert_eq!(r.read_f32().unwrap(), -45.0);
            assert!(!r.read_bool().unwrap());
            assert!(r.is_empty());
        }

        // 1.8.9 (47) encodes native 1.8.9 fixed-point EntityTeleport (0x18).
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V1_8_9);
            let frames = tr.encode_play_clientbound(&pkt).unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].0, 0x18);
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_varint().unwrap(), 55);
            assert_eq!(r.read_i32().unwrap(), 320);
            assert_eq!(r.read_i32().unwrap(), 2048);
            assert_eq!(r.read_i32().unwrap(), -640);
            assert_eq!(r.read_i8().unwrap(), 64);
            assert_eq!(r.read_i8().unwrap(), -32);
            assert!(!r.read_bool().unwrap());
            assert!(r.is_empty());
        }

        // 1.9 (107) ..= 1.21.1 (767) still emit legacy ids.entity_teleport (VarInt + 3x f64 + 2x i8 + bool).
        for p in 107..=767 {
            if !ProtocolVersion::is_known_protocol(p) {
                continue;
            }
            let ver = ProtocolVersion::from_protocol(p).unwrap();
            let cb = ver.clientbound_ids();
            assert_eq!(cb.entity_position_sync, NO_PACKET_ID, "pre-1.21.2 has no entity_position_sync on {ver}");
            let mut tr = VersionTranslator::new(ver);
            let frames = tr.encode_play_clientbound(&pkt).unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].0, cb.entity_teleport, "107..=767 must emit entity_teleport on {ver}");
            assert_eq!(frames[0].1.len(), 28, "legacy EntityTeleport payload len on {ver}");
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_varint().unwrap(), 55);
            assert_eq!(r.read_f64().unwrap(), 10.0);
            assert_eq!(r.read_f64().unwrap(), 64.0);
            assert_eq!(r.read_f64().unwrap(), -20.0);
            assert_eq!(r.read_i8().unwrap(), 64);
            assert_eq!(r.read_i8().unwrap(), -32);
            assert!(!r.read_bool().unwrap());
            assert!(r.is_empty());
        }

        // 26.3 (777) and 26.4+ (778, 779) retain stepped EntityPositionSync encoding.
        for ver in [
            ProtocolVersion::V26_3,
            ProtocolVersion::V26_4,
            ProtocolVersion::V26_4_1,
        ] {
            let cb = ver.clientbound_ids();
            let mut tr = VersionTranslator::new(ver);
            let frames = tr.encode_play_clientbound(&pkt).unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].0, cb.entity_position_sync);
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_varint().unwrap(), 55);
            assert_eq!(r.read_varint().unwrap(), 1); // Stepped
            assert_eq!(r.read_varint().unwrap(), 1); // 1 step
            assert_eq!(r.read_f64().unwrap(), 10.0);
            assert_eq!(r.read_f64().unwrap(), 64.0);
            assert_eq!(r.read_f64().unwrap(), -20.0);
            assert_eq!(r.read_varint().unwrap(), 3);
            if ver.uses_26_4_entity_movement() {
                assert!(!r.read_bool().unwrap()); // startImmediately
            }
            assert_eq!(r.read_f32().unwrap(), 90.0);
            assert_eq!(r.read_f32().unwrap(), -45.0);
            if ver.uses_26_4_entity_movement() {
                assert_eq!(r.read_f32().unwrap(), 90.0); // yHeadRot
            }
            assert!(!r.read_bool().unwrap());
            assert!(r.is_empty());
        }
    }

    #[test]
    fn client_tick_end_1_21_2_plus_decodes_and_rejects_trailing_bytes() {
        // Pre-1.21.2 protocols do not have client_tick_end.
        for ver in [ProtocolVersion::V1_8_9, ProtocolVersion::V1_21_1] {
            assert_eq!(ver.serverbound_ids().client_tick_end, NO_PACKET_ID);
        }

        // All 1.21.2+ protocols (768..=779 plus future 780) decode empty payload to PlayServerbound::ClientTickEnd
        // and reject any trailing garbage bytes.
        let mut protocols: Vec<i32> = (768..=ProtocolVersion::LATEST_KNOWN_PROTOCOL)
            .filter(|&p| ProtocolVersion::is_known_protocol(p))
            .collect();
        protocols.push(ProtocolVersion::LATEST_KNOWN_PROTOCOL + 1);

        for p in protocols {
            let ver = ProtocolVersion::from_protocol(p).unwrap();
            let sb = ver.serverbound_ids();
            assert_ne!(sb.client_tick_end, NO_PACKET_ID, "client_tick_end missing on {ver}");

            let mut tr = VersionTranslator::new(ver);
            tr.last_use_item_on = Some((0, Some(1), Instant::now()));
            tr.last_interact_at = Some((EntityId(7), 0, Instant::now()));

            assert_eq!(
                tr.decode_play_serverbound(sb.client_tick_end, &[]).unwrap(),
                Some(PlayServerbound::ClientTickEnd),
                "empty ClientTickEnd must emit PlayServerbound::ClientTickEnd on {ver}"
            );
            assert!(tr.last_use_item_on.is_none());
            assert!(tr.last_interact_at.is_none());

            for garbage in [&[0x00u8][..], &[0x01, 0x02][..]] {
                let err = tr
                    .decode_play_serverbound(sb.client_tick_end, garbage)
                    .expect_err("ClientTickEnd with trailing bytes must fail");
                assert!(
                    matches!(err, ProtocolError::InvalidFrame(_)),
                    "expected InvalidFrame for trailing bytes on {ver}, got {err:?}"
                );
            }
        }
    }

    #[test]
    fn particle_extra_data_padding_and_count_zero_rgb_colors() {
        // 1.9 - 1.12.2 extra-data padding (no underflow & never item ID 0)
        for ver in [ProtocolVersion::V1_9_4, ProtocolVersion::V1_12_2] {
            let mut tr = VersionTranslator::new(ver);
            for (pid, in_data, expected_extra) in [
                (36, vec![], vec![1, 0]),
                (36, vec![0, 5], vec![1, 5]),
                (37, vec![], vec![1]),
                (38, vec![], vec![1]),
                (10, vec![99], vec![]),
            ] {
                let f = tr
                    .encode_play_clientbound(&PlayClientbound::Particle {
                        particle_id: pid,
                        long_distance: false,
                        x: 1.0,
                        y: 64.0,
                        z: 2.0,
                        offset_x: 0.0,
                        offset_y: 0.0,
                        offset_z: 0.0,
                        particle_data: 0.0,
                        count: 1,
                        data: in_data,
                    })
                    .unwrap();
                let mut r = PacketReader::new(&f[0].1);
                assert_eq!(r.read_i32().unwrap(), pid);
                r.read_bool().unwrap();
                for _ in 0..7 {
                    r.read_f32().unwrap();
                }
                assert_eq!(r.read_i32().unwrap(), 1);
                let mut got = Vec::new();
                while r.remaining() > 0 {
                    got.push(r.read_varint().unwrap());
                }
                assert_eq!(got, expected_extra, "extra data mismatch for pid={pid} on {ver}");
            }
        }

        // count == 0 RGB colors: reddust (30) on >= 393 (with offset_x == 0.0 -> 1.0!)
        {
            let mut tr20 = VersionTranslator::new(ProtocolVersion::V1_21_1);
            let f = tr20
                .encode_play_clientbound(&PlayClientbound::Particle {
                    particle_id: 30,
                    long_distance: false,
                    x: 1.0,
                    y: 2.0,
                    z: 3.0,
                    offset_x: 0.0, // reddust 0.0 -> 1.0!
                    offset_y: 0.5,
                    offset_z: 0.25,
                    particle_data: 1.0,
                    count: 0,
                    data: vec![],
                })
                .unwrap();
            let mut r = PacketReader::new(&f[0].1);
            r.read_bool().unwrap();
            for _ in 0..3 {
                r.read_f64().unwrap();
            }
            assert_eq!(r.read_f32().unwrap(), 0.0); // transmitted offset = (0,0,0)
            assert_eq!(r.read_f32().unwrap(), 0.0);
            assert_eq!(r.read_f32().unwrap(), 0.0);
            r.read_f32().unwrap();
            assert_eq!(r.read_i32().unwrap(), 1); // transmitted count = 1
            assert_eq!(r.read_varint().unwrap(), generated::particle_to_wire(767, 30));
            assert_eq!(r.read_f32().unwrap(), 1.0); // red (0.0 -> 1.0)
            assert_eq!(r.read_f32().unwrap(), 0.5); // green
            assert_eq!(r.read_f32().unwrap(), 0.25); // blue
            assert_eq!(r.read_f32().unwrap(), 1.0); // scale
            assert!(r.is_empty());

            // 1.21.4 (>= 768): packed RGB i32
            let mut tr214 = VersionTranslator::new(ProtocolVersion::V1_21_4);
            let f2 = tr214
                .encode_play_clientbound(&PlayClientbound::Particle {
                    particle_id: 30,
                    long_distance: false,
                    x: 1.0,
                    y: 2.0,
                    z: 3.0,
                    offset_x: 0.0,
                    offset_y: 1.0,
                    offset_z: 0.0,
                    particle_data: 1.0,
                    count: 0,
                    data: vec![],
                })
                .unwrap();
            let mut r2 = PacketReader::new(&f2[0].1);
            r2.read_bool().unwrap();
            r2.read_bool().unwrap();
            for _ in 0..3 {
                r2.read_f64().unwrap();
            }
            assert_eq!((r2.read_f32().unwrap(), r2.read_f32().unwrap(), r2.read_f32().unwrap()), (0.0, 0.0, 0.0));
            r2.read_f32().unwrap();
            assert_eq!(r2.read_i32().unwrap(), 1);
            assert_eq!(r2.read_varint().unwrap(), generated::particle_to_wire(769, 30));
            assert_eq!(r2.read_i32().unwrap(), 0x00FF_FF00); // R=1.0 (from 0.0), G=1.0, B=0.0
            assert_eq!(r2.read_f32().unwrap(), 1.0);
            assert!(r2.is_empty());
        }

        // mobSpell (15) on >= 766 and effect (13) on >= 773 & 26.3 (>= 777)
        {
            let mut tr766 = VersionTranslator::new(ProtocolVersion::V1_20_6);
            let f = tr766
                .encode_play_clientbound(&PlayClientbound::Particle {
                    particle_id: 15,
                    long_distance: false,
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    offset_x: 0.0, // NOT remapped to 1.0 for mobSpell!
                    offset_y: 1.0,
                    offset_z: 0.0,
                    particle_data: 1.0,
                    count: 0,
                    data: vec![],
                })
                .unwrap();
            let mut r = PacketReader::new(&f[0].1);
            r.read_bool().unwrap();
            for _ in 0..3 {
                r.read_f64().unwrap();
            }
            assert_eq!((r.read_f32().unwrap(), r.read_f32().unwrap(), r.read_f32().unwrap()), (0.0, 0.0, 0.0));
            r.read_f32().unwrap();
            assert_eq!(r.read_i32().unwrap(), 1);
            assert_eq!(r.read_varint().unwrap(), generated::particle_to_wire(766, 15));
            assert_eq!(r.read_i32().unwrap(), 0xFF00_FF00u32 as i32);
            assert!(r.is_empty());

            let mut tr777 = VersionTranslator::new(ProtocolVersion::V26_3);
            let f3 = tr777
                .encode_play_clientbound(&PlayClientbound::Particle {
                    particle_id: 13,
                    long_distance: false,
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    offset_x: 0.0,
                    offset_y: 0.0,
                    offset_z: 1.0,
                    particle_data: 1.0,
                    count: 0,
                    data: vec![],
                })
                .unwrap();
            let mut r3 = PacketReader::new(&f3[0].1);
            assert_eq!(r3.read_varint().unwrap(), generated::particle_to_wire(777, 13));
            assert_eq!(r3.read_i32().unwrap(), 0xFF00_00FFu32 as i32);
            assert_eq!(r3.read_f32().unwrap(), 1.0);
            r3.read_bool().unwrap();
            r3.read_bool().unwrap();
            for _ in 0..3 {
                r3.read_f64().unwrap();
            }
            assert_eq!((r3.read_f32().unwrap(), r3.read_f32().unwrap(), r3.read_f32().unwrap()), (0.0, 0.0, 0.0));
            for _ in 0..3 {
                r3.read_f32().unwrap();
            }
            assert_eq!(r3.read_varint().unwrap(), 1);
            assert_eq!(r3.read_varint().unwrap(), 0);
            assert!(r3.is_empty());
        }
    }

    #[test]
    fn sound_effect_mappings_category_and_monotonic_seed() {
        let checks = [
            ("random.successful_hit", "minecraft:entity.arrow.hit_player", "minecraft:entity.arrow.hit_player", 7),
            ("mob.silverfish.say", "minecraft:entity.silverfish.ambient", "minecraft:entity.silverfish.ambient", 5),
            ("mob.silverfish.hit", "minecraft:entity.silverfish.hurt", "minecraft:entity.silverfish.hurt", 5),
            ("mob.silverfish.kill", "minecraft:entity.silverfish.death", "minecraft:entity.silverfish.death", 5),
            ("mob.silverfish.step", "minecraft:entity.silverfish.step", "minecraft:entity.silverfish.step", 5),
            ("mob.irongolem.throw", "minecraft:entity.irongolem.attack", "minecraft:entity.iron_golem.attack", 6),
            ("mob.irongolem.walk", "minecraft:entity.irongolem.step", "minecraft:entity.iron_golem.step", 6),
            ("game.potion.smash", "minecraft:entity.splash_potion.break", "minecraft:entity.splash_potion.break", 7),
            ("game.player.hurt.fall.small", "minecraft:entity.player.small_fall", "minecraft:entity.player.small_fall", 7),
            ("game.player.hurt.fall.big", "minecraft:entity.player.big_fall", "minecraft:entity.player.big_fall", 7),
            ("mob.ghast.charge", "minecraft:entity.ghast.warn", "minecraft:entity.ghast.warn", 5),
            ("mob.ghast.moan", "minecraft:entity.ghast.ambient", "minecraft:entity.ghast.ambient", 5),
            ("mob.ghast.scream", "minecraft:entity.ghast.hurt", "minecraft:entity.ghast.hurt", 5),
            ("mob.ghast.death", "minecraft:entity.ghast.death", "minecraft:entity.ghast.death", 5),
            ("mob.endermen.scream", "minecraft:entity.endermen.scream", "minecraft:entity.enderman.scream", 5),
            ("mob.endermen.hit", "minecraft:entity.endermen.hurt", "minecraft:entity.enderman.hurt", 5),
            ("mob.endermen.death", "minecraft:entity.endermen.death", "minecraft:entity.enderman.death", 5),
            ("mob.endermen.idle", "minecraft:entity.endermen.ambient", "minecraft:entity.enderman.ambient", 5),
            ("mob.endermen.stare", "minecraft:entity.endermen.stare", "minecraft:entity.enderman.stare", 5),
            ("mob.villager.hit", "minecraft:entity.villager.hurt", "minecraft:entity.villager.hurt", 6),
            ("mob.villager.death", "minecraft:entity.villager.death", "minecraft:entity.villager.death", 6),
            ("creeper.primed", "minecraft:entity.creeper.primed", "minecraft:entity.creeper.primed", 5),
            ("fire.ignite", "minecraft:item.flintandsteel.use", "minecraft:item.flintandsteel.use", 4),
            ("fire.fire", "minecraft:block.fire.ambient", "minecraft:block.fire.ambient", 4),
            ("liquid.water", "minecraft:block.water.ambient", "minecraft:block.water.ambient", 4),
            ("liquid.lava", "minecraft:block.lava.ambient", "minecraft:block.lava.ambient", 4),
            ("liquid.lavapop", "minecraft:block.lava.pop", "minecraft:block.lava.pop", 4),
            ("liquid.splash", "minecraft:entity.generic.splash", "minecraft:entity.generic.splash", 7),
            ("liquid.swim", "minecraft:entity.generic.swim", "minecraft:entity.generic.swim", 7),
            ("mob.chicken.plop", "minecraft:entity.chicken.egg", "minecraft:entity.chicken.egg", 6),
            ("mob.wither.idle", "minecraft:entity.wither.ambient", "minecraft:entity.wither.ambient", 5),
            ("ambient.weather.thunder", "minecraft:entity.lightning.thunder", "minecraft:entity.lightning_bolt.thunder", 0),
            ("ambient.weather.rain", "minecraft:weather.rain", "minecraft:weather.rain", 0),
            ("records.cat", "minecraft:records.cat", "minecraft:records.cat", 2),
            ("dig.stone", "minecraft:block.stone.break", "minecraft:block.stone.break", 4),
            ("random.click", "minecraft:ui.button.click", "minecraft:ui.button.click", 0),
        ];

        let mut tr12 = VersionTranslator::new(ProtocolVersion::V1_12_2);
        let mut tr21 = VersionTranslator::new(ProtocolVersion::V1_21_4);
        let mut prev_seed: Option<i64> = None;

        for (legacy, expected_pre_flat, expected_flat, expected_cat) in checks {
            let pkt = PlayClientbound::SoundEffect {
                sound_name: legacy.to_string(),
                effect_x: 0,
                effect_y: 512,
                effect_z: 0,
                volume: 1.0,
                pitch: 63,
            };

            let f12 = tr12.encode_play_clientbound(&pkt).unwrap();
            let mut r12 = PacketReader::new(&f12[0].1);
            assert_eq!(r12.read_string().unwrap(), expected_pre_flat, "1.12.2 map for {legacy}");
            assert_eq!(r12.read_varint().unwrap(), expected_cat, "1.12.2 category for {legacy}");

            let f21 = tr21.encode_play_clientbound(&pkt).unwrap();
            let mut r21 = PacketReader::new(&f21[0].1);
            assert_eq!(r21.read_varint().unwrap(), 0); // inline sound
            assert_eq!(r21.read_string().unwrap(), expected_flat, "1.21.4 map for {legacy}");
            assert!(!r21.read_bool().unwrap());
            assert_eq!(r21.read_varint().unwrap(), expected_cat, "1.21.4 category for {legacy}");
            for _ in 0..3 {
                r21.read_i32().unwrap();
            }
            r21.read_f32().unwrap();
            r21.read_f32().unwrap();
            let seed = r21.read_i64().unwrap();
            assert!(r21.is_empty());
            assert_ne!(seed, 0);
            if let Some(ps) = prev_seed {
                assert_ne!(seed, ps, "1.19+ sound seed must advance monotonically");
            }
            prev_seed = Some(seed);
        }
    }

    #[test]
    fn entity_effect_unsigned_amp_metadata_arrow_villager_armorstand_tnt_pose_and_state_lifecycle() {
        // 1. EntityEffect amplifier >= 128 (i8 negative) encoded unsigned on >= 766
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V1_21_4);
            let f = tr
                .encode_play_clientbound(&PlayClientbound::EntityEffect {
                    entity_id: EntityId(7),
                    effect_id: 8, // Jump Boost
                    amplifier: -1i8, // 255 unsigned
                    duration: 100,
                    hide_particles: true,
                })
                .unwrap();
            let mut r = PacketReader::new(&f[0].1);
            assert_eq!(r.read_varint().unwrap(), 7);
            let _eff = r.read_varint().unwrap();
            assert_eq!(r.read_varint().unwrap(), 255); // unsigned!
        }

        // 2. Arrow index 16 (crit byte) -> item_entity_slot_index(ver) on 1.9+
        for (ver, expected_idx) in [
            (ProtocolVersion::V1_9_4, 5u8),
            (ProtocolVersion::V1_12_2, 6),
            (ProtocolVersion::V1_16_4, 7),
            (ProtocolVersion::V1_21_4, 8),
        ] {
            let mut tr = VersionTranslator::new(ver);
            tr.encode_play_clientbound(&PlayClientbound::SpawnObject {
                entity_id: EntityId(600),
                kind: 60,
                x: 0,
                y: 0,
                z: 0,
                pitch: 0,
                yaw: 0,
                data: 0,
                velocity: None,
            })
            .unwrap();
            let mf = tr
                .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                    entity_id: EntityId(600),
                    metadata: EntityMetadata::new().with(16, MetadataValue::Byte(1)),
                })
                .unwrap();
            let mut r = PacketReader::new(&mf[0].1);
            assert_eq!(r.read_varint().unwrap(), 600);
            assert_eq!(r.read_u8().unwrap(), expected_idx);
            assert_eq!(r.read_varint().unwrap(), 0); // Byte
            assert_eq!(r.read_i8().unwrap(), 1);
            assert_eq!(r.read_u8().unwrap(), 0xFF);
            assert!(r.is_empty());
        }

        // 3. Villager index 16 profession across 1.9–1.13.2 (VarInt) and 1.14+ (VillagerData)
        for (ver, expected_idx, expected_ser) in [
            (ProtocolVersion::V1_9_4, 12u8, 1i32),
            (ProtocolVersion::V1_12_2, 13, 1),
            (ProtocolVersion::V1_13_2, 13, 1),
            (ProtocolVersion::V1_14_4, 16, 16),
            (ProtocolVersion::V1_16_4, 17, 16),
            (ProtocolVersion::V1_19_3, 18, 17),
            (ProtocolVersion::V1_20_4, 18, 18),
            (ProtocolVersion::V1_21_4, 18, 19),
            (ProtocolVersion::V1_21_10, 18, 18),
        ] {
            let mut tr = VersionTranslator::new(ver);
            tr.encode_play_clientbound(&PlayClientbound::SpawnMob {
                entity_id: EntityId(700),
                mob_type: 120, // Villager
                x: 0,
                y: 0,
                z: 0,
                yaw: 0,
                pitch: 0,
                head_pitch: 0,
                vx: 0,
                vy: 0,
                vz: 0,
                metadata: EntityMetadata::new(),
            })
            .unwrap();
            let mf = tr
                .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                    entity_id: EntityId(700),
                    metadata: EntityMetadata::new().with(16, MetadataValue::Int(1)), // Librarian
                })
                .unwrap();
            let mut r = PacketReader::new(&mf[0].1);
            assert_eq!(r.read_varint().unwrap(), 700);
            assert_eq!(r.read_u8().unwrap(), expected_idx, "villager idx on {ver}");
            assert_eq!(r.read_varint().unwrap(), expected_ser, "villager serializer on {ver}");
            if ver.protocol >= 477 {
                assert_eq!(r.read_varint().unwrap(), 2); // plains
                assert_eq!(r.read_varint().unwrap(), 9); // librarian
                assert_eq!(r.read_varint().unwrap(), 1); // level 1
            } else {
                assert_eq!(r.read_varint().unwrap(), 1);
            }
            assert_eq!(r.read_u8().unwrap(), 0xFF);
            assert!(r.is_empty());
        }

        // 4. ArmorStand NO_GRAVITY (0x02) -> Entity index 5 (Boolean) + masked out of flags on >= 210
        {
            use crate::metadata::armor_stand_flags;
            assert_eq!(armor_stand_flags::NO_GRAVITY, 0x02);

            let mut tr214 = VersionTranslator::new(ProtocolVersion::V1_21_4);
            tr214
                .encode_play_clientbound(&PlayClientbound::SpawnMob {
                    entity_id: EntityId(800),
                    mob_type: 30,
                    x: 0,
                    y: 0,
                    z: 0,
                    yaw: 0,
                    pitch: 0,
                    head_pitch: 0,
                    vx: 0,
                    vy: 0,
                    vz: 0,
                    metadata: EntityMetadata::new(),
                })
                .unwrap();
            let mf = tr214
                .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                    entity_id: EntityId(800),
                    metadata: EntityMetadata::new().with_armor_stand_flags(
                        armor_stand_flags::SMALL | armor_stand_flags::NO_GRAVITY | armor_stand_flags::MARKER,
                    ),
                })
                .unwrap();
            let mut r = PacketReader::new(&mf[0].1);
            assert_eq!(r.read_varint().unwrap(), 800);
            assert_eq!(r.read_u8().unwrap(), 5); // Entity NoGravity
            assert_eq!(r.read_varint().unwrap(), 8); // Boolean
            assert!(r.read_bool().unwrap());
            assert_eq!(r.read_u8().unwrap(), 15); // ArmorStand flags
            assert_eq!(r.read_varint().unwrap(), 0);
            assert_eq!(
                r.read_i8().unwrap() as u8,
                armor_stand_flags::SMALL | armor_stand_flags::MARKER
            );
            assert_eq!(r.read_u8().unwrap(), 0xFF);
            assert!(r.is_empty());

            // Non-Player entity (ArmorStand/Mob) sending index 0 does NOT emit Pose at index 6 on 1.14+
            let mob_flags = tr214
                .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                    entity_id: EntityId(800),
                    metadata: EntityMetadata::new().with_entity_flags(0x02),
                })
                .unwrap();
            let mut mr = PacketReader::new(&mob_flags[0].1);
            assert_eq!(mr.read_varint().unwrap(), 800);
            assert_eq!(mr.read_u8().unwrap(), 0);
            assert_eq!(mr.read_varint().unwrap(), 0);
            assert_eq!(mr.read_i8().unwrap(), 0x02);
            assert_eq!(mr.read_u8().unwrap(), 0xFF, "non-Player must NOT emit Pose at index 6");
            assert!(mr.is_empty());
        }

        // 5. PrimedTnt index 16 stripped on native 1.8.9
        {
            let mut tr47 = VersionTranslator::new(ProtocolVersion::V1_8_9);
            tr47.encode_play_clientbound(&PlayClientbound::SpawnObject {
                entity_id: EntityId(900),
                kind: 50,
                x: 0,
                y: 0,
                z: 0,
                pitch: 0,
                yaw: 0,
                data: 0,
                velocity: None,
            })
            .unwrap();
            let mf = tr47
                .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                    entity_id: EntityId(900),
                    metadata: EntityMetadata::new()
                        .with_entity_flags(0x01)
                        .with(16, MetadataValue::Byte(40)),
                })
                .unwrap();
            let mut r = PacketReader::new(&mf[0].1);
            assert_eq!(r.read_varint().unwrap(), 900);
            let dec = EntityMetadata::decode(&mut r).unwrap();
            assert_eq!(dec.get(0), Some(&MetadataValue::Byte(0x01)));
            assert_eq!(dec.get(16), None, "PrimedTnt synthetic index 16 must be stripped on 1.8.9");
        }

        // 6. Lifecycle: JoinGame/Respawn clear state; SetSlot(-1, any_slot) updates carried_item; CloseWindow clears it
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V1_21_4);
            tr.encode_play_clientbound(&PlayClientbound::SpawnPlayer {
                entity_id: EntityId(10),
                player_uuid: offline_uuid("P"),
                x: 0,
                y: 0,
                z: 0,
                yaw: 0,
                pitch: 0,
                current_item: 0,
                metadata: EntityMetadata::new(),
            })
            .unwrap();
            tr.encode_play_clientbound(&PlayClientbound::AttachEntity {
                entity_id: 10,
                vehicle_id: 20,
                leash: false,
            })
            .unwrap();
            // SetSlot with window_id == -1 and slot == 0 (not -1!) still updates carried_item
            tr.encode_play_clientbound(&PlayClientbound::SetSlot {
                window_id: -1,
                slot: 0,
                item: Some(ItemStack::new(264, 5, 0)),
            })
            .unwrap();
            assert!(tr.carried_item.is_some());
            assert!(!tr.entity_kinds.is_empty());
            assert!(!tr.passenger_to_vehicle.is_empty());

            // Clientbound CloseWindow clears carried_item and window cache
            tr.encode_play_clientbound(&PlayClientbound::SetSlot {
                window_id: 2,
                slot: 1,
                item: Some(ItemStack::new(276, 1, 0)),
            })
            .unwrap();
            assert!(tr.window_slot_cache.contains_key(&2));
            tr.encode_play_clientbound(&PlayClientbound::CloseWindow { window_id: 2 })
                .unwrap();
            assert!(tr.carried_item.is_none());
            assert!(!tr.window_slot_cache.contains_key(&2));

            // Respawn clears entity_kinds, passengers, carried_item, window_slot_cache
            tr.encode_play_clientbound(&PlayClientbound::SetSlot {
                window_id: -1,
                slot: -1,
                item: Some(ItemStack::new(265, 2, 0)),
            })
            .unwrap();
            tr.encode_play_clientbound(&PlayClientbound::SetSlot {
                window_id: 0,
                slot: 36,
                item: Some(ItemStack::new(276, 1, 0)),
            })
            .unwrap();
            tr.encode_play_clientbound(&PlayClientbound::Respawn {
                dimension: Dimension::Overworld,
                difficulty: Difficulty::Normal,
                gamemode: GameMode::Survival,
                level_type: "default".to_string(),
            })
            .unwrap();
            assert!(tr.entity_kinds.is_empty());
            assert!(tr.active_hand_entities.is_empty());
            assert!(tr.passenger_to_vehicle.is_empty());
            assert!(tr.vehicle_passengers.is_empty());
            assert!(tr.carried_item.is_none());
            assert!(tr.window_slot_cache.is_empty());
        }
    }

    #[test]
    fn right_click_dedup_1_8_and_1_9_plus_use_item_look_and_click_window_cache() {
        use crate::packets::PacketEncode;

        // 1. Native 1.8.9 right-click deduplication (InteractAt -> Interact & Placement >= 0 -> -1)
        {
            let mut tr47 = VersionTranslator::new(ProtocolVersion::V1_8_9);
            let interact_at = PlayServerbound::UseEntity {
                target_entity_id: EntityId(50),
                action: UseEntityAction::InteractAt {
                    target_x: 0.1,
                    target_y: 0.5,
                    target_z: 0.1,
                },
            };
            let interact_same = PlayServerbound::UseEntity {
                target_entity_id: EntityId(50),
                action: UseEntityAction::Interact,
            };
            let interact_other = PlayServerbound::UseEntity {
                target_entity_id: EntityId(51),
                action: UseEntityAction::Interact,
            };

            assert!(tr47
                .decode_play_serverbound(interact_at.packet_id(), &interact_at.encode_payload())
                .unwrap()
                .is_some());
            // Immediate duplicate Interact for same target -> suppressed!
            assert_eq!(
                tr47.decode_play_serverbound(
                    interact_same.packet_id(),
                    &interact_same.encode_payload()
                )
                .unwrap(),
                None
            );
            // Subsequent standalone Interact -> NOT suppressed!
            assert!(tr47
                .decode_play_serverbound(
                    interact_same.packet_id(),
                    &interact_same.encode_payload()
                )
                .unwrap()
                .is_some());

            // Different target immediately after InteractAt -> NEVER dropped!
            assert!(tr47
                .decode_play_serverbound(interact_at.packet_id(), &interact_at.encode_payload())
                .unwrap()
                .is_some());
            assert!(tr47
                .decode_play_serverbound(
                    interact_other.packet_id(),
                    &interact_other.encode_payload()
                )
                .unwrap()
                .is_some());

            // Expired (>65ms) Interact for same target -> NEVER dropped!
            assert!(tr47
                .decode_play_serverbound(interact_at.packet_id(), &interact_at.encode_payload())
                .unwrap()
                .is_some());
            tr47.last_interact_at =
                Some((EntityId(50), 0, Instant::now() - Duration::from_millis(80)));
            assert!(tr47
                .decode_play_serverbound(
                    interact_same.packet_id(),
                    &interact_same.encode_payload()
                )
                .unwrap()
                .is_some());

            // Block placement face >= 0 followed immediately by face == -1 -> suppressed!
            let place_block = PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(1, 64, 1),
                face: 1,
                held_item: None,
                cursor_x: 8,
                cursor_y: 8,
                cursor_z: 8,
            };
            let use_air = PlayServerbound::PlayerBlockPlacement {
                location: BlockPos::new(-1, -1, -1),
                face: -1,
                held_item: None,
                cursor_x: 0,
                cursor_y: 0,
                cursor_z: 0,
            };
            assert!(tr47
                .decode_play_serverbound(place_block.packet_id(), &place_block.encode_payload())
                .unwrap()
                .is_some());
            assert_eq!(
                tr47.decode_play_serverbound(use_air.packet_id(), &use_air.encode_payload())
                    .unwrap(),
                None
            );
            // Expired (>65ms) -> NOT suppressed!
            assert!(tr47
                .decode_play_serverbound(place_block.packet_id(), &place_block.encode_payload())
                .unwrap()
                .is_some());
            tr47.last_use_item_on = Some((0, None, Instant::now() - Duration::from_millis(80)));
            assert!(tr47
                .decode_play_serverbound(use_air.packet_id(), &use_air.encode_payload())
                .unwrap()
                .is_some());
        }

        // 2. 1.19+ sequence-based dedup (within 250ms), client_tick_end clear, & 1.21+ UseItem look capture
        {
            let ver = ProtocolVersion::V1_21_4;
            let sb = ver.serverbound_ids();
            let mut tr = VersionTranslator::new(ver);

            let mut pw = PacketWriter::new();
            pw.write_varint(0);
            write_versioned_position(&mut pw, BlockPos::new(0, 64, 0), ver);
            pw.write_varint(1);
            pw.write_f32(0.5);
            pw.write_f32(0.5);
            pw.write_f32(0.5);
            pw.write_bool(false);
            pw.write_bool(false);
            pw.write_varint(20); // seq = 20
            assert!(tr
                .decode_play_serverbound(sb.player_block_placement, pw.as_slice())
                .unwrap()
                .is_some());

            // Simulate 100ms elapsed (> 65ms, <= 250ms) with consecutive seq = 21 -> suppressed!
            tr.last_use_item_on =
                Some((0, Some(20), Instant::now() - Duration::from_millis(100)));
            let mut uw21 = PacketWriter::new();
            uw21.write_varint(0);
            uw21.write_varint(21);
            uw21.write_f32(123.5);
            uw21.write_f32(-42.25);
            assert_eq!(
                tr.decode_play_serverbound(sb.use_item, uw21.as_slice()).unwrap(),
                None
            );
            assert_eq!(
                tr.take_use_item_look(),
                None,
                "suppressed UseItem must not store pending_use_item_look"
            );

            // client_tick_end clears last_use_item_on so next-tick UseItem(seq=21) passes through & captures aim!
            assert!(tr
                .decode_play_serverbound(sb.player_block_placement, pw.as_slice())
                .unwrap()
                .is_some());
            assert_eq!(
                tr.decode_play_serverbound(sb.client_tick_end, &[]).unwrap(),
                Some(PlayServerbound::ClientTickEnd)
            );
            assert!(tr
                .decode_play_serverbound(sb.use_item, uw21.as_slice())
                .unwrap()
                .is_some());
            assert_eq!(tr.take_use_item_look(), Some((123.5, -42.25)));
            assert_eq!(tr.take_use_item_look(), None);
        }

        // 3. 1.17+ ClickWindow pre-click slot cache (shift-click, hotbar, drop, & 1.21.5+ HashedStack NBT)
        for ver in [
            ProtocolVersion::V1_17_1,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_3,
        ] {
            let mut tr = VersionTranslator::new(ver);
            let sb = ver.serverbound_ids();

            let shop_sword = ItemStack::new(276, 1, 0)
                .with_display("§b§l钻石剑", ["§7价格：4 绿宝石"])
                .with_enchants(&[(16, 1)]);
            let mut slots = vec![None; 27];
            slots[11] = Some(shop_sword.clone());

            tr.encode_play_clientbound(&PlayClientbound::WindowItems {
                window_id: 3,
                slots,
            })
            .unwrap();

            // Shift-click (mode=1), hotbar 1-9 (mode=2), drop (mode=4), and normal click (mode=0)
            // with empty wire carried_item (or NBT-stripped HashedStack): MUST recover full cached ItemStack + NBT!
            for (mode, send_hashed_item) in [(1i8, false), (2, false), (4, false), (0, true)] {
                let mut cw = PacketWriter::new();
                if ver.protocol >= 768 {
                    cw.write_varint(3);
                } else {
                    cw.write_u8(3);
                }
                cw.write_varint(1); // state_id
                cw.write_i16(11); // slot 11
                cw.write_i8(0); // button
                cw.write_varint(mode as i32);
                cw.write_varint(0); // changed_slots
                if ver.protocol >= 770 {
                    if send_hashed_item {
                        cw.write_bool(true);
                        cw.write_varint(crate::multiversion::items::translate_item_id(276, 0, ver));
                        cw.write_varint(1);
                        cw.write_varint(0);
                        cw.write_varint(0);
                    } else {
                        cw.write_bool(false); // empty HashedStack carried_item
                    }
                } else {
                    encode_slot(&mut cw, &None, ver); // empty carried_item
                }
                let dec = tr
                    .decode_play_serverbound(sb.click_window, cw.as_slice())
                    .unwrap()
                    .unwrap();
                match dec {
                    PlayServerbound::ClickWindow { clicked_item, .. } => {
                        let got = clicked_item.expect("cached shop_sword must be recovered");
                        assert_eq!(got, shop_sword, "NBT/stack mismatch for mode={mode} on {ver}");
                    }
                    other => panic!("unexpected: {other:?}"),
                }
            }

            // Clicking cached EMPTY slot (slot 5) returns None even if wire carried_item has an item!
            let mut ew = PacketWriter::new();
            if ver.protocol >= 768 {
                ew.write_varint(3);
            } else {
                ew.write_u8(3);
            }
            ew.write_varint(1);
            ew.write_i16(5);
            ew.write_i8(0);
            ew.write_varint(0);
            ew.write_varint(0);
            if ver.protocol >= 770 {
                ew.write_bool(true);
                ew.write_varint(crate::multiversion::items::translate_item_id(264, 0, ver));
                ew.write_varint(1);
                ew.write_varint(0);
                ew.write_varint(0);
            } else {
                encode_slot(&mut ew, &Some(ItemStack::new(264, 1, 0)), ver);
            }
            match tr
                .decode_play_serverbound(sb.click_window, ew.as_slice())
                .unwrap()
                .unwrap()
            {
                PlayServerbound::ClickWindow { clicked_item, .. } => {
                    assert_eq!(clicked_item, None, "cached empty slot must decode as None on {ver}");
                }
                other => panic!("unexpected: {other:?}"),
            }

            // Serverbound CloseWindow clears window 3 cache -> subsequent uncached ClickWindow falls back to wire item
            let mut clw = PacketWriter::new();
            if ver.protocol >= 768 {
                clw.write_varint(3);
            } else {
                clw.write_u8(3);
            }
            assert_eq!(
                tr.decode_play_serverbound(sb.close_window, clw.as_slice()).unwrap(),
                Some(PlayServerbound::CloseWindow { window_id: 3 })
            );
            assert!(!tr.window_slot_cache.contains_key(&3));
        }
    }

    #[test]
    fn unsolicited_and_truncated_confirm_teleportation_and_unified_take() {
        let ver = ProtocolVersion::V26_3;
        let sb = ver.serverbound_ids();
        let mut tr = VersionTranslator::new(ver);

        // 1. Unsolicited ConfirmTeleportation (ID 42 never sent) must be ignored!
        let mut unsolicited = PacketWriter::new();
        unsolicited.write_varint(42);
        unsolicited.write_f64(1.0);
        unsolicited.write_f64(2.0);
        unsolicited.write_f64(3.0);
        unsolicited.write_f32(0.0);
        unsolicited.write_f32(0.0);
        assert_eq!(
            tr.decode_play_serverbound(sb.confirm_teleportation, unsolicited.as_slice())
                .unwrap(),
            None
        );
        assert_eq!(tr.take_confirmed_teleport(), None);
        assert_eq!(tr.take_confirmed_teleport_id(), None);
        assert_eq!(tr.take_confirmed_teleport_location(), None);

        // 2. Truncated 26.3+ ConfirmTeleportation (missing 32 trailing bytes) MUST return Err!
        let mut truncated = PacketWriter::new();
        truncated.write_varint(1);
        assert!(matches!(
            tr.decode_play_serverbound(sb.confirm_teleportation, truncated.as_slice()),
            Err(ProtocolError::InvalidFrame(_))
        ));

        // 3. Valid issued PlayerPositionAndLook -> ConfirmTeleportation -> take_confirmed_teleport()
        tr.encode_play_clientbound(&PlayClientbound::PlayerPositionAndLook {
            x: 10.0,
            y: 70.0,
            z: -20.0,
            yaw: 45.0,
            pitch: 10.0,
            flags: 0,
        })
        .unwrap();
        let mut valid = PacketWriter::new();
        valid.write_varint(1);
        valid.write_f64(10.0);
        valid.write_f64(70.0);
        valid.write_f64(-20.0);
        valid.write_f32(45.0);
        valid.write_f32(10.0);
        assert_eq!(
            tr.decode_play_serverbound(sb.confirm_teleportation, valid.as_slice())
                .unwrap(),
            None
        );
        let (tp_id, expected_dest, client_loc) = tr.take_confirmed_teleport().unwrap();
        assert_eq!(tp_id, 1);
        assert_eq!((expected_dest.x, expected_dest.y, expected_dest.z), (10.0, 70.0, -20.0));
        let cloc = client_loc.unwrap();
        assert_eq!((cloc.x, cloc.y, cloc.z, cloc.yaw, cloc.pitch), (10.0, 70.0, -20.0, 45.0, 10.0));
    }

    #[test]
    fn entity_action_matrix_update_block_entity_non_null_and_armor_stand_no_gravity_clear() {
        // 1. EntityAction matrix across 1.8.9, 1.9–1.21.5, and 1.21.6+
        let send_action = |ver: ProtocolVersion, raw_act: i32| {
            let mut tr = VersionTranslator::new(ver);
            let mut w = PacketWriter::new();
            w.write_varint(1);
            w.write_varint(raw_act);
            w.write_varint(0);
            tr.decode_play_serverbound(ver.serverbound_ids().entity_action, w.as_slice())
                .unwrap()
                .map(|p| match p {
                    PlayServerbound::EntityAction { action, .. } => action,
                    other => panic!("unexpected {other:?}"),
                })
        };

        // 1.8.9: 6 = OpenInventory
        assert_eq!(send_action(ProtocolVersion::V1_8_9, 6), Some(EntityActionKind::OpenInventory));

        // 1.9–1.21.5 (107..=770): 6 = StopHorseJump (None!), 7 = OpenInventory, 8 = Elytra (None!)
        for ver in [
            ProtocolVersion::V1_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_5,
        ] {
            assert_eq!(send_action(ver, 0), Some(EntityActionKind::StartSneaking));
            assert_eq!(send_action(ver, 5), Some(EntityActionKind::HorseJump));
            assert_eq!(send_action(ver, 6), None, "action 6 is StopHorseJump on {ver}");
            assert_eq!(send_action(ver, 7), Some(EntityActionKind::OpenInventory), "action 7 is OpenInventory on {ver}");
            assert_eq!(send_action(ver, 8), None, "action 8 is StartElytraFlying on {ver}");
        }

        // 1.21.6+ (>= 771): 4 = StopHorseJump (None), 5 = OpenInventory
        assert_eq!(send_action(ProtocolVersion::V1_21_6, 4), None);
        assert_eq!(send_action(ProtocolVersion::V1_21_6, 5), Some(EntityActionKind::OpenInventory));

        // 2. UpdateBlockEntity with empty/null converted NBT emits `[0x0A, 0x00]` on >= 766 (NEVER bare 0x00!)
        for ver in [ProtocolVersion::V1_20_6, ProtocolVersion::V1_21_5, ProtocolVersion::V26_3] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::UpdateBlockEntity {
                    location: BlockPos::new(1, 64, 2),
                    action: 3, // Beacon (valid on all versions)
                    nbt: Vec::new(), // empty -> convert_block_entity_nbt_for_version returns None
                })
                .unwrap();
            assert_eq!(frames.len(), 1);
            let mut r = PacketReader::new(&frames[0].1);
            let _pos = read_versioned_position(&mut r, ver).unwrap();
            let _type_id = r.read_varint().unwrap();
            assert_eq!(
                r.as_slice(),
                &[0x0A, 0x00],
                "UpdateBlockEntity on {ver} must write empty anonymous compound [0x0A, 0x00]"
            );
        }

        // 3. ArmorStand clearing NO_GRAVITY (0x02) on >= 210 explicitly emits Entity[5] = false!
        let mut tr = VersionTranslator::new(ProtocolVersion::V1_21_4);
        tr.encode_play_clientbound(&PlayClientbound::SpawnMob {
            entity_id: EntityId(77),
            mob_type: 30,
            x: 0,
            y: 0,
            z: 0,
            yaw: 0,
            pitch: 0,
            head_pitch: 0,
            vx: 0,
            vy: 0,
            vz: 0,
            metadata: EntityMetadata::new(),
        })
        .unwrap();
        let clear_frames = tr
            .encode_play_clientbound(&PlayClientbound::EntityMetadata {
                entity_id: EntityId(77),
                metadata: EntityMetadata::new().with_armor_stand_flags(0x01), // NO_GRAVITY cleared!
            })
            .unwrap();
        let mut mr = PacketReader::new(&clear_frames[0].1);
        assert_eq!(mr.read_varint().unwrap(), 77);
        assert_eq!(mr.read_u8().unwrap(), 5); // Entity NoGravity index
        assert_eq!(mr.read_varint().unwrap(), 8); // Boolean
        assert!(!mr.read_bool().unwrap()); // false!
        assert_eq!(mr.read_u8().unwrap(), 15);
        assert_eq!(mr.read_varint().unwrap(), 0);
        assert_eq!(mr.read_i8().unwrap(), 0x01);
        assert_eq!(mr.read_u8().unwrap(), 0xFF);
        assert!(mr.is_empty());
    }

    #[test]
    fn varint_narrowing_signed_chat_limits_login_disconnect_encryption_hashed_stack_bottom_cache_and_teams() {
        let ver = ProtocolVersion::V1_21_5;
        let sb = ver.serverbound_ids();
        let mut tr = VersionTranslator::new(ver);

        // 1. VarInt narrowing rejections
        // CloseWindow window_id = 300 (> u8::MAX) rejected
        let mut w = PacketWriter::new();
        w.write_varint(300);
        assert!(matches!(
            tr.decode_play_serverbound(sb.close_window, w.as_slice()),
            Err(ProtocolError::InvalidEnumValue { name: "CloseWindow.window_id", value: 300 })
        ));

        // ClickWindow mode = 99 rejected
        let mut w_cw = PacketWriter::new();
        w_cw.write_varint(0);
        w_cw.write_varint(1);
        w_cw.write_i16(0);
        w_cw.write_i8(0);
        w_cw.write_varint(99);
        assert!(matches!(
            tr.decode_play_serverbound(sb.click_window, w_cw.as_slice()),
            Err(ProtocolError::InvalidEnumValue { name: "ClickWindow.mode", value: 99 })
        ));

        // PlayerDigging status = 256 rejected (never wraps to 0!)
        let mut w_dig = PacketWriter::new();
        w_dig.write_varint(256);
        write_versioned_position(&mut w_dig, BlockPos::new(0, 64, 0), ver);
        w_dig.write_u8(1);
        w_dig.write_varint(1);
        assert!(matches!(
            tr.decode_play_serverbound(sb.player_digging, w_dig.as_slice()),
            Err(ProtocolError::InvalidEnumValue { name: "PlayerDigging.status", value: 256 })
        ));

        // PlayerBlockPlacement face = 255 rejected (never wraps to -1i8!)
        let mut w_pbp = PacketWriter::new();
        w_pbp.write_varint(0);
        write_versioned_position(&mut w_pbp, BlockPos::new(0, 64, 0), ver);
        w_pbp.write_varint(255);
        w_pbp.write_f32(0.5);
        w_pbp.write_f32(0.5);
        w_pbp.write_f32(0.5);
        w_pbp.write_bool(false);
        w_pbp.write_bool(false);
        w_pbp.write_varint(1);
        assert!(matches!(
            tr.decode_play_serverbound(sb.player_block_placement, w_pbp.as_slice()),
            Err(ProtocolError::InvalidEnumValue { name: "PlayerBlockPlacement.face", value: 255 })
        ));

        // ClientSettings locale > 16 rejected & chat_mode = 99 rejected
        let mut w_loc = PacketWriter::new();
        w_loc.write_string("this_locale_is_over_16");
        w_loc.write_i8(8);
        w_loc.write_varint(0);
        assert!(matches!(
            tr.decode_play_serverbound(sb.client_settings, w_loc.as_slice()),
            Err(ProtocolError::StringTooLong { max: 16, .. })
        ));
        let mut w_cm = PacketWriter::new();
        w_cm.write_string("en_us");
        w_cm.write_i8(8);
        w_cm.write_varint(99);
        assert!(matches!(
            tr.decode_play_serverbound(sb.client_settings, w_cm.as_slice()),
            Err(ProtocolError::InvalidEnumValue { name: "ClientSettings.chat_mode", value: 99 })
        ));

        // 2. Signed chat trailing counts > 64 return Err(InvalidFrame)
        let mut tr192 = VersionTranslator::new(ProtocolVersion::V1_19_2);
        let mut w_chat = PacketWriter::new();
        w_chat.write_string("hi");
        w_chat.write_i64(0); // ts
        w_chat.write_i64(0); // salt
        w_chat.write_byte_array(&[]); // sig
        w_chat.write_bool(false); // signed_preview
        w_chat.write_varint(65); // last_seen > 64!
        assert!(matches!(
            tr192.decode_play_serverbound(
                ProtocolVersion::V1_19_2.serverbound_ids().chat_message,
                w_chat.as_slice()
            ),
            Err(ProtocolError::InvalidFrame(_))
        ));

        let mut w_cmd = PacketWriter::new();
        w_cmd.write_string("say hi");
        w_cmd.write_i64(0);
        w_cmd.write_i64(0);
        w_cmd.write_varint(65); // arg_count > 64!
        assert!(matches!(
            tr.decode_play_serverbound(sb.chat_command_signed, w_cmd.as_slice()),
            Err(ProtocolError::InvalidFrame(_))
        ));

        // 3. encode_login_disconnect downgrades hex colors for < 735
        let tr12 = VersionTranslator::new(ProtocolVersion::V1_12_2);
        let (_, disc_bytes) =
            tr12.encode_login_disconnect(&ChatComponent::text("Bye").with_hex_color("#FFAA00"));
        let disc_json = PacketReader::new(&disc_bytes).read_string().unwrap();
        assert!(!disc_json.contains('#'));
        assert!(disc_json.contains(r#""color":"gold""#));

        // 4. decode_encryption_response returns Err on SignedSalt
        let mut enc_salt = PacketWriter::new();
        enc_salt.write_byte_array(&[1, 2, 3, 4]);
        enc_salt.write_bool(false); // SignedSalt branch!
        enc_salt.write_i64(12345);
        enc_salt.write_byte_array(&[9, 9, 9]);
        assert!(matches!(
            tr192.decode_encryption_response(0x01, enc_salt.as_slice()),
            Err(ProtocolError::InvalidFrame(_))
        ));

        // 5. decode_hashed_stack normalizes air (item_id = 0) and count <= 0 to Ok(None)
        for (item_id, count) in [(0, 1), (1, 0), (-1, 1)] {
            let mut hw = PacketWriter::new();
            hw.write_bool(true);
            hw.write_varint(item_id);
            hw.write_varint(count);
            hw.write_varint(0);
            hw.write_varint(0);
            assert_eq!(
                decode_hashed_stack(&mut PacketReader::new(hw.as_slice()), ver).unwrap(),
                None
            );
        }

        // 6. ClickWindow bottom-slot cache fallback to player inventory `window_id 0`
        let named_sword = ItemStack::new(276, 1, 0)
            .with_display_name("§bExcalibur")
            .with_enchants(&[(16, 5)]);
        tr.encode_play_clientbound(&PlayClientbound::SetSlot {
            window_id: 0,
            slot: 36, // hotbar slot 0 in player inventory
            item: Some(named_sword.clone()),
        })
        .unwrap();
        tr.encode_play_clientbound(&PlayClientbound::OpenWindow {
            window_id: 2,
            window_type: "minecraft:chest".to_string(),
            window_title: ChatComponent::text("Shop"),
            slot_count: 27,
            entity_id: None,
        })
        .unwrap();
        // Server only sent the 27 chest slots in WindowItems (not player bottom slots 27..63)
        tr.encode_play_clientbound(&PlayClientbound::WindowItems {
            window_id: 2,
            slots: vec![None; 27],
        })
        .unwrap();
        // Player clicks slot 27 + 27 = 54 (hotbar slot 0 -> window_id 0 slot 36!) on 1.21.5 HashedStack
        let mut bw = PacketWriter::new();
        bw.write_varint(2); // window_id
        bw.write_varint(1); // state_id
        bw.write_i16(54);   // bottom inventory slot -> 9 + (54 - 27) = 36 in window 0!
        bw.write_i8(0);
        bw.write_varint(0); // mode = pickup
        bw.write_varint(0); // changed_slots = 0
        bw.write_bool(false); // empty carried HashedStack
        match tr
            .decode_play_serverbound(sb.click_window, bw.as_slice())
            .unwrap()
            .unwrap()
        {
            PlayServerbound::ClickWindow { clicked_item, .. } => {
                assert_eq!(clicked_item, Some(named_sword));
            }
            other => panic!("unexpected {other:?}"),
        }

        // 7. Teams & ScoreboardObjective 1.9–1.12.2 UTF-16 safe clamping without trailing `§`
        let mut tr12_team = VersionTranslator::new(ProtocolVersion::V1_12_2);
        let team_frames = tr12_team
            .encode_play_clientbound(&PlayClientbound::Teams {
                team_name: "team_name_over_16_chars".to_string(),
                mode: TeamMode::Create {
                    display_name: format!("{}§aX", "D".repeat(31)),
                    prefix: format!("{}§bY", "P".repeat(15)),
                    suffix: format!("{}§cZ", "S".repeat(15)),
                    friendly_fire: 1,
                    name_tag_visibility: "always".to_string(),
                    color: 15,
                    players: vec![],
                },
            })
            .unwrap();
        let mut tr_r = PacketReader::new(&team_frames[0].1);
        assert_eq!(tr_r.read_string().unwrap(), "team_name_over_1");
        assert_eq!(tr_r.read_i8().unwrap(), 0);
        assert_eq!(tr_r.read_string().unwrap(), "D".repeat(31));
        assert_eq!(tr_r.read_string().unwrap(), "P".repeat(15));
        assert_eq!(tr_r.read_string().unwrap(), "S".repeat(15));
    }

    #[test]
    fn action_bar_mc_119145_legacy_colors_on_1_8_to_1_10_2_and_rich_on_1_11_plus() {
        use crate::packets::{PacketDecode, PacketEncode};
        use a05777mc_types::ChatColor;

        let styled = ChatComponent::from_legacy_str("§a§lHello §cWorld§r!");
        let hex_styled = ChatComponent::text("Gold").with_hex_color("#FFAA00");

        // 1. 1.8.9, 1.9, 1.10.2 (protocol <= 210): ActionBar must flatten into {"text":"§..."}
        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_9,
            ProtocolVersion::V1_10,
        ] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::ChatMessage {
                    message: styled.clone(),
                    position: ChatPosition::ActionBar,
                })
                .unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].0, ver.clientbound_ids().chat);
            let mut r = PacketReader::new(&frames[0].1);
            let wire_json = r.read_string().unwrap();
            assert_eq!(wire_json, r#"{"text":"§a§lHello §cWorld§r!"}"#, "MC-119145 on {ver}");
            assert_eq!(r.read_u8().unwrap(), 2);
            assert!(r.is_empty());

            // Hex color downgrades to nearest legacy § code inside ActionBar
            let hex_frames = tr
                .encode_play_clientbound(&PlayClientbound::ChatMessage {
                    message: hex_styled.clone(),
                    position: ChatPosition::ActionBar,
                })
                .unwrap();
            let mut hr = PacketReader::new(&hex_frames[0].1);
            assert_eq!(hr.read_string().unwrap(), r#"{"text":"§6Gold"}"#, "hex ActionBar on {ver}");
            assert_eq!(hr.read_u8().unwrap(), 2);

            // Regular chat (position 0) still uses structured JSON style fields
            let chat_frames = tr
                .encode_play_clientbound(&PlayClientbound::ChatMessage {
                    message: ChatComponent::text("Hi").color(ChatColor::Green),
                    position: ChatPosition::Chat,
                })
                .unwrap();
            let mut cr = PacketReader::new(&chat_frames[0].1);
            let chat_json = cr.read_string().unwrap();
            assert!(chat_json.contains(r#""color":"green""#), "Chat position keeps JSON on {ver}: {chat_json}");
            assert_eq!(cr.read_u8().unwrap(), 0);
        }

        // Direct PlayClientbound::encode on 1.8.9 also encodes ActionBar with legacy § codes and round-trips
        let direct_pkt = PlayClientbound::ChatMessage {
            message: styled.clone(),
            position: ChatPosition::ActionBar,
        };
        let direct_bytes = direct_pkt.encode_payload();
        let mut dr = PacketReader::new(&direct_bytes);
        assert_eq!(dr.read_string().unwrap(), r#"{"text":"§a§lHello §cWorld§r!"}"#);
        assert_eq!(dr.read_u8().unwrap(), 2);
        let decoded = PlayClientbound::decode(0x02, &mut PacketReader::new(&direct_bytes)).unwrap();
        assert_eq!(decoded, direct_pkt);

        // 2. 1.11+ (>= 315): ActionBar preserves rich JSON / NBT / SystemChat
        for ver in [ProtocolVersion::V1_11, ProtocolVersion::V1_12_2] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::ChatMessage {
                    message: ChatComponent::text("Rich").color(ChatColor::Green),
                    position: ChatPosition::ActionBar,
                })
                .unwrap();
            assert_eq!(frames[0].0, ver.clientbound_ids().chat);
            let mut r = PacketReader::new(&frames[0].1);
            let json = r.read_string().unwrap();
            assert!(json.contains(r#""color":"green""#), "1.11+ ActionBar keeps rich JSON on {ver}: {json}");
            assert_eq!(r.read_u8().unwrap(), 2);
        }
        let mut tr121 = VersionTranslator::new(ProtocolVersion::V1_21_4);
        let frames_121 = tr121
            .encode_play_clientbound(&PlayClientbound::ChatMessage {
                message: styled,
                position: ChatPosition::ActionBar,
            })
            .unwrap();
        assert_eq!(frames_121[0].0, ProtocolVersion::V1_21_4.clientbound_ids().system_chat);
    }

    #[test]
    fn native_1_8_9_empty_chunk_unload_guard_and_update_score_objective_clamp() {
        let mut tr = VersionTranslator::new(ProtocolVersion::V1_8_9);

        // 1. Overworld empty void ChunkData (mask=0, 256 biome bytes) synthesizes empty air section 0
        let biomes = vec![4u8; 256];
        let frames = tr
            .encode_play_clientbound(&PlayClientbound::ChunkData {
                chunk_x: 3,
                chunk_z: -5,
                ground_up_continuous: true,
                primary_bit_mask: 0,
                data: biomes.clone(),
            })
            .unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, 0x21);
        let mut r = PacketReader::new(&frames[0].1);
        assert_eq!(r.read_i32().unwrap(), 3);
        assert_eq!(r.read_i32().unwrap(), -5);
        assert!(r.read_bool().unwrap());
        assert_eq!(r.read_u16().unwrap(), 0x0001);
        let payload = r.read_byte_array().unwrap();
        assert!(r.is_empty());
        assert_eq!(payload.len(), 8192 + 2048 + 2048 + 256);
        assert!(payload[..8192 + 2048].iter().all(|&b| b == 0));
        assert!(payload[8192 + 2048..8192 + 2048 + 2048].iter().all(|&b| b == 0xFF));
        assert_eq!(&payload[8192 + 2048 + 2048..], &biomes[..]);

        // 2. Overworld empty void ChunkDataWithBlockEntities applies the same guard
        let be_frames = tr
            .encode_play_clientbound(&PlayClientbound::ChunkDataWithBlockEntities {
                chunk_x: 1,
                chunk_z: 2,
                ground_up_continuous: true,
                primary_bit_mask: 0,
                data: vec![7u8; 256],
                block_entities: Vec::new(),
            })
            .unwrap();
        assert_eq!(be_frames.len(), 1);
        let mut br = PacketReader::new(&be_frames[0].1);
        assert_eq!(br.read_i32().unwrap(), 1);
        assert_eq!(br.read_i32().unwrap(), 2);
        assert!(br.read_bool().unwrap());
        assert_eq!(br.read_u16().unwrap(), 0x0001);
        let be_payload = br.read_byte_array().unwrap();
        assert_eq!(be_payload.len(), 8192 + 2048 + 2048 + 256);
        assert!(be_payload[8192 + 2048 + 2048..].iter().all(|&b| b == 7));

        // 3. Explicit unload (mask=0, data=[]) MUST remain mask=0 and data=[]
        let unload_frames = tr
            .encode_play_clientbound(&PlayClientbound::ChunkData {
                chunk_x: -2,
                chunk_z: 9,
                ground_up_continuous: true,
                primary_bit_mask: 0,
                data: Vec::new(),
            })
            .unwrap();
        let mut ur = PacketReader::new(&unload_frames[0].1);
        assert_eq!(ur.read_i32().unwrap(), -2);
        assert_eq!(ur.read_i32().unwrap(), 9);
        assert!(ur.read_bool().unwrap());
        assert_eq!(ur.read_u16().unwrap(), 0);
        assert!(ur.read_byte_array().unwrap().is_empty());

        // 4. Nether empty void chunk synthesizes WITHOUT 2048 sky-light bytes
        tr.encode_play_clientbound(&PlayClientbound::Respawn {
            dimension: Dimension::Nether,
            difficulty: Difficulty::Normal,
            gamemode: GameMode::Survival,
            level_type: "default".to_string(),
        })
        .unwrap();
        let nether_frames = tr
            .encode_play_clientbound(&PlayClientbound::ChunkData {
                chunk_x: 0,
                chunk_z: 0,
                ground_up_continuous: true,
                primary_bit_mask: 0,
                data: vec![8u8; 256],
            })
            .unwrap();
        let mut nr = PacketReader::new(&nether_frames[0].1);
        nr.read_i32().unwrap();
        nr.read_i32().unwrap();
        nr.read_bool().unwrap();
        assert_eq!(nr.read_u16().unwrap(), 0x0001);
        assert_eq!(nr.read_byte_array().unwrap().len(), 8192 + 2048 + 256);

        // 5. Native 1.8.9 UpdateScore clamps objective_name to 16 UTF-16 code units without trailing `§`
        let long_obj = format!("{}§aTooLong", "O".repeat(15));
        let score_frames = tr
            .encode_play_clientbound(&PlayClientbound::UpdateScore {
                score_name: "Player1".to_string(),
                action: UpdateScoreAction::CreateOrUpdate,
                objective_name: long_obj,
                value: Some(42),
            })
            .unwrap();
        assert_eq!(score_frames[0].0, 0x3C);
        let mut sr = PacketReader::new(&score_frames[0].1);
        assert_eq!(sr.read_string().unwrap(), "Player1");
        assert_eq!(sr.read_i8().unwrap(), 0);
        let decoded_obj = sr.read_string().unwrap();
        assert!(decoded_obj.encode_utf16().count() <= 16);
        assert!(!decoded_obj.ends_with('§'));
        assert_eq!(decoded_obj, "O".repeat(15));
        assert_eq!(sr.read_varint().unwrap(), 42);
        assert!(sr.is_empty());
    }

    #[test]
    fn brewing_stand_fuel_slot_remapping_on_1_9_plus() {
        let blaze_rod = ItemStack::new(369, 1, 0);
        let diamond = ItemStack::new(264, 3, 0);
        let sword = ItemStack::new(276, 1, 0).with_display_name("§bBrewSword");

        // 1. 1.9+ versions remap brewing stand slots (insert fuel slot 4; shift >= 4 -> +1; click 4 ignored, >= 5 -> -1)
        for ver in [
            ProtocolVersion::V1_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_5,
        ] {
            let mut tr = VersionTranslator::new(ver);
            let sb = ver.serverbound_ids();

            tr.encode_play_clientbound(&PlayClientbound::OpenWindow {
                window_id: 2,
                window_type: "minecraft:brewing_stand".to_string(),
                window_title: ChatComponent::text("Brewing Stand"),
                slot_count: 4,
                entity_id: None,
            })
            .unwrap();

            let mut slots = vec![None; 40];
            slots[3] = Some(blaze_rod.clone());
            slots[4] = Some(diamond.clone()); // first player main inv slot in 1.8.9
            slots[31] = Some(sword.clone()); // hotbar slot 0 in 1.8.9
            let wi = tr
                .encode_play_clientbound(&PlayClientbound::WindowItems {
                    window_id: 2,
                    slots,
                })
                .unwrap();
            let mut wir = PacketReader::new(&wi[0].1);
            let wire_wid = if ver.protocol >= 768 {
                wir.read_varint().unwrap() as u8
            } else {
                wir.read_u8().unwrap()
            };
            assert_eq!(wire_wid, 2);
            let count = if ver.protocol >= 756 {
                let _state = wir.read_varint().unwrap();
                wir.read_varint().unwrap() as usize
            } else {
                wir.read_i16().unwrap() as usize
            };
            assert_eq!(count, 41, "1.9+ brewing stand WindowItems must have 41 slots on {ver}");
            let mut wire_slots = Vec::with_capacity(count);
            for _ in 0..count {
                wire_slots.push(decode_slot(&mut wir, ver).unwrap());
            }
            assert_eq!(wire_slots[3].as_ref().map(|i| i.item_id), Some(369));
            assert_eq!(wire_slots[4], None, "inserted fuel slot 4 must be None on {ver}");
            assert_eq!(wire_slots[5].as_ref().map(|i| i.item_id), Some(264));
            assert_eq!(wire_slots[32].as_ref().map(|i| i.item_id), Some(276));

            // Outbound SetSlot: slot 3 stays 3; slot 4 shifts to 5
            for (canon_slot, expected_wire_slot) in [(3i16, 3i16), (4, 5), (31, 32)] {
                let ss = tr
                    .encode_play_clientbound(&PlayClientbound::SetSlot {
                        window_id: 2,
                        slot: canon_slot,
                        item: Some(diamond.clone()),
                    })
                    .unwrap();
                let mut sr = PacketReader::new(&ss[0].1);
                if ver.protocol >= 768 {
                    assert_eq!(sr.read_varint().unwrap(), 2);
                } else {
                    assert_eq!(sr.read_i8().unwrap(), 2);
                }
                if ver.protocol >= 756 {
                    let _state = sr.read_varint().unwrap();
                }
                assert_eq!(
                    sr.read_i16().unwrap(),
                    expected_wire_slot,
                    "SetSlot remap for canon {canon_slot} on {ver}"
                );
            }

            // Re-seed slot 31 -> wire 32 with sword for ClickWindow cache test
            tr.encode_play_clientbound(&PlayClientbound::SetSlot {
                window_id: 2,
                slot: 31,
                item: Some(sword.clone()),
            })
            .unwrap();

            let encode_click = |wire_slot: i16| -> Vec<u8> {
                let mut cw = PacketWriter::new();
                if ver.protocol >= 768 {
                    cw.write_varint(2);
                } else {
                    cw.write_u8(2);
                }
                if ver.protocol >= 756 {
                    cw.write_varint(1);
                }
                cw.write_i16(wire_slot);
                cw.write_i8(0);
                if ver.protocol < 755 {
                    cw.write_i16(7);
                }
                cw.write_varint(0); // mode
                if ver.protocol >= 755 {
                    cw.write_varint(0); // changed_slots
                }
                if ver.protocol >= 770 {
                    cw.write_bool(false);
                } else {
                    encode_slot(&mut cw, &Some(sword.clone()), ver);
                }
                cw.into_inner()
            };

            // Clicking wire slot 4 (fuel slot) is ignored cleanly
            assert_eq!(
                tr.decode_play_serverbound(sb.click_window, &encode_click(4))
                    .unwrap(),
                None,
                "fuel slot 4 click must be ignored on {ver}"
            );
            // Clicking wire slot 3 stays canonical slot 3
            match tr
                .decode_play_serverbound(sb.click_window, &encode_click(3))
                .unwrap()
                .unwrap()
            {
                PlayServerbound::ClickWindow { slot, .. } => assert_eq!(slot, 3),
                other => panic!("unexpected {other:?}"),
            }
            // Clicking wire slot 32 shifts back to canonical slot 31 with sword preserved
            match tr
                .decode_play_serverbound(sb.click_window, &encode_click(32))
                .unwrap()
                .unwrap()
            {
                PlayServerbound::ClickWindow {
                    slot, clicked_item, ..
                } => {
                    assert_eq!(slot, 31, "wire slot 32 must map back to 31 on {ver}");
                    assert_eq!(clicked_item, Some(sword.clone()));
                }
                other => panic!("unexpected {other:?}"),
            }

            // CloseWindow clears brewing_stand tracking
            tr.encode_play_clientbound(&PlayClientbound::CloseWindow { window_id: 2 })
                .unwrap();
            assert!(!tr.brewing_stand_windows.contains(&2));
        }

        // 2. Native 1.8.9 brewing stand does NOT insert a 5th fuel slot
        let mut tr8 = VersionTranslator::new(ProtocolVersion::V1_8_9);
        tr8.encode_play_clientbound(&PlayClientbound::OpenWindow {
            window_id: 2,
            window_type: "minecraft:brewing_stand".to_string(),
            window_title: ChatComponent::text("Brewing Stand"),
            slot_count: 4,
            entity_id: None,
        })
        .unwrap();
        let wi8 = tr8
            .encode_play_clientbound(&PlayClientbound::WindowItems {
                window_id: 2,
                slots: vec![None; 40],
            })
            .unwrap();
        let mut r8 = PacketReader::new(&wi8[0].1);
        assert_eq!(r8.read_u8().unwrap(), 2);
        assert_eq!(r8.read_i16().unwrap(), 40);
    }

    #[test]
    fn set_slot_neg2_remap_below_756_and_click_window_stale_bottom_cache_fix() {
        let apple = ItemStack::new(260, 4, 0);

        // 1. SetSlot(window_id = -2) on protocol < 756 remaps window_id to 0 and converts player slots
        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_17,
        ] {
            let mut tr = VersionTranslator::new(ver);
            for (player_slot, expected_win0_slot) in [
                (0i16, 36i16),
                (8, 44),
                (9, 9),
                (35, 35),
                (36, 8),
                (37, 7),
                (38, 6),
                (39, 5),
            ] {
                let frames = tr
                    .encode_play_clientbound(&PlayClientbound::SetSlot {
                        window_id: -2,
                        slot: player_slot,
                        item: Some(apple.clone()),
                    })
                    .unwrap();
                assert_eq!(frames.len(), 1);
                assert_eq!(frames[0].0, ver.clientbound_ids().set_slot);
                let mut r = PacketReader::new(&frames[0].1);
                assert_eq!(r.read_i8().unwrap(), 0, "window_id -2 must remap to 0 on {ver}");
                assert_eq!(
                    r.read_i16().unwrap(),
                    expected_win0_slot,
                    "player slot {player_slot} remap on {ver}"
                );
                let dec = decode_slot(&mut r, ver).unwrap().unwrap();
                assert_eq!(dec.item_id, 260);
                assert!(r.is_empty());
            }
        }

        // 1.17.1 (756) keeps native window_id == -2 on the wire
        let mut tr756 = VersionTranslator::new(ProtocolVersion::V1_17_1);
        let frames_756 = tr756
            .encode_play_clientbound(&PlayClientbound::SetSlot {
                window_id: -2,
                slot: 0,
                item: Some(apple.clone()),
            })
            .unwrap();
        let mut r756 = PacketReader::new(&frames_756[0].1);
        assert_eq!(r756.read_i8().unwrap(), -2);
        let _state = r756.read_varint().unwrap();
        assert_eq!(r756.read_i16().unwrap(), 0);

        // 2. Stale bottom-inventory slot cache in open container on 1.17+ (>= 755)
        let old_iron = ItemStack::new(265, 4, 0);
        let new_sword = ItemStack::new(276, 1, 0).with_display_name("§bFreshSword");
        let newer_gapple = ItemStack::new(322, 2, 0).with_display_name("§6FreshGapple");
        let newest_pearl = ItemStack::new(368, 1, 0);

        for ver in [
            ProtocolVersion::V1_17_1,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_5,
        ] {
            let mut tr = VersionTranslator::new(ver);
            let sb = ver.serverbound_ids();

            tr.encode_play_clientbound(&PlayClientbound::OpenWindow {
                window_id: 2,
                window_type: "minecraft:chest".to_string(),
                window_title: ChatComponent::text("Shop"),
                slot_count: 27,
                entity_id: None,
            })
            .unwrap();

            // Server sends full 63-slot WindowItems (27 chest + 36 player), seeding slot 54 (hotbar 0) with old_iron
            let mut chest_slots = vec![None; 63];
            chest_slots[54] = Some(old_iron.clone());
            tr.encode_play_clientbound(&PlayClientbound::WindowItems {
                window_id: 2,
                slots: chest_slots,
            })
            .unwrap();

            // While chest is STILL OPEN, server updates player hotbar 0 via SetSlot(window_id = 0, slot = 36)
            tr.encode_play_clientbound(&PlayClientbound::SetSlot {
                window_id: 0,
                slot: 36,
                item: Some(new_sword.clone()),
            })
            .unwrap();

            let encode_click_54 = || -> Vec<u8> {
                let mut cw = PacketWriter::new();
                if ver.protocol >= 768 {
                    cw.write_varint(2);
                } else {
                    cw.write_u8(2);
                }
                if ver.protocol >= 756 {
                    cw.write_varint(1);
                }
                cw.write_i16(54); // chest bottom slot 54 -> hotbar 0 (win0 slot 36)
                cw.write_i8(0);
                cw.write_varint(0);
                cw.write_varint(0);
                if ver.protocol >= 770 {
                    cw.write_bool(false);
                } else {
                    encode_slot(&mut cw, &None, ver);
                }
                cw.into_inner()
            };

            match tr
                .decode_play_serverbound(sb.click_window, &encode_click_54())
                .unwrap()
                .unwrap()
            {
                PlayServerbound::ClickWindow { clicked_item, .. } => {
                    assert_eq!(
                        clicked_item,
                        Some(new_sword.clone()),
                        "SetSlot(0, 36) must refresh open container cache on {ver}"
                    );
                }
                other => panic!("unexpected {other:?}"),
            }

            // While chest is STILL OPEN, server updates player hotbar 0 via SetSlot(window_id = -2, slot = 0)
            tr.encode_play_clientbound(&PlayClientbound::SetSlot {
                window_id: -2,
                slot: 0,
                item: Some(newer_gapple.clone()),
            })
            .unwrap();
            match tr
                .decode_play_serverbound(sb.click_window, &encode_click_54())
                .unwrap()
                .unwrap()
            {
                PlayServerbound::ClickWindow { clicked_item, .. } => {
                    assert_eq!(
                        clicked_item,
                        Some(newer_gapple.clone()),
                        "SetSlot(-2, 0) must refresh open container cache on {ver}"
                    );
                }
                other => panic!("unexpected {other:?}"),
            }

            // While chest is STILL OPEN, server updates player inventory via WindowItems(window_id = 0)
            let mut inv_slots = vec![None; 45];
            inv_slots[36] = Some(newest_pearl.clone());
            tr.encode_play_clientbound(&PlayClientbound::WindowItems {
                window_id: 0,
                slots: inv_slots,
            })
            .unwrap();
            match tr
                .decode_play_serverbound(sb.click_window, &encode_click_54())
                .unwrap()
                .unwrap()
            {
                PlayServerbound::ClickWindow { clicked_item, .. } => {
                    assert_eq!(
                        clicked_item,
                        Some(newest_pearl.clone()),
                        "WindowItems(0) must refresh open container cache on {ver}"
                    );
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn spawn_mob_type_width_1_9_to_1_10_2_and_resource_pack_status_1_20_3_plus() {
        // 1. SpawnMob entity type is 1-byte u8 on 1.9–1.10.2 (< 315) and VarInt on 1.11+ (>= 315)
        let mob_pkt = PlayClientbound::SpawnMob {
            entity_id: EntityId(77),
            mob_type: 200, // >= 128: u8 is [0xC8] (1 byte); VarInt is [0xC8, 0x01] (2 bytes)
            x: 32,
            y: 64,
            z: -32,
            yaw: 0,
            pitch: 0,
            head_pitch: 0,
            vx: 0,
            vy: 0,
            vz: 0,
            metadata: EntityMetadata::new(),
        };

        for ver in [ProtocolVersion::V1_9, ProtocolVersion::V1_10] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr.encode_play_clientbound(&mob_pkt).unwrap();
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_varint().unwrap(), 77);
            let _uuid = r.read_uuid().unwrap();
            assert_eq!(r.read_u8().unwrap(), 200, "1.9–1.10.2 SpawnMob type must be 1-byte u8 on {ver}");
            assert!((r.read_f64().unwrap() - 1.0).abs() < 1e-6);
            assert!((r.read_f64().unwrap() - 2.0).abs() < 1e-6);
            assert!((r.read_f64().unwrap() - (-1.0)).abs() < 1e-6);
        }

        for ver in [ProtocolVersion::V1_11, ProtocolVersion::V1_12_2] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr.encode_play_clientbound(&mob_pkt).unwrap();
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_varint().unwrap(), 77);
            let _uuid = r.read_uuid().unwrap();
            assert_eq!(r.read_varint().unwrap(), 200, "1.11–1.12.2 SpawnMob type must be VarInt on {ver}");
            assert!((r.read_f64().unwrap() - 1.0).abs() < 1e-6);
            assert!((r.read_f64().unwrap() - 2.0).abs() < 1e-6);
            assert!((r.read_f64().unwrap() - (-1.0)).abs() < 1e-6);
        }

        // 2. ResourcePackStatus 1.20.3+ (>= 765) failure & discard codes
        for ver in [ProtocolVersion::V1_20_4, ProtocolVersion::V1_21_4] {
            let mut tr = VersionTranslator::new(ver);
            let sb = ver.serverbound_ids();
            for (raw_code, expected) in [
                (0, ResourcePackResult::SuccessfullyLoaded),
                (1, ResourcePackResult::Declined),
                (2, ResourcePackResult::FailedDownload),
                (3, ResourcePackResult::Accepted),
                (4, ResourcePackResult::Accepted),
                (5, ResourcePackResult::FailedDownload),
                (6, ResourcePackResult::FailedDownload),
                (7, ResourcePackResult::Declined),
            ] {
                let mut w = PacketWriter::new();
                w.write_uuid(&Uuid::nil());
                w.write_varint(raw_code);
                let decoded = tr
                    .decode_play_serverbound(sb.resource_pack_status, w.as_slice())
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    decoded,
                    PlayServerbound::ResourcePackStatus {
                        hash: String::new(),
                        result: expected,
                    },
                    "ResourcePackStatus raw={raw_code} on {ver}"
                );
            }
        }
    }

    #[test]
    fn open_window_purges_stale_nonzero_window_caches_without_dropping_player_inventory() {
        let mut tr = VersionTranslator::new(ProtocolVersion::V1_21_5);

        // Populate player inventory (window 0)
        tr.encode_play_clientbound(&PlayClientbound::SetSlot {
            window_id: 0,
            slot: 36,
            item: Some(ItemStack::new(276, 1, 0)),
        })
        .unwrap();

        // Repeatedly open new GUI windows (1..=30) without CloseWindow — e.g. BedWars shop menus!
        for wid in 1u8..=30 {
            let wtype = if wid % 2 == 0 {
                "minecraft:brewing_stand"
            } else {
                "minecraft:chest"
            };
            tr.encode_play_clientbound(&PlayClientbound::OpenWindow {
                window_id: wid,
                window_type: wtype.to_string(),
                window_title: ChatComponent::text(format!("Shop #{wid}")),
                slot_count: 27,
                entity_id: None,
            })
            .unwrap();
            tr.encode_play_clientbound(&PlayClientbound::SetSlot {
                window_id: wid as i8,
                slot: 0,
                item: Some(ItemStack::new(35, 16, 14)),
            })
            .unwrap();
        }

        // Only window 0 (player inventory) and the latest open window (30) should remain cached!
        assert_eq!(tr.window_slot_cache.len(), 2);
        assert!(tr.window_slot_cache.contains_key(&0));
        assert!(tr.window_slot_cache.contains_key(&30));
        assert_eq!(tr.window_top_slots.len(), 1);
        assert!(tr.window_top_slots.contains_key(&30));
        assert_eq!(tr.brewing_stand_windows.len(), 1);
        assert!(tr.brewing_stand_windows.contains(&30));
        assert_eq!(
            tr.window_slot_cache.get(&0).and_then(|m| m.get(&36)),
            Some(&Some(ItemStack::new(276, 1, 0)))
        );
    }

    #[test]
    fn preframe_stateless_broadcast_handles_stateless_and_rejects_stateful_packets() {
        use crate::frame::PacketCodec;
        use bytes::BytesMut;

        let stateless_packets = [
            PlayClientbound::KeepAlive { keep_alive_id: 42 },
            PlayClientbound::EntityRelativeMove {
                entity_id: EntityId(7),
                delta_x: 4,
                delta_y: -2,
                delta_z: 8,
                on_ground: true,
            },
            PlayClientbound::EntityHeadLook {
                entity_id: EntityId(7),
                head_yaw: 64,
            },
            PlayClientbound::ChatMessage {
                message: ChatComponent::text("BedWars match starting in 5s!"),
                position: ChatPosition::Chat,
            },
            PlayClientbound::BlockChange {
                location: BlockPos::new(10, 64, -5),
                block_state: BlockState::new(35, 14),
            },
            PlayClientbound::TimeUpdate {
                world_age: 1200,
                time_of_day: 6000,
            },
            PlayClientbound::SoundEffect {
                sound_name: "random.explode".to_string(),
                effect_x: 80,
                effect_y: 512,
                effect_z: -40,
                volume: 1.0,
                pitch: 63,
            },
            PlayClientbound::Effect {
                effect_id: 2002,
                location: BlockPos::new(10, 64, -5),
                data: 16421,
                disable_relative_volume: false,
            },
        ];

        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_3,
        ] {
            let mut dec = PacketCodec::new();
            dec.set_compression(32);

            for pkt in &stateless_packets {
                assert!(is_stateless_play_clientbound(pkt));
                let frames = preframe_stateless_broadcast(ver, 32, pkt)
                    .expect("stateless packet must preframe");
                assert!(!frames.is_empty());

                let mut ref_tr = VersionTranslator::new(ver);
                let expected = ref_tr.encode_play_clientbound(pkt).unwrap();
                assert_eq!(frames.len(), expected.len());
                for (wire, (exp_id, exp_payload)) in frames.iter().zip(expected.iter()) {
                    let mut buf = BytesMut::from(wire.as_ref());
                    let (got_id, got_payload) = dec.try_decode_frame(&mut buf).unwrap().unwrap();
                    assert_eq!(got_id, *exp_id);
                    if !matches!(pkt, PlayClientbound::SoundEffect { .. } if ver.protocol >= 759) {
                        assert_eq!(got_payload, *exp_payload);
                    }
                    assert!(buf.is_empty());
                }
            }

            // Stateful packets MUST return None so per-connection translator state is never bypassed!
            let stateful_packets = [
                PlayClientbound::OpenWindow {
                    window_id: 1,
                    window_type: "minecraft:chest".to_string(),
                    window_title: ChatComponent::text("Shop"),
                    slot_count: 27,
                    entity_id: None,
                },
                PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 36,
                    item: None,
                },
                PlayClientbound::WindowItems {
                    window_id: 0,
                    slots: vec![None; 45],
                },
                PlayClientbound::HeldItemChange { slot: 2 },
                PlayClientbound::DestroyEntities {
                    entity_ids: vec![EntityId(9)],
                },
                PlayClientbound::EntityMetadata {
                    entity_id: EntityId(9),
                    metadata: EntityMetadata::new(),
                },
                PlayClientbound::PlayerPositionAndLook {
                    x: 0.0,
                    y: 64.0,
                    z: 0.0,
                    yaw: 0.0,
                    pitch: 0.0,
                    flags: 0,
                },
            ];
            for pkt in &stateful_packets {
                assert!(!is_stateless_play_clientbound(pkt));
                assert!(preframe_stateless_broadcast(ver, 32, pkt).is_none());
            }
        }
    }

    #[test]
    fn preframe_stateless_packets_into_combines_move_and_head_look_compressed_and_uncompressed() {
        let move_pkt = PlayClientbound::EntityLookAndRelativeMove {
            entity_id: EntityId(77),
            delta_x: 16,
            delta_y: -4,
            delta_z: 8,
            yaw: 64,
            pitch: -12,
            on_ground: true,
        };
        let head_pkt = PlayClientbound::EntityHeadLook {
            entity_id: EntityId(77),
            head_yaw: 64,
        };

        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_3,
        ] {
            let mut ref_tr = VersionTranslator::new(ver);
            let mut expected = ref_tr.encode_play_clientbound(&move_pkt).unwrap();
            expected.extend(ref_tr.encode_play_clientbound(&head_pkt).unwrap());
            assert_eq!(expected.len(), 2);

            for threshold in [-1, 0, 8, 256] {
                let combined = preframe_stateless_broadcast_batch(
                    ver,
                    threshold,
                    &[&move_pkt, &head_pkt],
                )
                .expect("combined batch must preframe");

                let mut codec = crate::frame::PacketCodec::new();
                if threshold >= 0 {
                    codec.set_compression(threshold);
                }
                let mut buf = BytesMut::from(&combined[..]);
                let mut decoded = Vec::new();
                while let Some(frame) = codec.try_decode_frame(&mut buf).unwrap() {
                    decoded.push(frame);
                }
                assert!(buf.is_empty(), "all concatenated frame bytes must be consumed");
                assert_eq!(decoded, expected, "mismatch for ver={ver} threshold={threshold}");
            }
        }

        // Rejecting a batch containing a stateful packet must leave `out` unmodified.
        let mut out = BytesMut::from(&b"prefix"[..]);
        let stateful = PlayClientbound::HeldItemChange { slot: 1 };
        assert!(preframe_stateless_packets_into(
            ProtocolVersion::V1_8_9,
            -1,
            &[&move_pkt, &stateful],
            &mut out
        )
        .is_none());
        assert_eq!(&out[..], b"prefix");
    }

    #[test]
    fn preframe_stateless_1_8_9_preserves_normalization_handlers() {
        let long_score = PlayClientbound::UpdateScore {
            score_name: "A".repeat(64),
            action: UpdateScoreAction::CreateOrUpdate,
            objective_name: "very_long_objective_name_12345".to_string(),
            value: Some(7),
        };
        let action_bar = PlayClientbound::ChatMessage {
            message: ChatComponent::text("Action").color(a05777mc_types::ChatColor::Gold),
            position: ChatPosition::ActionBar,
        };
        let mut ref_tr = VersionTranslator::new(ProtocolVersion::V1_8_9);
        let mut expected = ref_tr.encode_play_clientbound(&long_score).unwrap();
        expected.extend(ref_tr.encode_play_clientbound(&action_bar).unwrap());

        let combined = preframe_stateless_broadcast_batch(
            ProtocolVersion::V1_8_9,
            -1,
            &[&long_score, &action_bar],
        )
        .expect("1.8.9 stateless batch must preframe");

        let mut codec = crate::frame::PacketCodec::new();
        let mut buf = BytesMut::from(&combined[..]);
        let mut decoded = Vec::new();
        while let Some(frame) = codec.try_decode_frame(&mut buf).unwrap() {
            decoded.push(frame);
        }
        assert!(buf.is_empty());
        assert_eq!(
            decoded, expected,
            "1.8.9 stateless pre-framing must preserve UpdateScore clamping and ActionBar legacy normalization"
        );
    }

    #[test]
    fn v26_4_codecs_and_26_3_regression_guard() {
        // 1. JoinGame & Respawn: 26.4 omits `hashed_seed` (i64) & `is_debug` (bool); 26.3 keeps them.
        let join_pkt = PlayClientbound::JoinGame {
            entity_id: EntityId(42),
            gamemode: GameMode::Survival,
            hardcore: false,
            dimension: Dimension::Overworld,
            difficulty: Difficulty::Normal,
            max_players: 100,
            level_type: "flat".to_string(),
            reduced_debug_info: false,
        };
        let respawn_pkt = PlayClientbound::Respawn {
            dimension: Dimension::Overworld,
            difficulty: Difficulty::Normal,
            gamemode: GameMode::Adventure,
            level_type: "flat".to_string(),
        };
        let mut tr263 = VersionTranslator::new(ProtocolVersion::V26_3);
        let mut tr264 = VersionTranslator::new(ProtocolVersion::V26_4);

        let j263 = tr263.encode_play_clientbound(&join_pkt).unwrap();
        let j264 = tr264.encode_play_clientbound(&join_pkt).unwrap();
        assert_eq!(j263[0].0, 0x32);
        assert_eq!(j264[0].0, 0x33);
        assert_eq!(
            j263[0].1.len() - j264[0].1.len(),
            9,
            "26.4 JoinGame must omit 8-byte hashed_seed + 1-byte is_debug (9 bytes shorter than 26.3)"
        );

        let r263 = tr263.encode_play_clientbound(&respawn_pkt).unwrap();
        let r264 = tr264.encode_play_clientbound(&respawn_pkt).unwrap();
        assert_eq!(r263[0].0, 0x54);
        assert_eq!(r264[0].0, 0x55);
        assert_eq!(
            r263[0].1.len() - r264[0].1.len(),
            9,
            "26.4 Respawn must omit 8-byte hashed_seed + 1-byte is_debug (9 bytes shorter than 26.3)"
        );

        // 2. EntityRelativeMove & EntityLookAndRelativeMove: 26.4 adds `start_immediately: bool = false`.
        let rel = PlayClientbound::EntityRelativeMove {
            entity_id: EntityId(7),
            delta_x: 16,
            delta_y: 0,
            delta_z: -8,
            on_ground: true,
        };
        let rel263 = tr263.encode_play_clientbound(&rel).unwrap();
        let rel264 = tr264.encode_play_clientbound(&rel).unwrap();
        assert_eq!(rel263[0].0, 0x36);
        assert_eq!(rel264[0].0, 0x37);
        assert_eq!(rel264[0].1.len() - rel263[0].1.len(), 1);
        {
            let mut r = PacketReader::new(&rel264[0].1);
            assert_eq!(r.read_varint().unwrap(), 7);
            assert_eq!(r.read_varint().unwrap(), 0x03); // onGround=1 | (stepCount=1 << 1)
            assert!(!r.read_bool().unwrap()); // VecDelta.startImmediately = false
            assert_eq!(r.read_varint().unwrap(), 3); // ticks = 3
            assert_eq!(r.read_i16().unwrap(), 16 * 128);
            assert_eq!(r.read_i16().unwrap(), 0);
            assert_eq!(r.read_i16().unwrap(), -8 * 128);
            assert!(r.is_empty());
        }

        // 3. EntityTeleport -> EntityPositionSync: 26.4 adds `start_immediately: bool` & `y_head_rot: f32`.
        let tp = PlayClientbound::EntityTeleport {
            entity_id: EntityId(9),
            x: 320,
            y: 2048,
            z: -160,
            yaw: 64,
            pitch: 16,
            on_ground: true,
        };
        let tp263 = tr263.encode_play_clientbound(&tp).unwrap();
        let tp264 = tr264.encode_play_clientbound(&tp).unwrap();
        assert_eq!(tp263[0].0, 0x23);
        assert_eq!(tp264[0].0, 0x24);
        assert_eq!(
            tp264[0].1.len() - tp263[0].1.len(),
            5,
            "26.4 EntityPositionSync adds 1-byte start_immediately + 4-byte y_head_rot"
        );
        {
            let mut r = PacketReader::new(&tp264[0].1);
            assert_eq!(r.read_varint().unwrap(), 9);
            assert_eq!(r.read_varint().unwrap(), 1); // Stepped
            assert_eq!(r.read_varint().unwrap(), 1); // 1 step
            assert!((r.read_f64().unwrap() - 10.0).abs() < 1e-6);
            assert!((r.read_f64().unwrap() - 64.0).abs() < 1e-6);
            assert!((r.read_f64().unwrap() + 5.0).abs() < 1e-6);
            assert_eq!(r.read_varint().unwrap(), 3); // PositionStep.ticks = 3
            assert!(!r.read_bool().unwrap()); // PositionPath::Stepped.startImmediately = false
            let y_rot = r.read_f32().unwrap();
            let x_rot = r.read_f32().unwrap();
            let y_head_rot = r.read_f32().unwrap();
            assert!((y_rot - 90.0).abs() < 0.01);
            assert!((x_rot - 22.5).abs() < 0.01);
            assert!((y_head_rot - y_rot).abs() < 0.01);
            assert!(r.read_bool().unwrap());
            assert!(r.is_empty());
        }

        // 4. Explosion: 26.4 omits player_knockback & trailing play_sound, wraps particle & sound in Optional,
        //    and emits a separate `add_entity_motion` (0x02) when knockback != 0!
        let exp_kb = PlayClientbound::Explosion {
            x: 12.5,
            y: 65.0,
            z: -4.5,
            radius: 3.0,
            records: Vec::new(),
            player_vx: 0.5,
            player_vy: 0.4,
            player_vz: -0.25,
        };
        let exp264 = tr264.encode_play_clientbound(&exp_kb).unwrap();
        assert_eq!(exp264.len(), 2, "26.4 Explosion with knockback must emit Explode + AddEntityMotion");
        assert_eq!(exp264[0].0, 0x25); // explode on 26.4
        assert_eq!(exp264[1].0, 0x02); // add_entity_motion on 26.4
        {
            let mut r = PacketReader::new(&exp264[0].1);
            assert!((r.read_f64().unwrap() - 12.5).abs() < 1e-6);
            assert!((r.read_f64().unwrap() - 65.0).abs() < 1e-6);
            assert!((r.read_f64().unwrap() + 4.5).abs() < 1e-6);
            assert!((r.read_f32().unwrap() - 3.0).abs() < 1e-6);
            assert_eq!(r.read_i32().unwrap(), 0); // block_count
            assert!(r.read_bool().unwrap()); // Optional<ParticleOptions> present
            let _particle_id = r.read_varint().unwrap();
            assert!(r.read_bool().unwrap()); // Optional<Holder<SoundEvent>> present
            assert_eq!(r.read_varint().unwrap(), 0); // inline SoundEvent
            assert_eq!(r.read_string().unwrap(), "minecraft:entity.generic.explode");
            assert!(!r.read_bool().unwrap()); // no fixed_range
            assert_eq!(r.read_varint().unwrap(), 0); // empty WeightedList
            assert!(r.is_empty(), "trailing bytes in 26.4 Explosion");
        }
        {
            let mut r = PacketReader::new(&exp264[1].1);
            assert_eq!(r.read_varint().unwrap(), 42); // self_entity_id from JoinGame above
            assert!(!r.is_empty()); // LpVec3 bytes present
        }
        let exp_zero = PlayClientbound::Explosion {
            x: 12.5,
            y: 65.0,
            z: -4.5,
            radius: 3.0,
            records: Vec::new(),
            player_vx: 0.0,
            player_vy: 0.0,
            player_vz: 0.0,
        };
        let exp264_zero = tr264.encode_play_clientbound(&exp_zero).unwrap();
        assert_eq!(exp264_zero.len(), 1, "26.4 zero-knockback Explosion emits only Explode");
        assert!(is_stateless_play_clientbound(&exp_zero));
        assert!(!is_stateless_play_clientbound(&exp_kb));

        // 5. Villager & Sheep metadata index shifts (+1 on 26.4 due to AgeableMob.AGE_LOCKED at 17).
        let spawn_villager = PlayClientbound::SpawnMob {
            entity_id: EntityId(500),
            mob_type: 120,
            x: 0,
            y: 2048,
            z: 0,
            yaw: 0,
            pitch: 0,
            head_pitch: 0,
            vx: 0,
            vy: 0,
            vz: 0,
            metadata: EntityMetadata::new(),
        };
        tr263.encode_play_clientbound(&spawn_villager).unwrap();
        tr264.encode_play_clientbound(&spawn_villager).unwrap();
        let mut vmeta = EntityMetadata::new();
        vmeta.set(16, MetadataValue::Int(1)); // 1.8.9 Villager profession = Librarian
        let vpkt = PlayClientbound::EntityMetadata {
            entity_id: EntityId(500),
            metadata: vmeta,
        };
        let vm263 = tr263.encode_play_clientbound(&vpkt).unwrap();
        let vm264 = tr264.encode_play_clientbound(&vpkt).unwrap();
        {
            let mut r3 = PacketReader::new(&vm263[0].1);
            assert_eq!(r3.read_varint().unwrap(), 500);
            assert_eq!(r3.read_u8().unwrap(), 18, "26.3 Villager DATA_VILLAGER_DATA must stay index 18");

            let mut r4 = PacketReader::new(&vm264[0].1);
            assert_eq!(r4.read_varint().unwrap(), 500);
            assert_eq!(r4.read_u8().unwrap(), 19, "26.4 Villager DATA_VILLAGER_DATA must be index 19");
        }

        // 6. 26.4 Login key exchange & apply-options wire codecs
        let kp = crate::X25519KeyPair::from_private_bytes([0x42u8; 32]);
        let (kreq_id, kreq_payload) = tr264.encode_v26_4_key_request(
            0x0102_0304_0506_0708,
            crate::DEFAULT_SERVER_NAME,
            kp.public_key_spki(),
            true,
        );
        assert_eq!(kreq_id, 0x01);
        {
            let mut kr = PacketReader::new(&kreq_payload);
            assert_eq!(kr.read_i64().unwrap(), 0x0102_0304_0506_0708);
            assert_eq!(kr.read_string().unwrap(), "server");
            assert_eq!(kr.read_byte_array().unwrap(), kp.public_key_spki());
            assert!(kr.read_bool().unwrap());
            assert!(kr.is_empty());
        }

        let mut kresp_w = PacketWriter::new();
        kresp_w.write_byte_array(kp.public_key_spki());
        let sig = [0xABu8; 32];
        kresp_w.write_bytes(&sig); // fixedSizeByteArray(32): NO VarInt length prefix!
        let (dec_spki, dec_sig) = tr264
            .decode_v26_4_key_response(0x01, kresp_w.as_slice())
            .unwrap();
        assert_eq!(dec_spki.as_slice(), kp.public_key_spki());
        assert_eq!(dec_sig, sig);
        // Reject trailing bytes & wrong packet ID
        let mut bad_resp = kresp_w.into_inner();
        bad_resp.push(0x00);
        assert!(tr264.decode_v26_4_key_response(0x01, &bad_resp).is_err());
        assert!(tr264.decode_v26_4_key_response(0x02, &[]).is_err());

        let (ao_id, ao_payload) =
            tr264.encode_v26_4_apply_options(crate::LOGIN_OPTION_ENCRYPTION);
        assert_eq!(ao_id, 0x06);
        assert_eq!(ao_payload, vec![0x01]);
        assert!(tr264.decode_v26_4_options_applied(0x05, &[]).is_ok());
        assert!(tr264.decode_v26_4_options_applied(0x05, &[0x00]).is_err());
        assert!(tr264.decode_v26_4_options_applied(0x03, &[]).is_err());
    }

    fn build_compact_compound_nbt(network_nbt: bool, empty_compounds: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(empty_compounds + 16);
        out.push(0x0A); // root TAG_Compound
        if !network_nbt {
            out.extend_from_slice(&0u16.to_be_bytes()); // root name ""
        }
        out.push(0x09); // TAG_List
        out.extend_from_slice(&1u16.to_be_bytes());
        out.push(b'p');
        out.push(0x0A); // elem_type = TAG_Compound
        out.extend_from_slice(&(empty_compounds as i32).to_be_bytes());
        out.resize(out.len() + empty_compounds, 0x00);
        out.push(0x00); // root TAG_End
        out
    }

    fn write_click_window_header(w: &mut PacketWriter, ver: ProtocolVersion, changed_count: i32) {
        if ver.protocol >= 768 {
            w.write_varint(0); // window_id
        } else {
            w.write_u8(0); // window_id
        }
        if ver.protocol >= 756 {
            w.write_varint(1); // state_id
        }
        w.write_i16(36); // slot
        w.write_i8(0); // button
        w.write_varint(0); // mode = 0 (pickup)
        w.write_varint(changed_count);
    }

    #[test]
    fn click_window_1_20_5_shares_nbt_budget_across_changed_slots_and_carried_item() {
        for ver in [ProtocolVersion::V1_20_6, ProtocolVersion::V1_21_4] {
            let mut tr = VersionTranslator::new(ver);
            let click_id = ver.serverbound_ids().click_window;
            let sword_id = crate::multiversion::items::translate_item_id(276, 0, ver);
            let custom_data_id =
                generated::data_component_name_to_id(ver.protocol, "custom_data").unwrap();
            let book_id =
                generated::data_component_name_to_id(ver.protocol, "written_book_content").unwrap();

            // Each slot has 2,000 empty compounds (~2,003 nodes, well under MAX_NBT_NODES = 32,768).
            let custom_nbt = build_compact_compound_nbt(true, 2_000);
            let write_heavy_custom_slot = |w: &mut PacketWriter| {
                w.write_varint(1); // count
                w.write_varint(sword_id);
                w.write_varint(1); // 1 added component
                w.write_varint(0); // 0 removed
                w.write_varint(custom_data_id);
                w.write_bytes(&custom_nbt);
            };

            // 1. Positive regression: 1 changed slot with 2,000 nodes decodes cleanly.
            let mut ok_pkt = PacketWriter::new();
            write_click_window_header(&mut ok_pkt, ver, 1);
            ok_pkt.write_i16(36);
            write_heavy_custom_slot(&mut ok_pkt);
            ok_pkt.write_varint(0); // empty carried item
            let ok_res = tr
                .decode_play_serverbound(click_id, ok_pkt.as_slice())
                .expect("single 2k-node changed slot must succeed");
            assert!(matches!(ok_res, Some(PlayServerbound::ClickWindow { .. })));

            // 2. Attack: 18 changed slots * ~2,003 nodes = ~36,054 > 32,768 -> rejected!
            let mut bad_pkt = PacketWriter::new();
            write_click_window_header(&mut bad_pkt, ver, 18);
            for idx in 0..18i16 {
                bad_pkt.write_i16(idx);
                write_heavy_custom_slot(&mut bad_pkt);
            }
            bad_pkt.write_varint(0); // empty carried item
            let err = tr
                .decode_play_serverbound(click_id, bad_pkt.as_slice())
                .expect_err("18 changed slots exceeding cumulative MAX_NBT_NODES must be rejected");
            assert!(
                matches!(err, ProtocolError::InvalidNbt(ref m) if m.contains("budget")),
                "expected InvalidNbt budget error on {ver}, got {err:?}"
            );

            // 3. Budget continuity into trailing `wire_item` (carried item):
            //    16 changed slots * 2,003 = 32,048 (under 32,768) + carried item 2,003 = 34,051 > 32,768.
            let mut carried_overflow = PacketWriter::new();
            write_click_window_header(&mut carried_overflow, ver, 16);
            for idx in 0..16i16 {
                carried_overflow.write_i16(idx);
                write_heavy_custom_slot(&mut carried_overflow);
            }
            write_heavy_custom_slot(&mut carried_overflow); // trailing carried item tips budget over
            let err_carried = tr
                .decode_play_serverbound(click_id, carried_overflow.as_slice())
                .expect_err("trailing carried item must share budget with changed_slots");
            assert!(
                matches!(err_carried, ProtocolError::InvalidNbt(ref m) if m.contains("budget")),
                "expected InvalidNbt budget error on trailing wire_item ({ver}), got {err_carried:?}"
            );

            // 4. `written_book_content` pages across multiple changed slots share budget via skip_network_nbt_tag.
            let mut book_pkt = PacketWriter::new();
            write_click_window_header(&mut book_pkt, ver, 18);
            for idx in 0..18i16 {
                book_pkt.write_i16(idx);
                book_pkt.write_varint(1);
                book_pkt.write_varint(sword_id);
                book_pkt.write_varint(1);
                book_pkt.write_varint(0);
                book_pkt.write_varint(book_id);
                book_pkt.write_string("T");
                book_pkt.write_bool(false);
                book_pkt.write_string("A");
                book_pkt.write_varint(0);
                book_pkt.write_varint(1); // 1 page
                book_pkt.write_bytes(&custom_nbt);
                book_pkt.write_bool(false);
                book_pkt.write_bool(true);
            }
            book_pkt.write_varint(0);
            let err_book = tr
                .decode_play_serverbound(click_id, book_pkt.as_slice())
                .expect_err("18 written_book_content changed slots must exceed shared NbtBudget");
            assert!(
                matches!(err_book, ProtocolError::InvalidNbt(ref m) if m.contains("budget")),
                "expected InvalidNbt budget error for written_book_content ({ver}), got {err_book:?}"
            );
        }
    }

    #[test]
    fn click_window_1_17_to_1_20_4_shares_read_slot_nbt_budget_across_slots() {
        for ver in [ProtocolVersion::V1_17, ProtocolVersion::V1_20_4] {
            let mut tr = VersionTranslator::new(ver);
            let click_id = ver.serverbound_ids().click_window;
            let sword_id = crate::multiversion::items::translate_item_id(276, 0, ver);
            let slot_nbt = build_compact_compound_nbt(ver.uses_network_nbt(), 2_000);

            let write_legacy_slot = |w: &mut PacketWriter| {
                w.write_bool(true);
                w.write_varint(sword_id);
                w.write_i8(1);
                w.write_bytes(&slot_nbt);
            };

            // Positive regression: 1 changed slot decodes cleanly.
            let mut ok_pkt = PacketWriter::new();
            write_click_window_header(&mut ok_pkt, ver, 1);
            ok_pkt.write_i16(36);
            write_legacy_slot(&mut ok_pkt);
            ok_pkt.write_bool(false); // empty carried item
            let ok_res = tr
                .decode_play_serverbound(click_id, ok_pkt.as_slice())
                .expect("single 2k-node 1.17-1.20.4 changed slot must succeed");
            assert!(matches!(ok_res, Some(PlayServerbound::ClickWindow { .. })));

            // Negative attack: 18 changed slots * ~2,002 nodes = ~36,036 > MAX_NBT_NODES (32,768).
            let mut bad_pkt = PacketWriter::new();
            write_click_window_header(&mut bad_pkt, ver, 18);
            for idx in 0..18i16 {
                bad_pkt.write_i16(idx);
                write_legacy_slot(&mut bad_pkt);
            }
            bad_pkt.write_bool(false);
            let err = tr
                .decode_play_serverbound(click_id, bad_pkt.as_slice())
                .expect_err("cumulative 1.17-1.20.4 ClickWindow slot NBT must exceed NbtBudget");
            assert!(
                matches!(err, ProtocolError::InvalidNbt(ref m) if m.contains("budget")),
                "expected InvalidNbt budget error on {ver}, got {err:?}"
            );

            // Budget continuity into trailing carried item (`16` changed + `1` carried > `32,768`).
            let mut carried_pkt = PacketWriter::new();
            write_click_window_header(&mut carried_pkt, ver, 16);
            for idx in 0..16i16 {
                carried_pkt.write_i16(idx);
                write_legacy_slot(&mut carried_pkt);
            }
            write_legacy_slot(&mut carried_pkt);
            let err_carried = tr
                .decode_play_serverbound(click_id, carried_pkt.as_slice())
                .expect_err("trailing carried item must share read_slot_nbt budget on 1.17-1.20.4");
            assert!(
                matches!(err_carried, ProtocolError::InvalidNbt(ref m) if m.contains("budget")),
                "expected InvalidNbt budget error on carried slot ({ver}), got {err_carried:?}"
            );
        }
    }

    #[test]
    fn creative_inventory_action_1_21_5_enforces_shared_budget_across_delimited_components() {
        let ver = ProtocolVersion::V1_21_5;
        let mut tr = VersionTranslator::new(ver);
        let creative_id = ver.serverbound_ids().creative_inventory_action;
        let sword_id = crate::multiversion::items::translate_item_id(276, 0, ver);
        let custom_data_id =
            generated::data_component_name_to_id(ver.protocol, "custom_data").unwrap();
        let book_id =
            generated::data_component_name_to_id(ver.protocol, "written_book_content").unwrap();

        let chunk_12k = build_compact_compound_nbt(true, 12_000);
        let mut book_payload = PacketWriter::new();
        book_payload.write_string("T");
        book_payload.write_bool(false);
        book_payload.write_string("A");
        book_payload.write_varint(0);
        book_payload.write_varint(2);
        for _ in 0..2 {
            book_payload.write_bytes(&chunk_12k);
            book_payload.write_bool(false);
        }
        book_payload.write_bool(true);

        let mut pkt = PacketWriter::new();
        pkt.write_i16(36);
        pkt.write_varint(1); // count
        pkt.write_varint(sword_id);
        pkt.write_varint(2); // 2 delimited added components
        pkt.write_varint(0); // 0 removed
        pkt.write_varint(custom_data_id);
        pkt.write_byte_array(&chunk_12k);
        pkt.write_varint(book_id);
        pkt.write_byte_array(book_payload.as_slice());

        let err = tr
            .decode_play_serverbound(creative_id, pkt.as_slice())
            .expect_err("CreativeInventoryAction delimited budget exhaustion must not be swallowed");
        assert!(
            matches!(err, ProtocolError::InvalidNbt(ref m) if m.contains("budget")),
            "expected InvalidNbt budget error, got {err:?}"
        );
    }

    #[test]
    fn preframe_stateless_enforces_2_mib_limit_below_protocol_755_and_reexports_ct_eq() {
        // Compressible payload whose uncompressed frame exceeds 2 MiB (2,097,152) but stays well
        // below 8 MiB (MAX_PACKET_SIZE) and compresses to ~2 KiB (< MAX_WIRE_FRAME_SIZE).
        let over_2m = PlayClientbound::PluginMessage {
            channel: "MC|Brand".to_string(),
            data: vec![b'A'; 2 * 1024 * 1024 + 64],
        };

        for legacy_ver in [ProtocolVersion::V1_8_9, ProtocolVersion::V1_16_4] {
            assert!(
                preframe_stateless_broadcast(legacy_ver, 256, &over_2m).is_none(),
                "preframe_stateless_broadcast must reject > 2 MiB payloads for {legacy_ver} (< 755)"
            );
            let mut out = BytesMut::from(&b"sentinel"[..]);
            assert!(
                preframe_stateless_packets_into(legacy_ver, 256, &[&over_2m], &mut out).is_none(),
                "preframe_stateless_packets_into must reject > 2 MiB payloads for {legacy_ver} (< 755)"
            );
            assert_eq!(
                &out[..],
                b"sentinel",
                "failed preframe_stateless_packets_into must leave output buffer unmodified"
            );
        }

        // >= 755 (1.17+ / 1.21.4 protocol 769) allows compressed packets up to MAX_PACKET_SIZE (8 MiB).
        for modern_ver in [ProtocolVersion::V1_17, ProtocolVersion::V1_21_4] {
            let frames = preframe_stateless_broadcast(modern_ver, 256, &over_2m)
                .unwrap_or_else(|| panic!("2 MiB + 64 compressed packet must succeed for {modern_ver}"));
            assert_eq!(frames.len(), 1);
            assert!(!frames[0].is_empty());

            let mut out = BytesMut::new();
            assert!(
                preframe_stateless_packets_into(modern_ver, 256, &[&over_2m], &mut out).is_some(),
                "preframe_stateless_packets_into must accept 2 MiB + 64 compressed packet for {modern_ver}"
            );
            assert!(!out.is_empty());
        }

        // Even on protocol 769, packets exceeding MAX_PACKET_SIZE (8 MiB) must still be rejected.
        let over_8m = PlayClientbound::PluginMessage {
            channel: "MC|Brand".to_string(),
            data: vec![b'A'; crate::frame::MAX_PACKET_SIZE + 64],
        };
        assert!(
            preframe_stateless_broadcast(ProtocolVersion::V1_21_4, 256, &over_8m).is_none(),
            "protocol 769 must still reject payloads exceeding MAX_PACKET_SIZE (8 MiB)"
        );

        // Verify root crate `ct_eq` re-export matches `multiversion::ct_eq`.
        assert!(crate::ct_eq(b"verify-token", b"verify-token"));
        assert!(!crate::ct_eq(b"verify-token", b"verify-tokeN"));
        assert!(crate::multiversion::ct_eq(b"abc", b"abc"));
    }

    #[test]
    fn update_view_distance_and_future_player_digging_status() {
        let pkt = PlayClientbound::UpdateViewDistance { view_distance: 12 };
        assert!(is_stateless_play_clientbound(&pkt));

        for ver in REPRESENTATIVE_VERSIONS.iter().copied().filter(|v| v.protocol < 477) {
            let mut tr = VersionTranslator::new(ver);
            assert!(
                tr.encode_play_clientbound(&pkt).unwrap().is_empty(),
                "UpdateViewDistance must be omitted on {ver} (< 477)"
            );
        }

        let v1_14 = ProtocolVersion::from_protocol(477).unwrap();
        let future =
            ProtocolVersion::from_protocol(ProtocolVersion::LATEST_KNOWN_PROTOCOL + 1).unwrap();
        for ver in std::iter::once(v1_14)
            .chain(REPRESENTATIVE_VERSIONS.iter().copied().filter(|v| v.protocol >= 477))
            .chain(std::iter::once(future))
        {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr.encode_play_clientbound(&pkt).unwrap();
            assert_eq!(frames.len(), 1, "expected 1 UpdateViewDistance frame for {ver}");
            assert_eq!(frames[0].0, ver.clientbound_ids().update_view_distance);
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_varint().unwrap(), 12);
            assert!(r.is_empty());
        }

        // PlayerDigging status 9 on 26.4 (778) and 26.4.1 (779) is forwarded for BadPackets;
        // on future protocols (> 779) it is dropped cleanly while keeping sequence tracking.
        for (ver, expect_none) in [
            (ProtocolVersion::V26_4, false),
            (ProtocolVersion::V26_4_1, false),
            (future, true),
        ] {
            let mut tr = VersionTranslator::new(ver);
            let sb = ver.serverbound_ids();
            let mut dw = PacketWriter::new();
            dw.write_varint(9);
            write_versioned_position(&mut dw, BlockPos::new(1, 64, 1), ver);
            dw.write_u8(1);
            dw.write_varint(88);
            let decoded = tr.decode_play_serverbound(sb.player_digging, dw.as_slice()).unwrap();
            if expect_none {
                assert_eq!(decoded, None);
            } else {
                assert_eq!(
                    decoded,
                    Some(PlayServerbound::PlayerDigging {
                        status: 9,
                        location: BlockPos::new(1, 64, 1),
                        face: 1,
                    })
                );
            }
            assert_eq!(tr.take_action_sequence(), Some(88));
        }

        // Out-of-u8-range status (256) is still rejected on future protocols.
        let mut tr_f = VersionTranslator::new(future);
        let sb_f = future.serverbound_ids();
        let mut dw_bad = PacketWriter::new();
        dw_bad.write_varint(256);
        write_versioned_position(&mut dw_bad, BlockPos::new(1, 64, 1), future);
        dw_bad.write_u8(1);
        dw_bad.write_varint(89);
        assert!(matches!(
            tr_f.decode_play_serverbound(sb_f.player_digging, dw_bad.as_slice()),
            Err(ProtocolError::InvalidEnumValue {
                name: "PlayerDigging.status",
                value: 256
            })
        ));
    }

    #[test]
    fn transaction_ping_pong_across_all_protocols() {
        let mut protocols: Vec<i32> = (47..=ProtocolVersion::LATEST_KNOWN_PROTOCOL)
            .filter(|&p| ProtocolVersion::is_known_protocol(p))
            .collect();
        protocols.push(ProtocolVersion::LATEST_KNOWN_PROTOCOL + 1);

        assert!(is_stateless_play_clientbound(&PlayClientbound::TransactionPing { id: -1 }));

        for p in protocols {
            let ver = ProtocolVersion::from_protocol(p).unwrap();
            let cb = ver.clientbound_ids();
            let sb = ver.serverbound_ids();
            let mut tr = VersionTranslator::new(ver);

            // 1. S->C TransactionPing encoding (stateful & stateless paths match).
            let ping_id = if p < 755 { -321 } else { -123_456 };
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::TransactionPing { id: ping_id })
                .unwrap();
            let stateless = encode_play_clientbound_raw_stateless(
                ver,
                &PlayClientbound::TransactionPing { id: ping_id },
            )
            .expect("TransactionPing must be stateless");
            assert_eq!(frames, stateless, "stateless mismatch on {ver}");
            assert_eq!(frames.len(), 1, "expected 1 TransactionPing frame on {ver}");

            if p < 755 {
                assert_eq!(frames[0].0, cb.confirm_transaction, "cb ping ID on {ver}");
                let [hi, lo] = (ping_id as i16).to_be_bytes();
                assert_eq!(frames[0].1, vec![0, hi, lo, 0], "cb ping payload on {ver}");

                // 2. C->S TransactionPong (window_id=0, negative action_number) decodes cleanly.
                let pong_payload = [0u8, hi, lo, 1u8];
                assert_eq!(
                    tr.decode_play_serverbound(sb.confirm_transaction, &pong_payload)
                        .unwrap(),
                    Some(PlayServerbound::TransactionPong {
                        id: ping_id,
                        accepted: true,
                    }),
                    "sb pong decode on {ver}"
                );

                // Inventory ConfirmTransaction (positive action_number or non-zero window_id) -> Ok(None).
                assert_eq!(
                    tr.decode_play_serverbound(sb.confirm_transaction, &[0, 0, 1, 1])
                        .unwrap(),
                    None,
                    "inventory ConfirmTransaction should be Ok(None) on {ver}"
                );
                assert_eq!(
                    tr.decode_play_serverbound(sb.confirm_transaction, &[2, hi, lo, 1])
                        .unwrap(),
                    None,
                    "non-zero window ConfirmTransaction should be Ok(None) on {ver}"
                );

                // Trailing bytes rejected.
                assert!(
                    tr.decode_play_serverbound(sb.confirm_transaction, &[0, hi, lo, 1, 0xFF])
                        .is_err(),
                    "trailing bytes must fail ConfirmTransaction on {ver}"
                );
            } else {
                assert_eq!(frames[0].0, cb.ping, "cb ping ID on {ver}");
                assert_eq!(
                    frames[0].1,
                    ping_id.to_be_bytes().to_vec(),
                    "cb ping payload on {ver}"
                );

                // 2. C->S Pong (i32) decodes cleanly.
                let pong_payload = ping_id.to_be_bytes();
                assert_eq!(
                    tr.decode_play_serverbound(sb.pong, &pong_payload).unwrap(),
                    Some(PlayServerbound::TransactionPong {
                        id: ping_id,
                        accepted: true,
                    }),
                    "sb pong decode on {ver}"
                );

                // Trailing bytes rejected.
                let mut bad = pong_payload.to_vec();
                bad.push(0xFF);
                assert!(
                    tr.decode_play_serverbound(sb.pong, &bad).is_err(),
                    "trailing bytes must fail Pong on {ver}"
                );
            }
        }
    }

    #[test]
    fn modern_cursor_quantization_and_confirm_transaction_range() {
        // 1. Direct helper checks (XZ: [-0.01, 1.01] -> 0..=16; Y: [-0.01, 1.51] -> 0..=24)
        assert_eq!(encode_modern_cursor_xz(0.0), 0);
        assert_eq!(encode_modern_cursor_xz(0.5), 8);
        assert_eq!(encode_modern_cursor_xz(1.0), 16);
        assert_eq!(encode_modern_cursor_xz(1.25), 255);
        assert_eq!(encode_modern_cursor_xz(-0.5), 255);
        assert_eq!(encode_modern_cursor_xz(f32::NAN), 255);
        assert_eq!(encode_modern_cursor_xz(f32::INFINITY), 255);
        assert_eq!(encode_modern_cursor_xz(f32::NEG_INFINITY), 255);

        assert_eq!(encode_modern_cursor_y(0.0), 0);
        assert_eq!(encode_modern_cursor_y(0.5), 8);
        assert_eq!(encode_modern_cursor_y(1.0), 16);
        assert_eq!(encode_modern_cursor_y(1.25), 20);
        assert_eq!(encode_modern_cursor_y(1.45), 23);
        assert_eq!(encode_modern_cursor_y(1.50), 24);
        assert_eq!(encode_modern_cursor_y(1.60), 255);
        assert_eq!(encode_modern_cursor_y(-0.5), 255);
        assert_eq!(encode_modern_cursor_y(f32::NAN), 255);
        assert_eq!(encode_modern_cursor_y(f32::INFINITY), 255);
        assert_eq!(encode_modern_cursor_y(f32::NEG_INFINITY), 255);

        // 2. Wire PlayerBlockPlacement across 1.12.2 (340), 1.14.4 (498), 1.21.4 (769), 26.3 (777)
        for ver in [
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_14_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_3,
        ] {
            let sb = ver.serverbound_ids();
            let mut tr = VersionTranslator::new(ver);
            let build_place = |fx: f32, fy: f32, fz: f32| -> Vec<u8> {
                let mut pw = PacketWriter::new();
                if ver.protocol >= 477 {
                    pw.write_varint(0); // hand = main
                    write_versioned_position(&mut pw, BlockPos::new(10, 64, 10), ver);
                    pw.write_varint(1); // face = Up
                    pw.write_f32(fx);
                    pw.write_f32(fy);
                    pw.write_f32(fz);
                    pw.write_bool(false); // inside_block
                    if ver.protocol >= 768 {
                        pw.write_bool(false); // world_border_hit
                    }
                    if ver.protocol >= 759 {
                        pw.write_varint(1); // sequence
                    }
                } else {
                    write_versioned_position(&mut pw, BlockPos::new(10, 64, 10), ver);
                    pw.write_varint(1); // face = Up
                    pw.write_varint(0); // hand = main
                    pw.write_f32(fx);
                    pw.write_f32(fy);
                    pw.write_f32(fz);
                }
                pw.into_inner()
            };

            // Legit top face (0.5, 1.0, 0.0) -> (8, 16, 0)
            let ok_pkt = tr
                .decode_play_serverbound(sb.player_block_placement, &build_place(0.5, 1.0, 0.0))
                .unwrap();
            assert_eq!(
                ok_pkt,
                Some(PlayServerbound::PlayerBlockPlacement {
                    location: BlockPos::new(10, 64, 10),
                    face: 1,
                    held_item: None,
                    cursor_x: 8,
                    cursor_y: 16,
                    cursor_z: 0,
                }),
                "1.0f32 cursor must map to 16 on {ver}"
            );

            // Open Shulker Box click (0.5, 1.45, 0.5) -> (8, 23, 8)
            let shulker_pkt = tr
                .decode_play_serverbound(sb.player_block_placement, &build_place(0.5, 1.45, 0.5))
                .unwrap();
            assert_eq!(
                shulker_pkt,
                Some(PlayServerbound::PlayerBlockPlacement {
                    location: BlockPos::new(10, 64, 10),
                    face: 1,
                    held_item: None,
                    cursor_x: 8,
                    cursor_y: 23,
                    cursor_z: 8,
                }),
                "1.45f32 shulker cursor_y must map to 23 on {ver}"
            );

            // Out-of-range cursor_y 1.60f32 -> (8, 255, 8)
            let oob_y_pkt = tr
                .decode_play_serverbound(sb.player_block_placement, &build_place(0.5, 1.60, 0.5))
                .unwrap();
            assert_eq!(
                oob_y_pkt,
                Some(PlayServerbound::PlayerBlockPlacement {
                    location: BlockPos::new(10, 64, 10),
                    face: 1,
                    held_item: None,
                    cursor_x: 8,
                    cursor_y: 255,
                    cursor_z: 8,
                }),
                "1.60f32 cursor_y must map to 255 on {ver}"
            );

            // Out-of-range 1.25f32 & NaN -> 255
            let oob_pkt = tr
                .decode_play_serverbound(
                    sb.player_block_placement,
                    &build_place(1.25, f32::NAN, f32::INFINITY),
                )
                .unwrap();
            assert_eq!(
                oob_pkt,
                Some(PlayServerbound::PlayerBlockPlacement {
                    location: BlockPos::new(10, 64, 10),
                    face: 1,
                    held_item: None,
                    cursor_x: 255,
                    cursor_y: 255,
                    cursor_z: 255,
                }),
                "out-of-range/non-finite float cursors must map to 255 on {ver}"
            );
        }

        // 3. < 755 ConfirmTransaction ignores action_number outside -32000..0 (e.g. -32768, -32001)
        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_16_4,
        ] {
            let sb = ver.serverbound_ids();
            let mut tr = VersionTranslator::new(ver);
            for ignored in [i16::MIN, -32001, 0, 1] {
                let [hi, lo] = ignored.to_be_bytes();
                assert_eq!(
                    tr.decode_play_serverbound(sb.confirm_transaction, &[0, hi, lo, 1])
                        .unwrap(),
                    None,
                    "action_number={ignored} must be ignored on {ver}"
                );
            }
            for action_id in [-32000i16, -1i16] {
                let [hi, lo] = action_id.to_be_bytes();
                assert_eq!(
                    tr.decode_play_serverbound(sb.confirm_transaction, &[0, hi, lo, 1])
                        .unwrap(),
                    Some(PlayServerbound::TransactionPong {
                        id: i32::from(action_id),
                        accepted: true,
                    }),
                    "action_number={action_id} must decode as TransactionPong on {ver}"
                );
            }
        }
    }

    #[test]
    fn confirm_transaction_preserves_unaccepted_flag() {
        for ver in [ProtocolVersion::V1_8_9, ProtocolVersion::V1_16_4] {
            let sb = ver.serverbound_ids();
            let mut tr = VersionTranslator::new(ver);
            let action_id: i16 = -42;
            let [hi, lo] = action_id.to_be_bytes();
            assert_eq!(
                tr.decode_play_serverbound(sb.confirm_transaction, &[0, hi, lo, 0])
                    .unwrap(),
                Some(PlayServerbound::TransactionPong {
                    id: i32::from(action_id),
                    accepted: false,
                }),
                "accepted=false must be preserved on {ver}"
            );
        }
    }

    #[test]
    fn npc_team_encodes_collision_rule_never_on_modern_protocols() {
        let npc_pkt = PlayClientbound::Teams {
            team_name: "_a05777mc_npcs".to_string(),
            mode: TeamMode::Create {
                display_name: String::new(),
                prefix: String::new(),
                suffix: String::new(),
                friendly_fire: 0,
                name_tag_visibility: "never".to_string(),
                color: -1,
                players: vec!["NPC_1".to_string()],
            },
        };

        // 1.9–1.12.2 (107..393): legacy string collision_rule == "never"
        for ver in [ProtocolVersion::V1_9, ProtocolVersion::V1_12_2] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr.encode_play_clientbound(&npc_pkt).unwrap();
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_string().unwrap(), "_a05777mc_npcs");
            assert_eq!(r.read_i8().unwrap(), 0);
            let _disp = r.read_string().unwrap();
            let _pref = r.read_string().unwrap();
            let _suff = r.read_string().unwrap();
            let _ff = r.read_i8().unwrap();
            assert_eq!(r.read_string().unwrap(), "never");
            assert_eq!(
                r.read_string().unwrap(),
                "never",
                "expected collisionRule=never on {ver}"
            );
        }

        // 1.13–1.21.4 (393..770): string collision_rule == "never"
        for ver in [ProtocolVersion::V1_16_4, ProtocolVersion::V1_21_4] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr.encode_play_clientbound(&npc_pkt).unwrap();
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_string().unwrap(), "_a05777mc_npcs");
            assert_eq!(r.read_i8().unwrap(), 0);
            let _disp = crate::multiversion::nbt_text::read_text_component(&mut r, ver).unwrap();
            let _ff = r.read_i8().unwrap();
            assert_eq!(r.read_string().unwrap(), "never");
            assert_eq!(
                r.read_string().unwrap(),
                "never",
                "expected collisionRule=never on {ver}"
            );
        }

        // 1.21.5+ (770..776): VarInt collision_rule == 1 (Never)
        {
            let ver = ProtocolVersion::V1_21_5;
            let mut tr = VersionTranslator::new(ver);
            let frames = tr.encode_play_clientbound(&npc_pkt).unwrap();
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_string().unwrap(), "_a05777mc_npcs");
            assert_eq!(r.read_i8().unwrap(), 0);
            let _disp = crate::multiversion::nbt_text::read_text_component(&mut r, ver).unwrap();
            let _ff = r.read_i8().unwrap();
            assert_eq!(r.read_varint().unwrap(), 1); // Visibility::Never
            assert_eq!(r.read_varint().unwrap(), 1); // CollisionRule::Never
        }

        // 26.2+ (>= 776): VarInt collision_rule == 1 (Never)
        for ver in [ProtocolVersion::V26_2, ProtocolVersion::V26_3] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr.encode_play_clientbound(&npc_pkt).unwrap();
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_string().unwrap(), "_a05777mc_npcs");
            assert_eq!(r.read_i8().unwrap(), 0);
            let _disp = crate::multiversion::nbt_text::read_text_component(&mut r, ver).unwrap();
            let _pref = crate::multiversion::nbt_text::read_text_component(&mut r, ver).unwrap();
            let _suff = crate::multiversion::nbt_text::read_text_component(&mut r, ver).unwrap();
            assert_eq!(r.read_varint().unwrap(), 1); // Visibility::Never
            assert_eq!(r.read_varint().unwrap(), 1); // CollisionRule::Never
        }
    }

    #[test]
    fn chat_command_and_signed_chat_command_enforce_256_char_bound() {
        let ver = ProtocolVersion::V1_21_4;
        let sb = ver.serverbound_ids();
        let mut tr = VersionTranslator::new(ver);

        // Exactly 256 ASCII chars is accepted for both unsigned and signed chat commands.
        let ok_cmd = "a".repeat(256);
        let mut w_ok = PacketWriter::new();
        w_ok.write_string(&ok_cmd);
        let decoded = tr
            .decode_play_serverbound(sb.chat_command, w_ok.as_slice())
            .expect("256-char chat_command must decode")
            .expect("chat_command must yield ChatMessage");
        assert_eq!(
            decoded,
            PlayServerbound::ChatMessage {
                message: format!("/{ok_cmd}"),
            }
        );

        let decoded_signed = tr
            .decode_play_serverbound(sb.chat_command_signed, w_ok.as_slice())
            .expect("256-char chat_command_signed must decode")
            .expect("chat_command_signed must yield ChatMessage");
        assert_eq!(
            decoded_signed,
            PlayServerbound::ChatMessage {
                message: format!("/{ok_cmd}"),
            }
        );

        // 257 chars (and huge VarInt lengths) must be rejected with StringTooLong before allocating.
        let over_cmd = "a".repeat(257);
        let mut w_over = PacketWriter::new();
        w_over.write_string(&over_cmd);
        assert!(matches!(
            tr.decode_play_serverbound(sb.chat_command, w_over.as_slice()),
            Err(ProtocolError::StringTooLong { len: 257, max: 256 })
        ));
        assert!(matches!(
            tr.decode_play_serverbound(sb.chat_command_signed, w_over.as_slice()),
            Err(ProtocolError::StringTooLong { len: 257, max: 256 })
        ));

        // Oversized claimed byte length (e.g. 1 MiB) is rejected immediately without reading body.
        let mut w_huge = PacketWriter::new();
        w_huge.write_varint(1_048_576);
        assert!(matches!(
            tr.decode_play_serverbound(sb.chat_command, w_huge.as_slice()),
            Err(ProtocolError::StringTooLong {
                len: 1_048_576,
                max: 1024
            })
        ));
        assert!(matches!(
            tr.decode_play_serverbound(sb.chat_command_signed, w_huge.as_slice()),
            Err(ProtocolError::StringTooLong {
                len: 1_048_576,
                max: 1024
            })
        ));
    }

    #[test]
    fn effect_packet_translates_splash_potions_and_blockpos_across_all_protocols() {
        let mut protocols: Vec<i32> = (47..=ProtocolVersion::LATEST_KNOWN_PROTOCOL)
            .filter(|&p| ProtocolVersion::is_known_protocol(p))
            .collect();
        protocols.push(ProtocolVersion::LATEST_KNOWN_PROTOCOL + 1);

        let pos = BlockPos::new(-123, 65, 456);
        let legacy_packed = pos.to_packed_i64();
        let modern_packed = ((pos.x as i64 & 0x3FF_FFFF) << 38)
            | ((pos.z as i64 & 0x3FF_FFFF) << 12)
            | (pos.y as i64 & 0xFFF);
        assert_ne!(legacy_packed, modern_packed);

        let potion_cases: &[(i32, i32, bool)] = &[
            (16421, 0xF82423, true),  // Splash Healing II
            (16389, 0xF82423, true),  // Splash Healing I
            (16428, 0x430A09, true),  // Splash Harming II
            (16418, 0x7CAFC6, false), // Splash Speed II
            (16386, 0x7CAFC6, false), // Splash Speed I
            (16451, 0xE49A3A, false), // Splash Fire Resistance
            (16387, 0xE49A3A, false), // Splash Fire Resistance I
            (16417, 0xCD5CAB, false), // Splash Regeneration II
            (16420, 0x4E9331, false), // Splash Poison II
            (16458, 0x5A6C81, false), // Splash Slowness
            (16456, 0x484D48, false), // Splash Weakness
            (16425, 0x932423, false), // Splash Strength II
            (16384, 0x385DC6, false), // Splash Water (default blue)
        ];

        for p in protocols {
            let ver = ProtocolVersion::from_protocol(p).unwrap();
            let cb = ver.clientbound_ids();
            let mut tr = VersionTranslator::new(ver);

            for &(legacy_damage, expected_rgb, is_instant) in potion_cases {
                let pkt = PlayClientbound::Effect {
                    effect_id: 2002,
                    location: pos,
                    data: legacy_damage,
                    disable_relative_volume: false,
                };
                assert!(is_stateless_play_clientbound(&pkt));
                let frames = tr.encode_play_clientbound(&pkt).unwrap();
                assert_eq!(frames.len(), 1, "Effect must emit 1 frame on {ver}");
                let (pid, payload) = &frames[0];
                assert_eq!(*pid, cb.effect, "Effect packet ID mismatch on {ver}");
                assert_eq!(payload.len(), 17, "Effect payload must be 17 bytes on {ver}");

                let mut r = PacketReader::new(payload);
                let wire_eff = r.read_i32().unwrap();
                let raw_pos = r.read_i64().unwrap();
                let wire_data = r.read_i32().unwrap();
                let wire_global = r.read_bool().unwrap();
                assert!(r.is_empty());

                let expected_eff = if p == 47 {
                    2002
                } else if p >= 477 && is_instant {
                    2007
                } else {
                    2002
                };
                let expected_data = if p == 47 { legacy_damage } else { expected_rgb };
                assert_eq!(wire_eff, expected_eff, "effect_id for dmg={legacy_damage} on {ver}");
                assert_eq!(wire_data, expected_data, "data for dmg={legacy_damage} on {ver}");
                assert!(!wire_global);

                let expected_packed = if p >= 477 { modern_packed } else { legacy_packed };
                assert_eq!(raw_pos, expected_packed, "packed BlockPos bit layout on {ver}");
                let mut pos_r = PacketReader::new(&payload[4..12]);
                assert_eq!(read_versioned_position(&mut pos_r, ver).unwrap(), pos);
            }

            // Non-2002 level events pass effect_id, data, and disable_relative_volume unchanged.
            let passthrough = PlayClientbound::Effect {
                effect_id: 1013,
                location: pos,
                data: 7,
                disable_relative_volume: true,
            };
            let frames = tr.encode_play_clientbound(&passthrough).unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].0, cb.effect);
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_i32().unwrap(), 1013);
            assert_eq!(read_versioned_position(&mut r, ver).unwrap(), pos);
            assert_eq!(r.read_i32().unwrap(), 7);
            assert!(r.read_bool().unwrap());
            assert!(r.is_empty());
        }
    }

    #[test]
    fn spawn_object_splash_potion_synthesizes_metadata_across_all_protocols() {
        use crate::multiversion::items::decode_slot;
        use crate::packets::object_type;

        let mut protocols: Vec<i32> = (47..=ProtocolVersion::LATEST_KNOWN_PROTOCOL)
            .filter(|&p| ProtocolVersion::is_known_protocol(p))
            .collect();
        protocols.push(ProtocolVersion::LATEST_KNOWN_PROTOCOL + 1);

        let heal_potion = PlayClientbound::SpawnObject {
            entity_id: EntityId(77),
            kind: object_type::SPLASH_POTION,
            x: 320,
            y: 2080,
            z: -320,
            pitch: 4,
            yaw: -16,
            data: 16421,
            velocity: Some((200, 100, -150)),
        };
        assert!(!is_stateless_play_clientbound(&heal_potion));

        let empty_potion = PlayClientbound::SpawnObject {
            entity_id: EntityId(78),
            kind: object_type::SPLASH_POTION,
            x: 320,
            y: 2080,
            z: -320,
            pitch: 0,
            yaw: 0,
            data: 0,
            velocity: None,
        };

        for p in protocols {
            let ver = ProtocolVersion::from_protocol(p).unwrap();
            let cb = ver.clientbound_ids();
            let mut tr = VersionTranslator::new(ver);
            let frames = tr.encode_play_clientbound(&heal_potion).unwrap();

            if p == 47 {
                // Native 1.8.9 renders red splash healing directly from SpawnObject.data.
                assert_eq!(frames.len(), 1, "1.8.9 should emit only SpawnObject");
                assert_eq!(frames[0].0, 0x0E);
                let mut r = PacketReader::new(&frames[0].1);
                assert_eq!(r.read_varint().unwrap(), 77);
                assert_eq!(r.read_i8().unwrap(), 73);
                assert_eq!(r.read_i32().unwrap(), 320);
                assert_eq!(r.read_i32().unwrap(), 2080);
                assert_eq!(r.read_i32().unwrap(), -320);
                assert_eq!(r.read_i8().unwrap(), 4);
                assert_eq!(r.read_i8().unwrap(), -16);
                assert_eq!(r.read_i32().unwrap(), 16421);
                assert_eq!(r.read_i16().unwrap(), 200);
                assert_eq!(r.read_i16().unwrap(), 100);
                assert_eq!(r.read_i16().unwrap(), -150);
                assert!(r.is_empty());
            } else {
                // 1.9–26.4.1+: SpawnObject + synthesized EntityMetadata(DATA_ITEM_STACK).
                assert_eq!(
                    frames.len(),
                    2,
                    "expected SpawnObject + synthesized EntityMetadata on {ver}"
                );
                assert_eq!(frames[0].0, cb.spawn_object, "frame 0 packet ID on {ver}");
                assert_eq!(frames[1].0, cb.entity_metadata, "frame 1 packet ID on {ver}");

                // Verify SpawnObject entity type ID.
                let mut sr = PacketReader::new(&frames[0].1);
                assert_eq!(sr.read_varint().unwrap(), 77);
                let _uuid = sr.read_uuid().unwrap();
                if p >= 477 {
                    assert_eq!(
                        sr.read_varint().unwrap(),
                        generated::object_type_to_wire(p, 73),
                        "splash_potion entity type on {ver}"
                    );
                } else {
                    assert_eq!(sr.read_i8().unwrap(), 73, "legacy object kind on {ver}");
                }

                // Verify synthesized EntityMetadata entry index, serializer type, Slot payload, terminator.
                let mut mr = PacketReader::new(&frames[1].1);
                assert_eq!(mr.read_varint().unwrap(), 77, "metadata entity_id on {ver}");
                let expected_idx = if p >= 755 {
                    8
                } else if p >= 477 {
                    7
                } else if p >= 210 {
                    6
                } else {
                    5
                };
                assert_eq!(mr.read_u8().unwrap(), expected_idx, "DATA_ITEM_STACK index on {ver}");
                let expected_type = if p >= 761 {
                    7
                } else if p >= 393 {
                    6
                } else {
                    5
                };
                assert_eq!(
                    mr.read_varint().unwrap(),
                    expected_type,
                    "Slot metadata serializer ID on {ver}"
                );
                let decoded_slot = decode_slot(&mut mr, ver)
                    .unwrap_or_else(|e| panic!("failed to decode synthesized potion slot on {ver}: {e}"))
                    .expect("synthesized potion slot must be present");
                assert_eq!(decoded_slot.item_id, 373, "potion item_id on {ver}");
                assert_eq!(decoded_slot.count, 1, "potion count on {ver}");
                assert_eq!(
                    decoded_slot.damage, 16421,
                    "strong_healing splash damage round-trip on {ver}"
                );
                assert_eq!(mr.read_u8().unwrap(), 0xFF, "metadata terminator on {ver}");
                assert!(mr.is_empty(), "trailing bytes in synthesized metadata on {ver}");

                // data == 0 must NOT synthesize trailing EntityMetadata.
                let empty_frames = tr.encode_play_clientbound(&empty_potion).unwrap();
                assert_eq!(
                    empty_frames.len(),
                    1,
                    "data=0 splash potion must not synthesize EntityMetadata on {ver}"
                );
            }
        }
    }

    #[test]
    fn encode_block_change_and_multi_block_change_with_neighbors_across_all_versions() {
        // World containing a connected fence, a straight wall (up=false), an open upper door half,
        // an outer corner stair, and a double chest at negative coordinates.
        let fence_pos = BlockPos::new(-16, 64, -32);
        let wall_pos = BlockPos::new(-15, 64, -32);
        let door_lower_pos = BlockPos::new(-14, 64, -32);
        let door_upper_pos = BlockPos::new(-14, 65, -32);
        let stair_pos = BlockPos::new(-12, 64, -32);
        let chest_pos = BlockPos::new(-9, 64, -32);

        let mut world = HashMap::new();
        world.insert(fence_pos, BlockState::new(85, 0));
        world.insert(BlockPos::new(-17, 64, -32), BlockState::new(165, 0)); // slime West
        world.insert(BlockPos::new(-16, 64, -33), BlockState::new(88, 0)); // soul_sand North

        world.insert(wall_pos, BlockState::new(139, 0));
        world.insert(BlockPos::new(-15, 64, -33), BlockState::new(139, 0)); // wall North
        world.insert(BlockPos::new(-15, 64, -31), BlockState::new(139, 0)); // wall South

        world.insert(door_lower_pos, BlockState::new(64, 1 | 4)); // South, open
        world.insert(door_upper_pos, BlockState::new(64, 8 | 1)); // upper, hinge Right

        world.insert(stair_pos, BlockState::new(53, 0)); // East-facing oak stair
        world.insert(BlockPos::new(-11, 64, -32), BlockState::new(53, 2)); // South-facing front stair -> OuterRight

        world.insert(chest_pos, BlockState::new(54, 3)); // South-facing chest
        world.insert(BlockPos::new(-8, 64, -32), BlockState::new(54, 3)); // East partner -> ChestType::Right

        let lookup = |p: BlockPos| world.get(&p).copied();

        let all_versions = [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_9_4,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_13,
            ProtocolVersion::V1_13_2,
            ProtocolVersion::V1_14_4,
            ProtocolVersion::V1_16,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_17_1,
            ProtocolVersion::V1_18_2,
            ProtocolVersion::V1_19_4,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_3,
            ProtocolVersion::V26_4,
            ProtocolVersion::V26_4_1,
        ];

        let cases = [
            (fence_pos, world[&fence_pos], "connected fence"),
            (wall_pos, world[&wall_pos], "straight cobblestone wall"),
            (door_upper_pos, world[&door_upper_pos], "open upper door half"),
            (chest_pos, world[&chest_pos], "double chest"),
            (stair_pos, world[&stair_pos], "outer corner stair"),
        ];

        for ver in all_versions {
            let ids = ver.clientbound_ids_ref();
            let mut tr = VersionTranslator::new(ver);

            // 1. Single BlockChange wire verification across ALL protocol versions
            for &(pos, st, label) in &cases {
                let frames = encode_block_change_with_neighbors(pos, st, ver, lookup);
                assert_eq!(frames.len(), 1, "{label} on {ver}");
                assert_eq!(frames[0].0, ids.block_change, "{label} packet_id on {ver}");

                let mut r = PacketReader::new(&frames[0].1);
                let dec_pos = read_versioned_position(&mut r, ver).unwrap();
                let dec_state = r.read_varint().unwrap();
                assert!(r.is_empty(), "trailing bytes in BlockChange for {label} on {ver}");
                assert_eq!(dec_pos, pos, "{label} pos round-trip on {ver}");

                let expected_state = translate_block_state_with_neighbors(st, pos, ver, lookup);
                assert_eq!(dec_state, expected_state, "{label} state ID on {ver}");

                if ver.uses_flattened_blocks() {
                    // Must differ from naive neighborless translation!
                    assert_ne!(
                        dec_state,
                        translate_block_state(st, ver),
                        "{label} on {ver} must include neighbor-resolved state"
                    );
                } else {
                    assert_eq!(dec_state, st.0 as i32, "legacy {label} on {ver}");
                }

                // VersionTranslator::encode_play_clientbound_with_neighbors must match byte-for-byte
                let via_tr = tr
                    .encode_play_clientbound_with_neighbors(
                        &PlayClientbound::BlockChange {
                            location: pos,
                            block_state: st,
                        },
                        lookup,
                    )
                    .unwrap();
                assert_eq!(via_tr, frames, "VersionTranslator BlockChange mismatch on {ver}");
            }

            // 2. MultiBlockChange wire verification across ALL protocol versions
            //    All 5 blocks lie in chunk (-1, -2), section 4 (y = 64..65).
            let records: Vec<BlockChangeRecord> = cases
                .iter()
                .map(|&(pos, st, _)| {
                    BlockChangeRecord::new(
                        pos.x.rem_euclid(16) as u8,
                        pos.y as u8,
                        pos.z.rem_euclid(16) as u8,
                        st,
                    )
                })
                .collect();
            let mbc_frames =
                encode_multi_block_change_with_neighbors(-1, -2, &records, ver, lookup);
            assert_eq!(mbc_frames.len(), 1, "single section MultiBlockChange on {ver}");
            assert_eq!(mbc_frames[0].0, ids.multi_block_change);

            let mut mr = PacketReader::new(&mbc_frames[0].1);
            if ver.protocol < 751 {
                assert_eq!(mr.read_i32().unwrap(), -1);
                assert_eq!(mr.read_i32().unwrap(), -2);
                assert_eq!(mr.read_varint().unwrap() as usize, cases.len());
                for &(pos, st, label) in &cases {
                    let horiz = mr.read_u8().unwrap();
                    let y = mr.read_u8().unwrap();
                    let wire_state = mr.read_varint().unwrap();
                    assert_eq!(horiz >> 4, pos.x.rem_euclid(16) as u8);
                    assert_eq!(horiz & 0x0F, pos.z.rem_euclid(16) as u8);
                    assert_eq!(y, pos.y as u8);
                    assert_eq!(
                        wire_state,
                        translate_block_state_with_neighbors(st, pos, ver, lookup),
                        "MultiBlockChange {label} on {ver}"
                    );
                }
            } else {
                let sec_pos = mr.read_i64().unwrap();
                assert_eq!((sec_pos >> 42) as i32, -1);
                assert_eq!(((sec_pos << 22) >> 42) as i32, -2);
                assert_eq!(((sec_pos << 44) >> 44) as i32, 4);
                if ver.protocol < 763 {
                    assert!(!mr.read_bool().unwrap()); // suppress_light_updates
                }
                assert_eq!(mr.read_varint().unwrap() as usize, cases.len());
                for &(pos, st, label) in &cases {
                    let packed = mr.read_varlong().unwrap() as u64;
                    let wire_state = (packed >> 12) as i32;
                    let lx = ((packed >> 8) & 0x0F) as u8;
                    let lz = ((packed >> 4) & 0x0F) as u8;
                    let ly = (packed & 0x0F) as u8;
                    assert_eq!(lx, pos.x.rem_euclid(16) as u8);
                    assert_eq!(lz, pos.z.rem_euclid(16) as u8);
                    assert_eq!(ly, (pos.y & 0x0F) as u8);
                    assert_eq!(
                        wire_state,
                        translate_block_state_with_neighbors(st, pos, ver, lookup),
                        "MultiBlockChange {label} on {ver}"
                    );
                }
            }
            assert!(mr.is_empty(), "trailing bytes in MultiBlockChange on {ver}");

            let via_tr_mbc = tr
                .encode_play_clientbound_with_neighbors(
                    &PlayClientbound::MultiBlockChange {
                        chunk_x: -1,
                        chunk_z: -2,
                        records: records.clone(),
                    },
                    lookup,
                )
                .unwrap();
            assert_eq!(via_tr_mbc, mbc_frames);
        }

        // 3. 1.12.2 red bed BlockChange & MultiBlockChange must preserve UpdateBlockEntity follow-up
        let bed_pos = BlockPos::new(1, 64, 2);
        let bed_bc = encode_block_change_with_neighbors(
            bed_pos,
            BlockState::new(26, 0),
            ProtocolVersion::V1_12_2,
            |_| None,
        );
        assert_eq!(bed_bc.len(), 2);
        assert_eq!(bed_bc[0].0, ProtocolVersion::V1_12_2.clientbound_ids_ref().block_change);
        assert_eq!(
            bed_bc[1].0,
            ProtocolVersion::V1_12_2.clientbound_ids_ref().update_block_entity
        );

        let bed_mbc = encode_multi_block_change_with_neighbors(
            0,
            0,
            &[BlockChangeRecord::new(1, 64, 2, BlockState::new(26, 0))],
            ProtocolVersion::V1_12_2,
            |_| None,
        );
        assert_eq!(bed_mbc.len(), 2);
        assert_eq!(
            bed_mbc[0].0,
            ProtocolVersion::V1_12_2.clientbound_ids_ref().multi_block_change
        );
        assert_eq!(
            bed_mbc[1].0,
            ProtocolVersion::V1_12_2.clientbound_ids_ref().update_block_entity
        );

        // 4. VersionTranslator::encode_play_clientbound_with_neighbors on ChunkData matches
        //    translate_chunk_data_with_neighbors (including UpdateLight on 1.16.4)
        let mut sec0 = vec![BlockState::AIR; 4096];
        let fence_idx = (4 << 8) | (2 << 4) | 15; // (15, 4, 2) on East seam of chunk (0, 0)
        sec0[fence_idx] = BlockState::new(85, 0);
        let mut raw_chunk = Vec::with_capacity(8192 + 2048 + 2048 + 256);
        for st in &sec0 {
            raw_chunk.extend_from_slice(&st.0.to_le_bytes());
        }
        raw_chunk.extend_from_slice(&[0u8; 2048]);
        raw_chunk.extend_from_slice(&[0xFFu8; 2048]);
        raw_chunk.extend_from_slice(&[1u8; 256]);

        let ext_lookup = |p: BlockPos| (p == BlockPos::new(16, 4, 2)).then_some(BlockState::new(1, 0));
        let chunk_pkt = PlayClientbound::ChunkData {
            chunk_x: 0,
            chunk_z: 0,
            ground_up_continuous: true,
            primary_bit_mask: 0x0001,
            data: raw_chunk.clone(),
        };
        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_13_2,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_4_1,
        ] {
            let mut tr = VersionTranslator::new(ver);
            let with_nb = tr
                .encode_play_clientbound_with_neighbors(&chunk_pkt, ext_lookup)
                .unwrap();
            let without_nb = tr.encode_play_clientbound(&chunk_pkt).unwrap();
            if (477..=756).contains(&ver.protocol) {
                assert_eq!(with_nb.len(), 2, "UpdateLight + ChunkData on {ver}");
                assert_eq!(with_nb[0].0, ver.clientbound_ids_ref().update_light);
                assert_eq!(with_nb[1].0, ver.clientbound_ids_ref().chunk_data);
                assert_ne!(with_nb[1].1, without_nb[1].1, "seam neighbor must change chunk bytes on {ver}");
            } else {
                assert_eq!(with_nb.len(), 1);
                assert_eq!(with_nb[0].0, ver.clientbound_ids_ref().chunk_data);
                if ver.uses_flattened_blocks() {
                    assert_ne!(
                        with_nb[0].1, without_nb[0].1,
                        "seam neighbor must change chunk bytes on {ver}"
                    );
                } else {
                    assert_eq!(with_nb[0].1, without_nb[0].1, "1.8.9 chunk bytes unchanged");
                }
            }
        }
    }

    #[test]
    fn water_bucket_sound_and_crafting_table_protocol_across_versions() {
        use crate::packets::play::clientbound::PlayClientbound;
        use crate::packets::play::serverbound::PlayServerbound;

        // 1. Water bucket sound mapping (`game.neutral.swim.splash`) across 1.8.9, 1.20.4, 1.21.4, 26.4.1.
        assert_eq!(
            map_1_8_sound_name("game.neutral.swim.splash", ProtocolVersion::V1_8_9).as_ref(),
            "game.neutral.swim.splash"
        );
        for ver in [
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_4_1,
        ] {
            assert_eq!(
                map_1_8_sound_name("game.neutral.swim.splash", ver).as_ref(),
                "minecraft:entity.generic.splash",
                "game.neutral.swim.splash must map to minecraft:entity.generic.splash on {ver}"
            );
        }

        // 2. `minecraft:crafting_table` OpenWindow + 46-slot WindowItems + SetSlot + ClickWindow
        //    across 1.8.9, 1.20.4, 1.21.4, and 26.4.1.
        let open_pkt = PlayClientbound::OpenWindow {
            window_id: 52,
            window_type: "minecraft:crafting_table".to_string(),
            window_title: ChatComponent::text("Crafting"),
            slot_count: 0,
            entity_id: None,
        };
        let mut slots_46: Vec<Option<ItemStack>> = vec![None; 46];
        slots_46[0] = Some(ItemStack::new(276, 1, 0)); // Diamond sword output
        slots_46[2] = Some(ItemStack::new(264, 1, 0)); // Diamond top
        slots_46[5] = Some(ItemStack::new(264, 1, 0)); // Diamond mid
        slots_46[8] = Some(ItemStack::new(280, 1, 0)); // Stick bottom
        slots_46[10] = Some(ItemStack::new(5, 16, 0)); // Planks in main inv slot 9
        let items_pkt = PlayClientbound::WindowItems {
            window_id: 52,
            slots: slots_46.clone(),
        };
        let set_out_pkt = PlayClientbound::SetSlot {
            window_id: 52,
            slot: 0,
            item: Some(ItemStack::new(276, 1, 0)),
        };

        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_4_1,
        ] {
            let mut tr = VersionTranslator::new(ver);

            // OpenWindow
            let open_frames = tr.encode_play_clientbound(&open_pkt).unwrap();
            assert_eq!(open_frames.len(), 1);
            let mut r = PacketReader::new(&open_frames[0].1);
            if ver == ProtocolVersion::V1_8_9 {
                assert_eq!(open_frames[0].0, 0x2D);
                assert_eq!(r.read_u8().unwrap(), 52);
                assert_eq!(r.read_string().unwrap(), "minecraft:crafting_table");
                let _title = r.read_string().unwrap();
                assert_eq!(
                    r.read_u8().unwrap(),
                    0,
                    "1.8.9 crafting table OpenWindow MUST use number_of_slots = 0"
                );
            } else {
                assert_eq!(open_frames[0].0, ver.clientbound_ids_ref().open_window);
                assert_eq!(r.read_varint().unwrap(), 52);
                let expected_menu = generated::menu_by_name(ver.protocol, "crafting")
                    .expect("crafting menu id");
                assert_eq!(
                    r.read_varint().unwrap(),
                    expected_menu,
                    "crafting menu id mismatch on {ver}"
                );
                assert_eq!(tr.window_top_slots.get(&52), Some(&10));
            }

            // WindowItems (46 slots: 0 output + 1..=9 grid + 10..=45 inv)
            let items_frames = tr.encode_play_clientbound(&items_pkt).unwrap();
            assert_eq!(items_frames.len(), 1);
            let mut ri = PacketReader::new(&items_frames[0].1);
            if ver == ProtocolVersion::V1_8_9 {
                assert_eq!(items_frames[0].0, 0x30);
                assert_eq!(ri.read_u8().unwrap(), 52);
                assert_eq!(ri.read_i16().unwrap(), 46);
            } else {
                assert_eq!(items_frames[0].0, ver.clientbound_ids_ref().window_items);
                if ver.protocol >= 768 {
                    assert_eq!(ri.read_varint().unwrap(), 52);
                } else {
                    assert_eq!(ri.read_u8().unwrap(), 52);
                }
                let _state_id = ri.read_varint().unwrap();
                assert_eq!(
                    ri.read_varint().unwrap(),
                    46,
                    "WindowItems for crafting table must send all 46 slots on {ver}"
                );
            }

            // SetSlot(52, 0, Diamond Sword)
            let set_frames = tr.encode_play_clientbound(&set_out_pkt).unwrap();
            assert_eq!(set_frames.len(), 1);
            if ver.protocol >= 755 {
                assert_eq!(
                    tr.window_slot_cache.get(&52).and_then(|m| m.get(&0)),
                    Some(&Some(ItemStack::new(276, 1, 0))),
                    "SetSlot(52, 0) must update crafting window cache on {ver}"
                );
            }

            // ClickWindow(52, slot=0, mode=0, button=0)
            let mut cw = PacketWriter::new();
            if ver == ProtocolVersion::V1_8_9 {
                cw.write_u8(52);
                cw.write_i16(0);
                cw.write_i8(0);
                cw.write_i16(1);
                cw.write_i8(0);
                cw.write_slot(&Some(ItemStack::new(276, 1, 0)));
            } else {
                if ver.protocol >= 768 {
                    cw.write_varint(52);
                } else {
                    cw.write_u8(52);
                }
                cw.write_varint(1); // state_id
                cw.write_i16(0); // slot 0 (output)
                cw.write_i8(0); // button 0
                cw.write_varint(0); // mode 0
                cw.write_varint(0); // 0 changed_slots
                if ver.protocol >= 770 {
                    cw.write_bool(false); // empty HashedStack carried item
                } else {
                    encode_slot(&mut cw, &None, ver);
                }
            }
            let sb_id = if ver == ProtocolVersion::V1_8_9 {
                0x0E
            } else {
                ver.serverbound_ids_ref().click_window
            };
            let decoded = tr
                .decode_play_serverbound(sb_id, cw.as_slice())
                .expect("decode crafting table ClickWindow");
            match decoded {
                Some(PlayServerbound::ClickWindow {
                    window_id,
                    slot,
                    button,
                    mode,
                    clicked_item,
                    ..
                }) => {
                    assert_eq!(window_id, 52);
                    assert_eq!(slot, 0);
                    assert_eq!(button, 0);
                    assert_eq!(mode, 0);
                    assert_eq!(
                        clicked_item,
                        Some(ItemStack::new(276, 1, 0)),
                        "ClickWindow(52, 0) must resolve diamond sword on {ver}"
                    );
                }
                other => panic!("unexpected ClickWindow decode on {ver}: {other:?}"),
            }
        }
    }

    #[test]
    fn enchanting_table_and_exp_bottle_protocol_across_versions() {
        use crate::multiversion::items::decode_slot;
        use crate::packets::play::clientbound::PlayClientbound;
        use crate::packets::play::serverbound::PlayServerbound;

        // 1. OpenWindow("minecraft:enchanting_table") + 38-slot WindowItems + WindowProperty
        //    (enchantment clue remapping including 1.21.4 vs 26.4.1 `lunge` shift) + EnchantItem.
        let open_pkt = PlayClientbound::OpenWindow {
            window_id: 60,
            window_type: "minecraft:enchanting_table".to_string(),
            window_title: ChatComponent::text("Enchant"),
            slot_count: 2, // Must be forced to 0 on < 1.14 (1.8.9..=1.13.2)!
            entity_id: None,
        };
        let sword = ItemStack::new(276, 1, 0);
        let lapis = ItemStack::new(351, 32, 4);
        let exp_bottle = ItemStack::new(384, 16, 0);

        let mut slots_38: Vec<Option<ItemStack>> = vec![None; 38];
        slots_38[0] = Some(sword.clone());
        slots_38[1] = Some(lapis.clone());
        slots_38[29] = Some(exp_bottle.clone()); // hotbar slot 0 (window 0 slot 36 -> 2 + 27 = 29)
        let items_pkt = PlayClientbound::WindowItems {
            window_id: 60,
            slots: slots_38.clone(),
        };

        let test_versions = [
            (ProtocolVersion::V1_8_9, 16i16, 48i16, 61i16, 62i16),
            (ProtocolVersion::V1_12_2, 16i16, 48i16, 61i16, 62i16),
            (ProtocolVersion::V1_20_4, 13i16, 24i16, 28i16, 29i16),
            (ProtocolVersion::V1_20_6, 13i16, 24i16, 28i16, 29i16),
            (ProtocolVersion::V1_21_4, 32i16, 25i16, 20i16, 21i16),
            (ProtocolVersion::V26_4_1, 33i16, 26i16, 20i16, 22i16),
        ];

        for &(ver, exp_sharp, exp_power, exp_lots, exp_lure) in &test_versions {
            let mut tr = VersionTranslator::new(ver);
            let cb_ids = ver.clientbound_ids_ref();
            let sb_ids = ver.serverbound_ids_ref();

            // OpenWindow
            let open_frames = tr.encode_play_clientbound(&open_pkt).unwrap();
            assert_eq!(open_frames.len(), 1);
            assert_eq!(open_frames[0].0, cb_ids.open_window);
            assert!(tr.open_window_is_enchanting(60));
            let mut r = PacketReader::new(&open_frames[0].1);
            if ver.protocol < 477 {
                assert_eq!(r.read_u8().unwrap(), 60);
                assert_eq!(r.read_string().unwrap(), "minecraft:enchanting_table");
                let _title = r.read_string().unwrap();
                assert_eq!(
                    r.read_u8().unwrap(),
                    0,
                    "OpenWindow for enchanting_table MUST force slot_count = 0 on {ver}"
                );
            } else {
                assert_eq!(r.read_varint().unwrap(), 60);
                let expected_menu = generated::menu_by_name(ver.protocol, "enchantment")
                    .expect("enchantment menu id");
                assert_eq!(
                    r.read_varint().unwrap(),
                    expected_menu,
                    "enchantment menu id mismatch on {ver}"
                );
                assert_eq!(tr.window_top_slots.get(&60), Some(&2));
            }

            // WindowItems: exact 38 slots (2 top + 36 player inv, no offhand padding)
            let items_frames = tr.encode_play_clientbound(&items_pkt).unwrap();
            assert_eq!(items_frames.len(), 1);
            assert_eq!(items_frames[0].0, cb_ids.window_items);
            let mut ri = PacketReader::new(&items_frames[0].1);
            if ver.protocol >= 768 {
                assert_eq!(ri.read_varint().unwrap(), 60);
            } else {
                assert_eq!(ri.read_u8().unwrap(), 60);
            }
            if ver.protocol >= 756 {
                let _state_id = ri.read_varint().unwrap();
                assert_eq!(
                    ri.read_varint().unwrap(),
                    38,
                    "enchanting table WindowItems must send exact 38 slots on {ver}"
                );
            } else {
                assert_eq!(
                    ri.read_i16().unwrap(),
                    38,
                    "enchanting table WindowItems must send exact 38 slots on {ver}"
                );
            }

            // Verify SetSlot(0, 36) mirrors into enchanting table slot 29 (top_slots=2 + 27)
            if ver.protocol >= 755 {
                let updated_lapis = Some(ItemStack::new(351, 64, 4));
                tr.encode_play_clientbound(&PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 36,
                    item: updated_lapis.clone(),
                })
                .unwrap();
                assert_eq!(
                    tr.window_slot_cache.get(&60).and_then(|m| m.get(&29)),
                    Some(&updated_lapis),
                    "SetSlot(0, 36) must mirror to enchanting table slot 29 on {ver}"
                );
            }

            // WindowProperty: helper to encode and decode wire (window_id, property, value)
            let mut check_prop = |prop: i16, val: i16, expected_val: i16| {
                let frames = tr
                    .encode_play_clientbound(&PlayClientbound::WindowProperty {
                        window_id: 60,
                        property: prop,
                        value: val,
                    })
                    .unwrap();
                assert_eq!(frames.len(), 1);
                assert_eq!(frames[0].0, cb_ids.window_property, "window_property id on {ver}");
                let mut pr = PacketReader::new(&frames[0].1);
                let wid = if ver.protocol >= 768 {
                    pr.read_varint().unwrap()
                } else {
                    pr.read_u8().unwrap() as i32
                };
                assert_eq!(wid, 60);
                assert_eq!(pr.read_i16().unwrap(), prop);
                assert_eq!(
                    pr.read_i16().unwrap(),
                    expected_val,
                    "WindowProperty({prop}, {val}) wire value mismatch on {ver}"
                );
                assert!(pr.is_empty());
            };

            // Non-clue properties pass through unchanged
            check_prop(0, 7, 7);
            check_prop(2, 30, 30);
            check_prop(3, 0x1230, 0x1230);
            check_prop(7, 4, 4);

            // Enchantment clue ID translation (`16`=Sharpness, `48`=Power, `61`=Luck of the Sea, `62`=Lure)
            check_prop(4, 16, exp_sharp);
            check_prop(5, 48, exp_power);
            check_prop(6, 61, exp_lots);
            check_prop(6, 62, exp_lure);

            // Clearing enchantment clues (`property 4..=6`, value `-1`) emits 1 frame on 1.8.9
            // and 2 frames `[(prop, -1), (prop + 3, -1)]` on 1.9+ (`1.12.2`, `1.20.4`, `1.20.6`, `1.21.4`, `26.4.1`)
            let decode_prop_frames = |frames: &[(i32, Vec<u8>)]| -> Vec<(i16, i16)> {
                frames
                    .iter()
                    .map(|(id, payload)| {
                        assert_eq!(*id, cb_ids.window_property, "window_property id on {ver}");
                        let mut pr = PacketReader::new(payload);
                        let wid = if ver.protocol >= 768 {
                            pr.read_varint().unwrap()
                        } else {
                            pr.read_u8().unwrap() as i32
                        };
                        assert_eq!(wid, 60);
                        let p = pr.read_i16().unwrap();
                        let v = pr.read_i16().unwrap();
                        assert!(pr.is_empty());
                        (p, v)
                    })
                    .collect()
            };
            for clue_prop in 4..=6_i16 {
                let clear_frames = tr
                    .encode_play_clientbound(&PlayClientbound::WindowProperty {
                        window_id: 60,
                        property: clue_prop,
                        value: -1,
                    })
                    .unwrap();
                let decoded = decode_prop_frames(&clear_frames);
                if ver == ProtocolVersion::V1_8_9 {
                    assert_eq!(
                        decoded,
                        vec![(clue_prop, -1)],
                        "WindowProperty(60, {clue_prop}, -1) must emit 1 frame on 1.8.9"
                    );
                } else {
                    assert_eq!(
                        decoded,
                        vec![(clue_prop, -1), (clue_prop + 3, -1)],
                        "WindowProperty(60, {clue_prop}, -1) must clear both clue ID and level on {ver}"
                    );
                }
            }

            // Packed 1.8.9 clue `(16 | (3 << 8))` passes through on 1.8.9 and splits cleanly on 1.9+
            let packed_frames = tr
                .encode_play_clientbound(&PlayClientbound::WindowProperty {
                    window_id: 60,
                    property: 4,
                    value: 16 | (3 << 8),
                })
                .unwrap();
            let packed_decoded = decode_prop_frames(&packed_frames);
            if ver == ProtocolVersion::V1_8_9 {
                assert_eq!(packed_decoded, vec![(4, 16 | (3 << 8))]);
            } else {
                assert_eq!(packed_decoded, vec![(4, exp_sharp), (7, 3)]);
            }

            // Unmapped packed clue `(99 | (3 << 8))` passes through on 1.8.9 and clears both `(4, -1)` & `(7, -1)` on 1.9+
            let unmapped_packed_frames = tr
                .encode_play_clientbound(&PlayClientbound::WindowProperty {
                    window_id: 60,
                    property: 4,
                    value: 99 | (3 << 8),
                })
                .unwrap();
            let unmapped_decoded = decode_prop_frames(&unmapped_packed_frames);
            if ver == ProtocolVersion::V1_8_9 {
                assert_eq!(unmapped_decoded, vec![(4, 99 | (3 << 8))]);
            } else {
                assert_eq!(
                    unmapped_decoded,
                    vec![(4, -1), (7, -1)],
                    "unmapped packed clue must emit [(4, -1), (7, -1)] on {ver}"
                );
            }

            // EnchantItem decoding across all versions
            let mut ew = PacketWriter::new();
            if ver.protocol >= 768 {
                ew.write_varint(60);
                ew.write_varint(2);
            } else {
                ew.write_i8(60);
                ew.write_i8(2);
            }
            let decoded_ench = tr
                .decode_play_serverbound(sb_ids.enchant_item, ew.as_slice())
                .expect("decode EnchantItem");
            assert_eq!(
                decoded_ench,
                Some(PlayServerbound::EnchantItem {
                    window_id: 60,
                    enchantment: 2,
                }),
                "EnchantItem decode mismatch on {ver}"
            );

            // Multi-byte VarInt window_id (130 >= 128) on 1.21.2+ vs u8 on < 1.21.2
            if ver.protocol >= 768 {
                let mut ew_hi = PacketWriter::new();
                ew_hi.write_varint(130);
                ew_hi.write_varint(1);
                assert_eq!(ew_hi.as_slice().len(), 3); // 2-byte VarInt(130) + 1-byte VarInt(1)
                assert_eq!(
                    tr.decode_play_serverbound(sb_ids.enchant_item, ew_hi.as_slice())
                        .unwrap(),
                    Some(PlayServerbound::EnchantItem {
                        window_id: 130,
                        enchantment: 1,
                    })
                );

                // Out-of-range VarInt window_id / button_id rejected cleanly
                let mut ew_bad_wid = PacketWriter::new();
                ew_bad_wid.write_varint(300);
                ew_bad_wid.write_varint(0);
                assert!(matches!(
                    tr.decode_play_serverbound(sb_ids.enchant_item, ew_bad_wid.as_slice()),
                    Err(ProtocolError::InvalidEnumValue {
                        name: "EnchantItem.window_id",
                        value: 300
                    })
                ));

                let mut ew_bad_btn = PacketWriter::new();
                ew_bad_btn.write_varint(60);
                ew_bad_btn.write_varint(200);
                assert!(matches!(
                    tr.decode_play_serverbound(sb_ids.enchant_item, ew_bad_btn.as_slice()),
                    Err(ProtocolError::InvalidEnumValue {
                        name: "EnchantItem.enchantment",
                        value: 200
                    })
                ));

                // Outbound WindowProperty with window_id = 130 encodes 2-byte VarInt
                let hi_prop = tr
                    .encode_play_clientbound(&PlayClientbound::WindowProperty {
                        window_id: 130,
                        property: 0,
                        value: 15,
                    })
                    .unwrap();
                assert_eq!(hi_prop[0].1.len(), 6); // 2-byte VarInt(130) + i16(0) + i16(15)
                let mut hr = PacketReader::new(&hi_prop[0].1);
                assert_eq!(hr.read_varint().unwrap(), 130);
                assert_eq!(hr.read_i16().unwrap(), 0);
                assert_eq!(hr.read_i16().unwrap(), 15);
            }

            // CloseWindow clears enchanting_table_windows so subsequent WindowProperty is NOT remapped
            tr.encode_play_clientbound(&PlayClientbound::CloseWindow { window_id: 60 })
                .unwrap();
            assert!(!tr.open_window_is_enchanting(60));
        }

        // Verify non-enchanting container (Furnace) does NOT remap property 4..=6 on 26.4.1
        {
            let mut tr = VersionTranslator::new(ProtocolVersion::V26_4_1);
            tr.encode_play_clientbound(&PlayClientbound::OpenWindow {
                window_id: 61,
                window_type: "minecraft:furnace".to_string(),
                window_title: ChatComponent::text("Furnace"),
                slot_count: 3,
                entity_id: None,
            })
            .unwrap();
            assert!(!tr.open_window_is_enchanting(61));
            let frames = tr
                .encode_play_clientbound(&PlayClientbound::WindowProperty {
                    window_id: 61,
                    property: 4,
                    value: 16,
                })
                .unwrap();
            assert_eq!(frames.len(), 1);
            let mut pr = PacketReader::new(&frames[0].1);
            assert_eq!(pr.read_varint().unwrap(), 61);
            assert_eq!(pr.read_i16().unwrap(), 4);
            assert_eq!(pr.read_i16().unwrap(), 16, "furnace property 4 must not be remapped");
            let neg_frames = tr
                .encode_play_clientbound(&PlayClientbound::WindowProperty {
                    window_id: 61,
                    property: 4,
                    value: -1,
                })
                .unwrap();
            assert_eq!(
                neg_frames.len(),
                1,
                "furnace property 4 with -1 must not emit synthetic property 7"
            );
        }

        // 2. Verify SpawnObject(75) (`experience_bottle`) across 1.8.9, 1.20.4, 1.21.4, 26.4.1
        //    and across all modern protocols via `object_type_to_wire`.
        let exp_spawn = PlayClientbound::SpawnObject {
            entity_id: EntityId(750),
            kind: 75,
            x: 320,
            y: 2048,
            z: -320,
            pitch: 0,
            yaw: 0,
            data: 0,
            velocity: Some((100, 200, -100)),
        };
        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_4_1,
        ] {
            let mut tr = VersionTranslator::new(ver);
            let frames = tr.encode_play_clientbound(&exp_spawn).unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].0, ver.clientbound_ids_ref().spawn_object);
            let mut r = PacketReader::new(&frames[0].1);
            assert_eq!(r.read_varint().unwrap(), 750);
            if ver == ProtocolVersion::V1_8_9 {
                assert_eq!(r.read_i8().unwrap(), 75);
            } else {
                let _uuid = r.read_uuid().unwrap();
                let wire_type = r.read_varint().unwrap();
                let expected = generated::entity_type_by_name(ver.protocol, "experience_bottle")
                    .expect("experience_bottle entity type");
                assert_eq!(
                    wire_type, expected,
                    "SpawnObject(75) entity type mismatch on {ver}"
                );
            }
        }
        for p in 393..=ProtocolVersion::LATEST_KNOWN_PROTOCOL {
            if ProtocolVersion::is_known_protocol(p) {
                assert_eq!(
                    generated::object_type_to_wire(p, 75),
                    generated::entity_type_by_name(p, "experience_bottle").unwrap(),
                    "object_type_to_wire(75) mismatch on protocol {p}"
                );
            }
        }

        // 3. Verify ITEM_EXP_BOTTLE (384) & Lapis Lazuli (351:4) round-trip across 1.8.9, 1.20.4, 1.21.4, 26.4.1
        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_4_1,
        ] {
            for item in [&exp_bottle, &lapis] {
                let slot = Some(item.clone());
                let mut w = PacketWriter::new();
                if ver == ProtocolVersion::V1_8_9 {
                    w.write_slot(&slot);
                    let mut r = PacketReader::new(w.as_slice());
                    assert_eq!(r.read_slot().unwrap(), slot, "1.8.9 slot round-trip failed");
                } else {
                    encode_slot(&mut w, &slot, ver);
                    let mut r = PacketReader::new(w.as_slice());
                    let decoded = decode_slot(&mut r, ver).unwrap();
                    assert_eq!(
                        decoded, slot,
                        "item ({}:{}) round-trip failed on {ver}",
                        item.item_id, item.damage
                    );
                    assert!(r.is_empty());
                }
            }
        }
    }

    #[test]
    fn anvil_protocol_across_versions() {
        use crate::packets::play::clientbound::PlayClientbound;
        use crate::packets::play::serverbound::PlayServerbound;
        use crate::packets::PacketEncode;

        let open_pkt = PlayClientbound::OpenWindow {
            window_id: 54,
            window_type: "minecraft:anvil".to_string(),
            window_title: ChatComponent::text("Repair & Name"),
            slot_count: 3, // Must be forced to 0 on < 1.14 (1.8.9..=1.13.2)!
            entity_id: None,
        };
        let sword = ItemStack::new(276, 1, 10);
        let diamond = ItemStack::new(264, 4, 0);
        let book = ItemStack::new(403, 1, 0);

        let mut slots_39: Vec<Option<ItemStack>> = vec![None; 39];
        slots_39[0] = Some(sword.clone());
        slots_39[1] = Some(diamond.clone());
        slots_39[30] = Some(book.clone()); // hotbar slot 0 (window 0 slot 36 -> 3 + 27 = 30)
        let items_pkt = PlayClientbound::WindowItems {
            window_id: 54,
            slots: slots_39,
        };

        // (version, expected_menu_id_if_477_plus)
        let test_versions = [
            (ProtocolVersion::V1_8_9, None),
            (ProtocolVersion::V1_12_2, None),
            (ProtocolVersion::V1_13_2, None),
            (ProtocolVersion::V1_14_4, Some(7)),
            (ProtocolVersion::V1_19_4, Some(7)),
            (ProtocolVersion::V1_20_2, Some(7)),
            (ProtocolVersion::V1_20_4, Some(8)),
            (ProtocolVersion::V1_21_4, Some(8)),
            (ProtocolVersion::V26_1, Some(8)),
            (ProtocolVersion::V26_3, Some(8)),
            (ProtocolVersion::V26_4_1, Some(9)),
        ];

        for &(ver, expected_menu) in &test_versions {
            let mut tr = VersionTranslator::new(ver);
            let cb_ids = ver.clientbound_ids_ref();
            let sb_ids = ver.serverbound_ids_ref();

            // 1. OpenWindow("minecraft:anvil")
            let open_frames = tr.encode_play_clientbound(&open_pkt).unwrap();
            assert_eq!(open_frames.len(), 1);
            assert_eq!(open_frames[0].0, cb_ids.open_window);
            assert!(!tr.open_window_is_enchanting(54));
            let mut r = PacketReader::new(&open_frames[0].1);
            if ver.protocol < 477 {
                assert_eq!(r.read_u8().unwrap(), 54);
                assert_eq!(r.read_string().unwrap(), "minecraft:anvil");
                let _title = r.read_string().unwrap();
                assert_eq!(
                    r.read_u8().unwrap(),
                    0,
                    "OpenWindow for minecraft:anvil MUST force slot_count = 0 on {ver}"
                );
                assert!(r.is_empty());
            } else {
                assert_eq!(r.read_varint().unwrap(), 54);
                let wire_menu = r.read_varint().unwrap();
                let reg_menu =
                    generated::menu_by_name(ver.protocol, "anvil").expect("anvil menu id");
                assert_eq!(wire_menu, reg_menu, "anvil menu id mismatch on {ver}");
                assert_eq!(
                    Some(wire_menu),
                    expected_menu,
                    "expected anvil menu id mismatch on {ver}"
                );
                assert_eq!(tr.window_top_slots.get(&54), Some(&3));
            }

            // 2. WindowItems: exact 39 slots (3 top + 36 player inv, no offhand padding)
            let items_frames = tr.encode_play_clientbound(&items_pkt).unwrap();
            assert_eq!(items_frames.len(), 1);
            assert_eq!(items_frames[0].0, cb_ids.window_items);
            let mut ri = PacketReader::new(&items_frames[0].1);
            if ver.protocol >= 768 {
                assert_eq!(ri.read_varint().unwrap(), 54);
            } else {
                assert_eq!(ri.read_u8().unwrap(), 54);
            }
            if ver.protocol >= 756 {
                let _state_id = ri.read_varint().unwrap();
                assert_eq!(
                    ri.read_varint().unwrap(),
                    39,
                    "anvil WindowItems must send exact 39 slots on {ver}"
                );
            } else {
                assert_eq!(
                    ri.read_i16().unwrap(),
                    39,
                    "anvil WindowItems must send exact 39 slots on {ver}"
                );
            }

            // Verify bidirectional slot mirroring `3..=38 <-> 9..=44` on 1.17+ (`>= 755`)
            if ver.protocol >= 755 {
                assert_eq!(
                    tr.window_slot_cache.get(&0).and_then(|m| m.get(&36)),
                    Some(&Some(book.clone())),
                    "anvil WindowItems slot 30 must mirror into player inventory slot 36 on {ver}"
                );
                let updated_diamond = Some(ItemStack::new(264, 16, 0));
                tr.encode_play_clientbound(&PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 36,
                    item: updated_diamond.clone(),
                })
                .unwrap();
                assert_eq!(
                    tr.window_slot_cache.get(&54).and_then(|m| m.get(&30)),
                    Some(&updated_diamond),
                    "SetSlot(0, 36) must mirror into anvil slot 30 on {ver}"
                );
                let updated_sword = Some(ItemStack::new(276, 1, 0));
                tr.encode_play_clientbound(&PlayClientbound::SetSlot {
                    window_id: 54,
                    slot: 30,
                    item: updated_sword.clone(),
                })
                .unwrap();
                assert_eq!(
                    tr.window_slot_cache.get(&0).and_then(|m| m.get(&36)),
                    Some(&updated_sword),
                    "SetSlot(54, 30) must mirror back into player inventory slot 36 on {ver}"
                );
            }

            // 3. WindowProperty(54, 0, 5): repair cost passes through cleanly on ALL versions
            //    and non-enchanting anvil window does NOT trigger enchanting clue remapping on 4..=6.
            for &(prop, val) in &[(0i16, 5i16), (0, 39), (4, 16)] {
                let prop_frames = tr
                    .encode_play_clientbound(&PlayClientbound::WindowProperty {
                        window_id: 54,
                        property: prop,
                        value: val,
                    })
                    .unwrap();
                assert_eq!(prop_frames.len(), 1);
                assert_eq!(prop_frames[0].0, cb_ids.window_property);
                let mut pr = PacketReader::new(&prop_frames[0].1);
                let wid = if ver.protocol >= 768 {
                    pr.read_varint().unwrap()
                } else {
                    pr.read_u8().unwrap() as i32
                };
                assert_eq!(wid, 54);
                assert_eq!(pr.read_i16().unwrap(), prop);
                assert_eq!(
                    pr.read_i16().unwrap(),
                    val,
                    "anvil WindowProperty({prop}, {val}) must pass through unchanged on {ver}"
                );
                assert!(pr.is_empty());
            }

            // 4. PlayServerbound::RenameItem decoding
            if ver.protocol < 393 {
                assert_eq!(sb_ids.rename_item, NO_PACKET_ID);

                // Valid VarInt-prefixed MC string in `"MC|ItemName"` PluginMessage
                let mut pw = PacketWriter::new();
                pw.write_string("MC|ItemName");
                pw.write_string("Excalibur");
                assert_eq!(
                    tr.decode_play_serverbound(sb_ids.plugin_message, pw.as_slice())
                        .unwrap(),
                    Some(PlayServerbound::RenameItem {
                        name: "Excalibur".to_string(),
                    }),
                    "MC|ItemName decode failed on {ver}"
                );

                // Empty string (VarInt 0) and 0-byte payload both clear anvil text cleanly
                let mut pw_empty_str = PacketWriter::new();
                pw_empty_str.write_string("MC|ItemName");
                pw_empty_str.write_string("");
                assert_eq!(
                    tr.decode_play_serverbound(sb_ids.plugin_message, pw_empty_str.as_slice())
                        .unwrap(),
                    Some(PlayServerbound::RenameItem {
                        name: String::new(),
                    }),
                    "empty MC|ItemName string failed on {ver}"
                );
                let mut pw_zero = PacketWriter::new();
                pw_zero.write_string("MC|ItemName");
                assert_eq!(
                    tr.decode_play_serverbound(sb_ids.plugin_message, pw_zero.as_slice())
                        .unwrap(),
                    Some(PlayServerbound::RenameItem {
                        name: String::new(),
                    }),
                    "zero-byte MC|ItemName payload failed on {ver}"
                );

                // Truncated and invalid UTF-8 `"MC|ItemName"` payloads ignored gracefully
                for bad_data in [&[0x05u8, b'S', b'w'][..], &[0x02u8, 0xFF, 0xFE][..]] {
                    let mut pw_bad = PacketWriter::new();
                    pw_bad.write_string("MC|ItemName");
                    pw_bad.write_bytes(bad_data);
                    assert_eq!(
                        tr.decode_play_serverbound(sb_ids.plugin_message, pw_bad.as_slice())
                            .unwrap(),
                        None,
                        "malformed MC|ItemName payload must return Ok(None) on {ver}"
                    );
                }

                // Unrelated plugin message still decodes as PluginMessage
                let mut pw_brand = PacketWriter::new();
                pw_brand.write_string("MC|Brand");
                pw_brand.write_string("vanilla");
                assert!(matches!(
                    tr.decode_play_serverbound(sb_ids.plugin_message, pw_brand.as_slice())
                        .unwrap(),
                    Some(PlayServerbound::PluginMessage { channel, .. }) if channel == "MC|Brand"
                ));

                // 1.8.9 PacketEncode round-trip through VersionTranslator
                if ver == ProtocolVersion::V1_8_9 {
                    let rename = PlayServerbound::RenameItem {
                        name: "Blade of Dawn".to_string(),
                    };
                    let raw = rename.encode_payload();
                    assert_eq!(
                        tr.decode_play_serverbound(rename.packet_id(), &raw).unwrap(),
                        Some(rename)
                    );
                }
            } else {
                assert_ne!(sb_ids.rename_item, NO_PACKET_ID);

                // Dedicated RenameItem packet
                let mut rw = PacketWriter::new();
                rw.write_string("Excalibur");
                assert_eq!(
                    tr.decode_play_serverbound(sb_ids.rename_item, rw.as_slice())
                        .unwrap(),
                    Some(PlayServerbound::RenameItem {
                        name: "Excalibur".to_string(),
                    }),
                    "RenameItem decode failed on {ver}"
                );

                let mut rw_empty = PacketWriter::new();
                rw_empty.write_string("");
                assert_eq!(
                    tr.decode_play_serverbound(sb_ids.rename_item, rw_empty.as_slice())
                        .unwrap(),
                    Some(PlayServerbound::RenameItem {
                        name: String::new(),
                    }),
                    "empty RenameItem decode failed on {ver}"
                );

                // Overlong (> 256 chars) RenameItem rejected cleanly
                let mut rw_long = PacketWriter::new();
                rw_long.write_string(&"a".repeat(257));
                assert!(matches!(
                    tr.decode_play_serverbound(sb_ids.rename_item, rw_long.as_slice()),
                    Err(ProtocolError::StringTooLong { len: 257, max: 256 })
                ));

                // Legacy MC|ItemName PluginMessage must NOT be treated as RenameItem on >= 393
                let mut pw_legacy = PacketWriter::new();
                pw_legacy.write_string("MC|ItemName");
                pw_legacy.write_string("Spoofed");
                assert!(matches!(
                    tr.decode_play_serverbound(sb_ids.plugin_message, pw_legacy.as_slice())
                        .unwrap(),
                    Some(PlayServerbound::PluginMessage { channel, .. }) if channel == "MC|ItemName"
                ));
            }
        }
    }
}
