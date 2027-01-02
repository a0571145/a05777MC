//! Procedural builder for the a05777MC Exclusive BedWars Lobby (`maps/bedwars_lobby`).
//!
//! Clean-room AGPL-3.0-only procedural Minecraft 1.8.9–26.4.1 compatible world builder.
//! Sculpted as a bright, soaring **Sky Archipelago BedWars Citadel** completely distinct from
//! the main hub (`bw_lobby`), staying strictly within `|x|, |z| <= 56` (`<= 52` chunks,
//! ~1.8–2.5 MiB RAM) with vibrant Plains sky/grass (`biome = 1`) and `void_y = 40.0`:
//!
//! - **Central Floating Citadel Island (`y = 64`)**: Star-lobed sky island with tapered multi-spire
//!   rocky underside (`y = 44..=63`), glowing sea-lantern & cyan crystal veins, hanging lantern
//!   chains, crisp marble balustrade cliff railings, and an inlaid quartz/prismarine sunburst plaza.
//! - **South Ceremonial Sky-Dock (`z = 9..=20`)**: Raised marble & prismarine arrival prow where
//!   players spawn at `(0.5, 65.0, 12.5, yaw = 180.0)` facing North across the 8-NPC amphitheater
//!   toward the Twin Bed Monument, framed behind by twin sweeping quartz wing-arches and turquoise
//!   illuminated reflecting channels.
//! - **8 Unobstructed BedWars & Return NPC Pedestals**: Six elevated color-coded northern arc
//!   pedestals (`y = 65`, standing `y = 66.0`) with glowing sea-lantern/gold/prismarine trim,
//!   central flush `bw_rush` spotlight medallion `(0.5, 65.0, -3.5)`, and eastern `goto_main`
//!   return medallion `(8.5, 65.0, 7.5)` framed behind by a prismarine & cyan-glass return archway.
//! - **Monumental Twin Floating Bed Shrine (North, `z = -22..=-41`)**: Oversized sculptural
//!   Red Bed (West) and Blue Bed (East) on an elevated terrace (`y = 67`) crowned by a double-ribbed
//!   soaring quartz & prismarine sky-arch (`y = 68..=95`), 6 block-attached team Wall Banners,
//!   4 Standing Banners, triple active Red/Cyan/Blue sky beacons, and twin foaming cliff waterfalls.
//! - **Four Satellite Floating Generator Islands (`|x|, |z| <= 47`)**: NW Diamond Crystal Cluster,
//!   NE Emerald Spire Shrine, SW Iron Foundry (sealed lava crucible), and SE Gold Sky-Vault,
//!   connected via 4 graceful arched quartz & oak sky-bridges with custom multi-branch oak/birch trees.
//! - **East Floating Sky-Parkour Course (`x = 18..=44`)**: 10 crisp vanilla-reachable floating
//!   stepping islets (`dy = +1`, horizontal edge gap `1.0..=2.0` blocks) ending at a floating
//!   **Gold Observation Gazebo (`y = 74`)** with a ribbed golden cupola and reward beacon.
//! - **West Tactical Armory / Quick-Buy Pavilion (`x = -29..=-16`)**: Open-air four-sided arched
//!   quartz & prismarine lounge housing an Ender Chest, Team Chest, Anvil, Crafting Table,
//!   Enchanting Table with Bookshelves, and decorative 8-Team BedWars wool displays.

use crate::block;
use crate::chunk::ChunkBlockEntity;
use crate::generator::EmptyGenerator;
use crate::original_maps::primitives::{
    biome, coord_hash, facing_meta_2_5, is_full_standable_solid, organic_noise, rot_0_15_for_dir,
    sculpt_round_island, stair_meta, MapCanvas, StrataPalette,
};
use crate::World;
use a05777mc_nbt::{NbtCompound, NbtTag};
use a05777mc_types::{BlockPos, BlockState, ChunkPos, Difficulty, Dimension, Direction, Location};
use std::collections::HashSet;
use std::sync::Arc;

/// Main plaza deck Y coordinate (players stand at `y = 65.0`).
pub const BEDWARS_LOBBY_DECK_Y: i32 = 64;

/// Recommended void teleport threshold for `maps/bedwars_lobby`.
pub const BEDWARS_LOBBY_VOID_Y: f64 = 40.0;

/// Strict horizontal footprint boundary (`|x|, |z| <= 56`).
pub const BEDWARS_LOBBY_MAX_ABS_XZ: i32 = 56;

/// Strict maximum chunk budget (`<= 52` chunks, ~2.5–3.0 MiB RAM).
pub const BEDWARS_LOBBY_MAX_CHUNKS: usize = 52;

/// Exact player spawn `(x, y, z, yaw, pitch)` on the South Ceremonial Sky-Dock facing North (`-Z`).
pub const BEDWARS_LOBBY_SPAWN: (f64, f64, f64, f32, f32) = (0.5, 65.0, 12.5, 180.0, 0.0);

/// Exact `(id, x, y, z, yaw)` specifications for all 8 BedWars Lobby NPCs:
/// 6 elevated northern arc pedestals (`y = 66.0`), 1 central spotlight pedestal (`bw_rush`, `y = 65.0`),
/// and 1 eastern Main Hub return pedestal (`goto_main`, `y = 65.0`).
pub const BEDWARS_LOBBY_NPCS: &[(&str, f64, f64, f64, f32)] = &[
    ("bw_solo", -10.5, 66.0, -7.5, -32.0),
    ("bw_doubles", -6.5, 66.0, -9.5, -20.0),
    ("bw_quads", -2.5, 66.0, -10.5, -8.0),
    ("bw_quick_join", 1.5, 66.0, -10.5, 8.0),
    ("bw_stats", 5.5, 66.0, -9.5, 20.0),
    ("bw_shop", 9.5, 66.0, -7.5, 32.0),
    ("bw_rush", 0.5, 65.0, -3.5, 0.0),
    ("goto_main", 8.5, 65.0, 7.5, 135.0),
];

/// Geometric specification of a single floating stepping pad in the East Sky-Parkour course.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SkyParkourPad {
    pub min_x: i32,
    pub y: i32,
    pub min_z: i32,
    pub size_x: i32,
    pub size_z: i32,
    pub block_id: u16,
    pub metadata: u8,
}

impl SkyParkourPad {
    pub const fn max_x_exclusive(self) -> i32 {
        self.min_x + self.size_x
    }

    pub const fn max_z_exclusive(self) -> i32 {
        self.min_z + self.size_z
    }

    /// Exact edge-to-edge horizontal Euclidean gap between `self` and `next` in the XZ plane.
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

/// Launch platform connecting the East Citadel edge to Pad 1 of the East Sky-Parkour course.
pub const BEDWARS_LOBBY_PARKOUR_TAKEOFF: SkyParkourPad = SkyParkourPad {
    min_x: 18,
    y: 64,
    min_z: 0,
    size_x: 2,
    size_z: 2,
    block_id: block::QUARTZ_BLOCK,
    metadata: 1,
};

/// Ordered 10-step East Floating Sky-Parkour course (`y = 65..=74`), where every consecutive jump
/// has strictly `dy = +1` and horizontal edge gap in `1.00..=2.00` blocks (`<= 3.5`), culminating
/// on the landing balcony of the scenic **Gold Observation Gazebo** (`y = 74`).
pub const BEDWARS_LOBBY_PARKOUR_PADS: [SkyParkourPad; 10] = [
    // Step 1 (y = 65): Δy = +1, gap = (1, 0), edge_gap = 1.00
    SkyParkourPad {
        min_x: 21,
        y: 65,
        min_z: -1,
        size_x: 2,
        size_z: 2,
        block_id: block::QUARTZ_BLOCK,
        metadata: 0,
    },
    // Step 2 (y = 66): Δy = +1, gap = (1, 1), edge_gap = 1.41
    SkyParkourPad {
        min_x: 24,
        y: 66,
        min_z: -4,
        size_x: 2,
        size_z: 2,
        block_id: block::PRISMARINE,
        metadata: 1,
    },
    // Step 3 (y = 67): Δy = +1, gap = (1, 1), edge_gap = 1.41
    SkyParkourPad {
        min_x: 27,
        y: 67,
        min_z: -7,
        size_x: 2,
        size_z: 2,
        block_id: block::SEA_LANTERN,
        metadata: 0,
    },
    // Step 4 (y = 68): Δy = +1, gap = (2, 0), edge_gap = 2.00
    SkyParkourPad {
        min_x: 31,
        y: 68,
        min_z: -9,
        size_x: 2,
        size_z: 2,
        block_id: block::DIAMOND_BLOCK,
        metadata: 0,
    },
    // Step 5 (y = 69): Δy = +1, gap = (2, 0), edge_gap = 2.00
    SkyParkourPad {
        min_x: 35,
        y: 69,
        min_z: -9,
        size_x: 2,
        size_z: 2,
        block_id: block::EMERALD_BLOCK,
        metadata: 0,
    },
    // Step 6 (y = 70): Δy = +1, gap = (2, 0), edge_gap = 2.00
    SkyParkourPad {
        min_x: 39,
        y: 70,
        min_z: -7,
        size_x: 2,
        size_z: 2,
        block_id: block::QUARTZ_BLOCK,
        metadata: 1,
    },
    // Step 7 (y = 71): Δy = +1, gap = (1, 1), edge_gap = 1.41
    SkyParkourPad {
        min_x: 42,
        y: 71,
        min_z: -4,
        size_x: 2,
        size_z: 2,
        block_id: block::PRISMARINE,
        metadata: 1,
    },
    // Step 8 (y = 72): Δy = +1, gap = (0, 2), edge_gap = 2.00
    SkyParkourPad {
        min_x: 43,
        y: 72,
        min_z: 0,
        size_x: 2,
        size_z: 2,
        block_id: block::SEA_LANTERN,
        metadata: 0,
    },
    // Step 9 (y = 73): Δy = +1, gap = (0, 2), edge_gap = 2.00
    SkyParkourPad {
        min_x: 41,
        y: 73,
        min_z: 4,
        size_x: 2,
        size_z: 2,
        block_id: block::GOLD_BLOCK,
        metadata: 0,
    },
    // Step 10 (y = 74): 3×3 East Landing Balcony of the Gold Observation Gazebo!
    // Δy = +1, gap = (2, 0), edge_gap = 2.00
    SkyParkourPad {
        min_x: 36,
        y: 74,
        min_z: 6,
        size_x: 3,
        size_z: 3,
        block_id: block::GOLD_BLOCK,
        metadata: 0,
    },
];

/// Elevated northern arc NPC pedestal themes `(block_x, block_z, top_block_id, top_meta, carpet_meta)`.
const ELEVATED_ARC_THEMES: [(i32, i32, u16, u8, u8); 6] = [
    (-11, -8, block::WOOL, 5, 5),         // bw_solo (lime)
    (-7, -10, block::WOOL, 3, 3),         // bw_doubles (aqua)
    (-3, -11, block::WOOL, 4, 4),         // bw_quads (yellow)
    (1, -11, block::GOLD_BLOCK, 0, 1),    // bw_quick_join (gold / orange)
    (5, -10, block::DIAMOND_BLOCK, 0, 9), // bw_stats (diamond / cyan)
    (9, -8, block::WOOL, 14, 14),         // bw_shop (red)
];

/// Center of the scenic Gold Observation Gazebo island (`y = 74`).
const GAZEBO_CENTER: (i32, i32, i32) = (32, 74, 8);

/// Key interactive workstation coordinates inside the West Tactical Armory Pavilion.
const ARMORY_ENDER_CHEST: BlockPos = BlockPos::new(-25, 65, 0);
const ARMORY_TEAM_CHEST: BlockPos = BlockPos::new(-25, 65, -2);
const ARMORY_ANVIL: BlockPos = BlockPos::new(-24, 65, -4);
const ARMORY_ENCHANT_TABLE: BlockPos = BlockPos::new(-24, 65, 4);

/// All 4 active Sky Beacons `(beacon_pos, tint_glass_meta)` verified for sky-beam clearance.
const SKY_BEACONS: [(BlockPos, u8); 4] = [
    (BlockPos::new(0, 70, -31), 3),   // North Shrine Center Victory Beacon (aqua/cyan)
    (BlockPos::new(-9, 69, -37), 14), // North Shrine Red Bed Beacon (red)
    (BlockPos::new(9, 69, -37), 11),  // North Shrine Blue Bed Beacon (blue)
    (BlockPos::new(32, 75, 8), 4),    // East Parkour Gold Observation Gazebo Beacon (gold)
];

/// Palette of 1.8.9–26.4.1 safe vanilla block states shared across all architectural passes.
#[derive(Copy, Clone)]
struct Palette {
    grass: BlockState,
    dirt: BlockState,
    coarse_dirt: BlockState,
    stone: BlockState,
    andesite: BlockState,
    pol_andesite: BlockState,
    pol_diorite: BlockState,
    cobble: BlockState,
    mossy_cobble: BlockState,
    stone_brick: BlockState,
    mossy_sb: BlockState,
    chiseled_sb: BlockState,
    cobble_wall: BlockState,
    quartz: BlockState,
    quartz_chiseled: BlockState,
    quartz_pillar_y: BlockState,
    quartz_slab: BlockState,
    quartz_slab_top: BlockState,
    prism_brick: BlockState,
    prism_dark: BlockState,
    sea_lantern: BlockState,
    glowstone: BlockState,
    beacon: BlockState,
    iron: BlockState,
    gold: BlockState,
    diamond: BlockState,
    emerald: BlockState,
    obsidian: BlockState,
    iron_bars: BlockState,
    water: BlockState,
    sandstone_smooth: BlockState,
    sandstone_chiseled: BlockState,
    clay_red: BlockState,
    clay_blue: BlockState,
    wool_white: BlockState,
    wool_red: BlockState,
    wool_blue: BlockState,
    glass_white: BlockState,
    glass_lb: BlockState,
    glass_cyan: BlockState,
    glass_blue: BlockState,
    glass_red: BlockState,
    glass_yellow: BlockState,
    glass_orange: BlockState,
    glass_lime: BlockState,
    glass_green: BlockState,
    pane_cyan: BlockState,
    pane_lb: BlockState,
    oak_log: BlockState,
    birch_log: BlockState,
    dark_oak_log: BlockState,
    oak_planks: BlockState,
    birch_planks: BlockState,
    spruce_planks: BlockState,
    dark_oak_planks: BlockState,
    dark_oak_slab: BlockState,
    oak_fence: BlockState,
    spruce_fence: BlockState,
    birch_fence: BlockState,
    oak_leaves: BlockState,
    birch_leaves: BlockState,
    jungle_leaves: BlockState,
    dark_oak_leaves: BlockState,
    bookshelf: BlockState,
    enchant_table: BlockState,
    anvil: BlockState,
    crafting_table: BlockState,
    iron_ore: BlockState,
    gold_ore: BlockState,
    lapis_ore: BlockState,
    diamond_ore: BlockState,
    emerald_ore: BlockState,
    red_flower: BlockState,
    blue_orchid: BlockState,
    yellow_flower: BlockState,
    carpet_white: BlockState,
    carpet_cyan: BlockState,
    carpet_lb: BlockState,
    carpet_red: BlockState,
    carpet_blue: BlockState,
    carpet_yellow: BlockState,
}

impl Palette {
    const fn new() -> Self {
        Self {
            grass: BlockState::new(block::GRASS, 0),
            dirt: BlockState::new(block::DIRT, 0),
            coarse_dirt: BlockState::new(block::DIRT, 1),
            stone: BlockState::new(block::STONE, 0),
            andesite: BlockState::new(block::STONE, 5),
            pol_andesite: BlockState::new(block::STONE, 6),
            pol_diorite: BlockState::new(block::STONE, 4),
            cobble: BlockState::new(block::COBBLESTONE, 0),
            mossy_cobble: BlockState::new(block::MOSSY_COBBLESTONE, 0),
            stone_brick: BlockState::new(block::STONE_BRICK, 0),
            mossy_sb: BlockState::new(block::STONE_BRICK, 1),
            chiseled_sb: BlockState::new(block::STONE_BRICK, 3),
            cobble_wall: BlockState::new(block::COBBLESTONE_WALL, 0),
            quartz: BlockState::new(block::QUARTZ_BLOCK, 0),
            quartz_chiseled: BlockState::new(block::QUARTZ_BLOCK, 1),
            quartz_pillar_y: BlockState::new(block::QUARTZ_BLOCK, 2),
            quartz_slab: BlockState::new(block::STONE_SLAB, 7),
            quartz_slab_top: BlockState::new(block::STONE_SLAB, 7 | 8),
            prism_brick: BlockState::new(block::PRISMARINE, 1),
            prism_dark: BlockState::new(block::PRISMARINE, 2),
            sea_lantern: BlockState::new(block::SEA_LANTERN, 0),
            glowstone: BlockState::new(block::GLOWSTONE, 0),
            beacon: BlockState::new(block::BEACON, 0),
            iron: BlockState::new(block::IRON_BLOCK, 0),
            gold: BlockState::new(block::GOLD_BLOCK, 0),
            diamond: BlockState::new(block::DIAMOND_BLOCK, 0),
            emerald: BlockState::new(block::EMERALD_BLOCK, 0),
            obsidian: BlockState::new(block::OBSIDIAN, 0),
            iron_bars: BlockState::new(block::IRON_BARS, 0),
            water: BlockState::new(block::WATER, 0),
            sandstone_smooth: BlockState::new(block::SANDSTONE, 2),
            sandstone_chiseled: BlockState::new(block::SANDSTONE, 1),
            clay_red: BlockState::new(block::STAINED_HARDENED_CLAY, 14),
            clay_blue: BlockState::new(block::STAINED_HARDENED_CLAY, 11),
            wool_white: BlockState::new(block::WOOL, 0),
            wool_red: BlockState::new(block::WOOL, 14),
            wool_blue: BlockState::new(block::WOOL, 11),
            glass_white: BlockState::new(block::STAINED_GLASS, 0),
            glass_lb: BlockState::new(block::STAINED_GLASS, 3),
            glass_cyan: BlockState::new(block::STAINED_GLASS, 9),
            glass_blue: BlockState::new(block::STAINED_GLASS, 11),
            glass_red: BlockState::new(block::STAINED_GLASS, 14),
            glass_yellow: BlockState::new(block::STAINED_GLASS, 4),
            glass_orange: BlockState::new(block::STAINED_GLASS, 1),
            glass_lime: BlockState::new(block::STAINED_GLASS, 5),
            glass_green: BlockState::new(block::STAINED_GLASS, 13),
            pane_cyan: BlockState::new(block::STAINED_GLASS_PANE, 9),
            pane_lb: BlockState::new(block::STAINED_GLASS_PANE, 3),
            oak_log: BlockState::new(block::LOG, 0),
            birch_log: BlockState::new(block::LOG, 2),
            dark_oak_log: BlockState::new(block::LOG2, 1),
            oak_planks: BlockState::new(block::PLANKS, 0),
            birch_planks: BlockState::new(block::PLANKS, 2),
            spruce_planks: BlockState::new(block::PLANKS, 1),
            dark_oak_planks: BlockState::new(block::PLANKS, 5),
            dark_oak_slab: BlockState::new(block::WOODEN_SLAB, 5),
            oak_fence: BlockState::new(block::FENCE, 0),
            spruce_fence: BlockState::new(block::SPRUCE_FENCE, 0),
            birch_fence: BlockState::new(block::BIRCH_FENCE, 0),
            // Strictly set no-decay bit (| 4) on EVERY leaf block!
            oak_leaves: BlockState::new(block::LEAVES, 4),
            birch_leaves: BlockState::new(block::LEAVES, 6),
            jungle_leaves: BlockState::new(block::LEAVES, 7),
            dark_oak_leaves: BlockState::new(block::LEAVES2, 5),
            bookshelf: BlockState::new(block::BOOKSHELF, 0),
            enchant_table: BlockState::new(block::ENCHANTING_TABLE, 0),
            anvil: BlockState::new(block::ANVIL, 0),
            crafting_table: BlockState::new(block::CRAFTING_TABLE, 0),
            iron_ore: BlockState::new(block::IRON_ORE, 0),
            gold_ore: BlockState::new(block::GOLD_ORE, 0),
            lapis_ore: BlockState::new(block::LAPIS_ORE, 0),
            diamond_ore: BlockState::new(block::DIAMOND_ORE, 0),
            emerald_ore: BlockState::new(block::EMERALD_ORE, 0),
            red_flower: BlockState::new(block::RED_FLOWER, 0),
            blue_orchid: BlockState::new(block::RED_FLOWER, 1),
            yellow_flower: BlockState::new(block::YELLOW_FLOWER, 0),
            carpet_white: BlockState::new(block::CARPET, 0),
            carpet_cyan: BlockState::new(block::CARPET, 9),
            carpet_lb: BlockState::new(block::CARPET, 3),
            carpet_red: BlockState::new(block::CARPET, 14),
            carpet_blue: BlockState::new(block::CARPET, 11),
            carpet_yellow: BlockState::new(block::CARPET, 4),
        }
    }

