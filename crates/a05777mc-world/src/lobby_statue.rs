//! South Floating Memorial Island, Ceremonial Sky-Bridge, stepped octagonal `a05777`
//! Memorial Pedestal, and Open-Sky Marble Crescent Colonnade for the `bw_lobby` BedWars Main Hub.
//!
//! All non-air blocks remain strictly within `x ∈ [-21..=21]`, `z ∈ [43..=79]` (`cx, cz ∈ [-4..=4]`)
//! so outer void chunks remain completely empty.

use crate::block;
use crate::original_maps::primitives::{
    build_crystal_spire, coord_hash, is_full_standable_solid, organic_noise, rot_0_15_for_dir,
    stair_meta, MapCanvas,
};
use a05777mc_types::{BlockPos, BlockState, Direction};

/// Main lobby courtyard ground elevation (players stand at `y = 65.0`).
const DECK_Y: i32 = 64;

/// Center X coordinate of the ceremonial bridge, memorial island, and NPC pedestal.
pub const MEMORIAL_PEDESTAL_X: i32 = 0;

/// Top solid surface Y coordinate of the stepped octagonal memorial pedestal.
/// The `a05777` Player NPC stands squarely atop `(0, 67, 66)` at `(0.5, 68.0, 66.5)`.
pub const MEMORIAL_PEDESTAL_TOP_Y: i32 = 67;

/// Center Z coordinate of the memorial pedestal (steps span `z = 62..=70`,
/// rear viewing terrace spans `z = 71..=74`, open-sky crescent colonnade spans `z = 74..=76`).
pub const MEMORIAL_PEDESTAL_Z: i32 = 66;

/// Exact standing coordinate `(x, y, z)` for the `a05777` Player NPC atop the South Memorial Pedestal
/// (facing North, `yaw = 180.0`, `pitch = 0.0`).
pub const MEMORIAL_NPC_STAND_POS: (f64, f64, f64) = (0.5, 68.0, 66.5);

/// Maximum allowed South Z coordinate for the memorial island (stays strictly inside chunk `cz = 4`).
pub const MAX_MEMORIAL_SOUTH_Z: i32 = 79;

#[inline]
const fn stair(id: u16, ascend: Direction, upside_down: bool) -> BlockState {
    BlockState::new(id, stair_meta(ascend, upside_down))
}

/// Builds the South Overlook gateway opening, Twin Gateway Obelisks, Grand Ceremonial Sky-Bridge,
/// South Floating Memorial Island with craggy underside & twin cascading waterfalls, 360-degree
/// paved viewing courtyard, refined stepped octagonal `a05777` NPC pedestal (`y = 65..=67`),
/// and Open-Sky Marble Crescent Colonnade backdrop (`z = 74..=76`).
pub fn build_south_statue_memorial(canvas: &mut MapCanvas) {
    // 1. South Floating Memorial Island terrain, deep tapered crag underside (y = 22), geodes & waterfalls
    sculpt_memorial_island_terrain(canvas);

    // 2. Open South Overlook prow across x ∈ [-3..=3] and frame with Twin Gateway Obelisks
    build_overlook_gateway_and_obelisks(canvas);

    // 3. Calm Moonstone & Sakura 360-degree viewing courtyard, balustrades & leaning Bonsai Sakura trees
    build_memorial_courtyard(canvas);

    // 4. Grand Ceremonial Sky-Bridge (z = 49..=60) with low balustrades, cantilevered lamps & landing banners
    build_ceremonial_sky_bridge(canvas);

    // 5. Refined stepped octagonal monument pedestal (y = 65..=67) with lotus braziers & inscribed plaque
    build_monument_pedestal(canvas);

    // 6. Graceful Open-Sky Marble Crescent Colonnade along the southern edge (z = 74..=76, no overhead roof)
    build_crescent_colonnade(canvas);

    // 7. Guarantee 100% open sky above the pedestal (x ∈ [-4..=4], y = 68..=90, z ∈ [62..=70])
    clear_npc_open_sky_volume(canvas);
}

/// Evaluates the elliptical-octagonal footprint field (`> 0.0` inside) of the South Memorial Island
/// centered at `(0, 67)` spanning strictly within `x ∈ [-16..=16]`, `z ∈ [56..=78]`.
fn memorial_island_field(x: i32, z: i32) -> f64 {
    let nx = f64::from(x) / 15.6;
    let nz = f64::from(z - 67) / 11.1;
    let ellipse = 1.0 - (nx * nx + nz * nz).sqrt();
    let angle = f64::from(z - 67).atan2(f64::from(x));
    let scallop = ((angle * 6.0).sin() * 0.45 + organic_noise(x, z, 771) * 0.55) * 0.045;
    ellipse + scallop
}

// ============================================================================
// 1. SOUTH OVERLOOK GATEWAY OPENING & TWIN GATEWAY OBELISK PYLONS
// ============================================================================

