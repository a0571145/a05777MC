//! The 8 distinct 8-team original themed BedWars worlds (`Solo`, `Doubles`, and 8-team `Rush`):
//! 1. `sunspire` — Mediterranean sandstone & terracotta citadel (Paired Side-Rush + Rush)
//! 2. `jade_pagoda` — Misty East Asian curved-eave pagoda sanctuary (Octagonal Balanced)
//! 3. `frostfjord` — Nordic pine & packed-ice Viking harbor (Paired Side-Rush)
//! 4. `clockwork_foundry` — Steampunk brick-and-cogwheel skyworks (Ultra-Fast Rush + Rush)
//! 5. `coral_atoll` — Tropical prismarine & coral reef sanctuary (Octagonal Semi-Mid Ring)
//! 6. `sakura_shrine` — Spring cherry-blossom & vermilion torii shrine (Paired Side-Rush)
//! 7. `ember_caldera` — Basalt & obsidian volcanic crater with sealed magma (Vertical Mid)
//! 8. `windmill_vale` — Pastoral sky-meadows with 4 angled-sail windmills (Octagonal Balanced)

use super::primitives::{
    biome, build_cherry_tree, build_cogwheel_horizontal, build_cogwheel_vertical, build_dome,
    build_frame_arch, build_leafy_tree, build_pagoda_roof, build_palm_tree, build_pine_tree,
    build_pitched_roof, build_stone_lantern, build_sweeping_buttress, build_torii_gate,
    build_windmill_tower, dir_from_xz, ensure_column_foundation, octagonal_eight_team_frames,
    paired_cardinal_diamond_centers, paired_eight_team_frames, sculpt_framed_island,
    sculpt_round_island, stamp_generator_pad, stamp_team_essentials, support_base_foundations,
    LocalAxis, LocalDir, LocalFrame, MapCanvas, StrataPalette, TeamEssentialsLayout,
    OCTAGONAL_DIAMOND_CENTERS, OCTAGONAL_EMERALD_OFFSETS,
};
use super::{finalize_arena_world, BuiltArenaWorld};
use crate::block;
use a05777mc_types::{BlockPos, BlockState, Direction};

// ============================================================================
// 1. SUNSPIRE — Mediterranean Sandstone & Warm Terracotta Citadel (Paired + Rush)
// ============================================================================
pub fn build_sunspire() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::DESERT);

    let sand = BlockState::new(block::SAND, 0);
    let sandstone = BlockState::new(block::SANDSTONE, 0);
    let chiseled_ss = BlockState::new(block::SANDSTONE, 1);
    let smooth_ss = BlockState::new(block::SANDSTONE, 2);
    let red_ss = BlockState::new(block::RED_SANDSTONE, 0);
    let smooth_rss = BlockState::new(block::RED_SANDSTONE, 2);
    let ss_slab = BlockState::new(block::STONE_SLAB, 1);
    let clay_orange = BlockState::new(block::STAINED_HARDENED_CLAY, 1);
    let clay_yellow = BlockState::new(block::STAINED_HARDENED_CLAY, 4);
    let clay_white = BlockState::new(block::STAINED_HARDENED_CLAY, 0);
    let hard_clay = BlockState::new(block::HARDENED_CLAY, 0);
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let beacon = BlockState::new(block::BEACON, 0);
    let glass_yellow = BlockState::new(block::STAINED_GLASS, 4);
    let glass_orange = BlockState::new(block::STAINED_GLASS, 1);
    let birch_fence = BlockState::new(block::BIRCH_FENCE, 0);
    let birch_planks = BlockState::new(block::PLANKS, 2);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: sandstone,
        deep_primary: smooth_ss,
        deep_secondary: red_ss,
        accent: hard_clay,
        tip: Some(clay_orange),
    };

    // --- Mid Island: Mediterranean Sun-Clocktower Plaza (r = 18.5) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 18.5, 18.5, 12, 101, strata, |dx, dz, r| {
        if r > 0.90 {
            red_ss
        } else if dx.abs() <= 2 || dz.abs() <= 2 {
            if (dx + dz).rem_euclid(4) == 0 {
                chiseled_ss
            } else {
                smooth_ss
            }
        } else if (dx.abs() + dz.abs()) % 5 == 0 {
            clay_orange
        } else if r < 0.45 {
            clay_white
        } else {
            sandstone
        }
    });

    // 4 Arched Colonnade Portals around Mid
    for dir in [Direction::North, Direction::East, Direction::South, Direction::West] {
        let f = LocalFrame::new(0, DECK_Y, 0, dir);
        build_frame_arch(&mut canvas, &f, 14, 1, 3, 5, chiseled_ss, smooth_rss, block::SANDSTONE_STAIRS);
        f.set(&mut canvas, 14, 7, 0, glow);
        f.set(&mut canvas, 14, 8, 0, ss_slab);
        for &s in &[-5, 5] {
            for dy in 1i32..=3 {
                f.set(&mut canvas, 14, dy, s, smooth_ss);
            }
            f.set(&mut canvas, 14, 4, s, gold);
            f.set(&mut canvas, 14, 5, s, glass_yellow);
        }
    }

    // Grand Gilded Sun-Clocktower Spire at (0, DECK_Y, 0) rising +22 blocks!
    // Ground-level open 4-way passage illuminated by central floor glowstone sunburst; upper shaft solid-core.
    canvas.set(0, DECK_Y, 0, glow);
    for &(gx, gz) in &[(2, 2), (-2, 2), (2, -2), (-2, -2)] {
        canvas.set(gx, DECK_Y, gz, glow);
    }
    for dy in 1i32..=14 {
        let r: i32 = if dy <= 4 { 4 } else if dy <= 11 { 3 } else { 2 };
        for dx in -r..=r {
            for dz in -r..=r {
                let on_edge = dx.abs() == r || dz.abs() == r;
                if dy <= 4 && !on_edge {
                    // Ceiling at dy=4 closes ground chamber cleanly with glowstone chandelier
                    if dy == 4 {
                        canvas.set(dx, DECK_Y + dy, dz, if dx == 0 && dz == 0 { glow } else { smooth_ss });
                    }
                    continue;
                }
                if dy <= 3 && (dx.abs() <= 1 || dz.abs() <= 1) {
                    continue; // open 4-way ground walkway
                }
                // Fill upper tower core solidly so zero dark hollow cavities exist
                if !on_edge {
                    canvas.set(dx, DECK_Y + dy, dz, smooth_ss);
                    continue;
                }
                let is_corner = dx.abs() == r && dz.abs() == r;
                let mat = if is_corner {
                    if dy % 3 == 0 { gold } else { smooth_rss }
                } else if dy == 9 && (dx == 0 || dz == 0) {
                    gold
                } else if (8..=10).contains(&dy) && (dx.abs() <= 1 || dz.abs() <= 1) {
                    quartz
                } else if dy == 6 || dy == 12 {
                    clay_orange
                } else {
                    smooth_ss
                };
                canvas.set(dx, DECK_Y + dy, dz, mat);
            }
        }
    }
    for &(dx, dz) in &[(3, 0), (-3, 0), (0, 3), (0, -3)] {
        canvas.set(dx, DECK_Y + 9, dz, glow);
    }
    for dx in -3i32..=3 {
        for dz in -3i32..=3 {
            if dx.abs() == 3 || dz.abs() == 3 {
                canvas.set(dx, DECK_Y + 14, dz, glass_orange);
            }
        }
    }
    build_dome(&mut canvas, 0, DECK_Y + 15, 0, 2.8, 4.0, clay_yellow, gold, glow);
    canvas.set(0, DECK_Y + 15, 0, smooth_ss);
    canvas.set(0, DECK_Y + 16, 0, glow);
    canvas.set(0, DECK_Y + 20, 0, gold);
    canvas.set(0, DECK_Y + 21, 0, glass_yellow);
    canvas.set(0, DECK_Y + 22, 0, beacon);

    // 4 Emerald Generators at (±10, DECK_Y, ±10)
    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in [(10, -10), (10, 10), (-10, 10), (-10, -10)] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, smooth_ss));
        let ox = ex + ex.signum() * 3;
        let oz = ez + ez.signum() * 3;
        ensure_column_foundation(&mut canvas, ox, DECK_Y, oz, smooth_ss, strata, 3);
        build_stone_lantern(&mut canvas, ox, DECK_Y + 1, oz, birch_fence, glow, ss_slab);
    }

    // --- 4 Cardinal Oasis Palm Diamond Islands at (0, ±48), (±48, 0) (Dia<->Mid = 26, 0.00 spread!) ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in paired_cardinal_diamond_centers(48).iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 4.8, 4.8, 9, 200 + idx as u32, strata, |lx, lz, r| {
            if r > 0.82 {
                sandstone
            } else if (lx.abs() + lz.abs()) % 3 == 0 {
                smooth_ss
            } else {
                sand
            }
        });
        let inward = dir_from_xz(-dx.signum(), -dz.signum());
        let df = LocalFrame::new(dx, dy_isl, dz, inward);
        // Safe 1-block oasis tide pools strictly enclosed inside sandstone rims!
        for &s in &[-2, 2] {
            let wp = df.pos(1, 0, s);
            for (ox, oz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                ensure_column_foundation(&mut canvas, wp.x + ox, dy_isl, wp.z + oz, sandstone, strata, 3);
            }
            canvas.place_safe_water(wp.x, dy_isl, wp.z, sandstone);
        }
        // Symmetric twin curved desert palms on outer flanks framing a golden sun-arch!
        for &s in &[-3, 3] {
            let pp = df.pos(-2, 1, s);
            ensure_column_foundation(&mut canvas, pp.x, dy_isl, pp.z, sandstone, strata, 3);
            let lean_dir = df.world_dir(if s < 0 { LocalDir::Right } else { LocalDir::Left });
            let (lx, _, lz) = lean_dir.offset();
            build_palm_tree(&mut canvas, pp.x, pp.y, pp.z, 5, lx, lz);
        }
        // Low golden oasis sun-arch behind diamond pad
        df.set(&mut canvas, -3, 1, -1, chiseled_ss);
        df.set(&mut canvas, -3, 2, -1, smooth_rss);
        df.set(&mut canvas, -3, 3, -1, smooth_ss);
        df.set(&mut canvas, -3, 1, 1, chiseled_ss);
        df.set(&mut canvas, -3, 2, 1, smooth_rss);
        df.set(&mut canvas, -3, 3, 1, smooth_ss);
        df.set(&mut canvas, -3, 4, -1, gold);
        df.set(&mut canvas, -3, 4, 0, glow);
        df.set(&mut canvas, -3, 4, 1, gold);
        df.set(&mut canvas, -3, 5, 0, ss_slab);
        support_base_foundations(&mut canvas, &df, -4, 4, -4, 4, sandstone, strata);
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, clay_yellow));
    }

    // --- 8 Paired Side-Rush Mediterranean Villa Bases (R=64, P=30, Rush-ready front_margin = 2!) ---
    let mut teams = Vec::with_capacity(8);
    for (idx, (color, frame)) in paired_eight_team_frames(DECK_Y, 64, 30).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);
        let team_glass = BlockState::new(block::STAINED_GLASS, wm);

        // Unique 2D Deck: Sunlit Villa Terrace with semicircular curved front prow (f = -9..=9)
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -9,
            9,
            -7,
            7,
            10,
            300 + idx as u32,
            strata,
            |f, s| {
                if f <= 4 {
                    !(f == -9 && s.abs() == 7)
                } else if f <= 6 {
                    s.abs() <= 6
                } else if f <= 8 {
                    s.abs() <= 5
                } else {
                    s.abs() <= 4
                }
            },
            |f, s| {
                if f == 9 || f == -9 || s.abs() == 7 {
                    red_ss
                } else if s.abs() <= 1 && f >= -2 {
                    smooth_ss
                } else if (f + s).rem_euclid(4) == 0 {
                    clay_white
                } else {
                    sandstone
                }
            },
        );

        // Unique 3D Architecture: Mediterranean Arched Sun-Loggia + Flat Pergola Trellis + Offset Bell Turret!
        // Rear arched colonnade loggia wall (f = -9, s = -6..+3, dy = 1..=5) — NO generic pitched roof!
        for dy in 1i32..=5 {
            for s in -6i32..=3 {
                let mat = if s == -6 || s == -2 || s == 3 {
                    chiseled_ss
                } else if dy == 1 {
                    smooth_rss
                } else if dy == 5 {
                    clay_orange
                } else if (2..=4).contains(&dy) && (s == -4 || s == 0 || s == 1) {
                    team_glass
                } else {
                    clay_white
                };
                frame.set(&mut canvas, -9, dy, s, mat);
            }
        }
        // Open sunlit timber & sandstone pergola trellis beams extending forward (f = -8..-5, s = -6..+3, dy = 5)
        for &s in &[-6, -2, 3] {
            for dy in 1i32..=4 {
                frame.set(&mut canvas, -5, dy, s, smooth_ss);
            }
        }
        for f_pos in -8i32..=-5 {
            for s in -6i32..=3 {
                if f_pos == -5 || f_pos == -7 || s == -6 || s == -2 || s == 3 {
                    let mat = if f_pos == -7 && s == 0 {
                        glow
                    } else if f_pos == -5 {
                        team_clay
                    } else {
                        birch_planks
                    };
                    frame.set(&mut canvas, f_pos, 5, s, mat);
                }
            }
        }
        // Flat Mediterranean cornice parapet along front of pergola (dy = 6)
        for s in -6i32..=3 {
            if s.rem_euclid(2) == 0 {
                frame.set(&mut canvas, -5, 6, s, ss_slab);
            }
        }

        // Iconic Offset Sun-Bell Turret on Right Rear corner (f = -9..-6, s = +4..+7, dy = 1..=13)!
        for dy in 1i32..=7 {
            for f_pos in -9i32..=-6 {
                for s in 4i32..=7 {
                    let on_edge = f_pos == -9 || f_pos == -6 || s == 4 || s == 7;
                    if !on_edge {
                        frame.set(&mut canvas, f_pos, dy, s, smooth_ss);
                        continue;
                    }
                    let is_corner = (f_pos == -9 || f_pos == -6) && (s == 4 || s == 7);
                    let mat = if is_corner {
                        smooth_rss
                    } else if dy == 4 {
                        team_clay
                    } else if dy == 7 {
                        gold
                    } else {
                        smooth_ss
                    };
                    frame.set(&mut canvas, f_pos, dy, s, mat);
                }
            }
        }
        // Open golden sun-belfry on turret (dy = 8..=10) + cupola finial (dy = 11..=13)
        for dy in 8i32..=10 {
            for &(fp, sp) in &[(-9, 4), (-9, 7), (-6, 4), (-6, 7)] {
                frame.set(&mut canvas, fp, dy, sp, if dy == 10 { gold } else { chiseled_ss });
            }
        }
        for f_pos in -9i32..=-6 {
            for s in 4i32..=7 {
                frame.set(&mut canvas, f_pos, 11, s, clay_orange);
            }
        }
        for f_pos in -8i32..=-7 {
            for s in 5i32..=6 {
                frame.set(&mut canvas, f_pos, 12, s, gold);
            }
        }
        frame.set(&mut canvas, -7, 9, 5, glow);
        frame.set(&mut canvas, -7, 13, 5, glass_yellow);

        // Stepped Left Terracotta Garden Balustrade & Potted Cacti + Wall Sign!
        for f_pos in -8i32..=1 {
            frame.set(&mut canvas, f_pos, 1, -7, if f_pos % 2 == 0 { chiseled_ss } else { smooth_ss });
            if f_pos % 3 == 0 {
                frame.set(&mut canvas, f_pos, 2, -7, ss_slab);
            }
        }
        frame.set(&mut canvas, -1, 1, -6, birch_planks);
        frame.place_flower_pot(&mut canvas, -1, 2, -6, "minecraft:cactus", 0);
        frame.set(&mut canvas, -1, 1, 6, birch_planks);
        frame.place_flower_pot(&mut canvas, -1, 2, 6, "minecraft:cactus", 0);
        frame.place_wall_sign(
            &mut canvas,
            -8,
            2,
            0,
            LocalDir::Forward,
            ["SUNSPIRE VILLA", "Solar Citadel", "a05777MC", ""],
        );
        // Front prow lantern sconces well outside Rush Layer-3 wrap (f = 6, s = ±5)
        for &s in &[-5, 5] {
            frame.set(&mut canvas, 6, 1, s, chiseled_ss);
            frame.set(&mut canvas, 6, 2, s, birch_fence);
            frame.set(&mut canvas, 6, 3, s, glow);
            frame.set(&mut canvas, 6, 4, s, ss_slab);
        }

        support_base_foundations(&mut canvas, &frame, -9, 9, -7, 7, sandstone, strata);
        teams.push(stamp_team_essentials(
            &mut canvas,
            &frame,
            color,
            TeamEssentialsLayout::RUSH_RECT,
            smooth_ss,
            glow,
        ));
    }

    finalize_arena_world(
        "sunspire",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        4, // yellow glass
        1, // orange accent
        smooth_ss,
        true,
        8.5,
        18.5,
        4.8,
    )
}

