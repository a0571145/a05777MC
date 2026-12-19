//! Comprehensive Fly / Step / NoFall vanilla Minecraft physics audit suite.
//!
//! Uses a faithful vanilla `EntityPlayerSP` physics simulator (`VanillaClientSim`) across
//! 13 protocol versions (`47`=1.8.9 through `779`=26.4.1) to verify:
//! 1. Zero false positives for all legitimate vanilla movement mechanics and fixed regressions.
//! 2. Zero false positives across randomized vanilla trajectories (fuzz sweep across all 12 versions).
//! 3. Strict true-positive detection of real Fly / HighJump / Glide / Jesus / Hover / Abuse cheats.

use a05777mc_anticheat::{
    block_collision_heights_for_protocol, is_bouncy_surface, is_climbable_at, is_liquid, is_stairs,
    is_web, Aabb, AnticheatEngine, BlockLookup, CheckType, CheckViolation,
};
use a05777mc_types::{AnticheatConfig, BlockPos, BlockState, GameMode, Location};
use a05777mc_world::block;
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

const WORLD: &str = "audit_world";

/// Exact vanilla Minecraft `(double) 0.98F` vertical air drag multiplier.
const MC_GRAVITY_DRAG: f64 = 0.9800000190734863;

/// All 13 target Minecraft protocol versions from 1.8.9 through 26.4.1.
const ALL_PROTOCOLS: [i32; 13] = [
    47,  // 1.8.9
    110, // 1.9.4
    210, // 1.10.2
    340, // 1.12.2
    404, // 1.13.2
    498, // 1.14.4
    754, // 1.16.5
    756, // 1.17.1
    762, // 1.19.4
    765, // 1.20.4
    769, // 1.21.4
    778, // 26.4
    779, // 26.4.1
];

// ============================================================================
// Deterministic PRNG (SplitMix64)
// ============================================================================

#[derive(Clone, Debug)]
struct Rng64 {
    state: u64,
}

impl Rng64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / ((1u64 << 53) as f64))
    }

    fn range_usize(&mut self, lo: usize, hi_excl: usize) -> usize {
        if hi_excl <= lo {
            return lo;
        }
        lo + (self.next_u64() as usize) % (hi_excl - lo)
    }

    fn range_i32(&mut self, lo: i32, hi_incl: i32) -> i32 {
        if hi_incl <= lo {
            return lo;
        }
        let span = (hi_incl as i64 - lo as i64 + 1) as u64;
        lo + (self.next_u64() % span) as i32
    }

    fn chance(&mut self, p: f64) -> bool {
        self.next_f64() < p
    }
}

// ============================================================================
// Synthetic World + Vanilla Collision Boxes
// ============================================================================

#[derive(Clone, Debug, Default)]
struct AuditWorld {
    blocks: HashMap<BlockPos, BlockState>,
    /// Optional infinite flat floor: every block with `y <= floor_y` defaults to `state`
    /// unless overridden in `blocks`.
    flat_floor: Option<(i32, BlockState)>,
    unloaded_chunks: HashSet<(i32, i32)>,
    all_chunks_unloaded: bool,
    /// Optional override for 1.10.0 farmland height (`1.0`) when testing proto `210`.
    farmland_full_height_override: bool,
}

impl AuditWorld {
    fn void() -> Self {
        Self::default()
    }

    fn flat_stone(floor_y: i32) -> Self {
        Self {
            flat_floor: Some((floor_y, BlockState::new(block::STONE, 0))),
            ..Self::default()
        }
    }

    fn set(&mut self, x: i32, y: i32, z: i32, state: BlockState) -> &mut Self {
        self.blocks.insert(BlockPos::new(x, y, z), state);
        self
    }

    fn set_air(&mut self, x: i32, y: i32, z: i32) -> &mut Self {
        self.blocks.insert(BlockPos::new(x, y, z), BlockState::AIR);
        self
    }

    #[allow(clippy::too_many_arguments)]
    fn fill(
        &mut self,
        x0: i32,
        y0: i32,
        z0: i32,
        x1: i32,
        y1: i32,
        z1: i32,
        state: BlockState,
    ) -> &mut Self {
        for x in x0..=x1 {
            for y in y0..=y1 {
                for z in z0..=z1 {
                    self.blocks.insert(BlockPos::new(x, y, z), state);
                }
            }
        }
        self
    }

    fn unload_chunk(&mut self, cx: i32, cz: i32) -> &mut Self {
        self.unloaded_chunks.insert((cx, cz));
        self
    }

    fn load_chunk(&mut self, cx: i32, cz: i32) -> &mut Self {
        self.unloaded_chunks.remove(&(cx, cz));
        self
    }

    fn get_state(&self, pos: BlockPos) -> BlockState {
        if let Some(&st) = self.blocks.get(&pos) {
            return st;
        }
        if let Some((floor_y, st)) = self.flat_floor {
            if pos.y <= floor_y {
                return st;
            }
        }
        BlockState::AIR
    }

    /// Exact vanilla Minecraft collision bounding boxes for `state` at `pos` under `proto`.
    fn block_aabbs(&self, pos: BlockPos, state: BlockState, proto: i32) -> Vec<Aabb> {
        let id = state.block_id();
        let meta = state.metadata();
        let x0 = pos.x as f64;
        let y0 = pos.y as f64;
        let z0 = pos.z as f64;

        match id {
            block::AIR
            | block::WATER
            | block::FLOWING_WATER
            | block::LAVA
            | block::FLOWING_LAVA
            | block::WEB
            | block::LADDER
            | block::VINE => Vec::new(),

            block::SNOW_LAYER => {
                let layers = meta & 0x07;
                if layers == 0 {
                    if proto < 107 {
                        // Vanilla 1.8.9 BlockSnow(LAYERS=1) returns a tangible 0-height floor plane
                        vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0, z0 + 1.0)]
                    } else {
                        Vec::new()
                    }
                } else {
                    vec![Aabb::new(
                        x0,
                        y0,
                        z0,
                        x0 + 1.0,
                        y0 + (layers as f64) * 0.125,
                        z0 + 1.0,
                    )]
                }
            }

            block::CARPET => vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.0625, z0 + 1.0)],

            block::WATERLILY => {
                let h = if proto >= 107 { 0.09375 } else { 0.015625 };
                vec![Aabb::new(
                    x0 + 0.0625,
                    y0,
                    z0 + 0.0625,
                    x0 + 0.9375,
                    y0 + h,
                    z0 + 0.9375,
                )]
            }

            block::STONE_SLAB | block::WOODEN_SLAB | 182 => {
                if (meta & 0x08) != 0 {
                    vec![Aabb::new(x0, y0 + 0.5, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0)]
                } else {
                    vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.5, z0 + 1.0)]
                }
            }

            block::BED => vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.5625, z0 + 1.0)],

            block::ENCHANTING_TABLE => vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.75, z0 + 1.0)],

            block::CHEST | block::TRAPPED_CHEST | block::ENDER_CHEST => vec![Aabb::new(
                x0 + 0.0625,
                y0,
                z0 + 0.0625,
                x0 + 0.9375,
                y0 + 0.875,
                z0 + 0.9375,
            )],

            block::SOUL_SAND => vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.875, z0 + 1.0)],

            block::CACTUS => vec![Aabb::new(
                x0 + 0.0625,
                y0,
                z0 + 0.0625,
                x0 + 0.9375,
                y0 + 0.9375,
                z0 + 0.9375,
            )],

            block::FARMLAND => {
                let h = if proto < 210 || (proto == 210 && self.farmland_full_height_override) {
                    1.0
                } else {
                    0.9375
                };
                vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + h, z0 + 1.0)]
            }

            block::CAULDRON => {
                let floor_h = if proto >= 393 { 0.25 } else { 0.3125 };
                vec![
                    Aabb::new(x0, y0, z0, x0 + 1.0, y0 + floor_h, z0 + 1.0),
                    Aabb::new(x0, y0, z0, x0 + 0.125, y0 + 1.0, z0 + 1.0),
                    Aabb::new(x0 + 0.875, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                    Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 0.125),
                    Aabb::new(x0, y0, z0 + 0.875, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                ]
            }

            block::HOPPER => {
                let bowl_h = if proto >= 393 { 0.6875 } else { 0.625 };
                vec![
                    Aabb::new(x0, y0, z0, x0 + 1.0, y0 + bowl_h, z0 + 1.0),
                    Aabb::new(x0, y0, z0, x0 + 0.125, y0 + 1.0, z0 + 1.0),
                    Aabb::new(x0 + 0.875, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                    Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 0.125),
                    Aabb::new(x0, y0, z0 + 0.875, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                ]
            }

            block::PISTON | block::STICKY_PISTON => {
                if (meta & 0x08) != 0 {
                    match meta & 0x07 {
                        0 => vec![Aabb::new(x0, y0 + 0.25, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0)],
                        1 => vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.75, z0 + 1.0)],
                        2 => vec![Aabb::new(x0, y0, z0 + 0.25, x0 + 1.0, y0 + 1.0, z0 + 1.0)],
                        3 => vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 0.75)],
                        4 => vec![Aabb::new(x0 + 0.25, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0)],
                        _ => vec![Aabb::new(x0, y0, z0, x0 + 0.75, y0 + 1.0, z0 + 1.0)],
                    }
                } else {
                    vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0)]
                }
            }

            block::PISTON_HEAD => match meta & 0x07 {
                // Down: plate at bottom [0..0.25], rod [0.375..0.625] up to 1.0
                0 => vec![
                    Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.25, z0 + 1.0),
                    Aabb::new(
                        x0 + 0.375,
                        y0 + 0.25,
                        z0 + 0.375,
                        x0 + 0.625,
                        y0 + 1.0,
                        z0 + 0.625,
                    ),
                ],
                // Up: plate at top [0.75..1.0], rod below
                1 => vec![
                    Aabb::new(x0, y0 + 0.75, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                    Aabb::new(
                        x0 + 0.375,
                        y0,
                        z0 + 0.375,
                        x0 + 0.625,
                        y0 + 0.75,
                        z0 + 0.625,
                    ),
                ],
                // North (-Z): plate [0..0.25] full height, horizontal rod [0.375..0.625] Y
                2 => vec![
                    Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 0.25),
                    Aabb::new(
                        x0 + 0.375,
                        y0 + 0.375,
                        z0 + 0.25,
                        x0 + 0.625,
                        y0 + 0.625,
                        z0 + 1.0,
                    ),
                ],
                // South (+Z)
                3 => vec![
                    Aabb::new(x0, y0, z0 + 0.75, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                    Aabb::new(
                        x0 + 0.375,
                        y0 + 0.375,
                        z0,
                        x0 + 0.625,
                        y0 + 0.625,
                        z0 + 0.75,
                    ),
                ],
                // West (-X)
                4 => vec![
                    Aabb::new(x0, y0, z0, x0 + 0.25, y0 + 1.0, z0 + 1.0),
                    Aabb::new(
                        x0 + 0.25,
                        y0 + 0.375,
                        z0 + 0.375,
                        x0 + 1.0,
                        y0 + 0.625,
                        z0 + 0.625,
                    ),
                ],
                // East (+X)
                _ => vec![
                    Aabb::new(x0 + 0.75, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                    Aabb::new(
                        x0,
                        y0 + 0.375,
                        z0 + 0.375,
                        x0 + 0.75,
                        y0 + 0.625,
                        z0 + 0.625,
                    ),
                ],
            },

            block::TRAPDOOR | block::IRON_TRAPDOOR => {
                if (meta & 0x04) != 0 {
                    // Open trapdoor (vertical against one face)
                    match meta & 0x03 {
                        0 => vec![Aabb::new(x0, y0, z0 + 0.8125, x0 + 1.0, y0 + 1.0, z0 + 1.0)],
                        1 => vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 0.1875)],
                        2 => vec![Aabb::new(x0 + 0.8125, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0)],
                        _ => vec![Aabb::new(x0, y0, z0, x0 + 0.1875, y0 + 1.0, z0 + 1.0)],
                    }
                } else if (meta & 0x08) != 0 {
                    // Closed top trapdoor
                    vec![Aabb::new(x0, y0 + 0.8125, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0)]
                } else {
                    // Closed bottom trapdoor
                    vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.1875, z0 + 1.0)]
                }
            }

            block::FENCE | block::COBBLESTONE_WALL | 113 | 188..=192 => {
                // Full 1.5 height fence/wall
                vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.5, z0 + 1.0)]
            }

            block::FENCE_GATE | 183..=187 => {
                if (meta & 0x04) != 0 {
                    Vec::new()
                } else {
                    vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.5, z0 + 1.0)]
                }
            }

            _ if is_stairs(state) => {
                let upside_down = (meta & 0x04) != 0;
                let dir = meta & 0x03;
                if upside_down {
                    let top = Aabb::new(x0, y0 + 0.5, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0);
                    let bottom_half = match dir {
                        0 => Aabb::new(x0 + 0.5, y0, z0, x0 + 1.0, y0 + 0.5, z0 + 1.0),
                        1 => Aabb::new(x0, y0, z0, x0 + 0.5, y0 + 0.5, z0 + 1.0),
                        2 => Aabb::new(x0, y0, z0 + 0.5, x0 + 1.0, y0 + 0.5, z0 + 1.0),
                        _ => Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.5, z0 + 0.5),
                    };
                    vec![top, bottom_half]
                } else {
                    let base = Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 0.5, z0 + 1.0);
                    let upper_half = match dir {
                        // 0: ascending +X
                        0 => Aabb::new(x0 + 0.5, y0 + 0.5, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                        // 1: ascending -X
                        1 => Aabb::new(x0, y0 + 0.5, z0, x0 + 0.5, y0 + 1.0, z0 + 1.0),
                        // 2: ascending +Z
                        2 => Aabb::new(x0, y0 + 0.5, z0 + 0.5, x0 + 1.0, y0 + 1.0, z0 + 1.0),
                        // 3: ascending -Z
                        _ => Aabb::new(x0, y0 + 0.5, z0, x0 + 1.0, y0 + 1.0, z0 + 0.5),
                    };
                    vec![base, upper_half]
                }
            }

            _ if block::is_solid(id) => {
                vec![Aabb::new(x0, y0, z0, x0 + 1.0, y0 + 1.0, z0 + 1.0)]
            }

            _ => Vec::new(),
        }
    }

    fn collect_aabbs(&self, query: &Aabb, proto: i32) -> Vec<Aabb> {
        let min_x = query.min_x.floor() as i32 - 1;
        let max_x = query.max_x.floor() as i32 + 1;
        let min_y = query.min_y.floor() as i32 - 2; // captures 1.5-tall fences below
        let max_y = query.max_y.floor() as i32 + 1;
        let min_z = query.min_z.floor() as i32 - 1;
        let max_z = query.max_z.floor() as i32 + 1;
        let mut out = Vec::new();
        for bx in min_x..=max_x {
            for by in min_y..=max_y {
                for bz in min_z..=max_z {
                    let pos = BlockPos::new(bx, by, bz);
                    let st = self.get_state(pos);
                    if st.block_id() == block::AIR {
                        continue;
                    }
                    out.extend(self.block_aabbs(pos, st, proto));
                }
            }
        }
        out
    }
}

impl BlockLookup for AuditWorld {
    fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
        self.get_state(pos)
    }

    fn is_chunk_loaded(&self, _world: &str, pos: BlockPos) -> bool {
        if self.all_chunks_unloaded {
            return false;
        }
        let cx = pos.x.div_euclid(16);
        let cz = pos.z.div_euclid(16);
        !self.unloaded_chunks.contains(&(cx, cz))
    }
}

// ============================================================================
// Exact Vanilla AABB Offset Helpers
// ============================================================================

fn offset_aabb(b: &Aabb, dx: f64, dy: f64, dz: f64) -> Aabb {
    Aabb::new(
        b.min_x + dx,
        b.min_y + dy,
        b.min_z + dz,
        b.max_x + dx,
        b.max_y + dy,
        b.max_z + dz,
    )
}

fn add_coord_aabb(b: &Aabb, dx: f64, dy: f64, dz: f64) -> Aabb {
    Aabb::new(
        if dx < 0.0 { b.min_x + dx } else { b.min_x },
        if dy < 0.0 { b.min_y + dy } else { b.min_y },
        if dz < 0.0 { b.min_z + dz } else { b.min_z },
        if dx > 0.0 { b.max_x + dx } else { b.max_x },
        if dy > 0.0 { b.max_y + dy } else { b.max_y },
        if dz > 0.0 { b.max_z + dz } else { b.max_z },
    )
}

const COLLIDE_EPS: f64 = 1.0e-7;

fn calc_y_offset(block: &Aabb, entity: &Aabb, mut dy: f64) -> f64 {
    if entity.max_x > block.min_x + COLLIDE_EPS
        && entity.min_x < block.max_x - COLLIDE_EPS
        && entity.max_z > block.min_z + COLLIDE_EPS
        && entity.min_z < block.max_z - COLLIDE_EPS
    {
        if dy > 0.0 && entity.max_y <= block.min_y + COLLIDE_EPS {
            let d = (block.min_y - entity.max_y).max(0.0);
            if d < dy {
                dy = d;
            }
        } else if dy < 0.0 && entity.min_y >= block.max_y - COLLIDE_EPS {
            let d = (block.max_y - entity.min_y).min(0.0);
            if d > dy {
                dy = d;
            }
        }
    }
    dy
}

fn calc_x_offset(block: &Aabb, entity: &Aabb, mut dx: f64) -> f64 {
    if entity.max_y > block.min_y + COLLIDE_EPS
        && entity.min_y < block.max_y - COLLIDE_EPS
        && entity.max_z > block.min_z + COLLIDE_EPS
        && entity.min_z < block.max_z - COLLIDE_EPS
    {
        if dx > 0.0 && entity.max_x <= block.min_x + COLLIDE_EPS {
            let d = (block.min_x - entity.max_x).max(0.0);
            if d < dx {
                dx = d;
            }
        } else if dx < 0.0 && entity.min_x >= block.max_x - COLLIDE_EPS {
            let d = (block.max_x - entity.min_x).min(0.0);
            if d > dx {
                dx = d;
            }
        }
    }
    dx
}

fn calc_z_offset(block: &Aabb, entity: &Aabb, mut dz: f64) -> f64 {
    if entity.max_x > block.min_x + COLLIDE_EPS
        && entity.min_x < block.max_x - COLLIDE_EPS
        && entity.max_y > block.min_y + COLLIDE_EPS
        && entity.min_y < block.max_y - COLLIDE_EPS
    {
        if dz > 0.0 && entity.max_z <= block.min_z + COLLIDE_EPS {
            let d = (block.min_z - entity.max_z).max(0.0);
            if d < dz {
                dz = d;
            }
        } else if dz < 0.0 && entity.min_z >= block.max_z - COLLIDE_EPS {
            let d = (block.max_z - entity.min_z).min(0.0);
            if d > dz {
                dz = d;
            }
        }
    }
    dz
}

fn calc_y_all(boxes: &[Aabb], entity: &Aabb, mut dy: f64) -> f64 {
    for b in boxes {
        dy = calc_y_offset(b, entity, dy);
    }
    dy
}

fn calc_x_all(boxes: &[Aabb], entity: &Aabb, mut dx: f64) -> f64 {
    for b in boxes {
        dx = calc_x_offset(b, entity, dx);
    }
    dx
}

fn calc_z_all(boxes: &[Aabb], entity: &Aabb, mut dz: f64) -> f64 {
    for b in boxes {
        dz = calc_z_offset(b, entity, dz);
    }
    dz
}

// ============================================================================
// Faithful Vanilla Minecraft `EntityPlayerSP` Physics Simulator
// ============================================================================

#[derive(Clone, Copy, Debug, Default)]
struct SimInput {
    /// Forward/backward input (`-1.0..=1.0`, `+1.0` = W).
    forward: f64,
    /// Left/right strafe (`-1.0..=1.0`).
    strafe: f64,
    yaw: f32,
    pitch: f32,
    jump: bool,
    sprint: bool,
    sneak: bool,
    /// 1.13+ sprint-swim mode (moves vertically along look vector inside water).
    sprint_swim: bool,
}

