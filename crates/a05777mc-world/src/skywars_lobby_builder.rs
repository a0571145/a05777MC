// SPDX-License-Identifier: AGPL-3.0-only
//! Procedural builder for the a05777MC Exclusive SkyWars Lobby (`maps/skywars_lobby`).
//!
//! Clean-room AGPL-3.0-only procedural Minecraft 1.8.9–26.4.1 compatible world builder sculpting an
//! original **Cloudtop Sky Archipelago (云端空岛圣殿)** completely distinct from `bw_lobby`,
//! `bedwars_lobby`, and `duels_lobby`, staying strictly within `|x|, |z| <= 56` (`<= 52` chunks,
//! ~1.6–2.4 MiB RAM) with vibrant Plains sky/foliage (`biome = 1`) and `void_y = 60.5`:
//!
//! - **Central Sanctuary Plaza (`x = -24..=24, z = -22..=22, y = 64`)**: Floating sky sanctuary
//!   with tapered multi-spire stone/andesite/quartz-veined underside (`y = 45..=63`), glowing
//!   cloud-shelf ledges, inlaid quartz/stone-brick/prismarine sunburst promenade, luminous recessed
//!   sea-lantern & glowstone skylight channels, and full perimeter balustrades with zero unguarded
//!   interior 1×1 void holes.
//! - **Open-Air Quartz & Sea-Lantern Sky Gazebo (`z = 10..=16`)**: Dramatic four-pier vaulted
//!   arrival pavilion crowning spawn `(0.5, 65.0, 12.5, yaw = 180.0)` with a ribbed prismarine &
//!   cyan-clay sky dome (`y = 72..=79`) while preserving a 100% unobstructed panoramic sightline
//!   North across the plaza and to all 6 SkyWars Lobby NPCs.
//! - **Grand North NPC Amphitheater, Portal Arch & Relic Overlook (`z = -8..=-24`)**: Elevated
//!   `sw_normal` (`-5.5, 66.0, -9.5`) and `sw_insane` (`6.5, 66.0, -9.5`) mode pedestals backed by
//!   a towering double-ribbed Sky-Portal Arch (`y = 65..=89`), sculpted floating Sky-Sword crest
//!   (`y = 84..=97`), and walk-through North Sky-Overlook housing an Active Sky Beacon & Relic Chests.
//! - **Three Themed Side Alcoves + South Return Gateway**:
//!   - West-North **Kit Armory Alcove** behind `sw_kits` (`-11.5, 66.0, -4.5`) with Anvil, Crafting
//!     Table, Forge Chest, and Bookshelves.
//!   - East-North **Perk Shrine Alcove** behind `sw_perks` (`12.5, 66.0, -4.5`) with Enchanting
//!     Table, Brewing Stand, Ender Chest, and Bookshelves.
//!   - West-South **Replay Observatory** behind `sw_replays` (`-11.5, 66.0, 4.5`) with Celestial
//!     Telescope Arch, Ender Chest, Jukebox, and Chronicle Shelves.
//!   - **South Return Gateway Arch (`z = 22`)** behind `goto_main` (`0.5, 65.0, 20.5`) with
//!     shimmering cyan stained-glass portal screen and flanking sky banners.
//! - **Four Orbiting Mini Floating SkyWars Theme Islets (`r ≈ 32..34`)**: NW Mini Forest Island,
//!   NE Mini Ice Spire, SW Mini Sakura Shrine, and SE Mini Sandstone Oasis — each with a tapered
//!   floating crag underside, signature landmark, and decorative SkyWars Loot Chest.
//! - **East Wing Sky-Parkour Course & Cloudtop Sky-Crown Summit (`x = 22..=38, y = 64..=74`)**:
//!   10 crisp vanilla-reachable floating stepping pads (`dy = +1`, edge gap `1.0..=2.0`) curving
//!   around the East wing up to a floating **Sky-Crown Observation Sanctuary (`y = 74`)** with a
//!   second Active Gold Sky Beacon and panoramic archipelago views.
//! - **Billowing Luminous Cloud Clusters (`y = 50..=59` & high sky wisps `y = 80..=84`)**: Sculpted
//!   6-connected white wool, snow, and tinted white/light-blue glass clouds softly lit from within.

use crate::anvil::{AnvilError, AnvilStorage};
use crate::block;
use crate::chunk::ChunkBlockEntity;
use crate::generator::EmptyGenerator;
use crate::original_maps::primitives::{
    biome, build_leafy_tree, build_pine_tree, build_stone_lantern, coord_hash, facing_meta_2_5,
    is_full_standable_solid, organic_noise, rot_0_15_for_dir, sculpt_round_island, stair_meta,
    MapCanvas, StrataPalette,
};
use crate::World;
use a05777mc_nbt::{NbtCompound, NbtTag};
use a05777mc_types::{BlockPos, BlockState, ChunkPos, Difficulty, Dimension, Direction, Location};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

/// Main sanctuary plaza deck Y coordinate (players walk at `y = 65.0`).
pub const SKYWARS_LOBBY_DECK_Y: i32 = 64;

/// Recommended void teleport threshold for `maps/skywars_lobby` (4.5 blocks below the `y = 64`
/// deck and strictly above every decorative lower-cloud top at `y <= 59` -> zero stranding traps!).
pub const SKYWARS_LOBBY_VOID_Y: f64 = 60.5;

/// Strict horizontal footprint boundary (`|x|, |z| <= 56`).
pub const SKYWARS_LOBBY_MAX_ABS_XZ: i32 = 56;

/// Strict maximum chunk budget (`<= 52` chunks, keeping RAM ~1.6–2.4 MiB).
pub const SKYWARS_LOBBY_MAX_CHUNKS: usize = 52;

/// Exact player spawn `(x, y, z, yaw, pitch)` beneath the open-air Quartz & Sea-Lantern Sky
/// Gazebo facing straight North (`-Z`) toward the SkyWars NPC Amphitheater and Grand Portal Arch.
pub const SKYWARS_LOBBY_SPAWN: (f64, f64, f64, f32, f32) = (0.5, 65.0, 12.5, 180.0, 0.0);

/// Exact `(id, x, y, z, yaw)` specifications for all 6 SkyWars Lobby NPCs — exported so
/// `config/lobby.toml` matches world geometry to the exact decimal.
pub const SKYWARS_LOBBY_NPC_SPOTS: &[(&str, f64, f64, f64, f32)] = &[
    ("sw_normal", -5.5, 66.0, -9.5, -20.0),
    ("sw_insane", 6.5, 66.0, -9.5, 20.0),
    ("sw_kits", -11.5, 66.0, -4.5, -55.0),
    ("sw_perks", 12.5, 66.0, -4.5, 55.0),
    ("sw_replays", -11.5, 66.0, 4.5, -70.0),
    ("goto_main", 0.5, 65.0, 20.5, 180.0),
];

/// Alias matching `BEDWARS_LOBBY_NPCS` / `DUELS_LOBBY_NPCS` naming conventions.
pub const SKYWARS_LOBBY_NPCS: &[(&str, f64, f64, f64, f32)] = SKYWARS_LOBBY_NPC_SPOTS;

/// Quantitative summary returned by [`build_skywars_lobby_world`] after validating and writing
/// `maps/skywars_lobby` `.mca` region files to disk.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SkywarsLobbyBuildStats {
    pub chunk_count: usize,
    pub total_blocks: usize,
    pub unique_block_ids: usize,
    pub tile_entities: usize,
    pub min_y: i32,
    pub max_y: i32,
}

/// Geometric specification of a single floating stepping pad in the East Wing Sky-Parkour course.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SkywarsParkourPad {
    pub min_x: i32,
    pub y: i32,
    pub min_z: i32,
    pub size_x: i32,
    pub size_z: i32,
    pub block_id: u16,
    pub metadata: u8,
}

impl SkywarsParkourPad {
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

/// Launch platform connecting the East Promenade to Pad 1 of the East Wing Sky-Parkour course.
pub const SKYWARS_LOBBY_PARKOUR_TAKEOFF: SkywarsParkourPad = SkywarsParkourPad {
    min_x: 22,
    y: 64,
    min_z: 3,
    size_x: 2,
    size_z: 2,
    block_id: block::QUARTZ_BLOCK,
    metadata: 1,
};

/// Ordered 10-step East Wing Sky-Parkour course (`y = 65..=74`), where every consecutive jump has
/// strictly `dy = +1` and horizontal edge gap in `1.00..=2.00` blocks (`<= 3.5`), curving around
/// the East wing up to the floating **Cloudtop Sky-Crown Summit Sanctuary** (`y = 74`).
pub const SKYWARS_LOBBY_PARKOUR_PADS: [SkywarsParkourPad; 10] = [
    // Step 1 (y = 65): Δy = +1, gap = (1, 0), edge_gap = 1.00
    SkywarsParkourPad {
        min_x: 25,
        y: 65,
        min_z: 5,
        size_x: 2,
        size_z: 2,
        block_id: block::QUARTZ_BLOCK,
        metadata: 0,
    },
    // Step 2 (y = 66): Δy = +1, gap = (1, 0), edge_gap = 1.00
    SkywarsParkourPad {
        min_x: 28,
        y: 66,
        min_z: 7,
        size_x: 2,
        size_z: 2,
        block_id: block::PRISMARINE,
        metadata: 1,
    },
    // Step 3 (y = 67): Δy = +1, gap = (2, 0), edge_gap = 2.00
    SkywarsParkourPad {
        min_x: 32,
        y: 67,
        min_z: 7,
        size_x: 2,
        size_z: 2,
        block_id: block::SEA_LANTERN,
        metadata: 0,
    },
    // Step 4 (y = 68): Δy = +1, gap = (1, 1), edge_gap = 1.41
    SkywarsParkourPad {
        min_x: 35,
        y: 68,
        min_z: 4,
        size_x: 2,
        size_z: 2,
        block_id: block::WOOL,
        metadata: 0,
    },
    // Step 5 (y = 69): Δy = +1, gap = (0, 2), edge_gap = 2.00
    SkywarsParkourPad {
        min_x: 37,
        y: 69,
        min_z: 0,
        size_x: 2,
        size_z: 2,
        block_id: block::DIAMOND_BLOCK,
        metadata: 0,
    },
    // Step 6 (y = 70): Δy = +1, gap = (0, 2), edge_gap = 2.00
    SkywarsParkourPad {
        min_x: 37,
        y: 70,
        min_z: -4,
        size_x: 2,
        size_z: 2,
        block_id: block::STAINED_HARDENED_CLAY,
        metadata: 9,
    },
    // Step 7 (y = 71): Δy = +1, gap = (0, 2), edge_gap = 2.00
    SkywarsParkourPad {
        min_x: 35,
        y: 71,
        min_z: -8,
        size_x: 2,
        size_z: 2,
        block_id: block::SEA_LANTERN,
        metadata: 0,
    },
    // Step 8 (y = 72): Δy = +1, gap = (1, 1), edge_gap = 1.41
    SkywarsParkourPad {
        min_x: 32,
        y: 72,
        min_z: -11,
        size_x: 2,
        size_z: 2,
        block_id: block::EMERALD_BLOCK,
        metadata: 0,
    },
    // Step 9 (y = 73): Δy = +1, gap = (2, 0), edge_gap = 2.00
    SkywarsParkourPad {
        min_x: 28,
        y: 73,
        min_z: -11,
        size_x: 2,
        size_z: 2,
        block_id: block::GOLD_BLOCK,
        metadata: 0,
    },
    // Step 10 (y = 74): 3×3 North Landing Balcony of the Floating Sky-Crown Summit!
    // Δy = +1, gap = (0, 2), edge_gap = 2.00
    SkywarsParkourPad {
        min_x: 28,
        y: 74,
        min_z: -7,
        size_x: 3,
        size_z: 3,
        block_id: block::GOLD_BLOCK,
        metadata: 0,
    },
];

/// Elevated SkyWars NPC pedestal themes: `(block_x, block_z, top_block_id, top_meta, carpet_meta)`.
const ELEVATED_NPC_THEMES: [(i32, i32, u16, u8, u8); 5] = [
    (-6, -10, block::EMERALD_BLOCK, 0, 5), // sw_normal (emerald / lime)
    (6, -10, block::DIAMOND_BLOCK, 0, 14), // sw_insane (diamond / crimson)
    (-12, -5, block::IRON_BLOCK, 0, 3),    // sw_kits (iron / light blue)
    (12, -5, block::GOLD_BLOCK, 0, 4),     // sw_perks (gold / yellow)
    (-12, 4, block::LAPIS_BLOCK, 0, 9),    // sw_replays (lapis / cyan)
];

/// Center of the floating Cloudtop Sky-Crown Summit island reached via Parkour Pad 10 (`y = 74`).
const PARKOUR_SUMMIT_CENTER: (i32, i32, i32) = (30, 74, -2);

/// Key interactive workstation coordinates inside the three themed alcove pavilions.
const KITS_ANVIL: BlockPos = BlockPos::new(-19, 65, -7);
const KITS_CRAFTING: BlockPos = BlockPos::new(-19, 65, -3);
const KITS_CHEST: BlockPos = BlockPos::new(-19, 65, -5);
const PERKS_ENCHANT_TABLE: BlockPos = BlockPos::new(19, 65, -5);
const PERKS_ENDER_CHEST: BlockPos = BlockPos::new(19, 65, -3);
const PERKS_BREWING_STAND: BlockPos = BlockPos::new(19, 66, -7);
const REPLAY_ENDER_CHEST: BlockPos = BlockPos::new(-19, 65, 4);
const REPLAY_JUKEBOX: BlockPos = BlockPos::new(-19, 65, 6);

/// Active Sky Beacons `(beacon_pos, tint_glass_meta)` verified for 3×3 mineral pyramid & clear beam.
const SKY_BEACONS: [(BlockPos, u8); 2] = [
    (BlockPos::new(0, 66, -21), 3),  // North Sky-Overlook Victory Beacon (light blue)
    (BlockPos::new(30, 75, -2), 4),  // East Parkour Sky-Crown Summit Beacon (gold)
];

/// Centers `(cx, deck_y, cz)` of the 4 orbiting mini themed SkyWars floating islets (`r ≈ 32..34`).
const ORBIT_FOREST_ISLET: (i32, i32, i32) = (-24, 68, -23);
const ORBIT_ICE_ISLET: (i32, i32, i32) = (24, 69, -23);
const ORBIT_SAKURA_ISLET: (i32, i32, i32) = (-24, 68, 22);
const ORBIT_OASIS_ISLET: (i32, i32, i32) = (24, 68, 22);

/// Palette of strictly 1.8.9–26.4.1 compatible vanilla block states (`id <= 197`, `meta <= 15`).
#[derive(Copy, Clone)]
struct SkyPalette {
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
    cobble_wall: BlockState,
    quartz: BlockState,
    quartz_chiseled: BlockState,
    quartz_pillar_y: BlockState,
    quartz_slab: BlockState,
    quartz_slab_top: BlockState,
    sb_slab: BlockState,
    sandstone: BlockState,
    sandstone_chiseled: BlockState,
    sandstone_smooth: BlockState,
    sandstone_slab: BlockState,
    red_sandstone: BlockState,
    red_sandstone_smooth: BlockState,
    sand: BlockState,
    prism_brick: BlockState,
    prism_dark: BlockState,
    sea_lantern: BlockState,
    glowstone: BlockState,
    beacon: BlockState,
    iron: BlockState,
    gold: BlockState,
    diamond: BlockState,
    emerald: BlockState,
    lapis: BlockState,
    obsidian: BlockState,
    iron_bars: BlockState,
    snow_block: BlockState,
    packed_ice: BlockState,
    clay_lb: BlockState,
    clay_cyan: BlockState,
    clay_blue: BlockState,
    wool_white: BlockState,
    glass_white: BlockState,
    glass_lb: BlockState,
    glass_cyan: BlockState,
    glass_yellow: BlockState,
    pane_cyan: BlockState,
    pane_lb: BlockState,
    oak_log: BlockState,
    birch_log: BlockState,
    oak_planks: BlockState,
    spruce_fence: BlockState,
    birch_fence: BlockState,
    oak_leaves: BlockState,
    birch_leaves: BlockState,
    jungle_leaves: BlockState,
    dark_oak_leaves: BlockState,
    bookshelf: BlockState,
    enchant_table: BlockState,
    brewing_stand: BlockState,
    anvil: BlockState,
    crafting_table: BlockState,
    jukebox: BlockState,
    red_flower: BlockState,
    blue_orchid: BlockState,
    white_tulip: BlockState,
    yellow_flower: BlockState,
    carpet_white: BlockState,
    carpet_lb: BlockState,
    carpet_cyan: BlockState,
    carpet_pink: BlockState,
}

impl SkyPalette {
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
            cobble_wall: BlockState::new(block::COBBLESTONE_WALL, 0),
            quartz: BlockState::new(block::QUARTZ_BLOCK, 0),
            quartz_chiseled: BlockState::new(block::QUARTZ_BLOCK, 1),
            quartz_pillar_y: BlockState::new(block::QUARTZ_BLOCK, 2),
            quartz_slab: BlockState::new(block::STONE_SLAB, 7),
            quartz_slab_top: BlockState::new(block::STONE_SLAB, 7 | 8),
            sb_slab: BlockState::new(block::STONE_SLAB, 5),
            sandstone: BlockState::new(block::SANDSTONE, 0),
            sandstone_chiseled: BlockState::new(block::SANDSTONE, 1),
            sandstone_smooth: BlockState::new(block::SANDSTONE, 2),
            sandstone_slab: BlockState::new(block::STONE_SLAB, 1),
            red_sandstone: BlockState::new(block::RED_SANDSTONE, 0),
            red_sandstone_smooth: BlockState::new(block::RED_SANDSTONE, 2),
            sand: BlockState::new(block::SAND, 0),
            prism_brick: BlockState::new(block::PRISMARINE, 1),
            prism_dark: BlockState::new(block::PRISMARINE, 2),
            sea_lantern: BlockState::new(block::SEA_LANTERN, 0),
            glowstone: BlockState::new(block::GLOWSTONE, 0),
            beacon: BlockState::new(block::BEACON, 0),
            iron: BlockState::new(block::IRON_BLOCK, 0),
            gold: BlockState::new(block::GOLD_BLOCK, 0),
            diamond: BlockState::new(block::DIAMOND_BLOCK, 0),
            emerald: BlockState::new(block::EMERALD_BLOCK, 0),
            lapis: BlockState::new(block::LAPIS_BLOCK, 0),
            obsidian: BlockState::new(block::OBSIDIAN, 0),
            iron_bars: BlockState::new(block::IRON_BARS, 0),
            snow_block: BlockState::new(block::SNOW_BLOCK, 0),
            packed_ice: BlockState::new(block::PACKED_ICE, 0),
            clay_lb: BlockState::new(block::STAINED_HARDENED_CLAY, 3),
            clay_cyan: BlockState::new(block::STAINED_HARDENED_CLAY, 9),
            clay_blue: BlockState::new(block::STAINED_HARDENED_CLAY, 11),
            wool_white: BlockState::new(block::WOOL, 0),
            glass_white: BlockState::new(block::STAINED_GLASS, 0),
            glass_lb: BlockState::new(block::STAINED_GLASS, 3),
            glass_cyan: BlockState::new(block::STAINED_GLASS, 9),
            glass_yellow: BlockState::new(block::STAINED_GLASS, 4),
            pane_cyan: BlockState::new(block::STAINED_GLASS_PANE, 9),
            pane_lb: BlockState::new(block::STAINED_GLASS_PANE, 3),
            oak_log: BlockState::new(block::LOG, 0),
            birch_log: BlockState::new(block::LOG, 2),
            oak_planks: BlockState::new(block::PLANKS, 0),
            spruce_fence: BlockState::new(block::SPRUCE_FENCE, 0),
            birch_fence: BlockState::new(block::BIRCH_FENCE, 0),
            // Strictly set | 4 no-decay bit on EVERY leaf block!
            oak_leaves: BlockState::new(block::LEAVES, 4),
            birch_leaves: BlockState::new(block::LEAVES, 6),
            jungle_leaves: BlockState::new(block::LEAVES, 7),
            dark_oak_leaves: BlockState::new(block::LEAVES2, 5),
            bookshelf: BlockState::new(block::BOOKSHELF, 0),
            enchant_table: BlockState::new(block::ENCHANTING_TABLE, 0),
            brewing_stand: BlockState::new(block::BREWING_STAND, 0),
            anvil: BlockState::new(block::ANVIL, 0),
            crafting_table: BlockState::new(block::CRAFTING_TABLE, 0),
            jukebox: BlockState::new(block::JUKEBOX, 0),
            red_flower: BlockState::new(block::RED_FLOWER, 0),
            blue_orchid: BlockState::new(block::RED_FLOWER, 1),
            white_tulip: BlockState::new(block::RED_FLOWER, 6),
            yellow_flower: BlockState::new(block::YELLOW_FLOWER, 0),
            carpet_white: BlockState::new(block::CARPET, 0),
            carpet_lb: BlockState::new(block::CARPET, 3),
            carpet_cyan: BlockState::new(block::CARPET, 9),
            carpet_pink: BlockState::new(block::CARPET, 6),
        }
    }

    const fn sky_strata(&self, sub_surface: BlockState, accent: BlockState) -> StrataPalette {
        StrataPalette {
            sub_surface,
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

/// Evaluates a tapered stalactite keel cone centered at `(cx, cz)`.
#[inline]
fn crag_cone(x: i32, z: i32, cx: f64, cz: f64, radius: f64, depth: f64) -> f64 {
    let d = (f64::from(x) - cx).hypot(f64::from(z) - cz);
    if d >= radius {
        0.0
    } else {
        depth * (1.0 - d / radius).powf(1.45)
    }
}

/// Places a recessed skylight floor grate (`light` at `y - 1`, `glass` at `y`) that stays 100%
/// flat full-cube standable while shining bright light straight up to `y + 1`.
#[inline]
fn set_recessed_light(
    canvas: &mut MapCanvas,
    x: i32,
    y: i32,
    z: i32,
    light: BlockState,
    glass: BlockState,
) {
    canvas.set(x, y - 1, z, light);
    canvas.set(x, y, z, glass);
}

/// Builds a 6-connected ribbed classical dome seated cleanly on a ring beam at `base_y`.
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

/// Builds a 6-connected tapered crystal/ice spire advancing along `(vx, vy, vz)` from `(ox, oy, oz)`.
#[allow(clippy::too_many_arguments)]
fn build_connected_spire(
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
        if !(43..=118).contains(&cy) {
            break;
        }
        let mat = if step <= 2 {
            core
        } else if step % 2 == 0 {
            inner
        } else {
            outer
        };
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
        if step <= 2 {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                canvas.set_if_air(cx + dx, cy, cz + dz, outer);
            }
        }
        prev = (cx, cy, cz);
    }
}

