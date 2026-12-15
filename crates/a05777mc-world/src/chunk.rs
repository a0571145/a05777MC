//! Chunk columns, 16x16x16 sections, nibble arrays, skylight propagation, and
//! Minecraft 1.8.9 (`0x21 ChunkData` / `0x26 MapChunkBulk`) binary serialization.

use crate::block;
use a05777mc_types::{BlockPos, BlockState, ChunkPos};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

/// Process-local monotonic clock epoch for [`monotonic_ms`].
static MONOTONIC_EPOCH: OnceLock<Instant> = OnceLock::new();

/// Returns a process-monotonic millisecond timestamp (`>= 1`) suitable for chunk idle tracking.
///
/// The returned value is strictly non-zero (`elapsed_ms + 1`, saturating at `u64::MAX`) so `0`
/// can never be confused with an uninitialized timestamp.
#[inline]
pub fn monotonic_ms() -> u64 {
    let epoch = MONOTONIC_EPOCH.get_or_init(Instant::now);
    let elapsed = epoch.elapsed().as_millis().min((u64::MAX - 1) as u128) as u64;
    elapsed + 1
}

/// Globally monotonic non-zero revision generator so unloading and reloading a chunk from
/// Anvil never resets its revision back to `1` and collides with stale wire-cache entries.
static NEXT_CHUNK_REVISION: AtomicU64 = AtomicU64::new(1);

#[inline]
fn next_chunk_revision() -> u64 {
    let r = NEXT_CHUNK_REVISION.fetch_add(1, Ordering::Relaxed);
    if r == 0 {
        NEXT_CHUNK_REVISION.fetch_add(1, Ordering::Relaxed)
    } else {
        r
    }
}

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
const TOTAL_CHUNK_BLOCKS: usize = NUM_SECTIONS * SECTION_VOLUME;

struct SkylightScratch {
    opacities: Vec<u8>,
    sky: Vec<u8>,
    queue: VecDeque<u32>,
}

impl SkylightScratch {
    fn new() -> Self {
        Self {
            opacities: vec![0u8; TOTAL_CHUNK_BLOCKS],
            sky: vec![15u8; TOTAL_CHUNK_BLOCKS],
            queue: VecDeque::with_capacity(512),
        }
    }
}

struct BlocklightScratch {
    light: Vec<u8>,
    queue: VecDeque<u32>,
}

impl BlocklightScratch {
    fn new() -> Self {
        Self {
            light: vec![0u8; TOTAL_CHUNK_BLOCKS],
            queue: VecDeque::with_capacity(256),
        }
    }
}

struct IncrementalLightScratch {
    remove_q: VecDeque<(u8, u8, u8, u8)>,
    add_q: VecDeque<(u8, u8, u8)>,
}

impl IncrementalLightScratch {
    fn new() -> Self {
        Self {
            remove_q: VecDeque::with_capacity(256),
            add_q: VecDeque::with_capacity(256),
        }
    }
}

thread_local! {
    static SKYLIGHT_SCRATCH: RefCell<SkylightScratch> = RefCell::new(SkylightScratch::new());
    static BLOCKLIGHT_SCRATCH: RefCell<BlocklightScratch> = RefCell::new(BlocklightScratch::new());
    static INC_LIGHT_SCRATCH: RefCell<IncrementalLightScratch> =
        RefCell::new(IncrementalLightScratch::new());
}

#[inline]
const fn pack_light_node(x: usize, y: usize, z: usize, level: u8) -> u32 {
    (x as u32) | ((z as u32) << 4) | ((y as u32) << 8) | ((level as u32) << 16)
}

#[inline]
const fn unpack_light_node(packed: u32) -> (usize, usize, usize, u8) {
    let x = (packed & 0x0F) as usize;
    let z = ((packed >> 4) & 0x0F) as usize;
    let y = ((packed >> 8) & 0xFF) as usize;
    let level = ((packed >> 16) & 0xFF) as u8;
    (x, y, z, level)
}

