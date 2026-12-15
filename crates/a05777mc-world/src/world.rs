//! Thread-safe world state managing loaded chunks, generators, and Anvil persistence.

use crate::anvil::{AnvilError, AnvilStorage};
use crate::block;
use crate::chunk::{empty_void_chunk_payload_1_8_9, Chunk, ChunkBlockEntity};
use crate::generator::WorldGenerator;
use dashmap::{DashMap, DashSet};
use parking_lot::{Mutex, RwLock};
use a05777mc_types::{BlockPos, BlockState, ChunkPos, Difficulty, Dimension, Location};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicI8, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

const LOAD_LOCK_STRIPES: usize = 64;
const MAX_KNOWN_EMPTY_CHUNKS: usize = 131_072;

static NEXT_WORLD_ID: AtomicU64 = AtomicU64::new(1);

/// Thread-safe Minecraft 1.8.9 world instance.
pub struct World {
    id: u64,
    name: String,
    chunks: DashMap<ChunkPos, Arc<RwLock<Chunk>>>,
    known_empty_chunks: DashSet<ChunkPos>,
    load_locks: Box<[Mutex<()>; LOAD_LOCK_STRIPES]>,
    world_age: AtomicI64,
    time_of_day: AtomicI64,
    difficulty: AtomicU8,
    dimension: AtomicI8,
    spawn_position: RwLock<Location>,
    generator: Arc<dyn WorldGenerator>,
    storage: Option<AnvilStorage>,
    read_only: AtomicBool,
}

impl World {
    /// Creates a new [`World`] with the given generator, optional Anvil storage, difficulty, and dimension.
    pub fn new(
        name: impl Into<String>,
        generator: Arc<dyn WorldGenerator>,
        storage: Option<AnvilStorage>,
        difficulty: Difficulty,
        dimension: Dimension,
    ) -> Self {
        let spawn = generator.spawn_location();
        Self {
            id: NEXT_WORLD_ID.fetch_add(1, Ordering::Relaxed),
            name: name.into(),
            chunks: DashMap::new(),
            known_empty_chunks: DashSet::new(),
            load_locks: Box::new(std::array::from_fn(|_| Mutex::new(()))),
            world_age: AtomicI64::new(0),
            time_of_day: AtomicI64::new(0),
            difficulty: AtomicU8::new(difficulty.as_u8()),
            dimension: AtomicI8::new(dimension.as_i8()),
            spawn_position: RwLock::new(spawn),
            generator,
            storage,
            read_only: AtomicBool::new(false),
        }
    }

    /// Creates a new read-only [`World`] that reads from optional Anvil storage but never writes
    /// dirty chunks back to disk on [`Self::save_all_dirty`] or [`Self::unload_chunk`].
    pub fn new_readonly(
        name: impl Into<String>,
        generator: Arc<dyn WorldGenerator>,
        storage: Option<AnvilStorage>,
        difficulty: Difficulty,
        dimension: Dimension,
    ) -> Self {
        let world = Self::new(name, generator, storage, difficulty, dimension);
        world.set_read_only(true);
        world
    }

    #[inline]
    fn load_lock(&self, pos: ChunkPos) -> &Mutex<()> {
        let mut h = (pos.x as u32 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ (pos.z as u32 as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 33;
        &self.load_locks[(h as usize) & (LOAD_LOCK_STRIPES - 1)]
    }

    /// Returns `true` if this world is read-only and skips saving chunks to disk.
    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::Acquire)
    }

    /// Returns `true` if this world is backed by on-disk [`AnvilStorage`].
    #[inline]
    pub fn has_storage(&self) -> bool {
        self.storage.is_some()
    }

    /// Sets whether this world is read-only.
    pub fn set_read_only(&self, read_only: bool) {
        self.read_only.store(read_only, Ordering::Release);
    }

    /// Returns the unique monotonically increasing runtime ID of this world instance.
    #[inline]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Returns the world name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns `true` if this world's generator produces pure empty void chunks everywhere.
    #[inline]
    pub fn is_empty_void(&self) -> bool {
        self.generator.is_empty_void()
    }

    /// Returns `true` if the chunk at `pos` is currently loaded in memory without triggering
    /// disk I/O or chunk generation.
    pub fn is_chunk_loaded(&self, pos: ChunkPos) -> bool {
        self.chunks.contains_key(&pos)
    }

    /// Returns `true` if `pos` is confirmed to be an unallocated empty-void chunk (not currently
    /// loaded in memory, backed by an empty-void generator, and either storage-less or previously
    /// probed as absent on disk).
    ///
    /// Never triggers disk I/O or chunk generation.
    #[inline]
    pub fn is_chunk_known_empty(&self, pos: ChunkPos) -> bool {
        if self.chunks.contains_key(&pos) {
            return false;
        }
        self.generator.is_empty_void()
            && (self.storage.is_none() || self.known_empty_chunks.contains(&pos))
    }

