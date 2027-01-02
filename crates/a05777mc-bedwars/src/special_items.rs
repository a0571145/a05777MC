//! Special tactical items engine: flying Fireballs with deflection & ray-occluded explosions,
//! Primed TNT physics, flying Ender Pearls, Bridge Eggs, progressive Pop-Up Towers,
//! Bedbugs, Dream Defenders, Sudden Death Dragons, Sponge, Water, Invisibility, Magic Milk,
//! and Golden Apple.

use a05777mc_bedwars_api::{
    BedwarsSpecialItemUseEvent, SpecialItemHandler, SpecialItemKind, TeamColor,
};
use a05777mc_plugin::{DamageCause, EventBus, ServerHandle};
use a05777mc_types::{BlockPos, BlockState, EntityId, ItemStack, Location};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use uuid::Uuid;

/// Tracks original blocks and player-placed blocks in an arena for O(changes) rollback.
#[derive(Default, Debug)]
pub struct ArenaBlockTracker {
    original_blocks: HashMap<BlockPos, BlockState>,
    player_placed: HashSet<BlockPos>,
}

impl ArenaBlockTracker {
    /// Creates an empty [`ArenaBlockTracker`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Records an upcoming modification at `pos` while preserving its initial `original_state`.
    pub fn record_change(&mut self, pos: BlockPos, original_state: BlockState, by_player: bool) {
        self.original_blocks.entry(pos).or_insert(original_state);
        if by_player {
            self.player_placed.insert(pos);
        } else {
            self.player_placed.remove(&pos);
        }
    }

    /// Marks `pos` as removed (e.g., player-placed block broken).
    pub fn record_break(&mut self, pos: BlockPos, original_state: BlockState) {
        self.original_blocks.entry(pos).or_insert(original_state);
        self.player_placed.remove(&pos);
    }

    /// Returns `true` if `pos` was placed by a player (or bridge egg / pop-up tower) during the match.
    pub fn is_player_placed(&self, pos: BlockPos) -> bool {
        self.player_placed.contains(&pos)
    }

    /// Restores every modified block in `world` back to its initial pre-match state.
    /// Returns the number of restored blocks.
    pub fn rollback(&mut self, world: &str, server: &dyn ServerHandle) -> usize {
        let restored = if self.original_blocks.is_empty() {
            self.player_placed.clear();
            0
        } else {
            let batch: Vec<(BlockPos, BlockState)> = self.original_blocks.drain().collect();
            self.player_placed.clear();
            server.set_blocks_batch(world, &batch)
        };
        if self.original_blocks.capacity() > 256 {
            self.original_blocks.shrink_to(0);
        }
        if self.player_placed.capacity() > 256 {
            self.player_placed.shrink_to(0);
        }
        restored
    }

    /// Clears and releases all backing memory (used when unloading idle arenas).
    pub fn shrink_to_zero(&mut self) {
        self.original_blocks.clear();
        self.original_blocks.shrink_to(0);
        self.player_placed.clear();
        self.player_placed.shrink_to(0);
    }

    /// Returns how many unique block coordinates have been modified in this match.
    pub fn modified_count(&self) -> usize {
        self.original_blocks.len()
    }
}

/// Explosion source profile controlling blast radius, block resistance, knockback, and damage.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ExplosionKind {
    Fireball,
    Tnt,
}

/// Returns `true` if `state` universally resists TNT and Fireball explosions and occludes blast rays.
pub const fn is_blast_proof(state: BlockState) -> bool {
    matches!(state.block_id(), 7 | 8 | 9 | 10 | 11 | 20 | 26 | 49 | 95)
}

/// Returns `true` if `state` completely blocks explosion rays for `kind`.
pub const fn is_explosion_occluder(state: BlockState, kind: ExplosionKind) -> bool {
    if is_blast_proof(state) {
        return true;
    }
    matches!(kind, ExplosionKind::Fireball) && matches!(state.block_id(), 121 | 159 | 172)
}

/// Returns ray energy subtracted when stepping through a non-occluding block.
pub const fn block_blast_absorption(
    state: BlockState,
    kind: ExplosionKind,
    player_placed: bool,
) -> f64 {
    match state.block_id() {
        35 | 65 | 19 | 18 | 161 => 0.25, // Wool, Ladder, Sponge, Leaves
        5 => 0.45,                       // Wood Planks
        159 | 172 => 0.75,               // Terracotta / Hardened Clay (TNT only)
        121 => 0.95,                     // Endstone (TNT only)
        _ => match (kind, player_placed) {
            (_, true) => 0.60,
            (ExplosionKind::Fireball, false) => 1.50,
            (ExplosionKind::Tnt, false) => 1.40,
        },
    }
}

