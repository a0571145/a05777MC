//! Procedural 1.8.9 PvP Duels Arena generator for a05777MC.
//!
//! Generates 5 visually distinct, symmetric, compact `48×48` PvP arenas (each fitting cleanly
//! inside `4×4 = 16` chunks = ~0.5 MB RAM) with 100% flat solid non-slippery full-cube PvP floors,
//! 20-block clear vertical combat volume (`y = 65..=84` for BuildUHC & Bow/Archer), recessed
//! lighting, and unbroken perimeter + `BARRIER` ceiling containment (`y = 85`) so Ender Pearls
//! and players can never escape:
//!
//! - `colosseum` — Roman Colosseum / 斗兽场
//! - `courtyard` — Medieval Stone Courtyard / 石砌庭院
//! - `temple` — Desert Sandstone Temple / 沙漠神殿
//! - `oasis` — Desert Emerald Oasis / 绿洲遗迹
//! - `glacier` — Frost Citadel / 霜境堡垒

use crate::anvil::{AnvilError, AnvilStorage};
use crate::block;
use crate::chunk::ChunkBlockEntity;
use crate::generator::EmptyGenerator;
use crate::original_maps::primitives::{
    biome, coord_hash, facing_meta_2_5, is_full_standable_solid, LocalAxis, LocalDir, LocalFrame,
    MapCanvas,
};
use crate::world::World;
use a05777mc_nbt::{NbtCompound, NbtTag};
use a05777mc_types::{BlockPos, BlockState, Difficulty, Dimension, Direction};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// Standardized PvP floor Y level across all Duels arenas (players stand at `y = 65.0`).
pub const DUELS_FLOOR_Y: i32 = 64;
/// Solid flat PvP floor half-extent (`x, z ∈ [-22..=22]`).
pub const DUELS_FLOOR_HALF_EXTENT: i32 = 22;
/// Standardized playable interior half-extent (`x, z ∈ [-21..=21]`).
pub const DUELS_PLAYABLE_HALF_EXTENT: i32 = 21;
/// Standardized playable interior max Y (`y ∈ [64..=82]` — 18 buildable layers for BuildUHC + 2 blocks headroom below barrier).
pub const DUELS_PLAYABLE_MAX_Y: i32 = 82;
/// Inner perimeter containment wall coordinate (`max(|x|, |z|) == 23`).
pub const DUELS_WALL_INNER: i32 = 23;
/// Outer architectural footprint limit (`max(|x|, |z|) <= 26`, strictly inside `4×4 = 16` chunks).
pub const DUELS_OUTER_EXTENT: i32 = 26;
/// Watertight `BARRIER` ceiling Y coordinate across `[-23..=23, -23..=23]` (20 full blocks clear air `y = 65..=84`).
pub const DUELS_BARRIER_CEILING_Y: i32 = 85;
/// Standardized playable interior minimum bounds `(-21, 64, -21)`.
pub const DUELS_BOUNDS_MIN: (i32, i32, i32) = (
    -DUELS_PLAYABLE_HALF_EXTENT,
    DUELS_FLOOR_Y,
    -DUELS_PLAYABLE_HALF_EXTENT,
);
/// Standardized playable interior maximum bounds `(21, 82, 21)`.
pub const DUELS_BOUNDS_MAX: (i32, i32, i32) = (
    DUELS_PLAYABLE_HALF_EXTENT,
    DUELS_PLAYABLE_MAX_Y,
    DUELS_PLAYABLE_HALF_EXTENT,
);
/// Standardized Spawn A `(x, y, z, yaw, pitch)` — facing South (`+Z`) directly at Spawn B.
pub const DUELS_SPAWN_A: (f64, f64, f64, f32, f32) = (0.5, 65.0, -16.5, 0.0, 0.0);
/// Standardized Spawn B `(x, y, z, yaw, pitch)` — facing North (`-Z`) directly at Spawn A (34 blocks apart).
pub const DUELS_SPAWN_B: (f64, f64, f64, f32, f32) = (0.5, 65.0, 17.5, 180.0, 0.0);
/// Standardized centered overhead spectator vantage `(x, y, z, yaw, pitch)` overlooking BuildUHC towers cleanly.
pub const DUELS_SPECTATOR_SPAWN: (f64, f64, f64, f32, f32) = (0.5, 78.0, 0.5, 0.0, 45.0);
/// Standardized void elimination threshold.
pub const DUELS_VOID_Y: f64 = 50.0;
/// Exact expected chunk count (`4×4` chunks covering `cx, cz ∈ [-2..=1]`).
pub const DUELS_EXPECTED_CHUNKS: usize = 16;

/// Metadata specification for a procedural Duels arena world.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DuelsMapSpec {
    pub slug: &'static str,
    pub zh_name: &'static str,
    pub en_name: &'static str,
    pub theme_summary: &'static str,
}

/// All 5 canonical procedural Duels arenas generated under `maps/duels/<slug>`.
pub const ALL_DUELS_MAPS: &[DuelsMapSpec] = &[
    DuelsMapSpec {
        slug: "colosseum",
        zh_name: "斗兽场",
        en_name: "Roman Colosseum",
        theme_summary: "Two-tier arched Sandstone & Stone Brick Roman amphitheater with recessed Glowstone lighting, imperial red/blue corner arches, and flush travertine & stone-brick combat ring",
    },
    DuelsMapSpec {
        slug: "courtyard",
        zh_name: "石砌庭院",
        en_name: "Medieval Stone Courtyard",
        theme_summary: "Medieval Stone Brick & Oak Log crenellated courtyard ramparts with 4 corner watchtower pillars, glowing Sea Lantern sconces, outer oak-leaf trellises, and weathered stone-brick crossways",
    },
    DuelsMapSpec {
        slug: "temple",
        zh_name: "沙漠神殿",
        en_name: "Desert Sandstone Temple",
        theme_summary: "Desert Sandstone & Terracotta sanctum with flush inlaid orange/blue geometric hardened-clay carpet, stepped pyramid parapets, and 4 gold-capped corner obelisk pillars",
    },
    DuelsMapSpec {
        slug: "oasis",
        zh_name: "绿洲遗迹",
        en_name: "Desert Emerald Oasis",
        theme_summary: "Sunlit Desert Emerald Oasis with flat warm sandstone & birch-mosaic combat floor, subtle emerald/cyan terracotta trim, ancient sandstone ruins, cascading outer waterfalls behind barrier arches, decorative palm trees, and turquoise & gold banners",
    },
    DuelsMapSpec {
        slug: "glacier",
        zh_name: "霜境堡垒",
        en_name: "Frost Citadel",
        theme_summary: "Frozen Frost Citadel with 100% non-slippery snow, diorite, quartz & glacial stained-clay combat floor, packed-ice & blue stained-glass crystal spires, snow-capped stone-brick ramparts, concealed sea-lantern lighting, and blue & white banners",
    },
];

/// Complete in-memory geometry and standardized coordinates for a built Duels arena.
#[derive(Clone, Debug)]
pub struct BuiltDuelsArena {
    pub spec: DuelsMapSpec,
    pub canvas: MapCanvas,
    pub bounds_min: BlockPos,
    pub bounds_max: BlockPos,
    pub spawn_a: (f64, f64, f64, f32, f32),
    pub spawn_b: (f64, f64, f64, f32, f32),
    pub spectator_spawn: (f64, f64, f64, f32, f32),
    pub void_y: f64,
}

/// Quantitative summary returned after building, validating, and persisting a Duels arena.
#[derive(Clone, Debug)]
pub struct BuiltDuelsReport {
    pub slug: &'static str,
    pub chunk_count: usize,
    pub unique_block_ids: usize,
    pub total_blocks: usize,
    pub tile_entities: usize,
    pub min_floor_light: u8,
}

/// Returns the canonical slugs of all 5 Duels arena maps.
pub fn duels_map_slugs() -> Vec<&'static str> {
    ALL_DUELS_MAPS.iter().map(|s| s.slug).collect()
}

/// Constructs a single Duels arena in memory by slug and validates all PvP geometry,
/// containment, symmetry, chunk-footprint, and lighting invariants before returning.
pub fn build_duels_arena_data(slug: &str) -> Result<BuiltDuelsArena, AnvilError> {
    let built = match slug {
        "colosseum" => build_colosseum(),
        "courtyard" => build_courtyard(),
        "temple" => build_temple(),
        "oasis" => build_oasis(),
        "glacier" => build_glacier(),
        other => {
            return Err(AnvilError::CorruptRegion(format!(
                "unknown Duels arena slug: {other}"
            )));
        }
    };
    let _ = validate_duels_arena(&built)?;
    Ok(built)
}

/// Builds, validates, and saves a single Duels arena `.mca` world into `out_dir`.
pub fn build_duels_map(
    slug: &str,
    out_dir: impl AsRef<Path>,
) -> Result<BuiltDuelsReport, AnvilError> {
    let built = build_duels_arena_data(slug)?;
    let min_floor_light = validate_duels_arena(&built)?;
    save_duels_arena(&built, out_dir, min_floor_light)
}

/// Builds, validates, and saves all 5 Duels arenas into `duels_root/<slug>` (e.g. `maps/duels/<slug>`).
pub fn build_all_duels_maps(
    duels_root: impl AsRef<Path>,
) -> Result<Vec<BuiltDuelsReport>, AnvilError> {
    let root = duels_root.as_ref();
    fs::create_dir_all(root)?;
    let mut reports = Vec::with_capacity(ALL_DUELS_MAPS.len());
    for spec in ALL_DUELS_MAPS {
        let report = build_duels_map(spec.slug, root.join(spec.slug))?;
        reports.push(report);
    }
    Ok(reports)
}

fn save_duels_arena(
    built: &BuiltDuelsArena,
    out_dir: impl AsRef<Path>,
    min_floor_light: u8,
) -> Result<BuiltDuelsReport, AnvilError> {
    let out_dir = out_dir.as_ref();
    clear_region_dir(out_dir)?;
    let storage = AnvilStorage::new(out_dir);
    let world = World::new(
        format!("duels_{}", built.spec.slug),
        Arc::new(EmptyGenerator::new()),
        Some(storage),
        Difficulty::Normal,
        Dimension::Overworld,
    );
    built.canvas.flush_to_world(&world);
    let chunk_count = world.save_all_dirty()?;
    Ok(BuiltDuelsReport {
        slug: built.spec.slug,
        chunk_count,
        unique_block_ids: built.canvas.unique_block_ids().len(),
        total_blocks: built.canvas.blocks.len(),
        tile_entities: built.canvas.block_entities.len(),
        min_floor_light,
    })
}

/// Returns `true` if `block_id` is an opaque, non-slippery full-cube solid block safe for flat PvP
/// floors (excludes air, barriers, slabs, stairs, fences, walls, carpets, glass, liquids, fire,
/// ice, packed ice, slime, and soul sand so knockback & anticheat physics stay 100% uniform).
#[inline]
pub const fn is_pvp_floor_cube(block_id: u16) -> bool {
    is_full_standable_solid(block_id)
        && !block::is_transparent(block_id)
        && !matches!(
            block_id,
            block::BARRIER
                | block::ICE
                | block::PACKED_ICE
                | block::SLIME_BLOCK
                | block::SOUL_SAND
        )
}

