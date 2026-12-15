//! The 6 distinct 4-team original themed BedWars worlds (`Trios`, `Quads`, and 4-team `Rush`):
//! 9.  `invasion` — Upgraded sci-fi orbital station with multi-ring UFO mothership & skywalk ring
//! 10. `sky_citadel` — Classical marble & quartz sky-fortress with gilded lapis dome & flying buttresses
//! 11. `emerald_ruins` — Overgrown Mesoamerican 3-tier step-pyramid with interior emerald chambers
//! 12. `venetian_canals` — Terracotta & quartz canal piazza with safe 1-block canals & Campanile bell tower
//! 13. `crystal_caverns` — Bioluminescent amethyst & cyan crystal cluster islands & quartz geode cathedral
//! 14. `amber_bastion` — Signature a05777MC Obsidian Forge war keep & forged-anvil spire (Trios/Quads + Rush)

use super::primitives::{
    biome, build_crystal_spire, build_dome, build_jungle_tree, build_stone_lantern,
    build_sweeping_buttress, ensure_column_foundation, four_team_frames, sculpt_framed_island,
    sculpt_round_island, stamp_generator_pad, stamp_team_essentials, support_base_foundations,
    LocalAxis, LocalDir, LocalFrame, MapCanvas, StrataPalette, TeamEssentialsLayout,
};
use super::{finalize_arena_world, BuiltArenaWorld};
use crate::block;
use a05777mc_types::{BlockPos, BlockState, Direction};

// ============================================================================
// 9. INVASION — Upgraded Sci-Fi Orbital Station & Multi-Ring UFO Mothership
// ============================================================================
pub fn build_invasion() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::PLAINS);

    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let quartz_ch = BlockState::new(block::QUARTZ_BLOCK, 1);
    let quartz_slab = BlockState::new(block::STONE_SLAB, 7);
    let obsidian = BlockState::new(block::OBSIDIAN, 0);
    let end_stone = BlockState::new(block::END_STONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let sb_slab = BlockState::new(block::STONE_SLAB, 5);
    let prism_brick = BlockState::new(block::PRISMARINE, 1);
    let prism_dark = BlockState::new(block::PRISMARINE, 2);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let iron = BlockState::new(block::IRON_BLOCK, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let beacon = BlockState::new(block::BEACON, 0);
    let clay_cyan = BlockState::new(block::STAINED_HARDENED_CLAY, 9);
    let clay_gray = BlockState::new(block::STAINED_HARDENED_CLAY, 7);
    let glass_cyan = BlockState::new(block::STAINED_GLASS, 9);
    let glass_purple = BlockState::new(block::STAINED_GLASS, 10);
    let glass_lb = BlockState::new(block::STAINED_GLASS, 3);
    let pane_cyan = BlockState::new(block::STAINED_GLASS_PANE, 9);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: obsidian,
        deep_primary: end_stone,
        deep_secondary: clay_gray,
        accent: clay_cyan,
        tip: Some(sea_lantern),
    };

    // --- Mid Island: Orbital Landing Hub (r = 20) + Elevated Skywalk Ring (y=72) + Multi-Ring UFO ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 20.0, 20.0, 13, 401, strata, |dx, dz, r| {
        if r > 0.90 {
            clay_cyan
        } else if dx.abs() <= 2 || dz.abs() <= 2 {
            if (dx + dz).rem_euclid(4) == 0 {
                sea_lantern
            } else {
                quartz
            }
        } else if r <= 0.28 {
            obsidian
        } else if (dx.abs() + dz.abs()) % 6 == 0 {
            prism_dark
        } else {
            stone_brick
        }
    });

    // Elevated Orbital Skywalk Ring at y = DECK_Y + 8 (r = 9..12) with 4 sleek quartz staircases!
    for dx in -13i32..=13 {
        for dz in -13i32..=13 {
            let r = f64::from(dx * dx + dz * dz).sqrt();
            if (9.0..=12.2).contains(&r) {
                let is_rim = !(9.7..=11.4).contains(&r);
                canvas.set(dx, DECK_Y + 8, dz, if is_rim { clay_cyan } else { quartz });
                if is_rim && (dx + dz).rem_euclid(2) == 0 {
                    canvas.set(dx, DECK_Y + 9, dz, pane_cyan);
                }
            }
        }
    }
    for dir in [Direction::North, Direction::East, Direction::South, Direction::West] {
        let f = LocalFrame::new(0, DECK_Y, 0, dir);
        for &s in &[-2, 2] {
            for dy in 1i32..=8 {
                f.set(&mut canvas, 11, dy, s, if dy % 3 == 0 { sea_lantern } else { prism_dark });
            }
        }
        for step in 0i32..8 {
            let fp = 18 - step;
            let dy = 1 + step;
            for s in -1i32..=1 {
                f.set(&mut canvas, fp, dy - 1, s, stone_brick);
                f.set_stair(&mut canvas, fp, dy, s, block::QUARTZ_STAIRS, LocalDir::Back, false);
                f.set(&mut canvas, fp, dy + 1, s, BlockState::AIR);
                f.set(&mut canvas, fp, dy + 2, s, BlockState::AIR);
            }
        }
    }

    // Hovering Multi-Ring Alien UFO Mothership above Mid (y = DECK_Y + 18 .. DECK_Y + 26)
    for dy in 1i32..=23 {
        if dy <= 2 || dy >= 10 {
            canvas.set(0, DECK_Y + dy, 0, if dy % 2 == 0 { glass_purple } else { glass_cyan });
        }
    }
    canvas.set(0, DECK_Y + 1, 0, beacon);
    for dx in -10i32..=10 {
        for dz in -10i32..=10 {
            let r = f64::from(dx * dx + dz * dz).sqrt();
            if r <= 10.2 {
                if r >= 7.8 {
                    canvas.set(dx, DECK_Y + 18, dz, if (dx + dz).rem_euclid(3) == 0 { sea_lantern } else { obsidian });
                    if r <= 9.2 {
                        canvas.set(dx, DECK_Y + 19, dz, clay_cyan);
                    }
                } else if r >= 4.5 {
                    canvas.set(dx, DECK_Y + 19, dz, obsidian);
                    canvas.set(dx, DECK_Y + 20, dz, if (dx.abs() + dz.abs()) % 4 == 0 { glass_lb } else { prism_brick });
                } else {
                    canvas.set(dx, DECK_Y + 20, dz, obsidian);
                    canvas.set(dx, DECK_Y + 21, dz, glass_purple);
                    if r <= 2.5 {
                        canvas.set(dx, DECK_Y + 22, dz, sea_lantern);
                    }
                }
            }
        }
    }
    build_dome(&mut canvas, 0, DECK_Y + 21, 0, 4.2, 4.5, glass_purple, quartz, beacon);
    // Bright interior reactor core inside UFO dome (zero dark cavities!)
    canvas.set(0, DECK_Y + 23, 0, sea_lantern);
    canvas.set(0, DECK_Y + 24, 0, sea_lantern);
    canvas.set(0, DECK_Y + 26, 0, beacon);

    // 4 Illuminated Emerald Landing Bays at (±11, DECK_Y, ±11) + P0-1 FIX: lantern posts safely INSIDE r <= 19!
    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in [(11, -11), (11, 11), (-11, 11), (-11, -11)] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, quartz_ch));
        let bx = ex + ex.signum() * 2;
        let bz = ez + ez.signum() * 2;
        ensure_column_foundation(&mut canvas, bx, DECK_Y, bz, obsidian, strata, 4);
        build_stone_lantern(&mut canvas, bx, DECK_Y + 1, bz, iron_bars, sea_lantern, quartz_slab);
    }

    // --- 4 Crystal Asteroid Diamond Islands at (±44, DECK_Y + 1, ±44) ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in [(44, -44), (44, 44), (-44, 44), (-44, -44)].iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 6.0, 6.0, 11, 420 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                obsidian
            } else if (lx + lz).rem_euclid(3) == 0 {
                quartz
            } else {
                end_stone
            }
        });
        let sx = dx.signum();
        let sz = dz.signum();
        // Two symmetric alien crystal fins + obsidian containment rings on outer asteroid flanks
        ensure_column_foundation(&mut canvas, dx + sx * 3, dy_isl, dz, obsidian, strata, 3);
        ensure_column_foundation(&mut canvas, dx, dy_isl, dz + sz * 3, obsidian, strata, 3);
        build_crystal_spire(&mut canvas, dx + sx * 3, dy_isl + 1, dz, f64::from(sx) * 0.4, 1.0, 0.0, 6, glass_purple, glass_cyan, sea_lantern);
        build_crystal_spire(&mut canvas, dx, dy_isl + 1, dz + sz * 3, 0.0, 1.0, f64::from(sz) * 0.4, 6, glass_cyan, glass_lb, sea_lantern);
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, prism_brick));
    }

    // --- 4 Hexagonal Orbital Starport Bases (R = 68) with Curved Cyan-Glass Visor Dome & Wing Nacelles ---
    let mut teams = Vec::with_capacity(4);
    for (idx, (color, frame)) in four_team_frames(DECK_Y, 68).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);
        let team_glass = BlockState::new(block::STAINED_GLASS, wm);

        // Unique 2D Deck: Sci-Fi Cross-Winged Orbital Starport Docking Bay (wide mid wing pods, sleek fuselage!)
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -10,
            9,
            -10,
            10,
            11,
            440 + idx as u32,
            strata,
            |f, s| {
                if (-4..=2).contains(&f) {
                    s.abs() <= 10
                } else if f < -4 {
                    s.abs() <= 6
                } else {
                    s.abs() <= 5
                }
            },
            |f, s| {
                if f == 9 || f == -10 || s.abs() == 10 || (f > 2 && s.abs() == 5) || (f < -4 && s.abs() == 6) {
                    team_clay
                } else if s.abs() == 2 && (-5..=6).contains(&f) {
                    sea_lantern
                } else if s.abs() <= 1 && f >= -2 {
                    quartz
                } else if (f + s).rem_euclid(4) == 0 {
                    clay_cyan
                } else {
                    stone_brick
                }
            },
        );

        // Curved Cyan-Glass Command Visor Dome Shell behind spawn (f = -10..-5, s = -6..+6)
        for s in -6i32..=6 {
            let max_h = 7 - (s.abs() * s.abs() / 10);
            for dy in 1..=max_h {
                let mat = if s.abs() == 6 || dy == 1 {
                    obsidian
                } else if dy == max_h {
                    quartz
                } else if s.abs() <= 3 && (2..=5).contains(&dy) {
                    glass_cyan
                } else {
                    team_clay
                };
                frame.set(&mut canvas, -10, dy, s, mat);
            }
        }
        for f_pos in -9i32..=-5 {
            for s in -6i32..=6 {
                let vault_y = 8 - (s.abs() * s.abs() / 10);
                let mat = if f_pos == -5 {
                    if s.abs() % 2 == 0 { quartz } else { team_clay }
                } else if s.abs() == 6 {
                    obsidian
                } else if s == 0 {
                    sea_lantern
                } else {
                    glass_cyan
                };
                frame.set(&mut canvas, f_pos, vault_y, s, mat);
            }
        }
        // Dual Outboard Orbital Wing Nacelles & Tall Comms-Antenna Masts on outer hex wings (s = ±9, f = -4..+1)!
        for &s_sign in &[-1i32, 1i32] {
            for f_pos in -4i32..=1 {
                for dy in 1i32..=4 {
                    let mat = if dy == 1 || dy == 4 {
                        obsidian
                    } else if f_pos == -2 || f_pos == -1 {
                        team_glass
                    } else {
                        clay_cyan
                    };
                    frame.set(&mut canvas, f_pos, dy, s_sign * 9, mat);
                }
            }
            for dy in 5i32..=14 {
                let mat = if dy <= 7 {
                    iron
                } else if dy == 13 {
                    sea_lantern
                } else if dy == 14 {
                    glass_lb
                } else {
                    iron_bars
                };
                frame.set(&mut canvas, -2, dy, s_sign * 9, mat);
            }
            // Themed Orbital Banners cleanly on solid obsidian docking pylons!
            frame.set(&mut canvas, 1, 1, s_sign * 8, obsidian);
            frame.place_banner(&mut canvas, 1, 2, s_sign * 8, LocalDir::Forward, wm, &[("cbo", 9)]);
            // Front docking beacons cleanly on sleek landing strip rim (f=7, s=±5) & wing root (f=2, s=±7)
            frame.set(&mut canvas, 7, 1, s_sign * 5, obsidian);
            frame.set(&mut canvas, 7, 2, s_sign * 5, prism_brick);
            frame.set(&mut canvas, 7, 3, s_sign * 5, sea_lantern);
            frame.set(&mut canvas, 7, 4, s_sign * 5, sb_slab);
            frame.set(&mut canvas, 2, 1, s_sign * 7, gold);
            frame.set(&mut canvas, 2, 2, s_sign * 7, pane_cyan);
        }
        // Themed Sci-Fi Sector Wall Sign
        frame.place_wall_sign(
            &mut canvas,
            -9,
            2,
            0,
            LocalDir::Forward,
            ["ORBITAL BAY 09", "Invasion Sector", "a05777MC", ""],
        );

        support_base_foundations(&mut canvas, &frame, -10, 9, -10, 10, obsidian, strata);
        let mut layout = TeamEssentialsLayout::STANDARD_RECT;
        layout.front_edge_f = 9;
        teams.push(stamp_team_essentials(&mut canvas, &frame, color, layout, quartz, glow));
    }

    finalize_arena_world(
        "invasion",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        9,  // cyan orbital glass
        10, // purple alien accent
        obsidian,
        false,
        9.5,
        20.0,
        6.0,
    )
}