/// Places a 1.8.9 Wall Banner (`177`) with authentic `Banner` TileEntity NBT.
/// Guarantees solid opaque masonry backing opposite `facing` and open air directly below.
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
    let back_id = canvas.get_pos(backing_pos).block_id();
    if !block::is_solid(back_id) || block::is_transparent(back_id) {
        canvas.set_pos(backing_pos, BlockState::new(block::QUARTZ_BLOCK, 0));
    }
    canvas.set(pos.x, pos.y - 1, pos.z, BlockState::AIR);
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

/// Safely places a standing banner (`176`) with solid full-cube floor support and clear air above.
fn place_safe_standing_banner(
    canvas: &mut MapCanvas,
    pos: BlockPos,
    facing: Direction,
    wool_meta: u8,
    patterns: &[(&str, u8)],
) {
    if !is_full_standable_solid(canvas.get(pos.x, pos.y - 1, pos.z).block_id()) {
        canvas.set(pos.x, pos.y - 1, pos.z, BlockState::new(block::QUARTZ_BLOCK, 1));
    }
    canvas.set(pos.x, pos.y + 1, pos.z, BlockState::AIR);
    canvas.place_standing_banner(pos, rot_0_15_for_dir(facing), wool_meta, patterns);
}

/// Safely places a wall sign (`68`) ensuring its backing block opposite `facing` is full-cube solid.
fn place_safe_wall_sign(
    canvas: &mut MapCanvas,
    pos: BlockPos,
    facing: Direction,
    lines: [&str; 4],
) {
    let horiz = match facing {
        Direction::North | Direction::South | Direction::East | Direction::West => facing,
        _ => Direction::South,
    };
    let backing_pos = pos.offset(horiz.opposite());
    if !is_full_standable_solid(canvas.get_pos(backing_pos).block_id()) {
        canvas.set_pos(backing_pos, BlockState::new(block::QUARTZ_BLOCK, 0));
    }
    canvas.place_wall_sign(pos, horiz, lines);
}

/// Builds the complete deterministic `skywars_lobby` [`MapCanvas`] in memory.
pub fn build_skywars_lobby_canvas() -> MapCanvas {
    let p = SkyPalette::new();
    let mut canvas = MapCanvas::new(biome::PLAINS);

    // Pass 1: Central Cloudtop Sanctuary Island (`x = -24..=24, z = -22..=22`) & tapered undersides
    sculpt_central_sanctuary_island(&mut canvas, &p);

    // Pass 2: Sunburst Promenade, Open-Air Quartz & Sea-Lantern Spawn Sky Gazebo & South Return Arch
    build_promenade_gazebo_and_return_arch(&mut canvas, &p);

    // Pass 3: Grand North NPC Amphitheater (`sw_normal`, `sw_insane`), Portal Arch & Sky Overlook
    build_north_amphitheater_and_portal_arch(&mut canvas, &p);

    // Pass 4: Three Themed Side Alcoves — Kit Armory (`sw_kits`), Perk Shrine (`sw_perks`),
    //         and Replay Observatory (`sw_replays`)
    build_side_npc_alcoves(&mut canvas, &p);

    // Pass 5: Four Orbiting Mini Floating SkyWars Theme Islets (NW Forest, NE Ice, SW Sakura, SE Oasis)
    build_orbiting_theme_islets(&mut canvas, &p);

    // Pass 6: East Wing Sky-Parkour Course (10 crisp jumps) & Floating Sky-Crown Summit Sanctuary
    build_east_sky_parkour_and_summit(&mut canvas, &p);

    // Pass 7: Luminous Floating Cloud Clusters (below deck & high perimeter sky-wisps)
    build_floating_cloud_clusters(&mut canvas, &p);

    // Pass 8: Perimeter Balustrades, Compact Sky-Garden Trees, Lantern Posts, Wildflowers & Pinhole Seal
    decorate_balustrades_trees_and_lighting(&mut canvas, &p);
    seal_interior_void_pinholes(&mut canvas, &p);

    // Pass 9: Authoritative Final Stamp of Spawn, all 6 NPCs, Workstations, Parkour & Sky Beacons
    stamp_authoritative_invariants(&mut canvas, &p);

    canvas
}

/// Populates `world` with the exclusive Cloudtop Sky Archipelago SkyWars Lobby (`maps/skywars_lobby`),
/// verifying every structural, sightline, void-hole, chunk-budget, and lighting invariant before flush.
pub fn populate_skywars_lobby(world: &World) {
    let canvas = build_skywars_lobby_canvas();
    if let Err(err) = verify_skywars_lobby_invariants(&canvas) {
        panic!("skywars_lobby invariant check failed: {err}");
    }
    canvas.flush_to_world(world);
    let (sx, sy, sz, yaw, pitch) = SKYWARS_LOBBY_SPAWN;
    world.set_spawn_location(Location::new(sx, sy, sz, yaw, pitch, true));
}

/// Builds, verifies, and persists the complete `maps/skywars_lobby` Anvil `.mca` world into
/// `out_dir`, clearing stale region files first and returning quantitative [`SkywarsLobbyBuildStats`].
pub fn build_skywars_lobby_world(
    out_dir: impl AsRef<Path>,
) -> Result<SkywarsLobbyBuildStats, AnvilError> {
    let out_dir = out_dir.as_ref();
    let canvas = build_skywars_lobby_canvas();
    if let Err(err) = verify_skywars_lobby_invariants(&canvas) {
        return Err(AnvilError::CorruptRegion(format!(
            "skywars_lobby invariant check failed: {err}"
        )));
    }

    let region_dir = out_dir.join("region");
    if region_dir.exists() {
        for entry in std::fs::read_dir(&region_dir)? {
            let entry = entry?;
            if entry.path().extension().and_then(|e| e.to_str()) == Some("mca") {
                std::fs::remove_file(entry.path())?;
            }
        }
    }

    let storage = AnvilStorage::new(out_dir);
    let world = World::new(
        "skywars_lobby",
        Arc::new(EmptyGenerator::new()),
        Some(storage),
        Difficulty::Peaceful,
        Dimension::Overworld,
    );
    canvas.flush_to_world(&world);
    let (sx, sy, sz, yaw, pitch) = SKYWARS_LOBBY_SPAWN;
    world.set_spawn_location(Location::new(sx, sy, sz, yaw, pitch, true));
    let chunk_count = world.save_all_dirty()?;

    let (min_y, max_y) = canvas.y_bounds();
    Ok(SkywarsLobbyBuildStats {
        chunk_count,
        total_blocks: canvas.blocks.len(),
        unique_block_ids: canvas.unique_block_ids().len(),
        tile_entities: canvas.block_entities.len(),
        min_y,
        max_y,
    })
}

// ============================================================================
// PASS 1: CENTRAL CLOUDTOP SANCTUARY ISLAND & TAPERED UNDERSIDES
// ============================================================================

/// Smooth multi-lobe elevation field (`> 0` inside the Central Sanctuary Island footprint).
fn central_sanctuary_field(x: i32, z: i32) -> f64 {
    let fx = f64::from(x);
    let fz = f64::from(z);

    // Broad central plaza sanctuary covering x ∈ [-23..=23], z ∈ [-20..=20]
    let core = 1.0 - ((fx / 22.8).powi(2) + (fz / 20.6).powi(2)).sqrt();
    // North Sky-Overlook terrace extending behind the Grand Portal Arch to z = -24
    let north_overlook = 1.0 - ((fx / 12.2).powi(2) + ((fz + 17.5) / 7.2).powi(2)).sqrt();
    // South Return Gateway promontory extending past goto_main (z = 20) to z = 23
    let south_gate = 1.0 - ((fx / 9.2).powi(2) + ((fz - 17.5) / 6.2).powi(2)).sqrt();
    // West Kit Armory & Replay Observatory wing
    let west_wing = 1.0 - (((fx + 17.5) / 6.8).powi(2) + (fz / 12.5).powi(2)).sqrt();
    // East Perk Shrine & Parkour launch wing
    let east_wing = 1.0 - (((fx - 17.5) / 6.8).powi(2) + (fz / 12.5).powi(2)).sqrt();

    let base = core
        .max(north_overlook)
        .max(south_gate)
        .max(west_wing)
        .max(east_wing);

    let dist = fx.hypot(fz);
    let noise_amp = ((dist - 15.0) / 14.0).clamp(0.0, 1.0) * 0.042;
    let angle = fz.atan2(fx);
    let scallop = (angle * 8.0).sin() * 0.35 + organic_noise(x, z, 313) * 0.65;
    base + scallop * noise_amp
}

