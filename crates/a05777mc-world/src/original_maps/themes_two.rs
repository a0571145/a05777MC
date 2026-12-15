//! The 4 distinct 2-team 4v4 original themed BedWars worlds (`4v4` and 4v4 `Rush`):
//! 15. `twin_keeps` — Mirrored medieval stone castles facing across a tournament bridge (180° flank diamonds)
//! 16. `oasis_duel` — Desert canyon oasis with striped merchant canopies & twin obelisks (Side-by-Side 4v4 + Rush)
//! 17. `glacier_rift` — Twin frozen ice-ridge fortresses facing across a glacial crystal arch (180° flank diamonds)
//! 18. `crimson_sanctum` — Gothic nether-brick & quartz cathedrals with rose windows (180° flank diamonds)

use super::primitives::{
    biome, build_frame_arch, build_leafy_tree, build_palm_tree, build_pine_tree,
    build_pitched_roof, build_stone_lantern, build_sweeping_buttress, ensure_column_foundation,
    sculpt_framed_island, sculpt_round_island, stamp_generator_pad, stamp_team_essentials,
    support_base_foundations, two_team_frames, two_team_side_by_side_frames, LocalDir, LocalFrame,
    MapCanvas, StrataPalette, TeamEssentialsLayout,
};
use super::{finalize_arena_world, finalize_arena_world_at_mid, BuiltArenaWorld};
use crate::block;
use a05777mc_types::{BlockState, Direction};

