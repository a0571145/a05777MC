//! 20 Hz Ender Pearl ballistic physics & safe AABB landing resolver, plus Primed TNT fuse physics
//! for `a05777mc-skywars`.

use crate::config::ArenaBoundsConfig;
use crate::kits::BLOCK_FIRE;
use crate::match_state::MatchId;
use a05777mc_plugin::ServerHandle;
use a05777mc_types::{BlockPos, BlockState, EntityId, Location};
use uuid::Uuid;

/// Minecraft 1.8.9 Spawn Object entity type ID for ThrownEnderpearl.
pub const OBJECT_TYPE_ENDER_PEARL: i8 = 65;
/// Minecraft 1.8.9 Spawn Object entity type ID for PrimedTNT.
pub const OBJECT_TYPE_PRIMED_TNT: i8 = 50;
/// Initial Ender Pearl launch speed (blocks/tick).
pub const PEARL_INITIAL_SPEED: f64 = 1.5;
/// Standing player eye height (blocks).
pub const EYE_HEIGHT_STANDING: f64 = 1.62;
/// Sneaking player eye height (blocks).
pub const EYE_HEIGHT_SNEAKING: f64 = 1.27;
/// Per-tick aerodynamic drag factor (vanilla `EntityThrowable`).
pub const PEARL_DRAG: f64 = 0.99;
/// Per-tick gravity acceleration (vanilla `EntityThrowable`).
pub const PEARL_GRAVITY: f64 = 0.03;
/// Maximum pearl lifetime in ticks before despawning automatically.
pub const PEARL_MAX_LIFETIME_TICKS: u32 = 160;
/// Particle ID for Ender Portal teleport burst (MC 1.8.9 `PORTAL = 24`).
pub const PARTICLE_PORTAL: i32 = 24;
/// Default TNT fuse duration in ticks (`60` ticks = 3 seconds).
pub const TNT_FUSE_TICKS: u32 = 60;
/// Player horizontal half-width used for AABB collision clearance checks (`0.3` + safety margin).
pub const PEARL_PLAYER_HALF_WIDTH: f64 = 0.305;
/// Horizontal push-out clearance from adjacent solid block faces.
pub const PEARL_WALL_CLEARANCE: f64 = 0.31;
/// Standing player height used for headroom clearance checks (`1.8` blocks).
pub const PEARL_PLAYER_HEIGHT: f64 = 1.8;

/// Active in-flight Ender Pearl inside a SkyWars arena world.
#[derive(Clone, Debug)]
pub struct ActiveSkywarsPearl {
    pub entity_id: EntityId,
    pub owner: Uuid,
    pub pos: Location,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub ticks_remaining: u32,
}

/// Deferred Ender Pearl landing event to be applied outside the engine state lock.
#[derive(Clone, Debug)]
pub struct PearlImpact {
    pub match_id: MatchId,
    pub owner: Uuid,
    pub world: String,
    pub landing: Location,
}

/// Active primed TNT entity inside a SkyWars arena world.
#[derive(Clone, Debug)]
pub struct ActiveSkywarsTnt {
    pub entity_id: EntityId,
    pub owner: Uuid,
    pub pos: Location,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub ticks_remaining: u32,
}

/// Deferred TNT detonation event to be executed outside the engine state lock.
#[derive(Clone, Debug)]
pub struct TntDetonation {
    pub match_id: MatchId,
    pub owner: Uuid,
    pub world: String,
    pub pos: Location,
}

/// Computes normalized 3D look direction `(dx, dy, dz)` from Minecraft yaw/pitch degrees.
pub fn look_vector(yaw_deg: f32, pitch_deg: f32) -> (f64, f64, f64) {
    let yaw = f64::from(yaw_deg).to_radians();
    let pitch = f64::from(pitch_deg).to_radians();
    let cos_pitch = pitch.cos();
    let dx = -yaw.sin() * cos_pitch;
    let dy = -pitch.sin();
    let dz = yaw.cos() * cos_pitch;
    (dx, dy, dz)
}

