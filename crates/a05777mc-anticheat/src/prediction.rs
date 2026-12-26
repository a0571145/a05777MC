//! Clean-room 1:1 Minecraft Vanilla 3D Movement Prediction Engine (`AGPL-3.0-only`).
//!
//! Inspired by open-source simulation anticheat architectures (GrimAC / NoCheatPlus
//! design principles). Reproduces exact vanilla Minecraft client movement physics across
//! protocols `47..=779+` (`1.8.9`–`26.4.1+`), including:
//! - Brute-force legal client input-space search (`forward`, `strafe`, `sprint`, `jump`,
//!   hit slowdown, sneak edge-clamp, and `< 0.03` position-skip uncertainty)
//! - Exact 3D multi-box swept collision (`resolve_entity_collision_versioned`) using a
//!   stack-allocated [`BoxList`] with zero heap allocations on the hot physics loop
//! - Medium simulation: Water (including shoreline exit & 1.13+ sprint-swim), Lava,
//!   Cobweb, Ladder/Vine (including 1.9+ open trapdoor above ladder & 1.14+ jump-climb),
//!   Soul Sand, Ice/Packed Ice slipperiness, Slime bounce, 1.12+ Bed bounce, Levitation,
//!   and Slow Falling
//! - 3D multi-box Phase / Tunneling detection (`check_phase_3d`) covering partial blocks
//!   (doors, trapdoors, fences, walls, fence gates, panes, bars, chests, stairs, slabs,
//!   beds, cauldrons, hoppers) with non-minimum-axis escape & recent-place RTT grace
//! - Exact GroundSpoof / NoFall detection (`check_ground_spoof`)
//! - Strict prediction-based AntiKB / Velocity verification (catching 15–20% AntiKB,
//!   0% AntiKB, and fake jump-reset while respecting additive BedWars fireball/TNT
//!   explosions, real jump-reset, wall/ceiling clamping, and 0.6x hit slowdown)

use crate::aabb::{
    resolve_entity_collision_versioned, Aabb, CollisionResult, PLAYER_HALF_WIDTH, PLAYER_HEIGHT,
};
use crate::blocks::{
    block_collision_top_y_for_protocol, is_climbable, is_ice, is_liquid, is_slime, is_web,
};
use crate::checks::CheckType;
use crate::collision::{
    block_slipperiness, collect_collision_boxes, is_soul_sand, ladder_raycast_box,
    push_block_collision_boxes, BoxList, LocalWorldCache,
};
use crate::math_lut::TrigMode;
use crate::player::{PendingKnockback, PlayerCheckData};
use a05777mc_types::{BlockPos, BlockState, Location};
use a05777mc_world::block;
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Vanilla Minecraft physics constants (`1.8.9`..`26.4.1+`, protocols `47..=779+`)
// ---------------------------------------------------------------------------

/// Standard vanilla gravity acceleration per tick (`0.08`).
const MC_GRAVITY: f64 = 0.08;
/// Slow Falling (`effect 28`) gravity acceleration when descending (`vy <= 0.0`).
const MC_SLOW_FALLING_GRAVITY: f64 = 0.01;
/// Exact vanilla `(double) 0.98F` vertical air drag multiplier.
const MC_GRAVITY_DRAG: f64 = 0.9800000190734863;
/// Exact vanilla carried `motionY` on flat ground after landing (`(0.0 - 0.08) * 0.98F`).
pub(crate) const MC_GROUND_CARRIED_VY: f64 = -0.0784000015258789;
/// Vanilla air horizontal drag multiplier (`0.91F`).
const MC_AIR_SLIP: f64 = 0.91;
/// Vanilla input multiplier applied in `EntityLivingBase::onLivingUpdate` (`0.98F`).
const MC_INPUT_SCALE: f64 = 0.98;
/// Vanilla sneaking input multiplier (`0.3D`).
const MC_SNEAK_SCALE: f64 = 0.3;
/// Vanilla item-use (eat/drink/block/bow) input multiplier (`0.2F`).
const MC_USE_ITEM_SCALE: f64 = 0.2;
/// Base player walk speed attribute (`0.1`).
const MC_BASE_MOVE_SPEED: f64 = 0.1;
/// Vanilla sprinting movement speed multiplier (`1.3`).
const MC_SPRINT_MULT: f64 = 1.3;
/// Vanilla ground friction numerator (`0.16277136F / slip^3`).
const MC_GROUND_FRICTION_NUMERATOR: f64 = 0.16277136;
/// Vanilla air horizontal acceleration (`jumpMovementFactor` when not sprinting).
const MC_AIR_FRICTION: f64 = 0.02;
/// Vanilla sprinting air horizontal acceleration (`0.02F + 0.02F * 0.3F`).
const MC_AIR_SPRINT_FRICTION: f64 = 0.026;
/// Base vanilla jump upward impulse (`0.42F`).
const MC_JUMP_VY: f64 = 0.42;
/// Vanilla horizontal sprint-jump impulse (`0.2F`).
const MC_SPRINT_JUMP_BOOST: f64 = 0.2;
/// Vanilla water/lava jump upward acceleration (`(double) 0.04F`).
const MC_LIQUID_SWIM_UP: f64 = 0.03999999910593033;
/// Vanilla water/lava shoreline collision upward impulse (`(double) 0.3F`).
const MC_SHORELINE_JUMP_VY: f64 = 0.30000001192092896;
/// Vanilla ladder upward velocity carried into the next tick (`(0.2 - 0.08) * 0.98F`).
const MC_LADDER_CLIMB_VY: f64 = 0.11760000228881837;
/// Vanilla cobweb horizontal displacement multiplier (`0.25D`).
const MC_WEB_HORIZ_MULT: f64 = 0.25;
/// Vanilla cobweb vertical displacement multiplier (`(double) 0.05F`).
const MC_WEB_VERT_MULT: f64 = 0.05000000074505806;
/// Vanilla `1.8.9` (`protocol <= 47`) per-axis velocity zero-clamp threshold.
const MC_ZERO_CLAMP_1_8: f64 = 0.005;
/// Vanilla `1.9+` (`protocol >= 107`) per-axis velocity zero-clamp threshold.
const MC_ZERO_CLAMP_1_9: f64 = 0.003;
/// Vanilla `< 0.03` position-skip radial uncertainty slack.
const MC_UNCERTAINTY_003: f64 = 0.03;

/// Protocol threshold for MC `1.9+` (zero-clamp `0.003`, trapdoor-above-ladder).
const PROTOCOL_1_9: i32 = 107;
/// Protocol threshold for MC `1.11+` (sneak edge-clamp `-step_height`).
const PROTOCOL_1_11: i32 = 315;
/// Protocol threshold for MC `1.12+` (bed bounce `0.66x`).
const PROTOCOL_1_12: i32 = 335;
/// Protocol threshold for MC `1.13+` (water sprint-swim drag `0.9`, `-0.005` water gravity & underwater pitch swim).
const PROTOCOL_1_13: i32 = 393;
/// Protocol threshold for MC `1.14+` (`1.5` crouch pose height, jump-to-climb ladders).
const PROTOCOL_1_14: i32 = 477;
/// Protocol threshold for MC `1.15+` (`getVelocityAffectingPos` `min_y - 0.500001` & `getBlockSpeedFactor`).
const PROTOCOL_1_15: i32 = 573;
/// Protocol threshold for MC `1.19.3+` (lagged `jumpMovementFactor` fixed).
const PROTOCOL_1_19_3: i32 = 761;
/// Protocol threshold for MC `1.20+` (`mainSupportingBlockPos` center-first slipperiness).
const PROTOCOL_1_20: i32 = 763;
/// Protocol threshold for MC `1.21.5+` (normalized diagonal movement input `1 / SQRT_2`).
const PROTOCOL_1_21_5: i32 = 770;
/// Protocol threshold for MC `26.2+` (sub-tick gravity/drag impact bounce restitution:
/// Slime `1.0x`, Bed `0.75x`).
const PROTOCOL_26_2: i32 = 776;

/// World border coordinate guard against `NaN`/`Inf`/overflow.
const MAX_WORLD_COORD: f64 = 30_000_000.0;

/// Base 3D prediction residual tolerance on normal ticks (strict dual-LUT Vanilla / OptiFine FastMath precision).
pub const BASE_RESIDUAL_TOL: f64 = 0.003;
/// Residual buffer threshold before emitting subtle Speed/Fly violations (e.g. `+4%` micro-Speed
/// accumulates `> 0.008/tick` above `BASE_RESIDUAL_TOL` and triggers cleanly in `<= 8` ticks,
/// while single-tick water/bed/transition spikes `< 0.06` stay zero-FP).
const PRED_OFFSET_TRIGGER: f64 = 0.06;
/// Single-tick blatant residual threshold that emits immediately without waiting for buffer build-up.
const BLATANT_RESIDUAL_TRIGGER: f64 = 0.12;
/// Strict prediction residual tolerance on knockback verification ticks.
const KB_RESIDUAL_TOL: f64 = 0.005;
/// Maximum number of base velocity candidates evaluated per tick (fixed stack array).
const MAX_BASE_CANDIDATES: usize = 20;

// ---------------------------------------------------------------------------
// Public API types
// ---------------------------------------------------------------------------

/// Input snapshot for a single client movement tick evaluated by [`predict_movement_tick`].
#[derive(Clone, Debug)]
pub struct PredictionInput<'a> {
    pub prev_loc: Location,
    pub to_loc: Location,
    pub has_position: bool,
    pub protocol: i32,
    pub current_tick: u64,
    pub now_ms: u64,
    pub cache: &'a LocalWorldCache,
    pub pose_height: f64,
    pub step_height: f64,
    /// Optional recently server-placed blocks (`pos -> timestamp_ms`) for phase & ground-spoof RTT grace.
    pub recent_world_places: Option<&'a HashMap<BlockPos, u64>>,
    /// Grace window (ms) for `recent_world_places` (typically `effective_rtt_ms + 300`).
    pub recent_place_grace_ms: u64,
    /// True when the player is legitimately flying (creative/spectator/`is_flying`).
    pub is_flying: bool,
    /// True when the player is riding a vehicle/entity.
    pub in_vehicle: bool,
    /// Optional explicit additive explosion velocity impulse (`Explosion 0x27`) pending for this tick.
    pub pending_explosion_kb: Option<(f64, f64, f64)>,
}

impl<'a> PredictionInput<'a> {
    /// Creates a [`PredictionInput`] with standard vanilla standing defaults
    /// (`pose_height = 1.8`, `step_height = 0.6`, `recent_place_grace_ms = 400`).
    #[inline]
    pub fn new(
        prev_loc: Location,
        to_loc: Location,
        has_position: bool,
        protocol: i32,
        current_tick: u64,
        now_ms: u64,
        cache: &'a LocalWorldCache,
    ) -> Self {
        Self {
            prev_loc,
            to_loc,
            has_position,
            protocol,
            current_tick,
            now_ms,
            cache,
            pose_height: PLAYER_HEIGHT,
            step_height: 0.6,
            recent_world_places: None,
            recent_place_grace_ms: 400,
            is_flying: false,
            in_vehicle: false,
            pending_explosion_kb: None,
        }
    }
}

/// Structured movement violation emitted by the 3D movement prediction engine.
#[derive(Clone, Debug, PartialEq)]
pub enum MovementViolationKind {
    Fly {
        subcheck: &'static str,
        detail_en: String,
        detail_zh: String,
        vl_weight: f64,
    },
    Speed {
        subcheck: &'static str,
        detail_en: String,
        detail_zh: String,
        vl_weight: f64,
    },
    Step {
        subcheck: &'static str,
        detail_en: String,
        detail_zh: String,
        vl_weight: f64,
    },
    NoFall {
        subcheck: &'static str,
        detail_en: String,
        detail_zh: String,
        vl_weight: f64,
    },
    Phase {
        subcheck: &'static str,
        detail_en: String,
        detail_zh: String,
        vl_weight: f64,
        is_deep: bool,
    },
    Velocity {
        subcheck: &'static str,
        detail_en: String,
        detail_zh: String,
        vl_weight: f64,
    },
    KillAura {
        subcheck: &'static str,
        detail_en: String,
        detail_zh: String,
        vl_weight: f64,
    },
}

impl MovementViolationKind {
    /// Maps this finding to its canonical [`CheckType`].
    #[inline]
    pub const fn check_type(&self) -> CheckType {
        match self {
            Self::Fly { .. } => CheckType::Fly,
            Self::Speed { .. } => CheckType::Speed,
            Self::Step { .. } => CheckType::Step,
            Self::NoFall { .. } => CheckType::NoFall,
            Self::Phase { .. } => CheckType::Phase,
            Self::Velocity { .. } => CheckType::Velocity,
            Self::KillAura { .. } => CheckType::KillAura,
        }
    }

    /// Returns the subcheck tag (e.g. `"Prediction"`, `"OmniSprint"`, `"NoSlow"`, `"WaterFly"`).
    #[inline]
    pub const fn subcheck(&self) -> &'static str {
        match self {
            Self::Fly { subcheck, .. }
            | Self::Speed { subcheck, .. }
            | Self::Step { subcheck, .. }
            | Self::NoFall { subcheck, .. }
            | Self::Phase { subcheck, .. }
            | Self::Velocity { subcheck, .. }
            | Self::KillAura { subcheck, .. } => subcheck,
        }
    }

    /// Returns the VL weight assigned to this finding.
    #[inline]
    pub const fn vl_weight(&self) -> f64 {
        match self {
            Self::Fly { vl_weight, .. }
            | Self::Speed { vl_weight, .. }
            | Self::Step { vl_weight, .. }
            | Self::NoFall { vl_weight, .. }
            | Self::Phase { vl_weight, .. }
            | Self::Velocity { vl_weight, .. }
            | Self::KillAura { vl_weight, .. } => *vl_weight,
        }
    }

    /// Returns the English diagnostic detail string.
    #[inline]
    pub fn detail_en(&self) -> &str {
        match self {
            Self::Fly { detail_en, .. }
            | Self::Speed { detail_en, .. }
            | Self::Step { detail_en, .. }
            | Self::NoFall { detail_en, .. }
            | Self::Phase { detail_en, .. }
            | Self::Velocity { detail_en, .. }
            | Self::KillAura { detail_en, .. } => detail_en,
        }
    }

    /// Returns the Chinese diagnostic detail string.
    #[inline]
    pub fn detail_zh(&self) -> &str {
        match self {
            Self::Fly { detail_zh, .. }
            | Self::Speed { detail_zh, .. }
            | Self::Step { detail_zh, .. }
            | Self::NoFall { detail_zh, .. }
            | Self::Phase { detail_zh, .. }
            | Self::Velocity { detail_zh, .. }
            | Self::KillAura { detail_zh, .. } => detail_zh,
        }
    }
}

/// Complete output produced by [`predict_movement_tick`].
#[derive(Clone, Debug, PartialEq)]
pub struct MovementPredictionOutput {
    pub best_residual: f64,
    pub best_horiz_residual: f64,
    pub best_vert_residual: f64,
    pub next_vx: f64,
    pub next_vy: f64,
    pub next_vz: f64,
    pub collided_ground: bool,
    pub collided_horizontally: bool,
    pub collided_ceiling: bool,
    pub stepped: bool,
    pub matched_kb_idx: Option<usize>,
    pub in_water: bool,
    pub in_lava: bool,
    pub in_web: bool,
    pub in_ladder: bool,
    pub findings: Vec<MovementViolationKind>,
}

/// Outcome of the 3D multi-box phase check ([`check_phase_3d_detailed`]).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Phase3dOutcome {
    /// Player AABB does not intersect any non-exempt 3D collision box.
    Clean,
    /// Player was already inside a block and either stayed put or moved out along at least one axis.
    StillInside,
    /// Player newly entered a 3D collision box with shallow penetration (`< 0.12` blocks).
    ShallowClip,
    /// Player deeply entered a 3D collision box (`>= 0.12`), moved deeper inside, or tunneled through a wall.
    DeepPhase,
}

// ---------------------------------------------------------------------------
// Internal stack-only physics structs
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Debug, Default)]
struct MediumState {
    in_water: bool,
    /// True when `deflate(0.001)` touches a water voxel whose fluid surface lies below
    /// `strict_water_min_y` (`+0.401` on `1.8.9–1.12.2` for shallow flowing water `level 5..7`,
    /// or the top `0.111` `[by + 8/9, by + 1.0)` surface-exit band on `1.13+`). Allows land
    /// physics first and guarded water physics as a fallback without breaking Jesus
    /// (`min_y + 0.001 >= by + 1.0`).
    in_shallow_or_surface_water: bool,
    water_height: f64,
    in_lava: bool,
    in_web: bool,
    in_ladder: bool,
    on_soul_sand: bool,
    on_ice: bool,
    on_slime: bool,
    on_bed_1_12: bool,
    feet_over_liquid: bool,
    head_in_water: bool,
    has_flowing_water: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum BaseCandidateKind {
    Normal,
    UncertaintyZero,
    ConfirmedKb(usize),
    PendingKb(usize),
    ExplosionAdditive,
    Bounce,
    Shoreline,
    LadderClimb,
    PostTpZero,
}

#[derive(Copy, Clone, Debug)]
struct BaseVelCandidate {
    vx: f64,
    vy: f64,
    vz: f64,
    kind: BaseCandidateKind,
}

impl BaseVelCandidate {
    const ZERO: Self = Self {
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
        kind: BaseCandidateKind::Normal,
    };
}

struct BaseVelList {
    items: [BaseVelCandidate; MAX_BASE_CANDIDATES],
    len: usize,
}

impl BaseVelList {
    #[inline]
    const fn new() -> Self {
        Self {
            items: [BaseVelCandidate::ZERO; MAX_BASE_CANDIDATES],
            len: 0,
        }
    }

    #[inline]
    fn push(&mut self, cand: BaseVelCandidate) {
        if self.len < MAX_BASE_CANDIDATES {
            self.items[self.len] = cand;
            self.len += 1;
        }
    }

    #[inline]
    fn as_slice(&self) -> &[BaseVelCandidate] {
        &self.items[..self.len]
    }
}

#[derive(Copy, Clone, Debug)]
struct SimStep {
    col: CollisionResult,
    next_vx: f64,
    next_vy: f64,
    next_vz: f64,
    pre_col_vy: f64,
    sneak_clamped: bool,
}

#[derive(Copy, Clone, Debug)]
struct BestEval {
    residual: f64,
    horiz_residual: f64,
    vert_residual: f64,
    step: SimStep,
    base_kind: BaseCandidateKind,
    tied_collided_horizontally: bool,
}

#[derive(Copy, Clone, Debug)]
struct SurfaceProps {
    slip: f64,
    alt_slip: Option<f64>,
    on_soul_sand: bool,
    on_ice: bool,
    on_slime: bool,
    on_bed_1_12: bool,
    center_no_support: bool,
    any_corner_supported: bool,
}

// ---------------------------------------------------------------------------
// Core vanilla math helpers
// ---------------------------------------------------------------------------

/// Exact vanilla `Entity::moveFlying(strafe, forward, friction)` acceleration step using the
/// specified client trigonometric lookup table (`Vanilla` 65,536-bin or `OptiFineFastMath` 4,096-bin).
#[inline]
pub fn move_flying_with_trig(
    vx: f64,
    vz: f64,
    mut strafe: f64,
    mut forward: f64,
    friction: f64,
    yaw_deg: f32,
    trig_mode: TrigMode,
) -> (f64, f64) {
    let dist_sq = strafe * strafe + forward * forward;
    if dist_sq >= 1.0e-4 {
        let mut dist = dist_sq.sqrt();
        if dist < 1.0 {
            dist = 1.0;
        }
        let scale = friction / dist;
        strafe *= scale;
        forward *= scale;
        let (sin, cos) = trig_mode.sin_cos_deg(yaw_deg);
        (
            vx + strafe * cos - forward * sin,
            vz + forward * cos + strafe * sin,
        )
    } else {
        (vx, vz)
    }
}

/// Exact vanilla `Entity::moveFlying(strafe, forward, friction)` acceleration step (`TrigMode::Vanilla`).
#[inline]
pub fn move_flying(
    vx: f64,
    vz: f64,
    strafe: f64,
    forward: f64,
    friction: f64,
    yaw_deg: f32,
) -> (f64, f64) {
    move_flying_with_trig(vx, vz, strafe, forward, friction, yaw_deg, TrigMode::Vanilla)
}

/// Returns `true` if `loc` has finite coordinates within the Minecraft world border.
#[inline]
fn location_is_valid(loc: &Location) -> bool {
    loc.x.is_finite()
        && loc.y.is_finite()
        && loc.z.is_finite()
        && loc.yaw.is_finite()
        && loc.pitch.is_finite()
        && loc.x.abs() <= MAX_WORLD_COORD
        && loc.y.abs() <= MAX_WORLD_COORD
        && loc.z.abs() <= MAX_WORLD_COORD
}

/// Returns the protocol-specific velocity zero-clamp threshold (`0.005` on `1.8.9`, `0.003` on `1.9+`).
#[inline]
const fn zero_clamp_threshold(protocol: i32) -> f64 {
    if protocol < PROTOCOL_1_9 {
        MC_ZERO_CLAMP_1_8
    } else {
        MC_ZERO_CLAMP_1_9
    }
}

/// Applies vanilla per-axis velocity zero-clamping.
#[inline]
fn clamp_near_zero(v: f64, threshold: f64) -> f64 {
    if !v.is_finite() || v.abs() < threshold {
        0.0
    } else {
        v
    }
}

/// Returns `true` if the block at `pos` in `cache` is climbable for `protocol`
/// (ladders, vines, and on MC `1.9+` / `protocol >= 107` an open trapdoor above a ladder).
#[inline]
fn is_climbable_in_cache(cache: &LocalWorldCache, pos: BlockPos, protocol: i32) -> bool {
    let state = cache.get_or_air(pos);
    if is_climbable(state) {
        return true;
    }
    if protocol >= PROTOCOL_1_9
        && matches!(state.block_id(), block::TRAPDOOR | block::IRON_TRAPDOOR)
        && (state.metadata() & 0x04) != 0
    {
        let below = cache.get_or_air(BlockPos::new(pos.x, pos.y - 1, pos.z));
        return below.block_id() == block::LADDER;
    }
    false
}

/// Returns `true` if `state` is a thin floor overlay (carpet, snow layer, pressure plate) where
/// `1.8.9` reads slipperiness from the block beneath (`floor(min_y) - 1`).
#[inline]
const fn is_thin_floor_overlay(state: BlockState) -> bool {
    matches!(
        state.block_id(),
        block::CARPET
            | block::SNOW_LAYER
            | block::STONE_PRESSURE_PLATE
            | block::WOODEN_PRESSURE_PLATE
            | block::LIGHT_WEIGHTED_PRESSURE_PLATE
            | block::HEAVY_WEIGHTED_PRESSURE_PLATE
    )
}

/// Returns the minimum angular distance (in `[0.0, 22.5]` degrees) between `yaw_diff` and the
/// nearest discrete 8-way WASD heading (multiples of `45°`).
#[inline]
fn min_wasd_angle_offset(yaw_diff: f64) -> f64 {
    let rem = yaw_diff.abs().rem_euclid(45.0);
    rem.min(45.0 - rem)
}

/// Returns the exact vanilla fluid surface Y-coordinate for a water block at `pos`:
/// `pos.y + 1.0` if another water block sits directly above `pos`, otherwise
/// `pos.y + (8 - level) / 9.0` (with `level == 0 || level >= 8` -> `8.0 / 9.0 = 0.8889`).
#[inline]
fn water_block_surface_y(cache: &LocalWorldCache, pos: BlockPos, state: BlockState) -> f64 {
    let above = cache.get_or_air(BlockPos::new(pos.x, pos.y + 1, pos.z));
    if matches!(above.block_id(), block::FLOWING_WATER | block::WATER) {
        return f64::from(pos.y) + 1.0;
    }
    let level = state.metadata();
    let height = if level == 0 || level >= 8 {
        8.0 / 9.0
    } else {
        f64::from(8 - level) / 9.0
    };
    f64::from(pos.y) + height
}

/// Computes vanilla surface properties (`slip`, `alt_slip`, `soul_sand`, `ice`, `slime`, `bed_1_12`)
/// for `aabb` using exact version-specific `getVelocityAffectingPos` and Soul Sand rules.
fn probe_surface(
    cache: &LocalWorldCache,
    aabb: Aabb,
    on_ground: bool,
    protocol: i32,
) -> SurfaceProps {
    let cx = (aabb.min_x + aabb.max_x) * 0.5;
    let cz = (aabb.min_z + aabb.max_z) * 0.5;
    let bx_c = cx.floor() as i32;
    let bz_c = cz.floor() as i32;
    // `min_y - 0.05` resolves both full cubes (`64.0 -> 63`) and partial blocks (`bed 64.5625 -> 64`, `soul_sand 64.875 -> 64`).
    let by_surface = (aabb.min_y - 0.05).floor() as i32;
    // Exact version-specific `getVelocityAffectingPos`:
    // - `< 1.15` (`protocol < 573`): `floor(min_y) - 1`
    // - `>= 1.15` (`protocol >= 573`): `floor(min_y - 0.500001)`
    // Slabs, stairs, trapdoors, carpets, and (on `< 1.15`) soul sand atop Ice inherit `0.98` slipperiness.
    let by_vel = if protocol < PROTOCOL_1_15 {
        (aabb.min_y.floor() as i32).saturating_sub(1)
    } else {
        (aabb.min_y - 0.500001).floor() as i32
    };
    let by_feet = aabb.min_y.floor() as i32;
    // Exact vanilla `Entity::moveEntity` `block.onLanded` probe at `floor(posY - 0.20000000298023224)`
    // (captures Slime beneath closed bottom trapdoors / carpets / snow layers without triggering
    // phantom bed bounces when only the player's toe clips a bed edge).
    let by_landed = (aabb.min_y - 0.20000000298023224).floor() as i32;

    let center_state = cache.get_or_air(BlockPos::new(bx_c, by_surface, bz_c));
    let center_vel_state = if by_vel == by_surface {
        center_state
    } else {
        cache.get_or_air(BlockPos::new(bx_c, by_vel, bz_c))
    };
    let landed_state = if by_landed == by_surface {
        center_state
    } else {
        cache.get_or_air(BlockPos::new(bx_c, by_landed, bz_c))
    };

    let mut on_slime = is_slime(landed_state);
    let mut on_bed_1_12 = protocol >= PROTOCOL_1_12 && landed_state.block_id() == block::BED;

    let center_has_support = block_collision_top_y_for_protocol(center_state, protocol)
        .is_some_and(|top_y| f64::from(by_surface) + top_y >= aabb.min_y - 0.06);
    let center_is_overlay = is_thin_floor_overlay(center_state);
    let center_no_support = !center_has_support && !center_is_overlay;

    // Exact Soul Sand `0.4x`:
    // - `< 1.15` (`protocol < 573`): `doBlockCollisions` only triggers when `aabb.contract(0.001)`
    //   intersects a Soul Sand voxel AND `min_y <= block_y + 0.875 + 1e-4`.
    // - `>= 1.15` (`protocol >= 573`): `getBlockSpeedFactor` probes `floor(min_y)` and
    //   `getVelocityAffectingPos` (`floor(min_y - 0.500001)`), including jump-off ticks.
    let mut on_soul_sand = if protocol >= PROTOCOL_1_15 {
        let feet_state = cache.get_or_air(BlockPos::new(bx_c, by_feet, bz_c));
        is_soul_sand(feet_state) || is_soul_sand(center_vel_state)
    } else {
        let by_ss = (aabb.min_y + 0.001).floor() as i32;
        if aabb.min_y <= f64::from(by_ss) + 0.875 + 1e-4 {
            let min_bx = (aabb.min_x + 0.001).floor() as i32;
            let max_bx = (aabb.max_x - 0.001).floor() as i32;
            let min_bz = (aabb.min_z + 0.001).floor() as i32;
            let max_bz = (aabb.max_z - 0.001).floor() as i32;
            let mut hit = false;
            'ss: for bx in min_bx..=max_bx {
                for bz in min_bz..=max_bz {
                    if is_soul_sand(cache.get_or_air(BlockPos::new(bx, by_ss, bz))) {
                        hit = true;
                        break 'ss;
                    }
                }
            }
            hit
        } else {
            false
        }
    };

    let corners = [
        (aabb.min_x + 1e-4, aabb.min_z + 1e-4),
        (aabb.max_x - 1e-4, aabb.min_z + 1e-4),
        (aabb.min_x + 1e-4, aabb.max_z - 1e-4),
        (aabb.max_x - 1e-4, aabb.max_z - 1e-4),
    ];

    let mut on_ice_surface = false;
    let mut any_corner_supported = false;
    let mut alt_raw_slip: Option<f32> = None;

    let primary_raw_slip: f32 = if protocol < PROTOCOL_1_20 {
        // `< 1.20` (`protocol < 763`): sample center `(floor(x), by_vel, floor(z))`; if any foot
        // corner has a different slipperiness on an edge tick, expose `alt_slip` so both
        // `{center_slip, corner_slip}` are tested without false-flagging ice-edge transitions.
        let center_slip = block_slipperiness(center_vel_state);
        on_ice_surface = is_ice(center_vel_state);
        for (px, pz) in corners {
            let bx = px.floor() as i32;
            let bz = pz.floor() as i32;
            if bx == bx_c && bz == bz_c {
                continue;
            }
            if center_no_support {
                let st_surf = cache.get_or_air(BlockPos::new(bx, by_surface, bz));
                let corner_supports = block_collision_top_y_for_protocol(st_surf, protocol)
                    .is_some_and(|top_y| f64::from(by_surface) + top_y >= aabb.min_y - 0.06);
                if corner_supports || is_thin_floor_overlay(st_surf) {
                    any_corner_supported = true;
                }
            }
            let c_vel_state = cache.get_or_air(BlockPos::new(bx, by_vel, bz));
            let c_slip = block_slipperiness(c_vel_state);
            if (c_slip - center_slip).abs() > 1e-4 {
                alt_raw_slip = Some(alt_raw_slip.map_or(c_slip, |prev| prev.max(c_slip)));
            }
            if landed_state.is_air() && protocol >= PROTOCOL_1_12 {
                let lst = cache.get_or_air(BlockPos::new(bx, by_landed, bz));
                if lst.block_id() == block::BED {
                    on_bed_1_12 = true;
                }
                if is_slime(lst) {
                    on_slime = true;
                }
            }
        }
        center_slip
    } else {
        // Exact vanilla `1.20+` `mainSupportingBlockPos` center-first slipperiness rule:
        // read `by_vel = floor(min_y - 0.500001)` from center FIRST when supported; fall back to
        // scanning the 4 foot corners ONLY when the center block has no support.
        let mut max_raw_slip: f32 = if !center_no_support {
            on_ice_surface = is_ice(center_vel_state);
            block_slipperiness(center_vel_state)
        } else {
            0.0
        };
        for (px, pz) in corners {
            let bx = px.floor() as i32;
            let bz = pz.floor() as i32;
            if bx == bx_c && bz == bz_c {
                continue;
            }
            let st_surf = cache.get_or_air(BlockPos::new(bx, by_surface, bz));
            if center_no_support && !st_surf.is_air() {
                let corner_supports = block_collision_top_y_for_protocol(st_surf, protocol)
                    .is_some_and(|top_y| f64::from(by_surface) + top_y >= aabb.min_y - 0.06);
                let corner_overlay = is_thin_floor_overlay(st_surf);
                if corner_supports || corner_overlay {
                    any_corner_supported = true;
                    let c_vel_state = cache.get_or_air(BlockPos::new(bx, by_vel, bz));
                    if is_ice(c_vel_state) {
                        on_ice_surface = true;
                    }
                    if is_soul_sand(c_vel_state) {
                        on_soul_sand = true;
                    }
                    max_raw_slip = max_raw_slip.max(block_slipperiness(c_vel_state));
                }
            }
            // Exact vanilla `1.20+` `mainSupportingBlockPos` edge-landing on Bed / Slime:
            // when center at `by_landed` has no support (air or lower block), probe the 4 foot corners.
            if landed_state.is_air() || center_no_support {
                let lst = cache.get_or_air(BlockPos::new(bx, by_landed, bz));
                if lst.block_id() == block::BED {
                    on_bed_1_12 = true;
                }
                if is_slime(lst) {
                    on_slime = true;
                }
            }
        }
        if max_raw_slip > 0.0 {
            max_raw_slip
        } else {
            0.6
        }
    };

    let slip = if on_ground {
        f64::from(primary_raw_slip) * MC_AIR_SLIP
    } else {
        MC_AIR_SLIP
    };
    let alt_slip = if on_ground {
        alt_raw_slip.map(|s| f64::from(s) * MC_AIR_SLIP)
    } else {
        None
    };

    SurfaceProps {
        slip,
        alt_slip,
        on_soul_sand,
        on_ice: on_ground && on_ice_surface,
        on_slime,
        on_bed_1_12,
        center_no_support,
        any_corner_supported,
    }
}

/// Detects all player mediums (`water`, `lava`, `web`, `ladder`, `soul_sand`, `ice`, `slime`, `bed`)
/// at `start_aabb` using only stack [`LocalWorldCache`] lookups.
fn detect_medium(
    cache: &LocalWorldCache,
    start_aabb: Aabb,
    was_on_ground: bool,
    protocol: i32,
) -> (MediumState, SurfaceProps) {
    let mut m = MediumState::default();

    // 1. Water: exact fluid surface height `(8 - level) / 9.0` (level `0` or `>= 8` -> `8/9`).
    //    On `protocol < 393` (`1.8.9`–`1.12.2`), apply vanilla `contract(0.001, 0.401, 0.001)`
    //    for strict `in_water` so shallow flowing water (`level 5..7`, surface `<= 0.333`) does
    //    not falsely force water physics; also detect surface-voxel contact in `deflate(0.001)`
    //    (`in_shallow_or_surface_water`) for water-entry / shoreline-exit transitions while
    //    keeping Jesus (`min_y >= by + 1.0`) strictly out of water.
    //    On `protocol >= 393` (`1.13`–`26.4.1`), apply `deflate(0.001)` and track exact `water_height`.
    let loose_water_min_y = start_aabb.min_y + 0.001;
    let loose_water_max_y = (start_aabb.max_y - 0.001).max(loose_water_min_y + 1e-4);
    let loose_water_box = Aabb::new(
        start_aabb.min_x + 0.001,
        loose_water_min_y,
        start_aabb.min_z + 0.001,
        start_aabb.max_x - 0.001,
        loose_water_max_y,
        start_aabb.max_z - 0.001,
    );
    let strict_water_min_y = if protocol < PROTOCOL_1_13 {
        start_aabb.min_y + 0.401
    } else {
        loose_water_min_y
    };
    scan_aabb_blocks(cache, loose_water_box, |pos, state| {
        if matches!(state.block_id(), block::FLOWING_WATER | block::WATER) {
            let surface_y = water_block_surface_y(cache, pos, state);
            if surface_y >= strict_water_min_y {
                m.in_water = true;
                let submergence = (surface_y - start_aabb.min_y).max(0.0);
                if submergence > m.water_height {
                    m.water_height = submergence;
                }
                if state.block_id() == block::FLOWING_WATER || state.metadata() != 0 {
                    m.has_flowing_water = true;
                }
            } else {
                m.in_shallow_or_surface_water = true;
                if state.block_id() == block::FLOWING_WATER || state.metadata() != 0 {
                    m.has_flowing_water = true;
                }
            }
        }
    });

    // 2. Lava: horizontal inset `0.001..0.1` and vertical inset `0.001` (matches shoreline exit).
    let lava_min_y = start_aabb.min_y + 0.001;
    let lava_max_y = (start_aabb.max_y - 0.001).max(lava_min_y + 1e-4);
    let lava_box = Aabb::new(
        start_aabb.min_x + 0.001,
        lava_min_y,
        start_aabb.min_z + 0.001,
        start_aabb.max_x - 0.001,
        lava_max_y,
        start_aabb.max_z - 0.001,
    );
    scan_aabb_blocks(cache, lava_box, |_pos, state| {
        if matches!(state.block_id(), block::FLOWING_LAVA | block::LAVA) {
            m.in_lava = true;
        }
    });

    // 3. Cobweb: vanilla `doBlockCollisions` inset `0.001` on all axes.
    let web_box = Aabb::new(
        start_aabb.min_x + 0.001,
        start_aabb.min_y + 0.001,
        start_aabb.min_z + 0.001,
        start_aabb.max_x - 0.001,
        start_aabb.max_y - 0.001,
        start_aabb.max_z - 0.001,
    );
    scan_aabb_blocks(cache, web_box, |_pos, state| {
        if is_web(state) {
            m.in_web = true;
        }
    });

    // 4. Ladder/Vine (and 1.9+ open trapdoor above ladder) at feet center.
    let cx = (start_aabb.min_x + start_aabb.max_x) * 0.5;
    let cz = (start_aabb.min_z + start_aabb.max_z) * 0.5;
    let feet_pos = BlockPos::new(
        cx.floor() as i32,
        start_aabb.min_y.floor() as i32,
        cz.floor() as i32,
    );
    m.in_ladder = is_climbable_in_cache(cache, feet_pos, protocol);

    // 5. Head submerged in water (used for 1.13+ pitch swimming).
    let head_pos = BlockPos::new(
        cx.floor() as i32,
        (start_aabb.max_y - 0.1).floor() as i32,
        cz.floor() as i32,
    );
    let head_state = cache.get_or_air(head_pos);
    m.head_in_water = matches!(head_state.block_id(), block::FLOWING_WATER | block::WATER);

    // 6. Feet directly above / skimming liquid (for Jesus detection).
    let liq_probe = Aabb::new(
        start_aabb.min_x + 0.01,
        start_aabb.min_y - 0.25,
        start_aabb.min_z + 0.01,
        start_aabb.max_x - 0.01,
        start_aabb.min_y + 0.05,
        start_aabb.max_z - 0.01,
    );
    scan_aabb_blocks(cache, liq_probe, |_pos, state| {
        if is_liquid(state) {
            m.feet_over_liquid = true;
        }
    });

    // 7. Surface properties (slipperiness, soul sand, ice, slime, 1.12+ bed).
    let surface = probe_surface(cache, start_aabb, was_on_ground, protocol);
    m.on_soul_sand = surface.on_soul_sand;
    m.on_ice = surface.on_ice;
    m.on_slime = surface.on_slime;
    m.on_bed_1_12 = surface.on_bed_1_12;

    (m, surface)
}

/// Iterates every integer voxel cell intersecting `box_aabb` inside `cache` without allocating.
#[inline]
fn scan_aabb_blocks(
    cache: &LocalWorldCache,
    box_aabb: Aabb,
    mut f: impl FnMut(BlockPos, BlockState),
) {
    if cache.is_empty() {
        return;
    }
    let min_x = box_aabb.min_x.floor() as i32;
    let max_x = (box_aabb.max_x - 1e-9).floor() as i32;
    let min_y = box_aabb.min_y.floor() as i32;
    let max_y = (box_aabb.max_y - 1e-9).floor() as i32;
    let min_z = box_aabb.min_z.floor() as i32;
    let max_z = (box_aabb.max_z - 1e-9).floor() as i32;

    for by in min_y..=max_y {
        for bz in min_z..=max_z {
            for bx in min_x..=max_x {
                let pos = BlockPos::new(bx, by, bz);
                if let Some(state) = cache.get(pos) {
                    if !state.is_air() {
                        f(pos, state);
                    }
                }
            }
        }
    }
}

/// Collects 3D collision boxes for movement simulation inside `query`, reconciling unified
/// `block::LADDER` boxes already emitted by [`collect_collision_boxes`] without double-adding:
/// - Exempts any ladder box that already strictly intersects `start_aabb` (player already inside
///   the ladder voxel climbing vertically).
/// - Exempts any stacked ladder directly above (`stacked_ceiling`) or below (`stacked_floor`)
///   inside a continuous ladder column so climbing never snags on interior ladder faces.
/// - Filters out sealed interior sub-boxes of partial multi-box blocks (e.g., an upside-down
///   stair's lower half `[0..0.5]` capped by its intersecting top slab `[0.5..1.0]`).
fn collect_movement_boxes(
    cache: &LocalWorldCache,
    query: Aabb,
    start_aabb: Aabb,
    protocol: i32,
    out: &mut BoxList,
) {
    let mut raw_boxes = BoxList::new();
    collect_collision_boxes(cache, query, protocol, &mut raw_boxes);
    let raw_slice = raw_boxes.as_slice();
    for (i, &b) in raw_slice.iter().enumerate() {
        let pos = BlockPos::new(
            b.min_x.floor() as i32,
            b.min_y.floor() as i32,
            b.min_z.floor() as i32,
        );
        let state = cache.get_or_air(pos);
        if state.block_id() == block::LADDER && b == ladder_raycast_box(pos, state, protocol) {
            let in_col_xz = start_aabb.max_x > pos.x as f64
                && start_aabb.min_x < (pos.x + 1) as f64
                && start_aabb.max_z > pos.z as f64
                && start_aabb.min_z < (pos.z + 1) as f64;
            let overlaps_ladder_xz = start_aabb.max_x > b.min_x + 1e-4
                && start_aabb.min_x < b.max_x - 1e-4
                && start_aabb.max_z > b.min_z + 1e-4
                && start_aabb.min_z < b.max_z - 1e-4;
            let center_x = 0.5 * (start_aabb.min_x + start_aabb.max_x);
            let center_z = 0.5 * (start_aabb.min_z + start_aabb.max_z);
            let feet_state = cache.get_or_air(BlockPos::new(
                center_x.floor() as i32,
                start_aabb.min_y.floor() as i32,
                center_z.floor() as i32,
            ));
            let climbing_same_shaft = center_x.floor() as i32 == pos.x
                && center_z.floor() as i32 == pos.z
                && feet_state.block_id() == block::LADDER
                && (feet_state.metadata() & 0x07) == (state.metadata() & 0x07);
            let below = cache.get_or_air(BlockPos::new(pos.x, pos.y - 1, pos.z));
            let stacked_ceiling = in_col_xz
                && (!overlaps_ladder_xz || climbing_same_shaft)
                && b.min_y >= start_aabb.max_y - 1e-4
                && below.block_id() == block::LADDER
                && (below.metadata() & 0x07) == (state.metadata() & 0x07);
            let above = cache.get_or_air(BlockPos::new(pos.x, pos.y + 1, pos.z));
            let stacked_floor = in_col_xz
                && b.max_y <= start_aabb.min_y + 1e-4
                && above.block_id() == block::LADDER
                && (above.metadata() & 0x07) == (state.metadata() & 0x07);
            if stacked_ceiling || stacked_floor || start_aabb.intersects(&b) {
                continue;
            }
        }
        let low_is_subbox = (b.max_y - b.min_y) < 0.99;
        let sealed_under_intersecting_cap = low_is_subbox
            && raw_slice.iter().enumerate().any(|(j, b_up)| {
                i != j
                    && (b_up.max_y - b_up.min_y) < 0.99
                    && (b_up.min_y - b.max_y).abs() < 1e-7
                    && b_up.min_x <= b.min_x + 1e-7
                    && b_up.max_x >= b.max_x - 1e-7
                    && b_up.min_z <= b.min_z + 1e-7
                    && b_up.max_z >= b.max_z - 1e-7
                    && start_aabb.intersects(b_up)
            });
        if !sealed_under_intersecting_cap {
            out.push(b);
        }
    }
}

/// Returns `true` if `aabb` strictly intersects any box in `boxes`.
#[inline]
fn any_box_intersects(aabb: Aabb, boxes: &[Aabb]) -> bool {
    boxes.iter().any(|b| aabb.intersects(b))
}

/// Exact vanilla sneak edge-clamp (`Entity::moveEntity` sneaking back-off) preventing falling off ledges.
fn apply_sneak_edge_clamp(
    start_aabb: Aabb,
    mut dx: f64,
    mut dz: f64,
    step_height: f64,
    protocol: i32,
    boxes: &[Aabb],
) -> (f64, f64) {
    const STEP: f64 = 0.05;
    let drop = if protocol >= PROTOCOL_1_11 {
        step_height.max(0.6)
    } else {
        1.0
    };

    let mut guard = 0usize;
    while dx != 0.0
        && guard < 64
        && !any_box_intersects(start_aabb.offset(dx, -drop, 0.0), boxes)
    {
        if (-STEP..STEP).contains(&dx) {
            dx = 0.0;
        } else if dx > 0.0 {
            dx -= STEP;
        } else {
            dx += STEP;
        }
        guard += 1;
    }

    guard = 0;
    while dz != 0.0
        && guard < 64
        && !any_box_intersects(start_aabb.offset(0.0, -drop, dz), boxes)
    {
        if (-STEP..STEP).contains(&dz) {
            dz = 0.0;
        } else if dz > 0.0 {
            dz -= STEP;
        } else {
            dz += STEP;
        }
        guard += 1;
    }

    guard = 0;
    while dx != 0.0
        && dz != 0.0
        && guard < 64
        && !any_box_intersects(start_aabb.offset(dx, -drop, dz), boxes)
    {
        if (-STEP..STEP).contains(&dx) {
            dx = 0.0;
        } else if dx > 0.0 {
            dx -= STEP;
        } else {
            dx += STEP;
        }
        if (-STEP..STEP).contains(&dz) {
            dz = 0.0;
        } else if dz > 0.0 {
            dz -= STEP;
        } else {
            dz += STEP;
        }
        guard += 1;
    }

    (dx, dz)
}

/// Shared simulation context passed to [`simulate_candidate`] without heap allocation.
struct SimContext<'a> {
    start_aabb: Aabb,
    medium: MediumState,
    was_on_ground: bool,
    pre_slip: f64,
    sneaking: bool,
    sprinting: bool,
    prev_sprinting: bool,
    recent_sprint_for_jump: bool,
    allow_double_attack_slow: bool,
    prev_ceiling: bool,
    using_item_active: bool,
    speed_amp: u8,
    slow_amp: u8,
    jump_amp: u8,
    lev_amp: u8,
    slow_fall_amp: u8,
    yaw: f32,
    pitch: f32,
    step_height: f64,
    protocol: i32,
    x_first_collision: bool,
    pub trig_mode: TrigMode,
    require_sprinting_for_sprint_jump: bool,
    allow_analog_fallback: bool,
    boxes: &'a [Aabb],
    cache: &'a LocalWorldCache,
}

/// Exact vanilla `Entity::isOffsetPositionInLiquid(0, offset_y, 0)`: returns `true` when shifting
/// `aabb` vertically by `offset_y` is free of both solid collision boxes and liquid voxels.
#[inline]
fn is_offset_position_clear_of_solid_and_liquid(
    cache: &LocalWorldCache,
    aabb: Aabb,
    offset_y: f64,
    boxes: &[Aabb],
) -> bool {
    let shifted = aabb.offset(0.0, offset_y, 0.0);
    if any_box_intersects(shifted, boxes) {
        return false;
    }
    let inner = Aabb::new(
        shifted.min_x + 0.001,
        shifted.min_y + 0.001,
        shifted.min_z + 0.001,
        shifted.max_x - 0.001,
        shifted.max_y - 0.001,
        shifted.max_z - 0.001,
    );
    let mut hits_liquid = false;
    scan_aabb_blocks(cache, inner, |_pos, state| {
        if is_liquid(state) {
            hits_liquid = true;
        }
    });
    !hits_liquid
}

/// Computes post-collision upward velocity immediately after bouncing off a Slime or `1.12+` Bed
/// block (before end-of-tick gravity & vertical drag `(vy - g) * 0.98F`).
///
/// - `1.8.9–26.1` (`protocol < 776`): reflects pre-collision velocity directly (`Slime = 1.0`,
///   `1.12+ Bed = 0.66`).
/// - `26.2+` (`protocol >= 776`): advances vertical velocity over the fractional sub-tick fall
///   interval `t = clamp(col_dy / pre_col_vy, 0, 1)` with gravity `g_fall * t` and linear vertical
///   drag `1 - (1 - 0.98F) * t` before reflecting with `Slime = 1.0` or `Bed = 0.75`.
#[inline]
fn compute_bounce_post_col_vy(
    pre_col_vy: f64,
    col_dy: f64,
    g_fall: f64,
    on_slime: bool,
    protocol: i32,
) -> f64 {
    if protocol >= PROTOCOL_26_2 {
        let mult = if on_slime { 1.0 } else { 0.75 };
        // Unclamped below 0 down to `-1.0` so airborne step-up landings onto a bed (`col_dy > 0`
        // while `pre_col_vy < 0`) match vanilla `26.2+` sub-tick impact interpolation exactly.
        let t = if pre_col_vy < -1e-9 {
            (col_dy / pre_col_vy).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let v_impact = (pre_col_vy - g_fall * t) * (1.0 - (1.0 - MC_GRAVITY_DRAG) * t);
        -v_impact * mult
    } else {
        let mult = if on_slime { 1.0 } else { 0.66 };
        -pre_col_vy * mult
    }
}

/// Simulates a single candidate legal client tick using exact vanilla Minecraft physics.
#[allow(clippy::too_many_arguments)]
fn simulate_candidate(
    ctx: &SimContext<'_>,
    base_vx: f64,
    base_vy: f64,
    base_vz: f64,
    forward_raw: f64,
    strafe_raw: f64,
    sprint: bool,
    jump: bool,
    attack_slow_hits: u8,
    use_web: bool,
    swim_pitch_boost: u8,
) -> SimStep {
    let mut vx = base_vx;
    let mut vy = base_vy;
    let mut vz = base_vz;
    let col_protocol = if ctx.x_first_collision {
        PROTOCOL_1_13
    } else {
        ctx.protocol
    };

    for _ in 0..attack_slow_hits {
        vx *= 0.6;
        vz *= 0.6;
    }

    // Vanilla MovementInputFromOptions scaling (`* 0.98`, `* 0.3` sneak, `* 0.2` use_item).
    let mut forward = forward_raw * MC_INPUT_SCALE;
    let mut strafe = strafe_raw * MC_INPUT_SCALE;
    if ctx.sneaking {
        forward *= MC_SNEAK_SCALE;
        strafe *= MC_SNEAK_SCALE;
    }
    if ctx.using_item_active {
        forward *= MC_USE_ITEM_SCALE;
        strafe *= MC_USE_ITEM_SCALE;
    }

    // Pre-heading Jump (`EntityLivingBase::onLivingUpdate`).
    // On `1.13+` (`protocol >= 393`), grounded shallow water (`water_height <= 0.4`) performs
    // a full `+0.42` land jump instead of `+0.04` liquid swim-up!
    if jump {
        if ctx.medium.in_water {
            if ctx.protocol >= PROTOCOL_1_13
                && ctx.was_on_ground
                && ctx.medium.water_height <= 0.4
            {
                vy = MC_JUMP_VY + 0.1 * f64::from(ctx.jump_amp);
                if sprint {
                    let (sin, cos) = ctx.trig_mode.sin_cos_deg(ctx.yaw);
                    vx -= sin * MC_SPRINT_JUMP_BOOST;
                    vz += cos * MC_SPRINT_JUMP_BOOST;
                }
            } else {
                vy += MC_LIQUID_SWIM_UP;
            }
        } else if ctx.medium.in_lava {
            vy += MC_LIQUID_SWIM_UP;
        } else if ctx.was_on_ground {
            vy = MC_JUMP_VY + 0.1 * f64::from(ctx.jump_amp);
            if sprint {
                let (sin, cos) = ctx.trig_mode.sin_cos_deg(ctx.yaw);
                vx -= sin * MC_SPRINT_JUMP_BOOST;
                vz += cos * MC_SPRINT_JUMP_BOOST;
            }
        }
    }

    // Branch 1: Water
    if ctx.medium.in_water {
        // Exact vanilla `1.13–26.4.1` sprint-swimming look-pitch vertical thrust (`LivingEntity::travel`).
        if ctx.protocol >= PROTOCOL_1_13 && sprint {
            if swim_pitch_boost == 1 {
                let look_y = -ctx.trig_mode.sin_deg(ctx.pitch);
                let factor = if look_y < -0.2 { 0.085 } else { 0.06 };
                if look_y <= 0.0 || jump || ctx.medium.head_in_water {
                    vy += (look_y - vy) * factor;
                }
            } else if swim_pitch_boost == 2 {
                let look_y = -ctx.trig_mode.sin_deg(ctx.pitch);
                if look_y > 0.2 {
                    let target_vy = look_y * 0.22;
                    vy += (target_vy - vy) * 0.6;
                }
            }
        }
        (vx, vz) = move_flying_with_trig(vx, vz, strafe, forward, 0.02, ctx.yaw, ctx.trig_mode);

        let (move_x, move_y, move_z) = if use_web {
            (
                vx * MC_WEB_HORIZ_MULT,
                vy * MC_WEB_VERT_MULT,
                vz * MC_WEB_HORIZ_MULT,
            )
        } else {
            (vx, vy, vz)
        };

        let col = resolve_entity_collision_versioned(
            ctx.start_aabb,
            move_x,
            move_y,
            move_z,
            ctx.step_height,
            ctx.was_on_ground,
            ctx.boxes,
            col_protocol,
        );

        if use_web {
            vx = 0.0;
            vy = 0.0;
            vz = 0.0;
        } else {
            if col.collided_x {
                vx = 0.0;
            }
            if col.collided_y {
                vy = 0.0;
            }
            if col.collided_z {
                vz = 0.0;
            }
        }

        let h_drag = if ctx.protocol >= PROTOCOL_1_13 && sprint {
            0.9
        } else {
            0.8
        };
        let next_vx = vx * h_drag;
        let mut next_vy = if ctx.protocol >= PROTOCOL_1_13 {
            if sprint {
                // `1.13–26.4.1` sprint-swimming: vertical gravity is `0.0`.
                vy * 0.8
            } else {
                // `1.13–26.4.1` non-sprinting water gravity: `-0.005` (`0.08 / 16.0`) via
                // `LivingEntity::getFluidFallingAdjustedMovement`.
                let g_water = if ctx.slow_fall_amp > 0 && move_y <= 0.0 {
                    MC_SLOW_FALLING_GRAVITY / 16.0
                } else {
                    MC_GRAVITY / 16.0
                };
                let dragged = vy * 0.8;
                if move_y <= 0.0
                    && (dragged - 0.005).abs() >= 0.003
                    && (dragged - g_water).abs() < 0.003
                {
                    -0.003
                } else {
                    dragged - g_water
                }
            }
        } else {
            // `1.8.9–1.12.2` water gravity: `-0.02`.
            vy * 0.8 - 0.02
        };
        if col.collided_horizontally
            && is_offset_position_clear_of_solid_and_liquid(
                ctx.cache,
                col.final_aabb,
                0.6 - col.dy,
                ctx.boxes,
            )
        {
            next_vy = MC_SHORELINE_JUMP_VY;
        }
        let next_vz = vz * h_drag;
        return SimStep {
            col,
            next_vx,
            next_vy,
            next_vz,
            pre_col_vy: move_y,
            sneak_clamped: false,
        };
    }

    // Branch 2: Lava
    if ctx.medium.in_lava {
        (vx, vz) = move_flying_with_trig(vx, vz, strafe, forward, 0.02, ctx.yaw, ctx.trig_mode);
        let (move_x, move_y, move_z) = if use_web {
            (
                vx * MC_WEB_HORIZ_MULT,
                vy * MC_WEB_VERT_MULT,
                vz * MC_WEB_HORIZ_MULT,
            )
        } else {
            (vx, vy, vz)
        };
        let col = resolve_entity_collision_versioned(
            ctx.start_aabb,
            move_x,
            move_y,
            move_z,
            ctx.step_height,
            ctx.was_on_ground,
            ctx.boxes,
            col_protocol,
        );
        if use_web {
            vx = 0.0;
            vy = 0.0;
            vz = 0.0;
        } else {
            if col.collided_x {
                vx = 0.0;
            }
            if col.collided_y {
                vy = 0.0;
            }
            if col.collided_z {
                vz = 0.0;
            }
        }
        let next_vx = vx * 0.5;
        let mut next_vy = vy * 0.5 - 0.02;
        if col.collided_horizontally
            && is_offset_position_clear_of_solid_and_liquid(
                ctx.cache,
                col.final_aabb,
                0.6 - col.dy,
                ctx.boxes,
            )
        {
            next_vy = MC_SHORELINE_JUMP_VY;
        }
        let next_vz = vz * 0.5;
        return SimStep {
            col,
            next_vx,
            next_vy,
            next_vz,
            pre_col_vy: move_y,
            sneak_clamped: false,
        };
    }

    // Branch 3: Normal Ground / Air / Ladder / Cobweb
    // On `protocol < 761` (`1.8.9–1.19.2`), `jumpMovementFactor` updates AFTER `moveEntityWithHeading`,
    // so when `ctx.prev_sprinting` was true on the previous tick, airborne `0.026` remains active
    // even if `forward_raw <= 0.0`.
    let friction = if ctx.was_on_ground {
        let move_speed = MC_BASE_MOVE_SPEED
            * (1.0 + 0.2 * f64::from(ctx.speed_amp))
            * (1.0 - 0.15 * f64::from(ctx.slow_amp)).max(0.0)
            * if sprint && forward_raw > 0.0 {
                MC_SPRINT_MULT
            } else {
                1.0
            };
        move_speed * (MC_GROUND_FRICTION_NUMERATOR / (ctx.pre_slip * ctx.pre_slip * ctx.pre_slip))
    } else if sprint
        && (forward_raw > 0.0 || (ctx.protocol < PROTOCOL_1_19_3 && ctx.prev_sprinting))
    {
        MC_AIR_SPRINT_FRICTION
    } else {
        MC_AIR_FRICTION
    };

    (vx, vz) = move_flying_with_trig(vx, vz, strafe, forward, friction, ctx.yaw, ctx.trig_mode);

    // Ladder / Vine clamps before `moveEntity`:
    // Do NOT overwrite a legitimate ground jump (`vy = 0.42`) to `0.2` before `moveEntity`;
    // ladder climb `vy = 0.2` applies AFTER collision (horizontal wall press or `1.14+` jump).
    if ctx.medium.in_ladder {
        vx = vx.clamp(-0.15, 0.15);
        vz = vz.clamp(-0.15, 0.15);
        if vy < -0.15 {
            vy = -0.15;
        }
        if ctx.sneaking && vy < 0.0 {
            vy = 0.0;
        }
    }

    // Cobweb displacement scaling before `moveEntity`.
    let (mut move_x, move_y, mut move_z) = if use_web {
        (
            vx * MC_WEB_HORIZ_MULT,
            vy * MC_WEB_VERT_MULT,
            vz * MC_WEB_HORIZ_MULT,
        )
    } else {
        (vx, vy, vz)
    };

    // Sneak edge-clamp on ground.
    let mut sneak_clamped = false;
    if ctx.was_on_ground && ctx.sneaking && !use_web && move_y <= 0.0 {
        let (clamped_x, clamped_z) = apply_sneak_edge_clamp(
            ctx.start_aabb,
            move_x,
            move_z,
            ctx.step_height,
            ctx.protocol,
            ctx.boxes,
        );
        if (clamped_x - move_x).abs() > 1e-9 || (clamped_z - move_z).abs() > 1e-9 {
            sneak_clamped = true;
        }
        move_x = clamped_x;
        move_z = clamped_z;
    }

    let pre_col_vy = vy;
    let col = resolve_entity_collision_versioned(
        ctx.start_aabb,
        move_x,
        move_y,
        move_z,
        ctx.step_height,
        ctx.was_on_ground,
        ctx.boxes,
        col_protocol,
    );

    let post_surface = probe_surface(ctx.cache, col.final_aabb, col.collided_ground, ctx.protocol);

    // Post-collision velocity updates.
    if use_web {
        vx = 0.0;
        vy = 0.0;
        vz = 0.0;
    } else {
        if col.collided_x {
            vx = 0.0;
        }
        if col.collided_z {
            vz = 0.0;
        }
        if col.collided_y {
            let bounce_impact = (!ctx.was_on_ground && pre_col_vy < -0.01) || pre_col_vy < -0.08;
            if col.collided_ground
                && !ctx.sneaking
                && bounce_impact
                && (post_surface.on_slime || post_surface.on_bed_1_12)
            {
                let g_fall = if ctx.slow_fall_amp > 0 {
                    MC_SLOW_FALLING_GRAVITY
                } else {
                    MC_GRAVITY
                };
                vy = compute_bounce_post_col_vy(
                    pre_col_vy,
                    col.dy,
                    g_fall,
                    post_surface.on_slime,
                    ctx.protocol,
                );
            } else {
                vy = 0.0;
            }
        }
        let post_cx = (col.final_aabb.min_x + col.final_aabb.max_x) * 0.5;
        let post_cz = (col.final_aabb.min_z + col.final_aabb.max_z) * 0.5;
        let post_in_ladder = ctx.medium.in_ladder
            && is_climbable_in_cache(
                ctx.cache,
                BlockPos::new(
                    post_cx.floor() as i32,
                    col.final_aabb.min_y.floor() as i32,
                    post_cz.floor() as i32,
                ),
                ctx.protocol,
            );
        if post_in_ladder
            && (col.collided_horizontally || (ctx.protocol >= PROTOCOL_1_14 && jump))
        {
            vy = 0.2;
        }
        if post_surface.on_soul_sand {
            vx *= 0.4;
            vz *= 0.4;
        }
        if col.collided_ground && post_surface.on_slime && !ctx.sneaking && pre_col_vy.abs() < 0.1 {
            let slime_d = 0.4 + pre_col_vy.abs() * 0.2;
            vx *= slime_d;
            vz *= slime_d;
        }
    }

    // End-of-tick gravity & horizontal drag for the next tick's carried velocity.
    let next_vy = if ctx.lev_amp > 0 {
        vy += (0.05 * f64::from(ctx.lev_amp) - vy) * 0.2;
        vy * MC_GRAVITY_DRAG
    } else {
        let g = if ctx.slow_fall_amp > 0 && vy <= 0.0 {
            MC_SLOW_FALLING_GRAVITY
        } else {
            MC_GRAVITY
        };
        (vy - g) * MC_GRAVITY_DRAG
    };

    // Exact vanilla `moveEntityWithHeading`: horizontal drag uses pre-move `slip`
    // (`0.546` when starting on ground, `0.91` when starting airborne).
    let next_vx = vx * ctx.pre_slip;
    let next_vz = vz * ctx.pre_slip;

    SimStep {
        col,
        next_vx,
        next_vy,
        next_vz,
        pre_col_vy: if use_web { move_y } else { pre_col_vy },
        sneak_clamped,
    }
}

/// Evaluates all legal input tuples `(forward, strafe, sprint, jump)` on top of a single
/// `(base_vx, base_vy, base_vz)` candidate and updates `best` when residual strictly improves.
#[allow(clippy::too_many_arguments)]
fn search_inputs_for_base(
    ctx: &SimContext<'_>,
    base: BaseVelCandidate,
    actual_dx: f64,
    actual_dy: f64,
    actual_dz: f64,
    allow_attack_slowdown: bool,
    force_attack_slowdown: bool,
    allow_web_exit: bool,
    best: &mut Option<BestEval>,
) {
    let can_jump = ctx.was_on_ground
        || ctx.medium.in_water
        || ctx.medium.in_lava
        || ctx.medium.in_ladder;

    let jump_modes: &[bool] = if can_jump { &[false, true] } else { &[false] };
    // During Jump Boost RTT arrival/expiry tails, client may jump with `jump_amp == 0` (`0.42`)
    // instead of the full boosted height (`0.42 + 0.1 * jump_amp`).
    let mut ctx_no_jump = SimContext { ..*ctx };
    ctx_no_jump.jump_amp = 0;
    // During Levitation / Slow Falling RTT expiry tails, client may already have normal gravity.
    let has_vert_potion = ctx.lev_amp > 0 || ctx.slow_fall_amp > 0;
    let mut ctx_no_vert_potion = SimContext { ..*ctx };
    ctx_no_vert_potion.lev_amp = 0;
    ctx_no_vert_potion.slow_fall_amp = 0;

    let web_modes: &[bool] = if ctx.medium.in_web {
        &[true]
    } else if allow_web_exit {
        &[false, true]
    } else {
        &[false]
    };
    let attack_modes: &[u8] = if force_attack_slowdown {
        if ctx.allow_double_attack_slow {
            &[1, 2]
        } else {
            &[1]
        }
    } else if allow_attack_slowdown {
        if ctx.allow_double_attack_slow {
            &[0, 1, 2]
        } else {
            &[0, 1]
        }
    } else {
        &[0]
    };

    for &use_web in web_modes {
        for &attack_slow in attack_modes {
            for &forward_raw in &[-1.0_f64, 0.0, 1.0] {
                for &strafe_raw in &[-1.0_f64, 0.0, 1.0] {
                    // Legal vanilla sprint invariant:
                    // - Forward sprinting when `forward_raw > 0` (ALLOWED alongside `attack_slow`
                    //   because vanilla `clickMouse()` runs `0.6x; setSprinting(false)` BEFORE
                    //   `onLivingUpdate()` re-sets `sprinting = true` when Ctrl/ToggleSprint is held).
                    // - Sprint-jump release (releasing W / tapping S on the exact jump tick after
                    //   `EntityLivingBase::jump()` adds `+0.2`).
                    // - Lagged `jumpMovementFactor` (`0.026`) on `protocol < 761` when `prev_sprinting`.
                    // - `1.13+` water sprint-swimming (`0.9` drag, `0.0` gravity) when `ctx.sprinting`.
                    let sprint_allowed_on_jump = !ctx.require_sprinting_for_sprint_jump
                        || ctx.sprinting
                        || ctx.recent_sprint_for_jump;
                    let can_lagged_air_sprint = !ctx.was_on_ground
                        && ctx.protocol < PROTOCOL_1_19_3
                        && ctx.prev_sprinting
                        && (forward_raw != 0.0 || strafe_raw != 0.0);
                    let can_sprint_always =
                        (forward_raw > 0.0 && !ctx.sneaking && !ctx.using_item_active)
                            || (ctx.medium.in_water
                                && ctx.protocol >= PROTOCOL_1_13
                                && ctx.sprinting)
                            || can_lagged_air_sprint;
                    let can_sprint_jump_release = ctx.was_on_ground
                        && actual_dy > 0.05
                        && !ctx.sneaking
                        && !ctx.using_item_active
                        && sprint_allowed_on_jump;
                    let sprint_modes: &[bool] = if can_sprint_always || can_sprint_jump_release {
                        // In 1.13+ water, `sprint` affects post-move drag (`0.9` vs `0.8`) and
                        // gravity (`0.0` vs `-0.005`), producing identical `col.dx/dy/dz` on tick T
                        // when `swim_pitch_boost == 0`. Prioritize `sprint = true` when sprinting so
                        // `0.9` drag and `0.0` gravity win ties.
                        if ctx.medium.in_water && ctx.protocol >= PROTOCOL_1_13 && ctx.sprinting {
                            &[true, false]
                        } else {
                            &[false, true]
                        }
                    } else {
                        &[false]
                    };

                    // On `protocol >= 770` (`1.21.5–26.4.1`), also allow normalized diagonal input
                    // (`forward != 0 && strafe != 0` divided by `SQRT_2`).
                    let diag_scales: &[f64] = if ctx.protocol >= PROTOCOL_1_21_5
                        && forward_raw != 0.0
                        && strafe_raw != 0.0
                    {
                        &[1.0, std::f64::consts::FRAC_1_SQRT_2]
                    } else {
                        &[1.0]
                    };

                    for &diag_scale in diag_scales {
                        let f_in = forward_raw * diag_scale;
                        let s_in = strafe_raw * diag_scale;
                        for &sprint in sprint_modes {
                            for &jump in jump_modes {
                                if sprint && !can_sprint_always && !jump {
                                    continue;
                                }
                                if sprint && jump && !sprint_allowed_on_jump {
                                    continue;
                                }
                                let step = simulate_candidate(
                                    ctx,
                                    base.vx,
                                    base.vy,
                                    base.vz,
                                    f_in,
                                    s_in,
                                    sprint,
                                    jump,
                                    attack_slow,
                                    use_web,
                                    0,
                                );
                                consider_eval(
                                    best,
                                    step,
                                    base.kind,
                                    actual_dx,
                                    actual_dy,
                                    actual_dz,
                                );

                                if jump && ctx.jump_amp > 0 && ctx.was_on_ground {
                                    let step_base_jump = simulate_candidate(
                                        &ctx_no_jump,
                                        base.vx,
                                        base.vy,
                                        base.vz,
                                        f_in,
                                        s_in,
                                        sprint,
                                        true,
                                        attack_slow,
                                        use_web,
                                        0,
                                    );
                                    consider_eval(
                                        best,
                                        step_base_jump,
                                        base.kind,
                                        actual_dx,
                                        actual_dy,
                                        actual_dz,
                                    );
                                }

                                if has_vert_potion && !jump {
                                    let step_no_pot = simulate_candidate(
                                        &ctx_no_vert_potion,
                                        base.vx,
                                        base.vy,
                                        base.vz,
                                        f_in,
                                        s_in,
                                        sprint,
                                        false,
                                        attack_slow,
                                        use_web,
                                        0,
                                    );
                                    consider_eval(
                                        best,
                                        step_no_pot,
                                        base.kind,
                                        actual_dx,
                                        actual_dy,
                                        actual_dz,
                                    );
                                }

                                // `1.13+` underwater sprint-swimming look-pitch vertical thrust.
                                if ctx.medium.in_water && ctx.protocol >= PROTOCOL_1_13 && sprint {
                                    for boost_mode in [1u8, 2u8] {
                                        let pitch_step = simulate_candidate(
                                            ctx,
                                            base.vx,
                                            base.vy,
                                            base.vz,
                                            f_in,
                                            s_in,
                                            sprint,
                                            jump,
                                            attack_slow,
                                            use_web,
                                            boost_mode,
                                        );
                                        consider_eval(
                                            best,
                                            pitch_step,
                                            base.kind,
                                            actual_dx,
                                            actual_dy,
                                            actual_dz,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Closed-form O(1) analog / partial controller input check (`forward, strafe in [-1.0..=1.0]`,
    // e.g. `forward = 0.5` or `strafe = ±0.6`). Disabled on knockback bases AND disabled during
    // active combat (`!ctx.allow_analog_fallback`) so Silent-Aim without MoveFix (moving along
    // `camera_yaw != packet_yaw`) cannot hide behind continuous 360° analog inputs!
    let is_kb_base = matches!(
        base.kind,
        BaseCandidateKind::ConfirmedKb(_) | BaseCandidateKind::PendingKb(_)
    );
    if ctx.allow_analog_fallback
        && !is_kb_base
        && best
            .as_ref()
            .is_none_or(|b| b.horiz_residual > BASE_RESIDUAL_TOL)
    {
        let (sin_y, cos_y) = ctx.trig_mode.sin_cos_deg(ctx.yaw);
        let input_scale = MC_INPUT_SCALE
            * if ctx.sneaking { MC_SNEAK_SCALE } else { 1.0 }
            * if ctx.using_item_active {
                MC_USE_ITEM_SCALE
            } else {
                1.0
            };
        if input_scale > 1e-6 {
            for &use_web in web_modes {
                for &attack_slow in attack_modes {
                    let mut bvx = base.vx;
                    let mut bvz = base.vz;
                    for _ in 0..attack_slow {
                        bvx *= 0.6;
                        bvz *= 0.6;
                    }
                    for &jump in jump_modes {
                        let sprint_opts: &[bool] = if !ctx.sneaking && !ctx.using_item_active {
                            &[false, true]
                        } else {
                            &[false]
                        };
                        for &sprint in sprint_opts {
                            let (jvx, jvz) = if jump
                                && ctx.was_on_ground
                                && sprint
                                && !ctx.medium.in_water
                                && !ctx.medium.in_lava
                            {
                                (
                                    bvx - sin_y * MC_SPRINT_JUMP_BOOST,
                                    bvz + cos_y * MC_SPRINT_JUMP_BOOST,
                                )
                            } else {
                                (bvx, bvz)
                            };
                            let friction = if ctx.medium.in_water || ctx.medium.in_lava {
                                0.02
                            } else if ctx.was_on_ground {
                                let move_speed = MC_BASE_MOVE_SPEED
                                    * (1.0 + 0.2 * f64::from(ctx.speed_amp))
                                    * (1.0 - 0.15 * f64::from(ctx.slow_amp)).max(0.0)
                                    * if sprint { MC_SPRINT_MULT } else { 1.0 };
                                move_speed
                                    * (MC_GROUND_FRICTION_NUMERATOR
                                        / (ctx.pre_slip * ctx.pre_slip * ctx.pre_slip))
                            } else if sprint {
                                MC_AIR_SPRINT_FRICTION
                            } else {
                                MC_AIR_FRICTION
                            };
                            if friction <= 1e-9 {
                                continue;
                            }
                            let web_div = if use_web { MC_WEB_HORIZ_MULT } else { 1.0 };
                            let dvx = actual_dx / web_div - jvx;
                            let dvz = actual_dz / web_div - jvz;
                            // Invert `move_flying`:
                            //   dvx = s_eff * cos - f_eff * sin
                            //   dvz = f_eff * cos + s_eff * sin
                            let s_eff = (dvx * cos_y + dvz * sin_y) / friction;
                            let f_eff = (-dvx * sin_y + dvz * cos_y) / friction;
                            let mut f_raw = (f_eff / input_scale).clamp(-1.0, 1.0);
                            let s_raw = (s_eff / input_scale).clamp(-1.0, 1.0);
                            if sprint && f_raw < 0.8 {
                                f_raw = 0.8;
                            }
                            let step = simulate_candidate(
                                ctx,
                                base.vx,
                                base.vy,
                                base.vz,
                                f_raw,
                                s_raw,
                                sprint,
                                jump,
                                attack_slow,
                                use_web,
                                0,
                            );
                            consider_eval(
                                best,
                                step,
                                base.kind,
                                actual_dx,
                                actual_dy,
                                actual_dz,
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Diagnostic probe for non-MoveFix Silent-Aim (`KillAura: SilentStrafe` / `SilentSprint`):
/// checks whether the player's horizontal acceleration `(actual_dx - vx, actual_dz - vz)` matches
/// exact vanilla walk/sprint/sprint-jump physics along an **unreported `camera_yaw != packet_yaw`**
/// (`horiz_residual <= 0.018`), while discrete WASD along `packet_yaw` failed (`> 0.022`).
///
/// Speed hacks fail this probe (`horiz_residual > 0.018`) and fall through to `Speed (Prediction)`.
#[allow(clippy::too_many_arguments)]
fn probe_silent_strafe_yaw(
    ctx: &SimContext<'_>,
    base: BaseVelCandidate,
    actual_dx: f64,
    actual_dy: f64,
    actual_dz: f64,
    allow_attack_slowdown: bool,
) -> Option<(BestEval, f64)> {
    let mut best: Option<BestEval> = None;
    let attack_modes: &[u8] = if allow_attack_slowdown {
        if ctx.allow_double_attack_slow {
            &[0, 1, 2]
        } else {
            &[0, 1]
        }
    } else {
        &[0]
    };
    let jump_modes: &[bool] = if ctx.was_on_ground {
        &[false, true]
    } else {
        &[false]
    };
    let sprint_modes: &[bool] = if !ctx.sneaking && !ctx.using_item_active {
        &[false, true]
    } else {
        &[false]
    };
    let mut matched_cam_yaw = f64::from(ctx.yaw);

    for &attack_slow in attack_modes {
        let mut bvx = base.vx;
        let mut bvz = base.vz;
        for _ in 0..attack_slow {
            bvx *= 0.6;
            bvz *= 0.6;
        }
        let acc_x = actual_dx - bvx;
        let acc_z = actual_dz - bvz;
        if acc_x.hypot(acc_z) <= 0.015 {
            continue;
        }
        let cam_yaw = (-acc_x).atan2(acc_z).to_degrees();
        let cam_ctx = SimContext {
            yaw: cam_yaw as f32,
            ..*ctx
        };
        for &sprint in sprint_modes {
            for &jump in jump_modes {
                let step = simulate_candidate(
                    &cam_ctx,
                    base.vx,
                    base.vy,
                    base.vz,
                    1.0,
                    0.0,
                    sprint,
                    jump,
                    attack_slow,
                    false,
                    0,
                );
                let prev_res = best.as_ref().map_or(f64::INFINITY, |b| b.residual);
                consider_eval(
                    &mut best,
                    step,
                    base.kind,
                    actual_dx,
                    actual_dy,
                    actual_dz,
                );
                if best.as_ref().is_some_and(|b| b.residual < prev_res) {
                    matched_cam_yaw = cam_yaw;
                }
            }
        }
    }

    best.map(|ev| (ev, matched_cam_yaw))
}

#[inline]
fn consider_eval(
    best: &mut Option<BestEval>,
    step: SimStep,
    base_kind: BaseCandidateKind,
    actual_dx: f64,
    actual_dy: f64,
    actual_dz: f64,
) {
    let rx = actual_dx - step.col.dx;
    let ry = actual_dy - step.col.dy;
    let rz = actual_dz - step.col.dz;
    let horiz_residual = (rx * rx + rz * rz).sqrt();
    let vert_residual = ry.abs();
    let residual = (rx * rx + ry * ry + rz * rz).sqrt();

    match best {
        None => {
            *best = Some(BestEval {
                residual,
                horiz_residual,
                vert_residual,
                step,
                base_kind,
                tied_collided_horizontally: step.col.collided_horizontally,
            });
        }
        Some(cur) => {
            if residual + 1e-9 < cur.residual {
                *best = Some(BestEval {
                    residual,
                    horiz_residual,
                    vert_residual,
                    step,
                    base_kind,
                    tied_collided_horizontally: step.col.collided_horizontally,
                });
            } else if (residual - cur.residual).abs() <= 1e-6 && step.col.collided_horizontally {
                cur.tied_collided_horizontally = true;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 3D Multi-Box Phase Check (`check_phase_3d`)
// ---------------------------------------------------------------------------

/// Computes the slightly shrunk player AABB (`0.02` inset on all axes) used by [`check_phase_3d`].
#[inline]
fn shrunk_phase_aabb(loc: &Location, pose_height: f64) -> Aabb {
    let h = pose_height.max(0.1);
    Aabb::new(
        loc.x - PLAYER_HALF_WIDTH + 0.02,
        loc.y + 0.08,
        loc.z - PLAYER_HALF_WIDTH + 0.02,
        loc.x + PLAYER_HALF_WIDTH - 0.02,
        loc.y + h - 0.02,
        loc.z + PLAYER_HALF_WIDTH - 0.02,
    )
}

/// Returns the per-axis penetration overlap `(ox, oy, oz)` if `a` and `b` strictly intersect.
#[inline]
fn aabb_overlap_axes(a: &Aabb, b: &Aabb) -> Option<(f64, f64, f64)> {
    let ox = a.max_x.min(b.max_x) - a.min_x.max(b.min_x);
    let oy = a.max_y.min(b.max_y) - a.min_y.max(b.min_y);
    let oz = a.max_z.min(b.max_z) - a.min_z.max(b.min_z);
    if ox > 0.0 && oy > 0.0 && oz > 0.0 {
        Some((ox, oy, oz))
    } else {
        None
    }
}

/// Returns `true` if `pos` was recently placed by the server within `grace_ms`.
#[inline]
fn is_recent_placed(
    recent_world_places: Option<&HashMap<BlockPos, u64>>,
    pos: BlockPos,
    now_ms: u64,
    grace_ms: u64,
) -> bool {
    let Some(map) = recent_world_places else {
        return false;
    };
    map.get(&pos)
        .is_some_and(|&ts| now_ms.saturating_sub(ts) <= grace_ms)
}

/// Collects all non-exempt 3D block collision boxes intersecting `query` into stack [`BoxList`]
/// (`0` heap allocations).
fn collect_phase_boxes(
    input: &PredictionInput<'_>,
    query: Aabb,
    start_aabb: Aabb,
    to_aabb: Aabb,
    out: &mut BoxList,
) {
    let cache = input.cache;
    if cache.is_empty() {
        return;
    }
    let min_pos = cache.min_pos();
    let (cdx, cdy, cdz) = cache.dims();
    let cache_max_x = min_pos.x.saturating_add(cdx as i32 - 1);
    let cache_max_y = min_pos.y.saturating_add(cdy as i32 - 1);
    let cache_max_z = min_pos.z.saturating_add(cdz as i32 - 1);

    let scan_min_x = (query.min_x.floor() as i32).max(min_pos.x);
    let scan_max_x = (query.max_x.floor() as i32).min(cache_max_x);
    let scan_min_y = (query.min_y.floor() as i32)
        .saturating_sub(1)
        .max(min_pos.y);
    let scan_max_y = (query.max_y.floor() as i32).min(cache_max_y);
    let scan_min_z = (query.min_z.floor() as i32).max(min_pos.z);
    let scan_max_z = (query.max_z.floor() as i32).min(cache_max_z);

    if scan_min_x > scan_max_x || scan_min_y > scan_max_y || scan_min_z > scan_max_z {
        return;
    }

    let get_neighbor = |p: BlockPos| cache.get_or_air(p);
    let mut scratch = BoxList::new();
    for by in scan_min_y..=scan_max_y {
        for bz in scan_min_z..=scan_max_z {
            for bx in scan_min_x..=scan_max_x {
                let pos = BlockPos::new(bx, by, bz);
                if !cache.is_pos_loaded(pos)
                    || is_recent_placed(
                        input.recent_world_places,
                        pos,
                        input.now_ms,
                        input.recent_place_grace_ms,
                    )
                {
                    continue;
                }
                let state = cache.get_or_air(pos);
                if state.is_air() {
                    continue;
                }
                if state.block_id() == block::LADDER {
                    let ladder_box = ladder_raycast_box(pos, state, input.protocol);
                    let in_ladder_slab = start_aabb.intersects(&ladder_box);
                    let in_col_xz = start_aabb.max_x > bx as f64
                        && start_aabb.min_x < (bx + 1) as f64
                        && start_aabb.max_z > bz as f64
                        && start_aabb.min_z < (bz + 1) as f64;
                    let to_overlaps_ladder_xz = to_aabb.max_x > ladder_box.min_x + 1e-4
                        && to_aabb.min_x < ladder_box.max_x - 1e-4
                        && to_aabb.max_z > ladder_box.min_z + 1e-4
                        && to_aabb.min_z < ladder_box.max_z - 1e-4;
                    let swept_min_x = start_aabb.min_x.min(to_aabb.min_x);
                    let swept_max_x = start_aabb.max_x.max(to_aabb.max_x);
                    let swept_min_z = start_aabb.min_z.min(to_aabb.min_z);
                    let swept_max_z = start_aabb.max_z.max(to_aabb.max_z);
                    let swept_overlaps_ladder_xz = swept_max_x > ladder_box.min_x + 1e-4
                        && swept_min_x < ladder_box.max_x - 1e-4
                        && swept_max_z > ladder_box.min_z + 1e-4
                        && swept_min_z < ladder_box.max_z - 1e-4;
                    let facing = state.metadata() & 0x07;
                    let below = cache.get_or_air(BlockPos::new(bx, by - 1, bz));
                    let above = cache.get_or_air(BlockPos::new(bx, by + 1, bz));
                    let same_below =
                        below.block_id() == block::LADDER && (below.metadata() & 0x07) == facing;
                    let same_above =
                        above.block_id() == block::LADDER && (above.metadata() & 0x07) == facing;
                    let in_y_window = start_aabb.max_y >= (by - 1) as f64
                        && input.prev_loc.y <= (by + 1) as f64 + 1e-4;
                    let traversing_stacked_shaft = in_col_xz
                        && !to_overlaps_ladder_xz
                        && !swept_overlaps_ladder_xz
                        && in_y_window
                        && ((same_below && input.to_loc.y >= input.prev_loc.y - 1e-4)
                            || (same_above && input.to_loc.y <= input.prev_loc.y + 1e-4));
                    if in_ladder_slab || traversing_stacked_shaft {
                        continue;
                    }
                }
                scratch.clear();
                push_block_collision_boxes(
                    pos,
                    state,
                    input.protocol,
                    get_neighbor,
                    &mut scratch,
                );
                for &b in scratch.as_slice() {
                    if query.intersects(&b) {
                        out.push(b);
                    }
                }
            }
        }
    }
}

/// Evaluates the exact 3D multi-box Phase & single-tick tunneling check and returns its
/// detailed [`Phase3dOutcome`] plus max penetration depth.
///
/// - Uses a `0.02`-inset player AABB (`pose_height` aware: `1.8` standing, `1.5` 1.14+ crouch,
///   `0.6` swim/crawl) against ALL exact 3D block boxes (doors, trapdoors, fences, walls,
///   fence gates, iron bars, glass panes, chests, stairs, slabs, beds, cauldrons, hoppers, etc.).
/// - Permits non-minimum-axis escape (`StillInside`) when an existing overlap shrinks along
///   any axis without deepening on any other axis.
/// - Sweeps axis-separated paths when `dist > 0.55` to block single-tick tunneling across
///   arbitrary thin or full walls.
pub fn check_phase_3d_detailed(
    player: &PlayerCheckData,
    input: &PredictionInput<'_>,
) -> (Phase3dOutcome, f64) {
    if !location_is_valid(&input.prev_loc) || !location_is_valid(&input.to_loc) {
        return (Phase3dOutcome::Clean, 0.0);
    }

    let eff_height = if player.sneaking {
        if input.protocol >= PROTOCOL_1_14 {
            input.pose_height.min(1.5)
        } else if input.protocol >= PROTOCOL_1_9 {
            input.pose_height.min(1.65)
        } else {
            input.pose_height
        }
    } else {
        input.pose_height
    };
    let prev_aabb = shrunk_phase_aabb(&input.prev_loc, eff_height);
    let to_aabb = shrunk_phase_aabb(&input.to_loc, eff_height);

    let dx = input.to_loc.x - input.prev_loc.x;
    let dy = input.to_loc.y - input.prev_loc.y;
    let dz = input.to_loc.z - input.prev_loc.z;
    let swept = prev_aabb.expand_coord(dx, dy, dz).expanded(0.05, 0.05, 0.05);

    let mut boxes = BoxList::new();
    collect_phase_boxes(input, swept, prev_aabb, to_aabb, &mut boxes);

    let mut to_has_hits = false;
    let mut any_new_hit = false;
    let mut new_hit_is_deep = false;
    let mut new_hit_max_depth = 0.0_f64;

    for b in boxes.as_slice() {
        let Some((ox, oy, oz)) = aabb_overlap_axes(&to_aabb, b) else {
            continue;
        };
        to_has_hits = true;
        let depth = ox.min(oy).min(oz);

        if let Some((pox, poy, poz)) = aabb_overlap_axes(&prev_aabb, b) {
            let any_axis_shrank = ox < pox - 1e-4 || oy < poy - 1e-4 || oz < poz - 1e-4;
            let any_axis_grew = ox > pox + 1e-4 || oy > poy + 1e-4 || oz > poz + 1e-4;
            let prev_depth = pox.min(poy).min(poz);
            if depth < prev_depth - 1e-4 || (any_axis_shrank && !any_axis_grew) {
                // Legitimate escape: overall penetration shrank, or a non-minimum axis shrank without deepening.
                continue;
            }
            if depth > prev_depth + 1e-4 || any_axis_grew {
                return (Phase3dOutcome::DeepPhase, depth);
            }
        } else {
            any_new_hit = true;
            new_hit_max_depth = new_hit_max_depth.max(depth);
            let bw = (b.max_x - b.min_x).max(1e-6);
            let bd = (b.max_z - b.min_z).max(1e-6);
            // Thin partial blocks (doors 0.1875, panes 0.125, fences/gates/walls 0.25) penetrated
            // through their thin axis are immediate DeepPhase; grazing a 1.0-wide cube edge with
            // `depth < 0.12` stays ShallowClip (buffered 1 tick).
            let thin_x = bw < 0.55 && ox <= oz && ox <= oy && ox >= bw * 0.45;
            let thin_z = bd < 0.55 && oz <= ox && oz <= oy && oz >= bd * 0.45;
            if depth >= 0.12 || thin_x || thin_z {
                new_hit_is_deep = true;
            }
        }
    }

    if any_new_hit {
        let outcome = if new_hit_is_deep {
            Phase3dOutcome::DeepPhase
        } else {
            Phase3dOutcome::ShallowClip
        };
        return (outcome, new_hit_max_depth);
    }

    let clean_or_inside = if to_has_hits {
        Phase3dOutcome::StillInside
    } else {
        Phase3dOutcome::Clean
    };

    // Single-tick wall tunneling check (`dist > 0.55`): verify at least one axis-separated
    // polyline from `prev_loc` to `to_loc` avoids entering any new 3D collision box.
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    if dist > 0.55 {
        let segment_clear = |a: Location, b: Location| -> bool {
            let sdx = b.x - a.x;
            let sdy = b.y - a.y;
            let sdz = b.z - a.z;
            let sdist = (sdx * sdx + sdy * sdy + sdz * sdz).sqrt();
            if sdist <= 1e-6 {
                return true;
            }
            // Step spacing `0.15` guarantees even a `0.125`-thick glass pane cannot be skipped
            // (shrunk player width `0.56` + pane `0.125` = `0.685 >> 0.15`).
            let steps = ((sdist / 0.15).ceil() as usize).clamp(2, 64);
            for i in 1..=steps {
                let t = (i as f64) / (steps as f64);
                let mid = Location::new(
                    a.x + sdx * t,
                    a.y + sdy * t,
                    a.z + sdz * t,
                    input.to_loc.yaw,
                    input.to_loc.pitch,
                    input.to_loc.on_ground,
                );
                let mid_aabb = shrunk_phase_aabb(&mid, eff_height);
                for box_ref in boxes.as_slice() {
                    if aabb_overlap_axes(&prev_aabb, box_ref).is_some() {
                        continue;
                    }
                    if aabb_overlap_axes(&mid_aabb, box_ref).is_some() {
                        return false;
                    }
                }
            }
            true
        };
        let polyline_clear =
            |pts: &[Location]| -> bool { pts.windows(2).all(|w| segment_clear(w[0], w[1])) };
        let mk = |x, y, z| {
            Location::new(
                x,
                y,
                z,
                input.to_loc.yaw,
                input.to_loc.pitch,
                input.to_loc.on_ground,
            )
        };
        let p = input.prev_loc;
        let t = input.to_loc;

        let step_clear = p.on_ground && t.y > p.y && {
            let sy = p.y + input.step_height.clamp(0.0, 0.65);
            polyline_clear(&[p, mk(p.x, sy, p.z), mk(t.x, sy, p.z), mk(t.x, sy, t.z), t])
                || polyline_clear(&[p, mk(p.x, sy, p.z), mk(p.x, sy, t.z), mk(t.x, sy, t.z), t])
                || polyline_clear(&[p, mk(p.x, sy, p.z), mk(t.x, sy, t.z), t])
        };
        let any_clear = segment_clear(p, t)
            || polyline_clear(&[p, mk(p.x, t.y, p.z), mk(t.x, t.y, p.z), t])
            || polyline_clear(&[p, mk(p.x, t.y, p.z), mk(p.x, t.y, t.z), t])
            || polyline_clear(&[p, mk(t.x, p.y, p.z), mk(t.x, p.y, t.z), t])
            || polyline_clear(&[p, mk(p.x, p.y, t.z), mk(t.x, p.y, t.z), t])
            || step_clear;

        if !any_clear {
            return (Phase3dOutcome::DeepPhase, dist);
        }
    }

    (clean_or_inside, 0.0)
}

/// Runs the 3D multi-box Phase check and produces a [`MovementViolationKind::Phase`] finding on
/// clip or tunneling.
pub fn check_phase_3d(
    player: &PlayerCheckData,
    input: &PredictionInput<'_>,
) -> Option<MovementViolationKind> {
    let (outcome, depth) = check_phase_3d_detailed(player, input);
    match outcome {
        Phase3dOutcome::Clean | Phase3dOutcome::StillInside => None,
        Phase3dOutcome::ShallowClip => Some(MovementViolationKind::Phase {
            subcheck: "Clip3D",
            detail_en: format!("3D block clip depth={depth:.3}"),
            detail_zh: format!("三维碰撞箱穿模 depth={depth:.3}"),
            vl_weight: 1.0,
            is_deep: false,
        }),
        Phase3dOutcome::DeepPhase => Some(MovementViolationKind::Phase {
            subcheck: "Phase3D",
            detail_en: format!("3D block phase/tunnel depth={depth:.3}"),
            detail_zh: format!("三维穿墙/穿透碰撞箱 depth={depth:.3}"),
            vl_weight: 2.5,
            is_deep: true,
        }),
    }
}

// ---------------------------------------------------------------------------
// Exact GroundSpoof / NoFall Check (`check_ground_spoof`)
// ---------------------------------------------------------------------------

/// Returns `true` if a solid 3D block collision box sits adjacent horizontally to `aabb`
/// (within `0.55` blocks and overlapping the player's vertical span above `aabb.min_y`,
/// excluding flat pool floors strictly below the player's feet; used for vanilla water/lava
/// shoreline exit).
fn has_adjacent_solid_wall(cache: &LocalWorldCache, aabb: Aabb, protocol: i32) -> bool {
    let query = Aabb::new(
        aabb.min_x - 0.55,
        aabb.min_y + 1e-4,
        aabb.min_z - 0.55,
        aabb.max_x + 0.55,
        aabb.max_y - 0.05,
        aabb.max_z + 0.55,
    );
    let mut boxes = BoxList::new();
    collect_collision_boxes(cache, query, protocol, &mut boxes);
    boxes
        .as_slice()
        .iter()
        .any(|b| b.intersects(&query) && b.max_y > aabb.min_y + 1e-4 && b.min_y < aabb.max_y - 1e-4)
}

/// Returns `true` if `to_aabb` rests on top of at least one 3D collision box in `boxes`
/// within `vert_tol` below `to_aabb.min_y`, applying horizontal expansion `horiz_margin`
/// (positive expands `to_aabb` outward; negative shrinks `to_aabb` inward).
fn has_3d_box_support_with_margin(
    to_aabb: Aabb,
    boxes: &[Aabb],
    vert_tol: f64,
    horiz_margin: f64,
) -> bool {
    for b in boxes {
        if to_aabb.max_x + horiz_margin > b.min_x
            && to_aabb.min_x - horiz_margin < b.max_x
            && to_aabb.max_z + horiz_margin > b.min_z
            && to_aabb.min_z - horiz_margin < b.max_z
            && b.max_y >= to_aabb.min_y - vert_tol
            && b.max_y <= to_aabb.min_y + 1e-3
        {
            return true;
        }
    }
    false
}

/// Returns `true` if `to_aabb` rests on top of at least one 3D collision box in `boxes`
/// within `vert_tol` below `to_aabb.min_y`.
fn has_3d_box_support(to_aabb: Aabb, boxes: &[Aabb], vert_tol: f64) -> bool {
    has_3d_box_support_with_margin(to_aabb, boxes, vert_tol, 1e-4)
}

/// Returns the minimum vertical distance from `to_aabb.min_y` down to any supporting 3D box below
/// the player's horizontal footprint (`f64::INFINITY` if none in `boxes`).
fn vertical_gap_to_floor(to_aabb: Aabb, boxes: &[Aabb]) -> f64 {
    const H_EPS: f64 = 1e-4;
    let mut min_gap = f64::INFINITY;
    for b in boxes {
        if to_aabb.max_x > b.min_x - H_EPS
            && to_aabb.min_x < b.max_x + H_EPS
            && to_aabb.max_z > b.min_z - H_EPS
            && to_aabb.min_z < b.max_z + H_EPS
            && b.max_y <= to_aabb.min_y + 1e-3
        {
            let gap = (to_aabb.min_y - b.max_y).max(0.0);
            if gap < min_gap {
                min_gap = gap;
            }
        }
    }
    min_gap
}

/// Returns `true` if any block beneath `to_aabb` is in `recent_world_places`,
/// `player.recent_cancelled_place`, or an unloaded chunk.
fn has_recent_or_unloaded_support(
    player: &PlayerCheckData,
    input: &PredictionInput<'_>,
    to_aabb: Aabb,
) -> bool {
    let min_x = to_aabb.min_x.floor() as i32;
    let max_x = to_aabb.max_x.floor() as i32;
    let min_z = to_aabb.min_z.floor() as i32;
    let max_z = to_aabb.max_z.floor() as i32;
    let min_y = (to_aabb.min_y - 1.0).floor() as i32;
    let max_y = to_aabb.min_y.floor() as i32;
    let ghost_grace = input.recent_place_grace_ms.max(400);

    for by in min_y..=max_y {
        for bz in min_z..=max_z {
            for bx in min_x..=max_x {
                let pos = BlockPos::new(bx, by, bz);
                if !input.cache.is_pos_loaded(pos) {
                    return true;
                }
                if is_recent_placed(
                    input.recent_world_places,
                    pos,
                    input.now_ms,
                    input.recent_place_grace_ms,
                ) {
                    return true;
                }
                if player
                    .recent_cancelled_place
                    .iter()
                    .any(|&(p, ts)| p == pos && input.now_ms.saturating_sub(ts) <= ghost_grace)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Evaluates exact GroundSpoof / NoFall by comparing `to_loc.on_ground` against both
/// `predicted_ground` (`best.col.collided_ground`) and exact 3D box support within `1e-4`
/// below `to_aabb.min_y`.
///
/// Catches:
/// 1. Mid-air `on_ground = true` (hovering, ascending, or falling), with zero FP on
///    recently placed blocks, cancelled ghost blocks, unloaded chunks, and ceiling space-hold.
/// 2. Hard-landing `on_ground = false` on ANY solid surface (full cubes, slabs, stairs, edges,
///    beds, chests, soul sand, etc.).
/// 3. Flat walking NoGround (`on_ground = false` on solid ground).
#[allow(clippy::too_many_arguments)]
pub fn check_ground_spoof(
    player: &mut PlayerCheckData,
    input: &PredictionInput<'_>,
    to_aabb: Aabb,
    boxes: &[Aabb],
    predicted_ground: bool,
    collided_ceiling: bool,
    had_003_uncertainty: bool,
    in_special_medium: bool,
    actual_dy: f64,
    prev_vy: f64,
) -> Option<MovementViolationKind> {
    if input.is_flying || input.in_vehicle {
        player.ground_spoof_buffer = 0.0;
        return None;
    }

    let support_tol = if had_003_uncertainty {
        MC_UNCERTAINTY_003 + 1e-4
    } else {
        1e-4
    };
    let client_ground = input.to_loc.on_ground;
    // Expand horizontal support margin by `+0.03` ONLY when verifying `client_ground == true`
    // under `< 0.03` uncertainty (`GroundSpoofAir`); use shrunk horizontal bounds (`-1e-4`) when
    // checking `real_supported` for `!client_ground` (`NoFall`) so falling flush against a vertical
    // wall never falsely sees the wall block seam as a floor!
    let client_horiz_margin = if had_003_uncertainty {
        MC_UNCERTAINTY_003 + 1e-4
    } else {
        1e-4
    };
    let client_box_supported =
        has_3d_box_support_with_margin(to_aabb, boxes, support_tol, client_horiz_margin);
    let supported_for_client_true = predicted_ground || client_box_supported;
    let real_box_supported = has_3d_box_support_with_margin(to_aabb, boxes, 1e-4, -1e-4);
    let real_supported = predicted_ground || real_box_supported;

    if client_ground && !supported_for_client_true {
        if in_special_medium || has_recent_or_unloaded_support(player, input, to_aabb) {
            return None;
        }
        // Exempt ceiling space-hold right against a low ceiling while near the floor.
        if collided_ceiling
            && has_3d_box_support_with_margin(to_aabb, boxes, 0.06, client_horiz_margin)
        {
            return None;
        }

        let gap = vertical_gap_to_floor(to_aabb, boxes);
        // Hovering/ascending mid-air (`actual_dy >= -0.05`) flags immediately (`+1.5`);
        // descending single-tick spleef landing buffers (`+1.0 < 1.5`) and flags on tick 2 (`2.0`).
        let immediate_midair = (gap > 0.15 && !had_003_uncertainty && actual_dy >= -0.05)
            || actual_dy > 0.05;
        player.ground_spoof_buffer += if immediate_midair { 1.5 } else { 1.0 };
        player.nofall_buffer += 1.0;

        if player.ground_spoof_buffer >= 1.5 {
            return Some(MovementViolationKind::NoFall {
                subcheck: "GroundSpoofAir",
                detail_en: format!(
                    "mid-air onGround=true (dy={actual_dy:.3}, gap={:.3})",
                    gap.min(99.0)
                ),
                detail_zh: format!(
                    "空中伪造着地状态 (dy={actual_dy:.3}, 距地={:.3})",
                    gap.min(99.0)
                ),
                vl_weight: 2.0,
            });
        }
        return None;
    }

    if !client_ground && real_supported {
        if in_special_medium || has_recent_or_unloaded_support(player, input, to_aabb) {
            return None;
        }
        // Hard landing `on_ground = false` MUST have actual shrunk-bound 3D surface support under `to_aabb`
        // (prevents false positives when stepping off a ledge over air or falling flush against a vertical wall).
        let hard_landing = real_box_supported
            && ((predicted_ground && (actual_dy < -0.05 || prev_vy < -0.25))
                || (actual_dy < -0.05 && (prev_vy < -0.20 || actual_dy > prev_vy + 0.05)));
        if hard_landing {
            player.nofall_buffer += 1.0;
            player.ground_spoof_buffer += 1.0;
            // High-impact fatal fall (`prev_vy < -0.75`) flags immediately; moderate drops buffer 2 hits.
            if prev_vy < -0.75 || player.nofall_buffer >= 2.0 {
                return Some(MovementViolationKind::NoFall {
                    subcheck: "HardLandNoGround",
                    detail_en: format!(
                        "landed on solid 3D surface with onGround=false (dy={actual_dy:.3}, prev_vy={prev_vy:.3})"
                    ),
                    detail_zh: format!(
                        "落地伪造悬空躲避摔伤 (dy={actual_dy:.3}, prev_vy={prev_vy:.3})"
                    ),
                    vl_weight: 2.5,
                });
            }
            return None;
        }

        // Flat walking NoGround (`on_ground = false` across consecutive moving ticks on solid ground,
        // exempting stationary Space-hold under a 2-block ceiling).
        let horiz_moved = (input.to_loc.x - input.prev_loc.x).hypot(input.to_loc.z - input.prev_loc.z);
        if actual_dy.abs() < 1e-4 && real_box_supported && !collided_ceiling && horiz_moved > 0.04 {
            player.ground_spoof_buffer += 1.0;
            player.nofall_buffer += 1.0;
            if player.ground_spoof_buffer >= 3.0 {
                return Some(MovementViolationKind::NoFall {
                    subcheck: "NoGround",
                    detail_en: "flat ground movement with onGround=false".to_string(),
                    detail_zh: "平地持续伪造 onGround=false".to_string(),
                    vl_weight: 1.5,
                });
            }
            return None;
        }
    }

    // Legitimate ground state match: decay faster (`-0.5`) when truly grounded and slower
    // (`-0.15`) while falling in mid-air so every-3rd-tick NoFall (`T,F,F`) flags cleanly on
    // tick 4 (`1.0 -> 0.85 -> 0.70 -> 1.70 >= 1.5`) without false-flagging 1-tick void spleef.
    let decay = if client_ground && supported_for_client_true {
        0.5
    } else {
        0.15
    };
    player.ground_spoof_buffer = (player.ground_spoof_buffer - decay).max(0.0);
    player.nofall_buffer = (player.nofall_buffer - decay).max(0.0);
    None
}

// ---------------------------------------------------------------------------
// Strict Prediction-Based AntiKB / Velocity Verification
// ---------------------------------------------------------------------------

/// Evaluates the closest legal 3D prediction when injecting a specific `kb` vector
/// (testing normal inputs, real jump-reset ONLY if `was_on_ground && actual_dy >= 0.40`,
/// hit-slowdown `0.6x` ONLY if `attacked_this_tick`, and additive velocity ONLY if `is_explosion`).
#[allow(clippy::too_many_arguments)]
fn evaluate_kb_best(
    ctx: &SimContext<'_>,
    kb: &PendingKnockback,
    carried_v: (f64, f64, f64),
    is_explosion: bool,
    kb_vert_tol: f64,
    actual_dx: f64,
    actual_dy: f64,
    actual_dz: f64,
    attacked_this_tick: bool,
    allow_web_exit: bool,
    kind: BaseCandidateKind,
) -> Option<BestEval> {
    let mut best: Option<BestEval> = None;
    let kb_ctx = SimContext {
        require_sprinting_for_sprint_jump: !is_explosion && !ctx.recent_sprint_for_jump,
        ..*ctx
    };

    // 1. Direct velocity injection (`EntityVelocity` replace).
    let replace_cand = BaseVelCandidate {
        vx: kb.vx,
        vy: kb.vy,
        vz: kb.vz,
        kind,
    };
    search_inputs_for_base(
        &kb_ctx,
        replace_cand,
        actual_dx,
        actual_dy,
        actual_dz,
        attacked_this_tick,
        false,
        allow_web_exit,
        &mut best,
    );
    // Corner-pillar KB launch compatibility: if X->Z clipped a corner horizontally, also test Z->X.
    if kb_ctx.protocol < PROTOCOL_1_14
        && best
            .as_ref()
            .is_some_and(|b| b.horiz_residual > KB_RESIDUAL_TOL && b.step.col.collided_horizontally)
    {
        let zx_ctx = SimContext {
            protocol: PROTOCOL_1_14,
            ..kb_ctx
        };
        search_inputs_for_base(
            &zx_ctx,
            replace_cand,
            actual_dx,
            actual_dy,
            actual_dz,
            attacked_this_tick,
            false,
            allow_web_exit,
            &mut best,
        );
    }

    // 2. Additive velocity injection (`Explosion 0x27` — e.g. BedWars fireball/TNT jump).
    if is_explosion {
        let add_cand = BaseVelCandidate {
            vx: carried_v.0 + kb.vx,
            vy: carried_v.1 + kb.vy,
            vz: carried_v.2 + kb.vz,
            kind,
        };
        search_inputs_for_base(
            &kb_ctx,
            add_cand,
            actual_dx,
            actual_dy,
            actual_dz,
            attacked_this_tick,
            false,
            allow_web_exit,
            &mut best,
        );
        // Same-tick jump + additive explosion (client sets `vy = 0.42 + 0.1*jump_amp`, then
        // Explosion adds `kb.vy` on top -> `0.42 + 0.85 = 1.27`, or Jump V `0.92 + 0.85 = 1.77`).
        if kb_ctx.was_on_ground {
            let jump_vy = MC_JUMP_VY + 0.1 * f64::from(kb_ctx.jump_amp);
            let jump_add_cand = BaseVelCandidate {
                vx: carried_v.0 + kb.vx,
                vy: jump_vy + kb.vy,
                vz: carried_v.2 + kb.vz,
                kind,
            };
            search_inputs_for_base_no_jump(
                &kb_ctx,
                jump_add_cand,
                actual_dx,
                actual_dy,
                actual_dz,
                attacked_this_tick,
                allow_web_exit,
                &mut best,
            );
            // Also test raw `kb.vx/vz` with jump+explosion vy (stationary takeoff into explosion).
            let raw_jump_add = BaseVelCandidate {
                vx: kb.vx,
                vy: jump_vy + kb.vy,
                vz: kb.vz,
                kind,
            };
            search_inputs_for_base_no_jump(
                &kb_ctx,
                raw_jump_add,
                actual_dx,
                actual_dy,
                actual_dz,
                attacked_this_tick,
                allow_web_exit,
                &mut best,
            );
        }
    }

    // 3. Reject fake jump-reset: only allow jump candidates during KB verification when the
    //    player actually jumped (`dy >= 0.40`) while grounded, performed a ceiling-clipped
    //    jump-reset under a low (e.g. 2-block) ceiling, or received an additive explosion.
    let max_jump_dy = MC_JUMP_VY + 0.1 * f64::from(kb_ctx.jump_amp) + 0.03;
    let ceiling_jump_reset = best.as_ref().is_some_and(|b| {
        b.step.col.collided_ceiling
            && b.vert_residual <= kb_vert_tol
            && actual_dy >= -1e-4
            && actual_dy <= max_jump_dy
    }) || (kb_ctx.prev_ceiling
        && actual_dy >= -1e-4
        && actual_dy <= max_jump_dy
        && {
            let jump_head_probe = Aabb::new(
                kb_ctx.start_aabb.min_x + 1e-4,
                kb_ctx.start_aabb.max_y,
                kb_ctx.start_aabb.min_z + 1e-4,
                kb_ctx.start_aabb.max_x - 1e-4,
                kb_ctx.start_aabb.max_y + MC_JUMP_VY + 0.1 * f64::from(kb_ctx.jump_amp) + 0.02,
                kb_ctx.start_aabb.max_z - 1e-4,
            );
            any_box_intersects(jump_head_probe, kb_ctx.boxes)
        });
    let legit_jump_reset = is_explosion
        || (kb_ctx.was_on_ground
            && (ceiling_jump_reset
                || (actual_dy >= 0.40 - 1e-3 && actual_dy <= max_jump_dy)));
    if !legit_jump_reset && kb_ctx.was_on_ground {
        // Recompute strictly without jumping so fake jump-reset cannot reduce residual.
        let mut no_jump_best: Option<BestEval> = None;
        search_inputs_for_base_no_jump(
            &kb_ctx,
            replace_cand,
            actual_dx,
            actual_dy,
            actual_dz,
            attacked_this_tick,
            allow_web_exit,
            &mut no_jump_best,
        );
        return no_jump_best;
    }

    best
}

/// Helper identical to [`search_inputs_for_base`] with `jump = false` fixed (for strict AntiKB
/// verification when the client did not perform a genuine `dy >= 0.40` jump-reset).
#[allow(clippy::too_many_arguments)]
fn search_inputs_for_base_no_jump(
    ctx: &SimContext<'_>,
    base: BaseVelCandidate,
    actual_dx: f64,
    actual_dy: f64,
    actual_dz: f64,
    allow_attack_slowdown: bool,
    allow_web_exit: bool,
    best: &mut Option<BestEval>,
) {
    let web_modes: &[bool] = if ctx.medium.in_web {
        &[true]
    } else if allow_web_exit {
        &[false, true]
    } else {
        &[false]
    };
    let attack_modes: &[u8] = if allow_attack_slowdown {
        if ctx.allow_double_attack_slow {
            &[0, 1, 2]
        } else {
            &[0, 1]
        }
    } else {
        &[0]
    };

    for &use_web in web_modes {
        for &attack_slow in attack_modes {
            for &forward_raw in &[-1.0_f64, 0.0, 1.0] {
                for &strafe_raw in &[-1.0_f64, 0.0, 1.0] {
                    let can_lagged_air_sprint = !ctx.was_on_ground
                        && ctx.protocol < PROTOCOL_1_19_3
                        && ctx.prev_sprinting
                        && (forward_raw != 0.0 || strafe_raw != 0.0);
                    let can_sprint = (forward_raw > 0.0 && !ctx.sneaking && !ctx.using_item_active)
                        || can_lagged_air_sprint;
                    let sprint_modes: &[bool] = if can_sprint {
                        &[false, true]
                    } else {
                        &[false]
                    };
                    let diag_scales: &[f64] = if ctx.protocol >= PROTOCOL_1_21_5
                        && forward_raw != 0.0
                        && strafe_raw != 0.0
                    {
                        &[1.0, std::f64::consts::FRAC_1_SQRT_2]
                    } else {
                        &[1.0]
                    };
                    for &diag_scale in diag_scales {
                        let f_in = forward_raw * diag_scale;
                        let s_in = strafe_raw * diag_scale;
                        for &sprint in sprint_modes {
                            let step = simulate_candidate(
                                ctx,
                                base.vx,
                                base.vy,
                                base.vz,
                                f_in,
                                s_in,
                                sprint,
                                false,
                                attack_slow,
                                use_web,
                                0,
                            );
                            consider_eval(
                                best,
                                step,
                                base.kind,
                                actual_dx,
                                actual_dy,
                                actual_dz,
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Records an unconfirmed knockback vector that was already matched and consumed from
/// `pending_knockbacks` before its `TransactionPong` arrived, preventing a duplicate push into
/// `confirmed_kbs` when the pong lands shortly afterwards.
fn record_recently_consumed_kb(
    player: &mut PlayerCheckData,
    vx: f64,
    vy: f64,
    vz: f64,
    now_ms: u64,
) {
    player
        .recently_consumed_kbs
        .retain(|&(_, _, _, ts)| now_ms.saturating_sub(ts) <= 4_000);
    while player.recently_consumed_kbs.len() >= 8 {
        player.recently_consumed_kbs.pop_front();
    }
    player
        .recently_consumed_kbs
        .push_back((vx, vy, vz, now_ms));
}

/// Optional state-transition fallback hints evaluated lazily during knockback verification
/// strictly when the primary pass yields `residual > entry_tol`.
#[derive(Copy, Clone, Debug, Default)]
struct KbFallbackOpts {
    item_use_startup_window: bool,
    recent_sneak_transition: bool,
    alt_slip: Option<f64>,
    in_shallow_or_surface_water: bool,
}

/// Evaluates `evaluate_kb_best` with `ctx` (`TrigMode::Vanilla`) and lazily falls back to
/// `TrigMode::OptiFineFastMath` ONLY when `residual > entry_tol`, adopting it strictly if lower.
#[allow(clippy::too_many_arguments)]
fn evaluate_kb_best_single_ctx(
    ctx: &SimContext<'_>,
    kb: &PendingKnockback,
    carried_v: (f64, f64, f64),
    alt_carried_v: Option<(f64, f64, f64)>,
    is_explosion: bool,
    kb_vert_tol: f64,
    entry_tol: f64,
    actual_dx: f64,
    actual_dy: f64,
    actual_dz: f64,
    attacked_this_tick: bool,
    allow_web_exit: bool,
    kind: BaseCandidateKind,
) -> Option<BestEval> {
    let mut best = evaluate_kb_best(
        ctx,
        kb,
        carried_v,
        is_explosion,
        kb_vert_tol,
        actual_dx,
        actual_dy,
        actual_dz,
        attacked_this_tick,
        allow_web_exit,
        kind,
    );
    if let Some(alt_v) = alt_carried_v {
        if let Some(alt) = evaluate_kb_best(
            ctx,
            kb,
            alt_v,
            is_explosion,
            kb_vert_tol,
            actual_dx,
            actual_dy,
            actual_dz,
            attacked_this_tick,
            allow_web_exit,
            kind,
        ) {
            if best.as_ref().is_none_or(|cur| alt.residual < cur.residual) {
                best = Some(alt);
            }
        }
    }
    if ctx.trig_mode == TrigMode::Vanilla
        && best.as_ref().is_none_or(|cur| cur.residual > entry_tol)
    {
        let fast_ctx = SimContext {
            trig_mode: TrigMode::OptiFineFastMath,
            ..*ctx
        };
        if let Some(fb) = evaluate_kb_best(
            &fast_ctx,
            kb,
            carried_v,
            is_explosion,
            kb_vert_tol,
            actual_dx,
            actual_dy,
            actual_dz,
            attacked_this_tick,
            allow_web_exit,
            kind,
        ) {
            if best.as_ref().is_none_or(|cur| fb.residual < cur.residual) {
                best = Some(fb);
            }
        }
        if let Some(alt_v) = alt_carried_v {
            if let Some(fb) = evaluate_kb_best(
                &fast_ctx,
                kb,
                alt_v,
                is_explosion,
                kb_vert_tol,
                actual_dx,
                actual_dy,
                actual_dz,
                attacked_this_tick,
                allow_web_exit,
                kind,
            ) {
                if best.as_ref().is_none_or(|cur| fb.residual < cur.residual) {
                    best = Some(fb);
                }
            }
        }
    }
    best
}

/// Evaluates `evaluate_kb_best` with `ctx` (`TrigMode::Vanilla`) and lazily falls back to
/// `TrigMode::OptiFineFastMath` plus state-transition fallback contexts (`using_item_active`,
/// `sneaking` toggle, `alt_slip`, shallow/surface `in_water`, and `1.14+` `X->Z` collision order)
/// ONLY when `residual > entry_tol`, adopting a retry strictly if its residual is lower.
#[allow(clippy::too_many_arguments)]
fn evaluate_kb_best_dual_trig(
    ctx: &SimContext<'_>,
    kb: &PendingKnockback,
    carried_v: (f64, f64, f64),
    alt_carried_v: Option<(f64, f64, f64)>,
    is_explosion: bool,
    kb_vert_tol: f64,
    entry_tol: f64,
    fallbacks: KbFallbackOpts,
    actual_dx: f64,
    actual_dy: f64,
    actual_dz: f64,
    attacked_this_tick: bool,
    allow_web_exit: bool,
    kind: BaseCandidateKind,
) -> Option<BestEval> {
    let mut best = evaluate_kb_best_single_ctx(
        ctx,
        kb,
        carried_v,
        alt_carried_v,
        is_explosion,
        kb_vert_tol,
        entry_tol,
        actual_dx,
        actual_dy,
        actual_dz,
        attacked_this_tick,
        allow_web_exit,
        kind,
    );

    if best.as_ref().is_none_or(|cur| cur.residual > entry_tol) {
        let mut try_fallback = |fb_ctx: &SimContext<'_>| {
            if best.as_ref().is_some_and(|cur| cur.residual <= entry_tol) {
                return;
            }
            if let Some(fb) = evaluate_kb_best_single_ctx(
                fb_ctx,
                kb,
                carried_v,
                alt_carried_v,
                is_explosion,
                kb_vert_tol,
                entry_tol,
                actual_dx,
                actual_dy,
                actual_dz,
                attacked_this_tick,
                allow_web_exit,
                kind,
            ) {
                if best.as_ref().is_none_or(|cur| fb.residual < cur.residual) {
                    best = Some(fb);
                }
            }
        };

        // 1. 1.8.9 block-hit / item-use startup window (`0.2x` input scaling).
        if fallbacks.item_use_startup_window && !ctx.using_item_active {
            let use_ctx = SimContext {
                using_item_active: true,
                ..*ctx
            };
            try_fallback(&use_ctx);
        }
        // 2. Recent sneak-toggle transition (`0.3x` / `1.0x` 1-tick packet-order flip).
        if fallbacks.recent_sneak_transition {
            let sneak_ctx = SimContext {
                sneaking: !ctx.sneaking,
                ..*ctx
            };
            try_fallback(&sneak_ctx);
        }
        // 3. Alternate edge-block slipperiness (`< 1.20` corner vs center slip).
        if let Some(alt_slip) = fallbacks.alt_slip {
            if (alt_slip - ctx.pre_slip).abs() > 1e-4 {
                let slip_ctx = SimContext {
                    pre_slip: alt_slip,
                    ..*ctx
                };
                try_fallback(&slip_ctx);
            }
        }
        // 4. Shallow / surface water transition (`in_water = true`).
        if fallbacks.in_shallow_or_surface_water && !ctx.medium.in_water {
            let mut water_med = ctx.medium;
            water_med.in_water = true;
            let water_ctx = SimContext {
                medium: water_med,
                ..*ctx
            };
            try_fallback(&water_ctx);
        }
        // 5. MC 1.14+ corner axis-order fallback (`X -> Z` instead of `Z -> X`).
        if ctx.protocol >= PROTOCOL_1_14 && !ctx.x_first_collision {
            let xz_ctx = SimContext {
                x_first_collision: true,
                ..*ctx
            };
            try_fallback(&xz_ctx);
        }
    }

    best
}

/// Evaluates due knockbacks (`confirmed_kbs` first, then `pending_knockbacks`) against actual
/// 3D collision-resolved motion. Returns `(matched_kb_idx, best_kb_eval, velocity_finding, micro_kb_consumed)`.
#[allow(clippy::too_many_arguments)]
fn verify_knockbacks(
    player: &mut PlayerCheckData,
    ctx: &SimContext<'_>,
    carried_v: (f64, f64, f64),
    has_explosion: bool,
    fallbacks: KbFallbackOpts,
    actual_dx: f64,
    actual_dy: f64,
    actual_dz: f64,
    attacked_this_tick: bool,
    allow_web_exit: bool,
    had_003_uncertainty: bool,
    entity_push_active: bool,
    now_ms: u64,
) -> (Option<usize>, Option<BestEval>, Option<MovementViolationKind>, bool) {
    let kb_vert_tol = KB_RESIDUAL_TOL
        + if had_003_uncertainty {
            MC_UNCERTAINTY_003
        } else {
            0.0
        }
        + if ctx.medium.in_water { 0.02 } else { 0.0 };
    // Add `1.9+` close-range entity-cramming horizontal slack (`+0.055`) when `entity_push_active`.
    let kb_tol = kb_vert_tol + if entity_push_active { 0.055 } else { 0.0 };

    // 1. Transaction-confirmed knockbacks (tight 2–4 tick arrival window after pong).
    if !player.confirmed_kbs.is_empty() {
        let any_confirmed_expl =
            has_explosion || player.confirmed_kbs.iter().any(|k| k.is_explosion);
        let match_tol = if any_confirmed_expl {
            kb_tol + 0.08
        } else {
            kb_tol
        };
        let check_len = player.confirmed_kbs.len().min(8);

        // 1a. Same-tick stacked additive explosions: test prefix sums `0..=k` (`k >= 1`,
        //     including the full sum) against BOTH `carried_v` and `player.velocity`.
        let mut expl_indices = [0usize; 8];
        let mut expl_count = 0usize;
        for (idx, kb) in player.confirmed_kbs.iter().enumerate().take(check_len) {
            if kb.is_explosion || has_explosion {
                expl_indices[expl_count] = idx;
                expl_count += 1;
            }
        }
        if any_confirmed_expl && expl_count >= 2 {
            let mut best_stack: Option<(usize, BestEval)> = None;
            let mut sum_vx = 0.0;
            let mut sum_vy = 0.0;
            let mut sum_vz = 0.0;
            for (k, &e_idx) in expl_indices.iter().enumerate().take(expl_count) {
                let kb = &player.confirmed_kbs[e_idx];
                sum_vx += kb.vx;
                sum_vy += kb.vy;
                sum_vz += kb.vz;
                if k == 0 {
                    continue;
                }
                let combined_kb = PendingKnockback {
                    vx: sum_vx,
                    vy: sum_vy,
                    vz: sum_vz,
                    expected_horiz: sum_vx.hypot(sum_vz),
                    is_explosion: true,
                    ..player.confirmed_kbs[expl_indices[0]].clone()
                };
                let comb_eval = evaluate_kb_best_dual_trig(
                    ctx,
                    &combined_kb,
                    carried_v,
                    Some(player.velocity),
                    true,
                    kb_vert_tol,
                    match_tol,
                    fallbacks,
                    actual_dx,
                    actual_dy,
                    actual_dz,
                    attacked_this_tick,
                    allow_web_exit,
                    BaseCandidateKind::ConfirmedKb(0),
                );
                if let Some(eval) = comb_eval {
                    let wall_blocked_ok = eval.step.col.collided_horizontally
                        && eval.horiz_residual <= 0.06
                        && eval.vert_residual <= match_tol;
                    if (eval.residual <= match_tol || wall_blocked_ok)
                        && best_stack
                            .as_ref()
                            .is_none_or(|(_, cur)| eval.residual < cur.residual)
                    {
                        best_stack = Some((k, eval));
                    }
                }
            }
            if let Some((best_k, eval)) = best_stack {
                for &rm_idx in expl_indices[..=best_k].iter().rev() {
                    player.confirmed_kbs.remove(rm_idx);
                }
                if eval.residual <= match_tol {
                    player.velocity_pred_buffer = (player.velocity_pred_buffer - 0.25).max(0.0);
                }
                return (Some(0), Some(eval), None, false);
            }
        }

        // 1b. Per-entry evaluation with deferred removal and superseded older KB cleanup.
        let mut remove_indices = [false; 8];
        let mut matched: Option<(usize, BestEval, bool, bool)> = None;
        let mut micro_matched: Option<(usize, BestEval, bool, Option<MovementViolationKind>)> = None;
        let mut expired_violation: Option<MovementViolationKind> = None;

        for (idx, remove_slot) in remove_indices.iter_mut().enumerate().take(check_len) {
            let kb = player.confirmed_kbs[idx].clone();
            let entry_is_expl = kb.is_explosion || has_explosion;
            let entry_tol = if entry_is_expl { match_tol } else { kb_tol };
            let eval_opt = evaluate_kb_best_dual_trig(
                ctx,
                &kb,
                carried_v,
                if entry_is_expl {
                    Some(player.velocity)
                } else {
                    None
                },
                entry_is_expl,
                kb_vert_tol,
                entry_tol,
                fallbacks,
                actual_dx,
                actual_dy,
                actual_dz,
                attacked_this_tick,
                allow_web_exit,
                BaseCandidateKind::ConfirmedKb(idx),
            );
            let Some(eval) = eval_opt else {
                continue;
            };

            let is_normal_ground_jump = ctx.was_on_ground
                && (actual_dy - (MC_JUMP_VY + 0.1 * f64::from(ctx.jump_amp))).abs() < 0.015;
            let horiz_proj = if kb.expected_horiz > 1e-6 {
                (actual_dx * kb.vx + actual_dz * kb.vz) / kb.expected_horiz
            } else {
                0.0
            };
            let wall_blocked_ok = eval.step.col.collided_horizontally
                && eval.horiz_residual <= 0.06
                && eval.vert_residual <= entry_tol;
            let full_kb_taken = kb.expected_horiz > 0.15
                && (!is_normal_ground_jump || entry_is_expl)
                && horiz_proj >= kb.expected_horiz * 0.99
                && (entry_is_expl
                    || horiz_proj <= kb.expected_horiz * 1.20
                    || eval.horiz_residual <= 0.02)
                && eval.vert_residual <= entry_tol;

            if eval.residual <= entry_tol || wall_blocked_ok || full_kb_taken {
                *remove_slot = true;
                matched = Some((idx, eval, entry_is_expl, eval.residual <= entry_tol));
                break;
            }

            // Check if vertical KB clearly arrived (`dy` matches KB and is not a normal 0.42 ground jump)
            // while horizontal KB was tampered with (blatant horizontal AntiKB OR 88%–98% Micro-AntiKB).
            let vert_confirmed_horiz_tamper = !entry_is_expl
                && !ctx.medium.in_web
                && kb.vy > 0.15
                && kb.expected_horiz > 0.15
                && !is_normal_ground_jump
                && eval.vert_residual <= kb_vert_tol
                && eval.horiz_residual > kb_tol
                && horiz_proj < kb.expected_horiz * 0.99;
            let horiz_ratio = horiz_proj / kb.expected_horiz.max(1e-6);
            let is_blatant_horiz_tamper = vert_confirmed_horiz_tamper
                && (horiz_proj < kb.expected_horiz * 0.88 || eval.horiz_residual >= 0.04);
            let is_micro_antikb = vert_confirmed_horiz_tamper
                && !is_blatant_horiz_tamper
                && (0.88..0.99).contains(&horiz_ratio);

            if is_micro_antikb {
                *remove_slot = true;
                let exp_h = (eval.step.col.dx * eval.step.col.dx
                    + eval.step.col.dz * eval.step.col.dz)
                    .sqrt();
                let exp_y = eval.step.col.dy.abs();
                let mut micro_violation = None;
                if exp_h > 0.08 || exp_y > 0.08 {
                    let ratio = horiz_ratio.clamp(0.0, 1.0);
                    player.velocity_pred_buffer += ((1.0 - ratio).max(0.02) * 15.0).clamp(0.6, 1.5);
                    if player.velocity_pred_buffer >= 2.5 {
                        let buf_now = player.velocity_pred_buffer;
                        player.velocity_pred_buffer = (player.velocity_pred_buffer - 1.5).max(0.0);
                        micro_violation = Some(MovementViolationKind::Velocity {
                            subcheck: "MicroAntiKB",
                            detail_en: format!(
                                "Velocity (MicroAntiKB ratio={:.1}%, h_res={:.3}, buf={buf_now:.2})",
                                ratio * 100.0,
                                eval.horiz_residual
                            ),
                            detail_zh: format!(
                                "微量抗击退 MicroAntiKB (比例={:.1}%, 水平={:.3}, 缓冲={buf_now:.2})",
                                ratio * 100.0,
                                eval.horiz_residual
                            ),
                            vl_weight: 1.5,
                        });
                    }
                }
                micro_matched = Some((idx, eval, entry_is_expl, micro_violation));
                break;
            }

            let due_ticks = kb.max_wait_ticks.clamp(2, 4);
            let elapsed = kb.ticks_elapsed.saturating_add(1);
            if vert_confirmed_horiz_tamper || elapsed >= due_ticks {
                *remove_slot = true;
                // Ensure the KB wasn't completely annihilated by both wall and ceiling collision.
                let exp_h = (eval.step.col.dx * eval.step.col.dx
                    + eval.step.col.dz * eval.step.col.dz)
                    .sqrt();
                let exp_y = eval.step.col.dy.abs();
                if expired_violation.is_none() && (exp_h > 0.08 || exp_y > 0.08) {
                    let subcheck = if vert_confirmed_horiz_tamper {
                        "HorizontalAntiKB"
                    } else if eval.horiz_residual > entry_tol && eval.vert_residual > entry_tol {
                        "FullAntiKB"
                    } else if eval.vert_residual > entry_tol {
                        "VerticalAntiKB"
                    } else {
                        "Prediction"
                    };
                    expired_violation = Some(MovementViolationKind::Velocity {
                        subcheck,
                        detail_en: format!(
                            "tx-confirmed KB mismatch (res={:.3}, h_res={:.3}, v_res={:.3})",
                            eval.residual, eval.horiz_residual, eval.vert_residual
                        ),
                        detail_zh: format!(
                            "事务确认击退预测偏差 (res={:.3}, 水平={:.3}, 垂直={:.3})",
                            eval.residual, eval.horiz_residual, eval.vert_residual
                        ),
                        vl_weight: 2.0,
                    });
                }
            } else if let Some(entry) = player.confirmed_kbs.get_mut(idx) {
                entry.ticks_elapsed = elapsed;
            }
        }

        if let Some((m_idx, eval, matched_is_expl, exact_match)) = matched {
            // Vanilla `EntityVelocity` overwrites `motionX/Y/Z`: clear superseded older
            // non-explosion entries `0..m_idx` when a newer non-explosion KB matches.
            if !matched_is_expl {
                for (prev_idx, rm_slot) in remove_indices.iter_mut().enumerate().take(m_idx) {
                    if !player.confirmed_kbs[prev_idx].is_explosion {
                        *rm_slot = true;
                    }
                }
            }
            for idx in (0..check_len).rev() {
                if remove_indices[idx] {
                    player.confirmed_kbs.remove(idx);
                }
            }
            if exact_match {
                player.velocity_pred_buffer = (player.velocity_pred_buffer - 0.25).max(0.0);
            }
            return (Some(m_idx), Some(eval), None, false);
        }

        if let Some((m_idx, eval, matched_is_expl, micro_violation)) = micro_matched {
            if !matched_is_expl {
                for (prev_idx, rm_slot) in remove_indices.iter_mut().enumerate().take(m_idx) {
                    if !player.confirmed_kbs[prev_idx].is_explosion {
                        *rm_slot = true;
                    }
                }
            }
            for idx in (0..check_len).rev() {
                if remove_indices[idx] {
                    player.confirmed_kbs.remove(idx);
                }
            }
            return (Some(m_idx), Some(eval), micro_violation, true);
        }

        for idx in (0..check_len).rev() {
            if remove_indices[idx] {
                player.confirmed_kbs.remove(idx);
            }
        }
        if expired_violation.is_some() {
            player.velocity_pred_buffer += 1.0;
        }
        return (None, None, expired_violation, false);
    }

    // 2. Non-transaction fallback (`pending_knockbacks` arrival window).
    if player.pending_knockbacks.is_empty() {
        return (None, None, None, false);
    }

    let any_pending_expl =
        has_explosion || player.pending_knockbacks.iter().any(|k| k.is_explosion);
    let match_tol = if any_pending_expl {
        kb_tol + 0.08
    } else {
        kb_tol
    };
    let mut matched: Option<(usize, BestEval, bool)> = None;
    let mut micro_matched: Option<(usize, BestEval, Option<MovementViolationKind>)> = None;
    let mut expired_violation: Option<MovementViolationKind> = None;
    let mut remove_indices = [false; 8];
    let check_len = player.pending_knockbacks.len().min(8);

    // 2a. Same-tick double-TNT / stacked additive explosions: test combined sum when >= 2 explosion KBs pending.
    if any_pending_expl && check_len >= 2 {
        let mut sum_vx = 0.0;
        let mut sum_vy = 0.0;
        let mut sum_vz = 0.0;
        for kb in player.pending_knockbacks.iter().take(check_len) {
            sum_vx += kb.vx;
            sum_vy += kb.vy;
            sum_vz += kb.vz;
        }
        let combined_kb = PendingKnockback {
            vx: sum_vx,
            vy: sum_vy,
            vz: sum_vz,
            expected_horiz: sum_vx.hypot(sum_vz),
            is_explosion: true,
            ..player.pending_knockbacks[0].clone()
        };
        let comb_eval = evaluate_kb_best_dual_trig(
            ctx,
            &combined_kb,
            carried_v,
            Some(player.velocity),
            true,
            kb_vert_tol,
            match_tol,
            fallbacks,
            actual_dx,
            actual_dy,
            actual_dz,
            attacked_this_tick,
            allow_web_exit,
            BaseCandidateKind::PendingKb(0),
        );
        if let Some(eval) = comb_eval {
            if eval.residual <= match_tol {
                let mut consumed = [(0.0_f64, 0.0_f64, 0.0_f64); 8];
                let mut consumed_len = 0usize;
                for kb in player.pending_knockbacks.drain(..) {
                    if consumed_len < consumed.len() {
                        consumed[consumed_len] = (kb.vx, kb.vy, kb.vz);
                        consumed_len += 1;
                    }
                }
                for &(vx, vy, vz) in &consumed[..consumed_len] {
                    record_recently_consumed_kb(player, vx, vy, vz, now_ms);
                }
                player.velocity_pred_buffer = (player.velocity_pred_buffer - 0.25).max(0.0);
                return (Some(0), Some(eval), None, false);
            }
        }
    }

    for (idx, remove_slot) in remove_indices.iter_mut().enumerate().take(check_len) {
        let kb = player.pending_knockbacks[idx].clone();
        let entry_is_expl = kb.is_explosion || has_explosion;
        let entry_tol = if entry_is_expl { match_tol } else { kb_tol };
        // For additive explosions, ALWAYS also evaluate against raw previous-tick `player.velocity`
        // and prefer the tighter residual (absorbs 1-tick gravity arrival ambiguity when falling into
        // a fireball/TNT without poisoning next tick's `next_vy`).
        let eval_opt = evaluate_kb_best_dual_trig(
            ctx,
            &kb,
            carried_v,
            if entry_is_expl {
                Some(player.velocity)
            } else {
                None
            },
            entry_is_expl,
            kb_vert_tol,
            entry_tol,
            fallbacks,
            actual_dx,
            actual_dy,
            actual_dz,
            attacked_this_tick,
            allow_web_exit,
            BaseCandidateKind::PendingKb(idx),
        );
        let Some(eval) = eval_opt else {
            continue;
        };

        let is_normal_ground_jump = ctx.was_on_ground
            && (actual_dy - (MC_JUMP_VY + 0.1 * f64::from(ctx.jump_amp))).abs() < 0.015;
        // If the client performed a legitimate pre-KB ground jump (matching normal carried
        // physics with zero residual) whose `actual_dy` does not match `kb.vy`, do NOT prematurely
        // consume this unconfirmed pending KB as a jump-reset before it arrives after 1-RTT.
        let pre_kb_normal_jump = !entry_is_expl
            && is_normal_ground_jump
            && (actual_dy - kb.vy).abs() > 0.005
            && {
                let normal_cand = BaseVelCandidate {
                    vx: carried_v.0,
                    vy: carried_v.1,
                    vz: carried_v.2,
                    kind: BaseCandidateKind::Normal,
                };
                let mut normal_best: Option<BestEval> = None;
                search_inputs_for_base(
                    ctx,
                    normal_cand,
                    actual_dx,
                    actual_dy,
                    actual_dz,
                    attacked_this_tick,
                    false,
                    allow_web_exit,
                    &mut normal_best,
                );
                if ctx.trig_mode == TrigMode::Vanilla
                    && normal_best
                        .as_ref()
                        .is_none_or(|nb| nb.residual > BASE_RESIDUAL_TOL)
                {
                    let fast_ctx = SimContext {
                        trig_mode: TrigMode::OptiFineFastMath,
                        ..*ctx
                    };
                    search_inputs_for_base(
                        &fast_ctx,
                        normal_cand,
                        actual_dx,
                        actual_dy,
                        actual_dz,
                        attacked_this_tick,
                        false,
                        allow_web_exit,
                        &mut normal_best,
                    );
                }
                normal_best.is_some_and(|nb| nb.residual <= BASE_RESIDUAL_TOL)
            };

        // Horizontal projection along expected KB vector: taking >= 99% of expected KB is NEVER AntiKB,
        // EXCEPT never pop an undelivered pending KB during a normal pre-KB ground sprint-jump.
        let horiz_proj = if kb.expected_horiz > 1e-6 {
            (actual_dx * kb.vx + actual_dz * kb.vz) / kb.expected_horiz
        } else {
            0.0
        };
        let wall_blocked_ok = eval.step.col.collided_horizontally
            && eval.horiz_residual <= 0.06
            && eval.vert_residual <= entry_tol;
        let ground_friction_convex_ok = ctx.was_on_ground
            && !is_normal_ground_jump
            && !player.tx_tracker.is_active()
            && kb.expected_horiz >= 0.35
            && horiz_proj >= kb.expected_horiz * 0.94
            && eval.horiz_residual <= 0.025
            && eval.vert_residual <= entry_tol;
        let full_kb_taken = kb.expected_horiz > 0.15
            && (!is_normal_ground_jump || entry_is_expl)
            && horiz_proj >= kb.expected_horiz * 0.99
            && (entry_is_expl
                || horiz_proj <= kb.expected_horiz * 1.20
                || eval.horiz_residual <= 0.02)
            && eval.vert_residual <= entry_tol;

        if !pre_kb_normal_jump
            && (eval.residual <= entry_tol
                || wall_blocked_ok
                || ground_friction_convex_ok
                || full_kb_taken)
        {
            *remove_slot = true;
            matched = Some((idx, eval, eval.residual <= entry_tol));
            // Consume at most ONE pending KB per tick so consecutive identical explosions
            // (e.g. double TNT on tick T and tick T+1) are not both erased on tick T.
            break;
        }

        // Immediate detection / Micro-AntiKB buffering if vertical KB arrived on this tick
        // (not a 0.42 ground jump) while horizontal velocity was reduced below 95%.
        let vert_confirmed_horiz_tamper = !entry_is_expl
            && !ctx.medium.in_web
            && kb.vy > 0.15
            && kb.expected_horiz > 0.15
            && !is_normal_ground_jump
            && eval.vert_residual <= kb_vert_tol
            && eval.horiz_residual > kb_tol
            && horiz_proj < kb.expected_horiz * 0.95;
        let horiz_ratio = horiz_proj / kb.expected_horiz.max(1e-6);
        let is_blatant_horiz_tamper = vert_confirmed_horiz_tamper
            && (horiz_proj < kb.expected_horiz * 0.88 || eval.horiz_residual >= 0.04);
        let is_micro_antikb = vert_confirmed_horiz_tamper
            && !is_blatant_horiz_tamper
            && (0.88..0.99).contains(&horiz_ratio);

        if is_micro_antikb {
            *remove_slot = true;
            let exp_h = (eval.step.col.dx * eval.step.col.dx
                + eval.step.col.dz * eval.step.col.dz)
                .sqrt();
            let exp_y = eval.step.col.dy.abs();
            let mut micro_violation = None;
            if exp_h > 0.08 || exp_y > 0.08 {
                let ratio = horiz_ratio.clamp(0.0, 1.0);
                player.velocity_pred_buffer += ((1.0 - ratio).max(0.02) * 15.0).clamp(0.6, 1.5);
                if player.velocity_pred_buffer >= 2.5 {
                    let buf_now = player.velocity_pred_buffer;
                    player.velocity_pred_buffer = (player.velocity_pred_buffer - 1.5).max(0.0);
                    micro_violation = Some(MovementViolationKind::Velocity {
                        subcheck: "MicroAntiKB",
                        detail_en: format!(
                            "Velocity (MicroAntiKB ratio={:.1}%, h_res={:.3}, buf={buf_now:.2})",
                            ratio * 100.0,
                            eval.horiz_residual
                        ),
                        detail_zh: format!(
                            "微量抗击退 MicroAntiKB (比例={:.1}%, 水平={:.3}, 缓冲={buf_now:.2})",
                            ratio * 100.0,
                            eval.horiz_residual
                        ),
                        vl_weight: 1.5,
                    });
                }
            }
            micro_matched = Some((idx, eval, micro_violation));
            break;
        }

        let elapsed = kb.ticks_elapsed.saturating_add(1);
        if vert_confirmed_horiz_tamper || elapsed >= kb.max_wait_ticks.max(1) {
            *remove_slot = true;
            let exp_h = (eval.step.col.dx * eval.step.col.dx
                + eval.step.col.dz * eval.step.col.dz)
                .sqrt();
            let exp_y = eval.step.col.dy.abs();
            if expired_violation.is_none() && (exp_h > 0.08 || exp_y > 0.08) {
                let subcheck = if vert_confirmed_horiz_tamper {
                    "HorizontalAntiKB"
                } else if eval.horiz_residual > entry_tol && eval.vert_residual > entry_tol {
                    "FullAntiKB"
                } else if eval.vert_residual > entry_tol {
                    "VerticalAntiKB"
                } else {
                    "Prediction"
                };
                expired_violation = Some(MovementViolationKind::Velocity {
                    subcheck,
                    detail_en: format!(
                        "KB prediction mismatch (res={:.3}, h_res={:.3}, v_res={:.3})",
                        eval.residual, eval.horiz_residual, eval.vert_residual
                    ),
                    detail_zh: format!(
                        "击退物理预测偏差 (res={:.3}, 水平={:.3}, 垂直={:.3})",
                        eval.residual, eval.horiz_residual, eval.vert_residual
                    ),
                    vl_weight: 2.0,
                });
            }
        } else if let Some(entry) = player.pending_knockbacks.get_mut(idx) {
            entry.ticks_elapsed = elapsed;
        }
    }

    for idx in (0..check_len).rev() {
        if remove_indices[idx] {
            if let Some(removed_kb) = player.pending_knockbacks.remove(idx) {
                // Record EVERY removed pending KB (both matched AND expired!) so a late
                // `TransactionPong` arriving after jitter can never double-queue or double-flag
                // the same knockback in `confirmed_kbs`.
                record_recently_consumed_kb(
                    player,
                    removed_kb.vx,
                    removed_kb.vy,
                    removed_kb.vz,
                    now_ms,
                );
            }
        }
    }

    if let Some((idx, eval, exact_match)) = matched {
        if exact_match {
            player.velocity_pred_buffer = (player.velocity_pred_buffer - 0.25).max(0.0);
        }
        return (Some(idx), Some(eval), None, false);
    }

    if let Some((idx, eval, micro_violation)) = micro_matched {
        return (Some(idx), Some(eval), micro_violation, true);
    }

    if expired_violation.is_some() {
        player.velocity_pred_buffer += 1.0;
    }
    (None, None, expired_violation, false)
}

// ---------------------------------------------------------------------------
// Main Entrypoint: `predict_movement_tick`
// ---------------------------------------------------------------------------

/// Runs the 1:1 Vanilla 3D Movement Prediction Engine on a single client movement tick.
///
/// Performs zero heap allocations on the physics collision & input-search hot path,
/// updates `player.pred_*` carried velocity and sensitivity buffers, and emits structured
/// [`MovementViolationKind`] findings (Fly, Speed, Step, NoFall, Phase, Velocity).
pub fn predict_movement_tick(
    player: &mut PlayerCheckData,
    input: &PredictionInput<'_>,
) -> MovementPredictionOutput {
    if !location_is_valid(&input.prev_loc) || !location_is_valid(&input.to_loc) {
        player.pending_attack_slowdown = false;
        player.was_sprinting_on_attack = false;
        player.must_attack_slow = false;
        player.same_tick_attack_count = 0;
        player.attack_kb_enchant_level = 0;
        player.pred_sneak_clamped = false;
        return MovementPredictionOutput {
            best_residual: 0.0,
            best_horiz_residual: 0.0,
            best_vert_residual: 0.0,
            next_vx: 0.0,
            next_vy: 0.0,
            next_vz: 0.0,
            collided_ground: input.to_loc.on_ground,
            collided_horizontally: false,
            collided_ceiling: false,
            stepped: false,
            matched_kb_idx: None,
            in_water: false,
            in_lava: false,
            in_web: false,
            in_ladder: false,
            findings: Vec::new(),
        };
    }

    // 1.9+ LivingEntity.pushEntities() horizontal slack window (`entity_push_hint_ticks`).
    let had_entity_push_hint = player.entity_push_hint_ticks > 0;
    let entity_push_active = input.protocol >= PROTOCOL_1_9 && had_entity_push_hint;
    player.entity_push_hint_ticks = player.entity_push_hint_ticks.saturating_sub(1);

    let actual_dx = input.to_loc.x - input.prev_loc.x;
    let actual_dy = input.to_loc.y - input.prev_loc.y;
    let actual_dz = input.to_loc.z - input.prev_loc.z;
    let eff_height = if player.sneaking {
        if input.protocol >= PROTOCOL_1_14 {
            input.pose_height.min(1.5)
        } else if input.protocol >= PROTOCOL_1_9 {
            input.pose_height.min(1.65)
        } else {
            input.pose_height.max(0.1)
        }
    } else {
        input.pose_height.max(0.1)
    };
    let start_aabb = Aabb::from_player_pose(&input.prev_loc, eff_height);
    let to_aabb = Aabb::from_player_pose(&input.to_loc, eff_height);
    let was_on_ground = if player.pred_initialized {
        player.pred_was_on_ground
    } else {
        input.prev_loc.on_ground
    };

    let (medium, pre_surface) =
        detect_medium(input.cache, start_aabb, was_on_ground, input.protocol);

    // Exempt creative/spectator flight, vehicles, or unloaded chunks from physics violations.
    let feet_pos = BlockPos::new(
        input.to_loc.x.floor() as i32,
        input.to_loc.y.floor() as i32,
        input.to_loc.z.floor() as i32,
    );
    let cur_tick = if player.client_tick_counter > 0 {
        player.client_tick_counter
    } else {
        input.current_tick
    };
    if input.is_flying || input.in_vehicle || !input.cache.is_pos_loaded(feet_pos) {
        player.pred_vx = actual_dx;
        player.pred_vy = actual_dy;
        player.pred_vz = actual_dz;
        player.pred_initialized = true;
        player.pred_was_on_ground = input.to_loc.on_ground;
        player.pred_was_in_water = medium.in_water;
        player.pred_was_in_lava = medium.in_lava;
        player.pred_was_in_web = medium.in_web;
        player.pred_was_in_ladder = medium.in_ladder;
        player.pred_was_on_ice = false;
        player.last_pre_col_vy = 0.0;
        player.pending_attack_slowdown = false;
        player.was_sprinting_on_attack = false;
        player.must_attack_slow = false;
        player.same_tick_attack_count = 0;
        player.attack_kb_enchant_level = 0;
        player.pred_sneak_clamped = false;
        player.pred_prev_sprinting = player.sprinting;
        if player.sprinting {
            player.last_sprinted_tick = cur_tick.max(1);
        }
        player.prev_horiz_disp = actual_dx.hypot(actual_dz);
        player.pred_uncertainty_003 = !input.has_position;
        player.prev_packet_had_no_position = !input.has_position;
        return MovementPredictionOutput {
            best_residual: 0.0,
            best_horiz_residual: 0.0,
            best_vert_residual: 0.0,
            next_vx: actual_dx,
            next_vy: actual_dy,
            next_vz: actual_dz,
            collided_ground: input.to_loc.on_ground,
            collided_horizontally: false,
            collided_ceiling: false,
            stepped: false,
            matched_kb_idx: None,
            in_water: medium.in_water,
            in_lava: medium.in_lava,
            in_web: medium.in_web,
            in_ladder: medium.in_ladder,
            findings: Vec::new(),
        };
    }

    // Collect all 3D collision boxes in the swept bounding volume ONCE into a stack BoxList.
    let zc = zero_clamp_threshold(input.protocol);
    let (raw_vx, raw_vy, raw_vz) = if player.pred_initialized {
        (player.pred_vx, player.pred_vy, player.pred_vz)
    } else {
        let init_vy = if player.velocity.1.abs() > 1e-9 {
            player.velocity.1
        } else if (!was_on_ground
            && (medium.in_water
                || medium.in_lava
                || medium.in_web
                || medium.in_ladder
                || player.levitation_amplifier > 0
                || player.slow_falling_amplifier > 0))
            || (was_on_ground && !input.to_loc.on_ground && actual_dy.abs() < 1e-4)
        {
            0.0
        } else {
            MC_GROUND_CARRIED_VY
        };
        (player.velocity.0, init_vy, player.velocity.2)
    };
    let vx0 = clamp_near_zero(raw_vx, zc);
    let vy0 = clamp_near_zero(raw_vy, zc);
    let vz0 = clamp_near_zero(raw_vz, zc);

    let pad_x = vx0.abs().clamp(0.6, 4.0);
    let pad_y = vy0.abs().clamp(0.8, 4.0);
    let pad_z = vz0.abs().clamp(0.6, 4.0);
    let query_aabb = start_aabb
        .expand_coord(actual_dx, actual_dy, actual_dz)
        .expanded(pad_x, pad_y, pad_z);

    // Protocol 210 (MC 1.10.0 vs 1.10.1/1.10.2) dual Farmland height (`1.0` vs `0.9375`):
    // if the client stands flush at `by + 1.0` atop Farmland, use `1.0` farmland boxes so
    // ground support & horizontal friction stay synced across ticks before stepping up.
    let box_protocol = if input.protocol == 210 {
        let mut standing_on_full_farmland = false;
        let by_under = (start_aabb.min_y - 0.05).floor() as i32;
        if (start_aabb.min_y - f64::from(by_under + 1)).abs() < 0.02 {
            let min_bx = start_aabb.min_x.floor() as i32;
            let max_bx = (start_aabb.max_x - 1e-9).floor() as i32;
            let min_bz = start_aabb.min_z.floor() as i32;
            let max_bz = (start_aabb.max_z - 1e-9).floor() as i32;
            'farm: for bx in min_bx..=max_bx {
                for bz in min_bz..=max_bz {
                    if input.cache.get_or_air(BlockPos::new(bx, by_under, bz)).block_id()
                        == block::FARMLAND
                    {
                        standing_on_full_farmland = true;
                        break 'farm;
                    }
                }
            }
        }
        if standing_on_full_farmland {
            110
        } else {
            input.protocol
        }
    } else {
        input.protocol
    };

    let mut boxes = BoxList::new();
    collect_movement_boxes(
        input.cache,
        query_aabb,
        start_aabb,
        box_protocol,
        &mut boxes,
    );

    let had_packet_003 =
        player.pred_uncertainty_003 || !input.has_position || player.prev_packet_had_no_position;
    let had_rest_003 =
        input.protocol >= PROTOCOL_1_9 && was_on_ground && player.prev_horiz_disp == 0.0;
    let had_003_uncertainty = had_packet_003 || had_rest_003;
    let consumable_finish_exempt = player.last_using_item_is_consumable
        && player.using_item_since_ms > 0
        && input.now_ms.saturating_sub(player.using_item_since_ms)
            >= (32 * 50u64).saturating_sub(
                u64::from(player.tx_tracker.effective_rtt_ms(player.ping_ms)) + 150,
            );
    let underwater_use_exempt = input.protocol >= PROTOCOL_1_13 && medium.in_water;
    let using_item_active = player.using_item
        && !consumable_finish_exempt
        && !underwater_use_exempt
        && (player.using_item_since_ms == 0
            || input.now_ms.saturating_sub(player.using_item_since_ms) >= 100);
    let slow_amp = if player.slowness_amplifier > 0
        && input.now_ms >= player.slowness_active_after_ms
    {
        player.slowness_amplifier
    } else {
        0
    };
    // Strict vanilla 1.8.9 `0.6x` slowdown rule: applies ONLY when sprinting on attack OR holding
    // Knockback-enchanted item (`attack_kb_enchant_level > 0`), never on bare non-sprinting clicks.
    let can_attack_slow = player.pending_attack_slowdown
        || player.was_sprinting_on_attack
        || player.attack_kb_enchant_level > 0
        || player.must_attack_slow;
    let can_attack_slow_for_kb = can_attack_slow
        || (input.current_tick > 1
            && player.last_attack_client_tick + 1 == input.current_tick
            && player.pred_prev_sprinting);
    let allow_web_exit = !medium.in_web && player.pred_was_in_web;
    let has_explosion = input.pending_explosion_kb.is_some()
        || player.pending_vertical_kbs.iter().any(|v| v.is_additive);

    // Early-exit exact vanilla `< 0.03` `!has_position` handling:
    // - Landing within `< 0.035` of a solid floor (`to_loc.on_ground == true`): cleanly mark grounded.
    // - Legitimate 1.8.9 jump-apex skip (`|vy0| <= 0.035 && h0 <= 0.035`): advance gravity and carry
    //   `skipped_apex_dy` so tick T+1 matches combined displacement, while mid-air `!has_position`
    //   hover spam (`|vy0| > 0.035`) falls through and ALWAYS flags `Fly`!
    if !input.has_position {
        let near_floor_003 = input.to_loc.on_ground
            && has_3d_box_support(to_aabb, boxes.as_slice(), 0.035);
        if !was_on_ground && near_floor_003 {
            let floor_gap = vertical_gap_to_floor(to_aabb, boxes.as_slice()).clamp(0.0, 0.035);
            let landed_surface = probe_surface(
                input.cache,
                to_aabb.offset(0.0, -floor_gap, 0.0),
                true,
                input.protocol,
            );
            let (next_vy, skipped_dy) = if !player.sneaking
                && vy0 < -0.01
                && (landed_surface.on_slime || landed_surface.on_bed_1_12)
            {
                let g_fall = if player.slow_falling_amplifier > 0 {
                    MC_SLOW_FALLING_GRAVITY
                } else {
                    MC_GRAVITY
                };
                let post_col_vy = compute_bounce_post_col_vy(
                    vy0,
                    -floor_gap,
                    g_fall,
                    landed_surface.on_slime,
                    input.protocol,
                );
                ((post_col_vy - MC_GRAVITY) * MC_GRAVITY_DRAG, -floor_gap)
            } else {
                (MC_GROUND_CARRIED_VY, 0.0)
            };
            player.pred_vx = 0.0;
            player.pred_vy = next_vy;
            player.pred_vz = 0.0;
            player.pred_initialized = true;
            player.pred_was_on_ground = true;
            player.pred_collided_ground = true;
            player.pred_was_on_ice = landed_surface.on_ice;
            if medium.on_ice || landed_surface.on_ice {
                player.ice_ticks = 20;
            } else {
                player.ice_ticks = player.ice_ticks.saturating_sub(1);
            }
            if !landed_surface.on_ice {
                player.air_ice_ticks = 0;
            }
            player.last_pre_col_vy = if vy0 < -0.01 { vy0 } else { 0.0 };
            player.pending_attack_slowdown = false;
            player.was_sprinting_on_attack = false;
            player.must_attack_slow = false;
            player.same_tick_attack_count = 0;
            player.attack_kb_enchant_level = 0;
            player.pred_sneak_clamped = false;
            player.pred_prev_sprinting = player.sprinting;
            if player.sprinting {
                player.last_sprinted_tick = cur_tick.max(1);
            }
            player.prev_horiz_disp = 0.0;
            player.pred_uncertainty_003 = true;
            player.prev_packet_had_no_position = true;
            player.skipped_apex_dy = skipped_dy;
            player.skipped_apex_ticks = 0;
            return MovementPredictionOutput {
                best_residual: 0.0,
                best_horiz_residual: 0.0,
                best_vert_residual: 0.0,
                next_vx: 0.0,
                next_vy,
                next_vz: 0.0,
                collided_ground: true,
                collided_horizontally: false,
                collided_ceiling: false,
                stepped: false,
                matched_kb_idx: None,
                in_water: medium.in_water,
                in_lava: medium.in_lava,
                in_web: medium.in_web,
                in_ladder: medium.in_ladder,
                findings: Vec::new(),
            };
        }
        let max_apex_skips = if player.slow_falling_amplifier > 0 {
            4
        } else {
            2
        };
        if !was_on_ground
            && !input.to_loc.on_ground
            && !medium.in_water
            && !medium.in_lava
            && !medium.in_web
            && !medium.in_ladder
            && (player.skipped_apex_dy + vy0).abs() <= 0.035
            && vx0.hypot(vz0) <= 0.035
            && player.skipped_apex_ticks < max_apex_skips
        {
            let next_vy = if player.levitation_amplifier > 0 {
                (vy0 + (0.05 * f64::from(player.levitation_amplifier) - vy0) * 0.2)
                    * MC_GRAVITY_DRAG
            } else {
                let g = if player.slow_falling_amplifier > 0 && vy0 <= 0.0 {
                    MC_SLOW_FALLING_GRAVITY
                } else {
                    MC_GRAVITY
                };
                (vy0 - g) * MC_GRAVITY_DRAG
            };
            player.skipped_apex_dy += vy0;
            player.skipped_apex_ticks = player.skipped_apex_ticks.saturating_add(1);
            player.pred_vx = vx0 * MC_AIR_SLIP;
            player.pred_vy = next_vy;
            player.pred_vz = vz0 * MC_AIR_SLIP;
            player.pred_initialized = true;
            player.pred_was_on_ground = false;
            player.pred_collided_ground = false;
            if medium.on_ice || player.pred_was_on_ice {
                player.air_ice_ticks = 12;
            } else {
                player.air_ice_ticks = player.air_ice_ticks.saturating_sub(1);
            }
            player.ice_ticks = player.ice_ticks.saturating_sub(1);
            player.pred_was_on_ice = false;
            player.last_pre_col_vy = 0.0;
            player.pending_attack_slowdown = false;
            player.was_sprinting_on_attack = false;
            player.must_attack_slow = false;
            player.same_tick_attack_count = 0;
            player.attack_kb_enchant_level = 0;
            player.pred_sneak_clamped = false;
            player.pred_prev_sprinting = player.sprinting;
            if player.sprinting {
                player.last_sprinted_tick = cur_tick.max(1);
            }
            player.prev_horiz_disp = 0.0;
            player.pred_uncertainty_003 = true;
            player.prev_packet_had_no_position = true;
            return MovementPredictionOutput {
                best_residual: 0.0,
                best_horiz_residual: 0.0,
                best_vert_residual: 0.0,
                next_vx: player.pred_vx,
                next_vy,
                next_vz: player.pred_vz,
                collided_ground: false,
                collided_horizontally: false,
                collided_ceiling: false,
                stepped: false,
                matched_kb_idx: None,
                in_water: medium.in_water,
                in_lava: medium.in_lava,
                in_web: medium.in_web,
                in_ladder: medium.in_ladder,
                findings: Vec::new(),
            };
        }
    }

    // Exact 1.20+ (`mainSupportingBlockPos`) ice overhang retention: when stepping off an ice
    // block onto air with neither center nor corners touching another solid block, preserve
    // ice drag (`0.98 * 0.91 = 0.8918`) on that single overhang exit tick.
    let primary_pre_slip = if was_on_ground
        && !input.to_loc.on_ground
        && player.pred_was_on_ice
        && pre_surface.center_no_support
        && !pre_surface.any_corner_supported
    {
        0.98 * MC_AIR_SLIP
    } else {
        pre_surface.slip
    };

    let in_combat = player.last_attack_ms > 0
        && input.now_ms.saturating_sub(player.last_attack_ms) <= 2_500;
    let recent_bridging = player.last_bridge_place_ms > 0
        && input.now_ms.saturating_sub(player.last_bridge_place_ms) <= 2_000;
    let recent_sprint_for_jump = player.sprinting
        || player.was_sprinting_on_attack
        || (player.last_sprinted_tick > 0
            && cur_tick.saturating_sub(player.last_sprinted_tick) <= 2);
    let allow_double_attack_slow = player.attack_kb_enchant_level > 0
        && player.same_tick_attack_count >= 2
        && input.protocol < PROTOCOL_1_9;
    let mut sim_ctx = SimContext {
        start_aabb,
        medium,
        was_on_ground,
        pre_slip: primary_pre_slip,
        sneaking: player.sneaking,
        sprinting: player.sprinting,
        prev_sprinting: player.pred_prev_sprinting,
        recent_sprint_for_jump,
        allow_double_attack_slow,
        prev_ceiling: player.prev_ceiling,
        using_item_active,
        speed_amp: player.speed_amplifier,
        slow_amp,
        jump_amp: player.jump_amplifier,
        lev_amp: player.levitation_amplifier,
        slow_fall_amp: player.slow_falling_amplifier,
        yaw: input.to_loc.yaw,
        pitch: input.to_loc.pitch,
        step_height: input.step_height,
        protocol: input.protocol,
        x_first_collision: false,
        trig_mode: TrigMode::Vanilla,
        require_sprinting_for_sprint_jump: false,
        allow_analog_fallback: !in_combat && !recent_bridging,
        boxes: boxes.as_slice(),
        cache: input.cache,
    };

    let item_use_startup_window = player.using_item
        || (player.using_item_since_ms > 0
            && input.now_ms.saturating_sub(player.using_item_since_ms) <= 150);
    let recent_sneak_transition = player.prev_sneaking_changed_ms > 0
        && input.now_ms.saturating_sub(player.prev_sneaking_changed_ms) <= 150;
    let kb_fallbacks = KbFallbackOpts {
        item_use_startup_window,
        recent_sneak_transition,
        alt_slip: pre_surface.alt_slip,
        in_shallow_or_surface_water: medium.in_shallow_or_surface_water,
    };

    let mut findings: Vec<MovementViolationKind> = Vec::new();

    // 1. 3D Multi-Box Phase check (independent of velocity residual; blocks partial-block phasing).
    //    Buffers 1-tick ShallowClip on `phase_buffer`, preserves buffer while `StillInside`,
    //    and flags `DeepPhase` immediately with setback weight.
    let (phase_outcome, phase_depth) = check_phase_3d_detailed(player, input);
    match phase_outcome {
        Phase3dOutcome::Clean => {
            player.phase_buffer = (player.phase_buffer - 0.5).max(0.0);
        }
        Phase3dOutcome::StillInside => {
            // Do not decay `phase_buffer` while remaining inside a solid collision box.
        }
        Phase3dOutcome::ShallowClip => {
            player.phase_buffer += 1.0;
            if player.phase_buffer >= 1.8 {
                player.phase_buffer = 1.0;
                findings.push(MovementViolationKind::Phase {
                    subcheck: "Clip3D",
                    detail_en: format!("3D block clip depth={phase_depth:.3}"),
                    detail_zh: format!("三维碰撞箱穿模 depth={phase_depth:.3}"),
                    vl_weight: 1.5,
                    is_deep: false,
                });
            }
        }
        Phase3dOutcome::DeepPhase => {
            player.phase_buffer += 2.0;
            findings.push(MovementViolationKind::Phase {
                subcheck: "Phase3D",
                detail_en: format!("3D block phase/tunnel depth={phase_depth:.3}"),
                detail_zh: format!("三维穿墙/穿透碰撞箱 depth={phase_depth:.3}"),
                vl_weight: 4.0,
                is_deep: true,
            });
        }
    }

    // 2. Strict Prediction-Based AntiKB / Velocity verification.
    let (matched_kb_idx, matched_kb_eval, vel_finding, micro_kb_consumed) = verify_knockbacks(
        player,
        &sim_ctx,
        (vx0, vy0, vz0),
        has_explosion,
        kb_fallbacks,
        actual_dx,
        actual_dy,
        actual_dz,
        can_attack_slow_for_kb,
        allow_web_exit,
        had_packet_003,
        entity_push_active,
        input.now_ms,
    );
    let had_velocity_finding = vel_finding.is_some();
    if let Some(vf) = vel_finding {
        findings.push(vf);
    }

    // 3. Build stack base-velocity candidate list for full legal movement prediction.
    let mut base_list = BaseVelList::new();
    base_list.push(BaseVelCandidate {
        vx: vx0,
        vy: vy0,
        vz: vz0,
        kind: BaseCandidateKind::Normal,
    });

    // If the previous tick was clamped by `apply_sneak_edge_clamp`, also allow zeroed
    // horizontal base velocity `(0, vy0, 0)` so stepping off a sneak-clamped bridge edge onto a
    // newly placed block never triggers `Speed (Prediction)`.
    if player.pred_sneak_clamped && (vx0 != 0.0 || vz0 != 0.0) {
        base_list.push(BaseVelCandidate {
            vx: 0.0,
            vy: vy0,
            vz: 0.0,
            kind: BaseCandidateKind::Normal,
        });
    }

    if !player.pred_initialized {
        if vx0 != 0.0 || vz0 != 0.0 {
            base_list.push(BaseVelCandidate {
                vx: 0.0,
                vy: vy0,
                vz: 0.0,
                kind: BaseCandidateKind::Normal,
            });
        }
        // When syncing right after an exempt/disabled period mid-air (e.g. Creative->Survival
        // or hot-reload mid-jump), `player.velocity.1` is the previous tick's displacement BEFORE
        // end-of-tick gravity, so the current tick's carried velocity is `(prev_dy - g) * 0.98`.
        if !was_on_ground && player.velocity.1.abs() > 1e-9 {
            let g = if player.slow_falling_amplifier > 0 && player.velocity.1 <= 0.0 {
                MC_SLOW_FALLING_GRAVITY
            } else {
                MC_GRAVITY
            };
            let post_grav_vy = (player.velocity.1 - g) * MC_GRAVITY_DRAG;
            base_list.push(BaseVelCandidate {
                vx: vx0,
                vy: post_grav_vy,
                vz: vz0,
                kind: BaseCandidateKind::Normal,
            });
        }
        // On the very first uninitialized tick after join/reset, allow a single vanilla-capped
        // steady-state prior horizontal velocity along the movement direction (never exceeding
        // vanilla sprint speed), locking `pred_vx/vz` cleanly for strict tick 2+ prediction.
        let act_h = actual_dx.hypot(actual_dz);
        if act_h > 0.03 && !medium.in_web && !using_item_active {
            let speed_mult = 1.0 + 0.2 * f64::from(player.speed_amplifier);
            let max_prior_h = if player.sneaking && was_on_ground {
                0.04 * speed_mult
            } else if medium.on_ice {
                0.70 * speed_mult
            } else if was_on_ground && !input.to_loc.on_ground && actual_dy > 0.35 {
                // Steady-state sprint speed before sprint-jump boost (`0.285 * 0.91`)
                0.29 * speed_mult
            } else if was_on_ground {
                0.18 * speed_mult
            } else {
                0.35 * speed_mult
            };
            let prior_ratio = if was_on_ground { 0.65 } else { 0.95 };
            let prior_h = (act_h * prior_ratio).min(max_prior_h);
            let dir_x = actual_dx / act_h;
            let dir_z = actual_dz / act_h;
            base_list.push(BaseVelCandidate {
                vx: dir_x * prior_h,
                vy: vy0,
                vz: dir_z * prior_h,
                kind: BaseCandidateKind::Normal,
            });
            // On ground sprint-jump takeoff, also allow exact prior velocity in `[0..=max_prior_h]`
            // matching a walk-to-sprint-jump transition (`act_h - (0.2 + ground_sprint_accel)`).
            if was_on_ground && !input.to_loc.on_ground && actual_dy > 0.35 && !player.sneaking {
                let ground_sprint_accel = if medium.on_ice { 0.0292 } else { 0.1274 } * speed_mult;
                let jump_accel = MC_SPRINT_JUMP_BOOST + ground_sprint_accel;
                let exact_prior = (act_h - jump_accel).clamp(0.0, max_prior_h);
                if (exact_prior - prior_h).abs() > 0.01 {
                    base_list.push(BaseVelCandidate {
                        vx: dir_x * exact_prior,
                        vy: vy0,
                        vz: dir_z * exact_prior,
                        kind: BaseCandidateKind::Normal,
                    });
                }
            }
        }
    }

    if player.post_tp_zero_vy_pending {
        player.post_tp_zero_vy_pending = false;
        base_list.push(BaseVelCandidate {
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            kind: BaseCandidateKind::PostTpZero,
        });
    }

    // First tick leaving an unloaded or freshly-streamed chunk-grace window: allow exact bounded
    // velocity handoff from either client unloaded-chunk freeze `(0, 0, 0)` OR the previous tick's
    // carried post-drag / post-gravity velocity, then consume the flag so tick 2+ stays strict.
    let from_unloaded_chunk = player.prev_tick_unloaded_chunk;
    player.prev_tick_unloaded_chunk = false;
    player.prev_tick_unloaded_vy = 0.0;
    if from_unloaded_chunk {
        let (pvx, pvy, pvz) = player.velocity;
        let g = if player.slow_falling_amplifier > 0 && pvy <= 0.0 {
            MC_SLOW_FALLING_GRAVITY
        } else {
            MC_GRAVITY
        };
        let post_grav_vy = (pvy - g) * MC_GRAVITY_DRAG;
        base_list.push(BaseVelCandidate {
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            kind: BaseCandidateKind::Normal,
        });
        if medium.in_water {
            let water_vy = if input.protocol >= PROTOCOL_1_13 {
                pvy * 0.8 - 0.005
            } else {
                pvy * 0.8 - 0.02
            };
            base_list.push(BaseVelCandidate {
                vx: pvx * 0.8,
                vy: water_vy,
                vz: pvz * 0.8,
                kind: BaseCandidateKind::Normal,
            });
            if input.protocol >= PROTOCOL_1_13 {
                base_list.push(BaseVelCandidate {
                    vx: pvx * 0.9,
                    vy: pvy * 0.8,
                    vz: pvz * 0.9,
                    kind: BaseCandidateKind::Normal,
                });
            }
        } else if was_on_ground {
            base_list.push(BaseVelCandidate {
                vx: 0.0,
                vy: MC_GROUND_CARRIED_VY,
                vz: 0.0,
                kind: BaseCandidateKind::Normal,
            });
            base_list.push(BaseVelCandidate {
                vx: pvx * primary_pre_slip,
                vy: MC_GROUND_CARRIED_VY,
                vz: pvz * primary_pre_slip,
                kind: BaseCandidateKind::Normal,
            });
            base_list.push(BaseVelCandidate {
                vx: pvx * MC_AIR_SLIP,
                vy: MC_GROUND_CARRIED_VY,
                vz: pvz * MC_AIR_SLIP,
                kind: BaseCandidateKind::Normal,
            });
        } else {
            let stone_slip = 0.6 * MC_AIR_SLIP;
            base_list.push(BaseVelCandidate {
                vx: pvx * MC_AIR_SLIP,
                vy: post_grav_vy,
                vz: pvz * MC_AIR_SLIP,
                kind: BaseCandidateKind::Normal,
            });
            base_list.push(BaseVelCandidate {
                vx: pvx * stone_slip,
                vy: post_grav_vy,
                vz: pvz * stone_slip,
                kind: BaseCandidateKind::Normal,
            });
            base_list.push(BaseVelCandidate {
                vx: pvx,
                vy: post_grav_vy,
                vz: pvz,
                kind: BaseCandidateKind::Normal,
            });
        }
    }

    if had_003_uncertainty && (was_on_ground || input.has_position) {
        base_list.push(BaseVelCandidate {
            vx: 0.0,
            vy: vy0,
            vz: 0.0,
            kind: BaseCandidateKind::UncertaintyZero,
        });
        if was_on_ground || vy0.abs() <= 0.04 {
            base_list.push(BaseVelCandidate {
                vx: 0.0,
                vy: 0.0,
                vz: 0.0,
                kind: BaseCandidateKind::UncertaintyZero,
            });
        }
    }

    // Carry-over from previously skipped `< 0.03` `!has_position` apex ticks (applied ONLY to
    // reported displacement `col.dy`, NEVER baked into carried `next_vy`!).
    let prior_skipped_apex_dy = player.skipped_apex_dy;
    player.skipped_apex_dy = 0.0;
    player.skipped_apex_ticks = 0;

    if let Some((ex, ey, ez)) = input.pending_explosion_kb {
        base_list.push(BaseVelCandidate {
            vx: vx0 + ex,
            vy: vy0 + ey,
            vz: vz0 + ez,
            kind: BaseCandidateKind::ExplosionAdditive,
        });
    }

    // Slime / 1.12+ Bed bounce base candidate (from unclipped impact velocity `last_pre_col_vy`
    // OR initial bounce takeoff when starting on a bouncy surface with `!pred_initialized`,
    // strictly bounded by terminal velocity).
    if was_on_ground && (medium.on_slime || medium.on_bed_1_12) && !player.sneaking {
        let prev_fall_vy = player
            .last_pre_col_vy
            .min(player.velocity.1)
            .min(player.pred_vy);
        let min_fall_vy = if input.protocol >= PROTOCOL_26_2 {
            -0.01
        } else {
            -0.085
        };
        if prev_fall_vy < min_fall_vy {
            let g_fall = if player.slow_falling_amplifier > 0 {
                MC_SLOW_FALLING_GRAVITY
            } else {
                MC_GRAVITY
            };
            // On `26.2+`, `simulate_candidate` on the landing tick already computes the exact
            // sub-tick bounce velocity into `vy0` using `col.dy`. Only emit a fallback candidate
            // when we have the exact reported landing `player.velocity.1 < 0` or when `vy0 <= 0`
            // (e.g. landing tick missed an edge surface or `< 0.035` skip).
            let land_dy = if player.velocity.1 < 0.0 {
                Some(player.velocity.1.max(prev_fall_vy))
            } else if vy0 <= 0.0 {
                Some(0.0)
            } else {
                None
            };
            if let Some(col_dy) = land_dy {
                let post_col = compute_bounce_post_col_vy(
                    prev_fall_vy,
                    col_dy,
                    g_fall,
                    medium.on_slime,
                    input.protocol,
                );
                let post_grav_bounce = (post_col - MC_GRAVITY) * MC_GRAVITY_DRAG;
                if post_grav_bounce > 0.0 && (post_grav_bounce - vy0).abs() > 1e-6 {
                    base_list.push(BaseVelCandidate {
                        vx: vx0,
                        vy: post_grav_bounce,
                        vz: vz0,
                        kind: BaseCandidateKind::Bounce,
                    });
                }
            }
            // On `26.2+`, also accept the strictly-lower classic `1.12–26.1` bounce
            // (`(-pre_col_vy * 0.66 - 0.08) * 0.98` for Bed / `(-pre_col_vy - 0.08) * 0.98` for
            // Slime) for ViaVersion/translated clients without ever permitting upward Fly/HighJump.
            if input.protocol >= PROTOCOL_26_2 && prev_fall_vy < -0.085 {
                let legacy_mult = if medium.on_slime { 1.0 } else { 0.66 };
                let legacy_bounce = (-prev_fall_vy * legacy_mult - MC_GRAVITY) * MC_GRAVITY_DRAG;
                if legacy_bounce > 0.0 && (legacy_bounce - vy0).abs() > 1e-6 {
                    base_list.push(BaseVelCandidate {
                        vx: vx0,
                        vy: legacy_bounce,
                        vz: vz0,
                        kind: BaseCandidateKind::Bounce,
                    });
                }
            }
        } else if !player.pred_initialized && actual_dy > 0.42 {
            let max_bounce = if medium.on_slime {
                3.92
            } else if input.protocol >= PROTOCOL_26_2 {
                2.94
            } else {
                2.60
            };
            if actual_dy <= max_bounce {
                base_list.push(BaseVelCandidate {
                    vx: vx0,
                    vy: actual_dy,
                    vz: vz0,
                    kind: BaseCandidateKind::Bounce,
                });
            }
        }
        // Allow non-bouncing grounded stay on slime/bed (e.g. 1.12–1.19 edge landing without
        // `mainSupportingBlockPos` or 1-tick sneak-on-impact RTT) without permitting upward fly.
        if vy0 > 0.0 {
            base_list.push(BaseVelCandidate {
                vx: vx0,
                vy: MC_GROUND_CARRIED_VY,
                vz: vz0,
                kind: BaseCandidateKind::Normal,
            });
        }
    }

    // Water / Lava shoreline jump candidate after horizontal collision OR adjacent shoreline wall
    // (also checking `0.35` below feet on the single liquid-to-air exit tick when ascending out of
    // a pool over a shoreline ledge whose top is just below `start_aabb.min_y`).
    let exited_liquid_over_ledge = !medium.in_water
        && !medium.in_lava
        && (player.pred_was_in_water || player.pred_was_in_lava)
        && player.velocity.1 > 0.05
        && has_adjacent_solid_wall(
            input.cache,
            start_aabb.offset(0.0, -0.35, 0.0),
            input.protocol,
        );
    if (medium.in_water || medium.in_lava || player.pred_was_in_water || player.pred_was_in_lava)
        && (player.pred_collided_horizontally
            || has_adjacent_solid_wall(input.cache, start_aabb, input.protocol)
            || exited_liquid_over_ledge)
    {
        base_list.push(BaseVelCandidate {
            vx: vx0,
            vy: MC_SHORELINE_JUMP_VY,
            vz: vz0,
            kind: BaseCandidateKind::Shoreline,
        });
    }

    // 1-tick liquid-to-air exit gravity continuation: when a player emerges through the top
    // `0.111` (1.13+ `8/9` water surface) or `0.401` (1.8.9 contracted `handleWaterMovement` box)
    // of a surface liquid block, the client already switched to air gravity (or released forward
    // against a shoreline wall) 1 tick before leaving the full voxel `y + 1.0`, yielding a
    // strictly LOWER carried `vy` than a repeated `+0.30` shoreline wall-climb impulse.
    if !medium.in_water
        && !medium.in_lava
        && (player.pred_was_in_water || player.pred_was_in_lava)
        && !was_on_ground
        && player.velocity.1 > 0.0
    {
        let air_exit_vy = (player.velocity.1 - MC_GRAVITY) * MC_GRAVITY_DRAG;
        if air_exit_vy < vy0 - 1e-4 {
            base_list.push(BaseVelCandidate {
                vx: vx0,
                vy: air_exit_vy,
                vz: vz0,
                kind: BaseCandidateKind::Normal,
            });
        }
        let liq_exit_vy = if player.pred_was_in_lava {
            player.velocity.1 * 0.5 - 0.02
        } else if input.protocol >= PROTOCOL_1_13 {
            player.velocity.1 * 0.8 - 0.005
        } else {
            player.velocity.1 * 0.8 - 0.02
        };
        if liq_exit_vy < vy0 - 1e-4 && (liq_exit_vy - air_exit_vy).abs() > 1e-3 {
            base_list.push(BaseVelCandidate {
                vx: vx0,
                vy: liq_exit_vy,
                vz: vz0,
                kind: BaseCandidateKind::Normal,
            });
        }
    }

    // Exact `1.13+` water gravity (`-0.005`) vs legacy/ViaVersion `-0.02` carried-velocity
    // compatibility: when previously in water (`pred_was_in_water`), also test the strictly
    // lower `-0.015`-shifted carried velocity (`prev_vy * 0.8 - 0.02`) so both `-0.005` and
    // `-0.02` water gravity trajectories match with 0 residual without ever loosening upward
    // fly, WaterFly, or Jesus detection.
    if input.protocol >= PROTOCOL_1_13
        && player.pred_was_in_water
        && !was_on_ground
        && !medium.in_lava
    {
        let legacy_water_vy = clamp_near_zero(player.pred_vy - 0.015, zc);
        if (legacy_water_vy - vy0).abs() > 1e-6 {
            base_list.push(BaseVelCandidate {
                vx: vx0,
                vy: legacy_water_vy,
                vz: vz0,
                kind: BaseCandidateKind::Normal,
            });
        }
    }

    // Ladder steady climb candidate (`(0.2 - 0.08) * 0.98F = 0.1176`) and active climb impulse (`0.2`).
    if medium.in_ladder {
        base_list.push(BaseVelCandidate {
            vx: vx0,
            vy: MC_LADDER_CLIMB_VY,
            vz: vz0,
            kind: BaseCandidateKind::LadderClimb,
        });
        if !medium.in_water && !medium.in_lava {
            base_list.push(BaseVelCandidate {
                vx: vx0,
                vy: 0.2,
                vz: vz0,
                kind: BaseCandidateKind::LadderClimb,
            });
        }
        if player.sneaking && !medium.in_water {
            base_list.push(BaseVelCandidate {
                vx: vx0,
                vy: 0.0,
                vz: vz0,
                kind: BaseCandidateKind::LadderClimb,
            });
        }
    }

    // Levitation / SlowFalling RTT-expiry transition candidate: if the vertical potion expired
    // on the client at the end of the previous tick (while server still held its 1-RTT tail),
    // the client's carried velocity on THIS tick is exact normal gravity `(prev_dy - g) * 0.98`.
    if !was_on_ground
        && (player.levitation_amplifier > 0
            || player.slow_falling_amplifier > 0
            || player.prev_tick_fly_potion)
    {
        let expired_vy = (player.velocity.1 - MC_GRAVITY) * MC_GRAVITY_DRAG;
        base_list.push(BaseVelCandidate {
            vx: vx0,
            vy: expired_vy,
            vz: vz0,
            kind: BaseCandidateKind::Normal,
        });
        if player.prev_tick_fly_potion
            && player.levitation_amplifier == 0
            && player.slow_falling_amplifier == 0
        {
            // 1-tick exit transition when client received potion removal on this tick.
            base_list.push(BaseVelCandidate {
                vx: vx0,
                vy: player.velocity.1,
                vz: vz0,
                kind: BaseCandidateKind::Normal,
            });
        }
    }

    // Flowing water current push candidate (`FLOWING_WATER` or `WATER` with non-zero level meta):
    // vanilla current flow can accelerate swimming players up to ~0.42 blocks/tick horizontally.
    if medium.in_water && medium.has_flowing_water {
        let act_h = actual_dx.hypot(actual_dz);
        if act_h > 0.02 && act_h <= 0.43 {
            base_list.push(BaseVelCandidate {
                vx: actual_dx,
                vy: vy0,
                vz: actual_dz,
                kind: BaseCandidateKind::Normal,
            });
        }
    }

    // Active Levitation upward drift candidate (strictly bounded by `0.05 * amp + 0.12`).
    if player.levitation_amplifier > 0 {
        let max_lev_vy = 0.05 * f64::from(player.levitation_amplifier) + 0.12;
        if actual_dy > 0.0 && actual_dy <= max_lev_vy {
            base_list.push(BaseVelCandidate {
                vx: vx0,
                vy: actual_dy,
                vz: vz0,
                kind: BaseCandidateKind::Normal,
            });
        }
    }

    // Single-tick ceiling-clamp continuation: immediately after bonking a solid ceiling,
    // allow 1 tick of `dy = 0.0` while head remains pressed against the ceiling block.
    if player.prev_ceiling && actual_dy.abs() < 1e-4 && !was_on_ground {
        let head_probe = Aabb::new(
            start_aabb.min_x + 0.01,
            start_aabb.max_y - 0.01,
            start_aabb.min_z + 0.01,
            start_aabb.max_x - 0.01,
            start_aabb.max_y + 0.04,
            start_aabb.max_z - 0.01,
        );
        if any_box_intersects(head_probe, boxes.as_slice()) {
            base_list.push(BaseVelCandidate {
                vx: vx0,
                vy: 0.0,
                vz: vz0,
                kind: BaseCandidateKind::Normal,
            });
        }
    }

    // Active Slow Falling downward descent candidate (strictly downward `actual_dy < 0`,
    // never upward, preserving Slow Falling upward flight & post-expiry SlowGlide detection).
    if player.slow_falling_amplifier > 0
        && !was_on_ground
        && (-0.50..-0.005).contains(&actual_dy)
    {
        base_list.push(BaseVelCandidate {
            vx: vx0,
            vy: actual_dy,
            vz: vz0,
            kind: BaseCandidateKind::Normal,
        });
    }

    // 4. Run brute-force legal input-space search across all base candidates (`TrigMode::Vanilla`).
    let mut best: Option<BestEval> = matched_kb_eval;
    for &base in base_list.as_slice() {
        search_inputs_for_base(
            &sim_ctx,
            base,
            actual_dx,
            actual_dy,
            actual_dz,
            can_attack_slow,
            false,
            allow_web_exit,
            &mut best,
        );
    }

    // 4-fastmath. Lazy second pass for OptiFine 1.8.9 HD U 4,096-entry FastMath LUT:
    // zero overhead on standard Vanilla clients (only runs when Vanilla residual > BASE_RESIDUAL_TOL)
    // and adopted strictly if FastMath yields a lower residual.
    if best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL) {
        let fast_ctx = SimContext {
            trig_mode: TrigMode::OptiFineFastMath,
            ..sim_ctx
        };
        let prev_res = best.as_ref().map_or(f64::INFINITY, |b| b.residual);
        let mut fast_best: Option<BestEval> = None;
        for &base in base_list.as_slice() {
            search_inputs_for_base(
                &fast_ctx,
                base,
                actual_dx,
                actual_dy,
                actual_dz,
                can_attack_slow,
                false,
                allow_web_exit,
                &mut fast_best,
            );
        }
        if let Some(fb) = fast_best {
            if fb.residual + 1e-9 < prev_res {
                best = Some(fb);
                sim_ctx.trig_mode = TrigMode::OptiFineFastMath;
            }
        }
    }

    // 4-water-surface. When `deflate(0.001)` touches water whose surface lies below
    // `strict_water_min_y` (`in_shallow_or_surface_water`), land physics ran first (zero FP on
    // shallow flowing water `level 5..7` walking/jumping); if land physics did not match cleanly,
    // also evaluate water physics for water-entry / shoreline-exit transitions (`1.13+` strictly
    // gated on non-hovering vertical motion `actual_dy.abs() > 0.015`, and Jesus stays excluded
    // on all versions because `min_y + 0.001 >= by + 1.0` never sets this flag).
    let allow_shallow_water_fallback = medium.in_shallow_or_surface_water
        && !medium.in_water
        && (input.protocol < PROTOCOL_1_13 || actual_dy.abs() > 0.015);
    let mut used_shallow_water = false;
    if allow_shallow_water_fallback
        && best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL)
    {
        let prev_best_res = best.as_ref().map_or(f64::INFINITY, |b| b.residual);
        let mut water_med = medium;
        water_med.in_water = true;
        let water_ctx = SimContext {
            medium: water_med,
            ..sim_ctx
        };
        let mut water_best: Option<BestEval> = None;
        for &base in base_list.as_slice() {
            search_inputs_for_base(
                &water_ctx,
                base,
                actual_dx,
                actual_dy,
                actual_dz,
                can_attack_slow,
                false,
                allow_web_exit,
                &mut water_best,
            );
        }
        if !player.pred_initialized && !was_on_ground && vy0.abs() > 1e-6 {
            search_inputs_for_base(
                &water_ctx,
                BaseVelCandidate {
                    vx: vx0,
                    vy: 0.0,
                    vz: vz0,
                    kind: BaseCandidateKind::Normal,
                },
                actual_dx,
                actual_dy,
                actual_dz,
                can_attack_slow,
                false,
                allow_web_exit,
                &mut water_best,
            );
        }
        if medium.has_flowing_water {
            let act_h = actual_dx.hypot(actual_dz);
            if act_h > 0.02 && act_h <= 0.43 {
                let flow_vy = if !player.pred_initialized && !was_on_ground {
                    0.0
                } else {
                    vy0
                };
                search_inputs_for_base(
                    &water_ctx,
                    BaseVelCandidate {
                        vx: actual_dx,
                        vy: flow_vy,
                        vz: actual_dz,
                        kind: BaseCandidateKind::Normal,
                    },
                    actual_dx,
                    actual_dy,
                    actual_dz,
                    can_attack_slow,
                    false,
                    allow_web_exit,
                    &mut water_best,
                );
            }
        }
        if let Some(wb) = water_best {
            if wb.residual + 1e-9 < prev_best_res {
                best = Some(wb);
                used_shallow_water = true;
            }
        }
    }
    let effective_in_water = medium.in_water || used_shallow_water;

    // 4-ice. Exact 1.20+ (`mainSupportingBlockPos`) single-tick ice overhang exit retention:
    // when stepping off an ice edge onto air (`center_no_support`) with an adjacent non-ice corner,
    // also test `pre_slip = 0.98 * 0.91 = 0.8918` on that overhang exit tick.
    if was_on_ground
        && !input.to_loc.on_ground
        && player.pred_was_on_ice
        && pre_surface.center_no_support
        && (sim_ctx.pre_slip - 0.98 * MC_AIR_SLIP).abs() > 1e-4
        && best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL)
    {
        let ice_overhang_ctx = SimContext {
            pre_slip: 0.98 * MC_AIR_SLIP,
            ..sim_ctx
        };
        for &base in base_list.as_slice() {
            search_inputs_for_base(
                &ice_overhang_ctx,
                base,
                actual_dx,
                actual_dy,
                actual_dz,
                can_attack_slow,
                false,
                allow_web_exit,
                &mut best,
            );
        }
    }

    // 4-slip-edge. On `protocol < 763` (`< 1.20`), when center vs corner slipperiness differ on
    // an edge tick (e.g. stepping onto/off Ice), test the alternate corner slipperiness candidate.
    if let Some(alt_slip) = pre_surface.alt_slip {
        if (alt_slip - sim_ctx.pre_slip).abs() > 1e-4
            && best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL)
        {
            let alt_slip_ctx = SimContext {
                pre_slip: alt_slip,
                ..sim_ctx
            };
            for &base in base_list.as_slice() {
                search_inputs_for_base(
                    &alt_slip_ctx,
                    base,
                    actual_dx,
                    actual_dy,
                    actual_dz,
                    can_attack_slow,
                    false,
                    allow_web_exit,
                    &mut best,
                );
            }
        }
    }

    // 4-item-start. Discrete `0.2x` item-use startup / transition candidate (within 150ms of
    // `using_item_since_ms` or while `player.using_item` is exempted during consumable finish /
    // 1.13+ underwater), ensuring active combat (`!allow_analog_fallback`) matches 0.2x cleanly.
    if item_use_startup_window
        && !sim_ctx.using_item_active
        && best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL)
    {
        let use_item_ctx = SimContext {
            using_item_active: true,
            ..sim_ctx
        };
        for &base in base_list.as_slice() {
            search_inputs_for_base(
                &use_item_ctx,
                base,
                actual_dx,
                actual_dy,
                actual_dz,
                can_attack_slow,
                false,
                allow_web_exit,
                &mut best,
            );
        }
    }

    // 4-sneak-trans. Discrete `0.3x` / `1.0x` 1-tick sneak transition candidate (within 150ms of
    // `prev_sneaking_changed_ms`) for packet-order immunity during active combat.
    if recent_sneak_transition && best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL) {
        let sneak_flip_ctx = SimContext {
            sneaking: !sim_ctx.sneaking,
            ..sim_ctx
        };
        for &base in base_list.as_slice() {
            search_inputs_for_base(
                &sneak_flip_ctx,
                base,
                actual_dx,
                actual_dy,
                actual_dz,
                can_attack_slow,
                false,
                allow_web_exit,
                &mut best,
            );
        }
    }

    // 4-pose. 1.14+ forced crouch (1.5) / crawl (0.6) under low ceilings activates vanilla
    // `LocalPlayer::isMovingSlowly()` (`0.3x` crouch input scaling, no sprint) even without
    // pressing Shift (`player.sneaking == false`).
    if input.protocol >= PROTOCOL_1_14
        && !player.sneaking
        && eff_height <= 1.55
        && best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL)
    {
        let slow_pose_ctx = SimContext {
            sneaking: true,
            ..sim_ctx
        };
        for &base in base_list.as_slice() {
            search_inputs_for_base(
                &slow_pose_ctx,
                base,
                actual_dx,
                actual_dy,
                actual_dz,
                can_attack_slow,
                false,
                allow_web_exit,
                &mut best,
            );
        }
    }

    // 4-stepjump. Step-jump off an adjacent partial block (`slab`, `carpet`, `trapdoor`, `snow`,
    // `cake`, `flower_pot`, `daylight_detector`, `repeater`): stepping up `0.0625..=0.5625` and
    // jumping in a single tick (`0.42 < actual_dy <= 0.60`), strictly requiring a real partial
    // block intersecting the horizontal sweep (flat ground still flags HighJump!).
    if was_on_ground
        && !input.to_loc.on_ground
        && actual_dy > MC_JUMP_VY + 0.1 * f64::from(player.jump_amplifier)
        && actual_dy <= input.step_height + 0.005
        && best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL)
    {
        let horiz_sweep = start_aabb.expand_coord(actual_dx, 0.0, actual_dz);
        let has_partial_step = boxes.as_slice().iter().any(|b| {
            let h = b.max_y - input.prev_loc.y;
            h >= 0.05
                && h <= input.step_height
                && horiz_sweep.max_x > b.min_x
                && horiz_sweep.min_x < b.max_x
                && horiz_sweep.max_z > b.min_z
                && horiz_sweep.min_z < b.max_z
        });
        if has_partial_step {
            let lift = actual_dy - MC_JUMP_VY;
            let step_jump_ctx = SimContext {
                start_aabb: start_aabb.offset(0.0, lift, 0.0),
                ..sim_ctx
            };
            let mut sj_best: Option<BestEval> = None;
            for &base in base_list.as_slice() {
                search_inputs_for_base(
                    &step_jump_ctx,
                    base,
                    actual_dx,
                    actual_dy - lift,
                    actual_dz,
                    can_attack_slow,
                    false,
                    allow_web_exit,
                    &mut sj_best,
                );
            }
            if let Some(mut sjb) = sj_best {
                sjb.step.col.dy += lift;
                consider_eval(
                    &mut best,
                    sjb.step,
                    BaseCandidateKind::Normal,
                    actual_dx,
                    actual_dy,
                    actual_dz,
                );
            }
        }
    }

    // 4-apex. If previous tick(s) skipped `< 0.03` `!has_position`, simulate from the true
    // carried `vy0` starting at `start_aabb.offset(0, prior_skipped_apex_dy, 0)` and report
    // combined displacement `col.dy + prior_skipped_apex_dy` while keeping `next_vy` unpolluted!
    if prior_skipped_apex_dy.abs() > 1e-9 && input.has_position {
        let apex_ctx = SimContext {
            start_aabb: start_aabb.offset(0.0, prior_skipped_apex_dy, 0.0),
            ..sim_ctx
        };
        let mut apex_best: Option<BestEval> = None;
        search_inputs_for_base(
            &apex_ctx,
            BaseVelCandidate {
                vx: vx0,
                vy: vy0,
                vz: vz0,
                kind: BaseCandidateKind::UncertaintyZero,
            },
            actual_dx,
            actual_dy - prior_skipped_apex_dy,
            actual_dz,
            can_attack_slow,
            false,
            allow_web_exit,
            &mut apex_best,
        );
        if let Some(mut ab) = apex_best {
            ab.step.col.dy += prior_skipped_apex_dy;
            consider_eval(
                &mut best,
                ab.step,
                BaseCandidateKind::UncertaintyZero,
                actual_dx,
                actual_dy,
                actual_dz,
            );
        }
    }

    // 4a. Exact 1.9+ (`protocol >= 107`, especially 1.21.2+ `>= 768`) silent `< 0.03` landing + next-tick jump:
    //     When descending within `<= 0.031` of a solid 3D floor, the client can land on tick T
    //     with `dist_sq <= 9e-4` (omitting the packet completely) and jump on tick T+1 directly!
    if input.protocol >= PROTOCOL_1_9
        && input.has_position
        && !was_on_ground
        && !medium.in_water
        && !medium.in_lava
        && !medium.in_web
        && !medium.in_ladder
        && vy0 < 0.0
        && actual_dy > 0.05
        && best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL)
    {
        let floor_gap = vertical_gap_to_floor(start_aabb, boxes.as_slice());
        if (0.0..=0.031).contains(&floor_gap) {
            let landed_aabb = start_aabb.offset(0.0, -floor_gap, 0.0);
            let landed_surface = probe_surface(input.cache, landed_aabb, true, input.protocol);
            let landed_ctx = SimContext {
                start_aabb: landed_aabb,
                was_on_ground: true,
                pre_slip: landed_surface.slip,
                ..sim_ctx
            };
            let mut landed_best: Option<BestEval> = None;
            search_inputs_for_base(
                &landed_ctx,
                BaseVelCandidate {
                    vx: vx0,
                    vy: MC_GROUND_CARRIED_VY,
                    vz: vz0,
                    kind: BaseCandidateKind::UncertaintyZero,
                },
                actual_dx,
                actual_dy + floor_gap,
                actual_dz,
                can_attack_slow,
                false,
                allow_web_exit,
                &mut landed_best,
            );
            if !player.sneaking && (landed_surface.on_slime || landed_surface.on_bed_1_12) {
                let g_fall = if player.slow_falling_amplifier > 0 {
                    MC_SLOW_FALLING_GRAVITY
                } else {
                    MC_GRAVITY
                };
                let post_col_vy = compute_bounce_post_col_vy(
                    vy0,
                    -floor_gap,
                    g_fall,
                    landed_surface.on_slime,
                    input.protocol,
                );
                let bounce_vy = (post_col_vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
                search_inputs_for_base(
                    &landed_ctx,
                    BaseVelCandidate {
                        vx: vx0,
                        vy: bounce_vy,
                        vz: vz0,
                        kind: BaseCandidateKind::Bounce,
                    },
                    actual_dx,
                    actual_dy + floor_gap,
                    actual_dz,
                    can_attack_slow,
                    false,
                    allow_web_exit,
                    &mut landed_best,
                );
            }
            if let Some(mut lb) = landed_best {
                // Adjust col.dy back to `start_aabb` frame (`col.dy - floor_gap`).
                lb.step.col.dy -= floor_gap;
                consider_eval(
                    &mut best,
                    lb.step,
                    BaseCandidateKind::UncertaintyZero,
                    actual_dx,
                    actual_dy,
                    actual_dz,
                );
            }
        }
    }

    // 4b. Exact 1.9+ (`protocol >= 107`) 1-tick silent apex / unloaded-resume packet omission:
    //     When `|vy0| <= 0.05 && |v_horiz| <= 0.035` while airborne, a 1.9+ / 1.21.4 client
    //     silently skips sending tick T (`dy1 = vy0`) and reports tick T+1 (`dy1 + dy2`) in one
    //     packet — including when the player holds WASD on the resume tick!
    if input.protocol >= PROTOCOL_1_9
        && input.has_position
        && !was_on_ground
        && !medium.in_water
        && !medium.in_lava
        && !medium.in_web
        && !medium.in_ladder
        && vy0.abs() <= 0.05
        && vx0.hypot(vz0) <= 0.035
        && best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL)
    {
        let g = if player.slow_falling_amplifier > 0 && vy0 <= 0.0 {
            MC_SLOW_FALLING_GRAVITY
        } else {
            MC_GRAVITY
        };
        let vy1 = (vy0 - g) * MC_GRAVITY_DRAG;
        let vy2 = (vy1 - g) * MC_GRAVITY_DRAG;
        for (combined_dy, carried_vy) in [
            (vy0 + vy1, vy2),                         // 1 skipped apex tick: dy = vy0 + vy1
            (vy1 + vy2, (vy2 - g) * MC_GRAVITY_DRAG), // 1.17+ 2-tick summed post-apex fall
        ] {
            for &forward_raw in &[-1.0_f64, 0.0, 1.0] {
                for &strafe_raw in &[-1.0_f64, 0.0, 1.0] {
                    let can_lagged_air_sprint = sim_ctx.protocol < PROTOCOL_1_19_3
                        && sim_ctx.prev_sprinting
                        && (forward_raw != 0.0 || strafe_raw != 0.0);
                    let can_sprint = (forward_raw > 0.0
                        && !sim_ctx.sneaking
                        && !sim_ctx.using_item_active)
                        || can_lagged_air_sprint;
                    let sprint_modes: &[bool] = if can_sprint { &[false, true] } else { &[false] };
                    let diag_scales: &[f64] = if sim_ctx.protocol >= PROTOCOL_1_21_5
                        && forward_raw != 0.0
                        && strafe_raw != 0.0
                    {
                        &[1.0, std::f64::consts::FRAC_1_SQRT_2]
                    } else {
                        &[1.0]
                    };
                    for &diag_scale in diag_scales {
                        let f_in = forward_raw * diag_scale;
                        let s_in = strafe_raw * diag_scale;
                        for &sprint in sprint_modes {
                            let mut step = simulate_candidate(
                                &sim_ctx,
                                vx0,
                                combined_dy,
                                vz0,
                                f_in,
                                s_in,
                                sprint,
                                false,
                                0,
                                false,
                                0,
                            );
                            if !step.col.collided_y {
                                step.next_vy = carried_vy;
                            }
                            consider_eval(
                                &mut best,
                                step,
                                BaseCandidateKind::UncertaintyZero,
                                actual_dx,
                                actual_dy,
                                actual_dz,
                            );
                        }
                    }
                }
            }
        }
        // Also model exact collision-resolved 2-tick apex recovery when tick T had small non-zero
        // horizontal drift (`<= 0.035`), moving `(vx0, vy0, vz0)` on tick T and applying legal
        // airborne WASD on tick T+1 with `(vx1, vy1, vz1)`.
        if vx0.abs() > 1e-6 || vz0.abs() > 1e-6 {
            let s1_col = resolve_entity_collision_versioned(
                start_aabb,
                vx0,
                vy0,
                vz0,
                sim_ctx.step_height,
                false,
                sim_ctx.boxes,
                sim_ctx.protocol,
            );
            if !s1_col.collided_y {
                let vx1 = if s1_col.collided_x {
                    0.0
                } else {
                    vx0 * MC_AIR_SLIP
                };
                let vz1 = if s1_col.collided_z {
                    0.0
                } else {
                    vz0 * MC_AIR_SLIP
                };
                let apex_ctx = SimContext {
                    start_aabb: s1_col.final_aabb,
                    ..sim_ctx
                };
                let mut apex_best: Option<BestEval> = None;
                search_inputs_for_base_no_jump(
                    &apex_ctx,
                    BaseVelCandidate {
                        vx: vx1,
                        vy: vy1,
                        vz: vz1,
                        kind: BaseCandidateKind::UncertaintyZero,
                    },
                    actual_dx - s1_col.dx,
                    actual_dy - s1_col.dy,
                    actual_dz - s1_col.dz,
                    can_attack_slow,
                    allow_web_exit,
                    &mut apex_best,
                );
                if let Some(mut ab) = apex_best {
                    ab.step.col.dx += s1_col.dx;
                    ab.step.col.dy += s1_col.dy;
                    ab.step.col.dz += s1_col.dz;
                    consider_eval(
                        &mut best,
                        ab.step,
                        BaseCandidateKind::UncertaintyZero,
                        actual_dx,
                        actual_dy,
                        actual_dz,
                    );
                }
            }
        }
    }

    // 4b-liq. Exact 1.9+ (`protocol >= 107`, especially 1.21.2+ `>= 768`) 1-or-2-tick silent `< 0.03`
    //         packet omission inside water/lava (when tick T [and T+1] stay within `0.031` total
    //         3D distance from last reported position and are omitted, the next packet reports
    //         the combined displacement).
    if input.protocol >= PROTOCOL_1_9
        && input.has_position
        && (medium.in_water || medium.in_lava)
        && best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL)
    {
        for &f1 in &[-1.0_f64, 0.0, 1.0] {
            for &j1 in &[false, true] {
                let s1 = simulate_candidate(
                    &sim_ctx, vx0, vy0, vz0, f1, 0.0, false, j1, 0, false, 0,
                );
                let dist1_sq =
                    s1.col.dx * s1.col.dx + s1.col.dy * s1.col.dy + s1.col.dz * s1.col.dz;
                if dist1_sq <= 0.031 * 0.031 {
                    let mid_aabb = s1.col.final_aabb;
                    let (mid_med, mid_surf) = detect_medium(
                        input.cache,
                        mid_aabb,
                        s1.col.collided_ground,
                        input.protocol,
                    );
                    let mid_ctx = SimContext {
                        start_aabb: mid_aabb,
                        medium: mid_med,
                        was_on_ground: s1.col.collided_ground,
                        pre_slip: mid_surf.slip,
                        ..sim_ctx
                    };
                    for &f2 in &[-1.0_f64, 0.0, 1.0] {
                        for &j2 in &[false, true] {
                            let s2_raw = simulate_candidate(
                                &mid_ctx,
                                s1.next_vx,
                                s1.next_vy,
                                s1.next_vz,
                                f2,
                                0.0,
                                false,
                                j2,
                                0,
                                false,
                                0,
                            );
                            let mut s2 = s2_raw;
                            s2.col.dx += s1.col.dx;
                            s2.col.dy += s1.col.dy;
                            s2.col.dz += s1.col.dz;
                            consider_eval(
                                &mut best,
                                s2,
                                BaseCandidateKind::UncertaintyZero,
                                actual_dx,
                                actual_dy,
                                actual_dz,
                            );
                            let dist12_sq = s2.col.dx * s2.col.dx
                                + s2.col.dy * s2.col.dy
                                + s2.col.dz * s2.col.dz;
                            if dist12_sq <= 0.031 * 0.031 {
                                let mid2_aabb = s2_raw.col.final_aabb;
                                let (m2_med, m2_surf) = detect_medium(
                                    input.cache,
                                    mid2_aabb,
                                    s2_raw.col.collided_ground,
                                    input.protocol,
                                );
                                let mid2_ctx = SimContext {
                                    start_aabb: mid2_aabb,
                                    medium: m2_med,
                                    was_on_ground: s2_raw.col.collided_ground,
                                    pre_slip: m2_surf.slip,
                                    ..sim_ctx
                                };
                                for &j3 in &[false, true] {
                                    let mut s3 = simulate_candidate(
                                        &mid2_ctx,
                                        s2_raw.next_vx,
                                        s2_raw.next_vy,
                                        s2_raw.next_vz,
                                        f2,
                                        0.0,
                                        false,
                                        j3,
                                        0,
                                        false,
                                        0,
                                    );
                                    s3.col.dx += s2.col.dx;
                                    s3.col.dy += s2.col.dy;
                                    s3.col.dz += s2.col.dz;
                                    consider_eval(
                                        &mut best,
                                        s3,
                                        BaseCandidateKind::UncertaintyZero,
                                        actual_dx,
                                        actual_dy,
                                        actual_dz,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 4d. Fence / Wall full-top landing compatibility: when landing/stepping flush onto the
    //     `by + 1.5` top plane of a fence/cobblestone wall whose client connector shape differs
    //     from adjacent non-full cubes (e.g. fence next to chest), allow landing on `by + 1.5`.
    if best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL) {
        let mut fence_boxes = BoxList::new();
        let mut added_fence = false;
        scan_aabb_blocks(input.cache, query_aabb, |pos, st| {
            let is_fence_or_wall = matches!(
                st.block_id(),
                block::FENCE
                    | block::NETHER_BRICK_FENCE
                    | block::SPRUCE_FENCE
                    | block::BIRCH_FENCE
                    | block::JUNGLE_FENCE
                    | block::DARK_OAK_FENCE
                    | block::ACACIA_FENCE
                    | block::COBBLESTONE_WALL
            );
            if is_fence_or_wall {
                let top_y = f64::from(pos.y) + 1.5;
                if (input.to_loc.y - top_y).abs() < 0.02 || (input.prev_loc.y - top_y).abs() < 0.02
                {
                    fence_boxes.push(Aabb::new(
                        f64::from(pos.x),
                        f64::from(pos.y),
                        f64::from(pos.z),
                        f64::from(pos.x) + 1.0,
                        top_y,
                        f64::from(pos.z) + 1.0,
                    ));
                    added_fence = true;
                }
            }
        });
        if added_fence {
            for &b in boxes.as_slice() {
                fence_boxes.push(b);
            }
            let fence_ctx = SimContext {
                boxes: fence_boxes.as_slice(),
                ..sim_ctx
            };
            for &base in base_list.as_slice() {
                search_inputs_for_base(
                    &fence_ctx,
                    base,
                    actual_dx,
                    actual_dy,
                    actual_dz,
                    can_attack_slow,
                    false,
                    allow_web_exit,
                    &mut best,
                );
            }
        }
    }

    // 4e. MC 1.14+ (`protocol >= 477`) corner axis-order fallback (`X->Z` vs `Z->X`):
    //     When grazing a block corner where `|dz| > |dx|`, clients on ViaVersion / 1.13-style
    //     collision resolve `X` before `Z` while native 1.14+ resolves `Z` before `X`.
    if input.protocol >= PROTOCOL_1_14
        && best
            .as_ref()
            .is_none_or(|b| b.residual > BASE_RESIDUAL_TOL)
    {
        let xz_ctx = SimContext {
            x_first_collision: true,
            ..sim_ctx
        };
        for &base in base_list.as_slice() {
            search_inputs_for_base(
                &xz_ctx,
                base,
                actual_dx,
                actual_dy,
                actual_dz,
                can_attack_slow,
                false,
                allow_web_exit,
                &mut best,
            );
        }
    }

    // 4f. Exact 1.9+ (`protocol >= 107`, especially 1.21.2+ `>= 768`) silent `< 0.03` creeping
    //     step-up: a sneaking/slow client can move `<= 0.03` closer to a slab/stair face on an
    //     omitted tick and then step up (`<= step_height`) on the next tick.
    if input.protocol >= PROTOCOL_1_9
        && input.has_position
        && was_on_ground
        && input.to_loc.on_ground
        && actual_dy > 0.05
        && actual_dy <= input.step_height + 0.02
        && best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL)
    {
        let h_dist = actual_dx.hypot(actual_dz);
        if h_dist > 1e-4 && h_dist <= 0.12 {
            let creep = h_dist.min(0.031);
            let cx = actual_dx / h_dist * creep;
            let cz = actual_dz / h_dist * creep;
            let crept_ctx = SimContext {
                start_aabb: start_aabb.offset(cx, 0.0, cz),
                ..sim_ctx
            };
            let mut crept_best: Option<BestEval> = None;
            search_inputs_for_base(
                &crept_ctx,
                BaseVelCandidate {
                    vx: vx0,
                    vy: vy0,
                    vz: vz0,
                    kind: BaseCandidateKind::UncertaintyZero,
                },
                actual_dx - cx,
                actual_dy,
                actual_dz - cz,
                can_attack_slow,
                false,
                allow_web_exit,
                &mut crept_best,
            );
            if let Some(mut cb) = crept_best {
                cb.step.col.dx += cx;
                cb.step.col.dz += cz;
                consider_eval(
                    &mut best,
                    cb.step,
                    BaseCandidateKind::UncertaintyZero,
                    actual_dx,
                    actual_dy,
                    actual_dz,
                );
            }
        }
    }

    // 4f-003. Exact `1.9–1.18.1` `< 0.03` sneak-bridging & eating-walk start from rest:
    //         when starting from rest (`had_003_uncertainty`) while sneaking or using an item,
    //         tick 1 (`<= 0.03`, e.g. sneak `0.0294`, eat `0.0196`) can be silently omitted and
    //         combined with tick 2 (`0.0294 + 0.04545 = 0.07485`). Simulate exact 2-tick `< 0.03`
    //         combinations first, and fall back to a `±0.03` skipped-step prior offset/velocity
    //         allowance so 2-tick sums up to `0.075` match cleanly with `0` residual.
    if had_003_uncertainty
        && input.has_position
        && was_on_ground
        && (player.sneaking || player.using_item || using_item_active)
        && best.as_ref().is_none_or(|b| b.horiz_residual > 1e-4)
    {
        let slow_ctx = SimContext {
            using_item_active: using_item_active || player.using_item,
            ..sim_ctx
        };
        let s1_vy = vy0.min(MC_GROUND_CARRIED_VY);
        for &f1 in &[-1.0_f64, 0.0, 1.0] {
            for &s1_raw in &[-1.0_f64, 0.0, 1.0] {
                if f1 == 0.0 && s1_raw == 0.0 {
                    continue;
                }
                let diag_scales: &[f64] =
                    if input.protocol >= PROTOCOL_1_21_5 && f1 != 0.0 && s1_raw != 0.0 {
                        &[1.0, std::f64::consts::FRAC_1_SQRT_2]
                    } else {
                        &[1.0]
                    };
                for &ds in diag_scales {
                    let f_in = f1 * ds;
                    let s_in = s1_raw * ds;
                    let s1 = simulate_candidate(
                        &slow_ctx, vx0, s1_vy, vz0, f_in, s_in, false, false, 0, false, 0,
                    );
                    let d1_sq = s1.col.dx * s1.col.dx
                        + s1.col.dy * s1.col.dy
                        + s1.col.dz * s1.col.dz;
                    if d1_sq <= 0.031 * 0.031 {
                        let mid_ctx = SimContext {
                            start_aabb: s1.col.final_aabb,
                            was_on_ground: s1.col.collided_ground,
                            ..slow_ctx
                        };
                        for &j2 in &[false, true] {
                            let mut s2 = simulate_candidate(
                                &mid_ctx,
                                s1.next_vx,
                                s1.next_vy,
                                s1.next_vz,
                                f_in,
                                s_in,
                                false,
                                j2,
                                0,
                                false,
                                0,
                            );
                            s2.col.dx += s1.col.dx;
                            s2.col.dy += s1.col.dy;
                            s2.col.dz += s1.col.dz;
                            consider_eval(
                                &mut best,
                                s2,
                                BaseCandidateKind::UncertaintyZero,
                                actual_dx,
                                actual_dy,
                                actual_dz,
                            );
                        }
                    }
                }
            }
        }
        if best.as_ref().is_none_or(|b| b.horiz_residual > 1e-3) {
            let h_dist = actual_dx.hypot(actual_dz);
            if h_dist > 1e-4 && h_dist <= 0.095 {
                let scale = MC_INPUT_SCALE
                    * if slow_ctx.sneaking {
                        MC_SNEAK_SCALE
                    } else {
                        1.0
                    }
                    * if slow_ctx.using_item_active {
                        MC_USE_ITEM_SCALE
                    } else {
                        1.0
                    };
                let ground_fric = MC_BASE_MOVE_SPEED
                    * (1.0 + 0.2 * f64::from(slow_ctx.speed_amp))
                    * (1.0 - 0.15 * f64::from(slow_ctx.slow_amp)).max(0.0)
                    * (MC_GROUND_FRICTION_NUMERATOR
                        / (slow_ctx.pre_slip * slow_ctx.pre_slip * slow_ctx.pre_slip));
                let step2_accel = scale * ground_fric;
                let analytic_creep = ((h_dist - step2_accel) / (1.0 + slow_ctx.pre_slip))
                    .clamp(0.0, MC_UNCERTAINTY_003);
                for creep in [analytic_creep, h_dist.min(MC_UNCERTAINTY_003)] {
                    if creep <= 1e-6 {
                        continue;
                    }
                    let ox =
                        (actual_dx / h_dist * creep).clamp(-MC_UNCERTAINTY_003, MC_UNCERTAINTY_003);
                    let oz =
                        (actual_dz / h_dist * creep).clamp(-MC_UNCERTAINTY_003, MC_UNCERTAINTY_003);
                    let crept_ctx = SimContext {
                        start_aabb: start_aabb.offset(ox, 0.0, oz),
                        ..slow_ctx
                    };
                    let mut crept_best: Option<BestEval> = None;
                    search_inputs_for_base(
                        &crept_ctx,
                        BaseVelCandidate {
                            vx: ox * slow_ctx.pre_slip,
                            vy: vy0,
                            vz: oz * slow_ctx.pre_slip,
                            kind: BaseCandidateKind::UncertaintyZero,
                        },
                        actual_dx - ox,
                        actual_dy,
                        actual_dz - oz,
                        can_attack_slow,
                        false,
                        allow_web_exit,
                        &mut crept_best,
                    );
                    if let Some(mut cb) = crept_best {
                        cb.step.col.dx += ox;
                        cb.step.col.dz += oz;
                        consider_eval(
                            &mut best,
                            cb.step,
                            BaseCandidateKind::UncertaintyZero,
                            actual_dx,
                            actual_dy,
                            actual_dz,
                        );
                    }
                }
            }
        }
    }

    // 4c. Protocol 210 (MC 1.10.0 vs 1.10.1/1.10.2) dual Farmland height (`1.0` vs `0.9375`).
    if input.protocol == 210
        && best.as_ref().is_none_or(|b| b.residual > BASE_RESIDUAL_TOL)
    {
        let mut has_farmland = false;
        scan_aabb_blocks(input.cache, query_aabb, |_pos, st| {
            if st.block_id() == block::FARMLAND {
                has_farmland = true;
            }
        });
        if has_farmland {
            let mut farm_boxes = BoxList::new();
            collect_movement_boxes(input.cache, query_aabb, start_aabb, 110, &mut farm_boxes);
            let farm_ctx = SimContext {
                was_on_ground: was_on_ground
                    || has_3d_box_support(start_aabb, farm_boxes.as_slice(), 1e-3),
                boxes: farm_boxes.as_slice(),
                protocol: 110,
                ..sim_ctx
            };
            for &base in base_list.as_slice() {
                search_inputs_for_base(
                    &farm_ctx,
                    base,
                    actual_dx,
                    actual_dy,
                    actual_dz,
                    can_attack_slow,
                    false,
                    allow_web_exit,
                    &mut best,
                );
            }
        }
    }

    let mut best = best.unwrap_or_else(|| {
        let fallback_step = simulate_candidate(
            &sim_ctx,
            vx0,
            vy0,
            vz0,
            0.0,
            0.0,
            false,
            false,
            0,
            medium.in_web,
            0,
        );
        let rx = actual_dx - fallback_step.col.dx;
        let ry = actual_dy - fallback_step.col.dy;
        let rz = actual_dz - fallback_step.col.dz;
        BestEval {
            residual: (rx * rx + ry * ry + rz * rz).sqrt(),
            horiz_residual: (rx * rx + rz * rz).sqrt(),
            vert_residual: ry.abs(),
            step: fallback_step,
            base_kind: BaseCandidateKind::Normal,
            tied_collided_horizontally: fallback_step.col.collided_horizontally,
        }
    });

    // 4g. In-combat Silent-Aim movement-yaw desync probe (`KillAura: SilentStrafe` / `SilentSprint`):
    //     When discrete 9-way WASD along `packet_yaw` fails (`horiz_residual > 0.022`) in clean open
    //     space during active combat, check if vanilla walk/sprint/sprint-jump along an unreported
    //     `camera_yaw != packet_yaw` with a TRUE off-WASD directional angle explains the exact motion.
    let mut silent_strafe_handled = false;
    let actual_horiz_pre = (actual_dx * actual_dx + actual_dz * actual_dz).sqrt();
    let in_special_medium_pre =
        effective_in_water || medium.in_lava || medium.in_web || medium.in_ladder;
    let airborne_kb_tail = !player.pending_knockbacks.is_empty()
        || !player.confirmed_kbs.is_empty()
        || (!was_on_ground
            && (player.kb_horiz_allowance > 0.0
                || player.kb_vy_allowance > 0.0
                || !player.pending_vertical_kbs.is_empty()));
    if in_combat
        && player.pred_initialized
        && !had_velocity_finding
        && matched_kb_idx.is_none()
        && player.kb_grace_ticks == 0
        && !airborne_kb_tail
        && !had_003_uncertainty
        && !in_special_medium_pre
        && !medium.on_ice
        && !player.pred_was_on_ice
        && !medium.on_soul_sand
        && !medium.on_slime
        && !medium.on_bed_1_12
        && !had_entity_push_hint
        && !item_use_startup_window
        && !using_item_active
        && !recent_sneak_transition
        && !player.pred_collided_horizontally
        && !best.step.col.collided_horizontally
        && !best.step.col.stepped
        && actual_horiz_pre > 0.10
        && best.vert_residual <= BASE_RESIDUAL_TOL
        && best.horiz_residual > 0.022
    {
        // Re-check discrete WASD with 1-tick hit-slowdown tolerance first (0 FP on 0.6x timing jitter).
        let mut jitter_discrete_ok = false;
        if can_attack_slow_for_kb && !can_attack_slow {
            let mut jit_best: Option<BestEval> = None;
            search_inputs_for_base(
                &sim_ctx,
                base_list.as_slice()[0],
                actual_dx,
                actual_dy,
                actual_dz,
                true,
                false,
                allow_web_exit,
                &mut jit_best,
            );
            if let Some(jb) = jit_best {
                if jb.horiz_residual <= BASE_RESIDUAL_TOL && jb.vert_residual <= BASE_RESIDUAL_TOL {
                    best = jb;
                    jitter_discrete_ok = true;
                }
            }
        }
        if !jitter_discrete_ok {
            if let Some((cam_eval, cam_yaw)) = probe_silent_strafe_yaw(
                &sim_ctx,
                base_list.as_slice()[0],
                actual_dx,
                actual_dy,
                actual_dz,
                can_attack_slow_for_kb,
            ) {
                if cam_eval.horiz_residual <= 0.018
                    && cam_eval.vert_residual <= BASE_RESIDUAL_TOL
                    && !cam_eval.step.col.collided_horizontally
                {
                    let discrete_h_res = best.horiz_residual;
                    let yaw_diff =
                        crate::checks_combat::wrap_angle_deg(cam_yaw - f64::from(input.to_loc.yaw))
                            .abs();
                    let is_sprint_desync = player.sprinting && yaw_diff > 55.0;
                    // Require a true off-WASD directional angle (`>= 12°` from every 45° WASD ray)
                    // or illegal non-forward sprint desync (`yaw_diff > 55°`) — NEVER fire on
                    // pure magnitude mismatches!
                    if min_wasd_angle_offset(yaw_diff) >= 12.0 || is_sprint_desync {
                        silent_strafe_handled = true;
                        // Sync carried kinematics to the actual camera-yaw trajectory so we don't
                        // snowball into a false movement setback while accumulating KillAura VL.
                        best = cam_eval;
                        player.silent_strafe_buffer = (player.silent_strafe_buffer + 1.0).min(10.0);
                        if player.silent_strafe_buffer >= 3.0 {
                            player.silent_strafe_buffer = 1.5;
                            let subcheck = if is_sprint_desync {
                                "SilentSprint"
                            } else {
                                "SilentStrafe"
                            };
                            findings.push(MovementViolationKind::KillAura {
                                subcheck,
                                detail_en: format!(
                                    "{subcheck}: movement-yaw desync in combat (yaw_diff={yaw_diff:.1}°, wasd_res={discrete_h_res:.3})"
                                ),
                                detail_zh: format!(
                                    "静默旋转移动朝向不同步 ({subcheck} 偏角={yaw_diff:.1}° WASD偏差={discrete_h_res:.3})"
                                ),
                                vl_weight: 2.5,
                            });
                        }
                    }
                }
            }
        }
    }
    if !silent_strafe_handled && best.horiz_residual <= BASE_RESIDUAL_TOL {
        player.silent_strafe_buffer = (player.silent_strafe_buffer - 0.35).max(0.0);
    }

    // 5. KeepSprint detection strictly gated on `player.must_attack_slow` (set by `engine.rs`
    //    ONLY when attacking a player target while `sprinting == true` or with a Knockback
    //    enchant — never on BedWars mobs or post-StopSprinting W-tappers).
    //    Catches BOTH full `1.0x` KeepSprint AND partial `0.80x–0.985x` KeepSprint without
    //    requiring `best.horiz_residual < BASE_RESIDUAL_TOL`.
    let actual_horiz = (actual_dx * actual_dx + actual_dz * actual_dz).sqrt();
    if player.must_attack_slow
        && actual_horiz > 0.20
        && !medium.on_ice
        && !player.pred_was_on_ice
        && !silent_strafe_handled
        && !effective_in_water
        && !medium.in_lava
        && !medium.in_web
        && !medium.in_ladder
        && matched_kb_idx.is_none()
        && player.confirmed_kbs.is_empty()
        && player.pred_initialized
        && !from_unloaded_chunk
        && !item_use_startup_window
        && !recent_sneak_transition
        && player.pending_knockbacks.is_empty()
        && input.pending_explosion_kb.is_none()
    {
        let mut slow_best: Option<BestEval> = None;
        search_inputs_for_base(
            &sim_ctx,
            BaseVelCandidate {
                vx: vx0,
                vy: vy0,
                vz: vz0,
                kind: BaseCandidateKind::Normal,
            },
            actual_dx,
            actual_dy,
            actual_dz,
            false,
            true,
            allow_web_exit,
            &mut slow_best,
        );
        if let Some(sb) = slow_best {
            let sb_horiz = sb.step.col.dx.hypot(sb.step.col.dz);
            if sb.horiz_residual > 0.045 && actual_horiz > sb_horiz + 0.035 {
                player.keepsprint_buffer += 1.0;
                if player.keepsprint_buffer >= 3.0 {
                    player.keepsprint_buffer = (player.keepsprint_buffer - 1.5).max(0.0);
                    findings.push(MovementViolationKind::Speed {
                        subcheck: "KeepSprint",
                        detail_en: format!(
                            "missing 0.6x attack slowdown (slow_res={:.3}, actual_h={actual_horiz:.3}, slow_h={sb_horiz:.3})",
                            sb.horiz_residual
                        ),
                        detail_zh: format!(
                            "攻击未触发 0.6x 疾跑减速 KeepSprint (slow_res={:.3})",
                            sb.horiz_residual
                        ),
                        vl_weight: 1.5,
                    });
                }
            } else {
                player.keepsprint_buffer = (player.keepsprint_buffer - 0.5).max(0.0);
            }
        }
    }

    // 6. Exact GroundSpoof / NoFall check.
    let in_special_medium =
        effective_in_water || medium.in_lava || medium.in_web || medium.in_ladder;
    if let Some(nofall_finding) = check_ground_spoof(
        player,
        input,
        to_aabb,
        boxes.as_slice(),
        best.step.col.collided_ground,
        best.step.col.collided_ceiling,
        had_003_uncertainty,
        in_special_medium,
        actual_dy,
        vy0,
    ) {
        findings.push(nofall_finding);
    }

    // 7. Residual-based Fly / Speed / Step / OmniSprint / NoSlow / AirStrafe classification.
    let tol = BASE_RESIDUAL_TOL
        + if had_003_uncertainty {
            MC_UNCERTAINTY_003
        } else {
            0.0
        }
        + if effective_in_water && medium.has_flowing_water {
            0.018
        } else if effective_in_water {
            0.008
        } else {
            0.0
        };

    let (yaw_sin, yaw_cos) = sim_ctx.trig_mode.sin_cos_deg(input.to_loc.yaw);
    let forward_dot = actual_dx * (-yaw_sin) + actual_dz * yaw_cos;
    let prev_horiz = (vx0 * vx0 + vz0 * vz0).sqrt();
    let horiz_dir_dot = if prev_horiz > 1e-6 && actual_horiz > 1e-6 {
        (vx0 * actual_dx + vz0 * actual_dz) / (prev_horiz * actual_horiz)
    } else {
        1.0
    };
    let box_supported = has_3d_box_support(to_aabb, boxes.as_slice(), 1e-4);

    let mut edge_step_off_drop = false;

    // Clear any stale split-step accumulator immediately on a cleanly predicted 3D step-up.
    if best.step.col.stepped && best.vert_residual <= tol {
        player.step_up_accum = 0.0;
        player.step_up_ticks = 0;
    }

    // Multi-packet split-step detection (e.g. +0.54 then +0.46 across 2 consecutive ground ticks
    // to scale a 1-block solid wall without jumping): only accumulates and continues on
    // unpredicted ground vertical rises (`best.vert_residual > 0.05`), never on legit 3D stairs/slabs.
    let is_split_step_continue = player.step_up_accum > 0.0
        && player.step_up_ticks > 0
        && (was_on_ground || input.prev_loc.on_ground)
        && input.to_loc.on_ground
        && actual_dy > 0.05
        && best.vert_residual > 0.05
        && !in_special_medium
        && matched_kb_idx.is_none();

    if is_split_step_continue {
        player.step_up_accum += actual_dy;
        if player.step_up_accum > input.step_height + 0.02 {
            let accum = player.step_up_accum;
            player.step_up_accum = 0.0;
            player.step_up_ticks = 0;
            findings.push(MovementViolationKind::Step {
                subcheck: "SplitStep",
                detail_en: format!(
                    "multi-packet split-step height exceeded (accum={accum:.3}, max={:.2})",
                    input.step_height
                ),
                detail_zh: format!(
                    "分包异常跨步高度 (累计={accum:.3}, 上限={:.2})",
                    input.step_height
                ),
                vl_weight: 2.0,
            });
        }
    }

    let horiz_tol = tol + if entity_push_active { 0.055 } else { 0.0 };
    let within_tol = best.vert_residual <= tol
        && best.horiz_residual <= horiz_tol
        && (entity_push_active || best.residual <= tol);
    // Steady flat-ground subtle sprint tightening (catches `+6%` flat sprint `h=0.298`,
    // `res=0.0174`, accumulating `0.0104/t` to trigger in ~6 ticks while vanilla `0.2806`
    // with `res < 0.001` stays at `0.000`). Strictly gated on no Speed potion and no Ice carryover.
    let steady_flat_sprint_micro = was_on_ground
        && input.to_loc.on_ground
        && !had_003_uncertainty
        && !in_special_medium
        && !entity_push_active
        && player.speed_amplifier == 0
        && !medium.on_ice
        && !player.pred_was_on_ice
        && matched_kb_idx.is_none()
        && player.kb_grace_ticks == 0
        && best.horiz_residual > 0.007
        && actual_horiz > 0.286;

    if within_tol && !steady_flat_sprint_micro {
        player.pred_offset_buffer = (player.pred_offset_buffer - 0.02).max(0.0);
        player.omni_sprint_buffer = (player.omni_sprint_buffer - 0.25).max(0.0);
        player.noslow_buffer = (player.noslow_buffer - 0.25).max(0.0);
        if !is_split_step_continue {
            player.step_up_accum = 0.0;
            player.step_up_ticks = 0;
        }
    } else if !had_velocity_finding && !micro_kb_consumed {
        let base_excess = if entity_push_active {
            (best.vert_residual - tol)
                .max(best.horiz_residual - horiz_tol)
                .max(0.0)
        } else {
            (best.residual - tol).max(0.0)
        };
        let excess = if steady_flat_sprint_micro {
            base_excess.max(best.horiz_residual - 0.007)
        } else {
            base_excess
        };
        player.pred_offset_buffer = (player.pred_offset_buffer + excess).min(2.0);

        let is_step_hack = was_on_ground
            && input.to_loc.on_ground
            && (actual_dy > input.step_height + 0.025
                || (box_supported && actual_dy > input.step_height + 0.02))
            && best.vert_residual > 0.05
            && !in_special_medium;

        if is_step_hack {
            player.step_up_accum = 0.0;
            player.step_up_ticks = 0;
            findings.push(MovementViolationKind::Step {
                subcheck: "Prediction",
                detail_en: format!(
                    "step height exceeded (dy={actual_dy:.3}, max={:.2}, v_res={:.3})",
                    input.step_height, best.vert_residual
                ),
                detail_zh: format!(
                    "异常跨步高度 (dy={actual_dy:.3}, 上限={:.2})",
                    input.step_height
                ),
                vl_weight: 2.0,
            });
        } else {
            if !is_split_step_continue
                && (was_on_ground || input.prev_loc.on_ground)
                && input.to_loc.on_ground
                && actual_dy > 0.05
                && actual_dy <= input.step_height + 0.02
                && best.vert_residual > 0.05
                && !in_special_medium
                && matched_kb_idx.is_none()
            {
                player.step_up_accum += actual_dy;
                player.step_up_ticks = 6;
            }
            // Vertical Fly violations.
            edge_step_off_drop = was_on_ground
                && !box_supported
                && !input.to_loc.on_ground
                && actual_dy < -0.05
                && (actual_dy - MC_GROUND_CARRIED_VY).abs() < 0.015;
            let vert_exceeded = best.vert_residual > tol && !edge_step_off_drop;
            let slow_ground_nudge = was_on_ground
                && actual_horiz <= 0.13
                && !using_item_active
                && !medium.in_web
                && !player.sneaking
                && !player.sprinting;
            let kb_arrival_horiz_ok = matched_kb_idx.is_some()
                && actual_horiz <= player.kb_horiz_allowance + 0.15;
            let horiz_exceeded = (best.horiz_residual > horiz_tol
                || (steady_flat_sprint_micro && player.pred_offset_buffer >= PRED_OFFSET_TRIGGER))
                && !slow_ground_nudge
                && !kb_arrival_horiz_ok
                && actual_horiz > 0.01;

            if vert_exceeded
                && (best.vert_residual >= BLATANT_RESIDUAL_TRIGGER
                    || player.pred_offset_buffer >= PRED_OFFSET_TRIGGER)
            {
                let (subcheck, detail_en, detail_zh, mut vl_weight): (&'static str, String, String, f64) = if medium.in_web
                    && actual_dy > 0.04
                {
                    (
                        "WebFly",
                        format!("ascending in cobweb (dy={actual_dy:.3}, pred={:.3})", best.step.col.dy),
                        format!("蜘蛛网内异常上升 (dy={actual_dy:.3}, 预测={:.3})", best.step.col.dy),
                        2.0,
                    )
                } else if medium.in_ladder && actual_dy > 0.21 {
                    (
                        "LadderFastClimb",
                        format!("fast ladder climb (dy={actual_dy:.3}, pred={:.3})", best.step.col.dy),
                        format!("梯子快速攀爬 (dy={actual_dy:.3}, 预测={:.3})", best.step.col.dy),
                        2.0,
                    )
                } else if effective_in_water && actual_dy > 0.12 && !best.step.col.collided_horizontally {
                    (
                        "WaterFly",
                        format!("illegal water ascent (dy={actual_dy:.3}, pred={:.3})", best.step.col.dy),
                        format!("水中异常飞行上升 (dy={actual_dy:.3}, 预测={:.3})", best.step.col.dy),
                        2.0,
                    )
                } else if medium.feet_over_liquid
                    && !effective_in_water
                    && !medium.in_lava
                    && !best.step.col.collided_ground
                    && !box_supported
                    && actual_dy.abs() < 0.06
                {
                    (
                        "Jesus",
                        format!("walking/hovering on liquid surface (dy={actual_dy:.3}, pred={:.3})", best.step.col.dy),
                        format!("水面行走/悬浮 Jesus (dy={actual_dy:.3}, 预测={:.3})", best.step.col.dy),
                        2.0,
                    )
                } else if !was_on_ground
                    && actual_dy.abs() < 0.015
                    && best.step.col.dy < -0.04
                {
                    (
                        "Hover",
                        format!("mid-air hover (dy={actual_dy:.3}, pred={:.3})", best.step.col.dy),
                        format!("空中悬停 Hover (dy={actual_dy:.3}, 预测={:.3})", best.step.col.dy),
                        2.0,
                    )
                } else if !was_on_ground
                    && actual_dy < -0.005
                    && actual_dy > best.step.col.dy + 0.025
                {
                    if actual_dy > -0.07 {
                        (
                            "SlowGlide",
                            format!("slow glide descent (dy={actual_dy:.3}, pred={:.3})", best.step.col.dy),
                            format!("缓降滑翔 SlowGlide (dy={actual_dy:.3}, 预测={:.3})", best.step.col.dy),
                            1.5,
                        )
                    } else {
                        (
                            "LowGravity",
                            format!("low gravity descent (dy={actual_dy:.3}, pred={:.3})", best.step.col.dy),
                            format!("低重力下落 LowGravity (dy={actual_dy:.3}, 预测={:.3})", best.step.col.dy),
                            1.5,
                        )
                    }
                } else {
                    (
                        "Prediction",
                        format!(
                            "vertical physics mismatch (dy={actual_dy:.3}, pred={:.3}, v_res={:.3})",
                            best.step.col.dy, best.vert_residual
                        ),
                        format!(
                            "垂直运动预测偏差 (dy={actual_dy:.3}, 预测={:.3})",
                            best.step.col.dy
                        ),
                        1.5,
                    )
                };
                if best.vert_residual > 2.0 {
                    vl_weight = vl_weight.max(6.0);
                }

                findings.push(MovementViolationKind::Fly {
                    subcheck,
                    detail_en,
                    detail_zh,
                    vl_weight,
                });
            }

            // Horizontal Speed / OmniSprint / NoSlow / AirStrafe violations.
            if horiz_exceeded
                && (best.horiz_residual >= BLATANT_RESIDUAL_TRIGGER
                    || player.pred_offset_buffer >= PRED_OFFSET_TRIGGER)
            {
                let speed_finding: Option<(&'static str, String, String, f64)> =
                    if using_item_active && actual_horiz > 0.08 {
                        player.noslow_buffer += 1.0;
                        // Gate `Speed (NoSlow)` strictly on `noslow_buffer >= 3.0` (never fire on
                        // tick 1 via `BLATANT_RESIDUAL_TRIGGER`).
                        if player.noslow_buffer >= 3.0 {
                            Some((
                                "NoSlow",
                                format!(
                                    "item-use speed bypass (h={actual_horiz:.3}, h_res={:.3})",
                                    best.horiz_residual
                                ),
                                format!(
                                    "使用物品无减速 NoSlow (速度={actual_horiz:.3}, 偏差={:.3})",
                                    best.horiz_residual
                                ),
                                2.0,
                            ))
                        } else {
                            None
                        }
                    } else if was_on_ground
                        && player.sprinting
                        && forward_dot < actual_horiz * 0.35
                        && actual_horiz > 0.18
                    {
                        player.omni_sprint_buffer += 1.0;
                        if player.omni_sprint_buffer >= 2.0 {
                            Some((
                                "OmniSprint",
                                format!(
                                    "non-forward sprinting (h={actual_horiz:.3}, fwd_dot={forward_dot:.3}, h_res={:.3})",
                                    best.horiz_residual
                                ),
                                format!(
                                    "全向疾跑 OmniSprint (速度={actual_horiz:.3}, 前向投影={forward_dot:.3})",
                                ),
                                2.0,
                            ))
                        } else {
                            None
                        }
                    } else if !was_on_ground
                        && !in_special_medium
                        && prev_horiz > 0.10
                        && actual_horiz > 0.10
                        && horiz_dir_dot < 0.2
                    {
                        Some((
                            "AirStrafe",
                            format!(
                                "illegal mid-air direction change (dot={horiz_dir_dot:.2}, h_res={:.3})",
                                best.horiz_residual
                            ),
                            format!(
                                "空中异常变向 AirStrafe (点积={horiz_dir_dot:.2}, 偏差={:.3})",
                                best.horiz_residual
                            ),
                            2.0,
                        ))
                    } else if medium.in_web && actual_horiz > 0.06 {
                        Some((
                            "WebSpeed",
                            format!(
                                "illegal cobweb horizontal speed (h={actual_horiz:.3}, h_res={:.3})",
                                best.horiz_residual
                            ),
                            format!(
                                "蜘蛛网内异常加速 (速度={actual_horiz:.3}, 偏差={:.3})",
                                best.horiz_residual
                            ),
                            2.0,
                        ))
                    } else if effective_in_water && actual_horiz > 0.18 {
                        Some((
                            "WaterSpeed",
                            format!(
                                "illegal water horizontal speed (h={actual_horiz:.3}, h_res={:.3})",
                                best.horiz_residual
                            ),
                            format!(
                                "水中异常加速 (速度={actual_horiz:.3}, 偏差={:.3})",
                                best.horiz_residual
                            ),
                            1.5,
                        ))
                    } else {
                        Some((
                            "Prediction",
                            format!(
                                "horizontal physics mismatch (h={actual_horiz:.3}, h_res={:.3})",
                                best.horiz_residual
                            ),
                            format!(
                                "水平运动预测偏差 (速度={actual_horiz:.3}, 偏差={:.3})",
                                best.horiz_residual
                            ),
                            if best.horiz_residual > 0.35 { 1.5 } else { 1.0 },
                        ))
                    };
                if let Some((subcheck, detail_en, detail_zh, mut vl_weight)) = speed_finding {
                    if best.horiz_residual > 3.0 {
                        vl_weight = vl_weight.max(6.0);
                    }

                    findings.push(MovementViolationKind::Speed {
                        subcheck,
                        detail_en,
                        detail_zh,
                        vl_weight,
                    });
                }
            }
        }
    }

    // 8. Persist carried predicted kinematics onto `PlayerCheckData` (never feed cheated deltas
    //    back into `pred_vx/vy/vz`).
    let (mut next_vx, next_vy, mut next_vz, next_grounded) = if edge_step_off_drop {
        (
            best.step.next_vx,
            (actual_dy - MC_GRAVITY) * MC_GRAVITY_DRAG,
            best.step.next_vz,
            false,
        )
    } else {
        (
            best.step.next_vx,
            best.step.next_vy,
            best.step.next_vz,
            best.step.col.collided_ground,
        )
    };
    // Smoothly absorb 1.9+ `LivingEntity.pushEntities()` horizontal velocity carryover (strictly
    // capped at `0.055` blocks/tick) so the tick AFTER leaving an NPC/crowd sees zero residual.
    if entity_push_active
        && !medium.in_web
        && best.horiz_residual > 1e-6
        && best.horiz_residual <= horiz_tol
    {
        let rx = actual_dx - best.step.col.dx;
        let rz = actual_dz - best.step.col.dz;
        let r_len = rx.hypot(rz);
        if r_len > 1e-6 {
            let cap = r_len.min(0.055);
            let scale = cap / r_len;
            let post_drag = if effective_in_water {
                if input.protocol >= PROTOCOL_1_13 && player.sprinting {
                    0.9
                } else {
                    0.8
                }
            } else if medium.in_lava {
                0.5
            } else {
                sim_ctx.pre_slip
            };
            if !best.step.col.collided_x {
                next_vx += rx * scale * post_drag;
            }
            if !best.step.col.collided_z {
                next_vz += rz * scale * post_drag;
            }
        }
    }
    player.pred_vx = next_vx;
    player.pred_vy = next_vy;
    player.pred_vz = next_vz;
    player.pred_initialized = true;
    player.pred_was_on_ground = next_grounded;
    player.pred_collided_ground = next_grounded;
    player.pred_collided_horizontally =
        best.step.col.collided_horizontally || best.tied_collided_horizontally;
    player.pred_was_in_water = effective_in_water;
    player.pred_was_in_lava = medium.in_lava;
    let to_on_ice = input.to_loc.on_ground
        && probe_surface(input.cache, to_aabb, true, input.protocol).on_ice;
    let post_on_ice = next_grounded
        && probe_surface(input.cache, best.step.col.final_aabb, true, input.protocol).on_ice;
    if medium.on_ice || post_on_ice {
        player.ice_ticks = 20;
    } else {
        player.ice_ticks = player.ice_ticks.saturating_sub(1);
    }
    if (next_grounded && !post_on_ice) || (input.to_loc.on_ground && !to_on_ice) {
        player.air_ice_ticks = 0;
    } else if (medium.on_ice || player.pred_was_on_ice)
        && !next_grounded
        && !input.to_loc.on_ground
    {
        player.air_ice_ticks = 12;
    } else {
        player.air_ice_ticks = player.air_ice_ticks.saturating_sub(1);
    }
    player.pred_was_on_ice = post_on_ice;
    // Capture unclipped pre-collision impact `vy` on ground landings for exact Bed/Slime bounce,
    // clearing once airborne, after bouncing, or once remaining grounded on the next tick.
    if next_grounded && !was_on_ground && best.step.pre_col_vy < -0.01 {
        player.last_pre_col_vy = best.step.pre_col_vy;
    } else if !next_grounded
        || matches!(best.base_kind, BaseCandidateKind::Bounce)
        || was_on_ground
    {
        player.last_pre_col_vy = 0.0;
    }
    player.pending_attack_slowdown = false;
    player.was_sprinting_on_attack = false;
    player.must_attack_slow = false;
    player.same_tick_attack_count = 0;
    player.attack_kb_enchant_level = 0;
    player.pred_sneak_clamped = best.step.sneak_clamped;
    player.pred_prev_sprinting = player.sprinting;
    if player.sprinting {
        player.last_sprinted_tick = cur_tick.max(1);
    }
    player.prev_horiz_disp = actual_horiz;
    player.prev_tick_fly_potion =
        player.levitation_amplifier > 0 || player.slow_falling_amplifier > 0;
    let graze_supported = has_3d_box_support(to_aabb, boxes.as_slice(), 0.15);
    player.prev_was_high_speed_graze = !was_on_ground && actual_dy > 0.50 && graze_supported;
    // Detect web at `to_aabb` for next tick's vanilla `doBlockCollisions` transition tracking.
    let mut to_in_web = false;
    let to_web_box = Aabb::new(
        to_aabb.min_x + 0.001,
        to_aabb.min_y + 0.001,
        to_aabb.min_z + 0.001,
        to_aabb.max_x - 0.001,
        to_aabb.max_y - 0.001,
        to_aabb.max_z - 0.001,
    );
    scan_aabb_blocks(input.cache, to_web_box, |_pos, state| {
        if is_web(state) {
            to_in_web = true;
        }
    });
    player.pred_was_in_web = to_in_web;
    player.pred_was_in_ladder = medium.in_ladder;
    player.pred_uncertainty_003 = !input.has_position;
    player.prev_packet_had_no_position = !input.has_position;

    MovementPredictionOutput {
        best_residual: best.residual,
        best_horiz_residual: best.horiz_residual,
        best_vert_residual: best.vert_residual,
        next_vx,
        next_vy,
        next_vz,
        collided_ground: best.step.col.collided_ground,
        collided_horizontally: best.step.col.collided_horizontally,
        collided_ceiling: best.step.col.collided_ceiling,
        stepped: best.step.col.stepped,
        matched_kb_idx,
        in_water: effective_in_water,
        in_lava: medium.in_lava,
        in_web: medium.in_web,
        in_ladder: medium.in_ladder,
        findings,
    }
}

// ---------------------------------------------------------------------------
// Comprehensive Unit Tests (Zero-FP Vanilla Trajectories + Strict Cheat TP)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::BlockLookup;
    use crate::player::PendingVerticalKb;
    use a05777mc_types::GameMode;
    use uuid::Uuid;

    struct TestWorld {
        blocks: HashMap<BlockPos, BlockState>,
    }

    impl TestWorld {
        fn new() -> Self {
            Self {
                blocks: HashMap::new(),
            }
        }

        fn set(&mut self, x: i32, y: i32, z: i32, state: BlockState) {
            self.blocks.insert(BlockPos::new(x, y, z), state);
        }

        fn flat_floor(&mut self, y: i32, radius: i32, state: BlockState) {
            for x in -radius..=radius {
                for z in -radius..=radius {
                    self.set(x, y, z, state);
                }
            }
        }
    }

    impl BlockLookup for TestWorld {
        fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
            self.blocks.get(&pos).copied().unwrap_or(BlockState::AIR)
        }
    }

    fn make_player(loc: Location, protocol: i32) -> PlayerCheckData {
        let mut p = PlayerCheckData::new(
            Uuid::nil(),
            "Steve".to_string(),
            "world".to_string(),
            loc,
            GameMode::Survival,
        );
        p.protocol_version = protocol;
        p
    }

    /// Faithful standalone vanilla client simulator used to generate ground-truth legit paths.
    struct VanillaClient {
        loc: Location,
        vx: f64,
        vy: f64,
        vz: f64,
        protocol: i32,
        sprinting: bool,
        sneaking: bool,
        using_item: bool,
        in_web_flag: bool,
        speed_amp: u8,
        trig_mode: TrigMode,
    }

    impl VanillaClient {
        fn new(loc: Location, protocol: i32) -> Self {
            Self {
                loc,
                vx: 0.0,
                vy: if loc.on_ground {
                    MC_GROUND_CARRIED_VY
                } else {
                    0.0
                },
                vz: 0.0,
                protocol,
                sprinting: false,
                sneaking: false,
                using_item: false,
                in_web_flag: false,
                speed_amp: 0,
                trig_mode: TrigMode::Vanilla,
            }
        }

        fn step_tick(
            &mut self,
            world: &TestWorld,
            forward_raw: f64,
            strafe_raw: f64,
            sprint: bool,
            jump: bool,
            yaw: f32,
        ) -> (Location, Location) {
            let prev_sprinting = self.sprinting;
            self.sprinting = sprint;
            let prev = self.loc;
            let zc = zero_clamp_threshold(self.protocol);
            self.vx = clamp_near_zero(self.vx, zc);
            self.vy = clamp_near_zero(self.vy, zc);
            self.vz = clamp_near_zero(self.vz, zc);

            let pose_h = if self.protocol >= PROTOCOL_1_14 && self.sneaking {
                1.5
            } else {
                PLAYER_HEIGHT
            };
            let start_aabb = Aabb::from_player_pose(&prev, pose_h);
            let cache = LocalWorldCache::sample(world, "world", start_aabb.expanded(2.0, 2.0, 2.0));
            let (medium, pre_surface) =
                detect_medium(&cache, start_aabb, prev.on_ground, self.protocol);

            let mut boxes = BoxList::new();
            let q = start_aabb.expanded(2.0, 2.0, 2.0);
            collect_movement_boxes(&cache, q, start_aabb, self.protocol, &mut boxes);

            let ctx = SimContext {
                start_aabb,
                medium,
                was_on_ground: prev.on_ground,
                pre_slip: pre_surface.slip,
                sneaking: self.sneaking,
                sprinting: sprint,
                prev_sprinting,
                recent_sprint_for_jump: sprint || prev_sprinting,
                allow_double_attack_slow: false,
                prev_ceiling: false,
                using_item_active: self.using_item,
                speed_amp: self.speed_amp,
                slow_amp: 0,
                jump_amp: 0,
                lev_amp: 0,
                slow_fall_amp: 0,
                yaw,
                pitch: 0.0,
                step_height: 0.6,
                protocol: self.protocol,
                x_first_collision: false,
                trig_mode: self.trig_mode,
                require_sprinting_for_sprint_jump: false,
                allow_analog_fallback: true,
                boxes: boxes.as_slice(),
                cache: &cache,
            };

            let step = simulate_candidate(
                &ctx,
                self.vx,
                self.vy,
                self.vz,
                forward_raw,
                strafe_raw,
                sprint,
                jump,
                0,
                medium.in_web || self.in_web_flag,
                0,
            );
            self.vx = step.next_vx;
            self.vy = step.next_vy;
            self.vz = step.next_vz;

            let to = Location::new(
                prev.x + step.col.dx,
                prev.y + step.col.dy,
                prev.z + step.col.dz,
                yaw,
                0.0,
                step.col.collided_ground,
            );
            self.loc = to;

            let to_aabb = Aabb::from_player_pose(&to, pose_h);
            let mut web_now = false;
            scan_aabb_blocks(
                &cache,
                Aabb::new(
                    to_aabb.min_x + 0.001,
                    to_aabb.min_y + 0.001,
                    to_aabb.min_z + 0.001,
                    to_aabb.max_x - 0.001,
                    to_aabb.max_y - 0.001,
                    to_aabb.max_z - 0.001,
                ),
                |_p, st| {
                    if is_web(st) {
                        web_now = true;
                    }
                },
            );
            self.in_web_flag = web_now;

            (prev, to)
        }
    }

    fn run_tick(
        player: &mut PlayerCheckData,
        world: &TestWorld,
        prev: Location,
        to: Location,
        has_pos: bool,
        tick: u64,
    ) -> MovementPredictionOutput {
        let query = Aabb::from_player_location(&prev)
            .expand_coord(to.x - prev.x, to.y - prev.y, to.z - prev.z)
            .expanded(1.5, 1.5, 1.5);
        let cache = LocalWorldCache::sample(world, "world", query);
        let input = PredictionInput::new(
            prev,
            to,
            has_pos,
            player.protocol_version,
            tick,
            tick * 50,
            &cache,
        );
        predict_movement_tick(player, &input)
    }

    // -----------------------------------------------------------------------
    // Zero-FP Vanilla Trajectory Tests
    // -----------------------------------------------------------------------

    #[test]
    fn vanilla_flat_walk_and_straight_and_45_deg_sprint_jump_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 24, BlockState::new(block::STONE, 0));

        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);

        // 1. Flat walk (10 ticks)
        for t in 1..=10u64 {
            let (prev, to) = client.step_tick(&world, 1.0, 0.0, false, false, 0.0);
            player.sprinting = false;
            let out = run_tick(&mut player, &world, prev, to, true, t);
            assert!(
                out.findings.is_empty(),
                "flat walk tick {t} false-flagged: {:?}",
                out.findings
            );
            assert!(out.best_residual < 1e-6, "residual={}", out.best_residual);
        }

        // 2. Straight sprint-jump cycle (15 ticks)
        for t in 11..=25u64 {
            let jump = client.loc.on_ground;
            let (prev, to) = client.step_tick(&world, 1.0, 0.0, true, jump, 0.0);
            player.sprinting = true;
            let out = run_tick(&mut player, &world, prev, to, true, t);
            assert!(
                out.findings.is_empty(),
                "straight sprint-jump tick {t} false-flagged: {:?}",
                out.findings
            );
            assert!(out.best_residual < 1e-6, "residual={}", out.best_residual);
        }

        // 3. 45-degree diagonal sprint-jump cycle (15 ticks)
        for t in 26..=40u64 {
            let jump = client.loc.on_ground;
            let (prev, to) = client.step_tick(&world, 1.0, 1.0, true, jump, -45.0);
            player.sprinting = true;
            let out = run_tick(&mut player, &world, prev, to, true, t);
            assert!(
                out.findings.is_empty(),
                "45-deg sprint-jump tick {t} false-flagged: {:?}",
                out.findings
            );
            assert!(out.best_residual < 1e-6, "residual={}", out.best_residual);
        }
    }

    #[test]
    fn vanilla_slab_step_and_stairs_climb_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 12, BlockState::new(block::STONE, 0));
        // Bottom slab at z=2 (top = 64.5)
        world.set(0, 64, 2, BlockState::new(block::STONE_SLAB, 0));
        // Upright oak stair facing +Z (meta 2) at z=3 (step 64.5 -> 65.0)
        world.set(0, 64, 3, BlockState::new(block::OAK_STAIRS, 2));
        for z in 4..=12 {
            world.set(0, 64, z, BlockState::new(block::STONE, 0));
        }

        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);

        let mut saw_step = false;
        for t in 1..=25u64 {
            let (prev, to) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            player.sprinting = true;
            let out = run_tick(&mut player, &world, prev, to, true, t);
            assert!(
                out.findings.is_empty(),
                "slab/stair climb tick {t} (y={:.3}) false-flagged: {:?}",
                to.y,
                out.findings
            );
            assert!(out.best_residual < 1e-6, "residual={}", out.best_residual);
            if out.stepped {
                saw_step = true;
            }
        }
        assert!(saw_step, "expected legitimate 0.5 slab/stair step-up");
        assert!((client.loc.y - 65.0).abs() < 1e-6, "climbed to y={}", client.loc.y);
    }

    #[test]
    fn vanilla_water_swim_and_shoreline_exit_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(62, 8, BlockState::new(block::STONE, 0));
        // Water pool at y=63..=64 for z <= 1, solid bank at z >= 2 (y=63..=64)
        for x in -2..=2 {
            for z in -2..=1 {
                world.set(x, 63, z, BlockState::new(block::WATER, 0));
                world.set(x, 64, z, BlockState::new(block::WATER, 0));
            }
            for z in 2..=5 {
                world.set(x, 63, z, BlockState::new(block::STONE, 0));
                world.set(x, 64, z, BlockState::new(block::STONE, 0));
            }
        }

        let start = Location::new(0.5, 63.5, 0.8, 0.0, 0.0, false);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);

        let mut saw_water = false;
        for t in 1..=25u64 {
            let (prev, to) = client.step_tick(&world, 1.0, 0.0, false, true, 0.0);
            let out = run_tick(&mut player, &world, prev, to, true, t);
            assert!(
                out.findings.is_empty(),
                "water swim/shoreline tick {t} (y={:.3}, z={:.3}) false-flagged: {:?}",
                to.y,
                to.z,
                out.findings
            );
            assert!(out.best_residual < 1e-6, "residual={}", out.best_residual);
            if out.in_water {
                saw_water = true;
            }
        }
        assert!(saw_water);
        assert!(
            client.loc.y >= 64.99,
            "expected player to climb onto y=65 bank, got y={}",
            client.loc.y
        );
    }

    #[test]
    fn vanilla_ladder_climb_and_cobweb_walk_zero_fp() {
        // 1. Ladder climb (attached to +Z wall at z=1, ladder at z=0 with meta 2 -> South/+Z wall)
        let mut world = TestWorld::new();
        world.flat_floor(63, 4, BlockState::new(block::STONE, 0));
        for y in 64..=69 {
            world.set(0, y, 0, BlockState::new(block::LADDER, 2));
            world.set(0, y, 1, BlockState::new(block::STONE, 0));
        }

        let start = Location::new(0.5, 64.0, 0.575, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);
        for t in 1..=15u64 {
            let (prev, to) = client.step_tick(&world, 1.0, 0.0, false, false, 0.0);
            let out = run_tick(&mut player, &world, prev, to, true, t);
            assert!(
                out.findings.is_empty(),
                "ladder climb tick {t} false-flagged: {:?}",
                out.findings
            );
            assert!(out.in_ladder);
            assert!(out.best_residual < 1e-6);
        }
        assert!(client.loc.y > 65.2, "expected upward ladder progress, y={}", client.loc.y);

        // 2. Cobweb walk
        let mut web_world = TestWorld::new();
        web_world.flat_floor(63, 6, BlockState::new(block::STONE, 0));
        for z in 0..=3 {
            web_world.set(0, 64, z, BlockState::new(block::WEB, 0));
        }
        let wstart = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut wclient = VanillaClient::new(wstart, 47);
        let mut wplayer = make_player(wstart, 47);
        for t in 1..=12u64 {
            let (prev, to) = wclient.step_tick(&web_world, 1.0, 0.0, false, false, 0.0);
            let out = run_tick(&mut wplayer, &web_world, prev, to, true, t);
            assert!(
                out.findings.is_empty(),
                "cobweb walk tick {t} false-flagged: {:?}",
                out.findings
            );
            assert!(out.in_web);
            assert!(out.best_residual < 1e-6);
        }
    }

    #[test]
    fn vanilla_slime_bounce_and_1_12_bed_bounce_zero_fp() {
        // 1. Slime block bounce (1.8.9)
        let mut world = TestWorld::new();
        world.flat_floor(63, 4, BlockState::new(block::SLIME, 0));
        let start = Location::new(0.5, 69.0, 0.5, 0.0, 0.0, false);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);
        player.post_tp_zero_vy_pending = true;

        let mut bounced = false;
        let mut prev_y = start.y;
        for t in 1..=24u64 {
            let (prev, to) = client.step_tick(&world, 0.0, 0.0, false, false, 0.0);
            let out = run_tick(&mut player, &world, prev, to, true, t);
            assert!(
                out.findings.is_empty(),
                "slime bounce tick {t} (y={:.3}) false-flagged: {:?}",
                to.y,
                out.findings
            );
            assert!(out.best_residual < 1e-6);
            if to.y > prev_y + 0.2 {
                bounced = true;
            }
            prev_y = to.y;
        }
        assert!(bounced, "expected slime upward bounce");

        // 2. 1.12+ Bed bounce (protocol 335)
        let mut bed_world = TestWorld::new();
        bed_world.flat_floor(63, 4, BlockState::new(block::STONE, 0));
        bed_world.set(0, 64, 0, BlockState::new(block::BED, 0));
        let bstart = Location::new(0.5, 69.0, 0.5, 0.0, 0.0, false);
        let mut bclient = VanillaClient::new(bstart, 335);
        let mut bplayer = make_player(bstart, 335);
        bplayer.post_tp_zero_vy_pending = true;

        let mut bed_bounced = false;
        let mut bprev_y = bstart.y;
        for t in 1..=24u64 {
            let (prev, to) = bclient.step_tick(&bed_world, 0.0, 0.0, false, false, 0.0);
            let out = run_tick(&mut bplayer, &bed_world, prev, to, true, t);
            assert!(
                out.findings.is_empty(),
                "1.12+ bed bounce tick {t} (y={:.3}) false-flagged: {:?}",
                to.y,
                out.findings
            );
            assert!(out.best_residual < 1e-6);
            if to.y > bprev_y + 0.15 {
                bed_bounced = true;
            }
            bprev_y = to.y;
        }
        assert!(bed_bounced, "expected 1.12+ bed upward bounce");
    }

    #[test]
    fn vanilla_fireball_additive_explosion_jump_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 20, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);

        // Sprint forward for 4 ticks, then jump and receive an additive BedWars fireball blast.
        for t in 1..=4u64 {
            let (prev, to) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            player.sprinting = true;
            let out = run_tick(&mut player, &world, prev, to, true, t);
            assert!(out.findings.is_empty());
        }

        // Explosion adds (+0.0, +0.85, +0.95) onto existing carried velocity!
        let (ex, ey, ez) = (0.0, 0.85, 0.95);
        client.vx += ex;
        client.vy += ey;
        client.vz += ez;

        player.pending_vertical_kbs.push_back(PendingVerticalKb {
            vy: ey,
            is_additive: true,
            remaining_ticks: 10,
        });
        player.confirmed_kbs.push_back(PendingKnockback {
            vx: ex,
            vy: ey,
            vz: ez,
            expected_horiz: ez,
            sent_at_ms: 200,
            ticks_elapsed: 0,
            max_wait_ticks: 2,
            max_observed_dy: 0.0,
            max_observed_horiz_proj: 0.0,
            last_observed_tick: None,
            vy_blocked_by_ceiling: false,
            horiz_blocked_by_wall: false,
            observed_jump_reset: false,
            observed_hit_slowdown: false,
            is_explosion: false,
        });

        let (prev, to) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
        let out = run_tick(&mut player, &world, prev, to, true, 5);
        assert!(
            out.findings.is_empty(),
            "fireball additive explosion false-flagged: {:?}",
            out.findings
        );
        assert_eq!(out.matched_kb_idx, Some(0));
        assert!(out.best_residual < 1e-6);

        // Subsequent airborne arc after fireball launch stays 0-FP.
        for t in 6..=14u64 {
            let (p, nxt) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            let o = run_tick(&mut player, &world, p, nxt, true, t);
            assert!(
                o.findings.is_empty(),
                "post-fireball arc tick {t} false-flagged: {:?}",
                o.findings
            );
            assert!(o.best_residual < 1e-6);
        }
    }

    #[test]
    fn vanilla_003_position_skip_and_door_fence_cauldron_standing_sliding_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 8, BlockState::new(block::STONE, 0));
        // Closed door at (1, 64..=65, 0) on West edge [1.0..1.1875]
        world.set(1, 64, 0, BlockState::new(block::WOODEN_DOOR, 0));
        world.set(1, 65, 0, BlockState::new(block::WOODEN_DOOR, 8));
        // Fence at (-1, 64, 0) -> center post [-0.625..-0.375]
        world.set(-1, 64, 0, BlockState::new(block::FENCE, 0));
        // Cauldron at (0, 64, 4)
        world.set(0, 64, 4, BlockState::new(block::CAULDRON, 0));

        // 1. 0.03 position-skip followed by a small 0.025 step
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut player = make_player(start, 47);
        let out_skip = run_tick(&mut player, &world, start, start, false, 1);
        assert!(out_skip.findings.is_empty());
        assert!(player.pred_uncertainty_003);

        let tiny = Location::new(0.5, 64.0, 0.525, 0.0, 0.0, true);
        let out_after = run_tick(&mut player, &world, start, tiny, true, 2);
        assert!(
            out_after.findings.is_empty(),
            "post-0.03 tick false-flagged: {:?}",
            out_after.findings
        );

        // 2. Sliding diagonally along closed door (x=0.70 flush against x=1.0 door)
        let door_start = Location::new(0.70, 64.0, 0.2, 0.0, 0.0, true);
        let mut dclient = VanillaClient::new(door_start, 47);
        let mut dplayer = make_player(door_start, 47);
        for t in 1..=6u64 {
            let (prev, to) = dclient.step_tick(&world, 1.0, -1.0, false, false, 0.0);
            let out = run_tick(&mut dplayer, &world, prev, to, true, t);
            assert!(
                out.findings.is_empty(),
                "door slide tick {t} false-flagged: {:?}",
                out.findings
            );
        }

        // 3. Standing and sliding inside cauldron (floor at 64.3125 on 1.8.9)
        let caul_start = Location::new(0.5, 64.3125, 4.5, 0.0, 0.0, true);
        let mut cclient = VanillaClient::new(caul_start, 47);
        let mut cplayer = make_player(caul_start, 47);
        for t in 1..=5u64 {
            let (prev, to) = cclient.step_tick(&world, 1.0, 0.0, false, false, 0.0);
            let out = run_tick(&mut cplayer, &world, prev, to, true, t);
            assert!(
                out.findings.is_empty(),
                "cauldron slide tick {t} false-flagged: {:?}",
                out.findings
            );
        }
    }

    // -----------------------------------------------------------------------
    // Strict Cheat True-Positive Tests
    // -----------------------------------------------------------------------

    #[test]
    fn detects_12_percent_flat_speed() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 24, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);

        // Warm up to steady-state vanilla sprint (`~0.2806 b/t`).
        for t in 1..=8u64 {
            let (prev, to) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            player.sprinting = true;
            let out = run_tick(&mut player, &world, prev, to, true, t);
            assert!(out.findings.is_empty());
        }

        // Now move at `+12%` flat speed (`0.32 b/t`).
        let mut cur = client.loc;
        let mut flagged = false;
        for t in 9..=14u64 {
            let next = Location::new(cur.x, cur.y, cur.z + 0.32, 0.0, 0.0, true);
            let out = run_tick(&mut player, &world, cur, next, true, t);
            if out
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Speed { .. }))
            {
                flagged = true;
                break;
            }
            cur = next;
        }
        assert!(flagged, "expected +12% flat speed (0.32 b/t) to flag Speed");
    }

    #[test]
    fn detects_omnisprint_and_noslow() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 24, BlockState::new(block::STONE, 0));

        // 1. OmniSprint: facing +Z (yaw = 0), sprinting backward (-Z) at 0.28 b/t.
        let mut cur = Location::new(0.5, 64.0, 10.5, 0.0, 0.0, true);
        let mut player = make_player(cur, 47);
        player.sprinting = true;
        let mut saw_omni = false;
        for t in 1..=5u64 {
            let next = Location::new(cur.x, cur.y, cur.z - 0.28, 0.0, 0.0, true);
            let out = run_tick(&mut player, &world, cur, next, true, t);
            if out
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Speed { subcheck: "OmniSprint", .. }))
            {
                saw_omni = true;
                break;
            }
            cur = next;
        }
        assert!(saw_omni, "expected backward OmniSprint to flag");

        // 2. NoSlow: sprinting forward at 0.28 b/t while `using_item = true`.
        let mut ncur = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut nplayer = make_player(ncur, 47);
        nplayer.sprinting = true;
        nplayer.using_item = true;
        nplayer.using_item_since_ms = 0;
        let mut saw_noslow = false;
        for t in 1..=4u64 {
            let next = Location::new(ncur.x, ncur.y, ncur.z + 0.28, 0.0, 0.0, true);
            let out = run_tick(&mut nplayer, &world, ncur, next, true, t);
            if out
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Speed { subcheck: "NoSlow", .. }))
            {
                saw_noslow = true;
                break;
            }
            ncur = next;
        }
        assert!(saw_noslow, "expected NoSlow while using_item=true to flag");
    }

    #[test]
    fn detects_180_degree_air_strafe() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 20, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);

        // Sprint-jump forward along +Z.
        for t in 1..=3u64 {
            let jump = t == 3;
            let (prev, to) = client.step_tick(&world, 1.0, 0.0, true, jump, 0.0);
            player.sprinting = true;
            let out = run_tick(&mut player, &world, prev, to, true, t);
            assert!(out.findings.is_empty());
        }

        // Mid-air 180-degree instant reversal to -Z (`dz = -0.28`).
        let prev = client.loc;
        let next = Location::new(prev.x, prev.y + client.vy, prev.z - 0.28, 180.0, 0.0, false);
        let out = run_tick(&mut player, &world, prev, next, true, 4);
        assert!(
            out.findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Speed { subcheck: "AirStrafe", .. })),
            "expected 180-deg AirStrafe finding, got {:?}",
            out.findings
        );
    }

    #[test]
    fn detects_waterfly_ladder_fastclimb_and_webfly() {
        // 1. WaterFly (`+0.25/t` in open water)
        let mut wworld = TestWorld::new();
        for x in -2..=2 {
            for z in -2..=2 {
                for y in 62..=68 {
                    wworld.set(x, y, z, BlockState::new(block::WATER, 0));
                }
            }
        }
        let mut cur = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false);
        let mut p = make_player(cur, 47);
        let mut saw_waterfly = false;
        for t in 1..=4u64 {
            let next = Location::new(cur.x, cur.y + 0.25, cur.z, 0.0, 0.0, false);
            let out = run_tick(&mut p, &wworld, cur, next, true, t);
            if out
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Fly { subcheck: "WaterFly", .. }))
            {
                saw_waterfly = true;
                break;
            }
            cur = next;
        }
        assert!(saw_waterfly, "expected WaterFly to flag");

        // 2. LadderFastClimb (`+0.30/t` on ladder)
        let mut lworld = TestWorld::new();
        for y in 63..=70 {
            lworld.set(0, y, 0, BlockState::new(block::LADDER, 2));
            lworld.set(0, y, 1, BlockState::new(block::STONE, 0));
        }
        let mut lcur = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false);
        let mut lp = make_player(lcur, 47);
        let mut saw_fastclimb = false;
        for t in 1..=4u64 {
            let next = Location::new(lcur.x, lcur.y + 0.30, lcur.z, 0.0, 0.0, false);
            let out = run_tick(&mut lp, &lworld, lcur, next, true, t);
            if out.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::Fly {
                        subcheck: "LadderFastClimb",
                        ..
                    }
                )
            }) {
                saw_fastclimb = true;
                break;
            }
            lcur = next;
        }
        assert!(saw_fastclimb, "expected LadderFastClimb to flag");

        // 3. WebFly (`+0.20/t` in cobweb)
        let mut cworld = TestWorld::new();
        for y in 63..=68 {
            cworld.set(0, y, 0, BlockState::new(block::WEB, 0));
        }
        let mut ccur = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false);
        let mut cp = make_player(ccur, 47);
        let mut saw_webfly = false;
        for t in 1..=4u64 {
            let next = Location::new(ccur.x, ccur.y + 0.20, ccur.z, 0.0, 0.0, false);
            let out = run_tick(&mut cp, &cworld, ccur, next, true, t);
            if out
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Fly { subcheck: "WebFly", .. }))
            {
                saw_webfly = true;
                break;
            }
            ccur = next;
        }
        assert!(saw_webfly, "expected WebFly to flag");
    }

    #[test]
    fn detects_slowglide_hover_lowgravity_and_jesus() {
        let empty = TestWorld::new();

        // 1. SlowGlide (`-0.05/t`)
        let mut cur = Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false);
        let mut p = make_player(cur, 47);
        let mut saw_glide = false;
        for t in 1..=4u64 {
            let next = Location::new(cur.x, cur.y - 0.05, cur.z, 0.0, 0.0, false);
            let out = run_tick(&mut p, &empty, cur, next, true, t);
            if out
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Fly { subcheck: "SlowGlide", .. }))
            {
                saw_glide = true;
                break;
            }
            cur = next;
        }
        assert!(saw_glide, "expected SlowGlide to flag");

        // 2. Hover (`0.0/t` in air)
        let hloc = Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false);
        let mut hp = make_player(hloc, 47);
        let mut saw_hover = false;
        for t in 1..=3u64 {
            let out = run_tick(&mut hp, &empty, hloc, hloc, true, t);
            if out
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Fly { subcheck: "Hover", .. }))
            {
                saw_hover = true;
                break;
            }
        }
        assert!(saw_hover, "expected Hover to flag");

        // 3. LowGravity (`-0.03/t` acceleration instead of `-0.08/t`)
        let mut lcur = Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false);
        let mut lp = make_player(lcur, 47);
        let mut lvy = -0.0784;
        let mut saw_lowg = false;
        for t in 1..=6u64 {
            let next = Location::new(lcur.x, lcur.y + lvy, lcur.z, 0.0, 0.0, false);
            let out = run_tick(&mut lp, &empty, lcur, next, true, t);
            if out.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::Fly {
                        subcheck: "LowGravity" | "SlowGlide",
                        ..
                    }
                )
            }) {
                saw_lowg = true;
                break;
            }
            lvy = (lvy - 0.03) * MC_GRAVITY_DRAG;
            lcur = next;
        }
        assert!(saw_lowg, "expected LowGravity to flag");

        // 4. Jesus walking flat on top of water surface (`y = 64.0` over water at `y = 63`)
        let mut jworld = TestWorld::new();
        jworld.flat_floor(63, 8, BlockState::new(block::WATER, 0));
        let mut jcur = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false);
        let mut jp = make_player(jcur, 47);
        let mut saw_jesus = false;
        for t in 1..=4u64 {
            let next = Location::new(jcur.x, jcur.y, jcur.z + 0.15, 0.0, 0.0, false);
            let out = run_tick(&mut jp, &jworld, jcur, next, true, t);
            if out
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Fly { subcheck: "Jesus", .. }))
            {
                saw_jesus = true;
                break;
            }
            jcur = next;
        }
        assert!(saw_jesus, "expected Jesus on water surface to flag");
    }

    #[test]
    fn detects_3d_partial_block_phase_door_fencegate_wall_and_pane() {
        struct PhaseCase {
            label: &'static str,
            block_state: BlockState,
            extra: Option<(i32, i32, i32, BlockState)>,
            from_x: f64,
            to_x: f64,
        }

        let cases = [
            PhaseCase {
                label: "closed door",
                block_state: BlockState::new(block::WOODEN_DOOR, 0),
                extra: Some((1, 65, 0, BlockState::new(block::WOODEN_DOOR, 8))),
                from_x: 0.70,
                to_x: 1.35,
            },
            PhaseCase {
                label: "closed fence gate",
                block_state: BlockState::new(block::FENCE_GATE, 1), // East/West -> bar spans Z at X=[0.375..0.625]
                extra: None,
                from_x: 0.90,
                to_x: 1.50,
            },
            PhaseCase {
                label: "cobblestone wall",
                block_state: BlockState::new(block::COBBLESTONE_WALL, 0),
                extra: None,
                from_x: 0.85,
                to_x: 1.50,
            },
            PhaseCase {
                label: "glass pane",
                block_state: BlockState::new(block::GLASS_PANE, 0),
                extra: None,
                from_x: 1.00,
                to_x: 1.50,
            },
        ];

        for c in &cases {
            let mut world = TestWorld::new();
            world.flat_floor(63, 4, BlockState::new(block::STONE, 0));
            world.set(1, 64, 0, c.block_state);
            if let Some((ex, ey, ez, est)) = c.extra {
                world.set(ex, ey, ez, est);
            }
            let prev = Location::new(c.from_x, 64.0, 0.5, -90.0, 0.0, true);
            let to = Location::new(c.to_x, 64.0, 0.5, -90.0, 0.0, true);
            let mut player = make_player(prev, 47);
            let out = run_tick(&mut player, &world, prev, to, true, 1);
            assert!(
                out.findings
                    .iter()
                    .any(|f| matches!(f, MovementViolationKind::Phase { .. })),
                "expected 3D Phase finding when walking through {}, got {:?}",
                c.label,
                out.findings
            );
        }
    }

    #[test]
    fn detects_ground_spoof_midair_and_hard_landing_on_slab() {
        // 1. Mid-air `on_ground = true`
        let empty = TestWorld::new();
        let prev = Location::new(0.5, 75.0, 0.5, 0.0, 0.0, false);
        let to = Location::new(0.5, 75.0, 0.5, 0.0, 0.0, true);
        let mut p = make_player(prev, 47);
        let out = run_tick(&mut p, &empty, prev, to, true, 1);
        assert!(
            out.findings.iter().any(|f| matches!(
                f,
                MovementViolationKind::NoFall {
                    subcheck: "GroundSpoofAir",
                    ..
                }
            )),
            "expected GroundSpoofAir finding, got {:?}",
            out.findings
        );

        // 2. Hard landing `on_ground = false` on a half-slab (y = 64.5)
        let mut world = TestWorld::new();
        world.flat_floor(63, 4, BlockState::new(block::STONE, 0));
        world.set(0, 64, 0, BlockState::new(block::STONE_SLAB, 0));

        let fall_prev = Location::new(0.5, 65.1, 0.5, 0.0, 0.0, false);
        let fall_land = Location::new(0.5, 64.5, 0.5, 0.0, 0.0, false); // Spoofed on_ground=false!
        let mut sp = make_player(fall_prev, 47);
        sp.pred_initialized = true;
        sp.pred_was_on_ground = false;
        sp.pred_vy = -0.80;

        let out_slab = run_tick(&mut sp, &world, fall_prev, fall_land, true, 1);
        assert!(
            out_slab.findings.iter().any(|f| matches!(
                f,
                MovementViolationKind::NoFall {
                    subcheck: "HardLandNoGround",
                    ..
                }
            )),
            "expected HardLandNoGround finding on slab, got {:?}",
            out_slab.findings
        );
    }

    #[test]
    fn detects_20_percent_horizontal_antikb_and_0_percent_antikb() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 12, BlockState::new(block::STONE, 0));

        // 1. 20% horizontal AntiKB (takes 80% horizontal = 0.32 of 0.40 KB while airborne, full vertical 0.40)
        let prev = Location::new(0.5, 66.0, 0.5, 0.0, 0.0, false);
        let mut p1 = make_player(prev, 47);
        p1.pred_initialized = true;
        p1.pred_was_on_ground = false;
        p1.confirmed_kbs.push_back(PendingKnockback {
            vx: 0.40,
            vy: 0.40,
            vz: 0.0,
            expected_horiz: 0.40,
            sent_at_ms: 100,
            ticks_elapsed: 0,
            max_wait_ticks: 2,
            max_observed_dy: 0.0,
            max_observed_horiz_proj: 0.0,
            last_observed_tick: None,
            vy_blocked_by_ceiling: false,
            horiz_blocked_by_wall: false,
            observed_jump_reset: false,
            observed_hit_slowdown: false,
            is_explosion: false,
        });
        let to_20_red = Location::new(prev.x + 0.32, prev.y + 0.40, prev.z, 0.0, 0.0, false);
        let out_20 = run_tick(&mut p1, &world, prev, to_20_red, true, 3);
        assert!(
            out_20
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Velocity { .. })),
            "expected 20% horizontal AntiKB (80% taken) to flag Velocity, got {:?}",
            out_20.findings
        );

        // 2. 0% AntiKB (completely ignores KB: stays at dx=0, dy=0)
        let prev2 = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut p2 = make_player(prev2, 47);
        p2.confirmed_kbs.push_back(PendingKnockback {
            vx: 0.40,
            vy: 0.40,
            vz: 0.0,
            expected_horiz: 0.40,
            sent_at_ms: 100,
            ticks_elapsed: 0,
            max_wait_ticks: 2,
            max_observed_dy: 0.0,
            max_observed_horiz_proj: 0.0,
            last_observed_tick: None,
            vy_blocked_by_ceiling: false,
            horiz_blocked_by_wall: false,
            observed_jump_reset: false,
            observed_hit_slowdown: false,
            is_explosion: false,
        });
        let mut saw_zero_kb = false;
        for t in 1..=3u64 {
            let out = run_tick(&mut p2, &world, prev2, prev2, true, t);
            if out
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Velocity { .. }))
            {
                saw_zero_kb = true;
                break;
            }
        }
        assert!(saw_zero_kb, "expected 0% AntiKB to flag Velocity");
    }

    #[test]
    fn detects_step_hack_and_flat_noground_and_keepsprint() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 12, BlockState::new(block::STONE, 0));
        world.set(0, 64, 2, BlockState::new(block::STONE, 0));

        // 1. Step hack (`dy = 1.0` with `on_ground = true` onto a full stone block)
        let sprev = Location::new(0.5, 64.0, 1.65, 0.0, 0.0, true);
        let sto = Location::new(0.5, 65.0, 2.20, 0.0, 0.0, true);
        let mut sp = make_player(sprev, 47);
        let sout = run_tick(&mut sp, &world, sprev, sto, true, 1);
        assert!(
            sout.findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Step { .. })),
            "expected Step hack to flag, got {:?}",
            sout.findings
        );

        // 2. Flat walking NoGround (`on_ground = false` on flat stone for 3 ticks)
        let mut ng_cur = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut ng_client = VanillaClient::new(ng_cur, 47);
        let mut ng_player = make_player(ng_cur, 47);
        let mut saw_noground = false;
        for t in 1..=5u64 {
            let (p, mut nxt) = ng_client.step_tick(&world, 1.0, 0.0, false, false, 90.0);
            nxt.on_ground = false; // Spoof on_ground=false on solid ground!
            let out = run_tick(&mut ng_player, &world, p, nxt, true, t);
            if out.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::NoFall {
                        subcheck: "NoGround",
                        ..
                    }
                )
            }) {
                saw_noground = true;
                break;
            }
            ng_cur = nxt;
        }
        let _ = ng_cur;
        assert!(saw_noground, "expected flat NoGround to flag");

        // 3. KeepSprint: attacking while sprinting without applying vanilla 0.6x hit slowdown
        let kstart = Location::new(0.5, 64.0, -8.0, 0.0, 0.0, true);
        let mut kclient = VanillaClient::new(kstart, 47);
        let mut kplayer = make_player(kstart, 47);
        for t in 1..=6u64 {
            let (p, nxt) = kclient.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            kplayer.sprinting = true;
            let out = run_tick(&mut kplayer, &world, p, nxt, true, t);
            assert!(out.findings.is_empty());
        }
        let mut saw_keepsprint = false;
        for t in 7..=10u64 {
            // Simulate player attacking every tick while keeping 1.0x sprint velocity (KeepSprint!)
            kplayer.last_attack_client_tick = t;
            kplayer.was_sprinting_on_attack = true;
            kplayer.must_attack_slow = true;
            kplayer.sprinting = true;
            let (p, nxt) = kclient.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            let out = run_tick(&mut kplayer, &world, p, nxt, true, t);
            if out.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::Speed {
                        subcheck: "KeepSprint",
                        ..
                    }
                )
            }) {
                saw_keepsprint = true;
                break;
            }
        }
        assert!(saw_keepsprint, "expected KeepSprint to flag");
    }

    #[test]
    fn velocity_real_jump_reset_zero_fp_and_fake_jump_reset_detected_and_wall_clamped_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 12, BlockState::new(block::STONE, 0));

        // 1. Real vanilla jump-reset on ground (faces -X yaw=90 opposing +X KB, jumps dy=0.42)
        let start = Location::new(0.5, 64.0, 0.5, 90.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);
        player.sprinting = true;
        client.vx = 0.40;
        client.vy = 0.40;
        client.vz = 0.0;
        player.confirmed_kbs.push_back(PendingKnockback {
            vx: 0.40,
            vy: 0.40,
            vz: 0.0,
            expected_horiz: 0.40,
            sent_at_ms: 100,
            ticks_elapsed: 0,
            max_wait_ticks: 2,
            max_observed_dy: 0.0,
            max_observed_horiz_proj: 0.0,
            last_observed_tick: None,
            vy_blocked_by_ceiling: false,
            horiz_blocked_by_wall: false,
            observed_jump_reset: false,
            observed_hit_slowdown: false,
            is_explosion: false,
        });
        let (p, to) = client.step_tick(&world, 1.0, 0.0, true, true, 90.0);
        let out = run_tick(&mut player, &world, p, to, true, 1);
        assert!(
            out.findings.is_empty(),
            "real jump-reset false-flagged: {:?}",
            out.findings
        );
        assert_eq!(out.matched_kb_idx, Some(0));

        // 2. Fake jump-reset (claims sprint-jump horizontal reduction WITHOUT actually jumping!)
        let mut fp = make_player(start, 47);
        fp.confirmed_kbs.push_back(PendingKnockback {
            vx: 0.40,
            vy: 0.30,
            vz: 0.0,
            expected_horiz: 0.40,
            sent_at_ms: 100,
            ticks_elapsed: 0,
            max_wait_ticks: 1,
            max_observed_dy: 0.0,
            max_observed_horiz_proj: 0.0,
            last_observed_tick: None,
            vy_blocked_by_ceiling: false,
            horiz_blocked_by_wall: false,
            observed_jump_reset: false,
            observed_hit_slowdown: false,
            is_explosion: false,
        });
        // Client took dy=0.30 (did NOT jump!) yet reduced horizontal to 0.0726 (fake jump-reset).
        let fake_to = Location::new(start.x + 0.0726, start.y + 0.30, start.z, 90.0, 0.0, false);
        let fout = run_tick(&mut fp, &world, start, fake_to, true, 1);
        assert!(
            fout.findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Velocity { .. })),
            "expected fake jump-reset to flag Velocity, got {:?}",
            fout.findings
        );

        // 3. Wall-clamped KB (player pinned against +X wall at x=1, KB pushes +X) -> 0 FP!
        world.set(1, 64, 0, BlockState::new(block::STONE, 0));
        world.set(1, 65, 0, BlockState::new(block::STONE, 0));
        let wstart = Location::new(0.70, 64.0, 0.5, 0.0, 0.0, true);
        let mut wclient = VanillaClient::new(wstart, 47);
        let mut wplayer = make_player(wstart, 47);
        wclient.vx = 0.40;
        wclient.vy = 0.40;
        wclient.vz = 0.0;
        wplayer.confirmed_kbs.push_back(PendingKnockback {
            vx: 0.40,
            vy: 0.40,
            vz: 0.0,
            expected_horiz: 0.40,
            sent_at_ms: 100,
            ticks_elapsed: 0,
            max_wait_ticks: 2,
            max_observed_dy: 0.0,
            max_observed_horiz_proj: 0.0,
            last_observed_tick: None,
            vy_blocked_by_ceiling: false,
            horiz_blocked_by_wall: false,
            observed_jump_reset: false,
            observed_hit_slowdown: false,
            is_explosion: false,
        });
        let (wp, wto) = wclient.step_tick(&world, 0.0, 0.0, false, false, 0.0);
        let wout = run_tick(&mut wplayer, &world, wp, wto, true, 1);
        assert!(
            wout.findings.is_empty(),
            "wall-clamped KB false-flagged: {:?}",
            wout.findings
        );
        assert_eq!(wout.matched_kb_idx, Some(0));
    }

    #[test]
    fn phase_3d_escape_recent_place_grace_1_14_crouch_and_glass_pane_tunnel() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 6, BlockState::new(block::STONE, 0));
        world.set(1, 64, 0, BlockState::new(block::STONE, 0));
        world.set(1, 65, 0, BlockState::new(block::STONE, 0));

        // 1. Non-minimum-axis escape (`StillInside`): already inside stone, moving out along Z -> Clean/StillInside
        let inside = Location::new(0.95, 64.0, 0.50, 0.0, 0.0, true);
        let escaping_z = Location::new(0.95, 64.0, 0.80, 0.0, 0.0, true);
        let p = make_player(inside, 47);
        let cache = LocalWorldCache::sample(
            &world,
            "world",
            Aabb::from_player_location(&inside).expanded(2.0, 2.0, 2.0),
        );
        let inp = PredictionInput::new(inside, escaping_z, true, 47, 1, 100, &cache);
        assert_eq!(check_phase_3d_detailed(&p, &inp).0, Phase3dOutcome::StillInside);

        // 2. Recent server-placed block inside RTT grace window -> exempted!
        let mut recent = HashMap::new();
        recent.insert(BlockPos::new(1, 64, 0), 90u64);
        recent.insert(BlockPos::new(1, 65, 0), 90u64);
        let outside = Location::new(0.50, 64.0, 0.50, 0.0, 0.0, true);
        let mut inp_recent = PredictionInput::new(outside, inside, true, 47, 1, 200, &cache);
        inp_recent.recent_world_places = Some(&recent);
        inp_recent.recent_place_grace_ms = 300;
        assert_eq!(check_phase_3d_detailed(&p, &inp_recent).0, Phase3dOutcome::Clean);

        // 3. 1.14+ crouch pose (`1.5` height) walking under a 1.5-tall ceiling (slab at y=65.5..66.0)
        let mut cworld = TestWorld::new();
        cworld.flat_floor(63, 4, BlockState::new(block::STONE, 0));
        cworld.set(0, 65, 0, BlockState::new(block::STONE_SLAB, 8)); // top half slab [65.5..66.0]
        cworld.set(0, 65, 1, BlockState::new(block::STONE_SLAB, 8));
        let cprev = Location::new(0.5, 64.0, 0.3, 0.0, 0.0, true);
        let cto = Location::new(0.5, 64.0, 0.6, 0.0, 0.0, true);
        let mut cp = make_player(cprev, 477);
        cp.sneaking = true;
        let ccache = LocalWorldCache::sample(
            &cworld,
            "world",
            Aabb::from_player_location(&cprev).expanded(2.0, 2.0, 2.0),
        );
        let mut cinp = PredictionInput::new(cprev, cto, true, 477, 1, 100, &ccache);
        cinp.pose_height = 1.5;
        assert_eq!(check_phase_3d_detailed(&cp, &cinp).0, Phase3dOutcome::Clean);

        // 4. Single-tick tunneling completely across a thin 0.125 glass pane (`dist > 0.55`)
        let mut gworld = TestWorld::new();
        gworld.flat_floor(63, 4, BlockState::new(block::STONE, 0));
        // Connected glass pane wall spanning Z at x=1 (`[1.4375..1.5625]`)
        gworld.set(1, 64, -1, BlockState::new(block::STONE, 0));
        gworld.set(1, 64, 0, BlockState::new(block::GLASS_PANE, 0));
        gworld.set(1, 64, 1, BlockState::new(block::STONE, 0));
        gworld.set(1, 65, -1, BlockState::new(block::STONE, 0));
        gworld.set(1, 65, 0, BlockState::new(block::GLASS_PANE, 0));
        gworld.set(1, 65, 1, BlockState::new(block::STONE, 0));
        let gprev = Location::new(1.05, 64.0, 0.5, -90.0, 0.0, true);
        let gto = Location::new(1.95, 64.0, 0.5, -90.0, 0.0, true);
        let gp = make_player(gprev, 107);
        let gcache = LocalWorldCache::sample(
            &gworld,
            "world",
            Aabb::from_player_location(&gprev).expanded(2.0, 2.0, 2.0),
        );
        let ginp = PredictionInput::new(gprev, gto, true, 107, 1, 100, &gcache);
        assert_eq!(check_phase_3d_detailed(&gp, &ginp).0, Phase3dOutcome::DeepPhase);
    }

    #[test]
    fn vanilla_ice_soulsand_levitation_slowfalling_and_sneak_edge_clamp_zero_fp() {
        // 1. Ice slipperiness
        let mut ice_world = TestWorld::new();
        ice_world.flat_floor(63, 16, BlockState::new(block::ICE, 0));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut ic = VanillaClient::new(start, 47);
        let mut ip = make_player(start, 47);
        for t in 1..=10u64 {
            let (p, to) = ic.step_tick(&ice_world, 1.0, 0.0, true, false, 0.0);
            ip.sprinting = true;
            let out = run_tick(&mut ip, &ice_world, p, to, true, t);
            assert!(out.findings.is_empty(), "ice tick {t} false-flagged: {:?}", out.findings);
            assert!(out.best_residual < 1e-6);
        }

        // 2. Soul Sand walking (top = 64.875)
        let mut ss_world = TestWorld::new();
        ss_world.flat_floor(63, 10, BlockState::new(block::STONE, 0));
        for z in 0..=8 {
            ss_world.set(0, 64, z, BlockState::new(block::SOUL_SAND, 0));
        }
        let sstart = Location::new(0.5, 64.875, 0.5, 0.0, 0.0, true);
        let mut sc = VanillaClient::new(sstart, 47);
        let mut sp = make_player(sstart, 47);
        for t in 1..=10u64 {
            let (p, to) = sc.step_tick(&ss_world, 1.0, 0.0, false, false, 0.0);
            let out = run_tick(&mut sp, &ss_world, p, to, true, t);
            assert!(out.findings.is_empty(), "soul sand tick {t} false-flagged: {:?}", out.findings);
            assert!(out.best_residual < 1e-6);
        }

        // 3. Sneak edge-clamp (walking to the edge of a 1-block bridge while sneaking)
        let mut bworld = TestWorld::new();
        bworld.set(0, 63, 0, BlockState::new(block::STONE, 0));
        let bstart = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut bc = VanillaClient::new(bstart, 47);
        bc.sneaking = true;
        let mut bp = make_player(bstart, 47);
        bp.sneaking = true;
        for t in 1..=12u64 {
            let (p, to) = bc.step_tick(&bworld, 1.0, 0.0, false, false, 0.0);
            let out = run_tick(&mut bp, &bworld, p, to, true, t);
            assert!(out.findings.is_empty(), "sneak edge-clamp tick {t} false-flagged: {:?}", out.findings);
            assert!(out.best_residual < 1e-6);
        }
        assert!(bc.loc.z < 1.35, "player should stay clamped on bridge edge, z={}", bc.loc.z);

        // 4. Slow Falling & Levitation
        let empty = TestWorld::new();
        let lstart = Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false);
        let mut lp = make_player(lstart, 393);
        lp.levitation_amplifier = 1;
        lp.pred_initialized = true;
        lp.pred_was_on_ground = false;
        let mut cur = lstart;
        let mut vy = 0.0_f64;
        for t in 1..=8u64 {
            let next = Location::new(cur.x, cur.y + vy, cur.z, 0.0, 0.0, false);
            let out = run_tick(&mut lp, &empty, cur, next, true, t);
            assert!(out.findings.is_empty(), "levitation tick {t} false-flagged: {:?}", out.findings);
            vy += (0.05 - vy) * 0.2;
            vy *= MC_GRAVITY_DRAG;
            cur = next;
        }

        let mut sfp = make_player(lstart, 393);
        sfp.slow_falling_amplifier = 1;
        sfp.pred_initialized = true;
        sfp.pred_was_on_ground = false;
        let mut sfcur = lstart;
        let mut sfvy = 0.0_f64;
        for t in 1..=8u64 {
            let next = Location::new(sfcur.x, sfcur.y + sfvy, sfcur.z, 0.0, 0.0, false);
            let out = run_tick(&mut sfp, &empty, sfcur, next, true, t);
            assert!(out.findings.is_empty(), "slow falling tick {t} false-flagged: {:?}", out.findings);
            sfvy = (sfvy - MC_SLOW_FALLING_GRAVITY) * MC_GRAVITY_DRAG;
            sfcur = next;
        }
    }

    #[test]
    fn non_tx_pending_kb_1rtt_and_1_9_trapdoor_ladder_and_legit_hit_slowdown() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 16, BlockState::new(block::STONE, 0));

        // 1. Non-tx pending KB: 2 ticks of pre-KB sprint-jump (1-RTT), then legit KB arrives -> 0 FP!
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);
        player.pending_knockbacks.push_back(PendingKnockback {
            vx: 0.40,
            vy: 0.40,
            vz: 0.0,
            expected_horiz: 0.40,
            sent_at_ms: 0,
            ticks_elapsed: 0,
            max_wait_ticks: 6,
            max_observed_dy: 0.0,
            max_observed_horiz_proj: 0.0,
            last_observed_tick: None,
            vy_blocked_by_ceiling: false,
            horiz_blocked_by_wall: false,
            observed_jump_reset: false,
            observed_hit_slowdown: false,
            is_explosion: false,
        });
        for t in 1..=2u64 {
            let (p, to) = client.step_tick(&world, 1.0, 0.0, true, t == 1, 0.0);
            player.sprinting = true;
            let out = run_tick(&mut player, &world, p, to, true, t);
            assert!(
                out.findings.is_empty(),
                "pre-KB 1-RTT tick {t} false-flagged: {:?}",
                out.findings
            );
        }
        client.vx = 0.40;
        client.vy = 0.40;
        client.vz = 0.0;
        let (p3, to3) = client.step_tick(&world, 0.0, 0.0, false, false, 0.0);
        let out3 = run_tick(&mut player, &world, p3, to3, true, 3);
        assert!(out3.findings.is_empty(), "legit non-tx KB arrival false-flagged: {:?}", out3.findings);
        assert_eq!(out3.matched_kb_idx, Some(0));

        // 2. Non-tx pending KB: 20% horizontal AntiKB detected immediately on vertical-confirmed tick.
        let air_prev = Location::new(0.5, 66.0, 0.5, 0.0, 0.0, false);
        let mut ap = make_player(air_prev, 47);
        ap.pred_initialized = true;
        ap.pred_was_on_ground = false;
        ap.pending_knockbacks.push_back(PendingKnockback {
            vx: 0.40,
            vy: 0.40,
            vz: 0.0,
            expected_horiz: 0.40,
            sent_at_ms: 0,
            ticks_elapsed: 0,
            max_wait_ticks: 10,
            max_observed_dy: 0.0,
            max_observed_horiz_proj: 0.0,
            last_observed_tick: None,
            vy_blocked_by_ceiling: false,
            horiz_blocked_by_wall: false,
            observed_jump_reset: false,
            observed_hit_slowdown: false,
            is_explosion: false,
        });
        let air_to = Location::new(air_prev.x + 0.32, air_prev.y + 0.40, air_prev.z, 0.0, 0.0, false);
        let aout = run_tick(&mut ap, &world, air_prev, air_to, true, 1);
        assert!(
            aout.findings.iter().any(|f| matches!(
                f,
                MovementViolationKind::Velocity {
                    subcheck: "HorizontalAntiKB",
                    ..
                }
            )),
            "expected immediate HorizontalAntiKB on non-tx pending KB, got {:?}",
            aout.findings
        );

        // 3. 1.9+ open trapdoor above ladder is climbable; 1.8.9 is not.
        let mut tworld = TestWorld::new();
        tworld.set(0, 64, 0, BlockState::new(block::LADDER, 2));
        tworld.set(0, 65, 0, BlockState::new(block::TRAPDOOR, 4)); // open trapdoor
        let tloc = Location::new(0.5, 65.1, 0.5, 0.0, 0.0, false);
        let tcache = LocalWorldCache::sample(
            &tworld,
            "world",
            Aabb::from_player_location(&tloc).expanded(2.0, 2.0, 2.0),
        );
        assert!(is_climbable_in_cache(&tcache, BlockPos::new(0, 65, 0), 107));
        assert!(!is_climbable_in_cache(&tcache, BlockPos::new(0, 65, 0), 47));

        // 4. Legit 0.6x attack slowdown while sprinting -> 0 KeepSprint FP.
        let hstart = Location::new(0.5, 64.0, -5.0, 0.0, 0.0, true);
        let mut hc = VanillaClient::new(hstart, 47);
        let mut hp = make_player(hstart, 47);
        for t in 1..=5u64 {
            let (p, to) = hc.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            hp.sprinting = true;
            assert!(run_tick(&mut hp, &world, p, to, true, t).findings.is_empty());
        }
        // Apply exact vanilla 0.6x attack slowdown on tick 6 and drop sprint.
        hc.vx *= 0.6;
        hc.vz *= 0.6;
        hp.last_attack_client_tick = 6;
        hp.pending_attack_slowdown = true;
        hp.was_sprinting_on_attack = true;
        hp.sprinting = true;
        let (p6, to6) = hc.step_tick(&world, 1.0, 0.0, false, false, 0.0);
        let out6 = run_tick(&mut hp, &world, p6, to6, true, 6);
        assert!(out6.findings.is_empty(), "legit 0.6x hit slowdown false-flagged: {:?}", out6.findings);
    }

    fn make_kb(vx: f64, vy: f64, vz: f64, is_explosion: bool, max_wait_ticks: u32) -> PendingKnockback {
        PendingKnockback {
            vx,
            vy,
            vz,
            expected_horiz: vx.hypot(vz),
            sent_at_ms: 100,
            ticks_elapsed: 0,
            max_wait_ticks,
            max_observed_dy: 0.0,
            max_observed_horiz_proj: 0.0,
            last_observed_tick: None,
            vy_blocked_by_ceiling: false,
            horiz_blocked_by_wall: false,
            observed_jump_reset: false,
            observed_hit_slowdown: false,
            is_explosion,
        }
    }

    #[test]
    fn confirmed_kbs_stacked_same_tick_explosions_and_superseded_cleanup_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 24, BlockState::new(block::STONE, 0));

        // 1. Two stacked same-tick additive explosions in `confirmed_kbs` (Double TNT / Fireball Jump).
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);
        for t in 1..=4u64 {
            let (p, to) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            player.sprinting = true;
            assert!(run_tick(&mut player, &world, p, to, true, t).findings.is_empty());
        }
        // Two explosions apply additively on the exact same client tick.
        client.vy += 0.75 + 0.75;
        client.vz += 0.40 + 0.40;
        player.confirmed_kbs.push_back(make_kb(0.0, 0.75, 0.40, true, 2));
        player.confirmed_kbs.push_back(make_kb(0.0, 0.75, 0.40, true, 2));

        let (p5, to5) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
        let out5 = run_tick(&mut player, &world, p5, to5, true, 5);
        assert!(
            out5.findings.is_empty(),
            "stacked same-tick confirmed explosions false-flagged: {:?}",
            out5.findings
        );
        assert_eq!(out5.matched_kb_idx, Some(0));
        assert!(
            player.confirmed_kbs.is_empty(),
            "both summed explosion KBs must be consumed, remaining={:?}",
            player.confirmed_kbs
        );
        // Post-launch airborne arc stays 0-FP.
        for t in 6..=12u64 {
            let (p, to) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            let out = run_tick(&mut player, &world, p, to, true, t);
            assert!(out.findings.is_empty(), "post-double-TNT tick {t} flagged: {:?}", out.findings);
        }

        // 2. Prefix sum (2 explosions fire on tick T, 3rd fires on tick T+1) removes only first 2.
        let mut c2 = VanillaClient::new(start, 767);
        let mut p2 = make_player(start, 767);
        let (p1, to1) = c2.step_tick(&world, 0.0, 0.0, false, false, 0.0);
        assert!(run_tick(&mut p2, &world, p1, to1, true, 1).findings.is_empty());
        c2.vy += 0.50 + 0.50;
        c2.vz += 0.30 + 0.30;
        p2.confirmed_kbs.push_back(make_kb(0.0, 0.50, 0.30, true, 2));
        p2.confirmed_kbs.push_back(make_kb(0.0, 0.50, 0.30, true, 2));
        p2.confirmed_kbs.push_back(make_kb(0.0, 0.45, 0.25, true, 2));
        let (p2a, to2a) = c2.step_tick(&world, 0.0, 0.0, false, false, 0.0);
        let out2a = run_tick(&mut p2, &world, p2a, to2a, true, 2);
        assert!(out2a.findings.is_empty(), "prefix 2-of-3 explosion flagged: {:?}", out2a.findings);
        assert_eq!(p2.confirmed_kbs.len(), 1, "3rd explosion must remain for tick T+1");
        c2.vy += 0.45;
        c2.vz += 0.25;
        let (p2b, to2b) = c2.step_tick(&world, 0.0, 0.0, false, false, 0.0);
        let out2b = run_tick(&mut p2, &world, p2b, to2b, true, 3);
        assert!(out2b.findings.is_empty(), "3rd explosion on tick T+1 flagged: {:?}", out2b.findings);
        assert!(p2.confirmed_kbs.is_empty());

        // 3. Superseded non-explosion `confirmed_kbs[0]` cleared when `confirmed_kbs[1]` matches.
        let mut c3 = VanillaClient::new(start, 47);
        let mut p3 = make_player(start, 47);
        p3.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
        p3.confirmed_kbs.push_back(make_kb(-0.35, 0.36, 0.20, false, 2));
        c3.vx = -0.35;
        c3.vy = 0.36;
        c3.vz = 0.20;
        let (p3a, to3a) = c3.step_tick(&world, 0.0, 0.0, false, false, 0.0);
        let out3a = run_tick(&mut p3, &world, p3a, to3a, true, 1);
        assert!(out3a.findings.is_empty(), "superseded KB match flagged: {:?}", out3a.findings);
        assert_eq!(out3a.matched_kb_idx, Some(1));
        assert!(
            p3.confirmed_kbs.is_empty(),
            "older superseded non-explosion KB must be cleared too"
        );

        // 4. Annihilated `confirmed_kbs[0]` (trapped against wall & ceiling) must NOT skip `confirmed_kbs[1]`.
        let mut box_world = TestWorld::new();
        box_world.flat_floor(63, 4, BlockState::new(block::STONE, 0));
        box_world.set(1, 64, 0, BlockState::new(block::STONE, 0));
        box_world.set(1, 65, 0, BlockState::new(block::STONE, 0));
        box_world.set(0, 66, 0, BlockState::new(block::STONE, 0));
        let trapped = Location::new(0.70, 64.0, 0.5, 0.0, 0.0, true);
        let mut p4 = make_player(trapped, 47);
        p4.pred_initialized = true;
        p4.pred_was_on_ground = true;
        // Entry 0: pushes +X/+Y directly into solid wall & ceiling (completely annihilated, max_wait=2).
        p4.confirmed_kbs.push_back(make_kb(0.40, 0.25, 0.0, false, 2));
        // Entry 1: pushes -Z into open air (must NOT be skipped when entry 0 is removed!).
        p4.confirmed_kbs.push_back(make_kb(0.0, 0.0, -0.40, false, 2));
        // Player ignores entry 1 across 2 ticks (`due_ticks` clamped to `[2, 4]`) -> entry 0 annihilated, entry 1 flags!
        let mut saw_entry1_vel = false;
        for t in 1..=2u64 {
            let out4 = run_tick(&mut p4, &box_world, trapped, trapped, true, t);
            if out4
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Velocity { .. }))
            {
                saw_entry1_vel = true;
            }
        }
        assert!(
            saw_entry1_vel,
            "expected entry 1 to be evaluated even when entry 0 is annihilated"
        );
        assert!(p4.confirmed_kbs.is_empty());
    }

    #[test]
    fn pending_attack_slowdown_fixes_pre_move_hit_and_flags_keepsprint() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 24, BlockState::new(block::STONE, 0));

        // 1. Vanilla pre-movement `UseEntity(Attack)` sets `pending_attack_slowdown = true` while
        //    `last_attack_client_tick = t - 1` -> `0.6x` slowdown produces 0.0 VL and consumes flag!
        let start = Location::new(0.5, 64.0, -8.0, 0.0, 0.0, true);
        let mut c_legit = VanillaClient::new(start, 47);
        let mut p_legit = make_player(start, 47);
        for t in 1..=6u64 {
            let (p, to) = c_legit.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            p_legit.sprinting = true;
            assert!(run_tick(&mut p_legit, &world, p, to, true, t).findings.is_empty());
        }
        p_legit.last_attack_client_tick = 6; // off-by-one relative to tick 7 (pre-movement attack!)
        p_legit.pending_attack_slowdown = true;
        p_legit.must_attack_slow = true;
        p_legit.sprinting = true;
        c_legit.vx *= 0.6;
        c_legit.vz *= 0.6;
        let (p7, to7) = c_legit.step_tick(&world, 1.0, 0.0, false, false, 0.0);
        let out7 = run_tick(&mut p_legit, &world, p7, to7, true, 7);
        assert!(
            out7.findings.is_empty(),
            "vanilla pre-move 0.6x hit slowdown false-flagged: {:?}",
            out7.findings
        );
        assert!(!p_legit.pending_attack_slowdown, "flag must be consumed after 1 movement tick");
        assert!(!p_legit.must_attack_slow, "must_attack_slow must be cleared after 1 movement tick");

        // 2. Live KeepSprint with pre-move `pending_attack_slowdown = true` (off-by-one tick) MUST flag!
        let mut c_ks = VanillaClient::new(start, 47);
        let mut p_ks = make_player(start, 47);
        for t in 1..=6u64 {
            let (p, to) = c_ks.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            p_ks.sprinting = true;
            assert!(run_tick(&mut p_ks, &world, p, to, true, t).findings.is_empty());
        }
        let mut saw_ks = false;
        for t in 7..=10u64 {
            p_ks.last_attack_client_tick = t - 1; // pre-movement attack tick off-by-one
            p_ks.pending_attack_slowdown = true;
            p_ks.was_sprinting_on_attack = true;
            p_ks.must_attack_slow = true;
            p_ks.sprinting = true;
            let (p, to) = c_ks.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            let out = run_tick(&mut p_ks, &world, p, to, true, t);
            assert!(!p_ks.pending_attack_slowdown);
            assert!(!p_ks.must_attack_slow);
            if out.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::Speed {
                        subcheck: "KeepSprint",
                        ..
                    }
                )
            }) {
                saw_ks = true;
                break;
            }
        }
        assert!(saw_ks, "expected KeepSprint via pending_attack_slowdown to flag");
    }

    #[test]
    fn main_supporting_block_ice_center_first_and_overhang_exit_zero_fp() {
        // 1. Center on OAK_STAIRS (`z = 0`), toe touching ICE (`z = 1`): must NOT prematurely apply 0.98 ice drag!
        let mut w1 = TestWorld::new();
        w1.set(0, 63, 0, BlockState::new(block::OAK_STAIRS, 4)); // upside-down stair top = 64.0
        w1.set(0, 63, 1, BlockState::new(block::ICE, 0));
        let loc_toe_ice = Location::new(0.5, 64.0, 0.85, 0.0, 0.0, true); // max_z = 1.15 touches ice, center 0.85 on stair
        let aabb = Aabb::from_player_location(&loc_toe_ice);
        let cache = LocalWorldCache::sample(&w1, "world", aabb.expanded(2.0, 2.0, 2.0));
        let surf = probe_surface(&cache, aabb, true, 779);
        assert!(!surf.on_ice, "toe touching ice while center is on stairs must not trigger on_ice");
        assert!(
            (surf.slip - 0.6 * MC_AIR_SLIP).abs() < 1e-6,
            "expected normal 0.546 drag, got {}",
            surf.slip
        );

        // 2. Stepping off an ICE block overhang onto air (`center_no_support` + `pred_was_on_ice`):
        //    preserves `0.98 * 0.91 = 0.8918` ice drag on overhang exit tick and airborne tick!
        let mut w2 = TestWorld::new();
        for z in 0..=3 {
            w2.set(0, 63, z, BlockState::new(block::ICE, 0));
        }
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 779);
        let mut player = make_player(start, 779);
        for t in 1..=7u64 {
            let (p, to) = client.step_tick(&w2, 1.0, 0.0, true, false, 0.0);
            player.sprinting = true;
            let out = run_tick(&mut player, &w2, p, to, true, t);
            assert!(out.findings.is_empty(), "ice sprint tick {t} flagged: {:?}", out.findings);
        }
        // Now simulate a Mojang 26.4.1 overhang exit tick right at the ice edge (`z = 4.3005`,
        // center over air `(0,63,4)` and corners cleared `4.0` while `pred_was_on_ice == true`):
        let edge_start = Location::new(0.5, 64.0, 4.3005, 0.0, 0.0, true);
        player.pred_initialized = true;
        player.pred_was_on_ground = true;
        player.pred_was_on_ice = true;
        player.pred_vx = 0.0;
        player.pred_vy = MC_GROUND_CARRIED_VY;
        player.pred_vz = 0.45;
        player.sprinting = true;
        let ice_slip = 0.98 * MC_AIR_SLIP;
        let ice_friction =
            (MC_BASE_MOVE_SPEED * MC_SPRINT_MULT) * (MC_GROUND_FRICTION_NUMERATOR / ice_slip.powi(3));
        let dz_exit = 0.45 + ice_friction * MC_INPUT_SCALE;
        let edge_exit = Location::new(0.5, 64.0 + MC_GROUND_CARRIED_VY, 4.3005 + dz_exit, 0.0, 0.0, false);
        let out_exit = run_tick(&mut player, &w2, edge_start, edge_exit, true, 8);
        assert!(
            out_exit.findings.is_empty(),
            "ice overhang exit tick false-flagged: {:?}",
            out_exit.findings
        );
        assert!(
            (out_exit.next_vz - dz_exit * ice_slip).abs() < 1e-4,
            "expected ice overhang carryover {:.4}, got {:.4}",
            dz_exit * ice_slip,
            out_exit.next_vz
        );
        // Next airborne tick carries exact `dz_exit * 0.8918 + 0.026 * 0.98` with 0 FP!
        let air_dz = dz_exit * ice_slip + MC_AIR_SPRINT_FRICTION * MC_INPUT_SCALE;
        let air_dy = (MC_GROUND_CARRIED_VY - MC_GRAVITY) * MC_GRAVITY_DRAG;
        let air_next = Location::new(0.5, edge_exit.y + air_dy, edge_exit.z + air_dz, 0.0, 0.0, false);
        let out_air = run_tick(&mut player, &w2, edge_exit, air_next, true, 9);
        assert!(
            out_air.findings.is_empty(),
            "post-ice-overhang airborne tick false-flagged: {:?}",
            out_air.findings
        );
    }

    #[test]
    fn edge_and_unclipped_bed_bounce_26_4_1_zero_fp() {
        // Bed at `(0, 64, 0)` (top = `64.5625`), stone floor at `y = 63`, AIR at `(0, 64, 1)`.
        // Player falls onto the EDGE of the bed at `z = 1.20` (center over AIR `(0, 64, 1)`, corner
        // `min_z = 0.90` on Bed `(0, 64, 0)`), matching real Mojang 26.4.1 clipped impact
        // (`pre_col_vy = -0.3902455`, `actual_dy = -0.3122738` -> sub-tick `t = 0.8002`,
        // exact 26.2+ 0.75x bounce `+0.2501387`).
        let mut world = TestWorld::new();
        world.flat_floor(63, 4, BlockState::new(block::STONE, 0));
        world.set(0, 64, 0, BlockState::new(block::BED, 0));

        let pre_land = Location::new(0.5, 64.5625 + 0.3122738, 1.20, 0.0, 0.0, false);
        let land = Location::new(0.5, 64.5625, 1.20, 0.0, 0.0, true);
        let mut player = make_player(pre_land, 779);
        player.pred_initialized = true;
        player.pred_was_on_ground = false;
        player.pred_vy = -0.3902455;

        // Tick 1: clipped landing onto bed edge (`actual_dy = -0.3122738`, `pre_col_vy = -0.3902455`).
        let out_land = run_tick(&mut player, &world, pre_land, land, true, 1);
        assert!(
            out_land.findings.is_empty(),
            "edge bed landing false-flagged: {:?}",
            out_land.findings
        );
        assert!(
            (player.last_pre_col_vy - (-0.3902455)).abs() < 1e-6,
            "expected unclipped last_pre_col_vy=-0.3902455, got {}",
            player.last_pre_col_vy
        );

        // Tick 2: exact Mojang 26.4.1 sub-tick 0.75x bed bounce `dy = +0.2501387` (`v_res < 1e-5`).
        let bounce_to = Location::new(0.5, 64.5625 + 0.2501387, 1.20, 0.0, 0.0, false);
        let out_bounce = run_tick(&mut player, &world, land, bounce_to, true, 2);
        assert!(
            out_bounce.findings.is_empty(),
            "edge + unclipped 26.4.1 bed bounce false-flagged: {:?}",
            out_bounce.findings
        );
        assert!(
            out_bounce.best_vert_residual < 1e-4,
            "expected near-zero vertical residual on 26.4.1 bed bounce, got {}",
            out_bounce.best_vert_residual
        );
        assert_eq!(player.last_pre_col_vy, 0.0, "last_pre_col_vy must reset after bounce");

        // Tick 3: airborne continuation after bounce stays 0-FP.
        let next_dy = (0.2501387 - MC_GRAVITY) * MC_GRAVITY_DRAG;
        let air_to = Location::new(0.5, bounce_to.y + next_dy, 1.20, 0.0, 0.0, false);
        let out_air = run_tick(&mut player, &world, bounce_to, air_to, true, 3);
        assert!(
            out_air.findings.is_empty(),
            "post-bed-bounce airborne tick false-flagged: {:?}",
            out_air.findings
        );
    }

    #[test]
    fn mojang_26_4_1_double_bed_bounce_and_slime_zero_fp_and_highjump_caught() {
        // 1. Exact replay of real Mojang 26.4.1 `[pvp 24..34]` double bed-bounce trajectory
        //    (Bed at `(0, 65, 0)`, top = `65.5625`, floor at `y = 64`):
        //    - `[pvp 25]` `dy = -0.2447037` -> `y = 65.6304835`, carried `pre_col_vy = -0.3182097`
        //    - `[pvp 26]` clipped bed landing `actual_dy = -0.0679835` -> exact 26.2+ bounce `+0.1669933`
        //    - `[pvp 27..31]` airborne parabola `+0.1670 -> +0.0853 -> +0.0051 -> -0.0734 -> -0.1503`
        //    - `[pvp 32]` second bed landing `actual_dy = -0.0337530`, `pre_col_vy = -0.2256817`
        //    - `[pvp 33]` second bounce `dy = +0.0957478` (observed `+0.0957`), then airborne `+0.0154328`
        let mut world = TestWorld::new();
        world.flat_floor(64, 4, BlockState::new(block::STONE, 0));
        world.set(0, 65, 0, BlockState::new(block::BED, 0));

        let start = Location::new(0.5, 65.8751872, 0.5, 0.0, 0.0, false);
        let mut player = make_player(start, 779);
        player.pred_initialized = true;
        player.pred_was_on_ground = false;
        player.pred_vy = -0.2447037395;

        let pvp_steps: &[(f64, bool)] = &[
            (65.6304834593, false), // [pvp 25] dy = -0.2447037
            (65.5625000000, true),  // [pvp 26] land #1 (pre_col_vy = -0.3182097, dy = -0.0679835)
            (65.7294933223, false), // [pvp 27] bounce #1 (dy = +0.1669933, live +0.1670)
            (65.8147467798, false), // [pvp 28] dy = +0.0852535
            (65.8198951672, false), // [pvp 29] dy = +0.0051484 (previously false-flagged Fly #1!)
            (65.7465404296, false), // [pvp 30] dy = -0.0733547 (previously false-flagged Fly #2!)
            (65.5962528477, false), // [pvp 31] dy = -0.1502876 (previously false-flagged Fly #3!)
            (65.5625000000, true),  // [pvp 32] land #2 (pre_col_vy = -0.2256817, dy = -0.0337528)
            (65.6582477732, false), // [pvp 33] bounce #2 (dy = +0.0957478, live +0.0957, prev Fly #4!)
            (65.6736805912, false), // [pvp 34] dy = +0.0154328
        ];
        let mut prev = start;
        for (idx, &(y, og)) in pvp_steps.iter().enumerate() {
            let to = Location::new(0.5, y, 0.5, 0.0, 0.0, og);
            let out = run_tick(&mut player, &world, prev, to, true, (idx + 1) as u64);
            player.velocity = (0.0, to.y - prev.y, 0.0);
            assert!(
                out.findings.is_empty(),
                "26.4.1 double bed-bounce step {} (y={y:.4}, dy={:+.4}) false-flagged: {:?}",
                idx + 25,
                to.y - prev.y,
                out.findings
            );
            assert!(
                out.best_vert_residual < 1e-4,
                "26.4.1 double bed-bounce step {} vert residual too large: {}",
                idx + 25,
                out.best_vert_residual
            );
            prev = to;
        }

        // 2. Real Mojang 26.4.1 multi-bounce Slime drop (`h = 2.00` onto Slime at `(0, 65, 0)`,
        //    top = `66.0`) verifying exact 26.2+ 1.0x sub-tick restitution across 3 bounces.
        let mut slime_world = TestWorld::new();
        slime_world.flat_floor(64, 4, BlockState::new(block::STONE, 0));
        slime_world.set(0, 65, 0, BlockState::new(block::SLIME_BLOCK, 0));
        let s_start = Location::new(0.5, 68.0, 0.5, 0.0, 0.0, false);
        let mut s_player = make_player(s_start, 779);
        s_player.pred_initialized = true;
        s_player.pred_was_on_ground = false;
        s_player.pred_vy = -0.0784000015;
        let slime_ys: &[(f64, bool)] = &[
            (67.9215999985, false),
            (67.7663679940, false),
            (67.5358406250, false),
            (67.2315237976, false),
            (66.8548932993, false),
            (66.4073954024, false),
            (66.0000000000, true),  // land #1
            (66.4810355546, false), // bounce #1 (+0.4810355546)
            (66.8740504057, false),
            (67.1808049658, false),
            (67.4030244390, false),
            (67.5423995254, false),
            (67.6005871113, false),
            (67.5792109450, false),
            (67.4798623001, false),
            (67.3041006247, false),
            (67.0534541779, false),
            (66.7294206537, false),
            (66.3334677924, false),
            (66.0000000000, true),  // land #2
            (66.4274182952, false), // bounce #2 (+0.4274182952)
        ];
        let mut s_prev = s_start;
        for (idx, &(y, og)) in slime_ys.iter().enumerate() {
            let to = Location::new(0.5, y, 0.5, 0.0, 0.0, og);
            let out = run_tick(&mut s_player, &slime_world, s_prev, to, true, (idx + 1) as u64);
            s_player.velocity = (0.0, to.y - s_prev.y, 0.0);
            assert!(
                out.findings.is_empty(),
                "26.4.1 slime bounce tick {} (y={y:.6}, dy={:+.6}) false-flagged: {:?}",
                idx + 1,
                to.y - s_prev.y,
                out.findings
            );
            assert!(
                out.best_vert_residual < 1e-4,
                "26.4.1 slime bounce tick {} vert residual too large: {}",
                idx + 1,
                out.best_vert_residual
            );
            s_prev = to;
        }

        // 3. Anti-bypass: fake bed-bounce HighJump (`+0.60` when real 26.4.1 bounce is `+0.1670`)
        //    MUST STILL flag `Fly` immediately!
        let pre_cheat = Location::new(0.5, 65.6304834593, 0.5, 0.0, 0.0, false);
        let land_cheat = Location::new(0.5, 65.5625, 0.5, 0.0, 0.0, true);
        let mut cheater = make_player(pre_cheat, 779);
        cheater.pred_initialized = true;
        cheater.pred_was_on_ground = false;
        cheater.pred_vy = -0.3182096709;
        let out_c1 = run_tick(&mut cheater, &world, pre_cheat, land_cheat, true, 1);
        assert!(out_c1.findings.is_empty());
        cheater.velocity = (0.0, land_cheat.y - pre_cheat.y, 0.0);
        let fake_highjump = Location::new(0.5, 65.5625 + 0.60, 0.5, 0.0, 0.0, false);
        let out_c2 = run_tick(&mut cheater, &world, land_cheat, fake_highjump, true, 2);
        assert!(
            out_c2
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Fly { .. })),
            "expected Fly flag on fake +0.60 bed high-jump, got {:?}",
            out_c2.findings
        );
    }

    #[test]
    fn entity_push_hint_absorbs_1_9_horizontal_push_without_weakening_fly() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 24, BlockState::new(block::STONE, 0));

        // 1. 1.9+ (`proto 779`) sprint past NPC with +0.042 push (`dh = 0.323`) -> 0 Speed FP,
        //    AND next tick after leaving NPC carries smoothly with 0 FP!
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 779);
        let mut player = make_player(start, 779);
        for t in 1..=8u64 {
            let (p, to) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            player.sprinting = true;
            assert!(run_tick(&mut player, &world, p, to, true, t).findings.is_empty());
        }
        // Tick 9: NPC pushes player +0.042 along +Z (`0.2806 + 0.042 = 0.3226`).
        player.entity_push_hint_ticks = 1;
        client.vz += 0.042;
        let (p9, to9) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
        let out9 = run_tick(&mut player, &world, p9, to9, true, 9);
        assert!(
            out9.findings.is_empty(),
            "1.9+ entity push tick false-flagged: {:?}",
            out9.findings
        );
        assert_eq!(player.entity_push_hint_ticks, 0);

        // Tick 10: left NPC (`entity_push_hint_ticks == 0`), client carries pushed momentum smoothly -> 0 FP!
        let (p10, to10) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
        let out10 = run_tick(&mut player, &world, p10, to10, true, 10);
        assert!(
            out10.findings.is_empty(),
            "post-entity-push carryover tick false-flagged: {:?}",
            out10.findings
        );

        // 2. Vertical Fly during `entity_push_hint_ticks > 0` MUST STILL FLAG Fly!
        let air_start = Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false);
        let mut fp = make_player(air_start, 779);
        fp.pred_initialized = true;
        fp.pred_was_on_ground = false;
        fp.entity_push_hint_ticks = 5;
        let fly_to = Location::new(0.5, 70.30, 0.5, 0.0, 0.0, false);
        let out_fly = run_tick(&mut fp, &world, air_start, fly_to, true, 1);
        assert!(
            out_fly
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Fly { .. })),
            "vertical Fly must still flag during entity_push_hint_ticks, got {:?}",
            out_fly.findings
        );

        // 3. 1.8.9 (`protocol 47 < 107`) has no entity-entity push, so hint must NOT suppress Speed!
        let mut c18 = VanillaClient::new(start, 47);
        let mut p18 = make_player(start, 47);
        for t in 1..=8u64 {
            let (p, to) = c18.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            p18.sprinting = true;
            assert!(run_tick(&mut p18, &world, p, to, true, t).findings.is_empty());
        }
        let mut cur18 = c18.loc;
        let mut flagged_18 = false;
        for t in 9..=13u64 {
            p18.entity_push_hint_ticks = 2;
            let next18 = Location::new(cur18.x, cur18.y, cur18.z + 0.33, 0.0, 0.0, true);
            let out18 = run_tick(&mut p18, &world, cur18, next18, true, t);
            if out18
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Speed { .. }))
            {
                flagged_18 = true;
                break;
            }
            cur18 = next18;
        }
        assert!(flagged_18, "1.8.9 must not receive 1.9+ entity push horizontal slack");
    }

    #[test]
    fn nofall_every_3rd_tick_tff_flags_while_1_tick_void_spleef_zero_fp() {
        let empty = TestWorld::new();

        // 1. 1-tick descending void spleef (`T`, then honest `F, F, F, ...`) -> 0 NoFall FP!
        let mut sp = make_player(Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false), 47);
        sp.pred_initialized = true;
        sp.pred_was_on_ground = false;
        sp.pred_vy = -0.0784;
        let mut cur = Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false);
        let mut vy = -0.0784;
        for t in 1..=6u64 {
            let next = Location::new(cur.x, cur.y + vy, cur.z, 0.0, 0.0, t == 1);
            let out = run_tick(&mut sp, &empty, cur, next, true, t);
            assert!(
                out.findings
                    .iter()
                    .all(|f| !matches!(f, MovementViolationKind::NoFall { .. })),
                "1-tick descending spleef tick {t} false-flagged NoFall: {:?}",
                out.findings
            );
            vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            cur = next;
        }

        // 2. Every-3rd-tick mid-air NoFall (`T, F, F, T`) while falling -> flags on tick 4!
        let mut cp = make_player(Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false), 47);
        cp.pred_initialized = true;
        cp.pred_was_on_ground = false;
        cp.pred_vy = -0.0784;
        let mut ccur = Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false);
        let mut cvy = -0.0784;
        let mut flagged_tick = None;
        for t in 1..=6u64 {
            let spoof_ground = (t - 1) % 3 == 0; // T, F, F, T, F, F
            let next = Location::new(ccur.x, ccur.y + cvy, ccur.z, 0.0, 0.0, spoof_ground);
            let out = run_tick(&mut cp, &empty, ccur, next, true, t);
            if out.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::NoFall {
                        subcheck: "GroundSpoofAir",
                        ..
                    }
                )
            }) {
                flagged_tick = Some(t);
                break;
            }
            cvy = (cvy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            ccur = next;
        }
        assert_eq!(
            flagged_tick,
            Some(4),
            "expected every-3rd-tick mid-air NoFall (T,F,F,T) to flag on tick 4"
        );
    }

    #[test]
    fn detects_6_percent_flat_sprint_while_exact_vanilla_sprint_stays_zero() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 30, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0, -20.0, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);

        // 15 ticks of exact vanilla flat sprint (`~0.2806 b/t`): buffer stays 0.000, 0 VL.
        for t in 1..=15u64 {
            let (p, to) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            player.sprinting = true;
            let out = run_tick(&mut player, &world, p, to, true, t);
            assert!(out.findings.is_empty(), "vanilla sprint tick {t} flagged: {:?}", out.findings);
        }
        assert_eq!(player.pred_offset_buffer, 0.0);

        // Now move at `+6%` flat sprint (`0.298 b/t`): must flag Speed within ~6–8 ticks!
        let mut cur = client.loc;
        let mut flagged_tick = None;
        for t in 16..=25u64 {
            let next = Location::new(cur.x, cur.y, cur.z + 0.298, 0.0, 0.0, true);
            let out = run_tick(&mut player, &world, cur, next, true, t);
            if out
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Speed { .. }))
            {
                flagged_tick = Some(t - 15);
                break;
            }
            cur = next;
        }
        assert!(
            flagged_tick.is_some_and(|dt| dt <= 8),
            "expected +6% flat sprint (0.298 b/t) to flag within 8 ticks, got {flagged_tick:?}"
        );
    }

    #[test]
    fn detects_ground_80_percent_antikb_and_non_sprinting_fake_jump_reset() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 12, BlockState::new(block::STONE, 0));

        // 1. Ground 80% horizontal AntiKB (`was_on_ground = true`, KB `vx = 0.40, vy = 0.40`,
        //    takes `dx = 0.32, dy = 0.40`): analog fallback skipped on KB base -> flags immediately!
        let gstart = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut gp = make_player(gstart, 47);
        gp.pred_initialized = true;
        gp.pred_was_on_ground = true;
        gp.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
        let gto = Location::new(gstart.x + 0.32, gstart.y + 0.40, gstart.z, 0.0, 0.0, false);
        let gout = run_tick(&mut gp, &world, gstart, gto, true, 1);
        assert!(
            gout.findings.iter().any(|f| matches!(
                f,
                MovementViolationKind::Velocity {
                    subcheck: "HorizontalAntiKB",
                    ..
                }
            )),
            "expected ground 80% horizontal AntiKB to flag HorizontalAntiKB, got {:?}",
            gout.findings
        );

        // 2. Non-sprinting fake jump-reset (`2.5d`): `sprinting = false`, faces -X (yaw=90) opposing
        //    +X KB (0.40), jumps dy=0.42, claims 82% reduction (`dx = 0.0726`) without sprinting -> FLAGS!
        let fstart = Location::new(0.5, 64.0, 0.5, 90.0, 0.0, true);
        let mut fp = make_player(fstart, 47);
        fp.pred_initialized = true;
        fp.pred_was_on_ground = true;
        fp.sprinting = false; // NOT sprinting!
        fp.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
        let fto = Location::new(fstart.x + 0.0726, fstart.y + 0.42, fstart.z, 90.0, 0.0, false);
        let fout1 = run_tick(&mut fp, &world, fstart, fto, true, 1);
        let fout2 = run_tick(
            &mut fp,
            &world,
            fto,
            Location::new(fto.x, fto.y + 0.3332, fto.z, 90.0, 0.0, false),
            true,
            2,
        );
        assert!(
            fout1
                .findings
                .iter()
                .chain(fout2.findings.iter())
                .any(|f| matches!(f, MovementViolationKind::Velocity { .. })),
            "expected non-sprinting fake jump-reset (82% AntiKB) to flag Velocity, got {:?} {:?}",
            fout1.findings,
            fout2.findings
        );
    }

    #[test]
    fn ctrl_togglesprint_melee_hit_ground_and_sprint_jump_and_lagged_air_and_1215_diag_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 30, BlockState::new(block::STONE, 0));

        // 1. Ctrl/ToggleSprint melee hit on ground (in combat, `!allow_analog_fallback`):
        //    vanilla runs `vx *= 0.6; vz *= 0.6; setSprinting(false)` in `clickMouse()`, then
        //    `onLivingUpdate()` immediately re-sets `sprinting = true` on the same tick!
        let start = Location::new(0.5, 64.0, -10.0, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        let mut player = make_player(start, 47);
        for t in 1..=6u64 {
            let (p, to) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            player.sprinting = true;
            player.client_tick_counter = t;
            assert!(run_tick(&mut player, &world, p, to, true, t).findings.is_empty());
        }
        // Tick 7: Ctrl/ToggleSprint hit on ground (`0.6x` carried vel + `sprint = true` accel).
        client.vx *= 0.6;
        client.vz *= 0.6;
        player.last_attack_client_tick = 7;
        player.last_attack_ms = 350;
        player.pending_attack_slowdown = true;
        player.was_sprinting_on_attack = true;
        player.sprinting = true;
        player.client_tick_counter = 7;
        let (p7, to7) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
        let out7 = run_tick(&mut player, &world, p7, to7, true, 7);
        assert!(
            out7.findings.is_empty(),
            "Ctrl/ToggleSprint ground melee hit false-flagged: {:?}",
            out7.findings
        );
        assert!(out7.best_residual < 1e-6, "residual={}", out7.best_residual);

        // Tick 8: Ctrl/ToggleSprint sprint-jump hit (`0.6x` + `+0.2` sprint-jump + `+0.42` jump).
        client.vx *= 0.6;
        client.vz *= 0.6;
        player.last_attack_client_tick = 8;
        player.last_attack_ms = 400;
        player.pending_attack_slowdown = true;
        player.was_sprinting_on_attack = true;
        player.sprinting = true;
        player.client_tick_counter = 8;
        let (p8, to8) = client.step_tick(&world, 1.0, 0.0, true, true, 0.0);
        let out8 = run_tick(&mut player, &world, p8, to8, true, 8);
        assert!(
            out8.findings.is_empty(),
            "Ctrl/ToggleSprint sprint-jump melee hit false-flagged: {:?}",
            out8.findings
        );
        assert!(out8.best_residual < 1e-6, "residual={}", out8.best_residual);

        // Tick 9: Lagged `jumpMovementFactor` on `1.8.9` (`protocol 47 < 761`): airborne after
        // sprinting (`pred_prev_sprinting == true`), releases W and strafes A (`forward=0, strafe=1`)
        // while vanilla STILL uses `0.026` (`MC_AIR_SPRINT_FRICTION`) before updating after heading!
        let prev9 = client.loc;
        let air_vx = client.vx + MC_AIR_SPRINT_FRICTION * MC_INPUT_SCALE;
        let air_vz = client.vz;
        let to9 = Location::new(
            prev9.x + air_vx,
            prev9.y + client.vy,
            prev9.z + air_vz,
            0.0,
            0.0,
            false,
        );
        player.sprinting = false;
        player.client_tick_counter = 9;
        let out9 = run_tick(&mut player, &world, prev9, to9, true, 9);
        assert!(
            out9.findings.is_empty(),
            "1.8.9 lagged jumpMovementFactor (0.026) false-flagged: {:?}",
            out9.findings
        );
        assert!(out9.best_residual < 1e-6, "residual={}", out9.best_residual);

        // 2. Same-tick double-attack (`0.36x` = `0.6 * 0.6`) on `protocol 47` with Knockback I enchant.
        let mut c2 = VanillaClient::new(start, 47);
        let mut p2 = make_player(start, 47);
        for t in 1..=5u64 {
            let (p, to) = c2.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            p2.sprinting = true;
            assert!(run_tick(&mut p2, &world, p, to, true, t).findings.is_empty());
        }
        c2.vx *= 0.36;
        c2.vz *= 0.36;
        p2.last_attack_client_tick = 6;
        p2.last_attack_ms = 300;
        p2.pending_attack_slowdown = true;
        p2.was_sprinting_on_attack = true;
        p2.same_tick_attack_count = 2;
        p2.attack_kb_enchant_level = 1;
        p2.sprinting = true;
        let (p2_6, to2_6) = c2.step_tick(&world, 1.0, 0.0, true, false, 0.0);
        let out2_6 = run_tick(&mut p2, &world, p2_6, to2_6, true, 6);
        assert!(
            out2_6.findings.is_empty(),
            "same-tick 0.36x Knockback-I double-hit false-flagged: {:?}",
            out2_6.findings
        );
        assert!(out2_6.best_residual < 1e-6);
        assert_eq!(
            p2.attack_kb_enchant_level, 0,
            "attack_kb_enchant_level must clear at end of prediction tick"
        );

        // 3. Protocol `770` (`1.21.5`) normalized diagonal sneak (`0.98 * 0.3 / SQRT_2`) in combat.
        let mut p770 = make_player(start, 770);
        p770.pred_initialized = true;
        p770.pred_was_on_ground = true;
        p770.pred_vy = MC_GROUND_CARRIED_VY;
        p770.sneaking = true;
        p770.last_attack_ms = 100; // in_combat -> analog fallback disabled
        let ground_fric = MC_BASE_MOVE_SPEED
            * (MC_GROUND_FRICTION_NUMERATOR / (0.6_f64 * MC_AIR_SLIP).powi(3));
        let d_comp = MC_INPUT_SCALE * MC_SNEAK_SCALE * std::f64::consts::FRAC_1_SQRT_2 * ground_fric;
        let mut cur = start;
        let mut vx = 0.0_f64;
        let mut vz = 0.0_f64;
        for t in 1..=6u64 {
            vx += d_comp;
            vz += d_comp;
            let next = Location::new(cur.x + vx, cur.y, cur.z + vz, 0.0, 0.0, true);
            let out = run_tick(&mut p770, &world, cur, next, true, t);
            assert!(
                out.findings.is_empty(),
                "1.21.5 normalized diagonal sneak tick {t} false-flagged: {:?}",
                out.findings
            );
            assert!(out.best_residual < 1e-5, "residual={}", out.best_residual);
            vx *= 0.6 * MC_AIR_SLIP;
            vz *= 0.6 * MC_AIR_SLIP;
            cur = next;
        }
    }

    #[test]
    fn water_1_13_sinking_sprint_swim_and_shallow_flowing_jump_zero_fp() {
        // Deep water pool `y = 62..=69`
        let mut pool = TestWorld::new();
        for x in -2..=2 {
            for z in -2..=12 {
                pool.set(x, 61, z, BlockState::new(block::STONE, 0));
                for y in 62..=69 {
                    pool.set(x, y, z, BlockState::new(block::WATER, 0));
                }
            }
        }

        // 1. `1.13+` (`protocol 767`) non-sprinting water sinking at exact `-0.005` (`0.08/16`) gravity.
        let mut cur = Location::new(0.5, 67.0, 0.5, 0.0, 0.0, false);
        let mut p_sink = make_player(cur, 767);
        p_sink.pred_initialized = true;
        p_sink.pred_was_on_ground = false;
        p_sink.pred_vy = 0.0;
        let mut vy = 0.0_f64;
        for t in 1..=15u64 {
            if vy.abs() < MC_ZERO_CLAMP_1_9 {
                vy = 0.0;
            }
            let next = Location::new(cur.x, cur.y + vy, cur.z, 0.0, 0.0, false);
            let out = run_tick(&mut p_sink, &pool, cur, next, true, t);
            assert!(
                out.findings.is_empty(),
                "1.13+ water sinking (-0.005) tick {t} false-flagged: {:?}",
                out.findings
            );
            assert!(out.best_residual < 1e-5, "tick {t} residual={}", out.best_residual);
            let dragged = vy * 0.8;
            vy = if vy <= 0.0 && (dragged - 0.005).abs() >= 0.003 && (dragged - 0.005).abs() < 0.003 {
                -0.003
            } else {
                dragged - 0.005
            };
            cur = next;
        }

        // 2. `1.13+` (`protocol 767`) underwater sprint-swimming (`gravity = 0.0`, `h_drag = 0.9`,
        //    look-pitch vertical thrust `vy += (-sin(pitch) - vy) * 0.06` at `pitch = -30°`).
        let pitch_deg: f32 = -30.0;
        let look_y = -f64::from(pitch_deg).to_radians().sin(); // +0.5
        let mut scur = Location::new(0.5, 64.0, 0.5, 0.0, pitch_deg, false);
        let mut p_swim = make_player(scur, 767);
        p_swim.pred_initialized = true;
        p_swim.pred_was_on_ground = false;
        p_swim.sprinting = true;
        let mut svy = 0.0_f64;
        let mut svz = 0.0_f64;
        for t in 1..=12u64 {
            if svy.abs() < MC_ZERO_CLAMP_1_9 {
                svy = 0.0;
            }
            if svz.abs() < MC_ZERO_CLAMP_1_9 {
                svz = 0.0;
            }
            svy += (look_y - svy) * 0.06;
            svz += 0.02 * MC_INPUT_SCALE;
            let next = Location::new(scur.x, scur.y + svy, scur.z + svz, 0.0, pitch_deg, false);
            let out = run_tick(&mut p_swim, &pool, scur, next, true, t);
            assert!(
                out.findings.is_empty(),
                "1.13+ sprint-swim tick {t} false-flagged: {:?}",
                out.findings
            );
            assert!(out.best_residual < 1e-5, "tick {t} residual={}", out.best_residual);
            svy *= 0.8; // vertical gravity = 0.0 when sprint-swimming!
            svz *= 0.9; // horizontal water drag = 0.9 when sprint-swimming!
            scur = next;
        }

        // 3. Grounded shallow flowing water (`level = 6`, surface `2/9 = 0.222 <= 0.4`) full `+0.42` land jump:
        //    both `1.13+` (`protocol 767`) AND `1.8.9` (`protocol 47`) -> ZERO Fly/Speed FP!
        let mut shallow = TestWorld::new();
        shallow.flat_floor(63, 4, BlockState::new(block::STONE, 0));
        shallow.set(0, 64, 0, BlockState::new(block::FLOWING_WATER, 6));
        for proto in [47, 767] {
            let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
            let mut p = make_player(start, proto);
            p.pred_initialized = true;
            p.pred_was_on_ground = true;
            let jumped = Location::new(0.5, 64.42, 0.5, 0.0, 0.0, false);
            let out = run_tick(&mut p, &shallow, start, jumped, true, 1);
            assert!(
                out.findings.is_empty(),
                "proto {proto} shallow flowing water (+0.42) jump false-flagged: {:?}",
                out.findings
            );
            assert!(out.best_residual < 1e-5, "proto {proto} residual={}", out.best_residual);
        }
    }

    #[test]
    fn wall_fall_flush_against_vertical_wall_zero_nofall_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(60, 4, BlockState::new(block::STONE, 0));
        // Solid vertical stone wall at `x = 1`, `y = 61..=70`.
        for y in 61..=70 {
            world.set(1, y, 0, BlockState::new(block::STONE, 0));
        }

        // Player falls straight down flush against the wall (`x = 0.70`, so `max_x = 1.0000`)
        // with fatal fall speed `prev_vy = -1.2`, passing exact wall block top seam `y = 66.0`
        // with `!client_ground`. Must NEVER trigger `NoFall (HardLandNoGround)`!
        let prev = Location::new(0.70, 67.20, 0.5, 0.0, 0.0, false);
        let to = Location::new(0.70, 66.00, 0.5, 0.0, 0.0, false);
        let mut p = make_player(prev, 47);
        p.pred_initialized = true;
        p.pred_was_on_ground = false;
        p.pred_vy = -1.20;

        let out = run_tick(&mut p, &world, prev, to, true, 1);
        assert!(
            out.findings
                .iter()
                .all(|f| !matches!(f, MovementViolationKind::NoFall { .. })),
            "flush wall-fall false-flagged NoFall: {:?}",
            out.findings
        );
        assert!(out.findings.is_empty(), "flush wall-fall flagged: {:?}", out.findings);
    }

    #[test]
    fn sneak_start_003_1_18_two_tick_sum_and_noslow_consumable_and_buffer_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 12, BlockState::new(block::STONE, 0));

        // 1. `1.9–1.18.1` (`protocol 757`) `< 0.03` sneak start from rest:
        //    Tick 1 (`0.0294 < 0.03`) is silently omitted; Tick 2 reports exact 2-tick sum `0.0748524`
        //    followed by Tick 3 (`0.054217`) -> ZERO Speed FP!
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut p = make_player(start, 757);
        p.sneaking = true;
        p.pred_initialized = true;
        p.pred_was_on_ground = true;
        p.prev_horiz_disp = 0.0;

        let t2_loc = Location::new(0.5, 64.0, 0.5 + 0.0748524, 0.0, 0.0, true);
        let out2 = run_tick(&mut p, &world, start, t2_loc, true, 1);
        assert!(
            out2.findings.is_empty(),
            "1.18.1 0.03 sneak start (0.07485) false-flagged: {:?}",
            out2.findings
        );
        assert!(out2.best_residual < 1e-4, "residual={}", out2.best_residual);

        // Tick 3 carries exact `0.024817 + 0.0294 = 0.054217` with 0 residual!
        let t3_loc = Location::new(0.5, 64.0, t2_loc.z + 0.054217, 0.0, 0.0, true);
        let out3 = run_tick(&mut p, &world, t2_loc, t3_loc, true, 2);
        assert!(
            out3.findings.is_empty(),
            "1.18.1 post-0.03 sneak tick 3 false-flagged: {:?}",
            out3.findings
        );
        assert!(out3.best_residual < 1e-4, "residual={}", out3.best_residual);

        // 2. `NoSlow` MUST NOT fire on tick 1 via `BLATANT_RESIDUAL_TRIGGER` (requires `noslow_buffer >= 3.0`),
        //    and MUST exempt consumable finish within `(32*50) - (rtt + 150)`.
        let mut np = make_player(start, 757);
        np.sprinting = true;
        np.using_item = true;
        np.using_item_since_ms = 1_000;
        np.last_using_item_is_consumable = true;
        np.ping_ms = 80;
        // At `now_ms = 1_500` (500ms into eating): tick 1 blatant 0.28 b/t buffers (`noslow_buffer = 1.0`), does NOT emit!
        let q = Aabb::from_player_location(&start).expanded(2.0, 2.0, 2.0);
        let cache = LocalWorldCache::sample(&world, "world", q);
        let to_fast = Location::new(0.5, 64.0, 0.78, 0.0, 0.0, true);
        let inp1 = PredictionInput::new(start, to_fast, true, 757, 10, 1_500, &cache);
        let out_ns1 = predict_movement_tick(&mut np, &inp1);
        assert!(
            out_ns1.findings.is_empty(),
            "NoSlow must not fire on tick 1 via blatant residual: {:?}",
            out_ns1.findings
        );
        assert_eq!(np.noslow_buffer, 1.0);

        // At `now_ms = 2_450` (1450ms >= 1600 - (80 + 150) = 1370ms): consumable finish exempted -> 0 FP!
        let mut cp = make_player(start, 757);
        cp.sprinting = true;
        cp.using_item = true;
        cp.using_item_since_ms = 1_000;
        cp.last_using_item_is_consumable = true;
        cp.ping_ms = 80;
        let mut c_cur = start;
        let mut c_cli = VanillaClient::new(start, 757);
        for t in 1..=5u64 {
            let (prev, nxt) = c_cli.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            let c_cache = LocalWorldCache::sample(
                &world,
                "world",
                Aabb::from_player_location(&prev).expanded(2.0, 2.0, 2.0),
            );
            let inp = PredictionInput::new(prev, nxt, true, 757, t, 2_450 + t * 50, &c_cache);
            let out = predict_movement_tick(&mut cp, &inp);
            assert!(
                out.findings.is_empty(),
                "consumable finish RTT window tick {t} false-flagged: {:?}",
                out.findings
            );
            c_cur = nxt;
        }
        let _ = c_cur;
    }

    #[test]
    fn split_step_legit_stair_and_surface_ladder_phase_and_ceiling_jump_reset_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 12, BlockState::new(block::STONE, 0));
        // Bottom slab at `(0, 64, 1)` (top = 64.5)
        world.set(0, 64, 1, BlockState::new(block::STONE_SLAB, 0));

        // 1. `SplitStep` followed by legitimate 0.5 stair/slab -> ZERO `Step` FP and clears `step_up_accum`!
        let start = Location::new(0.5, 64.0, 0.65, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        let mut p = make_player(start, 47);
        p.step_up_accum = 0.45;
        p.step_up_ticks = 5;
        let (prev, to) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
        assert!((to.y - 64.5).abs() < 1e-6, "expected 0.5 slab step-up, got {}", to.y);
        let out = run_tick(&mut p, &world, prev, to, true, 1);
        assert!(
            out.findings.is_empty(),
            "legitimate 0.5 slab step-up after stale step_up_accum false-flagged: {:?}",
            out.findings
        );
        assert_eq!(p.step_up_accum, 0.0, "clean step-up must clear step_up_accum");

        // 2. Slab on top of Ice inherits `0.98` slipperiness (`getVelocityAffectingPos`),
        //    and `1.15+` Soul Sand applies on jump-off tick (`65.295`), while `< 1.15` does NOT
        //    false-trigger when toe overhangs Soul Sand at `y = 65.0`.
        let mut surf_world = TestWorld::new();
        surf_world.set(0, 63, 0, BlockState::new(block::ICE, 0));
        surf_world.set(0, 64, 0, BlockState::new(block::STONE_SLAB, 0));
        let slab_ice_aabb = Aabb::from_player_location(&Location::new(0.5, 64.5, 0.5, 0.0, 0.0, true));
        let scache = LocalWorldCache::sample(&surf_world, "world", slab_ice_aabb.expanded(2.0, 2.0, 2.0));
        for proto in [47, 573, 770] {
            let sp = probe_surface(&scache, slab_ice_aabb, true, proto);
            assert!(sp.on_ice, "proto {proto}: bottom slab over ice must inherit on_ice");
            assert!(
                (sp.slip - 0.98 * MC_AIR_SLIP).abs() < 1e-6,
                "proto {proto}: expected 0.8918 slip, got {}",
                sp.slip
            );
        }

        let mut ss_world = TestWorld::new();
        ss_world.set(0, 64, 0, BlockState::new(block::SOUL_SAND, 0));
        ss_world.set(0, 64, 1, BlockState::new(block::STONE, 0));
        let overhang_aabb = Aabb::from_player_location(&Location::new(0.5, 65.0, 1.15, 0.0, 0.0, true));
        let sscache = LocalWorldCache::sample(&ss_world, "world", overhang_aabb.expanded(2.0, 2.0, 2.0));
        assert!(
            !probe_surface(&sscache, overhang_aabb, true, 47).on_soul_sand,
            "1.8.9 toe overhang at y=65.0 over soul sand at y=64 must not apply 0.4x"
        );
        let jump_off_aabb = Aabb::from_player_location(&Location::new(0.5, 65.295, 0.5, 0.0, 0.0, false));
        assert!(
            probe_surface(&sscache, jump_off_aabb, false, 767).on_soul_sand,
            "1.15+ jump-off tick from soul sand (y=65.295) must still apply getBlockSpeedFactor"
        );

        // 3. Ladder base ground jump (`+0.42` at base of ladder) -> ZERO Fly/LadderFastClimb FP!
        let mut lworld = TestWorld::new();
        lworld.flat_floor(63, 4, BlockState::new(block::STONE, 0));
        for y in 64..=68 {
            lworld.set(0, y, 0, BlockState::new(block::LADDER, 2));
            lworld.set(0, y, 1, BlockState::new(block::STONE, 0));
        }
        let lstart = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut lp = make_player(lstart, 47);
        lp.pred_initialized = true;
        lp.pred_was_on_ground = true;
        let ljump = Location::new(0.5, 64.42, 0.5, 0.0, 0.0, false);
        let lout = run_tick(&mut lp, &lworld, lstart, ljump, true, 1);
        assert!(
            lout.findings.is_empty(),
            "ladder base ground jump (+0.42) false-flagged: {:?}",
            lout.findings
        );

        // 4. Phase diagonal escape (`depth < prev_depth - 1e-4` while non-minimum axis grows) -> StillInside!
        let mut pworld = TestWorld::new();
        pworld.flat_floor(63, 4, BlockState::new(block::STONE, 0));
        pworld.set(1, 64, 0, BlockState::new(block::STONE, 0));
        pworld.set(1, 65, 0, BlockState::new(block::STONE, 0));
        let p_in = Location::new(0.85, 64.0, 0.10, 0.0, 0.0, true); // ox=0.13 (min), oz=0.38
        let p_esc = Location::new(0.78, 64.0, 0.25, 0.0, 0.0, true); // ox=0.06 (<0.13!), oz=0.53 (grew!)
        let p_chk = make_player(p_in, 47);
        let pcache = LocalWorldCache::sample(&pworld, "world", Aabb::from_player_location(&p_in).expanded(2.0, 2.0, 2.0));
        let pinp = PredictionInput::new(p_in, p_esc, true, 47, 1, 100, &pcache);
        assert_eq!(check_phase_3d_detailed(&p_chk, &pinp).0, Phase3dOutcome::StillInside);

        // 5. 2-block-ceiling jump-reset (`actual_dy = 0.20`, ceiling at `y = 66`) -> ZERO Velocity FP!
        let mut cworld = TestWorld::new();
        cworld.flat_floor(63, 6, BlockState::new(block::STONE, 0));
        for x in -2..=2 {
            cworld.set(x, 66, 0, BlockState::new(block::STONE, 0));
        }
        let cstart = Location::new(0.5, 64.0, 0.5, 90.0, 0.0, true);
        let mut cclient = VanillaClient::new(cstart, 47);
        let mut cp = make_player(cstart, 47);
        cp.sprinting = true;
        cclient.vx = 0.40;
        cclient.vy = 0.40;
        cclient.vz = 0.0;
        cp.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
        let (cp_prev, cp_to) = cclient.step_tick(&cworld, 1.0, 0.0, true, true, 90.0);
        assert!((cp_to.y - 64.20).abs() < 1e-6, "expected 2-block ceiling clip to dy=0.20, got {}", cp_to.y - 64.0);
        let cout = run_tick(&mut cp, &cworld, cp_prev, cp_to, true, 1);
        assert!(
            cout.findings.is_empty(),
            "2-block-ceiling jump-reset false-flagged Velocity: {:?}",
            cout.findings
        );
        assert_eq!(cout.matched_kb_idx, Some(0));
    }

    #[test]
    fn real_cheats_silent_strafe_keepsprint_fly_speed_still_flagged() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 30, BlockState::new(block::STONE, 0));

        // 1. Real `SilentStrafe` (moving straight `+Z` at sprint speed in combat while snapping
        //    `packet_yaw` to `22.5°` — a true off-WASD angle — and `SilentSprint` at `65°`) -> STILL FLAGGED!
        for &(snap_yaw, expected_subcheck) in &[(22.5_f32, "SilentStrafe"), (65.0_f32, "SilentSprint")] {
            let start = Location::new(0.5, 64.0, -15.0, 0.0, 0.0, true);
            let mut client = VanillaClient::new(start, 47);
            let mut player = make_player(start, 47);
            for t in 1..=6u64 {
                let (p, to) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
                player.sprinting = true;
                assert!(run_tick(&mut player, &world, p, to, true, t).findings.is_empty());
            }
            let mut flagged = false;
            for t in 7..=12u64 {
                player.last_attack_ms = t * 50; // active combat
                player.sprinting = true;
                let (p, mut to) = client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
                to.yaw = snap_yaw; // Silent-Aim without MoveFix!
                let out = run_tick(&mut player, &world, p, to, true, t);
                if out.findings.iter().any(|f| {
                    matches!(
                        f,
                        MovementViolationKind::KillAura { subcheck, .. } if *subcheck == expected_subcheck
                    )
                }) {
                    flagged = true;
                    break;
                }
            }
            assert!(
                flagged,
                "expected real {expected_subcheck} (snap_yaw={snap_yaw}°) to flag KillAura"
            );
        }

        // 1b. Pure magnitude mismatch at `packet_yaw == 0°` (0° angle diff) MUST NEVER flag `SilentStrafe`!
        let mstart = Location::new(0.5, 64.0, -15.0, 0.0, 0.0, true);
        let mut mclient = VanillaClient::new(mstart, 47);
        let mut mp = make_player(mstart, 47);
        for t in 1..=6u64 {
            let (p, to) = mclient.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            mp.sprinting = true;
            assert!(run_tick(&mut mp, &world, p, to, true, t).findings.is_empty());
        }
        let mut mcur = mclient.loc;
        for t in 7..=11u64 {
            mp.last_attack_ms = t * 50;
            mp.sprinting = true;
            // Pure speed/magnitude mismatch along exact 0° heading (no yaw desync!)
            let next = Location::new(mcur.x, mcur.y, mcur.z + 0.34, 0.0, 0.0, true);
            let out = run_tick(&mut mp, &world, mcur, next, true, t);
            assert!(
                out.findings
                    .iter()
                    .all(|f| !matches!(f, MovementViolationKind::KillAura { .. })),
                "pure magnitude mismatch must NEVER fire SilentStrafe: {:?}",
                out.findings
            );
            mcur = next;
        }

        // 2. Real `KeepSprint` (`was_sprinting_on_attack = true`, missing `0.6x` across 3 ticks) -> STILL FLAGGED!
        let kstart = Location::new(0.5, 64.0, -15.0, 0.0, 0.0, true);
        let mut kclient = VanillaClient::new(kstart, 47);
        let mut kp = make_player(kstart, 47);
        for t in 1..=6u64 {
            let (p, to) = kclient.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            kp.sprinting = true;
            assert!(run_tick(&mut kp, &world, p, to, true, t).findings.is_empty());
        }
        let mut saw_ks = false;
        for t in 7..=10u64 {
            kp.last_attack_client_tick = t;
            kp.was_sprinting_on_attack = true;
            kp.must_attack_slow = true;
            kp.sprinting = true;
            let (p, to) = kclient.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            let out = run_tick(&mut kp, &world, p, to, true, t);
            if out.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::Speed {
                        subcheck: "KeepSprint",
                        ..
                    }
                )
            }) {
                saw_ks = true;
                break;
            }
        }
        assert!(saw_ks, "real KeepSprint must still flag");

        // 3. Real `Fly` (mid-air ascent `+0.30/t`) -> STILL FLAGGED!
        let fstart = Location::new(0.5, 72.0, 0.5, 0.0, 0.0, false);
        let mut fp = make_player(fstart, 767);
        fp.pred_initialized = true;
        fp.pred_was_on_ground = false;
        let fout = run_tick(&mut fp, &world, fstart, Location::new(0.5, 72.30, 0.5, 0.0, 0.0, false), true, 1);
        assert!(
            fout.findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Fly { .. })),
            "real Fly must still flag: {:?}",
            fout.findings
        );

        // 4. Real `Speed` (`0.42 b/t` flat ground sprint) -> STILL FLAGGED!
        let sstart = Location::new(0.5, 64.0, -10.0, 0.0, 0.0, true);
        let mut sp = make_player(sstart, 767);
        sp.pred_initialized = true;
        sp.pred_was_on_ground = true;
        sp.sprinting = true;
        let mut scur = sstart;
        let mut saw_speed = false;
        for t in 1..=4u64 {
            let next = Location::new(scur.x, scur.y, scur.z + 0.42, 0.0, 0.0, true);
            let out = run_tick(&mut sp, &world, scur, next, true, t);
            if out
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Speed { .. }))
            {
                saw_speed = true;
                break;
            }
            scur = next;
        }
        assert!(saw_speed, "real Speed (0.42 b/t) must still flag");
    }

    #[test]
    fn ladder_020_climb_and_113_water_surface_zero_fp_while_waterfly_and_jesus_caught() {
        // 1. Ladder tick-0 `+0.20` climb matches cleanly without breaking `+0.42` ground jump or `LadderFastClimb`.
        let mut lworld = TestWorld::new();
        lworld.flat_floor(59, 4, BlockState::new(block::STONE, 0));
        for y in 60..=70 {
            lworld.set(0, y, 1, BlockState::new(block::STONE, 0));
            lworld.set(0, y, 0, BlockState::new(block::LADDER, 2));
        }
        let lstart = Location::new(0.5, 62.0, 0.5, 0.0, 0.0, false);
        let mut lp = make_player(lstart, 340);
        // On 1.9+, ladder thin collision box at z=[0.8125, 1.0] clamps player center z from 0.5 to 0.5125.
        let lnext = Location::new(0.5, 62.20, 0.5125, 0.0, 0.0, false);
        let lout = run_tick(&mut lp, &lworld, lstart, lnext, true, 1);
        assert!(lout.findings.is_empty(), "ladder tick-0 +0.20 climb FP: {:?}", lout.findings);
        assert!(lout.best_vert_residual < 1e-6, "vert_residual={}", lout.best_vert_residual);
        assert!(lout.best_residual < 1e-4, "residual={}", lout.best_residual);

        // 2. Open-pool `1.20.4` (`proto=765`) WaterFly (`+0.25/t`) at `y=4.5` above flat stone floor `y=3`
        //    must NOT get a phantom shoreline boost from the flat floor beneath feet -> STILL FLAGS Fly!
        let mut pool = TestWorld::new();
        pool.flat_floor(3, 6, BlockState::new(block::STONE, 0));
        for x in -1..=1 {
            for y in 4..=8 {
                for z in -1..=1 {
                    pool.set(x, y, z, BlockState::new(block::WATER, 0));
                }
            }
        }
        let mut wcur = Location::new(0.5, 4.5, 0.5, 0.0, 0.0, false);
        let mut wp = make_player(wcur, 765);
        wp.pred_initialized = true;
        wp.pred_was_on_ground = false;
        wp.pred_vy = 0.0;
        let mut saw_wf = false;
        for t in 1..=6u64 {
            let nxt = Location::new(0.5, wcur.y + 0.25, 0.5, 0.0, 0.0, false);
            let out = run_tick(&mut wp, &pool, wcur, nxt, true, t);
            if out.findings.iter().any(|f| matches!(f, MovementViolationKind::Fly { .. })) {
                saw_wf = true;
                break;
            }
            wcur = nxt;
        }
        assert!(saw_wf, "open-pool 1.20.4 WaterFly (+0.25/t) must flag Fly");

        // 3. `1.20.4` (`proto=765`) Jesus hovering at `y=9.0` (surface) AND sunk at `y=8.95` (`dy=0.0`)
        //    must STILL flag Fly!
        for start_y in [9.0_f64, 8.95_f64] {
            let mut jcur = Location::new(0.5, start_y, 0.5, 0.0, 0.0, false);
            let mut jp = make_player(jcur, 765);
            jp.pred_initialized = true;
            jp.pred_was_on_ground = false;
            let mut saw_jesus = false;
            for t in 1..=6u64 {
                let nxt = Location::new(jcur.x, start_y, jcur.z + 0.12, 0.0, 0.0, false);
                let out = run_tick(&mut jp, &pool, jcur, nxt, true, t);
                if out.findings.iter().any(|f| matches!(f, MovementViolationKind::Fly { .. })) {
                    saw_jesus = true;
                    break;
                }
                jcur = nxt;
            }
            assert!(saw_jesus, "1.20.4 Jesus at y={start_y} must flag Fly");
        }
    }

    #[test]
    fn optifine_fastmath_zero_fp_and_4_percent_micro_speed_detected() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 40, BlockState::new(block::STONE, 0));

        // 1. OptiFine FastMath 4096-entry LUT client: both normal off-cardinal yaw (37.123°)
        //    and large accumulated yaw (3_600_037.123°, where FastMath diverges significantly
        //    from Vanilla's 65536-bin LUT) achieve residual <= BASE_RESIDUAL_TOL (0.003) with 0 FP.
        let start = Location::new(0.5, 64.0, 0.5, 37.123, 0.0, true);
        let mut fm_client = VanillaClient::new(start, 47);
        fm_client.trig_mode = TrigMode::OptiFineFastMath;
        let mut fm_player = make_player(start, 47);
        for t in 1..=18u64 {
            let yaw = if t <= 10 { 37.123_f32 } else { 3_600_037.123_f32 };
            let jump = fm_client.loc.on_ground && (t == 3 || t == 12);
            let (prev, to) = fm_client.step_tick(&world, 1.0, 0.0, true, jump, yaw);
            fm_player.sprinting = true;
            let out = run_tick(&mut fm_player, &world, prev, to, true, t);
            assert!(
                out.findings.is_empty(),
                "OptiFine FastMath tick {t} (yaw={yaw}) false-flagged: {:?}",
                out.findings
            );
            assert!(
                out.best_residual <= BASE_RESIDUAL_TOL,
                "OptiFine FastMath tick {t} (yaw={yaw}) residual={} > BASE_RESIDUAL_TOL",
                out.best_residual
            );
        }

        // 1b. OptiFine FastMath Velocity jump-reset at large yaw also matches with 0 FP.
        let kb_start = Location::new(0.5, 64.0, 0.5, 3_600_090.0, 0.0, true);
        let mut kb_client = VanillaClient::new(kb_start, 47);
        kb_client.trig_mode = TrigMode::OptiFineFastMath;
        kb_client.vx = 0.40;
        kb_client.vy = 0.40;
        kb_client.vz = 0.0;
        let mut kb_player = make_player(kb_start, 47);
        kb_player.sprinting = true;
        kb_player.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
        let (kp, kto) = kb_client.step_tick(&world, 1.0, 0.0, true, true, 3_600_090.0);
        let kb_out = run_tick(&mut kb_player, &world, kp, kto, true, 1);
        assert!(
            kb_out.findings.is_empty(),
            "OptiFine FastMath KB jump-reset false-flagged Velocity: {:?}",
            kb_out.findings
        );
        assert_eq!(kb_out.matched_kb_idx, Some(0));

        // 2. +4% micro-Speed on flat ground sprint (~0.29184 b/t vs vanilla ~0.28062 b/t) MUST flag!
        let sp_start = Location::new(0.5, 64.0, -25.0, 0.0, 0.0, true);
        let mut sp_client = VanillaClient::new(sp_start, 47);
        let mut sp_player = make_player(sp_start, 47);
        for t in 1..=10u64 {
            let (p, to) = sp_client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            sp_player.sprinting = true;
            let out = run_tick(&mut sp_player, &world, p, to, true, t);
            assert!(out.findings.is_empty(), "vanilla warmup tick {t} flagged: {:?}", out.findings);
        }
        assert_eq!(sp_player.pred_offset_buffer, 0.0);
        let mut cur = sp_client.loc;
        let mut saw_micro_speed = false;
        for t in 11..=18u64 {
            // +4% faster than vanilla steady flat sprint (~0.280616 * 1.04 = 0.29184 b/t)
            let next = Location::new(cur.x, cur.y, cur.z + 0.29184, 0.0, 0.0, true);
            let out = run_tick(&mut sp_player, &world, cur, next, true, t);
            if out
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Speed { .. }))
            {
                saw_micro_speed = true;
                break;
            }
            cur = next;
        }
        assert!(saw_micro_speed, "expected +4% micro-Speed (0.29184 b/t) to flag Speed");
    }

    #[test]
    fn micro_antikb_92_and_95_percent_buffer_and_100_percent_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 16, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);

        // 1. 100% legit KB: 0 FP and exact match decays velocity_pred_buffer by -0.25.
        let mut legit = make_player(start, 47);
        legit.velocity_pred_buffer = 1.0;
        for hit in 1..=4u64 {
            legit.pred_initialized = true;
            legit.pred_was_on_ground = true;
            legit.pred_vx = 0.0;
            legit.pred_vy = MC_GROUND_CARRIED_VY;
            legit.pred_vz = 0.0;
            legit.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
            let to = Location::new(start.x + 0.40, start.y + 0.40, start.z, 0.0, 0.0, false);
            let out = run_tick(&mut legit, &world, start, to, true, hit);
            assert!(
                out.findings.is_empty(),
                "100% legit KB hit {hit} false-flagged: {:?}",
                out.findings
            );
            assert_eq!(out.matched_kb_idx, Some(0));
            assert!(legit.confirmed_kbs.is_empty());
        }
        assert_eq!(legit.velocity_pred_buffer, 0.0);

        // 2. 92% Micro-AntiKB: accumulates ~1.20/hit -> consumes cleanly on hits 1-2, flags on hit 3!
        let mut p92 = make_player(start, 47);
        let mut flag_hit_92 = None;
        for hit in 1..=4u64 {
            p92.pred_initialized = true;
            p92.pred_was_on_ground = true;
            p92.pred_vx = 0.0;
            p92.pred_vy = MC_GROUND_CARRIED_VY;
            p92.pred_vz = 0.0;
            p92.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
            let to = Location::new(start.x + 0.40 * 0.92, start.y + 0.40, start.z, 0.0, 0.0, false);
            let out = run_tick(&mut p92, &world, start, to, true, hit);
            assert!(p92.confirmed_kbs.is_empty(), "micro-AntiKB hit {hit} must consume KB cleanly");
            let is_micro = out.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::Velocity {
                        subcheck: "MicroAntiKB",
                        detail_en,
                        ..
                    } if detail_en.contains("MicroAntiKB")
                )
            });
            if is_micro {
                flag_hit_92 = Some(hit);
                break;
            }
            assert!(
                out.findings.is_empty(),
                "unexpected non-MicroAntiKB finding before threshold on hit {hit}: {:?}",
                out.findings
            );
        }
        assert_eq!(
            flag_hit_92,
            Some(3),
            "expected 92% Micro-AntiKB to flag MicroAntiKB on hit 3"
        );

        // 3. 95% Micro-AntiKB: accumulates ~0.75/hit -> consumes cleanly on hits 1-3, flags on hit 4!
        let mut p95 = make_player(start, 47);
        let mut flag_hit_95 = None;
        for hit in 1..=5u64 {
            p95.pred_initialized = true;
            p95.pred_was_on_ground = true;
            p95.pred_vx = 0.0;
            p95.pred_vy = MC_GROUND_CARRIED_VY;
            p95.pred_vz = 0.0;
            p95.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
            let to = Location::new(start.x + 0.40 * 0.95, start.y + 0.40, start.z, 0.0, 0.0, false);
            let out = run_tick(&mut p95, &world, start, to, true, hit);
            assert!(p95.confirmed_kbs.is_empty(), "micro-AntiKB hit {hit} must consume KB cleanly");
            let is_micro = out.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::Velocity {
                        subcheck: "MicroAntiKB",
                        ..
                    }
                )
            });
            if is_micro {
                flag_hit_95 = Some(hit);
                break;
            }
            assert!(
                out.findings.is_empty(),
                "unexpected finding before threshold on 95% hit {hit}: {:?}",
                out.findings
            );
        }
        assert_eq!(
            flag_hit_95,
            Some(4),
            "expected 95% Micro-AntiKB to flag MicroAntiKB on hit 4"
        );
    }

    #[test]
    fn double_attack_036x_requires_kb_enchant_and_no_free_06x_without_sprint() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 24, BlockState::new(block::STONE, 0));
        let air_start = Location::new(0.5, 66.0, 0.5, 0.0, 0.0, false);

        // 1. 0.36x double-attack WITHOUT Knockback enchant (`attack_kb_enchant_level == 0`) on KB
        //    MUST flag Velocity (no free 64% horizontal KB reduction!).
        let mut p_no_kb_ench = make_player(air_start, 47);
        p_no_kb_ench.pred_initialized = true;
        p_no_kb_ench.pred_was_on_ground = false;
        p_no_kb_ench.last_attack_client_tick = 1;
        p_no_kb_ench.last_attack_ms = 50;
        p_no_kb_ench.pending_attack_slowdown = true;
        p_no_kb_ench.was_sprinting_on_attack = true;
        p_no_kb_ench.same_tick_attack_count = 2;
        p_no_kb_ench.attack_kb_enchant_level = 0;
        p_no_kb_ench.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
        let to_036 = Location::new(air_start.x + 0.40 * 0.36, air_start.y + 0.40, air_start.z, 0.0, 0.0, false);
        let out_no_ench = run_tick(&mut p_no_kb_ench, &world, air_start, to_036, true, 1);
        assert!(
            out_no_ench
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Velocity { .. })),
            "0.36x double-attack without KB enchant must flag Velocity, got {:?}",
            out_no_ench.findings
        );

        // 2. Identical 0.36x double-attack WITH Knockback I enchant (`attack_kb_enchant_level == 1`)
        //    passes cleanly with 0 FP and clears `attack_kb_enchant_level` after the tick.
        let mut p_kb_ench = make_player(air_start, 47);
        p_kb_ench.pred_initialized = true;
        p_kb_ench.pred_was_on_ground = false;
        p_kb_ench.last_attack_client_tick = 1;
        p_kb_ench.last_attack_ms = 50;
        p_kb_ench.pending_attack_slowdown = true;
        p_kb_ench.was_sprinting_on_attack = true;
        p_kb_ench.same_tick_attack_count = 2;
        p_kb_ench.attack_kb_enchant_level = 1;
        p_kb_ench.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
        let out_ench = run_tick(&mut p_kb_ench, &world, air_start, to_036, true, 1);
        assert!(
            out_ench.findings.is_empty(),
            "0.36x double-attack with KB-I enchant false-flagged: {:?}",
            out_ench.findings
        );
        assert_eq!(out_ench.matched_kb_idx, Some(0));
        assert_eq!(p_kb_ench.attack_kb_enchant_level, 0);

        // 3. Non-sprinting unenchanted click (`last_attack_client_tick == current_tick` ONLY,
        //    no sprint and no KB enchant) gets ZERO free 0.6x KB reduction -> flags Velocity!
        let mut p_nosprint = make_player(air_start, 47);
        p_nosprint.pred_initialized = true;
        p_nosprint.pred_was_on_ground = false;
        p_nosprint.sprinting = false;
        p_nosprint.pred_prev_sprinting = false;
        p_nosprint.last_attack_client_tick = 1;
        p_nosprint.last_attack_ms = 50;
        p_nosprint.pending_attack_slowdown = false;
        p_nosprint.was_sprinting_on_attack = false;
        p_nosprint.attack_kb_enchant_level = 0;
        p_nosprint.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
        let to_06 = Location::new(air_start.x + 0.40 * 0.6, air_start.y + 0.40, air_start.z, 0.0, 0.0, false);
        let out_nosprint = run_tick(&mut p_nosprint, &world, air_start, to_06, true, 1);
        assert!(
            out_nosprint
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Velocity { .. })),
            "non-sprinting unenchanted click must NOT get free 0.6x KB reduce, got {:?}",
            out_nosprint.findings
        );
    }

    #[test]
    fn keepsprint_flags_with_speed_ii_and_during_kb_grace_ticks() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 30, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0, -20.0, 0.0, 0.0, true);

        // 1. KeepSprint under Speed II potion (`speed_amplifier == 2`) MUST flag!
        let mut sp2_client = VanillaClient::new(start, 47);
        sp2_client.speed_amp = 2;
        let mut sp2_player = make_player(start, 47);
        sp2_player.speed_amplifier = 2;
        for t in 1..=6u64 {
            let (p, to) = sp2_client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            sp2_player.sprinting = true;
            assert!(
                run_tick(&mut sp2_player, &world, p, to, true, t)
                    .findings
                    .is_empty()
            );
        }
        let mut saw_ks_speed2 = false;
        for t in 7..=10u64 {
            sp2_player.last_attack_client_tick = t;
            sp2_player.pending_attack_slowdown = true;
            sp2_player.was_sprinting_on_attack = true;
            sp2_player.must_attack_slow = true;
            sp2_player.sprinting = true;
            let (p, to) = sp2_client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            let out = run_tick(&mut sp2_player, &world, p, to, true, t);
            if out.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::Speed {
                        subcheck: "KeepSprint",
                        ..
                    }
                )
            }) {
                saw_ks_speed2 = true;
                break;
            }
        }
        assert!(saw_ks_speed2, "KeepSprint must flag during Speed II potion");

        // 1b. Legit 0.6x attack slowdown under Speed II produces 0 FP.
        let mut legit2_client = VanillaClient::new(start, 47);
        legit2_client.speed_amp = 2;
        let mut legit2_player = make_player(start, 47);
        legit2_player.speed_amplifier = 2;
        for t in 1..=6u64 {
            let (p, to) = legit2_client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            legit2_player.sprinting = true;
            assert!(
                run_tick(&mut legit2_player, &world, p, to, true, t)
                    .findings
                    .is_empty()
            );
        }
        legit2_client.vx *= 0.6;
        legit2_client.vz *= 0.6;
        legit2_player.last_attack_client_tick = 7;
        legit2_player.pending_attack_slowdown = true;
        legit2_player.was_sprinting_on_attack = true;
        legit2_player.must_attack_slow = true;
        legit2_player.sprinting = true;
        let (p7, to7) = legit2_client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
        let out7 = run_tick(&mut legit2_player, &world, p7, to7, true, 7);
        assert!(
            out7.findings.is_empty(),
            "legit Speed II 0.6x attack slowdown false-flagged: {:?}",
            out7.findings
        );

        // 2. KeepSprint during `kb_grace_ticks > 0` (post-KB combat window, `confirmed_kbs` empty)
        //    MUST flag!
        let mut kbg_client = VanillaClient::new(start, 47);
        let mut kbg_player = make_player(start, 47);
        for t in 1..=6u64 {
            let (p, to) = kbg_client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            kbg_player.sprinting = true;
            assert!(
                run_tick(&mut kbg_player, &world, p, to, true, t)
                    .findings
                    .is_empty()
            );
        }
        kbg_player.kb_grace_ticks = 15;
        let mut saw_ks_kb_grace = false;
        for t in 7..=10u64 {
            kbg_player.last_attack_client_tick = t;
            kbg_player.pending_attack_slowdown = true;
            kbg_player.was_sprinting_on_attack = true;
            kbg_player.must_attack_slow = true;
            kbg_player.sprinting = true;
            let (p, to) = kbg_client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            let out = run_tick(&mut kbg_player, &world, p, to, true, t);
            if out.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::Speed {
                        subcheck: "KeepSprint",
                        ..
                    }
                )
            }) {
                saw_ks_kb_grace = true;
                break;
            }
        }
        assert!(
            saw_ks_kb_grace,
            "KeepSprint must flag during kb_grace_ticks > 0 when confirmed_kbs is empty"
        );

        // 3. KeepSprint also fires when triggered via `attack_kb_enchant_level > 0` + `must_attack_slow`
        //    without `was_sprinting_on_attack` / `pending_attack_slowdown`.
        let mut kbe_client = VanillaClient::new(start, 47);
        let mut kbe_player = make_player(start, 47);
        for t in 1..=6u64 {
            let (p, to) = kbe_client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            kbe_player.sprinting = true;
            assert!(
                run_tick(&mut kbe_player, &world, p, to, true, t)
                    .findings
                    .is_empty()
            );
        }
        let mut saw_ks_kb_enchant = false;
        for t in 7..=10u64 {
            kbe_player.attack_kb_enchant_level = 1;
            kbe_player.must_attack_slow = true;
            kbe_player.sprinting = true;
            let (p, to) = kbe_client.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            let out = run_tick(&mut kbe_player, &world, p, to, true, t);
            if out.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::Speed {
                        subcheck: "KeepSprint",
                        ..
                    }
                )
            }) {
                saw_ks_kb_enchant = true;
                break;
            }
        }
        assert!(
            saw_ks_kb_enchant,
            "KeepSprint must flag when attack_kb_enchant_level > 0 misses 0.6x slowdown"
        );
    }

    #[test]
    fn out_of_combat_bridging_disables_analog_fallback() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 24, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0, -10.0, 0.0, 0.0, true);

        // Warm up two identical out-of-combat (`last_attack_ms == 0`) walking players along +Z.
        let mut c_free = VanillaClient::new(start, 47);
        let mut p_free = make_player(start, 47);
        let mut c_bridge = VanillaClient::new(start, 47);
        let mut p_bridge = make_player(start, 47);
        for t in 1..=6u64 {
            let (p1, to1) = c_free.step_tick(&world, 1.0, 0.0, false, false, 0.0);
            assert!(run_tick(&mut p_free, &world, p1, to1, true, t).findings.is_empty());
            let (p2, to2) = c_bridge.step_tick(&world, 1.0, 0.0, false, false, 0.0);
            assert!(run_tick(&mut p_bridge, &world, p2, to2, true, t).findings.is_empty());
        }

        // Now move straight along +Z while reporting off-WASD `yaw = 22.5°` (Silent-Scaffold
        // without MoveFix). Both players are OUT OF COMBAT (`last_attack_ms == 0`).
        let mut saw_bridge_speed = false;
        for t in 7..=12u64 {
            // Player A: not bridging (`last_bridge_place_ms == 0`) -> analog fallback active -> 0 FP.
            let (pf, mut tof) = c_free.step_tick(&world, 1.0, 0.0, false, false, 0.0);
            tof.yaw = 22.5;
            let out_free = run_tick(&mut p_free, &world, pf, tof, true, t);
            assert!(
                out_free.findings.is_empty(),
                "non-bridging out-of-combat analog tick {t} false-flagged: {:?}",
                out_free.findings
            );
            assert!(
                out_free.best_residual <= BASE_RESIDUAL_TOL,
                "expected analog fallback match when not bridging, res={}",
                out_free.best_residual
            );

            // Player B: placed a bridge block 200ms ago -> `allow_analog_fallback == false` ->
            // discrete 9-way WASD cannot explain 22.5° off-WASD motion -> flags Speed!
            p_bridge.last_bridge_place_ms = (t * 50).saturating_sub(200);
            let (pb, mut tob) = c_bridge.step_tick(&world, 1.0, 0.0, false, false, 0.0);
            tob.yaw = 22.5;
            let out_bridge = run_tick(&mut p_bridge, &world, pb, tob, true, t);
            assert!(
                out_bridge.best_horiz_residual > BASE_RESIDUAL_TOL,
                "bridging tick {t} must disable analog fallback (horiz_res={})",
                out_bridge.best_horiz_residual
            );
            if out_bridge
                .findings
                .iter()
                .any(|f| matches!(f, MovementViolationKind::Speed { .. }))
            {
                saw_bridge_speed = true;
            }
        }
        assert!(
            saw_bridge_speed,
            "out-of-combat Silent-Scaffold while bridging (last_bridge_place_ms <= 2000ms) must disable analog fallback and flag Speed"
        );
    }

    #[test]
    fn partial_keepsprint_caught_buffer_decrements_and_legit_wtap_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 40, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0, -30.0, 0.0, 0.0, true);

        // 1. Partial `0.85x` KeepSprint during sprint-jump PvP:
        //    `best.horiz_residual >= BASE_RESIDUAL_TOL` (old check bypassed!), yet MUST flag
        //    `KeepSprint` on hit 3 AND decrement `keepsprint_buffer` on emit (`3.0 -> 1.5`).
        let mut pc = VanillaClient::new(start, 47);
        let mut pp = make_player(start, 47);
        let mut tick = 0u64;
        let mut saw_partial_ks = false;
        let mut saw_residual_above_tol = false;
        for cycle in 0..3u64 {
            // Warm up on ground & launch a sprint-jump so airborne carried speed is ~0.262 b/t.
            for _ in 0..4 {
                tick += 1;
                let (p, to) = pc.step_tick(&world, 1.0, 0.0, true, false, 0.0);
                pp.sprinting = true;
                let _ = run_tick(&mut pp, &world, p, to, true, tick);
            }
            tick += 1;
            let (p_jmp, to_jmp) = pc.step_tick(&world, 1.0, 0.0, true, true, 0.0);
            pp.sprinting = true;
            let _ = run_tick(&mut pp, &world, p_jmp, to_jmp, true, tick);

            // Airborne attack tick with illegal `0.85x` partial slowdown (instead of vanilla `0.60x`).
            tick += 1;
            pc.vx *= 0.85;
            pc.vz *= 0.85;
            pp.last_attack_client_tick = tick;
            pp.last_attack_ms = tick * 50;
            pp.pending_attack_slowdown = true;
            pp.was_sprinting_on_attack = true;
            pp.must_attack_slow = true;
            pp.sprinting = true;
            let (p_atk, to_atk) = pc.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            let out_atk = run_tick(&mut pp, &world, p_atk, to_atk, true, tick);
            assert!(!pp.must_attack_slow, "must_attack_slow must clear after tick");
            if out_atk.best_horiz_residual >= BASE_RESIDUAL_TOL {
                saw_residual_above_tol = true;
            }
            if out_atk.findings.iter().any(|f| {
                matches!(
                    f,
                    MovementViolationKind::Speed {
                        subcheck: "KeepSprint",
                        ..
                    }
                )
            }) {
                saw_partial_ks = true;
                assert!(
                    pp.keepsprint_buffer < 2.0,
                    "keepsprint_buffer must decrement by 1.5 on emit, got {}",
                    pp.keepsprint_buffer
                );
                break;
            }
            // Land back on ground before next cycle.
            while !pc.loc.on_ground && cycle < 2 {
                tick += 1;
                let (p, to) = pc.step_tick(&world, 1.0, 0.0, true, false, 0.0);
                pp.sprinting = true;
                let _ = run_tick(&mut pp, &world, p, to, true, tick);
            }
        }
        assert!(
            saw_residual_above_tol,
            "test setup must exercise best.horiz_residual >= BASE_RESIDUAL_TOL"
        );
        assert!(
            saw_partial_ks,
            "partial 0.85x KeepSprint must be caught without requiring best.horiz_residual < BASE_RESIDUAL_TOL"
        );

        // 2. Legit W-tap (`was_sprinting_on_attack = false, must_attack_slow = false`) AND
        //    non-player / 1-tick grace hits (`was_sprinting_on_attack = true, must_attack_slow = false`)
        //    -> ZERO KeepSprint FP!
        let mut wc = VanillaClient::new(start, 47);
        let mut wp = make_player(start, 47);
        for t in 1..=6u64 {
            let (p, to) = wc.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            wp.sprinting = true;
            assert!(run_tick(&mut wp, &world, p, to, true, t).findings.is_empty());
        }
        for t in 7..=12u64 {
            wp.last_attack_client_tick = t;
            wp.was_sprinting_on_attack = t >= 10; // ticks 7..9 W-tap, ticks 10..12 grace/mob hit
            wp.pending_attack_slowdown = t >= 10;
            wp.must_attack_slow = false;
            wp.sprinting = true;
            let (p, to) = wc.step_tick(&world, 1.0, 0.0, true, false, 0.0);
            let out = run_tick(&mut wp, &world, p, to, true, t);
            assert!(
                out.findings.is_empty(),
                "legit W-tap / non-enforced hit tick {t} false-flagged: {:?}",
                out.findings
            );
        }
        assert_eq!(wp.keepsprint_buffer, 0.0);
    }

    #[test]
    fn velocity_blockhit_sneak_toggle_cobweb_and_same_dir_sprint_kb_zero_fp() {
        let mut world = TestWorld::new();
        world.flat_floor(63, 20, BlockState::new(block::STONE, 0));
        let start = Location::new(0.5, 64.0, 0.5, 90.0, 0.0, true);

        // 1. 1.8.9 BedWars block-hitting (`item_use_startup_window` active while `using_item_active == false`):
        //    player opposes +X KB while blocking sword (`0.2x` input scaling) -> ZERO MicroAntiKB FP!
        let mut bh_client = VanillaClient::new(start, 47);
        bh_client.using_item = true;
        bh_client.vx = 0.40;
        bh_client.vy = 0.40;
        bh_client.vz = 0.0;
        let (bh_prev, bh_to) = bh_client.step_tick(&world, 1.0, 0.0, false, false, 90.0);
        let mut bh_player = make_player(start, 47);
        bh_player.pred_initialized = true;
        bh_player.pred_was_on_ground = true;
        bh_player.using_item = true;
        bh_player.using_item_since_ms = 50; // tick 2 now_ms=100 -> delta=50ms (<100ms startup!)
        bh_player.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
        let bh_out = run_tick(&mut bh_player, &world, bh_prev, bh_to, true, 2);
        assert!(
            bh_out.findings.is_empty(),
            "1.8.9 block-hit KB false-flagged Velocity: {:?}",
            bh_out.findings
        );
        assert_eq!(bh_out.matched_kb_idx, Some(0));
        assert_eq!(bh_player.velocity_pred_buffer, 0.0);

        // 2. Sneak-Toggle + Speed II (`recent_sneak_transition` within 150ms):
        //    client was sneaking (`0.3x` input) while server already saw `sneaking = false` -> ZERO HorizontalAntiKB FP!
        let mut sn_client = VanillaClient::new(start, 47);
        sn_client.speed_amp = 2;
        sn_client.sneaking = true;
        sn_client.vx = 0.40;
        sn_client.vy = 0.40;
        sn_client.vz = 0.0;
        let (sn_prev, sn_to) = sn_client.step_tick(&world, 1.0, 0.0, false, false, 90.0);
        let mut sn_player = make_player(start, 47);
        sn_player.pred_initialized = true;
        sn_player.pred_was_on_ground = true;
        sn_player.speed_amplifier = 2;
        sn_player.sneaking = false;
        sn_player.prev_sneaking_changed_ms = 50; // tick 2 now_ms=100 -> delta=50ms <= 150ms
        sn_player.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
        let sn_out = run_tick(&mut sn_player, &world, sn_prev, sn_to, true, 2);
        assert!(
            sn_out.findings.is_empty(),
            "sneak-toggle + Speed II KB false-flagged Velocity: {:?}",
            sn_out.findings
        );
        assert_eq!(sn_out.matched_kb_idx, Some(0));

        // 3. Cobweb `0.25x` KB: tick-1 normal web jump (`dy = 0.021` matching `0.40 * 0.05`) must NOT
        //    false-flag `HorizontalAntiKB`, and tick-2 actual cobweb KB arrival matches cleanly!
        let mut web_world = TestWorld::new();
        web_world.flat_floor(63, 6, BlockState::new(block::STONE, 0));
        web_world.set(0, 64, 0, BlockState::new(block::WEB, 0));
        let wstart = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut wc = VanillaClient::new(wstart, 47);
        let mut wp = make_player(wstart, 47);
        wp.pred_initialized = true;
        wp.pred_was_on_ground = true;
        wp.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 3));
        // Tick 1: pre-arrival jump in cobweb (`dy = 0.42 * 0.05 = 0.021`, `dx = 0.0245`).
        let (w_p1, w_t1) = wc.step_tick(&web_world, 0.0, 1.0, false, true, 0.0);
        let w_out1 = run_tick(&mut wp, &web_world, w_p1, w_t1, true, 1);
        assert!(
            w_out1
                .findings
                .iter()
                .all(|f| !matches!(f, MovementViolationKind::Velocity { .. })),
            "cobweb tick-1 pre-arrival jump false-flagged Velocity: {:?}",
            w_out1.findings
        );
        assert_eq!(wp.confirmed_kbs.len(), 1);
        // Tick 2: actual cobweb KB (`0.40 * 0.25 = 0.10`, `0.40 * 0.05 = 0.02`).
        wc.vx = 0.40;
        wc.vy = 0.40;
        wc.vz = 0.0;
        let (w_p2, w_t2) = wc.step_tick(&web_world, 0.0, 0.0, false, false, 0.0);
        let w_out2 = run_tick(&mut wp, &web_world, w_p2, w_t2, true, 2);
        assert!(
            w_out2.findings.is_empty(),
            "cobweb KB arrival false-flagged: {:?}",
            w_out2.findings
        );
        assert_eq!(w_out2.matched_kb_idx, Some(0));

        // 4. Same-direction sprint WITH KB (`> 120%` of KB) with `0.006` residual mismatch -> ZERO FP!
        let sd_start = Location::new(0.5, 64.0, 0.5, -90.0, 0.0, true);
        let mut sd_client = VanillaClient::new(sd_start, 47);
        sd_client.vx = 0.40;
        sd_client.vy = 0.40;
        sd_client.vz = 0.0;
        let (sd_prev, mut sd_to) = sd_client.step_tick(&world, 1.0, 0.0, true, false, -90.0);
        assert!(
            sd_to.x - sd_prev.x > 0.40 * 1.20,
            "expected >120% KB displacement, got {}",
            sd_to.x - sd_prev.x
        );
        sd_to.x += 0.006; // slight > kb_tol (0.005) residual mismatch
        let mut sd_player = make_player(sd_start, 47);
        sd_player.pred_initialized = true;
        sd_player.pred_was_on_ground = true;
        sd_player.sprinting = true;
        sd_player.confirmed_kbs.push_back(make_kb(0.40, 0.40, 0.0, false, 2));
        let sd_out = run_tick(&mut sd_player, &world, sd_prev, sd_to, true, 1);
        assert!(
            sd_out.findings.is_empty(),
            "same-direction >120% sprint-KB with 0.006 residual false-flagged: {:?}",
            sd_out.findings
        );
        assert!(sd_player.confirmed_kbs.is_empty());
    }

    #[test]
    fn ladder_underside_bonk_zero_fly_fp_and_ladder_phase_caught() {
        // 1. Jumping diagonally from outside into `(0, 66, 0)` ladder underside -> 0 `Fly` FP!
        let mut lworld = TestWorld::new();
        lworld.flat_floor(63, 6, BlockState::new(block::STONE, 0));
        // Stacked ladders at (0, 65, 0) and (0, 66, 0), facing North (meta 2 -> z in [0.8125, 1.0] on 1.9+).
        lworld.set(0, 65, 0, BlockState::new(block::LADDER, 2));
        lworld.set(0, 66, 0, BlockState::new(block::LADDER, 2));
        // Player starts outside/overlapping ladder slab XZ at (-0.20, 64.0, 0.92), max_x=0.10, max_y=65.8.
        // Jumping +0.42 bonks `(0, 66, 0)` underside at `dy = 0.20` in vanilla!
        for proto in [47, 765] {
            let start = Location::new(-0.20, 64.0, 0.92, -90.0, 0.0, true);
            let mut p = make_player(start, proto);
            p.pred_initialized = true;
            p.pred_was_on_ground = true;
            let start_aabb = Aabb::from_player_location(&start);
            let cache = LocalWorldCache::sample(&lworld, "world", start_aabb.expanded(2.0, 3.0, 2.0));
            let mut raw_boxes = BoxList::new();
            collect_collision_boxes(&cache, start_aabb.expanded(2.0, 3.0, 2.0), proto, &mut raw_boxes);
            let ground_accel = MC_INPUT_SCALE * MC_BASE_MOVE_SPEED
                * (MC_GROUND_FRICTION_NUMERATOR / ((0.6 * MC_AIR_SLIP) * (0.6 * MC_AIR_SLIP) * (0.6 * MC_AIR_SLIP)));
            let col = resolve_entity_collision_versioned(
                start_aabb,
                ground_accel,
                MC_JUMP_VY,
                0.0,
                0.6,
                true,
                raw_boxes.as_slice(),
                proto,
            );
            assert!(
                (col.dy - 0.20).abs() < 1e-6 && col.collided_ceiling,
                "proto {proto}: expected underside ladder bonk dy=0.20, got dy={} ceil={}",
                col.dy,
                col.collided_ceiling
            );
            let to = Location::new(start.x + col.dx, start.y + col.dy, start.z + col.dz, -90.0, 0.0, false);
            let out = run_tick(&mut p, &lworld, start, to, true, 1);
            assert!(
                out.findings.is_empty(),
                "proto {proto}: ladder underside bonk false-flagged: {:?}",
                out.findings
            );
            assert!(out.collided_ceiling);
        }

        // 2. Horizontal Phase into AND tunneling through a freestanding ladder -> CAUGHT (`DeepPhase`)!
        let mut fworld = TestWorld::new();
        fworld.flat_floor(63, 6, BlockState::new(block::STONE, 0));
        fworld.set(0, 64, 0, BlockState::new(block::LADDER, 2)); // freestanding single ladder at z=[0.8125, 1.0]
        let fstart = Location::new(0.5, 64.0, 0.45, 0.0, 0.0, true);
        let fp = make_player(fstart, 765);
        let fcache = LocalWorldCache::sample(
            &fworld,
            "world",
            Aabb::from_player_location(&fstart).expanded(3.0, 3.0, 3.0),
        );
        // 2a. Phase horizontally into thin ladder slab.
        let f_into = Location::new(0.5, 64.0, 0.72, 0.0, 0.0, true);
        let inp_into = PredictionInput::new(fstart, f_into, true, 765, 1, 100, &fcache);
        assert_eq!(
            check_phase_3d_detailed(&fp, &inp_into).0,
            Phase3dOutcome::DeepPhase,
            "horizontal Phase into freestanding ladder must flag DeepPhase"
        );
        // 2b. Single-tick tunnel straight through freestanding ladder.
        let f_thru = Location::new(0.5, 64.0, 1.45, 0.0, 0.0, true);
        let inp_thru = PredictionInput::new(fstart, f_thru, true, 765, 2, 150, &fcache);
        assert_eq!(
            check_phase_3d_detailed(&fp, &inp_thru).0,
            Phase3dOutcome::DeepPhase,
            "horizontal tunnel through freestanding ladder must flag DeepPhase"
        );

        // 3. Top-of-column vertical Phase down through topmost ladder -> CAUGHT (`DeepPhase`)!
        let mut tworld = TestWorld::new();
        tworld.flat_floor(63, 6, BlockState::new(block::STONE, 0));
        tworld.set(0, 64, 0, BlockState::new(block::LADDER, 2));
        tworld.set(0, 65, 0, BlockState::new(block::LADDER, 2));
        let top_start = Location::new(0.5, 66.0, 0.92, 0.0, 0.0, true);
        let top_to = Location::new(0.5, 65.40, 0.92, 0.0, 0.0, false);
        let tp = make_player(top_start, 765);
        let tcache = LocalWorldCache::sample(
            &tworld,
            "world",
            Aabb::from_player_location(&top_start).expanded(3.0, 3.0, 3.0),
        );
        let tinp = PredictionInput::new(top_start, top_to, true, 765, 1, 100, &tcache);
        assert_eq!(
            check_phase_3d_detailed(&tp, &tinp).0,
            Phase3dOutcome::DeepPhase,
            "top-of-column vertical Phase down through ladder must flag DeepPhase"
        );
    }

    #[test]
    fn sneak_edge_clamp_bridging_pause_and_step_off_zero_fp() {
        let mut world = TestWorld::new();
        world.set(0, 63, 0, BlockState::new(block::STONE, 0));

        // Walk backwards (`forward = -1.0`, `yaw = 0.0` -> `-Z`) while sneaking until clamped at `-Z` edge.
        let start = Location::new(0.5, 64.0, 0.2, 0.0, 0.0, true);
        let mut client = VanillaClient::new(start, 47);
        client.sneaking = true;
        let mut player = make_player(start, 47);
        player.sneaking = true;
        let mut tick = 0u64;
        let mut saw_clamped = false;

        for _ in 0..20 {
            tick += 1;
            let (p, to) = client.step_tick(&world, -1.0, 0.0, false, false, 0.0);
            let out = run_tick(&mut player, &world, p, to, true, tick);
            assert!(
                out.findings.is_empty(),
                "sneak approach tick {tick} false-flagged: {:?}",
                out.findings
            );
            if player.pred_sneak_clamped {
                saw_clamped = true;
                break;
            }
        }
        assert!(saw_clamped, "expected sneak edge-clamp flag to trigger at bridge edge");

        // Pause at the `-Z` bridge edge (`forward = 0.0`) for 4 ticks while bridging (`allow_analog_fallback == false`).
        // Ties MUST pick `(0.0, 0.0)` instead of poisoning `pred_vz` with `(-1.0, 0.0)`.
        client.vx = 0.0;
        client.vz = 0.0;
        for _ in 0..4 {
            tick += 1;
            player.last_bridge_place_ms = tick * 50;
            let (p, to) = client.step_tick(&world, 0.0, 0.0, false, false, 0.0);
            let out = run_tick(&mut player, &world, p, to, true, tick);
            assert!(
                out.findings.is_empty(),
                "sneak edge pause tick {tick} false-flagged: {:?}",
                out.findings
            );
        }
        assert!(
            player.pred_vz.abs() < 1e-6,
            "pause at -Z sneak edge must not poison pred_vz, got {}",
            player.pred_vz
        );

        // Place a new bridge block at `(0, 63, -1)` and step backward onto it from zeroed velocity
        // (and also test stepping immediately off a freshly clamped tick with non-zero carried velocity).
        world.set(0, 63, -1, BlockState::new(block::STONE, 0));
        for _ in 0..6 {
            tick += 1;
            player.last_bridge_place_ms = tick * 50;
            let (p, to) = client.step_tick(&world, -1.0, 0.0, false, false, 0.0);
            let out = run_tick(&mut player, &world, p, to, true, tick);
            assert!(
                out.findings.is_empty(),
                "bridge step-off tick {tick} false-flagged: {:?}",
                out.findings
            );
        }

        // Also test immediate 1-tick step-off right after a sneak-clamped tick (`pred_sneak_clamped == true`)
        // when client starts from zero horizontal velocity onto a newly placed block `(0, 63, -2)`.
        for _ in 0..25 {
            tick += 1;
            player.last_bridge_place_ms = tick * 50;
            let (p, to) = client.step_tick(&world, -1.0, 0.0, false, false, 0.0);
            let out = run_tick(&mut player, &world, p, to, true, tick);
            assert!(out.findings.is_empty(), "second edge approach tick {tick} FP: {:?}", out.findings);
            if player.pred_sneak_clamped {
                break;
            }
        }
        assert!(player.pred_sneak_clamped, "expected pred_sneak_clamped at second edge");
        world.set(0, 63, -2, BlockState::new(block::STONE, 0));
        client.vx = 0.0;
        client.vz = 0.0;
        tick += 1;
        player.last_bridge_place_ms = tick * 50;
        let (p_step, to_step) = client.step_tick(&world, -1.0, 0.0, false, false, 0.0);
        let out_step = run_tick(&mut player, &world, p_step, to_step, true, tick);
        assert!(
            out_step.findings.is_empty(),
            "immediate step-off from sneak-clamped edge false-flagged Speed: {:?}",
            out_step.findings
        );
        assert!(
            out_step.best_residual < 1e-6,
            "expected exact 0 residual on step-off, got {}",
            out_step.best_residual
        );
        assert!(!player.pred_sneak_clamped, "pred_sneak_clamped must clear after leaving edge");
    }
}
