//! Chunk columns, 16x16x16 sections, nibble arrays, skylight propagation, and
//! Minecraft 1.8.9 (`0x21 ChunkData` / `0x26 MapChunkBulk`) binary serialization.

use crate::block;
use rustmc_types::{BlockState, ChunkPos};
use std::collections::VecDeque;

/// Number of blocks along each axis of a chunk section (`16`).
pub const SECTION_SIZE: usize = 16;
/// Number of blocks in a 16x16x16 chunk section (`4096`).
pub const SECTION_VOLUME: usize = 4096;
/// Number of bytes in a 4096-nibble array (`2048`).
pub const NIBBLE_BYTES: usize = 2048;
/// Number of vertical sections in a 256-high chunk (`16`).
pub const NUM_SECTIONS: usize = 16;
/// Maximum world Y height (`256`).
pub const CHUNK_HEIGHT: usize = 256;

/// Packed 4-bit nibble array storing 4096 values in 2048 bytes.
///
/// Even indices occupy the low nibble (`byte & 0x0F`), and odd indices occupy the high nibble
/// (`(byte >> 4) & 0x0F`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NibbleArray {
    pub data: [u8; NIBBLE_BYTES],
}

impl Default for NibbleArray {
    fn default() -> Self {
        Self::new()
    }
}

impl NibbleArray {
    /// Creates a zero-initialized [`NibbleArray`].
    pub const fn new() -> Self {
        Self {
            data: [0u8; NIBBLE_BYTES],
        }
    }

    /// Creates a [`NibbleArray`] with every nibble initialized to `value & 0x0F`.
    pub const fn filled(value: u8) -> Self {
        let v = value & 0x0F;
        let byte = (v << 4) | v;
        Self {
            data: [byte; NIBBLE_BYTES],
        }
    }

    /// Constructs a [`NibbleArray`] from a 2048-byte slice.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != NIBBLE_BYTES {
            return None;
        }
        let mut data = [0u8; NIBBLE_BYTES];
        data.copy_from_slice(bytes);
        Some(Self { data })
    }

    /// Returns the 4-bit nibble at `index` (`0..4096`).
    #[inline]
    pub const fn get(&self, index: usize) -> u8 {
        let byte = self.data[index >> 1];
        if (index & 1) == 0 {
            byte & 0x0F
        } else {
            (byte >> 4) & 0x0F
        }
    }

    /// Sets the 4-bit nibble at `index` (`0..4096`) to `value & 0x0F`.
    #[inline]
    pub fn set(&mut self, index: usize, value: u8) {
        let v = value & 0x0F;
        let byte_idx = index >> 1;
        if (index & 1) == 0 {
            self.data[byte_idx] = (self.data[byte_idx] & 0xF0) | v;
        } else {
            self.data[byte_idx] = (self.data[byte_idx] & 0x0F) | (v << 4);
        }
    }

    /// Returns the underlying 2048-byte buffer.
    pub const fn as_bytes(&self) -> &[u8; NIBBLE_BYTES] {
        &self.data
    }
}

/// Computes the standard MC 1.8.9 section block index `(y << 8) | (z << 4) | x`.
#[inline]
pub const fn section_index(x: usize, y: usize, z: usize) -> usize {
    ((y & 0x0F) << 8) | ((z & 0x0F) << 4) | (x & 0x0F)
}

/// A 16x16x16 vertical chunk section storing packed block states and light nibbles.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChunkSection {
    /// Packed `(block_id << 4) | (meta & 0x0F)` entries indexed by `(y << 8) | (z << 4) | x`.
    pub blocks: [u16; SECTION_VOLUME],
    pub block_light: NibbleArray,
    pub sky_light: NibbleArray,
    pub non_air_count: u16,
}

impl Default for ChunkSection {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkSection {
    /// Creates an empty [`ChunkSection`] filled with air, 0 block light, and 15 sky light.
    pub fn new() -> Self {
        Self {
            blocks: [0u16; SECTION_VOLUME],
            block_light: NibbleArray::new(),
            sky_light: NibbleArray::filled(15),
            non_air_count: 0,
        }
    }

    /// Reads the [`BlockState`] at section-local `(x, y, z)`.
    #[inline]
    pub fn get_block(&self, x: usize, y: usize, z: usize) -> BlockState {
        BlockState(self.blocks[section_index(x, y, z)])
    }

    /// Sets the [`BlockState`] at section-local `(x, y, z)`, returning the previous state.
    pub fn set_block(&mut self, x: usize, y: usize, z: usize, state: BlockState) -> BlockState {
        let idx = section_index(x, y, z);
        let prev = BlockState(self.blocks[idx]);
        if prev.is_air() && !state.is_air() {
            self.non_air_count = self.non_air_count.saturating_add(1);
        } else if !prev.is_air() && state.is_air() {
            self.non_air_count = self.non_air_count.saturating_sub(1);
        }
        self.blocks[idx] = if state.is_air() {
            BlockState::AIR.0
        } else {
            state.0
        };
        prev
    }