fn build_overlook_gateway_and_obelisks(canvas: &mut MapCanvas) {
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let quartz_ch = BlockState::new(block::QUARTZ_BLOCK, 1);
    let quartz_pil = BlockState::new(block::QUARTZ_BLOCK, 2);
    let quartz_slab = BlockState::new(block::STONE_SLAB, 7);
    let prism_dark = BlockState::new(block::PRISMARINE, 2);
    let prism_brick = BlockState::new(block::PRISMARINE, 1);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let beacon = BlockState::new(block::BEACON, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let pane_cyan = BlockState::new(block::STAINED_GLASS_PANE, 9);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);

    // Clear the central South Overlook approach & open rim cleanly across x ∈ [-3..=3], z = 43..=49
    for x in -3i32..=3 {
        for z in 43i32..=49 {
            let ax = x.abs();
            let deck = if ax == 3 {
                prism_dark
            } else if ax == 2 {
                if z.rem_euclid(3) == 0 {
                    sea_lantern
                } else {
                    gold
                }
            } else if x == 0 && z.rem_euclid(2) == 0 {
                quartz_ch
            } else {
                quartz
            };
            canvas.set(x, DECK_Y, z, deck);
            if !block::is_solid(canvas.get(x, DECK_Y - 1, z).block_id()) {
                canvas.set(x, DECK_Y - 1, z, stone_brick);
            }
            for y in (DECK_Y + 1)..=(DECK_Y + 18) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // Symmetrical Twin Gateway Obelisk Pylons flanking the bridge entrance at (±5, 64, 47)
    for &sx in &[-1i32, 1] {
        let px = sx * 5;
        let pz = 47;

        // Solid foundation anchorage descending into the South Overlook cliff
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                for dy in 0i32..=6 {
                    if dy <= 2 || (dx == 0 && dz == 0) || (dx.abs() + dz.abs() <= 1 && dy <= 4) {
                        let mat = if dy == 0 { prism_dark } else { stone_brick };
                        canvas.set(px + dx, DECK_Y - dy, pz + dz, mat);
                    }
                }
            }
        }

        // Stepped 3×3 stair & dark-prismarine base plinth (y = 65)
        canvas.set(px, DECK_Y + 1, pz, prism_dark);
        canvas.set(px - 1, DECK_Y + 1, pz, stair(block::QUARTZ_STAIRS, Direction::East, false));
        canvas.set(px + 1, DECK_Y + 1, pz, stair(block::QUARTZ_STAIRS, Direction::West, false));
        canvas.set(px, DECK_Y + 1, pz - 1, stair(block::QUARTZ_STAIRS, Direction::South, false));
        canvas.set(px, DECK_Y + 1, pz + 1, stair(block::QUARTZ_STAIRS, Direction::North, false));
        for &(cdx, cdz) in &[(-1, -1), (1, -1), (-1, 1), (1, 1)] {
            canvas.set(px + cdx, DECK_Y + 1, pz + cdz, quartz_slab);
        }

        // Soaring fluted quartz obelisk shaft, crystal lantern housing & gilded finial (y = 66..76)
        for (dy, mat) in [
            (2, quartz_ch),
            (3, quartz_pil),
            (4, quartz_pil),
            (5, quartz_pil),
            (6, quartz_ch),
            (7, prism_dark),
            (8, sea_lantern),
            (9, beacon),
            (10, prism_brick),
            (11, gold),
            (12, iron_bars),
            (13, gold),
        ] {
            canvas.set(px, DECK_Y + dy, pz, mat);
        }

        // Cyan glass lantern mullions & gold armillary cross-bars around crystal core (y = 72..73)
        for &(ox, oz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
            canvas.set(px + ox, DECK_Y + 8, pz + oz, pane_cyan);
            canvas.set(px + ox, DECK_Y + 9, pz + oz, gold);
            canvas.set(px + ox, DECK_Y + 10, pz + oz, quartz_slab);
        }

        // Neutral Sky-Citadel cyan/gold diamond banners flanking the gateway entrance
        canvas.place_standing_banner(
            BlockPos::new(sx * 4, DECK_Y + 1, 46),
            rot_0_15_for_dir(Direction::North),
            9,
            &[("bo", 4), ("mr", 4)],
        );
    }
}

// ============================================================================
// 2. GRAND CEREMONIAL SKY-BRIDGE (x ∈ [-4..=4], y = 57..=69, z = 49..=58)
// ============================================================================

