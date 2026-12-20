//! Procedural builder for the a05777MC BedWars Hub Lobby (`maps/bw_lobby`).
//!
//! Clean-room AGPL-3.0 procedural Minecraft 1.8.9–26.4.1 compatible world builder.
//! Preserves all gameplay, NPC sightline, Ender Chest, colonnade frieze, parkour reachability,
//! and outer-void-chunk invariants across a multi-zone floating island hub:
//! - Multi-lobe floating island (`x, z ∈ [-59..=59]`) with tapered rock stalactite underside down
//!   to `y = 18`, layered rock strata, cyan crystal pockets, hanging chains, vines, and 3 waterfalls
//! - Central plaza (`y = 64`) with 6 elevated color-coded NPC pedestals (`y = 65`)
//!   and flush `bw_rush` centerpiece pad (`(0, 64, -6)`)
//! - Forecourt arcade (`z = -17`, preserving the `y = 72` frieze) opening onto a twin-fountain
//!   courtyard (`z = -18..-27`) framing the north bell-towers, rose window, and crossing spire
//! - North cathedral hall (`z = -28..-58, y = 64..124`): stair-pitched roofs, 6 gabled dormers,
//!   recessed lancet windows, rose window, BedWars monument & crystal broadsword, twin buttressed
//!   bell-towers (`(±19, 64, -31), y = 112`), and central crossing spire (`y = 124`)
//! - West observatory (`(-23, 64, 0)`) in quartz, cyan/blue glass & gold framing the `(-21, 65, 0)`
//!   Ender Chest, linked via harbor pier to a two-masted sky-galleon (`28` blocks long)
//! - East botanical parkour zone (`x = 13..33`) with entrance archway, sunken garden brook,
//!   rock cliffs (`x = 34..48`), cliffside gazebo, double-tier waterfall, and watchtower (`y = 102`)
//! - South vaulted gatehouse (`z = 19..23`), market square with fountain & stalls, reflection pond
//!   with arched footbridge, south overlook balcony (`z = 38..49`), ceremonial sky-bridge (`z = 49..58`),
//!   and South Floating Memorial Island (`z = 56..78`) featuring the open-sky `a05777` Founder Memorial
//!   Pedestal (`(0, 67, 66)`) and Marble Crescent Colonnade backdrop (`z = 74..76`)
//! - Four floating satellite islets linked by 3-block arched sky-bridges (SW & SE) and
//!   pylon-anchored chains (NW & NE), plus multi-branch oak and cherry-blossom trees

use crate::block;
use crate::lobby_statue::{
    build_south_statue_memorial, MAX_MEMORIAL_SOUTH_Z, MEMORIAL_PEDESTAL_TOP_Y,
    MEMORIAL_PEDESTAL_X, MEMORIAL_PEDESTAL_Z,
};
use crate::map_builder::{
    ParkourPad, BW_LOBBY_PARKOUR_PADS, BW_LOBBY_PARKOUR_SLIME_CUSHION, BW_LOBBY_PARKOUR_TAKEOFF,
};
use crate::original_maps::primitives::{
    biome, build_crystal_spire, build_dome, build_pagoda_roof, build_sweeping_buttress, coord_hash,
    is_full_standable_solid, organic_noise, rot_0_15_for_dir, stair_meta, LocalDir, LocalFrame,
    MapCanvas, StrataPalette,
};
use crate::world::World;
use a05777mc_types::{BlockPos, BlockState, Direction};

/// Main plaza ground deck Y coordinate (players stand at `y = 65.0`).
const DECK_Y: i32 = 64;

/// Strict horizontal footprint boundary (`[-60..=60]` stays strictly within chunks `[-4..=3]`).
const MAX_ABS_XZ: i32 = 60;

/// Exact 6 elevated NPC pedestal coordinates matching `config/lobby.toml` (NPC stands at `y = 66.0`).
const ELEVATED_NPC_PEDESTALS: [((i32, i32), u16, u8); 6] = [
    ((-10, -11), block::WOOL, 5),        // bw_solo (lime)
    ((-6, -13), block::WOOL, 3),         // bw_doubles (aqua)
    ((-2, -14), block::WOOL, 4),         // bw_quads (yellow)
    ((2, -14), block::GOLD_BLOCK, 0),    // bw_quick_join (gold)
    ((6, -13), block::DIAMOND_BLOCK, 0), // bw_stats (diamond)
    ((10, -11), block::WOOL, 14),        // bw_shop (red)
];

/// Exact flush centerpiece NPC pad matching `config/lobby.toml` (`bw_rush` stands at `y = 65.0`).
const RUSH_NPC_PAD: (i32, i32) = (0, -6);

/// Palette bundle of 1.8.9–26.4.1 safe vanilla block states shared across all architectural passes.
#[allow(dead_code)]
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
    cracked_sb: BlockState,
    chiseled_sb: BlockState,
    sb_slab: BlockState,
    sb_slab_top: BlockState,
    stone_slab: BlockState,
    cobble_wall: BlockState,
    mossy_wall: BlockState,
    quartz: BlockState,
    quartz_chiseled: BlockState,
    quartz_pillar_y: BlockState,
    quartz_slab: BlockState,
    quartz_slab_top: BlockState,
    prism_rough: BlockState,
    prism_brick: BlockState,
    prism_dark: BlockState,
    sea_lantern: BlockState,
    glowstone: BlockState,
    beacon: BlockState,
    gold: BlockState,
    diamond: BlockState,
    emerald: BlockState,
    obsidian: BlockState,
    slime: BlockState,
    iron_bars: BlockState,
    water: BlockState,
    lily_pad: BlockState,
    clay_white: BlockState,
    clay_cyan: BlockState,
    clay_lb: BlockState,
    clay_blue: BlockState,
    clay_pink: BlockState,
    clay_gray: BlockState,
    wool_white: BlockState,
    wool_red: BlockState,
    wool_cyan: BlockState,
    wool_yellow: BlockState,
    wool_pink: BlockState,
    wool_magenta: BlockState,
    glass_cyan: BlockState,
    glass_lb: BlockState,
    glass_blue: BlockState,
    glass_yellow: BlockState,
    glass_orange: BlockState,
    glass_red: BlockState,
    glass_pink: BlockState,
    glass_white: BlockState,
    pane_cyan: BlockState,
    pane_lb: BlockState,
    pane_blue: BlockState,
    pane_yellow: BlockState,
    pane_white: BlockState,
    pane_pink: BlockState,
    oak_log: BlockState,
    oak_planks: BlockState,
    oak_slab: BlockState,
    spruce_log: BlockState,
    spruce_planks: BlockState,
    spruce_slab: BlockState,
    spruce_slab_top: BlockState,
    spruce_fence: BlockState,
    dark_oak_log: BlockState,
    dark_oak_planks: BlockState,
    dark_oak_slab: BlockState,
    dark_oak_slab_top: BlockState,
    dark_oak_fence: BlockState,
    oak_fence: BlockState,
    oak_leaves: BlockState,
    spruce_leaves: BlockState,
    birch_leaves: BlockState,
    jungle_leaves: BlockState,
    dark_oak_leaves: BlockState,
    bookshelf: BlockState,
    enchant_table: BlockState,
    anvil: BlockState,
    crafting_table: BlockState,
    brewing_stand: BlockState,
    hay_y: BlockState,
    sand: BlockState,
    gravel: BlockState,
    clay_block: BlockState,
    coal_ore: BlockState,
    iron_ore: BlockState,
    gold_ore: BlockState,
    lapis_ore: BlockState,
    diamond_ore: BlockState,
    emerald_ore: BlockState,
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
            cracked_sb: BlockState::new(block::STONE_BRICK, 2),
            chiseled_sb: BlockState::new(block::STONE_BRICK, 3),
            sb_slab: BlockState::new(block::STONE_SLAB, 5),
            sb_slab_top: BlockState::new(block::STONE_SLAB, 5 | 8),
            stone_slab: BlockState::new(block::STONE_SLAB, 0),
            cobble_wall: BlockState::new(block::COBBLESTONE_WALL, 0),
            mossy_wall: BlockState::new(block::COBBLESTONE_WALL, 1),
            quartz: BlockState::new(block::QUARTZ_BLOCK, 0),
            quartz_chiseled: BlockState::new(block::QUARTZ_BLOCK, 1),
            quartz_pillar_y: BlockState::new(block::QUARTZ_BLOCK, 2),
            quartz_slab: BlockState::new(block::STONE_SLAB, 7),
            quartz_slab_top: BlockState::new(block::STONE_SLAB, 7 | 8),
            prism_rough: BlockState::new(block::PRISMARINE, 0),
            prism_brick: BlockState::new(block::PRISMARINE, 1),
            prism_dark: BlockState::new(block::PRISMARINE, 2),
            sea_lantern: BlockState::new(block::SEA_LANTERN, 0),
            glowstone: BlockState::new(block::GLOWSTONE, 0),
            beacon: BlockState::new(block::BEACON, 0),
            gold: BlockState::new(block::GOLD_BLOCK, 0),
            diamond: BlockState::new(block::DIAMOND_BLOCK, 0),
            emerald: BlockState::new(block::EMERALD_BLOCK, 0),
            obsidian: BlockState::new(block::OBSIDIAN, 0),
            slime: BlockState::new(block::SLIME_BLOCK, 0),
            iron_bars: BlockState::new(block::IRON_BARS, 0),
            water: BlockState::new(block::WATER, 0),
            lily_pad: BlockState::new(block::WATERLILY, 0),
            clay_white: BlockState::new(block::STAINED_HARDENED_CLAY, 0),
            clay_cyan: BlockState::new(block::STAINED_HARDENED_CLAY, 9),
            clay_lb: BlockState::new(block::STAINED_HARDENED_CLAY, 3),
            clay_blue: BlockState::new(block::STAINED_HARDENED_CLAY, 11),
            clay_pink: BlockState::new(block::STAINED_HARDENED_CLAY, 6),
            clay_gray: BlockState::new(block::STAINED_HARDENED_CLAY, 7),
            wool_white: BlockState::new(block::WOOL, 0),
            wool_red: BlockState::new(block::WOOL, 14),
            wool_cyan: BlockState::new(block::WOOL, 9),
            wool_yellow: BlockState::new(block::WOOL, 4),
            wool_pink: BlockState::new(block::WOOL, 6),
            wool_magenta: BlockState::new(block::WOOL, 2),
            glass_cyan: BlockState::new(block::STAINED_GLASS, 9),
            glass_lb: BlockState::new(block::STAINED_GLASS, 3),
            glass_blue: BlockState::new(block::STAINED_GLASS, 11),
            glass_yellow: BlockState::new(block::STAINED_GLASS, 4),
            glass_orange: BlockState::new(block::STAINED_GLASS, 1),
            glass_red: BlockState::new(block::STAINED_GLASS, 14),
            glass_pink: BlockState::new(block::STAINED_GLASS, 6),
            glass_white: BlockState::new(block::STAINED_GLASS, 0),
            pane_cyan: BlockState::new(block::STAINED_GLASS_PANE, 9),
            pane_lb: BlockState::new(block::STAINED_GLASS_PANE, 3),
            pane_blue: BlockState::new(block::STAINED_GLASS_PANE, 11),
            pane_yellow: BlockState::new(block::STAINED_GLASS_PANE, 4),
            pane_white: BlockState::new(block::STAINED_GLASS_PANE, 0),
            pane_pink: BlockState::new(block::STAINED_GLASS_PANE, 6),
            oak_log: BlockState::new(block::LOG, 0),
            oak_planks: BlockState::new(block::PLANKS, 0),
            oak_slab: BlockState::new(block::WOODEN_SLAB, 0),
            spruce_log: BlockState::new(block::LOG, 1),
            spruce_planks: BlockState::new(block::PLANKS, 1),
            spruce_slab: BlockState::new(block::WOODEN_SLAB, 1),
            spruce_slab_top: BlockState::new(block::WOODEN_SLAB, 1 | 8),
            spruce_fence: BlockState::new(block::SPRUCE_FENCE, 0),
            dark_oak_log: BlockState::new(block::LOG2, 1),
            dark_oak_planks: BlockState::new(block::PLANKS, 5),
            dark_oak_slab: BlockState::new(block::WOODEN_SLAB, 5),
            dark_oak_slab_top: BlockState::new(block::WOODEN_SLAB, 5 | 8),
            dark_oak_fence: BlockState::new(block::DARK_OAK_FENCE, 0),
            oak_fence: BlockState::new(block::FENCE, 0),
            // Always set no-decay bit (| 4) on all leaves!
            oak_leaves: BlockState::new(block::LEAVES, 4),
            spruce_leaves: BlockState::new(block::LEAVES, 5),
            birch_leaves: BlockState::new(block::LEAVES, 6),
            jungle_leaves: BlockState::new(block::LEAVES, 7),
            dark_oak_leaves: BlockState::new(block::LEAVES2, 5),
            bookshelf: BlockState::new(block::BOOKSHELF, 0),
            enchant_table: BlockState::new(block::ENCHANTING_TABLE, 0),
            anvil: BlockState::new(block::ANVIL, 0),
            crafting_table: BlockState::new(block::CRAFTING_TABLE, 0),
            brewing_stand: BlockState::new(block::BREWING_STAND, 0),
            hay_y: BlockState::new(block::HAY_BLOCK, 0),
            sand: BlockState::new(block::SAND, 0),
            gravel: BlockState::new(block::GRAVEL, 0),
            clay_block: BlockState::new(block::CLAY, 0),
            coal_ore: BlockState::new(block::COAL_ORE, 0),
            iron_ore: BlockState::new(block::IRON_ORE, 0),
            gold_ore: BlockState::new(block::GOLD_ORE, 0),
            lapis_ore: BlockState::new(block::LAPIS_ORE, 0),
            diamond_ore: BlockState::new(block::DIAMOND_ORE, 0),
            emerald_ore: BlockState::new(block::EMERALD_ORE, 0),
        }
    }

    const fn rock_strata(&self) -> StrataPalette {
        StrataPalette {
            sub_surface: self.dirt,
            deep_primary: self.stone,
            deep_secondary: self.andesite,
            accent: self.mossy_cobble,
            tip: Some(self.cobble),
        }
    }
}

#[inline]
const fn stair(id: u16, ascend: Direction, upside_down: bool) -> BlockState {
    BlockState::new(id, stair_meta(ascend, upside_down))
}

/// Populates `world` with the procedural BedWars Hub Lobby (`bw_lobby`),
/// including all blocks, 1.8.9 block entities (banners, flower pots, signs), and forest biome.
/// Callers (`map_builder::build_bw_lobby*`) invoke `world.recalculate_all_lighting()` immediately after.
pub fn populate_bw_lobby(world: &World) {
    let canvas = build_lobby_canvas();
    verify_lobby_invariants(&canvas);
    let edits: Vec<(BlockPos, BlockState)> =
        canvas.blocks.iter().map(|(&p, &s)| (p, s)).collect();
    let bes: Vec<(BlockPos, Option<crate::chunk::ChunkBlockEntity>)> = canvas
        .block_entities
        .iter()
        .map(|(&p, be)| (p, Some(be.clone())))
        .collect();
    world.set_blocks_and_entities_batch(&edits, &bes);
    world.fill_biome(canvas.biome_id);
}

/// Builds the full deterministic `bw_lobby` [`MapCanvas`] in memory.
pub fn build_lobby_canvas() -> MapCanvas {
    let p = Palette::new();
    let mut canvas = MapCanvas::new(biome::FOREST);

    // Pass 1: Multi-lobe floating sky-island with deep tapered stalactite crags down to y = 18
    sculpt_main_citadel_island(&mut canvas, &p);

    // Pass 2: Central Royal Sunburst Plaza, avenues & proudly raised 6-NPC pedestals
    build_central_sunburst_plaza(&mut canvas, &p);

    // Pass 3: Airy z=-17 Forecourt Arcade, Sunlit Twin-Fountain Courtyard & Monumental Cathedral (z=-28..-58)
    build_forecourt_and_grand_cathedral(&mut canvas, &p);

    // Pass 4: West Celestial Quartz/Cyan Observatory, Ender Shrine, Pier & Hero Two-Masted Sky-Galleon
    build_west_celestial_observatory_and_galleon(&mut canvas, &p);

    // Pass 5: East Botanical Parkour Sanctuary, Rugged Vertical Cliffs, Foaming Waterfall & Watchtower
    build_east_cliffside_waterfall_sanctuary(&mut canvas, &p);

    // Pass 6: South Deep Vaulted Gatehouse, Fountain Market Square, Koi Pond & Twin-Pavilion Overlook
    build_south_promenade_market_and_gardens(&mut canvas, &p);

    // Pass 6B: NW Royal Alchemist Gazebo, NE Sakura Tea Pavilion & Organic Connecting Footpaths
    build_meadow_sanctuaries_and_footpaths(&mut canvas, &p);

    // Pass 7: Four Rocky-Crag Satellite Islets, Walkable 3-Wide Arched Sky-Bridges & Arcane Chains
    build_floating_satellite_islets(&mut canvas, &p);

    // Pass 8: Sculpted Multi-Branch Organic Trees, Cliff Parapets, Street Lamps & Wildflowers
    decorate_landscape_trees_and_parapets(&mut canvas, &p);

    // Pass 8B: South Overlook Gateway Obelisks, Ceremonial Sky-Bridge & `a05777` Memorial Island
    build_south_statue_memorial(&mut canvas);

    // Pass 9: Authoritative stamp of every hard gameplay/NPC/EnderChest/Colonnade/Parkour anchor
    stamp_hard_invariant_anchors(&mut canvas, &p);

    canvas
}

// ============================================================================
// PASS 1: ORGANIC MULTI-LOBE FLOATING ISLAND & DEEP CRAGGY STALACTITES (y=18)
// ============================================================================

fn main_island_field(x: i32, z: i32) -> f64 {
    let fx = f64::from(x);
    let fz = f64::from(z);

    // Central core
    let core = 1.0 - ((fx / 39.5).powi(2) + (fz / 39.5).powi(2)).sqrt();
    // Extended North Cathedral Promontory (cleanly supports z = -28..-58 Cathedral & Apse!)
    let north = 1.0 - ((fx / 29.0).powi(2) + ((fz + 34.0) / 25.5).powi(2)).sqrt();
    // West Celestial Observatory Promontory
    let west = 1.0 - (((fx + 22.0) / 18.0).powi(2) + (fz / 18.5).powi(2)).sqrt();
    // East Cliffside Sanctuary & Watchtower Promontory
    let east = 1.0 - (((fx - 26.0) / 22.5).powi(2) + ((fz - 2.0) / 24.5).powi(2)).sqrt();
    // South Grand Overlook Promontory
    let south = 1.0 - ((fx / 24.5).powi(2) + ((fz - 28.0) / 21.5).powi(2)).sqrt();
    // NW & NE Garden Terraces (host the Alchemist's Gazebo & Sakura Tea Pavilion cleanly!)
    let nw_terrace = 1.0 - (((fx + 27.0) / 13.5).powi(2) + ((fz + 26.0) / 12.5).powi(2)).sqrt();
    let ne_terrace = 1.0 - (((fx - 28.0) / 13.5).powi(2) + ((fz + 26.0) / 12.5).powi(2)).sqrt();

    let base = core
        .max(north)
        .max(west)
        .max(east)
        .max(south)
        .max(nw_terrace)
        .max(ne_terrace);

    let dist = fx.hypot(fz);
    let noise_amp = ((dist - 22.0) / 20.0).clamp(0.0, 1.0) * 0.065;
    let angle = fz.atan2(fx);
    let scallop = (angle * 7.0).sin() * 0.45
        + (angle * 11.0 + 1.3).cos() * 0.35
        + organic_noise(x, z, 101) * 0.45;
    base + scallop * noise_amp
}

/// Evaluates a sharp asymmetric crag stalactite cone centered at `(cx, cz)`.
#[inline]
fn crag_cone(x: i32, z: i32, cx: f64, cz: f64, radius: f64, depth: f64) -> f64 {
    let d = (f64::from(x) - cx).hypot(f64::from(z) - cz);
    if d >= radius {
        0.0
    } else {
        depth * (1.0 - d / radius).powf(1.55)
    }
}