    const fn island_strata(&self, accent: BlockState) -> StrataPalette {
        StrataPalette {
            sub_surface: self.dirt,
            deep_primary: self.stone,
            deep_secondary: self.andesite,
            accent,
            tip: Some(self.cobble),
        }
    }
}

#[inline]
const fn stair(id: u16, ascend: Direction, upside_down: bool) -> BlockState {
    BlockState::new(id, stair_meta(ascend, upside_down))
}

/// Builds a 6-connected tapered crystal spire (zero single-block floating crumbs) advancing
/// along `(vx, vy, vz)` from `(ox, oy, oz)`.
#[allow(clippy::too_many_arguments)]
fn build_connected_crystal_spire(
    canvas: &mut MapCanvas,
    ox: i32,
    oy: i32,
    oz: i32,
    vx: f64,
    vy: f64,
    vz: f64,
    length: i32,
    outer: BlockState,
    inner: BlockState,
    core: BlockState,
) {
    let mut prev = (ox, oy, oz);
    for step in 0..=length {
        let t = f64::from(step);
        let cx = ox + (vx * t).round() as i32;
        let cy = oy + (vy * t).round() as i32;
        let cz = oz + (vz * t).round() as i32;
        if !(42..=120).contains(&cy) {
            break;
        }
        let mat = if step == 1 || step == 2 {
            core
        } else if step % 2 == 0 {
            inner
        } else {
            outer
        };
        // Connect axis-by-axis from `prev` to `(cx, cy, cz)` so EVERY step is strictly 6-connected!
        let (mut px, mut py, mut pz) = prev;
        while py != cy {
            py += (cy - py).signum();
            canvas.set(px, py, pz, mat);
        }
        while px != cx {
            px += (cx - px).signum();
            canvas.set(px, py, pz, outer);
        }
        while pz != cz {
            pz += (cz - pz).signum();
            canvas.set(px, py, pz, outer);
        }
        canvas.set(cx, cy, cz, mat);
        if step <= 1 {
            // Faceted crystal base collar
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                canvas.set_if_air(cx + dx, cy, cz + dz, outer);
            }
        }
        prev = (cx, cy, cz);
    }
}

/// Builds a 6-connected ribbed classical cupola dome seated solidly on a perimeter ring at `base_y`.
#[allow(clippy::too_many_arguments)]
fn build_connected_dome(
    canvas: &mut MapCanvas,
    cx: i32,
    base_y: i32,
    cz: i32,
    radius: f64,
    height: i32,
    shell: BlockState,
    rib: BlockState,
    apex_accent: BlockState,
) {
    let ir = radius.ceil() as i32;
    for dy in 0..=height {
        let t0 = (f64::from(dy) / f64::from(height)).clamp(0.0, 1.0);
        let t1 = (f64::from((dy + 1).min(height)) / f64::from(height)).clamp(0.0, 1.0);
        let r_outer = radius * (1.0 - t0 * t0).max(0.0).sqrt();
        let r_inner = if dy == height {
            0.0
        } else {
            (radius * (1.0 - t1 * t1).max(0.0).sqrt() - 0.85).max(0.0)
        };
        for dx in -ir..=ir {
            for dz in -ir..=ir {
                let d = f64::from(dx * dx + dz * dz).sqrt();
                if d <= r_outer + 0.35 && d >= r_inner {
                    let is_rib = dx == 0 || dz == 0 || dx.abs() == dz.abs();
                    let mat = if dy == height {
                        apex_accent
                    } else if is_rib {
                        rib
                    } else {
                        shell
                    };
                    canvas.set(cx + dx, base_y + dy, cz + dz, mat);
                }
            }
        }
    }
}

/// Places a 1.8.9 Wall Banner (`177`) with authentic `Banner` TileEntity NBT.
/// Ensures the backing block behind the banner (opposite `facing`) is solid so no banner ever floats!
fn place_wall_banner(
    canvas: &mut MapCanvas,
    pos: BlockPos,
    facing: Direction,
    wool_meta: u8,
    patterns: &[(&str, u8)],
) {
    let horiz = match facing {
        Direction::North | Direction::South | Direction::East | Direction::West => facing,
        _ => Direction::South,
    };
    let backing_pos = pos.offset(horiz.opposite());
    if !block::is_solid(canvas.get_pos(backing_pos).block_id()) {
        canvas.set_pos(backing_pos, BlockState::new(block::QUARTZ_BLOCK, 0));
    }
    canvas.set_pos(pos, BlockState::new(block::WALL_BANNER, facing_meta_2_5(horiz)));
    let mut root = NbtCompound::new();
    root.insert("id", "Banner");
    root.insert("x", pos.x);
    root.insert("y", pos.y);
    root.insert("z", pos.z);
    root.insert("Base", i32::from(15u8.saturating_sub(wool_meta & 0x0F)));
    let pat_list: Vec<NbtTag> = patterns
        .iter()
        .map(|(code, p_wool)| {
            let mut c = NbtCompound::new();
            c.insert("Pattern", *code);
            c.insert("Color", i32::from(15u8.saturating_sub(p_wool & 0x0F)));
            NbtTag::Compound(c)
        })
        .collect();
    root.insert("Patterns", NbtTag::List(pat_list));
    if let Ok(nbt) = a05777mc_nbt::to_bytes("", &root) {
        canvas.block_entities.insert(
            pos,
            ChunkBlockEntity {
                x: pos.x,
                y: pos.y,
                z: pos.z,
                id: "Banner".to_string(),
                nbt,
            },
        );
    }
}

/// Builds the complete deterministic `bedwars_lobby` [`MapCanvas`] in memory.
pub fn build_bedwars_lobby_canvas() -> MapCanvas {
    let p = Palette::new();
    let mut canvas = MapCanvas::new(biome::PLAINS);

    // Pass 1: Central Floating Citadel Island & North Shrine Promontory with tapered rocky undersides
    sculpt_central_citadel_island(&mut canvas, &p);

    // Pass 2: South Ceremonial Sky-Dock, Sunburst Plaza, 8-NPC Amphitheater & East Return Archway
    build_plaza_skydock_and_npcs(&mut canvas, &p);

    // Pass 3: Monumental Twin Floating Bed Shrine (Red & Blue Giant Beds, Sky-Arch, Banners, Beacons)
    build_north_twin_bed_shrine(&mut canvas, &p);

    // Pass 4: Four Satellite Floating Generator Islands (NW Diamond, NE Emerald, SW Iron, SE Gold)
    //         linked by 4 graceful arched quartz & oak sky-bridges with custom trees
    build_satellite_generator_archipelago(&mut canvas, &p);

    // Pass 5: West Tactical Armory / Quick-Buy Pavilion (Ender Chest, Anvil, Enchant Table, Team Wools)
    build_west_tactical_armory(&mut canvas, &p);

    // Pass 6: East Floating Sky-Parkour Course (10 crisp jumps) & Scenic Gold Observation Gazebo
    build_east_sky_parkour_and_gazebo(&mut canvas, &p);

    // Pass 7: Cliffside Balustrades, Lantern Posts, Botanical Trees, Wildflowers & Ambient Lighting
    decorate_balustrades_trees_and_lighting(&mut canvas, &p);

    // Pass 7.5: Seal any remaining unguarded interior 1×1 straight-through void pinholes
    seal_interior_void_pinholes(&mut canvas, &p);

    // Pass 8: Authoritative final stamp of all hard gameplay, NPC, sightline, parkour & beacon anchors
    stamp_authoritative_invariants(&mut canvas, &p);

    canvas
}

/// Populates `world` with the exclusive BedWars Sky Archipelago Citadel (`maps/bedwars_lobby`),
/// verifying every structural, sightline, chunk-budget, and lighting invariant before flushing.
pub fn populate_bedwars_lobby(world: &World) {
    let canvas = build_bedwars_lobby_canvas();
    if let Err(err) = verify_bedwars_lobby_invariants(&canvas) {
        panic!("bedwars_lobby invariant check failed: {err}");
    }
    canvas.flush_to_world(world);
    let (sx, sy, sz, yaw, pitch) = BEDWARS_LOBBY_SPAWN;
    world.set_spawn_location(Location::new(sx, sy, sz, yaw, pitch, true));
}

// ============================================================================
// PASS 1: CENTRAL FLOATING CITADEL ISLAND & TAPERED ROCKY UNDERSIDES
// ============================================================================

/// Smooth multi-lobe signed elevation field (`> 0` inside the central floating island).
fn central_island_field(x: i32, z: i32) -> f64 {
    let fx = f64::from(x);
    let fz = f64::from(z);

    // Expansive central sunlit plaza core
    let core = 1.0 - ((fx / 19.5).powi(2) + (fz / 18.0).powi(2)).sqrt();
    // South Ceremonial Sky-Dock prow
    let south_dock = 1.0 - ((fx / 8.8).powi(2) + ((fz - 14.0) / 7.5).powi(2)).sqrt();
    // West Tactical Armory promontory (extended cleanly to support scenic garden trees behind Armory!)
    let west_armory = 1.0 - (((fx + 22.0) / 12.2).powi(2) + (fz / 10.5).powi(2)).sqrt();
    // East Return Archway & Parkour launch promontory
    let east_launch = 1.0 - (((fx - 15.0) / 7.2).powi(2) + ((fz - 3.5) / 8.2).powi(2)).sqrt();
    // Four diagonal sky-bridge pier lobes
    let nw_pier = 1.0 - (((fx + 14.0) / 4.8).powi(2) + ((fz + 14.0) / 4.8).powi(2)).sqrt();
    let ne_pier = 1.0 - (((fx - 14.0) / 4.8).powi(2) + ((fz + 14.0) / 4.8).powi(2)).sqrt();
    let sw_pier = 1.0 - (((fx + 14.0) / 4.8).powi(2) + ((fz - 14.0) / 4.8).powi(2)).sqrt();
    let se_pier = 1.0 - (((fx - 14.0) / 4.8).powi(2) + ((fz - 14.0) / 4.8).powi(2)).sqrt();

    let base = core
        .max(south_dock)
        .max(west_armory)
        .max(east_launch)
        .max(nw_pier)
        .max(ne_pier)
        .max(sw_pier)
        .max(se_pier);

    let dist = fx.hypot(fz);
    let noise_amp = ((dist - 12.0) / 14.0).clamp(0.0, 1.0) * 0.055;
    let angle = fz.atan2(fx);
    let scallop = (angle * 6.0).sin() * 0.40 + organic_noise(x, z, 211) * 0.60;
    base + scallop * noise_amp
}

/// Evaluates an asymmetric jagged rock stalactite keel cone centered at `(cx, cz)`.
#[inline]
fn crag_cone(x: i32, z: i32, cx: f64, cz: f64, radius: f64, depth: f64) -> f64 {
    let d = (f64::from(x) - cx).hypot(f64::from(z) - cz);
    if d >= radius {
        0.0
    } else {
        depth * (1.0 - d / radius).powf(1.50)
    }
}

fn sculpt_central_citadel_island(canvas: &mut MapCanvas, p: &Palette) {
    let deck_y = BEDWARS_LOBBY_DECK_Y;
    const MIN_X: i32 = -35;
    const MAX_X: i32 = 24;
    const MIN_Z: i32 = -22;
    const MAX_Z: i32 = 23;
    const WIDTH: usize = (MAX_X - MIN_X + 1) as usize;
    const DEPTH: usize = (MAX_Z - MIN_Z + 1) as usize;

    // Precompute island footprint mask and seal any 1×1 interior pinhole surrounded on all 4
    // cardinal sides by island land (e.g., the lobe junction at (-17, 10)) so the surface and
    // tapered rocky underside are both sculpted seamlessly with zero straight-through void holes.
    let mut filled = vec![false; WIDTH * DEPTH];
    for x in MIN_X..=MAX_X {
        for z in MIN_Z..=MAX_Z {
            if central_island_field(x, z) > 0.0 {
                let idx = (x - MIN_X) as usize * DEPTH + (z - MIN_Z) as usize;
                filled[idx] = true;
            }
        }
    }
    loop {
        let mut to_fill = Vec::new();
        for ix in 1..(WIDTH - 1) {
            for iz in 1..(DEPTH - 1) {
                let idx = ix * DEPTH + iz;
                if !filled[idx]
                    && filled[(ix - 1) * DEPTH + iz]
                    && filled[(ix + 1) * DEPTH + iz]
                    && filled[ix * DEPTH + (iz - 1)]
                    && filled[ix * DEPTH + (iz + 1)]
                {
                    to_fill.push(idx);
                }
            }
        }
        if to_fill.is_empty() {
            break;
        }
        for idx in to_fill {
            filled[idx] = true;
        }
    }

    for x in MIN_X..=MAX_X {
        for z in MIN_Z..=MAX_Z {
            let idx = (x - MIN_X) as usize * DEPTH + (z - MIN_Z) as usize;
            if !filled[idx] {
                continue;
            }
            let raw_field = central_island_field(x, z);
            // Sealed interior pinholes inherit a small positive elevation field so they receive
            // seamless grass surface & rocky keel support matching their 4 solid neighbors.
            let field = if raw_field > 0.0 { raw_field } else { 0.06 };

            let h = coord_hash(x, deck_y, z, 401);
            let top = if field < 0.055 {
                if h.is_multiple_of(3) {
                    p.stone_brick
                } else if h.is_multiple_of(2) {
                    p.andesite
                } else {
                    p.mossy_cobble
                }
            } else {
                p.grass
            };
            canvas.set(x, deck_y, z, top);

            // Multi-spire tapered rock underside descending cleanly to y = 45..63 (above void_y = 40!)
            let edge_t = (field * 4.2).clamp(0.0, 1.0);
            let keel = crag_cone(x, z, 0.0, 0.0, 20.0, 17.5)
                .max(crag_cone(x, z, 0.0, 13.0, 10.0, 14.0))
                .max(crag_cone(x, z, -21.0, 0.0, 11.0, 14.0))
                .max(crag_cone(x, z, 14.0, 4.0, 9.0, 12.0))
                .max(crag_cone(x, z, -10.0, -10.0, 10.0, 13.5))
                .max(crag_cone(x, z, 10.0, -10.0, 10.0, 13.5));

            let ripple = organic_noise(x, z, 307) * 2.2 + organic_noise(x * 2, z * 2, 509) * 1.1;
            let stalactite = if edge_t > 0.32 && coord_hash(x / 2, 0, z / 2, 733).is_multiple_of(7)
            {
                2.8
            } else {
                0.0
            };

            let depth = ((keel * edge_t.powf(0.55)) + edge_t * 2.5 + ripple * edge_t + stalactite)
                .round()
                .clamp(2.0, 19.0) as i32;

            for dy in 1..=depth {
                let y = deck_y - dy;
                if y < 44 {
                    break;
                }
                let vh = coord_hash(x, y, z, 613);
                let band = (y + (organic_noise(x, z, 223) * 2.0).round() as i32).rem_euclid(5);
                let crystal_vein = dy >= 5 && dy < depth && vh.is_multiple_of(53);

                let mat = if dy == 1 {
                    if field < 0.06 {
                        p.cobble
                    } else {
                        p.dirt
                    }
                } else if dy == 2 {
                    if vh.is_multiple_of(3) {
                        p.coarse_dirt
                    } else {
                        p.dirt
                    }
                } else if dy == depth {
                    if vh.is_multiple_of(3) {
                        p.cobble
                    } else if vh.is_multiple_of(2) {
                        p.andesite
                    } else {
                        p.stone
                    }
                } else if crystal_vein {
                    if vh.is_multiple_of(106) {
                        p.sea_lantern
                    } else if vh.is_multiple_of(159) {
                        p.glowstone
                    } else {
                        p.glass_cyan
                    }
                } else if dy >= 6 && vh.is_multiple_of(47) {
                    match (vh / 47) % 5 {
                        0 => p.diamond_ore,
                        1 => p.emerald_ore,
                        2 => p.gold_ore,
                        3 => p.lapis_ore,
                        _ => p.iron_ore,
                    }
                } else if band == 0 {
                    p.andesite
                } else if band == 3 {
                    if vh.is_multiple_of(3) {
                        p.mossy_cobble
                    } else {
                        p.cobble
                    }
                } else if vh.is_multiple_of(5) {
                    p.cobble
                } else {
                    p.stone
                };
                canvas.set(x, y, z, mat);
            }
        }
    }

    // Glowing cyan/gold crystal veins rooted cleanly into the lowest solid rock of the underside crags
    for &(gx, gz, vx, vy, vz, len, gold_tint) in &[
        (-8, -10, -0.40, -0.85, -0.32, 5i32, false),
        (8, -10, 0.40, -0.85, -0.32, 5, false),
        (-9, 10, -0.38, -0.85, 0.30, 5, true),
        (9, 10, 0.38, -0.85, 0.30, 5, true),
        (0, 0, 0.0, -1.0, 0.0, 5, false),
        (-22, 0, -0.45, -0.85, 0.0, 5, false),
        (0, 16, 0.0, -0.85, 0.40, 5, true),
    ] {
        let mut root_y = deck_y - 2;
        for y in (44..=deck_y).rev() {
            if block::is_solid(canvas.get(gx, y, gz).block_id()) {
                root_y = y;
            }
        }
        let (outer, inner, core) = if gold_tint {
            (p.glass_yellow, p.glass_orange, p.glowstone)
        } else {
            (p.glass_cyan, p.glass_lb, p.sea_lantern)
        };
        build_connected_crystal_spire(canvas, gx, root_y + 1, gz, vx, vy, vz, len, outer, inner, core);
    }

    // Dangling iron-bar lantern chains suspended cleanly beneath solid rock overhangs
    for &(cx, cz, len) in &[
        (-13, -6, 5),
        (13, -6, 5),
        (-12, 12, 5),
        (12, 12, 5),
        (-24, -6, 4),
        (-24, 6, 4),
    ] {
        let mut bottom_y = deck_y;
        for y in (44..=deck_y).rev() {
            if block::is_solid(canvas.get(cx, y, cz).block_id()) {
                bottom_y = y;
            }
        }
        if bottom_y < deck_y - 3 {
            for dy in 1..=len {
                let py = bottom_y - dy;
                if py >= 43 {
                    let mat = if dy == len {
                        p.sea_lantern
                    } else if dy == len - 1 {
                        p.quartz_slab_top
                    } else {
                        p.iron_bars
                    };
                    canvas.set_if_air(cx, py, cz, mat);
                }
            }
        }
    }
}

// ============================================================================
// PASS 2: SOUTH CEREMONIAL SKY-DOCK, SUNBURST PLAZA, 8 NPCS & RETURN ARCHWAY
// ============================================================================