/// Returns `true` if `state` is solid for projectile / physics collisions (non-air and non-liquid).
pub const fn is_solid_collision(state: BlockState) -> bool {
    !state.is_air() && !matches!(state.block_id(), 8..=11)
}

/// Returns `true` if `pos` (`[x, x+1] × [y, y+1] × [z, z+1]`) overlaps a player's `0.6 × 1.8 × 0.6` AABB.
pub fn block_overlaps_player(pos: BlockPos, player_loc: &Location) -> bool {
    let bx0 = f64::from(pos.x);
    let by0 = f64::from(pos.y);
    let bz0 = f64::from(pos.z);
    player_loc.x + 0.3 > bx0
        && player_loc.x - 0.3 < bx0 + 1.0
        && player_loc.y + 1.8 > by0
        && player_loc.y < by0 + 1.0
        && player_loc.z + 0.3 > bz0
        && player_loc.z - 0.3 < bz0 + 1.0
}

/// Returns `true` if `pos` overlaps any player location in `player_locs`.
pub fn block_overlaps_any_player(pos: BlockPos, player_locs: &[Location]) -> bool {
    player_locs.iter().any(|loc| block_overlaps_player(pos, loc))
}

/// Returns `true` if `(x, y, z)` lies inside a player's AABB expanded by `expand` blocks on all sides.
pub fn point_in_expanded_player_aabb(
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

/// Active flying BedWars Fireball projectile (straight-line, deflectable by punching).
#[derive(Clone, Debug)]
pub struct ActiveFireball {
    pub entity_id: EntityId,
    pub owner: Uuid,
    pub owner_team: TeamColor,
    pub pos: Location,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub ticks_remaining: u32,
    pub age_ticks: u32,
}

/// Active primed TNT entity with gravity, drag, block collision settling, and fuse timer.
#[derive(Clone, Debug)]
pub struct ActiveTntFuse {
    pub entity_id: EntityId,
    pub pos: Location,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub owner: Uuid,
    pub owner_team: TeamColor,
    pub ticks_remaining: u32,
}

/// Active flying Ender Pearl projectile.
#[derive(Clone, Debug)]
pub struct ActiveEnderPearl {
    pub entity_id: EntityId,
    pub owner: Uuid,
    pub pos: Location,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub ticks_remaining: u32,
}

/// A queued Bridge Egg wool block awaiting its trailing placement delay.
#[derive(Clone, Debug)]
pub struct DelayedBridgeBlock {
    pub pos: BlockPos,
    pub state: BlockState,
    pub ticks_delay: u8,
}

/// Active Bridge Egg projectile placing 2-wide team wool along its flight path with trailing delay.
#[derive(Clone, Debug)]
pub struct ActiveBridgeEgg {
    pub entity_id: EntityId,
    pub owner: Uuid,
    pub team: TeamColor,
    pub pos: Location,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub ticks_remaining: u32,
    pub pending_blocks: Vec<DelayedBridgeBlock>,
}

/// Active Pop-Up Tower placing planned battlement blocks progressively at 3 blocks/tick.
#[derive(Clone, Debug)]
pub struct ActivePopupTower {
    pub owner: Uuid,
    pub origin: BlockPos,
    pub queue: VecDeque<(BlockPos, BlockState)>,
}

/// Active thrown Bedbug snowball that spawns a team Silverfish on impact.
#[derive(Clone, Debug)]
pub struct ActiveBedbugSnowball {
    pub entity_id: EntityId,
    pub owner: Uuid,
    pub team: TeamColor,
    pub pos: Location,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub ticks_remaining: u32,
}

/// Team-aligned BedWars arena combat mob types.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ArenaMobKind {
    Silverfish,
    IronGolem,
}

/// Active team-aligned Silverfish (Bedbug) or Iron Golem (Dream Defender) with AI & combat stats.
#[derive(Clone, Debug)]
pub struct ActiveArenaMob {
    pub entity_id: EntityId,
    pub kind: ArenaMobKind,
    pub owner: Uuid,
    pub team: TeamColor,
    pub pos: Location,
    pub vy: f64,
    pub health: f32,
    pub max_health: f32,
    pub ticks_remaining: u32,
    pub attack_cooldown: u32,
    pub hurt_cooldown: u32,
}

/// Active Sudden Death Ender Dragon circling the arena and diving at players.
#[derive(Clone, Debug)]
pub struct ActiveDragon {
    pub entity_id: EntityId,
    pub team: TeamColor,
    pub pos: Location,
    pub angle: f64,
    pub dive_target: Option<Uuid>,
    pub dive_ticks: u32,
    pub hit_cooldown: HashMap<Uuid, u32>,
}

