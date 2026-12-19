//! `1.20.2–26.4+` (`protocol >= 764`) Configuration state packet definitions, codecs,
//! synchronized registries, `UpdateTags`, `KnownPacks`, and `1.16–1.20.4` legacy registry codecs.

use crate::bungeecord::encode_mc_brand;
use crate::error::ProtocolError;
use crate::frame::preframe_packet;
use crate::multiversion::generated::update_tags::{
    mining_block_tag_ids, INCORRECT_TOOL_TAG_NAMES, MINING_BLOCK_TAG_NAMES,
    SWORD_EFFICIENT_TAG_NAME,
};
use crate::multiversion::generated::{
    block_tag_ids, entity_type_by_name, fluid_tag_ids, item_to_wire, synced_enchantment_names,
    ALL_BLOCK_TAG_NAMES, ALL_FLUID_TAG_NAMES,
};
use crate::multiversion::nbt_text::{read_text_component, write_text_component, NbtValue};
use crate::multiversion::version::ProtocolVersion;
use crate::state::ConnectionState;
use crate::varint::{PacketReader, PacketWriter};
use bytes::Bytes;
use a05777mc_types::{ChatComponent, Dimension};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};
use uuid::Uuid;

type PostKnownPacksCache = RwLock<HashMap<(i32, bool), Arc<[(i32, Bytes)]>>>;
type PostKnownPacksPreframedCache = RwLock<HashMap<(i32, bool, i32), Arc<[Bytes]>>>;
type LegacyRegistryCodecKey = (i32, Option<(i32, i32)>);
type LegacyRegistryCodecCache = RwLock<HashMap<LegacyRegistryCodecKey, Bytes>>;

static POST_KNOWN_PACKS_CACHE: OnceLock<PostKnownPacksCache> = OnceLock::new();
static POST_KNOWN_PACKS_PREFRAMED_CACHE: OnceLock<PostKnownPacksPreframedCache> = OnceLock::new();
static UPDATE_TAGS_PACKET_CACHE: OnceLock<RwLock<HashMap<i32, Arc<ConfigClientbound>>>> =
    OnceLock::new();
static PLAY_UPDATE_TAGS_CACHE: OnceLock<RwLock<HashMap<i32, Bytes>>> = OnceLock::new();
static LEGACY_REGISTRY_CODEC_CACHE: OnceLock<LegacyRegistryCodecCache> = OnceLock::new();
static DIMENSION_TYPE_NAMED_NBT_CACHE: OnceLock<RwLock<HashMap<(i32, u8), Bytes>>> =
    OnceLock::new();

#[inline]
const fn cache_proto_key(version: ProtocolVersion) -> i32 {
    if version.protocol > ProtocolVersion::LATEST_KNOWN_PROTOCOL {
        ProtocolVersion::LATEST_KNOWN_PROTOCOL
    } else {
        version.protocol
    }
}

#[inline]
const fn dimension_cache_key(dim: Dimension) -> u8 {
    match dim {
        Dimension::Overworld => 0,
        Dimension::Nether => 1,
        Dimension::End => 2,
    }
}

/// Packet ID for `LoginAcknowledged` (C->S in `Login` state for `1.20.2+`).
pub const LOGIN_ACKNOWLEDGED_PACKET_ID: i32 = 0x03;

/// Marker packet sent by `1.20.2+` clients after receiving `LoginSuccess` to enter `Configuration`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct LoginAcknowledged;

impl LoginAcknowledged {
    pub const fn packet_id() -> i32 {
        LOGIN_ACKNOWLEDGED_PACKET_ID
    }

    pub fn encode(&self) -> Vec<u8> {
        Vec::new()
    }

    pub fn decode(packet_id: i32, _reader: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        if packet_id == LOGIN_ACKNOWLEDGED_PACKET_ID {
            Ok(Self)
        } else {
            Err(ProtocolError::UnknownPacketId {
                state: ConnectionState::Login,
                id: packet_id,
            })
        }
    }
}

/// Resource pack entry for `ClientboundKnownPacks` / `ServerboundKnownPacks` (`1.20.5+`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KnownPack {
    pub namespace: String,
    pub id: String,
    pub version: String,
}

/// Single entry inside a `1.20.5+` per-registry `RegistryData` packet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegistryEntry {
    pub id: String,
    pub data: Option<Vec<u8>>,
}

/// Registry payload format differing between `1.20.2–1.20.4` and `1.20.5–26.4+`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RegistryDataPayload {
    /// `1.20.2–1.20.4 (764..=765)`: single Network NBT compound containing all registries.
    CodecNbt(Vec<u8>),
    /// `1.20.5+ (766+)`: one packet per registry with `(id, Option<NamelessNBT>)` entries.
    PerRegistry {
        registry_id: String,
        entries: Vec<RegistryEntry>,
    },
}

/// Single `(tag_name, entry_ids)` pair inside an `UpdateTags` packet.
pub type TagEntries = (String, Vec<i32>);

/// Single `(registry_id, tags)` pair inside an `UpdateTags` packet.
pub type RegistryTags = (String, Vec<TagEntries>);

/// Clientbound packets in the `Configuration` state (`1.20.2–26.4+`).
#[derive(Clone, Debug, PartialEq)]
pub enum ConfigClientbound {
    CustomPayload {
        channel: String,
        data: Vec<u8>,
    },
    Disconnect {
        reason: ChatComponent,
    },
    FinishConfiguration,
    KeepAlive {
        id: i64,
    },
    Ping {
        id: i32,
    },
    RegistryData(RegistryDataPayload),
    UpdateTags {
        registries: Vec<RegistryTags>,
    },
    ClientboundKnownPacks {
        packs: Vec<KnownPack>,
    },
}

impl ConfigClientbound {
    /// Returns the wire packet ID for `version` (or `-1` if unsupported in `version`).
    pub const fn packet_id(&self, version: ProtocolVersion) -> i32 {
        match version.protocol {
            ..=764 => match self {
                Self::CustomPayload { .. } => 0x00,
                Self::Disconnect { .. } => 0x01,
                Self::FinishConfiguration => 0x02,
                Self::KeepAlive { .. } => 0x03,
                Self::Ping { .. } => 0x04,
                Self::RegistryData(_) => 0x05,
                Self::UpdateTags { .. } => 0x08,
                Self::ClientboundKnownPacks { .. } => -1,
            },
            765 => match self {
                Self::CustomPayload { .. } => 0x00,
                Self::Disconnect { .. } => 0x01,
                Self::FinishConfiguration => 0x02,
                Self::KeepAlive { .. } => 0x03,
                Self::Ping { .. } => 0x04,
                Self::RegistryData(_) => 0x05,
                Self::UpdateTags { .. } => 0x09,
                Self::ClientboundKnownPacks { .. } => -1,
            },
            766..=776 => match self {
                Self::CustomPayload { .. } => 0x01,
                Self::Disconnect { .. } => 0x02,
                Self::FinishConfiguration => 0x03,
                Self::KeepAlive { .. } => 0x04,
                Self::Ping { .. } => 0x05,
                Self::RegistryData(_) => 0x07,
                Self::UpdateTags { .. } => 0x0D,
                Self::ClientboundKnownPacks { .. } => 0x0E,
            },
            // `26.3+` (`>= 777`): `POST_EFFECTS` inserted at `0x0A` shifts `0x0A..` by `+1`.
            777.. => match self {
                Self::CustomPayload { .. } => 0x01,
                Self::Disconnect { .. } => 0x02,
                Self::FinishConfiguration => 0x03,
                Self::KeepAlive { .. } => 0x04,
                Self::Ping { .. } => 0x05,
                Self::RegistryData(_) => 0x07,
                Self::UpdateTags { .. } => 0x0E,
                Self::ClientboundKnownPacks { .. } => 0x0F,
            },
        }
    }

    /// Encodes this packet into `(packet_id, payload)` for `version`.
    pub fn encode(&self, version: ProtocolVersion) -> (i32, Vec<u8>) {
        let mut w = PacketWriter::new();
        match self {
            Self::CustomPayload { channel, data } => {
                w.write_string(channel);
                w.write_bytes(data);
            }
            Self::Disconnect { reason } => {
                write_text_component(&mut w, reason, version);
            }
            Self::FinishConfiguration => {}
            Self::KeepAlive { id } => w.write_i64(*id),
            Self::Ping { id } => w.write_i32(*id),
            Self::RegistryData(payload) => match payload {
                RegistryDataPayload::CodecNbt(nbt) => w.write_bytes(nbt),
                RegistryDataPayload::PerRegistry {
                    registry_id,
                    entries,
                } => {
                    w.write_string(registry_id);
                    w.write_varint(entries.len() as i32);
                    for e in entries {
                        w.write_string(&e.id);
                        match &e.data {
                            Some(nbt) => {
                                w.write_bool(true);
                                w.write_bytes(nbt);
                            }
                            None => w.write_bool(false),
                        }
                    }
                }
            },
            Self::UpdateTags { registries } => {
                w.write_varint(registries.len() as i32);
                for (registry_id, tags) in registries {
                    w.write_string(registry_id);
                    w.write_varint(tags.len() as i32);
                    for (tag_name, entries) in tags {
                        w.write_string(tag_name);
                        w.write_varint(entries.len() as i32);
                        for &id in entries {
                            w.write_varint(id);
                        }
                    }
                }
            }
            Self::ClientboundKnownPacks { packs } => {
                if version.protocol >= 766 {
                    w.write_varint(packs.len() as i32);
                    for p in packs {
                        w.write_string(&p.namespace);
                        w.write_string(&p.id);
                        w.write_string(&p.version);
                    }
                }
            }
        }
        (self.packet_id(version), w.into_inner())
    }

    /// Decodes a `ConfigClientbound` packet from `(packet_id, payload)` for `version`.
    pub fn decode(
        packet_id: i32,
        payload: &[u8],
        version: ProtocolVersion,
    ) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let update_tags_id = match version.protocol {
            ..=764 => 0x08,
            765 => 0x09,
            766..=776 => 0x0D,
            777.. => 0x0E,
        };
        let known_packs_id = match version.protocol {
            ..=765 => -1,
            766..=776 => 0x0E,
            777.. => 0x0F,
        };

        if packet_id == update_tags_id {
            return decode_update_tags(&mut r);
        }
        if known_packs_id >= 0 && packet_id == known_packs_id {
            return decode_known_packs(&mut r, MAX_CLIENTBOUND_KNOWN_PACKS)
                .map(|packs| Self::ClientboundKnownPacks { packs });
        }

        if version.protocol <= 765 {
            match packet_id {
                0x00 => Ok(Self::CustomPayload {
                    channel: r.read_string()?,
                    data: r.read_remaining_vec(),
                }),
                0x01 => Ok(Self::Disconnect {
                    reason: read_text_component(&mut r, version)?,
                }),
                0x02 => Ok(Self::FinishConfiguration),
                0x03 => Ok(Self::KeepAlive { id: r.read_i64()? }),
                0x04 => Ok(Self::Ping { id: r.read_i32()? }),
                0x05 => Ok(Self::RegistryData(RegistryDataPayload::CodecNbt(
                    r.read_remaining_vec(),
                ))),
                other => Err(ProtocolError::InvalidFrame(format!(
                    "unknown ConfigClientbound 0x{other:02X} for {version}"
                ))),
            }
        } else {
            match packet_id {
                0x01 => Ok(Self::CustomPayload {
                    channel: r.read_string()?,
                    data: r.read_remaining_vec(),
                }),
                0x02 => Ok(Self::Disconnect {
                    reason: read_text_component(&mut r, version)?,
                }),
                0x03 => Ok(Self::FinishConfiguration),
                0x04 => Ok(Self::KeepAlive { id: r.read_i64()? }),
                0x05 => Ok(Self::Ping { id: r.read_i32()? }),
                0x07 => {
                    let registry_id = r.read_string()?;
                    let count = r.read_varint()?;
                    if count < 0 {
                        return Err(ProtocolError::NegativeLength(count));
                    }
                    let count_usize = count as usize;
                    if count_usize > MAX_REGISTRY_ENTRIES {
                        return Err(ProtocolError::InvalidFrame(format!(
                            "RegistryData entry count {count_usize} exceeds maximum {MAX_REGISTRY_ENTRIES}"
                        )));
                    }
                    let mut entries = Vec::with_capacity(count_usize.min(4096));
                    for _ in 0..count_usize {
                        let id = r.read_string()?;
                        let has_data = r.read_bool()?;
                        let data = if has_data {
                            Some(skip_single_nameless_nbt_tag(&mut r)?)
                        } else {
                            None
                        };
                        entries.push(RegistryEntry { id, data });
                    }
                    Ok(Self::RegistryData(RegistryDataPayload::PerRegistry {
                        registry_id,
                        entries,
                    }))
                }
                other => Err(ProtocolError::InvalidFrame(format!(
                    "unknown ConfigClientbound 0x{other:02X} for {version}"
                ))),
            }
        }
    }
}

/// Vanilla Minecraft serverbound `SelectKnownPacks` maximum count (`64`).
pub const MAX_SERVERBOUND_KNOWN_PACKS: usize = 64;
/// Maximum clientbound `SelectKnownPacks` count accepted when decoding.
const MAX_CLIENTBOUND_KNOWN_PACKS: usize = 256;
/// Vanilla Minecraft `CookieResponse` maximum payload length (`5120` bytes).
pub const MAX_COOKIE_PAYLOAD_BYTES: usize = 5120;
const MAX_REGISTRY_ENTRIES: usize = 16_384;
const MAX_TAG_REGISTRIES: usize = 128;
const MAX_TAGS_PER_REGISTRY: usize = 4_096;
const MAX_TAG_ENTRIES: usize = 65_536;

fn decode_known_packs(
    r: &mut PacketReader<'_>,
    max_count: usize,
) -> Result<Vec<KnownPack>, ProtocolError> {
    let count = r.read_varint()?;
    if count < 0 {
        return Err(ProtocolError::NegativeLength(count));
    }
    let count_usize = count as usize;
    if count_usize > max_count {
        return Err(ProtocolError::InvalidFrame(format!(
            "known packs count {count_usize} exceeds maximum {max_count}"
        )));
    }
    let mut packs = Vec::with_capacity(count_usize);
    for _ in 0..count_usize {
        packs.push(KnownPack {
            namespace: r.read_string_bounded(256)?,
            id: r.read_string_bounded(256)?,
            version: r.read_string_bounded(256)?,
        });
    }
    Ok(packs)
}

fn decode_update_tags(r: &mut PacketReader<'_>) -> Result<ConfigClientbound, ProtocolError> {
    let reg_count = r.read_varint()?;
    if reg_count < 0 {
        return Err(ProtocolError::NegativeLength(reg_count));
    }
    let reg_count_usize = reg_count as usize;
    if reg_count_usize > MAX_TAG_REGISTRIES {
        return Err(ProtocolError::InvalidFrame(format!(
            "UpdateTags registry count {reg_count_usize} exceeds maximum {MAX_TAG_REGISTRIES}"
        )));
    }
    let mut registries = Vec::with_capacity(reg_count_usize.min(256));
    for _ in 0..reg_count_usize {
        let registry_id = r.read_string()?;
        let tag_count = r.read_varint()?;
        if tag_count < 0 {
            return Err(ProtocolError::NegativeLength(tag_count));
        }
        let tag_count_usize = tag_count as usize;
        if tag_count_usize > MAX_TAGS_PER_REGISTRY {
            return Err(ProtocolError::InvalidFrame(format!(
                "UpdateTags tag count {tag_count_usize} exceeds maximum {MAX_TAGS_PER_REGISTRY}"
            )));
        }
        let mut tags = Vec::with_capacity(tag_count_usize.min(1024));
        for _ in 0..tag_count_usize {
            let tag_name = r.read_string()?;
            let entry_count = r.read_varint()?;
            if entry_count < 0 {
                return Err(ProtocolError::NegativeLength(entry_count));
            }
            let entry_count_usize = entry_count as usize;
            if entry_count_usize > MAX_TAG_ENTRIES {
                return Err(ProtocolError::InvalidFrame(format!(
                    "UpdateTags entry count {entry_count_usize} exceeds maximum {MAX_TAG_ENTRIES}"
                )));
            }
            let mut entries = Vec::with_capacity(entry_count_usize.min(4096));
            for _ in 0..entry_count_usize {
                entries.push(r.read_varint()?);
            }
            tags.push((tag_name, entries));
        }
        registries.push((registry_id, tags));
    }
    Ok(ConfigClientbound::UpdateTags { registries })
}

/// Serverbound packets in the `Configuration` state (`1.20.2–26.4+`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConfigServerbound {
    ClientInformation {
        locale: String,
        view_distance: i8,
        chat_mode: i32,
        chat_colors: bool,
        displayed_skin_parts: u8,
        main_hand: i32,
        enable_text_filtering: bool,
        allow_server_listings: bool,
        particle_status: Option<i32>,
    },
    CookieResponse {
        key: String,
        payload: Option<Vec<u8>>,
    },
    CustomPayload {
        channel: String,
        data: Vec<u8>,
    },
    AcknowledgeFinishConfiguration,
    KeepAlive {
        id: i64,
    },
    Pong {
        id: i32,
    },
    ResourcePackResponse {
        uuid: Uuid,
        result: i32,
    },
    ServerboundKnownPacks {
        packs: Vec<KnownPack>,
    },
    CustomClickAction {
        id: String,
        payload: Vec<u8>,
    },
    AcceptCodeOfConduct,
}

impl ConfigServerbound {
    /// Returns the wire packet ID for `version` (or `-1` if unsupported in `version`).
    pub const fn packet_id(&self, version: ProtocolVersion) -> i32 {
        if version.protocol <= 765 {
            match self {
                Self::ClientInformation { .. } => 0x00,
                Self::CustomPayload { .. } => 0x01,
                Self::AcknowledgeFinishConfiguration => 0x02,
                Self::KeepAlive { .. } => 0x03,
                Self::Pong { .. } => 0x04,
                Self::ResourcePackResponse { .. } => 0x05,
                Self::CookieResponse { .. }
                | Self::ServerboundKnownPacks { .. }
                | Self::CustomClickAction { .. }
                | Self::AcceptCodeOfConduct => -1,
            }
        } else {
            match self {
                Self::ClientInformation { .. } => 0x00,
                Self::CookieResponse { .. } => 0x01,
                Self::CustomPayload { .. } => 0x02,
                Self::AcknowledgeFinishConfiguration => 0x03,
                Self::KeepAlive { .. } => 0x04,
                Self::Pong { .. } => 0x05,
                Self::ResourcePackResponse { .. } => 0x06,
                Self::ServerboundKnownPacks { .. } => 0x07,
                Self::CustomClickAction { .. } => {
                    if version.protocol >= 771 {
                        0x08
                    } else {
                        -1
                    }
                }
                Self::AcceptCodeOfConduct => {
                    if version.protocol >= 773 {
                        0x09
                    } else {
                        -1
                    }
                }
            }
        }
    }

    /// Encodes this packet into `(packet_id, payload)` for `version`.
    pub fn encode(&self, version: ProtocolVersion) -> (i32, Vec<u8>) {
        let mut w = PacketWriter::new();
        match self {
            Self::ClientInformation {
                locale,
                view_distance,
                chat_mode,
                chat_colors,
                displayed_skin_parts,
                main_hand,
                enable_text_filtering,
                allow_server_listings,
                particle_status,
            } => {
                w.write_string(locale);
                w.write_i8(*view_distance);
                w.write_varint(*chat_mode);
                w.write_bool(*chat_colors);
                w.write_u8(*displayed_skin_parts);
                w.write_varint(*main_hand);
                w.write_bool(*enable_text_filtering);
                w.write_bool(*allow_server_listings);
                if version.protocol >= 768 {
                    w.write_varint(particle_status.unwrap_or(0));
                }
            }
            Self::CookieResponse { key, payload } => {
                w.write_string(key);
                match payload {
                    Some(data) => {
                        w.write_bool(true);
                        w.write_byte_array(data);
                    }
                    None => w.write_bool(false),
                }
            }
            Self::CustomPayload { channel, data } => {
                w.write_string(channel);
                w.write_bytes(data);
            }
            Self::AcknowledgeFinishConfiguration => {}
            Self::KeepAlive { id } => w.write_i64(*id),
            Self::Pong { id } => w.write_i32(*id),
            Self::ResourcePackResponse { uuid, result } => {
                if version.protocol >= 765 {
                    w.write_uuid(uuid);
                }
                w.write_varint(*result);
            }
            Self::ServerboundKnownPacks { packs } => {
                if version.protocol >= 766 {
                    w.write_varint(packs.len() as i32);
                    for p in packs {
                        w.write_string(&p.namespace);
                        w.write_string(&p.id);
                        w.write_string(&p.version);
                    }
                }
            }
            Self::CustomClickAction { id, payload } => {
                w.write_string(id);
                w.write_bytes(payload);
            }
            Self::AcceptCodeOfConduct => {}
        }
        (self.packet_id(version), w.into_inner())
    }

    /// Decodes a `ConfigServerbound` packet from `(packet_id, payload)` for `version`.
    pub fn decode(
        packet_id: i32,
        payload: &[u8],
        version: ProtocolVersion,
    ) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let mapped = if version.protocol <= 765 {
            match packet_id {
                0x00 => 0,
                0x01 => 2,
                0x02 => 3,
                0x03 => 4,
                0x04 => 5,
                0x05 => 6,
                _ => {
                    return Err(ProtocolError::InvalidFrame(format!(
                        "unknown ConfigServerbound 0x{packet_id:02X} for {version}"
                    )));
                }
            }
        } else {
            match packet_id {
                0x00 => 0,
                0x01 => 1,
                0x02 => 2,
                0x03 => 3,
                0x04 => 4,
                0x05 => 5,
                0x06 => 6,
                0x07 => 7,
                0x08 if version.protocol >= 771 => 8,
                0x09 if version.protocol >= 773 => 9,
                _ => {
                    return Err(ProtocolError::InvalidFrame(format!(
                        "unknown ConfigServerbound 0x{packet_id:02X} for {version}"
                    )));
                }
            }
        };

        match mapped {
            0 => {
                let locale = r.read_string_bounded(16)?;
                let view_distance = r.read_i8()?;
                let chat_mode = r.read_varint()?;
                let chat_colors = r.read_bool()?;
                let displayed_skin_parts = r.read_u8()?;
                let main_hand = r.read_varint()?;
                let enable_text_filtering = r.read_bool()?;
                let allow_server_listings = r.read_bool()?;
                let particle_status = if version.protocol >= 768 && !r.is_empty() {
                    Some(r.read_varint()?)
                } else {
                    None
                };
                Ok(Self::ClientInformation {
                    locale,
                    view_distance,
                    chat_mode,
                    chat_colors,
                    displayed_skin_parts,
                    main_hand,
                    enable_text_filtering,
                    allow_server_listings,
                    particle_status,
                })
            }
            1 => {
                let key = r.read_string_bounded(256)?;
                let has_payload = r.read_bool()?;
                let payload = if has_payload {
                    let len = r.read_varint()?;
                    if len < 0 {
                        return Err(ProtocolError::NegativeLength(len));
                    }
                    let len_usize = len as usize;
                    if len_usize > MAX_COOKIE_PAYLOAD_BYTES {
                        return Err(ProtocolError::PacketTooLarge {
                            size: len_usize,
                            max: MAX_COOKIE_PAYLOAD_BYTES,
                        });
                    }
                    Some(r.read_vec(len_usize)?)
                } else {
                    None
                };
                Ok(Self::CookieResponse { key, payload })
            }
            2 => {
                let channel = r.read_string_bounded(256)?;
                let rem = r.remaining();
                if rem > 32_767 {
                    return Err(ProtocolError::PacketTooLarge {
                        size: rem,
                        max: 32_767,
                    });
                }
                Ok(Self::CustomPayload {
                    channel,
                    data: r.read_remaining_vec(),
                })
            }
            3 => Ok(Self::AcknowledgeFinishConfiguration),
            4 => Ok(Self::KeepAlive { id: r.read_i64()? }),
            5 => Ok(Self::Pong { id: r.read_i32()? }),
            6 => {
                let uuid = if version.protocol >= 765 {
                    r.read_uuid()?
                } else {
                    Uuid::nil()
                };
                let result = r.read_varint()?;
                Ok(Self::ResourcePackResponse { uuid, result })
            }
            7 => Ok(Self::ServerboundKnownPacks {
                packs: decode_known_packs(&mut r, MAX_SERVERBOUND_KNOWN_PACKS)?,
            }),
            8 => {
                let id = r.read_string_bounded(256)?;
                let rem = r.remaining();
                if rem > 65_536 {
                    return Err(ProtocolError::PacketTooLarge {
                        size: rem,
                        max: 65_536,
                    });
                }
                Ok(Self::CustomClickAction {
                    id,
                    payload: r.read_remaining_vec(),
                })
            }
            9 => Ok(Self::AcceptCodeOfConduct),
            _ => unreachable!(),
        }
    }
}

// ===========================================================================
// Two-Stage Configuration Flow Builders (`764..=778+`)
// ===========================================================================

/// Returns `true` if the client's `ServerboundKnownPacks` response includes a matching
/// vanilla `minecraft:core` pack for `version`.
pub fn client_accepted_minecraft_core_pack(packs: &[KnownPack], version: ProtocolVersion) -> bool {
    let valid_versions = version.known_pack_versions();
    if valid_versions.is_empty() {
        return false;
    }
    packs.iter().any(|p| {
        p.namespace == "minecraft"
            && p.id == "core"
            && valid_versions.contains(&p.version.as_str())
    })
}

/// Stage 1 of Configuration: sends `minecraft:brand` `CustomPayload` and (for `>= 766`)
/// `ClientboundKnownPacks` advertising all valid vanilla `minecraft:core` release strings.
pub fn build_pre_known_packs_config_packets(
    version: ProtocolVersion,
    brand: &str,
) -> Vec<(i32, Vec<u8>)> {
    let mut packets = Vec::new();
    packets.push(
        ConfigClientbound::CustomPayload {
            channel: "minecraft:brand".to_string(),
            data: encode_mc_brand(brand),
        }
        .encode(version),
    );

    if version.protocol >= 766 {
        let packs: Vec<KnownPack> = version
            .known_pack_versions()
            .iter()
            .map(|&v| KnownPack {
                namespace: "minecraft".to_string(),
                id: "core".to_string(),
                version: v.to_string(),
            })
            .collect();
        packets.push(ConfigClientbound::ClientboundKnownPacks { packs }.encode(version));
    }

    packets
}

