//! Procedural 1.8.9–26.4.1 12-Island Solo SkyWars arena generator for a05777MC.
//!
//! Generates 4 strictly clean-room original, visually distinct, competitively balanced
//! 12-Island Solo SkyWars arenas (`AGPL-3.0-only`) using canonical 1.8.9 block IDs
//! (`0..=197`, 100% mapped across 1.8.9–26.4.1):
//!
//! - `aether` — 浮空圣域 / Aether Spire
//! - `frostpeak` — 霜峰裂谷 / Frostpeak
//! - `sakura` — 樱岚浮岛 / Sakura Isles
//! - `oasis` — 赤沙天洲 / Sky Oasis

use crate::anvil::{AnvilError, AnvilStorage};
use crate::block;
use crate::generator::EmptyGenerator;
use crate::original_maps::primitives::{
    biome, build_pagoda_roof, build_stone_lantern, coord_hash, ensure_column_foundation,
    facing_meta_2_5, is_full_standable_solid, sculpt_round_island, stair_meta, yaw_towards,
    LocalDir, LocalFrame, MapCanvas, StrataPalette,
};
use crate::world::World;
use a05777mc_types::{BlockPos, BlockState, Difficulty, Dimension, Direction};
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// Canonical identifiers for all 4 original 12-Island Solo SkyWars arena maps.
pub const SKYWARS_MAP_IDS: [&str; 4] = ["aether", "frostpeak", "sakura", "oasis"];

/// Standardized playable minimum bounds `(-68, 32, -68)` across all SkyWars arenas.
pub const SKYWARS_BOUNDS_MIN: (i32, i32, i32) = (-68, 32, -68);
/// Standardized playable maximum bounds `(68, 112, 68)` across all SkyWars arenas.
pub const SKYWARS_BOUNDS_MAX: (i32, i32, i32) = (68, 112, 68);
/// Standardized void elimination Y threshold.
pub const SKYWARS_VOID_Y: f64 = 32.0;
/// Standardized minimum build Y coordinate.
pub const SKYWARS_MIN_BUILD_Y: i32 = 32;
/// Standardized maximum build Y coordinate.
pub const SKYWARS_MAX_BUILD_Y: i32 = 112;
/// Standardized spawn island walkable top deck Y coordinate (`y = 65`).
pub const SKYWARS_ISLAND_DECK_Y: i32 = 65;
/// Standardized glass-cage spawn Y coordinate (`y = 76.0`, dropping cleanly onto `y = 65`).
pub const SKYWARS_CAGE_SPAWN_Y: f64 = 76.0;
/// Standardized radial ring distance from `(0, 0)` for the 12 symmetric spawn islands.
pub const SKYWARS_RING_RADIUS: f64 = 36.0;
/// Standardized overhead spectator spawn `(x, y, z, yaw, pitch)` overlooking the full arena.
pub const SKYWARS_SPECTATOR_SPAWN: (f64, f64, f64, f32, f32) = (0.5, 92.0, 0.5, 0.0, 35.0);

/// Number of symmetric player spawn islands per Solo SkyWars arena.
pub const SKYWARS_ISLAND_COUNT: usize = 12;
/// Exact island chests per spawn island (`3 × 12 = 36` total).
pub const SKYWARS_CHESTS_PER_ISLAND: usize = 3;
/// Exact total island chests per arena.
pub const SKYWARS_TOTAL_ISLAND_CHESTS: usize = SKYWARS_ISLAND_COUNT * SKYWARS_CHESTS_PER_ISLAND;
/// Exact central mid chests per arena.
pub const SKYWARS_TOTAL_MID_CHESTS: usize = 6;

/// Complete deterministic metadata for a procedural 12-Island Solo SkyWars arena.
#[derive(Clone, Debug, PartialEq)]
pub struct SkywarsArenaMetadata {
    pub id: &'static str,
    pub display_name_zh: &'static str,
    pub display_name_en: &'static str,
    pub world_dir: &'static str,
    pub spawns: [(f64, f64, f64, f32); 12],
    pub island_chests: Vec<BlockPos>,
    pub mid_chests: Vec<BlockPos>,
    pub spectator_spawn: (f64, f64, f64, f32, f32),
    pub void_y: f64,
    pub min_build_y: i32,
    pub max_build_y: i32,
}

/// Complete in-memory geometry and verified metadata for a built SkyWars arena.
#[derive(Clone, Debug)]
pub struct BuiltSkywarsArena {
    pub metadata: SkywarsArenaMetadata,
    pub canvas: MapCanvas,
}

/// Quantitative audit report returned by [`verify_skywars_arena_invariants`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SkywarsValidationReport {
    pub map_id: &'static str,
    pub chunk_count: usize,
    pub total_blocks: usize,
    pub unique_block_ids: usize,
    pub island_components: usize,
    pub total_ores: usize,
    pub total_crafting_tables: usize,
    pub min_chest_light: u8,
    pub min_landing_light: u8,
    pub max_mid_y: i32,
}

#[derive(Copy, Clone, Debug)]
struct MapDescriptor {
    id: &'static str,
    display_name_zh: &'static str,
    display_name_en: &'static str,
    world_dir: &'static str,
    mid_chests: [(BlockPos, Direction); 6],
}

const MAP_DESCRIPTORS: [MapDescriptor; 4] = [
    MapDescriptor {
        id: "aether",
        display_name_zh: "浮空圣域",
        display_name_en: "Aether Spire",
        world_dir: "maps/skywars/aether",
        mid_chests: [
            (BlockPos::new(8, 66, 8), Direction::North),
            (BlockPos::new(-8, 66, 8), Direction::North),
            (BlockPos::new(8, 66, -8), Direction::South),
            (BlockPos::new(-8, 66, -8), Direction::South),
            (BlockPos::new(-3, 72, 0), Direction::East),
            (BlockPos::new(3, 72, 0), Direction::West),
        ],
    },
    MapDescriptor {
        id: "frostpeak",
        display_name_zh: "霜峰裂谷",
        display_name_en: "Frostpeak",
        world_dir: "maps/skywars/frostpeak",
        mid_chests: [
            (BlockPos::new(8, 66, 8), Direction::West),
            (BlockPos::new(-8, 66, 8), Direction::East),
            (BlockPos::new(8, 66, -8), Direction::West),
            (BlockPos::new(-8, 66, -8), Direction::East),
            (BlockPos::new(0, 72, -3), Direction::South),
            (BlockPos::new(0, 72, 3), Direction::North),
        ],
    },
    MapDescriptor {
        id: "sakura",
        display_name_zh: "樱岚浮岛",
        display_name_en: "Sakura Isles",
        world_dir: "maps/skywars/sakura",
        mid_chests: [
            (BlockPos::new(8, 66, 8), Direction::North),
            (BlockPos::new(-8, 66, 8), Direction::North),
            (BlockPos::new(8, 66, -8), Direction::South),
            (BlockPos::new(-8, 66, -8), Direction::South),
            (BlockPos::new(0, 67, -3), Direction::South),
            (BlockPos::new(0, 67, 3), Direction::North),
        ],
    },
    MapDescriptor {
        id: "oasis",
        display_name_zh: "赤沙天洲",
        display_name_en: "Sky Oasis",
        world_dir: "maps/skywars/oasis",
        mid_chests: [
            (BlockPos::new(8, 66, 8), Direction::North),
            (BlockPos::new(-8, 66, 8), Direction::North),
            (BlockPos::new(8, 66, -8), Direction::South),
            (BlockPos::new(-8, 66, -8), Direction::South),
            (BlockPos::new(-3, 65, 0), Direction::East),
            (BlockPos::new(3, 65, 0), Direction::West),
        ],
    },
];

/// Returns the 4 symmetric diagonal semi-mid stepping-islet centers `(±17, ±17)`.
const SEMI_MID_CENTERS: [(i32, i32); 4] = [(17, 17), (-17, 17), (-17, -17), (17, -17)];

/// Computes the exact integer `(ix, iz)` center and inward cardinal [`Direction`] for each of
/// the 12 symmetric spawn islands arranged at `i * 30°` (`i in 0..12`) at radius `r = 36`.
fn island_ring_frames() -> [(i32, i32, LocalFrame); 12] {
    std::array::from_fn(|i| {
        let angle = (i as f64) * std::f64::consts::PI / 6.0;
        let ix = (SKYWARS_RING_RADIUS * angle.cos()).round() as i32;
        let iz = (SKYWARS_RING_RADIUS * angle.sin()).round() as i32;
        // Exact 4-fold rotationally symmetric inward cardinal axis toward Mid (0, 0).
        let card_in = match i {
            11 | 0 | 1 => Direction::West,
            2..=4 => Direction::North,
            5..=7 => Direction::East,
            _ => Direction::South,
        };
        (ix, iz, LocalFrame::new(ix, SKYWARS_ISLAND_DECK_Y, iz, card_in))
    })
}

/// Computes the exact 12 cage spawns `(ix + 0.5, 76.0, iz + 0.5, yaw_towards_mid)`.
fn compute_spawns() -> [(f64, f64, f64, f32); 12] {
    let ring = island_ring_frames();
    std::array::from_fn(|i| {
        let (ix, iz, _) = ring[i];
        let sx = f64::from(ix) + 0.5;
        let sz = f64::from(iz) + 0.5;
        let yaw = yaw_towards(sx, sz, 0.5, 0.5);
        (sx, SKYWARS_CAGE_SPAWN_Y, sz, yaw)
    })
}

/// Returns the 3 canonical chest `(pos, facing)` entries for a single spawn island frame:
/// - Chest 0: Top deck left `(f = 1, dy = 1, s = -3)` facing Right (inward across deck)
/// - Chest 1: Top deck right `(f = 1, dy = 1, s = +3)` facing Left (inward across deck)
/// - Chest 2: Bright underground mine cave `(f = 1, dy = -3, s = 0)` facing Back (toward stairs)
fn island_chests_for_frame(frame: &LocalFrame) -> [(BlockPos, Direction); 3] {
    [
        (frame.pos(1, 1, -3), frame.world_dir(LocalDir::Right)),
        (frame.pos(1, 1, 3), frame.world_dir(LocalDir::Left)),
        (frame.pos(1, -3, 0), frame.world_dir(LocalDir::Back)),
    ]
}

fn compute_all_island_chest_positions() -> Vec<BlockPos> {
    let mut chests = Vec::with_capacity(SKYWARS_TOTAL_ISLAND_CHESTS);
    for (_, _, frame) in island_ring_frames() {
        for (pos, _) in island_chests_for_frame(&frame) {
            chests.push(pos);
        }
    }
    chests
}

fn descriptor_for(map_id: &str) -> Option<&'static MapDescriptor> {
    MAP_DESCRIPTORS.iter().find(|d| d.id == map_id)
}

fn metadata_from_descriptor(desc: &'static MapDescriptor) -> SkywarsArenaMetadata {
    SkywarsArenaMetadata {
        id: desc.id,
        display_name_zh: desc.display_name_zh,
        display_name_en: desc.display_name_en,
        world_dir: desc.world_dir,
        spawns: compute_spawns(),
        island_chests: compute_all_island_chest_positions(),
        mid_chests: desc.mid_chests.iter().map(|&(p, _)| p).collect(),
        spectator_spawn: SKYWARS_SPECTATOR_SPAWN,
        void_y: SKYWARS_VOID_Y,
        min_build_y: SKYWARS_MIN_BUILD_Y,
        max_build_y: SKYWARS_MAX_BUILD_Y,
    }
}

/// Pure deterministic metadata lookup for any of the 4 SkyWars maps (`"aether"`, `"frostpeak"`,
/// `"sakura"`, `"oasis"`), guaranteed to match the exact spawn and chest coordinates generated
/// on disk by [`build_skywars_map`].
pub fn skywars_map_metadata(map_id: &str) -> Option<SkywarsArenaMetadata> {
    descriptor_for(map_id).map(metadata_from_descriptor)
}

/// Constructs a single SkyWars arena in memory by `map_id` and validates all gameplay, cage-drop,
/// chest, ore, decoration, block-ID, and lighting invariants before returning.
pub fn build_skywars_arena_data(map_id: &str) -> Result<BuiltSkywarsArena, AnvilError> {
    let built = match map_id {
        "aether" => build_aether(),
        "frostpeak" => build_frostpeak(),
        "sakura" => build_sakura(),
        "oasis" => build_oasis(),
        other => {
            return Err(AnvilError::CorruptRegion(format!(
                "unknown SkyWars map id: {other}"
            )));
        }
    };
    let _ = verify_skywars_arena_invariants(&built)?;
    Ok(built)
}

/// Builds, strictly validates, and saves a single SkyWars arena `.mca` world into `out_dir`,
/// returning its verified [`SkywarsArenaMetadata`].
pub fn build_skywars_map(
    map_id: &str,
    out_dir: impl AsRef<Path>,
) -> Result<SkywarsArenaMetadata, AnvilError> {
    let built = build_skywars_arena_data(map_id)?;
    save_skywars_arena(&built, out_dir)?;
    Ok(built.metadata)
}

/// Builds, strictly validates, and saves all 4 original SkyWars arenas into `base_dir/<map_id>`
/// (e.g. `maps/skywars/aether`, `maps/skywars/frostpeak`, `maps/skywars/sakura`, `maps/skywars/oasis`).
pub fn build_all_skywars_maps(
    base_dir: impl AsRef<Path>,
) -> Result<Vec<SkywarsArenaMetadata>, AnvilError> {
    let root = base_dir.as_ref();
    fs::create_dir_all(root)?;
    let mut all = Vec::with_capacity(SKYWARS_MAP_IDS.len());
    for map_id in SKYWARS_MAP_IDS {
        let meta = build_skywars_map(map_id, root.join(map_id))?;
        all.push(meta);
    }
    Ok(all)
}