    /// Returns `true` if this section contains only air blocks.
    pub const fn is_empty(&self) -> bool {
        self.non_air_count == 0
    }

    /// Returns `true` if any block in this section carries non-zero block light.
    pub fn has_block_light(&self) -> bool {
        self.block_light.as_bytes().iter().any(|&b| b != 0)
    }

    /// Returns `true` if every block in this section has uniform full skylight (`15`).
    pub fn has_uniform_full_sky_light(&self) -> bool {
        self.sky_light.as_bytes().iter().all(|&b| b == 0xFF)
    }

    /// Recomputes `non_air_count` by scanning `blocks`.
    pub fn recount_non_air(&mut self) {
        self.non_air_count = self
            .blocks
            .iter()
            .filter(|&&raw| !BlockState(raw).is_air())
            .count() as u16;
    }
}

/// A parsed Anvil block entity (`TileEntity`) stored inside a [`Chunk`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChunkBlockEntity {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub id: String,
    /// Standard Named NBT root compound bytes (`rustmc_nbt::to_bytes("", compound)`).
    pub nbt: Vec<u8>,
}

/// A 16x256x16 world chunk column.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Chunk {
    pub pos: ChunkPos,
    pub sections: [Option<Box<ChunkSection>>; NUM_SECTIONS],
    /// Biome IDs indexed by `z * 16 + x` (default `1` = Plains).
    pub biomes: [u8; 256],
    pub dirty: bool,
    pub inhabited_time: i64,
    /// Parsed runtime block entities (`Level.TileEntities`) within this chunk.
    pub block_entities: Vec<ChunkBlockEntity>,
    /// Optional raw NBT bytes preserving `Entities` across Anvil load/save.
    pub preserved_entities_nbt: Option<Vec<u8>>,
    /// Internal marker set by `World::unload_chunk` under the chunk write lock so concurrent
    /// mutators that already cloned the `Arc<RwLock<Chunk>>` retry against the live map.
    pub(crate) unloaded: bool,
}

impl Chunk {
    /// Creates an empty [`Chunk`] at `pos` with Plains (`1`) biomes.
    pub fn new(pos: ChunkPos) -> Self {
        Self {
            pos,
            sections: std::array::from_fn(|_| None),
            biomes: [1u8; 256],
            dirty: false,
            inhabited_time: 0,
            block_entities: Vec::new(),
            preserved_entities_nbt: None,
            unloaded: false,
        }
    }

    /// Returns the [`BlockState`] at chunk-local `(x, y, z)`, or [`BlockState::AIR`] if
    /// out of bounds or in an empty section.
    pub fn get_block(&self, x: usize, y: usize, z: usize) -> BlockState {
        if x >= SECTION_SIZE || y >= CHUNK_HEIGHT || z >= SECTION_SIZE {
            return BlockState::AIR;
        }
        let sy = y >> 4;
        match &self.sections[sy] {
            Some(sec) => sec.get_block(x, y & 0x0F, z),
            None => BlockState::AIR,
        }
    }

    /// Sets the [`BlockState`] at chunk-local `(x, y, z)` and marks the chunk dirty if changed,
    /// returning the previous [`BlockState`].
    pub fn set_block(&mut self, x: usize, y: usize, z: usize, state: BlockState) -> BlockState {
        let (prev, created_under_higher) = self.set_block_raw(x, y, z, state);
        if created_under_higher {
            self.recalculate_skylight();
        }
        prev
    }

    /// Sets the [`BlockState`] at chunk-local `(x, y, z)` without triggering a full skylight pass
    /// on lower-section creation, returning `(previous_state, created_section_below_higher_section)`.
    pub(crate) fn set_block_raw(
        &mut self,
        x: usize,
        y: usize,
        z: usize,
        state: BlockState,
    ) -> (BlockState, bool) {
        if x >= SECTION_SIZE || y >= CHUNK_HEIGHT || z >= SECTION_SIZE {
            return (BlockState::AIR, false);
        }
        let sy = y >> 4;
        let ly = y & 0x0F;
        let wx = self.pos.x.wrapping_mul(16).wrapping_add(x as i32);
        let wy = y as i32;
        let wz = self.pos.z.wrapping_mul(16).wrapping_add(z as i32);

        if state.is_air() {
            if !self.block_entities.is_empty() {
                let before = self.block_entities.len();
                self.block_entities
                    .retain(|be| !(be.x == wx && be.y == wy && be.z == wz));
                if self.block_entities.len() != before {
                    self.dirty = true;
                }
            }
            let Some(sec) = &mut self.sections[sy] else {
                return (BlockState::AIR, false);
            };
            let prev = sec.set_block(x, ly, z, BlockState::AIR);
            if !prev.is_air() {
                self.dirty = true;
            }
            if sec.is_empty() && !sec.has_block_light() {
                self.sections[sy] = None;
            }
            return (prev, false);
        }

        let created_section = self.sections[sy].is_none();
        let sec = self.sections[sy].get_or_insert_with(|| Box::new(ChunkSection::new()));
        let prev = sec.set_block(x, ly, z, state);
        if prev != state {
            self.dirty = true;
        }
        if state.block_id() != prev.block_id() && !self.block_entities.is_empty() {
            let before = self.block_entities.len();
            self.block_entities
                .retain(|be| !(be.x == wx && be.y == wy && be.z == wz));
            if self.block_entities.len() != before {
                self.dirty = true;
            }
        }
        let created_under_higher =
            created_section && self.sections[sy + 1..].iter().any(Option::is_some);
        (prev, created_under_higher)
    }

