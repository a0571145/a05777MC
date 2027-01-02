// SPDX-License-Identifier: AGPL-3.0-only
//! Procedural builder for the a05777MC Duels Exclusive Lobby (`maps/duels_lobby`).
//!
//! Clean-room AGPL-3.0-only Minecraft 1.8.9–26.4.1 compatible world builder crafting a sunlit
//! **Grand Martial Colosseum & Training Sanctum**, distinct from both `bw_lobby` and `bedwars_lobby`:
//! - Strict horizontal footprint `|x|, |z| <= 56` (`<= 52` chunks, ~2.0–2.5 MiB RAM),
//!   `DUELS_LOBBY_VOID_Y = 40.0`, warm Mediterranean Savanna (`35`) sunlit biome.
//! - Floating carved Roman travertine, stone-brick, and polished-granite arched undercroft &
//!   tiered stone substructure (`y = 46..=63`) cradled by 8 sweeping flying buttresses.
//! - Sunlit oval marble & sandstone martial plaza (`y = 64`) centered on a walkable sunken
//!   exhibition sparring ring (`x ∈ [-5..=5], z ∈ [-3..=5], y = 63`) with 4 cardinal quartz steps.
//! - 7 elevated Duels Mode Champion pedestals (`y = 65`, standing `y = 66.0`) along a sweeping
//!   northern colonnade arc, plus 3 flush utility/navigation NPC pads (`y = 64`, standing `y = 65.0`),
//!   all with 100% unobstructed sightlines from spawn, `>= 4` air headroom, and `>= 3.0` spacing.
//! - Multi-story tiered Roman Colosseum amphitheater rim (`r = 26..=44, y = 65..=89`) with arched
//!   travertine colonnades, crimson & gold Velarium awnings, masonry-mounted imperial banners, and
//!   isolated crown fire braziers (`y = 90..=92`).
//! - North Grand Triple-Bay Triumphal Archway (`z = -24..-34`) crowned by a colossal crossed-swords
//!   & golden imperial shield victory crest (`y = 89..=104`) opening onto a North Sky Victory Terrace.
//! - West Blacksmith Armory Pavilion (behind `duels_kit_editor`) with sealed-lava forge hearth,
//!   lit furnaces, anvils, full quenching cauldrons, enchanting/crafting benches, bookshelves & chests.
//! - East Hall of Chronicles & Spectator Balcony (behind `duels_replays`) crowned by a ribbed
//!   classical marble dome (`build_dome`), central Ender Chest shrine (`facing = West`, air above),
//!   lectern bookshelves, and an elevated viewing gallery.
//! - South Imperial Entrance Gatehouse behind spawn with sky overlook & SE `goto_main` portal shrine.

use crate::block;
use crate::chunk::ChunkBlockEntity;
use crate::original_maps::primitives::{
    build_dome, build_sweeping_buttress, coord_hash, facing_meta_2_5, is_full_standable_solid,
    organic_noise, rot_0_15_for_dir, stair_meta, MapCanvas, StrataPalette,
};
use crate::World;
use a05777mc_nbt::{NbtCompound, NbtTag};
use a05777mc_types::{BlockPos, BlockState, ChunkPos, Direction, Location};
use std::collections::HashSet;
use std::f64::consts::PI;

/// Main martial plaza deck Y coordinate (players walk at `y = 65.0`).
const DECK_Y: i32 = 64;

/// Strict horizontal footprint boundary (`|x|, |z| <= 56`).
const MAX_ABS_XZ: i32 = 56;

/// Strict chunk budget ceiling (`<= 52` chunks, keeping memory ~2.0–2.5 MiB).
const MAX_CHUNKS: usize = 52;

/// Minecraft 1.8.9 Savanna biome ID (`35`) for sunlit golden Mediterranean skies & foliage.
const SAVANNA_BIOME_ID: u8 = 35;

/// Void reset Y threshold for the floating Duels Colosseum lobby.
pub const DUELS_LOBBY_VOID_Y: f64 = 40.0;

/// Exact player spawn `(x, y, z, yaw, pitch)` at the southern marble arrival medallion facing
/// North (`-Z`) straight across the sunken sparring ring toward the 7 champions & Triumphal Arch.
pub const DUELS_LOBBY_SPAWN: (f64, f64, f64, f32, f32) = (0.5, 65.0, 14.5, 180.0, 0.0);

/// Exact standable coordinates and facing yaws for all 10 Duels Lobby NPCs:
/// - 7 elevated Duels Mode Champions (`y = 66.0`, pedestal top at `y = 65`)
/// - 3 flush utility & hub-navigation NPCs (`y = 65.0`, plaza floor pad at `y = 64`)
pub const DUELS_LOBBY_NPCS: &[(&str, f64, f64, f64, f32)] = &[
    // 7 Duels Mode Champions (sweeping northern colonnade arc facing South toward plaza center)
    ("duels_classic", -12.5, 66.0, -6.5, -38.0),
    ("duels_nodebuff", -8.5, 66.0, -9.5, -26.0),
    ("duels_builduhc", -4.5, 66.0, -11.5, -14.0),
    ("duels_boxing", 0.5, 66.0, -12.5, 0.0),
    ("duels_bow", 5.5, 66.0, -11.5, 14.0),
    ("duels_op", 9.5, 66.0, -9.5, 26.0),
    ("duels_combo", 13.5, 66.0, -6.5, 38.0),
    // 3 Utility & Navigation NPCs
    ("duels_kit_editor", -9.5, 65.0, 5.5, -125.0),
    ("duels_replays", 10.5, 65.0, 5.5, 125.0),
    ("goto_main", 8.5, 65.0, 11.5, 145.0),
];

/// Canonical Ender Chest coordinate in the East Hall of Chronicles (`facing = West`, `meta = 4`).
const CHRONICLES_ENDER_CHEST: BlockPos = BlockPos::new(23, 65, 5);

/// Sunlit Roman Imperial palette of 100% vanilla MC 1.8.9 block states.
#[derive(Copy, Clone)]
struct ColosseumPalette {
    // Travertine, marble & imperial stone masonry
    sandstone: BlockState,
    sandstone_chiseled: BlockState,
    sandstone_smooth: BlockState,
    red_sandstone: BlockState,
    red_sandstone_chiseled: BlockState,
    red_sandstone_smooth: BlockState,
    quartz: BlockState,
    quartz_chiseled: BlockState,
    quartz_pillar_y: BlockState,
    quartz_pillar_x: BlockState,
    quartz_pillar_z: BlockState,
    granite: BlockState,
    pol_granite: BlockState,
    pol_diorite: BlockState,
    andesite: BlockState,
    pol_andesite: BlockState,
    cobble: BlockState,
    stone_brick: BlockState,
    mossy_sb: BlockState,
    cracked_sb: BlockState,
    chiseled_sb: BlockState,
    brick: BlockState,
    nether_brick: BlockState,
    clay_white: BlockState,
    clay_orange: BlockState,
    clay_yellow: BlockState,
    clay_red: BlockState,
    // Slabs, fences & structural trim
    sandstone_slab: BlockState,
    red_sandstone_slab: BlockState,
    quartz_slab: BlockState,
    sb_slab: BlockState,
    sb_slab_top: BlockState,
    dark_oak_slab: BlockState,
    cobble_wall: BlockState,
    nether_brick_fence: BlockState,
    dark_oak_fence: BlockState,
    iron_bars: BlockState,
    // Precious metals, gems & dark accents
    gold: BlockState,
    iron: BlockState,
    diamond: BlockState,
    emerald: BlockState,
    lapis: BlockState,
    redstone: BlockState,
    obsidian: BlockState,
    coal_block: BlockState,
    // Warm lighting, fire & stained glass
    glowstone: BlockState,
    sea_lantern: BlockState,
    netherrack: BlockState,
    fire: BlockState,
    glass_white: BlockState,
    glass_orange: BlockState,
    glass_yellow: BlockState,
    glass_lgray: BlockState,
    pane_yellow: BlockState,
    pane_red: BlockState,
    // Textiles, arena sand & foliage (ALL leaves strictly set | 4 no-decay bit!)
    sand: BlockState,
    wool_white: BlockState,
    wool_yellow: BlockState,
    wool_red: BlockState,
    carpet_red: BlockState,
    carpet_yellow: BlockState,
    carpet_white: BlockState,
    dirt: BlockState,
    grass: BlockState,
    spruce_log: BlockState,
    dark_oak_log: BlockState,
    dark_oak_planks: BlockState,
    spruce_leaves: BlockState,
    dark_oak_leaves: BlockState,
    // Craft & pavilion furnishings
    bookshelf: BlockState,
    enchant_table: BlockState,
    crafting_table: BlockState,
    anvil_ns: BlockState,
    cauldron_full: BlockState,
}

impl ColosseumPalette {
    const fn new() -> Self {
        Self {
            sandstone: BlockState::new(block::SANDSTONE, 0),
            sandstone_chiseled: BlockState::new(block::SANDSTONE, 1),
            sandstone_smooth: BlockState::new(block::SANDSTONE, 2),
            red_sandstone: BlockState::new(block::RED_SANDSTONE, 0),
            red_sandstone_chiseled: BlockState::new(block::RED_SANDSTONE, 1),
            red_sandstone_smooth: BlockState::new(block::RED_SANDSTONE, 2),
            quartz: BlockState::new(block::QUARTZ_BLOCK, 0),
            quartz_chiseled: BlockState::new(block::QUARTZ_BLOCK, 1),
            quartz_pillar_y: BlockState::new(block::QUARTZ_BLOCK, 2),
            quartz_pillar_x: BlockState::new(block::QUARTZ_BLOCK, 3),
            quartz_pillar_z: BlockState::new(block::QUARTZ_BLOCK, 4),
            granite: BlockState::new(block::STONE, 1),
            pol_granite: BlockState::new(block::STONE, 2),
            pol_diorite: BlockState::new(block::STONE, 4),
            andesite: BlockState::new(block::STONE, 5),
            pol_andesite: BlockState::new(block::STONE, 6),
            cobble: BlockState::new(block::COBBLESTONE, 0),
            stone_brick: BlockState::new(block::STONE_BRICK, 0),
            mossy_sb: BlockState::new(block::STONE_BRICK, 1),
            cracked_sb: BlockState::new(block::STONE_BRICK, 2),
            chiseled_sb: BlockState::new(block::STONE_BRICK, 3),
            brick: BlockState::new(block::BRICK, 0),
            nether_brick: BlockState::new(block::NETHER_BRICK, 0),
            clay_white: BlockState::new(block::STAINED_HARDENED_CLAY, 0),
            clay_orange: BlockState::new(block::STAINED_HARDENED_CLAY, 1),
            clay_yellow: BlockState::new(block::STAINED_HARDENED_CLAY, 4),
            clay_red: BlockState::new(block::STAINED_HARDENED_CLAY, 14),
            sandstone_slab: BlockState::new(block::STONE_SLAB, 1),
            red_sandstone_slab: BlockState::new(block::STONE_SLAB2, 0),
            quartz_slab: BlockState::new(block::STONE_SLAB, 7),
            sb_slab: BlockState::new(block::STONE_SLAB, 5),
            sb_slab_top: BlockState::new(block::STONE_SLAB, 5 | 8),
            dark_oak_slab: BlockState::new(block::WOODEN_SLAB, 5),
            cobble_wall: BlockState::new(block::COBBLESTONE_WALL, 0),
            nether_brick_fence: BlockState::new(block::NETHER_BRICK_FENCE, 0),
            dark_oak_fence: BlockState::new(block::DARK_OAK_FENCE, 0),
            iron_bars: BlockState::new(block::IRON_BARS, 0),
            gold: BlockState::new(block::GOLD_BLOCK, 0),
            iron: BlockState::new(block::IRON_BLOCK, 0),
            diamond: BlockState::new(block::DIAMOND_BLOCK, 0),
            emerald: BlockState::new(block::EMERALD_BLOCK, 0),
            lapis: BlockState::new(block::LAPIS_BLOCK, 0),
            redstone: BlockState::new(block::REDSTONE_BLOCK, 0),
            obsidian: BlockState::new(block::OBSIDIAN, 0),
            coal_block: BlockState::new(block::COAL_BLOCK, 0),
            glowstone: BlockState::new(block::GLOWSTONE, 0),
            sea_lantern: BlockState::new(block::SEA_LANTERN, 0),
            netherrack: BlockState::new(block::NETHERRACK, 0),
            fire: BlockState::new(block::FIRE, 0),
            glass_white: BlockState::new(block::STAINED_GLASS, 0),
            glass_orange: BlockState::new(block::STAINED_GLASS, 1),
            glass_yellow: BlockState::new(block::STAINED_GLASS, 4),
            glass_lgray: BlockState::new(block::STAINED_GLASS, 8),
            pane_yellow: BlockState::new(block::STAINED_GLASS_PANE, 4),
            pane_red: BlockState::new(block::STAINED_GLASS_PANE, 14),
            sand: BlockState::new(block::SAND, 0),
            wool_white: BlockState::new(block::WOOL, 0),
            wool_yellow: BlockState::new(block::WOOL, 4),
            wool_red: BlockState::new(block::WOOL, 14),
            carpet_red: BlockState::new(block::CARPET, 14),
            carpet_yellow: BlockState::new(block::CARPET, 4),
            carpet_white: BlockState::new(block::CARPET, 0),
            dirt: BlockState::new(block::DIRT, 0),
            grass: BlockState::new(block::GRASS, 0),
            spruce_log: BlockState::new(block::LOG, 1),
            dark_oak_log: BlockState::new(block::LOG2, 1),
            dark_oak_planks: BlockState::new(block::PLANKS, 5),
            // Strictly set | 4 no-decay bit on every leaf block!
            spruce_leaves: BlockState::new(block::LEAVES, 1 | 4),
            dark_oak_leaves: BlockState::new(block::LEAVES2, 1 | 4),
            bookshelf: BlockState::new(block::BOOKSHELF, 0),
            enchant_table: BlockState::new(block::ENCHANTING_TABLE, 0),
            crafting_table: BlockState::new(block::CRAFTING_TABLE, 0),
            anvil_ns: BlockState::new(block::ANVIL, 0),
            cauldron_full: BlockState::new(block::CAULDRON, 3),
        }
    }

    const fn undercroft_strata(&self) -> StrataPalette {
        StrataPalette {
            sub_surface: self.sandstone,
            deep_primary: self.stone_brick,
            deep_secondary: self.pol_granite,
            accent: self.granite,
            tip: Some(self.cobble),
        }
    }
}

#[inline]
const fn stair(id: u16, ascend: Direction, upside_down: bool) -> BlockState {
    BlockState::new(id, stair_meta(ascend, upside_down))
}

/// Elliptical normalized radius for the Colosseum's subtle N-S monumental oval (`rx=44.5, rz=45.5`).
#[inline]
fn ellipse_radius(x: i32, z: i32) -> f64 {
    f64::from(x).hypot(f64::from(z) / 1.022)
}

/// Returns `true` if `block_id` is solid masonry suitable for mounting a `WALL_BANNER` (`177`).
#[inline]
const fn is_solid_banner_masonry(block_id: u16) -> bool {
    matches!(
        block_id,
        block::STONE
            | block::COBBLESTONE
            | block::SANDSTONE
            | block::RED_SANDSTONE
            | block::QUARTZ_BLOCK
            | block::STONE_BRICK
            | block::BRICK
            | block::NETHER_BRICK
            | block::HARDENED_CLAY
            | block::STAINED_HARDENED_CLAY
            | block::GOLD_BLOCK
            | block::IRON_BLOCK
            | block::EMERALD_BLOCK
            | block::OBSIDIAN
    )
}

/// Places a 1.8.9 Wall Banner (`177`) with authentic `Banner` TileEntity NBT ONLY when its backing
/// block is solid masonry and both `pos` and the block directly below it are open air.
fn place_wall_banner(
    canvas: &mut MapCanvas,
    pos: BlockPos,
    facing: Direction,
    wool_meta: u8,
    patterns: &[(&str, u8)],
) -> bool {
    let back = match facing {
        Direction::North => BlockPos::new(pos.x, pos.y, pos.z + 1),
        Direction::South => BlockPos::new(pos.x, pos.y, pos.z - 1),
        Direction::West => BlockPos::new(pos.x + 1, pos.y, pos.z),
        Direction::East => BlockPos::new(pos.x - 1, pos.y, pos.z),
        _ => return false,
    };
    if !is_solid_banner_masonry(canvas.get_pos(back).block_id()) {
        return false;
    }
    if !canvas.get_pos(pos).is_air() || !canvas.get(pos.x, pos.y - 1, pos.z).is_air() {
        return false;
    }
    canvas.set_pos(
        pos,
        BlockState::new(block::WALL_BANNER, facing_meta_2_5(facing)),
    );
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
    true
}

/// Safely places a standing banner (`176`) only when resting on a full standable solid block
/// with open air at `pos` and `pos + (0, 1, 0)`.
fn place_safe_standing_banner(
    canvas: &mut MapCanvas,
    pos: BlockPos,
    facing: Direction,
    wool_meta: u8,
    patterns: &[(&str, u8)],
) {
    if is_full_standable_solid(canvas.get(pos.x, pos.y - 1, pos.z).block_id())
        && canvas.get_pos(pos).is_air()
        && canvas.get(pos.x, pos.y + 1, pos.z).is_air()
    {
        canvas.place_standing_banner(pos, rot_0_15_for_dir(facing), wool_meta, patterns);
    }
}