    /// Returns `true` if the chunk at `pos` is currently loaded in memory or confirmed to be an
    /// empty-void chunk, without triggering disk I/O or chunk generation.
    #[inline]
    pub fn is_chunk_loaded_or_empty(&self, pos: ChunkPos) -> bool {
        if self.chunks.contains_key(&pos) {
            return true;
        }
        if !self.generator.is_empty_void() {
            return false;
        }
        // Re-check `chunks` after `known_empty_chunks` so concurrent promotion
        // (`chunks.insert` followed by `known_empty_chunks.remove`) never flashes `false`.
        self.storage.is_none()
            || self.known_empty_chunks.contains(&pos)
            || self.chunks.contains_key(&pos)
    }

    #[inline]
    fn record_known_empty_chunk(&self, pos: ChunkPos) {
        if !self.known_empty_chunks.contains(&pos) {
            if self.known_empty_chunks.len() >= MAX_KNOWN_EMPTY_CHUNKS {
                self.known_empty_chunks.clear();
            }
            self.known_empty_chunks.insert(pos);
        }
    }

    /// Returns the monotonically increasing revision counter of the loaded chunk at `cpos`,
    /// or `None` if the chunk is not currently loaded in memory.
    pub fn get_chunk_revision(&self, cpos: ChunkPos) -> Option<u64> {
        let chunk_lock = self.chunks.get(&cpos).map(|entry| Arc::clone(entry.value()))?;
        let guard = chunk_lock.read();
        guard.touch();
        Some(guard.revision())
    }

    /// Samples all blocks in the axis-aligned box `[min_x..min_x+dx) x [min_y..min_y+dy) x [min_z..min_z+dz)`
    /// from currently loaded chunks into `out`, locking each touched [`Chunk`] at most once.
    ///
    /// Entries are stored in Y-Z-X order: `out[(iy * dz + iz) * dx + ix]` where
    /// `ix = x - min_x`, `iy = y - min_y`, `iz = z - min_z`. Unloaded chunks and coordinates
    /// outside `0..256` are populated with [`BlockState::AIR`] without triggering disk I/O or generation.
    #[allow(clippy::too_many_arguments)]
    pub fn sample_block_box(
        &self,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        dx: usize,
        dy: usize,
        dz: usize,
        out: &mut [BlockState],
    ) {
        let Some(total) = dx.checked_mul(dy).and_then(|v| v.checked_mul(dz)) else {
            return;
        };
        if total == 0 || out.len() < total {
            return;
        }

        let min_x_i64 = i64::from(min_x);
        let min_y_i64 = i64::from(min_y);
        let min_z_i64 = i64::from(min_z);
        let max_x_i64 = min_x_i64 + (dx as i64) - 1;
        let max_z_i64 = min_z_i64 + (dz as i64) - 1;

        let min_cx = min_x_i64.div_euclid(16);
        let max_cx = max_x_i64.div_euclid(16);
        let min_cz = min_z_i64.div_euclid(16);
        let max_cz = max_z_i64.div_euclid(16);

        for cx in min_cx..=max_cx {
            let chunk_min_x = cx * 16;
            let x_lo = min_x_i64.max(chunk_min_x);
            let x_hi = max_x_i64.min(chunk_min_x + 15);
            let ix_lo = (x_lo - min_x_i64) as usize;
            let ix_hi = (x_hi - min_x_i64) as usize;

            for cz in min_cz..=max_cz {
                let chunk_min_z = cz * 16;
                let z_lo = min_z_i64.max(chunk_min_z);
                let z_hi = max_z_i64.min(chunk_min_z + 15);
                let iz_lo = (z_lo - min_z_i64) as usize;
                let iz_hi = (z_hi - min_z_i64) as usize;

                let chunk_lock = match (i32::try_from(cx), i32::try_from(cz)) {
                    (Ok(cxi), Ok(czi)) => self
                        .chunks
                        .get(&ChunkPos::new(cxi, czi))
                        .map(|entry| Arc::clone(entry.value())),
                    _ => None,
                };

                let Some(chunk_lock) = chunk_lock else {
                    for iy in 0..dy {
                        let y_off = iy * dz;
                        for iz in iz_lo..=iz_hi {
                            let row = (y_off + iz) * dx;
                            out[row + ix_lo..=row + ix_hi].fill(BlockState::AIR);
                        }
                    }
                    continue;
                };

                let guard = chunk_lock.read();
                guard.touch();
                let lx_lo = (x_lo - chunk_min_x) as usize;
                let lx_len = ix_hi - ix_lo + 1;

                for iy in 0..dy {
                    let wy = min_y_i64 + (iy as i64);
                    let y_off = iy * dz;
                    if !(0..256).contains(&wy) {
                        for iz in iz_lo..=iz_hi {
                            let row = (y_off + iz) * dx;
                            out[row + ix_lo..=row + ix_hi].fill(BlockState::AIR);
                        }
                        continue;
                    }
                    let sy = (wy as usize) >> 4;
                    let ly = (wy as usize) & 0x0F;
                    let Some(sec) = &guard.sections[sy] else {
                        for iz in iz_lo..=iz_hi {
                            let row = (y_off + iz) * dx;
                            out[row + ix_lo..=row + ix_hi].fill(BlockState::AIR);
                        }
                        continue;
                    };
                    let ly_off = ly << 8;
                    for iz in iz_lo..=iz_hi {
                        let bz = min_z_i64 + (iz as i64);
                        let lz = (bz - chunk_min_z) as usize;
                        let src_start = ly_off | (lz << 4) | lx_lo;
                        let dst_start = (y_off + iz) * dx + ix_lo;
                        for off in 0..lx_len {
                            out[dst_start + off] = BlockState(sec.blocks[src_start + off]);
                        }
                    }
                }
            }
        }
    }