/// Returns `true` if `block_id` represents a solid block that impedes Ender Pearls and player AABBs.
pub const fn is_solid_pearl_block_id(block_id: u16) -> bool {
    !matches!(
        block_id,
        0          // AIR
            | 6    // SAPLING
            | 8    // FLOWING_WATER
            | 9    // WATER
            | 10   // FLOWING_LAVA
            | 11   // LAVA
            | 27   // GOLDEN_RAIL
            | 28   // DETECTOR_RAIL
            | 30   // WEB
            | 31   // TALLGRASS
            | 32   // DEADBUSH
            | 36   // PISTON_EXTENSION
            | 37   // YELLOW_FLOWER
            | 38   // RED_FLOWER
            | 39   // BROWN_MUSHROOM
            | 40   // RED_MUSHROOM
            | 50   // TORCH
            | BLOCK_FIRE // 51: FIRE
            | 55   // REDSTONE_WIRE
            | 59   // WHEAT
            | 63   // STANDING_SIGN
            | 66   // RAIL
            | 68   // WALL_SIGN
            | 69   // LEVER
            | 70   // STONE_PRESSURE_PLATE
            | 72   // WOODEN_PRESSURE_PLATE
            | 75   // UNLIT_REDSTONE_TORCH
            | 76   // REDSTONE_TORCH
            | 77   // STONE_BUTTON
            | 78   // SNOW_LAYER
            | 83   // REEDS
            | 90   // PORTAL
            | 104  // PUMPKIN_STEM
            | 105  // MELON_STEM
            | 106  // VINE
            | 115  // NETHER_WART
            | 119  // END_PORTAL
            | 131  // TRIPWIRE_HOOK
            | 132  // TRIPWIRE
            | 141  // CARROTS
            | 142  // POTATOES
            | 143  // WOODEN_BUTTON
            | 147  // LIGHT_WEIGHTED_PRESSURE_PLATE
            | 148  // HEAVY_WEIGHTED_PRESSURE_PLATE
            | 157  // ACTIVATOR_RAIL
            | 175  // DOUBLE_PLANT
            | 176  // STANDING_BANNER
            | 177  // WALL_BANNER
    )
}

/// Returns `true` if `state` blocks an Ender Pearl or obstructs a landing player's AABB.
pub const fn is_solid_pearl_block(state: BlockState) -> bool {
    !state.is_air() && is_solid_pearl_block_id(state.block_id())
}

const fn is_tall_fence_like(state: BlockState) -> bool {
    let id = state.block_id();
    let is_open_gate = matches!(id, 107 | 183..=187) && (state.metadata() & 0x04) != 0;
    if is_open_gate {
        return false;
    }
    matches!(id, 85 | 107 | 113 | 139 | 183..=192)
}

fn is_column_solid_in_y_range(
    world: &str,
    bx: i32,
    bz: i32,
    y: f64,
    min_by: i32,
    max_by: i32,
    server: &dyn ServerHandle,
) -> bool {
    for by in min_by..=max_by {
        if is_solid_pearl_block(server.get_block_in(world, BlockPos::new(bx, by, bz))) {
            return true;
        }
    }
    y < f64::from(min_by) + 0.5
        && is_tall_fence_like(server.get_block_in(world, BlockPos::new(bx, min_by - 1, bz)))
}

/// Returns `true` if the standing player AABB at `(x, y, z)` is completely clear of solid blocks.
pub fn is_player_aabb_clear(
    world: &str,
    x: f64,
    y: f64,
    z: f64,
    server: &dyn ServerHandle,
) -> bool {
    let min_bx = (x - PEARL_PLAYER_HALF_WIDTH).floor() as i32;
    let max_bx = (x + PEARL_PLAYER_HALF_WIDTH).floor() as i32;
    let min_by = y.floor() as i32;
    let max_by = (y + PEARL_PLAYER_HEIGHT).floor() as i32;
    let min_bz = (z - PEARL_PLAYER_HALF_WIDTH).floor() as i32;
    let max_bz = (z + PEARL_PLAYER_HALF_WIDTH).floor() as i32;

    for bz in min_bz..=max_bz {
        for bx in min_bx..=max_bx {
            if is_column_solid_in_y_range(world, bx, bz, y, min_by, max_by, server) {
                return false;
            }
        }
    }
    true
}