/// Stage 2 of Configuration: returns a statically memoized slice of `(packet_id, payload)`
/// packets (`RegistryData` + `UpdateTags` + `FinishConfiguration`) for `(version, client_accepted_core_pack)`.
pub fn build_post_known_packs_config_packets_cached(
    version: ProtocolVersion,
    client_accepted_core_pack: bool,
) -> Arc<[(i32, Bytes)]> {
    let key = (cache_proto_key(version), client_accepted_core_pack);
    let cache = POST_KNOWN_PACKS_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(hit) = cache.read().expect("post known packs cache lock").get(&key).cloned() {
        return hit;
    }
    let built: Arc<[(i32, Bytes)]> =
        build_post_known_packs_config_packets_uncached(version, client_accepted_core_pack)
            .into_iter()
            .map(|(id, payload)| (id, Bytes::from(payload)))
            .collect();
    let mut guard = cache.write().expect("post known packs cache lock");
    guard.entry(key).or_insert_with(|| Arc::clone(&built)).clone()
}

/// Stage 2 of Configuration: returns statically memoized, already-framed (and zlib-compressed)
/// unencrypted wire frames ready for [`crate::MinecraftStream::buffer_preframed`].
///
/// Pass `compression_threshold < 0` for uncompressed framing.
pub fn build_post_known_packs_config_preframed(
    version: ProtocolVersion,
    client_accepted_core_pack: bool,
    compression_threshold: i32,
) -> Arc<[Bytes]> {
    let norm_threshold = if compression_threshold < 0 {
        -1
    } else {
        compression_threshold
    };
    let key = (
        cache_proto_key(version),
        client_accepted_core_pack,
        norm_threshold,
    );
    let cache = POST_KNOWN_PACKS_PREFRAMED_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(hit) = cache
        .read()
        .expect("post known packs preframed cache lock")
        .get(&key)
        .cloned()
    {
        return hit;
    }
    let raw = build_post_known_packs_config_packets_cached(version, client_accepted_core_pack);
    let frames: Arc<[Bytes]> = raw
        .iter()
        .map(|(id, payload)| preframe_packet(norm_threshold, *id, payload))
        .collect();
    let mut guard = cache
        .write()
        .expect("post known packs preframed cache lock");
    if guard.len() >= 256 {
        return frames;
    }
    guard
        .entry(key)
        .or_insert_with(|| Arc::clone(&frames))
        .clone()
}

/// Stage 2 of Configuration: sends `RegistryData` for all required registries of `version`
/// (using `data: None` only when `client_accepted_core_pack == true` and valid inline Network
/// NBT when `false`), followed by `UpdateTags` and `FinishConfiguration`.
pub fn build_post_known_packs_config_packets(
    version: ProtocolVersion,
    client_accepted_core_pack: bool,
) -> Vec<(i32, Vec<u8>)> {
    build_post_known_packs_config_packets_cached(version, client_accepted_core_pack)
        .iter()
        .map(|(id, payload)| (*id, payload.to_vec()))
        .collect()
}

fn build_post_known_packs_config_packets_uncached(
    version: ProtocolVersion,
    client_accepted_core_pack: bool,
) -> Vec<(i32, Vec<u8>)> {
    let mut packets = Vec::new();
    let proto = version.protocol;

    if proto <= 765 {
        packets.push(
            ConfigClientbound::RegistryData(RegistryDataPayload::CodecNbt(
                build_legacy_registry_codec_nbt_for_version(version),
            ))
            .encode(version),
        );
    } else {
        let inline = !client_accepted_core_pack;

        // `26.1+` (`>= 775`): `minecraft:world_clock` (referenced by `dimension_type` and `timeline`).
        if proto >= 775 {
            packets.push(per_registry_packet(
                version,
                "minecraft:world_clock",
                ["minecraft:overworld", "minecraft:the_end"]
                    .into_iter()
                    .map(|id| RegistryEntry {
                        id: id.to_string(),
                        data: inline.then(|| NbtValue::encode_network_compound(&[])),
                    })
                    .collect(),
            ));
        }

        // `1.21.11+` (`>= 774`): `minecraft:timeline` (referenced by `dimension_type.timelines`).
        if proto >= 774 {
            let timeline_entries = [
                "minecraft:day",
                "minecraft:early_game",
                "minecraft:moon",
                "minecraft:villager_schedule",
            ]
            .into_iter()
            .map(|id| RegistryEntry {
                id: id.to_string(),
                data: inline.then(|| timeline_nbt(version)),
            })
            .collect();
            packets.push(per_registry_packet(
                version,
                "minecraft:timeline",
                timeline_entries,
            ));
        }

        // `minecraft:dimension_type` (`>= 766`).
        let dim_entries = [
            ("minecraft:overworld", Dimension::Overworld),
            ("minecraft:the_nether", Dimension::Nether),
            ("minecraft:the_end", Dimension::End),
        ]
        .into_iter()
        .map(|(id, dim)| RegistryEntry {
            id: id.to_string(),
            data: inline.then(|| modern_dimension_type_nbt(version, dim)),
        })
        .collect();
        packets.push(per_registry_packet(
            version,
            "minecraft:dimension_type",
            dim_entries,
        ));

        // `minecraft:worldgen/biome` (`>= 766`): keep `minecraft:plains` at index 0 (chunk biome 0)
        // and `minecraft:taiga` at index 1 (referenced by vanilla `wolf_variant/pale` on 766..=769),
        // followed by standard 1.8.9 Overworld biomes for accurate foliage/grass/sky tinting.
        let biome_entries = STANDARD_OVERWORLD_BIOMES
            .iter()
            .map(|spec| RegistryEntry {
                id: format!("minecraft:{}", spec.name_for_protocol(proto)),
                data: inline.then(|| modern_biome_nbt_for_spec(version, spec)),
            })
            .collect();
        packets.push(per_registry_packet(
            version,
            "minecraft:worldgen/biome",
            biome_entries,
        ));

        // `minecraft:damage_type` (`>= 766`), exact version-gated vanilla set.
        let damage_entries = damage_types_for_protocol(proto)
            .into_iter()
            .map(|short| RegistryEntry {
                id: format!("minecraft:{short}"),
                data: inline.then(|| damage_type_nbt_for_id(short, true)),
            })
            .collect();
        packets.push(per_registry_packet(
            version,
            "minecraft:damage_type",
            damage_entries,
        ));

        // `minecraft:chat_type` (`>= 766`).
        let chat_entries = STANDARD_CHAT_TYPES
            .iter()
            .map(|spec| RegistryEntry {
                id: format!("minecraft:{}", spec.id),
                data: inline.then(|| {
                    NbtValue::encode_network_compound(&chat_type_fields_from_spec(spec))
                }),
            })
            .collect();
        packets.push(per_registry_packet(
            version,
            "minecraft:chat_type",
            chat_entries,
        ));

        // `minecraft:trim_pattern` (`>= 766`).
        packets.push(per_registry_packet(
            version,
            "minecraft:trim_pattern",
            vec![RegistryEntry {
                id: "minecraft:coast".to_string(),
                data: inline.then(|| trim_pattern_nbt(version)),
            }],
        ));

        // `minecraft:trim_material` (`>= 766`; `resin` added in `1.21.4` / `769`; `palette_id` in `26.3` / `777`).
        let trim_material_entries = trim_materials_for_protocol(proto)
            .into_iter()
            .map(|spec| RegistryEntry {
                id: format!("minecraft:{}", spec.name),
                data: inline.then(|| trim_material_nbt(version, spec)),
            })
            .collect();
        packets.push(per_registry_packet(
            version,
            "minecraft:trim_material",
            trim_material_entries,
        ));

        // `minecraft:banner_pattern` (`>= 766`): register ALL 39 vanilla 1.8.9 patterns
        // (+ `flow` & `guster` on `>= 767`), with `base` at index 0 for `no_item_required`.
        let banner_entries = banner_patterns_for_protocol(proto)
            .into_iter()
            .map(|name| RegistryEntry {
                id: format!("minecraft:{name}"),
                data: inline.then(|| banner_pattern_nbt(name)),
            })
            .collect();
        packets.push(per_registry_packet(
            version,
            "minecraft:banner_pattern",
            banner_entries,
        ));

        // `minecraft:wolf_variant` (`>= 766`).
        // For `1.20.5–1.21.4` (`766..=769`), always send inline NBT (`biomes: []`) so clients
        // never fail validating vanilla `wolf_variant/pale` biome references even when `minecraft:core` is accepted.
        packets.push(per_registry_packet(
            version,
            "minecraft:wolf_variant",
            vec![RegistryEntry {
                id: "minecraft:pale".to_string(),
                data: (proto <= 769 || inline).then(|| wolf_variant_pale_nbt(version)),
            }],
        ));

        // `1.21+` (`>= 767`): `painting_variant`, `enchantment`, `jukebox_song` (NOT sent on `766`!).
        if proto >= 767 {
            packets.push(per_registry_packet(
                version,
                "minecraft:painting_variant",
                vec![RegistryEntry {
                    id: "minecraft:kebab".to_string(),
                    data: inline.then(painting_variant_kebab_nbt),
                }],
            ));

            // REQUIRED in exact sorted index order so BedWars enchanted gear resolves on 1.21+!
            let ench_entries = synced_enchantment_names(proto)
                .iter()
                .map(|&name| RegistryEntry {
                    id: format!("minecraft:{name}"),
                    data: inline.then(|| minimal_enchantment_nbt(name)),
                })
                .collect();
            packets.push(per_registry_packet(
                version,
                "minecraft:enchantment",
                ench_entries,
            ));

            let song_entries = jukebox_songs_for_protocol(proto)
                .into_iter()
                .map(|name| RegistryEntry {
                    id: format!("minecraft:{name}"),
                    data: inline.then(|| jukebox_song_nbt(name)),
                })
                .collect();
            packets.push(per_registry_packet(
                version,
                "minecraft:jukebox_song",
                song_entries,
            ));
        }

        // `1.21.2+` (`>= 768`): `minecraft:instrument`.
        if proto >= 768 {
            let instrument_entries = GOAT_HORN_INSTRUMENTS
                .iter()
                .enumerate()
                .map(|(idx, &name)| RegistryEntry {
                    id: format!("minecraft:{name}"),
                    data: inline.then(|| instrument_nbt(name, idx)),
                })
                .collect();
            packets.push(per_registry_packet(
                version,
                "minecraft:instrument",
                instrument_entries,
            ));
        }

        // `1.21.5+` (`>= 770`): mob variants and `wolf_sound_variant`.
        if proto >= 770 {
            packets.push(per_registry_packet(
                version,
                "minecraft:cat_variant",
                vec![RegistryEntry {
                    id: "minecraft:tabby".to_string(),
                    data: inline.then(|| cat_variant_tabby_nbt(version)),
                }],
            ));
            packets.push(per_registry_packet(
                version,
                "minecraft:chicken_variant",
                ["temperate", "cold", "warm"]
                    .into_iter()
                    .map(|variant| RegistryEntry {
                        id: format!("minecraft:{variant}"),
                        data: inline.then(|| chicken_variant_nbt(version, variant)),
                    })
                    .collect(),
            ));
            packets.push(per_registry_packet(
                version,
                "minecraft:cow_variant",
                vec![RegistryEntry {
                    id: "minecraft:temperate".to_string(),
                    data: inline.then(|| cow_variant_temperate_nbt(version)),
                }],
            ));
            packets.push(per_registry_packet(
                version,
                "minecraft:frog_variant",
                vec![RegistryEntry {
                    id: "minecraft:temperate".to_string(),
                    data: inline.then(|| frog_variant_temperate_nbt(version)),
                }],
            ));
            packets.push(per_registry_packet(
                version,
                "minecraft:pig_variant",
                vec![RegistryEntry {
                    id: "minecraft:temperate".to_string(),
                    data: inline.then(|| pig_variant_temperate_nbt(version)),
                }],
            ));
            packets.push(per_registry_packet(
                version,
                "minecraft:wolf_sound_variant",
                vec![RegistryEntry {
                    id: "minecraft:classic".to_string(),
                    data: inline.then(|| wolf_sound_variant_classic_nbt(version)),
                }],
            ));
        }

        // `1.21.11+` (`>= 774`): `minecraft:zombie_nautilus_variant`.
        if proto >= 774 {
            packets.push(per_registry_packet(
                version,
                "minecraft:zombie_nautilus_variant",
                vec![RegistryEntry {
                    id: "minecraft:temperate".to_string(),
                    data: inline.then(zombie_nautilus_variant_temperate_nbt),
                }],
            ));
        }

        // `26.1+` (`>= 775`): new mob sound variants.
        if proto >= 775 {
            packets.push(per_registry_packet(
                version,
                "minecraft:cat_sound_variant",
                vec![RegistryEntry {
                    id: "minecraft:classic".to_string(),
                    data: inline.then(cat_sound_variant_classic_nbt),
                }],
            ));
            packets.push(per_registry_packet(
                version,
                "minecraft:cow_sound_variant",
                vec![RegistryEntry {
                    id: "minecraft:classic".to_string(),
                    data: inline.then(cow_sound_variant_classic_nbt),
                }],
            ));
            packets.push(per_registry_packet(
                version,
                "minecraft:pig_sound_variant",
                vec![RegistryEntry {
                    id: "minecraft:classic".to_string(),
                    data: inline.then(pig_sound_variant_classic_nbt),
                }],
            ));
            packets.push(per_registry_packet(
                version,
                "minecraft:chicken_sound_variant",
                vec![RegistryEntry {
                    id: "minecraft:classic".to_string(),
                    data: inline.then(chicken_sound_variant_classic_nbt),
                }],
            ));
        }

        // `26.2+` (`>= 776`): `minecraft:sulfur_cube_archetype` (optional if unused; empty registry is valid).
        if proto >= 776 {
            packets.push(per_registry_packet(
                version,
                "minecraft:sulfur_cube_archetype",
                Vec::new(),
            ));
        }

        // `26.3+` (`>= 777`): `minecraft:decorated_pot_pattern` and `minecraft:block_transformer`.
        if proto >= 777 {
            let pot_entries = DECORATED_POT_PATTERNS
                .iter()
                .map(|&name| RegistryEntry {
                    id: format!("minecraft:{name}"),
                    data: inline.then(|| decorated_pot_pattern_nbt(name)),
                })
                .collect();
            packets.push(per_registry_packet(
                version,
                "minecraft:decorated_pot_pattern",
                pot_entries,
            ));

            // `minecraft:block_transformer` uses a root `TAG_List` (`0x09`), NOT `TAG_Compound`!
            let empty_tag_list = NbtValue::List(Vec::new()).encode_network();
            let transformer_ids: &[&str] = if proto >= 778 {
                &[
                    "minecraft:axe",
                    "minecraft:hoe",
                    "minecraft:honeycomb",
                    "minecraft:shovel",
                ]
            } else {
                &["minecraft:axe", "minecraft:hoe", "minecraft:shovel"]
            };
            let transformer_entries = transformer_ids
                .iter()
                .map(|&id| RegistryEntry {
                    id: id.to_string(),
                    data: inline.then(|| empty_tag_list.clone()),
                })
                .collect();
            packets.push(per_registry_packet(
                version,
                "minecraft:block_transformer",
                transformer_entries,
            ));
        }

        // `26.4+` (`>= 778`): `minecraft:block_state_provider`, `minecraft:block_sound_set`,
        // and `minecraft:dispense_behavior`.
        if proto >= 778 {
            packets.push(per_registry_packet(
                version,
                "minecraft:block_state_provider",
                Vec::new(),
            ));

            let empty_compound = NbtValue::encode_network_compound(&[]);
            let sound_set_entries = BLOCK_SOUND_SETS_26_4
                .iter()
                .map(|&name| RegistryEntry {
                    id: format!("minecraft:{name}"),
                    data: inline.then(|| empty_compound.clone()),
                })
                .collect();
            packets.push(per_registry_packet(
                version,
                "minecraft:block_sound_set",
                sound_set_entries,
            ));

            // `minecraft:dispense_behavior` uses `DispenseBehavior.LIST_CODEC` (root `TAG_List`).
            let empty_tag_list = NbtValue::List(Vec::new()).encode_network();
            let dispense_entries = DISPENSE_BEHAVIORS_26_4
                .iter()
                .map(|&name| RegistryEntry {
                    id: format!("minecraft:{name}"),
                    data: inline.then(|| empty_tag_list.clone()),
                })
                .collect();
            packets.push(per_registry_packet(
                version,
                "minecraft:dispense_behavior",
                dispense_entries,
            ));
        }
    }

    packets.push(build_update_tags_packet_cached(version).encode(version));
    packets.push(ConfigClientbound::FinishConfiguration.encode(version));
    packets
}

/// Builds the complete initial `Configuration` S->C packet sequence for `version` using full
/// inline Network NBT for all registry entries (backward-compatible single-shot sequence).
pub fn build_initial_config_packets(version: ProtocolVersion, brand: &str) -> Vec<(i32, Vec<u8>)> {
    let mut packets = build_pre_known_packs_config_packets(version, brand);
    packets.extend(build_post_known_packs_config_packets(version, false));
    packets
}

fn resolved_fluid_tag_ids(proto: i32, name: &str) -> &'static [i32] {
    let ids = fluid_tag_ids(proto, name);
    if !ids.is_empty() {
        return ids;
    }
    // `minecraft:fluid` protocol IDs:
    // 1.13–26.3: 0=empty, 1=flowing_water, 2=water, 3=flowing_lava, 4=lava.
    // 26.4+ (`>= 778`): 0=empty, 1=water, 2=lava (`flowing_*` removed).
    if proto >= 778 {
        match name {
            "lava" => &[2],
            "water" => &[1],
            _ => &[],
        }
    } else {
        match name {
            "lava" => &[4, 3],
            "water" => &[2, 1],
            _ => &[],
        }
    }
}

fn collect_entity_tag_ids(proto: i32, names: &[&str]) -> Vec<i32> {
    names
        .iter()
        .filter_map(|&name| entity_type_by_name(proto, name))
        .collect()
}

fn collect_item_tag_ids(proto: i32, legacy_ids: &[i16]) -> Vec<i32> {
    let mut out = Vec::with_capacity(legacy_ids.len());
    for &lid in legacy_ids {
        let wire = item_to_wire(proto, lid, 0);
        if wire > 0 && !out.contains(&wire) {
            out.push(wire);
        }
    }
    out
}

/// All 34 vanilla `minecraft:damage_type` tags and their canonical short damage type names.
const VANILLA_DAMAGE_TYPE_TAGS: &[(&str, &[&str])] = &[
    ("damages_helmet", &["falling_anvil", "falling_block", "falling_stalactite"]),
    (
        "bypasses_armor",
        &[
            "on_fire",
            "in_wall",
            "cramming",
            "drown",
            "fly_into_wall",
            "generic",
            "wither",
            "dragon_breath",
            "starve",
            "fall",
            "ender_pearl",
            "freeze",
            "stalagmite",
            "magic",
            "indirect_magic",
            "out_of_world",
            "generic_kill",
            "sonic_boom",
            "outside_border",
        ],
    ),
    (
        "bypasses_shield",
        &[
            "falling_anvil",
            "falling_stalactite",
            "on_fire",
            "in_wall",
            "cramming",
            "drown",
            "fly_into_wall",
            "generic",
            "wither",
            "dragon_breath",
            "starve",
            "fall",
            "ender_pearl",
            "freeze",
            "stalagmite",
            "magic",
            "indirect_magic",
            "out_of_world",
            "generic_kill",
            "sonic_boom",
            "outside_border",
        ],
    ),
    ("bypasses_invulnerability", &["out_of_world", "generic_kill"]),
    ("bypasses_cooldown", &[]),
    ("bypasses_effects", &["starve"]),
    ("bypasses_resistance", &["out_of_world", "generic_kill"]),
    ("bypasses_enchantments", &["sonic_boom"]),
    (
        "is_fire",
        &[
            "in_fire",
            "campfire",
            "on_fire",
            "lava",
            "hot_floor",
            "unattributed_fireball",
            "fireball",
        ],
    ),
    (
        "is_projectile",
        &[
            "arrow",
            "trident",
            "mob_projectile",
            "unattributed_fireball",
            "fireball",
            "wither_skull",
            "thrown",
            "spit",
            "wind_charge",
            "fireworks",
        ],
    ),
    (
        "witch_resistant_to",
        &["magic", "indirect_magic", "sonic_boom", "thorns"],
    ),
    (
        "is_explosion",
        &["fireworks", "explosion", "player_explosion", "bad_respawn_point"],
    ),
    ("is_fall", &["fall", "ender_pearl", "stalagmite"]),
    ("is_drowning", &["drown"]),
    ("is_freezing", &["freeze"]),
    ("is_lightning", &["lightning_bolt"]),
    ("no_anger", &["mob_attack_no_aggro"]),
    ("no_impact", &["drown"]),
    ("always_most_significant_fall", &["out_of_world"]),
    ("wither_immune_to", &["drown"]),
    ("ignites_armor_stands", &["in_fire", "campfire"]),
    ("burns_armor_stands", &["on_fire"]),
    (
        "avoids_guardian_thorns",
        &[
            "magic",
            "thorns",
            "fireworks",
            "explosion",
            "player_explosion",
            "bad_respawn_point",
        ],
    ),
    ("always_triggers_silverfish", &["magic"]),
    (
        "always_hurts_ender_dragons",
        &["fireworks", "explosion", "player_explosion", "bad_respawn_point"],
    ),
    (
        "no_knockback",
        &[
            "explosion",
            "player_explosion",
            "bad_respawn_point",
            "in_fire",
            "lightning_bolt",
            "on_fire",
            "lava",
            "hot_floor",
            "in_wall",
            "cramming",
            "drown",
            "starve",
            "cactus",
            "fall",
            "ender_pearl",
            "fly_into_wall",
            "out_of_world",
            "generic",
            "magic",
            "wither",
            "dragon_breath",
            "dry_out",
            "sweet_berry_bush",
            "freeze",
            "generic_kill",
            "outside_border",
            "campfire",
        ],
    ),
    (
        "always_kills_armor_stands",
        &["arrow", "trident", "fireball", "wither_skull", "wind_charge"],
    ),
    ("can_break_armor_stand", &["player_attack", "player_explosion"]),
    (
        "bypasses_wolf_armor",
        &[
            "in_fire",
            "on_fire",
            "lava",
            "hot_floor",
            "in_wall",
            "cramming",
            "drown",
            "starve",
            "fall",
            "ender_pearl",
            "fly_into_wall",
            "out_of_world",
            "generic",
            "magic",
            "wither",
            "dragon_breath",
            "freeze",
            "generic_kill",
            "outside_border",
            "sonic_boom",
            "indirect_magic",
            "thorns",
        ],
    ),
    ("is_player_attack", &["player_attack", "mace_smash", "spear"]),
    ("burn_from_stepping", &["campfire", "hot_floor"]),
    (
        "panic_causes",
        &[
            "arrow",
            "cactus",
            "dragon_breath",
            "explosion",
            "fireball",
            "fireworks",
            "freeze",
            "hot_floor",
            "in_fire",
            "indirect_magic",
            "lava",
            "lightning_bolt",
            "magic",
            "mob_attack",
            "mob_projectile",
            "on_fire",
            "player_attack",
            "player_explosion",
            "sonic_boom",
            "spit",
            "sting",
            "sweet_berry_bush",
            "thorns",
            "thrown",
            "trident",
            "unattributed_fireball",
            "wind_charge",
            "wither",
            "wither_skull",
            "campfire",
            "mace_smash",
            "spear",
        ],
    ),
    (
        "panic_environmental_causes",
        &[
            "cactus",
            "freeze",
            "hot_floor",
            "in_fire",
            "lava",
            "lightning_bolt",
            "on_fire",
            "campfire",
        ],
    ),
    ("mace_smash", &["mace_smash"]),
];

/// Builds a statically memoized `UpdateTags` configuration packet for `version` (`>= 764`).
pub fn build_update_tags_packet_cached(version: ProtocolVersion) -> Arc<ConfigClientbound> {
    let key = cache_proto_key(version);
    let cache = UPDATE_TAGS_PACKET_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(hit) = cache.read().expect("update tags cache lock").get(&key).cloned() {
        return hit;
    }
    let built = Arc::new(build_update_tags_packet_uncached(version));
    let mut guard = cache.write().expect("update tags cache lock");
    guard.entry(key).or_insert_with(|| Arc::clone(&built)).clone()
}

/// Builds the `UpdateTags` configuration packet for `version` (`>= 764`) covering
/// `minecraft:fluid`, `minecraft:block`, `minecraft:entity_type`, `minecraft:item` (`>= 766`),
/// `minecraft:enchantment` (`>= 767`), `minecraft:damage_type` (`>= 766`),
/// `minecraft:timeline` (`>= 774`), and `minecraft:banner_pattern` (`>= 775`).
pub fn build_update_tags_packet(version: ProtocolVersion) -> ConfigClientbound {
    (*build_update_tags_packet_cached(version)).clone()
}