    /// Returns the [`BlockState`] at world coordinates `pos` ONLY if its owning chunk is already
    /// loaded in memory; returns `None` if the chunk is not loaded.
    ///
    /// Never triggers disk I/O or chunk generation.
    pub fn get_block_if_loaded(&self, pos: BlockPos) -> Option<BlockState> {
        let cpos = pos.chunk_pos();
        let chunk_lock = self.chunks.get(&cpos).map(|entry| Arc::clone(entry.value()))?;
        if !(0..256).contains(&pos.y) {
            return Some(BlockState::AIR);
        }
        let (lx, _, lz) = pos.local_coords();
        let guard = chunk_lock.read();
        guard.touch();
        Some(guard.get_block(lx, pos.y as usize, lz))
    }

    /// Returns the [`BlockState`] at world coordinates `pos` if its owning chunk is currently
    /// loaded in memory or confirmed to be an empty-void chunk; returns `None` otherwise.
    ///
    /// Never triggers disk I/O or chunk generation.
    pub fn get_block_if_loaded_or_empty(&self, pos: BlockPos) -> Option<BlockState> {
        if let Some(state) = self.get_block_if_loaded(pos) {
            return Some(state);
        }
        if !self.generator.is_empty_void() {
            return None;
        }
        if self.is_chunk_known_empty(pos.chunk_pos()) {
            return Some(BlockState::AIR);
        }
        // Re-check `chunks` after `known_empty_chunks` so concurrent promotion
        // (`chunks.insert` followed by `known_empty_chunks.remove`) never flashes `None`.
        self.get_block_if_loaded(pos)
    }

    /// Returns `(sky_light, block_light)` at `pos` from loaded chunk section nibbles
    /// (`(15, 0)` if outside loaded chunks or in an empty all-air section).
    pub fn get_light_levels(&self, pos: BlockPos) -> (u8, u8) {
        if !(0..256).contains(&pos.y) {
            return (15, 0);
        }
        let cpos = pos.chunk_pos();
        let Some(chunk_lock) = self.chunks.get(&cpos).map(|entry| Arc::clone(entry.value())) else {
            return (15, 0);
        };
        let (lx, _, lz) = pos.local_coords();
        let y = pos.y as usize;
        let sy = y >> 4;
        let ly = y & 0x0F;
        let idx = crate::chunk::section_index(lx, ly, lz);
        let guard = chunk_lock.read();
        guard.touch();
        match &guard.sections[sy] {
            Some(sec) => (sec.sky_light.get(idx), sec.block_light.get(idx)),
            None => (15, 0),
        }
    }

    /// Preloads all chunks already stored in the underlying [`AnvilStorage`] without generating
    /// new void/terrain chunks. Returns the number of chunks loaded from disk.
    pub fn prewarm_existing_chunks(&self) -> Result<usize, AnvilError> {
        let Some(storage) = &self.storage else {
            return Ok(0);
        };
        let positions = storage.list_existing_chunks()?;
        let mut count = 0usize;
        for pos in positions {
            if self.chunks.contains_key(&pos) {
                continue;
            }
            let _load_guard = self.load_lock(pos).lock();
            if self.chunks.contains_key(&pos) {
                continue;
            }
            if let Some(chunk) = storage.load_chunk(pos)? {
                self.chunks.insert(pos, Arc::new(RwLock::new(chunk)));
                self.known_empty_chunks.remove(&pos);
                count += 1;
            }
        }
        Ok(count)
    }

    /// Ensures the chunk at `pos` is loaded into memory (from Anvil storage or via the generator).
    ///
    /// Returns an error without overwriting or caching a synthetic replacement chunk if Anvil
    /// storage fails to read an existing chunk.
    pub fn try_ensure_chunk_loaded(&self, pos: ChunkPos) -> Result<(), AnvilError> {
        let chunk_lock = self.get_or_load_chunk(pos)?;
        chunk_lock.read().touch();
        Ok(())
    }

    /// Ensures the chunk at `pos` is loaded into memory (from Anvil storage or via the generator).
    pub fn ensure_chunk_loaded(&self, pos: ChunkPos) {
        let _ = self.try_ensure_chunk_loaded(pos);
    }