#[derive(Clone, Debug)]
struct DelayedImpulse {
    deliver_at_tick: u64,
    vx: f64,
    vy: f64,
    vz: f64,
    is_additive: bool,
}

#[derive(Clone, Copy, Debug)]
struct EmittedPacket {
    loc: Location,
    has_position: bool,
    now_ms: u64,
    tick: u64,
}

#[derive(Clone, Debug)]
struct VanillaClientSim {
    proto: i32,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
    vx: f64,
    vy: f64,
    vz: f64,
    on_ground: bool,
    collided_horizontally: bool,
    collided_vertically: bool,
    /// Last coordinates reported to server (for exact `0.03` position-skip suppression).
    last_reported_x: f64,
    last_reported_y: f64,
    last_reported_z: f64,
    last_reported_yaw: f32,
    last_reported_pitch: f32,
    last_reported_on_ground: bool,
    pos_update_ticks: u32,
    /// Active potion levels (1-based: 0 = inactive, 1 = level I, 5 = level V).
    speed_level: u8,
    jump_level: u8,
    levitation_level: u8,
    slow_falling_active: bool,
    /// Pending server impulses arriving after 1-RTT.
    delayed_impulses: VecDeque<DelayedImpulse>,
    /// Client tick counter & virtual wall clock.
    tick: u64,
    base_ms: u64,
    last_sent_ms: u64,
    /// Deterministic jitter max amplitude (ms) applied to packet arrival time.
    jitter_max_ms: u32,
    jitter_rng: Rng64,
    /// Optional forced height override (e.g. crawl/auto-crouch testing).
    forced_height: Option<f64>,
    /// Whether `1.9..=1.21.1` skips packet when stationary & look/ground unchanged,
    /// or sends `has_position=false` (default follows exact prompt spec:
    /// `has_position=false` on `< 768`, skip packet on `>= 768`).
    skip_packet_on_1_9_stationary: bool,
}

impl VanillaClientSim {
    fn new(proto: i32, start: Location) -> Self {
        Self {
            proto,
            x: start.x,
            y: start.y,
            z: start.z,
            yaw: start.yaw,
            pitch: start.pitch,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            on_ground: start.on_ground,
            collided_horizontally: false,
            collided_vertically: false,
            last_reported_x: start.x,
            last_reported_y: start.y,
            last_reported_z: start.z,
            last_reported_yaw: start.yaw,
            last_reported_pitch: start.pitch,
            last_reported_on_ground: start.on_ground,
            pos_update_ticks: 0,
            speed_level: 0,
            jump_level: 0,
            levitation_level: 0,
            slow_falling_active: false,
            delayed_impulses: VecDeque::new(),
            tick: 1,
            base_ms: 1000,
            last_sent_ms: 950,
            jitter_max_ms: 0,
            jitter_rng: Rng64::new(0xDEAD_BEEF_CAFE_BABEu64 ^ (proto as u64)),
            forced_height: None,
            skip_packet_on_1_9_stationary: false,
        }
    }

    fn zero_clamp(&self) -> f64 {
        if self.proto < 107 {
            0.005
        } else {
            0.003
        }
    }

    fn effective_height(&self, world: &AuditWorld, input: &SimInput) -> f64 {
        if let Some(h) = self.forced_height {
            return h;
        }
        if self.proto >= 393 && input.sprint_swim && self.is_in_water(world, 1.8) {
            return 0.6;
        }
        if self.proto >= 477 {
            // 1.14+ pose calculation: crawl (0.6) if 1.5 wouldn't fit, crouch (1.5) if sneaking or 1.8 wouldn't fit
            let box_15 = Aabb::new(
                self.x - 0.3,
                self.y,
                self.z - 0.3,
                self.x + 0.3,
                self.y + 1.5,
                self.z + 0.3,
            );
            let box_18 = Aabb::new(
                self.x - 0.3,
                self.y,
                self.z - 0.3,
                self.x + 0.3,
                self.y + 1.8,
                self.z + 0.3,
            );
            let boxes = world.collect_aabbs(&box_18, self.proto);
            let fits_15 = !boxes.iter().any(|b| b.intersects(&box_15));
            let fits_18 = !boxes.iter().any(|b| b.intersects(&box_18));
            if !fits_15 {
                return 0.6;
            }
            if input.sneak || !fits_18 {
                return 1.5;
            }
            return 1.8;
        }
        if self.proto >= 107 && input.sneak {
            return 1.65;
        }
        1.8
    }

    fn player_aabb(&self, height: f64) -> Aabb {
        Aabb::new(
            self.x - 0.3,
            self.y,
            self.z - 0.3,
            self.x + 0.3,
            self.y + height,
            self.z + 0.3,
        )
    }