fn build_update_tags_packet_uncached(version: ProtocolVersion) -> ConfigClientbound {
    let proto = version.protocol;
    let mut registries: Vec<RegistryTags> = Vec::new();

    let fluid_tags: Vec<(String, Vec<i32>)> = ALL_FLUID_TAG_NAMES
        .iter()
        .map(|&name| {
            (
                format!("minecraft:{name}"),
                resolved_fluid_tag_ids(proto, name).to_vec(),
            )
        })
        .collect();
    registries.push(("minecraft:fluid".to_string(), fluid_tags));

    let mut block_tags: Vec<(String, Vec<i32>)> = ALL_BLOCK_TAG_NAMES
        .iter()
        .map(|&name| {
            (
                format!("minecraft:{name}"),
                block_tag_ids(proto, name).to_vec(),
            )
        })
        .collect();
    for &name in MINING_BLOCK_TAG_NAMES {
        block_tags.push((
            format!("minecraft:{name}"),
            mining_block_tag_ids(proto, name).to_vec(),
        ));
    }
    block_tags.push((
        format!("minecraft:{SWORD_EFFICIENT_TAG_NAME}"),
        mining_block_tag_ids(proto, SWORD_EFFICIENT_TAG_NAME).to_vec(),
    ));
    if proto >= 766 {
        for &name in INCORRECT_TOOL_TAG_NAMES {
            block_tags.push((
                format!("minecraft:{name}"),
                mining_block_tag_ids(proto, name).to_vec(),
            ));
        }
    }
    if proto >= 767 {
        block_tags.push((
            "minecraft:blocks_wind_charge_explosions".to_string(),
            Vec::new(),
        ));
    }
    if proto >= 773 {
        block_tags.push(("minecraft:lightning_rods".to_string(), Vec::new()));
    }
    if proto >= 778 {
        // `26.4+` (`>= 778`): `RegistryDataCollector.updateComponents` runs
        // `BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(...)` during `FinishConfiguration`,
        // which calls `getOrThrow` on these block tags for default tool/shears/sword components.
        block_tags.push((
            "minecraft:incorrect_for_copper_tool".to_string(),
            mining_block_tag_ids(proto, "incorrect_for_stone_tool").to_vec(),
        ));
        block_tags.push((
            "minecraft:shears_extreme_breaking_speed".to_string(),
            block_tag_ids(proto, "leaves").to_vec(),
        ));
        block_tags.push((
            "minecraft:shears_major_breaking_speed".to_string(),
            block_tag_ids(proto, "wool").to_vec(),
        ));
        block_tags.push((
            "minecraft:shears_minor_breaking_speed".to_string(),
            Vec::new(),
        ));
        block_tags.push(("minecraft:sword_instantly_mines".to_string(), Vec::new()));
    }
    registries.push(("minecraft:block".to_string(), block_tags));

    // `minecraft:entity_type`: tags referenced by vanilla enchantments (and `26.4+` item component initializers).
    let mut entity_tags = vec![
        (
            "minecraft:arrows".to_string(),
            collect_entity_tag_ids(proto, &["arrow", "spectral_arrow"]),
        ),
        (
            "minecraft:sensitive_to_bane_of_arthropods".to_string(),
            collect_entity_tag_ids(proto, &["spider", "cave_spider", "silverfish", "endermite"]),
        ),
        (
            "minecraft:sensitive_to_impaling".to_string(),
            collect_entity_tag_ids(proto, &["squid", "guardian", "elder_guardian"]),
        ),
        (
            "minecraft:sensitive_to_smite".to_string(),
            collect_entity_tag_ids(
                proto,
                &[
                    "zombie",
                    "skeleton",
                    "wither",
                    "wither_skeleton",
                    "zombie_villager",
                    "zombified_piglin",
                    "zombie_horse",
                    "skeleton_horse",
                ],
            ),
        ),
    ];
    if proto >= 778 {
        entity_tags.push(("minecraft:can_equip_harness".to_string(), Vec::new()));
        entity_tags.push((
            "minecraft:can_equip_saddle".to_string(),
            collect_entity_tag_ids(
                proto,
                &[
                    "horse",
                    "skeleton_horse",
                    "zombie_horse",
                    "donkey",
                    "mule",
                    "pig",
                ],
            ),
        ));
        entity_tags.push((
            "minecraft:can_wear_horse_armor".to_string(),
            collect_entity_tag_ids(proto, &["horse", "zombie_horse"]),
        ));
        entity_tags.push(("minecraft:can_wear_nautilus_armor".to_string(), Vec::new()));
    }
    registries.push(("minecraft:entity_type".to_string(), entity_tags));

    // `minecraft:item` (`>= 766`): vanilla `enchantable/*` tags required by enchantments & tooltips.
    if proto >= 766 {
        const SWORDS: &[i16] = &[268, 272, 267, 283, 276];
        const HEAD_ARMOR: &[i16] = &[298, 302, 306, 314, 310];
        const CHEST_ARMOR: &[i16] = &[299, 303, 307, 315, 311];
        const LEG_ARMOR: &[i16] = &[300, 304, 308, 316, 312];
        const FOOT_ARMOR: &[i16] = &[301, 305, 309, 317, 313];
        const ALL_ARMOR: &[i16] = &[
            298, 302, 306, 314, 310, 299, 303, 307, 315, 311, 300, 304, 308, 316, 312, 301, 305,
            309, 317, 313,
        ];
        const WEAPONS: &[i16] = &[268, 272, 267, 283, 276, 271, 275, 258, 286, 279];
        const MINING_LOOT: &[i16] = &[
            270, 274, 257, 285, 278, 271, 275, 258, 286, 279, 269, 273, 256, 284, 277, 290, 291,
            292, 294, 293,
        ];
        const MINING: &[i16] = &[
            270, 274, 257, 285, 278, 271, 275, 258, 286, 279, 269, 273, 256, 284, 277, 290, 291,
            292, 294, 293, 359,
        ];
        const DURABILITY: &[i16] = &[
            268, 272, 267, 283, 276, 271, 275, 258, 286, 279, 270, 274, 257, 285, 278, 269, 273,
            256, 284, 277, 290, 291, 292, 294, 293, 298, 302, 306, 314, 310, 299, 303, 307, 315,
            311, 300, 304, 308, 316, 312, 301, 305, 309, 317, 313, 261, 346, 359, 259,
        ];

        let swords = collect_item_tag_ids(proto, SWORDS);
        let weapons = collect_item_tag_ids(proto, WEAPONS);
        let all_armor = collect_item_tag_ids(proto, ALL_ARMOR);
        let durability = collect_item_tag_ids(proto, DURABILITY);

        let mut item_tags = vec![
            ("minecraft:arrows".to_string(), collect_item_tag_ids(proto, &[262])),
            ("minecraft:enchantable/armor".to_string(), all_armor.clone()),
            ("minecraft:enchantable/bow".to_string(), collect_item_tag_ids(proto, &[261])),
            (
                "minecraft:enchantable/chest_armor".to_string(),
                collect_item_tag_ids(proto, CHEST_ARMOR),
            ),
            ("minecraft:enchantable/crossbow".to_string(), Vec::new()),
            ("minecraft:enchantable/durability".to_string(), durability.clone()),
            ("minecraft:enchantable/equippable".to_string(), all_armor),
            ("minecraft:enchantable/fire_aspect".to_string(), swords.clone()),
            (
                "minecraft:enchantable/fishing".to_string(),
                collect_item_tag_ids(proto, &[346]),
            ),
            (
                "minecraft:enchantable/foot_armor".to_string(),
                collect_item_tag_ids(proto, FOOT_ARMOR),
            ),
            (
                "minecraft:enchantable/head_armor".to_string(),
                collect_item_tag_ids(proto, HEAD_ARMOR),
            ),
            (
                "minecraft:enchantable/leg_armor".to_string(),
                collect_item_tag_ids(proto, LEG_ARMOR),
            ),
            ("minecraft:enchantable/mace".to_string(), Vec::new()),
            (
                "minecraft:enchantable/mining".to_string(),
                collect_item_tag_ids(proto, MINING),
            ),
            (
                "minecraft:enchantable/mining_loot".to_string(),
                collect_item_tag_ids(proto, MINING_LOOT),
            ),
            ("minecraft:enchantable/sharp_weapon".to_string(), weapons.clone()),
            ("minecraft:enchantable/trident".to_string(), Vec::new()),
            ("minecraft:enchantable/vanishing".to_string(), durability),
            ("minecraft:enchantable/weapon".to_string(), weapons.clone()),
        ];

        if proto <= 773 {
            item_tags.push(("minecraft:enchantable/sword".to_string(), swords));
        } else {
            item_tags.push(("minecraft:enchantable/lunge".to_string(), Vec::new()));
            item_tags.push(("minecraft:enchantable/melee_weapon".to_string(), weapons));
            item_tags.push(("minecraft:enchantable/sweeping".to_string(), swords));
        }
        if proto >= 778 {
            // `26.4+` (`>= 778`): tool & armor repair item tags required by `DataComponentInitializers`.
            // Include all 6 legacy plank variants (`5:0..=5`: oak, spruce, birch, jungle, acacia, dark_oak).
            let mut plank_ids = Vec::with_capacity(6);
            for meta in 0..=5i16 {
                let wire = item_to_wire(proto, 5, meta);
                if wire > 0 && !plank_ids.contains(&wire) {
                    plank_ids.push(wire);
                }
            }
            item_tags.push(("minecraft:wooden_tool_materials".to_string(), plank_ids));
            item_tags.push((
                "minecraft:stone_tool_materials".to_string(),
                collect_item_tag_ids(proto, &[4]),
            ));
            item_tags.push(("minecraft:copper_tool_materials".to_string(), Vec::new()));
            item_tags.push((
                "minecraft:iron_tool_materials".to_string(),
                collect_item_tag_ids(proto, &[265]),
            ));
            item_tags.push((
                "minecraft:gold_tool_materials".to_string(),
                collect_item_tag_ids(proto, &[266]),
            ));
            item_tags.push((
                "minecraft:diamond_tool_materials".to_string(),
                collect_item_tag_ids(proto, &[264]),
            ));
            item_tags.push(("minecraft:netherite_tool_materials".to_string(), Vec::new()));
            item_tags.push((
                "minecraft:repairs_leather_armor".to_string(),
                collect_item_tag_ids(proto, &[334]),
            ));
            item_tags.push((
                "minecraft:repairs_chain_armor".to_string(),
                collect_item_tag_ids(proto, &[265]),
            ));
            item_tags.push(("minecraft:repairs_copper_armor".to_string(), Vec::new()));
            item_tags.push((
                "minecraft:repairs_iron_armor".to_string(),
                collect_item_tag_ids(proto, &[265]),
            ));
            item_tags.push((
                "minecraft:repairs_gold_armor".to_string(),
                collect_item_tag_ids(proto, &[266]),
            ));
            item_tags.push((
                "minecraft:repairs_diamond_armor".to_string(),
                collect_item_tag_ids(proto, &[264]),
            ));
            item_tags.push(("minecraft:repairs_netherite_armor".to_string(), Vec::new()));
            item_tags.push(("minecraft:repairs_turtle_helmet".to_string(), Vec::new()));
            item_tags.push(("minecraft:repairs_wolf_armor".to_string(), Vec::new()));
        }
        registries.push(("minecraft:item".to_string(), item_tags));
    }

    if proto >= 767 {
        let names = synced_enchantment_names(proto);
        let ench_indices = |targets: &[&str]| -> Vec<i32> {
            targets
                .iter()
                .filter_map(|&t| names.iter().position(|&n| n == t).map(|i| i as i32))
                .collect()
        };
        let curse_ids = ench_indices(&["binding_curse", "vanishing_curse"]);
        let tooltip_order: Vec<i32> = (0..names.len() as i32).collect();
        registries.push((
            "minecraft:enchantment".to_string(),
            vec![
                ("minecraft:curse".to_string(), curse_ids),
                ("minecraft:tooltip_order".to_string(), tooltip_order),
                (
                    "minecraft:exclusive_set/armor".to_string(),
                    ench_indices(&[
                        "protection",
                        "fire_protection",
                        "blast_protection",
                        "projectile_protection",
                    ]),
                ),
                (
                    "minecraft:exclusive_set/boots".to_string(),
                    ench_indices(&["depth_strider", "frost_walker"]),
                ),
                (
                    "minecraft:exclusive_set/bow".to_string(),
                    ench_indices(&["infinity", "mending"]),
                ),
                (
                    "minecraft:exclusive_set/crossbow".to_string(),
                    ench_indices(&["multishot", "piercing"]),
                ),
                (
                    "minecraft:exclusive_set/damage".to_string(),
                    ench_indices(&[
                        "sharpness",
                        "smite",
                        "bane_of_arthropods",
                        "impaling",
                        "density",
                        "breach",
                    ]),
                ),
                (
                    "minecraft:exclusive_set/mining".to_string(),
                    ench_indices(&["fortune", "silk_touch"]),
                ),
                (
                    "minecraft:exclusive_set/riptide".to_string(),
                    ench_indices(&["channeling", "loyalty"]),
                ),
            ],
        ));
    }

    // `minecraft:damage_type` (`>= 766`): all 34 vanilla tags with exact per-version registry indices.
    if proto >= 766 {
        let damage_types = damage_types_for_protocol(proto);
        let damage_tags: Vec<(String, Vec<i32>)> = VANILLA_DAMAGE_TYPE_TAGS
            .iter()
            .map(|&(tag_name, members)| {
                let ids: Vec<i32> = members
                    .iter()
                    .filter_map(|&m| damage_types.iter().position(|&dt| dt == m).map(|i| i as i32))
                    .collect();
                (format!("minecraft:{tag_name}"), ids)
            })
            .collect();
        registries.push(("minecraft:damage_type".to_string(), damage_tags));
    }

    if proto >= 774 {
        registries.push((
            "minecraft:timeline".to_string(),
            vec![
                ("minecraft:in_overworld".to_string(), vec![0, 1, 2, 3]),
                ("minecraft:in_nether".to_string(), Vec::new()),
                ("minecraft:in_end".to_string(), Vec::new()),
                ("minecraft:universal".to_string(), Vec::new()),
            ],
        ));
    }

    if proto >= 775 {
        let mut banner_tags = vec![("minecraft:no_item_required".to_string(), vec![0])];
        for pattern_item in [
            "minecraft:pattern_item/flower",
            "minecraft:pattern_item/creeper",
            "minecraft:pattern_item/skull",
            "minecraft:pattern_item/mojang",
            "minecraft:pattern_item/globe",
            "minecraft:pattern_item/piglin",
            "minecraft:pattern_item/flow",
            "minecraft:pattern_item/guster",
            "minecraft:pattern_item/field_masoned",
            "minecraft:pattern_item/bordure_indented",
        ] {
            banner_tags.push((pattern_item.to_string(), Vec::new()));
        }
        registries.push(("minecraft:banner_pattern".to_string(), banner_tags));
    }

    ConfigClientbound::UpdateTags { registries }
}

fn write_tag_list(w: &mut PacketWriter, tags: &[(String, Vec<i32>)]) {
    w.write_varint(tags.len() as i32);
    for (tag_name, entries) in tags {
        w.write_string(tag_name);
        w.write_varint(entries.len() as i32);
        for &id in entries {
            w.write_varint(id);
        }
    }
}

/// Additional `minecraft:block` static tags required by `1.16.2–1.19.2` clients
/// (strictly disjoint from `ALL_BLOCK_TAG_NAMES`, `MINING_BLOCK_TAG_NAMES`, and `sword_efficient`).
const EXTRA_PLAY_BLOCK_TAG_NAMES: &[&str] = &[
    "acacia_logs",
    "ancient_city_replaceable",
    "bamboo_plantable_on",
    "base_stone_nether",
    "base_stone_overworld",
    "beacon_base_blocks",
    "bee_growables",
    "beehives",
    "birch_logs",
    "campfires",
    "candle_cakes",
    "candles",
    "cave_vines",
    "coal_ores",
    "copper_ores",
    "coral_blocks",
    "coral_plants",
    "corals",
    "crimson_stems",
    "crops",
    "crystal_sound_blocks",
    "dark_oak_logs",
    "deepslate_ore_replaceables",
    "diamond_ores",
    "dragon_immune",
    "dripstone_replaceable_blocks",
    "emerald_ores",
    "enderman_holdable",
    "features_cannot_replace",
    "flower_pots",
    "flowers",
    "geode_invalid_blocks",
    "gold_ores",
    "guarded_by_piglins",
    "hoglin_repellents",
    "inside_step_sound_blocks",
    "iron_ores",
    "jungle_logs",
    "lapis_ores",
    "lava_pool_stone_cannot_replace",
    "lava_pool_stone_replaceables",
    "logs_that_burn",
    "lush_ground_replaceable",
    "mangrove_logs_can_grow_through",
    "mangrove_roots_can_grow_through",
    "moss_replaceable",
    "mushroom_grow_block",
    "nether_carver_replaceables",
    "non_flammable_wood",
    "nylium",
    "oak_logs",
    "occludes_vibration_signals",
    "overworld_carver_replaceables",
    "piglin_repellents",
    "prevent_mob_spawning_inside",
    "redstone_ores",
    "shulker_boxes",
    "small_dripleaf_placeable",
    "small_flowers",
    "soul_fire_base_blocks",
    "spruce_logs",
    "stone_bricks",
    "stone_ore_replaceables",
    "strider_warm_blocks",
    "tall_flowers",
    "underwater_bonemeals",
    "unstable_bottom_center",
    "valid_spawn",
    "wall_corals",
    "wall_post_override",
    "warped_stems",
    "wart_blocks",
    "wither_immune",
    "wither_summon_base_blocks",
];

/// All 69 `minecraft:item` static tags required by `1.16.2–1.17.1` (and cleanly sent for `393..=763`).
const PLAY_STATIC_ITEM_TAG_NAMES: &[&str] = &[
    "acacia_logs",
    "anvil",
    "arrows",
    "axolotl_tempt_items",
    "banners",
    "beacon_payment_items",
    "beds",
    "birch_logs",
    "boats",
    "buttons",
    "candles",
    "carpets",
    "cluster_max_harvestables",
    "coal_ores",
    "coals",
    "copper_ores",
    "creeper_drop_music_discs",
    "crimson_stems",
    "dark_oak_logs",
    "diamond_ores",
    "doors",
    "emerald_ores",
    "fences",
    "fishes",
    "flowers",
    "fox_food",
    "freeze_immune_wearables",
    "gold_ores",
    "ignored_by_piglin_babies",
    "iron_ores",
    "jungle_logs",
    "lapis_ores",
    "leaves",
    "lectern_books",
    "logs",
    "logs_that_burn",
    "music_discs",
    "non_flammable_wood",
    "oak_logs",
    "occludes_vibration_signals",
    "piglin_food",
    "piglin_loved",
    "piglin_repellents",
    "planks",
    "rails",
    "redstone_ores",
    "sand",
    "saplings",
    "signs",
    "slabs",
    "small_flowers",
    "soul_fire_base_blocks",
    "spruce_logs",
    "stairs",
    "stone_bricks",
    "stone_crafting_materials",
    "stone_tool_materials",
    "tall_flowers",
    "trapdoors",
    "walls",
    "warped_stems",
    "wooden_buttons",
    "wooden_doors",
    "wooden_fences",
    "wooden_pressure_plates",
    "wooden_slabs",
    "wooden_stairs",
    "wooden_trapdoors",
    "wool",
];

/// All 10 `minecraft:entity_type` static tags required by `1.16.2–1.17.1` (sent for `477..=763`).
const PLAY_STATIC_ENTITY_TAG_NAMES: &[&str] = &[
    "arrows",
    "axolotl_always_hostiles",
    "axolotl_hunt_targets",
    "beehive_inhabitors",
    "freeze_hurts_extra_types",
    "freeze_immune_entity_types",
    "impact_projectiles",
    "powder_snow_walkable_mobs",
    "raiders",
    "skeletons",
];

/// Returns the statically memoized Play-state `UPDATE_TAGS` payload for `1.13–1.20.1` (`393..=763`).
pub fn encode_play_update_tags_cached(version: ProtocolVersion) -> Bytes {
    let proto = version.protocol;
    if !(393..=763).contains(&proto) {
        return Bytes::new();
    }
    let cache = PLAY_UPDATE_TAGS_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(hit) = cache
        .read()
        .expect("play update tags cache lock")
        .get(&proto)
        .cloned()
    {
        return hit;
    }
    let built = Bytes::from(encode_play_update_tags_uncached(version));
    let mut guard = cache.write().expect("play update tags cache lock");
    guard.entry(proto).or_insert_with(|| built.clone()).clone()
}

/// Encodes the Play-state `UPDATE_TAGS` payload for `1.13–1.20.1` (`393..=763`).
///
/// - `1.13–1.13.2` (`393..=404`): 3 unnamed tag lists (`blocks`, `items`, `fluids`).
/// - `1.14–1.16.5` (`477..=754`): 4 unnamed tag lists (`blocks`, `items`, `fluids`, `entity_types`).
/// - `1.17–1.20.1` (`755..=763`): generic registry-keyed format (`block`, `item`, `fluid`,
///   `entity_type`, `game_event`).
pub fn encode_play_update_tags(version: ProtocolVersion) -> Vec<u8> {
    encode_play_update_tags_cached(version).to_vec()
}

fn encode_play_update_tags_uncached(version: ProtocolVersion) -> Vec<u8> {
    let proto = version.protocol;
    if !(393..=763).contains(&proto) {
        return Vec::new();
    }

    let mut block_tags: Vec<(String, Vec<i32>)> = Vec::with_capacity(
        ALL_BLOCK_TAG_NAMES.len()
            + MINING_BLOCK_TAG_NAMES.len()
            + EXTRA_PLAY_BLOCK_TAG_NAMES.len()
            + 1,
    );
    for &name in ALL_BLOCK_TAG_NAMES {
        let wire_name = if proto < 759 && name == "wool_carpets" {
            "carpets"
        } else {
            name
        };
        block_tags.push((
            format!("minecraft:{wire_name}"),
            block_tag_ids(proto, name).to_vec(),
        ));
    }
    for &name in MINING_BLOCK_TAG_NAMES {
        block_tags.push((
            format!("minecraft:{name}"),
            mining_block_tag_ids(proto, name).to_vec(),
        ));
    }
    if proto >= 755 {
        block_tags.push((
            format!("minecraft:{SWORD_EFFICIENT_TAG_NAME}"),
            mining_block_tag_ids(proto, SWORD_EFFICIENT_TAG_NAME).to_vec(),
        ));
    }
    for &name in EXTRA_PLAY_BLOCK_TAG_NAMES {
        if ALL_BLOCK_TAG_NAMES.contains(&name)
            || MINING_BLOCK_TAG_NAMES.contains(&name)
            || name == SWORD_EFFICIENT_TAG_NAME
            || name == "carpets"
        {
            continue;
        }
        block_tags.push((format!("minecraft:{name}"), Vec::new()));
    }

    let item_tags: Vec<(String, Vec<i32>)> = PLAY_STATIC_ITEM_TAG_NAMES
        .iter()
        .map(|&name| {
            let wire_name = if proto >= 759 && name == "carpets" {
                "wool_carpets"
            } else {
                name
            };
            let ids = match name {
                "arrows" => collect_item_tag_ids(proto, &[262]),
                _ => Vec::new(),
            };
            (format!("minecraft:{wire_name}"), ids)
        })
        .collect();
    let fluid_tags: Vec<(String, Vec<i32>)> = ALL_FLUID_TAG_NAMES
        .iter()
        .map(|&name| {
            (
                format!("minecraft:{name}"),
                resolved_fluid_tag_ids(proto, name).to_vec(),
            )
        })
        .collect();
    let entity_tags: Vec<(String, Vec<i32>)> = PLAY_STATIC_ENTITY_TAG_NAMES
        .iter()
        .map(|&name| {
            let ids = match name {
                "arrows" => collect_entity_tag_ids(proto, &["arrow", "spectral_arrow"]),
                "impact_projectiles" => collect_entity_tag_ids(
                    proto,
                    &[
                        "arrow",
                        "spectral_arrow",
                        "snowball",
                        "fireball",
                        "small_fireball",
                        "egg",
                        "trident",
                        "dragon_fireball",
                        "wither_skull",
                    ],
                ),
                "raiders" => collect_entity_tag_ids(
                    proto,
                    &[
                        "evoker",
                        "pillager",
                        "ravager",
                        "vindicator",
                        "illusioner",
                        "witch",
                    ],
                ),
                "skeletons" => {
                    collect_entity_tag_ids(proto, &["skeleton", "stray", "wither_skeleton"])
                }
                _ => Vec::new(),
            };
            (format!("minecraft:{name}"), ids)
        })
        .collect();

    let mut w = PacketWriter::new();
    if proto <= 404 {
        // 1.13 - 1.13.2: 3 unnamed tag lists (blocks, items, fluids).
        write_tag_list(&mut w, &block_tags);
        write_tag_list(&mut w, &item_tags);
        write_tag_list(&mut w, &fluid_tags);
    } else if proto <= 754 {
        // 1.14 - 1.16.5: 4 unnamed tag lists (blocks, items, fluids, entity_types).
        write_tag_list(&mut w, &block_tags);
        write_tag_list(&mut w, &item_tags);
        write_tag_list(&mut w, &fluid_tags);
        write_tag_list(&mut w, &entity_tags);
    } else {
        // 1.17 - 1.20.1: generic registry-keyed format.
        let game_event_tags = vec![
            (
                "minecraft:ignore_vibrations_sneaking".to_string(),
                Vec::new(),
            ),
            ("minecraft:vibrations".to_string(), Vec::new()),
        ];
        let registries: [(&str, &[TagEntries]); 5] = [
            ("minecraft:block", &block_tags),
            ("minecraft:item", &item_tags),
            ("minecraft:fluid", &fluid_tags),
            ("minecraft:entity_type", &entity_tags),
            ("minecraft:game_event", &game_event_tags),
        ];
        w.write_varint(registries.len() as i32);
        for (registry_id, tags) in registries {
            w.write_string(registry_id);
            write_tag_list(&mut w, tags);
        }
    }
    w.into_inner()
}

fn per_registry_packet(
    version: ProtocolVersion,
    registry_id: &str,
    entries: Vec<RegistryEntry>,
) -> (i32, Vec<u8>) {
    ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
        registry_id: registry_id.to_string(),
        entries,
    })
    .encode(version)
}

// ===========================================================================
// Legacy Registry Codec NBT (`1.16–1.20.4`, protocols `735..=765`)
// ===========================================================================

/// Returns the statically memoized `1.16–1.20.4` (`735..=765`) registry codec NBT compound
/// (Named NBT for `<= 763`, anonymous Network NBT for `764..=765`).
pub fn build_legacy_registry_codec_nbt_for_version_cached(version: ProtocolVersion) -> Bytes {
    build_legacy_registry_codec_nbt_cached(version, None)
}

/// Builds the exact version-specific `1.16–1.20.4` (`735..=765`) registry codec NBT compound
/// (Named NBT for `<= 763`, anonymous Network NBT for `764..=765`).
pub fn build_legacy_registry_codec_nbt_for_version(version: ProtocolVersion) -> Vec<u8> {
    build_legacy_registry_codec_nbt_cached(version, None).to_vec()
}

/// Builds a version-specific `1.16–1.20.4` (`735..=765`) registry codec NBT compound with an
/// explicit overworld `(overworld_height, overworld_min_y)` override (applied on `1.17+` / `>= 755`).
pub fn build_legacy_registry_codec_nbt_for_version_and_height(
    version: ProtocolVersion,
    overworld_height: i32,
    overworld_min_y: i32,
) -> Vec<u8> {
    build_legacy_registry_codec_nbt_cached(version, Some((overworld_height, overworld_min_y)))
        .to_vec()
}

fn build_legacy_registry_codec_nbt_cached(
    version: ProtocolVersion,
    overworld_override: Option<(i32, i32)>,
) -> Bytes {
    let key = (cache_proto_key(version), overworld_override);
    let cache = LEGACY_REGISTRY_CODEC_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(hit) = cache
        .read()
        .expect("legacy registry codec cache lock")
        .get(&key)
        .cloned()
    {
        return hit;
    }
    let built = Bytes::from(build_legacy_registry_codec_nbt_impl(
        version,
        overworld_override,
    ));
    let mut guard = cache.write().expect("legacy registry codec cache lock");
    if overworld_override.is_some() && guard.len() >= 256 {
        return built;
    }
    guard.entry(key).or_insert_with(|| built.clone()).clone()
}