    /// Returns the biome ID at chunk-local `(x, z)`.
    pub fn get_biome(&self, x: usize, z: usize) -> u8 {
        if x >= SECTION_SIZE || z >= SECTION_SIZE {
            return 1;
        }
        self.biomes[z * SECTION_SIZE + x]
    }

    /// Sets the biome ID at chunk-local `(x, z)`.
    pub fn set_biome(&mut self, x: usize, z: usize, biome: u8) {
        if x < SECTION_SIZE && z < SECTION_SIZE {
            self.biomes[z * SECTION_SIZE + x] = biome;
            self.dirty = true;
        }
    }

    /// Returns the highest Y coordinate (`0..256`) containing a solid block at `(x, z)`.
    pub fn highest_solid_y(&self, x: usize, z: usize) -> Option<i32> {
        if x >= SECTION_SIZE || z >= SECTION_SIZE {
            return None;
        }
        for sy in (0..NUM_SECTIONS).rev() {
            let Some(sec) = &self.sections[sy] else {
                continue;
            };
            for ly in (0..SECTION_SIZE).rev() {
                let state = sec.get_block(x, ly, z);
                if !state.is_air() && block::is_solid(state.block_id()) {
                    return Some(((sy << 4) | ly) as i32);
                }
            }
        }
        None
    }

    /// Recomputes vertical skylight and intra-chunk light propagation across all 256 height levels,
    /// propagating cleanly across empty (`None`) sections.
    pub fn recalculate_skylight(&mut self) {
        const TOTAL_BLOCKS: usize = NUM_SECTIONS * SECTION_VOLUME;
        #[inline]
        fn flat_idx(x: usize, y: usize, z: usize) -> usize {
            (y << 8) | (z << 4) | x
        }

        let Some(highest_sec) = self.sections.iter().rposition(Option::is_some) else {
            return;
        };

        let mut opacities = vec![0u8; TOTAL_BLOCKS];
        for (sy, maybe_sec) in self.sections.iter().enumerate() {
            let Some(sec) = maybe_sec else {
                continue;
            };
            let base_y = sy << 4;
            for ly in 0..SECTION_SIZE {
                let y = base_y | ly;
                for z in 0..SECTION_SIZE {
                    for x in 0..SECTION_SIZE {
                        let block_id = sec.get_block(x, ly, z).block_id();
                        let op = block::light_opacity(block_id);
                        if op > 0 {
                            opacities[flat_idx(x, y, z)] = op;
                        }
                    }
                }
            }
        }

        let top_y = ((highest_sec + 1) * SECTION_SIZE).min(CHUNK_HEIGHT) - 1;
        let mut sky = vec![15u8; TOTAL_BLOCKS];

        for x in 0..SECTION_SIZE {
            for z in 0..SECTION_SIZE {
                let mut light: u8 = 15;
                for y in (0..=top_y).rev() {
                    let idx = flat_idx(x, y, z);
                    let opacity = opacities[idx];
                    // Direct sky light (15) passes through 0-opacity blocks without loss;
                    // once attenuated (< 15), it decays by at least 1 per block going downward.
                    let step = if light == 15 { opacity } else { opacity.max(1) };
                    light = light.saturating_sub(step);
                    sky[idx] = light;
                }
            }
        }

        const DIRS: [(isize, isize, isize); 6] = [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ];

        // Only enqueue boundary cells that can actually improve at least one neighbor's skylight.
        let mut queue: VecDeque<(usize, usize, usize, u8)> = VecDeque::new();
        let scan_top = (top_y + 1).min(CHUNK_HEIGHT - 1);
        for y in 0..=scan_top {
            for z in 0..SECTION_SIZE {
                for x in 0..SECTION_SIZE {
                    let level = sky[flat_idx(x, y, z)];
                    if level <= 1 {
                        continue;
                    }
                    for &(dx, dy, dz) in &DIRS {
                        let nx = x as isize + dx;
                        let ny = y as isize + dy;
                        let nz = z as isize + dz;
                        if !(0..16).contains(&nx) || !(0..256).contains(&ny) || !(0..16).contains(&nz) {
                            continue;
                        }
                        let n_idx = flat_idx(nx as usize, ny as usize, nz as usize);
                        let min_step = opacities[n_idx].max(1);
                        if level.saturating_sub(min_step) > sky[n_idx] {
                            queue.push_back((x, y, z, level));
                            break;
                        }
                    }
                }
            }
        }

        // Propagate skylight horizontally and downwards across all 16 vertical sections
        // (including empty `None` air sections so overhangs/caves above/below empty gaps receive light).
        while let Some((x, y, z, level)) = queue.pop_front() {
            if level <= 1 {
                continue;
            }
            for &(dx, dy, dz) in &DIRS {
                let nx = x as isize + dx;
                let ny = y as isize + dy;
                let nz = z as isize + dz;
                if !(0..16).contains(&nx) || !(0..256).contains(&ny) || !(0..16).contains(&nz) {
                    continue;
                }
                let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                let n_idx = flat_idx(nx, ny, nz);
                let opacity = opacities[n_idx].max(1);
                let new_light = level.saturating_sub(opacity);
                if new_light > sky[n_idx] {
                    sky[n_idx] = new_light;
                    if new_light > 1 {
                        queue.push_back((nx, ny, nz, new_light));
                    }
                }
            }
        }

        // Compute block light BEFORE writing sky light back so any newly allocated
        // block-light-carrying air section also receives exact computed sky light values.
        self.recalculate_blocklight_inner(false);

        for (sy, maybe_sec) in self.sections.iter_mut().enumerate() {
            let Some(sec) = maybe_sec else {
                continue;
            };
            let base_y = sy << 4;
            for ly in 0..SECTION_SIZE {
                let y = base_y | ly;
                for z in 0..SECTION_SIZE {
                    for x in 0..SECTION_SIZE {
                        sec.sky_light
                            .set(section_index(x, ly, z), sky[flat_idx(x, y, z)]);
                    }
                }
            }
        }
    }