// ============================================================================
// 2. JADE PAGODA — Misty East Asian Curved-Eave Sanctuary (Octagonal Balanced)
// ============================================================================
pub fn build_jade_pagoda() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::FOREST);

    let grass = BlockState::new(block::GRASS, 0);
    let dirt = BlockState::new(block::DIRT, 0);
    let stone = BlockState::new(block::STONE, 0);
    let mossy = BlockState::new(block::MOSSY_COBBLESTONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let sb_slab = BlockState::new(block::STONE_SLAB, 5);
    let dark_oak = BlockState::new(block::PLANKS, 5);
    let dark_fence = BlockState::new(block::DARK_OAK_FENCE, 0);
    let dark_slab = BlockState::new(block::WOODEN_SLAB, 5);
    let spruce_log = BlockState::new(block::LOG, 1);
    let prism_rough = BlockState::new(block::PRISMARINE, 0);
    let prism_brick = BlockState::new(block::PRISMARINE, 1);
    let prism_dark = BlockState::new(block::PRISMARINE, 2);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let clay_red = BlockState::new(block::STAINED_HARDENED_CLAY, 14);
    let clay_white = BlockState::new(block::STAINED_HARDENED_CLAY, 0);
    let clay_green = BlockState::new(block::STAINED_HARDENED_CLAY, 13);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let glass_red = BlockState::new(block::STAINED_GLASS, 14);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: dirt,
        deep_primary: stone,
        deep_secondary: mossy,
        accent: prism_dark,
        tip: Some(cobble_wall),
    };

    // --- Mid Island: Elevated Jade Terrace + Grand 3-Tier Jade Pagoda (+24) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 18.0, 18.0, 13, 102, strata, |dx, dz, r| {
        if r > 0.90 {
            stone_brick
        } else if r > 0.72 {
            if (dx + dz).rem_euclid(5) == 0 {
                prism_brick
            } else {
                grass
            }
        } else if (dx.abs() + dz.abs()) % 6 == 0 {
            prism_rough
        } else {
            stone_brick
        }
    });

    // Elevated central jade terrace at DECK_Y + 2 (radius 10.0) with bright floor sea-lantern mosaic!
    for dx in -10i32..=10 {
        for dz in -10i32..=10 {
            let r = f64::from(dx * dx + dz * dz).sqrt();
            if r <= 10.0 {
                let mat = if (dx == 0 && dz == 0)
                    || (dx.abs() == 2 && dz.abs() == 2)
                    || (dx.abs() == 5 && dz == 0)
                    || (dz.abs() == 5 && dx == 0)
                {
                    sea_lantern
                } else if r > 9.0 {
                    prism_dark
                } else if (dx + dz).rem_euclid(4) == 0 {
                    prism_brick
                } else {
                    stone_brick
                };
                canvas.set(dx, DECK_Y + 1, dz, stone_brick);
                canvas.set(dx, DECK_Y + 2, dz, mat);
            }
        }
    }
    for dir in [Direction::North, Direction::East, Direction::South, Direction::West] {
        let f = LocalFrame::new(0, DECK_Y, 0, dir);
        for s in -2i32..=2 {
            f.set_stair(&mut canvas, 11, 1, s, block::STONE_BRICK_STAIRS, LocalDir::Back, false);
            f.set(&mut canvas, 10, 1, s, stone_brick);
            f.set_stair(&mut canvas, 10, 2, s, block::STONE_BRICK_STAIRS, LocalDir::Back, false);
        }
        let lp1 = f.pos(15, 1, -3);
        let lp2 = f.pos(15, 1, 3);
        ensure_column_foundation(&mut canvas, lp1.x, DECK_Y, lp1.z, stone_brick, strata, 3);
        ensure_column_foundation(&mut canvas, lp2.x, DECK_Y, lp2.z, stone_brick, strata, 3);
        build_stone_lantern(&mut canvas, lp1.x, DECK_Y + 1, lp1.z, cobble_wall, sea_lantern, sb_slab);
        build_stone_lantern(&mut canvas, lp2.x, DECK_Y + 1, lp2.z, cobble_wall, sea_lantern, sb_slab);
    }

    // Grand 3-Tier Jade Pagoda at (0, DECK_Y + 2, 0) with wide walkable dark-oak L-staircase!
    // Tier 1 (dy = 3..=7): 9x9 pillars with wide 5-block open doorways on all 4 sides
    for dy in 3i32..=7 {
        for &x in &[-4, 4] {
            for &z in &[-4, 4] {
                canvas.set(x, DECK_Y + dy, z, clay_red);
            }
        }
        for &p in &[-4, 4] {
            for c in -3i32..=3 {
                if dy == 7 || c.abs() == 3 {
                    canvas.set(p, DECK_Y + dy, c, if dy == 7 { dark_oak } else { clay_white });
                    canvas.set(c, DECK_Y + dy, p, if dy == 7 { dark_oak } else { clay_white });
                }
            }
        }
    }
    // Walkable 2nd-story floor & wrap-around balcony at DECK_Y + 8 (completely sealed, zero holes!)
    for dx in -5i32..=5 {
        for dz in -5i32..=5 {
            if dx.abs() <= 4 && dz.abs() <= 4 {
                let mat = if dx.abs() == 2 && dz.abs() == 2 {
                    sea_lantern
                } else {
                    dark_oak
                };
                canvas.set(dx, DECK_Y + 8, dz, mat);
            } else if dx.abs() == 5 || dz.abs() == 5 {
                canvas.set(dx, DECK_Y + 8, dz, prism_brick);
                canvas.set(dx, DECK_Y + 9, dz, dark_fence);
            }
        }
    }
    // Tier 1 curved roof eaves (ONLY outer perimeter at dy=8..=9 — zero trapped interior roof peaks!)
    build_pagoda_roof(&mut canvas, 0, DECK_Y + 8, 0, 7, block::DARK_OAK_STAIRS, prism_brick, dark_slab, sea_lantern);
    // Cleanly clear 2nd-story interior & balcony above DECK_Y + 8 (removing upper pagoda-roof cone inside Tier 2!)
    for dx in -5i32..=5 {
        for dz in -5i32..=5 {
            if dx.abs() == 5 || dz.abs() == 5 {
                canvas.set(dx, DECK_Y + 9, dz, dark_fence);
                for dy in 10i32..=15 {
                    canvas.set(dx, DECK_Y + dy, dz, BlockState::AIR);
                }
            } else {
                for dy in 9i32..=15 {
                    canvas.set(dx, DECK_Y + dy, dz, BlockState::AIR);
                }
            }
        }
    }
    // Real Walkable 2-Wide Dark-Oak Staircase climbing smoothly from DECK_Y+3 up to DECK_Y+8 balcony!
    // Ascends East from x=-3..=2 along z=-1..=0 directly into the wide 3-block Tier-2 East doorway!
    let east_stair = BlockState::new(block::DARK_OAK_STAIRS, 0);
    for step in 0i32..6 {
        let sx = -3 + step;
        let sy = DECK_Y + 3 + step;
        for sz in -1i32..=0 {
            canvas.set(sx, sy, sz, east_stair);
            if step >= 1 {
                canvas.set(sx, sy - 1, sz, dark_oak);
            }
            for clr in 1i32..=3 {
                canvas.set(sx, sy + clr, sz, BlockState::AIR);
            }
        }
    }
    // Keep top landing at x=3, z=-1..=0 solid floor at DECK_Y+8 and clear above!
    for sz in -1i32..=0 {
        canvas.set(3, DECK_Y + 8, sz, dark_oak);
        for clr in 1i32..=3 {
            canvas.set(3, DECK_Y + 8 + clr, sz, BlockState::AIR);
        }
    }

    // Tier 2 (dy = 9..=14): 7x7 bright open sanctuary chamber with wide 3-block balcony doorways & glowing lantern ceiling!
    for dy in 9i32..=14 {
        for dx in -3i32..=3 {
            for dz in -3i32..=3 {
                if dx.abs() == 3 || dz.abs() == 3 {
                    if dy <= 11 && (dx.abs() <= 1 || dz.abs() <= 1) {
                        continue; // wide 3-block balcony doorways on all 4 sides
                    }
                    let mat = if dx.abs() == 3 && dz.abs() == 3 {
                        clay_red
                    } else if dy == 12 && (dx.abs() <= 1 || dz.abs() <= 1) {
                        glass_red
                    } else {
                        clay_white
                    };
                    canvas.set(dx, DECK_Y + dy, dz, mat);
                }
            }
        }
    }
    // Sealed lit Tier 2 ceiling at DECK_Y + 14
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            canvas.set(
                dx,
                DECK_Y + 14,
                dz,
                if dx == 0 && dz == 0 { sea_lantern } else { dark_oak },
            );
        }
    }
    build_pagoda_roof(&mut canvas, 0, DECK_Y + 15, 0, 5, block::DARK_OAK_STAIRS, prism_brick, dark_slab, gold);
    // Solid-core Tier 3 decorative pagoda spire (dy = 16..=20) — zero trapped dark cavities or floating roof peaks!
    for dy in 16i32..=20 {
        for dx in -2i32..=2 {
            for dz in -2i32..=2 {
                let on_edge = dx.abs() == 2 || dz.abs() == 2;
                let mat = if !on_edge {
                    prism_dark
                } else if dx.abs() == 2 && dz.abs() == 2 {
                    clay_red
                } else {
                    prism_dark
                };
                canvas.set(dx, DECK_Y + dy, dz, mat);
            }
        }
    }
    build_pagoda_roof(&mut canvas, 0, DECK_Y + 21, 0, 3, block::DARK_OAK_STAIRS, prism_brick, dark_slab, gold);
    // Fill tiny core under top finial solid
    canvas.set(0, DECK_Y + 22, 0, prism_brick);
    canvas.set(0, DECK_Y + 23, 0, prism_brick);
    canvas.set(0, DECK_Y + 24, 0, gold);

    // 4 Balanced Octagonal Emerald Generators at OCTAGONAL_EMERALD_OFFSETS
    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in OCTAGONAL_EMERALD_OFFSETS {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, prism_brick));
    }

    // Lush birch groves on Mid outer ring
    for (tx, tz) in [(13, -7), (-7, -13), (-13, 7), (7, 13)] {
        ensure_column_foundation(&mut canvas, tx, DECK_Y, tz, grass, strata, 3);
        build_leafy_tree(&mut canvas, tx, DECK_Y + 1, tz, 5, 2, (tx * 31 + tz) as u32);
    }

    // --- 4 Balanced Inner-Flank Diamond Shrines at OCTAGONAL_DIAMOND_CENTERS ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in OCTAGONAL_DIAMOND_CENTERS.iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 4.8, 4.8, 9, 210 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                stone_brick
            } else if (lx + lz).rem_euclid(3) == 0 {
                prism_rough
            } else {
                grass
            }
        });
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, prism_brick));
        for &(ox, oz) in &[(3, 3), (-3, 3), (3, -3), (-3, -3)] {
            ensure_column_foundation(&mut canvas, dx + ox, dy_isl, dz + oz, stone_brick, strata, 3);
            for h in 1i32..=4 {
                canvas.set(dx + ox, dy_isl + h, dz + oz, if h == 4 { sea_lantern } else { clay_red });
            }
        }
        build_pagoda_roof(&mut canvas, dx, dy_isl + 5, dz, 4, block::DARK_OAK_STAIRS, prism_brick, dark_slab, gold);
        // Solid lit cap inside mini-pagoda roof so zero dark cavities exist
        for lx in -2i32..=2 {
            for lz in -2i32..=2 {
                canvas.set(dx + lx, dy_isl + 6, dz + lz, if lx == 0 && lz == 0 { sea_lantern } else { prism_brick });
            }
        }
        canvas.set(dx, dy_isl + 7, dz, prism_brick);
    }

    // --- 8 Octagonal Circular Sanctuary Bases (R_card=68, R_diag=48 -> chunk-border beds 64->63!) ---
    let mut teams = Vec::with_capacity(8);
    for (idx, (color, frame)) in octagonal_eight_team_frames(DECK_Y).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);

        sculpt_round_island(&mut canvas, frame.ox, DECK_Y, frame.oz, 8.8, 8.8, 11, 310 + idx as u32, strata, |lx, lz, r| {
            if r > 0.88 {
                stone_brick
            } else if r > 0.65 && (lx + lz).rem_euclid(3) == 0 {
                grass
            } else if (lx * lz).rem_euclid(5) == 0 {
                prism_rough
            } else {
                stone_brick
            }
        });

        // Curved-eave East Asian pavilion behind spawn (f = -8..-5)
        for &s in &[-4, 4] {
            for dy in 1i32..=5 {
                frame.set(&mut canvas, -5, dy, s, clay_red);
                frame.set(&mut canvas, -8, dy, s, clay_red);
            }
        }
        for s in -3i32..=3 {
            for dy in 1i32..=4 {
                let mat = if dy == 1 {
                    stone_brick
                } else if dy == 3 && s.abs() <= 1 {
                    glass_red
                } else {
                    clay_white
                };
                frame.set(&mut canvas, -8, dy, s, mat);
            }
        }
        let roof_c = frame.pos(-6, 6, 0);
        build_pagoda_roof(&mut canvas, roof_c.x, roof_c.y, roof_c.z, 5, block::DARK_OAK_STAIRS, prism_brick, dark_slab, gold);
        // Solid lit attic cap inside pavilion roof so zero dark cavities exist
        for fp in -8i32..=-4 {
            for sp in -2i32..=2 {
                frame.set(&mut canvas, fp, 6, sp, if fp == -6 && sp == 0 { sea_lantern } else { dark_oak });
            }
        }
        for fp in -7i32..=-5 {
            for sp in -1i32..=1 {
                frame.set(&mut canvas, fp, 7, sp, prism_brick);
            }
        }

        // Bamboo-style decorative green-clay & spruce groves + potted orchids flanking courtyard
        for &s in &[-6, 6] {
            for dy in 1i32..=4 {
                frame.set(&mut canvas, -1, dy, s, if dy == 4 { sea_lantern } else { clay_green });
            }
            frame.set(&mut canvas, 2, 1, s, spruce_log);
            frame.place_flower_pot(&mut canvas, 2, 2, s, "minecraft:red_flower", 1);
            frame.set(&mut canvas, -2, 1, s, team_clay);
            frame.set(&mut canvas, -2, 2, s, dark_fence);
        }

        support_base_foundations(&mut canvas, &frame, -9, 9, -9, 9, stone_brick, strata);
        teams.push(stamp_team_essentials(
            &mut canvas,
            &frame,
            color,
            TeamEssentialsLayout::OCTAGONAL_ROUND,
            stone_brick,
            sea_lantern,
        ));
    }

    finalize_arena_world(
        "jade_pagoda",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        13, // green glass
        9,  // cyan accent
        prism_brick,
        false,
        8.8,
        18.0,
        4.8,
    )
}