fn build_plaza_skydock_and_npcs(canvas: &mut MapCanvas, p: &Palette) {
    let deck_y = BEDWARS_LOBBY_DECK_Y;

    // --- 2A. Central Sunburst Plaza (r <= 15.8 at y = 64) ---
    // Luminous geometric quartz, polished diorite, prismarine & hidden sea-lantern compass floor!
    for x in -16i32..=16 {
        for z in -16i32..=12 {
            let dist = f64::from(x * x + z * z).sqrt();
            if dist > 15.8 {
                continue;
            }
            let ax = x.abs();
            let az = z.abs();
            let on_axis = ax <= 1 || az <= 1;
            let on_diag = (ax - az).abs() <= 1 && dist <= 13.5;

            let floor_mat = if dist <= 2.3 {
                if x == 0 && z == 0 {
                    p.sea_lantern
                } else if ax == 1 && az == 1 {
                    p.gold
                } else {
                    p.quartz_chiseled
                }
            } else if (4.4..=5.4).contains(&dist) {
                if on_axis || on_diag {
                    p.sea_lantern
                } else {
                    p.prism_dark
                }
            } else if (9.2..=10.3).contains(&dist) {
                if (x + z).rem_euclid(3) == 0 {
                    p.sea_lantern
                } else if (x + z).rem_euclid(2) == 0 {
                    p.prism_brick
                } else {
                    p.quartz_chiseled
                }
            } else if (13.8..=15.8).contains(&dist) {
                if (x + z).rem_euclid(5) == 0 {
                    p.sea_lantern
                } else if dist > 14.9 {
                    p.prism_dark
                } else {
                    p.quartz
                }
            } else if on_axis {
                if (ax + az) % 4 == 0 {
                    p.sea_lantern
                } else if ax == 0 || az == 0 {
                    p.quartz
                } else {
                    p.pol_diorite
                }
            } else if on_diag {
                if (ax + az) % 6 == 0 {
                    p.sea_lantern
                } else {
                    p.quartz
                }
            } else if (ax + az) % 4 == 0 {
                p.pol_andesite
            } else {
                p.stone_brick
            };
            canvas.set(x, deck_y, z, floor_mat);
            // Guarantee solid sub-deck directly beneath every plaza tile
            if !block::is_solid(canvas.get(x, deck_y - 1, z).block_id()) {
                canvas.set(x, deck_y - 1, z, p.stone);
            }
            // Keep central amphitheater crystal-clear up to y = 78
            for y in (deck_y + 1)..=(deck_y + 14) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // Flush glowing glass-and-lantern light strips tucked smoothly along cardinal & ring accents
    for &(lx, lz, glass) in &[
        (0, 0, p.glass_lb),
        (0, 5, p.glass_cyan),
        (5, 0, p.glass_cyan),
        (-5, 0, p.glass_cyan),
        (0, -8, p.glass_lb),
        (-6, 6, p.glass_white),
        (6, 6, p.glass_white),
        (-8, -2, p.glass_lb),
        (8, -2, p.glass_lb),
    ] {
        canvas.set(lx, deck_y - 1, lz, p.sea_lantern);
        canvas.set(lx, deck_y, lz, glass);
    }

    // --- 2B. South Ceremonial Sky-Dock (z = 8..=20, x = -8..=8) ---
    // Cantilevered royal marble & prismarine arrival deck facing North toward the NPCs!
    for x in -7i32..=7 {
        for z in 8i32..=20 {
            let ax = x.abs();
            // Graceful prow taper south of z = 16
            let max_w = match z {
                20 => 1,
                19 => 3,
                18 => 4,
                17 => 5,
                16 => 6,
                _ => 7,
            };
            if ax > max_w {
                continue;
            }
            // Flanking recessed illuminated turquoise reflecting water channels (x = ±5..±6, z = 11..14)
            // Keeping z = 9..10 dry & flat so walking diagonally from spawn to goto_main is effortless!
            let in_channel = (ax == 5 || ax == 6) && (11..=14).contains(&z);
            if in_channel {
                canvas.set(x, deck_y - 2, z, p.stone);
                canvas.set(
                    x,
                    deck_y - 1,
                    z,
                    if z % 2 == 0 {
                        p.sea_lantern
                    } else {
                        p.prism_brick
                    },
                );
                canvas.set(x, deck_y, z, p.water);
                for y in (deck_y + 1)..=(deck_y + 8) {
                    canvas.set(x, y, z, BlockState::AIR);
                }
                continue;
            }

            let mat = if x == 0 && z == 12 {
                // Exact spawn medallion (0, 64, 12)
                p.gold
            } else if ax <= 1 && (11..=13).contains(&z) {
                if ax == 1 && (z == 11 || z == 13) {
                    p.sea_lantern
                } else {
                    p.quartz_chiseled
                }
            } else if ax == max_w || z == 20 {
                if (x + z).rem_euclid(3) == 0 {
                    p.sea_lantern
                } else {
                    p.prism_dark
                }
            } else if ax == 4 && (9..=15).contains(&z) {
                // Crisp marble curb bordering the turquoise reflecting channels
                if z % 2 == 0 {
                    p.quartz_chiseled
                } else {
                    p.quartz
                }
            } else if ax == 0 {
                // Ceremonial red/blue/gold runner guiding eyes straight North from spawn!
                if z == 15 || z == 9 {
                    p.sea_lantern
                } else if z > 12 {
                    p.prism_brick
                } else {
                    p.quartz
                }
            } else if ax == 2 && (9..=16).contains(&z) {
                if z % 3 == 0 {
                    p.sea_lantern
                } else {
                    p.prism_brick
                }
            } else {
                p.quartz
            };
            canvas.set(x, deck_y, z, mat);
            if !block::is_solid(canvas.get(x, deck_y - 1, z).block_id()) {
                canvas.set(x, deck_y - 1, z, p.stone_brick);
            }
            if !block::is_solid(canvas.get(x, deck_y - 2, z).block_id()) {
                canvas.set(x, deck_y - 2, z, p.stone);
            }
            for y in (deck_y + 1)..=(deck_y + 12) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // Solid outer containment curb around both water channels (ax = 7, z = 10..=15 and z = 10, 15)
    for &sx in &[-1i32, 1] {
        for z in 10i32..=15 {
            canvas.set(sx * 7, deck_y, z, p.prism_dark);
            canvas.set(sx * 7, deck_y - 1, z, p.stone_brick);
            if (11..=14).contains(&z) {
                canvas.set(sx * 7, deck_y + 1, z, p.quartz_slab);
            }
        }
        for &cz in &[10i32, 15] {
            for dx in 5i32..=6 {
                canvas.set(sx * dx, deck_y, cz, p.quartz);
                canvas.set(sx * dx, deck_y - 1, cz, p.stone_brick);
            }
        }
    }

    // Sculpted Rear Ceremonial Sky-Dock Wing-Arch (z = 16..=19, BEHIND spawn z = 12.5!)
    // Creates a dramatic arrival frame when turning around without EVER entering northern sightlines!
    for &sx in &[-1i32, 1] {
        // Flanking twin arrival pylons at (±5, 65..70, 16)
        for y in (deck_y + 1)..=(deck_y + 5) {
            canvas.set(
                sx * 5,
                y,
                16,
                if y == deck_y + 1 || y == deck_y + 5 {
                    p.prism_dark
                } else {
                    p.quartz_pillar_y
                },
            );
        }
        canvas.set(sx * 5, deck_y + 6, 16, p.sea_lantern);
        canvas.set(sx * 5, deck_y + 7, 16, p.gold);

        // Sweeping marble sky-arch curving continuously up over z = 18 from x = ±4 to x = 0 at y = 71..73
        for &(dx, dy) in &[
            (4, 1),
            (4, 2),
            (4, 3),
            (4, 4),
            (4, 5),
            (3, 5),
            (3, 6),
            (2, 6),
            (2, 7),
            (1, 7),
            (0, 7),
        ] {
            canvas.set(
                sx * dx,
                deck_y + dy,
                18,
                if dy == 7 && dx == 0 {
                    p.sea_lantern
                } else if (dx == 4 && dy == 4) || (dx == 2 && dy == 6) {
                    p.prism_brick
                } else {
                    p.quartz
                },
            );
        }
        // Decorative inverted stair corbels under the rear arch
        canvas.set(
            sx * 3,
            deck_y + 4,
            18,
            stair(
                block::QUARTZ_STAIRS,
                if sx > 0 {
                    Direction::East
                } else {
                    Direction::West
                },
                true,
            ),
        );
        canvas.set(
            sx * 2,
            deck_y + 5,
            18,
            stair(
                block::QUARTZ_STAIRS,
                if sx > 0 {
                    Direction::East
                } else {
                    Direction::West
                },
                true,
            ),
        );

        // Team crest standing banners flanking the arrival dock behind spawn (z = 16)
        let (wool, accent) = if sx < 0 { (14u8, 4u8) } else { (11u8, 3u8) };
        canvas.place_standing_banner(
            BlockPos::new(sx * 3, deck_y + 1, 17),
            rot_0_15_for_dir(Direction::North),
            wool,
            &[("bo", accent), ("mr", 0)],
        );
    }
    // Crown jewel atop rear dock arch & cantilevered prow crystal finial at z = 20
    canvas.set(0, deck_y + 8, 18, p.gold);
    canvas.set(0, deck_y + 1, 20, p.prism_dark);
    canvas.set(0, deck_y + 2, 20, p.sea_lantern);
    canvas.set(0, deck_y + 3, 20, p.glass_lb);
    // Welcome sign at rear-left arrival plinth (outside northern sightlines!)
    canvas.place_standing_sign(
        BlockPos::new(-3, deck_y + 1, 15),
        rot_0_15_for_dir(Direction::North),
        ["== BEDWARS ==", "Sky Citadel", "Choose Mode", "Ahead!"],
    );

    // --- 2C. Six Elevated Northern Arc NPC Pedestals (y = 65, NPC stands at y = 66.0) ---
    for &(nx, nz, top_id, top_meta, carpet_meta) in &ELEVATED_ARC_THEMES {
        // 3×3 luminous collar embedded flush at y = 64 under & around each pedestal
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                let is_center = dx == 0 && dz == 0;
                let is_corner = dx.abs() == 1 && dz.abs() == 1;
                let base_mat = if is_center || is_corner {
                    p.sea_lantern
                } else {
                    p.gold
                };
                canvas.set(nx + dx, deck_y, nz + dz, base_mat);
                if !block::is_solid(canvas.get(nx + dx, deck_y - 1, nz + dz).block_id()) {
                    canvas.set(nx + dx, deck_y - 1, nz + dz, p.prism_dark);
                }
                if !is_center {
                    if is_corner {
                        // Glowing hidden sea-lantern beneath team-colored corner carpet!
                        canvas.set(
                            nx + dx,
                            deck_y + 1,
                            nz + dz,
                            BlockState::new(block::CARPET, carpet_meta),
                        );
                    } else {
                        // Sculpted inward-facing quartz stair dais skirt around each jewel podium
                        let dir = match (dx, dz) {
                            (1, 0) => Direction::West,
                            (-1, 0) => Direction::East,
                            (0, 1) => Direction::North,
                            _ => Direction::South,
                        };
                        canvas.set(
                            nx + dx,
                            deck_y + 1,
                            nz + dz,
                            stair(block::QUARTZ_STAIRS, dir, false),
                        );
                    }
                }
            }
        }
        // Proud solid full-cube NPC pedestal top at y = 65!
        canvas.set(nx, deck_y + 1, nz, BlockState::new(top_id, top_meta));
        // Strictly >= 6 blocks open air directly above pedestal
        for y in (deck_y + 2)..=(deck_y + 8) {
            canvas.set(nx, y, nz, BlockState::AIR);
        }
    }

    // --- 2D. Center Spotlight Pedestal (`bw_rush` at (0.5, 65.0, -3.5) -> block (0, 64, -4)) ---
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            let manhattan = dx.abs() + dz.abs();
            if manhattan > 3 {
                continue;
            }
            let mat = if dx == 0 && dz == 0 {
                p.wool_red
            } else if manhattan == 1 {
                p.sea_lantern
            } else if dx.abs() == 1 && dz.abs() == 1 {
                p.gold
            } else if manhattan == 2 {
                p.quartz_chiseled
            } else {
                p.prism_dark
            };
            canvas.set(dx, deck_y, -4 + dz, mat);
            for y in (deck_y + 1)..=(deck_y + 8) {
                canvas.set(dx, y, -4 + dz, BlockState::AIR);
            }
        }
    }
    // Hidden sea-lantern underneath bw_rush medallion + crisp white carpet glow ring
    canvas.set(0, deck_y - 1, -4, p.sea_lantern);

    // --- 2E. Eastern Return NPC (`goto_main` at (8.5, 65.0, 7.5) -> block (8, 64, 7)) ---
    // Flush luminous Emerald & Gold Hub Return Medallion
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            let mat = if dx == 0 && dz == 0 {
                p.emerald
            } else if dx.abs() == 1 && dz.abs() == 1 {
                p.gold
            } else {
                p.sea_lantern
            };
            canvas.set(8 + dx, deck_y, 7 + dz, mat);
            for y in (deck_y + 1)..=(deck_y + 8) {
                canvas.set(8 + dx, y, 7 + dz, BlockState::AIR);
            }
        }
    }

    // Sculpted Eastern Sky-Portal Return Archway right behind `goto_main` at x = 11..=13, z = 4..=10!
    // Strictly East of x = 10 so sightline from spawn (0.5, 12.5) to (8.5, 7.5) is 100% open!
    for x in 11i32..=13 {
        for z in 4i32..=10 {
            if !is_full_standable_solid(canvas.get(x, deck_y, z).block_id()) {
                canvas.set(x, deck_y, z, p.quartz);
            }
            if !block::is_solid(canvas.get(x, deck_y - 1, z).block_id()) {
                canvas.set(x, deck_y - 1, z, p.stone_brick);
            }
        }
    }
    for &pz in &[4i32, 10] {
        for y in (deck_y + 1)..=(deck_y + 6) {
            let mat = if y == deck_y + 1 || y == deck_y + 6 {
                p.prism_dark
            } else if y == deck_y + 4 {
                p.sea_lantern
            } else {
                p.quartz_pillar_y
            };
            canvas.set(12, y, pz, mat);
        }
        // Buttress plinths & finials
        canvas.set(11, deck_y + 1, pz, p.quartz_chiseled);
        canvas.set(13, deck_y + 1, pz, p.prism_dark);
        canvas.set(12, deck_y + 7, pz, p.gold);
        // Standing cyan/gold return banners cleanly seated on solid outer plinths at (11, 64, 3/11)
        let banner_z = if pz == 4 { 3 } else { 11 };
        canvas.set(11, deck_y, banner_z, p.quartz_chiseled);
        canvas.set(11, deck_y - 1, banner_z, p.stone_brick);
        canvas.set(11, deck_y + 2, banner_z, BlockState::AIR);
        canvas.place_standing_banner(
            BlockPos::new(11, deck_y + 1, banner_z),
            rot_0_15_for_dir(Direction::West),
            9,
            &[("bo", 4), ("mr", 5)],
        );
    }
    // Arch crown spanning z = 5..=9 at x = 12 (y = 70..73) with shimmering cyan glass portal inlay
    for z in 5i32..=9 {
        let dz = (z - 7).abs();
        let arch_y = deck_y + 7 + (2 - dz).max(0);
        canvas.set(
            12,
            arch_y,
            z,
            if z == 7 {
                p.sea_lantern
            } else if dz == 1 {
                p.quartz_chiseled
            } else {
                p.prism_brick
            },
        );
        canvas.set(12, arch_y + 1, z, if z == 7 { p.gold } else { p.quartz_slab });
        // Translucent glowing portal glass pane screen inside the arch (strictly at x = 12, behind NPC!)
        for py in (deck_y + 1)..arch_y {
            let is_top_corbel = py == arch_y - 1 && dz == 2;
            if is_top_corbel {
                canvas.set(
                    12,
                    py,
                    z,
                    stair(
                        block::QUARTZ_STAIRS,
                        if z < 7 {
                            Direction::North
                        } else {
                            Direction::South
                        },
                        true,
                    ),
                );
            } else {
                canvas.set(
                    12,
                    py,
                    z,
                    if (py + z).rem_euclid(2) == 0 {
                        p.pane_cyan
                    } else {
                        p.pane_lb
                    },
                );
            }
        }
    }
    canvas.place_wall_sign(
        BlockPos::new(11, deck_y + 3, 4),
        Direction::West,
        ["<-- RETURN", "Main Hub", "Portal", "Click NPC"],
    );
}

// ============================================================================
// PASS 3: MONUMENTAL TWIN FLOATING BED SHRINE (NORTH BACKDROP, z = -22..-41)
// ============================================================================

fn build_north_twin_bed_shrine(canvas: &mut MapCanvas, p: &Palette) {
    let deck_y = BEDWARS_LOBBY_DECK_Y;
    let terrace_y = deck_y + 3; // y = 67 elevated sanctuary terrace!

    // --- 3A. Elevated Shrine Floating Island & Tapered Crag Underside (z = -22..=-41, x = -18..=18) ---
    for x in -18i32..=18 {
        for z in -41i32..=-22 {
            let nx = f64::from(x) / 18.2;
            let nz = f64::from(z + 31) / 9.8;
            let norm_r = (nx * nx + nz * nz).sqrt();
            if norm_r > 1.03 {
                continue;
            }

            let floor_mat = if norm_r > 0.90 {
                if (x + z).rem_euclid(3) == 0 {
                    p.prism_dark
                } else {
                    p.quartz_chiseled
                }
            } else if x.abs() <= 2 {
                if z.rem_euclid(3) == 0 {
                    p.sea_lantern
                } else {
                    p.quartz
                }
            } else if x < -3 && norm_r < 0.85 {
                // Warm crimson marble carpet aura on West (Red Bed side)
                if (x + z).rem_euclid(4) == 0 {
                    p.clay_red
                } else {
                    p.quartz
                }
            } else if x > 3 && norm_r < 0.85 {
                // Cool royal-blue marble aura on East (Blue Bed side)
                if (x + z).rem_euclid(4) == 0 {
                    p.clay_blue
                } else {
                    p.quartz
                }
            } else {
                p.pol_diorite
            };
            canvas.set(x, terrace_y, z, floor_mat);
            for y in (terrace_y + 1)..=(terrace_y + 28) {
                canvas.set(x, y, z, BlockState::AIR);
            }

            // Twin-spired craggy rock underside plunging to y = 46 (safely above void_y = 40!)
            let radial = (1.0 - norm_r.min(1.0)).powf(0.68);
            let twin_keel = crag_cone(x, z, -9.0, -31.0, 12.0, 19.0)
                .max(crag_cone(x, z, 9.0, -31.0, 12.0, 19.0))
                .max(crag_cone(x, z, 0.0, -31.0, 10.0, 20.0));
            let wave = organic_noise(x, z, 419) * 2.0;
            let depth = ((twin_keel * 0.72) + radial * 7.0 + wave)
                .round()
                .clamp(2.0, 21.0) as i32;

            for dy in 1..=depth {
                let y = terrace_y - dy;
                if y < 45 {
                    break;
                }
                let vh = coord_hash(x, y, z, 829);
                let mat = if dy == 1 {
                    p.stone_brick
                } else if dy == depth {
                    if vh.is_multiple_of(2) {
                        p.cobble
                    } else {
                        p.andesite
                    }
                } else if dy >= 6 && vh.is_multiple_of(43) {
                    if x < 0 {
                        p.glass_red
                    } else {
                        p.glass_blue
                    }
                } else if dy >= 7 && vh.is_multiple_of(79) {
                    p.sea_lantern
                } else if vh.is_multiple_of(4) {
                    p.andesite
                } else if vh.is_multiple_of(3) {
                    p.cobble
                } else {
                    p.stone
                };
                canvas.set(x, y, z, mat);
            }
        }
    }

    // --- 3B. Grand Ceremonial North Staircase Causeway (x = -5..=5, z = -15..=-22) ---
    // Rising smoothly from Central Plaza (y = 64) up to Shrine Terrace (y = 67)!
    for z in -22i32..=-15 {
        let step_y = match z {
            -15 | -16 => deck_y,
            -17 | -18 => deck_y + 1,
            -19 | -20 => deck_y + 2,
            _ => terrace_y,
        };
        let is_riser = z == -17 || z == -19 || z == -21;
        for x in -5i32..=5 {
            let ax = x.abs();
            // Solid supporting stone/quartz bridge deck underneath
            for dy in 0i32..=3 {
                let by = step_y - dy;
                let mat = if dy == 0 {
                    if ax == 5 {
                        p.prism_dark
                    } else if ax == 0 {
                        if z % 2 == 0 {
                            p.sea_lantern
                        } else {
                            p.gold
                        }
                    } else if is_riser {
                        stair(block::QUARTZ_STAIRS, Direction::North, false)
                    } else if ax == 4 {
                        p.prism_brick
                    } else {
                        p.quartz
                    }
                } else if dy == 1 {
                    p.stone_brick
                } else {
                    p.stone
                };
                canvas.set(x, by, z, mat);
            }
            // Clear walking air above steps
            for y in (step_y + 1)..=(step_y + 8) {
                canvas.set(x, y, z, BlockState::AIR);
            }
            // Elegant glowing stair balustrades at x = ±5
            if ax == 5 {
                let post_mat = if z == -16 || z == -20 {
                    p.sea_lantern
                } else {
                    p.quartz_slab
                };
                canvas.set(x, step_y + 1, z, post_mat);
                if z == -16 || z == -20 {
                    canvas.set(x, step_y + 2, z, p.quartz_slab);
                }
            }
        }
    }

    // --- 3C. Oversized Sculptural RED BED (West: x = -12..=-5) & BLUE BED (East: x = 5..=12) ---
    build_giant_bed_monument(canvas, p, -12, -5, -35, -26, terrace_y + 1, true);
    build_giant_bed_monument(canvas, p, 5, 12, -35, -26, terrace_y + 1, false);

    // Real MC 1.8.9 ceremonial relic Beds resting on front quartz pedestals in front of each giant bed!
    for &(bx, is_red) in &[(-9, true), (8, false)] {
        for dx in -1i32..=2 {
            canvas.set(
                bx + dx,
                terrace_y,
                -24,
                if is_red { p.clay_red } else { p.clay_blue },
            );
        }
        canvas.set(bx, terrace_y + 1, -24, p.quartz_chiseled);
        canvas.set(bx + 1, terrace_y + 1, -24, p.quartz_chiseled);
        canvas.place_bed(BlockPos::new(bx, terrace_y + 2, -24), Direction::East);
    }

    // --- 3D. Triple Active Sky Beacons (Center Victory + Red Wing + Blue Wing) ---
    // Center Victory Beacon at (0, 70, -31) on 2-tier Gold/Diamond pedestal!
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            canvas.set(
                dx,
                terrace_y + 1,
                -31 + dz,
                if dx.abs() == 2 || dz.abs() == 2 {
                    p.quartz_chiseled
                } else {
                    p.gold
                },
            );
        }
    }
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            canvas.set(
                dx,
                terrace_y + 2,
                -31 + dz,
                if dx == 0 && dz == 0 {
                    p.diamond
                } else {
                    p.gold
                },
            );
        }
    }
    canvas.set(0, terrace_y + 3, -31, p.beacon);
    canvas.set(0, terrace_y + 4, -31, p.glass_lb);

    // Wing Beacons behind Red Bed (-9, 69, -37) and Blue Bed (9, 69, -37)
    for &(bx, tint) in &[(-9, p.glass_red), (9, p.glass_blue)] {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                canvas.set(bx + dx, terrace_y + 1, -37 + dz, p.iron);
                if !block::is_solid(canvas.get(bx + dx, terrace_y, -37 + dz).block_id()) {
                    canvas.set(bx + dx, terrace_y, -37 + dz, p.quartz);
                }
            }
        }
        canvas.set(bx, terrace_y + 2, -37, p.beacon);
        canvas.set(bx, terrace_y + 3, -37, tint);
    }

    // --- 3E. Soaring Double-Ribbed Prismarine & Quartz Sky-Arch (y = 68..=95) ---
    // Main monumental arch rib along z = -33..-35 (directly behind center beacon at z = -31!)
    // so all 3 beacon sky beams rise 100% unimpeded to the heavens!
    for &sx in &[-1i32, 1] {
        // Massive buttressed springer piers at x = ±15..±16, z = -32..=-35, y = 68..=80 (flush with arch!)
        for px in 15i32..=16 {
            for pz in -35i32..=-32 {
                for y in (terrace_y + 1)..=(terrace_y + 13) {
                    let mat = if y == terrace_y + 1 || y == terrace_y + 13 {
                        p.prism_dark
                    } else if px == 15 && (pz == -32 || pz == -35) {
                        p.quartz_pillar_y
                    } else if y == terrace_y + 6 && (pz == -33 || pz == -34) {
                        p.sea_lantern
                    } else {
                        p.quartz
                    };
                    canvas.set(sx * px, y, pz, mat);
                }
            }
        }
        // Ornamental pinnacle spire capping each springer pier
        canvas.set(sx * 16, terrace_y + 14, -33, p.prism_brick);
        canvas.set(sx * 16, terrace_y + 15, -33, p.sea_lantern);
        canvas.set(sx * 16, terrace_y + 16, -33, p.gold);
    }

    // Sweeping parabolic sky-arch spanning x = -15..=15 at z = -33..=-35, rising continuously to y = 94!
    let arch_base_y = |x: i32| -> i32 {
        let t = f64::from(x) / 15.0;
        let arch_h = (1.0 - t * t).powf(0.75) * 16.0;
        terrace_y + 10 + arch_h.round() as i32
    };
    for x in -15i32..=15 {
        let base_y = arch_base_y(x);
        // Extend lower intrados seamlessly down to adjacent outer column's base_y so ZERO diagonal gaps exist!
        let outer_x = if x < 0 {
            (x - 1).max(-15)
        } else if x > 0 {
            (x + 1).min(15)
        } else {
            0
        };
        let low_y = base_y.min(arch_base_y(outer_x) + 1);

        for z in -35i32..=-33 {
            let is_mid = z == -34;
            for wy in low_y..=(base_y + 2) {
                let dy = wy - base_y;
                let mat = if dy == 2 {
                    if is_mid {
                        if x.rem_euclid(3) == 0 {
                            p.gold
                        } else {
                            p.prism_dark
                        }
                    } else {
                        p.quartz_slab
                    }
                } else if dy == 1 {
                    if is_mid && x.rem_euclid(4) == 0 {
                        p.sea_lantern
                    } else if x < -1 {
                        if is_mid { p.clay_red } else { p.quartz }
                    } else if x > 1 {
                        if is_mid { p.clay_blue } else { p.quartz }
                    } else {
                        p.gold
                    }
                } else if is_mid {
                    p.prism_brick
                } else {
                    p.quartz
                };
                canvas.set(x, wy, z, mat);
            }
        }
    }
    // Luminous soaring crystal crown crest atop arch keystone (x = -2..=2, z = -34, y = 95..=97)
    canvas.set(0, terrace_y + 29, -34, p.sea_lantern);
    canvas.set(0, terrace_y + 30, -34, p.gold);
    canvas.set(-1, terrace_y + 28, -34, p.glass_red);
    canvas.set(1, terrace_y + 28, -34, p.glass_blue);
    canvas.set(-2, terrace_y + 27, -34, p.sea_lantern);
    canvas.set(2, terrace_y + 27, -34, p.sea_lantern);

    // --- 3F. Hanging Team-Colored Wall Banners (100% attached to solid arch at z = -33!) ---
    for &bx in &[-12i32, -8, -4, 4, 8, 12] {
        let t = f64::from(bx) / 15.0;
        let arch_h = (1.0 - t * t).powf(0.75) * 16.0;
        let banner_y = terrace_y + 10 + arch_h.round() as i32;
        // Solid anchor block directly behind at (bx, banner_y, -33) is already placed by the arch above!
        // Guarantee open air directly beneath banner at (bx, banner_y - 1, -32) so it hangs cleanly!
        canvas.set(bx, banner_y - 1, -32, BlockState::AIR);
        if bx < 0 {
            place_wall_banner(
                canvas,
                BlockPos::new(bx, banner_y, -32),
                Direction::South,
                14, // Red team banner with gold border & white diamond emblem
                &[("bo", 4), ("mr", 0), ("cbo", 14)],
            );
        } else {
            place_wall_banner(
                canvas,
                BlockPos::new(bx, banner_y, -32),
                Direction::South,
                11, // Blue team banner with aqua border & white diamond emblem
                &[("bo", 3), ("mr", 0), ("cbo", 11)],
            );
        }
    }

    // Four stately Standing Team Banners on solid front quartz plinths along Shrine terrace!
    for &(bx, bz, wool, pat_a, pat_b) in &[
        (-13, -25, 14u8, 4u8, 0u8),
        (-5, -23, 4, 0, 14),
        (5, -23, 5, 0, 11),
        (13, -25, 11, 3, 0),
    ] {
        canvas.set(bx, terrace_y, bz, p.quartz_chiseled);
        canvas.set(bx, terrace_y + 1, bz, p.quartz_pillar_y);
        canvas.set(bx, terrace_y + 3, bz, BlockState::AIR);
        canvas.place_standing_banner(
            BlockPos::new(bx, terrace_y + 2, bz),
            rot_0_15_for_dir(Direction::South),
            wool,
            &[("bo", pat_a), ("mr", pat_b)],
        );
    }

    // --- 3G. Twin Foaming Cliff Waterfalls flanking the Shrine Terrace (x = ±18, z = -28) ---
    build_shrine_waterfall(canvas, p, -18, terrace_y, -28, 48, -1);
    build_shrine_waterfall(canvas, p, 18, terrace_y, -28, 48, 1);
}