fn save_skywars_arena(
    built: &BuiltSkywarsArena,
    out_dir: impl AsRef<Path>,
) -> Result<usize, AnvilError> {
    let out_dir = out_dir.as_ref();
    clear_region_dir(out_dir)?;
    let storage = AnvilStorage::new(out_dir);
    let world = World::new(
        format!("skywars_{}", built.metadata.id),
        Arc::new(EmptyGenerator::new()),
        Some(storage),
        Difficulty::Normal,
        Dimension::Overworld,
    );
    built.canvas.flush_to_world(&world);
    world.save_all_dirty()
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

// ================================================================================================
// STRICT INVARIANT VERIFIER
// ================================================================================================

/// Strictly validates every SkyWars arena invariant on a built arena:
/// - Exact deterministic metadata match with [`skywars_map_metadata`]
/// - All blocks inside playable bounds `[-68..=68], y ∈ [32..=112]`
/// - Unobstructed overhead spectator spawn `(0.5, 92.0, 0.5)` and Mid height `<= 88`
/// - Exactly 12 symmetric spawns at `i * 30°`, `r = 36`, facing Mid `(0.5, 65.0, 0.5)`
/// - 100% clear `5×8×5` cage volume (`y = 74..=81`) AND `3×11×3` drop shaft (`y = 66..=76`)
///   landing directly onto solid non-slippery full-cube island ground at `y = 65`
/// - Exactly 36 island chests (3 per island) + 6 mid chests = 42 total `CHEST (54)` blocks,
///   all non-adjacent, valid facing `2..=5`, solid floor below, and `AIR` directly above (`y + 1`)
/// - At least 2 mineable ores (`15` / `56`) + 1 `CRAFTING_TABLE (58)` per spawn island
/// - At least 1 `ENCHANTING_TABLE (116)` + 1 `ANVIL (145)` at Mid with solid base & `AIR` above
/// - 17 disconnected floating island components (12 spawn + 4 semi-mid + 1 mid)
/// - 0 unmapped block IDs (100% canonical 1.8.9–26.4.1 compatible), 0 decayable leaves
/// - 0 floating decorations, 0 spilling water, 0 falling sand, 0 orphaned block entities,
///   0 isolated floating blocks, and bright flushed lighting across all chests & landing pads!
pub fn verify_skywars_arena_invariants(
    built: &BuiltSkywarsArena,
) -> Result<SkywarsValidationReport, AnvilError> {
    let map_id = built.metadata.id;
    let fail = |msg: String| AnvilError::CorruptRegion(format!("[skywars/{map_id}] {msg}"));
    let canvas = &built.canvas;
    let meta = &built.metadata;

    // 1. Metadata exactness & structural counts.
    let expected_meta = skywars_map_metadata(map_id)
        .ok_or_else(|| fail(format!("unregistered map_id {map_id}")))?;
    if meta != &expected_meta {
        return Err(fail(
            "built metadata diverges from deterministic skywars_map_metadata()".to_string(),
        ));
    }
    if meta.spawns.len() != SKYWARS_ISLAND_COUNT {
        return Err(fail(format!(
            "expected {} spawns, got {}",
            SKYWARS_ISLAND_COUNT,
            meta.spawns.len()
        )));
    }
    if meta.island_chests.len() != SKYWARS_TOTAL_ISLAND_CHESTS {
        return Err(fail(format!(
            "expected {} island chests, got {}",
            SKYWARS_TOTAL_ISLAND_CHESTS,
            meta.island_chests.len()
        )));
    }
    if meta.mid_chests.len() != SKYWARS_TOTAL_MID_CHESTS {
        return Err(fail(format!(
            "expected {} mid chests, got {}",
            SKYWARS_TOTAL_MID_CHESTS,
            meta.mid_chests.len()
        )));
    }
    if meta.spectator_spawn != SKYWARS_SPECTATOR_SPAWN {
        return Err(fail(format!(
            "spectator spawn {:?} != expected {:?}",
            meta.spectator_spawn, SKYWARS_SPECTATOR_SPAWN
        )));
    }
    if (meta.void_y - SKYWARS_VOID_Y).abs() > f64::EPSILON
        || meta.min_build_y != SKYWARS_MIN_BUILD_Y
        || meta.max_build_y != SKYWARS_MAX_BUILD_Y
    {
        return Err(fail("void_y or build Y bounds mismatch".to_string()));
    }

    // 2. Playable bounds, 1.8.9–26.4.1 block ID validity, non-decaying leaves, and Mid height.
    let mut chunk_set: HashSet<(i32, i32)> = HashSet::new();
    let mut unique_ids: HashSet<u16> = HashSet::new();
    let mut world_chest_positions: HashSet<BlockPos> = HashSet::new();
    let mut max_mid_y = 0i32;

    for (&pos, &state) in &canvas.blocks {
        if pos.x < SKYWARS_BOUNDS_MIN.0
            || pos.x > SKYWARS_BOUNDS_MAX.0
            || pos.y < SKYWARS_BOUNDS_MIN.1
            || pos.y > SKYWARS_BOUNDS_MAX.1
            || pos.z < SKYWARS_BOUNDS_MIN.2
            || pos.z > SKYWARS_BOUNDS_MAX.2
        {
            return Err(fail(format!(
                "block {state:?} at {pos:?} exceeds playable bounds"
            )));
        }

        let id = state.block_id();
        let bmeta = state.metadata();
        if id == block::AIR {
            continue;
        }
        if id > 197 || block::block_name(id).is_none() {
            return Err(fail(format!(
                "unmapped or non-1.8.9 block id {id} at {pos:?}"
            )));
        }
        unique_ids.insert(id);
        chunk_set.insert((pos.x.div_euclid(16), pos.z.div_euclid(16)));

        if pos.x * pos.x + pos.z * pos.z <= 16 * 16 && pos.y > max_mid_y {
            max_mid_y = pos.y;
        }
        if id == block::CHEST {
            world_chest_positions.insert(pos);
        }

        // Strict decoration / support / non-floating checks:
        if id == block::LEAVES || id == block::LEAVES2 {
            if (bmeta & 4) == 0 {
                return Err(fail(format!(
                    "decayable leaves (missing | 4 bit, meta={bmeta}) at {pos:?}"
                )));
            }
        } else if id == block::TORCH {
            let supported = match bmeta {
                1 => is_full_standable_solid(canvas.get(pos.x - 1, pos.y, pos.z).block_id()),
                2 => is_full_standable_solid(canvas.get(pos.x + 1, pos.y, pos.z).block_id()),
                3 => is_full_standable_solid(canvas.get(pos.x, pos.y, pos.z - 1).block_id()),
                4 => is_full_standable_solid(canvas.get(pos.x, pos.y, pos.z + 1).block_id()),
                5 => is_full_standable_solid(canvas.get(pos.x, pos.y - 1, pos.z).block_id()),
                _ => false,
            };
            if !supported {
                return Err(fail(format!(
                    "unsupported/floating torch (meta={bmeta}) at {pos:?}"
                )));
            }
        } else if id == block::SNOW_LAYER {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(below)
                || below == block::SNOW_LAYER
                || block::light_emission(below) > 0
            {
                return Err(fail(format!(
                    "invalid/stacked/melting snow layer at {pos:?} (below={below})"
                )));
            }
        } else if id == block::YELLOW_FLOWER || id == block::RED_FLOWER || id == block::TALLGRASS {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if below != block::GRASS && below != block::DIRT {
                return Err(fail(format!(
                    "floating/illegal flora (id={id}) at {pos:?} (below={below})"
                )));
            }
        } else if id == block::SAND || id == block::GRAVEL {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(below) {
                return Err(fail(format!(
                    "unsupported falling sand/gravel at {pos:?} (below={below})"
                )));
            }
        } else if id == block::WATER || id == block::FLOWING_WATER {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(below) {
                return Err(fail(format!(
                    "unsupported water over air/water at {pos:?} (below={below})"
                )));
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = canvas.get(pos.x + dx, pos.y, pos.z + dz).block_id();
                if nb != block::WATER && nb != block::FLOWING_WATER && !block::is_solid(nb) {
                    return Err(fail(format!(
                        "uncapped water spilling into air at {pos:?} toward ({dx},{dz}) (nb={nb})"
                    )));
                }
            }
        } else if id == block::LAVA || id == block::FLOWING_LAVA {
            let above = canvas.get(pos.x, pos.y + 1, pos.z).block_id();
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(above) || !block::is_solid(below) {
                return Err(fail(format!("unsealed lava vertically at {pos:?}")));
            }
        } else if matches!(
            id,
            block::CHEST
                | block::CRAFTING_TABLE
                | block::ENCHANTING_TABLE
                | block::ANVIL
                | block::CARPET
                | block::FLOWER_POT
                | block::SKULL
                | block::STANDING_BANNER
                | block::STANDING_SIGN
        ) {
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !is_full_standable_solid(below) {
                return Err(fail(format!(
                    "floating grounded block (id={id}) at {pos:?} (below={below})"
                )));
            }
        }

        // Zero isolated 1-block floating specks anywhere in the world:
        let has_neighbor = [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ]
        .iter()
        .any(|&(dx, dy, dz)| !canvas.get(pos.x + dx, pos.y + dy, pos.z + dz).is_air());
        if !has_neighbor {
            return Err(fail(format!(
                "isolated floating block {state:?} at {pos:?}"
            )));
        }
    }

    // Verify zero orphaned TileEntities.
    for (&pos, be) in &canvas.block_entities {
        let id = canvas.get_pos(pos).block_id();
        let ok = match be.id.as_str() {
            "Banner" => id == block::STANDING_BANNER || id == block::WALL_BANNER,
            "Sign" => id == block::STANDING_SIGN || id == block::WALL_SIGN,
            "FlowerPot" => id == block::FLOWER_POT,
            "Skull" => id == block::SKULL,
            _ => id != block::AIR,
        };
        if !ok {
            return Err(fail(format!(
                "orphaned block entity {} at {pos:?} (block_id={id})",
                be.id
            )));
        }
    }

    // 3. Spectator spawn clear observation envelope & Mid peak <= 88.
    if max_mid_y > 88 {
        return Err(fail(format!(
            "Mid peak y={max_mid_y} exceeds 88 (crowds spectator spawn at y=92)"
        )));
    }
    for x in -3i32..=3 {
        for y in 89i32..=95 {
            for z in -3i32..=3 {
                let st = canvas.get(x, y, z);
                if !st.is_air() {
                    return Err(fail(format!(
                        "spectator airspace obstructed at ({x},{y},{z}): {st:?}"
                    )));
                }
            }
        }
    }

    // 4. Verify every single indexed chest (36 island + 6 mid = 42 total, zero unindexed chests).
    let mut indexed_chests: HashSet<BlockPos> = HashSet::with_capacity(42);
    for (label, list) in [
        ("island_chest", &meta.island_chests),
        ("mid_chest", &meta.mid_chests),
    ] {
        for (idx, &pos) in list.iter().enumerate() {
            if !indexed_chests.insert(pos) {
                return Err(fail(format!("duplicate chest coordinate {pos:?}")));
            }
            let st = canvas.get_pos(pos);
            if st.block_id() != block::CHEST {
                return Err(fail(format!(
                    "{label}[{idx}] at {pos:?} is not CHEST (54), found {st:?}"
                )));
            }
            if !(2..=5).contains(&st.metadata()) {
                return Err(fail(format!(
                    "{label}[{idx}] at {pos:?} has invalid chest facing meta {}",
                    st.metadata()
                )));
            }
            let below = canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !is_full_standable_solid(below) {
                return Err(fail(format!(
                    "{label}[{idx}] at {pos:?} does not sit on solid block (below={below})"
                )));
            }
            let above = canvas.get(pos.x, pos.y + 1, pos.z);
            if !above.is_air() {
                return Err(fail(format!(
                    "{label}[{idx}] at {pos:?} blocked directly above by {above:?}"
                )));
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                if canvas.get(pos.x + dx, pos.y, pos.z + dz).block_id() == block::CHEST {
                    return Err(fail(format!(
                        "{label}[{idx}] at {pos:?} is orthogonally adjacent to another chest (double-chest merge hazard)"
                    )));
                }
            }
            let (fdx, fdz) = match st.metadata() {
                2 => (0, -1),
                3 => (0, 1),
                4 => (-1, 0),
                _ => (1, 0),
            };
            let front_id = canvas.get(pos.x + fdx, pos.y, pos.z + fdz).block_id();
            if block::is_solid(front_id) {
                return Err(fail(format!(
                    "{label}[{idx}] at {pos:?} facing front is blocked by solid block id={front_id}"
                )));
            }
        }
    }
    if world_chest_positions != indexed_chests {
        return Err(fail(format!(
            "world CHEST (54) count {} does not match exact 42 indexed chests",
            world_chest_positions.len()
        )));
    }

    // 5. Verify all 12 spawn islands: cage envelope, vertical drop shaft, solid ground, ores,
    //    crafting table, AND safe 4-step flush cave stairwell exit + safety landing & rear guardrail!
    let ring = island_ring_frames();
    let mut total_ores = 0usize;
    let mut total_crafting_tables = 0usize;
    for (i, &(sx, sy, sz, yaw)) in meta.spawns.iter().enumerate() {
        let (_, _, frame) = ring[i];
        let angle = (i as f64) * std::f64::consts::PI / 6.0;
        let expected_ix = (SKYWARS_RING_RADIUS * angle.cos()).round() as i32;
        let expected_iz = (SKYWARS_RING_RADIUS * angle.sin()).round() as i32;
        let ix = sx.floor() as i32;
        let iz = sz.floor() as i32;
        if ix != expected_ix
            || iz != expected_iz
            || (sx - (f64::from(ix) + 0.5)).abs() > 1e-6
            || (sz - (f64::from(iz) + 0.5)).abs() > 1e-6
            || (sy - SKYWARS_CAGE_SPAWN_Y).abs() > 1e-6
        {
            return Err(fail(format!(
                "spawn[{i}] ({sx},{sy},{sz}) does not match expected ({}, {SKYWARS_CAGE_SPAWN_Y}, {})",
                f64::from(expected_ix) + 0.5,
                f64::from(expected_iz) + 0.5
            )));
        }
        let expected_yaw = yaw_towards(sx, sz, 0.5, 0.5);
        if (yaw - expected_yaw).abs() > 0.2 {
            return Err(fail(format!(
                "spawn[{i}] yaw {yaw} does not face center Mid (expected {expected_yaw})"
            )));
        }

        // Cage 5x8x5 clear volume: (ix-2..=ix+2, 74..=81, iz-2..=iz+2) MUST be 100% AIR!
        for dx in -2i32..=2 {
            for dy in 74i32..=81 {
                for dz in -2i32..=2 {
                    let st = canvas.get(ix + dx, dy, iz + dz);
                    if !st.is_air() {
                        return Err(fail(format!(
                            "spawn[{i}] cage envelope obstructed at ({},{dy},{}) by {st:?}",
                            ix + dx,
                            iz + dz
                        )));
                    }
                }
            }
        }

        // Vertical drop shaft (ix-1..=ix+1, 66..=76, iz-1..=iz+1) MUST be 100% AIR!
        // And landing pad (ix-1..=ix+1, 65, iz-1..=iz+1) MUST be 100% solid non-slippery full cubes!
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                let ground = canvas.get(ix + dx, SKYWARS_ISLAND_DECK_Y, iz + dz).block_id();
                if !is_full_standable_solid(ground)
                    || matches!(
                        ground,
                        block::ICE | block::PACKED_ICE | block::SLIME_BLOCK | block::BARRIER
                    )
                {
                    return Err(fail(format!(
                        "spawn[{i}] landing pad ({},{SKYWARS_ISLAND_DECK_Y},{}) is not non-slippery solid cube (id={ground})",
                        ix + dx,
                        iz + dz
                    )));
                }
                for y in (SKYWARS_ISLAND_DECK_Y + 1)..=76 {
                    let st = canvas.get(ix + dx, y, iz + dz);
                    if !st.is_air() {
                        return Err(fail(format!(
                            "spawn[{i}] vertical drop shaft obstructed at ({},{y},{}) by {st:?}",
                            ix + dx,
                            iz + dz
                        )));
                    }
                }
            }
        }

        // Check island chests proximity (3 per island), ore blocks (>= 2), crafting table (>= 1), and underside depth.
        for cpos in &meta.island_chests[i * 3..i * 3 + 3] {
            if (cpos.x - ix).abs() > 5 || (cpos.z - iz).abs() > 5 {
                return Err(fail(format!(
                    "spawn[{i}] chest {cpos:?} too far from island center ({ix},{iz})"
                )));
            }
        }
        let mut island_ores = 0usize;
        let mut island_tables = 0usize;
        let mut lowest_y = SKYWARS_ISLAND_DECK_Y;
        for dx in -6i32..=6 {
            for dz in -6i32..=6 {
                for y in 52i32..=70 {
                    let id = canvas.get(ix + dx, y, iz + dz).block_id();
                    if id != block::AIR && y < lowest_y {
                        lowest_y = y;
                    }
                    if id == block::IRON_ORE || id == block::DIAMOND_ORE {
                        island_ores += 1;
                    } else if id == block::CRAFTING_TABLE {
                        island_tables += 1;
                    }
                }
            }
        }
        if !(2..=4).contains(&island_ores) {
            return Err(fail(format!(
                "spawn[{i}] expected 2..=4 mineable ore blocks, found {island_ores}"
            )));
        }
        if island_tables < 1 {
            return Err(fail(format!(
                "spawn[{i}] missing CRAFTING_TABLE (58)"
            )));
        }
        if !(54..=59).contains(&lowest_y) {
            return Err(fail(format!(
                "spawn[{i}] underside lowest_y={lowest_y} outside tapered range 54..=59"
            )));
        }
        // Verify 4-step flush cave stairwell exit (`f = -5..=-2`, `s = 0`), clear headroom `dy = 1..=3`,
        // solid flush side cheeks `(f = -5, dy = 0, s = ±1)`, AND solid safety landing + rear guardrail at `f = -6`!
        let expected_stair_meta = stair_meta(frame.world_dir(LocalDir::Back), false);
        for &(f_step, dy_stair) in &[(-5i32, 0i32), (-4, -1), (-3, -2), (-2, -3)] {
            let st = frame.get(canvas, f_step, dy_stair, 0);
            let is_stair = matches!(
                st.block_id(),
                block::STONE_BRICK_STAIRS
                    | block::SPRUCE_STAIRS
                    | block::SANDSTONE_STAIRS
                    | block::QUARTZ_STAIRS
                    | block::OAK_STAIRS
                    | block::BIRCH_STAIRS
                    | block::DARK_OAK_STAIRS
                    | block::RED_SANDSTONE_STAIRS
            );
            if !is_stair || st.metadata() != expected_stair_meta {
                return Err(fail(format!(
                    "spawn[{i}] cave stairwell step (f={f_step}, dy={dy_stair}, s=0) expected ascending-Back stair (meta={expected_stair_meta}), found {st:?}"
                )));
            }
            if !block::is_solid(frame.get(canvas, f_step, dy_stair - 1, 0).block_id()) {
                return Err(fail(format!(
                    "spawn[{i}] cave stairwell step (f={f_step}, dy={dy_stair}, s=0) missing solid backing below"
                )));
            }
            for dy_air in (dy_stair + 1)..=3 {
                if !frame.get(canvas, f_step, dy_air, 0).is_air() {
                    return Err(fail(format!(
                        "spawn[{i}] cave stairwell headroom obstructed at (f={f_step}, dy={dy_air}, s=0)"
                    )));
                }
            }
        }
        for &s_side in &[-1i32, 1] {
            let cheek = frame.get(canvas, -5, 0, s_side).block_id();
            if !is_full_standable_solid(cheek) {
                return Err(fail(format!(
                    "spawn[{i}] cave exit cheek (f=-5, dy=0, s={s_side}) not solid full-cube (id={cheek})"
                )));
            }
            for dy_air in 1..=2 {
                if !frame.get(canvas, -5, dy_air, s_side).is_air() {
                    return Err(fail(format!(
                        "spawn[{i}] cave exit walk-out cheek obstructed at (f=-5, dy={dy_air}, s={s_side})"
                    )));
                }
            }
        }
        for s_rim in -1i32..=1 {
            let rim = frame.get(canvas, -6, 0, s_rim).block_id();
            if !is_full_standable_solid(rim) {
                return Err(fail(format!(
                    "spawn[{i}] cave exit safety landing rim (f=-6, dy=0, s={s_rim}) not solid (id={rim})"
                )));
            }
            let backing = frame.get(canvas, -6, -1, s_rim).block_id();
            if !block::is_solid(backing) {
                return Err(fail(format!(
                    "spawn[{i}] cave exit safety landing rim (f=-6, dy=-1, s={s_rim}) missing backing (id={backing})"
                )));
            }
            let rail = frame.get(canvas, -6, 1, s_rim).block_id();
            let is_guardrail = matches!(
                rail,
                block::COBBLESTONE_WALL
                    | block::FENCE
                    | block::SPRUCE_FENCE
                    | block::BIRCH_FENCE
                    | block::JUNGLE_FENCE
                    | block::DARK_OAK_FENCE
                    | block::ACACIA_FENCE
                    | block::NETHER_BRICK_FENCE
            );
            if !is_guardrail {
                return Err(fail(format!(
                    "spawn[{i}] cave exit rear safety guardrail missing at (f=-6, dy=1, s={s_rim}): found id={rail}"
                )));
            }
        }
        total_ores += island_ores;
        total_crafting_tables += island_tables;
    }

    // 5.5. Verify symmetric, unobstructed cardinal bridge approaches onto all 4 Semi-Mid islets!
    for &(sx, sz) in &SEMI_MID_CENTERS {
        let approach_tiles = [
            (sx + 2 * sx.signum(), sz),
            (sx + sx.signum(), sz),
            (sx, sz),
            (sx, sz + sz.signum()),
            (sx, sz + 2 * sz.signum()),
            (sx - sx.signum(), sz - sz.signum()),
        ];
        for (ax, az) in approach_tiles {
            let floor_id = canvas.get(ax, SKYWARS_ISLAND_DECK_Y, az).block_id();
            if !is_full_standable_solid(floor_id) {
                return Err(fail(format!(
                    "Semi-Mid ({sx},{sz}) approach tile ({ax},{SKYWARS_ISLAND_DECK_Y},{az}) is not dry solid full-cube (id={floor_id})"
                )));
            }
            for y in (SKYWARS_ISLAND_DECK_Y + 1)..=(SKYWARS_ISLAND_DECK_Y + 3) {
                let st = canvas.get(ax, y, az);
                if !st.is_air() {
                    return Err(fail(format!(
                        "Semi-Mid ({sx},{sz}) approach obstructed at ({ax},{y},{az}) by {st:?}"
                    )));
                }
            }
        }
    }

    // 6. Verify Enchanting Table (116) & Anvil (145) at Mid with open air above.
    let mut mid_enchant = 0usize;
    let mut mid_anvil = 0usize;
    for x in -15i32..=15 {
        for z in -15i32..=15 {
            for y in 60i32..=80 {
                let id = canvas.get(x, y, z).block_id();
                if id == block::ENCHANTING_TABLE || id == block::ANVIL {
                    if !canvas.get(x, y + 1, z).is_air() {
                        return Err(fail(format!(
                            "Mid utility block (id={id}) at ({x},{y},{z}) obstructed above"
                        )));
                    }
                    if id == block::ENCHANTING_TABLE {
                        mid_enchant += 1;
                    } else {
                        mid_anvil += 1;
                    }
                }
            }
        }
    }
    if mid_enchant < 1 || mid_anvil < 1 {
        return Err(fail(format!(
            "Mid missing utility block: enchanting_table={mid_enchant}, anvil={mid_anvil}"
        )));
    }

    // 7. Verify 17 cleanly separated floating island components (12 spawn + 4 semi-mid + 1 mid)
    //    both in 2D deck projection AND in full 3D 6-connected voxel topology (zero detached roof/decor!).
    let island_components = count_2d_island_components(canvas);
    if island_components != 17 {
        return Err(fail(format!(
            "expected exactly 17 disconnected floating island components (12 spawn + 4 semi-mid + 1 mid), got {island_components}"
        )));
    }
    let components_3d = count_3d_connected_components(canvas);
    if components_3d != 17 {
        return Err(fail(format!(
            "expected exactly 17 3D 6-connected voxel components (zero floating roof/decor fragments), got {components_3d}"
        )));
    }

    // 7.5. Zero unguarded interior 1×1 straight-through void holes anywhere on any island.
    let void_holes = crate::skywars_lobby_builder::find_unguarded_interior_1x1_void_holes(canvas);
    if !void_holes.is_empty() {
        return Err(fail(format!(
            "found unguarded interior 1×1 void hole(s): {void_holes:?}"
        )));
    }

    // 8. Real flushed chunk lighting audit across all 42 chests, all 12 landing pads,
    //    AND every walkable interior/exterior tile (`y >= 58`, effective light >= 10!).
    let world = World::new(
        format!("verify_skywars_{map_id}"),
        Arc::new(EmptyGenerator::new()),
        None,
        Difficulty::Normal,
        Dimension::Overworld,
    );
    canvas.flush_to_world(&world);

    let mut min_chest_light = 15u8;
    for &cpos in meta.island_chests.iter().chain(meta.mid_chests.iter()) {
        let (sky, blk) = world.get_light_levels(BlockPos::new(cpos.x, cpos.y + 1, cpos.z));
        let eff = sky.max(blk);
        if eff < min_chest_light {
            min_chest_light = eff;
        }
    }
    if min_chest_light < 10 {
        return Err(fail(format!(
            "chest lighting too dim: min_chest_light={min_chest_light} (<10)"
        )));
    }

    let mut min_landing_light = 15u8;
    for &(sx, _, sz, _) in &meta.spawns {
        let pos = BlockPos::new(sx.floor() as i32, SKYWARS_ISLAND_DECK_Y + 1, sz.floor() as i32);
        let (sky, blk) = world.get_light_levels(pos);
        let eff = sky.max(blk);
        if eff < min_landing_light {
            min_landing_light = eff;
        }
    }
    if min_landing_light < 14 {
        return Err(fail(format!(
            "landing pad lighting too dim: min_landing_light={min_landing_light} (<14)"
        )));
    }

    for (&pos, &state) in &canvas.blocks {
        if pos.y < 58 {
            continue;
        }
        let bid = state.block_id();
        if !is_full_standable_solid(bid) {
            continue;
        }
        let above1 = canvas.get(pos.x, pos.y + 1, pos.z).block_id();
        let above2 = canvas.get(pos.x, pos.y + 2, pos.z).block_id();
        if !block::is_solid(above1) && !block::is_solid(above2) {
            let (sky, blk) = world.get_light_levels(BlockPos::new(pos.x, pos.y + 1, pos.z));
            if sky.max(blk) < 10 {
                return Err(fail(format!(
                    "dark walkable tile at ({}, {}, {}): sky={sky}, blk={blk} (< 10)",
                    pos.x,
                    pos.y + 1,
                    pos.z
                )));
            }
        }
    }

    Ok(SkywarsValidationReport {
        map_id,
        chunk_count: chunk_set.len(),
        total_blocks: canvas.blocks.len(),
        unique_block_ids: unique_ids.len(),
        island_components,
        total_ores,
        total_crafting_tables,
        min_chest_light,
        min_landing_light,
        max_mid_y,
    })
}