    fn is_in_blocks<F>(&self, world: &AuditWorld, height: f64, pred: F) -> bool
    where
        F: Fn(BlockPos, BlockState) -> bool,
    {
        let min_x = (self.x - 0.299).floor() as i32;
        let max_x = (self.x + 0.299).floor() as i32;
        let min_y = (self.y + 0.001).floor() as i32;
        let max_y = (self.y + (height - 0.001).max(0.05)).floor() as i32;
        let min_z = (self.z - 0.299).floor() as i32;
        let max_z = (self.z + 0.299).floor() as i32;
        for bx in min_x..=max_x {
            for by in min_y..=max_y {
                for bz in min_z..=max_z {
                    let pos = BlockPos::new(bx, by, bz);
                    if pred(pos, world.get_state(pos)) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn is_in_water(&self, world: &AuditWorld, height: f64) -> bool {
        self.is_in_blocks(world, height, |_, s| {
            matches!(s.block_id(), block::WATER | block::FLOWING_WATER)
        })
    }

    fn is_in_lava(&self, world: &AuditWorld, height: f64) -> bool {
        self.is_in_blocks(world, height, |_, s| {
            matches!(s.block_id(), block::LAVA | block::FLOWING_LAVA)
        })
    }

    fn is_in_web(&self, world: &AuditWorld, height: f64) -> bool {
        self.is_in_blocks(world, height, |_, s| is_web(s))
    }

    fn is_on_ladder(&self, world: &AuditWorld, height: f64) -> bool {
        self.is_in_blocks(world, height, |pos, _| {
            is_climbable_at(world, WORLD, pos, self.proto)
        })
    }

    fn is_offset_position_in_liquid(&self, world: &AuditWorld, height: f64, dy: f64) -> bool {
        let shifted = offset_aabb(&self.player_aabb(height), 0.0, dy, 0.0);
        let boxes = world.collect_aabbs(&shifted, self.proto);
        if boxes.iter().any(|b| b.intersects(&shifted)) {
            return false;
        }
        let min_x = (shifted.min_x + 0.001).floor() as i32;
        let max_x = (shifted.max_x - 0.001).floor() as i32;
        let min_y = (shifted.min_y + 0.001).floor() as i32;
        let max_y = (shifted.max_y - 0.001).floor() as i32;
        let min_z = (shifted.min_z + 0.001).floor() as i32;
        let max_z = (shifted.max_z - 0.001).floor() as i32;
        for bx in min_x..=max_x {
            for by in min_y..=max_y {
                for bz in min_z..=max_z {
                    if is_liquid(world.get_state(BlockPos::new(bx, by, bz))) {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn queue_knockback(&mut self, delay_ticks: u64, vx: f64, vy: f64, vz: f64) {
        self.delayed_impulses.push_back(DelayedImpulse {
            deliver_at_tick: self.tick + delay_ticks,
            vx,
            vy,
            vz,
            is_additive: false,
        });
    }

    fn queue_explosion(&mut self, delay_ticks: u64, vx: f64, vy: f64, vz: f64) {
        self.delayed_impulses.push_back(DelayedImpulse {
            deliver_at_tick: self.tick + delay_ticks,
            vx,
            vy,
            vz,
            is_additive: true,
        });
    }

    /// Simulates receiving `S08PacketPlayerPosLook` (server teleport / setback / Ender Pearl).
    fn receive_teleport(&mut self, loc: Location) {
        self.x = loc.x;
        self.y = loc.y;
        self.z = loc.z;
        self.yaw = loc.yaw;
        self.pitch = loc.pitch;
        self.vx = 0.0;
        self.vy = 0.0;
        self.vz = 0.0;
        self.on_ground = false;
        self.last_reported_x = loc.x;
        self.last_reported_y = loc.y;
        self.last_reported_z = loc.z;
        self.last_reported_yaw = loc.yaw;
        self.last_reported_pitch = loc.pitch;
        self.last_reported_on_ground = false;
        self.pos_update_ticks = 0;
    }

    fn apply_move_flying(&mut self, strafe: f64, forward: f64, friction: f64) {
        let mut f = strafe * strafe + forward * forward;
        if f >= 1.0e-4 {
            f = f.sqrt();
            if f < 1.0 {
                f = 1.0;
            }
            let scale = friction / f;
            let s = strafe * scale;
            let fw = forward * scale;
            let rad = (self.yaw as f64).to_radians();
            let sin_y = rad.sin();
            let cos_y = rad.cos();
            self.vx += s * cos_y - fw * sin_y;
            self.vz += fw * cos_y + s * sin_y;
        }
    }

    /// Exact vanilla `Entity.moveEntity(dx, dy, dz)` with `stepHeight = 0.6`.
    fn move_entity(&mut self, world: &AuditWorld, height: f64, sneak: bool, mut dx: f64, mut dy: f64, mut dz: f64) {
        let orig_x = dx;
        let orig_y = dy;
        let orig_z = dz;
        let orig_box = self.player_aabb(height);
        let query = add_coord_aabb(&orig_box, dx, dy, dz);
        let boxes = world.collect_aabbs(&query, self.proto);

        let mut cur_box = orig_box;
        dy = calc_y_all(&boxes, &cur_box, dy);
        cur_box = offset_aabb(&cur_box, 0.0, dy, 0.0);

        dx = calc_x_all(&boxes, &cur_box, dx);
        cur_box = offset_aabb(&cur_box, dx, 0.0, 0.0);

        dz = calc_z_all(&boxes, &cur_box, dz);
        cur_box = offset_aabb(&cur_box, 0.0, 0.0, dz);

        // Exact vanilla stepHeight = 0.6 (`flag1 = this.onGround || (d7 != y && d7 < 0.0)`)
        let step_height = 0.6_f64;
        let flag1 = self.on_ground || (orig_y != dy && orig_y < 0.0);
        if flag1 && (orig_x != dx || orig_z != dz) {
            let no_step_dx = dx;
            let no_step_dy = dy;
            let no_step_dz = dz;
            let no_step_box = cur_box;

            let step_query = add_coord_aabb(&orig_box, orig_x, step_height, orig_z);
            let step_boxes = world.collect_aabbs(&step_query, self.proto);

            // Exact vanilla MC `Entity.moveEntity` / `Entity.collide` step-up:
            // Candidate A: expand horizontally first to compute ceiling-clamped up_a, then lift, X, Z
            let expanded_xz = add_coord_aabb(&orig_box, orig_x, 0.0, orig_z);
            let up_a = calc_y_all(&step_boxes, &expanded_xz, step_height);
            let mut box_a = offset_aabb(&orig_box, 0.0, up_a, 0.0);
            let ax = calc_x_all(&step_boxes, &box_a, orig_x);
            box_a = offset_aabb(&box_a, ax, 0.0, 0.0);
            let az = calc_z_all(&step_boxes, &box_a, orig_z);
            box_a = offset_aabb(&box_a, 0.0, 0.0, az);

            // Candidate B: lift orig_box first, then X, then Z
            let up_b = calc_y_all(&step_boxes, &orig_box, step_height);
            let mut box_b = offset_aabb(&orig_box, 0.0, up_b, 0.0);
            let bx = calc_x_all(&step_boxes, &box_b, orig_x);
            box_b = offset_aabb(&box_b, bx, 0.0, 0.0);
            let bz = calc_z_all(&step_boxes, &box_b, orig_z);
            box_b = offset_aabb(&box_b, 0.0, 0.0, bz);

            let (mut best_box, best_dx, best_dz, best_up) = if ax * ax + az * az >= bx * bx + bz * bz {
                (box_a, ax, az, up_a)
            } else {
                (box_b, bx, bz, up_b)
            };

            // 1.14+ (proto >= 477) fixed MC-14069 by dropping `-best_up + orig_y`;
            // 1.8.9..1.13.2 drops `-best_up` from the lifted box.
            let drop_req = if self.proto >= 477 {
                -best_up + orig_y.min(0.0)
            } else {
                -best_up
            };
            let drop_boxes = if drop_req < -step_height {
                let dq = add_coord_aabb(&best_box, 0.0, drop_req, 0.0);
                world.collect_aabbs(&dq, self.proto)
            } else {
                step_boxes
            };
            let down = calc_y_all(&drop_boxes, &best_box, drop_req);
            best_box = offset_aabb(&best_box, 0.0, down, 0.0);

            if best_dx * best_dx + best_dz * best_dz > no_step_dx * no_step_dx + no_step_dz * no_step_dz
            {
                cur_box = best_box;
                dx = best_dx;
                dy = cur_box.min_y - orig_box.min_y;
                dz = best_dz;
            } else {
                cur_box = no_step_box;
                dx = no_step_dx;
                dy = no_step_dy;
                dz = no_step_dz;
            }
        }

        self.x = (cur_box.min_x + cur_box.max_x) * 0.5;
        self.y = cur_box.min_y;
        self.z = (cur_box.min_z + cur_box.max_z) * 0.5;

        self.collided_horizontally = orig_x != dx || orig_z != dz;
        self.collided_vertically = orig_y != dy;
        self.on_ground = self.collided_vertically && orig_y < 0.0;

        if orig_x != dx {
            self.vx = 0.0;
        }
        if orig_z != dz {
            self.vz = 0.0;
        }
        if self.collided_vertically {
            if orig_y < 0.0 && !sneak {
                // Vanilla Entity.moveEntity probes block.onLanded at floor(posY - 0.20000000298023224)
                let probe_y = (self.y - 0.20000000298023224).floor() as i32;
                let probe_pos = BlockPos::new(self.x.floor() as i32, probe_y, self.z.floor() as i32);
                let landed_state = world.get_state(probe_pos);
                if landed_state.block_id() == block::SLIME {
                    self.vy = -self.vy;
                } else if self.proto >= 335 && landed_state.block_id() == block::BED {
                    self.vy = -self.vy * 0.66;
                } else {
                    self.vy = 0.0;
                }
            } else {
                // Ceiling bonk or normal/sneak landing
                self.vy = 0.0;
            }
        }
    }

    /// Advances exactly one vanilla Minecraft client tick and returns the emitted movement packet
    /// (or `None` if suppressed by vanilla `0.03` position-skip on `1.21.2+` / stationary `1.9+`).
    fn step_tick(&mut self, world: &AuditWorld, input: SimInput) -> Option<EmittedPacket> {
        // 0. Deliver any server velocity/explosion packets arriving on this client tick
        let mut remaining = VecDeque::new();
        while let Some(imp) = self.delayed_impulses.pop_front() {
            if imp.deliver_at_tick <= self.tick {
                if imp.is_additive {
                    self.vx += imp.vx;
                    self.vy += imp.vy;
                    self.vz += imp.vz;
                } else {
                    self.vx = imp.vx;
                    self.vy = imp.vy;
                    self.vz = imp.vz;
                }
            } else {
                remaining.push_back(imp);
            }
        }
        self.delayed_impulses = remaining;

        self.yaw = input.yaw;
        self.pitch = input.pitch;

        // 1. Start-of-tick zero clamp (`0.005` on < 1.9, `0.003` on 1.9+)
        let zc = self.zero_clamp();
        if self.vx.abs() < zc {
            self.vx = 0.0;
        }
        if self.vy.abs() < zc {
            self.vy = 0.0;
        }
        if self.vz.abs() < zc {
            self.vz = 0.0;
        }

        let height = self.effective_height(world, &input);
        let in_water = self.is_in_water(world, height);
        let in_lava = !in_water && self.is_in_lava(world, height);
        let in_web = self.is_in_web(world, height);
        let on_ladder = self.is_on_ladder(world, height);

        // 2. Jump handling
        if input.jump {
            if in_water || in_lava {
                self.vy += 0.04;
            } else if self.on_ground {
                self.vy = 0.42 + (self.jump_level as f64) * 0.1;
                if input.sprint {
                    let rad = (self.yaw as f64).to_radians();
                    self.vx -= rad.sin() * 0.2;
                    self.vz += rad.cos() * 0.2;
                }
            }
        }

        let mut forward = input.forward * 0.98;
        let mut strafe = input.strafe * 0.98;
        if input.sneak {
            forward *= 0.3;
            strafe *= 0.3;
        }

        let prev_y = self.y;
        let chunk_loaded = world.is_chunk_loaded(
            WORLD,
            BlockPos::new(self.x.floor() as i32, (self.y.floor() as i32).clamp(0, 255), self.z.floor() as i32),
        );

        // 3. Cobweb pre-move damping
        if in_web {
            self.vx *= 0.25;
            self.vy *= 0.05;
            self.vz *= 0.25;
        }

        // 4. Medium-specific moveEntityWithHeading
        if !chunk_loaded {
            if self.proto >= 393 {
                // 1.13+: frozen in unloaded chunk
                self.vx = 0.0;
                self.vy = 0.0;
                self.vz = 0.0;
            } else {
                // 1.8.9..1.12.2: slow sink (-0.1) in unloaded chunk
                self.vx = 0.0;
                self.vz = 0.0;
                self.vy = if self.y > 0.0 { -0.1 } else { 0.0 };
                self.y += self.vy;
                self.vy *= MC_GRAVITY_DRAG;
            }
        } else if in_water {
            if self.proto >= 393 && input.sprint_swim {
                // 1.13+ sprint-swim vertical motion along look vector
                let look_y = -((self.pitch as f64).to_radians().sin());
                let target_vy = look_y * 0.22;
                self.vy += (target_vy - self.vy) * 0.6;
            }
            self.apply_move_flying(strafe, forward, 0.02);
            self.move_entity(world, height, input.sneak, self.vx, self.vy, self.vz);
            self.vx *= 0.8;
            self.vy *= 0.8;
            self.vz *= 0.8;
            self.vy -= 0.02;
            if self.collided_horizontally
                && self.is_offset_position_in_liquid(world, height, 0.6 - self.y + prev_y)
            {
                self.vy = 0.30;
            }
        } else if in_lava {
            self.apply_move_flying(strafe, forward, 0.02);
            self.move_entity(world, height, input.sneak, self.vx, self.vy, self.vz);
            self.vx *= 0.5;
            self.vy *= 0.5;
            self.vz *= 0.5;
            self.vy -= 0.02;
            if self.collided_horizontally
                && self.is_offset_position_in_liquid(world, height, 0.6 - self.y + prev_y)
            {
                self.vy = 0.30;
            }
        } else {
            let under_pos = BlockPos::new(
                self.x.floor() as i32,
                (self.y - 1.0).floor() as i32,
                self.z.floor() as i32,
            );
            let under_state = world.get_state(under_pos);
            let slipperiness = if self.on_ground {
                if matches!(under_state.block_id(), block::ICE | block::PACKED_ICE) {
                    0.98
                } else {
                    0.6
                }
            } else {
                1.0
            };
            let drag = slipperiness * 0.91;
            let move_speed = 0.1
                * (if input.sprint { 1.3 } else { 1.0 })
                * (1.0 + 0.2 * (self.speed_level as f64));
            let accel = if self.on_ground {
                move_speed * (0.16277136 / (drag * drag * drag))
            } else if input.sprint {
                0.026
            } else {
                0.02
            };
            self.apply_move_flying(strafe, forward, accel);

            if on_ladder {
                self.vx = self.vx.clamp(-0.15, 0.15);
                self.vz = self.vz.clamp(-0.15, 0.15);
                if self.vy < -0.15 {
                    self.vy = -0.15;
                }
                if input.sneak && self.vy < 0.0 {
                    self.vy = 0.0;
                }
                if input.jump || input.forward > 0.1 {
                    self.vy = 0.2;
                }
            }

            self.move_entity(world, height, input.sneak, self.vx, self.vy, self.vz);

            if on_ladder && self.collided_horizontally {
                self.vy = 0.2;
            }

            // Post-move gravity / potion vertical physics
            if self.levitation_level > 0 {
                self.vy += (0.05 * (self.levitation_level as f64) - self.vy) * 0.2;
            } else {
                let gravity = if self.slow_falling_active && self.vy <= 0.0 {
                    0.01
                } else {
                    0.08
                };
                self.vy -= gravity;
            }
            self.vy *= MC_GRAVITY_DRAG;
            // Vanilla terminal velocity convergence (~ -3.92)
            self.vx *= drag;
            self.vz *= drag;
        }

        // 5. Timing with optional deterministic TCP arrival jitter
        let cur_tick = self.tick;
        self.tick += 1;
        self.base_ms += 50;
        let jitter = if self.jitter_max_ms > 0 {
            let max_j = self.jitter_max_ms as i64;
            self.jitter_rng.range_i32(-max_j as i32, max_j as i32) as i64
        } else {
            0
        };
        let raw_ms = (self.base_ms as i64 + jitter).max(self.last_sent_ms as i64 + 1) as u64;
        self.last_sent_ms = raw_ms;

        // 6. Exact vanilla `0.03` position-skip suppression (`dist_sq <= 9e-4`)
        let rdx = self.x - self.last_reported_x;
        let rdy = self.y - self.last_reported_y;
        let rdz = self.z - self.last_reported_z;
        let dist_sq = rdx * rdx + rdy * rdy + rdz * rdz;
        let rot_changed =
            (self.yaw - self.last_reported_yaw).abs() > 1e-6 || (self.pitch - self.last_reported_pitch).abs() > 1e-6;
        let ground_changed = self.on_ground != self.last_reported_on_ground;

        self.pos_update_ticks += 1;
        let pos_moved = dist_sq > 9.0e-4 || self.pos_update_ticks >= 20;

        if pos_moved {
            self.last_reported_x = self.x;
            self.last_reported_y = self.y;
            self.last_reported_z = self.z;
            self.last_reported_yaw = self.yaw;
            self.last_reported_pitch = self.pitch;
            self.last_reported_on_ground = self.on_ground;
            self.pos_update_ticks = 0;
            Some(EmittedPacket {
                loc: Location::new(self.x, self.y, self.z, self.yaw, self.pitch, self.on_ground),
                has_position: true,
                now_ms: raw_ms,
                tick: cur_tick,
            })
        } else {
            self.last_reported_yaw = self.yaw;
            self.last_reported_pitch = self.pitch;
            self.last_reported_on_ground = self.on_ground;
            // On 1.21.2+ (proto >= 768), or optionally 1.9+ when nothing changed, skip packet completely
            if self.proto >= 768 || (self.skip_packet_on_1_9_stationary && self.proto >= 107 && !rot_changed && !ground_changed) {
                None
            } else {
                // On 1.8.9..1.21.1, emit `has_position = false` carrying last_reported coordinates
                Some(EmittedPacket {
                    loc: Location::new(
                        self.last_reported_x,
                        self.last_reported_y,
                        self.last_reported_z,
                        self.yaw,
                        self.pitch,
                        self.on_ground,
                    ),
                    has_position: false,
                    now_ms: raw_ms,
                    tick: cur_tick,
                })
            }
        }
    }
}

// ============================================================================
// Engine Test Harness Helpers
// ============================================================================

fn new_engine_with_player(proto: i32, start: Location, ping_ms: Option<u32>) -> (AnticheatEngine, Uuid) {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let uuid = Uuid::new_v4();
    engine.on_player_join(uuid, "AuditPlayer", WORLD, start, GameMode::Survival);
    engine.set_player_protocol(uuid, proto);
    if let Some(p) = ping_ms {
        engine.on_player_ping(uuid, p);
    }
    // Burn initial 5 join exempt ticks so every check is strictly active!
    for t in 1..=6 {
        engine.tick_decay(t);
    }
    // In real Minecraft, joining ALWAYS delivers S08 PlayerPositionAndLook, arming the
    // 1-tick post-teleport motionY=0.0 transition if the player spawns mid-air!
    if !start.on_ground {
        engine.on_initial_spawn_teleport(uuid, WORLD, start, false);
    }
    (engine, uuid)
}

fn is_vertical_check(c: CheckType) -> bool {
    matches!(c, CheckType::Fly | CheckType::Step | CheckType::NoFall)
}

fn send_tick(
    engine: &AnticheatEngine,
    uuid: Uuid,
    sim: &mut VanillaClientSim,
    world: &AuditWorld,
    input: SimInput,
) -> Vec<CheckViolation> {
    engine.set_player_sprinting(uuid, input.sprint);
    engine.set_player_sneaking(uuid, input.sneak);
    let tick_num = sim.tick + 10;
    engine.tick_decay(tick_num);
    if let Some(pkt) = sim.step_tick(world, input) {
        engine.check_movement_with_pos_flag(
            uuid,
            WORLD,
            pkt.loc,
            world,
            pkt.now_ms,
            pkt.tick + 10,
            pkt.has_position,
        )
    } else {
        Vec::new()
    }
}

fn assert_no_vertical_fp(violations: &[CheckViolation], ctx: &str) {
    let bad: Vec<&CheckViolation> = violations
        .iter()
        .filter(|v| is_vertical_check(v.check))
        .collect();
    assert!(
        bad.is_empty(),
        "Unexpected Fly/Step/NoFall false positive in [{ctx}]: {bad:#?}"
    );
}

fn run_sim_ticks(
    engine: &AnticheatEngine,
    uuid: Uuid,
    sim: &mut VanillaClientSim,
    world: &AuditWorld,
    ticks: usize,
    mut make_input: impl FnMut(usize, &VanillaClientSim) -> SimInput,
    ctx: &str,
) {
    for i in 0..ticks {
        let input = make_input(i, sim);
        let vs = send_tick(engine, uuid, sim, world, input);
        assert_no_vertical_fp(
            &vs,
            &format!(
                "{ctx} (proto={}, tick={i}, pos=({:.4},{:.4},{:.4}), vy={:.4}, ground={})",
                sim.proto, sim.x, sim.y, sim.z, sim.vy, sim.on_ground
            ),
        );
    }
}

// ============================================================================
// PART 2: ZERO FALSE-POSITIVE REGRESSION TESTS
// ============================================================================

#[test]
fn fp_air_landing_step_up_slab_stairs_bed_fence_multiversion() {
    let protocols = [47, 340, 765, 769];
    let surfaces: &[(&str, BlockState, i32, f64)] = &[
        ("lower_slab", BlockState::new(block::STONE_SLAB, 0), 64, 64.5),
        ("upright_stairs", BlockState::new(block::OAK_STAIRS, 0), 64, 64.5),
        ("bed", BlockState::new(block::BED, 0), 64, 64.5625),
        // Fence at y=63 has collision top at 63 + 1.5 = 64.5 (+0.5 above stone floor 64.0)
        ("fence_top_64_5", BlockState::new(block::FENCE, 0), 63, 64.5),
    ];

    for &proto in &protocols {
        for &(name, state, block_y, expected_top) in surfaces {
            let mut world = AuditWorld::flat_stone(63);
            // Place target step-up block along +Z at z = 2 (and stairs step-2 at z = 3)
            world.set(0, block_y, 2, state);
            if name == "upright_stairs" {
                // Ascending +Z stairs (meta = 2): bottom shelf 64.5 -> upper shelf 65.0
                world.set(0, 64, 2, BlockState::new(block::OAK_STAIRS, 2));
                world.set(0, 64, 3, BlockState::new(block::STONE, 0));
            }
            if name == "fence_top_64_5" {
                world.set(0, 63, 3, BlockState::new(block::FENCE, 0));
            }
            // Start elevated in air just before landing onto floor 64.0 while moving into z=2
            // so descending landing AND +0.5/+0.5625 step-up happen in the SAME tick!
            let start = Location::new(0.5, 65.0, 0.3, 0.0, 0.0, true);
            // Put a small starting ledge at (0, 64, 0) so we walk/jump off and land right at z=1.68..1.72
            world.set(0, 64, 0, BlockState::new(block::STONE, 0));

            let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
            let mut sim = VanillaClientSim::new(proto, start);

            let mut reached_top = false;
            for i in 0..45 {
                let input = SimInput {
                    forward: 1.0,
                    sprint: i < 20,
                    jump: i == 0,
                    yaw: 0.0, // +Z
                    ..Default::default()
                };
                let vs = send_tick(&engine, uuid, &mut sim, &world, input);
                assert_no_vertical_fp(
                    &vs,
                    &format!("air_landing_step_up {name} proto={proto} tick={i} y={:.4}", sim.y),
                );
                if (sim.y - expected_top).abs() < 0.05 || (name == "upright_stairs" && sim.y >= 64.95) {
                    reached_top = true;
                }
            }
            assert!(
                reached_top,
                "Player failed to step up onto {name} (proto={proto}, final y={:.4})",
                sim.y
            );

            // Also test direct descending air-landing step-up onto exact edge (`prev.y = 64.08`, `vy = -0.25`)
            let direct_start = Location::new(0.5, 64.0, 1.40, 0.0, 0.0, true);
            let mut world2 = AuditWorld::flat_stone(63);
            if name == "upright_stairs" {
                world2.set(0, 64, 2, BlockState::new(block::OAK_STAIRS, 2));
            } else {
                world2.set(0, block_y, 2, state);
            }
            let (eng2, u2) = new_engine_with_player(proto, direct_start, Some(40));
            let mut sim2 = VanillaClientSim::new(proto, direct_start);
            // Jump once from z=0.45 so landing hits z=1.70 right at the block face!
            let start_jump = Location::new(0.5, 64.0, 0.45, 0.0, 0.0, true);
            eng2.on_player_teleport(u2, WORLD, start_jump);
            sim2.receive_teleport(start_jump);
            // Confirm TP
            let _ = eng2.check_movement(u2, WORLD, start_jump, &world2, 1000, 10);
            for t in 11..=14 {
                eng2.tick_decay(t);
            }
            sim2.on_ground = true;
            for i in 0..35 {
                let input = SimInput {
                    forward: 1.0,
                    sprint: false,
                    jump: i == 0,
                    yaw: 0.0,
                    ..Default::default()
                };
                let vs = send_tick(&eng2, u2, &mut sim2, &world2, input);
                assert_no_vertical_fp(
                    &vs,
                    &format!("direct_air_step_up {name} proto={proto} tick={i} y={:.4}", sim2.y),
                );
            }
        }
    }
}

#[test]
fn fp_pre_kb_sprint_jump_across_rtts_and_impulses() {
    let world = AuditWorld::flat_stone(63);
    let rtts: [u32; 3] = [50, 150, 300];
    let replace_kbs: &[(&str, f64, f64)] = &[
        ("melee_0.40", 0.38, 0.40),
        ("punch_sprint_0.50", 0.72, 0.50),
        ("iron_golem_0.52", 0.45, 0.52),
        ("dragon_0.65", 0.80, 0.65),
        ("kb_stick_0.36", 1.15, 0.36),
    ];

    for &proto in &[47, 340, 765, 769] {
        for &rtt_ms in &rtts {
            let rtt_ticks = (rtt_ms.div_ceil(50)).max(1) as u64;

            for &(label, horiz, vy) in replace_kbs {
                let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
                let (engine, uuid) = new_engine_with_player(proto, start, Some(rtt_ms));
                let mut sim = VanillaClientSim::new(proto, start);

                // Warm up 3 ground sprint ticks
                run_sim_ticks(
                    &engine,
                    uuid,
                    &mut sim,
                    &world,
                    3,
                    |_, _| SimInput {
                        forward: 1.0,
                        sprint: true,
                        ..Default::default()
                    },
                    &format!("pre_kb warmup {label}"),
                );

                // Server sends EntityVelocity NOW; client won't receive it for `rtt_ticks`!
                engine.register_knockback(uuid, 0.0, vy, horiz);
                sim.queue_knockback(rtt_ticks, 0.0, vy, horiz);

                // During the 1-RTT delay, client performs a legitimate sprint-jump!
                for i in 0..40 {
                    let input = SimInput {
                        forward: 1.0,
                        sprint: true,
                        jump: i == 0,
                        ..Default::default()
                    };
                    let vs = send_tick(&engine, uuid, &mut sim, &world, input);
                    assert_no_vertical_fp(
                        &vs,
                        &format!(
                            "pre_kb_sprint_jump {label} rtt={rtt_ms}ms proto={proto} tick={i} y={:.4} vy={:.4}",
                            sim.y, sim.vy
                        ),
                    );
                }
            }

            // Same scenario with Explosion knockback (vy = 0.85)
            let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(rtt_ms));
            let mut sim = VanillaClientSim::new(proto, start);
            run_sim_ticks(
                &engine,
                uuid,
                &mut sim,
                &world,
                3,
                |_, _| SimInput {
                    forward: 1.0,
                    sprint: true,
                    ..Default::default()
                },
                "pre_explosion warmup",
            );
            engine.register_explosion_knockback(uuid, 0.0, 0.85, 0.90, 0);
            sim.queue_explosion(rtt_ticks, 0.0, 0.85, 0.90);

            for i in 0..50 {
                let input = SimInput {
                    forward: 1.0,
                    sprint: true,
                    jump: i == 0,
                    ..Default::default()
                };
                let vs = send_tick(&engine, uuid, &mut sim, &world, input);
                assert_no_vertical_fp(
                    &vs,
                    &format!(
                        "pre_explosion_sprint_jump rtt={rtt_ms}ms proto={proto} tick={i} y={:.4} vy={:.4}",
                        sim.y, sim.vy
                    ),
                );
            }
        }
    }
}

#[test]
fn fp_additive_explosions_jump_boost_double_tnt_and_overhead_downward() {
    let world = AuditWorld::flat_stone(63);

    for &proto in &[47, 340, 765, 769] {
        // 1. Additive explosion + jump on same takeoff tick (0.42 + 0.85 = 1.27)
        {
            let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
            let mut sim = VanillaClientSim::new(proto, start);
            run_sim_ticks(&engine, uuid, &mut sim, &world, 2, |_, _| SimInput::default(), "exp_jump_warmup");

            engine.register_explosion_knockback(uuid, 0.0, 0.85, 0.60, 0);
            // Apply +0.85 directly onto the jump tick (vanilla explosion arrives right after jump sets vy=0.42 -> 1.27)
            sim.vy = 0.42 + 0.85;
            sim.vz = 0.60;
            // Run jump-off + full parabolic arc to ground
            for i in 0..50 {
                let vs = send_tick(
                    &engine,
                    uuid,
                    &mut sim,
                    &world,
                    SimInput {
                        forward: 1.0,
                        sprint: true,
                        jump: false,
                        ..Default::default()
                    },
                );
                assert_no_vertical_fp(
                    &vs,
                    &format!("additive_explosion_plus_jump proto={proto} tick={i} y={:.4} vy={:.4}", sim.y, sim.vy),
                );
            }
        }

        // 2. Jump Boost V (0.92) + TNT (+0.85) = 1.77
        {
            let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
            let mut sim = VanillaClientSim::new(proto, start);
            // Jump Boost V = amplifier 4 (level 5)
            engine.apply_potion_effect(uuid, 8, 4, 200);
            sim.jump_level = 5;
            run_sim_ticks(&engine, uuid, &mut sim, &world, 2, |_, _| SimInput::default(), "jb5_tnt_warmup");

            engine.register_explosion_knockback(uuid, 0.0, 0.85, 0.50, 0);
            sim.vy = 0.92 + 0.85;
            sim.vz = 0.50;
            for i in 0..65 {
                let vs = send_tick(
                    &engine,
                    uuid,
                    &mut sim,
                    &world,
                    SimInput {
                        forward: 1.0,
                        ..Default::default()
                    },
                );
                assert_no_vertical_fp(
                    &vs,
                    &format!("jump_boost_5_plus_tnt proto={proto} tick={i} y={:.4} vy={:.4}", sim.y, sim.vy),
                );
            }
        }

        // 3a. Double-TNT within 1 RTT: SAME-TICK (+0.75 + +0.75 = +1.50)
        {
            let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(100));
            let mut sim = VanillaClientSim::new(proto, start);
            run_sim_ticks(&engine, uuid, &mut sim, &world, 2, |_, _| SimInput::default(), "double_tnt_same_warmup");

            engine.register_explosion_knockback(uuid, 0.0, 0.75, 0.40, 0);
            engine.register_explosion_knockback(uuid, 0.0, 0.75, 0.40, 0);
            sim.queue_explosion(2, 0.0, 0.75, 0.40);
            sim.queue_explosion(2, 0.0, 0.75, 0.40);

            for i in 0..60 {
                let vs = send_tick(
                    &engine,
                    uuid,
                    &mut sim,
                    &world,
                    SimInput {
                        forward: 1.0,
                        ..Default::default()
                    },
                );
                assert_no_vertical_fp(
                    &vs,
                    &format!("double_tnt_same_tick proto={proto} tick={i} y={:.4} vy={:.4}", sim.y, sim.vy),
                );
            }
        }

        // 3b. Double-TNT within 1 RTT: CONSECUTIVE TICKS (+0.75 then +0.75)
        {
            let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(100));
            let mut sim = VanillaClientSim::new(proto, start);
            run_sim_ticks(&engine, uuid, &mut sim, &world, 2, |_, _| SimInput::default(), "double_tnt_consec_warmup");

            engine.register_explosion_knockback(uuid, 0.0, 0.75, 0.35, 0);
            engine.register_explosion_knockback(uuid, 0.0, 0.75, 0.35, 0);
            sim.queue_explosion(2, 0.0, 0.75, 0.35);
            sim.queue_explosion(3, 0.0, 0.75, 0.35);

            for i in 0..60 {
                let vs = send_tick(
                    &engine,
                    uuid,
                    &mut sim,
                    &world,
                    SimInput {
                        forward: 1.0,
                        ..Default::default()
                    },
                );
                assert_no_vertical_fp(
                    &vs,
                    &format!("double_tnt_consecutive proto={proto} tick={i} y={:.4} vy={:.4}", sim.y, sim.vy),
                );
            }
        }

        // 4. Overhead downward explosion (`vy = -0.60` while falling `-0.20` -> `-0.80`, must NOT trigger FastFall!)
        {
            let start = Location::new(0.5, 95.0, 0.5, 0.0, 0.0, false);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
            let mut sim = VanillaClientSim::new(proto, start);
            // Fall for 3 ticks so client is falling around vy ~ -0.23
            run_sim_ticks(&engine, uuid, &mut sim, &world, 3, |_, _| SimInput::default(), "overhead_exp_fall");
            assert!(sim.vy < -0.15 && sim.vy > -0.35, "Expected ~-0.20 fall velocity, got {}", sim.vy);

            engine.register_explosion_knockback(uuid, 0.0, -0.60, 0.0, 0);
            sim.queue_explosion(1, 0.0, -0.60, 0.0);

            for i in 0..45 {
                let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
                assert_no_vertical_fp(
                    &vs,
                    &format!("overhead_downward_explosion proto={proto} tick={i} y={:.4} vy={:.4}", sim.y, sim.vy),
                );
            }
        }
    }
}

#[test]
fn fp_water_and_lava_shoreline_wall_climb_5_cycles_and_113_sprint_swim_exit() {
    // 1. Water & Lava shoreline +0.30 wall-climb repeating 5 cycles
    for &(medium_name, liquid_id) in &[("water", block::WATER), ("lava", block::LAVA)] {
        for &proto in &[47, 340, 765, 769] {
            let mut world = AuditWorld::flat_stone(61);
            // Pool at x in [0..=2], y in [62..=63], z in [-2..=2]
            world.fill(0, 62, -2, 2, 63, 2, BlockState::new(liquid_id, 0));
            // Shoreline stone bank at x = 3..=6, y = 62..=63 (surface at 64.0)
            world.fill(3, 62, -2, 6, 63, 2, BlockState::new(block::STONE, 0));
            // Stone backing at x = -1
            world.fill(-1, 62, -2, -1, 63, 2, BlockState::new(block::STONE, 0));

            let start = Location::new(2.5, 63.2, 0.5, -90.0, 0.0, false);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
            let mut sim = VanillaClientSim::new(proto, start);

            let mut exits_completed = 0;
            for cycle in 0..5 {
                // Phase A: swim toward +X (yaw = -90) holding jump until we pop onto the 64.0 bank
                let mut climbed = false;
                for i in 0..40 {
                    let input = SimInput {
                        forward: 1.0,
                        jump: sim.x < 3.1 || sim.y < 64.0,
                        yaw: -90.0, // +X
                        ..Default::default()
                    };
                    let vs = send_tick(&engine, uuid, &mut sim, &world, input);
                    assert_no_vertical_fp(
                        &vs,
                        &format!(
                            "{medium_name}_shoreline_climb cycle={cycle} proto={proto} tick={i} x={:.3} y={:.4} vy={:.4}",
                            sim.x, sim.y, sim.vy
                        ),
                    );
                    if sim.x >= 3.2 && sim.on_ground && (sim.y - 64.0).abs() < 0.05 {
                        climbed = true;
                        break;
                    }
                }
                assert!(
                    climbed,
                    "Failed to shoreline-climb out of {medium_name} on cycle {cycle} (proto={proto}, pos=({:.3},{:.3}))",
                    sim.x, sim.y
                );
                exits_completed += 1;

                // Phase B: walk back into the pool (-X, yaw = 90)
                for i in 0..25 {
                    let input = SimInput {
                        forward: 1.0,
                        yaw: 90.0, // -X
                        ..Default::default()
                    };
                    let vs = send_tick(&engine, uuid, &mut sim, &world, input);
                    assert_no_vertical_fp(
                        &vs,
                        &format!("{medium_name}_reenter cycle={cycle} proto={proto} tick={i}"),
                    );
                    if sim.x <= 2.4 && sim.y <= 63.4 {
                        break;
                    }
                }
            }
            assert_eq!(exits_completed, 5);
        }
    }

    // 2. 1.13+ sprint-swim vertical exit
    for &proto in &[404, 754, 765, 769, 778] {
        let mut world = AuditWorld::flat_stone(59);
        world.fill(-2, 60, -2, 2, 63, 2, BlockState::new(block::WATER, 0));
        let start = Location::new(0.5, 61.5, 0.5, 0.0, -85.0, false);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
        let mut sim = VanillaClientSim::new(proto, start);

        let mut exited_water = false;
        for i in 0..35 {
            let input = SimInput {
                forward: 1.0,
                sprint: true,
                sprint_swim: true,
                jump: i < 15,
                pitch: -85.0,
                ..Default::default()
            };
            let vs = send_tick(&engine, uuid, &mut sim, &world, input);
            assert_no_vertical_fp(
                &vs,
                &format!("sprint_swim_vertical_exit proto={proto} tick={i} y={:.4} vy={:.4}", sim.y, sim.vy),
            );
            if sim.y > 64.05 {
                exited_water = true;
            }
        }
        assert!(exited_water, "Expected 1.13+ sprint-swim vertical exit above y=64 (proto={proto})");
    }
}

#[test]
fn fp_midair_teleport_ender_pearl_timeout_resync_and_plugin_exempt_preserved() {
    let world = AuditWorld::flat_stone(63);

    // 1. Mid-air teleport / setback / Ender Pearl 1-tick motionY = 0.0 (while holding W!) followed by full fall
    for &proto in &[47, 340, 765, 769, 778] {
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
        let mut sim = VanillaClientSim::new(proto, start);
        run_sim_ticks(&engine, uuid, &mut sim, &world, 3, |_, _| SimInput::default(), "tp_warmup");

        let tp_loc = Location::new(10.5, 80.0, 10.5, 0.0, 0.0, false);
        engine.on_player_teleport(uuid, WORLD, tp_loc);
        sim.receive_teleport(tp_loc);

        // Confirm teleport according to version
        if proto >= 776 {
            // 26.3+ ConfirmTeleportation carrying confirmed coordinates
            engine.on_teleport_confirm_with_loc(uuid, 1, Some(tp_loc));
        } else {
            if proto >= 107 {
                engine.on_teleport_confirm(uuid, 1);
            }
            let now = sim.base_ms + 50;
            sim.base_ms = now;
            sim.last_sent_ms = now;
            let vs = engine.check_movement(uuid, WORLD, tp_loc, &world, now, sim.tick + 10);
            assert_no_vertical_fp(&vs, &format!("tp_confirm proto={proto}"));
            sim.tick += 1;
        }
        // Burn the 1 remaining post-confirm movement_exempt_tick so tick 1 after TP MUST hit Fly check
        // and verify `post_tp_zero_vy_pending` directly!
        engine.tick_decay(sim.tick + 10);

        // Now hold W mid-air: tick 1 has `dy = 0.0` with `horiz_dist > 0`, followed by full fall to 64.0!
        for i in 0..45 {
            let vs = send_tick(
                &engine,
                uuid,
                &mut sim,
                &world,
                SimInput {
                    forward: 1.0,
                    ..Default::default()
                },
            );
            assert_no_vertical_fp(
                &vs,
                &format!("midair_tp_hold_w proto={proto} tick={i} y={:.4} vy={:.4}", sim.y, sim.vy),
            );
        }
        assert!(sim.on_ground && (sim.y - 64.0).abs() < 0.05);
    }

    // 2. Slow terrain-load `pending_teleport` timeout resync
    {
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(765, start, Some(100));
        let mut sim = VanillaClientSim::new(765, start);

        let tp_loc = Location::new(50.5, 78.0, 50.5, 0.0, 0.0, false);
        engine.on_player_teleport(uuid, WORLD, tp_loc);
        assert!(engine.has_pending_teleport(uuid));

        // Simulate slow terrain load: server ticks expire `pending_teleport_ticks` (12+ ticks)
        // before client sends its first packet from a slightly drifted/different position!
        for t in 20..=40 {
            engine.tick_decay(t);
        }
        // First packet arrives at an unrelated mid-air location (not matching tp_loc)
        let drifted = Location::new(52.0, 76.0, 51.0, 0.0, 0.0, false);
        sim.receive_teleport(drifted);
        let vs0 = engine.check_movement(uuid, WORLD, drifted, &world, 2500, 41);
        assert_no_vertical_fp(&vs0, "slow_terrain_load_resync_first_packet");
        sim.base_ms = 2500;
        sim.last_sent_ms = 2500;
        sim.tick = 42;

        // Fall cleanly to ground
        for i in 0..40 {
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("slow_terrain_load_fall tick={i}"));
        }
    }

    // 3. `grant_movement_exempt_ticks` preserved across `on_teleport_confirm_with_loc`
    {
        let start = Location::new(0.5, 75.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(778, start, Some(50));
        // Grant plugin movement exemption (e.g., custom launch pad / gadget)
        engine.grant_movement_exempt_ticks(uuid, 12);
        // Trigger a teleport AND immediately confirm with loc (which caps movement_exempt_ticks to 1,
        // but MUST preserve plugin_movement_exempt_ticks!)
        engine.on_player_teleport(uuid, WORLD, start);
        engine.on_teleport_confirm_with_loc(uuid, 7, Some(start));

        // Hover mid-air for 8 ticks (within the 12-tick plugin movement exemption) -> ZERO Fly FP!
        let mut t_ms = 1500_u64;
        for i in 0..8 {
            engine.tick_decay(30 + i);
            t_ms += 50;
            let vs = engine.check_movement(uuid, WORLD, start, &world, t_ms, 30 + i);
            assert_no_vertical_fp(&vs, &format!("plugin_movement_exempt_preserved tick={i}"));
        }
    }
}

#[test]
fn fp_protocol_117_to_120_midair_right_click_duplicate_posrot() {
    let world = AuditWorld::flat_stone(63);

    for &proto in &[756, 765] {
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);

        // Warm up on ground
        run_sim_ticks(&engine, uuid, &mut sim, &world, 3, |_, _| SimInput::default(), "dup_posrot_warmup");

        // Jump and fall while right-clicking mid-air (mainhand + offhand + 4 rapid clicks in a tick!)
        for i in 0..20 {
            let input = SimInput {
                forward: 1.0,
                sprint: true,
                jump: i == 0,
                ..Default::default()
            };
            // On airborne ticks during ascent (i=2, 3) and descent (i=7, 8, 9), emit vanilla 1.17-1.20.6
            // duplicate PosRot at 50-60ms BEFORE the real move tick!
            if matches!(i, 2 | 3 | 7 | 8 | 9) {
                let dup_loc = Location::new(
                    sim.last_reported_x,
                    sim.last_reported_y,
                    sim.last_reported_z,
                    sim.yaw + 1.5,
                    sim.pitch,
                    sim.last_reported_on_ground,
                );
                let dup_ms = sim.last_sent_ms + if i % 2 == 0 { 52 } else { 58 };
                // Mainhand PosRot (pre-UseItem) + record_right_click
                let vs_main = engine.check_movement(uuid, WORLD, dup_loc, &world, dup_ms, sim.tick + 10);
                assert_no_vertical_fp(&vs_main, &format!("dup_posrot mainhand proto={proto} tick={i}"));
                assert!(
                    !vs_main.iter().any(|v| v.check == CheckType::Timer),
                    "Timer FP on mainhand dup PosRot: {vs_main:#?}"
                );
                engine.record_right_click(uuid);

                // Offhand PosRot (+1ms) + 2 more rapid clicks in the same tick (total 4!)
                for click in 1..4 {
                    let vs_extra = engine.check_movement(
                        uuid,
                        WORLD,
                        Location::new(
                            dup_loc.x,
                            dup_loc.y,
                            dup_loc.z,
                            dup_loc.yaw + click as f32 * 0.2,
                            dup_loc.pitch,
                            dup_loc.on_ground,
                        ),
                        &world,
                        dup_ms + click,
                        sim.tick + 10,
                    );
                    assert_no_vertical_fp(
                        &vs_extra,
                        &format!("dup_posrot rapid_click={click} proto={proto} tick={i}"),
                    );
                    assert!(
                        !vs_extra.iter().any(|v| v.check == CheckType::Timer),
                        "Timer FP on rapid click {click}: {vs_extra:#?}"
                    );
                    engine.record_right_click(uuid);
                }
            }

            let vs = send_tick(&engine, uuid, &mut sim, &world, input);
            assert_no_vertical_fp(&vs, &format!("dup_posrot real_tick proto={proto} tick={i}"));
            assert!(
                !vs.iter().any(|v| v.check == CheckType::Timer),
                "Timer FP on real move tick after dup PosRot (proto={proto}, tick={i}): {vs:#?}"
            );
        }
    }
}

#[test]
fn fp_recent_block_breaks_spleef_sponge_ladder_and_recent_block_places() {
    // 1. Spleefed wool bridge under running/jumping player (150ms and 300ms RTT)
    for &rtt_ms in &[150_u32, 300_u32] {
        let rtt_ticks = rtt_ms.div_ceil(50) as usize;
        let mut client_world = AuditWorld::void();
        let mut server_world = AuditWorld::void();
        for z in 0..=15 {
            client_world.set(0, 63, z, BlockState::new(block::WOOL, 0));
            server_world.set(0, 63, z, BlockState::new(block::WOOL, 0));
        }

        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(47, start, Some(rtt_ms));
        let mut sim = VanillaClientSim::new(47, start);

        // Run onto the bridge
        run_sim_ticks(
            &engine,
            uuid,
            &mut sim,
            &server_world,
            4,
            |_, _| SimInput {
                forward: 1.0,
                sprint: true,
                ..Default::default()
            },
            "spleef_warmup",
        );

        // Server spleefs the wool bridge NOW and calls record_recent_block_breaks_at!
        let mut broken = Vec::new();
        for z in 0..=15 {
            let pos = BlockPos::new(0, 63, z);
            server_world.set_air(0, 63, z);
            broken.push((pos, BlockState::new(block::WOOL, 0)));
        }
        engine.record_recent_block_breaks_at(WORLD, &broken, sim.base_ms);

        // For 1 RTT, client STILL sees wool bridge and runs + jumps off it!
        for i in 0..=rtt_ticks {
            let input = SimInput {
                forward: 1.0,
                sprint: true,
                jump: i == rtt_ticks.saturating_sub(1),
                ..Default::default()
            };
            engine.set_player_sprinting(uuid, input.sprint);
            engine.tick_decay(sim.tick + 10);
            if let Some(pkt) = sim.step_tick(&client_world, input) {
                let vs = engine.check_movement_with_pos_flag(
                    uuid,
                    WORLD,
                    pkt.loc,
                    &server_world,
                    pkt.now_ms,
                    pkt.tick + 10,
                    pkt.has_position,
                );
                assert_no_vertical_fp(&vs, &format!("spleef_1rtt rtt={rtt_ms}ms tick={i}"));
            }
        }
        // Now client receives BlockChange and falls through the void
        for i in 0..15 {
            let vs = send_tick(&engine, uuid, &mut sim, &server_world, SimInput { forward: 1.0, ..Default::default() });
            assert_no_vertical_fp(&vs, &format!("spleef_post_fall rtt={rtt_ms}ms tick={i}"));
        }
    }

    // 2. Sponge / bucket removing water under swimming player (150ms RTT)
    {
        let mut client_world = AuditWorld::void();
        let mut server_world = AuditWorld::void();
        client_world.fill(-1, 60, -1, 1, 65, 1, BlockState::new(block::WATER, 0));
        server_world.fill(-1, 60, -1, 1, 65, 1, BlockState::new(block::WATER, 0));

        let start = Location::new(0.5, 62.5, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(150));
        let mut sim = VanillaClientSim::new(765, start);

        run_sim_ticks(&engine, uuid, &mut sim, &server_world, 4, |_, _| SimInput { jump: true, ..Default::default() }, "sponge_warmup");

        // Sponge removes all water on server
        let mut removed = Vec::new();
        for x in -1..=1 {
            for y in 60..=65 {
                for z in -1..=1 {
                    server_world.set_air(x, y, z);
                    removed.push((BlockPos::new(x, y, z), BlockState::new(block::WATER, 0)));
                }
            }
        }
        engine.record_recent_block_breaks_at(WORLD, &removed, sim.base_ms);

        // Client still swims in water for 3 ticks (150ms RTT)
        for i in 0..3 {
            engine.tick_decay(sim.tick + 10);
            if let Some(pkt) = sim.step_tick(&client_world, SimInput { jump: true, ..Default::default() }) {
                let vs = engine.check_movement_with_pos_flag(
                    uuid,
                    WORLD,
                    pkt.loc,
                    &server_world,
                    pkt.now_ms,
                    pkt.tick + 10,
                    pkt.has_position,
                );
                assert_no_vertical_fp(&vs, &format!("sponge_water_remove_1rtt tick={i}"));
            }
        }
        // Client receives water removal and falls
        for i in 0..12 {
            let vs = send_tick(&engine, uuid, &mut sim, &server_world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("sponge_water_post_fall tick={i}"));
        }
    }

    // 3. Breaking ladder under climbing player (150ms RTT)
    {
        let mut client_world = AuditWorld::flat_stone(59);
        let mut server_world = AuditWorld::flat_stone(59);
        for y in 60..=70 {
            client_world.set(0, y, 1, BlockState::new(block::STONE, 0));
            server_world.set(0, y, 1, BlockState::new(block::STONE, 0));
            client_world.set(0, y, 0, BlockState::new(block::LADDER, 2));
            server_world.set(0, y, 0, BlockState::new(block::LADDER, 2));
        }

        let start = Location::new(0.5, 62.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(340, start, Some(150));
        let mut sim = VanillaClientSim::new(340, start);
        run_sim_ticks(&engine, uuid, &mut sim, &server_world, 5, |_, _| SimInput { jump: true, forward: 1.0, ..Default::default() }, "ladder_warmup");

        let mut removed = Vec::new();
        for y in 60..=70 {
            server_world.set_air(0, y, 0);
            removed.push((BlockPos::new(0, y, 0), BlockState::new(block::LADDER, 2)));
        }
        engine.record_recent_block_breaks_at(WORLD, &removed, sim.base_ms);

        // Client keeps climbing for 3 ticks (150ms RTT)
        for i in 0..3 {
            engine.tick_decay(sim.tick + 10);
            if let Some(pkt) = sim.step_tick(&client_world, SimInput { jump: true, forward: 1.0, ..Default::default() }) {
                let vs = engine.check_movement_with_pos_flag(
                    uuid,
                    WORLD,
                    pkt.loc,
                    &server_world,
                    pkt.now_ms,
                    pkt.tick + 10,
                    pkt.has_position,
                );
                assert_no_vertical_fp(&vs, &format!("ladder_break_1rtt tick={i}"));
            }
        }
        // Client falls down after receiving BlockChange
        for i in 0..15 {
            let vs = send_tick(&engine, uuid, &mut sim, &server_world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("ladder_break_post_fall tick={i}"));
        }
    }

    // 4. Newly placed block (`record_recent_block_places`) overlapping legs must NOT drop ground support
    {
        let mut world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(765, start, Some(100));
        // Advance engine clock by sending one ground packet
        let vs0 = engine.check_movement(uuid, WORLD, start, &world, 1000, 10);
        assert_no_vertical_fp(&vs0, "recent_place_init");

        // Enemy places a full stone block right at player's legs (0, 64, 0)
        world.set(0, 64, 0, BlockState::new(block::STONE, 0));
        engine.record_recent_block_places(WORLD, &[BlockPos::new(0, 64, 0)]);

        // Player stays standing at y=64.0 for 4 ticks (200ms) while client hasn't received the block yet
        for i in 1..=4 {
            let loc = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
            let vs = engine.check_movement(uuid, WORLD, loc, &world, 1000 + i * 50, 10 + i);
            assert_no_vertical_fp(&vs, &format!("recent_place_legs_support tick={i}"));
            assert!(
                !vs.iter().any(|v| v.check == CheckType::Phase),
                "Phase FP on newly placed block overlapping legs: {vs:#?}"
            );
        }
    }
}

#[test]
fn fp_all_fixed_block_collision_heights_across_protocols() {
    // 1. CACTUS (81) at by + 0.9375 (1.8.9 & 1.21.4)
    for &proto in &[47, 769] {
        let mut world = AuditWorld::flat_stone(62);
        world.set(0, 63, 0, BlockState::new(block::CACTUS, 0));
        let start = Location::new(0.5, 63.9375, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);
        run_sim_ticks(
            &engine,
            uuid,
            &mut sim,
            &world,
            25,
            |i, _| SimInput {
                jump: i == 3,
                ..Default::default()
            },
            &format!("cactus_0.9375 proto={proto}"),
        );
        assert!((sim.y - 63.9375).abs() < 1e-4, "Expected cactus height 63.9375, got {}", sim.y);
    }

    // 2. CAULDRON (118): 0.3125 (<1.13: 47, 340) AND 0.25 (>=1.13: 404, 498, 765, 769)
    for &(proto, expected_h) in &[
        (47, 0.3125),
        (340, 0.3125),
        (404, 0.25),
        (498, 0.25),
        (765, 0.25),
        (769, 0.25),
    ] {
        let mut world = AuditWorld::flat_stone(63);
        world.set(0, 64, 0, BlockState::new(block::CAULDRON, 0));
        let start = Location::new(0.5, 64.0 + expected_h, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);
        run_sim_ticks(
            &engine,
            uuid,
            &mut sim,
            &world,
            25,
            |i, _| SimInput {
                jump: i == 3,
                ..Default::default()
            },
            &format!("cauldron_{expected_h} proto={proto}"),
        );
        assert!(
            (sim.y - (64.0 + expected_h)).abs() < 1e-4,
            "Expected cauldron floor {}, got {}",
            64.0 + expected_h,
            sim.y
        );
    }

    // 3. HOPPER (154): 0.625 (47, 340) AND 0.6875 (404, 769) + stepping bowl -> rim (1.0) -> slab (1.5)
    for &(proto, bowl_h) in &[(47, 0.625), (340, 0.625), (404, 0.6875), (769, 0.6875)] {
        let mut world = AuditWorld::flat_stone(63);
        world.set(0, 64, 0, BlockState::new(block::HOPPER, 0));
        world.set(0, 65, 1, BlockState::new(block::STONE_SLAB, 0)); // slab top = 65.5
        world.set(0, 64, 1, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0 + bowl_h, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);

        // Stand & jump in bowl, then walk +Z onto rim (65.0) and step up onto slab (65.5)
        let mut hit_rim = false;
        let mut hit_slab = false;
        for i in 0..45 {
            let input = SimInput {
                forward: if i >= 18 { 1.0 } else { 0.0 },
                jump: i == 2,
                yaw: 0.0,
                ..Default::default()
            };
            let vs = send_tick(&engine, uuid, &mut sim, &world, input);
            assert_no_vertical_fp(&vs, &format!("hopper_bowl_rim_slab proto={proto} tick={i} y={:.4}", sim.y));
            if (sim.y - 65.0).abs() < 0.02 && sim.on_ground {
                hit_rim = true;
            }
            if (sim.y - 65.5).abs() < 0.02 && sim.on_ground {
                hit_slab = true;
            }
        }
        assert!(hit_rim && hit_slab, "Expected hopper bowl->rim->slab progression (proto={proto}, rim={hit_rim}, slab={hit_slab}, y={:.4})", sim.y);
    }

    // 4. FARMLAND (60): 1.0 (47, 110), BOTH 1.0 & 0.9375 (210), 0.9375 (340, 769) + stepping onto slab (64.5)
    for &(proto, full_override, expected_h) in &[
        (47, false, 1.0),
        (110, false, 1.0),
        (210, true, 1.0),
        (210, false, 0.9375),
        (340, false, 0.9375),
        (769, false, 0.9375),
    ] {
        let mut world = AuditWorld::flat_stone(62);
        world.farmland_full_height_override = full_override;
        world.set(0, 63, 0, BlockState::new(block::FARMLAND, 7));
        world.set(0, 63, 1, BlockState::new(block::STONE, 0));
        world.set(0, 64, 1, BlockState::new(block::STONE_SLAB, 0)); // slab top = 64.5 (+0.5625 from 63.9375!)
        let start = Location::new(0.5, 63.0 + expected_h, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);

        let mut reached_slab = false;
        for i in 0..35 {
            let input = SimInput {
                forward: if i >= 16 { 1.0 } else { 0.0 },
                jump: i == 2,
                yaw: 0.0,
                ..Default::default()
            };
            let vs = send_tick(&engine, uuid, &mut sim, &world, input);
            assert_no_vertical_fp(
                &vs,
                &format!("farmland_{expected_h}_to_slab proto={proto} tick={i} y={:.4}", sim.y),
            );
            if (sim.y - 64.5).abs() < 0.02 && sim.on_ground {
                reached_slab = true;
            }
        }
        assert!(reached_slab, "Failed to step farmland ({expected_h}) -> slab (proto={proto}, y={:.4})", sim.y);
    }

    // 5. Extended PISTON (33) & STICKY_PISTON (29) UP (meta = 0x09) at by + 0.75
    for &piston_id in &[block::PISTON, block::STICKY_PISTON] {
        for &proto in &[47, 769] {
            let mut world = AuditWorld::flat_stone(62);
            world.set(0, 63, 0, BlockState::new(piston_id, 0x09));
            let start = Location::new(0.5, 63.75, 0.5, 0.0, 0.0, true);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
            let mut sim = VanillaClientSim::new(proto, start);
            run_sim_ticks(
                &engine,
                uuid,
                &mut sim,
                &world,
                25,
                |i, _| SimInput { jump: i == 2, ..Default::default() },
                &format!("extended_piston_{piston_id} proto={proto}"),
            );
            assert!((sim.y - 63.75).abs() < 1e-4);
        }
    }

    // 6. PISTON_HEAD (34): Down (meta=0, 0.25), Horizontal (meta=2..=5, 0.625), Up (meta=1, 1.0)
    for &(meta, stand_x, stand_z, expected_h) in &[
        // Down: stand on outer plate away from central rod [0.375..0.625] -> e.g. x=0.05 or test direct support
        (0_u8, 0.05, 0.05, 0.25),
        // Horizontal North (meta=2): stand on central rod at (0.5, 64.625, 0.65)
        (2_u8, 0.5, 0.65, 0.625),
        // Horizontal South (meta=3): stand on central rod at (0.5, 64.625, 0.35)
        (3_u8, 0.5, 0.35, 0.625),
        // Horizontal West (meta=4): stand on central rod at (0.65, 64.625, 0.5)
        (4_u8, 0.65, 0.5, 0.625),
        // Horizontal East (meta=5): stand on central rod at (0.35, 64.625, 0.5)
        (5_u8, 0.35, 0.5, 0.625),
        // Up (meta=1): stand on top plate at 1.0
        (1_u8, 0.5, 0.5, 1.0),
    ] {
        for &proto in &[47, 769] {
            let mut world = AuditWorld::void();
            world.set(0, 64, 0, BlockState::new(block::PISTON_HEAD, meta));
            let start = Location::new(stand_x, 64.0 + expected_h, stand_z, 0.0, 0.0, true);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
            let mut sim = VanillaClientSim::new(proto, start);
            run_sim_ticks(
                &engine,
                uuid,
                &mut sim,
                &world,
                25,
                |i, _| SimInput { jump: i == 2, ..Default::default() },
                &format!("piston_head_meta_{meta} proto={proto}"),
            );
            assert!(
                (sim.y - (64.0 + expected_h)).abs() < 1e-4,
                "Expected piston head meta={meta} height {}, got {}",
                64.0 + expected_h,
                sim.y
            );
        }
    }

    // 7. 1.8.9 floating 1-layer SNOW_LAYER(0) at by + 0.0, plus 2..8 layer SNOW_LAYER ceiling collision!
    {
        let mut world = AuditWorld::void();
        world.set(0, 64, 0, BlockState::new(block::SNOW_LAYER, 0));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(47, start, Some(40));
        let mut sim = VanillaClientSim::new(47, start);
        run_sim_ticks(
            &engine,
            uuid,
            &mut sim,
            &world,
            25,
            |i, _| SimInput { jump: i == 2, ..Default::default() },
            "1_8_9_floating_snow_layer_0",
        );
        assert!((sim.y - 64.0).abs() < 1e-4);
    }

    for meta in 1..=7_u8 {
        for &proto in &[47, 769] {
            let mut world = AuditWorld::flat_stone(63);
            // Place 2..8-layer snow at y=66 directly above standing player (head at 65.8, ceiling at 66.0!)
            world.set(0, 66, 0, BlockState::new(block::SNOW_LAYER, meta));
            let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
            let mut sim = VanillaClientSim::new(proto, start);
            run_sim_ticks(
                &engine,
                uuid,
                &mut sim,
                &world,
                25,
                |i, _| SimInput { jump: i == 2 || i == 10, ..Default::default() },
                &format!("snow_layer_ceiling_meta_{meta} proto={proto}"),
            );
            assert!(sim.y <= 64.25, "Expected snow ceiling bonk at 64.20");
        }
    }
}

#[test]
fn fp_levitation_and_slow_falling_expiry_and_jump_boost_5_ledge() {
    let world = AuditWorld::flat_stone(63);

    // 1. Levitation (25) & Slow Falling (28) expiration at 0ms & 200ms ping, via both remove_potion_effect & apply(..., 0)
    for &effect_id in &[25_i8, 28_i8] {
        for &ping_ms in &[0_u32, 200_u32] {
            for &use_apply_zero in &[false, true] {
                let proto = if effect_id == 28 { 765 } else { 340 };
                let start_y = if effect_id == 28 { 95.0 } else { 64.0 };
                let start = Location::new(0.5, start_y, 0.5, 0.0, 0.0, effect_id == 25);
                let (engine, uuid) = new_engine_with_player(proto, start, Some(ping_ms));
                let mut sim = VanillaClientSim::new(proto, start);

                engine.apply_potion_effect(uuid, effect_id, 0, 100);
                if effect_id == 25 {
                    sim.levitation_level = 1;
                } else {
                    sim.slow_falling_active = true;
                }

                // Move under effect for 8 ticks
                run_sim_ticks(
                    &engine,
                    uuid,
                    &mut sim,
                    &world,
                    8,
                    |_, _| SimInput::default(),
                    &format!("potion_{effect_id}_active ping={ping_ms}"),
                );

                // Server removes potion NOW
                if use_apply_zero {
                    engine.apply_potion_effect(uuid, effect_id, 0, 0);
                } else {
                    engine.remove_potion_effect(uuid, effect_id);
                }

                // Client continues with potion for 1 RTT (0 ticks at 0ms, 4 ticks at 200ms),
                // then removes it (exact 1-tick post-move gravity transition!), then falls to ground!
                let rtt_ticks = ping_ms.div_ceil(50) as usize;
                for i in 0..60 {
                    if i == rtt_ticks {
                        sim.levitation_level = 0;
                        sim.slow_falling_active = false;
                    }
                    let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
                    assert_no_vertical_fp(
                        &vs,
                        &format!(
                            "potion_{effect_id}_expiry ping={ping_ms} apply0={use_apply_zero} tick={i} y={:.4} vy={:.4}",
                            sim.y, sim.vy
                        ),
                    );
                }
            }
        }
    }

    // 2. Jump Boost V landing onto a 2-block ledge after mid-jump expiry
    for &proto in &[47, 340, 765, 769] {
        let mut ledge_world = AuditWorld::flat_stone(63);
        // 2-block-tall ledge at z = 2..=12 (y = 64 and 65 -> top surface 66.0!)
        ledge_world.fill(-1, 64, 2, 1, 65, 12, BlockState::new(block::STONE, 0));

        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
        let mut sim = VanillaClientSim::new(proto, start);

        // Apply Jump Boost V (amplifier 4) with short duration (2 ticks) so it expires mid-jump!
        engine.apply_potion_effect(uuid, 8, 4, 2);
        sim.jump_level = 5;

        let mut landed_on_ledge = false;
        for i in 0..35 {
            if i == 2 {
                sim.jump_level = 0;
            }
            let input = SimInput {
                forward: 1.0,
                sprint: true,
                jump: i == 0,
                yaw: 0.0,
                ..Default::default()
            };
            let vs = send_tick(&engine, uuid, &mut sim, &ledge_world, input);
            assert_no_vertical_fp(
                &vs,
                &format!("jump_boost_5_ledge_expiry proto={proto} tick={i} y={:.4} vy={:.4}", sim.y, sim.vy),
            );
            if sim.on_ground && (sim.y - 66.0).abs() < 0.05 {
                landed_on_ledge = true;
            }
        }
        assert!(landed_on_ledge, "Failed to land on 2-block ledge with Jump Boost V (proto={proto})");
    }
}

#[test]
fn fp_high_speed_slime_bounce_graze_ledge_and_trapdoor_and_bed_multi_bounce() {
    // 1. High-speed upward Slime bounce grazing past a ledge at tick 5+ without wiping predicted_vy
    for &proto in &[47, 340, 765, 769] {
        let mut world = AuditWorld::flat_stone(63);
        world.set(0, 63, 0, BlockState::new(block::SLIME, 0));
        // Place a ledge at (1, 71, 0) whose top is 72.0 — player bounces straight up from 64.0
        // at x = 0.72 (horizontally overlapping x=1.0 within 0.3? Wait: x=0.72 has max_x=1.02,
        // so at y=72.0 it would clip! To GRAZE vertically within 0.15 of block top 72.0 with
        // to_supported = true while NOT colliding with the block, pass right over its edge at
        // x=0.71 after clearing y=72.0, or walk slightly into +X during upward flight!).
        world.set(1, 71, 0, BlockState::new(block::STONE, 0));

        // Fall from y = 96.0 onto Slime at y = 63 (surface 64.0) -> impact vy ~ -2.1 -> huge bounce!
        let start = Location::new(0.5, 96.0, 0.5, -90.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
        let mut sim = VanillaClientSim::new(proto, start);

        let mut bounced = false;
        let mut grazed_at_high_vy = false;
        for i in 0..95 {
            // Once ascending past y=71.8 (tick 5+ after bounce, well after slime_grace_ticks=4 expires!),
            // strafe slightly toward +X so player hitbox overlaps ledge (1, 71, 0) at y ~ 72.05 while vy > 0.5!
            let input = SimInput {
                forward: if bounced && sim.y > 71.0 && sim.y < 74.0 && sim.x < 0.75 {
                    1.0
                } else {
                    0.0
                },
                yaw: -90.0, // +X
                ..Default::default()
            };
            let prev_vy = sim.vy;
            let vs = send_tick(&engine, uuid, &mut sim, &world, input);
            assert_no_vertical_fp(
                &vs,
                &format!(
                    "slime_high_speed_graze proto={proto} tick={i} x={:.3} y={:.4} vy={:.4}",
                    sim.x, sim.y, sim.vy
                ),
            );
            if prev_vy < -0.5 && sim.vy > 0.5 {
                bounced = true;
            }
            if bounced && sim.x >= 0.701 && (sim.y - 72.0).abs() <= 0.15 && sim.vy > 0.35 {
                grazed_at_high_vy = true;
            }
        }
        assert!(bounced, "Player never bounced off slime (proto={proto})");
        // Verify exact graze scenario deterministically too (even if continuous y skipped 72.0 +/- 0.15)
        if !grazed_at_high_vy {
            let mut w2 = AuditWorld::flat_stone(63);
            w2.set(0, 63, 0, BlockState::new(block::SLIME, 0));
            // Compute exact y of tick 5 after bounce from y=96 so we place ledge right there!
            let mut probe = VanillaClientSim::new(proto, Location::new(0.5, 96.0, 0.5, -90.0, 0.0, false));
            let mut bounce_tick = None;
            let mut target_y = None;
            for t in 0..80 {
                let pv = probe.vy;
                probe.step_tick(&w2, SimInput::default());
                if pv < -0.5 && probe.vy > 0.5 && bounce_tick.is_none() {
                    bounce_tick = Some(t);
                }
                if let Some(bt) = bounce_tick {
                    if t == bt + 6 {
                        target_y = Some(probe.y);
                        break;
                    }
                }
            }
            if let Some(ty) = target_y {
                let ledge_by = (ty.floor() as i32) - 1;
                // Adjust ledge height with slab if fractional part >= 0.5 so surface is within 0.15 of ty!
                let frac = ty - ty.floor();
                if (0.45..=0.60).contains(&frac) {
                    w2.set(1, ledge_by + 1, 0, BlockState::new(block::STONE_SLAB, 0));
                } else {
                    w2.set(1, ledge_by, 0, BlockState::new(block::STONE, 0));
                }
                let (e2, u2) = new_engine_with_player(proto, Location::new(0.5, 96.0, 0.5, -90.0, 0.0, false), Some(50));
                let mut s2 = VanillaClientSim::new(proto, Location::new(0.5, 96.0, 0.5, -90.0, 0.0, false));
                let mut b2 = false;
                for i in 0..95 {
                    let input = SimInput {
                        forward: if b2 && s2.y > ty - 1.0 && s2.x < 0.78 { 1.0 } else { 0.0 },
                        yaw: -90.0,
                        ..Default::default()
                    };
                    let pv = s2.vy;
                    let vs = send_tick(&e2, u2, &mut s2, &w2, input);
                    assert_no_vertical_fp(&vs, &format!("slime_exact_graze proto={proto} tick={i} y={:.4} vy={:.4}", s2.y, s2.vy));
                    if pv < -0.5 && s2.vy > 0.5 {
                        b2 = true;
                    }
                }
            }
        }
    }

    // 2. Slime block bounce through closed bottom trapdoor (0.1875) + multi-bounce Slime sequence
    for &proto in &[47, 340, 765, 769] {
        let mut world = AuditWorld::flat_stone(62);
        world.set(0, 63, 0, BlockState::new(block::SLIME, 0));
        world.set(0, 64, 0, BlockState::new(block::TRAPDOOR, 0)); // closed bottom trapdoor (0.1875)

        let start = Location::new(0.5, 78.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);

        let mut bounce_count = 0;
        for i in 0..140 {
            let prev_vy = sim.vy;
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(
                &vs,
                &format!("slime_trapdoor_multibounce proto={proto} tick={i} y={:.4} vy={:.4}", sim.y, sim.vy),
            );
            if prev_vy < -0.2 && sim.vy > 0.2 {
                bounce_count += 1;
            }
        }
        assert!(
            bounce_count >= 3,
            "Expected >= 3 bounces on slime through closed bottom trapdoor (proto={proto}, got {bounce_count})"
        );
    }

    // 3. Multi-bounce Bed sequence on 1.12+ (340, 765, 769, 778)
    for &proto in &[340, 765, 769, 778] {
        let mut world = AuditWorld::flat_stone(63);
        world.set(0, 64, 0, BlockState::new(block::BED, 0));
        let start = Location::new(0.5, 82.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);

        let mut bounce_count = 0;
        for i in 0..110 {
            let prev_vy = sim.vy;
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(
                &vs,
                &format!("bed_multibounce proto={proto} tick={i} y={:.4} vy={:.4}", sim.y, sim.vy),
            );
            if prev_vy < -0.15 && sim.vy > 0.15 {
                bounce_count += 1;
            }
        }
        assert!(
            bounce_count >= 2,
            "Expected >= 2 bed bounces on 1.12+ (proto={proto}, got {bounce_count})"
        );
    }
}

#[test]
fn fp_ceiling_collision_variants_2blk_2_5blk_crouch_crawl_sneak() {
    // 1. 2-block ceiling (stone at y=66, floor at 64.0)
    for &proto in &[47, 340, 765, 769] {
        let mut world = AuditWorld::flat_stone(63);
        world.fill(-1, 66, -1, 1, 66, 1, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);
        run_sim_ticks(
            &engine,
            uuid,
            &mut sim,
            &world,
            30,
            |i, _| SimInput {
                forward: 1.0,
                sprint: true,
                jump: i % 5 == 1,
                ..Default::default()
            },
            &format!("ceiling_2_block proto={proto}"),
        );
    }

    // 2. 2.5-block upper-slab ceiling (upper slab at y=66 -> ceiling bottom at 66.5 -> dy = +0.42, +0.28 bonk, -0.0784, -0.1552)
    for &proto in &[47, 340, 765, 769] {
        let mut world = AuditWorld::flat_stone(63);
        world.fill(-1, 66, -1, 1, 66, 1, BlockState::new(block::STONE_SLAB, 0x08)); // upper slab [66.5..67.0]
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);

        let mut saw_028_bonk = false;
        let mut saw_00784_after = false;
        for i in 0..30 {
            let prev_y = sim.y;
            let vs = send_tick(
                &engine,
                uuid,
                &mut sim,
                &world,
                SimInput {
                    jump: i == 2 || i == 15,
                    ..Default::default()
                },
            );
            let dy = sim.y - prev_y;
            assert_no_vertical_fp(
                &vs,
                &format!("ceiling_2_5_upper_slab proto={proto} tick={i} dy={dy:.4} y={:.4}", sim.y),
            );
            if (dy - 0.28).abs() < 0.01 {
                saw_028_bonk = true;
            } else if saw_028_bonk && (dy - (-0.0784)).abs() < 0.01 {
                saw_00784_after = true;
            }
        }
        assert!(
            saw_028_bonk && saw_00784_after,
            "Expected exact 2.5-block upper-slab bonk dy=+0.28 -> -0.0784 (proto={proto})"
        );
    }

    // 3. 1.14+ auto-crouch (1.5 height under 1.5-block ceiling: upper slab at y=65 -> [65.5..66.0])
    for &proto in &[498, 765, 769] {
        let mut world = AuditWorld::flat_stone(63);
        world.fill(-1, 65, -1, 1, 65, 4, BlockState::new(block::STONE_SLAB, 0x08));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);
        sim.forced_height = Some(1.5);
        run_sim_ticks(
            &engine,
            uuid,
            &mut sim,
            &world,
            25,
            |i, _| SimInput {
                forward: 1.0,
                jump: i % 4 == 1,
                ..Default::default()
            },
            &format!("1_14_auto_crouch_1_5 proto={proto}"),
        );
    }

    // 4. 1.14+ crawl (0.6 height under 1-block ceiling: stone at y=65 -> ceiling bottom 65.0)
    for &proto in &[498, 765, 769] {
        let mut world = AuditWorld::flat_stone(63);
        world.fill(-1, 65, -1, 1, 65, 4, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);
        sim.forced_height = Some(0.6);
        run_sim_ticks(
            &engine,
            uuid,
            &mut sim,
            &world,
            25,
            |i, _| SimInput {
                forward: 1.0,
                jump: i == 2 || i == 12,
                ..Default::default()
            },
            &format!("1_14_crawl_0_6 proto={proto}"),
        );
    }

    // 5. 1.9–1.13 sneak (1.65 height under lower ceiling at y=66 or upper slab + sneak jump)
    for &proto in &[110, 340, 404] {
        let mut world = AuditWorld::flat_stone(63);
        // Ceiling bottom at 66.0 -> sneaking player (1.65) jumps +0.35 -> bonks at 64.35 -> -0.0784!
        world.fill(-1, 66, -1, 1, 66, 4, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);
        run_sim_ticks(
            &engine,
            uuid,
            &mut sim,
            &world,
            30,
            |i, _| SimInput {
                forward: 1.0,
                sneak: true,
                jump: i == 2 || i == 15,
                ..Default::default()
            },
            &format!("1_9_to_1_13_sneak_1_65 proto={proto}"),
        );
    }
}

#[test]
fn fp_tall_block_step_jumps_fence_chest_trapdoor_enchanting() {
    for &proto in &[47, 340, 765, 769] {
        // 1. Full block (64.0) -> fence (64.5, fence at y=63) step-jump
        {
            let mut world = AuditWorld::flat_stone(63);
            world.set(0, 63, 1, BlockState::new(block::FENCE, 0)); // top = 64.5
            let start = Location::new(0.5, 64.0, 0.65, 0.0, 0.0, true);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
            let mut sim = VanillaClientSim::new(proto, start);
            run_sim_ticks(
                &engine,
                uuid,
                &mut sim,
                &world,
                25,
                |i, _| SimInput {
                    forward: 1.0,
                    sprint: true,
                    jump: i == 1,
                    ..Default::default()
                },
                &format!("step_jump_full_to_fence proto={proto}"),
            );
        }

        // 2. Chest (63.875) -> full block (64.0) step-jump
        {
            let mut world = AuditWorld::flat_stone(62);
            world.set(0, 63, 0, BlockState::new(block::CHEST, 2)); // top = 63.875
            world.set(0, 63, 1, BlockState::new(block::STONE, 0)); // top = 64.0
            world.set(0, 63, 2, BlockState::new(block::STONE, 0));
            let start = Location::new(0.5, 63.875, 0.60, 0.0, 0.0, true);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
            let mut sim = VanillaClientSim::new(proto, start);
            run_sim_ticks(
                &engine,
                uuid,
                &mut sim,
                &world,
                25,
                |i, _| SimInput {
                    forward: 1.0,
                    sprint: true,
                    jump: i == 1,
                    ..Default::default()
                },
                &format!("step_jump_chest_to_full proto={proto}"),
            );
        }

        // 3. Trapdoor (64.1875) -> enchanting table (64.75, delta = +0.5625) step-jump
        {
            let mut world = AuditWorld::flat_stone(63);
            world.set(0, 64, 0, BlockState::new(block::TRAPDOOR, 0)); // top = 64.1875
            world.set(0, 64, 1, BlockState::new(block::ENCHANTING_TABLE, 0)); // top = 64.75
            let start = Location::new(0.5, 64.1875, 0.65, 0.0, 0.0, true);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
            let mut sim = VanillaClientSim::new(proto, start);
            run_sim_ticks(
                &engine,
                uuid,
                &mut sim,
                &world,
                25,
                |i, _| SimInput {
                    forward: 1.0,
                    sprint: true,
                    jump: i == 1,
                    ..Default::default()
                },
                &format!("step_jump_trapdoor_to_enchanting proto={proto}"),
            );
        }
    }
}

#[test]
fn fp_vanilla_003_position_skip_with_35ms_tcp_jitter() {
    let world = AuditWorld::flat_stone(63);
    let protocols = [47, 340, 754, 765, 769];

    for &proto in &protocols {
        for &skip_mode_1_9 in &[false, true] {
            if proto < 107 && skip_mode_1_9 {
                continue;
            }
            // 1. Straight-up jumps (5 jumps in a row) with 35ms TCP jitter
            {
                let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
                let (engine, uuid) = new_engine_with_player(proto, start, Some(60));
                let mut sim = VanillaClientSim::new(proto, start);
                sim.jitter_max_ms = 35;
                sim.skip_packet_on_1_9_stationary = skip_mode_1_9;

                run_sim_ticks(
                    &engine,
                    uuid,
                    &mut sim,
                    &world,
                    90,
                    |i, s| SimInput {
                        jump: s.on_ground && i % 16 == 2,
                        ..Default::default()
                    },
                    &format!("003_straight_up_jitter proto={proto} skip19={skip_mode_1_9}"),
                );
            }

            // 2. Slow walk-jumps (sneaking tiny forward tap so apex dist_sq <= 9e-4!) with 35ms jitter
            {
                let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
                let (engine, uuid) = new_engine_with_player(proto, start, Some(60));
                let mut sim = VanillaClientSim::new(proto, start);
                sim.jitter_max_ms = 35;
                sim.skip_packet_on_1_9_stationary = skip_mode_1_9;

                run_sim_ticks(
                    &engine,
                    uuid,
                    &mut sim,
                    &world,
                    90,
                    |i, s| SimInput {
                        // Brief forward tap on takeoff only so horizontal speed decays < 0.02 at apex
                        forward: if i % 16 == 2 { 0.4 } else { 0.0 },
                        sneak: true,
                        jump: s.on_ground && i % 16 == 2,
                        ..Default::default()
                    },
                    &format!("003_slow_walk_jump_jitter proto={proto} skip19={skip_mode_1_9}"),
                );
            }
        }
    }
}

#[test]
fn fp_unloaded_chunk_freeze_1_13_hover_and_1_8_9_sink() {
    // 1. 1.13+ client hovers dy = 0.0 while chunk unloaded, then falls when loaded
    for &proto in &[404, 765, 769, 778] {
        let mut world = AuditWorld::flat_stone(63);
        // Start on a loaded platform at (18, 79, 8) (chunk 1,0), step into unloaded chunk (0,0) at x=15.5!
        world.set(18, 79, 8, BlockState::new(block::STONE, 0));
        let start = Location::new(18.5, 80.0, 8.5, 90.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
        let mut sim = VanillaClientSim::new(proto, start);
        // Burn 2 normal loaded ticks so initial spawn flags are completely consumed
        run_sim_ticks(&engine, uuid, &mut sim, &world, 2, |_, _| SimInput::default(), &format!("unloaded_pre_1_13 proto={proto}"));
        // Now walk off the stone platform at x=18 into air (x < 17.7) and unload chunk (1,0) mid-air!
        run_sim_ticks(&engine, uuid, &mut sim, &world, 8, |_, _| SimInput { forward: 1.0, yaw: 90.0, ..Default::default() }, &format!("unloaded_walkoff_1_13 proto={proto}"));
        assert!(!sim.on_ground, "Expected player to have walked off platform into mid-air, pos=({:.3},{:.3})", sim.x, sim.y);
        world.unload_chunk(1, 0);
        let frozen_y = sim.y;

        for i in 0..30 {
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("unloaded_chunk_hover proto={proto} tick={i}"));
        }
        assert!((sim.y - frozen_y).abs() < 1e-6);

        // Chunk loads -> normal fall to ground
        world.load_chunk(1, 0);
        for i in 0..45 {
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("loaded_chunk_post_hover_fall proto={proto} tick={i}"));
        }
        assert!(sim.on_ground && (sim.y - 64.0).abs() < 0.05);
    }

    // 2. 1.8.9 client sinks -0.1 per tick while chunk unloaded, then falls when loaded
    {
        let mut world = AuditWorld::flat_stone(63);
        world.unload_chunk(0, 0);
        let start = Location::new(8.5, 85.0, 8.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(47, start, Some(50));
        let mut sim = VanillaClientSim::new(47, start);

        for i in 0..30 {
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("unloaded_chunk_1_8_9_sink tick={i}"));
        }
        assert!(sim.y < 83.0 && sim.y > 80.0);

        world.load_chunk(0, 0);
        for i in 0..45 {
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("loaded_chunk_1_8_9_fall tick={i}"));
        }
        assert!(sim.on_ground && (sim.y - 64.0).abs() < 0.05);
    }
}

#[test]
fn fp_falling_flush_at_x_1_70_past_ledge_slab_pane_and_safe_ground_integrity() {
    let obstacles: &[(&str, BlockState)] = &[
        ("full_ledge", BlockState::new(block::STONE, 0)),
        ("lower_slab", BlockState::new(block::STONE_SLAB, 0)),
        ("glass_pane", BlockState::new(block::GLASS_PANE, 0)),
    ];

    for &(obs_name, obs_state) in obstacles {
        for &proto in &[47, 765, 769] {
            let mut world = AuditWorld::flat_stone(49);
            // Put obstacle at bx=2, by=64 (x in [2.0, 3.0]). Player falls strictly flush at x=1.70 (max_x = 2.00)!
            world.set(2, 64, 0, obs_state);
            // Ground start platform at (0, 69, 0) so initial last_safe_ground is at y=70.0
            world.set(0, 69, 0, BlockState::new(block::STONE, 0));

            let start = Location::new(1.70, 72.0, 0.5, 0.0, 0.0, false);
            let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
            let mut sim = VanillaClientSim::new(proto, start);

            for i in 0..40 {
                let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
                assert_no_vertical_fp(
                    &vs,
                    &format!("flush_fall_1_70 {obs_name} proto={proto} tick={i} y={:.4}", sim.y),
                );
            }
            assert!(sim.on_ground && (sim.y - 50.0).abs() < 0.05);

            // Verify last_safe_ground was NOT poisoned to y=65.0 next to the ledge:
            // Replay a fall that stops at y=60.0 and triggers a setback — setback must NOT land at 65.0!
            let mut world2 = AuditWorld::flat_stone(49);
            world2.set(2, 64, 0, obs_state);
            world2.set(0, 71, 0, BlockState::new(block::STONE, 0)); // safe origin at y=72.0 (x in [0..1])
            let origin = Location::new(0.5, 72.0, 0.5, 0.0, 0.0, true);
            let (e2, u2) = new_engine_with_player(proto, origin, Some(40));
            let _ = e2.check_movement(u2, WORLD, origin, &world2, 1000, 10);
            // Walk off the ledge to x=1.70 cleanly across 4 ticks before falling flush past (2, 64, 0)
            let mut y = 72.0;
            let mut vy = 0.0;
            let mut t = 1000;
            let mut tick = 10;
            for step_x in [0.85_f64, 1.15, 1.45] {
                t += 50;
                tick += 1;
                if step_x > 1.30 {
                    vy = (vy - 0.08) * MC_GRAVITY_DRAG;
                    y += vy;
                }
                let vs = e2.check_movement(
                    u2,
                    WORLD,
                    Location::new(step_x, y, 0.5, 0.0, 0.0, step_x <= 1.30),
                    &world2,
                    t,
                    tick,
                );
                assert_no_vertical_fp(&vs, &format!("flush_fall_step_off {obs_name} x={step_x:.2}"));
            }
            // Now fall strictly flush at x=1.70 past (2, 64, 0) down to y=61.0
            while y > 61.0 {
                vy = (vy - 0.08) * MC_GRAVITY_DRAG;
                y += vy;
                t += 50;
                tick += 1;
                let vs = e2.check_movement(
                    u2,
                    WORLD,
                    Location::new(1.70, y, 0.5, 0.0, 0.0, false),
                    &world2,
                    t,
                    tick,
                );
                assert_no_vertical_fp(&vs, &format!("flush_fall_safe_ground_probe {obs_name} y={y:.3}"));
            }
            // Now trigger a Fly setback at y=60.5; safe setback must NOT be poisoned to ~64.5/65.0 mid-air!
            let mut setback_loc = None;
            for _ in 0..8 {
                t += 50;
                tick += 1;
                let vs = e2.check_movement(
                    u2,
                    WORLD,
                    Location::new(1.70, y, 0.5, 0.0, 0.0, false),
                    &world2,
                    t,
                    tick,
                );
                for v in vs {
                    if let Some(sb) = v.setback_to {
                        setback_loc = Some(sb);
                    }
                }
            }
            if let Some(sb) = setback_loc {
                assert!(
                    (sb.y - 65.0).abs() > 0.25 && (sb.y - 64.5).abs() > 0.25,
                    "last_safe_ground was poisoned by flush fall past {obs_name} at x=1.70! setback={sb:?}"
                );
            }
        }
    }
}

#[test]
fn fp_pillaring_terminal_fall_negative_y_mlg_clutches_gamemode_flight_eject_hotreload_decay() {
    // 1. Pillaring / tower-up 10 blocks
    for &proto in &[47, 765, 769] {
        let mut world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 90.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
        let mut sim = VanillaClientSim::new(proto, start);

        for pillar_y in 64..74 {
            // Jump straight up
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput { jump: true, pitch: 90.0, ..Default::default() });
            assert_no_vertical_fp(&vs, &format!("pillar_jump y={pillar_y} proto={proto}"));

            // Continue climbing until feet clear `pillar_y + 1` (around tick 4), then place block at `pillar_y`
            let mut placed = false;
            for i in 0..16 {
                if !placed && sim.y >= (pillar_y as f64) + 1.001 {
                    world.set(0, pillar_y, 0, BlockState::new(block::WOOL, 0));
                    engine.record_recent_block_places(WORLD, &[BlockPos::new(0, pillar_y, 0)]);
                    placed = true;
                }
                let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput { pitch: 90.0, ..Default::default() });
                assert_no_vertical_fp(&vs, &format!("pillar_land y={pillar_y} proto={proto} i={i} sim_y={:.4}", sim.y));
                if placed && sim.on_ground && (sim.y - (pillar_y as f64 + 1.0)).abs() < 0.02 {
                    break;
                }
            }
            assert!(
                placed && sim.on_ground && (sim.y - (pillar_y as f64 + 1.0)).abs() < 0.02,
                "Failed to pillar up to {} (proto={proto}, sim.y={:.4})",
                pillar_y + 1,
                sim.y
            );
        }
    }

    // 2. Terminal velocity 100-block fall (`vy -> -3.92`)
    for &proto in &[47, 765, 769] {
        let world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 164.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
        let mut sim = VanillaClientSim::new(proto, start);

        let mut min_vy = 0.0_f64;
        for i in 0..80 {
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("terminal_fall_100b proto={proto} tick={i} y={:.4} vy={:.4}", sim.y, sim.vy));
            if sim.vy < min_vy {
                min_vy = sim.vy;
            }
            if sim.on_ground {
                break;
            }
        }
        assert!(sim.on_ground && (sim.y - 64.0).abs() < 0.05);
        assert!(min_vy < -2.65, "Expected high terminal-approach fall speed (~ -2.75), got {min_vy:.3}");

        // Pure 400-block drop to confirm full `-3.92` terminal velocity convergence
        let start_high = Location::new(0.5, 500.0, 0.5, 0.0, 0.0, false);
        let (e_hi, u_hi) = new_engine_with_player(proto, start_high, Some(50));
        let mut s_hi = VanillaClientSim::new(proto, start_high);
        let mut deepest_vy = 0.0_f64;
        for i in 0..170 {
            let vs = send_tick(&e_hi, u_hi, &mut s_hi, &world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("terminal_fall_400b proto={proto} tick={i} vy={:.4}", s_hi.vy));
            deepest_vy = deepest_vy.min(s_hi.vy);
            if s_hi.on_ground {
                break;
            }
        }
        assert!(deepest_vy <= -3.75, "Expected terminal velocity near -3.92, got {deepest_vy:.4}");
    }