/// Validates every gameplay, containment, chunk-budget, decor-attachment, and lighting invariant
/// on a built Duels arena.
/// Returns the minimum effective light level (`max(sky, block)`) across all playable floor tiles.
pub fn validate_duels_arena(built: &BuiltDuelsArena) -> Result<u8, AnvilError> {
    let slug = built.spec.slug;
    let fail = |msg: String| AnvilError::CorruptRegion(format!("[duels/{slug}] {msg}"));

    // 1. Verify compact 4x4 = 16 chunk footprint (`x, z ∈ [-32..=31]`).
    let (min_x, max_x, min_z, max_z) = built.canvas.xz_bounds();
    if min_x < -32 || max_x > 31 || min_z < -32 || max_z > 31 {
        return Err(fail(format!(
            "arena footprint ({min_x}..={max_x}, {min_z}..={max_z}) exceeds 4x4 chunk box [-32..=31]"
        )));
    }
    let chunk_set: HashSet<(i32, i32)> = built
        .canvas
        .blocks
        .keys()
        .map(|p| (p.x.div_euclid(16), p.z.div_euclid(16)))
        .collect();
    if chunk_set.len() != DUELS_EXPECTED_CHUNKS {
        return Err(fail(format!(
            "expected exactly {DUELS_EXPECTED_CHUNKS} chunks (4x4), got {}",
            chunk_set.len()
        )));
    }

    // 2. Verify 100% solid non-slippery full-cube PvP floor at y = 64 across [-22..=22, -22..=22]
    //    and solid sub-floor foundation at y = 62..=63.
    for x in -DUELS_FLOOR_HALF_EXTENT..=DUELS_FLOOR_HALF_EXTENT {
        for z in -DUELS_FLOOR_HALF_EXTENT..=DUELS_FLOOR_HALF_EXTENT {
            let floor_st = built.canvas.get(x, DUELS_FLOOR_Y, z);
            if !is_pvp_floor_cube(floor_st.block_id()) {
                return Err(fail(format!(
                    "non-solid, slippery, or non-full-cube floor block {floor_st:?} at ({x}, {DUELS_FLOOR_Y}, {z})"
                )));
            }
            for sub_y in [DUELS_FLOOR_Y - 2, DUELS_FLOOR_Y - 1] {
                let sub = built.canvas.get(x, sub_y, z);
                if !is_pvp_floor_cube(sub.block_id()) {
                    return Err(fail(format!(
                        "missing solid sub-floor block {sub:?} at ({x}, {sub_y}, {z})"
                    )));
                }
            }
        }
    }

    // 3. Verify 100% clear AIR across [-22..=22, -22..=22] for y = 65..=84 (20 full blocks,
    //    superset of BuildUHC playable volume [-21..=21], y = 65..=82).
    for x in -DUELS_FLOOR_HALF_EXTENT..=DUELS_FLOOR_HALF_EXTENT {
        for z in -DUELS_FLOOR_HALF_EXTENT..=DUELS_FLOOR_HALF_EXTENT {
            for y in (DUELS_FLOOR_Y + 1)..DUELS_BARRIER_CEILING_Y {
                let st = built.canvas.get(x, y, z);
                if !st.is_air() {
                    return Err(fail(format!(
                        "obstructed interior volume at ({x}, {y}, {z}): {st:?}"
                    )));
                }
            }
        }
    }

    // 4. Verify unbroken watertight perimeter wall shell at max(|x|, |z|) == 23 for y = 65..=84.
    for x in -DUELS_WALL_INNER..=DUELS_WALL_INNER {
        for z in -DUELS_WALL_INNER..=DUELS_WALL_INNER {
            if x.abs().max(z.abs()) != DUELS_WALL_INNER {
                continue;
            }
            for y in (DUELS_FLOOR_Y + 1)..DUELS_BARRIER_CEILING_Y {
                let st = built.canvas.get(x, y, z);
                if !is_full_standable_solid(st.block_id()) {
                    return Err(fail(format!(
                        "perimeter containment gap at ({x}, {y}, {z}): {st:?}"
                    )));
                }
            }
        }
    }

    // 5. Verify unbroken BARRIER ceiling at y = 85 across [-23..=23, -23..=23].
    for x in -DUELS_WALL_INNER..=DUELS_WALL_INNER {
        for z in -DUELS_WALL_INNER..=DUELS_WALL_INNER {
            let st = built.canvas.get(x, DUELS_BARRIER_CEILING_Y, z);
            if st.block_id() != block::BARRIER {
                return Err(fail(format!(
                    "ceiling barrier gap at ({x}, {DUELS_BARRIER_CEILING_Y}, {z}): {st:?}"
                )));
            }
        }
    }

    // 6. Verify standardized spawns & spectator clearance.
    for (label, &(sx, sy, sz, _, _)) in [
        ("spawn_a", &built.spawn_a),
        ("spawn_b", &built.spawn_b),
        ("spectator_spawn", &built.spectator_spawn),
    ] {
        let bx = sx.floor() as i32;
        let by = sy.floor() as i32;
        let bz = sz.floor() as i32;
        if bx.abs() > DUELS_PLAYABLE_HALF_EXTENT || bz.abs() > DUELS_PLAYABLE_HALF_EXTENT {
            return Err(fail(format!("{label} ({sx},{sy},{sz}) outside playable XZ")));
        }
        if !built.canvas.get(bx, by, bz).is_air() || !built.canvas.get(bx, by + 1, bz).is_air() {
            return Err(fail(format!("{label} ({sx},{sy},{sz}) obstructed")));
        }
        if label != "spectator_spawn"
            && !is_pvp_floor_cube(built.canvas.get(bx, by - 1, bz).block_id())
        {
            return Err(fail(format!("{label} ({sx},{sy},{sz}) lacks solid floor")));
        }
    }

    // 7. Verify structural integrity of banners, torches, leaves, water, and block entities.
    for (&pos, be) in &built.canvas.block_entities {
        let id = built.canvas.get_pos(pos).block_id();
        let valid = match be.id.as_str() {
            "Banner" => id == block::STANDING_BANNER || id == block::WALL_BANNER,
            "Sign" => id == block::STANDING_SIGN || id == block::WALL_SIGN,
            "FlowerPot" => id == block::FLOWER_POT,
            "Skull" => id == block::SKULL,
            _ => id != block::AIR,
        };
        if !valid {
            return Err(fail(format!(
                "orphaned TileEntity {} at {pos:?} (actual block_id={id})",
                be.id
            )));
        }
    }
    for (&pos, &state) in &built.canvas.blocks {
        let id = state.block_id();
        let meta = state.metadata();
        if id == block::STANDING_BANNER {
            let below = built.canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            let above = built.canvas.get(pos.x, pos.y + 1, pos.z);
            if !is_full_standable_solid(below) {
                return Err(fail(format!(
                    "floating standing banner at {pos:?} (below={below})"
                )));
            }
            if !above.is_air() {
                return Err(fail(format!(
                    "standing banner clipped above at {pos:?} (above={above:?})"
                )));
            }
        } else if id == block::WALL_BANNER {
            let support = match meta {
                2 => (0, 1),  // facing North (-Z) -> supported on South (+Z)
                3 => (0, -1), // facing South (+Z) -> supported on North (-Z)
                4 => (1, 0),  // facing West (-X) -> supported on East (+X)
                5 => (-1, 0), // facing East (+X) -> supported on West (-X)
                _ => {
                    return Err(fail(format!(
                        "invalid wall banner facing meta {meta} at {pos:?}"
                    )));
                }
            };
            let behind = built
                .canvas
                .get(pos.x + support.0, pos.y, pos.z + support.1)
                .block_id();
            if !is_full_standable_solid(behind) || behind == block::BARRIER {
                return Err(fail(format!(
                    "wall banner at {pos:?} not attached to solid wall block (behind={behind})"
                )));
            }
            let below = built.canvas.get(pos.x, pos.y - 1, pos.z);
            if !below.is_air() {
                return Err(fail(format!(
                    "wall banner clipped below at {pos:?} (below={below:?})"
                )));
            }
        } else if id == block::TORCH {
            let supported = match meta {
                1 => is_full_standable_solid(built.canvas.get(pos.x - 1, pos.y, pos.z).block_id()),
                2 => is_full_standable_solid(built.canvas.get(pos.x + 1, pos.y, pos.z).block_id()),
                3 => is_full_standable_solid(built.canvas.get(pos.x, pos.y, pos.z - 1).block_id()),
                4 => is_full_standable_solid(built.canvas.get(pos.x, pos.y, pos.z + 1).block_id()),
                5 => is_full_standable_solid(built.canvas.get(pos.x, pos.y - 1, pos.z).block_id()),
                _ => false,
            };
            if !supported {
                return Err(fail(format!(
                    "unsupported torch (meta={meta}) at {pos:?}"
                )));
            }
        } else if id == block::LEAVES || id == block::LEAVES2 {
            if (meta & 4) == 0 {
                return Err(fail(format!(
                    "decayable leaves (missing | 4 no-decay bit, meta={meta}) at {pos:?}"
                )));
            }
            if pos.x.abs().max(pos.z.abs()) <= DUELS_WALL_INNER {
                return Err(fail(format!(
                    "leaves intrude into inner perimeter at {pos:?}"
                )));
            }
        } else if id == block::WATER || id == block::FLOWING_WATER {
            if pos.x.abs().max(pos.z.abs()) <= DUELS_WALL_INNER {
                return Err(fail(format!(
                    "water intrudes inside barrier wall at {pos:?}"
                )));
            }
            let below = built.canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if below != block::WATER && below != block::FLOWING_WATER && !block::is_solid(below) {
                return Err(fail(format!(
                    "unsupported water over air at {pos:?} (below={below})"
                )));
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = built.canvas.get(pos.x + dx, pos.y, pos.z + dz).block_id();
                if nb != block::WATER && nb != block::FLOWING_WATER && !block::is_solid(nb) {
                    return Err(fail(format!(
                        "uncapped water spilling into air at {pos:?} toward ({dx},{dz}) (nb={nb})"
                    )));
                }
            }
        }
    }

    // 8. Verify flushed real-chunk lighting across all playable floor tiles (y = 65).
    let world = World::new(
        format!("verify_duels_{slug}"),
        Arc::new(EmptyGenerator::new()),
        None,
        Difficulty::Normal,
        Dimension::Overworld,
    );
    built.canvas.flush_to_world(&world);
    let mut min_light = 15u8;
    for x in -DUELS_PLAYABLE_HALF_EXTENT..=DUELS_PLAYABLE_HALF_EXTENT {
        for z in -DUELS_PLAYABLE_HALF_EXTENT..=DUELS_PLAYABLE_HALF_EXTENT {
            let pos = BlockPos::new(x, DUELS_FLOOR_Y + 1, z);
            let light = sample_effective_light(&world, pos);
            if light < min_light {
                min_light = light;
            }
        }
    }
    if min_light < 12 {
        return Err(fail(format!(
            "playable floor lighting too dim: min_light={min_light} (<12)"
        )));
    }

    Ok(min_light)
}

fn sample_effective_light(world: &World, pos: BlockPos) -> u8 {
    let (sky, blk) = world.get_light_levels(pos);
    sky.max(blk)
}

