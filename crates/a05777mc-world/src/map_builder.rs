//! Deterministic builder for a05777MC's 100% original Minecraft 1.8.9 `.mca` world assets:
//! - `bw_lobby`: BedWars Main Hub Lobby with 7-NPC Plaza, 11-step parkour, and leaderboard hall
//! - `arenas/<slug>`: All 18 original themed BedWars `.mca` worlds generating 36 arena configs
//!   across `Solo`, `Doubles`, `Trios`, `Quads`, `4v4`, and `Rush`!

use crate::anvil::{AnvilError, AnvilStorage};
use crate::block;
use crate::generator::EmptyGenerator;
use crate::original_maps::{
    build_all_original_arenas, build_original_world, write_all_original_arena_configs,
    BuiltWorldReport, ALL_ORIGINAL_WORLDS,
};
use crate::world::World;
use a05777mc_types::{BlockPos, BlockState, Difficulty, Dimension};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

/// Builds and persists `bw_lobby` and all 18 original themed BedWars `.mca` worlds under
/// `maps_root` (writing all 36 arena TOML configs when `configs_arenas_dir` is `Some`).
pub fn build_all_maps_with_configs(
    maps_root: impl AsRef<Path>,
    configs_arenas_dir: Option<&Path>,
) -> Result<Vec<BuiltWorldReport>, AnvilError> {
    let root = maps_root.as_ref();
    build_bw_lobby(root.join("bw_lobby"))?;
    build_all_original_arenas(root.join("arenas"), configs_arenas_dir)
}

/// Builds and persists `bw_lobby` and all 18 original themed BedWars `.mca` worlds under
/// `maps_root` (`maps/bw_lobby` and `maps/arenas/<slug>`).
pub fn build_all_maps(maps_root: impl AsRef<Path>) -> Result<(), AnvilError> {
    let _ = build_all_maps_with_configs(maps_root, None)?;
    Ok(())
}

/// Re-exports `write_all_original_arena_configs` for writing all 36 arena TOML configs.
pub fn write_all_arena_configs(configs_arenas_dir: impl AsRef<Path>) -> Result<usize, AnvilError> {
    write_all_original_arena_configs(configs_arenas_dir)
}

/// Returns the canonical list of all 18 original arena world slugs.
pub fn original_arena_slugs() -> Vec<&'static str> {
    ALL_ORIGINAL_WORLDS.iter().map(|w| w.slug).collect()
}

/// Geometric specification of a single stepping platform in the `bw_lobby` East Parkour course.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ParkourPad {
    /// Minimum X block coordinate (inclusive).
    pub min_x: i32,
    /// Block Y coordinate of the solid platform surface (player stands at `y + 1.0`).
    pub y: i32,
    /// Minimum Z block coordinate (inclusive).
    pub min_z: i32,
    /// Platform width along the +X axis in blocks (occupies `min_x..min_x + size_x`).
    pub size_x: i32,
    /// Platform length along the +Z axis in blocks (occupies `min_z..min_z + size_z`).
    pub size_z: i32,
    /// Primary Minecraft 1.8.9 block ID used for this platform.
    pub block_id: u16,
    /// Block metadata (damage value) for `block_id`.
    pub metadata: u8,
}

impl ParkourPad {
    /// Exclusive upper X world boundary (`min_x + size_x`).
    pub const fn max_x_exclusive(self) -> i32 {
        self.min_x + self.size_x
    }

    /// Exclusive upper Z world boundary (`min_z + size_z`).
    pub const fn max_z_exclusive(self) -> i32 {
        self.min_z + self.size_z
    }

    /// Horizontal center X coordinate of this platform.
    pub fn center_x(self) -> f64 {
        self.min_x as f64 + (self.size_x as f64) * 0.5
    }

    /// Horizontal center Z coordinate of this platform.
    pub fn center_z(self) -> f64 {
        self.min_z as f64 + (self.size_z as f64) * 0.5
    }

    /// Exact player feet Y coordinate when standing on top of this platform (`y + 1.0`).
    pub fn standing_y(self) -> f64 {
        (self.y + 1) as f64
    }