// ============================================================================
// 15. TWIN KEEPS — Mirrored Medieval Stone Castles & Tournament Bridge (4v4)
// ============================================================================
pub fn build_twin_keeps() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::PLAINS);

    let grass = BlockState::new(block::GRASS, 0);
    let dirt = BlockState::new(block::DIRT, 0);
    let stone = BlockState::new(block::STONE, 0);
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let sb_reg = BlockState::new(block::STONE_BRICK, 0);
    let sb_mossy = BlockState::new(block::STONE_BRICK, 1);
    let sb_cracked = BlockState::new(block::STONE_BRICK, 2);
    let sb_slab = BlockState::new(block::STONE_SLAB, 5);
    let oak_log = BlockState::new(block::LOG, 0);
    let oak_planks = BlockState::new(block::PLANKS, 0);
    let spruce_planks = BlockState::new(block::PLANKS, 1);
    let oak_fence = BlockState::new(block::FENCE, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: dirt,
        deep_primary: stone,
        deep_secondary: cobble,
        accent: sb_mossy,
        tip: Some(cobble),
    };

    // --- Mid Island: Elongated Rectangular Medieval Tournament Bridge (23x19, unique Mid silhouette!) ---
    let mid_f = LocalFrame::new(0, DECK_Y, 0, Direction::South);
    sculpt_framed_island(
        &mut canvas,
        &mid_f,
        -9,
        9,
        -11,
        11,
        12,
        1501,
        strata,
        |f, s| (9 - f.abs()) + (11 - s.abs()) >= 2,
        |f, s| {
            if f.abs() == 9 || s.abs() == 11 {
                sb_reg
            } else if f.abs() <= 2 || s.abs() <= 2 {
                if (f + s).rem_euclid(3) == 0 {
                    sb_cracked
                } else {
                    sb_reg
                }
            } else if (f + s).rem_euclid(5) == 0 {
                cobble
            } else {
                grass
            }
        },
    );

    // Arched Medieval Tournament Pavilion in center of Mid (open PvP arena underneath, bright ceiling!)
    canvas.set(0, DECK_Y, 0, glow);
    for &(px, pz) in &[(-5, -5), (5, -5), (-5, 5), (5, 5)] {
        for dy in 1i32..=8 {
            canvas.set(px, DECK_Y + dy, pz, if dy == 1 || dy == 8 { sb_reg } else { oak_log });
        }
        canvas.set(px, DECK_Y + 9, pz, glow);
    }
    build_frame_arch(&mut canvas, &mid_f, -5, 1, 5, 7, sb_reg, spruce_planks, block::STONE_BRICK_STAIRS);
    build_frame_arch(&mut canvas, &mid_f, 5, 1, 5, 7, sb_reg, spruce_planks, block::STONE_BRICK_STAIRS);
    build_pitched_roof(
        &mut canvas,
        &mid_f,
        -6,
        6,
        -6,
        6,
        9,
        block::SPRUCE_STAIRS,
        oak_planks,
        sb_slab,
        false,
    );
    // Bright pavilion ridge ceiling & solid attic fill (zero dark attic cavities!)
    for dy in 10i32..=13 {
        let span = (13 - dy).max(0);
        for dx in -span..=span {
            for dz in -5i32..=5 {
                canvas.set_if_air(dx, DECK_Y + dy, dz, if dy == 10 && dx == 0 && dz % 3 == 0 { glow } else { oak_planks });
            }
        }
    }
    for dy in 15i32..=17 {
        canvas.set(0, DECK_Y + dy, 0, if dy == 17 { gold } else { oak_fence });
    }
    canvas.set(0, DECK_Y + 18, 0, glow);

    // 2 Symmetric Emerald Podiums at (±8, DECK_Y, 0)
    let mut emerald_gens = Vec::with_capacity(2);
    for ex in [-8, 8] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, 0, emerald, sb_reg));
        for &lz in &[-4, 4] {
            let lx = ex + ex.signum() * 2;
            ensure_column_foundation(&mut canvas, lx, DECK_Y, lz, sb_reg, strata, 3);
            build_stone_lantern(&mut canvas, lx, DECK_Y + 1, lz, cobble_wall, glow, sb_slab);
        }
    }

    // --- 2 Opposing 180°-Rotational Flank Watchtower Diamond Islands at (+35, -19) & (-35, +19) ---
    // Exact 0.00 spread, Team<->Dia ~ 28.5, Team<->Mid = 30.0, Dia<->Mid ~ 21.5!
    let mut diamond_gens = Vec::with_capacity(2);
    for (idx, &(dx, dz)) in [(35i32, -19i32), (-35i32, 19i32)].iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 5.4, 5.4, 11, 1520 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                sb_reg
            } else if (lx + lz).rem_euclid(3) == 0 {
                cobble
            } else {
                grass
            }
        });
        let sx = dx.signum();
        let tx = dx + sx * 2;
        // Fortified medieval stone watchtower behind diamond pedestal (bright lit ground alcove + solid upper shaft!)
        for dy in 1i32..=10 {
            for lx in -2i32..=2 {
                for lz in -2i32..=2 {
                    let on_edge = lx.abs() == 2 || lz.abs() == 2;
                    if dy <= 4 && !on_edge {
                        if dy == 4 {
                            canvas.set(tx + lx, dy_isl + dy, dz + lz, if lx == 0 && lz == 0 { glow } else { oak_planks });
                        }
                        continue;
                    }
                    if dy <= 3 && lx == -sx * 2 && lz.abs() <= 1 {
                        continue; // wide open lit watchtower archway facing diamond pad
                    }
                    if !on_edge {
                        canvas.set(tx + lx, dy_isl + dy, dz + lz, sb_reg);
                        continue;
                    }
                    let mat = if lx.abs() == 2 && lz.abs() == 2 {
                        oak_log
                    } else if dy == 10 {
                        if (lx + lz).rem_euclid(2) == 0 { sb_reg } else { sb_slab }
                    } else {
                        sb_reg
                    };
                    canvas.set(tx + lx, dy_isl + dy, dz + lz, mat);
                }
            }
        }
        for lx in -2i32..=2 {
            for lz in -2i32..=2 {
                ensure_column_foundation(&mut canvas, tx + lx, dy_isl, dz + lz, sb_reg, strata, 3);
            }
        }
        canvas.set(tx, dy_isl + 11, dz, oak_fence);
        canvas.set(tx, dy_isl + 12, dz, glow);
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx - sx * 2, dy_isl, dz, diamond, sb_reg));
    }

    // 6 Unique Scenic Floating Medieval Ruined-Arch Watch Crags framing the skyline (>= 34 chunks!)
    for (idx, &(sx, sz)) in [
        (50, -50),
        (50, 50),
        (-50, 50),
        (-50, -50),
        (56, 18),
        (-56, -18),
    ]
    .iter()
    .enumerate()
    {
        sculpt_round_island(&mut canvas, sx, DECK_Y + 5, sz, 3.6, 2.8, 9, 1580 + idx as u32, strata, |lx, lz, _| {
            if (lx + lz).rem_euclid(3) == 0 { sb_mossy } else { grass }
        });
        for &ox in &[-2, 2] {
            for h in 1i32..=4 {
                canvas.set(sx + ox, DECK_Y + 5 + h, sz, if h == 4 { sb_reg } else { sb_cracked });
            }
        }
        for ox in -2i32..=2 {
            canvas.set(sx + ox, DECK_Y + 10, sz, if ox == 0 { glow } else { sb_reg });
        }
    }

    // --- 2 Mirrored Medieval Castle Keeps (R = 48 -> 30-block bridge to Mid, 29-block to Diamond!) ---
    let mut teams = Vec::with_capacity(2);
    for (idx, (color, frame)) in two_team_frames(DECK_Y, 48).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);

        // Unique 2D Deck: Full Square-Bastion Medieval Castle Keep (ZERO rear chamfer under watchtowers!)
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -10,
            9,
            -9,
            9,
            12,
            1540 + idx as u32,
            strata,
            |f, s| {
                if f <= 6 {
                    true
                } else {
                    (9 - f) + (9 - s.abs()) >= 2
                }
            },
            |f, s| {
                if f == 9 || f == -10 || s.abs() == 9 {
                    sb_reg
                } else if s.abs() <= 1 && f >= -2 {
                    cobble
                } else if (f + s).rem_euclid(4) == 0 {
                    sb_mossy
                } else {
                    grass
                }
            },
        );

        // Castle Curtain Wall + Portcullis Gatehouse + Twin Illuminated Crenellated Watchtowers (+16)!
        for dy in 1i32..=7 {
            for s in -8i32..=8 {
                let mat = if s.abs() == 8 {
                    sb_reg
                } else if dy == 7 {
                    if s % 2 == 0 { sb_reg } else { sb_slab }
                } else if dy == 3 && s.abs() <= 2 {
                    iron_bars
                } else if dy == 5 && s.abs() == 3 {
                    team_clay
                } else {
                    sb_cracked
                };
                frame.set(&mut canvas, -10, dy, s, mat);
            }
        }
        // Twin flanking castle watchtowers at s = ±6..±9, f = -9..-6 rising to dy = 16!
        // P1-4 FIX: Bright interior glowstone floor & ceiling sconces inside BOTH watchtowers + solid upper shaft!
        for &s_sign in &[-1i32, 1i32] {
            for dy in 1i32..=12 {
                for f_pos in -9i32..=-6 {
                    for s_off in 6i32..=9 {
                        let s = s_sign * s_off;
                        let on_edge = f_pos == -9 || f_pos == -6 || s_off == 6 || s_off == 9;
                        if dy <= 4 && !on_edge {
                            if dy == 4 {
                                frame.set(&mut canvas, f_pos, dy, s, glow);
                            }
                            continue;
                        }
                        if on_edge {
                            if dy <= 3 && f_pos == -6 && (s_off == 7 || s_off == 8) {
                                continue; // wide 2-block lit watchtower doorway
                            }
                            let mat = if (f_pos == -9 || f_pos == -6) && (s_off == 6 || s_off == 9) {
                                oak_log
                            } else if dy == 12 {
                                if (f_pos + s_off) % 2 == 0 { sb_reg } else { sb_slab }
                            } else {
                                sb_reg
                            };
                            frame.set(&mut canvas, f_pos, dy, s, mat);
                        } else {
                            // Solid stone core above dy = 4 -> ZERO dark cavities inside upper watchtower!
                            frame.set(&mut canvas, f_pos, dy, s, sb_reg);
                        }
                    }
                }
            }
            // Bright floor glowstone inside watchtower ground room (same chunk as tower!)
            frame.set(&mut canvas, -8, 0, s_sign * 7, glow);
            frame.set(&mut canvas, -7, 0, s_sign * 8, glow);
            // Conical timber spire cap on each watchtower (dy = 13..=16)
            for f_pos in -8i32..=-7 {
                for s_off in 7i32..=8 {
                    frame.set(&mut canvas, f_pos, 13, s_sign * s_off, spruce_planks);
                    frame.set(&mut canvas, f_pos, 14, s_sign * s_off, oak_planks);
                }
            }
            frame.set(&mut canvas, -7, 15, s_sign * 7, oak_fence);
            frame.set(&mut canvas, -7, 16, s_sign * 7, glow);
            // P0-6 FIX: Standing banners cleanly on top of clear rear curtain-wall stone merlons (dy=8, pure AIR at dy=9!)
            frame.set(&mut canvas, -10, 7, s_sign * 4, sb_reg);
            frame.place_banner(&mut canvas, -10, 8, s_sign * 4, LocalDir::Forward, wm, &[("cbo", 0)]);
            // Front courtyard brazier bollards
            frame.set(&mut canvas, 7, 1, s_sign * 7, sb_reg);
            frame.set(&mut canvas, 7, 2, s_sign * 7, cobble_wall);
            frame.set(&mut canvas, 7, 3, s_sign * 7, glow);
            frame.set(&mut canvas, 7, 4, s_sign * 7, sb_slab);
        }
        build_frame_arch(&mut canvas, &frame, -6, 1, 5, 6, sb_reg, spruce_planks, block::STONE_BRICK_STAIRS);
        for s in -3i32..=3 {
            frame.set(&mut canvas, -6, 5, s, iron_bars);
        }
        frame.place_wall_sign(
            &mut canvas,
            -9,
            2,
            0,
            LocalDir::Forward,
            ["TWIN KEEPS", "Tournament 4v4", "a05777MC", ""],
        );
        let tp = frame.pos(1, 1, -8);
        build_leafy_tree(&mut canvas, tp.x, tp.y, tp.z, 5, 0, 1560 + idx as u32);

        support_base_foundations(&mut canvas, &frame, -10, 9, -9, 9, sb_reg, strata);
        let mut layout = TeamEssentialsLayout::STANDARD_RECT;
        layout.front_edge_f = 9;
        teams.push(stamp_team_essentials(&mut canvas, &frame, color, layout, sb_reg, glow));
    }

    finalize_arena_world(
        "twin_keeps",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        7,  // castle stone gray glass
        14, // tournament crimson accent
        sb_reg,
        false,
        9.0,
        11.0,
        5.4,
    )
}