// ============================================================================
// 10. SKY CITADEL — Classical Marble & Quartz Fortress + Gilded Lapis Dome
// ============================================================================
pub fn build_sky_citadel() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::PLAINS);

    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let quartz_ch = BlockState::new(block::QUARTZ_BLOCK, 1);
    let quartz_pillar = BlockState::new(block::QUARTZ_BLOCK, 2);
    let quartz_slab = BlockState::new(block::STONE_SLAB, 7);
    let stone = BlockState::new(block::STONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let sb_slab = BlockState::new(block::STONE_SLAB, 5);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let lapis = BlockState::new(block::LAPIS_BLOCK, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let glass_blue = BlockState::new(block::STAINED_GLASS, 11);
    let glass_white = BlockState::new(block::STAINED_GLASS, 0);
    let glass_yellow = BlockState::new(block::STAINED_GLASS, 4);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: stone_brick,
        deep_primary: stone,
        deep_secondary: quartz,
        accent: lapis,
        tip: Some(quartz_ch),
    };

    // --- Mid Island: Grand Acropolis Piazza + Bright Lit Gilded Lapis Dome (+24) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 20.0, 20.0, 13, 501, strata, |dx, dz, r| {
        if r > 0.90 {
            quartz_ch
        } else if (dx == 0 && dz == 0)
            || (dx.abs() == 3 && dz.abs() == 3)
            || (dx.abs() == 5 && dz == 0)
            || (dz.abs() == 5 && dx == 0)
        {
            sea_lantern // P1-4 FIX: radiant floor starburst under central dome (light >= 11!)
        } else if dx.abs() <= 2 || dz.abs() <= 2 {
            if (dx + dz).rem_euclid(4) == 0 {
                gold
            } else {
                quartz
            }
        } else if r <= 0.35 {
            if (dx + dz).rem_euclid(3) == 0 {
                lapis
            } else {
                quartz
            }
        } else {
            stone_brick
        }
    });

    for &(px, pz) in &[
        (7, -3),
        (7, 3),
        (-7, -3),
        (-7, 3),
        (-3, 7),
        (3, 7),
        (-3, -7),
        (3, -7),
    ] {
        for dy in 1i32..=10 {
            canvas.set(px, DECK_Y + dy, pz, if dy == 1 || dy == 10 { gold } else { quartz_pillar });
        }
    }
    for dx in -8i32..=8 {
        for dz in -8i32..=8 {
            let r = f64::from(dx * dx + dz * dz).sqrt();
            if (6.8..=8.2).contains(&r) {
                canvas.set(dx, DECK_Y + 10, dz, quartz);
                canvas.set(dx, DECK_Y + 11, dz, if (dx + dz).rem_euclid(2) == 0 { gold } else { lapis });
            }
        }
    }
    // Suspended gilded chandelier inside dome drum for dramatic bright lighting
    for &(cx, cz) in &[(0, 0), (3, 0), (-3, 0), (0, 3), (0, -3)] {
        canvas.set(cx, DECK_Y + 11, cz, if cx == 0 && cz == 0 { gold } else { sea_lantern });
    }
    build_dome(&mut canvas, 0, DECK_Y + 12, 0, 7.6, 10.0, lapis, gold, sea_lantern);
    canvas.set(0, DECK_Y + 22, 0, gold);
    canvas.set(0, DECK_Y + 23, 0, sea_lantern);
    canvas.set(0, DECK_Y + 24, 0, glass_yellow);

    for &(ux, uz) in &[(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
        build_sweeping_buttress(&mut canvas, 0, DECK_Y + 1, 0, ux, uz, 18.0, 7.0, 11.5, quartz, gold);
    }

    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in [(11, -11), (11, 11), (-11, 11), (-11, -11)] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, quartz_ch));
        let lx = ex + ex.signum() * 3;
        let lz = ez + ez.signum() * 3;
        ensure_column_foundation(&mut canvas, lx, DECK_Y, lz, quartz_ch, strata, 3);
        build_stone_lantern(&mut canvas, lx, DECK_Y + 1, lz, quartz_pillar, sea_lantern, quartz_slab);
    }

    // --- 4 Marble Gazebo Diamond Islands at (±44, DECK_Y + 1, ±44) ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in [(44, -44), (44, 44), (-44, 44), (-44, -44)].iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 6.0, 6.0, 11, 520 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                quartz_ch
            } else if (lx + lz).rem_euclid(3) == 0 {
                lapis
            } else {
                quartz
            }
        });
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, gold));
        for &(ox, oz) in &[(3, 3), (-3, 3), (3, -3), (-3, -3)] {
            ensure_column_foundation(&mut canvas, dx + ox, dy_isl, dz + oz, quartz_ch, strata, 3);
            for h in 1i32..=5 {
                canvas.set(dx + ox, dy_isl + h, dz + oz, if h == 5 { gold } else { quartz_pillar });
            }
        }
        build_dome(&mut canvas, dx, dy_isl + 6, dz, 4.0, 4.5, quartz, lapis, sea_lantern);
        canvas.set(dx, dy_isl + 7, dz, sea_lantern);
    }

    // --- 4 Winged Classical Fortress Keep Bases (R = 68) with Twin Stairs & Elevated Parapet ---
    let mut teams = Vec::with_capacity(4);
    for (idx, (color, frame)) in four_team_frames(DECK_Y, 68).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);

        // Unique 2D Deck: Winged Classical Acropolis Fortress (broad rear bastion -> narrower royal courtyard!)
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -10,
            9,
            -10,
            10,
            12,
            540 + idx as u32,
            strata,
            |f, s| {
                if f <= -3 {
                    s.abs() <= 10
                } else {
                    s.abs() <= 7
                }
            },
            |f, s| {
                if f == 9 || f == -10 || s.abs() == 10 || (f > -3 && s.abs() == 7) {
                    quartz_ch
                } else if s.abs() <= 1 && f >= -2 {
                    quartz
                } else if (f + s).rem_euclid(4) == 0 {
                    lapis
                } else {
                    stone_brick
                }
            },
        );

        // Grand Fortress Keep Wall behind spawn (f = -10, s = -9..+9, dy = 1..=6)
        for dy in 1i32..=6 {
            for s in -9i32..=9 {
                let mat = if s.abs() == 9 || s.abs() == 5 {
                    quartz_pillar
                } else if dy == 5 {
                    lapis
                } else if dy == 6 {
                    gold
                } else if dy == 3 && s.abs() <= 2 {
                    glass_blue
                } else {
                    quartz
                };
                frame.set(&mut canvas, -10, dy, s, mat);
            }
        }
        // Walkable Parapet Deck at f = -9..-6, s = -9..+9, dy = 6 with bright underside sea-lanterns!
        for f_pos in -9i32..=-6 {
            for s in -9i32..=9 {
                let mat = if f_pos == -8 && (s == 0 || s.abs() == 4 || s.abs() == 7) {
                    sea_lantern
                } else if f_pos == -6 {
                    gold
                } else {
                    quartz
                };
                frame.set(&mut canvas, f_pos, 6, s, mat);
                if f_pos == -6 && s.rem_euclid(2) == 0 && s.abs() != 6 {
                    frame.set(&mut canvas, f_pos, 7, s, quartz_slab);
                }
            }
        }
        // Twin Symmetrical Outer Wing Quartz Staircases (s = ±9) climbing up to parapet!
        for &s_sign in &[-1i32, 1i32] {
            let st_s = s_sign * 9;
            for step in 0i32..6 {
                let fp = step - 5;
                let dy = 6 - step;
                frame.set(&mut canvas, fp, dy - 1, st_s, stone_brick);
                frame.set_stair(&mut canvas, fp, dy, st_s, block::QUARTZ_STAIRS, LocalDir::Back, false);
            }
            // Fluted corner acropolis turrets rising to dy = 13 at (-9, ±9)
            for dy in 1i32..=12 {
                frame.set(&mut canvas, -9, dy, st_s, if dy == 12 { sea_lantern } else { quartz_pillar });
            }
            frame.set(&mut canvas, -9, 13, st_s, gold);
            // Royal heraldic banners cleanly standing on solid parapet gold blocks (dy=7, air at dy=8!)
            frame.place_banner(&mut canvas, -6, 7, s_sign * 6, LocalDir::Forward, wm, &[("bo", 4)]);
            // Marble column piers supporting parapet front at f=-6, s=±5
            for dy in 1i32..=5 {
                frame.set(&mut canvas, -6, dy, s_sign * 5, quartz_pillar);
            }
            // Front courtyard marble obelisk bollards
            frame.set(&mut canvas, 7, 1, s_sign * 6, quartz_ch);
            frame.set(&mut canvas, 7, 2, s_sign * 6, cobble_wall);
            frame.set(&mut canvas, 7, 3, s_sign * 6, sea_lantern);
            frame.set(&mut canvas, 7, 4, s_sign * 6, sb_slab);
            frame.set(&mut canvas, 2, 1, s_sign * 6, iron_bars);
            frame.set(&mut canvas, -9, 7, s_sign * 7, glass_white);
        }
        // Team color heraldic crest frieze on parapet facade
        for s in -4i32..=4 {
            frame.set(&mut canvas, -6, 5, s, if s.abs() == 4 { gold } else { team_clay });
        }

        support_base_foundations(&mut canvas, &frame, -10, 9, -10, 10, quartz_ch, strata);
        let mut layout = TeamEssentialsLayout::STANDARD_RECT;
        layout.front_edge_f = 9;
        teams.push(stamp_team_essentials(&mut canvas, &frame, color, layout, quartz, glow));
    }

    finalize_arena_world(
        "sky_citadel",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        0,  // pure marble white glass
        11, // royal lapis accent
        quartz,
        false,
        9.5,
        20.0,
        6.0,
    )
}