/// Classifies an [`ItemStack`] into a built-in [`SpecialItemKind`], if applicable.
pub fn classify_special_item(item: &ItemStack) -> Option<SpecialItemKind> {
    match (item.item_id, item.damage) {
        (385, _) => Some(SpecialItemKind::Fireball),
        (46, _) => Some(SpecialItemKind::AutoTnt),
        (344, _) => Some(SpecialItemKind::BridgeEgg),
        (54, _) => Some(SpecialItemKind::PopupTower),
        (332, _) | (383, 60) => Some(SpecialItemKind::Bedbug),
        (383, 99) | (383, 56) => Some(SpecialItemKind::DreamDefender),
        (373, 8206)
        | (373, 8238)
        | (373, 8270)
        | (373, 16398)
        | (373, 16430)
        | (373, 16462) => Some(SpecialItemKind::InvisibilityPotion),
        (373, 8226) | (373, 8194) | (373, 8258) | (373, 16418) => {
            Some(SpecialItemKind::SpeedPotion)
        }
        (373, 8203) | (373, 8267) | (373, 8235) | (373, 16395) => Some(SpecialItemKind::JumpPotion),
        (335, _) => Some(SpecialItemKind::MagicMilk),
        (19, _) => Some(SpecialItemKind::Sponge),
        (322, _) => Some(SpecialItemKind::GoldenApple),
        (368, _) => Some(SpecialItemKind::EnderPearl),
        (326, _) => Some(SpecialItemKind::WaterBucket),
        _ => None,
    }
}

/// Executes an authentic ray-occluded BedWars explosion (`Fireball` or `Tnt`) with
/// smooth 3D Fireball-Jump / TNT-Jump knockback, teammate immunity, and water/glass/obsidian/endstone shielding.
///
/// Returns deferred player damage tuples `(victim, damage, attacker, cause)` so callers
/// can invoke `ServerHandle::damage_player` after dropping arena locks.
#[allow(clippy::too_many_arguments)]
pub fn detonate_explosion_v2(
    world: &str,
    center: Location,
    kind: ExplosionKind,
    owner: Option<Uuid>,
    owner_team: Option<TeamColor>,
    tracker: &mut ArenaBlockTracker,
    arena_players: &[(Uuid, Option<TeamColor>)],
    server: &dyn ServerHandle,
) -> Vec<(Uuid, f32, Option<Uuid>, DamageCause)> {
    detonate_explosion_v2_tracked(
        world,
        center,
        kind,
        owner,
        owner_team,
        tracker,
        arena_players,
        server,
    )
    .0
}