    /// Returns `true` if block column `(x, z)` lies within this platform's footprint.
    pub const fn contains_xz(self, x: i32, z: i32) -> bool {
        x >= self.min_x
            && x < self.min_x + self.size_x
            && z >= self.min_z
            && z < self.min_z + self.size_z
    }

    /// Exact edge-to-edge horizontal Euclidean gap (`hypot(gap_x, gap_z)`) between the block AABBs
    /// of `self` and `next` in the XZ plane.
    pub fn horizontal_edge_gap(self, next: Self) -> f64 {
        let gap_x = (next.min_x - self.max_x_exclusive())
            .max(self.min_x - next.max_x_exclusive())
            .max(0) as f64;
        let gap_z = (next.min_z - self.max_z_exclusive())
            .max(self.min_z - next.max_z_exclusive())
            .max(0) as f64;
        gap_x.hypot(gap_z)
    }
}

/// East main-road ground takeoff zone (`y = 64`, standing `y = 65.0`) directly west of step 1.
pub const BW_LOBBY_PARKOUR_TAKEOFF: ParkourPad = ParkourPad {
    min_x: 16,
    y: 64,
    min_z: 0,
    size_x: 2,
    size_z: 2,
    block_id: block::STONE_BRICK,
    metadata: 0,
};

/// Ordered 11-step East Parkour course in `bw_lobby` (`y = 65..=75`), culminating in a
/// `3×3` summit reward viewing deck at `y = 75`.
///
/// Every consecutive jump satisfies vanilla Minecraft (1.8.9–26.4+) unassisted physics:
/// - Height delta strictly `Δy = +1` (vanilla max jump height is `1.2522` blocks);
/// - Edge-to-edge horizontal gap in `1.0..=2.0` blocks (comfortably reachable by both walking
///   jumps and sprint jumps);
/// - No slime blocks on climbing steps (avoids sticky/slowed takeoff);
/// - Full `>= 4`-block overhead and corridor air clearance away from trees, lamp posts, and NPCs.
pub const BW_LOBBY_PARKOUR_PADS: [ParkourPad; 11] = [
    // Step 1 (y = 65): takeoff step adjacent to East Road (Δy = +1, edge_gap = 0.00)
    ParkourPad {
        min_x: 18,
        y: 65,
        min_z: 0,
        size_x: 2,
        size_z: 2,
        block_id: block::QUARTZ_BLOCK,
        metadata: 0,
    },
    // Step 2 (y = 66): Δy = +1, gap = (1, 0), edge_gap = 1.00
    ParkourPad {
        min_x: 21,
        y: 66,
        min_z: -2,
        size_x: 2,
        size_z: 2,
        block_id: block::PRISMARINE,
        metadata: 1,
    },
    // Step 3 (y = 67): Δy = +1, gap = (1, 1), edge_gap = 1.41
    ParkourPad {
        min_x: 24,
        y: 67,
        min_z: -5,
        size_x: 2,
        size_z: 2,
        block_id: block::SEA_LANTERN,
        metadata: 0,
    },
    // Step 4 (y = 68): Δy = +1, gap = (1, 0), edge_gap = 1.00
    ParkourPad {
        min_x: 27,
        y: 68,
        min_z: -6,
        size_x: 2,
        size_z: 2,
        block_id: block::GOLD_BLOCK,
        metadata: 0,
    },
    // Step 5 (y = 69): Δy = +1, gap = (0, 1), edge_gap = 1.00
    ParkourPad {
        min_x: 29,
        y: 69,
        min_z: -3,
        size_x: 2,
        size_z: 2,
        block_id: block::DIAMOND_BLOCK,
        metadata: 0,
    },
    // Step 6 (y = 70): Δy = +1, gap = (0, 2), edge_gap = 2.00
    ParkourPad {
        min_x: 29,
        y: 70,
        min_z: 1,
        size_x: 2,
        size_z: 2,
        block_id: block::EMERALD_BLOCK,
        metadata: 0,
    },
    // Step 7 (y = 71): Δy = +1, gap = (0, 1), edge_gap = 1.00
    ParkourPad {
        min_x: 27,
        y: 71,
        min_z: 4,
        size_x: 2,
        size_z: 2,
        block_id: block::QUARTZ_BLOCK,
        metadata: 0,
    },
    // Step 8 (y = 72): Δy = +1, gap = (1, 1), edge_gap = 1.41
    ParkourPad {
        min_x: 24,
        y: 72,
        min_z: 7,
        size_x: 2,
        size_z: 2,
        block_id: block::PRISMARINE,
        metadata: 1,
    },
    // Step 9 (y = 73): Δy = +1, gap = (2, 0), edge_gap = 2.00
    ParkourPad {
        min_x: 20,
        y: 73,
        min_z: 8,
        size_x: 2,
        size_z: 2,
        block_id: block::SEA_LANTERN,
        metadata: 0,
    },
    // Step 10 (y = 74): Δy = +1, gap = (1, 0), edge_gap = 1.00
    ParkourPad {
        min_x: 17,
        y: 74,
        min_z: 6,
        size_x: 2,
        size_z: 2,
        block_id: block::DIAMOND_BLOCK,
        metadata: 0,
    },
    // Step 11 (y = 75): 3×3 Summit Reward Viewing Deck (gold + sea lantern corners + diamond center),
    // Δy = +1, gap = (1, 1), edge_gap = 1.41
    ParkourPad {
        min_x: 13,
        y: 75,
        min_z: 2,
        size_x: 3,
        size_z: 3,
        block_id: block::GOLD_BLOCK,
        metadata: 0,
    },
];