// ============================================================================
// 16. OASIS DUEL — Desert Canyon Oasis & Twin Obelisks (Side-by-Side 4v4 + Rush!)
// ============================================================================
pub fn build_oasis_duel() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    const MID_Z: i32 = 6;
    let mut canvas = MapCanvas::new(biome::DESERT);

    let sand = BlockState::new(block::SAND, 0);
    let sandstone = BlockState::new(block::SANDSTONE, 0);
    let chiseled_ss = BlockState::new(block::SANDSTONE, 1);
    let smooth_ss = BlockState::new(block::SANDSTONE, 2);
    let red_ss = BlockState::new(block::RED_SANDSTONE, 0);
    let ss_slab = BlockState::new(block::STONE_SLAB, 1);
    let clay_orange = BlockState::new(block::STAINED_HARDENED_CLAY, 1);
    let clay_cyan = BlockState::new(block::STAINED_HARDENED_CLAY, 9);
    let clay_white = BlockState::new(block::STAINED_HARDENED_CLAY, 0);
    let wool_orange = BlockState::new(block::WOOL, 1);
    let wool_white = BlockState::new(block::WOOL, 0);
    let birch_fence = BlockState::new(block::BIRCH_FENCE, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glass_cyan = BlockState::new(block::STAINED_GLASS, 9);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: sandstone,
        deep_primary: red_ss,
        deep_secondary: smooth_ss,
        accent: clay_orange,
        tip: Some(red_ss),
    };

    // --- Mid Island: Terraced Oasis Pavilion centered at (0, MID_Z = +6), rx=14, rz=10 ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, MID_Z, 14.0, 10.0, 12, 1601, strata, |dx, dz, r| {
        if r > 0.88 {
            red_ss
        } else if dx.abs() <= 2 || dz.abs() <= 2 {
            smooth_ss
        } else if (dx + dz).rem_euclid(4) == 0 {
            clay_white
        } else {
            sand
        }
    });

    // Safe 1-block reflecting oasis pools tucked cleanly at (±6, MID_Z ± 4) — NEVER under pavilion columns!
    for &(px, pz) in &[(-6, MID_Z - 4), (6, MID_Z - 4), (-6, MID_Z + 4), (6, MID_Z + 4)] {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                if (dx == 0 || dz == 0) && (px + dx).abs() <= 10 && (pz + dz - MID_Z).abs() <= 6 {
                    canvas.place_safe_water(px + dx, DECK_Y, pz + dz, sandstone);
                }
            }
        }
    }
    // P0-1 FIX: Solid sandstone plinths under ALL 4 Oasis Pavilion columns at (±4, MID_Z ± 4) (ZERO columns on water!)
    for &(px, pz) in &[(-4, MID_Z - 4), (4, MID_Z - 4), (-4, MID_Z + 4), (4, MID_Z + 4)] {
        ensure_column_foundation(&mut canvas, px, DECK_Y, pz, chiseled_ss, strata, 4);
        canvas.set(px, DECK_Y, pz, chiseled_ss);
        for dy in 1i32..=8 {
            canvas.set(px, DECK_Y + dy, pz, if dy == 8 { gold } else { chiseled_ss });
        }
    }
    let mid_f = LocalFrame::new(0, DECK_Y, MID_Z, Direction::South);
    build_frame_arch(&mut canvas, &mid_f, -4, 1, 4, 7, smooth_ss, clay_cyan, block::SANDSTONE_STAIRS);
    build_frame_arch(&mut canvas, &mid_f, 4, 1, 4, 7, smooth_ss, clay_cyan, block::SANDSTONE_STAIRS);
    // Terraced sandstone & turquoise oasis canopy roof (dy = 9..=18) with lit underside!
    canvas.set(0, DECK_Y, MID_Z, sea_lantern);
    for step in 0i32..5 {
        let r: i32 = 5 - step;
        for dx in -r..=r {
            for dz in -r..=r {
                if dx.abs() == r || dz.abs() == r || step == 4 {
                    let mat = if step % 2 == 0 { smooth_ss } else { clay_cyan };
                    canvas.set(dx, DECK_Y + 9 + step * 2, MID_Z + dz, mat);
                    if step < 4 {
                        canvas.set(
                            dx,
                            DECK_Y + 10 + step * 2,
                            MID_Z + dz,
                            if (dx + dz).rem_euclid(2) == 0 { gold } else { glass_cyan },
                        );
                    }
                }
            }
        }
    }
    // Seal center skylight with bright sea lanterns
    canvas.set(0, DECK_Y + 17, MID_Z, sea_lantern);
    canvas.set(0, DECK_Y + 18, MID_Z, sea_lantern);
    canvas.set(0, DECK_Y + 19, MID_Z, gold);
    build_palm_tree(&mut canvas, -10, DECK_Y + 1, MID_Z - 4, 6, 1, 1);
    build_palm_tree(&mut canvas, 10, DECK_Y + 1, MID_Z + 4, 6, -1, -1);

    // 2 Symmetric Emerald Pedestals at (±9, DECK_Y, MID_Z)
    let mut emerald_gens = Vec::with_capacity(2);
    for ex in [-9, 9] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, MID_Z, emerald, smooth_ss));
    }

    // --- 2 Symmetric Flank Twin Sandstone Obelisk Diamond Islands at (-44, -4) & (+44, -4) ---
    // Exact X-mirror symmetry (0.00 spread): Team<->Dia = 26, Team<->Mid = 31, Dia<->Mid = 26, Red<->Blue = 32!
    let mut diamond_gens = Vec::with_capacity(2);
    for (idx, &dx) in [-44i32, 44i32].iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        let dz = -4i32;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 5.4, 5.4, 11, 1620 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                red_ss
            } else if (lx + lz).rem_euclid(3) == 0 {
                smooth_ss
            } else {
                sand
            }
        });
        let sx = dx.signum();
        for &oz in &[-3, 3] {
            ensure_column_foundation(&mut canvas, dx + sx * 3, dy_isl, dz + oz, sandstone, strata, 3);
            ensure_column_foundation(&mut canvas, dx + sx * 2, dy_isl, dz + oz, sandstone, strata, 3);
            for h in 1i32..=14 {
                let mat = if h >= 13 {
                    gold
                } else if h % 4 == 0 {
                    red_ss
                } else {
                    smooth_ss
                };
                canvas.set(dx + sx * 3, dy_isl + h, dz + oz, mat);
                if h <= 7 {
                    canvas.set(dx + sx * 2, dy_isl + h, dz + oz, sandstone);
                }
            }
            canvas.set(dx + sx * 3, dy_isl + 15, dz + oz, glow);
        }
        build_palm_tree(&mut canvas, dx + sx * 3, dy_isl + 1, dz, 6, -sx, 0);
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx - sx * 2, dy_isl, dz, diamond, clay_cyan));
    }

    // 4 Unique Scenic Flat-Topped Desert Canyon Mesa Pillars at (±52, +34) & (±52, -40) (>= 30 chunks!)
    for (idx, &(sx, sz)) in [(52, 34), (-52, 34), (52, -40), (-52, -40)].iter().enumerate() {
        sculpt_round_island(&mut canvas, sx, DECK_Y + 4, sz, 3.8, 3.2, 9, 1680 + idx as u32, strata, |lx, lz, _| {
            if (lx + lz).rem_euclid(3) == 0 { red_ss } else { smooth_ss }
        });
        for ox in -1i32..=1 {
            canvas.set(sx + ox, DECK_Y + 5, sz, clay_orange);
            canvas.set(sx + ox, DECK_Y + 6, sz, smooth_ss);
        }
        canvas.set(sx, DECK_Y + 7, sz, sea_lantern);
        canvas.set(sx, DECK_Y + 8, sz, ss_slab);
    }

    // --- 2 Side-by-Side Desert Caravanserai Bases at (-24, -42) & (+24, -42) facing South (Rush front_margin = 3!) ---
    let mut teams = Vec::with_capacity(2);
    for (idx, (color, frame)) in two_team_side_by_side_frames(DECK_Y, 24, -42).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_wool = BlockState::new(block::WOOL, wm);

        // Unique 2D Deck: Rounded Desert Caravanserai Terrace with wide Rush-ready front apron (f = -10..=+10)!
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -10,
            10,
            -8,
            8,
            11,
            1640 + idx as u32,
            strata,
            |f, s| {
                if (-7..=6).contains(&f) {
                    s.abs() <= 8
                } else {
                    s.abs() <= 6
                }
            },
            |f, s| {
                if f == 10 || f == -10 || s.abs() == 8 || (f > 6 && s.abs() == 6) {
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

        // Unique 3D Architecture: Twin Striped Desert Merchant Tent Canopies framing a Central Sun-Portal Dome!
        // Central sandstone & turquoise portal archway behind forge (f = -10..-8, s = -2..+2, dy = 1..=9)
        for dy in 1i32..=6 {
            for s in -2i32..=2 {
                let mat = if s.abs() == 2 {
                    chiseled_ss
                } else if dy == 6 {
                    gold
                } else if dy == 5 {
                    clay_cyan
                } else {
                    smooth_ss
                };
                frame.set(&mut canvas, -10, dy, s, mat);
            }
        }
        // Small gilded caravanserai dome cap over center rear portal (f = -10..-8, s = -2..+2, dy = 7..=9)
        for f_pos in -10i32..=-8 {
            for s in -2i32..=2 {
                frame.set(&mut canvas, f_pos, 7, s, clay_cyan);
                if f_pos == -9 && s.abs() <= 1 {
                    frame.set(&mut canvas, f_pos, 8, s, gold);
                }
            }
        }
        frame.set(&mut canvas, -9, 9, 0, sea_lantern);

        // Twin Open-Air Striped Merchant Tent Canopies on Left (s = -8..-3) & Right (s = +3..+8), f = -7..-2!
        for &s_sign in &[-1i32, 1i32] {
            for &(fp, sp) in &[(-7, 3), (-7, 7), (-2, 3), (-2, 7)] {
                for dy in 1i32..=4 {
                    frame.set(&mut canvas, fp, dy, s_sign * sp, if dy == 1 { chiseled_ss } else { birch_fence });
                }
            }
            for f_pos in -7i32..=-2 {
                for s_off in 3i32..=7 {
                    let wave = if s_off % 2 == 0 { 5 } else { 6 };
                    let stripe = if f_pos.rem_euclid(2) == 0 {
                        team_wool
                    } else if s_off == 5 {
                        wool_orange
                    } else {
                        wool_white
                    };
                    frame.set(&mut canvas, f_pos, wave, s_sign * s_off, stripe);
                }
            }
            // Sculpted oasis palms on outer rear corners + glowing courtyard lanterns + potted cacti & silk pennants!
            let pp = frame.pos(-6, 1, s_sign * 8);
            ensure_column_foundation(&mut canvas, pp.x, DECK_Y, pp.z, sandstone, strata, 3);
            build_palm_tree(&mut canvas, pp.x, pp.y, pp.z, 6, 0, 0);
            frame.set(&mut canvas, 8, 1, s_sign * 5, chiseled_ss);
            frame.place_banner(&mut canvas, 8, 2, s_sign * 5, LocalDir::Forward, wm, &[("ts", 1)]);
            frame.set(&mut canvas, 3, 1, s_sign * 7, smooth_ss);
            frame.place_flower_pot(&mut canvas, 3, 2, s_sign * 7, "minecraft:cactus", 0);
            frame.set(&mut canvas, 5, 1, s_sign * 7, chiseled_ss);
            frame.set(&mut canvas, 5, 2, s_sign * 7, birch_fence);
            frame.set(&mut canvas, 5, 3, s_sign * 7, glow);
            frame.set(&mut canvas, 5, 4, s_sign * 7, ss_slab);
        }
        frame.place_wall_sign(
            &mut canvas,
            -9,
            2,
            0,
            LocalDir::Forward,
            ["OASIS BAZAAR", "Caravanserai 4v4", "a05777MC", ""],
        );

        support_base_foundations(&mut canvas, &frame, -10, 10, -8, 8, sandstone, strata);
        let mut layout = TeamEssentialsLayout::RUSH_RECT;
        layout.front_edge_f = 10;
        teams.push(stamp_team_essentials(&mut canvas, &frame, color, layout, smooth_ss, glow));
    }

    finalize_arena_world_at_mid(
        "oasis_duel",
        canvas,
        DECK_Y,
        (0, MID_Z),
        teams,
        diamond_gens,
        emerald_gens,
        9, // turquoise oasis glass
        4, // desert gold accent
        smooth_ss,
        true,
        9.0,
        12.0,
        5.4,
    )
}