    fn get_or_load_chunk(&self, pos: ChunkPos) -> Result<Arc<RwLock<Chunk>>, AnvilError> {
        if let Some(entry) = self.chunks.get(&pos) {
            return Ok(Arc::clone(entry.value()));
        }
        // Single-flight striped lock prevents concurrent disk-read / terrain-generation stampedes.
        let _load_guard = self.load_lock(pos).lock();
        if let Some(entry) = self.chunks.get(&pos) {
            return Ok(Arc::clone(entry.value()));
        }
        let loaded = match &self.storage {
            Some(s) => s.load_chunk(pos)?,
            None => None,
        };
        let chunk = loaded.unwrap_or_else(|| self.generator.generate_chunk(pos));
        let arc = Arc::new(RwLock::new(chunk));
        self.chunks.insert(pos, Arc::clone(&arc));
        self.known_empty_chunks.remove(&pos);
        Ok(arc)
    }

    /// Loads an existing chunk from memory or Anvil storage; for non-empty generators falls back
    /// to generating and inserting a new chunk. For [`WorldGenerator::is_empty_void`] generators,
    /// returns `Ok(None)` when absent on disk WITHOUT allocating or inserting an empty [`Chunk`].
    fn get_or_load_chunk_if_present(
        &self,
        pos: ChunkPos,
    ) -> Result<Option<Arc<RwLock<Chunk>>>, AnvilError> {
        if let Some(entry) = self.chunks.get(&pos) {
            return Ok(Some(Arc::clone(entry.value())));
        }
        if self.generator.is_empty_void() {
            let Some(storage) = &self.storage else {
                return Ok(None);
            };
            if self.is_read_only() && self.known_empty_chunks.contains(&pos) {
                return Ok(None);
            }
            let _load_guard = self.load_lock(pos).lock();
            if let Some(entry) = self.chunks.get(&pos) {
                return Ok(Some(Arc::clone(entry.value())));
            }
            if self.is_read_only() && self.known_empty_chunks.contains(&pos) {
                return Ok(None);
            }
            if let Some(chunk) = storage.load_chunk(pos)? {
                let arc = Arc::new(RwLock::new(chunk));
                self.chunks.insert(pos, Arc::clone(&arc));
                self.known_empty_chunks.remove(&pos);
                return Ok(Some(arc));
            }
            self.record_known_empty_chunk(pos);
            return Ok(None);
        }
        self.get_or_load_chunk(pos).map(Some)
    }

    /// Probes whether `pos` holds a real chunk for wire streaming, loading it from storage (or
    /// generating it for non-empty-void worlds) if necessary.
    ///
    /// Returns `Ok(true)` if the chunk is now loaded in memory, `Ok(false)` if it is confirmed
    /// empty-void (recorded in `known_empty_chunks` when storage-backed), or `Err(err)` if Anvil
    /// storage failed (without recording `pos` as empty so callers can avoid poisoning caches).
    pub fn probe_chunk_for_wire(&self, pos: ChunkPos) -> Result<bool, AnvilError> {
        self.get_or_load_chunk_if_present(pos).map(|opt| opt.is_some())
    }

    /// Loads or generates the chunk at `pos` and encodes its Minecraft 1.8.9 chunk data payload
    /// (`ground_up_continuous = true`).
    ///
    /// For pure empty-void worlds ([`WorldGenerator::is_empty_void`]), if no chunk exists in memory
    /// or Anvil storage, returns the cached empty air chunk payload (`primary_bit_mask = 0x0001`)
    /// directly without inserting an empty [`Chunk`] struct into memory.
    ///
    /// If reading an existing `.mca` chunk fails with [`AnvilError`], logs the error and returns a
    /// synthesized valid empty air chunk payload (`primary_bit_mask = 0x0001`) instead of an empty
    /// unload payload `(0, [])` (without mutating disk or caching a corrupt replacement), so 1.8.9
    /// clients do not stay stuck with an unloaded `EmptyChunk` hole.
    pub fn get_or_load_chunk_payload_1_8_9(&self, pos: ChunkPos, sky_light: bool) -> (u16, Vec<u8>) {
        match self.get_or_load_chunk_if_present(pos) {
            Ok(Some(chunk_lock)) => {
                let guard = chunk_lock.read();
                guard.touch();
                guard.encode_1_8_9_chunk_data(true, sky_light)
            }
            Ok(None) => empty_void_chunk_payload_1_8_9(sky_light),
            Err(err) => {
                tracing::error!(
                    world = %self.name,
                    chunk_x = pos.x,
                    chunk_z = pos.z,
                    error = %err,
                    "Anvil 区块加载失败，回退下发空区块以避免 1.8.9 客户端区块缺失"
                );
                empty_void_chunk_payload_1_8_9(sky_light)
            }
        }
    }