fn build_legacy_registry_codec_nbt_impl(
    version: ProtocolVersion,
    overworld_override: Option<(i32, i32)>,
) -> Vec<u8> {
    let proto = version.protocol;

    // `1.16–1.16.1` (`735..=736`): flat `{ "dimension": [ { name, shrunk, ... }, ... ] }`.
    if proto <= 736 {
        let entries = vec![(
            "dimension".to_string(),
            NbtValue::List(vec![
                NbtValue::Compound(dimension_type_fields_1_16_0(Dimension::Overworld, true)),
                NbtValue::Compound(dimension_type_fields_1_16_0(Dimension::Nether, true)),
                NbtValue::Compound(dimension_type_fields_1_16_0(Dimension::End, true)),
            ]),
        )];
        return NbtValue::encode_named_compound("", &entries);
    }

    let mut entries = vec![
        (
            "minecraft:dimension_type".to_string(),
            NbtValue::Compound(vec![
                (
                    "type".to_string(),
                    NbtValue::String("minecraft:dimension_type".to_string()),
                ),
                (
                    "value".to_string(),
                    NbtValue::List(vec![
                        codec_entry(
                            "minecraft:overworld",
                            0,
                            legacy_dimension_type_fields_with_height(
                                proto,
                                Dimension::Overworld,
                                overworld_override,
                            ),
                        ),
                        codec_entry(
                            "minecraft:the_nether",
                            1,
                            legacy_dimension_type_fields(proto, Dimension::Nether),
                        ),
                        codec_entry(
                            "minecraft:the_end",
                            2,
                            legacy_dimension_type_fields(proto, Dimension::End),
                        ),
                    ]),
                ),
            ]),
        ),
        (
            "minecraft:worldgen/biome".to_string(),
            NbtValue::Compound(vec![
                (
                    "type".to_string(),
                    NbtValue::String("minecraft:worldgen/biome".to_string()),
                ),
                (
                    "value".to_string(),
                    NbtValue::List(
                        STANDARD_OVERWORLD_BIOMES
                            .iter()
                            .enumerate()
                            .map(|(idx, spec)| {
                                codec_entry(
                                    &format!("minecraft:{}", spec.name_for_protocol(proto)),
                                    idx as i32,
                                    legacy_biome_fields_for_spec(proto, spec),
                                )
                            })
                            .collect(),
                    ),
                ),
            ]),
        ),
    ];

    if proto == 759 {
        // `1.19.0` (`759`): nested `decoration` schema with ALL 3 entries (`chat`, `system`, `game_info`).
        entries.push((
            "minecraft:chat_type".to_string(),
            NbtValue::Compound(vec![
                (
                    "type".to_string(),
                    NbtValue::String("minecraft:chat_type".to_string()),
                ),
                (
                    "value".to_string(),
                    NbtValue::List(vec![
                        codec_entry("minecraft:chat", 0, chat_type_1_19_0_chat()),
                        codec_entry("minecraft:system", 1, chat_type_1_19_0_system()),
                        codec_entry("minecraft:game_info", 2, chat_type_1_19_0_game_info()),
                    ]),
                ),
            ]),
        ));
    } else if proto >= 760 {
        // `1.19.1–1.20.4` (`760..=765`): flattened `chat_type` schema.
        let chat_list = STANDARD_CHAT_TYPES
            .iter()
            .enumerate()
            .map(|(idx, spec)| {
                codec_entry(
                    &format!("minecraft:{}", spec.id),
                    idx as i32,
                    chat_type_fields_from_spec(spec),
                )
            })
            .collect();
        entries.push((
            "minecraft:chat_type".to_string(),
            NbtValue::Compound(vec![
                (
                    "type".to_string(),
                    NbtValue::String("minecraft:chat_type".to_string()),
                ),
                ("value".to_string(), NbtValue::List(chat_list)),
            ]),
        ));
    }

    if proto >= 762 {
        // `1.19.4–1.20.4` (`762..=765`): ALL 44 vanilla damage types (`0..44`).
        let damage_list = BASE_DAMAGE_TYPES_44
            .iter()
            .enumerate()
            .map(|(idx, &short)| {
                codec_entry(
                    &format!("minecraft:{short}"),
                    idx as i32,
                    damage_type_fields_for_id(short),
                )
            })
            .collect();
        entries.push((
            "minecraft:damage_type".to_string(),
            NbtValue::Compound(vec![
                (
                    "type".to_string(),
                    NbtValue::String("minecraft:damage_type".to_string()),
                ),
                ("value".to_string(), NbtValue::List(damage_list)),
            ]),
        ));
    }

    if proto >= 764 {
        NbtValue::encode_network_compound(&entries)
    } else {
        NbtValue::encode_named_compound("", &entries)
    }
}

/// Returns the statically memoized `dimension_type` Named NBT compound tailored to `version`
/// (`735..=765`) and `dim`.
pub fn dimension_type_named_nbt_for_version_cached(
    version: ProtocolVersion,
    dim: Dimension,
) -> Bytes {
    let key = (cache_proto_key(version), dimension_cache_key(dim));
    let cache = DIMENSION_TYPE_NAMED_NBT_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(hit) = cache
        .read()
        .expect("dimension type named nbt cache lock")
        .get(&key)
        .cloned()
    {
        return hit;
    }
    let fields = if version.protocol <= 736 {
        dimension_type_fields_1_16_0(dim, false)
    } else {
        legacy_dimension_type_fields(version.protocol, dim)
    };
    let built = Bytes::from(NbtValue::encode_named_compound("", &fields));
    let mut guard = cache.write().expect("dimension type named nbt cache lock");
    guard.entry(key).or_insert_with(|| built.clone()).clone()
}

/// Encodes a single `dimension_type` Named NBT compound tailored to `version` (`735..=765`) and `dim`.
pub fn dimension_type_named_nbt_for_version(version: ProtocolVersion, dim: Dimension) -> Vec<u8> {
    dimension_type_named_nbt_for_version_cached(version, dim).to_vec()
}

/// Builds a compact `1.16–1.20.4` registry codec NBT compound for `JoinGame` / `ConfigRegistryData`.
pub fn build_legacy_registry_codec_nbt(network_nbt: bool) -> Vec<u8> {
    let ver = if network_nbt {
        ProtocolVersion::V1_20_4
    } else {
        ProtocolVersion::V1_20
    };
    build_legacy_registry_codec_nbt_for_version(ver)
}

/// Builds a `1.20` (`network_nbt = false`) or `1.20.4` (`network_nbt = true`) registry codec NBT
/// compound with explicit overworld `height` and `min_y`.
///
/// For arbitrary `1.16–1.20.4` versions, prefer [`build_legacy_registry_codec_nbt_for_version_and_height`].
pub fn build_legacy_registry_codec_nbt_for_height(
    network_nbt: bool,
    overworld_height: i32,
    overworld_min_y: i32,
) -> Vec<u8> {
    let ver = if network_nbt {
        ProtocolVersion::V1_20_4
    } else {
        ProtocolVersion::V1_20
    };
    build_legacy_registry_codec_nbt_for_version_and_height(ver, overworld_height, overworld_min_y)
}

/// Encodes a single `dimension_type` Network NBT compound for `1.20.2–1.21.5`.
pub fn dimension_type_nbt(dim_id: i8, has_skylight: bool, height: i32, min_y: i32) -> Vec<u8> {
    NbtValue::encode_network_compound(&dimension_type_fields(dim_id, has_skylight, height, min_y))
}

/// Encodes a named `dimension_type` NBT compound for `1.16.2–1.20.1`.
pub fn dimension_type_named_nbt(dim_id: i8, has_skylight: bool, height: i32, min_y: i32) -> Vec<u8> {
    NbtValue::encode_named_compound(
        "",
        &dimension_type_fields(dim_id, has_skylight, height, min_y),
    )
}

fn codec_entry(name: &str, id: i32, element: Vec<(String, NbtValue)>) -> NbtValue {
    NbtValue::Compound(vec![
        ("name".to_string(), NbtValue::String(name.to_string())),
        ("id".to_string(), NbtValue::Int(id)),
        ("element".to_string(), NbtValue::Compound(element)),
    ])
}

// ===========================================================================
// Dimension Type Schema Builders (`735..=778+`)
// ===========================================================================

fn dimension_type_fields_1_16_0(dim: Dimension, include_name: bool) -> Vec<(String, NbtValue)> {
    let (name, shrunk, natural, ambient_light, infiniburn, skylight, bed, anchor, piglin, raids, logical_height, ultrawarm, ceiling, fixed_time) =
        match dim {
            Dimension::Overworld => (
                "minecraft:overworld",
                0i8,
                1i8,
                0.0f32,
                "minecraft:infiniburn_overworld",
                1i8,
                1i8,
                0i8,
                0i8,
                1i8,
                256i32,
                0i8,
                0i8,
                None,
            ),
            Dimension::Nether => (
                "minecraft:the_nether",
                1,
                0,
                0.1,
                "minecraft:infiniburn_nether",
                0,
                0,
                1,
                1,
                0,
                128,
                1,
                1,
                Some(18_000i64),
            ),
            Dimension::End => (
                "minecraft:the_end",
                0,
                0,
                0.0,
                "minecraft:infiniburn_end",
                0,
                0,
                0,
                0,
                1,
                256,
                0,
                0,
                Some(6_000i64),
            ),
        };
    let mut fields = Vec::with_capacity(15);
    if include_name {
        fields.push(("name".to_string(), NbtValue::String(name.to_string())));
    }
    fields.extend([
        ("shrunk".to_string(), NbtValue::Byte(shrunk)),
        ("natural".to_string(), NbtValue::Byte(natural)),
        ("ambient_light".to_string(), NbtValue::Float(ambient_light)),
        ("infiniburn".to_string(), NbtValue::String(infiniburn.to_string())),
        ("has_skylight".to_string(), NbtValue::Byte(skylight)),
        ("bed_works".to_string(), NbtValue::Byte(bed)),
        ("respawn_anchor_works".to_string(), NbtValue::Byte(anchor)),
        ("piglin_safe".to_string(), NbtValue::Byte(piglin)),
        ("has_raids".to_string(), NbtValue::Byte(raids)),
        ("logical_height".to_string(), NbtValue::Int(logical_height)),
        ("ultrawarm".to_string(), NbtValue::Byte(ultrawarm)),
        ("has_ceiling".to_string(), NbtValue::Byte(ceiling)),
    ]);
    if let Some(ft) = fixed_time {
        fields.push(("fixed_time".to_string(), NbtValue::Long(ft)));
    }
    fields
}

fn legacy_dimension_type_fields(protocol: i32, dim: Dimension) -> Vec<(String, NbtValue)> {
    legacy_dimension_type_fields_with_height(protocol, dim, None)
}

fn legacy_dimension_type_fields_with_height(
    protocol: i32,
    dim: Dimension,
    overworld_override: Option<(i32, i32)>,
) -> Vec<(String, NbtValue)> {
    let hash_prefix = if protocol >= 758 { "#" } else { "" };
    let (overworld_min_y, overworld_height) = match overworld_override {
        Some((h, min_y)) if protocol >= 755 => (min_y, h),
        _ if protocol >= 757 => (-64, 384),
        _ => (0, 256),
    };

    let (
        effects,
        infiniburn_tag,
        coordinate_scale,
        ambient_light,
        has_skylight,
        has_ceiling,
        ultrawarm,
        natural,
        piglin_safe,
        bed_works,
        respawn_anchor_works,
        has_raids,
        min_y,
        height,
        logical_height,
        fixed_time,
        monster_light,
        monster_block_light,
    ) = match dim {
        Dimension::Overworld => (
            "minecraft:overworld",
            "minecraft:infiniburn_overworld",
            1.0f64,
            0.0f32,
            1i8,
            0i8,
            0i8,
            1i8,
            0i8,
            1i8,
            0i8,
            1i8,
            overworld_min_y,
            overworld_height,
            overworld_height,
            None,
            0i32,
            0i32,
        ),
        Dimension::Nether => (
            "minecraft:the_nether",
            "minecraft:infiniburn_nether",
            8.0,
            0.1,
            0,
            1,
            1,
            0,
            1,
            0,
            1,
            0,
            0,
            256,
            128,
            Some(18_000i64),
            7,
            15,
        ),
        Dimension::End => (
            "minecraft:the_end",
            "minecraft:infiniburn_end",
            1.0,
            0.0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            1,
            0,
            256,
            256,
            Some(6_000i64),
            0,
            0,
        ),
    };

    let mut fields = vec![
        ("piglin_safe".to_string(), NbtValue::Byte(piglin_safe)),
        ("natural".to_string(), NbtValue::Byte(natural)),
        ("ambient_light".to_string(), NbtValue::Float(ambient_light)),
        (
            "infiniburn".to_string(),
            NbtValue::String(format!("{hash_prefix}{infiniburn_tag}")),
        ),
        (
            "respawn_anchor_works".to_string(),
            NbtValue::Byte(respawn_anchor_works),
        ),
        ("has_skylight".to_string(), NbtValue::Byte(has_skylight)),
        ("bed_works".to_string(), NbtValue::Byte(bed_works)),
        ("effects".to_string(), NbtValue::String(effects.to_string())),
        ("has_raids".to_string(), NbtValue::Byte(has_raids)),
        ("logical_height".to_string(), NbtValue::Int(logical_height)),
        (
            "coordinate_scale".to_string(),
            NbtValue::Double(coordinate_scale),
        ),
        ("ultrawarm".to_string(), NbtValue::Byte(ultrawarm)),
        ("has_ceiling".to_string(), NbtValue::Byte(has_ceiling)),
    ];
    if let Some(ft) = fixed_time {
        fields.push(("fixed_time".to_string(), NbtValue::Long(ft)));
    }
    if protocol >= 755 {
        fields.push(("min_y".to_string(), NbtValue::Int(min_y)));
        fields.push(("height".to_string(), NbtValue::Int(height)));
    }
    if protocol >= 759 {
        fields.push((
            "monster_spawn_light_level".to_string(),
            NbtValue::Int(monster_light),
        ));
        fields.push((
            "monster_spawn_block_light_limit".to_string(),
            NbtValue::Int(monster_block_light),
        ));
    }
    fields
}

fn modern_dimension_type_nbt(version: ProtocolVersion, dim: Dimension) -> Vec<u8> {
    let proto = version.protocol;
    if proto < 774 {
        let mut fields = legacy_dimension_type_fields(proto, dim);
        // `1.21.6–1.21.10` (`771..=773`): add `cloud_height: 192` for Overworld.
        if proto >= 771 && dim == Dimension::Overworld {
            fields.push(("cloud_height".to_string(), NbtValue::Int(192)));
        }
        // `1.21.9–1.21.10` (`773`): `the_end` ambient_light becomes `0.25f`.
        if proto >= 773 && dim == Dimension::End {
            if let Some((_, val)) = fields.iter_mut().find(|(k, _)| k == "ambient_light") {
                *val = NbtValue::Float(0.25);
            }
        }
        // Use flattened `1.20.5+` uniform int provider for overworld/end monster_spawn_light_level.
        if dim != Dimension::Nether {
            if let Some((_, val)) = fields
                .iter_mut()
                .find(|(k, _)| k == "monster_spawn_light_level")
            {
                *val = uniform_light_level_1_20_5();
            }
        }
        return NbtValue::encode_network_compound(&fields);
    }

    // `1.21.11+` (`>= 774`): Environment Attributes schema!
    // Removes `bed_works`, `effects`, `natural`, `piglin_safe`, `respawn_anchor_works`,
    // `ultrawarm`, `has_raids`, `cloud_height`, `fixed_time`.
    let mut fields = match dim {
        Dimension::Overworld => {
            let mut attrs = vec![
                (
                    "minecraft:gameplay/bed_rule".to_string(),
                    NbtValue::Compound(vec![
                        ("can_set_spawn".to_string(), NbtValue::String("always".to_string())),
                        ("can_sleep".to_string(), NbtValue::String("when_dark".to_string())),
                        (
                            "error_message".to_string(),
                            NbtValue::Compound(vec![(
                                "translate".to_string(),
                                NbtValue::String("block.minecraft.bed.no_sleep".to_string()),
                            )]),
                        ),
                    ]),
                ),
                (
                    "minecraft:gameplay/nether_portal_spawns_piglin".to_string(),
                    NbtValue::Byte(1),
                ),
                (
                    "minecraft:gameplay/respawn_anchor_works".to_string(),
                    NbtValue::Byte(0),
                ),
                (
                    "minecraft:visual/cloud_color".to_string(),
                    NbtValue::String("#ccffffff".to_string()),
                ),
                (
                    "minecraft:visual/cloud_height".to_string(),
                    NbtValue::Float(192.33),
                ),
                (
                    "minecraft:visual/fog_color".to_string(),
                    NbtValue::String("#c0d8ff".to_string()),
                ),
                (
                    "minecraft:visual/sky_color".to_string(),
                    NbtValue::String("#78a7ff".to_string()),
                ),
            ];
            if proto >= 775 {
                attrs.push((
                    "minecraft:visual/ambient_light_color".to_string(),
                    NbtValue::String("#0a0a0a".to_string()),
                ));
            }
            vec![
                ("ambient_light".to_string(), NbtValue::Float(0.0)),
                ("attributes".to_string(), NbtValue::Compound(attrs)),
                ("cardinal_light".to_string(), NbtValue::String("default".to_string())),
                ("coordinate_scale".to_string(), NbtValue::Double(1.0)),
                ("has_ceiling".to_string(), NbtValue::Byte(0)),
                ("has_fixed_time".to_string(), NbtValue::Byte(0)),
                ("has_skylight".to_string(), NbtValue::Byte(1)),
                ("height".to_string(), NbtValue::Int(384)),
                (
                    "infiniburn".to_string(),
                    NbtValue::String("#minecraft:infiniburn_overworld".to_string()),
                ),
                ("logical_height".to_string(), NbtValue::Int(384)),
                ("min_y".to_string(), NbtValue::Int(-64)),
                ("monster_spawn_block_light_limit".to_string(), NbtValue::Int(0)),
                (
                    "monster_spawn_light_level".to_string(),
                    uniform_light_level_1_20_5(),
                ),
                ("skybox".to_string(), NbtValue::String("overworld".to_string())),
                (
                    "timelines".to_string(),
                    NbtValue::String("#minecraft:in_overworld".to_string()),
                ),
            ]
        }
        Dimension::Nether => {
            let mut attrs = vec![
                (
                    "minecraft:gameplay/respawn_anchor_works".to_string(),
                    NbtValue::Byte(1),
                ),
                (
                    "minecraft:visual/fog_color".to_string(),
                    NbtValue::String("#330808".to_string()),
                ),
            ];
            if proto >= 775 {
                attrs.push((
                    "minecraft:visual/ambient_light_color".to_string(),
                    NbtValue::String("#302821".to_string()),
                ));
            }
            vec![
                ("ambient_light".to_string(), NbtValue::Float(0.1)),
                ("attributes".to_string(), NbtValue::Compound(attrs)),
                ("cardinal_light".to_string(), NbtValue::String("nether".to_string())),
                ("coordinate_scale".to_string(), NbtValue::Double(8.0)),
                ("has_ceiling".to_string(), NbtValue::Byte(1)),
                ("has_fixed_time".to_string(), NbtValue::Byte(1)),
                ("has_skylight".to_string(), NbtValue::Byte(0)),
                ("height".to_string(), NbtValue::Int(256)),
                (
                    "infiniburn".to_string(),
                    NbtValue::String("#minecraft:infiniburn_nether".to_string()),
                ),
                ("logical_height".to_string(), NbtValue::Int(128)),
                ("min_y".to_string(), NbtValue::Int(0)),
                ("monster_spawn_block_light_limit".to_string(), NbtValue::Int(15)),
                ("monster_spawn_light_level".to_string(), NbtValue::Int(7)),
                ("skybox".to_string(), NbtValue::String("none".to_string())),
                (
                    "timelines".to_string(),
                    NbtValue::String("#minecraft:in_nether".to_string()),
                ),
            ]
        }
        Dimension::End => {
            let mut attrs = vec![
                (
                    "minecraft:visual/fog_color".to_string(),
                    NbtValue::String("#181318".to_string()),
                ),
                (
                    "minecraft:visual/sky_color".to_string(),
                    NbtValue::String("#000000".to_string()),
                ),
            ];
            if proto >= 775 {
                attrs.push((
                    "minecraft:visual/ambient_light_color".to_string(),
                    NbtValue::String("#3f473f".to_string()),
                ));
            }
            vec![
                ("ambient_light".to_string(), NbtValue::Float(0.25)),
                ("attributes".to_string(), NbtValue::Compound(attrs)),
                ("cardinal_light".to_string(), NbtValue::String("default".to_string())),
                ("coordinate_scale".to_string(), NbtValue::Double(1.0)),
                ("has_ceiling".to_string(), NbtValue::Byte(0)),
                ("has_fixed_time".to_string(), NbtValue::Byte(1)),
                ("has_skylight".to_string(), NbtValue::Byte(0)),
                ("height".to_string(), NbtValue::Int(256)),
                (
                    "infiniburn".to_string(),
                    NbtValue::String("#minecraft:infiniburn_end".to_string()),
                ),
                ("logical_height".to_string(), NbtValue::Int(256)),
                ("min_y".to_string(), NbtValue::Int(0)),
                ("monster_spawn_block_light_limit".to_string(), NbtValue::Int(0)),
                (
                    "monster_spawn_light_level".to_string(),
                    uniform_light_level_1_20_5(),
                ),
                ("skybox".to_string(), NbtValue::String("end".to_string())),
                (
                    "timelines".to_string(),
                    NbtValue::String("#minecraft:in_end".to_string()),
                ),
            ]
        }
    };

    if proto >= 775 {
        fields.push((
            "has_ender_dragon_fight".to_string(),
            NbtValue::Byte(i8::from(dim == Dimension::End)),
        ));
        match dim {
            Dimension::Overworld => fields.push((
                "default_clock".to_string(),
                NbtValue::String("minecraft:overworld".to_string()),
            )),
            Dimension::End => fields.push((
                "default_clock".to_string(),
                NbtValue::String("minecraft:the_end".to_string()),
            )),
            Dimension::Nether => {}
        }
    }

    NbtValue::encode_network_compound(&fields)
}

fn uniform_light_level_1_20_5() -> NbtValue {
    NbtValue::Compound(vec![
        (
            "type".to_string(),
            NbtValue::String("minecraft:uniform".to_string()),
        ),
        ("min_inclusive".to_string(), NbtValue::Int(0)),
        ("max_inclusive".to_string(), NbtValue::Int(7)),
    ])
}

fn dimension_type_fields(
    dim_id: i8,
    has_skylight: bool,
    height: i32,
    min_y: i32,
) -> Vec<(String, NbtValue)> {
    let (effects, infiniburn, coord_scale, ambient_light, logical_height, fixed_time) = match dim_id
    {
        -1 => (
            "minecraft:the_nether",
            "#minecraft:infiniburn_nether",
            8.0f64,
            0.1f32,
            128i32.min(height),
            Some(18_000i64),
        ),
        1 => (
            "minecraft:the_end",
            "#minecraft:infiniburn_end",
            1.0,
            0.0,
            height,
            Some(6_000i64),
        ),
        _ => (
            "minecraft:overworld",
            "#minecraft:infiniburn_overworld",
            1.0,
            0.0,
            height,
            None,
        ),
    };
    let mut fields = vec![
        ("piglin_safe".to_string(), NbtValue::Byte(i8::from(dim_id == -1))),
        ("natural".to_string(), NbtValue::Byte(i8::from(dim_id == 0))),
        ("ambient_light".to_string(), NbtValue::Float(ambient_light)),
        ("infiniburn".to_string(), NbtValue::String(infiniburn.to_string())),
        (
            "respawn_anchor_works".to_string(),
            NbtValue::Byte(i8::from(dim_id == -1)),
        ),
        ("has_skylight".to_string(), NbtValue::Byte(i8::from(has_skylight))),
        ("bed_works".to_string(), NbtValue::Byte(i8::from(dim_id == 0))),
        ("effects".to_string(), NbtValue::String(effects.to_string())),
        ("has_raids".to_string(), NbtValue::Byte(i8::from(dim_id != -1))),
        ("logical_height".to_string(), NbtValue::Int(logical_height)),
        ("coordinate_scale".to_string(), NbtValue::Double(coord_scale)),
        ("ultrawarm".to_string(), NbtValue::Byte(i8::from(dim_id == -1))),
        ("has_ceiling".to_string(), NbtValue::Byte(i8::from(dim_id == -1))),
        ("min_y".to_string(), NbtValue::Int(min_y)),
        ("height".to_string(), NbtValue::Int(height)),
        ("monster_spawn_light_level".to_string(), NbtValue::Int(0)),
        ("monster_spawn_block_light_limit".to_string(), NbtValue::Int(0)),
    ];
    if let Some(ft) = fixed_time {
        fields.push(("fixed_time".to_string(), NbtValue::Long(ft)));
    }
    fields
}

// ===========================================================================
// Biome, Damage Type, Chat Type, and Modern Registry Schemas
// ===========================================================================

struct BiomeSpec {
    modern_name: &'static str,
    pre_1_18_name: &'static str,
    category: &'static str,
    precipitation: &'static str,
    temperature: f32,
    downfall: f32,
    depth: f32,
    scale: f32,
    sky_color: i32,
    sky_hex: &'static str,
    water_color: i32,
    water_hex: &'static str,
    water_fog_color: i32,
    water_fog_hex: &'static str,
}

impl BiomeSpec {
    const fn name_for_protocol(&self, protocol: i32) -> &'static str {
        if protocol < 757 {
            self.pre_1_18_name
        } else {
            self.modern_name
        }
    }
}