fn is_within_pearl_bounds(bounds: &ArenaBoundsConfig, x: f64, y: f64, z: f64) -> bool {
    let (cx, cy, cz) = bounds.clamp_pearl_landing(x, y, z);
    (cx - x).abs() <= 1e-9 && (cy - y).abs() <= 1e-9 && (cz - z).abs() <= 1e-9
}

fn nudge_horizontal_clear(
    world: &str,
    bounds: &ArenaBoundsConfig,
    start_x: f64,
    y: f64,
    start_z: f64,
    incoming_ref: (f64, f64),
    server: &dyn ServerHandle,
) -> Option<(f64, f64, f64)> {
    let (mut x, y, mut z) = bounds.clamp_pearl_landing(start_x, y, start_z);
    let min_by = y.floor() as i32;
    let max_by = (y + PEARL_PLAYER_HEIGHT).floor() as i32;

    for _ in 0..4 {
        let min_bx = (x - PEARL_PLAYER_HALF_WIDTH).floor() as i32;
        let max_bx = (x + PEARL_PLAYER_HALF_WIDTH).floor() as i32;
        let min_bz = (z - PEARL_PLAYER_HALF_WIDTH).floor() as i32;
        let max_bz = (z + PEARL_PLAYER_HALF_WIDTH).floor() as i32;

        let mut any_solid = false;
        let mut push_neg_x: Option<f64> = None;
        let mut push_pos_x: Option<f64> = None;
        let mut push_neg_z: Option<f64> = None;
        let mut push_pos_z: Option<f64> = None;

        for bz in min_bz..=max_bz {
            for bx in min_bx..=max_bx {
                if !is_column_solid_in_y_range(world, bx, bz, y, min_by, max_by, server) {
                    continue;
                }
                any_solid = true;

                let candidates = [
                    (true, false, f64::from(bx) - PEARL_WALL_CLEARANCE, bx - 1, bz),
                    (true, true, f64::from(bx + 1) + PEARL_WALL_CLEARANCE, bx + 1, bz),
                    (false, false, f64::from(bz) - PEARL_WALL_CLEARANCE, bx, bz - 1),
                    (false, true, f64::from(bz + 1) + PEARL_WALL_CLEARANCE, bx, bz + 1),
                ];

                let mut best: Option<(u8, f64, bool, bool, f64)> = None;
                for (is_x, is_pos, target, nbx, nbz) in candidates {
                    let crosses_through = if is_x {
                        if is_pos {
                            incoming_ref.0 < f64::from(bx)
                        } else {
                            incoming_ref.0 > f64::from(bx + 1)
                        }
                    } else if is_pos {
                        incoming_ref.1 < f64::from(bz)
                    } else {
                        incoming_ref.1 > f64::from(bz + 1)
                    };
                    if crosses_through {
                        continue;
                    }
                    let in_bounds = if is_x {
                        is_within_pearl_bounds(bounds, target, y, z)
                    } else {
                        is_within_pearl_bounds(bounds, x, y, target)
                    };
                    if !in_bounds {
                        continue;
                    }
                    let neighbor_clear =
                        !is_column_solid_in_y_range(world, nbx, nbz, y, min_by, max_by, server);
                    let tier = if neighbor_clear { 0u8 } else { 1u8 };
                    let dist = if is_x {
                        (target - x).abs()
                    } else {
                        (target - z).abs()
                    };
                    let is_better = match best {
                        None => true,
                        Some((best_tier, best_dist, _, _, _)) => {
                            tier < best_tier || (tier == best_tier && dist < best_dist)
                        }
                    };
                    if is_better {
                        best = Some((tier, dist, is_x, is_pos, target));
                    }
                }

                if let Some((_, _, is_x, is_pos, target)) = best {
                    if is_x {
                        if is_pos {
                            push_pos_x = Some(push_pos_x.map_or(target, |v| v.max(target)));
                        } else {
                            push_neg_x = Some(push_neg_x.map_or(target, |v| v.min(target)));
                        }
                    } else if is_pos {
                        push_pos_z = Some(push_pos_z.map_or(target, |v| v.max(target)));
                    } else {
                        push_neg_z = Some(push_neg_z.map_or(target, |v| v.min(target)));
                    }
                }
            }
        }

        if !any_solid {
            return Some((x, y, z));
        }

        let next_x = match (push_neg_x, push_pos_x) {
            (Some(neg), None) => neg,
            (None, Some(pos)) => pos,
            (Some(neg), Some(pos)) if pos <= neg => 0.5 * (pos + neg),
            _ => x,
        };
        let next_z = match (push_neg_z, push_pos_z) {
            (Some(neg), None) => neg,
            (None, Some(pos)) => pos,
            (Some(neg), Some(pos)) if pos <= neg => 0.5 * (pos + neg),
            _ => z,
        };

        let (clamped_x, _, clamped_z) = bounds.clamp_pearl_landing(next_x, y, next_z);
        if (clamped_x - x).abs() < 1e-6 && (clamped_z - z).abs() < 1e-6 {
            break;
        }
        x = clamped_x;
        z = clamped_z;
    }

    is_player_aabb_clear(world, x, y, z, server).then_some((x, y, z))
}

