//! Deterministic Minecraft 1.8.9 world generators (flat, void, and seeded terrain).

use crate::block;
use crate::chunk::Chunk;
use a05777mc_types::{BlockState, ChunkPos, Location};
use std::sync::Arc;

/// Sea level Y coordinate used by [`TerrainGenerator`].
pub const SEA_LEVEL: i32 = 62;

/// Trait implemented by deterministic world chunk generators.
pub trait WorldGenerator: Send + Sync {
    /// Generates a complete [`Chunk`] at `pos` with lighting computed and `dirty = false`.
    fn generate_chunk(&self, pos: ChunkPos) -> Chunk;

    /// Returns the MC 1.8.9 level type string (`"flat"`, `"default"`, etc.).
    fn level_type(&self) -> &'static str;

    /// Returns the default world spawn [`Location`].
    fn spawn_location(&self) -> Location;

    /// Returns `true` if this generator always produces empty all-air void chunks with default
    /// biomes (`Chunk::new(pos)`), allowing read-only world queries and chunk streaming to avoid
    /// allocating and caching empty [`Chunk`] structs in memory.
    fn is_empty_void(&self) -> bool {
        false
    }
}

/// Classic superflat generator: bedrock (`y=0`), 2 dirt (`y=1..=2`), grass (`y=3`).
#[derive(Clone, Debug, Default)]
pub struct FlatGenerator {
    pub generate_structures: bool,
}

impl FlatGenerator {
    pub const fn new() -> Self {
        Self {
            generate_structures: false,
        }
    }

    /// Creates a new [`FlatGenerator`], optionally enabling deterministic surface structures.
    pub const fn with_structures(generate_structures: bool) -> Self {
        Self {
            generate_structures,
        }
    }
}

impl WorldGenerator for FlatGenerator {
    fn generate_chunk(&self, pos: ChunkPos) -> Chunk {
        let mut chunk = Chunk::new(pos);
        let bedrock = BlockState::new(block::BEDROCK, 0);
        let dirt = BlockState::new(block::DIRT, 0);
        let grass = BlockState::new(block::GRASS, 0);

        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(x, 0, z, bedrock);
                chunk.set_block(x, 1, z, dirt);
                chunk.set_block(x, 2, z, dirt);
                chunk.set_block(x, 3, z, grass);
            }
        }

        if self.generate_structures && !is_spawn_protected_chunk(pos) {
            let h = hash_coords(0x7056_1a2b_3c4d_5e6f_u64 as i64, pos.x as i64, pos.z as i64);
            if h.is_multiple_of(24) {
                if ((h / 24) & 1) == 0 {
                    place_village_cottage(&mut chunk, 4, None);
                } else {
                    place_village_well(&mut chunk, 4, None);
                }
            }
        }

        chunk.recalculate_skylight();
        chunk.dirty = false;
        chunk
    }

    fn level_type(&self) -> &'static str {
        "flat"
    }

    fn spawn_location(&self) -> Location {
        Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true)
    }
}

/// Empty void generator with a 3x3 stone spawn platform at `y = 63` (`x, z in -1..=1`).
#[derive(Clone, Debug, Default)]
pub struct VoidGenerator;

impl VoidGenerator {
    pub const fn new() -> Self {
        Self
    }
}

impl WorldGenerator for VoidGenerator {
    fn generate_chunk(&self, pos: ChunkPos) -> Chunk {
        let mut chunk = Chunk::new(pos);
        let stone = BlockState::new(block::STONE, 0);
        let origin_x = (pos.x as i64) * 16;
        let origin_z = (pos.z as i64) * 16;

        for lx in 0..16 {
            let wx = origin_x + lx as i64;
            if !(-1..=1).contains(&wx) {
                continue;
            }
            for lz in 0..16 {
                let wz = origin_z + lz as i64;
                if (-1..=1).contains(&wz) {
                    chunk.set_block(lx, 63, lz, stone);
                }
            }
        }

        chunk.recalculate_skylight();
        chunk.dirty = false;
        chunk
    }

    fn level_type(&self) -> &'static str {
        "default"
    }

    fn spawn_location(&self) -> Location {
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true)
    }
}

/// Pure empty-air generator (ideal fallback for pre-built Anvil arena/hub maps).
#[derive(Clone, Debug, Default)]
pub struct EmptyGenerator;

impl EmptyGenerator {
    pub const fn new() -> Self {
        Self
    }
}

impl WorldGenerator for EmptyGenerator {
    fn generate_chunk(&self, pos: ChunkPos) -> Chunk {
        Chunk::new(pos)
    }