// ============================================================================
// 3. FROSTFJORD — Nordic Pine & Packed-Ice Viking Harbor (Paired Side-Rush)
// ============================================================================
pub fn build_frostfjord() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::ICE_PLAINS);

    let snow = BlockState::new(block::SNOW_BLOCK, 0);
    let packed_ice = BlockState::new(block::PACKED_ICE, 0);
    let ice = BlockState::new(block::ICE, 0);
    let stone = BlockState::new(block::STONE, 0);
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let spruce_log = BlockState::new(block::LOG, 1);
    let spruce_planks = BlockState::new(block::PLANKS, 1);
    let spruce_slab = BlockState::new(block::WOODEN_SLAB, 1);
    let spruce_fence = BlockState::new(block::SPRUCE_FENCE, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let glass_lb = BlockState::new(block::STAINED_GLASS, 3);
    let glass_white = BlockState::new(block::STAINED_GLASS, 0);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: packed_ice,
        deep_primary: stone,
        deep_secondary: cobble,
        accent: packed_ice,
        tip: Some(glass_lb),
    };

    // --- Mid Island: Frozen Harbor Lake + Viking Timber Watchtower (+22) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 18.5, 18.5, 13, 103, strata, |dx, dz, r| {
        if r > 0.88 {
            spruce_planks
        } else if r > 0.65 {
            if (dx + dz).rem_euclid(4) == 0 {
                stone_brick
            } else {
                snow
            }
        } else if r > 0.32 {
            if (dx.abs() + dz.abs()) % 4 == 0 {
                ice
            } else {
                packed_ice
            }
        } else {
            stone_brick
        }
    });
    for dx in -12i32..=12 {
        for dz in -12i32..=12 {
            if canvas.get(dx, DECK_Y, dz) == ice {
                canvas.set(dx, DECK_Y - 1, dz, sea_lantern);
            }
        }
    }

    // Tall Viking Timber & Stone Watchtower at (0, DECK_Y, 0) rising +22 blocks!
    // Lit open 4-way ground harbor arch + solid-core upper watchtower shaft (zero dark cavities!).
    canvas.set(0, DECK_Y, 0, sea_lantern);
    for dy in 1i32..=14 {
        let r: i32 = if dy <= 4 { 4 } else { 3 };
        for dx in -r..=r {
            for dz in -r..=r {
                let on_edge = dx.abs() == r || dz.abs() == r;
                if dy <= 4 && !on_edge {
                    if dy == 4 {
                        canvas.set(dx, DECK_Y + dy, dz, if dx == 0 && dz == 0 { sea_lantern } else { spruce_planks });
                    }
                    continue;
                }
                if dy <= 3 && (dx.abs() <= 1 || dz.abs() <= 1) {
                    continue;
                }
                if !on_edge {
                    canvas.set(dx, DECK_Y + dy, dz, stone_brick);
                    continue;
                }
                let is_corner = dx.abs() == r && dz.abs() == r;
                let mat = if is_corner {
                    spruce_log
                } else if dy == 5 || dy == 11 {
                    spruce_planks
                } else if dy == 8 && (dx == 0 || dz == 0) {
                    iron_bars
                } else if dy == 14 {
                    cobble
                } else {
                    stone_brick
                };
                canvas.set(dx, DECK_Y + dy, dz, mat);
            }
        }
    }
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            if dx.abs() == 4 || dz.abs() == 4 {
                canvas.set(dx, DECK_Y + 15, dz, spruce_planks);
                if (dx + dz).rem_euclid(2) == 0 {
                    canvas.set(dx, DECK_Y + 16, dz, cobble_wall);
                }
            } else {
                canvas.set(dx, DECK_Y + 15, dz, spruce_planks);
            }
        }
    }
    let watch_frame = LocalFrame::new(0, DECK_Y, 0, Direction::South);
    build_pitched_roof(
        &mut canvas,
        &watch_frame,
        -4,
        4,
        -4,
        4,
        16,
        block::SPRUCE_STAIRS,
        spruce_planks,
        snow,
        false,
    );
    // Solid fill under roof ridge so zero hollow attic cavity exists; ice-crystal finial (NO snow on sea_lantern!)
    for dy in 16i32..=19 {
        let span = (19 - dy).max(0);
        for dx in -span..=span {
            for dz in -3i32..=3 {
                canvas.set_if_air(dx, DECK_Y + dy, dz, spruce_planks);
            }
        }
    }
    canvas.set(0, DECK_Y + 21, 0, sea_lantern);
    canvas.set(0, DECK_Y + 22, 0, glass_lb);

    let mut emerald_gens = Vec::with_capacity(4);
    for (idx, &(ex, ez)) in [(10, -10), (10, 10), (-10, 10), (-10, -10)].iter().enumerate() {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, packed_ice));
        let px = if idx % 2 == 0 { ex + 4 } else { ex - 4 };
        let pz = ez;
        if f64::from(px * px + pz * pz).sqrt() <= 16.5 {
            ensure_column_foundation(&mut canvas, px, DECK_Y, pz, snow, strata, 3);
            build_pine_tree(&mut canvas, px, DECK_Y + 1, pz, 6, true);
        }
    }
    for (bx, bz) in [(15, 0), (-15, 0), (0, 15), (0, -15)] {
        ensure_column_foundation(&mut canvas, bx, DECK_Y, bz, stone_brick, strata, 3);
        build_stone_lantern(&mut canvas, bx, DECK_Y + 1, bz, cobble_wall, glow, spruce_slab);
    }

    // --- 4 Cardinal Viking Rune-Stone Ring Diamond Islands at (0, ±47), (±47, 0) ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in paired_cardinal_diamond_centers(47).iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 4.8, 4.8, 11, 220 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                packed_ice
            } else if (lx + lz).rem_euclid(3) == 0 {
                stone_brick
            } else {
                snow
            }
        });
        // 4 Nordic Rune-Stone Standing Menhirs at the 4 diagonal corners with ice lintels!
        for &(ox, oz) in &[(3, 3), (-3, 3), (3, -3), (-3, -3)] {
            ensure_column_foundation(&mut canvas, dx + ox, dy_isl, dz + oz, stone_brick, strata, 3);
            for h in 1i32..=6 {
                let mat = if h == 3 {
                    sea_lantern
                } else if h >= 5 {
                    packed_ice
                } else {
                    stone_brick
                };
                canvas.set(dx + ox, dy_isl + h, dz + oz, mat);
            }
            canvas.set(dx + ox, dy_isl + 7, dz + oz, glass_lb);
        }
        // Overhead carved rune-beam connecting the outer menhirs
        let inward = dir_from_xz(-dx.signum(), -dz.signum());
        let df = LocalFrame::new(dx, dy_isl, dz, inward);
        for s in -2i32..=2 {
            df.set(&mut canvas, -3, 6, s, if s == 0 { sea_lantern } else { packed_ice });
            df.set(&mut canvas, -3, 7, s, spruce_slab);
        }
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, packed_ice));
    }

    // --- 8 Paired Side-Rush Viking A-Frame Longhouse Bases (R=64, P=29) ---
    let mut teams = Vec::with_capacity(8);
    for (idx, (color, frame)) in paired_eight_team_frames(DECK_Y, 64, 29).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_wool = BlockState::new(block::WOOL, wm);

        // Unique 2D Deck: Stepped Nordic Fjord Pier (narrow stone cliff rear -> wide timber docks -> narrow jetty prow!)
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -10,
            8,
            -8,
            8,
            12,
            320 + idx as u32,
            strata,
            |f, s| {
                if f <= -4 {
                    s.abs() <= 6
                } else if f <= 3 {
                    s.abs() <= 8
                } else {
                    s.abs() <= 5
                }
            },
            |f, s| {
                if f == 8 || f == -10 || s.abs() == 8 || (f <= -4 && s.abs() == 6) {
                    spruce_log
                } else if s.abs() <= 1 && f >= -2 {
                    spruce_planks
                } else if (f + s).rem_euclid(4) == 0 {
                    packed_ice
                } else {
                    snow
                }
            },
        );

        // Unique 3D Architecture: Steep Nordic A-Frame Longhouse with ridge running FRONT-TO-BACK (`ridge_along_side=false`)!
        // Rear stone-and-timber gable wall (f = -10, s = -5..=5, dy = 1..=5)
        for dy in 1i32..=5 {
            for s in -5i32..=5 {
                let mat = if s.abs() == 5 {
                    spruce_log
                } else if dy == 1 {
                    stone_brick
                } else if dy == 3 && s.abs() <= 1 {
                    glass_white
                } else {
                    spruce_planks
                };
                frame.set(&mut canvas, -10, dy, s, mat);
            }
        }
        // Steep side eaves (s = ±5, f = -9..-4, dy = 1..=4)
        for &s in &[-5, 5] {
            for f_pos in -9i32..=-4 {
                for dy in 1i32..=4 {
                    let mat = if f_pos == -4 {
                        spruce_log
                    } else if dy == 3 && f_pos == -7 {
                        sea_lantern
                    } else {
                        spruce_planks
                    };
                    frame.set(&mut canvas, f_pos, dy, s, mat);
                }
            }
        }
        // Steep pitched A-frame roof running along f (`f = -10..-4, s = -6..6`, NO front frame arch puncture!)
        build_pitched_roof(
            &mut canvas,
            &frame,
            -10,
            -4,
            -6,
            6,
            5,
            block::SPRUCE_STAIRS,
            spruce_planks,
            snow,
            false,
        );
        // Open arched front gable doorway under the A-frame (f = -4, dy = 1..=4, s = -3..=3 AIR!) + glowing ceiling beam!
        for s in -3i32..=3 {
            for dy in 1i32..=5 {
                if dy <= 4 || s.abs() <= 2 {
                    frame.set(&mut canvas, -4, dy, s, BlockState::AIR);
                }
            }
        }
        for f_pos in -9i32..=-5 {
            frame.set(&mut canvas, f_pos, 9, 0, if f_pos == -7 { sea_lantern } else { spruce_log });
        }
        // Iconic Crossed Viking Dragon-Prow Ridge Horns at f = -4 & f = -10!
        for &fp in &[-10, -4] {
            frame.set(&mut canvas, fp, 11, 0, spruce_log);
            frame.set(&mut canvas, fp, 12, -1, spruce_log);
            frame.set(&mut canvas, fp, 12, 1, spruce_log);
        }
        frame.set(&mut canvas, -4, 10, 0, sea_lantern);

        // Wide Harbor Dockside Wings (s = ±7..±8): Viking Banner Posts (SOLID dy=1 log + dy=2 banner + dy=3 AIR!)
        for &s_sign in &[-1i32, 1i32] {
            frame.set(&mut canvas, 1, 1, s_sign * 7, spruce_log);
            frame.place_banner(&mut canvas, 1, 2, s_sign * 7, LocalDir::Forward, wm, &[("sc", 0)]);
            // Dockside ice-crystal rune bollards
            frame.set(&mut canvas, -2, 1, s_sign * 7, stone_brick);
            frame.set(&mut canvas, -2, 2, s_sign * 7, packed_ice);
            frame.set(&mut canvas, -2, 3, s_sign * 7, sea_lantern);
            frame.set(&mut canvas, -2, 4, s_sign * 7, glass_lb);
            // Front jetty pier braziers (f = 7, s = ±4)
            frame.set(&mut canvas, 7, 1, s_sign * 4, cobble);
            frame.set(&mut canvas, 7, 2, s_sign * 4, glow);
            frame.set(&mut canvas, 7, 3, s_sign * 4, iron_bars);
            frame.set(&mut canvas, 7, 4, s_sign * 4, spruce_slab);
            frame.set(&mut canvas, 3, 1, s_sign * 7, team_wool);
            frame.set(&mut canvas, 3, 2, s_sign * 7, spruce_fence);
        }

        support_base_foundations(&mut canvas, &frame, -10, 8, -8, 8, stone_brick, strata);
        teams.push(stamp_team_essentials(
            &mut canvas,
            &frame,
            color,
            TeamEssentialsLayout::STANDARD_RECT,
            spruce_planks,
            sea_lantern,
        ));
    }

    finalize_arena_world(
        "frostfjord",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        3, // light blue glass
        0, // white snow accent
        packed_ice,
        false,
        8.5,
        18.5,
        4.8,
    )
}