    // 3. Negative Y (`y = -50`) void fall (1.18+ / 1.21.4)
    {
        let world = AuditWorld::void();
        let start = Location::new(0.5, -10.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(769, start, Some(50));
        let mut sim = VanillaClientSim::new(769, start);
        for i in 0..45 {
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("negative_y_void_fall tick={i} y={:.3}", sim.y));
        }
        assert!(sim.y < -50.0, "Expected player to fall past y=-50, got {:.3}", sim.y);
    }

    // 4. MLG clutches from 30-block fall: water, cobweb, ladder, slime, bed (1.12+)
    let mlg_cases: &[(&str, i32, BlockState, i32)] = &[
        ("water_mlg", 47, BlockState::new(block::WATER, 0), 64),
        ("cobweb_mlg", 47, BlockState::new(block::WEB, 0), 64),
        ("ladder_mlg", 47, BlockState::new(block::LADDER, 2), 64),
        ("slime_mlg", 47, BlockState::new(block::SLIME, 0), 64),
        ("bed_mlg_1_12", 340, BlockState::new(block::BED, 0), 64),
    ];
    for &(label, proto, clutch_block, place_y) in mlg_cases {
        let mut world = AuditWorld::flat_stone(63);
        if label == "ladder_mlg" {
            world.set(0, 64, 1, BlockState::new(block::STONE, 0));
            world.set(0, 65, 1, BlockState::new(block::STONE, 0));
        }
        let start = Location::new(0.5, 94.0, 0.5, 0.0, 90.0, false);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(50));
        let mut sim = VanillaClientSim::new(proto, start);