/// Builds a 4×-scale sculptural floating Minecraft Bed (`x0..=x1`, `z0..=z1`, base at `base_y`).
#[allow(clippy::too_many_arguments)]
fn build_giant_bed_monument(
    canvas: &mut MapCanvas,
    p: &Palette,
    x0: i32,
    x1: i32,
    z0: i32,
    z1: i32,
    base_y: i32,
    is_red: bool,
) {
    let blanket_wool = if is_red { p.wool_red } else { p.wool_blue };
    let blanket_clay = if is_red { p.clay_red } else { p.clay_blue };
    let trim_glass = if is_red { p.glass_red } else { p.glass_lb };

    // 1. Glowing under-bed levitation altar plinth at base_y - 1 (flush with terrace)
    for x in x0..=x1 {
        for z in z0..=z1 {
            let on_rim = x == x0 || x == x1 || z == z0 || z == z1;
            canvas.set(
                x,
                base_y - 1,
                z,
                if on_rim && (x + z).rem_euclid(2) == 0 {
                    p.sea_lantern
                } else {
                    p.prism_dark
                },
            );
        }
    }

    // 2. Four carved Dark Oak corner bedpost legs (y = base_y)
    for &lx in &[x0, x1] {
        for &lz in &[z0, z1] {
            canvas.set(lx, base_y, lz, p.dark_oak_log);
            canvas.set(lx, base_y + 1, lz, p.dark_oak_planks);
        }
    }

    // 3. Solid Oak slatted wooden bed frame (y = base_y + 1) with beveled oak stair underside trim
    for x in x0..=x1 {
        for z in z0..=z1 {
            let on_edge = x == x0 || x == x1 || z == z0 || z == z1;
            let mat = if on_edge {
                p.oak_planks
            } else if (x + z).rem_euclid(3) == 0 {
                p.glowstone
            } else {
                p.birch_planks
            };
            canvas.set(x, base_y + 1, z, mat);
        }
    }

    // 4. Sculpted Plush White Pillow (head at North z0..=z0+2) & Folded Hem + Iconic Blanket (z0+3..=z1)
    let pillow_end = z0 + 2;
    let hem_z = z0 + 3;
    for x in x0..=x1 {
        for z in z0..=z1 {
            let on_side = x == x0 || x == x1;
            // Mattress lower layer (y = base_y + 2)
            let mat_low = if z <= hem_z {
                p.wool_white
            } else if on_side && z % 2 == 0 {
                blanket_clay
            } else {
                blanket_wool
            };
            canvas.set(x, base_y + 2, z, mat_low);

            // Plush sculpted upper contour (y = base_y + 3)
            if z <= pillow_end {
                // Soft puffed pillow with stepped quartz-stair beveled edges
                let mat_hi = if z == z0 && !on_side {
                    stair(block::QUARTZ_STAIRS, Direction::South, false)
                } else if z == pillow_end && !on_side {
                    stair(block::QUARTZ_STAIRS, Direction::North, false)
                } else if on_side {
                    p.quartz_slab
                } else {
                    p.wool_white
                };
                canvas.set(x, base_y + 3, z, mat_hi);
            } else if z == hem_z {
                // Crisp folded white sheet lip separating pillow & team blanket
                canvas.set(x, base_y + 3, z, if on_side { p.quartz_slab } else { p.wool_white });
            } else if !on_side && z < z1 {
                // Rich layered blanket top with subtle fold relief
                let mat_hi = if (x + z).rem_euclid(5) == 0 {
                    blanket_clay
                } else {
                    blanket_wool
                };
                canvas.set(x, base_y + 3, z, mat_hi);
            } else {
                // Draped outer blanket trim
                canvas.set(
                    x,
                    base_y + 3,
                    z,
                    BlockState::new(block::CARPET, if is_red { 14 } else { 11 }),
                );
            }
        }
    }

    // 5. Ornate carved wooden headboard at z = z0 (y = base_y + 4..=base_y + 5) with glowing crystal inlay
    for x in x0..=x1 {
        let is_post = x == x0 || x == x1;
        let is_center = x == (x0 + x1) / 2 || x == (x0 + x1 + 1) / 2;
        canvas.set(
            x,
            base_y + 4,
            z0,
            if is_post {
                p.dark_oak_log
            } else if is_center {
                p.sea_lantern
            } else {
                p.dark_oak_planks
            },
        );
        if is_post {
            canvas.set(x, base_y + 5, z0, p.gold);
        } else if is_center {
            canvas.set(x, base_y + 5, z0, trim_glass);
        } else {
            canvas.set(x, base_y + 5, z0, p.dark_oak_slab);
        }
    }
}

/// Builds a gleaming cliffside sky-waterfall with mossy rock splash ledge & glass mist tail.
fn build_shrine_waterfall(
    canvas: &mut MapCanvas,
    p: &Palette,
    x: i32,
    top_y: i32,
    z: i32,
    bot_y: i32,
    out_x: i32,
) {
    let mid_y = (top_y + bot_y) / 2 + 2;

    // 1. Shallow glowing source spring basin inset at top_y
    for dz in -1i32..=1 {
        canvas.set(x - out_x, top_y - 1, z + dz, p.sea_lantern);
        canvas.set(x - out_x, top_y, z + dz, p.water);
        canvas.set(x - out_x * 2, top_y, z + dz, p.prism_brick);
    }
    canvas.set(x - out_x, top_y, z - 2, p.prism_dark);
    canvas.set(x - out_x, top_y, z + 2, p.prism_dark);

    // 2. Mossy rock splash outcrop halfway down the cliff
    for dz in -1i32..=1 {
        canvas.set(x, mid_y, z + dz, if dz == 0 { p.sea_lantern } else { p.mossy_cobble });
        canvas.set(x, mid_y - 1, z + dz, p.cobble);
        canvas.set(x - out_x, mid_y, z + dz, p.stone);
        canvas.set(x + out_x, mid_y + 1, z + dz, if dz == 0 { p.glass_white } else { p.glass_lb });
    }

    // 3. Cohesive falling water & foaming glass-mist tail (stopping safely above void_y = 40!)
    for y in bot_y..=top_y {
        let from_bot = y - bot_y;
        let wx = if y <= mid_y { x + out_x } else { x };
        let half_w = if from_bot <= 2 { 0 } else { 1 };
        for dz in -half_w..=half_w {
            let mat = if from_bot <= 3 {
                if from_bot == 0 || dz != 0 {
                    p.glass_white
                } else {
                    p.glass_lb
                }
            } else if y == mid_y && dz == 0 {
                p.glass_white
            } else {
                p.water
            };
            canvas.set(wx, y, z + dz, mat);
        }
    }
}

// ============================================================================
// PASS 4: FOUR SATELLITE FLOATING GENERATOR ISLANDS & ARCHED SKY-BRIDGES
// ============================================================================

#[derive(Copy, Clone)]
enum GenIslandKind {
    Diamond,
    Emerald,
    Iron,
    Gold,
}

fn build_satellite_generator_archipelago(canvas: &mut MapCanvas, p: &Palette) {
    let islands = [
        (-34, 66, -34, GenIslandKind::Diamond, 1101u32),
        (34, 66, -34, GenIslandKind::Emerald, 2203u32),
        (-34, 66, 34, GenIslandKind::Iron, 3307u32),
        (34, 66, 34, GenIslandKind::Gold, 4409u32),
    ];

    for &(cx, deck_y, cz, kind, seed) in &islands {
        let (accent_ore, plaza_trim, light_glass) = match kind {
            GenIslandKind::Diamond => (p.diamond_ore, p.prism_brick, p.glass_lb),
            GenIslandKind::Emerald => (p.emerald_ore, p.mossy_sb, p.glass_lime),
            GenIslandKind::Iron => (p.iron_ore, p.pol_andesite, p.glass_white),
            GenIslandKind::Gold => (p.gold_ore, p.sandstone_chiseled, p.glass_yellow),
        };

        // 1. Sculpt organic floating satellite island with deep tapered rock underside (y = 49..=66)
        sculpt_round_island(
            canvas,
            cx,
            deck_y,
            cz,
            9.4,
            9.4,
            15,
            seed,
            p.island_strata(accent_ore),
            |dx, dz, norm_r| {
                let d = f64::from(dx * dx + dz * dz).sqrt();
                if d <= 2.4 {
                    if dx == 0 && dz == 0 {
                        p.sea_lantern
                    } else {
                        plaza_trim
                    }
                } else if (4.4..=5.4).contains(&d) {
                    if (dx + dz).rem_euclid(3) == 0 {
                        p.sea_lantern
                    } else {
                        p.quartz_chiseled
                    }
                } else if d < 5.4 {
                    if (dx + dz).rem_euclid(2) == 0 {
                        p.quartz
                    } else {
                        p.pol_diorite
                    }
                } else if norm_r > 0.90 {
                    p.stone_brick
                } else {
                    p.grass
                }
            },
        );
        // Clear clean vertical headroom above island deck before stamping monuments/trees
        canvas.clear_box(cx - 10, deck_y + 1, cz - 10, cx + 10, deck_y + 18, cz + 10);

        // Glowing underside crystal spike rooted cleanly into the lowest solid rock beneath each generator island
        let mut spike_root = deck_y - 4;
        for y in (44..=deck_y).rev() {
            if block::is_solid(canvas.get(cx, y, cz).block_id()) {
                spike_root = y;
            }
        }
        build_connected_crystal_spire(
            canvas,
            cx,
            spike_root + 1,
            cz,
            0.0,
            -1.0,
            0.0,
            4,
            light_glass,
            p.glass_white,
            p.sea_lantern,
        );

        // 2. Build signature sculptural Generator Monument at the center of each island!
        match kind {
            GenIslandKind::Diamond => build_diamond_crystal_monument(canvas, p, cx, deck_y, cz),
            GenIslandKind::Emerald => build_emerald_spire_monument(canvas, p, cx, deck_y, cz),
            GenIslandKind::Iron => build_iron_foundry_monument(canvas, p, cx, deck_y, cz),
            GenIslandKind::Gold => build_gold_vault_monument(canvas, p, cx, deck_y, cz),
        }

        // 3. Plant 2 lush custom Birch/Oak trees on the outer sky-facing corners of each island!
        //    (Strictly positioned away from the inward bridge entry!)
        let sx = cx.signum();
        let sz = cz.signum();
        let tree_a = (cx + sx * 6, deck_y + 1, cz + sz * 3);
        let tree_b = (cx + sx * 3, deck_y + 1, cz + sz * 6);
        build_custom_tree(canvas, p, tree_a.0, tree_a.1, tree_a.2, 6, matches!(kind, GenIslandKind::Diamond | GenIslandKind::Gold), seed ^ 0x111);
        build_custom_tree(canvas, p, tree_b.0, tree_b.1, tree_b.2, 5, !matches!(kind, GenIslandKind::Diamond | GenIslandKind::Gold), seed ^ 0x222);

        // 4. Warm island lantern posts framing the monument courtyard
        for &(ox, oz) in &[(-5, 0), (5, 0), (0, -5), (0, 5)] {
            // Skip the bridge entry side slightly if needed, otherwise place crisp lantern posts
            let px = cx + ox;
            let pz = cz + oz;
            if is_full_standable_solid(canvas.get(px, deck_y, pz).block_id()) {
                build_sky_lantern_post(canvas, p, px, deck_y + 1, pz);
            }
        }
    }

    // 5. Connect all 4 Satellite Generator Islands to Central Citadel via graceful arched Sky-Bridges!
    build_arched_diagonal_bridge(canvas, p, -1, -1); // NW Diamond Bridge
    build_arched_diagonal_bridge(canvas, p, 1, -1); // NE Emerald Bridge
    build_arched_diagonal_bridge(canvas, p, -1, 1); // SW Iron Bridge
    build_arched_diagonal_bridge(canvas, p, 1, 1); // SE Gold Bridge
}

fn build_diamond_crystal_monument(canvas: &mut MapCanvas, p: &Palette, cx: i32, deck_y: i32, cz: i32) {
    // Stepped quartz & prismarine altar base (y = 67)
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            if dx.abs() == 2 && dz.abs() == 2 {
                continue;
            }
            let mat = if dx == 0 && dz == 0 {
                p.diamond
            } else if dx.abs() <= 1 && dz.abs() <= 1 {
                p.sea_lantern
            } else {
                p.quartz_slab
            };
            canvas.set(cx + dx, deck_y + 1, cz + dz, mat);
        }
    }
    canvas.set(cx, deck_y + 2, cz, p.glass_lb);

    // Levitating faceted Diamond Crystal floating proudly above the altar (y = 69..=78)
    for dy in 0i32..=8 {
        let r: i32 = match dy {
            0 | 8 => 0,
            1 | 7 => 1,
            2..=6 => 2,
            _ => 1,
        };
        for dx in -r..=r {
            for dz in -r..=r {
                let manhattan = dx.abs() + dz.abs();
                if manhattan > r {
                    continue;
                }
                let mat = if dx == 0 && dz == 0 && (3..=5).contains(&dy) {
                    p.sea_lantern
                } else if manhattan == 0 || (dy == 4 && manhattan == 1) {
                    p.diamond
                } else if (dx + dz + dy).rem_euclid(2) == 0 {
                    p.glass_lb
                } else {
                    p.glass_cyan
                };
                canvas.set(cx + dx, deck_y + 3 + dy, cz + dz, mat);
            }
        }
    }
    // Four diagonal glowing crystal shards rooted cleanly on the island deck orbiting the altar
    for &(vx, vz) in &[(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
        let sx = cx + (vx * 3.0) as i32;
        let sz = cz + (vz * 3.0) as i32;
        canvas.set(sx, deck_y + 1, sz, p.prism_brick);
        build_connected_crystal_spire(
            canvas,
            sx,
            deck_y + 1,
            sz,
            vx * 0.25,
            0.95,
            vz * 0.25,
            4,
            p.glass_lb,
            p.glass_cyan,
            p.sea_lantern,
        );
    }
    canvas.place_standing_sign(
        BlockPos::new(cx + 4, deck_y + 1, cz + 1),
        rot_0_15_for_dir(Direction::East),
        ["DIAMOND ISLE", "Team Upgrades", "Tier III", "Sky Forge"],
    );
}

