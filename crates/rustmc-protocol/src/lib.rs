//! Minecraft 1.8.9 (Protocol 47) binary codec, framing, compression, encryption,
//! and BungeeCord forwarding / plugin messaging support.

pub mod bungeecord;
pub mod error;
pub mod frame;
pub mod metadata;
pub mod multiversion;
pub mod packets;
pub mod state;
pub mod varint;

pub use bungeecord::{
    decode_mc_brand, encode_mc_brand, format_bungeecord_handshake, parse_bungeecord_handshake,
    read_java_utf, write_java_utf, BungeeCordHandshake, BungeeCordPluginMessage,
    BUNGEECORD_CHANNEL, MC_BRAND_CHANNEL,
};
pub use error::{BungeeCordError, ProtocolError};
pub use frame::{MinecraftStream, PacketCodec, MAX_PACKET_SIZE, MAX_WIRE_FRAME_SIZE};
pub use metadata::{
    armor_stand_flags, entity_flags, EntityMetadata, MetadataValue, METADATA_TERMINATOR,
};
pub use multiversion::{
    build_initial_config_packets, build_legacy_registry_codec_nbt_for_version,
    build_legacy_registry_codec_nbt_for_version_and_height,
    build_post_known_packs_config_packets, build_pre_known_packs_config_packets,
    build_update_tags_packet, client_accepted_minecraft_core_pack,
    decode_slot as decode_versioned_slot, decode_untrusted_slot,
    dimension_type_named_nbt_for_version, encode_play_update_tags,
    encode_slot as encode_versioned_slot,
    encode_update_light_for_dimension, encode_update_light_with_sky_light, read_lp_vec3,
    reverse_block_state, translate_block_state, translate_chunk_data,
    translate_chunk_data_for_dimension, translate_chunk_data_with_block_entities,
    translate_chunk_data_with_sky_light, write_lp_vec3,
    ClientboundPacketIds, ConfigClientbound, ConfigServerbound, EncryptionVerifyChallenge,
    KnownPack, LoginAcknowledged, ProfilePublicKey, ProtocolEra, ProtocolVersion,
    RegistryDataPayload, RegistryEntry, ServerboundPacketIds, VersionTranslator,
    LOGIN_ACKNOWLEDGED_PACKET_ID, NO_PACKET_ID,
};
pub use packets::{
    mob_type, object_type, particle_extra_data_len, pos_flags, steer_flags, AttributeModifier,
    BlockChangeRecord, ChatPosition, ClientStatusAction, EntityActionKind, EntityProperty,
    HandshakingServerbound, LoginClientbound, LoginServerbound, MapChunkColumn, NextState,
    PacketDecode, PacketEncode, PlayClientbound, PlayServerbound, PlayerListAction,
    PlayerListAddEntry, PlayerSample, PlayersInfo, ResourcePackResult, ScoreboardObjectiveMode,
    StatusClientbound, StatusResponse, StatusServerbound, TeamMode, TitleAction,
    UpdateScoreAction, UseEntityAction, VersionInfo, WireBlockEntity,
};
pub use state::ConnectionState;
pub use varint::{
    peek_varint, read_varint, read_varlong, varint_len, varlong_len, write_varint, write_varlong,
    PacketReader, PacketWriter, DEFAULT_MAX_STRING_LEN,
};