        let mut placed = false;
        for i in 0..70 {
            if !placed && sim.y <= 67.5 {
                world.set(0, place_y, 0, clutch_block);
                if label == "ladder_mlg" {
                    world.set(0, place_y + 1, 0, clutch_block);
                }
                placed = true;
            }
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput { pitch: 90.0, ..Default::default() });
            assert_no_vertical_fp(&vs, &format!("{label} tick={i} y={:.4} vy={:.4}", sim.y, sim.vy));
        }
        assert!(placed, "Never reached MLG placement window for {label}");
    }

    // 5. Creative / Spectator -> Survival mid-air fall
    for &gm in &[GameMode::Creative, GameMode::Spectator] {
        let world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 90.0, 0.5, 0.0, 0.0, false);
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let uuid = Uuid::new_v4();
        engine.on_player_join(uuid, "GamemodeSwitch", WORLD, start, gm);
        engine.set_player_protocol(uuid, 765);
        engine.on_player_ping(uuid, 100);
        engine.set_player_flight(uuid, true, true);
        for t in 1..=6 {
            engine.tick_decay(t);
        }
        // Fly horizontally in Creative/Spectator for 5 ticks
        let mut t_ms = 1000_u64;
        for i in 0..5 {
            t_ms += 50;
            let loc = Location::new(0.5 + i as f64 * 0.4, 90.0, 0.5, 0.0, 0.0, false);
            let vs = engine.check_movement(uuid, WORLD, loc, &world, t_ms, 10 + i);
            assert_no_vertical_fp(&vs, &format!("gm_flying_{gm:?} tick={i}"));
        }
        // Switch to Survival mid-air; client still flies for 2 ticks (100ms RTT) before falling!
        engine.on_player_gamemode_change(uuid, GameMode::Survival);
        let mut sim = VanillaClientSim::new(765, Location::new(2.1, 90.0, 0.5, 0.0, 0.0, false));
        sim.base_ms = t_ms;
        sim.last_sent_ms = t_ms;
        sim.tick = 20;
        for i in 0..2 {
            t_ms += 50;
            engine.tick_decay(20 + i);
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(2.1 + (i + 1) as f64 * 0.3, 90.0, 0.5, 0.0, 0.0, false),
                &world,
                t_ms,
                20 + i,
            );
            assert_no_vertical_fp(&vs, &format!("gm_switch_1rtt_{gm:?} tick={i}"));
        }
        sim.x = 2.7;
        sim.last_reported_x = 2.7;
        sim.base_ms = t_ms;
        sim.last_sent_ms = t_ms;
        sim.tick = 25;
        for i in 0..50 {
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("gm_switch_fall_{gm:?} tick={i}"));
        }
        assert!(sim.on_ground && (sim.y - 64.0).abs() < 0.05);
    }

    // 6. `check_flight_ability(false)` mid-air
    {
        let world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 85.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(50));
        engine.set_player_flight(uuid, true, true);
        let vs_f = engine.check_movement(uuid, WORLD, start, &world, 1000, 10);
        assert_no_vertical_fp(&vs_f, "flight_ability_hover");

        // Player double-taps space to stop flying mid-air
        let vs_ability = engine.check_flight_ability(uuid, false);
        assert!(vs_ability.is_empty());

        let mut sim = VanillaClientSim::new(765, start);
        sim.base_ms = 1000;
        sim.last_sent_ms = 1000;
        sim.tick = 11;
        for i in 0..45 {
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("flight_ability_off_fall tick={i}"));
        }
        assert!(sim.on_ground && (sim.y - 64.0).abs() < 0.05);
    }

    // 7. High-ping `on_passenger_eject` (250ms)
    {
        let world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 76.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(250));
        engine.sync_passenger_position(uuid, WORLD, start, 1000);
        engine.on_passenger_eject(uuid, WORLD, Location::new(0.5, 76.5, 0.5, 0.0, 0.0, false), 1050);

        // 5 ticks (250ms RTT) of stale passenger/dismount drift before falling cleanly
        let mut t_ms = 1050_u64;
        for i in 0..5 {
            t_ms += 50;
            engine.tick_decay(15 + i);
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(0.5, 76.5, 0.5 + (i as f64) * 0.1, 0.0, 0.0, false),
                &world,
                t_ms,
                15 + i,
            );
            assert_no_vertical_fp(&vs, &format!("passenger_eject_250ms_rtt tick={i}"));
        }
        let mut sim = VanillaClientSim::new(765, Location::new(0.5, 76.5, 0.9, 0.0, 0.0, false));
        sim.base_ms = t_ms;
        sim.last_sent_ms = t_ms;
        sim.tick = 22;
        for i in 0..40 {
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("passenger_eject_fall tick={i}"));
        }
        assert!(sim.on_ground && (sim.y - 64.0).abs() < 0.05);
    }

    // 8. `enabled: false -> true` hot-reload mid-air
    {
        let world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let disabled_cfg = AnticheatConfig {
            enabled: false,
            ..Default::default()
        };
        let engine = AnticheatEngine::new(disabled_cfg);
        let uuid = Uuid::new_v4();
        engine.on_player_join(uuid, "HotReload", WORLD, start, GameMode::Survival);
        engine.set_player_protocol(uuid, 765);
        for t in 1..=6 {
            engine.tick_decay(t);
        }
        let mut sim = VanillaClientSim::new(765, start);

        // Jump while disabled; enable anticheat at tick 3 (mid-air ascent!)
        for i in 0..25 {
            if i == 3 {
                engine.update_config(AnticheatConfig::default());
            }
            let vs = send_tick(
                &engine,
                uuid,
                &mut sim,
                &world,
                SimInput {
                    forward: 1.0,
                    sprint: true,
                    jump: i == 0,
                    ..Default::default()
                },
            );
            assert_no_vertical_fp(&vs, &format!("hot_reload_midair tick={i}"));
        }
    }

    // 9. Fly VL decay (`tick_decay`)
    {
        let world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 75.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(47, start, Some(40));
        let mut t_ms = 1000_u64;
        let mut tick = 10_u64;
        // Hover to trigger at least one Fly violation
        let mut got_fly = false;
        for _ in 0..6 {
            t_ms += 50;
            tick += 1;
            let vs = engine.check_movement(uuid, WORLD, start, &world, t_ms, tick);
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                got_fly = true;
                break;
            }
        }
        assert!(got_fly, "Expected Fly VL before testing tick_decay");
        let initial_vl = *engine.get_violations(uuid).get(&CheckType::Fly).unwrap_or(&0.0);
        assert!(initial_vl > 0.0);

        let decay_interval = engine.config().vl_decay_interval_secs.saturating_mul(20);
        assert!(decay_interval > 0);
        // Advance enough decay intervals for VL to decay strictly to 0
        for step in 1..=10 {
            tick += decay_interval;
            engine.tick_decay(tick);
            let cur_vl = *engine.get_violations(uuid).get(&CheckType::Fly).unwrap_or(&0.0);
            if step == 1 {
                assert!(cur_vl < initial_vl, "Fly VL did not decay after 1 interval: {cur_vl} vs {initial_vl}");
            }
        }
        assert!(
            !engine.get_violations(uuid).contains_key(&CheckType::Fly),
            "Fly VL should decay completely to 0: {:?}",
            engine.get_violations(uuid)
        );
    }
}