    /// Returns the [`BlockState`] at world coordinates `pos`, loading/generating the chunk if needed.
    /// For empty-void worlds, unloaded chunks absent from disk return [`BlockState::AIR`] directly
    /// without inserting an empty [`Chunk`] into memory.
    /// Returns [`BlockState::AIR`] if `pos.y` is outside `0..256` or chunk loading fails.
    pub fn get_block(&self, pos: BlockPos) -> BlockState {
        if !(0..256).contains(&pos.y) {
            return BlockState::AIR;
        }
        let cpos = pos.chunk_pos();
        let Ok(Some(chunk_lock)) = self.get_or_load_chunk_if_present(cpos) else {
            return BlockState::AIR;
        };
        let (lx, _, lz) = pos.local_coords();
        let guard = chunk_lock.read();
        guard.touch();
        guard.get_block(lx, pos.y as usize, lz)
    }

    fn with_loaded_chunk_mut<R>(
        &self,
        pos: ChunkPos,
        f: impl FnOnce(&mut Chunk) -> R,
    ) -> Result<R, AnvilError> {
        loop {
            let chunk_lock = self.get_or_load_chunk(pos)?;
            let mut guard = chunk_lock.write();
            if guard.unloaded {
                drop(guard);
                continue;
            }
            guard.touch();
            return Ok(f(&mut guard));
        }
    }

    /// Sets the [`BlockState`] at world coordinates `pos`, marking the chunk dirty and updating
    /// local lighting, returning the previous [`BlockState`].
    pub fn set_block(&self, pos: BlockPos, state: BlockState) -> BlockState {
        if !(0..256).contains(&pos.y) {
            return BlockState::AIR;
        }
        let cpos = pos.chunk_pos();
        let (lx, _, lz) = pos.local_coords();
        let y = pos.y as usize;
        self.with_loaded_chunk_mut(cpos, |guard| {
            let (prev, created_under_higher) = guard.set_block_raw(lx, y, lz, state);
            if created_under_higher {
                guard.recalculate_skylight();
            } else if prev != state {
                guard.update_lighting_at(lx, y, lz, prev, state);
            }
            prev
        })
        .unwrap_or(BlockState::AIR)
    }

    /// Applies a batch of `(BlockPos, BlockState)` edits grouped by chunk, recalculating lighting
    /// only once per touched chunk, and returns `(pos, previous_state, new_state)` for every
    /// in-bounds edit whose owning chunk loaded successfully.
    pub fn set_blocks_batch_with_prev(
        &self,
        edits: &[(BlockPos, BlockState)],
    ) -> Vec<(BlockPos, BlockState, BlockState)> {
        if edits.is_empty() {
            return Vec::new();
        }

        let mut by_chunk: HashMap<ChunkPos, Vec<(BlockPos, BlockState)>> = HashMap::new();
        for &(pos, state) in edits {
            if !(0..256).contains(&pos.y) {
                continue;
            }
            by_chunk.entry(pos.chunk_pos()).or_default().push((pos, state));
        }

        let mut applied = Vec::with_capacity(edits.len());
        for (cpos, chunk_edits) in by_chunk {
            let _ = self.with_loaded_chunk_mut(cpos, |guard| {
                let mut needs_full_relight = false;
                let mut single_light_edit: Option<(usize, usize, usize, BlockState, BlockState)> =
                    None;
                let mut light_change_count = 0usize;

                for (pos, state) in chunk_edits {
                    let (lx, _, lz) = pos.local_coords();
                    let y = pos.y as usize;
                    let (prev, created_under_higher) = guard.set_block_raw(lx, y, lz, state);
                    applied.push((pos, prev, state));
                    if created_under_higher {
                        needs_full_relight = true;
                    }
                    if prev != state {
                        let op_or_em_changed = block::light_opacity(prev.block_id())
                            != block::light_opacity(state.block_id())
                            || block::light_emission(prev.block_id())
                                != block::light_emission(state.block_id());
                        if op_or_em_changed {
                            light_change_count += 1;
                            if light_change_count == 1 {
                                single_light_edit = Some((lx, y, lz, prev, state));
                            } else {
                                needs_full_relight = true;
                            }
                        }
                    }
                }

                if needs_full_relight {
                    guard.recalculate_skylight();
                } else if let Some((lx, y, lz, prev, next)) = single_light_edit {
                    guard.update_lighting_at(lx, y, lz, prev, next);
                }
            });
        }

        applied
    }

    /// Applies a batch of `(BlockPos, BlockState)` edits grouped by chunk, recalculating lighting
    /// only once per touched chunk instead of on every individual block change.
    ///
    /// Returns the number of blocks whose state actually changed.
    pub fn set_blocks_batch(&self, edits: &[(BlockPos, BlockState)]) -> usize {
        self.set_blocks_and_entities_batch(edits, &[])
    }