/// Registered Overworld biomes sent in `minecraft:worldgen/biome` (`1.16.2–26.4+`).
///
/// Index `0` is ALWAYS `minecraft:plains` and index `1` is ALWAYS `minecraft:taiga`.
const STANDARD_OVERWORLD_BIOMES: [BiomeSpec; 15] = [
    BiomeSpec {
        modern_name: "plains",
        pre_1_18_name: "plains",
        category: "plains",
        precipitation: "rain",
        temperature: 0.8,
        downfall: 0.4,
        depth: 0.125,
        scale: 0.05,
        sky_color: 7_907_327,
        sky_hex: "#78a7ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "taiga",
        pre_1_18_name: "taiga",
        category: "taiga",
        precipitation: "rain",
        temperature: 0.25,
        downfall: 0.8,
        depth: 0.2,
        scale: 0.2,
        sky_color: 8_233_727,
        sky_hex: "#7da2ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "ocean",
        pre_1_18_name: "ocean",
        category: "ocean",
        precipitation: "rain",
        temperature: 0.5,
        downfall: 0.5,
        depth: -1.0,
        scale: 0.1,
        sky_color: 8_103_167,
        sky_hex: "#7ba4ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "desert",
        pre_1_18_name: "desert",
        category: "desert",
        precipitation: "none",
        temperature: 2.0,
        downfall: 0.0,
        depth: 0.125,
        scale: 0.05,
        sky_color: 7_254_527,
        sky_hex: "#6eb1ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "windswept_hills",
        pre_1_18_name: "mountains",
        category: "extreme_hills",
        precipitation: "rain",
        temperature: 0.2,
        downfall: 0.3,
        depth: 1.0,
        scale: 0.5,
        sky_color: 8_233_727,
        sky_hex: "#7da2ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "forest",
        pre_1_18_name: "forest",
        category: "forest",
        precipitation: "rain",
        temperature: 0.7,
        downfall: 0.8,
        depth: 0.1,
        scale: 0.2,
        sky_color: 7_972_607,
        sky_hex: "#79a6ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "swamp",
        pre_1_18_name: "swamp",
        category: "swamp",
        precipitation: "rain",
        temperature: 0.8,
        downfall: 0.9,
        depth: -0.2,
        scale: 0.1,
        sky_color: 7_907_327,
        sky_hex: "#78a7ff",
        water_color: 6_388_580,
        water_hex: "#617b64",
        water_fog_color: 2_302_743,
        water_fog_hex: "#232317",
    },
    BiomeSpec {
        modern_name: "river",
        pre_1_18_name: "river",
        category: "river",
        precipitation: "rain",
        temperature: 0.5,
        downfall: 0.5,
        depth: -0.5,
        scale: 0.0,
        sky_color: 8_103_167,
        sky_hex: "#7ba4ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "snowy_plains",
        pre_1_18_name: "snowy_tundra",
        category: "icy",
        precipitation: "snow",
        temperature: 0.0,
        downfall: 0.5,
        depth: 0.125,
        scale: 0.05,
        sky_color: 8_364_543,
        sky_hex: "#7fa1ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "jungle",
        pre_1_18_name: "jungle",
        category: "jungle",
        precipitation: "rain",
        temperature: 0.95,
        downfall: 0.9,
        depth: 0.1,
        scale: 0.2,
        sky_color: 7_842_047,
        sky_hex: "#77a8ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "dark_forest",
        pre_1_18_name: "dark_forest",
        category: "forest",
        precipitation: "rain",
        temperature: 0.7,
        downfall: 0.8,
        depth: 0.1,
        scale: 0.2,
        sky_color: 7_972_607,
        sky_hex: "#79a6ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "badlands",
        pre_1_18_name: "badlands",
        category: "mesa",
        precipitation: "none",
        temperature: 2.0,
        downfall: 0.0,
        depth: 0.1,
        scale: 0.2,
        sky_color: 7_254_527,
        sky_hex: "#6eb1ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "savanna",
        pre_1_18_name: "savanna",
        category: "savanna",
        precipitation: "none",
        temperature: 1.2,
        downfall: 0.0,
        depth: 0.125,
        scale: 0.05,
        sky_color: 7_254_527,
        sky_hex: "#6eb1ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "beach",
        pre_1_18_name: "beach",
        category: "beach",
        precipitation: "rain",
        temperature: 0.8,
        downfall: 0.4,
        depth: 0.0,
        scale: 0.025,
        sky_color: 7_907_327,
        sky_hex: "#78a7ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
    BiomeSpec {
        modern_name: "birch_forest",
        pre_1_18_name: "birch_forest",
        category: "forest",
        precipitation: "rain",
        temperature: 0.6,
        downfall: 0.6,
        depth: 0.1,
        scale: 0.2,
        sky_color: 8_037_887,
        sky_hex: "#7aa5ff",
        water_color: 4_159_204,
        water_hex: "#3f76e4",
        water_fog_color: 329_011,
        water_fog_hex: "#050533",
    },
];

/// Total number of registered Overworld biomes in `minecraft:worldgen/biome`.
pub const REGISTERED_BIOME_COUNT: usize = STANDARD_OVERWORLD_BIOMES.len();

/// Maps a 1.8.9 numeric biome ID (`0..=255`) to its registered index (`0..REGISTERED_BIOME_COUNT`)
/// in `minecraft:worldgen/biome` for `1.16.2–26.4+` (`>= 751`).
pub const fn legacy_biome_to_registered_index(biome_1_8: u8) -> i32 {
    match biome_1_8 {
        0 | 10 | 24 => 2,                                      // ocean
        1 | 129 => 0,                                          // plains
        2 | 17 | 130 => 3,                                     // desert
        3 | 20 | 34 | 131 | 162 => 4,                          // windswept_hills / mountains
        4 | 18 | 132 => 5,                                     // forest
        5 | 19 | 30 | 31 | 32 | 33 | 133 | 158 | 160 | 161 => 1, // taiga
        6 | 134 => 6,                                          // swamp
        7 | 11 => 7,                                           // river
        12 | 13 | 140 => 8,                                    // snowy_plains / snowy_tundra
        16 | 25 | 26 => 13,                                    // beach
        21 | 22 | 23 | 149 | 151 => 9,                         // jungle
        27 | 28 | 155 | 156 => 14,                             // birch_forest
        29 | 157 => 10,                                        // dark_forest
        35 | 36 | 163 | 164 => 12,                             // savanna
        37 | 38 | 39 | 165 | 166 | 167 => 11,                  // badlands
        _ => 0,                                                // fallback -> plains
    }
}

fn legacy_biome_fields_for_spec(protocol: i32, spec: &BiomeSpec) -> Vec<(String, NbtValue)> {
    let mut fields = Vec::new();
    if protocol >= 762 {
        fields.push((
            "has_precipitation".to_string(),
            NbtValue::Byte(i8::from(spec.precipitation != "none")),
        ));
    } else {
        fields.push((
            "precipitation".to_string(),
            NbtValue::String(spec.precipitation.to_string()),
        ));
    }
    if protocol <= 758 {
        fields.push((
            "category".to_string(),
            NbtValue::String(spec.category.to_string()),
        ));
    }
    if protocol <= 756 {
        fields.push(("depth".to_string(), NbtValue::Float(spec.depth)));
        fields.push(("scale".to_string(), NbtValue::Float(spec.scale)));
    }
    fields.push(("temperature".to_string(), NbtValue::Float(spec.temperature)));
    fields.push(("downfall".to_string(), NbtValue::Float(spec.downfall)));
    fields.push((
        "effects".to_string(),
        NbtValue::Compound(vec![
            ("fog_color".to_string(), NbtValue::Int(12_638_463)),
            ("water_color".to_string(), NbtValue::Int(spec.water_color)),
            (
                "water_fog_color".to_string(),
                NbtValue::Int(spec.water_fog_color),
            ),
            ("sky_color".to_string(), NbtValue::Int(spec.sky_color)),
        ]),
    ));
    fields
}

fn modern_biome_nbt_for_spec(version: ProtocolVersion, spec: &BiomeSpec) -> Vec<u8> {
    if version.protocol < 774 {
        let fields = legacy_biome_fields_for_spec(version.protocol, spec);
        return NbtValue::encode_network_compound(&fields);
    }
    // `1.21.11+` (`>= 774`): `sky_color`, `fog_color`, `water_fog_color` live in `attributes`.
    let fields = vec![
        (
            "has_precipitation".to_string(),
            NbtValue::Byte(i8::from(spec.precipitation != "none")),
        ),
        ("temperature".to_string(), NbtValue::Float(spec.temperature)),
        ("downfall".to_string(), NbtValue::Float(spec.downfall)),
        (
            "attributes".to_string(),
            NbtValue::Compound(vec![
                (
                    "minecraft:visual/sky_color".to_string(),
                    NbtValue::String(spec.sky_hex.to_string()),
                ),
                (
                    "minecraft:visual/fog_color".to_string(),
                    NbtValue::String("#c0d8ff".to_string()),
                ),
                (
                    "minecraft:visual/water_fog_color".to_string(),
                    NbtValue::String(spec.water_fog_hex.to_string()),
                ),
            ]),
        ),
        (
            "effects".to_string(),
            NbtValue::Compound(vec![(
                "water_color".to_string(),
                NbtValue::String(spec.water_hex.to_string()),
            )]),
        ),
    ];
    NbtValue::encode_network_compound(&fields)
}

/// All 44 base vanilla `minecraft:damage_type` short names (`1.19.4–1.20.4`, `762..=765`).
const BASE_DAMAGE_TYPES_44: &[&str] = &[
    "arrow",
    "bad_respawn_point",
    "cactus",
    "cramming",
    "dragon_breath",
    "drown",
    "dry_out",
    "explosion",
    "fall",
    "falling_anvil",
    "falling_block",
    "falling_stalactite",
    "fireball",
    "fireworks",
    "fly_into_wall",
    "freeze",
    "generic",
    "generic_kill",
    "hot_floor",
    "in_fire",
    "in_wall",
    "indirect_magic",
    "lava",
    "lightning_bolt",
    "magic",
    "mob_attack",
    "mob_attack_no_aggro",
    "mob_projectile",
    "on_fire",
    "out_of_world",
    "outside_border",
    "player_attack",
    "player_explosion",
    "sonic_boom",
    "stalagmite",
    "starve",
    "sting",
    "sweet_berry_bush",
    "thorns",
    "thrown",
    "trident",
    "unattributed_fireball",
    "wither",
    "wither_skull",
];

fn damage_types_for_protocol(protocol: i32) -> Vec<&'static str> {
    let mut out = BASE_DAMAGE_TYPES_44.to_vec();
    if protocol >= 766 {
        out.push("spit");
    }
    if protocol >= 767 {
        out.push("campfire");
        out.push("wind_charge");
    }
    if protocol >= 768 {
        out.push("ender_pearl");
        out.push("mace_smash");
    }
    if protocol >= 774 {
        out.push("spear");
    }
    if protocol >= 776 {
        out.push("sulfur_cube_hot");
    }
    out.sort_unstable();
    out
}

fn damage_type_fields_for_id(short_id: &str) -> Vec<(String, NbtValue)> {
    vec![
        ("message_id".to_string(), NbtValue::String(short_id.to_string())),
        (
            "scaling".to_string(),
            NbtValue::String("when_caused_by_living_non_player".to_string()),
        ),
        ("exhaustion".to_string(), NbtValue::Float(0.0)),
    ]
}

fn damage_type_nbt_for_id(short_id: &str, network_nbt: bool) -> Vec<u8> {
    let fields = damage_type_fields_for_id(short_id);
    if network_nbt {
        NbtValue::encode_network_compound(&fields)
    } else {
        NbtValue::encode_named_compound("", &fields)
    }
}

struct ChatTypeSpec {
    id: &'static str,
    chat_key: &'static str,
    chat_params: &'static [&'static str],
    narration_key: &'static str,
    narration_params: &'static [&'static str],
}

const STANDARD_CHAT_TYPES: &[ChatTypeSpec] = &[
    ChatTypeSpec {
        id: "chat",
        chat_key: "chat.type.text",
        chat_params: &["sender", "content"],
        narration_key: "chat.type.text.narrate",
        narration_params: &["sender", "content"],
    },
    ChatTypeSpec {
        id: "say_command",
        chat_key: "chat.type.announcement",
        chat_params: &["sender", "content"],
        narration_key: "chat.type.text.narrate",
        narration_params: &["sender", "content"],
    },
    ChatTypeSpec {
        id: "msg_command_incoming",
        chat_key: "commands.message.display.incoming",
        chat_params: &["sender", "content"],
        narration_key: "chat.type.text.narrate",
        narration_params: &["sender", "content"],
    },
    ChatTypeSpec {
        id: "msg_command_outgoing",
        chat_key: "commands.message.display.outgoing",
        chat_params: &["target", "content"],
        narration_key: "chat.type.text.narrate",
        narration_params: &["sender", "content"],
    },
    ChatTypeSpec {
        id: "team_msg_command_incoming",
        chat_key: "chat.type.team.text",
        chat_params: &["target", "sender", "content"],
        narration_key: "chat.type.text.narrate",
        narration_params: &["sender", "content"],
    },
    ChatTypeSpec {
        id: "team_msg_command_outgoing",
        chat_key: "chat.type.team.sent",
        chat_params: &["target", "sender", "content"],
        narration_key: "chat.type.text.narrate",
        narration_params: &["sender", "content"],
    },
    ChatTypeSpec {
        id: "emote_command",
        chat_key: "chat.type.emote",
        chat_params: &["sender", "content"],
        narration_key: "chat.type.emote",
        narration_params: &["sender", "content"],
    },
];

fn chat_decoration_compound(key: &str, params: &[&str]) -> NbtValue {
    NbtValue::Compound(vec![
        ("translation_key".to_string(), NbtValue::String(key.to_string())),
        (
            "parameters".to_string(),
            NbtValue::List(
                params
                    .iter()
                    .map(|&p| NbtValue::String(p.to_string()))
                    .collect(),
            ),
        ),
    ])
}

fn chat_type_fields_from_spec(spec: &ChatTypeSpec) -> Vec<(String, NbtValue)> {
    vec![
        (
            "chat".to_string(),
            chat_decoration_compound(spec.chat_key, spec.chat_params),
        ),
        (
            "narration".to_string(),
            chat_decoration_compound(spec.narration_key, spec.narration_params),
        ),
    ]
}

/// `1.19.0` (`759`) `minecraft:chat` with nested `decoration` and `priority`.
fn chat_type_1_19_0_chat() -> Vec<(String, NbtValue)> {
    vec![
        (
            "chat".to_string(),
            NbtValue::Compound(vec![(
                "decoration".to_string(),
                chat_decoration_compound("chat.type.text", &["sender", "content"]),
            )]),
        ),
        (
            "narration".to_string(),
            NbtValue::Compound(vec![
                (
                    "decoration".to_string(),
                    chat_decoration_compound("chat.type.text.narrate", &["sender", "content"]),
                ),
                ("priority".to_string(), NbtValue::String("chat".to_string())),
            ]),
        ),
    ]
}

/// `1.19.0` (`759`) `minecraft:system` entry (index 1).
fn chat_type_1_19_0_system() -> Vec<(String, NbtValue)> {
    vec![
        ("chat".to_string(), NbtValue::Compound(Vec::new())),
        (
            "narration".to_string(),
            NbtValue::Compound(vec![(
                "priority".to_string(),
                NbtValue::String("system".to_string()),
            )]),
        ),
    ]
}

/// `1.19.0` (`759`) `minecraft:game_info` entry (index 2).
fn chat_type_1_19_0_game_info() -> Vec<(String, NbtValue)> {
    vec![("overlay".to_string(), NbtValue::Compound(Vec::new()))]
}

fn trim_pattern_nbt(version: ProtocolVersion) -> Vec<u8> {
    let mut fields = vec![
        (
            "asset_id".to_string(),
            NbtValue::String("minecraft:coast".to_string()),
        ),
        (
            "description".to_string(),
            NbtValue::Compound(vec![(
                "translate".to_string(),
                NbtValue::String("trim_pattern.minecraft.coast".to_string()),
            )]),
        ),
        ("decal".to_string(), NbtValue::Byte(0)),
    ];
    if version.protocol <= 769 {
        fields.push((
            "template_item".to_string(),
            NbtValue::String("minecraft:coast_armor_trim_smithing_template".to_string()),
        ));
    }
    NbtValue::encode_network_compound(&fields)
}

#[derive(Copy, Clone)]
struct TrimMaterialSpec {
    name: &'static str,
    ingredient: &'static str,
    item_model_index: f32,
}

const TRIM_MATERIALS_BASE: &[TrimMaterialSpec] = &[
    TrimMaterialSpec {
        name: "quartz",
        ingredient: "minecraft:quartz",
        item_model_index: 0.1,
    },
    TrimMaterialSpec {
        name: "iron",
        ingredient: "minecraft:iron_ingot",
        item_model_index: 0.2,
    },
    TrimMaterialSpec {
        name: "netherite",
        ingredient: "minecraft:netherite_ingot",
        item_model_index: 0.3,
    },
    TrimMaterialSpec {
        name: "redstone",
        ingredient: "minecraft:redstone",
        item_model_index: 0.4,
    },
    TrimMaterialSpec {
        name: "copper",
        ingredient: "minecraft:copper_ingot",
        item_model_index: 0.5,
    },
    TrimMaterialSpec {
        name: "gold",
        ingredient: "minecraft:gold_ingot",
        item_model_index: 0.6,
    },
    TrimMaterialSpec {
        name: "emerald",
        ingredient: "minecraft:emerald",
        item_model_index: 0.7,
    },
    TrimMaterialSpec {
        name: "diamond",
        ingredient: "minecraft:diamond",
        item_model_index: 0.8,
    },
    TrimMaterialSpec {
        name: "lapis",
        ingredient: "minecraft:lapis_lazuli",
        item_model_index: 0.9,
    },
    TrimMaterialSpec {
        name: "amethyst",
        ingredient: "minecraft:amethyst_shard",
        item_model_index: 1.0,
    },
];

const TRIM_MATERIAL_RESIN: TrimMaterialSpec = TrimMaterialSpec {
    name: "resin",
    ingredient: "minecraft:resin_brick",
    item_model_index: 0.11,
};

fn trim_materials_for_protocol(protocol: i32) -> Vec<TrimMaterialSpec> {
    let mut out = TRIM_MATERIALS_BASE.to_vec();
    if protocol >= 769 {
        out.push(TRIM_MATERIAL_RESIN);
    }
    out
}

fn trim_material_nbt(version: ProtocolVersion, spec: TrimMaterialSpec) -> Vec<u8> {
    let desc = (
        "description".to_string(),
        NbtValue::Compound(vec![(
            "translate".to_string(),
            NbtValue::String(format!("trim_material.minecraft.{}", spec.name)),
        )]),
    );
    let fields = if version.protocol >= 777 {
        // `26.3+` (`>= 777`): `asset_name` replaced by `palette_id`!
        vec![
            (
                "palette_id".to_string(),
                NbtValue::String(format!("minecraft:trim/{}", spec.name)),
            ),
            desc,
        ]
    } else if version.protocol >= 770 {
        // `1.21.5–26.2` (`770..=776`): `ingredient` and `item_model_index` removed.
        vec![
            ("asset_name".to_string(), NbtValue::String(spec.name.to_string())),
            desc,
        ]
    } else if version.protocol >= 769 {
        // `1.21.4` (`769`): `item_model_index` removed; `ingredient` still required.
        vec![
            ("asset_name".to_string(), NbtValue::String(spec.name.to_string())),
            (
                "ingredient".to_string(),
                NbtValue::String(spec.ingredient.to_string()),
            ),
            desc,
        ]
    } else {
        // `1.20.5–1.21.3` (`766..=768`).
        vec![
            ("asset_name".to_string(), NbtValue::String(spec.name.to_string())),
            (
                "ingredient".to_string(),
                NbtValue::String(spec.ingredient.to_string()),
            ),
            (
                "item_model_index".to_string(),
                NbtValue::Float(spec.item_model_index),
            ),
            desc,
        ]
    };
    NbtValue::encode_network_compound(&fields)
}

/// All 39 vanilla Minecraft 1.8.9 `minecraft:banner_pattern` registry names (`"base"` at index 0),
/// matching `chunk_translator::banner_pattern_code_to_modern`.
pub(crate) const VANILLA_1_8_9_BANNER_PATTERNS: &[&str] = &[
    "base",
    "square_bottom_left",
    "square_bottom_right",
    "square_top_left",
    "square_top_right",
    "stripe_bottom",
    "stripe_top",
    "stripe_left",
    "stripe_right",
    "stripe_center",
    "stripe_middle",
    "stripe_downright",
    "stripe_downleft",
    "small_stripes",
    "cross",
    "straight_cross",
    "diagonal_left",
    "diagonal_right",
    "diagonal_up_left",
    "diagonal_up_right",
    "half_vertical",
    "half_vertical_right",
    "half_horizontal",
    "half_horizontal_bottom",
    "triangle_bottom",
    "triangle_top",
    "triangles_bottom",
    "triangles_top",
    "circle",
    "rhombus",
    "border",
    "curly_border",
    "bricks",
    "gradient",
    "gradient_up",
    "creeper",
    "skull",
    "flower",
    "mojang",
];

/// Returns the registered `minecraft:banner_pattern` short names for `protocol` (`>= 766`).
pub(crate) fn banner_patterns_for_protocol(protocol: i32) -> Vec<&'static str> {
    let mut patterns = VANILLA_1_8_9_BANNER_PATTERNS.to_vec();
    if protocol >= 767 {
        patterns.push("flow");
        patterns.push("guster");
    }
    patterns
}

fn banner_pattern_nbt(name: &str) -> Vec<u8> {
    NbtValue::encode_network_compound(&[
        (
            "asset_id".to_string(),
            NbtValue::String(format!("minecraft:{name}")),
        ),
        (
            "translation_key".to_string(),
            NbtValue::String(format!("block.minecraft.banner.{name}")),
        ),
    ])
}

fn wolf_variant_pale_nbt(version: ProtocolVersion) -> Vec<u8> {
    let fields = if version.protocol <= 769 {
        vec![
            (
                "wild_texture".to_string(),
                NbtValue::String("minecraft:entity/wolf/wolf".to_string()),
            ),
            (
                "tame_texture".to_string(),
                NbtValue::String("minecraft:entity/wolf/wolf_tame".to_string()),
            ),
            (
                "angry_texture".to_string(),
                NbtValue::String("minecraft:entity/wolf/wolf_angry".to_string()),
            ),
            ("biomes".to_string(), NbtValue::List(Vec::new())),
        ]
    } else if version.protocol <= 774 {
        vec![(
            "assets".to_string(),
            NbtValue::Compound(vec![
                (
                    "wild".to_string(),
                    NbtValue::String("minecraft:entity/wolf/wolf".to_string()),
                ),
                (
                    "tame".to_string(),
                    NbtValue::String("minecraft:entity/wolf/wolf_tame".to_string()),
                ),
                (
                    "angry".to_string(),
                    NbtValue::String("minecraft:entity/wolf/wolf_angry".to_string()),
                ),
            ]),
        )]
    } else {
        vec![
            (
                "assets".to_string(),
                NbtValue::Compound(vec![
                    (
                        "wild".to_string(),
                        NbtValue::String("minecraft:entity/wolf/wolf".to_string()),
                    ),
                    (
                        "tame".to_string(),
                        NbtValue::String("minecraft:entity/wolf/wolf_tame".to_string()),
                    ),
                    (
                        "angry".to_string(),
                        NbtValue::String("minecraft:entity/wolf/wolf_angry".to_string()),
                    ),
                ]),
            ),
            (
                "baby_assets".to_string(),
                NbtValue::Compound(vec![
                    (
                        "wild".to_string(),
                        NbtValue::String("minecraft:entity/wolf/wolf_baby".to_string()),
                    ),
                    (
                        "tame".to_string(),
                        NbtValue::String("minecraft:entity/wolf/wolf_tame_baby".to_string()),
                    ),
                    (
                        "angry".to_string(),
                        NbtValue::String("minecraft:entity/wolf/wolf_angry_baby".to_string()),
                    ),
                ]),
            ),
        ]
    };
    NbtValue::encode_network_compound(&fields)
}

fn painting_variant_kebab_nbt() -> Vec<u8> {
    NbtValue::encode_network_compound(&[
        (
            "asset_id".to_string(),
            NbtValue::String("minecraft:kebab".to_string()),
        ),
        ("width".to_string(), NbtValue::Int(1)),
        ("height".to_string(), NbtValue::Int(1)),
    ])
}

fn minimal_enchantment_nbt(name: &str) -> Vec<u8> {
    NbtValue::encode_network_compound(&[
        (
            "description".to_string(),
            NbtValue::Compound(vec![(
                "translate".to_string(),
                NbtValue::String(format!("enchantment.minecraft.{name}")),
            )]),
        ),
        // Empty HolderSet.direct avoids requiring item tags in UpdateTags.
        ("supported_items".to_string(), NbtValue::List(Vec::new())),
        ("weight".to_string(), NbtValue::Int(10)),
        ("max_level".to_string(), NbtValue::Int(5)),
        (
            "min_cost".to_string(),
            NbtValue::Compound(vec![
                ("base".to_string(), NbtValue::Int(1)),
                ("per_level_above_first".to_string(), NbtValue::Int(11)),
            ]),
        ),
        (
            "max_cost".to_string(),
            NbtValue::Compound(vec![
                ("base".to_string(), NbtValue::Int(21)),
                ("per_level_above_first".to_string(), NbtValue::Int(11)),
            ]),
        ),
        ("anvil_cost".to_string(), NbtValue::Int(1)),
        (
            "slots".to_string(),
            NbtValue::List(vec![NbtValue::String("any".to_string())]),
        ),
    ])
}

const JUKEBOX_SONGS_BASE: &[&str] = &[
    "11",
    "13",
    "5",
    "blocks",
    "cat",
    "chirp",
    "creator",
    "creator_music_box",
    "far",
    "mall",
    "mellohi",
    "otherside",
    "pigstep",
    "precipice",
    "relic",
    "stal",
    "strad",
    "wait",
    "ward",
];

fn jukebox_songs_for_protocol(protocol: i32) -> Vec<&'static str> {
    let mut out = JUKEBOX_SONGS_BASE.to_vec();
    if protocol >= 771 {
        out.push("tears");
    }
    if protocol >= 772 {
        out.push("lava_chicken");
    }
    if protocol >= 776 {
        out.push("bounce");
    }
    if protocol >= 778 {
        out.push("flurry");
    }
    out
}

fn jukebox_song_nbt(name: &str) -> Vec<u8> {
    NbtValue::encode_network_compound(&[
        (
            "sound_event".to_string(),
            NbtValue::String(format!("minecraft:music_disc.{name}")),
        ),
        (
            "description".to_string(),
            NbtValue::Compound(vec![(
                "translate".to_string(),
                NbtValue::String(format!("jukebox_song.minecraft.{name}")),
            )]),
        ),
        ("length_in_seconds".to_string(), NbtValue::Float(180.0)),
        ("comparator_output".to_string(), NbtValue::Int(1)),
    ])
}

const GOAT_HORN_INSTRUMENTS: &[&str] = &[
    "ponder_goat_horn",
    "sing_goat_horn",
    "seek_goat_horn",
    "feel_goat_horn",
    "admire_goat_horn",
    "call_goat_horn",
    "yearn_goat_horn",
    "dream_goat_horn",
];

fn instrument_nbt(name: &str, sound_idx: usize) -> Vec<u8> {
    NbtValue::encode_network_compound(&[
        (
            "sound_event".to_string(),
            NbtValue::String(format!("minecraft:item.goat_horn.sound.{sound_idx}")),
        ),
        ("use_duration".to_string(), NbtValue::Float(7.0)),
        ("range".to_string(), NbtValue::Float(256.0)),
        (
            "description".to_string(),
            NbtValue::Compound(vec![(
                "translate".to_string(),
                NbtValue::String(format!("instrument.minecraft.{name}")),
            )]),
        ),
    ])
}

fn cat_variant_tabby_nbt(version: ProtocolVersion) -> Vec<u8> {
    if version.protocol >= 775 {
        NbtValue::encode_network_compound(&[
            (
                "asset_id".to_string(),
                NbtValue::String("minecraft:entity/cat/cat_tabby".to_string()),
            ),
            (
                "baby_asset_id".to_string(),
                NbtValue::String("minecraft:entity/cat/cat_tabby_baby".to_string()),
            ),
        ])
    } else {
        NbtValue::encode_network_compound(&[(
            "asset_id".to_string(),
            NbtValue::String("minecraft:entity/cat/tabby".to_string()),
        )])
    }
}