fn try_adjust_position(
    world: &str,
    bounds: &ArenaBoundsConfig,
    candidate: (f64, f64, f64),
    incoming_ref: (f64, f64),
    server: &dyn ServerHandle,
) -> Option<(f64, f64, f64)> {
    let (cx, cy, cz) = bounds.clamp_pearl_landing(candidate.0, candidate.1, candidate.2);
    if is_player_aabb_clear(world, cx, cy, cz, server) {
        return Some((cx, cy, cz));
    }

    let min_by = cy.floor() as i32;
    let max_by = (cy + PEARL_PLAYER_HEIGHT).floor() as i32;
    let center_bx = cx.floor() as i32;
    let center_bz = cz.floor() as i32;

    let center_feet_state = server.get_block_in(world, BlockPos::new(center_bx, min_by, center_bz));
    let center_feet_solid = is_solid_pearl_block(center_feet_state);
    let center_feet_fence = is_tall_fence_like(center_feet_state);
    let center_below_fence = cy < f64::from(min_by) + 0.5
        && is_tall_fence_like(
            server.get_block_in(world, BlockPos::new(center_bx, min_by - 1, center_bz)),
        );

    let mut lowest_center_ceiling: Option<i32> = None;
    for by in (min_by + 1)..=max_by {
        if is_solid_pearl_block(server.get_block_in(world, BlockPos::new(center_bx, by, center_bz)))
        {
            lowest_center_ceiling = Some(by);
            break;
        }
    }

    let mut y_candidates = [0.0_f64; 8];
    let mut y_len = 0usize;
    let mut push_y = |raw_y: f64| {
        let (_, clamped_y, _) = bounds.clamp_pearl_landing(cx, raw_y, cz);
        if y_len < y_candidates.len()
            && !y_candidates[..y_len]
                .iter()
                .any(|&existing| (existing - clamped_y).abs() < 1e-4)
        {
            y_candidates[y_len] = clamped_y;
            y_len += 1;
        }
    };

    if let Some(ceil_y) = lowest_center_ceiling {
        if !center_feet_solid {
            push_y(f64::from(ceil_y) - PEARL_PLAYER_HEIGHT - 0.05);
            push_y(f64::from(ceil_y - 2));
        }
    }
    if center_below_fence {
        push_y(f64::from(min_by) + 0.5);
    }
    if center_feet_fence {
        push_y(f64::from(min_by + 1) + 0.5);
    }
    if center_feet_solid {
        push_y(f64::from(min_by + 1));
    }
    push_y(cy);
    push_y(cy - 1.0);
    push_y(f64::from(min_by + 1));

    for &ty in &y_candidates[..y_len] {
        if let Some(safe) = nudge_horizontal_clear(world, bounds, cx, ty, cz, incoming_ref, server)
        {
            return Some(safe);
        }
    }
    None
}