// ============================================================================
// 4. CLOCKWORK FOUNDRY — Steampunk Brick & Cogwheel Skyworks (Ultra-Fast Rush!)
// ============================================================================
pub fn build_clockwork_foundry() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::MESA);

    let brick = BlockState::new(block::BRICK, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let sb_slab = BlockState::new(block::STONE_SLAB, 5);
    let stone_slab = BlockState::new(block::STONE_SLAB, 0);
    let iron = BlockState::new(block::IRON_BLOCK, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let coal = BlockState::new(block::COAL_BLOCK, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let lamp = BlockState::new(block::LIT_REDSTONE_LAMP, 0);
    let redstone = BlockState::new(block::REDSTONE_BLOCK, 0);
    let dark_planks = BlockState::new(block::PLANKS, 5);
    let dark_fence = BlockState::new(block::DARK_OAK_FENCE, 0);
    let clay_orange = BlockState::new(block::STAINED_HARDENED_CLAY, 1);
    let clay_gray = BlockState::new(block::STAINED_HARDENED_CLAY, 7);
    let clay_brown = BlockState::new(block::STAINED_HARDENED_CLAY, 12);
    let glass_orange = BlockState::new(block::STAINED_GLASS, 1);
    let anvil = BlockState::new(block::ANVIL, 0);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: brick,
        deep_primary: clay_gray,
        deep_secondary: stone_brick,
        accent: coal,
        tip: Some(iron_bars),
    };

    // --- Mid Island: Giant Interlocking Cogwheels & Glowing Reactor Core (r = 17.5) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 17.5, 17.5, 11, 104, strata, |dx, dz, r| {
        if r > 0.90 {
            brick
        } else if dx.abs() <= 2 || dz.abs() <= 2 {
            if (dx + dz).rem_euclid(3) == 0 {
                iron
            } else {
                stone_brick
            }
        } else if (dx * dx + dz * dz) % 11 == 0 {
            clay_brown
        } else {
            clay_gray
        }
    });

    build_cogwheel_horizontal(&mut canvas, 0, DECK_Y, 0, 7, gold, iron, lamp);

    // Central Glowing Redstone-Lamp Reactor Column (dy = 1..=21)
    for dy in 1i32..=18 {
        let is_core = (4..=15).contains(&dy);
        for dx in -2i32..=2 {
            for dz in -2i32..=2 {
                if dx.abs() == 2 && dz.abs() == 2 {
                    canvas.set(dx, DECK_Y + dy, dz, if dy % 3 == 0 { gold } else { coal });
                } else if dy <= 3 && (dx.abs() <= 1 || dz.abs() <= 1) {
                    if dx == 0 && dz == 0 {
                        canvas.set(dx, DECK_Y + dy, dz, lamp);
                    }
                } else if is_core && (dx.abs() == 2 || dz.abs() == 2) {
                    canvas.set(dx, DECK_Y + dy, dz, if dy % 2 == 0 { glass_orange } else { iron_bars });
                } else if is_core {
                    canvas.set(dx, DECK_Y + dy, dz, if (dx + dz + dy) % 2 == 0 { lamp } else { redstone });
                }
            }
        }
    }
    build_cogwheel_horizontal(&mut canvas, 0, DECK_Y + 12, 0, 8, gold, stone_slab, lamp);
    build_cogwheel_vertical(&mut canvas, 0, DECK_Y + 14, -7, 5, true, iron, dark_planks, gold);
    build_cogwheel_vertical(&mut canvas, 0, DECK_Y + 14, 7, 5, true, iron, dark_planks, gold);
    build_cogwheel_vertical(&mut canvas, -7, DECK_Y + 14, 0, 5, false, gold, dark_planks, iron);
    build_cogwheel_vertical(&mut canvas, 7, DECK_Y + 14, 0, 5, false, gold, dark_planks, iron);
    canvas.set(0, DECK_Y + 19, 0, gold);
    canvas.set(0, DECK_Y + 20, 0, lamp);
    canvas.set(0, DECK_Y + 21, 0, iron_bars);

    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in [(10, -10), (10, 10), (-10, 10), (-10, -10)] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, iron));
    }
    for dir in [Direction::North, Direction::East, Direction::South, Direction::West] {
        let f = LocalFrame::new(0, DECK_Y, 0, dir);
        build_frame_arch(&mut canvas, &f, 14, 1, 3, 5, brick, clay_orange, block::BRICK_STAIRS);
        f.set(&mut canvas, 14, 7, 0, lamp);
    }

    // --- 4 Cardinal Twin-Pillar Gantry Crane Diamond Islands at (0, ±46), (±46, 0) ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in paired_cardinal_diamond_centers(46).iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 4.6, 4.6, 9, 230 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                brick
            } else if (lx + lz).rem_euclid(3) == 0 {
                iron
            } else {
                stone_brick
            }
        });
        let inward = dir_from_xz(-dx.signum(), -dz.signum());
        let df = LocalFrame::new(dx, dy_isl, dz, inward);
        // Symmetric Twin-Pillar Overhead Steampunk Bridge Gantry spanning s = -3..=+3!
        for &s in &[-3, 3] {
            let bp = df.pos(0, 0, s);
            ensure_column_foundation(&mut canvas, bp.x, dy_isl, bp.z, brick, strata, 3);
            for h in 1i32..=8 {
                let mat = if h <= 2 {
                    coal
                } else if h == 8 {
                    gold
                } else {
                    dark_fence
                };
                df.set(&mut canvas, 0, h, s, mat);
            }
            df.set(&mut canvas, -1, 1, s, brick);
            df.set(&mut canvas, -1, 2, s, iron_bars);
        }
        // Overhead steel gantry beam & suspended glowing redstone-lamp hoist!
        for s in -3i32..=3 {
            df.set(&mut canvas, 0, 8, s, if s.abs() == 3 { gold } else { dark_planks });
            df.set(&mut canvas, 0, 9, s, if s == 0 { gold } else { stone_slab });
        }
        df.set(&mut canvas, 0, 7, 0, iron_bars);
        df.set(&mut canvas, 0, 6, 0, lamp);
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, gold));
    }

    // --- 8 Ultra-Fast Compact Steampunk Foundry Bases (R=60, P=28, Rush-ready front_margin = 2!) ---
    let mut teams = Vec::with_capacity(8);
    for (idx, (color, frame)) in paired_eight_team_frames(DECK_Y, 60, 28).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);

        // Unique 2D Deck: Industrial Stepped Foundry Platform (wide boiler bay rear -> crisp steel catwalk front!)
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -9,
            9,
            -8,
            8,
            10,
            330 + idx as u32,
            strata,
            |f, s| {
                if f <= -3 {
                    s.abs() <= 8
                } else {
                    s.abs() <= 6
                }
            },
            |f, s| {
                if f == 9 || f == -9 || s.abs() == 8 || (f >= -2 && s.abs() == 6) {
                    brick
                } else if s.abs() <= 1 && f >= -2 {
                    stone_brick
                } else if (f + s).rem_euclid(4) == 0 {
                    clay_brown
                } else {
                    clay_gray
                }
            },
        );

        // Unique 3D Architecture: Industrial Sawtooth-Skylight Factory + Left Smokestack + Right Crane Boom!
        // Rear industrial brick factory wall (f = -9, s = -7..+7, dy = 1..=6)
        for dy in 1i32..=6 {
            for s in -7i32..=7 {
                let mat = if s.abs() == 7 || s.abs() == 3 {
                    coal
                } else if dy == 3 && s.abs() <= 2 {
                    iron_bars
                } else if dy == 5 {
                    team_clay
                } else if dy == 6 {
                    stone_brick
                } else {
                    brick
                };
                frame.set(&mut canvas, -9, dy, s, mat);
            }
        }
        // Flat sawtooth factory roof with glowing orange skylight bays & bright underside workshop lamps (f = -8..-5)
        for f_pos in -8i32..=-5 {
            for s in -6i32..=6 {
                let mat = if (f_pos == -7 || f_pos == -6) && (s == 0 || s.abs() == 3 || s.abs() == 5) {
                    lamp // bright workshop ceiling lamps illuminating entire factory floor >= 11!
                } else if (f_pos == -7 || f_pos == -6) && s.abs() <= 4 && s % 2 == 0 {
                    glass_orange
                } else if f_pos == -5 {
                    iron
                } else {
                    dark_planks
                };
                frame.set(&mut canvas, f_pos, 6, s, mat);
            }
        }
        // Embedded warm workshop floor-level wall lamps at rear corners so zero shadowed pockets exist
        for &s in &[-5, 5] {
            frame.set(&mut canvas, -9, 2, s, lamp);
        }
        // Sawtooth skylight ridges (stepped industrial profile facing forward, NO gable pitched roof!)
        for s in -5i32..=5 {
            frame.set(&mut canvas, -8, 7, s, brick);
            frame.set(&mut canvas, -8, 8, s, stone_slab);
            frame.set(&mut canvas, -7, 7, s, if s % 2 == 0 { glass_orange } else { iron_bars });
        }
        // Horizontal decorative brass cogwheel crowning the factory roof center at dy = 7!
        let gc = frame.pos(-6, 7, 0);
        build_cogwheel_horizontal(&mut canvas, gc.x, gc.y, gc.z, 3, gold, iron, lamp);

        // Tall Brick Foundry Exhaust Smokestack Chimney on LEFT rear (f = -8..-6, s = -8..-6, dy = 1..=14)!
        for dy in 1i32..=12 {
            for f_pos in -8i32..=-6 {
                for s in -8i32..=-6 {
                    let on_edge = f_pos == -8 || f_pos == -6 || s == -8 || s == -6;
                    if !on_edge {
                        frame.set(&mut canvas, f_pos, dy, s, coal);
                        continue;
                    }
                    let mat = if dy == 1 || dy == 6 || dy == 12 {
                        stone_brick
                    } else if dy >= 10 {
                        clay_gray
                    } else {
                        brick
                    };
                    frame.set(&mut canvas, f_pos, dy, s, mat);
                }
            }
        }
        frame.set(&mut canvas, -7, 13, -7, cobble_wall);
        frame.set(&mut canvas, -7, 14, -7, sb_slab);

        // Cantilevered Steel Loading Crane Boom on RIGHT rear wing (s = +7, f = -8..+1, dy = 1..=10)!
        for dy in 1i32..=9 {
            frame.set(&mut canvas, -7, dy, 7, if dy <= 3 { coal } else { dark_fence });
            if dy <= 5 {
                frame.set(&mut canvas, -6, dy, 7, iron_bars);
            }
        }
        for f_pos in -7i32..=1 {
            frame.set(&mut canvas, f_pos, 9, 7, if f_pos == 1 || f_pos == -7 { gold } else { dark_planks });
        }
        frame.set(&mut canvas, 1, 8, 7, iron_bars);
        frame.set(&mut canvas, 1, 7, 7, lamp);
        // Side brick machine bay wall at s = +7, f = -8..-5
        for f_pos in -8i32..=-5 {
            for dy in 1i32..=5 {
                frame.set(&mut canvas, f_pos, dy, 7, if f_pos == -5 { iron } else { brick });
            }
        }

        // Workshop furnace, anvil & brass plaque sign tucked cleanly inside lit back bay
        frame.set_facing_2_5(&mut canvas, -8, 1, -4, block::LIT_FURNACE, LocalDir::Forward);
        frame.set(&mut canvas, -8, 1, 4, anvil);
        frame.place_wall_sign(
            &mut canvas,
            -8,
            2,
            0,
            LocalDir::Forward,
            ["CLOCKWORK", "FOUNDRY", "a05777MC", ""],
        );
        // Front brass lamp sconces far outside Rush Layer-3 wrap (f = 7, s = ±5)
        for &s in &[-5, 5] {
            frame.set(&mut canvas, 7, 1, s, coal);
            frame.set(&mut canvas, 7, 2, s, iron_bars);
            frame.set(&mut canvas, 7, 3, s, lamp);
            frame.set(&mut canvas, 7, 4, s, stone_slab);
        }

        support_base_foundations(&mut canvas, &frame, -9, 9, -8, 8, brick, strata);
        teams.push(stamp_team_essentials(
            &mut canvas,
            &frame,
            color,
            TeamEssentialsLayout::RUSH_RECT,
            stone_brick,
            lamp,
        ));
    }

    finalize_arena_world(
        "clockwork_foundry",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        1, // orange glass
        7, // gray accent
        brick,
        true,
        8.5,
        17.5,
        4.6,
    )
}