    /// Recomputes intra-chunk block light from emissive blocks, allocating/retaining air sections
    /// that carry non-zero block light and pruning empty unlit sections.
    pub fn recalculate_blocklight(&mut self) {
        self.recalculate_blocklight_inner(true);
    }

    fn recalculate_blocklight_inner(&mut self, init_sky_for_new_sections: bool) {
        const TOTAL_BLOCKS: usize = NUM_SECTIONS * SECTION_VOLUME;
        #[inline]
        fn flat_idx(x: usize, y: usize, z: usize) -> usize {
            (y << 8) | (z << 4) | x
        }

        let mut queue: VecDeque<(usize, usize, usize, u8)> = VecDeque::new();
        let mut has_emissive = false;

        for (sy, maybe_sec) in self.sections.iter_mut().enumerate() {
            let Some(sec) = maybe_sec else {
                continue;
            };
            sec.block_light = NibbleArray::new();
            for ly in 0..SECTION_SIZE {
                for z in 0..SECTION_SIZE {
                    for x in 0..SECTION_SIZE {
                        let state = sec.get_block(x, ly, z);
                        let emit = block::light_emission(state.block_id());
                        if emit > 0 {
                            has_emissive = true;
                            if emit > 1 {
                                queue.push_back((x, (sy << 4) | ly, z, emit));
                            } else {
                                sec.block_light.set(section_index(x, ly, z), emit);
                            }
                        }
                    }
                }
            }
        }

        if !has_emissive {
            for maybe_sec in &mut self.sections {
                if let Some(sec) = maybe_sec {
                    if sec.is_empty() {
                        *maybe_sec = None;
                    }
                }
            }
            return;
        }

        let mut light = vec![0u8; TOTAL_BLOCKS];
        for (sy, maybe_sec) in self.sections.iter().enumerate() {
            let Some(sec) = maybe_sec else {
                continue;
            };
            for ly in 0..SECTION_SIZE {
                let y = (sy << 4) | ly;
                for z in 0..SECTION_SIZE {
                    for x in 0..SECTION_SIZE {
                        let emit = block::light_emission(sec.get_block(x, ly, z).block_id());
                        if emit > 0 {
                            light[flat_idx(x, y, z)] = emit;
                        }
                    }
                }
            }
        }

        const DIRS: [(isize, isize, isize); 6] = [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ];

        while let Some((x, y, z, level)) = queue.pop_front() {
            if level <= 1 {
                continue;
            }
            for &(dx, dy, dz) in &DIRS {
                let nx = x as isize + dx;
                let ny = y as isize + dy;
                let nz = z as isize + dz;
                if !(0..16).contains(&nx) || !(0..256).contains(&ny) || !(0..16).contains(&nz) {
                    continue;
                }
                let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                let opacity = if let Some(sec) = self.sections[ny >> 4].as_ref() {
                    block::light_opacity(sec.get_block(nx, ny & 0x0F, nz).block_id()).max(1)
                } else {
                    1
                };
                let new_light = level.saturating_sub(opacity);
                let n_idx = flat_idx(nx, ny, nz);
                if new_light > light[n_idx] {
                    light[n_idx] = new_light;
                    if new_light > 1 {
                        queue.push_back((nx, ny, nz, new_light));
                    }
                }
            }
        }

        for sy in 0..NUM_SECTIONS {
            let base_y = sy << 4;
            let section_slice = &light[base_y * 256..(base_y + SECTION_SIZE) * 256];
            let section_has_light = section_slice.iter().any(|&v| v != 0);

            if !section_has_light {
                if let Some(sec) = &mut self.sections[sy] {
                    if sec.is_empty() {
                        self.sections[sy] = None;
                    } else {
                        sec.block_light = NibbleArray::new();
                    }
                }
                continue;
            }

            if self.sections[sy].is_none() {
                if init_sky_for_new_sections {
                    let _ = self.ensure_section_for_block_light(sy);
                } else {
                    self.sections[sy] = Some(Box::new(ChunkSection::new()));
                }
            }

            let sec = self.sections[sy].as_deref_mut().expect("section present");
            for ly in 0..SECTION_SIZE {
                let y = base_y | ly;
                for z in 0..SECTION_SIZE {
                    for x in 0..SECTION_SIZE {
                        sec.block_light
                            .set(section_index(x, ly, z), light[flat_idx(x, y, z)]);
                    }
                }
            }
        }
    }