fn has_clear_point_path(
    world: &str,
    a: (f64, f64, f64),
    b: (f64, f64, f64),
    server: &dyn ServerHandle,
) -> bool {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let dz = b.2 - a.2;
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    let steps = ((dist / 0.25).ceil() as usize).max(1);
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        let px = a.0 + dx * t;
        let py = a.1 + dy * t;
        let pz = a.2 + dz * t;
        let bp = BlockPos::new(px.floor() as i32, py.floor() as i32, pz.floor() as i32);
        if is_solid_pearl_block(server.get_block_in(world, bp)) {
            return false;
        }
    }
    true
}

/// Resolves a guaranteed-clear standing AABB landing coordinate for a SkyWars Ender Pearl.
///
/// Returns `None` if no valid clear 2-block-tall standing AABB exists (cancelling the teleport
/// cleanly rather than placing the player's head or corners inside solid blocks).
pub fn resolve_safe_pearl_landing(
    world: &str,
    bounds: &ArenaBoundsConfig,
    raw: (f64, f64, f64),
    last_air: (f64, f64, f64),
    prev: (f64, f64, f64),
    fallback_owner: Option<(f64, f64, f64)>,
    server: &dyn ServerHandle,
) -> Option<(f64, f64, f64)> {
    if let Some(safe) = try_adjust_position(world, bounds, raw, (last_air.0, last_air.2), server) {
        return Some(safe);
    }

    for frac in [0.0, 0.25, 0.5, 0.75, 1.0] {
        let tx = last_air.0 + (prev.0 - last_air.0) * frac;
        let ty = last_air.1 + (prev.1 - last_air.1) * frac;
        let tz = last_air.2 + (prev.2 - last_air.2) * frac;
        if let Some(safe) =
            try_adjust_position(world, bounds, (tx, ty, tz), (prev.0, prev.2), server)
        {
            return Some(safe);
        }
    }

    let (anchor_x, anchor_y, anchor_z) =
        bounds.clamp_pearl_landing(last_air.0, last_air.1, last_air.2);
    let base_bx = anchor_x.floor() as i32;
    let base_by = anchor_y.floor() as i32;
    let base_bz = anchor_z.floor() as i32;

    let mut best_local: Option<(f64, (f64, f64, f64))> = None;
    for dy in [0, -1, 1, -2, 2] {
        for dz in -2..=2 {
            for dx in -2..=2 {
                let (cx, cy, cz) = bounds.clamp_pearl_landing(
                    f64::from(base_bx + dx) + 0.5,
                    f64::from(base_by + dy),
                    f64::from(base_bz + dz) + 0.5,
                );
                if !is_player_aabb_clear(world, cx, cy, cz, server) {
                    continue;
                }
                let path_target_y = last_air.1.clamp(cy + 0.15, cy + PEARL_PLAYER_HEIGHT - 0.15);
                if !has_clear_point_path(world, last_air, (cx, path_target_y, cz), server) {
                    continue;
                }
                let d2 =
                    (cx - anchor_x).powi(2) + (cy - anchor_y).powi(2) + (cz - anchor_z).powi(2);
                if best_local.is_none_or(|(best_d2, _)| d2 < best_d2) {
                    best_local = Some((d2, (cx, cy, cz)));
                }
            }
        }
    }
    if let Some((_, safe)) = best_local {
        return Some(safe);
    }

    if let Some((ox, oy, oz)) = fallback_owner {
        // Try both the owner's exact Y and `oy.ceil()` so standing on partial-height blocks
        // (slabs, stairs, chests, carpets) cleanly resolves to the clear space directly above.
        for candidate_y in [oy, oy.ceil()] {
            let (cx, cy, cz) = bounds.clamp_pearl_landing(ox, candidate_y, oz);
            if is_player_aabb_clear(world, cx, cy, cz, server) {
                return Some((cx, cy, cz));
            }
        }
    }

    None
}