// ============================================================================
// 5. CORAL ATOLL — Tropical Prismarine & Turquoise Reef (Octagonal Semi-Mid Ring)
// ============================================================================
pub fn build_coral_atoll() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::OCEAN);

    let sand = BlockState::new(block::SAND, 0);
    let sandstone = BlockState::new(block::SANDSTONE, 0);
    let smooth_ss = BlockState::new(block::SANDSTONE, 2);
    let ss_slab = BlockState::new(block::STONE_SLAB, 1);
    let oak_planks = BlockState::new(block::PLANKS, 0);
    let oak_slab = BlockState::new(block::WOODEN_SLAB, 0);
    let prism_rough = BlockState::new(block::PRISMARINE, 0);
    let prism_brick = BlockState::new(block::PRISMARINE, 1);
    let prism_dark = BlockState::new(block::PRISMARINE, 2);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let sponge = BlockState::new(block::SPONGE, 0);
    let fence = BlockState::new(block::FENCE, 0);
    let white_wool = BlockState::new(block::WOOL, 0);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let coral_pink = BlockState::new(block::STAINED_HARDENED_CLAY, 6);
    let coral_mag = BlockState::new(block::STAINED_HARDENED_CLAY, 2);
    let coral_orange = BlockState::new(block::STAINED_HARDENED_CLAY, 1);
    let coral_yellow = BlockState::new(block::STAINED_HARDENED_CLAY, 4);
    let glass_cyan = BlockState::new(block::STAINED_GLASS, 9);
    let glass_lb = BlockState::new(block::STAINED_GLASS, 3);
    let glass_pink = BlockState::new(block::STAINED_GLASS, 6);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: sandstone,
        deep_primary: prism_rough,
        deep_secondary: prism_dark,
        accent: coral_pink,
        tip: Some(sea_lantern),
    };

    // --- Mid Island: Semi-Mid Emerald Coral Ring + Sunken Prismarine Skylight Temple (r = 18.0) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 18.0, 18.0, 12, 105, strata, |dx, dz, r| {
        if r > 0.88 {
            sandstone
        } else if r > 0.62 {
            if (dx + dz).rem_euclid(5) == 0 {
                prism_brick
            } else {
                sand
            }
        } else if r > 0.45 {
            prism_brick
        } else if (dx + dz).rem_euclid(4) == 0 {
            sea_lantern
        } else {
            prism_rough
        }
    });

    // Safe 1-block reflecting tidal water ring between semi-mid and temple (broken by 4 wide bridges!)
    for dx in -11i32..=11 {
        for dz in -11i32..=11 {
            let r = f64::from(dx * dx + dz * dz).sqrt();
            if (9.0..=10.6).contains(&r) && dx.abs() > 3 && dz.abs() > 3 {
                canvas.place_safe_water(dx, DECK_Y, dz, prism_dark);
            }
        }
    }
    // 4 Wide Sandstone Bridges + Prismarine Arches with SOLID plinths under every arch pillar (zero water columns!)
    for dir in [Direction::North, Direction::East, Direction::South, Direction::West] {
        let f = LocalFrame::new(0, DECK_Y, 0, dir);
        for d in 8i32..=12 {
            for s in -3i32..=3 {
                let mat = if s.abs() == 3 {
                    prism_brick
                } else if s.abs() == 2 {
                    prism_dark
                } else {
                    smooth_ss
                };
                f.set(&mut canvas, d, 0, s, mat);
            }
        }
        build_frame_arch(&mut canvas, &f, 9, 1, 3, 5, prism_brick, sea_lantern, block::SANDSTONE_STAIRS);
        // Double-guarantee solid prismarine foundation beneath both arch columns
        for &s in &[-3, 3] {
            let p = f.pos(9, 0, s);
            ensure_column_foundation(&mut canvas, p.x, DECK_Y, p.z, prism_brick, strata, 4);
        }
    }

    // Sunken Prismarine Temple Colonnade + Translucent Cyan & Sea-Lantern Skylight Dome (+19)!
    for &(px, pz) in &[(7, -3), (7, 3), (-7, -3), (-7, 3), (-3, 7), (3, 7), (-3, -7), (3, -7)] {
        ensure_column_foundation(&mut canvas, px, DECK_Y, pz, prism_brick, strata, 4);
        for dy in 1i32..=8 {
            canvas.set(px, DECK_Y + dy, pz, if dy == 8 { sea_lantern } else { prism_brick });
        }
    }
    build_dome(&mut canvas, 0, DECK_Y + 9, 0, 8.2, 9.0, glass_cyan, prism_dark, sea_lantern);
    canvas.set(0, DECK_Y + 18, 0, sea_lantern);
    canvas.set(0, DECK_Y + 19, 0, glass_lb);

    // Sculpted vibrant coral fans around semi-mid ring!
    for &(cx, cz, mat_a, mat_b) in &[
        (14, -5, coral_pink, glass_pink),
        (-14, 5, coral_orange, sponge),
        (5, 14, coral_mag, glass_pink),
        (-5, -14, coral_yellow, coral_orange),
    ] {
        ensure_column_foundation(&mut canvas, cx, DECK_Y, cz, sandstone, strata, 3);
        for h in 1i32..=4 {
            canvas.set(cx, DECK_Y + h, cz, mat_a);
        }
        for &(ox, oz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
            canvas.set(cx + ox, DECK_Y + 3, cz + oz, mat_b);
            canvas.set(cx + ox, DECK_Y + 4, cz + oz, mat_a);
        }
        canvas.set(cx, DECK_Y + 5, cz, sea_lantern);
    }

    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in OCTAGONAL_EMERALD_OFFSETS {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, quartz));
    }

    // --- 4 Balanced Reef Coral-Crown Diamond Islands at OCTAGONAL_DIAMOND_CENTERS ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in OCTAGONAL_DIAMOND_CENTERS.iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 4.8, 4.8, 9, 240 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                prism_rough
            } else if (lx + lz).rem_euclid(3) == 0 {
                smooth_ss
            } else {
                sand
            }
        });
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, prism_brick));
        // 4 Sweeping vibrant coral reef arches converging overhead into a glowing sea-lantern crown!
        for &(ox, oz, mat_a, mat_b) in &[
            (3, 0, coral_pink, glass_pink),
            (-3, 0, coral_orange, sponge),
            (0, 3, coral_mag, glass_cyan),
            (0, -3, coral_yellow, coral_orange),
        ] {
            ensure_column_foundation(&mut canvas, dx + ox, dy_isl, dz + oz, prism_brick, strata, 3);
            canvas.set(dx + ox, dy_isl + 1, dz + oz, prism_dark);
            canvas.set(dx + ox, dy_isl + 2, dz + oz, mat_a);
            canvas.set(dx + ox, dy_isl + 3, dz + oz, mat_b);
            canvas.set(dx + ox.signum() * 2, dy_isl + 4, dz + oz.signum() * 2, mat_a);
            canvas.set(dx + ox.signum(), dy_isl + 5, dz + oz.signum(), glass_cyan);
        }
        canvas.set(dx, dy_isl + 6, dz, sea_lantern);
        canvas.set(dx, dy_isl + 7, dz, glass_lb);
    }

    // --- 8 Octagonal Coral Reef Boathouse & Lighthouse Bases (Enriched >= 240 arch blocks + TileEntities!) ---
    let mut teams = Vec::with_capacity(8);
    for (idx, (color, frame)) in octagonal_eight_team_frames(DECK_Y).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_glass = BlockState::new(block::STAINED_GLASS, wm);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);

        // Unique 2D Deck: Sculpted Reef Atoll Crescent + Projecting Prismarine Dock Pier (distinct from jade_pagoda circle!)
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -9,
            8,
            -10,
            10,
            11,
            340 + idx as u32,
            strata,
            |f, s| {
                if f >= 5 {
                    s.abs() <= 4 // crisp projecting reef dock pier toward Mid!
                } else {
                    let nf = f64::from(f + 2) / 7.2;
                    let ns = f64::from(s) / 9.8;
                    (nf * nf + ns * ns) <= 1.0
                }
            },
            |f, s| {
                if f == 8 || (f >= 5 && s.abs() == 4) {
                    prism_brick
                } else if f64::from(f + 2).hypot(f64::from(s) * 0.75) > 6.4 {
                    prism_rough
                } else if (f + s).rem_euclid(4) == 0 {
                    smooth_ss
                } else {
                    sand
                }
            },
        );

        // 1. Tall Prismarine Reef Lighthouse Lookout Tower on RIGHT Rear (f = -6..-3, s = +4..+7, dy = 1..=14)!
        for dy in 1i32..=9 {
            for f_pos in -6i32..=-3 {
                for s in 4i32..=7 {
                    let on_edge = f_pos == -6 || f_pos == -3 || s == 4 || s == 7;
                    if !on_edge {
                        frame.set(&mut canvas, f_pos, dy, s, prism_brick);
                        continue;
                    }
                    let mat = if dy % 3 == 0 {
                        quartz
                    } else if dy == 5 {
                        team_clay
                    } else {
                        prism_brick
                    };
                    frame.set(&mut canvas, f_pos, dy, s, mat);
                }
            }
        }
        // Translucent cyan glass lighthouse beacon chamber (dy = 10..=12) + prismarine dome cap (dy = 13..=14)
        for dy in 10i32..=12 {
            for f_pos in -6i32..=-3 {
                for s in 4i32..=7 {
                    let on_edge = f_pos == -6 || f_pos == -3 || s == 4 || s == 7;
                    if on_edge {
                        let is_corner = (f_pos == -6 || f_pos == -3) && (s == 4 || s == 7);
                        frame.set(&mut canvas, f_pos, dy, s, if is_corner { prism_dark } else { glass_cyan });
                    } else {
                        frame.set(&mut canvas, f_pos, dy, s, sea_lantern);
                    }
                }
            }
        }
        for f_pos in -6i32..=-3 {
            for s in 4i32..=7 {
                frame.set(&mut canvas, f_pos, 13, s, prism_dark);
            }
        }
        for f_pos in -5i32..=-4 {
            for s in 5i32..=6 {
                frame.set(&mut canvas, f_pos, 14, s, coral_pink);
            }
        }

        // 2. Sweeping Curved Coral-Shell Boathouse Awning over Rear/Left (f = -8..-5, s = -6..+3)!
        for s in -6i32..=3 {
            let h_lim = 6 - ((s + 2).abs() / 2);
            for dy in 1..=h_lim {
                let mat = if s == -6 || s == 3 {
                    prism_dark
                } else if dy == 3 && (-4..=1).contains(&s) {
                    team_glass
                } else if dy == 1 {
                    smooth_ss
                } else {
                    prism_brick
                };
                frame.set(&mut canvas, -8, dy, s, mat);
            }
        }
        for f_pos in -7i32..=-5 {
            for s in -5i32..=3 {
                let arch_y = 7 - ((s + 1).abs() / 2);
                let mat = if f_pos == -5 {
                    if s % 2 == 0 { coral_pink } else { ss_slab }
                } else if s == -1 {
                    sea_lantern
                } else {
                    glass_cyan
                };
                frame.set(&mut canvas, f_pos, arch_y, s, mat);
            }
        }
        // Sculpted vibrant coral pillars supporting boathouse front corners
        for &s in &[-6, 3] {
            for dy in 1i32..=5 {
                frame.set(&mut canvas, -5, dy, s, if dy == 5 { sea_lantern } else if s < 0 { coral_pink } else { coral_orange });
            }
        }

        // 3. Docked Miniature Wooden Reef Skiff on Left Wing (f = -2..+2, s = -7..-5) + Sculpted Coral Reefs!
        for f_pos in -1i32..=2 {
            frame.set(&mut canvas, f_pos, 1, -7, oak_planks);
            frame.set(&mut canvas, f_pos, 1, -6, oak_slab);
            frame.set(&mut canvas, f_pos, 1, -5, oak_planks);
        }
        frame.set(&mut canvas, 0, 2, -6, fence);
        frame.set(&mut canvas, 0, 3, -6, fence);
        frame.set(&mut canvas, 0, 4, -6, white_wool);
        frame.set(&mut canvas, 1, 3, -6, white_wool);
        // Sculpted coral-and-sponge reef garden on Right flank (s = +6..+7)
        for &(fp, sp, m1, m2) in &[
            (0, 7, coral_orange, sponge),
            (2, 6, coral_mag, glass_pink),
            (-2, 7, coral_yellow, coral_pink),
        ] {
            frame.set(&mut canvas, fp, 1, sp, m1);
            frame.set(&mut canvas, fp, 2, sp, m2);
            frame.set(&mut canvas, fp, 3, sp, sea_lantern);
        }

        // 4. Themed TileEntities: Harbor Wall Sign, Potted Blue Orchids & Team Reef Banners!
        frame.place_wall_sign(
            &mut canvas,
            -7,
            2,
            0,
            LocalDir::Forward,
            ["CORAL ATOLL", "Reef Harbor", "a05777MC", ""],
        );
        frame.set(&mut canvas, 3, 1, -5, prism_brick);
        frame.place_flower_pot(&mut canvas, 3, 2, -5, "minecraft:red_flower", 1);
        frame.set(&mut canvas, 3, 1, 5, prism_brick);
        frame.place_flower_pot(&mut canvas, 3, 2, 5, "minecraft:red_flower", 1);
        for &s in &[-4, 4] {
            frame.set(&mut canvas, 5, 1, s, prism_dark);
            frame.place_banner(&mut canvas, 5, 2, s, LocalDir::Forward, wm, &[("bo", 9)]);
        }
        frame.set(&mut canvas, 4, 1, -6, cobble_wall);
        frame.set(&mut canvas, 4, 2, -6, sea_lantern);

        support_base_foundations(&mut canvas, &frame, -9, 8, -9, 9, prism_rough, strata);
        teams.push(stamp_team_essentials(
            &mut canvas,
            &frame,
            color,
            TeamEssentialsLayout::OCTAGONAL_ROUND,
            smooth_ss,
            sea_lantern,
        ));
    }

    finalize_arena_world(
        "coral_atoll",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        9, // cyan glass
        6, // pink coral accent
        prism_brick,
        false,
        8.8,
        18.0,
        4.8,
    )
}