fn chicken_variant_nbt(version: ProtocolVersion, variant: &str) -> Vec<u8> {
    let mut fields = if version.protocol >= 775 {
        vec![
            (
                "asset_id".to_string(),
                NbtValue::String(format!("minecraft:entity/chicken/chicken_{variant}")),
            ),
            (
                "baby_asset_id".to_string(),
                NbtValue::String(format!("minecraft:entity/chicken/chicken_{variant}_baby")),
            ),
        ]
    } else {
        vec![(
            "asset_id".to_string(),
            NbtValue::String(format!("minecraft:entity/chicken/{variant}_chicken")),
        )]
    };
    if variant == "cold" {
        fields.push(("model".to_string(), NbtValue::String("cold".to_string())));
    }
    NbtValue::encode_network_compound(&fields)
}

fn cow_variant_temperate_nbt(version: ProtocolVersion) -> Vec<u8> {
    if version.protocol >= 775 {
        NbtValue::encode_network_compound(&[
            (
                "asset_id".to_string(),
                NbtValue::String("minecraft:entity/cow/cow_temperate".to_string()),
            ),
            (
                "baby_asset_id".to_string(),
                NbtValue::String("minecraft:entity/cow/cow_temperate_baby".to_string()),
            ),
        ])
    } else {
        NbtValue::encode_network_compound(&[(
            "asset_id".to_string(),
            NbtValue::String("minecraft:entity/cow/temperate_cow".to_string()),
        )])
    }
}

fn frog_variant_temperate_nbt(version: ProtocolVersion) -> Vec<u8> {
    let asset = if version.protocol >= 775 {
        "minecraft:entity/frog/frog_temperate"
    } else {
        "minecraft:entity/frog/temperate_frog"
    };
    NbtValue::encode_network_compound(&[(
        "asset_id".to_string(),
        NbtValue::String(asset.to_string()),
    )])
}

fn pig_variant_temperate_nbt(version: ProtocolVersion) -> Vec<u8> {
    if version.protocol >= 775 {
        NbtValue::encode_network_compound(&[
            (
                "asset_id".to_string(),
                NbtValue::String("minecraft:entity/pig/pig_temperate".to_string()),
            ),
            (
                "baby_asset_id".to_string(),
                NbtValue::String("minecraft:entity/pig/pig_temperate_baby".to_string()),
            ),
        ])
    } else {
        NbtValue::encode_network_compound(&[(
            "asset_id".to_string(),
            NbtValue::String("minecraft:entity/pig/temperate_pig".to_string()),
        )])
    }
}

fn wolf_sound_variant_classic_nbt(version: ProtocolVersion) -> Vec<u8> {
    if version.protocol >= 775 {
        let adult = NbtValue::Compound(vec![
            (
                "ambient_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.ambient".to_string()),
            ),
            (
                "death_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.death".to_string()),
            ),
            (
                "growl_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.growl".to_string()),
            ),
            (
                "hurt_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.hurt".to_string()),
            ),
            (
                "pant_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.pant".to_string()),
            ),
            (
                "whine_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.whine".to_string()),
            ),
            (
                "step_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.step".to_string()),
            ),
        ]);
        let baby = NbtValue::Compound(vec![
            (
                "ambient_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.ambient".to_string()),
            ),
            (
                "death_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.death".to_string()),
            ),
            (
                "growl_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.growl".to_string()),
            ),
            (
                "hurt_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.hurt".to_string()),
            ),
            (
                "pant_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.pant".to_string()),
            ),
            (
                "whine_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.whine".to_string()),
            ),
            (
                "step_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.step".to_string()),
            ),
        ]);
        NbtValue::encode_network_compound(&[
            ("adult_sounds".to_string(), adult),
            ("baby_sounds".to_string(), baby),
        ])
    } else {
        NbtValue::encode_network_compound(&[
            (
                "ambient_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.ambient".to_string()),
            ),
            (
                "death_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.death".to_string()),
            ),
            (
                "growl_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.growl".to_string()),
            ),
            (
                "hurt_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.hurt".to_string()),
            ),
            (
                "pant_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.pant".to_string()),
            ),
            (
                "whine_sound".to_string(),
                NbtValue::String("minecraft:entity.wolf.whine".to_string()),
            ),
        ])
    }
}

fn zombie_nautilus_variant_temperate_nbt() -> Vec<u8> {
    NbtValue::encode_network_compound(&[(
        "asset_id".to_string(),
        NbtValue::String("minecraft:entity/nautilus/zombie_nautilus".to_string()),
    )])
}

fn timeline_nbt(version: ProtocolVersion) -> Vec<u8> {
    let mut fields = vec![("period_ticks".to_string(), NbtValue::Int(24_000))];
    if version.protocol >= 775 {
        fields.push((
            "clock".to_string(),
            NbtValue::String("minecraft:overworld".to_string()),
        ));
    }
    NbtValue::encode_network_compound(&fields)
}

fn cat_sound_variant_classic_nbt() -> Vec<u8> {
    let sounds = NbtValue::Compound(vec![
        (
            "ambient_sound".to_string(),
            NbtValue::String("minecraft:entity.cat.ambient".to_string()),
        ),
        (
            "beg_for_food_sound".to_string(),
            NbtValue::String("minecraft:entity.cat.beg_for_food".to_string()),
        ),
        (
            "death_sound".to_string(),
            NbtValue::String("minecraft:entity.cat.death".to_string()),
        ),
        (
            "eat_sound".to_string(),
            NbtValue::String("minecraft:entity.cat.eat".to_string()),
        ),
        (
            "hiss_sound".to_string(),
            NbtValue::String("minecraft:entity.cat.hiss".to_string()),
        ),
        (
            "hurt_sound".to_string(),
            NbtValue::String("minecraft:entity.cat.hurt".to_string()),
        ),
        (
            "purr_sound".to_string(),
            NbtValue::String("minecraft:entity.cat.purr".to_string()),
        ),
        (
            "purreow_sound".to_string(),
            NbtValue::String("minecraft:entity.cat.purreow".to_string()),
        ),
        (
            "stray_ambient_sound".to_string(),
            NbtValue::String("minecraft:entity.cat.stray_ambient".to_string()),
        ),
    ]);
    NbtValue::encode_network_compound(&[
        ("adult_sounds".to_string(), sounds.clone()),
        ("baby_sounds".to_string(), sounds),
    ])
}

/// `cow_sound_variant` (`26.1+`) is FLAT (NOT split into `adult_sounds`/`baby_sounds`).
fn cow_sound_variant_classic_nbt() -> Vec<u8> {
    NbtValue::encode_network_compound(&[
        (
            "ambient_sound".to_string(),
            NbtValue::String("minecraft:entity.cow.ambient".to_string()),
        ),
        (
            "death_sound".to_string(),
            NbtValue::String("minecraft:entity.cow.death".to_string()),
        ),
        (
            "hurt_sound".to_string(),
            NbtValue::String("minecraft:entity.cow.hurt".to_string()),
        ),
        (
            "step_sound".to_string(),
            NbtValue::String("minecraft:entity.cow.step".to_string()),
        ),
    ])
}

fn pig_sound_variant_classic_nbt() -> Vec<u8> {
    let sounds = NbtValue::Compound(vec![
        (
            "ambient_sound".to_string(),
            NbtValue::String("minecraft:entity.pig.ambient".to_string()),
        ),
        (
            "death_sound".to_string(),
            NbtValue::String("minecraft:entity.pig.death".to_string()),
        ),
        (
            "eat_sound".to_string(),
            NbtValue::String("minecraft:entity.generic.eat".to_string()),
        ),
        (
            "hurt_sound".to_string(),
            NbtValue::String("minecraft:entity.pig.hurt".to_string()),
        ),
        (
            "step_sound".to_string(),
            NbtValue::String("minecraft:entity.pig.step".to_string()),
        ),
    ]);
    NbtValue::encode_network_compound(&[
        ("adult_sounds".to_string(), sounds.clone()),
        ("baby_sounds".to_string(), sounds),
    ])
}

fn chicken_sound_variant_classic_nbt() -> Vec<u8> {
    let sounds = NbtValue::Compound(vec![
        (
            "ambient_sound".to_string(),
            NbtValue::String("minecraft:entity.chicken.ambient".to_string()),
        ),
        (
            "death_sound".to_string(),
            NbtValue::String("minecraft:entity.chicken.death".to_string()),
        ),
        (
            "hurt_sound".to_string(),
            NbtValue::String("minecraft:entity.chicken.hurt".to_string()),
        ),
        (
            "step_sound".to_string(),
            NbtValue::String("minecraft:entity.chicken.step".to_string()),
        ),
    ]);
    NbtValue::encode_network_compound(&[
        ("adult_sounds".to_string(), sounds.clone()),
        ("baby_sounds".to_string(), sounds),
    ])
}

const DECORATED_POT_PATTERNS: &[&str] = &[
    "angler",
    "archer",
    "arms_up",
    "blade",
    "brewer",
    "burn",
    "danger",
    "explorer",
    "flow",
    "friend",
    "guster",
    "heart",
    "heartbreak",
    "howl",
    "miner",
    "mourner",
    "plenty",
    "prize",
    "scrape",
    "sheaf",
    "shelter",
    "skull",
    "snort",
];

fn decorated_pot_pattern_nbt(name: &str) -> Vec<u8> {
    NbtValue::encode_network_compound(&[(
        "asset_id".to_string(),
        NbtValue::String(format!("minecraft:{name}_pottery_pattern")),
    )])
}

/// All 138 vanilla `minecraft:block_sound_set` entries introduced in `26.4` (`>= 778`).
const BLOCK_SOUND_SETS_26_4: &[&str] = &[
    "amethyst_block",
    "amethyst_cluster",
    "ancient_debris",
    "anvil",
    "azalea",
    "azalea_leaves",
    "bamboo",
    "bamboo_sapling",
    "bamboo_wood",
    "bamboo_wood_hanging_sign",
    "basalt",
    "big_dripleaf",
    "blue_ice",
    "bone_block",
    "brittle_ice",
    "cactus_flower",
    "calcite",
    "candle",
    "cave_vines",
    "chain",
    "cherry_leaves",
    "cherry_sapling",
    "cherry_wood",
    "cherry_wood_hanging_sign",
    "chiseled_bookshelf",
    "chiseled_soulshale",
    "cinnabar",
    "cobweb",
    "copper",
    "copper_bulb",
    "copper_golem_statue",
    "copper_grate",
    "coral_block",
    "creaking_heart",
    "crop",
    "decorated_pot",
    "decorated_pot_cracked",
    "deepslate",
    "deepslate_bricks",
    "deepslate_tiles",
    "dried_ghast",
    "dripstone_block",
    "fire",
    "flowering_azalea",
    "froglight",
    "frogspawn",
    "frosted_ice",
    "fungus",
    "gilded_blackstone",
    "glass",
    "glow_lichen",
    "grass",
    "gravel",
    "hanging_roots",
    "hanging_sign",
    "hard_crop",
    "heavy_core",
    "honey_block",
    "ice",
    "ice_crystal",
    "icicle",
    "iron",
    "ladder",
    "lantern",
    "large_amethyst_bud",
    "leaf_litter",
    "lily_pad",
    "lodestone",
    "mangrove_roots",
    "medium_amethyst_bud",
    "metal",
    "moss",
    "moss_carpet",
    "mud",
    "mud_bricks",
    "muddy_mangrove_roots",
    "nether_bricks",
    "nether_gold_ore",
    "nether_ore",
    "nether_sprouts",
    "nether_wart",
    "nether_wood",
    "nether_wood_hanging_sign",
    "netherite_block",
    "netherrack",
    "nylium",
    "packed_ice",
    "packed_mud",
    "pink_petals",
    "pointed_dripstone",
    "polished_deepslate",
    "polished_tuff",
    "poplar_leaves",
    "potent_sulfur",
    "powder_snow",
    "red_shrub",
    "resin",
    "resin_bricks",
    "rooted_dirt",
    "roots",
    "sand",
    "scaffolding",
    "sculk",
    "sculk_catalyst",
    "sculk_sensor",
    "sculk_shrieker",
    "sculk_vein",
    "shelf",
    "shelf_mushroom",
    "shroomlight",
    "slime_block",
    "small_amethyst_bud",
    "small_dripleaf",
    "snow",
    "soul_sand",
    "soul_soil",
    "spawner",
    "sponge",
    "spore_blossom",
    "stem",
    "stone",
    "straw_bed",
    "sulfur",
    "sulfur_spike",
    "suspicious_gravel",
    "suspicious_sand",
    "sweet_berry_bush",
    "trial_spawner",
    "tuff",
    "tuff_bricks",
    "vault",
    "vine",
    "wart_block",
    "weeping_vines",
    "wet_grass",
    "wet_sponge",
    "wood",
    "wool",
];

/// All 27 vanilla `minecraft:dispense_behavior` entries introduced in `26.4` (`>= 778`).
const DISPENSE_BEHAVIORS_26_4: &[&str] = &[
    "armor_stand",
    "boat",
    "bone_meal",
    "brush",
    "carved_pumpkin",
    "chest",
    "default",
    "default_projectile",
    "dropper",
    "empty_bucket",
    "equipment",
    "filled_bucket",
    "fire_charge",
    "firework_rocket",
    "flint_and_steel",
    "glass_bottle",
    "glowstone",
    "honeycomb",
    "minecart",
    "potion",
    "shears",
    "shulker_box",
    "spawn_egg",
    "thrown_potion",
    "tnt",
    "wind_charge",
    "wither_skeleton_skull",
];

// ===========================================================================
// Nameless NBT Tag Scanner (supports TAG_Compound 0x0A AND TAG_List 0x09!)
// ===========================================================================

fn skip_single_nameless_nbt_tag(reader: &mut PacketReader<'_>) -> Result<Vec<u8>, ProtocolError> {
    let start = reader.as_slice();
    let mut budget = crate::multiversion::nbt_text::NbtBudget::default();
    let tag = reader.read_u8()?;
    budget.charge_bytes(1)?;
    if tag == 0 || tag > 12 {
        return Err(ProtocolError::InvalidNbt(format!(
            "expected valid nameless NBT root tag (1..=12), got 0x{tag:02X}"
        )));
    }
    skip_payload_inner(reader, tag, 0, &mut budget)?;
    let consumed = start.len() - reader.as_slice().len();
    Ok(start[..consumed].to_vec())
}

fn skip_compound_inner(
    reader: &mut PacketReader<'_>,
    depth: usize,
    budget: &mut crate::multiversion::nbt_text::NbtBudget,
) -> Result<(), ProtocolError> {
    if depth >= 128 {
        return Err(ProtocolError::InvalidNbt("NBT depth exceeded".to_string()));
    }
    budget.charge_nodes(1)?;
    loop {
        let child = reader.read_u8()?;
        budget.charge_bytes(1)?;
        if child == 0x00 {
            return Ok(());
        }
        let nlen = reader.read_u16()? as usize;
        budget.charge_bytes(nlen.saturating_add(2))?;
        reader.read_bytes(nlen)?;
        skip_payload_inner(reader, child, depth + 1, budget)?;
    }
}

