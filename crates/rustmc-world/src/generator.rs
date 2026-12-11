//! Deterministic Minecraft 1.8.9 world generators (flat, void, and seeded terrain).

use crate::block;
use crate::chunk::Chunk;
use rustmc_types::{BlockState, ChunkPos, Location};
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
pub struct FlatGenerator;

impl FlatGenerator {
    pub const fn new() -> Self {
        Self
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
/// sand beaches, grass/dirt/stone/bedrock layers, and oak trees.
#[derive(Clone, Debug)]
pub struct TerrainGenerator {
    pub seed: i64,
}

impl TerrainGenerator {
    /// Creates a new [`TerrainGenerator`] using `seed`.
    pub const fn new(seed: i64) -> Self {
        Self { seed }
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

        // Place oak trees inside [2..14) so foliage stays cleanly within the chunk.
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
                                if dx.abs() == radius && dz.abs() == radius && (dy == 1 || (dx + dz) % 2 == 0) {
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

/// Creates a world generator by name (`"flat"`, `"void"`, `"empty"`, or `"default"` / terrain).
pub fn create_generator(name: &str, seed: i64) -> Arc<dyn WorldGenerator> {
    match name.trim().to_ascii_lowercase().as_str() {
        "flat" | "superflat" => Arc::new(FlatGenerator::new()),
        "empty" => Arc::new(EmptyGenerator::new()),
        "void" => Arc::new(VoidGenerator::new()),
        _ => Arc::new(TerrainGenerator::new(seed)),
    }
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