fn count_2d_island_components(canvas: &MapCanvas) -> usize {
    let mut cells: HashSet<(i32, i32)> = HashSet::new();
    for (&pos, &state) in &canvas.blocks {
        if (62..=67).contains(&pos.y) && block::is_solid(state.block_id()) {
            cells.insert((pos.x, pos.z));
        }
    }
    let mut visited: HashSet<(i32, i32)> = HashSet::with_capacity(cells.len());
    let mut comps = 0usize;
    let mut q = VecDeque::new();
    for &start in &cells {
        if !visited.insert(start) {
            continue;
        }
        comps += 1;
        q.push_back(start);
        while let Some((x, z)) = q.pop_front() {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = (x + dx, z + dz);
                if cells.contains(&nb) && visited.insert(nb) {
                    q.push_back(nb);
                }
            }
        }
    }
    comps
}

fn count_3d_connected_components(canvas: &MapCanvas) -> usize {
    let mut visited: HashSet<BlockPos> = HashSet::with_capacity(canvas.blocks.len());
    let mut comps = 0usize;
    let mut q = VecDeque::new();
    for &start in canvas.blocks.keys() {
        if !visited.insert(start) {
            continue;
        }
        comps += 1;
        q.push_back(start);
        while let Some(cur) = q.pop_front() {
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
    }
    comps
}

// ================================================================================================
// SHARED SPAWN ISLAND & GEOMETRY HELPERS
// ================================================================================================

#[derive(Copy, Clone)]
struct SpawnIslandTheme {
    strata: StrataPalette,
    deck_primary: BlockState,
    deck_accent: BlockState,
    deck_rim: BlockState,
    pad_center: BlockState,
    pad_cross: BlockState,
    cave_wall: BlockState,
    cave_floor: BlockState,
    cave_light: BlockState,
    stair_block_id: u16,
    exit_guardrail: BlockState,
    lantern_post: BlockState,
    lantern_light: BlockState,
    lantern_cap: BlockState,
}

/// Builds a complete symmetric SkyWars spawn island centered on `frame` at `y = 65` with:
/// - Rounded `r = 5.5` deck & organic tapered underside (`y = 56..=64`)
/// - Solid `3×3` landing pad at `y = 65`
/// - Open descending rear stairwell (`f = -4..=-2, s = 0`) into a bright 3-block-tall mine cave
/// - 2 Iron Ore (`15`) + 1 Diamond Ore (`56`) backed by solid rock inside the cave
/// - 3 exact Chests (`54`) (2 top deck + 1 cave) + 1 Crafting Table (`58`)
/// - Themed rear-left lantern post (`f = -3, s = -3`)
/// - Guaranteed clear `3×11×3` vertical drop shaft and `5×8×5` cage envelope!
fn build_spawn_island_base(
    canvas: &mut MapCanvas,
    frame: &LocalFrame,
    seed: u32,
    theme: &SpawnIslandTheme,
) {
    let deck_y = frame.oy;
    // 1. Sculpt rounded r = 5.45 floating island with tapered underside (y = 56..=65).
    sculpt_round_island(
        canvas,
        frame.ox,
        deck_y,
        frame.oz,
        5.45,
        5.45,
        8,
        seed,
        theme.strata,
        |dx, dz, norm_r| {
            let h = coord_hash(dx, deck_y, dz, seed);
            if norm_r > 0.86 {
                theme.deck_rim
            } else if h.is_multiple_of(5) {
                theme.deck_accent
            } else {
                theme.deck_primary
            }
        },
    );

    // 2. Guarantee thick solid rock envelope around the underground cave & stairwell so zero
    //    void holes appear anywhere on the cave walls, ore backing, or tapered bottom.
    for f in -4i32..=3 {
        for s in -2i32..=2 {
            let d2 = f * f + s * s;
            if d2 <= 20 {
                for dy in -4i32..=-1 {
                    if !block::is_solid(frame.get(canvas, f, dy, s).block_id()) {
                        frame.set(canvas, f, dy, s, theme.cave_wall);
                    }
                }
            }
        }
    }
    // Deep rock belly under cave floor (y = 60, 59, 58, 57) tapering to a crisp central crag tip.
    for f in -2i32..=2 {
        for s in -2i32..=2 {
            if f.abs() + s.abs() <= 3 {
                frame.set(canvas, f, -5, s, theme.strata.deep_primary);
            }
            if f.abs() <= 1 && s.abs() <= 1 {
                frame.set(canvas, f, -6, s, theme.strata.deep_secondary);
            }
        }
    }
    frame.set(canvas, 0, -7, 0, theme.strata.deep_secondary);
    frame.set(
        canvas,
        0,
        -8,
        0,
        theme.strata.tip.unwrap_or(theme.strata.deep_secondary),
    );

    // 3. Carve bright 3x3x3 underground mine cave (f ∈ -1..=1, s ∈ -1..=1, dy = -3..=-1 => y = 62..=64)
    //    leaving y = 65 (dy = 0) 100% solid above as the landing pad!
    //    Symmetric `+` floor light inlay guarantees every chunk-border cave tile receives >= 14 block light!
    for f in -1i32..=1 {
        for s in -1i32..=1 {
            frame.set(
                canvas,
                f,
                -4,
                s,
                if f == 0 || s == 0 {
                    theme.cave_light
                } else {
                    theme.cave_floor
                },
            );
            for dy in -3i32..=-1 {
                frame.set(canvas, f, dy, s, BlockState::AIR);
            }
        }
    }
    // Clean cave side walls (y = 62..=64)
    for f in -1i32..=1 {
        for &s in &[-2, 2] {
            for dy in -3i32..=-1 {
                frame.set(canvas, f, dy, s, theme.cave_wall);
            }
        }
    }
    for s in -1i32..=1 {
        for dy in -3i32..=-1 {
            frame.set(canvas, 2, dy, s, theme.cave_wall);
        }
        // Solid backing behind ore wall at f = 3
        for dy in -4i32..=-1 {
            frame.set(canvas, 3, dy, s, theme.strata.deep_primary);
        }
    }

    // 4. Embed 2 Iron Ore (15) + 1 Diamond Ore (56) visibly in the cave back wall (f = 2).
    frame.set(canvas, 2, -2, 0, BlockState::new(block::DIAMOND_ORE, 0));
    frame.set(canvas, 2, -3, -1, BlockState::new(block::IRON_ORE, 0));
    frame.set(canvas, 2, -3, 1, BlockState::new(block::IRON_ORE, 0));

    // 5. Carve straight, zero-headbonk descending stairwell at s = 0, f = -5..=-2 with a 4th flush
    //    top stair at (f = -5, dy = 0, s = 0) ascending Back to y = 66.0 (flush with the y = 65
    //    deck cheeks at s = ±1 -> true zero-jump walk-out!), plus a 3-wide rear safety landing rim
    //    and themed guardrail at f = -6 so sprinting out of the cave can never launch off the cliff!
    for &(f_step, dy_stair) in &[(-5i32, 0i32), (-4, -1), (-3, -2), (-2, -3)] {
        // Solid block underneath the stair step (extra keel support beneath f = -5)
        frame.set(canvas, f_step, dy_stair - 1, 0, theme.cave_wall);
        if f_step == -5 {
            frame.set(canvas, f_step, -2, 0, theme.strata.deep_primary);
        }
        // Stair ascending Back (-f toward f = -6) so walking up/down requires zero jumping!
        frame.set_stair(
            canvas,
            f_step,
            dy_stair,
            0,
            theme.stair_block_id,
            LocalDir::Back,
            false,
        );
        // Open sky headroom above each stair step (`dy = (dy_stair + 1)..=4`)
        for dy_air in (dy_stair + 1)..=4 {
            frame.set(canvas, f_step, dy_air, 0, BlockState::AIR);
        }
        for &s_side in &[-1, 1] {
            for dy_w in (dy_stair - 1)..=-1 {
                frame.set(canvas, f_step, dy_w, s_side, theme.cave_wall);
            }
            if f_step == -5 {
                // Solid flush deck cheeks beside the 4th stair & open headroom for immediate turn-out
                frame.set(canvas, f_step, 0, s_side, theme.deck_rim);
                for dy_air in 1..=3 {
                    frame.set(canvas, f_step, dy_air, s_side, BlockState::AIR);
                }
            }
        }
    }
    // 1-block rear safety landing rim `(f = -6, dy = 0, s = -1..=1)` with natural rock backing
    // underneath + themed 3-wide rear safety guardrail `(f = -6, dy = 1, s = -1..=1)`!
    for s in -1i32..=1 {
        frame.set(canvas, -6, 0, s, theme.deck_rim);
        frame.set(canvas, -6, -1, s, theme.cave_wall);
        if s == 0 {
            frame.set(canvas, -6, -2, s, theme.strata.deep_primary);
        }
        frame.set(canvas, -6, 1, s, theme.exit_guardrail);
        for dy_air in 2..=3 {
            frame.set(canvas, -6, dy_air, s, BlockState::AIR);
        }
    }

    // 6. Stamp crisp 3x3 non-slippery landing medallion at y = 65 (f ∈ -1..=1, s ∈ -1..=1).
    for f in -1i32..=1 {
        for s in -1i32..=1 {
            let mat = if f == 0 && s == 0 {
                theme.pad_center
            } else if f == 0 || s == 0 {
                theme.pad_cross
            } else {
                theme.deck_primary
            };
            frame.set(canvas, f, 0, s, mat);
        }
    }

    // 7. Ensure solid pedestals under the 2 top chests, crafting table, lantern, and tree trunk.
    for &(f, s) in &[(1, -3), (1, 3), (-1, -3), (-3, -3), (-3, 3), (-4, 3)] {
        let p = frame.pos(f, 0, s);
        ensure_column_foundation(canvas, p.x, p.y, p.z, theme.deck_rim, theme.strata, 3);
    }

    // 8. Place the 3 exact Island Chests (54) with clear air above & Crafting Table (58).
    for (pos, facing) in island_chests_for_frame(frame) {
        canvas.set_pos(pos, BlockState::new(block::CHEST, facing_meta_2_5(facing)));
        canvas.set(pos.x, pos.y + 1, pos.z, BlockState::AIR);
    }
    frame.set(canvas, -1, 1, -3, BlockState::new(block::CRAFTING_TABLE, 0));
    frame.set(canvas, -1, 2, -3, BlockState::AIR);

    // 9. Place themed rear-left island lantern post at (f = -3, s = -3), height y = 66..=69.
    let lp = frame.pos(-3, 1, -3);
    build_stone_lantern(
        canvas,
        lp.x,
        lp.y,
        lp.z,
        theme.lantern_post,
        theme.lantern_light,
        theme.lantern_cap,
    );
}

/// Belt-and-suspenders final clearance pass guaranteeing that every spawn island's
/// `5×8×5` cage envelope (`y = 74..=81`) and `3×11×3` drop shaft (`y = 66..=76`) are 100% AIR.
fn ensure_all_cage_clearances(canvas: &mut MapCanvas) {
    for (ix, iz, _) in island_ring_frames() {
        canvas.clear_box(ix - 2, 74, iz - 2, ix + 2, 81, iz + 2);
        canvas.clear_box(ix - 1, SKYWARS_ISLAND_DECK_Y + 1, iz - 1, ix + 1, 76, iz + 1);
    }
}

/// Places all 6 Mid chests for `desc` ensuring solid floor below and clear air above (`y + 1..=y + 2`).
fn place_mid_chests(canvas: &mut MapCanvas, desc: &MapDescriptor, plinth: BlockState) {
    for &(pos, facing) in &desc.mid_chests {
        if !is_full_standable_solid(canvas.get(pos.x, pos.y - 1, pos.z).block_id()) {
            canvas.set(pos.x, pos.y - 1, pos.z, plinth);
        }
        canvas.set_pos(pos, BlockState::new(block::CHEST, facing_meta_2_5(facing)));
        canvas.set(pos.x, pos.y + 1, pos.z, BlockState::AIR);
        canvas.set(pos.x, pos.y + 2, pos.z, BlockState::AIR);
    }
}

/// Builds a 6-connected stepped architectural dome centered at `(cx, base_y, cz)` with radii stepping
/// monotonically inward each layer so zero diagonal floating blocks can ever occur.
#[allow(clippy::too_many_arguments)]
fn build_stepped_dome(
    canvas: &mut MapCanvas,
    cx: i32,
    base_y: i32,
    cz: i32,
    radii: &[i32],
    shell: BlockState,
    rib: BlockState,
    accent: BlockState,
) {
    for (step, &r) in radii.iter().enumerate() {
        let y = base_y + step as i32;
        let is_top = step + 1 == radii.len();
        for dx in -r..=r {
            for dz in -r..=r {
                let d2 = dx * dx + dz * dz;
                let outer = d2 <= r * r + r / 2;
                let inner_r = (r - 1).max(0);
                let inner = !is_top && d2 < inner_r * inner_r;
                if outer && !inner {
                    let is_rib = dx == 0 || dz == 0 || dx.abs() == dz.abs();
                    let mat = if is_top && dx == 0 && dz == 0 {
                        accent
                    } else if is_rib {
                        rib
                    } else {
                        shell
                    };
                    canvas.set(cx + dx, y, cz + dz, mat);
                }
            }
        }
    }
}

/// Helper building a compact 6-connected oak tree centered at `(bx, base_y, bz)`.
fn build_compact_oak_tree_at(canvas: &mut MapCanvas, bx: i32, base_y: i32, bz: i32, seed: u32) {
    let trunk = BlockState::new(block::LOG, 0); // Oak log vertical
    let leaves = BlockState::new(block::LEAVES, 4); // Oak leaves no-decay
    for dy in 0i32..=3 {
        canvas.set(bx, base_y + dy, bz, trunk);
    }
    for dy in 3i32..=4 {
        for dx in -2i32..=2 {
            for dz in -2i32..=2 {
                if dx.abs() + dz.abs() <= 2 {
                    canvas.set_if_air(bx + dx, base_y + dy, bz + dz, leaves);
                }
            }
        }
    }
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            if dx.abs() + dz.abs() <= 1
                || (coord_hash(bx + dx, base_y + 5, bz + dz, seed).is_multiple_of(5)
                    && dx.abs() == 1
                    && dz.abs() == 1)
            {
                canvas.set_if_air(bx + dx, base_y + 5, bz + dz, leaves);
            }
        }
    }
    canvas.set(bx, base_y + 6, bz, leaves);
}