// ============================================================================
// 11. EMERALD RUINS — Mesoamerican 3-Tier Step-Pyramid & Jungle Temple
// ============================================================================
pub fn build_emerald_ruins() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::JUNGLE);

    let grass = BlockState::new(block::GRASS, 0);
    let dirt = BlockState::new(block::DIRT, 0);
    let stone = BlockState::new(block::STONE, 0);
    let mossy_cobble = BlockState::new(block::MOSSY_COBBLESTONE, 0);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let sb_reg = BlockState::new(block::STONE_BRICK, 0);
    let sb_mossy = BlockState::new(block::STONE_BRICK, 1);
    let sb_cracked = BlockState::new(block::STONE_BRICK, 2);
    let sb_chiseled = BlockState::new(block::STONE_BRICK, 3);
    let sb_slab = BlockState::new(block::STONE_SLAB, 5);
    let jungle_planks = BlockState::new(block::PLANKS, 3);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: dirt,
        deep_primary: stone,
        deep_secondary: mossy_cobble,
        accent: sb_mossy,
        tip: Some(cobble_wall),
    };

    // --- Mid Island: 3-Tier Mesoamerican Step-Pyramid (Solid Upper Core + Bright Lit Tier 1 Chambers!) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 20.5, 20.5, 13, 601, strata, |dx, dz, r| {
        if r > 0.90 {
            sb_mossy
        } else if r > 0.72 {
            if (dx + dz).rem_euclid(4) == 0 {
                sb_cracked
            } else {
                grass
            }
        } else if (dx + dz).rem_euclid(5) == 0 {
            sb_mossy
        } else {
            sb_reg
        }
    });

    let weathered = |x: i32, y: i32, z: i32| -> BlockState {
        match (x * 7 + y * 13 + z * 19).rem_euclid(9) {
            0 | 1 => sb_mossy,
            2 | 3 => sb_cracked,
            4 => sb_chiseled,
            _ => sb_reg,
        }
    };
    // Tier 1 (r=13, y=1..=4): open walkable lit emerald chambers!
    // Tiers 2 & 3 (r=9 y=5..=8, r=6 y=9..=12): SOLID-CORE stone masonry (ELIMINATES ALL 410 light=0 dark cavities!)
    for &(r, y0, y1) in &[(13i32, 1i32, 4i32), (9, 5, 8), (6, 9, 12)] {
        for dy in y0..=y1 {
            for dx in -r..=r {
                for dz in -r..=r {
                    if y0 == 1 {
                        // Tier 1: carve spacious walkable emerald chamber inside (dx/dz <= 10, dy = 1..=3)
                        if dy <= 3 && dx.abs() <= 10 && dz.abs() <= 10 {
                            continue;
                        }
                        // Carve 8 wide ground-level doorways flanking the staircases
                        if dy <= 3
                            && ((dx.abs() == r && (5..=9).contains(&dz.abs()))
                                || (dz.abs() == r && (5..=9).contains(&dx.abs())))
                        {
                            continue;
                        }
                    }
                    let mat = if dx.abs() == r && dz.abs() == r && dy == y1 {
                        gold
                    } else if y0 == 1
                        && dy == 4
                        && ((dx.abs() == 7 && dz.abs() == 7)
                            || (dx.abs() == 7 && dz == 0)
                            || (dz.abs() == 7 && dx == 0)
                            || (dx.abs() == 9 && dz.abs() == 3)
                            || (dz.abs() == 9 && dx.abs() == 3)
                            || (dx.abs() == 9 && dz == 0)
                            || (dz.abs() == 9 && dx == 0)
                            || (dx.abs() == 3 && dz.abs() == 3)
                            || (dx == 0 && dz == 0))
                    {
                        glow // Bright ceiling lanterns illuminating EVERY Tier 1 interior chamber tile >= 10!
                    } else if y0 == 1 && (dx.abs() == r || dz.abs() == r || dy == y1) {
                        weathered(dx, dy, dz)
                    } else if y0 > 1 {
                        if dx.abs() == r || dz.abs() == r || dy == y1 {
                            weathered(dx, dy, dz)
                        } else {
                            sb_reg
                        }
                    } else {
                        continue;
                    };
                    canvas.set(dx, DECK_Y + dy, dz, mat);
                }
            }
        }
    }
    // Interior lighting pillars inside Tier 1 ground chamber + radiant floor tiles (every tile >= 8!)
    for &(px, pz) in &[
        (4i32, 4i32),
        (-4, 4),
        (4, -4),
        (-4, -4),
        (9, 0),
        (-9, 0),
        (0, 9),
        (0, -9),
        (6, 0),
        (-6, 0),
        (0, 6),
        (0, -6),
        (10, 4),
        (-10, -4),
        (4, 10),
        (-4, -10),
        (-10, 4),
        (10, -4),
        (-4, 10),
        (4, -10),
    ] {
        if px.abs() == 4 && pz.abs() == 4 {
            for dy in 1i32..=3 {
                canvas.set(px, DECK_Y + dy, pz, if dy == 2 { glow } else { sb_chiseled });
            }
        } else {
            canvas.set(px, DECK_Y, pz, glow);
        }
    }
    canvas.set(0, DECK_Y, 0, glow);

    // 4 Wide Grand Staircases climbing all 4 pyramid faces up to Rooftop Duel Arena (DECK_Y + 12)!
    for dir in [Direction::North, Direction::East, Direction::South, Direction::West] {
        let f = LocalFrame::new(0, DECK_Y, 0, dir);
        for step in 0i32..12 {
            let fp = 16 - step;
            let dy = 1 + step;
            for s in -2i32..=2 {
                if s.abs() == 2 {
                    f.set(&mut canvas, fp, dy, s, if step % 3 == 0 { gold } else { sb_chiseled });
                } else {
                    f.set(&mut canvas, fp, dy - 1, s, sb_reg);
                    f.set_stair(&mut canvas, fp, dy, s, block::STONE_BRICK_STAIRS, LocalDir::Back, false);
                    for clr in 1i32..=3 {
                        f.set(&mut canvas, fp, dy + clr, s, BlockState::AIR);
                    }
                }
            }
        }
    }
    // Rooftop Duel Arena Corner Pillars, Gold Crown Frame (+18), Diagonal Ribs Supporting Central Totem, and Skulls ON TOP (+19)!
    for &(px, pz) in &[(5, 5), (-5, 5), (5, -5), (-5, -5)] {
        for dy in 13i32..=17 {
            canvas.set(px, DECK_Y + dy, pz, if dy == 17 { glow } else { sb_chiseled });
        }
    }
    for d in -5i32..=5 {
        canvas.set(d, DECK_Y + 18, -5, gold);
        canvas.set(d, DECK_Y + 18, 5, gold);
        canvas.set(-5, DECK_Y + 18, d, gold);
        canvas.set(5, DECK_Y + 18, d, gold);
    }
    // P0-5 FIX: Diagonal golden arch beams connecting all 4 corner pillars to central rooftop totem (ZERO floating blocks!)
    for d in -4i32..=4 {
        canvas.set(d, DECK_Y + 18, d, gold);
        canvas.set(d, DECK_Y + 18, -d, gold);
    }
    // P0-5 FIX: Place Skeleton Skulls ON TOP of the DECK_Y + 18 gold corners (at DECK_Y + 19, NEVER overwritten!)
    for &(px, pz) in &[(5, 5), (-5, 5), (5, -5), (-5, -5)] {
        canvas.place_floor_skull(BlockPos::new(px, DECK_Y + 19, pz), 0, 0);
    }
    canvas.set(0, DECK_Y + 19, 0, gold);
    canvas.set(0, DECK_Y + 20, 0, emerald);
    canvas.set(0, DECK_Y + 21, 0, glow);

    canvas.place_standing_sign(
        BlockPos::new(0, DECK_Y + 13, -5),
        0,
        ["EMERALD RUINS", "Ancient Altar", "a05777MC", ""],
    );
    canvas.place_flower_pot(BlockPos::new(2, DECK_Y + 13, -5), "minecraft:tallgrass", 2);

    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in [(7, -7), (7, 7), (-7, 7), (-7, -7)] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, gold));
    }

    for (idx, &(tx, tz)) in [(15, -10), (-15, 10), (10, 15), (-10, -15)].iter().enumerate() {
        ensure_column_foundation(&mut canvas, tx, DECK_Y, tz, grass, strata, 3);
        build_jungle_tree(&mut canvas, tx, DECK_Y + 1, tz, 7, 610 + idx as u32);
    }

    // --- 4 Golden Altar Diamond Shrines at (±44, DECK_Y + 1, ±44) ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in [(44, -44), (44, 44), (-44, 44), (-44, -44)].iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 6.0, 6.0, 11, 620 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                sb_mossy
            } else if (lx + lz).rem_euclid(3) == 0 {
                sb_cracked
            } else {
                grass
            }
        });
        let sx = dx.signum();
        let sz = dz.signum();
        // Stepped Mayan gold sun-altar monument behind diamond pad + twin lush jungle trees!
        for h in 1i32..=6 {
            canvas.set(dx + sx * 3, dy_isl + h, dz + sz * 3, if h >= 5 { gold } else { sb_chiseled });
        }
        canvas.set(dx + sx * 3, dy_isl + 7, dz + sz * 3, glow);
        for &(tx, tz) in &[(dx + sx * 3, dz - sz * 2), (dx - sx * 2, dz + sz * 3)] {
            ensure_column_foundation(&mut canvas, tx, dy_isl, tz, grass, strata, 3);
            build_jungle_tree(&mut canvas, tx, dy_isl + 1, tz, 6, 630 + idx as u32);
        }
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, gold));
    }

    // --- 4 Stepped Mayan Ziggurat Temple Bases (R = 68) ---
    let mut teams = Vec::with_capacity(4);
    for (idx, (color, frame)) in four_team_frames(DECK_Y, 68).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);

        // Unique 2D Deck: 3-Stepped Aztec Ziggurat Courtyard Perimeter!
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -10,
            9,
            -9,
            9,
            12,
            640 + idx as u32,
            strata,
            |f, s| {
                if f <= -2 {
                    s.abs() <= 9
                } else if f <= 4 {
                    s.abs() <= 8
                } else {
                    s.abs() <= 6
                }
            },
            |f, s| {
                if f == 9 || f == -10 || s.abs() == 9 {
                    sb_mossy
                } else if s.abs() <= 1 && f >= -2 {
                    sb_reg
                } else if (f + s).rem_euclid(4) == 0 {
                    sb_cracked
                } else {
                    grass
                }
            },
        );

        // Stepped 3-Tier Mayan Temple Ziggurat Facade behind spawn (f = -10..-7, rising up to dy = +9 sun crest!)
        for tier in 0i32..3 {
            let y0 = 1 + tier * 2;
            let s_max = 8 - tier * 2;
            for dy in y0..=(y0 + 1) {
                for s in -s_max..=s_max {
                    let mat = if s.abs() == s_max {
                        gold
                    } else if dy == y0 + 1 && s.abs() <= 2 {
                        team_clay
                    } else {
                        weathered(s, dy, tier)
                    };
                    frame.set(&mut canvas, -10 + tier, dy, s, mat);
                }
            }
        }
        // Central Mayan Sun-Crest Roof Comb (f = -9..-8, s = -3..+3, dy = 7..=9)
        for s in -3i32..=3 {
            frame.set(&mut canvas, -9, 7, s, if s.abs() == 3 { gold } else { sb_chiseled });
            if s.abs() <= 2 {
                frame.set(&mut canvas, -9, 8, s, if s == 0 { glow } else { sb_mossy });
            }
        }
        frame.set(&mut canvas, -9, 9, 0, gold);

        // Twin Jungle Trees, Guardian Skulls on solid stone pedestals, Potted Ferns & Ancient Signs!
        for &s_sign in &[-1i32, 1i32] {
            let tp = frame.pos(-6, 1, s_sign * 8);
            ensure_column_foundation(&mut canvas, tp.x, DECK_Y, tp.z, grass, strata, 3);
            build_jungle_tree(&mut canvas, tp.x, tp.y, tp.z, 6, 650 + idx as u32 + if s_sign > 0 { 10 } else { 0 });
            // Guardian Skull Pillar at f = -5, s = ±5 (dy=1..=4 solid, dy=5 Skull, dy=6 AIR!)
            for dy in 1i32..=4 {
                frame.set(&mut canvas, -5, dy, s_sign * 5, if dy == 4 { gold } else { sb_chiseled });
            }
            frame.place_floor_skull(&mut canvas, -5, 5, s_sign * 5, 0, LocalDir::Forward);
            // Front courtyard brazier bollards (f = 7, s = ±5)
            frame.set(&mut canvas, 7, 1, s_sign * 5, sb_chiseled);
            frame.set(&mut canvas, 7, 2, s_sign * 5, cobble_wall);
            frame.set(&mut canvas, 7, 3, s_sign * 5, glow);
            frame.set(&mut canvas, 7, 4, s_sign * 5, sb_slab);
            // Potted jungle ferns
            frame.set(&mut canvas, -1, 1, s_sign * 7, jungle_planks);
            frame.place_flower_pot(&mut canvas, -1, 2, s_sign * 7, "minecraft:tallgrass", 2);
        }
        frame.place_standing_sign(
            &mut canvas,
            -2,
            1,
            -6,
            LocalDir::Right,
            ["Emerald Ruins", "Guard the Bed", "a05777MC", ""],
        );

        support_base_foundations(&mut canvas, &frame, -10, 9, -9, 9, sb_mossy, strata);
        let mut layout = TeamEssentialsLayout::STANDARD_RECT;
        layout.front_edge_f = 9;
        teams.push(stamp_team_essentials(&mut canvas, &frame, color, layout, sb_reg, glow));
    }

    finalize_arena_world(
        "emerald_ruins",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        13, // deep jungle green glass
        4,  // temple gold accent
        sb_mossy,
        false,
        9.2,
        20.5,
        6.0,
    )
}