/// Places a wall-mounted 1.8.9 Banner (`177`) with authentic `Banner` TileEntity NBT oriented
/// facing `facing` relative to `frame` (so the solid support block sits at `facing.opposite()`).
#[allow(clippy::too_many_arguments)]
fn place_frame_wall_banner(
    frame: &LocalFrame,
    canvas: &mut MapCanvas,
    f: i32,
    dy: i32,
    s: i32,
    facing: LocalDir,
    wool_meta: u8,
    patterns: &[(&str, u8)],
) {
    let pos = frame.pos(f, dy, s);
    let meta = facing_meta_2_5(frame.world_dir(facing));
    canvas.set_pos(pos, BlockState::new(block::WALL_BANNER, meta));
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

/// Returns the 4 outward-facing cardinal [`LocalFrame`]s anchored at `(0, 64, 0)`:
/// `[North (-Z / Spawn A), South (+Z / Spawn B), East (+X), West (-X)]`.
fn four_wall_frames() -> [LocalFrame; 4] {
    [
        LocalFrame::new(0, DUELS_FLOOR_Y, 0, Direction::North),
        LocalFrame::new(0, DUELS_FLOOR_Y, 0, Direction::South),
        LocalFrame::new(0, DUELS_FLOOR_Y, 0, Direction::East),
        LocalFrame::new(0, DUELS_FLOOR_Y, 0, Direction::West),
    ]
}

/// Stamps the solid 2-layer base foundation (`y = 62` Bedrock + `y = 63` sub-base) across
/// `[-extent..=extent, -extent..=extent]` so nothing can ever clip beneath the arena floor.
fn fill_base_foundation(canvas: &mut MapCanvas, extent: i32, sub_layer: BlockState) {
    let bedrock = BlockState::new(block::BEDROCK, 0);
    canvas.fill(
        -extent,
        DUELS_FLOOR_Y - 2,
        -extent,
        extent,
        DUELS_FLOOR_Y - 2,
        extent,
        bedrock,
    );
    canvas.fill(
        -extent,
        DUELS_FLOOR_Y - 1,
        -extent,
        extent,
        DUELS_FLOOR_Y - 1,
        extent,
        sub_layer,
    );
}

/// Finalizes containment invariants on every Duels arena:
/// 1. Clears all playable interior air `[-22..=22, -22..=22], y ∈ [65..=84]` (20 clear blocks!)
/// 2. Seals every open/non-full-solid cell on `max(|x|, |z|) == 23, y ∈ [65..=84]` with `BARRIER`
/// 3. Places an unbroken `BARRIER` ceiling across `[-23..=23, -23..=23]` at `y = 85`
fn seal_arena_enclosure(canvas: &mut MapCanvas) {
    let barrier = BlockState::new(block::BARRIER, 0);

    // 1. Guarantee 100% unobstructed interior air up to ceiling.
    canvas.clear_box(
        -DUELS_FLOOR_HALF_EXTENT,
        DUELS_FLOOR_Y + 1,
        -DUELS_FLOOR_HALF_EXTENT,
        DUELS_FLOOR_HALF_EXTENT,
        DUELS_BARRIER_CEILING_Y - 1,
        DUELS_FLOOR_HALF_EXTENT,
    );

    // 2. Seal any recessed arch openings & upper sky wall at max(|x|, |z|) == 23 with BARRIER.
    for x in -DUELS_WALL_INNER..=DUELS_WALL_INNER {
        for z in -DUELS_WALL_INNER..=DUELS_WALL_INNER {
            if x.abs().max(z.abs()) != DUELS_WALL_INNER {
                continue;
            }
            for y in (DUELS_FLOOR_Y + 1)..DUELS_BARRIER_CEILING_Y {
                let st = canvas.get(x, y, z);
                if !is_full_standable_solid(st.block_id()) {
                    canvas.set(x, y, z, barrier);
                }
            }
        }
    }

    // 3. Unbroken BARRIER ceiling across [-23..=23, -23..=23] at y = 85.
    canvas.fill(
        -DUELS_WALL_INNER,
        DUELS_BARRIER_CEILING_Y,
        -DUELS_WALL_INNER,
        DUELS_WALL_INNER,
        DUELS_BARRIER_CEILING_Y,
        DUELS_WALL_INNER,
        barrier,
    );
}

fn wrap_built_arena(spec: DuelsMapSpec, mut canvas: MapCanvas) -> BuiltDuelsArena {
    seal_arena_enclosure(&mut canvas);
    BuiltDuelsArena {
        spec,
        canvas,
        bounds_min: BlockPos::new(DUELS_BOUNDS_MIN.0, DUELS_BOUNDS_MIN.1, DUELS_BOUNDS_MIN.2),
        bounds_max: BlockPos::new(DUELS_BOUNDS_MAX.0, DUELS_BOUNDS_MAX.1, DUELS_BOUNDS_MAX.2),
        spawn_a: DUELS_SPAWN_A,
        spawn_b: DUELS_SPAWN_B,
        spectator_spawn: DUELS_SPECTATOR_SPAWN,
        void_y: DUELS_VOID_Y,
    }
}

// ================================================================================================
// 1. COLOSSEUM — Roman Colosseum / 斗兽场
// ================================================================================================

fn build_colosseum() -> BuiltDuelsArena {
    let mut canvas = MapCanvas::new(biome::PLAINS);

    let sand_raw = BlockState::new(block::SANDSTONE, 0);
    let sand_chiseled = BlockState::new(block::SANDSTONE, 1);
    let sand_smooth = BlockState::new(block::SANDSTONE, 2);
    let red_sand_smooth = BlockState::new(block::RED_SANDSTONE, 2);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let stone_brick_chiseled = BlockState::new(block::STONE_BRICK, 3);
    let glowstone = BlockState::new(block::GLOWSTONE, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let red_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 14);
    let blue_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 11);
    let red_wool = BlockState::new(block::WOOL, 14);
    let blue_wool = BlockState::new(block::WOOL, 11);
    let sand_slab_top = BlockState::new(block::STONE_SLAB, 9);
    let sand_slab_bot = BlockState::new(block::STONE_SLAB, 1);

    // 1. Solid foundation (y = 62 bedrock, y = 63 stone) across full 53x53 footprint.
    fill_base_foundation(&mut canvas, DUELS_OUTER_EXTENT, BlockState::new(block::STONE, 0));

    // 2. Flat 100% solid full-cube Roman arena floor at y = 64.
    for x in -DUELS_OUTER_EXTENT..=DUELS_OUTER_EXTENT {
        for z in -DUELS_OUTER_EXTENT..=DUELS_OUTER_EXTENT {
            let ax = x.abs();
            let az = z.abs();
            let cheb = ax.max(az);
            let r = f64::from(x).hypot(f64::from(z));

            let mat = if cheb >= 23 {
                sand_smooth
            } else if cheb == 22 {
                stone_brick
            } else if cheb == 21 {
                if (ax + az) % 2 == 0 {
                    sand_chiseled
                } else {
                    sand_smooth
                }
            } else if ax == 0 && az == 0 {
                gold
            } else if ax <= 1 && az <= 1 {
                stone_brick_chiseled
            } else if (5.2..=6.2).contains(&r) {
                if ax <= 1 || az <= 1 {
                    sand_chiseled
                } else {
                    stone_brick
                }
            } else if r < 5.2 {
                if ax == 0 || az == 0 || ax == az {
                    sand_chiseled
                } else {
                    sand_smooth
                }
            } else if (14.5..=15.6).contains(&r) {
                if ax <= 1 || az <= 1 {
                    sand_chiseled
                } else {
                    stone_brick
                }
            } else if (ax <= 1 && (6..=20).contains(&az)) || (az <= 1 && (6..=20).contains(&ax)) {
                if (ax + az) % 3 == 0 {
                    sand_chiseled
                } else {
                    sand_smooth
                }
            } else {
                // Subtle symmetric Roman sand travertine grain.
                let h = coord_hash(ax, DUELS_FLOOR_Y, az, 101) % 10;
                if h < 2 {
                    sand_raw
                } else {
                    sand_smooth
                }
            };
            canvas.set(x, DUELS_FLOOR_Y, z, mat);
        }
    }

    // Flush inlaid spawn rings at Spawn A (0, 64, -17) and Spawn B (0, 64, 17).
    for &(sz, team_clay) in &[(-17i32, red_clay), (17i32, blue_clay)] {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                let mat = if dx == 0 && dz == 0 {
                    sand_smooth
                } else if dx.abs() == 1 && dz.abs() == 1 {
                    sand_chiseled
                } else {
                    team_clay
                };
                canvas.set(dx, DUELS_FLOOR_Y, sz + dz, mat);
            }
        }
    }

    // 3. Two-tier arched Roman Colosseum perimeter walls (y = 65..=74) on all 4 sides.
    let frames = four_wall_frames();
    let pier_positions = [-21i32, -15, -9, -3, 3, 9, 15, 21];
    let bay_centers = [-18i32, -12, -6, 0, 6, 12, 18];

    for (side_idx, frame) in frames.iter().enumerate() {
        let side_banner_wool: u8 = match side_idx {
            0 => 14, // North (Spawn A) -> Imperial Red
            1 => 11, // South (Spawn B) -> Imperial Blue
            2 => 14, // East -> Red accent
            _ => 11, // West -> Blue accent
        };
        let side_stripe = if side_banner_wool == 14 {
            red_clay
        } else {
            blue_clay
        };

        // Continuous lower Roman podium (dy = 1..=2 => y = 65..=66) and mid entablature (dy = 7 => y = 71).
        for along in -22i32..=22 {
            // Podium at depth = 23..=25
            frame.set(&mut canvas, 23, 1, along, stone_brick);
            frame.set(
                &mut canvas,
                23,
                2,
                along,
                if pier_positions.contains(&along) {
                    sand_chiseled
                } else {
                    sand_smooth
                },
            );
            frame.set(&mut canvas, 24, 1, along, sand_raw);
            frame.set(&mut canvas, 24, 2, along, side_stripe);
            frame.set(&mut canvas, 25, 1, along, stone_brick);
            frame.set(&mut canvas, 25, 2, along, sand_raw);

            // Solid mid entablature frieze (y = 71)
            frame.set(
                &mut canvas,
                23,
                7,
                along,
                if along.rem_euclid(2) == 0 {
                    stone_brick
                } else {
                    sand_chiseled
                },
            );
            frame.set(&mut canvas, 24, 7, along, sand_smooth);
            frame.set(&mut canvas, 25, 7, along, stone_brick);
            frame.set(&mut canvas, 26, 7, along, sand_slab_top);

            // Attic crown trim on outer ring (y = 75, depth = 25)
            frame.set(
                &mut canvas,
                25,
                11,
                along,
                if along.rem_euclid(2) == 0 {
                    sand_slab_bot
                } else {
                    sand_smooth
                },
            );
        }

        // Structural Roman piers rising full height y = 65..=74 with exterior pilasters at depth = 26.
        for &p in &pier_positions {
            for dy in 3i32..=6 {
                frame.set(
                    &mut canvas,
                    23,
                    dy,
                    p,
                    if dy == 6 { sand_chiseled } else { sand_smooth },
                );
                frame.set(&mut canvas, 24, dy, p, sand_raw);
                frame.set(&mut canvas, 25, dy, p, stone_brick);
            }
            for dy in 8i32..=10 {
                frame.set(
                    &mut canvas,
                    23,
                    dy,
                    p,
                    if dy == 10 { sand_chiseled } else { stone_brick },
                );
                frame.set(&mut canvas, 24, dy, p, sand_smooth);
                frame.set(&mut canvas, 25, dy, p, sand_smooth);
            }
            // Exterior pilaster buttress at depth = 26 (y = 65..=74)
            for dy in 1i32..=10 {
                frame.set(
                    &mut canvas,
                    26,
                    dy,
                    p,
                    if dy == 1 || dy == 7 || dy == 10 {
                        stone_brick
                    } else {
                        sand_smooth
                    },
                );
            }
        }

        // 7 arched two-tier bays per wall.
        for (bay_i, &c) in bay_centers.iter().enumerate() {
            let bay_wool: u8 = if side_idx < 2 {
                side_banner_wool
            } else if bay_i % 2 == 0 {
                14
            } else {
                11
            };
            let bay_clay = if bay_wool == 14 { red_clay } else { blue_clay };

            // Solid rear colosseum masonry at depth = 25 across dy = 3..=6 and dy = 8..=10
            for off in -2i32..=2 {
                for dy in 3i32..=6 {
                    let mat = if off == 0 && dy == 4 {
                        glowstone
                    } else if off == 0 && dy == 5 {
                        bay_clay
                    } else if dy == 3 {
                        stone_brick
                    } else {
                        sand_raw
                    };
                    frame.set(&mut canvas, 25, dy, c + off, mat);
                }
                for dy in 8i32..=10 {
                    let mat = if off == 0 && dy == 9 {
                        glowstone
                    } else if dy == 10 {
                        stone_brick
                    } else {
                        sand_smooth
                    };
                    frame.set(&mut canvas, 25, dy, c + off, mat);
                }
            }

            // Tier 1 Roman Arch at depth = 24 (dy = 3..=6 => y = 67..=70)
            frame.set(&mut canvas, 24, 3, c - 2, sand_smooth);
            frame.set(&mut canvas, 24, 4, c - 2, sand_smooth);
            frame.set_stair(
                &mut canvas,
                24,
                5,
                c - 2,
                block::SANDSTONE_STAIRS,
                LocalDir::Left,
                true,
            );
            frame.set(&mut canvas, 24, 6, c - 2, sand_smooth);
            frame.set_stair(
                &mut canvas,
                24,
                6,
                c - 1,
                block::SANDSTONE_STAIRS,
                LocalDir::Left,
                true,
            );

            frame.set(&mut canvas, 24, 6, c, stone_brick_chiseled);

            frame.set_stair(
                &mut canvas,
                24,
                6,
                c + 1,
                block::SANDSTONE_STAIRS,
                LocalDir::Right,
                true,
            );
            frame.set(&mut canvas, 24, 6, c + 2, sand_smooth);
            frame.set_stair(
                &mut canvas,
                24,
                5,
                c + 2,
                block::SANDSTONE_STAIRS,
                LocalDir::Right,
                true,
            );
            frame.set(&mut canvas, 24, 4, c + 2, sand_smooth);
            frame.set(&mut canvas, 24, 3, c + 2, sand_smooth);

            // Subtle imperial accent trim at center bay (c == 0)
            if c == 0 {
                frame.set(&mut canvas, 25, 3, c, red_sand_smooth);
                frame.set(&mut canvas, 25, 6, c, quartz);
            }

            // Tier 2 Upper Colonnade Arch at depth = 24 (dy = 8..=10 => y = 72..=74)
            frame.set(&mut canvas, 24, 8, c - 2, stone_brick);
            frame.set_stair(
                &mut canvas,
                24,
                9,
                c - 2,
                block::STONE_BRICK_STAIRS,
                LocalDir::Left,
                true,
            );
            frame.set(&mut canvas, 24, 10, c - 2, sand_smooth);
            frame.set(&mut canvas, 24, 10, c - 1, sand_smooth);
            frame.set(&mut canvas, 24, 10, c, sand_chiseled);
            frame.set(&mut canvas, 24, 10, c + 1, sand_smooth);
            frame.set(&mut canvas, 24, 10, c + 2, sand_smooth);
            frame.set_stair(
                &mut canvas,
                24,
                9,
                c + 2,
                block::STONE_BRICK_STAIRS,
                LocalDir::Right,
                true,
            );
            frame.set(&mut canvas, 24, 8, c + 2, stone_brick);

            // Hanging imperial banners on alternating upper gallery bays (facing inward).
            if bay_i % 2 == 1 {
                frame.place_banner(
                    &mut canvas,
                    24,
                    8,
                    c,
                    LocalDir::Back,
                    bay_wool,
                    &[("bo", 4), ("cs", 4)],
                );
            }
        }
    }

    // 4. Decorative Red/Blue Imperial Corner Arches at all 4 corners (|x|, |z| ∈ [23..=26]).
    for &(sx, sz) in &[(-1i32, -1i32), (1, -1), (-1, 1), (1, 1)] {
        let is_red = sz < 0; // North corners = Red (Spawn A side), South corners = Blue (Spawn B side)
        let team_clay = if is_red { red_clay } else { blue_clay };
        let team_wool = if is_red { red_wool } else { blue_wool };
        let banner_meta: u8 = if is_red { 14 } else { 11 };

        // Solid inner corner pier at (23*sx, 65..=74, 23*sz)
        for y in 65i32..=74 {
            let mat = match y {
                65 | 71 => stone_brick,
                66 | 72 => team_clay,
                70 | 74 => sand_chiseled,
                _ => sand_smooth,
            };
            canvas.set(sx * 23, y, sz * 23, mat);
        }

        // Corner pavilion arch structure across [23..=26] x [23..=26]
        for dx in 23i32..=26 {
            for dz in 23i32..=26 {
                if dx == 23 && dz == 23 {
                    continue;
                }
                let wx = sx * dx;
                let wz = sz * dz;
                let is_outer_corner = dx == 26 && dz == 26;
                let is_outer_edge = dx == 26 || dz == 26;
                let is_mid_arch = (dx == 24 && dz == 25) || (dx == 25 && dz == 24);

                for y in 65i32..=75 {
                    let mat = if is_outer_corner {
                        if y == 65 || y == 71 || y == 75 {
                            stone_brick
                        } else {
                            sand_smooth
                        }
                    } else if is_outer_edge {
                        match y {
                            65 | 71 => stone_brick,
                            68 | 73 if dx == 25 || dz == 25 => glowstone,
                            69 | 74 => team_clay,
                            75 => sand_chiseled,
                            _ => sand_raw,
                        }
                    } else if dx == 25 && dz == 25 {
                        // Inner pavilion vault core with glowing brazier column
                        match y {
                            65 | 66 | 71 => stone_brick,
                            68 | 73 => glowstone,
                            72 | 74 => team_wool,
                            75 => gold,
                            _ => sand_smooth,
                        }
                    } else if is_mid_arch {
                        // Decorative red/blue corner arch band
                        match y {
                            65 | 66 => stone_brick,
                            70 | 74 => team_clay,
                            71 => sand_chiseled,
                            75 => sand_smooth,
                            _ => BlockState::AIR,
                        }
                    } else {
                        // (24, 24) inner corner recess framing the diagonal arch
                        match y {
                            65 | 66 => stone_brick,
                            71 => team_clay,
                            74 => sand_chiseled,
                            75 => sand_slab_bot,
                            _ => BlockState::AIR,
                        }
                    };
                    if !mat.is_air() {
                        canvas.set(wx, y, wz, mat);
                    }
                }
            }
        }

        // Crowning corner brazier & banner at (25*sx, 76, 25*sz)
        canvas.set(sx * 25, 76, sz * 25, glowstone);
        canvas.set(sx * 26, 76, sz * 26, sand_slab_bot);
        let rot: u8 = match (sx, sz) {
            (-1, -1) => 14, // SE
            (1, -1) => 2,   // SW
            (-1, 1) => 10,  // NE
            _ => 6,         // NW
        };
        canvas.place_standing_banner(
            BlockPos::new(sx * 24, 72, sz * 24),
            rot,
            banner_meta,
            &[("bo", 4), ("flo", 4)],
        );
    }

    wrap_built_arena(ALL_DUELS_MAPS[0], canvas)
}

// ================================================================================================
// 2. COURTYARD — Medieval Stone Courtyard / 石砌庭院
// ================================================================================================