/// Sculpts a compact, 100%-connected oak tree at `frame.pos(-3, 1, 3)` with canopy strictly
/// obeying `|df| + |ds| <= 2` and `y <= 72` (zero intrusion into cage or drop shaft!).
fn build_compact_oak_tree(canvas: &mut MapCanvas, frame: &LocalFrame, seed: u32) {
    let base = frame.pos(-3, 1, 3);
    build_compact_oak_tree_at(canvas, base.x, base.y, base.z, seed);
}

/// Helper building a compact snow-capped Nordic spruce pine centered at `(bx, base_y, bz)`.
fn build_compact_spruce_tree_at(canvas: &mut MapCanvas, bx: i32, base_y: i32, bz: i32) {
    let trunk = BlockState::new(block::LOG, 1); // Spruce log vertical
    let leaves = BlockState::new(block::LEAVES, 5); // Spruce leaves no-decay
    let snow_layer = BlockState::new(block::SNOW_LAYER, 0);
    for dy in 0i32..=4 {
        canvas.set(bx, base_y + dy, bz, trunk);
    }
    let mut placed_leaves = Vec::new();
    for &(dy, max_m) in &[(2i32, 2i32), (3, 1), (4, 1), (5, 0)] {
        for dx in -max_m..=max_m {
            for dz in -max_m..=max_m {
                if dx.abs() + dz.abs() <= max_m {
                    let wx = bx + dx;
                    let wy = base_y + dy;
                    let wz = bz + dz;
                    if canvas.get(wx, wy, wz).is_air() {
                        canvas.set(wx, wy, wz, leaves);
                        placed_leaves.push((wx, wy, wz));
                    }
                }
            }
        }
    }
    for (wx, wy, wz) in placed_leaves {
        if canvas.get(wx, wy + 1, wz).is_air() && wy < base_y + 6 {
            canvas.set(wx, wy + 1, wz, snow_layer);
        }
    }
}

/// Sculpts a compact snow-capped Nordic spruce pine at `frame.pos(-3, 1, 3)` strictly within
/// `|df| + |ds| <= 2` and `y <= 72` (snow layers placed ONLY on exposed top leaves!).
fn build_compact_spruce_tree(canvas: &mut MapCanvas, frame: &LocalFrame) {
    let base = frame.pos(-3, 1, 3);
    build_compact_spruce_tree_at(canvas, base.x, base.y, base.z);
}

/// Helper building a compact cherry-blossom tree centered at `(bx, base_y, bz)`.
fn build_compact_sakura_tree_at(canvas: &mut MapCanvas, bx: i32, base_y: i32, bz: i32, seed: u32) {
    let trunk = BlockState::new(block::LOG2, 1); // Dark Oak log
    let pink_wool = BlockState::new(block::WOOL, 6);
    let pink_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 6);
    let pink_glass = BlockState::new(block::STAINED_GLASS, 6);
    let magenta_wool = BlockState::new(block::WOOL, 2);

    for dy in 0i32..=3 {
        canvas.set(bx, base_y + dy, bz, trunk);
    }
    for &(dy, max_m) in &[(3i32, 2i32), (4, 2), (5, 1), (6, 0)] {
        for dx in -max_m..=max_m {
            for dz in -max_m..=max_m {
                if dx.abs() + dz.abs() <= max_m {
                    let h = coord_hash(bx + dx, base_y + dy, bz + dz, seed);
                    let mat = match h % 7 {
                        0 | 1 => pink_glass,
                        2 => pink_clay,
                        3 => magenta_wool,
                        _ => pink_wool,
                    };
                    canvas.set_if_air(bx + dx, base_y + dy, bz + dz, mat);
                }
            }
        }
    }
}

/// Sculpts a compact cherry-blossom tree at `frame.pos(-3, 1, 3)` using dark-oak trunk and
/// pink wool / pink terracotta / pink stained glass blossoms strictly within `|df|+|ds| <= 2`, `y <= 72`.
fn build_compact_sakura_tree(canvas: &mut MapCanvas, frame: &LocalFrame, seed: u32) {
    let pink_glass = BlockState::new(block::STAINED_GLASS, 6);
    let base = frame.pos(-3, 1, 3);
    build_compact_sakura_tree_at(canvas, base.x, base.y, base.z, seed);
    // Delicate hanging petal drip on the two outward-only tips (connected to y = 69 canopy above)
    for &(df, ds) in &[(-2i32, 0i32), (0, 2)] {
        let p = frame.pos(-3 + df, 3, 3 + ds);
        if !canvas.get(p.x, p.y + 1, p.z).is_air() {
            canvas.set_if_air(p.x, p.y, p.z, pink_glass);
        }
    }
}

/// Helper building a compact 6-connected desert palm tree at `(bx, base_y, bz)` leaning by `(lx, lz)`.
fn build_compact_palm_tree_at(
    canvas: &mut MapCanvas,
    bx: i32,
    base_y: i32,
    bz: i32,
    lx: i32,
    lz: i32,
) {
    let trunk = BlockState::new(block::LOG, 3); // Jungle log vertical
    let leaves = BlockState::new(block::LEAVES, 7); // Jungle leaves no-decay

    canvas.set(bx, base_y, bz, trunk);
    canvas.set(bx, base_y + 1, bz, trunk);
    canvas.set(bx, base_y + 2, bz, trunk);
    let cx = bx + lx.signum();
    let cz = bz + lz.signum();
    canvas.set(cx, base_y + 2, cz, trunk);
    canvas.set(cx, base_y + 3, cz, trunk);
    canvas.set(cx, base_y + 4, cz, trunk);

    let cy = base_y + 5;
    canvas.set(cx, cy, cz, leaves);
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        canvas.set_if_air(cx + dx, cy, cz + dz, leaves);
        canvas.set_if_air(cx + dx * 2, cy, cz + dz * 2, leaves);
        canvas.set_if_air(cx + dx * 2, cy - 1, cz + dz * 2, leaves);
    }
    for (dx, dz) in [(1, 1), (-1, 1), (1, -1), (-1, -1)] {
        canvas.set_if_air(cx + dx, cy, cz + dz, leaves);
    }
}

/// Sculpts a compact leaning desert palm tree anchored at `frame.pos(-3, 1, 3)` leaning outward
/// to `(-4, y, 3)` with drooping jungle-leaf fronds strictly clear of drop shaft, chests, and cage.
fn build_compact_palm_tree(canvas: &mut MapCanvas, frame: &LocalFrame) {
    let base = frame.pos(-3, 1, 3);
    let lean_to = frame.pos(-4, 1, 3);
    build_compact_palm_tree_at(
        canvas,
        base.x,
        base.y,
        base.z,
        lean_to.x - base.x,
        lean_to.z - base.z,
    );
}

/// Sculpts a compact `5×5` rounded semi-mid stepping-stone islet (`dx^2 + dz^2 <= 5`, surface `y = 65`)
/// with tapered underside down to `y = 58..=60`.
fn sculpt_semi_mid_islet<F>(
    canvas: &mut MapCanvas,
    cx: i32,
    cz: i32,
    seed: u32,
    strata: StrataPalette,
    mut top_fn: F,
) where
    F: FnMut(i32, i32) -> BlockState,
{
    let deck_y = SKYWARS_ISLAND_DECK_Y;
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            let d2 = dx * dx + dz * dz;
            if d2 > 5 {
                continue;
            }
            let wx = cx + dx;
            let wz = cz + dz;
            canvas.set(wx, deck_y, wz, top_fn(dx, dz));
            let depth = match d2 {
                0 => 6,
                1 => 5,
                2 => 4,
                _ => 2,
            };
            for dy in 1..=depth {
                let h = coord_hash(wx, deck_y - dy, wz, seed);
                let mat = if dy == depth {
                    strata.tip.unwrap_or(strata.deep_secondary)
                } else if dy == 1 {
                    strata.sub_surface
                } else if h.is_multiple_of(5) {
                    strata.accent
                } else if h.is_multiple_of(2) {
                    strata.deep_secondary
                } else {
                    strata.deep_primary
                };
                canvas.set(wx, deck_y - dy, wz, mat);
            }
        }
    }
}

