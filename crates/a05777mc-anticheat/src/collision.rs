//! Zero-heap-allocation, protocol-aware (`47..=779+`) 3D multi-box block collision & occlusion engine.
//!
//! Provides exact vanilla Minecraft 1.8.9–26.4.1+ per-block collision AABBs, a stack-cached
//! [`LocalWorldCache`] honoring the single-`sample_box` movement invariant, vanilla axis-sweep
//! offset resolution, surface physics helpers, and 3D multi-box DDA ray occlusion checks.

use crate::aabb::{dda_segment_clear, Aabb};
use crate::blocks::{is_stairs, BlockLookup};
use a05777mc_types::{BlockPos, BlockState, Direction};
use a05777mc_world::block;

/// Maximum number of collision AABBs stored on the stack in a [`BoxList`].
pub const MAX_COLLISION_BOXES: usize = 96;

/// Maximum number of cached [`BlockState`] cells stored on the stack in a [`LocalWorldCache`] (`6 * 6 * 6`).
pub const LOCAL_WORLD_CACHE_CAP: usize = 216;

/// Maximum number of cached [`BlockState`] cells stored on the stack in a [`RaycastWorldCache`]
/// (`1536` cells = 3 KB on stack; covers `12 × 8 × 12 = 1152` attack/bed raycast spans plus `±1`
/// neighbor borders in a single [`BlockLookup::sample_box`] call).
pub const RAYCAST_WORLD_CACHE_CAP: usize = 1536;

/// Side length of the stack-allocated per-chunk loaded grid inside [`FixedWorldCache`] (`4 × 4`
/// chunk columns = up to 49–64 blocks per horizontal axis with exact per-chunk loaded tracking).
const CHUNK_LOADED_GRID: usize = 4;

/// Maximum coordinate magnitude accepted by spatial queries (Minecraft world border guard).
const MAX_WORLD_COORD: f64 = 30_000_000.0;

/// Maximum integer block coordinate magnitude accepted by [`FixedWorldCache::sample_bounds`]
/// (Minecraft world border plus neighbor-padding slack).
const MAX_WORLD_BLOCK_COORD: i64 = 30_000_016;

/// Zero-valued sentinel [`Aabb`] used to initialize fixed stack arrays.
const ZERO_AABB: Aabb = Aabb::new(0.0, 0.0, 0.0, 0.0, 0.0, 0.0);

/// Stack-allocated fixed-capacity list of collision [`Aabb`]s.
///
/// Never allocates on the heap and never panics on overflow (pushes past
/// [`MAX_COLLISION_BOXES`] are silently ignored).
#[derive(Clone, Debug)]
pub struct BoxList {
    boxes: [Aabb; MAX_COLLISION_BOXES],
    len: usize,
}

impl Default for BoxList {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl BoxList {
    /// Creates an empty [`BoxList`].
    #[inline]
    pub const fn new() -> Self {
        Self {
            boxes: [ZERO_AABB; MAX_COLLISION_BOXES],
            len: 0,
        }
    }

    /// Appends `aabb` to the list if capacity remains; ignores cleanly when full.
    #[inline]
    pub fn push(&mut self, aabb: Aabb) {
        if self.len < MAX_COLLISION_BOXES {
            self.boxes[self.len] = aabb;
            self.len += 1;
        }
    }

    /// Returns the populated collision boxes as a slice.
    #[inline]
    pub fn as_slice(&self) -> &[Aabb] {
        &self.boxes[..self.len]
    }

    /// Returns `true` if the list contains no boxes.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the number of populated boxes.
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Clears all boxes without zeroing backing storage.
    #[inline]
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Returns an iterator over the populated boxes.
    #[inline]
    pub fn iter(&self) -> std::slice::Iter<'_, Aabb> {
        self.as_slice().iter()
    }
}

impl AsRef<[Aabb]> for BoxList {
    #[inline]
    fn as_ref(&self) -> &[Aabb] {
        self.as_slice()
    }
}

/// Computes clamped inclusive bounds `(min_x, min_y, min_z, dx, dy, dz)` fitting within `CAP`.
///
/// Keeps the full exact span `[x0..=x1] × [y0..=y1] × [z0..=z1]` whenever `dx * dy * dz <= CAP`.
/// When the requested volume exceeds `CAP`, finds the largest uniform per-axis cap `limit` such
/// that `min(span_x, limit) * min(span_y, limit) * min(span_z, limit) <= CAP` and centers each
/// clamped axis around its midpoint within `[min..=max]`.
fn clamp_inclusive_bounds<const CAP: usize>(
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
) -> Option<(i32, i32, i32, usize, usize, usize)> {
    if CAP == 0 {
        return None;
    }
    let span_x = usize::try_from(i64::from(x1) - i64::from(x0) + 1).ok()?;
    let span_y = usize::try_from(i64::from(y1) - i64::from(y0) + 1).ok()?;
    let span_z = usize::try_from(i64::from(z1) - i64::from(z0) + 1).ok()?;
    if span_x == 0 || span_y == 0 || span_z == 0 {
        return None;
    }
    if span_x
        .checked_mul(span_y)
        .and_then(|v| v.checked_mul(span_z))
        .is_some_and(|total| total <= CAP)
    {
        return Some((x0, y0, z0, span_x, span_y, span_z));
    }

    let mut lo = 1usize;
    let mut hi = span_x.max(span_y).max(span_z).min(CAP);
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let prod = (span_x.min(mid) as u128)
            .saturating_mul(span_y.min(mid) as u128)
            .saturating_mul(span_z.min(mid) as u128);
        if prod <= CAP as u128 {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }

    let dx = span_x.min(lo);
    let dy = span_y.min(lo);
    let dz = span_z.min(lo);

    let center_axis = |a: i32, b: i32, d: usize, span: usize| -> i32 {
        if d >= span {
            a
        } else {
            let span_i64 = i64::from(b) - i64::from(a) + 1;
            let offset = (span_i64 - d as i64) / 2;
            (i64::from(a) + offset) as i32
        }
    };

    Some((
        center_axis(x0, x1, dx, span_x),
        center_axis(y0, y1, dy, span_y),
        center_axis(z0, z1, dz, span_z),
        dx,
        dy,
        dz,
    ))
}

/// Stack-allocated 3D snapshot of up to `CAP` [`BlockState`] cells (`CAP * 2` bytes on stack).
///
/// Populated in a single [`BlockLookup::sample_box`] call with zero fallback `get_block` calls and
/// zero heap allocation, preserving chunk-loaded flags for every chunk column touched by the cache.
#[derive(Clone, Debug)]
pub struct FixedWorldCache<const CAP: usize> {
    blocks: [BlockState; CAP],
    min_x: i32,
    min_y: i32,
    min_z: i32,
    dx: usize,
    dy: usize,
    dz: usize,
    chunk_min_x: i32,
    chunk_min_z: i32,
    chunks_dx: usize,
    chunks_dz: usize,
    chunks_loaded: [[bool; CHUNK_LOADED_GRID]; CHUNK_LOADED_GRID],
    all_loaded: bool,
}

/// Stack-allocated 3D movement snapshot of up to `6 * 6 * 6 = 216` [`BlockState`] cells.
pub type LocalWorldCache = FixedWorldCache<LOCAL_WORLD_CACHE_CAP>;

/// Stack-allocated 3D raycast snapshot of up to `1536` [`BlockState`] cells (3 KB on stack, zero
/// heap allocation), covering `12 × 8 × 12 = 1152` attack/bed raycast spans plus `±1` neighbor
/// borders in a single [`BlockLookup::sample_box`] call.
pub type RaycastWorldCache = FixedWorldCache<RAYCAST_WORLD_CACHE_CAP>;

impl<const CAP: usize> FixedWorldCache<CAP> {
    /// Returns an empty unloaded cache.
    #[inline]
    pub const fn empty() -> Self {
        Self {
            blocks: [BlockState::AIR; CAP],
            min_x: 0,
            min_y: 0,
            min_z: 0,
            dx: 0,
            dy: 0,
            dz: 0,
            chunk_min_x: 0,
            chunk_min_z: 0,
            chunks_dx: 0,
            chunks_dz: 0,
            chunks_loaded: [[false; CHUNK_LOADED_GRID]; CHUNK_LOADED_GRID],
            all_loaded: false,
        }
    }

    /// Populates a cache over `[min_x..min_x+dx) × [min_y..min_y+dy) × [min_z..min_z+dz)` in a
    /// single [`BlockLookup::sample_box`] call. Caller must ensure `dx * dy * dz <= CAP`.
    #[allow(clippy::too_many_arguments)]
    fn populate_from_lookup(
        blocks: &dyn BlockLookup,
        world: &str,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        dx: usize,
        dy: usize,
        dz: usize,
    ) -> Self {
        let mut cache = Self::empty();
        cache.min_x = min_x;
        cache.min_y = min_y;
        cache.min_z = min_z;
        cache.dx = dx;
        cache.dy = dy;
        cache.dz = dz;

        let total = dx * dy * dz;
        blocks.sample_box(
            world,
            min_x,
            min_y,
            min_z,
            dx,
            dy,
            dz,
            &mut cache.blocks[..total],
        );

        let max_x = min_x + (dx as i32) - 1;
        let max_z = min_z + (dz as i32) - 1;
        let min_cx = min_x >> 4;
        let max_cx = max_x >> 4;
        let min_cz = min_z >> 4;
        let max_cz = max_z >> 4;
        cache.chunk_min_x = min_cx;
        cache.chunk_min_z = min_cz;
        cache.chunks_dx = ((max_cx - min_cx) + 1).max(0) as usize;
        cache.chunks_dz = ((max_cz - min_cz) + 1).max(0) as usize;

        let mut all_loaded = true;
        for cx in min_cx..=max_cx {
            let cx_off = (cx - min_cx) as usize;
            for cz in min_cz..=max_cz {
                let cz_off = (cz - min_cz) as usize;
                let loaded =
                    blocks.is_chunk_loaded(world, BlockPos::new(cx << 4, min_y, cz << 4));
                if cx_off < CHUNK_LOADED_GRID && cz_off < CHUNK_LOADED_GRID {
                    cache.chunks_loaded[cx_off][cz_off] = loaded;
                }
                if !loaded {
                    all_loaded = false;
                }
            }
        }
        cache.all_loaded = all_loaded;

        cache
    }

    /// Samples the inclusive integer box `[min_x..=max_x] × [min_y..=max_y] × [min_z..=max_z]` in
    /// a single [`BlockLookup::sample_box`] call.
    ///
    /// Keeps the exact requested span whenever `dx * dy * dz <= CAP`; when the requested volume
    /// exceeds `CAP`, clamps and centers gracefully within `CAP` cells without heap allocation.
    #[allow(clippy::too_many_arguments)]
    pub fn sample_bounds(
        blocks: &dyn BlockLookup,
        world: &str,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        max_x: i32,
        max_y: i32,
        max_z: i32,
    ) -> Self {
        if i64::from(min_x).abs() > MAX_WORLD_BLOCK_COORD
            || i64::from(min_y).abs() > MAX_WORLD_BLOCK_COORD
            || i64::from(min_z).abs() > MAX_WORLD_BLOCK_COORD
            || i64::from(max_x).abs() > MAX_WORLD_BLOCK_COORD
            || i64::from(max_y).abs() > MAX_WORLD_BLOCK_COORD
            || i64::from(max_z).abs() > MAX_WORLD_BLOCK_COORD
        {
            return Self::empty();
        }

        let x0 = min_x.min(max_x);
        let x1 = min_x.max(max_x);
        let y0 = min_y.min(max_y);
        let y1 = min_y.max(max_y);
        let z0 = min_z.min(max_z);
        let z1 = min_z.max(max_z);

        let Some((bx, by, bz, dx, dy, dz)) = clamp_inclusive_bounds::<CAP>(x0, y0, z0, x1, y1, z1)
        else {
            return Self::empty();
        };

        Self::populate_from_lookup(blocks, world, bx, by, bz, dx, dy, dz)
    }

    /// Samples the world around `query_aabb` in a single [`BlockLookup::sample_box`] call.
    ///
    /// Expands `query_aabb` by `1.0` block horizontally and `[min_y - 1.5 .. max_y + 1.0]`
    /// vertically so 1.5-tall fences/walls below `y - 1` and fence/wall/pane/chest/door neighbors
    /// are available in L1 stack memory without any fallback `get_block` calls.
    ///
    /// Falls back gracefully to tighter bounds (clamped to `<= CAP` cells) if `query_aabb` is large.
    pub fn sample(blocks: &dyn BlockLookup, world: &str, query_aabb: Aabb) -> Self {
        if CAP == 0
            || !query_aabb.min_x.is_finite()
            || !query_aabb.min_y.is_finite()
            || !query_aabb.min_z.is_finite()
            || !query_aabb.max_x.is_finite()
            || !query_aabb.max_y.is_finite()
            || !query_aabb.max_z.is_finite()
            || query_aabb.min_x.abs() > MAX_WORLD_COORD
            || query_aabb.min_y.abs() > MAX_WORLD_COORD
            || query_aabb.min_z.abs() > MAX_WORLD_COORD
            || query_aabb.max_x.abs() > MAX_WORLD_COORD
            || query_aabb.max_y.abs() > MAX_WORLD_COORD
            || query_aabb.max_z.abs() > MAX_WORLD_COORD
        {
            return Self::empty();
        }

        let q_min_x = query_aabb.min_x.min(query_aabb.max_x);
        let q_max_x = query_aabb.min_x.max(query_aabb.max_x);
        let q_min_y = query_aabb.min_y.min(query_aabb.max_y);
        let q_max_y = query_aabb.min_y.max(query_aabb.max_y);
        let q_min_z = query_aabb.min_z.min(query_aabb.max_z);
        let q_max_z = query_aabb.min_z.max(query_aabb.max_z);

        let try_bounds = |x0: f64,
                          x1: f64,
                          y0: f64,
                          y1: f64,
                          z0: f64,
                          z1: f64|
         -> Option<(i32, i32, i32, usize, usize, usize)> {
            let min_x = x0.floor() as i32;
            let max_x = x1.floor() as i32;
            let min_y = y0.floor() as i32;
            let max_y = y1.floor() as i32;
            let min_z = z0.floor() as i32;
            let max_z = z1.floor() as i32;
            let dx = usize::try_from(max_x.checked_sub(min_x)?.checked_add(1)?).ok()?;
            let dy = usize::try_from(max_y.checked_sub(min_y)?.checked_add(1)?).ok()?;
            let dz = usize::try_from(max_z.checked_sub(min_z)?.checked_add(1)?).ok()?;
            if dx > 0
                && dy > 0
                && dz > 0
                && dx.checked_mul(dy)?.checked_mul(dz)? <= CAP
            {
                Some((min_x, min_y, min_z, dx, dy, dz))
            } else {
                None
            }
        };

        let Some((min_x, min_y, min_z, dx, dy, dz)) = try_bounds(
            q_min_x - 1.0,
            q_max_x + 1.0,
            q_min_y - 1.5,
            q_max_y + 1.0,
            q_min_z - 1.0,
            q_max_z + 1.0,
        )
        .or_else(|| {
            try_bounds(
                q_min_x,
                q_max_x,
                q_min_y - 1.5,
                q_max_y,
                q_min_z,
                q_max_z,
            )
        })
        .or_else(|| {
            clamp_inclusive_bounds::<CAP>(
                q_min_x.floor() as i32,
                (q_min_y - 1.5).floor() as i32,
                q_min_z.floor() as i32,
                q_max_x.floor() as i32,
                q_max_y.floor() as i32,
                q_max_z.floor() as i32,
            )
        }) else {
            return Self::empty();
        };

        Self::populate_from_lookup(blocks, world, min_x, min_y, min_z, dx, dy, dz)
    }

    /// O(1) stack-memory block lookup with zero locks and zero heap allocations.
    ///
    /// Returns `None` if `pos` lies outside the cached volume.
    #[inline]
    pub fn get(&self, pos: BlockPos) -> Option<BlockState> {
        if self.dx == 0 || self.dy == 0 || self.dz == 0 {
            return None;
        }
        let ix = i64::from(pos.x) - i64::from(self.min_x);
        let iy = i64::from(pos.y) - i64::from(self.min_y);
        let iz = i64::from(pos.z) - i64::from(self.min_z);
        if ix >= 0
            && iy >= 0
            && iz >= 0
            && (ix as usize) < self.dx
            && (iy as usize) < self.dy
            && (iz as usize) < self.dz
        {
            let idx = ((iy as usize) * self.dz + (iz as usize)) * self.dx + (ix as usize);
            Some(self.blocks[idx])
        } else {
            None
        }
    }

    /// Returns the cached [`BlockState`] at `pos`, or [`BlockState::AIR`] if outside the cache.
    #[inline]
    pub fn get_or_air(&self, pos: BlockPos) -> BlockState {
        self.get(pos).unwrap_or(BlockState::AIR)
    }

    /// Overwrites the cached [`BlockState`] at `pos` if `pos` lies inside the cached volume.
    ///
    /// Used for zero-allocation stack overlays (e.g. 1-RTT recent block breaks or cancelled ghost
    /// placements) without modifying the underlying world.
    #[inline]
    pub fn set_if_in_bounds(&mut self, pos: BlockPos, state: BlockState) -> bool {
        if self.dx == 0 || self.dy == 0 || self.dz == 0 {
            return false;
        }
        let ix = i64::from(pos.x) - i64::from(self.min_x);
        let iy = i64::from(pos.y) - i64::from(self.min_y);
        let iz = i64::from(pos.z) - i64::from(self.min_z);
        if ix >= 0
            && iy >= 0
            && iz >= 0
            && (ix as usize) < self.dx
            && (iy as usize) < self.dy
            && (iz as usize) < self.dz
        {
            let idx = ((iy as usize) * self.dz + (iz as usize)) * self.dx + (ix as usize);
            self.blocks[idx] = state;
            true
        } else {
            false
        }
    }