fn build_courtyard() -> BuiltDuelsArena {
    let mut canvas = MapCanvas::new(biome::FOREST);

    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let mossy_brick = BlockState::new(block::STONE_BRICK, 1);
    let cracked_brick = BlockState::new(block::STONE_BRICK, 2);
    let chiseled_brick = BlockState::new(block::STONE_BRICK, 3);
    let andesite = BlockState::new(block::STONE, 5);
    let polished_andesite = BlockState::new(block::STONE, 6);
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let mossy_cobble = BlockState::new(block::MOSSY_COBBLESTONE, 0);
    let oak_log_y = BlockState::new(block::LOG, 0);
    let spruce_planks = BlockState::new(block::PLANKS, 1);
    let oak_leaves = BlockState::new(block::LEAVES, 4); // bit 4 = no decay
    let spruce_leaves = BlockState::new(block::LEAVES, 5); // bit 4 = no decay
    let oak_fence = BlockState::new(block::FENCE, 0);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glowstone = BlockState::new(block::GLOWSTONE, 0);
    let stone_brick_slab_bot = BlockState::new(block::STONE_SLAB, 5);
    let stone_brick_slab_top = BlockState::new(block::STONE_SLAB, 13);

    // 1. Solid foundation (y = 62 bedrock, y = 63 stone).
    fill_base_foundation(&mut canvas, DUELS_OUTER_EXTENT, BlockState::new(block::STONE, 0));

    // 2. Flat 100% solid full-cube Medieval Stone Courtyard floor at y = 64.
    for x in -DUELS_OUTER_EXTENT..=DUELS_OUTER_EXTENT {
        for z in -DUELS_OUTER_EXTENT..=DUELS_OUTER_EXTENT {
            let ax = x.abs();
            let az = z.abs();
            let cheb = ax.max(az);
            let manhattan = ax + az;

            let mat = if cheb >= 23 {
                stone_brick
            } else if cheb == 22 {
                if (ax + az) % 2 == 0 {
                    polished_andesite
                } else {
                    cobble
                }
            } else if ax == 0 && az == 0 {
                sea_lantern
            } else if manhattan == 1 {
                chiseled_brick
            } else if manhattan <= 5 {
                if manhattan == 5 || ax == az {
                    polished_andesite
                } else if manhattan == 3 {
                    chiseled_brick
                } else {
                    stone_brick
                }
            } else if ax == 2 || az == 2 {
                // Crisp Polished Andesite walkway curbing along both cardinal avenues
                if cheb <= 21 {
                    polished_andesite
                } else {
                    stone_brick
                }
            } else if ax <= 1 || az <= 1 {
                // Cardinal cobblestone & stone-brick courtyard path
                if (ax == 0 && az % 4 == 0) || (az == 0 && ax % 4 == 0) {
                    chiseled_brick
                } else {
                    let h = coord_hash(ax, DUELS_FLOOR_Y, az, 211) % 8;
                    match h {
                        0..=2 => cobble,
                        3..=5 => stone_brick,
                        _ => cracked_brick,
                    }
                }
            } else if cheb >= 19 {
                // Weathered moss-kissed courtyard margin near the stone ramparts
                let h = coord_hash(ax, DUELS_FLOOR_Y, az, 223) % 10;
                match h {
                    0..=2 => mossy_brick,
                    3 => mossy_cobble,
                    4..=5 => andesite,
                    6 => cracked_brick,
                    _ => stone_brick,
                }
            } else {
                // Main stone-brick & andesite paving (100% symmetric across quadrants)
                let h = coord_hash(ax, DUELS_FLOOR_Y, az, 202) % 10;
                match h {
                    0..=4 => stone_brick,
                    5..=6 => andesite,
                    7..=8 => cracked_brick,
                    _ => mossy_brick,
                }
            };
            canvas.set(x, DUELS_FLOOR_Y, z, mat);
        }
    }

    // Flush medieval spawn pads at Spawn A (0, 64, -17) and Spawn B (0, 64, 17).
    for sz in [-17i32, 17] {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                let mat = if dx == 0 && dz == 0 {
                    chiseled_brick
                } else {
                    polished_andesite
                };
                canvas.set(dx, DUELS_FLOOR_Y, sz + dz, mat);
            }
        }
    }

    // 3. Stone Brick & Oak Log courtyard ramparts (y = 65..=73) + outer oak-leaf trellises.
    let frames = four_wall_frames();
    let post_positions = [-21i32, -15, -9, -3, 3, 9, 15, 21];
    let bay_centers = [-18i32, -12, -6, 0, 6, 12, 18];

    for frame in &frames {
        // Lower dado (y = 65..=66) & upper rampart parapet (y = 72..=73)
        for along in -22i32..=22 {
            let weathered_lower = if coord_hash(along.abs(), 65, 23, 241).is_multiple_of(5) {
                mossy_cobble
            } else {
                cobble
            };
            let weathered_brick = match coord_hash(along.abs(), 66, 23, 251) % 6 {
                0 => mossy_brick,
                1 => cracked_brick,
                _ => stone_brick,
            };

            frame.set(&mut canvas, 23, 1, along, weathered_lower);
            frame.set(&mut canvas, 23, 2, along, weathered_brick);
            frame.set(&mut canvas, 24, 1, along, cobble);
            frame.set(&mut canvas, 24, 2, along, stone_brick);
            frame.set(&mut canvas, 25, 1, along, cobble);
            frame.set(&mut canvas, 25, 2, along, weathered_brick);

            // Horizontal Oak Log timber tie-beam at depth = 24, dy = 7 (y = 71)
            frame.set_log(&mut canvas, 24, 7, along, block::LOG, 0, LocalAxis::Side);

            // Parapet walkway & crenellations (dy = 8..=9 => y = 72..=73)
            frame.set(&mut canvas, 23, 8, along, stone_brick);
            if along.rem_euclid(2) == 0 {
                frame.set(&mut canvas, 23, 9, along, stone_brick);
                frame.set(&mut canvas, 25, 9, along, stone_brick_slab_bot);
            } else {
                frame.set(&mut canvas, 25, 9, along, stone_brick);
            }
            frame.set(&mut canvas, 24, 8, along, spruce_planks);
            frame.set(&mut canvas, 25, 8, along, stone_brick);
            frame.set(&mut canvas, 26, 8, along, stone_brick_slab_top);
        }

        // Oak Log vertical timber posts at every bay divider (y = 65..=73).
        for &p in &post_positions {
            for dy in 1i32..=8 {
                frame.set(&mut canvas, 23, dy, p, oak_log_y);
                frame.set(&mut canvas, 24, dy, p, stone_brick);
                frame.set(&mut canvas, 25, dy, p, oak_log_y);
            }
            frame.set(&mut canvas, 23, 9, p, chiseled_brick);
            frame.set(&mut canvas, 24, 9, p, stone_brick_slab_bot);
            frame.set(&mut canvas, 25, 9, p, chiseled_brick);
        }

        // 7 arched medieval bays with Sea Lantern / Glowstone sconces & outer oak-leaf trellises.
        for (bay_i, &c) in bay_centers.iter().enumerate() {
            let sconce_light = if bay_i % 2 == 0 {
                sea_lantern
            } else {
                glowstone
            };

            // Solid rear masonry wall at depth = 25 (dy = 3..=7 => y = 67..=71)
            for off in -2i32..=2 {
                for dy in 3i32..=7 {
                    let mat = if off == 0 && (dy == 4 || dy == 7) {
                        sconce_light
                    } else if dy == 3 {
                        cobble
                    } else {
                        match coord_hash((c + off).abs(), dy, 25, 263) % 7 {
                            0 => mossy_brick,
                            1 => cracked_brick,
                            _ => stone_brick,
                        }
                    };
                    frame.set(&mut canvas, 25, dy, c + off, mat);
                }
            }

            // Recessed timber & stone arch framing at depth = 24 (dy = 3..=6 => y = 67..=70)
            frame.set(&mut canvas, 24, 3, c - 2, stone_brick);
            frame.set(&mut canvas, 24, 4, c - 2, stone_brick);
            frame.set(&mut canvas, 24, 5, c - 2, mossy_brick);
            frame.set_stair(
                &mut canvas,
                24,
                6,
                c - 2,
                block::OAK_STAIRS,
                LocalDir::Left,
                true,
            );
            frame.set_stair(
                &mut canvas,
                24,
                6,
                c - 1,
                block::STONE_BRICK_STAIRS,
                LocalDir::Left,
                true,
            );
            frame.set(&mut canvas, 24, 6, c, chiseled_brick);
            frame.set_stair(
                &mut canvas,
                24,
                6,
                c + 1,
                block::STONE_BRICK_STAIRS,
                LocalDir::Right,
                true,
            );
            frame.set_stair(
                &mut canvas,
                24,
                6,
                c + 2,
                block::OAK_STAIRS,
                LocalDir::Right,
                true,
            );
            frame.set(&mut canvas, 24, 5, c + 2, mossy_brick);
            frame.set(&mut canvas, 24, 4, c + 2, stone_brick);
            frame.set(&mut canvas, 24, 3, c + 2, stone_brick);

            // Recessed medieval sconce pedestal + iron grille at depth = 24
            frame.set(&mut canvas, 24, 3, c, cobble_wall);
            frame.set(&mut canvas, 24, 4, c, iron_bars);

            // Decorative Oak-Leaf Trellises strictly behind the perimeter wall (depth = 25..=26)!
            for &side_off in &[-1i32, 1] {
                for dy in 2i32..=7 {
                    frame.set(&mut canvas, 26, dy, c + side_off, oak_fence);
                }
            }
            for off in -2i32..=2 {
                let leaf_a = if (off + bay_i as i32) % 2 == 0 {
                    oak_leaves
                } else {
                    spruce_leaves
                };
                frame.set(&mut canvas, 26, 9, c + off, leaf_a);
                if off.abs() <= 1 {
                    frame.set(&mut canvas, 26, 10, c + off, oak_leaves);
                    frame.set(&mut canvas, 25, 10, c + off, leaf_a);
                }
                if off == 0 {
                    frame.set(&mut canvas, 26, 11, c, oak_leaves);
                }
            }
        }
    }

    // 4. Four Fortified Medieval Corner Watchtower Pillars (|x|, |z| ∈ [23..=26], peaking at y = 78).
    for &(sx, sz) in &[(-1i32, -1i32), (1, -1), (-1, 1), (1, 1)] {
        // Inner watchtower corner post at (23*sx, 65..=73, 23*sz) — above 73 sealed with BARRIER.
        for y in 65i32..=73 {
            let mat = if y == 65 || y == 73 {
                chiseled_brick
            } else {
                oak_log_y
            };
            canvas.set(sx * 23, y, sz * 23, mat);
        }

        // Watchtower shaft across |x|, |z| ∈ [24..=26] rising from y = 65 to y = 78
        for dx in 23i32..=26 {
            for dz in 23i32..=26 {
                if dx == 23 && dz == 23 {
                    continue;
                }
                let wx = sx * dx;
                let wz = sz * dz;
                let is_inner_23 = dx == 23 || dz == 23;
                let max_y = if is_inner_23 { 73 } else { 77 };
                let is_corner_post = (dx == 24 || dx == 26) && (dz == 24 || dz == 26);

                for y in 65i32..=max_y {
                    let mat = if is_inner_23 {
                        if y == 65 {
                            cobble
                        } else if y == 73 {
                            chiseled_brick
                        } else {
                            stone_brick
                        }
                    } else if is_corner_post {
                        match y {
                            65 | 72 | 76 => chiseled_brick,
                            77 => {
                                if dx == 24 && dz == 24 {
                                    BlockState::AIR // reserved for heraldic banner
                                } else {
                                    stone_brick_slab_bot
                                }
                            }
                            _ => oak_log_y,
                        }
                    } else if dx == 25 && dz == 25 {
                        // Central watchtower lantern core
                        match y {
                            74 | 75 => sea_lantern,
                            76 => spruce_planks,
                            77 => glowstone,
                            _ => stone_brick,
                        }
                    } else {
                        // Watchtower face midpoints (arrow slits & crenellated embrasures)
                        match y {
                            65 => cobble,
                            74 | 75 => iron_bars,
                            77 => stone_brick_slab_bot,
                            _ => stone_brick,
                        }
                    };
                    if !mat.is_air() {
                        canvas.set(wx, y, wz, mat);
                    }
                }
            }
        }

        // Watchtower pinnacle & heraldic forest-green banner
        canvas.set(sx * 25, 78, sz * 25, stone_brick_slab_bot);
        let rot: u8 = match (sx, sz) {
            (-1, -1) => 14,
            (1, -1) => 2,
            (-1, 1) => 10,
            _ => 6,
        };
        canvas.place_standing_banner(
            BlockPos::new(sx * 24, 77, sz * 24),
            rot,
            13, // Green banner with gold border & cross
            &[("bo", 4), ("cr", 4)],
        );
    }

    wrap_built_arena(ALL_DUELS_MAPS[1], canvas)
}

// ================================================================================================
// 3. TEMPLE — Desert Sandstone Temple / 沙漠神殿
// ================================================================================================