    /// Applies a batch of block edits and optional [`ChunkBlockEntity`] upserts/removals grouped
    /// by chunk, recalculating lighting only once per touched chunk.
    ///
    /// Block edits are applied before block-entity updates so restored/inserted tile entities at
    /// modified positions are preserved. Returns the number of blocks whose state changed.
    pub fn set_blocks_and_entities_batch(
        &self,
        edits: &[(BlockPos, BlockState)],
        block_entities: &[(BlockPos, Option<ChunkBlockEntity>)],
    ) -> usize {
        if edits.is_empty() && block_entities.is_empty() {
            return 0;
        }

        #[derive(Default)]
        struct ChunkBatch {
            blocks: Vec<(BlockPos, BlockState)>,
            entities: Vec<(BlockPos, Option<ChunkBlockEntity>)>,
        }

        let mut by_chunk: HashMap<ChunkPos, ChunkBatch> = HashMap::new();

        for &(pos, state) in edits {
            if !(0..256).contains(&pos.y) {
                continue;
            }
            by_chunk
                .entry(pos.chunk_pos())
                .or_default()
                .blocks
                .push((pos, state));
        }

        for (pos, maybe_be) in block_entities {
            if !(0..256).contains(&pos.y) {
                continue;
            }
            by_chunk
                .entry(pos.chunk_pos())
                .or_default()
                .entities
                .push((*pos, maybe_be.clone()));
        }

        let mut changed = 0usize;
        for (cpos, batch) in by_chunk {
            let ChunkBatch {
                blocks: chunk_edits,
                entities: chunk_entities,
            } = batch;
            let _ = self.with_loaded_chunk_mut(cpos, |guard| {
                let mut needs_full_relight = false;
                let mut single_light_edit: Option<(usize, usize, usize, BlockState, BlockState)> =
                    None;
                let mut light_change_count = 0usize;

                for (pos, state) in chunk_edits {
                    let (lx, _, lz) = pos.local_coords();
                    let y = pos.y as usize;
                    let (prev, created_under_higher) = guard.set_block_raw(lx, y, lz, state);
                    if created_under_higher {
                        needs_full_relight = true;
                    }
                    if prev != state {
                        changed += 1;
                        let op_or_em_changed = block::light_opacity(prev.block_id())
                            != block::light_opacity(state.block_id())
                            || block::light_emission(prev.block_id())
                                != block::light_emission(state.block_id());
                        if op_or_em_changed {
                            light_change_count += 1;
                            if light_change_count == 1 {
                                single_light_edit = Some((lx, y, lz, prev, state));
                            } else {
                                needs_full_relight = true;
                            }
                        }
                    }
                }

                for (pos, maybe_be) in chunk_entities {
                    match maybe_be {
                        Some(be) => {
                            guard.set_block_entity(be);
                        }
                        None => {
                            let _ = guard.remove_block_entity(pos);
                        }
                    }
                }

                if needs_full_relight {
                    guard.recalculate_skylight();
                } else if let Some((lx, y, lz, prev, next)) = single_light_edit {
                    guard.update_lighting_at(lx, y, lz, prev, next);
                }
            });
        }

        changed
    }

    /// Returns all parsed [`ChunkBlockEntity`] entries for the chunk at `pos`,
    /// loading/generating the chunk if needed (returning an empty `Vec` without allocating
    /// a chunk in memory for pure empty-void worlds absent from disk).
    pub fn get_chunk_block_entities(&self, pos: ChunkPos) -> Vec<ChunkBlockEntity> {
        let Ok(Some(chunk_lock)) = self.get_or_load_chunk_if_present(pos) else {
            return Vec::new();
        };
        let guard = chunk_lock.read();
        guard.touch();
        guard.block_entities.clone()
    }

    /// Returns the [`ChunkBlockEntity`] at world coordinates `pos`, if any.
    pub fn get_block_entity(&self, pos: BlockPos) -> Option<ChunkBlockEntity> {
        if !(0..256).contains(&pos.y) {
            return None;
        }
        let cpos = pos.chunk_pos();
        let Ok(Some(chunk_lock)) = self.get_or_load_chunk_if_present(cpos) else {
            return None;
        };
        let guard = chunk_lock.read();
        guard.touch();
        guard
            .block_entities
            .iter()
            .find(|be| be.x == pos.x && be.y == pos.y && be.z == pos.z)
            .cloned()
    }

    /// Inserts or replaces a [`ChunkBlockEntity`] in its owning chunk and marks the chunk dirty.
    pub fn set_block_entity(&self, be: ChunkBlockEntity) {
        if !(0..256).contains(&be.y) {
            return;
        }
        let pos = BlockPos::new(be.x, be.y, be.z);
        let cpos = pos.chunk_pos();
        let _ = self.with_loaded_chunk_mut(cpos, |guard| {
            guard.set_block_entity(be);
        });
    }

    /// Removes and returns the [`ChunkBlockEntity`] at world coordinates `pos`, if present,
    /// marking the chunk dirty.
    pub fn remove_block_entity(&self, pos: BlockPos) -> Option<ChunkBlockEntity> {
        if !(0..256).contains(&pos.y) {
            return None;
        }
        let cpos = pos.chunk_pos();
        loop {
            let chunk_lock = self.get_or_load_chunk_if_present(cpos).ok()??;
            let mut guard = chunk_lock.write();
            if guard.unloaded {
                drop(guard);
                continue;
            }
            guard.touch();
            return guard.remove_block_entity(pos);
        }
    }