/// Places a recessed warm glowstone floor grate (`GLOWSTONE` at `y - 1`, stained glass at `y`),
/// which stays 100% flat full-cube standable while letting full block-light 14 illuminate `y + 1`.
#[inline]
fn set_recessed_light_tile(
    canvas: &mut MapCanvas,
    x: i32,
    y: i32,
    z: i32,
    glass: BlockState,
    p: &ColosseumPalette,
) {
    canvas.set(x, y - 1, z, p.glowstone);
    canvas.set(x, y, z, glass);
}

/// Builds the complete deterministic Duels Exclusive Lobby [`MapCanvas`] in memory.
pub fn build_duels_lobby_canvas() -> MapCanvas {
    let p = ColosseumPalette::new();
    let mut canvas = MapCanvas::new(SAVANNA_BIOME_ID);

    // Pass 1: Floating carved travertine/stone-brick/granite arched undercroft & tiered substructure
    sculpt_colosseum_undercroft(&mut canvas, &p);

    // Pass 2: Sunlit oval marble & sandstone martial plaza + central sunken exhibition sparring ring
    build_sunlit_plaza_and_sparring_ring(&mut canvas, &p);

    // Pass 3: Tiered Roman Colosseum amphitheater rim (r = 26..=44, y = 65..=89) with Velarium awnings
    build_colosseum_amphitheater_rim(&mut canvas, &p);

    // Pass 4: North Grand Triple-Bay Triumphal Archway, Crossed-Swords Victory Crest & Sky Terrace
    build_north_triumphal_arch_and_crest(&mut canvas, &p);

    // Pass 5: West Blacksmith Armory Pavilion (behind duels_kit_editor)
    build_west_armory_pavilion(&mut canvas, &p);

    // Pass 6: East Hall of Chronicles, Ribbed Dome, Ender Chest Shrine & Viewing Balcony
    build_east_chronicles_hall(&mut canvas, &p);

    // Pass 7: South Imperial Entrance Gatehouse, Sky Overlook & SE goto_main Portal Shrine
    build_south_imperial_gatehouse(&mut canvas, &p);

    // Pass 8: Northern Champion Honor Colonnade, 7 Elevated Mode Pedestals & 3 Utility NPC Pads
    build_champion_colonnade_and_pedestals(&mut canvas, &p);

    // Pass 9: Mediterranean Cypress Trees, Crimson & Gold Wall/Standing Banners & Crown Fire Braziers
    decorate_cypresses_banners_and_braziers(&mut canvas, &p);

    // Pass 10: Authoritative Hard-Invariant Anchor Stamp (Spawn, 10 NPCs, Sightlines & Ender Chest)
    stamp_hard_invariant_anchors(&mut canvas, &p);

    canvas
}

/// Populates `world` with the complete Duels Exclusive Lobby (`maps/duels_lobby`), including all
/// blocks, authentic 1.8.9 block entities (banners, signs, flower pots, skulls), Savanna biome,
/// and full sky/block lighting propagation.
pub fn populate_duels_lobby(world: &World) {
    let canvas = build_duels_lobby_canvas();
    if let Err(err) = verify_duels_lobby_invariants(&canvas) {
        panic!("duels_lobby failed invariant verification: {err}");
    }
    canvas.flush_to_world(world);
    let (sx, sy, sz, yaw, pitch) = DUELS_LOBBY_SPAWN;
    world.set_spawn_location(Location::new(sx, sy, sz, yaw, pitch, true));
}

// ============================================================================
// PASS 1: FLOATING COLOSSEUM ARCHED UNDERCROFT & TIERED SUBSTRUCTURE (y=46..64)
// ============================================================================

/// Returns whether `(x, z)` lies within the Colosseum's main oval or one of its 4 cardinal
/// bastion promontories (strictly bounded within `x ∈ [-47..=47], z ∈ [-48..=47]`).
fn in_colosseum_footprint(x: i32, z: i32) -> bool {
    if ellipse_radius(x, z) <= 44.5 {
        return true;
    }
    // North Triumphal Victory Terrace promontory (z = -48..-35)
    if (-48..=-35).contains(&z) {
        let half_w = 13.5 - (f64::from(-35 - z) / 14.0).powi(2) * 5.0;
        if f64::from(x.abs()) <= half_w {
            return true;
        }
    }
    // South Sky Overlook Terrace promontory (z = 34..=47)
    if (34..=47).contains(&z) {
        let half_w = 11.5 - (f64::from(z - 34) / 14.0).powi(2) * 4.5;
        if f64::from(x.abs()) <= half_w {
            return true;
        }
    }
    // West Armory Bastion promontory (x = -46..-36, z = -3..=13)
    if (-46..=-36).contains(&x) && (-3..=13).contains(&z) {
        let dz = f64::from(z - 5).abs();
        let half_z = 8.0 - (f64::from(-36 - x) / 11.0).powi(2) * 3.5;
        if dz <= half_z {
            return true;
        }
    }
    // East Chronicles Sky Balcony promontory (x = 36..=46, z = -3..=13)
    if (36..=46).contains(&x) && (-3..=13).contains(&z) {
        let dz = f64::from(z - 5).abs();
        let half_z = 8.0 - (f64::from(x - 36) / 11.0).powi(2) * 3.5;
        if dz <= half_z {
            return true;
        }
    }
    false
}

fn sculpt_colosseum_undercroft(canvas: &mut MapCanvas, p: &ColosseumPalette) {
    let strata = p.undercroft_strata();

    for x in -47i32..=47 {
        for z in -48i32..=47 {
            if !in_colosseum_footprint(x, z) {
                continue;
            }
            let er = ellipse_radius(x, z);
            let angle = f64::from(z).atan2(f64::from(x));
            let h = coord_hash(x, 58, z, 701);

            // Base plaza surface placeholder (refined in Pass 2)
            canvas.set(x, DECK_Y, z, p.sandstone_smooth);
            // Solid structural deck sub-slab (y = 62..=63)
            canvas.set(
                x,
                63,
                z,
                if er > 38.0 {
                    p.stone_brick
                } else {
                    p.sandstone
                },
            );
            canvas.set(
                x,
                62,
                z,
                if (x + z).rem_euclid(5) == 0 {
                    p.pol_granite
                } else {
                    p.stone_brick
                },
            );

            // 16 radiating Roman undercroft rib arches (every 22.5 degrees)
            let spoke_phase = ((angle + PI) / (2.0 * PI) * 16.0).fract();
            let on_rib = !(0.18..=0.82).contains(&spoke_phase);

            // Tiered carved Roman masonry drum descending y = 61 -> y = 49, plus keystone keel -> y = 46
            let noise = organic_noise(x, z, 409) * 1.1;
            let base_bottom = if er <= 14.0 {
                // Deep sculpted central keystone bastion down to y = 46..48
                46.5 + (er / 14.0) * 3.5 + noise
            } else if er <= 27.0 {
                // Mid structural drum (y = 49..=52)
                49.5 + ((er - 14.0) / 13.0) * 3.5 + noise * 0.8
            } else if er <= 39.5 {
                // Outer vaulted undercroft tier (y = 53..=58)
                let rib_drop = if on_rib { -2.2 } else { 0.8 };
                53.5 + ((er - 27.0) / 12.5) * 4.5 + rib_drop + noise * 0.5
            } else {
                // Cardinal promontory & outer podium apron (y = 58..=61)
                let edge_rise = ((er - 39.5) / 8.5).clamp(0.0, 1.0) * 2.5;
                58.0 + edge_rise
            };
            let min_y = (base_bottom.round() as i32).clamp(46, 61);

            for y in min_y..=61 {
                // Carve 16 sunlit semicircular undercroft arches into the outer masonry skirt!
                if (55..=60).contains(&y) && (34.0..=42.5).contains(&er) && !on_rib {
                    let arch_span = (spoke_phase - 0.5).abs();
                    let arch_ceil = 60.0 - (arch_span * 4.2).powi(2);
                    if f64::from(y) <= arch_ceil && er >= 36.5 {
                        continue;
                    }
                }
                let bh = coord_hash(x, y, z, 919);
                let mat = if y == min_y {
                    if er <= 15.0 {
                        strata.tip.unwrap_or(p.cobble)
                    } else if on_rib {
                        p.pol_granite
                    } else {
                        p.sandstone
                    }
                } else if y == 61 || y == 57 || y == 53 {
                    // Classical horizontal cornice & belt-course bands
                    if on_rib {
                        p.pol_granite
                    } else if (x + z).rem_euclid(4) == 0 {
                        p.sandstone_chiseled
                    } else {
                        p.sandstone
                    }
                } else if on_rib {
                    if y % 3 == 0 {
                        p.pol_granite
                    } else {
                        p.stone_brick
                    }
                } else if y <= 52 && bh.is_multiple_of(5) {
                    p.mossy_sb
                } else if bh.is_multiple_of(11) {
                    p.cracked_sb
                } else if bh.is_multiple_of(7) {
                    strata.accent
                } else if bh.is_multiple_of(3) {
                    p.sandstone
                } else if h.is_multiple_of(5) {
                    p.andesite
                } else {
                    strata.deep_primary
                };
                canvas.set(x, y, z, mat);
            }
        }
    }

    // 8 sweeping flying travertine & granite buttresses cradling the outer Colosseum podium
    for i in 0i32..8 {
        let theta = (f64::from(i) * 45.0 + 22.5).to_radians();
        let ux = theta.cos();
        let uz = theta.sin();
        build_sweeping_buttress(
            canvas,
            0,
            54,
            0,
            ux,
            uz,
            34.0,
            43.8,
            10.5,
            p.stone_brick,
            p.sandstone_smooth,
        );
    }

    // Decorative gilded keystone lantern beneath the central undercroft (y = 45..=47)
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            let m = dx.abs() + dz.abs();
            if m <= 2 {
                canvas.set(
                    dx,
                    46,
                    dz,
                    if m == 0 { p.sea_lantern } else { p.pol_granite },
                );
            }
            if m <= 1 {
                canvas.set(dx, 45, dz, if m == 0 { p.gold } else { p.stone_brick });
            }
        }
    }
}

// ============================================================================
// PASS 2: SUNLIT MARTIAL PLAZA (y=64) & SUNKEN EXHIBITION SPARRING RING (y=63)
// ============================================================================