    #[inline]
    fn block_opacity_at(&self, x: usize, y: usize, z: usize) -> u8 {
        match &self.sections[y >> 4] {
            Some(sec) => block::light_opacity(sec.get_block(x, y & 0x0F, z).block_id()),
            None => 0,
        }
    }

    #[inline]
    fn get_sky_at(&self, x: usize, y: usize, z: usize) -> u8 {
        match &self.sections[y >> 4] {
            Some(sec) => sec.sky_light.get(section_index(x, y & 0x0F, z)),
            None => self.column_skylight_from_above(x, y, z),
        }
    }

    #[inline]
    fn set_sky_at(&mut self, x: usize, y: usize, z: usize, value: u8) {
        if let Some(sec) = &mut self.sections[y >> 4] {
            sec.sky_light.set(section_index(x, y & 0x0F, z), value);
        }
    }

    #[inline]
    fn get_block_light_at(&self, x: usize, y: usize, z: usize) -> u8 {
        match &self.sections[y >> 4] {
            Some(sec) => sec.block_light.get(section_index(x, y & 0x0F, z)),
            None => 0,
        }
    }

    fn ensure_section_for_block_light(&mut self, sy: usize) -> &mut ChunkSection {
        if self.sections[sy].is_none() {
            let mut sec = Box::new(ChunkSection::new());
            if self.sections[sy + 1..].iter().any(Option::is_some) {
                let base_y = sy << 4;
                for x in 0..SECTION_SIZE {
                    for z in 0..SECTION_SIZE {
                        let mut sky = self.column_skylight_from_above(x, base_y + SECTION_SIZE, z);
                        for ly in (0..SECTION_SIZE).rev() {
                            if sky < 15 {
                                sky = sky.saturating_sub(1);
                            }
                            sec.sky_light.set(section_index(x, ly, z), sky);
                        }
                    }
                }
            }
            self.sections[sy] = Some(sec);
        }
        self.sections[sy].as_deref_mut().expect("section allocated")
    }

    #[inline]
    fn set_block_light_at(&mut self, x: usize, y: usize, z: usize, value: u8) {
        let sy = y >> 4;
        if value == 0 {
            if let Some(sec) = &mut self.sections[sy] {
                sec.block_light.set(section_index(x, y & 0x0F, z), 0);
            }
        } else {
            let sec = self.ensure_section_for_block_light(sy);
            sec.block_light.set(section_index(x, y & 0x0F, z), value);
        }
    }

    /// Computes direct top-down skylight at `(x, y, z)` by scanning present sections at or above `y`.
    fn column_skylight_from_above(&self, x: usize, y: usize, z: usize) -> u8 {
        if y >= CHUNK_HEIGHT {
            return 15;
        }
        let start_sy = y >> 4;
        let mut sky = 15u8;
        for sy in (start_sy..NUM_SECTIONS).rev() {
            let min_ly = if sy == start_sy { y & 0x0F } else { 0 };
            let Some(sec) = &self.sections[sy] else {
                if sky < 15 {
                    let air_blocks = (SECTION_SIZE - min_ly) as u8;
                    sky = sky.saturating_sub(air_blocks);
                    if sky == 0 {
                        return 0;
                    }
                }
                continue;
            };
            for ly in (min_ly..SECTION_SIZE).rev() {
                let op = block::light_opacity(sec.get_block(x, ly, z).block_id());
                let step = if sky == 15 { op } else { op.max(1) };
                sky = sky.saturating_sub(step);
                if sky == 0 {
                    return 0;
                }
            }
        }
        sky
    }