/// Builds a smooth 3-wide solid staircase ascending from `y = 65` to `y = 71` in `frame` along
/// `f = 10` down to `f = 5` (so `f = 10` has stair at `y = 66` and `f = 5` lands flush at `y = 71`),
/// with solid block infill beneath so no dark hollow cavity forms underneath.
fn build_mid_staircase(
    canvas: &mut MapCanvas,
    frame: &LocalFrame,
    stair_id: u16,
    support_mat: BlockState,
    trim_mat: BlockState,
) {
    // Steps: f = 10 -> dy = 1 (y=66), ..., f = 6 -> dy = 5 (y=70), f = 5 -> dy = 6 (y=71)
    for step in 0i32..6 {
        let f = 10 - step;
        let dy_top = 1 + step;
        for s in -1i32..=1 {
            // Solid foundation from deck up to step - 1
            for dy in 1..dy_top {
                frame.set(canvas, f, dy, s, support_mat);
            }
            // All 6 steps (y = 66..=71) are smooth ascending stairs meeting y = 71 terrace flush at 72.0!
            frame.set_stair(canvas, f, dy_top, s, stair_id, LocalDir::Back, false);
            // Clear 4 blocks of headroom above every stair step
            for dy_air in (dy_top + 1)..=(dy_top + 4) {
                frame.set(canvas, f, dy_air, s, BlockState::AIR);
            }
        }
        // Flanking low stepped balustrades at s = ±2
        for &s in &[-2, 2] {
            for dy in 1..=dy_top {
                frame.set(
                    canvas,
                    f,
                    dy,
                    s,
                    if dy == dy_top { trim_mat } else { support_mat },
                );
            }
        }
    }
}

// ================================================================================================
// MAP 1: AETHER — 浮空圣域 / Aether Spire
// ================================================================================================

fn build_aether() -> BuiltSkywarsArena {
    let desc = &MAP_DESCRIPTORS[0];
    let mut canvas = MapCanvas::new(biome::PLAINS);

    let grass = BlockState::new(block::GRASS, 0);
    let dirt = BlockState::new(block::DIRT, 0);
    let stone = BlockState::new(block::STONE, 0);
    let andesite = BlockState::new(block::STONE, 5);
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let mossy_brick = BlockState::new(block::STONE_BRICK, 1);
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let quartz_chiseled = BlockState::new(block::QUARTZ_BLOCK, 1);
    let quartz_pillar = BlockState::new(block::QUARTZ_BLOCK, 2);
    let quartz_slab = BlockState::new(block::STONE_SLAB, 7);
    let emerald = BlockState::new(block::EMERALD_BLOCK, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let beacon = BlockState::new(block::BEACON, 0);
    let glass_white = BlockState::new(block::STAINED_GLASS, 0);
    let glass_lime = BlockState::new(block::STAINED_GLASS, 5);
    let bookshelf = BlockState::new(block::BOOKSHELF, 0);
    let flower_y = BlockState::new(block::YELLOW_FLOWER, 0);
    let flower_r = BlockState::new(block::RED_FLOWER, 8); // Oxeye daisy

    let strata = StrataPalette {
        sub_surface: dirt,
        deep_primary: stone,
        deep_secondary: andesite,
        accent: cobble,
        tip: Some(quartz),
    };

    let island_theme = SpawnIslandTheme {
        strata,
        deck_primary: grass,
        deck_accent: grass,
        deck_rim: stone_brick,
        pad_center: quartz_chiseled,
        pad_cross: quartz,
        cave_wall: stone_brick,
        cave_floor: andesite,
        cave_light: sea_lantern,
        stair_block_id: block::STONE_BRICK_STAIRS,
        exit_guardrail: BlockState::new(block::COBBLESTONE_WALL, 0),
        lantern_post: quartz_pillar,
        lantern_light: sea_lantern,
        lantern_cap: quartz_slab,
    };

    // 1. Build 12 Lush Floating Spawn Islands at r = 36, angles i * 30°.
    for (idx, (_, _, frame)) in island_ring_frames().into_iter().enumerate() {
        let seed = 1100 + idx as u32 * 37;
        build_spawn_island_base(&mut canvas, &frame, seed, &island_theme);
        build_compact_oak_tree(&mut canvas, &frame, seed ^ 0xA1);
        // Subtle spring wildflowers strictly on grass tiles outside chests/paths/drop-zone
        for &(f, s, fl) in &[(3, -2, flower_y), (3, 2, flower_r), (-2, 4, flower_y)] {
            if frame.get(&canvas, f, 0, s) == grass && frame.get(&canvas, f, 1, s).is_air() {
                frame.set(&mut canvas, f, 1, s, fl);
            }
        }
    }

    // 2. Build 4 Semi-Mid Quartz Stepping-Stone Islets at (±17, 65, ±17).
    for (idx, &(sx, sz)) in SEMI_MID_CENTERS.iter().enumerate() {
        sculpt_semi_mid_islet(&mut canvas, sx, sz, 1500 + idx as u32, strata, |dx, dz| {
            if dx == 0 && dz == 0 {
                quartz_chiseled
            } else if dx.abs() + dz.abs() == 1 {
                quartz
            } else if (dx + dz).rem_euclid(2) == 0 {
                mossy_brick
            } else {
                grass
            }
        });
        // Outer-diagonal quartz & sea-lantern marker leaving BOTH cardinal bridge approaches clear!
        let ox = sx + sx.signum();
        let oz = sz + sz.signum();
        build_stone_lantern(&mut canvas, ox, SKYWARS_ISLAND_DECK_Y + 1, oz, quartz_pillar, sea_lantern, quartz_slab);
    }

    // 3. Build Central Mid Island — Grand Multi-Tier Quartz & Emerald Citadel (r = 14.5, deck y = 65).
    let mid_y = SKYWARS_ISLAND_DECK_Y;
    sculpt_round_island(&mut canvas, 0, mid_y, 0, 14.5, 14.5, 16, 1901, strata, |dx, dz, r| {
        let ax = dx.abs();
        let az = dz.abs();
        if r > 0.91 {
            quartz
        } else if ax <= 2 || az <= 2 {
            if (ax + az) % 4 == 0 {
                quartz_chiseled
            } else {
                quartz
            }
        } else if (ax - az).abs() <= 1 && r < 0.78 {
            if (ax + az) % 4 == 0 {
                emerald
            } else {
                stone_brick
            }
        } else if r < 0.40 {
            quartz
        } else if coord_hash(dx, mid_y, dz, 1907).is_multiple_of(4) {
            mossy_brick
        } else {
            grass
        }
    });

    // 4 Cardinal Landing Piers extending cleanly to r = 15 (15.5-block rush from cardinal spawns!)
    for dir in [Direction::North, Direction::South, Direction::East, Direction::West] {
        let pf = LocalFrame::new(0, mid_y, 0, dir);
        for s in -2i32..=2 {
            let p = pf.pos(15, 0, s);
            ensure_column_foundation(
                &mut canvas,
                p.x,
                mid_y,
                p.z,
                if s == 0 { emerald } else { quartz },
                strata,
                3,
            );
        }
        // Welcoming Quartz & Emerald Triumphal Arch at f = 13 (open 3-wide x 4-tall walkway!)
        for &s in &[-2, 2] {
            for dy in 1i32..=5 {
                let mat = if dy == 3 { emerald } else { quartz_pillar };
                pf.set(&mut canvas, 13, dy, s, mat);
            }
        }
        for s in -2i32..=2 {
            pf.set(&mut canvas, 13, 6, s, if s == 0 { sea_lantern } else { quartz });
            if s.abs() <= 1 {
                pf.set(&mut canvas, 13, 7, s, quartz_slab);
            }
        }
    }

    // 4 Diagonal Emerald Pavilion Alcoves framing the 4 outer Mid chests at (±8, 66, ±8)
    for &(cx, cz) in &[(8i32, 8i32), (-8, 8), (8, -8), (-8, -8)] {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                canvas.set(
                    cx + dx,
                    mid_y,
                    cz + dz,
                    if dx == 0 && dz == 0 { emerald } else { quartz },
                );
            }
        }
        // Outer diagonal lantern pillar behind the chest
        let px = cx + cx.signum() * 2;
        let pz = cz + cz.signum() * 2;
        ensure_column_foundation(&mut canvas, px, mid_y, pz, quartz, strata, 3);
        build_stone_lantern(&mut canvas, px, mid_y + 1, pz, quartz_pillar, sea_lantern, quartz_slab);
    }

    // Central Multi-Tier Citadel:
    // Ground Sanctum (y = 66..=70) open on East/West & flanked by 4 corner emerald-quartz columns,
    // supporting Upper Citadel Terrace at y = 71 (x, z ∈ -4..=4)!
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            let is_corner = dx.abs() == 4 && dz.abs() == 4;
            if is_corner {
                for dy in 1i32..=5 {
                    canvas.set(
                        dx,
                        mid_y + dy,
                        dz,
                        if dy == 3 { emerald } else { quartz_pillar },
                    );
                }
            }
            // Upper terrace floor at y = 71 (dy = 6)
            let terrace_mat = if dx == 0 && dz == 0 {
                emerald
            } else if dx.abs() == 4 || dz.abs() == 4 {
                quartz_chiseled
            } else if dx == 0 || dz == 0 {
                quartz
            } else if dx.abs() == 2 && dz.abs() == 2 {
                sea_lantern
            } else {
                quartz
            };
            canvas.set(dx, mid_y + 6, dz, terrace_mat);
        }
    }
    // Luminous ground sanctum floor & Enchanting Table (116) at (0, 66, 0) + 4 corner Bookshelves!
    for &(lx, lz) in &[(0, 0), (3, 0), (-3, 0), (0, 3), (0, -3)] {
        canvas.set(lx, mid_y, lz, sea_lantern);
    }
    canvas.set(0, mid_y, 0, quartz_chiseled);
    canvas.set(0, mid_y + 1, 0, BlockState::new(block::ENCHANTING_TABLE, 0));
    canvas.set(0, mid_y + 2, 0, BlockState::AIR);
    for &(bx, bz) in &[(2, 2), (-2, 2), (2, -2), (-2, -2)] {
        canvas.set(bx, mid_y + 1, bz, bookshelf);
        canvas.set(bx, mid_y + 2, bz, bookshelf);
        canvas.set(bx, mid_y + 3, bz, quartz_slab);
    }

    // Twin Grand Quartz Staircases ascending North (z = -10..-5) & South (z = +5..+10) to y = 71!
    for dir in [Direction::North, Direction::South] {
        let sf = LocalFrame::new(0, mid_y, 0, dir);
        build_mid_staircase(&mut canvas, &sf, block::QUARTZ_STAIRS, quartz, quartz_chiseled);
    }

    // Upper Citadel Terrace (y = 71): Anvil (145) at (0, 72, 0), 4 Spire Pillars, & Ribbed Quartz-Emerald Dome (y = 79..=87)!
    canvas.set(0, mid_y + 7, 0, BlockState::new(block::ANVIL, 0));
    canvas.set(0, mid_y + 8, 0, BlockState::AIR);
    for &(px, pz) in &[(4, 4), (-4, 4), (4, -4), (-4, -4)] {
        for y in 72i32..=78 {
            let mat = match y {
                74 | 77 => emerald,
                75 => sea_lantern,
                _ => quartz_pillar,
            };
            canvas.set(px, y, pz, mat);
        }
    }
    // Translucent glass-and-quartz railing on East/West terrace edges (leaving North/South stairs open!)
    for &x in &[-4, 4] {
        for z in -3i32..=3 {
            if z.abs() >= 2 {
                canvas.set(x, 72, z, glass_lime);
            }
        }
    }
    // Ring beam at y = 79 connecting all 4 spire pillars before dome rises
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            if dx.abs() == 4 || dz.abs() == 4 {
                canvas.set(
                    dx,
                    79,
                    dz,
                    if dx == 0 || dz == 0 {
                        sea_lantern
                    } else if dx.abs() == 4 && dz.abs() == 4 {
                        gold
                    } else {
                        quartz
                    },
                );
            }
        }
    }
    // Stepped 6-connected Citadel Dome (y = 80..=84) + Beacon Spire Finial (y = 85..=87 <= 88!)
    build_stepped_dome(
        &mut canvas,
        0,
        80,
        0,
        &[4, 3, 3, 2, 1],
        glass_white,
        quartz,
        emerald,
    );
    canvas.set(0, 85, 0, gold);
    canvas.set(0, 86, 0, sea_lantern);
    canvas.set(0, 87, 0, beacon);

    // 4 Sky-Garden Oak Trees framing the East/West citadel gardens cleanly away from chests & stairs
    for (idx, &(tx, tz)) in [(11i32, 4i32), (-11, 4), (11, -4), (-11, -4)]
        .iter()
        .enumerate()
    {
        ensure_column_foundation(&mut canvas, tx, mid_y, tz, grass, strata, 3);
        build_compact_oak_tree_at(&mut canvas, tx, mid_y + 1, tz, 1950 + idx as u32);
    }

    // 4. Stamp all 6 Mid Chests and guarantee cage/drop clearances!
    place_mid_chests(&mut canvas, desc, quartz);
    ensure_all_cage_clearances(&mut canvas);

    BuiltSkywarsArena {
        metadata: metadata_from_descriptor(desc),
        canvas,
    }
}

// ================================================================================================
// MAP 2: FROSTPEAK — 霜峰裂谷 / Frostpeak
// ================================================================================================