    fn level_type(&self) -> &'static str {
        "default"
    }

    fn spawn_location(&self) -> Location {
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
    }

    fn is_empty_void(&self) -> bool {
        true
    }
}

/// Seeded deterministic terrain generator with rolling hills, sea level water,
/// sand beaches, grass/dirt/stone/bedrock layers, oak trees, and optional structures.
#[derive(Clone, Debug)]
pub struct TerrainGenerator {
    pub seed: i64,
    pub generate_structures: bool,
}

impl TerrainGenerator {
    /// Creates a new [`TerrainGenerator`] using `seed` with structure generation disabled.
    pub const fn new(seed: i64) -> Self {
        Self {
            seed,
            generate_structures: false,
        }
    }

    /// Creates a new [`TerrainGenerator`] using `seed`, optionally enabling deterministic
    /// surface and underground structure generation.
    pub const fn with_structures(seed: i64, generate_structures: bool) -> Self {
        Self {
            seed,
            generate_structures,
        }
    }

    /// Computes the deterministic terrain surface Y coordinate at world `(wx, wz)`.
    pub fn surface_height(&self, wx: i32, wz: i32) -> i32 {
        self.surface_height_i64(wx as i64, wz as i64)
    }

    fn surface_height_i64(&self, wx: i64, wz: i64) -> i32 {
        let continent = fbm_2d(self.seed, wx as f64 / 96.0, wz as f64 / 96.0, 3);
        let hills = fbm_2d(
            self.seed.wrapping_add(1_013_904_223),
            wx as f64 / 36.0,
            wz as f64 / 36.0,
            4,
        );
        let detail = fbm_2d(
            self.seed.wrapping_add(1_664_525),
            wx as f64 / 12.0,
            wz as f64 / 12.0,
            2,
        );

        let height = 65.0 + continent * 18.0 + hills * 12.0 + detail * 3.0;
        (height.round() as i32).clamp(8, 200)
    }

    fn should_place_oak_tree(&self, wx: i64, wz: i64, surface_y: i32) -> bool {
        if !(SEA_LEVEL + 2..=110).contains(&surface_y) {
            return false;
        }
        // Keep spawn clear of trunks (range check avoids i32::MIN.abs() overflow).
        if (-1..=1).contains(&wx) && (-1..=1).contains(&wz) {
            return false;
        }
        let h = hash_coords(self.seed ^ 0x517c_c1b7_2722_0a95, wx, wz);
        // ~1.5% base chance, suppressed if a neighbor in +/-2 also won.
        if (h % 1000) >= 15 {
            return false;
        }
        for dx in -2i64..=2 {
            for dz in -2i64..=2 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                let nh = hash_coords(
                    self.seed ^ 0x517c_c1b7_2722_0a95,
                    wx.wrapping_add(dx),
                    wz.wrapping_add(dz),
                );
                if (nh % 1000) < 15 && nh < h {
                    return false;
                }
            }
        }
        true
    }
}