/// Returns `true` if `(x, y, z)` intersects a player's `0.6 × 1.8 × 0.6` AABB expanded by `expand`.
pub fn point_hits_player_aabb(
    x: f64,
    y: f64,
    z: f64,
    player_loc: &Location,
    expand: f64,
) -> bool {
    x >= player_loc.x - 0.3 - expand
        && x <= player_loc.x + 0.3 + expand
        && y >= player_loc.y - expand
        && y <= player_loc.y + 1.8 + expand
        && z >= player_loc.z - 0.3 - expand
        && z <= player_loc.z + 0.3 + expand
}

/// Spawns a new flying Ender Pearl entity from `owner`'s eye position along their look vector.
pub fn spawn_skywars_pearl(
    world: &str,
    owner: Uuid,
    player_loc: Location,
    shooter_entity_id: EntityId,
    server: &dyn ServerHandle,
) -> ActiveSkywarsPearl {
    let eye_offset = if server.is_player_sneaking(owner) {
        EYE_HEIGHT_SNEAKING
    } else {
        EYE_HEIGHT_STANDING
    };
    let eye_pos = Location::new(
        player_loc.x,
        player_loc.y + eye_offset,
        player_loc.z,
        player_loc.yaw,
        player_loc.pitch,
        false,
    );
    let (dx, dy, dz) = look_vector(player_loc.yaw, player_loc.pitch);
    let vx = dx * PEARL_INITIAL_SPEED;
    let vy = dy * PEARL_INITIAL_SPEED;
    let vz = dz * PEARL_INITIAL_SPEED;

    let entity_id = server.spawn_object(
        world,
        OBJECT_TYPE_ENDER_PEARL,
        eye_pos,
        (vx, vy, vz),
        shooter_entity_id.0,
    );
    server.play_sound_world(world, "random.bow", eye_pos, 0.5, 0.4);

    ActiveSkywarsPearl {
        entity_id,
        owner,
        pos: eye_pos,
        vx,
        vy,
        vz,
        ticks_remaining: PEARL_MAX_LIFETIME_TICKS,
    }
}