/// Decorative `2×2` slime safety cushion flush at ground level (`y = 64`) beneath the summit
/// viewing deck so players can bounce safely when dismounting without hindering any climb takeoff.
pub const BW_LOBBY_PARKOUR_SLIME_CUSHION: ParkourPad = ParkourPad {
    min_x: 14,
    y: 64,
    min_z: 3,
    size_x: 2,
    size_z: 2,
    block_id: block::SLIME_BLOCK,
    metadata: 0,
};

/// Builds the BedWars Main Hub Lobby (`maps/bw_lobby`) with floating island terrain,
/// spawn plaza at `(0.5, 65.0, 0.5)`, 7 NPC pedestals, leaderboard hall, and 11-step East parkour.
pub fn build_bw_lobby(out_dir: impl AsRef<Path>) -> Result<(), AnvilError> {
    let out_dir = out_dir.as_ref();
    clear_region_dir(out_dir)?;
    let storage = AnvilStorage::new(out_dir);
    let world = World::new(
        "bw_lobby",
        Arc::new(EmptyGenerator::new()),
        Some(storage),
        Difficulty::Peaceful,
        Dimension::Overworld,
    );
    populate_bw_lobby(&world);
    world.recalculate_all_lighting();
    world.save_all_dirty()?;
    Ok(())
}

/// Constructs the exact deterministic `bw_lobby` world in memory (without touching disk),
/// primarily for physics and anticheat regression tests.
pub fn build_bw_lobby_in_memory() -> World {
    let world = World::new(
        "bw_lobby",
        Arc::new(EmptyGenerator::new()),
        None,
        Difficulty::Peaceful,
        Dimension::Overworld,
    );
    populate_bw_lobby(&world);
    world.recalculate_all_lighting();
    world
}