/// Same as [`detonate_explosion_v2`] but also returns every broken block `(pos, old_state)` for
/// replay recording.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn detonate_explosion_v2_tracked(
    world: &str,
    center: Location,
    kind: ExplosionKind,
    owner: Option<Uuid>,
    owner_team: Option<TeamColor>,
    tracker: &mut ArenaBlockTracker,
    arena_players: &[(Uuid, Option<TeamColor>)],
    server: &dyn ServerHandle,
) -> (
    Vec<(Uuid, f32, Option<Uuid>, DamageCause)>,
    Vec<(BlockPos, BlockState)>,
) {
    let radius: f32 = match kind {
        ExplosionKind::Fireball => 2.6,
        ExplosionKind::Tnt => 4.2,
    };

    let center_block = server.get_block_in(world, center.block_pos());
    let mut to_break: HashSet<BlockPos> = HashSet::new();

    // Water at explosion center suppresses all block destruction (1.8.9 authentic).
    if !matches!(center_block.block_id(), 8 | 9) {
        let mut block_cache: HashMap<BlockPos, BlockState> = HashMap::new();
        let mut get_cached = |pos: BlockPos| -> BlockState {
            *block_cache
                .entry(pos)
                .or_insert_with(|| server.get_block_in(world, pos))
        };

        for ix in 0..16_u8 {
            for iy in 0..16_u8 {
                for iz in 0..16_u8 {
                    if ix != 0 && ix != 15 && iy != 0 && iy != 15 && iz != 0 && iz != 15 {
                        continue;
                    }
                    let mut dx = (f64::from(ix) / 15.0) * 2.0 - 1.0;
                    let mut dy = (f64::from(iy) / 15.0) * 2.0 - 1.0;
                    let mut dz = (f64::from(iz) / 15.0) * 2.0 - 1.0;
                    let len = (dx * dx + dy * dy + dz * dz).sqrt();
                    if len <= 1e-6 {
                        continue;
                    }
                    dx /= len;
                    dy /= len;
                    dz /= len;

                    let mut energy = f64::from(radius);
                    let mut rx = center.x;
                    let mut ry = center.y;
                    let mut rz = center.z;

                    while energy > 0.0 {
                        let bp = BlockPos::new(
                            rx.floor() as i32,
                            ry.floor() as i32,
                            rz.floor() as i32,
                        );
                        let state = get_cached(bp);
                        if !state.is_air() {
                            if is_explosion_occluder(state, kind) {
                                break;
                            }
                            let player_placed = tracker.is_player_placed(bp);
                            energy -= block_blast_absorption(state, kind, player_placed);
                            if energy > 0.0 && player_placed {
                                to_break.insert(bp);
                            }
                        }
                        energy -= 0.30;
                        rx += dx * 0.3;
                        ry += dy * 0.3;
                        rz += dz * 0.3;
                    }
                }
            }
        }
    }

    let mut broken_batch = Vec::with_capacity(to_break.len());
    let mut broken_positions = Vec::with_capacity(to_break.len());
    let mut broken_old_states = Vec::with_capacity(to_break.len());
    for pos in to_break {
        let current = server.get_block_in(world, pos);
        if current.is_air() || is_explosion_occluder(current, kind) {
            continue;
        }
        tracker.record_break(pos, current);
        broken_batch.push((pos, BlockState::AIR));
        broken_positions.push(pos);
        broken_old_states.push((pos, current));
    }
    if !broken_batch.is_empty() {
        server.set_blocks_batch(world, &broken_batch);
    }

    let kb_radius: f64 = match kind {
        ExplosionKind::Fireball => 4.5,
        ExplosionKind::Tnt => 5.5,
    };

    let mut player_impulses: Vec<(Uuid, f64, f64, f64, u32)> = Vec::new();
    let mut pending_damage: Vec<(Uuid, f32, Option<Uuid>, DamageCause)> = Vec::new();

    for &(pid, p_team) in arena_players {
        // Exclude teammates from both knockback and damage
        if owner.is_some_and(|o| o != pid) && owner_team.is_some() && p_team == owner_team {
            continue;
        }
        let Some(snap) = server.get_player(pid) else {
            continue;
        };
        if snap.world != world {
            continue;
        }
        // Measure 3D vector from explosion center to player body center (x, y + 0.9, z)
        let dx = snap.location.x - center.x;
        let dy = (snap.location.y + 0.9) - center.y;
        let dz = snap.location.z - center.z;
        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
        if dist >= kb_radius {
            continue;
        }
        let scale = (1.0 - dist / kb_radius).clamp(0.0, 1.0);
        if scale <= 0.0 {
            continue;
        }
        let (ux, uy, uz) = if dist > 1e-4 {
            (dx / dist, dy / dist, dz / dist)
        } else {
            (0.0, 1.0, 0.0)
        };

        let is_self = owner == Some(pid);
        let (vx, vy, vz, dmg, cause, grace) = match (kind, is_self) {
            (ExplosionKind::Fireball, true) => (
                ux * 1.45 * scale,
                ((uy * 0.85 + 0.42) * scale).clamp(0.55, 1.18),
                uz * 1.45 * scale,
                (2.5 * scale).min(3.0) as f32,
                DamageCause::Fire,
                45_u32,
            ),
            (ExplosionKind::Fireball, false) => (
                ux * 1.30 * scale,
                ((uy * 0.55 + 0.38) * scale).clamp(0.35, 0.95),
                uz * 1.30 * scale,
                (6.5 * scale) as f32,
                DamageCause::Fire,
                35_u32,
            ),
            (ExplosionKind::Tnt, true) => (
                ux * 1.65 * scale,
                ((uy * 0.90 + 0.48) * scale).clamp(0.60, 1.28),
                uz * 1.65 * scale,
                (3.5 * scale).min(4.0) as f32,
                DamageCause::Explosion,
                50_u32,
            ),
            (ExplosionKind::Tnt, false) => (
                ux * 1.50 * scale,
                ((uy * 0.65 + 0.42) * scale).clamp(0.40, 1.05),
                uz * 1.50 * scale,
                (8.0 * scale) as f32,
                DamageCause::Explosion,
                40_u32,
            ),
        };

        player_impulses.push((pid, vx, vy, vz, grace));
        if dmg > 0.05 {
            pending_damage.push((pid, dmg, owner, cause));
        }
    }

    server.spawn_explosion_detailed(world, center, radius, &broken_positions, &player_impulses);
    for &(pid, _, _, _, grace) in &player_impulses {
        server.anticheat_movement_exempt_ticks(pid, grace);
    }

    (pending_damage, broken_old_states)
}

