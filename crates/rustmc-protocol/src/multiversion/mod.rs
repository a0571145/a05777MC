//! Core multi-version protocol translation engine (`1.8.9` / Protocol `47` through
//! `26.4+` / Protocol `778+`).

pub mod blocks;
pub mod chunk_translator;
pub mod config_phase;
pub mod generated;
pub mod items;
pub mod nbt_text;
pub mod packet_ids;
pub mod translator;
pub mod version;

pub use blocks::{modern_block_name, reverse_block_state, translate_block_state};
pub use chunk_translator::{
    encode_update_light, encode_update_light_for_dimension, encode_update_light_with_sky_light,
    translate_chunk_data, translate_chunk_data_for_dimension,
    translate_chunk_data_with_block_entities, translate_chunk_data_with_sky_light,
    BOTTOM_EMPTY_SECTIONS, MODERN_SECTION_COUNT, TOP_EMPTY_SECTIONS,
};
pub use config_phase::{
    build_initial_config_packets, build_legacy_registry_codec_nbt,
    build_legacy_registry_codec_nbt_for_version,
    build_legacy_registry_codec_nbt_for_version_and_height,
    build_post_known_packs_config_packets,
    build_pre_known_packs_config_packets, build_update_tags_packet,
    client_accepted_minecraft_core_pack, dimension_type_named_nbt,
    dimension_type_named_nbt_for_version, dimension_type_nbt, encode_play_update_tags,
    ConfigClientbound, ConfigServerbound, KnownPack, LoginAcknowledged, RegistryDataPayload,
    RegistryEntry, RegistryTags, TagEntries, LOGIN_ACKNOWLEDGED_PACKET_ID,
};
pub use items::{
    decode_slot, decode_untrusted_slot, encode_slot, reverse_item_id, translate_item_id,
};
pub use nbt_text::{
    decode_chat_component_nbt, encode_chat_component_nbt, encode_heightmaps_nbt,
    read_text_component, write_text_component, NbtValue,
};
pub use packet_ids::{ClientboundPacketIds, ServerboundPacketIds, NO_PACKET_ID};
pub use translator::{
    read_lp_vec3, read_versioned_position, translate_channel_inbound, translate_channel_outbound,
    write_lp_vec3, write_versioned_position, EncryptionVerifyChallenge, ProfilePublicKey,
    VersionTranslator,
};
pub use version::{ProtocolEra, ProtocolVersion};