fn populate_bw_lobby(world: &World) {

    let grass = BlockState::new(block::GRASS, 0);
    let dirt = BlockState::new(block::DIRT, 0);
    let stone = BlockState::new(block::STONE, 0);
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let mossy = BlockState::new(block::MOSSY_COBBLESTONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let quartz_pillar = BlockState::new(block::QUARTZ_BLOCK, 2);
    let prismarine = BlockState::new(block::PRISMARINE, 1);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glowstone = BlockState::new(block::GLOWSTONE, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);
    let slime = BlockState::new(block::SLIME_BLOCK, 0);
    let glass_cyan = BlockState::new(block::STAINED_GLASS, 9);
    let glass_yellow = BlockState::new(block::STAINED_GLASS, 4);
    let oak_log = BlockState::new(block::LOG, 0);
    let oak_leaves = BlockState::new(block::LEAVES, 0);
    let red_flower = BlockState::new(block::RED_FLOWER, 0);
    let yellow_flower = BlockState::new(block::YELLOW_FLOWER, 0);
    let fence = BlockState::new(block::FENCE, 0);
    // West Trophy Hall sits at x = -24 facing East (+X) toward plaza (meta 5 = East).
    let ender_chest = BlockState::new(block::ENDER_CHEST, 5);

    // 1. Sculpt floating island (radius 34 around (0, 64, 0)).
    for x in -34i32..=34 {
        for z in -34i32..=34 {
            let r2 = (x * x + z * z) as f64;
            let dist = r2.sqrt();
            if dist > 34.0 {
                continue;
            }
            // Organic jagged underside depth
            let edge = ((34.0 - dist) / 34.0).max(0.0);
            let wave = (((x * 3 + z * 5) as f64).sin() * 1.8) + (((x - z * 2) as f64).cos() * 1.4);
            let depth = ((edge * 16.0) + wave).round().clamp(1.0, 18.0) as i32;

            for dy in 0..depth {
                let y = 64 - dy;
                let mat = if dy == 0 {
                    // Inner grand plaza vs grass outer ring
                    if dist <= 16.5 {
                        if (x.abs() + z.abs()) % 6 == 0 {
                            sea_lantern
                        } else if x.abs() <= 2 || z.abs() <= 2 {
                            quartz
                        } else if dist <= 12.0 {
                            stone_brick
                        } else {
                            prismarine
                        }
                    } else if (x.abs() <= 2 && z > 0 && z <= 28) || (z.abs() <= 2 && x.abs() <= 28)
                    {
                        stone_brick
                    } else {
                        grass
                    }
                } else if dy <= 3 {
                    dirt
                } else if (x + y + z).rem_euclid(7) == 0 {
                    mossy
                } else if (x * z + y).rem_euclid(5) == 0 {
                    cobble
                } else {
                    stone
                };
                world.set_block(BlockPos::new(x, y, z), mat);
            }
        }
    }

    // Ensure central spawn mosaic & clear air around spawn (0.5, 65.0, 0.5)
    for x in -4i32..=4 {
        for z in -4i32..=4 {
            let mat = if x.abs() == 4 || z.abs() == 4 {
                prismarine
            } else if x == 0 && z == 0 {
                gold
            } else if (x.abs() == 2 && z.abs() == 2) || (x.abs() + z.abs() == 3) {
                sea_lantern
            } else {
                quartz
            };
            world.set_block(BlockPos::new(x, 64, z), mat);
            for y in 65..=74 {
                world.set_block(BlockPos::new(x, y, z), BlockState::AIR);
            }
        }
    }

    // 2. Decorative South Temple Archway behind spawn (z = +18..+20)
    for x in -5..=5 {
        for z in 17..=20 {
            world.set_block(BlockPos::new(x, 64, z), quartz);
        }
    }
    for &px in &[-5, 5] {
        for y in 65..=72 {
            world.set_block(BlockPos::new(px, y, 18), quartz_pillar);
        }
    }
    for x in -5..=5 {
        world.set_block(BlockPos::new(x, 73, 18), prismarine);
        if x.abs() <= 3 {
            world.set_block(BlockPos::new(x, 74, 18), glass_cyan);
        }
    }
    world.set_block(BlockPos::new(0, 75, 18), sea_lantern);

    // 3. Curved 6-NPC Plaza pedestals north of spawn (facing South toward spawn (0.5, 65.0, 0.5)):
    // Exact block positions matching config/lobby.toml NPC coords (standing at y=66.0 on y=65 solid!):
    let npc_pedestals: [((i32, i32), BlockState); 6] = [
        ((-10, -11), BlockState::new(block::WOOL, 5)),  // bw_solo (green)
        ((-6, -13), BlockState::new(block::WOOL, 3)),   // bw_doubles (aqua)
        ((-2, -14), BlockState::new(block::WOOL, 4)),   // bw_quads (yellow)
        ((2, -14), gold),                               // bw_quick_join
        ((6, -13), diamond),                            // bw_stats
        ((10, -11), BlockState::new(block::WOOL, 14)),  // bw_shop (red)
    ];

    for ((px, pz), accent) in npc_pedestals {
        for dx in -1..=1 {
            for dz in -1..=1 {
                world.set_block(BlockPos::new(px + dx, 64, pz + dz), quartz);
            }
        }
        // Raised 1-block pedestal at (px, 65, pz) -> NPC stands at (px + 0.5, 66.0, pz + 0.5)
        world.set_block(BlockPos::new(px, 65, pz), accent);
        world.set_block(BlockPos::new(px, 66, pz), BlockState::AIR);
        world.set_block(BlockPos::new(px, 67, pz), BlockState::AIR);
        world.set_block(BlockPos::new(px, 68, pz), BlockState::AIR);
    }

    // 3b. Inner Rush-Mode Centered NPC Flush Accent Pad (matching config/lobby.toml standing y=65.0):
    // bw_rush (0.5, 65.0, -5.5)
    let special_npc_pads: [((i32, i32), BlockState); 1] = [
        ((0, -6), BlockState::new(block::WOOL, 14)), // bw_rush (red)
    ];
    for ((px, pz), accent) in special_npc_pads {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                let mat = if dx == 0 && dz == 0 {
                    accent
                } else if dx.abs() == 1 && dz.abs() == 1 {
                    sea_lantern
                } else {
                    quartz
                };
                world.set_block(BlockPos::new(px + dx, 64, pz + dz), mat);
                for y in 65..=68 {
                    world.set_block(BlockPos::new(px + dx, y, pz + dz), BlockState::AIR);
                }
            }
        }
    }

    // Grand backdrop colonnade behind NPC plaza (z = -18..-16)
    for x in -12..=12 {
        world.set_block(BlockPos::new(x, 64, -17), prismarine);
        if x.rem_euclid(4) == 0 {
            for y in 65..=71 {
                world.set_block(BlockPos::new(x, y, -17), quartz_pillar);
            }
            world.set_block(BlockPos::new(x, 72, -17), sea_lantern);
        }
    }
    for x in -12i32..=12 {
        if x.rem_euclid(4) != 0 {
            world.set_block(BlockPos::new(x, 72, -17), quartz);
        }
        if x.abs() <= 8 {
            world.set_block(BlockPos::new(x, 73, -17), glass_yellow);
        }
    }

    // 4. West Leaderboard & Trophy Hall (x = -24..-18, z = -4..=4)
    for x in -25..=-18 {
        for z in -5..=5 {
            world.set_block(BlockPos::new(x, 64, z), stone_brick);
        }
    }
    for z in -4..=4 {
        for y in 65..=69 {
            world.set_block(BlockPos::new(-24, y, z), quartz_pillar);
        }
    }
    world.set_block(BlockPos::new(-23, 65, -2), gold);
    world.set_block(BlockPos::new(-23, 65, 0), diamond);
    world.set_block(BlockPos::new(-23, 65, 2), emerald);
    world.set_block(BlockPos::new(-21, 65, 0), ender_chest);

    // 5. East Parkour Stepping Stones (11 steps, y = 65..=75, strictly Δy = +1 & vanilla-reachable)
    let last_idx = BW_LOBBY_PARKOUR_PADS.len() - 1;
    for (idx, pad) in BW_LOBBY_PARKOUR_PADS.iter().enumerate() {
        let base_mat = BlockState::new(pad.block_id, pad.metadata);
        for dx in 0..pad.size_x {
            for dz in 0..pad.size_z {
                let mat = if idx == last_idx && pad.size_x == 3 && pad.size_z == 3 {
                    // 3×3 summit reward viewing deck: diamond center, sea lantern corners, gold edges
                    if dx == 1 && dz == 1 {
                        diamond
                    } else if dx != 1 && dz != 1 {
                        sea_lantern
                    } else {
                        gold
                    }
                } else {
                    base_mat
                };
                world.set_block(BlockPos::new(pad.min_x + dx, pad.y, pad.min_z + dz), mat);
            }
        }
    }

    // Ground-level 2×2 slime safety cushion flush at y = 64 beneath the summit viewing deck
    for dx in 0..BW_LOBBY_PARKOUR_SLIME_CUSHION.size_x {
        for dz in 0..BW_LOBBY_PARKOUR_SLIME_CUSHION.size_z {
            world.set_block(
                BlockPos::new(
                    BW_LOBBY_PARKOUR_SLIME_CUSHION.min_x + dx,
                    BW_LOBBY_PARKOUR_SLIME_CUSHION.y,
                    BW_LOBBY_PARKOUR_SLIME_CUSHION.min_z + dz,
                ),
                slime,
            );
        }
    }

    // 6. Decorative Oak Trees & Lantern Posts on grass ring
    for (tx, tz) in [(-20, -18), (20, -18), (-22, 16), (22, 16)] {
        for y in 65..=69 {
            world.set_block(BlockPos::new(tx, y, tz), oak_log);
        }
        for dy in 68..=71 {
            let r: i32 = if dy >= 70 { 1 } else { 2 };
            for dx in -r..=r {
                for dz in -r..=r {
                    if dx.abs() == r && dz.abs() == r && dy == 71 {
                        continue;
                    }
                    let p = BlockPos::new(tx + dx, dy, tz + dz);
                    if world.get_block(p).is_air() {
                        world.set_block(p, oak_leaves);
                    }
                }
            }
        }
    }

    // Flowers & glowstone lamp posts
    for (lx, lz) in [(-12, 6), (12, 6), (-12, -6), (12, -6)] {
        world.set_block(BlockPos::new(lx, 65, lz), fence);
        world.set_block(BlockPos::new(lx, 66, lz), fence);
        world.set_block(BlockPos::new(lx, 67, lz), glowstone);
    }
    for (fx, fz, fl) in [
        (-18, 8, red_flower),
        (-19, 11, yellow_flower),
        (18, -9, red_flower),
        (19, 10, yellow_flower),
    ] {
        world.set_block(BlockPos::new(fx, 65, fz), fl);
    }
}