    /// Returns all chunk positions currently loaded in memory.
    pub fn loaded_chunk_positions(&self) -> Vec<ChunkPos> {
        self.chunks.iter().map(|entry| *entry.key()).collect()
    }

    /// Returns loaded chunk positions whose `last_accessed_ms <= max_last_accessed_ms` and that
    /// are eligible for unloading under `allow_discard_dirty`.
    ///
    /// Uses non-blocking `try_read()` on each chunk so contended writers are skipped rather than
    /// stalled.
    pub fn loaded_chunk_candidates_for_unload(
        &self,
        max_last_accessed_ms: u64,
        allow_discard_dirty: bool,
    ) -> Vec<ChunkPos> {
        let cannot_persist = self.is_read_only() || self.storage.is_none();
        let mut candidates = Vec::new();
        for entry in self.chunks.iter() {
            let Some(guard) = entry.value().try_read() else {
                continue;
            };
            if guard.last_accessed_ms() > max_last_accessed_ms {
                continue;
            }
            if guard.dirty && !allow_discard_dirty && cannot_persist {
                continue;
            }
            candidates.push(*entry.key());
        }
        candidates
    }

    /// Unconditionally refreshes `last_accessed_ms` on the chunk at `pos` if currently loaded.
    pub fn touch_chunk(&self, pos: ChunkPos) {
        if let Some(chunk_lock) = self.chunks.get(&pos).map(|entry| Arc::clone(entry.value())) {
            chunk_lock.read().touch_now();
        }
    }

    /// Unloads the chunk at `pos`, saving it to Anvil storage first if dirty (unless the world
    /// is read-only or has no Anvil storage).
    /// Returns `Ok(true)` if the chunk was loaded and removed, or `Ok(false)` if not loaded
    /// or dirtied concurrently while saving.
    pub fn unload_chunk(&self, pos: ChunkPos) -> Result<bool, AnvilError> {
        self.unload_chunk_if_idle(pos, u64::MAX, true)
    }

    /// Atomically unloads the chunk at `pos` if and only if its `last_accessed_ms <= max_last_accessed_ms`
    /// and it can be unloaded safely without losing in-memory edits.
    ///
    /// - On writable Anvil-backed worlds, dirty chunks are saved to disk before removal.
    /// - On read-only or storage-less worlds, dirty chunks are preserved (`Ok(false)`) unless
    ///   `allow_discard_dirty` is `true`.
    /// - Re-verifies both `!dirty` and `last_accessed_ms <= max_last_accessed_ms` atomically
    ///   inside `DashMap::remove_if` to eliminate TOCTOU races with concurrent readers/writers.
    pub fn unload_chunk_if_idle(
        &self,
        pos: ChunkPos,
        max_last_accessed_ms: u64,
        allow_discard_dirty: bool,
    ) -> Result<bool, AnvilError> {
        let _load_guard = self.load_lock(pos).lock();
        let Some(chunk_lock) = self.chunks.get(&pos).map(|entry| Arc::clone(entry.value())) else {
            return Ok(false);
        };
        {
            let mut chunk = chunk_lock.write();
            if chunk.last_accessed_ms() > max_last_accessed_ms {
                return Ok(false);
            }
            if chunk.dirty {
                if self.is_read_only() || self.storage.is_none() {
                    if !allow_discard_dirty {
                        return Ok(false);
                    }
                    chunk.dirty = false;
                } else if let Some(storage) = &self.storage {
                    storage.save_chunk(&chunk)?;
                    chunk.dirty = false;
                }
            }
        }
        let removed = self
            .chunks
            .remove_if(&pos, |_, existing| {
                if !Arc::ptr_eq(existing, &chunk_lock) {
                    return false;
                }
                let mut guard = existing.write();
                if guard.dirty || guard.last_accessed_ms() > max_last_accessed_ms {
                    return false;
                }
                guard.unloaded = true;
                true
            })
            .is_some();
        if removed {
            self.known_empty_chunks.remove(&pos);
        }
        Ok(removed)
    }