// ============================================================================
// 6. SAKURA SHRINE — Spring Cherry-Blossom & Vermilion Torii Sanctuary (Paired)
// ============================================================================
pub fn build_sakura_shrine() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::FOREST);

    let grass = BlockState::new(block::GRASS, 0);
    let dirt = BlockState::new(block::DIRT, 0);
    let stone = BlockState::new(block::STONE, 0);
    let mossy = BlockState::new(block::MOSSY_COBBLESTONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let sb_slab = BlockState::new(block::STONE_SLAB, 5);
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let dark_planks = BlockState::new(block::PLANKS, 5);
    let dark_slab = BlockState::new(block::WOODEN_SLAB, 5);
    let dark_fence = BlockState::new(block::DARK_OAK_FENCE, 0);
    let vermilion = BlockState::new(block::STAINED_HARDENED_CLAY, 14);
    let pink_carpet = BlockState::new(block::CARPET, 6);
    let pink_tulip = BlockState::new(block::RED_FLOWER, 7);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: dirt,
        deep_primary: stone,
        deep_secondary: mossy,
        accent: stone_brick,
        tip: Some(cobble_wall),
    };

    // --- Mid Island: Tiered Zen Garden & Grand Central Cherry-Blossom Shrine (+22) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 18.5, 18.5, 12, 106, strata, |dx, dz, r| {
        if r > 0.90 {
            stone_brick
        } else if r > 0.65 {
            if (dx + dz).rem_euclid(5) == 0 {
                quartz
            } else {
                grass
            }
        } else if (dx + dz).rem_euclid(2) == 0 {
            quartz
        } else {
            stone_brick
        }
    });

    // Raised Zen Courtyard Sanctuary at DECK_Y + 2 (radius 9.2) with glowing lantern rim
    for dx in -10i32..=10 {
        for dz in -10i32..=10 {
            let r = f64::from(dx * dx + dz * dz).sqrt();
            if r <= 9.2 {
                canvas.set(dx, DECK_Y + 1, dz, stone_brick);
                let top = if dx.abs() == 3 && dz.abs() == 3 {
                    sea_lantern
                } else if r > 8.2 {
                    dark_planks
                } else if dx % 2 == 0 {
                    quartz
                } else {
                    stone_brick
                };
                canvas.set(dx, DECK_Y + 2, dz, top);
            }
        }
    }
    for dir in [Direction::North, Direction::East, Direction::South, Direction::West] {
        let f = LocalFrame::new(0, DECK_Y, 0, dir);
        for s in -2i32..=2 {
            f.set_stair(&mut canvas, 11, 1, s, block::QUARTZ_STAIRS, LocalDir::Back, false);
            f.set(&mut canvas, 10, 1, s, stone_brick);
            f.set_stair(&mut canvas, 10, 2, s, block::QUARTZ_STAIRS, LocalDir::Back, false);
        }
        build_torii_gate(&mut canvas, &f, 15, 1, 3, 6);
        let lp1 = f.pos(12, 1, -4);
        let lp2 = f.pos(12, 1, 4);
        ensure_column_foundation(&mut canvas, lp1.x, DECK_Y, lp1.z, stone_brick, strata, 3);
        ensure_column_foundation(&mut canvas, lp2.x, DECK_Y, lp2.z, stone_brick, strata, 3);
        build_stone_lantern(&mut canvas, lp1.x, DECK_Y + 1, lp1.z, cobble_wall, glow, sb_slab);
        build_stone_lantern(&mut canvas, lp2.x, DECK_Y + 1, lp2.z, cobble_wall, glow, sb_slab);
    }

    // Colossal Sculpted Central Cherry-Blossom Tree rising from an open stone shrine (+22)!
    for &(px, pz) in &[(4, 4), (-4, 4), (4, -4), (-4, -4)] {
        for dy in 3i32..=7 {
            canvas.set(px, DECK_Y + dy, pz, vermilion);
        }
        canvas.set(px, DECK_Y + 8, pz, sea_lantern);
    }
    let dark_log = BlockState::new(block::LOG2, 1);
    for dy in 3i32..=16 {
        canvas.set(0, DECK_Y + dy, 0, dark_log);
        if dy <= 10 {
            canvas.set(1, DECK_Y + dy, 0, dark_log);
            canvas.set(0, DECK_Y + dy, 1, dark_log);
        }
    }
    build_cherry_tree(&mut canvas, 0, DECK_Y + 14, 0, 5, 701);
    build_cherry_tree(&mut canvas, 4, DECK_Y + 11, 2, 4, 702);
    build_cherry_tree(&mut canvas, -4, DECK_Y + 11, -2, 4, 703);
    build_cherry_tree(&mut canvas, -2, DECK_Y + 11, 4, 4, 704);
    build_cherry_tree(&mut canvas, 2, DECK_Y + 11, -4, 4, 705);

    // 4 Emerald Generators + Valid Grass-Bed Pink Tulips (ZERO flowers on stone brick!) + Potted Tulips
    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in [(10, -10), (10, 10), (-10, 10), (-10, -10)] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, quartz));
        let tx = ex + ex.signum() * 3;
        ensure_column_foundation(&mut canvas, tx, DECK_Y, ez, grass, strata, 3);
        canvas.set(tx, DECK_Y, ez, grass); // Guaranteed valid soil under pink tulip!
        canvas.set(tx, DECK_Y + 1, ez, pink_tulip);
        canvas.set(ex, DECK_Y + 1, ez + ez.signum() * 3, pink_carpet);
    }
    for &(px, pz) in &[(6, 0), (-6, 0), (0, 6), (0, -6)] {
        canvas.place_flower_pot(BlockPos::new(px, DECK_Y + 3, pz), "minecraft:red_flower", 7);
    }

    // --- 4 Cardinal Symmetric Zen Torii & Twin Cherry-Tree Diamond Islands at (0, ±49), (±49, 0) ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in paired_cardinal_diamond_centers(49).iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 4.8, 4.8, 10, 250 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                stone_brick
            } else if (lx + lz).rem_euclid(3) == 0 {
                quartz
            } else {
                grass
            }
        });
        let inward = dir_from_xz(-dx.signum(), -dz.signum());
        let df = LocalFrame::new(dx, dy_isl, dz, inward);
        // Centered Vermilion Torii facing Mid + TWO symmetric cherry trees on left & right (0.00 spread!)
        build_torii_gate(&mut canvas, &df, -3, 1, 2, 5);
        for &s in &[-3, 3] {
            let tp = df.pos(-1, 1, s);
            ensure_column_foundation(&mut canvas, tp.x, dy_isl, tp.z, grass, strata, 3);
            build_cherry_tree(&mut canvas, tp.x, tp.y, tp.z, 4, 720);
        }
        support_base_foundations(&mut canvas, &df, -4, 4, -4, 4, stone_brick, strata);
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, quartz));
    }

    // --- 8 Paired Side-Rush Sakura Shrine Bases (R=64, P=30) with Split Pagoda + Koi Pond + Torii Gate ---
    let mut teams = Vec::with_capacity(8);
    for (idx, (color, frame)) in paired_eight_team_frames(DECK_Y, 64, 30).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);

        // Unique 2D Deck: Rounded Blossom Zen-Garden Terrace with broad garden wings!
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -9,
            8,
            -8,
            8,
            10,
            350 + idx as u32,
            strata,
            |f, s| {
                if (-5..=3).contains(&f) {
                    s.abs() <= 8
                } else if (-8..=6).contains(&f) {
                    s.abs() <= 7
                } else {
                    s.abs() <= 5
                }
            },
            |f, s| {
                if f == 8 || f == -9 || s.abs() == 8 {
                    stone_brick
                } else if s.abs() <= 1 && f >= -2 {
                    quartz
                } else if (f + s).rem_euclid(4) == 0 {
                    grass
                } else {
                    stone_brick
                }
            },
        );

        // Unique 3D Architecture:
        // 1. Split Side-Winged Pagoda Tea-Pavilion on LEFT Rear (f = -8..-5, s = -6..-2) with curved pagoda roof!
        for &s in &[-6, -2] {
            for &fp in &[-8, -5] {
                for dy in 1i32..=4 {
                    frame.set(&mut canvas, fp, dy, s, vermilion);
                }
            }
        }
        for s in -5i32..=-3 {
            for dy in 1i32..=4 {
                frame.set(&mut canvas, -8, dy, s, if dy == 3 { team_clay } else { quartz });
            }
        }
        let pag_c = frame.pos(-6, 5, -4);
        build_pagoda_roof(&mut canvas, pag_c.x, pag_c.y, pag_c.z, 3, block::DARK_OAK_STAIRS, dark_planks, dark_slab, glow);
        frame.set(&mut canvas, -6, 5, -4, sea_lantern);
        frame.set(&mut canvas, -6, 6, -4, dark_planks);

        // 2. Zen Rock Garden & Safe Enclosed Koi Pond on RIGHT Rear (f = -8..-5, s = +2..+6)!
        for f_pos in -8i32..=-5 {
            for s in 2i32..=6 {
                let is_rim = f_pos == -8 || f_pos == -5 || s == 2 || s == 6;
                if is_rim {
                    frame.set(&mut canvas, f_pos, 0, s, stone_brick);
                } else {
                    let wp = frame.pos(f_pos, 0, s);
                    canvas.place_safe_water(wp.x, DECK_Y, wp.z, quartz);
                }
            }
        }
        // Decorative stone-lantern zen shrine perched on rear corner of koi pond!
        let zp = frame.pos(-8, 1, 6);
        build_stone_lantern(&mut canvas, zp.x, zp.y, zp.z, cobble_wall, glow, sb_slab);
        frame.set(&mut canvas, -8, 1, 3, vermilion);
        frame.set(&mut canvas, -8, 2, 3, vermilion);
        frame.set(&mut canvas, -8, 3, 3, glow);
        frame.set(&mut canvas, -8, 4, 3, dark_slab);
        frame.set(&mut canvas, -8, 1, 4, dark_fence);
        frame.set(&mut canvas, -8, 1, 5, dark_fence);

        // 3. Iconic Vermilion Torii Gate framing the courtyard entrance at f = -1!
        build_torii_gate(&mut canvas, &frame, -1, 1, 3, 5);

        // 4. TWO Symmetric Sculpted Cherry-Blossom Trees flanking outer garden wings (f = -3, s = ±7)!
        for &s in &[-7, 7] {
            let tree_p = frame.pos(-3, 1, s);
            ensure_column_foundation(&mut canvas, tree_p.x, DECK_Y, tree_p.z, grass, strata, 3);
            build_cherry_tree(&mut canvas, tree_p.x, tree_p.y, tree_p.z, 5, 760);
        }
        // Front stone garden lanterns + potted pink tulips + shrine signpost
        for &s in &[-6, 6] {
            frame.set(&mut canvas, 5, 1, s, cobble_wall);
            frame.set(&mut canvas, 5, 2, s, glow);
            frame.set(&mut canvas, 5, 3, s, sb_slab);
            frame.set(&mut canvas, 1, 1, s, dark_fence);
            frame.place_flower_pot(&mut canvas, 2, 1, s, "minecraft:red_flower", 7);
        }
        frame.place_standing_sign(
            &mut canvas,
            -8,
            1,
            0,
            LocalDir::Forward,
            ["SAKURA SHRINE", "Spring Sanctuary", "a05777MC", ""],
        );

        support_base_foundations(&mut canvas, &frame, -9, 8, -8, 8, stone_brick, strata);
        teams.push(stamp_team_essentials(
            &mut canvas,
            &frame,
            color,
            TeamEssentialsLayout::STANDARD_RECT,
            quartz,
            glow,
        ));
    }

    finalize_arena_world(
        "sakura_shrine",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        6,  // pink cherry blossom glass
        14, // vermilion accent
        quartz,
        false,
        8.5,
        18.5,
        4.8,
    )
}