// ============================================================================
// RANDOMIZED VANILLA MOVEMENT FUZZ TEST ACROSS ALL 12 PROTOCOLS
// ============================================================================

#[test]
fn fp_randomized_vanilla_movement_fuzz_all_12_protocols() {
    // Build a rich obstacle course containing slabs, stairs, fences, chests, cactus,
    // cauldrons, farmland, hoppers, ledges, and open flat stretches!
    let mut world = AuditWorld::flat_stone(63);

    // Deterministic parkour/mixed-terrain strips along +Z and +X
    // Strip 1: slabs & stairs (z = 2..12)
    world.set(0, 64, 3, BlockState::new(block::STONE_SLAB, 0));
    world.set(0, 64, 5, BlockState::new(block::OAK_STAIRS, 2)); // ascending +Z
    world.set(0, 64, 6, BlockState::new(block::STONE, 0));
    world.set(0, 65, 7, BlockState::new(block::STONE_SLAB, 0));
    world.set(0, 64, 7, BlockState::new(block::STONE, 0));
    world.set(0, 64, 9, BlockState::new(block::BED, 0));

    // Strip 2: fences, chests, cactus, farmland (x = 1..4)
    world.set(1, 63, 2, BlockState::new(block::FENCE, 0));
    world.set(1, 63, 3, BlockState::new(block::CHEST, 2));
    world.set(1, 63, 4, BlockState::new(block::FARMLAND, 7));
    world.set(1, 63, 5, BlockState::new(block::CACTUS, 0));
    world.set(2, 64, 2, BlockState::new(block::CAULDRON, 0));
    world.set(2, 64, 4, BlockState::new(block::HOPPER, 0));
    world.set(2, 64, 6, BlockState::new(block::ENCHANTING_TABLE, 0));
    world.set(2, 64, 7, BlockState::new(block::TRAPDOOR, 0));

    // Strip 3: ledge drops (x = -2..-1, elevated platform at y=66 dropping to 64)
    world.fill(-2, 64, 0, -1, 65, 4, BlockState::new(block::STONE, 0));
    world.set(-1, 66, 2, BlockState::new(block::STONE_SLAB, 0));

    let mut total_ticks = 0usize;
    let mut total_trajectories = 0usize;

    // 5 distinct randomized trajectories per protocol * 12 protocols = 60 trajectories (~7,200+ ticks!)
    for (p_idx, &proto) in ALL_PROTOCOLS.iter().enumerate() {
        for traj in 0..5_u64 {
            total_trajectories += 1;
            let seed = 0x51A7_93F1_0000_0000u64 ^ ((p_idx as u64) << 16) ^ (traj * 0x9E37_79B9);
            let mut rng = Rng64::new(seed);

            // Pick a valid starting spot & height
            let start = match traj % 5 {
                0 => Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),   // slabs & stairs run
                1 => Location::new(1.5, 64.0, 0.5, 0.0, 0.0, true),   // fence/chest/farmland/cactus run
                2 => Location::new(-1.5, 66.0, 0.5, 0.0, 0.0, true),  // ledge fall + parkour
                3 => Location::new(2.5, 64.0, 0.5, 0.0, 0.0, true),   // cauldron/hopper/enchant/trapdoor
                _ => Location::new(6.5, 64.0, 6.5, 0.0, 0.0, true),   // open flat + 0.03 straight-up jumps
            };

            let jitter_ms = rng.range_i32(0, 35) as u32;
            let jump_boost_level = rng.range_usize(0, 6) as u8; // 0..=5
            let (engine, uuid) = new_engine_with_player(proto, start, Some(40 + jitter_ms));
            let mut sim = VanillaClientSim::new(proto, start);
            sim.jitter_max_ms = jitter_ms;
            sim.skip_packet_on_1_9_stationary = rng.chance(0.5);

            if jump_boost_level > 0 {
                engine.apply_potion_effect(uuid, 8, (jump_boost_level - 1) as i8, 400);
                sim.jump_level = jump_boost_level;
            }

            let mut cur_yaw = start.yaw;
            let mut mode_ticks_left = 0usize;
            let mut mode = 0usize;

            for step in 0..120 {
                if mode_ticks_left == 0 {
                    mode = rng.range_usize(0, 5);
                    mode_ticks_left = rng.range_usize(8, 22);
                    if traj == 4 {
                        // Force plenty of straight-up & slow walk-jumps for 0.03 skip stress
                        mode = if rng.chance(0.5) { 2 } else { 3 };
                    } else if rng.chance(0.45) {
                        // Gentle yaw turn to keep player exploring the obstacle strip
                        cur_yaw += rng.range_i32(-35, 35) as f32;
                    }
                    // Keep player near the obstacle course bounds
                    if sim.z > 11.0 {
                        cur_yaw = 180.0;
                    } else if sim.z < -1.0 {
                        cur_yaw = 0.0;
                    } else if sim.x > 8.0 {
                        cur_yaw = 90.0;
                    } else if sim.x < -3.0 {
                        cur_yaw = -90.0;
                    }
                }
                mode_ticks_left -= 1;

                let input = match mode {
                    // Sprint-jump run
                    0 => SimInput {
                        forward: 1.0,
                        sprint: true,
                        jump: sim.on_ground && rng.chance(0.45),
                        yaw: cur_yaw,
                        ..Default::default()
                    },
                    // Walk-jump run
                    1 => SimInput {
                        forward: 1.0,
                        sprint: false,
                        jump: sim.on_ground && rng.chance(0.4),
                        yaw: cur_yaw,
                        ..Default::default()
                    },
                    // Straight-up jumps (triggers vanilla 0.03 skips!)
                    2 => SimInput {
                        forward: 0.0,
                        jump: sim.on_ground && rng.chance(0.5),
                        yaw: cur_yaw,
                        ..Default::default()
                    },
                    // Slow sneak-walk / slow walk-jump (triggers 0.03 skips with small horiz!)
                    3 => SimInput {
                        forward: if sim.on_ground { 0.5 } else { 0.0 },
                        sneak: true,
                        jump: sim.on_ground && rng.chance(0.45),
                        yaw: cur_yaw,
                        ..Default::default()
                    },
                    // Strafe + sprint-jump diagonal
                    _ => SimInput {
                        forward: 1.0,
                        strafe: if step % 2 == 0 { 0.6 } else { -0.6 },
                        sprint: true,
                        jump: sim.on_ground && rng.chance(0.35),
                        yaw: cur_yaw,
                        ..Default::default()
                    },
                };

                let vs = send_tick(&engine, uuid, &mut sim, &world, input);
                total_ticks += 1;
                assert_no_vertical_fp(
                    &vs,
                    &format!(
                        "fuzz_fp proto={proto} traj={traj} seed={seed:#x} jb={jump_boost_level} jitter={jitter_ms}ms step={step} pos=({:.3},{:.4},{:.3}) vy={:.4} g={}",
                        sim.x, sim.y, sim.z, sim.vy, sim.on_ground
                    ),
                );
            }
        }
    }

    assert!(total_trajectories >= 60, "Expected >= 60 fuzz trajectories");
    assert!(total_ticks >= 7000, "Expected >= 7000 fuzz ticks, ran {total_ticks}");
}