fn build_temple() -> BuiltDuelsArena {
    let mut canvas = MapCanvas::new(biome::DESERT);

    let sand_raw = BlockState::new(block::SANDSTONE, 0);
    let sand_chiseled = BlockState::new(block::SANDSTONE, 1);
    let sand_smooth = BlockState::new(block::SANDSTONE, 2);
    let red_sand_chiseled = BlockState::new(block::RED_SANDSTONE, 1);
    let red_sand_smooth = BlockState::new(block::RED_SANDSTONE, 2);
    let orange_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 1);
    let yellow_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 4);
    let cyan_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 9);
    let blue_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 11);
    let hardened_clay = BlockState::new(block::HARDENED_CLAY, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let lapis = BlockState::new(block::LAPIS_BLOCK, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glowstone = BlockState::new(block::GLOWSTONE, 0);
    let sand_slab_bot = BlockState::new(block::STONE_SLAB, 1);
    let red_slab_bot = BlockState::new(block::STONE_SLAB2, 0);

    // 1. Solid foundation (y = 62 bedrock, y = 63 sandstone).
    fill_base_foundation(&mut canvas, DUELS_OUTER_EXTENT, sand_raw);

    // 2. Flat 100% solid full-cube Desert Temple floor at y = 64 with flush geometric Orange & Blue carpet.
    for x in -DUELS_OUTER_EXTENT..=DUELS_OUTER_EXTENT {
        for z in -DUELS_OUTER_EXTENT..=DUELS_OUTER_EXTENT {
            let ax = x.abs();
            let az = z.abs();
            let cheb = ax.max(az);
            let manhattan = ax + az;

            let mat = if cheb >= 23 {
                sand_raw
            } else if cheb == 22 {
                red_sand_smooth
            } else if cheb == 21 {
                sand_chiseled
            } else if cheb <= 14 {
                // Grand flush-inlaid Desert Temple geometric carpet ([-14..=14, -14..=14])
                if cheb == 14 {
                    if ax == 14 && az == 14 {
                        blue_clay
                    } else {
                        orange_clay
                    }
                } else if cheb == 13 {
                    if ax == 0 || az == 0 {
                        orange_clay
                    } else {
                        blue_clay
                    }
                } else if cheb == 12 {
                    sand_smooth
                } else if ax == 0 && az == 0 {
                    lapis
                } else if manhattan == 1 {
                    gold
                } else if manhattan == 2 {
                    orange_clay
                } else if manhattan == 3 {
                    sand_smooth
                } else if manhattan == 4 {
                    blue_clay
                } else if manhattan == 5 || manhattan == 6 {
                    if ax == 0 || az == 0 {
                        orange_clay
                    } else if ax == az {
                        cyan_clay
                    } else {
                        sand_smooth
                    }
                } else if manhattan == 8 {
                    orange_clay
                } else if manhattan == 9 {
                    blue_clay
                } else if ax >= 7 && az >= 7 {
                    // Geometric corner square medallions inside the carpet
                    let lx = (ax - 9).abs();
                    let lz = (az - 9).abs();
                    let lc = lx.max(lz);
                    match lc {
                        0 => blue_clay,
                        1 => orange_clay,
                        _ => sand_chiseled,
                    }
                } else if ax == 0 || az == 0 {
                    if cheb % 2 == 0 {
                        orange_clay
                    } else {
                        sand_chiseled
                    }
                } else if ax == az {
                    yellow_clay
                } else if (ax + az) % 4 == 0 {
                    hardened_clay
                } else {
                    sand_smooth
                }
            } else {
                // Outer temple courtyard floor (cheb ∈ [15..=20])
                if ax == 0 || az == 0 {
                    if cheb % 2 == 0 {
                        blue_clay
                    } else {
                        orange_clay
                    }
                } else if ax == 1 || az == 1 {
                    sand_chiseled
                } else if ax >= 16 && az >= 16 && ax == az {
                    orange_clay
                } else {
                    sand_smooth
                }
            };
            canvas.set(x, DUELS_FLOOR_Y, z, mat);
        }
    }

    // Flush temple spawn pads at Spawn A (0, 64, -17) and Spawn B (0, 64, 17).
    for sz in [-17i32, 17] {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                let mat = if dx == 0 && dz == 0 {
                    blue_clay
                } else if dx.abs() == 1 && dz.abs() == 1 {
                    orange_clay
                } else {
                    sand_chiseled
                };
                canvas.set(dx, DUELS_FLOOR_Y, sz + dz, mat);
            }
        }
    }

    // 3. Sandstone & Terracotta Temple perimeter walls (y = 65..=73) + stepped pyramid parapets.
    let frames = four_wall_frames();
    let pylon_positions = [-21i32, -15, -9, -3, 3, 9, 15, 21];
    let bay_centers = [-18i32, -12, -6, 0, 6, 12, 18];

    for frame in &frames {
        // Temple base plinth (y = 65..=66) & upper temple frieze (y = 72..=73)
        for along in -22i32..=22 {
            frame.set(&mut canvas, 23, 1, along, red_sand_smooth);
            frame.set(
                &mut canvas,
                23,
                2,
                along,
                if pylon_positions.contains(&along) {
                    sand_chiseled
                } else {
                    sand_smooth
                },
            );
            frame.set(&mut canvas, 24, 1, along, sand_raw);
            frame.set(&mut canvas, 24, 2, along, orange_clay);
            frame.set(&mut canvas, 25, 1, along, red_sand_smooth);
            frame.set(&mut canvas, 25, 2, along, sand_raw);

            // Continuous frieze at y = 72 (dy = 8)
            frame.set(
                &mut canvas,
                23,
                8,
                along,
                if along.rem_euclid(3) == 0 {
                    orange_clay
                } else {
                    sand_smooth
                },
            );
            frame.set(&mut canvas, 24, 8, along, sand_smooth);
            frame.set(&mut canvas, 25, 8, along, red_sand_smooth);
            frame.set(&mut canvas, 26, 8, along, sand_slab_bot);

            // Stepped parapet cresting at y = 73 (dy = 9)
            if pylon_positions.contains(&along) || bay_centers.contains(&along) {
                frame.set(&mut canvas, 23, 9, along, sand_chiseled);
            }
        }

        // Hieroglyphic Sandstone temple pylons (y = 65..=73) with exterior buttress ribs.
        for &p in &pylon_positions {
            for dy in 3i32..=7 {
                let mat = match dy {
                    4 | 6 => sand_chiseled,
                    7 => orange_clay,
                    _ => sand_smooth,
                };
                frame.set(&mut canvas, 23, dy, p, mat);
                frame.set(&mut canvas, 24, dy, p, sand_smooth);
                frame.set(&mut canvas, 25, dy, p, sand_raw);
            }
            frame.set(&mut canvas, 23, 8, p, blue_clay);
            frame.set(&mut canvas, 23, 9, p, sand_chiseled);
            for dy in 1i32..=9 {
                frame.set(
                    &mut canvas,
                    26,
                    dy,
                    p,
                    if dy == 1 || dy == 7 {
                        red_sand_smooth
                    } else {
                        sand_smooth
                    },
                );
            }
            frame.set(&mut canvas, 26, 10, p, red_slab_bot);
        }

        // 7 desert temple niches with terracotta glyphs, Sea Lantern/Glowstone shrines & stepped pyramid parapets.
        for (bay_i, &c) in bay_centers.iter().enumerate() {
            let shrine_light = if c == 0 || bay_i % 2 == 0 {
                sea_lantern
            } else {
                glowstone
            };

            // Rear desert temple glyph wall at depth = 25 (dy = 3..=7 => y = 67..=71)
            for off in -2i32..=2 {
                for dy in 3i32..=7 {
                    let mat = if off == 0 && dy == 4 {
                        shrine_light
                    } else if off == 0 && dy == 5 {
                        blue_clay
                    } else if (off.abs() == 1 && (dy == 4 || dy == 5)) || (off == 0 && dy == 3) {
                        orange_clay
                    } else if dy == 7 {
                        red_sand_smooth
                    } else {
                        sand_smooth
                    };
                    frame.set(&mut canvas, 25, dy, c + off, mat);
                }
            }

            // Recessed sandstone lintel & stepped corbel framing at depth = 24
            frame.set(&mut canvas, 24, 3, c - 2, red_sand_chiseled);
            frame.set(&mut canvas, 24, 4, c - 2, sand_chiseled);
            frame.set(&mut canvas, 24, 5, c - 2, sand_smooth);
            frame.set_stair(
                &mut canvas,
                24,
                6,
                c - 2,
                block::SANDSTONE_STAIRS,
                LocalDir::Left,
                true,
            );
            frame.set(&mut canvas, 24, 7, c - 2, sand_smooth);
            frame.set_stair(
                &mut canvas,
                24,
                7,
                c - 1,
                block::RED_SANDSTONE_STAIRS,
                LocalDir::Left,
                true,
            );
            frame.set(&mut canvas, 24, 7, c, blue_clay);
            frame.set_stair(
                &mut canvas,
                24,
                7,
                c + 1,
                block::RED_SANDSTONE_STAIRS,
                LocalDir::Right,
                true,
            );
            frame.set(&mut canvas, 24, 7, c + 2, sand_smooth);
            frame.set_stair(
                &mut canvas,
                24,
                6,
                c + 2,
                block::SANDSTONE_STAIRS,
                LocalDir::Right,
                true,
            );
            frame.set(&mut canvas, 24, 5, c + 2, sand_smooth);
            frame.set(&mut canvas, 24, 4, c + 2, sand_chiseled);
            frame.set(&mut canvas, 24, 3, c + 2, red_sand_chiseled);

            // Stepped pyramid parapet atop each bay (depth = 24..=26, dy = 9..=11 => y = 73..=75)
            for off in -2i32..=2 {
                frame.set(&mut canvas, 24, 9, c + off, sand_smooth);
                frame.set(&mut canvas, 25, 9, c + off, sand_raw);
            }
            for off in -1i32..=1 {
                frame.set(&mut canvas, 25, 10, c + off, orange_clay);
                frame.set(&mut canvas, 26, 10, c + off, sand_smooth);
            }
            frame.set(
                &mut canvas,
                25,
                11,
                c,
                if c == 0 { gold } else { red_sand_smooth },
            );
            frame.set(&mut canvas, 26, 11, c, sand_slab_bot);

            // Grand ceremonial cardinal temple gateway crest at center bay (c == 0)
            if c == 0 {
                frame.set(&mut canvas, 25, 12, 0, sea_lantern);
                frame.place_banner(
                    &mut canvas,
                    24,
                    10,
                    0,
                    LocalDir::Back,
                    1, // Orange desert temple banner with blue diamond & gold border
                    &[("bo", 4), ("mr", 11)],
                );
            }
        }
    }

    // 4. Four Monumental Tapered Corner Obelisk Pillars (|x|, |z| ∈ [23..=26], peaking at y = 78).
    for &(sx, sz) in &[(-1i32, -1i32), (1, -1), (-1, 1), (1, 1)] {
        // Inner corner plinth & lower obelisk edge at (23*sx, 65..=73, 23*sz)
        for y in 65i32..=73 {
            let mat = match y {
                65 | 72 => red_sand_smooth,
                68 | 73 => orange_clay,
                70 => blue_clay,
                _ => sand_chiseled,
            };
            canvas.set(sx * 23, y, sz * 23, mat);
        }

        // Broad obelisk pedestal (y = 65..=73) across [23..=26] x [23..=26]
        for dx in 23i32..=26 {
            for dz in 23i32..=26 {
                if dx == 23 && dz == 23 {
                    continue;
                }
                let wx = sx * dx;
                let wz = sz * dz;
                let is_inner_23 = dx == 23 || dz == 23;
                let max_y = if is_inner_23 { 73 } else { 74 };

                for y in 65i32..=max_y {
                    let mat = if is_inner_23 {
                        match y {
                            65 => red_sand_smooth,
                            68 | 72 => orange_clay,
                            73 => sand_chiseled,
                            _ => sand_smooth,
                        }
                    } else if dx == 25 && dz == 25 {
                        // Obelisk core
                        match y {
                            70 | 73 => glowstone,
                            _ => sand_smooth,
                        }
                    } else {
                        match y {
                            65 | 66 => red_sand_smooth,
                            69 => orange_clay,
                            70 if dx == 25 || dz == 25 => glowstone,
                            71 => sand_chiseled,
                            72 => blue_clay,
                            73 if dx == 25 || dz == 25 => sea_lantern,
                            74 if (dx == 24 || dx == 26) && (dz == 24 || dz == 26) => sand_slab_bot,
                            74 => sand_smooth,
                            _ => sand_smooth,
                        }
                    };
                    canvas.set(wx, y, wz, mat);
                }
            }
        }

        // Upper tapered obelisk spire centered at (25*sx, 75..=78, 25*sz) (strictly inside |x|,|z| ∈ [24..=26]!)
        for &(ox, oz) in &[(-1i32, 0), (1, 0), (0, -1), (0, 1)] {
            canvas.set(sx * 25 + ox, 75, sz * 25 + oz, orange_clay);
            canvas.set(sx * 25 + ox, 76, sz * 25 + oz, red_slab_bot);
        }
        canvas.set(sx * 25, 75, sz * 25, sea_lantern);
        canvas.set(sx * 25, 76, sz * 25, sand_chiseled);
        canvas.set(sx * 25, 77, sz * 25, gold);
        canvas.set(sx * 25, 78, sz * 25, glowstone);
    }

    wrap_built_arena(ALL_DUELS_MAPS[2], canvas)
}

// ================================================================================================
// 4. OASIS — Desert Emerald Oasis / 绿洲遗迹
// ================================================================================================