// ============================================================================
// 12. VENETIAN CANALS — Terracotta, Brick & Quartz Piazza + Campanile Bell Tower
// ============================================================================
pub fn build_venetian_canals() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::PLAINS);

    let brick = BlockState::new(block::BRICK, 0);
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let quartz_pillar = BlockState::new(block::QUARTZ_BLOCK, 2);
    let quartz_slab = BlockState::new(block::STONE_SLAB, 7);
    let stone = BlockState::new(block::STONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let sb_slab = BlockState::new(block::STONE_SLAB, 5);
    let hard_clay = BlockState::new(block::HARDENED_CLAY, 0);
    let clay_orange = BlockState::new(block::STAINED_HARDENED_CLAY, 1);
    let clay_yellow = BlockState::new(block::STAINED_HARDENED_CLAY, 4);
    let clay_white = BlockState::new(block::STAINED_HARDENED_CLAY, 0);
    let oak_planks = BlockState::new(block::PLANKS, 0);
    let oak_fence = BlockState::new(block::FENCE, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glass_pane = BlockState::new(block::GLASS_PANE, 0);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: brick,
        deep_primary: stone_brick,
        deep_secondary: stone,
        accent: hard_clay,
        tip: Some(oak_planks),
    };

    // --- Mid Island: Piazza San Marco + Safe 1-Block Canals + 3-Wide Bridges + Campanile (+25) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 20.0, 20.0, 12, 701, strata, |dx, dz, r| {
        if r > 0.90 {
            quartz
        } else if (dx + dz).rem_euclid(4) == 0 {
            clay_white
        } else if (dx - dz).rem_euclid(6) == 0 {
            brick
        } else {
            stone_brick
        }
    });

    // Safe 1-Block Decorative Venetian Canals strictly recessed inside Piazza stone rims
    for d in -16i32..=16 {
        if d.abs() >= 6 && d.abs() <= 16 {
            for w in -1i32..=1 {
                canvas.place_safe_water(d, DECK_Y, w, stone_brick);
                canvas.place_safe_water(w, DECK_Y, d, stone_brick);
            }
        }
    }
    // P1-4 FIX: 4 Wide 3-Block Walkable Arched Venetian Stone Bridges with Real Quartz Stair Ramps!
    for dir in [Direction::North, Direction::East, Direction::South, Direction::West] {
        let f = LocalFrame::new(0, DECK_Y, 0, dir);
        // Bridge deck spans fp = 10..=12 (3 FULL walkable blocks wide!) across canal s = -1..=1 at dy = +1,
        // with smooth QUARTZ_STAIRS ramps at s = ±2 climbing onto the bridge!
        for fp in 10i32..=12 {
            for s in -1i32..=1 {
                f.set(&mut canvas, fp, 1, s, quartz);
                f.set(&mut canvas, fp, 2, s, BlockState::AIR);
                f.set(&mut canvas, fp, 3, s, BlockState::AIR);
            }
            f.set_stair(&mut canvas, fp, 1, -2, block::QUARTZ_STAIRS, LocalDir::Right, false);
            f.set_stair(&mut canvas, fp, 1, 2, block::QUARTZ_STAIRS, LocalDir::Left, false);
        }
        // Sleek low quartz-slab bridge curbs strictly OUTSIDE the 3-wide walkway at fp = 9 & fp = 13 (dy=1 only, AIR above!)
        for &fp in &[9i32, 13i32] {
            for s in -1i32..=1 {
                f.set(&mut canvas, fp, 1, s, quartz_slab);
                f.set(&mut canvas, fp, 2, s, BlockState::AIR);
            }
        }
        for &s in &[-3, 3] {
            f.set(&mut canvas, 15, 1, s, oak_fence);
            f.set(&mut canvas, 15, 2, s, glow);
            f.set(&mut canvas, 15, 3, s, sb_slab);
        }
    }

    // Grand Venetian Campanile Bell Tower at (0, DECK_Y, 0) rising +25 blocks!
    // Lit open ground colonnade + solid-core brick bell shaft (dy = 5..=16) so ZERO dark cavities!
    canvas.set(0, DECK_Y, 0, glow);
    for dy in 1i32..=16 {
        for dx in -3i32..=3 {
            for dz in -3i32..=3 {
                let on_edge = dx.abs() == 3 || dz.abs() == 3;
                if dy <= 4 && !on_edge {
                    if dy == 4 {
                        canvas.set(dx, DECK_Y + dy, dz, if dx == 0 && dz == 0 { glow } else { quartz });
                    }
                    continue;
                }
                if dy <= 3 && (dx.abs() <= 1 || dz.abs() <= 1) {
                    continue;
                }
                if !on_edge {
                    canvas.set(dx, DECK_Y + dy, dz, clay_orange);
                    continue;
                }
                let is_corner = dx.abs() == 3 && dz.abs() == 3;
                let mat = if is_corner {
                    if dy % 4 == 0 { quartz } else { brick }
                } else if dy == 16 {
                    quartz
                } else if dy == 10 && (dx == 0 || dz == 0) {
                    glass_pane
                } else {
                    clay_orange
                };
                canvas.set(dx, DECK_Y + dy, dz, mat);
            }
        }
    }
    for dy in 17i32..=20 {
        for &x in &[-3, 3] {
            for &z in &[-3, 3] {
                canvas.set(x, DECK_Y + dy, z, quartz_pillar);
            }
        }
        if dy == 20 {
            for d in -3i32..=3 {
                canvas.set(d, DECK_Y + dy, -3, quartz);
                canvas.set(d, DECK_Y + dy, 3, quartz);
                canvas.set(-3, DECK_Y + dy, d, quartz);
                canvas.set(3, DECK_Y + dy, d, quartz);
            }
        }
    }
    canvas.set(0, DECK_Y + 18, 0, gold);
    canvas.set(0, DECK_Y + 19, 0, glow);
    for step in 0i32..4 {
        let r: i32 = 3 - step;
        for dx in -r..=r {
            for dz in -r..=r {
                canvas.set(dx, DECK_Y + 21 + step, dz, if step == 3 { gold } else { brick });
            }
        }
    }
    canvas.set(0, DECK_Y + 25, 0, gold);

    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in [(10, -10), (10, 10), (-10, 10), (-10, -10)] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, quartz));
        canvas.place_flower_pot(BlockPos::new(ex + ex.signum() * 3, DECK_Y + 1, ez), "minecraft:red_flower", 0);
    }

    // --- 4 Tiered Domed Venetian Marble Fountain Diamond Squares at (±44, DECK_Y + 1, ±44) ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in [(44, -44), (44, 44), (-44, 44), (-44, -44)].iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 6.0, 6.0, 10, 720 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                brick
            } else if (lx + lz).rem_euclid(3) == 0 {
                quartz
            } else {
                clay_white
            }
        });
        // Safe 1-block marble fountain basins at diagonal quadrants + arched cardinal fountain baldachin!
        for &(ox, oz) in &[(2, 2), (-2, 2), (2, -2), (-2, -2)] {
            canvas.place_safe_water(dx + ox, dy_isl, dz + oz, quartz);
        }
        // Cardinal marble fountain arches springing from (±4, 0), (0, ±4) to central golden spire (+8)!
        for &(ox, oz) in &[(4, 0), (-4, 0), (0, 4), (0, -4)] {
            ensure_column_foundation(&mut canvas, dx + ox, dy_isl, dz + oz, quartz, strata, 3);
            for h in 1i32..=4 {
                canvas.set(dx + ox, dy_isl + h, dz + oz, if h == 4 { brick } else { quartz_pillar });
            }
            canvas.set(dx + ox.signum() * 3, dy_isl + 5, dz + oz.signum() * 3, clay_orange);
            canvas.set(dx + ox.signum() * 2, dy_isl + 6, dz + oz.signum() * 2, quartz);
            canvas.set(dx + ox.signum(), dy_isl + 6, dz + oz.signum(), brick);
        }
        // Central hanging terracotta cupola over fountain (dy = 6..=8) + potted Venetian flowers
        canvas.set(dx, dy_isl + 6, dz, sea_lantern);
        canvas.set(dx, dy_isl + 7, dz, brick);
        canvas.set(dx, dy_isl + 8, dz, gold);
        for &(ox, oz) in &[(4, 2), (-4, -2)] {
            canvas.place_flower_pot(BlockPos::new(dx + ox, dy_isl + 1, dz + oz), "minecraft:red_flower", 0);
        }
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, quartz));
    }

    // --- 4 Venetian Waterfront Palazzo & Campanile Bases (R = 68, Completely distinct from Amber Bastion!) ---
    let mut teams = Vec::with_capacity(4);
    for (idx, (color, frame)) in four_team_frames(DECK_Y, 68).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);
        let team_wool = BlockState::new(block::WOOL, wm);

        // Unique 2D Deck: Venetian Waterfront Quay with Recessed Enclosed Gondola Slips!
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -10,
            9,
            -10,
            10,
            11,
            740 + idx as u32,
            strata,
            |f, s| {
                if f <= 5 {
                    s.abs() <= 10
                } else {
                    s.abs() <= 8
                }
            },
            |f, s| {
                if f == 9 || f == -10 || s.abs() == 10 || (f > 5 && s.abs() == 8) {
                    quartz
                } else if s.abs() <= 1 && f >= -2 {
                    clay_white
                } else if (f + s).rem_euclid(4) == 0 {
                    brick
                } else {
                    stone_brick
                }
            },
        );

        // Unique 3D Architecture: 2-Story Venetian Waterfront Palazzo Facade + Flower Balconies + Right Campanile!
        // NO pitched roof, NO generic front frame arch!
        // 1. Grand 2-Story Terracotta Palazzo Wall (f = -10, s = -9..+5, dy = 1..=8) with stepped Renaissance parapet!
        for dy in 1i32..=8 {
            for s in -9i32..=5 {
                let top_h = if (-4..=0).contains(&s) { 8 } else { 7 };
                if dy > top_h {
                    continue;
                }
                let mat = if s == -9 || s == -5 || s == 1 || s == 5 {
                    quartz_pillar
                } else if dy == 1 || dy == 4 || dy == top_h {
                    quartz
                } else if (dy == 2 || dy == 3 || dy == 5 || dy == 6) && (s == -7 || s == -3 || s == -1 || s == 3) {
                    glass_pane
                } else if dy == 5 {
                    team_clay
                } else {
                    clay_yellow
                };
                frame.set(&mut canvas, -10, dy, s, mat);
            }
        }
        // Overhanging 2nd-story Venetian Balcony Loggia (f = -9..-8, s = -8..+4, dy = 4) with iron rails & flower boxes!
        for s in -8i32..=4 {
            frame.set(&mut canvas, -9, 4, s, quartz);
            frame.set(&mut canvas, -8, 4, s, quartz_slab);
            if s.rem_euclid(2) == 0 {
                frame.set(&mut canvas, -9, 5, s, iron_bars);
            } else {
                frame.place_flower_pot(&mut canvas, -9, 5, s, "minecraft:red_flower", 0);
            }
        }
        // Ground-floor arched Venetian loggia columns (f = -8, s = -8, -4, 0, 4) with hanging lanterns
        for &s in &[-8, -4, 0, 4] {
            for dy in 1i32..=4 {
                frame.set(&mut canvas, -8, dy, s, if dy == 4 { brick } else { quartz_pillar });
            }
        }
        frame.set(&mut canvas, -9, 3, -6, glow);
        frame.set(&mut canvas, -9, 3, 2, glow);

        // 2. Slender Palazzo Corner Bell-Campanile on RIGHT Rear (f = -10..-7, s = +6..+9, dy = 1..=14)!
        for dy in 1i32..=9 {
            for f_pos in -10i32..=-7 {
                for s in 6i32..=9 {
                    let on_edge = f_pos == -10 || f_pos == -7 || s == 6 || s == 9;
                    if !on_edge {
                        frame.set(&mut canvas, f_pos, dy, s, clay_orange);
                        continue;
                    }
                    let is_corner = (f_pos == -10 || f_pos == -7) && (s == 6 || s == 9);
                    let mat = if is_corner {
                        if dy % 3 == 0 { quartz } else { brick }
                    } else if dy == 9 {
                        quartz
                    } else {
                        clay_orange
                    };
                    frame.set(&mut canvas, f_pos, dy, s, mat);
                }
            }
        }
        // Open marble belfry (dy = 10..=11) + brick pyramid roof (dy = 12..=14)
        for dy in 10i32..=11 {
            for &(fp, sp) in &[(-10, 6), (-10, 9), (-7, 6), (-7, 9)] {
                frame.set(&mut canvas, fp, dy, sp, quartz_pillar);
            }
        }
        frame.set(&mut canvas, -8, 10, 7, gold);
        frame.set(&mut canvas, -8, 11, 7, glow);
        for f_pos in -10i32..=-7 {
            for s in 6i32..=9 {
                frame.set(&mut canvas, f_pos, 12, s, brick);
            }
        }
        for f_pos in -9i32..=-8 {
            for s in 7i32..=8 {
                frame.set(&mut canvas, f_pos, 13, s, brick);
            }
        }
        frame.set(&mut canvas, -8, 14, 7, gold);

        // 3. Safe Enclosed 1-Block Venetian Gondola Canal Slips on Left & Right Quays (s = ±8, walled at s = ±9 & ±7!)
        for &s_sign in &[-1i32, 1i32] {
            for f_pos in 0i32..=4 {
                let wp = frame.pos(f_pos, 0, s_sign * 8);
                canvas.place_safe_water(wp.x, DECK_Y, wp.z, stone_brick);
            }
            // Striped Venetian mooring poles beside canals
            frame.set(&mut canvas, 1, 1, s_sign * 9, team_wool);
            frame.set(&mut canvas, 1, 2, s_sign * 9, clay_white);
            frame.set(&mut canvas, 1, 3, s_sign * 9, oak_fence);
            frame.set(&mut canvas, 4, 1, s_sign * 9, team_wool);
            frame.set(&mut canvas, 4, 2, s_sign * 9, clay_white);
            frame.set(&mut canvas, 4, 3, s_sign * 9, glow);
            // Front quay lantern bollards
            frame.set(&mut canvas, 8, 1, s_sign * 7, quartz);
            frame.set(&mut canvas, 8, 2, s_sign * 7, oak_fence);
            frame.set(&mut canvas, 8, 3, s_sign * 7, glow);
            frame.set(&mut canvas, 8, 4, s_sign * 7, sb_slab);
            frame.set(&mut canvas, -2, 1, s_sign * 9, brick);
            frame.place_flower_pot(&mut canvas, -2, 2, s_sign * 9, "minecraft:red_flower", 0);
        }
        frame.place_wall_sign(
            &mut canvas,
            -9,
            2,
            0,
            LocalDir::Forward,
            ["VIA SAN MARCO", "Venetian Canals", "a05777MC", ""],
        );

        support_base_foundations(&mut canvas, &frame, -10, 9, -10, 10, quartz, strata);
        let mut layout = TeamEssentialsLayout::STANDARD_RECT;
        layout.front_edge_f = 9;
        teams.push(stamp_team_essentials(&mut canvas, &frame, color, layout, quartz, glow));
    }

    finalize_arena_world(
        "venetian_canals",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        1, // warm terracotta orange glass
        3, // lagoon turquoise accent
        quartz,
        false,
        9.5,
        20.0,
        6.0,
    )
}