fn build_ceremonial_sky_bridge(canvas: &mut MapCanvas) {
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let quartz_ch = BlockState::new(block::QUARTZ_BLOCK, 1);
    let quartz_slab = BlockState::new(block::STONE_SLAB, 7);
    let prism_dark = BlockState::new(block::PRISMARINE, 2);
    let prism_brick = BlockState::new(block::PRISMARINE, 1);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let dark_oak_fence = BlockState::new(block::DARK_OAK_FENCE, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let glass_pink = BlockState::new(block::STAINED_GLASS, 6);

    let z_start = 49i32;
    let z_end = 58i32;
    let z_mid = f64::from(z_start + z_end) * 0.5;
    let half_span = f64::from(z_end - z_start) * 0.5;

    for z in z_start..=z_end {
        let norm = ((f64::from(z) - z_mid) / half_span).abs();
        let arch_y = (62.0 - 4.2 * norm * norm).round() as i32;

        // 7-block-wide seamless marble & gold deck (5-wide clear walkable interior x ∈ [-2..=2])
        for x in -3i32..=3 {
            let ax = x.abs();
            let deck = if ax == 3 {
                prism_dark
            } else if ax == 2 {
                if (z - z_start).rem_euclid(3) == 1 {
                    sea_lantern
                } else {
                    gold
                }
            } else if x == 0 && (z - z_start).rem_euclid(2) == 0 {
                quartz_ch
            } else {
                quartz
            };
            canvas.set(x, DECK_Y, z, deck);

            for y in (DECK_Y + 1)..=(DECK_Y + 14) {
                canvas.set(x, y, z, BlockState::AIR);
            }

            // Solid sub-deck & parabolic arched stone/prismarine underside truss
            canvas.set(x, DECK_Y - 1, z, if ax == 3 { prism_dark } else { stone_brick });
            if ax == 3 || x == 0 {
                for y in arch_y..=(DECK_Y - 2) {
                    let mat = if y == arch_y {
                        if x == 0 && (z == 53 || z == 54) {
                            sea_lantern
                        } else if z < 53 {
                            stair(block::QUARTZ_STAIRS, Direction::North, true)
                        } else if z > 54 {
                            stair(block::QUARTZ_STAIRS, Direction::South, true)
                        } else {
                            prism_brick
                        }
                    } else if ax == 3 && y == DECK_Y - 2 {
                        quartz
                    } else {
                        stone_brick
                    };
                    canvas.set(x, y, z, mat);
                }
            } else if norm > 0.65 {
                for y in (arch_y + 1)..=(DECK_Y - 2) {
                    canvas.set(x, y, z, stone_brick);
                }
            }
        }

        // Low, airy 1-block marble balustrades along x = ±3 keeping the memorial approach vista wide open
        for &sx in &[-1i32, 1] {
            let bx = sx * 3;
            let rail = if z == z_start || z == z_end {
                quartz_ch
            } else if (z - z_start).rem_euclid(2) == 0 {
                quartz_slab
            } else {
                cobble_wall
            };
            canvas.set(bx, DECK_Y + 1, z, rail);

            // Cantilevered inverted quartz stair corbels along outer bridge flanks (x = ±4, y = 63)
            let out_dir = if sx > 0 { Direction::West } else { Direction::East };
            canvas.set(sx * 4, DECK_Y - 1, z, stair(block::QUARTZ_STAIRS, out_dir, true));

            // Two pairs of slender cantilevered bridge lanterns at x = ±4, z = 51 & z = 56
            if z == 51 || z == 56 {
                canvas.set(sx * 4, DECK_Y, z, quartz_ch);
                canvas.set(sx * 4, DECK_Y + 1, z, cobble_wall);
                canvas.set(sx * 4, DECK_Y + 2, z, dark_oak_fence);
                canvas.set(sx * 4, DECK_Y + 3, z, sea_lantern);
                canvas.set(sx * 4, DECK_Y + 4, z, quartz_slab);
            } else if (z - z_start).rem_euclid(2) == 0 {
                canvas.set(sx * 4, DECK_Y, z, quartz_slab);
            }
        }
    }

    // Continuous seamless marble & gold ceremonial entrance apron across z = 59..=60 (zero grass seam!)
    for z in 59i32..=60 {
        for x in -3i32..=3 {
            let ax = x.abs();
            let deck = if ax == 3 {
                quartz
            } else if ax == 2 {
                gold
            } else if x == 0 {
                canvas.set(0, DECK_Y - 1, z, sea_lantern);
                glass_pink
            } else {
                quartz
            };
            canvas.set(x, DECK_Y, z, deck);
            if !block::is_solid(canvas.get(x, DECK_Y - 1, z).block_id()) {
                canvas.set(x, DECK_Y - 1, z, stone_brick);
            }
            for y in (DECK_Y + 1)..=(DECK_Y + 10) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // Neutral Purple & Gold memorial banners framing the bridge landing cleanly at (±4, 65, 59)
    for &sx in &[-1i32, 1] {
        canvas.set(sx * 4, DECK_Y, 59, prism_dark);
        canvas.place_standing_banner(
            BlockPos::new(sx * 4, DECK_Y + 1, 59),
            rot_0_15_for_dir(Direction::North),
            10,
            &[("bo", 4), ("mr", 4)],
        );
    }
}

// ============================================================================
// 3. SOUTH FLOATING MEMORIAL ISLAND TERRAIN, CRAGGY UNDERSIDE & WATERFALLS
// ============================================================================

fn sculpt_memorial_island_terrain(canvas: &mut MapCanvas) {
    let grass = BlockState::new(block::GRASS, 0);
    let dirt = BlockState::new(block::DIRT, 0);
    let coarse_dirt = BlockState::new(block::DIRT, 1);
    let stone = BlockState::new(block::STONE, 0);
    let andesite = BlockState::new(block::STONE, 5);
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let mossy_cobble = BlockState::new(block::MOSSY_COBBLESTONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let prism_dark = BlockState::new(block::PRISMARINE, 2);
    let prism_brick = BlockState::new(block::PRISMARINE, 1);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let quartz_slab_top = BlockState::new(block::STONE_SLAB, 7 | 8);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let glass_cyan = BlockState::new(block::STAINED_GLASS, 9);
    let glass_lb = BlockState::new(block::STAINED_GLASS, 3);
    let glass_purple = BlockState::new(block::STAINED_GLASS, 10);
    let glass_magenta = BlockState::new(block::STAINED_GLASS, 2);
    let glass_white = BlockState::new(block::STAINED_GLASS, 0);
    let pane_white = BlockState::new(block::STAINED_GLASS_PANE, 0);
    let water = BlockState::new(block::WATER, 0);
    let diamond_ore = BlockState::new(block::DIAMOND_ORE, 0);
    let emerald_ore = BlockState::new(block::EMERALD_ORE, 0);
    let gold_ore = BlockState::new(block::GOLD_ORE, 0);

    for x in -16i32..=16 {
        for z in 56i32..=78 {
            let field = memorial_island_field(x, z);
            if field <= 0.0 {
                continue;
            }
            let h = coord_hash(x, DECK_Y, z, 773);
            let top = if field < 0.06 {
                if h.is_multiple_of(3) {
                    mossy_cobble
                } else if h.is_multiple_of(2) {
                    andesite
                } else {
                    stone_brick
                }
            } else {
                grass
            };
            canvas.set(x, DECK_Y, z, top);

            // Asymmetric sharp tapered crag keel plunging down to y = 22 beneath the monument
            let edge_t = (field * 4.0).clamp(0.0, 1.0);
            let center_d = f64::from(x).hypot(f64::from(z - 67));
            let center_keel = if center_d < 15.0 {
                42.0 * (1.0 - center_d / 15.0).powf(1.55)
            } else {
                0.0
            };
            let west_tooth = {
                let d = f64::from(x + 9).hypot(f64::from(z - 67));
                if d < 7.5 {
                    29.0 * (1.0 - d / 7.5).powf(1.55)
                } else {
                    0.0
                }
            };
            let east_tooth = {
                let d = f64::from(x - 9).hypot(f64::from(z - 67));
                if d < 7.5 {
                    29.0 * (1.0 - d / 7.5).powf(1.55)
                } else {
                    0.0
                }
            };
            let keel = center_keel.max(west_tooth).max(east_tooth);
            let wave = organic_noise(x, z, 775) * 2.8 + organic_noise(x * 2, z * 2, 779) * 1.6;
            let depth = ((keel * edge_t.powf(0.52)) + edge_t * 4.0 + wave * edge_t)
                .round()
                .clamp(2.0, 42.0) as i32;

            for dy in 1..=depth {
                let y = DECK_Y - dy;
                if y < 22 {
                    break;
                }
                let vh = coord_hash(x, y, z, 787);
                let band = (y + (organic_noise(x, z, 797) * 2.0).round() as i32).rem_euclid(6);
                let mat = if dy == 1 {
                    if field < 0.08 { cobble } else { dirt }
                } else if dy == 2 {
                    if vh.is_multiple_of(3) { coarse_dirt } else { dirt }
                } else if dy == depth {
                    if vh.is_multiple_of(2) { cobble } else { andesite }
                } else if dy >= 10 && dy <= depth - 2 && vh.is_multiple_of(67) {
                    if vh.is_multiple_of(134) { sea_lantern } else { glass_purple }
                } else if dy >= 8 && vh.is_multiple_of(59) {
                    match (vh / 59) % 3 {
                        0 => diamond_ore,
                        1 => emerald_ore,
                        _ => gold_ore,
                    }
                } else if band == 0 {
                    if vh.is_multiple_of(3) { mossy_cobble } else { andesite }
                } else if vh.is_multiple_of(5) {
                    mossy_cobble
                } else if vh.is_multiple_of(4) {
                    cobble
                } else {
                    stone
                };
                canvas.set(x, y, z, mat);
            }
        }
    }

    // Protruding glowing Cyan & Lilac/Purple Crystal Geodes beneath the floating memorial crags
    for &(gx, gy, gz, vx, vy, vz, len, purple) in &[
        (-9, 47, 63, -0.5, -0.8, -0.25, 6i32, true),
        (9, 47, 63, 0.5, -0.8, -0.25, 6, true),
        (-8, 45, 72, -0.45, -0.8, 0.3, 6, false),
        (8, 45, 72, 0.45, -0.8, 0.3, 6, false),
        (0, 34, 67, 0.0, -1.0, 0.0, 6, true),
    ] {
        let (outer, inner) = if purple {
            (glass_purple, glass_magenta)
        } else {
            (glass_cyan, glass_lb)
        };
        build_crystal_spire(canvas, gx, gy, gz, vx, vy, vz, len, outer, inner, sea_lantern);
    }

    // Dangling iron-bar lantern chains beneath the memorial cliff rim
    for &(cx, cz, len) in &[(-12, 62, 6), (12, 62, 6), (-10, 74, 7), (10, 74, 7)] {
        let mut bottom_y = DECK_Y;
        for y in (28..=DECK_Y).rev() {
            if !canvas.get(cx, y, cz).is_air() {
                bottom_y = y;
            }
        }
        if bottom_y < DECK_Y - 3 {
            for dy in 1..=len {
                let py = bottom_y - dy;
                if py >= 26 {
                    let mat = if dy == len {
                        sea_lantern
                    } else if dy == len - 1 {
                        quartz_slab_top
                    } else {
                        iron_bars
                    };
                    canvas.set_if_air(cx, py, cz, mat);
                }
            }
        }
    }

    // Strictly block-attached cliffside vines draping rocky underside overhangs
    for x in -15i32..=15 {
        for z in 57i32..=77 {
            let field = memorial_island_field(x, z);
            if !(0.01..=0.14).contains(&field) || !coord_hash(x, 0, z, 823).is_multiple_of(7) {
                continue;
            }
            let hang_len = 2 + (coord_hash(x, 1, z, 827) % 5) as i32;
            for &(dx, dz, vmeta) in &[(1, 0, 2u8), (-1, 0, 8u8), (0, 1, 4u8), (0, -1, 1u8)] {
                let vx = x + dx;
                let vz = z + dz;
                if vz > MAX_MEMORIAL_SOUTH_Z || !canvas.get(vx, DECK_Y - 1, vz).is_air() {
                    continue;
                }
                for dy in 1..=hang_len {
                    let y = DECK_Y - dy;
                    let support = canvas.get(x, y, z).block_id();
                    if matches!(
                        support,
                        block::STONE | block::COBBLESTONE | block::MOSSY_COBBLESTONE | block::DIRT
                    ) && canvas.get(vx, y, vz).is_air()
                    {
                        canvas.set(vx, y, vz, BlockState::new(block::VINE, vmeta));
                    } else {
                        break;
                    }
                }
                break;
            }
        }
    }

    // Twin Graceful Cascading Side Waterfalls framed by organic mossy boulder grotto arches (z = 70..=71)
    let stone_slab = BlockState::new(block::STONE_SLAB, 0);
    let mossy_wall = BlockState::new(block::COBBLESTONE_WALL, 1);
    for &sx in &[-1i32, 1] {
        let out_dir = if sx > 0 { Direction::West } else { Direction::East };
        // Sunken mossy spring basin & carved spillway channel at x = ±12..±15, z = 70..=71
        for ax in 12i32..=15 {
            let wx = sx * ax;
            for z in 70i32..=71 {
                canvas.place_safe_water(
                    wx,
                    DECK_Y,
                    z,
                    if ax == 13 { sea_lantern } else { prism_brick },
                );
                canvas.set(wx, DECK_Y + 1, z, BlockState::AIR);
            }
            canvas.set(wx, DECK_Y, 69, mossy_cobble);
            canvas.set(wx, DECK_Y, 72, mossy_cobble);
        }
        canvas.set(sx * 11, DECK_Y, 70, prism_dark);
        canvas.set(sx * 11, DECK_Y, 71, prism_dark);

        // Organic mossy boulder & stone-stair grotto arch framing each cliff waterfall spout
        for &gz in &[69i32, 72] {
            canvas.set(sx * 13, DECK_Y + 1, gz, mossy_cobble);
            canvas.set(sx * 14, DECK_Y + 1, gz, mossy_cobble);
            canvas.set(sx * 15, DECK_Y + 1, gz, stair(block::STONE_BRICK_STAIRS, out_dir, false));
            canvas.set(sx * 13, DECK_Y + 2, gz, mossy_wall);
            canvas.set(sx * 14, DECK_Y + 2, gz, stair(block::STONE_BRICK_STAIRS, if gz == 69 { Direction::South } else { Direction::North }, false));
        }
        canvas.set(sx * 14, DECK_Y + 2, 70, stone_slab);
        canvas.set(sx * 14, DECK_Y + 2, 71, stone_slab);
        canvas.set(sx * 13, DECK_Y + 1, 68, stone_slab);
        canvas.set(sx * 13, DECK_Y + 1, 73, stone_slab);

        // Cascading waterfall at x = ±16 with mid-cliff rocky splash shelf (y = 46) & misty tail (y = 28)
        let fall_x = sx * 16;
        let mid_y = 46i32;
        let bot_y = 28i32;

        // Mid-cliff mossy rock splash ledge breaking the fall outward by +sx
        for z in 69i32..=72 {
            let depth = if z == 70 || z == 71 { 3 } else { 1 };
            for dy in 0i32..=depth {
                canvas.set(
                    fall_x,
                    mid_y - dy,
                    z,
                    if dy == 0 && z == 70 { sea_lantern } else { mossy_cobble },
                );
                canvas.set(fall_x - sx, mid_y - dy, z, stone);
            }
        }
        canvas.set(fall_x + sx, mid_y + 1, 70, glass_white);
        canvas.set(fall_x + sx, mid_y + 1, 71, glass_lb);
        canvas.set(fall_x + sx, mid_y + 2, 70, pane_white);

        for y in bot_y..=DECK_Y {
            let from_bot = y - bot_y;
            let shift = if y <= mid_y { sx } else { 0 };
            for z in 70i32..=71 {
                let mat = if from_bot <= 2 {
                    if from_bot == 0 { glass_white } else { glass_lb }
                } else if from_bot <= 5 && y % 2 == 0 && z == 71 {
                    glass_lb
                } else {
                    water
                };
                canvas.set(fall_x + shift, y, z, mat);
            }
            if y == DECK_Y - 1 || (2..=6).contains(&from_bot) {
                let foam = if from_bot % 2 == 0 { glass_white } else { pane_white };
                canvas.set_if_air(fall_x + shift + sx, y, 70, foam);
            }
        }
    }
}

// ============================================================================
// 4. 360-DEGREE WALKABLE MEMORIAL COURTYARD, BALUSTRADES & FLANKING SAKURA
// ============================================================================

fn build_memorial_courtyard(canvas: &mut MapCanvas) {
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let quartz_ch = BlockState::new(block::QUARTZ_BLOCK, 1);
    let quartz_slab = BlockState::new(block::STONE_SLAB, 7);
    let pol_diorite = BlockState::new(block::STONE, 4);
    let prism_dark = BlockState::new(block::PRISMARINE, 2);
    let clay_pink = BlockState::new(block::STAINED_HARDENED_CLAY, 6);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let glass_pink = BlockState::new(block::STAINED_GLASS, 6);
    let glass_yellow = BlockState::new(block::STAINED_GLASS, 4);
    let grass = BlockState::new(block::GRASS, 0);

    // 1. Calm Moonstone & Sakura Royal Mandala courtyard at DECK_Y = 64
    for x in -15i32..=15 {
        for z in 57i32..=77 {
            let field = memorial_island_field(x, z);
            if field <= 0.02 {
                continue;
            }
            // Preserve the twin mossy cliff waterfall grottos at |x| >= 11, z ∈ 68..=73
            if x.abs() >= 11 && (68..=73).contains(&z) {
                continue;
            }
            let nx = f64::from(x) / 14.5;
            let nz = f64::from(z - 67) / 10.2;
            let r = (nx * nx + nz * nz).sqrt();

            // Tidy curbed green garden crescents strictly on the far West/East shoulders (|x| >= 11, z ∈ 62..=68)
            let is_garden_crescent = x.abs() >= 11 && (62..=68).contains(&z) && r < 0.90;
            let is_garden_curb =
                ((x.abs() == 10 && (62..=68).contains(&z)) || (x.abs() >= 11 && (z == 61 || z == 69)))
                    && r < 0.92;

            if is_garden_crescent {
                canvas.set(x, DECK_Y, z, grass);
            } else if is_garden_curb {
                canvas.set(x, DECK_Y, z, prism_dark);
            } else if r <= 0.97 {
                let on_x_ray = x.abs() <= 1;
                let on_z_ray = (z - 66).abs() <= 1;
                let mat = if r >= 0.89 {
                    prism_dark
                } else if (0.79..0.89).contains(&r) {
                    // Clean uniform Smooth Quartz outer promenade
                    quartz
                } else if (0.71..0.79).contains(&r) {
                    // Single crisp uniform 2-block Soft Pink Clay concentric sakura accent ring
                    if on_x_ray || on_z_ray {
                        gold
                    } else {
                        clay_pink
                    }
                } else if on_x_ray || on_z_ray {
                    // Clean 4-way cardinal Quartz & Gold ceremonial rays with symmetrical sea-lantern rhythm
                    let axis_dist = if on_x_ray { (z - 66).abs() } else { x.abs() };
                    if (x == 0 || z == 66) && axis_dist % 4 == 0 {
                        sea_lantern
                    } else if x == 0 || z == 66 {
                        quartz
                    } else {
                        gold
                    }
                } else {
                    // Serene uniform Polished Diorite inner plaza field
                    pol_diorite
                };
                canvas.set(x, DECK_Y, z, mat);
            }

            // Guarantee crisp open air across the entire 360-degree viewing courtyard
            for y in (DECK_Y + 1)..=(DECK_Y + 10) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }

    // 2. Warm Rear Uplight Channel along x ∈ [-4..=4], z = 71..=72, y = 64
    // Casts luminous pastel pink & gold glow upward behind the memorial pedestal from the rear terrace
    for x in -4i32..=4 {
        for z in 71i32..=72 {
            if z == 71 {
                canvas.set(x, DECK_Y - 1, z, sea_lantern);
                canvas.set(
                    x,
                    DECK_Y,
                    z,
                    if x.abs() % 2 == 0 { glass_pink } else { glass_yellow },
                );
            } else {
                canvas.set(x, DECK_Y, z, if x.abs() == 4 { sea_lantern } else { quartz });
            }
        }
    }

    // 3. Low carved marble perimeter balustrade & glowing lantern bollards around island rim
    for x in -15i32..=15 {
        for z in 57i32..=77 {
            let field = memorial_island_field(x, z);
            if !(0.01..=0.11).contains(&field) {
                continue;
            }
            // Keep North bridge entry (x ∈ -3..=3, z <= 59) and twin side waterfall grottos open
            if (x.abs() <= 3 && z <= 59) || (x.abs() >= 11 && (68..=73).contains(&z)) {
                continue;
            }
            let on_rim = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .any(|&(dx, dz)| memorial_island_field(x + dx, z + dz) <= 0.02);
            if !on_rim || !is_full_standable_solid(canvas.get(x, DECK_Y, z).block_id()) {
                continue;
            }

            let is_bollard = (x.abs() == 8 && z <= 60) || (x.abs() == 14 && z == 65);
            if is_bollard {
                canvas.set(x, DECK_Y + 1, z, quartz_ch);
                canvas.set(x, DECK_Y + 2, z, sea_lantern);
                canvas.set(x, DECK_Y + 3, z, quartz_slab);
            } else if (x + z).rem_euclid(3) == 0 {
                canvas.set(x, DECK_Y + 1, z, quartz_slab);
            } else {
                canvas.set(x, DECK_Y + 1, z, cobble_wall);
            }
        }
    }

    // 4. Two graceful windswept leaning Bonsai Sakura Trees framing West & East flanks (y = 65..=79)
    // Canopies stay strictly at |x| >= 11 so central memorial sightlines remain 100% open
    build_leaning_bonsai_sakura(canvas, -13, DECK_Y + 1, 65, 1601);
    build_leaning_bonsai_sakura(canvas, 13, DECK_Y + 1, 65, 1602);

    // 5. Courtyard Viewing Benches, Potted Blooms & Neutral Purple/Gold Memorial Banners
    for &sx in &[-1i32, 1] {
        // Quartz viewing benches facing the central pedestal
        canvas.set(
            sx * 9,
            DECK_Y + 1,
            63,
            stair(block::QUARTZ_STAIRS, if sx > 0 { Direction::East } else { Direction::West }, false),
        );
        canvas.set(
            sx * 9,
            DECK_Y + 1,
            64,
            stair(block::QUARTZ_STAIRS, if sx > 0 { Direction::East } else { Direction::West }, false),
        );

        // Decorative potted blooms on chiseled plinths flanking the front courtyard diagonals
        canvas.set(sx * 8, DECK_Y + 1, 61, quartz_ch);
        canvas.place_flower_pot(BlockPos::new(sx * 8, DECK_Y + 2, 61), "minecraft:red_flower", 2);

        // Neutral Purple & Gold diamond memorial banners (Base = 5 Purple, bo/mr = Gold)
        canvas.place_standing_banner(
            BlockPos::new(sx * 7, DECK_Y + 1, 59),
            rot_0_15_for_dir(Direction::North),
            10,
            &[("bo", 4), ("mr", 4)],
        );
    }

    // Harmonious pastel floral plantings (Allium, Pink Tulip & Oxeye Daisy ONLY!) in the curbed garden crescents
    for x in -14i32..=14 {
        for z in 62i32..=68 {
            if canvas.get(x, DECK_Y, z).block_id() != block::GRASS
                || !canvas.get(x, DECK_Y + 1, z).is_air()
            {
                continue;
            }
            let h = coord_hash(x, DECK_Y + 1, z, 1621);
            if h.is_multiple_of(2) {
                let flower = match (h / 2) % 3 {
                    0 => BlockState::new(block::RED_FLOWER, 2), // Allium (lilac)
                    1 => BlockState::new(block::RED_FLOWER, 7), // Pink Tulip
                    _ => BlockState::new(block::RED_FLOWER, 8), // Oxeye Daisy
                };
                canvas.set(x, DECK_Y + 1, z, flower);
            }
        }
    }
}

/// Builds a graceful windswept leaning Bonsai Sakura Tree (`height = 13..14`, crown `y = 77..=80`)
/// rooted at `(±13, 65, 65)` leaning outward into `|x| ∈ [11..=19]` with flared stair roots,
/// spreading angled branches, layered pink/white/magenta blossom clouds & hanging fairy lanterns!
fn build_leaning_bonsai_sakura(
    canvas: &mut MapCanvas,
    x: i32,
    base_y: i32,
    z: i32,
    seed: u32,
) {
    let trunk = BlockState::new(block::LOG2, 1); // Dark Oak Log
    let fence = BlockState::new(block::DARK_OAK_FENCE, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let wool_pink = BlockState::new(block::WOOL, 6);
    let wool_magenta = BlockState::new(block::WOOL, 2);
    let wool_white = BlockState::new(block::WOOL, 0);
    let clay_pink = BlockState::new(block::STAINED_HARDENED_CLAY, 6);
    let glass_pink = BlockState::new(block::STAINED_GLASS, 6);
    let pane_pink = BlockState::new(block::STAINED_GLASS_PANE, 6);

    let out_x = x.signum(); // Lean gracefully outward away from the central pedestal
    canvas.set(x, base_y - 1, z, BlockState::new(block::DIRT, 0));

    // Flared root buttresses hugging the base of the trunk
    for &(dx, dz, dir) in &[
        (1, 0, Direction::West),
        (-1, 0, Direction::East),
        (0, 1, Direction::North),
        (0, -1, Direction::South),
    ] {
        if !canvas.get(x + dx, base_y - 1, z + dz).is_air() {
            canvas.set(x + dx, base_y, z + dz, stair(block::DARK_OAK_STAIRS, dir, false));
        }
    }

    // Sweeping curved sturdy dark-oak trunk rising 12 blocks (y = 65..=76) while leaning outward
    let mut tx = x;
    let mut tz = z;
    for dy in 0i32..=11 {
        if dy == 3 || dy == 7 || dy == 10 {
            tx += out_x;
        }
        if dy == 6 {
            tz -= 1;
        }
        canvas.set(tx, base_y + dy, tz, trunk);
        if dy <= 4 {
            canvas.set(x, base_y + dy, z, trunk);
        }
    }

    let crown_y = base_y + 11; // y = 76
    // Four spreading angled boughs & billowing layered cherry-blossom clouds (peak y = 79..=80)
    let boughs = [
        (0, 2, 0, 2.9_f64),
        (out_x * 2, 1, 2, 2.7),
        (out_x * 2, 1, -2, 2.7),
        (-out_x, 2, 1, 2.3),
        (out_x * 3, 0, 0, 2.5),
        (0, 0, -3, 2.2),
    ];
    for &(bx, by, bz, cr) in &boughs {
        // Connect diagonal dark-oak branch logs from upper trunk fork out to cluster center
        for step in 1i32..=2 {
            let lx = tx + (bx * step) / 3;
            let ly = crown_y - 1 + (by * step) / 2;
            let lz = tz + (bz * step) / 3;
            if lx.abs() >= 11 {
                canvas.set(lx, ly, lz, trunk);
            }
        }
        let ir = cr.ceil() as i32;
        for dx in -ir..=ir {
            for dy in -1i32..=2 {
                for dz in -ir..=ir {
                    let wx = tx + bx + dx;
                    let wy = crown_y + by + dy;
                    let wz = tz + bz + dz;
                    // Strictly keep central monument viewing corridor (|x| <= 10) & z > 78 open!
                    if wx.abs() <= 10 || wz > 78 {
                        continue;
                    }
                    let d = (f64::from(dx * dx + dz * dz) + f64::from(dy * dy) * 1.45).sqrt();
                    if d > cr {
                        continue;
                    }
                    let h = coord_hash(wx, wy, wz, seed);
                    if d > cr - 0.5 && h.is_multiple_of(3) {
                        continue;
                    }
                    let petal = match h % 8 {
                        0 | 1 => glass_pink,
                        2 => wool_magenta,
                        3 => clay_pink,
                        4 => wool_white,
                        5 => pane_pink,
                        _ => wool_pink,
                    };
                    canvas.set_if_air(wx, wy, wz, petal);
                }
            }
        }
    }

    // Hanging fairy lanterns suspended beneath the sweeping outer blossom boughs
    for &(dx, dz) in &[(out_x * 2, 2), (out_x * 2, -2)] {
        let lx = tx + dx;
        let lz = tz + dz;
        if lx.abs() >= 11 {
            canvas.set(lx, crown_y - 1, lz, fence);
            canvas.set(lx, crown_y - 2, lz, fence);
            canvas.set(lx, crown_y - 3, lz, sea_lantern);
        }
    }
}

// ============================================================================
// 5. STEPPED OCTAGONAL MEMORIAL PEDESTAL (y = 65..=67, CENTERED AT (0, 67, 66))
// ============================================================================

fn build_monument_pedestal(canvas: &mut MapCanvas) {
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let quartz_ch = BlockState::new(block::QUARTZ_BLOCK, 1);
    let quartz_slab = BlockState::new(block::STONE_SLAB, 7);
    let prism_dark = BlockState::new(block::PRISMARINE, 2);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glass_pink = BlockState::new(block::STAINED_GLASS, 6);
    let cx = MEMORIAL_PEDESTAL_X; // 0
    let cz = MEMORIAL_PEDESTAL_Z; // 66

    // Tier 1 (y = 65): 9×9 chamfered octagonal marble base with 4-way stepped quartz stairs
    // (x ∈ [-4..=4], z ∈ [62..=70]) so players can ascend smoothly from any cardinal approach
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            let ax = dx.abs();
            let az = dz.abs();
            if ax + az > 6 {
                continue;
            }
            let mat = if dz == -4 {
                if dx == 0 {
                    quartz_slab
                } else if ax == 1 {
                    stair(block::QUARTZ_STAIRS, Direction::South, false)
                } else {
                    prism_dark
                }
            } else if dz == 4 {
                if ax <= 1 {
                    stair(block::QUARTZ_STAIRS, Direction::North, false)
                } else {
                    prism_dark
                }
            } else if dx == -4 {
                if az <= 1 {
                    stair(block::QUARTZ_STAIRS, Direction::East, false)
                } else {
                    prism_dark
                }
            } else if dx == 4 {
                if az <= 1 {
                    stair(block::QUARTZ_STAIRS, Direction::West, false)
                } else {
                    prism_dark
                }
            } else if ax == 3 && az == 3 {
                sea_lantern
            } else if (ax == 3 && az == 2) || (ax == 2 && az == 3) {
                quartz_ch
            } else {
                quartz
            };
            canvas.set(cx + dx, DECK_Y + 1, cz + dz, mat);
        }
    }

    // Tier 2 (y = 66): 7×7 stepped dark-prismarine & quartz-stair middle plinth with corner uplights
    for dx in -3i32..=3 {
        for dz in -3i32..=3 {
            let ax = dx.abs();
            let az = dz.abs();
            if ax + az > 4 {
                continue;
            }
            let mat = if dz == -3 {
                if dx == 0 {
                    gold
                } else {
                    stair(block::QUARTZ_STAIRS, Direction::South, false)
                }
            } else if dz == 3 {
                stair(block::QUARTZ_STAIRS, Direction::North, false)
            } else if dx == -3 {
                stair(block::QUARTZ_STAIRS, Direction::East, false)
            } else if dx == 3 {
                stair(block::QUARTZ_STAIRS, Direction::West, false)
            } else if ax == 2 && az == 2 {
                sea_lantern
            } else if ax == 2 || az == 2 {
                prism_dark
            } else {
                quartz
            };
            canvas.set(cx + dx, DECK_Y + 2, cz + dz, mat);
        }
    }

    // Tier 3 (y = 67): Refined 5×5 octagonal Quartz & Gold NPC stage centered on (0, 67, 66)
    // Solid top surface supports the `a05777` Player NPC squarely at (0.5, 68.0, 66.5)
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            let ax = dx.abs();
            let az = dz.abs();
            if ax + az > 3 {
                continue;
            }
            let mat = if (dx == 0 && dz == 0) || (ax == 2 && dz == 0) || (dx == 0 && az == 2) {
                gold
            } else if ax == 1 && az == 1 {
                quartz
            } else {
                quartz_ch
            };
            canvas.set(cx + dx, MEMORIAL_PEDESTAL_TOP_Y, cz + dz, mat);
        }
    }

    // Inscribed North Memorial Wall Sign Plaque mounted on the (0, 66, 63) gold front tablet
    canvas.place_wall_sign(
        BlockPos::new(cx, DECK_Y + 2, cz - 4),
        Direction::North,
        ["* a05777 *", "Aetheris Citadel", "BedWars Main Hub", "Founder Memorial"],
    );

    // Twin delicate glowing Crystal Lotus Braziers flanking the front approach at (±5, 65..=68, 61)
    for &sx in &[-1i32, 1] {
        let bx = cx + sx * 5;
        let bz = cz - 5; // 61
        canvas.set(bx, DECK_Y + 1, bz, quartz_ch);
        canvas.set(bx, DECK_Y + 2, bz, sea_lantern);
        canvas.set(bx, DECK_Y + 3, bz, glass_pink);
        canvas.set(bx, DECK_Y + 4, bz, quartz_slab);
    }
}

// ============================================================================
// 6. OPEN-SKY MARBLE CRESCENT COLONNADE BACKDROP (z = 74..=76, NO ROOF)
// ============================================================================

fn build_crescent_colonnade(canvas: &mut MapCanvas) {
    let quartz_ch = BlockState::new(block::QUARTZ_BLOCK, 1);
    let quartz_pil = BlockState::new(block::QUARTZ_BLOCK, 2);
    let quartz_slab = BlockState::new(block::STONE_SLAB, 7);
    let prism_dark = BlockState::new(block::PRISMARINE, 2);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);

    // Central carved floral plinth at (0, 65, 76) anchoring the open central crescent bay
    canvas.set(0, DECK_Y, 76, prism_dark);
    for y in (DECK_Y + 1)..=(DECK_Y + 12) {
        canvas.set(0, y, 76, BlockState::AIR);
    }
    canvas.set(0, DECK_Y + 1, 76, quartz_ch);
    canvas.place_flower_pot(BlockPos::new(0, DECK_Y + 2, 76), "minecraft:red_flower", 2);

    // Low curved marble viewing benches & parapet steps linking the crescent columns (y = 65)
    for &sx in &[-1i32, 1] {
        for &(ax, z, is_bench) in &[
            (1, 76, true),
            (2, 76, true),
            (4, 76, true),
            (5, 75, true),
            (7, 75, false),
            (8, 74, false),
        ] {
            let x = sx * ax;
            canvas.set(x, DECK_Y, z, prism_dark);
            for y in (DECK_Y + 1)..=(DECK_Y + 12) {
                canvas.set(x, y, z, BlockState::AIR);
            }
            let block = if is_bench {
                stair(block::QUARTZ_STAIRS, Direction::South, false)
            } else {
                quartz_slab
            };
            canvas.set(x, DECK_Y + 1, z, block);
        }
    }

    // Six slender fluted quartz columns with gilded collars & crystal lantern finials curving
    // cleanly along the southern island edge (r ≈ 9.5..11.4 from pedestal, strictly open sky)
    for &(ax, z, shaft_height) in &[(3, 76, 4i32), (6, 75, 3), (9, 74, 2)] {
        for &sx in &[-1i32, 1] {
            let px = sx * ax;
            canvas.set(px, DECK_Y, z, prism_dark);
            for y in (DECK_Y + 1)..=(DECK_Y + 14) {
                canvas.set(px, y, z, BlockState::AIR);
            }
            canvas.set(px, DECK_Y + 1, z, quartz_ch);
            for dy in 0..shaft_height {
                canvas.set(px, DECK_Y + 2 + dy, z, quartz_pil);
            }
            let cap_y = DECK_Y + 2 + shaft_height;
            canvas.set(px, cap_y, z, quartz_ch);
            canvas.set(px, cap_y + 1, z, gold);
            canvas.set(px, cap_y + 2, z, sea_lantern);
            canvas.set(px, cap_y + 3, z, quartz_slab);
        }
    }
}

// ============================================================================
// 7. OPEN-SKY NPC HEADROOM GUARANTEE (x ∈ [-4..=4], y = 68..=90, z ∈ [62..=70])
// ============================================================================

fn clear_npc_open_sky_volume(canvas: &mut MapCanvas) {
    let cx = MEMORIAL_PEDESTAL_X;
    let cz = MEMORIAL_PEDESTAL_Z;
    for x in (cx - 4)..=(cx + 4) {
        for y in (MEMORIAL_PEDESTAL_TOP_Y + 1)..=(MEMORIAL_PEDESTAL_TOP_Y + 23) {
            for z in (cz - 4)..=(cz + 4) {
                canvas.set(x, y, z, BlockState::AIR);
            }
        }
    }
}