fn sculpt_main_citadel_island(canvas: &mut MapCanvas, p: &Palette) {
    // Sculpt top deck & dramatic asymmetric craggy stalactite underside plunging to y = 18!
    for x in -54i32..=54 {
        for z in -59i32..=52 {
            let field = main_island_field(x, z);
            if field <= 0.0 {
                continue;
            }

            let h = coord_hash(x, DECK_Y, z, 313);
            let top = if field < 0.045 {
                if h.is_multiple_of(3) {
                    p.mossy_cobble
                } else if h.is_multiple_of(2) {
                    p.andesite
                } else {
                    p.stone_brick
                }
            } else {
                p.grass
            };
            canvas.set(x, DECK_Y, z, top);

            // Multi-spire asymmetric crag keel descending dramatically down to y = 18..20!
            let edge_t = (field * 4.5).clamp(0.0, 1.0);
            let cathedral_spire = crag_cone(x, z, 0.0, -40.0, 26.0, 44.0);
            let central_spire = crag_cone(x, z, -2.0, 2.0, 29.0, 41.0);
            let east_spire = crag_cone(x, z, 30.0, 6.0, 18.0, 30.0);
            let west_spire = crag_cone(x, z, -24.0, 0.0, 16.0, 27.0);
            let south_spire = crag_cone(x, z, 4.0, 32.0, 17.0, 26.0);
            let nw_tooth = crag_cone(x, z, -19.0, -31.0, 12.0, 33.0);
            let ne_tooth = crag_cone(x, z, 19.0, -31.0, 12.0, 33.0);

            let spire_keel = cathedral_spire
                .max(central_spire)
                .max(east_spire)
                .max(west_spire)
                .max(south_spire)
                .max(nw_tooth)
                .max(ne_tooth);

            // Carved jagged rock ripples & overhang grooves
            let wave = organic_noise(x, z, 202) * 3.6 + organic_noise(x * 2, z * 2, 709) * 2.1;
            let micro_tooth = if edge_t > 0.35 && coord_hash(x / 2, 0, z / 2, 919).is_multiple_of(9)
            {
                4.5
            } else {
                0.0
            };

            let depth = ((spire_keel * edge_t.powf(0.55)) + edge_t * 4.5 + wave * edge_t + micro_tooth)
                .round()
                .clamp(2.0, 46.0) as i32;

            for dy in 1..=depth {
                let y = DECK_Y - dy;
                if y < 18 {
                    break;
                }
                let vh = coord_hash(x, y, z, 557);
                // Horizontal rock strata banding for natural carved geology
                let band = (y + (organic_noise(x, z, 404) * 2.5).round() as i32).rem_euclid(7);

                // Embedded glowing cyan crystal geodes nestled deep inside rocky crevices
                let is_crystal_vein =
                    dy >= 14 && dy <= depth - 2 && vh.is_multiple_of(89) && edge_t < 0.85;

                let mat = if dy == 1 {
                    if field < 0.06 { p.cobble } else { p.dirt }
                } else if dy == 2 {
                    if vh.is_multiple_of(3) { p.coarse_dirt } else { p.dirt }
                } else if dy == depth {
                    // Jagged rocky stalactite tips
                    if vh.is_multiple_of(3) { p.cobble } else if vh.is_multiple_of(2) { p.andesite } else { p.stone }
                } else if is_crystal_vein {
                    if vh.is_multiple_of(178) { p.sea_lantern } else { p.glass_cyan }
                } else if dy >= 9 && vh.is_multiple_of(71) {
                    match (vh / 71) % 6 {
                        0 => p.diamond_ore,
                        1 => p.emerald_ore,
                        2 => p.gold_ore,
                        3 => p.lapis_ore,
                        4 => p.iron_ore,
                        _ => p.coal_ore,
                    }
                } else if band == 0 || band == 1 {
                    if vh.is_multiple_of(4) { p.mossy_cobble } else { p.andesite }
                } else if band == 4 {
                    if vh.is_multiple_of(3) { p.cobble } else { p.stone }
                } else if vh.is_multiple_of(6) {
                    p.mossy_cobble
                } else if vh.is_multiple_of(4) {
                    p.cobble
                } else {
                    p.stone
                };
                canvas.set(x, y, z, mat);
            }
        }
    }

    // Embedded glowing prismarine crystal geodes jutting dramatically from deep underside crags!
    for &(gx, gy, gz, vx, vy, vz, len) in &[
        (-14, 43, -24, -0.45, -0.85, -0.25, 7i32),
        (14, 43, -24, 0.45, -0.85, -0.25, 7),
        (-18, 46, 16, -0.45, -0.80, 0.35, 7),
        (18, 45, 18, 0.45, -0.80, 0.35, 7),
        (0, 32, -38, 0.0, -1.0, -0.2, 8),
        (0, 34, 4, 0.0, -1.0, 0.15, 7),
        (-28, 49, -12, -0.65, -0.70, -0.25, 6),
        (29, 48, -10, 0.65, -0.70, -0.25, 6),
        (-10, 44, 34, -0.25, -0.85, 0.45, 6),
        (12, 44, 34, 0.25, -0.85, 0.45, 6),
        (-24, 47, -34, -0.55, -0.75, -0.35, 6),
        (24, 47, -34, 0.55, -0.75, -0.35, 6),
    ] {
        build_crystal_spire(
            canvas,
            gx,
            gy,
            gz,
            vx,
            vy,
            vz,
            len,
            p.glass_cyan,
            p.glass_lb,
            p.sea_lantern,
        );
    }

    // Dangling iron-bar lantern chains hanging beneath rocky cliff overhangs!
    for &(cx, cz, len) in &[
        (-29, -14, 7),
        (29, -16, 8),
        (-21, 27, 7),
        (27, 21, 6),
        (-9, -49, 9),
        (9, -49, 9),
        (-36, -2, 6),
        (42, 4, 7),
    ] {
        let mut bottom_y = DECK_Y;
        for y in (19..=DECK_Y).rev() {
            if !canvas.get(cx, y, cz).is_air() {
                bottom_y = y;
            }
        }
        if bottom_y < DECK_Y - 4 {
            for dy in 1..=len {
                let py = bottom_y - dy;
                if py >= 18 {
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

    // Strictly block-attached cliffside vines draping upper rock overhangs
    for x in -50i32..=50 {
        for z in -56i32..=48 {
            let field = main_island_field(x, z);
            if !(0.01..=0.14).contains(&field) || !coord_hash(x, 0, z, 811).is_multiple_of(8) {
                continue;
            }
            let hang_len = 3 + (coord_hash(x, 1, z, 812) % 6) as i32;
            for &(dx, dz, vine_meta) in &[(1, 0, 2u8), (-1, 0, 8u8), (0, 1, 4u8), (0, -1, 1u8)] {
                let vx = x + dx;
                let vz = z + dz;
                if !canvas.get(vx, DECK_Y - 1, vz).is_air() {
                    continue;
                }
                for dy in 1..=hang_len {
                    let y = DECK_Y - dy;
                    let support = canvas.get(x, y, z).block_id();
                    if matches!(
                        support,
                        block::STONE
                            | block::COBBLESTONE
                            | block::MOSSY_COBBLESTONE
                            | block::DIRT
                            | block::STONE_BRICK
                    ) && canvas.get(vx, y, vz).is_air()
                    {
                        canvas.set(vx, y, vz, BlockState::new(block::VINE, vine_meta));
                    } else {
                        break;
                    }
                }
                break;
            }
        }
    }
}

// ============================================================================
// PASS 2: CENTRAL ROYAL SUNBURST PLAZA & PROUDLY RAISED 6-NPC PEDESTALS
// ============================================================================

fn build_central_sunburst_plaza(canvas: &mut MapCanvas, p: &Palette) {
    // 1. Flat, expansive Royal Sunburst Plaza at DECK_Y = 64 (r <= 16.2)
    // Keeping the entire NPC forecourt at y = 64 lets all 6 colorful y = 65 NPC pedestals POP!
    for x in -17i32..=17 {
        for z in -17i32..=16 {
            let dist = f64::from(x * x + z * z).sqrt();
            if dist > 16.4 && z > -16 {
                continue;
            }
            let ax = x.abs();
            let az = z.abs();
            let on_cardinal = ax <= 1 || az <= 1;
            let on_diag = (ax - az).abs() <= 1 && dist <= 13.0;
            let mat = if x == 0 && z == 0 {
                p.gold
            } else if dist <= 2.3 {
                if ax == 1 && az == 1 { p.sea_lantern } else { p.quartz_chiseled }
            } else if (3.5..=4.6).contains(&dist) {
                if on_cardinal {
                    p.gold
                } else if (ax + az) % 2 == 0 {
                    p.prism_dark
                } else {
                    p.clay_cyan
                }
            } else if (8.0..=9.1).contains(&dist) {
                if on_cardinal || on_diag { p.sea_lantern } else { p.prism_brick }
            } else if (12.8..=15.6).contains(&dist) && z < -8 {
                // Highlighted Grand NPC Arc Carpet flush at y = 64 (dark prismarine & gold border!)
                if dist < 13.5 || dist > 15.1 {
                    p.prism_dark
                } else if (x + z).rem_euclid(4) == 0 {
                    p.sea_lantern
                } else {
                    p.quartz
                }
            } else if (14.4..=16.2).contains(&dist) {
                if (x + z).rem_euclid(5) == 0 {
                    p.sea_lantern
                } else if (x + z).rem_euclid(2) == 0 {
                    p.prism_dark
                } else {
                    p.quartz_chiseled
                }
            } else if on_cardinal {
                if dist.round() as i32 % 4 == 0 { p.sea_lantern } else { p.quartz }
            } else if on_diag {
                p.pol_diorite
            } else if (ax + az) % 4 == 0 {
                p.pol_andesite
            } else {
                p.stone_brick
            };
            canvas.set(x, DECK_Y, z, mat);
            for y in (DECK_Y + 1)..=(DECK_Y + 12) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // 2. Cardinal Ceremonial Avenues
    for z in 14i32..=45 {
        for x in -4i32..=4 {
            let ax = x.abs();
            let mat = if ax == 4 {
                if z.rem_euclid(5) == 0 { p.sea_lantern } else { p.prism_dark }
            } else if ax == 3 {
                p.quartz
            } else if x == 0 && z.rem_euclid(4) == 0 {
                p.sea_lantern
            } else if ax <= 1 && z.rem_euclid(2) == 0 {
                p.pol_diorite
            } else {
                p.stone_brick
            };
            canvas.set(x, DECK_Y, z, mat);
        }
    }
    for x in -19i32..=-14 {
        for z in -3i32..=3 {
            let az = z.abs();
            let mat = if az == 3 {
                p.prism_dark
            } else if az == 2 {
                p.quartz
            } else if z == 0 && x.rem_euclid(3) == 0 {
                p.sea_lantern
            } else {
                p.pol_diorite
            };
            canvas.set(x, DECK_Y, z, mat);
        }
    }
    for x in 14i32..=18 {
        for z in -2i32..=2 {
            let mat = if z.abs() == 2 {
                p.prism_dark
            } else if z == 0 && x == 15 {
                p.sea_lantern
            } else {
                p.stone_brick
            };
            canvas.set(x, DECK_Y, z, mat);
        }
    }

    // 3. Elevated 6 Color-Coded NPC Pedestals (y = 65 freestanding above y = 64 plaza)
    // Each pedestal sits over a color-matched stained-glass-over-sea-lantern border flush at y = 64.
    let halo_glass_meta = [5u8, 3u8, 4u8, 1u8, 11u8, 14u8];
    for (idx, &((nx, nz), bid, meta)) in ELEVATED_NPC_PEDESTALS.iter().enumerate() {
        let jewel_glass = BlockState::new(block::STAINED_GLASS, halo_glass_meta[idx]);
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                if dx == 0 && dz == 0 {
                    canvas.set(nx, DECK_Y, nz, p.quartz_chiseled);
                } else if dx == 0 || dz == 0 {
                    // Glowing color-matched stained-glass inlay over sea-lantern!
                    canvas.set(nx + dx, DECK_Y - 1, nz + dz, p.sea_lantern);
                    canvas.set(nx + dx, DECK_Y, nz + dz, jewel_glass);
                } else {
                    canvas.set(nx + dx, DECK_Y, nz + dz, p.prism_dark);
                }
                for y in (DECK_Y + 1)..=(DECK_Y + 6) {
                    canvas.set(nx + dx, y, nz + dz, BlockState::AIR);
                }
            }
        }
        // Proudly raised 1×1×1 solid color-coded NPC block at y = 65!
        canvas.set(nx, DECK_Y + 1, nz, BlockState::new(bid, meta));
    }

    // 4. Bold Crimson-and-Gold Sunburst Rug for Flush `bw_rush` Centerpiece at (0, 64, -6)
    let (rx, rz) = RUSH_NPC_PAD;
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            if dx.abs() == 2 && dz.abs() == 2 {
                continue;
            }
            let mat = if dx == 0 && dz == 0 {
                p.wool_red
            } else if dx.abs() == 1 && dz.abs() == 1 {
                p.sea_lantern
            } else if dx.abs() <= 1 && dz.abs() <= 1 {
                p.gold
            } else if dx == 0 || dz == 0 {
                p.wool_red
            } else {
                p.prism_dark
            };
            canvas.set(rx + dx, DECK_Y, rz + dz, mat);
            for y in (DECK_Y + 1)..=(DECK_Y + 6) {
                canvas.set(rx + dx, y, rz + dz, BlockState::AIR);
            }
        }
    }
}

// ============================================================================
// PASS 3: AIRY FORECOURT ARCADE (z=-17), SUNLIT COURTYARD & CATHEDRAL (z=-28..-58)
// ============================================================================

fn build_forecourt_and_grand_cathedral(canvas: &mut MapCanvas, p: &Palette) {
    // --- 3A. Forecourt Arcade at z = -17 ---
    // Offset ahead of the Cathedral Facade (z = -28..-58) so sightlines from spawn open cleanly
    // through the arcade toward the rose window, twin bell-towers, and crossing spire.
    // HARD INVARIANT: (x, 72, -17) for x in -12..=12 = SEA_LANTERN if x%4==0 else QUARTZ_BLOCK!
    for x in -14i32..=14 {
        canvas.set(x, DECK_Y, -17, if x.abs() <= 3 { p.quartz } else { p.prism_dark });
        for y in (DECK_Y + 1)..=78 {
            canvas.set(x, y, -17, BlockState::AIR);
        }
    }
    // 6 Fluted Quartz Arcade Columns at x = ±12, ±8, ±4 (CENTRAL x = -3..=3 COMPLETELY OPEN!)
    for &px in &[-12i32, -8, -4, 4, 8, 12] {
        canvas.set(px, DECK_Y + 1, -17, p.prism_dark);
        // Sculpted stair-trimmed plinth bases on N/S faces
        canvas.set(px, DECK_Y + 1, -16, stair(block::QUARTZ_STAIRS, Direction::North, false));
        canvas.set(px, DECK_Y + 1, -18, stair(block::QUARTZ_STAIRS, Direction::South, false));
        canvas.set(px, DECK_Y + 2, -17, p.quartz_chiseled);
        for y in (DECK_Y + 3)..=70 {
            canvas.set(px, y, -17, p.quartz_pillar_y);
        }
        canvas.set(px, 71, -17, p.quartz_chiseled);
        // Inverted stair capital flares on N/S faces
        canvas.set(px, 71, -16, stair(block::QUARTZ_STAIRS, Direction::North, true));
        canvas.set(px, 71, -18, stair(block::QUARTZ_STAIRS, Direction::South, true));
    }
    // Stair-carved arch haunches curving into the y = 72 entablature frieze
    for &(ax, dir) in &[
        (-11, Direction::West),
        (-9, Direction::East),
        (-7, Direction::West),
        (-5, Direction::East),
        (-3, Direction::West),
        (3, Direction::East),
        (5, Direction::West),
        (7, Direction::East),
        (9, Direction::West),
        (11, Direction::East),
    ] {
        canvas.set(ax, 71, -17, stair(block::QUARTZ_STAIRS, dir, true));
    }
    // Exact Classical Entablature Frieze at y = 72, z = -17 (x in -12..=12)
    for x in -12i32..=12 {
        let mat = if x.rem_euclid(4) == 0 {
            p.sea_lantern
        } else if x.abs() % 2 == 1 {
            p.quartz_chiseled
        } else {
            p.quartz
        };
        canvas.set(x, 72, -17, mat);
        // Light classical cresting along y = 73 (slabs & finials, keeping central sky wide open!)
        if x.abs() == 12 || x.abs() == 8 || x.abs() == 4 {
            canvas.set(x, 73, -17, p.prism_dark);
            canvas.set(x, 74, -17, p.gold);
        } else if x.abs() > 3 {
            canvas.set(x, 73, -17, p.quartz_slab);
        } else if x == 0 {
            canvas.set(0, 73, -17, p.quartz_slab);
        }
    }
    // Flanking low parapet wings & color-coded wool pennants on the courtyard side of the arcade
    // (y = 68..71, z = -18, keeping NPC sightlines unobstructed).
    for &sx in &[-1i32, 1] {
        canvas.set(sx * 13, DECK_Y + 1, -17, p.quartz_chiseled);
        canvas.set(sx * 13, DECK_Y + 2, -17, p.sea_lantern);
        canvas.set(sx * 13, DECK_Y + 3, -17, p.quartz_slab);
    }
    for &(fx, main_wool, trim_wool) in &[
        (-12, BlockState::new(block::WOOL, 5), p.wool_yellow), // Lime/Gold (Solo)
        (-8, BlockState::new(block::WOOL, 3), p.wool_yellow),  // Aqua/Gold (Doubles)
        (-4, p.wool_yellow, p.wool_red),                       // Gold/Crimson (Quads)
        (4, p.wool_yellow, p.wool_cyan),                       // Gold/Cyan (Quick Join)
        (8, p.wool_cyan, p.wool_yellow),                       // Cyan/Gold (Stats)
        (12, p.wool_red, p.wool_yellow),                       // Crimson/Gold (Shop)
    ] {
        canvas.set(fx, 71, -18, p.gold);
        canvas.set(fx, 70, -18, main_wool);
        canvas.set(fx, 69, -18, trim_wool);
        canvas.set(fx, 68, -18, main_wool);
    }

    // --- 3B. Sunlit Royal Forecourt Courtyard (z = -18..-27, x = -15..=15) ---
    for x in -15i32..=15 {
        for z in -27i32..=-18 {
            let ax = x.abs();
            let floor = if ax <= 3 {
                // Royal Crimson & Gold Carpet leading straight through the courtyard into the Cathedral!
                if ax == 3 {
                    p.quartz
                } else if ax == 2 {
                    p.gold
                } else if x == 0 && z.rem_euclid(3) == 0 {
                    p.sea_lantern
                } else {
                    p.wool_red
                }
            } else if ax == 15 {
                p.prism_dark
            } else if (x + z).rem_euclid(2) == 0 {
                p.pol_diorite
            } else {
                p.stone_brick
            };
            canvas.set(x, DECK_Y, z, floor);
            for y in (DECK_Y + 1)..=(DECK_Y + 14) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }
    // Twin Tiered Royal Marble Water Fountains flanking the sunlit courtyard at (±9, 64, -22)!
    for &fx in &[-9i32, 9] {
        build_courtyard_fountain(canvas, p, fx, -22);
    }
    // Grand Ceremonial Quartz Staircase ascending from Courtyard (y = 64) to Cathedral Nave (y = 66) at z = -26..-28
    for x in -6i32..=6 {
        canvas.set(x, DECK_Y + 1, -26, stair(block::QUARTZ_STAIRS, Direction::North, false));
        canvas.set(x, DECK_Y + 1, -27, p.quartz);
        canvas.set(x, DECK_Y + 2, -27, stair(block::QUARTZ_STAIRS, Direction::North, false));
        if x.abs() == 6 {
            // Flanking stair banister piers with glowing finials
            canvas.set(x, DECK_Y + 1, -25, p.quartz_chiseled);
            canvas.set(x, DECK_Y + 2, -25, p.sea_lantern);
            canvas.set(x, DECK_Y + 3, -25, p.gold);
        }
    }

    // --- 3C. Monumental North Grand Sky-Cathedral (z = -28..-58, Nave Floor y = 66, Spire y = 124!) ---
    let base_y = DECK_Y + 2; // Elevated grand sanctuary floor y = 66!
    let front_z = -28i32;
    let back_z = -52i32;

    // Nave Foundation & Marble Floor (x = -12..=12, z = -28..-52)
    for x in -13i32..=13 {
        for z in back_z..=front_z {
            canvas.set(x, DECK_Y, z, p.stone_brick);
            canvas.set(x, DECK_Y + 1, z, p.stone_brick);
            let ax = x.abs();
            let floor = if ax <= 2 && (-49..=-28).contains(&z) {
                if ax == 2 {
                    p.gold
                } else if ax == 0 && z.rem_euclid(5) == 0 {
                    p.sea_lantern
                } else {
                    p.wool_red
                }
            } else if ax == 12 || z == back_z {
                p.prism_dark
            } else if ax == 7 && z.rem_euclid(4) == 0 {
                p.sea_lantern
            } else if (x + z).rem_euclid(2) == 0 {
                p.quartz
            } else {
                p.pol_diorite
            };
            canvas.set(x, base_y, z, floor);
            for y in (base_y + 1)..=(base_y + 28) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // Semicircular North Apse Floor (center (0, 66, -52), r = 7 -> reaches z = -59!)
    for x in -8i32..=8 {
        for z in -59i32..=back_z {
            let r = f64::from(x * x + (z - back_z) * (z - back_z)).sqrt();
            if r <= 7.4 {
                canvas.set(x, DECK_Y, z, p.stone_brick);
                canvas.set(x, DECK_Y + 1, z, p.stone_brick);
                let mat = if r >= 6.4 {
                    p.prism_dark
                } else if (x + z).rem_euclid(4) == 0 {
                    p.sea_lantern
                } else {
                    p.quartz
                };
                canvas.set(x, base_y, z, mat);
            }
        }
    }

    // --- 3D. Gothic Front Facade, Deep Portal & Giant Backlit Rose Window (z = -28..-29) ---
    let rose_cy = 85i32;
    let rose_r = 6.3_f64;
    for y in (base_y + 1)..=99 {
        let half_w = if y <= 81 {
            12
        } else {
            (12 - ((y - 81) * 12) / 18).max(0)
        };
        for x in -half_w..=half_w {
            let ax = x.abs();
            // Wide Gothic Pointed Entrance Portal (x = -4..=4, y = 67..77)
            let portal_top = match ax {
                0 => 77,
                1 => 77,
                2 => 76,
                3 => 75,
                4 => 73,
                _ => 0,
            };
            if ax <= 4 && y <= portal_top {
                // Carved stepped recessed stair archivolts around portal edge!
                if y == portal_top && ax >= 2 {
                    let dir = if x < 0 { Direction::West } else { Direction::East };
                    canvas.set(x, y, front_z, stair(block::QUARTZ_STAIRS, dir, true));
                    canvas.set(x, y, front_z - 1, stair(block::STONE_BRICK_STAIRS, dir, true));
                }
                continue;
            }

            let on_rake = y >= 81 && ax >= half_w - 1;
            let rd = f64::from(x).hypot(f64::from(y - rose_cy));

            if on_rake {
                // Crisp overhanging stair-trimmed Gothic bargeboard!
                let dir = if x < 0 { Direction::East } else { Direction::West };
                if ax == half_w {
                    canvas.set(x, y, front_z, stair(block::QUARTZ_STAIRS, dir, false));
                    canvas.set(x, y, front_z + 1, stair(block::QUARTZ_STAIRS, dir, false));
                    canvas.set(x, y - 1, front_z + 1, stair(block::QUARTZ_STAIRS, if x < 0 { Direction::West } else { Direction::East }, true));
                    canvas.set(x, y, front_z - 1, p.prism_dark);
                } else {
                    canvas.set(x, y, front_z, p.prism_dark);
                    canvas.set(x, y, front_z - 1, p.quartz);
                }
            } else if rd <= rose_r {
                // Recessed Rose Window at z = -29 framed by projecting z = -28 quartz tracery!
                let is_rim = rd >= rose_r - 1.1;
                let is_spoke = x == 0 || y == rose_cy || x.abs() == (y - rose_cy).abs();
                let pane = if rd <= 1.35 {
                    p.gold
                } else if is_rim {
                    p.quartz_chiseled
                } else if is_spoke {
                    if rd <= 3.6 { p.glass_yellow } else { p.quartz }
                } else if rd <= 3.2 {
                    p.glass_orange
                } else if (x + y).rem_euclid(2) == 0 {
                    p.glass_cyan
                } else {
                    p.glass_lb
                };
                canvas.set(x, y, front_z - 1, pane);
                // Projecting stone tracery ring at z = -28 for dramatic 3D depth!
                if is_rim {
                    canvas.set(x, y, front_z, p.quartz);
                }
                // Hidden interior glow behind rose hub & spokes
                if rd <= 1.6 || (is_spoke && rd > 4.2 && rd < 5.2) {
                    canvas.set(x, y, front_z - 2, p.sea_lantern);
                }
            } else {
                // 3D layered Gothic facade masonry: recessed wall at z = -29, projecting buttress ribs at z = -28!
                let is_niche = (ax == 8 || ax == 9) && (70..=78).contains(&y);
                let wall_z29 = if is_niche && ax == 8 {
                    if y == 78 { p.glass_yellow } else { p.pane_cyan }
                } else if y == 79 || y == 91 {
                    p.prism_brick
                } else if y <= 69 {
                    p.stone_brick
                } else {
                    p.quartz
                };
                canvas.set(x, y, front_z - 1, wall_z29);

                // Projecting buttress pilasters & horizontal stair cornices at z = -28
                if ax == 12 || ax == 11 || ax == 6 || ax == 5 {
                    let pilaster = if ax == 12 || ax == 5 {
                        if y % 4 == 0 { p.quartz_chiseled } else { p.quartz_pillar_y }
                    } else if y == 79 {
                        stair(block::QUARTZ_STAIRS, Direction::North, false)
                    } else {
                        p.stone_brick
                    };
                    canvas.set(x, y, front_z, pilaster);
                } else if y == 79 {
                    canvas.set(x, y, front_z, stair(block::QUARTZ_STAIRS, Direction::North, false));
                } else if y == 78 && ax == 8 {
                    canvas.set(x, y, front_z, stair(block::QUARTZ_STAIRS, Direction::North, true));
                } else if y == 69 && ax == 8 {
                    canvas.set(x, y, front_z, stair(block::STONE_BRICK_STAIRS, Direction::North, false));
                }
            }
        }
    }
    // Front Gable Pinnacles & Golden Cross Finial (y = 99..106)
    for (dy, mat) in [
        (0, p.prism_dark),
        (1, p.quartz),
        (2, p.gold),
        (3, p.sea_lantern),
        (4, p.gold),
        (5, p.iron_bars),
        (6, p.gold),
    ] {
        canvas.set(0, 99 + dy, front_z, mat);
    }
    for &sx in &[-1i32, 1] {
        // Turquoise and gold front gable shoulder spirelets
        for &(px, base_h, top_h) in &[(12, 82, 89), (9, 85, 92)] {
            for y in base_h..=top_h {
                let mat = if y == top_h {
                    p.gold
                } else if y == top_h - 1 {
                    p.sea_lantern
                } else if y == top_h - 2 || y == top_h - 3 {
                    p.prism_dark
                } else if y == base_h {
                    p.quartz_chiseled
                } else {
                    p.prism_brick
                };
                canvas.set(sx * px, y, front_z, mat);
            }
        }
        // Gold and turquoise frieze accents along the front cornice (y = 79..80)
        for dx in 5i32..=11 {
            canvas.set(
                sx * dx,
                80,
                front_z,
                if dx % 2 == 0 { p.prism_brick } else { p.gold },
            );
        }
        // Tall sculpted royal wool portal tapestries flanking the Cathedral Grand Portal!
        for y in 69i32..=75 {
            canvas.set(
                sx * 5,
                y,
                front_z + 1,
                if y == 75 {
                    p.gold
                } else if y == 72 {
                    p.wool_yellow
                } else {
                    p.wool_red
                },
            );
        }
    }

    // --- 3E. Cathedral Side Nave Walls with 2-Block-Deep Recessed Lancets & Buttresses ---
    for &sx in &[-1i32, 1] {
        let wall_x = sx * 12;
        let outer_x = sx * 13;
        let inner_x = sx * 11;
        let arcade_x = sx * 7;
        let out_dir = if sx > 0 { Direction::West } else { Direction::East };

        for z in back_z..=front_z - 1 {
            let bay = (z - back_z).rem_euclid(4);
            let is_pier = bay == 0;
            for y in (base_y + 1)..=81 {
                if is_pier {
                    canvas.set(wall_x, y, z, if y % 4 == 0 { p.quartz_chiseled } else { p.quartz_pillar_y });
                    // Stepped exterior buttress with sloped stair weathering caps!
                    if y <= 78 {
                        let mat = if y == 78 || y == 72 {
                            stair(block::STONE_BRICK_STAIRS, out_dir, false)
                        } else {
                            p.stone_brick
                        };
                        canvas.set(outer_x, y, z, mat);
                    }
                    if y <= 75 && (-50..=-30).contains(&z) {
                        canvas.set(arcade_x, y, z, if y == base_y + 1 { p.prism_dark } else { p.quartz_pillar_y });
                    }
                } else if bay == 2 && (70..=78).contains(&y) {
                    // 2-block-deep recessed stained-glass lancet window!
                    let pane = if y == 78 { p.pane_yellow } else if y % 2 == 0 { p.pane_cyan } else { p.pane_lb };
                    canvas.set(inner_x, y, z, pane);
                    if y == 78 {
                        canvas.set(wall_x, y, z, stair(block::QUARTZ_STAIRS, out_dir, true));
                    } else if y == 70 {
                        canvas.set(wall_x, y, z, stair(block::STONE_BRICK_STAIRS, out_dir, false));
                    } else {
                        canvas.set(wall_x, y, z, BlockState::AIR);
                    }
                } else {
                    let mat = if y <= base_y + 2 {
                        if y == base_y + 1 { p.prism_dark } else { p.stone_brick }
                    } else if y == 80 {
                        p.prism_brick
                    } else if y == 81 {
                        p.quartz_chiseled
                    } else {
                        p.quartz
                    };
                    canvas.set(wall_x, y, z, mat);
                }
            }
            // Side-aisle upper arcade archivolts & glowing bosses
            if (-50..=-30).contains(&z) {
                canvas.set(arcade_x, 76, z, if bay == 2 { p.sea_lantern } else { p.quartz });
                if bay == 1 {
                    canvas.set(arcade_x, 75, z, stair(block::QUARTZ_STAIRS, Direction::North, true));
                } else if bay == 3 {
                    canvas.set(arcade_x, 75, z, stair(block::QUARTZ_STAIRS, Direction::South, true));
                }
            }
        }
        // Interior wall sconces and cyan/gold diamond banners
        for z in [-31i32, -35, -39, -43, -47, -50] {
            canvas.set(inner_x, 69, z, p.sea_lantern);
            canvas.set(inner_x, 68, z, p.quartz_slab_top);
            canvas.place_standing_banner(
                BlockPos::new(sx * 10, base_y + 1, z),
                rot_0_15_for_dir(if sx > 0 { Direction::West } else { Direction::East }),
                9,
                &[("bo", 4), ("mr", 4)],
            );
        }
    }

    // --- 3F. Dark-Prismarine & Turquoise Cathedral Roof + Interior Oak Vault ---
    // Exterior uses quartz, dark prismarine, cyan, and gold; interior vault uses dark oak trusses.
    for z in (back_z - 1)..=(front_z + 1) {
        let is_rib = (z - back_z).rem_euclid(4) == 0;
        let is_end = z == front_z + 1 || z == back_z - 1;
        for step in 0i32..=13 {
            let y = 81 + step;
            let hw = 13 - step;
            for &sx in &[-1i32, 1] {
                let wx = sx * hw;
                let ascend = if sx > 0 { Direction::West } else { Direction::East };
                let under_dir = if sx > 0 { Direction::East } else { Direction::West };
                if hw == 0 {
                    continue;
                }
                if is_end || step == 0 {
                    // Crisp overhanging White Quartz Stair gable bargeboards & flared eaves!
                    canvas.set(wx, y, z, stair(block::QUARTZ_STAIRS, ascend, false));
                    canvas.set(wx, y - 1, z, stair(block::QUARTZ_STAIRS, under_dir, true));
                } else if is_rib {
                    // Projecting Stone-Brick & Quartz Gothic structural roof ribs every 4 blocks!
                    let rib_stair = if step % 3 == 0 {
                        block::QUARTZ_STAIRS
                    } else {
                        block::STONE_BRICK_STAIRS
                    };
                    canvas.set(wx, y, z, stair(rib_stair, ascend, false));
                    // Smooth inverted Gothic rib stair arch on the INTERIOR vaulted ceiling!
                    canvas.set(wx, y - 1, z, stair(block::QUARTZ_STAIRS, under_dir, true));
                } else {
                    // Regal Dark-Prismarine + Turquoise Chevron/Diamond Slate Roof Pitch!
                    let chev = ((z + step * sx).rem_euclid(6) == 0) || ((z - step * sx).rem_euclid(6) == 0);
                    let roof_mat = if step == 1 || step == 11 {
                        stair(block::STONE_BRICK_STAIRS, ascend, false)
                    } else if chev {
                        p.prism_brick
                    } else if (z + step).rem_euclid(5) == 0 {
                        p.clay_cyan
                    } else {
                        p.prism_dark
                    };
                    canvas.set(wx, y, z, roof_mat);
                    // Smooth inverted Dark-Oak & Spruce stair vault lining the INTERIOR ceiling!
                    let vault_stair = if step % 2 == 0 {
                        block::DARK_OAK_STAIRS
                    } else {
                        block::SPRUCE_STAIRS
                    };
                    canvas.set(wx, y - 1, z, stair(vault_stair, under_dir, true));
                }
            }
            if hw == 0 {
                // Gilded Royal Ridge Cresting + Interior Glowing Sea-Lantern Spine!
                canvas.set(0, y, z, p.prism_dark);
                canvas.set(0, y + 1, z, if z.rem_euclid(2) == 0 { p.gold } else { p.quartz_slab });
                canvas.set(0, y - 1, z, if z.rem_euclid(4) == 0 { p.sea_lantern } else { p.quartz });
            }
        }
    }

    // 6 Projecting Gothic Dormer Windows along the Cathedral Roof (z = -34, -41, -48)
    for &dz in &[-34i32, -41, -48] {
        for &sx in &[-1i32, 1] {
            let x = sx * 10;
            for z in (dz - 1)..=(dz + 1) {
                for y in 84..=88 {
                    let is_edge = z == dz - 1 || z == dz + 1;
                    let mat = if y == 88 {
                        p.quartz_slab
                    } else if is_edge {
                        p.quartz_pillar_y
                    } else if y == 87 {
                        p.sea_lantern
                    } else {
                        p.glass_cyan
                    };
                    canvas.set(x, y, z, mat);
                }
            }
            // Mini pitched stair gable cap over each dormer
            canvas.set(x, 88, dz - 1, stair(block::QUARTZ_STAIRS, Direction::South, false));
            canvas.set(x, 88, dz + 1, stair(block::QUARTZ_STAIRS, Direction::North, false));
            canvas.set(x, 89, dz, p.prism_dark);
            canvas.set(x, 90, dz, p.gold);
        }
    }

    // --- 3G. Semicircular North Apse Sanctuary Wall & Half-Cupola (z = -52..-59) ---
    for x in -7i32..=7 {
        for z in -59i32..=back_z {
            let r = f64::from(x * x + (z - back_z) * (z - back_z)).sqrt();
            if (6.3..=7.4).contains(&r) {
                let is_rib = x == 0 || x.abs() == 4 || x.abs() == 6;
                for y in (base_y + 1)..=81 {
                    let mat = if is_rib {
                        p.quartz_pillar_y
                    } else if (70..=78).contains(&y) {
                        if y == 78 { p.glass_yellow } else if y % 2 == 0 { p.glass_cyan } else { p.glass_lb }
                    } else if y == 81 {
                        p.prism_dark
                    } else {
                        p.stone_brick
                    };
                    canvas.set(x, y, z, mat);
                }
            }
        }
    }
    for dy in 0i32..=8 {
        for x in -7i32..=7 {
            for z in -59i32..=back_z {
                let hr = f64::from(x * x + (z - back_z) * (z - back_z)).sqrt() / 7.2;
                let vr = f64::from(dy) / 8.0;
                let d = (hr * hr + vr * vr).sqrt();
                if (0.85..=1.06).contains(&d) {
                    let is_rib = x == 0 || x.abs() == (z - back_z).abs();
                    let mat = if dy >= 7 {
                        p.gold
                    } else if is_rib {
                        p.quartz
                    } else if (x + dy + z).rem_euclid(3) == 0 {
                        p.prism_brick
                    } else {
                        p.prism_dark
                    };
                    canvas.set(x, 81 + dy, z, mat);
                }
            }
        }
    }
    canvas.set(0, 90, back_z, p.sea_lantern);
    canvas.set(0, 91, back_z, p.gold);

    // --- 3H. Soaring Central Crossing Octagonal Lantern Spire ((0, 93..124, -41)) ---
    let scz = -41i32;
    // Lower octagonal drum with stair cornice & 4 corner spirelets (y = 93..98)
    for y in 93i32..=98 {
        for dx in -5i32..=5 {
            for dz in -5i32..=5 {
                let d = f64::from(dx * dx + dz * dz).sqrt();
                if (4.2..=5.4).contains(&d) {
                    let is_corner = dx.abs() == 5 || dz.abs() == 5;
                    let mat = if y == 93 || y == 98 {
                        p.quartz
                    } else if !is_corner && (94..=97).contains(&y) {
                        p.glass_cyan
                    } else {
                        p.prism_dark
                    };
                    canvas.set(dx, y, scz + dz, mat);
                }
            }
        }
    }
    for &(px, pz) in &[(-4, -4), (4, -4), (-4, 4), (4, 4)] {
        for y in 97i32..=104 {
            canvas.set(px, y, scz + pz, if y == 104 { p.gold } else if y == 103 { p.sea_lantern } else { p.quartz_pillar_y });
        }
    }
    // Open-windowed Gothic lantern belfry (y = 99..106) with stair arches & beacon core
    for y in 99i32..=106 {
        for dx in -4i32..=4 {
            for dz in -4i32..=4 {
                let ax = dx.abs();
                let az = dz.abs();
                if ax + az > 6 {
                    continue;
                }
                let on_wall = ax == 4 || az == 4 || ax + az == 6;
                if on_wall {
                    let is_arch = (ax <= 1 || az <= 1) && (100..=104).contains(&y);
                    if !is_arch {
                        let mat = if y == 99 || y == 106 {
                            p.quartz_chiseled
                        } else if (ax == 4 && az == 2) || (az == 4 && ax == 2) {
                            p.quartz_pillar_y
                        } else {
                            p.prism_brick
                        };
                        canvas.set(dx, y, scz + dz, mat);
                    }
                }
            }
        }
        if (100..=105).contains(&y) {
            canvas.set(0, y, scz, if y == 102 { p.beacon } else { p.sea_lantern });
            for &(ox, oz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
                canvas.set(ox, y, scz + oz, p.glass_lb);
            }
        }
    }
    // Tall, needle-sharp prismarine & gold Gothic spire soaring to y = 124!
    for dy in 0i32..=17 {
        let y = 107 + dy;
        if dy >= 13 {
            canvas.set(
                0,
                y,
                scz,
                match dy {
                    13 => p.prism_dark,
                    14 => p.gold,
                    15 => p.sea_lantern,
                    16 => p.gold,
                    _ => p.gold,
                },
            );
            if dy == 16 {
                canvas.set(-1, y, scz, p.gold);
                canvas.set(1, y, scz, p.gold);
            }
            continue;
        }
        let r = (3.9 * (1.0 - f64::from(dy) / 13.5)).max(0.0);
        let ir = r.ceil() as i32;
        for dx in -ir..=ir {
            for dz in -ir..=ir {
                let d = f64::from(dx * dx + dz * dz).sqrt();
                if d <= r + 0.35 && (dy >= 9 || d >= r - 1.1) {
                    let mat = if dx == 0 || dz == 0 {
                        if dy % 3 == 0 { p.gold } else { p.quartz }
                    } else if dy % 2 == 0 {
                        p.prism_dark
                    } else {
                        p.prism_brick
                    };
                    canvas.set(dx, y, scz + dz, mat);
                }
            }
        }
    }

    // --- 3I. Interior Centerpiece: Heroic Royal BedWars Monument & Crystal Broadsword ---
    build_cathedral_bedwars_monument(canvas, p, base_y, -43);

    // --- 3J. Twin Buttressed Bell-Towers ((±19, 64, -31), rising to y = 112) ---
    // Positioned symmetrically at x = ±19, z = -31 framing the north skyline from spawn.
    build_grand_bell_tower(canvas, p, -19, -31, 1);
    build_grand_bell_tower(canvas, p, 19, -31, -1);

    // --- 3K. Rear Castle Turrets ((±15, 64, -52), rising to y = 98) ---
    build_rear_cathedral_turret(canvas, p, -15, -52);
    build_rear_cathedral_turret(canvas, p, 15, -52);
}

fn build_courtyard_fountain(canvas: &mut MapCanvas, p: &Palette, cx: i32, cz: i32) {
    // Octagonal quartz & stair basin (r = 3)
    for dx in -3i32..=3 {
        for dz in -3i32..=3 {
            let ax = dx.abs();
            let az = dz.abs();
            if ax + az > 4 {
                continue;
            }
            let on_rim = ax == 3 || az == 3 || ax + az == 4;
            if on_rim {
                canvas.set(cx + dx, DECK_Y, cz + dz, p.prism_dark);
                let rim_mat = if ax == 3 && dz == 0 {
                    stair(block::QUARTZ_STAIRS, if dx > 0 { Direction::West } else { Direction::East }, false)
                } else if az == 3 && dx == 0 {
                    stair(block::QUARTZ_STAIRS, if dz > 0 { Direction::North } else { Direction::South }, false)
                } else {
                    p.quartz_slab
                };
                canvas.set(cx + dx, DECK_Y + 1, cz + dz, rim_mat);
            } else {
                let bed = if dx == 0 && dz == 0 { p.sea_lantern } else { p.prism_brick };
                canvas.place_safe_water(cx + dx, DECK_Y, cz + dz, bed);
            }
        }
    }
    // Central tiered quartz pedestal & sparkling fountain jet!
    canvas.set(cx, DECK_Y, cz, p.quartz_chiseled);
    canvas.set(cx, DECK_Y + 1, cz, p.quartz_pillar_y);
    canvas.set(cx, DECK_Y + 2, cz, p.sea_lantern);
    canvas.set(cx, DECK_Y + 3, cz, p.quartz_slab);
    canvas.set(cx, DECK_Y + 4, cz, p.water);
    for &(ox, oz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
        canvas.set(cx + ox, DECK_Y + 1, cz + oz, p.water);
    }
}

fn build_cathedral_bedwars_monument(canvas: &mut MapCanvas, p: &Palette, base_y: i32, cz: i32) {
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            if dx.abs() + dz.abs() > 6 {
                continue;
            }
            let mat = if dx.abs() == 4 || dz.abs() == 4 || dx.abs() + dz.abs() == 6 {
                p.quartz_slab
            } else if dx.abs() == 3 || dz.abs() == 3 {
                p.gold
            } else {
                p.quartz
            };
            canvas.set(dx, base_y + 1, cz + dz, mat);
        }
    }
    let bed_y = base_y + 2;
    for &bx in &[-2i32, 2] {
        for &bz in &[cz - 2, cz + 2] {
            canvas.set(bx, bed_y, bz, p.dark_oak_log);
            canvas.set(bx, bed_y + 1, bz, p.dark_oak_log);
            canvas.set(bx, bed_y + 2, bz, p.gold);
        }
    }
    for bx in -1i32..=1 {
        canvas.set(bx, bed_y, cz - 2, p.dark_oak_planks);
        canvas.set(bx, bed_y + 1, cz - 2, p.gold);
        canvas.set(bx, bed_y + 2, cz - 2, p.dark_oak_slab);
    }
    for bx in -2i32..=2 {
        for bz in (cz - 1)..=(cz + 2) {
            if bx.abs() == 2 && bz == cz + 2 {
                continue;
            }
            canvas.set(bx, bed_y, bz, p.dark_oak_planks);
            if bx.abs() <= 1 {
                canvas.set(bx, bed_y + 1, bz, if bz == cz - 1 { p.wool_white } else { p.wool_red });
            } else if bz <= cz + 1 {
                canvas.set(bx, bed_y + 1, bz, p.wool_red);
            }
        }
    }
    canvas.set(0, base_y + 1, cz + 3, p.sea_lantern);

    // Towering Floating Crystal Broadsword behind the Royal Bed (z = cz - 5)
    let sz = cz - 5;
    canvas.set(0, base_y + 3, sz, p.gold);
    canvas.set(0, base_y + 4, sz, p.dark_oak_log);
    canvas.set(0, base_y + 5, sz, p.dark_oak_log);
    for dx in -3i32..=3 {
        canvas.set(dx, base_y + 6, sz, if dx == 0 { p.diamond } else { p.gold });
        if dx.abs() == 3 {
            canvas.set(dx, base_y + 7, sz, p.gold);
        }
    }
    for y in (base_y + 7)..=(base_y + 18) {
        canvas.set(0, y, sz, if y % 3 == 0 { p.sea_lantern } else { p.diamond });
        if y <= base_y + 16 {
            canvas.set(-1, y, sz, p.glass_lb);
            canvas.set(1, y, sz, p.glass_lb);
        }
    }
    canvas.set(0, base_y + 19, sz, p.glass_white);
}

/// Builds a richly detailed 3D buttressed Gothic Bell-Tower rising to `y = 112` with corner
/// stepped pilasters, 2-block-deep recessed stair-arched lancet windows, corbeled balconies,
/// golden bell belfry, tall stair-tapered spire, and dual flying buttresses bracing the Nave!
fn build_grand_bell_tower(
    canvas: &mut MapCanvas,
    p: &Palette,
    cx: i32,
    cz: i32,
    inward_x: i32,
) {
    // 1. Flared Stone-Brick & Quartz Bastion Base (y = 64..74, 9×9 with corner buttresses!)
    for y in DECK_Y..=74 {
        for dx in -4i32..=4 {
            for dz in -4i32..=4 {
                let ax = dx.abs();
                let az = dz.abs();
                if ax == 4 && az == 4 {
                    continue;
                }
                let on_edge = ax == 4 || az == 4 || (ax == 3 && az == 3);
                if y == DECK_Y {
                    canvas.set(cx + dx, y, cz + dz, p.stone_brick);
                } else if y == DECK_Y + 1 && !on_edge {
                    canvas.set(
                        cx + dx,
                        y,
                        cz + dz,
                        if (dx + dz).rem_euclid(3) == 0 { p.sea_lantern } else { p.quartz },
                    );
                }
                if y > DECK_Y && on_edge {
                    let is_door = (ax <= 1 || az <= 1) && (DECK_Y + 2..=DECK_Y + 6).contains(&y);
                    if is_door {
                        // Carved stair archivolts over open ground arches!
                        if y == DECK_Y + 6 && (ax == 1 || az == 1) {
                            let dir = if ax == 1 {
                                if dx < 0 { Direction::West } else { Direction::East }
                            } else if dz < 0 {
                                Direction::North
                            } else {
                                Direction::South
                            };
                            canvas.set(cx + dx, y, cz + dz, stair(block::QUARTZ_STAIRS, dir, true));
                        } else {
                            canvas.set(cx + dx, y, cz + dz, BlockState::AIR);
                        }
                    } else {
                        let mat = if ax == 3 && az == 3 {
                            p.quartz_pillar_y
                        } else if y == 74 {
                            // Sloped stair weathering stepping into mid-shaft!
                            if ax == 4 {
                                stair(block::QUARTZ_STAIRS, if dx > 0 { Direction::West } else { Direction::East }, false)
                            } else if az == 4 {
                                stair(block::QUARTZ_STAIRS, if dz > 0 { Direction::North } else { Direction::South }, false)
                            } else {
                                p.quartz
                            }
                        } else if y == DECK_Y + 1 || y == 73 {
                            p.prism_dark
                        } else if (dx + dz + y).rem_euclid(5) == 0 {
                            p.cracked_sb
                        } else {
                            p.stone_brick
                        };
                        canvas.set(cx + dx, y, cz + dz, mat);
                    }
                }
            }
        }
    }
    for dx in -3i32..=3 {
        for dz in -3i32..=3 {
            canvas.set(cx + dx, 74, cz + dz, if dx == 0 && dz == 0 { p.sea_lantern } else { p.stone_brick });
        }
    }

    // 2. Sculpted Mid-Shaft (y = 75..90) with 2-Block-Deep Recessed Lancets & Stepped Corner Pilasters!
    for y in 75i32..=90 {
        for dx in -3i32..=3 {
            for dz in -3i32..=3 {
                let ax = dx.abs();
                let az = dz.abs();
                if ax != 3 && az != 3 {
                    if y == 82 || y == 90 {
                        canvas.set(cx + dx, y, cz + dz, if dx == 0 && dz == 0 { p.sea_lantern } else { p.quartz });
                    }
                    continue;
                }
                let is_corner = ax == 3 && az == 3;
                let is_lancet = (dx == 0 || dz == 0) && ((76..=80).contains(&y) || (83..=88).contains(&y));
                if is_corner {
                    canvas.set(cx + dx, y, cz + dz, p.quartz_pillar_y);
                    // Projecting outer buttress ribs stepping inward at y = 83
                    let butt_x = if dx > 0 { 4 } else { -4 };
                    let butt_z = if dz > 0 { 4 } else { -4 };
                    if y <= 83 {
                        canvas.set(
                            cx + butt_x,
                            y,
                            cz + dz,
                            if y == 83 { stair(block::QUARTZ_STAIRS, if dx > 0 { Direction::West } else { Direction::East }, false) } else { p.stone_brick },
                        );
                        canvas.set(
                            cx + dx,
                            y,
                            cz + butt_z,
                            if y == 83 { stair(block::QUARTZ_STAIRS, if dz > 0 { Direction::North } else { Direction::South }, false) } else { p.stone_brick },
                        );
                    }
                } else if is_lancet {
                    // 2-block-deep recessed stained-glass pane window with stair sill & archivolt!
                    let in_x = cx + dx - dx.signum();
                    let in_z = cz + dz - dz.signum();
                    canvas.set(in_x, y, in_z, if y == 80 || y == 88 { p.pane_yellow } else { p.pane_cyan });
                    let out_dir = if ax == 3 {
                        if dx > 0 { Direction::West } else { Direction::East }
                    } else if dz > 0 {
                        Direction::North
                    } else {
                        Direction::South
                    };
                    if y == 76 || y == 83 {
                        canvas.set(cx + dx, y, cz + dz, stair(block::STONE_BRICK_STAIRS, out_dir, false));
                    } else if y == 80 || y == 88 {
                        canvas.set(cx + dx, y, cz + dz, stair(block::QUARTZ_STAIRS, out_dir, true));
                    } else {
                        canvas.set(cx + dx, y, cz + dz, BlockState::AIR);
                    }
                } else if y == 82 || y == 90 {
                    canvas.set(cx + dx, y, cz + dz, p.prism_dark);
                } else {
                    canvas.set(cx + dx, y, cz + dz, p.quartz);
                }
            }
        }
        // Internal beacon lighting so every lancet glows warmly
        if y == 78 || y == 86 {
            canvas.set(cx, y, cz, p.sea_lantern);
        }
    }

    // 3. Corbeled Stair Cornice & Cantilevered Belfry Gallery (y = 90..98)
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            let ax = dx.abs();
            let az = dz.abs();
            if ax == 4 && az == 4 {
                continue;
            }
            if ax == 4 || az == 4 {
                let corbel_dir = if ax == 4 {
                    if dx > 0 { Direction::West } else { Direction::East }
                } else if dz > 0 {
                    Direction::North
                } else {
                    Direction::South
                };
                canvas.set(cx + dx, 90, cz + dz, stair(block::QUARTZ_STAIRS, corbel_dir, true));
                canvas.set(cx + dx, 91, cz + dz, p.prism_dark);
                canvas.set(
                    cx + dx,
                    92,
                    cz + dz,
                    if ax == 3 || az == 3 { p.quartz_chiseled } else { p.quartz_slab },
                );
            }
        }
    }
    // Open Arched Belfry Pillars (y = 92..98) with Stair Archivolts
    for y in 92i32..=98 {
        for dx in -3i32..=3 {
            for dz in -3i32..=3 {
                let ax = dx.abs();
                let az = dz.abs();
                if ax != 3 && az != 3 {
                    continue;
                }
                let is_open = (ax <= 1 || az <= 1) && (93..=96).contains(&y);
                if is_open {
                    if y == 96 && (ax == 1 || az == 1) {
                        let dir = if ax == 1 {
                            if dx < 0 { Direction::West } else { Direction::East }
                        } else if dz < 0 {
                            Direction::North
                        } else {
                            Direction::South
                        };
                        canvas.set(cx + dx, y, cz + dz, stair(block::QUARTZ_STAIRS, dir, true));
                    } else {
                        canvas.set(cx + dx, y, cz + dz, BlockState::AIR);
                    }
                } else {
                    let mat = if ax == 3 && az == 3 {
                        p.quartz_pillar_y
                    } else if y == 98 {
                        p.prism_dark
                    } else {
                        p.quartz
                    };
                    canvas.set(cx + dx, y, cz + dz, mat);
                }
            }
        }
    }
    // Suspended Golden Bell glowing inside belfry
    canvas.set(cx, 97, cz, p.dark_oak_fence);
    canvas.set(cx, 96, cz, p.gold);
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            canvas.set(cx + dx, 94, cz + dz, if dx == 0 && dz == 0 { p.sea_lantern } else { p.gold });
            if dx == 0 || dz == 0 {
                canvas.set(cx + dx, 95, cz + dz, p.gold);
            }
        }
    }
    canvas.set(cx, 93, cz, p.sea_lantern);
    // Corner spirelets atop belfry
    for &sx in &[-3i32, 3] {
        for &sz in &[-3i32, 3] {
            canvas.set(cx + sx, 99, cz + sz, p.quartz_pillar_y);
            canvas.set(cx + sx, 100, cz + sz, p.sea_lantern);
            canvas.set(cx + sx, 101, cz + sz, p.prism_dark);
            canvas.set(cx + sx, 102, cz + sz, p.gold);
        }
    }

    // 4. Steep Stair-Trimmed Prismarine & Gold Spire (y = 99..112)
    for dy in 0i32..=13 {
        let y = 99 + dy;
        if dy >= 10 {
            canvas.set(
                cx,
                y,
                cz,
                match dy {
                    10 => p.prism_dark,
                    11 => p.gold,
                    12 => p.sea_lantern,
                    _ => p.gold,
                },
            );
            continue;
        }
        let r = (3.6 * (1.0 - f64::from(dy) / 10.8)).max(0.0);
        let ir = r.ceil() as i32;
        for dx in -ir..=ir {
            for dz in -ir..=ir {
                let d = f64::from(dx * dx + dz * dz).sqrt();
                if d <= r + 0.35 && (dy >= 7 || d >= r - 1.0) {
                    let mat = if dy == 0 && (dx.abs() == ir || dz.abs() == ir) {
                        if dx.abs() > dz.abs() {
                            stair(block::QUARTZ_STAIRS, if dx > 0 { Direction::West } else { Direction::East }, false)
                        } else {
                            stair(block::QUARTZ_STAIRS, if dz > 0 { Direction::North } else { Direction::South }, false)
                        }
                    } else if dx == 0 || dz == 0 {
                        if dy % 3 == 0 { p.quartz } else { p.prism_brick }
                    } else {
                        p.prism_dark
                    };
                    canvas.set(cx + dx, y, cz + dz, mat);
                }
            }
        }
    }

    // 5. Dual Sweeping Flying Buttresses bracing inward to the Cathedral Nave (x = ±12..±16)!
    for &bz in &[cz - 2, cz + 2] {
        build_sweeping_buttress(
            canvas,
            cx,
            74,
            bz,
            f64::from(inward_x),
            0.0,
            3.5,
            7.0,
            7.0,
            p.quartz,
            p.prism_dark,
        );
        build_sweeping_buttress(
            canvas,
            cx,
            82,
            bz,
            f64::from(inward_x),
            0.0,
            3.2,
            7.0,
            6.0,
            p.stone_brick,
            p.quartz_slab,
        );
    }

    // South-face cyan and gold wool tapestries on each bell-tower (y = 75..89)
    for &bx in &[-2i32, 2] {
        canvas.set(cx + bx, 89, cz + 4, p.gold);
        for y in 82i32..=88 {
            let mat = if y == 88 {
                p.prism_brick
            } else if y == 85 {
                p.wool_yellow
            } else {
                p.wool_cyan
            };
            canvas.set(cx + bx, y, cz + 4, mat);
        }
    }
    // Glowing turquoise & gold crest accents above the South lancets (y = 81 & y = 89)
    canvas.set(cx, 81, cz + 3, p.sea_lantern);
    canvas.set(cx - 1, 81, cz + 3, p.prism_brick);
    canvas.set(cx + 1, 81, cz + 3, p.prism_brick);
    canvas.set(cx, 89, cz + 3, p.gold);
    canvas.set(cx - 1, 89, cz + 3, p.prism_brick);
    canvas.set(cx + 1, 89, cz + 3, p.prism_brick);

    // Cyan and gold diamond banner at the south ground archway
    canvas.place_standing_banner(
        BlockPos::new(cx, DECK_Y + 2, cz + 4),
        rot_0_15_for_dir(Direction::South),
        9,
        &[("bo", 4), ("mr", 4)],
    );
}