    /// Incrementally updates skylight and blocklight using localized darkness-removal + relight
    /// BFS when a block at `(x, y, z)` changes opacity or emission at runtime.
    pub fn update_lighting_at(&mut self, x: usize, y: usize, z: usize, prev: BlockState, next: BlockState) {
        const DIRS: [(isize, isize, isize); 6] = [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ];

        if x >= SECTION_SIZE || y >= CHUNK_HEIGHT || z >= SECTION_SIZE {
            return;
        }
        let prev_op = block::light_opacity(prev.block_id());
        let next_op = block::light_opacity(next.block_id());
        let prev_em = block::light_emission(prev.block_id());
        let next_em = block::light_emission(next.block_id());
        if prev_op == next_op && prev_em == next_em {
            return;
        }

        // 1. Localized incremental skylight update when opacity changed.
        if prev_op != next_op {
            // If an empty (`None`) section sits *between* a lower present (`Some`) section and
            // this modified section (e.g., an overhang/roof above an empty air section above a
            // floor), horizontal skylight must propagate through the omitted air section.
            let sy = y >> 4;
            let has_empty_between_present = (1..sy).any(|s| {
                self.sections[s].is_none()
                    && self.sections[..s].iter().any(Option::is_some)
            });
            if has_empty_between_present {
                self.recalculate_skylight();
                return;
            }
            let mut direct_sky = [15u8; CHUNK_HEIGHT];
            let mut sky = 15u8;
            for cy in (0..CHUNK_HEIGHT).rev() {
                let op = self.block_opacity_at(x, cy, z);
                let step = if sky == 15 { op } else { op.max(1) };
                sky = sky.saturating_sub(step);
                direct_sky[cy] = sky;
            }

            let mut remove_q: VecDeque<(u8, u8, u8, u8)> = VecDeque::new();
            let mut add_q: VecDeque<(u8, u8, u8)> = VecDeque::new();

            if next_op > prev_op {
                // Opacity increased (roof/wall closed): clear column from `y` down until opaque floor.
                for cy in (0..=y).rev() {
                    let old_sky = self.get_sky_at(x, cy, z);
                    let new_direct = direct_sky[cy];
                    if old_sky > new_direct {
                        self.set_sky_at(x, cy, z, new_direct);
                        remove_q.push_back((x as u8, cy as u8, z as u8, old_sky));
                        if new_direct > 0 {
                            add_q.push_back((x as u8, cy as u8, z as u8));
                        }
                    }
                    if cy < y && self.block_opacity_at(x, cy, z) >= 15 {
                        break;
                    }
                }
                // If the modified block is still partially transparent, neighbors may still light it.
                if next_op < 15 {
                    for &(dx, dy, dz) in &DIRS {
                        let nx = x as isize + dx;
                        let ny = y as isize + dy;
                        let nz = z as isize + dz;
                        if (0..16).contains(&nx) && (0..256).contains(&ny) && (0..16).contains(&nz) {
                            let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                            if self.get_sky_at(nx, ny, nz) > 1 {
                                add_q.push_back((nx as u8, ny as u8, nz as u8));
                            }
                        }
                    }
                }
            } else {
                // Opacity decreased (roof hole / wall opened): restore direct sky down column
                // and let adjacent skylight flood into `(x, y, z)`.
                for cy in (0..=y).rev() {
                    let old_sky = self.get_sky_at(x, cy, z);
                    let new_direct = direct_sky[cy];
                    if new_direct > old_sky {
                        self.set_sky_at(x, cy, z, new_direct);
                        add_q.push_back((x as u8, cy as u8, z as u8));
                    }
                    if cy < y && self.block_opacity_at(x, cy, z) >= 15 {
                        break;
                    }
                }
                for &(dx, dy, dz) in &DIRS {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    let nz = z as isize + dz;
                    if (0..16).contains(&nx) && (0..256).contains(&ny) && (0..16).contains(&nz) {
                        let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                        if self.get_sky_at(nx, ny, nz) > 1 {
                            add_q.push_back((nx as u8, ny as u8, nz as u8));
                        }
                    }
                }
            }

            // Phase 1a: localized skylight darkness removal BFS.
            while let Some((cx, cy, cz, val)) = remove_q.pop_front() {
                for &(dx, dy, dz) in &DIRS {
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    let nz = cz as isize + dz;
                    if !(0..16).contains(&nx) || !(0..256).contains(&ny) || !(0..16).contains(&nz) {
                        continue;
                    }
                    let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                    let n_sky = self.get_sky_at(nx, ny, nz);
                    if n_sky == 0 {
                        continue;
                    }
                    if self.sections[ny >> 4].is_some() && n_sky < val {
                        let direct = self.column_skylight_from_above(nx, ny, nz);
                        if direct < n_sky {
                            self.set_sky_at(nx, ny, nz, direct);
                            if direct > 0 {
                                add_q.push_back((nx as u8, ny as u8, nz as u8));
                            }
                            if n_sky > 1 {
                                remove_q.push_back((nx as u8, ny as u8, nz as u8, n_sky));
                            }
                        } else {
                            add_q.push_back((nx as u8, ny as u8, nz as u8));
                        }
                    } else if n_sky >= val {
                        add_q.push_back((nx as u8, ny as u8, nz as u8));
                    }
                }
            }

            // Phase 1b: localized skylight relight BFS (re-reads current sky level on pop).
            while let Some((cx, cy, cz)) = add_q.pop_front() {
                let (cx, cy, cz) = (cx as usize, cy as usize, cz as usize);
                let level = self.get_sky_at(cx, cy, cz);
                if level <= 1 {
                    continue;
                }
                for &(dx, dy, dz) in &DIRS {
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    let nz = cz as isize + dz;
                    if !(0..16).contains(&nx) || !(0..256).contains(&ny) || !(0..16).contains(&nz) {
                        continue;
                    }
                    let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                    if self.sections[ny >> 4].is_none() {
                        continue;
                    }
                    let op = self.block_opacity_at(nx, ny, nz).max(1);
                    let new_light = level.saturating_sub(op);
                    if new_light > self.get_sky_at(nx, ny, nz) {
                        self.set_sky_at(nx, ny, nz, new_light);
                        if new_light > 1 {
                            add_q.push_back((nx as u8, ny as u8, nz as u8));
                        }
                    }
                }
            }
        }

        // 2. Localized incremental blocklight update (O(1) early exit when no blocklight is nearby).
        let cur_bl = self.get_block_light_at(x, y, z);
        let any_neighbor_bl = DIRS.iter().any(|&(dx, dy, dz)| {
            let (nx, ny, nz) = (x as isize + dx, y as isize + dy, z as isize + dz);
            (0..16).contains(&nx)
                && (0..256).contains(&ny)
                && (0..16).contains(&nz)
                && self.get_block_light_at(nx as usize, ny as usize, nz as usize) > 0
        });
        if prev_em == 0 && next_em == 0 && cur_bl == 0 && !any_neighbor_bl {
            return;
        }

        let mut remove_q: VecDeque<(u8, u8, u8, u8)> = VecDeque::new();
        let mut add_q: VecDeque<(u8, u8, u8)> = VecDeque::new();
        let mut touched_sections: u16 = 1u16 << (y >> 4);

        if cur_bl > next_em {
            self.set_block_light_at(x, y, z, next_em);
            remove_q.push_back((x as u8, y as u8, z as u8, cur_bl));
            if next_em > 0 {
                add_q.push_back((x as u8, y as u8, z as u8));
            }
            if next_op < 15 {
                for &(dx, dy, dz) in &DIRS {
                    let (nx, ny, nz) = (x as isize + dx, y as isize + dy, z as isize + dz);
                    if (0..16).contains(&nx) && (0..256).contains(&ny) && (0..16).contains(&nz) {
                        let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                        if self.get_block_light_at(nx, ny, nz) > 1 {
                            add_q.push_back((nx as u8, ny as u8, nz as u8));
                        }
                    }
                }
            }
        } else if next_em > cur_bl {
            self.set_block_light_at(x, y, z, next_em);
            add_q.push_back((x as u8, y as u8, z as u8));
        } else if next_op < prev_op {
            for &(dx, dy, dz) in &DIRS {
                let (nx, ny, nz) = (x as isize + dx, y as isize + dy, z as isize + dz);
                if (0..16).contains(&nx) && (0..256).contains(&ny) && (0..16).contains(&nz) {
                    let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                    if self.get_block_light_at(nx, ny, nz) > 1 {
                        add_q.push_back((nx as u8, ny as u8, nz as u8));
                    }
                }
            }
        }

        // Phase 2a: localized blocklight darkness removal BFS (Manhattan radius <= 15).
        while let Some((cx, cy, cz, val)) = remove_q.pop_front() {
            for &(dx, dy, dz) in &DIRS {
                let nx = cx as isize + dx;
                let ny = cy as isize + dy;
                let nz = cz as isize + dz;
                if !(0..16).contains(&nx) || !(0..256).contains(&ny) || !(0..16).contains(&nz) {
                    continue;
                }
                let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                let n_bl = self.get_block_light_at(nx, ny, nz);
                if n_bl == 0 {
                    continue;
                }
                if n_bl < val {
                    let n_em = block::light_emission(self.get_block(nx, ny, nz).block_id());
                    if n_em < n_bl {
                        self.set_block_light_at(nx, ny, nz, n_em);
                        touched_sections |= 1u16 << (ny >> 4);
                        if n_em > 0 {
                            add_q.push_back((nx as u8, ny as u8, nz as u8));
                        }
                        if n_bl > 1 {
                            remove_q.push_back((nx as u8, ny as u8, nz as u8, n_bl));
                        }
                    } else {
                        add_q.push_back((nx as u8, ny as u8, nz as u8));
                    }
                } else {
                    add_q.push_back((nx as u8, ny as u8, nz as u8));
                }
            }
        }

        // Phase 2b: localized blocklight relight BFS (allocating air sections carrying non-zero light).
        while let Some((cx, cy, cz)) = add_q.pop_front() {
            let (cx, cy, cz) = (cx as usize, cy as usize, cz as usize);
            let level = self.get_block_light_at(cx, cy, cz);
            if level <= 1 {
                continue;
            }
            for &(dx, dy, dz) in &DIRS {
                let nx = cx as isize + dx;
                let ny = cy as isize + dy;
                let nz = cz as isize + dz;
                if !(0..16).contains(&nx) || !(0..256).contains(&ny) || !(0..16).contains(&nz) {
                    continue;
                }
                let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                let op = self.block_opacity_at(nx, ny, nz).max(1);
                let new_light = level.saturating_sub(op);
                if new_light > self.get_block_light_at(nx, ny, nz) {
                    self.set_block_light_at(nx, ny, nz, new_light);
                    touched_sections |= 1u16 << (ny >> 4);
                    if new_light > 1 {
                        add_q.push_back((nx as u8, ny as u8, nz as u8));
                    }
                }
            }
        }

        // Prune any touched sections that now have neither non-air blocks nor block light.
        for (sy, maybe_sec) in self.sections.iter_mut().enumerate() {
            if (touched_sections & (1u16 << sy)) != 0 {
                if let Some(sec) = maybe_sec {
                    if sec.is_empty() && !sec.has_block_light() {
                        *maybe_sec = None;
                    }
                }
            }
        }
    }