fn build_frostpeak() -> BuiltSkywarsArena {
    let desc = &MAP_DESCRIPTORS[1];
    let mut canvas = MapCanvas::new(biome::ICE_PLAINS);

    let snow_block = BlockState::new(block::SNOW_BLOCK, 0);
    let snow_layer = BlockState::new(block::SNOW_LAYER, 0);
    let packed_ice = BlockState::new(block::PACKED_ICE, 0);
    let stone = BlockState::new(block::STONE, 0);
    let diorite = BlockState::new(block::STONE, 3);
    let polished_diorite = BlockState::new(block::STONE, 4);
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let chiseled_brick = BlockState::new(block::STONE_BRICK, 3);
    let spruce_log = BlockState::new(block::LOG, 1);
    let spruce_planks = BlockState::new(block::PLANKS, 1);
    let spruce_slab = BlockState::new(block::WOODEN_SLAB, 1);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glass_lb = BlockState::new(block::STAINED_GLASS, 3);
    let glass_cyan = BlockState::new(block::STAINED_GLASS, 9);
    let light_blue_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 3);
    let bookshelf = BlockState::new(block::BOOKSHELF, 0);

    let strata = StrataPalette {
        sub_surface: diorite,
        deep_primary: stone,
        deep_secondary: cobble,
        accent: packed_ice,
        tip: Some(packed_ice),
    };

    let island_theme = SpawnIslandTheme {
        strata,
        deck_primary: snow_block,
        deck_accent: polished_diorite,
        deck_rim: stone_brick,
        pad_center: chiseled_brick,
        pad_cross: spruce_planks,
        cave_wall: stone_brick,
        cave_floor: polished_diorite,
        cave_light: sea_lantern,
        stair_block_id: block::SPRUCE_STAIRS,
        exit_guardrail: BlockState::new(block::SPRUCE_FENCE, 0),
        lantern_post: cobble_wall,
        lantern_light: sea_lantern,
        lantern_cap: spruce_slab,
    };

    // 1. Build 12 Snow/Ice/Spruce Crag Spawn Islands.
    for (idx, (_, _, frame)) in island_ring_frames().into_iter().enumerate() {
        let seed = 2200 + idx as u32 * 41;
        build_spawn_island_base(&mut canvas, &frame, seed, &island_theme);
        build_compact_spruce_tree(&mut canvas, &frame);
        // Sculpted ice crag crystal on the front-outer shoulder (f = 3, s = -3 — outside chests & drop!)
        let ic = frame.pos(3, 1, -3);
        ensure_column_foundation(&mut canvas, ic.x, SKYWARS_ISLAND_DECK_Y, ic.z, stone_brick, strata, 3);
        canvas.set(ic.x, ic.y, ic.z, packed_ice);
        canvas.set(ic.x, ic.y + 1, ic.z, packed_ice);
        canvas.set(ic.x, ic.y + 2, ic.z, glass_lb);
    }

    // 2. Build 4 Icy Semi-Mid Ridges at (±17, 65, ±17).
    for (idx, &(sx, sz)) in SEMI_MID_CENTERS.iter().enumerate() {
        sculpt_semi_mid_islet(&mut canvas, sx, sz, 2500 + idx as u32, strata, |dx, dz| {
            if dx == 0 && dz == 0 {
                polished_diorite
            } else if dx.abs() + dz.abs() == 1 {
                snow_block
            } else {
                stone_brick
            }
        });
        // Dramatic outer-diagonal glacial spire leaving BOTH cardinal bridge approaches open!
        let rx = sx + sx.signum();
        let rz = sz + sz.signum();
        canvas.set(rx, SKYWARS_ISLAND_DECK_Y + 1, rz, packed_ice);
        canvas.set(rx, SKYWARS_ISLAND_DECK_Y + 2, rz, sea_lantern);
        canvas.set(rx, SKYWARS_ISLAND_DECK_Y + 3, rz, packed_ice);
        canvas.set(rx, SKYWARS_ISLAND_DECK_Y + 4, rz, glass_lb);
    }

    // 3. Build Central Mid Island — Frozen Watchtower & Ice Arches (r = 14.5, deck y = 65).
    let mid_y = SKYWARS_ISLAND_DECK_Y;
    sculpt_round_island(&mut canvas, 0, mid_y, 0, 14.5, 14.5, 17, 2901, strata, |dx, dz, r| {
        let ax = dx.abs();
        let az = dz.abs();
        if r > 0.91 {
            stone_brick
        } else if ax <= 2 || az <= 2 {
            if (ax + az) % 3 == 0 {
                polished_diorite
            } else {
                stone_brick
            }
        } else if (ax - az).abs() <= 1 && r < 0.80 {
            if (ax + az) % 4 == 0 {
                light_blue_clay
            } else {
                polished_diorite
            }
        } else if coord_hash(dx, mid_y, dz, 2909).is_multiple_of(4) {
            diorite
        } else {
            snow_block
        }
    });

    // 4 Cardinal Frost Landing Piers to r = 15 + 4 Sweeping Packed-Ice Arches!
    for dir in [Direction::North, Direction::South, Direction::East, Direction::West] {
        let pf = LocalFrame::new(0, mid_y, 0, dir);
        for s in -2i32..=2 {
            let p = pf.pos(15, 0, s);
            ensure_column_foundation(
                &mut canvas,
                p.x,
                mid_y,
                p.z,
                if s == 0 { light_blue_clay } else { stone_brick },
                strata,
                3,
            );
        }
        // Sweeping Ice Arch leaping from f = 13 (s = ±3 pillars) inward to the Watchtower at f = 5!
        for &s in &[-3, 3] {
            let base_p = pf.pos(13, 0, s);
            ensure_column_foundation(&mut canvas, base_p.x, mid_y, base_p.z, stone_brick, strata, 3);
            for dy in 1i32..=5 {
                let mat = if dy == 1 {
                    stone_brick
                } else if dy == 3 {
                    sea_lantern
                } else {
                    packed_ice
                };
                pf.set(&mut canvas, 13, dy, s, mat);
            }
        }
        // High ice gateway lintel at f = 13, dy = 6..=7
        for s in -3i32..=3 {
            pf.set(&mut canvas, 13, 6, s, if s == 0 { sea_lantern } else { packed_ice });
            if s.abs() <= 2 {
                pf.set(&mut canvas, 13, 7, s, glass_lb);
            }
        }
        // 6-connected flying ice-arch spine curving smoothly from outer gateway (f=13, dy=7 => y=72)
        // straight into the Watchtower parapet (f=4, dy=15 => y=80)!
        let arch_steps = [
            (12i32, 8i32),
            (11, 9),
            (10, 10),
            (9, 11),
            (8, 12),
            (7, 13),
            (6, 14),
            (5, 15),
        ];
        for &(af, ady) in &arch_steps {
            pf.set(&mut canvas, af, ady - 1, 0, packed_ice);
            pf.set(&mut canvas, af, ady, 0, packed_ice);
            pf.set(
                &mut canvas,
                af,
                ady + 1,
                0,
                if af % 3 == 0 { sea_lantern } else { glass_cyan },
            );
        }
    }

    // 4 Diagonal Frost Alcoves holding the 4 outer Mid chests at (±8, 66, ±8)
    for &(cx, cz) in &[(8i32, 8i32), (-8, 8), (8, -8), (-8, -8)] {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                canvas.set(
                    cx + dx,
                    mid_y,
                    cz + dz,
                    if dx == 0 && dz == 0 {
                        light_blue_clay
                    } else {
                        stone_brick
                    },
                );
            }
        }
        let px = cx + cx.signum() * 2;
        let pz = cz + cz.signum() * 2;
        ensure_column_foundation(&mut canvas, px, mid_y, pz, stone_brick, strata, 3);
        build_stone_lantern(&mut canvas, px, mid_y + 1, pz, spruce_log, sea_lantern, spruce_slab);
    }

    // Central Frozen Watchtower:
    // Ground Hall (y = 66..=70, open North-South) + Watchtower Gallery at y = 71 (x, z ∈ -4..=4)
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            if dx.abs() == 4 && dz.abs() == 4 {
                for dy in 1i32..=5 {
                    canvas.set(
                        dx,
                        mid_y + dy,
                        dz,
                        if dy == 3 { sea_lantern } else { spruce_log },
                    );
                }
            }
            let gallery_mat = if dx == 0 && dz == 0 {
                chiseled_brick
            } else if dx.abs() == 4 || dz.abs() == 4 {
                spruce_log
            } else if dx.abs() == 2 && dz.abs() == 2 {
                sea_lantern
            } else {
                spruce_planks
            };
            canvas.set(dx, mid_y + 6, dz, gallery_mat);
        }
    }
    // Ground Hall: Enchanting Table (116) at (0, 66, 0) + 4 Bookshelf piers + recessed Sea Lanterns
    for &(lx, lz) in &[(3, 0), (-3, 0), (0, 3), (0, -3)] {
        canvas.set(lx, mid_y, lz, sea_lantern);
    }
    canvas.set(0, mid_y, 0, chiseled_brick);
    canvas.set(0, mid_y + 1, 0, BlockState::new(block::ENCHANTING_TABLE, 0));
    canvas.set(0, mid_y + 2, 0, BlockState::AIR);
    for &(bx, bz) in &[(2, 2), (-2, 2), (2, -2), (-2, -2)] {
        canvas.set(bx, mid_y + 1, bz, bookshelf);
        canvas.set(bx, mid_y + 2, bz, bookshelf);
        canvas.set(bx, mid_y + 3, bz, spruce_slab);
    }

    // Twin Grand Stone-Brick Staircases ascending East (x = +5..+10) & West (x = -10..-5) to y = 71!
    for dir in [Direction::East, Direction::West] {
        let sf = LocalFrame::new(0, mid_y, 0, dir);
        build_mid_staircase(&mut canvas, &sf, block::STONE_BRICK_STAIRS, stone_brick, chiseled_brick);
    }

    // Watchtower Gallery (y = 71): Anvil (145) at (0, 72, 0) & Upper Watchtower Crown (y = 72..=87)!
    canvas.set(0, mid_y + 7, 0, BlockState::new(block::ANVIL, 0));
    canvas.set(0, mid_y + 8, 0, BlockState::AIR);
    // 4 Corner Watchtower Timber-and-Stone Piers rising y = 72..=79
    for &(px, pz) in &[(4, 4), (-4, 4), (4, -4), (-4, -4)] {
        for y in 72i32..=79 {
            canvas.set(
                px,
                y,
                pz,
                if y == 75 {
                    sea_lantern
                } else if y % 2 == 0 {
                    spruce_log
                } else {
                    stone_brick
                },
            );
        }
    }
    // North/South gallery ice-glass parapets (leaving East/West staircases wide open!)
    for &z in &[-4, 4] {
        for x in -3i32..=3 {
            if x.abs() >= 2 {
                canvas.set(x, 72, z, glass_lb);
            }
        }
    }
    // Upper Watchtower Crenellated Battlement Deck at y = 80 (solid core inside y = 80..=82, zero dark cavity!)
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            let on_edge = dx.abs() == 4 || dz.abs() == 4;
            canvas.set(
                dx,
                80,
                dz,
                if on_edge {
                    if dx.abs() == 4 && dz.abs() == 4 {
                        spruce_log
                    } else if dx == 0 || dz == 0 {
                        sea_lantern
                    } else {
                        stone_brick
                    }
                } else {
                    spruce_planks
                },
            );
            if on_edge && (dx + dz).rem_euclid(2) == 0 {
                canvas.set(dx, 81, dz, stone_brick);
                canvas.set(dx, 82, dz, snow_layer);
            }
        }
    }
    // Frozen Spire Roof & Glacial Beacon Finial (y = 81..=87 <= 88!)
    build_stepped_dome(
        &mut canvas,
        0,
        81,
        0,
        &[3, 2, 2, 1],
        packed_ice,
        spruce_log,
        sea_lantern,
    );
    canvas.set(0, 85, 0, packed_ice);
    canvas.set(0, 86, 0, sea_lantern);
    canvas.set(0, 87, 0, glass_lb);

    // 4 Snow-Capped Alpine Spruce Pines framing the North/South Watchtower courts
    for &(tx, tz) in &[(4i32, 11i32), (-4, 11), (4, -11), (-4, -11)] {
        ensure_column_foundation(&mut canvas, tx, mid_y, tz, snow_block, strata, 3);
        build_compact_spruce_tree_at(&mut canvas, tx, mid_y + 1, tz);
    }

    // 4. Stamp all 6 Mid Chests and guarantee cage/drop clearances!
    place_mid_chests(&mut canvas, desc, stone_brick);
    ensure_all_cage_clearances(&mut canvas);

    BuiltSkywarsArena {
        metadata: metadata_from_descriptor(desc),
        canvas,
    }
}

// ================================================================================================
// MAP 3: SAKURA — 樱岚浮岛 / Sakura Isles
// ================================================================================================