    /// Returns `true` if `pos` is covered by the cached volume.
    #[inline]
    pub const fn contains(&self, pos: BlockPos) -> bool {
        if self.dx == 0 || self.dy == 0 || self.dz == 0 {
            return false;
        }
        let ix = (pos.x as i64) - (self.min_x as i64);
        let iy = (pos.y as i64) - (self.min_y as i64);
        let iz = (pos.z as i64) - (self.min_z as i64);
        ix >= 0
            && iy >= 0
            && iz >= 0
            && (ix as usize) < self.dx
            && (iy as usize) < self.dy
            && (iz as usize) < self.dz
    }

    /// Returns `true` if the cache holds no blocks.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.dx == 0 || self.dy == 0 || self.dz == 0
    }

    /// Returns `true` if every chunk column overlapped by this cache is loaded.
    #[inline]
    pub const fn is_all_loaded(&self) -> bool {
        self.all_loaded
    }

    /// Returns `true` if the chunk containing `pos` was recorded as loaded when this cache was sampled.
    #[inline]
    pub const fn is_pos_loaded(&self, pos: BlockPos) -> bool {
        if self.is_empty() {
            return false;
        }
        let cx = pos.x >> 4;
        let cz = pos.z >> 4;
        let cx_off = (cx as i64) - (self.chunk_min_x as i64);
        let cz_off = (cz as i64) - (self.chunk_min_z as i64);
        if cx_off >= 0
            && cz_off >= 0
            && (cx_off as usize) < self.chunks_dx
            && (cz_off as usize) < self.chunks_dz
        {
            if self.all_loaded {
                true
            } else if (cx_off as usize) < CHUNK_LOADED_GRID
                && (cz_off as usize) < CHUNK_LOADED_GRID
            {
                self.chunks_loaded[cx_off as usize][cz_off as usize]
            } else {
                false
            }
        } else {
            false
        }
    }

    /// Returns the minimum integer [`BlockPos`] stored in this cache.
    #[inline]
    pub const fn min_pos(&self) -> BlockPos {
        BlockPos::new(self.min_x, self.min_y, self.min_z)
    }

    /// Returns the `(dx, dy, dz)` dimensions of this cache.
    #[inline]
    pub const fn dims(&self) -> (usize, usize, usize) {
        (self.dx, self.dy, self.dz)
    }
}

impl<const CAP: usize> BlockLookup for FixedWorldCache<CAP> {
    #[inline]
    fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
        self.get_or_air(pos)
    }

    #[inline]
    fn is_chunk_loaded(&self, _world: &str, pos: BlockPos) -> bool {
        self.is_pos_loaded(pos)
    }
}

/// Zero-allocation [`BlockLookup`] backed by a stack [`FixedWorldCache`], falling back to
/// `fallback` only for coordinates outside the cached volume.
#[derive(Copy, Clone)]
pub struct OverlayCacheLookup<'a, const CAP: usize> {
    pub cache: &'a FixedWorldCache<CAP>,
    pub fallback: &'a dyn BlockLookup,
}

impl<const CAP: usize> BlockLookup for OverlayCacheLookup<'_, CAP> {
    #[inline]
    fn get_block(&self, world: &str, pos: BlockPos) -> BlockState {
        if let Some(state) = self.cache.get(pos) {
            state
        } else {
            self.fallback.get_block(world, pos)
        }
    }

    #[inline]
    fn is_chunk_loaded(&self, world: &str, pos: BlockPos) -> bool {
        if self.cache.contains(pos) {
            self.cache.is_pos_loaded(pos)
        } else {
            self.fallback.is_chunk_loaded(world, pos)
        }
    }

    #[inline]
    fn is_chunk_server_loaded(&self, world: &str, pos: BlockPos) -> bool {
        self.fallback.is_chunk_server_loaded(world, pos)
    }

    #[inline]
    fn is_solid(&self, state: BlockState) -> bool {
        self.fallback.is_solid(state)
    }
}

/// Zero-allocation [`BlockLookup`] adapter that treats any [`BlockPos`] in `exempt` as
/// [`BlockState::AIR`] while delegating all other queries to `inner`.
///
/// Generic over `L: BlockLookup + ?Sized` so callers can layer recent-place/break exemptions over
/// a stack [`RaycastWorldCache`] or [`OverlayCacheLookup`] with zero extra chunk locks, or over
/// `&dyn BlockLookup`.
pub struct ExemptBlockOverlayLookup<'a, L: BlockLookup + ?Sized> {
    pub inner: &'a L,
    pub exempt: &'a [BlockPos],
}

impl<L: BlockLookup + ?Sized> Copy for ExemptBlockOverlayLookup<'_, L> {}

impl<L: BlockLookup + ?Sized> Clone for ExemptBlockOverlayLookup<'_, L> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<L: BlockLookup + ?Sized> BlockLookup for ExemptBlockOverlayLookup<'_, L> {
    #[inline]
    fn get_block(&self, world: &str, pos: BlockPos) -> BlockState {
        if self.exempt.contains(&pos) {
            BlockState::AIR
        } else {
            self.inner.get_block(world, pos)
        }
    }

    #[inline]
    fn is_chunk_loaded(&self, world: &str, pos: BlockPos) -> bool {
        self.inner.is_chunk_loaded(world, pos)
    }

    #[inline]
    fn is_chunk_server_loaded(&self, world: &str, pos: BlockPos) -> bool {
        self.inner.is_chunk_server_loaded(world, pos)
    }

    #[inline]
    fn is_solid(&self, state: BlockState) -> bool {
        self.inner.is_solid(state)
    }
}

/// Returns `true` if `block_id` is a wooden fence (`85` or `188..=192`).
#[inline]
const fn is_wooden_fence(block_id: u16) -> bool {
    matches!(
        block_id,
        block::FENCE
            | block::SPRUCE_FENCE
            | block::BIRCH_FENCE
            | block::JUNGLE_FENCE
            | block::DARK_OAK_FENCE
            | block::ACACIA_FENCE
    )
}

/// Returns `true` if `block_id` is any fence gate (`107` or `183..=187`).
#[inline]
const fn is_fence_gate(block_id: u16) -> bool {
    matches!(
        block_id,
        block::FENCE_GATE
            | block::SPRUCE_FENCE_GATE
            | block::BIRCH_FENCE_GATE
            | block::JUNGLE_FENCE_GATE
            | block::DARK_OAK_FENCE_GATE
            | block::ACACIA_FENCE_GATE
    )
}

/// Returns `true` if a fence gate with legacy metadata `gate_meta` aligns with a connection
/// along `axis_ns` (`true` = North/South, `false` = East/West) under vanilla `1.13+` rules.
///
/// Legacy fence gate facing (`meta & 0x03`):
/// - `0` (South) / `2` (North): gate bar spans East–West -> connects along East/West (`axis_ns == false`).
/// - `1` (West)  / `3` (East):  gate bar spans North–South -> connects along North/South (`axis_ns == true`).
///
/// Vanilla connects fences and walls to both closed (`meta & 0x04 == 0`) and open (`meta & 0x04 != 0`) gates.
#[inline]
const fn fence_gate_connects_along_axis(gate_meta: u8, axis_ns: bool) -> bool {
    ((gate_meta & 0x01) != 0) == axis_ns
}

/// Returns `true` if a fence or cobblestone wall connects to a fence gate `neighbor` along
/// `axis_ns` under `protocol`.
///
/// - `1.8.9–1.12.2` (`protocol < 393`): vanilla connects to any adjacent fence gate (open or closed).
/// - `1.13+` (`protocol >= 393`): vanilla connects to open or closed gates oriented sideways to the
///   connection direction (`fence_gate_connects_along_axis`).
#[inline]
const fn can_connect_to_fence_gate(neighbor: BlockState, axis_ns: bool, protocol: i32) -> bool {
    is_fence_gate(neighbor.block_id())
        && (protocol < 393 || fence_gate_connects_along_axis(neighbor.metadata(), axis_ns))
}

/// Resolved vanilla stair corner shape (`straight`, `outer_left`, `outer_right`, `inner_left`,
/// `inner_right`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum StairShape {
    Straight,
    OuterLeft,
    OuterRight,
    InnerLeft,
    InnerRight,
}

/// Decodes legacy 1.8.9 stair facing (`meta & 0x03`):
/// `0 = East (+X)`, `1 = West (-X)`, `2 = South (+Z)`, `3 = North (-Z)`.
#[inline]
const fn stair_facing(meta: u8) -> Direction {
    match meta & 0x03 {
        0 => Direction::East,
        1 => Direction::West,
        2 => Direction::South,
        _ => Direction::North,
    }
}

/// Returns `true` if a stair block is upside-down / top-half (`meta & 0x04 != 0`).
#[inline]
const fn stair_upside_down(meta: u8) -> bool {
    (meta & 0x04) != 0
}

/// Decodes legacy 1.8.9 chest facing (`2 = North, 3 = South, 4 = West, 5 = East`; defaults to North).
#[inline]
const fn chest_facing(meta: u8) -> Direction {
    match meta {
        3 => Direction::South,
        4 => Direction::West,
        5 => Direction::East,
        _ => Direction::North,
    }
}

/// Rotates a horizontal [`Direction`] 90° clockwise when viewed from above (`+Y`).
#[inline]
const fn rotate_cw(dir: Direction) -> Direction {
    match dir {
        Direction::North => Direction::East,
        Direction::East => Direction::South,
        Direction::South => Direction::West,
        Direction::West => Direction::North,
        _ => dir,
    }
}

/// Rotates a horizontal [`Direction`] 90° counter-clockwise when viewed from above (`+Y`).
#[inline]
const fn rotate_ccw(dir: Direction) -> Direction {
    match dir {
        Direction::North => Direction::West,
        Direction::West => Direction::South,
        Direction::South => Direction::East,
        Direction::East => Direction::North,
        _ => dir,
    }
}

/// Returns `true` if two horizontal [`Direction`]s lie on the same axis (both N/S or both E/W).
#[inline]
const fn same_horizontal_axis(a: Direction, b: Direction) -> bool {
    matches!(
        (a, b),
        (
            Direction::North | Direction::South,
            Direction::North | Direction::South
        ) | (
            Direction::East | Direction::West,
            Direction::East | Direction::West
        )
    )
}

/// Resolves the exact vanilla (`1.8.9–1.21.x`) stair shape from adjacent same-half stair blocks.
#[inline]
fn resolve_stair_shape(
    pos: BlockPos,
    facing: Direction,
    upside_down: bool,
    get_neighbor: &impl Fn(BlockPos) -> BlockState,
) -> StairShape {
    let is_different_stair = |check_dir: Direction| -> bool {
        let nb = get_neighbor(pos.offset(check_dir));
        if !is_stairs(nb) {
            return true;
        }
        let nb_meta = nb.metadata();
        stair_facing(nb_meta) != facing || stair_upside_down(nb_meta) != upside_down
    };

    // Front neighbor (in the stair's facing direction): outer corner candidate.
    let front = get_neighbor(pos.offset(facing));
    if is_stairs(front) {
        let fmeta = front.metadata();
        let nf = stair_facing(fmeta);
        if stair_upside_down(fmeta) == upside_down
            && !same_horizontal_axis(nf, facing)
            && is_different_stair(nf.opposite())
        {
            return if nf == rotate_ccw(facing) {
                StairShape::OuterLeft
            } else {
                StairShape::OuterRight
            };
        }
    }

    // Back neighbor (opposite the stair's facing direction): inner corner candidate.
    let back = get_neighbor(pos.offset(facing.opposite()));
    if is_stairs(back) {
        let bmeta = back.metadata();
        let nf = stair_facing(bmeta);
        if stair_upside_down(bmeta) == upside_down
            && !same_horizontal_axis(nf, facing)
            && is_different_stair(nf)
        {
            return if nf == rotate_ccw(facing) {
                StairShape::InnerLeft
            } else {
                StairShape::InnerRight
            };
        }
    }

    StairShape::Straight
}

/// Returns the `1.0 × 0.5 × 0.5` horizontal half-block step box occupying the `dir` side.
#[inline]
const fn stair_half_box(x0: f64, y0: f64, y1: f64, z0: f64, dir: Direction) -> Aabb {
    match dir {
        Direction::East => Aabb::new(x0 + 0.5, y0, z0, x0 + 1.0, y1, z0 + 1.0),
        Direction::West => Aabb::new(x0, y0, z0, x0 + 0.5, y1, z0 + 1.0),
        Direction::South => Aabb::new(x0, y0, z0 + 0.5, x0 + 1.0, y1, z0 + 1.0),
        _ => Aabb::new(x0, y0, z0, x0 + 1.0, y1, z0 + 0.5),
    }
}

/// Returns the `0.5 × 0.5 × 0.5` quarter-block step box at the intersection of two perpendicular
/// horizontal directions `dir_a` and `dir_b`.
#[inline]
const fn stair_quadrant_box(
    x0: f64,
    y0: f64,
    y1: f64,
    z0: f64,
    dir_a: Direction,
    dir_b: Direction,
) -> Aabb {
    let (min_x, max_x) = match (dir_a, dir_b) {
        (Direction::East, _) | (_, Direction::East) => (x0 + 0.5, x0 + 1.0),
        _ => (x0, x0 + 0.5),
    };
    let (min_z, max_z) = match (dir_a, dir_b) {
        (Direction::South, _) | (_, Direction::South) => (z0 + 0.5, z0 + 1.0),
        _ => (z0, z0 + 0.5),
    };
    Aabb::new(min_x, y0, min_z, max_x, y1, max_z)
}

/// Returns `true` if `block_id` is any door (`64`, `71`, or `193..=197`).
#[inline]
const fn is_door(block_id: u16) -> bool {
    matches!(
        block_id,
        block::WOODEN_DOOR
            | block::IRON_DOOR
            | block::SPRUCE_DOOR
            | block::BIRCH_DOOR
            | block::JUNGLE_DOOR
            | block::ACACIA_DOOR
            | block::DARK_OAK_DOOR
    )
}

/// Returns `true` if `block_id` is iron bars or a glass pane (`101`, `102`, `160`).
#[inline]
const fn is_pane_or_bars(block_id: u16) -> bool {
    matches!(
        block_id,
        block::IRON_BARS | block::GLASS_PANE | block::STAINED_GLASS_PANE
    )
}

/// Returns `true` if `state` is a full `1x1x1` solid cube (excluding all partial blocks).
#[inline]
const fn is_static_full_cube(state: BlockState) -> bool {
    let id = state.block_id();
    if !block::is_solid(id) {
        return false;
    }
    if matches!(id, block::PISTON | block::STICKY_PISTON) && (state.metadata() & 0x08) != 0 {
        return false;
    }
    if is_stairs(state) || is_wooden_fence(id) || is_fence_gate(id) || is_door(id) || is_pane_or_bars(id) {
        return false;
    }
    !matches!(
        id,
        block::BED
            | block::PISTON_HEAD
            | block::STONE_SLAB
            | block::WOODEN_SLAB
            | block::STONE_SLAB2
            | block::CHEST
            | block::TRAPPED_CHEST
            | block::ENDER_CHEST
            | block::FARMLAND
            | block::LADDER
            | block::SNOW_LAYER
            | block::CACTUS
            | block::SOUL_SAND
            | block::CAKE
            | block::UNPOWERED_REPEATER
            | block::POWERED_REPEATER
            | block::TRAPDOOR
            | block::IRON_TRAPDOOR
            | block::WATERLILY
            | block::NETHER_BRICK_FENCE
            | block::ENCHANTING_TABLE
            | block::BREWING_STAND
            | block::CAULDRON
            | block::END_PORTAL_FRAME
            | block::DRAGON_EGG
            | block::COCOA
            | block::COBBLESTONE_WALL
            | block::FLOWER_POT
            | block::SKULL
            | block::ANVIL
            | block::UNPOWERED_COMPARATOR
            | block::POWERED_COMPARATOR
            | block::DAYLIGHT_DETECTOR
            | block::DAYLIGHT_DETECTOR_INVERTED
            | block::HOPPER
            | block::CARPET
    )
}

/// Returns `true` if a full cube `state` is opaque enough for fences/walls to connect to in vanilla MC.
///
/// Matches vanilla `1.8.9–1.12.2` (`BlockFence.canConnectTo` / `BlockWall.canConnectTo`, which
/// explicitly exclude `Material.gourd` — pumpkins, jack-o-lanterns, melons — as well as translucent
/// materials and barriers) and `1.13+` (`cannotConnect`).
#[inline]
const fn is_opaque_connector_cube(state: BlockState) -> bool {
    if !is_static_full_cube(state) {
        return false;
    }
    !matches!(
        state.block_id(),
        block::BARRIER
            | block::GLASS
            | block::STAINED_GLASS
            | block::ICE
            | block::LEAVES
            | block::LEAVES2
            | block::PUMPKIN
            | block::LIT_PUMPKIN
            | block::MELON_BLOCK
            | block::BEACON
    )
}

/// Returns `true` if a fence of `self_id` connects to `neighbor` along `axis_ns` under `protocol`.
#[inline]
const fn can_fence_connect_to(
    self_id: u16,
    neighbor: BlockState,
    axis_ns: bool,
    protocol: i32,
) -> bool {
    let nid = neighbor.block_id();
    let same_fence = if self_id == block::NETHER_BRICK_FENCE {
        nid == block::NETHER_BRICK_FENCE
    } else {
        is_wooden_fence(nid)
    };
    same_fence
        || can_connect_to_fence_gate(neighbor, axis_ns, protocol)
        || is_opaque_connector_cube(neighbor)
}