fn build_oasis() -> BuiltDuelsArena {
    let mut canvas = MapCanvas::new(biome::JUNGLE);

    let sand_raw = BlockState::new(block::SANDSTONE, 0);
    let sand_chiseled = BlockState::new(block::SANDSTONE, 1);
    let sand_smooth = BlockState::new(block::SANDSTONE, 2);
    let birch_planks = BlockState::new(block::PLANKS, 2);
    let cyan_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 9);
    let green_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 13);
    let lime_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 5);
    let yellow_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 4);
    let prismarine_bricks = BlockState::new(block::PRISMARINE, 1);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glowstone = BlockState::new(block::GLOWSTONE, 0);
    let water = BlockState::new(block::WATER, 0);
    let jungle_log_y = BlockState::new(block::LOG, 3);
    let jungle_leaves = BlockState::new(block::LEAVES, 3 | 4); // bit 4 = no decay
    let oak_leaves = BlockState::new(block::LEAVES, 4); // bit 4 = no decay
    let sand_slab_bot = BlockState::new(block::STONE_SLAB, 1);
    let sand_slab_top = BlockState::new(block::STONE_SLAB, 9);
    let torch_up = BlockState::new(block::TORCH, 5);

    // 1. Solid foundation (y = 62 bedrock, y = 63 sandstone) across full 53x53 footprint.
    fill_base_foundation(&mut canvas, DUELS_OUTER_EXTENT, sand_raw);

    // 2. Flat 100% solid opaque full-cube Oasis floor at y = 64 (ZERO water on playable floor!).
    for x in -DUELS_OUTER_EXTENT..=DUELS_OUTER_EXTENT {
        for z in -DUELS_OUTER_EXTENT..=DUELS_OUTER_EXTENT {
            let ax = x.abs();
            let az = z.abs();
            let cheb = ax.max(az);
            let manhattan = ax + az;
            let r = f64::from(x).hypot(f64::from(z));

            let mat = if cheb >= 23 {
                sand_smooth
            } else if cheb == 22 {
                if (ax + az) % 2 == 0 {
                    cyan_clay
                } else {
                    prismarine_bricks
                }
            } else if cheb == 21 {
                if ax >= 20 && az >= 20 {
                    green_clay
                } else if (ax + az) % 4 == 0 {
                    cyan_clay
                } else {
                    sand_chiseled
                }
            } else if ax == 0 && az == 0 {
                emerald
            } else if manhattan == 1 {
                gold
            } else if ax == 1 && az == 1 {
                cyan_clay
            } else if (5.2..=6.2).contains(&r) {
                if ax <= 1 || az <= 1 {
                    cyan_clay
                } else if (ax + az) % 2 == 0 {
                    sand_chiseled
                } else {
                    green_clay
                }
            } else if r < 5.2 {
                if ax == 0 || az == 0 {
                    birch_planks
                } else if ax == az {
                    lime_clay
                } else {
                    sand_smooth
                }
            } else if (13.8..=14.8).contains(&r) {
                if ax <= 1 || az <= 1 {
                    sand_chiseled
                } else if (ax + az) % 2 == 0 {
                    cyan_clay
                } else {
                    birch_planks
                }
            } else if ax == 0 || az == 0 {
                // Warm woven birch & sandstone cardinal causeways
                if cheb % 4 == 0 {
                    sand_chiseled
                } else {
                    birch_planks
                }
            } else if ax == 1 || az == 1 {
                if cheb % 6 == 0 {
                    cyan_clay
                } else {
                    sand_smooth
                }
            } else if (ax % 4 == 0 && az % 4 == 0) || (ax % 4 == 2 && az % 4 == 2) {
                // Subtle warm birch-sandstone desert courtyard mosaic
                birch_planks
            } else {
                let h = coord_hash(ax, DUELS_FLOOR_Y, az, 401) % 10;
                match h {
                    0..=1 => sand_raw,
                    2 => yellow_clay,
                    _ => sand_smooth,
                }
            };
            canvas.set(x, DUELS_FLOOR_Y, z, mat);
        }
    }

    // Flush inlaid emerald/turquoise oasis spawn pads at Spawn A (0, 64, -17) and Spawn B (0, 64, 17).
    for sz in [-17i32, 17] {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                let mat = if dx == 0 && dz == 0 {
                    cyan_clay
                } else if dx.abs() == 1 && dz.abs() == 1 {
                    gold
                } else {
                    sand_chiseled
                };
                canvas.set(dx, DUELS_FLOOR_Y, sz + dz, mat);
            }
        }
    }

    // 3. Ancient Sandstone Ruin perimeter walls, cascading outer waterfalls (depth = 24..=25),
    //    turquoise & gold wall banners, bright torches/lanterns, and wall-side palm trees.
    let frames = four_wall_frames();
    let pier_positions = [-21i32, -15, -9, -3, 3, 9, 15, 21];
    let bay_centers = [-18i32, -12, -6, 0, 6, 12, 18];

    for frame in &frames {
        // Continuous lower sandstone ruin plinth (dy = 1..=2 => y = 65..=66) & upper cornice (dy = 8..=9)
        for along in -22i32..=22 {
            frame.set(&mut canvas, 23, 1, along, sand_smooth);
            frame.set(
                &mut canvas,
                23,
                2,
                along,
                if pier_positions.contains(&along) {
                    sand_chiseled
                } else {
                    sand_smooth
                },
            );
            frame.set(&mut canvas, 24, 1, along, sand_raw);
            frame.set(&mut canvas, 24, 2, along, sand_smooth);
            frame.set(&mut canvas, 25, 1, along, sand_raw);
            frame.set(&mut canvas, 25, 2, along, sand_smooth);

            // Ruin frieze & weathered parapet cresting at dy = 8..=10 (y = 72..=74)
            frame.set(
                &mut canvas,
                23,
                8,
                along,
                if along.rem_euclid(3) == 0 {
                    cyan_clay
                } else {
                    sand_chiseled
                },
            );
            frame.set(&mut canvas, 24, 8, along, sand_smooth);
            frame.set(&mut canvas, 25, 8, along, sand_raw);
            frame.set(&mut canvas, 25, 9, along, sand_smooth);
            frame.set(&mut canvas, 26, 8, along, sand_slab_top);

            // Stepped ancient sandstone ruin battlements along depth = 23 & depth = 25
            if along.rem_euclid(4) == 0 {
                frame.set(&mut canvas, 23, 9, along, sand_smooth);
                frame.set(&mut canvas, 25, 10, along, sand_chiseled);
            } else if along.rem_euclid(2) == 0 {
                frame.set(&mut canvas, 25, 10, along, sand_slab_bot);
            }
        }

        // Ancient sandstone ruin piers at every bay divider (y = 65..=74) + exterior buttresses.
        for &p in &pier_positions {
            frame.set(&mut canvas, 23, 1, p, prismarine_bricks);
            for dy in 3i32..=9 {
                let mat = match dy {
                    4 | 7 => sand_chiseled,
                    8 => cyan_clay,
                    9 => sand_chiseled,
                    _ => sand_smooth,
                };
                frame.set(&mut canvas, 23, dy, p, mat);
                frame.set(&mut canvas, 24, dy, p, sand_smooth);
                frame.set(&mut canvas, 25, dy, p, sand_raw);
            }
            frame.set(&mut canvas, 25, 10, p, sand_chiseled);
            for dy in 1i32..=9 {
                frame.set(
                    &mut canvas,
                    26,
                    dy,
                    p,
                    if dy == 1 || dy == 8 {
                        prismarine_bricks
                    } else {
                        sand_smooth
                    },
                );
            }
            // Place warm standing torches atop non-palm ruin piers (solid sand_chiseled at dy = 10)
            if p.abs() != 15 {
                frame.set(&mut canvas, 25, 11, p, torch_up);
                frame.set(&mut canvas, 26, 10, p, sand_slab_bot);
            }
        }

        // 7 oasis perimeter bays: 3 cascading outer waterfall alcoves (c = -12, 0, 12)
        // and 4 ancient sandstone ruin arches with turquoise/gold wall banners & warm torches.
        for (bay_i, &c) in bay_centers.iter().enumerate() {
            let is_waterfall = c == 0 || c.abs() == 12;

            if is_waterfall {
                // Solid prismarine & sandstone rear waterfall chamber at depth = 25..=26
                for off in -2i32..=2 {
                    for dy in 1i32..=9 {
                        let mat = if off == 0 && (dy == 4 || dy == 6) {
                            sea_lantern
                        } else if off == 0 && dy <= 7 {
                            prismarine_bricks
                        } else if dy == 9 && off == 0 {
                            sand_chiseled
                        } else {
                            sand_smooth
                        };
                        frame.set(&mut canvas, 25, dy, c + off, mat);
                    }
                    // Exterior masonry backing sealing waterfall spout at depth = 26
                    for dy in 1i32..=9 {
                        frame.set(
                            &mut canvas,
                            26,
                            dy,
                            c + off,
                            if dy == 8 && off == 0 {
                                sand_chiseled
                            } else {
                                sand_raw
                            },
                        );
                    }
                }

                // Flanking solid sandstone waterfall jambs at depth = 24 (seals water laterally!)
                for &side in &[-2i32, -1, 1, 2] {
                    for dy in 1i32..=8 {
                        let mat = if side.abs() == 1 && dy == 5 {
                            cyan_clay
                        } else if dy == 3 || dy == 7 {
                            sand_chiseled
                        } else {
                            sand_smooth
                        };
                        frame.set(&mut canvas, 24, dy, c + side, mat);
                    }
                }

                // Inner face at depth = 23: solid basin front (dy = 1..=2) & carved arch lintel (dy = 8),
                // leaving dy = 3..=7 open for invisible BARRIER glass-clear waterfall viewing window!
                frame.set(&mut canvas, 23, 1, c, prismarine_bricks);
                frame.set(&mut canvas, 23, 2, c, cyan_clay);
                frame.set(
                    &mut canvas,
                    23,
                    8,
                    c,
                    if c == 0 { emerald } else { sand_chiseled },
                );
                for &side in &[-2i32, 2] {
                    for dy in 3i32..=7 {
                        frame.set(&mut canvas, 23, dy, c + side, sand_smooth);
                    }
                }

                // Hermetically enclosed cascading waterfall strictly behind barrier wall (depth = 24..=25)
                frame.set(&mut canvas, 24, 0, c, sea_lantern); // glowing turquoise pool bed at y = 64
                for dy in 1i32..=8 {
                    frame.set(&mut canvas, 24, dy, c, water);
                }
                frame.set(&mut canvas, 25, 8, c, water); // recessed aqueduct waterfall spout
                frame.set(&mut canvas, 25, 9, c, sand_chiseled); // solid cap over spout
                frame.set(&mut canvas, 24, 9, c, sand_chiseled); // carved sandstone aqueduct crown

                // Ceremonial emerald & gold ruin pediment above center waterfall (c == 0)
                if c == 0 {
                    frame.set(&mut canvas, 25, 10, -1, sand_smooth);
                    frame.set(&mut canvas, 25, 10, 0, gold);
                    frame.set(&mut canvas, 25, 10, 1, sand_smooth);
                    frame.set(&mut canvas, 25, 11, 0, sea_lantern);
                }
            } else {
                // Ancient Sandstone Ruin Arch bay with glowing sconce, torches & turquoise/gold wall banner.
                for off in -2i32..=2 {
                    for dy in 3i32..=9 {
                        let mat = if off == 0 && dy == 4 {
                            glowstone
                        } else if off.abs() == 1 && dy == 8 {
                            sea_lantern
                        } else if off == 0 && dy == 7 {
                            sand_chiseled // solid support wall block directly behind WALL_BANNER
                        } else if dy == 3 {
                            prismarine_bricks
                        } else if dy == 5 && off.abs() == 1 {
                            birch_planks
                        } else {
                            sand_smooth
                        };
                        frame.set(&mut canvas, 25, dy, c + off, mat);
                    }
                }

                // Recessed sandstone ruin arch columns & corbel stairs at depth = 24
                for &side in &[-2i32, 2] {
                    for dy in 3i32..=7 {
                        let mat = if dy == 5 { sand_chiseled } else { sand_smooth };
                        frame.set(&mut canvas, 24, dy, c + side, mat);
                    }
                }
                frame.set_stair(
                    &mut canvas,
                    24,
                    7,
                    c - 1,
                    block::SANDSTONE_STAIRS,
                    LocalDir::Left,
                    true,
                );
                frame.set_stair(
                    &mut canvas,
                    24,
                    7,
                    c + 1,
                    block::SANDSTONE_STAIRS,
                    LocalDir::Right,
                    true,
                );

                // Warm desert torches resting on solid sandstone pedestals inside each ruin alcove
                for &side in &[-1i32, 1] {
                    frame.set(&mut canvas, 24, 3, c + side, sand_chiseled);
                    frame.set(&mut canvas, 24, 4, c + side, torch_up);
                }

                // Turquoise & Gold WALL_BANNER (177) attached strictly to solid (25, 7, c) wall block!
                let is_turquoise_base = bay_i % 2 == 0;
                if is_turquoise_base {
                    place_frame_wall_banner(
                        frame,
                        &mut canvas,
                        24,
                        7,
                        c,
                        LocalDir::Back,
                        9, // Cyan/Turquoise base with Gold border & diamond
                        &[("bo", 4), ("mr", 4)],
                    );
                } else {
                    place_frame_wall_banner(
                        frame,
                        &mut canvas,
                        24,
                        7,
                        c,
                        LocalDir::Back,
                        4, // Gold base with Turquoise border & desert sun flower
                        &[("bo", 9), ("flo", 9)],
                    );
                }
            }
        }

        // Wall-side decorative Oasis Palm Trees strictly outside barrier wall (depth = 24..=26, y = 74..=80).
        for &p in &[-15i32, 15] {
            // Elevated palm trunk rising from buttress at depth = 26
            for dy in 10i32..=14 {
                frame.set(&mut canvas, 26, dy, p, jungle_log_y);
            }
            // Drooping palm frond canopy strictly inside depth = 24..=26 (never touches depth = 23!)
            frame.set(&mut canvas, 26, 15, p, jungle_leaves);
            frame.set(&mut canvas, 26, 16, p, jungle_leaves);
            frame.set(&mut canvas, 25, 15, p, jungle_leaves);
            frame.set(&mut canvas, 24, 14, p, oak_leaves);
            for &so in &[-1i32, 1] {
                frame.set(&mut canvas, 26, 15, p + so, jungle_leaves);
                frame.set(&mut canvas, 25, 15, p + so, oak_leaves);
                frame.set(&mut canvas, 25, 14, p + so * 2, jungle_leaves);
                frame.set(&mut canvas, 26, 14, p + so * 2, oak_leaves);
            }
        }
    }

    // 4. Four Corner Oasis Ruin Pavilions & Tall Decorative Corner Palm Trees (|x|, |z| ∈ [23..=26]).
    for &(sx, sz) in &[(-1i32, -1i32), (1, -1), (-1, 1), (1, 1)] {
        // Solid inner corner pier at (23*sx, 65..=73, 23*sz)
        for y in 65i32..=73 {
            let mat = match y {
                65 => prismarine_bricks,
                66 | 72 => cyan_clay,
                69 => sand_chiseled,
                73 => gold,
                _ => sand_smooth,
            };
            canvas.set(sx * 23, y, sz * 23, mat);
        }

        // Corner ruin planter & brazier tower across [23..=26] x [23..=26], y = 65..=72
        for dx in 23i32..=26 {
            for dz in 23i32..=26 {
                if dx == 23 && dz == 23 {
                    continue;
                }
                let wx = sx * dx;
                let wz = sz * dz;
                let is_inner_23 = dx == 23 || dz == 23;
                for y in 65i32..=72 {
                    let mat = if is_inner_23 {
                        match y {
                            65 => prismarine_bricks,
                            68 | 72 => sand_chiseled,
                            70 => cyan_clay,
                            _ => sand_smooth,
                        }
                    } else if dx == 25 && dz == 25 {
                        // Corner palm planter core
                        match y {
                            68 | 71 => glowstone,
                            _ => sand_smooth,
                        }
                    } else if dx == 24 && dz == 24 {
                        match y {
                            65 | 66 => prismarine_bricks,
                            68 => sea_lantern,
                            72 => sand_chiseled,
                            _ => sand_smooth,
                        }
                    } else {
                        match y {
                            65 => prismarine_bricks,
                            68 if dx == 25 || dz == 25 => sea_lantern,
                            70 => cyan_clay,
                            72 => sand_chiseled,
                            _ => sand_raw,
                        }
                    };
                    canvas.set(wx, y, wz, mat);
                }
            }
        }

        // Corner heraldic turquoise & gold standing banner atop solid (24*sx, 72, 24*sz)
        let rot: u8 = match (sx, sz) {
            (-1, -1) => 14, // SE
            (1, -1) => 2,   // SW
            (-1, 1) => 10,  // NE
            _ => 6,         // NW
        };
        canvas.place_standing_banner(
            BlockPos::new(sx * 24, 73, sz * 24),
            rot,
            9, // Turquoise banner with gold border & emerald chevron
            &[("bo", 4), ("bt", 13)],
        );

        // Tall Corner Oasis Palm Tree rising from (25*sx, 73..=78, 25*sz) with arching no-decay fronds!
        for y in 73i32..=78 {
            canvas.set(sx * 25, y, sz * 25, jungle_log_y);
        }
        canvas.set(sx * 25, 79, sz * 25, jungle_leaves);
        canvas.set(sx * 25, 80, sz * 25, jungle_leaves);
        for &(lx, ly, lz, leaf) in &[
            (24, 79, 25, jungle_leaves),
            (26, 79, 25, jungle_leaves),
            (25, 79, 24, jungle_leaves),
            (25, 79, 26, jungle_leaves),
            (24, 78, 24, oak_leaves),
            (26, 78, 26, oak_leaves),
            (24, 78, 26, oak_leaves),
            (26, 78, 24, oak_leaves),
            // Graceful perimeter fronds strictly in max(|x|,|z|) == 25 (>= 24!)
            (25, 79, 23, jungle_leaves),
            (25, 78, 22, oak_leaves),
            (23, 79, 25, jungle_leaves),
            (22, 78, 25, oak_leaves),
        ] {
            canvas.set(sx * lx, ly, sz * lz, leaf);
        }
    }

    wrap_built_arena(ALL_DUELS_MAPS[3], canvas)
}

// ================================================================================================
// 5. GLACIER — Frost Citadel / 霜境堡垒
// ================================================================================================