/// Imports the downloaded Hypixel `Lighthouse` `.mca` region files from `downloaded_dir` into
/// `out_dir`, adds a high glass-walled Waiting Lobby at `y = 135`, and ensures all 4 Mid Emerald
/// generator pedestals are clean Emerald Blocks (`133`).
pub fn import_and_enrich_lighthouse(
    downloaded_dir: impl AsRef<Path>,
    out_dir: impl AsRef<Path>,
) -> Result<(), AnvilError> {
    let downloaded_dir = downloaded_dir.as_ref();
    let out_dir = out_dir.as_ref();

    // Validate source directory and non-empty chunks BEFORE clearing out_dir.
    if !downloaded_dir.join("region").is_dir() {
        return Err(AnvilError::CorruptRegion(format!(
            "missing source region directory: {downloaded_dir:?}"
        )));
    }
    if out_dir.exists() {
        if let (Ok(src_canon), Ok(dst_canon)) = (downloaded_dir.canonicalize(), out_dir.canonicalize()) {
            if src_canon == dst_canon {
                return Err(AnvilError::CorruptRegion(
                    "source and destination world directories must be distinct".to_string(),
                ));
            }
        }
    }

    let src_storage = AnvilStorage::new(downloaded_dir);
    let existing = src_storage.list_existing_chunks()?;
    if existing.is_empty() {
        return Err(AnvilError::CorruptRegion(format!(
            "source directory {downloaded_dir:?} contains no valid Anvil chunks"
        )));
    }

    // Load all valid source chunks BEFORE wiping out_dir so a corrupt source never destroys existing output.
    let mut loaded_chunks = Vec::with_capacity(existing.len());
    for pos in &existing {
        if let Some(chunk) = src_storage.load_chunk(*pos)? {
            loaded_chunks.push(chunk);
        }
    }
    if loaded_chunks.is_empty() {
        return Err(AnvilError::CorruptRegion(format!(
            "source directory {downloaded_dir:?} produced no loadable chunks"
        )));
    }

    clear_region_dir(out_dir)?;

    // Copy every non-empty chunk into `out_dir` using a single AnvilStorage before opening `World`.
    {
        let dst_direct = AnvilStorage::new(out_dir);
        for chunk in &loaded_chunks {
            dst_direct.save_chunk(chunk)?;
        }
    }

    let world = World::new(
        "arena_lighthouse",
        Arc::new(EmptyGenerator::new()),
        Some(AnvilStorage::new(out_dir)),
        Difficulty::Normal,
        Dimension::Overworld,
    );
    world.prewarm_existing_chunks()?;

    // Ensure all 4 Emerald Mid generator pedestals are clean Emerald Blocks (ID 133) at y=64
    // with open air at y=65..=66:
    let emerald_block = BlockState::new(block::EMERALD_BLOCK, 0);
    for (ex, ez) in [(-7, 14), (13, -14), (-7, -14), (13, 14)] {
        world.set_block(BlockPos::new(ex, 64, ez), emerald_block);
        world.set_block(BlockPos::new(ex, 65, ez), BlockState::AIR);
        world.set_block(BlockPos::new(ex, 66, ez), BlockState::AIR);
    }

    // Build glass-walled Waiting Lobby at y = 135 (well above Lighthouse top at y = 124).
    build_waiting_lobby(&world, 0, 135, 0, 10, 4);

    world.recalculate_all_lighting();
    world.save_all_dirty()?;
    Ok(())
}