/// Returns `true` if a cobblestone wall connects to `neighbor` along `axis_ns` under `protocol`.
#[inline]
const fn can_wall_connect_to(neighbor: BlockState, axis_ns: bool, protocol: i32) -> bool {
    let nid = neighbor.block_id();
    nid == block::COBBLESTONE_WALL
        || (protocol >= 393 && is_pane_or_bars(nid))
        || can_connect_to_fence_gate(neighbor, axis_ns, protocol)
        || is_opaque_connector_cube(neighbor)
}

/// Returns `true` if iron bars or a glass pane connect to `neighbor` under `protocol`.
///
/// - Connects to `COBBLESTONE_WALL` only on `1.9+` (`protocol >= 107`), not on `1.8.9`.
/// - Connects to `PUMPKIN` / `LIT_PUMPKIN` / `MELON_BLOCK` on `1.8.9–1.11.2` (`protocol < 335`,
///   where vanilla `BlockPane` checks `isFullBlock()`/`isFullCube()`), not on `1.12+`.
#[inline]
const fn can_pane_connect_to(neighbor: BlockState, protocol: i32) -> bool {
    let nid = neighbor.block_id();
    is_pane_or_bars(nid)
        || matches!(nid, block::GLASS | block::STAINED_GLASS)
        || (protocol >= 107 && nid == block::COBBLESTONE_WALL)
        || (protocol < 335
            && matches!(
                nid,
                block::PUMPKIN | block::LIT_PUMPKIN | block::MELON_BLOCK
            ))
        || is_opaque_connector_cube(neighbor)
}

/// Emits 1 or 2 merged collision boxes forming a center post (`[min_c..max_c]`) plus N/S/E/W arms
/// up to `top_y` without internal seams.
#[allow(clippy::too_many_arguments)]
#[inline]
fn emit_post_and_arms(
    x0: f64,
    y0: f64,
    z0: f64,
    min_c: f64,
    max_c: f64,
    top_y: f64,
    north: bool,
    south: bool,
    east: bool,
    west: bool,
    emit: &mut impl FnMut(Aabb),
) {
    let z_connected = north || south;
    let x_connected = east || west;

    if !z_connected && !x_connected {
        emit(Aabb::new(
            x0 + min_c,
            y0,
            z0 + min_c,
            x0 + max_c,
            y0 + top_y,
            z0 + max_c,
        ));
        return;
    }

    if z_connected {
        let min_z = if north { 0.0 } else { min_c };
        let max_z = if south { 1.0 } else { max_c };
        emit(Aabb::new(
            x0 + min_c,
            y0,
            z0 + min_z,
            x0 + max_c,
            y0 + top_y,
            z0 + max_z,
        ));
    }

    if x_connected {
        let min_x = if west { 0.0 } else { min_c };
        let max_x = if east { 1.0 } else { max_c };
        emit(Aabb::new(
            x0 + min_x,
            y0,
            z0 + min_c,
            x0 + max_x,
            y0 + top_y,
            z0 + max_c,
        ));
    }
}

/// Core per-block multi-box emitter shared by collision collection and 3D raycast occlusion.
///
/// When `for_occlusion` is `true`:
/// - Fences, cobblestone walls, and closed fence gates use their visual/raycast height (`1.0`)
///   rather than their `1.5` movement-barrier height so players can legitimately look/attack over
///   a 1-block fence.
/// - Ladders emit `0` boxes so melee/bed LOS rays still pass through open ladder voxels.
/// - Zero-thickness 1.8.9 1-layer snow planes are skipped so they do not falsely block rays.
fn emit_block_boxes(
    pos: BlockPos,
    state: BlockState,
    protocol: i32,
    for_occlusion: bool,
    get_neighbor: &impl Fn(BlockPos) -> BlockState,
    emit: &mut impl FnMut(Aabb),
) {
    let id = state.block_id();
    let meta = state.metadata();
    let x0 = pos.x as f64;
    let y0 = pos.y as f64;
    let z0 = pos.z as f64;

    match id {
        // Explicit pass-through non-solids
        block::AIR
        | block::FLOWING_WATER
        | block::WATER
        | block::FLOWING_LAVA
        | block::LAVA
        | block::WEB
        | block::VINE
        | block::SAPLING
        | block::TALLGRASS
        | block::DEADBUSH
        | block::YELLOW_FLOWER
        | block::RED_FLOWER
        | block::BROWN_MUSHROOM
        | block::RED_MUSHROOM
        | block::TORCH
        | block::FIRE
        | block::REDSTONE_WIRE
        | block::WHEAT
        | block::STANDING_SIGN
        | block::WALL_SIGN
        | block::LEVER
        | block::STONE_PRESSURE_PLATE
        | block::WOODEN_PRESSURE_PLATE
        | block::LIGHT_WEIGHTED_PRESSURE_PLATE
        | block::HEAVY_WEIGHTED_PRESSURE_PLATE
        | block::UNLIT_REDSTONE_TORCH
        | block::REDSTONE_TORCH
        | block::STONE_BUTTON
        | block::WOODEN_BUTTON
        | block::RAIL
        | block::GOLDEN_RAIL
        | block::DETECTOR_RAIL
        | block::ACTIVATOR_RAIL
        | block::REEDS
        | block::PORTAL
        | block::END_PORTAL
        | block::PUMPKIN_STEM
        | block::MELON_STEM
        | block::NETHER_WART
        | block::CARROTS
        | block::POTATOES
        | block::TRIPWIRE_HOOK
        | block::TRIPWIRE
        | block::DOUBLE_PLANT
        | block::STANDING_BANNER
        | block::WALL_BANNER
        | block::PISTON_EXTENSION => {}

        // Ladders: thin wall-mounted collision box (`0.125` on 1.8.9, `0.1875` on 1.9+),
        // omitted during LOS/occlusion raycasts so melee/bed rays pass through open ladder voxels.
        block::LADDER => {
            if !for_occlusion {
                emit(ladder_raycast_box(pos, state, protocol));
            }
        }

        // Double slabs & explicit glass full cubes
        block::DOUBLE_STONE_SLAB
        | block::DOUBLE_WOODEN_SLAB
        | block::DOUBLE_STONE_SLAB2
        | block::GLASS
        | block::STAINED_GLASS => {
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0));
        }

        // Single slabs (stone, wood, red sandstone)
        block::STONE_SLAB | block::WOODEN_SLAB | block::STONE_SLAB2 => {
            if (meta & 0x08) != 0 {
                emit(Aabb::new(x0, y0 + 0.5, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0));
            } else {
                emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.5, z0 + 1.0));
            }
        }

        // Stairs: exact vanilla 2-box (straight / outer corner) or 3-box (inner corner) shape
        _ if is_stairs(state) => {
            let upside_down = stair_upside_down(meta);
            let facing = stair_facing(meta);
            let (step_y0, step_y1) = if upside_down {
                emit(Aabb::new(x0, y0 + 0.5, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0));
                (y0, y0 + 0.5)
            } else {
                emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.5, z0 + 1.0));
                (y0 + 0.5, y0 + 1.0)
            };

            match resolve_stair_shape(pos, facing, upside_down, get_neighbor) {
                StairShape::Straight => {
                    emit(stair_half_box(x0, step_y0, step_y1, z0, facing));
                }
                StairShape::OuterLeft => {
                    emit(stair_quadrant_box(
                        x0,
                        step_y0,
                        step_y1,
                        z0,
                        facing,
                        rotate_ccw(facing),
                    ));
                }
                StairShape::OuterRight => {
                    emit(stair_quadrant_box(
                        x0,
                        step_y0,
                        step_y1,
                        z0,
                        facing,
                        rotate_cw(facing),
                    ));
                }
                StairShape::InnerLeft => {
                    emit(stair_half_box(x0, step_y0, step_y1, z0, facing));
                    emit(stair_quadrant_box(
                        x0,
                        step_y0,
                        step_y1,
                        z0,
                        facing.opposite(),
                        rotate_ccw(facing),
                    ));
                }
                StairShape::InnerRight => {
                    emit(stair_half_box(x0, step_y0, step_y1, z0, facing));
                    emit(stair_quadrant_box(
                        x0,
                        step_y0,
                        step_y1,
                        z0,
                        facing.opposite(),
                        rotate_cw(facing),
                    ));
                }
            }
        }

        // Wooden & Nether Brick Fences: center [0.375..0.625] + connected N/S/E/W arms, height 1.5 (1.0 occlusion)
        block::FENCE
        | block::NETHER_BRICK_FENCE
        | block::SPRUCE_FENCE
        | block::BIRCH_FENCE
        | block::JUNGLE_FENCE
        | block::DARK_OAK_FENCE
        | block::ACACIA_FENCE => {
            let top_y = if for_occlusion { 1.0 } else { 1.5 };
            let north = can_fence_connect_to(
                id,
                get_neighbor(pos.offset(Direction::North)),
                true,
                protocol,
            );
            let south = can_fence_connect_to(
                id,
                get_neighbor(pos.offset(Direction::South)),
                true,
                protocol,
            );
            let east = can_fence_connect_to(
                id,
                get_neighbor(pos.offset(Direction::East)),
                false,
                protocol,
            );
            let west = can_fence_connect_to(
                id,
                get_neighbor(pos.offset(Direction::West)),
                false,
                protocol,
            );
            emit_post_and_arms(
                x0, y0, z0, 0.375, 0.625, top_y, north, south, east, west, emit,
            );
        }

        // Cobblestone Walls: center [0.25..0.75] + connected N/S/E/W arms, height 1.5 (1.0 occlusion)
        block::COBBLESTONE_WALL => {
            let top_y = if for_occlusion { 1.0 } else { 1.5 };
            let north = can_wall_connect_to(
                get_neighbor(pos.offset(Direction::North)),
                true,
                protocol,
            );
            let south = can_wall_connect_to(
                get_neighbor(pos.offset(Direction::South)),
                true,
                protocol,
            );
            let east = can_wall_connect_to(
                get_neighbor(pos.offset(Direction::East)),
                false,
                protocol,
            );
            let west = can_wall_connect_to(
                get_neighbor(pos.offset(Direction::West)),
                false,
                protocol,
            );
            emit_post_and_arms(
                x0, y0, z0, 0.25, 0.75, top_y, north, south, east, west, emit,
            );
        }

        // Fence Gates: open -> 0 boxes; closed -> thin 1.5-tall bar (1.0 occlusion)
        block::FENCE_GATE
        | block::SPRUCE_FENCE_GATE
        | block::BIRCH_FENCE_GATE
        | block::JUNGLE_FENCE_GATE
        | block::DARK_OAK_FENCE_GATE
        | block::ACACIA_FENCE_GATE => {
            if (meta & 0x04) == 0 {
                let top_y = if for_occlusion { 1.0 } else { 1.5 };
                if (meta & 0x01) == 0 {
                    // Facing North/South: closed bar spans X
                    emit(Aabb::new(
                        x0,
                        y0,
                        z0 + 0.375,
                        x0 + 1.0,
                        y0 + top_y,
                        z0 + 0.625,
                    ));
                } else {
                    // Facing East/West: closed bar spans Z
                    emit(Aabb::new(
                        x0 + 0.375,
                        y0,
                        z0,
                        x0 + 0.625,
                        y0 + top_y,
                        z0 + 1.0,
                    ));
                }
            }
        }

        // Iron Bars & Glass Panes: center [0.4375..0.5625] + connected arms (full `+` on 1.8.9 when isolated)
        block::IRON_BARS | block::GLASS_PANE | block::STAINED_GLASS_PANE => {
            let north = can_pane_connect_to(get_neighbor(pos.offset(Direction::North)), protocol);
            let south = can_pane_connect_to(get_neighbor(pos.offset(Direction::South)), protocol);
            let east = can_pane_connect_to(get_neighbor(pos.offset(Direction::East)), protocol);
            let west = can_pane_connect_to(get_neighbor(pos.offset(Direction::West)), protocol);

            if !north && !south && !east && !west && protocol < 107 {
                // Vanilla 1.8.9 isolated iron bars / glass panes span a full `+` cross.
                emit(Aabb::new(
                    x0 + 0.4375,
                    y0,
                    z0,
                    x0 + 0.5625,
                    y0 + 1.0,
                    z0 + 1.0,
                ));
                emit(Aabb::new(
                    x0,
                    y0,
                    z0 + 0.4375,
                    x0 + 1.0,
                    y0 + 1.0,
                    z0 + 0.5625,
                ));
            } else {
                emit_post_and_arms(
                    x0, y0, z0, 0.4375, 0.5625, 1.0, north, south, east, west, emit,
                );
            }
        }

        // Doors: combine lower & upper halves to resolve exact 0.1875-thick slab
        block::WOODEN_DOOR
        | block::IRON_DOOR
        | block::SPRUCE_DOOR
        | block::BIRCH_DOOR
        | block::JUNGLE_DOOR
        | block::ACACIA_DOOR
        | block::DARK_OAK_DOOR => {
            let (facing, open, hinge_right) = if (meta & 0x08) != 0 {
                // Upper half stores hinge bit (`meta & 1`); read lower half below for facing & open.
                let below = get_neighbor(pos.offset(Direction::Down));
                let lower_meta = if is_door(below.block_id()) {
                    below.metadata()
                } else {
                    0
                };
                (
                    lower_meta & 0x03,
                    (lower_meta & 0x04) != 0,
                    (meta & 0x01) != 0,
                )
            } else {
                // Lower half stores facing (`meta & 3`) & open (`meta & 4`); read upper half above for hinge.
                let above = get_neighbor(pos.offset(Direction::Up));
                let hinge = is_door(above.block_id()) && (above.metadata() & 0x01) != 0;
                (meta & 0x03, (meta & 0x04) != 0, hinge)
            };

            // Edge indices: 0 = West (-X), 1 = North (-Z), 2 = East (+X), 3 = South (+Z)
            let edge = if !open {
                facing
            } else if !hinge_right {
                (facing + 1) & 0x03
            } else {
                (facing + 3) & 0x03
            };

            let slab = match edge {
                0 => Aabb::new(x0, y0, z0, x0 + 0.1875, y0 + 1.0, z0 + 1.0),
                1 => Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 0.1875),
                2 => Aabb::new(x0 + 0.8125, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                _ => Aabb::new(x0, y0, z0 + 0.8125, x0 + 1.0, y0 + 1.0, z0 + 1.0),
            };
            emit(slab);
        }

        // Trapdoors (wood & iron)
        block::TRAPDOOR | block::IRON_TRAPDOOR => {
            if (meta & 0x04) != 0 {
                let panel = match meta & 0x03 {
                    0 => Aabb::new(x0, y0, z0 + 0.8125, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                    1 => Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 0.1875),
                    2 => Aabb::new(x0 + 0.8125, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                    _ => Aabb::new(x0, y0, z0, x0 + 0.1875, y0 + 1.0, z0 + 1.0),
                };
                emit(panel);
            } else if (meta & 0x08) != 0 {
                emit(Aabb::new(x0, y0 + 0.8125, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0));
            } else {
                emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.1875, z0 + 1.0));
            }
        }

        // Chests & Trapped Chests (expand toward adjacent same-type double chest partner).
        // On 1.13+ (`protocol >= 393`), only merge with an adjacent same-type chest whose facing
        // matches AND is perpendicular to the offset axis (N/S chests connect E/W; E/W chests
        // connect N/S), matching vanilla 1.13+ `ChestBlock`.
        block::CHEST | block::TRAPPED_CHEST => {
            let mut min_x = 0.0625;
            let mut max_x = 0.9375;
            let mut min_z = 0.0625;
            let mut max_z = 0.9375;
            if protocol >= 393 {
                let facing = chest_facing(meta);
                let cw = rotate_cw(facing);
                let ccw = rotate_ccw(facing);
                let matches_partner = |dir: Direction| -> bool {
                    let nb = get_neighbor(pos.offset(dir));
                    nb.block_id() == id && chest_facing(nb.metadata()) == facing
                };
                let expand_dir = if matches_partner(cw) {
                    Some(cw)
                } else if matches_partner(ccw) {
                    Some(ccw)
                } else {
                    None
                };
                if let Some(dir) = expand_dir {
                    match dir {
                        Direction::North => min_z = 0.0,
                        Direction::South => max_z = 1.0,
                        Direction::West => min_x = 0.0,
                        Direction::East => max_x = 1.0,
                        _ => {}
                    }
                }
            } else if get_neighbor(pos.offset(Direction::North)).block_id() == id {
                min_z = 0.0;
            } else if get_neighbor(pos.offset(Direction::South)).block_id() == id {
                max_z = 1.0;
            } else if get_neighbor(pos.offset(Direction::West)).block_id() == id {
                min_x = 0.0;
            } else if get_neighbor(pos.offset(Direction::East)).block_id() == id {
                max_x = 1.0;
            }
            emit(Aabb::new(
                x0 + min_x,
                y0,
                z0 + min_z,
                x0 + max_x,
                y0 + 0.875,
                z0 + max_z,
            ));
        }

        // Ender Chest (never forms double chests)
        block::ENDER_CHEST => {
            emit(Aabb::new(
                x0 + 0.0625,
                y0,
                z0 + 0.0625,
                x0 + 0.9375,
                y0 + 0.875,
                z0 + 0.9375,
            ));
        }

        // Beds
        block::BED => {
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.5625, z0 + 1.0));
        }

        // Carpets
        block::CARPET => {
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.0625, z0 + 1.0));
        }

        // Snow Layer (matches `blocks::block_collision_heights_for_protocol`):
        // - `layers == 0` (1 layer): tangible 0-height floor plane on 1.8.9 (`protocol < 107`), passable on 1.9+
        // - `layers == 7` (8 layers): full `1.0` block on 1.13+ (`protocol >= 393`), `0.875` on 1.8.9–1.12.2
        // - `1 <= layers <= 6`: height `layers * 0.125`
        block::SNOW_LAYER => {
            let layers = meta & 0x07;
            if layers == 0 {
                if protocol < 107 && !for_occlusion {
                    emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0, z0 + 1.0));
                }
            } else {
                let height = if layers == 7 && protocol >= 393 {
                    1.0
                } else {
                    f64::from(layers) * 0.125
                };
                emit(Aabb::new(
                    x0,
                    y0,
                    z0,
                    x0 + 1.0,
                    y0 + height,
                    z0 + 1.0,
                ));
            }
        }

        // Soul Sand
        block::SOUL_SAND => {
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.875, z0 + 1.0));
        }

        // Cactus
        block::CACTUS => {
            emit(Aabb::new(
                x0 + 0.0625,
                y0,
                z0 + 0.0625,
                x0 + 0.9375,
                y0 + 0.9375,
                z0 + 0.9375,
            ));
        }

        // Cauldron: 5 boxes (floor + 4 outer walls of thickness 0.125)
        block::CAULDRON => {
            let floor_y = if protocol >= 393 { 0.25 } else { 0.3125 };
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + floor_y, z0 + 1.0));
            emit(Aabb::new(x0, y0, z0, x0 + 0.125, y0 + 1.0, z0 + 1.0));
            emit(Aabb::new(x0 + 0.875, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0));
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 0.125));
            emit(Aabb::new(x0, y0, z0 + 0.875, x0 + 1.0, y0 + 1.0, z0 + 1.0));
        }

        // Hopper: 5 boxes (bowl base + 4 outer rim walls of thickness 0.125)
        block::HOPPER => {
            let bowl_y = if protocol >= 393 { 0.6875 } else { 0.625 };
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + bowl_y, z0 + 1.0));
            emit(Aabb::new(x0, y0, z0, x0 + 0.125, y0 + 1.0, z0 + 1.0));
            emit(Aabb::new(x0 + 0.875, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0));
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 0.125));
            emit(Aabb::new(x0, y0, z0 + 0.875, x0 + 1.0, y0 + 1.0, z0 + 1.0));
        }

        // Anvil: oriented along Z (`meta & 1 == 0`) or X (`meta & 1 == 1`)
        block::ANVIL => {
            if (meta & 0x01) == 0 {
                emit(Aabb::new(x0 + 0.125, y0, z0, x0 + 0.875, y0 + 1.0, z0 + 1.0));
            } else {
                emit(Aabb::new(x0, y0, z0 + 0.125, x0 + 1.0, y0 + 1.0, z0 + 0.875));
            }
        }

        // Enchanting Table
        block::ENCHANTING_TABLE => {
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.75, z0 + 1.0));
        }

        // End Portal Frame (+ eye box if `meta & 0x04 != 0`)
        block::END_PORTAL_FRAME => {
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.8125, z0 + 1.0));
            if (meta & 0x04) != 0 {
                emit(Aabb::new(
                    x0 + 0.3125,
                    y0 + 0.8125,
                    z0 + 0.3125,
                    x0 + 0.6875,
                    y0 + 1.0,
                    z0 + 0.6875,
                ));
            }
        }

        // Farmland: full cube on < 1.10 (`protocol < 210`), `0.9375` on 1.10+ (`protocol >= 210`)
        block::FARMLAND => {
            let top = if protocol < 210 { 1.0 } else { 0.9375 };
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + top, z0 + 1.0));
        }

        // Daylight Sensors
        block::DAYLIGHT_DETECTOR | block::DAYLIGHT_DETECTOR_INVERTED => {
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.375, z0 + 1.0));
        }

        // Lily Pad: `0.015625` on 1.8.9 (`protocol < 107`), `0.09375` on 1.9+ (`protocol >= 107`)
        block::WATERLILY => {
            let top = if protocol < 107 { 0.015625 } else { 0.09375 };
            emit(Aabb::new(
                x0 + 0.0625,
                y0,
                z0 + 0.0625,
                x0 + 0.9375,
                y0 + top,
                z0 + 0.9375,
            ));
        }

        // Piston Base (retracted: full cube; extended: 0.75 slab along facing `meta & 7`)
        block::PISTON | block::STICKY_PISTON => {
            if (meta & 0x08) != 0 {
                let slab = match meta & 0x07 {
                    0 => Aabb::new(x0, y0 + 0.25, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                    1 => Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.75, z0 + 1.0),
                    2 => Aabb::new(x0, y0, z0 + 0.25, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                    3 => Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 0.75),
                    4 => Aabb::new(x0 + 0.25, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                    _ => Aabb::new(x0, y0, z0, x0 + 0.75, y0 + 1.0, z0 + 1.0),
                };
                emit(slab);
            } else {
                emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0));
            }
        }

        // Piston Head: 0.25 plate + 0.25-wide shaft box along facing `meta & 7`
        block::PISTON_HEAD => match meta & 0x07 {
            // Down (-Y)
            0 => {
                emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.25, z0 + 1.0));
                emit(Aabb::new(
                    x0 + 0.375,
                    y0 + 0.25,
                    z0 + 0.375,
                    x0 + 0.625,
                    y0 + 1.0,
                    z0 + 0.625,
                ));
            }
            // Up (+Y)
            1 => {
                emit(Aabb::new(x0, y0 + 0.75, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0));
                emit(Aabb::new(
                    x0 + 0.375,
                    y0,
                    z0 + 0.375,
                    x0 + 0.625,
                    y0 + 0.75,
                    z0 + 0.625,
                ));
            }
            // North (-Z)
            2 => {
                emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 0.25));
                emit(Aabb::new(
                    x0 + 0.375,
                    y0 + 0.375,
                    z0 + 0.25,
                    x0 + 0.625,
                    y0 + 0.625,
                    z0 + 1.0,
                ));
            }
            // South (+Z)
            3 => {
                emit(Aabb::new(x0, y0, z0 + 0.75, x0 + 1.0, y0 + 1.0, z0 + 1.0));
                emit(Aabb::new(
                    x0 + 0.375,
                    y0 + 0.375,
                    z0,
                    x0 + 0.625,
                    y0 + 0.625,
                    z0 + 0.75,
                ));
            }
            // West (-X)
            4 => {
                emit(Aabb::new(x0, y0, z0, x0 + 0.25, y0 + 1.0, z0 + 1.0));
                emit(Aabb::new(
                    x0 + 0.25,
                    y0 + 0.375,
                    z0 + 0.375,
                    x0 + 1.0,
                    y0 + 0.625,
                    z0 + 0.625,
                ));
            }
            // East (+X)
            _ => {
                emit(Aabb::new(x0 + 0.75, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0));
                emit(Aabb::new(
                    x0,
                    y0 + 0.375,
                    z0 + 0.375,
                    x0 + 0.75,
                    y0 + 0.625,
                    z0 + 0.625,
                ));
            }
        },

        // Brewing Stand: base plate + center rod
        block::BREWING_STAND => {
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.125, z0 + 1.0));
            emit(Aabb::new(
                x0 + 0.4375,
                y0,
                z0 + 0.4375,
                x0 + 0.5625,
                y0 + 0.875,
                z0 + 0.5625,
            ));
        }

        // Skulls: floor (`meta & 7 == 1`) or attached to N/S/W/E walls (`2..=5`)
        block::SKULL => {
            let skull = match meta & 0x07 {
                // Wall facing North (attached to +Z)
                2 => Aabb::new(x0 + 0.25, y0 + 0.25, z0 + 0.5, x0 + 0.75, y0 + 0.75, z0 + 1.0),
                // Wall facing South (attached to -Z)
                3 => Aabb::new(x0 + 0.25, y0 + 0.25, z0, x0 + 0.75, y0 + 0.75, z0 + 0.5),
                // Wall facing West (attached to +X)
                4 => Aabb::new(x0 + 0.5, y0 + 0.25, z0 + 0.25, x0 + 1.0, y0 + 0.75, z0 + 0.75),
                // Wall facing East (attached to -X)
                5 => Aabb::new(x0, y0 + 0.25, z0 + 0.25, x0 + 0.5, y0 + 0.75, z0 + 0.75),
                // Floor
                _ => Aabb::new(x0 + 0.25, y0, z0 + 0.25, x0 + 0.75, y0 + 0.5, z0 + 0.75),
            };
            emit(skull);
        }

        // Flower Pot
        block::FLOWER_POT => {
            emit(Aabb::new(
                x0 + 0.3125,
                y0,
                z0 + 0.3125,
                x0 + 0.6875,
                y0 + 0.375,
                z0 + 0.6875,
            ));
        }

        // Cake (each bite trims 0.125 from -X)
        block::CAKE => {
            let bites = (meta & 0x07).min(6);
            emit(Aabb::new(
                x0 + 0.0625 + f64::from(bites) * 0.125,
                y0,
                z0 + 0.0625,
                x0 + 0.9375,
                y0 + 0.5,
                z0 + 0.9375,
            ));
        }

        // Repeaters & Comparators
        block::UNPOWERED_REPEATER
        | block::POWERED_REPEATER
        | block::UNPOWERED_COMPARATOR
        | block::POWERED_COMPARATOR => {
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.125, z0 + 1.0));
        }

        // Dragon Egg
        block::DRAGON_EGG => {
            emit(Aabb::new(
                x0 + 0.0625,
                y0,
                z0 + 0.0625,
                x0 + 0.9375,
                y0 + 1.0,
                z0 + 0.9375,
            ));
        }

        // Cocoa pod (age 0..=2 in bits 2..=3, facing 0..=3 in bits 0..=1)
        block::COCOA => {
            let age = ((meta & 0x0C) >> 2).min(2);
            let width = f64::from(4 + age * 2) / 16.0;
            let height = f64::from(5 + age * 2) / 16.0;
            let hw = width * 0.5;
            let top = 0.75;
            let bottom = top - height;
            let pod = match meta & 0x03 {
                // 0: South (+Z wall)
                0 => Aabb::new(
                    x0 + 0.5 - hw,
                    y0 + bottom,
                    z0 + 0.9375 - width,
                    x0 + 0.5 + hw,
                    y0 + top,
                    z0 + 0.9375,
                ),
                // 1: West (-X wall)
                1 => Aabb::new(
                    x0 + 0.0625,
                    y0 + bottom,
                    z0 + 0.5 - hw,
                    x0 + 0.0625 + width,
                    y0 + top,
                    z0 + 0.5 + hw,
                ),
                // 2: North (-Z wall)
                2 => Aabb::new(
                    x0 + 0.5 - hw,
                    y0 + bottom,
                    z0 + 0.0625,
                    x0 + 0.5 + hw,
                    y0 + top,
                    z0 + 0.0625 + width,
                ),
                // 3: East (+X wall)
                _ => Aabb::new(
                    x0 + 0.9375 - width,
                    y0 + bottom,
                    z0 + 0.5 - hw,
                    x0 + 0.9375,
                    y0 + top,
                    z0 + 0.5 + hw,
                ),
            };
            emit(pod);
        }

        // All remaining solid blocks: full 1x1x1 unit cube
        _ if block::is_solid(id) => {
            emit(Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0));
        }

        // Any other non-solid block
        _ => {}
    }
}