    /// Serializes this chunk in the exact Minecraft 1.8.9 (`0x21 ChunkData` / `0x26 MapChunkBulk`)
    /// non-interleaved binary format.
    ///
    /// Layout for present sections (`non_air_count > 0` or non-zero `block_light`):
    /// 1. ALL present sections' block data (`8192` bytes per section, little-endian `u16`).
    /// 2. ALL present sections' block light (`2048` bytes per section).
    /// 3. If `sky_light`: ALL present sections' sky light (`2048` bytes per section).
    /// 4. If `ground_up_continuous`: `256` bytes biome array (`z * 16 + x`).
    ///
    /// When `ground_up_continuous` is `true` and all sections are empty (`primary_bit_mask == 0`),
    /// synthesizes section `0` as an explicit all-air section (`primary_bit_mask = 0x0001`) so
    /// MC 1.8.9 clients do not interpret the packet as a chunk unload.
    pub fn encode_1_8_9_chunk_data(
        &self,
        ground_up_continuous: bool,
        sky_light: bool,
    ) -> (u16, Vec<u8>) {
        let mut primary_bit_mask: u16 = 0;
        let mut present: Vec<&ChunkSection> = Vec::with_capacity(NUM_SECTIONS);

        for (sy, maybe_sec) in self.sections.iter().enumerate() {
            if let Some(sec) = maybe_sec {
                if !sec.is_empty() || sec.has_block_light() {
                    primary_bit_mask |= 1u16 << sy;
                    present.push(sec);
                }
            }
        }

        if ground_up_continuous && primary_bit_mask == 0 {
            let total_bytes =
                SECTION_VOLUME * 2 + NIBBLE_BYTES + if sky_light { NIBBLE_BYTES } else { 0 } + 256;
            let mut data = Vec::with_capacity(total_bytes);
            data.resize(SECTION_VOLUME * 2 + NIBBLE_BYTES, 0u8);
            if sky_light {
                data.resize(data.len() + NIBBLE_BYTES, 0xFF);
            }
            data.extend_from_slice(&self.biomes);
            return (0x0001, data);
        }

        let per_section_bytes =
            SECTION_VOLUME * 2 + NIBBLE_BYTES + if sky_light { NIBBLE_BYTES } else { 0 };
        let total_bytes =
            present.len() * per_section_bytes + if ground_up_continuous { 256 } else { 0 };
        let mut data = Vec::with_capacity(total_bytes);

        // 1. ALL present sections' block data first (little-endian u16).
        for sec in &present {
            for &raw in &sec.blocks {
                data.extend_from_slice(&raw.to_le_bytes());
            }
        }

        // 2. ALL present sections' block light next.
        for sec in &present {
            data.extend_from_slice(sec.block_light.as_bytes());
        }

        // 3. Optional ALL present sections' sky light next.
        if sky_light {
            for sec in &present {
                data.extend_from_slice(sec.sky_light.as_bytes());
            }
        }

        // 4. Optional biome array at the very end.
        if ground_up_continuous {
            data.extend_from_slice(&self.biomes);
        }

        (primary_bit_mask, data)
    }

    /// Returns the empty `(0, Vec::new())` payload used with `ground_up_continuous = true`
    /// to unload a chunk column on a Minecraft 1.8.9 client.
    pub fn encode_1_8_9_unload() -> (u16, Vec<u8>) {
        (0, Vec::new())
    }
}
