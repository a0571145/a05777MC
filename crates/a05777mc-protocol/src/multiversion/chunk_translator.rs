//! Translates canonical 1.8.9 `0x21 ChunkData` payloads into every Minecraft chunk wire format
//! (`1.8.9`, `1.9–1.12.2`, `1.13–1.17.1`, and `1.18–26.4+` `ChunkDataAndUpdateLight`).

use crate::error::ProtocolError;
use crate::multiversion::blocks::{
    self, translate_block_state, ChestType, HorizontalFacing, StairHalf, StairShape, WallSide,
    WireConnection,
};
use crate::multiversion::config_phase::{
    legacy_biome_to_registered_index, REGISTERED_BIOME_COUNT,
};
use crate::multiversion::generated;
use crate::multiversion::nbt_text::{
    chat_component_to_nbt_entries_for_version, encode_heightmaps_nbt, read_compound_entries,
    NbtValue,
};
use crate::multiversion::version::ProtocolVersion;
use crate::packets::WireBlockEntity;
use crate::varint::{PacketReader, PacketWriter};
use a05777mc_types::{BlockState, ChatComponent, Dimension};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};
use uuid::Uuid;

/// Direct-palette bit width for `1.18+` biome containers, derived from [`REGISTERED_BIOME_COUNT`].
const BIOME_DIRECT_BITS: u8 = if REGISTERED_BIOME_COUNT <= 1 {
    1
} else {
    (usize::BITS - (REGISTERED_BIOME_COUNT - 1).leading_zeros()) as u8
};

/// Total vertical chunk sections in 1.18+ Overworld (`y = -64..319`).
pub const MODERN_SECTION_COUNT: usize = 24;
/// Bottom empty sections below `y = 0` in Overworld (`y = -64..-1`).
pub const BOTTOM_EMPTY_SECTIONS: usize = 4;
/// Top empty sections above `y = 255` in Overworld (`y = 256..319`).
pub const TOP_EMPTY_SECTIONS: usize = 4;

const FULL_SKY_LIGHT: [u8; 2048] = [0xFF; 2048];
const ZERO_2048: [u8; 2048] = [0u8; 2048];
const ZERO_8192: [u8; 8192] = [0u8; 8192];
const PLAINS_BIOMES_256: [u8; 256] = [1u8; 256];

type VoidChunkSuffixCache = RwLock<HashMap<(i32, u8, bool), Arc<[u8]>>>;
type VoidUpdateLightSuffixCache = RwLock<HashMap<(i32, bool), Arc<[u8]>>>;

static EMPTY_VOID_CHUNK_SUFFIX_CACHE: OnceLock<VoidChunkSuffixCache> = OnceLock::new();
static EMPTY_VOID_UPDATE_LIGHT_SUFFIX_CACHE: OnceLock<VoidUpdateLightSuffixCache> = OnceLock::new();

#[inline]
const fn dimension_cache_key(dimension: Dimension) -> u8 {
    match dimension {
        Dimension::Overworld => 0,
        Dimension::Nether => 1,
        Dimension::End => 2,
    }
}

enum SectionStates {
    AllAir,
    Dense(Vec<BlockState>),
}

impl SectionStates {
    #[inline]
    fn get(&self, idx: usize) -> BlockState {
        match self {
            Self::AllAir => BlockState::AIR,
            Self::Dense(v) => v[idx],
        }
    }
}

struct ParsedSection<'a> {
    states: SectionStates, // 4096 entries indexed (y<<8)|(z<<4)|x
    non_air_count: i16,
    fluid_count: i16,
    has_rendered_be: bool,
    block_light: &'a [u8],
    sky_light: Option<&'a [u8]>,
}

fn cached_empty_void_chunk_suffix(
    version: ProtocolVersion,
    dimension: Dimension,
    has_sky_light: bool,
) -> Arc<[u8]> {
    let key = (
        version.protocol.min(ProtocolVersion::LATEST_KNOWN_PROTOCOL),
        dimension_cache_key(dimension),
        has_sky_light,
    );
    let map = EMPTY_VOID_CHUNK_SUFFIX_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(cached) = map.read().expect("void chunk cache lock").get(&key).cloned() {
        return cached;
    }
    let full = translate_chunk_data_uncached(
        version,
        dimension,
        has_sky_light,
        0,
        0,
        true,
        0,
        &PLAINS_BIOMES_256,
        &[],
    )
    .expect("empty void chunk encoding is infallible");
    debug_assert!(full.len() >= 8);
    let suffix: Arc<[u8]> = Arc::from(&full[8..]);
    let mut guard = map.write().expect("void chunk cache lock");
    guard.entry(key).or_insert_with(|| Arc::clone(&suffix)).clone()
}

fn encode_empty_void_chunk_payload(
    version: ProtocolVersion,
    dimension: Dimension,
    has_sky_light: bool,
    chunk_x: i32,
    chunk_z: i32,
) -> Vec<u8> {
    let suffix = cached_empty_void_chunk_suffix(version, dimension, has_sky_light);
    let mut out = Vec::with_capacity(8 + suffix.len());
    out.extend_from_slice(&chunk_x.to_be_bytes());
    out.extend_from_slice(&chunk_z.to_be_bytes());
    out.extend_from_slice(&suffix);
    out
}

/// Fast-path encoder for an all-air, uniform-plains empty void chunk at `(chunk_x, chunk_z)`.
///
/// Returns `(chunk_data_packet_id, payload)` byte-for-byte identical to
/// `translate_chunk_data_with_sky_light(version, Dimension::Overworld, overworld_sky_light, chunk_x, chunk_z, true, 0, &[1u8; 256])`,
/// skipping section/heightmap/block-entity work by reusing a static `OnceLock`-cached payload
/// suffix across all void chunks.
pub fn encode_empty_void_chunk_packet(
    version: ProtocolVersion,
    chunk_x: i32,
    chunk_z: i32,
    overworld_sky_light: bool,
) -> (i32, Vec<u8>) {
    let payload = encode_empty_void_chunk_payload(
        version,
        Dimension::Overworld,
        overworld_sky_light,
        chunk_x,
        chunk_z,
    );
    let packet_id = version.clientbound_ids_ref().chunk_data;
    (packet_id, payload)
}

/// Translates a canonical 1.8.9 `ChunkData` payload into the target `version`'s `ChunkData` wire bytes.
///
/// Defaults to [`Dimension::Overworld`]. For Nether/End chunks or explicit sky-light flags, prefer
/// [`translate_chunk_data_for_dimension`] or [`translate_chunk_data_with_sky_light`].
pub fn translate_chunk_data(
    chunk_x: i32,
    chunk_z: i32,
    ground_up_continuous: bool,
    primary_bit_mask: u16,
    raw_1_8_9_data: &[u8],
    version: ProtocolVersion,
) -> Result<Vec<u8>, ProtocolError> {
    let has_sky_light = if primary_bit_mask == 0 {
        true
    } else {
        let present_count = primary_bit_mask.count_ones() as usize;
        let biome_bytes = if ground_up_continuous && !raw_1_8_9_data.is_empty() {
            256
        } else {
            0
        };
        raw_1_8_9_data.len() >= present_count * (8192 + 2048 + 2048) + biome_bytes
    };
    translate_chunk_data_with_sky_light(
        version,
        Dimension::Overworld,
        has_sky_light,
        chunk_x,
        chunk_z,
        ground_up_continuous,
        primary_bit_mask,
        raw_1_8_9_data,
    )
}

/// Translates a canonical 1.8.9 `ChunkData` payload for an explicit [`Dimension`].
///
/// Derives sky-light presence (`dimension == Dimension::Overworld`) and 1.18+ section height
/// (`24` sections / `26` light sections for Overworld; `16` sections / `18` light sections for
/// Nether and End) directly from `dimension`.
pub fn translate_chunk_data_for_dimension(
    version: ProtocolVersion,
    dimension: Dimension,
    chunk_x: i32,
    chunk_z: i32,
    ground_up_continuous: bool,
    primary_bit_mask: u16,
    raw_1_8_9_data: &[u8],
) -> Result<Vec<u8>, ProtocolError> {
    let has_sky_light = dimension == Dimension::Overworld;
    translate_chunk_data_with_sky_light(
        version,
        dimension,
        has_sky_light,
        chunk_x,
        chunk_z,
        ground_up_continuous,
        primary_bit_mask,
        raw_1_8_9_data,
    )
}

/// Translates a canonical 1.8.9 `ChunkData` (or `MapChunkBulk` column) payload using both an
/// explicit [`Dimension`] and explicit `has_sky_light` flag (e.g. `sky_light_sent` from
/// `MapChunkBulk`).
#[allow(clippy::too_many_arguments)]
pub fn translate_chunk_data_with_sky_light(
    version: ProtocolVersion,
    dimension: Dimension,
    has_sky_light: bool,
    chunk_x: i32,
    chunk_z: i32,
    ground_up_continuous: bool,
    primary_bit_mask: u16,
    raw_1_8_9_data: &[u8],
) -> Result<Vec<u8>, ProtocolError> {
    translate_chunk_data_with_block_entities(
        version,
        dimension,
        has_sky_light,
        chunk_x,
        chunk_z,
        ground_up_continuous,
        primary_bit_mask,
        raw_1_8_9_data,
        &[],
    )
}

/// Translates a canonical 1.8.9 `ChunkData` payload paired with parsed `.mca`/runtime
/// [`WireBlockEntity`] entries into the target `version`'s chunk wire format.
///
/// For `1.9.4+` (`>= 110`), synthesizes required block entities (e.g., beds on `1.12–26.1`
/// and chests/ender chests/signs/skulls/banners/beacons/spawners/enchanting tables/end portals
/// on `1.13–26.4+`), merges `extra_block_entities` with version-exact NBT schemas, and resolves
/// `FlowerPot` block entities into `1.13+` `potted_*` block states.
#[allow(clippy::too_many_arguments)]
pub fn translate_chunk_data_with_block_entities(
    version: ProtocolVersion,
    dimension: Dimension,
    has_sky_light: bool,
    chunk_x: i32,
    chunk_z: i32,
    ground_up_continuous: bool,
    primary_bit_mask: u16,
    raw_1_8_9_data: &[u8],
    extra_block_entities: &[WireBlockEntity],
) -> Result<Vec<u8>, ProtocolError> {
    // Fast-path for canonical empty void chunks (primary_bit_mask == 0, uniform plains biomes, no BEs):
    // skips all parsing/heightmap/BE/section work and copies the static OnceLock suffix directly.
    if primary_bit_mask == 0
        && ground_up_continuous
        && extra_block_entities.is_empty()
        && raw_1_8_9_data == PLAINS_BIOMES_256
    {
        return Ok(encode_empty_void_chunk_payload(
            version,
            dimension,
            has_sky_light,
            chunk_x,
            chunk_z,
        ));
    }

    translate_chunk_data_uncached(
        version,
        dimension,
        has_sky_light,
        chunk_x,
        chunk_z,
        ground_up_continuous,
        primary_bit_mask,
        raw_1_8_9_data,
        extra_block_entities,
    )
}