// ============================================================================
// 7. EMBER CALDERA — Basalt & Obsidian Volcanic Crater (Vertical Mid, Sealed Magma)
// ============================================================================
pub fn build_ember_caldera() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::EXTREME_HILLS);

    let obsidian = BlockState::new(block::OBSIDIAN, 0);
    let coal = BlockState::new(block::COAL_BLOCK, 0);
    let nether_brick = BlockState::new(block::NETHER_BRICK, 0);
    let nb_fence = BlockState::new(block::NETHER_BRICK_FENCE, 0);
    let nb_slab = BlockState::new(block::STONE_SLAB, 6);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let cracked_sb = BlockState::new(block::STONE_BRICK, 2);
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let clay_red = BlockState::new(block::STAINED_HARDENED_CLAY, 14);
    let clay_black = BlockState::new(block::STAINED_HARDENED_CLAY, 15);
    let glass_orange = BlockState::new(block::STAINED_GLASS, 1);
    let glass_red = BlockState::new(block::STAINED_GLASS, 14);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: coal,
        deep_primary: obsidian,
        deep_secondary: nether_brick,
        accent: clay_red,
        tip: Some(glow),
    };

    // --- Mid Island: Vertical Volcanic Crater Rim (y+2) Overlooking Sealed Magma Terrace (y) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 18.5, 18.5, 13, 107, strata, |dx, dz, r| {
        if r > 0.88 {
            obsidian
        } else if (dx + dz).rem_euclid(4) == 0 {
            cracked_sb
        } else {
            nether_brick
        }
    });

    // Circular Crater Rim elevated at DECK_Y + 2 (r = 12.5..18.5)
    for dx in -18i32..=18 {
        for dz in -18i32..=18 {
            let r = f64::from(dx * dx + dz * dz).sqrt();
            if (12.5..=18.2).contains(&r) {
                let top_mat = if r > 17.2 {
                    obsidian
                } else if (dx + dz).rem_euclid(5) == 0 {
                    coal
                } else {
                    nether_brick
                };
                canvas.set(dx, DECK_Y + 1, dz, obsidian);
                canvas.set(dx, DECK_Y + 2, dz, top_mat);
            }
        }
    }

    // Sealed Magma Core at (0, DECK_Y - 1, 0): 100% safely sealed under orange/red stained glass!
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            if dx * dx + dz * dz <= 16 {
                let glass_c = if (dx + dz).rem_euclid(2) == 0 { 1 } else { 14 };
                canvas.place_sealed_lava(dx, DECK_Y - 1, dz, glass_c, obsidian);
            }
        }
    }

    // 4 Wide 100% Unobstructed Cardinal Staircases descending from Crater Rim (y+2) to Terrace (y)!
    for dir in [Direction::North, Direction::East, Direction::South, Direction::West] {
        let f = LocalFrame::new(0, DECK_Y, 0, dir);
        for s in -2i32..=2 {
            f.set(&mut canvas, 11, 2, s, BlockState::AIR);
            f.set(&mut canvas, 12, 2, s, BlockState::AIR);
            f.set(&mut canvas, 13, 2, s, BlockState::AIR);
            f.set(&mut canvas, 11, 1, s, BlockState::AIR);
            f.set_stair(&mut canvas, 12, 1, s, block::NETHER_BRICK_STAIRS, LocalDir::Forward, false);
            f.set(&mut canvas, 13, 1, s, nether_brick);
            f.set_stair(&mut canvas, 13, 2, s, block::NETHER_BRICK_STAIRS, LocalDir::Forward, false);
        }
    }
    // P0-8 FIX: Sweeping Gothic Obsidian Arches rotated to DIAGONALS (45°!) so ALL 4 cardinal staircases are 100% OPEN!
    let d45 = std::f64::consts::FRAC_1_SQRT_2;
    for &(ux, uz) in &[(d45, d45), (-d45, d45), (d45, -d45), (-d45, -d45)] {
        build_sweeping_buttress(
            &mut canvas,
            0,
            DECK_Y + 3,
            0,
            ux,
            uz,
            15.5,
            2.0,
            17.0,
            obsidian,
            nether_brick,
        );
    }
    // Blazing Suspended Ember Crown at DECK_Y + 19..=22
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            if dx.abs() + dz.abs() <= 3 {
                canvas.set(dx, DECK_Y + 19, dz, obsidian);
                canvas.set(dx, DECK_Y + 20, dz, if dx == 0 && dz == 0 { glow } else { glass_orange });
            }
        }
    }
    canvas.set(0, DECK_Y + 21, 0, glow);
    canvas.set(0, DECK_Y + 22, 0, glass_red);

    // 4 Emerald Generators on sunken central caldera terrace at (±7, DECK_Y, ±7)
    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in [(7, -7), (7, 7), (-7, 7), (-7, -7)] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, obsidian));
        let rx = ex + ex.signum() * 5;
        let rz = ez + ez.signum() * 5;
        build_stone_lantern(&mut canvas, rx, DECK_Y + 3, rz, nb_fence, glow, nb_slab);
    }

    // --- 4 Cardinal Volcanic Horn Caldera Diamond Islands at (0, ±48), (±48, 0) ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in paired_cardinal_diamond_centers(48).iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 4.8, 4.8, 11, 260 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                obsidian
            } else if (lx + lz).rem_euclid(3) == 0 {
                coal
            } else {
                nether_brick
            }
        });
        for &(ox, oz) in &[(2, 0), (-2, 0), (0, 2), (0, -2)] {
            canvas.place_sealed_lava(dx + ox, dy_isl - 1, dz + oz, 1, obsidian);
        }
        // 4 Inward-curving obsidian volcanic horns at the 4 diagonal corners rising to dy = +8!
        for &(sx, sz) in &[(1i32, 1i32), (-1, 1), (1, -1), (-1, -1)] {
            ensure_column_foundation(&mut canvas, dx + sx * 3, dy_isl, dz + sz * 3, obsidian, strata, 3);
            for h in 1i32..=5 {
                canvas.set(dx + sx * 3, dy_isl + h, dz + sz * 3, if h == 3 { clay_red } else { obsidian });
            }
            for h in 5i32..=7 {
                canvas.set(dx + sx * 2, dy_isl + h, dz + sz * 2, obsidian);
            }
            canvas.set(dx + sx * 2, dy_isl + 8, dz + sz * 2, glass_orange);
            canvas.set(dx + sx * 2, dy_isl + 9, dz + sz * 2, glow);
        }
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, clay_black));
    }

    // --- 8 Paired Side-Rush Fortified Volcanic Twin-Bastion Bases (R=64, P=29) ---
    let mut teams = Vec::with_capacity(8);
    for (idx, (color, frame)) in paired_eight_team_frames(DECK_Y, 64, 29).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);

        // Unique 2D Deck: Jagged Volcanic Hex-Crag Bastion with angular flank prows!
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -10,
            8,
            -8,
            8,
            12,
            360 + idx as u32,
            strata,
            |f, s| {
                if (-6..=1).contains(&f) {
                    s.abs() <= 8
                } else if f < -6 {
                    s.abs() <= 7
                } else if f <= 5 {
                    s.abs() <= 6
                } else {
                    s.abs() <= 4
                }
            },
            |f, s| {
                if f == 8 || f == -10 || s.abs() == 8 {
                    obsidian
                } else if s.abs() <= 1 && f >= -2 {
                    nether_brick
                } else if (f + s).rem_euclid(4) == 0 {
                    cracked_sb
                } else {
                    stone_brick
                }
            },
        );

        // Sealed magma veins glowing safely under orange glass strips along walkways!
        for f_pos in -3i32..=1 {
            for &s in &[-4, 4] {
                let p = frame.pos(f_pos, -1, s);
                canvas.place_sealed_lava(p.x, p.y, p.z, 1, obsidian);
            }
        }

        // Unique 3D Architecture: Fortified TWIN-TOWER Volcanic Bunker with Open-Sky Center Forge Hearth!
        // TWO separate massive obsidian towers at s = -7..-4 and s = +4..+7 (f = -10..-6, dy = 1..=10)!
        for &s_sign in &[-1i32, 1i32] {
            for dy in 1i32..=9 {
                for f_pos in -10i32..=-6 {
                    for s_off in 4i32..=7 {
                        let s = s_sign * s_off;
                        let on_edge = f_pos == -10 || f_pos == -6 || s_off == 4 || s_off == 7;
                        if !on_edge {
                            frame.set(&mut canvas, f_pos, dy, s, nether_brick);
                            continue;
                        }
                        let is_corner = (f_pos == -10 || f_pos == -6) && (s_off == 4 || s_off == 7);
                        let mat = if is_corner {
                            obsidian
                        } else if dy == 9 {
                            if (f_pos + s_off) % 2 == 0 { obsidian } else { nb_slab }
                        } else if dy == 4 && s_off == 5 {
                            team_clay
                        } else if dy == 6 && f_pos == -6 {
                            glow
                        } else {
                            nether_brick
                        };
                        frame.set(&mut canvas, f_pos, dy, s, mat);
                    }
                }
            }
            // Brazier flame spires & Wither-skeleton skulls crowning each bunker tower!
            frame.set(&mut canvas, -8, 10, s_sign * 5, obsidian);
            frame.set(&mut canvas, -8, 11, s_sign * 5, glow);
            frame.set(&mut canvas, -8, 12, s_sign * 5, glass_red);
            frame.set(&mut canvas, -6, 9, s_sign * 4, obsidian);
            frame.place_floor_skull(&mut canvas, -6, 10, s_sign * 4, 1, LocalDir::Forward);
            // Jagged volcanic flank spikes & front ember braziers
            frame.set(&mut canvas, -2, 1, s_sign * 8, obsidian);
            frame.set(&mut canvas, -2, 2, s_sign * 8, cobble_wall);
            frame.set(&mut canvas, -2, 3, s_sign * 8, glow);
            frame.set(&mut canvas, 5, 1, s_sign * 5, cobble);
            frame.set(&mut canvas, 5, 2, s_sign * 5, nb_fence);
            frame.set(&mut canvas, 5, 3, s_sign * 5, glow);
            frame.set(&mut canvas, 5, 4, s_sign * 5, nb_slab);
            frame.set(&mut canvas, 1, 1, s_sign * 7, quartz);
        }
        // Low rear caldera retaining wall + overhead battle-bridge catwalk linking the twin towers (open sky at s=-3..+3!)
        for s in -3i32..=3 {
            for dy in 1i32..=3 {
                frame.set(&mut canvas, -10, dy, s, if dy == 2 && s.abs() <= 1 { iron_bars } else { obsidian });
            }
            frame.set(&mut canvas, -8, 5, s, obsidian);
            frame.set(&mut canvas, -7, 5, s, if s == 0 { glass_orange } else { nether_brick });
            frame.set(&mut canvas, -6, 5, s, obsidian);
            if s.abs() == 2 {
                frame.set(&mut canvas, -6, 6, s, nb_fence);
            }
        }

        support_base_foundations(&mut canvas, &frame, -10, 8, -8, 8, obsidian, strata);
        teams.push(stamp_team_essentials(
            &mut canvas,
            &frame,
            color,
            TeamEssentialsLayout::STANDARD_RECT,
            nether_brick,
            glow,
        ));
    }

    finalize_arena_world(
        "ember_caldera",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        14, // red volcanic glass
        1,  // orange magma accent
        obsidian,
        false,
        8.5,
        18.5,
        4.8,
    )
}