// ============================================================================
// 13. CRYSTAL CAVERNS — Bioluminescent Amethyst & Cyan Geode Cathedral
// ============================================================================
pub fn build_crystal_caverns() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::EXTREME_HILLS);

    let obsidian = BlockState::new(block::OBSIDIAN, 0);
    let coal = BlockState::new(block::COAL_BLOCK, 0);
    let stone = BlockState::new(block::STONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let cracked_sb = BlockState::new(block::STONE_BRICK, 2);
    let sb_slab = BlockState::new(block::STONE_SLAB, 5);
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let quartz_slab = BlockState::new(block::STONE_SLAB, 7);
    let prism_dark = BlockState::new(block::PRISMARINE, 2);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let clay_purple = BlockState::new(block::STAINED_HARDENED_CLAY, 10);
    let clay_cyan = BlockState::new(block::STAINED_HARDENED_CLAY, 9);
    let glass_purple = BlockState::new(block::STAINED_GLASS, 10);
    let glass_mag = BlockState::new(block::STAINED_GLASS, 2);
    let glass_lb = BlockState::new(block::STAINED_GLASS, 3);
    let glass_cyan = BlockState::new(block::STAINED_GLASS, 9);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: obsidian,
        deep_primary: stone,
        deep_secondary: coal,
        accent: clay_purple,
        tip: Some(glass_purple),
    };

    // --- Mid Island: Bioluminescent Quartz Geode Cathedral (+24) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 20.0, 20.0, 14, 801, strata, |dx, dz, r| {
        if r > 0.90 {
            obsidian
        } else if dx.abs() <= 2 || dz.abs() <= 2 {
            if (dx + dz).rem_euclid(4) == 0 {
                sea_lantern
            } else {
                quartz
            }
        } else if (dx * dx + dz * dz) % 13 == 0 {
            clay_purple
        } else {
            cracked_sb
        }
    });

    for &(ux, uz) in &[
        (1.0, 0.0),
        (-1.0, 0.0),
        (0.0, 1.0),
        (0.0, -1.0),
        (0.707, 0.707),
        (-0.707, 0.707),
        (0.707, -0.707),
        (-0.707, -0.707),
    ] {
        build_sweeping_buttress(&mut canvas, 0, DECK_Y + 1, 0, ux, uz, 17.0, 1.5, 22.0, obsidian, quartz);
    }

    build_crystal_spire(&mut canvas, 0, DECK_Y + 1, 0, 0.0, 1.0, 0.0, 20, glass_purple, glass_mag, sea_lantern);
    build_crystal_spire(&mut canvas, 2, DECK_Y + 1, 2, 0.45, 0.9, 0.45, 13, glass_lb, glass_cyan, sea_lantern);
    build_crystal_spire(&mut canvas, -2, DECK_Y + 1, -2, -0.45, 0.9, -0.45, 13, glass_lb, glass_cyan, sea_lantern);
    build_crystal_spire(&mut canvas, -2, DECK_Y + 1, 2, -0.45, 0.9, 0.45, 13, glass_mag, glass_purple, sea_lantern);
    build_crystal_spire(&mut canvas, 2, DECK_Y + 1, -2, 0.45, 0.9, -0.45, 13, glass_mag, glass_purple, sea_lantern);
    canvas.set(0, DECK_Y + 24, 0, sea_lantern);

    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in [(11, -11), (11, 11), (-11, 11), (-11, -11)] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, clay_cyan));
        let lx = ex + ex.signum() * 3;
        let lz = ez + ez.signum() * 3;
        ensure_column_foundation(&mut canvas, lx, DECK_Y, lz, obsidian, strata, 3);
        build_stone_lantern(&mut canvas, lx, DECK_Y + 1, lz, cobble_wall, sea_lantern, quartz_slab);
    }

    // --- 4 Strictly 4-Fold Symmetric Cracked Geode Diamond Islands at (±44, DECK_Y + 1, ±44) ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in [(44, -44), (44, 44), (-44, 44), (-44, -44)].iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 6.0, 6.0, 12, 820 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                obsidian
            } else if (lx + lz).rem_euclid(3) == 0 {
                quartz
            } else {
                stone_brick
            }
        });
        // Strictly symmetric 4-way diagonal crystal cluster (0.00 rotational symmetry spread!)
        for &(sx, sz, ga, gb) in &[
            (1i32, 1i32, glass_purple, glass_mag),
            (-1, -1, glass_purple, glass_mag),
            (-1, 1, glass_lb, glass_cyan),
            (1, -1, glass_lb, glass_cyan),
        ] {
            let bx = dx + sx * 3;
            let bz = dz + sz * 3;
            ensure_column_foundation(&mut canvas, bx, dy_isl, bz, obsidian, strata, 3);
            build_crystal_spire(
                &mut canvas,
                bx,
                dy_isl + 1,
                bz,
                f64::from(sx) * 0.35,
                1.0,
                f64::from(sz) * 0.35,
                7,
                ga,
                gb,
                sea_lantern,
            );
        }
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, clay_purple));
    }

    // --- 4 Faceted Geode Crystal Cavern Bases (R = 68) ---
    let mut teams = Vec::with_capacity(4);
    for (idx, (color, frame)) in four_team_frames(DECK_Y, 68).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);

        // Unique 2D Deck: Faceted Crystalline Star-Geode Island with sharp diagonal shard spurs!
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -10,
            9,
            -10,
            10,
            13,
            840 + idx as u32,
            strata,
            |f, s| {
                let d_man = (f + 1).abs() + s.abs();
                d_man <= 14 && (-10..=9).contains(&f) && s.abs() <= 10
            },
            |f, s| {
                let d_man = (f + 1).abs() + s.abs();
                if d_man >= 13 || f == 9 || f == -10 {
                    obsidian
                } else if s.abs() == 2 && (-5..=6).contains(&f) && f % 2 == 0 {
                    sea_lantern
                } else if s.abs() <= 1 && f >= -2 {
                    quartz
                } else if (f + s).rem_euclid(4) == 0 {
                    prism_dark
                } else {
                    stone_brick
                }
            },
        );

        // Unique 3D Architecture: Sweeping Ribbed Obsidian Geode Shell Vault + 4 Massive Crystal Clusters!
        // Curved faceted obsidian shell arching directly over the rear crystal cavern (f = -10..-5)
        for f_pos in -10i32..=-5 {
            let reach_s = (13 - (f_pos + 1).abs()).min(7);
            for s in -reach_s..=reach_s {
                let dome_h = 8 - ((s.abs() * s.abs()) / 9) - ((f_pos + 10) / 2);
                if f_pos == -10 {
                    for dy in 1..=dome_h.max(3) {
                        let mat = if dy == 3 && s.abs() <= 2 {
                            glass_purple
                        } else if dy == 1 {
                            obsidian
                        } else if dy == dome_h {
                            quartz
                        } else {
                            clay_purple
                        };
                        frame.set(&mut canvas, f_pos, dy, s, mat);
                    }
                } else if s.abs() == reach_s {
                    for dy in 1..=dome_h.max(3) {
                        frame.set(&mut canvas, f_pos, dy, s, if dy == 3 { team_clay } else { obsidian });
                    }
                } else {
                    let mat = if s == 0 {
                        sea_lantern
                    } else if (f_pos + s).rem_euclid(2) == 0 {
                        obsidian
                    } else {
                        glass_purple
                    };
                    frame.set(&mut canvas, f_pos, dome_h.max(5), s, mat);
                }
            }
        }

        // 4 Massive Symmetric Bioluminescent Crystal Spires erupting diagonally from geode flanks!
        for &(s_sign, glass_a, glass_b) in &[(-1i32, glass_purple, glass_mag), (1i32, glass_lb, glass_cyan)] {
            let dir_s = frame.world_dir(if s_sign > 0 { LocalDir::Right } else { LocalDir::Left });
            let (dsx, _, dsz) = dir_s.offset();
            let p1 = frame.pos(-4, 1, s_sign * 8);
            ensure_column_foundation(&mut canvas, p1.x, DECK_Y, p1.z, obsidian, strata, 3);
            build_crystal_spire(
                &mut canvas,
                p1.x,
                p1.y,
                p1.z,
                f64::from(dsx) * 0.42,
                1.0,
                f64::from(dsz) * 0.42,
                10,
                glass_a,
                glass_b,
                sea_lantern,
            );
            let p2 = frame.pos(1, 1, s_sign * 8);
            ensure_column_foundation(&mut canvas, p2.x, DECK_Y, p2.z, obsidian, strata, 3);
            build_crystal_spire(
                &mut canvas,
                p2.x,
                p2.y,
                p2.z,
                f64::from(dsx) * 0.35,
                1.0,
                f64::from(dsz) * 0.35,
                6,
                glass_b,
                glass_a,
                sea_lantern,
            );
            // Themed Crystal Banners cleanly on solid obsidian plinths!
            frame.set(&mut canvas, 4, 1, s_sign * 6, obsidian);
            frame.place_banner(&mut canvas, 4, 2, s_sign * 6, LocalDir::Forward, wm, &[("mr", 10)]);
            // Front crystal sconces
            frame.set(&mut canvas, 7, 1, s_sign * 5, obsidian);
            frame.set(&mut canvas, 7, 2, s_sign * 5, iron_bars);
            frame.set(&mut canvas, 7, 3, s_sign * 5, sea_lantern);
            frame.set(&mut canvas, 7, 4, s_sign * 5, sb_slab);
        }
        frame.place_wall_sign(
            &mut canvas,
            -9,
            2,
            0,
            LocalDir::Forward,
            ["CRYSTAL CAVERNS", "Geode Sanctum", "a05777MC", ""],
        );

        support_base_foundations(&mut canvas, &frame, -10, 9, -10, 10, obsidian, strata);
        let mut layout = TeamEssentialsLayout::STANDARD_RECT;
        layout.front_edge_f = 9;
        teams.push(stamp_team_essentials(&mut canvas, &frame, color, layout, stone_brick, glow));
    }

    finalize_arena_world(
        "crystal_caverns",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        10, // amethyst purple glass
        3,  // bioluminescent cyan accent
        obsidian,
        false,
        9.5,
        20.0,
        6.0,
    )
}