fn build_rear_cathedral_turret(canvas: &mut MapCanvas, p: &Palette, cx: i32, cz: i32) {
    for y in DECK_Y..=87 {
        for dx in -3i32..=3 {
            for dz in -3i32..=3 {
                let d = f64::from(dx * dx + dz * dz).sqrt();
                if y == DECK_Y && d <= 3.5 {
                    canvas.set(cx + dx, y, cz + dz, p.stone_brick);
                } else if (2.3..=3.4).contains(&d) {
                    let is_window =
                        (dx == 0 || dz == 0) && ((71..=75).contains(&y) || (80..=84).contains(&y));
                    let mat = if is_window {
                        p.pane_cyan
                    } else if y == 77 || y == 87 {
                        p.prism_dark
                    } else if dx.abs() == 2 && dz.abs() == 2 {
                        p.quartz_pillar_y
                    } else {
                        p.stone_brick
                    };
                    canvas.set(cx + dx, y, cz + dz, mat);
                }
            }
        }
        if y == 73 || y == 82 {
            canvas.set(cx, y, cz, p.sea_lantern);
        }
    }
    // Overhanging stair cornice at y = 87
    for &(ox, oz, dir) in &[
        (4, 0, Direction::West),
        (-4, 0, Direction::East),
        (0, 4, Direction::North),
        (0, -4, Direction::South),
    ] {
        canvas.set(cx + ox, 87, cz + oz, stair(block::QUARTZ_STAIRS, dir, true));
    }
    for dy in 0i32..=10 {
        let y = 88 + dy;
        if dy >= 9 {
            canvas.set(cx, y, cz, if dy == 9 { p.sea_lantern } else { p.gold });
            continue;
        }
        let r = (3.5 * (1.0 - f64::from(dy) / 9.2)).max(0.0);
        let ir = r.ceil() as i32;
        for dx in -ir..=ir {
            for dz in -ir..=ir {
                if f64::from(dx * dx + dz * dz).sqrt() <= r + 0.3 {
                    canvas.set(
                        cx + dx,
                        y,
                        cz + dz,
                        if dy == 0 { p.quartz } else if (dx + dz + dy).rem_euclid(3) == 0 { p.prism_brick } else { p.prism_dark },
                    );
                }
            }
        }
    }
}