/// Returns the cached MC 1.8.9 `ground_up_continuous = true` payload for a pure empty-air chunk
/// with default Plains (`1`) biomes (`primary_bit_mask = 0x0001`).
pub(crate) fn empty_void_chunk_payload_1_8_9(sky_light: bool) -> (u16, Vec<u8>) {
    static SKY_PAYLOAD: OnceLock<Vec<u8>> = OnceLock::new();
    static NO_SKY_PAYLOAD: OnceLock<Vec<u8>> = OnceLock::new();
    let bytes = if sky_light {
        SKY_PAYLOAD.get_or_init(|| {
            let total_bytes = SECTION_VOLUME * 2 + NIBBLE_BYTES + NIBBLE_BYTES + 256;
            let mut data = Vec::with_capacity(total_bytes);
            data.resize(SECTION_VOLUME * 2 + NIBBLE_BYTES, 0u8);
            data.resize(data.len() + NIBBLE_BYTES, 0xFF);
            data.resize(data.len() + 256, 1u8);
            data
        })
    } else {
        NO_SKY_PAYLOAD.get_or_init(|| {
            let total_bytes = SECTION_VOLUME * 2 + NIBBLE_BYTES + 256;
            let mut data = Vec::with_capacity(total_bytes);
            data.resize(SECTION_VOLUME * 2 + NIBBLE_BYTES, 0u8);
            data.resize(data.len() + 256, 1u8);
            data
        })
    };
    (0x0001, bytes.clone())
}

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
    /// Standard Named NBT root compound bytes (`a05777mc_nbt::to_bytes("", compound)`).
    pub nbt: Vec<u8>,
}

/// A 16x256x16 world chunk column.
#[derive(Debug)]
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
    /// Globally monotonic non-zero revision counter incremented on chunk creation and every
    /// block, biome, block-entity, and lighting mutation (never `0`).
    pub(crate) revision: u64,
    /// Process-monotonic millisecond timestamp (`>= 1`) of the most recent chunk access,
    /// updated with 1-second write throttling on read paths to avoid cache-line contention.
    pub(crate) last_accessed_ms: AtomicU64,
}

impl Clone for Chunk {
    fn clone(&self) -> Self {
        Self {
            pos: self.pos,
            sections: self.sections.clone(),
            biomes: self.biomes,
            dirty: self.dirty,
            inhabited_time: self.inhabited_time,
            block_entities: self.block_entities.clone(),
            preserved_entities_nbt: self.preserved_entities_nbt.clone(),
            unloaded: self.unloaded,
            revision: self.revision,
            last_accessed_ms: AtomicU64::new(self.last_accessed_ms.load(Ordering::Relaxed)),
        }
    }
}

impl PartialEq for Chunk {
    fn eq(&self, other: &Self) -> bool {
        self.pos == other.pos
            && self.sections == other.sections
            && self.biomes == other.biomes
            && self.dirty == other.dirty
            && self.inhabited_time == other.inhabited_time
            && self.block_entities == other.block_entities
            && self.preserved_entities_nbt == other.preserved_entities_nbt
    }
}