fn build_glacier() -> BuiltDuelsArena {
    let mut canvas = MapCanvas::new(biome::ICE_PLAINS);

    // 100% NON-SLIPPERY opaque full cubes for the y = 64 playable floor (ZERO ICE / PACKED_ICE!).
    let snow_block = BlockState::new(block::SNOW_BLOCK, 0);
    let diorite = BlockState::new(block::STONE, 3);
    let polished_diorite = BlockState::new(block::STONE, 4);
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let quartz_chiseled = BlockState::new(block::QUARTZ_BLOCK, 1);
    let quartz_pillar_y = BlockState::new(block::QUARTZ_BLOCK, 2);
    let white_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 0);
    let light_blue_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 3);
    let cyan_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 9);
    let blue_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 11);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let cracked_brick = BlockState::new(block::STONE_BRICK, 2);
    let chiseled_brick = BlockState::new(block::STONE_BRICK, 3);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);

    // Perimeter-ONLY glacial decor materials (strictly max(|x|,|z|) >= 23, y >= 65!).
    let packed_ice = BlockState::new(block::PACKED_ICE, 0);
    let glass_white = BlockState::new(block::STAINED_GLASS, 0);
    let glass_lb = BlockState::new(block::STAINED_GLASS, 3);
    let glass_cyan = BlockState::new(block::STAINED_GLASS, 9);
    let glass_blue = BlockState::new(block::STAINED_GLASS, 11);
    let stone_brick_slab_bot = BlockState::new(block::STONE_SLAB, 5);
    let stone_brick_slab_top = BlockState::new(block::STONE_SLAB, 13);
    let quartz_slab_bot = BlockState::new(block::STONE_SLAB, 7);
    let iron_bars = BlockState::new(block::IRON_BARS, 0);

    // 1. Solid foundation (y = 62 bedrock, y = 63 stone) across full 53x53 footprint.
    fill_base_foundation(&mut canvas, DUELS_OUTER_EXTENT, BlockState::new(block::STONE, 0));

    // 2. Flat 100% NON-SLIPPERY opaque full-cube Frost Citadel floor at y = 64.
    //    Uses ONLY snow_block, diorite/polished_diorite, quartz, stained clay, stone_brick & sea_lantern.
    for x in -DUELS_OUTER_EXTENT..=DUELS_OUTER_EXTENT {
        for z in -DUELS_OUTER_EXTENT..=DUELS_OUTER_EXTENT {
            let ax = x.abs();
            let az = z.abs();
            let cheb = ax.max(az);
            let manhattan = ax + az;
            let r = f64::from(x).hypot(f64::from(z));

            let mat = if cheb >= 23 {
                stone_brick
            } else if cheb == 22 {
                if (ax + az) % 2 == 0 {
                    stone_brick
                } else {
                    cyan_clay
                }
            } else if cheb == 21 {
                if ax == 0 || az == 0 || (ax >= 20 && az >= 20) {
                    blue_clay
                } else {
                    polished_diorite
                }
            } else if ax == 0 && az == 0 {
                sea_lantern
            } else if manhattan == 1 {
                quartz_chiseled
            } else if ax == 1 && az == 1 {
                light_blue_clay
            } else if (5.2..=6.2).contains(&r) {
                if ax <= 1 || az <= 1 {
                    quartz_chiseled
                } else if (ax + az) % 2 == 0 {
                    light_blue_clay
                } else {
                    polished_diorite
                }
            } else if r < 5.2 {
                if ax == 0 || az == 0 {
                    blue_clay
                } else if ax == az {
                    light_blue_clay
                } else {
                    quartz
                }
            } else if (13.6..=14.6).contains(&r) {
                if ax == 10 && az == 10 {
                    sea_lantern
                } else if ax <= 1 || az <= 1 {
                    quartz_chiseled
                } else if (ax + az) % 2 == 0 {
                    light_blue_clay
                } else {
                    quartz
                }
            } else if ax == 0 || az == 0 {
                // Crisp frost-marble & quartz cardinal citadel avenues
                if cheb % 4 == 0 {
                    quartz_chiseled
                } else {
                    quartz
                }
            } else if ax == 1 || az == 1 || (ax == az && cheb <= 20) {
                if cheb % 3 == 0 {
                    light_blue_clay
                } else {
                    polished_diorite
                }
            } else {
                // Balanced bright snow & diorite winter courtyard paving (high PvP readability)
                let h = coord_hash(ax, DUELS_FLOOR_Y, az, 503) % 10;
                match h {
                    0..=3 => snow_block,
                    4..=6 => diorite,
                    7..=8 => polished_diorite,
                    _ => white_clay,
                }
            };
            canvas.set(x, DUELS_FLOOR_Y, z, mat);
        }
    }

    // Flush inlaid Frost Citadel spawn pads at Spawn A (0, 64, -17) and Spawn B (0, 64, 17).
    for sz in [-17i32, 17] {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                let mat = if dx == 0 && dz == 0 {
                    quartz_chiseled
                } else if dx.abs() == 1 && dz.abs() == 1 {
                    blue_clay
                } else {
                    light_blue_clay
                };
                canvas.set(dx, DUELS_FLOOR_Y, sz + dz, mat);
            }
        }
    }

    // 3. Snow-capped Stone-Brick Citadel Ramparts, Packed-Ice & Blue Stained-Glass Lancet Bays,
    //    concealed Sea-Lantern glow, Frozen Crystal Spires & Blue/White Banners (depth = 23..=26).
    let frames = four_wall_frames();
    let pier_positions = [-21i32, -15, -9, -3, 3, 9, 15, 21];
    let bay_centers = [-18i32, -12, -6, 0, 6, 12, 18];

    for frame in &frames {
        // Lower citadel plinth (dy = 1..=2 => y = 65..=66) & upper snow-capped rampart (dy = 8..=10)
        for along in -22i32..=22 {
            frame.set(&mut canvas, 23, 1, along, stone_brick);
            frame.set(
                &mut canvas,
                23,
                2,
                along,
                if pier_positions.contains(&along) {
                    chiseled_brick
                } else {
                    polished_diorite
                },
            );
            frame.set(&mut canvas, 24, 1, along, stone_brick);
            frame.set(&mut canvas, 24, 2, along, packed_ice);
            frame.set(&mut canvas, 25, 1, along, stone_brick);
            frame.set(&mut canvas, 25, 2, along, stone_brick);

            // Continuous frost-stone rampart cornice at dy = 8 (y = 72)
            frame.set(
                &mut canvas,
                23,
                8,
                along,
                if along.rem_euclid(2) == 0 {
                    stone_brick
                } else {
                    quartz_chiseled
                },
            );
            frame.set(&mut canvas, 24, 8, along, polished_diorite);
            frame.set(&mut canvas, 25, 8, along, stone_brick);
            frame.set(&mut canvas, 26, 8, along, stone_brick_slab_top);

            // Snow-capped citadel merlons (dy = 9..=10 => y = 73..=74)
            if along.rem_euclid(2) == 0 {
                frame.set(&mut canvas, 23, 9, along, stone_brick);
                frame.set(&mut canvas, 23, 10, along, snow_block);
            }
            frame.set(&mut canvas, 25, 9, along, stone_brick);
            frame.set(
                &mut canvas,
                25,
                10,
                along,
                if along.rem_euclid(2) == 0 {
                    snow_block
                } else {
                    stone_brick
                },
            );
        }

        // Fortified frost-brick & quartz piers at every bay divider (dy = 3..=10 => y = 67..=74).
        for &p in &pier_positions {
            for dy in 3i32..=9 {
                let mat = match dy {
                    5 | 8 => packed_ice,
                    4 | 7 => quartz_pillar_y,
                    9 => chiseled_brick,
                    _ => stone_brick,
                };
                frame.set(&mut canvas, 23, dy, p, mat);
                frame.set(
                    &mut canvas,
                    24,
                    dy,
                    p,
                    if dy == 5 || dy == 6 {
                        packed_ice
                    } else {
                        stone_brick
                    },
                );
                frame.set(&mut canvas, 25, dy, p, stone_brick);
            }
            frame.set(&mut canvas, 23, 10, p, snow_block);
            frame.set(&mut canvas, 24, 10, p, snow_block);
            frame.set(&mut canvas, 25, 10, p, chiseled_brick);
            frame.set(&mut canvas, 25, 11, p, snow_block);

            // Exterior glacial buttress at depth = 26
            for dy in 1i32..=10 {
                let mat = match dy {
                    1 | 7 => chiseled_brick,
                    4 | 8 => packed_ice,
                    10 => snow_block,
                    _ => stone_brick,
                };
                frame.set(&mut canvas, 26, dy, p, mat);
            }
            frame.set(&mut canvas, 26, 11, p, quartz_slab_bot);
        }

        // 7 glacial lancet bays with backlit Sea Lanterns, blue/cyan stained glass,
        // frozen crystal spires (c = -12, 0, 12), and blue/white wall banners (c = -18, -6, 6, 18).
        for (bay_i, &c) in bay_centers.iter().enumerate() {
            // Solid rear citadel masonry with concealed Sea-Lantern glow strip behind stained glass!
            for off in -2i32..=2 {
                for dy in 3i32..=7 {
                    let mat = if off == 0 && (4..=6).contains(&dy) {
                        sea_lantern
                    } else if off.abs() == 1 && dy == 5 {
                        packed_ice
                    } else if dy == 3 {
                        cracked_brick
                    } else {
                        stone_brick
                    };
                    frame.set(&mut canvas, 25, dy, c + off, mat);
                }
            }

            // Recessed Gothic frost lancet arch at depth = 24
            for &side in &[-2i32, 2] {
                frame.set(&mut canvas, 24, 3, c + side, stone_brick);
                frame.set(&mut canvas, 24, 4, c + side, packed_ice);
                frame.set(&mut canvas, 24, 5, c + side, stone_brick);
                frame.set(&mut canvas, 24, 7, c + side, stone_brick);
            }
            frame.set_stair(
                &mut canvas,
                24,
                6,
                c - 2,
                block::STONE_BRICK_STAIRS,
                LocalDir::Left,
                true,
            );
            frame.set_stair(
                &mut canvas,
                24,
                6,
                c + 2,
                block::STONE_BRICK_STAIRS,
                LocalDir::Right,
                true,
            );
            frame.set_stair(
                &mut canvas,
                24,
                7,
                c - 1,
                block::QUARTZ_STAIRS,
                LocalDir::Left,
                true,
            );
            frame.set_stair(
                &mut canvas,
                24,
                7,
                c + 1,
                block::QUARTZ_STAIRS,
                LocalDir::Right,
                true,
            );

            // Translucent blue/cyan/light-blue stained-glass glacial lancet directly over concealed Sea Lanterns
            frame.set(&mut canvas, 24, 3, c, quartz_chiseled);
            frame.set(&mut canvas, 24, 4, c, glass_lb);
            frame.set(&mut canvas, 24, 5, c, glass_cyan);
            frame.set(&mut canvas, 24, 6, c, glass_blue);
            frame.set(&mut canvas, 24, 7, c, packed_ice);
            frame.set(&mut canvas, 24, 3, c - 1, iron_bars);
            frame.set(&mut canvas, 24, 3, c + 1, iron_bars);

            if c == 0 || c.abs() == 12 {
                // Frozen Crystal Spire rising atop outer wall (depth = 25..=26, peaking at y = 78..=80)
                let spire_top = if c == 0 { 16 } else { 14 };
                for off in -1i32..=1 {
                    frame.set(&mut canvas, 25, 11, c + off, packed_ice);
                    frame.set(&mut canvas, 26, 11, c + off, snow_block);
                }
                for dy in 12i32..=spire_top {
                    let mat = if dy == 12 || (c == 0 && dy == 14) {
                        sea_lantern
                    } else if dy == spire_top {
                        glass_white
                    } else if dy % 2 == 0 {
                        glass_lb
                    } else {
                        packed_ice
                    };
                    frame.set(&mut canvas, 25, dy, c, mat);
                    if dy < spire_top {
                        frame.set(
                            &mut canvas,
                            26,
                            dy,
                            c,
                            if dy % 2 == 0 { packed_ice } else { glass_cyan },
                        );
                    }
                    if dy <= spire_top - 2 {
                        let flank = if dy % 2 == 0 { glass_blue } else { packed_ice };
                        frame.set(&mut canvas, 25, dy, c - 1, flank);
                        frame.set(&mut canvas, 25, dy, c + 1, flank);
                    }
                }
            } else {
                // Blue & White heraldic WALL_BANNER (177) attached strictly to solid (25, 10, c) wall block!
                frame.set(&mut canvas, 25, 10, c, quartz_chiseled);
                frame.set(&mut canvas, 24, 9, c, BlockState::AIR);
                if bay_i % 2 == 0 {
                    place_frame_wall_banner(
                        frame,
                        &mut canvas,
                        24,
                        10,
                        c,
                        LocalDir::Back,
                        11, // Royal Blue base with Frost White border & flower
                        &[("bo", 0), ("flo", 0)],
                    );
                } else {
                    place_frame_wall_banner(
                        frame,
                        &mut canvas,
                        24,
                        10,
                        c,
                        LocalDir::Back,
                        0, // Frost White base with Light Blue border & Royal Blue diamond
                        &[("bo", 3), ("mr", 11)],
                    );
                }
            }
        }
    }

    // 4. Four Towering Frozen Citadel Corner Spires (|x|, |z| ∈ [23..=26], peaking at y = 82).
    for &(sx, sz) in &[(-1i32, -1i32), (1, -1), (-1, 1), (1, 1)] {
        // Inner corner frost pier at (23*sx, 65..=74, 23*sz)
        for y in 65i32..=74 {
            let mat = match y {
                65 | 72 => chiseled_brick,
                68 | 71 => packed_ice,
                74 => snow_block,
                _ => stone_brick,
            };
            canvas.set(sx * 23, y, sz * 23, mat);
        }

        // Fortified corner citadel bastion across [23..=26] x [23..=26], y = 65..=76
        for dx in 23i32..=26 {
            for dz in 23i32..=26 {
                if dx == 23 && dz == 23 {
                    continue;
                }
                let wx = sx * dx;
                let wz = sz * dz;
                let is_inner_23 = dx == 23 || dz == 23;
                let max_y = if is_inner_23 { 74 } else { 76 };
                let is_corner_shaft = (dx == 24 || dx == 26) && (dz == 24 || dz == 26);

                for y in 65i32..=max_y {
                    let mat = if is_inner_23 {
                        match y {
                            65 => chiseled_brick,
                            69 => packed_ice,
                            74 => snow_block,
                            _ => stone_brick,
                        }
                    } else if is_corner_shaft {
                        match y {
                            65 | 72 => chiseled_brick,
                            68 | 74 => packed_ice,
                            76 => {
                                if dx == 24 && dz == 24 {
                                    quartz_chiseled // solid pedestal for corner standing banner
                                } else {
                                    snow_block
                                }
                            }
                            _ => quartz_pillar_y,
                        }
                    } else if dx == 25 && dz == 25 {
                        // Concealed backlit Sea-Lantern core inside corner bastion
                        match y {
                            70..=76 => sea_lantern,
                            _ => packed_ice,
                        }
                    } else {
                        // Tower face midpoints with frozen stained-glass lancets
                        match y {
                            65 => chiseled_brick,
                            70 | 74 => glass_lb,
                            71..=73 => glass_blue,
                            75 => packed_ice,
                            76 => snow_block,
                            _ => stone_brick,
                        }
                    };
                    canvas.set(wx, y, wz, mat);
                }
            }
        }

        // Corner heraldic Blue & White standing banner at (24*sx, 77, 24*sz) (y = 78 stays AIR!)
        let rot: u8 = match (sx, sz) {
            (-1, -1) => 14, // SE
            (1, -1) => 2,   // SW
            (-1, 1) => 10,  // NE
            _ => 6,         // NW
        };
        canvas.place_standing_banner(
            BlockPos::new(sx * 24, 77, sz * 24),
            rot,
            11, // Royal Blue citadel banner with Frost White cross & border
            &[("bo", 0), ("cr", 0)],
        );
        canvas.set(sx * 26, 77, sz * 26, stone_brick_slab_bot);
        canvas.set(sx * 24, 77, sz * 26, quartz_slab_bot);
        canvas.set(sx * 26, 77, sz * 24, quartz_slab_bot);

        // Towering Frozen Crystal Spire crowning each corner bastion at (25*sx, 77..=82, 25*sz)
        for &(ox, oz) in &[(-1i32, 0), (1, 0), (0, -1), (0, 1)] {
            canvas.set(sx * 25 + ox, 77, sz * 25 + oz, packed_ice);
            canvas.set(sx * 25 + ox, 78, sz * 25 + oz, glass_cyan);
            canvas.set(sx * 25 + ox, 79, sz * 25 + oz, glass_lb);
        }
        canvas.set(sx * 25, 77, sz * 25, packed_ice);
        canvas.set(sx * 25, 78, sz * 25, sea_lantern);
        canvas.set(sx * 25, 79, sz * 25, packed_ice);
        canvas.set(sx * 25, 80, sz * 25, glass_lb);
        canvas.set(sx * 25, 81, sz * 25, packed_ice);
        canvas.set(sx * 25, 82, sz * 25, glass_white);
    }

    wrap_built_arena(ALL_DUELS_MAPS[4], canvas)
}