/// Thin wrapper over [`detonate_explosion_v2`] preserved for external callers and legacy unit tests.
#[allow(clippy::too_many_arguments)]
pub fn detonate_explosion(
    world: &str,
    center: Location,
    radius: f32,
    _damage_base: f32,
    attacker: Option<Uuid>,
    tracker: &mut ArenaBlockTracker,
    arena_players: &[Uuid],
    server: &dyn ServerHandle,
) -> Vec<(Uuid, f32, Option<Uuid>, DamageCause)> {
    let kind = if radius >= 3.5 {
        ExplosionKind::Tnt
    } else {
        ExplosionKind::Fireball
    };
    let players_with_team: Vec<(Uuid, Option<TeamColor>)> =
        arena_players.iter().map(|&u| (u, None)).collect();
    detonate_explosion_v2(
        world,
        center,
        kind,
        attacker,
        None,
        tracker,
        &players_with_team,
        server,
    )
}

fn is_in_bounds(pos: BlockPos, bounds: Option<(BlockPos, BlockPos)>) -> bool {
    let Some((min, max)) = bounds else {
        return true;
    };
    pos.x >= min.x
        && pos.x <= max.x
        && pos.y >= min.y
        && pos.y <= max.y
        && pos.z >= min.z
        && pos.z <= max.z
}

fn is_protected_block(pos: BlockPos, protected_centers: &[Location], bed_blocks: &[BlockPos]) -> bool {
    if bed_blocks.contains(&pos) {
        return true;
    }
    let block_loc = Location::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
        0.0,
        0.0,
        true,
    );
    protected_centers
        .iter()
        .any(|c| block_loc.distance_squared(c) <= 4.0)
}

fn tower_orientation(yaw_deg: f32) -> (u8, u8) {
    let norm = yaw_deg.rem_euclid(360.0);
    if !(45.0..315.0).contains(&norm) {
        (0, 2) // South (+Z): forward is +Z, back wall at lz=4, ladder faces North (-Z, meta 2)
    } else if norm < 135.0 {
        (1, 5) // West (-X): forward is -X, ladder faces East (+X, meta 5)
    } else if norm < 225.0 {
        (2, 3) // North (-Z): forward is -Z, ladder faces South (+Z, meta 3)
    } else {
        (3, 4) // East (+X): forward is +X, ladder faces West (-X, meta 4)
    }
}

const fn rotate_tower_xz(lx: i32, lz: i32, quadrant: u8) -> (i32, i32) {
    match quadrant {
        1 => (-lz, lx),
        2 => (-lx, -lz),
        3 => (lz, -lx),
        _ => (lx, lz),
    }
}

/// Plans an authentic forward-offset 5×5×6 battlement Pop-Up Tower rotated to `player_yaw`.
///
/// Layout in local coordinates (`lx in -2..=2`, `lz in 0..=4`, `dy in 0..=5`):
/// - Doorway (`2` blocks tall) at the placed chest `(0, 0..=1, 0)`.
/// - Perimeter walls on `dy = 0..=3`.
/// - Full standable 5×5 top floor at `dy = 4` with a 1×1 ladder hatch at `(0, 3)`.
/// - Ladder column at `(0, 0..=4, 3)` attached to the back wall `(0, dy, 4)` climbing cleanly onto top floor.
/// - Crenellated battlements on the `dy = 5` perimeter.
/// - Skips out-of-bounds, protected zones, non-air blocks, and any block overlapping alive player AABBs.
#[allow(clippy::too_many_arguments)]
pub fn plan_popup_tower_blocks(
    world: &str,
    base: BlockPos,
    team: TeamColor,
    player_yaw: f32,
    bounds: Option<(BlockPos, BlockPos)>,
    protected_centers: &[Location],
    bed_blocks: &[BlockPos],
    player_locs: &[Location],
    server: &dyn ServerHandle,
) -> Vec<(BlockPos, BlockState)> {
    let (quadrant, ladder_meta) = tower_orientation(player_yaw);
    let wool = BlockState::new(35, team.wool_meta());
    let ladder = BlockState::new(65, ladder_meta);
    let mut plan = Vec::with_capacity(104);

    // Emit each layer walls/floor BEFORE that layer's ladder so ladders always have solid backing.
    for dy in 0..=5_i32 {
        let mut layer_ladders = Vec::new();
        for lz in 0_i32..=4 {
            for lx in -2_i32..=2 {
                let is_perimeter = lx.abs() == 2 || lz == 0 || lz == 4;
                let is_doorway = dy < 2 && lx == 0 && lz == 0;
                let is_ladder_col = lx == 0 && lz == 3 && dy <= 4;

                let state = if is_doorway {
                    continue;
                } else if dy < 4 {
                    if is_perimeter {
                        wool
                    } else if is_ladder_col {
                        ladder
                    } else {
                        continue;
                    }
                } else if dy == 4 {
                    if is_ladder_col {
                        ladder
                    } else {
                        wool
                    }
                } else {
                    // dy == 5: battlements / crenellations along perimeter
                    if is_perimeter && (lx + lz).rem_euclid(2) == 0 {
                        wool
                    } else {
                        continue;
                    }
                };

                let (dx, dz) = rotate_tower_xz(lx, lz, quadrant);
                let pos = BlockPos::new(base.x + dx, base.y + dy, base.z + dz);
                if pos.y <= 0
                    || pos.y >= 255
                    || !is_in_bounds(pos, bounds)
                    || is_protected_block(pos, protected_centers, bed_blocks)
                    || block_overlaps_any_player(pos, player_locs)
                {
                    continue;
                }
                if server.get_block_in(world, pos).is_air() {
                    if state.block_id() == 65 {
                        layer_ladders.push((pos, state));
                    } else {
                        plan.push((pos, state));
                    }
                }
            }
        }
        plan.extend(layer_ladders);
    }
    plan
}