// ============================================================================
// 17. GLACIER RIFT — Frozen Ice-Ridge Fortresses & Sweeping Glacial Arch (4v4)
// ============================================================================
pub fn build_glacier_rift() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::ICE_PLAINS);

    let snow = BlockState::new(block::SNOW_BLOCK, 0);
    let packed_ice = BlockState::new(block::PACKED_ICE, 0);
    let ice = BlockState::new(block::ICE, 0);
    let stone = BlockState::new(block::STONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let spruce_log = BlockState::new(block::LOG, 1);
    let spruce_planks = BlockState::new(block::PLANKS, 1);
    let spruce_slab = BlockState::new(block::WOODEN_SLAB, 1);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let glass_lb = BlockState::new(block::STAINED_GLASS, 3);
    let glass_blue = BlockState::new(block::STAINED_GLASS, 11);
    let glass_white = BlockState::new(block::STAINED_GLASS, 0);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: packed_ice,
        deep_primary: stone,
        deep_secondary: packed_ice,
        accent: snow,
        tip: Some(glass_lb),
    };

    // --- Mid Island: Faceted Diamond-Hex Glacial Ice-Sheet (unique Mid silhouette!) + Crystal Arch (+21) ---
    let mid_f = LocalFrame::new(0, DECK_Y, 0, Direction::South);
    sculpt_framed_island(
        &mut canvas,
        &mid_f,
        -9,
        9,
        -12,
        12,
        13,
        1701,
        strata,
        |f, s| (f64::from(f.abs()) / 9.5 + f64::from(s.abs()) / 12.5) <= 1.28,
        |f, s| {
            let rim = (f64::from(f.abs()) / 9.5 + f64::from(s.abs()) / 12.5) > 1.12;
            if rim {
                stone_brick
            } else if f.abs() <= 2 || s.abs() <= 2 {
                if (f + s).rem_euclid(3) == 0 { ice } else { packed_ice }
            } else if (f + s).rem_euclid(4) == 0 {
                packed_ice
            } else {
                snow
            }
        },
    );
    for dx in -12i32..=12 {
        for dz in -9i32..=9 {
            if canvas.get(dx, DECK_Y, dz) == ice {
                canvas.set(dx, DECK_Y - 1, dz, sea_lantern);
            }
        }
    }

    // Sweeping 21-Block Translucent Glacial Crystal Arch spanning West (-11) to East (+11) over Mid!
    for &(ux, uz) in &[(1.0, 0.0), (-1.0, 0.0)] {
        build_sweeping_buttress(&mut canvas, 0, DECK_Y + 1, -1, ux, uz, 11.5, 0.0, 19.0, packed_ice, glass_lb);
        build_sweeping_buttress(&mut canvas, 0, DECK_Y + 1, 0, ux, uz, 11.5, 0.0, 20.0, glass_lb, sea_lantern);
        build_sweeping_buttress(&mut canvas, 0, DECK_Y + 1, 1, ux, uz, 11.5, 0.0, 19.0, packed_ice, glass_blue);
    }
    canvas.set(0, DECK_Y + 21, 0, sea_lantern);
    for &(tx, tz) in &[(-6, -5), (6, 5), (-6, 5), (6, -5)] {
        ensure_column_foundation(&mut canvas, tx, DECK_Y, tz, snow, strata, 3);
        build_pine_tree(&mut canvas, tx, DECK_Y + 1, tz, 6, true);
    }

    let mut emerald_gens = Vec::with_capacity(2);
    for ex in [-8, 8] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, 0, emerald, quartz));
    }

    // --- 2 Opposing 180°-Rotational Flank Glacial Pine Diamond Outposts at (+34, -20) & (-34, +20) ---
    let mut diamond_gens = Vec::with_capacity(2);
    for (idx, &(dx, dz)) in [(34i32, -20i32), (-34i32, 20i32)].iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 5.4, 5.4, 12, 1720 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                packed_ice
            } else if (lx + lz).rem_euclid(3) == 0 {
                stone_brick
            } else {
                snow
            }
        });
        let sx = dx.signum();
        for &oz in &[-3, 3] {
            ensure_column_foundation(&mut canvas, dx + sx * 2, dy_isl, dz + oz, snow, strata, 3);
            build_pine_tree(&mut canvas, dx + sx * 2, dy_isl + 1, dz + oz, 6, true);
        }
        ensure_column_foundation(&mut canvas, dx + sx * 3, dy_isl, dz, packed_ice, strata, 3);
        for h in 1i32..=9 {
            canvas.set(dx + sx * 3, dy_isl + h, dz, if h >= 7 { glass_lb } else { packed_ice });
        }
        canvas.set(dx + sx * 3, dy_isl + 10, dz, sea_lantern);
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx - sx * 2, dy_isl, dz, diamond, packed_ice));
    }

    // 4 Unique Scenic Drifting Glacial Icebergs at (+46, +32), (-46, -32), (+24, +46), (-24, -46)
    for (idx, &(sx, sz)) in [(46, 32), (-46, -32), (24, 46), (-24, -46)].iter().enumerate() {
        sculpt_round_island(&mut canvas, sx, DECK_Y + 4, sz, 3.2, 3.2, 10, 1780 + idx as u32, strata, |lx, lz, _| {
            if (lx + lz).rem_euclid(2) == 0 { packed_ice } else { snow }
        });
        for h in 1i32..=5 {
            canvas.set(sx, DECK_Y + 4 + h, sz, if h >= 4 { glass_lb } else { packed_ice });
        }
        canvas.set(sx, DECK_Y + 10, sz, sea_lantern);
    }

    // --- 2 Jagged Split-Glacier Ice-Ridge Bases (R = 48 -> 30-block Mid, 29-block Dia!) ---
    let mut teams = Vec::with_capacity(2);
    for (idx, (color, frame)) in two_team_frames(DECK_Y, 48).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);

        // Unique 2D Deck: Swept Arrowhead Ice-Wedge Glacier Ridge with deep hanging crystal keel (max_depth = 15)!
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -10,
            9,
            -9,
            9,
            15,
            1740 + idx as u32,
            strata,
            |f, s| {
                if (-4..=1).contains(&f) {
                    s.abs() <= 9
                } else if f < -4 {
                    s.abs() <= 6
                } else {
                    s.abs() <= (9 - (f - 1) / 2).max(5)
                }
            },
            |f, s| {
                if f == 9 || f == -10 || s.abs() == 9 || (f < -4 && s.abs() == 6) {
                    packed_ice
                } else if s.abs() == 2 && (-4..=6).contains(&f) && f % 2 == 0 {
                    sea_lantern
                } else if s.abs() <= 1 && f >= -2 {
                    stone_brick
                } else if (f + s).rem_euclid(4) == 0 {
                    packed_ice
                } else {
                    snow
                }
            },
        );

        // Unique 3D Architecture: Sweeping Curved Glacial Ice-Cavern Arch & Faceted Crystal Ice Horns!
        // NO pitched roof, NO rectangular castle wall!
        // 1. Curved Ice-Cavern Vault Ribs arching from rear f = -10 to f = -5 (s = -6..+6)
        for f_pos in -10i32..=-5 {
            for s in -6i32..=6 {
                let arch_h = 8 - ((s.abs() * s.abs()) / 8);
                if f_pos == -10 {
                    for dy in 1..=arch_h.max(3) {
                        let mat = if dy == 3 && s.abs() <= 2 {
                            glass_white
                        } else if dy == 5 {
                            team_clay
                        } else if s.abs() >= 5 {
                            packed_ice
                        } else {
                            stone_brick
                        };
                        frame.set(&mut canvas, f_pos, dy, s, mat);
                    }
                } else if s.abs() == 6 {
                    for dy in 1..=arch_h.max(3) {
                        frame.set(&mut canvas, f_pos, dy, s, if dy % 2 == 0 { packed_ice } else { spruce_log });
                    }
                } else {
                    let mat = if s == 0 {
                        sea_lantern
                    } else if f_pos == -5 {
                        glass_lb
                    } else if (f_pos + s).rem_euclid(2) == 0 {
                        packed_ice
                    } else {
                        glass_blue
                    };
                    frame.set(&mut canvas, f_pos, arch_h.max(5), s, mat);
                }
            }
        }
        // 2. Towering Crystalline Ice-Horn Spires rising out of the outer glacier wings (f = -3, s = ±8..±9, dy = 1..=14)!
        // P0-3 FIX: Zero snow_layer on sea_lantern — crystal spires end in translucent glass_lb tips!
        for &s_sign in &[-1i32, 1i32] {
            for dy in 1i32..=13 {
                let mat = if dy <= 4 {
                    stone_brick
                } else if dy <= 9 {
                    packed_ice
                } else if dy == 12 {
                    sea_lantern
                } else {
                    glass_lb
                };
                frame.set(&mut canvas, -3, dy, s_sign * 8, mat);
                if dy <= 8 {
                    frame.set(&mut canvas, -2, dy, s_sign * 9, if dy >= 6 { glass_blue } else { packed_ice });
                }
            }
            frame.set(&mut canvas, -3, 14, s_sign * 8, glass_lb);
            // Frosted glacier lantern & Glacial Heraldic Banner cleanly on solid packed-ice pedestal!
            frame.set(&mut canvas, 6, 1, s_sign * 5, packed_ice);
            frame.place_banner(&mut canvas, 6, 2, s_sign * 5, LocalDir::Forward, wm, &[("gra", 3)]);
            frame.set(&mut canvas, 1, 1, s_sign * 8, stone_brick);
            frame.set(&mut canvas, 1, 2, s_sign * 8, cobble_wall);
            frame.set(&mut canvas, 1, 3, s_sign * 8, sea_lantern);
            frame.set(&mut canvas, 1, 4, s_sign * 8, spruce_slab);
            frame.set(&mut canvas, 0, 1, s_sign * 8, iron_bars);
            frame.set(&mut canvas, -6, 1, s_sign * 6, spruce_planks);
        }
        frame.place_wall_sign(
            &mut canvas,
            -9,
            2,
            0,
            LocalDir::Forward,
            ["GLACIER RIFT", "Frost Watch 4v4", "a05777MC", ""],
        );

        support_base_foundations(&mut canvas, &frame, -10, 9, -9, 9, packed_ice, strata);
        let mut layout = TeamEssentialsLayout::STANDARD_RECT;
        layout.front_edge_f = 9;
        teams.push(stamp_team_essentials(&mut canvas, &frame, color, layout, stone_brick, glow));
    }

    finalize_arena_world(
        "glacier_rift",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        3,  // glacial light-blue glass
        11, // deep ice blue accent
        packed_ice,
        false,
        9.0,
        11.0,
        5.4,
    )
}