fn sculpt_central_sanctuary_island(canvas: &mut MapCanvas, p: &SkyPalette) {
    let deck_y = SKYWARS_LOBBY_DECK_Y;
    const MIN_X: i32 = -25;
    const MAX_X: i32 = 25;
    const MIN_Z: i32 = -25;
    const MAX_Z: i32 = 24;
    const WIDTH: usize = (MAX_X - MIN_X + 1) as usize;
    const DEPTH: usize = (MAX_Z - MIN_Z + 1) as usize;

    // Precompute boolean island footprint mask & iteratively seal any 1×1 interior pinholes
    let mut filled = vec![false; WIDTH * DEPTH];
    for x in MIN_X..=MAX_X {
        for z in MIN_Z..=MAX_Z {
            if central_sanctuary_field(x, z) > 0.0 {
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
            // Trim East-wing cliff overhang past the launch gateposts (`x >= 22, z = 2..=5`) so
            // ONLY the clean `Takeoff` pad (`x = 22..=23, z = 3..=4`) projects into the sky with
            // zero raw cliff tiles at `x = 24, z = 2..=4` and zero corner shortcut to Parkour Pad 1.
            if x >= 22 && (2..=5).contains(&z) {
                continue;
            }
            let raw_field = central_sanctuary_field(x, z);
            let field = if raw_field > 0.0 { raw_field } else { 0.06 };

            let h = coord_hash(x, deck_y, z, 521);
            let top = if field < 0.055 {
                if h.is_multiple_of(3) {
                    p.stone_brick
                } else if h.is_multiple_of(2) {
                    p.pol_diorite
                } else {
                    p.andesite
                }
            } else {
                p.grass
            };
            canvas.set(x, deck_y, z, top);

            // Multi-spire sculpted sky-crag underside descending to y = 45..=62 (well above void_y = 40!)
            let edge_t = (field * 4.0).clamp(0.0, 1.0);
            let keel = crag_cone(x, z, 0.0, 0.0, 22.0, 18.0)
                .max(crag_cone(x, z, 0.0, -16.0, 12.0, 14.5))
                .max(crag_cone(x, z, 0.0, 15.0, 10.0, 13.5))
                .max(crag_cone(x, z, -17.0, 0.0, 10.0, 12.5))
                .max(crag_cone(x, z, 17.0, 0.0, 10.0, 12.5));

            let ripple = organic_noise(x, z, 401) * 2.0 + organic_noise(x * 2, z * 2, 617) * 0.9;
            let stalactite = if edge_t > 0.35 && coord_hash(x / 2, 0, z / 2, 811).is_multiple_of(7)
            {
                2.6
            } else {
                0.0
            };

            let depth = ((keel * edge_t.powf(0.55)) + edge_t * 2.4 + ripple * edge_t + stalactite)
                .round()
                .clamp(2.0, 19.0) as i32;

            for dy in 1..=depth {
                let y = deck_y - dy;
                if y < 45 {
                    break;
                }
                let vh = coord_hash(x, y, z, 709);
                let band = (y + (organic_noise(x, z, 271) * 2.0).round() as i32).rem_euclid(5);
                let glow_vein = dy >= 5 && dy < depth && vh.is_multiple_of(49);

                let mat = if dy == 1 {
                    if field < 0.065 {
                        p.stone_brick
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
                } else if glow_vein {
                    if vh.is_multiple_of(98) {
                        p.sea_lantern
                    } else {
                        p.glass_lb
                    }
                } else if band == 0 {
                    p.andesite
                } else if band == 2 && vh.is_multiple_of(5) {
                    p.pol_diorite
                } else if band == 3 {
                    if vh.is_multiple_of(3) {
                        p.mossy_cobble
                    } else {
                        p.cobble
                    }
                } else {
                    p.stone
                };
                canvas.set(x, y, z, mat);
            }
        }
    }

    // Glowing sky-crystal spires rooted cleanly into the underside keels (6-connected!)
    for &(gx, gz, vx, vy, vz, len) in &[
        (0, 0, 0.0, -1.0, 0.0, 4i32),
        (-12, -10, -0.35, -0.88, -0.28, 4),
        (12, -10, 0.35, -0.88, -0.28, 4),
        (-11, 10, -0.35, -0.88, 0.28, 4),
        (11, 10, 0.35, -0.88, 0.28, 4),
    ] {
        let mut root_y = deck_y - 2;
        for y in (45..=deck_y).rev() {
            if block::is_solid(canvas.get(gx, y, gz).block_id()) {
                root_y = y;
            }
        }
        build_connected_spire(
            canvas,
            gx,
            root_y + 1,
            gz,
            vx,
            vy,
            vz,
            len,
            p.glass_lb,
            p.glass_cyan,
            p.sea_lantern,
        );
    }

    // Hanging iron-bar sky-lantern chains suspended beneath solid underside ledges
    for &(cx, cz, len) in &[
        (-14, -14, 4),
        (14, -14, 4),
        (-14, 14, 4),
        (14, 14, 4),
        (0, -21, 4),
        (0, 21, 4),
    ] {
        let mut bottom_y = deck_y;
        for y in (45..=deck_y).rev() {
            if block::is_solid(canvas.get(cx, y, cz).block_id()) {
                bottom_y = y;
            }
        }
        if bottom_y < deck_y - 2 {
            for dy in 1..=len {
                let py = bottom_y - dy;
                if py >= 44 {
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
// PASS 2: SUNBURST PROMENADE, SPAWN SKY GAZEBO & SOUTH RETURN GATEWAY ARCH
// ============================================================================

fn build_promenade_gazebo_and_return_arch(canvas: &mut MapCanvas, p: &SkyPalette) {
    let deck_y = SKYWARS_LOBBY_DECK_Y;

    // --- 2A. Terraced Stone-Brick / Quartz / Prismarine Sunburst Sanctuary Plaza (r <= 18.5) ---
    for x in -20i32..=20 {
        for z in -16i32..=18 {
            let dist = f64::from(x * x + z * z).sqrt();
            let on_ns_axis = x.abs() <= 2 && (-16..=20).contains(&z);
            let on_ew_axis = z.abs() <= 2 && (-19..=20).contains(&x);
            if dist > 18.2 && !on_ns_axis && !on_ew_axis {
                continue;
            }
            let ax = x.abs();
            let az = z.abs();
            let on_diag = (ax - az).abs() <= 1 && dist <= 14.8;

            let floor_mat = if dist <= 2.3 {
                // Central Sky-Compass Medallion at (0, 64, 0)
                if x == 0 && z == 0 {
                    p.sea_lantern
                } else if ax == 1 && az == 1 {
                    p.gold
                } else {
                    p.quartz_chiseled
                }
            } else if (4.4..=5.4).contains(&dist) {
                if ax <= 1 || az <= 1 || on_diag {
                    p.sea_lantern
                } else {
                    p.clay_cyan
                }
            } else if (9.8..=10.9).contains(&dist) {
                if (x + z).rem_euclid(3) == 0 {
                    p.sea_lantern
                } else if (x + z).rem_euclid(2) == 0 {
                    p.prism_brick
                } else {
                    p.quartz_chiseled
                }
            } else if (15.5..=17.4).contains(&dist) && !on_ns_axis && !on_ew_axis {
                if (x + z).rem_euclid(4) == 0 {
                    p.sea_lantern
                } else if dist > 16.5 {
                    p.prism_dark
                } else {
                    p.quartz
                }
            } else if on_ns_axis {
                if x == 0 {
                    if z.rem_euclid(4) == 0 {
                        p.sea_lantern
                    } else {
                        p.clay_lb
                    }
                } else if ax == 1 {
                    p.quartz
                } else {
                    p.prism_brick
                }
            } else if on_ew_axis {
                if z == 0 {
                    if x.rem_euclid(4) == 0 {
                        p.sea_lantern
                    } else {
                        p.clay_lb
                    }
                } else if az == 1 {
                    p.quartz
                } else {
                    p.prism_brick
                }
            } else if on_diag {
                if (ax + az) % 6 == 0 {
                    p.sea_lantern
                } else {
                    p.quartz
                }
            } else if (ax + az) % 4 == 0 {
                p.pol_diorite
            } else if (ax + az) % 2 == 0 {
                p.stone_brick
            } else {
                p.pol_andesite
            };

            canvas.set(x, deck_y, z, floor_mat);
            if !block::is_solid(canvas.get(x, deck_y - 1, z).block_id()) {
                canvas.set(x, deck_y - 1, z, p.stone);
            }
            for y in (deck_y + 1)..=(deck_y + 14) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // Recessed glowing glass-over-lantern skylight lattice across the plaza (100% flat & bright!)
    for gx in (-16i32..=16).step_by(4) {
        for gz in (-12i32..=16).step_by(4) {
            if f64::from(gx * gx + gz * gz).sqrt() > 16.5 {
                continue;
            }
            if (gx == 0 && gz == 12) || (gx == 0 && gz == 0) {
                continue;
            }
            if (gx + gz).rem_euclid(8) == 0 {
                set_recessed_light(canvas, gx, deck_y, gz, p.sea_lantern, p.glass_lb);
            } else {
                set_recessed_light(canvas, gx, deck_y, gz, p.glowstone, p.glass_white);
            }
        }
    }

    // --- 2B. Spawn Medallion & Open-Air Quartz & Sea-Lantern Sky Gazebo (z = 10..=16) ---
    // Spawn stands at (0.5, 65.0, 12.5) -> solid gold medallion at (0, 64, 12).
    for dx in -3i32..=3 {
        for dz in -3i32..=3 {
            let m = dx.abs() + dz.abs();
            if m > 4 {
                continue;
            }
            let wx = dx;
            let wz = 12 + dz;
            let mat = if m == 0 {
                p.gold
            } else if m == 1 {
                p.quartz_chiseled
            } else if dx.abs() == 1 && dz.abs() == 1 {
                p.sea_lantern
            } else if m == 2 {
                p.clay_cyan
            } else if m == 3 {
                p.quartz
            } else {
                p.prism_brick
            };
            canvas.set(wx, deck_y, wz, mat);
            if !block::is_solid(canvas.get(wx, deck_y - 1, wz).block_id()) {
                canvas.set(wx, deck_y - 1, wz, p.stone_brick);
            }
        }
    }

    // Four Open-Air Arched Gazebo Pillars strictly OUTSIDE every spawn->NPC sightline!
    // Front pair at (±5, 12) and Rear pair at (±4, 16), rising cleanly from y = 65..=71.
    for &(px, pz) in &[(-5i32, 12i32), (5, 12), (-4, 16), (4, 16)] {
        canvas.set(px, deck_y, pz, p.prism_dark);
        if !block::is_solid(canvas.get(px, deck_y - 1, pz).block_id()) {
            canvas.set(px, deck_y - 1, pz, p.stone_brick);
        }
        for y in (deck_y + 1)..=(deck_y + 7) {
            let mat = match y - deck_y {
                1 => p.prism_dark,
                4 => p.sea_lantern,
                6 => p.clay_cyan,
                7 => p.quartz_chiseled,
                _ => p.quartz_pillar_y,
            };
            canvas.set(px, y, pz, mat);
        }
        // Subtle inward-curving inverted quartz stair corbels at y = 70..=71 (strictly >= y=70, above all sightlines!)
        let inward_x = if px < 0 { Direction::West } else { Direction::East };
        canvas.set(
            px - px.signum(),
            deck_y + 7,
            pz,
            stair(block::QUARTZ_STAIRS, inward_x, true),
        );
    }

    // Soaring Open-Air Gazebo Entablature Ring & Diagonal Arched Ribs (y = 72, centered around (0, 14))
    // Connects (±5, 12) -> (±5, 14) -> (±4, 16) and spans full open sky overhead!
    for &sx in &[-1i32, 1] {
        // Side curved beams connecting front pier (±5, 12) to rear pier (±4, 16) at y = 72
        for &(bx, bz) in &[(5, 12), (5, 13), (5, 14), (4, 14), (4, 15), (4, 16)] {
            canvas.set(
                sx * bx,
                deck_y + 8,
                bz,
                if bz == 14 { p.sea_lantern } else { p.quartz },
            );
            canvas.set(sx * bx, deck_y + 9, bz, p.prism_brick);
        }
        // High arched front & rear cross-beams at z = 12 (x = ±5..0) and z = 16 (x = ±4..0), y = 72..=73
        for dx in 0i32..=5 {
            let arch_y = deck_y + 8 + if dx <= 2 { 1 } else { 0 };
            canvas.set(
                sx * dx,
                arch_y,
                12,
                if dx == 0 {
                    p.sea_lantern
                } else if dx == 3 {
                    p.clay_cyan
                } else {
                    p.quartz
                },
            );
            if dx <= 4 {
                canvas.set(
                    sx * dx,
                    deck_y + 8 + if dx <= 2 { 1 } else { 0 },
                    16,
                    if dx == 0 {
                        p.sea_lantern
                    } else if dx == 2 {
                        p.clay_cyan
                    } else {
                        p.quartz
                    },
                );
            }
        }
        // Inverted stair decorative springers under front arch at y = 71 (clear of all sightlines!)
        canvas.set(
            sx * 3,
            deck_y + 7,
            12,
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
    }

    // Ribbed Prismarine, Quartz & Cyan-Clay Sky Crown Dome overhead at (0, 73..=77, 14)
    // Open sky underneath (y = 65..=71 = 7 full clear blocks above Spawn!)
    build_connected_dome(
        canvas,
        0,
        deck_y + 9,
        14,
        4.4,
        4,
        p.clay_cyan,
        p.quartz,
        p.sea_lantern,
    );
    // Skylight glass petals inlaid in the dome shoulders + soaring golden crown finial (y = 78..=79)
    for &(dx, dz) in &[(2, 0), (-2, 0), (0, 2), (0, -2)] {
        canvas.set(dx, deck_y + 12, 14 + dz, p.glass_lb);
    }
    canvas.set(0, deck_y + 13, 14, p.sea_lantern);
    canvas.set(0, deck_y + 14, 14, p.prism_brick);
    canvas.set(0, deck_y + 15, 14, p.gold);

    // Welcome standing sign tucked cleanly on rear-left plinth (-4, 65, 14) (behind & outside all sightlines)
    canvas.place_standing_sign(
        BlockPos::new(-4, deck_y + 1, 14),
        rot_0_15_for_dir(Direction::North),
        ["== SKYWARS ==", "Cloudtop Isle", "Select Mode", "North Ahead!"],
    );

    // --- 2C. South Promenade & South Return Gateway Arch (`goto_main` at (0.5, 65.0, 20.5)) ---
    for x in -7i32..=7 {
        for z in 16i32..=23 {
            let max_w = match z {
                23 => 3,
                22 => 5,
                21 => 6,
                _ => 7,
            };
            if x.abs() > max_w {
                continue;
            }
            let mat = if x == 0 && z == 20 {
                p.emerald
            } else if x.abs() <= 1 && (19..=21).contains(&z) {
                if x.abs() == 1 && (z == 19 || z == 21) {
                    p.gold
                } else {
                    p.sea_lantern
                }
            } else if x.abs() == max_w || z == 23 {
                if (x + z).rem_euclid(3) == 0 {
                    p.sea_lantern
                } else {
                    p.prism_dark
                }
            } else if x == 0 {
                if z % 2 == 0 {
                    p.sea_lantern
                } else {
                    p.clay_lb
                }
            } else if x.abs() == 1 {
                p.quartz
            } else if x.abs() == 2 {
                p.prism_brick
            } else {
                p.pol_diorite
            };
            canvas.set(x, deck_y, z, mat);
            if !block::is_solid(canvas.get(x, deck_y - 1, z).block_id()) {
                canvas.set(x, deck_y - 1, z, p.stone_brick);
            }
            if !block::is_solid(canvas.get(x, deck_y - 2, z).block_id()) {
                canvas.set(x, deck_y - 2, z, p.stone);
            }
            // Do not overwrite Gazebo rear pillars at (±4, 16) or Gazebo beams/dome (`y >= 71`, `z <= 18`)
            if !(z == 16 && x.abs() == 4) {
                let clear_hi = if z <= 18 { deck_y + 6 } else { deck_y + 11 };
                for y in (deck_y + 1)..=clear_hi {
                    canvas.set(x, y, z, BlockState::AIR);
                }
            }
        }
    }

    // Sculpted South Return Gateway Arch directly behind `goto_main` at z = 22 (x = -4..=4, y = 65..=74)
    for &sx in &[-1i32, 1] {
        for y in (deck_y + 1)..=(deck_y + 7) {
            let mat = match y - deck_y {
                1 | 7 => p.prism_dark,
                4 => p.sea_lantern,
                _ => p.quartz_pillar_y,
            };
            canvas.set(sx * 4, y, 22, mat);
        }
        canvas.set(sx * 4, deck_y + 8, 22, p.gold);
        // Buttress plinths & flanking cyan/gold return banners cleanly resting at (±3, 65, 21)
        canvas.set(sx * 5, deck_y + 1, 22, p.prism_brick);
        canvas.set(sx * 5, deck_y + 2, 22, p.quartz_slab);
        place_safe_standing_banner(
            canvas,
            BlockPos::new(sx * 3, deck_y + 1, 21),
            Direction::North,
            9,
            &[("bo", 4), ("mr", 5)],
        );
    }
    // Curved arch crown & shimmering translucent cyan/light-blue portal screen at z = 22
    for x in -3i32..=3 {
        let ax = x.abs();
        let arch_y = deck_y + 8 + (2 - ax).max(0);
        canvas.set(
            x,
            arch_y,
            22,
            if x == 0 {
                p.sea_lantern
            } else if ax == 1 {
                p.quartz_chiseled
            } else {
                p.prism_brick
            },
        );
        canvas.set(x, arch_y + 1, 22, if x == 0 { p.gold } else { p.quartz_slab });
        for py in (deck_y + 1)..arch_y {
            if py == arch_y - 1 && ax == 3 {
                canvas.set(
                    x,
                    py,
                    22,
                    stair(
                        block::QUARTZ_STAIRS,
                        if x < 0 {
                            Direction::West
                        } else {
                            Direction::East
                        },
                        true,
                    ),
                );
            } else {
                canvas.set(
                    x,
                    py,
                    22,
                    if (x + py).rem_euclid(2) == 0 {
                        p.pane_cyan
                    } else {
                        p.pane_lb
                    },
                );
            }
        }
    }
    place_safe_wall_sign(
        canvas,
        BlockPos::new(-4, deck_y + 3, 21),
        Direction::North,
        ["<-- RETURN", "Main Lobby", "Gateway", "Click NPC!"],
    );
}

// ============================================================================
// PASS 3: GRAND NORTH NPC AMPHITHEATER, PORTAL ARCH & SKY-OVERLOOK BALCONY
// ============================================================================

fn build_north_amphitheater_and_portal_arch(canvas: &mut MapCanvas, p: &SkyPalette) {
    let deck_y = SKYWARS_LOBBY_DECK_Y;

    // --- 3A. Elevated Mode Pedestals: `sw_normal` (-6, 65, -10) & `sw_insane` (6, 65, -10) ---
    for &(nx, nz, top_id, top_meta, carpet_meta) in &ELEVATED_NPC_THEMES[0..2] {
        stamp_elevated_npc_dais(canvas, p, nx, nz, top_id, top_meta, carpet_meta);
    }

    // --- 3B. North Sky-Overlook Balcony Deck (x = -12..=12, z = -24..=-14) ---
    for x in -12i32..=12 {
        for z in -24i32..=-14 {
            let max_w = match z {
                -24 => 4,
                -23 => 7,
                -22 => 9,
                -21 => 10,
                -20 => 11,
                _ => 12,
            };
            if x.abs() > max_w {
                continue;
            }
            let ax = x.abs();
            let floor_mat = if ax == max_w || z == -24 {
                if (x + z).rem_euclid(3) == 0 {
                    p.sea_lantern
                } else {
                    p.prism_dark
                }
            } else if ax <= 2 {
                if z.rem_euclid(3) == 0 {
                    p.sea_lantern
                } else if ax == 0 {
                    p.clay_cyan
                } else {
                    p.quartz
                }
            } else if (x + z).rem_euclid(4) == 0 {
                p.quartz_chiseled
            } else if (x + z).rem_euclid(2) == 0 {
                p.pol_diorite
            } else {
                p.stone_brick
            };
            canvas.set(x, deck_y, z, floor_mat);
            if !block::is_solid(canvas.get(x, deck_y - 1, z).block_id()) {
                canvas.set(x, deck_y - 1, z, p.stone_brick);
            }
            if !block::is_solid(canvas.get(x, deck_y - 2, z).block_id()) {
                canvas.set(x, deck_y - 2, z, p.stone);
            }
            for y in (deck_y + 1)..=(deck_y + 34) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // Recessed floor lights on the North Overlook Balcony
    for &(lx, lz) in &[(-5, -18), (5, -18), (-5, -21), (5, -21), (0, -17)] {
        set_recessed_light(canvas, lx, deck_y, lz, p.sea_lantern, p.glass_lb);
    }

    // --- 3C. Grand North Sky-Portal Arch (`z = -15..-16, x = -11..=11, y = 65..=89`) ---
    for &sx in &[-1i32, 1] {
        // Primary twin monumental piers at (±9..±10, y = 65..=81, z = -15..-16)
        for dx in 9i32..=10 {
            for pz in -16i32..=-15 {
                for y in (deck_y + 1)..=(deck_y + 17) {
                    let dy = y - deck_y;
                    let mat = if dy == 1 || dy == 17 {
                        p.prism_dark
                    } else if dy == 5 || dy == 11 || dy == 15 {
                        if dx == 9 {
                            p.sea_lantern
                        } else {
                            p.clay_cyan
                        }
                    } else if dx == 9 {
                        p.quartz_pillar_y
                    } else {
                        p.quartz
                    };
                    canvas.set(sx * dx, y, pz, mat);
                }
                // Pier top turret pinnacle
                canvas.set(sx * dx, deck_y + 18, pz, p.prism_brick);
                if dx == 10 && pz == -16 {
                    canvas.set(sx * dx, deck_y + 19, pz, p.sea_lantern);
                    canvas.set(sx * dx, deck_y + 20, pz, p.gold);
                }
            }
        }

        // Stepped outer wing buttress towers at (±11..±12, z = -14..-15, y = 65..=75)
        for y in (deck_y + 1)..=(deck_y + 11) {
            let dy = y - deck_y;
            let mat = if dy == 1 || dy == 11 {
                p.prism_dark
            } else if dy == 6 {
                p.sea_lantern
            } else {
                p.quartz_pillar_y
            };
            canvas.set(sx * 11, y, -15, mat);
            if dy <= 7 {
                canvas.set(sx * 12, y, -14, if dy == 7 { p.quartz_slab } else { p.quartz });
            }
        }
        canvas.set(sx * 11, deck_y + 12, -15, p.gold);

        // Mode heraldic Wall Banners mounted solidly on the South face of the twin piers at z = -14!
        // West = Emerald/Lime Normal Mode crest, East = Crimson/Gold Insane Mode crest!
        let (base_wool, pat_a, pat_b) = if sx < 0 {
            (5u8, 0u8, 9u8)
        } else {
            (14u8, 4u8, 3u8)
        };
        place_wall_banner(
            canvas,
            BlockPos::new(sx * 9, deck_y + 7, -14),
            Direction::South,
            base_wool,
            &[("bo", pat_a), ("mc", pat_b), ("tts", pat_a)],
        );
        place_safe_wall_sign(
            canvas,
            BlockPos::new(sx * 10, deck_y + 3, -14),
            Direction::South,
            if sx < 0 {
                ["NORMAL MODE", "Classic Loot", "Sky Islands", "Click NPC!"]
            } else {
                ["INSANE MODE", "High-Tier Loot", "Ender Pearls!", "Click NPC!"]
            },
        );
    }

    // Soaring Double-Ribbed Sky-Portal Arch spanning x = -9..=9 at z = -15..-16 (y = 79..=89)
    for x in -9i32..=9 {
        let t = f64::from(x) / 9.0;
        let curve = (1.0 - t * t).max(0.0).sqrt();
        let arch_y = deck_y + 16 + (curve * 8.5).round() as i32; // y = 80 at piers -> y = 88 at apex!
        for pz in -16i32..=-15 {
            let main_mat = if x == 0 {
                p.sea_lantern
            } else if x.abs() % 3 == 0 {
                p.clay_cyan
            } else {
                p.quartz
            };
            canvas.set(x, arch_y, pz, main_mat);
            canvas.set(x, arch_y + 1, pz, if x.abs() <= 2 { p.gold } else { p.prism_brick });
            // Lower rib step for thick 6-connected monumental arch soffit
            canvas.set(x, arch_y - 1, pz, if x.abs() % 2 == 0 { p.quartz } else { p.clay_lb });
        }
        // Translucent shimmering sky-portal glass fins along upper inner arch shoulders (open walk center!)
        if x.abs() >= 5 && x.abs() <= 8 {
            let fin_lo = deck_y + 12 + (8 - x.abs());
            for py in fin_lo..(arch_y - 1) {
                canvas.set(
                    x,
                    py,
                    -16,
                    if (x + py).rem_euclid(2) == 0 {
                        p.glass_lb
                    } else {
                        p.glass_cyan
                    },
                );
            }
        }
    }
    // Solid 6-connected arch springer haunches bridging twin piers (`x = ±9, y = 82`) seamlessly into `x = ±8, y = 83`
    for &sx in &[-1i32, 1] {
        for pz in -16i32..=-15 {
            canvas.set(sx * 9, deck_y + 19, pz, p.prism_brick);
            canvas.set(sx * 8, deck_y + 18, pz, p.quartz);
        }
    }

    // --- 3D. Sculpted Floating Sky-Sword & Angelic Wings Monument crowning the Arch (z = -15, y = 85..=97) ---
    // Hilts & crossguard anchored solidly onto the arch keystone (0, 88..89, -15..-16)!
    for dy in 0i32..=8 {
        let y = deck_y + 25 + dy; // y = 89..=97
        let mat = if dy == 0 {
            p.gold
        } else if dy == 1 {
            p.sea_lantern
        } else if dy == 8 {
            p.quartz
        } else if dy % 2 == 0 {
            p.diamond
        } else {
            p.glass_lb
        };
        canvas.set(0, y, -15, mat);
        if (2..=6).contains(&dy) {
            canvas.set(0, y, -16, p.quartz);
        }
    }
    // Sweeping gilded crossguard & angelic sky-wings flanking the central Sky-Sword!
    for &sx in &[-1i32, 1] {
        canvas.set(sx, deck_y + 26, -15, p.gold);
        canvas.set(sx * 2, deck_y + 26, -15, p.gold);
        canvas.set(sx * 3, deck_y + 27, -15, p.sea_lantern);
        // Sculpted upturned quartz & light-blue glass sky-wings (6-connected!)
        for &(wx, wy_off, is_glass) in &[
            (2, 27, false),
            (3, 28, false),
            (4, 28, true),
            (4, 29, false),
            (5, 29, true),
            (5, 30, false),
            (6, 30, true),
            (6, 31, false),
            (7, 31, true),
        ] {
            canvas.set(
                sx * wx,
                deck_y + wy_off,
                -15,
                if is_glass { p.glass_lb } else { p.quartz },
            );
        }
    }

    // --- 3E. North Sky-Overlook Active Victory Beacon & SkyWars Relic Chests (z = -20..-22) ---
    // 3×3 solid mineral pyramid base at y = 65 centered on (0, 65, -21), BEACON at (0, 66, -21)
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            canvas.set(
                dx,
                deck_y + 1,
                -21 + dz,
                if dx == 0 && dz == 0 {
                    p.diamond
                } else {
                    p.gold
                },
            );
        }
    }
    canvas.set(0, deck_y + 2, -21, p.beacon);
    canvas.set(0, deck_y + 3, -21, p.glass_lb);

    // Flanking SkyWars Relic Loot Chests on chiseled quartz display plinths (facing South, air above!)
    for &cx in &[-4i32, 4] {
        canvas.set(cx, deck_y, -20, p.sea_lantern);
        canvas.place_chest(BlockPos::new(cx, deck_y + 1, -20), Direction::South, false);
    }

    // Protective North Overlook cliff balustrade along outer rim (z = -24..-20)
    for x in -11i32..=11 {
        for z in -24i32..=-17 {
            let max_w = match z {
                -24 => 4,
                -23 => 7,
                -22 => 9,
                -21 => 10,
                -20 => 11,
                _ => 12,
            };
            let on_edge = x.abs() == max_w || z == -24;
            if !on_edge {
                continue;
            }
            if is_full_standable_solid(canvas.get(x, deck_y, z).block_id())
                && canvas.get(x, deck_y + 1, z).is_air()
            {
                if (x + z).rem_euclid(4) == 0 {
                    canvas.set(x, deck_y + 1, z, p.quartz_pillar_y);
                    canvas.set(x, deck_y + 2, z, p.sea_lantern);
                    canvas.set(x, deck_y + 3, z, p.quartz_slab);
                } else {
                    canvas.set(x, deck_y + 1, z, p.cobble_wall);
                }
            }
        }
    }
}

/// Stamps an elevated `3×3` jewel NPC pedestal with `sea_lantern` collar, inward quartz stairs,
/// glowing corner carpets, and solid full-cube top block at `(nx, DECK_Y + 1, nz)`.
fn stamp_elevated_npc_dais(
    canvas: &mut MapCanvas,
    p: &SkyPalette,
    nx: i32,
    nz: i32,
    top_id: u16,
    top_meta: u8,
    carpet_meta: u8,
) {
    let deck_y = SKYWARS_LOBBY_DECK_Y;
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            let is_center = dx == 0 && dz == 0;
            let is_corner = dx.abs() == 1 && dz.abs() == 1;
            let base_mat = if is_center || is_corner {
                p.sea_lantern
            } else {
                p.quartz_chiseled
            };
            canvas.set(nx + dx, deck_y, nz + dz, base_mat);
            if !block::is_solid(canvas.get(nx + dx, deck_y - 1, nz + dz).block_id()) {
                canvas.set(nx + dx, deck_y - 1, nz + dz, p.prism_dark);
            }
            if !is_center {
                if is_corner {
                    canvas.set(
                        nx + dx,
                        deck_y + 1,
                        nz + dz,
                        BlockState::new(block::CARPET, carpet_meta),
                    );
                } else {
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
    canvas.set(nx, deck_y + 1, nz, BlockState::new(top_id, top_meta));
    for y in (deck_y + 2)..=(deck_y + 10) {
        canvas.set(nx, y, nz, BlockState::AIR);
    }
}

// ============================================================================
// PASS 4: THREE THEMED SIDE ALCOVES (KIT ARMORY, PERK SHRINE, REPLAY OBSERVATORY)
// ============================================================================

fn build_side_npc_alcoves(canvas: &mut MapCanvas, p: &SkyPalette) {
    // Elevated NPC pedestals for sw_kits (-12, -5), sw_perks (12, -5), sw_replays (-12, 4)
    for &(nx, nz, top_id, top_meta, carpet_meta) in &ELEVATED_NPC_THEMES[2..5] {
        stamp_elevated_npc_dais(canvas, p, nx, nz, top_id, top_meta, carpet_meta);
    }

    // 4A. West-North Kit Armory Alcove behind `sw_kits` (x = -21..=-16, z = -9..=-1)
    build_alcove_pavilion_shell(canvas, p, -21, -16, -9, -1, Direction::East, p.clay_lb, p.iron);
    canvas.set(KITS_ANVIL.x, KITS_ANVIL.y, KITS_ANVIL.z, p.anvil);
    canvas.set(KITS_CRAFTING.x, KITS_CRAFTING.y, KITS_CRAFTING.z, p.crafting_table);
    canvas.set(KITS_CHEST.x, SKYWARS_LOBBY_DECK_Y, KITS_CHEST.z, p.oak_planks);
    canvas.place_chest(KITS_CHEST, Direction::East, false);
    for &(bx, by, bz) in &[
        (-20, 65, -8),
        (-20, 66, -8),
        (-20, 65, -2),
        (-20, 66, -2),
    ] {
        canvas.set(bx, by, bz, p.bookshelf);
    }
    place_wall_banner(
        canvas,
        BlockPos::new(-15, 69, -9),
        Direction::East,
        3,
        &[("bo", 0), ("mr", 9)],
    );
    place_safe_wall_sign(
        canvas,
        BlockPos::new(-15, 67, -1),
        Direction::East,
        ["KIT ARMORY", "Unlock & Equip", "SkyWars Kits", "Click NPC!"],
    );

    // 4B. East-North Perk Shrine Alcove behind `sw_perks` (x = 16..=21, z = -9..=-1)
    build_alcove_pavilion_shell(canvas, p, 16, 21, -9, -1, Direction::West, p.clay_cyan, p.gold);
    canvas.set(PERKS_ENCHANT_TABLE.x, SKYWARS_LOBBY_DECK_Y, PERKS_ENCHANT_TABLE.z, p.sea_lantern);
    canvas.set(
        PERKS_ENCHANT_TABLE.x,
        PERKS_ENCHANT_TABLE.y,
        PERKS_ENCHANT_TABLE.z,
        p.enchant_table,
    );
    canvas.set(PERKS_ENDER_CHEST.x, SKYWARS_LOBBY_DECK_Y, PERKS_ENDER_CHEST.z, p.obsidian);
    canvas.place_chest(PERKS_ENDER_CHEST, Direction::West, true);
    canvas.set(PERKS_BREWING_STAND.x, 65, PERKS_BREWING_STAND.z, p.quartz_chiseled);
    canvas.set(
        PERKS_BREWING_STAND.x,
        PERKS_BREWING_STAND.y,
        PERKS_BREWING_STAND.z,
        p.brewing_stand,
    );
    for &(bx, by, bz) in &[
        (20, 65, -8),
        (20, 66, -8),
        (20, 65, -2),
        (20, 66, -2),
    ] {
        canvas.set(bx, by, bz, p.bookshelf);
    }
    place_wall_banner(
        canvas,
        BlockPos::new(15, 69, -9),
        Direction::West,
        4,
        &[("bo", 9), ("mc", 0)],
    );
    place_safe_wall_sign(
        canvas,
        BlockPos::new(15, 67, -1),
        Direction::West,
        ["PERK SHRINE", "Unlock 6 Perks", "Passive Buffs", "Click NPC!"],
    );

    // 4C. West-South Replay Observatory behind `sw_replays` (x = -21..=-16, z = 1..=9)
    build_alcove_pavilion_shell(canvas, p, -21, -16, 1, 9, Direction::East, p.clay_blue, p.lapis);
    canvas.set(REPLAY_ENDER_CHEST.x, SKYWARS_LOBBY_DECK_Y, REPLAY_ENDER_CHEST.z, p.obsidian);
    canvas.place_chest(REPLAY_ENDER_CHEST, Direction::East, true);
    canvas.set(REPLAY_JUKEBOX.x, REPLAY_JUKEBOX.y, REPLAY_JUKEBOX.z, p.jukebox);
    for &(bx, by, bz) in &[
        (-20, 65, 2),
        (-20, 66, 2),
        (-20, 65, 8),
        (-20, 66, 8),
    ] {
        canvas.set(bx, by, bz, p.bookshelf);
    }
    // Celestial Observatory Glass Dome & Golden Telescope Spire crowning the Observatory roof (y = 73..=77)
    build_connected_dome(
        canvas,
        -19,
        73,
        5,
        2.5,
        3,
        p.glass_lb,
        p.quartz,
        p.gold,
    );
    // Seat the Observatory Dome ring flush onto the pavilion perimeter (no floating overhang at x = -21, y = 72!)
    for dx in -3i32..=3 {
        for dz in -3i32..=3 {
            let wx = -19 + dx;
            let wz = 5 + dz;
            if !canvas.get(wx, 73, wz).is_air() && canvas.get(wx, 72, wz).is_air() {
                canvas.set(wx, 72, wz, p.quartz);
            }
        }
    }
    place_wall_banner(
        canvas,
        BlockPos::new(-15, 69, 9),
        Direction::East,
        11,
        &[("bo", 3), ("mr", 4)],
    );
    place_safe_wall_sign(
        canvas,
        BlockPos::new(-15, 67, 1),
        Direction::East,
        ["OBSERVATORY", "Match Replays", "Sky Chronicles", "Click NPC!"],
    );
}

/// Constructs an open-front vaulted quartz, prismarine & skylight alcove pavilion spanning
/// `x0..=x1, z0..=z1` facing inward (`open_dir = East` or `West`), brightly illuminated from floor & roof.
#[allow(clippy::too_many_arguments)]
fn build_alcove_pavilion_shell(
    canvas: &mut MapCanvas,
    p: &SkyPalette,
    x0: i32,
    x1: i32,
    z0: i32,
    z1: i32,
    open_dir: Direction,
    accent_clay: BlockState,
    finial_block: BlockState,
) {
    let deck_y = SKYWARS_LOBBY_DECK_Y;
    let open_x = if open_dir == Direction::East { x1 } else { x0 };
    let back_x = if open_dir == Direction::East { x0 } else { x1 };
    let z_mid = (z0 + z1) / 2;

    // 1. Solid luminous floor & underside foundation
    for x in x0..=x1 {
        for z in z0..=z1 {
            let on_rim = x == x0 || x == x1 || z == z0 || z == z1;
            let mat = if on_rim {
                if (x + z).rem_euclid(3) == 0 {
                    p.sea_lantern
                } else {
                    p.prism_dark
                }
            } else if (x + z).rem_euclid(3) == 0 {
                p.pol_diorite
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
            for y in (deck_y + 1)..=(deck_y + 10) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }
    // Recessed floor glowstone/sea-lanterns inside pavilion (zero dark interior tiles!)
    let inner_x = (x0 + x1) / 2;
    set_recessed_light(canvas, inner_x, deck_y, z_mid, p.sea_lantern, p.glass_lb);
    set_recessed_light(canvas, inner_x, deck_y, z_mid - 2, p.glowstone, p.glass_white);
    set_recessed_light(canvas, inner_x, deck_y, z_mid + 2, p.glowstone, p.glass_white);

    // 2. Four Corner Quartz & Prismarine Pillars (y = 65..=70)
    for &px in &[x0, x1] {
        for &pz in &[z0, z1] {
            for y in (deck_y + 1)..=(deck_y + 6) {
                let mat = if y == deck_y + 1 || y == deck_y + 6 {
                    p.prism_dark
                } else if y == deck_y + 4 {
                    p.sea_lantern
                } else {
                    p.quartz_pillar_y
                };
                canvas.set(px, y, pz, mat);
            }
            canvas.set(px, deck_y + 7, pz, finial_block);
        }
    }

    // 3. Back Wall Windowed Arcade (solid masonry piers + cyan stained glass skylight windows)
    for z in (z0 + 1)..z1 {
        let is_window = (z - z_mid).abs() <= 2;
        for y in (deck_y + 1)..=(deck_y + 6) {
            let mat = if y == deck_y + 1 {
                p.quartz_chiseled
            } else if y == deck_y + 6 {
                p.prism_brick
            } else if is_window && (deck_y + 2..=deck_y + 4).contains(&y) {
                if z == z_mid && y == deck_y + 3 {
                    p.sea_lantern
                } else {
                    p.glass_lb
                }
            } else if z == z_mid {
                accent_clay
            } else {
                p.quartz
            };
            canvas.set(back_x, y, z, mat);
        }
    }

    // 4. Side Low Balustrades & Arched Open-Front Cornice (y = 70..=72)
    for &pz in &[z0, z1] {
        for x in (x0 + 1)..x1 {
            canvas.set(x, deck_y + 1, pz, p.quartz_chiseled);
            canvas.set(x, deck_y + 2, pz, p.cobble_wall);
            canvas.set(x, deck_y + 6, pz, p.quartz);
        }
    }
    // Open front arched lintel at y = 70..=71 with inverted stair corbels at y = 69!
    for z in z0..=z1 {
        canvas.set(
            open_x,
            deck_y + 6,
            z,
            if z == z_mid { p.sea_lantern } else { p.quartz },
        );
        canvas.set(open_x, deck_y + 7, z, p.prism_brick);
    }
    canvas.set(
        open_x,
        deck_y + 5,
        z0 + 1,
        stair(block::QUARTZ_STAIRS, Direction::North, true),
    );
    canvas.set(
        open_x,
        deck_y + 5,
        z1 - 1,
        stair(block::QUARTZ_STAIRS, Direction::South, true),
    );

    // 5. Vaulted Skylight Roof (y = 71..=72) with glowing sea-lantern spine & cyan glass panels
    for x in x0..=x1 {
        for z in z0..=z1 {
            let on_edge = x == x0 || x == x1 || z == z0 || z == z1;
            if on_edge {
                canvas.set(x, deck_y + 7, z, p.prism_brick);
            } else {
                canvas.set(
                    x,
                    deck_y + 8,
                    z,
                    if z == z_mid && x == inner_x {
                        p.sea_lantern
                    } else if (x + z).rem_euclid(2) == 0 {
                        p.glass_lb
                    } else {
                        accent_clay
                    },
                );
                // Solid step collar directly beneath the elevated roof rim so zero diagonal air seams!
                if x == x0 + 1 || x == x1 - 1 || z == z0 + 1 || z == z1 - 1 {
                    canvas.set(x, deck_y + 7, z, p.quartz);
                }
            }
        }
    }
}

// ============================================================================
// PASS 5: FOUR ORBITING MINI FLOATING SKYWARS THEME ISLETS (r ≈ 32..34)
// ============================================================================

fn build_orbiting_theme_islets(canvas: &mut MapCanvas, p: &SkyPalette) {
    // 5A. NW Mini Forest Island (-24, 68, -23)
    {
        let (cx, cy, cz) = ORBIT_FOREST_ISLET;
        sculpt_round_island(
            canvas,
            cx,
            cy,
            cz,
            5.4,
            5.4,
            11,
            4101,
            p.sky_strata(p.dirt, p.mossy_cobble),
            |dx, dz, norm_r| {
                let h = coord_hash(cx + dx, cy, cz + dz, 4109);
                if norm_r > 0.86 && h.is_multiple_of(3) {
                    p.mossy_cobble
                } else {
                    p.grass
                }
            },
        );
        // Sculpted leafy Oak Tree at center-west of islet (all leaves | 4 no-decay!)
        build_leafy_tree(canvas, cx - 1, cy + 1, cz - 1, 5, 0, 4111);
        // Classic SkyWars wooden loot chest facing South toward central plaza (open air above!)
        canvas.set(cx + 2, cy, cz + 1, p.oak_planks);
        canvas.place_chest(BlockPos::new(cx + 2, cy + 1, cz + 1), Direction::South, false);
        // Tiny solid-backed forest pond (2×2 safe water resting on mossy cobble & sea lantern!)
        for dx in 0i32..=1 {
            for dz in -3i32..=-2 {
                canvas.place_safe_water(cx + dx, cy, cz + dz, p.sea_lantern);
            }
        }
        // Forest stone lantern & wildflowers on grass
        build_stone_lantern(canvas, cx - 3, cy + 1, cz + 2, p.cobble_wall, p.glowstone, p.sb_slab);
        for &(fx, fz, fl) in &[
            (1, 2, p.red_flower),
            (-2, 3, p.yellow_flower),
            (3, -1, p.blue_orchid),
            (-3, -1, p.white_tulip),
        ] {
            if canvas.get(cx + fx, cy, cz + fz).block_id() == block::GRASS
                && canvas.get(cx + fx, cy + 1, cz + fz).is_air()
            {
                canvas.set(cx + fx, cy + 1, cz + fz, fl);
            }
        }
    }

    // 5B. NE Mini Ice Spire (24, 69, -23)
    {
        let (cx, cy, cz) = ORBIT_ICE_ISLET;
        sculpt_round_island(
            canvas,
            cx,
            cy,
            cz,
            5.4,
            5.4,
            12,
            4201,
            StrataPalette {
                sub_surface: p.packed_ice,
                deep_primary: p.stone,
                deep_secondary: p.packed_ice,
                accent: p.glass_lb,
                tip: Some(p.packed_ice),
            },
            |dx, dz, norm_r| {
                if (dx.abs() <= 1 && dz.abs() <= 1) || norm_r > 0.85 {
                    p.packed_ice
                } else if (dx + dz).rem_euclid(4) == 0 {
                    p.sea_lantern
                } else {
                    p.snow_block
                }
            },
        );
        // Dramatic 6-connected Ice Crystal Spire rising from (cx, cy+1, cz) up to y = 83!
        build_connected_spire(
            canvas,
            cx,
            cy + 1,
            cz,
            0.0,
            1.0,
            0.0,
            13,
            p.packed_ice,
            p.glass_lb,
            p.sea_lantern,
        );
        build_connected_spire(
            canvas,
            cx + 2,
            cy + 1,
            cz - 1,
            0.22,
            0.95,
            -0.18,
            8,
            p.glass_lb,
            p.packed_ice,
            p.sea_lantern,
        );
        build_connected_spire(
            canvas,
            cx - 2,
            cy + 1,
            cz - 2,
            -0.25,
            0.94,
            -0.20,
            7,
            p.packed_ice,
            p.glass_cyan,
            p.sea_lantern,
        );
        // Snowy Nordic Spruce Pine flanking the Ice Spire
        build_pine_tree(canvas, cx - 2, cy + 1, cz + 2, 5, true);
        // Frost SkyWars Loot Chest facing South toward central plaza (open air above!)
        canvas.set(cx + 2, cy, cz + 2, p.packed_ice);
        canvas.place_chest(BlockPos::new(cx + 2, cy + 1, cz + 2), Direction::South, false);
    }

    // 5C. SW Mini Sakura Shrine (-24, 68, 22)
    {
        let (cx, cy, cz) = ORBIT_SAKURA_ISLET;
        sculpt_round_island(
            canvas,
            cx,
            cy,
            cz,
            5.4,
            5.4,
            11,
            4301,
            p.sky_strata(p.dirt, p.mossy_sb),
            |dx, dz, norm_r| {
                if norm_r > 0.86 {
                    p.stone_brick
                } else if (dx - dz).abs() <= 1 && dx >= -1 && dz <= 1 {
                    p.pol_diorite
                } else {
                    p.grass
                }
            },
        );
        // Iconic 6-Connected Cherry Blossom Tree (dark oak trunk + pink wool/clay/glass canopy!)
        build_connected_sakura_tree(canvas, cx - 2, cy + 1, cz + 1, 5, 4319);
        // 6-Connected Mini Vermilion Torii Gate facing North toward the Central Sanctuary!
        build_connected_torii_gate(canvas, p, cx + 2, cy + 1, cz - 2, 2, 4);
        // Japanese Stone Lantern & SkyWars Relic Chest facing North!
        build_stone_lantern(canvas, cx + 2, cy + 1, cz + 2, p.cobble_wall, p.glowstone, p.sb_slab);
        canvas.set(cx - 1, cy, cz - 2, p.quartz_chiseled);
        canvas.place_chest(BlockPos::new(cx - 1, cy + 1, cz - 2), Direction::North, false);
        // Delicate fallen cherry-petal carpets on solid blocks
        for &(px, pz) in &[(0, 1), (-3, 0), (-1, 3)] {
            if is_full_standable_solid(canvas.get(cx + px, cy, cz + pz).block_id())
                && canvas.get(cx + px, cy + 1, cz + pz).is_air()
            {
                canvas.set(cx + px, cy + 1, cz + pz, p.carpet_pink);
            }
        }
    }

    // 5D. SE Mini Sandstone Oasis (24, 68, 22)
    {
        let (cx, cy, cz) = ORBIT_OASIS_ISLET;
        sculpt_round_island(
            canvas,
            cx,
            cy,
            cz,
            5.4,
            5.4,
            11,
            4401,
            StrataPalette {
                sub_surface: p.sandstone,
                deep_primary: p.sandstone,
                deep_secondary: p.red_sandstone,
                accent: p.sandstone_smooth,
                tip: Some(p.red_sandstone),
            },
            |dx, dz, norm_r| {
                if norm_r > 0.85 {
                    p.sandstone_smooth
                } else if (dx + dz).rem_euclid(3) == 0 {
                    p.sandstone_chiseled
                } else {
                    p.sand
                }
            },
        );
        // Solid sandstone support strictly below every top sand tile (zero falling gravity blocks!)
        for dx in -6i32..=6 {
            for dz in -6i32..=6 {
                if canvas.get(cx + dx, cy, cz + dz).block_id() == block::SAND
                    && !block::is_solid(canvas.get(cx + dx, cy - 1, cz + dz).block_id())
                {
                    canvas.set(cx + dx, cy - 1, cz + dz, p.sandstone);
                }
            }
        }
        // Sculpted 6-Connected Desert Palm Tree leaning gracefully over the Oasis!
        build_connected_palm_tree(canvas, cx + 2, cy + 1, cz + 1, 6, -1, -1);
        // Stepped Golden Sandstone Obelisk Shrine on the South-West shoulder
        canvas.set(cx - 2, cy + 1, cz + 2, p.red_sandstone_smooth);
        canvas.set(cx - 2, cy + 2, cz + 2, p.sandstone_chiseled);
        canvas.set(cx - 2, cy + 3, cz + 2, p.glowstone);
        canvas.set(cx - 2, cy + 4, cz + 2, p.gold);
        canvas.set(cx - 2, cy + 5, cz + 2, p.sandstone_slab);
        // Oasis Emerald Pool (2×2 solid-backed safe water glowing softly!)
        for dx in -1i32..=0 {
            for dz in -1i32..=0 {
                canvas.place_safe_water(cx + dx, cy, cz + dz, p.sea_lantern);
            }
        }
        // Desert SkyWars Loot Chest facing North toward central plaza (open air above!)
        canvas.set(cx + 1, cy, cz - 2, p.sandstone_smooth);
        canvas.place_chest(BlockPos::new(cx + 1, cy + 1, cz - 2), Direction::North, false);
    }
}

/// Builds a 100% 6-connected sculpted Cherry Blossom tree (zero detached diagonal petal crumbs).
fn build_connected_sakura_tree(
    canvas: &mut MapCanvas,
    x: i32,
    base_y: i32,
    z: i32,
    height: i32,
    seed: u32,
) {
    let trunk = BlockState::new(block::LOG2, 1);
    let pink_wool = BlockState::new(block::WOOL, 6);
    let pink_glass = BlockState::new(block::STAINED_GLASS, 6);
    let mag_wool = BlockState::new(block::WOOL, 2);
    let pink_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 6);

    for dy in 0..height {
        canvas.set(x, base_y + dy, z, trunk);
    }
    let branch_y = base_y + height - 2;
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        canvas.set(x + dx, branch_y, z + dz, trunk);
    }
    let crown_y = base_y + height;
    for dy in -1i32..=2 {
        let r: i32 = match dy {
            -1 => 2,
            0 => 3,
            1 => 2,
            _ => 1,
        };
        for dx in -r..=r {
            for dz in -r..=r {
                let d2 = dx * dx + dz * dz;
                if d2 > r * r + 1 {
                    continue;
                }
                let h = coord_hash(x + dx, crown_y + dy, z + dz, seed);
                let blossom = match h % 7 {
                    0 | 1 => pink_glass,
                    2 => mag_wool,
                    3 => pink_clay,
                    _ => pink_wool,
                };
                canvas.set_if_air(x + dx, crown_y + dy, z + dz, blossom);
            }
        }
    }
    // Delicate hanging petals ONLY directly beneath existing solid canopy blocks!
    for (dx, dz) in [(2, 1), (-2, -1), (1, -2), (-1, 2)] {
        if !canvas.get(x + dx, crown_y - 1, z + dz).is_air() {
            canvas.set_if_air(x + dx, crown_y - 2, z + dz, pink_glass);
        }
    }
}

/// Builds a 100% 6-connected miniature Vermilion Torii Gate spanning `x - half_span..=x + half_span`.
fn build_connected_torii_gate(
    canvas: &mut MapCanvas,
    p: &SkyPalette,
    cx: i32,
    base_y: i32,
    cz: i32,
    half_span: i32,
    height: i32,
) {
    let vermilion = BlockState::new(block::STAINED_HARDENED_CLAY, 14);
    let dark_cap = BlockState::new(block::STAINED_HARDENED_CLAY, 15);
    let dark_slab = BlockState::new(block::WOODEN_SLAB, 5);

    for &sx in &[-half_span, half_span] {
        let px = cx + sx;
        if !is_full_standable_solid(canvas.get(px, base_y - 1, cz).block_id()) {
            canvas.set(px, base_y - 1, cz, p.stone_brick);
            canvas.set(px, base_y - 2, cz, p.stone);
        }
        canvas.set(px, base_y, cz, p.stone_brick);
        for dy in 1..height {
            canvas.set(px, base_y + dy, cz, vermilion);
        }
    }
    // Lower tie beam (nuki) & upper curved lintel (kasagi), strictly 6-connected!
    for sx in -(half_span + 1)..=(half_span + 1) {
        canvas.set(cx + sx, base_y + height - 2, cz, vermilion);
        canvas.set(cx + sx, base_y + height - 1, cz, vermilion);
        canvas.set(cx + sx, base_y + height, cz, dark_cap);
    }
    canvas.set(cx, base_y + height - 1, cz, dark_cap);
    // Upturned wing tips anchored face-to-face to the upper beam ends!
    for &sx in &[-(half_span + 2), half_span + 2] {
        canvas.set(cx + sx, base_y + height, cz, dark_cap);
        canvas.set(cx + sx, base_y + height + 1, cz, dark_slab);
    }
}

/// Builds a 100% 6-connected leaning Desert Palm Tree (zero disconnected diagonal logs or fronds!).
fn build_connected_palm_tree(
    canvas: &mut MapCanvas,
    x: i32,
    base_y: i32,
    z: i32,
    height: i32,
    lean_x: i32,
    lean_z: i32,
) {
    let trunk = BlockState::new(block::LOG, 3);
    let leaves = BlockState::new(block::LEAVES, 7); // Jungle leaves no-decay (| 4)
    let mut tx = x;
    let mut tz = z;
    for i in 0..height {
        canvas.set(tx, base_y + i, tz, trunk);
        if i == height / 2 {
            tx += lean_x.signum();
            canvas.set(tx, base_y + i, tz, trunk);
        } else if i == height - 2 {
            tz += lean_z.signum();
            canvas.set(tx, base_y + i, tz, trunk);
        }
    }
    let top = base_y + height;
    canvas.set(tx, top, tz, leaves);
    // Cardinal palm fronds (strictly 6-connected with drooping tips anchored beneath previous block!)
    for &(dx, dz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
        canvas.set_if_air(tx + dx, top, tz + dz, leaves);
        canvas.set_if_air(tx + dx * 2, top, tz + dz * 2, leaves);
        canvas.set_if_air(tx + dx * 2, top - 1, tz + dz * 2, leaves);
        canvas.set_if_air(tx + dx * 3, top - 1, tz + dz * 3, leaves);
    }
    // Diagonal fronds connected seamlessly via the cardinal shoulder blocks!
    for &(dx, dz) in &[(1, 1), (-1, 1), (1, -1), (-1, -1)] {
        canvas.set_if_air(tx + dx, top, tz + dz, leaves);
        canvas.set_if_air(tx + dx, top - 1, tz + dz, leaves);
    }
}

// ============================================================================
// PASS 6: EAST WING SKY-PARKOUR COURSE & CLOUDTOP SKY-CROWN SUMMIT SANCTUARY
// ============================================================================

fn build_east_sky_parkour_and_summit(canvas: &mut MapCanvas, p: &SkyPalette) {
    let deck_y = SKYWARS_LOBBY_DECK_Y;

    // 1. East Promenade Launch Causeway (x = 17..=21, z = 2..=5) — strictly south of Perk Shrine (z = -9..=-1)!
    for x in 17i32..=21 {
        for z in 2i32..=5 {
            let mat = if z == 3 || z == 4 {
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
            if !block::is_solid(canvas.get(x, deck_y - 2, z).block_id()) {
                canvas.set(x, deck_y - 2, z, p.stone);
            }
            for y in (deck_y + 1)..=(deck_y + 6) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }
    // Framed East Launch Gateposts at z = 1 & z = 6 (leaving launch runway z = 2..=5 wide open!)
    for &gz in &[1i32, 6] {
        canvas.set(21, deck_y, gz, p.prism_dark);
        canvas.set(21, deck_y - 1, gz, p.stone_brick);
        canvas.set(21, deck_y + 1, gz, p.quartz_pillar_y);
        canvas.set(21, deck_y + 2, gz, p.sea_lantern);
        canvas.set(21, deck_y + 3, gz, p.gold);
    }
    place_safe_wall_sign(
        canvas,
        BlockPos::new(20, deck_y + 2, 1),
        Direction::West,
        ["SKY PARKOUR", "10 Cloud Jumps", "Sky-Crown Deck", "Jump East ->"],
    );

    // 2. Sculpt Floating Cloudtop Sky-Crown Summit Island centered at (30, 74, -2)
    let (sx, sy, sz) = PARKOUR_SUMMIT_CENTER;
    sculpt_round_island(
        canvas,
        sx,
        sy,
        sz,
        3.9,
        3.9,
        7,
        6601,
        StrataPalette {
            sub_surface: p.quartz,
            deep_primary: p.wool_white,
            deep_secondary: p.stone_brick,
            accent: p.glass_lb,
            tip: Some(p.sea_lantern),
        },
        |dx, dz, norm_r| {
            if dx.abs() <= 1 && dz.abs() <= 1 {
                p.gold
            } else if norm_r > 0.82 {
                p.prism_dark
            } else if (dx + dz).rem_euclid(2) == 0 {
                p.sea_lantern
            } else {
                p.quartz_chiseled
            }
        },
    );
    canvas.clear_box(sx - 4, sy + 1, sz - 5, sx + 4, sy + 12, sz + 4);

    // Active Gold Reward Beacon at (30, 75, -2) seated on 3×3 GOLD_BLOCK base!
    canvas.set(sx, sy + 1, sz, p.beacon);
    canvas.set(sx, sy + 2, sz, p.glass_yellow);

    // Four Elegant Sky-Crown Corner Finials at (sx ± 2, sy+1..=sy+4, sz ± 2) — open North balcony!
    for &(ox, oz) in &[(-2, -2), (2, -2), (-2, 2), (2, 2)] {
        canvas.set(sx + ox, sy + 1, sz + oz, p.quartz_pillar_y);
        canvas.set(sx + ox, sy + 2, sz + oz, p.sea_lantern);
        canvas.set(sx + ox, sy + 3, sz + oz, p.quartz_pillar_y);
        canvas.set(sx + ox, sy + 4, sz + oz, p.gold);
    }

    // Protective Birch-Fence Observation Balustrade around East, West & South rim (leaving North Pad 10 open!)
    for dx in -3i32..=3 {
        for dz in -3i32..=3 {
            let d = f64::from(dx * dx + dz * dz).sqrt();
            if !(2.9..=3.9).contains(&d) {
                continue;
            }
            if dz <= -2 && (-1..=1).contains(&dx) {
                continue; // Open wide North entrance from Pad 10!
            }
            if dx.abs() == 2 && dz.abs() == 2 {
                continue; // Occupied by corner finial
            }
            if is_full_standable_solid(canvas.get(sx + dx, sy, sz + dz).block_id())
                && canvas.get(sx + dx, sy + 1, sz + dz).is_air()
            {
                canvas.set(
                    sx + dx,
                    sy + 1,
                    sz + dz,
                    if (dx + dz).rem_euclid(2) == 0 {
                        p.birch_fence
                    } else {
                        p.quartz_slab
                    },
                );
            }
        }
    }
    // Summit Celebratory Banners & Congratulatory Sign
    place_safe_standing_banner(
        canvas,
        BlockPos::new(sx - 1, sy + 1, sz + 3),
        Direction::North,
        4,
        &[("bo", 9), ("mr", 0)],
    );
    place_safe_standing_banner(
        canvas,
        BlockPos::new(sx + 1, sy + 1, sz + 3),
        Direction::North,
        3,
        &[("bo", 4), ("mr", 0)],
    );
    canvas.place_standing_sign(
        BlockPos::new(sx, sy + 1, sz + 2),
        rot_0_15_for_dir(Direction::North),
        ["SKY-CROWN", "Parkour Summit", "Cloudtop View", "GG!"],
    );

    // 3. Stamp Takeoff Pad & all 10 Floating Sky-Parkour Pads with sculpted cloud-quartz undersides!
    stamp_skywars_parkour_pad(canvas, p, SKYWARS_LOBBY_PARKOUR_TAKEOFF, false);
    for (idx, &pad) in SKYWARS_LOBBY_PARKOUR_PADS.iter().enumerate() {
        let is_summit = idx == SKYWARS_LOBBY_PARKOUR_PADS.len() - 1;
        stamp_skywars_parkour_pad(canvas, p, pad, is_summit);
    }
}

fn stamp_skywars_parkour_pad(
    canvas: &mut MapCanvas,
    p: &SkyPalette,
    pad: SkywarsParkourPad,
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
            canvas.set(x, pad.y - 1, z, p.quartz);
            if dx == 0 && dz == 0 {
                canvas.set(x, pad.y - 2, z, p.wool_white);
            } else if dx == pad.size_x - 1 && dz == pad.size_z - 1 {
                canvas.set(x, pad.y - 2, z, p.glass_white);
            }
            if is_summit_balcony && dx == 1 && dz == 1 {
                canvas.set(x, pad.y - 2, z, p.sea_lantern);
                canvas.set(x, pad.y - 3, z, p.wool_white);
            }
        }
    }
}

// ============================================================================
// PASS 7: BILLOWING LUMINOUS FLOATING CLOUD CLUSTERS
// ============================================================================

/// Sculpts a cohesive, 6-connected glowing floating cloud puff centered at `(cx, cy, cz)` with
/// ellipsoid radii `(rx, ry, rz)` using white wool, snow, white/light-blue stained glass, and
/// soft internal sea-lantern / glowstone cores (never intruding on beacon beam columns!).
#[allow(clippy::too_many_arguments)]
fn build_cloud_puff(
    canvas: &mut MapCanvas,
    p: &SkyPalette,
    cx: i32,
    cy: i32,
    cz: i32,
    rx: f64,
    ry: f64,
    rz: f64,
    seed: u32,
) {
    let irx = rx.ceil() as i32;
    let iry = ry.ceil() as i32;
    let irz = rz.ceil() as i32;

    for dx in -irx..=irx {
        for dy in -iry..=iry {
            for dz in -irz..=irz {
                let wx = cx + dx;
                let wy = cy + dy;
                let wz = cz + dz;
                if wx.abs() > 46 || wz.abs() > 46 || !(45..=96).contains(&wy) {
                    continue;
                }
                // Never intrude within 2 blocks horizontally of any Active Sky Beacon beam!
                let near_beacon = SKY_BEACONS
                    .iter()
                    .any(|&(bp, _)| (wx - bp.x).abs() <= 2 && (wz - bp.z).abs() <= 2);
                if near_beacon {
                    continue;
                }
                let nx = f64::from(dx) / rx;
                let ny = f64::from(dy) / ry;
                let nz = f64::from(dz) / rz;
                let d2 = nx * nx + ny * ny + nz * nz;
                if d2 > 1.0 {
                    continue;
                }
                let h = coord_hash(wx, wy, wz, seed);
                let mat = if dx == 0 && dy == 0 && dz == 0 {
                    p.sea_lantern
                } else if d2 < 0.25 && dy == 0 && h.is_multiple_of(3) {
                    p.glowstone
                } else if dy < 0 && d2 > 0.55 {
                    if h.is_multiple_of(2) {
                        p.glass_lb
                    } else {
                        p.glass_white
                    }
                } else if d2 > 0.72 {
                    p.glass_white
                } else if dy > 0 && h.is_multiple_of(3) {
                    p.snow_block
                } else {
                    p.wool_white
                };
                canvas.set_if_air(wx, wy, wz, mat);
            }
        }
    }
}

/// Lower glowing cloud sea cushioning the floating archipelago (`y = 50..=59`, strictly below
/// `SKYWARS_LOBBY_VOID_Y - 1.0 = 59.5` so falling players are always rescued before landing).
const LOWER_CLOUDS: &[(i32, i32, i32, f64, f64, f64, u32)] = &[
    (-16, 53, -15, 6.2, 2.2, 5.4, 7001),
    (16, 53, -15, 6.2, 2.2, 5.4, 7002),
    (-16, 54, 15, 6.0, 2.2, 5.2, 7003),
    (16, 54, 15, 6.0, 2.2, 5.2, 7004),
    (0, 51, -28, 7.2, 2.4, 4.6, 7005),
    (0, 52, 28, 6.8, 2.3, 4.5, 7006),
    (-31, 55, 0, 5.6, 2.2, 7.0, 7007),
    (32, 55, 2, 5.8, 2.2, 6.8, 7008),
    (-35, 57, -14, 4.8, 2.0, 4.4, 7009),
    (35, 57, -14, 4.8, 2.0, 4.4, 7010),
    (-35, 57, 14, 4.8, 2.0, 4.4, 7011),
    (35, 57, 14, 4.8, 2.0, 4.4, 7012),
];

fn build_floating_cloud_clusters(canvas: &mut MapCanvas, p: &SkyPalette) {
    for &(cx, cy, cz, rx, ry, rz, seed) in LOWER_CLOUDS {
        build_cloud_puff(canvas, p, cx, cy, cz, rx, ry, rz, seed);
    }

    // Four serene high altitude sky-cloud wisps framing the outer archipelago horizon (y = 81..=84)
    let high_clouds: &[(i32, i32, i32, f64, f64, f64, u32)] = &[
        (-36, 82, -33, 5.0, 1.8, 3.8, 7101),
        (36, 83, -33, 5.0, 1.8, 3.8, 7102),
        (-36, 82, 33, 5.0, 1.8, 3.8, 7103),
        (36, 82, 33, 5.0, 1.8, 3.8, 7104),
    ];
    for &(cx, cy, cz, rx, ry, rz, seed) in high_clouds {
        build_cloud_puff(canvas, p, cx, cy, cz, rx, ry, rz, seed);
    }
}

// ============================================================================
// PASS 8: PERIMETER BALUSTRADES, SKY-GARDEN TREES, LANTERN POSTS & WILDFLOWERS
// ============================================================================

fn decorate_balustrades_trees_and_lighting(canvas: &mut MapCanvas, p: &SkyPalette) {
    let deck_y = SKYWARS_LOBBY_DECK_Y;

    // 1. Crisp Quartz & Cobble-Wall / Birch-Fence Perimeter Balustrades around ALL open cliff edges
    //    of the Central Sanctuary (leaving ONLY the 2-wide East Parkour Launch runway & Takeoff pad
    //    at `x >= 20, z = 3..=4` open so north/south launch borders stay safely fenced!)
    for x in -25i32..=25 {
        for z in -25i32..=24 {
            if x >= 20 && (3..=4).contains(&z) {
                continue; // Open East Parkour Launch Gate & Takeoff Pad!
            }
            if !is_full_standable_solid(canvas.get(x, deck_y, z).block_id()) {
                continue;
            }
            if !canvas.get(x, deck_y + 1, z).is_air() {
                continue;
            }
            // Only fence true outer cliff rim tiles bordering open sky horizontally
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
                    canvas.place_flower_pot(
                        BlockPos::new(x, deck_y + 2, z),
                        "minecraft:red_flower",
                        1,
                    );
                }
            } else {
                canvas.set(
                    x,
                    deck_y + 1,
                    z,
                    if (x + z).rem_euclid(2) == 0 {
                        p.cobble_wall
                    } else {
                        p.birch_fence
                    },
                );
            }
        }
    }

    // 2. Four Compact Ornamental Sky-Garden Birch/Oak Trees tucked cleanly in outer corner gardens
    //    (Strictly clear of all 3 alcoves, Gazebo, North Arch, East Parkour, and all 6 NPC sightlines!)
    build_compact_sky_tree(canvas, p, -16, deck_y + 1, -14, 5, true, 8101);
    build_compact_sky_tree(canvas, p, 16, deck_y + 1, -14, 5, true, 8102);
    build_compact_sky_tree(canvas, p, -15, deck_y + 1, 14, 5, false, 8103);
    build_compact_sky_tree(canvas, p, 15, deck_y + 1, 14, 5, false, 8104);

    // 3. Rhythmic Sky-Lantern Posts lighting outer garden promenades (strictly outside NPC sightlines!)
    for &(lx, lz) in &[
        (-10, -14),
        (10, -14),
        (-14, -10),
        (14, -10),
        (-14, 10),
        (14, 10),
        (-9, 15),
        (9, 15),
        (14, 4),
    ] {
        if is_full_standable_solid(canvas.get(lx, deck_y, lz).block_id())
            && canvas.get(lx, deck_y + 1, lz).is_air()
            && canvas.get(lx, deck_y + 2, lz).is_air()
        {
            canvas.set(lx, deck_y + 1, lz, p.cobble_wall);
            canvas.set(lx, deck_y + 2, lz, p.spruce_fence);
            canvas.set(lx, deck_y + 3, lz, p.spruce_fence);
            canvas.set(lx, deck_y + 4, lz, p.sea_lantern);
            canvas.set(lx, deck_y + 5, lz, p.quartz_slab);
        }
    }

    // 4. Concealed Ambient Floor Lanterns under crisp Carpets across outer garden & side walks
    for &(lx, lz, carpet) in &[
        (-8, 12, p.carpet_white),
        (8, 12, p.carpet_white),
        (-14, 0, p.carpet_lb),
        (14, 0, p.carpet_lb),
        (-9, -11, p.carpet_cyan),
        (9, -11, p.carpet_cyan),
        (-18, -11, p.carpet_white),
        (18, -11, p.carpet_white),
        (-18, 11, p.carpet_white),
        (18, 11, p.carpet_white),
    ] {
        if is_full_standable_solid(canvas.get(lx, deck_y, lz).block_id())
            && canvas.get(lx, deck_y + 1, lz).is_air()
        {
            canvas.set(lx, deck_y, lz, p.sea_lantern);
            canvas.set(lx, deck_y + 1, lz, carpet);
        }
    }

    // 5. Wildflowers scattered organically ONLY on open GRASS tiles outside main paved walkways!
    for x in -22i32..=22 {
        for z in -20i32..=20 {
            let h = coord_hash(x, 0, z, 8821);
            if !h.is_multiple_of(9) {
                continue;
            }
            if canvas.get(x, deck_y, z).block_id() == block::GRASS
                && canvas.get(x, deck_y + 1, z).is_air()
                && canvas.get(x, deck_y + 2, z).is_air()
            {
                let flower = match (h / 9) % 4 {
                    0 => p.blue_orchid,
                    1 => p.white_tulip,
                    2 => p.yellow_flower,
                    _ => p.red_flower,
                };
                canvas.set(x, deck_y + 1, z, flower);
            }
        }
    }
}

/// Builds a sleek, tall-trunked compact courtyard Birch or Oak sky tree (`canopy radius <= 2.1`,
/// 100% no-decay `| 4` leaves) that never intrudes into alcoves, arches, or sightlines.
#[allow(clippy::too_many_arguments)]
fn build_compact_sky_tree(
    canvas: &mut MapCanvas,
    p: &SkyPalette,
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
                let d = (f64::from(dx * dx + dz * dz) + f64::from(dy * dy) * 1.45).sqrt();
                if d > 2.15 {
                    continue;
                }
                let wx = x + dx;
                let wy = crown_y + dy;
                let wz = z + dz;
                let h = coord_hash(wx, wy, wz, seed);
                if d > 1.8 && h.is_multiple_of(3) {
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

/// Returns `true` if `block_id` can serve as a walkable floor tile (full standable solid, stairs, or slabs).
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

/// Returns `true` if `block_id` allows a player to step into or fall through the block cell.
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
/// `y` while all 4 cardinal neighbors `(x±1, z)` and `(x, z±1)` have walkable floor blocks within
/// `y-1..=y+1` and passable headroom above them.
pub fn find_unguarded_interior_1x1_void_holes(canvas: &MapCanvas) -> Vec<BlockPos> {
    if canvas.blocks.is_empty() {
        return Vec::new();
    }
    let (min_x, max_x, min_z, max_z) = canvas.xz_bounds();
    let (min_y, max_y) = canvas.y_bounds();
    let mut holes = Vec::new();

    for x in (min_x + 1)..max_x {
        for z in (min_z + 1)..max_z {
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

/// Seals any remaining unguarded interior 1×1 straight-through void hole with matching solid surface & support.
fn seal_interior_void_pinholes(canvas: &mut MapCanvas, p: &SkyPalette) {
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
            canvas.set_if_air(pos.x, pos.y - 2, pos.z, p.stone);
        }
    }
}

// ============================================================================
// PASS 9: AUTHORITATIVE HARD INVARIANT ANCHORS
// ============================================================================

fn stamp_authoritative_invariants(canvas: &mut MapCanvas, p: &SkyPalette) {
    let deck_y = SKYWARS_LOBBY_DECK_Y;

    // 1. Spawn Medallion `(0.5, 65.0, 12.5)` -> solid gold floor at `(0, 64, 12)` + 3×3 apron + >= 6 open air
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            let sx = dx;
            let sz = 12 + dz;
            if !is_full_standable_solid(canvas.get(sx, deck_y, sz).block_id()) {
                canvas.set(sx, deck_y, sz, p.quartz);
            }
            for y in (deck_y + 1)..=(deck_y + 6) {
                canvas.set(sx, y, sz, BlockState::AIR);
            }
        }
    }
    canvas.set(0, deck_y, 12, p.gold);

    // 2. All 5 Elevated NPC Pedestals (`y = 65` solid top, `y = 66..=74` pure open air!)
    for &(nx, nz, top_id, top_meta, _) in &ELEVATED_NPC_THEMES {
        canvas.set(nx, deck_y, nz, p.sea_lantern);
        canvas.set(nx, deck_y + 1, nz, BlockState::new(top_id, top_meta));
        for y in (deck_y + 2)..=(deck_y + 10) {
            canvas.set(nx, y, nz, BlockState::AIR);
        }
    }
    // `goto_main` flush return medallion `(0.5, 65.0, 20.5)` -> `(0, 64, 20)` emerald + `y = 65..=74` pure air!
    canvas.set(0, deck_y, 20, p.emerald);
    for y in (deck_y + 1)..=(deck_y + 10) {
        canvas.set(0, y, 20, BlockState::AIR);
    }

    // 3. Interactive alcove stations guaranteed with solid base & open air above chests!
    canvas.set(KITS_ANVIL.x, KITS_ANVIL.y, KITS_ANVIL.z, p.anvil);
    canvas.set(KITS_CRAFTING.x, KITS_CRAFTING.y, KITS_CRAFTING.z, p.crafting_table);
    canvas.set(KITS_CHEST.x, deck_y, KITS_CHEST.z, p.oak_planks);
    canvas.place_chest(KITS_CHEST, Direction::East, false);

    canvas.set(PERKS_ENCHANT_TABLE.x, deck_y, PERKS_ENCHANT_TABLE.z, p.sea_lantern);
    canvas.set(
        PERKS_ENCHANT_TABLE.x,
        PERKS_ENCHANT_TABLE.y,
        PERKS_ENCHANT_TABLE.z,
        p.enchant_table,
    );
    canvas.set(PERKS_ENDER_CHEST.x, deck_y, PERKS_ENDER_CHEST.z, p.obsidian);
    canvas.place_chest(PERKS_ENDER_CHEST, Direction::West, true);
    canvas.set(PERKS_BREWING_STAND.x, 65, PERKS_BREWING_STAND.z, p.quartz_chiseled);
    canvas.set(
        PERKS_BREWING_STAND.x,
        PERKS_BREWING_STAND.y,
        PERKS_BREWING_STAND.z,
        p.brewing_stand,
    );

    canvas.set(REPLAY_ENDER_CHEST.x, deck_y, REPLAY_ENDER_CHEST.z, p.obsidian);
    canvas.place_chest(REPLAY_ENDER_CHEST, Direction::East, true);
    canvas.set(REPLAY_JUKEBOX.x, REPLAY_JUKEBOX.y, REPLAY_JUKEBOX.z, p.jukebox);

    // 4. Authoritative Parkour jump corridors & pad tops (zero head-bonk obstacles!)
    let mut route = Vec::with_capacity(1 + SKYWARS_LOBBY_PARKOUR_PADS.len());
    route.push(SKYWARS_LOBBY_PARKOUR_TAKEOFF);
    route.extend_from_slice(&SKYWARS_LOBBY_PARKOUR_PADS);
    for pair in route.windows(2) {
        let prev = pair[0];
        let next = pair[1];
        let x0 = prev.min_x.min(next.min_x);
        let x1 = prev.max_x_exclusive().max(next.max_x_exclusive());
        let z0 = prev.min_z.min(next.min_z);
        let z1 = prev.max_z_exclusive().max(next.max_z_exclusive());
        for x in x0..x1 {
            for z in z0..z1 {
                let on_summit = (x - PARKOUR_SUMMIT_CENTER.0).pow(2)
                    + (z - PARKOUR_SUMMIT_CENTER.2).pow(2)
                    <= 16;
                // Preserve the south launch balustrade along `(22..=23, 65, 6)` so only the clean
                // `Takeoff` pad (`x = 22..=23, z = 3..=4`) opens toward Pad 1 while keeping y >= 66 clear!
                let is_south_launch_rail = prev.y == deck_y && x <= 23 && z >= 6;
                let clear_lo = if on_summit {
                    PARKOUR_SUMMIT_CENTER.1 + 1
                } else if is_south_launch_rail {
                    next.y + 1
                } else {
                    prev.y + 1
                };
                for y in clear_lo..=(next.y + 4) {
                    canvas.set(x, y, z, BlockState::AIR);
                }
            }
        }
    }
    stamp_skywars_parkour_pad(canvas, p, SKYWARS_LOBBY_PARKOUR_TAKEOFF, false);
    for (idx, &pad) in SKYWARS_LOBBY_PARKOUR_PADS.iter().enumerate() {
        let is_summit = idx == SKYWARS_LOBBY_PARKOUR_PADS.len() - 1;
        stamp_skywars_parkour_pad(canvas, p, pad, is_summit);
        for dx in 0..pad.size_x {
            for dz in 0..pad.size_z {
                for cy in (pad.y + 1)..=(pad.y + 4) {
                    canvas.set(pad.min_x + dx, cy, pad.min_z + dz, BlockState::AIR);
                }
            }
        }
    }

    // 5. Guarantee Active Sky Beacon 3×3 bases & pure clear sky beams (`y + 1..=120`)
    for &(bpos, tint_meta) in &SKY_BEACONS {
        canvas.set_pos(bpos, p.beacon);
        for y in (bpos.y + 1)..=120 {
            if y == bpos.y + 1 {
                canvas.set(bpos.x, y, bpos.z, BlockState::new(block::STAINED_GLASS, tint_meta));
            } else {
                canvas.set(bpos.x, y, bpos.z, BlockState::AIR);
            }
        }
    }
}

// ============================================================================
// EXHAUSTIVE STRUCTURAL, PROTOCOL, SIGHTLINE & LIGHTING VERIFICATION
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
    let steps = (dist * 12.0).ceil().max(1.0) as i32;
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

/// Validates every hard protocol (`1.8.9–26.4.1`), footprint, chunk-budget, attachment/no-floating,
/// TileEntity, spawn, 6-NPC pedestal/headroom/sightline, parkour reachability, beacon beam,
/// interior 1×1 void-hole, and real-chunk lighting invariant on `canvas`.
pub fn verify_skywars_lobby_invariants(canvas: &MapCanvas) -> Result<(), String> {
    if canvas.blocks.is_empty() {
        return Err("skywars_lobby canvas is empty".to_string());
    }

    let mut chunks: HashSet<ChunkPos> = HashSet::new();

    for (&pos, &state) in &canvas.blocks {
        // 1. Strict spatial bounds & decorative underside floor (`y >= 42`, below void_y = 60.5)
        if pos.x.abs() > SKYWARS_LOBBY_MAX_ABS_XZ || pos.z.abs() > SKYWARS_LOBBY_MAX_ABS_XZ {
            return Err(format!(
                "block {pos:?} exceeds strict footprint |x|,|z| <= {SKYWARS_LOBBY_MAX_ABS_XZ}"
            ));
        }
        if pos.y < 42 {
            return Err(format!(
                "block {pos:?} descends below y=42 lower scenery floor"
            ));
        }
        chunks.insert(pos.chunk_pos());

        let id = state.block_id();
        let meta = state.metadata();

        // 2. Strict 1.8.9–26.4.1 (`blocks_fwd.bin`) block ID & metadata validity
        if id > 197 || meta > 15 || block::block_name(id).is_none() {
            return Err(format!(
                "invalid non-1.8.9 block state id={id} meta={meta} at {pos:?}"
            ));
        }

        // 3. Leaves MUST carry no-decay bit (meta & 4 != 0)
        if matches!(id, block::LEAVES | block::LEAVES2) && (meta & 4) == 0 {
            return Err(format!("leaves at {pos:?} missing no-decay bit (meta={meta})"));
        }

        // 4. Chests & Ender Chests MUST have facing 2..=5 and open air directly above
        if matches!(id, block::CHEST | block::ENDER_CHEST) {
            if !(2..=5).contains(&meta) {
                return Err(format!(
                    "chest/ender_chest at {pos:?} invalid facing meta={meta}"
                ));
            }
            if !canvas.get(pos.x, pos.y + 1, pos.z).is_air() {
                return Err(format!(
                    "chest/ender_chest at {pos:?} must have open air directly above"
                ));
            }
        }

        // 5. ZERO floating banners, signs, torches, buttons, fences/walls, carpets, flowers, snow, sand!
        if id == block::STANDING_BANNER {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !is_full_standable_solid(below) {
                return Err(format!("floating standing banner at {pos:?} (below={below})"));
            }
            if !canvas.get(pos.x, pos.y + 1, pos.z).is_air() {
                return Err(format!("standing banner clipped above at {pos:?}"));
            }
            if !canvas
                .block_entities
                .get(&pos)
                .is_some_and(|be| be.id == "Banner")
            {
                return Err(format!("standing banner at {pos:?} missing Banner TileEntity"));
            }
        } else if id == block::WALL_BANNER {
            let back_dir = match meta {
                2 => Direction::South,
                3 => Direction::North,
                4 => Direction::East,
                5 => Direction::West,
                _ => return Err(format!("wall banner invalid meta={meta} at {pos:?}")),
            };
            let backing = canvas.get_pos(pos.offset(back_dir)).block_id();
            if !block::is_solid(backing) || block::is_transparent(backing) {
                return Err(format!(
                    "floating wall banner at {pos:?} (meta={meta}) missing solid opaque backing (id={backing})"
                ));
            }
            if !canvas.get(pos.x, pos.y - 1, pos.z).is_air() {
                return Err(format!("wall banner at {pos:?} clips into block below"));
            }
            if !canvas
                .block_entities
                .get(&pos)
                .is_some_and(|be| be.id == "Banner")
            {
                return Err(format!("wall banner at {pos:?} missing Banner TileEntity"));
            }
        } else if id == block::WALL_SIGN {
            let back_dir = match meta {
                2 => Direction::South,
                3 => Direction::North,
                4 => Direction::East,
                5 => Direction::West,
                _ => return Err(format!("wall sign invalid meta={meta} at {pos:?}")),
            };
            let backing = canvas.get_pos(pos.offset(back_dir)).block_id();
            if !is_full_standable_solid(backing) {
                return Err(format!(
                    "floating wall sign at {pos:?} (meta={meta}) missing solid backing (id={backing})"
                ));
            }
            if !canvas
                .block_entities
                .get(&pos)
                .is_some_and(|be| be.id == "Sign")
            {
                return Err(format!("wall sign at {pos:?} missing Sign TileEntity"));
            }
        } else if id == block::STANDING_SIGN {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !is_full_standable_solid(below) {
                return Err(format!("floating standing sign at {pos:?} (below={below})"));
            }
            if !canvas
                .block_entities
                .get(&pos)
                .is_some_and(|be| be.id == "Sign")
            {
                return Err(format!("standing sign at {pos:?} missing Sign TileEntity"));
            }
        } else if id == block::TORCH {
            let support = match meta {
                1 => canvas.get(pos.x - 1, pos.y, pos.z).block_id(),
                2 => canvas.get(pos.x + 1, pos.y, pos.z).block_id(),
                3 => canvas.get(pos.x, pos.y, pos.z - 1).block_id(),
                4 => canvas.get(pos.x, pos.y, pos.z + 1).block_id(),
                5 => canvas.get(pos.x, pos.y - 1, pos.z).block_id(),
                _ => return Err(format!("torch invalid meta={meta} at {pos:?}")),
            };
            if !is_full_standable_solid(support) {
                return Err(format!("floating torch at {pos:?} (meta={meta}, support={support})"));
            }
        } else if matches!(id, block::STONE_BUTTON | block::WOODEN_BUTTON) {
            let support = match meta & 0x07 {
                1 => canvas.get(pos.x - 1, pos.y, pos.z).block_id(),
                2 => canvas.get(pos.x + 1, pos.y, pos.z).block_id(),
                3 => canvas.get(pos.x, pos.y, pos.z - 1).block_id(),
                4 => canvas.get(pos.x, pos.y, pos.z + 1).block_id(),
                5 => canvas.get(pos.x, pos.y - 1, pos.z).block_id(),
                0 => canvas.get(pos.x, pos.y + 1, pos.z).block_id(),
                _ => return Err(format!("button invalid meta={meta} at {pos:?}")),
            };
            if !is_full_standable_solid(support) {
                return Err(format!("floating button at {pos:?} (meta={meta})"));
            }
        } else if matches!(
            id,
            block::FENCE
                | block::SPRUCE_FENCE
                | block::BIRCH_FENCE
                | block::JUNGLE_FENCE
                | block::DARK_OAK_FENCE
                | block::ACACIA_FENCE
                | block::NETHER_BRICK_FENCE
                | block::COBBLESTONE_WALL
        ) {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(below) {
                return Err(format!("floating fence/wall id={id} at {pos:?} (below={below})"));
            }
        } else if id == block::CARPET {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(below) {
                return Err(format!("floating carpet at {pos:?} (below={below})"));
            }
        } else if matches!(id, block::RED_FLOWER | block::YELLOW_FLOWER) {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !matches!(below, block::GRASS | block::DIRT) {
                return Err(format!("flower at {pos:?} on invalid soil block_id={below}"));
            }
        } else if matches!(id, block::FLOWER_POT | block::BREWING_STAND | block::SKULL | block::BED)
        {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !is_full_standable_solid(below) {
                return Err(format!(
                    "block id={id} at {pos:?} missing solid full-cube support below (id={below})"
                ));
            }
        } else if matches!(id, block::SAND | block::GRAVEL) {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(below) {
                return Err(format!("unsupported gravity block id={id} at {pos:?}"));
            }
        } else if id == block::SNOW_LAYER {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(below) || below == block::SNOW_LAYER {
                return Err(format!("floating/stacked snow layer at {pos:?} (below={below})"));
            }
        } else if matches!(id, block::LAVA | block::FLOWING_LAVA) {
            return Err(format!("unexpected lava hazard at {pos:?} in skywars_lobby"));
        }
    }

    if chunks.len() > SKYWARS_LOBBY_MAX_CHUNKS {
        return Err(format!(
            "chunk count {} exceeds budget {SKYWARS_LOBBY_MAX_CHUNKS}",
            chunks.len()
        ));
    }

    // 6. Zero orphaned TileEntities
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

    // 7. Spawn floor & >= 4 air headroom
    let (sx, sy, sz, _, _) = SKYWARS_LOBBY_SPAWN;
    let spawn_bx = sx.floor() as i32;
    let spawn_by = sy.floor() as i32;
    let spawn_bz = sz.floor() as i32;
    let spawn_floor = canvas.get(spawn_bx, spawn_by - 1, spawn_bz).block_id();
    if !is_full_standable_solid(spawn_floor) {
        return Err(format!(
            "spawn floor at ({spawn_bx}, {}, {spawn_bz}) not solid (id={spawn_floor})",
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

    // 8. All 6 SkyWars Lobby NPC pedestals: solid floor right below (`y - 1`), >= 4 pure air above,
    //    >= 3.0 pairwise spacing, and 100% unobstructed sightline from Spawn!
    if SKYWARS_LOBBY_NPC_SPOTS.len() != 6 {
        return Err(format!(
            "expected exactly 6 SkyWars Lobby NPCs, found {}",
            SKYWARS_LOBBY_NPC_SPOTS.len()
        ));
    }
    let spawn_eye = (sx, sy + 1.62, sz);
    for (i, &(id, nx, ny, nz, _)) in SKYWARS_LOBBY_NPC_SPOTS.iter().enumerate() {
        let bx = nx.floor() as i32;
        let by = ny.floor() as i32;
        let bz = nz.floor() as i32;
        let ped_id = canvas.get(bx, by - 1, bz).block_id();
        if !is_full_standable_solid(ped_id) {
            return Err(format!(
                "NPC '{id}' pedestal at ({bx}, {}, {bz}) not standable solid (id={ped_id})",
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
        if !has_unobstructed_sightline(canvas, spawn_eye, (nx, ny + 1.2, nz)) {
            return Err(format!(
                "NPC '{id}' at ({nx}, {ny}, {nz}) sightline obstructed from spawn"
            ));
        }
        for &(other_id, ox, _, oz, _) in &SKYWARS_LOBBY_NPC_SPOTS[(i + 1)..] {
            let hdist = (nx - ox).hypot(nz - oz);
            if hdist < 3.0 {
                return Err(format!(
                    "NPCs '{id}' and '{other_id}' spacing {hdist:.2} < 3.0 blocks"
                ));
            }
        }
    }

    // 9. Active Sky Beacons verified (3×3 mineral pyramid + clear sky beam y+1..=120)
    for &(bpos, _) in &SKY_BEACONS {
        if canvas.get_pos(bpos).block_id() != block::BEACON {
            return Err(format!("missing Beacon at {bpos:?}"));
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
                        "Beacon at {bpos:?} missing mineral base at ({}, {}, {})",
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

    // 10. East Wing Sky-Parkour vanilla reachability (`dy <= +1`, edge gap `<= 3.5`, solid pads, clear headroom)
    let mut route = Vec::with_capacity(1 + SKYWARS_LOBBY_PARKOUR_PADS.len());
    route.push(SKYWARS_LOBBY_PARKOUR_TAKEOFF);
    route.extend_from_slice(&SKYWARS_LOBBY_PARKOUR_PADS);
    for (idx, pair) in route.windows(2).enumerate() {
        let prev = pair[0];
        let next = pair[1];
        let dy = next.y - prev.y;
        let gap = prev.horizontal_edge_gap(next);
        if dy > 1 {
            return Err(format!("parkour jump {idx} unreachable dy={dy} (> +1)"));
        }
        if gap > 3.5 {
            return Err(format!(
                "parkour jump {idx} unreachable horizontal gap {gap:.2} (> 3.5)"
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

    // 11. Real-chunk sky + block lighting audit across entire walkable plaza, Gazebo, alcoves,
    //     North Overlook, South Gateway & Parkour Summit (ZERO dark tiles, effective light >= 10!)
    let world = World::new(
        "verify_skywars_lobby",
        Arc::new(EmptyGenerator::new()),
        None,
        Difficulty::Peaceful,
        Dimension::Overworld,
    );
    canvas.flush_to_world(&world);

    let deck_y = SKYWARS_LOBBY_DECK_Y;
    for x in -24i32..=24 {
        for z in -24i32..=23 {
            if is_full_standable_solid(canvas.get(x, deck_y, z).block_id())
                && canvas.get(x, deck_y + 1, z).is_air()
            {
                let (sky, blk) = world.get_light_levels(BlockPos::new(x, deck_y + 1, z));
                if sky.max(blk) < 10 {
                    return Err(format!(
                        "dark walkable tile at ({x}, {}, {z}): sky={sky}, blk={blk} (< 10)",
                        deck_y + 1
                    ));
                }
            }
        }
    }
    let (psx, psy, psz) = PARKOUR_SUMMIT_CENTER;
    for dx in -3i32..=3 {
        for dz in -3i32..=3 {
            let wx = psx + dx;
            let wz = psz + dz;
            if is_full_standable_solid(canvas.get(wx, psy, wz).block_id())
                && canvas.get(wx, psy + 1, wz).is_air()
            {
                let (sky, blk) = world.get_light_levels(BlockPos::new(wx, psy + 1, wz));
                if sky.max(blk) < 10 {
                    return Err(format!(
                        "dark Parkour Summit tile at ({wx}, {}, {wz}): sky={sky}, blk={blk} (< 10)",
                        psy + 1
                    ));
                }
            }
        }
    }

    // 12. ZERO unguarded interior 1×1 straight-through void holes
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
    use std::collections::{HashMap, VecDeque};

    #[test]
    fn skywars_lobby_satisfies_all_invariants_and_budgets() {
        let canvas = build_skywars_lobby_canvas();
        verify_skywars_lobby_invariants(&canvas).expect("skywars_lobby invariants must pass");

        let (min_x, max_x, min_z, max_z) = canvas.xz_bounds();
        let (min_y, max_y) = canvas.y_bounds();
        let unique_ids = canvas.unique_block_ids();
        let chunks: HashSet<ChunkPos> = canvas.blocks.keys().map(|p| p.chunk_pos()).collect();

        assert!(min_x >= -SKYWARS_LOBBY_MAX_ABS_XZ && max_x <= SKYWARS_LOBBY_MAX_ABS_XZ);
        assert!(min_z >= -SKYWARS_LOBBY_MAX_ABS_XZ && max_z <= SKYWARS_LOBBY_MAX_ABS_XZ);
        assert!(
            chunks.len() <= SKYWARS_LOBBY_MAX_CHUNKS,
            "chunk count {} exceeded budget {}",
            chunks.len(),
            SKYWARS_LOBBY_MAX_CHUNKS
        );
        assert!(
            (42..=52).contains(&min_y),
            "expected floating underside/cloud scenery within y=42..=52, got min_y={min_y}"
        );
        assert!(
            max_y >= 92,
            "expected soaring North Portal Arch & Sky-Sword crest, got max_y={max_y}"
        );
        assert!(
            unique_ids.len() >= 40,
            "expected rich SkyWars Cloudtop material palette (>= 40 IDs), got {}",
            unique_ids.len()
        );
        assert!(
            canvas.block_entities.len() >= 15,
            "expected rich 1.8.9 TileEntities (banners, signs, flower pots), got {}",
            canvas.block_entities.len()
        );
        eprintln!(
            "skywars_lobby stats: chunks={}, blocks={}, unique_ids={}, tile_entities={}, xz=({min_x}..={max_x}, {min_z}..={max_z}), y=({min_y}..={max_y})",
            chunks.len(),
            canvas.blocks.len(),
            unique_ids.len(),
            canvas.block_entities.len()
        );
    }

    #[test]
    fn skywars_lobby_critic_audit_sightlines_walkability_parkour_and_lighting() {
        let canvas = build_skywars_lobby_canvas();
        verify_skywars_lobby_invariants(&canvas).expect("skywars_lobby invariants must pass");

        let world = World::new(
            "critic_skywars_lobby",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Peaceful,
            Dimension::Overworld,
        );
        canvas.flush_to_world(&world);

        // 1. Strict 3D unobstructed sightlines (blocking on ANY non-air block!) from Spawn to all 6 NPCs
        let spawn_eye = (
            SKYWARS_LOBBY_SPAWN.0,
            SKYWARS_LOBBY_SPAWN.1 + 1.62,
            SKYWARS_LOBBY_SPAWN.2,
        );
        for &(id, nx, ny, nz, _) in SKYWARS_LOBBY_NPC_SPOTS {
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

        // 2. Real 3D walkable player BFS (dy <= +1) + exhaustive lighting >= 10 across ALL reachable tiles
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
                        | block::STONE_SLAB
                        | block::WOODEN_SLAB
                )
        };

        let start = BlockPos::new(
            SKYWARS_LOBBY_SPAWN.0.floor() as i32,
            SKYWARS_LOBBY_SPAWN.1.floor() as i32,
            SKYWARS_LOBBY_SPAWN.2.floor() as i32,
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
        assert!(
            reachable.len() >= 1200,
            "too few reachable sanctuary tiles: {}",
            reachable.len()
        );

        let assert_reachable = |label: &str, tx: i32, ty: i32, tz: i32, rad: i32| {
            let found = reachable.keys().any(|p| {
                (p.x - tx).abs() <= rad && (p.z - tz).abs() <= rad && (p.y - ty).abs() <= 1
            });
            assert!(
                found,
                "skywars_lobby landmark '{label}' near ({tx},{ty},{tz}) unreachable"
            );
        };
        for &(id, nx, ny, nz, _) in SKYWARS_LOBBY_NPC_SPOTS {
            assert_reachable(id, nx.floor() as i32, ny.floor() as i32, nz.floor() as i32, 2);
        }
        assert_reachable("North Sky Overlook", 0, 65, -19, 2);
        assert_reachable("Kit Armory Alcove", -18, 65, -5, 1);
        assert_reachable("Perk Shrine Alcove", 18, 65, -5, 1);
        assert_reachable("Replay Observatory", -18, 65, 4, 1);
        assert_reachable("East Parkour Takeoff", 22, 65, 3, 1);

        // Exhaustive lighting >= 10 AND headroom >= 3 across EVERY reachable tile!
        for &pos in reachable.keys() {
            let (sky, blk) = world.get_light_levels(pos);
            assert!(
                sky.max(blk) >= 10,
                "dark walkable tile at {pos:?}: sky={sky}, blk={blk}"
            );
            let h2 = canvas.get(pos.x, pos.y + 2, pos.z).block_id();
            assert!(
                is_passable(h2),
                "low headroom (< 3) at {pos:?}: ceiling id={h2}"
            );
        }

        // Verify ALL 6 NPCs have 100% clear open sky headroom through y = 74!
        for &(id, nx, ny, nz, _) in SKYWARS_LOBBY_NPC_SPOTS {
            let bx = nx.floor() as i32;
            let by = ny.floor() as i32;
            let bz = nz.floor() as i32;
            for cy in by..=74 {
                assert!(
                    canvas.get(bx, cy, bz).is_air(),
                    "NPC '{id}' headroom obstructed at ({bx},{cy},{bz})"
                );
            }
        }

        // 2.5. 6-connected structural component audit: zero stray tiny floating crumbs (< 7 blocks)!
        let mut visited: HashSet<BlockPos> = HashSet::with_capacity(canvas.blocks.len());
        let mut components: Vec<usize> = Vec::new();
        for &start_pos in canvas.blocks.keys() {
            if !visited.insert(start_pos) {
                continue;
            }
            let mut cq = VecDeque::new();
            cq.push_back(start_pos);
            let mut count = 0usize;
            while let Some(cur) = cq.pop_front() {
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
                        cq.push_back(nb);
                    }
                }
            }
            components.push(count);
        }
        components.sort_unstable_by(|a, b| b.cmp(a));
        assert!(
            components.iter().all(|&sz| sz >= 7),
            "found stray tiny floating block fragment(s) in skywars_lobby: {components:?}"
        );
        eprintln!(
            "skywars_lobby critic audit: reachable_tiles={}, connected_components={} ({components:?})",
            reachable.len(),
            components.len()
        );

        // 3. Parkour 3D jump-envelope clearance (zero head-bonks!) + Summit deck reachability
        let mut route = Vec::with_capacity(1 + SKYWARS_LOBBY_PARKOUR_PADS.len());
        route.push(SKYWARS_LOBBY_PARKOUR_TAKEOFF);
        route.extend_from_slice(&SKYWARS_LOBBY_PARKOUR_PADS);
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
        // Verify Sky-Crown Summit deck walkability & lighting from Pad 10!
        let summit_start = BlockPos::new(29, 75, -6);
        let mut sum_reach: HashSet<BlockPos> = HashSet::new();
        let mut sq = VecDeque::new();
        sum_reach.insert(summit_start);
        sq.push_back(summit_start);
        while let Some(cur) = sq.pop_front() {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nxt = BlockPos::new(cur.x + dx, cur.y, cur.z + dz);
                if sum_reach.contains(&nxt) {
                    continue;
                }
                if is_walkable_floor(canvas.get(nxt.x, nxt.y - 1, nxt.z))
                    && is_passable(canvas.get(nxt.x, nxt.y, nxt.z).block_id())
                    && is_passable(canvas.get(nxt.x, nxt.y + 1, nxt.z).block_id())
                {
                    sum_reach.insert(nxt);
                    sq.push_back(nxt);
                }
            }
        }
        assert!(
            sum_reach.contains(&BlockPos::new(30, 75, -3)),
            "Parkour Sky-Crown Summit Beacon deck unreachable from Pad 10"
        );
        for &p in &sum_reach {
            let (s, b) = world.get_light_levels(p);
            assert!(
                s.max(b) >= 10,
                "dark Parkour Summit tile at {p:?}: sky={s}, blk={b}"
            );
        }

        // Verify Spawn Gazebo dome southern symmetry, Replay Observatory dome seating & North Arch springers!
        assert!(
            !canvas.get(0, 73, 16).is_air() && !canvas.get(0, 74, 17).is_air(),
            "Spawn Gazebo southern dome hemisphere and rear arch beam must remain intact"
        );
        assert!(
            !canvas.get(-21, 72, 5).is_air(),
            "Replay Observatory glass dome West rim must be seated solidly at y=72"
        );
        assert!(
            !canvas.get(-8, 82, -15).is_air() && !canvas.get(8, 82, -15).is_air(),
            "Grand North Portal Arch springers must connect 6-connectedly into twin piers"
        );

        // Verify all 4 orbiting Mini Theme Islets contain substantial sculpted structures
        for &(label, (ix, iy, iz)) in &[
            ("NW Forest Islet", ORBIT_FOREST_ISLET),
            ("NE Ice Spire Islet", ORBIT_ICE_ISLET),
            ("SW Sakura Shrine Islet", ORBIT_SAKURA_ISLET),
            ("SE Sandstone Oasis Islet", ORBIT_OASIS_ISLET),
        ] {
            let count = canvas
                .blocks
                .keys()
                .filter(|p| (p.x - ix).abs() <= 6 && (p.z - iz).abs() <= 6 && (p.y - iy).abs() <= 16)
                .count();
            assert!(
                count >= 250,
                "orbiting theme islet '{label}' unexpectedly sparse ({count} blocks)"
            );
        }
    }

    #[test]
    fn build_skywars_lobby_world_round_trips_anvil_mca() {
        let dir = tempfile::tempdir().expect("tempdir");
        let stats = build_skywars_lobby_world(dir.path()).expect("build_skywars_lobby_world");
        assert!(
            (20..=SKYWARS_LOBBY_MAX_CHUNKS).contains(&stats.chunk_count),
            "unexpected chunk count: {}",
            stats.chunk_count
        );
        assert!(stats.unique_block_ids >= 40);
        assert!(stats.tile_entities >= 15);

        let ro_world = World::new_readonly(
            "skywars_lobby_ro",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(dir.path())),
            Difficulty::Peaceful,
            Dimension::Overworld,
        );
        let prewarmed = ro_world.prewarm_existing_chunks().expect("prewarm");
        assert_eq!(prewarmed, stats.chunk_count);

        // Verify spawn & all 6 NPC pedestals persisted cleanly on disk
        let (sx, sy, sz, _, _) = SKYWARS_LOBBY_SPAWN;
        let sb = BlockPos::new(sx.floor() as i32, sy.floor() as i32, sz.floor() as i32);
        assert!(is_full_standable_solid(
            ro_world.get_block(BlockPos::new(sb.x, sb.y - 1, sb.z)).block_id()
        ));
        for dy in 0..4 {
            assert!(ro_world.get_block(BlockPos::new(sb.x, sb.y + dy, sb.z)).is_air());
        }
        for &(id, nx, ny, nz, _) in SKYWARS_LOBBY_NPC_SPOTS {
            let bx = nx.floor() as i32;
            let by = ny.floor() as i32;
            let bz = nz.floor() as i32;
            assert!(
                is_full_standable_solid(
                    ro_world.get_block(BlockPos::new(bx, by - 1, bz)).block_id()
                ),
                "on-disk NPC '{id}' missing solid pedestal"
            );
            for dy in 0..4 {
                assert!(
                    ro_world.get_block(BlockPos::new(bx, by + dy, bz)).is_air(),
                    "on-disk NPC '{id}' headroom blocked at dy={dy}"
                );
            }
        }
    }

    #[test]
    fn skywars_lobby_void_rescue_npc_yaw_launch_trim_and_perk_sign_invariants() {
        let canvas = build_skywars_lobby_canvas();
        verify_skywars_lobby_invariants(&canvas).expect("skywars_lobby invariants must pass");

        // 1. P1-1: SKYWARS_LOBBY_VOID_Y = 60.5 strictly rescues falling players above EVERY
        //    decorative lower cloud tile (`top_y < SKYWARS_LOBBY_VOID_Y - 1.0`), while EVERY
        //    walkable sanctuary deck & parkour pad sits strictly at `y >= 64`!
        assert!((SKYWARS_LOBBY_VOID_Y - 60.5).abs() < f64::EPSILON);
        for &(cx, cy, cz, rx, ry, rz, _seed) in LOWER_CLOUDS {
            let max_cloud_top_y = cy + ry.floor() as i32;
            assert!(
                f64::from(max_cloud_top_y) < SKYWARS_LOBBY_VOID_Y - 1.0,
                "lower_cloud at ({cx},{cy},{cz}) rx={rx} ry={ry} rz={rz} reaches y={max_cloud_top_y} >= SKYWARS_LOBBY_VOID_Y - 1.0 ({})",
                SKYWARS_LOBBY_VOID_Y - 1.0
            );
        }
        const {
            assert!(SKYWARS_LOBBY_DECK_Y >= 64);
            assert!(SKYWARS_LOBBY_PARKOUR_TAKEOFF.y >= 64);
        }
        for pad in std::iter::once(&SKYWARS_LOBBY_PARKOUR_TAKEOFF)
            .chain(SKYWARS_LOBBY_PARKOUR_PADS.iter())
        {
            assert!(
                pad.y >= 64,
                "parkour pad at ({},{},{}) floor y must be >= 64",
                pad.min_x,
                pad.y,
                pad.min_z
            );
        }
        // Exhaustive whole-canvas scan: ZERO standable tiles in the void-stranding trap band
        // `[SKYWARS_LOBBY_VOID_Y - 1.0, SKYWARS_LOBBY_DECK_Y)` (i.e. `y = 60..=63`)!
        for (&pos, &state) in &canvas.blocks {
            let bid = state.block_id();
            if pos.y < SKYWARS_LOBBY_DECK_Y
                && is_full_standable_solid(bid)
                && !block::is_solid(canvas.get(pos.x, pos.y + 1, pos.z).block_id())
                && !block::is_solid(canvas.get(pos.x, pos.y + 2, pos.z).block_id())
            {
                assert!(
                    f64::from(pos.y) < SKYWARS_LOBBY_VOID_Y - 1.0,
                    "void-fall stranding trap tile at {pos:?} (id={bid}): feet y={} >= void_y={SKYWARS_LOBBY_VOID_Y}",
                    pos.y + 1
                );
            }
        }

        // 2. P2-5: `sw_replays` NPC yaw cleanly oriented at -70.0° (between Spawn -56.3° and Plaza -108.4°).
        let replays_npc = SKYWARS_LOBBY_NPCS
            .iter()
            .find(|&&(id, ..)| id == "sw_replays")
            .expect("sw_replays NPC present");
        assert!(
            (replays_npc.4 - (-70.0)).abs() < 1e-4,
            "sw_replays yaw expected -70.0, got {}",
            replays_npc.4
        );

        // 3. P2-6: East Parkour overhang trimmed (`x = 24, z = 2..=4` and `x = 22..=23, z = 2, 5` are AIR),
        //    south balustrade restored along `(22..=23, 65, 6)`, and Takeoff pad intact at `x = 22..=23, z = 3..=4`.
        for z in 2i32..=4 {
            assert!(
                canvas.get(24, SKYWARS_LOBBY_DECK_Y, z).is_air(),
                "East-wing raw overhang at (24, 64, {z}) must be trimmed"
            );
        }
        for x in 22i32..=23 {
            for &z in &[2i32, 5] {
                assert!(
                    canvas.get(x, SKYWARS_LOBBY_DECK_Y, z).is_air(),
                    "East launch side overhang at ({x}, 64, {z}) must be trimmed"
                );
            }
            for z in 3i32..=4 {
                assert!(
                    is_full_standable_solid(canvas.get(x, SKYWARS_LOBBY_DECK_Y, z).block_id()),
                    "Takeoff pad at ({x}, 64, {z}) must remain solid"
                );
            }
            let rail_id = canvas.get(x, SKYWARS_LOBBY_DECK_Y + 1, 6).block_id();
            assert!(
                matches!(rail_id, block::COBBLESTONE_WALL | block::BIRCH_FENCE),
                "south launch balustrade missing at ({x}, 65, 6): found id={rail_id}"
            );
        }

        // 4. Perk Shrine wall sign at (15, 67, -1) reads "Unlock 6 Perks" (not "6 Free Perks" or "Soul Upgrades").
        let sign_pos = BlockPos::new(15, 67, -1);
        assert_eq!(canvas.get_pos(sign_pos).block_id(), block::WALL_SIGN);
        let sign_be = canvas
            .block_entities
            .get(&sign_pos)
            .expect("Perk Shrine sign block entity");
        let (_, nbt) = a05777mc_nbt::from_bytes(&sign_be.nbt).expect("valid sign NBT");
        let text2 = nbt.get_str("Text2").unwrap_or_default();
        assert!(
            text2.contains("Unlock 6 Perks"),
            "Perk Shrine sign Text2 expected 'Unlock 6 Perks', got {text2:?}"
        );
        assert!(
            !text2.contains("6 Free Perks") && !text2.contains("Soul Upgrades"),
            "Perk Shrine sign must not reference old free/soul copy: {text2:?}"
        );
    }
}