// ============================================================================
// 14. AMBER BASTION — Signature a05777MC Obsidian Forge War Keep (Quads + Rush!)
// ============================================================================
pub fn build_amber_bastion() -> BuiltArenaWorld {
    const DECK_Y: i32 = 64;
    let mut canvas = MapCanvas::new(biome::MESA);

    let obsidian = BlockState::new(block::OBSIDIAN, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let cracked_sb = BlockState::new(block::STONE_BRICK, 2);
    let sb_slab = BlockState::new(block::STONE_SLAB, 5);
    let nether_brick = BlockState::new(block::NETHER_BRICK, 0);
    let nb_fence = BlockState::new(block::NETHER_BRICK_FENCE, 0);
    let red_ss = BlockState::new(block::RED_SANDSTONE, 0);
    let clay_orange = BlockState::new(block::STAINED_HARDENED_CLAY, 1);
    let clay_brown = BlockState::new(block::STAINED_HARDENED_CLAY, 12);
    let glass_orange = BlockState::new(block::STAINED_GLASS, 1);
    let iron = BlockState::new(block::IRON_BLOCK, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let anvil = BlockState::new(block::ANVIL, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);
    let lamp = BlockState::new(block::LIT_REDSTONE_LAMP, 0);
    let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);

    let strata = StrataPalette {
        sub_surface: obsidian,
        deep_primary: stone_brick,
        deep_secondary: nether_brick,
        accent: clay_orange,
        tip: Some(glow),
    };

    // --- Mid Island: Monumental Forged-Anvil & Obsidian Furnace Citadel (+24) ---
    sculpt_round_island(&mut canvas, 0, DECK_Y, 0, 20.0, 20.0, 13, 901, strata, |dx, dz, r| {
        if r > 0.90 {
            clay_orange
        } else if dx.abs() <= 2 || dz.abs() <= 2 {
            if (dx + dz).rem_euclid(4) == 0 {
                red_ss
            } else {
                stone_brick
            }
        } else if (dx + dz).rem_euclid(5) == 0 {
            cracked_sb
        } else {
            obsidian
        }
    });

    for d in -14i32..=14 {
        if d.abs() >= 5 && d.abs() <= 14 {
            canvas.place_sealed_lava(d, DECK_Y - 1, 0, 1, obsidian);
            canvas.place_sealed_lava(0, DECK_Y - 1, d, 1, obsidian);
        }
    }

    // Monumental Obsidian & Amber Furnace Tower crowned by Giant Sculpted Blacksmith Anvil (+24)!
    // Bright open ground forge chamber + solid-core upper furnace shaft (zero dark cavities!)
    canvas.set(0, DECK_Y, 0, lamp);
    for dy in 1i32..=14 {
        let r: i32 = if dy <= 4 { 4 } else { 3 };
        for dx in -r..=r {
            for dz in -r..=r {
                let on_edge = dx.abs() == r || dz.abs() == r;
                if dy <= 4 && !on_edge {
                    if dy == 4 {
                        canvas.set(dx, DECK_Y + dy, dz, if dx == 0 && dz == 0 { lamp } else { obsidian });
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
                    if dy % 3 == 0 { clay_orange } else { obsidian }
                } else if dy == 7 && (dx == 0 || dz == 0) {
                    lamp
                } else if (6..=8).contains(&dy) && (dx.abs() <= 1 || dz.abs() <= 1) {
                    iron_bars
                } else if dy == 12 {
                    gold
                } else {
                    stone_brick
                };
                canvas.set(dx, DECK_Y + dy, dz, mat);
            }
        }
    }
    canvas.fill(-3, DECK_Y + 15, -2, 3, DECK_Y + 16, 2, obsidian);
    canvas.fill(-2, DECK_Y + 17, -1, 2, DECK_Y + 18, 1, iron);
    canvas.fill(-5, DECK_Y + 19, -2, 5, DECK_Y + 21, 2, iron);
    canvas.fill(-6, DECK_Y + 20, -1, -6, DECK_Y + 21, 1, gold);
    canvas.fill(6, DECK_Y + 20, -1, 6, DECK_Y + 21, 1, gold);
    canvas.set(0, DECK_Y + 22, 0, lamp);
    canvas.set(0, DECK_Y + 23, 0, glass_orange);
    canvas.set(0, DECK_Y + 24, 0, glow);

    let mut emerald_gens = Vec::with_capacity(4);
    for (ex, ez) in [(11, -11), (11, 11), (-11, 11), (-11, -11)] {
        emerald_gens.push(stamp_generator_pad(&mut canvas, ex, DECK_Y, ez, emerald, clay_orange));
        let lx = ex + ex.signum() * 3;
        let lz = ez + ez.signum() * 3;
        ensure_column_foundation(&mut canvas, lx, DECK_Y, lz, obsidian, strata, 3);
        build_stone_lantern(&mut canvas, lx, DECK_Y + 1, lz, nb_fence, glow, sb_slab);
    }

    // --- 4 Forged Obsidian Anvil-Arch Diamond Islands at (±43, DECK_Y + 1, ±43) ---
    let mut diamond_gens = Vec::with_capacity(4);
    for (idx, &(dx, dz)) in [(43, -43), (43, 43), (-43, 43), (-43, -43)].iter().enumerate() {
        let dy_isl = DECK_Y + 1;
        sculpt_round_island(&mut canvas, dx, dy_isl, dz, 6.0, 6.0, 11, 920 + idx as u32, strata, |lx, lz, r| {
            if r > 0.85 {
                obsidian
            } else if (lx + lz).rem_euclid(3) == 0 {
                clay_orange
            } else {
                stone_brick
            }
        });
        // Unique Dia Arch: Diagonal Forged Obsidian Anvil Arch spanning across the diamond pad!
        let sx = dx.signum();
        let sz = dz.signum();
        for &sign in &[-1i32, 1i32] {
            let px = dx + sx * sign * 3;
            let pz = dz - sz * sign * 3;
            ensure_column_foundation(&mut canvas, px, dy_isl, pz, obsidian, strata, 3);
            for h in 1i32..=5 {
                canvas.set(px, dy_isl + h, pz, if h == 3 { clay_orange } else { obsidian });
            }
            canvas.set(px - sx * sign, dy_isl + 6, pz + sz * sign, iron);
            canvas.set(px - sx * sign * 2, dy_isl + 7, pz + sz * sign * 2, gold);
        }
        // Suspended blacksmith anvil crown above the diamond pad (dy = +7..+9)
        canvas.set(dx, dy_isl + 7, dz, lamp);
        canvas.set(dx, dy_isl + 8, dz, iron);
        canvas.set(dx, dy_isl + 9, dz, glow);
        // Twin flanking forged anvils on opposite diagonal
        canvas.set(dx + sx * 3, dy_isl + 1, dz + sz * 3, anvil);
        canvas.set(dx - sx * 3, dy_isl + 1, dz - sz * 3, anvil);
        diamond_gens.push(stamp_generator_pad(&mut canvas, dx, dy_isl, dz, diamond, gold));
    }

    // --- 4 Signature a05777MC Obsidian Twin-Tower Forge War Keeps (R = 66, Rush front_margin = 3!) ---
    let mut teams = Vec::with_capacity(4);
    for (idx, (color, frame)) in four_team_frames(DECK_Y, 66).into_iter().enumerate() {
        let wm = block::wool_meta_for_color(color);
        let team_clay = BlockState::new(block::STAINED_HARDENED_CLAY, wm);

        // Unique 2D Deck: Fortified Square-Bastion Obsidian Keep with Projecting Rear Corner Bastions & Extended Rush Apron!
        sculpt_framed_island(
            &mut canvas,
            &frame,
            -10,
            10,
            -9,
            9,
            12,
            940 + idx as u32,
            strata,
            |f, s| {
                if f <= -5 {
                    s.abs() <= 9
                } else if f <= 5 {
                    s.abs() <= 8
                } else {
                    s.abs() <= 6
                }
            },
            |f, s| {
                if f == 10 || f == -10 || s.abs() == 9 || (f > 5 && s.abs() == 6) {
                    clay_orange
                } else if s.abs() <= 1 && f >= -2 {
                    stone_brick
                } else if (f + s).rem_euclid(4) == 0 {
                    clay_brown
                } else {
                    cracked_sb
                }
            },
        );

        // Unique 3D Architecture: Twin-Tower Obsidian Blacksmith Keep + Open-Air Central Smithy Hood (NO pitched roof!)
        // 1. Twin Heavy Solid-Core Corner War Bastion Towers (s = ±6..±9, f = -10..-6, dy = 1..=11)!
        for &s_sign in &[-1i32, 1i32] {
            for dy in 1i32..=10 {
                for f_pos in -10i32..=-6 {
                    for s_off in 6i32..=9 {
                        let s = s_sign * s_off;
                        let on_edge = f_pos == -10 || f_pos == -6 || s_off == 6 || s_off == 9;
                        if !on_edge {
                            frame.set(&mut canvas, f_pos, dy, s, stone_brick);
                            continue;
                        }
                        let is_corner = (f_pos == -10 || f_pos == -6) && (s_off == 6 || s_off == 9);
                        let mat = if is_corner {
                            obsidian
                        } else if dy == 10 {
                            if (f_pos + s_off) % 2 == 0 { obsidian } else { sb_slab }
                        } else if dy == 5 {
                            clay_orange
                        } else if dy == 7 && f_pos == -6 {
                            team_clay
                        } else {
                            stone_brick
                        };
                        frame.set(&mut canvas, f_pos, dy, s, mat);
                    }
                }
            }
            // Blazing amber brazier beacon crowning each fortress tower (dy = 11..=12)
            frame.set(&mut canvas, -8, 11, s_sign * 7, glow);
            frame.set(&mut canvas, -8, 12, s_sign * 7, iron_bars);
            // P0-6 FIX: Heraldic Amber Banners cleanly standing on solid stone gateway pillars (dy=1..=5 pillar, dy=6 banner, dy=7 AIR!)
            for dy in 1i32..=5 {
                frame.set(&mut canvas, -6, dy, s_sign * 5, if dy == 5 { obsidian } else { stone_brick });
            }
            frame.place_banner(&mut canvas, -6, 6, s_sign * 5, LocalDir::Forward, 1, &[("mc", 15)]);
            // Front fortress courtyard braziers (well outside Rush Layer-3 wrap at f = 8, s = ±5!)
            frame.set(&mut canvas, 8, 1, s_sign * 5, obsidian);
            frame.set(&mut canvas, 8, 2, s_sign * 5, glow);
            frame.set(&mut canvas, 8, 3, s_sign * 5, iron_bars);
            frame.set(&mut canvas, 8, 4, s_sign * 5, sb_slab);
            frame.set_quartz_pillar(&mut canvas, -5, 1, s_sign * 7, LocalAxis::Y);
            frame.set(&mut canvas, -5, 2, s_sign * 7, lamp);
        }

        // 2. Central Battlemented Curtain Wall + Open-Air Obsidian Blacksmith Forge Hood (s = -5..+5)!
        for dy in 1i32..=6 {
            for s in -5i32..=5 {
                let mat = if dy == 6 {
                    if s % 2 == 0 { obsidian } else { sb_slab }
                } else if dy == 5 {
                    clay_orange
                } else if dy == 3 && s.abs() <= 2 {
                    iron_bars
                } else {
                    stone_brick
                };
                frame.set(&mut canvas, -10, dy, s, mat);
            }
        }
        // Suspended obsidian blacksmith chimney hood above rear hearth (f = -9..-7, s = -3..+3, dy = 5..=8)
        for f_pos in -9i32..=-7 {
            for s in -3i32..=3 {
                frame.set(&mut canvas, f_pos, 5, s, if f_pos == -8 && s == 0 { lamp } else { obsidian });
                if s.abs() <= 2 && f_pos <= -8 {
                    frame.set(&mut canvas, f_pos, 6, s, nether_brick);
                }
            }
        }
        for dy in 7i32..=9 {
            frame.set(&mut canvas, -9, dy, 0, if dy == 9 { iron_bars } else { obsidian });
            frame.set(&mut canvas, -9, dy, -1, nether_brick);
            frame.set(&mut canvas, -9, dy, 1, nether_brick);
        }
        frame.set_facing_2_5(&mut canvas, -9, 1, -4, block::LIT_FURNACE, LocalDir::Forward);
        frame.set(&mut canvas, -9, 1, 4, anvil);
        frame.place_wall_sign(
            &mut canvas,
            -9,
            2,
            0,
            LocalDir::Forward,
            ["AMBER BASTION", "Obsidian Forge", "a05777MC", ""],
        );

        support_base_foundations(&mut canvas, &frame, -10, 10, -9, 9, obsidian, strata);
        let mut layout = TeamEssentialsLayout::RUSH_RECT;
        layout.front_edge_f = 10;
        teams.push(stamp_team_essentials(&mut canvas, &frame, color, layout, stone_brick, lamp));
    }

    finalize_arena_world(
        "amber_bastion",
        canvas,
        DECK_Y,
        teams,
        diamond_gens,
        emerald_gens,
        1,  // glowing amber glass
        15, // obsidian forge accent
        obsidian,
        true,
        9.5,
        20.0,
        6.0,
    )
}