// ============================================================================
// PASS 4: WEST CELESTIAL OBSERVATORY, ENDER SHRINE & HERO TWO-MASTED GALLEON
// ============================================================================

fn build_west_celestial_observatory_and_galleon(canvas: &mut MapCanvas, p: &Palette) {
    let ocx = -23i32;
    let ocz = 0i32;

    // --- 4A. Refined Celestial Observatory Floor Mosaic (Quartz, Dark Prismarine, Cyan/Blue & Gold!) ---
    for dx in -8i32..=8 {
        for dz in -8i32..=8 {
            let r = f64::from(dx * dx + dz * dz).sqrt();
            if r > 8.3 {
                continue;
            }
            let wx = ocx + dx;
            let wz = ocz + dz;
            let mat = if r >= 7.3 {
                p.prism_dark
            } else if r <= 2.3 {
                if dx == 0 && dz == 0 {
                    p.obsidian
                } else if dx.abs() == 2 || dz.abs() == 2 {
                    p.sea_lantern
                } else {
                    p.clay_blue
                }
            } else if dx == 0 || dz == 0 || dx.abs() == dz.abs() {
                if (dx.abs() + dz.abs()) % 4 == 0 { p.sea_lantern } else { p.quartz }
            } else if (4.4..=5.4).contains(&r) {
                if (dx + dz).rem_euclid(3) == 0 { p.gold } else { p.clay_cyan }
            } else {
                p.pol_diorite
            };
            canvas.set(wx, DECK_Y, wz, mat);
            for y in (DECK_Y + 1)..=(DECK_Y + 13) {
                canvas.set(wx, y, wz, BlockState::AIR);
            }
        }
    }

    // Open Classical White Quartz Colonnade with Stair Capitals & Arched Entablature (y = 65..75)
    for &(px, pz) in &[
        (-7, -3), (-7, 3), (7, -3), (7, 3),
        (-3, -7), (3, -7), (-3, 7), (3, 7),
        (-5, -5), (-5, 5), (5, -5), (5, 5),
    ] {
        let wx = ocx + px;
        let wz = ocz + pz;
        canvas.set(wx, DECK_Y + 1, wz, p.prism_dark);
        canvas.set(wx, DECK_Y + 2, wz, p.quartz_chiseled);
        for y in (DECK_Y + 3)..=(DECK_Y + 9) {
            canvas.set(wx, y, wz, p.quartz_pillar_y);
        }
        canvas.set(wx, DECK_Y + 10, wz, p.quartz_chiseled);
        if px.abs() == 5 && pz.abs() == 5 {
            canvas.set(wx, DECK_Y + 5, wz, p.sea_lantern);
        }
    }
    // Carved Stair-Arched Cardinal Entrances (keeps 5-wide open arches + clear Ender Chest sightline!)
    for &(ax, az, dir) in &[
        (7, -2, Direction::North), (7, 2, Direction::South),
        (-7, -2, Direction::North), (-7, 2, Direction::South),
        (-2, 7, Direction::West), (2, 7, Direction::East),
        (-2, -7, Direction::West), (2, -7, Direction::East),
    ] {
        canvas.set(ocx + ax, DECK_Y + 9, ocz + az, stair(block::QUARTZ_STAIRS, dir, true));
    }

    // Ring Cornice (y = 74..75) with overhanging slab trim
    for dx in -9i32..=9 {
        for dz in -9i32..=9 {
            let r = f64::from(dx * dx + dz * dz).sqrt();
            if (6.8..=8.2).contains(&r) {
                canvas.set(
                    ocx + dx,
                    DECK_Y + 10,
                    ocz + dz,
                    if (dx + dz).rem_euclid(4) == 0 { p.sea_lantern } else { p.quartz },
                );
                canvas.set(
                    ocx + dx,
                    DECK_Y + 11,
                    ocz + dz,
                    if r >= 7.6 { p.prism_dark } else { p.prism_brick },
                );
            } else if (8.2..=9.0).contains(&r) {
                canvas.set(ocx + dx, DECK_Y + 11, ocz + dz, p.quartz_slab);
            }
        }
    }

    // Cohesive Translucent Cyan / Light-Blue / Blue Stained-Glass Celestial Dome with Quartz Ribs!
    for dy in 0i32..=9 {
        for dx in -8i32..=8 {
            for dz in -8i32..=8 {
                let hr = f64::from(dx * dx + dz * dz).sqrt() / 7.7;
                let vr = f64::from(dy) / 9.2;
                let d = (hr * hr + vr * vr).sqrt();
                if (0.86..=1.05).contains(&d) {
                    let is_rib = dx == 0 || dz == 0 || dx.abs() == dz.abs();
                    let mat = if dy >= 8 {
                        p.gold
                    } else if is_rib {
                        p.quartz
                    } else if dy <= 2 {
                        p.glass_blue
                    } else if (dx + dy + dz).rem_euclid(3) == 0 {
                        p.glass_lb
                    } else {
                        p.glass_cyan
                    };
                    canvas.set(ocx + dx, DECK_Y + 12 + dy, ocz + dz, mat);
                }
            }
        }
    }

    // Prominent Elevated Golden Equatorial Astrolabe Ring orbiting outside the dome (r = 10.2, y = 78..86)!
    for step in 0i32..80 {
        let ang = f64::from(step) * (std::f64::consts::TAU / 80.0);
        let rx = (ang.cos() * 10.2).round() as i32;
        let rz = (ang.sin() * 10.2).round() as i32;
        let ry = (ang.cos() * 3.6).round() as i32;
        let is_cardinal = step % 20 == 0;
        let mat = if is_cardinal {
            p.sea_lantern
        } else if step % 2 == 0 {
            p.gold
        } else {
            p.quartz_slab
        };
        canvas.set_if_air(ocx + rx, 82 + ry, ocz + rz, mat);
        if is_cardinal {
            canvas.set_if_air(ocx + rx, 83 + ry, ocz + rz, p.gold);
            canvas.set_if_air(ocx + rx, 81 + ry, ocz + rz, p.gold);
        }
    }

    // Slender Brass/Gold Celestial Telescope & Beacon Spire Finial crowning the Dome (y = 85..94)
    canvas.set(ocx, 85, ocz, p.quartz_chiseled);
    canvas.set(ocx, 86, ocz, p.beacon);
    canvas.set(ocx, 87, ocz, p.glass_lb);
    canvas.set(ocx, 88, ocz, p.sea_lantern);
    canvas.set(ocx, 89, ocz, p.gold);
    canvas.set(ocx, 90, ocz, p.iron_bars);
    canvas.set(ocx, 91, ocz, p.gold);
    // Angled Celestial Brass Telescope barrel pointing West-Up into the starry sky!
    for step in 1i32..=6 {
        let tx = ocx - step;
        let ty = 84 + step;
        let mat = if step == 6 {
            p.glass_lb
        } else if step % 2 == 0 {
            p.gold
        } else {
            p.prism_dark
        };
        canvas.set(tx, ty, ocz, mat);
        if step <= 3 {
            canvas.set(tx, ty + 1, ocz, p.quartz_slab);
        }
    }

    // Suspended Glowing Celestial Chandelier inside the Dome
    canvas.set(ocx, 83, ocz, p.iron_bars);
    canvas.set(ocx, 82, ocz, p.iron_bars);
    canvas.set(ocx, 81, ocz, p.gold);
    canvas.set(ocx, 80, ocz, p.sea_lantern);
    for &(ox, oz) in &[(2, 0), (-2, 0), (0, 2), (0, -2)] {
        canvas.set(ocx + ox, 80, ocz + oz, p.sea_lantern);
        canvas.set(ocx + ox / 2, 80, ocz + oz / 2, p.iron_bars);
    }

    // --- 4B. Ender Chest Shrine Altar & Arcane Library Alcoves ---
    canvas.set(-21, DECK_Y, 0, p.obsidian);
    canvas.place_chest(BlockPos::new(-21, DECK_Y + 1, 0), Direction::East, true);
    canvas.set(-24, DECK_Y + 1, 0, p.obsidian);
    canvas.set(-24, DECK_Y + 2, 0, p.enchant_table);
    canvas.set(-25, DECK_Y + 1, -2, p.gold);
    canvas.set(-25, DECK_Y + 1, 2, p.emerald);
    canvas.set(-25, DECK_Y + 1, 0, p.diamond);
    canvas.set(-23, DECK_Y + 1, -4, p.anvil);
    canvas.set(-23, DECK_Y + 1, 4, p.quartz_chiseled);
    canvas.place_flower_pot(BlockPos::new(-23, DECK_Y + 2, 4), "minecraft:red_flower", 1);
    for &sz in &[-1i32, 1] {
        for &(bx, bz) in &[(-26, sz * 3), (-26, sz * 4), (-25, sz * 5)] {
            canvas.set(bx, DECK_Y + 1, bz, p.bookshelf);
            canvas.set(bx, DECK_Y + 2, bz, p.bookshelf);
            canvas.set(bx, DECK_Y + 3, bz, p.quartz_slab);
        }
        canvas.place_standing_banner(
            BlockPos::new(-16, DECK_Y + 1, sz * 4),
            rot_0_15_for_dir(Direction::East),
            10,
            &[("bo", 4), ("mr", 4)],
        );
    }

    // --- 4C. West Sky-Harbor Pier (x = -31..-44, z = -3..=3, y = 64) ---
    for x in -44i32..=-31 {
        for z in -3i32..=3 {
            let az = z.abs();
            let deck_mat = if az == 3 {
                p.dark_oak_planks
            } else if x == -44 {
                p.quartz_chiseled
            } else if x.rem_euclid(4) == 0 && z == 0 {
                p.sea_lantern
            } else {
                p.spruce_planks
            };
            canvas.set(x, DECK_Y, z, deck_mat);
            if x == -33 || x == -37 || x == -41 || x == -44 {
                let drop = if x == -33 { 7 } else if x == -37 { 5 } else if x == -41 { 3 } else { 2 };
                if az == 3 {
                    for dy in 1..=drop {
                        canvas.set(x, DECK_Y - dy, z, p.dark_oak_log);
                    }
                    canvas.set(x, DECK_Y - 1, z - z.signum(), stair(block::DARK_OAK_STAIRS, if z > 0 { Direction::South } else { Direction::North }, true));
                } else {
                    canvas.set(x, DECK_Y - 1, z, p.spruce_slab_top);
                }
            }
            if az == 3 {
                if x == -33 || x == -38 || x == -44 {
                    canvas.set(x, DECK_Y + 1, z, p.dark_oak_log);
                    canvas.set(x, DECK_Y + 2, z, p.dark_oak_fence);
                    canvas.set(x, DECK_Y + 3, z, p.glowstone);
                    canvas.set(x, DECK_Y + 4, z, p.dark_oak_slab);
                } else {
                    canvas.set(x, DECK_Y + 1, z, p.spruce_fence);
                }
            }
        }
    }
    canvas.set(-36, DECK_Y + 1, -2, p.oak_planks);
    canvas.place_chest(BlockPos::new(-37, DECK_Y + 1, -2), Direction::South, false);
    canvas.set(-39, DECK_Y + 1, 2, p.crafting_table);
    canvas.set(-40, DECK_Y + 1, 2, p.hay_y);

    // Arched gangplank & mooring chains linking Harbor Pier (-44) to the Royal Sky-Galleon (-47)!
    for x in -46i32..=-45 {
        for z in -1i32..=1 {
            canvas.set(x, DECK_Y + 1 + if x == -46 { 1 } else { 0 }, z, p.spruce_slab);
        }
    }
    for &sz in &[-3i32, 3] {
        canvas.set(-45, DECK_Y + 2, sz, p.iron_bars);
        canvas.set(-46, DECK_Y + 3, sz, p.iron_bars);
    }

    // --- 4D. Hero Two-Masted Royal Sky-Galleon (length 28+, x ∈ [-58..-45], z ∈ [-15..=+18], y = 62..96) ---
    build_hero_two_masted_sky_galleon(canvas, p, -52, 67, 0);
}

/// Builds a dramatic 28-block-long Two-Masted Royal Sky-Galleon with sculpted stair sheer-line,
/// lantern-lit stern captain's cabin, bowsprit + jib sail, tall mainmast + foremast, crow's nests,
/// true 3D wind-billowed curved red-and-white striped sails, rigging shrouds, and glowing cyan keel!
fn build_hero_two_masted_sky_galleon(
    canvas: &mut MapCanvas,
    p: &Palette,
    cx: i32,
    keel_y: i32,
    cz: i32,
) {
    // 1. Sleek 27-block-long curved hull (dz ∈ -13..=+13) with curved sheer-line!
    for dz in -13i32..=13 {
        let t = f64::from(dz) / 13.4;
        let max_half_w = (4.6 * (1.0 - t * t).max(0.0).sqrt()).max(0.5);
        // Authentic upward sheer curve toward stern (-Z) and bow (+Z)
        let sheer = if dz <= -8 || dz >= 9 { 1 } else { 0 };
        for dy in 0i32..=(5 + sheer) {
            let level_scale = match dy {
                0 => 0.30,
                1 => 0.62,
                2 => 0.85,
                _ => 1.0,
            };
            let hw = (max_half_w * level_scale).round() as i32;
            let is_stern_cabin = dz <= -7 && dy >= 5;
            let is_bow_deck = dz >= 8 && dy >= 5;
            if dy >= 5 && !is_stern_cabin && !is_bow_deck {
                continue;
            }
            for dx in -hw..=hw {
                let on_shell = dx.abs() == hw || dz.abs() >= 12 || dy == 0;
                if dy <= 2 {
                    if on_shell {
                        let mat = if dy == 0 || (dx.abs() == hw && dz.rem_euclid(3) == 0) {
                            p.dark_oak_log
                        } else if dy == 2 && dz.rem_euclid(2) == 0 {
                            p.gold
                        } else {
                            p.spruce_planks
                        };
                        canvas.set(cx + dx, keel_y + dy, cz + dz, mat);
                    }
                } else if dy == 3 {
                    let mat = if dx.abs() == hw {
                        p.dark_oak_planks
                    } else if dx == 0 && dz.rem_euclid(4) == 0 {
                        p.sea_lantern
                    } else {
                        p.oak_planks
                    };
                    canvas.set(cx + dx, keel_y + dy, cz + dz, mat);
                } else if dy == 4 {
                    if dz <= -7 {
                        if on_shell {
                            let mat = if (dx.abs() == hw && (dz == -9 || dz == -11))
                                || (dz == -13 && dx.abs() <= 1)
                            {
                                p.glass_yellow
                            } else {
                                p.dark_oak_planks
                            };
                            canvas.set(cx + dx, keel_y + dy, cz + dz, mat);
                        } else if dx == 0 && (dz == -9 || dz == -11) {
                            canvas.set(cx, keel_y + dy, cz + dz, p.glowstone);
                        }
                    } else if on_shell {
                        let mat = if dz.rem_euclid(3) == 0 {
                            p.dark_oak_planks
                        } else if dz.rem_euclid(3) == 1 {
                            stair(block::DARK_OAK_STAIRS, if dx > 0 { Direction::West } else { Direction::East }, false)
                        } else {
                            p.spruce_fence
                        };
                        canvas.set(cx + dx, keel_y + dy, cz + dz, mat);
                    }
                } else if dy == 5 {
                    if dz <= -7 {
                        canvas.set(
                            cx + dx,
                            keel_y + dy,
                            cz + dz,
                            if on_shell { p.dark_oak_planks } else { p.spruce_planks },
                        );
                    } else if is_bow_deck {
                        canvas.set(
                            cx + dx,
                            keel_y + dy,
                            cz + dz,
                            if on_shell { p.dark_oak_slab } else { p.spruce_planks },
                        );
                    }
                } else if is_stern_cabin && on_shell {
                    canvas.set(
                        cx + dx,
                        keel_y + dy,
                        cz + dz,
                        if (dx + dz).rem_euclid(2) == 0 { p.spruce_fence } else { p.dark_oak_slab },
                    );
                }
            }
        }
    }

    // Ornate Stern Lantern Porch & Gold Trim (dz = -13)
    for &sx in &[-1i32, 0, 1] {
        canvas.set(cx + sx, keel_y + 7, cz - 12, if sx == 0 { p.glowstone } else { p.dark_oak_fence });
        if sx == 0 {
            canvas.set(cx, keel_y + 8, cz - 12, p.gold);
        }
    }

    // Sweeping Golden Prow Bowsprit extending South (+Z) to cz + 18 with glowing Hanging Prow Lantern!
    for step in 1i32..=6 {
        let by = keel_y + 4 + (step / 2);
        let bz = cz + 12 + step;
        canvas.set(cx, by, bz, if step == 6 { p.gold } else { p.dark_oak_log });
        if step == 3 {
            canvas.set(cx - 1, by, bz, p.gold);
            canvas.set(cx + 1, by, bz, p.gold);
        }
    }
    // Bright hanging Gold & Glowstone Prow Lantern dangling cleanly from the bowsprit tip!
    canvas.set(cx, keel_y + 6, cz + 18, p.iron_bars);
    canvas.set(cx, keel_y + 5, cz + 18, p.glowstone);
    canvas.set(cx, keel_y + 4, cz + 18, p.gold);

    // Glowing Cyan Prismarine Aether Levitation Keel + 3 Orbiting Crystal Rings (y = 62..66)!
    for dz in -8i32..=8 {
        canvas.set(cx, keel_y - 1, cz + dz, if dz.rem_euclid(3) == 0 { p.sea_lantern } else { p.prism_dark });
    }
    for &rz in &[cz - 7, cz, cz + 7] {
        canvas.set(cx, keel_y - 2, rz, p.sea_lantern);
        canvas.set(cx, keel_y - 3, rz, p.glass_cyan);
        canvas.set(cx, keel_y - 4, rz, p.glass_lb);
        for &(ox, oz) in &[
            (2, 0), (-2, 0), (0, 2), (0, -2),
            (1, 1), (-1, 1), (1, -1), (-1, -1),
        ] {
            canvas.set(
                cx + ox,
                keel_y - 2,
                rz + oz,
                if ox == 0 || oz == 0 { p.prism_brick } else { p.glass_cyan },
            );
        }
    }

    // --- 2. Tall Mainmast (dz = -2, rising to y = keel_y + 27 = 94!) ---
    let main_z = cz - 2;
    for dy in 4i32..=26 {
        canvas.set(cx, keel_y + dy, main_z, p.dark_oak_log);
    }
    // Crow's Nest at dy = 22
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            canvas.set(cx + dx, keel_y + 22, main_z + dz, p.dark_oak_planks);
            if dx.abs() == 1 || dz.abs() == 1 {
                canvas.set(cx + dx, keel_y + 23, main_z + dz, p.spruce_fence);
            }
        }
    }
    canvas.set(cx, keel_y + 27, main_z, p.gold);
    // Long Wind-Rippled Crimson & Gold Royal Mainmast Pennant flying aft (-Z)!
    for step in 1i32..=8 {
        let wave_x = if step == 3 || step == 4 || step == 7 { 1 } else { 0 };
        let drop_y = step / 4;
        let mat = if step % 3 == 0 {
            p.wool_yellow
        } else if step == 8 {
            p.gold
        } else {
            p.wool_red
        };
        canvas.set(cx + wave_x, keel_y + 26 - drop_y, main_z - step, mat);
        if step <= 3 {
            canvas.set(cx + wave_x, keel_y + 25 - drop_y, main_z - step, if step == 2 { p.wool_yellow } else { p.wool_red });
        }
    }
    // Mainmast Cross-Yards & Billowing 3D Curved Mainsail (dy = 8..16) + Topsail (dy = 17..21)
    build_billowing_3d_sail(canvas, p, cx, keel_y + 8, keel_y + 16, main_z, 6, 3, true);
    build_billowing_3d_sail(canvas, p, cx, keel_y + 17, keel_y + 21, main_z, 4, 2, false);

    // --- 3. Foremast (dz = +7, rising to y = keel_y + 21 = 88!) ---
    let fore_z = cz + 7;
    for dy in 4i32..=20 {
        canvas.set(cx, keel_y + dy, fore_z, p.dark_oak_log);
    }
    canvas.set(cx, keel_y + 21, fore_z, p.gold);
    // Streaming Crimson & Gold Foremast Pennant flying aft (-Z)!
    for step in 1i32..=6 {
        let wave_x = if step == 2 || step == 3 || step == 5 { -1 } else { 0 };
        let mat = if step % 2 == 0 { p.wool_yellow } else { p.wool_red };
        canvas.set(cx + wave_x, keel_y + 20 - (step / 4), fore_z - step, mat);
    }
    build_billowing_3d_sail(canvas, p, cx, keel_y + 8, keel_y + 14, fore_z, 5, 3, true);
    build_billowing_3d_sail(canvas, p, cx, keel_y + 15, keel_y + 18, fore_z, 3, 2, false);

    // Triangular White Jib Sail rigged from Foremast down to Bowsprit!
    for step in 0i32..=8 {
        let t = f64::from(step) / 8.0;
        let jz = fore_z + 2 + step;
        let top_y = (f64::from(keel_y + 15) - t * 8.0).round() as i32;
        let bot_y = (f64::from(keel_y + 8) - t * 1.5).round() as i32;
        for jy in bot_y..=top_y {
            let billow_x = if jy > bot_y && jy < top_y { 1 } else { 0 };
            canvas.set(cx + billow_x, jy, jz, if (jy + jz).rem_euclid(4) == 0 { p.wool_red } else { p.wool_white });
        }
    }

    // Rigging shrouds sloping from both sides of the hull up to the crow's nests!
    for &mast_z in &[main_z, fore_z] {
        let top_y = if mast_z == main_z { keel_y + 21 } else { keel_y + 17 };
        for &sx in &[-1i32, 1] {
            for step in 1i32..=12 {
                let t = f64::from(step) / 12.0;
                let rx = cx + (f64::from(sx * 4) * (1.0 - t)).round() as i32;
                let ry = (f64::from(keel_y + 5) + f64::from(top_y - (keel_y + 5)) * t).round() as i32;
                canvas.set_if_air(rx, ry, mast_z, p.iron_bars);
            }
        }
    }
}