#[allow(clippy::too_many_arguments)]
fn translate_chunk_data_uncached(
    version: ProtocolVersion,
    dimension: Dimension,
    has_sky_light: bool,
    chunk_x: i32,
    chunk_z: i32,
    ground_up_continuous: bool,
    primary_bit_mask: u16,
    raw_1_8_9_data: &[u8],
    extra_block_entities: &[WireBlockEntity],
) -> Result<Vec<u8>, ProtocolError> {
    if version.is_native_1_8_9() {
        if ground_up_continuous && primary_bit_mask == 0 && !raw_1_8_9_data.is_empty() {
            // 1.8.9 treats primary_bit_mask == 0 as chunk unload; synthesize an empty air section 0.
            // Only include sky light bytes when the dimension/packet carries sky light.
            let sky_bytes = if has_sky_light { 2048 } else { 0 };
            let synth_len = 8192 + 2048 + sky_bytes + 256;
            let mut w = PacketWriter::with_capacity(16 + synth_len);
            w.write_i32(chunk_x);
            w.write_i32(chunk_z);
            w.write_bool(ground_up_continuous);
            w.write_u16(0x0001);
            w.write_varint(synth_len as i32);
            w.write_bytes(&ZERO_8192);
            w.write_bytes(&ZERO_2048);
            if has_sky_light {
                w.write_bytes(&FULL_SKY_LIGHT);
            }
            if raw_1_8_9_data.len() >= 256 {
                let offset = raw_1_8_9_data.len() - 256;
                w.write_bytes(&raw_1_8_9_data[offset..]);
            } else {
                w.write_bytes(raw_1_8_9_data);
                w.write_bytes(&PLAINS_BIOMES_256[..256 - raw_1_8_9_data.len()]);
            }
            return Ok(w.into_inner());
        }
        let mut w = PacketWriter::with_capacity(16 + raw_1_8_9_data.len());
        w.write_i32(chunk_x);
        w.write_i32(chunk_z);
        w.write_bool(ground_up_continuous);
        w.write_u16(primary_bit_mask);
        w.write_byte_array(raw_1_8_9_data);
        return Ok(w.into_inner());
    }

    let present_count = primary_bit_mask.count_ones() as usize;
    let block_bytes = present_count * 8192;
    let block_light_bytes = present_count * 2048;
    let sky_light_bytes = if has_sky_light {
        present_count * 2048
    } else {
        0
    };
    let is_empty_unload = primary_bit_mask == 0 && raw_1_8_9_data.is_empty();
    let biome_bytes = if ground_up_continuous && !is_empty_unload {
        256
    } else {
        0
    };

    if raw_1_8_9_data.len() < block_bytes + block_light_bytes + sky_light_bytes + biome_bytes {
        return Err(ProtocolError::InvalidFrame(format!(
            "1.8.9 chunk payload too small ({} bytes for {} sections, has_sky_light={has_sky_light})",
            raw_1_8_9_data.len(),
            present_count
        )));
    }

    let mut sections: [Option<ParsedSection<'_>>; 16] = Default::default();
    let mut bl_offset = block_bytes;
    let mut sl_offset = block_bytes + block_light_bytes;
    let mut b_idx = 0usize;

    for (sec_y, slot) in sections.iter_mut().enumerate() {
        if ((primary_bit_mask >> sec_y) & 1) == 0 {
            continue;
        }
        let sec_slice = &raw_1_8_9_data[b_idx * 8192..(b_idx + 1) * 8192];
        let (states, non_air, fluid_count, has_rendered_be) = if sec_slice.iter().all(|&b| b == 0) {
            (SectionStates::AllAir, 0i16, 0i16, false)
        } else {
            let mut states = Vec::with_capacity(4096);
            let mut non_air = 0i16;
            let mut fluid_count = 0i16;
            let mut has_rendered_be = false;
            for &chunk in sec_slice.as_chunks::<2>().0 {
                let raw = u16::from_le_bytes([chunk[0], chunk[1]]);
                let state = BlockState(raw);
                if !state.is_air() {
                    non_air += 1;
                    let bid = state.block_id();
                    if matches!(bid, 8..=11) {
                        fluid_count += 1;
                    }
                    if !has_rendered_be && rendered_be_block_id_to_name(bid).is_some() {
                        has_rendered_be = true;
                    }
                }
                states.push(state);
            }
            (
                SectionStates::Dense(states),
                non_air,
                fluid_count,
                has_rendered_be,
            )
        };
        let block_light = &raw_1_8_9_data[bl_offset..bl_offset + 2048];
        bl_offset += 2048;
        let sky_light = if has_sky_light {
            let sl = &raw_1_8_9_data[sl_offset..sl_offset + 2048];
            sl_offset += 2048;
            Some(sl)
        } else {
            None
        };
        *slot = Some(ParsedSection {
            states,
            non_air_count: non_air,
            fluid_count,
            has_rendered_be,
            block_light,
            sky_light,
        });
        b_idx += 1;
    }

    let biomes_offset = raw_1_8_9_data.len().saturating_sub(256);
    let biomes_1_8 = if ground_up_continuous && raw_1_8_9_data.len() >= 256 {
        &raw_1_8_9_data[biomes_offset..]
    } else {
        &PLAINS_BIOMES_256[..]
    };

    let block_overrides = if version.uses_flattened_blocks() {
        build_chunk_block_overrides(chunk_x, chunk_z, version.protocol, extra_block_entities)
    } else {
        ChunkBlockOverrides::default()
    };

    if version.protocol < 477 {
        encode_1_9_to_1_13(
            chunk_x,
            chunk_z,
            ground_up_continuous,
            primary_bit_mask,
            &sections,
            biomes_1_8,
            has_sky_light,
            version,
            extra_block_entities,
            &block_overrides,
        )
    } else if version.protocol < 757 {
        encode_1_14_to_1_17(
            chunk_x,
            chunk_z,
            ground_up_continuous,
            primary_bit_mask,
            &sections,
            biomes_1_8,
            version,
            extra_block_entities,
            &block_overrides,
        )
    } else {
        encode_1_18_plus(
            chunk_x,
            chunk_z,
            dimension,
            &sections,
            biomes_1_8,
            has_sky_light,
            version,
            extra_block_entities,
            &block_overrides,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_1_9_to_1_13(
    chunk_x: i32,
    chunk_z: i32,
    ground_up_continuous: bool,
    primary_bit_mask: u16,
    sections: &[Option<ParsedSection<'_>>; 16],
    biomes_1_8: &[u8],
    has_sky_light: bool,
    version: ProtocolVersion,
    extra_block_entities: &[WireBlockEntity],
    block_overrides: &ChunkBlockOverrides,
) -> Result<Vec<u8>, ProtocolError> {
    let present_count = primary_bit_mask.count_ones() as usize;
    let light_per_sec = if has_sky_light { 4096 } else { 2048 };
    let biome_est = if ground_up_continuous {
        if version.uses_flattened_blocks() {
            1024
        } else {
            256
        }
    } else {
        0
    };
    let mut data_w =
        PacketWriter::with_capacity(present_count * (3072 + light_per_sec) + biome_est);
    let direct_bits = direct_block_palette_bits(version);
    let mut wire_ids = Vec::new();

    for (sec_y, sec_opt) in sections.iter().enumerate() {
        let Some(sec) = sec_opt else {
            continue;
        };
        if sec.non_air_count == 0 {
            write_all_air_legacy_paletted_blocks(&mut data_w);
        } else {
            translate_section_blocks_into(
                sections,
                chunk_x,
                chunk_z,
                sec_y,
                sec,
                version,
                block_overrides,
                &mut wire_ids,
            );
            write_paletted_blocks(
                &mut data_w,
                &wire_ids,
                4,
                8,
                direct_bits,
                true,
                true,
                !version.uses_flattened_blocks(),
            );
        }
        data_w.write_bytes(sec.block_light);
        if has_sky_light {
            if let Some(sl) = sec.sky_light {
                data_w.write_bytes(sl);
            }
        }
    }

    if ground_up_continuous {
        if version.uses_flattened_blocks() {
            for &b in biomes_1_8 {
                let sanitized = if b == 255 { 1 } else { b as i32 };
                data_w.write_i32(sanitized);
            }
        } else {
            data_w.write_bytes(biomes_1_8);
        }
    }

    let block_entities = if version.protocol >= 110 {
        collect_legacy_chunk_block_entities(
            chunk_x,
            chunk_z,
            sections,
            extra_block_entities,
            version,
        )
    } else {
        Vec::new()
    };

    let be_bytes: usize = block_entities.iter().map(Vec::len).sum();
    let mut out = PacketWriter::with_capacity(24 + data_w.len() + be_bytes);
    out.write_i32(chunk_x);
    out.write_i32(chunk_z);
    out.write_bool(ground_up_continuous);
    out.write_varint(primary_bit_mask as i32);
    out.write_byte_array(data_w.as_slice());
    if version.protocol >= 110 {
        out.write_varint(block_entities.len() as i32); // block entities count (added in 1.9.3 / 1.9.4, protocol 110)
        for be in &block_entities {
            out.write_bytes(be);
        }
    }
    Ok(out.into_inner())
}

#[allow(clippy::too_many_arguments)]
fn encode_1_14_to_1_17(
    chunk_x: i32,
    chunk_z: i32,
    full_chunk: bool,
    primary_bit_mask: u16,
    sections: &[Option<ParsedSection<'_>>; 16],
    biomes_1_8: &[u8],
    version: ProtocolVersion,
    extra_block_entities: &[WireBlockEntity],
    block_overrides: &ChunkBlockOverrides,
) -> Result<Vec<u8>, ProtocolError> {
    let spanning_longs = version.protocol < 735;
    let heightmap_longs = compute_motion_blocking_heightmap(sections, 0, spanning_longs);
    let heightmaps_nbt = encode_heightmaps_nbt(false, &heightmap_longs);

    let present_count = primary_bit_mask.count_ones() as usize;
    let mut data_w = PacketWriter::with_capacity(
        present_count * 3072 + if version.protocol < 573 && full_chunk { 1024 } else { 0 },
    );
    let direct_bits = direct_block_palette_bits(version);
    let mut wire_ids = Vec::new();
    for (sec_y, sec_opt) in sections.iter().enumerate() {
        let Some(sec) = sec_opt else {
            continue;
        };
        data_w.write_i16(sec.non_air_count);
        if sec.non_air_count == 0 {
            write_all_air_legacy_paletted_blocks(&mut data_w);
        } else {
            translate_section_blocks_into(
                sections,
                chunk_x,
                chunk_z,
                sec_y,
                sec,
                version,
                block_overrides,
                &mut wire_ids,
            );
            write_paletted_blocks(
                &mut data_w,
                &wire_ids,
                4,
                8,
                direct_bits,
                spanning_longs,
                true,
                false,
            );
        }
    }

    if version.protocol < 573 && full_chunk {
        // 1.14 puts 256 int biomes at end of data
        for &b in biomes_1_8 {
            let sanitized = if b == 255 { 1 } else { b as i32 };
            data_w.write_i32(sanitized);
        }
    }

    let block_entities = collect_legacy_chunk_block_entities(
        chunk_x,
        chunk_z,
        sections,
        extra_block_entities,
        version,
    );
    let be_bytes: usize = block_entities.iter().map(Vec::len).sum();
    let biome_header_est = if version.protocol >= 755 || (version.protocol >= 573 && full_chunk) {
        if version.protocol >= 751 {
            1040
        } else {
            4096
        }
    } else {
        0
    };
    let mut out = PacketWriter::with_capacity(
        40 + heightmaps_nbt.len() + biome_header_est + data_w.len() + be_bytes,
    );
    out.write_i32(chunk_x);
    out.write_i32(chunk_z);
    if version.protocol < 755 {
        out.write_bool(full_chunk);
    }
    if (735..=736).contains(&version.protocol) {
        out.write_bool(true); // ignore_old_data (1.16 - 1.16.1 only; removed in 1.16.2)
    }
    if version.protocol >= 755 {
        // 1.17 primary_bit_mask is a BitSet
        out.write_varint(1);
        out.write_i64(primary_bit_mask as i64);
    } else {
        out.write_varint(primary_bit_mask as i32);
    }
    out.write_bytes(&heightmaps_nbt);

    if version.protocol >= 755 || (version.protocol >= 573 && full_chunk) {
        if version.protocol >= 751 {
            // 1.16.2 - 1.17.1: VarInt length (1024) + VarInt registered biome IDs
            out.write_varint(1024);
            for _y4 in 0..64 {
                for z4 in 0..4 {
                    for x4 in 0..4 {
                        let raw_b = biomes_1_8[(z4 * 4) * 16 + (x4 * 4)];
                        out.write_varint(legacy_biome_to_registered_index(raw_b));
                    }
                }
            }
        } else {
            // 1.15 - 1.16.1: 4 (X) x 4 (Z) x 64 (Y) = 1024 i32 biomes
            for _y4 in 0..64 {
                for z4 in 0..4 {
                    for x4 in 0..4 {
                        let raw_b = biomes_1_8[(z4 * 4) * 16 + (x4 * 4)];
                        let b = if raw_b == 255 { 1 } else { raw_b as i32 };
                        out.write_i32(b);
                    }
                }
            }
        }
    }

    out.write_byte_array(data_w.as_slice());
    out.write_varint(block_entities.len() as i32);
    for be in &block_entities {
        out.write_bytes(be);
    }
    Ok(out.into_inner())
}

/// Builds a separate `UpdateLight` packet for `1.14–1.17.1` (`477..=756`) from 1.8.9 chunk data.
///
/// Defaults to [`Dimension::Overworld`]. For Nether/End chunks or explicit sky-light flags, prefer
/// [`encode_update_light_for_dimension`] or [`encode_update_light_with_sky_light`].
pub fn encode_update_light(
    chunk_x: i32,
    chunk_z: i32,
    ground_up_continuous: bool,
    primary_bit_mask: u16,
    raw_1_8_9_data: &[u8],
    version: ProtocolVersion,
) -> Result<Vec<u8>, ProtocolError> {
    let present_count = primary_bit_mask.count_ones() as usize;
    let is_empty_unload = primary_bit_mask == 0 && raw_1_8_9_data.is_empty();
    let biome_bytes = if ground_up_continuous && !is_empty_unload {
        256
    } else {
        0
    };
    let min_no_sky = present_count * (8192 + 2048) + biome_bytes;
    if raw_1_8_9_data.len() < min_no_sky {
        return Err(ProtocolError::InvalidFrame(format!(
            "1.8.9 chunk payload too small ({} bytes for {} sections)",
            raw_1_8_9_data.len(),
            present_count
        )));
    }
    let has_sky_light = if primary_bit_mask == 0 {
        true
    } else {
        raw_1_8_9_data.len() >= min_no_sky + present_count * 2048
    };
    encode_update_light_with_sky_light(
        version,
        Dimension::Overworld,
        has_sky_light,
        chunk_x,
        chunk_z,
        primary_bit_mask,
        raw_1_8_9_data,
    )
}

/// Builds a separate `UpdateLight` packet for `1.14–1.17.1` (`477..=756`) for an explicit [`Dimension`].
pub fn encode_update_light_for_dimension(
    version: ProtocolVersion,
    dimension: Dimension,
    chunk_x: i32,
    chunk_z: i32,
    primary_bit_mask: u16,
    raw_1_8_9_data: &[u8],
) -> Result<Vec<u8>, ProtocolError> {
    let has_sky_light = dimension == Dimension::Overworld;
    encode_update_light_with_sky_light(
        version,
        dimension,
        has_sky_light,
        chunk_x,
        chunk_z,
        primary_bit_mask,
        raw_1_8_9_data,
    )
}

#[derive(Clone)]
enum PropagatedSky<'a> {
    Empty,
    Full,
    Custom(Cow<'a, [u8]>),
}

fn build_propagated_sky_section(column_sky: &[u8; 256]) -> Vec<u8> {
    let mut row = [0u8; 128];
    for i in 0..128 {
        row[i] = (column_sky[i * 2] & 0x0F) | ((column_sky[i * 2 + 1] & 0x0F) << 4);
    }
    let mut out = Vec::with_capacity(2048);
    for _ in 0..16 {
        out.extend_from_slice(&row);
    }
    out
}

fn classify_column_sky<'a>(column_sky: &[u8; 256]) -> PropagatedSky<'a> {
    if column_sky.iter().all(|&v| v == 15) {
        PropagatedSky::Full
    } else if column_sky.iter().all(|&v| v == 0) {
        PropagatedSky::Empty
    } else {
        PropagatedSky::Custom(Cow::Owned(build_propagated_sky_section(column_sky)))
    }
}

/// Computes per-section (`0..16`) and below-`y=0` propagated skylight top-down so omitted (`None`)
/// subterranean sections underneath higher present sections inherit downward skylight rather than
/// blindly receiving `FULL_SKY_LIGHT`.
fn compute_propagated_sky_light<'a>(
    sections: &[Option<ParsedSection<'a>>; 16],
    has_sky_light: bool,
) -> ([PropagatedSky<'a>; 16], PropagatedSky<'a>) {
    let mut per_sec: [PropagatedSky<'a>; 16] = std::array::from_fn(|_| PropagatedSky::Empty);
    if !has_sky_light {
        return (per_sec, PropagatedSky::Empty);
    }
    let mut above_sky = [15u8; 256];
    for sec_y in (0..16).rev() {
        if let Some(sec) = &sections[sec_y] {
            per_sec[sec_y] = match sec.sky_light {
                Some(sl) => PropagatedSky::Custom(Cow::Borrowed(sl)),
                None => PropagatedSky::Empty,
            };
            match (&sec.states, sec.sky_light) {
                (SectionStates::AllAir, Some(sl)) => {
                    if sl[..128].iter().all(|&b| b == 0xFF) {
                        above_sky.fill(15);
                    } else {
                        for (idx, sky_slot) in above_sky.iter_mut().enumerate() {
                            *sky_slot = nibble_at(sl, idx);
                        }
                    }
                }
                (SectionStates::AllAir, None) => {
                    above_sky.fill(0);
                }
                (SectionStates::Dense(states), Some(sl)) => {
                    for (idx, sky_slot) in above_sky.iter_mut().enumerate() {
                        if is_full_opaque_cube_1_8(states[idx].block_id()) {
                            *sky_slot = 0;
                        } else {
                            *sky_slot = nibble_at(sl, idx);
                        }
                    }
                }
                (SectionStates::Dense(_), None) => {
                    above_sky.fill(0);
                }
            }
        } else {
            per_sec[sec_y] = classify_column_sky(&above_sky);
        }
    }
    let below_zero = classify_column_sky(&above_sky);
    (per_sec, below_zero)
}

fn cached_empty_void_update_light_suffix(
    version: ProtocolVersion,
    has_sky_light: bool,
) -> Arc<[u8]> {
    let key = (
        version.protocol.min(ProtocolVersion::LATEST_KNOWN_PROTOCOL),
        has_sky_light,
    );
    let map = EMPTY_VOID_UPDATE_LIGHT_SUFFIX_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(cached) = map.read().expect("void light cache lock").get(&key).cloned() {
        return cached;
    }
    let full = encode_update_light_uncached(version, has_sky_light, 0, 0, 0, &[])
        .expect("empty void update_light encoding is infallible");
    debug_assert!(full.len() >= 2);
    // VarInt(0) = 1 byte each for chunk_x=0 and chunk_z=0.
    let suffix: Arc<[u8]> = Arc::from(&full[2..]);
    let mut guard = map.write().expect("void light cache lock");
    guard.entry(key).or_insert_with(|| Arc::clone(&suffix)).clone()
}

/// Builds a separate `UpdateLight` packet for `1.14–1.17.1` (`477..=756`) with explicit [`Dimension`]
/// and `has_sky_light` flag.
pub fn encode_update_light_with_sky_light(
    version: ProtocolVersion,
    _dimension: Dimension,
    has_sky_light: bool,
    chunk_x: i32,
    chunk_z: i32,
    primary_bit_mask: u16,
    raw_1_8_9_data: &[u8],
) -> Result<Vec<u8>, ProtocolError> {
    if primary_bit_mask == 0 {
        let suffix = cached_empty_void_update_light_suffix(version, has_sky_light);
        let mut w = PacketWriter::with_capacity(10 + suffix.len());
        w.write_varint(chunk_x);
        w.write_varint(chunk_z);
        w.write_bytes(&suffix);
        return Ok(w.into_inner());
    }
    encode_update_light_uncached(
        version,
        has_sky_light,
        chunk_x,
        chunk_z,
        primary_bit_mask,
        raw_1_8_9_data,
    )
}

fn encode_update_light_uncached(
    version: ProtocolVersion,
    has_sky_light: bool,
    chunk_x: i32,
    chunk_z: i32,
    primary_bit_mask: u16,
    raw_1_8_9_data: &[u8],
) -> Result<Vec<u8>, ProtocolError> {
    let present_count = primary_bit_mask.count_ones() as usize;
    let block_bytes = present_count * 8192;
    let block_light_bytes = present_count * 2048;
    let sky_light_bytes = if has_sky_light {
        present_count * 2048
    } else {
        0
    };
    if raw_1_8_9_data.len() < block_bytes + block_light_bytes + sky_light_bytes {
        return Err(ProtocolError::InvalidFrame(format!(
            "1.8.9 chunk payload too small ({} bytes for {} sections, has_sky_light={has_sky_light})",
            raw_1_8_9_data.len(),
            present_count
        )));
    }
    let sl_base = block_bytes + block_light_bytes;

    // Map each present section sec_y -> its packed index (0..present_count) for top-down skylight propagation.
    let mut present_map: [Option<usize>; 16] = [None; 16];
    let mut p_idx = 0usize;
    for (sec_y, slot) in present_map.iter_mut().enumerate() {
        if ((primary_bit_mask >> sec_y) & 1) != 0 {
            *slot = Some(p_idx);
            p_idx += 1;
        }
    }

    let mut per_sec_sky: [PropagatedSky<'_>; 16] = std::array::from_fn(|_| PropagatedSky::Empty);
    if has_sky_light {
        let mut above_sky = [15u8; 256];
        for sec_y in (0..16).rev() {
            if let Some(pidx) = present_map[sec_y] {
                let sl = &raw_1_8_9_data[sl_base + pidx * 2048..sl_base + (pidx + 1) * 2048];
                per_sec_sky[sec_y] = PropagatedSky::Custom(Cow::Borrowed(sl));
                let sec_blocks = &raw_1_8_9_data[pidx * 8192..pidx * 8192 + 512];
                for (idx, sky_slot) in above_sky.iter_mut().enumerate() {
                    let raw = u16::from_le_bytes([sec_blocks[idx * 2], sec_blocks[idx * 2 + 1]]);
                    if is_full_opaque_cube_1_8(BlockState(raw).block_id()) {
                        *sky_slot = 0;
                    } else {
                        *sky_slot = nibble_at(sl, idx);
                    }
                }
            } else {
                per_sec_sky[sec_y] = classify_column_sky(&above_sky);
            }
        }
    }

    let mut sky_mask: i32 = 0;
    let mut block_mask: i32 = 0;
    let mut empty_sky_mask: i32 = 0;
    let mut empty_block_mask: i32 = 0;
    let mut sky_arrays: Vec<Cow<'_, [u8]>> = Vec::with_capacity(18);
    let mut block_arrays: Vec<&[u8]> = Vec::with_capacity(present_count);

    // Light section 0: below y=0
    empty_block_mask |= 1 << 0;
    empty_sky_mask |= 1 << 0;

    // Light sections 1..=16: chunk sections sec_y 0..16
    for sec_y in 0..16usize {
        let light_idx = sec_y + 1;
        if let Some(pidx) = present_map[sec_y] {
            block_mask |= 1 << light_idx;
            block_arrays.push(
                &raw_1_8_9_data[block_bytes + pidx * 2048..block_bytes + (pidx + 1) * 2048],
            );
        } else {
            empty_block_mask |= 1 << light_idx;
        }
        match &per_sec_sky[sec_y] {
            PropagatedSky::Empty => {
                empty_sky_mask |= 1 << light_idx;
            }
            PropagatedSky::Full => {
                sky_mask |= 1 << light_idx;
                sky_arrays.push(Cow::Borrowed(&FULL_SKY_LIGHT));
            }
            PropagatedSky::Custom(arr) => {
                sky_mask |= 1 << light_idx;
                sky_arrays.push(arr.clone());
            }
        }
    }

    // Light section 17: above y=255
    empty_block_mask |= 1 << 17;
    if has_sky_light {
        sky_mask |= 1 << 17;
        sky_arrays.push(Cow::Borrowed(&FULL_SKY_LIGHT));
    } else {
        empty_sky_mask |= 1 << 17;
    }

    let mut w =
        PacketWriter::with_capacity(64 + (sky_arrays.len() + block_arrays.len()) * 2052);
    w.write_varint(chunk_x);
    w.write_varint(chunk_z);
    if version.protocol >= 735 {
        w.write_bool(true); // trust_edges (1.16+)
    }
    if version.protocol >= 755 {
        for mask in [
            sky_mask as i64,
            block_mask as i64,
            empty_sky_mask as i64,
            empty_block_mask as i64,
        ] {
            write_single_long_bitset(&mut w, mask);
        }
        w.write_varint(sky_arrays.len() as i32);
        for arr in &sky_arrays {
            w.write_byte_array(arr);
        }
        w.write_varint(block_arrays.len() as i32);
        for arr in block_arrays {
            w.write_byte_array(arr);
        }
    } else {
        w.write_varint(sky_mask);
        w.write_varint(block_mask);
        w.write_varint(empty_sky_mask);
        w.write_varint(empty_block_mask);
        for arr in &sky_arrays {
            w.write_byte_array(arr);
        }
        for arr in block_arrays {
            w.write_byte_array(arr);
        }
    }
    Ok(w.into_inner())
}

#[allow(clippy::too_many_arguments)]
fn encode_1_18_plus(
    chunk_x: i32,
    chunk_z: i32,
    dimension: Dimension,
    sections: &[Option<ParsedSection<'_>>; 16],
    biomes_1_8: &[u8],
    has_sky_light: bool,
    version: ProtocolVersion,
    extra_block_entities: &[WireBlockEntity],
    block_overrides: &ChunkBlockOverrides,
) -> Result<Vec<u8>, ProtocolError> {
    let (bottom_empty, top_empty, y_offset) = match dimension {
        Dimension::Overworld => (BOTTOM_EMPTY_SECTIONS, TOP_EMPTY_SECTIONS, 64i32),
        Dimension::Nether | Dimension::End => (0usize, 0usize, 0i32),
    };
    let total_sections = bottom_empty + 16 + top_empty;
    let total_light_sections = total_sections + 2;

    let include_array_len = !version.uses_1_21_5_chunk_format();
    let include_fluid_count = version.uses_chunk_fluid_count();
    let direct_bits = direct_block_palette_bits(version);
    let heightmap_longs = compute_motion_blocking_heightmap(sections, y_offset, false);

    // Precompute 4x4x4 registered biome container values for this chunk column.
    let mut biome_cells_64 = [0i32; 64];
    for z4 in 0..4usize {
        for x4 in 0..4usize {
            let mapped = legacy_biome_to_registered_index(biomes_1_8[(z4 * 4) * 16 + (x4 * 4)]);
            for y4 in 0..4usize {
                biome_cells_64[(y4 << 4) | (z4 << 2) | x4] = mapped;
            }
        }
    }

    let present_non_air = sections
        .iter()
        .filter(|s| s.as_ref().is_some_and(|sec| sec.non_air_count > 0))
        .count();
    let mut data_w = PacketWriter::with_capacity(total_sections * 16 + present_non_air * 3072);
    let mut wire_ids = Vec::new();

    // Empty bottom sections (y = -64..-1 in Overworld; 0 sections in Nether/End)
    for _ in 0..bottom_empty {
        write_empty_modern_section_with_biomes(
            &mut data_w,
            &biome_cells_64,
            include_array_len,
            include_fluid_count,
        );
    }

    // 16 translated sections (y = 0..255)
    for (sec_y, sec_opt) in sections.iter().enumerate() {
        match sec_opt {
            None => write_empty_modern_section_with_biomes(
                &mut data_w,
                &biome_cells_64,
                include_array_len,
                include_fluid_count,
            ),
            Some(sec) if sec.non_air_count == 0 => write_empty_modern_section_with_biomes(
                &mut data_w,
                &biome_cells_64,
                include_array_len,
                include_fluid_count,
            ),
            Some(sec) => {
                data_w.write_i16(sec.non_air_count);
                if include_fluid_count {
                    data_w.write_i16(sec.fluid_count);
                }
                translate_section_blocks_into(
                    sections,
                    chunk_x,
                    chunk_z,
                    sec_y,
                    sec,
                    version,
                    block_overrides,
                    &mut wire_ids,
                );
                write_modern_paletted_container(
                    &mut data_w,
                    &wire_ids,
                    4,
                    8,
                    direct_bits,
                    include_array_len,
                );
                write_modern_paletted_container(
                    &mut data_w,
                    &biome_cells_64,
                    1,
                    3,
                    BIOME_DIRECT_BITS,
                    include_array_len,
                );
            }
        }
    }

    // Empty top sections (y = 256..319 in Overworld; 0 sections in Nether/End)
    for _ in 0..top_empty {
        write_empty_modern_section_with_biomes(
            &mut data_w,
            &biome_cells_64,
            include_array_len,
            include_fluid_count,
        );
    }

    // 1.18+ inline block entities: count + [(packed_xz: u8, y: i16, type_id: VarInt, tag)]
    let modern_bes = collect_1_18_plus_chunk_block_entities(
        chunk_x,
        chunk_z,
        sections,
        extra_block_entities,
        version,
    );

    let (per_sec_sky, below_zero_sky) = compute_propagated_sky_light(sections, has_sky_light);
    let mut sky_mask: u64 = 0;
    let mut block_mask: u64 = 0;
    let mut empty_sky_light_mask: u64 = 0;
    let mut empty_block_light_mask: u64 = 0;
    let mut sky_arrays: Vec<Cow<'_, [u8]>> = Vec::with_capacity(total_light_sections);
    let mut block_arrays: Vec<&[u8]> = Vec::with_capacity(16);

    for light_idx in 0..total_light_sections {
        if light_idx <= bottom_empty {
            // Bottom border (0) and any bottom empty sections (1..=bottom_empty)
            empty_block_light_mask |= 1u64 << light_idx;
            match &below_zero_sky {
                PropagatedSky::Empty => {
                    empty_sky_light_mask |= 1u64 << light_idx;
                }
                PropagatedSky::Full => {
                    sky_mask |= 1u64 << light_idx;
                    sky_arrays.push(Cow::Borrowed(&FULL_SKY_LIGHT));
                }
                PropagatedSky::Custom(arr) => {
                    sky_mask |= 1u64 << light_idx;
                    sky_arrays.push(arr.clone());
                }
            }
        } else if light_idx <= bottom_empty + 16 {
            let sec_idx = light_idx - 1 - bottom_empty;
            if let Some(sec) = &sections[sec_idx] {
                block_mask |= 1u64 << light_idx;
                block_arrays.push(sec.block_light);
            } else {
                empty_block_light_mask |= 1u64 << light_idx;
            }
            match &per_sec_sky[sec_idx] {
                PropagatedSky::Empty => {
                    empty_sky_light_mask |= 1u64 << light_idx;
                }
                PropagatedSky::Full => {
                    sky_mask |= 1u64 << light_idx;
                    sky_arrays.push(Cow::Borrowed(&FULL_SKY_LIGHT));
                }
                PropagatedSky::Custom(arr) => {
                    sky_mask |= 1u64 << light_idx;
                    sky_arrays.push(arr.clone());
                }
            }
        } else {
            // Top empty sections (if any) and top border (total_light_sections - 1)
            empty_block_light_mask |= 1u64 << light_idx;
            if has_sky_light {
                sky_mask |= 1u64 << light_idx;
                sky_arrays.push(Cow::Borrowed(&FULL_SKY_LIGHT));
            } else {
                empty_sky_light_mask |= 1u64 << light_idx;
            }
        }
    }

    let be_est: usize = modern_bes
        .iter()
        .map(|(_, _, _, tag)| 8 + tag.as_ref().map_or(1, Vec::len))
        .sum();
    let light_est = 64 + (sky_arrays.len() + block_arrays.len()) * 2052;
    let mut out = PacketWriter::with_capacity(400 + data_w.len() + be_est + light_est);
    out.write_i32(chunk_x);
    out.write_i32(chunk_z);

    if version.uses_1_21_5_chunk_format() {
        // 1.21.5+ prefixed heightmaps array: count, [type_id (4 = MOTION_BLOCKING), long_count, i64...]
        out.write_varint(1);
        out.write_varint(4);
        out.write_varint(heightmap_longs.len() as i32);
        for &l in &heightmap_longs {
            out.write_i64(l);
        }
    } else {
        let nbt = encode_heightmaps_nbt(version.uses_network_nbt(), &heightmap_longs);
        out.write_bytes(&nbt);
    }

    out.write_byte_array(data_w.as_slice());

    out.write_varint(modern_bes.len() as i32);
    for (packed_xz, y, type_id, tag) in &modern_bes {
        out.write_u8(*packed_xz);
        out.write_i16(*y);
        out.write_varint(*type_id);
        if let Some(bytes) = tag {
            out.write_bytes(bytes);
        } else {
            out.write_u8(0x00); // null TAG_End
        }
    }

    // Light data: total_light_sections = total_sections + 2 (26 for Overworld, 18 for Nether/End)
    if version.protocol <= 762 {
        out.write_bool(true); // trust_edges (removed in 1.20)
    }

    // sky_light_mask, block_light_mask, empty_sky_light_mask, empty_block_light_mask
    if version.protocol >= 777 {
        // 26.3+ (>= 777): light masks use `Types.BIT_SET` (VarInt byte_len + minimal little-endian bytes).
        write_byte_bitset(&mut out, sky_mask);
        write_byte_bitset(&mut out, block_mask);
        write_byte_bitset(&mut out, empty_sky_light_mask);
        write_byte_bitset(&mut out, empty_block_light_mask);
    } else {
        write_single_long_bitset(&mut out, sky_mask as i64);
        write_single_long_bitset(&mut out, block_mask as i64);
        write_single_long_bitset(&mut out, empty_sky_light_mask as i64);
        write_single_long_bitset(&mut out, empty_block_light_mask as i64);
    }

    out.write_varint(sky_arrays.len() as i32);
    for arr in &sky_arrays {
        out.write_byte_array(arr);
    }
    out.write_varint(block_arrays.len() as i32);
    for arr in block_arrays {
        out.write_byte_array(arr);
    }

    Ok(out.into_inner())
}

#[inline]
const fn direct_block_palette_bits(version: ProtocolVersion) -> u8 {
    if !version.uses_flattened_blocks() {
        13
    } else {
        let max_id = generated::max_block_state_id(version.protocol);
        (32 - max_id.leading_zeros()) as u8
    }
}

fn write_single_long_bitset(writer: &mut PacketWriter, bits: i64) {
    if bits == 0 {
        writer.write_varint(0);
    } else {
        writer.write_varint(1);
        writer.write_i64(bits);
    }
}

/// Encodes a `u64` mask matching Java `BitSet.valueOf(new long[]{bits}).toByteArray()`
/// prefixed with a `VarInt` byte length (`Types.BIT_SET`, used for `26.3+` light masks).
fn write_byte_bitset(writer: &mut PacketWriter, bits: u64) {
    if bits == 0 {
        writer.write_varint(0);
    } else {
        let le = bits.to_le_bytes();
        let byte_len = (64 - bits.leading_zeros() as usize).div_ceil(8);
        writer.write_byte_array(&le[..byte_len]);
    }
}

#[inline]
fn nibble_at(data: &[u8], idx: usize) -> u8 {
    let byte = data[idx >> 1];
    if (idx & 1) == 0 {
        byte & 0x0F
    } else {
        (byte >> 4) & 0x0F
    }
}

fn write_empty_modern_section_with_biomes(
    writer: &mut PacketWriter,
    biome_cells_64: &[i32; 64],
    include_array_len: bool,
    include_fluid_count: bool,
) {
    writer.write_i16(0); // non_air_count
    if include_fluid_count {
        writer.write_i16(0); // non_empty_fluid_count (26.1+ / protocol >= 775)
    }
    // Single-valued block palette: air (0)
    writer.write_u8(0);
    writer.write_varint(0);
    if include_array_len {
        writer.write_varint(0);
    }
    // Biome paletted container (single-valued when uniform)
    write_modern_paletted_container(
        writer,
        biome_cells_64,
        1,
        3,
        BIOME_DIRECT_BITS,
        include_array_len,
    );
}

fn write_modern_paletted_container(
    writer: &mut PacketWriter,
    values: &[i32],
    min_bits: u8,
    max_indirect_bits: u8,
    direct_bits: u8,
    include_array_len: bool,
) {
    let first = values[0];
    if values.iter().all(|&v| v == first) {
        writer.write_u8(0);
        writer.write_varint(first);
        if include_array_len {
            writer.write_varint(0);
        }
        return;
    }
    write_paletted_blocks(
        writer,
        values,
        min_bits,
        max_indirect_bits,
        direct_bits,
        false,
        include_array_len,
        false,
    );
}

fn write_all_air_legacy_paletted_blocks(writer: &mut PacketWriter) {
    // Matches `write_paletted_blocks(writer, &[0; 4096], 4, 8, _, _, true, _)`:
    // bits = 4, palette = [0] (air), 256 zero longs (2048 bytes).
    writer.write_u8(4);
    writer.write_varint(1);
    writer.write_varint(0);
    writer.write_varint(256);
    writer.write_bytes(&ZERO_2048);
}

trait PackableIndex: Copy {
    fn to_u64(self) -> u64;
}

impl PackableIndex for u16 {
    #[inline]
    fn to_u64(self) -> u64 {
        self as u64
    }
}

impl PackableIndex for i32 {
    #[inline]
    fn to_u64(self) -> u64 {
        self as u64
    }
}

fn write_packed_bits<T: PackableIndex>(
    writer: &mut PacketWriter,
    values: &[T],
    bits: u8,
    spanning: bool,
    include_array_len: bool,
) {
    let bits_usize = bits as usize;
    let mask = (1u64 << bits_usize) - 1;
    let len = if spanning {
        (values.len() * bits_usize).div_ceil(64)
    } else {
        let per_long = 64 / bits_usize;
        values.len().div_ceil(per_long)
    };
    if include_array_len {
        writer.write_varint(len as i32);
    }

    let mut stack_buf = [0u64; 1024];
    let mut heap_buf;
    let longs: &mut [u64] = if len <= stack_buf.len() {
        &mut stack_buf[..len]
    } else {
        heap_buf = vec![0u64; len];
        &mut heap_buf
    };

    if spanning {
        for (i, &val) in values.iter().enumerate() {
            let bit_idx = i * bits_usize;
            let long_idx = bit_idx / 64;
            let offset = bit_idx % 64;
            let v = val.to_u64() & mask;
            longs[long_idx] |= v << offset;
            if offset + bits_usize > 64 {
                longs[long_idx + 1] |= v >> (64 - offset);
            }
        }
    } else {
        let per_long = 64 / bits_usize;
        for (i, &val) in values.iter().enumerate() {
            let long_idx = i / per_long;
            let offset = (i % per_long) * bits_usize;
            let v = val.to_u64() & mask;
            longs[long_idx] |= v << offset;
        }
    }

    for &l in longs.iter() {
        writer.write_u64(l);
    }
}

#[allow(clippy::too_many_arguments)]
fn write_paletted_blocks(
    writer: &mut PacketWriter,
    values: &[i32],
    min_bits: u8,
    max_indirect_bits: u8,
    direct_bits: u8,
    spanning: bool,
    include_array_len: bool,
    write_direct_empty_palette: bool,
) {
    let max_palette = 1usize << max_indirect_bits;

    // Fast zero-alloc stack path for standard Minecraft sections (<= 4096 values, <= 256 palette entries).
    if max_palette <= 256 && values.len() <= 4096 {
        let mut palette = [0i32; 256];
        let mut palette_len = 0usize;
        let mut indices = [0u16; 4096];
        let mut use_direct = false;

        if max_palette <= 16 {
            // Small indirect palette (e.g. 4x4x4 biomes with max 8 entries): linear scan in 1 cache line.
            for (i, &v) in values.iter().enumerate() {
                if let Some(pos) = palette[..palette_len].iter().position(|&p| p == v) {
                    indices[i] = pos as u16;
                } else {
                    if palette_len >= max_palette {
                        use_direct = true;
                        break;
                    }
                    let pos = palette_len as u16;
                    palette[palette_len] = v;
                    palette_len += 1;
                    indices[i] = pos;
                }
            }
        } else {
            // O(1) stack-allocated open-addressed hash table (512 slots -> load factor <= 0.5).
            const EMPTY_KEY: i32 = i32::MIN;
            const TABLE_SIZE: usize = 512;
            const TABLE_MASK: usize = TABLE_SIZE - 1;
            let mut table = [(EMPTY_KEY, 0u16); TABLE_SIZE];

            for (i, &v) in values.iter().enumerate() {
                let idx = if v == EMPTY_KEY {
                    if let Some(pos) = palette[..palette_len].iter().position(|&p| p == v) {
                        pos as u16
                    } else {
                        if palette_len >= max_palette {
                            use_direct = true;
                            break;
                        }
                        let pos = palette_len as u16;
                        palette[palette_len] = v;
                        palette_len += 1;
                        pos
                    }
                } else {
                    let mut slot = ((v as u32).wrapping_mul(0x9E37_79B1) >> 23) as usize;
                    loop {
                        let entry = table[slot];
                        if entry.0 == v {
                            break entry.1;
                        }
                        if entry.0 == EMPTY_KEY {
                            if palette_len >= max_palette {
                                use_direct = true;
                                break 0;
                            }
                            let pos = palette_len as u16;
                            palette[palette_len] = v;
                            palette_len += 1;
                            table[slot] = (v, pos);
                            break pos;
                        }
                        slot = (slot + 1) & TABLE_MASK;
                    }
                };
                if use_direct {
                    break;
                }
                indices[i] = idx;
            }
        }

        if use_direct {
            writer.write_u8(direct_bits);
            if write_direct_empty_palette {
                // 1.9-1.12.2 writes palette_len = 0 for global/direct palette; 1.13+ omits it
                writer.write_varint(0);
            }
            write_packed_bits(writer, values, direct_bits, spanning, include_array_len);
        } else {
            let mut bits = min_bits;
            while (1usize << bits) < palette_len.max(1) {
                bits += 1;
            }
            writer.write_u8(bits);
            writer.write_varint(palette_len as i32);
            for &entry in &palette[..palette_len] {
                writer.write_varint(entry);
            }
            write_packed_bits(
                writer,
                &indices[..values.len()],
                bits,
                spanning,
                include_array_len,
            );
        }
        return;
    }

    // Defensive fallback for non-standard callers with max_palette > 256 or values.len() > 4096.
    let mut palette: Vec<i32> = Vec::new();
    let mut indices = Vec::with_capacity(values.len());
    let mut use_direct = false;

    for &v in values {
        if let Some(pos) = palette.iter().position(|&p| p == v) {
            indices.push(pos as i32);
        } else {
            palette.push(v);
            if palette.len() > max_palette {
                use_direct = true;
                break;
            }
            indices.push((palette.len() - 1) as i32);
        }
    }

    if use_direct {
        writer.write_u8(direct_bits);
        if write_direct_empty_palette {
            writer.write_varint(0);
        }
        write_packed_bits(writer, values, direct_bits, spanning, include_array_len);
    } else {
        let mut bits = min_bits;
        while (1usize << bits) < palette.len().max(1) {
            bits += 1;
        }
        writer.write_u8(bits);
        writer.write_varint(palette.len() as i32);
        for &entry in &palette {
            writer.write_varint(entry);
        }
        write_packed_bits(writer, &indices, bits, spanning, include_array_len);
    }
}

fn pack_bits(values: &[i32], bits: u8, spanning: bool) -> Vec<u64> {
    let bits = bits as usize;
    let mask = (1u64 << bits) - 1;
    if spanning {
        let total_bits = values.len() * bits;
        let len = total_bits.div_ceil(64);
        let mut longs = vec![0u64; len];
        for (i, &val) in values.iter().enumerate() {
            let bit_idx = i * bits;
            let long_idx = bit_idx / 64;
            let offset = bit_idx % 64;
            let v = (val as u64) & mask;
            longs[long_idx] |= v << offset;
            if offset + bits > 64 {
                longs[long_idx + 1] |= v >> (64 - offset);
            }
        }
        longs
    } else {
        let per_long = 64 / bits;
        let len = values.len().div_ceil(per_long);
        let mut longs = vec![0u64; len];
        for (i, &val) in values.iter().enumerate() {
            let long_idx = i / per_long;
            let offset = (i % per_long) * bits;
            let v = (val as u64) & mask;
            longs[long_idx] |= v << offset;
        }
        longs
    }
}

// ===========================================================================
// Heightmap & Neighbor-Aware Block State Translation (1.13+ / >= 393)
// ===========================================================================

/// Returns `true` if a 1.8.9 block ID counts toward the `MOTION_BLOCKING` heightmap
/// (fluids `8..=11` and solid/motion-blocking blocks; excludes air and pass-through blocks).
#[inline]
const fn is_motion_blocking_1_8(block_id: u16) -> bool {
    !matches!(
        block_id,
        0 | 6
            | 27
            | 28
            | 31
            | 32
            | 37
            | 38
            | 39
            | 40
            | 50
            | 51
            | 55
            | 59
            | 63
            | 65
            | 66
            | 68
            | 69
            | 70
            | 72
            | 75
            | 76
            | 77
            | 83
            | 90
            | 104
            | 105
            | 106
            | 115
            | 119
            | 131
            | 132
            | 140
            | 141
            | 142
            | 143
            | 147
            | 148
            | 157
            | 171
            | 175
            | 176
            | 177
    )
}

fn compute_motion_blocking_heightmap(
    sections: &[Option<ParsedSection<'_>>; 16],
    y_offset: i32,
    spanning: bool,
) -> Vec<i64> {
    let mut heights = [0i32; 256];
    let has_any_non_air = sections
        .iter()
        .flatten()
        .any(|sec| sec.non_air_count > 0);
    if has_any_non_air {
        for z in 0..16 {
            for x in 0..16 {
                let mut max_h = 0i32;
                for (sec_y, sec_opt) in sections.iter().enumerate().rev() {
                    let Some(sec) = sec_opt else {
                        continue;
                    };
                    let SectionStates::Dense(states) = &sec.states else {
                        continue;
                    };
                    let mut found = false;
                    for y in (0..16).rev() {
                        let idx = (y << 8) | (z << 4) | x;
                        if is_motion_blocking_1_8(states[idx].block_id()) {
                            max_h = (sec_y as i32) * 16 + (y as i32) + 1 + y_offset;
                            found = true;
                            break;
                        }
                    }
                    if found {
                        break;
                    }
                }
                heights[z * 16 + x] = max_h;
            }
        }
    }
    // 9 bits per column (0..=384)
    pack_bits(&heights, 9, spanning)
        .into_iter()
        .map(|u| u as i64)
        .collect()
}

/// Fast-path predicate: returns `true` only for 1.8.9 blocks whose modern `1.13+` block state
/// depends on neighboring blocks within the chunk.
#[inline]
const fn is_neighbor_dependent_1_8(state: BlockState) -> bool {
    let id = state.block_id();
    blocks::is_door(id)
        || blocks::is_horizontal_connectable(id)
        || blocks::is_wall(id)
        || blocks::is_chest(id)
        || blocks::is_stairs(id)
        || blocks::is_fence_gate(id)
        || id == 2
        || id == 51
        || id == 55
        || id == 110
        || id == 132
        || (id == 3 && state.metadata() == 2)
        || id == 106
        || (id == 175 && (state.metadata() & 0x08) != 0)
}

#[derive(Default)]
struct ChunkBlockOverrides {
    potted: HashMap<(i32, i32, i32), i32>,
    bed_colors: HashMap<(i32, i32, i32), u8>,
    banner_colors: HashMap<(i32, i32, i32), u8>,
    skulls: HashMap<(i32, i32, i32), (u8, u8)>,
}

impl ChunkBlockOverrides {
    fn is_empty(&self) -> bool {
        self.potted.is_empty()
            && self.bed_colors.is_empty()
            && self.banner_colors.is_empty()
            && self.skulls.is_empty()
    }
}

/// Translates all 4096 block states in `sec` (at vertical section `sec_y`) into `wire_ids`,
/// performing neighbor-connection and block-entity state resolution (potted plants, colored beds,
/// colored banners, and skull types/rotations) for `1.13+` (`>= 393`) while keeping non-connected
/// blocks on the O(1) direct table lookup path.
#[allow(clippy::too_many_arguments)]
fn translate_section_blocks_into(
    sections: &[Option<ParsedSection<'_>>; 16],
    chunk_x: i32,
    chunk_z: i32,
    sec_y: usize,
    sec: &ParsedSection<'_>,
    version: ProtocolVersion,
    overrides: &ChunkBlockOverrides,
    wire_ids: &mut Vec<i32>,
) {
    wire_ids.clear();
    if wire_ids.capacity() < 4096 {
        wire_ids.reserve(4096 - wire_ids.len());
    }
    let SectionStates::Dense(states) = &sec.states else {
        wire_ids.resize(4096, 0);
        return;
    };
    if !version.uses_flattened_blocks() {
        for &st in states {
            wire_ids.push(translate_block_state(st, version));
        }
        return;
    }

    let base_x = chunk_x.wrapping_mul(16);
    let base_y = (sec_y as i32) * 16;
    let base_z = chunk_z.wrapping_mul(16);
    let has_overrides = !overrides.is_empty();
    for (idx, &st) in states.iter().enumerate() {
        if has_overrides {
            let bid = st.block_id();
            if matches!(bid, 26 | 140 | 144 | 176 | 177) {
                let x = (idx & 0x0F) as i32;
                let z = ((idx >> 4) & 0x0F) as i32;
                let wy = base_y + ((idx >> 8) as i32);
                let pos = (base_x.wrapping_add(x), wy, base_z.wrapping_add(z));
                match bid {
                    140 => {
                        if let Some(&potted_id) = overrides.potted.get(&pos) {
                            wire_ids.push(potted_id);
                            continue;
                        }
                    }
                    26 => {
                        if let Some(&color) = overrides.bed_colors.get(&pos) {
                            wire_ids.push(blocks::translate_colored_bed(
                                color,
                                st.metadata(),
                                version,
                            ));
                            continue;
                        }
                    }
                    176 | 177 => {
                        if let Some(&color) = overrides.banner_colors.get(&pos) {
                            wire_ids.push(blocks::translate_colored_banner(
                                bid,
                                st.metadata(),
                                color,
                                version,
                            ));
                            continue;
                        }
                    }
                    144 => {
                        if let Some(&(skull_type, rot)) = overrides.skulls.get(&pos) {
                            wire_ids.push(blocks::translate_skull_state(
                                st.metadata(),
                                skull_type,
                                rot,
                                version,
                            ));
                            continue;
                        }
                    }
                    _ => {}
                }
            }
        }
        if !is_neighbor_dependent_1_8(st) {
            wire_ids.push(translate_block_state(st, version));
        } else {
            let x = (idx & 0x0F) as i32;
            let z = ((idx >> 4) & 0x0F) as i32;
            let wy = base_y + ((idx >> 8) as i32);
            wire_ids.push(resolve_neighbor_block_state(sections, x, wy, z, st, version));
        }
    }
}

#[inline]
fn block_at(
    sections: &[Option<ParsedSection<'_>>; 16],
    x: i32,
    wy: i32,
    z: i32,
) -> Option<BlockState> {
    if !(0..16).contains(&x) || !(0..256).contains(&wy) || !(0..16).contains(&z) {
        return None;
    }
    let sec_y = (wy >> 4) as usize;
    let ly = (wy & 15) as usize;
    let idx = (ly << 8) | ((z as usize) << 4) | (x as usize);
    Some(
        sections[sec_y]
            .as_ref()
            .map_or(BlockState::AIR, |s| s.states.get(idx)),
    )
}

#[inline]
const fn is_full_opaque_cube_1_8(block_id: u16) -> bool {
    matches!(
        block_id,
        1..=5
            | 7
            | 12..=17
            | 19
            | 21..=25
            | 35
            | 41..=43
            | 45..=49
            | 56..=58
            | 61..=62
            | 73..=74
            | 80
            | 82
            | 84
            | 87..=89
            | 97..=100
            | 110
            | 112
            | 121
            | 123..=125
            | 129
            | 133
            | 137
            | 152..=153
            | 155
            | 158..=159
            | 162
            | 168..=170
            | 172..=174
            | 179
            | 181
    )
}

#[inline]
const fn fence_gate_connects_along_axis(gate_meta: u8, axis_ns: bool) -> bool {
    // 1.8.9 fence gate facing: 0=South, 2=North -> spans E-W (connects E/W);
    //                          1=West,  3=East  -> spans N-S (connects N/S).
    ((gate_meta & 0x01) != 0) == axis_ns
}

#[inline]
const fn horizontal_block_connects_to(self_id: u16, neighbor: BlockState, axis_ns: bool) -> bool {
    let nid = neighbor.block_id();
    match self_id {
        // Wooden fences connect to wooden fences, perpendicular fence gates, and full solid blocks
        85 | 188..=192 => {
            matches!(nid, 85 | 188..=192)
                || (blocks::is_fence_gate(nid)
                    && fence_gate_connects_along_axis(neighbor.metadata(), axis_ns))
                || is_full_opaque_cube_1_8(nid)
        }
        // Nether brick fence connects to nether brick fence, perpendicular fence gates, and full solid blocks
        113 => {
            nid == 113
                || (blocks::is_fence_gate(nid)
                    && fence_gate_connects_along_axis(neighbor.metadata(), axis_ns))
                || is_full_opaque_cube_1_8(nid)
        }
        // Iron bars, glass pane, stained glass panes connect to each other, glass/stained glass, walls, and full solid blocks
        101 | 102 | 160 => {
            matches!(nid, 20 | 95 | 101 | 102 | 139 | 160) || is_full_opaque_cube_1_8(nid)
        }
        _ => false,
    }
}

#[inline]
const fn wall_connects_to(neighbor: BlockState, axis_ns: bool) -> bool {
    let nid = neighbor.block_id();
    matches!(nid, 101 | 102 | 139 | 160)
        || (blocks::is_fence_gate(nid)
            && fence_gate_connects_along_axis(neighbor.metadata(), axis_ns))
        || is_full_opaque_cube_1_8(nid)
}

#[inline]
const fn dir_offset(dir: HorizontalFacing) -> (i32, i32) {
    match dir {
        HorizontalFacing::North => (0, -1),
        HorizontalFacing::South => (0, 1),
        HorizontalFacing::West => (-1, 0),
        HorizontalFacing::East => (1, 0),
    }
}

#[inline]
const fn dir_cw(dir: HorizontalFacing) -> HorizontalFacing {
    match dir {
        HorizontalFacing::North => HorizontalFacing::East,
        HorizontalFacing::East => HorizontalFacing::South,
        HorizontalFacing::South => HorizontalFacing::West,
        HorizontalFacing::West => HorizontalFacing::North,
    }
}

#[inline]
const fn dir_ccw(dir: HorizontalFacing) -> HorizontalFacing {
    match dir {
        HorizontalFacing::North => HorizontalFacing::West,
        HorizontalFacing::West => HorizontalFacing::South,
        HorizontalFacing::South => HorizontalFacing::East,
        HorizontalFacing::East => HorizontalFacing::North,
    }
}

#[inline]
const fn dir_opposite(dir: HorizontalFacing) -> HorizontalFacing {
    match dir {
        HorizontalFacing::North => HorizontalFacing::South,
        HorizontalFacing::South => HorizontalFacing::North,
        HorizontalFacing::West => HorizontalFacing::East,
        HorizontalFacing::East => HorizontalFacing::West,
    }
}

#[inline]
const fn dir_same_axis(a: HorizontalFacing, b: HorizontalFacing) -> bool {
    matches!(
        (a, b),
        (
            HorizontalFacing::North | HorizontalFacing::South,
            HorizontalFacing::North | HorizontalFacing::South
        ) | (
            HorizontalFacing::East | HorizontalFacing::West,
            HorizontalFacing::East | HorizontalFacing::West
        )
    )
}

#[inline]
const fn chest_facing_1_8(meta: u8) -> HorizontalFacing {
    match meta {
        3 => HorizontalFacing::South,
        4 => HorizontalFacing::West,
        5 => HorizontalFacing::East,
        _ => HorizontalFacing::North,
    }
}

#[inline]
const fn stair_facing_and_half_1_8(meta: u8) -> (HorizontalFacing, StairHalf) {
    let facing = match meta & 0x03 {
        0 => HorizontalFacing::East,
        1 => HorizontalFacing::West,
        2 => HorizontalFacing::South,
        _ => HorizontalFacing::North,
    };
    let half = if (meta & 0x04) != 0 {
        StairHalf::Top
    } else {
        StairHalf::Bottom
    };
    (facing, half)
}

fn resolve_neighbor_block_state(
    sections: &[Option<ParsedSection<'_>>; 16],
    x: i32,
    wy: i32,
    z: i32,
    st: BlockState,
    version: ProtocolVersion,
) -> i32 {
    let id = st.block_id();
    let meta = st.metadata();

    // 1. Doors (64, 71, 193..=197): merge lower + upper halves
    if blocks::is_door(id) {
        let is_upper = (meta & 0x08) != 0;
        let (lower_meta, upper_meta) = if is_upper {
            let lower = block_at(sections, x, wy - 1, z)
                .filter(|b| b.block_id() == id && (b.metadata() & 0x08) == 0)
                .map_or(0x00, BlockState::metadata);
            (lower, meta)
        } else {
            let upper = block_at(sections, x, wy + 1, z)
                .filter(|b| b.block_id() == id && (b.metadata() & 0x08) != 0)
                .map_or(0x08, BlockState::metadata);
            (meta, upper)
        };
        if let Some(wire) = blocks::translate_door_pair(id, lower_meta, upper_meta, is_upper, version)
        {
            return wire;
        }
    }

    // 2. Fences, iron bars, glass pane, stained glass panes
    if blocks::is_horizontal_connectable(id) {
        let north = block_at(sections, x, wy, z - 1)
            .is_some_and(|n| horizontal_block_connects_to(id, n, true));
        let east = block_at(sections, x + 1, wy, z)
            .is_some_and(|n| horizontal_block_connects_to(id, n, false));
        let south = block_at(sections, x, wy, z + 1)
            .is_some_and(|n| horizontal_block_connects_to(id, n, true));
        let west = block_at(sections, x - 1, wy, z)
            .is_some_and(|n| horizontal_block_connects_to(id, n, false));
        if let Some(wire) =
            blocks::translate_connected_horizontal_block(st, north, east, south, west, version)
        {
            return wire;
        }
    }

    // 3. Cobblestone & mossy cobblestone walls (139)
    if blocks::is_wall(id) {
        let conn_n = block_at(sections, x, wy, z - 1).is_some_and(|n| wall_connects_to(n, true));
        let conn_e = block_at(sections, x + 1, wy, z).is_some_and(|n| wall_connects_to(n, false));
        let conn_s = block_at(sections, x, wy, z + 1).is_some_and(|n| wall_connects_to(n, true));
        let conn_w = block_at(sections, x - 1, wy, z).is_some_and(|n| wall_connects_to(n, false));

        let above = block_at(sections, x, wy + 1, z).unwrap_or(BlockState::AIR);
        let above_solid = is_full_opaque_cube_1_8(above.block_id());
        let above_is_wall = blocks::is_wall(above.block_id());

        let side = |connected: bool, dx: i32, dz: i32, axis_ns: bool| -> WallSide {
            if !connected {
                return WallSide::None;
            }
            if above_solid {
                return WallSide::Tall;
            }
            if above_is_wall
                && block_at(sections, x + dx, wy + 1, z + dz)
                    .is_some_and(|n| wall_connects_to(n, axis_ns))
            {
                return WallSide::Tall;
            }
            WallSide::Low
        };

        let north = side(conn_n, 0, -1, true);
        let east = side(conn_e, 1, 0, false);
        let south = side(conn_s, 0, 1, true);
        let west = side(conn_w, -1, 0, false);

        let straight_line = (north == south
            && north != WallSide::None
            && east == WallSide::None
            && west == WallSide::None)
            || (east == west
                && east != WallSide::None
                && north == WallSide::None
                && south == WallSide::None);
        let above_forces_post = matches!(
            above.block_id(),
            50 | 63
                | 70
                | 72
                | 75
                | 76
                | 85
                | 101
                | 102
                | 113
                | 140
                | 144
                | 147
                | 148
                | 160
                | 176
                | 188..=192
        ) || (above_is_wall && {
            let an =
                block_at(sections, x, wy + 1, z - 1).is_some_and(|n| wall_connects_to(n, true));
            let ae =
                block_at(sections, x + 1, wy + 1, z).is_some_and(|n| wall_connects_to(n, false));
            let as_ =
                block_at(sections, x, wy + 1, z + 1).is_some_and(|n| wall_connects_to(n, true));
            let aw =
                block_at(sections, x - 1, wy + 1, z).is_some_and(|n| wall_connects_to(n, false));
            let above_straight = (an && as_ && !ae && !aw) || (ae && aw && !an && !as_);
            !above_straight
        });
        let up = !straight_line || above_forces_post;

        if let Some(wire) = blocks::translate_connected_wall(st, north, east, south, west, up, version)
        {
            return wire;
        }
    }

    // 4. Double chests (54, 146)
    if blocks::is_chest(id) {
        let facing = chest_facing_1_8(meta);
        let (cw_dx, cw_dz) = dir_offset(dir_cw(facing));
        let (ccw_dx, ccw_dz) = dir_offset(dir_ccw(facing));
        let matches_partner = |nb: Option<BlockState>| {
            nb.is_some_and(|b| b.block_id() == id && chest_facing_1_8(b.metadata()) == facing)
        };
        let chest_type = if matches_partner(block_at(sections, x + cw_dx, wy, z + cw_dz)) {
            ChestType::Left
        } else if matches_partner(block_at(sections, x + ccw_dx, wy, z + ccw_dz)) {
            ChestType::Right
        } else {
            ChestType::Single
        };
        if let Some(wire) = blocks::translate_connected_chest(st, chest_type, version) {
            return wire;
        }
    }

    // 5. Stairs (inner / outer / straight corners)
    if blocks::is_stairs(id) {
        let (facing, half) = stair_facing_and_half_1_8(meta);
        let can_take_shape = |check_dir: HorizontalFacing| -> bool {
            let (dx, dz) = dir_offset(check_dir);
            match block_at(sections, x + dx, wy, z + dz) {
                Some(nb) if blocks::is_stairs(nb.block_id()) => {
                    let (nf, nh) = stair_facing_and_half_1_8(nb.metadata());
                    nf != facing || nh != half
                }
                _ => true,
            }
        };

        let mut shape = StairShape::Straight;
        let (fdx, fdz) = dir_offset(facing);
        if let Some(front) = block_at(sections, x + fdx, wy, z + fdz) {
            if blocks::is_stairs(front.block_id()) {
                let (nf, nh) = stair_facing_and_half_1_8(front.metadata());
                if nh == half && !dir_same_axis(nf, facing) && can_take_shape(dir_opposite(nf)) {
                    shape = if nf == dir_ccw(facing) {
                        StairShape::OuterLeft
                    } else {
                        StairShape::OuterRight
                    };
                }
            }
        }
        if shape == StairShape::Straight {
            let (bdx, bdz) = dir_offset(dir_opposite(facing));
            if let Some(back) = block_at(sections, x + bdx, wy, z + bdz) {
                if blocks::is_stairs(back.block_id()) {
                    let (nf, nh) = stair_facing_and_half_1_8(back.metadata());
                    if nh == half && !dir_same_axis(nf, facing) && can_take_shape(nf) {
                        shape = if nf == dir_ccw(facing) {
                            StairShape::InnerLeft
                        } else {
                            StairShape::InnerRight
                        };
                    }
                }
            }
        }
        if let Some(wire) = blocks::translate_connected_stairs(st, shape, version) {
            return wire;
        }
    }

    // 6. Fence gates (107, 183..=187): in_wall if adjacent perpendicular block is a wall (139)
    if blocks::is_fence_gate(id) {
        let axis_ns = (meta & 0x01) != 0;
        let (side1, side2) = if axis_ns {
            (
                block_at(sections, x, wy, z - 1),
                block_at(sections, x, wy, z + 1),
            )
        } else {
            (
                block_at(sections, x - 1, wy, z),
                block_at(sections, x + 1, wy, z),
            )
        };
        let in_wall = side1.is_some_and(|b| blocks::is_wall(b.block_id()))
            || side2.is_some_and(|b| blocks::is_wall(b.block_id()));
        if let Some(wire) = blocks::translate_connected_fence_gate(st, in_wall, version) {
            return wire;
        }
    }

    // 7. Snowy grass_block (2), podzol (3:2), mycelium (110)
    if id == 2 || id == 110 || (id == 3 && meta == 2) {
        let snowy = block_at(sections, x, wy + 1, z)
            .is_some_and(|above| matches!(above.block_id(), 78 | 80));
        if let Some(wire) = blocks::translate_connected_snowy(st, snowy, version) {
            return wire;
        }
    }

    // 8. Vines (106): ceiling attachment (`up=true` when solid cube directly above)
    if id == 106 {
        let up = block_at(sections, x, wy + 1, z)
            .is_some_and(|above| is_full_opaque_cube_1_8(above.block_id()));
        if let Some(wire) = blocks::translate_connected_vine(st, up, version) {
            return wire;
        }
    }

    // 9. Double plants upper half (175:8..15): copy species from lower half directly below
    if id == 175 && (meta & 0x08) != 0 {
        if let Some(lower) = block_at(sections, x, wy - 1, z) {
            if lower.block_id() == 175 && (lower.metadata() & 0x08) == 0 {
                return translate_block_state(lower, version) - 1;
            }
        }
    }

    // 10. Fire (51): side/ceiling attachments when not resting on a solid block below
    if id == 51 {
        let solid_below = block_at(sections, x, wy - 1, z)
            .is_some_and(|b| is_full_opaque_cube_1_8(b.block_id()));
        let (north, east, south, west, up) = if solid_below {
            (false, false, false, false, false)
        } else {
            (
                block_at(sections, x, wy, z - 1).is_some_and(|b| is_full_opaque_cube_1_8(b.block_id())),
                block_at(sections, x + 1, wy, z).is_some_and(|b| is_full_opaque_cube_1_8(b.block_id())),
                block_at(sections, x, wy, z + 1).is_some_and(|b| is_full_opaque_cube_1_8(b.block_id())),
                block_at(sections, x - 1, wy, z).is_some_and(|b| is_full_opaque_cube_1_8(b.block_id())),
                block_at(sections, x, wy + 1, z).is_some_and(|b| is_full_opaque_cube_1_8(b.block_id())),
            )
        };
        return generated::fire_state(version.protocol, meta, north, east, south, west, up) as i32;
    }

    // 11. Redstone wire (55): cardinal side / step-up connections
    if id == 55 {
        let above_solid = block_at(sections, x, wy + 1, z)
            .is_some_and(|b| is_full_opaque_cube_1_8(b.block_id()));
        let wire_dir = |dx: i32, dz: i32| -> WireConnection {
            let nb = block_at(sections, x + dx, wy, z + dz).unwrap_or(BlockState::AIR);
            let nb_solid = is_full_opaque_cube_1_8(nb.block_id());
            if nb_solid
                && !above_solid
                && block_at(sections, x + dx, wy + 1, z + dz)
                    .is_some_and(|b| b.block_id() == 55)
            {
                WireConnection::Up
            } else if is_redstone_connectable_1_8(nb.block_id())
                || (!nb_solid
                    && block_at(sections, x + dx, wy - 1, z + dz)
                        .is_some_and(|b| b.block_id() == 55))
            {
                WireConnection::Side
            } else {
                WireConnection::None
            }
        };
        let north = wire_dir(0, -1);
        let east = wire_dir(1, 0);
        let south = wire_dir(0, 1);
        let west = wire_dir(-1, 0);
        return generated::redstone_wire_state(version.protocol, north, east, south, west, meta)
            as i32;
    }

    // 12. Tripwire (132): NESW connections to adjacent tripwire (132) or facing tripwire_hook (131)
    if id == 132 {
        let powered = (meta & 0x01) != 0;
        let attached = (meta & 0x04) != 0;
        let disarmed = (meta & 0x08) != 0;
        // 1.8.9 tripwire hook facing: 0=South (+Z), 1=West (-X), 2=North (-Z), 3=East (+X).
        // A hook only connects to a tripwire if the hook faces TOWARD that tripwire.
        let connects = |dx: i32, dz: i32, required_hook_facing: u8| {
            block_at(sections, x + dx, wy, z + dz).is_some_and(|b| match b.block_id() {
                132 => true,
                131 => (b.metadata() & 0x03) == required_hook_facing,
                _ => false,
            })
        };
        return generated::tripwire_state(
            version.protocol,
            attached,
            disarmed,
            connects(0, -1, 0), // north neighbor hook faces south
            connects(1, 0, 1),  // east neighbor hook faces west
            connects(0, 1, 2),  // south neighbor hook faces north
            connects(-1, 0, 3), // west neighbor hook faces east
            powered,
        ) as i32;
    }

    translate_block_state(st, version)
}

#[inline]
const fn is_redstone_connectable_1_8(block_id: u16) -> bool {
    matches!(
        block_id,
        28 | 55 | 69 | 70 | 72 | 75 | 76 | 77 | 93 | 94 | 131 | 143 | 146 | 147 | 148 | 149 | 150 | 151 | 152 | 178
    )
}

// ===========================================================================
// Block Entity Synthesis, Merging & Version-Specific NBT Conversion
// ===========================================================================

/// Normalizes a 1.8.9 PascalCase or modern `minecraft:*` block entity ID to its canonical
/// Mojang short name (e.g., `"Skull"` / `"minecraft:skull"` -> `"skull"`).
pub(crate) fn canonical_block_entity_name(id: &str) -> Option<&'static str> {
    let clean = id.strip_prefix("minecraft:").unwrap_or(id);
    match clean {
        "Furnace" | "furnace" => Some("furnace"),
        "Chest" | "chest" => Some("chest"),
        "TrappedChest" | "trapped_chest" => Some("trapped_chest"),
        "EnderChest" | "ender_chest" => Some("ender_chest"),
        "RecordPlayer" | "jukebox" => Some("jukebox"),
        "Trap" | "dispenser" => Some("dispenser"),
        "Dropper" | "dropper" => Some("dropper"),
        "Sign" | "sign" => Some("sign"),
        "MobSpawner" | "mob_spawner" => Some("mob_spawner"),
        "Piston" | "piston" => Some("piston"),
        "Cauldron" | "brewing_stand" => Some("brewing_stand"),
        "EnchantTable" | "enchanting_table" => Some("enchanting_table"),
        "Airportal" | "end_portal" => Some("end_portal"),
        "Beacon" | "beacon" => Some("beacon"),
        "Skull" | "skull" => Some("skull"),
        "DLDetector" | "daylight_detector" => Some("daylight_detector"),
        "Hopper" | "hopper" => Some("hopper"),
        "Comparator" | "comparator" => Some("comparator"),
        "Banner" | "banner" => Some("banner"),
        "Structure" | "structure_block" => Some("structure_block"),
        "EndGateway" | "end_gateway" => Some("end_gateway"),
        "Control" | "command_block" => Some("command_block"),
        "ShulkerBox" | "shulker_box" => Some("shulker_box"),
        "Bed" | "bed" => Some("bed"),
        "FlowerPot" | "flower_pot" => Some("flower_pot"),
        _ => None,
    }
}

/// Converts a canonical short block entity name to its 1.8.9–1.10.2 PascalCase ID.
pub(crate) const fn legacy_block_entity_id(canonical: &str) -> &'static str {
    match canonical.as_bytes() {
        b"furnace" => "Furnace",
        b"chest" | b"trapped_chest" => "Chest",
        b"ender_chest" => "EnderChest",
        b"jukebox" => "RecordPlayer",
        b"dispenser" => "Trap",
        b"dropper" => "Dropper",
        b"sign" => "Sign",
        b"mob_spawner" => "MobSpawner",
        b"piston" => "Piston",
        b"brewing_stand" => "Cauldron",
        b"enchanting_table" => "EnchantTable",
        b"end_portal" => "Airportal",
        b"beacon" => "Beacon",
        b"skull" => "Skull",
        b"daylight_detector" => "DLDetector",
        b"hopper" => "Hopper",
        b"comparator" => "Comparator",
        b"banner" => "Banner",
        b"structure_block" => "Structure",
        b"end_gateway" => "EndGateway",
        b"command_block" => "Control",
        b"shulker_box" => "ShulkerBox",
        b"bed" => "Bed",
        b"flower_pot" => "FlowerPot",
        _ => "Chest",
    }
}

/// Maps a canonical block entity short name to its `1.8.9–1.9.2` `UpdateBlockEntity` action byte
/// (returns `None` for signs, which use `UpdateSign` on `< 110`, and non-synced containers).
pub(crate) fn block_entity_name_to_1_8_action(canonical: &str) -> Option<u8> {
    match canonical {
        "mob_spawner" => Some(1),
        "command_block" => Some(2),
        "beacon" => Some(3),
        "skull" => Some(4),
        "flower_pot" => Some(5),
        "banner" => Some(6),
        "structure_block" => Some(7),
        "end_gateway" => Some(8),
        "shulker_box" => Some(10),
        "bed" => Some(11),
        _ => None,
    }
}

/// Maps a 1.8.9 block ID that has a client-rendered block entity on `1.13+` to its canonical name.
#[inline]
const fn rendered_be_block_id_to_name(block_id: u16) -> Option<&'static str> {
    match block_id {
        26 => Some("bed"),
        54 => Some("chest"),
        146 => Some("trapped_chest"),
        130 => Some("ender_chest"),
        63 | 68 => Some("sign"),
        144 => Some("skull"),
        176 | 177 => Some("banner"),
        138 => Some("beacon"),
        52 => Some("mob_spawner"),
        116 => Some("enchanting_table"),
        119 => Some("end_portal"),
        _ => None,
    }
}

/// Parses a standard Named NBT root compound (`0x0A ... 0x00`) into its top-level entries.
pub(crate) fn parse_named_nbt_entries(bytes: &[u8]) -> Option<Vec<(String, NbtValue)>> {
    if bytes.is_empty() || bytes[0] != 0x0A {
        return None;
    }
    let mut r = PacketReader::new(bytes);
    let _tag = r.read_u8().ok()?;
    let name_len = r.read_u16().ok()? as usize;
    let _ = r.read_bytes(name_len).ok()?;
    read_compound_entries(&mut r, 0).ok()
}

/// Parses a hyphenated or simple UUID string into a 4-element `TAG_Int_Array` (`1.16+` format).
pub(crate) fn parse_uuid_to_int_array(s: &str) -> Option<Vec<i32>> {
    let uuid = Uuid::parse_str(s.trim()).ok()?;
    let b = uuid.as_bytes();
    Some(vec![
        i32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        i32::from_be_bytes([b[4], b[5], b[6], b[7]]),
        i32::from_be_bytes([b[8], b[9], b[10], b[11]]),
        i32::from_be_bytes([b[12], b[13], b[14], b[15]]),
    ])
}

/// Maps a 1.8.9 2-to-3 letter banner pattern code to its `1.20.5+` Mojang namespaced pattern ID.
pub(crate) fn banner_pattern_code_to_modern(code: &str) -> &'static str {
    let clean = code.strip_prefix("minecraft:").unwrap_or(code);
    match clean {
        "b" | "base" => "minecraft:base",
        "bl" | "square_bottom_left" => "minecraft:square_bottom_left",
        "br" | "square_bottom_right" => "minecraft:square_bottom_right",
        "tl" | "square_top_left" => "minecraft:square_top_left",
        "tr" | "square_top_right" => "minecraft:square_top_right",
        "bs" | "stripe_bottom" => "minecraft:stripe_bottom",
        "ts" | "stripe_top" => "minecraft:stripe_top",
        "ls" | "stripe_left" => "minecraft:stripe_left",
        "rs" | "stripe_right" => "minecraft:stripe_right",
        "cs" | "stripe_center" => "minecraft:stripe_center",
        "ms" | "stripe_middle" => "minecraft:stripe_middle",
        "drs" | "stripe_downright" => "minecraft:stripe_downright",
        "dls" | "stripe_downleft" => "minecraft:stripe_downleft",
        "ss" | "small_stripes" => "minecraft:small_stripes",
        "cr" | "cross" => "minecraft:cross",
        "sc" | "straight_cross" => "minecraft:straight_cross",
        "ld" | "diagonal_left" => "minecraft:diagonal_left",
        "rud" | "diagonal_right" => "minecraft:diagonal_right",
        "lud" | "diagonal_up_left" => "minecraft:diagonal_up_left",
        "rd" | "diagonal_up_right" => "minecraft:diagonal_up_right",
        "vh" | "half_vertical" => "minecraft:half_vertical",
        "vhr" | "half_vertical_right" => "minecraft:half_vertical_right",
        "hh" | "half_horizontal" => "minecraft:half_horizontal",
        "hhb" | "half_horizontal_bottom" => "minecraft:half_horizontal_bottom",
        "bt" | "triangle_bottom" => "minecraft:triangle_bottom",
        "tt" | "triangle_top" => "minecraft:triangle_top",
        "bts" | "triangles_bottom" => "minecraft:triangles_bottom",
        "tts" | "triangles_top" => "minecraft:triangles_top",
        "mc" | "circle" => "minecraft:circle",
        "mr" | "rhombus" => "minecraft:rhombus",
        "bo" | "border" => "minecraft:border",
        "cbo" | "curly_border" => "minecraft:curly_border",
        "bri" | "bricks" => "minecraft:bricks",
        "gra" | "gradient" => "minecraft:gradient",
        "gru" | "gradient_up" => "minecraft:gradient_up",
        "cre" | "creeper" => "minecraft:creeper",
        "sku" | "skull" => "minecraft:skull",
        "flo" | "flower" => "minecraft:flower",
        "moj" | "mojang" => "minecraft:mojang",
        _ => "minecraft:base",
    }
}

/// Maps a modern (`1.13+`) dye color index (`0=white..15=black`) to its Mojang color name.
pub(crate) const fn modern_dye_color_name(color: i32) -> &'static str {
    match color {
        0 => "white",
        1 => "orange",
        2 => "magenta",
        3 => "light_blue",
        4 => "yellow",
        5 => "lime",
        6 => "pink",
        7 => "gray",
        8 => "light_gray",
        9 => "cyan",
        10 => "purple",
        11 => "blue",
        12 => "brown",
        13 => "green",
        14 => "red",
        _ => "black",
    }
}

fn build_chunk_block_overrides(
    chunk_x: i32,
    chunk_z: i32,
    protocol: i32,
    extra_block_entities: &[WireBlockEntity],
) -> ChunkBlockOverrides {
    let mut overrides = ChunkBlockOverrides::default();
    for be in extra_block_entities {
        if be.x.div_euclid(16) != chunk_x || be.z.div_euclid(16) != chunk_z {
            continue;
        }
        if i16::try_from(be.y).is_err() {
            continue;
        }
        let Some(canon) = canonical_block_entity_name(&be.id) else {
            continue;
        };
        let Some(entries) = parse_named_nbt_entries(&be.nbt) else {
            continue;
        };
        match canon {
            "flower_pot" => {
                let mut item_str: Option<String> = None;
                let mut data: i32 = 0;
                for (k, v) in entries {
                    match (k.as_str(), v) {
                        ("Item", NbtValue::String(s)) => item_str = Some(s),
                        ("Item", NbtValue::Int(i)) if i > 0 => item_str = Some(i.to_string()),
                        ("Item", NbtValue::Short(i)) if i > 0 => item_str = Some(i.to_string()),
                        ("Item", NbtValue::Byte(i)) if i > 0 => item_str = Some(i.to_string()),
                        ("Data", NbtValue::Int(d)) => data = d,
                        ("Data", NbtValue::Short(d)) => data = d as i32,
                        ("Data", NbtValue::Byte(d)) => data = d as i32,
                        _ => {}
                    }
                }
                if let Some(item) = item_str {
                    if let Some(state_id) = generated::potted_block_state_id(protocol, &item, data)
                    {
                        overrides.potted.insert((be.x, be.y, be.z), state_id);
                    }
                }
            }
            "bed" => {
                let mut color: Option<u8> = None;
                for (k, v) in entries {
                    if k == "color" {
                        let c = match v {
                            NbtValue::Int(c) => Some(c),
                            NbtValue::Short(c) => Some(i32::from(c)),
                            NbtValue::Byte(c) => Some(i32::from(c)),
                            _ => None,
                        };
                        if let Some(c) = c {
                            color = Some(c.clamp(0, 15) as u8);
                        }
                    }
                }
                if let Some(c) = color {
                    overrides.bed_colors.insert((be.x, be.y, be.z), c);
                }
            }
            "banner" => {
                let mut base_legacy: Option<i32> = None;
                for (k, v) in entries {
                    if k == "Base" {
                        base_legacy = match v {
                            NbtValue::Int(b) => Some(b),
                            NbtValue::Short(b) => Some(i32::from(b)),
                            NbtValue::Byte(b) => Some(i32::from(b)),
                            _ => None,
                        };
                    }
                }
                if let Some(b) = base_legacy {
                    let modern_color = 15i32.saturating_sub(b.clamp(0, 15)) as u8;
                    overrides
                        .banner_colors
                        .insert((be.x, be.y, be.z), modern_color);
                }
            }
            "skull" => {
                let mut skull_type: Option<i32> = None;
                let mut rot: i32 = 0;
                for (k, v) in entries {
                    match (k.as_str(), v) {
                        ("SkullType", NbtValue::Byte(t)) => skull_type = Some(i32::from(t)),
                        ("SkullType", NbtValue::Short(t)) => skull_type = Some(i32::from(t)),
                        ("SkullType", NbtValue::Int(t)) => skull_type = Some(t),
                        ("Rot", NbtValue::Byte(r)) => rot = i32::from(r),
                        ("Rot", NbtValue::Short(r)) => rot = i32::from(r),
                        ("Rot", NbtValue::Int(r)) => rot = r,
                        _ => {}
                    }
                }
                if let Some(st) = skull_type {
                    overrides
                        .skulls
                        .insert((be.x, be.y, be.z), (st.clamp(0, 5) as u8, (rot & 0x0F) as u8));
                }
            }
            _ => {}
        }
    }
    overrides
}

fn parse_sign_line_component(raw: &str) -> ChatComponent {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return ChatComponent::text("");
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') || trimmed.starts_with('"') {
        if let Ok(comp) = ChatComponent::from_json_str(trimmed) {
            return comp;
        }
    }
    ChatComponent::from_legacy_str(raw)
}

/// Extracts the 4 [`ChatComponent`] sign lines from a 1.8.9 `Sign` block entity NBT compound.
pub(crate) fn extract_sign_lines_from_nbt(nbt: &[u8]) -> Option<[ChatComponent; 4]> {
    let entries = parse_named_nbt_entries(nbt)?;
    let mut lines = [
        ChatComponent::text(""),
        ChatComponent::text(""),
        ChatComponent::text(""),
        ChatComponent::text(""),
    ];
    let mut any_found = false;
    for (k, v) in entries {
        if let NbtValue::String(s) = v {
            match k.as_str() {
                "Text1" => {
                    lines[0] = parse_sign_line_component(&s);
                    any_found = true;
                }
                "Text2" => {
                    lines[1] = parse_sign_line_component(&s);
                    any_found = true;
                }
                "Text3" => {
                    lines[2] = parse_sign_line_component(&s);
                    any_found = true;
                }
                "Text4" => {
                    lines[3] = parse_sign_line_component(&s);
                    any_found = true;
                }
                _ => {}
            }
        }
    }
    any_found.then_some(lines)
}

/// Builds a canonical 1.8.9 Named NBT compound for a `Sign` block entity from 4 chat lines,
/// downgrading RGB hex colors when `version.protocol < 735`.
pub(crate) fn sign_lines_to_block_entity_nbt(
    x: i32,
    y: i32,
    z: i32,
    lines: &[ChatComponent; 4],
    version: ProtocolVersion,
) -> Vec<u8> {
    let encode_line = |c: &ChatComponent| c.to_json_string_for_protocol(version.protocol);
    NbtValue::encode_named_compound(
        "",
        &[
            ("id".to_string(), NbtValue::String("Sign".to_string())),
            ("x".to_string(), NbtValue::Int(x)),
            ("y".to_string(), NbtValue::Int(y)),
            ("z".to_string(), NbtValue::Int(z)),
            ("Text1".to_string(), NbtValue::String(encode_line(&lines[0]))),
            ("Text2".to_string(), NbtValue::String(encode_line(&lines[1]))),
            ("Text3".to_string(), NbtValue::String(encode_line(&lines[2]))),
            ("Text4".to_string(), NbtValue::String(encode_line(&lines[3]))),
        ],
    )
}

fn convert_skull_owner_to_1_16_nbt(val: NbtValue) -> NbtValue {
    match val {
        NbtValue::Compound(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (k, v) in fields {
                if k == "Id" {
                    if let NbtValue::String(ref s) = v {
                        if let Some(ints) = parse_uuid_to_int_array(s) {
                            out.push(("Id".to_string(), NbtValue::IntArray(ints)));
                            continue;
                        }
                    }
                }
                out.push((k, v));
            }
            NbtValue::Compound(out)
        }
        other => other,
    }
}

fn sanitize_profile_name(raw: &str) -> Option<String> {
    if crate::multiversion::items::is_valid_player_name(raw) {
        return Some(raw.to_string());
    }
    let cleaned: String = raw
        .bytes()
        .filter(|&b| (33..=126).contains(&b))
        .take(16)
        .map(|b| b as char)
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn convert_skull_owner_to_1_20_5_profile(val: NbtValue) -> Option<NbtValue> {
    match val {
        NbtValue::String(name) => sanitize_profile_name(&name)
            .map(|valid| NbtValue::Compound(vec![("name".to_string(), NbtValue::String(valid))])),
        NbtValue::Compound(fields) => {
            let mut raw_name: Option<String> = None;
            let mut id_ints: Option<Vec<i32>> = None;
            let mut prop_list: Vec<NbtValue> = Vec::new();
            for (k, v) in fields {
                match (k.as_str(), v) {
                    ("Name", NbtValue::String(name)) if !name.is_empty() => {
                        raw_name = Some(name);
                    }
                    ("Id", NbtValue::String(s)) => {
                        if let Some(ints) = parse_uuid_to_int_array(&s) {
                            id_ints = Some(ints);
                        }
                    }
                    ("Id", NbtValue::IntArray(ints)) if ints.len() == 4 => {
                        id_ints = Some(ints);
                    }
                    ("Properties", NbtValue::Compound(props)) => {
                        for (prop_name, prop_val) in props {
                            if prop_list.len() >= 16 {
                                break;
                            }
                            if prop_name.is_empty() || prop_name.len() > 64 {
                                continue;
                            }
                            if let NbtValue::List(items) = prop_val {
                                for item in items {
                                    if prop_list.len() >= 16 {
                                        break;
                                    }
                                    if let NbtValue::Compound(pfields) = item {
                                        let mut value_str: Option<String> = None;
                                        let mut sig_str: Option<String> = None;
                                        for (pk, pv) in pfields {
                                            match (pk.as_str(), pv) {
                                                ("Value" | "value", NbtValue::String(s)) => {
                                                    value_str = Some(s);
                                                }
                                                ("Signature" | "signature", NbtValue::String(s)) => {
                                                    sig_str = Some(s);
                                                }
                                                _ => {}
                                            }
                                        }
                                        if let Some(val_s) = value_str {
                                            if val_s.len() <= 32_767 {
                                                let mut entry = vec![
                                                    (
                                                        "name".to_string(),
                                                        NbtValue::String(prop_name.clone()),
                                                    ),
                                                    ("value".to_string(), NbtValue::String(val_s)),
                                                ];
                                                if let Some(sig) =
                                                    sig_str.filter(|s| s.len() <= 1_024)
                                                {
                                                    entry.push((
                                                        "signature".to_string(),
                                                        NbtValue::String(sig),
                                                    ));
                                                }
                                                prop_list.push(NbtValue::Compound(entry));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            let mut profile = Vec::new();
            if let Some(n) = raw_name {
                if crate::multiversion::items::is_valid_player_name(&n) {
                    profile.push(("name".to_string(), NbtValue::String(n)));
                } else if id_ints.is_none() && prop_list.is_empty() {
                    if let Some(sanitized) = sanitize_profile_name(&n) {
                        profile.push(("name".to_string(), NbtValue::String(sanitized)));
                    }
                }
                // Otherwise drop invalid name while keeping id/properties intact so 1.20.5+ clients
                // do not reject the ResolvableProfile codec!
            }
            if let Some(ints) = id_ints {
                profile.push(("id".to_string(), NbtValue::IntArray(ints)));
            }
            if !prop_list.is_empty() {
                profile.push(("properties".to_string(), NbtValue::List(prop_list)));
            }
            (!profile.is_empty()).then_some(NbtValue::Compound(profile))
        }
        _ => None,
    }
}

fn legacy_mob_name_for_protocol(name: &str, proto: i32) -> String {
    let clean = name.strip_prefix("minecraft:").unwrap_or(name);
    if proto < 315 {
        // 1.9–1.10.2 (`107..=210`) still used legacy PascalCase entity IDs inside `SpawnData.id`.
        return clean.to_string();
    }
    let mapped = match clean {
        "PigZombie" | "zombie_pigman" => {
            if proto >= 735 {
                "zombified_piglin"
            } else {
                "zombie_pigman"
            }
        }
        "LavaSlime" => "magma_cube",
        "MushroomCow" => "mooshroom",
        "Ozelot" => "ocelot",
        "SnowMan" => "snow_golem",
        "VillagerGolem" => "iron_golem",
        "EntityHorse" => "horse",
        "CaveSpider" => "cave_spider",
        "WitherBoss" => "wither",
        "EnderDragon" => "ender_dragon",
        "PrimedTnt" => "tnt",
        "XPOrb" => "experience_orb",
        "FallingSand" => "falling_block",
        "MinecartRideable" => "minecart",
        "MinecartChest" => "chest_minecart",
        "MinecartFurnace" => "furnace_minecart",
        "MinecartTNT" => "tnt_minecart",
        "MinecartHopper" => "hopper_minecart",
        "MinecartSpawner" => "spawner_minecart",
        "MinecartCommandBlock" => "command_block_minecart",
        "ArmorStand" => "armor_stand",
        "ItemFrame" => "item_frame",
        "LeashKnot" => "leash_knot",
        "EnderCrystal" => "end_crystal",
        "EyeOfEnderSignal" => "eye_of_ender",
        "ThrownEnderpearl" => "ender_pearl",
        "ThrownExpBottle" => "experience_bottle",
        "ThrownPotion" => "potion",
        "FireworksRocketEntity" => "firework_rocket",
        "SmallFireball" => "small_fireball",
        "WitherSkull" => "wither_skull",
        "EntityGuardian" => "guardian",
        other => return format!("minecraft:{}", other.to_ascii_lowercase()),
    };
    format!("minecraft:{mapped}")
}

/// Converts a 1.8.9 block entity's Named NBT bytes into the wire NBT compound for `version`.
///
/// Returns `Ok(None)` when the block entity should use a null `0x00` tag (on `1.18+` when no
/// custom payload is needed), or `Ok(Some(bytes))` encoded as Named NBT (`< 764`) or anonymous
/// Network NBT (`>= 764`).
pub(crate) fn convert_block_entity_nbt_for_version(
    canonical_name: &str,
    x: i32,
    y: i32,
    z: i32,
    raw_nbt: &[u8],
    version: ProtocolVersion,
) -> Option<Vec<u8>> {
    let proto = version.protocol;
    if canonical_name == "bed" {
        if proto >= 776 {
            return None;
        }
        if proto >= 757 {
            return None; // 1.18–26.1 bed BE needs no NBT payload (0x00 null tag)
        }
        if (335..=340).contains(&proto) {
            let color = parse_named_nbt_entries(raw_nbt)
                .and_then(|e| {
                    e.into_iter().find_map(|(k, v)| match (k.as_str(), v) {
                        ("color", NbtValue::Int(c)) => Some(c),
                        ("color", NbtValue::Byte(c)) => Some(c as i32),
                        _ => None,
                    })
                })
                .unwrap_or(14);
            return Some(NbtValue::encode_named_compound(
                "",
                &[
                    ("id".to_string(), NbtValue::String("minecraft:bed".to_string())),
                    ("x".to_string(), NbtValue::Int(x)),
                    ("y".to_string(), NbtValue::Int(y)),
                    ("z".to_string(), NbtValue::Int(z)),
                    ("color".to_string(), NbtValue::Int(color)),
                ],
            ));
        }
        // 1.13–1.17.1 (393..=756)
        return Some(NbtValue::encode_named_compound(
            "",
            &[
                ("id".to_string(), NbtValue::String("minecraft:bed".to_string())),
                ("x".to_string(), NbtValue::Int(x)),
                ("y".to_string(), NbtValue::Int(y)),
                ("z".to_string(), NbtValue::Int(z)),
            ],
        ));
    }

    let orig_entries = parse_named_nbt_entries(raw_nbt).unwrap_or_default();

    // On 1.18+ (>= 757), containers/renderers with no custom NBT payload can emit a null 0x00 tag.
    if proto >= 757 && orig_entries.is_empty() {
        return None;
    }

    let wire_id = if proto >= 315 {
        if canonical_name == "trapped_chest" && proto < 393 {
            // 1.11–1.12.2 (`315..=340`) used `minecraft:chest` for both chest & trapped chest.
            "minecraft:chest".to_string()
        } else {
            format!("minecraft:{canonical_name}")
        }
    } else {
        legacy_block_entity_id(canonical_name).to_string()
    };

    let mut out: Vec<(String, NbtValue)> = Vec::new();
    let mut has_id = false;
    let mut has_x = false;
    let mut has_y = false;
    let mut has_z = false;

    // Collect sign lines if >= 763 (`1.20+` `front_text.messages` schema)
    let mut sign_texts: [Option<String>; 4] = [None, None, None, None];
    let mut has_front_text = false;
    let mut spawner_entity_id: Option<String> = None;
    let mut spawner_spawn_data: Option<NbtValue> = None;

    for (k, v) in orig_entries {
        match k.as_str() {
            "id" => {
                has_id = true;
                out.push(("id".to_string(), NbtValue::String(wire_id.clone())));
            }
            "x" => {
                has_x = true;
                out.push(("x".to_string(), NbtValue::Int(x)));
            }
            "y" => {
                has_y = true;
                out.push(("y".to_string(), NbtValue::Int(y)));
            }
            "z" => {
                has_z = true;
                out.push(("z".to_string(), NbtValue::Int(z)));
            }
            "SkullType" | "Rot" if canonical_name == "skull" && proto >= 393 => {
                // 1.13+ stores skull type and floor rotation on the block state, not the BE NBT.
            }
            "SkullOwner" if canonical_name == "skull" => {
                if proto >= 766 {
                    if let Some(profile) = convert_skull_owner_to_1_20_5_profile(v) {
                        out.push(("profile".to_string(), profile));
                    }
                } else if proto >= 735 {
                    out.push(("SkullOwner".to_string(), convert_skull_owner_to_1_16_nbt(v)));
                } else {
                    out.push(("SkullOwner".to_string(), v));
                }
            }
            "Text1" if canonical_name == "sign" && proto >= 763 => {
                if let NbtValue::String(s) = v {
                    sign_texts[0] = Some(s);
                }
            }
            "Text2" if canonical_name == "sign" && proto >= 763 => {
                if let NbtValue::String(s) = v {
                    sign_texts[1] = Some(s);
                }
            }
            "Text3" if canonical_name == "sign" && proto >= 763 => {
                if let NbtValue::String(s) = v {
                    sign_texts[2] = Some(s);
                }
            }
            "Text4" if canonical_name == "sign" && proto >= 763 => {
                if let NbtValue::String(s) = v {
                    sign_texts[3] = Some(s);
                }
            }
            "Text1" | "Text2" | "Text3" | "Text4" if canonical_name == "sign" && proto >= 110 => {
                if let NbtValue::String(s) = v {
                    let comp = parse_sign_line_component(&s);
                    let json = if proto < 735 {
                        comp.to_json_string_legacy()
                    } else {
                        comp.to_json_string()
                    };
                    out.push((k, NbtValue::String(json)));
                }
            }
            "front_text" if canonical_name == "sign" => {
                has_front_text = true;
                out.push((k, v));
            }
            "Base" if canonical_name == "banner" && proto >= 393 => {
                if proto < 766 {
                    let base = match v {
                        NbtValue::Int(b) => 15i32.saturating_sub(b).clamp(0, 15),
                        NbtValue::Short(b) => 15i32.saturating_sub(i32::from(b)).clamp(0, 15),
                        NbtValue::Byte(b) => 15i32.saturating_sub(i32::from(b)).clamp(0, 15),
                        _ => 0,
                    };
                    out.push(("Base".to_string(), NbtValue::Int(base)));
                }
            }
            "Patterns" if canonical_name == "banner" && proto >= 393 => {
                if let NbtValue::List(list) = v {
                    if proto >= 766 {
                        let mut modern_patterns = Vec::with_capacity(list.len());
                        for entry in list {
                            if let NbtValue::Compound(pfields) = entry {
                                let mut pat = String::new();
                                let mut col: i32 = 0;
                                for (pk, pv) in pfields {
                                    match (pk.as_str(), pv) {
                                        ("Pattern", NbtValue::String(s)) => pat = s,
                                        ("Color", NbtValue::Int(c)) => {
                                            col = 15i32.saturating_sub(c).clamp(0, 15);
                                        }
                                        ("Color", NbtValue::Short(c)) => {
                                            col = 15i32.saturating_sub(i32::from(c)).clamp(0, 15);
                                        }
                                        ("Color", NbtValue::Byte(c)) => {
                                            col = 15i32.saturating_sub(i32::from(c)).clamp(0, 15);
                                        }
                                        _ => {}
                                    }
                                }
                                if !pat.is_empty() {
                                    modern_patterns.push(NbtValue::Compound(vec![
                                        (
                                            "pattern".to_string(),
                                            NbtValue::String(
                                                banner_pattern_code_to_modern(&pat).to_string(),
                                            ),
                                        ),
                                        (
                                            "color".to_string(),
                                            NbtValue::String(
                                                modern_dye_color_name(col).to_string(),
                                            ),
                                        ),
                                    ]));
                                }
                            }
                        }
                        out.push(("patterns".to_string(), NbtValue::List(modern_patterns)));
                    } else {
                        let mut inverted_list = Vec::with_capacity(list.len());
                        for entry in list {
                            if let NbtValue::Compound(pfields) = entry {
                                let mut np = Vec::with_capacity(pfields.len());
                                for (pk, pv) in pfields {
                                    if pk == "Color" {
                                        let c = match pv {
                                            NbtValue::Int(c) => {
                                                15i32.saturating_sub(c).clamp(0, 15)
                                            }
                                            NbtValue::Short(c) => {
                                                15i32.saturating_sub(i32::from(c)).clamp(0, 15)
                                            }
                                            NbtValue::Byte(c) => {
                                                15i32.saturating_sub(i32::from(c)).clamp(0, 15)
                                            }
                                            _ => 0,
                                        };
                                        np.push(("Color".to_string(), NbtValue::Int(c)));
                                    } else {
                                        np.push((pk, pv));
                                    }
                                }
                                inverted_list.push(NbtValue::Compound(np));
                            }
                        }
                        out.push(("Patterns".to_string(), NbtValue::List(inverted_list)));
                    }
                }
            }
            "SpawnData" if canonical_name == "mob_spawner" && proto >= 107 => {
                spawner_spawn_data = Some(v);
            }
            "EntityId" if canonical_name == "mob_spawner" && proto >= 107 => {
                if let NbtValue::String(s) = v {
                    spawner_entity_id = Some(s);
                }
            }
            _ => out.push((k, v)),
        }
    }

    if canonical_name == "sign"
        && proto >= 763
        && !has_front_text
        && sign_texts.iter().any(Option::is_some)
    {
        let msgs: Vec<NbtValue> = sign_texts
            .into_iter()
            .map(|opt| {
                let comp = opt
                    .as_deref()
                    .map(parse_sign_line_component)
                    .unwrap_or_else(|| ChatComponent::text(""));
                if proto >= 770 {
                    // 1.21.5+ (`>= 770`): full NBT text component compounds preserving colors & styling!
                    NbtValue::Compound(chat_component_to_nbt_entries_for_version(&comp, version))
                } else {
                    // 1.20–1.21.4 (`763..=769`): protocol-sanitized JSON-encoded text strings
                    NbtValue::String(comp.to_json_string_for_protocol(proto))
                }
            })
            .collect();
        out.push((
            "front_text".to_string(),
            NbtValue::Compound(vec![
                ("messages".to_string(), NbtValue::List(msgs)),
                ("color".to_string(), NbtValue::String("black".to_string())),
                ("has_glowing_text".to_string(), NbtValue::Byte(0)),
            ]),
        ));
    }

    if canonical_name == "mob_spawner" && proto >= 107 {
        let entity_fields: Option<Vec<(String, NbtValue)>> = match spawner_spawn_data {
            Some(NbtValue::Compound(mut sfields)) => {
                // Unwrap nested `entity` if already 1.18+ shaped so we can normalize `id` uniformly.
                let mut inner = if let Some(pos) = sfields.iter().position(|(sk, _)| sk == "entity")
                {
                    match sfields.swap_remove(pos).1 {
                        NbtValue::Compound(ef) => ef,
                        _ => Vec::new(),
                    }
                } else {
                    sfields
                };
                let mut found_id = false;
                for (ek, ev) in &mut inner {
                    if ek == "id" {
                        found_id = true;
                        if let NbtValue::String(ref raw_id) = ev {
                            *ev = NbtValue::String(legacy_mob_name_for_protocol(raw_id, proto));
                        }
                    }
                }
                if !found_id {
                    if let Some(ref ent) = spawner_entity_id {
                        inner.push((
                            "id".to_string(),
                            NbtValue::String(legacy_mob_name_for_protocol(ent, proto)),
                        ));
                    }
                }
                Some(inner)
            }
            Some(other) => {
                out.push(("SpawnData".to_string(), other));
                None
            }
            None => spawner_entity_id.map(|ent| {
                vec![(
                    "id".to_string(),
                    NbtValue::String(legacy_mob_name_for_protocol(&ent, proto)),
                )]
            }),
        };
        if let Some(ef) = entity_fields {
            if proto >= 757 {
                out.push((
                    "SpawnData".to_string(),
                    NbtValue::Compound(vec![("entity".to_string(), NbtValue::Compound(ef))]),
                ));
            } else {
                out.push(("SpawnData".to_string(), NbtValue::Compound(ef)));
            }
        }
    }

    if proto < 757 {
        if !has_id {
            out.push(("id".to_string(), NbtValue::String(wire_id)));
        }
        if !has_x {
            out.push(("x".to_string(), NbtValue::Int(x)));
        }
        if !has_y {
            out.push(("y".to_string(), NbtValue::Int(y)));
        }
        if !has_z {
            out.push(("z".to_string(), NbtValue::Int(z)));
        }
    }

    if version.uses_network_nbt() {
        Some(NbtValue::encode_network_compound_for_protocol(&out, proto))
    } else {
        Some(NbtValue::encode_named_compound("", &out))
    }
}

/// Collects and encodes all chunk block entities for `1.9.4–1.17.1` (`110..=756`) as Named NBT compounds.
fn collect_legacy_chunk_block_entities(
    chunk_x: i32,
    chunk_z: i32,
    sections: &[Option<ParsedSection<'_>>; 16],
    extra_block_entities: &[WireBlockEntity],
    version: ProtocolVersion,
) -> Vec<Vec<u8>> {
    let proto = version.protocol;
    let scan_sections = (335..=340).contains(&proto) || proto >= 393;
    let any_section_be =
        scan_sections && sections.iter().flatten().any(|sec| sec.has_rendered_be);
    if !any_section_be && extra_block_entities.is_empty() {
        return Vec::new();
    }

    let base_x = chunk_x.wrapping_mul(16);
    let base_z = chunk_z.wrapping_mul(16);
    let mut extras_by_pos: HashMap<(i32, i32, i32), &WireBlockEntity> =
        HashMap::with_capacity(extra_block_entities.len());
    for be in extra_block_entities {
        if be.x.div_euclid(16) != chunk_x || be.z.div_euclid(16) != chunk_z {
            continue;
        }
        if i16::try_from(be.y).is_err() {
            continue;
        }
        extras_by_pos.insert((be.x, be.y, be.z), be);
    }

    let mut out = Vec::new();
    let mut emitted_pos: HashMap<(i32, i32, i32), ()> = HashMap::new();

    // 1. Scan blocks for required synthesized block entities:
    //    - 1.12–1.12.2 (335..=340): beds (26) only
    //    - 1.13–1.17.1 (393..=756): ALL client-rendered BE blocks (beds, chests, ender chests, signs, skulls, banners, beacons, spawners, enchanting tables, end portals)
    if any_section_be {
        for (sec_y, sec_opt) in sections.iter().enumerate() {
            let Some(sec) = sec_opt else {
                continue;
            };
            if !sec.has_rendered_be {
                continue;
            }
            let SectionStates::Dense(states) = &sec.states else {
                continue;
            };
            let base_y = (sec_y as i32) * 16;
            for (i, &state) in states.iter().enumerate() {
                let bid = state.block_id();
                let canonical = if proto < 393 {
                    if bid == 26 { Some("bed") } else { None }
                } else {
                    rendered_be_block_id_to_name(bid)
                };
                let Some(name) = canonical else {
                    continue;
                };
                let wx = base_x.wrapping_add((i & 0xF) as i32);
                let wz = base_z.wrapping_add(((i >> 4) & 0xF) as i32);
                let wy = base_y + ((i >> 8) & 0xF) as i32;
                let raw_nbt = extras_by_pos
                    .get(&(wx, wy, wz))
                    .map_or(&[][..], |be| be.nbt.as_slice());
                if let Some(encoded) =
                    convert_block_entity_nbt_for_version(name, wx, wy, wz, raw_nbt, version)
                {
                    out.push(encoded);
                    emitted_pos.insert((wx, wy, wz), ());
                }
            }
        }
    }

    // 2. Append any remaining `.mca`/runtime block entities not already emitted above.
    for be in extra_block_entities {
        if be.x.div_euclid(16) != chunk_x || be.z.div_euclid(16) != chunk_z {
            continue;
        }
        if i16::try_from(be.y).is_err() {
            continue;
        }
        if emitted_pos.contains_key(&(be.x, be.y, be.z)) {
            continue;
        }
        let Some(name) = canonical_block_entity_name(&be.id) else {
            continue;
        };
        if proto >= 393 && name == "flower_pot" {
            // 1.13+ encodes potted plants directly as block states (`potted_*`).
            continue;
        }
        if proto < 335 && name == "bed" {
            continue;
        }
        if let Some(encoded) =
            convert_block_entity_nbt_for_version(name, be.x, be.y, be.z, &be.nbt, version)
        {
            out.push(encoded);
            emitted_pos.insert((be.x, be.y, be.z), ());
        }
    }

    out
}

/// Collects and encodes all chunk block entities for `1.18–26.4+` (`>= 757`) as
/// `(packed_xz: u8, y: i16, type_id: i32, Option<nbt_bytes>)`.
fn collect_1_18_plus_chunk_block_entities(
    chunk_x: i32,
    chunk_z: i32,
    sections: &[Option<ParsedSection<'_>>; 16],
    extra_block_entities: &[WireBlockEntity],
    version: ProtocolVersion,
) -> Vec<(u8, i16, i32, Option<Vec<u8>>)> {
    let any_section_be = sections.iter().flatten().any(|sec| sec.has_rendered_be);
    if !any_section_be && extra_block_entities.is_empty() {
        return Vec::new();
    }

    let proto = version.protocol;
    let base_x = chunk_x.wrapping_mul(16);
    let base_z = chunk_z.wrapping_mul(16);
    let mut extras_by_pos: HashMap<(i32, i32, i32), &WireBlockEntity> =
        HashMap::with_capacity(extra_block_entities.len());
    for be in extra_block_entities {
        if be.x.div_euclid(16) != chunk_x || be.z.div_euclid(16) != chunk_z {
            continue;
        }
        if i16::try_from(be.y).is_err() {
            continue;
        }
        extras_by_pos.insert((be.x, be.y, be.z), be);
    }

    let mut out = Vec::new();
    let mut emitted_pos: HashMap<(i32, i32, i32), ()> = HashMap::new();

    // 1. Scan all present sections for rendered BE-bearing 1.8.9 blocks.
    if any_section_be {
        for (sec_y, sec_opt) in sections.iter().enumerate() {
            let Some(sec) = sec_opt else {
                continue;
            };
            if !sec.has_rendered_be {
                continue;
            }
            let SectionStates::Dense(states) = &sec.states else {
                continue;
            };
            let base_y = (sec_y as i32) * 16;
            for (i, &state) in states.iter().enumerate() {
                let Some(name) = rendered_be_block_id_to_name(state.block_id()) else {
                    continue;
                };
                // `block_entity_type_id` returns `None` for `"bed"` on `26.2+` (`>= 776`).
                let Some(type_id) = generated::block_entity_type_id(proto, name) else {
                    continue;
                };
                let lx = (i & 0xF) as i32;
                let lz = ((i >> 4) & 0xF) as i32;
                let wy = base_y + ((i >> 8) & 0xF) as i32;
                let wx = base_x.wrapping_add(lx);
                let wz = base_z.wrapping_add(lz);
                let packed_xz = (((lx & 0xF) << 4) | (lz & 0xF)) as u8;
                let tag = extras_by_pos.get(&(wx, wy, wz)).and_then(|be| {
                    convert_block_entity_nbt_for_version(name, wx, wy, wz, &be.nbt, version)
                });
                out.push((packed_xz, wy as i16, type_id, tag));
                emitted_pos.insert((wx, wy, wz), ());
            }
        }
    }

    // 2. Append any remaining `.mca`/runtime block entities (furnaces, hoppers, etc.).
    for be in extra_block_entities {
        if be.x.div_euclid(16) != chunk_x || be.z.div_euclid(16) != chunk_z {
            continue;
        }
        let Ok(y_i16) = i16::try_from(be.y) else {
            continue;
        };
        if emitted_pos.contains_key(&(be.x, be.y, be.z)) {
            continue;
        }
        let Some(name) = canonical_block_entity_name(&be.id) else {
            continue;
        };
        if name == "flower_pot" {
            continue;
        }
        let Some(type_id) = generated::block_entity_type_id(proto, name) else {
            continue;
        };
        let lx = be.x.rem_euclid(16) as u8;
        let lz = be.z.rem_euclid(16) as u8;
        let packed_xz = (lx << 4) | lz;
        let tag = convert_block_entity_nbt_for_version(name, be.x, be.y, be.z, &be.nbt, version);
        out.push((packed_xz, y_i16, type_id, tag));
        emitted_pos.insert((be.x, be.y, be.z), ());
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::varint::PacketReader;

    fn sample_1_8_9_chunk() -> Vec<u8> {
        // 1 section (sec_y = 0) with stone at y=0, air elsewhere
        let mut data = Vec::with_capacity(8192 + 2048 + 2048 + 256);
        for y in 0..16 {
            for _z in 0..16 {
                for _x in 0..16 {
                    let state = if y == 0 {
                        BlockState::new(1, 0).0
                    } else {
                        0
                    };
                    data.extend_from_slice(&state.to_le_bytes());
                }
            }
        }
        data.extend_from_slice(&vec![0xFFu8; 2048]); // block light
        data.extend_from_slice(&vec![0xFFu8; 2048]); // sky light
        data.extend_from_slice(&vec![1u8; 256]); // plains biome
        data
    }

    fn build_1_8_9_sections(
        section_blocks: &[(usize, Vec<BlockState>)],
        include_sky_light: bool,
        biomes: Option<&[u8; 256]>,
    ) -> (u16, Vec<u8>) {
        let mut mask = 0u16;
        let mut sorted: Vec<(usize, &Vec<BlockState>)> =
            section_blocks.iter().map(|(y, v)| (*y, v)).collect();
        sorted.sort_by_key(|(y, _)| *y);

        let mut data = Vec::new();
        for (sec_y, states) in &sorted {
            assert_eq!(states.len(), 4096);
            mask |= 1u16 << *sec_y;
            for st in *states {
                data.extend_from_slice(&st.0.to_le_bytes());
            }
        }
        // block light per present section
        for _ in 0..sorted.len() {
            data.extend_from_slice(&[0x00u8; 2048]);
        }
        // sky light per present section
        if include_sky_light {
            for _ in 0..sorted.len() {
                data.extend_from_slice(&[0xFFu8; 2048]);
            }
        }
        if let Some(b) = biomes {
            data.extend_from_slice(b);
        }
        (mask, data)
    }

    fn read_bitset(pr: &mut PacketReader<'_>) -> u64 {
        let cnt = pr.read_varint().unwrap();
        let mut v = 0u64;
        for idx in 0..cnt {
            let word = pr.read_i64().unwrap() as u64;
            if idx == 0 {
                v = word;
            }
        }
        v
    }

    fn read_byte_bitset(pr: &mut PacketReader<'_>) -> u64 {
        let bytes = pr.read_byte_array().unwrap();
        assert!(bytes.len() <= 8, "unexpected bitset > 8 bytes");
        if let Some(&last) = bytes.last() {
            assert_ne!(last, 0, "Java BitSet.toByteArray() never has trailing zero bytes");
        }
        let mut buf = [0u8; 8];
        buf[..bytes.len()].copy_from_slice(&bytes);
        u64::from_le_bytes(buf)
    }

    fn unpack_non_spanning(longs: &[i64], bits: usize, count: usize) -> Vec<u32> {
        let per_long = 64 / bits;
        let mask = (1u64 << bits) - 1;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let long_idx = i / per_long;
            let offset = (i % per_long) * bits;
            out.push((((longs[long_idx] as u64) >> offset) & mask) as u32);
        }
        out
    }

    fn decode_modern_paletted_blocks(
        dr: &mut PacketReader<'_>,
        include_array_len: bool,
        direct_bits: u8,
    ) -> Vec<i32> {
        let bpe = dr.read_u8().unwrap();
        if bpe == 0 {
            let single = dr.read_varint().unwrap();
            if include_array_len {
                assert_eq!(dr.read_varint().unwrap(), 0);
            }
            return vec![single; 4096];
        }
        if bpe <= 8 {
            let pal_len = dr.read_varint().unwrap() as usize;
            let mut palette = Vec::with_capacity(pal_len);
            for _ in 0..pal_len {
                palette.push(dr.read_varint().unwrap());
            }
            let per_long = 64 / (bpe as usize);
            let expected_longs = 4096usize.div_ceil(per_long);
            if include_array_len {
                assert_eq!(dr.read_varint().unwrap() as usize, expected_longs);
            }
            let mut longs = Vec::with_capacity(expected_longs);
            for _ in 0..expected_longs {
                longs.push(dr.read_i64().unwrap());
            }
            let indices = unpack_non_spanning(&longs, bpe as usize, 4096);
            indices.into_iter().map(|i| palette[i as usize]).collect()
        } else {
            assert_eq!(bpe, direct_bits);
            let per_long = 64 / (bpe as usize);
            let expected_longs = 4096usize.div_ceil(per_long);
            if include_array_len {
                assert_eq!(dr.read_varint().unwrap() as usize, expected_longs);
            }
            let mut longs = Vec::with_capacity(expected_longs);
            for _ in 0..expected_longs {
                longs.push(dr.read_i64().unwrap());
            }
            unpack_non_spanning(&longs, bpe as usize, 4096)
                .into_iter()
                .map(|v| v as i32)
                .collect()
        }
    }

    fn skip_modern_paletted_biomes(dr: &mut PacketReader<'_>, include_array_len: bool) {
        let bpe = dr.read_u8().unwrap();
        if bpe == 0 {
            let _val = dr.read_varint().unwrap();
            if include_array_len {
                assert_eq!(dr.read_varint().unwrap(), 0);
            }
            return;
        }
        if bpe <= 3 {
            let pal_len = dr.read_varint().unwrap() as usize;
            for _ in 0..pal_len {
                let _ = dr.read_varint().unwrap();
            }
        }
        let per_long = 64 / (bpe as usize);
        let expected_longs = 64usize.div_ceil(per_long);
        if include_array_len {
            assert_eq!(dr.read_varint().unwrap() as usize, expected_longs);
        }
        for _ in 0..expected_longs {
            let _ = dr.read_i64().unwrap();
        }
    }

    /// Parses a 1.18+ chunk packet and returns `(heightmap_longs, section_meta_and_blocks, sky_mask, block_mask, empty_sky_mask, empty_block_mask, sky_count, block_count)`.
    #[allow(clippy::type_complexity)]
    fn parse_1_18_plus_packet(
        payload: &[u8],
        ver: ProtocolVersion,
    ) -> (
        Vec<i64>,
        Vec<(i16, Option<i16>, Vec<i32>)>,
        u64,
        u64,
        u64,
        u64,
        u32,
        u32,
    ) {
        let mut pr = PacketReader::new(payload);
        let _cx = pr.read_i32().unwrap();
        let _cz = pr.read_i32().unwrap();
        let mut hm_longs = Vec::new();
        if ver.uses_1_21_5_chunk_format() {
            assert_eq!(pr.read_varint().unwrap(), 1);
            assert_eq!(pr.read_varint().unwrap(), 4); // MOTION_BLOCKING
            let lcnt = pr.read_varint().unwrap() as usize;
            for _ in 0..lcnt {
                hm_longs.push(pr.read_i64().unwrap());
            }
        } else {
            assert_eq!(pr.read_u8().unwrap(), 0x0A);
            if !ver.uses_network_nbt() {
                let nlen = pr.read_u16().unwrap() as usize;
                pr.read_bytes(nlen).unwrap();
            }
            let entries = crate::multiversion::nbt_text::read_compound_entries(&mut pr, 0).unwrap();
            for (k, v) in entries {
                if k == "MOTION_BLOCKING" {
                    if let crate::multiversion::nbt_text::NbtValue::LongArray(arr) = v {
                        hm_longs = arr;
                    }
                }
            }
        }
        let sec_bytes = pr.read_byte_array().unwrap();
        let be_count = pr.read_varint().unwrap() as usize;
        for _ in 0..be_count {
            let _packed_xz = pr.read_u8().unwrap();
            let _y = pr.read_i16().unwrap();
            let _type_id = pr.read_varint().unwrap();
            let tag = pr.read_u8().unwrap();
            if tag == 0x0A {
                if !ver.uses_network_nbt() {
                    let nlen = pr.read_u16().unwrap() as usize;
                    pr.read_bytes(nlen).unwrap();
                }
                let _ = crate::multiversion::nbt_text::read_compound_entries(&mut pr, 0).unwrap();
            } else {
                assert_eq!(tag, 0x00, "unexpected BE NBT tag 0x{tag:02X} for {ver}");
            }
        }
        if ver.protocol <= 762 {
            assert!(pr.read_bool().unwrap()); // trust_edges
        }
        let (sky_m, blk_m, esky_m, eblk_m) = if ver.protocol >= 777 {
            (
                read_byte_bitset(&mut pr),
                read_byte_bitset(&mut pr),
                read_byte_bitset(&mut pr),
                read_byte_bitset(&mut pr),
            )
        } else {
            (
                read_bitset(&mut pr),
                read_bitset(&mut pr),
                read_bitset(&mut pr),
                read_bitset(&mut pr),
            )
        };
        let sky_cnt = pr.read_varint().unwrap() as u32;
        assert_eq!(sky_cnt, sky_m.count_ones());
        for _ in 0..sky_cnt {
            assert_eq!(pr.read_byte_array().unwrap().len(), 2048);
        }
        let blk_cnt = pr.read_varint().unwrap() as u32;
        assert_eq!(blk_cnt, blk_m.count_ones());
        for _ in 0..blk_cnt {
            assert_eq!(pr.read_byte_array().unwrap().len(), 2048);
        }
        assert!(pr.is_empty(), "trailing unread bytes in 1.18+ chunk for {ver}");

        let include_array_len = !ver.uses_1_21_5_chunk_format();
        let include_fluid = ver.uses_chunk_fluid_count();
        let direct_bits = direct_block_palette_bits(ver);
        let mut dr = PacketReader::new(&sec_bytes);
        let mut sections = Vec::new();
        while !dr.is_empty() {
            let non_air = dr.read_i16().unwrap();
            let fluid = if include_fluid {
                Some(dr.read_i16().unwrap())
            } else {
                None
            };
            let blocks = decode_modern_paletted_blocks(&mut dr, include_array_len, direct_bits);
            skip_modern_paletted_biomes(&mut dr, include_array_len);
            sections.push((non_air, fluid, blocks));
        }

        (
            hm_longs, sections, sky_m, blk_m, esky_m, eblk_m, sky_cnt, blk_cnt,
        )
    }

    #[test]
    fn chunk_translation_across_all_eras() {
        let raw = sample_1_8_9_chunk();

        // 1.8.9 passthrough
        let v1_8 = translate_chunk_data(0, 0, true, 0x0001, &raw, ProtocolVersion::V1_8_9).unwrap();
        let mut r = PacketReader::new(&v1_8);
        assert_eq!(r.read_i32().unwrap(), 0);
        assert_eq!(r.read_i32().unwrap(), 0);
        assert!(r.read_bool().unwrap());
        assert_eq!(r.read_u16().unwrap(), 0x0001);
        assert_eq!(r.read_byte_array().unwrap(), raw);
        assert!(r.is_empty());

        // 1.12.2 / 1.13.2 / 1.14.4 / 1.16.5 / 1.17.1
        for ver in [
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_13_2,
            ProtocolVersion::V1_14_4,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_17_1,
        ] {
            let out = translate_chunk_data(1, -2, true, 0x0001, &raw, ver).unwrap();
            assert!(!out.is_empty(), "empty chunk output for {ver}");
        }

        // 1.18.2 -> 26.4 ChunkDataAndUpdateLight: verify 24 sections inside data array!
        for ver in [
            ProtocolVersion::V1_18_2,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_3,
            ProtocolVersion::V26_4,
            ProtocolVersion::V26_4_1,
        ] {
            let out = translate_chunk_data(2, 3, true, 0x0001, &raw, ver).unwrap();
            let (_hm, sections, ..) = parse_1_18_plus_packet(&out, ver);
            assert_eq!(sections.len(), 24, "expected 24 sections for {ver}");
        }
    }

    #[test]
    fn direct_palette_writes_zero_len_for_1_12_and_omits_for_1_13() {
        // Construct > 256 unique states in one section to trigger direct palette
        let mut raw = Vec::with_capacity(8192 + 2048 + 2048 + 256);
        for i in 0..4096usize {
            let state = ((i % 300) as u16) << 4;
            raw.extend_from_slice(&state.to_le_bytes());
        }
        raw.extend_from_slice(&vec![0xFFu8; 2048]);
        raw.extend_from_slice(&vec![0xFFu8; 2048]);
        raw.extend_from_slice(&vec![1u8; 256]);

        let out_1_12 =
            translate_chunk_data(0, 0, true, 0x0001, &raw, ProtocolVersion::V1_12_2).unwrap();
        let mut r = PacketReader::new(&out_1_12);
        r.read_i32().unwrap();
        r.read_i32().unwrap();
        r.read_bool().unwrap();
        r.read_varint().unwrap();
        let data = r.read_byte_array().unwrap();
        let mut dr = PacketReader::new(&data);
        assert_eq!(dr.read_u8().unwrap(), 13); // bits_per_block = 13
        assert_eq!(dr.read_varint().unwrap(), 0); // palette_len = 0 for 1.9-1.12.2!
        let longs = dr.read_varint().unwrap();
        assert_eq!(longs, (4096 * 13usize).div_ceil(64) as i32);

        // 1.13 direct palette uses 14 bits; 1.16..26.2 uses 15 bits; 26.3+ uses 16 bits
        let mut mapped_states = Vec::new();
        for id in [
            26u16, 27, 28, 35, 43, 44, 51, 63, 64, 66, 69, 71, 77, 95, 96, 106, 107, 126, 143, 147,
            148, 157, 159, 160, 167, 171, 183, 184,
        ] {
            for meta in 0..16u16 {
                mapped_states.push((id << 4) | meta);
            }
        }
        assert!(mapped_states.len() > 256);
        let mut raw_13 = Vec::with_capacity(8192 + 2048 + 2048 + 256);
        for i in 0..4096usize {
            raw_13.extend_from_slice(&mapped_states[i % mapped_states.len()].to_le_bytes());
        }
        raw_13.extend_from_slice(&vec![0xFFu8; 2048]);
        raw_13.extend_from_slice(&vec![0xFFu8; 2048]);
        raw_13.extend_from_slice(&vec![1u8; 256]);

        let out_1_13 =
            translate_chunk_data(0, 0, true, 0x0001, &raw_13, ProtocolVersion::V1_13_2).unwrap();
        let mut r13 = PacketReader::new(&out_1_13);
        r13.read_i32().unwrap();
        r13.read_i32().unwrap();
        r13.read_bool().unwrap();
        r13.read_varint().unwrap();
        let data13 = r13.read_byte_array().unwrap();
        let mut dr13 = PacketReader::new(&data13);
        assert_eq!(dr13.read_u8().unwrap(), 14);

        // Verify 26.3 direct palette uses 16 bits (max block state ID = 35722 > 32767)
        let out_26_3 =
            translate_chunk_data(0, 0, true, 0x0001, &raw_13, ProtocolVersion::V26_3).unwrap();
        let (_hm, sections_26_3, ..) = parse_1_18_plus_packet(&out_26_3, ProtocolVersion::V26_3);
        assert_eq!(sections_26_3.len(), 24);
        assert_eq!(direct_block_palette_bits(ProtocolVersion::V26_1), 15);
        assert_eq!(direct_block_palette_bits(ProtocolVersion::V26_3), 16);

        let light_1_16 =
            encode_update_light(0, 0, true, 0x0001, &raw_13, ProtocolVersion::V1_16_4).unwrap();
        let mut lr = PacketReader::new(&light_1_16);
        assert_eq!(lr.read_varint().unwrap(), 0);
        assert_eq!(lr.read_varint().unwrap(), 0);
        assert!(lr.read_bool().unwrap());
        let sky_mask = lr.read_varint().unwrap();
        let block_mask = lr.read_varint().unwrap();
        let empty_sky_mask = lr.read_varint().unwrap();
        let empty_block_mask = lr.read_varint().unwrap();
        assert_eq!(sky_mask, 0x3_FFFE); // sections 1..=17 initialized with sky light
        assert_eq!(block_mask, 0x0002); // section 0 block light
        assert_eq!(empty_sky_mask, 0x0001); // section 0 below world
        assert_eq!(empty_block_mask, 0x3_FFFD); // all non-present sections
        assert_eq!(sky_mask & empty_sky_mask, 0);
        assert_eq!(block_mask & empty_block_mask, 0);
        for _ in 0..sky_mask.count_ones() {
            assert_eq!(lr.read_byte_array().unwrap().len(), 2048);
        }
        for _ in 0..block_mask.count_ones() {
            assert_eq!(lr.read_byte_array().unwrap().len(), 2048);
        }
        assert!(lr.is_empty());
    }

    #[test]
    fn empty_void_chunk_1_8_synthesis_biomes_and_light_invariants() {
        let biomes_only = vec![1u8; 256];

        // 1.8.9 empty loaded chunk (mask=0, 256 biomes) in Overworld must synthesize mask=0x0001 with sky light
        let v1_8_loaded =
            translate_chunk_data(3, -4, true, 0x0000, &biomes_only, ProtocolVersion::V1_8_9)
                .unwrap();
        let mut r = PacketReader::new(&v1_8_loaded);
        assert_eq!(r.read_i32().unwrap(), 3);
        assert_eq!(r.read_i32().unwrap(), -4);
        assert!(r.read_bool().unwrap());
        assert_eq!(r.read_u16().unwrap(), 0x0001);
        let synth = r.read_byte_array().unwrap();
        assert_eq!(synth.len(), 8192 + 2048 + 2048 + 256);
        assert!(r.is_empty());

        // 1.8.9 empty loaded chunk in Nether must synthesize WITHOUT 2048 sky-light bytes!
        let v1_8_nether = translate_chunk_data_for_dimension(
            ProtocolVersion::V1_8_9,
            Dimension::Nether,
            3,
            -4,
            true,
            0x0000,
            &biomes_only,
        )
        .unwrap();
        let mut rn = PacketReader::new(&v1_8_nether);
        assert_eq!(rn.read_i32().unwrap(), 3);
        assert_eq!(rn.read_i32().unwrap(), -4);
        assert!(rn.read_bool().unwrap());
        assert_eq!(rn.read_u16().unwrap(), 0x0001);
        let synth_n = rn.read_byte_array().unwrap();
        assert_eq!(synth_n.len(), 8192 + 2048 + 256);
        assert!(rn.is_empty());

        // 1.8.9 explicit unload (mask=0, empty data) remains mask=0
        let v1_8_unload =
            translate_chunk_data(3, -4, true, 0x0000, &[], ProtocolVersion::V1_8_9).unwrap();
        let mut ru = PacketReader::new(&v1_8_unload);
        ru.read_i32().unwrap();
        ru.read_i32().unwrap();
        ru.read_bool().unwrap();
        assert_eq!(ru.read_u16().unwrap(), 0x0000);
        assert!(ru.read_byte_array().unwrap().is_empty());

        // 1.16.4 & 1.17.1 write biome ID 0 (minecraft:plains) instead of raw 1.8 biome byte 1
        for ver in [ProtocolVersion::V1_16_4, ProtocolVersion::V1_17_1] {
            let chunk = translate_chunk_data(0, 0, true, 0, &biomes_only, ver).unwrap();
            let mut cr = PacketReader::new(&chunk);
            cr.read_i32().unwrap();
            cr.read_i32().unwrap();
            if ver.protocol < 755 {
                cr.read_bool().unwrap();
                cr.read_varint().unwrap();
            } else {
                let len = cr.read_varint().unwrap();
                for _ in 0..len {
                    cr.read_i64().unwrap();
                }
            }
            // skip Named NBT heightmaps
            assert_eq!(cr.read_u8().unwrap(), 0x0A);
            let nlen = cr.read_u16().unwrap() as usize;
            cr.read_bytes(nlen).unwrap();
            crate::multiversion::nbt_text::read_compound_entries(&mut cr, 0).unwrap();
            assert_eq!(cr.read_varint().unwrap(), 1024);
            for _ in 0..1024 {
                assert_eq!(cr.read_varint().unwrap(), 0);
            }
        }

        // 1.17.1 UpdateLight for empty void chunk initializes sky light across sections 1..=17
        let ul_17 =
            encode_update_light(0, 0, true, 0, &biomes_only, ProtocolVersion::V1_17_1).unwrap();
        let mut lr17 = PacketReader::new(&ul_17);
        lr17.read_varint().unwrap();
        lr17.read_varint().unwrap();
        assert!(lr17.read_bool().unwrap());
        let sm = read_bitset(&mut lr17);
        let bm = read_bitset(&mut lr17);
        let esm = read_bitset(&mut lr17);
        let ebm = read_bitset(&mut lr17);
        assert_eq!(sm & esm, 0);
        assert_eq!(bm & ebm, 0);
        assert_eq!(sm, 0x3_FFFE);
        assert_eq!(bm, 0);
        assert_eq!(esm, 0x0001);
        assert_eq!(ebm, 0x3_FFFF);
        assert_eq!(lr17.read_varint().unwrap(), 17);
        for _ in 0..17 {
            assert_eq!(lr17.read_byte_array().unwrap().len(), 2048);
        }
        assert_eq!(lr17.read_varint().unwrap(), 0);
        assert!(lr17.is_empty());

        // 1.18+..=26.4+ light invariants on void and partial chunks
        let partial = sample_1_8_9_chunk();
        for ver in [
            ProtocolVersion::V1_18_2,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_4,
            ProtocolVersion::V26_4_1,
        ] {
            for raw_chunk in [biomes_only.as_slice(), partial.as_slice()] {
                let mask = if raw_chunk.len() == 256 { 0 } else { 0x0001 };
                let out = translate_chunk_data(0, 0, true, mask, raw_chunk, ver).unwrap();
                let (_hm, sections, sky_m, blk_m, esky_m, eblk_m, ..) =
                    parse_1_18_plus_packet(&out, ver);
                assert_eq!(sections.len(), 24);
                assert_eq!(sky_m & esky_m, 0);
                assert_eq!(blk_m & eblk_m, 0);
                assert_eq!(sky_m | esky_m, (1u64 << 26) - 1);
                assert_eq!(blk_m | eblk_m, (1u64 << 26) - 1);
            }
        }
    }

    #[test]
    fn v1_9_to_1_9_2_omits_block_entities_and_1_9_4_includes_it() {
        let raw = sample_1_8_9_chunk();

        for ver in [
            ProtocolVersion::V1_9,
            ProtocolVersion::V1_9_1,
            ProtocolVersion::V1_9_2,
        ] {
            let out = translate_chunk_data(4, -5, true, 0x0001, &raw, ver).unwrap();
            let mut r = PacketReader::new(&out);
            assert_eq!(r.read_i32().unwrap(), 4);
            assert_eq!(r.read_i32().unwrap(), -5);
            assert!(r.read_bool().unwrap());
            assert_eq!(r.read_varint().unwrap(), 0x0001);
            let _data = r.read_byte_array().unwrap();
            // 1.9 - 1.9.2 MUST end immediately after data byte array (NO block_entities VarInt!)
            assert!(
                r.is_empty(),
                "{ver} must NOT include trailing block_entities VarInt"
            );
        }

        // 1.9.4 (110) and 1.12.2 (340) MUST include trailing block_entities count (0)
        for ver in [ProtocolVersion::V1_9_4, ProtocolVersion::V1_12_2] {
            let out = translate_chunk_data(4, -5, true, 0x0001, &raw, ver).unwrap();
            let mut r = PacketReader::new(&out);
            assert_eq!(r.read_i32().unwrap(), 4);
            assert_eq!(r.read_i32().unwrap(), -5);
            assert!(r.read_bool().unwrap());
            assert_eq!(r.read_varint().unwrap(), 0x0001);
            let _data = r.read_byte_array().unwrap();
            assert_eq!(r.read_varint().unwrap(), 0, "{ver} must include block_entities = 0");
            assert!(r.is_empty());
        }
    }

    #[test]
    fn v1_15_to_1_16_1_3d_biome_grid_sampling() {
        // Assign distinct biome IDs to each 4x4 (x4, z4) quadrant: biome = z4 * 10 + x4 + 1
        let mut biomes = [0u8; 256];
        for z in 0..16 {
            for x in 0..16 {
                let x4 = x / 4;
                let z4 = z / 4;
                biomes[z * 16 + x] = (z4 * 10 + x4 + 1) as u8;
            }
        }
        let mut raw = sample_1_8_9_chunk();
        let len = raw.len();
        raw[len - 256..].copy_from_slice(&biomes);

        for ver in [
            ProtocolVersion::V1_15_2,
            ProtocolVersion::V1_16,
            ProtocolVersion::V1_16_1,
        ] {
            let out = translate_chunk_data(0, 0, true, 0x0001, &raw, ver).unwrap();
            let mut r = PacketReader::new(&out);
            assert_eq!(r.read_i32().unwrap(), 0);
            assert_eq!(r.read_i32().unwrap(), 0);
            assert!(r.read_bool().unwrap()); // full_chunk
            if (735..=736).contains(&ver.protocol) {
                assert!(r.read_bool().unwrap()); // ignore_old_data
            }
            assert_eq!(r.read_varint().unwrap(), 0x0001);
            // Skip Named NBT heightmaps
            assert_eq!(r.read_u8().unwrap(), 0x0A);
            let nlen = r.read_u16().unwrap() as usize;
            r.read_bytes(nlen).unwrap();
            crate::multiversion::nbt_text::read_compound_entries(&mut r, 0).unwrap();

            // Verify all 64 Y slices x 4 Z x 4 X entries sample (x4*4, z4*4)
            for _y4 in 0..64 {
                for z4 in 0..4 {
                    for x4 in 0..4 {
                        let expected = z4 * 10 + x4 + 1;
                        assert_eq!(
                            r.read_i32().unwrap(),
                            expected,
                            "biome mismatch at ({x4}, {z4}) for {ver}"
                        );
                    }
                }
            }
            let _data = r.read_byte_array().unwrap();
            assert_eq!(r.read_varint().unwrap(), 0);
            assert!(r.is_empty());
        }
    }

    #[test]
    fn v1_16_to_1_16_1_has_ignore_old_data_and_1_16_2_omits_it() {
        let raw = sample_1_8_9_chunk();

        // 1.16 (735) & 1.16.1 (736): full_chunk (bool), ignore_old_data (bool), mask (VarInt)
        for ver in [ProtocolVersion::V1_16, ProtocolVersion::V1_16_1] {
            let out = translate_chunk_data(7, -8, true, 0x0001, &raw, ver).unwrap();
            let mut r = PacketReader::new(&out);
            assert_eq!(r.read_i32().unwrap(), 7);
            assert_eq!(r.read_i32().unwrap(), -8);
            assert!(r.read_bool().unwrap()); // full_chunk
            assert!(r.read_bool().unwrap()); // ignore_old_data
            assert_eq!(r.read_varint().unwrap(), 0x0001); // primary_bit_mask
            assert_eq!(r.read_u8().unwrap(), 0x0A); // heightmaps TAG_Compound
        }

        // 1.16.2 (751) & 1.16.5 (754): full_chunk (bool), mask (VarInt) — NO ignore_old_data!
        for ver in [ProtocolVersion::V1_16_2, ProtocolVersion::V1_16_4] {
            let out = translate_chunk_data(7, -8, true, 0x0001, &raw, ver).unwrap();
            let mut r = PacketReader::new(&out);
            assert_eq!(r.read_i32().unwrap(), 7);
            assert_eq!(r.read_i32().unwrap(), -8);
            assert!(r.read_bool().unwrap()); // full_chunk
            assert_eq!(r.read_varint().unwrap(), 0x0001); // directly primary_bit_mask!
            assert_eq!(r.read_u8().unwrap(), 0x0A); // heightmaps TAG_Compound
        }
    }

    #[test]
    fn v1_18_plus_dimension_sections_and_sky_light_overworld_vs_nether_end() {
        let mut states = vec![BlockState::AIR; 4096];
        states[0] = BlockState::new(87, 0); // netherrack at (0,0,0)
        let biomes = [8u8; 256];
        let (mask_ow, raw_ow) = build_1_8_9_sections(&[(0, states.clone())], true, Some(&biomes));
        let (mask_ne, raw_ne) = build_1_8_9_sections(&[(0, states)], false, Some(&biomes));

        for ver in [
            ProtocolVersion::V1_18,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_3,
        ] {
            // Overworld: 24 chunk sections, 26 light sections, has sky light
            let ow = translate_chunk_data_for_dimension(
                ver,
                Dimension::Overworld,
                0,
                0,
                true,
                mask_ow,
                &raw_ow,
            )
            .unwrap();
            let (_hm, ow_secs, sky_m, blk_m, esky_m, eblk_m, sky_cnt, blk_cnt) =
                parse_1_18_plus_packet(&ow, ver);
            assert_eq!(ow_secs.len(), 24, "Overworld section count for {ver}");
            assert_eq!(sky_m | esky_m, (1u64 << 26) - 1);
            assert_eq!(blk_m | eblk_m, (1u64 << 26) - 1);
            assert_eq!(blk_m, 1u64 << 5); // bottom_empty(4) + border(1) + sec_idx(0) = 5
            assert_eq!(blk_cnt, 1);
            assert!(sky_cnt > 0, "Overworld must emit sky light arrays for {ver}");

            // Nether & End: 16 chunk sections, 18 light sections, NO sky light arrays
            for dim in [Dimension::Nether, Dimension::End] {
                let ne = translate_chunk_data_for_dimension(
                    ver,
                    dim,
                    0,
                    0,
                    true,
                    mask_ne,
                    &raw_ne,
                )
                .unwrap();
                let (_hm, ne_secs, sky_m, blk_m, esky_m, eblk_m, sky_cnt, blk_cnt) =
                    parse_1_18_plus_packet(&ne, ver);
                assert_eq!(ne_secs.len(), 16, "{dim:?} section count for {ver}");
                assert_eq!(sky_m, 0, "{dim:?} must have empty sky_light_mask for {ver}");
                assert_eq!(sky_cnt, 0, "{dim:?} must have 0 sky light arrays for {ver}");
                assert_eq!(esky_m, (1u64 << 18) - 1, "{dim:?} empty_sky_light_mask for {ver}");
                assert_eq!(blk_m, 1u64 << 1); // border(1) + sec_idx(0) = 1
                assert_eq!(blk_m | eblk_m, (1u64 << 18) - 1);
                assert_eq!(blk_cnt, 1);
            }
        }

        // Empty void chunk (mask=0, 256 biomes) in Nether must NOT falsely infer has_sky_light=true!
        let ul_nether = encode_update_light_for_dimension(
            ProtocolVersion::V1_17_1,
            Dimension::Nether,
            0,
            0,
            0,
            &biomes,
        )
        .unwrap();
        let mut lr = PacketReader::new(&ul_nether);
        lr.read_varint().unwrap();
        lr.read_varint().unwrap();
        assert!(lr.read_bool().unwrap());
        assert_eq!(read_bitset(&mut lr), 0); // sky_mask = 0
        assert_eq!(read_bitset(&mut lr), 0); // block_mask = 0
        assert_eq!(read_bitset(&mut lr), 0x3_FFFF); // all 18 light sections empty sky
        assert_eq!(read_bitset(&mut lr), 0x3_FFFF); // all 18 light sections empty block
        assert_eq!(lr.read_varint().unwrap(), 0); // 0 sky arrays
        assert_eq!(lr.read_varint().unwrap(), 0); // 0 block arrays
        assert!(lr.is_empty());
    }

    #[test]
    fn v1_18_plus_synthesized_all_air_void_chunk_has_full_sky_light_below_y0() {
        // Synthesized empty void chunk: primary_bit_mask = 0x0001, section 0 is ALL air (non_air_count = 0)
        let all_air = vec![BlockState::AIR; 4096];
        let biomes = [1u8; 256];
        let (mask, raw) = build_1_8_9_sections(&[(0, all_air)], true, Some(&biomes));
        assert_eq!(mask, 0x0001);

        for ver in [
            ProtocolVersion::V1_18_2,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_3,
        ] {
            let out = translate_chunk_data_for_dimension(
                ver,
                Dimension::Overworld,
                0,
                0,
                true,
                mask,
                &raw,
            )
            .unwrap();
            let (_hm, _secs, sky_m, _blk_m, esky_m, _eblk_m, sky_cnt, _blk_cnt) =
                parse_1_18_plus_packet(&out, ver);
            // Sections 0..=4 (below y=0) MUST have full sky light, NOT pitch-black empty sky!
            assert_eq!(
                sky_m,
                (1u64 << 26) - 1,
                "synthesized all-air void chunk must have full sky light below y=0 for {ver}"
            );
            assert_eq!(esky_m, 0);
            assert_eq!(sky_cnt, 26);
        }
    }

    #[test]
    fn v26_1_and_26_3_chunk_section_fluid_count() {
        let mut states = vec![BlockState::AIR; 4096];
        states[0] = BlockState::new(1, 0); // stone (non-fluid)
        states[1] = BlockState::new(8, 0); // flowing water (fluid)
        states[2] = BlockState::new(9, 0); // still water (fluid)
        states[3] = BlockState::new(10, 0); // flowing lava (fluid)
        states[4] = BlockState::new(11, 0); // still lava (fluid)
        let biomes = [1u8; 256];
        let (mask, raw) = build_1_8_9_sections(&[(0, states)], true, Some(&biomes));

        // 1.21.11 (774) does NOT include fluid_count
        let out_774 = translate_chunk_data(0, 0, true, mask, &raw, ProtocolVersion::V1_21_11).unwrap();
        let (_hm, secs_774, ..) = parse_1_18_plus_packet(&out_774, ProtocolVersion::V1_21_11);
        assert_eq!(secs_774[4].0, 5); // non_air_count
        assert_eq!(secs_774[4].1, None); // no fluid_count field before 26.1

        // 26.1 (775) & 26.3 (777) include exact non_empty_fluid_count: i16
        for ver in [ProtocolVersion::V26_1, ProtocolVersion::V26_3] {
            let out = translate_chunk_data(0, 0, true, mask, &raw, ver).unwrap();
            let (_hm, secs, ..) = parse_1_18_plus_packet(&out, ver);
            assert_eq!(secs.len(), 24);
            // Bottom empty section (y = -64..-49): non_air = 0, fluid = 0
            assert_eq!(secs[0].0, 0);
            assert_eq!(secs[0].1, Some(0));
            // Section 0 (y = 0..15, index 4): non_air = 5, fluid = 4
            assert_eq!(secs[4].0, 5, "non_air_count mismatch for {ver}");
            assert_eq!(secs[4].1, Some(4), "fluid_count mismatch for {ver}");
            // Empty top section: non_air = 0, fluid = 0
            assert_eq!(secs[23].0, 0);
            assert_eq!(secs[23].1, Some(0));
        }
    }

    #[test]
    fn motion_blocking_heightmap_ignores_pass_through_and_counts_fluids() {
        let mut states = vec![BlockState::AIR; 4096];
        let idx = |x: usize, y: usize, z: usize| (y << 8) | (z << 4) | x;

        // Column (0, 0): stone at y=2, torch (50) at y=5, flower (37) at y=6, carpet (171) at y=7
        // MOTION_BLOCKING must report y=2 -> height = 2 + 1 + 64 = 67 (ignoring torch/flower/carpet!)
        states[idx(0, 2, 0)] = BlockState::new(1, 0);
        states[idx(0, 5, 0)] = BlockState::new(50, 5);
        states[idx(0, 6, 0)] = BlockState::new(37, 0);
        states[idx(0, 7, 0)] = BlockState::new(171, 0);

        // Column (1, 0): stone at y=2, still water (9) at y=8
        // MOTION_BLOCKING MUST include fluids -> height = 8 + 1 + 64 = 73!
        states[idx(1, 2, 0)] = BlockState::new(1, 0);
        states[idx(1, 8, 0)] = BlockState::new(9, 0);

        // Column (2, 0): only tall grass (31) at y=4 -> no motion-blocking block -> height = 0
        states[idx(2, 4, 0)] = BlockState::new(31, 1);

        let biomes = [1u8; 256];
        let (mask, raw) = build_1_8_9_sections(&[(0, states)], true, Some(&biomes));
        let out = translate_chunk_data(0, 0, true, mask, &raw, ProtocolVersion::V1_21_5).unwrap();
        let (hm_longs, ..) = parse_1_18_plus_packet(&out, ProtocolVersion::V1_21_5);
        let heights = unpack_non_spanning(&hm_longs, 9, 256);

        assert_eq!(heights[0], 67, "pass-through blocks above stone must not raise heightmap");
        assert_eq!(heights[1], 73, "water must count toward MOTION_BLOCKING heightmap");
        assert_eq!(heights[2], 0, "column with only tall grass has height 0");
    }

    #[test]
    fn neighbor_aware_block_translation_across_modern_versions() {
        let mut sec0 = vec![BlockState::AIR; 4096];
        let mut sec1 = vec![BlockState::AIR; 4096];
        let idx = |x: usize, y: usize, z: usize| (y << 8) | (z << 4) | x;

        // 1. Oak fence at (2,1,2) with oak fence to North (2,1,1), stone to East (3,1,2),
        //    and nether brick fence to South (2,1,3) (must NOT connect to oak fence!).
        sec0[idx(2, 1, 2)] = BlockState::new(85, 0);
        sec0[idx(2, 1, 1)] = BlockState::new(85, 0);
        sec0[idx(3, 1, 2)] = BlockState::new(1, 0);
        sec0[idx(2, 1, 3)] = BlockState::new(113, 0);

        // 2. Glass pane at (6,1,2) with stained glass (95) to West (5,1,2) and glass pane to South (6,1,3).
        sec0[idx(6, 1, 2)] = BlockState::new(102, 0);
        sec0[idx(5, 1, 2)] = BlockState::new(95, 14);
        sec0[idx(6, 1, 3)] = BlockState::new(102, 0);

        // 3. Oak door spanning section boundary y=15 (sec0) and y=16 (sec1):
        //    lower half: facing=South (1) | open (4) = 5
        //    upper half: upper (8) | hinge=Right (1) | powered (2) = 11
        sec0[idx(4, 15, 4)] = BlockState::new(64, 5);
        sec1[idx(4, 0, 4)] = BlockState::new(64, 11);

        // 4. Double chest facing North (meta=2) at (8,1,2) and (9,1,2):
        //    (8,1,2) has partner to East (North CW) -> Left; (9,1,2) has partner to West (North CCW) -> Right.
        sec0[idx(8, 1, 2)] = BlockState::new(54, 2);
        sec0[idx(9, 1, 2)] = BlockState::new(54, 2);

        // 5. Outer-left corner stairs at (11,1,5) facing North (meta=3) with stair at (11,1,4) facing West (meta=1)
        sec0[idx(11, 1, 5)] = BlockState::new(53, 3);
        sec0[idx(11, 1, 4)] = BlockState::new(53, 1);

        // 6. Straight cobblestone wall line along E-W at (3,1,8), (4,1,8), (5,1,8) with solid stone at (4,2,8):
        //    middle wall (4,1,8) connects E+W as WallSide::Tall with up=false!
        sec0[idx(3, 1, 8)] = BlockState::new(139, 0);
        sec0[idx(4, 1, 8)] = BlockState::new(139, 0);
        sec0[idx(5, 1, 8)] = BlockState::new(139, 0);
        sec0[idx(4, 2, 8)] = BlockState::new(1, 0);

        // 7. Snowy grass block at (1,1,10) with snow layer (78) directly above at (1,2,10)
        sec0[idx(1, 1, 10)] = BlockState::new(2, 0);
        sec0[idx(1, 2, 10)] = BlockState::new(78, 0);

        // 8. Fence gate facing South (meta=0, spans E-W) at (8,1,10) next to cobblestone wall at (9,1,10) -> in_wall=true
        sec0[idx(8, 1, 10)] = BlockState::new(107, 0);
        sec0[idx(9, 1, 10)] = BlockState::new(139, 0);

        // 9. Vine (106, meta=4 -> north) at (12,1,10) with solid stone directly above at (12,2,10) -> up=true
        sec0[idx(12, 1, 10)] = BlockState::new(106, 4);
        sec0[idx(12, 2, 10)] = BlockState::new(1, 0);

        let biomes = [1u8; 256];
        let (mask, raw) = build_1_8_9_sections(&[(0, sec0), (1, sec1)], true, Some(&biomes));

        // Verify 1.13 (393) via encode_1_9_to_1_13
        let out_1_13 = translate_chunk_data(0, 0, true, mask, &raw, ProtocolVersion::V1_13).unwrap();
        let mut r13 = PacketReader::new(&out_1_13);
        r13.read_i32().unwrap();
        r13.read_i32().unwrap();
        r13.read_bool().unwrap();
        assert_eq!(r13.read_varint().unwrap(), mask as i32);
        let data13 = r13.read_byte_array().unwrap();
        let mut dr13 = PacketReader::new(&data13);
        // Decode 1.13 section 0 (spanning bit-packed)
        let bpe13 = dr13.read_u8().unwrap() as usize;
        assert!((4..=8).contains(&bpe13));
        let pal_len13 = dr13.read_varint().unwrap() as usize;
        let mut pal13 = Vec::with_capacity(pal_len13);
        for _ in 0..pal_len13 {
            pal13.push(dr13.read_varint().unwrap());
        }
        let expected_fence_13 = blocks::translate_connected_horizontal_block(
            BlockState::new(85, 0),
            true,
            true,
            false,
            false,
            ProtocolVersion::V1_13,
        )
        .unwrap();
        let expected_door_lower_13 =
            blocks::translate_door_pair(64, 5, 11, false, ProtocolVersion::V1_13).unwrap();
        assert!(pal13.contains(&expected_fence_13), "1.13 must contain connected fence state");
        assert!(
            pal13.contains(&expected_door_lower_13),
            "1.13 must contain merged lower door state"
        );

        // Verify exact block positions across 1.20.6, 1.21.5, 26.1, 26.3
        for ver in [
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_3,
        ] {
            let out = translate_chunk_data(0, 0, true, mask, &raw, ver).unwrap();
            let (_hm, secs, ..) = parse_1_18_plus_packet(&out, ver);
            let s0 = &secs[4].2; // y = 0..15
            let s1 = &secs[5].2; // y = 16..31

            // 1. Fence N+E connected, S not connected to nether brick fence
            let exp_fence = blocks::translate_connected_horizontal_block(
                BlockState::new(85, 0),
                true,
                true,
                false,
                false,
                ver,
            )
            .unwrap();
            assert_eq!(s0[idx(2, 1, 2)], exp_fence, "fence mismatch for {ver}");

            // 2. Glass pane W+S connected
            let exp_pane = blocks::translate_connected_horizontal_block(
                BlockState::new(102, 0),
                false,
                false,
                true,
                true,
                ver,
            )
            .unwrap();
            assert_eq!(s0[idx(6, 1, 2)], exp_pane, "glass pane mismatch for {ver}");

            // 3. Cross-section door pair lower (sec0 y=15) + upper (sec1 y=0)
            let exp_door_lower = blocks::translate_door_pair(64, 5, 11, false, ver).unwrap();
            let exp_door_upper = blocks::translate_door_pair(64, 5, 11, true, ver).unwrap();
            assert_eq!(s0[idx(4, 15, 4)], exp_door_lower, "door lower mismatch for {ver}");
            assert_eq!(s1[idx(4, 0, 4)], exp_door_upper, "door upper mismatch for {ver}");

            // 4. Double chest Left + Right
            let exp_chest_l =
                blocks::translate_connected_chest(BlockState::new(54, 2), ChestType::Left, ver)
                    .unwrap();
            let exp_chest_r =
                blocks::translate_connected_chest(BlockState::new(54, 2), ChestType::Right, ver)
                    .unwrap();
            assert_eq!(s0[idx(8, 1, 2)], exp_chest_l, "chest left mismatch for {ver}");
            assert_eq!(s0[idx(9, 1, 2)], exp_chest_r, "chest right mismatch for {ver}");

            // 5. Outer-left corner stair
            let exp_stair = blocks::translate_connected_stairs(
                BlockState::new(53, 3),
                StairShape::OuterLeft,
                ver,
            )
            .unwrap();
            assert_eq!(s0[idx(11, 1, 5)], exp_stair, "stair corner mismatch for {ver}");

            // 6. Straight wall under solid stone: E=Tall, W=Tall, up=false
            let exp_wall = blocks::translate_connected_wall(
                BlockState::new(139, 0),
                WallSide::None,
                WallSide::Tall,
                WallSide::None,
                WallSide::Tall,
                false,
                ver,
            )
            .unwrap();
            assert_eq!(s0[idx(4, 1, 8)], exp_wall, "wall mismatch for {ver}");

            // 7. Snowy grass block
            let exp_snowy =
                blocks::translate_connected_snowy(BlockState::new(2, 0), true, ver).unwrap();
            assert_eq!(s0[idx(1, 1, 10)], exp_snowy, "snowy grass mismatch for {ver}");

            // 8. Fence gate in_wall=true
            let exp_gate =
                blocks::translate_connected_fence_gate(BlockState::new(107, 0), true, ver).unwrap();
            assert_eq!(s0[idx(8, 1, 10)], exp_gate, "fence gate in_wall mismatch for {ver}");

            // 9. Vine under solid stone ceiling: up=true
            let exp_vine =
                blocks::translate_connected_vine(BlockState::new(106, 4), true, ver).unwrap();
            assert_eq!(s0[idx(12, 1, 10)], exp_vine, "ceiling vine mismatch for {ver}");
        }
    }

    #[test]
    fn v26_3_light_masks_use_java_bitset_byte_array_format() {
        let raw = sample_1_8_9_chunk();

        // 26.2 (776): light masks still use VarInt(long_count) + i64[] big-endian.
        let out_26_2 = translate_chunk_data(0, 0, true, 0x0001, &raw, ProtocolVersion::V26_2).unwrap();
        let mut r262 = PacketReader::new(&out_26_2);
        r262.read_i32().unwrap();
        r262.read_i32().unwrap();
        assert_eq!(r262.read_varint().unwrap(), 1);
        assert_eq!(r262.read_varint().unwrap(), 4);
        let hm_len = r262.read_varint().unwrap() as usize;
        for _ in 0..hm_len {
            r262.read_i64().unwrap();
        }
        let _ = r262.read_byte_array().unwrap();
        assert_eq!(r262.read_varint().unwrap(), 0);
        // sky_mask = bits 5..=25 = 0x03FF_FFE0 -> 1 long (8 bytes)
        assert_eq!(r262.read_varint().unwrap(), 1);
        assert_eq!(r262.read_i64().unwrap() as u64, 0x03FF_FFE0);
        // block_mask = 1 << 5 = 0x20 -> 1 long (8 bytes)
        assert_eq!(r262.read_varint().unwrap(), 1);
        assert_eq!(r262.read_i64().unwrap() as u64, 0x20);

        // 26.3 (777): light masks use Java BitSet.toByteArray() (VarInt byte_len + minimal LE bytes)!
        let out_26_3 = translate_chunk_data(0, 0, true, 0x0001, &raw, ProtocolVersion::V26_3).unwrap();
        let mut r263 = PacketReader::new(&out_26_3);
        r263.read_i32().unwrap();
        r263.read_i32().unwrap();
        assert_eq!(r263.read_varint().unwrap(), 1);
        assert_eq!(r263.read_varint().unwrap(), 4);
        let hm_len3 = r263.read_varint().unwrap() as usize;
        for _ in 0..hm_len3 {
            r263.read_i64().unwrap();
        }
        let _ = r263.read_byte_array().unwrap();
        assert_eq!(r263.read_varint().unwrap(), 0);
        // sky_mask = 0x03FF_FFE0 -> 4 LE bytes: [0xE0, 0xFF, 0xFF, 0x03]
        assert_eq!(r263.read_byte_array().unwrap(), vec![0xE0, 0xFF, 0xFF, 0x03]);
        // block_mask = 0x20 (bit 5) -> 1 LE byte: [0x20]
        assert_eq!(r263.read_byte_array().unwrap(), vec![0x20]);
        // empty_sky_mask = 0x1F (bits 0..=4) -> 1 LE byte: [0x1F]
        assert_eq!(r263.read_byte_array().unwrap(), vec![0x1F]);
        // empty_block_mask = 0x03FF_FFDF -> 4 LE bytes: [0xDF, 0xFF, 0xFF, 0x03]
        assert_eq!(r263.read_byte_array().unwrap(), vec![0xDF, 0xFF, 0xFF, 0x03]);

        // Nether on 26.3: sky_mask == 0 -> empty byte array [VarInt(0)], empty_sky == 0x3_FFFF -> 3 bytes [0xFF, 0xFF, 0x03]
        let mut states = vec![BlockState::AIR; 4096];
        states[0] = BlockState::new(87, 0);
        let biomes = [8u8; 256];
        let (mask_ne, raw_ne) = build_1_8_9_sections(&[(0, states)], false, Some(&biomes));
        let out_ne = translate_chunk_data_for_dimension(
            ProtocolVersion::V26_3,
            Dimension::Nether,
            0,
            0,
            true,
            mask_ne,
            &raw_ne,
        )
        .unwrap();
        let mut rne = PacketReader::new(&out_ne);
        rne.read_i32().unwrap();
        rne.read_i32().unwrap();
        assert_eq!(rne.read_varint().unwrap(), 1);
        assert_eq!(rne.read_varint().unwrap(), 4);
        let hm_ne = rne.read_varint().unwrap() as usize;
        for _ in 0..hm_ne {
            rne.read_i64().unwrap();
        }
        let _ = rne.read_byte_array().unwrap();
        assert_eq!(rne.read_varint().unwrap(), 0);
        assert_eq!(rne.read_byte_array().unwrap(), Vec::<u8>::new()); // sky_mask = 0
        assert_eq!(rne.read_byte_array().unwrap(), vec![0x02]); // block_mask = 1 << 1
        assert_eq!(rne.read_byte_array().unwrap(), vec![0xFF, 0xFF, 0x03]); // empty_sky = 0x3_FFFF
        assert_eq!(rne.read_byte_array().unwrap(), vec![0xFD, 0xFF, 0x03]); // empty_block = 0x3_FFFD
    }

    #[test]
    fn v1_12_chunk_with_beds_emits_minecraft_bed_block_entities() {
        let mut sec0 = vec![BlockState::AIR; 4096];
        let idx = |x: usize, y: usize, z: usize| (y << 8) | (z << 4) | x;
        // Foot of bed at local (3, 5, 7) and head of bed at local (3, 5, 8)
        sec0[idx(3, 5, 7)] = BlockState::new(26, 0);
        sec0[idx(3, 5, 8)] = BlockState::new(26, 8);
        let biomes = [1u8; 256];
        let (mask, raw) = build_1_8_9_sections(&[(0, sec0)], true, Some(&biomes));

        // 1.12 (335) and 1.12.2 (340): MUST emit 2 `minecraft:bed` block entities with color=14
        for ver in [ProtocolVersion::V1_12, ProtocolVersion::V1_12_2] {
            let out = translate_chunk_data(2, -3, true, mask, &raw, ver).unwrap();
            let mut r = PacketReader::new(&out);
            assert_eq!(r.read_i32().unwrap(), 2);
            assert_eq!(r.read_i32().unwrap(), -3);
            assert!(r.read_bool().unwrap());
            assert_eq!(r.read_varint().unwrap(), mask as i32);
            let _data = r.read_byte_array().unwrap();
            assert_eq!(r.read_varint().unwrap(), 2, "expected 2 bed block entities on {ver}");

            let mut coords = Vec::new();
            for _ in 0..2 {
                assert_eq!(r.read_u8().unwrap(), 0x0A); // Named root TAG_Compound
                let nlen = r.read_u16().unwrap() as usize;
                r.read_bytes(nlen).unwrap();
                let entries =
                    crate::multiversion::nbt_text::read_compound_entries(&mut r, 0).unwrap();
                assert!(entries
                    .iter()
                    .any(|(k, v)| k == "id" && *v == NbtValue::String("minecraft:bed".to_string())));
                assert!(entries
                    .iter()
                    .any(|(k, v)| k == "color" && *v == NbtValue::Int(14)));
                let x = entries
                    .iter()
                    .find_map(|(k, v)| match (k.as_str(), v) {
                        ("x", NbtValue::Int(i)) => Some(*i),
                        _ => None,
                    })
                    .unwrap();
                let y = entries
                    .iter()
                    .find_map(|(k, v)| match (k.as_str(), v) {
                        ("y", NbtValue::Int(i)) => Some(*i),
                        _ => None,
                    })
                    .unwrap();
                let z = entries
                    .iter()
                    .find_map(|(k, v)| match (k.as_str(), v) {
                        ("z", NbtValue::Int(i)) => Some(*i),
                        _ => None,
                    })
                    .unwrap();
                coords.push((x, y, z));
            }
            assert!(r.is_empty());
            assert_eq!(coords, vec![(2 * 16 + 3, 5, -3 * 16 + 7), (2 * 16 + 3, 5, -3 * 16 + 8)]);
        }

        // 1.11.2 (316) must NOT emit bed tile entities (count == 0)
        {
            let out = translate_chunk_data(2, -3, true, mask, &raw, ProtocolVersion::V1_11_2).unwrap();
            let mut r = PacketReader::new(&out);
            r.read_i32().unwrap();
            r.read_i32().unwrap();
            r.read_bool().unwrap();
            r.read_varint().unwrap();
            let _data = r.read_byte_array().unwrap();
            assert_eq!(r.read_varint().unwrap(), 0, "no bed BEs on 1.11.2");
            assert!(r.is_empty());
        }

        // 1.13 (393) emits 2 `minecraft:bed` Named NBT block entities (without 1.12 `color` tag)
        {
            let out = translate_chunk_data(2, -3, true, mask, &raw, ProtocolVersion::V1_13).unwrap();
            let mut r = PacketReader::new(&out);
            r.read_i32().unwrap();
            r.read_i32().unwrap();
            r.read_bool().unwrap();
            r.read_varint().unwrap();
            let _data = r.read_byte_array().unwrap();
            assert_eq!(r.read_varint().unwrap(), 2, "expected 2 bed BEs on 1.13");
            for _ in 0..2 {
                assert_eq!(r.read_u8().unwrap(), 0x0A);
                let nlen = r.read_u16().unwrap() as usize;
                r.read_bytes(nlen).unwrap();
                let entries =
                    crate::multiversion::nbt_text::read_compound_entries(&mut r, 0).unwrap();
                assert!(entries
                    .iter()
                    .any(|(k, v)| k == "id" && *v == NbtValue::String("minecraft:bed".to_string())));
                assert!(!entries.iter().any(|(k, _)| k == "color"));
            }
            assert!(r.is_empty());
        }

        // 1.18–26.1 emit 2 `minecraft:bed` inline BEs with exact per-era type_id; 26.2+ emit 0!
        for (ver, expected_count, expected_type_id) in [
            (ProtocolVersion::V1_18_2, 2usize, Some(23)),
            (ProtocolVersion::V1_20_4, 2, Some(24)),
            (ProtocolVersion::V1_21_4, 2, Some(25)),
            (ProtocolVersion::V26_1, 2, Some(25)),
            (ProtocolVersion::V26_2, 0, None),
            (ProtocolVersion::V26_3, 0, None),
        ] {
            let out = translate_chunk_data(2, -3, true, mask, &raw, ver).unwrap();
            let mut r = PacketReader::new(&out);
            r.read_i32().unwrap();
            r.read_i32().unwrap();
            if ver.uses_1_21_5_chunk_format() {
                let hm_cnt = r.read_varint().unwrap();
                for _ in 0..hm_cnt {
                    r.read_varint().unwrap();
                    let lcnt = r.read_varint().unwrap();
                    for _ in 0..lcnt {
                        r.read_i64().unwrap();
                    }
                }
            } else {
                assert_eq!(r.read_u8().unwrap(), 0x0A);
                if !ver.uses_network_nbt() {
                    let nlen = r.read_u16().unwrap() as usize;
                    r.read_bytes(nlen).unwrap();
                }
                let _ = crate::multiversion::nbt_text::read_compound_entries(&mut r, 0).unwrap();
            }
            let _data = r.read_byte_array().unwrap();
            let be_cnt = r.read_varint().unwrap() as usize;
            assert_eq!(be_cnt, expected_count, "bed BE count mismatch on {ver}");
            for _ in 0..be_cnt {
                let packed_xz = r.read_u8().unwrap();
                let y = r.read_i16().unwrap();
                let tid = r.read_varint().unwrap();
                let tag = r.read_u8().unwrap();
                assert_eq!(y, 5);
                assert_eq!(packed_xz >> 4, 3);
                assert_eq!(Some(tid), expected_type_id, "bed type_id mismatch on {ver}");
                assert_eq!(tag, 0x00, "bed BE tag should be null 0x00 on {ver}");
            }
        }
    }

    #[test]
    fn block_entities_skulls_signs_banners_potted_double_plants_biomes_and_sky_light() {
        // Verify authoritative block_entity_type_id across all 4 protocol eras
        assert_eq!(generated::block_entity_type_id(757, "chest"), Some(1));
        assert_eq!(generated::block_entity_type_id(757, "bed"), Some(23));
        assert_eq!(generated::block_entity_type_id(761, "bed"), Some(24));
        assert_eq!(generated::block_entity_type_id(768, "bed"), Some(25));
        assert_eq!(generated::block_entity_type_id(775, "bed"), Some(25));
        assert_eq!(generated::block_entity_type_id(776, "bed"), None);
        assert_eq!(generated::block_entity_type_id(777, "bed"), None);
        assert_eq!(generated::block_entity_type_id(777, "skull"), Some(16));
        assert_eq!(generated::block_entity_type_id(777, "sign"), Some(7));

        // Verify potted_block_state_id for string & numeric item IDs across epochs
        assert_eq!(
            generated::potted_block_state_id(393, "minecraft:red_flower", 0),
            Some(5274)
        );
        assert_eq!(generated::potted_block_state_id(393, "38", 0), Some(5274));
        assert_eq!(
            generated::potted_block_state_id(763, "minecraft:sapling", 1),
            Some(8570)
        );
        assert_eq!(generated::potted_block_state_id(763, "6", 1), Some(8570));
        assert_eq!(
            generated::potted_block_state_id(775, "minecraft:tallgrass", 2),
            Some(10640)
        );
        assert_eq!(generated::potted_block_state_id(777, "31", 2), Some(12383));

        // Build floating-island chunk: section 0 (y=0..15) has air at y=0 with sky_light=15
        // and blocks at y=4..6: chest, ender_chest, skull, sign, banner, flower_pot, double_plant, fire, wire, tripwire
        let mut raw = Vec::new();
        let mut block_ids = vec![0u16; 4096];
        let mut set_blk = |x: usize, y: usize, z: usize, id: u16, meta: u8| {
            let idx = (y << 8) | (z << 4) | x;
            block_ids[idx] = (id << 4) | (meta as u16);
        };
        set_blk(1, 5, 1, 54, 2); // chest
        set_blk(2, 5, 1, 130, 3); // ender_chest
        set_blk(3, 5, 1, 144, 1); // floor skull
        set_blk(4, 5, 1, 63, 0); // standing sign
        set_blk(5, 5, 1, 176, 0); // standing banner
        set_blk(6, 5, 1, 140, 0); // flower_pot
        set_blk(7, 4, 1, 2, 0); // grass_block below double plant
        set_blk(7, 5, 1, 175, 4); // rose bush lower
        set_blk(7, 6, 1, 175, 8); // double plant upper (meta 8 -> inherits rose bush!)
        set_blk(8, 5, 1, 51, 0); // fire
        set_blk(9, 5, 1, 55, 5); // redstone wire
        set_blk(10, 5, 1, 132, 0); // tripwire

        for &val in &block_ids {
            raw.extend_from_slice(&val.to_le_bytes());
        }
        raw.extend_from_slice(&[0x00u8; 2048]); // block light
        raw.extend_from_slice(&[0xFFu8; 2048]); // sky light (y=0 has sky light 15 -> floating island!)
        let mut biomes = [1u8; 256];
        biomes[0] = 2; // desert
        biomes[1] = 4; // forest
        biomes[2] = 255; // invalid -> sanitized to plains!
        raw.extend_from_slice(&biomes);

        let skull_nbt = NbtValue::encode_named_compound(
            "",
            &[
                ("id".to_string(), NbtValue::String("Skull".to_string())),
                ("x".to_string(), NbtValue::Int(3)),
                ("y".to_string(), NbtValue::Int(5)),
                ("z".to_string(), NbtValue::Int(1)),
                ("SkullType".to_string(), NbtValue::Byte(3)),
                ("Rot".to_string(), NbtValue::Byte(4)),
                (
                    "SkullOwner".to_string(),
                    NbtValue::Compound(vec![
                        (
                            "Id".to_string(),
                            NbtValue::String("01234567-89ab-cdef-0123-456789abcdef".to_string()),
                        ),
                        ("Name".to_string(), NbtValue::String("Alex".to_string())),
                        (
                            "Properties".to_string(),
                            NbtValue::Compound(vec![(
                                "textures".to_string(),
                                NbtValue::List(vec![NbtValue::Compound(vec![(
                                    "Value".to_string(),
                                    NbtValue::String("base64tex".to_string()),
                                )])]),
                            )]),
                        ),
                    ]),
                ),
            ],
        );
        let sign_nbt = NbtValue::encode_named_compound(
            "",
            &[
                ("id".to_string(), NbtValue::String("Sign".to_string())),
                ("x".to_string(), NbtValue::Int(4)),
                ("y".to_string(), NbtValue::Int(5)),
                ("z".to_string(), NbtValue::Int(1)),
                ("Text1".to_string(), NbtValue::String("\"Line 1\"".to_string())),
                ("Text2".to_string(), NbtValue::String("\"Line 2\"".to_string())),
                ("Text3".to_string(), NbtValue::String("\"\"".to_string())),
                ("Text4".to_string(), NbtValue::String("\"\"".to_string())),
            ],
        );
        let banner_nbt = NbtValue::encode_named_compound(
            "",
            &[
                ("id".to_string(), NbtValue::String("Banner".to_string())),
                ("x".to_string(), NbtValue::Int(5)),
                ("y".to_string(), NbtValue::Int(5)),
                ("z".to_string(), NbtValue::Int(1)),
                ("Base".to_string(), NbtValue::Int(1)), // 1.8 red -> 1.13+ 14
                (
                    "Patterns".to_string(),
                    NbtValue::List(vec![NbtValue::Compound(vec![
                        ("Pattern".to_string(), NbtValue::String("bs".to_string())),
                        ("Color".to_string(), NbtValue::Int(15)), // 1.8 white -> 1.13+ 0 ("white")
                    ])]),
                ),
            ],
        );
        let pot_nbt = NbtValue::encode_named_compound(
            "",
            &[
                ("id".to_string(), NbtValue::String("FlowerPot".to_string())),
                ("x".to_string(), NbtValue::Int(6)),
                ("y".to_string(), NbtValue::Int(5)),
                ("z".to_string(), NbtValue::Int(1)),
                (
                    "Item".to_string(),
                    NbtValue::String("minecraft:red_flower".to_string()),
                ),
                ("Data".to_string(), NbtValue::Int(0)),
            ],
        );
        let extras = vec![
            WireBlockEntity {
                x: 3,
                y: 5,
                z: 1,
                id: "Skull".to_string(),
                nbt: skull_nbt,
            },
            WireBlockEntity {
                x: 4,
                y: 5,
                z: 1,
                id: "Sign".to_string(),
                nbt: sign_nbt,
            },
            WireBlockEntity {
                x: 5,
                y: 5,
                z: 1,
                id: "Banner".to_string(),
                nbt: banner_nbt,
            },
            WireBlockEntity {
                x: 6,
                y: 5,
                z: 1,
                id: "FlowerPot".to_string(),
                nbt: pot_nbt,
            },
        ];

        // Verify 1.18.2..=26.3 chunk translation: 5 rendered BEs (chest, ender_chest, skull, sign, banner; NO flower_pot!),
        // potted poppy in block palette, double plant upper == lower - 1, and below-y=0 sky light present!
        for ver in [
            ProtocolVersion::V1_18_2,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_3,
        ] {
            let out = translate_chunk_data_with_block_entities(
                ver,
                Dimension::Overworld,
                true,
                0,
                0,
                true,
                0x0001,
                &raw,
                &extras,
            )
            .unwrap();
            let (_hm, sections, sky_m, _blk_m, esky_m, _eblk_m, sky_cnt, _blk_cnt) =
                parse_1_18_plus_packet(&out, ver);
            assert_eq!(sky_m & esky_m, 0);
            assert_eq!(
                sky_m & 0x1F,
                0x1F,
                "floating island must propagate full sky light to bottom 5 sections (light_idx 0..=4) on {ver}"
            );
            assert!(
                sky_cnt >= 5,
                "expected at least 5 sky light arrays on {ver}, got {sky_cnt}"
            );

            // Verify section 4 (y=0..15) contains potted_poppy state and rose_bush upper == lower - 1
            let sec_states = &sections[4].2;
            let pot_idx = (5 << 8) | (1 << 4) | 6;
            let expected_poppy = generated::potted_block_state_id(ver.protocol, "38", 0).unwrap();
            assert_eq!(
                sec_states[pot_idx], expected_poppy,
                "flower_pot must translate to potted_poppy state on {ver}"
            );
            let dp_lower = sec_states[(5 << 8) | (1 << 4) | 7];
            let dp_upper = sec_states[(6 << 8) | (1 << 4) | 7];
            assert_eq!(
                dp_upper,
                dp_lower - 1,
                "double plant upper half must match lower species - 1 on {ver}"
            );

            // Explicitly verify inline block entities count == 5 and exact converted NBT tags
            let mut pr = PacketReader::new(&out);
            let _cx = pr.read_i32().unwrap();
            let _cz = pr.read_i32().unwrap();
            if ver.uses_1_21_5_chunk_format() {
                let hm_cnt = pr.read_varint().unwrap();
                for _ in 0..hm_cnt {
                    pr.read_varint().unwrap();
                    let lcnt = pr.read_varint().unwrap();
                    for _ in 0..lcnt {
                        pr.read_i64().unwrap();
                    }
                }
            } else {
                assert_eq!(pr.read_u8().unwrap(), 0x0A);
                if !ver.uses_network_nbt() {
                    let nlen = pr.read_u16().unwrap() as usize;
                    pr.read_bytes(nlen).unwrap();
                }
                let _ = crate::multiversion::nbt_text::read_compound_entries(&mut pr, 0).unwrap();
            }
            let _sec_bytes = pr.read_byte_array().unwrap();
            let be_cnt = pr.read_varint().unwrap() as usize;
            assert_eq!(be_cnt, 5, "expected 5 inline BEs (no flower_pot!) on {ver}");
            let mut saw_skull_profile = false;
            let mut saw_sign_front_text = false;
            let mut saw_banner_patterns = false;
            for _ in 0..be_cnt {
                let _packed_xz = pr.read_u8().unwrap();
                let y = pr.read_i16().unwrap();
                let tid = pr.read_varint().unwrap();
                assert_eq!(y, 5);
                let tag = pr.read_u8().unwrap();
                if tag == 0x0A {
                    if !ver.uses_network_nbt() {
                        let nlen = pr.read_u16().unwrap() as usize;
                        pr.read_bytes(nlen).unwrap();
                    }
                    let entries =
                        crate::multiversion::nbt_text::read_compound_entries(&mut pr, 0).unwrap();
                    if Some(tid) == generated::block_entity_type_id(ver.protocol, "skull") {
                        if ver.protocol >= 766 {
                            saw_skull_profile = entries.iter().any(|(k, _)| k == "profile");
                        } else {
                            saw_skull_profile = entries.iter().any(|(k, _)| k == "SkullOwner");
                        }
                    } else if Some(tid) == generated::block_entity_type_id(ver.protocol, "sign") {
                        if ver.protocol >= 763 {
                            saw_sign_front_text = entries.iter().any(|(k, _)| k == "front_text");
                        } else {
                            saw_sign_front_text = entries.iter().any(|(k, _)| k == "Text1");
                        }
                    } else if Some(tid) == generated::block_entity_type_id(ver.protocol, "banner") {
                        if ver.protocol >= 766 {
                            saw_banner_patterns = entries.iter().any(|(k, _)| k == "patterns");
                        } else {
                            saw_banner_patterns = entries.iter().any(|(k, _)| k == "Patterns");
                        }
                    }
                } else {
                    assert_eq!(tag, 0x00);
                }
            }
            assert!(saw_skull_profile, "missing converted skull NBT on {ver}");
            assert!(saw_sign_front_text, "missing converted sign NBT on {ver}");
            assert!(saw_banner_patterns, "missing converted banner NBT on {ver}");
        }
    }

    #[test]
    fn sign_1_21_5_formatting_legacy_json_mob_spawner_trapped_chest_and_banner_overflow() {
        // 1. Sign formatting: 1.21.5+ emits styled NBT compounds; 1.12.2 emits legacy JSON; 1.16.4 preserves hex
        let raw_sign = NbtValue::encode_named_compound(
            "",
            &[
                ("id".to_string(), NbtValue::String("Sign".to_string())),
                ("x".to_string(), NbtValue::Int(1)),
                ("y".to_string(), NbtValue::Int(64)),
                ("z".to_string(), NbtValue::Int(2)),
                ("Text1".to_string(), NbtValue::String("§c§lBED WARS".to_string())),
                (
                    "Text2".to_string(),
                    NbtValue::String(
                        ChatComponent::text("Hex")
                            .with_hex_color("#FFAA00")
                            .to_json_string(),
                    ),
                ),
                ("Text3".to_string(), NbtValue::String(String::new())),
                ("Text4".to_string(), NbtValue::String(String::new())),
            ],
        );

        let sign_770 = convert_block_entity_nbt_for_version(
            "sign",
            1,
            64,
            2,
            &raw_sign,
            ProtocolVersion::V1_21_5,
        )
        .unwrap();
        let mut r770 = PacketReader::new(&sign_770);
        assert_eq!(r770.read_u8().unwrap(), 0x0A);
        let entries770 = read_compound_entries(&mut r770, 0).unwrap();
        let (_, NbtValue::Compound(ft)) =
            entries770.iter().find(|(k, _)| k == "front_text").unwrap()
        else {
            panic!("expected front_text compound");
        };
        let (_, NbtValue::List(msgs)) = ft.iter().find(|(k, _)| k == "messages").unwrap() else {
            panic!("expected messages list");
        };
        assert_eq!(msgs.len(), 4);
        assert!(
            matches!(&msgs[0], NbtValue::Compound(_)),
            "1.21.5+ sign line must be NBT compound preserving styling, got {:?}",
            msgs[0]
        );
        // Verify styled line 0 contains red & bold!
        let line0_raw = msgs[0].encode_network();
        let dec0 = crate::multiversion::nbt_text::decode_chat_component_nbt(&mut PacketReader::new(
            &line0_raw,
        ))
        .unwrap();
        assert_eq!(dec0.to_plain_text(), "BED WARS");
        assert!(
            dec0.color == Some(a05777mc_types::ChatColor::Red)
                || dec0
                    .extra
                    .iter()
                    .any(|e| e.color == Some(a05777mc_types::ChatColor::Red) && e.bold == Some(true))
        );

        // 1.12.2 (340): Text1 converted to JSON, Text2 hex color downgraded to gold!
        let sign_340 = convert_block_entity_nbt_for_version(
            "sign",
            1,
            64,
            2,
            &raw_sign,
            ProtocolVersion::V1_12_2,
        )
        .unwrap();
        let entries340 = parse_named_nbt_entries(&sign_340).unwrap();
        let t1 = entries340
            .iter()
            .find_map(|(k, v)| (k == "Text1").then_some(v))
            .unwrap();
        let t2 = entries340
            .iter()
            .find_map(|(k, v)| (k == "Text2").then_some(v))
            .unwrap();
        assert!(matches!(t1, NbtValue::String(s) if s.starts_with('{') && s.contains("BED WARS")));
        assert!(matches!(t2, NbtValue::String(s) if s.contains(r#""color":"gold""#) && !s.contains('#')));

        // 2. MobSpawner NBT across 1.10.2, 1.12.2, 1.16.4, and 1.20.4 (PigZombie + missing SpawnData.id + WitherBoss)
        let spawner_nbt = NbtValue::encode_named_compound(
            "",
            &[
                ("id".to_string(), NbtValue::String("MobSpawner".to_string())),
                ("EntityId".to_string(), NbtValue::String("PigZombie".to_string())),
                (
                    "SpawnData".to_string(),
                    NbtValue::Compound(vec![("IsBaby".to_string(), NbtValue::Byte(1))]),
                ),
            ],
        );
        for (ver, expected_id, wrapped_entity) in [
            (ProtocolVersion::V1_10, "PigZombie", false),
            (ProtocolVersion::V1_12_2, "minecraft:zombie_pigman", false),
            (ProtocolVersion::V1_16_4, "minecraft:zombified_piglin", false),
            (ProtocolVersion::V1_20_4, "minecraft:zombified_piglin", true),
        ] {
            let conv =
                convert_block_entity_nbt_for_version("mob_spawner", 0, 5, 0, &spawner_nbt, ver)
                    .unwrap();
            let entries = if ver.uses_network_nbt() {
                let mut r = PacketReader::new(&conv);
                assert_eq!(r.read_u8().unwrap(), 0x0A);
                read_compound_entries(&mut r, 0).unwrap()
            } else {
                parse_named_nbt_entries(&conv).unwrap()
            };
            let (_, NbtValue::Compound(sd)) =
                entries.iter().find(|(k, _)| k == "SpawnData").unwrap()
            else {
                panic!("expected SpawnData on {ver}");
            };
            let entity = if wrapped_entity {
                let (_, NbtValue::Compound(e)) = sd.iter().find(|(k, _)| k == "entity").unwrap()
                else {
                    panic!("expected SpawnData.entity on {ver}");
                };
                e
            } else {
                sd
            };
            assert!(
                entity
                    .iter()
                    .any(|(k, v)| k == "id" && *v == NbtValue::String(expected_id.to_string())),
                "spawner entity id mismatch on {ver}: {entity:?}"
            );
            assert!(entity.iter().any(|(k, _)| k == "IsBaby"));
        }
        assert_eq!(legacy_mob_name_for_protocol("WitherBoss", 765), "minecraft:wither");
        assert_eq!(legacy_mob_name_for_protocol("EnderDragon", 765), "minecraft:ender_dragon");
        assert_eq!(legacy_mob_name_for_protocol("PrimedTnt", 765), "minecraft:tnt");
        assert_eq!(legacy_mob_name_for_protocol("XPOrb", 765), "minecraft:experience_orb");
        assert_eq!(legacy_mob_name_for_protocol("FallingSand", 765), "minecraft:falling_block");
        assert_eq!(legacy_mob_name_for_protocol("MinecartRideable", 765), "minecraft:minecart");

        // 3. Banner i32::MIN overflow safety (must NOT panic!)
        let min_banner = NbtValue::encode_named_compound(
            "",
            &[
                ("id".to_string(), NbtValue::String("Banner".to_string())),
                ("Base".to_string(), NbtValue::Int(i32::MIN)),
                (
                    "Patterns".to_string(),
                    NbtValue::List(vec![NbtValue::Compound(vec![
                        ("Pattern".to_string(), NbtValue::String("cr".to_string())),
                        ("Color".to_string(), NbtValue::Int(i32::MIN)),
                    ])]),
                ),
            ],
        );
        for ver in [ProtocolVersion::V1_20_4, ProtocolVersion::V1_21_5] {
            assert!(convert_block_entity_nbt_for_version("banner", 0, 5, 0, &min_banner, ver).is_some());
        }

        // 4. `trapped_chest` -> `minecraft:chest` on 1.11–1.12.2 (315..=340)
        let tc = convert_block_entity_nbt_for_version(
            "trapped_chest",
            0,
            5,
            0,
            &[],
            ProtocolVersion::V1_12_2,
        )
        .unwrap();
        let tc_entries = parse_named_nbt_entries(&tc).unwrap();
        assert!(tc_entries
            .iter()
            .any(|(k, v)| k == "id" && *v == NbtValue::String("minecraft:chest".to_string())));

        // 5. `convert_skull_owner_to_1_20_5_profile` drops invalid Name when Id/Properties exist
        let skull_uuid = "01234567-89ab-cdef-0123-456789abcdef";
        let prof = convert_skull_owner_to_1_20_5_profile(NbtValue::Compound(vec![
            (
                "Name".to_string(),
                NbtValue::String("BedWars Shop Keeper!".to_string()),
            ),
            ("Id".to_string(), NbtValue::String(skull_uuid.to_string())),
        ]))
        .unwrap();
        match prof {
            NbtValue::Compound(fields) => {
                assert!(!fields.iter().any(|(k, _)| k == "name"));
                assert!(fields.iter().any(|(k, _)| k == "id"));
            }
            other => panic!("expected compound, got {other:?}"),
        }
    }

    #[test]
    fn skull_banner_bed_overrides_out_of_chunk_filter_subterranean_skylight_wall_and_tripwire() {
        // 1. Skull (144), Banner (176), Colored Bed (26) overrides + out-of-chunk BE filtering
        let mut states = vec![BlockState::AIR; 4096];
        let idx_bed = (5 << 8) | (1 << 4) | 1; // (1, 5, 1)
        let idx_banner = (5 << 8) | (1 << 4) | 2; // (2, 5, 1)
        let idx_skull = (5 << 8) | (1 << 4) | 3; // (3, 5, 1)
        states[idx_bed] = BlockState::new(26, 0);
        states[idx_banner] = BlockState::new(176, 4);
        states[idx_skull] = BlockState::new(144, 1);

        let bed_be = WireBlockEntity {
            id: "Bed".to_string(),
            x: 1,
            y: 5,
            z: 1,
            nbt: NbtValue::encode_named_compound("", &[("color".to_string(), NbtValue::Int(11))]),
        };
        let banner_be = WireBlockEntity {
            id: "Banner".to_string(),
            x: 2,
            y: 5,
            z: 1,
            nbt: NbtValue::encode_named_compound("", &[("Base".to_string(), NbtValue::Int(1))]), // red (modern 14)
        };
        let skull_be = WireBlockEntity {
            id: "Skull".to_string(),
            x: 3,
            y: 5,
            z: 1,
            nbt: NbtValue::encode_named_compound(
                "",
                &[
                    ("SkullType".to_string(), NbtValue::Byte(3)), // player head
                    ("Rot".to_string(), NbtValue::Byte(7)),
                    ("SkullOwner".to_string(), NbtValue::String("Notch".to_string())),
                ],
            ),
        };
        let foreign_chunk_be = WireBlockEntity {
            id: "Furnace".to_string(),
            x: 99, // chunk_x = 6 != 0 -> MUST be filtered out!
            y: 5,
            z: 99,
            nbt: NbtValue::encode_named_compound("", &[("BurnTime".to_string(), NbtValue::Short(10))]),
        };
        let out_of_range_y_be = WireBlockEntity {
            id: "Furnace".to_string(),
            x: 4,
            y: 100_000, // overflows i16 -> MUST be filtered out!
            z: 4,
            nbt: NbtValue::encode_named_compound("", &[("BurnTime".to_string(), NbtValue::Short(10))]),
        };
        let bes = vec![bed_be, banner_be, skull_be, foreign_chunk_be, out_of_range_y_be];
        let biomes = [1u8; 256];
        let (mask, raw) = build_1_8_9_sections(&[(0, states)], true, Some(&biomes));

        let ver = ProtocolVersion::V1_21_5;
        let out = translate_chunk_data_with_block_entities(
            ver,
            Dimension::Overworld,
            true,
            0,
            0,
            true,
            mask,
            &raw,
            &bes,
        )
        .unwrap();
        let (_hm, sections, ..) = parse_1_18_plus_packet(&out, ver);
        let sec0 = &sections[BOTTOM_EMPTY_SECTIONS].2;
        assert_eq!(sec0[idx_bed], blocks::translate_colored_bed(11, 0, ver));
        assert_eq!(sec0[idx_banner], blocks::translate_colored_banner(176, 4, 14, ver));
        assert_eq!(sec0[idx_skull], blocks::translate_skull_state(1, 3, 7, ver));

        // Verify only the 3 in-chunk BEs (bed, banner, skull) were emitted; foreign_chunk_be and out_of_range_y_be filtered out!
        {
            let mut pr = PacketReader::new(&out);
            let _cx = pr.read_i32().unwrap();
            let _cz = pr.read_i32().unwrap();
            // 1.21.5 heightmap array
            let hm_cnt = pr.read_varint().unwrap();
            for _ in 0..hm_cnt {
                let _type = pr.read_varint().unwrap();
                let lcnt = pr.read_varint().unwrap();
                for _ in 0..lcnt {
                    let _ = pr.read_i64().unwrap();
                }
            }
            let _sec_bytes = pr.read_byte_array().unwrap();
            let be_count = pr.read_varint().unwrap();
            assert_eq!(be_count, 3, "foreign-chunk and out-of-range-Y block entities must be filtered");
        }

        // Verify SkullType & Rot stripped from skull BE NBT on >= 393
        let conv_skull = convert_block_entity_nbt_for_version(
            "skull",
            3,
            5,
            1,
            &bes[2].nbt,
            ver,
        )
        .unwrap();
        let mut sr = PacketReader::new(&conv_skull);
        assert_eq!(sr.read_u8().unwrap(), 0x0A);
        let skull_entries = read_compound_entries(&mut sr, 0).unwrap();
        assert!(!skull_entries.iter().any(|(k, _)| k == "SkullType" || k == "Rot"));

        // 2. Subterranean omitted (None) sections under solid roof in sec 4 (y = 64):
        //    sections 0..=3 AND y = -64..-1 MUST be dark (empty_sky_light_mask), NOT FULL_SKY_LIGHT!
        let mut roof_states = vec![BlockState::AIR; 4096];
        roof_states[..256].fill(BlockState::new(1, 0)); // full opaque stone floor at ly=0 of sec 4 (y=64)
        let (roof_mask, roof_raw) = build_1_8_9_sections(&[(4, roof_states)], true, Some(&biomes));
        assert_eq!(roof_mask, 1u16 << 4);

        let chunk_1_21 = translate_chunk_data(0, 0, true, roof_mask, &roof_raw, ver).unwrap();
        let (_, _, sky_mask, _, empty_sky_mask, _, sky_arrays, _) =
            parse_1_18_plus_packet(&chunk_1_21, ver);
        // Light indices 0..=4 (below y=0) and 5..=8 (sec 0..=3 below solid roof at sec 4) MUST be empty!
        for dark_idx in 0..=8u32 {
            assert_eq!(
                (sky_mask >> dark_idx) & 1,
                0,
                "subterranean light section {dark_idx} must not have sky light under solid roof"
            );
            assert_eq!(
                (empty_sky_mask >> dark_idx) & 1,
                1,
                "subterranean light section {dark_idx} must be in empty_sky_light_mask"
            );
        }
        // Light section 9 (sec 4 itself) and 10..=25 (open sky above roof) have sky light!
        for lit_idx in 9..=25u32 {
            assert_eq!((sky_mask >> lit_idx) & 1, 1);
        }
        assert_eq!(sky_arrays, sky_mask.count_ones());

        // Same subterranean check on 1.16.4 UpdateLight!
        let ul_16 =
            encode_update_light(0, 0, true, roof_mask, &roof_raw, ProtocolVersion::V1_16_4)
                .unwrap();
        let mut lr = PacketReader::new(&ul_16);
        lr.read_varint().unwrap();
        lr.read_varint().unwrap();
        lr.read_bool().unwrap();
        let ul_sky = lr.read_varint().unwrap();
        let _ul_blk = lr.read_varint().unwrap();
        let ul_empty_sky = lr.read_varint().unwrap();
        // Light indices 0 (below y=0) and 1..=4 (sec 0..=3 under roof) must be dark!
        assert_eq!(ul_sky & 0x1F, 0);
        assert_eq!(ul_empty_sky & 0x1F, 0x1F);

        // 3. Wall `up` straight-line symmetry (Low + Tall => up=true) & Tripwire hook facing check
        let mut conn_states = vec![BlockState::AIR; 4096];
        // Straight N-S wall at (5, 5, 5), solid wall neighbors at (5, 5, 4) and (5, 5, 6),
        // AND a wall at (5, 6, 5) with a solid neighbor only on North (5, 6, 4) -> North=Tall, South=Low!
        let p = |x: usize, y: usize, z: usize| (y << 8) | (z << 4) | x;
        conn_states[p(5, 5, 5)] = BlockState::new(139, 0);
        conn_states[p(5, 5, 4)] = BlockState::new(1, 0);
        conn_states[p(5, 5, 6)] = BlockState::new(1, 0);
        conn_states[p(5, 6, 5)] = BlockState::new(139, 0);
        conn_states[p(5, 6, 4)] = BlockState::new(1, 0);

        // Tripwire at (10, 5, 10) with hook to the North (10, 5, 9) facing NORTH (meta=2, AWAY -> must NOT connect!)
        // and hook to the South (10, 5, 11) facing NORTH (meta=2, TOWARD -> MUST connect!)
        conn_states[p(10, 5, 10)] = BlockState::new(132, 0);
        conn_states[p(10, 5, 9)] = BlockState::new(131, 2); // facing away (North)
        conn_states[p(10, 5, 11)] = BlockState::new(131, 2); // facing toward (North)

        let (cmask, craw) = build_1_8_9_sections(&[(0, conn_states)], true, Some(&biomes));
        let cout = translate_chunk_data(0, 0, true, cmask, &craw, ver).unwrap();
        let (_, csecs, ..) = parse_1_18_plus_packet(&cout, ver);
        let csec0 = &csecs[BOTTOM_EMPTY_SECTIONS].2;
        assert_eq!(
            csec0[p(5, 5, 5)],
            blocks::translate_connected_wall(
                BlockState::new(139, 0),
                WallSide::Tall,
                WallSide::None,
                WallSide::Low,
                WallSide::None,
                true, // asymmetric Tall vs Low must raise center post!
                ver,
            )
            .unwrap()
        );
        assert_eq!(
            csec0[p(10, 5, 10)],
            generated::tripwire_state(
                ver.protocol,
                false,
                false,
                false, // North hook faces away -> NOT connected
                false,
                true,  // South hook faces toward -> connected
                false,
                false,
            ) as i32
        );
    }

    #[test]
    fn convert_skull_owner_drops_invalid_non_string_non_compound_nbt() {
        assert_eq!(convert_skull_owner_to_1_20_5_profile(NbtValue::Int(42)), None);
        assert_eq!(
            convert_skull_owner_to_1_20_5_profile(NbtValue::List(vec![NbtValue::Int(1)])),
            None
        );
        assert_eq!(
            convert_skull_owner_to_1_20_5_profile(NbtValue::ByteArray(vec![1, 2, 3])),
            None
        );

        // Skull block entity with malformed non-string/non-compound SkullOwner must omit `profile` on 1.20.5+
        let bad_skull_nbt = NbtValue::encode_named_compound(
            "",
            &[
                ("id".to_string(), NbtValue::String("Skull".to_string())),
                ("x".to_string(), NbtValue::Int(1)),
                ("y".to_string(), NbtValue::Int(64)),
                ("z".to_string(), NbtValue::Int(2)),
                ("SkullOwner".to_string(), NbtValue::Int(999)),
            ],
        );
        let converted = convert_block_entity_nbt_for_version(
            "skull",
            1,
            64,
            2,
            &bad_skull_nbt,
            ProtocolVersion::V1_20_6,
        )
        .expect("skull BE NBT emitted");
        let mut sr = PacketReader::new(&converted);
        assert_eq!(sr.read_u8().unwrap(), 0x0A); // anonymous network TAG_Compound
        let entries = read_compound_entries(&mut sr, 0).expect("valid network NBT");
        assert!(sr.is_empty());
        assert!(
            !entries.iter().any(|(k, _)| k == "profile" || k == "SkullOwner"),
            "invalid SkullOwner must not leak into 1.20.5+ profile: {entries:?}"
        );
    }

    #[test]
    fn empty_void_chunk_fast_path_matches_uncached_byte_for_byte_across_all_eras() {
        let versions = [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_9,
            ProtocolVersion::V1_9_4,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_13_2,
            ProtocolVersion::V1_14_4,
            ProtocolVersion::V1_15_2,
            ProtocolVersion::V1_16,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_17_1,
            ProtocolVersion::V1_18_2,
            ProtocolVersion::V1_19_4,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_3,
            ProtocolVersion::V26_4,
        ];

        for ver in versions {
            for sky in [true, false] {
                for (cx, cz) in [(0, 0), (-7, 13), (42, -99)] {
                    let (pkt_id, fast_payload) = encode_empty_void_chunk_packet(ver, cx, cz, sky);
                    assert_eq!(pkt_id, ver.clientbound_ids_ref().chunk_data);

                    let expected = translate_chunk_data_uncached(
                        ver,
                        Dimension::Overworld,
                        sky,
                        cx,
                        cz,
                        true,
                        0,
                        &PLAINS_BIOMES_256,
                        &[],
                    )
                    .unwrap();
                    assert_eq!(
                        fast_payload, expected,
                        "empty void chunk byte mismatch for {ver} sky={sky} ({cx},{cz})"
                    );

                    // translate_chunk_data_with_sky_light must also hit the fast-path with identical bytes
                    let via_translate = translate_chunk_data_with_sky_light(
                        ver,
                        Dimension::Overworld,
                        sky,
                        cx,
                        cz,
                        true,
                        0,
                        &PLAINS_BIOMES_256,
                    )
                    .unwrap();
                    assert_eq!(via_translate, expected);
                }

                // 1.14–1.17.1 UpdateLight cached empty-void path must match uncached byte-for-byte
                if (477..=756).contains(&ver.protocol) {
                    let cached_ul = encode_update_light_with_sky_light(
                        ver,
                        Dimension::Overworld,
                        sky,
                        -5,
                        19,
                        0,
                        &PLAINS_BIOMES_256,
                    )
                    .unwrap();
                    let uncached_ul =
                        encode_update_light_uncached(ver, sky, -5, 19, 0, &PLAINS_BIOMES_256)
                            .unwrap();
                    assert_eq!(cached_ul, uncached_ul, "UpdateLight void mismatch for {ver} sky={sky}");
                }
            }
        }
    }

    #[test]
    fn stack_hash_palette_handles_256_indirect_257_direct_and_sentinel_value() {
        // Exactly 256 distinct values (including i32::MIN sentinel edge case) -> indirect 8-bit palette
        let mut vals_256 = vec![0i32; 4096];
        for (i, v) in vals_256.iter_mut().enumerate() {
            let distinct = (i % 256) as i32;
            *v = if distinct == 255 { i32::MIN } else { distinct * 37 };
        }
        let mut w_256 = PacketWriter::new();
        write_paletted_blocks(&mut w_256, &vals_256, 4, 8, 15, false, true, false);
        let mut r = PacketReader::new(w_256.as_slice());
        assert_eq!(r.read_u8().unwrap(), 8); // 8-bit indirect palette
        let pal_len = r.read_varint().unwrap() as usize;
        assert_eq!(pal_len, 256);
        let mut pal = Vec::with_capacity(pal_len);
        for _ in 0..pal_len {
            pal.push(r.read_varint().unwrap());
        }
        let long_cnt = r.read_varint().unwrap() as usize;
        assert_eq!(long_cnt, 512); // 4096 / (64/8)
        let mut longs = Vec::with_capacity(long_cnt);
        for _ in 0..long_cnt {
            longs.push(r.read_i64().unwrap());
        }
        assert!(r.is_empty());
        let unpacked = unpack_non_spanning(&longs, 8, 4096);
        for i in 0..4096 {
            assert_eq!(pal[unpacked[i] as usize], vals_256[i]);
        }

        // 257 distinct values -> switches to direct 15-bit palette
        let vals_257: Vec<i32> = (0..4096i32).map(|i| i % 257).collect();
        let mut w_257 = PacketWriter::new();
        write_paletted_blocks(&mut w_257, &vals_257, 4, 8, 15, false, true, false);
        let mut r2 = PacketReader::new(w_257.as_slice());
        assert_eq!(r2.read_u8().unwrap(), 15);
        let long_cnt2 = r2.read_varint().unwrap() as usize;
        assert_eq!(long_cnt2, 1024); // 4096 / (64/15)
    }
}