fn clear_region_dir(world_dir: &Path) -> Result<(), AnvilError> {
    let region_dir = world_dir.join("region");
    if region_dir.exists() {
        for entry in fs::read_dir(&region_dir)? {
            let entry = entry?;
            if entry.path().extension().and_then(|e| e.to_str()) == Some("mca") {
                fs::remove_file(entry.path())?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map_builder::inspect_world_stats;
    use std::path::PathBuf;

    fn assert_world_duels_invariants(world: &World, slug: &str) {
        // 1. 100% solid opaque non-slippery full-cube y = 64 floor across [-22..=22, -22..=22]
        for x in -DUELS_FLOOR_HALF_EXTENT..=DUELS_FLOOR_HALF_EXTENT {
            for z in -DUELS_FLOOR_HALF_EXTENT..=DUELS_FLOOR_HALF_EXTENT {
                let floor = world.get_block(BlockPos::new(x, DUELS_FLOOR_Y, z));
                assert!(
                    is_pvp_floor_cube(floor.block_id()),
                    "[{slug}] non-full-cube or slippery floor at ({x}, {DUELS_FLOOR_Y}, {z}): {floor:?}"
                );
                assert_ne!(
                    floor.block_id(),
                    block::AIR,
                    "[{slug}] air hole in floor at ({x}, {DUELS_FLOOR_Y}, {z})"
                );
                assert_ne!(
                    floor.block_id(),
                    block::WATER,
                    "[{slug}] water in floor at ({x}, {DUELS_FLOOR_Y}, {z})"
                );
                assert_ne!(
                    floor.block_id(),
                    block::FIRE,
                    "[{slug}] fire in floor at ({x}, {DUELS_FLOOR_Y}, {z})"
                );
                assert_ne!(
                    floor.block_id(),
                    block::ICE,
                    "[{slug}] slippery ICE on playable floor at ({x}, {DUELS_FLOOR_Y}, {z})"
                );
                assert_ne!(
                    floor.block_id(),
                    block::PACKED_ICE,
                    "[{slug}] slippery PACKED_ICE on playable floor at ({x}, {DUELS_FLOOR_Y}, {z})"
                );
                // Solid sub-floor at y = 62..=63
                for sub_y in [DUELS_FLOOR_Y - 2, DUELS_FLOOR_Y - 1] {
                    let sub = world.get_block(BlockPos::new(x, sub_y, z));
                    assert!(
                        is_pvp_floor_cube(sub.block_id()),
                        "[{slug}] missing solid sub-floor at ({x}, {sub_y}, {z}): {sub:?}"
                    );
                }
            }
        }

        // 2. 100% clear AIR across [-22..=22, -22..=22] for all 20 vertical layers y = 65..=84
        //    (superset of BuildUHC playable volume [-21..=21], y = 65..=82).
        for x in -DUELS_FLOOR_HALF_EXTENT..=DUELS_FLOOR_HALF_EXTENT {
            for z in -DUELS_FLOOR_HALF_EXTENT..=DUELS_FLOOR_HALF_EXTENT {
                for y in (DUELS_FLOOR_Y + 1)..DUELS_BARRIER_CEILING_Y {
                    let st = world.get_block(BlockPos::new(x, y, z));
                    assert!(
                        st.is_air(),
                        "[{slug}] expected clear air at ({x}, {y}, {z}), found {st:?}"
                    );
                }
            }
        }

        // Explicit spawn_a, spawn_b, and spectator_spawn checks
        for &(sx, sy, sz, _, _) in &[DUELS_SPAWN_A, DUELS_SPAWN_B, DUELS_SPECTATOR_SPAWN] {
            let bx = sx.floor() as i32;
            let by = sy.floor() as i32;
            let bz = sz.floor() as i32;
            assert!(
                world.get_block(BlockPos::new(bx, by, bz)).is_air(),
                "[{slug}] spawn feet obstructed at ({bx}, {by}, {bz})"
            );
            assert!(
                world.get_block(BlockPos::new(bx, by + 1, bz)).is_air(),
                "[{slug}] spawn head obstructed at ({bx}, {}, {bz})",
                by + 1
            );
        }

        // 3. Unbroken perimeter wall at max(|x|, |z|) == 23 for y = 65..=84
        for x in -DUELS_WALL_INNER..=DUELS_WALL_INNER {
            for z in -DUELS_WALL_INNER..=DUELS_WALL_INNER {
                if x.abs().max(z.abs()) != DUELS_WALL_INNER {
                    continue;
                }
                for y in (DUELS_FLOOR_Y + 1)..DUELS_BARRIER_CEILING_Y {
                    let st = world.get_block(BlockPos::new(x, y, z));
                    assert!(
                        is_full_standable_solid(st.block_id()),
                        "[{slug}] perimeter wall gap at ({x}, {y}, {z}): {st:?}"
                    );
                }
            }
        }

        // 4. Unbroken BARRIER ceiling at y = 85 across [-23..=23, -23..=23]
        for x in -DUELS_WALL_INNER..=DUELS_WALL_INNER {
            for z in -DUELS_WALL_INNER..=DUELS_WALL_INNER {
                let st = world.get_block(BlockPos::new(x, DUELS_BARRIER_CEILING_Y, z));
                assert_eq!(
                    st.block_id(),
                    block::BARRIER,
                    "[{slug}] ceiling barrier gap at ({x}, {DUELS_BARRIER_CEILING_Y}, {z}): {st:?}"
                );
            }
        }
    }

    #[test]
    fn all_five_duels_arenas_satisfy_pvp_geometry_containment_and_budget() {
        assert_eq!(ALL_DUELS_MAPS.len(), 5);
        assert_eq!(
            duels_map_slugs(),
            vec!["colosseum", "courtyard", "temple", "oasis", "glacier"]
        );
        assert_eq!(DUELS_PLAYABLE_MAX_Y, 82);
        assert_eq!(DUELS_BARRIER_CEILING_Y, 85);
        assert_eq!(DUELS_SPECTATOR_SPAWN, (0.5, 78.0, 0.5, 0.0, 45.0));

        let mut palettes: Vec<HashSet<u16>> = Vec::new();
        for spec in ALL_DUELS_MAPS {
            let built = build_duels_arena_data(spec.slug).unwrap();
            let min_light = validate_duels_arena(&built).unwrap();
            assert!(
                min_light >= 14,
                "[{}] expected bright floor skylight >= 14, got {min_light}",
                spec.slug
            );

            // Verify exact standardized coordinates, BuildUHC headroom & 34-block PvP spacing
            assert_eq!(built.bounds_min, BlockPos::new(-21, 64, -21));
            assert_eq!(built.bounds_max, BlockPos::new(21, 82, 21));
            assert_eq!(built.spawn_a, (0.5, 65.0, -16.5, 0.0, 0.0));
            assert_eq!(built.spawn_b, (0.5, 65.0, 17.5, 180.0, 0.0));
            assert_eq!(built.spectator_spawn, (0.5, 78.0, 0.5, 0.0, 45.0));
            assert!((built.void_y - 50.0).abs() < f64::EPSILON);
            let spawn_dist = (built.spawn_b.0 - built.spawn_a.0)
                .hypot(built.spawn_b.2 - built.spawn_a.2);
            assert!((spawn_dist - 34.0).abs() < 1e-6);

            // Flush to an in-memory world and verify exact chunk count (16) and all invariants
            let world = World::new(
                format!("test_{}", spec.slug),
                Arc::new(EmptyGenerator::new()),
                None,
                Difficulty::Normal,
                Dimension::Overworld,
            );
            built.canvas.flush_to_world(&world);
            assert_eq!(
                world.loaded_chunk_count(),
                DUELS_EXPECTED_CHUNKS,
                "[{}] expected 4x4 = 16 chunks",
                spec.slug
            );
            assert_world_duels_invariants(&world, spec.slug);

            let ids = built.canvas.unique_block_ids();
            assert!(
                ids.len() >= 10,
                "[{}] expected rich material palette (>= 10 block IDs), got {}",
                spec.slug,
                ids.len()
            );
            assert!(ids.contains(&block::BARRIER));
            palettes.push(ids);
        }

        // Verify all 5 themes are visually distinct (distinct block palettes)
        for i in 0..palettes.len() {
            for j in (i + 1)..palettes.len() {
                assert_ne!(
                    palettes[i], palettes[j],
                    "Duels arenas {} and {} must use distinct material palettes",
                    ALL_DUELS_MAPS[i].slug, ALL_DUELS_MAPS[j].slug
                );
            }
        }

        // Verify signature architectural features of each arena theme
        let colosseum = build_duels_arena_data("colosseum").unwrap();
        assert!(colosseum.canvas.unique_block_ids().contains(&block::SANDSTONE));
        assert!(colosseum.canvas.unique_block_ids().contains(&block::STONE_BRICK));
        assert!(colosseum.canvas.unique_block_ids().contains(&block::GLOWSTONE));
        // Red North corners vs Blue South corners
        assert_eq!(
            colosseum.canvas.get(-23, 66, -23),
            BlockState::new(block::STAINED_HARDENED_CLAY, 14)
        );
        assert_eq!(
            colosseum.canvas.get(23, 66, 23),
            BlockState::new(block::STAINED_HARDENED_CLAY, 11)
        );

        let courtyard = build_duels_arena_data("courtyard").unwrap();
        assert!(courtyard.canvas.unique_block_ids().contains(&block::STONE_BRICK));
        assert!(courtyard.canvas.unique_block_ids().contains(&block::LOG));
        assert!(courtyard.canvas.unique_block_ids().contains(&block::LEAVES));
        assert!(courtyard.canvas.unique_block_ids().contains(&block::SEA_LANTERN));
        // Outer oak-leaf trellises strictly outside playable bounds (max(|x|,|z|) >= 25)
        for (&pos, &st) in &courtyard.canvas.blocks {
            if st.block_id() == block::LEAVES {
                assert!(
                    pos.x.abs().max(pos.z.abs()) >= 25,
                    "courtyard leaves leaked inside perimeter at {pos:?}"
                );
            }
        }

        let temple = build_duels_arena_data("temple").unwrap();
        assert!(temple.canvas.unique_block_ids().contains(&block::SANDSTONE));
        assert!(temple.canvas.unique_block_ids().contains(&block::STAINED_HARDENED_CLAY));
        assert!(temple.canvas.unique_block_ids().contains(&block::SEA_LANTERN));
        // Flush orange & blue terracotta carpet inlaid at y = 64
        assert_eq!(
            temple.canvas.get(14, DUELS_FLOOR_Y, 0),
            BlockState::new(block::STAINED_HARDENED_CLAY, 1)
        );
        assert_eq!(
            temple.canvas.get(13, DUELS_FLOOR_Y, 1),
            BlockState::new(block::STAINED_HARDENED_CLAY, 11)
        );
        // Corner obelisk gold/glowstone finials
        for &(sx, sz) in &[(-1, -1), (1, -1), (-1, 1), (1, 1)] {
            assert_eq!(
                temple.canvas.get(sx * 25, 77, sz * 25),
                BlockState::new(block::GOLD_BLOCK, 0)
            );
            assert_eq!(
                temple.canvas.get(sx * 25, 78, sz * 25),
                BlockState::new(block::GLOWSTONE, 0)
            );
        }

        // Oasis: sandstone + birch mosaic, emerald/cyan trim, outer waterfalls, palm trees (|4 no-decay),
        // turquoise & gold wall banners, bright torches/glowstone/sea-lanterns!
        let oasis = build_duels_arena_data("oasis").unwrap();
        let oasis_ids = oasis.canvas.unique_block_ids();
        assert!(oasis_ids.contains(&block::SANDSTONE));
        assert!(oasis_ids.contains(&block::PLANKS));
        assert!(oasis_ids.contains(&block::EMERALD_BLOCK));
        assert!(oasis_ids.contains(&block::WATER));
        assert!(oasis_ids.contains(&block::LEAVES));
        assert!(oasis_ids.contains(&block::TORCH));
        assert!(oasis_ids.contains(&block::WALL_BANNER));
        assert!(oasis_ids.contains(&block::SEA_LANTERN));
        assert!(oasis_ids.contains(&block::GLOWSTONE));
        assert_eq!(
            oasis.canvas.get(0, DUELS_FLOOR_Y, 0),
            BlockState::new(block::EMERALD_BLOCK, 0)
        );
        let mut oasis_water_count = 0usize;
        let mut oasis_leaf_count = 0usize;
        let mut oasis_wall_banner_count = 0usize;
        for (&pos, &st) in &oasis.canvas.blocks {
            if st.block_id() == block::WATER {
                oasis_water_count += 1;
                assert!(
                    pos.x.abs().max(pos.z.abs()) > DUELS_WALL_INNER,
                    "oasis waterfall leaked inside barrier wall at {pos:?}"
                );
            }
            if st.block_id() == block::LEAVES {
                oasis_leaf_count += 1;
                assert_ne!(
                    st.metadata() & 4,
                    0,
                    "oasis palm leaves missing no-decay bit at {pos:?}"
                );
                assert!(
                    pos.x.abs().max(pos.z.abs()) > DUELS_WALL_INNER,
                    "oasis palm leaves leaked inside barrier wall at {pos:?}"
                );
            }
            if st.block_id() == block::WALL_BANNER {
                oasis_wall_banner_count += 1;
            }
        }
        assert!(oasis_water_count >= 96, "expected cascading outer waterfalls in oasis");
        assert!(oasis_leaf_count >= 80, "expected lush perimeter palm canopies in oasis");
        assert_eq!(oasis_wall_banner_count, 16, "expected 4 turquoise/gold wall banners per side");

        // Glacier: 100% NON-SLIPPERY floor (ZERO ICE / PACKED_ICE on y = 64!), while PACKED_ICE,
        // blue/cyan stained glass, snow-capped ramparts & blue/white banners adorn the perimeter!
        let glacier = build_duels_arena_data("glacier").unwrap();
        let glacier_ids = glacier.canvas.unique_block_ids();
        assert!(glacier_ids.contains(&block::SNOW_BLOCK));
        assert!(glacier_ids.contains(&block::QUARTZ_BLOCK));
        assert!(glacier_ids.contains(&block::STAINED_HARDENED_CLAY));
        assert!(glacier_ids.contains(&block::PACKED_ICE));
        assert!(glacier_ids.contains(&block::STAINED_GLASS));
        assert!(glacier_ids.contains(&block::SEA_LANTERN));
        assert!(glacier_ids.contains(&block::WALL_BANNER));
        assert!(glacier_ids.contains(&block::STANDING_BANNER));
        let mut packed_ice_count = 0usize;
        for (&pos, &st) in &glacier.canvas.blocks {
            if st.block_id() == block::ICE || st.block_id() == block::PACKED_ICE {
                packed_ice_count += 1;
                assert!(
                    pos.x.abs().max(pos.z.abs()) >= DUELS_WALL_INNER && pos.y > DUELS_FLOOR_Y,
                    "glacier ice block must stay strictly on perimeter walls/towers, found at {pos:?}"
                );
            }
        }
        assert!(packed_ice_count >= 200, "expected rich packed-ice frost citadel perimeter");
    }

    #[test]
    fn duels_maps_tempdir_anvil_roundtrip_readonly() {
        let dir = tempfile::tempdir().unwrap();
        let reports = build_all_duels_maps(dir.path()).unwrap();
        assert_eq!(reports.len(), 5);

        for report in &reports {
            assert_eq!(report.chunk_count, DUELS_EXPECTED_CHUNKS);
            let arena_dir = dir.path().join(report.slug);
            let (chunks, ids) = inspect_world_stats(&arena_dir).unwrap();
            assert_eq!(chunks, DUELS_EXPECTED_CHUNKS);
            assert_eq!(ids.len(), report.unique_block_ids);

            let ro_world = World::new_readonly(
                format!("ro_{}", report.slug),
                Arc::new(EmptyGenerator::new()),
                Some(AnvilStorage::new(&arena_dir)),
                Difficulty::Normal,
                Dimension::Overworld,
            );
            assert!(ro_world.is_read_only());
            ro_world.prewarm_existing_chunks().unwrap();
            assert_eq!(ro_world.loaded_chunk_count(), DUELS_EXPECTED_CHUNKS);
            assert_world_duels_invariants(&ro_world, report.slug);

            // Confirm read-only world never persists combat block edits back to disk
            let test_pos = BlockPos::new(0, 65, 0);
            ro_world.set_block(test_pos, BlockState::new(block::FIRE, 0));
            assert_eq!(ro_world.save_all_dirty().unwrap(), 0);
            drop(ro_world);

            let check_world = World::new_readonly(
                format!("ro_verify_{}", report.slug),
                Arc::new(EmptyGenerator::new()),
                Some(AnvilStorage::new(&arena_dir)),
                Difficulty::Normal,
                Dimension::Overworld,
            );
            assert_eq!(check_world.get_block(test_pos), BlockState::AIR);
        }
    }

    #[test]
    fn on_disk_duels_maps_roundtrip_via_world_new_readonly() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let duels_root = repo_root.join("maps/duels");

        for spec in ALL_DUELS_MAPS {
            let arena_dir = duels_root.join(spec.slug);
            assert!(
                arena_dir.join("region").is_dir(),
                "missing generated Duels map directory: {}",
                arena_dir.display()
            );

            let (disk_chunks, disk_ids) = inspect_world_stats(&arena_dir).unwrap();
            assert_eq!(
                disk_chunks, DUELS_EXPECTED_CHUNKS,
                "maps/duels/{} expected 16 chunks, got {disk_chunks}",
                spec.slug
            );
            assert!(
                disk_ids.len() >= 10,
                "maps/duels/{} block variety too low: {}",
                spec.slug,
                disk_ids.len()
            );
            assert!(
                disk_ids.contains(&block::BARRIER),
                "maps/duels/{} missing BARRIER containment blocks",
                spec.slug
            );

            let ro_world = World::new_readonly(
                format!("disk_duels_{}", spec.slug),
                Arc::new(EmptyGenerator::new()),
                Some(AnvilStorage::new(&arena_dir)),
                Difficulty::Normal,
                Dimension::Overworld,
            );
            assert!(ro_world.is_read_only());
            ro_world.prewarm_existing_chunks().unwrap();
            assert_eq!(ro_world.loaded_chunk_count(), DUELS_EXPECTED_CHUNKS);
            assert_world_duels_invariants(&ro_world, spec.slug);
        }
    }
}