/// Builds a true wind-filled 3D curved billowing red-and-white striped sail spanning `y_bot..=y_top`!
#[allow(clippy::too_many_arguments)]
fn build_billowing_3d_sail(
    canvas: &mut MapCanvas,
    p: &Palette,
    cx: i32,
    y_bot: i32,
    y_top: i32,
    mast_z: i32,
    half_span: i32,
    max_billow: i32,
    striped: bool,
) {
    // Upper & lower horizontal dark-oak yards
    for dx in -half_span..=half_span {
        canvas.set(cx + dx, y_top, mast_z, BlockState::new(block::LOG2, 1 | 4));
        canvas.set(cx + dx, y_bot, mast_z, BlockState::new(block::LOG2, 1 | 4));
    }
    let span_y = f64::from((y_top - y_bot).max(1));
    let span_x = f64::from(half_span.max(1));
    for y in (y_bot + 1)..y_top {
        let ny = f64::from(y - y_bot) / span_y; // 0..1
        let y_curve = (ny * std::f64::consts::PI).sin();
        for dx in -half_span..=half_span {
            let nx = f64::from(dx.abs()) / span_x; // 0..1
            let x_curve = (1.0 - nx * nx * 0.65).max(0.0);
            let billow = (f64::from(max_billow) * y_curve * x_curve).round() as i32;
            let mat = if striped {
                if (dx + half_span + 1).rem_euclid(2) == 0 { p.wool_red } else { p.wool_white }
            } else if dx.abs() <= 1 {
                p.wool_red
            } else {
                p.wool_white
            };
            canvas.set(cx + dx, y, mast_z + billow, mat);
        }
    }
}

// ============================================================================
// PASS 5: EAST BOTANICAL PARKOUR SANCTUARY, RUGGED CLIFFS & WATCHTOWER
// ============================================================================

fn build_east_cliffside_waterfall_sanctuary(canvas: &mut MapCanvas, p: &Palette) {
    // --- 5A. Parkour Entrance Archway at x = 15 (z = -2..=2, y = 65..70) ---
    // Strictly WEST of takeoff (x=16..18), BELOW summit (y=75), and NORTH of slime (z=3..4)!
    for &pz in &[-2i32, 2] {
        canvas.set(15, DECK_Y, pz, p.prism_dark);
        canvas.set(15, DECK_Y + 1, pz, p.quartz_chiseled);
        canvas.set(15, DECK_Y + 2, pz, p.quartz_pillar_y);
        canvas.set(15, DECK_Y + 3, pz, p.quartz_pillar_y);
        canvas.set(15, DECK_Y + 4, pz, p.quartz_chiseled);
        canvas.set(15, DECK_Y + 5, pz, p.prism_dark);
        canvas.set(15, DECK_Y + 6, pz, p.gold);
    }
    canvas.set(15, DECK_Y + 4, -1, stair(block::QUARTZ_STAIRS, Direction::North, true));
    canvas.set(15, DECK_Y + 4, 1, stair(block::QUARTZ_STAIRS, Direction::South, true));
    canvas.set(15, DECK_Y + 5, -1, p.quartz);
    canvas.set(15, DECK_Y + 5, 1, p.quartz);
    canvas.set(15, DECK_Y + 5, 0, p.sea_lantern);
    canvas.set(15, DECK_Y + 6, 0, p.quartz_slab);
    canvas.place_standing_sign(
        BlockPos::new(16, DECK_Y + 1, -1),
        rot_0_15_for_dir(Direction::West),
        ["== PARKOUR ==", "11 Sky Steps", "Reach Summit!", ">>> Jump >>>"],
    );

    // --- 5B. Botanical Sunken Stream & Reflection Pool winding under the Parkour Spiral ---
    // Central pool (x = 20..25, z = 0..4) + winding stream connecting smoothly SE into Grotto Pool!
    for x in 20i32..=25 {
        for z in 0i32..=4 {
            let on_rim = x == 20 || x == 25 || z == 0 || z == 4;
            if on_rim && !(x == 25 && (z == 2 || z == 3)) {
                canvas.set(x, DECK_Y, z, if (x + z).rem_euclid(3) == 0 { p.mossy_sb } else { p.stone_brick });
            } else {
                let bed = if (x == 22 || x == 23) && z == 2 { p.sea_lantern } else { p.prism_brick };
                canvas.place_safe_water(x, DECK_Y, z, bed);
                if (x == 21 && z == 1) || (x == 24 && z == 3) {
                    canvas.set(x, DECK_Y + 1, z, p.lily_pad);
                }
            }
        }
    }
    // Winding botanical brook from (25, 3) meandering SE to the Grotto Splash Pool at (33, 15)
    for step in 0i32..=14 {
        let t = f64::from(step) / 14.0;
        let bx = (25.0 + t * 8.0).round() as i32;
        let bz = (3.0 + t * 12.0 + (t * std::f64::consts::PI).sin() * 1.5).round() as i32;
        for ox in -1i32..=1 {
            for oz in -1i32..=1 {
                let wx = bx + ox;
                let wz = bz + oz;
                // Keep brook completely clear of ground takeoff/slime/parkour footprint edges
                if ox == 0 && oz == 0 {
                    canvas.place_safe_water(wx, DECK_Y, wz, if step % 4 == 0 { p.sea_lantern } else { p.prism_rough });
                } else if canvas.get(wx, DECK_Y, wz).block_id() == block::GRASS {
                    canvas.set(wx, DECK_Y, wz, if (wx + wz).rem_euclid(2) == 0 { p.mossy_cobble } else { p.stone_brick });
                }
            }
        }
    }

    // --- 5C. Slope-Aware Vertical Rock Cliffs (x = 34..47, z = -7..=23, y = 65..76) ---
    // Precomputes heightmap & local cardinal slope across all 4 cliff sides so stepped slopes
    // (rise >= 2 and gradient >= 1) use bare stratified rock and mossy outcrops.
    const CX0: i32 = 33;
    const CZ0: i32 = -8;
    const CW: usize = 16; // x = 33..=48
    const CH: usize = 33; // z = -8..=24
    let mut cliff_h = [0i32; CW * CH];
    for x in 34i32..=47 {
        for z in -7i32..=23 {
            if main_island_field(x, z) <= 0.03 {
                continue;
            }
            let west_cliff = ((f64::from(x) - 34.5) / 3.0).clamp(0.0, 1.0);
            let south_taper = (1.0 - ((f64::from(z - 10).abs() - 6.0).max(0.0) / 8.5)).clamp(0.0, 1.0);
            let east_taper = (1.0 - ((f64::from(x) - 43.0).max(0.0) / 4.5)).clamp(0.0, 1.0);
            let profile = west_cliff.powf(0.42) * south_taper.powf(0.55) * east_taper.powf(0.6);
            let n = organic_noise(x, z, 512) * 1.8;
            let rise = ((profile * 12.2) + n * profile).round().clamp(0.0, 12.0) as i32;
            cliff_h[(x - CX0) as usize * CH + (z - CZ0) as usize] = rise;
        }
    }
    for x in 34i32..=47 {
        for z in -7i32..=23 {
            let rise = cliff_h[(x - CX0) as usize * CH + (z - CZ0) as usize];
            if rise == 0 {
                continue;
            }
            let xi = (x - CX0) as usize;
            let zi = (z - CZ0) as usize;
            let h_e = cliff_h[(xi + 1) * CH + zi];
            let h_w = cliff_h[(xi - 1) * CH + zi];
            let h_s = cliff_h[xi * CH + (zi + 1)];
            let h_n = cliff_h[xi * CH + (zi - 1)];
            let min_nb = h_e.min(h_w).min(h_s).min(h_n);
            let max_drop = (rise - min_nb).max(0);
            // Only true flat plateau tops (or gentle rise == 1 meadow toe) get GRASS!
            // Every exposed cliff shoulder or stepped slope gets rugged bare cliff rock!
            let is_rocky_slope = rise >= 2 && max_drop >= 1;

            let top_y = DECK_Y + rise;
            for y in (DECK_Y + 1)..=top_y {
                let h = coord_hash(x, y, z, 513);
                let mat = if y == top_y {
                    if is_rocky_slope {
                        if h.is_multiple_of(3) {
                            p.mossy_cobble
                        } else if h.is_multiple_of(2) {
                            p.andesite
                        } else {
                            p.cobble
                        }
                    } else {
                        p.grass
                    }
                } else if y == top_y - 1 && !is_rocky_slope {
                    p.dirt
                } else if h.is_multiple_of(5) {
                    p.mossy_cobble
                } else if h.is_multiple_of(3) {
                    p.andesite
                } else if h.is_multiple_of(4) {
                    p.cobble
                } else {
                    p.stone
                };
                canvas.set(x, y, z, mat);
            }
            // Sculpted rocky slab/stair outcrops & clinging vines along exposed cliff slopes!
            if is_rocky_slope {
                let h = coord_hash(x, top_y, z, 519);
                if h.is_multiple_of(3) {
                    canvas.set_if_air(x, top_y + 1, z, if h.is_multiple_of(6) { p.sb_slab } else { p.stone_slab });
                }
                if max_drop >= 2 && h.is_multiple_of(4) {
                    let stair_dir = if h_w < rise {
                        Direction::East
                    } else if h_e < rise {
                        Direction::West
                    } else if h_n < rise {
                        Direction::South
                    } else {
                        Direction::North
                    };
                    canvas.set(x, top_y, z, stair(block::STONE_BRICK_STAIRS, stair_dir, false));
                }
            }
        }
    }

    // --- 5D. Cliffside Prismarine Gazebo & Wide Foaming Double-Tier Sky-Waterfall! ---
    let gcx = 40i32;
    let gcz = 12i32;
    let gy = DECK_Y + 11; // y = 75
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            let r = f64::from(dx * dx + dz * dz).sqrt();
            if r <= 4.2 {
                canvas.set(
                    gcx + dx,
                    gy,
                    gcz + dz,
                    if r >= 3.2 { p.prism_dark } else if dx == 0 && dz == 0 { p.sea_lantern } else { p.quartz },
                );
                for y in (DECK_Y + 1)..gy {
                    if canvas.get(gcx + dx, y, gcz + dz).is_air() {
                        canvas.set(gcx + dx, y, gcz + dz, p.stone);
                    }
                }
                for y in (gy + 1)..=(gy + 10) {
                    canvas.set(gcx + dx, y, gcz + dz, BlockState::AIR);
                }
            }
        }
    }
    for &(px, pz) in &[(-3, -3), (3, -3), (-3, 3), (3, 3)] {
        for y in (gy + 1)..=(gy + 4) {
            canvas.set(gcx + px, y, gcz + pz, p.quartz_pillar_y);
        }
    }
    build_dome(canvas, gcx, gy + 5, gcz, 4.3, 4.2, p.prism_dark, p.quartz, p.gold);
    canvas.set(gcx, gy + 5, gcz, p.sea_lantern);
    canvas.set(gcx, gy + 10, gcz, p.sea_lantern);
    canvas.set(gcx, gy + 11, gcz, p.gold);

    // Upper 3-Block-Wide Rocky Canyon Waterfall spilling from y = 75 into Emerald Grotto Pool (y = 64)!
    for x in 37i32..=39 {
        for z in 15i32..=17 {
            canvas.place_safe_water(x, gy, z, p.prism_brick);
        }
    }
    for y in DECK_Y..=gy {
        let wx = if y >= gy - 3 { 37 } else if y >= gy - 7 { 36 } else { 35 };
        for z in 15i32..=17 {
            canvas.set(wx, y, z, p.water);
            canvas.set(wx + 1, y, z, if y % 4 == 0 { p.sea_lantern } else { p.mossy_cobble });
            // Rocky canyon framing walls on north/south flanks
            canvas.set(wx, y, 14, p.mossy_cobble);
            canvas.set(wx, y, 18, p.andesite);
        }
        // Sparkling white/light-blue glass mist foam at cascade step ledges!
        if y == gy - 4 || y == gy - 8 || y == DECK_Y + 1 {
            canvas.set(wx - 1, y, 15, p.glass_white);
            canvas.set(wx - 1, y, 16, p.glass_lb);
            canvas.set(wx - 1, y, 17, p.glass_white);
        }
    }
    // Expanded Emerald Grotto Splash Pool (x = 31..36, z = 13..19, y = 64)
    for x in 31i32..=36 {
        for z in 13i32..=19 {
            let on_rim = x == 31 || z == 13 || z == 19;
            if on_rim {
                canvas.set(x, DECK_Y, z, if (x + z).rem_euclid(2) == 0 { p.mossy_cobble } else { p.stone_brick });
                if (x == 31 && z == 13) || (x == 31 && z == 19) {
                    canvas.set(x, DECK_Y + 1, z, p.mossy_cobble);
                    canvas.set(x, DECK_Y + 2, z, p.stone_slab);
                }
            } else {
                let bed = if x == 34 && (15..=17).contains(&z) { p.sea_lantern } else { p.prism_brick };
                canvas.place_safe_water(x, DECK_Y, z, bed);
            }
        }
    }
    // 3-Block-Wide Stone-Framed Spillway rushing out to SE Cliff Edge & Foaming Sky-Waterfall #1!
    for x in 36i32..=45 {
        for z in 16i32..=18 {
            canvas.place_safe_water(x, DECK_Y, z, p.prism_dark);
            canvas.set(x, DECK_Y + 1, z, BlockState::AIR);
        }
        canvas.set(x, DECK_Y, 15, p.stone_brick);
        canvas.set(x, DECK_Y, 19, p.stone_brick);
    }
    // Dramatic 3-Wide Foaming Cascade plunging down to y = 22 with billowy mist cloud & tapering spray!
    build_foaming_cliff_waterfall(canvas, p, 46, DECK_Y, 17, 22, true, 1);

    // --- 5E. Masterwork Buttressed & Machicolated East Sky-Watchtower ((41, 66, -15), y = 102) ---
    build_east_sky_watchtower(canvas, p, 41, -15);
}

/// Builds a 3-block-wide cliffside waterfall broken halfway down by a projecting mossy rock
/// splash ledge where the cascade steps outward (`+1` block) in white/light-blue glass mist
/// before flaring into a tapering spray tail.
#[allow(clippy::too_many_arguments)]
fn build_foaming_cliff_waterfall(
    canvas: &mut MapCanvas,
    p: &Palette,
    x: i32,
    top_y: i32,
    z: i32,
    bot_y: i32,
    along_z: bool,
    out_sign: i32,
) {
    let mid_y = (top_y + bot_y) / 2 + 2; // Mid-cliff rocky splash shelf around y = 45..47

    // 1. Projecting Mossy Rock Outcrop & Glowing Splash Ledge halfway down the cascade!
    for d in -2i32..=2 {
        let ledge_depth = 3 - d.abs();
        for dy in 0i32..=ledge_depth {
            let ly = mid_y - dy;
            let (rx, rz) = if along_z { (x, z + d) } else { (x + d, z) };
            let mat = if dy == 0 && d == 0 {
                p.sea_lantern
            } else if d.abs() == 2 {
                p.andesite
            } else if (d + dy).rem_euclid(2) == 0 {
                p.mossy_cobble
            } else {
                p.cobble
            };
            canvas.set(rx, ly, rz, mat);
            // Anchor shelf back into cliff rock (-out_sign)
            let (bx, bz) = if along_z { (rx - out_sign, rz) } else { (rx, rz - out_sign) };
            canvas.set(bx, ly, bz, p.stone);
        }
        // Billowing white & light-blue glass splash foam bursting off the mid-cliff rock shelf!
        let (fx, fz) = if along_z { (x + out_sign, z + d) } else { (x + d, z + out_sign) };
        if d.abs() <= 1 {
            canvas.set(fx, mid_y + 1, fz, if d == 0 { p.glass_white } else { p.glass_lb });
            canvas.set(fx, mid_y + 2, fz, p.pane_white);
        } else {
            canvas.set_if_air(fx, mid_y, fz, p.glass_white);
        }
    }

    // 2. Upper Cascade (top_y down to mid_y + 1) & Outward-Stepped Lower Cascade (mid_y down to bot_y)
    for y in bot_y..=top_y {
        let from_bot = y - bot_y;
        let is_lower = y <= mid_y;
        let shift = if is_lower { out_sign } else { 0 };
        let half_w = if from_bot <= 2 { 0 } else { 1 };

        for d in -half_w..=half_w {
            let (wx, wz) = if along_z {
                (x + shift, z + d)
            } else {
                (x + d, z + shift)
            };
            let mat = if from_bot <= 3 {
                if from_bot == 0 || d != 0 { p.glass_white } else { p.glass_lb }
            } else if from_bot <= 7 && d.abs() == 1 && y % 2 == 0 {
                p.glass_lb
            } else if y == mid_y && d == 0 {
                p.glass_white
            } else {
                p.water
            };
            canvas.set(wx, y, wz, mat);
        }

        // Flared wispy mist-spray plumes around the bottom tail (from_bot = 2..=8) & upper lip!
        if y == top_y - 1 || (2..=8).contains(&from_bot) {
            let (mx, mz) = if along_z {
                (x + shift + out_sign, z)
            } else {
                (x, z + shift + out_sign)
            };
            let foam = if y == top_y - 1 || from_bot == 4 {
                p.glass_white
            } else if from_bot % 2 == 0 {
                p.glass_lb
            } else {
                p.pane_white
            };
            canvas.set_if_air(mx, y, mz, foam);
            // Side mist wisps flaring out to width 5 near the spray tail!
            if (3..=6).contains(&from_bot) {
                for &sd in &[-2i32, 2] {
                    let (sx, sz) = if along_z {
                        (x + shift, z + sd)
                    } else {
                        (x + sd, z + shift)
                    };
                    if (y + sd).rem_euclid(2) == 0 {
                        canvas.set_if_air(sx, y, sz, p.pane_white);
                    }
                }
            }
        }
    }
    // Glowing crest stone beneath waterfall lip
    let (lx, lz) = if along_z { (x - out_sign, z) } else { (x, z - out_sign) };
    canvas.set(lx, top_y - 1, lz, p.sea_lantern);
}

fn build_east_sky_watchtower(canvas: &mut MapCanvas, p: &Palette, tcx: i32, tcz: i32) {
    // 1. Flared Stone-Brick & Stair Plinth Base (y = 64..70)
    for dx in -5i32..=5 {
        for dz in -5i32..=5 {
            let d = f64::from(dx * dx + dz * dz).sqrt();
            if d <= 5.3 {
                for y in DECK_Y..=67 {
                    canvas.set(tcx + dx, y, tcz + dz, p.stone_brick);
                }
                if (4.2..=5.2).contains(&d) {
                    let dir = if dx.abs() > dz.abs() {
                        if dx > 0 { Direction::West } else { Direction::East }
                    } else if dz > 0 {
                        Direction::North
                    } else {
                        Direction::South
                    };
                    canvas.set(tcx + dx, 68, tcz + dz, stair(block::STONE_BRICK_STAIRS, dir, false));
                }
            }
        }
    }

    // 2. Vertical Buttressed Octagonal Shaft (y = 68..85) with 2-Deep Recessed Arrow Slits!
    for y in 68i32..=85 {
        for dx in -4i32..=4 {
            for dz in -4i32..=4 {
                let d = f64::from(dx * dx + dz * dz).sqrt();
                if (2.9..=4.1).contains(&d) {
                    let is_door = dz == 4 && dx.abs() <= 1 && (68..=71).contains(&y);
                    let is_slit = (dx == 0 || dz == 0) && ((73..=77).contains(&y) || (80..=83).contains(&y));
                    if is_door {
                        canvas.set(tcx + dx, y, tcz + dz, BlockState::AIR);
                    } else if is_slit {
                        canvas.set(tcx + dx - dx.signum(), y, tcz + dz - dz.signum(), p.pane_cyan);
                        let dir = if dx.abs() > dz.abs() {
                            if dx > 0 { Direction::West } else { Direction::East }
                        } else if dz > 0 {
                            Direction::North
                        } else {
                            Direction::South
                        };
                        if y == 73 || y == 80 {
                            canvas.set(tcx + dx, y, tcz + dz, stair(block::STONE_BRICK_STAIRS, dir, false));
                        } else if y == 77 || y == 83 {
                            canvas.set(tcx + dx, y, tcz + dz, stair(block::QUARTZ_STAIRS, dir, true));
                        } else {
                            canvas.set(tcx + dx, y, tcz + dz, BlockState::AIR);
                        }
                    } else {
                        let mat = if dx.abs() == 3 && dz.abs() == 3 {
                            p.quartz_pillar_y
                        } else if y == 72 || y == 79 || y == 85 {
                            p.prism_dark
                        } else if (dx + dz + y).rem_euclid(5) == 0 {
                            p.cracked_sb
                        } else {
                            p.stone_brick
                        };
                        canvas.set(tcx + dx, y, tcz + dz, mat);
                    }
                }
            }
        }
        // 4 Vertical External Buttress Ribs stepping cleanly up the tower diagonals!
        for &(bx, bz) in &[(-4, -3), (4, -3), (-4, 3), (4, 3)] {
            if y <= 82 {
                canvas.set(tcx + bx, y, tcz + bz, if y == 82 { p.quartz_slab } else { p.quartz_pillar_y });
            }
        }
        if y == 68 || y == 75 || y == 82 {
            canvas.set(tcx, y, tcz, p.sea_lantern);
        }
    }

    // 3. Cantilevered Stair-Corbel Machicolations & Overhanging Battlement Lookout (y = 85..92)
    for dx in -5i32..=5 {
        for dz in -5i32..=5 {
            let d = f64::from(dx * dx + dz * dz).sqrt();
            if (4.2..=5.3).contains(&d) {
                let corbel_dir = if dx.abs() > dz.abs() {
                    if dx > 0 { Direction::West } else { Direction::East }
                } else if dz > 0 {
                    Direction::North
                } else {
                    Direction::South
                };
                canvas.set(tcx + dx, 85, tcz + dz, stair(block::STONE_BRICK_STAIRS, corbel_dir, true));
                canvas.set(tcx + dx, 86, tcz + dz, p.prism_dark);
                // Crenelated stair & slab battlements
                canvas.set(
                    tcx + dx,
                    87,
                    tcz + dz,
                    if (dx + dz).rem_euclid(2) == 0 { p.quartz_chiseled } else { p.quartz_slab },
                );
            } else if d < 4.2 {
                canvas.set(tcx + dx, 86, tcz + dz, p.quartz);
            }
        }
    }
    for &(px, pz) in &[(-3, -3), (3, -3), (-3, 3), (3, 3), (0, -4), (0, 4), (-4, 0), (4, 0)] {
        for y in 87i32..=91 {
            canvas.set(tcx + px, y, tcz + pz, if px == 0 || pz == 0 { p.dark_oak_fence } else { p.quartz_pillar_y });
        }
    }
    // Glowing Beacon Fire-Crystal in Watchtower Lantern
    canvas.set(tcx, 87, tcz, p.gold);
    canvas.set(tcx, 88, tcz, p.beacon);
    canvas.set(tcx, 89, tcz, p.sea_lantern);

    // 4. Sweeping Stair-Trimmed Conical Prismarine Spire (y = 91..102)
    for dy in 0i32..=11 {
        let y = 91 + dy;
        if dy >= 9 {
            canvas.set(tcx, y, tcz, if dy == 9 { p.prism_dark } else if dy == 10 { p.sea_lantern } else { p.gold });
            continue;
        }
        let r = (5.0 * (1.0 - f64::from(dy) / 9.2)).max(0.0);
        let ir = r.ceil() as i32;
        for dx in -ir..=ir {
            for dz in -ir..=ir {
                let d = f64::from(dx * dx + dz * dz).sqrt();
                if d <= r + 0.3 {
                    let mat = if dy == 0 && d >= r - 0.8 {
                        let dir = if dx.abs() > dz.abs() {
                            if dx > 0 { Direction::West } else { Direction::East }
                        } else if dz > 0 {
                            Direction::North
                        } else {
                            Direction::South
                        };
                        stair(block::QUARTZ_STAIRS, dir, false)
                    } else if dy % 2 == 1 && d >= r - 0.8 {
                        p.prism_brick
                    } else {
                        p.prism_dark
                    };
                    canvas.set(tcx + dx, y, tcz + dz, mat);
                }
            }
        }
    }

    // Cyan and gold diamond banner facing west toward the plaza
    canvas.place_standing_banner(
        BlockPos::new(tcx - 4, 87, tcz),
        rot_0_15_for_dir(Direction::West),
        9,
        &[("bo", 4), ("mr", 4)],
    );
}