impl WorldGenerator for TerrainGenerator {
    fn generate_chunk(&self, pos: ChunkPos) -> Chunk {
        let mut chunk = Chunk::new(pos);
        let origin_x = (pos.x as i64) * 16;
        let origin_z = (pos.z as i64) * 16;

        let bedrock = BlockState::new(block::BEDROCK, 0);
        let stone = BlockState::new(block::STONE, 0);
        let dirt = BlockState::new(block::DIRT, 0);
        let grass = BlockState::new(block::GRASS, 0);
        let sand = BlockState::new(block::SAND, 0);
        let water = BlockState::new(block::WATER, 0);

        let mut heights = [[0i32; 16]; 16];

        for (lx, row) in heights.iter_mut().enumerate() {
            let wx = origin_x + lx as i64;
            for (lz, cell) in row.iter_mut().enumerate() {
                let wz = origin_z + lz as i64;
                let surface = self.surface_height_i64(wx, wz);
                *cell = surface;

                // Biome: Plains (1) inland, Beach (16) near sea level, Ocean (0) underwater.
                let biome = if surface < SEA_LEVEL - 1 {
                    0
                } else if surface <= SEA_LEVEL + 1 {
                    16
                } else {
                    1
                };
                chunk.biomes[lz * 16 + lx] = biome;

                chunk.set_block(lx, 0, lz, bedrock);

                let is_beach_or_underwater = surface <= SEA_LEVEL + 1;
                for y in 1..=surface as usize {
                    let state = if y == surface as usize {
                        if is_beach_or_underwater {
                            sand
                        } else {
                            grass
                        }
                    } else if y + 3 >= surface as usize {
                        if is_beach_or_underwater {
                            sand
                        } else {
                            dirt
                        }
                    } else {
                        stone
                    };
                    chunk.set_block(lx, y, lz, state);
                }

                if surface < SEA_LEVEL {
                    for y in (surface + 1) as usize..=SEA_LEVEL as usize {
                        chunk.set_block(lx, y, lz, water);
                    }
                }
            }
        }

        // Decide optional surface structure before oak trees so foliage never clips into
        // cottages or wells.
        let surface_structure = if self.generate_structures && !is_spawn_protected_chunk(pos) {
            select_terrain_surface_structure(self.seed, pos, &heights)
        } else {
            None
        };

        // Place oak trees inside [2..14) so foliage stays cleanly within the chunk.
        if surface_structure.is_none() {
            let oak_log = BlockState::new(block::LOG, 0);
            let oak_leaves = BlockState::new(block::LEAVES, 0);

            for (lx, row) in heights.iter().enumerate().take(14).skip(2) {
                let wx = origin_x + lx as i64;
                for (lz, &surface) in row.iter().enumerate().take(14).skip(2) {
                    let wz = origin_z + lz as i64;
                    if self.should_place_oak_tree(wx, wz, surface) {
                        let h = hash_coords(self.seed ^ (0x9e37_79b9_7f4a_7c15_u64 as i64), wx, wz);
                        let trunk_height = 4 + (h % 3) as usize; // 4..=6
                        let base_y = (surface + 1) as usize;
                        if base_y + trunk_height + 2 >= 256 {
                            continue;
                        }

                        // Canopy layers
                        let top_y = base_y + trunk_height;
                        for dy in -2isize..=1 {
                            let cy = (top_y as isize + dy) as usize;
                            let radius: isize = if dy >= 0 { 1 } else { 2 };
                            for dx in -radius..=radius {
                                for dz in -radius..=radius {
                                    // Skip corners on outer layers for classic oak shape.
                                    if dx.abs() == radius
                                        && dz.abs() == radius
                                        && (dy == 1 || (dx + dz) % 2 == 0)
                                    {
                                        continue;
                                    }
                                    let tx = (lx as isize + dx) as usize;
                                    let tz = (lz as isize + dz) as usize;
                                    if chunk.get_block(tx, cy, tz).is_air() {
                                        let _ = chunk.set_block_raw(tx, cy, tz, oak_leaves);
                                    }
                                }
                            }
                        }

                        // Trunk
                        for dy in 0..trunk_height {
                            let _ = chunk.set_block_raw(lx, base_y + dy, lz, oak_log);
                        }
                    }
                }
            }
        }

        if let Some((kind, floor_y)) = surface_structure {
            match kind {
                SurfaceStructureKind::VillageCottage => {
                    place_village_cottage(&mut chunk, floor_y, Some(&heights));
                }
                SurfaceStructureKind::VillageWell => {
                    place_village_well(&mut chunk, floor_y, Some(&heights));
                }
            }
        }

        if self.generate_structures && !is_spawn_protected_chunk(pos) {
            let ug_h = hash_coords(
                self.seed ^ (0x1319_8a2e_0370_7344_u64 as i64),
                pos.x as i64,
                pos.z as i64,
            );
            if ug_h.is_multiple_of(28) {
                let (min_h, _) = footprint_height_bounds(&heights, 4..=10, 4..=10);
                if min_h >= 22 {
                    place_dungeon_chamber(&mut chunk);
                }
            }
        }

        chunk.recalculate_skylight();
        chunk.dirty = false;
        chunk
    }

    fn level_type(&self) -> &'static str {
        "default"
    }

    fn spawn_location(&self) -> Location {
        let raw_surface = self.surface_height(0, 0);
        let surface = raw_surface.max(SEA_LEVEL);
        let on_ground = raw_surface >= SEA_LEVEL;
        Location::new(0.5, (surface + 1) as f64, 0.5, 0.0, 0.0, on_ground)
    }
}

/// Creates a world generator by name (`"flat"`, `"void"`, `"empty"`, or `"default"` / terrain)
/// with structure generation disabled.
pub fn create_generator(name: &str, seed: i64) -> Arc<dyn WorldGenerator> {
    create_generator_with_structures(name, seed, false)
}