// ============================================================================
// 18. CRIMSON SANCTUM — Gothic Nether-Brick & Quartz Cathedrals + Rose Windows (4v4)
// ============================================================================
pub fn build_crimson_sanctum() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::EXTREME_HILLS);

    let nether_brick = BlockState::new(block::NETHER_BRICK, 0);
    let nb_fence = BlockState::new(block::NETHER_BRICK_FENCE, 0);
    let nb_slab = BlockState::new(block::STONE_SLAB, 6);
    let obsidian = BlockState::new(block::OBSIDIAN, 0);
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let quartz_pillar = BlockState::new(block::QUARTZ_BLOCK, 2);
    let quartz_slab = BlockState::new(block::STONE_SLAB, 7);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let beacon = BlockState::new(block::BEACON, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let clay_red = BlockState::new(block::STAINED_HARDENED_CLAY, 14);
    let clay_black = BlockState::new(block::STAINED_HARDENED_CLAY, 15);
    let glass_red = BlockState::new(block::STAINED_GLASS, 14);
    let glass_mag = BlockState::new(block::STAINED_GLASS, 2);
    let glass_yellow = BlockState::new(block::STAINED_GLASS, 4);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: obsidian,
        deep_primary: nether_brick,
        deep_secondary: clay_black,
        accent: clay_red,
        tip: Some(glow),
    };

    // --- Mid Island: Cruciform Gothic Sanctuary Cross (unique Mid silhouette!) with Rose Arches (+22) ---
    let mid_f = LocalFrame::new(0, DECK_Y, 0, Direction::South);
    sculpt_framed_island(
        &mut canvas,
        &mid_f,
        -9,
        9,
        -12,
        12,
        13,
        1801,
        strata,
        |f, s| (s.abs() <= 12 && f.abs() <= 5) || (s.abs() <= 6 && f.abs() <= 9),
        |f, s| {
            let edge = s.abs() == 12 || f.abs() == 9 || (f.abs() == 5 && s.abs() > 6) || (s.abs() == 6 && f.abs() > 5);
            if edge {
                nether_brick
            } else if f.abs() <= 2 || s.abs() <= 2 {
                if (f + s).rem_euclid(4) == 0 { gold } else { quartz }
            } else if (f + s).rem_euclid(5) == 0 {
                clay_red
            } else {
                obsidian
            }
        },
    );

    // Twin Gothic Stained-Glass Rose Window Portals at West (-11) and East (+11) rising to +22!
    for &x_end in &[-11, 11] {
        for dy in 1i32..=14 {
            for &z_p in &[-4, 4] {
                ensure_column_foundation(&mut canvas, x_end, DECK_Y, z_p, nether_brick, strata, 3);
                canvas.set(x_end, DECK_Y + dy, z_p, if dy % 4 == 0 { gold } else { nether_brick });
            }
        }
        for dy in 8i32..=16 {
            for dz in -4i32..=4 {
                let r = f64::from((dy - 12) * (dy - 12) + dz * dz).sqrt();
                if r <= 4.3 {
                    let mat = if r >= 3.4 {
                        quartz
                    } else if dy == 12 && dz == 0 {
                        glow
                    } else if (dy - 12).abs() == dz.abs() {
                        glass_yellow
                    } else if r <= 2.1 {
                        glass_mag
                    } else {
                        glass_red
                    };
                    canvas.set(x_end, DECK_Y + dy, dz, mat);
                }
            }
        }
        for step in 0i32..5 {
            let s = 4 - step;
            canvas.set(x_end, DECK_Y + 17 + step, -s, nether_brick);
            canvas.set(x_end, DECK_Y + 17 + step, s, nether_brick);
        }
        canvas.set(x_end, DECK_Y + 21, 0, gold);
        canvas.set(x_end, DECK_Y + 22, 0, glow);
    }
    for &rx in &[-5, 0, 5] {
        for &(ux, uz) in &[(0.0, 1.0), (0.0, -1.0)] {
            build_sweeping_buttress(&mut canvas, rx, DECK_Y + 1, 0, ux, uz, 8.0, 0.0, 14.0, nether_brick, quartz);
        }
    }

    let mut emerald_gens = Vec::with_capacity(2);
    for ex in [-7, 7] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, 0, emerald, gold));
    }

    // --- 2 Opposing 180°-Rotational Gothic Beacon Diamond Islands at (+35, -19) & (-35, +19) ---
    let mut diamond_gens = Vec::with_capacity(2);
    for (idx, &(dx, dz)) in [(35i32, -19i32), (-35i32, 19i32)].iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 5.4, 5.4, 12, 1820 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                nether_brick
            } else if (lx + lz).rem_euclid(3) == 0 {
                quartz
            } else {
                obsidian
            }
        });
        for &(ux, uz) in &[(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            ensure_column_foundation(&mut canvas, dx + (ux * 5.0) as i32, dy_isl, dz + (uz * 5.0) as i32, nether_brick, strata, 3);
            build_sweeping_buttress(&mut canvas, dx, dy_isl + 1, dz, ux, uz, 4.8, 0.0, 8.0, nether_brick, gold);
        }
        canvas.set(dx, dy_isl + 10, dz, beacon);
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, gold));
    }

    // 6 Unique Scenic Floating Obsidian & Gold Bell-Shrine Spires framing the gothic skyline (>= 34 chunks!)
    for (idx, &(sx, sz)) in [
        (52, -48),
        (52, 48),
        (-52, 48),
        (-52, -48),
        (56, 16),
        (-56, -16),
    ]
    .iter()
    .enumerate()
    {
        sculpt_round_island(&mut canvas, sx, DECK_Y + 4, sz, 3.4, 3.4, 9, 1880 + idx as u32, strata, |lx, lz, _| {
            if (lx + lz).rem_euclid(3) == 0 { nether_brick } else { obsidian }
        });
        for h in 1i32..=4 {
            canvas.set(sx, DECK_Y + 4 + h, sz, if h == 3 { glow } else if h == 4 { gold } else { nb_fence });
        }
        canvas.set(sx, DECK_Y + 9, sz, glass_red);
    }

    // --- 2 Gothic Cathedral Nave & Transept Bases (R = 49 -> 31-block Mid, 29.6-block Dia!) ---
    let mut teams = Vec::with_capacity(2);
    for (idx, (color, frame)) in two_team_frames(DECK_Y, 49).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);

        // Unique 2D Deck: Gothic Cathedral Nave & Wide Side Transept Chapels!
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -10,
            9,
            -10,
            10,
            13,
            1840 + idx as u32,
            strata,
            |f, s| {
                if (-9..=-3).contains(&f) {
                    s.abs() <= 10
                } else {
                    s.abs() <= 7
                }
            },
            |f, s| {
                if f == 9 || f == -10 || s.abs() == 10 || (f > -3 && s.abs() == 7) {
                    nether_brick
                } else if (f == -8 || f == -6) && (s.abs() == 5 || s.abs() == 8 || s == 0) {
                    sea_lantern // P1-4 FIX: radiant floor altar inlays lighting BOTH teams' cathedral aisles >= 10!
                } else if s.abs() <= 1 && f >= -2 {
                    quartz
                } else if (f + s).rem_euclid(4) == 0 {
                    clay_red
                } else {
                    obsidian
                }
            },
        );

        // Gothic Cathedral Back Nave Wall (f = -10, s = -7..+7) with Giant Circular Stained-Glass Rose Window!
        for dy in 1i32..=10 {
            for s in -7i32..=7 {
                let d_rose = f64::from((dy - 6) * (dy - 6) + s * s).sqrt();
                let mat = if s.abs() == 7 {
                    obsidian
                } else if d_rose <= 3.3 {
                    if d_rose >= 2.5 {
                        quartz
                    } else if dy == 6 && s == 0 {
                        glow
                    } else if (dy - 6).abs() == s.abs() {
                        glass_yellow
                    } else {
                        glass_red
                    }
                } else if dy == 10 {
                    gold
                } else if dy == 2 && s.abs() == 5 {
                    glow // P1-4 FIX: warm cathedral wall sconces in BOTH chunks!
                } else if dy == 4 && s.abs() == 5 {
                    team_clay
                } else {
                    nether_brick
                };
                frame.set(&mut canvas, -10, dy, s, mat);
            }
        }
        // Soaring Open Gothic Vaulted Cathedral Ribs (f = -8 and f = -5, bright & airy — NO enclosed dark attic!)
        for &fp in &[-8i32, -5i32] {
            for s in -7i32..=7 {
                let vault_y = 11 - (s.abs() / 2);
                frame.set(&mut canvas, fp, vault_y, s, if s == 0 { gold } else { nether_brick });
                frame.set(&mut canvas, fp, vault_y + 1, s, if s == 0 { glow } else { nb_slab });
            }
            for &s in &[-7, 7] {
                for dy in 1i32..=8 {
                    frame.set(&mut canvas, fp, dy, s, if dy == 3 { glow } else { quartz_pillar });
                }
            }
        }
        // Twin Gothic Buttressed Spires rising to dy = 20 on Side Transept Wings (f = -8, s = ±9) + Illuminated Side Chapels!
        for &s_sign in &[-1i32, 1i32] {
            for dy in 1i32..=17 {
                let mat = if dy <= 10 {
                    if dy % 3 == 0 { quartz } else { nether_brick }
                } else if dy <= 14 {
                    obsidian
                } else if dy == 17 {
                    gold
                } else {
                    nb_fence
                };
                frame.set(&mut canvas, -8, dy, s_sign * 9, mat);
            }
            frame.set(&mut canvas, -8, 18, s_sign * 9, sea_lantern);
            frame.set(&mut canvas, -8, 19, s_sign * 9, iron_bars);
            frame.set(&mut canvas, -8, 20, s_sign * 9, glass_red);
            // Illuminated transept chapel shrine sconce at f = -5, s = ±9 (keeps outer transept >= 12!)
            frame.set(&mut canvas, -5, 1, s_sign * 9, obsidian);
            frame.set(&mut canvas, -5, 2, s_sign * 9, glow);
            frame.set(&mut canvas, -5, 3, s_sign * 9, quartz_slab);
            // Front reliquary braziers & gothic skulls
            frame.set(&mut canvas, 7, 1, s_sign * 6, obsidian);
            frame.set(&mut canvas, 7, 2, s_sign * 6, nb_fence);
            frame.set(&mut canvas, 7, 3, s_sign * 6, glow);
            frame.set(&mut canvas, 7, 4, s_sign * 6, quartz_slab);
            frame.set(&mut canvas, -5, 1, s_sign * 6, obsidian);
            frame.set(&mut canvas, -5, 2, s_sign * 6, obsidian);
            frame.place_floor_skull(&mut canvas, -5, 3, s_sign * 6, 1, LocalDir::Forward);
        }
        frame.place_wall_sign(
            &mut canvas,
            -9,
            2,
            0,
            LocalDir::Forward,
            ["CRIMSON SANCTUM", "Gothic 4v4", "a05777MC", ""],
        );

        support_base_foundations(&mut canvas, &frame, -10, 9, -10, 10, obsidian, strata);
        let mut layout = TeamEssentialsLayout::STANDARD_RECT;
        layout.front_edge_f = 9;
        teams.push(stamp_team_essentials(&mut canvas, &frame, color, layout, quartz, glow));
    }

    finalize_arena_world(
        "crimson_sanctum",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        14, // crimson stained glass
        4,  // sanctuary gold accent
        nether_brick,
        false,
        9.0,
        11.0,
        5.4,
    )
}