// ============================================================================
// PASS 6: SOUTH DEEP VAULTED GATEHOUSE, FOUNTAIN MARKET, KOI POND & OVERLOOK
// ============================================================================

fn build_south_promenade_market_and_gardens(canvas: &mut MapCanvas, p: &Palette) {
    // --- 6A. Deep 5-Block Vaulted South Triumphal Gatehouse (z = 19..=23, x = -8..=8, y = 65..86) ---
    for &sx in &[-1i32, 1] {
        for dx in 5i32..=8 {
            for z in 19i32..=23 {
                let is_wing = dx == 8;
                let max_y = if is_wing { 72 } else { 76 };
                for y in (DECK_Y + 1)..=max_y {
                    let is_niche = dx == 7 && z == 21 && (67..=71).contains(&y);
                    let mat = if is_niche {
                        if y == 69 { p.sea_lantern } else if y == 71 { stair(block::QUARTZ_STAIRS, if sx > 0 { Direction::West } else { Direction::East }, true) } else { p.pane_cyan }
                    } else if (dx == 5 || dx == 7) && (z == 19 || z == 23) {
                        p.quartz_pillar_y
                    } else if is_wing && y == max_y {
                        stair(block::STONE_BRICK_STAIRS, if sx > 0 { Direction::West } else { Direction::East }, false)
                    } else if y == DECK_Y + 1 || y == 76 {
                        p.prism_dark
                    } else {
                        p.stone_brick
                    };
                    canvas.set(sx * dx, y, z, mat);
                }
            }
        }
        // Corner pinnacle turrets flanking the Gatehouse parapet
        for &pz in &[19i32, 23] {
            canvas.set(sx * 6, 77, pz, p.quartz_chiseled);
            canvas.set(sx * 6, 78, pz, p.sea_lantern);
            canvas.set(sx * 6, 79, pz, p.gold);
        }
        canvas.place_standing_banner(
            BlockPos::new(sx * 5, DECK_Y + 1, 18),
            rot_0_15_for_dir(Direction::North),
            9,
            &[("bo", 4), ("mr", 4)],
        );
        canvas.place_standing_banner(
            BlockPos::new(sx * 5, DECK_Y + 1, 24),
            rot_0_15_for_dir(Direction::South),
            9,
            &[("bo", 4), ("mr", 4)],
        );
    }

    // Layered Triple-Ribbed Vaulted Archway Bridge (x = -4..=4, z = 19..=23, open y = 65..73!)
    for z in 19i32..=23 {
        let is_rib = z == 19 || z == 21 || z == 23;
        for x in -4i32..=4 {
            let ax = x.abs();
            let arch_bot = match ax {
                4 => 72,
                3 => 73,
                2 => 74,
                _ => 75,
            };
            for y in arch_bot..=77 {
                let mat = if y == arch_bot && ax >= 2 {
                    stair(block::QUARTZ_STAIRS, if x < 0 { Direction::West } else { Direction::East }, true)
                } else if y == 76 && z == 21 && ax % 2 == 0 {
                    p.sea_lantern
                } else if y == 77 {
                    if z == 19 || z == 23 {
                        if ax % 2 == 0 { p.quartz_chiseled } else { p.quartz_slab }
                    } else {
                        p.prism_dark
                    }
                } else if is_rib {
                    p.quartz
                } else {
                    p.stone_brick
                };
                canvas.set(x, y, z, mat);
            }
        }
    }
    // Overhanging Stair-Pitched Royal Prismarine Gable & Glowing Rose Crest atop Gatehouse (y = 78..86)
    for dy in 0i32..=6 {
        let hw = 6 - dy;
        for x in -hw..=hw {
            for z in 19i32..=23 {
                let ax = x.abs();
                if ax == hw {
                    let dir = if x < 0 { Direction::East } else { Direction::West };
                    canvas.set(
                        x,
                        78 + dy,
                        z,
                        if z == 19 || z == 23 {
                            stair(block::QUARTZ_STAIRS, dir, false)
                        } else if dy == 0 {
                            stair(block::STONE_BRICK_STAIRS, dir, false)
                        } else if (z + dy).rem_euclid(2) == 0 {
                            p.prism_brick
                        } else {
                            p.prism_dark
                        },
                    );
                } else if (z == 20 || z == 22) && ax < hw {
                    canvas.set(
                        x,
                        78 + dy,
                        z,
                        if dy == 1 && x == 0 { p.sea_lantern } else if dy <= 3 && ax <= 2 { p.glass_cyan } else { p.quartz },
                    );
                } else if z == 21 && dy == 1 && x == 0 {
                    canvas.set(0, 79, 21, p.sea_lantern);
                }
            }
        }
    }
    canvas.set(0, 84, 21, p.prism_dark);
    canvas.set(0, 85, 21, p.sea_lantern);
    canvas.set(0, 86, 21, p.gold);

    // --- 6B. SW Medieval BedWars Market Square with Central Stone Fountain ---
    for x in -27i32..=-8 {
        for z in 14i32..=32 {
            if main_island_field(x, z) <= 0.08 {
                continue;
            }
            let r = f64::from((x + 17).pow(2) + (z - 23).pow(2)).sqrt();
            if r <= 9.2 {
                let h = coord_hash(x, DECK_Y, z, 701);
                let mat = if r >= 8.3 {
                    p.prism_dark
                } else if r >= 7.6 {
                    p.stone_brick
                } else if h.is_multiple_of(11) {
                    p.mossy_sb
                } else if h.is_multiple_of(5) {
                    p.gravel
                } else if h.is_multiple_of(4) {
                    p.pol_andesite
                } else if h.is_multiple_of(3) {
                    p.cobble
                } else {
                    p.stone_brick
                };
                canvas.set(x, DECK_Y, z, mat);
            }
        }
    }
    // Charming Central Stone Market Fountain at (-17, 64, 23)
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            if dx.abs() == 2 && dz.abs() == 2 {
                continue;
            }
            let on_rim = dx.abs() == 2 || dz.abs() == 2;
            if on_rim {
                canvas.set(-17 + dx, DECK_Y + 1, 23 + dz, p.sb_slab);
            } else {
                canvas.place_safe_water(-17 + dx, DECK_Y, 23 + dz, p.prism_rough);
            }
        }
    }
    canvas.set(-17, DECK_Y, 23, p.chiseled_sb);
    canvas.set(-17, DECK_Y + 1, 23, p.cobble_wall);
    canvas.set(-17, DECK_Y + 2, 23, p.sea_lantern);
    canvas.set(-17, DECK_Y + 3, 23, p.water);

    // 3 Sloped-Awning Timber Market Stalls around the Fountain
    build_market_stall(canvas, p, -11, 17, Direction::West, p.wool_red, p.wool_white, 0);
    build_market_stall(canvas, p, -16, 30, Direction::North, p.wool_cyan, p.wool_white, 1);
    build_market_stall(
        canvas,
        p,
        -24,
        20,
        Direction::East,
        BlockState::new(block::WOOL, 5),
        p.wool_white,
        2,
    );

    // --- 6C. SE Koi Reflection Pond, Arched Wooden Bridge & Wide Foaming Cliff Cascade ---
    for x in 9i32..=28 {
        for z in 16i32..=35 {
            if main_island_field(x, z) <= 0.08 {
                continue;
            }
            let nx = f64::from(x - 18) / 8.2;
            let nz = f64::from(z - 25) / 8.5;
            let wobble = organic_noise(x, z, 633) * 0.14;
            let r = (nx * nx + nz * nz).sqrt() + wobble;
            if r <= 1.0 {
                if r >= 0.86 {
                    let h = coord_hash(x, DECK_Y, z, 634);
                    canvas.set(x, DECK_Y, z, if h.is_multiple_of(3) { p.mossy_cobble } else { p.stone_brick });
                } else {
                    let h = coord_hash(x, DECK_Y - 1, z, 635);
                    let bed = if (x == 18 && z == 25) || (x == 14 && z == 22) || (x == 22 && z == 28) {
                        p.sea_lantern
                    } else if h.is_multiple_of(4) {
                        p.clay_block
                    } else if h.is_multiple_of(3) {
                        p.prism_rough
                    } else {
                        p.sand
                    };
                    canvas.place_safe_water(x, DECK_Y, z, bed);
                    if h.is_multiple_of(13) && (x - 18).abs() > 2 {
                        canvas.set(x, DECK_Y + 1, z, p.lily_pad);
                    }
                }
            }
        }
    }
    // Humped Spruce & Quartz Arched Footbridge across the Koi Pond (x = 11..25, z = 24..26)
    for x in 11i32..=25 {
        let dist_mid = (x - 18).abs();
        let arch_y = if dist_mid <= 2 { DECK_Y + 2 } else if dist_mid <= 5 { DECK_Y + 1 } else { DECK_Y };
        for z in 24i32..=26 {
            let is_edge = z == 24 || z == 26;
            let mat = if dist_mid == 3 || dist_mid == 6 {
                stair(block::SPRUCE_STAIRS, if x < 18 { Direction::East } else { Direction::West }, false)
            } else if is_edge {
                p.dark_oak_planks
            } else {
                p.spruce_planks
            };
            canvas.set(x, arch_y, z, mat);
            if is_edge && dist_mid <= 5 {
                if dist_mid == 0 || dist_mid == 5 {
                    canvas.set(x, arch_y + 1, z, p.dark_oak_fence);
                    canvas.set(x, arch_y + 2, z, p.glowstone);
                    canvas.set(x, arch_y + 3, z, p.quartz_slab);
                } else {
                    canvas.set(x, arch_y + 1, z, p.spruce_fence);
                }
            }
        }
    }
    // Wide 3-Block Foaming Sky-Waterfall #2 spilling from the SE Koi Pond over a boulder weir!
    for z in 32i32..=36 {
        for x in 21i32..=23 {
            canvas.place_safe_water(x, DECK_Y, z, p.prism_brick);
        }
        canvas.set(20, DECK_Y, z, p.mossy_cobble);
        canvas.set(24, DECK_Y, z, p.mossy_cobble);
    }
    canvas.set(20, DECK_Y + 1, 35, p.mossy_cobble);
    canvas.set(24, DECK_Y + 1, 35, p.mossy_cobble);
    build_foaming_cliff_waterfall(canvas, p, 22, DECK_Y, 37, 26, false, 1);

    // Wide Carved Stone Aqueduct & Foaming Sky-Waterfall #3 pouring off the NW Alchemist Cliff!
    for step in 0i32..=5 {
        let wx = -34 - step;
        let wz = -27;
        for oz in -1i32..=1 {
            canvas.place_safe_water(wx, DECK_Y, wz + oz, p.prism_dark);
        }
        canvas.set(wx, DECK_Y, wz - 2, p.stone_brick);
        canvas.set(wx, DECK_Y, wz + 2, p.stone_brick);
        canvas.set(wx, DECK_Y + 1, wz - 2, p.sb_slab);
        canvas.set(wx, DECK_Y + 1, wz + 2, p.sb_slab);
    }
    build_foaming_cliff_waterfall(canvas, p, -40, DECK_Y, -27, 24, true, -1);

    // --- 6D. South Grand Sky-Overlook Balcony & Twin Guard Pavilions (open prow to Memorial Bridge) ---
    for x in -18i32..=18 {
        for z in 37i32..=49 {
            let r = f64::from(x * x + (z - 37) * (z - 37)).sqrt();
            if r <= 12.2 {
                let is_rim = r >= 10.9;
                let in_bridge_opening = x.abs() <= 3 && z >= 45;
                let mat = if is_rim && !in_bridge_opening {
                    p.prism_dark
                } else if x.abs() <= 2 {
                    p.quartz
                } else if (x + z).rem_euclid(5) == 0 {
                    p.sea_lantern
                } else {
                    p.pol_diorite
                };
                canvas.set(x, DECK_Y, z, mat);
                if is_rim && !in_bridge_opening {
                    canvas.set(
                        x,
                        DECK_Y + 1,
                        z,
                        if (x + z).rem_euclid(3) == 0 { p.quartz_chiseled } else { p.cobble_wall },
                    );
                    if x.abs() == 5 || x.abs() == 9 {
                        canvas.set(x, DECK_Y + 2, z, p.sea_lantern);
                        canvas.set(x, DECK_Y + 3, z, p.quartz_slab);
                    }
                }
            }
        }
    }
    for &px in &[-14i32, 14] {
        build_overlook_pavilion(canvas, p, px, 41);
    }
}

// ============================================================================
// PASS 6B: NW ROYAL ALCHEMIST GAZEBO, NE SAKURA TEA PAVILION & CONNECTING PATHS
// ============================================================================

fn build_meadow_sanctuaries_and_footpaths(canvas: &mut MapCanvas, p: &Palette) {
    // --- 1. NW Meadow: Royal Alchemist's Gazebo & Crystal Fountain Alcove at (-28, 64, -27) ---
    let ax = -28i32;
    let az = -27i32;
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            let r = f64::from(dx * dx + dz * dz).sqrt();
            if r <= 4.3 {
                canvas.set(
                    ax + dx,
                    DECK_Y,
                    az + dz,
                    if r >= 3.3 {
                        p.prism_dark
                    } else if dx == 0 && dz == 0 {
                        p.sea_lantern
                    } else if (dx + dz).rem_euclid(2) == 0 {
                        p.quartz
                    } else {
                        p.clay_cyan
                    },
                );
                for y in (DECK_Y + 1)..=(DECK_Y + 10) {
                    canvas.set(ax + dx, y, az + dz, BlockState::AIR);
                }
            }
        }
    }
    // 4 Fluted Quartz & Dark-Oak Gazebo Pillars + Carved Stair Arches
    for &(px, pz) in &[(-3, -3), (3, -3), (-3, 3), (3, 3)] {
        canvas.set(ax + px, DECK_Y + 1, az + pz, p.prism_dark);
        for y in (DECK_Y + 2)..=(DECK_Y + 5) {
            canvas.set(ax + px, y, az + pz, p.quartz_pillar_y);
        }
        canvas.set(ax + px, DECK_Y + 6, az + pz, p.quartz_chiseled);
    }
    for &(ox, oz, dir) in &[
        (0, -3, Direction::South), (0, 3, Direction::North),
        (-3, 0, Direction::East), (3, 0, Direction::West),
    ] {
        canvas.set(ax + ox, DECK_Y + 6, az + oz, p.quartz_slab_top);
        canvas.set(ax + ox, DECK_Y + 7, az + oz, stair(block::QUARTZ_STAIRS, dir, false));
    }
    build_dome(canvas, ax, DECK_Y + 7, az, 4.2, 4.0, p.prism_dark, p.quartz, p.gold);
    canvas.set(ax, DECK_Y + 12, az, p.sea_lantern);
    canvas.set(ax, DECK_Y + 13, az, p.gold);
    // Interior Crystal Fountain, Brewing Table, Bookshelves & Stone Benches!
    canvas.set(ax, DECK_Y + 1, az, p.quartz_chiseled);
    canvas.set(ax, DECK_Y + 2, az, p.brewing_stand);
    canvas.set(ax - 2, DECK_Y + 1, az - 2, p.bookshelf);
    canvas.set(ax - 2, DECK_Y + 2, az - 2, p.bookshelf);
    canvas.place_flower_pot(BlockPos::new(ax - 2, DECK_Y + 3, az - 2), "minecraft:red_flower", 1);
    canvas.set(ax + 2, DECK_Y + 1, az + 2, stair(block::QUARTZ_STAIRS, Direction::West, false));
    canvas.set(ax - 2, DECK_Y + 1, az + 2, stair(block::QUARTZ_STAIRS, Direction::East, false));
    // Glowing Crystal Cluster springing beside the NW Gazebo
    build_crystal_spire(canvas, ax - 3, DECK_Y + 1, az - 5, -0.25, 1.0, -0.3, 5, p.glass_cyan, p.glass_lb, p.sea_lantern);

    // --- 2. NE Meadow: Tranquil Sakura Tea Pavilion & Zen Lantern Spring at (29, 64, -27) ---
    let tx = 29i32;
    let tz = -27i32;
    // Raised Spruce & Dark-Oak Veranda Deck (y = 65) with entry steps
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            if dx.abs() == 4 && dz.abs() == 4 {
                continue;
            }
            canvas.set(tx + dx, DECK_Y, tz + dz, p.stone_brick);
            let on_rim = dx.abs() == 4 || dz.abs() == 4;
            if !on_rim {
                let mat = if dx == 0 && dz == 0 {
                    p.sea_lantern
                } else if dx.abs() == 3 || dz.abs() == 3 {
                    p.dark_oak_planks
                } else {
                    p.spruce_planks
                };
                canvas.set(tx + dx, DECK_Y + 1, tz + dz, mat);
            } else if dx.abs() <= 1 || dz.abs() <= 1 {
                let dir = if dx == -4 {
                    Direction::East
                } else if dx == 4 {
                    Direction::West
                } else if dz == -4 {
                    Direction::South
                } else {
                    Direction::North
                };
                canvas.set(tx + dx, DECK_Y + 1, tz + dz, stair(block::SPRUCE_STAIRS, dir, false));
            }
            for y in (DECK_Y + 2)..=(DECK_Y + 11) {
                canvas.set(tx + dx, y, tz + dz, BlockState::AIR);
            }
        }
    }
    // 4 Dark-Oak Pavilion Corner Columns & Warm Paper Lanterns
    for &(px, pz) in &[(-3, -3), (3, -3), (-3, 3), (3, 3)] {
        for y in (DECK_Y + 2)..=(DECK_Y + 5) {
            canvas.set(tx + px, y, tz + pz, p.dark_oak_log);
        }
    }
    // Cozy Tea Table + Flower Pot + Soft Glowing Lanterns
    canvas.set(tx, DECK_Y + 2, tz, p.dark_oak_fence);
    canvas.set(tx, DECK_Y + 3, tz, p.quartz_slab);
    canvas.place_flower_pot(BlockPos::new(tx + 2, DECK_Y + 2, tz - 2), "minecraft:red_flower", 7);
    canvas.set(tx, DECK_Y + 6, tz, p.sea_lantern);
    // Upturned Curved Prismarine & Spruce Pagoda Roof (y = 69..74)!
    build_pagoda_roof(
        canvas,
        tx,
        DECK_Y + 6,
        tz,
        5,
        block::SPRUCE_STAIRS,
        p.prism_dark,
        p.quartz_slab,
        p.gold,
    );
    // Tiny Mossy Zen Lantern Spring beside the NE Tea Pavilion at (33, 64, -22)
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            if dx.abs() == 2 && dz.abs() == 2 {
                continue;
            }
            let wx = 33 + dx;
            let wz = -22 + dz;
            if dx.abs() == 2 || dz.abs() == 2 {
                canvas.set(wx, DECK_Y, wz, if (dx + dz).rem_euclid(2) == 0 { p.mossy_cobble } else { p.stone_brick });
            } else {
                canvas.place_safe_water(wx, DECK_Y, wz, if dx == 0 && dz == 0 { p.sea_lantern } else { p.prism_rough });
            }
        }
    }
    canvas.set(35, DECK_Y + 1, -24, p.cobble_wall);
    canvas.set(35, DECK_Y + 2, -24, p.sea_lantern);
    canvas.set(35, DECK_Y + 3, -24, p.stone_slab);

    // --- 3. Organic Textured Garden Footpaths weaving ALL Zones together seamlessly! ---
    // Strictly replaces only flat GRASS tiles (never overwrites roads, water, buildings, or parkour!).
    let paths: [&[(i32, i32)]; 7] = [
        // Plaza SW -> Market Fountain -> SW Sky-Bridge landing
        &[(-12, 10), (-15, 16), (-17, 23), (-24, 24), (-27, 24)],
        // SW Market -> West Harbor Causeway
        &[(-22, 16), (-26, 10), (-30, 5), (-32, 0)],
        // West Observatory North -> NW Alchemist Gazebo -> Royal Courtyard
        &[(-23, -8), (-26, -16), (-28, -22), (-23, -25), (-15, -23)],
        // Royal Courtyard East -> NE Sakura Tea Pavilion -> East Watchtower
        &[(15, -23), (22, -25), (29, -22), (35, -18), (40, -11)],
        // Plaza NE -> Parkour Arch -> SE Koi Bridge -> SE Sky-Bridge landing
        &[(11, -9), (14, -4), (15, 0), (14, 12), (12, 22), (11, 25)],
        &[(25, 25), (28, 27)],
        // South Promenade -> SE Koi Bridge & SW Market Connectors
        &[(4, 25), (11, 25)],
    ];
    for route in paths {
        stamp_organic_footpath(canvas, p, route, 1.55);
    }
}