    /// Persists all dirty loaded chunks to Anvil storage, returning the count of saved chunks.
    ///
    /// Snapshots chunk handles before performing disk I/O (never holding `DashMap` shard guards
    /// across disk writes) and continues saving remaining healthy chunks if one chunk fails,
    /// returning the first error encountered at the end.
    ///
    /// Returns `Ok(0)` immediately if this world is read-only (`is_read_only() == true`).
    pub fn save_all_dirty(&self) -> Result<usize, AnvilError> {
        if self.is_read_only() {
            return Ok(0);
        }
        let Some(storage) = &self.storage else {
            return Ok(0);
        };
        let snapshot: Vec<Arc<RwLock<Chunk>>> = self
            .chunks
            .iter()
            .map(|entry| Arc::clone(entry.value()))
            .collect();
        let mut saved = 0usize;
        let mut first_err: Option<AnvilError> = None;
        for chunk_lock in snapshot {
            let mut chunk = chunk_lock.write();
            if chunk.dirty {
                match storage.save_chunk(&chunk) {
                    Ok(()) => {
                        chunk.dirty = false;
                        saved += 1;
                    }
                    Err(err) => {
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                    }
                }
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(saved)
    }

    /// Visits every non-air block across all currently loaded chunks, dropping chunk and map
    /// locks before invoking `visitor` so callbacks may safely call [`Self::set_block`] or
    /// [`Self::get_block`] without deadlocking.
    pub fn visit_non_air_blocks<F>(&self, mut visitor: F)
    where
        F: FnMut(BlockPos, BlockState),
    {
        let chunks: Vec<(ChunkPos, Arc<RwLock<Chunk>>)> = self
            .chunks
            .iter()
            .map(|entry| (*entry.key(), Arc::clone(entry.value())))
            .collect();

        let mut batch: Vec<(BlockPos, BlockState)> = Vec::new();
        for (cpos, chunk_lock) in chunks {
            batch.clear();
            let base_x = cpos.x.wrapping_mul(16);
            let base_z = cpos.z.wrapping_mul(16);
            {
                let chunk = chunk_lock.read();
                for (sy, maybe_sec) in chunk.sections.iter().enumerate() {
                    let Some(sec) = maybe_sec else {
                        continue;
                    };
                    if sec.is_empty() {
                        continue;
                    }
                    let base_y = (sy * 16) as i32;
                    for (idx, &raw) in sec.blocks.iter().enumerate() {
                        let state = BlockState(raw);
                        if state.is_air() {
                            continue;
                        }
                        let lx = (idx & 0x0F) as i32;
                        let lz = ((idx >> 4) & 0x0F) as i32;
                        let ly = ((idx >> 8) & 0x0F) as i32;
                        batch.push((
                            BlockPos::new(base_x.wrapping_add(lx), base_y + ly, base_z.wrapping_add(lz)),
                            state,
                        ));
                    }
                }
            }
            for &(pos, state) in &batch {
                visitor(pos, state);
            }
        }
    }

    /// Recomputes skylight and block light for every currently loaded non-empty chunk and marks
    /// modified chunks dirty.
    pub fn recalculate_all_lighting(&self) {
        let snapshot: Vec<Arc<RwLock<Chunk>>> = self
            .chunks
            .iter()
            .map(|entry| Arc::clone(entry.value()))
            .collect();
        for chunk_lock in snapshot {
            let mut chunk = chunk_lock.write();
            if chunk.sections.iter().any(Option::is_some) {
                chunk.recalculate_skylight();
                chunk.dirty = true;
            }
        }
    }

    /// Sets every column's biome ID across all currently loaded chunks and marks them dirty.
    pub fn fill_biome(&self, biome_id: u8) {
        let snapshot: Vec<Arc<RwLock<Chunk>>> = self
            .chunks
            .iter()
            .map(|entry| Arc::clone(entry.value()))
            .collect();
        for chunk_lock in snapshot {
            let mut chunk = chunk_lock.write();
            chunk.biomes.fill(biome_id);
            chunk.dirty = true;
            chunk.bump_revision();
        }
    }

    /// Advances `world_age` by 1 tick and `time_of_day` by 1 tick (wrapping at `24000`).
    ///
    /// Negative `time_of_day` values represent Minecraft's frozen daylight cycle and are preserved
    /// unchanged.
    pub fn tick_time(&self) {
        self.world_age.fetch_add(1, Ordering::Relaxed);
        let _ = self
            .time_of_day
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |prev| {
                if prev < 0 {
                    None
                } else {
                    Some((prev.rem_euclid(24_000) + 1) % 24_000)
                }
            });
    }

    pub fn world_age(&self) -> i64 {
        self.world_age.load(Ordering::Relaxed)
    }

    pub fn time_of_day(&self) -> i64 {
        self.time_of_day.load(Ordering::Relaxed)
    }

    pub fn set_time_of_day(&self, time: i64) {
        self.time_of_day.store(time, Ordering::Relaxed);
    }

    pub fn loaded_chunk_count(&self) -> usize {
        self.chunks.len()
    }

    pub fn spawn_location(&self) -> Location {
        *self.spawn_position.read()
    }

    pub fn set_spawn_location(&self, loc: Location) {
        *self.spawn_position.write() = loc;
    }

    pub fn level_type(&self) -> &'static str {
        self.generator.level_type()
    }

    pub fn difficulty(&self) -> Difficulty {
        Difficulty::from_u8(self.difficulty.load(Ordering::Relaxed)).unwrap_or(Difficulty::Normal)
    }

    pub fn set_difficulty(&self, difficulty: Difficulty) {
        self.difficulty.store(difficulty.as_u8(), Ordering::Relaxed);
    }

    pub fn dimension(&self) -> Dimension {
        Dimension::from_i8(self.dimension.load(Ordering::Relaxed)).unwrap_or(Dimension::Overworld)
    }
}
