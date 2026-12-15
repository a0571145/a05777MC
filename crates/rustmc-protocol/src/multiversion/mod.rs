//! Core multi-version protocol translation engine (`1.8.9` / Protocol `47` through
//! `26.4+` / Protocol `778+`).

pub mod blocks;
pub mod chunk_translator;
pub mod config_phase;
pub mod generated;
pub mod items;
pub mod nbt_text;
pub mod packet_ids;
pub mod session_crypto;
pub mod translator;
pub mod version;

pub use blocks::{modern_block_name, reverse_block_state, translate_block_state};
pub use chunk_translator::{
    encode_empty_void_chunk_packet, encode_update_light, encode_update_light_for_dimension,
    encode_update_light_with_sky_light, translate_chunk_data, translate_chunk_data_for_dimension,
    translate_chunk_data_with_block_entities, translate_chunk_data_with_sky_light,
    BOTTOM_EMPTY_SECTIONS, MODERN_SECTION_COUNT, TOP_EMPTY_SECTIONS,
};
pub use config_phase::{
    build_initial_config_packets, build_legacy_registry_codec_nbt,
    build_legacy_registry_codec_nbt_for_version,
    build_legacy_registry_codec_nbt_for_version_and_height,
    build_legacy_registry_codec_nbt_for_version_cached, build_post_known_packs_config_packets,
    build_post_known_packs_config_packets_cached, build_post_known_packs_config_preframed,
    build_pre_known_packs_config_packets, build_update_tags_packet,
    build_update_tags_packet_cached, client_accepted_minecraft_core_pack,
    dimension_type_named_nbt, dimension_type_named_nbt_for_version,
    dimension_type_named_nbt_for_version_cached, dimension_type_nbt, encode_play_update_tags,
    encode_play_update_tags_cached, ConfigClientbound, ConfigServerbound, KnownPack,
    LoginAcknowledged, RegistryDataPayload, RegistryEntry, RegistryTags, TagEntries,
    LOGIN_ACKNOWLEDGED_PACKET_ID,
};
pub use items::{
    decode_slot, decode_slot_with_budget, decode_untrusted_slot, decode_untrusted_slot_with_budget,
    encode_slot, reverse_item_id, translate_item_id,
};
pub use nbt_text::{
    decode_chat_component_nbt, encode_chat_component_nbt, encode_heightmaps_nbt,
    read_text_component, write_text_component, NbtBudget, NbtValue,
};
pub use packet_ids::{
    clientbound_ids_ref, serverbound_ids_ref, ClientboundPacketIds, ServerboundPacketIds,
    NO_PACKET_ID,
};
pub use session_crypto::{
    ct_eq, decode_x25519_spki, encode_x25519_spki, hkdf_sha256_expand, hkdf_sha256_extract,
    hmac_sha256, sha256, x25519, x25519_public_key, IvPair, SessionCommonInfo, SessionKeys,
    SessionSide, X25519KeyPair, CLIENTBOUND_APPLY_OPTIONS_PACKET_ID, DEFAULT_SERVER_NAME,
    LOGIN_OPTION_COMPRESSION, LOGIN_OPTION_ENCRYPTION, MAX_X509_XDH_PUBLIC_KEY_LEN,
    SERVERBOUND_OPTIONS_APPLIED_PACKET_ID, X25519_SPKI_LEN, X25519_SPKI_PREFIX,
};
pub use translator::{
    encode_play_clientbound_raw_stateless, is_stateless_play_clientbound,
    preframe_stateless_broadcast, preframe_stateless_broadcast_batch,
    preframe_stateless_packets_into, read_lp_vec3, read_versioned_position,
    translate_channel_inbound, translate_channel_outbound, write_lp_vec3,
    write_versioned_position, EncryptionVerifyChallenge, ProfilePublicKey, VersionTranslator,
};
pub use version::{ProtocolEra, ProtocolVersion};