/// Stamps an organic textured stone/gravel/mossy/coarse-dirt footpath along polyline `pts`,
/// modifying ONLY exposed `GRASS` tiles at `DECK_Y` (zero risk to buildings, water, or parkour!).
fn stamp_organic_footpath(canvas: &mut MapCanvas, p: &Palette, pts: &[(i32, i32)], half_w: f64) {
    let ir = half_w.ceil() as i32;
    for seg in pts.windows(2) {
        let (x0, z0) = seg[0];
        let (x1, z1) = seg[1];
        let steps = (f64::from(x1 - x0).hypot(f64::from(z1 - z0)) * 2.0).ceil().max(1.0) as i32;
        for i in 0..=steps {
            let t = f64::from(i) / f64::from(steps);
            let cx = (f64::from(x0) + f64::from(x1 - x0) * t).round() as i32;
            let cz = (f64::from(z0) + f64::from(z1 - z0) * t).round() as i32;
            for dx in -ir..=ir {
                for dz in -ir..=ir {
                    let d = f64::from(dx * dx + dz * dz).sqrt();
                    if d > half_w {
                        continue;
                    }
                    let wx = cx + dx;
                    let wz = cz + dz;
                    // Never touch East Parkour slime/takeoff footprint or non-grass blocks
                    if (13..=31).contains(&wx) && (-6..=10).contains(&wz) {
                        continue;
                    }
                    if canvas.get(wx, DECK_Y, wz).block_id() != block::GRASS {
                        continue;
                    }
                    if !canvas.get(wx, DECK_Y + 1, wz).is_air() {
                        continue;
                    }
                    let h = coord_hash(wx, DECK_Y, wz, 1409);
                    let mat = if d > half_w - 0.45 && h.is_multiple_of(3) {
                        p.coarse_dirt
                    } else {
                        match h % 6 {
                            0 => p.mossy_sb,
                            1 => p.gravel,
                            2 => p.cobble,
                            3 => p.pol_andesite,
                            4 => p.coarse_dirt,
                            _ => p.stone_brick,
                        }
                    };
                    canvas.set(wx, DECK_Y, wz, mat);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_market_stall(
    canvas: &mut MapCanvas,
    p: &Palette,
    cx: i32,
    cz: i32,
    facing: Direction,
    stripe_a: BlockState,
    stripe_b: BlockState,
    variant: u8,
) {
    let f = LocalFrame::new(cx, DECK_Y, cz, facing);
    for lf in -1i32..=1 {
        for ls in -2i32..=2 {
            f.set(canvas, lf, 0, ls, p.stone_brick);
            for dy in 1i32..=5 {
                f.set(canvas, lf, dy, ls, BlockState::AIR);
            }
        }
    }
    // Sturdy dark-oak timber corner posts & stair brackets
    for &lf in &[-1i32, 1] {
        for &ls in &[-2i32, 2] {
            f.set(canvas, lf, 1, ls, p.dark_oak_log);
            f.set(canvas, lf, 2, ls, p.spruce_fence);
            f.set(canvas, lf, 3, ls, p.spruce_fence);
        }
    }
    // Sloped stair counter & rich BedWars merchant props!
    for ls in -1i32..=1 {
        f.set(canvas, 1, 1, ls, p.spruce_slab_top);
    }
    match variant {
        0 => {
            f.set(canvas, 0, 1, -1, p.anvil);
            f.place_chest(canvas, 0, 1, 1, LocalDir::Forward, false);
            f.place_flower_pot(canvas, 1, 2, -1, "minecraft:red_flower", 0);
            f.set(canvas, -1, 1, 0, p.hay_y);
        }
        1 => {
            f.set(canvas, 1, 2, 0, p.brewing_stand);
            f.set(canvas, 0, 1, -1, p.bookshelf);
            f.set(canvas, 0, 1, 1, p.bookshelf);
            f.place_flower_pot(canvas, 1, 2, 1, "minecraft:red_flower", 1);
        }
        _ => {
            f.set(canvas, 0, 1, -1, p.crafting_table);
            f.set(canvas, 0, 1, 1, p.wool_red);
            f.set(canvas, 0, 2, 1, p.wool_yellow);
            f.place_chest(canvas, 0, 1, 0, LocalDir::Forward, false);
            f.set(canvas, -1, 1, -1, p.hay_y);
        }
    }
    f.set(canvas, 0, 3, 0, p.glowstone);
    // Sloped striped canopy awning with crisp spruce-stair rear ridge & front wool overhang!
    for ls in -2i32..=2 {
        let awning = if ls.rem_euclid(2) == 0 { stripe_a } else { stripe_b };
        f.set_stair(canvas, -1, 5, ls, block::SPRUCE_STAIRS, LocalDir::Forward, false);
        f.set(canvas, -1, 4, ls, awning);
        f.set(canvas, 0, 4, ls, awning);
        f.set(canvas, 1, 4, ls, awning);
        f.set(canvas, 2, 3, ls, awning);
    }
}

fn build_overlook_pavilion(canvas: &mut MapCanvas, p: &Palette, cx: i32, cz: i32) {
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            let r = f64::from(dx * dx + dz * dz).sqrt();
            if r <= 4.3 {
                canvas.set(
                    cx + dx,
                    DECK_Y,
                    cz + dz,
                    if r >= 3.4 { p.prism_dark } else if dx == 0 && dz == 0 { p.sea_lantern } else { p.quartz },
                );
                for dy in 1..=6 {
                    if canvas.get(cx + dx, DECK_Y - dy, cz + dz).is_air() {
                        canvas.set(cx + dx, DECK_Y - dy, cz + dz, p.stone);
                    }
                }
            }
        }
    }
    for &(px, pz) in &[(-3, -3), (3, -3), (-3, 3), (3, 3)] {
        canvas.set(cx + px, DECK_Y + 1, cz + pz, p.prism_dark);
        for y in (DECK_Y + 2)..=(DECK_Y + 6) {
            canvas.set(cx + px, y, cz + pz, p.quartz_pillar_y);
        }
        canvas.set(cx + px, DECK_Y + 7, cz + pz, p.quartz_chiseled);
    }
    // Carved stair arches between pavilion pillars
    for &(ax, az, dir) in &[
        (0, -3, Direction::South), (0, 3, Direction::North),
        (-3, 0, Direction::East), (3, 0, Direction::West),
    ] {
        canvas.set(cx + ax, DECK_Y + 7, cz + az, p.quartz_slab_top);
        canvas.set(cx + ax, DECK_Y + 8, cz + az, stair(block::QUARTZ_STAIRS, dir, false));
    }
    canvas.set(cx, DECK_Y + 1, cz, p.quartz_chiseled);
    canvas.set(cx, DECK_Y + 2, cz, p.sea_lantern);
    canvas.set(cx, DECK_Y + 3, cz, p.glass_yellow);
    build_dome(canvas, cx, DECK_Y + 8, cz, 4.2, 4.5, p.prism_dark, p.quartz, p.gold);
    canvas.set(cx, DECK_Y + 13, cz, p.sea_lantern);
    canvas.set(cx, DECK_Y + 14, cz, p.gold);
}

// ============================================================================
// PASS 7: ROCKY-CRAG SATELLITE ISLETS, WALKABLE 3-WIDE BRIDGES & PYLON CHAINS
// ============================================================================

fn build_floating_satellite_islets(canvas: &mut MapCanvas, p: &Palette) {
    let strata = p.rock_strata();

    // 1. Northeast Floating Blossom & Crystal Islet at (46, 72, -41)
    sculpt_satellite_islet(canvas, p, 46, 72, -41, 6.5, 16, 901, strata);
    build_grand_blossom_tree(canvas, p, 45, 73, -42, 7, 902);
    build_crystal_spire(canvas, 49, 73, -39, 0.3, 1.0, 0.2, 6, p.glass_cyan, p.glass_lb, p.sea_lantern);
    build_crystal_spire(canvas, 43, 73, -38, -0.35, 1.0, 0.25, 4, p.glass_lb, p.glass_white, p.sea_lantern);
    // Bold Pylon-Anchored Arcane Chain linking NE Islet pylon -> East Watchtower!
    build_anchored_pylon_chain(canvas, p, (43, 73, -36), (42, 81, -19), 2.4);

    // 2. Northwest Floating Arcane Crystal Obelisk Islet at (-46, 74, -41)
    sculpt_satellite_islet(canvas, p, -46, 74, -41, 6.2, 16, 911, strata);
    for y in 75i32..=83 {
        canvas.set(-46, y, -41, if y % 3 == 0 { p.sea_lantern } else { p.quartz_pillar_y });
    }
    canvas.set(-46, 84, -41, p.beacon);
    canvas.set(-46, 85, -41, p.gold);
    build_crystal_spire(canvas, -43, 75, -43, 0.35, 1.0, -0.2, 6, p.glass_cyan, p.glass_blue, p.sea_lantern);
    build_crystal_spire(canvas, -48, 75, -39, -0.3, 1.0, 0.3, 5, p.glass_lb, p.glass_cyan, p.sea_lantern);
    // Bold Pylon-Anchored Arcane Chain linking NW Islet -> NW Bell-Tower!
    build_anchored_pylon_chain(canvas, p, (-41, 75, -38), (-23, 83, -31), 2.8);

    // 3. Southwest Floating Sky-Shrine Islet at (-42, 68, 36) + Walkable 3-Wide Arched Sky-Bridge!
    sculpt_satellite_islet(canvas, p, -42, 68, 36, 6.8, 16, 921, strata);
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            canvas.set(-42 + dx, 68, 36 + dz, if dx == 0 && dz == 0 { p.sea_lantern } else { p.quartz });
        }
    }
    for &(px, pz) in &[(-2, -2), (2, -2), (-2, 2), (2, 2)] {
        for y in 69i32..=73 {
            canvas.set(-42 + px, y, 36 + pz, p.quartz_pillar_y);
        }
    }
    build_dome(canvas, -42, 74, 36, 3.2, 3.2, p.prism_brick, p.quartz, p.gold);
    canvas.set(-42, 78, 36, p.sea_lantern);
    canvas.set(-42, 79, 36, p.gold);
    build_grand_oak_tree(canvas, p, -46, 69, 39, 6, 922);
    // Proper 3-Wide Arched Stone & Quartz Sky-Bridge with Fence Railings & Hanging Lanterns!
    build_walkable_arched_skybridge(canvas, p, (-27, 64, 24), (-38, 68, 33), 2.2);

    // 4. Southeast Floating Beacon & Blossom Islet at (45, 70, 38) + Walkable 3-Wide Arched Sky-Bridge!
    sculpt_satellite_islet(canvas, p, 45, 70, 38, 6.6, 16, 931, strata);
    for y in 71i32..=82 {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                if dx.abs() == 1 && dz.abs() == 1 {
                    continue;
                }
                let mat = if dx == 0 && dz == 0 {
                    p.sea_lantern
                } else if y >= 80 {
                    p.glass_cyan
                } else if y % 3 == 0 {
                    p.quartz_chiseled
                } else {
                    p.quartz
                };
                canvas.set(45 + dx, y, 38 + dz, mat);
            }
        }
    }
    canvas.set(45, 83, 38, p.prism_dark);
    canvas.set(45, 84, 38, p.beacon);
    canvas.set(45, 85, 38, p.gold);
    build_grand_blossom_tree(canvas, p, 49, 71, 40, 6, 932);
    build_crystal_spire(canvas, 42, 71, 41, -0.3, 1.0, 0.25, 5, p.glass_cyan, p.glass_lb, p.sea_lantern);
    // Proper 3-Wide Arched Timber & Quartz Suspension Sky-Bridge from SE Garden to SE Beacon Islet!
    build_walkable_arched_skybridge(canvas, p, (28, 64, 27), (40, 70, 35), 2.4);
}

/// Sculpts a floating satellite islet with jagged stone/andesite/cobble underside
/// and cyan crystal flecks tucked into rock pockets.
#[allow(clippy::too_many_arguments)]
fn sculpt_satellite_islet(
    canvas: &mut MapCanvas,
    p: &Palette,
    cx: i32,
    deck_y: i32,
    cz: i32,
    radius: f64,
    max_depth: i32,
    seed: u32,
    strata: StrataPalette,
) {
    let ir = radius.ceil() as i32;
    for dx in -ir..=ir {
        for dz in -ir..=ir {
            let r = f64::from(dx * dx + dz * dz).sqrt() / radius;
            let wobble = organic_noise(cx + dx, cz + dz, seed) * 0.16;
            if r + wobble > 1.0 {
                continue;
            }
            let wx = cx + dx;
            let wz = cz + dz;
            canvas.set(wx, deck_y, wz, if r > 0.85 { p.mossy_cobble } else { p.grass });

            let radial = (1.0 - r.min(1.0)).powf(1.25);
            let spike = if r < 0.45 && coord_hash(dx, 0, dz, seed ^ 0x77).is_multiple_of(5) {
                3.0
            } else {
                0.0
            };
            let depth = (radial * f64::from(max_depth) + organic_noise(dx, dz, seed ^ 0x44) * 2.2 + spike)
                .round()
                .clamp(2.0, f64::from(max_depth + 3)) as i32;

            for dy in 1..=depth {
                let y = deck_y - dy;
                let h = coord_hash(wx, y, wz, seed);
                let mat = if dy == depth {
                    // Jagged rock tip (cobble/andesite)
                    if h.is_multiple_of(2) { p.cobble } else { p.andesite }
                } else if dy <= 2 {
                    strata.sub_surface
                } else if dy >= 6 && dy <= depth - 2 && h.is_multiple_of(37) {
                    // Subtle embedded cyan crystal geode fleck peeking from rock
                    if h.is_multiple_of(74) { p.sea_lantern } else { p.glass_cyan }
                } else if h.is_multiple_of(6) {
                    strata.accent
                } else if h.is_multiple_of(3) {
                    strata.deep_secondary
                } else {
                    strata.deep_primary
                };
                canvas.set(wx, y, wz, mat);
            }
        }
    }
}

/// Builds a proper walkable 3-block-wide arched stone & quartz sky-bridge with railings & glowing lanterns.
fn build_walkable_arched_skybridge(
    canvas: &mut MapCanvas,
    p: &Palette,
    a: (i32, i32, i32),
    b: (i32, i32, i32),
    arch_rise: f64,
) {
    let dx_f = f64::from(b.0 - a.0);
    let dz_f = f64::from(b.2 - a.2);
    let len = dx_f.hypot(dz_f).max(1.0);
    let px = -dz_f / len;
    let pz = dx_f / len;
    let steps = (len * 1.6).ceil() as i32;

    for i in 0..=steps {
        let t = f64::from(i) / f64::from(steps);
        let cx = f64::from(a.0) + dx_f * t;
        let cz = f64::from(a.2) + dz_f * t;
        let arch = (t * std::f64::consts::PI).sin() * arch_rise;
        let by = (f64::from(a.1) + f64::from(b.1 - a.1) * t + arch).round() as i32;

        for side in -2i32..=2 {
            let wx = (cx + px * f64::from(side)).round() as i32;
            let wz = (cz + pz * f64::from(side)).round() as i32;
            if side.abs() <= 1 {
                let deck = if side == 0 {
                    if i % 5 == 0 { p.sea_lantern } else { p.quartz }
                } else {
                    p.spruce_planks
                };
                canvas.set(wx, by, wz, deck);
                canvas.set(wx, by - 1, wz, p.prism_dark);
                for cy in (by + 1)..=(by + 4) {
                    canvas.set(wx, cy, wz, BlockState::AIR);
                }
            } else {
                // Carved parapet railing & periodic bridge lantern posts!
                canvas.set(wx, by, wz, p.stone_brick);
                if i % 6 == 0 {
                    canvas.set(wx, by + 1, wz, p.quartz_chiseled);
                    canvas.set(wx, by + 2, wz, p.sea_lantern);
                    canvas.set(wx, by + 3, wz, p.quartz_slab);
                } else {
                    canvas.set(wx, by + 1, wz, p.spruce_fence);
                }
            }
        }
    }
}

/// Builds a pylon-anchored chain with stone anchor pillars at both ends
/// and a cyan crystal collar mid-span.
fn build_anchored_pylon_chain(
    canvas: &mut MapCanvas,
    p: &Palette,
    a: (i32, i32, i32),
    b: (i32, i32, i32),
    sag: f64,
) {
    // Stone anchor pylon at endpoint A (on floating islet)
    for dy in 0i32..=2 {
        canvas.set(a.0, a.1 + dy, a.2, if dy == 2 { p.sea_lantern } else { p.quartz_chiseled });
    }
    canvas.set(a.0, a.1 + 3, a.2, p.gold);

    let steps = 26;
    for i in 1..steps {
        let t = f64::from(i) / f64::from(steps);
        let x = (f64::from(a.0) + f64::from(b.0 - a.0) * t).round() as i32;
        let z = (f64::from(a.2) + f64::from(b.2 - a.2) * t).round() as i32;
        let droop = 4.0 * t * (1.0 - t) * sag;
        let y = (f64::from(a.1 + 2) + f64::from(b.1 - (a.1 + 2)) * t - droop).round() as i32;

        if i == steps / 2 {
            // Glowing arcane crystal link collar in the center of the span!
            canvas.set(x, y, z, p.sea_lantern);
            canvas.set_if_air(x, y + 1, z, p.glass_cyan);
            canvas.set_if_air(x, y - 1, z, p.glass_cyan);
        } else if i % 3 == 0 {
            canvas.set_if_air(x, y, z, p.cobble_wall);
        } else {
            canvas.set_if_air(x, y, z, p.dark_oak_fence);
        }
    }
}

// ============================================================================
// PASS 8: SCULPTED MULTI-BRANCH ORGANIC TREES, PARAPETS, LAMPS & WILDFLOWERS
// ============================================================================

fn decorate_landscape_trees_and_parapets(canvas: &mut MapCanvas, p: &Palette) {
    // 1. Multi-Branch Oak Trees
    for &(tx, ty, tz, height, seed) in &[
        (-31, DECK_Y + 1, 14, 10, 1101u32), // SW Market Grove
        (-31, DECK_Y + 1, -15, 9, 1102),    // NW Observatory-Gazebo Garden
        (36, DECK_Y + 1, -31, 9, 1103),     // NE Pavilion Woodland
        (-20, DECK_Y + 1, 35, 9, 1104),     // SW Terrace
        (40, DECK_Y + 11, 2, 8, 1105),      // East Cliff Crest Oak
    ] {
        build_grand_oak_tree(canvas, p, tx, ty, tz, height, seed);
    }

    // 2. Sculpted Multi-Branch Cherry-Blossom Trees
    for &(tx, ty, tz, height, seed) in &[
        (11, DECK_Y + 1, 33, 8, 1201u32),  // SE Koi Pond South Bank
        (26, DECK_Y + 1, 19, 8, 1202),     // SE Koi Pond East Bank
        (42, DECK_Y + 9, 21, 8, 1203),     // East Cliff Waterfall Crest
        (-10, DECK_Y + 1, 33, 8, 1204),    // SW Promenade Accent
        (-33, DECK_Y + 1, -9, 8, 1205),    // West Harbor Garden
        (-16, DECK_Y + 1, -22, 7, 1206),   // West Royal Courtyard Accent
        (16, DECK_Y + 1, -22, 7, 1207),    // East Royal Courtyard Accent
        (26, DECK_Y + 1, -34, 7, 1208),    // NE Sakura Tea Pavilion Accent
    ] {
        build_grand_blossom_tree(canvas, p, tx, ty, tz, height, seed);
    }

    // 3. Classical Mediterranean Cypress Trees flanking the Cathedral & Promenade
    for &(tx, tz, height) in &[
        (-26, -38, 10),
        (26, -38, 10),
        (-9, 25, 8),
        (9, 25, 8),
        (-22, 12, 8),
    ] {
        build_cypress_tree(canvas, p, tx, DECK_Y + 1, tz, height);
    }

    // 4. Ornate Classical Street Lamp Posts
    for &(lx, lz) in &[
        (-12, 8), (12, 8), (-15, -5), (15, -7),
        (-6, 15), (6, 15), (-6, 28), (6, 28),
        (-6, 36), (6, 36), (-18, -11), (19, -12),
        (-14, 24), (13, 15), (-14, -25), (14, -25),
    ] {
        build_citadel_lamp_post(canvas, p, lx, DECK_Y + 1, lz);
    }

    // 5. Perimeter Cliff Parapet Walls & Glowing Lantern Posts
    for x in -50i32..=50 {
        for z in -56i32..=48 {
            let field = main_island_field(x, z);
            if !(0.001..=0.055).contains(&field) {
                continue;
            }
            if (x <= -31 && z.abs() <= 4)
                || (x >= 43 && (14..=20).contains(&z))
                || ((19..=25).contains(&x) && z >= 32)
                || (x <= -26 && (21..=35).contains(&z))
                || (x >= 26 && (24..=36).contains(&z))
                || (x <= -32 && (-30..=-24).contains(&z))
                || (x.abs() <= 4 && z >= 45)
            {
                continue;
            }
            let top = canvas.get(x, DECK_Y, z).block_id();
            if is_full_standable_solid(top) && canvas.get(x, DECK_Y + 1, z).is_air() {
                let on_drop = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .any(|&(dx, dz)| main_island_field(x + dx, z + dz) <= 0.0);
                if on_drop {
                    if (x + z).rem_euclid(7) == 0 {
                        canvas.set(x, DECK_Y + 1, z, p.quartz_chiseled);
                        canvas.set(x, DECK_Y + 2, z, p.sea_lantern);
                        canvas.set(x, DECK_Y + 3, z, p.quartz_slab);
                    } else {
                        canvas.set(x, DECK_Y + 1, z, p.cobble_wall);
                    }
                }
            }
        }
    }

    // 6. Lush Wildflowers & Tallgrass strictly on GRASS blocks (outside parkour volume!)
    for x in -46i32..=46 {
        for z in -52i32..=44 {
            if (13..=31).contains(&x) && (-6..=10).contains(&z) {
                continue;
            }
            if canvas.get(x, DECK_Y, z).block_id() != block::GRASS || !canvas.get(x, DECK_Y + 1, z).is_air() {
                continue;
            }
            let h = coord_hash(x, DECK_Y + 1, z, 1301);
            if h.is_multiple_of(9) {
                let flora = match (h / 9) % 9 {
                    0 => BlockState::new(block::RED_FLOWER, 0),
                    1 => BlockState::new(block::RED_FLOWER, 1),
                    2 => BlockState::new(block::RED_FLOWER, 2),
                    3 => BlockState::new(block::RED_FLOWER, 3),
                    4 => BlockState::new(block::RED_FLOWER, 8),
                    5 => BlockState::new(block::RED_FLOWER, 7),
                    6 => BlockState::new(block::YELLOW_FLOWER, 0),
                    _ => BlockState::new(block::TALLGRASS, 1),
                };
                canvas.set(x, DECK_Y + 1, z, flora);
            }
        }
    }
}

/// Builds a true sculpted multi-branch Organic Grand Oak Tree with stair-flared root buttresses,
/// sturdy curved trunk splitting into 5 diagonal boughs, rich multi-species billowing canopy
/// (`OAK` + `DARK_OAK` + `JUNGLE` leaves, all no-decay `| 4`), and hanging fairy lanterns!
fn build_grand_oak_tree(
    canvas: &mut MapCanvas,
    p: &Palette,
    x: i32,
    base_y: i32,
    z: i32,
    height: i32,
    seed: u32,
) {
    // Flared root buttresses with sloped oak stairs hugging the base!
    for &(dx, dz, dir) in &[
        (1, 0, Direction::West),
        (-1, 0, Direction::East),
        (0, 1, Direction::North),
        (0, -1, Direction::South),
    ] {
        if !canvas.get(x + dx, base_y - 1, z + dz).is_air() {
            canvas.set(x + dx, base_y, z + dz, p.oak_log);
            canvas.set_if_air(x + dx * 2, base_y, z + dz * 2, stair(block::OAK_STAIRS, dir, false));
            canvas.set_if_air(x + dx, base_y + 1, z + dz, stair(block::OAK_STAIRS, dir, false));
        }
    }

    // Sturdy 2-block-thick lower trunk curving gracefully upward
    let mut tx = x;
    let mut tz = z;
    let lean_x = if seed.is_multiple_of(2) { 1 } else { -1 };
    let lean_z = if seed.is_multiple_of(3) { 1 } else { -1 };
    for dy in 0..height {
        if dy == height / 2 {
            tx += lean_x;
        }
        if dy == (height * 3) / 4 {
            tz += lean_z;
        }
        canvas.set(tx, base_y + dy, tz, p.oak_log);
        if dy <= height / 2 {
            canvas.set(x + lean_x, base_y + dy, z, p.oak_log);
        }
    }

    // 5 Sweeping Diagonal Log Boughs radiating outward to support an asymmetric undulating canopy!
    let crown_y = base_y + height;
    let boughs = [
        (3, 1, 1, 2.9_f64),
        (-3, 0, -2, 2.8),
        (1, 1, -3, 2.7),
        (-2, 1, 3, 2.7),
        (0, 3, 0, 2.9),
        (2, 2, -1, 2.4),
        (-1, 2, 1, 2.5),
    ];
    for &(bx, by, bz, cr) in &boughs {
        // Connect diagonal branch logs from trunk fork out to cluster center
        for step in 1i32..=2 {
            let lx = tx + (bx * step) / 3;
            let ly = crown_y - 2 + (by * step) / 2;
            let lz = tz + (bz * step) / 3;
            canvas.set(lx, ly, lz, p.oak_log);
        }
        stamp_rich_oak_cluster(
            canvas,
            p,
            tx + bx,
            crown_y + by,
            tz + bz,
            cr,
            seed ^ (bx as u32).wrapping_mul(31) ^ (bz as u32).wrapping_mul(17),
        );
    }

    // Hanging fairy lanterns & dangling foliage tufts underneath the sweeping boughs!
    for &(dx, dz) in &[(2, 2), (-2, -1)] {
        if canvas.get(tx + dx, crown_y - 1, tz + dz).is_air()
            && canvas.get(tx + dx, crown_y - 2, tz + dz).is_air()
        {
            canvas.set(tx + dx, crown_y - 1, tz + dz, p.oak_fence);
            canvas.set(tx + dx, crown_y - 2, tz + dz, p.glowstone);
        }
    }
}