/// Creates a world generator by name (`"flat"`, `"void"`, `"empty"`, or `"default"` / terrain),
/// optionally enabling deterministic structure generation for supported generators.
pub fn create_generator_with_structures(
    name: &str,
    seed: i64,
    generate_structures: bool,
) -> Arc<dyn WorldGenerator> {
    match name.trim().to_ascii_lowercase().as_str() {
        "flat" | "superflat" => Arc::new(FlatGenerator::with_structures(generate_structures)),
        "empty" => Arc::new(EmptyGenerator::new()),
        "void" => Arc::new(VoidGenerator::new()),
        _ => Arc::new(TerrainGenerator::with_structures(seed, generate_structures)),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SurfaceStructureKind {
    VillageCottage,
    VillageWell,
}

#[inline]
fn is_spawn_protected_chunk(pos: ChunkPos) -> bool {
    (-1..=1).contains(&pos.x) && (-1..=1).contains(&pos.z)
}

fn footprint_height_bounds(
    heights: &[[i32; 16]; 16],
    x_range: std::ops::RangeInclusive<usize>,
    z_range: std::ops::RangeInclusive<usize>,
) -> (i32, i32) {
    let mut min_h = i32::MAX;
    let mut max_h = i32::MIN;
    for row in heights
        .iter()
        .take(*x_range.end() + 1)
        .skip(*x_range.start())
    {
        for &h in row.iter().take(*z_range.end() + 1).skip(*z_range.start()) {
            min_h = min_h.min(h);
            max_h = max_h.max(h);
        }
    }
    (min_h, max_h)
}

fn select_terrain_surface_structure(
    seed: i64,
    pos: ChunkPos,
    heights: &[[i32; 16]; 16],
) -> Option<(SurfaceStructureKind, usize)> {
    let surf_h = hash_coords(
        seed ^ (0x243f_6a88_85a3_08d3_u64 as i64),
        pos.x as i64,
        pos.z as i64,
    );
    if !surf_h.is_multiple_of(20) {
        return None;
    }

    let kind = if ((surf_h / 20) & 1) == 0 {
        SurfaceStructureKind::VillageCottage
    } else {
        SurfaceStructureKind::VillageWell
    };

    let (x_range, z_range) = match kind {
        SurfaceStructureKind::VillageCottage => (4..=10, 4..=10),
        SurfaceStructureKind::VillageWell => (5..=9, 5..=9),
    };

    let center_surface = heights[7][7];
    if center_surface <= SEA_LEVEL + 2 {
        return None;
    }
    let (min_h, max_h) = footprint_height_bounds(heights, x_range, z_range);
    if min_h <= SEA_LEVEL || max_h - min_h > 3 || max_h > 240 {
        return None;
    }

    Some((kind, max_h as usize))
}

/// Places a self-contained `7x7` village cottage inside `lx in 4..=10, lz in 4..=10`.
fn place_village_cottage(
    chunk: &mut Chunk,
    floor_y: usize,
    terrain_heights: Option<&[[i32; 16]; 16]>,
) {
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let oak_log = BlockState::new(block::LOG, 0);
    let oak_planks = BlockState::new(block::PLANKS, 0);
    let glass_pane = BlockState::new(block::GLASS_PANE, 0);
    let crafting_table = BlockState::new(block::CRAFTING_TABLE, 0);
    let furnace = BlockState::new(block::FURNACE, 2);
    let torch = BlockState::new(block::TORCH, 5);

    // 7x7 cobblestone foundation leveled down to solid terrain when terrain heights are provided.
    for lx in 4..=10 {
        for lz in 4..=10 {
            let start_y = match terrain_heights {
                Some(heights) => heights[lx][lz].clamp(1, floor_y as i32) as usize,
                None => floor_y,
            };
            for y in start_y..=floor_y {
                let _ = chunk.set_block_raw(lx, y, lz, cobble);
            }
            for y in (floor_y + 1)..=(floor_y + 6) {
                let _ = chunk.set_block_raw(lx, y, lz, BlockState::AIR);
            }
        }
    }

    // Walls (3 blocks tall): oak log corners, oak plank walls.
    for y in (floor_y + 1)..=(floor_y + 3) {
        for lx in 4..=10 {
            for lz in 4..=10 {
                let on_x = lx == 4 || lx == 10;
                let on_z = lz == 4 || lz == 10;
                if on_x && on_z {
                    let _ = chunk.set_block_raw(lx, y, lz, oak_log);
                } else if on_x || on_z {
                    let _ = chunk.set_block_raw(lx, y, lz, oak_planks);
                }
            }
        }
    }

    // Glass pane windows at y = floor_y + 2.
    let window_y = floor_y + 2;
    let _ = chunk.set_block_raw(4, window_y, 7, glass_pane);
    let _ = chunk.set_block_raw(10, window_y, 7, glass_pane);
    let _ = chunk.set_block_raw(7, window_y, 4, glass_pane);
    let _ = chunk.set_block_raw(5, window_y, 10, glass_pane);
    let _ = chunk.set_block_raw(9, window_y, 10, glass_pane);

    // 2-high south doorway at lx = 7, lz = 10.
    let _ = chunk.set_block_raw(7, floor_y + 1, 10, BlockState::AIR);
    let _ = chunk.set_block_raw(7, floor_y + 2, 10, BlockState::AIR);

    // Pitched / rimmed oak plank roof (3 layers, vaulted interior).
    for lx in 4..=10 {
        for lz in 4..=10 {
            if lx == 4 || lx == 10 || lz == 4 || lz == 10 {
                let _ = chunk.set_block_raw(lx, floor_y + 4, lz, oak_planks);
            }
        }
    }
    for lx in 5..=9 {
        for lz in 5..=9 {
            if lx == 5 || lx == 9 || lz == 5 || lz == 9 {
                let _ = chunk.set_block_raw(lx, floor_y + 5, lz, oak_planks);
            }
        }
    }
    for lx in 6..=8 {
        for lz in 6..=8 {
            let _ = chunk.set_block_raw(lx, floor_y + 6, lz, oak_planks);
        }
    }

    // Interior furnishings on the cobblestone floor.
    let _ = chunk.set_block_raw(5, floor_y + 1, 5, crafting_table);
    let _ = chunk.set_block_raw(6, floor_y + 1, 9, furnace);
    let _ = chunk.set_block_raw(7, floor_y + 1, 7, torch);
}

/// Places a self-contained `5x5` village well inside `lx in 5..=9, lz in 5..=9`.
fn place_village_well(
    chunk: &mut Chunk,
    base_y: usize,
    terrain_heights: Option<&[[i32; 16]; 16]>,
) {
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let water = BlockState::new(block::WATER, 0);
    let fence = BlockState::new(block::FENCE, 0);

    // 5x5 cobblestone foundation + cleared interior volume.
    for lx in 5..=9 {
        for lz in 5..=9 {
            let start_y = match terrain_heights {
                Some(heights) => heights[lx][lz].clamp(1, base_y as i32) as usize,
                None => base_y,
            };
            for y in start_y..=base_y {
                let _ = chunk.set_block_raw(lx, y, lz, cobble);
            }
            for y in (base_y + 1)..=(base_y + 4) {
                let _ = chunk.set_block_raw(lx, y, lz, BlockState::AIR);
            }
        }
    }

    // Cobblestone basin rim filled with 3x3 water at y = base_y + 1.
    for lx in 5..=9 {
        for lz in 5..=9 {
            let state = if lx == 5 || lx == 9 || lz == 5 || lz == 9 {
                cobble
            } else {
                water
            };
            let _ = chunk.set_block_raw(lx, base_y + 1, lz, state);
        }
    }

    // Four oak fence corner posts (2 blocks tall).
    for y in (base_y + 2)..=(base_y + 3) {
        let _ = chunk.set_block_raw(5, y, 5, fence);
        let _ = chunk.set_block_raw(9, y, 5, fence);
        let _ = chunk.set_block_raw(5, y, 9, fence);
        let _ = chunk.set_block_raw(9, y, 9, fence);
    }

    // 5x5 cobblestone canopy at y = base_y + 4.
    for lx in 5..=9 {
        for lz in 5..=9 {
            let _ = chunk.set_block_raw(lx, base_y + 4, lz, cobble);
        }
    }
}

/// Places a self-contained `7x5x7` underground stone-brick dungeon chamber at `y = 14..=18`,
/// `lx in 4..=10, lz in 4..=10`.
fn place_dungeon_chamber(chunk: &mut Chunk) {
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let mossy_cobble = BlockState::new(block::MOSSY_COBBLESTONE, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let chest = BlockState::new(block::CHEST, 2);
    let torch = BlockState::new(block::TORCH, 5);

    for y in 14usize..=18 {
        for lx in 4usize..=10 {
            for lz in 4usize..=10 {
                let on_boundary =
                    y == 14 || y == 18 || lx == 4 || lx == 10 || lz == 4 || lz == 10;
                let state = if on_boundary {
                    if (lx + y + lz).is_multiple_of(3) {
                        mossy_cobble
                    } else {
                        stone_brick
                    }
                } else {
                    BlockState::AIR
                };
                let _ = chunk.set_block_raw(lx, y, lz, state);
            }
        }
    }

    // Iron bars entrance on the south wall (lx = 7, lz = 10).
    let _ = chunk.set_block_raw(7, 15, 10, iron_bars);
    let _ = chunk.set_block_raw(7, 16, 10, iron_bars);

    // Interior chest, mossy corner pillar, and central torch.
    let _ = chunk.set_block_raw(6, 15, 9, chest);
    for y in 15..=17 {
        let _ = chunk.set_block_raw(9, y, 5, mossy_cobble);
    }
    let _ = chunk.set_block_raw(7, 15, 7, torch);
}

fn hash_coords(seed: i64, x: i64, z: i64) -> u64 {
    let mut h = (seed as u64)
        ^ ((x as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
        ^ ((z as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f));
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

fn value_noise_2d(seed: i64, x: f64, z: f64) -> f64 {
    let ix = x.floor() as i64;
    let iz = z.floor() as i64;
    let fx = x - ix as f64;
    let fz = z - iz as f64;

    // Quintic smoothstep
    let ux = fx * fx * fx * (fx * (fx * 6.0 - 15.0) + 10.0);
    let uz = fz * fz * fz * (fz * (fz * 6.0 - 15.0) + 10.0);

    let corner = |cx: i64, cz: i64| -> f64 {
        let h = hash_coords(seed, cx, cz);
        ((h & 0xFFFF_FFFF) as f64 / u32::MAX as f64) * 2.0 - 1.0
    };

    let n00 = corner(ix, iz);
    let n10 = corner(ix.wrapping_add(1), iz);
    let n01 = corner(ix, iz.wrapping_add(1));
    let n11 = corner(ix.wrapping_add(1), iz.wrapping_add(1));

    let nx0 = n00 + (n10 - n00) * ux;
    let nx1 = n01 + (n11 - n01) * ux;
    nx0 + (nx1 - nx0) * uz
}

fn fbm_2d(seed: i64, x: f64, z: f64, octaves: u32) -> f64 {
    let mut sum = 0.0;
    let mut amp = 1.0;
    let mut freq = 1.0;
    let mut norm = 0.0;
    for oct in 0..octaves {
        let oct_seed = seed.wrapping_add((oct as i64).wrapping_mul(0x5851_f42d_4c95_7f2d));
        sum += value_noise_2d(oct_seed, x * freq, z * freq) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    if norm > 0.0 {
        sum / norm
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::section_index;

    fn block_light_at(chunk: &Chunk, x: usize, y: usize, z: usize) -> u8 {
        let sy = y >> 4;
        let ly = y & 0x0F;
        match &chunk.sections[sy] {
            Some(sec) => sec.block_light.get(section_index(x, ly, z)),
            None => 0,
        }
    }

    fn is_structure_only_block(id: u16) -> bool {
        matches!(
            id,
            block::COBBLESTONE
                | block::PLANKS
                | block::GLASS_PANE
                | block::CRAFTING_TABLE
                | block::FURNACE
                | block::TORCH
                | block::FENCE
                | block::STONE_BRICK
                | block::MOSSY_COBBLESTONE
                | block::IRON_BARS
                | block::CHEST
        )
    }

    #[test]
    fn terrain_generator_without_structures_matches_default_identically() {
        let seed = 1337;
        let g_new = TerrainGenerator::new(seed);
        let g_false = TerrainGenerator::with_structures(seed, false);
        let g_factory = create_generator("default", seed);
        let g_factory_false = create_generator_with_structures("default", seed, false);

        for cx in -4..=4 {
            for cz in -4..=4 {
                let pos = ChunkPos::new(cx, cz);
                let c_new = g_new.generate_chunk(pos);
                let c_false = g_false.generate_chunk(pos);
                let c_factory = g_factory.generate_chunk(pos);
                let c_factory_false = g_factory_false.generate_chunk(pos);
                assert_eq!(c_new, c_false);
                assert_eq!(c_new, c_factory);
                assert_eq!(c_new, c_factory_false);
                assert_eq!(
                    c_new.encode_1_8_9_chunk_data(true, true),
                    c_false.encode_1_8_9_chunk_data(true, true)
                );
            }
        }
    }

    #[test]
    fn terrain_generator_with_structures_generates_cottage_well_dungeon_and_protects_spawn() {
        let seed = 42;
        let plain = TerrainGenerator::new(seed);
        let structured = create_generator_with_structures("default", seed, true);

        // Spawn chunk (0, 0) and surrounding (-1..=1, -1..=1) must remain 100% clear of structures.
        for cx in -1..=1 {
            for cz in -1..=1 {
                let pos = ChunkPos::new(cx, cz);
                assert_eq!(
                    plain.generate_chunk(pos),
                    structured.generate_chunk(pos),
                    "spawn-protected chunk {pos:?} must not contain structures"
                );
            }
        }

        let mut cottages = 0usize;
        let mut wells = 0usize;
        let mut dungeons = 0usize;

        for cx in -20..=20 {
            for cz in -20..=20 {
                let pos = ChunkPos::new(cx, cz);
                let chunk = structured.generate_chunk(pos);
                assert!(!chunk.dirty);

                // Ensure no structure-only block leaks outside lx, lz in 2..=13.
                for y in 0..256 {
                    for lx in 0..16 {
                        for lz in 0..16 {
                            if !(2..=13).contains(&lx) || !(2..=13).contains(&lz) {
                                let bid = chunk.get_block(lx, y, lz).block_id();
                                assert!(
                                    !is_structure_only_block(bid),
                                    "structure block {bid} leaked to edge ({lx}, {y}, {lz}) in {pos:?}"
                                );
                            }
                        }
                    }
                }

                // Check for Village Cottage (crafting table + furnace + torch + planks + glass pane + cobble).
                let mut found_cottage_y = None;
                for y in (SEA_LEVEL as usize)..=245 {
                    if chunk.get_block(5, y, 5) == BlockState::new(block::CRAFTING_TABLE, 0)
                        && chunk.get_block(6, y, 9) == BlockState::new(block::FURNACE, 2)
                        && chunk.get_block(7, y, 7) == BlockState::new(block::TORCH, 5)
                    {
                        found_cottage_y = Some(y);
                        break;
                    }
                }
                if let Some(interior_y) = found_cottage_y {
                    cottages += 1;
                    let floor_y = interior_y - 1;
                    assert_eq!(
                        chunk.get_block(4, floor_y, 4),
                        BlockState::new(block::COBBLESTONE, 0)
                    );
                    assert_eq!(
                        chunk.get_block(4, interior_y, 4),
                        BlockState::new(block::LOG, 0)
                    );
                    assert_eq!(
                        chunk.get_block(5, interior_y, 4),
                        BlockState::new(block::PLANKS, 0)
                    );
                    assert_eq!(
                        chunk.get_block(4, interior_y + 1, 7),
                        BlockState::new(block::GLASS_PANE, 0)
                    );
                    // 2-high doorway must be clear air.
                    assert!(chunk.get_block(7, interior_y, 10).is_air());
                    assert!(chunk.get_block(7, interior_y + 1, 10).is_air());
                    // Torch block light must propagate inside the cottage.
                    assert_eq!(block_light_at(&chunk, 7, interior_y, 7), 14);
                    assert!(block_light_at(&chunk, 6, interior_y, 7) > 0);
                    // Determinism check.
                    assert_eq!(chunk, structured.generate_chunk(pos));
                }

                // Check for Village Well (4 fence posts + cobblestone basin + 3x3 water + cobble canopy).
                for y in (SEA_LEVEL as usize)..=245 {
                    if chunk.get_block(5, y, 5) == BlockState::new(block::FENCE, 0)
                        && chunk.get_block(9, y, 5) == BlockState::new(block::FENCE, 0)
                        && chunk.get_block(5, y, 9) == BlockState::new(block::FENCE, 0)
                        && chunk.get_block(9, y, 9) == BlockState::new(block::FENCE, 0)
                        && chunk.get_block(7, y - 1, 7) == BlockState::new(block::WATER, 0)
                        && chunk.get_block(5, y - 1, 7) == BlockState::new(block::COBBLESTONE, 0)
                        && chunk.get_block(7, y + 2, 7) == BlockState::new(block::COBBLESTONE, 0)
                    {
                        wells += 1;
                        assert_eq!(chunk, structured.generate_chunk(pos));
                        break;
                    }
                }

                // Check for Underground Stone-Brick Dungeon Chamber at y = 14..=18.
                if chunk.get_block(7, 15, 10) == BlockState::new(block::IRON_BARS, 0)
                    && chunk.get_block(6, 15, 9) == BlockState::new(block::CHEST, 2)
                    && chunk.get_block(7, 15, 7) == BlockState::new(block::TORCH, 5)
                {
                    dungeons += 1;
                    assert_eq!(
                        chunk.get_block(7, 16, 10),
                        BlockState::new(block::IRON_BARS, 0)
                    );
                    assert!(chunk.get_block(7, 16, 7).is_air());
                    // Verify stone brick & mossy cobblestone shell blocks exist.
                    let mut saw_stone_brick = false;
                    let mut saw_mossy = false;
                    for lx in 4..=10 {
                        for lz in 4..=10 {
                            let b = chunk.get_block(lx, 14, lz);
                            if b == BlockState::new(block::STONE_BRICK, 0) {
                                saw_stone_brick = true;
                            } else if b == BlockState::new(block::MOSSY_COBBLESTONE, 0) {
                                saw_mossy = true;
                            }
                        }
                    }
                    assert!(saw_stone_brick && saw_mossy);
                    // Torch block light propagates through hollow underground chamber.
                    assert_eq!(block_light_at(&chunk, 7, 15, 7), 14);
                    assert!(block_light_at(&chunk, 6, 16, 7) > 0);
                    assert_eq!(chunk, structured.generate_chunk(pos));
                }
            }
        }

        assert!(cottages > 0, "expected at least one village cottage");
        assert!(wells > 0, "expected at least one village well");
        assert!(dungeons > 0, "expected at least one underground dungeon");

        // Extreme coordinates must not panic with structures enabled.
        for extreme in [
            ChunkPos::new(i32::MIN / 16, i32::MIN / 16),
            ChunkPos::new(i32::MAX / 16, i32::MAX / 16),
            ChunkPos::new(i32::MIN, i32::MAX),
        ] {
            let _ = structured.generate_chunk(extreme);
        }
    }

    #[test]
    fn flat_generator_with_structures_matches_default_when_disabled_and_builds_when_enabled() {
        let flat_new = FlatGenerator::new();
        let flat_false = FlatGenerator::with_structures(false);
        let flat_factory_false = create_generator_with_structures("flat", 0, false);
        let flat_true = create_generator_with_structures("flat", 0, true);

        // Disabled mode must be 100% byte-identical to FlatGenerator::new().
        for cx in -5..=5 {
            for cz in -5..=5 {
                let pos = ChunkPos::new(cx, cz);
                let c_new = flat_new.generate_chunk(pos);
                assert_eq!(c_new, flat_false.generate_chunk(pos));
                assert_eq!(c_new, flat_factory_false.generate_chunk(pos));
            }
        }

        // Spawn-protected (-1..=1, -1..=1) must remain pure superflat.
        for cx in -1..=1 {
            for cz in -1..=1 {
                let pos = ChunkPos::new(cx, cz);
                assert_eq!(flat_new.generate_chunk(pos), flat_true.generate_chunk(pos));
            }
        }

        let mut cottages = 0usize;
        let mut wells = 0usize;
        for cx in -15..=15 {
            for cz in -15..=15 {
                let pos = ChunkPos::new(cx, cz);
                let chunk = flat_true.generate_chunk(pos);
                assert!(!chunk.dirty);

                // Ground layers y = 0..=3 must always remain intact.
                assert_eq!(chunk.get_block(7, 0, 7), BlockState::new(block::BEDROCK, 0));
                assert_eq!(chunk.get_block(7, 3, 7), BlockState::new(block::GRASS, 0));

                // Structure blocks must never appear outside lx, lz in 2..=13.
                for y in 4..16 {
                    for lx in 0..16 {
                        for lz in 0..16 {
                            if !(2..=13).contains(&lx) || !(2..=13).contains(&lz) {
                                assert!(chunk.get_block(lx, y, lz).is_air());
                            }
                        }
                    }
                }

                if chunk.get_block(5, 5, 5) == BlockState::new(block::CRAFTING_TABLE, 0) {
                    cottages += 1;
                    assert_eq!(chunk.get_block(6, 5, 9), BlockState::new(block::FURNACE, 2));
                    assert_eq!(chunk.get_block(7, 5, 7), BlockState::new(block::TORCH, 5));
                    assert_eq!(block_light_at(&chunk, 7, 5, 7), 14);
                    assert!(block_light_at(&chunk, 6, 5, 7) > 0);
                    assert_eq!(chunk, flat_true.generate_chunk(pos));
                } else if chunk.get_block(7, 5, 7) == BlockState::new(block::WATER, 0)
                    && chunk.get_block(5, 6, 5) == BlockState::new(block::FENCE, 0)
                {
                    wells += 1;
                    assert_eq!(
                        chunk.get_block(7, 8, 7),
                        BlockState::new(block::COBBLESTONE, 0)
                    );
                    assert_eq!(chunk, flat_true.generate_chunk(pos));
                }
            }
        }

        assert!(cottages > 0, "expected flat village cottages");
        assert!(wells > 0, "expected flat village wells");
    }
}