/// Appends the exact vanilla 3D collision [`Aabb`]s for `state` at `pos` under `protocol` into `out`.
///
/// Uses `get_neighbor` only for neighbor-dependent shapes (stairs, fences, walls, iron bars, glass
/// panes, double chests, and two-block doors). Performs zero heap allocations.
pub fn push_block_collision_boxes(
    pos: BlockPos,
    state: BlockState,
    protocol: i32,
    get_neighbor: impl Fn(BlockPos) -> BlockState,
    out: &mut BoxList,
) {
    emit_block_boxes(pos, state, protocol, false, &get_neighbor, &mut |b| {
        out.push(b);
    });
}

/// Returns the thin selection/raycast [`Aabb`] for a [`block::LADDER`] at `pos` (`0.125` thick on
/// MC 1.8.9, `0.1875` thick on MC 1.9+ / protocol `>= 107`).
#[inline]
pub fn ladder_raycast_box(pos: BlockPos, state: BlockState, protocol: i32) -> Aabb {
    let x0 = pos.x as f64;
    let y0 = pos.y as f64;
    let z0 = pos.z as f64;
    let t = if protocol >= 107 { 0.1875 } else { 0.125 };
    match state.metadata() & 0x07 {
        // Facing North (attached to South/+Z wall)
        2 => Aabb::new(x0, y0, z0 + (1.0 - t), x0 + 1.0, y0 + 1.0, z0 + 1.0),
        // Facing South (attached to North/-Z wall)
        3 => Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + t),
        // Facing West (attached to East/+X wall)
        4 => Aabb::new(x0 + (1.0 - t), y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0),
        // Facing East (attached to West/-X wall)
        _ => Aabb::new(x0, y0, z0, x0 + t, y0 + 1.0, z0 + 1.0),
    }
}

/// Collects all collision [`Aabb`]s from `cache` that strictly intersect `query` into `out`.
///
/// Scans down to `floor(query.min_y) - 1` (matching vanilla `World.getCollidingBoundingBoxes`)
/// so 1.5-block-tall fences, cobblestone walls, and closed fence gates below `query.min_y` are
/// included. Zero heap allocations and zero lock acquisitions.
pub fn collect_collision_boxes<const CAP: usize>(
    cache: &FixedWorldCache<CAP>,
    query: Aabb,
    protocol: i32,
    out: &mut BoxList,
) {
    if cache.is_empty()
        || !query.min_x.is_finite()
        || !query.min_y.is_finite()
        || !query.min_z.is_finite()
        || !query.max_x.is_finite()
        || !query.max_y.is_finite()
        || !query.max_z.is_finite()
    {
        return;
    }

    let q_min_x = query.min_x.min(query.max_x);
    let q_max_x = query.min_x.max(query.max_x);
    let q_min_y = query.min_y.min(query.max_y);
    let q_max_y = query.min_y.max(query.max_y);
    let q_min_z = query.min_z.min(query.max_z);
    let q_max_z = query.min_z.max(query.max_z);
    let norm_query = Aabb::new(q_min_x, q_min_y, q_min_z, q_max_x, q_max_y, q_max_z);

    let cache_max_x = cache.min_x.saturating_add(cache.dx as i32 - 1);
    let cache_max_y = cache.min_y.saturating_add(cache.dy as i32 - 1);
    let cache_max_z = cache.min_z.saturating_add(cache.dz as i32 - 1);

    let scan_min_x = (q_min_x.floor() as i32).max(cache.min_x);
    let scan_max_x = (q_max_x.floor() as i32).min(cache_max_x);
    let scan_min_y = (q_min_y.floor() as i32)
        .saturating_sub(1)
        .max(cache.min_y);
    let scan_max_y = (q_max_y.floor() as i32).min(cache_max_y);
    let scan_min_z = (q_min_z.floor() as i32).max(cache.min_z);
    let scan_max_z = (q_max_z.floor() as i32).min(cache_max_z);

    if scan_min_x > scan_max_x || scan_min_y > scan_max_y || scan_min_z > scan_max_z {
        return;
    }

    let get_neighbor = |p: BlockPos| cache.get_or_air(p);
    for by in scan_min_y..=scan_max_y {
        for bz in scan_min_z..=scan_max_z {
            for bx in scan_min_x..=scan_max_x {
                let pos = BlockPos::new(bx, by, bz);
                let state = cache.get_or_air(pos);
                if state.is_air() {
                    continue;
                }
                emit_block_boxes(pos, state, protocol, false, &get_neighbor, &mut |b| {
                    if norm_query.intersects(&b) {
                        out.push(b);
                    }
                });
            }
        }
    }
}

/// Returns the vanilla Minecraft surface slipperiness factor (`0.98` for Ice / Packed Ice,
/// `0.8` for Slime Block, `0.6` for all other blocks).
#[inline]
pub const fn block_slipperiness(state: BlockState) -> f32 {
    match state.block_id() {
        block::ICE | block::PACKED_ICE => 0.98,
        block::SLIME => 0.8,
        _ => 0.6,
    }
}

/// Returns `true` if `state` is Soul Sand (block ID `88`).
#[inline]
pub const fn is_soul_sand(state: BlockState) -> bool {
    state.block_id() == block::SOUL_SAND
}