/// Synchronously builds a 5×5×6 defensive Pop-Up Tower in team-colored wool + ladders around `base`.
pub fn construct_popup_tower(
    world: &str,
    base: BlockPos,
    team: TeamColor,
    tracker: &mut ArenaBlockTracker,
    server: &dyn ServerHandle,
) -> usize {
    construct_popup_tower_oriented(world, base, team, 0.0, None, &[], &[], tracker, server)
}

/// Synchronously builds a Pop-Up Tower constrained by `bounds` and protected spawn/forge/bed zones.
#[allow(clippy::too_many_arguments)]
pub fn construct_popup_tower_guarded(
    world: &str,
    base: BlockPos,
    team: TeamColor,
    bounds: Option<(BlockPos, BlockPos)>,
    protected_centers: &[Location],
    bed_blocks: &[BlockPos],
    tracker: &mut ArenaBlockTracker,
    server: &dyn ServerHandle,
) -> usize {
    construct_popup_tower_oriented(
        world,
        base,
        team,
        0.0,
        bounds,
        protected_centers,
        bed_blocks,
        tracker,
        server,
    )
}

/// Synchronously builds a Pop-Up Tower rotated to face `player_yaw`, constrained by `bounds` and protected zones.
#[allow(clippy::too_many_arguments)]
pub fn construct_popup_tower_oriented(
    world: &str,
    base: BlockPos,
    team: TeamColor,
    player_yaw: f32,
    bounds: Option<(BlockPos, BlockPos)>,
    protected_centers: &[Location],
    bed_blocks: &[BlockPos],
    tracker: &mut ArenaBlockTracker,
    server: &dyn ServerHandle,
) -> usize {
    let updates = plan_popup_tower_blocks(
        world,
        base,
        team,
        player_yaw,
        bounds,
        protected_centers,
        bed_blocks,
        &[],
        server,
    );
    let mut positions = Vec::with_capacity(updates.len());
    for &(pos, _) in &updates {
        let existing = server.get_block_in(world, pos);
        tracker.record_change(pos, existing, true);
        positions.push(pos);
    }
    let placed = server.set_blocks_batch(world, &updates);
    if !positions.is_empty() {
        server.notify_block_placed_for_anticheat(world, &positions);
    }
    placed
}

/// Absorbs nearby water blocks (`8` / `9`) within a 3-block cube around `center`.
/// Returns all removed `(pos, old_state)` pairs so callers can clean up active flow tracking and
/// record replay block transitions.
pub fn absorb_water_around_tracked(
    world: &str,
    center: BlockPos,
    tracker: &mut ArenaBlockTracker,
    server: &dyn ServerHandle,
) -> Vec<(BlockPos, BlockState)> {
    let mut updates = Vec::new();
    let mut removed = Vec::new();
    for dx in -3..=3 {
        for dy in -3..=3 {
            for dz in -3..=3 {
                let pos = BlockPos::new(center.x + dx, center.y + dy, center.z + dz);
                let state = server.get_block_in(world, pos);
                if matches!(state.block_id(), 8 | 9) {
                    tracker.record_break(pos, state);
                    updates.push((pos, BlockState::AIR));
                    removed.push((pos, state));
                }
            }
        }
    }
    if !updates.is_empty() {
        server.set_blocks_batch(world, &updates);
    }
    removed
}