fn build_sunlit_plaza_and_sparring_ring(canvas: &mut MapCanvas, p: &ColosseumPalette) {
    // 1. Sculpt the sunlit Roman marble & sandstone courtyard mosaic across r <= 27.5
    for x in -27i32..=27 {
        for z in -27i32..=27 {
            let er = ellipse_radius(x, z);
            if er > 27.5 {
                continue;
            }
            let r = f64::from(x).hypot(f64::from(z));
            let on_main_ns = x.abs() <= 2 && z >= 6;
            let on_main_ew = (z - 5).abs() <= 2 && x.abs() >= 7;

            let floor = if on_main_ns {
                if x == 0 {
                    if z.rem_euclid(4) == 0 {
                        p.gold
                    } else {
                        p.clay_red
                    }
                } else if x.abs() == 1 {
                    p.quartz
                } else {
                    p.sandstone_chiseled
                }
            } else if on_main_ew {
                if z == 5 {
                    if x.rem_euclid(4) == 0 {
                        p.gold
                    } else {
                        p.clay_orange
                    }
                } else if (z - 5).abs() == 1 {
                    p.quartz
                } else {
                    p.sandstone_chiseled
                }
            } else if (16.5..=17.8).contains(&r) || (23.2..=24.4).contains(&r) {
                // Concentric crimson & gold imperial rings framing the courtyard
                if (x + z).rem_euclid(3) == 0 {
                    p.gold
                } else {
                    p.red_sandstone_smooth
                }
            } else if (15.5..=16.5).contains(&r) || (24.4..=25.4).contains(&r) {
                p.quartz_chiseled
            } else if (x.abs() == z.abs()) && r >= 8.5 {
                // Diagonal marble sunburst rays
                p.quartz
            } else if (x + z).rem_euclid(2) == 0 {
                if (x.rem_euclid(4) == 0) && (z.rem_euclid(4) == 0) {
                    p.quartz_chiseled
                } else {
                    p.sandstone_smooth
                }
            } else if coord_hash(x, DECK_Y, z, 307).is_multiple_of(5) {
                p.pol_diorite
            } else {
                p.quartz
            };

            canvas.set(x, DECK_Y, z, floor);
            // Guarantee open sunlit air above the courtyard
            for y in (DECK_Y + 1)..=(DECK_Y + 14) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // 2. Concealed warm glowstone-under-glass & sea-lantern courtyard lighting lattice
    //    (100% flat full-cube standable at y = 64 -> bright >= 12 floor light day or night!)
    for gx in (-24i32..=24).step_by(6) {
        for gz in (-24i32..=24).step_by(6) {
            if ellipse_radius(gx, gz) > 25.0 {
                continue;
            }
            // Skip inside sunken sparring ring (lit separately below) and exact spawn tile
            if (-6..=6).contains(&gx) && (-4..=6).contains(&gz) {
                continue;
            }
            if gx == 0 && gz == 14 {
                continue;
            }
            if (gx + gz).rem_euclid(12) == 0 {
                canvas.set(gx, DECK_Y, gz, p.sea_lantern);
            } else {
                set_recessed_light_tile(canvas, gx, DECK_Y, gz, p.glass_yellow, p);
            }
        }
    }

    // Extra warm glowstone-under-glass promenade beacons flanking Spawn & utility lanes
    for &(lx, lz) in &[
        (-3, 14),
        (3, 14),
        (0, 10),
        (0, 18),
        (-3, 9),
        (3, 9),
        (-6, 12),
        (6, 12),
        (-12, 9),
        (12, 9),
        (-12, 1),
        (12, 1),
        (-8, -3),
        (8, -3),
        (0, -8),
        (-6, -8),
        (6, -8),
        (-14, -1),
        (14, -1),
    ] {
        set_recessed_light_tile(canvas, lx, DECK_Y, lz, p.glass_white, p);
    }

    // 3. Spawn Arrival Sunburst Medallion centered at (0, 64, 14)
    for dx in -3i32..=3 {
        for dz in -3i32..=3 {
            let m = dx.abs() + dz.abs();
            let wx = dx;
            let wz = 14 + dz;
            if m == 0 {
                canvas.set(wx, DECK_Y, wz, p.quartz_chiseled);
            } else if m == 1 {
                canvas.set(wx, DECK_Y, wz, p.gold);
            } else if m == 2 {
                canvas.set(
                    wx,
                    DECK_Y,
                    wz,
                    if dx == 0 || dz == 0 {
                        p.sea_lantern
                    } else {
                        p.quartz
                    },
                );
            } else if m == 3 {
                canvas.set(wx, DECK_Y, wz, p.clay_red);
            } else if dx.abs() <= 3 && dz.abs() <= 3 && (dx.abs() == 3 || dz.abs() == 3) {
                canvas.set(wx, DECK_Y, wz, p.sandstone_chiseled);
            }
        }
    }

    // 4. Central Sunken Exhibition Sparring Ring (x ∈ [-5..=5], z ∈ [-3..=5], floor at y = 63!)
    //    Walkable decorative mini-arena right in front of the 7 champions!
    for x in -5i32..=5 {
        for z in -3i32..=5 {
            // Solid sub-floor at y = 62 (so sand never falls & undercroft is sealed)
            canvas.set(x, 62, z, p.stone_brick);
            // Open air from y = 64 upward
            canvas.set(x, DECK_Y, z, BlockState::AIR);

            let dz = z - 1; // Pit center is (0, 63, 1)!
            let r = f64::from(x).hypot(f64::from(dz));
            let pit_tile = if x == 0 && dz == 0 {
                p.sea_lantern
            } else if x.abs() <= 1 && dz.abs() <= 1 {
                if x == 0 || dz == 0 {
                    p.gold
                } else {
                    p.clay_red
                }
            } else if (3.1..=4.1).contains(&r) {
                p.red_sandstone_smooth
            } else if x.abs() == 5 || z == -3 || z == 5 {
                if (x + z).rem_euclid(2) == 0 {
                    p.sandstone_chiseled
                } else {
                    p.sandstone_smooth
                }
            } else if x == 0 || dz == 0 || coord_hash(x, 63, z, 515).is_multiple_of(3) {
                p.sandstone_smooth
            } else {
                p.sand
            };
            canvas.set(x, 63, z, pit_tile);
        }
    }
    // 4 warm corner amber-glass floor lights inside the sunken sparring ring
    for &(lx, lz) in &[(-4, -2), (4, -2), (-4, 4), (4, 4)] {
        set_recessed_light_tile(canvas, lx, 63, lz, p.glass_orange, p);
    }

    // Flush gilded border rim around the sunken sparring ring (y = 64, zero blocking walls!)
    for x in -6i32..=6 {
        for z in -4i32..=6 {
            let on_x = x.abs() == 6;
            let on_z = z == -4 || z == 6;
            if !on_x && !on_z {
                continue;
            }
            let is_corner = on_x && on_z;
            let rim = if is_corner {
                p.gold
            } else if (x + z).rem_euclid(2) == 0 {
                p.quartz_chiseled
            } else {
                p.sandstone_chiseled
            };
            canvas.set(x, DECK_Y, z, rim);
        }
    }
    // Smooth 3-block-wide walkable quartz stairs descending into the sparring ring on all 4 sides!
    for x in -1i32..=1 {
        canvas.set(
            x,
            DECK_Y,
            -4,
            stair(block::QUARTZ_STAIRS, Direction::North, false),
        );
        canvas.set(
            x,
            DECK_Y,
            6,
            stair(block::QUARTZ_STAIRS, Direction::South, false),
        );
    }
    for z in 0i32..=2 {
        canvas.set(
            -6,
            DECK_Y,
            z,
            stair(block::QUARTZ_STAIRS, Direction::West, false),
        );
        canvas.set(
            6,
            DECK_Y,
            z,
            stair(block::QUARTZ_STAIRS, Direction::East, false),
        );
    }
}

// ============================================================================
// PASS 3: TIERED ROMAN COLOSSEUM AMPHITHEATER RIM (r = 26..=44, y = 65..=89)
// ============================================================================

/// Returns `true` if `(x, z)` lies inside one of the 4 cardinal hero landmark openings so the
/// Colosseum's curved amphitheater quadrants merge cleanly into the Arch, Gatehouse, Armory & Hall.
#[inline]
fn in_cardinal_portal_cutout(x: i32, z: i32) -> bool {
    let north = z <= -21 && x.abs() <= 17;
    let south = z >= 20 && x.abs() <= 12;
    let west = x <= -16 && (-2..=12).contains(&z);
    let east = x >= 16 && (-2..=12).contains(&z);
    north || south || west || east
}

fn build_colosseum_amphitheater_rim(canvas: &mut MapCanvas, p: &ColosseumPalette) {
    for x in -45i32..=45 {
        for z in -46i32..=46 {
            let er = ellipse_radius(x, z);
            if !(25.5..=44.2).contains(&er) {
                continue;
            }
            if in_cardinal_portal_cutout(x, z) {
                continue;
            }

            let angle = f64::from(z).atan2(f64::from(x)); // [-PI, PI]
            let deg = angle.to_degrees().rem_euclid(360.0);
            // 24 arched bays (15° each) around the Colosseum oval
            let bay_pos = (deg / 15.0).fract();
            let bay_idx = (deg / 15.0).floor() as i32;
            let on_pier = !(0.19..=0.81).contains(&bay_pos);
            let bay_center_dist = (bay_pos - 0.5).abs(); // 0 at arch apex, 0.5 at pier center

            // Check if this radial slice is one of the 4 diagonal spectator stairways (45°, 135°, 225°, 315°)
            let on_diag_stair = [45.0, 135.0, 225.0, 315.0]
                .iter()
                .any(|&a| ((deg - a + 540.0).rem_euclid(360.0) - 180.0).abs() <= 4.5);

            // --- LAYER 1: Lower Spectator Seating Tiers (er = 25.5..=32.8, y = 65..=70) ---
            if er <= 32.8 {
                let tier = ((er - 25.5) / 1.25).floor() as i32; // 0..=5
                let top_y = (DECK_Y + 1 + tier).min(70);
                for y in (DECK_Y + 1)..=top_y {
                    let mat = if y == top_y {
                        if on_diag_stair {
                            if (x + z).rem_euclid(3) == 0 {
                                p.sea_lantern
                            } else {
                                p.quartz
                            }
                        } else if tier == 0 {
                            // Front imperial podium parapet with crimson & gold VIP cushions
                            match bay_idx.rem_euclid(3) {
                                0 => p.clay_red,
                                1 => p.clay_yellow,
                                _ => p.sandstone_chiseled,
                            }
                        } else if tier == 5 {
                            p.quartz
                        } else if tier % 2 == 1 {
                            p.sandstone_smooth
                        } else {
                            p.stone_brick
                        }
                    } else {
                        p.stone_brick
                    };
                    canvas.set(x, y, z, mat);
                }
                // Place smooth outward-facing stair treads on the seating rows where clear
                if !on_diag_stair && (1..=4).contains(&tier) && (x + z).rem_euclid(2) == 0 {
                    let stair_dir = if x.abs() >= z.abs() {
                        if x > 0 {
                            Direction::East
                        } else {
                            Direction::West
                        }
                    } else if z > 0 {
                        Direction::South
                    } else {
                        Direction::North
                    };
                    canvas.set(
                        x,
                        top_y,
                        z,
                        stair(block::SANDSTONE_STAIRS, stair_dir, false),
                    );
                }
            }

            // --- LAYER 2: First-Story Ambulatory & Arched Travertine Colonnade (er = 32.8..=40.2, y = 70..=78) ---
            if (32.8..=40.2).contains(&er) {
                // Solid masonry backing beneath the upper ambulatory deck
                for y in (DECK_Y + 1)..=69 {
                    canvas.set(x, y, z, p.stone_brick);
                }
                // Bright walkable ambulatory gallery floor & arched bay sills at y = 70
                // Chunk-border-aware mosaic lighting guarantees >= 11 block light everywhere under the vault!
                let on_chunk_seam = x.rem_euclid(16) == 0
                    || x.rem_euclid(16) == 15
                    || z.rem_euclid(16) == 0
                    || z.rem_euclid(16) == 15;
                let on_mosaic_light = ((x.rem_euclid(3) == 0 && z.rem_euclid(3) == 0)
                    || ((x + 1).rem_euclid(3) == 0 && (z + 2).rem_euclid(3) == 0))
                    || (on_chunk_seam && (x + z).rem_euclid(2) == 0);
                if er <= 37.8 {
                    if on_mosaic_light {
                        set_recessed_light_tile(canvas, x, 70, z, p.glass_yellow, p);
                    } else if er <= 33.8 {
                        canvas.set(x, 70, z, p.quartz_chiseled);
                    } else {
                        canvas.set(x, 70, z, p.sandstone_smooth);
                    }
                } else if !on_pier && (on_mosaic_light || on_chunk_seam) {
                    set_recessed_light_tile(canvas, x, 70, z, p.glass_yellow, p);
                } else {
                    canvas.set(x, 70, z, p.sandstone_chiseled);
                }

                // First-story arched facade ring (er = 37.4..=40.2, y = 71..=78)
                if er >= 37.4 {
                    for y in 71..=78 {
                        let arch_open = !on_pier
                            && y <= 76
                            && (f64::from(y - 71) <= 5.2 - (bay_center_dist * 4.6).powi(2));
                        if arch_open {
                            continue;
                        }
                        let mat = if y == 78 {
                            if er >= 39.4 {
                                p.quartz
                            } else {
                                p.red_sandstone_smooth
                            }
                        } else if on_pier && er <= 38.4 {
                            // Engaged fluted quartz half-columns with warm recessed lantern sconces at y = 73!
                            if y == 73 {
                                p.glowstone
                            } else if y == 71 || y == 77 {
                                p.quartz_chiseled
                            } else {
                                p.quartz_pillar_y
                            }
                        } else if on_pier && er >= 39.5 {
                            if y % 3 == 0 {
                                p.pol_granite
                            } else {
                                p.sandstone_chiseled
                            }
                        } else if y == 77 && bay_center_dist < 0.08 {
                            // Glowing golden arch keystone
                            p.glowstone
                        } else if y == 77 {
                            p.sandstone_chiseled
                        } else {
                            p.sandstone_smooth
                        };
                        canvas.set(x, y, z, mat);
                    }
                } else {
                    // Vaulted ceiling over the ambulatory at y = 78
                    let ceil = if bay_center_dist < 0.12 && (34.5..=36.2).contains(&er) {
                        p.glowstone
                    } else {
                        p.sandstone_smooth
                    };
                    canvas.set(x, 78, z, ceil);
                }
            }

            // --- LAYER 3: Second-Story Arched Gallery & Imperial Attic Crown (er = 38.5..=44.2, y = 79..=89) ---
            if (38.5..=44.2).contains(&er) {
                // Raised Roman Colosseum exterior podium base around er = 42.8..=44.2 (seals unlit outer apron!)
                if er > 42.8 {
                    canvas.set(x, 65, z, p.stone_brick);
                    canvas.set(x, 66, z, p.sandstone_chiseled);
                    canvas.set(x, 67, z, p.quartz_slab);
                }
                // Ensure outer ring base rests solidly on the lower story (y = 65..=78)
                if er > 40.2 && er <= 42.8 {
                    for y in (DECK_Y + 1)..=78 {
                        let outer_open = !on_pier
                            && (67..=75).contains(&y)
                            && (f64::from(y - 67) <= 7.8 - (bay_center_dist * 5.2).powi(2));
                        if outer_open {
                            continue;
                        }
                        let m = if y == 70 || y == 78 {
                            p.sandstone_chiseled
                        } else if on_pier {
                            if y % 4 == 0 {
                                p.pol_granite
                            } else {
                                p.stone_brick
                            }
                        } else {
                            p.sandstone
                        };
                        canvas.set(x, y, z, m);
                    }
                }

                // Entablature frieze (y = 79..=80)
                if er <= 43.2 {
                    canvas.set(
                        x,
                        79,
                        z,
                        if er >= 42.2 {
                            p.red_sandstone_chiseled
                        } else if er <= 39.8 {
                            p.red_sandstone
                        } else {
                            p.sandstone_chiseled
                        },
                    );
                    canvas.set(x, 80, z, if on_pier { p.gold } else { p.quartz });
                }

                // Upper arched gallery (y = 81..=86)
                if (39.4..=42.8).contains(&er) {
                    for y in 81..=86 {
                        let upper_open = !on_pier
                            && y <= 85
                            && (f64::from(y - 81) <= 4.3 - (bay_center_dist * 4.5).powi(2));
                        if upper_open {
                            continue;
                        }
                        let mat = if on_pier && er <= 40.4 {
                            p.quartz_pillar_y
                        } else if y == 86 && bay_center_dist < 0.1 {
                            p.glowstone
                        } else if y == 86 {
                            p.red_sandstone_smooth
                        } else if on_pier && y % 2 == 0 {
                            p.pol_granite
                        } else {
                            p.sandstone_smooth
                        };
                        canvas.set(x, y, z, mat);
                    }
                }

                // Imperial attic parapet & stepped crown cornice (y = 87..=89)
                if (39.2..=43.5).contains(&er) {
                    canvas.set(
                        x,
                        87,
                        z,
                        if er >= 42.4 {
                            p.quartz
                        } else {
                            p.sandstone_chiseled
                        },
                    );
                    if (40.0..=42.6).contains(&er) {
                        canvas.set(
                            x,
                            88,
                            z,
                            if on_pier {
                                p.quartz_chiseled
                            } else {
                                p.sandstone_smooth
                            },
                        );
                        if on_pier || bay_center_dist < 0.12 {
                            canvas.set(
                                x,
                                89,
                                z,
                                if on_pier {
                                    p.quartz_slab
                                } else {
                                    p.sandstone_slab
                                },
                            );
                        }
                    }
                }
            }

            // --- VELARIUM SUN-SAIL AWNINGS (er = 32.0..=39.8, y = 86..=88) ---
            // Anchored solidly into the attic wall (er = 39.2..=39.8) with 6-connected stepped seams!
            // Strictly er <= 39.8 and y <= 88 -> >= 4 blocks clear of outer crown fire braziers (y = 92)!
            if (32.0..=39.8).contains(&er) {
                let slope_y = if er >= 36.2 {
                    88
                } else if er >= 34.0 {
                    87
                } else {
                    86
                };
                let at_step_seam = (33.3..=34.7).contains(&er) || (35.5..=36.9).contains(&er);
                if on_pier {
                    // Dark-oak velarium mast spars anchored into the attic wall and stepped cleanly
                    if er >= 37.2 {
                        canvas.set(x, 87, z, p.dark_oak_log);
                        canvas.set(x, 88, z, p.dark_oak_log);
                    } else {
                        canvas.set(x, slope_y, z, p.dark_oak_planks);
                        if at_step_seam {
                            canvas.set(x, slope_y + 1, z, p.dark_oak_fence);
                        }
                    }
                } else {
                    let stripe = match bay_idx.rem_euclid(3) {
                        0 => p.wool_red,
                        1 => p.wool_yellow,
                        _ => p.wool_white,
                    };
                    let sail = if er <= 32.8 { p.wool_yellow } else { stripe };
                    // Connect outer awning fabric cleanly across the entire bay into the attic wall & piers
                    canvas.set(x, slope_y, z, sail);
                    if er >= 38.4 {
                        canvas.set(x, 87, z, p.dark_oak_slab);
                    } else if at_step_seam {
                        canvas.set(x, slope_y + 1, z, sail);
                    }
                }
            }
        }
    }
}

// ============================================================================
// PASS 4: NORTH GRAND TRIUMPHAL ARCHWAY & CROSSED-SWORDS VICTORY CREST
// ============================================================================

fn build_north_triumphal_arch_and_crest(canvas: &mut MapCanvas, p: &ColosseumPalette) {
    // 1. Clear interior plaza transition and build grand marble floor beneath the Triumphal Arch
    for x in -17i32..=17 {
        for z in -48i32..=-21 {
            if !in_colosseum_footprint(x, z) {
                continue;
            }
            let floor = if x.abs() <= 2 {
                if z.rem_euclid(3) == 0 {
                    p.gold
                } else {
                    p.clay_red
                }
            } else if x.abs() == 3 {
                p.quartz_chiseled
            } else if (x + z).rem_euclid(2) == 0 {
                p.quartz
            } else {
                p.sandstone_smooth
            };
            canvas.set(x, DECK_Y, z, floor);
            for y in (DECK_Y + 1)..=92 {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // Bright chunk-border-aware recessed light tiles across ALL 3 Triumphal Arch bays & North Sky Terrace!
    for &z in &[-45i32, -41, -37, -33, -32, -29, -26, -23] {
        // Central bay (straddling x = -1 | 0 AND z = -33 | -32 chunk boundaries!)
        set_recessed_light_tile(canvas, -4, DECK_Y, z, p.glass_white, p);
        set_recessed_light_tile(canvas, -1, DECK_Y, z, p.glass_yellow, p);
        set_recessed_light_tile(canvas, 0, DECK_Y, z, p.glass_yellow, p);
        set_recessed_light_tile(canvas, 4, DECK_Y, z, p.glass_white, p);
        // Side triumphal arch bays (x = -13..-10 and x = 10..13)
        if (-34..=-24).contains(&z) {
            set_recessed_light_tile(canvas, -12, DECK_Y, z, p.glass_white, p);
            set_recessed_light_tile(canvas, -11, DECK_Y, z, p.glass_white, p);
            set_recessed_light_tile(canvas, 11, DECK_Y, z, p.glass_white, p);
            set_recessed_light_tile(canvas, 12, DECK_Y, z, p.glass_white, p);
        }
    }

    // 2. Monumental Triple-Bay Roman Triumphal Arch (x ∈ [-17..=17], z ∈ [-33..=-25], y = 65..=88)
    for x in -17i32..=17 {
        for z in -33i32..=-25 {
            let ax = x.abs();
            let on_face = z == -25 || z == -33;
            let in_center_bay = ax <= 5;
            let in_side_bay = (10..=13).contains(&ax);
            let on_inner_pier = (6..=9).contains(&ax);
            let on_outer_pier = (14..=17).contains(&ax);

            for y in 65..=88 {
                // Carve semicircular central coffered vault (x ∈ [-5..=5], apex at y = 80)
                if in_center_bay && y <= 80 {
                    let dy = f64::from((y - 74).max(0));
                    if y < 74 || (f64::from(ax).hypot(dy) <= 5.4) {
                        continue;
                    }
                }
                // Carve flanking side triumphal arches (x ∈ [±10..±13], apex at y = 75)
                if in_side_bay && y <= 75 {
                    let side_dx = (f64::from(ax) - 11.5).abs();
                    let dy = f64::from((y - 72).max(0));
                    if y < 72 || side_dx.hypot(dy) <= 2.35 {
                        continue;
                    }
                }

                // Material articulation: classical Roman marble, travertine, red sandstone & gold!
                let mat = if y == 88 {
                    // Top attic coping
                    if on_face {
                        p.quartz_slab
                    } else if ax == 17 {
                        p.red_sandstone_slab
                    } else {
                        p.sandstone_smooth
                    }
                } else if y == 87 {
                    // Projecting upper cornice
                    if on_face {
                        p.quartz_pillar_x
                    } else {
                        p.sandstone_chiseled
                    }
                } else if y == 85 || y == 86 {
                    // Attic triumphal inscription frieze
                    if on_face && ax <= 7 {
                        if y == 85 && ax % 2 == 0 {
                            p.gold
                        } else {
                            p.quartz_chiseled
                        }
                    } else if on_face && (on_inner_pier || on_outer_pier) {
                        p.red_sandstone_chiseled
                    } else {
                        p.sandstone_smooth
                    }
                } else if y == 83 || y == 84 {
                    // Main entablature belt course
                    if y == 83 {
                        p.red_sandstone_smooth
                    } else if on_face {
                        p.quartz_pillar_x
                    } else {
                        p.quartz_pillar_z
                    }
                } else if y == 81 && in_center_bay {
                    // Recessed coffered vault ceiling lighting inside the central arch!
                    if (z == -27 || z == -29 || z == -31) && (ax == 0 || ax == 3) {
                        p.sea_lantern
                    } else {
                        p.quartz_chiseled
                    }
                } else if (on_inner_pier || on_outer_pier)
                    && on_face
                    && (ax == 7 || ax == 8 || ax == 15)
                {
                    // Fluted Roman marble triumphal columns standing proud on pier faces
                    if y == 65 || y == 66 {
                        p.sandstone_chiseled
                    } else if y == 82 {
                        p.gold
                    } else {
                        p.quartz_pillar_y
                    }
                } else if y == 65 || y == 76 || y == 82 {
                    p.sandstone_chiseled
                } else if (x + y + z).rem_euclid(7) == 0 {
                    p.pol_granite
                } else {
                    p.sandstone_smooth
                };
                canvas.set(x, y, z, mat);
            }
        }
    }

    // Overhanging carved quartz & red-sandstone cornice moldings along North & South faces of the arch
    for x in -17i32..=17 {
        let lower_id = if x.abs() <= 5 {
            block::RED_SANDSTONE_STAIRS
        } else {
            block::QUARTZ_STAIRS
        };
        canvas.set(x, 83, -24, stair(lower_id, Direction::North, true));
        canvas.set(
            x,
            87,
            -24,
            stair(block::QUARTZ_STAIRS, Direction::North, true),
        );
        canvas.set(x, 83, -34, stair(lower_id, Direction::South, true));
        canvas.set(
            x,
            87,
            -34,
            stair(block::QUARTZ_STAIRS, Direction::South, true),
        );
    }

    // Engaged front plinth bases & pier lighting sconces on South/North arch faces + inner passage bays
    for &px in &[-15, -8, -7, 7, 8, 15] {
        canvas.set(px, 65, -24, p.quartz_chiseled);
        canvas.set(px, 65, -34, p.quartz_chiseled);
    }
    for &px in &[-14, -9, -6, 6, 9, 14] {
        for &pz in &[-32, -29, -26] {
            canvas.set(px, 68, pz, p.glowstone);
        }
    }

    // 3. COLOSSAL CARVED CROSSED-SWORDS & GOLDEN IMPERIAL SHIELD VICTORY CREST (y = 88..=104, z = -29)
    //    Dramatically visible on the northern skyline directly behind the 7 mode champions!
    // Solid stepped marble plinth on top of the attic (y = 88..=89)
    for x in -9i32..=9 {
        for z in -31i32..=-27 {
            canvas.set(x, 88, z, p.quartz);
            if x.abs() <= 7 && (-30..=-28).contains(&z) {
                canvas.set(x, 89, z, p.sandstone_chiseled);
            }
        }
    }

    // Two monumental 6-connected diagonal broadswords crossing at (0, 95, -29)
    for &sign in &[-1i32, 1i32] {
        // Pommel & 6-connected obsidian grip rising solidly from (±9, 89) to (±6, 91)
        canvas.set(sign * 9, 89, -29, p.diamond);
        canvas.set(sign * 8, 89, -29, p.obsidian);
        canvas.set(sign * 8, 90, -29, p.obsidian);
        canvas.set(sign * 7, 90, -29, p.obsidian);
        canvas.set(sign * 7, 91, -29, p.obsidian);
        canvas.set(sign * 6, 91, -29, p.obsidian);
        // Ornate 6-connected golden crossguard perpendicular to blade around (±6, 92)
        for g in -2i32..=2 {
            let gx = sign * (6 - g);
            let gy = 92 - g;
            canvas.set(gx, gy, -29, if g == 0 { p.glowstone } else { p.gold });
            if g < 2 {
                canvas.set(gx, gy - 1, -29, p.gold);
            }
            if g.abs() <= 1 {
                canvas.set(gx, gy, -28, p.gold);
                canvas.set(gx, gy, -30, p.gold);
            }
        }
        // Gleaming 6-connected double-edged broadsword blade climbing diagonally to tip at (∓10, 104)
        let mut prev_by = 92;
        for step in 0i32..=15 {
            let bx = sign * (5 - step);
            let by = 92 + (step * 12) / 15;
            let blade_mat = if step >= 14 {
                p.sea_lantern
            } else if step >= 11 {
                p.diamond
            } else if step % 2 == 0 {
                p.iron
            } else {
                p.quartz
            };
            canvas.set(bx, by, -29, blade_mat);
            if by > prev_by {
                // Bridge diagonal step orthogonally so blade tip never floats disconnected!
                canvas.set(bx, by - 1, -29, if step >= 12 { p.diamond } else { p.quartz });
            }
            // Sculpted blade thickness & fuller bevel
            if step <= 12 {
                canvas.set(bx, by + 1, -29, p.quartz);
                canvas.set(bx, by, -28, if step % 3 == 0 { p.quartz } else { p.iron });
                canvas.set(bx, by, -30, p.iron);
            }
            prev_by = by;
        }
    }

    // Central Golden Imperial Heraldic Shield & Laurel Crown (x ∈ [-4..=4], y = 90..=101, z = -30..-28)
    for dx in -4i32..=4 {
        for dy in 0i32..=9 {
            let wy = 90 + dy;
            // Pointed heater-shield silhouette (tapers to point at bottom y=90)
            let max_w = match dy {
                0 => 0,
                1 => 1,
                2 => 2,
                3 => 3,
                4..=8 => 4,
                _ => 3,
            };
            if dx.abs() > max_w {
                continue;
            }
            let on_rim = dx.abs() == max_w || dy == 9 || dy == 0;
            let center_star =
                (dx == 0 && (dy == 4 || dy == 5 || dy == 6)) || (dy == 5 && dx.abs() <= 1);
            let face_mat = if on_rim {
                p.gold
            } else if center_star {
                p.sea_lantern
            } else if (dx + dy).rem_euclid(2) == 0 {
                p.redstone
            } else {
                p.clay_red
            };
            canvas.set(dx, wy, -28, face_mat);
            canvas.set(dx, wy, -30, face_mat);
            if on_rim || center_star {
                canvas.set(dx, wy, -29, p.gold);
            }
        }
    }
    // Blazing golden victory crown pinnacle atop the shield (y = 100..=103)
    canvas.set(-2, 100, -29, p.gold);
    canvas.set(0, 100, -29, p.gold);
    canvas.set(2, 100, -29, p.gold);
    canvas.set(-1, 101, -29, p.gold);
    canvas.set(0, 101, -29, p.sea_lantern);
    canvas.set(1, 101, -29, p.gold);
    canvas.set(0, 102, -29, p.gold);
    canvas.set(0, 103, -29, p.sea_lantern);

    // Twin stone triumphal fire braziers atop the outer arch piers (100% non-flammable stone/quartz!)
    for &bx in &[-15, 15] {
        build_isolated_fire_brazier(canvas, bx, 89, -29, p);
    }

    // 4. North Victory Sky Overlook Terrace (z = -35..-48)
    for x in -13i32..=13 {
        for z in -48i32..=-35 {
            if !in_colosseum_footprint(x, z) {
                continue;
            }
            let is_edge = !in_colosseum_footprint(x + 1, z)
                || !in_colosseum_footprint(x - 1, z)
                || !in_colosseum_footprint(x, z - 1);
            if is_edge {
                canvas.set(
                    x,
                    65,
                    z,
                    if (x + z).rem_euclid(3) == 0 {
                        p.quartz_chiseled
                    } else {
                        p.quartz_slab
                    },
                );
                if (x + z).rem_euclid(6) == 0 {
                    canvas.set(x, 66, z, p.glowstone);
                    canvas.set(x, 67, z, p.quartz_slab);
                }
            }
        }
    }

    // Twin victory obelisks flanking the North Sky Terrace
    for &ox in &[-7, 7] {
        canvas.set(ox, 65, -43, p.quartz_chiseled);
        canvas.set(ox, 66, -43, p.quartz_pillar_y);
        canvas.set(ox, 67, -43, p.quartz_pillar_y);
        canvas.set(ox, 68, -43, p.gold);
        canvas.set(ox, 69, -43, p.sea_lantern);
        canvas.set(ox, 70, -43, p.quartz_slab);
    }

    // Central Victory Monument Stele at (0, 65..=68, -45) with authentic MC 1.8.9 Wall Sign
    canvas.set(0, 65, -45, p.quartz_chiseled);
    canvas.set(0, 66, -45, p.quartz_chiseled);
    canvas.set(0, 67, -45, p.gold);
    canvas.set(0, 68, -45, p.sea_lantern);
    canvas.set(
        -1,
        65,
        -45,
        stair(block::QUARTZ_STAIRS, Direction::East, false),
    );
    canvas.set(
        1,
        65,
        -45,
        stair(block::QUARTZ_STAIRS, Direction::West, false),
    );
    canvas.place_wall_sign(
        BlockPos::new(0, 66, -44),
        Direction::South,
        [
            "IMPERIAL DUELS",
            "HALL OF VICTORS",
            "FORGE YOUR GLORY",
            "A05777MC ARENA",
        ],
    );
}

// ============================================================================
// PASS 5: WEST BLACKSMITH ARMORY PAVILION (behind duels_kit_editor)
// ============================================================================

fn build_west_armory_pavilion(canvas: &mut MapCanvas, p: &ColosseumPalette) {
    // Footprint: x ∈ [-34..=-17], z ∈ [-1..=11] (centered on z = 5 directly behind duels_kit_editor!)
    for x in -36i32..=-17 {
        for z in -1i32..=11 {
            // Solid rustic smithing floor at y = 64
            let floor = if x == -17 || z == -1 || z == 11 || x <= -33 {
                p.stone_brick
            } else if (x + z).rem_euclid(2) == 0 {
                p.pol_andesite
            } else {
                p.stone_brick
            };
            canvas.set(x, DECK_Y, z, floor);
            // Clear interior height
            for y in 65..=80 {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // Recessed warm amber-glass-over-glowstone lighting lattice across the armory floor
    // (straddling x = -33|-32 and x = -17|-16 chunk seams so every single corner is >= 11!)
    for &lx in &[-32i32, -29, -26, -23, -20, -17] {
        for &lz in &[2i32, 5, 8] {
            set_recessed_light_tile(canvas, lx, DECK_Y, lz, p.glass_orange, p);
        }
    }
    for &(lx, lz) in &[
        (-29, 1),
        (-29, 9),
        (-26, 1),
        (-26, 9),
        (-24, 0),
        (-24, 2),
        (-24, 8),
        (-24, 10),
        (-21, 1),
        (-21, 9),
        (-19, 1),
        (-19, 9),
        (-18, 1),
        (-18, 3),
        (-18, 5),
        (-18, 7),
        (-18, 9),
        (-17, 3),
        (-17, 7),
    ] {
        set_recessed_light_tile(canvas, lx, DECK_Y, lz, p.glass_yellow, p);
    }

    // Front East-facing Roman Armory Archway (x = -17, z ∈ [-1..=11], y = 65..=73)
    for z in -1i32..=11 {
        let on_pier = z <= 1 || z >= 9;
        for y in 65..=73 {
            let dz = (z - 5).abs();
            let arch_open = !on_pier && (y <= 70 || (y == 71 && dz <= 2) || (y == 72 && dz <= 1));
            if arch_open {
                continue;
            }
            let mat = if on_pier && (z == 0 || z == 10) && (66..=71).contains(&y) {
                p.pol_granite
            } else if y == 73 {
                p.sandstone_chiseled
            } else if y == 65 || y == 72 {
                p.chiseled_sb
            } else {
                p.stone_brick
            };
            canvas.set(-17, y, z, mat);
        }
    }
    // Archway underside inverted stone-brick stairs for crisp vaulted silhouette
    canvas.set(
        -17,
        71,
        2,
        stair(block::STONE_BRICK_STAIRS, Direction::North, true),
    );
    canvas.set(
        -17,
        71,
        8,
        stair(block::STONE_BRICK_STAIRS, Direction::South, true),
    );
    canvas.set(
        -17,
        72,
        3,
        stair(block::STONE_BRICK_STAIRS, Direction::North, true),
    );
    canvas.set(
        -17,
        72,
        7,
        stair(block::STONE_BRICK_STAIRS, Direction::South, true),
    );

    // North & South Armory Side Walls (z = -1 and z = 11, x ∈ [-33..=-18], y = 65..=73)
    for x in -33i32..=-18 {
        let is_rib = x == -18 || x == -23 || x == -28 || x == -33;
        for &wz in &[-1i32, 11i32] {
            for y in 65..=73 {
                let is_window = !is_rib && (68..=70).contains(&y);
                let mat = if is_window {
                    p.iron_bars
                } else if is_rib {
                    if y == 65 || y == 72 {
                        p.pol_granite
                    } else {
                        p.stone_brick
                    }
                } else if y == 73 {
                    p.sandstone_chiseled
                } else {
                    p.sandstone_smooth
                };
                canvas.set(x, y, wz, mat);
            }
        }
    }

    // West Back Forge Wall (x = -33, z ∈ [-1..=11], y = 65..=73)
    for z in -1i32..=11 {
        for y in 65..=73 {
            let mat = if (3..=7).contains(&z) && (65..=71).contains(&y) {
                p.nether_brick
            } else if y == 73 {
                p.sandstone_chiseled
            } else {
                p.stone_brick
            };
            canvas.set(-33, y, z, mat);
        }
    }

    // Pitched Dark-Oak & Stone-Brick Gable Roof (x ∈ [-34..=-16], z ∈ [-2..=12], y = 73..=79)
    for step in 0i32..=6 {
        let ry = 73 + step;
        let z_lo = -1 + step;
        let z_hi = 11 - step;
        for x in -34i32..=-16 {
            let is_trim = x == -34 || x == -16 || x == -25;
            let stair_id = if is_trim {
                block::STONE_BRICK_STAIRS
            } else {
                block::DARK_OAK_STAIRS
            };
            if z_lo == z_hi {
                canvas.set(
                    x,
                    ry,
                    z_lo,
                    if is_trim {
                        p.stone_brick
                    } else {
                        p.dark_oak_planks
                    },
                );
                canvas.set(x, ry + 1, z_lo, p.sb_slab);
            } else {
                canvas.set(x, ry, z_lo, stair(stair_id, Direction::South, false));
                canvas.set(x, ry, z_hi, stair(stair_id, Direction::North, false));
                // Fill East & West gable triangles cleanly
                if x == -17 || x == -33 {
                    for zm in (z_lo + 1)..z_hi {
                        let gmat = if x == -17 && zm == 5 && ry == 75 {
                            p.glowstone
                        } else if (x + zm + ry).rem_euclid(3) == 0 {
                            p.pol_granite
                        } else {
                            p.sandstone_smooth
                        };
                        canvas.set(x, ry, zm, gmat);
                    }
                }
            }
        }
    }

    // Hanging Forge Chandeliers anchored cleanly to the ridge beam at y = 79 so interior light is >= 12
    for &cx in &[-21, -26] {
        canvas.set(cx, 78, 5, p.iron_bars);
        canvas.set(cx, 77, 5, p.iron_bars);
        canvas.set(cx, 76, 5, p.iron_bars);
        canvas.set(cx, 75, 5, p.iron_bars);
        canvas.set(cx, 74, 5, p.iron_bars);
        canvas.set(cx, 73, 5, p.glowstone);
        canvas.set(cx, 72, 5, p.sb_slab_top);
    }

    // --- GLOWING BLACKSMITH FORGE HEARTH (x = -32..-29, z = 2..=8) ---
    // Fired brick & nether-brick forge counter framing a 100% SEALED LAVA smelting basin!
    for z in 3i32..=7 {
        canvas.set(-32, 65, z, p.nether_brick);
        canvas.set(-32, 66, z, p.brick);
        canvas.set(-30, 65, z, p.stone_brick);
    }
    for &cheek_z in &[3i32, 7i32] {
        canvas.set(-31, 65, cheek_z, p.brick);
        canvas.set(-31, 66, cheek_z, p.brick);
        canvas.set(-31, 67, cheek_z, p.brick);
        canvas.set(-31, 68, cheek_z, p.stone_brick);
    }
    // 3 sealed lava smelting cells (encased vertically by orange stained glass + solid brick, zero hazard!)
    for z in 4i32..=6 {
        canvas.place_sealed_lava(-31, 65, z, 1, p.stone_brick);
    }
    // Iron-bars forge grate & hood + towering brick/nether-brick chimney flue rising cleanly to y = 84
    for z in 3i32..=7 {
        if (4..=6).contains(&z) {
            canvas.set(-30, 66, z, p.iron_bars);
        }
        canvas.set(-30, 67, z, p.iron_bars);
        canvas.set(-30, 68, z, p.stone_brick);
    }
    // Wrought-iron weapon-rack stanchions flanking the forge front
    for &rz in &[3i32, 7i32] {
        canvas.set(-30, 66, rz, p.nether_brick_fence);
    }
    for y in 69..=84 {
        for x in -33i32..=-31 {
            for z in 4i32..=6 {
                let on_shell = x == -33 || x == -31 || z == 4 || z == 6;
                if on_shell {
                    canvas.set(
                        x,
                        y,
                        z,
                        if y == 84 {
                            p.sb_slab
                        } else if y % 3 == 0 {
                            p.nether_brick
                        } else {
                            p.stone_brick
                        },
                    );
                } else {
                    canvas.set(
                        x,
                        y,
                        z,
                        if y == 69 {
                            p.glowstone
                        } else {
                            BlockState::AIR
                        },
                    );
                }
            }
        }
    }
    // Stylized 6-connected rising forge smoke plume curling cleanly out of the chimney top
    canvas.set(-32, 84, 5, p.glass_lgray);
    canvas.set(-32, 85, 5, p.glass_lgray);
    canvas.set(-32, 86, 5, p.glass_white);
    canvas.set(-31, 86, 5, p.glass_white);
    canvas.set(-31, 87, 5, p.glass_lgray);

    // Lit Furnaces (meta = 5 -> facing East!) flanking the forge
    let lit_furnace_east = BlockState::new(block::LIT_FURNACE, facing_meta_2_5(Direction::East));
    for &fz in &[2i32, 8i32] {
        canvas.set(-32, 65, fz, lit_furnace_east);
        canvas.set(-32, 66, fz, lit_furnace_east);
        canvas.set(-32, 67, fz, p.sb_slab);
    }
    // Raw coal & forged metal ingot stacks
    canvas.set(-31, 65, 1, p.coal_block);
    canvas.set(-31, 66, 1, p.coal_block);
    canvas.set(-31, 65, 9, p.iron);
    canvas.set(-31, 66, 9, p.gold);

    // --- ARMORY WORKSTATIONS, ANVILS, CAULDRONS, BOOKSHELVES & CHESTS ---
    // Smithing Anvils (x = -22 & -26)
    canvas.set(-22, 65, 3, p.anvil_ns);
    canvas.set(-22, 65, 7, p.anvil_ns);
    canvas.set(-26, 65, 5, p.anvil_ns);
    // Quenching Cauldrons filled with water (meta = 3)
    canvas.set(-27, 65, 3, p.cauldron_full);
    canvas.set(-27, 65, 7, p.cauldron_full);
    // Weapon-smithing Crafting & Enchanting Benches
    canvas.set(-24, 65, 1, p.crafting_table);
    canvas.set(-24, 65, 9, p.enchant_table);

    // Kit-Blueprint Bookshelf bays recessed along interior North (z = 0) & South (z = 10) walls
    for x in -28i32..=-21 {
        if x == -24 {
            continue;
        }
        for y in 65..=67 {
            canvas.set(x, y, 0, p.bookshelf);
            canvas.set(x, y, 10, p.bookshelf);
        }
        canvas.set(x, 68, 0, p.dark_oak_slab);
        canvas.set(x, 68, 10, p.dark_oak_slab);
    }

    // Armory Supply Chests (facing inward, guaranteed open air above!)
    canvas.place_chest(BlockPos::new(-20, 65, 1), Direction::South, false);
    canvas.place_chest(BlockPos::new(-20, 65, 9), Direction::North, false);

    // Potted forge herbs & entrance signage
    canvas.set(-19, 65, 0, p.quartz_chiseled);
    canvas.place_flower_pot(BlockPos::new(-19, 66, 0), "minecraft:red_flower", 0);
    canvas.set(-19, 65, 10, p.quartz_chiseled);
    canvas.place_flower_pot(BlockPos::new(-19, 66, 10), "minecraft:sapling", 5);
    canvas.place_wall_sign(
        BlockPos::new(-16, 67, 1),
        Direction::East,
        [
            "IMPERIAL ARMORY",
            "KIT LAYOUT",
            "FORGE & ANVILS",
            "PREPARE FOR DUEL",
        ],
    );
    canvas.place_wall_sign(
        BlockPos::new(-16, 67, 9),
        Direction::East,
        [
            "WEAPONRY HALL",
            "CUSTOMIZE KITS",
            "LEFT: KIT EDITOR",
            "RIGHT: DUELS",
        ],
    );

    // West Outer Forge Bastion terrace balustrade (x = -46..-35)
    for x in -46i32..=-35 {
        for z in -3i32..=13 {
            if !in_colosseum_footprint(x, z) {
                continue;
            }
            canvas.set(x, DECK_Y, z, p.stone_brick);
            for y in 65..=76 {
                canvas.set(x, y, z, BlockState::AIR);
            }
            let is_edge = !in_colosseum_footprint(x - 1, z)
                || !in_colosseum_footprint(x, z - 1)
                || !in_colosseum_footprint(x, z + 1);
            if is_edge {
                canvas.set(x, 65, z, p.sb_slab);
            }
        }
    }
}

// ============================================================================
// PASS 6: EAST HALL OF CHRONICLES, RIBBED DOME, ENDER CHEST & VIEWING BALCONY
// ============================================================================

fn build_east_chronicles_hall(canvas: &mut MapCanvas, p: &ColosseumPalette) {
    // Footprint: x ∈ [17..=35], z ∈ [-1..=11] (centered on z = 5 directly behind duels_replays!)
    for x in 17i32..=45 {
        for z in -2i32..=12 {
            if !in_colosseum_footprint(x, z) {
                continue;
            }
            let floor = if x == 17 || z == -1 || z == 11 {
                p.quartz_chiseled
            } else if (x + z).rem_euclid(2) == 0 {
                p.quartz
            } else {
                p.sandstone_smooth
            };
            canvas.set(x, DECK_Y, z, floor);
            for y in 65..=84 {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // Bright chunk-border-aware marble/glowstone floor illumination across Hall of Chronicles & East Terrace
    // (explicitly illuminating BOTH sides of the x = 31 | 32 chunk boundary!)
    for &(lx, lz) in &[
        (19, 5),
        (27, 5),
        (30, 5),
        (31, 5),
        (32, 5),
        (36, 5),
        (41, 5),
        (20, 3),
        (20, 7),
        (25, 3),
        (25, 7),
        (29, 3),
        (29, 7),
        (31, 3),
        (31, 7),
        (32, 3),
        (32, 7),
        (31, 2),
        (31, 8),
        (32, 2),
        (32, 8),
        (33, 1),
        (33, 5),
        (33, 9),
        (35, 2),
        (35, 8),
    ] {
        set_recessed_light_tile(canvas, lx, DECK_Y, lz, p.glass_white, p);
    }

    // West Open Colonnade Entrance facing the Plaza (x = 17, z ∈ [-1..=11], y = 65..=74)
    for z in -1i32..=11 {
        let on_pier = z <= 1 || z >= 9;
        for y in 65..=74 {
            let dz = (z - 5).abs();
            let arch_open = !on_pier && (y <= 70 || (y == 71 && dz <= 2) || (y == 72 && dz <= 1));
            if arch_open {
                continue;
            }
            let mat = if on_pier && (z == 0 || z == 10) && (66..=72).contains(&y) {
                p.quartz_pillar_y
            } else if y == 74 {
                p.gold
            } else if y == 65 || y == 73 {
                p.quartz_chiseled
            } else {
                p.sandstone_smooth
            };
            canvas.set(17, y, z, mat);
        }
    }
    canvas.set(
        17,
        71,
        2,
        stair(block::QUARTZ_STAIRS, Direction::North, true),
    );
    canvas.set(
        17,
        71,
        8,
        stair(block::QUARTZ_STAIRS, Direction::South, true),
    );
    canvas.set(
        17,
        72,
        3,
        stair(block::QUARTZ_STAIRS, Direction::North, true),
    );
    canvas.set(
        17,
        72,
        7,
        stair(block::QUARTZ_STAIRS, Direction::South, true),
    );

    // North & South Arched Library Walls (z = -1 and z = 11, x ∈ [18..=34], y = 65..=74)
    for x in 18i32..=34 {
        let is_rib = x == 18 || x == 23 || x == 28 || x == 34;
        for &wz in &[-1i32, 11i32] {
            for y in 65..=74 {
                let is_window = !is_rib && (69..=72).contains(&y);
                let mat = if is_window {
                    if (x + y).rem_euclid(2) == 0 {
                        p.pane_yellow
                    } else {
                        p.pane_red
                    }
                } else if is_rib {
                    if y == 65 || y == 73 {
                        p.quartz_chiseled
                    } else {
                        p.quartz_pillar_y
                    }
                } else if y == 74 {
                    p.sandstone_chiseled
                } else {
                    p.sandstone_smooth
                };
                canvas.set(x, y, wz, mat);
            }
        }
    }

    // East Arched Viewing Wall (x = 34, z ∈ [0..=10], y = 65..=74) opening onto the East Sky Terrace!
    for z in 0i32..=10 {
        let is_pier = z == 0 || z == 3 || z == 7 || z == 10;
        for y in 65..=74 {
            // Open lower & upper arched viewing bays!
            if !is_pier && (65..=69).contains(&y) {
                continue;
            }
            if !is_pier && (71..=73).contains(&y) && z != 1 && z != 9 {
                continue;
            }
            let mat = if is_pier {
                if y == 65 || y == 70 || y == 74 {
                    p.quartz_chiseled
                } else {
                    p.quartz_pillar_y
                }
            } else if y == 70 {
                p.quartz
            } else {
                p.sandstone_smooth
            };
            canvas.set(34, y, z, mat);
        }
    }

    // Perimeter flat gallery roof drum around the dome base (y = 74)
    for x in 17i32..=34 {
        for z in -1i32..=11 {
            let d = f64::from(x - 25).hypot(f64::from(z - 5));
            if d >= 6.4 {
                canvas.set(
                    x,
                    74,
                    z,
                    if x == 17 || x == 34 || z == -1 || z == 11 {
                        p.quartz
                    } else {
                        p.sandstone_smooth
                    },
                );
            }
        }
    }

    // Ribbed Classical Marble & Travertine Dome crowning the Hall of Chronicles (y = 74..=81)
    build_dome(canvas, 25, 74, 5, 7.3, 6.8, p.clay_white, p.quartz, p.gold);
    // Luminous Sea-Lantern Oculus & Golden Finial at dome apex!
    canvas.set(25, 81, 5, p.sea_lantern);
    canvas.set(25, 82, 5, p.gold);
    canvas.set(25, 83, 5, p.sea_lantern);
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        canvas.set(25 + dx, 80, 5 + dz, p.glowstone);
    }

    // --- CENTRAL ENDER CHEST SHRINE AT (23, 65, 5), FACING WEST (meta = 4) ---
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            let wx = 23 + dx;
            let wz = 5 + dz;
            let mat = if dx == 0 && dz == 0 {
                p.obsidian
            } else if dx.abs() == 1 && dz.abs() == 1 {
                p.sea_lantern
            } else {
                p.gold
            };
            canvas.set(wx, DECK_Y, wz, mat);
        }
    }
    canvas.place_chest(CHRONICLES_ENDER_CHEST, Direction::West, true);

    // Decorative crimson, gold & ivory archive carpets cleanly flanking the shrine (away from Ender Chest)
    for x in 19i32..=21 {
        let rug = match x {
            19 => p.carpet_white,
            20 => p.carpet_yellow,
            _ => p.carpet_red,
        };
        canvas.set(x, 65, 5, rug);
    }

    // --- LECTERN-STYLE BOOKSHELF ARCHIVES & READING DESKS ---
    for x in 20i32..=27 {
        for y in 65..=68 {
            canvas.set(x, y, 0, p.bookshelf);
            canvas.set(x, y, 10, p.bookshelf);
        }
        canvas.set(x, 69, 0, p.quartz_slab);
        canvas.set(x, 69, 10, p.quartz_slab);
    }
    // Lectern reading stands & Enchanting Table chronicle codices
    for &lx in &[22i32, 26i32] {
        canvas.set(
            lx,
            65,
            2,
            stair(block::DARK_OAK_STAIRS, Direction::North, false),
        );
        canvas.set(
            lx,
            65,
            8,
            stair(block::DARK_OAK_STAIRS, Direction::South, false),
        );
    }
    canvas.set(24, 65, 2, p.enchant_table);
    canvas.set(24, 65, 8, p.enchant_table);

    // Archive Chests (valid facing 2..=5 & guaranteed open air above!)
    canvas.place_chest(BlockPos::new(19, 65, 1), Direction::South, false);
    canvas.place_chest(BlockPos::new(19, 65, 9), Direction::North, false);

    // --- ELEVATED VIEWING GALLERY & EAST SKY BALCONY (y = 70, standing y = 71.0) ---
    for x in 30i32..=36 {
        for z in 0i32..=10 {
            if !in_colosseum_footprint(x, z) {
                continue;
            }
            if x == 34 && (z == 0 || z == 3 || z == 7 || z == 10) {
                continue; // Preserve structural quartz piers
            }
            canvas.set(
                x,
                70,
                z,
                if x == 30 || x == 36 {
                    p.quartz_chiseled
                } else {
                    p.quartz
                },
            );
            // West & East viewing balustrades
            if x == 30 && (2..=8).contains(&z) {
                canvas.set(x, 71, z, p.quartz_slab);
            }
            if x == 36 && (1..=9).contains(&z) {
                canvas.set(x, 71, z, p.quartz_slab);
            }
        }
    }
    // Recessed viewing gallery lighting on BOTH sides of x = 31 | 32 chunk boundary!
    for &lx in &[31i32, 32, 35] {
        for &lz in &[2i32, 5, 8] {
            set_recessed_light_tile(
                canvas,
                lx,
                70,
                lz,
                if lz == 5 { p.glass_yellow } else { p.glass_white },
                p,
            );
        }
    }
    // Warm recessed glowstone wall sconces along the upper Chronicles walls flanking the stairs & balcony
    for &wx in &[28i32, 31, 33] {
        canvas.set(wx, 72, -1, p.glowstone);
        canvas.set(wx, 72, 11, p.glowstone);
    }

    // Twin smooth 6-connected quartz staircases with solid illuminated spandrels climbing x = 27 -> 32!
    for step in 0i32..=5 {
        let sx = 27 + step;
        let sy = 65 + step;
        for &sz in &[1i32, 9i32] {
            // Solid sculpted quartz spandrel masonry under every stair step (zero floating steps or head-bonk gaps!)
            for by in 65..sy {
                let spandrel = if (sx == 29 && by == 66) || (sx == 31 && by == 68) {
                    p.sea_lantern
                } else if by == 65 {
                    p.quartz_chiseled
                } else {
                    p.quartz
                };
                canvas.set(sx, by, sz, spandrel);
            }
            canvas.set(
                sx,
                sy,
                sz,
                stair(block::QUARTZ_STAIRS, Direction::East, false),
            );
            for clear_y in (sy + 1)..=(sy + 3) {
                if clear_y < 74 {
                    canvas.set(sx, clear_y, sz, BlockState::AIR);
                }
            }
        }
    }
    // Guarantee clean headroom & bright step illumination on the x = 33 landing & x = 30..31 gallery edge
    for &sz in &[1i32, 9i32] {
        for clear_y in 71..=73 {
            canvas.set(33, clear_y, sz, BlockState::AIR);
        }
        canvas.set(31, 70, if sz == 1 { 0 } else { 10 }, p.sea_lantern);
        canvas.set(30, 70, if sz == 1 { 0 } else { 10 }, p.sea_lantern);
    }

    // East Sky Overlook Terrace balustrade (x = 35..=45)
    for x in 35i32..=45 {
        for z in -2i32..=12 {
            if !in_colosseum_footprint(x, z) {
                continue;
            }
            let is_edge = !in_colosseum_footprint(x + 1, z)
                || !in_colosseum_footprint(x, z - 1)
                || !in_colosseum_footprint(x, z + 1);
            if is_edge {
                canvas.set(x, 65, z, p.quartz_slab);
                if (x + z).rem_euclid(5) == 0 {
                    canvas.set(x, 66, z, p.glowstone);
                    canvas.set(x, 67, z, p.quartz_slab);
                }
            }
        }
    }

    // Entrance signage, flower pots & decorative chronicle trophy skull
    canvas.set(18, 65, 0, p.quartz_chiseled);
    canvas.place_flower_pot(BlockPos::new(18, 66, 0), "minecraft:yellow_flower", 0);
    canvas.set(18, 65, 10, p.quartz_chiseled);
    canvas.place_flower_pot(BlockPos::new(18, 66, 10), "minecraft:sapling", 1);
    canvas.set(32, 71, 5, p.quartz_chiseled);
    canvas.place_floor_skull(BlockPos::new(32, 72, 5), 0, 4); // Skeleton trophy facing West
    canvas.place_wall_sign(
        BlockPos::new(16, 67, 1),
        Direction::West,
        [
            "CHRONICLES HALL",
            "MATCH REPLAYS",
            "SPECTATE DUELS",
            "ENDER VAULT",
        ],
    );
    canvas.place_wall_sign(
        BlockPos::new(16, 67, 9),
        Direction::West,
        [
            "VIEWING GALLERY",
            "STAIRS EAST ->",
            "OVERLOOK ARENA",
            "A05777MC DUELS",
        ],
    );
}

// ============================================================================
// PASS 7: SOUTH IMPERIAL ENTRANCE GATEHOUSE & SE GOTO_MAIN PORTAL SHRINE
// ============================================================================

fn build_south_imperial_gatehouse(canvas: &mut MapCanvas, p: &ColosseumPalette) {
    // 1. Marble floor from South Plaza through Gatehouse onto South Sky Overlook (z = 21..=47)
    for x in -12i32..=12 {
        for z in 21i32..=47 {
            if !in_colosseum_footprint(x, z) {
                continue;
            }
            let floor = if x.abs() <= 2 {
                if z.rem_euclid(3) == 0 {
                    p.gold
                } else {
                    p.clay_red
                }
            } else if x.abs() == 3 {
                p.quartz_chiseled
            } else if (x + z).rem_euclid(2) == 0 {
                p.quartz
            } else {
                p.sandstone_smooth
            };
            canvas.set(x, DECK_Y, z, floor);
            for y in 65..=88 {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // Recessed chunk-border-aware floor lighting down the South Imperial Gatehouse promenade
    for &z in &[23i32, 26, 29, 31, 32, 35, 39, 43] {
        set_recessed_light_tile(canvas, -3, DECK_Y, z, p.glass_white, p);
        set_recessed_light_tile(canvas, -1, DECK_Y, z, p.glass_yellow, p);
        set_recessed_light_tile(canvas, 0, DECK_Y, z, p.glass_yellow, p);
        set_recessed_light_tile(canvas, 3, DECK_Y, z, p.glass_white, p);
    }

    // 2. Twin-Towered South Roman Entrance Gatehouse (x ∈ [-11..=11], z ∈ [23..=31], y = 65..=84)
    for x in -11i32..=11 {
        for z in 23i32..=31 {
            let ax = x.abs();
            let on_face = z == 23 || z == 31;
            let in_portal = ax <= 3;
            let in_tower = (4..=11).contains(&ax);

            for y in 65..=82 {
                // Wide 7-block arched entrance passage (x ∈ [-3..=3], apex y = 75)
                if in_portal && y <= 75 {
                    let dy = f64::from((y - 71).max(0));
                    if y < 71 || f64::from(ax).hypot(dy) <= 3.6 {
                        continue;
                    }
                }
                // Tall arched niches in flanking towers
                if (6..=8).contains(&ax) && (25..=29).contains(&z) && (67..=76).contains(&y) {
                    continue;
                }
                let mat = if y == 82 {
                    if in_tower {
                        p.quartz_chiseled
                    } else {
                        p.sandstone_chiseled
                    }
                } else if y == 79 || y == 80 {
                    if y == 79 {
                        p.red_sandstone_smooth
                    } else {
                        p.quartz
                    }
                } else if y == 76 && in_portal && (z == 25 || z == 27 || z == 29) && ax == 0 {
                    p.sea_lantern
                } else if on_face && (ax == 4 || ax == 5 || ax == 10) && (66..=78).contains(&y) {
                    p.quartz_pillar_y
                } else if y == 65 || y == 78 {
                    p.sandstone_chiseled
                } else if (x + y + z).rem_euclid(7) == 0 {
                    p.pol_granite
                } else {
                    p.sandstone_smooth
                };
                canvas.set(x, y, z, mat);
            }
        }
    }

    // Classical triangular Roman Pediment crowning the central South Gatehouse (z = 24..=30, y = 80..=85)
    for step in 0i32..=5 {
        let py = 80 + step;
        let span = 6 - step;
        for z in 24i32..=30 {
            let on_face = z == 24 || z == 30;
            for x in -span..=span {
                let on_slope = x.abs() == span;
                let mat = if on_slope {
                    if x < 0 {
                        stair(block::QUARTZ_STAIRS, Direction::East, false)
                    } else if x > 0 {
                        stair(block::QUARTZ_STAIRS, Direction::West, false)
                    } else {
                        p.gold
                    }
                } else if on_face && x == 0 && step == 2 {
                    p.sea_lantern
                } else if on_face {
                    p.red_sandstone_smooth
                } else {
                    p.sandstone_smooth
                };
                canvas.set(x, py, z, mat);
            }
        }
    }
    canvas.set(0, 86, 27, p.sea_lantern);
    canvas.set(0, 87, 27, p.gold);

    // Twin flaming stone braziers atop the South Gatehouse flanking towers (non-flammable stone/quartz!)
    for &tx in &[-8, 8] {
        build_isolated_fire_brazier(canvas, tx, 83, 27, p);
    }

    // 3. South Scenic Sky Overlook Terrace balustrade (z = 33..=47)
    for x in -11i32..=11 {
        for z in 33i32..=47 {
            if !in_colosseum_footprint(x, z) {
                continue;
            }
            let is_edge = !in_colosseum_footprint(x + 1, z)
                || !in_colosseum_footprint(x - 1, z)
                || !in_colosseum_footprint(x, z + 1);
            if is_edge {
                canvas.set(
                    x,
                    65,
                    z,
                    if (x + z).rem_euclid(3) == 0 {
                        p.quartz_chiseled
                    } else {
                        p.quartz_slab
                    },
                );
                if (x + z).rem_euclid(6) == 0 {
                    canvas.set(x, 66, z, p.glowstone);
                    canvas.set(x, 67, z, p.quartz_slab);
                }
            }
        }
    }
    // Welcome stele on the South Sky Overlook
    canvas.set(0, 65, 44, p.quartz_chiseled);
    canvas.set(0, 66, 44, p.quartz_chiseled);
    canvas.set(0, 67, 44, p.gold);
    canvas.place_wall_sign(
        BlockPos::new(0, 66, 43),
        Direction::North,
        [
            "GRAND COLOSSEUM",
            "DUELS SANCTUM",
            "ENTER NORTH ->",
            "CHOOSE YOUR MODE",
        ],
    );

    // 4. SE Hub Portal Arch Shrine cleanly framing `goto_main` (8.5, 65.0, 11.5) from behind!
    //    Located at x ∈ [11..=15], z ∈ [15..=17] — strictly SOUTH of spawn z=14.5 -> ZERO sightline blockage!
    for &px in &[11i32, 15i32] {
        canvas.set(px, 65, 16, p.quartz_chiseled);
        canvas.set(px, 66, 16, p.quartz_pillar_y);
        canvas.set(px, 67, 16, p.quartz_pillar_y);
        canvas.set(px, 68, 16, p.quartz_pillar_y);
        canvas.set(px, 69, 16, p.emerald);
        canvas.set(px, 70, 16, p.quartz_slab);
    }
    for x in 12i32..=14 {
        canvas.set(x, 70, 16, if x == 13 { p.sea_lantern } else { p.quartz });
        canvas.set(x, 71, 16, if x == 13 { p.emerald } else { p.quartz_slab });
    }
    canvas.set(
        12,
        69,
        16,
        stair(block::QUARTZ_STAIRS, Direction::West, true),
    );
    canvas.set(
        14,
        69,
        16,
        stair(block::QUARTZ_STAIRS, Direction::East, true),
    );
    canvas.set(13, 65, 17, p.quartz_chiseled);
    canvas.set(13, 66, 17, p.emerald);
    canvas.set(13, 67, 17, p.sea_lantern);
    canvas.set(13, 68, 17, p.quartz_slab);
    canvas.place_wall_sign(
        BlockPos::new(13, 66, 16),
        Direction::North,
        ["HUB PORTAL", "RETURN TO", "MAIN LOBBY", "CLICK NPC"],
    );
}

// ============================================================================
// PASS 8: NORTHERN CHAMPION HONOR COLONNADE & ALL 10 NPC PEDESTALS
// ============================================================================

fn build_champion_colonnade_and_pedestals(canvas: &mut MapCanvas, p: &ColosseumPalette) {
    // 1. 8 slender fluted marble Honor Columns curving behind the 7 Duels Mode Champions (r ≈ 19)
    //    Leaves central bay between (-4, -19) and (+4, -19) WIDE OPEN for Triumphal Arch framing!
    let honor_pillars: [(i32, i32); 8] = [
        (-18, -6),
        (-15, -12),
        (-10, -16),
        (-4, -19),
        (4, -19),
        (10, -16),
        (15, -12),
        (18, -6),
    ];
    for &(px, pz) in &honor_pillars {
        canvas.set(px, DECK_Y, pz, p.gold);
        canvas.set(px, 65, pz, p.sandstone_chiseled);
        canvas.set(px, 66, pz, p.quartz_chiseled);
        for y in 67..=72 {
            canvas.set(px, y, pz, p.quartz_pillar_y);
        }
        canvas.set(px, 73, pz, p.quartz_chiseled);
        canvas.set(px, 74, pz, p.gold);
        canvas.set(px, 75, pz, p.glowstone);
        canvas.set(px, 76, pz, p.quartz_slab);
    }

    // High airy 6-connected entablature lintel linking the outer flank columns (y = 74, keeping central bay open!)
    for &(a, b) in &[
        ((-18, -6), (-15, -12)),
        ((-15, -12), (-10, -16)),
        ((-10, -16), (-4, -19)),
        ((4, -19), (10, -16)),
        ((10, -16), (15, -12)),
        ((15, -12), (18, -6)),
    ] {
        let steps = 12;
        let mut prev = a;
        for i in 1..=steps {
            let t = f64::from(i) / f64::from(steps);
            let lx = (f64::from(a.0) + f64::from(b.0 - a.0) * t).round() as i32;
            let lz = (f64::from(a.1) + f64::from(b.1 - a.1) * t).round() as i32;
            if lx != prev.0 && lz != prev.1 {
                // Bridge diagonal corners orthogonally so lintel is 100% 6-connected
                canvas.set(lx, 74, prev.1, p.quartz_chiseled);
                canvas.set(lx, 75, prev.1, p.quartz_slab);
            }
            if i < steps {
                canvas.set(lx, 74, lz, p.quartz_chiseled);
                canvas.set(lx, 75, lz, p.quartz_slab);
            }
            prev = (lx, lz);
        }
    }

    // 2. Sculpt all 7 elevated Duels Mode Champion pedestals (`y = 65`, standing `y = 66.0`)
    //    Each with a distinct iconic Duels material top, gold base, sea-lantern corners & quartz stairs!
    let champion_tops: [(&str, BlockState, BlockState); 7] = [
        ("duels_classic", p.iron, p.sea_lantern),
        ("duels_nodebuff", p.redstone, p.sea_lantern),
        ("duels_builduhc", p.gold, p.sea_lantern),
        ("duels_boxing", p.diamond, p.sea_lantern), // Center Crown Spot!
        ("duels_bow", p.emerald, p.sea_lantern),
        ("duels_op", p.lapis, p.sea_lantern),
        ("duels_combo", p.sea_lantern, p.gold),
    ];

    for &(name, x, y, z, _yaw) in DUELS_LOBBY_NPCS {
        let bx = x.floor() as i32;
        let by = (y - 1.0).floor() as i32;
        let bz = z.floor() as i32;

        if let Some(&(_, top_mat, corner_mat)) = champion_tops.iter().find(|&&(n, _, _)| n == name)
        {
            // Elevated pedestal at y = 65 (by == 65)
            // Solid floor & glowing corners across 3x3 at y = 64
            for dx in -1i32..=1 {
                for dz in -1i32..=1 {
                    let base = if dx == 0 && dz == 0 {
                        p.gold
                    } else if dx.abs() == 1 && dz.abs() == 1 {
                        corner_mat
                    } else {
                        p.quartz_chiseled
                    };
                    canvas.set(bx + dx, DECK_Y, bz + dz, base);
                    for cy in 65..=72 {
                        canvas.set(bx + dx, cy, bz + dz, BlockState::AIR);
                    }
                }
            }
            // Iconic full-cube pedestal center + 4 surrounding ascending quartz steps!
            canvas.set(bx, by, bz, top_mat);
            canvas.set(
                bx - 1,
                by,
                bz,
                stair(block::QUARTZ_STAIRS, Direction::East, false),
            );
            canvas.set(
                bx + 1,
                by,
                bz,
                stair(block::QUARTZ_STAIRS, Direction::West, false),
            );
            canvas.set(
                bx,
                by,
                bz - 1,
                stair(block::QUARTZ_STAIRS, Direction::South, false),
            );
            canvas.set(
                bx,
                by,
                bz + 1,
                stair(block::QUARTZ_STAIRS, Direction::North, false),
            );

            // Extra ceremonial gold wing flare for center crown champion (duels_boxing at (0, 65, -13))
            if name == "duels_boxing" {
                canvas.set(bx - 2, DECK_Y, bz, p.gold);
                canvas.set(bx + 2, DECK_Y, bz, p.gold);
                canvas.set(bx, DECK_Y, bz + 2, p.gold);
                canvas.set(bx, DECK_Y, bz - 2, p.gold);
            }
        } else {
            // Flush utility/navigation NPC pad at y = 64 (standing y = 65.0)
            let center_mat = match name {
                "duels_kit_editor" => p.gold,
                "duels_replays" => p.lapis,
                "goto_main" => p.emerald,
                _ => p.quartz_chiseled,
            };
            for dx in -1i32..=1 {
                for dz in -1i32..=1 {
                    let tile = if dx == 0 && dz == 0 {
                        center_mat
                    } else if dx.abs() == 1 && dz.abs() == 1 {
                        p.sea_lantern
                    } else {
                        p.quartz_chiseled
                    };
                    canvas.set(bx + dx, by, bz + dz, tile);
                    for cy in (by + 1)..=(by + 7) {
                        canvas.set(bx + dx, cy, bz + dz, BlockState::AIR);
                    }
                }
            }
        }
    }
}

// ============================================================================
// PASS 9: MEDITERRANEAN CYPRESSES, IMPERIAL BANNERS & CROWN FIRE BRAZIERS
// ============================================================================

/// Builds a slender sculpted Mediterranean Cypress tree in a raised sandstone/quartz planter box.
/// Strictly sets `| 4` no-decay bit on every single leaf block (`spruce_leaves` / `dark_oak_leaves`).
#[allow(clippy::too_many_arguments)]
fn build_cypress_tree(
    canvas: &mut MapCanvas,
    x: i32,
    base_y: i32,
    z: i32,
    height: i32,
    dark_oak: bool,
    seed: u32,
    p: &ColosseumPalette,
) {
    let trunk = if dark_oak {
        p.dark_oak_log
    } else {
        p.spruce_log
    };
    let primary_leaf = if dark_oak {
        p.dark_oak_leaves
    } else {
        p.spruce_leaves
    };
    let accent_leaf = if dark_oak {
        p.spruce_leaves
    } else {
        p.dark_oak_leaves
    };

    // Raised 3x3 Mediterranean marble planter box at base_y (y = 65)
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            if dx == 0 && dz == 0 {
                canvas.set(x, base_y, z, p.grass);
                canvas.set(x, base_y - 1, z, p.dirt);
            } else if dx.abs() == 1 && dz.abs() == 1 {
                canvas.set(x + dx, base_y, z + dz, p.quartz_slab);
            } else {
                let dir = match (dx, dz) {
                    (1, 0) => Direction::West,
                    (-1, 0) => Direction::East,
                    (0, 1) => Direction::North,
                    _ => Direction::South,
                };
                canvas.set(
                    x + dx,
                    base_y,
                    z + dz,
                    stair(block::SANDSTONE_STAIRS, dir, false),
                );
            }
        }
    }

    // Slender vertical trunk rising from base_y + 1
    let trunk_base = base_y + 1;
    for dy in 0..(height - 1) {
        canvas.set(x, trunk_base + dy, z, trunk);
    }

    // Tapered Mediterranean flame-cypress foliage silhouette (starts at dy=3 for >=3 headroom on planter!)
    for dy in 3..=height {
        let wy = trunk_base + dy;
        let from_top = height - dy;
        let radius: i32 = if from_top <= 1 {
            0
        } else if from_top == 2 || dy == 3 {
            1
        } else {
            // Rounded slender belly (manhattan radius <= 2 at middle)
            if dy >= 4 && from_top >= 4 {
                2
            } else {
                1
            }
        };
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                let manh = dx.abs() + dz.abs();
                if radius == 2 && manh > 2 {
                    continue;
                }
                if radius == 1 && manh > 1 && coord_hash(x + dx, wy, z + dz, seed).is_multiple_of(2)
                {
                    continue;
                }
                let leaf = if coord_hash(x + dx, wy, z + dz, seed ^ 0x33).is_multiple_of(4) {
                    accent_leaf
                } else {
                    primary_leaf
                };
                canvas.set_if_air(x + dx, wy, z + dz, leaf);
            }
        }
    }
    canvas.set(x, trunk_base + height + 1, z, primary_leaf);
}

/// Builds an isolated non-flammable stone-and-quartz fire brazier chalice (`base_y..=base_y+2`)
/// with `GLOWSTONE` glow accents, `NETHERRACK` hearth, and `FIRE` flame on top.
fn build_isolated_fire_brazier(
    canvas: &mut MapCanvas,
    x: i32,
    base_y: i32,
    z: i32,
    p: &ColosseumPalette,
) {
    // Solid 3x3 stone/quartz chalice base at base_y
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            if dx == 0 && dz == 0 {
                canvas.set(x, base_y, z, p.stone_brick);
            } else if dx.abs() == 1 && dz.abs() == 1 {
                canvas.set(x + dx, base_y, z + dz, p.quartz_slab);
            } else {
                canvas.set(x + dx, base_y, z + dz, p.glowstone);
            }
        }
    }
    // Brazier rim & netherrack bed at base_y + 1
    canvas.set(x, base_y + 1, z, p.netherrack);
    canvas.set(
        x - 1,
        base_y + 1,
        z,
        stair(block::QUARTZ_STAIRS, Direction::East, true),
    );
    canvas.set(
        x + 1,
        base_y + 1,
        z,
        stair(block::QUARTZ_STAIRS, Direction::West, true),
    );
    canvas.set(
        x,
        base_y + 1,
        z - 1,
        stair(block::QUARTZ_STAIRS, Direction::South, true),
    );
    canvas.set(
        x,
        base_y + 1,
        z + 1,
        stair(block::QUARTZ_STAIRS, Direction::North, true),
    );
    // Clean isolated flame at base_y + 2
    canvas.set(x, base_y + 2, z, p.fire);
}

fn decorate_cypresses_banners_and_braziers(canvas: &mut MapCanvas, p: &ColosseumPalette) {
    // 1. 8 Mediterranean Cypress Trees (100% outside spawn-to-NPC sightlines & well inside solid plaza!)
    let cypresses: [(i32, i32, i32, bool, u32); 8] = [
        (-18, -14, 9, false, 11),
        (18, -14, 9, true, 22),
        (-18, 15, 8, true, 33),
        (18, 15, 8, false, 44),
        (-10, -39, 9, false, 55),
        (10, -39, 9, true, 66),
        (-7, 39, 8, true, 77),
        (7, 39, 8, false, 88),
    ];
    for &(cx, cz, h, dark, seed) in &cypresses {
        build_cypress_tree(canvas, cx, 65, cz, h, dark, seed, p);
    }

    // 2. Crimson & Gold Imperial Wall Banners (STRICTLY mounted on solid masonry with open air below!)
    let legion_gold: &[(&str, u8)] = &[("bo", 4), ("mr", 4)];
    let crossed_gold: &[(&str, u8)] = &[("bo", 4), ("cr", 4), ("mc", 4)];
    let royal_stripe: &[(&str, u8)] = &[("cbo", 4), ("cs", 4)];
    let emerald_hub: &[(&str, u8)] = &[("bo", 4), ("mc", 0)];

    // Northern Honor Colonnade pillars (facing South toward the plaza)
    for &(px, pz) in &[
        (-18, -6),
        (-15, -12),
        (-10, -16),
        (-4, -19),
        (4, -19),
        (10, -16),
        (15, -12),
        (18, -6),
    ] {
        place_wall_banner(
            canvas,
            BlockPos::new(px, 70, pz + 1),
            Direction::South,
            14,
            legion_gold,
        );
    }

    // North Triumphal Arch South & North facade piers
    for &px in &[-15i32, -8, -7, 7, 8, 15] {
        let pat = if px.abs() <= 8 {
            crossed_gold
        } else {
            royal_stripe
        };
        place_wall_banner(
            canvas,
            BlockPos::new(px, 72, -24),
            Direction::South,
            14,
            pat,
        );
        place_wall_banner(
            canvas,
            BlockPos::new(px, 79, -24),
            Direction::South,
            14,
            legion_gold,
        );
        place_wall_banner(
            canvas,
            BlockPos::new(px, 72, -34),
            Direction::North,
            14,
            pat,
        );
    }

    // West Armory entrance piers (facing East) & East Chronicles entrance piers (facing West)
    for &pz in &[0i32, 10i32] {
        place_wall_banner(
            canvas,
            BlockPos::new(-16, 70, pz),
            Direction::East,
            14,
            crossed_gold,
        );
        place_wall_banner(
            canvas,
            BlockPos::new(16, 70, pz),
            Direction::West,
            14,
            royal_stripe,
        );
    }

    // South Imperial Gatehouse inner (North-facing) & outer (South-facing) piers
    for &px in &[-10, -5, 5, 10] {
        place_wall_banner(
            canvas,
            BlockPos::new(px, 71, 22),
            Direction::North,
            14,
            legion_gold,
        );
        place_wall_banner(
            canvas,
            BlockPos::new(px, 71, 32),
            Direction::South,
            14,
            royal_stripe,
        );
    }

    // SE goto_main Hub Portal Shrine emerald banners (facing North toward plaza)
    place_wall_banner(
        canvas,
        BlockPos::new(11, 68, 15),
        Direction::North,
        13,
        emerald_hub,
    );
    place_wall_banner(
        canvas,
        BlockPos::new(15, 68, 15),
        Direction::North,
        13,
        emerald_hub,
    );

    // Inner Colosseum Colonnade piers (16 quadrant wall banners facing inward toward arena!)
    for i in 0i32..24 {
        let deg = f64::from(i) * 15.0;
        let rad = deg.to_radians();
        let px = (rad.cos() * 37.8).round() as i32;
        let pz = (rad.sin() * 38.6).round() as i32;
        if in_cardinal_portal_cutout(px, pz) {
            continue;
        }
        // Choose inward cardinal facing from the pier toward (0, 0)
        let facing = if px.abs() >= pz.abs() {
            if px > 0 {
                Direction::West
            } else {
                Direction::East
            }
        } else if pz > 0 {
            Direction::North
        } else {
            Direction::South
        };
        let (dx, _, dz) = facing.offset();
        // Scan 1..=2 blocks inward from pier radius to find the exact air cell flush against masonry!
        for step in 0i32..=2 {
            let bx = px + dx * step;
            let bz = pz + dz * step;
            let pat = if i % 2 == 0 {
                legion_gold
            } else {
                crossed_gold
            };
            if place_wall_banner(canvas, BlockPos::new(bx, 75, bz), facing, 14, pat) {
                break;
            }
        }
    }

    // 3. Standing Imperial Standard Banners atop carved quartz plinths (North & South Sky Terraces)
    for &(sx, sz, dir) in &[
        (-6, -37, Direction::South),
        (6, -37, Direction::South),
        (-5, 36, Direction::North),
        (5, 36, Direction::North),
    ] {
        canvas.set(sx, 65, sz, p.quartz_chiseled);
        canvas.set(sx, 66, sz, BlockState::AIR);
        canvas.set(sx, 67, sz, BlockState::AIR);
        place_safe_standing_banner(canvas, BlockPos::new(sx, 66, sz), dir, 14, crossed_gold);
    }

    // 4. 12 Grand Colosseum Crown Fire Braziers atop the outer attic ring (er ≈ 41.5, y = 90..=92)
    //    Strictly >= 3 blocks radially and >= 4 blocks vertically away from all wool Velarium awnings!
    for i in 0i32..12 {
        let deg = f64::from(i) * 30.0 + 15.0;
        let rad = deg.to_radians();
        let bx = (rad.cos() * 41.3).round() as i32;
        let bz = (rad.sin() * 42.2).round() as i32;
        if in_cardinal_portal_cutout(bx, bz) {
            continue;
        }
        // Solid stone support pedestal connecting down cleanly to attic parapet y = 88
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                canvas.set(bx + dx, 88, bz + dz, p.stone_brick);
                canvas.set(bx + dx, 89, bz + dz, p.sandstone_chiseled);
            }
        }
        build_isolated_fire_brazier(canvas, bx, 90, bz, p);
    }

    // 5. Classical Courtyard Lantern Pedestals framing the 4 quadrant transitions (safe outside sightlines!)
    for &(lx, lz) in &[
        (-15, -18),
        (15, -18),
        (-15, 18),
        (15, 20),
        (-21, -8),
        (21, -8),
        (-22, 13),
        (22, 13),
    ] {
        canvas.set(lx, 65, lz, p.quartz_chiseled);
        canvas.set(lx, 66, lz, p.cobble_wall);
        canvas.set(lx, 67, lz, p.cobble_wall);
        canvas.set(lx, 68, lz, p.glowstone);
        canvas.set(lx, 69, lz, p.quartz_slab);
    }
}

// ============================================================================
// PASS 10: AUTHORITATIVE HARD-INVARIANT ANCHOR STAMP
// ============================================================================

fn stamp_hard_invariant_anchors(canvas: &mut MapCanvas, p: &ColosseumPalette) {
    // 1. Spawn platform (0, 64, 14) and 3x3 safety pad + clear headroom y = 65..=74
    let sx = DUELS_LOBBY_SPAWN.0.floor() as i32;
    let sy = (DUELS_LOBBY_SPAWN.1 - 1.0).floor() as i32;
    let sz = DUELS_LOBBY_SPAWN.2.floor() as i32;
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            if !is_full_standable_solid(canvas.get(sx + dx, sy, sz + dz).block_id()) {
                canvas.set(sx + dx, sy, sz + dz, p.quartz_chiseled);
            }
            canvas.set(sx + dx, sy - 1, sz + dz, p.stone_brick);
            for cy in (sy + 1)..=(sy + 10) {
                canvas.set(sx + dx, cy, sz + dz, BlockState::AIR);
            }
        }
    }

    // 2. All 10 NPC pedestals guaranteed full-cube standable with >= 6 clear air blocks above
    for &(_name, nx, ny, nz, _yaw) in DUELS_LOBBY_NPCS {
        let bx = nx.floor() as i32;
        let floor_y = (ny - 1.0).floor() as i32;
        let bz = nz.floor() as i32;
        if !is_full_standable_solid(canvas.get(bx, floor_y, bz).block_id()) {
            canvas.set(bx, floor_y, bz, p.gold);
        }
        if !block::is_solid(canvas.get(bx, floor_y - 1, bz).block_id()) {
            canvas.set(bx, floor_y - 1, bz, p.stone_brick);
        }
        for cy in (floor_y + 1)..=(floor_y + 6) {
            canvas.set(bx, cy, bz, BlockState::AIR);
        }
    }

    // 3. Authoritative East Hall of Chronicles Ender Chest (facing West, air above)
    canvas.place_chest(CHRONICLES_ENDER_CHEST, Direction::West, true);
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

#[inline]
const fn is_flammable_block(id: u16) -> bool {
    matches!(
        id,
        block::WOOL
            | block::PLANKS
            | block::LOG
            | block::LOG2
            | block::LEAVES
            | block::LEAVES2
            | block::FENCE
            | block::SPRUCE_FENCE
            | block::BIRCH_FENCE
            | block::JUNGLE_FENCE
            | block::DARK_OAK_FENCE
            | block::ACACIA_FENCE
            | block::CARPET
            | block::BOOKSHELF
            | block::HAY_BLOCK
            | block::WOODEN_SLAB
            | block::OAK_STAIRS
            | block::SPRUCE_STAIRS
            | block::BIRCH_STAIRS
            | block::JUNGLE_STAIRS
            | block::ACACIA_STAIRS
            | block::DARK_OAK_STAIRS
    )
}

/// Validates every hard footprint, chunk-budget, 1.8.9 block hygiene, banner-attachment,
/// chest/ender-chest, fire/lava safety, spawn, and 10-NPC pedestal/sightline invariant on `canvas`.
pub fn verify_duels_lobby_invariants(canvas: &MapCanvas) -> Result<(), String> {
    let mut chunks: HashSet<ChunkPos> = HashSet::new();
    let mut ender_chest_count = 0usize;
    let mut wall_banner_count = 0usize;

    // 1. Per-block bounds, leaf no-decay, chest/ender-chest, banner attachment, lava & fire checks
    for (&pos, &state) in &canvas.blocks {
        if pos.x.abs() > MAX_ABS_XZ || pos.z.abs() > MAX_ABS_XZ {
            return Err(format!(
                "duels_lobby block {pos:?} exceeds strict footprint [-{MAX_ABS_XZ}..={MAX_ABS_XZ}]"
            ));
        }
        chunks.insert(pos.chunk_pos());

        let id = state.block_id();
        let meta = state.metadata();

        // Leaves MUST carry | 4 no-decay bit
        if matches!(id, block::LEAVES | block::LEAVES2) && (meta & 4) == 0 {
            return Err(format!(
                "duels_lobby leaves at {pos:?} missing no-decay bit (meta={meta})"
            ));
        }

        // Chests & Ender Chests MUST face 2..=5 and have open air above
        if matches!(id, block::CHEST | block::ENDER_CHEST) {
            if !(2..=5).contains(&meta) {
                return Err(format!(
                    "duels_lobby chest/ender_chest at {pos:?} has invalid facing meta {meta}"
                ));
            }
            if !canvas.get(pos.x, pos.y + 1, pos.z).is_air() {
                return Err(format!(
                    "duels_lobby chest/ender_chest at {pos:?} must have open air above"
                ));
            }
            if id == block::ENDER_CHEST {
                ender_chest_count += 1;
            }
        }

        // Standing Banners MUST rest on solid full-cube block with open air above & valid TileEntity
        if id == block::STANDING_BANNER {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !is_full_standable_solid(below) {
                return Err(format!(
                    "floating/unsupported standing banner at {pos:?} (below={below})"
                ));
            }
            if !canvas.get(pos.x, pos.y + 1, pos.z).is_air() {
                return Err(format!(
                    "standing banner clipped into block above at {pos:?}"
                ));
            }
            if !canvas
                .block_entities
                .get(&pos)
                .is_some_and(|be| be.id == "Banner")
            {
                return Err(format!(
                    "standing banner at {pos:?} missing Banner TileEntity"
                ));
            }
        }

        // Wall Banners MUST attach strictly to solid masonry on their opposite face & have air below
        if id == block::WALL_BANNER {
            let back = match meta {
                2 => BlockPos::new(pos.x, pos.y, pos.z + 1),
                3 => BlockPos::new(pos.x, pos.y, pos.z - 1),
                4 => BlockPos::new(pos.x + 1, pos.y, pos.z),
                5 => BlockPos::new(pos.x - 1, pos.y, pos.z),
                _ => {
                    return Err(format!(
                        "wall banner at {pos:?} has invalid facing meta {meta}"
                    ));
                }
            };
            let back_id = canvas.get_pos(back).block_id();
            if !is_solid_banner_masonry(back_id) {
                return Err(format!(
                    "wall banner at {pos:?} (meta={meta}) not attached to solid masonry at {back:?} (found id={back_id})"
                ));
            }
            if !canvas.get(pos.x, pos.y - 1, pos.z).is_air() {
                return Err(format!(
                    "wall banner at {pos:?} clips into non-air block below"
                ));
            }
            if !canvas
                .block_entities
                .get(&pos)
                .is_some_and(|be| be.id == "Banner")
            {
                return Err(format!("wall banner at {pos:?} missing Banner TileEntity"));
            }
            wall_banner_count += 1;
        }

        // Wall Signs MUST attach cleanly to a solid backing block (facing 2..=5)
        if id == block::WALL_SIGN {
            let back = match meta {
                2 => BlockPos::new(pos.x, pos.y, pos.z + 1),
                3 => BlockPos::new(pos.x, pos.y, pos.z - 1),
                4 => BlockPos::new(pos.x + 1, pos.y, pos.z),
                5 => BlockPos::new(pos.x - 1, pos.y, pos.z),
                _ => {
                    return Err(format!(
                        "wall sign at {pos:?} has invalid facing meta {meta}"
                    ));
                }
            };
            if !block::is_solid(canvas.get_pos(back).block_id()) {
                return Err(format!(
                    "floating wall sign at {pos:?} (meta={meta}) missing solid block at {back:?}"
                ));
            }
        }

        // Standing signs, flower pots, skulls, carpets, gravity blocks & furnaces hygiene
        if matches!(id, block::STANDING_SIGN | block::FLOWER_POT | block::SKULL) {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !is_full_standable_solid(below) {
                return Err(format!(
                    "block id={id} at {pos:?} missing solid full-cube support below (id={below})"
                ));
            }
        }
        if id == block::CARPET || id == block::SAND || id == block::GRAVEL {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(below) {
                return Err(format!(
                    "block id={id} at {pos:?} missing solid support below (id={below})"
                ));
            }
        }
        if matches!(id, block::FURNACE | block::LIT_FURNACE) {
            if !(2..=5).contains(&meta) {
                return Err(format!("furnace at {pos:?} invalid facing meta {meta}"));
            }
            let front = match meta {
                2 => BlockPos::new(pos.x, pos.y, pos.z - 1),
                3 => BlockPos::new(pos.x, pos.y, pos.z + 1),
                4 => BlockPos::new(pos.x - 1, pos.y, pos.z),
                _ => BlockPos::new(pos.x + 1, pos.y, pos.z),
            };
            if block::is_solid(canvas.get_pos(front).block_id()) {
                return Err(format!(
                    "furnace at {pos:?} (meta={meta}) faces solid block at {front:?}"
                ));
            }
        }

        // Lava MUST be 100% sealed vertically & laterally (zero burn hazard)
        if id == block::LAVA || id == block::FLOWING_LAVA {
            let above = canvas.get(pos.x, pos.y + 1, pos.z).block_id();
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(above) || !block::is_solid(below) {
                return Err(format!("unsealed lava vertically at {pos:?}"));
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = canvas.get(pos.x + dx, pos.y, pos.z + dz).block_id();
                if nb != block::LAVA && !block::is_solid(nb) {
                    return Err(format!("unsealed lava laterally at {pos:?}"));
                }
            }
        }

        // Fire MUST sit on Netherrack with zero flammable blocks within Chebyshev distance 2
        if id == block::FIRE {
            if canvas.get(pos.x, pos.y - 1, pos.z).block_id() != block::NETHERRACK {
                return Err(format!("fire at {pos:?} must rest on NETHERRACK"));
            }
            for dx in -2i32..=2 {
                for dy in -2i32..=2 {
                    for dz in -2i32..=2 {
                        let nb = canvas.get(pos.x + dx, pos.y + dy, pos.z + dz).block_id();
                        if is_flammable_block(nb) {
                            return Err(format!(
                                "flammable block id={nb} too close to fire at {pos:?} (offset {dx},{dy},{dz})"
                            ));
                        }
                    }
                }
            }
        }
    }

    // 2. Chunk memory budget check
    if chunks.len() > MAX_CHUNKS {
        return Err(format!(
            "duels_lobby touched {} chunks, exceeding budget <= {MAX_CHUNKS}",
            chunks.len()
        ));
    }
    if ender_chest_count == 0 {
        return Err("duels_lobby missing East Hall of Chronicles Ender Chest".to_string());
    }
    if wall_banner_count == 0 {
        return Err("duels_lobby expected imperial wall banners mounted on masonry".to_string());
    }

    // 3. Zero orphaned TileEntities
    for (&pos, be) in &canvas.block_entities {
        let id = canvas.get_pos(pos).block_id();
        let valid = match be.id.as_str() {
            "Banner" => id == block::STANDING_BANNER || id == block::WALL_BANNER,
            "Sign" => id == block::STANDING_SIGN || id == block::WALL_SIGN,
            "FlowerPot" => id == block::FLOWER_POT,
            "Skull" => id == block::SKULL,
            _ => id != block::AIR,
        };
        if !valid {
            return Err(format!(
                "orphaned TileEntity {} at {pos:?} (actual block_id={id})",
                be.id
            ));
        }
    }

    // 4. Spawn standability & >= 4 blocks clear air headroom
    let sx = DUELS_LOBBY_SPAWN.0.floor() as i32;
    let sy = DUELS_LOBBY_SPAWN.1.floor() as i32;
    let sz = DUELS_LOBBY_SPAWN.2.floor() as i32;
    if !is_full_standable_solid(canvas.get(sx, sy - 1, sz).block_id()) {
        return Err(format!(
            "spawn floor at ({sx}, {}, {sz}) is not full standable solid",
            sy - 1
        ));
    }
    for cy in sy..=(sy + 3) {
        if !canvas.get(sx, cy, sz).is_air() {
            return Err(format!("spawn headroom obstructed at ({sx}, {cy}, {sz})"));
        }
    }

    // 5. All 10 NPC pedestals: standable full cube, >= 4 clear air headroom, unobstructed sightline,
    //    and pairwise spacing >= 3.0 blocks so holograms never overlap!
    if DUELS_LOBBY_NPCS.len() != 10 {
        return Err(format!(
            "expected exactly 10 Duels Lobby NPCs, found {}",
            DUELS_LOBBY_NPCS.len()
        ));
    }
    let spawn_eye = (
        DUELS_LOBBY_SPAWN.0,
        DUELS_LOBBY_SPAWN.1 + 1.62,
        DUELS_LOBBY_SPAWN.2,
    );
    for (i, &(name, nx, ny, nz, _yaw)) in DUELS_LOBBY_NPCS.iter().enumerate() {
        let bx = nx.floor() as i32;
        let by = ny.floor() as i32;
        let bz = nz.floor() as i32;
        let floor_id = canvas.get(bx, by - 1, bz).block_id();
        if !is_full_standable_solid(floor_id) {
            return Err(format!(
                "NPC {name} pedestal at ({bx}, {}, {bz}) is not full standable solid (id={floor_id})",
                by - 1
            ));
        }
        for cy in by..=(by + 3) {
            if !canvas.get(bx, cy, bz).is_air() {
                return Err(format!(
                    "NPC {name} headroom obstructed at ({bx}, {cy}, {bz})"
                ));
            }
        }
        if !has_unobstructed_sightline(canvas, spawn_eye, (nx, ny + 1.2, nz)) {
            return Err(format!(
                "NPC {name} at ({nx}, {ny}, {nz}) sightline obstructed from spawn"
            ));
        }
        for &(other_name, ox, _oy, oz, _) in &DUELS_LOBBY_NPCS[(i + 1)..] {
            let spacing = (nx - ox).hypot(nz - oz);
            if spacing < 3.0 {
                return Err(format!(
                    "NPCs {name} and {other_name} too close ({spacing:.2} < 3.0 blocks)"
                ));
            }
        }
    }

    // 6. Verify canonical East Hall of Chronicles Ender Chest
    let ec = canvas.get_pos(CHRONICLES_ENDER_CHEST);
    if ec.block_id() != block::ENDER_CHEST || !(2..=5).contains(&ec.metadata()) {
        return Err(format!(
            "East Hall of Chronicles Ender Chest invalid at {CHRONICLES_ENDER_CHEST:?}: {ec:?}"
        ));
    }
    if !canvas
        .get(
            CHRONICLES_ENDER_CHEST.x,
            CHRONICLES_ENDER_CHEST.y + 1,
            CHRONICLES_ENDER_CHEST.z,
        )
        .is_air()
    {
        return Err("East Hall of Chronicles Ender Chest must have open air above".to_string());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generator::EmptyGenerator;
    use a05777mc_types::{Difficulty, Dimension};
    use std::sync::Arc;

    #[test]
    fn duels_lobby_meets_all_invariants_budget_and_architectural_quality() {
        let canvas = build_duels_lobby_canvas();
        verify_duels_lobby_invariants(&canvas).expect("duels_lobby invariants failed");

        let (min_x, max_x, min_z, max_z) = canvas.xz_bounds();
        let (min_y, max_y) = canvas.y_bounds();
        let unique_ids = canvas.unique_block_ids();
        let chunks: HashSet<ChunkPos> = canvas.blocks.keys().map(|p| p.chunk_pos()).collect();

        assert!(min_x >= -MAX_ABS_XZ && max_x <= MAX_ABS_XZ);
        assert!(min_z >= -MAX_ABS_XZ && max_z <= MAX_ABS_XZ);
        assert!(
            chunks.len() <= MAX_CHUNKS,
            "expected <= {MAX_CHUNKS} chunks, got {}",
            chunks.len()
        );
        assert!(
            chunks.len() >= 30,
            "expected grand Colosseum footprint (>= 30 chunks), got {}",
            chunks.len()
        );
        assert!(
            (44..=50).contains(&min_y),
            "expected carved undercroft keel (min_y={min_y})"
        );
        assert!(
            max_y >= 100,
            "expected soaring Crossed-Swords Triumphal Crest (max_y={max_y})"
        );
        assert!(
            unique_ids.len() >= 40,
            "expected rich Roman Imperial block palette (>= 40 IDs), got {}",
            unique_ids.len()
        );
        assert!(
            canvas.block_entities.len() >= 15,
            "expected rich authentic 1.8.9 block entities (banners, signs, flower pots), got {}",
            canvas.block_entities.len()
        );

        // Verify signature landmarks exist in the palette
        for required_id in [
            block::SANDSTONE,
            block::RED_SANDSTONE,
            block::QUARTZ_BLOCK,
            block::STONE_BRICK,
            block::ANVIL,
            block::CAULDRON,
            block::BOOKSHELF,
            block::ENDER_CHEST,
            block::WALL_BANNER,
            block::STANDING_BANNER,
            block::LEAVES,
            block::LEAVES2,
            block::LAVA,
            block::FIRE,
            block::NETHERRACK,
        ] {
            assert!(
                unique_ids.contains(&required_id),
                "missing signature Duels Colosseum block ID {required_id}"
            );
        }
    }

    #[test]
    fn populate_duels_lobby_produces_bright_lit_world_within_chunk_budget() {
        let world = World::new(
            "duels_lobby_test",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        populate_duels_lobby(&world);

        let spawn = world.spawn_location();
        assert!((spawn.x - DUELS_LOBBY_SPAWN.0).abs() < 1e-6);
        assert!((spawn.y - DUELS_LOBBY_SPAWN.1).abs() < 1e-6);
        assert!((spawn.z - DUELS_LOBBY_SPAWN.2).abs() < 1e-6);

        assert!(
            world.loaded_chunk_count() <= MAX_CHUNKS,
            "loaded chunks {} exceeded budget {MAX_CHUNKS}",
            world.loaded_chunk_count()
        );

        // Verify bright lighting (>= 10) across the main plaza, sparring ring, Armory & Hall of Chronicles
        let sample_points = [
            BlockPos::new(0, 65, 14),  // Spawn
            BlockPos::new(0, 64, 1),   // Sunken sparring ring center
            BlockPos::new(-3, 64, 3),  // Sunken sparring ring SW
            BlockPos::new(3, 64, -1),  // Sunken sparring ring NE
            BlockPos::new(0, 66, -13), // duels_boxing champion
            BlockPos::new(-10, 65, 5), // duels_kit_editor
            BlockPos::new(10, 65, 5),  // duels_replays
            BlockPos::new(8, 65, 11),  // goto_main
            BlockPos::new(-23, 65, 5), // Inside West Blacksmith Armory
            BlockPos::new(22, 65, 5),  // Inside East Hall of Chronicles (beside Ender Chest)
            BlockPos::new(0, 65, -29), // Under North Triumphal Arch
            BlockPos::new(0, 65, 27),  // Under South Imperial Gatehouse
        ];
        for pos in sample_points {
            let (sky, blk) = world.get_light_levels(pos);
            let eff = sky.max(blk);
            assert!(
                eff >= 10,
                "dark floor lighting at {pos:?}: sky={sky}, block={blk}, effective={eff} (< 10)"
            );
        }

        // Verify Ender Chest persisted cleanly into the World
        let ec = world.get_block(CHRONICLES_ENDER_CHEST);
        assert_eq!(ec.block_id(), block::ENDER_CHEST);
        assert_eq!(ec.metadata(), 4);
        assert!(world
            .get_block(BlockPos::new(
                CHRONICLES_ENDER_CHEST.x,
                CHRONICLES_ENDER_CHEST.y + 1,
                CHRONICLES_ENDER_CHEST.z
            ))
            .is_air());
    }

    #[test]
    fn critic_audit_duels_lobby_structure_walkability_sightlines_and_lighting() {
        use std::collections::{HashMap, VecDeque};

        let canvas = build_duels_lobby_canvas();
        verify_duels_lobby_invariants(&canvas).expect("duels_lobby invariants failed");

        let world = World::new(
            "critic_duels_lobby",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Peaceful,
            Dimension::Overworld,
        );
        canvas.flush_to_world(&world);

        // 1. 6-connected monolithic integrity: entire Colosseum is ONE single connected component!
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
        assert_eq!(
            components.len(),
            1,
            "duels_lobby should have zero detached/floating components, got {components:?}"
        );

        // 2. Strict unobstructed 3D sightlines (blocking on ANY non-air block) to all 10 Duels NPCs
        let spawn_eye = (
            DUELS_LOBBY_SPAWN.0,
            DUELS_LOBBY_SPAWN.1 + 1.62,
            DUELS_LOBBY_SPAWN.2,
        );
        for &(id, nx, ny, nz, _) in DUELS_LOBBY_NPCS {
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

        // 3. Real 3D walkable player BFS (dy <= +1) + exhaustive lighting >= 10 & headroom >= 3!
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
                        | block::RED_SANDSTONE_STAIRS
                        | block::DARK_OAK_STAIRS
                        | block::STONE_SLAB
                        | block::STONE_SLAB2
                        | block::WOODEN_SLAB
                )
        };

        let start = BlockPos::new(
            DUELS_LOBBY_SPAWN.0.floor() as i32,
            DUELS_LOBBY_SPAWN.1.floor() as i32,
            DUELS_LOBBY_SPAWN.2.floor() as i32,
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
        assert!(reachable.len() >= 4800, "too few reachable tiles: {}", reachable.len());

        let assert_reachable = |label: &str, tx: i32, ty: i32, tz: i32, rad: i32| {
            let found = reachable.keys().any(|p| {
                (p.x - tx).abs() <= rad && (p.z - tz).abs() <= rad && (p.y - ty).abs() <= 1
            });
            assert!(found, "duels_lobby landmark '{label}' near ({tx},{ty},{tz}) unreachable");
        };
        for &(id, nx, ny, nz, _) in DUELS_LOBBY_NPCS {
            assert_reachable(id, nx.floor() as i32, ny.floor() as i32, nz.floor() as i32, 2);
        }
        assert_reachable("Sparring Ring Center", 0, 64, 1, 1);
        assert_reachable("North Victory Terrace", 0, 65, -40, 2);
        assert_reachable("South Sky Overlook", 0, 65, 40, 2);
        assert_reachable("West Armory Interior", -24, 65, 5, 2);
        assert_reachable("East Chronicles Ender", 22, 65, 5, 1);
        assert_reachable("East Viewing Gallery", 32, 71, 5, 2);
        assert_reachable("East Sky Overlook", 40, 65, 5, 2);
        assert_reachable("NE Colosseum Ambulatory", 24, 71, -24, 3);
        assert_reachable("NW Colosseum Ambulatory", -24, 71, -24, 3);
        assert_reachable("SE Colosseum Ambulatory", 24, 71, 24, 3);
        assert_reachable("SW Colosseum Ambulatory", -24, 71, 24, 3);

        // Verify all 4 cardinal Sunken Sparring Ring staircase entries have proper stairs & headroom >= 3
        for &(sx, sz, expect_dir) in &[
            (0, -4, Direction::North),
            (0, 6, Direction::South),
            (-6, 1, Direction::West),
            (6, 1, Direction::East),
        ] {
            let st = canvas.get(sx, DECK_Y, sz);
            assert_eq!(
                st,
                stair(block::QUARTZ_STAIRS, expect_dir, false),
                "sparring ring stair mismatch at ({sx}, {DECK_Y}, {sz})"
            );
            for dy in 1..=3 {
                assert!(
                    canvas.get(sx, DECK_Y + dy, sz).is_air(),
                    "sparring ring stair headroom blocked at ({sx}, {}, {sz})",
                    DECK_Y + dy
                );
            }
        }

        // Exhaustive lighting >= 10 AND headroom >= 3 across ALL 5,180+ reachable tiles!
        for &pos in reachable.keys() {
            let (sky, blk) = world.get_light_levels(pos);
            assert!(
                sky.max(blk) >= 10,
                "duels_lobby dark walkable tile at {pos:?}: sky={sky}, blk={blk}"
            );
            let h2 = canvas.get(pos.x, pos.y + 2, pos.z).block_id();
            assert!(
                is_passable(h2),
                "duels_lobby low headroom (< 3) at {pos:?}: ceiling id={h2}"
            );
        }
    }

    #[test]
    fn on_disk_duels_lobby_mca_round_trip() {
        use crate::anvil::AnvilStorage;
        use std::path::PathBuf;

        let map_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("maps/duels_lobby");
        assert!(
            map_dir.join("region").is_dir(),
            "missing generated maps/duels_lobby/region directory at {map_dir:?}"
        );

        let world = World::new_readonly(
            "duels_lobby_disk_ro",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(&map_dir)),
            Difficulty::Peaceful,
            Dimension::Overworld,
        );
        let prewarmed = world
            .prewarm_existing_chunks()
            .expect("duels_lobby .mca prewarm must succeed");
        assert!(
            (30..=MAX_CHUNKS).contains(&prewarmed),
            "unexpected on-disk duels_lobby chunk count: {prewarmed}"
        );
        assert!(!world.is_chunk_loaded(ChunkPos::new(5, 5)));
        assert!(!world.is_chunk_loaded(ChunkPos::new(-6, -6)));

        // Verify exact spawn floor & headroom on disk
        let (sx, sy, sz, _, _) = DUELS_LOBBY_SPAWN;
        let sb = BlockPos::new(sx.floor() as i32, sy.floor() as i32, sz.floor() as i32);
        assert!(is_full_standable_solid(
            world.get_block(BlockPos::new(sb.x, sb.y - 1, sb.z)).block_id()
        ));
        for dy in 0..4 {
            assert!(world.get_block(BlockPos::new(sb.x, sb.y + dy, sb.z)).is_air());
        }

        // Verify all 10 NPC pedestals & headroom on disk
        for &(id, nx, ny, nz, _) in DUELS_LOBBY_NPCS {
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

        // Verify Chronicles Ender Chest & key lighting persisted cleanly on disk
        let ec = world.get_block(CHRONICLES_ENDER_CHEST);
        assert_eq!(ec.block_id(), block::ENDER_CHEST);
        assert_eq!(ec.metadata(), 4);
        assert!(world
            .get_block(BlockPos::new(
                CHRONICLES_ENDER_CHEST.x,
                CHRONICLES_ENDER_CHEST.y + 1,
                CHRONICLES_ENDER_CHEST.z
            ))
            .is_air());
        for pos in [
            BlockPos::new(0, 65, 14),
            BlockPos::new(0, 64, 1),
            BlockPos::new(0, 65, -29),
            BlockPos::new(-23, 65, 5),
            BlockPos::new(22, 65, 5),
            BlockPos::new(0, 65, 27),
        ] {
            let (s, b) = world.get_light_levels(pos);
            assert!(
                s.max(b) >= 10,
                "on-disk duels_lobby dark tile at {pos:?}: sky={s}, blk={b}"
            );
        }
    }
}