impl Eq for Chunk {}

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
            revision: next_chunk_revision(),
            last_accessed_ms: AtomicU64::new(monotonic_ms()),
        }
    }

    /// Returns the chunk's last-accessed process-monotonic millisecond timestamp (`>= 1`).
    #[inline]
    pub fn last_accessed_ms(&self) -> u64 {
        self.last_accessed_ms.load(Ordering::Relaxed)
    }

    /// Refreshes `last_accessed_ms` with a 1-second write throttle so concurrent readers avoid
    /// cache-line bouncing on hot chunks.
    #[inline]
    pub fn touch(&self) {
        self.touch_at(monotonic_ms());
    }

    #[inline]
    fn touch_at(&self, now: u64) {
        let prev = self.last_accessed_ms.load(Ordering::Relaxed);
        if now.saturating_sub(prev) >= 1_000 {
            self.last_accessed_ms.fetch_max(now, Ordering::Relaxed);
        }
    }

    /// Monotonically refreshes `last_accessed_ms` to at least the current [`monotonic_ms`]
    /// timestamp without the 1-second read-path throttle.
    #[inline]
    pub fn touch_now(&self) {
        self.last_accessed_ms
            .fetch_max(monotonic_ms(), Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn set_last_accessed_ms_for_test(&self, ms: u64) {
        self.last_accessed_ms.store(ms, Ordering::Relaxed);
    }

    /// Returns the chunk's globally monotonic non-zero mutation revision counter (`>= 1`).
    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    #[inline]
    pub(crate) fn bump_revision(&mut self) {
        self.revision = next_chunk_revision();
    }

    /// Inserts or replaces a [`ChunkBlockEntity`] in this chunk, marking it dirty and bumping its revision.
    pub fn set_block_entity(&mut self, be: ChunkBlockEntity) {
        if let Some(existing) = self
            .block_entities
            .iter_mut()
            .find(|cur| cur.x == be.x && cur.y == be.y && cur.z == be.z)
        {
            *existing = be;
        } else {
            self.block_entities.push(be);
        }
        self.dirty = true;
        self.bump_revision();
    }

    /// Removes and returns the [`ChunkBlockEntity`] at world coordinates `pos`, if present,
    /// marking the chunk dirty and bumping its revision.
    pub fn remove_block_entity(&mut self, pos: BlockPos) -> Option<ChunkBlockEntity> {
        let idx = self
            .block_entities
            .iter()
            .position(|be| be.x == pos.x && be.y == pos.y && be.z == pos.z)?;
        let removed = self.block_entities.remove(idx);
        self.dirty = true;
        self.bump_revision();
        Some(removed)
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
            let mut mutated = false;
            if !self.block_entities.is_empty() {
                let before = self.block_entities.len();
                self.block_entities
                    .retain(|be| !(be.x == wx && be.y == wy && be.z == wz));
                if self.block_entities.len() != before {
                    mutated = true;
                }
            }
            let Some(sec) = &mut self.sections[sy] else {
                if mutated {
                    self.dirty = true;
                    self.bump_revision();
                }
                return (BlockState::AIR, false);
            };
            let prev = sec.set_block(x, ly, z, BlockState::AIR);
            if !prev.is_air() {
                mutated = true;
            }
            if sec.is_empty() && !sec.has_block_light() {
                self.sections[sy] = None;
            }
            if mutated {
                self.dirty = true;
                self.bump_revision();
            }
            return (prev, false);
        }

        let created_section = self.sections[sy].is_none();
        let sec = self.sections[sy].get_or_insert_with(|| Box::new(ChunkSection::new()));
        let prev = sec.set_block(x, ly, z, state);
        let mut mutated = prev != state;
        if state.block_id() != prev.block_id() && !self.block_entities.is_empty() {
            let before = self.block_entities.len();
            self.block_entities
                .retain(|be| !(be.x == wx && be.y == wy && be.z == wz));
            if self.block_entities.len() != before {
                mutated = true;
            }
        }
        if mutated {
            self.dirty = true;
            self.bump_revision();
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
            self.bump_revision();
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
        self.recalculate_skylight_inner(true);
    }

    fn recalculate_skylight_inner(&mut self, update_blocklight: bool) {
        #[inline]
        fn flat_idx(x: usize, y: usize, z: usize) -> usize {
            (y << 8) | (z << 4) | x
        }

        const DIRS: [(isize, isize, isize); 6] = [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ];

        let Some(highest_sec) = self.sections.iter().rposition(Option::is_some) else {
            return;
        };

        let top_y = ((highest_sec + 1) * SECTION_SIZE).min(CHUNK_HEIGHT) - 1;
        let active_len = ((top_y + 2).min(CHUNK_HEIGHT)) << 8;

        let any_opacity = SKYLIGHT_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            let SkylightScratch {
                opacities,
                sky,
                queue,
            } = &mut *scratch;

            opacities[..active_len].fill(0);
            let mut col_has_opacity = [0u16; SECTION_SIZE];
            let mut col_top_opaque_y = [[0u8; SECTION_SIZE]; SECTION_SIZE];
            let mut any_opacity = false;

            for (sy, maybe_sec) in self.sections.iter().enumerate().take(highest_sec + 1) {
                let Some(sec) = maybe_sec else {
                    continue;
                };
                if sec.is_empty() {
                    continue;
                }
                let base_y = sy << 4;
                let sec_base = sy << 12;
                for (idx, &raw) in sec.blocks.iter().enumerate() {
                    if raw == 0 {
                        continue;
                    }
                    let op = block::light_opacity(BlockState(raw).block_id());
                    if op > 0 {
                        opacities[sec_base | idx] = op;
                        let x = idx & 0x0F;
                        let z = (idx >> 4) & 0x0F;
                        let y = (base_y | (idx >> 8)) as u8;
                        col_has_opacity[z] |= 1u16 << x;
                        if y > col_top_opaque_y[z][x] {
                            col_top_opaque_y[z][x] = y;
                        }
                        any_opacity = true;
                    }
                }
            }

            if !any_opacity {
                return false;
            }

            sky[..active_len].fill(15);

            // Vertical direct skylight pass — only touches columns containing at least one opaque block.
            for z in 0..SECTION_SIZE {
                let mut mask = col_has_opacity[z];
                while mask != 0 {
                    let x = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    let col_top = col_top_opaque_y[z][x] as usize;
                    let mut light: u8 = 15;
                    for y in (0..=col_top).rev() {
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

            // Only enqueue boundary cells adjacent to shadowed columns that can improve a neighbor.
            queue.clear();
            let scan_cap = (top_y + 1).min(CHUNK_HEIGHT - 1);
            for z in 0..SECTION_SIZE {
                for x in 0..SECTION_SIZE {
                    let mut max_y: Option<usize> = None;
                    if (col_has_opacity[z] & (1u16 << x)) != 0 {
                        max_y = Some(((col_top_opaque_y[z][x] as usize) + 1).min(scan_cap));
                    }
                    if x > 0 && (col_has_opacity[z] & (1u16 << (x - 1))) != 0 {
                        let ny = col_top_opaque_y[z][x - 1] as usize;
                        max_y = Some(max_y.map_or(ny, |cur| cur.max(ny)));
                    }
                    if x + 1 < SECTION_SIZE && (col_has_opacity[z] & (1u16 << (x + 1))) != 0 {
                        let ny = col_top_opaque_y[z][x + 1] as usize;
                        max_y = Some(max_y.map_or(ny, |cur| cur.max(ny)));
                    }
                    if z > 0 && (col_has_opacity[z - 1] & (1u16 << x)) != 0 {
                        let ny = col_top_opaque_y[z - 1][x] as usize;
                        max_y = Some(max_y.map_or(ny, |cur| cur.max(ny)));
                    }
                    if z + 1 < SECTION_SIZE && (col_has_opacity[z + 1] & (1u16 << x)) != 0 {
                        let ny = col_top_opaque_y[z + 1][x] as usize;
                        max_y = Some(max_y.map_or(ny, |cur| cur.max(ny)));
                    }
                    let Some(col_scan_top) = max_y else {
                        continue;
                    };
                    for y in 0..=col_scan_top {
                        let level = sky[flat_idx(x, y, z)];
                        if level <= 1 {
                            continue;
                        }
                        for &(dx, dy, dz) in &DIRS {
                            let nx = x as isize + dx;
                            let ny = y as isize + dy;
                            let nz = z as isize + dz;
                            if !(0..16).contains(&nx)
                                || ny < 0
                                || ny > top_y as isize
                                || !(0..16).contains(&nz)
                            {
                                continue;
                            }
                            let n_idx = flat_idx(nx as usize, ny as usize, nz as usize);
                            let min_step = opacities[n_idx].max(1);
                            if level.saturating_sub(min_step) > sky[n_idx] {
                                queue.push_back(pack_light_node(x, y, z, level));
                                break;
                            }
                        }
                    }
                }
            }

            // Propagate skylight horizontally and downwards across all vertical sections
            // (including empty `None` air sections so overhangs/caves above/below empty gaps receive light).
            while let Some(packed) = queue.pop_front() {
                let (x, y, z, level) = unpack_light_node(packed);
                if level <= 1 {
                    continue;
                }
                for &(dx, dy, dz) in &DIRS {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    let nz = z as isize + dz;
                    if !(0..16).contains(&nx)
                        || ny < 0
                        || ny > top_y as isize
                        || !(0..16).contains(&nz)
                    {
                        continue;
                    }
                    let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                    let n_idx = flat_idx(nx, ny, nz);
                    let opacity = opacities[n_idx].max(1);
                    let new_light = level.saturating_sub(opacity);
                    if new_light > sky[n_idx] {
                        sky[n_idx] = new_light;
                        if new_light > 1 {
                            queue.push_back(pack_light_node(nx, ny, nz, new_light));
                        }
                    }
                }
            }

            if queue.capacity() > 8192 {
                queue.shrink_to(2048);
            }
            true
        });

        // Compute block light BEFORE writing sky light back so any newly allocated
        // block-light-carrying air section also receives exact computed sky light values.
        if update_blocklight {
            self.recalculate_blocklight_inner(false);
        }

        if !any_opacity {
            for sec in self.sections.iter_mut().flatten() {
                sec.sky_light.data.fill(0xFF);
            }
            self.bump_revision();
            return;
        }

        SKYLIGHT_SCRATCH.with(|cell| {
            let scratch = cell.borrow();
            let sky = &scratch.sky;
            for (sy, maybe_sec) in self.sections.iter_mut().enumerate() {
                let Some(sec) = maybe_sec else {
                    continue;
                };
                if sy > highest_sec {
                    sec.sky_light.data.fill(0xFF);
                    continue;
                }
                let base = sy << 12;
                let src = &sky[base..base + SECTION_VOLUME];
                let (pairs, _) = src.as_chunks::<2>();
                for (byte, &[lo, hi]) in sec.sky_light.data.iter_mut().zip(pairs) {
                    *byte = (lo & 0x0F) | ((hi & 0x0F) << 4);
                }
            }
        });
        self.bump_revision();
    }

    /// Recomputes intra-chunk block light from emissive blocks, allocating/retaining air sections
    /// that carry non-zero block light and pruning empty unlit sections.
    pub fn recalculate_blocklight(&mut self) {
        self.recalculate_blocklight_inner(true);
    }

    fn recalculate_blocklight_inner(&mut self, init_sky_for_new_sections: bool) {
        #[inline]
        fn flat_idx(x: usize, y: usize, z: usize) -> usize {
            (y << 8) | (z << 4) | x
        }

        const DIRS: [(isize, isize, isize); 6] = [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ];

        BLOCKLIGHT_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            let BlocklightScratch { light, queue } = &mut *scratch;
            queue.clear();
            let mut has_emissive = false;
            let mut min_em_sy = NUM_SECTIONS;
            let mut max_em_sy = 0usize;

            for (sy, maybe_sec) in self.sections.iter_mut().enumerate() {
                let Some(sec) = maybe_sec else {
                    continue;
                };
                sec.block_light = NibbleArray::new();
                if sec.is_empty() {
                    continue;
                }
                let base_y = sy << 4;
                for (idx, &raw) in sec.blocks.iter().enumerate() {
                    if raw == 0 {
                        continue;
                    }
                    let emit = block::light_emission(BlockState(raw).block_id());
                    if emit > 0 {
                        has_emissive = true;
                        min_em_sy = min_em_sy.min(sy);
                        max_em_sy = max_em_sy.max(sy);
                        if emit > 1 {
                            let x = idx & 0x0F;
                            let z = (idx >> 4) & 0x0F;
                            let ly = idx >> 8;
                            queue.push_back(pack_light_node(x, base_y | ly, z, emit));
                        } else {
                            sec.block_light.set(idx, emit);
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
                self.bump_revision();
                return;
            }

            let lo_sy = min_em_sy.saturating_sub(1);
            let hi_sy = (max_em_sy + 1).min(NUM_SECTIONS - 1);
            let lo_y = lo_sy << 4;
            let hi_y = ((hi_sy + 1) << 4) - 1;
            light[(lo_sy << 12)..((hi_sy + 1) << 12)].fill(0);

            for (sy, maybe_sec) in self
                .sections
                .iter()
                .enumerate()
                .take(max_em_sy + 1)
                .skip(min_em_sy)
            {
                let Some(sec) = maybe_sec else {
                    continue;
                };
                if sec.is_empty() {
                    continue;
                }
                let sec_base = sy << 12;
                for (idx, &raw) in sec.blocks.iter().enumerate() {
                    if raw == 0 {
                        continue;
                    }
                    let emit = block::light_emission(BlockState(raw).block_id());
                    if emit > 0 {
                        light[sec_base | idx] = emit;
                    }
                }
            }

            while let Some(packed) = queue.pop_front() {
                let (x, y, z, level) = unpack_light_node(packed);
                if level <= 1 {
                    continue;
                }
                for &(dx, dy, dz) in &DIRS {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    let nz = z as isize + dz;
                    if !(0..16).contains(&nx)
                        || ny < lo_y as isize
                        || ny > hi_y as isize
                        || !(0..16).contains(&nz)
                    {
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
                            queue.push_back(pack_light_node(nx, ny, nz, new_light));
                        }
                    }
                }
            }

            if queue.capacity() > 4096 {
                queue.shrink_to(1024);
            }

            for sy in 0..NUM_SECTIONS {
                if sy < lo_sy || sy > hi_sy {
                    if let Some(sec) = &mut self.sections[sy] {
                        if sec.is_empty() {
                            self.sections[sy] = None;
                        }
                    }
                    continue;
                }
                let base = sy << 12;
                let section_slice = &light[base..base + SECTION_VOLUME];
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
                let (pairs, _) = section_slice.as_chunks::<2>();
                for (byte, &[lo, hi]) in sec.block_light.data.iter_mut().zip(pairs) {
                    *byte = (lo & 0x0F) | ((hi & 0x0F) << 4);
                }
            }
            self.bump_revision();
        });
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
                if prev_em == 0 && next_em == 0 {
                    // Shadowed-column zero-alloc skylight recompute without redoing full blocklight;
                    // step 2 below handles any nearby blocklight incrementally with O(1) early exit.
                    self.recalculate_skylight_inner(false);
                } else {
                    self.recalculate_skylight();
                    return;
                }
            } else if let Some(highest_sec) = self.sections.iter().rposition(Option::is_some) {
                let mut direct_sky = [15u8; CHUNK_HEIGHT];
                let mut sky = 15u8;
                for s in (0..=highest_sec).rev() {
                    let base_y = s << 4;
                    if let Some(sec) = &self.sections[s] {
                        for ly in (0..SECTION_SIZE).rev() {
                            let op = block::light_opacity(sec.get_block(x, ly, z).block_id());
                            let step = if sky == 15 { op } else { op.max(1) };
                            sky = sky.saturating_sub(step);
                            direct_sky[base_y | ly] = sky;
                        }
                    } else if sky < 15 {
                        for ly in (0..SECTION_SIZE).rev() {
                            sky = sky.saturating_sub(1);
                            direct_sky[base_y | ly] = sky;
                        }
                    }
                }

                INC_LIGHT_SCRATCH.with(|cell| {
                    let mut scratch = cell.borrow_mut();
                    let IncrementalLightScratch { remove_q, add_q } = &mut *scratch;
                    remove_q.clear();
                    add_q.clear();

                    if next_op > prev_op {
                        // Opacity increased (roof/wall closed): clear column from `y` down until opaque floor
                        // or empty void below (since `!has_empty_between_present`, no present sections lie below).
                        let mut cy = y;
                        loop {
                            let cur_s = cy >> 4;
                            if self.sections[cur_s].is_none() {
                                if cur_s == sy && cur_s > 0 {
                                    cy = (cur_s << 4) - 1;
                                    continue;
                                }
                                break;
                            }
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
                            if cy == 0 {
                                break;
                            }
                            cy -= 1;
                        }
                        // If the modified block is still partially transparent, neighbors may still light it.
                        if next_op < 15 {
                            for &(dx, dy, dz) in &DIRS {
                                let nx = x as isize + dx;
                                let ny = y as isize + dy;
                                let nz = z as isize + dz;
                                if (0..16).contains(&nx)
                                    && (0..256).contains(&ny)
                                    && (0..16).contains(&nz)
                                {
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
                        let mut cy = y;
                        loop {
                            let cur_s = cy >> 4;
                            if self.sections[cur_s].is_none() {
                                if cur_s == sy && cur_s > 0 {
                                    cy = (cur_s << 4) - 1;
                                    continue;
                                }
                                break;
                            }
                            let old_sky = self.get_sky_at(x, cy, z);
                            let new_direct = direct_sky[cy];
                            if new_direct > old_sky {
                                self.set_sky_at(x, cy, z, new_direct);
                                add_q.push_back((x as u8, cy as u8, z as u8));
                            }
                            if cy < y && self.block_opacity_at(x, cy, z) >= 15 {
                                break;
                            }
                            if cy == 0 {
                                break;
                            }
                            cy -= 1;
                        }
                        for &(dx, dy, dz) in &DIRS {
                            let nx = x as isize + dx;
                            let ny = y as isize + dy;
                            let nz = z as isize + dz;
                            if (0..16).contains(&nx)
                                && (0..256).contains(&ny)
                                && (0..16).contains(&nz)
                            {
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
                            if !(0..16).contains(&nx)
                                || !(0..256).contains(&ny)
                                || !(0..16).contains(&nz)
                            {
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
                            if !(0..16).contains(&nx)
                                || !(0..256).contains(&ny)
                                || !(0..16).contains(&nz)
                            {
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

                    if remove_q.capacity() > 4096 {
                        remove_q.shrink_to(1024);
                    }
                    if add_q.capacity() > 4096 {
                        add_q.shrink_to(1024);
                    }
                });
                self.bump_revision();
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

        INC_LIGHT_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            let IncrementalLightScratch { remove_q, add_q } = &mut *scratch;
            remove_q.clear();
            add_q.clear();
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

            if remove_q.capacity() > 4096 {
                remove_q.shrink_to(1024);
            }
            if add_q.capacity() > 4096 {
                add_q.shrink_to(1024);
            }
        });
        self.bump_revision();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anvil::AnvilStorage;
    use crate::generator::EmptyGenerator;
    use crate::world::World;
    use a05777mc_types::{Difficulty, Dimension};
    use std::sync::Arc;

    #[test]
    fn monotonic_chunk_revision_never_resets_across_unload_reload_and_never_zero() {
        let mut a = Chunk::new(ChunkPos::new(0, 0));
        let rev_a0 = a.revision();
        assert!(rev_a0 >= 1);
        a.set_block(1, 64, 1, BlockState::new(block::STONE, 0));
        let rev_a1 = a.revision();
        assert!(rev_a1 > rev_a0);

        let b = Chunk::new(ChunkPos::new(0, 0));
        assert!(b.revision() > rev_a1);
        assert_ne!(b.revision(), 0);

        // Save -> unload -> reload via AnvilStorage: reloaded revision must strictly exceed prior rev!
        let dir = tempfile::tempdir().unwrap();
        let world = World::new(
            "rev_reload_test",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(dir.path())),
            Difficulty::Normal,
            Dimension::Overworld,
        );
        assert!(world.has_storage());
        assert!(!world.is_read_only());

        let pos = BlockPos::new(32, 64, -16);
        let cpos = pos.chunk_pos();
        world.set_block(pos, BlockState::new(block::WOOL, 14));
        let rev_before_unload = world.get_chunk_revision(cpos).expect("loaded");
        assert!(rev_before_unload >= 1);

        assert!(world.unload_chunk(cpos).unwrap());
        assert_eq!(world.get_chunk_revision(cpos), None);

        // Reload from disk via get_block: revision must be strictly greater (never reset to 1!).
        assert_eq!(world.get_block(pos), BlockState::new(block::WOOL, 14));
        let rev_after_reload = world.get_chunk_revision(cpos).expect("reloaded");
        assert!(
            rev_after_reload > rev_before_unload,
            "reloaded chunk revision {rev_after_reload} must exceed prior {rev_before_unload}"
        );
        assert_ne!(rev_after_reload, 0);
        assert_ne!(rev_after_reload, 1);
    }

    #[test]
    fn chunk_monotonic_access_timestamp_throttling_and_touch_now() {
        let t0 = monotonic_ms();
        assert!(t0 >= 1);
        let chunk = Chunk::new(ChunkPos::new(1, 2));
        let initial = chunk.last_accessed_ms();
        assert!(initial >= t0);

        // Throttled touch skips writes when < 1_000 ms have elapsed.
        chunk.set_last_accessed_ms_for_test(10_000);
        chunk.touch_at(10_999);
        assert_eq!(chunk.last_accessed_ms(), 10_000);

        // Throttled touch updates once >= 1_000 ms have elapsed and never steps backward.
        chunk.touch_at(11_000);
        assert_eq!(chunk.last_accessed_ms(), 11_000);
        chunk.touch_at(5_000);
        assert_eq!(chunk.last_accessed_ms(), 11_000);

        // Clone preserves last_accessed_ms, and touch_now monotonically refreshes without
        // throttling or stepping backward if another thread observed a newer timestamp.
        let cloned = chunk.clone();
        assert_eq!(cloned.last_accessed_ms(), 11_000);
        cloned.touch_now();
        assert!(cloned.last_accessed_ms() >= 11_000);
        assert!(cloned.last_accessed_ms() >= monotonic_ms().saturating_sub(1_000));

        let fresh = Chunk::new(ChunkPos::new(1, 3));
        let before_touch_now = monotonic_ms();
        fresh.set_last_accessed_ms_for_test(before_touch_now.saturating_sub(1));
        fresh.touch_now();
        assert!(fresh.last_accessed_ms() >= before_touch_now);

        fresh.set_last_accessed_ms_for_test(u64::MAX);
        fresh.touch_now();
        assert_eq!(fresh.last_accessed_ms(), u64::MAX);
    }
}