/// Absorbs nearby water blocks (`8` / `9`) within a 3-block cube around `center`.
/// Returns all removed water coordinates so callers can clean up active flow tracking.
pub fn absorb_water_around_positions(
    world: &str,
    center: BlockPos,
    tracker: &mut ArenaBlockTracker,
    server: &dyn ServerHandle,
) -> Vec<BlockPos> {
    absorb_water_around_tracked(world, center, tracker, server)
        .into_iter()
        .map(|(pos, _)| pos)
        .collect()
}

/// Absorbs nearby water blocks (`8` / `9`) within a 3-block cube around `center`, returning count removed.
pub fn absorb_water_around(
    world: &str,
    center: BlockPos,
    tracker: &mut ArenaBlockTracker,
    server: &dyn ServerHandle,
) -> usize {
    absorb_water_around_positions(world, center, tracker, server).len()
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

/// Ticks active Bridge Eggs and returns newly placed bridge block count.
pub fn tick_bridge_eggs(
    world: &str,
    eggs: &mut Vec<ActiveBridgeEgg>,
    tracker: &mut ArenaBlockTracker,
    server: &dyn ServerHandle,
) -> usize {
    tick_bridge_eggs_v2(world, eggs, None, &[], &[], &[], tracker, server)
}

/// Ticks active Bridge Eggs constrained by `bounds` and protected spawn/forge/bed zones.
#[allow(clippy::too_many_arguments)]
pub fn tick_bridge_eggs_guarded(
    world: &str,
    eggs: &mut Vec<ActiveBridgeEgg>,
    bounds: Option<(BlockPos, BlockPos)>,
    protected_centers: &[Location],
    bed_blocks: &[BlockPos],
    tracker: &mut ArenaBlockTracker,
    server: &dyn ServerHandle,
) -> usize {
    tick_bridge_eggs_v2(
        world,
        eggs,
        bounds,
        protected_centers,
        bed_blocks,
        &[],
        tracker,
        server,
    )
}

/// Ticks active Bridge Eggs with `0.45`-block substepping (zero straight/diagonal holes),
/// 2-wide wool queued at `y - 2` with a 2-tick trailing delay, player AABB suffocation avoidance,
/// anticheat block placement notification, and egg entity movement/despawn.
#[allow(clippy::too_many_arguments)]
pub fn tick_bridge_eggs_v2(
    world: &str,
    eggs: &mut Vec<ActiveBridgeEgg>,
    bounds: Option<(BlockPos, BlockPos)>,
    protected_centers: &[Location],
    bed_blocks: &[BlockPos],
    player_locs: &[Location],
    tracker: &mut ArenaBlockTracker,
    server: &dyn ServerHandle,
) -> usize {
    tick_bridge_eggs_v2_tracked(
        world,
        eggs,
        bounds,
        protected_centers,
        bed_blocks,
        player_locs,
        tracker,
        server,
    )
    .len()
}

/// Same as [`tick_bridge_eggs_v2`] but returns every placed block transition
/// `(pos, old_state, new_state)` for replay recording.
#[allow(clippy::too_many_arguments)]
pub fn tick_bridge_eggs_v2_tracked(
    world: &str,
    eggs: &mut Vec<ActiveBridgeEgg>,
    bounds: Option<(BlockPos, BlockPos)>,
    protected_centers: &[Location],
    bed_blocks: &[BlockPos],
    player_locs: &[Location],
    tracker: &mut ArenaBlockTracker,
    server: &dyn ServerHandle,
) -> Vec<(BlockPos, BlockState, BlockState)> {
    let mut batch: Vec<(BlockPos, BlockState)> = Vec::new();
    let mut placed_positions: Vec<BlockPos> = Vec::new();
    let mut placed_transitions: Vec<(BlockPos, BlockState, BlockState)> = Vec::new();
    let mut batch_set: HashSet<BlockPos> = HashSet::new();

    for egg in eggs.iter_mut() {
        if egg.ticks_remaining > 0 {
            let prev = egg.pos;
            let seg_len = (egg.vx * egg.vx + egg.vy * egg.vy + egg.vz * egg.vz).sqrt();
            let steps = ((seg_len / 0.45).ceil() as usize).max(1);
            let wool = BlockState::new(35, egg.team.wool_meta());
            let offsets: [(i32, i32); 2] = if egg.vx.abs() >= egg.vz.abs() {
                [(0, 0), (0, 1)]
            } else {
                [(0, 0), (1, 0)]
            };

            let mut hit = false;
            let mut last_pos = prev;
            for step in 1..=steps {
                let frac = step as f64 / steps as f64;
                let sx = prev.x + egg.vx * frac;
                let sy = prev.y + egg.vy * frac;
                let sz = prev.z + egg.vz * frac;
                let cur_bp = BlockPos::new(
                    sx.floor() as i32,
                    sy.floor() as i32,
                    sz.floor() as i32,
                );
                if !is_in_bounds(cur_bp, bounds) {
                    hit = true;
                    break;
                }
                let cur_state = server.get_block_in(world, cur_bp);
                if !cur_state.is_air() && !matches!(cur_state.block_id(), 8 | 9) {
                    hit = true;
                    break;
                }
                last_pos = Location::new(sx, sy, sz, prev.yaw, prev.pitch, false);

                let under = BlockPos::new(
                    sx.floor() as i32,
                    sy.floor() as i32 - 2,
                    sz.floor() as i32,
                );
                for (ox, oz) in offsets {
                    let pos = BlockPos::new(under.x + ox, under.y, under.z + oz);
                    if !egg.pending_blocks.iter().any(|b| b.pos == pos) {
                        egg.pending_blocks.push(DelayedBridgeBlock {
                            pos,
                            state: wool,
                            ticks_delay: 2,
                        });
                    }
                }
            }

            egg.pos = last_pos;
            egg.vx *= 0.99;
            egg.vy = egg.vy * 0.99 - 0.03;
            egg.vz *= 0.99;

            if hit || egg.ticks_remaining <= 1 {
                egg.ticks_remaining = 0;
                if egg.entity_id.0 != 0 {
                    server.despawn_entity(world, egg.entity_id);
                    egg.entity_id = EntityId(0);
                }
            } else {
                egg.ticks_remaining -= 1;
                if egg.entity_id.0 != 0 {
                    server.move_entity(
                        world,
                        egg.entity_id,
                        egg.pos,
                        Some((egg.vx, egg.vy, egg.vz)),
                    );
                }
            }
        }

        // Flush delayed bridge blocks whose 2-tick trailing delay has elapsed
        let mut remaining = Vec::with_capacity(egg.pending_blocks.len());
        for mut pending in egg.pending_blocks.drain(..) {
            if pending.ticks_delay > 1 {
                pending.ticks_delay -= 1;
                remaining.push(pending);
                continue;
            }
            let pos = pending.pos;
            if pos.y > 0
                && pos.y < 255
                && is_in_bounds(pos, bounds)
                && !is_protected_block(pos, protected_centers, bed_blocks)
                && !block_overlaps_any_player(pos, player_locs)
                && !batch_set.contains(&pos)
            {
                let existing = server.get_block_in(world, pos);
                if existing.is_air() {
                    tracker.record_change(pos, existing, true);
                    batch.push((pos, pending.state));
                    placed_positions.push(pos);
                    placed_transitions.push((pos, existing, pending.state));
                    batch_set.insert(pos);
                }
            }
        }
        egg.pending_blocks = remaining;
    }

    eggs.retain(|e| e.ticks_remaining > 0 || !e.pending_blocks.is_empty());

    if !batch.is_empty() {
        let _ = server.set_blocks_batch(world, &batch);
        server.notify_block_placed_for_anticheat(world, &placed_positions);
        if let Some(&last_bp) = placed_positions.last() {
            let loc = Location::new(
                f64::from(last_bp.x) + 0.5,
                f64::from(last_bp.y) + 0.5,
                f64::from(last_bp.z) + 0.5,
                0.0,
                0.0,
                true,
            );
            server.play_sound_world(world, "mob.chicken.plop", loc, 0.8, 1.2);
        }
        placed_transitions
    } else {
        Vec::new()
    }
}

/// Attempts custom addon [`SpecialItemHandler`]s before built-in special item handling.
#[allow(clippy::too_many_arguments)]
pub fn try_custom_special_item(
    arena_id: &str,
    player_uuid: Uuid,
    team: TeamColor,
    loc: Location,
    item: &ItemStack,
    handlers: &[Arc<dyn SpecialItemHandler>],
    events: &EventBus,
    server: &dyn ServerHandle,
) -> Option<bool> {
    let handler = handlers.iter().find(|h| h.matches_item(item))?;
    let mut ev = BedwarsSpecialItemUseEvent {
        arena_id: arena_id.to_string(),
        player_uuid,
        kind: SpecialItemKind::Custom,
        location: loc,
        cancelled: false,
    };
    events.fire(&mut ev);
    if ev.cancelled {
        return Some(false);
    }
    let consumed = handler
        .on_use(arena_id, player_uuid, team, loc, server)
        .unwrap_or(false);
    Some(consumed)
}