fn skip_payload_inner(
    reader: &mut PacketReader<'_>,
    tag_type: u8,
    depth: usize,
    budget: &mut crate::multiversion::nbt_text::NbtBudget,
) -> Result<(), ProtocolError> {
    if depth >= 128 {
        return Err(ProtocolError::InvalidNbt("NBT depth exceeded".to_string()));
    }
    match tag_type {
        1 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(1)?;
            reader.read_bytes(1)?;
            Ok(())
        }
        2 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(2)?;
            reader.read_bytes(2)?;
            Ok(())
        }
        3 | 5 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(4)?;
            reader.read_bytes(4)?;
            Ok(())
        }
        4 | 6 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(8)?;
            reader.read_bytes(8)?;
            Ok(())
        }
        7 => {
            budget.charge_nodes(1)?;
            let l = reader.read_i32()?;
            if l < 0 {
                return Err(ProtocolError::NegativeLength(l));
            }
            let l_usize = l as usize;
            budget.charge_bytes(l_usize.saturating_add(4))?;
            reader.read_bytes(l_usize)?;
            Ok(())
        }
        8 => {
            budget.charge_nodes(1)?;
            let l = reader.read_u16()? as usize;
            budget.charge_bytes(l.saturating_add(2))?;
            reader.read_bytes(l)?;
            Ok(())
        }
        9 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(5)?;
            let elem = reader.read_u8()?;
            let count = reader.read_i32()?;
            if elem > 12 {
                return Err(ProtocolError::InvalidNbt(format!(
                    "invalid TAG_List element type: {elem}"
                )));
            }
            if count < 0 {
                return Err(ProtocolError::NegativeLength(count));
            }
            if count > 0 && elem == 0 {
                return Err(ProtocolError::InvalidNbt(format!(
                    "invalid non-empty TAG_List element type: {elem}"
                )));
            }
            let count_usize = count as usize;
            if count_usize > budget.nodes_left {
                return Err(ProtocolError::InvalidNbt(
                    "NBT node budget exceeded".to_string(),
                ));
            }
            for _ in 0..count_usize {
                skip_payload_inner(reader, elem, depth + 1, budget)?;
            }
            Ok(())
        }
        10 => skip_compound_inner(reader, depth, budget),
        11 => {
            budget.charge_nodes(1)?;
            let count = reader.read_i32()?;
            if count < 0 {
                return Err(ProtocolError::NegativeLength(count));
            }
            let byte_len = (count as usize)
                .checked_mul(4)
                .ok_or_else(|| ProtocolError::InvalidNbt("TAG_Int_Array overflow".to_string()))?;
            budget.charge_bytes(byte_len.saturating_add(4))?;
            reader.read_bytes(byte_len)?;
            Ok(())
        }
        12 => {
            budget.charge_nodes(1)?;
            let count = reader.read_i32()?;
            if count < 0 {
                return Err(ProtocolError::NegativeLength(count));
            }
            let byte_len = (count as usize)
                .checked_mul(8)
                .ok_or_else(|| ProtocolError::InvalidNbt("TAG_Long_Array overflow".to_string()))?;
            budget.charge_bytes(byte_len.saturating_add(4))?;
            reader.read_bytes(byte_len)?;
            Ok(())
        }
        other => Err(ProtocolError::InvalidNbt(format!("unknown tag {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multiversion::nbt_text::read_compound_entries;

    fn parse_network_compound(raw: &[u8]) -> Vec<(String, NbtValue)> {
        let mut r = PacketReader::new(raw);
        assert_eq!(r.read_u8().unwrap(), 0x0A);
        let entries = read_compound_entries(&mut r, 0).unwrap();
        assert!(r.is_empty());
        entries
    }

    fn parse_named_compound(raw: &[u8]) -> Vec<(String, NbtValue)> {
        let mut r = PacketReader::new(raw);
        assert_eq!(r.read_u8().unwrap(), 0x0A);
        let name_len = r.read_u16().unwrap() as usize;
        r.read_bytes(name_len).unwrap();
        let entries = read_compound_entries(&mut r, 0).unwrap();
        assert!(r.is_empty());
        entries
    }

    #[test]
    fn config_phase_packets_build_and_decode_across_all_modern_versions() {
        for ver in [
            ProtocolVersion::V1_20_2,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_1,
            ProtocolVersion::V1_21_3,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V1_21_6,
            ProtocolVersion::V1_21_8,
            ProtocolVersion::V1_21_10,
            ProtocolVersion::V1_21_11,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_2,
            ProtocolVersion::V26_3,
            ProtocolVersion::V26_4,
            ProtocolVersion::V26_4_1,
        ] {
            let packets = build_initial_config_packets(ver, "a05777MC");
            assert!(packets.len() >= 4, "version {ver} had too few config packets");

            // Decode every generated S->C packet
            let mut decoded = Vec::new();
            for (pid, payload) in &packets {
                decoded.push(ConfigClientbound::decode(*pid, payload, ver).unwrap());
            }
            assert!(matches!(
                decoded.first(),
                Some(ConfigClientbound::CustomPayload { channel, .. }) if channel == "minecraft:brand"
            ));
            assert!(matches!(
                decoded.last(),
                Some(ConfigClientbound::FinishConfiguration)
            ));
            assert!(
                decoded
                    .iter()
                    .any(|p| matches!(p, ConfigClientbound::UpdateTags { .. })),
                "expected UpdateTags for {ver}"
            );

            // Serverbound ClientInformation + AcknowledgeFinishConfiguration round-trip
            let info = ConfigServerbound::ClientInformation {
                locale: "en_US".to_string(),
                view_distance: 8,
                chat_mode: 0,
                chat_colors: true,
                displayed_skin_parts: 0x7F,
                main_hand: 1,
                enable_text_filtering: false,
                allow_server_listings: true,
                particle_status: (ver.protocol >= 768).then_some(0),
            };
            let (pid, raw) = info.encode(ver);
            assert_eq!(ConfigServerbound::decode(pid, &raw, ver).unwrap(), info);

            let ack = ConfigServerbound::AcknowledgeFinishConfiguration;
            let (apid, araw) = ack.encode(ver);
            assert_eq!(ConfigServerbound::decode(apid, &araw, ver).unwrap(), ack);
        }
    }

    #[test]
    fn clientbound_packet_id_shifts_and_guards() {
        let tags = build_update_tags_packet(ProtocolVersion::V1_20_2);
        assert_eq!(tags.packet_id(ProtocolVersion::V1_20_2), 0x08);
        assert_eq!(tags.packet_id(ProtocolVersion::V1_20_4), 0x09);
        assert_eq!(tags.packet_id(ProtocolVersion::V1_20_6), 0x0D);
        assert_eq!(tags.packet_id(ProtocolVersion::V26_2), 0x0D);
        assert_eq!(tags.packet_id(ProtocolVersion::V26_3), 0x0E);
        assert_eq!(tags.packet_id(ProtocolVersion::V26_4), 0x0E);
        assert_eq!(tags.packet_id(ProtocolVersion::V26_4_1), 0x0E);

        let kp = ConfigClientbound::ClientboundKnownPacks { packs: vec![] };
        assert_eq!(kp.packet_id(ProtocolVersion::V1_20_2), -1);
        assert_eq!(kp.packet_id(ProtocolVersion::V1_20_4), -1);
        assert_eq!(kp.packet_id(ProtocolVersion::V1_20_6), 0x0E);
        assert_eq!(kp.packet_id(ProtocolVersion::V26_2), 0x0E);
        assert_eq!(kp.packet_id(ProtocolVersion::V26_3), 0x0F);
        assert_eq!(kp.packet_id(ProtocolVersion::V26_4), 0x0F);
        assert_eq!(kp.packet_id(ProtocolVersion::V26_4_1), 0x0F);

        // `0x0E` must be rejected on `<= 765` (never misidentified as KnownPacks).
        assert!(ConfigClientbound::decode(0x0E, &[0x00], ProtocolVersion::V1_20_4).is_err());
        // `0x0D` must be rejected on `26.3` (`UpdateTags` shifted to `0x0E`).
        assert!(ConfigClientbound::decode(0x0D, &[0x00], ProtocolVersion::V26_3).is_err());
    }

    #[test]
    fn serverbound_config_variants_and_version_guards() {
        // ResourcePackResponse: 764 has NO UUID (only result), 765+ has 16-byte UUID!
        let rp_764 = ConfigServerbound::ResourcePackResponse {
            uuid: Uuid::nil(),
            result: 3,
        };
        let (id_764, raw_764) = rp_764.encode(ProtocolVersion::V1_20_2);
        assert_eq!(id_764, 0x05);
        assert_eq!(raw_764.len(), 1); // just VarInt(3)
        assert_eq!(
            ConfigServerbound::decode(id_764, &raw_764, ProtocolVersion::V1_20_2).unwrap(),
            rp_764
        );

        let sample_uuid = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        let rp_765 = ConfigServerbound::ResourcePackResponse {
            uuid: sample_uuid,
            result: 0,
        };
        let (id_765, raw_765) = rp_765.encode(ProtocolVersion::V1_20_4);
        assert_eq!(id_765, 0x05);
        assert_eq!(raw_765.len(), 17); // 16-byte UUID + VarInt(0)
        assert_eq!(
            ConfigServerbound::decode(id_765, &raw_765, ProtocolVersion::V1_20_4).unwrap(),
            rp_765
        );
        let (id_766, raw_766) = rp_765.encode(ProtocolVersion::V1_20_6);
        assert_eq!(id_766, 0x06);
        assert_eq!(
            ConfigServerbound::decode(id_766, &raw_766, ProtocolVersion::V1_20_6).unwrap(),
            rp_765
        );

        // CookieResponse (0x01 on >= 766)
        let cookie = ConfigServerbound::CookieResponse {
            key: "a05777mc:session".to_string(),
            payload: Some(vec![1, 2, 3, 4]),
        };
        let (cid, craw) = cookie.encode(ProtocolVersion::V1_20_6);
        assert_eq!(cid, 0x01);
        assert_eq!(
            ConfigServerbound::decode(cid, &craw, ProtocolVersion::V1_20_6).unwrap(),
            cookie
        );
        // On <= 765, 0x07 (KnownPacks) must be rejected.
        assert!(ConfigServerbound::decode(0x07, &[0x00], ProtocolVersion::V1_20_4).is_err());

        // CustomClickAction (0x08 on >= 771 only)
        let click = ConfigServerbound::CustomClickAction {
            id: "a05777mc:accept".to_string(),
            payload: vec![0x00],
        };
        assert_eq!(click.packet_id(ProtocolVersion::V1_21_5), -1);
        assert!(ConfigServerbound::decode(0x08, &[0x00], ProtocolVersion::V1_21_5).is_err());
        let (caid, caraw) = click.encode(ProtocolVersion::V1_21_6);
        assert_eq!(caid, 0x08);
        assert_eq!(
            ConfigServerbound::decode(caid, &caraw, ProtocolVersion::V1_21_6).unwrap(),
            click
        );

        // AcceptCodeOfConduct (0x09 on >= 773 only)
        let coc = ConfigServerbound::AcceptCodeOfConduct;
        assert_eq!(coc.packet_id(ProtocolVersion::V1_21_8), -1);
        assert!(ConfigServerbound::decode(0x09, &[], ProtocolVersion::V1_21_8).is_err());
        let (coc_id, coc_raw) = coc.encode(ProtocolVersion::V1_21_10);
        assert_eq!(coc_id, 0x09);
        assert!(coc_raw.is_empty());
        assert_eq!(
            ConfigServerbound::decode(coc_id, &coc_raw, ProtocolVersion::V1_21_10).unwrap(),
            coc
        );
    }

    #[test]
    fn two_stage_known_packs_and_registry_schemas() {
        // Multi-release protocol 775 advertises all 3 core pack versions.
        let pre_775 = build_pre_known_packs_config_packets(ProtocolVersion::V26_1, "a05777MC");
        assert_eq!(pre_775.len(), 2);
        let kp_pkt = ConfigClientbound::decode(pre_775[1].0, &pre_775[1].1, ProtocolVersion::V26_1)
            .unwrap();
        let ConfigClientbound::ClientboundKnownPacks { packs } = kp_pkt else {
            panic!("expected ClientboundKnownPacks");
        };
        assert_eq!(packs.len(), 3);
        assert!(client_accepted_minecraft_core_pack(&packs, ProtocolVersion::V26_1));
        assert!(!client_accepted_minecraft_core_pack(&[], ProtocolVersion::V26_1));

        // When client accepted core pack: all entries use `data: None`.
        let post_accepted = build_post_known_packs_config_packets(ProtocolVersion::V26_3, true);
        for (pid, payload) in &post_accepted {
            if let ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
                entries,
                ..
            }) = ConfigClientbound::decode(*pid, payload, ProtocolVersion::V26_3).unwrap()
            {
                assert!(entries.iter().all(|e| e.data.is_none()));
            }
        }

        // When client did NOT accept core pack: every entry has valid inline NBT!
        let post_inline = build_post_known_packs_config_packets(ProtocolVersion::V26_3, false);
        let mut reg_map = std::collections::HashMap::new();
        for (pid, payload) in &post_inline {
            if let ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
                registry_id,
                entries,
            }) = ConfigClientbound::decode(*pid, payload, ProtocolVersion::V26_3).unwrap()
            {
                assert!(
                    entries.iter().all(|e| e.data.is_some()),
                    "missing inline NBT in {registry_id}"
                );
                reg_map.insert(registry_id, entries);
            }
        }
        // Check 26.3 specific registries:
        assert_eq!(reg_map["minecraft:enchantment"].len(), 43);
        assert_eq!(reg_map["minecraft:decorated_pot_pattern"].len(), 23);
        assert_eq!(reg_map["minecraft:block_transformer"].len(), 3);
        // `block_transformer` entries MUST have root TAG_List (`0x09`)!
        assert_eq!(
            reg_map["minecraft:block_transformer"][0].data.as_ref().unwrap()[0],
            0x09
        );
        // `trim_material` in 26.3 uses `palette_id` (NOT `asset_name`).
        let trim_mat = parse_network_compound(
            reg_map["minecraft:trim_material"][0].data.as_ref().unwrap(),
        );
        assert!(trim_mat.iter().any(|(k, _)| k == "palette_id"));
        assert!(!trim_mat.iter().any(|(k, _)| k == "asset_name"));
        // `cow_sound_variant` in 26.1+ is FLAT (no adult_sounds/baby_sounds).
        let cow_snd = parse_network_compound(
            reg_map["minecraft:cow_sound_variant"][0].data.as_ref().unwrap(),
        );
        assert!(cow_snd.iter().any(|(k, _)| k == "ambient_sound"));
        assert!(!cow_snd.iter().any(|(k, _)| k == "adult_sounds"));
        // `dimension_type` in 26.1+ has `has_ender_dragon_fight`, `default_clock`, `attributes`, no `effects`.
        let ow = parse_network_compound(
            reg_map["minecraft:dimension_type"][0].data.as_ref().unwrap(),
        );
        assert!(ow.iter().any(|(k, _)| k == "has_ender_dragon_fight"));
        assert!(ow.iter().any(|(k, _)| k == "default_clock"));
        assert!(ow.iter().any(|(k, _)| k == "attributes"));
        assert!(!ow.iter().any(|(k, _)| k == "effects"));

        // `1.20.6` (`766`) MUST NOT emit `painting_variant` or `enchantment`!
        let post_766 = build_post_known_packs_config_packets(ProtocolVersion::V1_20_6, false);
        let regs_766: Vec<String> = post_766
            .iter()
            .filter_map(|(pid, payload)| {
                match ConfigClientbound::decode(*pid, payload, ProtocolVersion::V1_20_6).unwrap() {
                    ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
                        registry_id,
                        ..
                    }) => Some(registry_id),
                    _ => None,
                }
            })
            .collect();
        assert!(!regs_766.contains(&"minecraft:painting_variant".to_string()));
        assert!(!regs_766.contains(&"minecraft:enchantment".to_string()));
        assert!(regs_766.contains(&"minecraft:wolf_variant".to_string()));

        // `1.21.11` (`774`) has Environment Attributes + `timeline` + `zombie_nautilus_variant`
        // (WITHOUT `26.1` `world_clock` / `has_ender_dragon_fight` / `default_clock`).
        let post_774 = build_post_known_packs_config_packets(ProtocolVersion::V1_21_11, false);
        let mut map_774 = std::collections::HashMap::new();
        for (pid, payload) in &post_774 {
            if let ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
                registry_id,
                entries,
            }) = ConfigClientbound::decode(*pid, payload, ProtocolVersion::V1_21_11).unwrap()
            {
                map_774.insert(registry_id, entries);
            }
        }
        assert!(map_774.contains_key("minecraft:timeline"));
        assert!(map_774.contains_key("minecraft:zombie_nautilus_variant"));
        assert!(!map_774.contains_key("minecraft:world_clock"));
        assert_eq!(map_774["minecraft:enchantment"].len(), 43);
        let dim_774 = parse_network_compound(
            map_774["minecraft:dimension_type"][0].data.as_ref().unwrap(),
        );
        assert!(dim_774.iter().any(|(k, _)| k == "attributes"));
        assert!(dim_774.iter().any(|(k, _)| k == "timelines"));
        assert!(!dim_774.iter().any(|(k, _)| k == "has_ender_dragon_fight"));
        assert!(!dim_774.iter().any(|(k, _)| k == "default_clock"));
        assert!(!dim_774.iter().any(|(k, _)| k == "effects"));
        let tl_774 = parse_network_compound(map_774["minecraft:timeline"][0].data.as_ref().unwrap());
        assert!(!tl_774.iter().any(|(k, _)| k == "clock"));
        let biome_774 = parse_network_compound(
            map_774["minecraft:worldgen/biome"][0].data.as_ref().unwrap(),
        );
        assert!(biome_774.iter().any(|(k, _)| k == "attributes"));

        // `1.21.1` (`767`) emits `painting_variant` and 42 `enchantment` entries!
        let post_767 = build_post_known_packs_config_packets(ProtocolVersion::V1_21_1, false);
        let ench_767 = post_767
            .iter()
            .find_map(|(pid, payload)| {
                match ConfigClientbound::decode(*pid, payload, ProtocolVersion::V1_21_1).unwrap() {
                    ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
                        registry_id,
                        entries,
                    }) if registry_id == "minecraft:enchantment" => Some(entries),
                    _ => None,
                }
            })
            .unwrap();
        assert_eq!(ench_767.len(), 42);
    }

    #[test]
    fn legacy_registry_codec_schemas_1_16_through_1_20_4() {
        // 1.16.1 (736): flat `{ "dimension": [...] }` Named NBT!
        let nbt_736 = build_legacy_registry_codec_nbt_for_version(ProtocolVersion::V1_16_1);
        let root_736 = parse_named_compound(&nbt_736);
        assert_eq!(root_736.len(), 1);
        assert_eq!(root_736[0].0, "dimension");

        // 1.16.5 (754): NO `#` on infiniburn, NO min_y/height, NO chat_type/damage_type.
        let nbt_754 = build_legacy_registry_codec_nbt_for_version(ProtocolVersion::V1_16_4);
        let root_754 = parse_named_compound(&nbt_754);
        assert!(!root_754.iter().any(|(k, _)| k == "minecraft:chat_type"));
        assert!(!root_754.iter().any(|(k, _)| k == "minecraft:damage_type"));
        let dim_754 = parse_named_compound(&dimension_type_named_nbt_for_version(
            ProtocolVersion::V1_16_4,
            Dimension::Overworld,
        ));
        assert!(dim_754.iter().any(|(k, v)| k == "infiniburn"
            && *v == NbtValue::String("minecraft:infiniburn_overworld".to_string())));
        assert!(!dim_754.iter().any(|(k, _)| k == "min_y" || k == "height"));

        // 1.17.1 (756): min_y=0, height=256, STILL NO `#` on infiniburn.
        let dim_756 = parse_named_compound(&dimension_type_named_nbt_for_version(
            ProtocolVersion::V1_17_1,
            Dimension::Overworld,
        ));
        assert!(dim_756
            .iter()
            .any(|(k, v)| k == "min_y" && *v == NbtValue::Int(0)));
        assert!(dim_756
            .iter()
            .any(|(k, v)| k == "height" && *v == NbtValue::Int(256)));
        assert!(dim_756.iter().any(|(k, v)| k == "infiniburn"
            && *v == NbtValue::String("minecraft:infiniburn_overworld".to_string())));

        // 1.18.1 (757): Overworld min_y=-64, height=384, STILL NO `#`.
        let dim_757 = parse_named_compound(&dimension_type_named_nbt_for_version(
            ProtocolVersion::V1_18,
            Dimension::Overworld,
        ));
        assert!(dim_757
            .iter()
            .any(|(k, v)| k == "min_y" && *v == NbtValue::Int(-64)));
        assert!(dim_757
            .iter()
            .any(|(k, v)| k == "height" && *v == NbtValue::Int(384)));
        assert!(dim_757.iter().any(|(k, v)| k == "infiniburn"
            && *v == NbtValue::String("minecraft:infiniburn_overworld".to_string())));

        // 1.18.2 (758): adds `#` prefix on infiniburn.
        let dim_758 = parse_named_compound(&dimension_type_named_nbt_for_version(
            ProtocolVersion::V1_18_2,
            Dimension::Overworld,
        ));
        assert!(dim_758.iter().any(|(k, v)| k == "infiniburn"
            && *v == NbtValue::String("#minecraft:infiniburn_overworld".to_string())));

        // 1.19.0 (759): nested `decoration` chat_type with 3 entries (`chat`, `system`, `game_info`), NO damage_type.
        let nbt_759 = build_legacy_registry_codec_nbt_for_version(ProtocolVersion::V1_19);
        let root_759 = parse_named_compound(&nbt_759);
        assert!(!root_759.iter().any(|(k, _)| k == "minecraft:damage_type"));
        let (_, ct_759) = root_759
            .iter()
            .find(|(k, _)| k == "minecraft:chat_type")
            .unwrap();
        match ct_759 {
            NbtValue::Compound(fields) => {
                let (_, vals) = fields.iter().find(|(k, _)| k == "value").unwrap();
                match vals {
                    NbtValue::List(items) => assert_eq!(items.len(), 3),
                    _ => panic!("expected chat_type value list"),
                }
            }
            _ => panic!("expected chat_type compound"),
        }

        // 1.19.4 (762) Named NBT + 1.20.4 (765) Network NBT: ALL 44 damage types!
        for (ver, is_network) in [
            (ProtocolVersion::V1_19_4, false),
            (ProtocolVersion::V1_20_4, true),
        ] {
            let raw = build_legacy_registry_codec_nbt_for_version(ver);
            let root = if is_network {
                parse_network_compound(&raw)
            } else {
                parse_named_compound(&raw)
            };
            let (_, dt) = root
                .iter()
                .find(|(k, _)| k == "minecraft:damage_type")
                .unwrap();
            match dt {
                NbtValue::Compound(fields) => {
                    let (_, vals) = fields.iter().find(|(k, _)| k == "value").unwrap();
                    match vals {
                        NbtValue::List(items) => assert_eq!(items.len(), 44),
                        _ => panic!("expected damage_type list"),
                    }
                }
                _ => panic!("expected damage_type compound"),
            }
        }
    }

    #[test]
    fn deeply_nested_tag_list_is_rejected_without_stack_overflow() {
        let depth = 200;
        let mut payload = Vec::new();
        for _ in 0..depth {
            payload.push(9u8); // TAG_List
            payload.extend_from_slice(&1i32.to_be_bytes());
        }
        payload.push(1u8); // TAG_Byte
        payload.extend_from_slice(&0i32.to_be_bytes());
        let mut reader = PacketReader::new(&payload);
        let mut budget = crate::multiversion::nbt_text::NbtBudget::default();
        assert!(matches!(
            skip_payload_inner(&mut reader, 9, 0, &mut budget),
            Err(ProtocolError::InvalidNbt(_))
        ));
    }

    #[test]
    fn tag_list_end_elem_type_validation() {
        // Empty list with TAG_End element type (0) is valid in NBT.
        let mut valid_empty = Vec::new();
        valid_empty.push(0x00);
        valid_empty.extend_from_slice(&0i32.to_be_bytes());
        let mut reader = PacketReader::new(&valid_empty);
        let mut budget = crate::multiversion::nbt_text::NbtBudget::default();
        assert!(skip_payload_inner(&mut reader, 9, 0, &mut budget).is_ok());

        // Non-empty list with TAG_End element type (0) must fail with InvalidNbt.
        let mut invalid_nonempty = Vec::new();
        invalid_nonempty.push(0x00);
        invalid_nonempty.extend_from_slice(&1i32.to_be_bytes());
        let mut reader = PacketReader::new(&invalid_nonempty);
        let mut budget = crate::multiversion::nbt_text::NbtBudget::default();
        assert!(matches!(
            skip_payload_inner(&mut reader, 9, 0, &mut budget),
            Err(ProtocolError::InvalidNbt(_))
        ));

        // Non-empty list with unknown element type (> 12) must fail with InvalidNbt.
        let mut invalid_range = Vec::new();
        invalid_range.push(25);
        invalid_range.extend_from_slice(&1i32.to_be_bytes());
        let mut reader = PacketReader::new(&invalid_range);
        let mut budget = crate::multiversion::nbt_text::NbtBudget::default();
        assert!(matches!(
            skip_payload_inner(&mut reader, 9, 0, &mut budget),
            Err(ProtocolError::InvalidNbt(_))
        ));
    }

    #[test]
    fn damage_types_biomes_wolf_variant_and_complete_config_update_tags() {
        // 1. Damage type version gating: 766 has 45 (NO wind_charge), 767 has 47 (WITH wind_charge),
        //    774..=775 has 50, 776+ has 51 (WITH sulfur_cube_hot).
        let dt_766 = damage_types_for_protocol(766);
        assert_eq!(dt_766.len(), 45);
        assert!(!dt_766.contains(&"wind_charge"));
        assert!(dt_766.contains(&"spit"));

        let dt_767 = damage_types_for_protocol(767);
        assert_eq!(dt_767.len(), 47);
        assert!(dt_767.contains(&"wind_charge"));
        assert!(dt_767.contains(&"campfire"));

        let dt_775 = damage_types_for_protocol(775);
        assert_eq!(dt_775.len(), 50);
        assert!(!dt_775.contains(&"sulfur_cube_hot"));

        let dt_776 = damage_types_for_protocol(776);
        assert_eq!(dt_776.len(), 51);
        assert!(dt_776.contains(&"sulfur_cube_hot"));

        // 2. 766..=769 biome order (plains=0, taiga=1) and ALWAYS inline wolf_variant/pale even when core pack accepted!
        for ver in [
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_1,
            ProtocolVersion::V1_21_3,
            ProtocolVersion::V1_21_4,
        ] {
            let pkts = build_post_known_packs_config_packets(ver, true);
            let mut map = std::collections::HashMap::new();
            for (pid, payload) in &pkts {
                if let ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
                    registry_id,
                    entries,
                }) = ConfigClientbound::decode(*pid, payload, ver).unwrap()
                {
                    map.insert(registry_id, entries);
                }
            }
            let biomes = &map["minecraft:worldgen/biome"];
            assert_eq!(biomes[0].id, "minecraft:plains");
            assert_eq!(biomes[1].id, "minecraft:taiga");
            let wolf = &map["minecraft:wolf_variant"];
            assert_eq!(wolf[0].id, "minecraft:pale");
            assert!(
                wolf[0].data.is_some(),
                "wolf_variant/pale must always be inline on {ver} even with core pack accepted"
            );
            let wolf_nbt = parse_network_compound(wolf[0].data.as_ref().unwrap());
            assert!(wolf_nbt.iter().any(|(k, v)| k == "biomes" && *v == NbtValue::List(vec![])));
        }

        // Verify inline taiga NBT has temperature=0.25, downfall=0.8 on both <774 and >=774.
        for ver in [ProtocolVersion::V1_20_6, ProtocolVersion::V26_3] {
            let pkts = build_post_known_packs_config_packets(ver, false);
            let biomes = pkts
                .iter()
                .find_map(|(pid, payload)| {
                    match ConfigClientbound::decode(*pid, payload, ver).unwrap() {
                        ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
                            registry_id,
                            entries,
                        }) if registry_id == "minecraft:worldgen/biome" => Some(entries),
                        _ => None,
                    }
                })
                .unwrap();
            assert_eq!(biomes[0].id, "minecraft:plains");
            assert_eq!(biomes[1].id, "minecraft:taiga");
            let taiga = parse_network_compound(biomes[1].data.as_ref().unwrap());
            assert!(taiga
                .iter()
                .any(|(k, v)| k == "temperature" && *v == NbtValue::Float(0.25)));
            assert!(taiga
                .iter()
                .any(|(k, v)| k == "downfall" && *v == NbtValue::Float(0.8)));
        }

        // 3. Complete Configuration UpdateTags checks across 1.20.2..=26.3.
        for ver in [
            ProtocolVersion::V1_20_2,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_1,
            ProtocolVersion::V1_21_10,
            ProtocolVersion::V1_21_11,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_2,
            ProtocolVersion::V26_3,
        ] {
            let ConfigClientbound::UpdateTags { registries } = build_update_tags_packet(ver) else {
                panic!("expected UpdateTags");
            };
            let reg_map: std::collections::HashMap<&str, &Vec<TagEntries>> = registries
                .iter()
                .map(|(k, v)| (k.as_str(), v))
                .collect();

            // Block tags: blocks_wind_charge_explosions (>= 767), lightning_rods (>= 773)
            let block_tags = reg_map["minecraft:block"];
            assert_eq!(
                block_tags.iter().any(|(t, _)| t == "minecraft:blocks_wind_charge_explosions"),
                ver.protocol >= 767,
                "blocks_wind_charge_explosions for {ver}"
            );
            assert_eq!(
                block_tags.iter().any(|(t, _)| t == "minecraft:lightning_rods"),
                ver.protocol >= 773,
                "lightning_rods for {ver}"
            );

            // Entity type tags: all 4 enchantment tags present with valid arrow ID
            let entity_tags = reg_map["minecraft:entity_type"];
            for req in [
                "minecraft:arrows",
                "minecraft:sensitive_to_bane_of_arthropods",
                "minecraft:sensitive_to_impaling",
                "minecraft:sensitive_to_smite",
            ] {
                let (_, ids) = entity_tags.iter().find(|(t, _)| t == req).unwrap();
                assert!(!ids.is_empty(), "empty entity tag {req} for {ver}");
            }

            // Item enchantable/* tags
            if ver.protocol >= 766 {
                let item_tags = reg_map["minecraft:item"];
                assert!(item_tags.iter().any(|(t, _)| t == "minecraft:enchantable/armor"));
                assert!(item_tags.iter().any(|(t, _)| t == "minecraft:enchantable/weapon"));
                if ver.protocol <= 773 {
                    assert!(item_tags.iter().any(|(t, _)| t == "minecraft:enchantable/sword"));
                    assert!(!item_tags.iter().any(|(t, _)| t == "minecraft:enchantable/lunge"));
                } else {
                    assert!(!item_tags.iter().any(|(t, _)| t == "minecraft:enchantable/sword"));
                    assert!(item_tags.iter().any(|(t, _)| t == "minecraft:enchantable/lunge"));
                    assert!(item_tags.iter().any(|(t, _)| t == "minecraft:enchantable/melee_weapon"));
                    assert!(item_tags.iter().any(|(t, _)| t == "minecraft:enchantable/sweeping"));
                }
            }

            // Enchantment exclusive_set/* tags with strictly valid indices
            if ver.protocol >= 767 {
                let ench_tags = reg_map["minecraft:enchantment"];
                let ench_count = synced_enchantment_names(ver.protocol).len() as i32;
                for req in [
                    "minecraft:exclusive_set/armor",
                    "minecraft:exclusive_set/boots",
                    "minecraft:exclusive_set/bow",
                    "minecraft:exclusive_set/crossbow",
                    "minecraft:exclusive_set/damage",
                    "minecraft:exclusive_set/mining",
                    "minecraft:exclusive_set/riptide",
                ] {
                    let (_, ids) = ench_tags.iter().find(|(t, _)| t == req).unwrap();
                    assert!(!ids.is_empty(), "empty exclusive_set {req} for {ver}");
                    assert!(ids.iter().all(|&id| id >= 0 && id < ench_count));
                }
            }

            // Damage type tags: all 34 tags, every index strictly < damage_types_for_protocol(proto).len()
            if ver.protocol >= 766 {
                let dt_tags = reg_map["minecraft:damage_type"];
                assert_eq!(dt_tags.len(), 34, "expected 34 damage_type tags for {ver}");
                let dt_count = damage_types_for_protocol(ver.protocol).len() as i32;
                for (name, ids) in dt_tags {
                    for &id in ids {
                        assert!(
                            id >= 0 && id < dt_count,
                            "out-of-bounds damage_type index {id} (len={dt_count}) in {name} for {ver}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn play_update_tags_wire_formats_1_13_through_1_20_1() {
        fn read_tag_list(r: &mut PacketReader<'_>) -> Vec<(String, Vec<i32>)> {
            let count = r.read_varint().unwrap() as usize;
            let mut out = Vec::with_capacity(count);
            for _ in 0..count {
                let name = r.read_string().unwrap();
                let n = r.read_varint().unwrap() as usize;
                let mut ids = Vec::with_capacity(n);
                for _ in 0..n {
                    ids.push(r.read_varint().unwrap());
                }
                out.push((name, ids));
            }
            out
        }

        // Out-of-range versions return empty payload.
        assert!(encode_play_update_tags(ProtocolVersion::V1_12_2).is_empty());
        assert!(encode_play_update_tags(ProtocolVersion::V1_20_2).is_empty());

        // 1.13.2 (404): 3 unnamed lists (blocks with "carpets", items, fluids with water/lava IDs)
        let raw_13 = encode_play_update_tags(ProtocolVersion::V1_13_2);
        let mut r13 = PacketReader::new(&raw_13);
        let blocks_13 = read_tag_list(&mut r13);
        let items_13 = read_tag_list(&mut r13);
        let fluids_13 = read_tag_list(&mut r13);
        assert!(r13.is_empty());
        assert!(blocks_13.iter().any(|(t, _)| t == "minecraft:carpets"));
        assert!(!blocks_13.iter().any(|(t, _)| t == "minecraft:wool_carpets"));
        assert_eq!(items_13.len(), 69);
        assert!(items_13.iter().any(|(t, _)| t == "minecraft:carpets"));
        assert_eq!(fluids_13.len(), 2);
        assert!(fluids_13.iter().any(|(t, ids)| t == "minecraft:water" && ids == &[2, 1]));
        assert!(fluids_13.iter().any(|(t, ids)| t == "minecraft:lava" && ids == &[4, 3]));

        // 1.14.4 (498) & 1.16.5 (754): 4 unnamed lists (blocks, items, fluids, entity_types)
        for ver in [ProtocolVersion::V1_14_4, ProtocolVersion::V1_16_4] {
            let raw = encode_play_update_tags(ver);
            let mut r = PacketReader::new(&raw);
            let blocks = read_tag_list(&mut r);
            let items = read_tag_list(&mut r);
            let fluids = read_tag_list(&mut r);
            let entities = read_tag_list(&mut r);
            assert!(r.is_empty(), "trailing bytes for {ver}");
            assert!(blocks.iter().any(|(t, _)| t == "minecraft:carpets"));
            assert_eq!(items.len(), 69);
            assert!(items.iter().any(|(t, _)| t == "minecraft:carpets"));
            assert!(fluids.iter().any(|(t, ids)| t == "minecraft:water" && ids == &[2, 1]));
            assert_eq!(entities.len(), 10);
            assert!(entities.iter().any(|(t, ids)| t == "minecraft:arrows" && !ids.is_empty()));
        }

        // 1.17.1 (756) & 1.18.2 (758): registry-keyed format with "minecraft:carpets"
        for ver in [ProtocolVersion::V1_17_1, ProtocolVersion::V1_18_2] {
            let raw = encode_play_update_tags(ver);
            let mut r = PacketReader::new(&raw);
            let ConfigClientbound::UpdateTags { registries } = decode_update_tags(&mut r).unwrap()
            else {
                panic!("expected UpdateTags");
            };
            assert!(r.is_empty());
            assert_eq!(registries.len(), 5);
            let blocks = &registries.iter().find(|(k, _)| k == "minecraft:block").unwrap().1;
            assert!(blocks.iter().any(|(t, _)| t == "minecraft:carpets"));
            assert!(!blocks.iter().any(|(t, _)| t == "minecraft:wool_carpets"));
            let items = &registries.iter().find(|(k, _)| k == "minecraft:item").unwrap().1;
            assert!(items.iter().any(|(t, _)| t == "minecraft:carpets"));
            assert!(!items.iter().any(|(t, _)| t == "minecraft:wool_carpets"));
        }

        // 1.19 (759) & 1.20.1 (763): registry-keyed format with "minecraft:wool_carpets"
        for ver in [ProtocolVersion::V1_19, ProtocolVersion::V1_20] {
            let raw = encode_play_update_tags(ver);
            let mut r = PacketReader::new(&raw);
            let ConfigClientbound::UpdateTags { registries } = decode_update_tags(&mut r).unwrap()
            else {
                panic!("expected UpdateTags");
            };
            assert!(r.is_empty());
            assert_eq!(registries.len(), 5);
            let blocks = &registries.iter().find(|(k, _)| k == "minecraft:block").unwrap().1;
            assert!(blocks.iter().any(|(t, _)| t == "minecraft:wool_carpets"));
            assert!(!blocks.iter().any(|(t, _)| t == "minecraft:carpets"));
            let items = &registries.iter().find(|(k, _)| k == "minecraft:item").unwrap().1;
            assert!(items.iter().any(|(t, _)| t == "minecraft:wool_carpets"));
            assert!(!items.iter().any(|(t, _)| t == "minecraft:carpets"));
        }
    }

    #[test]
    fn update_tags_complete_and_deduplicated_across_1_16_5_through_26_3() {
        use std::collections::{HashMap, HashSet};

        fn read_tag_list(r: &mut PacketReader<'_>) -> Vec<(String, Vec<i32>)> {
            let count = r.read_varint().unwrap() as usize;
            let mut out = Vec::with_capacity(count);
            for _ in 0..count {
                let name = r.read_string().unwrap();
                let n = r.read_varint().unwrap() as usize;
                let mut ids = Vec::with_capacity(n);
                for _ in 0..n {
                    ids.push(r.read_varint().unwrap());
                }
                out.push((name, ids));
            }
            out
        }

        fn assert_unique_tag_names(label: &str, tags: &[(String, Vec<i32>)]) {
            let mut seen = HashSet::with_capacity(tags.len());
            for (name, _) in tags {
                assert!(seen.insert(name.as_str()), "duplicate tag {name} in {label}");
            }
        }

        const REQUIRED_1_16_5_AND_1_17_1_BLOCKS: &[&str] = &[
            "acacia_logs",
            "bamboo_plantable_on",
            "base_stone_nether",
            "base_stone_overworld",
            "beacon_base_blocks",
            "bee_growables",
            "beehives",
            "birch_logs",
            "campfires",
            "candle_cakes",
            "candles",
            "cave_vines",
            "coal_ores",
            "copper_ores",
            "coral_blocks",
            "coral_plants",
            "corals",
            "crimson_stems",
            "crops",
            "crystal_sound_blocks",
            "dark_oak_logs",
            "deepslate_ore_replaceables",
            "diamond_ores",
            "dragon_immune",
            "dripstone_replaceable_blocks",
            "emerald_ores",
            "enderman_holdable",
            "features_cannot_replace",
            "flower_pots",
            "flowers",
            "geode_invalid_blocks",
            "gold_ores",
            "guarded_by_piglins",
            "hoglin_repellents",
            "inside_step_sound_blocks",
            "iron_ores",
            "jungle_logs",
            "lapis_ores",
            "lava_pool_stone_replaceables",
            "logs_that_burn",
            "lush_ground_replaceable",
            "mineable/axe",
            "mineable/hoe",
            "mineable/pickaxe",
            "mineable/shovel",
            "moss_replaceable",
            "mushroom_grow_block",
            "needs_diamond_tool",
            "needs_iron_tool",
            "needs_stone_tool",
            "non_flammable_wood",
            "nylium",
            "oak_logs",
            "occludes_vibration_signals",
            "piglin_repellents",
            "prevent_mob_spawning_inside",
            "redstone_ores",
            "shulker_boxes",
            "small_dripleaf_placeable",
            "small_flowers",
            "soul_fire_base_blocks",
            "spruce_logs",
            "stone_bricks",
            "stone_ore_replaceables",
            "strider_warm_blocks",
            "tall_flowers",
            "underwater_bonemeals",
            "unstable_bottom_center",
            "valid_spawn",
            "wall_corals",
            "wall_post_override",
            "warped_stems",
            "wart_blocks",
            "wither_immune",
            "wither_summon_base_blocks",
        ];

        const REQUIRED_1_19_2_BLOCKS: &[&str] = &[
            "ancient_city_replaceable",
            "mangrove_logs_can_grow_through",
            "mangrove_roots_can_grow_through",
            "nether_carver_replaceables",
            "overworld_carver_replaceables",
        ];

        // 1. 1.16.5 (754): 4 unnamed lists, zero missing static tags, zero duplicates, real core IDs.
        {
            let raw = encode_play_update_tags(ProtocolVersion::V1_16_4);
            let mut r = PacketReader::new(&raw);
            let blocks = read_tag_list(&mut r);
            let items = read_tag_list(&mut r);
            let fluids = read_tag_list(&mut r);
            let entities = read_tag_list(&mut r);
            assert!(r.is_empty());

            assert_unique_tag_names("1.16.5 block", &blocks);
            assert_unique_tag_names("1.16.5 item", &items);
            assert_unique_tag_names("1.16.5 fluid", &fluids);
            assert_unique_tag_names("1.16.5 entity_type", &entities);

            let block_map: HashMap<&str, &[i32]> =
                blocks.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
            let item_map: HashMap<&str, &[i32]> =
                items.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
            let entity_map: HashMap<&str, &[i32]> =
                entities.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();

            for &req in REQUIRED_1_16_5_AND_1_17_1_BLOCKS {
                let key = format!("minecraft:{req}");
                assert!(block_map.contains_key(key.as_str()), "1.16.5 missing block tag {key}");
            }
            for &req in PLAY_STATIC_ITEM_TAG_NAMES {
                let key = format!("minecraft:{req}");
                assert!(item_map.contains_key(key.as_str()), "1.16.5 missing item tag {key}");
            }
            for &req in PLAY_STATIC_ENTITY_TAG_NAMES {
                let key = format!("minecraft:{req}");
                assert!(
                    entity_map.contains_key(key.as_str()),
                    "1.16.5 missing entity_type tag {key}"
                );
            }
            assert!(!block_map["minecraft:climbable"].is_empty());
            assert_eq!(block_map["minecraft:wool"].len(), 16);
            assert_eq!(block_map["minecraft:beds"].len(), 16);
            assert!(!item_map["minecraft:arrows"].is_empty());
            assert!(!entity_map["minecraft:arrows"].is_empty());
        }

        // 2. 1.17.1 (756) & 1.19.2 (760): 5 keyed registries, all static + real mining block IDs!
        for (ver, expected_end_stone, expected_obsidian, expected_oak_planks) in [
            (ProtocolVersion::V1_17_1, 276i32, 146i32, 13i32),
            (ProtocolVersion::V1_19_2, 292i32, 155i32, 13i32),
        ] {
            let raw = encode_play_update_tags(ver);
            let mut r = PacketReader::new(&raw);
            let ConfigClientbound::UpdateTags { registries } = decode_update_tags(&mut r).unwrap()
            else {
                panic!("expected UpdateTags for {ver}");
            };
            assert!(r.is_empty());
            assert_eq!(registries.len(), 5);

            let mut reg_map: HashMap<&str, HashMap<&str, &[i32]>> = HashMap::new();
            for (reg_id, tags) in &registries {
                assert_unique_tag_names(&format!("{ver} {reg_id}"), tags);
                reg_map.insert(
                    reg_id.as_str(),
                    tags.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect(),
                );
            }

            let block_map = &reg_map["minecraft:block"];
            for &req in REQUIRED_1_16_5_AND_1_17_1_BLOCKS {
                let key = format!("minecraft:{req}");
                assert!(block_map.contains_key(key.as_str()), "{ver} missing block tag {key}");
            }
            for &req in REQUIRED_1_19_2_BLOCKS {
                let key = format!("minecraft:{req}");
                assert!(block_map.contains_key(key.as_str()), "{ver} missing block tag {key}");
            }
            // Verify real mining block IDs in Play UpdateTags (>= 755)
            assert!(block_map["minecraft:mineable/pickaxe"].contains(&expected_end_stone));
            assert!(block_map["minecraft:mineable/pickaxe"].contains(&expected_obsidian));
            assert!(block_map["minecraft:mineable/axe"].contains(&expected_oak_planks));
            assert!(!block_map["minecraft:mineable/shovel"].is_empty());
            assert!(!block_map["minecraft:mineable/hoe"].is_empty());
            assert!(block_map["minecraft:needs_diamond_tool"].contains(&expected_obsidian));
            assert!(!block_map["minecraft:needs_iron_tool"].is_empty());
            assert!(!block_map["minecraft:needs_stone_tool"].is_empty());
            assert!(!block_map["minecraft:sword_efficient"].is_empty());

            let item_map = &reg_map["minecraft:item"];
            for &req in PLAY_STATIC_ITEM_TAG_NAMES {
                let wire = if ver.protocol >= 759 && req == "carpets" {
                    "wool_carpets"
                } else {
                    req
                };
                let key = format!("minecraft:{wire}");
                assert!(item_map.contains_key(key.as_str()), "{ver} missing item tag {key}");
            }
            let entity_map = &reg_map["minecraft:entity_type"];
            for &req in PLAY_STATIC_ENTITY_TAG_NAMES {
                let key = format!("minecraft:{req}");
                assert!(
                    entity_map.contains_key(key.as_str()),
                    "{ver} missing entity_type tag {key}"
                );
            }
            let ge_map = &reg_map["minecraft:game_event"];
            assert!(ge_map.contains_key("minecraft:vibrations"));
            assert!(ge_map.contains_key("minecraft:ignore_vibrations_sneaking"));
        }

        // 3. 1.20.6 (766), 1.21.1 (767), 1.21.4 (769), 26.3 (777): Config UpdateTags mining & tool tags!
        for (ver, expected_end_stone, expected_obsidian, expected_oak_planks) in [
            (ProtocolVersion::V1_20_6, 337i32, 170i32, 13i32),
            (ProtocolVersion::V1_21_1, 337i32, 170i32, 13i32),
            (ProtocolVersion::V1_21_4, 358i32, 177i32, 13i32),
            (ProtocolVersion::V26_3, 443i32, 237i32, 13i32),
        ] {
            let ConfigClientbound::UpdateTags { registries } = build_update_tags_packet(ver) else {
                panic!("expected UpdateTags for {ver}");
            };
            let mut reg_map: HashMap<&str, HashMap<&str, &[i32]>> = HashMap::new();
            for (reg_id, tags) in &registries {
                assert_unique_tag_names(&format!("{ver} {reg_id}"), tags);
                reg_map.insert(
                    reg_id.as_str(),
                    tags.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect(),
                );
            }

            let block_map = &reg_map["minecraft:block"];
            for req in [
                "minecraft:mineable/pickaxe",
                "minecraft:mineable/axe",
                "minecraft:mineable/shovel",
                "minecraft:mineable/hoe",
                "minecraft:needs_stone_tool",
                "minecraft:needs_iron_tool",
                "minecraft:needs_diamond_tool",
                "minecraft:sword_efficient",
                "minecraft:incorrect_for_wooden_tool",
                "minecraft:incorrect_for_gold_tool",
                "minecraft:incorrect_for_stone_tool",
                "minecraft:incorrect_for_iron_tool",
                "minecraft:incorrect_for_diamond_tool",
                "minecraft:incorrect_for_netherite_tool",
            ] {
                assert!(block_map.contains_key(req), "{ver} missing config block tag {req}");
            }
            assert!(block_map["minecraft:mineable/pickaxe"].contains(&expected_end_stone));
            assert!(block_map["minecraft:mineable/pickaxe"].contains(&expected_obsidian));
            assert!(block_map["minecraft:mineable/axe"].contains(&expected_oak_planks));
            assert!(block_map["minecraft:needs_diamond_tool"].contains(&expected_obsidian));
            assert_eq!(
                block_map["minecraft:incorrect_for_iron_tool"],
                block_map["minecraft:needs_diamond_tool"]
            );
            assert_eq!(
                block_map["minecraft:incorrect_for_wooden_tool"],
                block_map["minecraft:incorrect_for_gold_tool"]
            );
            assert!(block_map["minecraft:incorrect_for_stone_tool"].contains(&expected_obsidian));
            assert!(block_map["minecraft:incorrect_for_diamond_tool"].is_empty());
            assert!(block_map["minecraft:incorrect_for_netherite_tool"].is_empty());
            assert!(!block_map["minecraft:sword_efficient"].is_empty());

            // Ensure `minecraft:arrows` is populated in `minecraft:item` on 1.20.5+.
            assert!(!reg_map["minecraft:item"]["minecraft:arrows"].is_empty());
        }
    }

    #[test]
    fn config_decoders_enforce_bounds_banner_registry_trim_769_and_legacy_chat_types() {
        let ver = ProtocolVersion::V1_21_5;

        // 1. ServerboundKnownPacks count > 64 rejected; == 64 accepted
        let mut w_over = PacketWriter::new();
        w_over.write_varint(65);
        assert!(matches!(
            ConfigServerbound::decode(0x07, w_over.as_slice(), ver),
            Err(ProtocolError::InvalidFrame(_))
        ));

        let ok_packs = ConfigServerbound::ServerboundKnownPacks {
            packs: (0..64)
                .map(|i| KnownPack {
                    namespace: "minecraft".to_string(),
                    id: format!("p{i}"),
                    version: "1.21.5".to_string(),
                })
                .collect(),
        };
        let (pid, raw_ok) = ok_packs.encode(ver);
        assert_eq!(
            ConfigServerbound::decode(pid, &raw_ok, ver).unwrap(),
            ok_packs
        );

        // 2. CookieResponse payload > 5120 rejected; == 5120 accepted
        let big_cookie = ConfigServerbound::CookieResponse {
            key: "a05777mc:session".to_string(),
            payload: Some(vec![0xAA; MAX_COOKIE_PAYLOAD_BYTES + 1]),
        };
        let (cpid, raw_big_cookie) = big_cookie.encode(ver);
        assert!(matches!(
            ConfigServerbound::decode(cpid, &raw_big_cookie, ver),
            Err(ProtocolError::PacketTooLarge {
                size: 5121,
                max: MAX_COOKIE_PAYLOAD_BYTES
            })
        ));

        let ok_cookie = ConfigServerbound::CookieResponse {
            key: "a05777mc:session".to_string(),
            payload: Some(vec![0xBB; MAX_COOKIE_PAYLOAD_BYTES]),
        };
        let (cpid2, raw_ok_cookie) = ok_cookie.encode(ver);
        assert_eq!(
            ConfigServerbound::decode(cpid2, &raw_ok_cookie, ver).unwrap(),
            ok_cookie
        );

        // 3. ConfigClientbound RegistryData & UpdateTags excessive counts rejected
        let mut w_reg = PacketWriter::new();
        w_reg.write_string("minecraft:banner_pattern");
        w_reg.write_varint((MAX_REGISTRY_ENTRIES + 1) as i32);
        assert!(matches!(
            ConfigClientbound::decode(0x07, w_reg.as_slice(), ver),
            Err(ProtocolError::InvalidFrame(_))
        ));

        let mut w_tags = PacketWriter::new();
        w_tags.write_varint((MAX_TAG_REGISTRIES + 1) as i32);
        assert!(matches!(
            ConfigClientbound::decode(0x0D, w_tags.as_slice(), ver),
            Err(ProtocolError::InvalidFrame(_))
        ));

        // 4. `minecraft:banner_pattern` registry count (39 on 766, 41 on >= 767) & 100% consistency
        //    with `chunk_translator::banner_pattern_code_to_modern`!
        let all_legacy_codes = [
            "b", "bl", "br", "tl", "tr", "bs", "ts", "ls", "rs", "cs", "ms", "drs", "dls", "ss",
            "cr", "sc", "ld", "rud", "lud", "rd", "vh", "vhr", "hh", "hhb", "bt", "tt", "bts",
            "tts", "mc", "mr", "bo", "cbo", "bri", "gra", "gru", "cre", "sku", "flo", "moj",
        ];
        for (v, expected_len) in [
            (ProtocolVersion::V1_20_6, 39usize),
            (ProtocolVersion::V1_21_1, 41usize),
            (ProtocolVersion::V1_21_5, 41usize),
        ] {
            for core_accepted in [true, false] {
                let pkts = build_post_known_packs_config_packets(v, core_accepted);
                let banner_entries = pkts
                    .iter()
                    .find_map(|(pid, payload)| {
                        match ConfigClientbound::decode(*pid, payload, v).ok()? {
                            ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
                                registry_id,
                                entries,
                            }) if registry_id == "minecraft:banner_pattern" => Some(entries),
                            _ => None,
                        }
                    })
                    .expect("missing minecraft:banner_pattern registry");
                assert_eq!(banner_entries.len(), expected_len, "count mismatch on {v}");
                assert_eq!(banner_entries[0].id, "minecraft:base");
                for code in all_legacy_codes {
                    let modern =
                        crate::multiversion::chunk_translator::banner_pattern_code_to_modern(code);
                    assert!(
                        banner_entries.iter().any(|e| e.id == modern),
                        "{v} banner_pattern registry missing {modern} (code {code})"
                    );
                }
                if !core_accepted {
                    for entry in &banner_entries {
                        let fields = parse_network_compound(entry.data.as_deref().unwrap());
                        assert!(fields.iter().any(|(k, _)| k == "asset_id"));
                        assert!(fields.iter().any(|(k, _)| k == "translation_key"));
                    }
                }
            }
        }

        // 5. `trim_material_nbt` includes `item_model_index` on 768, omits it on 769 (1.21.4)!
        let tm_768 = parse_network_compound(&trim_material_nbt(
            ProtocolVersion::V1_21_3,
            TRIM_MATERIALS_BASE[0],
        ));
        assert!(tm_768.iter().any(|(k, _)| k == "item_model_index"));
        assert!(tm_768.iter().any(|(k, _)| k == "ingredient"));

        let tm_769 = parse_network_compound(&trim_material_nbt(
            ProtocolVersion::V1_21_4,
            TRIM_MATERIALS_BASE[0],
        ));
        assert!(!tm_769.iter().any(|(k, _)| k == "item_model_index"));
        assert!(tm_769.iter().any(|(k, _)| k == "ingredient"));

        // 6. `build_legacy_registry_codec_nbt_for_height` emits ALL 7 chat_type entries!
        let codec_256 = build_legacy_registry_codec_nbt_for_height(true, 256, 0);
        let root = parse_network_compound(&codec_256);
        let (_, NbtValue::Compound(chat_reg)) = root
            .iter()
            .find(|(k, _)| k == "minecraft:chat_type")
            .unwrap()
        else {
            panic!("expected chat_type compound");
        };
        let (_, NbtValue::List(chat_vals)) = chat_reg.iter().find(|(k, _)| k == "value").unwrap()
        else {
            panic!("expected chat_type value list");
        };
        assert_eq!(chat_vals.len(), STANDARD_CHAT_TYPES.len());
        assert_eq!(chat_vals.len(), 7);
    }

    #[test]
    fn config_phase_memoization_reuses_arc_and_matches_preframed_wire() {
        use crate::frame::PacketCodec;
        use bytes::BytesMut;

        for ver in [
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_3,
            ProtocolVersion::V26_4,
            ProtocolVersion::V26_4_1,
        ] {
            let a = build_post_known_packs_config_packets_cached(ver, true);
            let b = build_post_known_packs_config_packets_cached(ver, true);
            assert!(Arc::ptr_eq(&a, &b), "expected cached Arc reuse for {ver}");

            let pre_a = build_post_known_packs_config_preframed(ver, true, 256);
            let pre_b = build_post_known_packs_config_preframed(ver, true, 256);
            assert!(Arc::ptr_eq(&pre_a, &pre_b));
            assert_eq!(pre_a.len(), a.len());

            // Verify every preframed packet decodes cleanly back to the exact cached (id, payload)
            let mut dec = PacketCodec::new();
            dec.set_compression(256);
            for (frame, (expected_id, expected_payload)) in pre_a.iter().zip(a.iter()) {
                let mut buf = BytesMut::from(frame.as_ref());
                let (got_id, got_payload) = dec.try_decode_frame(&mut buf).unwrap().unwrap();
                assert_eq!(got_id, *expected_id);
                assert_eq!(got_payload.as_slice(), expected_payload.as_ref());
                assert!(buf.is_empty());
            }

            let tags_a = build_update_tags_packet_cached(ver);
            let tags_b = build_update_tags_packet_cached(ver);
            assert!(Arc::ptr_eq(&tags_a, &tags_b));
        }

        // Legacy Play UpdateTags + legacy registry codec + dimension NBT caches
        let play_tags = encode_play_update_tags_cached(ProtocolVersion::V1_19_4);
        assert_eq!(
            play_tags.as_ref(),
            encode_play_update_tags(ProtocolVersion::V1_19_4).as_slice()
        );
        let reg_codec = build_legacy_registry_codec_nbt_for_version_cached(ProtocolVersion::V1_20);
        assert_eq!(
            reg_codec.as_ref(),
            build_legacy_registry_codec_nbt_for_version(ProtocolVersion::V1_20).as_slice()
        );
        let dim_nbt = dimension_type_named_nbt_for_version_cached(
            ProtocolVersion::V1_18_2,
            Dimension::Overworld,
        );
        assert_eq!(
            dim_nbt.as_ref(),
            dimension_type_named_nbt_for_version(ProtocolVersion::V1_18_2, Dimension::Overworld)
                .as_slice()
        );
    }

    #[test]
    fn v26_4_config_phase_registries_and_tags_without_26_3_regression() {
        // 1. Verify 26.4 includes all 3 new synchronized registries, `honeycomb` block_transformer,
        //    and `flurry` jukebox_song, while 26.3 excludes them!
        let pkts_264 = build_post_known_packs_config_packets(ProtocolVersion::V26_4, false);
        let pkts_263 = build_post_known_packs_config_packets(ProtocolVersion::V26_3, false);

        let decode_regs = |ver: ProtocolVersion, pkts: &[(i32, Vec<u8>)]| {
            let mut map = HashMap::<String, Vec<RegistryEntry>>::new();
            for (id, payload) in pkts {
                if let ConfigClientbound::RegistryData(RegistryDataPayload::PerRegistry {
                    registry_id,
                    entries,
                }) = ConfigClientbound::decode(*id, payload, ver).unwrap()
                {
                    map.insert(registry_id, entries);
                }
            }
            map
        };

        let regs_264 = decode_regs(ProtocolVersion::V26_4, &pkts_264);
        let regs_263 = decode_regs(ProtocolVersion::V26_3, &pkts_263);

        assert!(regs_264.contains_key("minecraft:block_state_provider"));
        assert_eq!(regs_264["minecraft:block_sound_set"].len(), 138);
        assert_eq!(regs_264["minecraft:dispense_behavior"].len(), 27);
        assert_eq!(
            regs_264["minecraft:dispense_behavior"][0].data.as_deref().unwrap()[0],
            0x09,
            "minecraft:dispense_behavior entries must use root TAG_List (0x09)"
        );
        assert!(regs_264["minecraft:block_transformer"]
            .iter()
            .any(|e| e.id == "minecraft:honeycomb"));
        assert!(regs_264["minecraft:jukebox_song"]
            .iter()
            .any(|e| e.id == "minecraft:flurry"));

        // 26.3 regression guard
        assert!(!regs_263.contains_key("minecraft:block_state_provider"));
        assert!(!regs_263.contains_key("minecraft:block_sound_set"));
        assert!(!regs_263.contains_key("minecraft:dispense_behavior"));
        assert!(!regs_263["minecraft:block_transformer"]
            .iter()
            .any(|e| e.id == "minecraft:honeycomb"));
        assert!(!regs_263["minecraft:jukebox_song"]
            .iter()
            .any(|e| e.id == "minecraft:flurry"));

        // 2. Verify 26.4 UpdateTags fluid IDs (`water=[1], lava=[2]`) & DataComponentInitializers tags
        let ConfigClientbound::UpdateTags { registries: tags_264 } =
            build_update_tags_packet(ProtocolVersion::V26_4)
        else {
            panic!("expected UpdateTags for 26.4");
        };
        let ConfigClientbound::UpdateTags { registries: tags_263 } =
            build_update_tags_packet(ProtocolVersion::V26_3)
        else {
            panic!("expected UpdateTags for 26.3");
        };

        let find_tag = |regs: &[RegistryTags], reg: &str, tag: &str| -> Option<Vec<i32>> {
            regs.iter()
                .find(|(r, _)| r == reg)
                .and_then(|(_, ts)| ts.iter().find(|(t, _)| t == tag))
                .map(|(_, ids)| ids.clone())
        };

        assert_eq!(find_tag(&tags_264, "minecraft:fluid", "minecraft:water"), Some(vec![1]));
        assert_eq!(find_tag(&tags_264, "minecraft:fluid", "minecraft:lava"), Some(vec![2]));
        assert_eq!(find_tag(&tags_263, "minecraft:fluid", "minecraft:water"), Some(vec![2, 1]));
        assert_eq!(find_tag(&tags_263, "minecraft:fluid", "minecraft:lava"), Some(vec![4, 3]));

        // All newly required 26.4 DataComponentInitializers tags must be present on 26.4 and absent on 26.3
        for (reg, tag) in [
            ("minecraft:entity_type", "minecraft:can_equip_saddle"),
            ("minecraft:entity_type", "minecraft:can_equip_harness"),
            ("minecraft:entity_type", "minecraft:can_wear_horse_armor"),
            ("minecraft:entity_type", "minecraft:can_wear_nautilus_armor"),
            ("minecraft:block", "minecraft:incorrect_for_copper_tool"),
            ("minecraft:block", "minecraft:shears_extreme_breaking_speed"),
            ("minecraft:block", "minecraft:shears_major_breaking_speed"),
            ("minecraft:block", "minecraft:shears_minor_breaking_speed"),
            ("minecraft:block", "minecraft:sword_instantly_mines"),
            ("minecraft:item", "minecraft:wooden_tool_materials"),
            ("minecraft:item", "minecraft:diamond_tool_materials"),
            ("minecraft:item", "minecraft:repairs_leather_armor"),
            ("minecraft:item", "minecraft:repairs_diamond_armor"),
            ("minecraft:item", "minecraft:repairs_wolf_armor"),
        ] {
            assert!(
                find_tag(&tags_264, reg, tag).is_some(),
                "26.4 UpdateTags missing required tag {reg}/{tag}"
            );
            assert!(
                find_tag(&tags_263, reg, tag).is_none(),
                "26.3 UpdateTags should remain unchanged without {reg}/{tag}"
            );
        }
        // Shears major breaking speed must include all 16 wool blocks for BedWars wool mining speed!
        assert_eq!(
            find_tag(&tags_264, "minecraft:block", "minecraft:shears_major_breaking_speed")
                .unwrap()
                .len(),
            16
        );
        // Wooden tool materials must include all 6 legacy plank variants (oak..dark_oak).
        assert_eq!(
            find_tag(&tags_264, "minecraft:item", "minecraft:wooden_tool_materials")
                .unwrap()
                .len(),
            6
        );

        // 3. Verify 26.4.1 (779) advertises `"26.4.1"` in SelectKnownPacks, only accepts `"26.4.1"`
        //    (not `"26.4"`), and produces byte-identical post-known-packs registries/tags to 26.4.
        let pre_2641 = build_pre_known_packs_config_packets(ProtocolVersion::V26_4_1, "a05777MC");
        let kp_2641 = pre_2641
            .iter()
            .find_map(|(id, raw)| match ConfigClientbound::decode(*id, raw, ProtocolVersion::V26_4_1).unwrap() {
                ConfigClientbound::ClientboundKnownPacks { packs } => Some(packs),
                _ => None,
            })
            .expect("26.4.1 must emit ClientboundKnownPacks");
        assert_eq!(
            kp_2641,
            vec![KnownPack {
                namespace: "minecraft".to_string(),
                id: "core".to_string(),
                version: "26.4.1".to_string(),
            }]
        );
        assert!(client_accepted_minecraft_core_pack(&kp_2641, ProtocolVersion::V26_4_1));
        assert!(!client_accepted_minecraft_core_pack(
            &[KnownPack {
                namespace: "minecraft".to_string(),
                id: "core".to_string(),
                version: "26.4".to_string(),
            }],
            ProtocolVersion::V26_4_1
        ));
        assert_eq!(
            build_post_known_packs_config_packets(ProtocolVersion::V26_4_1, false),
            pkts_264,
            "26.4.1 post-known-packs registries & tags must match 26.4 byte-for-byte"
        );
    }
}