fn build_sakura() -> BuiltSkywarsArena {
    let desc = &MAP_DESCRIPTORS[2];
    let mut canvas = MapCanvas::new(biome::FOREST);

    let grass = BlockState::new(block::GRASS, 0);
    let dirt = BlockState::new(block::DIRT, 0);
    let stone = BlockState::new(block::STONE, 0);
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let stone_brick = BlockState::new(block::STONE_BRICK, 0);
    let mossy_brick = BlockState::new(block::STONE_BRICK, 1);
    let chiseled_brick = BlockState::new(block::STONE_BRICK, 3);
    let dark_oak_log = BlockState::new(block::LOG2, 1);
    let dark_oak_planks = BlockState::new(block::PLANKS, 5);
    let dark_oak_slab = BlockState::new(block::WOODEN_SLAB, 5);
    let stone_brick_slab = BlockState::new(block::STONE_SLAB, 5);
    let cobble_wall = BlockState::new(block::COBBLESTONE_WALL, 0);
    let pink_wool = BlockState::new(block::WOOL, 6);
    let pink_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 6);
    let vermilion = BlockState::new(block::STAINED_HARDENED_CLAY, 14);
    let white_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 0);
    let pink_glass = BlockState::new(block::STAINED_GLASS, 6);
    let glowstone = BlockState::new(block::GLOWSTONE, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let dark_oak_fence = BlockState::new(block::DARK_OAK_FENCE, 0);
    let bookshelf = BlockState::new(block::BOOKSHELF, 0);
    let pink_tulip = BlockState::new(block::RED_FLOWER, 7);

    let strata = StrataPalette {
        sub_surface: dirt,
        deep_primary: stone,
        deep_secondary: cobble,
        accent: mossy_brick,
        tip: Some(pink_clay),
    };

    let island_theme = SpawnIslandTheme {
        strata,
        deck_primary: grass,
        deck_accent: pink_clay,
        deck_rim: stone_brick,
        pad_center: chiseled_brick,
        pad_cross: stone_brick,
        cave_wall: stone_brick,
        cave_floor: mossy_brick,
        cave_light: glowstone,
        stair_block_id: block::STONE_BRICK_STAIRS,
        exit_guardrail: dark_oak_fence,
        lantern_post: cobble_wall,
        lantern_light: glowstone,
        lantern_cap: stone_brick_slab,
    };

    // 1. Build 12 Cherry-Blossom Zen Garden Spawn Islands.
    for (idx, (_, _, frame)) in island_ring_frames().into_iter().enumerate() {
        let seed = 3300 + idx as u32 * 43;
        build_spawn_island_base(&mut canvas, &frame, seed, &island_theme);
        build_compact_sakura_tree(&mut canvas, &frame, seed ^ 0x5C);
        // Pink tulips strictly on exposed grass blocks outside paths/chests
        for &(f, s) in &[(3, -2), (3, 2), (-2, 4)] {
            if frame.get(&canvas, f, 0, s) == grass && frame.get(&canvas, f, 1, s).is_air() {
                frame.set(&mut canvas, f, 1, s, pink_tulip);
            }
        }
    }

    // 2. Build 4 Koi-Stone Stepping Islets at (±17, 65, ±17).
    for (idx, &(sx, sz)) in SEMI_MID_CENTERS.iter().enumerate() {
        sculpt_semi_mid_islet(&mut canvas, sx, sz, 3500 + idx as u32, strata, |dx, dz| {
            if dx == 0 && dz == 0 {
                chiseled_brick
            } else if dx.abs() + dz.abs() == 1 {
                stone_brick
            } else {
                grass
            }
        });
        // Twin symmetric 1×1 enclosed koi stone basins on the two off-axis side diagonals,
        // keeping BOTH cardinal bridge approach centerlines AND the Mid-ward diagonal 100% dry!
        for &(kx, kz) in &[
            (sx + sx.signum(), sz - sz.signum()),
            (sx - sx.signum(), sz + sz.signum()),
        ] {
            for (ox, oz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                ensure_column_foundation(
                    &mut canvas,
                    kx + ox,
                    SKYWARS_ISLAND_DECK_Y,
                    kz + oz,
                    stone_brick,
                    strata,
                    3,
                );
            }
            canvas.place_safe_water(kx, SKYWARS_ISLAND_DECK_Y, kz, mossy_brick);
        }
        // Stone garden lantern on the outer diagonal corner (off both cardinal approaches!)
        let lx = sx + sx.signum();
        let lz = sz + sz.signum();
        build_stone_lantern(&mut canvas, lx, SKYWARS_ISLAND_DECK_Y + 1, lz, cobble_wall, glowstone, stone_brick_slab);
    }

    // 3. Build Central Mid Island — Ornate Tiered Sakura Pagoda (r = 14.5, deck y = 65).
    let mid_y = SKYWARS_ISLAND_DECK_Y;
    sculpt_round_island(&mut canvas, 0, mid_y, 0, 14.5, 14.5, 16, 3901, strata, |dx, dz, r| {
        let ax = dx.abs();
        let az = dz.abs();
        if r > 0.91 {
            stone_brick
        } else if ax <= 1 || az <= 1 {
            if (ax + az) % 3 == 0 {
                chiseled_brick
            } else {
                stone_brick
            }
        } else if (ax - az).abs() <= 1 && r < 0.78 {
            if (ax + az) % 3 == 0 {
                pink_clay
            } else {
                stone_brick
            }
        } else if coord_hash(dx, mid_y, dz, 3907).is_multiple_of(5) {
            pink_wool
        } else {
            grass
        }
    });

    // 4 Cardinal Stone Piers to r = 15 + Iconic Vermilion Torii Gateways at f = 12!
    for dir in [Direction::North, Direction::South, Direction::East, Direction::West] {
        let pf = LocalFrame::new(0, mid_y, 0, dir);
        for s in -2i32..=2 {
            let p = pf.pos(15, 0, s);
            ensure_column_foundation(
                &mut canvas,
                p.x,
                mid_y,
                p.z,
                if s == 0 { chiseled_brick } else { stone_brick },
                strata,
                3,
            );
        }
        // Vermilion Torii Gate (pillars at s = ±2, open 3-wide x 4-tall passage)
        for &s in &[-2, 2] {
            pf.set(&mut canvas, 12, 1, s, stone_brick);
            for dy in 2i32..=5 {
                pf.set(&mut canvas, 12, dy, s, vermilion);
            }
        }
        for s in -3i32..=3 {
            pf.set(&mut canvas, 12, 5, s, vermilion);
            pf.set(&mut canvas, 12, 6, s, if s == 0 { glowstone } else { dark_oak_planks });
        }
        for &s in &[-3, 3] {
            pf.set(&mut canvas, 12, 7, s, dark_oak_slab);
        }
    }

    // 4 Diagonal Lantern Garden Plazas holding the 4 outer Mid chests at (±8, 66, ±8)
    for &(cx, cz) in &[(8i32, 8i32), (-8, 8), (8, -8), (-8, -8)] {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                canvas.set(
                    cx + dx,
                    mid_y,
                    cz + dz,
                    if dx == 0 && dz == 0 {
                        pink_clay
                    } else {
                        stone_brick
                    },
                );
            }
        }
        let px = cx + cx.signum() * 2;
        let pz = cz + cz.signum() * 2;
        ensure_column_foundation(&mut canvas, px, mid_y, pz, stone_brick, strata, 3);
        build_stone_lantern(&mut canvas, px, mid_y + 1, pz, cobble_wall, glowstone, stone_brick_slab);
    }

    // Ornate 3-Tier Central Sakura Pagoda (base plinth y = 66, r = 5; finial peaking at y = 86 <= 88!)
    // Raised stone-brick plinth at y = 66 (x, z ∈ -5..=5 with chamfered corners)
    for dx in -5i32..=5 {
        for dz in -5i32..=5 {
            if dx.abs() == 5 && dz.abs() == 5 {
                continue;
            }
            let mat = if dx.abs() == 5 || dz.abs() == 5 {
                stone_brick
            } else if (dx == 0 && dz == 0) || (dx.abs() == 1 && dz.abs() == 1) {
                glowstone
            } else if dx.abs() <= 1 || dz.abs() <= 1 {
                dark_oak_planks
            } else {
                white_clay
            };
            canvas.set(dx, mid_y + 1, dz, mat);
        }
    }
    // Step stairs onto the y = 66 pagoda plinth on all 4 cardinal sides (f = 6, s = -1..=1)
    for dir in [Direction::North, Direction::South, Direction::East, Direction::West] {
        let sf = LocalFrame::new(0, mid_y, 0, dir);
        for s in -1i32..=1 {
            sf.set_stair(&mut canvas, 6, 1, s, block::STONE_BRICK_STAIRS, LocalDir::Back, false);
        }
    }

    // Ground Pagoda Pavilion (y = 67..=70): 4 Vermilion & Dark-Oak Corner Pillars at (±4, ±4),
    // wide open 4-way sanctum!
    for &(px, pz) in &[(4, 4), (-4, 4), (4, -4), (-4, -4)] {
        for y in 67i32..=70 {
            canvas.set(px, y, pz, if y == 67 { stone_brick } else { vermilion });
        }
    }
    // Warm ceiling deck at y = 71 (solid core + recessed glowstone chandelier)
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            let mat = if (dx == 0 && dz == 0) || (dx.abs() == 3 && dz.abs() == 3) {
                glowstone
            } else if dx.abs() == 4 || dz.abs() == 4 {
                dark_oak_planks
            } else {
                vermilion
            };
            canvas.set(dx, 71, dz, mat);
        }
    }
    // Enchanting Table (116) at (-2, 67, 0) + Anvil (145) at (+2, 67, 0) + 4 corner Bookshelves
    canvas.set(-2, 67, 0, BlockState::new(block::ENCHANTING_TABLE, 0));
    canvas.set(-2, 68, 0, BlockState::AIR);
    canvas.set(2, 67, 0, BlockState::new(block::ANVIL, 0));
    canvas.set(2, 68, 0, BlockState::AIR);
    for &(bx, bz) in &[(-3, -2), (-3, 2), (3, -2), (3, 2)] {
        canvas.set(bx, 67, bz, bookshelf);
        canvas.set(bx, 68, bz, bookshelf);
        canvas.set(bx, 69, bz, dark_oak_slab);
    }

    // Tier 1 Upturned Eave Rim around y = 71 (half_r = 6 -> eave skirt with glowing corner lanterns!)
    for dx in -6i32..=6 {
        for dz in -6i32..=6 {
            let ax = dx.abs();
            let az = dz.abs();
            if ax < 5 && az < 5 {
                continue;
            }
            if ax == 6 && az == 6 {
                canvas.set(dx, 71, dz, dark_oak_planks);
                canvas.set(dx, 72, dz, pink_wool);
            } else if ax == 5 || az == 5 {
                canvas.set(dx, 71, dz, dark_oak_planks);
            } else if ax == 6 && az < 6 {
                canvas.set(
                    dx,
                    71,
                    dz,
                    BlockState::new(
                        block::DARK_OAK_STAIRS,
                        stair_meta(if dx > 0 { Direction::West } else { Direction::East }, false),
                    ),
                );
            } else if az == 6 && ax < 6 {
                canvas.set(
                    dx,
                    71,
                    dz,
                    BlockState::new(
                        block::DARK_OAK_STAIRS,
                        stair_meta(
                            if dz > 0 {
                                Direction::North
                            } else {
                                Direction::South
                            },
                            false,
                        ),
                    ),
                );
            }
        }
    }

    // Tier 2 Pagoda Story (y = 72..=75, solid-core radius 3, vermilion/white shoji facade + pink glass!)
    for y in 72i32..=75 {
        for dx in -3i32..=3 {
            for dz in -3i32..=3 {
                let on_edge = dx.abs() == 3 || dz.abs() == 3;
                let mat = if !on_edge {
                    dark_oak_planks
                } else if dx.abs() == 3 && dz.abs() == 3 {
                    dark_oak_log
                } else if y == 73 && (dx == 0 || dz == 0) {
                    glowstone
                } else if (y == 73 || y == 74) && (dx.abs() <= 1 || dz.abs() <= 1) {
                    pink_glass
                } else if y == 75 {
                    vermilion
                } else {
                    white_clay
                };
                canvas.set(dx, y, dz, mat);
            }
        }
    }
    // Tier 2 Upturned Eave Rim at y = 76 (half_r = 5)
    for dx in -5i32..=5 {
        for dz in -5i32..=5 {
            let ax = dx.abs();
            let az = dz.abs();
            if ax <= 3 && az <= 3 {
                canvas.set(dx, 76, dz, dark_oak_planks);
            } else if ax == 5 && az == 5 {
                canvas.set(dx, 76, dz, dark_oak_planks);
                canvas.set(dx, 77, dz, pink_wool);
            } else if ax == 4 || az == 4 {
                canvas.set(dx, 76, dz, dark_oak_planks);
            } else if ax == 5 {
                canvas.set(
                    dx,
                    76,
                    dz,
                    BlockState::new(
                        block::DARK_OAK_STAIRS,
                        stair_meta(if dx > 0 { Direction::West } else { Direction::East }, false),
                    ),
                );
            } else {
                canvas.set(
                    dx,
                    76,
                    dz,
                    BlockState::new(
                        block::DARK_OAK_STAIRS,
                        stair_meta(
                            if dz > 0 {
                                Direction::North
                            } else {
                                Direction::South
                            },
                            false,
                        ),
                    ),
                );
            }
        }
    }

    // Tier 3 Pagoda Story (y = 77..=79, solid-core radius 2) + Sweeping Curved Pagoda Roof (y = 80..=86)!
    for y in 77i32..=79 {
        for dx in -2i32..=2 {
            for dz in -2i32..=2 {
                let on_edge = dx.abs() == 2 || dz.abs() == 2;
                let mat = if !on_edge {
                    dark_oak_planks
                } else if dx.abs() == 2 && dz.abs() == 2 {
                    vermilion
                } else if y == 78 && (dx == 0 || dz == 0) {
                    glowstone
                } else {
                    white_clay
                };
                canvas.set(dx, y, dz, mat);
            }
        }
    }
    // Fill solid platform at y = 80 (r <= 2) and y = 81 (r <= 1) so pagoda roof cap & golden spire
    // connect 100% 6-connectedly with zero floating fragments or dark hollow cavities underneath!
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            canvas.set(dx, 80, dz, dark_oak_planks);
        }
    }
    build_pagoda_roof(
        &mut canvas,
        0,
        80,
        0,
        3,
        block::DARK_OAK_STAIRS,
        dark_oak_planks,
        dark_oak_slab,
        gold,
    );
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            canvas.set(dx, 81, dz, dark_oak_planks);
        }
    }
    // Ornamental golden pagoda spire peaking cleanly at y = 86 (<= 88!)
    canvas.set(0, 84, 0, gold);
    canvas.set(0, 85, 0, dark_oak_fence);
    canvas.set(0, 86, 0, glowstone);

    // 4 Ornate Cherry-Blossom Trees framing the Pagoda gardens in 4-fold rotational symmetry
    for (idx, &(tx, tz)) in [(11i32, 4i32), (-4, 11), (-11, -4), (4, -11)]
        .iter()
        .enumerate()
    {
        ensure_column_foundation(&mut canvas, tx, mid_y, tz, grass, strata, 3);
        build_compact_sakura_tree_at(&mut canvas, tx, mid_y + 1, tz, 3950 + idx as u32);
    }

    // 4. Stamp all 6 Mid Chests and guarantee cage/drop clearances!
    place_mid_chests(&mut canvas, desc, dark_oak_planks);
    ensure_all_cage_clearances(&mut canvas);

    BuiltSkywarsArena {
        metadata: metadata_from_descriptor(desc),
        canvas,
    }
}

// ================================================================================================
// MAP 4: OASIS — 赤沙天洲 / Sky Oasis
// ================================================================================================

fn build_oasis() -> BuiltSkywarsArena {
    let desc = &MAP_DESCRIPTORS[3];
    let mut canvas = MapCanvas::new(biome::DESERT);

    let sand = BlockState::new(block::SAND, 0);
    let sandstone = BlockState::new(block::SANDSTONE, 0);
    let chiseled_ss = BlockState::new(block::SANDSTONE, 1);
    let smooth_ss = BlockState::new(block::SANDSTONE, 2);
    let red_ss = BlockState::new(block::RED_SANDSTONE, 0);
    let chiseled_rss = BlockState::new(block::RED_SANDSTONE, 1);
    let smooth_rss = BlockState::new(block::RED_SANDSTONE, 2);
    let ss_slab = BlockState::new(block::STONE_SLAB, 1);
    let hard_clay = BlockState::new(block::HARDENED_CLAY, 0);
    let clay_orange = BlockState::new(block::STAINED_HARDENED_CLAY, 1);
    let clay_yellow = BlockState::new(block::STAINED_HARDENED_CLAY, 4);
    let clay_cyan = BlockState::new(block::STAINED_HARDENED_CLAY, 9);
    let clay_red = BlockState::new(block::STAINED_HARDENED_CLAY, 14);
    let glass_yellow = BlockState::new(block::STAINED_GLASS, 4);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);
    let glowstone = BlockState::new(block::GLOWSTONE, 0);
    let birch_fence = BlockState::new(block::BIRCH_FENCE, 0);
    let bookshelf = BlockState::new(block::BOOKSHELF, 0);

    let strata = StrataPalette {
        sub_surface: sandstone,
        deep_primary: red_ss,
        deep_secondary: hard_clay,
        accent: clay_orange,
        tip: Some(clay_red),
    };

    let island_theme = SpawnIslandTheme {
        strata,
        deck_primary: sandstone,
        deck_accent: sand,
        deck_rim: red_ss,
        pad_center: chiseled_ss,
        pad_cross: smooth_ss,
        cave_wall: smooth_ss,
        cave_floor: red_ss,
        cave_light: glowstone,
        stair_block_id: block::SANDSTONE_STAIRS,
        exit_guardrail: birch_fence,
        lantern_post: chiseled_rss,
        lantern_light: glowstone,
        lantern_cap: ss_slab,
    };

    // 1. Build 12 Sandstone & Red-Sandstone Palm-Tree Mesa Spawn Islands.
    for (idx, (_, _, frame)) in island_ring_frames().into_iter().enumerate() {
        let seed = 4400 + idx as u32 * 47;
        build_spawn_island_base(&mut canvas, &frame, seed, &island_theme);
        build_compact_palm_tree(&mut canvas, &frame);
        // Ensure zero sand blocks sit directly over the carved underground cave ceiling (keep solid sandstone!)
        for f in -2i32..=2 {
            for s in -2i32..=2 {
                if frame.get(&canvas, f, 0, s) == sand {
                    let below = frame.get(&canvas, f, -1, s).block_id();
                    if !block::is_solid(below) {
                        frame.set(&mut canvas, f, 0, s, sandstone);
                    }
                }
            }
        }
    }

    // 2. Build 4 Desert Arch Semi-Mid Islets at (±17, 65, ±17).
    for (idx, &(sx, sz)) in SEMI_MID_CENTERS.iter().enumerate() {
        sculpt_semi_mid_islet(&mut canvas, sx, sz, 4500 + idx as u32, strata, |dx, dz| {
            if dx == 0 && dz == 0 {
                chiseled_ss
            } else if dx.abs() + dz.abs() == 1 {
                smooth_ss
            } else {
                red_ss
            }
        });
        // Sculpted Desert Sun-Obelisk at the outer diagonal corner, leaving BOTH cardinal bridge
        // approach centerlines symmetric and 100% unobstructed!
        let ox = sx + sx.signum();
        let oz = sz + sz.signum();
        canvas.set(ox, SKYWARS_ISLAND_DECK_Y + 1, oz, chiseled_rss);
        canvas.set(ox, SKYWARS_ISLAND_DECK_Y + 2, oz, smooth_ss);
        canvas.set(ox, SKYWARS_ISLAND_DECK_Y + 3, oz, glowstone);
        canvas.set(ox, SKYWARS_ISLAND_DECK_Y + 4, oz, smooth_rss);
        canvas.set(ox, SKYWARS_ISLAND_DECK_Y + 5, oz, ss_slab);
    }

    // 3. Build Central Mid Island — Sunken Sandstone Temple & Oasis Pool (r = 14.5, rim y = 65, sunken pool y = 64).
    let rim_y = SKYWARS_ISLAND_DECK_Y;
    let pool_y = SKYWARS_ISLAND_DECK_Y - 1; // y = 64 sunken oasis basin!

    // Base sculpt at y = 65 (outer rim) with deep stratified canyon underside down to y = 49
    sculpt_round_island(&mut canvas, 0, rim_y, 0, 14.5, 14.5, 16, 4901, strata, |dx, dz, r| {
        let ax = dx.abs();
        let az = dz.abs();
        if r > 0.91 {
            red_ss
        } else if ax <= 2 || az <= 2 {
            if (ax + az) % 3 == 0 {
                chiseled_ss
            } else {
                smooth_ss
            }
        } else if coord_hash(dx, rim_y, dz, 4909).is_multiple_of(5) {
            clay_orange
        } else {
            sandstone
        }
    });

    // Carve the sunken basin interior (r <= 8.2): clear y = 65..=68 to AIR, set solid y = 64 temple floor,
    // and fill the 4 enclosed diagonal turquoise Oasis Pools strictly inside solid sandstone walls!
    for x in -9i32..=9 {
        for z in -9i32..=9 {
            let r = f64::from(x).hypot(f64::from(z));
            if r > 8.2 {
                continue;
            }
            // Clear sunken courtyard air above y = 64
            for y in rim_y..=(rim_y + 4) {
                canvas.set(x, y, z, BlockState::AIR);
            }
            // Solid floor under pool / dais at y = 63
            canvas.set(
                x,
                pool_y - 1,
                z,
                if (x + z).rem_euclid(4) == 0 {
                    glowstone
                } else {
                    clay_cyan
                },
            );

            let on_dais = x.abs() <= 4 && z.abs() <= 4;
            let on_bridge = x.abs() <= 1 || z.abs() <= 1;
            let in_pool = !on_dais && !on_bridge && r <= 7.5;
            if in_pool {
                canvas.set(x, pool_y, z, BlockState::new(block::WATER, 0));
            } else if on_dais {
                let dais_mat = if x == 0 && z == 0 {
                    gold
                } else if x.abs() == 4 || z.abs() == 4 {
                    smooth_rss
                } else if x == 0 || z == 0 {
                    smooth_ss
                } else if x.abs() == 2 && z.abs() == 2 {
                    glowstone
                } else {
                    clay_yellow
                };
                canvas.set(x, pool_y, z, dais_mat);
            } else {
                // Dry cardinal causeways and outer pool retaining curbs at y = 64
                canvas.set(
                    x,
                    pool_y,
                    z,
                    if (x + z).rem_euclid(2) == 0 {
                        smooth_ss
                    } else {
                        chiseled_ss
                    },
                );
            }
        }
    }

    // 4 Cardinal Sandstone Landing Piers to r = 15 + smooth stepped descents into the Sunken Oasis!
    for dir in [Direction::North, Direction::South, Direction::East, Direction::West] {
        let pf = LocalFrame::new(0, rim_y, 0, dir);
        for s in -2i32..=2 {
            let p = pf.pos(15, 0, s);
            ensure_column_foundation(
                &mut canvas,
                p.x,
                rim_y,
                p.z,
                if s == 0 { clay_cyan } else { smooth_ss },
                strata,
                3,
            );
        }
        // Smooth sandstone stair descent from y = 65 rim at f = 9 down to y = 64 sunken causeway at f = 8
        for s in -1i32..=1 {
            pf.set(&mut canvas, 9, -1, s, smooth_ss);
            pf.set_stair(&mut canvas, 9, 0, s, block::SANDSTONE_STAIRS, LocalDir::Forward, false);
            pf.set(&mut canvas, 9, 1, s, BlockState::AIR);
            pf.set(&mut canvas, 9, 2, s, BlockState::AIR);
        }
        // Sculpted Desert Portal Pylons framing each cardinal approach at f = 13, s = ±3
        for &s in &[-3, 3] {
            let bp = pf.pos(13, 0, s);
            ensure_column_foundation(&mut canvas, bp.x, rim_y, bp.z, red_ss, strata, 3);
            pf.set(&mut canvas, 13, 1, s, chiseled_rss);
            pf.set(&mut canvas, 13, 2, s, smooth_ss);
            pf.set(&mut canvas, 13, 3, s, gold);
            pf.set(&mut canvas, 13, 4, s, glowstone);
            pf.set(&mut canvas, 13, 5, s, ss_slab);
        }
    }

    // 4 Diagonal Sandstone Colonnade Alcoves (outer Mid chests at (±8, 66, ±8)) + 4 Golden Obelisks at (±10, 66..=76, ±10)!
    for &(cx, cz) in &[(8i32, 8i32), (-8, 8), (8, -8), (-8, -8)] {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                // Only touch outer rim (never overwrite water!)
                let wx = cx + dx;
                let wz = cz + dz;
                if f64::from(wx).hypot(f64::from(wz)) > 8.3 {
                    canvas.set(
                        wx,
                        rim_y,
                        wz,
                        if dx == 0 && dz == 0 {
                            clay_cyan
                        } else {
                            smooth_ss
                        },
                    );
                }
            }
        }
        let ox = cx + cx.signum() * 2; // ±10
        let oz = cz + cz.signum() * 2; // ±10
        ensure_column_foundation(&mut canvas, ox, rim_y, oz, red_ss, strata, 4);
        for dy in 1i32..=9 {
            let mat = match dy {
                1 | 2 => chiseled_rss,
                5 => clay_cyan,
                8 => gold,
                9 => glowstone,
                _ => smooth_ss,
            };
            canvas.set(ox, rim_y + dy, oz, mat);
        }
        canvas.set(ox, rim_y + 10, oz, glass_yellow);
    }

    // Central Sunken Sandstone Temple Canopy (dry dais y = 64, 4 corner columns at (±4, 65..=76, ±4),
    // ribbed terracotta & sandstone Sun-Dome y = 77..=86 <= 88!)
    // Enchanting Table (116) at (0, 65, -2), Anvil (145) at (0, 65, +2), Bookshelves flanking at (±2, 65, -2)
    canvas.set(0, pool_y + 1, -2, BlockState::new(block::ENCHANTING_TABLE, 0));
    canvas.set(0, pool_y + 2, -2, BlockState::AIR);
    canvas.set(0, pool_y + 1, 2, BlockState::new(block::ANVIL, 0));
    canvas.set(0, pool_y + 2, 2, BlockState::AIR);
    for &bx in &[-2i32, 2i32] {
        canvas.set(bx, pool_y + 1, -3, bookshelf);
        canvas.set(bx, pool_y + 2, -3, bookshelf);
        canvas.set(bx, pool_y + 3, -3, ss_slab);
    }
    for &(px, pz) in &[(4, 4), (-4, 4), (4, -4), (-4, -4)] {
        for y in (pool_y + 1)..=76 {
            let mat = match y {
                65 | 66 => chiseled_rss,
                70 | 74 => gold,
                72 => glowstone,
                _ => smooth_ss,
            };
            canvas.set(px, y, pz, mat);
        }
    }
    // Ornate temple entablature ring at y = 76..=77
    for dx in -4i32..=4 {
        for dz in -4i32..=4 {
            if dx.abs() == 4 || dz.abs() == 4 {
                canvas.set(
                    dx,
                    76,
                    dz,
                    if dx == 0 || dz == 0 {
                        glowstone
                    } else if dx.abs() == 4 && dz.abs() == 4 {
                        gold
                    } else {
                        smooth_rss
                    },
                );
                if (dx + dz).rem_euclid(2) == 0 {
                    canvas.set(dx, 77, dz, smooth_ss);
                }
            }
        }
    }
    // Stepped 6-connected Golden Sun-Temple Dome (y = 77..=83) + Spire Finial (y = 84..=86 <= 88!)
    build_stepped_dome(
        &mut canvas,
        0,
        77,
        0,
        &[4, 3, 3, 2, 1],
        clay_yellow,
        smooth_rss,
        gold,
    );
    canvas.set(0, 82, 0, gold);
    canvas.set(0, 83, 0, birch_fence);
    canvas.set(0, 84, 0, gold);
    canvas.set(0, 85, 0, glowstone);
    canvas.set(0, 86, 0, glass_yellow);

    // 4 Leaning Desert Oasis Palm Trees overlooking the sunken turquoise pools
    for &(tx, tz, lx, lz) in &[
        (11i32, 4i32, -1i32, 0i32),
        (-4, 11, 0, -1),
        (-11, -4, 1, 0),
        (4, -11, 0, 1),
    ] {
        ensure_column_foundation(&mut canvas, tx, rim_y, tz, sandstone, strata, 3);
        build_compact_palm_tree_at(&mut canvas, tx, rim_y + 1, tz, lx, lz);
    }

    // 4. Stamp all 6 Mid Chests and guarantee cage/drop clearances!
    place_mid_chests(&mut canvas, desc, smooth_ss);
    ensure_all_cage_clearances(&mut canvas);

    BuiltSkywarsArena {
        metadata: metadata_from_descriptor(desc),
        canvas,
    }
}