/// Builds the upgraded 4-Team Sci-Fi Orbital Station "Invasion" BedWars Arena (`maps/arenas/invasion`)
/// with tapered asteroid crag undersides, curved cyan-glass command domes, hovering multi-ring UFO
/// mothership, elevated skywalk ring, 4 emerald landing bays, and themed Waiting Lobby.
pub fn build_invasion_arena(out_dir: impl AsRef<Path>) -> Result<(), AnvilError> {
    let _ = build_original_world("invasion", out_dir)?;
    Ok(())
}

fn build_waiting_lobby(
    world: &World,
    cx: i32,
    floor_y: i32,
    cz: i32,
    half_size: i32,
    glass_color: u8,
) {
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glass = BlockState::new(block::STAINED_GLASS, glass_color);
    let carpet = BlockState::new(block::CARPET, glass_color);

    for dx in -half_size..=half_size {
        for dz in -half_size..=half_size {
            let x = cx + dx;
            let z = cz + dz;
            let on_edge = dx.abs() == half_size || dz.abs() == half_size;
            let is_corner = dx.abs() == half_size && dz.abs() == half_size;

            world.set_block(
                BlockPos::new(x, floor_y, z),
                if is_corner {
                    sea_lantern
                } else if (dx + dz).rem_euclid(5) == 0 {
                    quartz
                } else {
                    glass
                },
            );

            for y in (floor_y + 1)..=(floor_y + 4) {
                if on_edge {
                    world.set_block(
                        BlockPos::new(x, y, z),
                        if is_corner { sea_lantern } else { glass },
                    );
                } else {
                    world.set_block(BlockPos::new(x, y, z), BlockState::AIR);
                }
            }
        }
    }

    // Center decorative carpet ring (avoid exact spawn block so player stands cleanly on quartz)
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            if dx == 0 && dz == 0 {
                world.set_block(BlockPos::new(cx, floor_y, cz), quartz);
            } else if dx.abs() == 2 || dz.abs() == 2 {
                world.set_block(BlockPos::new(cx + dx, floor_y + 1, cz + dz), carpet);
            }
        }
    }
}

fn clear_region_dir(world_dir: &Path) -> Result<(), AnvilError> {
    let region_dir = world_dir.join("region");
    if region_dir.exists() {
        for entry in std::fs::read_dir(&region_dir)? {
            let entry = entry?;
            if entry.path().extension().and_then(|e| e.to_str()) == Some("mca") {
                std::fs::remove_file(entry.path())?;
            }
        }
    }
    Ok(())
}

/// Inspects an Anvil world directory on disk, returning `(chunk_count, unique_block_ids)`.
pub fn inspect_world_stats(world_dir: impl AsRef<Path>) -> Result<(usize, HashSet<u16>), AnvilError> {
    let storage = AnvilStorage::new(world_dir);
    let chunks = storage.list_existing_chunks()?;
    let mut ids = HashSet::new();
    for pos in &chunks {
        if let Some(chunk) = storage.load_chunk(*pos)? {
            for maybe_sec in &chunk.sections {
                let Some(sec) = maybe_sec else { continue };
                for &raw in &sec.blocks {
                    let id = BlockState(raw).block_id();
                    if id != 0 {
                        ids.insert(id);
                    }
                }
            }
        }
    }
    Ok((chunks.len(), ids))
}