fn build_emerald_spire_monument(canvas: &mut MapCanvas, p: &Palette, cx: i32, deck_y: i32, cz: i32) {
    // Tiered emerald & quartz pedestal
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            if dx.abs() == 2 && dz.abs() == 2 {
                continue;
            }
            let mat = if dx == 0 && dz == 0 {
                p.emerald
            } else if dx.abs() <= 1 && dz.abs() <= 1 {
                p.prism_brick
            } else {
                p.quartz_slab
            };
            canvas.set(cx + dx, deck_y + 1, cz + dz, mat);
        }
    }
    // Four sweeping 6-connected quartz/prismarine arch-petals curving inward around the levitating Emerald Gem!
    for &(dx, dz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
        for &(r, step) in &[
            (3, 1),
            (3, 2),
            (3, 3),
            (3, 4),
            (2, 4),
            (2, 5),
            (2, 6),
            (1, 6),
            (1, 7),
        ] {
            let mat = if step == 1 || step == 7 {
                p.prism_dark
            } else if step == 4 && r == 3 {
                p.sea_lantern
            } else {
                p.quartz
            };
            canvas.set(cx + dx * r, deck_y + step, cz + dz * r, mat);
        }
    }
    // Floating Glowing Emerald Core (y = 70..=77)
    for dy in 0i32..=6 {
        let r: i32 = if dy == 0 || dy == 6 { 0 } else { 1 };
        for dx in -r..=r {
            for dz in -r..=r {
                if dx.abs() + dz.abs() > r {
                    continue;
                }
                let mat = if dx == 0 && dz == 0 && (dy == 2 || dy == 4) {
                    p.sea_lantern
                } else if dx == 0 && dz == 0 {
                    p.emerald
                } else if dy % 2 == 0 {
                    p.glass_lime
                } else {
                    p.glass_green
                };
                canvas.set(cx + dx, deck_y + 4 + dy, cz + dz, mat);
            }
        }
    }
    canvas.set(cx, deck_y + 11, cz, p.emerald);
    canvas.set(cx, deck_y + 12, cz, p.sea_lantern);
    canvas.place_standing_sign(
        BlockPos::new(cx - 4, deck_y + 1, cz + 1),
        rot_0_15_for_dir(Direction::West),
        ["EMERALD ISLE", "Mid Treasury", "Sky Spire", "Sanctuary"],
    );
}

fn build_iron_foundry_monument(canvas: &mut MapCanvas, p: &Palette, cx: i32, deck_y: i32, cz: i32) {
    // 1. Stone-brick Forge Crucible Basin with 100% SEALED decorative lava under orange stained glass!
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            let on_edge = dx.abs() == 2 || dz.abs() == 2;
            if on_edge {
                canvas.set(cx + dx, deck_y + 1, cz + dz, p.stone_brick);
            } else {
                canvas.place_sealed_lava(cx + dx, deck_y, cz + dz, 1, p.stone_brick);
            }
        }
    }
    // Forge Anvil & Crafting station + flanking Lit Furnaces facing OUTWARD cleanly toward players!
    canvas.set(cx + 3, deck_y + 1, cz, p.anvil);
    canvas.set(cx - 3, deck_y + 1, cz, p.crafting_table);
    canvas.set(cx, deck_y + 1, cz + 3, BlockState::new(block::LIT_FURNACE, 3)); // Facing South (outward!)
    canvas.set(cx, deck_y + 1, cz - 3, BlockState::new(block::LIT_FURNACE, 2)); // Facing North (outward!)

    // 2. Four Iron-Bar & Stone-Brick Forge Pillars rising to a suspended glowing Iron Block Monument!
    for &(dx, dz) in &[(-2, -2), (2, -2), (-2, 2), (2, 2)] {
        for dy in 1i32..=6 {
            let mat = if dy == 1 || dy == 6 {
                p.chiseled_sb
            } else if dy == 4 {
                p.glowstone
            } else {
                p.stone_brick
            };
            canvas.set(cx + dx, deck_y + dy, cz + dz, mat);
        }
    }
    // Canopy ironwork beams & sculpted Iron Ingot Crown (y = 73..=77)
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            let on_edge = dx.abs() == 2 || dz.abs() == 2;
            if on_edge {
                canvas.set(cx + dx, deck_y + 7, cz + dz, p.stone_brick);
            } else if dx == 0 && dz == 0 {
                canvas.set(cx, deck_y + 7, cz, p.glowstone);
            } else {
                canvas.set(cx + dx, deck_y + 7, cz + dz, p.iron_bars);
            }
        }
    }
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            canvas.set(cx + dx, deck_y + 8, cz + dz, p.iron);
        }
    }
    canvas.set(cx, deck_y + 9, cz, p.sea_lantern);
    canvas.set(cx, deck_y + 10, cz, p.iron);
    canvas.place_standing_sign(
        BlockPos::new(cx + 4, deck_y + 1, cz - 1),
        rot_0_15_for_dir(Direction::East),
        ["IRON FOUNDRY", "Base Forge", "Armor & Wool", "Sky Anvil"],
    );
}

fn build_gold_vault_monument(canvas: &mut MapCanvas, p: &Palette, cx: i32, deck_y: i32, cz: i32) {
    // Stepped golden treasury dais
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            let is_corner = dx.abs() == 2 && dz.abs() == 2;
            let mat = if dx == 0 && dz == 0 {
                p.gold
            } else if is_corner {
                p.quartz_chiseled
            } else if dx.abs() <= 1 && dz.abs() <= 1 {
                p.glowstone
            } else {
                p.sandstone_smooth
            };
            canvas.set(cx + dx, deck_y + 1, cz + dz, mat);
        }
    }
    // Four soaring quartz & gold canopy columns supporting a ribbed golden crown dome!
    for &(dx, dz) in &[(-2, -2), (2, -2), (-2, 2), (2, 2)] {
        for dy in 2i32..=6 {
            canvas.set(
                cx + dx,
                deck_y + dy,
                cz + dz,
                if dy == 6 {
                    p.gold
                } else {
                    p.quartz_pillar_y
                },
            );
        }
    }
    // Golden cornice ring beam linking all 4 canopy columns solidly at y = deck_y + 6
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            if dx.abs() == 2 || dz.abs() == 2 {
                canvas.set(
                    cx + dx,
                    deck_y + 6,
                    cz + dz,
                    if (dx + dz).rem_euclid(2) == 0 {
                        p.gold
                    } else {
                        p.quartz
                    },
                );
            }
        }
    }
    // Floating Golden Chalice Crystal inside the vault (y = 69..=71)
    canvas.set(cx, deck_y + 3, cz, p.gold);
    canvas.set(cx, deck_y + 4, cz, p.glowstone);
    canvas.set(cx, deck_y + 5, cz, p.gold);
    for &(ox, oz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
        canvas.set(cx + ox, deck_y + 4, cz + oz, p.glass_yellow);
    }
    // 6-Connected Ribbed Golden Vault Dome seated directly on the cornice ring (y = 73..=76)
    build_connected_dome(
        canvas,
        cx,
        deck_y + 7,
        cz,
        2.6,
        3,
        p.glass_yellow,
        p.gold,
        p.glowstone,
    );
    canvas.set(cx, deck_y + 11, cz, p.gold);
    canvas.place_standing_sign(
        BlockPos::new(cx - 4, deck_y + 1, cz - 1),
        rot_0_15_for_dir(Direction::West),
        ["GOLD VAULT", "Gaps & TNT", "Royal Mint", "Sky Treasury"],
    );
}

/// Builds a graceful 3.5-block-wide arched quartz & oak diagonal sky-bridge from central pier
/// `(sx * 14, 64, sz * 14)` to satellite pier `(sx * 27, 66, sz * 27)`.
fn build_arched_diagonal_bridge(canvas: &mut MapCanvas, p: &Palette, sx: i32, sz: i32) {
    let deck_y = BEDWARS_LOBBY_DECK_Y;
    let x0 = f64::from(sx * 14);
    let z0 = f64::from(sz * 14);
    let x1 = f64::from(sx * 27);
    let z1 = f64::from(sz * 27);
    let vx = x1 - x0;
    let vz = z1 - z0;
    let len_sq = vx * vx + vz * vz;
    let len = len_sq.sqrt();

    let min_x = (sx * 12).min(sx * 29);
    let max_x = (sx * 12).max(sx * 29);
    let min_z = (sz * 12).min(sz * 29);
    let max_z = (sz * 12).max(sz * 29);

    for x in min_x..=max_x {
        for z in min_z..=max_z {
            let rx = f64::from(x) - x0;
            let rz = f64::from(z) - z0;
            let t = (rx * vx + rz * vz) / len_sq;
            if !(-0.04..=1.04).contains(&t) {
                continue;
            }
            let perp = ((rx * vz - rz * vx) / len).abs();
            if perp > 2.45 {
                continue;
            }

            // Smooth stepped parabolic arch deck rising 64 -> 65 -> 66 -> 67 -> 66!
            let tc = t.clamp(0.0, 1.0);
            let y_deck = if tc < 0.14 {
                deck_y
            } else if tc < 0.30 {
                deck_y + 1
            } else if tc < 0.45 {
                deck_y + 2
            } else if tc < 0.72 {
                deck_y + 3
            } else {
                deck_y + 2
            };

            let is_curb = perp > 1.55;
            if is_curb {
                // Solid quartz curb + arched underside rib + oak-fence / glowing post balustrade!
                canvas.set(x, y_deck, z, p.quartz);
                canvas.set(x, y_deck - 1, z, p.stone_brick);
                let is_lantern_post = ((tc * 10.0).round() as i32) % 3 == 0 && (0.06..=0.94).contains(&tc);
                if is_lantern_post && (x + z).rem_euclid(2) == 0 {
                    canvas.set(x, y_deck + 1, z, p.quartz_pillar_y);
                    canvas.set(x, y_deck + 2, z, p.sea_lantern);
                    canvas.set(x, y_deck + 3, z, p.quartz_slab);
                } else {
                    canvas.set(x, y_deck + 1, z, p.oak_fence);
                    canvas.set(x, y_deck + 2, z, BlockState::AIR);
                    canvas.set(x, y_deck + 3, z, BlockState::AIR);
                }
            } else {
                // Warm inlaid oak & quartz walkable bridge deck with glowing central lantern inlays!
                let is_center = perp < 0.55;
                let deck_mat = if is_center && (x + z).rem_euclid(5) == 0 {
                    p.sea_lantern
                } else if is_center {
                    p.oak_planks
                } else if (x + z).rem_euclid(2) == 0 {
                    p.birch_planks
                } else {
                    p.quartz
                };
                canvas.set(x, y_deck, z, deck_mat);
                // Real 3D structural arch underside beam so bridge has architectural depth
                canvas.set(x, y_deck - 1, z, p.spruce_planks);
                if tc < 0.25 || tc > 0.78 {
                    canvas.set(x, y_deck - 2, z, p.stone_brick);
                }
                // Guaranteed open headroom across the bridge deck
                for cy in (y_deck + 1)..=(y_deck + 5) {
                    canvas.set(x, cy, z, BlockState::AIR);
                }
            }
        }
    }
}

// ============================================================================
// PASS 5: WEST TACTICAL ARMORY / QUICK-BUY PAVILION (x = -29..-16, z = -8..8)
// ============================================================================