// ============================================================================
// PART 3: STRICT ANTI-BYPASS / TRUE-POSITIVE CHEAT SUITE
// ============================================================================

fn assert_flags_fly(flagged: bool, name: &str) {
    assert!(flagged, "BYPASS DETECTED: [{name}] did NOT trigger CheckType::Fly!");
}

#[test]
fn tp_hover_fly_and_stationary_no_position_hover_spam() {
    let world = AuditWorld::flat_stone(63);

    // 1. Hover Fly (dy = 0.0 mid-air) across multiple protocols
    for &proto in &[47, 340, 765, 769] {
        let start = Location::new(0.5, 75.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut flagged = false;
        for i in 1..=12 {
            let loc = Location::new(0.5 + (i as f64) * 0.2, 75.0, 0.5, 0.0, 0.0, false);
            let vs = engine.check_movement(uuid, WORLD, loc, &world, 1000 + i * 50, 10 + i);
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, &format!("hover_fly_dy_0 proto={proto}"));
    }

    // 2. Stationary `!has_position` (`Player { on_ground: false }`) mid-air hover spam
    for &proto in &[47, 340, 765, 769] {
        let start = Location::new(0.5, 75.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut flagged = false;
        for i in 1..=12 {
            let vs = engine.check_movement_with_pos_flag(
                uuid,
                WORLD,
                start,
                &world,
                1000 + i * 50,
                10 + i,
                false,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, &format!("stationary_no_pos_hover_spam proto={proto}"));
    }
}

#[test]
fn tp_slow_glide_upward_ascent_high_jump_air_jump_low_gravity_wall_climb_fastfall() {
    let world = AuditWorld::flat_stone(63);

    // 1. Slow-Glide (`dy = -0.05`, `dy = -0.10`, and 50% gravity)
    for &(label, mode) in &[("glide_-0.05", 0), ("glide_-0.10", 1), ("half_gravity_50pct", 2)] {
        let start = Location::new(0.5, 90.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(47, start, Some(40));
        let mut y = 90.0;
        let mut vy = 0.0;
        let mut flagged = false;
        for i in 1..=20 {
            let dy = match mode {
                0 => -0.05,
                1 => -0.10,
                _ => {
                    vy = (vy - 0.04) * MC_GRAVITY_DRAG;
                    vy
                }
            };
            y += dy;
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(0.5, y, 0.5, 0.0, 0.0, false),
                &world,
                1000 + i * 50,
                10 + i,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, label);
    }

    // 2. Upward Ascent (`dy = +0.25/tick` mid-air)
    {
        let start = Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        let mut y = 70.0;
        let mut flagged = false;
        for i in 1..=10 {
            y += 0.25;
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(0.5, y, 0.5, 0.0, 0.0, false),
                &world,
                1000 + i * 50,
                10 + i,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "upward_ascent_+0.25");
    }

    // 3. HighJump (`dy = +0.55` on flat stone)
    {
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(47, start, Some(40));
        let _ = engine.check_movement(uuid, WORLD, start, &world, 1000, 10);
        let vs = engine.check_movement(
            uuid,
            WORLD,
            Location::new(0.5, 64.55, 0.5, 0.0, 0.0, false),
            &world,
            1050,
            11,
        );
        assert_flags_fly(vs.iter().any(|v| v.check == CheckType::Fly), "high_jump_+0.55");
    }

    // 4. Mid-air Double-Jump / AirJump
    {
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        let mut sim = VanillaClientSim::new(765, start);
        // Legitimate jump for 5 ticks into mid-air
        run_sim_ticks(&engine, uuid, &mut sim, &world, 5, |i, _| SimInput { jump: i == 0, ..Default::default() }, "airjump_setup");
        // Now inject bogus mid-air +0.42 double-jump!
        let mut y = sim.y;
        let mut vy = 0.42;
        let mut t = sim.last_sent_ms;
        let mut tick = sim.tick + 10;
        let mut flagged = false;
        for _ in 0..4 {
            y += vy;
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
            t += 50;
            tick += 1;
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(sim.x, y, sim.z, 0.0, 0.0, false),
                &world,
                t,
                tick,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "midair_double_jump");
    }

    // 5. Low-Gravity drift (`+0.015/tick` and `+0.0299/tick` above expected gravity)
    for &drift in &[0.015_f64, 0.0299_f64] {
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(47, start, Some(40));
        let _ = engine.check_movement(uuid, WORLD, start, &world, 1000, 10);
        let mut y = 64.0;
        let mut vy = 0.42;
        let mut t = 1000_u64;
        let mut tick = 10_u64;
        let mut flagged = false;
        for i in 0..25 {
            if i > 0 {
                vy = (vy - 0.08) * MC_GRAVITY_DRAG + drift;
            }
            y += vy;
            if y < 64.0 {
                break;
            }
            t += 50;
            tick += 1;
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(0.5, y, 0.5, 0.0, 0.0, false),
                &world,
                t,
                tick,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, &format!("low_gravity_drift_+{drift}"));
    }

    // 6. 2-tick 1-block wall climb (`+0.42 -> +0.58` onto a 1-block ledge at z=1)
    {
        let mut w = AuditWorld::flat_stone(63);
        w.set(0, 64, 1, BlockState::new(block::STONE, 0)); // 1-block ledge top = 65.0
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(47, start, Some(40));
        let _ = engine.check_movement(uuid, WORLD, start, &w, 1000, 10);
        let vs1 = engine.check_movement(uuid, WORLD, Location::new(0.5, 64.42, 0.7, 0.0, 0.0, false), &w, 1050, 11);
        let vs2 = engine.check_movement(uuid, WORLD, Location::new(0.5, 65.00, 1.1, 0.0, 0.0, true), &w, 1100, 12);
        let flagged = vs1.iter().chain(vs2.iter()).any(|v| v.check == CheckType::Fly);
        assert_flags_fly(flagged, "2_tick_1_block_wall_climb_+0.42_+0.58");
    }

    // 7. FastFall (`dy = -0.80` without downward KB)
    {
        let start = Location::new(0.5, 95.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        let mut y = 95.0;
        let mut flagged = false;
        for i in 1..=8 {
            y -= 0.80;
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(0.5, y, 0.5, 0.0, 0.0, false),
                &world,
                1000 + i * 50,
                10 + i,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "fastfall_-0.80_no_kb");
    }
}

#[test]
fn tp_jesus_water_flowing_water_lava_and_upside_down_stair_shelf_hover() {
    // 1. Jesus on WATER, FLOWING_WATER, LAVA with BOTH on_ground = true AND false
    for &(label, liq_id) in &[
        ("jesus_water", block::WATER),
        ("jesus_flowing_water", block::FLOWING_WATER),
        ("jesus_lava", block::LAVA),
    ] {
        for &on_ground in &[true, false] {
            let mut world = AuditWorld::flat_stone(60);
            world.fill(-2, 61, -2, 10, 63, 2, BlockState::new(liq_id, 0));
            // Walking strictly on top of liquid surface (y = 64.0, feet at 64.001+ -> NOT inside liquid!)
            let start = Location::new(0.5, 64.0, 0.5, -90.0, 0.0, on_ground);
            let (engine, uuid) = new_engine_with_player(47, start, Some(40));
            let mut flagged = false;
            for i in 1..=12 {
                let loc = Location::new(0.5 + (i as f64) * 0.25, 64.0, 0.5, -90.0, 0.0, on_ground);
                let vs = engine.check_movement(uuid, WORLD, loc, &world, 1000 + i * 50, 10 + i);
                if vs.iter().any(|v| v.check == CheckType::Fly) {
                    flagged = true;
                    break;
                }
            }
            assert_flags_fly(flagged, &format!("{label} on_ground={on_ground}"));
        }
    }

    // 2. Upside-down stair `0.5` shelf hover (meta = 4 -> ONLY 1.0 top, NO 0.5 shelf!)
    for &proto in &[47, 765, 769] {
        let mut world = AuditWorld::void();
        world.set(0, 64, 0, BlockState::new(block::OAK_STAIRS, 4)); // upside-down stair
        let start = Location::new(0.5, 64.5, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut flagged = false;
        for i in 1..=12 {
            let loc = Location::new(0.5, 64.5, 0.5, 0.0, 0.0, false);
            let vs = engine.check_movement(uuid, WORLD, loc, &world, 1000 + i * 50, 10 + i);
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, &format!("upside_down_stair_0.5_shelf_hover proto={proto}"));
    }
}

#[test]
fn tp_kb_grace_hover_abuse_and_post_kb_double_boost() {
    let world = AuditWorld::flat_stone(63);

    // 1. KB-grace hover abuse: receive KB, then hover at dy = 0.0 mid-air while kb_grace_ticks > 0
    {
        let start = Location::new(0.5, 72.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(47, start, Some(50));
        engine.register_knockback(uuid, 0.5, 0.42, 0.0);

        // Tick 1: take the initial +0.42 KB impulse
        let mut t = 1050_u64;
        let mut tick = 11_u64;
        let _ = engine.check_movement(uuid, WORLD, Location::new(1.0, 72.42, 0.5, 0.0, 0.0, false), &world, t, tick);

        // Now abuse KB grace by hovering at dy = 0.0 mid-air!
        let mut flagged = false;
        for i in 1..=12 {
            t += 50;
            tick += 1;
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(1.0 + (i as f64) * 0.2, 72.42, 0.5, 0.0, 0.0, false),
                &world,
                t,
                tick,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "kb_grace_hover_abuse");
    }

    // 2. Post-KB double-boost: consume 1st mid-air KB, then send 2nd bogus mid-air boost!
    {
        let start = Location::new(0.5, 72.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(50));
        let _ = engine.check_movement(uuid, WORLD, start, &world, 1000, 10);
        engine.register_knockback(uuid, 0.3, 0.50, 0.0);

        // Tick 1: consume legitimate +0.50 KB impulse mid-air
        let vs1 = engine.check_movement(
            uuid,
            WORLD,
            Location::new(0.8, 72.50, 0.5, 0.0, 0.0, false),
            &world,
            1050,
            11,
        );
        assert_no_vertical_fp(&vs1, "post_kb_double_boost_first_kb");

        // Tick 2: cheat a 2nd mid-air +0.50 boost!
        let vs2 = engine.check_movement(
            uuid,
            WORLD,
            Location::new(1.1, 73.00, 0.5, 0.0, 0.0, false),
            &world,
            1100,
            12,
        );
        // Tick 3: continue boost in case buffer needed 1 more tick
        let vs3 = engine.check_movement(
            uuid,
            WORLD,
            Location::new(1.4, 73.50, 0.5, 0.0, 0.0, false),
            &world,
            1150,
            13,
        );
        let flagged = vs2.iter().chain(vs3.iter()).any(|v| v.check == CheckType::Fly);
        assert_flags_fly(flagged, "post_kb_double_boost");
    }
}

#[test]
fn tp_post_levitation_post_slow_falling_water_exit_and_117_fake_right_click_hover() {
    let world = AuditWorld::flat_stone(63);

    // 1. Post-Levitation sustained fly (after potion expires + 1-tick exit transition, tick 2+ hover must flag!)
    {
        let start = Location::new(0.5, 75.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(0));
        engine.apply_potion_effect(uuid, 25, 0, 2);
        // 1 active tick moving up by +0.05
        let _ = engine.check_movement(uuid, WORLD, Location::new(0.5, 75.05, 0.5, 0.0, 0.0, false), &world, 1050, 11);
        // Expire levitation (2 + 6 rtt tail ticks = 8 ticks)
        for t in 12..=22 {
            engine.tick_decay(t);
        }
        // Now levitation is completely expired; tick 1 is the 1-tick exit transition, tick 2+ hover MUST flag!
        let mut flagged = false;
        let mut y = 75.05;
        for i in 0..10 {
            if i == 0 {
                y += 0.04; // 1-tick exit transition
            }
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(0.5 + (i as f64) * 0.2, y, 0.5, 0.0, 0.0, false),
                &world,
                1100 + i * 50,
                23 + i,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "post_levitation_sustained_fly");
    }

    // 2. Post-SlowFalling sustained glide (after expiry + 1-tick exit transition, tick 2+ glide must flag!)
    {
        let start = Location::new(0.5, 95.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(0));
        engine.apply_potion_effect(uuid, 28, 0, 2);
        let _ = engine.check_movement(uuid, WORLD, Location::new(0.5, 94.95, 0.5, 0.0, 0.0, false), &world, 1050, 11);
        for t in 12..=22 {
            engine.tick_decay(t);
        }
        let mut flagged = false;
        let mut y = 94.95;
        for i in 0..10 {
            y -= 0.05; // sustained slow-falling glide after effect expired!
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(0.5, y, 0.5, 0.0, 0.0, false),
                &world,
                1100 + i * 50,
                23 + i,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "post_slow_falling_sustained_glide");
    }

    // 3. Water-exit sustained fly (after 1-tick +0.30 shoreline exit, tick 2+ hover/climb MUST flag!)
    {
        let mut w = AuditWorld::flat_stone(61);
        w.fill(0, 62, -1, 1, 63, 1, BlockState::new(block::WATER, 0));
        w.fill(2, 62, -1, 2, 63, 1, BlockState::new(block::STONE, 0));
        let start = Location::new(1.5, 63.85, 0.5, -90.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        let _ = engine.check_movement(uuid, WORLD, start, &w, 1000, 10);
        // Exit water with +0.30 to y = 64.15 (still prev_in_liq = true)
        let _ = engine.check_movement(uuid, WORLD, Location::new(1.5, 64.15, 0.5, -90.0, 0.0, false), &w, 1050, 11);
        // Tick 1 after leaving water: +0.30 wall-climb exit to 64.45 (legit 1-tick exit transition)
        let vs_exit = engine.check_movement(uuid, WORLD, Location::new(1.5, 64.45, 0.5, -90.0, 0.0, false), &w, 1100, 12);
        assert_no_vertical_fp(&vs_exit, "water_exit_legit_tick1");

        // Tick 2+: keep climbing +0.25/tick in mid-air -> MUST flag Fly!
        let mut flagged = false;
        let mut y = 64.45;
        for i in 1..=8 {
            y += 0.25;
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(1.5, y, 0.5, -90.0, 0.0, false),
                &w,
                1100 + i * 50,
                12 + i,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "water_exit_sustained_climb");
    }

    // 4. 1.17+ fake mid-air right-click hover spam (repeated zero-delta PosRot without moving)
    for &with_right_click in &[false, true] {
        let start = Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        // Fall 2 ticks so player is genuinely airborne with predicted_vy ~ -0.155
        let _ = engine.check_movement(uuid, WORLD, Location::new(0.5, 79.9216, 0.5, 0.0, 0.0, false), &world, 1050, 11);
        let hover_loc = Location::new(0.5, 79.7664, 0.5, 0.0, 0.0, false);
        let _ = engine.check_movement(uuid, WORLD, hover_loc, &world, 1100, 12);

        // Now spam repeated zero-delta PosRot packets at 50ms intervals (hovering mid-air!)
        let mut flagged = false;
        let mut t = 1100_u64;
        for i in 1..=16 {
            t += 50;
            if with_right_click {
                engine.record_right_click(uuid);
            }
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(hover_loc.x, hover_loc.y, hover_loc.z, i as f32, 0.0, false),
                &world,
                t,
                12 + i,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(
            flagged,
            &format!("1_17_fake_midair_right_click_hover_spam right_click={with_right_click}"),
        );
    }

    // 4b. Rapid 10ms bursts of fake right-click zero-delta PosRot hover spam
    {
        let start = Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        let _ = engine.check_movement(uuid, WORLD, Location::new(0.5, 79.9216, 0.5, 0.0, 0.0, false), &world, 1050, 11);
        let hover_loc = Location::new(0.5, 79.7664, 0.5, 0.0, 0.0, false);
        let _ = engine.check_movement(uuid, WORLD, hover_loc, &world, 1100, 12);

        let mut flagged = false;
        let mut t = 1100_u64;
        for i in 1..=30 {
            t += 10;
            engine.record_right_click(uuid);
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(hover_loc.x, hover_loc.y, hover_loc.z, i as f32 * 0.5, 0.0, false),
                &world,
                t,
                12 + (i / 5),
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "1_17_rapid_10ms_right_click_hover_spam");
    }
}

// Sanity check that public collision helper exports agree with protocol table across versions
#[test]
fn sanity_block_collision_exports_and_bouncy_surfaces() {
    assert_eq!(block_collision_heights_for_protocol(BlockState::new(block::CAULDRON, 0), 47), [Some(0.3125), Some(1.0)]);
    assert_eq!(block_collision_heights_for_protocol(BlockState::new(block::CAULDRON, 0), 404), [Some(0.25), Some(1.0)]);
    assert_eq!(block_collision_heights_for_protocol(BlockState::new(block::HOPPER, 0), 340), [Some(0.625), Some(1.0)]);
    assert_eq!(block_collision_heights_for_protocol(BlockState::new(block::HOPPER, 0), 769), [Some(0.6875), Some(1.0)]);
    assert_eq!(block_collision_heights_for_protocol(BlockState::new(block::FARMLAND, 0), 47), [Some(1.0), None]);
    assert_eq!(block_collision_heights_for_protocol(BlockState::new(block::FARMLAND, 0), 210), [Some(0.9375), Some(1.0)]);
    assert_eq!(block_collision_heights_for_protocol(BlockState::new(block::FARMLAND, 0), 340), [Some(0.9375), None]);
    assert!(is_bouncy_surface(BlockState::new(block::SLIME, 0), 47));
    assert!(!is_bouncy_surface(BlockState::new(block::BED, 0), 47));
    assert!(is_bouncy_surface(BlockState::new(block::BED, 0), 340));
}

#[test]
fn tp_adversarial_bypasses_all_blocked() {
    // 1. Unloaded-chunk arbitrary teleport / Fly DoS
    {
        let mut world = AuditWorld::flat_stone(63);
        world.unload_chunk(62, 62); // chunk containing (1000, 1000)
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        let vs = engine.check_movement(
            uuid,
            WORLD,
            Location::new(1000.5, 300.0, 1000.5, 0.0, 0.0, false),
            &world,
            1050,
            11,
        );
        assert!(
            vs.iter().any(|v| v.check == CheckType::Fly && v.setback_to.is_some()),
            "Unloaded-chunk arbitrary teleport MUST flag Fly with setback: {vs:?}"
        );
    }

    // 2. Water & 1.12+ Bed vertical rocket launch (+50 blocks/tick)
    {
        let mut world = AuditWorld::flat_stone(63);
        world.set(0, 64, 0, BlockState::new(block::WATER, 0));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        let vs = engine.check_movement(
            uuid,
            WORLD,
            Location::new(0.5, 114.0, 0.5, 0.0, 0.0, false),
            &world,
            1050,
            11,
        );
        assert_flags_fly(vs.iter().any(|v| v.check == CheckType::Fly), "water_rocket_launch_50");
    }
    {
        let mut world = AuditWorld::flat_stone(63);
        world.set(0, 64, 0, BlockState::new(block::BED, 0));
        let start = Location::new(0.5, 64.5625, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(340, start, Some(40));
        let vs = engine.check_movement(
            uuid,
            WORLD,
            Location::new(0.5, 84.5625, 0.5, 0.0, 0.0, false),
            &world,
            1050,
            11,
        );
        assert_flags_fly(vs.iter().any(|v| v.check == CheckType::Fly), "bed_rocket_launch_20");
    }

    // 3. Slow Falling upward flight (+0.62/tick) MUST flag Fly!
    {
        let world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        engine.apply_potion_effect(uuid, 28, 0, 200);
        let mut flagged = false;
        let mut y = 64.0;
        for i in 1..=6 {
            y += 0.62;
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(0.5, y, 0.5, 0.0, 0.0, false),
                &world,
                1000 + i * 50,
                10 + i,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "slow_falling_upward_flight");
    }

    // 4. 1.8.9 5.9-block obsidian wall-phase timeout resync bypass
    {
        let mut world = AuditWorld::flat_stone(63);
        world.fill(2, 64, -2, 4, 67, 2, BlockState::new(block::OBSIDIAN, 0));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(47, start, Some(40));
        engine.on_player_setback(uuid, WORLD, start);
        for t in 10..=22 {
            engine.tick_decay(t);
        }
        let vs = engine.check_movement(
            uuid,
            WORLD,
            Location::new(6.4, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            1700,
            23,
        );
        assert!(
            vs.iter().any(|v| matches!(v.check, CheckType::Phase | CheckType::Speed | CheckType::Fly)),
            "1.8.9 5.9-block obsidian wall-phase timeout resync MUST flag: {vs:?}"
        );
    }

    // 5. Flat-ground 2.54-block HighJump (dy = 0.624, on_ground = true)
    {
        let world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        let vs = engine.check_movement(
            uuid,
            WORLD,
            Location::new(0.5, 64.624, 0.5, 0.0, 0.0, true),
            &world,
            1050,
            11,
        );
        assert_flags_fly(vs.iter().any(|v| v.check == CheckType::Fly), "flat_ground_highjump_0.624");
    }

    // 6. Zero-consumed tiny additive explosion infinite ratchet flight
    {
        let world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 75.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        engine.register_explosion_knockback(uuid, 0.0, 0.01, 0.0, 0);
        let mut flagged = false;
        let mut y = 75.0;
        for i in 1..=12 {
            y += 0.145;
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(0.5, y, 0.5, 0.0, 0.0, false),
                &world,
                1000 + i * 50,
                10 + i,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "tiny_additive_explosion_ratchet_flight");
    }

    // 7. 1.8.9 flat-ground double-jump via legacy_step_snap_landing
    {
        let world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(47, start, Some(40));
        let mut sim = VanillaClientSim::new(47, start);
        // Jump until falling near y ~ 64.6
        for i in 0..10 {
            let _ = send_tick(&engine, uuid, &mut sim, &world, SimInput { jump: i == 0, ..Default::default() });
        }
        let mut t = sim.base_ms;
        let mut tick = sim.tick + 10;
        let mut flagged = false;
        // Fake mid-air dy=0.0 on_ground=true snap followed by mid-air +0.42 double-jump
        let snap_loc = Location::new(sim.x + 0.2, sim.y, sim.z, 0.0, 0.0, true);
        t += 50;
        tick += 1;
        let vs1 = engine.check_movement(uuid, WORLD, snap_loc, &world, t, tick);
        t += 50;
        tick += 1;
        let vs2 = engine.check_movement(
            uuid,
            WORLD,
            Location::new(snap_loc.x + 0.2, snap_loc.y + 0.42, snap_loc.z, 0.0, 0.0, false),
            &world,
            t,
            tick,
        );
        if vs1.iter().chain(vs2.iter()).any(|v| v.check == CheckType::Fly) {
            flagged = true;
        }
        assert_flags_fly(flagged, "1_8_9_flat_ground_legacy_snap_double_jump");
    }

    // 8. Spider wall-climb on vertical GLASS_PANE column
    {
        let mut world = AuditWorld::flat_stone(63);
        world.fill(0, 64, 0, 0, 72, 0, BlockState::new(block::GLASS_PANE, 0));
        let start = Location::new(1.30, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        let mut flagged = false;
        let mut y = 64.0;
        for i in 1..=16 {
            y += 0.42;
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(1.30, y, 0.5, 0.0, 0.0, true),
                &world,
                1000 + i * 50,
                10 + i,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "glass_pane_vertical_spider_climb");
    }

    // 9. Ceiling slow-fall glide when falling fast under overhang
    {
        let mut world = AuditWorld::flat_stone(50);
        world.fill(-2, 72, -2, 8, 72, 2, BlockState::new(block::STONE, 0)); // ceiling at y=72
        let start = Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(40));
        let mut sim = VanillaClientSim::new(765, start);
        // Drop next to overhang until falling fast (~-0.75) at y ~ 70.0
        for _ in 0..9 {
            let _ = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
        }
        let mut t = sim.base_ms;
        let mut tick = sim.tick + 10;
        let mut y = 70.0;
        let mut flagged = false;
        // Move under ceiling at y=70 (head at 71.8..72.0) and snap fall speed to -0.0784!
        for i in 1..=8 {
            t += 50;
            tick += 1;
            y -= 0.0784;
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(0.5 + (i as f64) * 0.2, y, 0.5, 0.0, 0.0, false),
                &world,
                t,
                tick,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "ceiling_fast_fall_cancel_glide");
    }

    // 10. Self-spleef hover via record_recent_block_breaks_by(..., Some(uuid))
    {
        let mut world = AuditWorld::void();
        world.set(0, 63, 0, BlockState::new(block::WOOL, 0));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(765, start, Some(150));
        let _ = engine.check_movement(uuid, WORLD, start, &world, 1000, 10);
        // Player breaks wool under OWN feet!
        world.set_air(0, 63, 0);
        engine.record_recent_block_breaks_by(WORLD, &[(BlockPos::new(0, 63, 0), BlockState::new(block::WOOL, 0))], Some(uuid));
        let mut flagged = false;
        for i in 1..=6 {
            let vs = engine.check_movement(
                uuid,
                WORLD,
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false),
                &world,
                1000 + i * 50,
                10 + i,
            );
            if vs.iter().any(|v| v.check == CheckType::Fly) {
                flagged = true;
                break;
            }
        }
        assert_flags_fly(flagged, "self_spleef_hover");
    }
}

#[test]
fn fp_117_jump_apex_right_click_and_broken_cobweb_1rtt() {
    // 1. Vanilla 1.17.1 & 1.20.4 jump + right-click at exact apex tick (`|vy| ~ 0.003 < 0.05`)
    for &proto in &[756, 765] {
        let world = AuditWorld::flat_stone(63);
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let (engine, uuid) = new_engine_with_player(proto, start, Some(40));
        let mut sim = VanillaClientSim::new(proto, start);
        run_sim_ticks(&engine, uuid, &mut sim, &world, 3, |_, _| SimInput::default(), "apex_rc_warmup");

        let mut tested_apex = false;
        for i in 0..20 {
            let input = SimInput {
                forward: 1.0,
                sprint: true,
                jump: i == 0,
                ..Default::default()
            };
            // On tick 6 (the exact jump apex where `|sim.vy| < 0.02`!), emit a 52ms right-click dup PosRot
            if i == 6 {
                tested_apex = true;
                let dup_ms = sim.last_sent_ms + 52;
                let dup_loc = Location::new(
                    sim.last_reported_x,
                    sim.last_reported_y,
                    sim.last_reported_z,
                    sim.yaw + 2.0,
                    sim.pitch,
                    false,
                );
                let vs_dup = engine.check_movement(uuid, WORLD, dup_loc, &world, dup_ms, sim.tick + 10);
                assert_no_vertical_fp(&vs_dup, &format!("1_17_apex_rc_dup proto={proto}"));
                engine.record_right_click(uuid);
                sim.last_sent_ms = dup_ms;
            }
            let vs = send_tick(&engine, uuid, &mut sim, &world, input);
            assert_no_vertical_fp(&vs, &format!("1_17_apex_rc proto={proto} tick={i}"));
        }
        assert!(tested_apex);
    }

    // 2. Broken cobweb 1-RTT grace when another player breaks cobweb suspending player mid-air
    {
        let mut world = AuditWorld::flat_stone(50);
        world.set(0, 64, 0, BlockState::new(block::WEB, 0));
        let start = Location::new(0.5, 64.5, 0.5, 0.0, 0.0, false);
        let (engine, uuid) = new_engine_with_player(765, start, Some(150));
        let mut sim = VanillaClientSim::new(765, start);
        // Move in cobweb for 3 ticks
        run_sim_ticks(&engine, uuid, &mut sim, &world, 3, |_, _| SimInput::default(), "web_before_break");
        // Another player breaks the cobweb on server! Client still moves at cobweb speed for 3 ticks (150ms RTT)
        let client_web_world = world.clone();
        world.set_air(0, 64, 0);
        engine.record_recent_block_breaks_at(
            WORLD,
            &[(BlockPos::new(0, 64, 0), BlockState::new(block::WEB, 0))],
            sim.base_ms,
        );
        for i in 0..3 {
            let pkt = sim.step_tick(&client_web_world, SimInput::default()).unwrap();
            let vs = engine.check_movement_with_pos_flag(uuid, WORLD, pkt.loc, &world, pkt.now_ms, pkt.tick + 10, pkt.has_position);
            assert_no_vertical_fp(&vs, &format!("broken_cobweb_1rtt tick={i}"));
        }
        // After 1 RTT client receives BlockChange and falls normally
        for i in 0..25 {
            let vs = send_tick(&engine, uuid, &mut sim, &world, SimInput::default());
            assert_no_vertical_fp(&vs, &format!("broken_cobweb_post_fall tick={i}"));
        }
    }
}