// ============================================================================
// 8. WINDMILL VALE — Pastoral Sky-Meadows & 4 Angled-Sail Windmills (Octagonal)
// ============================================================================
pub fn build_windmill_vale() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::PLAINS);

    let grass = BlockState::new(block::GRASS, 0);
    let dirt = BlockState::new(block::DIRT, 0);
    let stone = BlockState::new(block::STONE, 0);
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let oak_log = BlockState::new(block::LOG, 0);
    let oak_planks = BlockState::new(block::PLANKS, 0);
    let spruce_planks = BlockState::new(block::PLANKS, 1);
    let oak_slab = BlockState::new(block::WOODEN_SLAB, 0);
    let fence = BlockState::new(block::FENCE, 0);
    let hay = BlockState::new(block::HAY_BLOCK, 0);
    let glass_pane = BlockState::new(block::GLASS_PANE, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let poppy = BlockState::new(block::RED_FLOWER, 0);
    let dandelion = BlockState::new(block::YELLOW_FLOWER, 0);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: dirt,
        deep_primary: stone,
        deep_secondary: cobble,
        accent: stone_brick,
        tip: Some(cobble),
    };

    // --- Mid Island: Rolling Pastoral Meadow + Twin Capped Aqueducts + Grand Barn Tower (+22) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 18.0, 18.0, 12, 108, strata, |dx, dz, r| {
        if r > 0.90 {
            cobble
        } else if dx.abs() <= 2 || dz.abs() <= 2 {
            if (dx + dz).rem_euclid(3) == 0 {
                cobble
            } else {
                stone_brick
            }
        } else {
            grass
        }
    });

    // P0-4 FIX: Twin Capped Cobblestone Aqueducts flanking the Grand Barn cleanly at z = -8 and z = +8!
    // Each aqueduct runs x = -11..=+11 with solid stone-brick troughs & capped cistern headwalls at x = ±12 (ZERO water touching air!).
    for &aq_z in &[-8i32, 8i32] {
        for x in -12i32..=12 {
            if x.abs() == 12 || x % 4 == 0 {
                for dz in -1i32..=1 {
                    ensure_column_foundation(&mut canvas, x, DECK_Y, aq_z + dz, cobble, strata, 3);
                    for dy in 1i32..=6 {
                        if dz.abs() == 1 || x.abs() == 12 {
                            canvas.set(x, DECK_Y + dy, aq_z + dz, if dy == 6 { stone_brick } else { cobble });
                        }
                    }
                }
            }
            // Solid stone trough floor & solid side walls at DECK_Y + 6..=7
            canvas.set(x, DECK_Y + 6, aq_z - 1, stone_brick);
            canvas.set(x, DECK_Y + 6, aq_z, stone_brick);
            canvas.set(x, DECK_Y + 6, aq_z + 1, stone_brick);
            canvas.set(x, DECK_Y + 7, aq_z - 1, stone_brick);
            canvas.set(x, DECK_Y + 7, aq_z + 1, stone_brick);
            if x.abs() == 12 {
                // Solid cistern end-cap headwall sealing the water channel completely!
                canvas.set(x, DECK_Y + 7, aq_z, stone_brick);
                canvas.set(x, DECK_Y + 8, aq_z, glow);
                canvas.set(x, DECK_Y + 9, aq_z, oak_slab);
            } else {
                canvas.place_safe_water(x, DECK_Y + 7, aq_z, stone_brick);
            }
        }
    }

    // Grand Pastoral Barn & Bell Tower at (0, DECK_Y, 0) rising +22 blocks!
    // Bright open ground floor (central chandelier + floor lanterns) & solid-core upper loft (zero dark cavities!).
    canvas.set(0, DECK_Y, 0, glow);
    for dy in 1i32..=12 {
        let r: i32 = if dy <= 6 { 4 } else { 3 };
        for dx in -r..=r {
            for dz in -r..=r {
                let on_edge = dx.abs() == r || dz.abs() == r;
                if dy <= 5 && !on_edge {
                    if dy == 5 {
                        let cmat = if (dx == 0 && dz == 0) || (dx.abs() == 2 && dz.abs() == 2) {
                            glow
                        } else {
                            oak_planks
                        };
                        canvas.set(dx, DECK_Y + dy, dz, cmat);
                    }
                    continue;
                }
                if dy <= 3 && (dx.abs() <= 1 || dz.abs() <= 1) {
                    continue; // wide open 3-block barn arches on all 4 sides
                }
                if !on_edge {
                    canvas.set(dx, DECK_Y + dy, dz, oak_planks);
                    continue;
                }
                let is_corner = dx.abs() == r && dz.abs() == r;
                let mat = if is_corner {
                    oak_log
                } else if dy == 1 {
                    cobble
                } else if dy == 9 && (dx == 0 || dz == 0) {
                    glow
                } else if dy >= 7 {
                    oak_planks
                } else {
                    spruce_planks
                };
                canvas.set(dx, DECK_Y + dy, dz, mat);
            }
        }
    }
    let barn_frame = LocalFrame::new(0, DECK_Y, 0, Direction::South);
    build_pitched_roof(
        &mut canvas,
        &barn_frame,
        -4,
        4,
        -4,
        4,
        13,
        block::SPRUCE_STAIRS,
        oak_planks,
        oak_slab,
        false,
    );
    // Solid fill inside barn roof attic so zero light=0 attic cavities exist
    for dy in 13i32..=16 {
        let span = (16 - dy).max(0);
        for dx in -span..=span {
            for dz in -3i32..=3 {
                canvas.set_if_air(dx, DECK_Y + dy, dz, oak_planks);
            }
        }
    }
    for &(ox, oz) in &[(1, 1), (-1, 1), (1, -1), (-1, -1)] {
        for dy in 17i32..=20 {
            canvas.set(ox, DECK_Y + dy, oz, fence);
        }
    }
    canvas.set(0, DECK_Y + 19, 0, BlockState::new(block::GOLD_BLOCK, 0));
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            canvas.set(dx, DECK_Y + 21, dz, spruce_planks);
        }
    }
    canvas.set(0, DECK_Y + 22, 0, glow);

    // Pastoral meadow hay stacks, oak trees, and grass-backed wildflowers!
    for &(hx, hz) in &[(6, -4), (-6, 4), (4, 13), (-4, -13)] {
        ensure_column_foundation(&mut canvas, hx, DECK_Y, hz, grass, strata, 3);
        ensure_column_foundation(&mut canvas, hx + 1, DECK_Y, hz, grass, strata, 3);
        canvas.set(hx, DECK_Y + 1, hz, hay);
        canvas.set(hx + 1, DECK_Y + 1, hz, hay);
        canvas.set(hx, DECK_Y + 2, hz, hay);
    }
    for (tx, tz) in [(13, -4), (-13, 4), (9, 12), (-9, -12)] {
        ensure_column_foundation(&mut canvas, tx, DECK_Y, tz, grass, strata, 3);
        build_leafy_tree(&mut canvas, tx, DECK_Y + 1, tz, 5, 0, (tx * 17 + tz) as u32);
    }
    for &(fx, fz, fl) in &[
        (13, 3, poppy),
        (-13, -3, dandelion),
        (3, 13, dandelion),
        (-3, -13, poppy),
    ] {
        canvas.set(fx, DECK_Y, fz, grass);
        canvas.set(fx, DECK_Y + 1, fz, fl);
    }

    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in OCTAGONAL_EMERALD_OFFSETS {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, cobble));
    }

    // --- 4 Iconic Open-Arched Wooden Windmill Diamond Islands centered cleanly at OCTAGONAL_DIAMOND_CENTERS! ---
    let mut diamond_gens = Vec::with_capacity(4);
    let windmill_facing: [Direction; 4] = [
        Direction::West,
        Direction::North,
        Direction::East,
        Direction::South,
    ];
    for (idx, &(dx, dz)) in OCTAGONAL_DIAMOND_CENTERS.iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 5.2, 5.2, 10, 270 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                cobble
            } else if (lx + lz).rem_euclid(4) == 0 {
                stone_brick
            } else {
                grass
            }
        });
        // Lit open 4-arch Windmill straddling the central Diamond Generator (0.13 spread & ZERO light=0 cavities!)
        build_windmill_tower(&mut canvas, dx, dy_isl + 1, dz, windmill_facing[idx]);
        // Guarantee solid deck plinth under all 4 windmill corner columns
        for &(ox, oz) in &[(3, 3), (-3, 3), (3, -3), (-3, -3)] {
            ensure_column_foundation(&mut canvas, dx + ox, dy_isl, dz + oz, cobble, strata, 3);
        }
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, cobble));
    }

    // --- 8 Octagonal Pastoral Farmhouse + Stone Silo Bases (R_card=68, R_diag=48) ---
    let mut teams = Vec::with_capacity(8);
    for (idx, (color, frame)) in octagonal_eight_team_frames(DECK_Y).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_wool = BlockState::new(block::WOOL, wm);

        // Unique 2D Deck: Beveled Octagonal Meadow Hillock
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -9,
            8,
            -9,
            9,
            10,
            370 + idx as u32,
            strata,
            |f, s| f.abs().max(s.abs()) <= 8 && (f.abs() + s.abs()) <= 12,
            |f, s| {
                if f.abs() == 8 || s.abs() == 8 || (f.abs() + s.abs()) == 12 {
                    cobble
                } else if (f + s).rem_euclid(5) == 0 {
                    oak_planks
                } else {
                    grass
                }
            },
        );

        // Unique 3D Architecture: Round Cobble Grain Silo Tower on LEFT + Orthogonal Timber Cottage on RIGHT!
        // 1. Stone Grain Silo Tower on Left Rear (f = -7..-4, s = -7..-4, dy = 1..=10)
        for dy in 1i32..=8 {
            for f_pos in -7i32..=-4 {
                for s in -7i32..=-4 {
                    let on_edge = f_pos == -7 || f_pos == -4 || s == -7 || s == -4;
                    if !on_edge {
                        frame.set(&mut canvas, f_pos, dy, s, hay);
                        continue;
                    }
                    let is_corner = (f_pos == -7 || f_pos == -4) && (s == -7 || s == -4);
                    let mat = if is_corner {
                        oak_log
                    } else if dy == 4 {
                        stone_brick
                    } else {
                        cobble
                    };
                    frame.set(&mut canvas, f_pos, dy, s, mat);
                }
            }
        }
        for f_pos in -7i32..=-4 {
            for s in -7i32..=-4 {
                frame.set(&mut canvas, f_pos, 9, s, spruce_planks);
            }
        }
        for f_pos in -6i32..=-5 {
            for s in -6i32..=-5 {
                frame.set(&mut canvas, f_pos, 10, s, oak_planks);
            }
        }
        frame.set(&mut canvas, -5, 11, -5, glow);

        // 2. Cozy Half-Timbered Farmhouse on Right Rear (f = -8..-5, s = -2..+6) with FRONT-TO-BACK roof ridge!
        for dy in 1i32..=4 {
            for s in -2i32..=6 {
                let mat = if s == -2 || s == 2 || s == 6 {
                    oak_log
                } else if dy == 1 {
                    cobble
                } else if dy == 2 && (s == 0 || s == 4) {
                    glass_pane
                } else {
                    oak_planks
                };
                frame.set(&mut canvas, -8, dy, s, mat);
            }
        }
        for &s in &[-2, 6] {
            for f_pos in -7i32..=-5 {
                for dy in 1i32..=4 {
                    frame.set(&mut canvas, f_pos, dy, s, if f_pos == -5 { oak_log } else { oak_planks });
                }
            }
        }
        build_pitched_roof(
            &mut canvas,
            &frame,
            -8,
            -5,
            -2,
            6,
            5,
            block::SPRUCE_STAIRS,
            oak_planks,
            oak_slab,
            false,
        );
        // Bright interior ceiling beam lantern under farmhouse gable
        frame.set(&mut canvas, -6, 7, 2, glow);
        frame.set(&mut canvas, -6, 9, 2, team_wool);

        // Hay cart, grass-backed wildflowers (ZERO flowers on planks!), potted flowers, lanterns & signpost!
        frame.set_hay(&mut canvas, -2, 1, -6, LocalAxis::Y);
        frame.set_hay(&mut canvas, -1, 1, -6, LocalAxis::Forward);
        frame.set(&mut canvas, -2, 2, -6, hay);
        frame.set(&mut canvas, -2, 1, 6, oak_log);
        frame.place_flower_pot(&mut canvas, -2, 2, 6, "minecraft:yellow_flower", 0);
        frame.place_standing_sign(
            &mut canvas,
            1,
            1,
            -6,
            LocalDir::Right,
            ["Windmill Vale", "Fresh Wheat!", "a05777MC", ""],
        );
        // P0-7 FIX: Explicitly guarantee GRASS soil beneath poppy & dandelion!
        frame.set(&mut canvas, 1, 0, 6, grass);
        frame.set(&mut canvas, 2, 0, 6, grass);
        frame.set(&mut canvas, 1, 1, 6, poppy);
        frame.set(&mut canvas, 2, 1, 6, dandelion);
        for &s in &[-5, 5] {
            let lp = frame.pos(5, 1, s);
            build_stone_lantern(&mut canvas, lp.x, lp.y, lp.z, fence, glow, oak_slab);
        }

        support_base_foundations(&mut canvas, &frame, -9, 8, -9, 9, cobble, strata);
        teams.push(stamp_team_essentials(
            &mut canvas,
            &frame,
            color,
            TeamEssentialsLayout::OCTAGONAL_ROUND,
            oak_planks,
            glow,
        ));
    }

    finalize_arena_world(
        "windmill_vale",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        5, // lime meadow glass
        4, // golden hay accent
        oak_planks,
        false,
        8.8,
        18.0,
        5.2,
    )
}