/// Advances all in-flight pearls for a SkyWars match by 1 tick (20 Hz).
///
/// Pearls that fly outside the playable horizontal bounds or into the void despawn cleanly
/// without teleporting the player into the void.
pub fn tick_match_pearls(
    match_id: MatchId,
    world: &str,
    bounds: &ArenaBoundsConfig,
    pearls: &mut Vec<ActiveSkywarsPearl>,
    alive_players: &[(Uuid, Location)],
    server: &dyn ServerHandle,
) -> Vec<PearlImpact> {
    let active = std::mem::take(pearls);
    let mut remaining = Vec::with_capacity(active.len());
    let mut impacts = Vec::new();

    for mut pearl in active {
        let Some((_, owner_loc)) = alive_players.iter().find(|(u, _)| *u == pearl.owner) else {
            if pearl.entity_id.0 != 0 {
                server.despawn_entity(world, pearl.entity_id);
            }
            continue;
        };

        let prev = pearl.pos;
        let seg_len = (pearl.vx * pearl.vx + pearl.vy * pearl.vy + pearl.vz * pearl.vz).sqrt();
        let steps = ((seg_len / 0.25).ceil() as usize).max(1);

        let mut raw_landing: Option<(f64, f64, f64)> = None;
        let mut exited_bounds = false;
        let mut last_air = prev;

        for step in 1..=steps {
            let frac = step as f64 / steps as f64;
            let sx = prev.x + pearl.vx * frac;
            let sy = prev.y + pearl.vy * frac;
            let sz = prev.z + pearl.vz * frac;

            // 1. Out-of-bounds / void despawn
            if bounds.is_outside_pearl_wall(sx, sy, sz) || sy > f64::from(bounds.max_y) + 24.0 {
                exited_bounds = true;
                break;
            }

            // 2. Alive opponent AABB collision
            if let Some((_, target_loc)) = alive_players
                .iter()
                .find(|(pid, loc)| *pid != pearl.owner && point_hits_player_aabb(sx, sy, sz, loc, 0.25))
            {
                raw_landing = Some((target_loc.x, target_loc.y, target_loc.z));
                break;
            }

            // 3. Solid block collision
            let bp = BlockPos::new(sx.floor() as i32, sy.floor() as i32, sz.floor() as i32);
            let state = server.get_block_in(world, bp);
            if is_solid_pearl_block(state) {
                let rx = last_air.x - (f64::from(bp.x) + 0.5);
                let ry = last_air.y - (f64::from(bp.y) + 0.5);
                let rz = last_air.z - (f64::from(bp.z) + 0.5);
                let (nx, ny, nz) = if ry.abs() >= rx.abs() && ry.abs() >= rz.abs() {
                    (0.0, if ry >= 0.0 { 1.0 } else { -1.0 }, 0.0)
                } else if rx.abs() >= rz.abs() {
                    (if rx >= 0.0 { 1.0 } else { -1.0 }, 0.0, 0.0)
                } else {
                    (0.0, 0.0, if rz >= 0.0 { 1.0 } else { -1.0 })
                };

                let mut lx = last_air.x;
                let mut ly = last_air.y;
                let mut lz = last_air.z;
                if ny > 0.5 {
                    lx = sx;
                    lz = sz;
                    if is_tall_fence_like(state) {
                        ly = f64::from(bp.y) + 1.5;
                    } else {
                        ly = f64::from(bp.y + 1);
                    }
                } else if ny < -0.5 {
                    ly = f64::from(bp.y) - PEARL_PLAYER_HEIGHT - 0.05;
                } else {
                    if nx > 0.5 {
                        lx = lx.max(f64::from(bp.x + 1) + PEARL_WALL_CLEARANCE);
                    } else if nx < -0.5 {
                        lx = lx.min(f64::from(bp.x) - PEARL_WALL_CLEARANCE);
                    }
                    if nz > 0.5 {
                        lz = lz.max(f64::from(bp.z + 1) + PEARL_WALL_CLEARANCE);
                    } else if nz < -0.5 {
                        lz = lz.min(f64::from(bp.z) - PEARL_WALL_CLEARANCE);
                    }
                }
                raw_landing = Some((lx, ly, lz));
                break;
            }

            last_air = Location::new(sx, sy, sz, prev.yaw, prev.pitch, false);
        }

        if exited_bounds {
            if pearl.entity_id.0 != 0 {
                server.despawn_entity(world, pearl.entity_id);
            }
            continue;
        }

        if let Some(raw) = raw_landing {
            if pearl.entity_id.0 != 0 {
                server.despawn_entity(world, pearl.entity_id);
            }
            let Some((lx, ly, lz)) = resolve_safe_pearl_landing(
                world,
                bounds,
                raw,
                (last_air.x, last_air.y, last_air.z),
                (prev.x, prev.y, prev.z),
                Some((owner_loc.x, owner_loc.y, owner_loc.z)),
                server,
            ) else {
                continue;
            };

            let (yaw, pitch) = server
                .get_player(pearl.owner)
                .map(|s| (s.location.yaw, s.location.pitch))
                .unwrap_or((prev.yaw, prev.pitch));

            impacts.push(PearlImpact {
                match_id,
                owner: pearl.owner,
                world: world.to_string(),
                landing: Location::new(lx, ly, lz, yaw, pitch, false),
            });
            continue;
        }

        pearl.pos = Location::new(
            prev.x + pearl.vx,
            prev.y + pearl.vy,
            prev.z + pearl.vz,
            prev.yaw,
            prev.pitch,
            false,
        );
        pearl.vx *= PEARL_DRAG;
        pearl.vy = pearl.vy * PEARL_DRAG - PEARL_GRAVITY;
        pearl.vz *= PEARL_DRAG;
        pearl.ticks_remaining = pearl.ticks_remaining.saturating_sub(1);

        if pearl.ticks_remaining == 0 {
            if pearl.entity_id.0 != 0 {
                server.despawn_entity(world, pearl.entity_id);
            }
            continue;
        }

        if pearl.entity_id.0 != 0 {
            server.move_entity(
                world,
                pearl.entity_id,
                pearl.pos,
                Some((pearl.vx, pearl.vy, pearl.vz)),
            );
        }
        remaining.push(pearl);
    }

    *pearls = remaining;
    impacts
}