/// Returns `true` if the 3D line segment `[origin, target]` is occluded by any exact 3D block
/// geometry (including stairs, slabs, closed doors, trapdoors, chests, fences, walls, iron bars,
/// glass, stained glass, and glass panes) along a 3D DDA traversal before reaching `target_block`.
///
/// Uses [`Aabb::ray_distance`] against every visited non-target cell's exact 3D boxes.
/// Fails closed (returns `true`) on non-finite or out-of-range coordinates or segments exceeding
/// the 64-voxel DDA step cap. Zero heap allocations.
pub fn segment_blocked_by_3d_boxes(
    origin: (f64, f64, f64),
    target: (f64, f64, f64),
    target_block: Option<BlockPos>,
    blocks: &dyn BlockLookup,
    world: &str,
    protocol: i32,
) -> bool {
    if !origin.0.is_finite()
        || !origin.1.is_finite()
        || !origin.2.is_finite()
        || !target.0.is_finite()
        || !target.1.is_finite()
        || !target.2.is_finite()
        || origin.0.abs() > MAX_WORLD_COORD
        || origin.1.abs() > MAX_WORLD_COORD
        || origin.2.abs() > MAX_WORLD_COORD
        || target.0.abs() > MAX_WORLD_COORD
        || target.1.abs() > MAX_WORLD_COORD
        || target.2.abs() > MAX_WORLD_COORD
    {
        return true;
    }

    let raw_dx = target.0 - origin.0;
    let raw_dy = target.1 - origin.1;
    let raw_dz = target.2 - origin.2;
    let total_dist = (raw_dx * raw_dx + raw_dy * raw_dy + raw_dz * raw_dz).sqrt();
    if !total_dist.is_finite() {
        return true;
    }

    let get_neighbor = |np: BlockPos| blocks.get_block(world, np);

    if total_dist < 1e-9 {
        let pos = BlockPos::new(
            origin.0.floor() as i32,
            origin.1.floor() as i32,
            origin.2.floor() as i32,
        );
        if Some(pos) == target_block {
            return false;
        }
        let state = blocks.get_block(world, pos);
        if state.is_air() {
            return false;
        }
        let mut hit = false;
        emit_block_boxes(pos, state, protocol, true, &get_neighbor, &mut |b| {
            if !hit && b.contains_point(origin.0, origin.1, origin.2) {
                hit = true;
            }
        });
        return hit;
    }

    // Match `dda_segment_clear`'s flush-face endpoint nudge so rays ending flush on a neighbor face
    // do not false-positive as occluded.
    let eps = 1e-5_f64.min(total_dist * 0.25);
    let unit_dir = (
        raw_dx / total_dist,
        raw_dy / total_dist,
        raw_dz / total_dist,
    );
    let max_t = (total_dist - eps).max(0.0);

    let clear = dda_segment_clear(origin, target, target_block, |pos| {
        let state = blocks.get_block(world, pos);
        if state.is_air() {
            return false;
        }
        let mut hit = false;
        emit_block_boxes(pos, state, protocol, true, &get_neighbor, &mut |b| {
            if !hit && b.ray_distance(origin, unit_dir, max_t).is_some() {
                hit = true;
            }
        });
        hit
    });

    !clear
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MapWorld {
        blocks: HashMap<BlockPos, BlockState>,
        unloaded_chunks: HashMap<(i32, i32), bool>,
        get_calls: AtomicUsize,
        sample_box_calls: AtomicUsize,
    }

    impl MapWorld {
        fn new() -> Self {
            Self {
                blocks: HashMap::new(),
                unloaded_chunks: HashMap::new(),
                get_calls: AtomicUsize::new(0),
                sample_box_calls: AtomicUsize::new(0),
            }
        }

        fn set(&mut self, x: i32, y: i32, z: i32, state: BlockState) {
            self.blocks.insert(BlockPos::new(x, y, z), state);
        }

        fn set_chunk_loaded(&mut self, cx: i32, cz: i32, loaded: bool) {
            self.unloaded_chunks.insert((cx, cz), loaded);
        }
    }

    impl BlockLookup for MapWorld {
        fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
            self.get_calls.fetch_add(1, Ordering::Relaxed);
            self.blocks.get(&pos).copied().unwrap_or(BlockState::AIR)
        }

        fn is_chunk_loaded(&self, _world: &str, pos: BlockPos) -> bool {
            let key = (pos.x >> 4, pos.z >> 4);
            self.unloaded_chunks.get(&key).copied().unwrap_or(true)
        }

        fn sample_box(
            &self,
            _world: &str,
            min_x: i32,
            min_y: i32,
            min_z: i32,
            dx: usize,
            dy: usize,
            dz: usize,
            out: &mut [BlockState],
        ) {
            self.sample_box_calls.fetch_add(1, Ordering::Relaxed);
            for iy in 0..dy {
                let y = min_y + iy as i32;
                let y_off = iy * dz;
                for iz in 0..dz {
                    let z = min_z + iz as i32;
                    let row_off = (y_off + iz) * dx;
                    for ix in 0..dx {
                        let x = min_x + ix as i32;
                        out[row_off + ix] = self
                            .blocks
                            .get(&BlockPos::new(x, y, z))
                            .copied()
                            .unwrap_or(BlockState::AIR);
                    }
                }
            }
        }
    }

    fn boxes_for(state: BlockState, proto: i32) -> BoxList {
        let mut out = BoxList::new();
        push_block_collision_boxes(
            BlockPos::new(0, 0, 0),
            state,
            proto,
            |_| BlockState::AIR,
            &mut out,
        );
        out
    }

    fn boxes_in_world(world: &MapWorld, pos: BlockPos, proto: i32) -> BoxList {
        let mut out = BoxList::new();
        let state = world.blocks.get(&pos).copied().unwrap_or(BlockState::AIR);
        push_block_collision_boxes(
            pos,
            state,
            proto,
            |p| world.blocks.get(&p).copied().unwrap_or(BlockState::AIR),
            &mut out,
        );
        out
    }

    #[test]
    fn box_list_capacity_clear_and_no_panic_on_overflow() {
        let mut list = BoxList::new();
        assert!(list.is_empty());
        assert_eq!(list.len(), 0);

        for i in 0..(MAX_COLLISION_BOXES + 32) {
            list.push(Aabb::new(i as f64, 0.0, 0.0, (i + 1) as f64, 1.0, 1.0));
        }
        assert_eq!(list.len(), MAX_COLLISION_BOXES);
        assert_eq!(list.as_slice().len(), MAX_COLLISION_BOXES);
        assert!(!list.is_empty());
        assert_eq!(list.as_slice()[0].min_x, 0.0);
        assert_eq!(
            list.as_slice()[MAX_COLLISION_BOXES - 1].min_x,
            (MAX_COLLISION_BOXES - 1) as f64
        );

        list.clear();
        assert!(list.is_empty());
        assert_eq!(list.len(), 0);
    }

    #[test]
    fn local_world_cache_single_sample_box_zero_fallback_get_block() {
        let mut world = MapWorld::new();
        world.set(0, 63, 0, BlockState::new(block::FENCE, 0));
        world.set(1, 63, 0, BlockState::new(block::STONE, 0));
        world.set(0, 64, 1, BlockState::new(block::STONE_SLAB, 0));

        let player_aabb = Aabb::new(0.2, 64.0, 0.2, 0.8, 65.8, 0.8);
        let cache = LocalWorldCache::sample(&world, "world", player_aabb);

        // Strict perf invariant: 1 sample_box + 0 get_block calls!
        assert_eq!(world.sample_box_calls.load(Ordering::Relaxed), 1);
        assert_eq!(world.get_calls.load(Ordering::Relaxed), 0);
        assert!(cache.is_all_loaded());

        // Fence below y-1 and its East neighbor must both be in cache
        assert_eq!(
            cache.get(BlockPos::new(0, 63, 0)),
            Some(BlockState::new(block::FENCE, 0))
        );
        assert_eq!(
            cache.get(BlockPos::new(1, 63, 0)),
            Some(BlockState::new(block::STONE, 0))
        );
        assert_eq!(
            cache.get(BlockPos::new(0, 64, 1)),
            Some(BlockState::new(block::STONE_SLAB, 0))
        );
        assert_eq!(cache.get(BlockPos::new(100, 64, 100)), None);

        // Collecting collision boxes performs 0 additional world calls
        let mut out = BoxList::new();
        let query = Aabb::new(0.2, 63.9, 0.2, 0.8, 65.8, 0.8);
        collect_collision_boxes(&cache, query, 47, &mut out);
        assert_eq!(world.get_calls.load(Ordering::Relaxed), 0);
        assert!(!out.is_empty());
        // Fence connects East (+X) to stone at (1, 63, 0), so max_x == 1.0 and max_y == 64.5
        assert_eq!(out.as_slice()[0], Aabb::new(0.375, 63.0, 0.375, 1.0, 64.5, 0.625));
    }

    #[test]
    fn local_world_cache_chunk_loaded_flags_and_extreme_bounds() {
        let mut world = MapWorld::new();
        world.set_chunk_loaded(0, 0, true);
        world.set_chunk_loaded(-1, 0, false);

        // Straddles chunk boundary x = -1 / x = 0
        let cache = LocalWorldCache::sample(&world, "world", Aabb::new(-0.3, 64.0, 0.2, 0.3, 65.8, 0.8));
        assert!(!cache.is_all_loaded());
        assert!(cache.is_pos_loaded(BlockPos::new(0, 64, 0)));
        assert!(!cache.is_pos_loaded(BlockPos::new(-1, 64, 0)));

        // Non-finite / extreme coordinates return empty unloaded cache without panicking
        let bad = LocalWorldCache::sample(&world, "world", Aabb::new(f64::NAN, 0.0, 0.0, 1.0, 1.0, 1.0));
        assert!(bad.is_empty());
        assert!(!bad.is_all_loaded());

        // Huge query (> 216 cells) clamps safely to <= 216 cells in a single sample_box call
        let prev_calls = world.sample_box_calls.load(Ordering::Relaxed);
        let huge = LocalWorldCache::sample(&world, "world", Aabb::new(0.0, 60.0, 0.0, 50.0, 80.0, 50.0));
        assert_eq!(world.sample_box_calls.load(Ordering::Relaxed), prev_calls + 1);
        let (dx, dy, dz) = huge.dims();
        assert!(dx * dy * dz <= LOCAL_WORLD_CACHE_CAP);
    }

    #[test]
    fn non_solids_and_full_cubes() {
        let non_solids = [
            block::AIR,
            block::WATER,
            block::FLOWING_WATER,
            block::LAVA,
            block::FLOWING_LAVA,
            block::WEB,
            block::TALLGRASS,
            block::YELLOW_FLOWER,
            block::SAPLING,
            block::WHEAT,
            block::TORCH,
            block::STANDING_SIGN,
            block::WALL_SIGN,
            block::STANDING_BANNER,
            block::STONE_BUTTON,
            block::LEVER,
            block::STONE_PRESSURE_PLATE,
            block::TRIPWIRE,
            block::REDSTONE_WIRE,
            block::REDSTONE_TORCH,
            block::RAIL,
            block::REEDS,
            block::FIRE,
            block::PORTAL,
            block::VINE,
        ];
        for id in non_solids {
            assert!(
                boxes_for(BlockState::new(id, 0), 47).is_empty(),
                "expected 0 boxes for non-solid block ID {id}"
            );
        }

        for id in [
            block::STONE,
            block::GLASS,
            block::STAINED_GLASS,
            block::DOUBLE_STONE_SLAB,
            block::DOUBLE_WOODEN_SLAB,
            block::DOUBLE_STONE_SLAB2,
        ] {
            let b = boxes_for(BlockState::new(id, 0), 47);
            assert_eq!(b.as_slice(), &[Aabb::new(0.0, 0.0, 0.0, 1.0, 1.0, 1.0)]);
        }
    }

    #[test]
    fn slabs_and_all_stair_orientations() {
        for id in [block::STONE_SLAB, block::WOODEN_SLAB, block::STONE_SLAB2] {
            assert_eq!(
                boxes_for(BlockState::new(id, 0), 47).as_slice(),
                &[Aabb::new(0.0, 0.0, 0.0, 1.0, 0.5, 1.0)]
            );
            assert_eq!(
                boxes_for(BlockState::new(id, 8), 47).as_slice(),
                &[Aabb::new(0.0, 0.5, 0.0, 1.0, 1.0, 1.0)]
            );
        }

        // Upright stairs: base [0..0.5] + oriented upper step [0.5..1.0]
        assert_eq!(
            boxes_for(BlockState::new(block::OAK_STAIRS, 0), 47).as_slice(),
            &[
                Aabb::new(0.0, 0.0, 0.0, 1.0, 0.5, 1.0),
                Aabb::new(0.5, 0.5, 0.0, 1.0, 1.0, 1.0),
            ]
        );
        assert_eq!(
            boxes_for(BlockState::new(block::STONE_STAIRS, 1), 47).as_slice(),
            &[
                Aabb::new(0.0, 0.0, 0.0, 1.0, 0.5, 1.0),
                Aabb::new(0.0, 0.5, 0.0, 0.5, 1.0, 1.0),
            ]
        );
        assert_eq!(
            boxes_for(BlockState::new(block::BRICK_STAIRS, 2), 47).as_slice(),
            &[
                Aabb::new(0.0, 0.0, 0.0, 1.0, 0.5, 1.0),
                Aabb::new(0.0, 0.5, 0.5, 1.0, 1.0, 1.0),
            ]
        );
        assert_eq!(
            boxes_for(BlockState::new(block::RED_SANDSTONE_STAIRS, 3), 47).as_slice(),
            &[
                Aabb::new(0.0, 0.0, 0.0, 1.0, 0.5, 1.0),
                Aabb::new(0.0, 0.5, 0.0, 1.0, 1.0, 0.5),
            ]
        );

        // Upside-down stair (meta & 4 != 0): top [0.5..1.0] + lower step [0.0..0.5]
        assert_eq!(
            boxes_for(BlockState::new(block::QUARTZ_STAIRS, 6), 47).as_slice(),
            &[
                Aabb::new(0.0, 0.5, 0.0, 1.0, 1.0, 1.0),
                Aabb::new(0.0, 0.0, 0.5, 1.0, 0.5, 1.0),
            ]
        );
    }

    #[test]
    fn fences_walls_gates_and_panes_connections_and_protocol_versions() {
        let mut world = MapWorld::new();
        world.set(0, 64, 0, BlockState::new(block::FENCE, 0));
        // Isolated fence post
        assert_eq!(
            boxes_in_world(&world, BlockPos::new(0, 64, 0), 47).as_slice(),
            &[Aabb::new(0.375, 64.0, 0.375, 0.625, 65.5, 0.625)]
        );

        // Nether brick fence does NOT connect to wooden fence; stone & closed gate DO connect
        world.set(0, 64, -1, BlockState::new(block::NETHER_BRICK_FENCE, 0));
        world.set(1, 64, 0, BlockState::new(block::STONE, 0));
        world.set(0, 64, 1, BlockState::new(block::FENCE_GATE, 0)); // closed gate
        let fence_boxes = boxes_in_world(&world, BlockPos::new(0, 64, 0), 47);
        assert_eq!(
            fence_boxes.as_slice(),
            &[
                // South arm (+Z to closed gate)
                Aabb::new(0.375, 64.0, 0.375, 0.625, 65.5, 1.0),
                // East arm (+X to stone)
                Aabb::new(0.375, 64.0, 0.375, 1.0, 65.5, 0.625),
            ]
        );

        // Open fence gate has 0 boxes, but fence STILL connects to it in vanilla MC!
        world.set(0, 64, 1, BlockState::new(block::FENCE_GATE, 4));
        assert!(boxes_in_world(&world, BlockPos::new(0, 64, 1), 47).is_empty());
        assert_eq!(
            boxes_in_world(&world, BlockPos::new(0, 64, 0), 47).as_slice(),
            &[
                Aabb::new(0.375, 64.0, 0.375, 0.625, 65.5, 1.0),
                Aabb::new(0.375, 64.0, 0.375, 1.0, 65.5, 0.625),
            ]
        );

        // Closed gate orientations
        assert_eq!(
            boxes_for(BlockState::new(block::FENCE_GATE, 0), 47).as_slice(),
            &[Aabb::new(0.0, 0.0, 0.375, 1.0, 1.5, 0.625)]
        );
        assert_eq!(
            boxes_for(BlockState::new(block::SPRUCE_FENCE_GATE, 1), 47).as_slice(),
            &[Aabb::new(0.375, 0.0, 0.0, 0.625, 1.5, 1.0)]
        );

        // Cobblestone wall isolated vs connected
        assert_eq!(
            boxes_for(BlockState::new(block::COBBLESTONE_WALL, 0), 47).as_slice(),
            &[Aabb::new(0.25, 0.0, 0.25, 0.75, 1.5, 0.75)]
        );

        // Isolated glass pane: 1.8.9 full `+` cross vs 1.9+ thin center post
        assert_eq!(
            boxes_for(BlockState::new(block::GLASS_PANE, 0), 47).as_slice(),
            &[
                Aabb::new(0.4375, 0.0, 0.0, 0.5625, 1.0, 1.0),
                Aabb::new(0.0, 0.0, 0.4375, 1.0, 1.0, 0.5625),
            ]
        );
        assert_eq!(
            boxes_for(BlockState::new(block::STAINED_GLASS_PANE, 0), 107).as_slice(),
            &[Aabb::new(0.4375, 0.0, 0.4375, 0.5625, 1.0, 0.5625)]
        );

        // Iron bars connected to Glass on East (+X)
        let mut pane_world = MapWorld::new();
        pane_world.set(0, 64, 0, BlockState::new(block::IRON_BARS, 0));
        pane_world.set(1, 64, 0, BlockState::new(block::GLASS, 0));
        assert_eq!(
            boxes_in_world(&pane_world, BlockPos::new(0, 64, 0), 47).as_slice(),
            &[Aabb::new(0.4375, 64.0, 0.4375, 1.0, 65.0, 0.5625)]
        );
    }

    #[test]
    fn doors_trapdoors_and_double_chests() {
        // Two-block door: facing=0 (East -> closed on West x: 0..0.1875), open + right hinge -> South z: 0.8125..1.0
        let mut world = MapWorld::new();
        world.set(0, 64, 0, BlockState::new(block::WOODEN_DOOR, 0)); // lower, facing 0, closed
        world.set(0, 65, 0, BlockState::new(block::WOODEN_DOOR, 9)); // upper (8) + right hinge (1)
        assert_eq!(
            boxes_in_world(&world, BlockPos::new(0, 64, 0), 47).as_slice(),
            &[Aabb::new(0.0, 64.0, 0.0, 0.1875, 65.0, 1.0)]
        );
        assert_eq!(
            boxes_in_world(&world, BlockPos::new(0, 65, 0), 47).as_slice(),
            &[Aabb::new(0.0, 65.0, 0.0, 0.1875, 66.0, 1.0)]
        );

        // Open the door (lower meta |= 4) -> swings to South edge because upper has right hinge!
        world.set(0, 64, 0, BlockState::new(block::WOODEN_DOOR, 4));
        assert_eq!(
            boxes_in_world(&world, BlockPos::new(0, 64, 0), 47).as_slice(),
            &[Aabb::new(0.0, 64.0, 0.8125, 1.0, 65.0, 1.0)]
        );
        assert_eq!(
            boxes_in_world(&world, BlockPos::new(0, 65, 0), 47).as_slice(),
            &[Aabb::new(0.0, 65.0, 0.8125, 1.0, 66.0, 1.0)]
        );

        // Left hinge (upper meta = 8) -> swings to North edge!
        world.set(0, 65, 0, BlockState::new(block::WOODEN_DOOR, 8));
        assert_eq!(
            boxes_in_world(&world, BlockPos::new(0, 64, 0), 47).as_slice(),
            &[Aabb::new(0.0, 64.0, 0.0, 1.0, 65.0, 0.1875)]
        );

        // Trapdoors
        assert_eq!(
            boxes_for(BlockState::new(block::TRAPDOOR, 0), 47).as_slice(),
            &[Aabb::new(0.0, 0.0, 0.0, 1.0, 0.1875, 1.0)]
        );
        assert_eq!(
            boxes_for(BlockState::new(block::TRAPDOOR, 8), 47).as_slice(),
            &[Aabb::new(0.0, 0.8125, 0.0, 1.0, 1.0, 1.0)]
        );
        assert_eq!(
            boxes_for(BlockState::new(block::IRON_TRAPDOOR, 4), 47).as_slice(),
            &[Aabb::new(0.0, 0.0, 0.8125, 1.0, 1.0, 1.0)]
        );

        // Double chests: Chest merges with adjacent Chest, NOT Trapped Chest; Ender Chest never merges
        let mut cw = MapWorld::new();
        cw.set(0, 64, 0, BlockState::new(block::CHEST, 2));
        cw.set(1, 64, 0, BlockState::new(block::CHEST, 2));
        cw.set(0, 64, 1, BlockState::new(block::TRAPPED_CHEST, 2));
        assert_eq!(
            boxes_in_world(&cw, BlockPos::new(0, 64, 0), 47).as_slice(),
            &[Aabb::new(0.0625, 64.0, 0.0625, 1.0, 64.875, 0.9375)]
        );
        assert_eq!(
            boxes_in_world(&cw, BlockPos::new(1, 64, 0), 47).as_slice(),
            &[Aabb::new(1.0, 64.0, 0.0625, 1.9375, 64.875, 0.9375)]
        );
        assert_eq!(
            boxes_in_world(&cw, BlockPos::new(0, 64, 1), 47).as_slice(),
            &[Aabb::new(0.0625, 64.0, 1.0625, 0.9375, 64.875, 1.9375)]
        );
    }

    #[test]
    fn partial_blocks_and_protocol_specific_heights() {
        // Snow layers: 1-layer (meta=0) is 0-height plane on 1.8.9, empty on 1.9+
        assert_eq!(
            boxes_for(BlockState::new(block::SNOW_LAYER, 0), 47).as_slice(),
            &[Aabb::new(0.0, 0.0, 0.0, 1.0, 0.0, 1.0)]
        );
        assert!(boxes_for(BlockState::new(block::SNOW_LAYER, 0), 107).is_empty());
        assert_eq!(
            boxes_for(BlockState::new(block::SNOW_LAYER, 3), 769).as_slice(),
            &[Aabb::new(0.0, 0.0, 0.0, 1.0, 0.375, 1.0)]
        );

        // Cauldron (5 boxes) & Hopper (5 boxes)
        let cauld_18 = boxes_for(BlockState::new(block::CAULDRON, 0), 47);
        assert_eq!(cauld_18.len(), 5);
        assert_eq!(cauld_18.as_slice()[0].max_y, 0.3125);
        let cauld_113 = boxes_for(BlockState::new(block::CAULDRON, 0), 393);
        assert_eq!(cauld_113.len(), 5);
        assert_eq!(cauld_113.as_slice()[0].max_y, 0.25);

        let hop_18 = boxes_for(BlockState::new(block::HOPPER, 0), 47);
        assert_eq!(hop_18.len(), 5);
        assert_eq!(hop_18.as_slice()[0].max_y, 0.625);
        let hop_113 = boxes_for(BlockState::new(block::HOPPER, 0), 393);
        assert_eq!(hop_113.len(), 5);
        assert_eq!(hop_113.as_slice()[0].max_y, 0.6875);

        // Farmland: 1.0 on 1.8.9, 0.9375 on 1.10+
        assert_eq!(boxes_for(BlockState::new(block::FARMLAND, 0), 47).as_slice()[0].max_y, 1.0);
        assert_eq!(
            boxes_for(BlockState::new(block::FARMLAND, 0), 210).as_slice()[0].max_y,
            0.9375
        );

        // Lily Pad: 0.015625 on 1.8.9, 0.09375 on 1.9+
        assert_eq!(
            boxes_for(BlockState::new(block::WATERLILY, 0), 47).as_slice()[0].max_y,
            0.015625
        );
        assert_eq!(
            boxes_for(BlockState::new(block::WATERLILY, 0), 107).as_slice()[0].max_y,
            0.09375
        );

        // End Portal Frame with and without Eye
        assert_eq!(boxes_for(BlockState::new(block::END_PORTAL_FRAME, 0), 47).len(), 1);
        let epf_eye = boxes_for(BlockState::new(block::END_PORTAL_FRAME, 4), 47);
        assert_eq!(epf_eye.len(), 2);
        assert_eq!(epf_eye.as_slice()[1], Aabb::new(0.3125, 0.8125, 0.3125, 0.6875, 1.0, 0.6875));

        // Brewing stand (2 boxes), Cake bites, Piston base & head, Anvil, Skull
        assert_eq!(boxes_for(BlockState::new(block::BREWING_STAND, 0), 47).len(), 2);
        assert_eq!(
            boxes_for(BlockState::new(block::CAKE, 2), 47).as_slice(),
            &[Aabb::new(0.3125, 0.0, 0.0625, 0.9375, 0.5, 0.9375)]
        );
        assert_eq!(
            boxes_for(BlockState::new(block::PISTON, 9), 47).as_slice(),
            &[Aabb::new(0.0, 0.0, 0.0, 1.0, 0.75, 1.0)]
        );
        assert_eq!(boxes_for(BlockState::new(block::PISTON_HEAD, 1), 47).len(), 2);
        assert_eq!(
            boxes_for(BlockState::new(block::ANVIL, 0), 47).as_slice(),
            &[Aabb::new(0.125, 0.0, 0.0, 0.875, 1.0, 1.0)]
        );
        assert_eq!(
            boxes_for(BlockState::new(block::ANVIL, 1), 47).as_slice(),
            &[Aabb::new(0.0, 0.0, 0.125, 1.0, 1.0, 0.875)]
        );
        assert_eq!(boxes_for(BlockState::new(block::SKULL, 1), 47).as_slice()[0].max_y, 0.5);
        assert_eq!(boxes_for(BlockState::new(block::SKULL, 2), 47).as_slice()[0].max_y, 0.75);
        assert_eq!(
            boxes_for(BlockState::new(block::BED, 0), 47).as_slice()[0].max_y,
            0.5625
        );
        assert_eq!(
            boxes_for(BlockState::new(block::CARPET, 0), 47).as_slice()[0].max_y,
            0.0625
        );
        assert_eq!(
            boxes_for(BlockState::new(block::SOUL_SAND, 0), 47).as_slice()[0].max_y,
            0.875
        );
        assert_eq!(
            boxes_for(BlockState::new(block::CACTUS, 0), 47).as_slice()[0],
            Aabb::new(0.0625, 0.0, 0.0625, 0.9375, 0.9375, 0.9375)
        );
        assert_eq!(
            boxes_for(BlockState::new(block::ENCHANTING_TABLE, 0), 47).as_slice()[0].max_y,
            0.75
        );
        assert_eq!(
            boxes_for(BlockState::new(block::DAYLIGHT_DETECTOR, 0), 47).as_slice()[0].max_y,
            0.375
        );
        assert_eq!(
            boxes_for(BlockState::new(block::FLOWER_POT, 0), 47).as_slice()[0],
            Aabb::new(0.3125, 0.0, 0.3125, 0.6875, 0.375, 0.6875)
        );
        assert_eq!(
            boxes_for(BlockState::new(block::UNPOWERED_REPEATER, 0), 47).as_slice()[0].max_y,
            0.125
        );
        assert_eq!(
            ladder_raycast_box(BlockPos::new(0, 64, 0), BlockState::new(block::LADDER, 3), 47),
            Aabb::new(0.0, 64.0, 0.0, 1.0, 65.0, 0.125)
        );
        assert_eq!(
            ladder_raycast_box(BlockPos::new(0, 64, 0), BlockState::new(block::LADDER, 3), 107),
            Aabb::new(0.0, 64.0, 0.0, 1.0, 65.0, 0.1875)
        );
    }

    #[test]
    fn all_door_facings_hinges_and_piston_orientations() {
        // Verify all 4 door facings x (closed, open+left, open+right)
        let edge_box = |edge: u8| match edge {
            0 => Aabb::new(0.0, 64.0, 0.0, 0.1875, 65.0, 1.0), // West
            1 => Aabb::new(0.0, 64.0, 0.0, 1.0, 65.0, 0.1875), // North
            2 => Aabb::new(0.8125, 64.0, 0.0, 1.0, 65.0, 1.0), // East
            _ => Aabb::new(0.0, 64.0, 0.8125, 1.0, 65.0, 1.0), // South
        };

        for facing in 0..4u8 {
            let mut world = MapWorld::new();
            // Closed, left hinge
            world.set(0, 64, 0, BlockState::new(block::IRON_DOOR, facing));
            world.set(0, 65, 0, BlockState::new(block::IRON_DOOR, 0x08));
            assert_eq!(
                boxes_in_world(&world, BlockPos::new(0, 64, 0), 47).as_slice(),
                &[edge_box(facing)]
            );
            // Open, left hinge -> (facing + 1) & 3
            world.set(0, 64, 0, BlockState::new(block::IRON_DOOR, facing | 0x04));
            assert_eq!(
                boxes_in_world(&world, BlockPos::new(0, 64, 0), 47).as_slice(),
                &[edge_box((facing + 1) & 3)]
            );
            // Open, right hinge -> (facing + 3) & 3
            world.set(0, 65, 0, BlockState::new(block::IRON_DOOR, 0x09));
            assert_eq!(
                boxes_in_world(&world, BlockPos::new(0, 64, 0), 47).as_slice(),
                &[edge_box((facing + 3) & 3)]
            );
        }

        // Verify all 6 extended piston base facings & all 6 piston head facings
        for facing in 0..6u8 {
            let base = boxes_for(BlockState::new(block::STICKY_PISTON, 0x08 | facing), 47);
            assert_eq!(base.len(), 1);
            let b = base.as_slice()[0];
            let vol = (b.max_x - b.min_x) * (b.max_y - b.min_y) * (b.max_z - b.min_z);
            assert!((vol - 0.75).abs() < 1e-12, "extended piston base facing {facing} volume");

            let head = boxes_for(BlockState::new(block::PISTON_HEAD, facing), 47);
            assert_eq!(head.len(), 2, "piston head facing {facing} must emit 2 boxes");
        }
    }

    #[test]
    fn surface_helpers_and_aabb_offset_interop() {
        assert_eq!(block_slipperiness(BlockState::new(block::ICE, 0)), 0.98);
        assert_eq!(block_slipperiness(BlockState::new(block::PACKED_ICE, 0)), 0.98);
        assert_eq!(block_slipperiness(BlockState::new(block::SLIME, 0)), 0.8);
        assert_eq!(block_slipperiness(BlockState::new(block::STONE, 0)), 0.6);

        assert!(is_soul_sand(BlockState::new(block::SOUL_SAND, 0)));
        assert!(!is_soul_sand(BlockState::new(block::SAND, 0)));

        // 1.8.9 floating 1-layer snow stops downward motion at y = 64.0 but allows horizontal walk
        let mut world = MapWorld::new();
        world.set(0, 64, 0, BlockState::new(block::SNOW_LAYER, 0));
        let falling = Aabb::new(0.2, 64.05, 0.2, 0.8, 65.85, 0.8);
        let swept = falling.expand_coord(0.0, -0.10, 0.0);

        let cache = LocalWorldCache::sample(&world, "world", swept);
        let mut boxes_18 = BoxList::new();
        collect_collision_boxes(&cache, swept, 47, &mut boxes_18);
        assert_eq!(boxes_18.len(), 1);
        let dy_18 = boxes_18.as_slice()[0].calculate_y_offset(&falling, -0.10);
        assert!((dy_18 - (-0.05)).abs() < 1e-12);
        let standing = Aabb::new(0.2, 64.0, 0.2, 0.8, 65.8, 0.8);
        assert_eq!(boxes_18.as_slice()[0].calculate_x_offset(&standing, 0.25), 0.25);

        // On 1.9+ (`protocol = 107`), 1-layer snow has 0 collision boxes
        let mut boxes_19 = BoxList::new();
        collect_collision_boxes(&cache, swept, 107, &mut boxes_19);
        assert!(boxes_19.is_empty());
    }

    #[test]
    fn segment_3d_occlusion_blocks_partial_solids_and_allows_peeks() {
        let mut world = MapWorld::new();
        let bed = BlockPos::new(3, 64, 0);
        world.set(3, 64, 0, BlockState::new(block::BED, 0));

        // 1. Bottom slab at (1, 64, 0): blocks low ray through y=64.25, allows high peek at y=64.75!
        world.set(1, 64, 0, BlockState::new(block::STONE_SLAB, 0));
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.25, 0.5),
            (3.5, 64.25, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
        assert!(!segment_blocked_by_3d_boxes(
            (0.5, 64.75, 0.5),
            (3.5, 64.75, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
        // Zero-length segment inside slab solid vs air half
        assert!(segment_blocked_by_3d_boxes(
            (1.5, 64.25, 0.5),
            (1.5, 64.25, 0.5),
            None,
            &world,
            "world",
            47,
        ));
        assert!(!segment_blocked_by_3d_boxes(
            (1.5, 64.75, 0.5),
            (1.5, 64.75, 0.5),
            None,
            &world,
            "world",
            47,
        ));

        // 2. Upright stair ascending +X (meta=0) at (1, 64, 0):
        // Step occupies x=[1.5..2.0], y=[64.5..65.0]; front upper notch x=[1.0..1.5], y=[64.5..65.0] is open!
        world.set(1, 64, 0, BlockState::new(block::OAK_STAIRS, 0));
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.75, 0.5),
            (3.5, 64.75, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
        assert!(!segment_blocked_by_3d_boxes(
            (0.5, 65.5, 0.5),
            (1.25, 64.75, 0.5),
            None,
            &world,
            "world",
            47,
        ));

        // 3. Closed wooden door vs open wooden door
        world.set(1, 64, 0, BlockState::new(block::WOODEN_DOOR, 0)); // closed on West edge x=[1.0..1.1875]
        world.set(1, 65, 0, BlockState::new(block::WOODEN_DOOR, 8)); // upper, left hinge
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.5),
            (3.5, 64.5, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
        // Open door swings onto North edge z=[0.0..0.1875] -> center z=0.5 is now clear!
        world.set(1, 64, 0, BlockState::new(block::WOODEN_DOOR, 4));
        assert!(!segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.5),
            (3.5, 64.5, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
        // Shooting through the open door panel itself at z=0.1 -> blocked!
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.1),
            (3.5, 64.5, 0.1),
            Some(bed),
            &world,
            "world",
            47,
        ));

        // 4. Glass, Stained Glass, and Stained Glass Pane block BedFucker rays
        world.set(1, 65, 0, BlockState::AIR);
        world.set(1, 64, 0, BlockState::new(block::GLASS, 0));
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.5),
            (3.5, 64.5, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
        world.set(1, 64, 0, BlockState::new(block::STAINED_GLASS, 14));
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.5),
            (3.5, 64.5, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
        world.set(1, 64, 0, BlockState::new(block::STAINED_GLASS_PANE, 0));
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.5),
            (3.5, 64.5, 0.5),
            Some(bed),
            &world,
            "world",
            769,
        ));
        // On 1.9+, isolated stained glass pane is thin center post [0.4375..0.5625] -> z=0.2 is clear
        assert!(!segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.2),
            (3.5, 64.5, 0.2),
            Some(bed),
            &world,
            "world",
            769,
        ));

        // 5. Fence post & Cobblestone Wall block through center, clear beside post & over y=65.2!
        world.set(1, 64, 0, BlockState::new(block::FENCE, 0));
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.5),
            (3.5, 64.5, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
        assert!(!segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.15),
            (3.5, 64.5, 0.15),
            Some(bed),
            &world,
            "world",
            47,
        ));
        assert!(!segment_blocked_by_3d_boxes(
            (0.5, 65.2, 0.5),
            (3.5, 65.2, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
        world.set(1, 64, 0, BlockState::new(block::COBBLESTONE_WALL, 0));
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.5),
            (3.5, 64.5, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));

        // 6. Chest blocks through body [0.0625..0.9375, 0..0.875], clears over top at y=64.92
        world.set(1, 64, 0, BlockState::new(block::CHEST, 2));
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.4, 0.5),
            (3.5, 64.4, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
        assert!(!segment_blocked_by_3d_boxes(
            (0.5, 64.92, 0.5),
            (3.5, 64.92, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));

        // 7. Cauldron: side wall blocks horizontal ray, open interior clears vertical ray to floor
        world.set(1, 64, 0, BlockState::new(block::CAULDRON, 0));
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.6, 0.5),
            (3.5, 64.6, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
        assert!(!segment_blocked_by_3d_boxes(
            (1.5, 65.5, 0.5),
            (1.5, 64.4, 0.5),
            None,
            &world,
            "world",
            47,
        ));

        // 8. Slab directly above bed blocks BedFucker straight down from above
        world.set(1, 64, 0, BlockState::AIR);
        world.set(3, 65, 0, BlockState::new(block::STONE_SLAB, 0));
        assert!(segment_blocked_by_3d_boxes(
            (3.5, 66.62, 0.5),
            (3.5, 64.5, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));

        // 9. Flush-face endpoint against adjacent stone wall does not false-flag
        world.set(3, 65, 0, BlockState::AIR);
        world.set(3, 64, 1, BlockState::new(block::STONE, 0));
        assert!(!segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.5),
            (2.5, 64.5, 1.0),
            None,
            &world,
            "world",
            47,
        ));

        // 10. Non-finite inputs fail closed
        assert!(segment_blocked_by_3d_boxes(
            (f64::NAN, 64.5, 0.5),
            (3.5, 64.5, 0.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
    }

    #[test]
    fn corner_stairs_outer_and_inner_all_facings_and_halves() {
        // Facing meta bits: 0=East(+X), 1=West(-X), 2=South(+Z), 3=North(-Z); 0x04=upside-down.
        let facing_meta = |dir: Direction, upside_down: bool| -> u8 {
            let bits = match dir {
                Direction::East => 0,
                Direction::West => 1,
                Direction::South => 2,
                Direction::North => 3,
                _ => unreachable!(),
            };
            bits | if upside_down { 0x04 } else { 0x00 }
        };

        let all_facings = [
            Direction::East,
            Direction::West,
            Direction::South,
            Direction::North,
        ];

        for upside_down in [false, true] {
            let (base_y0, base_y1, step_y0, step_y1) = if upside_down {
                (64.5, 65.0, 64.0, 64.5)
            } else {
                (64.0, 64.5, 64.5, 65.0)
            };
            let base_box = Aabb::new(0.0, base_y0, 0.0, 1.0, base_y1, 1.0);
            let center = BlockPos::new(0, 64, 0);

            for &facing in &all_facings {
                let left = rotate_ccw(facing);
                let right = rotate_cw(facing);
                let back = facing.opposite();

                // 1. Straight stair (isolated)
                let mut straight_world = MapWorld::new();
                straight_world.set(
                    0,
                    64,
                    0,
                    BlockState::new(block::OAK_STAIRS, facing_meta(facing, upside_down)),
                );
                let straight_boxes = boxes_in_world(&straight_world, center, 47);
                assert_eq!(
                    straight_boxes.as_slice(),
                    &[
                        base_box,
                        stair_half_box(0.0, step_y0, step_y1, 0.0, facing),
                    ]
                );

                // 2. OuterLeft: front neighbor (offset(facing)) faces CCW(facing)
                let mut outer_left = MapWorld::new();
                outer_left.set(
                    0,
                    64,
                    0,
                    BlockState::new(block::OAK_STAIRS, facing_meta(facing, upside_down)),
                );
                let front_pos = center.offset(facing);
                // Mix stair material (STONE_STAIRS) to confirm cross-material corner formation
                outer_left.set(
                    front_pos.x,
                    front_pos.y,
                    front_pos.z,
                    BlockState::new(block::STONE_STAIRS, facing_meta(left, upside_down)),
                );
                let kept_ol = stair_quadrant_box(0.0, step_y0, step_y1, 0.0, facing, left);
                let removed_ol = stair_quadrant_box(0.0, step_y0, step_y1, 0.0, facing, right);
                let ol_boxes = boxes_in_world(&outer_left, center, 47);
                assert_eq!(ol_boxes.as_slice(), &[base_box, kept_ol]);
                // Verify the removed 1/4 quadrant does NOT collide!
                let removed_probe = Aabb::new(
                    removed_ol.min_x + 0.1,
                    step_y0 + 0.1,
                    removed_ol.min_z + 0.1,
                    removed_ol.max_x - 0.1,
                    step_y1 - 0.1,
                    removed_ol.max_z - 0.1,
                );
                assert!(
                    ol_boxes.iter().all(|b| !b.intersects(&removed_probe)),
                    "outer_left removed quadrant must not collide (facing={facing:?}, upside_down={upside_down})"
                );

                // Blocking neighbor on opposite side of front's facing (`right`) with same facing+half forces Straight
                let block_ol_pos = center.offset(right);
                outer_left.set(
                    block_ol_pos.x,
                    block_ol_pos.y,
                    block_ol_pos.z,
                    BlockState::new(block::OAK_STAIRS, facing_meta(facing, upside_down)),
                );
                assert_eq!(
                    boxes_in_world(&outer_left, center, 47).as_slice(),
                    &[
                        base_box,
                        stair_half_box(0.0, step_y0, step_y1, 0.0, facing),
                    ]
                );

                // 3. OuterRight: front neighbor (offset(facing)) faces CW(facing)
                let mut outer_right = MapWorld::new();
                outer_right.set(
                    0,
                    64,
                    0,
                    BlockState::new(block::OAK_STAIRS, facing_meta(facing, upside_down)),
                );
                outer_right.set(
                    front_pos.x,
                    front_pos.y,
                    front_pos.z,
                    BlockState::new(block::BRICK_STAIRS, facing_meta(right, upside_down)),
                );
                let kept_or = stair_quadrant_box(0.0, step_y0, step_y1, 0.0, facing, right);
                let removed_or = stair_quadrant_box(0.0, step_y0, step_y1, 0.0, facing, left);
                let or_boxes = boxes_in_world(&outer_right, center, 769);
                assert_eq!(or_boxes.as_slice(), &[base_box, kept_or]);
                let removed_or_probe = Aabb::new(
                    removed_or.min_x + 0.1,
                    step_y0 + 0.1,
                    removed_or.min_z + 0.1,
                    removed_or.max_x - 0.1,
                    step_y1 - 0.1,
                    removed_or.max_z - 0.1,
                );
                assert!(
                    or_boxes.iter().all(|b| !b.intersects(&removed_or_probe)),
                    "outer_right removed quadrant must not collide (facing={facing:?}, upside_down={upside_down})"
                );

                // Mismatched half on front neighbor must NOT form an outer corner
                outer_right.set(
                    front_pos.x,
                    front_pos.y,
                    front_pos.z,
                    BlockState::new(block::BRICK_STAIRS, facing_meta(right, !upside_down)),
                );
                assert_eq!(
                    boxes_in_world(&outer_right, center, 769).as_slice(),
                    &[
                        base_box,
                        stair_half_box(0.0, step_y0, step_y1, 0.0, facing),
                    ]
                );

                // 4. InnerLeft: back neighbor (offset(facing.opposite())) faces CCW(facing)
                let mut inner_left = MapWorld::new();
                inner_left.set(
                    0,
                    64,
                    0,
                    BlockState::new(block::OAK_STAIRS, facing_meta(facing, upside_down)),
                );
                let back_pos = center.offset(back);
                inner_left.set(
                    back_pos.x,
                    back_pos.y,
                    back_pos.z,
                    BlockState::new(block::QUARTZ_STAIRS, facing_meta(left, upside_down)),
                );
                let added_il = stair_quadrant_box(0.0, step_y0, step_y1, 0.0, back, left);
                let open_il = stair_quadrant_box(0.0, step_y0, step_y1, 0.0, back, right);
                let il_boxes = boxes_in_world(&inner_left, center, 47);
                assert_eq!(
                    il_boxes.as_slice(),
                    &[
                        base_box,
                        stair_half_box(0.0, step_y0, step_y1, 0.0, facing),
                        added_il,
                    ]
                );
                // Added 3/4 quadrant MUST collide; remaining 1/4 notch must stay open
                let added_il_probe = Aabb::new(
                    added_il.min_x + 0.1,
                    step_y0 + 0.1,
                    added_il.min_z + 0.1,
                    added_il.max_x - 0.1,
                    step_y1 - 0.1,
                    added_il.max_z - 0.1,
                );
                let open_il_probe = Aabb::new(
                    open_il.min_x + 0.1,
                    step_y0 + 0.1,
                    open_il.min_z + 0.1,
                    open_il.max_x - 0.1,
                    step_y1 - 0.1,
                    open_il.max_z - 0.1,
                );
                assert!(
                    il_boxes.iter().any(|b| b.intersects(&added_il_probe)),
                    "inner_left added quadrant must collide (facing={facing:?}, upside_down={upside_down})"
                );
                assert!(
                    il_boxes.iter().all(|b| !b.intersects(&open_il_probe)),
                    "inner_left open notch must not collide (facing={facing:?}, upside_down={upside_down})"
                );

                // Blocking same-facing stair on `left` prevents InnerLeft
                let block_il_pos = center.offset(left);
                inner_left.set(
                    block_il_pos.x,
                    block_il_pos.y,
                    block_il_pos.z,
                    BlockState::new(block::OAK_STAIRS, facing_meta(facing, upside_down)),
                );
                assert_eq!(
                    boxes_in_world(&inner_left, center, 47).as_slice(),
                    &[
                        base_box,
                        stair_half_box(0.0, step_y0, step_y1, 0.0, facing),
                    ]
                );

                // 5. InnerRight: back neighbor (offset(facing.opposite())) faces CW(facing)
                let mut inner_right = MapWorld::new();
                inner_right.set(
                    0,
                    64,
                    0,
                    BlockState::new(block::OAK_STAIRS, facing_meta(facing, upside_down)),
                );
                inner_right.set(
                    back_pos.x,
                    back_pos.y,
                    back_pos.z,
                    BlockState::new(block::SANDSTONE_STAIRS, facing_meta(right, upside_down)),
                );
                let added_ir = stair_quadrant_box(0.0, step_y0, step_y1, 0.0, back, right);
                let open_ir = stair_quadrant_box(0.0, step_y0, step_y1, 0.0, back, left);
                let ir_boxes = boxes_in_world(&inner_right, center, 769);
                assert_eq!(
                    ir_boxes.as_slice(),
                    &[
                        base_box,
                        stair_half_box(0.0, step_y0, step_y1, 0.0, facing),
                        added_ir,
                    ]
                );
                let added_ir_probe = Aabb::new(
                    added_ir.min_x + 0.1,
                    step_y0 + 0.1,
                    added_ir.min_z + 0.1,
                    added_ir.max_x - 0.1,
                    step_y1 - 0.1,
                    added_ir.max_z - 0.1,
                );
                let open_ir_probe = Aabb::new(
                    open_ir.min_x + 0.1,
                    step_y0 + 0.1,
                    open_ir.min_z + 0.1,
                    open_ir.max_x - 0.1,
                    step_y1 - 0.1,
                    open_ir.max_z - 0.1,
                );
                assert!(
                    ir_boxes.iter().any(|b| b.intersects(&added_ir_probe)),
                    "inner_right added quadrant must collide (facing={facing:?}, upside_down={upside_down})"
                );
                assert!(
                    ir_boxes.iter().all(|b| !b.intersects(&open_ir_probe)),
                    "inner_right open notch must not collide (facing={facing:?}, upside_down={upside_down})"
                );
            }
        }
    }

    #[test]
    fn corner_stairs_local_world_cache_and_raycast_peek() {
        // Outer-left stair at (1, 64, 0) facing East (meta=0) with North-facing stair (meta=3) at (2, 64, 0):
        // Upper step only occupies NE quadrant x=[1.5..2.0], y=[64.5..65.0], z=[0.0..0.5].
        // SE quadrant x=[1.5..2.0], y=[64.5..65.0], z=[0.5..1.0] is OPEN for both movement and BedFucker rays!
        let mut world = MapWorld::new();
        world.set(1, 64, 0, BlockState::new(block::OAK_STAIRS, 0));
        world.set(2, 64, 0, BlockState::new(block::OAK_STAIRS, 3));
        let bed = BlockPos::new(1, 64, 2);
        world.set(1, 64, 2, BlockState::new(block::BED, 0));

        // 1. LocalWorldCache + collect_collision_boxes performs 0 fallback get_block calls
        let probe = Aabb::new(1.55, 64.55, 0.55, 1.95, 64.95, 0.95);
        let cache = LocalWorldCache::sample(&world, "world", probe);
        assert_eq!(world.get_calls.load(Ordering::Relaxed), 0);
        let mut out = BoxList::new();
        collect_collision_boxes(&cache, probe, 47, &mut out);
        assert_eq!(world.get_calls.load(Ordering::Relaxed), 0);
        assert!(
            out.is_empty(),
            "removed SE quadrant of outer-left stair must not collide in LocalWorldCache: {:?}",
            out.as_slice()
        );

        // 2. Ray passing through the removed SE quadrant at x=1.75, y=64.75 clears to the bed;
        //    ray through the kept NE quadrant at z=0.25 is blocked!
        assert!(!segment_blocked_by_3d_boxes(
            (0.5, 64.75, 0.75),
            (1.75, 64.75, 2.5),
            Some(bed),
            &world,
            "world",
            47,
        ));
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.75, 0.25),
            (1.75, 64.75, 0.25),
            None,
            &world,
            "world",
            47,
        ));
    }

    #[test]
    fn fence_and_wall_connect_to_open_fence_gates_and_ignore_gourds() {
        let mut world = MapWorld::new();
        // Fence at (0, 64, 0) with open gate to East (meta=4 -> facing South, bar spans E-W)
        // and open gate to South (meta=4 -> facing South, bar spans E-W).
        world.set(0, 64, 0, BlockState::new(block::FENCE, 0));
        world.set(1, 64, 0, BlockState::new(block::FENCE_GATE, 4));
        world.set(0, 64, 1, BlockState::new(block::FENCE_GATE, 4));

        // 1.8.9 (proto 47): fence connects to BOTH open gates regardless of gate facing
        assert_eq!(
            boxes_in_world(&world, BlockPos::new(0, 64, 0), 47).as_slice(),
            &[
                Aabb::new(0.375, 64.0, 0.375, 0.625, 65.5, 1.0),
                Aabb::new(0.375, 64.0, 0.375, 1.0, 65.5, 0.625),
            ]
        );
        // 1.13+ (proto 393): connects ONLY to the East open gate (whose bar spans E-W), NOT the South gate
        assert_eq!(
            boxes_in_world(&world, BlockPos::new(0, 64, 0), 393).as_slice(),
            &[Aabb::new(0.375, 64.0, 0.375, 1.0, 65.5, 0.625)]
        );
        // Rotating the South open gate to meta=5 (West-facing, bar spans N-S) makes 1.13+ connect South too!
        world.set(0, 64, 1, BlockState::new(block::FENCE_GATE, 5));
        assert_eq!(
            boxes_in_world(&world, BlockPos::new(0, 64, 0), 393).as_slice(),
            &[
                Aabb::new(0.375, 64.0, 0.375, 0.625, 65.5, 1.0),
                Aabb::new(0.375, 64.0, 0.375, 1.0, 65.5, 0.625),
            ]
        );

        // Cobblestone wall connecting to an open fence gate
        let mut wall_world = MapWorld::new();
        wall_world.set(0, 64, 0, BlockState::new(block::COBBLESTONE_WALL, 0));
        wall_world.set(1, 64, 0, BlockState::new(block::SPRUCE_FENCE_GATE, 4)); // open, E-W bar
        for proto in [47, 107, 393, 769] {
            assert_eq!(
                boxes_in_world(&wall_world, BlockPos::new(0, 64, 0), proto).as_slice(),
                &[Aabb::new(0.25, 64.0, 0.25, 1.0, 65.5, 0.75)],
                "cobblestone wall must connect East to open E-W gate at proto {proto}"
            );
        }

        // Pumpkin / Lit Pumpkin / Melon must NOT connect to fences or walls on any version
        for gourd in [block::PUMPKIN, block::LIT_PUMPKIN, block::MELON_BLOCK] {
            let mut gw = MapWorld::new();
            gw.set(0, 64, 0, BlockState::new(block::FENCE, 0));
            gw.set(1, 64, 0, BlockState::new(gourd, 0));
            for proto in [47, 393] {
                assert_eq!(
                    boxes_in_world(&gw, BlockPos::new(0, 64, 0), proto).as_slice(),
                    &[Aabb::new(0.375, 64.0, 0.375, 0.625, 65.5, 0.625)],
                    "fence must not connect to gourd block {gourd} at proto {proto}"
                );
            }
            gw.set(0, 64, 0, BlockState::new(block::COBBLESTONE_WALL, 0));
            for proto in [47, 393] {
                assert_eq!(
                    boxes_in_world(&gw, BlockPos::new(0, 64, 0), proto).as_slice(),
                    &[Aabb::new(0.25, 64.0, 0.25, 0.75, 65.5, 0.75)],
                    "wall must not connect to gourd block {gourd} at proto {proto}"
                );
            }
        }
    }

    #[test]
    fn glass_pane_and_bars_cobble_wall_connection_version_split() {
        for pane_id in [block::GLASS_PANE, block::STAINED_GLASS_PANE, block::IRON_BARS] {
            let mut world = MapWorld::new();
            world.set(0, 64, 0, BlockState::new(pane_id, 0));
            world.set(1, 64, 0, BlockState::new(block::COBBLESTONE_WALL, 0));

            // 1.8.9 (proto 47): pane/bars do NOT connect to cobblestone wall -> isolated `+` cross!
            assert_eq!(
                boxes_in_world(&world, BlockPos::new(0, 64, 0), 47).as_slice(),
                &[
                    Aabb::new(0.4375, 64.0, 0.0, 0.5625, 65.0, 1.0),
                    Aabb::new(0.0, 64.0, 0.4375, 1.0, 65.0, 0.5625),
                ],
                "block {pane_id} must NOT connect to cobble wall on 1.8.9"
            );

            // 1.9+ (proto 107, 393, 769): pane/bars DO connect East to cobblestone wall!
            for proto in [107, 393, 769] {
                assert_eq!(
                    boxes_in_world(&world, BlockPos::new(0, 64, 0), proto).as_slice(),
                    &[Aabb::new(0.4375, 64.0, 0.4375, 1.0, 65.0, 0.5625)],
                    "block {pane_id} must connect East to cobble wall at proto {proto}"
                );
            }
        }
    }

    #[test]
    fn double_chest_facing_and_perpendicular_rules_1_13_plus() {
        // 1. Perpendicular facings side-by-side: (0,64,0) facing North (meta=2), (1,64,0) facing East (meta=5)
        let mut perp = MapWorld::new();
        perp.set(0, 64, 0, BlockState::new(block::CHEST, 2));
        perp.set(1, 64, 0, BlockState::new(block::CHEST, 5));
        for proto in [393, 769] {
            assert_eq!(
                boxes_in_world(&perp, BlockPos::new(0, 64, 0), proto).as_slice(),
                &[Aabb::new(0.0625, 64.0, 0.0625, 0.9375, 64.875, 0.9375)],
                "perpendicular chest A must NOT merge at proto {proto}"
            );
            assert_eq!(
                boxes_in_world(&perp, BlockPos::new(1, 64, 0), proto).as_slice(),
                &[Aabb::new(1.0625, 64.0, 0.0625, 1.9375, 64.875, 0.9375)],
                "perpendicular chest B must NOT merge at proto {proto}"
            );
        }

        // 2. Front-to-back same facing (North, meta=2) along N/S axis -> NOT perpendicular to facing -> no merge on 1.13+!
        let mut front_back = MapWorld::new();
        front_back.set(0, 64, 0, BlockState::new(block::CHEST, 2));
        front_back.set(0, 64, 1, BlockState::new(block::CHEST, 2));
        for proto in [393, 769] {
            assert_eq!(
                boxes_in_world(&front_back, BlockPos::new(0, 64, 0), proto).as_slice(),
                &[Aabb::new(0.0625, 64.0, 0.0625, 0.9375, 64.875, 0.9375)]
            );
            assert_eq!(
                boxes_in_world(&front_back, BlockPos::new(0, 64, 1), proto).as_slice(),
                &[Aabb::new(0.0625, 64.0, 1.0625, 0.9375, 64.875, 1.9375)]
            );
        }

        // 3. Same-facing parallel chests merge cleanly along the axis perpendicular to their facing:
        //    - North-facing (meta=2) side-by-side along East/West
        let mut ew_pair = MapWorld::new();
        ew_pair.set(0, 64, 0, BlockState::new(block::CHEST, 2));
        ew_pair.set(1, 64, 0, BlockState::new(block::CHEST, 2));
        for proto in [47, 393, 769] {
            assert_eq!(
                boxes_in_world(&ew_pair, BlockPos::new(0, 64, 0), proto).as_slice(),
                &[Aabb::new(0.0625, 64.0, 0.0625, 1.0, 64.875, 0.9375)]
            );
            assert_eq!(
                boxes_in_world(&ew_pair, BlockPos::new(1, 64, 0), proto).as_slice(),
                &[Aabb::new(1.0, 64.0, 0.0625, 1.9375, 64.875, 0.9375)]
            );
        }

        //    - East-facing (meta=5) Trapped Chests side-by-side along North/South
        let mut ns_pair = MapWorld::new();
        ns_pair.set(0, 64, 0, BlockState::new(block::TRAPPED_CHEST, 5));
        ns_pair.set(0, 64, 1, BlockState::new(block::TRAPPED_CHEST, 5));
        for proto in [47, 393, 769] {
            assert_eq!(
                boxes_in_world(&ns_pair, BlockPos::new(0, 64, 0), proto).as_slice(),
                &[Aabb::new(0.0625, 64.0, 0.0625, 0.9375, 64.875, 1.0)]
            );
            assert_eq!(
                boxes_in_world(&ns_pair, BlockPos::new(0, 64, 1), proto).as_slice(),
                &[Aabb::new(0.0625, 64.0, 1.0, 0.9375, 64.875, 1.9375)]
            );
        }
    }

    #[test]
    fn eight_layer_snow_collision_height_version_split() {
        // 8-layer snow (meta = 7): 0.875 on 1.8.9–1.12.2 (`protocol < 393`), 1.0 on 1.13+ (`protocol >= 393`)
        for proto in [47, 107, 340] {
            assert_eq!(
                boxes_for(BlockState::new(block::SNOW_LAYER, 7), proto).as_slice(),
                &[Aabb::new(0.0, 0.0, 0.0, 1.0, 0.875, 1.0)],
                "8-layer snow must be 0.875 tall at proto {proto}"
            );
        }
        for proto in [393, 769] {
            assert_eq!(
                boxes_for(BlockState::new(block::SNOW_LAYER, 7), proto).as_slice(),
                &[Aabb::new(0.0, 0.0, 0.0, 1.0, 1.0, 1.0)],
                "8-layer snow must be 1.0 tall at proto {proto}"
            );
        }
        // 7-layer snow (meta = 6) remains 0.75 across all versions
        for proto in [47, 393, 769] {
            assert_eq!(
                boxes_for(BlockState::new(block::SNOW_LAYER, 6), proto).as_slice(),
                &[Aabb::new(0.0, 0.0, 0.0, 1.0, 0.75, 1.0)]
            );
        }
    }

    #[test]
    fn ladder_collision_boxes_versioned_and_occlusion_passthrough() {
        let pos = BlockPos::new(1, 64, 2);

        for (proto, t) in [(47, 0.125), (107, 0.1875)] {
            let cases = [
                (2u8, Aabb::new(1.0, 64.0, 2.0 + (1.0 - t), 2.0, 65.0, 3.0)),
                (3u8, Aabb::new(1.0, 64.0, 2.0, 2.0, 65.0, 2.0 + t)),
                (4u8, Aabb::new(1.0 + (1.0 - t), 64.0, 2.0, 2.0, 65.0, 3.0)),
                (5u8, Aabb::new(1.0, 64.0, 2.0, 1.0 + t, 65.0, 3.0)),
            ];
            for (facing, expected) in cases {
                let state = BlockState::new(block::LADDER, facing);

                // for_occlusion == false: exact thin wall-mounted collision box
                let mut col = BoxList::new();
                push_block_collision_boxes(pos, state, proto, |_| BlockState::AIR, &mut col);
                assert_eq!(
                    col.as_slice(),
                    &[expected],
                    "ladder facing={facing} proto={proto} collision box mismatch"
                );
                assert_eq!(col.as_slice()[0], ladder_raycast_box(pos, state, proto));

                // for_occlusion == true: 0 boxes so LOS/melee/bed rays pass through open ladders
                let mut occ = BoxList::new();
                emit_block_boxes(pos, state, proto, true, &|_| BlockState::AIR, &mut |b| {
                    occ.push(b);
                });
                assert!(
                    occ.is_empty(),
                    "ladder facing={facing} proto={proto} must emit 0 occlusion boxes"
                );
            }
        }

        // End-to-end 3D raycast occlusion: ray passing directly through a ladder's solid strip is NOT blocked
        let mut world = MapWorld::new();
        world.set(1, 64, 0, BlockState::new(block::LADDER, 5)); // West wall strip x=[1.0..1.1875]
        for proto in [47, 107, 769] {
            assert!(!segment_blocked_by_3d_boxes(
                (0.5, 64.5, 0.5),
                (2.5, 64.5, 0.5),
                None,
                &world,
                "world",
                proto,
            ));
        }

        // collect_collision_boxes emits the ladder collision box from cache with 0 fallback calls
        let cache = LocalWorldCache::sample(&world, "world", Aabb::new(1.0, 64.0, 0.0, 2.0, 65.0, 1.0));
        let mut out = BoxList::new();
        collect_collision_boxes(
            &cache,
            Aabb::new(1.0, 64.0, 0.0, 1.1, 65.0, 1.0),
            107,
            &mut out,
        );
        assert_eq!(
            out.as_slice(),
            &[Aabb::new(1.0, 64.0, 0.0, 1.1875, 65.0, 1.0)]
        );
    }

    #[test]
    fn raycast_world_cache_sample_bounds_exact_and_clamped() {
        assert_eq!(std::mem::size_of::<BlockState>(), 2);
        assert_eq!(RAYCAST_WORLD_CACHE_CAP, 1536);

        let mut world = MapWorld::new();
        world.set(-2, 60, -2, BlockState::new(block::STONE, 0));
        world.set(9, 67, 9, BlockState::new(block::OBSIDIAN, 0));
        world.set(4, 64, 4, BlockState::new(block::OAK_STAIRS, 0));
        world.set_chunk_loaded(-1, -1, false);
        world.set_chunk_loaded(0, 0, true);

        // Exact 12x8x12 = 1152 <= 1536 span in ONE sample_box call + ZERO get_block calls!
        let cache = RaycastWorldCache::sample_bounds(&world, "world", -2, 60, -2, 9, 67, 9);
        assert_eq!(world.sample_box_calls.load(Ordering::Relaxed), 1);
        assert_eq!(world.get_calls.load(Ordering::Relaxed), 0);
        assert_eq!(cache.min_pos(), BlockPos::new(-2, 60, -2));
        assert_eq!(cache.dims(), (12, 8, 12));
        assert_eq!(
            cache.get(BlockPos::new(-2, 60, -2)),
            Some(BlockState::new(block::STONE, 0))
        );
        assert_eq!(
            cache.get(BlockPos::new(9, 67, 9)),
            Some(BlockState::new(block::OBSIDIAN, 0))
        );
        assert_eq!(
            cache.get(BlockPos::new(4, 64, 4)),
            Some(BlockState::new(block::OAK_STAIRS, 0))
        );
        assert_eq!(cache.get(BlockPos::new(10, 64, 4)), None);
        assert!(!cache.is_all_loaded());
        assert!(!cache.is_pos_loaded(BlockPos::new(-2, 60, -2)));
        assert!(cache.is_pos_loaded(BlockPos::new(4, 64, 4)));

        // Reversed min/max inputs normalize cleanly
        let rev = RaycastWorldCache::sample_bounds(&world, "world", 9, 67, 9, -2, 60, -2);
        assert_eq!(rev.min_pos(), BlockPos::new(-2, 60, -2));
        assert_eq!(rev.dims(), (12, 8, 12));

        // Oversized span (51x21x51 > 1536) clamps & centers gracefully to <= 1536 in 1 sample_box call
        let prev_samples = world.sample_box_calls.load(Ordering::Relaxed);
        let clamped = RaycastWorldCache::sample_bounds(&world, "world", 0, 60, 0, 50, 80, 50);
        assert_eq!(
            world.sample_box_calls.load(Ordering::Relaxed),
            prev_samples + 1
        );
        let (dx, dy, dz) = clamped.dims();
        assert!(dx * dy * dz <= RAYCAST_WORLD_CACHE_CAP);
        assert!(dx > 0 && dy > 0 && dz > 0);
        // Center point (25, 70, 25) must be contained inside the centered window
        assert!(clamped.contains(BlockPos::new(25, 70, 25)));

        // Flat oversized span (200x4x4 = 3200 > 1536) preserves narrow Y/Z axes (4x4) and clamps X to 96
        let flat = RaycastWorldCache::sample_bounds(&world, "world", 0, 60, 0, 199, 63, 3);
        assert_eq!(flat.dims(), (96, 4, 4));
        assert!(flat.contains(BlockPos::new(100, 61, 2)));

        // Out-of-world-border coordinates return empty cache safely
        let oob = RaycastWorldCache::sample_bounds(
            &world,
            "world",
            i32::MIN,
            0,
            0,
            i32::MAX,
            10,
            10,
        );
        assert!(oob.is_empty());
    }

    #[test]
    fn overlay_cache_lookup_and_exempt_block_overlay_lookup() {
        struct ServerLoadedWorld {
            inner: MapWorld,
            server_loaded_override: bool,
        }

        impl BlockLookup for ServerLoadedWorld {
            fn get_block(&self, world: &str, pos: BlockPos) -> BlockState {
                self.inner.get_block(world, pos)
            }

            fn is_chunk_loaded(&self, world: &str, pos: BlockPos) -> bool {
                self.inner.is_chunk_loaded(world, pos)
            }

            fn is_chunk_server_loaded(&self, _world: &str, _pos: BlockPos) -> bool {
                self.server_loaded_override
            }

            fn sample_box(
                &self,
                world: &str,
                min_x: i32,
                min_y: i32,
                min_z: i32,
                dx: usize,
                dy: usize,
                dz: usize,
                out: &mut [BlockState],
            ) {
                self.inner
                    .sample_box(world, min_x, min_y, min_z, dx, dy, dz, out);
            }
        }

        let mut map = MapWorld::new();
        map.set(1, 64, 0, BlockState::new(block::STONE, 0));
        map.set(2, 64, 0, BlockState::new(block::GLASS, 0));
        map.set(3, 64, 0, BlockState::new(block::BED, 0));
        map.set(50, 64, 50, BlockState::new(block::OBSIDIAN, 0));
        map.set_chunk_loaded(0, 0, true);
        map.set_chunk_loaded(-1, 0, false);
        map.set_chunk_loaded(3, 3, false);

        let world = ServerLoadedWorld {
            inner: map,
            server_loaded_override: true,
        };

        let cache = RaycastWorldCache::sample_bounds(&world, "world", -2, 63, -2, 5, 66, 5);
        assert_eq!(world.inner.sample_box_calls.load(Ordering::Relaxed), 1);
        assert_eq!(world.inner.get_calls.load(Ordering::Relaxed), 0);

        let overlay = OverlayCacheLookup {
            cache: &cache,
            fallback: &world,
        };

        // In-bounds lookups hit cache with ZERO fallback get_block calls!
        assert_eq!(
            overlay.get_block("world", BlockPos::new(1, 64, 0)),
            BlockState::new(block::STONE, 0)
        );
        assert_eq!(
            overlay.get_block("world", BlockPos::new(2, 64, 0)),
            BlockState::new(block::GLASS, 0)
        );
        assert_eq!(world.inner.get_calls.load(Ordering::Relaxed), 0);

        // In-bounds chunk-loaded queries use cached per-chunk flags; server-loaded delegates to fallback
        assert!(overlay.is_chunk_loaded("world", BlockPos::new(1, 64, 0)));
        assert!(!overlay.is_chunk_loaded("world", BlockPos::new(-1, 64, 0)));
        assert!(overlay.is_chunk_server_loaded("world", BlockPos::new(-1, 64, 0)));

        // Out-of-bounds lookups fall back cleanly to `fallback`
        assert_eq!(
            overlay.get_block("world", BlockPos::new(50, 64, 50)),
            BlockState::new(block::OBSIDIAN, 0)
        );
        assert_eq!(world.inner.get_calls.load(Ordering::Relaxed), 1);
        assert!(!overlay.is_chunk_loaded("world", BlockPos::new(50, 64, 50)));

        // ExemptBlockOverlayLookup layered directly over &RaycastWorldCache (0 fallback calls!)
        let exempt_cells = [BlockPos::new(1, 64, 0), BlockPos::new(2, 64, 0)];
        let exempt_over_cache = ExemptBlockOverlayLookup {
            inner: &cache,
            exempt: &exempt_cells,
        };
        assert_eq!(
            exempt_over_cache.get_block("world", BlockPos::new(1, 64, 0)),
            BlockState::AIR
        );
        assert_eq!(
            exempt_over_cache.get_block("world", BlockPos::new(3, 64, 0)),
            BlockState::new(block::BED, 0)
        );
        assert!(exempt_over_cache.is_chunk_loaded("world", BlockPos::new(1, 64, 0)));
        assert!(!exempt_over_cache.is_chunk_loaded("world", BlockPos::new(-1, 64, 0)));

        // Raycast is blocked over raw cache, but clears over ExemptBlockOverlayLookup with 0 extra world calls
        let calls_before = world.inner.get_calls.load(Ordering::Relaxed);
        assert!(segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.5),
            (3.5, 64.5, 0.5),
            Some(BlockPos::new(3, 64, 0)),
            &cache,
            "world",
            47,
        ));
        assert!(!segment_blocked_by_3d_boxes(
            (0.5, 64.5, 0.5),
            (3.5, 64.5, 0.5),
            Some(BlockPos::new(3, 64, 0)),
            &exempt_over_cache,
            "world",
            47,
        ));
        assert_eq!(world.inner.get_calls.load(Ordering::Relaxed), calls_before);

        // ExemptBlockOverlayLookup also works over unsized `&dyn BlockLookup`
        let dyn_inner: &dyn BlockLookup = &overlay;
        let exempt_over_dyn = ExemptBlockOverlayLookup {
            inner: dyn_inner,
            exempt: &[BlockPos::new(1, 64, 0)],
        };
        assert_eq!(
            exempt_over_dyn.get_block("world", BlockPos::new(1, 64, 0)),
            BlockState::AIR
        );
        assert_eq!(
            exempt_over_dyn.get_block("world", BlockPos::new(2, 64, 0)),
            BlockState::new(block::GLASS, 0)
        );
        assert_eq!(world.inner.get_calls.load(Ordering::Relaxed), calls_before);
    }
}