fn build_west_tactical_armory(canvas: &mut MapCanvas, p: &Palette) {
    let deck_y = BEDWARS_LOBBY_DECK_Y;

    // 1. Ceremonial West Avenue linking Central Plaza smoothly to the Armory (x = -17..=-13, z = -2..=2)
    for x in -17i32..=-13 {
        for z in -2i32..=2 {
            let mat = if z == 0 && x % 2 == 0 {
                p.sea_lantern
            } else if z.abs() == 2 {
                p.prism_dark
            } else {
                p.quartz
            };
            canvas.set(x, deck_y, z, mat);
            if !block::is_solid(canvas.get(x, deck_y - 1, z).block_id()) {
                canvas.set(x, deck_y - 1, z, p.stone_brick);
            }
            for y in (deck_y + 1)..=(deck_y + 8) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // 2. Pavilion Floor Deck (x = -27..=-18, z = -6..=6, y = 64) with generous glowing light inlays!
    for x in -27i32..=-18 {
        for z in -6i32..=6 {
            let on_border = x == -27 || x == -18 || z == -6 || z == 6;
            let mat = if on_border {
                if (x + z).rem_euclid(3) == 0 {
                    p.sea_lantern
                } else {
                    p.prism_dark
                }
            } else if (x + 22).abs() <= 1 && z.abs() <= 1 {
                // Illuminated central floor medallion
                if x == -22 && z == 0 {
                    p.sea_lantern
                } else {
                    p.quartz_chiseled
                }
            } else if (x + z).rem_euclid(4) == 0 {
                p.pol_diorite
            } else if (x - z).rem_euclid(5) == 0 {
                p.sea_lantern
            } else {
                p.stone_brick
            };
            canvas.set(x, deck_y, z, mat);
            if !block::is_solid(canvas.get(x, deck_y - 1, z).block_id()) {
                canvas.set(x, deck_y - 1, z, p.stone);
            }
            for y in (deck_y + 1)..=(deck_y + 13) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // Hidden floor sea-lanterns under cyan stained-glass skylight floor strips inside Armory
    for &(lx, lz) in &[(-23, -3), (-23, 3), (-20, -3), (-20, 3), (-25, 2)] {
        canvas.set(lx, deck_y - 1, lz, p.sea_lantern);
        canvas.set(lx, deck_y, lz, p.glass_lb);
    }

    // 3. Four Sturdy Open-Air Corner Piers & Vaulted Cardinal Arches (y = 65..=72)
    for &px in &[-27i32, -18] {
        for &pz in &[-6i32, 6] {
            for y in (deck_y + 1)..=(deck_y + 7) {
                let mat = if y == deck_y + 1 || y == deck_y + 7 {
                    p.prism_dark
                } else if y == deck_y + 4 {
                    p.sea_lantern
                } else {
                    p.quartz_pillar_y
                };
                canvas.set(px, y, pz, mat);
            }
            // Corner exterior pinnacle
            canvas.set(px, deck_y + 8, pz, p.gold);
        }
    }
    // Secondary intermediate framing columns flanking the open arches
    for &px in &[-27i32, -18] {
        for &pz in &[-3i32, 3] {
            for y in (deck_y + 1)..=(deck_y + 6) {
                canvas.set(
                    px,
                    y,
                    pz,
                    if y == deck_y + 1 { p.prism_brick } else { p.quartz },
                );
            }
            // Inverted stair arch corbels curving inward into the 5-wide open doorway!
            canvas.set(
                px,
                deck_y + 6,
                pz - pz.signum(),
                stair(
                    block::QUARTZ_STAIRS,
                    if pz < 0 {
                        Direction::North
                    } else {
                        Direction::South
                    },
                    true,
                ),
            );
        }
    }
    for &pz in &[-6i32, 6] {
        for &px in &[-24i32, -21] {
            for y in (deck_y + 1)..=(deck_y + 6) {
                canvas.set(
                    px,
                    y,
                    pz,
                    if y == deck_y + 1 { p.prism_brick } else { p.quartz },
                );
            }
        }
    }

    // Perimeter entablature frieze at y = 71..=72
    for x in -27i32..=-18 {
        for z in -6i32..=6 {
            if x == -27 || x == -18 || z == -6 || z == 6 {
                canvas.set(
                    x,
                    deck_y + 7,
                    z,
                    if (x + z).rem_euclid(4) == 0 {
                        p.sea_lantern
                    } else {
                        p.quartz
                    },
                );
                canvas.set(x, deck_y + 8, z, p.prism_brick);
            }
        }
    }

    // Stepped Vaulted Prismarine & Quartz Roof with Luminous Cyan Skylight Dome (y = 73..=77)
    // Solid backing collars at `y - 1` under every stepped stair tier eliminate diagonal gaps!
    for tier in 0i32..=3 {
        let rx0 = -27 + tier;
        let rx1 = -18 - tier;
        let rz0 = -6 + tier;
        let rz1 = 6 - tier;
        let y = deck_y + 9 + tier;
        for x in rx0..=rx1 {
            for z in rz0..=rz1 {
                let on_rim = x == rx0 || x == rx1 || z == rz0 || z == rz1;
                if !on_rim && tier < 3 {
                    continue;
                }
                if tier > 0 && on_rim {
                    canvas.set(x, y - 1, z, p.quartz);
                }
                let mat = if tier == 3 {
                    if (x + z).rem_euclid(3) == 0 {
                        p.sea_lantern
                    } else {
                        p.glass_lb
                    }
                } else if x == rx0 {
                    stair(block::QUARTZ_STAIRS, Direction::East, false)
                } else if x == rx1 {
                    stair(block::QUARTZ_STAIRS, Direction::West, false)
                } else if z == rz0 {
                    stair(block::QUARTZ_STAIRS, Direction::South, false)
                } else {
                    stair(block::QUARTZ_STAIRS, Direction::North, false)
                };
                canvas.set(x, y, z, mat);
            }
        }
    }
    // Roof finial beacon-lantern atop Armory skylight
    canvas.set(-23, deck_y + 13, 0, p.sea_lantern);
    canvas.set(-22, deck_y + 13, 0, p.sea_lantern);
    canvas.set(-23, deck_y + 14, 0, p.gold);
    canvas.set(-22, deck_y + 14, 0, p.gold);

    // 4. Interactive BedWars Tactical Stations inside the Armory!
    // Ender Chest at (-25, 65, 0) facing East (meta = 5), air directly above!
    canvas.set(ARMORY_ENDER_CHEST.x, deck_y, ARMORY_ENDER_CHEST.z, p.obsidian);
    canvas.place_chest(ARMORY_ENDER_CHEST, Direction::East, true);
    // Team Chest at (-25, 65, -2) facing East (meta = 5), air directly above!
    canvas.set(ARMORY_TEAM_CHEST.x, deck_y, ARMORY_TEAM_CHEST.z, p.oak_planks);
    canvas.place_chest(ARMORY_TEAM_CHEST, Direction::East, false);

    // Anvil & Crafting Table forge corner at (-24..-25, 65, -4)
    canvas.set(ARMORY_ANVIL.x, ARMORY_ANVIL.y, ARMORY_ANVIL.z, p.anvil);
    canvas.set(-25, deck_y + 1, -4, p.crafting_table);

    // Enchanting Table at (-24, 65, 4) ringed by Bookshelves & glowing floor inlay
    canvas.set(ARMORY_ENCHANT_TABLE.x, deck_y, ARMORY_ENCHANT_TABLE.z, p.sea_lantern);
    canvas.set(
        ARMORY_ENCHANT_TABLE.x,
        ARMORY_ENCHANT_TABLE.y,
        ARMORY_ENCHANT_TABLE.z,
        p.enchant_table,
    );
    for &(bx, by, bz) in &[
        (-26, deck_y + 1, 3),
        (-26, deck_y + 1, 4),
        (-26, deck_y + 1, 5),
        (-25, deck_y + 1, 5),
        (-24, deck_y + 1, 5),
        (-26, deck_y + 2, 4),
    ] {
        canvas.set(bx, by, bz, p.bookshelf);
    }

    // 5. Decorative 8-Team BedWars Wool Showcase along North & South Pavilion Galleries!
    // North gallery (z = -5): Red(14), Blue(11), Green(5), Yellow(4)
    for (idx, &wool_meta) in [14u8, 11, 5, 4].iter().enumerate() {
        let wx = -23 + idx as i32;
        canvas.set(wx, deck_y + 1, -5, p.quartz_slab);
        canvas.set(wx, deck_y + 2, -5, BlockState::new(block::WOOL, wool_meta));
    }
    // South gallery (z = 5): Aqua(3), White(0), Pink(6), Gray(7)
    for (idx, &wool_meta) in [3u8, 0, 6, 7].iter().enumerate() {
        let wx = -23 + idx as i32;
        canvas.set(wx, deck_y + 1, 5, p.quartz_slab);
        canvas.set(wx, deck_y + 2, 5, BlockState::new(block::WOOL, wool_meta));
    }

    // Flower pots resting on dedicated interior chiseled-quartz plinths & Armory Wall Banners on corner piers!
    canvas.set(-19, deck_y + 1, -4, p.quartz_chiseled);
    canvas.place_flower_pot(BlockPos::new(-19, deck_y + 2, -4), "minecraft:red_flower", 1);
    canvas.set(-19, deck_y + 1, 4, p.quartz_chiseled);
    canvas.place_flower_pot(BlockPos::new(-19, deck_y + 2, 4), "minecraft:red_flower", 0);
    place_wall_banner(
        canvas,
        BlockPos::new(-17, deck_y + 5, -6),
        Direction::East,
        14,
        &[("bo", 4), ("mr", 0)],
    );
    place_wall_banner(
        canvas,
        BlockPos::new(-17, deck_y + 5, 6),
        Direction::East,
        11,
        &[("bo", 3), ("mr", 0)],
    );
    canvas.place_wall_sign(
        BlockPos::new(-17, deck_y + 3, -3),
        Direction::East,
        ["TACTICAL ARMORY", "Ender Chest", "Anvil & Enchant", "Quick-Buy Deck"],
    );
}

// ============================================================================
// PASS 6: EAST FLOATING SKY-PARKOUR COURSE & SCENIC GOLD OBSERVATION GAZEBO
// ============================================================================

fn build_east_sky_parkour_and_gazebo(canvas: &mut MapCanvas, p: &Palette) {
    let deck_y = BEDWARS_LOBBY_DECK_Y;

    // 1. Clean quartz walkway from Central Plaza East edge to Parkour Takeoff (x = 13..=17, z = -1..=2)
    for x in 13i32..=17 {
        for z in -1i32..=2 {
            let mat = if z == 0 || z == 1 {
                if x % 2 == 0 {
                    p.quartz
                } else {
                    p.pol_diorite
                }
            } else {
                p.prism_dark
            };
            canvas.set(x, deck_y, z, mat);
            if !block::is_solid(canvas.get(x, deck_y - 1, z).block_id()) {
                canvas.set(x, deck_y - 1, z, p.stone_brick);
            }
            for y in (deck_y + 1)..=(deck_y + 6) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }
    // Parkour Launch Gateposts (strictly at z = -2 and z = 3 so launch corridor z = -1..=2 stays wide open!)
    for &gz in &[-2i32, 3] {
        canvas.set(17, deck_y, gz, p.prism_dark);
        canvas.set(17, deck_y - 1, gz, p.stone_brick);
        canvas.set(17, deck_y + 1, gz, p.quartz_pillar_y);
        canvas.set(17, deck_y + 2, gz, p.sea_lantern);
        canvas.set(17, deck_y + 3, gz, p.gold);
    }
    canvas.place_wall_sign(
        BlockPos::new(16, deck_y + 2, -2),
        Direction::West,
        ["SKY PARKOUR", "10 Sky Jumps", "Gold Gazebo", "Reward Ahead ->"],
    );

    // 2. Sculpt Scenic Floating Gold Observation Gazebo Island centered at (32, 74, 8)!
    let (gx, gy, gz) = GAZEBO_CENTER;
    sculpt_round_island(
        canvas,
        gx,
        gy,
        gz,
        5.2,
        5.2,
        10,
        5501,
        p.island_strata(p.gold_ore),
        |dx, dz, norm_r| {
            let d = f64::from(dx * dx + dz * dz).sqrt();
            if dx.abs() <= 1 && dz.abs() <= 1 {
                p.gold
            } else if d <= 2.9 {
                if (dx + dz).rem_euclid(2) == 0 {
                    p.sea_lantern
                } else {
                    p.quartz_chiseled
                }
            } else if norm_r > 0.85 {
                p.prism_dark
            } else {
                p.quartz
            }
        },
    );
    // Clear interior headroom above Gazebo deck
    canvas.clear_box(gx - 6, gy + 1, gz - 6, gx + 7, gy + 14, gz + 6);

    // Sculpted Gazebo Columns at (gx ± 3, gy+1..=gy+6, gz ± 3) -> (29, 5), (29, 11), (35, 5), (35, 11)
    // Strictly west of Pad 10 landing balcony x = 36..=38!
    for &(ox, oz) in &[(-3, -3), (-3, 3), (3, -3), (3, 3)] {
        for dy in 1i32..=6 {
            let mat = if dy == 1 || dy == 6 {
                p.gold
            } else if dy == 4 {
                p.sea_lantern
            } else {
                p.quartz_pillar_y
            };
            canvas.set(gx + ox, gy + dy, gz + oz, mat);
        }
    }
    // Elegant ring beams at gy + 6 connecting the 4 Gazebo columns
    for dx in -3i32..=3 {
        for dz in -3i32..=3 {
            if dx.abs() == 3 || dz.abs() == 3 {
                canvas.set(
                    gx + dx,
                    gy + 6,
                    gz + dz,
                    if (dx + dz).rem_euclid(2) == 0 {
                        p.gold
                    } else {
                        p.quartz
                    },
                );
            }
        }
    }
    // 6-Connected Ribbed Golden & Quartz Cupola Dome seated directly on the 7×7 ring beam (y = 81..=84)
    build_connected_dome(
        canvas,
        gx,
        gy + 7,
        gz,
        3.4,
        3,
        p.glass_yellow,
        p.gold,
        p.glass_yellow,
    );
    // Add 4 golden cupola crown petals around the y = 84 apex skylight so the yellow glass tint is 6-connected!
    for &(dx, dz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
        canvas.set(gx + dx, gy + 10, gz + dz, p.gold);
    }
    // Ensure clear beacon beam path vertically above (32, 75, 8): pure air y = 76..=83 and yellow glass flush in apex at 84!
    for y in (gy + 2)..=(gy + 9) {
        canvas.set(gx, y, gz, BlockState::AIR);
    }
    canvas.set(gx, gy + 10, gz, p.glass_yellow);
    // Gold Reward Beacon seated on the 3×3 solid GOLD_BLOCK pyramid at (32, 75, 8)!
    canvas.set(gx, gy + 1, gz, p.beacon);

    // Low scenic observation balustrade around West, North & South edges of Gazebo (keeping East Pad 10 open!)
    for dx in -4i32..=3 {
        for dz in -4i32..=4 {
            let d = f64::from(dx * dx + dz * dz).sqrt();
            if !(3.9..=5.1).contains(&d) {
                continue;
            }
            if dx >= 2 && (-2..=2).contains(&dz) {
                continue; // Open wide East entrance from Pad 10!
            }
            if dx.abs() == 3 && dz.abs() == 3 {
                continue; // Already occupied by main column
            }
            if is_full_standable_solid(canvas.get(gx + dx, gy, gz + dz).block_id()) {
                canvas.set(
                    gx + dx,
                    gy + 1,
                    gz + dz,
                    if (dx + dz).rem_euclid(3) == 0 {
                        p.quartz_slab
                    } else {
                        p.birch_fence
                    },
                );
            }
        }
    }
    // Celebratory standing banners & Summit reward sign on the Gazebo deck!
    canvas.place_standing_banner(
        BlockPos::new(gx - 3, gy + 1, gz - 1),
        rot_0_15_for_dir(Direction::East),
        4,
        &[("bo", 14), ("mr", 0)],
    );
    canvas.place_standing_banner(
        BlockPos::new(gx - 3, gy + 1, gz + 1),
        rot_0_15_for_dir(Direction::East),
        4,
        &[("bo", 11), ("mr", 0)],
    );
    canvas.place_standing_sign(
        BlockPos::new(gx - 2, gy + 1, gz),
        rot_0_15_for_dir(Direction::East),
        ["PARKOUR SUMMIT", "Sky Citadel", "Gold Gazebo", "GG!"],
    );

    // 3. Sculpt all 10 Floating Sky-Parkour Pads (mini tapered floating sky-islets!) + Takeoff
    stamp_parkour_pad_with_underside(canvas, p, BEDWARS_LOBBY_PARKOUR_TAKEOFF, false);
    for (idx, &pad) in BEDWARS_LOBBY_PARKOUR_PADS.iter().enumerate() {
        let is_summit_balcony = idx == BEDWARS_LOBBY_PARKOUR_PADS.len() - 1;
        stamp_parkour_pad_with_underside(canvas, p, pad, is_summit_balcony);
    }
}

fn stamp_parkour_pad_with_underside(
    canvas: &mut MapCanvas,
    p: &Palette,
    pad: SkyParkourPad,
    is_summit_balcony: bool,
) {
    let mat = BlockState::new(pad.block_id, pad.metadata);
    for dx in 0..pad.size_x {
        for dz in 0..pad.size_z {
            let x = pad.min_x + dx;
            let z = pad.min_z + dz;
            let top = if is_summit_balcony {
                if dx == 1 && dz == 1 {
                    p.diamond
                } else if (dx == 0 || dx == 2) && (dz == 0 || dz == 2) {
                    p.sea_lantern
                } else {
                    p.gold
                }
            } else {
                mat
            };
            canvas.set(x, pad.y, z, top);
            // Mini sculpted tapered floating rock underside beneath each stepping pad!
            canvas.set(x, pad.y - 1, z, p.stone_brick);
            if dx == 0 && dz == 0 {
                canvas.set(x, pad.y - 2, z, p.cobble);
            } else if dx == pad.size_x - 1 && dz == pad.size_z - 1 {
                canvas.set(x, pad.y - 2, z, p.andesite);
            }
            if is_summit_balcony && dx == 1 && dz == 1 {
                canvas.set(x, pad.y - 2, z, p.sea_lantern);
                canvas.set(x, pad.y - 3, z, p.cobble);
            }
        }
    }
}

// ============================================================================
// PASS 7: BALUSTRADES, CUSTOM MULTI-BRANCH TREES, WILDFLOWERS & AMBIENT LIGHT
// ============================================================================

fn decorate_balustrades_trees_and_lighting(canvas: &mut MapCanvas, p: &Palette) {
    let deck_y = BEDWARS_LOBBY_DECK_Y;

    // 1. Crisp White Marble & Prismarine Cliff Balustrade Railings around Central Island Edges
    //    (Leaves South Dock prow, East Parkour launch, North Shrine stairs, West Armory, & all 4 Bridge entries open!)
    for x in -31i32..=22 {
        for z in -20i32..=21 {
            let field = central_island_field(x, z);
            if !(0.005..=0.065).contains(&field) {
                continue;
            }
            // Skip bridge portals, parkour launch, west armory pavilion interior, south prow, north stairs
            if (x.abs() >= 11 && z.abs() >= 11 && (x.abs() - z.abs()).abs() <= 4)
                || (x >= 13 && (-2..=3).contains(&z))
                || (x <= -17 && (-7..=7).contains(&z))
                || ((-6..=6).contains(&x) && z <= -14)
                || ((-8..=8).contains(&x) && z >= 8)
                || (x >= 10 && (3..=11).contains(&z))
            {
                continue;
            }
            if !is_full_standable_solid(canvas.get(x, deck_y, z).block_id()) {
                continue;
            }
            if !canvas.get(x, deck_y + 1, z).is_air() {
                continue;
            }
            // Check if this edge tile actually borders open sky horizontally
            let borders_void = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .any(|&(dx, dz)| canvas.get(x + dx, deck_y, z + dz).is_air());
            if !borders_void {
                continue;
            }

            let is_post = (x + z).rem_euclid(5) == 0;
            if is_post {
                canvas.set(x, deck_y + 1, z, p.quartz_pillar_y);
                if (x - z).rem_euclid(2) == 0 {
                    canvas.set(x, deck_y + 2, z, p.sea_lantern);
                    canvas.set(x, deck_y + 3, z, p.quartz_slab);
                } else {
                    canvas.place_flower_pot(BlockPos::new(x, deck_y + 2, z), "minecraft:red_flower", 1);
                }
            } else {
                canvas.set(
                    x,
                    deck_y + 1,
                    z,
                    if (x + z).rem_euclid(2) == 0 {
                        p.cobble_wall
                    } else {
                        p.quartz_slab
                    },
                );
            }
        }
    }

    // 2. Four Additional Lush Custom Garden Trees framing the North Shrine Wings & West Armory Garden!
    //    Strictly positioned CLEAR of all Armory walls, Shrine Arch piers, NPC sightlines & parkour!
    build_compact_courtyard_tree(canvas, p, -16, deck_y + 4, -38, 6, true, 9101);
    build_compact_courtyard_tree(canvas, p, 16, deck_y + 4, -38, 6, true, 9102);
    build_compact_courtyard_tree(canvas, p, -31, deck_y + 1, -4, 6, false, 9103);
    build_compact_courtyard_tree(canvas, p, -31, deck_y + 1, 4, 6, false, 9104);

    // 3. Rhythmic Citadel Sky-Lantern Posts lighting the plaza rim, pathways & Shrine terrace!
    for &(lx, ly, lz) in &[
        (-13, deck_y + 1, -5),
        (13, deck_y + 1, -5),
        (-13, deck_y + 1, 5),
        (-10, deck_y + 1, 12),
        (10, deck_y + 1, 12),
        (-15, deck_y + 1, -11),
        (15, deck_y + 1, -11),
        (-15, deck_y + 4, -27),
        (15, deck_y + 4, -27),
        (-3, deck_y + 4, -24),
        (3, deck_y + 4, -24),
        (-17, deck_y + 1, -4),
        (-17, deck_y + 1, 4),
    ] {
        if is_full_standable_solid(canvas.get(lx, ly - 1, lz).block_id())
            && canvas.get(lx, ly, lz).is_air()
        {
            build_sky_lantern_post(canvas, p, lx, ly, lz);
        }
    }

    // 4. Hidden Recessed Ambient Lanterns under Carpet / Glass strips across the Central Plaza & Terrace
    //    guaranteeing bright, shadow-free warm lighting (>= 10 everywhere!)
    for &(lx, ly, lz, carpet) in &[
        (-4, deck_y, 7, p.carpet_white),
        (4, deck_y, 7, p.carpet_white),
        (-7, deck_y, 3, p.carpet_lb),
        (7, deck_y, 3, p.carpet_lb),
        (-9, deck_y, -2, p.carpet_cyan),
        (9, deck_y, -2, p.carpet_cyan),
        (-4, deck_y, -7, p.carpet_white),
        (4, deck_y, -7, p.carpet_white),
        (0, deck_y, 6, p.carpet_cyan),
        (-8, deck_y + 3, -23, p.carpet_red),
        (8, deck_y + 3, -23, p.carpet_blue),
        (0, deck_y + 3, -25, p.carpet_yellow),
    ] {
        if is_full_standable_solid(canvas.get(lx, ly, lz).block_id())
            && canvas.get(lx, ly + 1, lz).is_air()
        {
            canvas.set(lx, ly, lz, p.sea_lantern);
            canvas.set(lx, ly + 1, lz, carpet);
        }
    }

    // 5. Wildflowers scattered organically ONLY on open GRASS tiles outside main paved walkways!
    for x in -44i32..=44 {
        for z in -44i32..=44 {
            let h = coord_hash(x, 0, z, 7717);
            if !h.is_multiple_of(11) {
                continue;
            }
            for &y in &[deck_y, deck_y + 2] {
                if canvas.get(x, y, z).block_id() == block::GRASS
                    && canvas.get(x, y + 1, z).is_air()
                    && canvas.get(x, y + 2, z).is_air()
                {
                    let flower = match (h / 11) % 3 {
                        0 => p.red_flower,
                        1 => p.blue_orchid,
                        _ => p.yellow_flower,
                    };
                    canvas.set(x, y + 1, z, flower);
                    break;
                }
            }
        }
    }
}

/// Builds a sculpted, multi-branch custom Oak or Birch tree with root flares, spreading boughs,
/// and 100% no-decay leaves (`meta | 4`).
#[allow(clippy::too_many_arguments)]
fn build_custom_tree(
    canvas: &mut MapCanvas,
    p: &Palette,
    x: i32,
    base_y: i32,
    z: i32,
    height: i32,
    is_birch: bool,
    seed: u32,
) {
    // Ensure solid grass/dirt soil foundation directly under trunk
    if !is_full_standable_solid(canvas.get(x, base_y - 1, z).block_id()) {
        canvas.set(x, base_y - 1, z, p.grass);
        canvas.set(x, base_y - 2, z, p.dirt);
    }

    let trunk = if is_birch { p.birch_log } else { p.oak_log };
    let root_stair = if is_birch {
        block::BIRCH_STAIRS
    } else {
        block::OAK_STAIRS
    };

    // Organic stair root flares on supported neighbor soil
    for &(dx, dz, dir) in &[
        (1, 0, Direction::West),
        (-1, 0, Direction::East),
        (0, 1, Direction::North),
        (0, -1, Direction::South),
    ] {
        if is_full_standable_solid(canvas.get(x + dx, base_y - 1, z + dz).block_id()) {
            canvas.set_if_air(x + dx, base_y, z + dz, stair(root_stair, dir, false));
        }
    }

    // Slightly sinuous vertical trunk (strictly preserving any pre-existing masonry!)
    let mut tx = x;
    let tz = z;
    for dy in 0..height {
        if dy == height / 2 && height >= 5 {
            let next_tx = tx + if seed.is_multiple_of(2) { 1 } else { -1 };
            if canvas.get(next_tx, base_y + dy, tz).is_air() {
                tx = next_tx;
            }
        }
        canvas.set_if_air(tx, base_y + dy, tz, trunk);
    }

    // Asymmetric layered multi-lobe canopy (EVERY leaf block strictly uses no-decay bit `| 4`!)
    let crown_y = base_y + height;
    let boughs = [
        (0, 1, 0, 2.5_f64),
        (2, 0, 1, 2.1),
        (-2, 0, -1, 2.1),
        (1, 0, -2, 2.0),
        (-1, 0, 2, 2.0),
    ];
    for &(bx, by, bz, radius) in &boughs {
        if bx != 0 || bz != 0 {
            canvas.set_if_air(tx + bx / 2, crown_y - 1, tz + bz / 2, trunk);
        }
        let ir = radius.ceil() as i32;
        for dx in -ir..=ir {
            for dy in -1i32..=2 {
                for dz in -ir..=ir {
                    let d = (f64::from(dx * dx + dz * dz) + f64::from(dy * dy) * 1.45).sqrt();
                    if d > radius {
                        continue;
                    }
                    let wx = tx + bx + dx;
                    let wy = crown_y + by + dy;
                    let wz = tz + bz + dz;
                    // Strictly keep all canopy leaves well inside `|x|, |z| <= 47`!
                    if wx.abs() > 47 || wz.abs() > 47 {
                        continue;
                    }
                    let h = coord_hash(wx, wy, wz, seed);
                    if d > radius - 0.5 && h.is_multiple_of(3) {
                        continue;
                    }
                    let leaf = if is_birch {
                        if dy >= 1 && h.is_multiple_of(4) {
                            p.jungle_leaves
                        } else if dy <= -1 && h.is_multiple_of(3) {
                            p.oak_leaves
                        } else {
                            p.birch_leaves
                        }
                    } else if dy <= -1 {
                        p.dark_oak_leaves
                    } else if dy >= 1 && h.is_multiple_of(4) {
                        p.jungle_leaves
                    } else if h.is_multiple_of(6) {
                        p.birch_leaves
                    } else {
                        p.oak_leaves
                    };
                    canvas.set_if_air(wx, wy, wz, leaf);
                }
            }
        }
    }
}

/// Builds a sleek, tall-trunked ornamental courtyard Oak or Birch tree (`canopy radius <= 2.2`)
/// that never intrudes into adjacent Armory walls or Shrine Arch piers, with 100% `| 4` leaves.
#[allow(clippy::too_many_arguments)]
fn build_compact_courtyard_tree(
    canvas: &mut MapCanvas,
    p: &Palette,
    x: i32,
    base_y: i32,
    z: i32,
    height: i32,
    is_birch: bool,
    seed: u32,
) {
    if !is_full_standable_solid(canvas.get(x, base_y - 1, z).block_id()) {
        canvas.set(x, base_y - 1, z, p.grass);
        canvas.set(x, base_y - 2, z, p.dirt);
    }
    let trunk = if is_birch { p.birch_log } else { p.oak_log };
    for dy in 0..height {
        canvas.set_if_air(x, base_y + dy, z, trunk);
    }
    let crown_y = base_y + height;
    for dx in -2i32..=2 {
        for dy in -1i32..=2 {
            for dz in -2i32..=2 {
                let d = (f64::from(dx * dx + dz * dz) + f64::from(dy * dy) * 1.4).sqrt();
                if d > 2.25 {
                    continue;
                }
                let wx = x + dx;
                let wy = crown_y + dy;
                let wz = z + dz;
                if wx.abs() > 47 || wz.abs() > 47 {
                    continue;
                }
                let h = coord_hash(wx, wy, wz, seed);
                if d > 1.85 && h.is_multiple_of(3) {
                    continue;
                }
                let leaf = if is_birch {
                    if dy >= 1 && h.is_multiple_of(4) {
                        p.jungle_leaves
                    } else {
                        p.birch_leaves
                    }
                } else if dy <= -1 {
                    p.dark_oak_leaves
                } else if dy >= 1 && h.is_multiple_of(4) {
                    p.jungle_leaves
                } else {
                    p.oak_leaves
                };
                canvas.set_if_air(wx, wy, wz, leaf);
            }
        }
    }
}

/// Builds a bright quartz-and-prismarine Citadel Sky-Lantern Post.
fn build_sky_lantern_post(canvas: &mut MapCanvas, p: &Palette, x: i32, base_y: i32, z: i32) {
    canvas.set(x, base_y, z, p.cobble_wall);
    canvas.set(x, base_y + 1, z, p.spruce_fence);
    canvas.set(x, base_y + 2, z, p.spruce_fence);
    canvas.set(x, base_y + 3, z, p.sea_lantern);
    canvas.set(x, base_y + 4, z, p.quartz_slab);
}

/// Returns `true` if `block_id` can serve as a walkable floor tile (full standable solid,
/// stairs, or slabs).
fn is_walkway_floor_block(block_id: u16) -> bool {
    is_full_standable_solid(block_id)
        || matches!(
            block_id,
            block::QUARTZ_STAIRS
                | block::STONE_BRICK_STAIRS
                | block::SANDSTONE_STAIRS
                | block::OAK_STAIRS
                | block::BIRCH_STAIRS
                | block::DARK_OAK_STAIRS
                | block::STONE_SLAB
                | block::WOODEN_SLAB
        )
}

/// Returns `true` if `block_id` allows a player to step into or fall through the block cell
/// (i.e. not a solid barrier, fence, wall, or glass guard).
fn is_unguarded_passthrough(block_id: u16) -> bool {
    block_id == block::AIR
        || matches!(
            block_id,
            block::CARPET
                | block::RED_FLOWER
                | block::YELLOW_FLOWER
                | block::STANDING_SIGN
                | block::WALL_SIGN
                | block::STANDING_BANNER
                | block::WALL_BANNER
        )
}

/// Scans `canvas` for any unguarded interior 1×1 column that is straight-through void at or below
/// `y` while all 4 cardinal neighbors `(x±1, z)` and `(x, z±1)` have walkable solid floor blocks
/// around elevation `y` (within `y-1..=y+1`) with passable headroom above them.
pub(crate) fn find_unguarded_interior_1x1_void_holes(canvas: &MapCanvas) -> Vec<BlockPos> {
    if canvas.blocks.is_empty() {
        return Vec::new();
    }
    let (min_x, max_x, min_z, max_z) = canvas.xz_bounds();
    let (min_y, max_y) = canvas.y_bounds();
    let mut holes = Vec::new();

    for x in (min_x + 1)..max_x {
        for z in (min_z + 1)..max_z {
            // Collect candidate walkway elevations where all 4 cardinal neighbors have a walkable
            // floor block (with at least 2 blocks of passable headroom on at least one neighbor
            // so we detect real walkable decks, not sealed underground masonry cavities).
            for y in min_y..=max_y {
                let id = canvas.get(x, y, z).block_id();
                if block::is_solid(id) {
                    break;
                }
                if !is_unguarded_passthrough(id)
                    || !is_unguarded_passthrough(canvas.get(x, y + 1, z).block_id())
                {
                    continue;
                }
                let mut all_four_walkway = true;
                let mut any_open_headroom = false;
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let nx = x + dx;
                    let nz = z + dz;
                    let mut nb_floor_y = None;
                    for dy in [0i32, -1, 1] {
                        let ny = y + dy;
                        if is_walkway_floor_block(canvas.get(nx, ny, nz).block_id()) {
                            nb_floor_y = Some(ny);
                            break;
                        }
                    }
                    let Some(ny) = nb_floor_y else {
                        all_four_walkway = false;
                        break;
                    };
                    if is_unguarded_passthrough(canvas.get(nx, ny + 1, nz).block_id())
                        && is_unguarded_passthrough(canvas.get(nx, ny + 2, nz).block_id())
                    {
                        any_open_headroom = true;
                    }
                }
                if all_four_walkway && any_open_headroom {
                    holes.push(BlockPos::new(x, y, z));
                    break;
                }
            }
        }
    }
    holes
}

/// Seals any unguarded interior 1×1 straight-through void hole surrounded on all 4 cardinal
/// neighbors by solid walkway blocks, adding a matching surface block plus rocky underside support.
fn seal_interior_void_pinholes(canvas: &mut MapCanvas, p: &Palette) {
    loop {
        let holes = find_unguarded_interior_1x1_void_holes(canvas);
        if holes.is_empty() {
            break;
        }
        for pos in holes {
            let surface = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .into_iter()
                .map(|(dx, dz)| canvas.get(pos.x + dx, pos.y, pos.z + dz))
                .find(|st| is_full_standable_solid(st.block_id()))
                .unwrap_or(p.grass);
            canvas.set(pos.x, pos.y, pos.z, surface);
            canvas.set_if_air(pos.x, pos.y - 1, pos.z, p.dirt);
            canvas.set_if_air(pos.x, pos.y - 2, pos.z, p.cobble);
        }
    }
}

// ============================================================================
// PASS 8: AUTHORITATIVE HARD INVARIANT ANCHORS
// ============================================================================

fn stamp_authoritative_invariants(canvas: &mut MapCanvas, p: &Palette) {
    let deck_y = BEDWARS_LOBBY_DECK_Y;

    // 1. Spawn Dock landing pad (0.5, 65.0, 12.5) + guaranteed 3×3 solid floor & >= 6 open air
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            let sx = dx;
            let sz = 12 + dz;
            if !is_full_standable_solid(canvas.get(sx, deck_y, sz).block_id()) {
                canvas.set(sx, deck_y, sz, p.quartz);
            }
            for y in (deck_y + 1)..=(deck_y + 8) {
                canvas.set(sx, y, sz, BlockState::AIR);
            }
        }
    }
    canvas.set(0, deck_y, 12, p.gold);

    // 2. All 8 NPC pedestals (guaranteed solid full-cube top + >= 5 blocks open air above!)
    for &(nx, nz, top_id, top_meta, _) in &ELEVATED_ARC_THEMES {
        canvas.set(nx, deck_y, nz, p.sea_lantern);
        canvas.set(nx, deck_y + 1, nz, BlockState::new(top_id, top_meta));
        for y in (deck_y + 2)..=(deck_y + 8) {
            canvas.set(nx, y, nz, BlockState::AIR);
        }
    }
    // bw_rush flush spotlight pedestal (0, 64, -4)
    canvas.set(0, deck_y, -4, p.wool_red);
    for y in (deck_y + 1)..=(deck_y + 8) {
        canvas.set(0, y, -4, BlockState::AIR);
    }
    // goto_main flush return pedestal (8, 64, 7)
    canvas.set(8, deck_y, 7, p.emerald);
    for y in (deck_y + 1)..=(deck_y + 8) {
        canvas.set(8, y, 7, BlockState::AIR);
    }

    // 3. West Armory interactive stations (guaranteed facing 2..=5 + open air above!)
    canvas.set(ARMORY_ENDER_CHEST.x, deck_y, ARMORY_ENDER_CHEST.z, p.obsidian);
    canvas.place_chest(ARMORY_ENDER_CHEST, Direction::East, true);
    canvas.set(ARMORY_TEAM_CHEST.x, deck_y, ARMORY_TEAM_CHEST.z, p.oak_planks);
    canvas.place_chest(ARMORY_TEAM_CHEST, Direction::East, false);
    for x in -24i32..=-20 {
        if !is_full_standable_solid(canvas.get(x, deck_y, 0).block_id()) {
            canvas.set(x, deck_y, 0, p.quartz);
        }
        canvas.set(x, deck_y + 1, 0, BlockState::AIR);
        canvas.set(x, deck_y + 2, 0, BlockState::AIR);
    }
    canvas.set(ARMORY_ANVIL.x, ARMORY_ANVIL.y, ARMORY_ANVIL.z, p.anvil);
    canvas.set(
        ARMORY_ENCHANT_TABLE.x,
        ARMORY_ENCHANT_TABLE.y,
        ARMORY_ENCHANT_TABLE.z,
        p.enchant_table,
    );

    // 4. Authoritative Parkour jump corridors & pad tops (zero head-hitters!)
    let mut route = Vec::with_capacity(1 + BEDWARS_LOBBY_PARKOUR_PADS.len());
    route.push(BEDWARS_LOBBY_PARKOUR_TAKEOFF);
    route.extend_from_slice(&BEDWARS_LOBBY_PARKOUR_PADS);

    for pair in route.windows(2) {
        let prev = pair[0];
        let next = pair[1];
        let min_x = prev.min_x.min(next.min_x);
        let max_x = prev.max_x_exclusive().max(next.max_x_exclusive());
        let min_z = prev.min_z.min(next.min_z);
        let max_z = prev.max_z_exclusive().max(next.max_z_exclusive());
        for x in min_x..max_x {
            for z in min_z..max_z {
                let on_gazebo_deck =
                    (x - GAZEBO_CENTER.0).pow(2) + (z - GAZEBO_CENTER.2).pow(2) <= 27;
                let clear_lo = if on_gazebo_deck {
                    GAZEBO_CENTER.1 + 1
                } else {
                    prev.y + 1
                };
                for y in clear_lo..=(next.y + 4) {
                    canvas.set(x, y, z, BlockState::AIR);
                }
            }
        }
    }
    stamp_parkour_pad_with_underside(canvas, p, BEDWARS_LOBBY_PARKOUR_TAKEOFF, false);
    for (idx, &pad) in BEDWARS_LOBBY_PARKOUR_PADS.iter().enumerate() {
        let is_last = idx == BEDWARS_LOBBY_PARKOUR_PADS.len() - 1;
        stamp_parkour_pad_with_underside(canvas, p, pad, is_last);
        for dx in 0..pad.size_x {
            for dz in 0..pad.size_z {
                for cy in (pad.y + 1)..=(pad.y + 4) {
                    canvas.set(pad.min_x + dx, cy, pad.min_z + dz, BlockState::AIR);
                }
            }
        }
    }

    // 5. Guarantee clear sky beam columns above all 4 Active Sky Beacons!
    for &(bpos, tint_meta) in &SKY_BEACONS {
        canvas.set_pos(bpos, p.beacon);
        let tint_y = if bpos == BlockPos::new(GAZEBO_CENTER.0, GAZEBO_CENTER.1 + 1, GAZEBO_CENTER.2)
        {
            GAZEBO_CENTER.1 + 10
        } else {
            bpos.y + 1
        };
        for y in (bpos.y + 1)..=120 {
            if y == tint_y {
                canvas.set(bpos.x, y, bpos.z, BlockState::new(block::STAINED_GLASS, tint_meta));
            } else {
                canvas.set(bpos.x, y, bpos.z, BlockState::AIR);
            }
        }
    }
}

// ============================================================================
// EXHAUSTIVE INVARIANT VERIFICATION
// ============================================================================

fn has_unobstructed_sightline(
    canvas: &MapCanvas,
    from: (f64, f64, f64),
    to: (f64, f64, f64),
) -> bool {
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let dz = to.2 - from.2;
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    let steps = (dist * 10.0).ceil().max(1.0) as i32;
    let target_block = (
        to.0.floor() as i32,
        to.1.floor() as i32,
        to.2.floor() as i32,
    );
    for i in 1..steps {
        let t = f64::from(i) / f64::from(steps);
        let bx = (from.0 + dx * t).floor() as i32;
        let by = (from.1 + dy * t).floor() as i32;
        let bz = (from.2 + dz * t).floor() as i32;
        if (bx, by, bz) == target_block {
            continue;
        }
        let st = canvas.get(bx, by, bz);
        if block::is_solid(st.block_id()) && !block::is_transparent(st.block_id()) {
            return false;
        }
    }
    true
}

/// Verifies every single hard spatial, memory-budget, 1.8.9 block hygiene, banner attachment,
/// chest accessibility, NPC pedestal/sightline/spacing, parkour reachability, beacon beam,
/// and plaza lighting invariant on `canvas`.
pub fn verify_bedwars_lobby_invariants(canvas: &MapCanvas) -> Result<(), String> {
    if canvas.blocks.is_empty() {
        return Err("bedwars_lobby canvas is empty".to_string());
    }

    // 1. Strict horizontal bounds (|x|, |z| <= 56) & chunk budget (<= 52 chunks)
    let mut chunks: HashSet<ChunkPos> = HashSet::new();
    for (&pos, &state) in &canvas.blocks {
        if pos.x.abs() > BEDWARS_LOBBY_MAX_ABS_XZ || pos.z.abs() > BEDWARS_LOBBY_MAX_ABS_XZ {
            return Err(format!(
                "block {pos:?} exceeds strict footprint |x|,|z| <= {BEDWARS_LOBBY_MAX_ABS_XZ}"
            ));
        }
        chunks.insert(pos.chunk_pos());

        let id = state.block_id();
        // 2. All leaves MUST carry no-decay bit (meta & 4 != 0)
        if matches!(id, block::LEAVES | block::LEAVES2) && (state.metadata() & 4) == 0 {
            return Err(format!(
                "leaves at {pos:?} missing no-decay bit (meta={})",
                state.metadata()
            ));
        }

        // 3. All chests & ender chests MUST have facing 2..=5 and open air above
        if matches!(id, block::CHEST | block::ENDER_CHEST) {
            if !(2..=5).contains(&state.metadata()) {
                return Err(format!(
                    "chest/ender_chest at {pos:?} has invalid facing meta {}",
                    state.metadata()
                ));
            }
            if !canvas.get(pos.x, pos.y + 1, pos.z).is_air() {
                return Err(format!(
                    "chest/ender_chest at {pos:?} must have open air directly above"
                ));
            }
        }

        // 4. All banners MUST be cleanly attached to solid blocks with proper clearance & TileEntity
        if id == block::STANDING_BANNER {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !is_full_standable_solid(below) {
                return Err(format!(
                    "floating standing banner at {pos:?} (below block_id={below})"
                ));
            }
            if !canvas.get(pos.x, pos.y + 1, pos.z).is_air() {
                return Err(format!(
                    "standing banner at {pos:?} clipped by block above"
                ));
            }
            if !canvas
                .block_entities
                .get(&pos)
                .is_some_and(|be| be.id == "Banner")
            {
                return Err(format!("standing banner at {pos:?} missing Banner TileEntity"));
            }
        } else if id == block::WALL_BANNER {
            let meta = state.metadata();
            let backing_dir = match meta {
                2 => Direction::South,
                3 => Direction::North,
                4 => Direction::East,
                5 => Direction::West,
                _ => {
                    return Err(format!(
                        "wall banner at {pos:?} has invalid facing meta {meta}"
                    ));
                }
            };
            let backing = canvas.get_pos(pos.offset(backing_dir)).block_id();
            if !block::is_solid(backing) || block::is_transparent(backing) {
                return Err(format!(
                    "floating/translucent-backed wall banner at {pos:?} (meta={meta}) missing solid opaque backing block (id={backing})"
                ));
            }
            if !canvas.get(pos.x, pos.y - 1, pos.z).is_air() {
                return Err(format!(
                    "wall banner at {pos:?} must have open air below so hanging cloth does not clip"
                ));
            }
            if !canvas
                .block_entities
                .get(&pos)
                .is_some_and(|be| be.id == "Banner")
            {
                return Err(format!("wall banner at {pos:?} missing Banner TileEntity"));
            }
        } else if id == block::WALL_SIGN {
            let meta = state.metadata();
            let backing_dir = match meta {
                2 => Direction::South,
                3 => Direction::North,
                4 => Direction::East,
                5 => Direction::West,
                _ => {
                    return Err(format!("wall sign at {pos:?} has invalid facing meta {meta}"));
                }
            };
            let backing = canvas.get_pos(pos.offset(backing_dir)).block_id();
            if !is_full_standable_solid(backing) {
                return Err(format!(
                    "wall sign at {pos:?} missing solid full-cube backing (id={backing})"
                ));
            }
        } else if matches!(id, block::STANDING_SIGN | block::FLOWER_POT | block::BED) {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !is_full_standable_solid(below) {
                return Err(format!(
                    "block id={id} at {pos:?} missing solid support below (id={below})"
                ));
            }
        } else if id == block::CARPET {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(below) {
                return Err(format!("carpet at {pos:?} missing solid support below"));
            }
        } else if matches!(id, block::FURNACE | block::LIT_FURNACE) {
            let meta = state.metadata();
            if !(2..=5).contains(&meta) {
                return Err(format!("furnace at {pos:?} invalid facing meta {meta}"));
            }
            let front_dir = match meta {
                2 => Direction::North,
                3 => Direction::South,
                4 => Direction::West,
                _ => Direction::East,
            };
            let front_id = canvas.get_pos(pos.offset(front_dir)).block_id();
            if block::is_solid(front_id) {
                return Err(format!(
                    "furnace at {pos:?} (meta={meta}) faces solid block id={front_id}"
                ));
            }
        }

        // 5. All lava MUST be 100% sealed on all 6 faces
        if matches!(id, block::LAVA | block::FLOWING_LAVA) {
            if !block::is_solid(canvas.get(pos.x, pos.y + 1, pos.z).block_id())
                || !block::is_solid(canvas.get(pos.x, pos.y - 1, pos.z).block_id())
            {
                return Err(format!("unsealed lava vertically at {pos:?}"));
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = canvas.get(pos.x + dx, pos.y, pos.z + dz).block_id();
                if nb != block::LAVA && !block::is_solid(nb) {
                    return Err(format!("unsealed lava laterally at {pos:?}"));
                }
            }
        }

        // 6. All flowers MUST sit strictly on GRASS or DIRT
        if matches!(id, block::RED_FLOWER | block::YELLOW_FLOWER) {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !matches!(below, block::GRASS | block::DIRT) {
                return Err(format!(
                    "flower at {pos:?} on invalid soil block_id={below}"
                ));
            }
        }
    }

    if chunks.len() > BEDWARS_LOBBY_MAX_CHUNKS {
        return Err(format!(
            "chunk count {} exceeds strict budget {BEDWARS_LOBBY_MAX_CHUNKS}",
            chunks.len()
        ));
    }

    // 7. Zero orphaned TileEntities
    for (&pos, be) in &canvas.block_entities {
        let id = canvas.get_pos(pos).block_id();
        let ok = match be.id.as_str() {
            "Banner" => matches!(id, block::STANDING_BANNER | block::WALL_BANNER),
            "Sign" => matches!(id, block::STANDING_SIGN | block::WALL_SIGN),
            "FlowerPot" => id == block::FLOWER_POT,
            "Skull" => id == block::SKULL,
            _ => id != block::AIR,
        };
        if !ok {
            return Err(format!(
                "orphaned TileEntity '{}' at {pos:?} (block_id={id})",
                be.id
            ));
        }
    }

    // 8. Spawn standability & >= 4 air headroom
    let (sx, sy, sz, _, _) = BEDWARS_LOBBY_SPAWN;
    let spawn_bx = sx.floor() as i32;
    let spawn_by = sy.floor() as i32;
    let spawn_bz = sz.floor() as i32;
    let spawn_floor = canvas.get(spawn_bx, spawn_by - 1, spawn_bz).block_id();
    if !is_full_standable_solid(spawn_floor) {
        return Err(format!(
            "spawn floor at ({spawn_bx}, {}, {spawn_bz}) is not standable solid (id={spawn_floor})",
            spawn_by - 1
        ));
    }
    for dy in 0..4 {
        if !canvas.get(spawn_bx, spawn_by + dy, spawn_bz).is_air() {
            return Err(format!(
                "spawn headroom obstructed at ({spawn_bx}, {}, {spawn_bz})",
                spawn_by + dy
            ));
        }
    }

    // 9. All 8 NPC pedestals: standable full-cube top, >= 4 air above, >= 3.0 spacing, unobstructed sightline!
    let spawn_eye = (sx, sy + 1.62, sz);
    for (i, &(id, nx, ny, nz, _)) in BEDWARS_LOBBY_NPCS.iter().enumerate() {
        let bx = nx.floor() as i32;
        let by = ny.floor() as i32;
        let bz = nz.floor() as i32;
        let ped_id = canvas.get(bx, by - 1, bz).block_id();
        if !is_full_standable_solid(ped_id) {
            return Err(format!(
                "NPC '{id}' pedestal at ({bx}, {}, {bz}) is not standable solid (id={ped_id})",
                by - 1
            ));
        }
        for dy in 0..4 {
            if !canvas.get(bx, by + dy, bz).is_air() {
                return Err(format!(
                    "NPC '{id}' headroom obstructed at ({bx}, {}, {bz})",
                    by + dy
                ));
            }
        }
        let target_eye = (nx, ny + 1.2, nz);
        if !has_unobstructed_sightline(canvas, spawn_eye, target_eye) {
            return Err(format!(
                "NPC '{id}' at ({nx}, {ny}, {nz}) sightline obstructed from spawn"
            ));
        }
        for &(other_id, ox, _, oz, _) in &BEDWARS_LOBBY_NPCS[(i + 1)..] {
            let hdist = (nx - ox).hypot(nz - oz);
            if hdist < 3.0 {
                return Err(format!(
                    "NPCs '{id}' and '{other_id}' spacing {hdist:.2} < 3.0 blocks"
                ));
            }
        }
    }

    // 10. Armory interactive workstations verified
    if canvas.get_pos(ARMORY_ENDER_CHEST).block_id() != block::ENDER_CHEST {
        return Err("missing Armory Ender Chest".to_string());
    }
    if canvas.get_pos(ARMORY_ANVIL).block_id() != block::ANVIL {
        return Err("missing Armory Anvil".to_string());
    }
    if canvas.get_pos(ARMORY_ENCHANT_TABLE).block_id() != block::ENCHANTING_TABLE {
        return Err("missing Armory Enchanting Table".to_string());
    }

    // 11. All 4 Active Sky Beacons verified (3×3 mineral base + clear sky beam!)
    for &(bpos, _) in &SKY_BEACONS {
        if canvas.get_pos(bpos).block_id() != block::BEACON {
            return Err(format!("missing expected Beacon at {bpos:?}"));
        }
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                let base_id = canvas.get(bpos.x + dx, bpos.y - 1, bpos.z + dz).block_id();
                if !matches!(
                    base_id,
                    block::IRON_BLOCK
                        | block::GOLD_BLOCK
                        | block::DIAMOND_BLOCK
                        | block::EMERALD_BLOCK
                ) {
                    return Err(format!(
                        "Beacon at {bpos:?} missing mineral pyramid base at ({}, {}, {})",
                        bpos.x + dx,
                        bpos.y - 1,
                        bpos.z + dz
                    ));
                }
            }
        }
        for y in (bpos.y + 1)..=120 {
            let above_id = canvas.get(bpos.x, y, bpos.z).block_id();
            if !matches!(above_id, block::AIR | block::GLASS | block::STAINED_GLASS) {
                return Err(format!(
                    "Beacon beam at {bpos:?} blocked by block_id={above_id} at y={y}"
                ));
            }
        }
    }

    // 12. East Sky-Parkour vanilla reachability (`dy <= +1`, edge gap `<= 3.5`, solid pads, clear headroom)
    let mut route = Vec::with_capacity(1 + BEDWARS_LOBBY_PARKOUR_PADS.len());
    route.push(BEDWARS_LOBBY_PARKOUR_TAKEOFF);
    route.extend_from_slice(&BEDWARS_LOBBY_PARKOUR_PADS);
    for (idx, pair) in route.windows(2).enumerate() {
        let prev = pair[0];
        let next = pair[1];
        let dy = next.y - prev.y;
        let gap = prev.horizontal_edge_gap(next);
        if dy > 1 {
            return Err(format!("parkour jump {idx} has unreachable dy={dy} (> +1)"));
        }
        if gap > 3.5 {
            return Err(format!(
                "parkour jump {idx} has unreachable horizontal gap {gap:.2} (> 3.5)"
            ));
        }
    }
    for (idx, pad) in route.iter().enumerate() {
        for dx in 0..pad.size_x {
            for dz in 0..pad.size_z {
                let x = pad.min_x + dx;
                let z = pad.min_z + dz;
                if !is_full_standable_solid(canvas.get(x, pad.y, z).block_id()) {
                    return Err(format!("parkour pad {idx} at ({x}, {}, {z}) not solid", pad.y));
                }
                for cy in (pad.y + 1)..=(pad.y + 4) {
                    if !canvas.get(x, cy, z).is_air() {
                        return Err(format!(
                            "parkour pad {idx} headroom blocked at ({x}, {cy}, {z})"
                        ));
                    }
                }
            }
        }
    }

    // 13. Real-chunk lighting verification across entire walkable plaza, dock, Armory & Gazebo (light >= 10)
    let world = World::new(
        "verify_bedwars_lobby",
        Arc::new(EmptyGenerator::new()),
        None,
        Difficulty::Normal,
        Dimension::Overworld,
    );
    canvas.flush_to_world(&world);

    let deck_y = BEDWARS_LOBBY_DECK_Y;
    // Check central plaza (r <= 14), south dock (x in -4..=4, z in 9..=16), and Armory interior (-26..=-19, -5..=5)
    for x in -26i32..=14 {
        for z in -14i32..=16 {
            let in_plaza = x * x + z * z <= 14 * 14;
            let in_dock = (-4..=4).contains(&x) && (9..=16).contains(&z);
            let in_armory = (-26..=-19).contains(&x) && (-5..=5).contains(&z);
            if !(in_plaza || in_dock || in_armory) {
                continue;
            }
            if is_full_standable_solid(canvas.get(x, deck_y, z).block_id())
                && canvas.get(x, deck_y + 1, z).is_air()
            {
                let (sky, blk) = world.get_light_levels(BlockPos::new(x, deck_y + 1, z));
                let eff = sky.max(blk);
                if eff < 10 {
                    return Err(format!(
                        "unlit dark plaza/armory tile at ({x}, {}, {z}): sky={sky}, blk={blk} (< 10)",
                        deck_y + 1
                    ));
                }
            }
        }
    }

    // Check Gazebo observation deck lighting
    let (gx, gy, gz) = GAZEBO_CENTER;
    for dx in -3i32..=3 {
        for dz in -3i32..=3 {
            let wx = gx + dx;
            let wz = gz + dz;
            if is_full_standable_solid(canvas.get(wx, gy, wz).block_id())
                && canvas.get(wx, gy + 1, wz).is_air()
            {
                let (sky, blk) = world.get_light_levels(BlockPos::new(wx, gy + 1, wz));
                let eff = sky.max(blk);
                if eff < 10 {
                    return Err(format!(
                        "unlit Gazebo tile at ({wx}, {}, {wz}): sky={sky}, blk={blk} (< 10)",
                        gy + 1
                    ));
                }
            }
        }
    }

    // 14. Zero unguarded interior 1×1 straight-through void holes
    let void_holes = find_unguarded_interior_1x1_void_holes(canvas);
    if !void_holes.is_empty() {
        return Err(format!(
            "found unguarded interior 1×1 straight-through void hole(s): {void_holes:?}"
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bedwars_lobby_satisfies_all_invariants_and_budgets() {
        let canvas = build_bedwars_lobby_canvas();
        verify_bedwars_lobby_invariants(&canvas).expect("bedwars_lobby invariants must pass");

        let (min_x, max_x, min_z, max_z) = canvas.xz_bounds();
        let (min_y, max_y) = canvas.y_bounds();
        let unique_ids = canvas.unique_block_ids();
        let chunks: HashSet<ChunkPos> = canvas.blocks.keys().map(|p| p.chunk_pos()).collect();

        assert!(min_x >= -BEDWARS_LOBBY_MAX_ABS_XZ && max_x <= BEDWARS_LOBBY_MAX_ABS_XZ);
        assert!(min_z >= -BEDWARS_LOBBY_MAX_ABS_XZ && max_z <= BEDWARS_LOBBY_MAX_ABS_XZ);
        assert!(
            chunks.len() <= BEDWARS_LOBBY_MAX_CHUNKS,
            "chunk count {} exceeded budget {}",
            chunks.len(),
            BEDWARS_LOBBY_MAX_CHUNKS
        );
        assert!((42..=52).contains(&min_y), "expected floating underside above void_y=40, got min_y={min_y}");
        assert!(max_y >= 92, "expected soaring Twin-Bed Sky-Arch crest, got max_y={max_y}");
        assert!(
            unique_ids.len() >= 38,
            "expected rich material palette (>= 38 block IDs), got {}",
            unique_ids.len()
        );
        assert!(
            canvas.block_entities.len() >= 18,
            "expected rich 1.8.9 TileEntities (banners, signs, flower pots), got {}",
            canvas.block_entities.len()
        );
    }

    #[test]
    fn populate_bedwars_lobby_sets_spawn_and_leaves_outer_void_empty() {
        let world = World::new(
            "bedwars_lobby_test",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        populate_bedwars_lobby(&world);

        let spawn = world.spawn_location();
        assert!((spawn.x - BEDWARS_LOBBY_SPAWN.0).abs() < 1e-6);
        assert!((spawn.y - BEDWARS_LOBBY_SPAWN.1).abs() < 1e-6);
        assert!((spawn.z - BEDWARS_LOBBY_SPAWN.2).abs() < 1e-6);
        assert!(world.loaded_chunk_count() <= BEDWARS_LOBBY_MAX_CHUNKS);
        assert!(!world.is_chunk_loaded(ChunkPos::new(5, 5)));
        assert!(!world.is_chunk_loaded(ChunkPos::new(-6, -6)));
    }

    #[test]
    fn critic_audit_bedwars_lobby_structure_walkability_sightlines_and_lighting() {
        use std::collections::{HashMap, VecDeque};

        let canvas = build_bedwars_lobby_canvas();
        verify_bedwars_lobby_invariants(&canvas).expect("bedwars_lobby invariants must pass");

        let world = World::new(
            "critic_bedwars_lobby",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Peaceful,
            Dimension::Overworld,
        );
        canvas.flush_to_world(&world);

        // 1. 6-connected component integrity: only the main archipelago, floating Gazebo,
        //    8 floating sky-parkour stepping pads (#2..#9), and 1 floating Gold Vault crystal core!
        let mut visited: HashSet<BlockPos> = HashSet::with_capacity(canvas.blocks.len());
        let mut components: Vec<usize> = Vec::new();
        for &start in canvas.blocks.keys() {
            if !visited.insert(start) {
                continue;
            }
            let mut q = VecDeque::new();
            q.push_back(start);
            let mut count = 0usize;
            while let Some(cur) = q.pop_front() {
                count += 1;
                for (dx, dy, dz) in [
                    (1, 0, 0),
                    (-1, 0, 0),
                    (0, 1, 0),
                    (0, -1, 0),
                    (0, 0, 1),
                    (0, 0, -1),
                ] {
                    let nb = BlockPos::new(cur.x + dx, cur.y + dy, cur.z + dz);
                    if canvas.blocks.contains_key(&nb) && visited.insert(nb) {
                        q.push_back(nb);
                    }
                }
            }
            components.push(count);
        }
        components.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(
            components.len(),
            11,
            "unexpected stray floating components in bedwars_lobby: {components:?}"
        );
        assert!(
            components.iter().all(|&sz| sz >= 7),
            "found stray tiny floating fragments in bedwars_lobby: {components:?}"
        );

        // 2. Zero tree logs or leaves intruding into West Armory or North Shrine Arch piers
        for x in -27i32..=-18 {
            for z in -6i32..=6 {
                for y in 65..=77 {
                    let id = canvas.get(x, y, z).block_id();
                    assert!(
                        !matches!(id, block::LOG | block::LOG2 | block::LEAVES | block::LEAVES2),
                        "tree block id={id} clipped inside West Armory at ({x},{y},{z})"
                    );
                }
            }
        }
        for &sx in &[-1i32, 1] {
            for px in 15i32..=16 {
                for pz in -35i32..=-32 {
                    for y in 68..=78 {
                        let id = canvas.get(sx * px, y, pz).block_id();
                        assert!(
                            !matches!(id, block::LOG | block::LOG2 | block::LEAVES | block::LEAVES2),
                            "tree block id={id} clipped inside North Shrine pier at ({},{y},{pz})",
                            sx * px
                        );
                    }
                }
            }
        }

        // 3. Strict 3D unobstructed sightlines (blocking on ANY non-air block) to all 8 NPCs
        let spawn_eye = (
            BEDWARS_LOBBY_SPAWN.0,
            BEDWARS_LOBBY_SPAWN.1 + 1.62,
            BEDWARS_LOBBY_SPAWN.2,
        );
        for &(id, nx, ny, nz, _) in BEDWARS_LOBBY_NPCS {
            for (tag, target_y) in [("torso", ny + 1.0), ("eye", ny + 1.62), ("label", ny + 2.1)] {
                let dx = nx - spawn_eye.0;
                let dy = target_y - spawn_eye.1;
                let dz = nz - spawn_eye.2;
                let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                let steps = (dist * 12.0).ceil() as i32;
                let target_blk = (nx.floor() as i32, target_y.floor() as i32, nz.floor() as i32);
                for s in 1..steps {
                    let t = f64::from(s) / f64::from(steps);
                    let bx = (spawn_eye.0 + dx * t).floor() as i32;
                    let by = (spawn_eye.1 + dy * t).floor() as i32;
                    let bz = (spawn_eye.2 + dz * t).floor() as i32;
                    if (bx, by, bz) == target_blk {
                        continue;
                    }
                    let st = canvas.get(bx, by, bz);
                    assert!(
                        st.is_air(),
                        "spawn -> {id} ({tag}) sightline obstructed by id={}:{} at ({bx},{by},{bz})",
                        st.block_id(),
                        st.metadata()
                    );
                }
            }
        }

        // 4. Real 3D walkable player BFS (dy <= +1) + exhaustive lighting >= 10 across ALL reachable tiles
        let is_passable = |id: u16| -> bool {
            id == block::AIR
                || matches!(
                    id,
                    block::CARPET
                        | block::RED_FLOWER
                        | block::YELLOW_FLOWER
                        | block::STANDING_SIGN
                        | block::WALL_SIGN
                        | block::STANDING_BANNER
                        | block::WALL_BANNER
                )
        };
        let is_walkable_floor = |st: BlockState| -> bool {
            let id = st.block_id();
            is_full_standable_solid(id)
                || matches!(
                    id,
                    block::QUARTZ_STAIRS
                        | block::STONE_BRICK_STAIRS
                        | block::SANDSTONE_STAIRS
                        | block::OAK_STAIRS
                        | block::BIRCH_STAIRS
                        | block::DARK_OAK_STAIRS
                        | block::STONE_SLAB
                        | block::WOODEN_SLAB
                )
        };

        let start = BlockPos::new(
            BEDWARS_LOBBY_SPAWN.0.floor() as i32,
            BEDWARS_LOBBY_SPAWN.1.floor() as i32,
            BEDWARS_LOBBY_SPAWN.2.floor() as i32,
        );
        let mut reachable: HashMap<BlockPos, usize> = HashMap::new();
        let mut q = VecDeque::new();
        reachable.insert(start, 0);
        q.push_back(start);
        while let Some(cur) = q.pop_front() {
            let dist = reachable[&cur];
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                for dy in -1i32..=1 {
                    let nxt = BlockPos::new(cur.x + dx, cur.y + dy, cur.z + dz);
                    if reachable.contains_key(&nxt) {
                        continue;
                    }
                    if !is_walkable_floor(canvas.get(nxt.x, nxt.y - 1, nxt.z)) {
                        continue;
                    }
                    if !is_passable(canvas.get(nxt.x, nxt.y, nxt.z).block_id())
                        || !is_passable(canvas.get(nxt.x, nxt.y + 1, nxt.z).block_id())
                    {
                        continue;
                    }
                    if dy == 1 && !is_passable(canvas.get(cur.x, cur.y + 2, cur.z).block_id()) {
                        continue;
                    }
                    if dy == -1 && !is_passable(canvas.get(nxt.x, nxt.y + 2, nxt.z).block_id()) {
                        continue;
                    }
                    reachable.insert(nxt, dist + 1);
                    q.push_back(nxt);
                }
            }
        }
        assert!(reachable.len() >= 3000, "too few reachable tiles: {}", reachable.len());

        let assert_reachable = |label: &str, tx: i32, ty: i32, tz: i32, rad: i32| {
            let found = reachable.keys().any(|p| {
                (p.x - tx).abs() <= rad && (p.z - tz).abs() <= rad && (p.y - ty).abs() <= 1
            });
            assert!(found, "bedwars_lobby landmark '{label}' near ({tx},{ty},{tz}) unreachable");
        };
        for &(id, nx, ny, nz, _) in BEDWARS_LOBBY_NPCS {
            assert_reachable(id, nx.floor() as i32, ny.floor() as i32, nz.floor() as i32, 2);
        }
        assert_reachable("North Shrine Terrace", 0, 68, -26, 2);
        assert_reachable("Armory Ender Chest", ARMORY_ENDER_CHEST.x + 1, 65, ARMORY_ENDER_CHEST.z, 1);
        assert_reachable("Armory Team Chest", ARMORY_TEAM_CHEST.x + 1, 65, ARMORY_TEAM_CHEST.z, 1);
        assert_reachable("NW Diamond Island", -34, 67, -34, 4);
        assert_reachable("NE Emerald Island", 34, 67, -34, 4);
        assert_reachable("SW Iron Island", -34, 67, 34, 4);
        assert_reachable("SE Gold Island", 34, 67, 34, 4);
        assert_reachable("Parkour Takeoff", 18, 65, 0, 1);

        // Exhaustive lighting check across ALL 3,200+ reachable tiles!
        for &pos in reachable.keys() {
            let (sky, blk) = world.get_light_levels(pos);
            assert!(
                sky.max(blk) >= 10,
                "bedwars_lobby dark walkable tile at {pos:?}: sky={sky}, blk={blk}"
            );
        }

        // 5. Parkour 3D jump-envelope clearance (zero head-bonk blocks!) + Gazebo deck walkability & light
        let mut route = Vec::with_capacity(1 + BEDWARS_LOBBY_PARKOUR_PADS.len());
        route.push(BEDWARS_LOBBY_PARKOUR_TAKEOFF);
        route.extend_from_slice(&BEDWARS_LOBBY_PARKOUR_PADS);
        for (idx, pair) in route.windows(2).enumerate() {
            let prev = pair[0];
            let next = pair[1];
            assert_eq!(next.y - prev.y, 1, "parkour jump {idx} must climb +1");
            assert!(
                prev.horizontal_edge_gap(next) <= 2.05,
                "parkour jump {idx} edge gap too wide"
            );
            let x0 = prev.min_x.min(next.min_x);
            let x1 = prev.max_x_exclusive().max(next.max_x_exclusive());
            let z0 = prev.min_z.min(next.min_z);
            let z1 = prev.max_z_exclusive().max(next.max_z_exclusive());
            for x in x0..x1 {
                for z in z0..z1 {
                    for y in (next.y + 1)..=(next.y + 4) {
                        assert!(
                            canvas.get(x, y, z).is_air(),
                            "parkour jump {idx} head-bonk obstacle at ({x},{y},{z})"
                        );
                    }
                }
            }
        }
        let gaz_start = BlockPos::new(37, 75, 7);
        let mut gaz_reach: HashSet<BlockPos> = HashSet::new();
        let mut gq = VecDeque::new();
        gaz_reach.insert(gaz_start);
        gq.push_back(gaz_start);
        while let Some(cur) = gq.pop_front() {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nxt = BlockPos::new(cur.x + dx, cur.y, cur.z + dz);
                if gaz_reach.contains(&nxt) {
                    continue;
                }
                if is_walkable_floor(canvas.get(nxt.x, nxt.y - 1, nxt.z))
                    && is_passable(canvas.get(nxt.x, nxt.y, nxt.z).block_id())
                    && is_passable(canvas.get(nxt.x, nxt.y + 1, nxt.z).block_id())
                {
                    gaz_reach.insert(nxt);
                    gq.push_back(nxt);
                }
            }
        }
        assert!(
            gaz_reach.contains(&BlockPos::new(33, 75, 8)),
            "Gold Observation Gazebo beacon deck unreachable from Pad 10"
        );
        for &p in &gaz_reach {
            let (s, b) = world.get_light_levels(p);
            assert!(s.max(b) >= 10, "dark Gazebo tile at {p:?}: sky={s}, blk={b}");
        }
    }

    #[test]
    fn on_disk_bedwars_lobby_mca_round_trip() {
        use crate::anvil::AnvilStorage;
        use std::path::PathBuf;

        let map_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("maps/bedwars_lobby");
        assert!(
            map_dir.join("region").is_dir(),
            "missing generated maps/bedwars_lobby/region directory at {map_dir:?}"
        );

        let world = World::new_readonly(
            "bedwars_lobby_disk_ro",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(&map_dir)),
            Difficulty::Peaceful,
            Dimension::Overworld,
        );
        let prewarmed = world
            .prewarm_existing_chunks()
            .expect("bedwars_lobby .mca prewarm must succeed");
        assert!(
            (20..=BEDWARS_LOBBY_MAX_CHUNKS).contains(&prewarmed),
            "unexpected on-disk bedwars_lobby chunk count: {prewarmed}"
        );
        assert!(!world.is_chunk_loaded(ChunkPos::new(5, 5)));
        assert!(!world.is_chunk_loaded(ChunkPos::new(-6, -6)));

        // Verify exact spawn floor & headroom on disk
        let (sx, sy, sz, _, _) = BEDWARS_LOBBY_SPAWN;
        let sb = BlockPos::new(sx.floor() as i32, sy.floor() as i32, sz.floor() as i32);
        assert!(is_full_standable_solid(
            world.get_block(BlockPos::new(sb.x, sb.y - 1, sb.z)).block_id()
        ));
        for dy in 0..4 {
            assert!(world.get_block(BlockPos::new(sb.x, sb.y + dy, sb.z)).is_air());
        }
        let (s, b) = world.get_light_levels(sb);
        assert!(s.max(b) >= 10, "on-disk spawn tile dark: sky={s}, blk={b}");

        // Verify all 8 NPC pedestals & headroom on disk
        for &(id, nx, ny, nz, _) in BEDWARS_LOBBY_NPCS {
            let bx = nx.floor() as i32;
            let by = ny.floor() as i32;
            let bz = nz.floor() as i32;
            assert!(
                is_full_standable_solid(world.get_block(BlockPos::new(bx, by - 1, bz)).block_id()),
                "on-disk NPC '{id}' pedestal missing solid block"
            );
            for dy in 0..4 {
                assert!(
                    world.get_block(BlockPos::new(bx, by + dy, bz)).is_air(),
                    "on-disk NPC '{id}' headroom blocked at dy={dy}"
                );
            }
        }

        // Verify Armory Ender Chest & all 4 Sky Beacons persisted cleanly
        let ec = world.get_block(ARMORY_ENDER_CHEST);
        assert_eq!(ec.block_id(), block::ENDER_CHEST);
        assert!((2..=5).contains(&ec.metadata()));
        assert!(world
            .get_block(BlockPos::new(
                ARMORY_ENDER_CHEST.x,
                ARMORY_ENDER_CHEST.y + 1,
                ARMORY_ENDER_CHEST.z
            ))
            .is_air());
        for &(bpos, _) in &SKY_BEACONS {
            assert_eq!(world.get_block(bpos).block_id(), block::BEACON);
        }
        // Verify patched (-17, 64, 10) interior walkway tile is solid on disk
        assert!(
            is_full_standable_solid(world.get_block(BlockPos::new(-17, 64, 10)).block_id()),
            "on-disk (-17, 64, 10) must be sealed solid, not a straight-through void hole"
        );
    }

    #[test]
    fn zero_unguarded_interior_1x1_void_holes_in_bedwars_and_duels_lobbies() {
        let bw_canvas = build_bedwars_lobby_canvas();
        assert!(
            is_full_standable_solid(bw_canvas.get(-17, 64, 10).block_id()),
            "bedwars_lobby (-17, 64, 10) must be a solid walkway block"
        );
        let bw_holes = find_unguarded_interior_1x1_void_holes(&bw_canvas);
        assert!(
            bw_holes.is_empty(),
            "bedwars_lobby has unguarded interior 1×1 void holes: {bw_holes:?}"
        );

        let duels_canvas = crate::duels_lobby_builder::build_duels_lobby_canvas();
        let duels_holes = find_unguarded_interior_1x1_void_holes(&duels_canvas);
        assert!(
            duels_holes.is_empty(),
            "duels_lobby has unguarded interior 1×1 void holes: {duels_holes:?}"
        );
    }
}