// ================================================================================================
// UNIT & ROUND-TRIP TESTS
// ================================================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_four_skywars_arenas_satisfy_every_invariant_and_are_distinct() {
        assert_eq!(SKYWARS_MAP_IDS, ["aether", "frostpeak", "sakura", "oasis"]);
        assert!(skywars_map_metadata("nonexistent").is_none());

        let mut palettes: Vec<HashSet<u16>> = Vec::with_capacity(4);
        for &map_id in &SKYWARS_MAP_IDS {
            let expected_meta = skywars_map_metadata(map_id).expect("known map metadata");
            assert_eq!(expected_meta.id, map_id);
            assert_eq!(expected_meta.spawns.len(), 12);
            assert_eq!(expected_meta.island_chests.len(), 36);
            assert_eq!(expected_meta.mid_chests.len(), 6);
            assert_eq!(expected_meta.spectator_spawn, (0.5, 92.0, 0.5, 0.0, 35.0));
            assert!((expected_meta.void_y - 32.0).abs() < f64::EPSILON);
            assert_eq!(expected_meta.min_build_y, 32);
            assert_eq!(expected_meta.max_build_y, 112);

            let built = build_skywars_arena_data(map_id).expect("build & validate");
            let report = verify_skywars_arena_invariants(&built).expect("verify invariants");

            assert_eq!(built.metadata, expected_meta);
            assert_eq!(report.island_components, 17);
            assert_eq!(report.total_ores, 36);
            assert_eq!(report.total_crafting_tables, 12);
            assert!(report.min_chest_light >= 10);
            assert!(report.min_landing_light >= 14);
            assert!(report.max_mid_y <= 88);
            assert!(
                report.unique_block_ids >= 14,
                "[{map_id}] expected rich material palette, got {}",
                report.unique_block_ids
            );

            palettes.push(built.canvas.unique_block_ids());
        }

        // Verify all 4 themes use genuinely distinct block palettes & signature theme blocks.
        for i in 0..palettes.len() {
            for j in (i + 1)..palettes.len() {
                assert_ne!(
                    palettes[i], palettes[j],
                    "SkyWars maps {} and {} must have distinct block palettes",
                    SKYWARS_MAP_IDS[i], SKYWARS_MAP_IDS[j]
                );
            }
        }
        assert!(palettes[0].contains(&block::QUARTZ_BLOCK));
        assert!(palettes[0].contains(&block::EMERALD_BLOCK));
        assert!(palettes[0].contains(&block::BEACON));
        assert!(palettes[1].contains(&block::SNOW_BLOCK));
        assert!(palettes[1].contains(&block::PACKED_ICE));
        assert!(palettes[1].contains(&block::SEA_LANTERN));
        assert!(palettes[2].contains(&block::STONE_BRICK));
        assert!(palettes[2].contains(&block::WOOL));
        assert!(palettes[2].contains(&block::STAINED_HARDENED_CLAY));
        assert!(palettes[2].contains(&block::WATER));
        assert!(palettes[3].contains(&block::SANDSTONE));
        assert!(palettes[3].contains(&block::RED_SANDSTONE));
        assert!(palettes[3].contains(&block::WATER));
        assert!(palettes[3].contains(&block::GOLD_BLOCK));
    }

    #[test]
    fn skywars_maps_have_balanced_void_gaps_and_mid_pacing() {
        for &map_id in &SKYWARS_MAP_IDS {
            let built = build_skywars_arena_data(map_id).unwrap();
            let report = verify_skywars_arena_invariants(&built).unwrap();

            // Collect 2D deck cells (y = 63..=66 solid blocks) into island components.
            let mut cells: HashSet<(i32, i32)> = HashSet::new();
            for (&pos, &st) in &built.canvas.blocks {
                if (63..=66).contains(&pos.y) && block::is_solid(st.block_id()) {
                    cells.insert((pos.x, pos.z));
                }
            }
            let mut comp_of: std::collections::HashMap<(i32, i32), usize> =
                std::collections::HashMap::new();
            let mut comps: Vec<Vec<(i32, i32)>> = Vec::new();
            for &start in &cells {
                if comp_of.contains_key(&start) {
                    continue;
                }
                let cid = comps.len();
                let mut q = VecDeque::new();
                let mut pts = Vec::new();
                comp_of.insert(start, cid);
                q.push_back(start);
                while let Some((x, z)) = q.pop_front() {
                    pts.push((x, z));
                    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        let nb = (x + dx, z + dz);
                        if cells.contains(&nb) && !comp_of.contains_key(&nb) {
                            comp_of.insert(nb, cid);
                            q.push_back(nb);
                        }
                    }
                }
                comps.push(pts);
            }
            let edge_dist = |a: usize, b: usize| -> f64 {
                let mut best_sq = i64::MAX;
                for &(ax, az) in &comps[a] {
                    for &(bx, bz) in &comps[b] {
                        let d2 = i64::from(ax - bx).pow(2) + i64::from(az - bz).pow(2);
                        if d2 < best_sq {
                            best_sq = d2;
                        }
                    }
                }
                (best_sq as f64).sqrt()
            };

            let mid_cid = comp_of[&(0, 0)];
            let spawn_cids: Vec<usize> = built
                .metadata
                .spawns
                .iter()
                .map(|&(sx, _, sz, _)| comp_of[&(sx.floor() as i32, sz.floor() as i32)])
                .collect();
            let semi_cids: Vec<usize> = SEMI_MID_CENTERS
                .iter()
                .map(|&(x, z)| comp_of[&(x, z)])
                .collect();

            let mut min_mid = f64::INFINITY;
            let mut max_mid = 0.0f64;
            let mut min_nb = f64::INFINITY;
            for (i, &sc) in spawn_cids.iter().enumerate() {
                let dm = edge_dist(sc, mid_cid);
                min_mid = min_mid.min(dm);
                max_mid = max_mid.max(dm);
                for (j, &oc) in spawn_cids.iter().enumerate() {
                    if i != j {
                        min_nb = min_nb.min(edge_dist(sc, oc));
                    }
                }
            }
            let mut min_semi_mid = f64::INFINITY;
            let mut max_semi_mid = 0.0f64;
            for &smc in &semi_cids {
                let d = edge_dist(smc, mid_cid);
                min_semi_mid = min_semi_mid.min(d);
                max_semi_mid = max_semi_mid.max(d);
            }

            eprintln!(
                "SkyWars {map_id:<10}: {:>2} ch | {:>5} blocks | {:>2} IDs | midY={:<2} | L(chest>={}, pad>={}) | Spawn->Mid {:.1}..{:.1} | Semi->Mid {:.1}..{:.1} | Nbr>={:.1}",
                report.chunk_count,
                report.total_blocks,
                report.unique_block_ids,
                report.max_mid_y,
                report.min_chest_light,
                report.min_landing_light,
                min_mid,
                max_mid,
                min_semi_mid,
                max_semi_mid,
                min_nb
            );

            assert!(
                (14.0..=17.5).contains(&min_mid) && (14.0..=17.5).contains(&max_mid),
                "[{map_id}] Spawn<->Mid gap {min_mid:.1}..{max_mid:.1} outside classic SkyWars range"
            );
            assert!(
                (7.0..=11.0).contains(&min_semi_mid) && (7.0..=11.0).contains(&max_semi_mid),
                "[{map_id}] Semi<->Mid gap {min_semi_mid:.1}..{max_semi_mid:.1} outside stepping-islet range"
            );
            assert!(
                (7.0..=10.0).contains(&min_nb),
                "[{map_id}] Neighbor Spawn gap {min_nb:.1} outside 7..=10"
            );
        }
    }

    #[test]
    fn skywars_maps_anvil_roundtrip_preserves_chests_spawns_and_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let all_meta = build_all_skywars_maps(dir.path()).unwrap();
        assert_eq!(all_meta.len(), 4);

        for meta in &all_meta {
            let world_dir = dir.path().join(meta.id);
            assert!(world_dir.join("region").is_dir());

            let ro_world = World::new_readonly(
                format!("ro_skywars_{}", meta.id),
                Arc::new(EmptyGenerator::new()),
                Some(AnvilStorage::new(&world_dir)),
                Difficulty::Normal,
                Dimension::Overworld,
            );
            ro_world.prewarm_existing_chunks().unwrap();

            // Verify every single indexed island + mid chest survived Anvil round-trip with AIR above!
            for &cpos in meta.island_chests.iter().chain(meta.mid_chests.iter()) {
                let st = ro_world.get_block(cpos);
                assert_eq!(
                    st.block_id(),
                    block::CHEST,
                    "[{}] chest missing on disk at {cpos:?}",
                    meta.id
                );
                assert!(
                    (2..=5).contains(&st.metadata()),
                    "[{}] invalid chest meta {} at {cpos:?}",
                    meta.id,
                    st.metadata()
                );
                assert!(
                    ro_world.get_block(BlockPos::new(cpos.x, cpos.y + 1, cpos.z)).is_air(),
                    "[{}] chest obstructed above on disk at {cpos:?}",
                    meta.id
                );
            }

            // Verify every spawn's drop shaft & cage clearance survived Anvil round-trip!
            for (i, &(sx, _, sz, _)) in meta.spawns.iter().enumerate() {
                let ix = sx.floor() as i32;
                let iz = sz.floor() as i32;
                assert!(
                    is_full_standable_solid(ro_world.get_block(BlockPos::new(ix, 65, iz)).block_id()),
                    "[{}] spawn[{i}] missing landing block on disk",
                    meta.id
                );
                for y in 66..=81 {
                    assert!(
                        ro_world.get_block(BlockPos::new(ix, y, iz)).is_air(),
                        "[{}] spawn[{i}] drop/cage obstructed at y={y} on disk",
                        meta.id
                    );
                }
            }
        }
    }
}