/// Builds a lush sculpted Sakura / Sky-Blossom Tree with curved dark-oak trunk, stair roots,
/// spreading diagonal boughs, billowing pink/magenta/white blossom clouds & drifting glass petals!
fn build_grand_blossom_tree(
    canvas: &mut MapCanvas,
    p: &Palette,
    x: i32,
    base_y: i32,
    z: i32,
    height: i32,
    seed: u32,
) {
    for &(dx, dz, dir) in &[
        (1, 0, Direction::West),
        (-1, 0, Direction::East),
        (0, 1, Direction::North),
        (0, -1, Direction::South),
    ] {
        if !canvas.get(x + dx, base_y - 1, z + dz).is_air() {
            canvas.set_if_air(x + dx, base_y, z + dz, stair(block::DARK_OAK_STAIRS, dir, false));
        }
    }

    let mut tx = x;
    let mut tz = z;
    for dy in 0..height {
        if dy == height / 2 {
            tx += if seed.is_multiple_of(2) { 1 } else { -1 };
            tz += if seed.is_multiple_of(3) { -1 } else { 1 };
        }
        canvas.set(tx, base_y + dy, tz, p.dark_oak_log);
    }
    let top_y = base_y + height;
    for &(bx, by, bz, cr) in &[
        (0, 2, 0, 2.8_f64),
        (3, 0, 1, 2.5),
        (-3, 1, -1, 2.5),
        (1, 0, -3, 2.3),
        (-1, 1, 3, 2.4),
        (2, 1, -2, 2.1),
    ] {
        canvas.set(tx + bx / 2, top_y - 1, tz + bz / 2, p.dark_oak_log);
        let ir = cr.ceil() as i32;
        for dx in -ir..=ir {
            for dy in -1i32..=2 {
                for dz in -ir..=ir {
                    let d = (f64::from(dx * dx + dz * dz) + f64::from(dy * dy) * 1.45).sqrt();
                    if d > cr {
                        continue;
                    }
                    let wx = tx + bx + dx;
                    let wy = top_y + by + dy;
                    let wz = tz + bz + dz;
                    let h = coord_hash(wx, wy, wz, seed);
                    if d > cr - 0.55 && h.is_multiple_of(3) {
                        continue;
                    }
                    let petal = match h % 8 {
                        0 | 1 => p.glass_pink,
                        2 => p.wool_magenta,
                        3 => p.clay_pink,
                        4 => p.wool_white,
                        5 => p.pane_pink,
                        _ => p.wool_pink,
                    };
                    canvas.set_if_air(wx, wy, wz, petal);
                }
            }
        }
    }
    // Delicate drifting blossom petals beneath canopy
    for &(dx, dz) in &[(2, 2), (-2, -2), (3, -1), (-1, 3)] {
        canvas.set_if_air(tx + dx, top_y - 2, tz + dz, p.pane_pink);
    }
}

fn build_cypress_tree(
    canvas: &mut MapCanvas,
    p: &Palette,
    x: i32,
    base_y: i32,
    z: i32,
    height: i32,
) {
    canvas.set(x, base_y, z, p.spruce_log);
    for dy in 1..height {
        canvas.set(x, base_y + dy, z, p.spruce_log);
        if dy >= 2 && dy <= height - 2 {
            let leaf = if dy % 2 == 0 { p.spruce_leaves } else { p.dark_oak_leaves };
            for &(ox, oz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
                canvas.set_if_air(x + ox, base_y + dy, z + oz, leaf);
            }
        }
    }
    canvas.set_if_air(x, base_y + height, z, p.spruce_leaves);
    canvas.set_if_air(x, base_y + height + 1, z, p.spruce_leaves);
}

fn stamp_rich_oak_cluster(
    canvas: &mut MapCanvas,
    p: &Palette,
    cx: i32,
    cy: i32,
    cz: i32,
    radius: f64,
    seed: u32,
) {
    let ir = radius.ceil() as i32;
    for dx in -ir..=ir {
        for dy in -2i32..=2 {
            for dz in -ir..=ir {
                let d = (f64::from(dx * dx + dz * dz) + f64::from(dy * dy) * 1.45).sqrt();
                if d > radius {
                    continue;
                }
                let wx = cx + dx;
                let wy = cy + dy;
                let wz = cz + dz;
                let h = coord_hash(wx, wy, wz, seed);
                if d > radius - 0.5 && h.is_multiple_of(3) {
                    continue;
                }
                // Shaded bottom leaves use dark oak; sunlit upper crowns blend oak + bright jungle/birch!
                let mat = if dy <= -1 {
                    p.dark_oak_leaves
                } else if dy >= 1 && h.is_multiple_of(4) {
                    p.jungle_leaves
                } else if h.is_multiple_of(7) {
                    p.birch_leaves
                } else {
                    p.oak_leaves
                };
                canvas.set_if_air(wx, wy, wz, mat);
            }
        }
    }
}

fn build_citadel_lamp_post(canvas: &mut MapCanvas, p: &Palette, x: i32, base_y: i32, z: i32) {
    canvas.set(x, base_y, z, p.cobble_wall);
    canvas.set(x, base_y + 1, z, p.dark_oak_fence);
    canvas.set(x, base_y + 2, z, p.dark_oak_fence);
    canvas.set(x, base_y + 3, z, p.sea_lantern);
    canvas.set(x, base_y + 4, z, p.quartz_slab);
}

// ============================================================================
// PASS 9: AUTHORITATIVE HARD INVARIANT ANCHORS
// ============================================================================

fn stamp_hard_invariant_anchors(canvas: &mut MapCanvas, p: &Palette) {
    // 1. Spawn Plaza (0, 64, 0), /setlobby spot (3, 64, -5), & guaranteed open air
    canvas.set(0, DECK_Y, 0, p.gold);
    for y in (DECK_Y + 1)..=(DECK_Y + 8) {
        canvas.set(0, y, 0, BlockState::AIR);
        canvas.set(3, y, -5, BlockState::AIR);
    }
    if !is_full_standable_solid(canvas.get(3, DECK_Y, -5).block_id()) {
        canvas.set(3, DECK_Y, -5, p.quartz);
    }

    // 2. All 7 NPC pedestals + 5-block clear headroom above every NPC
    let (rx, rz) = RUSH_NPC_PAD;
    canvas.set(rx, DECK_Y, rz, p.wool_red);
    for y in (DECK_Y + 1)..=(DECK_Y + 5) {
        canvas.set(rx, y, rz, BlockState::AIR);
    }
    for &((nx, nz), bid, meta) in &ELEVATED_NPC_PEDESTALS {
        canvas.set(nx, DECK_Y, nz, p.quartz_chiseled);
        canvas.set(nx, DECK_Y + 1, nz, BlockState::new(bid, meta));
        for y in (DECK_Y + 2)..=(DECK_Y + 6) {
            canvas.set(nx, y, nz, BlockState::AIR);
        }
    }

    // 3. Ender Chest Shrine (-21, 65, 0) meta 5 + open access at (-20..-19, 64..66, 0)
    canvas.set(-21, DECK_Y, 0, p.obsidian);
    canvas.place_chest(BlockPos::new(-21, DECK_Y + 1, 0), Direction::East, true);
    for x in -20i32..=-19 {
        if !is_full_standable_solid(canvas.get(x, DECK_Y, 0).block_id()) {
            canvas.set(x, DECK_Y, 0, p.quartz);
        }
        canvas.set(x, DECK_Y + 1, 0, BlockState::AIR);
        canvas.set(x, DECK_Y + 2, 0, BlockState::AIR);
    }

    // 4. North Colonnade Entablature Line (x in -12..=12, y = 72, z = -17)
    for x in -12i32..=12 {
        let mat = if x.rem_euclid(4) == 0 {
            p.sea_lantern
        } else if x.abs() % 2 == 1 {
            p.quartz_chiseled
        } else {
            p.quartz
        };
        canvas.set(x, 72, -17, mat);
    }

    // 5. Exact 11-Step East Parkour + Takeoff + Summit + Slime Cushion + Jump Corridors!
    let mut route: Vec<ParkourPad> = Vec::with_capacity(1 + BW_LOBBY_PARKOUR_PADS.len());
    route.push(BW_LOBBY_PARKOUR_TAKEOFF);
    route.extend_from_slice(&BW_LOBBY_PARKOUR_PADS);

    for pair in route.windows(2) {
        let prev = pair[0];
        let next = pair[1];
        let min_x = prev.min_x.min(next.min_x);
        let max_x = prev.max_x_exclusive().max(next.max_x_exclusive());
        let min_z = prev.min_z.min(next.min_z);
        let max_z = prev.max_z_exclusive().max(next.max_z_exclusive());
        for x in min_x..max_x {
            for z in min_z..max_z {
                for y in (prev.y + 1)..=(next.y + 4) {
                    canvas.set(x, y, z, BlockState::AIR);
                }
            }
        }
    }

    for dx in 0..BW_LOBBY_PARKOUR_TAKEOFF.size_x {
        for dz in 0..BW_LOBBY_PARKOUR_TAKEOFF.size_z {
            let x = BW_LOBBY_PARKOUR_TAKEOFF.min_x + dx;
            let z = BW_LOBBY_PARKOUR_TAKEOFF.min_z + dz;
            canvas.set(
                x,
                BW_LOBBY_PARKOUR_TAKEOFF.y,
                z,
                BlockState::new(
                    BW_LOBBY_PARKOUR_TAKEOFF.block_id,
                    BW_LOBBY_PARKOUR_TAKEOFF.metadata,
                ),
            );
            for cy in (BW_LOBBY_PARKOUR_TAKEOFF.y + 1)..=(BW_LOBBY_PARKOUR_TAKEOFF.y + 4) {
                canvas.set(x, cy, z, BlockState::AIR);
            }
        }
    }

    let last_idx = BW_LOBBY_PARKOUR_PADS.len() - 1;
    for (idx, pad) in BW_LOBBY_PARKOUR_PADS.iter().enumerate() {
        let base_mat = BlockState::new(pad.block_id, pad.metadata);
        for dx in 0..pad.size_x {
            for dz in 0..pad.size_z {
                let x = pad.min_x + dx;
                let z = pad.min_z + dz;
                let mat = if idx == last_idx && pad.size_x == 3 && pad.size_z == 3 {
                    if dx == 1 && dz == 1 {
                        p.diamond
                    } else if dx != 1 && dz != 1 {
                        p.sea_lantern
                    } else {
                        p.gold
                    }
                } else {
                    base_mat
                };
                canvas.set(x, pad.y, z, mat);
                for cy in (pad.y + 1)..=(pad.y + 4) {
                    canvas.set(x, cy, z, BlockState::AIR);
                }
            }
        }
    }

    let summit_y = BW_LOBBY_PARKOUR_PADS[last_idx].y;
    for dx in 0..BW_LOBBY_PARKOUR_SLIME_CUSHION.size_x {
        for dz in 0..BW_LOBBY_PARKOUR_SLIME_CUSHION.size_z {
            let x = BW_LOBBY_PARKOUR_SLIME_CUSHION.min_x + dx;
            let z = BW_LOBBY_PARKOUR_SLIME_CUSHION.min_z + dz;
            canvas.set(x, BW_LOBBY_PARKOUR_SLIME_CUSHION.y, z, p.slime);
            for cy in (BW_LOBBY_PARKOUR_SLIME_CUSHION.y + 1)..summit_y {
                canvas.set(x, cy, z, BlockState::AIR);
            }
        }
    }
}

// ============================================================================
// PASS 10: EXHAUSTIVE INVARIANT VERIFICATION
// ============================================================================

fn has_unobstructed_sightline(canvas: &MapCanvas, from: (f64, f64, f64), to: (f64, f64, f64)) -> bool {
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let dz = to.2 - from.2;
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    let steps = (dist * 10.0).ceil().max(1.0) as i32;
    let target_block = (to.0.floor() as i32, to.1.floor() as i32, to.2.floor() as i32);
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

/// Validates every single hard gameplay, sightline, footprint, colonnade, Ender Chest,
/// parkour, and 1.8.9 block hygiene invariant on `canvas`.
pub fn verify_lobby_invariants(canvas: &MapCanvas) {
    for (&pos, &state) in &canvas.blocks {
        assert!(
            pos.x.abs() <= MAX_ABS_XZ && (-MAX_ABS_XZ..=MAX_MEMORIAL_SOUTH_Z).contains(&pos.z),
            "bw_lobby block {pos:?} exceeds strict footprint x∈[-{MAX_ABS_XZ}..={MAX_ABS_XZ}], z∈[-{MAX_ABS_XZ}..={MAX_MEMORIAL_SOUTH_Z}]"
        );
        let cpos = pos.chunk_pos();
        assert!(
            (-4..=4).contains(&cpos.x) && (-4..=4).contains(&cpos.z),
            "bw_lobby block {pos:?} in chunk {cpos:?} exceeds [-4..=4] chunk bounds"
        );
        let id = state.block_id();
        assert!(
            !(id == block::WOOL && state.metadata() == 11),
            "bw_lobby must not contain blue wool (WOOL:11) at {pos:?}"
        );
        if matches!(id, block::LEAVES | block::LEAVES2) {
            assert!(
                (state.metadata() & 4) != 0,
                "bw_lobby leaves at {pos:?} missing no-decay bit (meta={})",
                state.metadata()
            );
        }
        if matches!(id, block::CHEST | block::ENDER_CHEST) {
            assert!(
                (2..=5).contains(&state.metadata()),
                "bw_lobby chest/ender_chest at {pos:?} has invalid facing meta {}",
                state.metadata()
            );
            assert!(
                canvas.get(pos.x, pos.y + 1, pos.z).is_air(),
                "bw_lobby chest/ender_chest at {pos:?} must have open air above"
            );
        }
    }

    // Verify Banner block entities conform to the lobby's cyan/purple diamond palette.
    for (pos, be) in &canvas.block_entities {
        if be.id != "Banner" {
            continue;
        }
        let (_, comp) = a05777mc_nbt::from_bytes(&be.nbt)
            .unwrap_or_else(|e| panic!("invalid Banner NBT at {pos:?}: {e}"));
        let base = comp
            .get_int("Base")
            .unwrap_or_else(|| panic!("Banner at {pos:?} missing Base int"));
        assert!(
            matches!(base, 5 | 6),
            "Banner at {pos:?} has unexpected Base color {base}"
        );
        if let Some(a05777mc_nbt::NbtTag::List(patterns)) = comp.get("Patterns") {
            for pat in patterns {
                if let a05777mc_nbt::NbtTag::Compound(pc) = pat {
                    let code = pc.get_str("Pattern").unwrap_or("");
                    assert!(
                        matches!(code, "bo" | "mr"),
                        "Banner at {pos:?} has unexpected pattern {code:?}"
                    );
                }
            }
        }
    }

    assert!(is_full_standable_solid(canvas.get(0, DECK_Y, 0).block_id()));
    assert!(is_full_standable_solid(canvas.get(3, DECK_Y, -5).block_id()));
    assert!(canvas.get(3, DECK_Y + 1, -5).is_air() && canvas.get(3, DECK_Y + 2, -5).is_air());
    for x in -10i32..=10 {
        for z in -10i32..=10 {
            if x * x + z * z <= 100 {
                assert!(
                    is_full_standable_solid(canvas.get(x, DECK_Y, z).block_id()),
                    "spawn plaza radius 10 floor missing solid block at ({x}, {DECK_Y}, {z})"
                );
                assert!(
                    canvas.get(x, DECK_Y + 1, z).is_air() && canvas.get(x, DECK_Y + 2, z).is_air(),
                    "spawn plaza radius 10 obstructed at ({x}, {z})"
                );
            }
        }
    }

    let spawn_eye = (0.5, 66.62, 0.5);
    assert!(block::is_solid(
        canvas.get(RUSH_NPC_PAD.0, DECK_Y, RUSH_NPC_PAD.1).block_id()
    ));
    for y in (DECK_Y + 1)..=(DECK_Y + 5) {
        assert!(canvas.get(RUSH_NPC_PAD.0, y, RUSH_NPC_PAD.1).is_air());
    }
    assert!(
        has_unobstructed_sightline(
            canvas,
            spawn_eye,
            (f64::from(RUSH_NPC_PAD.0) + 0.5, 66.2, f64::from(RUSH_NPC_PAD.1) + 0.5),
        ),
        "bw_rush sightline obstructed from spawn"
    );
    for &((nx, nz), _, _) in &ELEVATED_NPC_PEDESTALS {
        assert!(
            block::is_solid(canvas.get(nx, DECK_Y + 1, nz).block_id()),
            "NPC pedestal ({nx}, 65, {nz}) must be solid"
        );
        for y in (DECK_Y + 2)..=(DECK_Y + 6) {
            assert!(
                canvas.get(nx, y, nz).is_air(),
                "NPC headroom ({nx}, {y}, {nz}) must be air"
            );
        }
        assert!(
            has_unobstructed_sightline(
                canvas,
                spawn_eye,
                (f64::from(nx) + 0.5, 67.2, f64::from(nz) + 0.5),
            ),
            "NPC ({nx}, 66, {nz}) sightline obstructed from spawn"
        );
    }

    let ec = canvas.get(-21, 65, 0);
    assert_eq!(ec.block_id(), block::ENDER_CHEST);
    assert_eq!(ec.metadata(), 5);
    assert!(canvas.get(-21, 66, 0).is_air());
    assert!(is_full_standable_solid(canvas.get(-20, 64, 0).block_id()));
    assert!(is_full_standable_solid(canvas.get(-19, 64, 0).block_id()));
    assert!(canvas.get(-19, 65, 0).is_air() && canvas.get(-19, 66, 0).is_air());
    assert!(
        has_unobstructed_sightline(canvas, (-19.5, 66.62, 0.5), (-20.5, 65.5, 0.5)),
        "Ender Chest sightline from (-19.5, 65.0, 0.5) obstructed"
    );

    for x in -12i32..=12 {
        let want = if x.rem_euclid(4) == 0 {
            block::SEA_LANTERN
        } else {
            block::QUARTZ_BLOCK
        };
        assert_eq!(
            canvas.get(x, 72, -17).block_id(),
            want,
            "colonnade frieze mismatch at ({x}, 72, -17)"
        );
    }

    // 6. South Ceremonial Sky-Bridge, Memorial Island & `a05777` Memorial Pedestal invariants
    for z in 47i32..=61 {
        for x in -2i32..=2 {
            assert!(
                is_full_standable_solid(canvas.get(x, DECK_Y, z).block_id()),
                "south memorial bridge/approach missing solid floor at ({x}, {DECK_Y}, {z})"
            );
            for y in (DECK_Y + 1)..=(DECK_Y + 4) {
                assert!(
                    canvas.get(x, y, z).is_air(),
                    "south memorial bridge/approach obstructed at ({x}, {y}, {z})"
                );
            }
        }
    }
    // 360-degree walkable viewing walkways around the South Memorial Pedestal
    for x in -5i32..=5 {
        for z in 71i32..=74 {
            assert!(
                is_full_standable_solid(canvas.get(x, DECK_Y, z).block_id()),
                "south memorial rear viewing terrace missing solid floor at ({x}, {DECK_Y}, {z})"
            );
            for y in (DECK_Y + 1)..=(DECK_Y + 4) {
                assert!(
                    canvas.get(x, y, z).is_air(),
                    "south memorial rear viewing terrace obstructed at ({x}, {y}, {z})"
                );
            }
        }
    }
    for &sx in &[-1i32, 1] {
        for ax in 5i32..=7 {
            let x = sx * ax;
            for z in 63i32..=70 {
                assert!(
                    is_full_standable_solid(canvas.get(x, DECK_Y, z).block_id()),
                    "south memorial side promenade missing solid floor at ({x}, {DECK_Y}, {z})"
                );
                for y in (DECK_Y + 1)..=(DECK_Y + 4) {
                    assert!(
                        canvas.get(x, y, z).is_air(),
                        "south memorial side promenade obstructed at ({x}, {y}, {z})"
                    );
                }
            }
        }
    }
    // Central NPC pedestal surface at (0, 67, 66) (and surrounding 3×3 top stage) must be solid
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            let px = MEMORIAL_PEDESTAL_X + dx;
            let pz = MEMORIAL_PEDESTAL_Z + dz;
            assert!(
                is_full_standable_solid(
                    canvas.get(px, MEMORIAL_PEDESTAL_TOP_Y, pz).block_id()
                ),
                "south memorial NPC pedestal top stage missing solid block at ({px}, {MEMORIAL_PEDESTAL_TOP_Y}, {pz})"
            );
        }
    }
    // Full open-sky headroom above the pedestal for both 1× and 8× scaled Player NPCs
    for x in (MEMORIAL_PEDESTAL_X - 4)..=(MEMORIAL_PEDESTAL_X + 4) {
        for y in (MEMORIAL_PEDESTAL_TOP_Y + 1)..=(MEMORIAL_PEDESTAL_TOP_Y + 23) {
            for z in (MEMORIAL_PEDESTAL_Z - 4)..=(MEMORIAL_PEDESTAL_Z + 4) {
                assert!(
                    canvas.get(x, y, z).is_air(),
                    "south memorial NPC open-sky headroom obstructed at ({x}, {y}, {z})"
                );
            }
        }
    }
    // Inscribed North plaque rests solidly on its gold tablet backing block
    assert_eq!(
        canvas
            .get(MEMORIAL_PEDESTAL_X, DECK_Y + 2, MEMORIAL_PEDESTAL_Z - 4)
            .block_id(),
        block::WALL_SIGN,
        "south memorial wall sign missing at (0, 66, 62)"
    );
    assert!(
        is_full_standable_solid(
            canvas
                .get(MEMORIAL_PEDESTAL_X, DECK_Y + 2, MEMORIAL_PEDESTAL_Z - 3)
                .block_id()
        ),
        "south memorial wall sign backing block missing at (0, 66, 63)"
    );
    // Open-Sky Marble Crescent Colonnade pillars remain grounded and roof-free
    for &(ax, z) in &[(3i32, 76i32), (6, 75), (9, 74)] {
        for &sx in &[-1i32, 1] {
            let px = sx * ax;
            assert!(
                is_full_standable_solid(canvas.get(px, DECK_Y, z).block_id()),
                "crescent colonnade column missing solid foundation at ({px}, {DECK_Y}, {z})"
            );
            for y in 75i32..=90 {
                assert!(
                    canvas.get(px, y, z).is_air(),
                    "crescent colonnade must stay open-sky above finials at ({px}, {y}, {z})"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map_builder::build_bw_lobby_in_memory;
    use a05777mc_types::ChunkPos;
    use std::collections::HashSet;

    #[test]
    fn bw_lobby_meets_scale_invariants_and_chunk_bounds() {
        let canvas = build_lobby_canvas();
        verify_lobby_invariants(&canvas);

        let (min_y, max_y) = canvas.y_bounds();
        let (min_x, max_x, min_z, max_z) = canvas.xz_bounds();
        let unique_ids = canvas.unique_block_ids();

        let stair_slab_count = canvas
            .blocks
            .values()
            .filter(|s| {
                matches!(
                    s.block_id(),
                    block::OAK_STAIRS
                        | block::STONE_STAIRS
                        | block::BRICK_STAIRS
                        | block::STONE_BRICK_STAIRS
                        | block::NETHER_BRICK_STAIRS
                        | block::SANDSTONE_STAIRS
                        | block::SPRUCE_STAIRS
                        | block::BIRCH_STAIRS
                        | block::JUNGLE_STAIRS
                        | block::QUARTZ_STAIRS
                        | block::ACACIA_STAIRS
                        | block::DARK_OAK_STAIRS
                        | block::RED_SANDSTONE_STAIRS
                        | block::STONE_SLAB
                        | block::WOODEN_SLAB
                        | block::STONE_SLAB2
                )
            })
            .count();

        assert!(min_x >= -MAX_ABS_XZ && max_x <= MAX_ABS_XZ);
        assert!(min_z >= -MAX_ABS_XZ && max_z <= MAX_MEMORIAL_SOUTH_Z);
        assert!(min_y <= 22, "expected dramatic deep stalactite underside (min_y={min_y})");
        assert!(max_y >= 120, "expected soaring spire skyline (max_y={max_y})");
        assert!(
            stair_slab_count >= 2000,
            "expected rich architectural stair/slab relief (>=2000), got {stair_slab_count}"
        );
        assert!(
            unique_ids.len() >= 45,
            "expected rich block palette (>=45 IDs), got {}",
            unique_ids.len()
        );
        assert!(
            !canvas.block_entities.is_empty(),
            "expected authentic 1.8.9 block entities (banners, signs, flower pots)"
        );

        let chunks: HashSet<ChunkPos> = canvas.blocks.keys().map(|p| p.chunk_pos()).collect();
        assert!(
            chunks.len() >= 45,
            "expected grand lobby footprint (>=45 chunks), got {}",
            chunks.len()
        );
        for c in &chunks {
            assert!(
                (-4..=4).contains(&c.x) && (-4..=4).contains(&c.z),
                "chunk {c:?} escaped safe [-4..=4] bounds"
            );
        }

        let world = build_bw_lobby_in_memory();
        for &(cx, cz) in &[(5, 5), (-8, -8), (9, -9), (-10, 0)] {
            assert!(
                !world.is_chunk_loaded(ChunkPos::new(cx, cz)),
                "outer void chunk ({cx}, {cz}) must stay completely empty"
            );
        }
    }
}