/// Despawns all pearls belonging to `owner` (or all pearls when `owner` is `None`).
pub fn despawn_pearls(
    world: &str,
    pearls: &mut Vec<ActiveSkywarsPearl>,
    owner: Option<Uuid>,
    server: &dyn ServerHandle,
) {
    pearls.retain(|p| {
        let remove = owner.is_none_or(|u| p.owner == u);
        if remove && p.entity_id.0 != 0 {
            server.despawn_entity(world, p.entity_id);
        }
        !remove
    });
}

/// Spawns a primed TNT object at block position `pos` with a 60-tick fuse.
pub fn spawn_skywars_tnt(
    world: &str,
    owner: Uuid,
    pos: BlockPos,
    server: &dyn ServerHandle,
) -> ActiveSkywarsTnt {
    let loc = Location::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.1,
        f64::from(pos.z) + 0.5,
        0.0,
        0.0,
        false,
    );
    let vel = (0.0, 0.2, 0.0);
    let entity_id = server.spawn_object(world, OBJECT_TYPE_PRIMED_TNT, loc, vel, 0);
    server.play_sound_world(world, "game.tnt.primed", loc, 1.0, 1.0);
    ActiveSkywarsTnt {
        entity_id,
        owner,
        pos: loc,
        vx: vel.0,
        vy: vel.1,
        vz: vel.2,
        ticks_remaining: TNT_FUSE_TICKS,
    }
}

/// Advances all primed TNT entities in a match by 1 tick, returning detonations to execute.
pub fn tick_match_tnts(
    match_id: MatchId,
    world: &str,
    tnts: &mut Vec<ActiveSkywarsTnt>,
    server: &dyn ServerHandle,
) -> Vec<TntDetonation> {
    let active = std::mem::take(tnts);
    let mut remaining = Vec::with_capacity(active.len());
    let mut detonations = Vec::new();

    for mut tnt in active {
        tnt.vy -= 0.04;
        let next_y = tnt.pos.y + tnt.vy;
        let below = BlockPos::new(
            tnt.pos.x.floor() as i32,
            next_y.floor() as i32,
            tnt.pos.z.floor() as i32,
        );
        if is_solid_pearl_block(server.get_block_in(world, below)) {
            tnt.pos.y = f64::from(below.y + 1);
            tnt.vy = 0.0;
            tnt.vx *= 0.7;
            tnt.vz *= 0.7;
        } else {
            tnt.pos.x += tnt.vx;
            tnt.pos.y = next_y;
            tnt.pos.z += tnt.vz;
            tnt.vx *= 0.98;
            tnt.vy *= 0.98;
            tnt.vz *= 0.98;
        }

        tnt.ticks_remaining = tnt.ticks_remaining.saturating_sub(1);
        if tnt.ticks_remaining == 0 {
            if tnt.entity_id.0 != 0 {
                server.despawn_entity(world, tnt.entity_id);
            }
            detonations.push(TntDetonation {
                match_id,
                owner: tnt.owner,
                world: world.to_string(),
                pos: tnt.pos,
            });
        } else {
            if tnt.entity_id.0 != 0 {
                server.move_entity(
                    world,
                    tnt.entity_id,
                    tnt.pos,
                    Some((tnt.vx, tnt.vy, tnt.vz)),
                );
            }
            remaining.push(tnt);
        }
    }

    *tnts = remaining;
    detonations
}

/// Despawns all tracked primed TNT entities in `world`.
pub fn despawn_tnts(world: &str, tnts: &mut Vec<ActiveSkywarsTnt>, server: &dyn ServerHandle) {
    for tnt in tnts.drain(..) {
        if tnt.entity_id.0 != 0 {
            server.despawn_entity(world, tnt.entity_id);
        }
    }
}
